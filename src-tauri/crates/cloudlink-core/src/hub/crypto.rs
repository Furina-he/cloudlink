//! 自托管 Hub 双向认证签名（HMAC-SHA256）、重放保护、Hub 专属 ed25519 SSH 密钥生成与 AES-256-GCM 静态加密凭据库。

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::hmac;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use ssh_key::rand_core::OsRng;
use ssh_key::{Algorithm, HashAlg, LineEnding, PrivateKey};
use zeroize::Zeroizing;

use crate::error::{AppError, Result};
use crate::fsx;
use crate::model::misc::IpcErrorId;
use crate::remote::ct_eq;

pub const MAX_AUTH_SKEW_SECS: i64 = 300;
const NONCE_CACHE_LIMIT: usize = 2048;

pub const HDR_DEVICE_ID: &str = "x-cloudlink-device-id";
pub const HDR_TIMESTAMP: &str = "x-cloudlink-timestamp";
pub const HDR_NONCE: &str = "x-cloudlink-nonce";
pub const HDR_SIGNATURE: &str = "x-cloudlink-signature";
pub const HDR_HUB_PROOF: &str = "x-cloudlink-hub-proof";

/// 生成 Hub 专属 ed25519 SSH 密钥对（注释 `cloudlink-hub-<hub_id>`，便于在远端 `authorized_keys` 精确识别与撤回）
pub struct HubKeyPair {
    pub private_openssh: Zeroizing<String>,
    pub public_openssh: String,
    pub fingerprint: String,
}

pub fn generate_hub_ed25519_key(hub_id: &str) -> Result<HubKeyPair> {
    let safe_id: String = hub_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(48)
        .collect();
    let comment = if safe_id.is_empty() {
        "cloudlink-hub".to_string()
    } else {
        format!("cloudlink-hub-{safe_id}")
    };
    let mut key = PrivateKey::random(&mut OsRng, Algorithm::Ed25519)
        .map_err(|e| AppError::internal(format!("hub keygen: {e}")))?;
    key.set_comment(comment);
    let private_openssh = key
        .to_openssh(LineEnding::LF)
        .map_err(|e| AppError::internal(format!("hub keygen: {e}")))?;
    let public_openssh = key
        .public_key()
        .to_openssh()
        .map_err(|e| AppError::internal(format!("hub keygen: {e}")))?;
    let fingerprint = key.public_key().fingerprint(HashAlg::Sha256).to_string();
    Ok(HubKeyPair {
        private_openssh,
        public_openssh,
        fingerprint,
    })
}

pub fn hmac_sign_b64(secret: &str, payload: &[u8]) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let tag = hmac::sign(&key, payload);
    URL_SAFE_NO_PAD.encode(tag.as_ref())
}

pub fn hmac_verify_b64(secret: &str, payload: &[u8], provided_b64: &str) -> bool {
    if secret.is_empty() || provided_b64.is_empty() {
        return false;
    }
    let expected = hmac_sign_b64(secret, payload);
    ct_eq(&expected, provided_b64)
}

/// 桌面发起反向 `wss://` 握手签名：绑定 `device_id`、`timestamp`、`nonce` 与 `ws_key`
pub fn sign_ws_client_auth(secret: &str, device_id: &str, timestamp: i64, nonce: &str, ws_key: &str) -> String {
    let msg = format!("ws-client\n{device_id}\n{timestamp}\n{nonce}\n{ws_key}");
    hmac_sign_b64(secret, msg.as_bytes())
}

pub fn verify_ws_client_auth(
    secret: &str,
    device_id: &str,
    timestamp: i64,
    nonce: &str,
    ws_key: &str,
    provided: &str,
) -> bool {
    let msg = format!("ws-client\n{device_id}\n{timestamp}\n{nonce}\n{ws_key}");
    hmac_verify_b64(secret, msg.as_bytes(), provided)
}

/// Hub 在 101 响应中回传双向身份证明：桌面据此验证 Hub 确实持有配对密钥，防范中间人假冒 Hub
pub fn sign_ws_hub_proof(
    secret: &str,
    hub_id: &str,
    device_id: &str,
    timestamp: i64,
    nonce: &str,
    ws_accept: &str,
) -> String {
    let msg = format!("ws-hub\n{hub_id}\n{device_id}\n{timestamp}\n{nonce}\n{ws_accept}");
    hmac_sign_b64(secret, msg.as_bytes())
}

