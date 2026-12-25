//! Remote SSH lifecycle orchestrator for `cloudlink-probe` (P15a):
//! - Identity verification before transfer (`StrictHostKeyChecking=yes` + remote machine identity continuity)
//! - System-level low-privilege `cloudlink-probe` systemd service (preferred) & user-level fallback (`systemd --user` + linger check)
//! - Ownership marker checks refusing symlinks or unmanaged files/units (`UnmanagedConflict`)
//! - Staged binary transfer with remote byte-count + SHA-256 verification (`TransferTruncated`)
//! - Post-install/upgrade health gate + automatic rollback preserving previous binary & SQLite history
//! - Explicit stop, uninstall keeping history, and explicit history purge

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::cache::{ProbeArtifactCache, ProbeArtifactSource};
use super::ssh_snapshot::{SSH_SNAPSHOT_SCRIPT, parse_ssh_snapshot};
use crate::model::monitor::{MonitorActionResult, MonitorStepRecord, ServerMonitorStatus};
use crate::monitor_contract::{
    HostSample, MonitorCoverageInfo, PROBE_DEFAULT_FLUSH_SECS, PROBE_DEFAULT_INTERVAL_SECS, ProbeArch, ProbeErrorCode,
    ProbeErrorInfo, ProbeHealthReport, ProbeLifecycleState, ProbePersistenceStatus, ProbeServicePreference,
    ProbeServiceScope, clamp_budget_mib, clamp_retention_days, is_valid_probe_version, is_valid_sha256_hex,
};

/// Two-phase streaming SSH sync timeouts (PRD §8.9 #8 / P17a):
/// fail fast if TCP/SSH handshake stalls before emitting the first line, while allowing
/// up to 90s for chunked historical backfill once the session is streaming.
pub const SSH_SYNC_FIRST_LINE_TIMEOUT: Duration = Duration::from_secs(15);
pub const SSH_SYNC_TOTAL_TIMEOUT: Duration = Duration::from_secs(90);

pub const DIAG_TCP_TIMEOUT: &str = "tcp-timeout";
pub const DIAG_SSH_HANDSHAKE_TIMEOUT: &str = "ssh-handshake-timeout";
pub const DIAG_BACKFILL_TIMEOUT: &str = "backfill-timeout";
pub const DIAG_CONNECTION_REFUSED: &str = "connection-refused";
pub const DIAG_AUTH_FAILED: &str = "auth-failed";
pub const DIAG_HOST_KEY_CHANGED: &str = "host-key-changed";
pub const DIAG_RESOLVE_FAILED: &str = "resolve-failed";
pub const DIAG_NETWORK_UNREACHABLE: &str = "network-unreachable";
pub const DIAG_REMOTE_PERMISSION_DENIED: &str = "remote-permission-denied";
pub const DIAG_PROBE_READBACK_FAILED: &str = "probe-readback-failed";
pub const DIAG_CANCELLED: &str = "cancelled";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransportError {
    pub code: ProbeErrorCode,
    pub diagnostic: Option<String>,
    pub cancelled: bool,
}

impl TransportError {
    pub fn new(code: ProbeErrorCode) -> Self {
        Self {
            code,
            diagnostic: None,
            cancelled: false,
        }
    }

    pub fn with_diagnostic(code: ProbeErrorCode, diagnostic: impl Into<String>) -> Self {
        Self {
            code,
            diagnostic: Some(diagnostic.into()),
            cancelled: false,
        }
    }

    pub fn cancelled() -> Self {
        Self {
            code: ProbeErrorCode::SshUnavailable,
            diagnostic: Some(DIAG_CANCELLED.to_string()),
            cancelled: true,
        }
    }
}

impl From<ProbeErrorCode> for TransportError {
    fn from(code: ProbeErrorCode) -> Self {
        Self::new(code)
    }
}

/// Maps SSH exit status, stderr text, and timeout phase into a desensitized diagnostic ID.
/// Never echoes hostnames, IPs, paths, or credentials from raw stderr.
pub fn classify_ssh_failure(
    exit_code: Option<i32>,
    stderr: &[u8],
    timed_out: bool,
    first_line_received: bool,
) -> TransportError {
    let lower = String::from_utf8_lossy(stderr).to_ascii_lowercase();
    if lower.contains("remote host identification has changed")
        || lower.contains("host key verification failed")
    {
        return TransportError::with_diagnostic(ProbeErrorCode::ServerIdentityMismatch, DIAG_HOST_KEY_CHANGED);
    }
    if lower.contains("permission denied (publickey")
        || lower.contains("permission denied (password")
        || lower.contains("permission denied (keyboard-interactive")
        || lower.contains("permission denied (gssapi")
        || lower.contains("authentication failed")
        || lower.contains("no more authentication methods")
        || lower.contains("too many authentication failures")
    {
        return TransportError::with_diagnostic(ProbeErrorCode::SshUnavailable, DIAG_AUTH_FAILED);
    }
    if lower.contains("connection refused") {
        return TransportError::with_diagnostic(ProbeErrorCode::SshUnavailable, DIAG_CONNECTION_REFUSED);
    }
    if lower.contains("could not resolve hostname")
        || lower.contains("name or service not known")
        || lower.contains("nodename nor servname")
        || lower.contains("temporary failure in name resolution")
    {
        return TransportError::with_diagnostic(ProbeErrorCode::SshUnavailable, DIAG_RESOLVE_FAILED);
    }
    if lower.contains("connection timed out") || lower.contains("operation timed out") {
        return TransportError::with_diagnostic(ProbeErrorCode::SshUnavailable, DIAG_TCP_TIMEOUT);
    }
    if lower.contains("kex_exchange_identification")
        || lower.contains("banner exchange")
        || lower.contains("connection closed during banner")
        || lower.contains("ssh_exchange_identification")
    {
        return TransportError::with_diagnostic(ProbeErrorCode::SshUnavailable, DIAG_SSH_HANDSHAKE_TIMEOUT);
    }
    if lower.contains("network is unreachable")
        || lower.contains("no route to host")
        || lower.contains("connection reset by peer")
        || lower.contains("broken pipe")
        || lower.contains("client_loop: send disconnect")
    {
        return TransportError::with_diagnostic(ProbeErrorCode::SshUnavailable, DIAG_NETWORK_UNREACHABLE);
    }
    if timed_out {
        return TransportError::with_diagnostic(
            ProbeErrorCode::SshUnavailable,
            if first_line_received {
                DIAG_BACKFILL_TIMEOUT
            } else {
                DIAG_SSH_HANDSHAKE_TIMEOUT
            },
        );
    }
    if lower.contains("cloudlink_err=permission_denied") || lower.contains("sudo:") {
        return TransportError::with_diagnostic(ProbeErrorCode::PermissionDenied, DIAG_REMOTE_PERMISSION_DENIED);
    }
    if lower.contains("cloudlink_err=readback_failed") || exit_code == Some(48) {
        return TransportError::with_diagnostic(ProbeErrorCode::ReadbackFailed, DIAG_PROBE_READBACK_FAILED);
    }
    if exit_code == Some(255) {
        if lower.contains("timed out") {
            return TransportError::with_diagnostic(ProbeErrorCode::SshUnavailable, DIAG_TCP_TIMEOUT);
        }
        return TransportError::with_diagnostic(ProbeErrorCode::SshUnavailable, DIAG_SSH_HANDSHAKE_TIMEOUT);
    }
    if lower.contains("permission denied") {
        return TransportError::with_diagnostic(ProbeErrorCode::PermissionDenied, DIAG_REMOTE_PERMISSION_DENIED);
    }
    TransportError::new(ProbeErrorCode::SshUnavailable)
}

fn diagnostic_for_remote_error(code: ProbeErrorCode, output: &RemoteExecOutput) -> Option<String> {
    match code {
        ProbeErrorCode::PermissionDenied => Some(DIAG_REMOTE_PERMISSION_DENIED.to_string()),
        ProbeErrorCode::ReadbackFailed => Some(DIAG_PROBE_READBACK_FAILED.to_string()),
        ProbeErrorCode::ServerIdentityMismatch => {
            let lower = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
            if lower.contains("host key") || lower.contains("remote host identification") {
                Some(DIAG_HOST_KEY_CHANGED.to_string())
            } else {
                None
            }
        }
        ProbeErrorCode::SshUnavailable => {
            classify_ssh_failure(Some(output.exit_code), &output.stderr, false, false).diagnostic
        }
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum StreamLoopOutcome {
    Finished,
    Cancelled,
    TimedOut { first_line_received: bool },
    CallbackFailed(ProbeErrorCode),
    ReadError,
    AuthFailed,
}

fn drive_streaming_lines(
    rx: &mpsc::Receiver<Result<String, ()>>,
    first_line_timeout: Duration,
    total_timeout: Duration,
    cancel: Option<&AtomicBool>,
    auth: &mut Option<AuthPoll>,
    on_line: &mut dyn FnMut(&str) -> Result<(), ProbeErrorCode>,
) -> StreamLoopOutcome {
    let started = Instant::now();
    let total_deadline = started + total_timeout;
    let first_deadline = started + first_line_timeout.min(total_timeout);
    let mut saw_first_line = false;

    loop {
        if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
            return StreamLoopOutcome::Cancelled;
        }
        if auth.as_mut().is_some_and(|poll| poll().is_err()) {
            return StreamLoopOutcome::AuthFailed;
        }
        let active_deadline = if saw_first_line { total_deadline } else { first_deadline };
        let Some(remaining) = active_deadline.checked_duration_since(Instant::now()) else {
            return StreamLoopOutcome::TimedOut {
                first_line_received: saw_first_line,
            };
        };
        let wait = if cancel.is_some() || auth.is_some() {
            remaining.min(Duration::from_millis(25))
        } else {
            remaining
        };
        match rx.recv_timeout(wait) {
            Ok(Ok(line)) => {
                if !line.trim().is_empty() {
                    saw_first_line = true;
                    if let Err(code) = on_line(&line) {
                        return StreamLoopOutcome::CallbackFailed(code);
                    }
                }
            }
            Ok(Err(())) => return StreamLoopOutcome::ReadError,
            Err(mpsc::RecvTimeoutError::Disconnected) => return StreamLoopOutcome::Finished,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if Instant::now() >= active_deadline {
                    return StreamLoopOutcome::TimedOut {
                        first_line_received: saw_first_line,
                    };
                }
            }
        }
    }
}

pub type AuthPoll = Box<dyn FnMut() -> std::io::Result<()> + Send>;
pub type SshSession = (Command, Option<AuthPoll>);
pub type SshCommandFactory = std::sync::Arc<dyn Fn(&str) -> Result<SshSession, ProbeErrorCode> + Send + Sync>;

#[derive(Clone)]
pub struct RemoteSshTarget {
    pub command_factory: Option<SshCommandFactory>,
    pub asset_id: String,
    pub alias: String,
    pub ssh_exe: PathBuf,
    pub ssh_config: Option<PathBuf>,
    pub known_hosts: Option<PathBuf>,
    pub extra_args: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct RemoteExecOutput {
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

pub trait ProbeSshTransport: Send + Sync {
    fn run_remote(
        &self,
        target: &RemoteSshTarget,
        remote_cmd: &str,
        stdin: &[u8],
        timeout: Duration,
    ) -> Result<RemoteExecOutput, ProbeErrorCode>;

    /// Executes `remote_cmd` with cooperative cancellation and desensitized transport diagnostics.
    fn run_remote_with_cancel(
        &self,
        target: &RemoteSshTarget,
        remote_cmd: &str,
        stdin: &[u8],
        timeout: Duration,
        cancel: Option<&AtomicBool>,
    ) -> Result<RemoteExecOutput, TransportError> {
        if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
            return Err(TransportError::cancelled());
        }
        self.run_remote(target, remote_cmd, stdin, timeout)
            .map_err(TransportError::from)
    }

    /// Executes `remote_cmd` in a single SSH session and invokes `on_line` immediately as each
    /// non-empty stdout line arrives, enabling snapshot-first paint before full backfill completes.
    fn run_remote_streaming(
        &self,
        target: &RemoteSshTarget,
        remote_cmd: &str,
        stdin: &[u8],
        timeout: Duration,
        on_line: &mut dyn FnMut(&str) -> Result<(), ProbeErrorCode>,
    ) -> Result<i32, ProbeErrorCode> {
        let out = self.run_remote(target, remote_cmd, stdin, timeout)?;
        let text = String::from_utf8_lossy(&out.stdout);
        for line in text.lines() {
            if !line.trim().is_empty() {
                on_line(line)?;
            }
        }
        Ok(out.exit_code)
    }

    /// Two-phase streaming SSH execution (first-line handshake timeout + full backfill timeout)
    /// with cooperative cancellation and desensitized failure diagnostics (P17a).
    #[allow(clippy::too_many_arguments)]
    fn run_remote_streaming_phased(
        &self,
        target: &RemoteSshTarget,
        remote_cmd: &str,
        stdin: &[u8],
        _first_line_timeout: Duration,
        total_timeout: Duration,
        cancel: Option<&AtomicBool>,
        on_line: &mut dyn FnMut(&str) -> Result<(), ProbeErrorCode>,
    ) -> Result<i32, TransportError> {
        if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
            return Err(TransportError::cancelled());
        }
        let code = self
            .run_remote_streaming(target, remote_cmd, stdin, total_timeout, on_line)
            .map_err(TransportError::from)?;
        if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
            return Err(TransportError::cancelled());
        }
        Ok(code)
    }
}

