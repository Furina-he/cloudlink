//! P13a–b 自托管 Hub 服务端核心（PRD §8.8.5）：
//! - 单端口同时承载 `/health`、`/.well-known/acme-challenge/*`、OAuth 2.1 + RFC 9728、Streamable HTTP `/mcp`、
//!   桌面端双向认证反向挂载 `GET /hub/desktop/ws` 以及受保护控制同步接口 `/hub/v1/*`；
//! - 支持可选原生 TLS（`tokio-rustls` + `ring`）与内置 `cloudflared` 隧道；
//! - 桌面在线时将工作区、未启用离机的云 CLI 与本机执行端透传到桌面；
//! - 桌面关机后直接从同步后的 SQLite 提供记忆/任务/项目查询，并通过 Hub 专属 SSH 密钥与官方云平台 REST 适配器执行获准的离机操作。

use std::collections::HashMap;
use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode, header};
use http_body_util::BodyExt;
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use rustls::ServerConfig as RustlsServerConfig;
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::Role;

use crate::db::Db;
use crate::db::hub::HubDeviceLink;
use crate::delegation::{DelegationManager, DelegationDriver, DelegatedRunRequest, DelegatedRunHandle};
use crate::error::{AppError, Result};
use crate::execution::Consent;
use crate::remote::consent::RemoteConsentPrompt;
use crate::hub::cloud_api::{CloudOfflineSecretMaterial, execute_cloud_api};
use crate::hub::crypto::{
    EncryptedFileVault, HDR_DEVICE_ID, HDR_HUB_PROOF, HDR_NONCE, HDR_SIGNATURE, HDR_TIMESTAMP,
    ReplayGuard, generate_hub_ed25519_key, sign_ws_hub_proof, verify_hub_http, verify_ws_client_auth,
};
use crate::hub::protocol::{
    HubCredentialPushRequest, HubPairHttpRequest, HubPairHttpResponse, HubRevocationPayload,
    HubStatusHttpResponse, HubSyncBundle, HubWsFrame,
};
use crate::hub::ssh_offline::execute_hub_offline_ssh;
use crate::hub::sync::{apply_revocation_on_hub, apply_sync_bundle_on_hub};
use crate::model::asset::{Asset, ServerAsset};
use crate::model::misc::IpcErrorId;
use crate::model::remote::RemoteConfig;
use crate::paths::Paths;
use crate::remote::consent::{ElicitationBroker, LiveElicitationVerifier, SharedConsentVerifier};
use crate::remote::server::{HttpBody, full_body, handle_http_request, json_response};
use crate::remote::tools::{DesktopPassthrough, McpToolContext, OverviewCache};
use crate::remote::{
    InfraCommandExecutor, InfraExecOutput, InfraExecRequest, ensure_tls_provider,
};

const HUB_VERSION: &str = "0.9.0";
const MAX_HUB_BODY_BYTES: usize = 4 * 1024 * 1024;
const PASSTHROUGH_TIMEOUT: Duration = Duration::from_secs(30);
pub const VAULT_HUB_SSH_PRIVATE_KEY: &str = "hub:ssh:private-key";
pub const VAULT_HUB_SSH_PUBLIC_KEY: &str = "hub:ssh:public-key";
pub const VAULT_HUB_SSH_FINGERPRINT: &str = "hub:ssh:fingerprint";

pub fn vault_cloud_secret_key(asset_id: &str) -> String {
    format!("hub:cloud:{asset_id}")
}

/// 离机 SSH 执行回调抽象（默认走真实 OpenSSH；隔离集成测试可注入受控假执行器）
pub trait OfflineSshRunner: Send + Sync {
    fn run(
        &self,
        server: &ServerAsset,
        hub_private_key_pem: &str,
        remote_cmd: &str,
        timeout_sec: u32,
    ) -> std::result::Result<InfraExecOutput, String>;
}

pub type SharedOfflineSshRunner = Arc<dyn OfflineSshRunner>;

pub struct SystemOfflineSshRunner {
    pub known_hosts_path: Option<PathBuf>,
}

impl OfflineSshRunner for SystemOfflineSshRunner {
    fn run(
        &self,
        server: &ServerAsset,
        hub_private_key_pem: &str,
        remote_cmd: &str,
        timeout_sec: u32,
    ) -> std::result::Result<InfraExecOutput, String> {
        execute_hub_offline_ssh(
            server,
            hub_private_key_pem,
            remote_cmd,
            self.known_hosts_path.as_deref(),
            timeout_sec,
        )
    }
}

pub struct HubServerConfig {
    pub listen_addr: String,
    pub data_dir: PathBuf,
    pub hub_id: String,
    pub public_url: Option<String>,
    pub pairing_secret: String,
    pub tls_cert_path: Option<PathBuf>,
    pub tls_key_path: Option<PathBuf>,
    pub acme_webroot: Option<PathBuf>,
    pub allow_unauthenticated_initialize: bool,
    pub known_hosts_path: Option<PathBuf>,
    pub offline_ssh_runner: Option<SharedOfflineSshRunner>,
    pub consent_verifier: Option<SharedConsentVerifier>,
}

struct ActiveDesktopLink {
    device_id: String,
    tx: mpsc::UnboundedSender<HubWsFrame>,
}

enum BridgeEvent {
    Prompt(RemoteConsentPrompt),
    Done(std::result::Result<Value, String>),
}

