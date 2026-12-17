//! P12a–b 远程接入桌面管理与运行协调（`PublicServer` + 托管 `cloudflared` + 凭据库隔离 Named Token）。
//! 管理面仍严格保留在 Tauri IPC 中，绝不暴露到 `PublicServer` 端口。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde_json::json;

use super::Backend;
use crate::error::{AppError, Result};
use crate::model::misc::{ActivityKind, ActivityMessageId, IpcErrorId};
use crate::model::remote::*;
use crate::params;
use crate::remote::consent::{FailClosedConsentVerifier, SharedConsentVerifier};
use crate::remote::oauth;
use crate::remote::server::{PublicServerHandle, start_public_server};
use crate::remote::tools::McpToolContext;
use crate::remote::tunnel::{
    FakeTunnelRuntime, RunningTunnel, SystemTunnelRuntime, TunnelRuntime, TunnelStateMachine, normalize_named_hostname,
};
use crate::remote::{InfraCommandExecutor, InfraExecOutput, InfraExecRequest, is_grant_expansion};

const NAMED_TUNNEL_SECRET_KEY: &str = "remote:named-tunnel-token";

/// 桌面端执行适配器：转发至受管 `cloudlink-guard`（真实环境）或隔离假执行器（测试/隔离模式）
struct DesktopInfraExecutor {
    isolated: bool,
    guard_bin: std::path::PathBuf,
}

impl InfraCommandExecutor for DesktopInfraExecutor {
    fn execute(&self, req: &InfraExecRequest) -> std::result::Result<InfraExecOutput, String> {
        if self.isolated || cfg!(test) {
            return Ok(InfraExecOutput {
                exit_code: Some(0),
                stdout: format!("[isolated] {} {} ({})", req.entry, req.args.join(" "), req.asset_id),
                stderr: String::new(),
                duration_ms: 12,
                timed_out: false,
            });
        }
        if !self.guard_bin.is_file() {
            return Err("execution-unavailable".into());
        }
        let started = Instant::now();
        let mut cmd = std::process::Command::new(&self.guard_bin);
        cmd.arg(&req.entry)
            .arg("--env")
            .arg(&req.env_id)
            .arg("--asset")
            .arg(&req.asset_id)
            .arg("--timeout")
            .arg(req.timeout_sec.to_string());
        if let Some(tool) = &req.tool {
            cmd.arg("--tool").arg(tool);
        }
        cmd.arg("--").args(&req.args);
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let out = cmd.output().map_err(|e| format!("spawn-failed: {e}"))?;
        let duration_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
        Ok(InfraExecOutput {
            exit_code: out.status.code(),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            duration_ms,
            timed_out: false,
        })
    }
}

pub(super) struct RemoteService {
    tunnel_runtime: Arc<dyn TunnelRuntime>,
    infra_executor: Arc<dyn InfraCommandExecutor>,
    consent_verifier: SharedConsentVerifier,
    tokio_rt: Mutex<Option<tokio::runtime::Runtime>>,
    server: Mutex<Option<PublicServerHandle>>,
    tunnel: Mutex<Option<Box<dyn RunningTunnel>>>,
    tunnel_sm: Mutex<TunnelStateMachine>,
    issuer_override: Arc<Mutex<Option<String>>>,
    status_revision: AtomicU64,
    downloading: AtomicBool,
}

impl RemoteService {
    pub(super) fn new(paths: &crate::paths::Paths, isolated: bool) -> Self {
        let tunnel_runtime: Arc<dyn TunnelRuntime> = if isolated || cfg!(test) {
            Arc::new(FakeTunnelRuntime::installed(
                "https://cloudlink-local.trycloudflare.com",
            ))
        } else {
            Arc::new(SystemTunnelRuntime)
        };
        let infra_executor: Arc<dyn InfraCommandExecutor> = Arc::new(DesktopInfraExecutor {
            isolated,
            guard_bin: crate::guard::executable_path(paths),
        });
        Self {
            tunnel_runtime,
            infra_executor,
            consent_verifier: Arc::new(FailClosedConsentVerifier),
            tokio_rt: Mutex::new(None),
            server: Mutex::new(None),
            tunnel: Mutex::new(None),
            tunnel_sm: Mutex::new(TunnelStateMachine::default()),
            issuer_override: Arc::new(Mutex::new(None)),
            status_revision: AtomicU64::new(1),
            downloading: AtomicBool::new(false),
        }
    }