/// Real system OpenSSH transport (`--` separates target alias, `StrictHostKeyChecking=yes`, no shell escaping of binary stdin).
pub struct SystemSshTransport;

impl SystemSshTransport {
    fn session(target: &RemoteSshTarget, remote_cmd: &str) -> Result<SshSession, ProbeErrorCode> {
        let (mut cmd, auth) = if let Some(factory) = &target.command_factory {
            factory(remote_cmd)?
        } else {
            (Self::build_ssh_command(target, remote_cmd)?, None)
        };
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        Ok((cmd, auth))
    }

    fn build_ssh_command(target: &RemoteSshTarget, remote_cmd: &str) -> Result<Command, ProbeErrorCode> {
        let alias = target.alias.trim();
        if alias.is_empty() || alias.starts_with('-') {
            return Err(ProbeErrorCode::SshUnavailable);
        }
        let mut cmd = Command::new(&target.ssh_exe);
        if let Some(cfg) = &target.ssh_config {
            cmd.args(["-F", &crate::fsx::ssh_path(&cfg.to_string_lossy())]);
        }
        if let Some(kh) = &target.known_hosts {
            let path = crate::fsx::ssh_path(&kh.to_string_lossy());
            let opt = if path.contains(' ') {
                format!("UserKnownHostsFile=\"{path}\"")
            } else {
                format!("UserKnownHostsFile={path}")
            };
            cmd.args(["-o", &opt]);
        }
        cmd.args([
            "-T",
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=15",
            "-o",
            "ServerAliveInterval=10",
            "-o",
            "ServerAliveCountMax=2",
            "-o",
            "IPQoS=none",
            "-o",
            "ConnectionAttempts=1",
            "-o",
            "StrictHostKeyChecking=yes",
            "-o",
            "GlobalKnownHostsFile=none",
            "-o",
            "ControlMaster=no",
            "-o",
            "ControlPath=none",
            "-o",
            "PermitLocalCommand=no",
            "-o",
            "ForwardAgent=no",
            "-o",
            "ForwardX11=no",
            "-o",
            "ClearAllForwardings=yes",
        ]);
        for arg in &target.extra_args {
            cmd.arg(arg);
        }
        cmd.arg("--");
        cmd.arg(alias);
        cmd.arg(remote_cmd);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        Ok(cmd)
    }
}

impl ProbeSshTransport for SystemSshTransport {
    fn run_remote(
        &self,
        target: &RemoteSshTarget,
        remote_cmd: &str,
        stdin: &[u8],
        timeout: Duration,
    ) -> Result<RemoteExecOutput, ProbeErrorCode> {
        self.run_remote_with_cancel(target, remote_cmd, stdin, timeout, None)
            .map_err(|err| err.code)
    }

    fn run_remote_with_cancel(
        &self,
        target: &RemoteSshTarget,
        remote_cmd: &str,
        stdin: &[u8],
        timeout: Duration,
        cancel: Option<&AtomicBool>,
    ) -> Result<RemoteExecOutput, TransportError> {
        if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
            return Err(TransportError::cancelled());
        }
        let (mut cmd, mut auth) = Self::session(target, remote_cmd)?;
        let mut child = cmd.spawn().map_err(|_| ProbeErrorCode::SshUnavailable)?;
        let stdin_payload = stdin.to_vec();
        let writer = child.stdin.take().map(|mut pipe| {
            std::thread::spawn(move || {
                let _ = pipe.write_all(&stdin_payload);
                let _ = pipe.flush();
            })
        });

        // Drain both pipes while SSH runs. A full journal or stderr pipe otherwise blocks process exit.
        let drain = |mut pipe: Box<dyn Read + Send>| {
            std::thread::spawn(move || {
                let mut bytes = Vec::new();
                pipe.read_to_end(&mut bytes).map(|_| bytes)
            })
        };
        let stdout = drain(Box::new(child.stdout.take().unwrap()));
        let stderr = drain(Box::new(child.stderr.take().unwrap()));
        let started = Instant::now();
        let status = loop {
            if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(handle) = writer {
                    let _ = handle.join();
                }
                let _ = stdout.join();
                let _ = stderr.join();
                return Err(TransportError::cancelled());
            }
            if started.elapsed() >= timeout {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(handle) = writer {
                    let _ = handle.join();
                }
                let _ = stdout.join();
                let stderr_bytes = stderr.join().ok().and_then(Result::ok).unwrap_or_default();
                return Err(classify_ssh_failure(None, &stderr_bytes, true, false));
            }
            if auth.as_mut().is_some_and(|poll| poll().is_err()) {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(handle) = writer {
                    let _ = handle.join();
                }
                let _ = stdout.join();
                let stderr_bytes = stderr.join().ok().and_then(Result::ok).unwrap_or_default();
                return Err(classify_ssh_failure(None, &stderr_bytes, false, false));
            }
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => std::thread::sleep(Duration::from_millis(25)),
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(TransportError::new(ProbeErrorCode::SshUnavailable));
                }
            }
        };
        if let Some(handle) = writer {
            let _ = handle.join();
        }
        let stdout = stdout
            .join()
            .ok()
            .and_then(Result::ok)
            .ok_or(ProbeErrorCode::TransferTruncated)?;
        let stderr = stderr
            .join()
            .ok()
            .and_then(Result::ok)
            .ok_or(ProbeErrorCode::TransferTruncated)?;
        if status.code() == Some(255) {
            return Err(classify_ssh_failure(Some(255), &stderr, false, false));
        }
        Ok(RemoteExecOutput {
            exit_code: status.code().unwrap_or(-1),
            stdout,
            stderr,
        })
    }

    fn run_remote_streaming(
        &self,
        target: &RemoteSshTarget,
        remote_cmd: &str,
        stdin: &[u8],
        timeout: Duration,
        on_line: &mut dyn FnMut(&str) -> Result<(), ProbeErrorCode>,
    ) -> Result<i32, ProbeErrorCode> {
        self.run_remote_streaming_phased(
            target,
            remote_cmd,
            stdin,
            SSH_SYNC_FIRST_LINE_TIMEOUT.min(timeout),
            timeout,
            None,
            on_line,
        )
        .map_err(|err| err.code)
    }

    fn run_remote_streaming_phased(
        &self,
        target: &RemoteSshTarget,
        remote_cmd: &str,
        stdin: &[u8],
        first_line_timeout: Duration,
        total_timeout: Duration,
        cancel: Option<&AtomicBool>,
        on_line: &mut dyn FnMut(&str) -> Result<(), ProbeErrorCode>,
    ) -> Result<i32, TransportError> {
        if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
            return Err(TransportError::cancelled());
        }
        let (mut cmd, mut auth) = Self::session(target, remote_cmd)?;
        let mut child = cmd.spawn().map_err(|_| ProbeErrorCode::SshUnavailable)?;

        let stdin_payload = stdin.to_vec();
        let writer = child.stdin.take().map(|mut pipe| {
            std::thread::spawn(move || {
                let _ = pipe.write_all(&stdin_payload);
                let _ = pipe.flush();
            })
        });
        let stderr_reader = child.stderr.take().map(|mut pipe| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = pipe.read_to_end(&mut buf);
                buf
            })
        });

        let stdout = child.stdout.take().ok_or(ProbeErrorCode::SshUnavailable)?;
        let (tx, rx) = mpsc::channel::<Result<String, ()>>();
        let reader = std::thread::spawn(move || {
            let mut br = BufReader::new(stdout);
            let mut line = String::new();
            loop {
                line.clear();
                match br.read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        let trimmed = line.trim_end_matches(['\r', '\n']).to_string();
                        if tx.send(Ok(trimmed)).is_err() {
                            break;
                        }
                    }
                    Err(_) => {
                        let _ = tx.send(Err(()));
                        break;
                    }
                }
            }
        });

        let outcome = drive_streaming_lines(&rx, first_line_timeout, total_timeout, cancel, &mut auth, on_line);
        if outcome != StreamLoopOutcome::Finished {
            let _ = child.kill();
        }
        let status = child.wait().map_err(|_| ProbeErrorCode::SshUnavailable)?;
        if let Some(h) = writer {
            let _ = h.join();
        }
        let _ = reader.join();
        let stderr_bytes = stderr_reader.and_then(|h| h.join().ok()).unwrap_or_default();

        match outcome {
            StreamLoopOutcome::Cancelled => return Err(TransportError::cancelled()),
            StreamLoopOutcome::TimedOut { first_line_received } => {
                return Err(classify_ssh_failure(None, &stderr_bytes, true, first_line_received));
            }
            StreamLoopOutcome::CallbackFailed(code) => return Err(TransportError::from(code)),
            StreamLoopOutcome::ReadError => return Err(TransportError::new(ProbeErrorCode::TransferTruncated)),
            StreamLoopOutcome::AuthFailed => {
                return Err(classify_ssh_failure(None, &stderr_bytes, false, false));
            }
            StreamLoopOutcome::Finished => {}
        }

        if status.code() == Some(255) {
            return Err(classify_ssh_failure(Some(255), &stderr_bytes, false, false));
        }
        Ok(status.code().unwrap_or(-1))
    }
}

#[derive(Debug, Clone)]
pub struct RemoteEnvInspection {
    pub os: String,
    pub arch: ProbeArch,
    pub host_identity: String,
    pub uid: u32,
    pub can_sudo: bool,
    pub systemd_system: bool,
    pub systemd_user: bool,
    pub user_linger: ProbePersistenceStatus,
    pub system_managed: bool,
    pub system_unmanaged_conflict: bool,
    pub user_managed: bool,
    pub user_unmanaged_conflict: bool,
    pub system_active: bool,
    pub user_active: bool,
    pub system_history_exists: bool,
    pub user_history_exists: bool,
}

fn inspect_env_script() -> &'static str {
    r#"set -eu
OS=$(uname -s 2>/dev/null || echo unknown)
ARCH=$(uname -m 2>/dev/null || echo unknown)
UID_VAL=$(id -u)
MID=$(cat /etc/machine-id 2>/dev/null || cat /var/lib/dbus/machine-id 2>/dev/null || hostname 2>/dev/null || echo unknown)
HOST_ID=$(printf '%s:%s' "$OS" "$MID" | sha256sum | awk '{print $1}')
CAN_SUDO=0
if [ "$UID_VAL" = "0" ]; then
  CAN_SUDO=1
elif command -v sudo >/dev/null 2>&1 && sudo -n true >/dev/null 2>&1; then
  CAN_SUDO=1
fi
SYSTEMD_SYSTEM=0
if [ -d /run/systemd/system ] && command -v systemctl >/dev/null 2>&1; then
  SYSTEMD_SYSTEM=1
fi
if [ -d "/run/user/$UID_VAL" ]; then
  export XDG_RUNTIME_DIR="/run/user/$UID_VAL"
else
  export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$UID_VAL}"
fi
if [ -S "$XDG_RUNTIME_DIR/bus" ]; then
  export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"
fi
SYSTEMD_USER=0
if command -v systemctl >/dev/null 2>&1 && systemctl --user show-environment >/dev/null 2>&1; then
  SYSTEMD_USER=1
fi
USER_LINGER=unknown
USER_NAME=$(id -un 2>/dev/null || echo "")
if [ -n "$USER_NAME" ]; then
  if [ -f "/var/lib/systemd/linger/$USER_NAME" ]; then
    USER_LINGER=yes
  elif command -v loginctl >/dev/null 2>&1; then
    LV=$(loginctl show-user "$USER_NAME" -p Linger --value 2>/dev/null || echo "")
    if [ "$LV" = "yes" ] || [ "$LV" = "no" ]; then
      USER_LINGER="$LV"
    fi
  else
    USER_LINGER=no
  fi
fi

check_scope() {
  bin_dir="$1"
  bin_path="$2"
  unit_path="$3"
  data_db="$4"
  managed=0
  conflict=0
  hist=0
  if [ -f "$data_db" ] && [ ! -L "$data_db" ]; then
    hist=1
  elif [ "$CAN_SUDO" = "1" ] && [ "$UID_VAL" != "0" ] && sudo -n test -f "$data_db" 2>/dev/null && sudo -n test ! -L "$data_db" 2>/dev/null; then
    hist=1
  fi
  if [ -L "$bin_dir" ] || [ -L "$bin_path" ] || [ -L "$unit_path" ]; then
    conflict=1
  else
    has_bin=0
    has_unit=0
    [ -e "$bin_path" ] && has_bin=1
    [ -e "$unit_path" ] && has_unit=1
    marker="$bin_dir/.cloudlink.json"
    marker_ok=0
    if [ -f "$marker" ] && [ ! -L "$marker" ] && grep -Fq '"managedBy":"cloudlink"' "$marker" 2>/dev/null && grep -Fq '"kind":"cloudlink-probe"' "$marker" 2>/dev/null; then
      marker_ok=1
    fi
    unit_ok=0
    if [ -f "$unit_path" ] && grep -Fq '# Managed-By: cloudlink-probe' "$unit_path" 2>/dev/null; then
      unit_ok=1
    fi
    if [ "$has_bin" = "1" ] && [ "$marker_ok" != "1" ]; then
      conflict=1
    fi
    if [ "$has_unit" = "1" ] && [ "$unit_ok" != "1" ]; then
      conflict=1
    fi
    if [ "$conflict" = "0" ] && [ "$marker_ok" = "1" ]; then
      managed=1
    fi
  fi
  printf '%s %s %s' "$managed" "$conflict" "$hist"
}