/// Hub 侧维护的在线桌面反向挂载通道
pub struct HubDesktopBridge {
    active: Mutex<Option<ActiveDesktopLink>>,
    pending: Mutex<HashMap<String, std::sync::mpsc::Sender<BridgeEvent>>>,
    verifier: SharedConsentVerifier,
}

impl HubDesktopBridge {
    fn attach(&self, device_id: String, tx: mpsc::UnboundedSender<HubWsFrame>) {
        if let Ok(mut guard) = self.active.lock() {
            *guard = Some(ActiveDesktopLink { device_id, tx });
        }
    }

    fn detach(&self, device_id: &str) {
        if let Ok(mut guard) = self.active.lock()
            && guard.as_ref().is_some_and(|a| a.device_id == device_id)
        {
            *guard = None;
        }
        if let Ok(mut pend) = self.pending.lock() {
            for (_, tx) in pend.drain() {
                let _ = tx.send(BridgeEvent::Done(Err("desktop-disconnected".into())));
            }
        }
    }

    fn resolve_passthrough(&self, request_id: &str, result: Value, _is_error: bool) {
        let sender = self
            .pending
            .lock()
            .ok()
            .and_then(|mut map| map.remove(request_id));
        if let Some(tx) = sender {
            let _ = tx.send(BridgeEvent::Done(Ok(result)));
        }
    }

    pub fn online_device_id(&self) -> Option<String> {
        self.active
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|a| a.device_id.clone()))
    }
}

impl DesktopPassthrough for HubDesktopBridge {
    fn is_desktop_online(&self) -> bool {
        self.active
            .lock()
            .ok()
            .is_some_and(|g| g.is_some())
    }

    fn forward_tool_call(
        &self,
        client_id: &str,
        supports_elicitation: bool,
        tool_name: &str,
        arguments: &Value,
    ) -> std::result::Result<Value, String> {
        let tx = {
            let guard = self
                .active
                .lock()
                .map_err(|_| "bridge-lock-poisoned".to_string())?;
            guard
                .as_ref()
                .map(|a| a.tx.clone())
                .ok_or_else(|| "desktop-offline".to_string())?
        };
        let request_id = crate::new_id("pt");
        let (resp_tx, resp_rx) = std::sync::mpsc::channel();
        {
            let mut pend = self
                .pending
                .lock()
                .map_err(|_| "bridge-lock-poisoned".to_string())?;
            pend.insert(request_id.clone(), resp_tx);
        }
        let frame = HubWsFrame::PassthroughRequest {
            request_id: request_id.clone(),
            client_id: client_id.to_string(),
            session_id: None,
            supports_elicitation,
            tool_name: tool_name.to_string(),
            arguments: arguments.clone(),
        };
        if tx.send(frame).is_err() {
            if let Ok(mut pend) = self.pending.lock() {
                pend.remove(&request_id);
            }
            return Err("desktop-offline".into());
        }
        // Stay on the original MCP request thread so the verifier sees its SSE session.
        let mut prompted = false;
        let result = loop {
            match resp_rx.recv_timeout(PASSTHROUGH_TIMEOUT) {
                Ok(BridgeEvent::Done(result)) => break result,
                Ok(BridgeEvent::Prompt(prompt)) if !prompted && prompt.client_id == client_id => {
                    prompted = true;
                    let decision = match self.verifier.request_once(&prompt, supports_elicitation) {
                        Consent::Once => "once",
                        Consent::Rejected => "rejected",
                        Consent::Cancelled => "cancelled",
                        Consent::Unverified => "unverified",
                    };
                    if tx.send(HubWsFrame::ConsentReply {
                        request_id: request_id.clone(), prompt_id: prompt.request_id, decision: decision.into(),
                    }).is_err() { break Err("desktop-offline".into()); }
                }
                _ => break Err("desktop-passthrough-timeout".into()),
            }
        };
        if let Ok(mut pending) = self.pending.lock() { pending.remove(&request_id); }
        result
    }
}

/// Hub 侧基础设施执行器：
/// - SSH 服务器：若已单独开启离机 SSH 且安装 Hub 公钥，则使用加密库中的 Hub 专属 ed25519 私钥离机直连；否则桌面在线时透传，离线拒绝；
/// - 云平台资源：若已配置离机官方 REST 适配器，则直接请求厂商官方 API；否则桌面在线时透传本机 CLI，离线拒绝。
struct HubInfraExecutor {
    db: Arc<Mutex<Db>>,
    vault: Arc<EncryptedFileVault>,
    ssh_runner: SharedOfflineSshRunner,
    rt_handle: tokio::runtime::Handle,
}

impl InfraCommandExecutor for HubInfraExecutor {
    fn execute(&self, req: &InfraExecRequest) -> std::result::Result<InfraExecOutput, String> {
        let (asset, offline_server, offline_cloud) = {
            let db = self
                .db
                .lock()
                .map_err(|_| "db-lock-poisoned".to_string())?;
            let asset = db
                .get_asset(&req.asset_id)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "asset-not-found".to_string())?;
            let os = db.get_offline_server(&req.asset_id).ok().flatten();
            let oc = db.get_offline_cloud(&req.asset_id).ok().flatten();
            (asset, os, oc)
        };

