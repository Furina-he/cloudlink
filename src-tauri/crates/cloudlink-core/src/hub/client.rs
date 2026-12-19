//! P13a 桌面端到自托管 Hub 的双向认证客户端（HTTP 控制/配对 + `wss://` 反向挂载与指数退避重连）。
//! - 每次连接均双向核验 HMAC-SHA256 签名（桌面校验 Hub 101 响应中的 `X-CloudLink-Hub-Proof`）；
//! - 收到 Hub 透传的 `PassthroughRequest` 后直接调用本机 `McpToolContext`（`dispatch_tool_call`）并回传结果；
//! - 断线按 `2s → 4s → 8s → 16s → 30s` 指数退避重连，重连后自动推送未确认撤销、合并增量并核实任务状态。

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use http::Request;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;

use crate::db::Db;
use crate::execution::Consent;
use crate::remote::consent::{RemoteConsentPrompt, RemoteConsentVerifier};
use crate::error::{AppError, Result};
use crate::hub::crypto::{
    HDR_DEVICE_ID, HDR_HUB_PROOF, HDR_NONCE, HDR_SIGNATURE, HDR_TIMESTAMP, sign_hub_http,
    sign_ws_client_auth, verify_ws_hub_proof,
};
use crate::hub::protocol::{
    HubCredentialPushRequest, HubPairHttpRequest, HubPairHttpResponse, HubRevocationPayload,
    HubMonitorSyncPayload, HubSyncBundle, HubSyncDelta, HubWsFrame, TaskReconcileItem,
};
use crate::hub::sync::{
    apply_hub_delta_on_desktop, apply_task_reconciliation, build_desktop_sync_bundle,
};
use crate::hub::{hub_ws_url, normalize_hub_url};
use crate::model::hub::{HubConnectionState, HubSyncConflict, HubSyncState};
use crate::model::misc::IpcErrorId;
use crate::remote::tools::{McpToolContext, dispatch_tool_call};
use crate::remote::{ensure_tls_provider, random_token};

const BACKOFF_SECS: [u32; 5] = [2, 4, 8, 16, 30];
const HTTP_TIMEOUT: Duration = Duration::from_secs(12);

fn build_http_client() -> Result<reqwest::Client> {
    ensure_tls_provider();
    reqwest::Client::builder()
        .timeout(HTTP_TIMEOUT)
        .user_agent("CloudLink-Desktop/0.9")
        .build()
        .map_err(|e| AppError::internal(format!("hub http client: {e}")))
}

async fn signed_hub_post(
    hub_url: &str,
    path: &str,
    hub_id_expected: Option<&str>,
    pairing_secret: &str,
    device_id: &str,
    body: &[u8],
) -> Result<Value> {
    let base = normalize_hub_url(hub_url)?;
    let url = format!("{base}{path}");
    let ts = crate::time::now_secs();
    let nonce = random_token("hn", 12).map_err(|_| AppError::internal("nonce failed"))?;
    let sig = sign_hub_http(pairing_secret, "POST", path, device_id, ts, &nonce, body);

    let client = build_http_client()?;
    let resp = client
        .post(&url)
        .header("Content-Type", "application/json")
        .header(HDR_DEVICE_ID, device_id)
        .header(HDR_TIMESTAMP, ts.to_string())
        .header(HDR_NONCE, &nonce)
        .header(HDR_SIGNATURE, &sig)
        .body(body.to_vec())
        .send()
        .await
        .map_err(|_| AppError::ipc(IpcErrorId::HubUnreachable))?;

    if resp.status().as_u16() == 401 || resp.status().as_u16() == 403 {
        return Err(AppError::ipc(IpcErrorId::HubAuthFailed));
    }
    if !resp.status().is_success() {
        return Err(AppError::ipc(IpcErrorId::HubUnreachable));
    }
    let hub_proof = resp
        .headers()
        .get(HDR_HUB_PROOF)
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    let raw_text = resp
        .text()
        .await
        .map_err(|_| AppError::ipc(IpcErrorId::HubPairFailed))?;
    let parsed: Value = serde_json::from_str(&raw_text)
        .map_err(|_| AppError::ipc(IpcErrorId::HubPairFailed))?;

    // 双向认证：如果已知 `hub_id`（或响应带回 `hubId`），必须校验 Hub 身份证明头
    let resolved_hub_id = hub_id_expected
        .or_else(|| parsed.get("hubId").and_then(Value::as_str))
        .unwrap_or("");
    if !resolved_hub_id.is_empty() {
        let Some(proof) = hub_proof.as_deref() else {
            return Err(AppError::ipc(IpcErrorId::HubAuthFailed));
        };
        if !verify_ws_hub_proof(pairing_secret, resolved_hub_id, device_id, ts, &nonce, "http", proof) {
            return Err(AppError::ipc(IpcErrorId::HubAuthFailed));
        }
    }
    Ok(parsed)
}