SYS_INFO=$(check_scope /opt/cloudlink-probe /opt/cloudlink-probe/bin/cloudlink-probe /etc/systemd/system/cloudlink-probe.service /var/lib/cloudlink-probe/probe.db)
USR_BASE="${HOME}/.local/share/cloudlink-probe"
USR_INFO=$(check_scope "$USR_BASE" "$USR_BASE/bin/cloudlink-probe" "${HOME}/.config/systemd/user/cloudlink-probe.service" "$USR_BASE/data/probe.db")

SYS_ACTIVE=0
if [ "$SYSTEMD_SYSTEM" = "1" ] && systemctl is-active --quiet cloudlink-probe.service 2>/dev/null; then
  SYS_ACTIVE=1
fi
USR_ACTIVE=0
if [ "$SYSTEMD_USER" = "1" ] && systemctl --user is-active --quiet cloudlink-probe.service 2>/dev/null; then
  USR_ACTIVE=1
fi

printf 'OS=%s\nARCH=%s\nHOST_ID=%s\nUID=%s\nCAN_SUDO=%s\nSYSTEMD_SYSTEM=%s\nSYSTEMD_USER=%s\nUSER_LINGER=%s\nSYS_INFO=%s\nUSR_INFO=%s\nSYS_ACTIVE=%s\nUSR_ACTIVE=%s\n' \
  "$OS" "$ARCH" "$HOST_ID" "$UID_VAL" "$CAN_SUDO" "$SYSTEMD_SYSTEM" "$SYSTEMD_USER" "$USER_LINGER" "$SYS_INFO" "$USR_INFO" "$SYS_ACTIVE" "$USR_ACTIVE"
"#
}

pub fn parse_env_inspection(stdout: &str) -> Result<RemoteEnvInspection, ProbeErrorCode> {
    let mut os = String::new();
    let mut arch_raw = String::new();
    let mut host_identity = String::new();
    let mut uid = u32::MAX;
    let mut can_sudo = false;
    let mut systemd_system = false;
    let mut systemd_user = false;
    let mut user_linger = ProbePersistenceStatus::Unknown;
    let mut sys_info = (false, false, false);
    let mut usr_info = (false, false, false);
    let mut system_active = false;
    let mut user_active = false;

    for line in stdout.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let v = v.trim();
        match k {
            "OS" => os = v.to_string(),
            "ARCH" => arch_raw = v.to_string(),
            "HOST_ID" => host_identity = v.to_string(),
            "UID" => uid = v.parse().unwrap_or(u32::MAX),
            "CAN_SUDO" => can_sudo = v == "1",
            "SYSTEMD_SYSTEM" => systemd_system = v == "1",
            "SYSTEMD_USER" => systemd_user = v == "1",
            "USER_LINGER" => {
                user_linger = match v {
                    "yes" => ProbePersistenceStatus::LingerEnabled,
                    "no" => ProbePersistenceStatus::SessionOnly,
                    _ => ProbePersistenceStatus::Unknown,
                };
            }
            "SYS_INFO" => {
                let p: Vec<&str> = v.split_whitespace().collect();
                if p.len() >= 3 {
                    sys_info = (p[0] == "1", p[1] == "1", p[2] == "1");
                }
            }
            "USR_INFO" => {
                let p: Vec<&str> = v.split_whitespace().collect();
                if p.len() >= 3 {
                    usr_info = (p[0] == "1", p[1] == "1", p[2] == "1");
                }
            }
            "SYS_ACTIVE" => system_active = v == "1",
            "USR_ACTIVE" => user_active = v == "1",
            _ => {}
        }
    }

    if os != "Linux" {
        return Err(ProbeErrorCode::ArchUnsupported);
    }
    let arch = ProbeArch::from_uname_machine(&arch_raw).ok_or(ProbeErrorCode::ArchUnsupported)?;
    if host_identity.is_empty() {
        return Err(ProbeErrorCode::ServerIdentityMismatch);
    }

    Ok(RemoteEnvInspection {
        os,
        arch,
        host_identity,
        uid,
        can_sudo,
        systemd_system,
        systemd_user,
        user_linger,
        system_managed: sys_info.0,
        system_unmanaged_conflict: sys_info.1,
        user_managed: usr_info.0,
        user_unmanaged_conflict: usr_info.1,
        system_active,
        user_active,
        system_history_exists: sys_info.2,
        user_history_exists: usr_info.2,
    })
}

fn select_service_scope(
    env: &RemoteEnvInspection,
    pref: ProbeServicePreference,
) -> Result<ProbeServiceScope, ProbeErrorCode> {
    match pref {
        ProbeServicePreference::SystemOnly => {
            if !env.systemd_system {
                return Err(ProbeErrorCode::SystemdUnavailable);
            }
            if !env.can_sudo {
                return Err(ProbeErrorCode::PermissionDenied);
            }
            if env.system_unmanaged_conflict {
                return Err(ProbeErrorCode::UnmanagedConflict);
            }
            Ok(ProbeServiceScope::System)
        }
        ProbeServicePreference::UserOnly => {
            if !env.systemd_user {
                return Err(ProbeErrorCode::SystemdUnavailable);
            }
            if env.user_unmanaged_conflict {
                return Err(ProbeErrorCode::UnmanagedConflict);
            }
            Ok(ProbeServiceScope::User)
        }
        ProbeServicePreference::SystemPreferred => {
            if env.systemd_system && env.can_sudo {
                if env.system_unmanaged_conflict {
                    return Err(ProbeErrorCode::UnmanagedConflict);
                }
                return Ok(ProbeServiceScope::System);
            }
            if env.systemd_user {
                if env.user_unmanaged_conflict {
                    return Err(ProbeErrorCode::UnmanagedConflict);
                }
                return Ok(ProbeServiceScope::User);
            }
            if !env.systemd_system && !env.systemd_user {
                return Err(ProbeErrorCode::SystemdUnavailable);
            }
            Err(ProbeErrorCode::PermissionDenied)
        }
    }
}

/// Builds the remote staging command that reads raw binary bytes from stdin, verifies exact byte length
/// and SHA-256 digest before making executable, and cleans up immediately on any mismatch.
pub fn build_stage_transfer_command(expected_size: u64, expected_sha256: &str) -> Result<String, ProbeErrorCode> {
    if expected_size == 0 || !is_valid_sha256_hex(expected_sha256) {
        return Err(ProbeErrorCode::ArtifactChecksumMismatch);
    }
    Ok(format!(
        r#"sh -c 'set -eu
umask 077
STAGE=$(mktemp -d /tmp/cloudlink-probe-stage.XXXXXX)
cleanup() {{ rm -f -- "$STAGE/cloudlink-probe"; rmdir "$STAGE"; }}
trap cleanup EXIT
BIN="$STAGE/cloudlink-probe"
cat > "$BIN"
ACTUAL_SIZE=$(wc -c < "$BIN" | tr -d " \t\n")
ACTUAL_SHA=$(sha256sum "$BIN" | cut -d " " -f 1)
if [ "$ACTUAL_SIZE" != "{expected_size}" ] || [ "$ACTUAL_SHA" != "{expected_sha256}" ]; then
  echo "CLOUDLINK_ERR=TRANSFER_TRUNCATED" >&2
  exit 41
fi
chmod 0755 "$BIN"
if ! "$BIN" version --json >/dev/null 2>&1; then
  echo "CLOUDLINK_ERR=ARCH_MISMATCH" >&2
  exit 43
fi
trap - EXIT
printf "STAGED_DIR=%s\nSTAGED_BIN=%s\n" "$STAGE" "$BIN"
'"#
    ))
}

#[allow(clippy::too_many_arguments)]
pub fn build_activate_script(
    scope: ProbeServiceScope,
    staged_dir: &str,
    staged_bin: &str,
    version: &str,
    arch: ProbeArch,
    sha256: &str,
    retention_days: u32,
    budget_mib: u32,
    installed_at: &str,
) -> Result<String, ProbeErrorCode> {
    if !is_valid_probe_version(version)
        || !is_valid_sha256_hex(sha256)
        || staged_bin != format!("{staged_dir}/cloudlink-probe")
        || !staged_dir
            .strip_prefix("/tmp/cloudlink-probe-stage.")
            .is_some_and(|suffix| suffix.len() == 6 && suffix.bytes().all(|b| b.is_ascii_alphanumeric()))
        || installed_at.contains(['\'', '\n', '\r'])
    {
        return Err(ProbeErrorCode::Internal);
    }
    let retention = clamp_retention_days(retention_days);
    let budget = clamp_budget_mib(budget_mib);
    let marker_json = format!(
        r#"{{"managedBy":"cloudlink","kind":"cloudlink-probe","version":"{version}","arch":"{}","sha256":"{sha256}","serviceScope":"{}","installedAt":"{installed_at}"}}"#,
        arch.as_str(),
        match scope {
            ProbeServiceScope::System => "system",
            ProbeServiceScope::User => "user",
            ProbeServiceScope::None => return Err(ProbeErrorCode::Internal),
        }
    );
    let setup = format!(
        r#"STAGE_BIN='{staged_bin}'
EXPECTED_SHA='{sha256}'
NEW_MARKER='{marker_json}'
INTERVAL={PROBE_DEFAULT_INTERVAL_SECS}
FLUSH={PROBE_DEFAULT_FLUSH_SECS}
RETENTION={retention}
BUDGET={budget}
"#
    );
    let body = managed_script(scope, &format!("{setup}{}", include_str!("activate-probe.sh")))?;
    Ok(format!(
        r#"set -eu
STAGE_DIR='{staged_dir}'
cleanup_stage() {{
  if [ -d "$STAGE_DIR" ] && [ ! -L "$STAGE_DIR" ] && [ "$(stat -c %u "$STAGE_DIR")" = "$(id -u)" ]; then
    rm -f -- "$STAGE_DIR/cloudlink-probe"
    rmdir "$STAGE_DIR" 2>/dev/null || true
  fi
}}
trap cleanup_stage EXIT
(
{body}
)"#
    ))
}

fn managed_script(scope: ProbeServiceScope, action: &str) -> Result<String, ProbeErrorCode> {
    let checks = include_str!("managed-probe.sh");
    match scope {
        ProbeServiceScope::System => Ok(format!(
            r#"set -eu
run_priv() {{ if [ "$(id -u)" = 0 ]; then "$@"; else sudo -n "$@"; fi; }}
run_priv sh -s <<'CLOUDLINK_MANAGED'
SCOPE=system
{checks}
{action}
CLOUDLINK_MANAGED
"#
        )),
        ProbeServiceScope::User => Ok(format!("SCOPE=user\n{checks}\n{action}\n")),
        ProbeServiceScope::None => Err(ProbeErrorCode::Internal),
    }
}

// Check identity in the same SSH session as the mutation, including after alias changes.
pub(super) fn on_pinned_host(host: Option<&str>, script: &str) -> Result<String, ProbeErrorCode> {
    let host = host
        .filter(|h| !h.is_empty() && h.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b)))
        .ok_or(ProbeErrorCode::ServerIdentityMismatch)?;
    Ok(format!(
        r#"set -eu
MID=$(cat /etc/machine-id 2>/dev/null || cat /var/lib/dbus/machine-id 2>/dev/null || hostname)
[ -n "$MID" ] && [ "$(printf '%s:%s' "$(uname -s)" "$MID" | sha256sum | cut -d ' ' -f 1)" = '{host}' ] || exit 49
{script}"#
    ))
}

pub fn run_pinned_script(
    transport: &dyn ProbeSshTransport,
    target: &RemoteSshTarget,
    status: &ServerMonitorStatus,
    script: &str,
    timeout: Duration,
) -> Result<RemoteExecOutput, ProbeErrorCode> {
    run_pinned_script_with_detail(transport, target, status, script, timeout).map_err(|e| e.code)
}

fn run_pinned_script_with_detail(
    transport: &dyn ProbeSshTransport,
    target: &RemoteSshTarget,
    status: &ServerMonitorStatus,
    script: &str,
    timeout: Duration,
) -> Result<RemoteExecOutput, TransportError> {
    let pinned = on_pinned_host(status.host_fingerprint.as_deref(), script)?;
    let out = transport.run_remote_with_cancel(target, "sh -s", pinned.as_bytes(), timeout, None)?;
    if out.exit_code == 49 {
        return Err(TransportError::new(ProbeErrorCode::ServerIdentityMismatch));
    }
    Ok(out)
}

pub fn sample_is_fresh(report: &ProbeHealthReport) -> bool {
    report.ok
        && report.latest_sample.as_ref().is_some_and(|sample| {
            crate::time::parse_rfc3339(&report.checked_at)
                .is_some_and(|checked| (0..=90).contains(&checked.saturating_sub(sample.collected_at_ms / 1000)))
        })
}

