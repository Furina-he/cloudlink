//! P13a–b 自托管 Hub 桌面管理面、离机 SSH 公钥编排、云平台离机官方 REST 适配器凭据保护与冲突/撤销同步。
//! - 配对密钥（`hub:pairing-secret`）与云平台离机凭据（`hub:cloud:<asset_id>`）全部写入系统凭据库（测试/隔离模式写入内存凭据库），
//!   绝不以明文落盘到 SQLite，也不在持数据库/编辑锁期间访问凭据库（CC-SWITCH §3.1）。

use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::json;

use super::Backend;
use super::remote::local_device_identity;
use crate::db::hub::HubPendingRevocation;
use crate::error::{AppError, Result};
use crate::hub::client::{
    DesktopHubConnectionConfig, DesktopHubLinkHandle, pair_with_hub_http, push_cloud_credential_http,
    push_revocation_http, spawn_desktop_hub_link, sync_with_hub_http,
};
use crate::hub::cloud_api::{CloudOfflineSecretMaterial, verify_cloud_adapter};
use crate::hub::crypto::generate_hub_ed25519_key;
use crate::hub::deploy::build_deploy_plan;
use crate::hub::protocol::{HubCredentialPushRequest, HubRevocationPayload};
use crate::hub::ssh_offline::{FakeHubSshKeyProvisioner, HubSshKeyProvisioner, SystemHubSshKeyProvisioner};
use crate::hub::sync::{
    apply_hub_delta_on_desktop, build_desktop_sync_bundle, compute_offline_previews, resolve_hub_conflict,
};
use crate::model::asset::CliProvider;
use crate::model::hub::*;
use crate::model::misc::{ActivityKind, ActivityMessageId, DEFAULT_WINDOWS_SSH, IpcErrorId};
use crate::model::remote::RemoteClient;
use crate::params;
use crate::remote::tools::McpToolContext;
use crate::secret::SecretString;

const HUB_PAIRING_SECRET_KEY: &str = "hub:pairing-secret";
const HUB_CLOUD_SECRET_PREFIX: &str = "hub:cloud:";

fn cloud_secret_key(asset_id: &str) -> String {
    format!("{HUB_CLOUD_SECRET_PREFIX}{asset_id}")
}

fn validate_hub_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed.len() > 2048 || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(AppError::ipc(IpcErrorId::HubPairFailed));
    }
    if let Some(rest) = trimmed.strip_prefix("https://") {
        let host = rest.split('/').next().unwrap_or("");
        if host.is_empty() || host.contains('@') {
            return Err(AppError::ipc(IpcErrorId::HubPairFailed));
        }
        return Ok(trimmed.to_string());
    }
    if let Some(rest) = trimmed.strip_prefix("http://") {
        let host_port = rest.split('/').next().unwrap_or("");
        let host = host_port
            .strip_prefix('[')
            .and_then(|s| s.split(']').next())
            .unwrap_or_else(|| host_port.split(':').next().unwrap_or(""));
        if matches!(host, "127.0.0.1" | "localhost" | "::1") {
            return Ok(trimmed.to_string());
        }
    }
    Err(AppError::ipc(IpcErrorId::HubPairFailed))
}

pub(super) struct HubService {
    link: Mutex<Option<DesktopHubLinkHandle>>,
    ssh_provisioner: Arc<dyn HubSshKeyProvisioner>,
    status_revision: AtomicU64,
}

impl HubService {
    pub(super) fn new(isolated: bool) -> Self {
        let ssh_provisioner: Arc<dyn HubSshKeyProvisioner> = if isolated || cfg!(test) {
            Arc::new(FakeHubSshKeyProvisioner::default())
        } else {
            Arc::new(SystemHubSshKeyProvisioner {
                ssh_exe: DEFAULT_WINDOWS_SSH.into(),
            })
        };
        Self {
            link: Mutex::new(None),
            ssh_provisioner,
            status_revision: AtomicU64::new(1),
        }
    }
}

impl Backend {
    pub(super) fn stop_hub_on_exit(&self) {
        if let Ok(mut guard) = self.hub.link.lock()
            && let Some(mut handle) = guard.take()
        {
            handle.stop();
        }
    }

    pub(super) fn hub_secret_keys_for_reset(&self) -> Vec<String> {
        let mut keys = vec![HUB_PAIRING_SECRET_KEY.to_string()];
        if let Ok(db) = self.database()
            && let Ok(clouds) = db.list_offline_clouds()
        {
            for c in clouds {
                keys.push(cloud_secret_key(&c.asset_id));
            }
        }
        keys
    }

    pub(super) fn delete_hub_credentials(&self, keys: &[String]) {
        let Ok(_vault) = self.vault_writes.lock() else {
            return;
        };
        for key in keys {
            let _ = self.credentials.delete(key);
        }
    }

    fn read_hub_pairing_secret(&self) -> Result<Option<String>> {
        let _vault = self
            .vault_writes
            .lock()
            .map_err(|_| AppError::internal("vault state unavailable"))?;
        Ok(self
            .credentials
            .get(HUB_PAIRING_SECRET_KEY)?
            .map(|s| s.expose().to_string()))
    }

    fn write_hub_pairing_secret(&self, secret: Option<&str>) -> Result<()> {
        let _vault = self
            .vault_writes
            .lock()
            .map_err(|_| AppError::internal("vault state unavailable"))?;
        match secret {
            Some(v) if !v.trim().is_empty() => {
                let s = SecretString::new(v.trim().to_string())?;
                self.credentials.set(HUB_PAIRING_SECRET_KEY, &s)
            }
            _ => self.credentials.delete(HUB_PAIRING_SECRET_KEY),
        }
    }

