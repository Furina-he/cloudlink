//! P13a 离机 SSH 访问：Hub 专属 ed25519 公钥的逐台安装、核验、精确撤回与离机命令执行（PRD §8.8.5）。
//! - 仅在用户为某台已验证 SSH 服务器显式开启离机访问时安装 Hub 专属公钥；
//! - 关闭时从 `~/.ssh/authorized_keys` 精确移除该公钥并核实已删除，不影响用户其他公钥；
//! - Hub 离机执行 SSH 时使用独立临时 0600 私钥文件与 `--` 选项隔离，不读取桌面用户私钥或密码。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Instant;

use crate::error::{AppError, Result};
use crate::model::asset::ServerAsset;
use crate::model::misc::IpcErrorId;
use crate::remote::InfraExecOutput;

/// 校验 OpenSSH 公钥行仅含安全的单行 `ssh-ed25519 <base64> [comment]`，杜绝 shell 注入
pub fn validate_ed25519_public_key(public_key: &str) -> Result<(String, String)> {
    let line = public_key.trim();
    if line.is_empty() || line.contains(['\n', '\r', '\0', '\'', '"', '`', '$', ';']) {
        return Err(AppError::ipc(IpcErrorId::HubAuthFailed));
    }
    let mut parts = line.split_whitespace();
    let algo = parts.next().unwrap_or("");
    let blob = parts.next().unwrap_or("");
    if algo != "ssh-ed25519"
        || blob.len() < 32
        || !blob
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
    {
        return Err(AppError::ipc(IpcErrorId::HubAuthFailed));
    }
    Ok((line.to_string(), blob.to_string()))
}

/// 生成幂等安装并核验 Hub 专属公钥的 POSIX shell 脚本（单行追加，绝不改动已有公钥）
pub fn build_install_hub_key_script(public_key: &str) -> Result<String> {
    let (line, blob) = validate_ed25519_public_key(public_key)?;
    Ok(format!(
        r#"set -eu
mkdir -p ~/.ssh
chmod 700 ~/.ssh
touch ~/.ssh/authorized_keys
chmod 600 ~/.ssh/authorized_keys
if ! grep -Fq -- '{blob}' ~/.ssh/authorized_keys; then
  printf '%s\n' '{line}' >> ~/.ssh/authorized_keys
fi
grep -Fq -- '{blob}' ~/.ssh/authorized_keys
echo "CLOUDLINK_HUB_KEY_INSTALLED=ok"
"#
    ))
}

/// 生成精确撤回并核验已移除 Hub 专属公钥的 POSIX shell 脚本（原子替换，保留其他所有公钥）
pub fn build_revoke_hub_key_script(public_key: &str) -> Result<String> {
    let (_line, blob) = validate_ed25519_public_key(public_key)?;
    Ok(format!(
        r#"set -eu
if [ -f ~/.ssh/authorized_keys ]; then
  TMP_FILE=$(mktemp ~/.ssh/authorized_keys.cloudlink.XXXXXX)
  chmod 600 "$TMP_FILE"
  grep -Fv -- '{blob}' ~/.ssh/authorized_keys > "$TMP_FILE" || true
  mv "$TMP_FILE" ~/.ssh/authorized_keys
  chmod 600 ~/.ssh/authorized_keys
  if grep -Fq -- '{blob}' ~/.ssh/authorized_keys; then
    echo "CLOUDLINK_HUB_KEY_REVOKE_FAILED" >&2
    exit 1
  fi
fi
echo "CLOUDLINK_HUB_KEY_REVOKED=ok"
"#
    ))
}

/// 桌面端用于在已验证 SSH 服务器上安装/撤回 Hub 专属公钥的抽象接口（单测与隔离模式注入假实现）
pub trait HubSshKeyProvisioner: Send + Sync {
    fn install_key(&self, server: &ServerAsset, public_key: &str) -> Result<()>;
    fn revoke_key(&self, server: &ServerAsset, public_key: &str) -> Result<()>;
}

