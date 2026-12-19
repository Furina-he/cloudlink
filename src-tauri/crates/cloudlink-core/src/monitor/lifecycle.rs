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
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::cache::{ProbeArtifactCache, ProbeArtifactSource};
use super::ssh_snapshot::{SSH_SNAPSHOT_SCRIPT, parse_ssh_snapshot};
use crate::model::monitor::{MonitorActionResult, MonitorStepRecord, ServerMonitorStatus};
use crate::monitor_contract::{
    HostSample, MonitorCoverageInfo, PROBE_DEFAULT_FLUSH_SECS, PROBE_DEFAULT_INTERVAL_SECS, ProbeArch,
    ProbeErrorCode, ProbeErrorInfo, ProbeHealthReport, ProbeLifecycleState, ProbePersistenceStatus,
    ProbeServicePreference, ProbeServiceScope, clamp_budget_mib, clamp_retention_days,
    is_valid_probe_version, is_valid_sha256_hex,
};

#[derive(Debug, Clone)]
pub struct RemoteSshTarget {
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
}

/// Real system OpenSSH transport (`--` separates target alias, `StrictHostKeyChecking=yes`, no shell escaping of binary stdin).
pub struct SystemSshTransport;

impl SystemSshTransport {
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
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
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
        let mut cmd = Self::build_ssh_command(target, remote_cmd)?;
        let mut child = cmd.spawn().map_err(|_| ProbeErrorCode::SshUnavailable)?;
        let stdin_payload = stdin.to_vec();
        let writer = child.stdin.take().map(|mut pipe| {
            std::thread::spawn(move || {
                let _ = pipe.write_all(&stdin_payload);
                let _ = pipe.flush();
            })
        });