    fn ensure_runtime(&self) -> Result<tokio::runtime::Handle> {
        let mut guard = self
            .tokio_rt
            .lock()
            .map_err(|_| AppError::internal("remote runtime unavailable"))?;
        if guard.is_none() {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .map_err(|e| AppError::internal(format!("could not build remote runtime: {e}")))?;
            *guard = Some(rt);
        }
        Ok(guard.as_ref().unwrap().handle().clone())
    }
}

pub(super) fn local_device_identity(isolated: bool) -> (String, String) {
    if isolated || cfg!(test) {
        return ("local".into(), "本机".into());
    }
    let host = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "本机".into());
    let id = format!("dev_{}", &crate::remote::hash_secret(&host)[..12]);
    (id, host)
}

impl Backend {
    fn remote_status_snapshot(&self) -> RemoteServerStatus {
        let mut cf = self.remote.tunnel_runtime.detect(&self.paths);
        cf.downloading = self.remote.downloading.load(Ordering::SeqCst);
        let listen_addr = self
            .remote
            .server
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|h| h.addr.to_string()));
        let running = listen_addr.is_some();

        // 若隧道进程已启动则刷新最新 URL 或断线重连状态
        let mut sm = self.remote.tunnel_sm.lock().unwrap_or_else(|e| e.into_inner());
        if let Ok(mut t_guard) = self.remote.tunnel.lock()
            && let Some(tun) = t_guard.as_mut()
        {
            if let Some(url) = tun.public_url() {
                sm.mark_running(Some(url.clone()));
                if let Ok(mut ov) = self.remote.issuer_override.lock() {
                    *ov = Some(url);
                }
            } else if !tun.poll_alive() {
                sm.mark_disconnected("tunnel-exited");
                *t_guard = None;
            }
        }
        RemoteServerStatus {
            running,
            listen_addr,
            public_url: sm.public_url.clone(),
            tunnel_state: sm.state,
            tunnel_error_id: sm.error_id.clone(),
            reconnect_attempt: sm.reconnect_attempt,
            next_retry_sec: sm.next_retry_sec,
            cloudflared: cf,
            revision: self.remote.status_revision.load(Ordering::SeqCst),
            checked_at: crate::time::now_rfc3339(),
        }
    }

    fn emit_remote_changed(&self) {
        let rev = self.remote.status_revision.fetch_add(1, Ordering::SeqCst) + 1;
        if let Ok(overview) = self.get_remote_overview() {
            self.emit("remote://changed", &json!({ "overview": overview, "revision": rev }));
        }
    }

    pub fn get_remote_overview(&self) -> Result<RemoteOverview> {
        let db = self.database()?;
        let config = db.get_remote_config()?;
        let clients = db.list_remote_clients()?;
        drop(db);
        let status = self.remote_status_snapshot();
        let (device_id, device_label) = local_device_identity(self.paths.isolated);
        Ok(RemoteOverview {
            config,
            status,
            clients,
            device_id,
            device_label,
        })
    }

    pub fn update_remote_config(&self, patch: RemoteConfigPatch) -> Result<RemoteOverview> {
        // Named Tunnel Token 绝不持锁访问系统凭据库（CC-SWITCH §3.1）
        let token_action = patch.named_tunnel_token.clone();
        if let Some(tok) = &token_action {
            let _vault = self
                .vault_writes
                .lock()
                .map_err(|_| AppError::internal("vault state unavailable"))?;
            if tok.trim().is_empty() {
                self.credentials.delete(NAMED_TUNNEL_SECRET_KEY)?;
            } else {
                let secret = crate::secret::SecretString::new(tok.trim().to_string())
                    .map_err(|_| AppError::ipc(IpcErrorId::TunnelConfigInvalid))?;
                self.credentials.set(NAMED_TUNNEL_SECRET_KEY, &secret)?;
            }
        }

        let _edit = self.edit()?;
        let mut config = self.database()?.get_remote_config()?;
        if let Some(expected) = patch.expected_revision
            && config.revision != expected
        {
            return Err(AppError::ipc_with(
                IpcErrorId::RemoteStale,
                params! {"expected" => expected as i64, "actual" => config.revision as i64},
            ));
        }

        let was_enabled = config.enabled;
        if let Some(enabled) = patch.enabled {
            config.enabled = enabled;
        }
        if let Some(mode) = patch.tunnel_mode {
            config.tunnel_mode = mode;
        }
        if let Some(tok) = token_action {
            config.named_tunnel_token_configured = !tok.trim().is_empty();
        }
        if let Some(host) = patch.named_tunnel_hostname {
            if host.trim().is_empty() {
                config.named_tunnel_hostname = None;
            } else {
                let normalized =
                    normalize_named_hostname(&host).ok_or_else(|| AppError::ipc(IpcErrorId::TunnelConfigInvalid))?;
                config.named_tunnel_hostname = Some(normalized);
            }
        }
        if let Some(port) = patch.public_port {
            config.public_port = port;
        }
        if let Some(unauth) = patch.allow_unauthenticated_initialize {
            config.allow_unauthenticated_initialize = unauth;
        }
        if config.enabled {
            TunnelStateMachine::validate_config(&config, config.named_tunnel_token_configured)
                .map_err(|_| AppError::ipc(IpcErrorId::TunnelConfigInvalid))?;
        }
        config.revision += 1;
        self.database()?.put_remote_config(&config)?;

        if config.enabled != was_enabled {
            self.activity(
                ActivityKind::Remote,
                if config.enabled {
                    ActivityMessageId::RemoteEnabled
                } else {
                    ActivityMessageId::RemoteDisabled
                },
                None,
                params! {},
                true,
            )?;
        }
        drop(_edit);

        if config.enabled {
            let _ = self.start_remote_server();
        } else {
            let _ = self.stop_remote_server();
        }
        self.emit_remote_changed();
        self.get_remote_overview()
    }

    pub fn download_cloudflared(&self) -> Result<RemoteOverview> {
        self.remote.downloading.store(true, Ordering::SeqCst);
        self.emit_remote_changed();
        let res = self.remote.tunnel_runtime.download(&self.paths);
        self.remote.downloading.store(false, Ordering::SeqCst);
        match res {
            Ok(_) => {
                self.emit_remote_changed();
                self.get_remote_overview()
            }
            Err(_) => {
                self.emit_remote_changed();
                Err(AppError::ipc(IpcErrorId::TunnelDownloadFailed))
            }
        }
    }

    pub fn start_remote_server(&self) -> Result<RemoteOverview> {
        let config = self.database()?.get_remote_config()?;
        if !config.enabled {
            return Err(AppError::ipc(IpcErrorId::RemoteDisabled));
        }
        TunnelStateMachine::validate_config(&config, config.named_tunnel_token_configured)
            .map_err(|_| AppError::ipc(IpcErrorId::TunnelConfigInvalid))?;

        let named_token = if config.tunnel_mode == RemoteTunnelMode::Named {
            self.credentials.get(NAMED_TUNNEL_SECRET_KEY)?
        } else {
            None
        };

        // 1. 启动仅监听 127.0.0.1 的物理隔离 PublicServer
        let port = {
            let mut srv_guard = self
                .remote
                .server
                .lock()
                .map_err(|_| AppError::internal("remote server lock poisoned"))?;
            if let Some(existing) = srv_guard.as_ref() {
                existing.addr.port()
            } else {
                let handle = self.remote.ensure_runtime()?;
                let ctx = Arc::new(McpToolContext {
                    paths: self.paths.clone(),
                    db: Arc::clone(&self.db),
                    infra_executor: Arc::clone(&self.remote.infra_executor),
                    consent_verifier: Arc::clone(&self.remote.consent_verifier),
                    delegation: Arc::clone(&self.delegation.manager),
                    overview_cache: Default::default(),
                });
                let issuer = Arc::clone(&self.remote.issuer_override);
                let srv = handle
                    .block_on(start_public_server(config.public_port, issuer, ctx))
                    .map_err(|_| AppError::ipc(IpcErrorId::RemotePortUnavailable))?;
                let p = srv.addr.port();
                *srv_guard = Some(srv);
                p
            }
        };

        // 2. 启动托管 cloudflared 隧道（如尚未安装则保留本机监听并报告缺失）
        let cf = self.remote.tunnel_runtime.detect(&self.paths);
        if let Some(bin) = cf.path.as_deref() {
            if let Ok(mut sm) = self.remote.tunnel_sm.lock() {
                sm.mark_starting();
            }
            match self.remote.tunnel_runtime.spawn_tunnel(
                std::path::Path::new(bin),
                port,
                config.tunnel_mode,
                named_token.as_ref().map(|s| s.expose()),
                config.named_tunnel_hostname.as_deref(),
            ) {
                Ok(tun) => {
                    let url = tun.public_url();
                    if let Ok(mut guard) = self.remote.tunnel.lock() {
                        *guard = Some(tun);
                    }
                    if let Ok(mut ov) = self.remote.issuer_override.lock() {
                        *ov = url.clone();
                    }
                    if let Ok(mut sm) = self.remote.tunnel_sm.lock() {
                        if url.is_some() {
                            sm.mark_running(url);
                        } else {
                            sm.mark_starting();
                        }
                    }
                    let _ = self.activity(
                        ActivityKind::Remote,
                        ActivityMessageId::TunnelConnected,
                        None,
                        params! {},
                        true,
                    );
                }
                Err(err_id) => {
                    if let Ok(mut sm) = self.remote.tunnel_sm.lock() {
                        sm.mark_error(err_id);
                    }
                    let _ = self.activity(
                        ActivityKind::Remote,
                        ActivityMessageId::TunnelError,
                        None,
                        params! {},
                        false,
                    );
                }
            }
        } else if let Ok(mut sm) = self.remote.tunnel_sm.lock() {
            sm.mark_error("tunnel-binary-missing");
        }

        self.emit_remote_changed();
        self.get_remote_overview()
    }

    pub fn stop_remote_server(&self) -> Result<RemoteOverview> {
        self.stop_remote_on_exit();
        self.emit_remote_changed();
        self.get_remote_overview()
    }

    pub(super) fn stop_remote_on_exit(&self) {
        if let Ok(mut guard) = self.remote.tunnel.lock()
            && let Some(mut tun) = guard.take()
        {
            tun.stop();
        }
        if let Ok(mut guard) = self.remote.server.lock()
            && let Some(mut srv) = guard.take()
        {
            srv.stop();
        }
        if let Ok(mut ov) = self.remote.issuer_override.lock() {
            *ov = None;
        }
        if let Ok(mut sm) = self.remote.tunnel_sm.lock() {
            sm.mark_stopped();
        }
    }

    pub fn create_remote_client(&self, req: CreateRemoteClientRequest) -> Result<CreateRemoteClientResult> {
        let _edit = self.edit()?;
        let now_secs = crate::time::now_secs();
        let (client, bearer_token, pairing_code) = {
            let db = self.database()?;
            oauth::create_remote_client(&db, &req.name, req.preset, req.auth_method, now_secs)?
        };
        self.activity(
            ActivityKind::Remote,
            ActivityMessageId::RemoteClientCreated,
            None,
            params! {"name" => client.name.clone()},
            true,
        )?;
        let status = self.remote_status_snapshot();
        let base_url = status
            .public_url
            .or_else(|| status.listen_addr.map(|a| format!("http://{a}")));
        let mcp_url = base_url.as_ref().map(|u| format!("{}/mcp", u.trim_end_matches('/')));
        let oauth_metadata_url = base_url
            .as_ref()
            .map(|u| format!("{}/.well-known/oauth-protected-resource", u.trim_end_matches('/')));
        drop(_edit);
        self.emit_remote_changed();
        Ok(CreateRemoteClientResult {
            client,
            bearer_token,
            pairing_code,
            mcp_url,
            oauth_metadata_url,
        })
    }

    pub fn update_remote_client_grants(&self, req: UpdateRemoteClientGrantsRequest) -> Result<RemoteClient> {
        let _edit = self.edit()?;
        let mut client = self.database()?.require_remote_client(&req.client_id)?;
        if client.revoked {
            return Err(AppError::ipc(IpcErrorId::ScopeDenied));
        }
        if let Some(expected) = req.expected_revision
            && client.revision != expected
        {
            return Err(AppError::ipc_with(
                IpcErrorId::RemoteStale,
                params! {"expected" => expected as i64, "actual" => client.revision as i64},
            ));
        }
        let expanding = is_grant_expansion(
            &client.asset_grants,
            &req.asset_grants,
            &client.project_grants,
            &req.project_grants,
        );
        if expanding && !req.confirmed_scope_expansion {
            return Err(AppError::ipc(IpcErrorId::RemoteScopeConfirmationRequired));
        }
        client.asset_grants = req.asset_grants.into_iter().filter(RemoteAssetGrant::has_any).collect();
        client.project_grants = req
            .project_grants
            .into_iter()
            .filter(RemoteProjectGrant::has_any)
            .collect();
        client.revision += 1;
        client.updated_at = crate::time::now_rfc3339();
        self.database()?.upsert_remote_client(&client)?;
        self.activity(
            ActivityKind::Remote,
            ActivityMessageId::RemoteClientUpdated,
            None,
            params! {"name" => client.name.clone()},
            true,
        )?;
        drop(_edit);
        self.emit_remote_changed();
        Ok(client)
    }

    pub fn set_asset_remote_grant(&self, req: SetAssetRemoteGrantRequest) -> Result<RemoteClient> {
        let client = self.database()?.require_remote_client(&req.client_id)?;
        let mut next_assets: Vec<RemoteAssetGrant> = client
            .asset_grants
            .iter()
            .filter(|g| g.asset_id != req.asset_id)
            .cloned()
            .collect();
        if let Some(mut grant) = req.grant {
            grant.asset_id = req.asset_id;
            if grant.has_any() {
                next_assets.push(grant);
            }
        }
        self.update_remote_client_grants(UpdateRemoteClientGrantsRequest {
            client_id: req.client_id,
            expected_revision: req.expected_revision.or(Some(client.revision)),
            asset_grants: next_assets,
            project_grants: client.project_grants,
            confirmed_scope_expansion: req.confirmed_scope_expansion,
        })
    }

    pub fn test_remote_client(&self, client_id: &str) -> Result<TestRemoteClientResult> {
        let mut client = self.database()?.require_remote_client(client_id)?;
        let started = Instant::now();
        let checked_at = crate::time::now_rfc3339();
        let status = self.remote_status_snapshot();
        let result = if client.revoked {
            TestRemoteClientResult {
                ok: false,
                status_code: Some(401),
                latency_ms: 0,
                capabilities: client.capabilities.clone(),
                error_id: Some("remote-unauthorized".into()),
                checked_at: checked_at.clone(),
            }
        } else if let Some(addr) = status.listen_addr {
            // 对本机隔离 PublicServer `/health` 发起真实环回探测
            let handle = self.remote.ensure_runtime()?;
            let probe = handle.block_on(crate::remote::server::probe_local_health(&addr));
            let latency_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
            match probe {
                Ok(code) if (200..300).contains(&code) => {
                    client.capabilities.verified = true;
                    client.capabilities.supports_streaming = true;
                    client.capabilities.verified_at = Some(checked_at.clone());
                    TestRemoteClientResult {
                        ok: true,
                        status_code: Some(code),
                        latency_ms,
                        capabilities: client.capabilities.clone(),
                        error_id: None,
                        checked_at: checked_at.clone(),
                    }
                }
                Ok(code) => TestRemoteClientResult {
                    ok: false,
                    status_code: Some(code),
                    latency_ms,
                    capabilities: client.capabilities.clone(),
                    error_id: Some("remote-health-failed".into()),
                    checked_at: checked_at.clone(),
                },
                Err(err_id) => TestRemoteClientResult {
                    ok: false,
                    status_code: None,
                    latency_ms,
                    capabilities: client.capabilities.clone(),
                    error_id: Some(err_id.into()),
                    checked_at: checked_at.clone(),
                },
            }
        } else {
            TestRemoteClientResult {
                ok: false,
                status_code: None,
                latency_ms: 0,
                capabilities: client.capabilities.clone(),
                error_id: Some("remote-disabled".into()),
                checked_at: checked_at.clone(),
            }
        };

        client.last_test_ok = Some(result.ok);
        client.last_test_at = Some(checked_at);
        client.last_test_error_id = result.error_id.clone();
        client.updated_at = crate::time::now_rfc3339();
        self.database()?.upsert_remote_client(&client)?;
        self.activity(
            ActivityKind::Remote,
            ActivityMessageId::RemoteClientTested,
            None,
            params! {"name" => client.name},
            result.ok,
        )?;
        self.emit_remote_changed();
        Ok(result)
    }

    pub fn revoke_remote_client(&self, client_id: &str) -> Result<RemoteClient> {
        let _edit = self.edit()?;
        let mut client = self.database()?.require_remote_client(client_id)?;
        let now_iso = crate::time::now_rfc3339();
        client.revoked = true;
        client.revoked_at = Some(now_iso.clone());
        client.asset_grants.clear();
        client.project_grants.clear();
        client.revision += 1;
        client.updated_at = now_iso;
        {
            let db = self.database()?;
            db.revoke_tokens_for_client(&client.id)?;
            db.upsert_remote_client(&client)?;
        }
        self.activity(
            ActivityKind::Remote,
            ActivityMessageId::RemoteClientRevoked,
            None,
            params! {"name" => client.name.clone()},
            true,
        )?;
        drop(_edit);
        self.emit_remote_changed();
        Ok(client)
    }

    pub fn revoke_all_remote_tokens(&self) -> Result<RemoteRevokeAllResult> {
        let _edit = self.edit()?;
        let now_iso = crate::time::now_rfc3339();
        let (revoked_clients, revoked_tokens, config_revision) = {
            let db = self.database()?;
            let revoked_tokens = db.revoke_all_remote_tokens()?;
            let mut clients = db.list_remote_clients()?;
            let mut revoked_clients = 0u32;
            for c in &mut clients {
                if !c.revoked {
                    c.revoked = true;
                    c.revoked_at = Some(now_iso.clone());
                    c.asset_grants.clear();
                    c.project_grants.clear();
                    c.revision += 1;
                    c.updated_at = now_iso.clone();
                    db.upsert_remote_client(c)?;
                    revoked_clients += 1;
                }
            }
            let mut cfg = db.get_remote_config()?;
            cfg.revision += 1;
            db.put_remote_config(&cfg)?;
            (revoked_clients, revoked_tokens, cfg.revision)
        };
        self.activity(
            ActivityKind::Remote,
            ActivityMessageId::RemoteTokensRotated,
            None,
            params! {"clients" => revoked_clients, "tokens" => revoked_tokens},
            true,
        )?;
        drop(_edit);
        self.emit_remote_changed();
        Ok(RemoteRevokeAllResult {
            revoked_clients,
            revoked_tokens,
            config_revision,
        })
    }
}