        match asset {
            Asset::Vps(server) => {
                if let Some(off) = offline_server
                    && off.enabled
                    && off.key_installed
                {
                    let priv_key = self
                        .vault
                        .get(VAULT_HUB_SSH_PRIVATE_KEY)
                        .map_err(|_| "hub-ssh-key-missing".to_string())?
                        .ok_or_else(|| "hub-ssh-key-missing".to_string())?;
                    let remote_cmd = req.args.join(" ");
                    return self
                        .ssh_runner
                        .run(&server, &priv_key, &remote_cmd, req.timeout_sec);
                }
                // 未开启离机 SSH：仅在桌面在线时透传
                Err("offline-capability-changed".into())
            }
            Asset::Cli(cli) => {
                if let Some(off) = offline_cloud
                    && off.enabled
                    && off.credential_configured
                {
                    let raw = self
                        .vault
                        .get(&vault_cloud_secret_key(&cli.id))
                        .map_err(|_| "credential-missing".to_string())?
                        .ok_or_else(|| "credential-missing".to_string())?;
                    let secret: CloudOfflineSecretMaterial =
                        serde_json::from_str(&raw).map_err(|_| "credential-corrupt".to_string())?;
                    return self
                        .rt_handle
                        .block_on(execute_cloud_api(&cli, &off, &secret, &req.args));
                }
                // 未配置离机云适配器：仅在桌面在线时透传
                Err("offline-capability-changed".into())
            }
        }
    }
}

struct HubState {
    hub_id: String,
    pairing_secret: String,
    db: Arc<Mutex<Db>>,
    vault: Arc<EncryptedFileVault>,
    bridge: Arc<HubDesktopBridge>,
    replay: ReplayGuard,
    issuer_override: Arc<Mutex<Option<String>>>,
    acme_webroot: Option<PathBuf>,
    mcp_ctx: Arc<McpToolContext>,
    hub_ssh_public_key: String,
    hub_ssh_fingerprint: String,
}

pub struct HubServerHandle {
    pub addr: SocketAddr,
    pub hub_id: String,
    pub hub_ssh_public_key: String,
    pub hub_ssh_fingerprint: String,
    pub db: Arc<Mutex<Db>>,
    pub vault: Arc<EncryptedFileVault>,
    pub bridge: Arc<HubDesktopBridge>,
    shutdown: Option<oneshot::Sender<()>>,
}

impl HubServerHandle {
    pub fn stop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
    }
}

impl Drop for HubServerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

fn load_tls_acceptor(cert_path: &PathBuf, key_path: &PathBuf) -> Result<TlsAcceptor> {
    ensure_tls_provider();
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(cert_path)
        .map_err(|e| AppError::internal(format!("tls cert read: {e}")))?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|e| AppError::internal(format!("tls cert parse: {e}")))?;
    let key = PrivateKeyDer::from_pem_file(key_path)
        .map_err(|e| AppError::internal(format!("tls key parse: {e}")))?;
    let cfg = RustlsServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| AppError::internal(format!("tls config: {e}")))?;
    Ok(TlsAcceptor::from(Arc::new(cfg)))
}

fn ensure_hub_keypair(vault: &EncryptedFileVault, hub_id: &str) -> Result<(String, String)> {
    if let (Some(pub_key), Some(fp), Some(_priv_key)) = (
        vault.get(VAULT_HUB_SSH_PUBLIC_KEY)?,
        vault.get(VAULT_HUB_SSH_FINGERPRINT)?,
        vault.get(VAULT_HUB_SSH_PRIVATE_KEY)?,
    ) {
        return Ok((pub_key.to_string(), fp.to_string()));
    }
    let kp = generate_hub_ed25519_key(hub_id)?;
    vault.set(VAULT_HUB_SSH_PRIVATE_KEY, &kp.private_openssh)?;
    vault.set(VAULT_HUB_SSH_PUBLIC_KEY, &kp.public_openssh)?;
    vault.set(VAULT_HUB_SSH_FINGERPRINT, &kp.fingerprint)?;
    Ok((kp.public_openssh, kp.fingerprint))
}

// Desktop jobs travel over the authenticated bridge. The Hub has no local Agent.
struct HubDelegationDriver;

impl DelegationDriver for HubDelegationDriver {
    fn start(&self, _: &DelegatedRunRequest) -> Result<Arc<dyn DelegatedRunHandle>> {
        Err(AppError::ipc(IpcErrorId::ExecutorUnavailable))
    }
}