/// 通过双向签名 HTTP 接口完成桌面与 Hub 配对，取回 Hub ID 与专属 SSH 公钥
pub async fn pair_with_hub_http(
    hub_url: &str,
    pairing_secret: &str,
    device_id: &str,
    device_label: &str,
    desktop_version: &str,
) -> Result<HubPairHttpResponse> {
    let body = serde_json::to_vec(&HubPairHttpRequest {
        device_id: device_id.to_string(),
        device_label: device_label.to_string(),
        desktop_version: desktop_version.to_string(),
    })?;
    let val = signed_hub_post(hub_url, "/hub/v1/pair", None, pairing_secret, device_id, &body).await?;
    serde_json::from_value(val).map_err(|_| AppError::ipc(IpcErrorId::HubPairFailed))
}

#[derive(Debug, Clone)]
pub struct HubSyncHttpOutcome {
    pub applied_seq: u64,
    pub auth_revision: u64,
    pub duplicate: bool,
    pub conflicts: Vec<HubSyncConflict>,
    pub acked_revocation_ids: Vec<String>,
    pub delta: HubSyncDelta,
}

/// 经双向签名 HTTP 执行一次显式增量同步
pub async fn sync_with_hub_http(
    hub_url: &str,
    hub_id: &str,
    pairing_secret: &str,
    device_id: &str,
    delivery_id: &str,
    bundle: &HubSyncBundle,
) -> Result<HubSyncHttpOutcome> {
    let body = serde_json::to_vec(&json!({
        "deliveryId": delivery_id,
        "bundle": bundle
    }))?;
    let val = signed_hub_post(
        hub_url,
        "/hub/v1/sync",
        Some(hub_id),
        pairing_secret,
        device_id,
        &body,
    )
    .await?;
    let applied_seq = val.get("appliedSeq").and_then(Value::as_u64).unwrap_or(0);
    let auth_revision = val.get("authRevision").and_then(Value::as_u64).unwrap_or(0);
    let duplicate = val.get("duplicate").and_then(Value::as_bool).unwrap_or(false);
    let conflicts: Vec<HubSyncConflict> = val
        .get("conflicts")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    let acked_revocation_ids: Vec<String> = val
        .get("ackedRevocationIds")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    let delta: HubSyncDelta = val
        .get("delta")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    Ok(HubSyncHttpOutcome {
        applied_seq,
        auth_revision,
        duplicate,
        conflicts,
        acked_revocation_ids,
        delta,
    })
}

/// 经双向签名 HTTP 推送单条撤销指令并等待 Hub 确认
pub async fn push_revocation_http(
    hub_url: &str,
    hub_id: &str,
    pairing_secret: &str,
    device_id: &str,
    delivery_id: &str,
    payload: &HubRevocationPayload,
) -> Result<u64> {
    let body = serde_json::to_vec(&json!({
        "deliveryId": delivery_id,
        "payload": payload
    }))?;
    let val = signed_hub_post(
        hub_url,
        "/hub/v1/revocation",
        Some(hub_id),
        pairing_secret,
        device_id,
        &body,
    )
    .await?;
    Ok(val.get("authRevision").and_then(Value::as_u64).unwrap_or(0))
}