        let started = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) => {
                    if started.elapsed() >= timeout {
                        let _ = child.kill();
                        let _ = child.wait();
                        if let Some(handle) = writer {
                            let _ = handle.join();
                        }
                        return Err(ProbeErrorCode::SshUnavailable);
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(_) => return Err(ProbeErrorCode::SshUnavailable),
            }
        }
        if let Some(handle) = writer {
            let _ = handle.join();
        }
        let output = child
            .wait_with_output()
            .map_err(|_| ProbeErrorCode::SshUnavailable)?;
        let stderr_lower = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
        if output.status.code() == Some(255) {
            if stderr_lower.contains("remote host identification has changed")
                || stderr_lower.contains("host key verification failed")
            {
                return Err(ProbeErrorCode::ServerIdentityMismatch);
            }
            return Err(ProbeErrorCode::SshUnavailable);
        }
        Ok(RemoteExecOutput {
            exit_code: output.status.code().unwrap_or(-1),
            stdout: output.stdout,
            stderr: output.stderr,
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
        let mut cmd = Self::build_ssh_command(target, remote_cmd)?;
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

        let deadline = Instant::now() + timeout;
        let mut callback_err: Option<ProbeErrorCode> = None;
        loop {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(h) = writer {
                    let _ = h.join();
                }
                let _ = reader.join();
                if let Some(h) = stderr_reader {
                    let _ = h.join();
                }
                return Err(ProbeErrorCode::SshUnavailable);
            };
            match rx.recv_timeout(remaining) {
                Ok(Ok(line)) => {
                    if !line.trim().is_empty()
                        && let Err(code) = on_line(&line)
                    {
                        callback_err = Some(code);
                        let _ = child.kill();
                        break;
                    }
                }
                Ok(Err(())) => {
                    callback_err = Some(ProbeErrorCode::TransferTruncated);
                    let _ = child.kill();
                    break;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(h) = writer {
                        let _ = h.join();
                    }
                    let _ = reader.join();
                    if let Some(h) = stderr_reader {
                        let _ = h.join();
                    }
                    return Err(ProbeErrorCode::SshUnavailable);
                }
            }
        }

        let status = child.wait().map_err(|_| ProbeErrorCode::SshUnavailable)?;
        if let Some(h) = writer {
            let _ = h.join();
        }
        let _ = reader.join();
        let stderr_bytes = stderr_reader
            .and_then(|h| h.join().ok())
            .unwrap_or_default();

        if let Some(code) = callback_err {
            return Err(code);
        }

        let stderr_lower = String::from_utf8_lossy(&stderr_bytes).to_ascii_lowercase();
        if status.code() == Some(255) {
            if stderr_lower.contains("remote host identification has changed")
                || stderr_lower.contains("host key verification failed")
            {
                return Err(ProbeErrorCode::ServerIdentityMismatch);
            }
            return Err(ProbeErrorCode::SshUnavailable);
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
STAGE=$(mktemp -d "${{TMPDIR:-/tmp}}/cloudlink-probe-stage.XXXXXX")
cleanup() {{ rm -rf -- "$STAGE"; }}
BIN="$STAGE/cloudlink-probe"
cat > "$BIN"
ACTUAL_SIZE=$(wc -c < "$BIN" | tr -d " \t\n")
ACTUAL_SHA=$(sha256sum "$BIN" | cut -d " " -f 1)
if [ "$ACTUAL_SIZE" != "{expected_size}" ] || [ "$ACTUAL_SHA" != "{expected_sha256}" ]; then
  cleanup
  echo "CLOUDLINK_ERR=TRANSFER_TRUNCATED" >&2
  exit 41
fi
chmod 0755 "$BIN"
if ! "$BIN" version --json >/dev/null 2>&1; then
  cleanup
  echo "CLOUDLINK_ERR=ARCH_MISMATCH" >&2
  exit 43
fi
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
        || staged_dir.contains(['\'', '\n', '\r', '\0'])
        || staged_bin.contains(['\'', '\n', '\r', '\0'])
        || !staged_bin.starts_with(staged_dir)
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
    let data_marker_json = r#"{"managedBy":"cloudlink","kind":"cloudlink-probe-data"}"#;

    let script = match scope {
        ProbeServiceScope::System => format!(
            r#"set -eu
STAGE_DIR='{staged_dir}'
STAGE_BIN='{staged_bin}'
trap 'rm -rf -- "$STAGE_DIR"' EXIT
RUN_PRIV() {{ if [ "$(id -u)" = "0" ]; then "$@"; else sudo -n "$@"; fi; }}
RUN_PRIV sh -s <<'CLOUDLINK_SYS_ACTIVATE'
set -eu
umask 022
STAGE_BIN='{staged_bin}'
BASE=/opt/cloudlink-probe
BIN_DIR="$BASE/bin"
BIN="$BIN_DIR/cloudlink-probe"
PREV_BIN="$BIN_DIR/cloudlink-probe.prev"
MARKER="$BASE/.cloudlink.json"
PREV_MARKER="$BASE/.cloudlink.json.prev"
DATA_DIR=/var/lib/cloudlink-probe
DB_PATH="$DATA_DIR/probe.db"
UNIT=/etc/systemd/system/cloudlink-probe.service
PREV_UNIT="$BASE/cloudlink-probe.service.prev"

# Refuse symlinks or unmanaged collisions
for p in "$BASE" "$BIN_DIR" "$BIN" "$MARKER" "$UNIT"; do
  if [ -L "$p" ]; then
    echo "CLOUDLINK_ERR=UNMANAGED_CONFLICT" >&2
    exit 42
  fi
done
if [ -e "$BIN" ]; then
  if [ ! -f "$MARKER" ] || ! grep -Fq '"managedBy":"cloudlink"' "$MARKER" || ! grep -Fq '"kind":"cloudlink-probe"' "$MARKER"; then
    echo "CLOUDLINK_ERR=UNMANAGED_CONFLICT" >&2
    exit 42
  fi
fi
if [ -e "$UNIT" ] && ! grep -Fq '# Managed-By: cloudlink-probe' "$UNIT"; then
  echo "CLOUDLINK_ERR=UNMANAGED_CONFLICT" >&2
  exit 42
fi

# Dedicated least-privilege system account (never docker or sudo groups)
if ! id -u cloudlink-probe >/dev/null 2>&1; then
  NOLOGIN=/usr/sbin/nologin
  [ -x "$NOLOGIN" ] || NOLOGIN=/sbin/nologin
  [ -x "$NOLOGIN" ] || NOLOGIN=/bin/false
  if command -v useradd >/dev/null 2>&1; then
    useradd --system --no-create-home --shell "$NOLOGIN" cloudlink-probe
  elif command -v adduser >/dev/null 2>&1; then
    adduser --system --no-create-home --group --shell "$NOLOGIN" cloudlink-probe
  else
    echo "CLOUDLINK_ERR=PERMISSION_DENIED" >&2
    exit 44
  fi
fi

install -d -m 0755 "$BASE" "$BIN_DIR"
install -d -m 0750 -o cloudlink-probe -g cloudlink-probe "$DATA_DIR"
if [ ! -f "$DATA_DIR/.cloudlink.json" ]; then
  printf '%s\n' '{data_marker_json}' > "$DATA_DIR/.cloudlink.json"
  chown cloudlink-probe:cloudlink-probe "$DATA_DIR/.cloudlink.json"
  chmod 0644 "$DATA_DIR/.cloudlink.json"
fi

HAS_PREV=0
if [ -f "$BIN" ]; then
  HAS_PREV=1
  cp -p "$BIN" "$PREV_BIN.tmp"
  mv -f "$PREV_BIN.tmp" "$PREV_BIN"
  if [ -f "$MARKER" ]; then cp -p "$MARKER" "$PREV_MARKER"; fi
  if [ -f "$UNIT" ]; then cp -p "$UNIT" "$PREV_UNIT"; fi
fi

# Verify staged binary hash again before atomic swap
ACTUAL_SHA=$(sha256sum "$STAGE_BIN" | cut -d ' ' -f 1)
if [ "$ACTUAL_SHA" != "{sha256}" ]; then
  echo "CLOUDLINK_ERR=TRANSFER_TRUNCATED" >&2
  exit 41
fi

install -m 0755 "$STAGE_BIN" "$BIN.new"
mv -f "$BIN.new" "$BIN"
printf '%s\n' '{marker_json}' > "$MARKER.new"
chmod 0644 "$MARKER.new"
mv -f "$MARKER.new" "$MARKER"

cat > "$UNIT.new" <<'CLOUDLINK_UNIT_EOF'
# Managed-By: cloudlink-probe
[Unit]
Description=CloudLink Low-Privilege Telemetry Probe
After=network.target
StartLimitIntervalSec=60
StartLimitBurst=10

[Service]
Type=simple
User=cloudlink-probe
Group=cloudlink-probe
ExecStart=/opt/cloudlink-probe/bin/cloudlink-probe run --db /var/lib/cloudlink-probe/probe.db --interval-secs {interval} --flush-secs {flush} --retention-days {retention} --budget-mib {budget}
Restart=on-failure
RestartSec=3
NoNewPrivileges=yes
PrivateTmp=yes
ProtectSystem=strict
ProtectHome=yes
ProtectKernelTunables=yes
ProtectControlGroups=yes
CapabilityBoundingSet=
ReadWritePaths=/var/lib/cloudlink-probe

[Install]
WantedBy=multi-user.target
CLOUDLINK_UNIT_EOF
chmod 0644 "$UNIT.new"
mv -f "$UNIT.new" "$UNIT"

systemctl daemon-reload
systemctl reset-failed cloudlink-probe.service >/dev/null 2>&1 || true
systemctl enable cloudlink-probe.service >/dev/null 2>&1
systemctl restart cloudlink-probe.service

HEALTH_JSON=""
HEALTHY=0
for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15; do
  if systemctl is-active --quiet cloudlink-probe.service; then
    if OUT=$(su -s /bin/sh cloudlink-probe -c "'$BIN' health --db '$DB_PATH' --max-age-secs 90 --json" 2>/dev/null); then
      HEALTH_JSON="$OUT"
      HEALTHY=1
      break
    fi
  fi
  sleep 1
done

if [ "$HEALTHY" = "1" ]; then
  printf '%s\n' "$HEALTH_JSON"
  exit 0
fi

# Health gate failed -> rollback if previous managed version exists, else clean up unverified install.
if [ "$HAS_PREV" = "1" ] && [ -f "$PREV_BIN" ]; then
  mv -f "$PREV_BIN" "$BIN"
  if [ -f "$PREV_MARKER" ]; then mv -f "$PREV_MARKER" "$MARKER"; fi
  if [ -f "$PREV_UNIT" ]; then mv -f "$PREV_UNIT" "$UNIT"; fi
  systemctl daemon-reload
  systemctl reset-failed cloudlink-probe.service >/dev/null 2>&1 || true
  systemctl restart cloudlink-probe.service || true
  RB_OK=0
  for _ in 1 2 3 4 5 6 7 8 9 10; do
    if systemctl is-active --quiet cloudlink-probe.service; then
      if su -s /bin/sh cloudlink-probe -c "'$BIN' snapshot --db '$DB_PATH' --json" >/dev/null 2>&1; then
        RB_OK=1
        break
      fi
    fi
    sleep 1
  done
  if [ "$RB_OK" = "1" ]; then
    echo "CLOUDLINK_ERR=HEALTH_FAILED_ROLLED_BACK" >&2
    exit 46
  else
    echo "CLOUDLINK_ERR=ROLLBACK_FAILED" >&2
    exit 47
  fi
else
  systemctl disable --now cloudlink-probe.service >/dev/null 2>&1 || true
  rm -f -- "$UNIT" "$BIN" "$MARKER"
  systemctl daemon-reload >/dev/null 2>&1 || true
  echo "CLOUDLINK_ERR=HEALTH_FAILED" >&2
  exit 45
fi
CLOUDLINK_SYS_ACTIVATE
"#,
            interval = PROBE_DEFAULT_INTERVAL_SECS,
            flush = PROBE_DEFAULT_FLUSH_SECS,
        ),
        ProbeServiceScope::User => format!(
            r#"set -eu
umask 077
STAGE_DIR='{staged_dir}'
STAGE_BIN='{staged_bin}'
trap 'rm -rf -- "$STAGE_DIR"' EXIT
UID_VAL=$(id -u)
if [ -d "/run/user/$UID_VAL" ]; then
  export XDG_RUNTIME_DIR="/run/user/$UID_VAL"
else
  export XDG_RUNTIME_DIR="${{XDG_RUNTIME_DIR:-/run/user/$UID_VAL}}"
fi
if [ -S "$XDG_RUNTIME_DIR/bus" ]; then
  export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"
fi
BASE="${{HOME}}/.local/share/cloudlink-probe"
BIN_DIR="$BASE/bin"
BIN="$BIN_DIR/cloudlink-probe"
PREV_BIN="$BIN_DIR/cloudlink-probe.prev"
MARKER="$BASE/.cloudlink.json"
PREV_MARKER="$BASE/.cloudlink.json.prev"
DATA_DIR="$BASE/data"
DB_PATH="$DATA_DIR/probe.db"
UNIT_DIR="${{HOME}}/.config/systemd/user"
UNIT="$UNIT_DIR/cloudlink-probe.service"
PREV_UNIT="$BASE/cloudlink-probe.service.prev"

for p in "$BASE" "$BIN_DIR" "$BIN" "$MARKER" "$UNIT"; do
  if [ -L "$p" ]; then
    echo "CLOUDLINK_ERR=UNMANAGED_CONFLICT" >&2
    exit 42
  fi
done
if [ -e "$BIN" ]; then
  if [ ! -f "$MARKER" ] || ! grep -Fq '"managedBy":"cloudlink"' "$MARKER" || ! grep -Fq '"kind":"cloudlink-probe"' "$MARKER"; then
    echo "CLOUDLINK_ERR=UNMANAGED_CONFLICT" >&2
    exit 42
  fi
fi
if [ -e "$UNIT" ] && ! grep -Fq '# Managed-By: cloudlink-probe' "$UNIT"; then
  echo "CLOUDLINK_ERR=UNMANAGED_CONFLICT" >&2
  exit 42
fi

mkdir -p "$BASE" "$BIN_DIR" "$DATA_DIR" "$UNIT_DIR"
chmod 0700 "$DATA_DIR"
if [ ! -f "$DATA_DIR/.cloudlink.json" ]; then
  printf '%s\n' '{data_marker_json}' > "$DATA_DIR/.cloudlink.json"
  chmod 0600 "$DATA_DIR/.cloudlink.json"
fi

HAS_PREV=0
if [ -f "$BIN" ]; then
  HAS_PREV=1
  cp -p "$BIN" "$PREV_BIN.tmp"
  mv -f "$PREV_BIN.tmp" "$PREV_BIN"
  if [ -f "$MARKER" ]; then cp -p "$MARKER" "$PREV_MARKER"; fi
  if [ -f "$UNIT" ]; then cp -p "$UNIT" "$PREV_UNIT"; fi
fi

ACTUAL_SHA=$(sha256sum "$STAGE_BIN" | cut -d ' ' -f 1)
if [ "$ACTUAL_SHA" != "{sha256}" ]; then
  echo "CLOUDLINK_ERR=TRANSFER_TRUNCATED" >&2
  exit 41
fi

install -m 0755 "$STAGE_BIN" "$BIN.new"
mv -f "$BIN.new" "$BIN"
printf '%s\n' '{marker_json}' > "$MARKER.new"
chmod 0600 "$MARKER.new"
mv -f "$MARKER.new" "$MARKER"

cat > "$UNIT.new" <<CLOUDLINK_UNIT_EOF
# Managed-By: cloudlink-probe
[Unit]
Description=CloudLink Low-Privilege Telemetry Probe (User Service)
After=default.target
StartLimitIntervalSec=60
StartLimitBurst=10

[Service]
Type=simple
ExecStart="$BIN" run --db "$DB_PATH" --interval-secs {interval} --flush-secs {flush} --retention-days {retention} --budget-mib {budget}
Restart=on-failure
RestartSec=3
NoNewPrivileges=yes

[Install]
WantedBy=default.target
CLOUDLINK_UNIT_EOF
chmod 0644 "$UNIT.new"
mv -f "$UNIT.new" "$UNIT"

systemctl --user daemon-reload
systemctl --user reset-failed cloudlink-probe.service >/dev/null 2>&1 || true
systemctl --user enable cloudlink-probe.service >/dev/null 2>&1
systemctl --user restart cloudlink-probe.service

HEALTH_JSON=""
HEALTHY=0
for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15; do
  if systemctl --user is-active --quiet cloudlink-probe.service; then
    if OUT=$("$BIN" health --db "$DB_PATH" --max-age-secs 90 --json 2>/dev/null); then
      HEALTH_JSON="$OUT"
      HEALTHY=1
      break
    fi
  fi
  sleep 1
done

if [ "$HEALTHY" = "1" ]; then
  printf '%s\n' "$HEALTH_JSON"
  exit 0
fi

if [ "$HAS_PREV" = "1" ] && [ -f "$PREV_BIN" ]; then
  mv -f "$PREV_BIN" "$BIN"
  if [ -f "$PREV_MARKER" ]; then mv -f "$PREV_MARKER" "$MARKER"; fi
  if [ -f "$PREV_UNIT" ]; then mv -f "$PREV_UNIT" "$UNIT"; fi
  systemctl --user daemon-reload
  systemctl --user reset-failed cloudlink-probe.service >/dev/null 2>&1 || true
  systemctl --user restart cloudlink-probe.service || true
  RB_OK=0
  for _ in 1 2 3 4 5 6 7 8 9 10; do
    if systemctl --user is-active --quiet cloudlink-probe.service; then
      if "$BIN" snapshot --db "$DB_PATH" --json >/dev/null 2>&1; then
        RB_OK=1
        break
      fi
    fi
    sleep 1
  done
  if [ "$RB_OK" = "1" ]; then
    echo "CLOUDLINK_ERR=HEALTH_FAILED_ROLLED_BACK" >&2
    exit 46
  else
    echo "CLOUDLINK_ERR=ROLLBACK_FAILED" >&2
    exit 47
  fi
else
  systemctl --user disable --now cloudlink-probe.service >/dev/null 2>&1 || true
  rm -f -- "$UNIT" "$BIN" "$MARKER"
  systemctl --user daemon-reload >/dev/null 2>&1 || true
  echo "CLOUDLINK_ERR=HEALTH_FAILED" >&2
  exit 45
fi
"#,
            interval = PROBE_DEFAULT_INTERVAL_SECS,
            flush = PROBE_DEFAULT_FLUSH_SECS,
        ),
        ProbeServiceScope::None => return Err(ProbeErrorCode::Internal),
    };
    Ok(script)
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
    match scope {
        ProbeServiceScope::System => Ok(format!(
            r#"set -eu
BIN=/opt/cloudlink-probe/bin/cloudlink-probe
DB=/var/lib/cloudlink-probe/probe.db
if [ ! -x "$BIN" ]; then
  echo "CLOUDLINK_ERR=READBACK_FAILED" >&2
  exit 48
fi
if [ "$(id -u)" = "0" ]; then
  exec su -s /bin/sh cloudlink-probe -c "'$BIN' set-policy --db '$DB' --retention-days {retention}{budget_arg} --json"
elif command -v sudo >/dev/null 2>&1 && sudo -n -u cloudlink-probe true >/dev/null 2>&1; then
  exec sudo -n -u cloudlink-probe "$BIN" set-policy --db "$DB" --retention-days {retention}{budget_arg} --json
else
  exec "$BIN" set-policy --db "$DB" --retention-days {retention}{budget_arg} --json
fi
"#
        )),
        ProbeServiceScope::User => Ok(format!(
            r#"set -eu
BIN="${{HOME}}/.local/share/cloudlink-probe/bin/cloudlink-probe"
DB="${{HOME}}/.local/share/cloudlink-probe/data/probe.db"
if [ ! -x "$BIN" ]; then
  echo "CLOUDLINK_ERR=READBACK_FAILED" >&2
  exit 48
fi
exec "$BIN" set-policy --db "$DB" --retention-days {retention}{budget_arg} --json
"#
        )),
        ProbeServiceScope::None => Err(ProbeErrorCode::ReadbackFailed),
    }
}

pub fn build_stop_script(scope: ProbeServiceScope) -> Result<&'static str, ProbeErrorCode> {
    match scope {
        ProbeServiceScope::System => Ok(r#"set -eu
RUN_PRIV() { if [ "$(id -u)" = "0" ]; then "$@"; else sudo -n "$@"; fi; }
RUN_PRIV sh -s <<'CLOUDLINK_SYS_STOP'
set -eu
MARKER=/opt/cloudlink-probe/.cloudlink.json
UNIT=/etc/systemd/system/cloudlink-probe.service
if [ -L "$MARKER" ] || [ ! -f "$MARKER" ] || ! grep -Fq '"managedBy":"cloudlink"' "$MARKER" || ! grep -Fq '"kind":"cloudlink-probe"' "$MARKER"; then
  echo "CLOUDLINK_ERR=UNMANAGED_CONFLICT" >&2
  exit 42
fi
if [ -f "$UNIT" ] && ! grep -Fq '# Managed-By: cloudlink-probe' "$UNIT"; then
  echo "CLOUDLINK_ERR=UNMANAGED_CONFLICT" >&2
  exit 42
fi
systemctl disable --now cloudlink-probe.service >/dev/null 2>&1 || true
if systemctl is-active --quiet cloudlink-probe.service 2>/dev/null; then
  echo "CLOUDLINK_ERR=INTERNAL" >&2
  exit 1
fi
echo "CLOUDLINK_STOPPED=1"
CLOUDLINK_SYS_STOP
"#),
        ProbeServiceScope::User => Ok(r#"set -eu
UID_VAL=$(id -u)
if [ -d "/run/user/$UID_VAL" ]; then
  export XDG_RUNTIME_DIR="/run/user/$UID_VAL"
else
  export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$UID_VAL}"
fi
if [ -S "$XDG_RUNTIME_DIR/bus" ]; then
  export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"
fi
MARKER="${HOME}/.local/share/cloudlink-probe/.cloudlink.json"
UNIT="${HOME}/.config/systemd/user/cloudlink-probe.service"
if [ -L "$MARKER" ] || [ ! -f "$MARKER" ] || ! grep -Fq '"managedBy":"cloudlink"' "$MARKER" || ! grep -Fq '"kind":"cloudlink-probe"' "$MARKER"; then
  echo "CLOUDLINK_ERR=UNMANAGED_CONFLICT" >&2
  exit 42
fi
if [ -f "$UNIT" ] && ! grep -Fq '# Managed-By: cloudlink-probe' "$UNIT"; then
  echo "CLOUDLINK_ERR=UNMANAGED_CONFLICT" >&2
  exit 42
fi
systemctl --user disable --now cloudlink-probe.service >/dev/null 2>&1 || true
if systemctl --user is-active --quiet cloudlink-probe.service 2>/dev/null; then
  echo "CLOUDLINK_ERR=INTERNAL" >&2
  exit 1
fi
echo "CLOUDLINK_STOPPED=1"
"#),
        ProbeServiceScope::None => Err(ProbeErrorCode::Internal),
    }
}

pub fn build_uninstall_script(scope: ProbeServiceScope, purge_history: bool) -> Result<String, ProbeErrorCode> {
    let purge_flag = if purge_history { "1" } else { "0" };
    match scope {
        ProbeServiceScope::System => Ok(format!(
            r#"set -eu
RUN_PRIV() {{ if [ "$(id -u)" = "0" ]; then "$@"; else sudo -n "$@"; fi; }}
RUN_PRIV sh -s <<'CLOUDLINK_SYS_UNINSTALL'
set -eu
BASE=/opt/cloudlink-probe
MARKER="$BASE/.cloudlink.json"
UNIT=/etc/systemd/system/cloudlink-probe.service
DATA_DIR=/var/lib/cloudlink-probe
DATA_MARKER="$DATA_DIR/.cloudlink.json"
PURGE={purge_flag}

if [ -L "$BASE" ] || [ -L "$MARKER" ] || [ -L "$UNIT" ]; then
  echo "CLOUDLINK_ERR=UNMANAGED_CONFLICT" >&2
  exit 42
fi
if [ -e "$BASE/bin/cloudlink-probe" ]; then
  if [ ! -f "$MARKER" ] || ! grep -Fq '"managedBy":"cloudlink"' "$MARKER" || ! grep -Fq '"kind":"cloudlink-probe"' "$MARKER"; then
    echo "CLOUDLINK_ERR=UNMANAGED_CONFLICT" >&2
    exit 42
  fi
fi
if [ -e "$UNIT" ] && ! grep -Fq '# Managed-By: cloudlink-probe' "$UNIT"; then
  echo "CLOUDLINK_ERR=UNMANAGED_CONFLICT" >&2
  exit 42
fi

systemctl disable --now cloudlink-probe.service >/dev/null 2>&1 || true
rm -f -- "$UNIT"
systemctl daemon-reload >/dev/null 2>&1 || true
if [ -f "$MARKER" ]; then
  rm -rf -- "$BASE"
fi

HISTORY_PRESERVED=0
if [ "$PURGE" = "1" ]; then
  if [ -L "$DATA_DIR" ] || [ -L "$DATA_MARKER" ]; then
    echo "CLOUDLINK_ERR=UNMANAGED_CONFLICT" >&2
    exit 42
  fi
  if [ -f "$DATA_MARKER" ] && grep -Fq '"managedBy":"cloudlink"' "$DATA_MARKER" && grep -Fq '"kind":"cloudlink-probe-data"' "$DATA_MARKER"; then
    rm -rf -- "$DATA_DIR"
  fi
else
  if [ -f "$DATA_DIR/probe.db" ] && [ ! -L "$DATA_DIR/probe.db" ]; then
    HISTORY_PRESERVED=1
  fi
fi
printf 'UNINSTALLED=1\nHISTORY_PRESERVED=%s\n' "$HISTORY_PRESERVED"
CLOUDLINK_SYS_UNINSTALL
"#
        )),
        ProbeServiceScope::User => Ok(format!(
            r#"set -eu
UID_VAL=$(id -u)
if [ -d "/run/user/$UID_VAL" ]; then
  export XDG_RUNTIME_DIR="/run/user/$UID_VAL"
else
  export XDG_RUNTIME_DIR="${{XDG_RUNTIME_DIR:-/run/user/$UID_VAL}}"
fi
if [ -S "$XDG_RUNTIME_DIR/bus" ]; then
  export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"
fi
BASE="${{HOME}}/.local/share/cloudlink-probe"
MARKER="$BASE/.cloudlink.json"
UNIT="${{HOME}}/.config/systemd/user/cloudlink-probe.service"
DATA_DIR="$BASE/data"
DATA_MARKER="$DATA_DIR/.cloudlink.json"
PURGE={purge_flag}

if [ -L "$BASE" ] || [ -L "$MARKER" ] || [ -L "$UNIT" ]; then
  echo "CLOUDLINK_ERR=UNMANAGED_CONFLICT" >&2
  exit 42
fi
if [ -e "$BASE/bin/cloudlink-probe" ]; then
  if [ ! -f "$MARKER" ] || ! grep -Fq '"managedBy":"cloudlink"' "$MARKER" || ! grep -Fq '"kind":"cloudlink-probe"' "$MARKER"; then
    echo "CLOUDLINK_ERR=UNMANAGED_CONFLICT" >&2
    exit 42
  fi
fi
if [ -e "$UNIT" ] && ! grep -Fq '# Managed-By: cloudlink-probe' "$UNIT"; then
  echo "CLOUDLINK_ERR=UNMANAGED_CONFLICT" >&2
  exit 42
fi

systemctl --user disable --now cloudlink-probe.service >/dev/null 2>&1 || true
rm -f -- "$UNIT"
systemctl --user daemon-reload >/dev/null 2>&1 || true
if [ -f "$MARKER" ]; then
  rm -rf -- "$BASE/bin" "$MARKER" "$BASE/.cloudlink.json.prev" "$BASE/cloudlink-probe.service.prev"
fi

HISTORY_PRESERVED=0
if [ "$PURGE" = "1" ]; then
  if [ -L "$DATA_DIR" ] || [ -L "$DATA_MARKER" ]; then
    echo "CLOUDLINK_ERR=UNMANAGED_CONFLICT" >&2
    exit 42
  fi
  if [ -f "$DATA_MARKER" ] && grep -Fq '"managedBy":"cloudlink"' "$DATA_MARKER" && grep -Fq '"kind":"cloudlink-probe-data"' "$DATA_MARKER"; then
    rm -rf -- "$DATA_DIR"
  fi
  rmdir "$BASE" 2>/dev/null || true
else
  if [ -f "$DATA_DIR/probe.db" ] && [ ! -L "$DATA_DIR/probe.db" ]; then
    HISTORY_PRESERVED=1
  fi
fi
printf 'UNINSTALLED=1\nHISTORY_PRESERVED=%s\n' "$HISTORY_PRESERVED"
"#
        )),
        ProbeServiceScope::None => Err(ProbeErrorCode::Internal),
    }
}

fn classify_remote_error(output: &RemoteExecOutput, fallback: ProbeErrorCode) -> ProbeErrorCode {
    let stderr = String::from_utf8_lossy(&output.stderr);
    if stderr.contains("CLOUDLINK_ERR=TRANSFER_TRUNCATED") || output.exit_code == 41 {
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

fn error_info(code: ProbeErrorCode, detail: Option<String>, rolled_back: bool) -> ProbeErrorInfo {
    ProbeErrorInfo {
        code,
        detail,
        at: crate::time::now_rfc3339(),
        rolled_back,
    }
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
    let now = crate::time::now_rfc3339();
    let retention = clamp_retention_days(retention_days);
    let budget = clamp_budget_mib(budget_mib);
    let mut status = previous
        .cloned()
        .unwrap_or_else(|| ServerMonitorStatus::disabled(&target.asset_id, now.clone()));
    status.retention_days = retention;
    status.budget_bytes = u64::from(budget) * 1024 * 1024;
    status.target_version = Some(target_version.to_string());
    status.updated_at = now;

    let mut steps = Vec::new();

    // Step 1: Inspect remote host & identity
    let t0 = Instant::now();
    let env_out = match transport.run_remote(target, "sh -s", inspect_env_script().as_bytes(), Duration::from_secs(20)) {
        Ok(out) if out.exit_code == 0 => out,
        Ok(out) => {
            let code = classify_remote_error(&out, ProbeErrorCode::SshUnavailable);
            push_step(&mut steps, "inspect-remote", false, Some(code), t0);
            status.state = if previous.is_some_and(|p| p.installed_version.is_some()) {
                ProbeLifecycleState::Unverified
            } else {
                ProbeLifecycleState::Failed
            };
            status.last_error = Some(error_info(code, None, false));
            return MonitorActionResult { status, steps };
        }
        Err(code) => {
            push_step(&mut steps, "inspect-remote", false, Some(code), t0);
            status.state = if previous.is_some_and(|p| p.installed_version.is_some()) {
                ProbeLifecycleState::Unverified
            } else {
                ProbeLifecycleState::Failed
            };
            status.last_error = Some(error_info(code, None, false));
            return MonitorActionResult { status, steps };
        }
    };
    let env = match parse_env_inspection(&String::from_utf8_lossy(&env_out.stdout)) {
        Ok(e) => e,
        Err(code) => {
            push_step(&mut steps, "inspect-remote", false, Some(code), t0);
            status.state = ProbeLifecycleState::Failed;
            status.last_error = Some(error_info(code, None, false));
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
        status.last_error = Some(error_info(ProbeErrorCode::ServerIdentityMismatch, None, false));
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
            status.last_error = Some(error_info(code, None, false));
            return MonitorActionResult { status, steps };
        }
    };
    push_step(&mut steps, "select-scope", true, None, t1);

    // Step 3: Resolve and cryptographically verify artifact (minisign + SHA-256 + ELF arch)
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
            status.last_error = Some(error_info(code, None, false));
            return MonitorActionResult { status, steps };
        }
    };
    push_step(&mut steps, "verify-artifact", true, None, t2);

    // Step 4: Transfer binary via SSH stdin & verify remote byte length + SHA-256
    let t3 = Instant::now();
    let stage_cmd = match build_stage_transfer_command(artifact.entry.size, &artifact.entry.sha256) {
        Ok(c) => c,
        Err(code) => {
            push_step(&mut steps, "transfer-binary", false, Some(code), t3);
            status.state = ProbeLifecycleState::Failed;
            status.last_error = Some(error_info(code, None, false));
            return MonitorActionResult { status, steps };
        }
    };
    let stage_out = match transport.run_remote(target, &stage_cmd, &artifact.binary_bytes, Duration::from_secs(90)) {
        Ok(out) if out.exit_code == 0 => out,
        Ok(out) => {
            let code = classify_remote_error(&out, ProbeErrorCode::TransferTruncated);
            push_step(&mut steps, "transfer-binary", false, Some(code), t3);
            status.state = if previous.is_some_and(|p| p.state == ProbeLifecycleState::Running) {
                ProbeLifecycleState::Running
            } else {
                ProbeLifecycleState::Failed
            };
            status.last_error = Some(error_info(code, None, false));
            return MonitorActionResult { status, steps };
        }
        Err(code) => {
            push_step(&mut steps, "transfer-binary", false, Some(code), t3);
            status.state = if previous.is_some_and(|p| p.installed_version.is_some()) {
                ProbeLifecycleState::Unverified
            } else {
                ProbeLifecycleState::Failed
            };
            status.last_error = Some(error_info(code, None, false));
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
        status.last_error = Some(error_info(ProbeErrorCode::TransferTruncated, None, false));
        return MonitorActionResult { status, steps };
    };
    push_step(&mut steps, "transfer-binary", true, None, t3);

    // Step 5: Atomic swap, systemd activation, and health gate (with automatic rollback)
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
    ) {
        Ok(s) => s,
        Err(code) => {
            push_step(&mut steps, "activate-service", false, Some(code), t4);
            status.state = ProbeLifecycleState::Failed;
            status.last_error = Some(error_info(code, None, false));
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
            status.last_error = Some(error_info(code, None, false));
            return MonitorActionResult { status, steps };
        }
    };
    if activate_out.exit_code != 0 {
        let code = classify_remote_error(&activate_out, ProbeErrorCode::HealthCheckFailed);
        let rolled_back = code == ProbeErrorCode::RollbackSucceeded;
        push_step(&mut steps, "activate-service", false, Some(code), t4);
        status.state = if rolled_back {
            // Re-verify old service is running & readable after rollback
            ProbeLifecycleState::Running
        } else if code == ProbeErrorCode::RollbackFailed {
            ProbeLifecycleState::Unverified
        } else {
            ProbeLifecycleState::Failed
        };
        status.last_error = Some(error_info(code, None, rolled_back));
        status.updated_at = crate::time::now_rfc3339();
        return MonitorActionResult { status, steps };
    }
    push_step(&mut steps, "activate-service", true, None, t4);

    // Step 6: Independent SSH readback of persisted sample (`snapshot --json`)
    let t5 = Instant::now();
    let read_script = match build_read_snapshot_script(scope) {
        Ok(s) => s,
        Err(code) => {
            push_step(&mut steps, "verify-readback", false, Some(code), t5);
            status.state = ProbeLifecycleState::Unverified;
            status.last_error = Some(error_info(code, None, false));
            return MonitorActionResult { status, steps };
        }
    };
    let snap_out = match transport.run_remote(target, "sh -s", read_script.as_bytes(), Duration::from_secs(20)) {
        Ok(out) if out.exit_code == 0 => out,
        Ok(out) => {
            let code = classify_remote_error(&out, ProbeErrorCode::ReadbackFailed);
            push_step(&mut steps, "verify-readback", false, Some(code), t5);
            status.state = ProbeLifecycleState::Unverified;
            status.last_error = Some(error_info(code, None, false));
            return MonitorActionResult { status, steps };
        }
        Err(code) => {
            push_step(&mut steps, "verify-readback", false, Some(code), t5);
            status.state = ProbeLifecycleState::Unverified;
            status.last_error = Some(error_info(code, None, false));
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
            status.last_error = Some(error_info(ProbeErrorCode::ReadbackFailed, None, false));
            return MonitorActionResult { status, steps };
        }
    };
    if report.latest_sample.is_none() || report.capabilities.listening_sockets != 0 {
        let code = if report.latest_sample.is_none() {
            ProbeErrorCode::SampleEmpty
        } else {
            ProbeErrorCode::HealthCheckFailed
        };
        push_step(&mut steps, "verify-readback", false, Some(code), t5);
        status.state = ProbeLifecycleState::Unverified;
        status.last_error = Some(error_info(code, None, false));
        return MonitorActionResult { status, steps };
    }
    push_step(&mut steps, "verify-readback", true, None, t5);

    let verified_at = crate::time::now_rfc3339();
    status.enabled = true;
    status.state = ProbeLifecycleState::Running;
    status.service_scope = scope;
    status.persistence = persistence_for(scope, &env);
    status.installed_version = Some(report.version);
    status.arch = Some(report.arch);
    status.running_user = Some(report.capabilities.running_user.clone());
    status.last_verified_at = Some(verified_at.clone());
    status.last_sample_at = report.latest_sample.as_ref().map(|s| s.collected_at.clone());
    status.last_sample = report.latest_sample;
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

    let env_out = match transport.run_remote(target, "sh -s", inspect_env_script().as_bytes(), Duration::from_secs(20)) {
        Ok(out) if out.exit_code == 0 => out,
        Ok(out) => {
            let code = classify_remote_error(&out, ProbeErrorCode::SshUnavailable);
            push_step(&mut steps, "inspect-remote", false, Some(code), t0);
            status.state = ProbeLifecycleState::Unverified;
            status.last_error = Some(error_info(code, None, false));
            status.updated_at = crate::time::now_rfc3339();
            return MonitorActionResult { status, steps };
        }
        Err(code) => {
            push_step(&mut steps, "inspect-remote", false, Some(code), t0);
            status.state = ProbeLifecycleState::Unverified;
            status.last_error = Some(error_info(code, None, false));
            status.updated_at = crate::time::now_rfc3339();
            return MonitorActionResult { status, steps };
        }
    };
    let env = match parse_env_inspection(&String::from_utf8_lossy(&env_out.stdout)) {
        Ok(e) => e,
        Err(code) => {
            push_step(&mut steps, "inspect-remote", false, Some(code), t0);
            status.state = ProbeLifecycleState::Unverified;
            status.last_error = Some(error_info(code, None, false));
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
        status.last_error = Some(error_info(ProbeErrorCode::ServerIdentityMismatch, None, false));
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
        status.service_scope = ProbeServiceScope::None;
        status.persistence = ProbePersistenceStatus::Unknown;
        status.history_preserved = env.system_history_exists || env.user_history_exists;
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
    let snap_out = transport.run_remote(target, "sh -s", read_script.as_bytes(), Duration::from_secs(20));
    let report = snap_out
        .ok()
        .filter(|o| o.exit_code == 0)
        .and_then(|o| serde_json::from_slice::<ProbeHealthReport>(&o.stdout).ok());

    let now = crate::time::now_rfc3339();
    status.service_scope = scope;
    status.persistence = persistence_for(scope, &env);
    status.arch = Some(env.arch);
    status.host_fingerprint = Some(env.host_identity);
    status.last_verified_at = Some(now.clone());
    status.updated_at = now;

    if let Some(rep) = report {
        push_step(&mut steps, "verify-readback", true, None, t1);
        status.installed_version = Some(rep.version);
        status.running_user = Some(rep.capabilities.running_user.clone());
        status.last_sample_at = rep.latest_sample.as_ref().map(|s| s.collected_at.clone());
        status.last_sample = rep.latest_sample.clone();
        status.capabilities = Some(rep.capabilities);
        status.storage_bytes = Some(rep.db_bytes);
        if rep.source_db_id.is_some() {
            status.source_db_id = rep.source_db_id;
        }
        if rep.coverage.is_some() {
            status.coverage = rep.coverage;
        }
        if active && rep.latest_sample.is_some() {
            status.enabled = true;
            status.state = ProbeLifecycleState::Running;
            status.last_error = None;
        } else if !active {
            status.state = ProbeLifecycleState::Stopped;
            status.last_error = None;
        } else {
            status.state = ProbeLifecycleState::Unverified;
            status.last_error = Some(error_info(ProbeErrorCode::SampleEmpty, None, false));
        }
    } else if !active {
        push_step(&mut steps, "verify-readback", true, None, t1);
        status.state = ProbeLifecycleState::Stopped;
        status.last_error = None;
    } else {
        push_step(
            &mut steps,
            "verify-readback",
            false,
            Some(ProbeErrorCode::ReadbackFailed),
            t1,
        );
        status.state = ProbeLifecycleState::Unverified;
        status.last_error = Some(error_info(ProbeErrorCode::ReadbackFailed, None, false));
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
    let scope = match current.service_scope {
        ProbeServiceScope::None => ProbeServiceScope::System,
        other => other,
    };
    let script = match build_stop_script(scope) {
        Ok(s) => s,
        Err(code) => {
            push_step(&mut steps, "stop-service", false, Some(code), t0);
            status.state = ProbeLifecycleState::Unverified;
            status.last_error = Some(error_info(code, None, false));
            return MonitorActionResult { status, steps };
        }
    };
    match transport.run_remote(target, "sh -s", script.as_bytes(), Duration::from_secs(20)) {
        Ok(out) if out.exit_code == 0 => {
            push_step(&mut steps, "stop-service", true, None, t0);
            let now = crate::time::now_rfc3339();
            status.state = ProbeLifecycleState::Stopped;
            status.last_verified_at = Some(now.clone());
            status.updated_at = now;
            status.last_error = None;
        }
        Ok(out) => {
            let code = classify_remote_error(&out, ProbeErrorCode::Internal);
            push_step(&mut steps, "stop-service", false, Some(code), t0);
            status.state = ProbeLifecycleState::Unverified;
            status.last_error = Some(error_info(code, None, false));
            status.updated_at = crate::time::now_rfc3339();
        }
        Err(code) => {
            push_step(&mut steps, "stop-service", false, Some(code), t0);
            status.state = ProbeLifecycleState::Unverified;
            status.last_error = Some(error_info(code, None, false));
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
    let scope = match current.service_scope {
        ProbeServiceScope::None => ProbeServiceScope::System,
        other => other,
    };
    let script = match build_uninstall_script(scope, purge_history) {
        Ok(s) => s,
        Err(code) => {
            push_step(&mut steps, "uninstall-probe", false, Some(code), t0);
            status.state = ProbeLifecycleState::Unverified;
            status.last_error = Some(error_info(code, None, false));
            return MonitorActionResult { status, steps };
        }
    };
    match transport.run_remote(target, "sh -s", script.as_bytes(), Duration::from_secs(30)) {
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
                status.last_sample = None;
                status.last_sample_at = None;
            }
            status.persistence = ProbePersistenceStatus::Unknown;
            status.installed_version = None;
            status.running_user = None;
            status.capabilities = None;
            status.history_preserved = preserved;
            status.last_verified_at = Some(now.clone());
            status.updated_at = now;
            status.last_error = None;
        }
        Ok(out) => {
            let code = classify_remote_error(&out, ProbeErrorCode::Internal);
            push_step(&mut steps, "uninstall-probe", false, Some(code), t0);
            status.state = ProbeLifecycleState::Unverified;
            status.last_error = Some(error_info(code, None, false));
            status.updated_at = crate::time::now_rfc3339();
        }
        Err(code) => {
            push_step(&mut steps, "uninstall-probe", false, Some(code), t0);
            status.state = ProbeLifecycleState::Unverified;
            status.last_error = Some(error_info(code, None, false));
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
            status.last_error = Some(error_info(code, None, false));
            status.updated_at = crate::time::now_rfc3339();
            return MonitorActionResult { status, steps };
        }
    };
    match transport.run_remote(target, "sh -s", script.as_bytes(), Duration::from_secs(30)) {
        Ok(out) if out.exit_code == 0 => {
            match serde_json::from_slice::<MonitorCoverageInfo>(&out.stdout) {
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
                        status.last_error =
                            Some(error_info(ProbeErrorCode::ServerIdentityMismatch, None, false));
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
                    status.last_error = Some(error_info(ProbeErrorCode::ReadbackFailed, None, false));
                    status.updated_at = crate::time::now_rfc3339();
                }
            }
        }
        Ok(out) => {
            let code = classify_remote_error(&out, ProbeErrorCode::ReadbackFailed);
            push_step(&mut steps, "update-policy", false, Some(code), t0);
            status.last_error = Some(error_info(code, None, false));
            status.updated_at = crate::time::now_rfc3339();
        }
        Err(code) => {
            push_step(&mut steps, "update-policy", false, Some(code), t0);
            status.last_error = Some(error_info(code, None, false));
            status.updated_at = crate::time::now_rfc3339();
        }
    }
    MonitorActionResult { status, steps }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Mutex;

    use super::*;
    use crate::monitor::cache::LocalDirArtifactSource;
    use crate::monitor::verify::sha256_hex;
    use crate::monitor::verify::test_signer::{EphemeralMinisignKey, fake_elf};
    use crate::monitor_contract::{
        PROBE_ARTIFACT_KIND, PROBE_PROTOCOL_VERSION, ProbeArtifactEntry, ProbeArtifactManifest,
        ProbeCapabilities, ProbeCapabilityAvailability,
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
                collected_at_ms: 1_700_000_000_000,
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
                    stdout: b"STAGED_DIR=/tmp/stage1\nSTAGED_BIN=/tmp/stage1/cloudlink-probe\n".to_vec(),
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
        let cache = ProbeArtifactCache::with_pubkey(
            cache_dir.path().join("probe-cache"),
            signer.public_key_b64_wrapped(),
        );
        (src_dir, cache_dir, cache)
    }

    fn target() -> RemoteSshTarget {
        RemoteSshTarget {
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
}