/// 启动自托管 Hub 服务（支持明文 HTTP 或原生 TLS，含 `/mcp`、OAuth 2.1、`/.well-known/acme-challenge/*`、`wss://` 桌面反向挂载）
pub async fn start_hub_server(config: HubServerConfig) -> Result<HubServerHandle> {
    crate::remote::ensure_tls_provider();
    if config.pairing_secret.trim().len() < 16 {
        return Err(AppError::ipc(IpcErrorId::HubAuthFailed));
    }
    let paths = Paths::isolated_in(&config.data_dir);
    fs::create_dir_all(&paths.data_dir)?;
    let db = Db::open(&paths.db_file())?;
    // Hub 启动即打开 MCP 入口，客户端授权仍从空开始由桌面权威同步
    let mut remote_cfg: RemoteConfig = db.get_remote_config()?;
    remote_cfg.enabled = true;
    remote_cfg.allow_unauthenticated_initialize = config.allow_unauthenticated_initialize;
    db.put_remote_config(&remote_cfg)?;
    let db = Arc::new(Mutex::new(db));

    let vault = Arc::new(EncryptedFileVault::open(&config.data_dir)?);
    let (hub_ssh_public_key, hub_ssh_fingerprint) = ensure_hub_keypair(&vault, &config.hub_id)?;


    let ssh_runner: SharedOfflineSshRunner = config.offline_ssh_runner.unwrap_or_else(|| {
        Arc::new(SystemOfflineSshRunner {
            known_hosts_path: config.known_hosts_path.clone(),
        })
    });
    let rt_handle = tokio::runtime::Handle::current();
    let infra_executor = Arc::new(HubInfraExecutor {
        db: Arc::clone(&db),
        vault: Arc::clone(&vault),
        ssh_runner,
        rt_handle,
    });
    let consent_verifier: SharedConsentVerifier = config.consent_verifier.unwrap_or_else(|| {
        let broker = Arc::new(ElicitationBroker::with_timeout(Duration::from_secs(90)));
        Arc::new(LiveElicitationVerifier::new(broker))
    });
    let bridge = Arc::new(HubDesktopBridge {
        active: Mutex::new(None), pending: Mutex::new(HashMap::new()), verifier: Arc::clone(&consent_verifier),
    });
    let delegation = Arc::new(DelegationManager::new(Arc::new(HubDelegationDriver)));
    let mcp_ctx = Arc::new(McpToolContext {
        paths,
        db: Arc::clone(&db),
        infra_executor,
        consent_verifier,
        delegation,
        overview_cache: OverviewCache::default(),
        desktop_bridge: Some(Arc::clone(&bridge) as crate::remote::tools::SharedDesktopBridge),
    });

    let tls_acceptor = match (&config.tls_cert_path, &config.tls_key_path) {
        (Some(cert), Some(key)) => Some(load_tls_acceptor(cert, key)?),
        _ => None,
    };

    let listener = TcpListener::bind(&config.listen_addr)
        .await
        .map_err(|e| AppError::internal(format!("hub bind {}: {e}", config.listen_addr)))?;
    let addr = listener.local_addr()?;

    let state = Arc::new(HubState {
        hub_id: config.hub_id.clone(),
        pairing_secret: config.pairing_secret,
        db: Arc::clone(&db),
        vault: Arc::clone(&vault),
        bridge: Arc::clone(&bridge),
        replay: ReplayGuard::default(),
        issuer_override: Arc::new(Mutex::new(config.public_url)),
        acme_webroot: config.acme_webroot,
        mcp_ctx,
        hub_ssh_public_key: hub_ssh_public_key.clone(),
        hub_ssh_fingerprint: hub_ssh_fingerprint.clone(),
    });

    let (tx, mut rx) = oneshot::channel::<()>();
    let state_loop = Arc::clone(&state);
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut rx => break,
                accepted = listener.accept() => {
                    let Ok((stream, _peer)) = accepted else { continue };
                    let st = Arc::clone(&state_loop);
                    let acceptor = tls_acceptor.clone();
                    tokio::spawn(async move {
                        let service = service_fn(move |req: Request<Incoming>| {
                            let st_req = Arc::clone(&st);
                            async move {
                                Ok::<_, std::convert::Infallible>(
                                    route_hub_request(req, addr, st_req).await,
                                )
                            }
                        });
                        if let Some(tls) = acceptor {
                            if let Ok(tls_stream) = tls.accept(stream).await {
                                let io = TokioIo::new(tls_stream);
                                let _ = hyper::server::conn::http1::Builder::new()
                                    .serve_connection(io, service)
                                    .with_upgrades()
                                    .await;
                            }
                        } else {
                            let io = TokioIo::new(stream);
                            let _ = hyper::server::conn::http1::Builder::new()
                                .serve_connection(io, service)
                                .with_upgrades()
                                .await;
                        }
                    });
                }
            }
        }
    });

    Ok(HubServerHandle {
        addr,
        hub_id: config.hub_id,
        hub_ssh_public_key,
        hub_ssh_fingerprint,
        db,
        vault,
        bridge,
        shutdown: Some(tx),
    })
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

