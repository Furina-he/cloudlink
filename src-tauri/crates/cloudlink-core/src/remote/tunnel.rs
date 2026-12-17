//! P12a 托管 `cloudflared`（探测、按需下载、Quick/Named 双模、默认 http2 与 2/4/8/16/30s 指数退避重连）。
//! 所有网络下载与进程启动均通过可注入 trait 隔离：单元测试绝不联网或拉起真实隧道进程。

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::model::remote::{CloudflaredStatus, RemoteConfig, RemoteTunnelMode, RemoteTunnelState};
use crate::paths::Paths;

/// PRD §8.8.4 规定的指数退避重连序列（秒）
pub const RECONNECT_BACKOFF_SECS: [u32; 5] = [2, 4, 8, 16, 30];

pub fn next_backoff_sec(attempt: u32) -> u32 {
    let idx = (attempt as usize).min(RECONNECT_BACKOFF_SECS.len() - 1);
    RECONNECT_BACKOFF_SECS[idx]
}

/// 官方 Windows x64 `cloudflared` 下载地址（按需下载至 `~/.cloudlink/bin/cloudflared.exe`）
pub const CLOUDFLARED_WINDOWS_URL: &str =
    "https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-windows-amd64.exe";

/// 供测试与生产共享的 `cloudflared` 探测、下载和启动抽象
pub trait TunnelRuntime: Send + Sync {
    fn detect(&self, paths: &Paths) -> CloudflaredStatus;
    fn download(&self, paths: &Paths) -> std::result::Result<CloudflaredStatus, String>;
    fn spawn_tunnel(
        &self,
        binary: &Path,
        local_port: u16,
        mode: RemoteTunnelMode,
        named_token: Option<&str>,
        named_hostname: Option<&str>,
    ) -> std::result::Result<Box<dyn RunningTunnel>, String>;
}

pub trait RunningTunnel: Send {
    fn public_url(&self) -> Option<String>;
    fn poll_alive(&mut self) -> bool;
    fn stop(&mut self);
}

pub fn managed_cloudflared_path(paths: &Paths) -> PathBuf {
    #[cfg(windows)]
    let name = "cloudflared.exe";
    #[cfg(not(windows))]
    let name = "cloudflared";
    paths.data_dir.join("bin").join(name)
}

/// 真实系统 `cloudflared` 运行时（仅用于非隔离桌面环境）
pub struct SystemTunnelRuntime;

impl SystemTunnelRuntime {
    fn read_version(path: &Path) -> Option<String> {
        let mut cmd = Command::new(path);
        cmd.arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let out = cmd.output().ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let first = text.lines().next()?.trim();
        if first.is_empty() {
            None
        } else {
            Some(first.chars().take(80).collect())
        }
    }

    fn find_in_path() -> Option<PathBuf> {
        #[cfg(windows)]
        let name = "cloudflared.exe";
        #[cfg(not(windows))]
        let name = "cloudflared";
        std::env::var_os("PATH").and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|dir| dir.join(name))
                .find(|p| p.is_file())
        })
    }
}

impl TunnelRuntime for SystemTunnelRuntime {
    fn detect(&self, paths: &Paths) -> CloudflaredStatus {
        let managed = managed_cloudflared_path(paths);
        if managed.is_file() {
            return CloudflaredStatus {
                installed: true,
                path: Some(managed.to_string_lossy().into_owned()),
                version: Self::read_version(&managed),
                managed: true,
                downloading: false,
                error_id: None,
            };
        }
        if !paths.isolated
            && let Some(system_bin) = Self::find_in_path()
        {
            return CloudflaredStatus {
                installed: true,
                path: Some(system_bin.to_string_lossy().into_owned()),
                version: Self::read_version(&system_bin),
                managed: false,
                downloading: false,
                error_id: None,
            };
        }
        CloudflaredStatus::default()
    }