    fn read_cloud_secret(&self, asset_id: &str) -> Result<CloudOfflineSecretMaterial> {
        let _vault = self
            .vault_writes
            .lock()
            .map_err(|_| AppError::internal("vault state unavailable"))?;
        let key = cloud_secret_key(asset_id);
        let Some(raw) = self.credentials.get(&key)? else {
            return Ok(CloudOfflineSecretMaterial::default());
        };
        Ok(serde_json::from_str(raw.expose()).unwrap_or_default())
    }

    fn write_cloud_secret(&self, asset_id: &str, mat: &CloudOfflineSecretMaterial) -> Result<()> {
        let _vault = self
            .vault_writes
            .lock()
            .map_err(|_| AppError::internal("vault state unavailable"))?;
        let key = cloud_secret_key(asset_id);
        let empty = mat.api_token.as_deref().is_none_or(|s| s.trim().is_empty())
            && mat.oci_private_key_pem.as_deref().is_none_or(|s| s.trim().is_empty());
        if empty {
            self.credentials.delete(&key)
        } else {
            let serialized = serde_json::to_string(mat)?;
            let s = SecretString::new(serialized)?;
            self.credentials.set(&key, &s)
        }
    }

    fn emit_hub_changed(&self) {
        let rev = self.hub.status_revision.fetch_add(1, Ordering::SeqCst) + 1;
        if let Ok(overview) = self.get_hub_overview() {
            self.emit("hub://changed", &json!({ "overview": overview, "revision": rev }));
        }
    }

    fn hub_runtime_status(
        &self,
        config: &HubConfig,
        pending_revocations: u32,
        unresolved_conflicts: u32,
    ) -> HubRuntimeStatus {
        let now = crate::time::now_rfc3339();
        let mut status = HubRuntimeStatus::disconnected(now, config.last_synced_at.clone());
        status.pending_revocations = pending_revocations;
        status.unresolved_conflicts = unresolved_conflicts;
        if let Ok(guard) = self.hub.link.lock()
            && let Some(handle) = guard.as_ref()
        {
            let snap = handle.snapshot();
            status.connection_state = snap.connection_state;
            status.sync_state = snap.sync_state;
            status.desktop_online_on_hub = snap.connection_state == HubConnectionState::Connected;
            status.hub_version = snap.hub_version;
            status.hub_reachable = snap.connection_state == HubConnectionState::Connected;
            status.reconnect_attempt = snap.reconnect_attempt;
            status.next_retry_sec = snap.next_retry_sec;
            if snap.last_synced_at.is_some() {
                status.last_synced_at = snap.last_synced_at;
            }
            status.last_error_id = snap.last_error_id;
        }
        if pending_revocations > 0 && status.sync_state == HubSyncState::Synced {
            status.sync_state = HubSyncState::PendingSync;
        }
        if unresolved_conflicts > 0 {
            status.sync_state = HubSyncState::Conflict;
        }
        status
    }

    pub(super) fn request_hub_sync(&self) {
        if let Ok(guard) = self.hub.link.lock()
            && let Some(handle) = guard.as_ref()
        {
            handle.trigger_sync();
        }
    }

    pub(super) fn restore_hub_link(self: &Arc<Self>) -> Result<()> {
        let cfg = {
            let db = self.database()?;
            if self.paths.isolated
                || db.reset_pending()?
                || db.get_remote_config()?.running_mode != RemoteRunningMode::SelfHostedHub
            {
                return Ok(());
            }
            db.get_hub_config()?
        };
        if !cfg.enabled {
            return Ok(());
        }
        let (Some(url), Some(id), Some(secret)) = (cfg.hub_url, cfg.hub_id, self.read_hub_pairing_secret()?) else {
            return Ok(());
        };
        let _edit = self.edit()?;
        {
            let db = self.database()?;
            let current = db.get_hub_config()?;
            if db.reset_pending()?
                || !current.enabled
                || current.revision != cfg.revision
                || current.hub_id.as_ref() != Some(&id)
                || db.get_remote_config()?.running_mode != RemoteRunningMode::SelfHostedHub
            {
                return Ok(());
            }
        }
        self.start_hub_ws_link(validate_hub_url(&url)?, id, secret)
    }