/// 经双向签名受保护通道将单个云平台离机凭据写入或移除出 Hub 加密凭据库
pub async fn push_cloud_credential_http(
    hub_url: &str,
    hub_id: &str,
    pairing_secret: &str,
    device_id: &str,
    req: &HubCredentialPushRequest,
) -> Result<()> {
    let body = serde_json::to_vec(req)?;
    let _ = signed_hub_post(
        hub_url,
        "/hub/v1/credentials",
        Some(hub_id),
        pairing_secret,
        device_id,
        &body,
    )
    .await?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct DesktopHubClientStatus {
    pub connection_state: HubConnectionState,
    pub sync_state: HubSyncState,
    pub hub_version: Option<String>,
    pub reconnect_attempt: u32,
    pub next_retry_sec: Option<u32>,
    pub last_synced_at: Option<String>,
    pub last_error_id: Option<String>,
}

impl Default for DesktopHubClientStatus {
    fn default() -> Self {
        Self {
            connection_state: HubConnectionState::Disconnected,
            sync_state: HubSyncState::Idle,
            hub_version: None,
            reconnect_attempt: 0,
            next_retry_sec: None,
            last_synced_at: None,
            last_error_id: None,
        }
    }
}

pub struct DesktopHubConnectionConfig {
    pub hub_url: String,
    pub hub_id: String,
    pub pairing_secret: String,
    pub device_id: String,
    pub device_label: String,
    pub desktop_version: String,
}

pub struct DesktopHubLinkHandle {
    pub status: Arc<Mutex<DesktopHubClientStatus>>,
    sync_tx: mpsc::Sender<()>,
    revocation_tx: mpsc::UnboundedSender<HubRevocationPayload>,
    shutdown: Option<oneshot::Sender<()>>,
}

struct LinkRequests {
    sync: mpsc::Receiver<()>,
    revocations: mpsc::UnboundedReceiver<HubRevocationPayload>,
}

impl DesktopHubLinkHandle {
    pub fn trigger_sync(&self) {
        // Every snapshot reads current SQLite state, so one queued wakeup covers all edits.
        let _ = self.sync_tx.try_send(());
    }

    pub fn push_revocation(&self, payload: HubRevocationPayload) {
        let _ = self.revocation_tx.send(payload);
    }

    pub fn snapshot(&self) -> DesktopHubClientStatus {
        self.status
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn stop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
    }
}

impl Drop for DesktopHubLinkHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 启动桌面端到自托管 Hub 的持久反向 `wss://` 连接循环（含双向证明核验、透传执行与指数退避重连）
pub fn spawn_desktop_hub_link(
    cfg: DesktopHubConnectionConfig,
    db: Arc<Mutex<Db>>,
    mcp_ctx: Arc<McpToolContext>,
    on_change: Arc<dyn Fn() + Send + Sync>,
) -> DesktopHubLinkHandle {
    ensure_tls_provider();
    let status = Arc::new(Mutex::new(DesktopHubClientStatus {
        connection_state: HubConnectionState::Connecting,
        ..Default::default()
    }));
    let (sync_tx, sync) = mpsc::channel(1);
    let (revocation_tx, revocations) = mpsc::unbounded_channel();
    let mut requests = LinkRequests { sync, revocations };
    let (stop_tx, mut stop_rx) = oneshot::channel::<()>();

    let st = Arc::clone(&status);
    tokio::spawn(async move {
        let mut attempt: u32 = 0;
        loop {
            if stop_rx.try_recv().is_ok() {
                break;
            }
            {
                if let Ok(mut g) = st.lock() {
                    g.connection_state = if attempt == 0 {
                        HubConnectionState::Connecting
                    } else {
                        HubConnectionState::Reconnecting
                    };
                    g.reconnect_attempt = attempt;
                    g.next_retry_sec = None;
                }
            }
            on_change();

            let res = run_single_ws_connection(&cfg, &db, &mcp_ctx, &st, &mut requests, &mut stop_rx, &on_change).await;
            match res {
                Ok(true) => {
                    // 收到主动停止信号
                    break;
                }
                Ok(false) => {
                    attempt = 1;
                }
                Err(err_id) => {
                    attempt = attempt.saturating_add(1);
                    if let Ok(mut g) = st.lock() {
                        g.connection_state = HubConnectionState::Reconnecting;
                        g.last_error_id = Some(err_id);
                        g.reconnect_attempt = attempt;
                    }
                }
            }
            let delay_sec = BACKOFF_SECS[(attempt.saturating_sub(1) as usize).min(BACKOFF_SECS.len() - 1)];
            if let Ok(mut g) = st.lock() {
                g.next_retry_sec = Some(delay_sec);
            }
            on_change();

            tokio::select! {
                _ = &mut stop_rx => break,
                _ = tokio::time::sleep(Duration::from_secs(u64::from(delay_sec))) => {}
            }
        }
        if let Ok(mut g) = st.lock() {
            g.connection_state = HubConnectionState::Disconnected;
            g.next_retry_sec = None;
        }
        on_change();
    });

    DesktopHubLinkHandle {
        status,
        sync_tx,
        revocation_tx,
        shutdown: Some(stop_tx),
    }
}

// The decision channel belongs to this connection and one exact prompt. Dropping
// the socket drops its senders, so an old reply cannot authorize a retried call.
struct ForwardedConsent {
    request_id: String,
    tx: mpsc::UnboundedSender<HubWsFrame>,
    reply: Mutex<std::sync::mpsc::Receiver<(String, String)>>,
}

impl RemoteConsentVerifier for ForwardedConsent {
    fn request_once(&self, prompt: &RemoteConsentPrompt, supported: bool) -> Consent {
        if !supported || self.tx.send(HubWsFrame::ConsentRequest {
            request_id: self.request_id.clone(), prompt: prompt.clone(),
        }).is_err() { return Consent::Unverified; }
        let Ok(rx) = self.reply.lock() else { return Consent::Unverified; };
        let Ok((id, decision)) = rx.recv_timeout(Duration::from_secs(100)) else { return Consent::Unverified; };
        if id != prompt.request_id { return Consent::Unverified; }
        match decision.as_str() {
            "once" => Consent::Once,
            "rejected" => Consent::Rejected,
            "cancelled" => Consent::Cancelled,
            _ => Consent::Unverified,
        }
    }
}

async fn run_single_ws_connection(
    cfg: &DesktopHubConnectionConfig,
    db: &Arc<Mutex<Db>>,
    mcp_ctx: &Arc<McpToolContext>,
    status: &Arc<Mutex<DesktopHubClientStatus>>,
    requests: &mut LinkRequests,
    stop_rx: &mut oneshot::Receiver<()>,
    on_change: &Arc<dyn Fn() + Send + Sync>,
) -> std::result::Result<bool, String> {
    let ws_url = hub_ws_url(&cfg.hub_url).map_err(|_| "hub-url-invalid".to_string())?;
    let ts = crate::time::now_secs();
    let nonce = random_token("wsn", 12).map_err(|_| "nonce-failed".to_string())?;
    let mut req: Request<()> = ws_url
        .into_client_request()
        .map_err(|_| "ws-request-invalid".to_string())?;
    let ws_key = req
        .headers()
        .get("sec-websocket-key")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let sig = sign_ws_client_auth(&cfg.pairing_secret, &cfg.device_id, ts, &nonce, &ws_key);
    req.headers_mut()
        .insert(HDR_DEVICE_ID, cfg.device_id.parse().map_err(|_| "bad-header".to_string())?);
    req.headers_mut()
        .insert(HDR_TIMESTAMP, ts.to_string().parse().map_err(|_| "bad-header".to_string())?);
    req.headers_mut()
        .insert(HDR_NONCE, nonce.parse().map_err(|_| "bad-header".to_string())?);
    req.headers_mut()
        .insert(HDR_SIGNATURE, sig.parse().map_err(|_| "bad-header".to_string())?);

    let (ws_stream, resp) = tokio_tungstenite::connect_async(req)
        .await
        .map_err(|_| "hub-unreachable".to_string())?;

    // 双向认证：严格核验 101 响应里的 `X-CloudLink-Hub-Proof`
    let expected_accept = derive_accept_key(ws_key.as_bytes());
    let Some(proof) = resp
        .headers()
        .get(HDR_HUB_PROOF)
        .and_then(|v| v.to_str().ok())
    else {
        return Err("hub-auth-proof-missing".into());
    };
    if !verify_ws_hub_proof(
        &cfg.pairing_secret,
        &cfg.hub_id,
        &cfg.device_id,
        ts,
        &nonce,
        &expected_accept,
        proof,
    ) {
        return Err("hub-auth-proof-invalid".into());
    }

    let (mut sink, mut stream) = ws_stream.split();
    let (auth_rev, sync_seq) = {
        let guard = db.lock().map_err(|_| "db-lock".to_string())?;
        (
            guard.get_hub_auth_revision().unwrap_or(0),
            guard.get_hub_config().map(|c| c.last_sync_seq).unwrap_or(0),
        )
    };
    let hello = HubWsFrame::Hello {
        device_id: cfg.device_id.clone(),
        device_label: cfg.device_label.clone(),
        desktop_version: cfg.desktop_version.clone(),
        auth_revision: auth_rev,
        last_sync_seq: sync_seq,
    };
    send_ws_frame(&mut sink, &hello).await?;

    if let Ok(mut g) = status.lock() {
        g.connection_state = HubConnectionState::Connected;
        g.sync_state = HubSyncState::Syncing;
        g.reconnect_attempt = 0;
        g.next_retry_sec = None;
        g.last_error_id = None;
    }
    on_change();

    // 连上后立即推送一份权威同步包（含待确认撤销）
    let _ = requests.sync.try_recv();
    let mut pending = Some(push_sync_over_ws(&mut sink, db).await?);

    let mut heartbeat = tokio::time::interval(Duration::from_secs(20));
    heartbeat.tick().await;
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<HubWsFrame>();
    let mut replies = std::collections::HashMap::<String, std::sync::mpsc::Sender<(String, String)>>::new();

    loop {
        tokio::select! {
            _ = &mut *stop_rx => {
                let _ = sink.send(WsMessage::Close(None)).await;
                return Ok(true);
            }
            Some(frame) = out_rx.recv() => {
                if let HubWsFrame::PassthroughResponse { request_id, .. } = &frame {
                    replies.remove(request_id);
                }
                send_ws_frame(&mut sink, &frame).await?;
            }
            _ = heartbeat.tick() => {
                if let Some((_, sent, _)) = &pending {
                    if sent.elapsed() >= Duration::from_secs(20) {
                        return Err("sync-ack-timeout".into());
                    }
                } else {
                    pending = Some(push_sync_over_ws(&mut sink, db).await?);
                }
                send_ws_frame(&mut sink, &HubWsFrame::Ping { ts: crate::time::now_secs() }).await?;
            }
            Some(()) = requests.sync.recv(), if pending.is_none() => {
                if let Ok(mut g) = status.lock() {
                    g.sync_state = HubSyncState::Syncing;
                }
                pending = Some(push_sync_over_ws(&mut sink, db).await?);
            }
            Some(payload) = requests.revocations.recv() => {
                let frame = HubWsFrame::RevocationPush {
                    delivery_id: crate::new_id("hrev"),
                    payload,
                };
                send_ws_frame(&mut sink, &frame).await?;
            }
            next = stream.next() => {
                let Some(Ok(msg)) = next else {
                    return Ok(false);
                };
                match msg {
                    WsMessage::Text(text) => {
                        let Ok(frame) = serde_json::from_str::<HubWsFrame>(&text) else { continue };
                        match frame {
                            HubWsFrame::HelloAck { hub_version, in_flight_task_ids, .. } => {
                                if let Ok(mut g) = status.lock() {
                                    g.hub_version = Some(hub_version);
                                }
                                // 重连先核实 Hub 上标记进行中的任务在桌面执行端上的真实状态
                                if !in_flight_task_ids.is_empty() {
                                    let items = reconcile_local_tasks(db, mcp_ctx, &in_flight_task_ids);
                                    let _ = send_ws_frame(&mut sink, &HubWsFrame::TaskReconcileResponse {
                                        delivery_id: crate::new_id("hrec"),
                                        items,
                                    }).await;
                                }
                                on_change();
                            }
                            HubWsFrame::SyncAck {
                                delivery_id,
                                conflicts,
                                acked_revocation_ids,
                                delta,
                                ..
                            } => {
                                let now_iso = crate::time::now_rfc3339();
                                if pending.as_ref().is_none_or(|(id, _, _)| id != &delivery_id) {
                                    continue;
                                }
                                let (local_conflicts, more) = {
                                    let guard = db.lock().map_err(|_| "db-lock".to_string())?;
                                    let found = apply_hub_delta_on_desktop(&guard, &delta, &format!("delta_{delivery_id}"), &now_iso)
                                        .map_err(|_| "sync-apply-failed".to_string())?;
                                    guard.ack_hub_sync(&acked_revocation_ids, &now_iso)
                                        .map_err(|_| "sync-ack-failed".to_string())?;
                                    crate::memory::retry_pending_sync(&mcp_ctx.paths, &guard, crate::time::now_secs());
                                    let more = if let Some((_, _, Some(page))) = &pending {
                                        guard.ack_monitor_page(page, &delta, &now_iso).map_err(|_| "monitor-ack-failed".to_string())?
                                    } else { false };
                                    (found, more)
                                };
                                pending = if more { Some(push_sync_over_ws(&mut sink, db).await?) } else { None };
                                if let Ok(mut g) = status.lock() {
                                    g.last_synced_at = Some(now_iso);
                                    g.sync_state = if more || !requests.sync.is_empty() {
                                        HubSyncState::PendingSync
                                    } else if !conflicts.is_empty() || !local_conflicts.is_empty() {
                                        HubSyncState::Conflict
                                    } else {
                                        HubSyncState::Synced
                                    };
                                }
                                on_change();
                            }
                            HubWsFrame::RevocationAck { revocation_id, .. } => {
                                let now_iso = crate::time::now_rfc3339();
                                if let Ok(guard) = db.lock() {
                                    let _ = guard.ack_pending_revocation(&revocation_id, &now_iso);
                                }
                                on_change();
                            }
                            HubWsFrame::PassthroughRequest {
                                request_id,
                                client_id,
                                supports_elicitation,
                                tool_name,
                                arguments,
                                ..
                            } => {
                                let (send, receive) = std::sync::mpsc::channel();
                                replies.insert(request_id.clone(), send);
                                let ctx = McpToolContext {
                                    paths: mcp_ctx.paths.clone(), db: Arc::clone(db),
                                    infra_executor: Arc::clone(&mcp_ctx.infra_executor),
                                    delegation: Arc::clone(&mcp_ctx.delegation),
                                    consent_verifier: Arc::new(ForwardedConsent {
                                        request_id: request_id.clone(), tx: out_tx.clone(), reply: Mutex::new(receive),
                                    }),
                                    overview_cache: Default::default(), desktop_bridge: None,
                                };
                                let tx = out_tx.clone();
                                tokio::task::spawn_blocking(move || {
                                    let result = dispatch_tool_call(&ctx, &client_id, &tool_name, &arguments, supports_elicitation, crate::time::now_secs());
                                    let is_error = result.get("isError").and_then(Value::as_bool).unwrap_or(false);
                                    let _ = tx.send(HubWsFrame::PassthroughResponse { request_id, result, is_error });
                                });
                            }
                            HubWsFrame::ConsentReply { request_id, prompt_id, decision } => {
                                if let Some(tx) = replies.remove(&request_id) {
                                    let _ = tx.send((prompt_id, decision));
                                }
                            }
                            HubWsFrame::Ping { ts } => {
                                let _ = send_ws_frame(&mut sink, &HubWsFrame::Pong { ts }).await;
                            }
                            _ => {}
                        }
                    }
                    WsMessage::Close(_) => return Ok(false),
                    _ => {}
                }
            }
        }
    }
}

async fn send_ws_frame<S>(
    sink: &mut futures_util::stream::SplitSink<tokio_tungstenite::WebSocketStream<S>, WsMessage>,
    frame: &HubWsFrame,
) -> std::result::Result<(), String>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let text = serde_json::to_string(frame).map_err(|_| "serialize-failed".to_string())?;
    sink.send(WsMessage::Text(text.into()))
        .await
        .map_err(|_| "ws-send-failed".to_string())
}