async fn read_hub_body(req: Request<Incoming>) -> std::result::Result<Bytes, StatusCode> {
    let collected = req
        .into_body()
        .collect()
        .await
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    let bytes = collected.to_bytes();
    if bytes.len() > MAX_HUB_BODY_BYTES {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    Ok(bytes)
}

#[allow(clippy::result_large_err)]
fn verify_control_headers(
    state: &HubState,
    method: &Method,
    path: &str,
    headers: &HeaderMap,
    body: &[u8],
) -> std::result::Result<(String, i64, String), Response<HttpBody>> {
    let now = crate::time::now_secs();
    let Some(device_id) = header_str(headers, HDR_DEVICE_ID) else {
        return Err(json_response(StatusCode::UNAUTHORIZED, json!({"error": "missing_device_id"}), false));
    };
    let Some(ts) = header_str(headers, HDR_TIMESTAMP).and_then(|s| s.parse::<i64>().ok()) else {
        return Err(json_response(StatusCode::UNAUTHORIZED, json!({"error": "invalid_timestamp"}), false));
    };
    let Some(nonce) = header_str(headers, HDR_NONCE) else {
        return Err(json_response(StatusCode::UNAUTHORIZED, json!({"error": "missing_nonce"}), false));
    };
    let Some(sig) = header_str(headers, HDR_SIGNATURE) else {
        return Err(json_response(StatusCode::UNAUTHORIZED, json!({"error": "missing_signature"}), false));
    };
    if !verify_hub_http(&state.pairing_secret, method.as_str(), path, device_id, ts, nonce, body, sig) {
        return Err(json_response(StatusCode::UNAUTHORIZED, json!({"error": "invalid_signature"}), false));
    }
    if !state.replay.check_and_record(nonce, ts, now) {
        return Err(json_response(StatusCode::UNAUTHORIZED, json!({"error": "replay_rejected"}), false));
    }
    Ok((device_id.to_string(), ts, nonce.to_string()))
}

async fn route_hub_request(
    req: Request<Incoming>,
    addr: SocketAddr,
    state: Arc<HubState>,
) -> Response<HttpBody> {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let headers = req.headers().clone();

    // 1. ACME HTTP-01 挑战响应（严格限定 token 字符集，防路径遍历）
    if method == Method::GET
        && let Some(token) = path.strip_prefix("/.well-known/acme-challenge/")
    {
        if let Some(root) = &state.acme_webroot
            && (8..=128).contains(&token.len())
            && token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            let file = root.join(token);
            if let Ok(content) = fs::read(&file) {
                return Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
                    .body(full_body(content))
                    .expect("valid acme response");
            }
        }
        return json_response(StatusCode::NOT_FOUND, json!({"error": "not_found"}), false);
    }

    // 2. 桌面端双向认证反向挂载 WebSocket（`GET /hub/desktop/ws`）
    if method == Method::GET && path == "/hub/desktop/ws" {
        return handle_desktop_ws_upgrade(req, state);
    }

    // 3. Hub 受保护控制接口（全部校验 HMAC-SHA256 + 防重放）
    if path.starts_with("/hub/v1/") {
        let Ok(body) = read_hub_body(req).await else {
            return json_response(StatusCode::BAD_REQUEST, json!({"error": "invalid_body"}), false);
        };
        let (device_id, ts, nonce) = match verify_control_headers(&state, &method, &path, &headers, &body) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
        let mut resp = match (method, path.as_str()) {
            (Method::POST, "/hub/v1/pair") => handle_hub_pair(&state, &device_id, &body),
            (Method::POST, "/hub/v1/sync") => handle_hub_sync(&state, &body),
            (Method::POST, "/hub/v1/revocation") => handle_hub_revocation(&state, &body),
            (Method::POST, "/hub/v1/credentials") => handle_hub_credentials(&state, &body),
            (Method::GET, "/hub/v1/status") => handle_hub_status(&state),
            _ => json_response(StatusCode::NOT_FOUND, json!({"error": "not_found"}), false),
        };
        let proof = sign_ws_hub_proof(&state.pairing_secret, &state.hub_id, &device_id, ts, &nonce, "http");
        if let Ok(val) = HeaderValue::from_str(&proof) {
            resp.headers_mut().insert(HDR_HUB_PROOF, val);
        }
        return resp;
    }

    // 4. 其余路由（`/health`、`/.well-known/oauth-*`、`/oauth/*`、`/mcp`）复用 `PublicServer` 同一实现
    handle_http_request(req, addr, Arc::clone(&state.issuer_override), Arc::clone(&state.mcp_ctx)).await
}

fn handle_desktop_ws_upgrade(req: Request<Incoming>, state: Arc<HubState>) -> Response<HttpBody> {
    let headers = req.headers();
    let now = crate::time::now_secs();
    let is_upgrade = header_str(headers, "upgrade")
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
    let Some(ws_key) = header_str(headers, "sec-websocket-key").map(String::from) else {
        return json_response(StatusCode::BAD_REQUEST, json!({"error": "missing_ws_key"}), false);
    };
    if !is_upgrade {
        return json_response(StatusCode::BAD_REQUEST, json!({"error": "upgrade_required"}), false);
    }
    let Some(device_id) = header_str(headers, HDR_DEVICE_ID).map(String::from) else {
        return json_response(StatusCode::UNAUTHORIZED, json!({"error": "missing_device_id"}), false);
    };
    let Some(ts) = header_str(headers, HDR_TIMESTAMP).and_then(|s| s.parse::<i64>().ok()) else {
        return json_response(StatusCode::UNAUTHORIZED, json!({"error": "invalid_timestamp"}), false);
    };
    let Some(nonce) = header_str(headers, HDR_NONCE).map(String::from) else {
        return json_response(StatusCode::UNAUTHORIZED, json!({"error": "missing_nonce"}), false);
    };
    let Some(sig) = header_str(headers, HDR_SIGNATURE).map(String::from) else {
        return json_response(StatusCode::UNAUTHORIZED, json!({"error": "missing_signature"}), false);
    };
    if !verify_ws_client_auth(&state.pairing_secret, &device_id, ts, &nonce, &ws_key, &sig) {
        return json_response(StatusCode::UNAUTHORIZED, json!({"error": "invalid_signature"}), false);
    }
    if !state.replay.check_and_record(&nonce, ts, now) {
        return json_response(StatusCode::UNAUTHORIZED, json!({"error": "replay_rejected"}), false);
    }

    let accept_key = derive_accept_key(ws_key.as_bytes());
    let hub_proof = sign_ws_hub_proof(
        &state.pairing_secret,
        &state.hub_id,
        &device_id,
        ts,
        &nonce,
        &accept_key,
    );

    let st = Arc::clone(&state);
    let dev_id = device_id.clone();
    tokio::spawn(async move {
        let Ok(upgraded) = hyper::upgrade::on(req).await else {
            return;
        };
        let ws = WebSocketStream::from_raw_socket(TokioIo::new(upgraded), Role::Server, None).await;
        run_desktop_ws_session(ws, dev_id, st).await;
    });

    Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(header::UPGRADE, "websocket")
        .header(header::CONNECTION, "Upgrade")
        .header("Sec-WebSocket-Accept", accept_key)
        .header(HDR_HUB_PROOF, hub_proof)
        .body(full_body(Bytes::new()))
        .expect("valid 101 response")
}

