//! P12a–b 远程接入桌面管理与运行协调（`PublicServer` + 托管 `cloudflared` + 凭据库隔离 Named Token）。
//! 管理面仍严格保留在 Tauri IPC 中，绝不暴露到 `PublicServer` 端口。

use std::io::{BufRead, BufReader, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::Backend;
use crate::error::{AppError, Result};
use crate::model::hub::RemoteRunningMode;
use crate::model::misc::{ActivityKind, ActivityMessageId, IpcErrorId};
use crate::model::remote::*;
use crate::params;
use crate::remote::consent::{ElicitationBroker, LiveElicitationVerifier, SharedConsentVerifier};
use crate::remote::oauth;
use crate::remote::server::{PublicServerHandle, start_public_server};
use crate::remote::tools::{McpToolContext, OverviewCache};
use crate::remote::tunnel::{
    FakeTunnelRuntime, RunningTunnel, SystemTunnelRuntime, TunnelRuntime, TunnelStateMachine, normalize_named_hostname,
};
use crate::remote::{
    InfraCommandExecutor, InfraExecOutput, InfraExecRequest, format_masked_direct_url, is_grant_expansion,
};

const NAMED_TUNNEL_SECRET_KEY: &str = "remote:named-tunnel-token";
const DIRECT_URL_SECRET_PREFIX: &str = "remote:direct-url:";
const DEFAULT_DIRECT_URL_NAME: &str = "默认专属地址";

fn direct_url_secret_key(client_id: &str) -> String {
    format!("{DIRECT_URL_SECRET_PREFIX}{client_id}")
}

fn direct_url_keys(client_id: &str) -> [String; 2] {
    let primary = direct_url_secret_key(client_id);
    let alternate = format!("{primary}:alternate");
    [primary, alternate]
}

/// 桌面端执行适配器：转发至受管 `cloudlink-guard`（真实环境）或隔离假执行器（测试/隔离模式）
/// - `query` / `auto` 走普通 `cloudlink-guard` CLI 入口（无需单次确认）；
/// - `exec` / `danger` 仅在远程 MCP 实时 Elicitation 单次确认消费后调用，经由父进程受校验的
///   `cloudlink-guard desktop-consent-stdio` 私有通道完成单次确认衔接。
struct DesktopInfraExecutor {
    isolated: bool,
    guard_bin: std::path::PathBuf,
    user_home: std::path::PathBuf,
}

impl DesktopInfraExecutor {
    fn execute_confirmed_via_guard(&self, req: &InfraExecRequest) -> std::result::Result<InfraExecOutput, String> {
        let started = Instant::now();
        let mut cmd = std::process::Command::new(&self.guard_bin);
        cmd.arg("desktop-consent-stdio")
            .current_dir(&self.user_home)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let mut child = cmd.spawn().map_err(|e| format!("spawn-failed: {e}"))?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| "guard-stdin-unavailable".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "guard-stdout-unavailable".to_string())?;
        let mut reader = BufReader::new(stdout);

        let write_msg = |writer: &mut std::process::ChildStdin, msg: &Value| -> std::result::Result<(), String> {
            writeln!(writer, "{msg}").map_err(|e| format!("guard-write-failed: {e}"))?;
            writer.flush().map_err(|e| format!("guard-flush-failed: {e}"))
        };
        let read_msg = |rdr: &mut BufReader<std::process::ChildStdout>| -> std::result::Result<Value, String> {
            let mut line = String::new();
            let n = rdr
                .read_line(&mut line)
                .map_err(|e| format!("guard-read-failed: {e}"))?;
            if n == 0 {
                return Err("guard-closed-unexpectedly".into());
            }
            serde_json::from_str::<Value>(&line).map_err(|e| format!("guard-invalid-json: {e}"))
        };

        // 1. MCP stdio initialize
        write_msg(
            &mut stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": "init_1",
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-11-25",
                    "clientInfo": {"name": "cloudlink-desktop", "version": env!("CARGO_PKG_VERSION")},
                    "capabilities": {"elicitation": {"form": {}}}
                }
            }),
        )?;
        let init_resp = read_msg(&mut reader)?;
        if init_resp.get("error").is_some() {
            let _ = child.kill();
            let _ = child.wait();
            return Err("guard-consent-channel-rejected".into());
        }

        // 2. notifications/initialized
        write_msg(
            &mut stdin,
            &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        )?;

        // 3. tools/call (`change`)
        let mut arguments = json!({
            "entry": req.entry,
            "envId": req.env_id,
            "assetId": req.asset_id,
            "args": req.args,
            "timeoutSec": req.timeout_sec
        });
        if let Some(tool) = &req.tool {
            arguments["tool"] = json!(tool);
        }
        write_msg(
            &mut stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": "call_1",
                "method": "tools/call",
                "params": {"name": "change", "arguments": arguments}
            }),
        )?;

        // 4. 接收 guard 发起的单次 `elicitation/create` 并仅答复一次已由远程用户核实的同意，随后等待执行结果
        let mut approved_once = false;
        let final_msg = loop {
            let msg = read_msg(&mut reader)?;
            if msg.get("method").and_then(Value::as_str) == Some("elicitation/create") {
                let elicit_id = msg.get("id").cloned().unwrap_or(Value::Null);
                let answer = if !approved_once {
                    approved_once = true;
                    json!({
                        "jsonrpc": "2.0",
                        "id": elicit_id,
                        "result": {"action": "accept", "content": {"approve": true}}
                    })
                } else {
                    json!({
                        "jsonrpc": "2.0",
                        "id": elicit_id,
                        "result": {"action": "decline"}
                    })
                };
                write_msg(&mut stdin, &answer)?;
                continue;
            }
            if msg.get("id").and_then(Value::as_str) == Some("call_1") {
                break msg;
            }
        };

        drop(stdin);
        let _ = child.wait();
        let elapsed_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;

        if let Some(err) = final_msg.get("error") {
            return Err(err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("guard-execution-failed")
                .to_string());
        }
        let report_text = final_msg
            .get("result")
            .and_then(|r| r.get("content"))
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(|item| item.get("text"))
            .and_then(Value::as_str)
            .unwrap_or("{}");
        let report: Value = serde_json::from_str(report_text).unwrap_or_else(|_| json!({}));
        let state = report.get("state").and_then(Value::as_str).unwrap_or("failed");
        if matches!(state, "denied" | "paused" | "unavailable") {
            let reason = report
                .get("reasonId")
                .and_then(Value::as_str)
                .unwrap_or("execution-unavailable");
            return Err(reason.to_string());
        }
        let timed_out =
            state == "unknown" || report.get("reasonId").and_then(Value::as_str) == Some("execution-timed-out");
        let exit_code = report
            .get("exitCode")
            .and_then(Value::as_i64)
            .map(|c| c as i32)
            .or_else(|| (state == "succeeded").then_some(0));
        let duration_ms = report
            .get("durationMs")
            .and_then(Value::as_u64)
            .map(|d| d.min(u32::MAX as u64) as u32)
            .unwrap_or(elapsed_ms);
        Ok(InfraExecOutput {
            exit_code,
            stdout: report
                .get("stdout")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            stderr: report
                .get("stderr")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            duration_ms,
            timed_out,
        })
    }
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
        if matches!(req.entry.as_str(), "exec" | "danger") {
            return self.execute_confirmed_via_guard(req);
        }
        let started = Instant::now();
        let mut cmd = std::process::Command::new(&self.guard_bin);
        cmd.arg(&req.entry)
            .arg("--env")
            .arg(&req.env_id)
            .arg("--asset")
            .arg(&req.asset_id)
            .arg("--timeout")
            .arg(req.timeout_sec.to_string())
            .current_dir(&self.user_home);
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
    tunnel_runtime: Mutex<Arc<dyn TunnelRuntime>>,
    pub(super) infra_executor: Arc<dyn InfraCommandExecutor>,
    pub(super) consent_verifier: SharedConsentVerifier,
    pub(super) overview_cache: OverviewCache,
    tokio_rt: Mutex<Option<tokio::runtime::Runtime>>,
    server: Mutex<Option<PublicServerHandle>>,
    tunnel: Mutex<Option<Box<dyn RunningTunnel>>>,
    tunnel_sm: Mutex<TunnelStateMachine>,
    tunnel_generation: AtomicU64,
    tunnel_backoff_unit_ms: AtomicU64,
    issuer_override: Arc<Mutex<Option<String>>>,
    last_known_quick_url: Mutex<Option<String>>,
    public_url_changed: AtomicBool,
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
            user_home: paths.user_home.clone(),
        });
        let broker = Arc::new(ElicitationBroker::default());
        let consent_verifier: SharedConsentVerifier = Arc::new(LiveElicitationVerifier::new(broker));
        Self {
            tunnel_runtime: Mutex::new(tunnel_runtime),
            infra_executor,
            consent_verifier,
            overview_cache: OverviewCache::default(),
            tokio_rt: Mutex::new(None),
            server: Mutex::new(None),
            tunnel: Mutex::new(None),
            tunnel_sm: Mutex::new(TunnelStateMachine::default()),
            tunnel_generation: AtomicU64::new(0),
            tunnel_backoff_unit_ms: AtomicU64::new(1000),
            issuer_override: Arc::new(Mutex::new(None)),
            last_known_quick_url: Mutex::new(None),
            public_url_changed: AtomicBool::new(false),
            status_revision: AtomicU64::new(1),
            downloading: AtomicBool::new(false),
        }
    }

    fn runtime_arc(&self) -> Arc<dyn TunnelRuntime> {
        Arc::clone(&self.tunnel_runtime.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub(super) fn ensure_runtime(&self) -> Result<tokio::runtime::Handle> {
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
    #[cfg(test)]
    pub(super) fn set_tunnel_runtime_for_test(&self, runtime: Arc<dyn TunnelRuntime>, backoff_unit_ms: u64) {
        *self.remote.tunnel_runtime.lock().unwrap() = runtime;
        self.remote
            .tunnel_backoff_unit_ms
            .store(backoff_unit_ms.max(1), Ordering::SeqCst);
    }

    pub(super) fn remote_secret_keys_for_reset(&self) -> Vec<String> {
        let mut keys = vec![NAMED_TUNNEL_SECRET_KEY.to_string()];
        if let Ok(db) = self.database()
            && let Ok(clients) = db.list_remote_clients()
        {
            for c in clients {
                if c.auth_method == RemoteAuthMethod::DirectUrl {
                    keys.extend(direct_url_keys(&c.id));
                }
            }
        }
        keys
    }

    pub(super) fn clear_remote_url_tracking_for_reset(&self) {
        if let Ok(mut prev) = self.remote.last_known_quick_url.lock() {
            *prev = None;
        }
        self.remote.public_url_changed.store(false, Ordering::SeqCst);
    }

    fn read_direct_url_secret(&self, client_id: &str) -> Result<Option<String>> {
        let _vault = self
            .vault_writes
            .lock()
            .map_err(|_| AppError::internal("vault state unavailable"))?;
        let active = self.database()?.list_active_token_hashes_for_client(client_id)?;
        for key in direct_url_keys(client_id) {
            if let Some(secret) = self.credentials.get(&key)?
                && active
                    .iter()
                    .any(|hash| crate::remote::ct_eq(hash, &crate::remote::hash_secret(secret.expose())))
            {
                return Ok(Some(secret.expose().to_string()));
            }
        }
        Ok(None)
    }

    fn write_direct_url_secret(&self, client_id: &str, secret: Option<&str>) -> Result<()> {
        let _vault = self
            .vault_writes
            .lock()
            .map_err(|_| AppError::internal("vault state unavailable"))?;
        let key = direct_url_secret_key(client_id);
        match secret {
            Some(v) if !v.trim().is_empty() => {
                let s = crate::secret::SecretString::new(v.trim().to_string())?;
                self.credentials.set(&key, &s)
            }
            _ => {
                let [primary, alternate] = direct_url_keys(client_id);
                let first = self.credentials.delete(&primary);
                first.and(self.credentials.delete(&alternate))
            }
        }
    }

    fn record_quick_url_observation(&self, url: &str) {
        let is_quick = self
            .database()
            .ok()
            .and_then(|db| db.get_remote_config().ok())
            .is_some_and(|c| {
                c.running_mode == RemoteRunningMode::LocalTunnel && c.tunnel_mode == RemoteTunnelMode::Quick
            });
        if !is_quick {
            return;
        }
        if let Ok(mut prev) = self.remote.last_known_quick_url.lock() {
            if prev.as_deref().is_some_and(|p| p != url) {
                self.remote.public_url_changed.store(true, Ordering::SeqCst);
            }
            *prev = Some(url.to_string());
        }
    }

    /// 刷新一次托管隧道存活态与动态 URL；返回是否发生状态或 URL 变化。
    fn poll_tunnel_once(&self) -> bool {
        let mut changed = false;
        let mut connected_url: Option<String> = None;
        {
            let mut sm = self.remote.tunnel_sm.lock().unwrap_or_else(|e| e.into_inner());
            if let Ok(mut t_guard) = self.remote.tunnel.lock()
                && let Some(tun) = t_guard.as_mut()
            {
                // 必须先核验进程存活，绝不能因缓存的公网 URL 掩盖隧道已退出
                if !tun.poll_alive() {
                    sm.mark_disconnected("tunnel-exited");
                    *t_guard = None;
                    if let Ok(mut ov) = self.remote.issuer_override.lock() {
                        *ov = None;
                    }
                    changed = true;
                } else if let Some(url) = tun.public_url()
                    && (sm.state != RemoteTunnelState::Running || sm.public_url.as_deref() != Some(url.as_str()))
                {
                    sm.mark_running(Some(url.clone()));
                    if let Ok(mut ov) = self.remote.issuer_override.lock() {
                        *ov = Some(url.clone());
                    }
                    connected_url = Some(url);
                    changed = true;
                }
            }
        }
        if let Some(url) = connected_url {
            self.record_quick_url_observation(&url);
            let _ = self.activity(
                ActivityKind::Remote,
                ActivityMessageId::TunnelConnected,
                None,
                params! {"url" => url},
                true,
            );
        }
        changed
    }

    fn remote_status_snapshot(&self) -> RemoteServerStatus {
        let mut cf = self.remote.runtime_arc().detect(&self.paths);
        cf.downloading = self.remote.downloading.load(Ordering::SeqCst);
        let listen_addr = self
            .remote
            .server
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|h| h.addr.to_string()));
        let running = listen_addr.is_some();

        let _ = self.poll_tunnel_once();
        let sm = self.remote.tunnel_sm.lock().unwrap_or_else(|e| e.into_inner());
        RemoteServerStatus {
            running,
            listen_addr,
            public_url: sm.public_url.clone(),
            public_url_changed: self.remote.public_url_changed.load(Ordering::SeqCst),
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

    /// 启动后台托管隧道监控与 2/4/8/16/30 秒指数退避重连调度器（随 generation 变化、用户关闭或 Backend 释放立即停止）
    fn spawn_tunnel_supervisor(self: &Arc<Self>, generation: u64, port: u16) {
        let Ok(handle) = self.remote.ensure_runtime() else {
            return;
        };
        let weak = Arc::downgrade(self);
        handle.spawn(async move {
            loop {
                let Some(backend) = weak.upgrade() else {
                    break;
                };
                if backend.remote.tunnel_generation.load(Ordering::SeqCst) != generation {
                    break;
                }
                let unit_ms = backend.remote.tunnel_backoff_unit_ms.load(Ordering::SeqCst).max(1);
                let poll_ms = (unit_ms / 4).clamp(5, 250);

                // 1. 若隧道正在运行/启动，轮询存活态与 Quick URL 异步发现并主动推送
                let has_tunnel = backend.remote.tunnel.lock().is_ok_and(|g| g.is_some());
                if has_tunnel {
                    if backend.poll_tunnel_once() {
                        backend.emit_remote_changed();
                    }
                    let still_has = backend.remote.tunnel.lock().is_ok_and(|g| g.is_some());
                    drop(backend);
                    if still_has {
                        tokio::time::sleep(Duration::from_millis(poll_ms)).await;
                        continue;
                    }
                    let Some(reacquired) = weak.upgrade() else {
                        break;
                    };
                    if reacquired.remote.tunnel_generation.load(Ordering::SeqCst) != generation {
                        break;
                    }
                    drop(reacquired);
                } else {
                    drop(backend);
                }

                // 2. 隧道已退出进入 Reconnecting 状态：按 2/4/8/16/30 秒退避等待并实际重启进程
                let wait_sec = {
                    let Some(backend) = weak.upgrade() else {
                        break;
                    };
                    let sm = backend.remote.tunnel_sm.lock().unwrap_or_else(|e| e.into_inner());
                    if sm.state != RemoteTunnelState::Reconnecting {
                        break;
                    }
                    sm.next_retry_sec.unwrap_or(2)
                };

                // 分片等待，确保用户关闭远程或点击停止时立即终止重连
                let total_wait_ms = u64::from(wait_sec).saturating_mul(unit_ms);
                let step_ms = (unit_ms / 5).clamp(5, 200);
                let mut slept = 0u64;
                while slept < total_wait_ms {
                    let Some(backend) = weak.upgrade() else {
                        return;
                    };
                    if backend.remote.tunnel_generation.load(Ordering::SeqCst) != generation {
                        return;
                    }
                    drop(backend);
                    let chunk = (total_wait_ms - slept).min(step_ms);
                    tokio::time::sleep(Duration::from_millis(chunk)).await;
                    slept = slept.saturating_add(chunk);
                }

                let Some(backend) = weak.upgrade() else {
                    break;
                };
                if backend.remote.tunnel_generation.load(Ordering::SeqCst) != generation {
                    break;
                }

                // 3. 重新核对配置与凭据，尝试重启托管隧道
                let cfg = match backend.database().and_then(|db| db.get_remote_config()) {
                    Ok(c) if c.enabled => c,
                    _ => break,
                };
                let named_token = if cfg.tunnel_mode == RemoteTunnelMode::Named {
                    backend.credentials.get(NAMED_TUNNEL_SECRET_KEY).ok().flatten()
                } else {
                    None
                };
                let runtime = backend.remote.runtime_arc();
                let cf = runtime.detect(&backend.paths);
                let Some(bin) = cf.path.as_deref() else {
                    if let Ok(mut sm) = backend.remote.tunnel_sm.lock() {
                        sm.mark_error("tunnel-binary-missing");
                    }
                    backend.emit_remote_changed();
                    break;
                };
                match runtime.spawn_tunnel(
                    std::path::Path::new(bin),
                    port,
                    cfg.tunnel_mode,
                    named_token.as_ref().map(|s| s.expose()),
                    cfg.named_tunnel_hostname.as_deref(),
                ) {
                    Ok(mut tun) => {
                        if backend.remote.tunnel_generation.load(Ordering::SeqCst) != generation {
                            tun.stop();
                            break;
                        }
                        let url = tun.public_url();
                        if let Ok(mut guard) = backend.remote.tunnel.lock() {
                            *guard = Some(tun);
                        }
                        if let Ok(mut ov) = backend.remote.issuer_override.lock() {
                            *ov = url.clone();
                        }
                        if let Ok(mut sm) = backend.remote.tunnel_sm.lock() {
                            if url.is_some() {
                                sm.mark_running(url.clone());
                            } else {
                                sm.mark_starting();
                            }
                        }
                        if let Some(ref observed) = url {
                            backend.record_quick_url_observation(observed);
                        }
                        backend.emit_remote_changed();
                    }
                    Err(err_id) => {
                        if let Ok(mut sm) = backend.remote.tunnel_sm.lock() {
                            sm.mark_disconnected(err_id);
                        }
                        backend.emit_remote_changed();
                    }
                }
            }
        });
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

    pub fn update_remote_config(self: &Arc<Self>, patch: RemoteConfigPatch) -> Result<RemoteOverview> {
        // 先读取当前配置并在写入系统凭据库之前完成完整合法性校验（避免无效域名却污染凭据库）
        let current = self.database()?.get_remote_config()?;
        if let Some(expected) = patch.expected_revision
            && current.revision != expected
        {
            return Err(AppError::ipc_with(
                IpcErrorId::RemoteStale,
                params! {"expected" => expected as i64, "actual" => current.revision as i64},
            ));
        }

        let token_action = patch.named_tunnel_token.clone();
        let mut candidate = current.clone();
        if let Some(enabled) = patch.enabled {
            candidate.enabled = enabled;
        }
        if let Some(running_mode) = patch.running_mode {
            candidate.running_mode = running_mode;
        }
        if let Some(mode) = patch.tunnel_mode {
            candidate.tunnel_mode = mode;
        }
        if let Some(tok) = &token_action {
            candidate.named_tunnel_token_configured = !tok.trim().is_empty();
        }
        if let Some(host) = &patch.named_tunnel_hostname {
            if host.trim().is_empty() {
                candidate.named_tunnel_hostname = None;
            } else {
                let normalized =
                    normalize_named_hostname(host).ok_or_else(|| AppError::ipc(IpcErrorId::TunnelConfigInvalid))?;
                candidate.named_tunnel_hostname = Some(normalized);
            }
        }
        if let Some(port) = patch.public_port {
            candidate.public_port = port;
        }
        if let Some(unauth) = patch.allow_unauthenticated_initialize {
            candidate.allow_unauthenticated_initialize = unauth;
        }
        if (candidate.enabled && candidate.running_mode == RemoteRunningMode::LocalTunnel)
            || candidate.tunnel_mode == RemoteTunnelMode::Named
        {
            TunnelStateMachine::validate_config(&candidate, candidate.named_tunnel_token_configured)
                .map_err(|_| AppError::ipc(IpcErrorId::TunnelConfigInvalid))?;
        }

        // Named Tunnel Token 绝不持数据库/编辑锁访问系统凭据库（CC-SWITCH §3.1）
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
        let tunnel_config_changed = config.tunnel_mode != candidate.tunnel_mode
            || config.named_tunnel_hostname != candidate.named_tunnel_hostname
            || token_action.is_some()
            || config.public_port != candidate.public_port;

        config.enabled = candidate.enabled;
        config.running_mode = candidate.running_mode;
        config.tunnel_mode = candidate.tunnel_mode;
        config.named_tunnel_token_configured = candidate.named_tunnel_token_configured;
        config.named_tunnel_hostname = candidate.named_tunnel_hostname;
        config.public_port = candidate.public_port;
        config.allow_unauthenticated_initialize = candidate.allow_unauthenticated_initialize;
        if config.enabled && config.running_mode == RemoteRunningMode::LocalTunnel {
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
            if config.running_mode == RemoteRunningMode::SelfHostedHub {
                self.remote.public_url_changed.store(false, Ordering::SeqCst);
                self.stop_remote_on_exit();
            } else {
                if config.tunnel_mode == RemoteTunnelMode::Named {
                    self.remote.public_url_changed.store(false, Ordering::SeqCst);
                }
                if tunnel_config_changed && was_enabled {
                    self.stop_remote_on_exit();
                }
                let _ = self.start_remote_server();
            }
            let _ = self.ensure_default_direct_url()?;
        } else {
            let _ = self.stop_remote_server();
            self.stop_hub_on_exit();
        }
        self.emit_remote_changed();
        self.get_remote_overview()
    }

    /// 开启远程接入后，若尚未存在活跃的专属地址，则自动创建一条默认专属地址（初始开放范围为空，绝不合并旧客户端权限）。
    fn ensure_default_direct_url(&self) -> Result<Option<RemoteClient>> {
        let created = {
            let _edit = self.edit()?;
            let db = self.database()?;
            let has_active_direct = db
                .list_remote_clients()?
                .iter()
                .any(|c| !c.revoked && c.auth_method == RemoteAuthMethod::DirectUrl);
            if has_active_direct {
                return Ok(None);
            }
            let now_secs = crate::time::now_secs();
            let (client, plain_secret) = oauth::create_direct_url_client(&db, DEFAULT_DIRECT_URL_NAME, true, now_secs)?;
            let prefix = client.token_prefix.clone().unwrap_or_default();
            drop(db);
            self.activity(
                ActivityKind::Remote,
                ActivityMessageId::RemoteDirectUrlCreated,
                None,
                params! {"name" => client.name.clone(), "prefix" => prefix},
                true,
            )?;
            (client, plain_secret)
        };
        let (client, plain_secret) = created;
        if let Err(err) = self.write_direct_url_secret(&client.id, Some(&plain_secret)) {
            if let Ok(_edit) = self.edit()
                && let Ok(db) = self.database()
            {
                let _ = db.revoke_tokens_for_client(&client.id);
                let mut failed = client;
                failed.revoked = true;
                failed.revoked_at = Some(crate::time::now_rfc3339());
                let _ = db.upsert_remote_client(&failed);
            }
            return Err(err);
        }
        self.request_hub_sync();
        Ok(Some(client))
    }

    pub fn create_remote_direct_url(&self, req: CreateDirectUrlRequest) -> Result<RemoteClient> {
        let (client, plain_secret) = {
            let _edit = self.edit()?;
            let now_secs = crate::time::now_secs();
            let db = self.database()?;
            let (client, plain_secret) = oauth::create_direct_url_client(&db, &req.name, false, now_secs)?;
            let prefix = client.token_prefix.clone().unwrap_or_default();
            drop(db);
            self.activity(
                ActivityKind::Remote,
                ActivityMessageId::RemoteDirectUrlCreated,
                None,
                params! {"name" => client.name.clone(), "prefix" => prefix},
                true,
            )?;
            (client, plain_secret)
        };
        if let Err(err) = self.write_direct_url_secret(&client.id, Some(&plain_secret)) {
            if let Ok(_edit) = self.edit()
                && let Ok(db) = self.database()
            {
                let _ = db.revoke_tokens_for_client(&client.id);
                let mut failed = client;
                failed.revoked = true;
                failed.revoked_at = Some(crate::time::now_rfc3339());
                let _ = db.upsert_remote_client(&failed);
            }
            return Err(err);
        }
        self.request_hub_sync();
        self.emit_remote_changed();
        Ok(client)
    }

    /// 仅在用户主动点击「复制地址」时组合并返回完整 HTTPS 专属地址；绝不返回明文 HTTP 或记入日志（PRD §8.8.4）。
    pub fn copy_remote_direct_url(&self, client_id: &str) -> Result<CopyDirectUrlResult> {
        let (client, remote_cfg, hub_cfg) = {
            let db = self.database()?;
            let client = db.require_remote_client(client_id)?;
            let remote_cfg = db.get_remote_config()?;
            let hub_cfg = db.get_hub_config()?;
            (client, remote_cfg, hub_cfg)
        };
        if client.revoked {
            return Err(AppError::ipc(IpcErrorId::ScopeDenied));
        }
        if client.auth_method != RemoteAuthMethod::DirectUrl {
            return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
        }
        let base_url = if remote_cfg.running_mode == RemoteRunningMode::SelfHostedHub {
            hub_cfg.hub_url.filter(|u| hub_cfg.enabled && u.starts_with("https://"))
        } else {
            let status = self.remote_status_snapshot();
            status.public_url.filter(|u| {
                status.running && status.tunnel_state == RemoteTunnelState::Running && u.starts_with("https://")
            })
        };
        let Some(base_url) = base_url else {
            return Err(AppError::ipc(IpcErrorId::RemotePublicUrlUnavailable));
        };
        let Some(secret) = self.read_direct_url_secret(&client.id)? else {
            return Err(AppError::ipc(IpcErrorId::NotFound));
        };
        if self.remote.public_url_changed.swap(false, Ordering::SeqCst) {
            self.emit_remote_changed();
        }
        let url = format!("{}/mcp/{secret}", base_url.trim_end_matches('/'));
        let masked_url = format_masked_direct_url(&base_url, client.token_prefix.as_deref());
        Ok(CopyDirectUrlResult {
            url,
            client_id: client.id,
            masked_url,
        })
    }

    /// 重置专属地址密钥：仅替换该地址密钥、立即作废旧地址与全部旧会话，并向 Hub 推送撤销与新哈希。
    pub fn reset_remote_direct_url(&self, client_id: &str) -> Result<ResetDirectUrlResult> {
        let (mut client, pending, config) = {
            let _vault = self
                .vault_writes
                .lock()
                .map_err(|_| AppError::internal("vault state unavailable"))?;
            let active = {
                let db = self.database()?;
                let client = db.require_remote_client(client_id)?;
                if client.revoked {
                    return Err(AppError::ipc(IpcErrorId::ScopeDenied));
                }
                if client.auth_method != RemoteAuthMethod::DirectUrl {
                    return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
                }
                db.list_active_token_hashes_for_client(client_id)?
            };
            // Never overwrite the active slot. SQLite selects the new slot atomically by hash.
            let [primary, alternate] = direct_url_keys(client_id);
            let primary_active = self.credentials.get(&primary)?.is_some_and(|secret| {
                let digest = crate::remote::hash_secret(secret.expose());
                active.iter().any(|hash| crate::remote::ct_eq(hash, &digest))
            });
            let (staged, old) = if primary_active {
                (alternate, primary)
            } else {
                (primary, alternate)
            };
            let secret = crate::secret::SecretString::new(oauth::new_direct_url_secret()?)?;
            self.credentials.set(&staged, &secret)?;
            let result = (|| -> Result<_> {
                let _edit = self.edit()?;
                let db = self.database()?;
                let config = db.get_hub_config()?;
                let (client, _, pending) =
                    oauth::commit_direct_url_reset(&db, client_id, crate::time::now_secs(), secret.expose())?;
                Ok((client, pending, config))
            })();
            let _ = self.credentials.delete(if result.is_ok() { &old } else { &staged });
            result?
        };
        self.remote.overview_cache.clear();
        if let Some(revoke) = pending {
            self.push_hub_revocation(
                &config,
                crate::hub::protocol::HubRevocationPayload {
                    revocation_id: revoke.id,
                    auth_revision: revoke.auth_revision,
                    revoked_client_ids: vec![],
                    revoked_token_hashes: revoke.revoked_token_hashes,
                    narrowed_clients: vec![],
                },
            );
            if self.sync_hub_now().is_err() {
                self.request_hub_sync();
            }
            client = self.database()?.require_remote_client(client_id)?;
        }
        let hub_sync_pending = client.hub_sync_state == Some(crate::model::hub::HubSyncState::PendingSync);
        self.emit_remote_changed();
        self.activity(
            ActivityKind::Remote,
            ActivityMessageId::RemoteDirectUrlReset,
            None,
            params! {"name" => client.name.clone(), "prefix" => client.token_prefix.clone().unwrap_or_default(), "pending" => hub_sync_pending.to_string()},
            !hub_sync_pending,
        )?;
        Ok(ResetDirectUrlResult {
            client,
            hub_sync_pending,
        })
    }

    pub fn download_cloudflared(&self) -> Result<RemoteOverview> {
        self.remote.downloading.store(true, Ordering::SeqCst);
        self.emit_remote_changed();
        let res = self.remote.runtime_arc().download(&self.paths);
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

    pub fn start_remote_server(self: &Arc<Self>) -> Result<RemoteOverview> {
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
                    overview_cache: self.remote.overview_cache.clone(),
                    desktop_bridge: None,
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

        // 2. 停止旧隧道并递增 generation，避免旧监控任务误重启
        let generation = self.remote.tunnel_generation.fetch_add(1, Ordering::SeqCst) + 1;
        if let Ok(mut guard) = self.remote.tunnel.lock()
            && let Some(mut old_tun) = guard.take()
        {
            old_tun.stop();
        }

        // 3. 启动托管 cloudflared 隧道（如尚未安装则保留本机监听并报告缺失）
        let runtime = self.remote.runtime_arc();
        let cf = runtime.detect(&self.paths);
        if let Some(bin) = cf.path.as_deref() {
            if let Ok(mut sm) = self.remote.tunnel_sm.lock() {
                sm.mark_starting();
            }
            match runtime.spawn_tunnel(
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
                            sm.mark_running(url.clone());
                        } else {
                            sm.mark_starting();
                        }
                    }
                    if let Some(ref observed) = url {
                        self.record_quick_url_observation(observed);
                        let _ = self.activity(
                            ActivityKind::Remote,
                            ActivityMessageId::TunnelConnected,
                            None,
                            params! {},
                            true,
                        );
                    }
                    self.spawn_tunnel_supervisor(generation, port);
                }
                Err(err_id) => {
                    if let Ok(mut sm) = self.remote.tunnel_sm.lock() {
                        sm.mark_disconnected(err_id);
                    }
                    let _ = self.activity(
                        ActivityKind::Remote,
                        ActivityMessageId::TunnelError,
                        None,
                        params! {},
                        false,
                    );
                    self.spawn_tunnel_supervisor(generation, port);
                }
            }
        } else if let Ok(mut sm) = self.remote.tunnel_sm.lock() {
            sm.mark_error("tunnel-binary-missing");
        }

        self.ensure_delegation_watcher();
        self.emit_remote_changed();
        self.get_remote_overview()
    }

    pub fn stop_remote_server(&self) -> Result<RemoteOverview> {
        self.stop_remote_on_exit();
        self.emit_remote_changed();
        self.get_remote_overview()
    }

    pub(super) fn stop_remote_on_exit(&self) {
        // 先递增 generation 立即取消任何正在退避等待的重连任务
        self.remote.tunnel_generation.fetch_add(1, Ordering::SeqCst);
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
        let hub_url = self.database().ok().and_then(|db| {
            let rcfg = db.get_remote_config().ok()?;
            if rcfg.running_mode == RemoteRunningMode::SelfHostedHub {
                db.get_hub_config().ok()?.hub_url
            } else {
                None
            }
        });
        let base_url = hub_url
            .or(status.public_url)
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
        self.remote.overview_cache.clear();
        self.activity(
            ActivityKind::Remote,
            ActivityMessageId::RemoteClientUpdated,
            None,
            params! {"name" => client.name.clone()},
            true,
        )?;
        drop(_edit);
        if !expanding {
            self.record_and_push_hub_revocation("grants", &client.id, vec![], vec![], vec![client.clone()]);
            if let Ok(refreshed) = self.database().and_then(|db| db.require_remote_client(&client.id)) {
                client = refreshed;
            }
        } else {
            self.request_hub_sync();
        }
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

    /// 诚实核验本机数据面、隧道运行态与该客户端的真实 MCP 握手记录：
    /// 绝不因本机 `/health` 返回 200 就伪造客户端 `capabilities.verified = true` 或宣称远端已连通。
    pub fn test_remote_client(&self, client_id: &str) -> Result<TestRemoteClientResult> {
        let mut client = self.database()?.require_remote_client(client_id)?;
        let started = Instant::now();
        let checked_at = crate::time::now_rfc3339();
        let status = self.remote_status_snapshot();
        let handshake_verified = client.capabilities.verified && client.capabilities.verified_at.is_some();
        let tunnel_running = status.tunnel_state == RemoteTunnelState::Running && status.public_url.is_some();

        let result = if client.revoked {
            TestRemoteClientResult {
                ok: false,
                local_server_ok: false,
                tunnel_running,
                client_handshake_verified: false,
                status_code: Some(401),
                latency_ms: 0,
                capabilities: client.capabilities.clone(),
                error_id: Some("remote-unauthorized".into()),
                checked_at: checked_at.clone(),
            }
        } else if let Some(addr) = status.listen_addr {
            // 1. 探测本机隔离 PublicServer `/health`
            let handle = self.remote.ensure_runtime()?;
            let probe = handle.block_on(crate::remote::server::probe_local_health(&addr));
            let latency_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
            match probe {
                Ok(code) if (200..300).contains(&code) => {
                    if !tunnel_running {
                        TestRemoteClientResult {
                            ok: false,
                            local_server_ok: true,
                            tunnel_running: false,
                            client_handshake_verified: handshake_verified,
                            status_code: Some(code),
                            latency_ms,
                            capabilities: client.capabilities.clone(),
                            error_id: Some("tunnel-not-running".into()),
                            checked_at: checked_at.clone(),
                        }
                    } else if !handshake_verified {
                        // 本机服务与隧道均正常，但该客户端尚未完成真实 MCP `initialize` 握手
                        TestRemoteClientResult {
                            ok: false,
                            local_server_ok: true,
                            tunnel_running: true,
                            client_handshake_verified: false,
                            status_code: Some(code),
                            latency_ms,
                            capabilities: client.capabilities.clone(),
                            error_id: Some("client-handshake-pending".into()),
                            checked_at: checked_at.clone(),
                        }
                    } else {
                        TestRemoteClientResult {
                            ok: true,
                            local_server_ok: true,
                            tunnel_running: true,
                            client_handshake_verified: true,
                            status_code: Some(code),
                            latency_ms,
                            capabilities: client.capabilities.clone(),
                            error_id: None,
                            checked_at: checked_at.clone(),
                        }
                    }
                }
                Ok(code) => TestRemoteClientResult {
                    ok: false,
                    local_server_ok: false,
                    tunnel_running,
                    client_handshake_verified: handshake_verified,
                    status_code: Some(code),
                    latency_ms,
                    capabilities: client.capabilities.clone(),
                    error_id: Some("remote-health-failed".into()),
                    checked_at: checked_at.clone(),
                },
                Err(err_id) => TestRemoteClientResult {
                    ok: false,
                    local_server_ok: false,
                    tunnel_running,
                    client_handshake_verified: handshake_verified,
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
                local_server_ok: false,
                tunnel_running: false,
                client_handshake_verified: handshake_verified,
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
        self.remote.overview_cache.clear();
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
        let is_direct = client.auth_method == RemoteAuthMethod::DirectUrl;
        let old_hashes = {
            let db = self.database()?;
            let hashes = db.list_active_token_hashes_for_client(&client.id)?;
            db.revoke_tokens_for_client(&client.id)?;
            db.upsert_remote_client(&client)?;
            hashes
        };
        self.remote.overview_cache.clear();
        self.activity(
            ActivityKind::Remote,
            ActivityMessageId::RemoteClientRevoked,
            None,
            params! {"name" => client.name.clone()},
            true,
        )?;
        drop(_edit);
        if is_direct {
            let _ = self.write_direct_url_secret(&client.id, None);
        }
        self.record_and_push_hub_revocation("client", &client.id, vec![client.id.clone()], old_hashes, vec![]);
        if let Ok(refreshed) = self.database().and_then(|db| db.require_remote_client(&client.id)) {
            client = refreshed;
        }
        self.emit_remote_changed();
        Ok(client)
    }

    pub fn revoke_all_remote_tokens(&self) -> Result<RemoteRevokeAllResult> {
        let _edit = self.edit()?;
        let now_iso = crate::time::now_rfc3339();
        let (revoked_clients, revoked_tokens, config_revision, revoked_ids, direct_ids, token_hashes) = {
            let db = self.database()?;
            let token_hashes: Vec<String> = db
                .list_active_remote_tokens(None)
                .unwrap_or_default()
                .into_iter()
                .map(|t| t.token_hash)
                .collect();
            let revoked_tokens = db.revoke_all_remote_tokens()?;
            let mut clients = db.list_remote_clients()?;
            let mut revoked_clients = 0u32;
            let mut revoked_ids = Vec::new();
            let mut direct_ids = Vec::new();
            for c in &mut clients {
                if !c.revoked {
                    c.revoked = true;
                    c.revoked_at = Some(now_iso.clone());
                    c.asset_grants.clear();
                    c.project_grants.clear();
                    c.revision += 1;
                    c.updated_at = now_iso.clone();
                    db.upsert_remote_client(c)?;
                    if c.auth_method == RemoteAuthMethod::DirectUrl {
                        direct_ids.push(c.id.clone());
                    }
                    revoked_ids.push(c.id.clone());
                    revoked_clients += 1;
                }
            }
            let mut cfg = db.get_remote_config()?;
            cfg.revision += 1;
            db.put_remote_config(&cfg)?;
            (
                revoked_clients,
                revoked_tokens,
                cfg.revision,
                revoked_ids,
                direct_ids,
                token_hashes,
            )
        };
        self.remote.overview_cache.clear();
        self.activity(
            ActivityKind::Remote,
            ActivityMessageId::RemoteTokensRotated,
            None,
            params! {"clients" => revoked_clients, "tokens" => revoked_tokens},
            true,
        )?;
        drop(_edit);
        for id in direct_ids {
            let _ = self.write_direct_url_secret(&id, None);
        }
        self.record_and_push_hub_revocation("all", "*", revoked_ids, token_hashes, vec![]);
        self.emit_remote_changed();
        Ok(RemoteRevokeAllResult {
            revoked_clients,
            revoked_tokens,
            config_revision,
        })
    }
}