pub fn build_read_snapshot_script(scope: ProbeServiceScope) -> Result<&'static str, ProbeErrorCode> {
    match scope {
        ProbeServiceScope::System => Ok(r#"set -eu
BIN=/opt/cloudlink-probe/bin/cloudlink-probe
DB=/var/lib/cloudlink-probe/probe.db
if [ ! -x "$BIN" ]; then
  echo "CLOUDLINK_ERR=READBACK_FAILED" >&2
  exit 48
fi
if [ "$(id -u)" = "0" ]; then
  exec su -s /bin/sh cloudlink-probe -c "'$BIN' snapshot --db '$DB' --json"
elif command -v sudo >/dev/null 2>&1 && sudo -n -u cloudlink-probe true >/dev/null 2>&1; then
  exec sudo -n -u cloudlink-probe "$BIN" snapshot --db "$DB" --json
else
  exec "$BIN" snapshot --db "$DB" --json
fi
"#),
        ProbeServiceScope::User => Ok(r#"set -eu
BIN="${HOME}/.local/share/cloudlink-probe/bin/cloudlink-probe"
DB="${HOME}/.local/share/cloudlink-probe/data/probe.db"
if [ ! -x "$BIN" ]; then
  echo "CLOUDLINK_ERR=READBACK_FAILED" >&2
  exit 48
fi
exec "$BIN" snapshot --db "$DB" --json
"#),
        ProbeServiceScope::None => Err(ProbeErrorCode::ReadbackFailed),
    }
}

/// Builds the single-SSH streaming sync command (`stdin` carries raw `SyncRequest` JSON directly).
pub fn build_sync_remote_cmd(scope: ProbeServiceScope) -> Result<&'static str, ProbeErrorCode> {
    match scope {
        ProbeServiceScope::System => Ok(
            r#"BIN=/opt/cloudlink-probe/bin/cloudlink-probe; DB=/var/lib/cloudlink-probe/probe.db; [ -x "$BIN" ] || { echo "CLOUDLINK_ERR=READBACK_FAILED" >&2; exit 48; }; if [ "$(id -u)" = "0" ]; then exec su -s /bin/sh cloudlink-probe -c "'$BIN' sync --db '$DB' --request-stdin"; elif command -v sudo >/dev/null 2>&1 && sudo -n -u cloudlink-probe true >/dev/null 2>&1; then exec sudo -n -u cloudlink-probe "$BIN" sync --db "$DB" --request-stdin; else exec "$BIN" sync --db "$DB" --request-stdin; fi"#,
        ),
        ProbeServiceScope::User => Ok(
            r#"BIN="${HOME}/.local/share/cloudlink-probe/bin/cloudlink-probe"; DB="${HOME}/.local/share/cloudlink-probe/data/probe.db"; [ -x "$BIN" ] || { echo "CLOUDLINK_ERR=READBACK_FAILED" >&2; exit 48; }; exec "$BIN" sync --db "$DB" --request-stdin"#,
        ),
        ProbeServiceScope::None => Err(ProbeErrorCode::ReadbackFailed),
    }
}

pub fn build_set_policy_script(
    scope: ProbeServiceScope,
    retention_days: u32,
    budget_mib: Option<u32>,
) -> Result<String, ProbeErrorCode> {
    let retention = clamp_retention_days(retention_days);
    let budget_arg = budget_mib
        .map(|b| format!(" --budget-mib {}", clamp_budget_mib(b)))
        .unwrap_or_default();
    managed_script(
        scope,
        &format!(
            r#"
[ -f "$MARKER" ] && [ -f "$UNIT" ] && [ -f "$DB_PATH" ] || conflict
probe set-policy --db "$DB_PATH" --retention-days {retention}{budget_arg} --json
"#
        ),
    )
}

pub fn build_docker_events_script(scope: ProbeServiceScope, enabled: bool) -> Result<String, ProbeErrorCode> {
    let action = if enabled { "--enable" } else { "--disable" };
    managed_script(
        scope,
        &format!(
            r#"
[ -f "$MARKER" ] && [ -f "$UNIT" ] && [ -f "$DB_PATH" ] || conflict
if [ "{action}" = --enable ]; then ctl is-active --quiet "$NAME"; fi
probe docker-events --db "$DB_PATH" {action}
"#
        ),
    )
}

pub fn build_stop_script(scope: ProbeServiceScope) -> Result<String, ProbeErrorCode> {
    managed_script(
        scope,
        r#"
[ -f "$MARKER" ] && [ -f "$UNIT" ] || conflict
ctl disable --now "$NAME" >/dev/null 2>&1
if ctl is-active --quiet "$NAME"; then exit 1; fi
echo CLOUDLINK_STOPPED=1
"#,
    )
}

pub fn build_uninstall_script(scope: ProbeServiceScope, purge_history: bool) -> Result<String, ProbeErrorCode> {
    let purge = u8::from(purge_history);
    managed_script(
        scope,
        &format!(
            r#"
PURGE={purge}
if [ -f "$UNIT" ]; then
  ctl disable --now "$NAME" >/dev/null 2>&1
  if ctl is-active --quiet "$NAME"; then exit 1; fi
  rm -f -- "$UNIT"
  ctl daemon-reload
fi
if [ -f "$MARKER" ]; then
  rm -f -- "$BIN" "$BIN.prev" "$MARKER.prev" "$BASE/$NAME.prev" "$MARKER"
  rmdir "$BIN_DIR" 2>/dev/null || true
fi
HISTORY_PRESERVED=0
if [ "$PURGE" = 1 ] && [ -f "$DATA_MARKER" ]; then
  rm -f -- "$DB_PATH" "$DB_PATH-wal" "$DB_PATH-shm" "$DB_PATH-journal" "$DATA_MARKER"
  rmdir "$DATA_DIR" 2>/dev/null || true
elif [ -f "$DB_PATH" ]; then
  HISTORY_PRESERVED=1
fi
rmdir "$BASE" 2>/dev/null || true
printf 'UNINSTALLED=1\nHISTORY_PRESERVED=%s\n' "$HISTORY_PRESERVED"
"#
        ),
    )
}

fn classify_remote_error(output: &RemoteExecOutput, fallback: ProbeErrorCode) -> ProbeErrorCode {
    let stderr = String::from_utf8_lossy(&output.stderr);
    if output.exit_code == 49 {
        ProbeErrorCode::ServerIdentityMismatch
    } else if stderr.contains("CLOUDLINK_ERR=TRANSFER_TRUNCATED") || output.exit_code == 41 {
        ProbeErrorCode::TransferTruncated
    } else if stderr.contains("CLOUDLINK_ERR=UNMANAGED_CONFLICT") || output.exit_code == 42 {
        ProbeErrorCode::UnmanagedConflict
    } else if stderr.contains("CLOUDLINK_ERR=ARCH_MISMATCH") || output.exit_code == 43 {
        ProbeErrorCode::ArchMismatch
    } else if stderr.contains("CLOUDLINK_ERR=PERMISSION_DENIED") || output.exit_code == 44 {
        ProbeErrorCode::PermissionDenied
    } else if stderr.contains("CLOUDLINK_ERR=HEALTH_FAILED_ROLLED_BACK") || output.exit_code == 46 {
        ProbeErrorCode::RollbackSucceeded
    } else if stderr.contains("CLOUDLINK_ERR=ROLLBACK_FAILED") || output.exit_code == 47 {
        ProbeErrorCode::RollbackFailed
    } else if stderr.contains("CLOUDLINK_ERR=HEALTH_FAILED") || output.exit_code == 45 {
        ProbeErrorCode::HealthCheckFailed
    } else if stderr.contains("CLOUDLINK_ERR=READBACK_FAILED") || output.exit_code == 48 {
        ProbeErrorCode::ReadbackFailed
    } else {
        fallback
    }
}

fn push_step(steps: &mut Vec<MonitorStepRecord>, name: &str, ok: bool, code: Option<ProbeErrorCode>, started: Instant) {
    steps.push(MonitorStepRecord {
        step: name.to_string(),
        ok,
        code,
        ms: started.elapsed().as_millis().min(u32::MAX as u128) as u32,
    });
}

fn error_info(
    code: ProbeErrorCode,
    step: &str,
    duration_ms: u32,
    detail: Option<String>,
    rolled_back: bool,
) -> ProbeErrorInfo {
    ProbeErrorInfo {
        code,
        step: Some(step.to_string()),
        retryable: Some(code.is_retryable()),
        duration_ms: Some(duration_ms),
        detail,
        at: crate::time::now_rfc3339(),
        rolled_back,
    }
}

fn total_steps_ms(steps: &[MonitorStepRecord]) -> u32 {
    steps.iter().fold(0u32, |acc, s| acc.saturating_add(s.ms))
}

fn persistence_for(scope: ProbeServiceScope, env: &RemoteEnvInspection) -> ProbePersistenceStatus {
    match scope {
        ProbeServiceScope::System => ProbePersistenceStatus::Guaranteed,
        ProbeServiceScope::User => env.user_linger,
        ProbeServiceScope::None => ProbePersistenceStatus::Unknown,
    }
}

/// Runs the full verified install/upgrade closed loop:
/// 1) Inspect target OS/arch/host identity & sudo/systemd capabilities
/// 2) Verify server identity continuity against pinned fingerprint (if previously installed)
/// 3) Resolve & verify signed artifact from cache/source (minisign + SHA-256 + ELF arch)
/// 4) Transfer binary via SSH stdin & verify remote byte length + SHA-256 + `version --json`
/// 5) Atomic activate + systemd start + health gate (with automatic rollback on upgrade health failure)
/// 6) Separate SSH readback of persisted sample (`snapshot --json`) — only then mark `Running`!
#[allow(clippy::too_many_arguments)]
pub fn install_or_upgrade_probe(
    transport: &dyn ProbeSshTransport,
    target: &RemoteSshTarget,
    cache: &ProbeArtifactCache,
    source: &dyn ProbeArtifactSource,
    target_version: &str,
    service_preference: ProbeServicePreference,
    retention_days: u32,
    budget_mib: u32,
    previous: Option<&ServerMonitorStatus>,
) -> MonitorActionResult {
    install_or_upgrade_probe_with_progress(
        transport,
        target,
        cache,
        source,
        target_version,
        service_preference,
        retention_days,
        budget_mib,
        previous,
        |_, _, _| {},
    )
}