async fn run_desktop_ws_session<S>(ws: WebSocketStream<S>, device_id: String, state: Arc<HubState>)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (mut sink, mut stream) = ws.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<HubWsFrame>();
    state.bridge.attach(device_id.clone(), tx.clone());
    {
        let now_iso = crate::time::now_rfc3339();
        if let Ok(db) = state.db.lock() {
            let _ = db.set_hub_device_online(&device_id, true, &now_iso);
        }
    }

    let writer = tokio::spawn(async move {
        while let Some(frame) = rx.recv().await {
            let Ok(text) = serde_json::to_string(&frame) else {
                continue;
            };
            if sink.send(WsMessage::Text(text.into())).await.is_err() {
                break;
            }
        }
    });

    while let Some(msg) = stream.next().await {
        let Ok(msg) = msg else { break };
        match msg {
            WsMessage::Text(text) => {
                let Ok(frame) = serde_json::from_str::<HubWsFrame>(&text) else {
                    continue;
                };
                match frame {
                    HubWsFrame::Hello {
                        device_id: dev,
                        device_label,
                        desktop_version,
                        auth_revision,
                        last_sync_seq,
                    } => {
                        let now_iso = crate::time::now_rfc3339();
                        let (hub_auth_rev, sync_seq, in_flight) = {
                            let Ok(db) = state.db.lock() else { continue };
                            let _ = db.upsert_hub_device_link(&HubDeviceLink {
                                device_id: dev,
                                device_label,
                                online: true,
                                auth_revision,
                                last_sync_seq,
                                last_seen_at: now_iso,
                                desktop_version: Some(desktop_version),
                            });
                            let rev = db.get_hub_auth_revision().unwrap_or(0);
                            let seq = db.get_hub_config().map(|c| c.last_sync_seq).unwrap_or(0);
                            let active_tasks: Vec<String> = db
                                .list_tasks()
                                .unwrap_or_default()
                                .into_iter()
                                .filter(|t| !t.status.is_ended())
                                .map(|t| t.id)
                                .collect();
                            (rev, seq, active_tasks)
                        };
                        let _ = tx.send(HubWsFrame::HelloAck {
                            hub_id: state.hub_id.clone(),
                            hub_version: HUB_VERSION.into(),
                            auth_revision: hub_auth_rev,
                            sync_seq,
                            hub_ssh_public_key: state.hub_ssh_public_key.clone(),
                            hub_ssh_fingerprint: state.hub_ssh_fingerprint.clone(),
                            in_flight_task_ids: in_flight,
                        });
                    }
                    HubWsFrame::SyncPush { delivery_id, bundle } => {
                        let now_iso = crate::time::now_rfc3339();
                        let outcome = {
                            let Ok(db) = state.db.lock() else { continue };
                            apply_sync_bundle_on_hub(&db, &bundle, &delivery_id, &now_iso)
                        };
                        if let Ok(out) = outcome {
                            state.mcp_ctx.overview_cache.clear();
                            let _ = tx.send(HubWsFrame::SyncAck {
                                delivery_id,
                                applied_seq: out.applied_seq,
                                auth_revision: out.auth_revision,
                                duplicate: out.duplicate,
                                conflicts: out.conflicts,
                                acked_revocation_ids: out.acked_revocation_ids,
                                delta: out.delta,
                            });
                        }
                    }
                    HubWsFrame::RevocationPush { delivery_id, payload } => {
                        let now_iso = crate::time::now_rfc3339();
                        let rev_id = payload.revocation_id.clone();
                        let res = {
                            let Ok(db) = state.db.lock() else { continue };
                            apply_revocation_on_hub(&db, &payload, &delivery_id, &now_iso)
                        };
                        if let Ok(auth_rev) = res {
                            state.mcp_ctx.overview_cache.clear();
                            let _ = tx.send(HubWsFrame::RevocationAck {
                                delivery_id,
                                revocation_id: rev_id,
                                auth_revision: auth_rev,
                            });
                        }
                    }
                    HubWsFrame::ConsentRequest { request_id, prompt } => {
                        if let Ok(pending) = state.bridge.pending.lock()
                            && let Some(call) = pending.get(&request_id) {
                            let _ = call.send(BridgeEvent::Prompt(prompt));
                        }
                    }
                    HubWsFrame::PassthroughResponse {
                        request_id,
                        result,
                        is_error,
                    } => {
                        state.bridge.resolve_passthrough(&request_id, result, is_error);
                    }
                    HubWsFrame::TaskReconcileResponse { items, .. } => {
                        let now_iso = crate::time::now_rfc3339();
                        if let Ok(db) = state.db.lock() {
                            let _ = crate::hub::sync::apply_task_reconciliation(&db, &items, &now_iso);
                        }
                    }
                    HubWsFrame::Ping { ts } => {
                        let _ = tx.send(HubWsFrame::Pong { ts });
                    }
                    _ => {}
                }
            }
            WsMessage::Close(_) => break,
            _ => {}
        }
    }

    writer.abort();
    state.bridge.detach(&device_id);
    if let Ok(db) = state.db.lock() {
        let _ = db.set_hub_device_online(&device_id, false, &crate::time::now_rfc3339());
    }
}