    fn download(&self, paths: &Paths) -> std::result::Result<CloudflaredStatus, String> {
        if cfg!(test) || paths.isolated {
            return Err("tunnel-download-failed".into());
        }
        let bin_dir = paths.data_dir.join("bin");
        std::fs::create_dir_all(&bin_dir).map_err(|e| e.to_string())?;
        let target = managed_cloudflared_path(paths);
        let staging = bin_dir.join(format!(
            "cloudflared.download.{}.tmp",
            std::process::id()
        ));

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        let bytes = rt.block_on(async {
            crate::remote::ensure_tls_provider();
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(120))
                .user_agent("CloudLink/0.8")
                .build()
                .map_err(|e| e.to_string())?;
            let resp = client
                .get(CLOUDFLARED_WINDOWS_URL)
                .send()
                .await
                .map_err(|e| e.to_string())?;
            if !resp.status().is_success() {
                return Err(format!("http-{}", resp.status().as_u16()));
            }
            resp.bytes().await.map_err(|e| e.to_string())
        })?;
        if bytes.len() < 1024 {
            return Err("download-truncated".into());
        }
        std::fs::write(&staging, &bytes).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o755));
        }
        if target.exists() {
            let _ = std::fs::remove_file(&target);
        }
        std::fs::rename(&staging, &target).map_err(|e| {
            let _ = std::fs::remove_file(&staging);
            e.to_string()
        })?;
        Ok(self.detect(paths))
    }

    fn spawn_tunnel(
        &self,
        binary: &Path,
        local_port: u16,
        mode: RemoteTunnelMode,
        named_token: Option<&str>,
        named_hostname: Option<&str>,
    ) -> std::result::Result<Box<dyn RunningTunnel>, String> {
        let mut cmd = Command::new(binary);
        cmd.arg("tunnel")
            .arg("--no-autoupdate")
            .arg("--protocol")
            .arg("http2");
        let fixed_url = match mode {
            RemoteTunnelMode::Quick => {
                cmd.arg("--url")
                    .arg(format!("http://127.0.0.1:{local_port}"));
                None
            }
            RemoteTunnelMode::Named => {
                let token = named_token
                    .filter(|t| !t.trim().is_empty())
                    .ok_or_else(|| "tunnel-config-invalid".to_string())?;
                // Token 经环境变量注入，不写入命令行参数（防止进程列表或日志泄漏）
                cmd.arg("run").env("TUNNEL_TOKEN", token);
                named_hostname.map(|host| {
                    let clean = host.trim().trim_start_matches("https://").trim_end_matches('/');
                    format!("https://{clean}")
                })
            }
        };
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let mut child = cmd.spawn().map_err(|e| e.to_string())?;
        let discovered_url = Arc::new(Mutex::new(fixed_url));
        if let Some(stderr) = child.stderr.take() {
            let slot = Arc::clone(&discovered_url);
            std::thread::spawn(move || {
                use std::io::{BufRead, BufReader};
                let reader = BufReader::new(stderr);
                for line in reader.lines().map_while(std::result::Result::ok) {
                    if let Some(url) = extract_quick_tunnel_url(&line)
                        && let Ok(mut guard) = slot.lock()
                    {
                        *guard = Some(url);
                    }
                }
            });
        }
        Ok(Box::new(ProcessTunnel {
            child,
            url: discovered_url,
        }))
    }
}

struct ProcessTunnel {
    child: Child,
    url: Arc<Mutex<Option<String>>>,
}

impl RunningTunnel for ProcessTunnel {
    fn public_url(&self) -> Option<String> {
        self.url.lock().ok().and_then(|g| g.clone())
    }