/// 隔离/测试用公钥管理器：在内存中精确跟踪每台服务器的 `authorized_keys` 集合
#[derive(Default)]
pub struct FakeHubSshKeyProvisioner {
    installed: std::sync::Mutex<std::collections::HashMap<String, Vec<String>>>,
}

impl FakeHubSshKeyProvisioner {
    pub fn has_key(&self, asset_id: &str, public_key: &str) -> bool {
        let Ok(guard) = self.installed.lock() else {
            return false;
        };
        guard
            .get(asset_id)
            .is_some_and(|keys| keys.iter().any(|k| k == public_key.trim()))
    }
}

impl HubSshKeyProvisioner for FakeHubSshKeyProvisioner {
    fn install_key(&self, server: &ServerAsset, public_key: &str) -> Result<()> {
        let (line, _) = validate_ed25519_public_key(public_key)?;
        let mut guard = self
            .installed
            .lock()
            .map_err(|_| AppError::internal("fake provisioner lock poisoned"))?;
        let list = guard.entry(server.id.clone()).or_default();
        if !list.iter().any(|k| k == &line) {
            list.push(line);
        }
        Ok(())
    }

    fn revoke_key(&self, server: &ServerAsset, public_key: &str) -> Result<()> {
        let (_, blob) = validate_ed25519_public_key(public_key)?;
        let mut guard = self
            .installed
            .lock()
            .map_err(|_| AppError::internal("fake provisioner lock poisoned"))?;
        if let Some(list) = guard.get_mut(&server.id) {
            list.retain(|k| !k.contains(&blob));
        }
        Ok(())
    }
}

/// 真实桌面系统公钥管理器：通过系统 OpenSSH 复用已验证的服务器别名执行安装与撤回脚本
pub struct SystemHubSshKeyProvisioner {
    pub ssh_exe: String,
}