fn handle_hub_pair(state: &HubState, device_id: &str, body: &[u8]) -> Response<HttpBody> {
    let Ok(req) = serde_json::from_slice::<HubPairHttpRequest>(body) else {
        return json_response(StatusCode::BAD_REQUEST, json!({"error": "invalid_pair_request"}), false);
    };
    let now_iso = crate::time::now_rfc3339();
    let Ok(db) = state.db.lock() else {
        return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({"error": "db_unavailable"}), false);
    };
    let auth_rev = db.get_hub_auth_revision().unwrap_or(0);
    let sync_seq = db.get_hub_config().map(|c| c.last_sync_seq).unwrap_or(0);
    let _ = db.upsert_hub_device_link(&HubDeviceLink {
        device_id: device_id.to_string(),
        device_label: req.device_label,
        online: state.bridge.is_desktop_online(),
        auth_revision: auth_rev,
        last_sync_seq: sync_seq,
        last_seen_at: now_iso,
        desktop_version: Some(req.desktop_version),
    });
    let resp = HubPairHttpResponse {
        hub_id: state.hub_id.clone(),
        hub_version: HUB_VERSION.into(),
        hub_ssh_public_key: state.hub_ssh_public_key.clone(),
        hub_ssh_fingerprint: state.hub_ssh_fingerprint.clone(),
        auth_revision: auth_rev,
        sync_seq,
    };
    json_response(StatusCode::OK, serde_json::to_value(resp).unwrap_or(json!({})), false)
}

fn handle_hub_sync(state: &HubState, body: &[u8]) -> Response<HttpBody> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct SyncHttpBody {
        delivery_id: String,
        bundle: HubSyncBundle,
    }
    let Ok(req) = serde_json::from_slice::<SyncHttpBody>(body) else {
        return json_response(StatusCode::BAD_REQUEST, json!({"error": "invalid_sync_body"}), false);
    };
    let now_iso = crate::time::now_rfc3339();
    let Ok(db) = state.db.lock() else {
        return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({"error": "db_unavailable"}), false);
    };
    match apply_sync_bundle_on_hub(&db, &req.bundle, &req.delivery_id, &now_iso) {
        Ok(out) => {
            state.mcp_ctx.overview_cache.clear();
            json_response(
                StatusCode::OK,
                json!({
                    "deliveryId": req.delivery_id,
                    "appliedSeq": out.applied_seq,
                    "authRevision": out.auth_revision,
                    "duplicate": out.duplicate,
                    "conflicts": out.conflicts,
                    "ackedRevocationIds": out.acked_revocation_ids,
                    "delta": out.delta
                }),
                false,
            )
        }
        Err(_) => json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({"error": "sync_failed"}), false),
    }
}

fn handle_hub_revocation(state: &HubState, body: &[u8]) -> Response<HttpBody> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct RevHttpBody {
        delivery_id: String,
        payload: HubRevocationPayload,
    }
    let Ok(req) = serde_json::from_slice::<RevHttpBody>(body) else {
        return json_response(StatusCode::BAD_REQUEST, json!({"error": "invalid_revocation_body"}), false);
    };
    let now_iso = crate::time::now_rfc3339();
    let Ok(db) = state.db.lock() else {
        return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({"error": "db_unavailable"}), false);
    };
    match apply_revocation_on_hub(&db, &req.payload, &req.delivery_id, &now_iso) {
        Ok(auth_rev) => {
            state.mcp_ctx.overview_cache.clear();
            json_response(
                StatusCode::OK,
                json!({
                    "deliveryId": req.delivery_id,
                    "revocationId": req.payload.revocation_id,
                    "authRevision": auth_rev
                }),
                false,
            )
        }
        Err(_) => json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({"error": "revocation_failed"}), false),
    }
}

fn handle_hub_credentials(state: &HubState, body: &[u8]) -> Response<HttpBody> {
    let Ok(req) = serde_json::from_slice::<HubCredentialPushRequest>(body) else {
        return json_response(StatusCode::BAD_REQUEST, json!({"error": "invalid_credential_body"}), false);
    };
    let key = vault_cloud_secret_key(&req.asset_id);
    if req.action == "delete" {
        let _ = state.vault.delete(&key);
        return json_response(StatusCode::OK, json!({"ok": true, "action": "deleted"}), false);
    }
    let material = CloudOfflineSecretMaterial {
        api_token: req.api_token,
        oci_private_key_pem: req.oci_private_key_pem,
    };
    let Ok(serialized) = serde_json::to_string(&material) else {
        return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({"error": "serialize_failed"}), false);
    };
    if state.vault.set(&key, &serialized).is_err() {
        return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({"error": "vault_write_failed"}), false);
    }
    json_response(StatusCode::OK, json!({"ok": true, "action": "stored"}), false)
}

fn handle_hub_status(state: &HubState) -> Response<HttpBody> {
    let Ok(db) = state.db.lock() else {
        return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({"error": "db_unavailable"}), false);
    };
    let auth_rev = db.get_hub_auth_revision().unwrap_or(0);
    let sync_seq = db.get_hub_config().map(|c| c.last_sync_seq).unwrap_or(0);
    let conflicts = db.list_hub_conflicts(false).map(|c| c.len() as u32).unwrap_or(0);
    let resp = HubStatusHttpResponse {
        hub_id: state.hub_id.clone(),
        hub_version: HUB_VERSION.into(),
        desktop_online: state.bridge.is_desktop_online(),
        auth_revision: auth_rev,
        sync_seq,
        hub_ssh_fingerprint: state.hub_ssh_fingerprint.clone(),
        unresolved_conflicts: conflicts,
    };
    json_response(StatusCode::OK, serde_json::to_value(resp).unwrap_or(json!({})), false)
}