pub fn verify_ws_hub_proof(
    secret: &str,
    hub_id: &str,
    device_id: &str,
    timestamp: i64,
    nonce: &str,
    ws_accept: &str,
    provided: &str,
) -> bool {
    let msg = format!("ws-hub\n{hub_id}\n{device_id}\n{timestamp}\n{nonce}\n{ws_accept}");
    hmac_verify_b64(secret, msg.as_bytes(), provided)
}

/// 桌面与 Hub 之间受保护 HTTP 控制端点（配对、同步、凭据推送）签名
pub fn sign_hub_http(
    secret: &str,
    method: &str,
    path: &str,
    device_id: &str,
    timestamp: i64,
    nonce: &str,
    body: &[u8],
) -> String {
    let body_hash = crate::remote::hash_secret(&String::from_utf8_lossy(body));
    let msg = format!("hub-http\n{method}\n{path}\n{device_id}\n{timestamp}\n{nonce}\n{body_hash}");
    hmac_sign_b64(secret, msg.as_bytes())
}

#[allow(clippy::too_many_arguments)]
pub fn verify_hub_http(
    secret: &str,
    method: &str,
    path: &str,
    device_id: &str,
    timestamp: i64,
    nonce: &str,
    body: &[u8],
    provided: &str,
) -> bool {
    let body_hash = crate::remote::hash_secret(&String::from_utf8_lossy(body));
    let msg = format!("hub-http\n{method}\n{path}\n{device_id}\n{timestamp}\n{nonce}\n{body_hash}");
    hmac_verify_b64(secret, msg.as_bytes(), provided)
}

/// 抗重放 Nonce 窗口（防止同一握手或同步请求被截获重放）
#[derive(Default)]
pub struct ReplayGuard {
    seen: Mutex<HashMap<String, i64>>,
}

impl ReplayGuard {
    pub fn check_and_record(&self, nonce: &str, timestamp: i64, now_secs: i64) -> bool {
        if nonce.len() < 8 || nonce.len() > 128 {
            return false;
        }
        if (now_secs - timestamp).abs() > MAX_AUTH_SKEW_SECS {
            return false;
        }
        let Ok(mut guard) = self.seen.lock() else {
            return false;
        };
        if guard.len() >= NONCE_CACHE_LIMIT {
            guard.retain(|_, ts| (now_secs - *ts).abs() <= MAX_AUTH_SKEW_SECS);
        }
        if guard.contains_key(nonce) {
            return false;
        }
        guard.insert(nonce.to_string(), timestamp);
        true
    }
}

/// 自托管 Hub 的静态加密凭据库（AES-256-GCM）：
/// 存储 Hub 专属 SSH 私钥和各云平台离机 API 凭据，绝不将任何明文凭据写入 SQLite 或日志。
pub struct EncryptedFileVault {
    master_key_path: PathBuf,
    vault_path: PathBuf,
    lock: Mutex<()>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct VaultEnvelope {
    version: u32,
    nonce_b64: String,
    ciphertext_b64: String,
}

impl EncryptedFileVault {
    pub fn open(dir: &Path) -> Result<Self> {
        fs::create_dir_all(dir)?;
        let master_key_path = dir.join("hub.master.key");
        let vault_path = dir.join("hub.secrets.enc");
        let vault = Self {
            master_key_path,
            vault_path,
            lock: Mutex::new(()),
        };
        let _ = vault.load_or_create_master_key()?;
        Ok(vault)
    }