async fn push_sync_over_ws<S>(
    sink: &mut futures_util::stream::SplitSink<tokio_tungstenite::WebSocketStream<S>, WsMessage>,
    db: &Arc<Mutex<Db>>,
) -> std::result::Result<(String, std::time::Instant, Option<HubMonitorSyncPayload>), String>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let now_iso = crate::time::now_rfc3339();
    let bundle = {
        let guard = db.lock().map_err(|_| "db-lock".to_string())?;
        build_desktop_sync_bundle(&guard, &now_iso).map_err(|e| e.to_string())?
    };
    let delivery_id = crate::new_id("hsync");
    let frame = HubWsFrame::SyncPush {
        delivery_id: delivery_id.clone(),
        bundle,
    };
    send_ws_frame(sink, &frame).await?;
    let HubWsFrame::SyncPush { bundle, .. } = frame else { unreachable!() };
    Ok((delivery_id, std::time::Instant::now(), bundle.monitor))
}

fn reconcile_local_tasks(
    db: &Arc<Mutex<Db>>,
    mcp_ctx: &Arc<McpToolContext>,
    task_ids: &[String],
) -> Vec<TaskReconcileItem> {
    let now_iso = crate::time::now_rfc3339();
    let Ok(guard) = db.lock() else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for tid in task_ids {
        let Ok(Some(task)) = guard.get_task(tid) else {
            continue;
        };
        let last_run_id = task.runs.last().map(|r| r.id.clone());
        if !crate::memory::tasks::has_active_delegation(&task) { continue; }
        let still_running = last_run_id.as_ref().is_some_and(|id| mcp_ctx.delegation.is_active_run(tid, id));
        items.push(TaskReconcileItem {
            task_id: task.id.clone(),
            last_run_id,
            still_running,
            verified_status: if still_running {
                task.status.as_str().to_string()
            } else {
                "needs-verification".to_string()
            },
            summary: (!still_running).then(|| {
                "Desktop reconnected; previous task run is no longer active and requires verification".into()
            }),
        });
    }
    let _ = apply_task_reconciliation(&guard, &items, &now_iso);
    items
}