#[cfg(test)]
mod p14d_hub_tests {
    use super::*;
    use crate::hub::sync::build_desktop_sync_bundle;
    use crate::model::remote::{RemoteAssetGrant, RemoteReturnScope};
    use crate::remote::oauth;

    #[tokio::test]
    async fn p14d_hub_direct_url_sync_serve_reset_and_session_invalidation() {
        let dir = tempfile::tempdir().unwrap();
        let hub_secret = "p14d-hub-direct-url-secret-0123456789abcdef";
        let mut hub = start_hub_server(HubServerConfig {
            listen_addr: "127.0.0.1:0".into(),
            data_dir: dir.path().to_path_buf(),
            hub_id: "hub_p14d".into(),
            public_url: Some("https://hub.example.test".into()),
            pairing_secret: hub_secret.into(),
            tls_cert_path: None,
            tls_key_path: None,
            acme_webroot: None,
            allow_unauthenticated_initialize: false,
            known_hosts_path: None,
            offline_ssh_runner: None,
            consent_verifier: None,
        })
        .await
        .unwrap();

        // 桌面端创建专属地址并授权 hk_edge，然后同步到 Hub
        let desktop_db = Db::open_in_memory().unwrap();
        let hk = Asset::Vps(crate::testkit::hk_edge());
        desktop_db.upsert_asset(&hk).unwrap();
        let now = 1_766_300_000;
        let now_iso = crate::time::format_rfc3339(now);
        let (mut direct_client, secret_v1) =
            oauth::create_direct_url_client(&desktop_db, "默认专属地址", true, now).unwrap();
        direct_client.asset_grants.push(RemoteAssetGrant {
            asset_id: hk.id().into(),
            allow_read: true,
            allow_query: true,
            allow_change: false,
            allow_dangerous: false,
            include_future_scope: false,
            return_scope: RemoteReturnScope::Full,
        });
        desktop_db.upsert_remote_client(&direct_client).unwrap();
        let auth_rev1 = desktop_db.bump_hub_auth_revision().unwrap();
        let bundle1 = build_desktop_sync_bundle(&desktop_db, &now_iso).unwrap();
        assert_eq!(bundle1.auth_revision, auth_rev1);
        {
            let hub_db = hub.db.lock().unwrap();
            apply_sync_bundle_on_hub(&hub_db, &bundle1, "dlv_p14d_1", &now_iso).unwrap();
        }

        // 全新兼容客户端仅凭 Hub 专属地址完成初始化、列工具与概览查询（免账号/OAuth/配对码/额外请求头）
        let http = reqwest::Client::new();
        let url_v1 = format!("http://127.0.0.1:{}/mcp/{secret_v1}", hub.addr.port());
        let init_resp = http
            .post(&url_v1)
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": { "name": "HubDirectApp", "version": "1.0" } }
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(init_resp.status().as_u16(), 200);
        let sid_v1 = init_resp
            .headers()
            .get("mcp-session-id")
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();

        let ov_resp = http
            .post(&url_v1)
            .header("Mcp-Session-Id", &sid_v1)
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": { "name": "infra_overview", "arguments": {} }
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(ov_resp.status().as_u16(), 200);
        let ov_val: serde_json::Value = ov_resp.json().await.unwrap();
        assert_eq!(ov_val["result"]["structuredContent"]["assets"].as_array().unwrap().len(), 1);

        // 桌面重置专属地址 -> 推送撤销 + 同步新哈希到 Hub：旧地址与旧会话在 Hub 端均立即失效
        let (reset_client, secret_v2, old_hashes) =
            oauth::reset_direct_url_secret(&desktop_db, &direct_client.id, now + 5).unwrap();
        let auth_rev2 = desktop_db.bump_hub_auth_revision().unwrap();
        let now_iso2 = crate::time::format_rfc3339(now + 5);
        {
            let hub_db = hub.db.lock().unwrap();
            apply_revocation_on_hub(
                &hub_db,
                &HubRevocationPayload {
                    revocation_id: "hrev_p14d_reset".into(),
                    auth_revision: auth_rev2,
                    revoked_client_ids: vec![],
                    revoked_token_hashes: old_hashes,
                    narrowed_clients: vec![reset_client],
                },
                "dlv_p14d_rev",
                &now_iso2,
            )
            .unwrap();
            let bundle2 = build_desktop_sync_bundle(&desktop_db, &now_iso2).unwrap();
            apply_sync_bundle_on_hub(&hub_db, &bundle2, "dlv_p14d_2", &now_iso2).unwrap();
        }

        let old_resp = http
            .post(&url_v1)
            .header("Mcp-Session-Id", &sid_v1)
            .json(&json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"}))
            .send()
            .await
            .unwrap();
        assert_eq!(old_resp.status().as_u16(), 401);

        let url_v2 = format!("http://127.0.0.1:{}/mcp/{secret_v2}", hub.addr.port());
        let stale_sid_resp = http
            .post(&url_v2)
            .header("Mcp-Session-Id", &sid_v1)
            .json(&json!({"jsonrpc": "2.0", "id": 4, "method": "tools/list"}))
            .send()
            .await
            .unwrap();
        assert_eq!(stale_sid_resp.status().as_u16(), 401);

        let fresh_resp = http
            .post(&url_v2)
            .json(&json!({"jsonrpc": "2.0", "id": 5, "method": "initialize", "params": {}}))
            .send()
            .await
            .unwrap();
        assert_eq!(fresh_resp.status().as_u16(), 200);

        hub.stop();
    }
}