impl SystemHubSshKeyProvisioner {
    fn run_script(&self, server: &ServerAsset, script: &str) -> Result<String> {
        let alias = server.connection.ssh_alias.trim();
        if alias.is_empty() || alias.starts_with('-') {
            return Err(AppError::ipc(IpcErrorId::ConnectionFailed));
        }
        let mut cmd = Command::new(&self.ssh_exe);
        cmd.args([
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=10",
            "-o",
            "StrictHostKeyChecking=yes",
            "-T",
            "--",
            alias,
            "sh -s",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let mut child = cmd.spawn().map_err(|_| AppError::ipc(IpcErrorId::ConnectionFailed))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(script.as_bytes())
                .map_err(|_| AppError::ipc(IpcErrorId::ConnectionFailed))?;
        }
        let out = child
            .wait_with_output()
            .map_err(|_| AppError::ipc(IpcErrorId::ConnectionFailed))?;
        if !out.status.success() {
            return Err(AppError::ipc(IpcErrorId::ConnectionFailed));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

impl HubSshKeyProvisioner for SystemHubSshKeyProvisioner {
    fn install_key(&self, server: &ServerAsset, public_key: &str) -> Result<()> {
        let script = build_install_hub_key_script(public_key)?;
        let out = self.run_script(server, &script)?;
        if out.contains("CLOUDLINK_HUB_KEY_INSTALLED=ok") {
            Ok(())
        } else {
            Err(AppError::ipc(IpcErrorId::ConnectionFailed))
        }
    }

    fn revoke_key(&self, server: &ServerAsset, public_key: &str) -> Result<()> {
        let script = build_revoke_hub_key_script(public_key)?;
        let out = self.run_script(server, &script)?;
        if out.contains("CLOUDLINK_HUB_KEY_REVOKED=ok") {
            Ok(())
        } else {
            Err(AppError::ipc(IpcErrorId::ConnectionFailed))
        }
    }
}

/// Hub 侧离机 SSH 执行器：从加密凭据库取出 Hub 专属私钥，通过临时 `0600` 文件执行单条远端命令后立即销毁
pub fn execute_hub_offline_ssh(
    server: &ServerAsset,
    hub_private_key_pem: &str,
    remote_cmd: &str,
    known_hosts_path: Option<&std::path::Path>,
    timeout_sec: u32,
) -> std::result::Result<InfraExecOutput, String> {
    let host = server
        .connection
        .host
        .as_deref()
        .or_else(|| server.connection.resolved.as_ref().map(|r| r.hostname.as_str()))
        .ok_or_else(|| "offline-ssh-host-missing".to_string())?;
    let user = server
        .connection
        .user
        .as_deref()
        .or_else(|| server.connection.resolved.as_ref().map(|r| r.user.as_str()))
        .unwrap_or("root");
    let port = server
        .connection
        .port
        .or_else(|| server.connection.resolved.as_ref().map(|r| r.port))
        .unwrap_or(22);

    if host.starts_with('-') || user.starts_with('-') || host.contains(char::is_whitespace) {
        return Err("offline-ssh-target-invalid".into());
    }

    let tmp_dir = tempfile::tempdir().map_err(|e| format!("tmp-dir-failed: {e}"))?;
    let key_path = tmp_dir.path().join("hub_id_ed25519");
    {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts
            .open(&key_path)
            .map_err(|e| format!("key-write-failed: {e}"))?;
        f.write_all(hub_private_key_pem.as_bytes())
            .map_err(|e| format!("key-write-failed: {e}"))?;
        f.sync_all().map_err(|e| format!("key-sync-failed: {e}"))?;
    }

    let started = Instant::now();
    let mut cmd = Command::new("ssh");
    cmd.args([
        "-o",
        "BatchMode=yes",
        "-o",
        "IdentitiesOnly=yes",
        "-o",
        &format!("ConnectTimeout={}", timeout_sec.clamp(5, 30)),
        "-o",
        "StrictHostKeyChecking=yes",
        "-T",
        "-p",
        &port.to_string(),
        "-i",
    ])
    .arg(&key_path);
    if let Some(kh) = known_hosts_path {
        cmd.args(["-o", &format!("UserKnownHostsFile={}", kh.display())]);
    }
    cmd.arg("--")
        .arg(format!("{user}@{host}"))
        .arg(remote_cmd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }

    let out = cmd.output().map_err(|e| format!("ssh-spawn-failed: {e}"));
    let _ = fs::remove_file(&key_path);
    let output = out?;
    let duration_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
    Ok(InfraExecOutput {
        exit_code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        duration_ms,
        timed_out: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::crypto::generate_hub_ed25519_key;
    use crate::testkit::hk_edge;

    #[test]
    fn install_and_revoke_scripts_validate_key_and_reject_injection() {
        let kp = generate_hub_ed25519_key("hub_test").unwrap();
        let inst = build_install_hub_key_script(&kp.public_openssh).unwrap();
        assert!(inst.contains("CLOUDLINK_HUB_KEY_INSTALLED=ok"));
        let rev = build_revoke_hub_key_script(&kp.public_openssh).unwrap();
        assert!(rev.contains("CLOUDLINK_HUB_KEY_REVOKED=ok"));

        assert!(build_install_hub_key_script("ssh-ed25519 AAAA; rm -rf /").is_err());
        assert!(build_install_hub_key_script("ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABAQ test").is_err());
    }

    #[test]
    fn fake_provisioner_tracks_install_and_revoke_per_server() {
        let kp = generate_hub_ed25519_key("hub_test").unwrap();
        let srv = hk_edge();
        let prov = FakeHubSshKeyProvisioner::default();
        assert!(!prov.has_key(&srv.id, &kp.public_openssh));
        prov.install_key(&srv, &kp.public_openssh).unwrap();
        assert!(prov.has_key(&srv.id, &kp.public_openssh));
        prov.revoke_key(&srv, &kp.public_openssh).unwrap();
        assert!(!prov.has_key(&srv.id, &kp.public_openssh));
    }
}