#[allow(clippy::too_many_arguments)]
pub fn install_or_upgrade_probe_with_progress<F>(
    transport: &dyn ProbeSshTransport,
    target: &RemoteSshTarget,
    cache: &ProbeArtifactCache,
    source: &dyn ProbeArtifactSource,
    target_version: &str,
    service_preference: ProbeServicePreference,
    retention_days: u32,
    budget_mib: u32,
    previous: Option<&ServerMonitorStatus>,
    mut on_progress: F,
) -> MonitorActionResult
where
    F: FnMut(&str, u32, &[MonitorStepRecord]),
{
    let now = crate::time::now_rfc3339();
    let retention = clamp_retention_days(retention_days);
    let budget = clamp_budget_mib(budget_mib);
    let mut status = previous
        .cloned()
        .unwrap_or_else(|| ServerMonitorStatus::disabled(&target.asset_id, now.clone()));
    status.target_version = Some(target_version.to_string());
    status.updated_at = now;

    let mut steps = Vec::new();

    // Step 1: Inspect remote host & identity
    on_progress("inspect-remote", 0, &steps);
    let t0 = Instant::now();
    let env_out = match transport.run_remote_with_cancel(
        target,
        "sh -s",
        inspect_env_script().as_bytes(),
        Duration::from_secs(20),
        None,
    ) {
        Ok(out) if out.exit_code == 0 => out,
        Ok(out) => {
            let code = classify_remote_error(&out, ProbeErrorCode::SshUnavailable);
            let detail = diagnostic_for_remote_error(code, &out);
            push_step(&mut steps, "inspect-remote", false, Some(code), t0);
            status.state = if previous.is_some_and(|p| {
                p.installed_version.is_some() || p.state == ProbeLifecycleState::Unverified
            }) {
                ProbeLifecycleState::Unverified
            } else {
                ProbeLifecycleState::Failed
            };
            status.last_error = Some(error_info(
                code,
                "inspect-remote",
                total_steps_ms(&steps),
                detail,
                false,
            ));
            return MonitorActionResult { status, steps };
        }
        Err(err) => {
            push_step(&mut steps, "inspect-remote", false, Some(err.code), t0);
            status.state = if previous.is_some_and(|p| {
                p.installed_version.is_some() || p.state == ProbeLifecycleState::Unverified
            }) {
                ProbeLifecycleState::Unverified
            } else {
                ProbeLifecycleState::Failed
            };
            status.last_error = Some(error_info(
                err.code,
                "inspect-remote",
                total_steps_ms(&steps),
                err.diagnostic,
                false,
            ));
            return MonitorActionResult { status, steps };
        }
    };
    let env = match parse_env_inspection(&String::from_utf8_lossy(&env_out.stdout)) {
        Ok(e) => e,
        Err(code) => {
            push_step(&mut steps, "inspect-remote", false, Some(code), t0);
            status.state = ProbeLifecycleState::Failed;
            status.last_error = Some(error_info(code, "inspect-remote", total_steps_ms(&steps), None, false));
            return MonitorActionResult { status, steps };
        }
    };
    if let Some(pinned) = previous.and_then(|p| p.host_fingerprint.as_deref())
        && pinned != env.host_identity
    {
        push_step(
            &mut steps,
            "verify-host-identity",
            false,
            Some(ProbeErrorCode::ServerIdentityMismatch),
            t0,
        );
        status.state = ProbeLifecycleState::Unverified;
        status.last_error = Some(error_info(
            ProbeErrorCode::ServerIdentityMismatch,
            "verify-host-identity",
            total_steps_ms(&steps),
            None,
            false,
        ));
        return MonitorActionResult { status, steps };
    }
    push_step(&mut steps, "inspect-remote", true, None, t0);

    // Step 2: Select service scope & check unmanaged conflicts
    let t1 = Instant::now();
    let scope = match select_service_scope(&env, service_preference) {
        Ok(s) => s,
        Err(code) => {
            push_step(&mut steps, "select-scope", false, Some(code), t1);
            status.state = ProbeLifecycleState::Failed;
            status.arch = Some(env.arch);
            status.last_error = Some(error_info(code, "select-scope", total_steps_ms(&steps), None, false));
            return MonitorActionResult { status, steps };
        }
    };
    push_step(&mut steps, "select-scope", true, None, t1);

    // P16a retry reconciliation: if a prior install/upgrade was interrupted or unverified,
    // check whether the remote managed probe has already switched to `target_version` and is healthy.
    // If the remote managed service is already active but readback is uncertain (timeout/parse/unhealthy),
    // stay `Unverified` instead of blindly overwriting or restarting an unknown running probe.
    let remote_managed_active = match scope {
        ProbeServiceScope::System => env.system_managed && env.system_active,
        ProbeServiceScope::User => env.user_managed && env.user_active,
        ProbeServiceScope::None => false,
    };
    let should_reconcile = remote_managed_active
        && previous.is_none_or(|p| {
            p.state != ProbeLifecycleState::Running || p.installed_version.as_deref() != Some(target_version)
        });
    if should_reconcile {
        let t_rec = Instant::now();
        let unverified_hold = |steps: &mut Vec<MonitorStepRecord>, code: ProbeErrorCode| {
            push_step(steps, "verify-readback", false, Some(code), t_rec);
            let mut held = status.clone();
            held.state = ProbeLifecycleState::Unverified;
            held.arch = Some(env.arch);
            if held.service_scope == ProbeServiceScope::None {
                held.service_scope = scope;
            }
            if held.host_fingerprint.is_none() && code != ProbeErrorCode::ServerIdentityMismatch {
                held.host_fingerprint = Some(env.host_identity.clone());
            }
            held.last_error = Some(error_info(
                code,
                "verify-readback",
                total_steps_ms(steps),
                None,
                false,
            ));
            MonitorActionResult {
                status: held,
                steps: steps.clone(),
            }
        };
        let read_script = match build_read_snapshot_script(scope)
            .and_then(|script| on_pinned_host(Some(&env.host_identity), script))
        {
            Ok(s) => s,
            Err(code) => return unverified_hold(&mut steps, code),
        };
        let snap_out = match transport.run_remote(target, "sh -s", read_script.as_bytes(), Duration::from_secs(20)) {
            Ok(out) if out.exit_code == 0 => out,
            Ok(out) => {
                let code = classify_remote_error(&out, ProbeErrorCode::ReadbackFailed);
                return unverified_hold(&mut steps, code);
            }
            Err(code) => return unverified_hold(&mut steps, code),
        };
        let report: ProbeHealthReport = match serde_json::from_slice(&snap_out.stdout) {
            Ok(r) => r,
            Err(_) => return unverified_hold(&mut steps, ProbeErrorCode::ReadbackFailed),
        };
        if report
            .host_identity
            .as_deref()
            .is_some_and(|id| id != env.host_identity)
        {
            return unverified_hold(&mut steps, ProbeErrorCode::ServerIdentityMismatch);
        }
        if report.version == target_version && report.arch == env.arch {
            if report.latest_sample.is_none() {
                return unverified_hold(&mut steps, ProbeErrorCode::SampleEmpty);
            }
            if !sample_is_fresh(&report) || report.capabilities.listening_sockets != 0 {
                return unverified_hold(&mut steps, ProbeErrorCode::HealthCheckFailed);
            }
            if report
                .coverage
                .as_ref()
                .is_none_or(|c| c.retention_days == retention && c.budget_bytes == u64::from(budget) * 1024 * 1024)
            {
                push_step(&mut steps, "verify-readback", true, None, t_rec);
                on_progress("activate-service", 3, &steps);
                let verified_at = crate::time::now_rfc3339();
                status.enabled = true;
                status.retention_days = report.coverage.as_ref().map_or(retention, |c| c.retention_days);
                status.budget_bytes = report
                    .coverage
                    .as_ref()
                    .map_or(u64::from(budget) * 1024 * 1024, |c| c.budget_bytes);
                status.state = ProbeLifecycleState::Running;
                status.service_scope = scope;
                status.persistence = persistence_for(scope, &env);
                status.installed_version = Some(report.version);
                status.arch = Some(report.arch);
                status.running_user = Some(report.capabilities.running_user.clone());
                status.last_verified_at = Some(verified_at.clone());
                status.last_sample_at = report.latest_sample.as_ref().map(|s| s.collected_at.clone());
                status.last_sample = report.latest_sample;
                status.docker_events_enabled =
                    report.capabilities.docker_events == crate::monitor_contract::ProbeCapabilityAvailability::Available;
                status.docker_events_source = status.docker_events_enabled.then(|| "journald".into());
                status.capabilities = Some(report.capabilities);
                status.storage_bytes = Some(report.db_bytes);
                status.source_db_id = report.source_db_id;
                status.coverage = report.coverage;
                status.history_preserved = false;
                status.host_fingerprint = Some(env.host_identity);
                status.last_error = None;
                status.updated_at = verified_at;
                return MonitorActionResult { status, steps };
            }
        }
    }

    // Step 3: Resolve and cryptographically verify artifact (minisign + SHA-256 + ELF arch)
    on_progress("verify-artifact", 1, &steps);
    let t2 = Instant::now();
    let artifact = match cache.resolve_verified(source, target_version, env.arch, true) {
        Ok(a) => a,
        Err(code) => {
            push_step(&mut steps, "verify-artifact", false, Some(code), t2);
            status.state = if previous.is_some_and(|p| p.state == ProbeLifecycleState::Running) {
                ProbeLifecycleState::Running
            } else {
                ProbeLifecycleState::Failed
            };
            status.arch = Some(env.arch);
            status.last_error = Some(error_info(code, "verify-artifact", total_steps_ms(&steps), None, false));
            return MonitorActionResult { status, steps };
        }
    };
    push_step(&mut steps, "verify-artifact", true, None, t2);

    // Step 4: Transfer binary via SSH stdin & verify remote byte length + SHA-256
    on_progress("transfer-binary", 2, &steps);
    let t3 = Instant::now();
    let stage_cmd = match build_stage_transfer_command(artifact.entry.size, &artifact.entry.sha256)
        .and_then(|cmd| on_pinned_host(Some(&env.host_identity), &cmd))
    {
        Ok(c) => c,
        Err(code) => {
            push_step(&mut steps, "transfer-binary", false, Some(code), t3);
            status.state = ProbeLifecycleState::Failed;
            status.last_error = Some(error_info(code, "transfer-binary", total_steps_ms(&steps), None, false));
            return MonitorActionResult { status, steps };
        }
    };
    let stage_out = match transport.run_remote(target, &stage_cmd, &artifact.binary_bytes, Duration::from_secs(90)) {
        Ok(out) if out.exit_code == 0 => out,
        Ok(out) => {
            let code = classify_remote_error(&out, ProbeErrorCode::TransferTruncated);
            push_step(&mut steps, "transfer-binary", false, Some(code), t3);
            status.state = if code == ProbeErrorCode::ServerIdentityMismatch {
                ProbeLifecycleState::Unverified
            } else {
                previous.map_or(ProbeLifecycleState::Failed, |prior| prior.state)
            };
            status.last_error = Some(error_info(code, "transfer-binary", total_steps_ms(&steps), None, false));
            return MonitorActionResult { status, steps };
        }
        Err(code) => {
            push_step(&mut steps, "transfer-binary", false, Some(code), t3);
            status.state = if previous.is_some_and(|p| p.installed_version.is_some()) {
                ProbeLifecycleState::Unverified
            } else {
                ProbeLifecycleState::Failed
            };
            status.last_error = Some(error_info(code, "transfer-binary", total_steps_ms(&steps), None, false));
            return MonitorActionResult { status, steps };
        }
    };
    let stage_stdout = String::from_utf8_lossy(&stage_out.stdout);
    let mut staged_dir = None;
    let mut staged_bin = None;
    for line in stage_stdout.lines() {
        if let Some(v) = line.strip_prefix("STAGED_DIR=") {
            staged_dir = Some(v.trim().to_string());
        } else if let Some(v) = line.strip_prefix("STAGED_BIN=") {
            staged_bin = Some(v.trim().to_string());
        }
    }
    let (Some(staged_dir), Some(staged_bin)) = (staged_dir, staged_bin) else {
        push_step(
            &mut steps,
            "transfer-binary",
            false,
            Some(ProbeErrorCode::TransferTruncated),
            t3,
        );
        status.state = ProbeLifecycleState::Failed;
        status.last_error = Some(error_info(
            ProbeErrorCode::TransferTruncated,
            "transfer-binary",
            total_steps_ms(&steps),
            None,
            false,
        ));
        return MonitorActionResult { status, steps };
    };
    push_step(&mut steps, "transfer-binary", true, None, t3);

    // Step 5: Atomic swap, systemd activation, and health gate (with automatic rollback)
    on_progress("activate-service", 3, &steps);
    let t4 = Instant::now();
    let installed_at = crate::time::now_rfc3339();
    let activate_script = match build_activate_script(
        scope,
        &staged_dir,
        &staged_bin,
        &artifact.manifest.version,
        env.arch,
        &artifact.entry.sha256,
        retention,
        budget,
        &installed_at,
    )
    .and_then(|s| on_pinned_host(Some(&env.host_identity), &s))
    {
        Ok(s) => s,
        Err(code) => {
            push_step(&mut steps, "activate-service", false, Some(code), t4);
            status.state = ProbeLifecycleState::Failed;
            status.last_error = Some(error_info(code, "activate-service", total_steps_ms(&steps), None, false));
            return MonitorActionResult { status, steps };
        }
    };
    let activate_out = match transport.run_remote(target, "sh -s", activate_script.as_bytes(), Duration::from_secs(60))
    {
        Ok(out) => out,
        Err(code) => {
            push_step(&mut steps, "activate-service", false, Some(code), t4);
            // Connection dropped after swap started: desktop cannot confirm remote state -> Unverified!
            status.state = ProbeLifecycleState::Unverified;
            status.arch = Some(env.arch);
            if status.service_scope == ProbeServiceScope::None {
                status.service_scope = scope;
            }
            if status.host_fingerprint.is_none() {
                status.host_fingerprint = Some(env.host_identity);
            }
            status.last_error = Some(error_info(code, "activate-service", total_steps_ms(&steps), None, false));
            return MonitorActionResult { status, steps };
        }
    };
    if activate_out.exit_code != 0 {
        let code = classify_remote_error(&activate_out, ProbeErrorCode::HealthCheckFailed);
        let rolled_back = code == ProbeErrorCode::RollbackSucceeded;
        push_step(&mut steps, "activate-service", false, Some(code), t4);
        status.state = if rolled_back {
            previous.map_or(ProbeLifecycleState::Unverified, |prior| prior.state)
        } else if matches!(
            code,
            ProbeErrorCode::RollbackFailed | ProbeErrorCode::ServerIdentityMismatch
        ) {
            ProbeLifecycleState::Unverified
        } else {
            ProbeLifecycleState::Failed
        };
        status.last_error = Some(error_info(
            code,
            "activate-service",
            total_steps_ms(&steps),
            None,
            rolled_back,
        ));
        status.updated_at = crate::time::now_rfc3339();
        return MonitorActionResult { status, steps };
    }
    push_step(&mut steps, "activate-service", true, None, t4);

    // Step 6: Independent SSH readback of persisted sample (`snapshot --json`)
    let t5 = Instant::now();
    let read_script =
        match build_read_snapshot_script(scope).and_then(|script| on_pinned_host(Some(&env.host_identity), script)) {
            Ok(s) => s,
            Err(code) => {
                push_step(&mut steps, "verify-readback", false, Some(code), t5);
                status.state = ProbeLifecycleState::Unverified;
                status.arch = Some(env.arch);
                if status.service_scope == ProbeServiceScope::None {
                    status.service_scope = scope;
                }
                if status.host_fingerprint.is_none() {
                    status.host_fingerprint = Some(env.host_identity);
                }
                status.last_error = Some(error_info(code, "verify-readback", total_steps_ms(&steps), None, false));
                return MonitorActionResult { status, steps };
            }
        };
    let snap_out = match transport.run_remote(target, "sh -s", read_script.as_bytes(), Duration::from_secs(20)) {
        Ok(out) if out.exit_code == 0 => out,
        Ok(out) => {
            let code = classify_remote_error(&out, ProbeErrorCode::ReadbackFailed);
            push_step(&mut steps, "verify-readback", false, Some(code), t5);
            status.state = ProbeLifecycleState::Unverified;
            status.arch = Some(env.arch);
            if status.service_scope == ProbeServiceScope::None {
                status.service_scope = scope;
            }
            if status.host_fingerprint.is_none() && code != ProbeErrorCode::ServerIdentityMismatch {
                status.host_fingerprint = Some(env.host_identity);
            }
            status.last_error = Some(error_info(code, "verify-readback", total_steps_ms(&steps), None, false));
            return MonitorActionResult { status, steps };
        }
        Err(code) => {
            push_step(&mut steps, "verify-readback", false, Some(code), t5);
            status.state = ProbeLifecycleState::Unverified;
            status.arch = Some(env.arch);
            if status.service_scope == ProbeServiceScope::None {
                status.service_scope = scope;
            }
            if status.host_fingerprint.is_none() && code != ProbeErrorCode::ServerIdentityMismatch {
                status.host_fingerprint = Some(env.host_identity);
            }
            status.last_error = Some(error_info(code, "verify-readback", total_steps_ms(&steps), None, false));
            return MonitorActionResult { status, steps };
        }
    };

    let report: ProbeHealthReport = match serde_json::from_slice(&snap_out.stdout) {
        Ok(r) => r,
        Err(_) => {
            push_step(
                &mut steps,
                "verify-readback",
                false,
                Some(ProbeErrorCode::ReadbackFailed),
                t5,
            );
            status.state = ProbeLifecycleState::Unverified;
            status.arch = Some(env.arch);
            if status.service_scope == ProbeServiceScope::None {
                status.service_scope = scope;
            }
            if status.host_fingerprint.is_none() {
                status.host_fingerprint = Some(env.host_identity);
            }
            status.last_error = Some(error_info(
                ProbeErrorCode::ReadbackFailed,
                "verify-readback",
                total_steps_ms(&steps),
                None,
                false,
            ));
            return MonitorActionResult { status, steps };
        }
    };
    let readback_error = if report
        .host_identity
        .as_deref()
        .is_some_and(|id| id != env.host_identity)
    {
        Some(ProbeErrorCode::ServerIdentityMismatch)
    } else if report.version != target_version || report.arch != env.arch {
        Some(ProbeErrorCode::VersionMismatch)
    } else if report.latest_sample.is_none() {
        Some(ProbeErrorCode::SampleEmpty)
    } else if !sample_is_fresh(&report) || report.capabilities.listening_sockets != 0 {
        Some(ProbeErrorCode::HealthCheckFailed)
    } else {
        None
    };
    if let Some(code) = readback_error {
        push_step(&mut steps, "verify-readback", false, Some(code), t5);
        status.state = ProbeLifecycleState::Unverified;
        status.arch = Some(env.arch);
        if status.service_scope == ProbeServiceScope::None {
            status.service_scope = scope;
        }
        if status.host_fingerprint.is_none() && code != ProbeErrorCode::ServerIdentityMismatch {
            status.host_fingerprint = Some(env.host_identity);
        }
        status.last_error = Some(error_info(code, "verify-readback", total_steps_ms(&steps), None, false));
        return MonitorActionResult { status, steps };
    }
    push_step(&mut steps, "verify-readback", true, None, t5);

    let verified_at = crate::time::now_rfc3339();
    status.enabled = true;
    status.retention_days = report.coverage.as_ref().map_or(retention, |c| c.retention_days);
    status.budget_bytes = report
        .coverage
        .as_ref()
        .map_or(u64::from(budget) * 1024 * 1024, |c| c.budget_bytes);
    status.state = ProbeLifecycleState::Running;
    status.service_scope = scope;
    status.persistence = persistence_for(scope, &env);
    status.installed_version = Some(report.version);
    status.arch = Some(report.arch);
    status.running_user = Some(report.capabilities.running_user.clone());
    status.last_verified_at = Some(verified_at.clone());
    status.last_sample_at = report.latest_sample.as_ref().map(|s| s.collected_at.clone());
    status.last_sample = report.latest_sample;
    status.docker_events_enabled =
        report.capabilities.docker_events == crate::monitor_contract::ProbeCapabilityAvailability::Available;
    status.docker_events_source = status.docker_events_enabled.then(|| "journald".into());
    status.capabilities = Some(report.capabilities);
    status.storage_bytes = Some(report.db_bytes);
    status.source_db_id = report.source_db_id;
    status.coverage = report.coverage;
    status.history_preserved = false;
    status.host_fingerprint = Some(env.host_identity);
    status.last_error = None;
    status.updated_at = verified_at;

    MonitorActionResult { status, steps }
}