    fn start_hub_ws_link(self: &Arc<Self>, hub_url: String, hub_id: String, pairing_secret: String) -> Result<()> {
        self.stop_hub_on_exit();
        let (device_id, device_label) = local_device_identity(self.paths.isolated);
        let rt_handle = self.remote.ensure_runtime()?;
        let ctx = Arc::new(McpToolContext {
            paths: self.paths.clone(),
            db: Arc::clone(&self.db),
            infra_executor: Arc::clone(&self.remote.infra_executor),
            consent_verifier: Arc::clone(&self.remote.consent_verifier),
            delegation: Arc::clone(&self.delegation.manager),
            overview_cache: self.remote.overview_cache.clone(),
            desktop_bridge: None,
        });
        let weak = Arc::downgrade(self);
        let on_change: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if let Some(backend) = weak.upgrade() {
                backend.emit_hub_changed();
                if let Ok(ov) = backend.get_remote_overview() {
                    backend.emit(
                        "remote://changed",
                        &json!({ "overview": ov, "revision": ov.status.revision + 1 }),
                    );
                }
            }
        });
        let _guard = rt_handle.enter();
        let link = spawn_desktop_hub_link(
            DesktopHubConnectionConfig {
                hub_url,
                hub_id,
                pairing_secret,
                device_id,
                device_label,
                desktop_version: env!("CARGO_PKG_VERSION").to_string(),
            },
            Arc::clone(&self.db),
            ctx,
            on_change,
        );
        if let Ok(mut guard) = self.hub.link.lock() {
            *guard = Some(link);
        }
        Ok(())
    }

    pub fn get_hub_overview(&self) -> Result<HubOverview> {
        let db = self.database()?;
        let config = db.get_hub_config()?;
        let offline_servers = db.list_offline_servers()?;
        let offline_clouds = db.list_offline_clouds()?;
        let conflicts = db.list_hub_conflicts(true)?;
        let pending_revocations = db.list_pending_revocations(true)?.len() as u32;
        let unresolved_conflicts = conflicts.len() as u32;
        let status = self.hub_runtime_status(&config, pending_revocations, unresolved_conflicts);
        let previews = compute_offline_previews(&db, &config, &status)?;
        Ok(HubOverview {
            config,
            status,
            offline_servers,
            offline_clouds,
            previews,
            conflicts,
        })
    }

    pub fn deploy_hub_to_vps(self: &Arc<Self>, req: DeployHubRequest) -> Result<DeployHubResult> {
        let (server, current_cfg) = {
            let db = self.database()?;
            let cfg = db.get_hub_config()?;
            if let Some(expected) = req.expected_revision
                && cfg.revision != expected
            {
                return Err(AppError::ipc_with(
                    IpcErrorId::RemoteStale,
                    params! {"expected" => expected as i64, "actual" => cfg.revision as i64},
                ));
            }
            let asset = db.require_asset(&req.asset_id)?;
            let Some(srv) = asset.as_server().cloned() else {
                return Err(AppError::ipc(IpcErrorId::NotFound));
            };
            if !srv.connection.verified.as_ref().is_some_and(|v| v.ok) {
                return Err(AppError::ipc(IpcErrorId::HubDeployFailed));
            }
            (srv, cfg)
        };

        let (hub_id, pairing_secret) = if current_cfg.deployed_asset_id.as_deref() == Some(&server.id) {
            let id = current_cfg
                .hub_id
                .clone()
                .ok_or_else(|| AppError::ipc(IpcErrorId::HubNotConfigured))?;
            let secret = self
                .read_hub_pairing_secret()?
                .ok_or_else(|| AppError::ipc(IpcErrorId::HubNotConfigured))?;
            (id, secret)
        } else {
            let secret = crate::remote::random_token("hubsec", 32)
                .map_err(|_| AppError::internal("could not generate hub pairing secret"))?;
            (crate::new_id("hub"), secret)
        };
        let fallback_host = server
            .connection
            .resolved
            .as_ref()
            .map(|r| r.hostname.as_str())
            .or(server.connection.host.as_deref())
            .unwrap_or(server.connection.ssh_alias.as_str());
        let plan = build_deploy_plan(&req, &hub_id, &pairing_secret, fallback_host)?;

        let (pub_key, fingerprint, dry_run_script) = if self.paths.isolated || cfg!(test) {
            let kp = generate_hub_ed25519_key(&hub_id)?;
            let mut redacted = plan.script.replace(&pairing_secret, "<REDACTED>");
            if let Some(token) = req.tunnel_token.as_deref().filter(|v| !v.trim().is_empty()) {
                redacted = redacted.replace(token.trim(), "<REDACTED>");
            }
            (Some(kp.public_openssh), Some(kp.fingerprint), Some(redacted))
        } else {
            // 真实桌面环境：通过系统 OpenSSH 推送部署脚本至已验证服务器执行
            let alias = server.connection.ssh_alias.trim();
            if alias.is_empty() || alias.starts_with('-') {
                return Err(AppError::ipc(IpcErrorId::HubDeployFailed));
            }
            let ssh_exe = self.tools()?.windows_ssh;
            let mut cmd = Command::new(&ssh_exe);
            cmd.args([
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=15",
                "-o",
                "StrictHostKeyChecking=yes",
                "-T",
                "--",
                alias,
                "if [ $(id -u) = 0 ]; then exec sh -s; else exec sudo -n sh -s; fi",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000);
            }
            let mut child = cmd.spawn().map_err(|_| AppError::ipc(IpcErrorId::HubDeployFailed))?;
            if let Some(mut stdin) = child.stdin.take() {
                stdin
                    .write_all(plan.script.as_bytes())
                    .map_err(|_| AppError::ipc(IpcErrorId::HubDeployFailed))?;
            }
            let out = child
                .wait_with_output()
                .map_err(|_| AppError::ipc(IpcErrorId::HubDeployFailed))?;
            if !out.status.success() {
                return Err(AppError::ipc(IpcErrorId::HubDeployFailed));
            }
            let (device_id, device_label) = local_device_identity(self.paths.isolated);
            let rt = self.remote.ensure_runtime()?;
            let paired = rt.block_on(pair_with_hub_http(
                &plan.hub_url,
                &pairing_secret,
                &device_id,
                &device_label,
                env!("CARGO_PKG_VERSION"),
            ))?;
            if paired.hub_id != hub_id {
                return Err(AppError::ipc(IpcErrorId::HubAuthFailed));
            }
            (Some(paired.hub_ssh_public_key), Some(paired.hub_ssh_fingerprint), None)
        };

        // 凭据库写入绝不持 DB/编辑锁
        self.write_hub_pairing_secret(Some(&pairing_secret))?;

        let _edit = self.edit()?;
        let mut cfg = current_cfg;
        cfg.enabled = true;
        cfg.hub_id = Some(hub_id.clone());
        cfg.hub_url = Some(plan.hub_url.clone());
        cfg.tls_mode = req.tls_mode;
        cfg.deploy_mode = req.deploy_mode;
        cfg.deployed_asset_id = Some(server.id.clone());
        cfg.pairing_configured = true;
        cfg.hub_ssh_public_key = pub_key;
        cfg.hub_ssh_fingerprint = fingerprint;
        cfg.revision += 1;
        {
            let db = self.database()?;
            db.put_hub_config(&cfg)?;
            let mut remote_cfg = db.get_remote_config()?;
            remote_cfg.running_mode = RemoteRunningMode::SelfHostedHub;
            remote_cfg.revision += 1;
            db.put_remote_config(&remote_cfg)?;
        }
        self.activity(
            ActivityKind::Hub,
            ActivityMessageId::HubDeployed,
            Some(&server.id),
            params! {"name" => server.name.clone(), "url" => plan.hub_url.clone()},
            true,
        )?;
        drop(_edit);

        if !(self.paths.isolated || cfg!(test)) {
            let _ = self.start_hub_ws_link(plan.hub_url.clone(), hub_id, pairing_secret);
        }
        self.emit_hub_changed();
        if let Ok(ov) = self.get_remote_overview() {
            self.emit(
                "remote://changed",
                &json!({ "overview": ov, "revision": ov.status.revision + 1 }),
            );
        }
        let overview = self.get_hub_overview()?;
        Ok(DeployHubResult {
            overview,
            hub_url: plan.hub_url,
            deployed_steps: plan.steps,
            dry_run_script,
        })
    }

    pub fn pair_existing_hub(self: &Arc<Self>, req: PairHubRequest) -> Result<HubOverview> {
        let hub_url = validate_hub_url(&req.hub_url)?;
        let secret = req.pairing_secret.trim().to_string();
        if secret.len() < 16 {
            return Err(AppError::ipc(IpcErrorId::HubAuthFailed));
        }

        let current_cfg = self.database()?.get_hub_config()?;
        if let Some(expected) = req.expected_revision
            && current_cfg.revision != expected
        {
            return Err(AppError::ipc_with(
                IpcErrorId::RemoteStale,
                params! {"expected" => expected as i64, "actual" => current_cfg.revision as i64},
            ));
        }

        let (device_id, device_label) = local_device_identity(self.paths.isolated);
        let rt = self.remote.ensure_runtime()?;
        let paired = rt.block_on(pair_with_hub_http(
            &hub_url,
            &secret,
            &device_id,
            &device_label,
            env!("CARGO_PKG_VERSION"),
        ))?;

        if let Some(expected_id) = req.hub_id.as_deref().filter(|s| !s.trim().is_empty())
            && paired.hub_id != expected_id.trim()
        {
            return Err(AppError::ipc(IpcErrorId::HubAuthFailed));
        }

        // 凭据库写入绝不持 DB/编辑锁
        self.write_hub_pairing_secret(Some(&secret))?;

        let _edit = self.edit()?;
        let mut cfg = self.database()?.get_hub_config()?;
        if let Some(expected) = req.expected_revision
            && cfg.revision != expected
        {
            return Err(AppError::ipc_with(
                IpcErrorId::RemoteStale,
                params! {"expected" => expected as i64, "actual" => cfg.revision as i64},
            ));
        }
        cfg.enabled = true;
        cfg.hub_id = Some(paired.hub_id.clone());
        cfg.hub_url = Some(hub_url.clone());
        if let Some(tls_mode) = req.tls_mode {
            cfg.tls_mode = tls_mode;
        }
        if let Some(dm) = req.deploy_mode {
            cfg.deploy_mode = dm;
        }
        if let Some(aid) = req.deployed_asset_id {
            cfg.deployed_asset_id = Some(aid);
        }
        cfg.pairing_configured = true;
        cfg.hub_ssh_public_key = Some(paired.hub_ssh_public_key);
        cfg.hub_ssh_fingerprint = Some(paired.hub_ssh_fingerprint);
        cfg.revision += 1;
        {
            let db = self.database()?;
            db.put_hub_config(&cfg)?;
            let mut remote_cfg = db.get_remote_config()?;
            remote_cfg.running_mode = RemoteRunningMode::SelfHostedHub;
            remote_cfg.revision += 1;
            db.put_remote_config(&remote_cfg)?;
        }
        self.activity(
            ActivityKind::Hub,
            ActivityMessageId::HubPaired,
            None,
            params! {"url" => hub_url.clone()},
            true,
        )?;
        drop(_edit);

        // 启动反向 WebSocket 挂载与首次同步
        self.start_hub_ws_link(hub_url, paired.hub_id, secret)?;
        self.emit_hub_changed();
        if let Ok(ov) = self.get_remote_overview() {
            self.emit(
                "remote://changed",
                &json!({ "overview": ov, "revision": ov.status.revision + 1 }),
            );
        }
        self.get_hub_overview()
    }

    pub fn disconnect_hub(&self) -> Result<HubOverview> {
        self.stop_hub_on_exit();
        let _edit = self.edit()?;
        let mut cfg = self.database()?.get_hub_config()?;
        cfg.enabled = false;
        cfg.revision += 1;
        self.database()?.put_hub_config(&cfg)?;
        self.activity(
            ActivityKind::Hub,
            ActivityMessageId::HubDisconnected,
            None,
            params! {},
            true,
        )?;
        drop(_edit);
        self.emit_hub_changed();
        self.get_hub_overview()
    }

    pub fn sync_hub_now(&self) -> Result<HubOverview> {
        let cfg = self.database()?.get_hub_config()?;
        let (Some(hub_url), Some(hub_id)) = (cfg.hub_url.clone(), cfg.hub_id.clone()) else {
            return Err(AppError::ipc(IpcErrorId::HubNotConfigured));
        };
        let Some(secret) = self.read_hub_pairing_secret()? else {
            return Err(AppError::ipc(IpcErrorId::HubNotConfigured));
        };
        let now_iso = crate::time::now_rfc3339();
        let bundle = {
            let db = self.database()?;
            build_desktop_sync_bundle(&db, &now_iso)?
        };
        let (device_id, _) = local_device_identity(self.paths.isolated);
        let delivery_id = crate::new_id("dlv");
        let rt = self.remote.ensure_runtime()?;
        let outcome = rt.block_on(sync_with_hub_http(
            &hub_url,
            &hub_id,
            &secret,
            &device_id,
            &delivery_id,
            &bundle,
        ))?;

        let _edit = self.edit()?;
        let synced_at = crate::time::now_rfc3339();
        let (mem_changed, task_changed) = {
            let db = self.database()?;
            for rev_id in &outcome.acked_revocation_ids {
                db.ack_pending_revocation(rev_id, &synced_at)?;
            }
            let remaining_pending = db.list_pending_revocations(true)?;
            let mut clients = db.list_remote_clients()?;
            for c in &mut clients {
                let still_pending = remaining_pending
                    .iter()
                    .any(|p| p.target_id == c.id || p.revoked_client_ids.contains(&c.id));
                let next_state = if still_pending {
                    Some(HubSyncState::PendingSync)
                } else {
                    Some(HubSyncState::Synced)
                };
                if c.hub_sync_state != next_state {
                    c.hub_sync_state = next_state;
                    db.upsert_remote_client(c)?;
                }
            }
            let delta_delivery = crate::new_id("hdelta");
            let _ = apply_hub_delta_on_desktop(&db, &outcome.delta, &delta_delivery, &synced_at)?;
            cloudlink_core::memory::retry_pending_sync(&self.paths, &db, crate::time::now_secs());
            for mut srv in db.list_offline_servers()? {
                if srv.sync_state == HubSyncState::PendingSync {
                    srv.sync_state = HubSyncState::Synced;
                    db.upsert_offline_server(&srv)?;
                }
            }
            for mut cloud in db.list_offline_clouds()? {
                if cloud.sync_state == HubSyncState::PendingSync {
                    cloud.sync_state = HubSyncState::Synced;
                    db.upsert_offline_cloud(&cloud)?;
                }
            }
            let mut next_cfg = db.get_hub_config()?;
            next_cfg.last_sync_seq = next_cfg.last_sync_seq.max(outcome.applied_seq);
            next_cfg.last_synced_at = Some(synced_at.clone());
            db.put_hub_config(&next_cfg)?;
            (
                !outcome.delta.memory_entries.is_empty(),
                !outcome.delta.tasks.is_empty(),
            )
        };
        self.activity(
            ActivityKind::Hub,
            ActivityMessageId::HubSynced,
            None,
            params! {"conflicts" => outcome.conflicts.len() as i64},
            true,
        )?;
        drop(_edit);

        if mem_changed {
            self.emit(
                "memory://changed",
                &json!({ "entryId": "*", "revision": outcome.applied_seq + 1 }),
            );
        }
        if task_changed {
            self.emit(
                "tasks://changed",
                &json!({ "taskId": "*", "revision": outcome.applied_seq + 1 }),
            );
        }
        self.emit_hub_changed();
        if let Ok(ov) = self.get_remote_overview() {
            self.emit(
                "remote://changed",
                &json!({ "overview": ov, "revision": ov.status.revision + 1 }),
            );
        }
        self.get_hub_overview()
    }

    pub fn set_offline_server_access(&self, req: SetOfflineServerAccessRequest) -> Result<HubOverview> {
        let (server, hub_cfg, existing) = {
            let db = self.database()?;
            let hub_cfg = db.get_hub_config()?;
            let asset = db.require_asset(&req.asset_id)?;
            let Some(server) = asset.as_server().cloned() else {
                return Err(AppError::ipc(IpcErrorId::NotFound));
            };
            let existing = db.get_offline_server(&req.asset_id)?;
            (server, hub_cfg, existing)
        };

        if let Some(expected) = req.expected_revision
            && let Some(cur) = &existing
            && cur.revision != expected
        {
            return Err(AppError::ipc_with(
                IpcErrorId::RemoteStale,
                params! {"expected" => expected as i64, "actual" => cur.revision as i64},
            ));
        }

        let Some(pub_key) = hub_cfg.hub_ssh_public_key.as_deref().filter(|s| !s.trim().is_empty()) else {
            return Err(AppError::ipc(IpcErrorId::HubNotConfigured));
        };
        if req.enabled && !server.connection.verified.as_ref().is_some_and(|v| v.ok) {
            return Err(AppError::ipc(IpcErrorId::ConnectionFailed));
        }

        // 在释放 DB 锁的情况下执行远端 SSH 公钥安装/精确撤回
        if req.enabled {
            self.hub
                .ssh_provisioner
                .install_key(&server, pub_key)
                .map_err(|_| AppError::ipc(IpcErrorId::ConnectionFailed))?;
        } else {
            self.hub
                .ssh_provisioner
                .revoke_key(&server, pub_key)
                .map_err(|_| AppError::ipc(IpcErrorId::ConnectionFailed))?;
        }

        let _edit = self.edit()?;
        let now_iso = crate::time::now_rfc3339();
        let next_rev = existing.as_ref().map_or(1, |e| e.revision + 1);
        let record = OfflineServerAccess {
            asset_id: server.id.clone(),
            enabled: req.enabled,
            key_installed: req.enabled,
            key_fingerprint: req.enabled.then(|| hub_cfg.hub_ssh_fingerprint.clone()).flatten(),
            verified_at: Some(now_iso),
            sync_state: if self.hub.link.lock().is_ok_and(|g| g.is_some()) {
                HubSyncState::PendingSync
            } else {
                HubSyncState::Synced
            },
            last_error_id: None,
            revision: next_rev,
        };
        self.database()?.upsert_offline_server(&record)?;
        self.activity(
            ActivityKind::Hub,
            if req.enabled {
                ActivityMessageId::HubSshEnabled
            } else {
                ActivityMessageId::HubSshRevoked
            },
            Some(&server.id),
            params! {"name" => server.name.clone()},
            true,
        )?;
        drop(_edit);

        if hub_cfg.hub_url.is_some() && hub_cfg.hub_id.is_some() {
            let _ = self.sync_hub_now();
        } else if let Ok(guard) = self.hub.link.lock()
            && let Some(handle) = guard.as_ref()
        {
            handle.trigger_sync();
        }
        self.emit_hub_changed();
        self.get_hub_overview()
    }

    pub fn save_offline_cloud_adapter(&self, req: SaveOfflineCloudAdapterRequest) -> Result<HubOverview> {
        let (cli, existing, hub_cfg) = {
            let db = self.database()?;
            let asset = db.require_asset(&req.asset_id)?;
            let Some(cli) = asset.as_cli().cloned() else {
                return Err(AppError::ipc(IpcErrorId::NotFound));
            };
            let existing = db.get_offline_cloud(&req.asset_id)?;
            let hub_cfg = db.get_hub_config()?;
            (cli, existing, hub_cfg)
        };

        if let Some(expected) = req.expected_revision
            && let Some(cur) = &existing
            && cur.revision != expected
        {
            return Err(AppError::ipc_with(
                IpcErrorId::RemoteStale,
                params! {"expected" => expected as i64, "actual" => cur.revision as i64},
            ));
        }

        // 先在锁外合并并持久化凭据材料至受保护凭据库（绝不进入 SQLite）
        let mut secret_mat = self.read_cloud_secret(&cli.id)?;
        let mut credential_changed = false;
        if let Some(tok) = &req.api_token {
            credential_changed = true;
            secret_mat.api_token = if tok.trim().is_empty() {
                None
            } else {
                Some(tok.trim().to_string())
            };
        }
        if let Some(pem) = &req.oci_private_key_pem {
            credential_changed = true;
            secret_mat.oci_private_key_pem = if pem.trim().is_empty() {
                None
            } else {
                Some(pem.trim().to_string())
            };
        }
        self.write_cloud_secret(&cli.id, &secret_mat)?;

        let auth_kind = if cli.cli_provider == CliProvider::Oracle {
            CloudOfflineAuthKind::OciSignedKey
        } else {
            CloudOfflineAuthKind::BearerToken
        };
        let oci_tenancy = req
            .oci_tenancy_ocid
            .clone()
            .or_else(|| existing.as_ref().and_then(|e| e.oci_tenancy_ocid.clone()))
            .filter(|s| !s.trim().is_empty());
        let oci_user = req
            .oci_user_ocid
            .clone()
            .or_else(|| existing.as_ref().and_then(|e| e.oci_user_ocid.clone()))
            .filter(|s| !s.trim().is_empty());
        let oci_fp = req
            .oci_fingerprint
            .clone()
            .or_else(|| existing.as_ref().and_then(|e| e.oci_fingerprint.clone()))
            .filter(|s| !s.trim().is_empty());
        let oci_region = req
            .oci_region
            .clone()
            .or_else(|| existing.as_ref().and_then(|e| e.oci_region.clone()))
            .filter(|s| !s.trim().is_empty());
        let api_base_url = match &req.api_base_url {
            Some(u) if u.trim().is_empty() => None,
            Some(u) => Some(u.trim().to_string()),
            None => existing.as_ref().and_then(|e| e.api_base_url.clone()),
        };

        let credential_configured = match auth_kind {
            CloudOfflineAuthKind::BearerToken => secret_mat.api_token.as_deref().is_some_and(|s| !s.trim().is_empty()),
            CloudOfflineAuthKind::OciSignedKey => {
                oci_tenancy.is_some()
                    && oci_user.is_some()
                    && oci_fp.is_some()
                    && secret_mat
                        .oci_private_key_pem
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty())
            }
        };

        // 如果 Hub 已配对，则经双向签名受保护通道将凭据推送到 Hub 加密凭据库
        let mut sync_state = HubSyncState::Synced;
        if let (Some(hub_url), Some(hub_id)) = (hub_cfg.hub_url.as_deref(), hub_cfg.hub_id.as_deref())
            && let Ok(Some(pairing_secret)) = self.read_hub_pairing_secret()
            && let Ok(rt) = self.remote.ensure_runtime()
        {
            let (device_id, _) = local_device_identity(self.paths.isolated);
            let push_req = HubCredentialPushRequest {
                delivery_id: crate::new_id("hcred"),
                asset_id: cli.id.clone(),
                provider: cli.cli_provider.as_str().to_string(),
                action: if req.enabled && credential_configured {
                    "upsert".into()
                } else {
                    "delete".into()
                },
                api_token: if req.enabled {
                    secret_mat.api_token.clone()
                } else {
                    None
                },
                oci_tenancy_ocid: oci_tenancy.clone(),
                oci_user_ocid: oci_user.clone(),
                oci_fingerprint: oci_fp.clone(),
                oci_region: oci_region.clone(),
                oci_private_key_pem: if req.enabled {
                    secret_mat.oci_private_key_pem.clone()
                } else {
                    None
                },
                api_base_url: api_base_url.clone(),
            };
            if rt
                .block_on(push_cloud_credential_http(
                    hub_url,
                    hub_id,
                    &pairing_secret,
                    &device_id,
                    &push_req,
                ))
                .is_err()
            {
                sync_state = HubSyncState::PendingSync;
            }
        }

        let _edit = self.edit()?;
        let status = if !req.enabled || !credential_configured {
            CloudOfflineCredentialStatus::Unconfigured
        } else if credential_changed {
            // 凭据发生变化后必须重新核验，绝不沿用旧核验通过状态
            CloudOfflineCredentialStatus::Unconfigured
        } else {
            existing
                .as_ref()
                .map_or(CloudOfflineCredentialStatus::Unconfigured, |e| e.status)
        };
        let next = OfflineCloudAdapterConfig {
            asset_id: cli.id.clone(),
            provider: cli.cli_provider,
            enabled: req.enabled,
            auth_kind,
            credential_configured,
            verified_identity: if credential_changed || !req.enabled {
                None
            } else {
                existing.as_ref().and_then(|e| e.verified_identity.clone())
            },
            verified_operations: if credential_changed || !req.enabled {
                Vec::new()
            } else {
                existing
                    .as_ref()
                    .map_or_else(Vec::new, |e| e.verified_operations.clone())
            },
            oci_tenancy_ocid: oci_tenancy,
            oci_user_ocid: oci_user,
            oci_fingerprint: oci_fp,
            oci_region,
            api_base_url,
            status,
            last_error_id: None,
            verified_at: if credential_changed || !req.enabled {
                None
            } else {
                existing.as_ref().and_then(|e| e.verified_at.clone())
            },
            sync_state,
            revision: existing.as_ref().map_or(1, |e| e.revision + 1),
        };
        self.database()?.upsert_offline_cloud(&next)?;
        self.activity(
            ActivityKind::Hub,
            ActivityMessageId::HubCloudConfigured,
            Some(&cli.id),
            params! {"name" => cli.name.clone()},
            true,
        )?;
        drop(_edit);

        if hub_cfg.hub_url.is_some() && hub_cfg.hub_id.is_some() {
            let _ = self.sync_hub_now();
        } else if let Ok(guard) = self.hub.link.lock()
            && let Some(handle) = guard.as_ref()
        {
            handle.trigger_sync();
        }
        self.emit_hub_changed();
        self.get_hub_overview()
    }

    pub fn verify_offline_cloud_adapter(&self, asset_id: &str) -> Result<HubOverview> {
        let (cli, mut cfg) = {
            let db = self.database()?;
            let asset = db.require_asset(asset_id)?;
            let Some(cli) = asset.as_cli().cloned() else {
                return Err(AppError::ipc(IpcErrorId::NotFound));
            };
            let cfg = db.get_offline_cloud(asset_id)?.unwrap_or(OfflineCloudAdapterConfig {
                asset_id: cli.id.clone(),
                provider: cli.cli_provider,
                enabled: false,
                auth_kind: if cli.cli_provider == CliProvider::Oracle {
                    CloudOfflineAuthKind::OciSignedKey
                } else {
                    CloudOfflineAuthKind::BearerToken
                },
                credential_configured: false,
                verified_identity: None,
                verified_operations: Vec::new(),
                oci_tenancy_ocid: None,
                oci_user_ocid: None,
                oci_fingerprint: None,
                oci_region: None,
                api_base_url: None,
                status: CloudOfflineCredentialStatus::Unconfigured,
                last_error_id: None,
                verified_at: None,
                sync_state: HubSyncState::Idle,
                revision: 1,
            });
            (cli, cfg)
        };

        let secret = self.read_cloud_secret(&cli.id)?;
        let rt = self.remote.ensure_runtime()?;
        let res = rt.block_on(verify_cloud_adapter(&cli, &cfg, &secret));
        let ok = res.status == CloudOfflineCredentialStatus::Verified;

        let _edit = self.edit()?;
        let now_iso = crate::time::now_rfc3339();
        cfg.status = res.status;
        cfg.verified_identity = res.verified_identity;
        cfg.verified_operations = res.verified_operations;
        cfg.last_error_id = res.error_id;
        cfg.verified_at = Some(now_iso);
        cfg.revision += 1;
        self.database()?.upsert_offline_cloud(&cfg)?;
        self.activity(
            ActivityKind::Hub,
            ActivityMessageId::HubCloudVerified,
            Some(&cli.id),
            params! {"name" => cli.name.clone()},
            ok,
        )?;
        drop(_edit);

        if self
            .database()
            .ok()
            .and_then(|db| db.get_hub_config().ok())
            .is_some_and(|c| c.hub_url.is_some() && c.hub_id.is_some())
        {
            let _ = self.sync_hub_now();
        } else if let Ok(guard) = self.hub.link.lock()
            && let Some(handle) = guard.as_ref()
        {
            handle.trigger_sync();
        }
        self.emit_hub_changed();
        self.get_hub_overview()
    }

    pub fn resolve_hub_conflict(&self, req: ResolveHubConflictRequest) -> Result<HubOverview> {
        let _edit = self.edit()?;
        let now_iso = crate::time::now_rfc3339();
        let resolved = {
            let db = self.database()?;
            let resolved = resolve_hub_conflict(&db, &req.conflict_id, req.resolution, &now_iso)?;
            cloudlink_core::memory::retry_pending_sync(&self.paths, &db, crate::time::now_secs());
            resolved
        };
        self.activity(
            ActivityKind::Hub,
            ActivityMessageId::HubConflictResolved,
            None,
            params! {"title" => resolved.title.clone()},
            true,
        )?;
        drop(_edit);

        self.emit_hub_changed();
        match resolved.entity_kind {
            HubSyncEntityKind::Memory => {
                self.emit(
                    "memory://changed",
                    &json!({ "entryId": resolved.entity_id, "revision": resolved.local_revision + 1 }),
                );
            }
            HubSyncEntityKind::Task => {
                self.emit(
                    "tasks://changed",
                    &json!({ "taskId": resolved.entity_id, "revision": resolved.local_revision + 1 }),
                );
            }
            _ => {}
        }
        self.get_hub_overview()
    }

    /// 本地撤销或收窄客户端权限时：
    /// 1. 递增桌面权威 `auth_revision` 并持久化待确认撤销队列；
    /// 2. 将受影响客户端标记为 `hub_sync_state = PendingSync`；
    /// 3. 若 Hub 可达则立即推送并按回执标记已同步，否则诚实保留「撤销待同步」状态待重连自动补发。
    pub(super) fn record_and_push_hub_revocation(
        &self,
        target_kind: &str,
        target_id: &str,
        revoked_client_ids: Vec<String>,
        revoked_token_hashes: Vec<String>,
        narrowed_clients: Vec<RemoteClient>,
    ) {
        let hub_cfg = match self.database().and_then(|db| db.get_hub_config()) {
            Ok(c) if c.hub_id.is_some() && c.hub_url.is_some() && c.pairing_configured => c,
            _ => return,
        };
        let now_iso = crate::time::now_rfc3339();
        let rev_id = crate::new_id("hrev");
        let auth_revision = match self.database() {
            Ok(db) => {
                let Ok(rev) = db.bump_hub_auth_revision() else {
                    return;
                };
                let pending = HubPendingRevocation {
                    id: rev_id.clone(),
                    target_kind: target_kind.to_string(),
                    target_id: target_id.to_string(),
                    auth_revision: rev,
                    revoked_client_ids: revoked_client_ids.clone(),
                    revoked_token_hashes: revoked_token_hashes.clone(),
                    acked: false,
                    created_at: now_iso.clone(),
                    acked_at: None,
                };
                let _ = db.insert_pending_revocation(&pending);
                // 将涉及的客户端先标为待同步
                for cid in &revoked_client_ids {
                    if let Ok(Some(mut c)) = db.get_remote_client(cid) {
                        c.hub_sync_state = Some(HubSyncState::PendingSync);
                        let _ = db.upsert_remote_client(&c);
                    }
                }
                for nc in &narrowed_clients {
                    if let Ok(Some(mut c)) = db.get_remote_client(&nc.id) {
                        c.hub_sync_state = Some(HubSyncState::PendingSync);
                        let _ = db.upsert_remote_client(&c);
                    }
                }
                rev
            }
            Err(_) => return,
        };

        let payload = HubRevocationPayload {
            revocation_id: rev_id.clone(),
            auth_revision,
            revoked_client_ids: revoked_client_ids.clone(),
            revoked_token_hashes,
            narrowed_clients: narrowed_clients.clone(),
        };

        // 尝试立即经双向签名通道推送给 Hub；失败时保留 PendingSync，绝不伪造已同步
        let acked = if let (Some(hub_url), Some(hub_id)) = (hub_cfg.hub_url.as_deref(), hub_cfg.hub_id.as_deref())
            && let Ok(Some(secret)) = self.read_hub_pairing_secret()
            && let Ok(rt) = self.remote.ensure_runtime()
        {
            let (device_id, _) = local_device_identity(self.paths.isolated);
            let delivery_id = crate::new_id("dlv");
            rt.block_on(push_revocation_http(
                hub_url,
                hub_id,
                &secret,
                &device_id,
                &delivery_id,
                &payload,
            ))
            .is_ok()
        } else {
            false
        };

        if acked && let Ok(db) = self.database() {
            let acked_at = crate::time::now_rfc3339();
            let _ = db.ack_pending_revocation(&rev_id, &acked_at);
            for cid in &revoked_client_ids {
                if let Ok(Some(mut c)) = db.get_remote_client(cid) {
                    c.hub_sync_state = Some(HubSyncState::Synced);
                    let _ = db.upsert_remote_client(&c);
                }
            }
            for nc in &narrowed_clients {
                if let Ok(Some(mut c)) = db.get_remote_client(&nc.id) {
                    c.hub_sync_state = Some(HubSyncState::Synced);
                    let _ = db.upsert_remote_client(&c);
                }
            }
        }
        self.emit_hub_changed();
    }
}