    fn load_or_create_master_key(&self) -> Result<Zeroizing<[u8; 32]>> {
        if self.master_key_path.exists() {
            let meta = fs::symlink_metadata(&self.master_key_path)?;
            if fsx::is_link(&meta) || !meta.is_file() {
                return Err(AppError::ipc(IpcErrorId::HubAuthFailed));
            }
            let raw = Zeroizing::new(fs::read_to_string(&self.master_key_path)?);
            let bytes = URL_SAFE_NO_PAD
                .decode(raw.trim())
                .map_err(|_| AppError::ipc(IpcErrorId::HubAuthFailed))?;
            if bytes.len() != 32 {
                return Err(AppError::ipc(IpcErrorId::HubAuthFailed));
            }
            let mut key = Zeroizing::new([0u8; 32]);
            key.copy_from_slice(&bytes);
            return Ok(key);
        }

        let rng = SystemRandom::new();
        let mut key = Zeroizing::new([0u8; 32]);
        rng.fill(&mut *key)
            .map_err(|_| AppError::internal("hub vault random failed"))?;
        let encoded = Zeroizing::new(URL_SAFE_NO_PAD.encode(*key));
        write_restricted_file(&self.master_key_path, encoded.as_bytes())?;
        Ok(key)
    }

    fn read_map(&self, key: &[u8; 32]) -> Result<BTreeMap<String, String>> {
        if !self.vault_path.exists() {
            return Ok(BTreeMap::new());
        }
        let meta = fs::symlink_metadata(&self.vault_path)?;
        if fsx::is_link(&meta) || !meta.is_file() {
            return Err(AppError::ipc(IpcErrorId::HubAuthFailed));
        }
        let raw = fs::read_to_string(&self.vault_path)?;
        let env: VaultEnvelope =
            serde_json::from_str(&raw).map_err(|_| AppError::ipc(IpcErrorId::HubAuthFailed))?;
        if env.version != 1 {
            return Err(AppError::ipc(IpcErrorId::HubAuthFailed));
        }
        let nonce_bytes = URL_SAFE_NO_PAD
            .decode(&env.nonce_b64)
            .map_err(|_| AppError::ipc(IpcErrorId::HubAuthFailed))?;
        let nonce = Nonce::try_assume_unique_for_key(&nonce_bytes)
            .map_err(|_| AppError::ipc(IpcErrorId::HubAuthFailed))?;
        let mut ciphertext = URL_SAFE_NO_PAD
            .decode(&env.ciphertext_b64)
            .map_err(|_| AppError::ipc(IpcErrorId::HubAuthFailed))?;
        let unbound = UnboundKey::new(&AES_256_GCM, key)
            .map_err(|_| AppError::internal("hub vault key invalid"))?;
        let opening = LessSafeKey::new(unbound);
        let plaintext = opening
            .open_in_place(nonce, Aad::from(b"cloudlink-hub-vault-v1"), &mut ciphertext)
            .map_err(|_| AppError::ipc(IpcErrorId::HubAuthFailed))?;
        let map: BTreeMap<String, String> =
            serde_json::from_slice(plaintext).map_err(|_| AppError::ipc(IpcErrorId::HubAuthFailed))?;
        Ok(map)
    }

    fn write_map(&self, key: &[u8; 32], map: &BTreeMap<String, String>) -> Result<()> {
        let mut buf = serde_json::to_vec(map)?;
        let rng = SystemRandom::new();
        let mut nonce_raw = [0u8; 12];
        rng.fill(&mut nonce_raw)
            .map_err(|_| AppError::internal("hub vault nonce failed"))?;
        let nonce = Nonce::assume_unique_for_key(nonce_raw);
        let unbound = UnboundKey::new(&AES_256_GCM, key)
            .map_err(|_| AppError::internal("hub vault key invalid"))?;
        let sealing = LessSafeKey::new(unbound);
        sealing
            .seal_in_place_append_tag(nonce, Aad::from(b"cloudlink-hub-vault-v1"), &mut buf)
            .map_err(|_| AppError::internal("hub vault seal failed"))?;
        let env = VaultEnvelope {
            version: 1,
            nonce_b64: URL_SAFE_NO_PAD.encode(nonce_raw),
            ciphertext_b64: URL_SAFE_NO_PAD.encode(&buf),
        };
        let payload = serde_json::to_vec(&env)?;
        let tmp = self.vault_path.with_extension("enc.tmp");
        write_restricted_file(&tmp, &payload)?;
        fs::rename(&tmp, &self.vault_path)?;
        Ok(())
    }