/// Verifies remote probe status and reads the latest persisted sample over SSH.
/// If desktop cannot confirm remote state, marks status `Unverified` instead of guessing.
pub fn verify_remote_probe(
    transport: &dyn ProbeSshTransport,
    target: &RemoteSshTarget,
    current: &ServerMonitorStatus,
) -> MonitorActionResult {
    let mut status = current.clone();
    let mut steps = Vec::new();
    let t0 = Instant::now();

    let env_out = match transport.run_remote_with_cancel(
        target,
        "sh -s",
        inspect_env_script().as_bytes(),
        Duration::from_secs(20),
        None,
    ) {
        Ok(out) if out.exit_code == 0 => out,
        Ok(out) => {
            let code = classify_remote_error(&out, ProbeErrorCode::SshUnavailable);
            let detail = diagnostic_for_remote_error(code, &out);
            push_step(&mut steps, "inspect-remote", false, Some(code), t0);
            status.state = ProbeLifecycleState::Unverified;
            status.last_error = Some(error_info(
                code,
                "inspect-remote",
                total_steps_ms(&steps),
                detail,
                false,
            ));
            status.updated_at = crate::time::now_rfc3339();
            return MonitorActionResult { status, steps };
        }
        Err(err) => {
            push_step(&mut steps, "inspect-remote", false, Some(err.code), t0);
            status.state = ProbeLifecycleState::Unverified;
            status.last_error = Some(error_info(
                err.code,
                "inspect-remote",
                total_steps_ms(&steps),
                err.diagnostic,
                false,
            ));
            status.updated_at = crate::time::now_rfc3339();
            return MonitorActionResult { status, steps };
        }
    };
    let env = match parse_env_inspection(&String::from_utf8_lossy(&env_out.stdout)) {
        Ok(e) => e,
        Err(code) => {
            push_step(&mut steps, "inspect-remote", false, Some(code), t0);
            status.state = ProbeLifecycleState::Unverified;
            status.last_error = Some(error_info(code, "inspect-remote", total_steps_ms(&steps), None, false));
            status.updated_at = crate::time::now_rfc3339();
            return MonitorActionResult { status, steps };
        }
    };
    if let Some(pinned) = current.host_fingerprint.as_deref()
        && pinned != env.host_identity
    {
        push_step(
            &mut steps,
            "verify-host-identity",
            false,
            Some(ProbeErrorCode::ServerIdentityMismatch),
            t0,
        );
        status.state = ProbeLifecycleState::Unverified;
        status.last_error = Some(error_info(
            ProbeErrorCode::ServerIdentityMismatch,
            "verify-host-identity",
            total_steps_ms(&steps),
            None,
            false,
        ));
        status.updated_at = crate::time::now_rfc3339();
        return MonitorActionResult { status, steps };
    }
    push_step(&mut steps, "inspect-remote", true, None, t0);

    let scope = match current.service_scope {
        ProbeServiceScope::System if env.system_managed => ProbeServiceScope::System,
        ProbeServiceScope::User if env.user_managed => ProbeServiceScope::User,
        _ if env.system_managed => ProbeServiceScope::System,
        _ if env.user_managed => ProbeServiceScope::User,
        _ => ProbeServiceScope::None,
    };

    if scope == ProbeServiceScope::None {
        let now = crate::time::now_rfc3339();
        status.enabled = false;
        status.state = ProbeLifecycleState::Disabled;
        // Remember the verified scope for a later explicit purge after removal.
        status.service_scope = match current.service_scope {
            ProbeServiceScope::System if env.system_history_exists => ProbeServiceScope::System,
            ProbeServiceScope::User if env.user_history_exists => ProbeServiceScope::User,
            _ => ProbeServiceScope::None,
        };
        status.history_preserved = status.service_scope != ProbeServiceScope::None;
        status.persistence = ProbePersistenceStatus::Unknown;
        status.installed_version = None;
        status.running_user = None;
        status.capabilities = None;
        status.docker_events_enabled = false;
        status.docker_events_source = None;
        status.last_verified_at = Some(now.clone());
        status.updated_at = now;
        status.last_error = None;
        return MonitorActionResult { status, steps };
    }

    let active = match scope {
        ProbeServiceScope::System => env.system_active,
        ProbeServiceScope::User => env.user_active,
        ProbeServiceScope::None => false,
    };

    let t1 = Instant::now();
    let read_script = build_read_snapshot_script(scope).unwrap();
    status.host_fingerprint = Some(env.host_identity.clone());
    let snapshot = run_pinned_script_with_detail(transport, target, &status, read_script, Duration::from_secs(20));
    let report = snapshot
        .as_ref()
        .ok()
        .filter(|o| o.exit_code == 0)
        .and_then(|o| serde_json::from_slice::<ProbeHealthReport>(&o.stdout).ok());
    if matches!(
        snapshot,
        Err(TransportError {
            code: ProbeErrorCode::ServerIdentityMismatch,
            ..
        })
    ) || report
        .as_ref()
        .and_then(|r| r.host_identity.as_ref())
        .is_some_and(|id| id != &env.host_identity)
    {
        let code = ProbeErrorCode::ServerIdentityMismatch;
        let detail = snapshot.as_ref().err().and_then(|e| e.diagnostic.clone());
        push_step(&mut steps, "verify-readback", false, Some(code), t1);
        status.state = ProbeLifecycleState::Unverified;
        status.last_error = Some(error_info(code, "verify-readback", total_steps_ms(&steps), detail, false));
        return MonitorActionResult { status, steps };
    }

    let now = crate::time::now_rfc3339();
    status.service_scope = scope;
    status.persistence = persistence_for(scope, &env);
    status.arch = Some(env.arch);
    if !active {
        status.docker_events_enabled = false;
        status.docker_events_source = None;
    }
    status.last_verified_at = Some(now.clone());
    status.updated_at = now;

    if let Some(rep) = report {
        push_step(&mut steps, "verify-readback", true, None, t1);
        let fresh = sample_is_fresh(&rep);
        status.installed_version = Some(rep.version);
        status.running_user = Some(rep.capabilities.running_user.clone());
        status.last_sample_at = rep.latest_sample.as_ref().map(|s| s.collected_at.clone());
        status.last_sample = rep.latest_sample.clone();
        status.docker_events_enabled =
            active && rep.capabilities.docker_events == crate::monitor_contract::ProbeCapabilityAvailability::Available;
        status.docker_events_source = status.docker_events_enabled.then(|| "journald".into());
        status.capabilities = Some(rep.capabilities);
        status.storage_bytes = Some(rep.db_bytes);
        if rep.source_db_id.is_some() {
            status.source_db_id = rep.source_db_id;
        }
        if rep.coverage.is_some() {
            status.coverage = rep.coverage;
        }
        if active && fresh {
            status.enabled = true;
            status.state = ProbeLifecycleState::Running;
            status.last_error = None;
        } else if !active {
            status.state = ProbeLifecycleState::Stopped;
            status.last_error = None;
        } else {
            status.state = ProbeLifecycleState::Unverified;
            status.last_error = Some(error_info(
                ProbeErrorCode::SampleEmpty,
                "verify-readback",
                total_steps_ms(&steps),
                None,
                false,
            ));
        }
    } else if !active {
        push_step(&mut steps, "verify-readback", true, None, t1);
        status.state = ProbeLifecycleState::Stopped;
        status.last_error = None;
    } else {
        let diag = match &snapshot {
            Err(err) => err
                .diagnostic
                .clone()
                .or_else(|| Some(DIAG_PROBE_READBACK_FAILED.to_string())),
            Ok(out) => diagnostic_for_remote_error(
                classify_remote_error(out, ProbeErrorCode::ReadbackFailed),
                out,
            )
            .or_else(|| Some(DIAG_PROBE_READBACK_FAILED.to_string())),
        };
        push_step(
            &mut steps,
            "verify-readback",
            false,
            Some(ProbeErrorCode::ReadbackFailed),
            t1,
        );
        status.state = ProbeLifecycleState::Unverified;
        status.last_error = Some(error_info(
            ProbeErrorCode::ReadbackFailed,
            "verify-readback",
            total_steps_ms(&steps),
            diag,
            false,
        ));
    }

    MonitorActionResult { status, steps }
}

pub fn stop_remote_probe(
    transport: &dyn ProbeSshTransport,
    target: &RemoteSshTarget,
    current: &ServerMonitorStatus,
) -> MonitorActionResult {
    let mut status = current.clone();
    let mut steps = Vec::new();
    let t0 = Instant::now();
    let scope = current.service_scope;
    let script = match build_stop_script(scope) {
        Ok(s) => s,
        Err(code) => {
            push_step(&mut steps, "stop-service", false, Some(code), t0);
            status.state = ProbeLifecycleState::Unverified;
            status.last_error = Some(error_info(code, "stop-service", total_steps_ms(&steps), None, false));
            return MonitorActionResult { status, steps };
        }
    };
    match run_pinned_script(transport, target, current, &script, Duration::from_secs(20)) {
        Ok(out) if out.exit_code == 0 => {
            push_step(&mut steps, "stop-service", true, None, t0);
            let now = crate::time::now_rfc3339();
            status.state = ProbeLifecycleState::Stopped;
            status.docker_events_enabled = false;
            status.docker_events_source = None;
            status.last_verified_at = Some(now.clone());
            status.updated_at = now;
            status.last_error = None;
        }
        Ok(out) => {
            let code = classify_remote_error(&out, ProbeErrorCode::Internal);
            push_step(&mut steps, "stop-service", false, Some(code), t0);
            status.state = ProbeLifecycleState::Unverified;
            status.last_error = Some(error_info(code, "stop-service", total_steps_ms(&steps), None, false));
            status.updated_at = crate::time::now_rfc3339();
        }
        Err(code) => {
            push_step(&mut steps, "stop-service", false, Some(code), t0);
            status.state = ProbeLifecycleState::Unverified;
            status.last_error = Some(error_info(code, "stop-service", total_steps_ms(&steps), None, false));
            status.updated_at = crate::time::now_rfc3339();
        }
    }
    MonitorActionResult { status, steps }
}