    fn poll_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for ProcessTunnel {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 从 `cloudflared` stderr 中解析 Quick Tunnel 临时 HTTPS 地址
pub fn extract_quick_tunnel_url(line: &str) -> Option<String> {
    let idx = line.find("https://")?;
    let rest = &line[idx..];
    let end = rest
        .find(|c: char| c.is_whitespace() || matches!(c, '|' | '"' | '\'' | ')' | ']'))
        .unwrap_or(rest.len());
    let candidate = rest[..end].trim_end_matches('/');
    if candidate.ends_with(".trycloudflare.com") && candidate.len() > "https://.trycloudflare.com".len() {
        Some(candidate.to_string())
    } else {
        None
    }
}

/// 验证 Named Tunnel 域名输入（纯主机名或 https:// 主机名，禁止路径/控制字符）
pub fn normalize_named_hostname(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 253 || trimmed.chars().any(char::is_control) {
        return None;
    }
    let host = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    if host.is_empty()
        || host.contains('/')
        || host.contains(' ')
        || !host.contains('.')
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
    {
        return None;
    }
    Some(host.to_ascii_lowercase())
}

/// 隔离与单测使用的假隧道运行时（不访问网络、不拉起真实 `cloudflared`）
#[derive(Default)]
pub struct FakeTunnelRuntime {
    pub state: Mutex<FakeTunnelState>,
}

#[derive(Default)]
pub struct FakeTunnelState {
    pub installed: bool,
    pub fail_download: bool,
    pub fail_spawn: bool,
    pub quick_url: Option<String>,
    pub spawn_count: u32,
}

impl FakeTunnelRuntime {
    pub fn installed(url: &str) -> Self {
        Self {
            state: Mutex::new(FakeTunnelState {
                installed: true,
                fail_download: false,
                fail_spawn: false,
                quick_url: Some(url.to_string()),
                spawn_count: 0,
            }),
        }
    }
}

struct FakeRunningTunnel {
    url: Option<String>,
    alive: bool,
}

impl RunningTunnel for FakeRunningTunnel {
    fn public_url(&self) -> Option<String> {
        self.url.clone()
    }
    fn poll_alive(&mut self) -> bool {
        self.alive
    }
    fn stop(&mut self) {
        self.alive = false;
    }
}

impl TunnelRuntime for FakeTunnelRuntime {
    fn detect(&self, paths: &Paths) -> CloudflaredStatus {
        let guard = self.state.lock().unwrap();
        if guard.installed {
            CloudflaredStatus {
                installed: true,
                path: Some(managed_cloudflared_path(paths).to_string_lossy().into_owned()),
                version: Some("cloudflared version 2026.12.0 (isolated)".into()),
                managed: true,
                downloading: false,
                error_id: None,
            }
        } else {
            CloudflaredStatus::default()
        }
    }

    fn download(&self, paths: &Paths) -> std::result::Result<CloudflaredStatus, String> {
        let mut guard = self.state.lock().unwrap();
        if guard.fail_download {
            return Err("tunnel-download-failed".into());
        }
        guard.installed = true;
        drop(guard);
        Ok(self.detect(paths))
    }

    fn spawn_tunnel(
        &self,
        _binary: &Path,
        _local_port: u16,
        mode: RemoteTunnelMode,
        named_token: Option<&str>,
        named_hostname: Option<&str>,
    ) -> std::result::Result<Box<dyn RunningTunnel>, String> {
        let mut guard = self.state.lock().unwrap();
        if !guard.installed {
            return Err("tunnel-binary-missing".into());
        }
        if guard.fail_spawn {
            return Err("tunnel-spawn-failed".into());
        }
        guard.spawn_count += 1;
        let url = match mode {
            RemoteTunnelMode::Quick => guard
                .quick_url
                .clone()
                .or_else(|| Some("https://cloudlink-test.trycloudflare.com".into())),
            RemoteTunnelMode::Named => {
                if named_token.is_none_or(|t| t.trim().is_empty()) {
                    return Err("tunnel-config-invalid".into());
                }
                named_hostname.map(|h| format!("https://{h}"))
            }
        };
        Ok(Box::new(FakeRunningTunnel { url, alive: true }))
    }
}

/// 隧道状态机控制器（供 `Backend` 与 `PublicServer` 协同驱动重连与状态推送）
pub struct TunnelStateMachine {
    pub state: RemoteTunnelState,
    pub reconnect_attempt: u32,
    pub next_retry_sec: Option<u32>,
    pub error_id: Option<String>,
    pub public_url: Option<String>,
}

impl Default for TunnelStateMachine {
    fn default() -> Self {
        Self {
            state: RemoteTunnelState::Stopped,
            reconnect_attempt: 0,
            next_retry_sec: None,
            error_id: None,
            public_url: None,
        }
    }
}

impl TunnelStateMachine {
    pub fn mark_starting(&mut self) {
        self.state = RemoteTunnelState::Starting;
        self.error_id = None;
        self.next_retry_sec = None;
    }

    pub fn mark_running(&mut self, url: Option<String>) {
        self.state = RemoteTunnelState::Running;
        self.reconnect_attempt = 0;
        self.next_retry_sec = None;
        self.error_id = None;
        self.public_url = url;
    }

    pub fn mark_disconnected(&mut self, error_id: impl Into<String>) -> u32 {
        let wait = next_backoff_sec(self.reconnect_attempt);
        self.reconnect_attempt = self.reconnect_attempt.saturating_add(1);
        self.state = RemoteTunnelState::Reconnecting;
        self.next_retry_sec = Some(wait);
        self.error_id = Some(error_id.into());
        self.public_url = None;
        wait
    }

    pub fn mark_error(&mut self, error_id: impl Into<String>) {
        self.state = RemoteTunnelState::Error;
        self.next_retry_sec = None;
        self.error_id = Some(error_id.into());
    }

    pub fn mark_stopped(&mut self) {
        self.state = RemoteTunnelState::Stopped;
        self.reconnect_attempt = 0;
        self.next_retry_sec = None;
        self.error_id = None;
        self.public_url = None;
    }

    pub fn validate_config(config: &RemoteConfig, has_token: bool) -> std::result::Result<(), &'static str> {
        if config.tunnel_mode == RemoteTunnelMode::Named {
            if !has_token {
                return Err("tunnel-config-invalid");
            }
            if config
                .named_tunnel_hostname
                .as_deref()
                .and_then(normalize_named_hostname)
                .is_none()
            {
                return Err("tunnel-config-invalid");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_sequence_matches_prd_spec() {
        let seq: Vec<u32> = (0..7).map(next_backoff_sec).collect();
        assert_eq!(seq, vec![2, 4, 8, 16, 30, 30, 30]);
    }

    #[test]
    fn extracts_quick_tunnel_url_from_cloudflared_stderr() {
        let line = "2026-12-17 INF |  https://quiet-steel-1234.trycloudflare.com  |";
        assert_eq!(
            extract_quick_tunnel_url(line).as_deref(),
            Some("https://quiet-steel-1234.trycloudflare.com")
        );
        assert!(extract_quick_tunnel_url("https://evil.example.com").is_none());
    }

    #[test]
    fn normalizes_named_tunnel_hostname_and_rejects_paths() {
        assert_eq!(
            normalize_named_hostname("https://MCP.BlessC.com/").as_deref(),
            Some("mcp.blessc.com")
        );
        assert!(normalize_named_hostname("mcp.blessc.com/admin").is_none());
        assert!(normalize_named_hostname("localhost").is_none());
    }

    #[test]
    fn state_machine_tracks_backoff_and_resets_on_recovery() {
        let mut sm = TunnelStateMachine::default();
        sm.mark_starting();
        assert_eq!(sm.state, RemoteTunnelState::Starting);
        assert_eq!(sm.mark_disconnected("tunnel-exited"), 2);
        assert_eq!(sm.mark_disconnected("tunnel-exited"), 4);
        assert_eq!(sm.mark_disconnected("tunnel-exited"), 8);
        assert_eq!(sm.state, RemoteTunnelState::Reconnecting);
        sm.mark_running(Some("https://demo.trycloudflare.com".into()));
        assert_eq!(sm.state, RemoteTunnelState::Running);
        assert_eq!(sm.reconnect_attempt, 0);
        assert_eq!(sm.next_retry_sec, None);
    }
}