    pub fn set(&self, name: &str, value: &str) -> Result<()> {
        let _guard = self.lock.lock().map_err(|_| AppError::internal("vault lock poisoned"))?;
        let key = self.load_or_create_master_key()?;
        let mut map = self.read_map(&key)?;
        map.insert(name.to_string(), value.to_string());
        self.write_map(&key, &map)
    }

    pub fn get(&self, name: &str) -> Result<Option<Zeroizing<String>>> {
        let _guard = self.lock.lock().map_err(|_| AppError::internal("vault lock poisoned"))?;
        let key = self.load_or_create_master_key()?;
        let map = self.read_map(&key)?;
        Ok(map.get(name).cloned().map(Zeroizing::new))
    }

    pub fn delete(&self, name: &str) -> Result<bool> {
        let _guard = self.lock.lock().map_err(|_| AppError::internal("vault lock poisoned"))?;
        let key = self.load_or_create_master_key()?;
        let mut map = self.read_map(&key)?;
        let removed = map.remove(name).is_some();
        if removed {
            self.write_map(&key, &map)?;
        }
        Ok(removed)
    }
}

fn write_restricted_file(path: &Path, content: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut opts = OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(path)?;
    #[cfg(windows)]
    let _ = fsx::restrict_file_to_current_user(path);
    file.write_all(content)?;
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutual_auth_signatures_and_replay_guard() {
        let secret = "hub-secret-test-value-32-bytes-minimum";
        let sig = sign_ws_client_auth(secret, "dev_1", 1_700_000_000, "nonce_abc12345", "wskey");
        assert!(verify_ws_client_auth(
            secret,
            "dev_1",
            1_700_000_000,
            "nonce_abc12345",
            "wskey",
            &sig
        ));
        assert!(!verify_ws_client_auth(
            "wrong-secret",
            "dev_1",
            1_700_000_000,
            "nonce_abc12345",
            "wskey",
            &sig
        ));

        let proof = sign_ws_hub_proof(secret, "hub_1", "dev_1", 1_700_000_000, "nonce_abc12345", "accept1");
        assert!(verify_ws_hub_proof(
            secret,
            "hub_1",
            "dev_1",
            1_700_000_000,
            "nonce_abc12345",
            "accept1",
            &proof
        ));
        assert!(!verify_ws_hub_proof(
            secret,
            "hub_2",
            "dev_1",
            1_700_000_000,
            "nonce_abc12345",
            "accept1",
            &proof
        ));

        let guard = ReplayGuard::default();
        assert!(guard.check_and_record("nonce_abc12345", 1_700_000_000, 1_700_000_010));
        // 重复使用同一 nonce 必须拒绝
        assert!(!guard.check_and_record("nonce_abc12345", 1_700_000_000, 1_700_000_010));
        // 超过 300s 偏差必须拒绝
        assert!(!guard.check_and_record("nonce_fresh999", 1_700_000_000, 1_700_000_500));
    }

    #[test]
    fn encrypted_vault_hides_plaintext_on_disk_and_roundtrips() {
        let dir = tempfile::tempdir().unwrap();
        let vault = EncryptedFileVault::open(dir.path()).unwrap();
        let secret = "cf_token_super_secret_987654321";
        vault.set("cloud:ast_cf", secret).unwrap();

        let disk = fs::read(dir.path().join("hub.secrets.enc")).unwrap();
        assert!(
            !disk.windows(secret.len()).any(|w| w == secret.as_bytes()),
            "vault file must not contain plaintext secret"
        );
        assert_eq!(
            vault.get("cloud:ast_cf").unwrap().as_deref().map(String::as_str),
            Some(secret)
        );
        assert!(vault.delete("cloud:ast_cf").unwrap());
        assert!(vault.get("cloud:ast_cf").unwrap().is_none());
    }

    #[test]
    fn hub_ed25519_key_comment_and_fingerprint() {
        let kp = generate_hub_ed25519_key("hub_01TEST").unwrap();
        assert!(kp.public_openssh.starts_with("ssh-ed25519 "));
        assert!(kp.public_openssh.ends_with(" cloudlink-hub-hub_01TEST"));
        assert!(kp.fingerprint.starts_with("SHA256:"));
        assert!(kp.private_openssh.starts_with("-----BEGIN OPENSSH PRIVATE KEY-----"));
    }
}