pub fn uninstall_remote_probe(
    transport: &dyn ProbeSshTransport,
    target: &RemoteSshTarget,
    current: &ServerMonitorStatus,
    purge_history: bool,
) -> MonitorActionResult {
    let mut status = current.clone();
    let mut steps = Vec::new();
    let t0 = Instant::now();
    let scope = current.service_scope;
    let script = match build_uninstall_script(scope, purge_history) {
        Ok(s) => s,
        Err(code) => {
            push_step(&mut steps, "uninstall-probe", false, Some(code), t0);
            status.state = ProbeLifecycleState::Unverified;
            status.last_error = Some(error_info(code, "uninstall-probe", total_steps_ms(&steps), None, false));
            return MonitorActionResult { status, steps };
        }
    };
    match run_pinned_script(transport, target, current, &script, Duration::from_secs(30)) {
        Ok(out) if out.exit_code == 0 => {
            push_step(&mut steps, "uninstall-probe", true, None, t0);
            let stdout = String::from_utf8_lossy(&out.stdout);
            let preserved = !purge_history && stdout.lines().any(|l| l.trim() == "HISTORY_PRESERVED=1");
            let now = crate::time::now_rfc3339();
            status.enabled = false;
            status.state = ProbeLifecycleState::Disabled;
            if purge_history {
                status.service_scope = ProbeServiceScope::None;
                status.storage_bytes = None;
                status.coverage = None;
                status.source_db_id = None;
                status.last_synced_at = None;
                status.host_fingerprint = None;
                status.last_sample = None;
                status.last_sample_at = None;
            }
            status.persistence = ProbePersistenceStatus::Unknown;
            status.installed_version = None;
            status.running_user = None;
            status.capabilities = None;
            status.docker_events_enabled = false;
            status.docker_events_source = None;
            status.history_preserved = preserved;
            status.last_verified_at = Some(now.clone());
            status.updated_at = now;
            status.last_error = None;
        }
        Ok(out) => {
            let code = classify_remote_error(&out, ProbeErrorCode::Internal);
            push_step(&mut steps, "uninstall-probe", false, Some(code), t0);
            status.state = ProbeLifecycleState::Unverified;
            status.last_error = Some(error_info(code, "uninstall-probe", total_steps_ms(&steps), None, false));
            status.updated_at = crate::time::now_rfc3339();
        }
        Err(code) => {
            push_step(&mut steps, "uninstall-probe", false, Some(code), t0);
            status.state = ProbeLifecycleState::Unverified;
            status.last_error = Some(error_info(code, "uninstall-probe", total_steps_ms(&steps), None, false));
            status.updated_at = crate::time::now_rfc3339();
        }
    }
    MonitorActionResult { status, steps }
}

pub fn read_on_demand_ssh_snapshot(
    transport: &dyn ProbeSshTransport,
    target: &RemoteSshTarget,
) -> Result<HostSample, ProbeErrorCode> {
    let out = transport.run_remote(target, "sh -s", SSH_SNAPSHOT_SCRIPT.as_bytes(), Duration::from_secs(20))?;
    if out.exit_code != 0 {
        return Err(ProbeErrorCode::ReadbackFailed);
    }
    parse_ssh_snapshot(&String::from_utf8_lossy(&out.stdout))
}

/// Updates remote probe retention/budget policy via `cloudlink-probe set-policy` and immediately
/// runs remote maintenance so retention changes take effect and report truthful coverage.
pub fn update_remote_monitor_policy(
    transport: &dyn ProbeSshTransport,
    target: &RemoteSshTarget,
    current: &ServerMonitorStatus,
    retention_days: u32,
    budget_mib: Option<u32>,
) -> MonitorActionResult {
    let mut status = current.clone();
    let mut steps = Vec::new();
    let t0 = Instant::now();
    let script = match build_set_policy_script(current.service_scope, retention_days, budget_mib) {
        Ok(s) => s,
        Err(code) => {
            push_step(&mut steps, "update-policy", false, Some(code), t0);
            status.last_error = Some(error_info(code, "update-policy", total_steps_ms(&steps), None, false));
            status.updated_at = crate::time::now_rfc3339();
            return MonitorActionResult { status, steps };
        }
    };
    match run_pinned_script(transport, target, current, &script, Duration::from_secs(30)) {
        Ok(out) if out.exit_code == 0 => match serde_json::from_slice::<MonitorCoverageInfo>(&out.stdout) {
            Ok(coverage) => {
                if let Some(pinned) = current.host_fingerprint.as_deref()
                    && !coverage.host_identity.is_empty()
                    && pinned != coverage.host_identity
                {
                    push_step(
                        &mut steps,
                        "verify-host-identity",
                        false,
                        Some(ProbeErrorCode::ServerIdentityMismatch),
                        t0,
                    );
                    status.state = ProbeLifecycleState::Unverified;
                    status.last_error = Some(error_info(
                        ProbeErrorCode::ServerIdentityMismatch,
                        "verify-host-identity",
                        total_steps_ms(&steps),
                        None,
                        false,
                    ));
                    status.updated_at = crate::time::now_rfc3339();
                    return MonitorActionResult { status, steps };
                }
                push_step(&mut steps, "update-policy", true, None, t0);
                let now = crate::time::now_rfc3339();
                status.retention_days = coverage.retention_days;
                status.budget_bytes = coverage.budget_bytes;
                status.storage_bytes = Some(coverage.storage_bytes);
                status.source_db_id = Some(coverage.source_db_id.clone());
                status.coverage = Some(coverage);
                status.last_error = None;
                status.updated_at = now;
            }
            Err(_) => {
                push_step(
                    &mut steps,
                    "update-policy",
                    false,
                    Some(ProbeErrorCode::ReadbackFailed),
                    t0,
                );
                status.last_error = Some(error_info(
                    ProbeErrorCode::ReadbackFailed,
                    "update-policy",
                    total_steps_ms(&steps),
                    None,
                    false,
                ));
                status.updated_at = crate::time::now_rfc3339();
            }
        },
        Ok(out) => {
            let code = classify_remote_error(&out, ProbeErrorCode::ReadbackFailed);
            push_step(&mut steps, "update-policy", false, Some(code), t0);
            status.last_error = Some(error_info(code, "update-policy", total_steps_ms(&steps), None, false));
            status.updated_at = crate::time::now_rfc3339();
        }
        Err(code) => {
            push_step(&mut steps, "update-policy", false, Some(code), t0);
            if code == ProbeErrorCode::ServerIdentityMismatch {
                status.state = ProbeLifecycleState::Unverified;
            }
            status.last_error = Some(error_info(code, "update-policy", total_steps_ms(&steps), None, false));
            status.updated_at = crate::time::now_rfc3339();
        }
    }
    MonitorActionResult { status, steps }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::monitor::cache::LocalDirArtifactSource;
    use crate::monitor::verify::sha256_hex;
    use crate::monitor::verify::test_signer::{EphemeralMinisignKey, fake_elf};
    use crate::monitor_contract::{
        PROBE_ARTIFACT_KIND, PROBE_PROTOCOL_VERSION, ProbeArtifactEntry, ProbeArtifactManifest, ProbeCapabilities,
        ProbeCapabilityAvailability,
    };

    struct MockTransport {
        env_stdout: String,
        stage_exit: i32,
        stage_stderr: String,
        activate_exit: i32,
        activate_stderr: String,
        snapshot_stdout: String,
        calls: Mutex<Vec<String>>,
    }

    impl MockTransport {
        fn healthy(arch: &str, version: &str) -> Self {
            let sample = HostSample {
                schema_version: 1,
                sample_id: "boot:1700000000000".to_string(),
                source: "probe".to_string(),
                collected_at: "2026-12-19T00:00:00Z".to_string(),
                collected_at_ms: crate::time::parse_rfc3339("2026-12-19T00:00:00Z").unwrap() * 1000,
                boot_id: "boot".to_string(),
                uptime_secs: 300,
                cpu_usage_pct: Some(5.2),
                cpu_cores: 2,
                load_1m: 0.1,
                load_5m: 0.1,
                load_15m: 0.1,
                mem_total_bytes: 2_000_000_000,
                mem_used_bytes: 500_000_000,
                mem_available_bytes: 1_500_000_000,
                swap_total_bytes: 0,
                swap_used_bytes: 0,
                disk_root_total_bytes: 20_000_000_000,
                disk_root_used_bytes: 4_000_000_000,
                disk_read_bytes_per_sec: Some(0.0),
                disk_write_bytes_per_sec: Some(0.0),
                net_rx_bytes_per_sec: Some(0.0),
                net_tx_bytes_per_sec: Some(0.0),
                clock_jumped: false,
                counter_reset: false,
                storage_bytes: 8192,
            };
            let report = ProbeHealthReport {
                ok: true,
                version: version.to_string(),
                protocol_version: PROBE_PROTOCOL_VERSION,
                platform: "linux".to_string(),
                arch: ProbeArch::from_uname_machine(arch).unwrap(),
                db_schema_version: 1,
                db_bytes: 8192,
                sample_count: 1,
                latest_sample: Some(sample),
                capabilities: ProbeCapabilities {
                    host_metrics: ProbeCapabilityAvailability::Available,
                    cgroup_v2: ProbeCapabilityAvailability::Available,
                    systemd_dbus: ProbeCapabilityAvailability::Available,
                    docker_events: ProbeCapabilityAvailability::Unavailable,
                    listening_sockets: 0,
                    running_user: "cloudlink-probe".to_string(),
                    running_uid: 999,
                    has_docker_socket_access: false,
                },
                checked_at: "2026-12-19T00:00:01Z".to_string(),
                source_db_id: None,
                host_identity: None,
                rollup_revision: None,
                coverage: None,
            };
            Self {
                env_stdout: format!(
                    "OS=Linux\nARCH={arch}\nHOST_ID=host-hash-1\nUID=1000\nCAN_SUDO=1\nSYSTEMD_SYSTEM=1\nSYSTEMD_USER=1\nUSER_LINGER=yes\nSYS_INFO=0 0 0\nUSR_INFO=0 0 0\nSYS_ACTIVE=0\nUSR_ACTIVE=0\n"
                ),
                stage_exit: 0,
                stage_stderr: String::new(),
                activate_exit: 0,
                activate_stderr: String::new(),
                snapshot_stdout: serde_json::to_string(&report).unwrap(),
                calls: Mutex::new(Vec::new()),
            }
        }
    }

    impl ProbeSshTransport for MockTransport {
        fn run_remote(
            &self,
            _target: &RemoteSshTarget,
            remote_cmd: &str,
            stdin: &[u8],
            _timeout: Duration,
        ) -> Result<RemoteExecOutput, ProbeErrorCode> {
            let stdin_str = String::from_utf8_lossy(stdin);
            self.calls.lock().unwrap().push(remote_cmd.to_string());
            if stdin_str.contains("SYS_INFO=$(check_scope") {
                return Ok(RemoteExecOutput {
                    exit_code: 0,
                    stdout: self.env_stdout.as_bytes().to_vec(),
                    stderr: Vec::new(),
                });
            }
            if remote_cmd.contains("cloudlink-probe-stage") {
                return Ok(RemoteExecOutput {
                    exit_code: self.stage_exit,
                    stdout: b"STAGED_DIR=/tmp/cloudlink-probe-stage.123456\nSTAGED_BIN=/tmp/cloudlink-probe-stage.123456/cloudlink-probe\n".to_vec(),
                    stderr: self.stage_stderr.as_bytes().to_vec(),
                });
            }
            if stdin_str.contains("CLOUDLINK_SYS_ACTIVATE") || stdin_str.contains("CLOUDLINK_UNIT_EOF") {
                return Ok(RemoteExecOutput {
                    exit_code: self.activate_exit,
                    stdout: self.snapshot_stdout.as_bytes().to_vec(),
                    stderr: self.activate_stderr.as_bytes().to_vec(),
                });
            }
            if stdin_str.contains("snapshot --db") {
                return Ok(RemoteExecOutput {
                    exit_code: 0,
                    stdout: self.snapshot_stdout.as_bytes().to_vec(),
                    stderr: Vec::new(),
                });
            }
            if stdin_str.contains("CLOUDLINK_STOPPED") {
                return Ok(RemoteExecOutput {
                    exit_code: 0,
                    stdout: b"CLOUDLINK_STOPPED=1\n".to_vec(),
                    stderr: Vec::new(),
                });
            }
            if stdin_str.contains("UNINSTALLED=1") {
                let preserved = !stdin_str.contains("PURGE=1");
                let out = format!("UNINSTALLED=1\nHISTORY_PRESERVED={}\n", if preserved { 1 } else { 0 });
                return Ok(RemoteExecOutput {
                    exit_code: 0,
                    stdout: out.into_bytes(),
                    stderr: Vec::new(),
                });
            }
            Ok(RemoteExecOutput {
                exit_code: 1,
                stdout: Vec::new(),
                stderr: b"unexpected command".to_vec(),
            })
        }
    }

    fn setup_artifact(arch: ProbeArch, version: &str) -> (tempfile::TempDir, tempfile::TempDir, ProbeArtifactCache) {
        let src_dir = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        let signer = EphemeralMinisignKey::from_seed([5u8; 32], *b"LIFEKEY1");
        let bin = fake_elf(arch, b"probe-binary");
        let manifest = ProbeArtifactManifest {
            schema_version: 1,
            product: PROBE_ARTIFACT_KIND.to_string(),
            version: version.to_string(),
            protocol_version: PROBE_PROTOCOL_VERSION,
            built_at: "2026-12-19T00:00:00Z".to_string(),
            artifacts: vec![ProbeArtifactEntry {
                platform: "linux".to_string(),
                arch,
                filename: arch.expected_filename().to_string(),
                sha256: sha256_hex(&bin),
                size: bin.len() as u64,
            }],
        };
        let manifest_bytes = serde_json::to_vec_pretty(&manifest).unwrap();
        let sig = signer.sign_prehashed_b64_wrapped(&manifest_bytes, &format!("timestamp:1\tversion:{version}"));
        fs::write(src_dir.path().join("probe-manifest.json"), &manifest_bytes).unwrap();
        fs::write(src_dir.path().join("probe-manifest.json.sig"), &sig).unwrap();
        fs::write(src_dir.path().join(arch.expected_filename()), &bin).unwrap();
        let cache =
            ProbeArtifactCache::with_pubkey(cache_dir.path().join("probe-cache"), signer.public_key_b64_wrapped());
        (src_dir, cache_dir, cache)
    }

    fn target() -> RemoteSshTarget {
        RemoteSshTarget {
            command_factory: None,
            asset_id: "srv_1".to_string(),
            alias: "hk-edge".to_string(),
            ssh_exe: PathBuf::from("ssh"),
            ssh_config: None,
            known_hosts: None,
            extra_args: Vec::new(),
        }
    }

    #[test]
    fn install_stop_uninstall_keep_history_and_purge_flow() {
        let (src_dir, _cache_dir, cache) = setup_artifact(ProbeArch::X86_64, "0.9.0");
        let source = LocalDirArtifactSource::new(src_dir.path());
        let transport = MockTransport::healthy("x86_64", "0.9.0");

        let installed = install_or_upgrade_probe(
            &transport,
            &target(),
            &cache,
            &source,
            "0.9.0",
            ProbeServicePreference::SystemPreferred,
            30,
            128,
            None,
        );
        assert_eq!(installed.status.state, ProbeLifecycleState::Running);
        assert_eq!(installed.status.service_scope, ProbeServiceScope::System);
        assert_eq!(installed.status.persistence, ProbePersistenceStatus::Guaranteed);
        assert_eq!(installed.status.installed_version.as_deref(), Some("0.9.0"));
        assert!(installed.status.last_sample.is_some());

        // Stop preserves binary & history
        let stopped = stop_remote_probe(&transport, &target(), &installed.status);
        assert_eq!(stopped.status.state, ProbeLifecycleState::Stopped);

        // Uninstall keeping history
        let uninstalled = uninstall_remote_probe(&transport, &target(), &stopped.status, false);
        assert_eq!(uninstalled.status.state, ProbeLifecycleState::Disabled);
        assert!(uninstalled.status.history_preserved);

        // Explicit purge clears history
        let purged = uninstall_remote_probe(&transport, &target(), &uninstalled.status, true);
        assert_eq!(purged.status.state, ProbeLifecycleState::Disabled);
        assert!(!purged.status.history_preserved);
    }

    #[test]
    fn rejects_unmanaged_conflict_truncated_transfer_identity_change_and_handles_rollback() {
        let (src_dir, _cache_dir, cache) = setup_artifact(ProbeArch::Arm64, "0.9.0");
        let source = LocalDirArtifactSource::new(src_dir.path());

        // 1) Unmanaged conflict
        let mut conflict_t = MockTransport::healthy("aarch64", "0.9.0");
        conflict_t.env_stdout = conflict_t.env_stdout.replace("SYS_INFO=0 0 0", "SYS_INFO=0 1 0");
        let res = install_or_upgrade_probe(
            &conflict_t,
            &target(),
            &cache,
            &source,
            "0.9.0",
            ProbeServicePreference::SystemPreferred,
            30,
            128,
            None,
        );
        assert_eq!(res.status.state, ProbeLifecycleState::Failed);
        assert_eq!(res.status.last_error.unwrap().code, ProbeErrorCode::UnmanagedConflict);

        // 2) Truncated transfer
        let mut trunc_t = MockTransport::healthy("aarch64", "0.9.0");
        trunc_t.stage_exit = 41;
        trunc_t.stage_stderr = "CLOUDLINK_ERR=TRANSFER_TRUNCATED".to_string();
        let res = install_or_upgrade_probe(
            &trunc_t,
            &target(),
            &cache,
            &source,
            "0.9.0",
            ProbeServicePreference::SystemPreferred,
            30,
            128,
            None,
        );
        assert_eq!(res.status.state, ProbeLifecycleState::Failed);
        assert_eq!(res.status.last_error.unwrap().code, ProbeErrorCode::TransferTruncated);

        // 3) Server identity mismatch on upgrade
        let mut prev = ServerMonitorStatus::disabled("srv_1", "2026-12-19T00:00:00Z".into());
        prev.installed_version = Some("0.8.9".into());
        prev.host_fingerprint = Some("different-host-hash".into());
        let ok_t = MockTransport::healthy("aarch64", "0.9.0");
        let res = install_or_upgrade_probe(
            &ok_t,
            &target(),
            &cache,
            &source,
            "0.9.0",
            ProbeServicePreference::SystemPreferred,
            30,
            128,
            Some(&prev),
        );
        assert_eq!(res.status.state, ProbeLifecycleState::Unverified);
        assert_eq!(
            res.status.last_error.unwrap().code,
            ProbeErrorCode::ServerIdentityMismatch
        );

        // 4) Upgrade health failure rolls back and keeps previous version running
        prev.host_fingerprint = Some("host-hash-1".into());
        prev.state = ProbeLifecycleState::Running;
        let mut rb_t = MockTransport::healthy("aarch64", "0.9.0");
        rb_t.activate_exit = 46;
        rb_t.activate_stderr = "CLOUDLINK_ERR=HEALTH_FAILED_ROLLED_BACK".to_string();
        let res = install_or_upgrade_probe(
            &rb_t,
            &target(),
            &cache,
            &source,
            "0.9.0",
            ProbeServicePreference::SystemPreferred,
            30,
            128,
            Some(&prev),
        );
        assert_eq!(res.status.state, ProbeLifecycleState::Running);
        assert_eq!(res.status.installed_version.as_deref(), Some("0.8.9"));
        let err = res.status.last_error.unwrap();
        assert_eq!(err.code, ProbeErrorCode::RollbackSucceeded);
        assert!(err.rolled_back);
    }

    #[test]
    fn system_ssh_command_includes_keepalive_and_ipqos() {
        let cmd = SystemSshTransport::build_ssh_command(&target(), "echo ok").unwrap();
        let args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        for required in [
            "BatchMode=yes",
            "ConnectTimeout=15",
            "ServerAliveInterval=10",
            "ServerAliveCountMax=2",
            "IPQoS=none",
            "StrictHostKeyChecking=yes",
        ] {
            assert!(
                args.iter().any(|a| a == required),
                "expected ssh option {required} in {args:?}"
            );
        }
    }

    #[test]
    fn classify_ssh_failure_maps_desensitized_diagnostics() {
        struct FailureCase {
            stderr: &'static str,
            code: Option<i32>,
            timed_out: bool,
            first_line: bool,
            expected_code: ProbeErrorCode,
            expected_diag: &'static str,
        }
        let cases = [
            FailureCase {
                stderr: "ssh: connect to host 203.0.113.10 port 22: Connection timed out",
                code: Some(255),
                timed_out: false,
                first_line: false,
                expected_code: ProbeErrorCode::SshUnavailable,
                expected_diag: DIAG_TCP_TIMEOUT,
            },
            FailureCase {
                stderr: "kex_exchange_identification: read: Connection reset by peer",
                code: Some(255),
                timed_out: false,
                first_line: false,
                expected_code: ProbeErrorCode::SshUnavailable,
                expected_diag: DIAG_SSH_HANDSHAKE_TIMEOUT,
            },
            FailureCase {
                stderr: "ssh: connect to host 203.0.113.10 port 22: Connection refused",
                code: Some(255),
                timed_out: false,
                first_line: false,
                expected_code: ProbeErrorCode::SshUnavailable,
                expected_diag: DIAG_CONNECTION_REFUSED,
            },
            FailureCase {
                stderr: "root@203.0.113.10: Permission denied (publickey,password).",
                code: Some(255),
                timed_out: false,
                first_line: false,
                expected_code: ProbeErrorCode::SshUnavailable,
                expected_diag: DIAG_AUTH_FAILED,
            },
            FailureCase {
                stderr: "WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!",
                code: Some(255),
                timed_out: false,
                first_line: false,
                expected_code: ProbeErrorCode::ServerIdentityMismatch,
                expected_diag: DIAG_HOST_KEY_CHANGED,
            },
            FailureCase {
                stderr: "sudo: a password is required",
                code: Some(1),
                timed_out: false,
                first_line: false,
                expected_code: ProbeErrorCode::PermissionDenied,
                expected_diag: DIAG_REMOTE_PERMISSION_DENIED,
            },
            FailureCase {
                stderr: "CLOUDLINK_ERR=READBACK_FAILED",
                code: Some(48),
                timed_out: false,
                first_line: false,
                expected_code: ProbeErrorCode::ReadbackFailed,
                expected_diag: DIAG_PROBE_READBACK_FAILED,
            },
            FailureCase {
                stderr: "",
                code: None,
                timed_out: true,
                first_line: false,
                expected_code: ProbeErrorCode::SshUnavailable,
                expected_diag: DIAG_SSH_HANDSHAKE_TIMEOUT,
            },
            FailureCase {
                stderr: "",
                code: None,
                timed_out: true,
                first_line: true,
                expected_code: ProbeErrorCode::SshUnavailable,
                expected_diag: DIAG_BACKFILL_TIMEOUT,
            },
        ];
        for case in cases {
            let err = classify_ssh_failure(
                case.code,
                case.stderr.as_bytes(),
                case.timed_out,
                case.first_line,
            );
            assert_eq!(err.code, case.expected_code, "stderr={}", case.stderr);
            assert_eq!(
                err.diagnostic.as_deref(),
                Some(case.expected_diag),
                "stderr={}",
                case.stderr
            );
            // Must never leak IP addresses or raw stderr text into diagnostic IDs
            assert!(!err.diagnostic.as_deref().unwrap().contains("203.0.113.10"));
        }
    }

    #[test]
    fn phased_streaming_loop_enforces_fast_handshake_timeout_and_allows_slow_backfill_and_cancel() {
        // 1. Handshake/first-line timeout triggers fast when no line arrives before first_line_timeout
        let (_tx1, rx1) = mpsc::channel::<Result<String, ()>>();
        let t0 = Instant::now();
        let outcome = drive_streaming_lines(
            &rx1,
            Duration::from_millis(45),
            Duration::from_secs(5),
            None,
            &mut None,
            &mut |_| Ok(()),
        );
        assert_eq!(
            outcome,
            StreamLoopOutcome::TimedOut {
                first_line_received: false
            }
        );
        assert!(t0.elapsed() < Duration::from_secs(1));

        // 2. Receiving the first line unlocks the longer backfill timeout (> first_line_timeout)
        let (tx2, rx2) = mpsc::channel::<Result<String, ()>>();
        let sender = std::thread::spawn(move || {
            let _ = tx2.send(Ok("CLOUDLINK_SERVICE=active".into()));
            std::thread::sleep(Duration::from_millis(80));
            let _ = tx2.send(Ok("{\"frame\":\"done\"}".into()));
        });
        let mut received = Vec::new();
        let outcome = drive_streaming_lines(
            &rx2,
            Duration::from_millis(45),
            Duration::from_millis(400),
            None,
            &mut None,
            &mut |line| {
                received.push(line.to_string());
                Ok(())
            },
        );
        sender.join().unwrap();
        assert_eq!(outcome, StreamLoopOutcome::Finished);
        assert_eq!(received.len(), 2);

        // 3. Stalling AFTER the first line triggers backfill timeout (first_line_received = true)
        let (tx3, rx3) = mpsc::channel::<Result<String, ()>>();
        tx3.send(Ok("CLOUDLINK_SERVICE=active".into())).unwrap();
        let outcome = drive_streaming_lines(
            &rx3,
            Duration::from_millis(30),
            Duration::from_millis(75),
            None,
            &mut None,
            &mut |_| Ok(()),
        );
        assert_eq!(
            outcome,
            StreamLoopOutcome::TimedOut {
                first_line_received: true
            }
        );

        // 4. Cooperative cancellation aborts promptly while waiting
        let (_tx4, rx4) = mpsc::channel::<Result<String, ()>>();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_bg = Arc::clone(&cancel);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(35));
            cancel_bg.store(true, Ordering::SeqCst);
        });
        let t_cancel = Instant::now();
        let outcome = drive_streaming_lines(
            &rx4,
            Duration::from_secs(5),
            Duration::from_secs(10),
            Some(&cancel),
            &mut None,
            &mut |_| Ok(()),
        );
        assert_eq!(outcome, StreamLoopOutcome::Cancelled);
        assert!(t_cancel.elapsed() < Duration::from_secs(1));
    }
}
