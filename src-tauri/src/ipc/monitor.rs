//! P15a 持续监测探针桌面编排：每台服务器互斥操作、验签缓存、SSH 身份核验、安装/升级回滚、停止、卸载与按需快照。
//! 持续监测与探针状态变化独立于 Skill 编译与分发（PRD §8.9）。

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::json;

use super::Backend;
use crate::error::{AppError, Result};
use crate::model::asset::ServerAsset;
use crate::model::misc::{ActivityKind, ActivityMessageId, IpcErrorId};
use crate::model::monitor::{
    HostSample, InstallMonitorRequest, MonitorActionResult, MonitorChangedEvent, MonitorHistoryQuery,
    MonitorHistoryResponse, PROBE_DEFAULT_BUDGET_MIB, PROBE_DEFAULT_RETENTION_DAYS, ProbeErrorCode, ProbeErrorInfo,
    ProbeLifecycleState, ServerMonitorStatus, SyncMonitorRequest, SyncMonitorResult, UninstallMonitorRequest,
    UpdateMonitorPolicyRequest,
};
use crate::monitor::TRUSTED_RELEASE_PUBKEY_B64;
use crate::monitor::cache::{HttpReleaseArtifactSource, ProbeArtifactCache, ProbeArtifactSource};
use crate::monitor::lifecycle::{
    ProbeSshTransport, RemoteSshTarget, SystemSshTransport, install_or_upgrade_probe, read_on_demand_ssh_snapshot,
    stop_remote_probe, uninstall_remote_probe, update_remote_monitor_policy, verify_remote_probe,
};
use crate::monitor::sync::sync_remote_monitor_with_db_provider;
use crate::params;

pub(super) struct MonitorService {
    in_flight: Mutex<HashSet<String>>,
    revision: AtomicU64,
    transport: Mutex<Arc<dyn ProbeSshTransport>>,
    source: Mutex<Arc<dyn ProbeArtifactSource>>,
    pubkey: Mutex<String>,
    target_version: Mutex<String>,
}

impl MonitorService {
    pub(super) fn new() -> Self {
        Self {
            in_flight: Mutex::new(HashSet::new()),
            revision: AtomicU64::new(1),
            transport: Mutex::new(Arc::new(SystemSshTransport)),
            source: Mutex::new(Arc::new(HttpReleaseArtifactSource::default())),
            pubkey: Mutex::new(TRUSTED_RELEASE_PUBKEY_B64.to_string()),
            target_version: Mutex::new(env!("CARGO_PKG_VERSION").to_string()),
        }
    }

    fn acquire(&self, asset_id: &str) -> Result<InFlightGuard<'_>> {
        let mut set = self
            .in_flight
            .lock()
            .map_err(|_| AppError::internal("monitor concurrency lock unavailable"))?;
        if !set.insert(asset_id.to_string()) {
            return Err(AppError::ipc_with(
                IpcErrorId::MonitorBusy,
                params! {"assetId" => asset_id},
            ));
        }
        Ok(InFlightGuard {
            in_flight: &self.in_flight,
            asset_id: asset_id.to_string(),
        })
    }

    #[cfg(test)]
    pub(super) fn set_harness(
        &self,
        transport: Arc<dyn ProbeSshTransport>,
        source: Arc<dyn ProbeArtifactSource>,
        pubkey: String,
        target_version: String,
    ) {
        *self.transport.lock().unwrap() = transport;
        *self.source.lock().unwrap() = source;
        *self.pubkey.lock().unwrap() = pubkey;
        *self.target_version.lock().unwrap() = target_version;
    }
}

struct InFlightGuard<'a> {
    in_flight: &'a Mutex<HashSet<String>>,
    asset_id: String,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut set) = self.in_flight.lock() {
            set.remove(&self.asset_id);
        }
    }
}

impl Backend {
    #[cfg(test)]
    pub(crate) fn set_monitor_harness(
        &self,
        transport: Arc<dyn ProbeSshTransport>,
        source: Arc<dyn ProbeArtifactSource>,
        pubkey: impl Into<String>,
        target_version: impl Into<String>,
    ) {
        self.monitor
            .set_harness(transport, source, pubkey.into(), target_version.into());
    }

    fn require_verified_server(&self, asset_id: &str) -> Result<ServerAsset> {
        let db = self.database()?;
        let asset = db.require_asset(asset_id)?;
        let Some(server) = asset.as_server().cloned() else {
            return Err(AppError::ipc(IpcErrorId::NotFound));
        };
        if !server.connection.verified.as_ref().is_some_and(|v| v.ok) {
            return Err(AppError::ipc(IpcErrorId::MonitorNotVerified));
        }
        Ok(server)
    }

    fn require_server(&self, asset_id: &str) -> Result<ServerAsset> {
        let db = self.database()?;
        let asset = db.require_asset(asset_id)?;
        asset
            .as_server()
            .cloned()
            .ok_or_else(|| AppError::ipc(IpcErrorId::NotFound))
    }

    fn remote_target_for_server(&self, server: &ServerAsset) -> Result<RemoteSshTarget> {
        let ssh_exe = self.tools()?.windows_ssh;
        let envs = self.contexts(false)?;
        let win_env = envs.iter().find(|e| e.is_windows());
        let ssh_config = win_env.map(|e| PathBuf::from(e.ssh_config_native()));
        let known_hosts = win_env.map(|e| PathBuf::from(e.known_hosts_native()));
        Ok(RemoteSshTarget {
            asset_id: server.id.clone(),
            alias: server.connection.ssh_alias.clone(),
            ssh_exe,
            ssh_config,
            known_hosts,
            extra_args: Vec::new(),
        })
    }

    fn emit_monitor_changed(&self, status: &ServerMonitorStatus) {
        let revision = self.monitor.revision.fetch_add(1, Ordering::SeqCst) + 1;
        let payload = MonitorChangedEvent {
            asset_id: status.asset_id.clone(),
            status: status.clone(),
            revision,
        };
        self.emit("monitor://changed", &json!(payload));
    }

    fn monitor_cache(&self) -> Result<ProbeArtifactCache> {
        let pubkey = self
            .monitor
            .pubkey
            .lock()
            .map_err(|_| AppError::internal("monitor pubkey lock unavailable"))?
            .clone();
        Ok(ProbeArtifactCache::with_pubkey(self.paths.probe_cache_dir(), pubkey))
    }

    fn monitor_transport(&self) -> Result<Arc<dyn ProbeSshTransport>> {
        self.monitor
            .transport
            .lock()
            .map(|g| Arc::clone(&*g))
            .map_err(|_| AppError::internal("monitor transport lock unavailable"))
    }

    fn monitor_source(&self) -> Result<Arc<dyn ProbeArtifactSource>> {
        self.monitor
            .source
            .lock()
            .map(|g| Arc::clone(&*g))
            .map_err(|_| AppError::internal("monitor source lock unavailable"))
    }

    fn monitor_target_version(&self) -> Result<String> {
        self.monitor
            .target_version
            .lock()
            .map(|g| g.clone())
            .map_err(|_| AppError::internal("monitor version lock unavailable"))
    }

    pub fn list_server_monitors(&self) -> Result<Vec<ServerMonitorStatus>> {
        let db = self.database()?;
        let assets = db.list_assets()?;
        let stored = db.list_server_monitors()?;
        let mut by_id: std::collections::HashMap<String, ServerMonitorStatus> =
            stored.into_iter().map(|s| (s.asset_id.clone(), s)).collect();
        let now = crate::time::now_rfc3339();
        let mut out = Vec::new();
        for asset in assets {
            if let Some(srv) = asset.as_server() {
                let status = by_id
                    .remove(&srv.id)
                    .unwrap_or_else(|| ServerMonitorStatus::disabled(&srv.id, now.clone()));
                out.push(status);
            }
        }
        Ok(out)
    }

    pub fn get_server_monitor(&self, asset_id: &str) -> Result<ServerMonitorStatus> {
        let server = self.require_server(asset_id)?;
        let db = self.database()?;
        Ok(db
            .get_server_monitor(&server.id)?
            .unwrap_or_else(|| ServerMonitorStatus::disabled(&server.id, crate::time::now_rfc3339())))
    }

    pub fn install_server_monitor(&self, req: InstallMonitorRequest) -> Result<MonitorActionResult> {
        let server = self.require_verified_server(&req.asset_id)?;
        let _guard = self.monitor.acquire(&server.id)?;
        let target = self.remote_target_for_server(&server)?;
        let previous = self.database()?.get_server_monitor(&server.id)?;
        let was_upgrade = previous.as_ref().is_some_and(|p| p.installed_version.is_some());
        let target_version = self.monitor_target_version()?;

        let mut installing = previous
            .clone()
            .unwrap_or_else(|| ServerMonitorStatus::disabled(&server.id, crate::time::now_rfc3339()));
        installing.state = ProbeLifecycleState::Installing;
        installing.target_version = Some(target_version.clone());
        installing.updated_at = crate::time::now_rfc3339();
        self.emit_monitor_changed(&installing);

        let transport = self.monitor_transport()?;
        let source = self.monitor_source()?;
        let cache = self.monitor_cache()?;
        let retention = req.retention_days.unwrap_or(
            previous
                .as_ref()
                .map(|p| p.retention_days)
                .unwrap_or(PROBE_DEFAULT_RETENTION_DAYS),
        );
        let budget_mib = req.budget_mib.unwrap_or(
            previous
                .as_ref()
                .map(|p| (p.budget_bytes / (1024 * 1024)) as u32)
                .unwrap_or(PROBE_DEFAULT_BUDGET_MIB),
        );

        let result = install_or_upgrade_probe(
            transport.as_ref(),
            &target,
            &cache,
            source.as_ref(),
            &target_version,
            req.service_preference,
            retention,
            budget_mib,
            previous.as_ref(),
        );

        self.database()?.put_server_monitor(&result.status)?;
        self.emit_monitor_changed(&result.status);

        let (msg_id, ok) = match (&result.status.state, &result.status.last_error) {
            (ProbeLifecycleState::Running, None) if was_upgrade => (ActivityMessageId::MonitorUpgraded, true),
            (ProbeLifecycleState::Running, None) => (ActivityMessageId::MonitorInstalled, true),
            (_, Some(err)) if err.rolled_back || err.code == ProbeErrorCode::RollbackSucceeded => {
                (ActivityMessageId::MonitorRolledBack, false)
            }
            _ => (ActivityMessageId::MonitorInstallFailed, false),
        };
        self.activity(
            ActivityKind::Monitor,
            msg_id,
            Some(&server.id),
            params! {
                "name" => server.name.clone(),
                "version" => result.status.installed_version.clone().unwrap_or(target_version)
            },
            ok,
        )?;

        Ok(result)
    }

    pub fn verify_server_monitor(&self, asset_id: &str) -> Result<MonitorActionResult> {
        let server = self.require_verified_server(asset_id)?;
        let _guard = self.monitor.acquire(&server.id)?;
        let target = self.remote_target_for_server(&server)?;
        let current = self
            .database()?
            .get_server_monitor(&server.id)?
            .unwrap_or_else(|| ServerMonitorStatus::disabled(&server.id, crate::time::now_rfc3339()));
        let transport = self.monitor_transport()?;
        let result = verify_remote_probe(transport.as_ref(), &target, &current);

        self.database()?.put_server_monitor(&result.status)?;
        self.emit_monitor_changed(&result.status);
        let ok = matches!(
            result.status.state,
            ProbeLifecycleState::Running | ProbeLifecycleState::Stopped | ProbeLifecycleState::Disabled
        );
        self.activity(
            ActivityKind::Monitor,
            ActivityMessageId::MonitorVerified,
            Some(&server.id),
            params! {"name" => server.name.clone()},
            ok,
        )?;
        Ok(result)
    }

    pub fn stop_server_monitor(&self, asset_id: &str) -> Result<MonitorActionResult> {
        let server = self.require_verified_server(asset_id)?;
        let _guard = self.monitor.acquire(&server.id)?;
        let target = self.remote_target_for_server(&server)?;
        let current = self
            .database()?
            .get_server_monitor(&server.id)?
            .unwrap_or_else(|| ServerMonitorStatus::disabled(&server.id, crate::time::now_rfc3339()));
        let transport = self.monitor_transport()?;
        let result = stop_remote_probe(transport.as_ref(), &target, &current);

        self.database()?.put_server_monitor(&result.status)?;
        self.emit_monitor_changed(&result.status);
        let ok = result.status.state == ProbeLifecycleState::Stopped;
        self.activity(
            ActivityKind::Monitor,
            ActivityMessageId::MonitorStopped,
            Some(&server.id),
            params! {"name" => server.name.clone()},
            ok,
        )?;
        Ok(result)
    }

    pub fn uninstall_server_monitor(&self, req: UninstallMonitorRequest) -> Result<MonitorActionResult> {
        let server = self.require_verified_server(&req.asset_id)?;
        let _guard = self.monitor.acquire(&server.id)?;
        let target = self.remote_target_for_server(&server)?;
        let current = self
            .database()?
            .get_server_monitor(&server.id)?
            .unwrap_or_else(|| ServerMonitorStatus::disabled(&server.id, crate::time::now_rfc3339()));
        let transport = self.monitor_transport()?;
        let result = uninstall_remote_probe(transport.as_ref(), &target, &current, req.purge_history);

        self.database()?.put_server_monitor(&result.status)?;
        let ok = result.status.state == ProbeLifecycleState::Disabled;
        if req.purge_history && ok {
            let _ = self.database()?.clear_monitor_cache(&server.id);
        }
        self.emit_monitor_changed(&result.status);
        let msg = if req.purge_history {
            ActivityMessageId::MonitorHistoryPurged
        } else {
            ActivityMessageId::MonitorUninstalled
        };
        self.activity(
            ActivityKind::Monitor,
            msg,
            Some(&server.id),
            params! {"name" => server.name.clone()},
            ok,
        )?;
        Ok(result)
    }

    pub fn purge_server_monitor_history(&self, asset_id: &str) -> Result<MonitorActionResult> {
        self.uninstall_server_monitor(UninstallMonitorRequest {
            asset_id: asset_id.to_string(),
            purge_history: true,
        })
    }

    pub fn read_server_ssh_snapshot(&self, asset_id: &str) -> Result<HostSample> {
        let server = self.require_verified_server(asset_id)?;
        let target = self.remote_target_for_server(&server)?;
        let transport = self.monitor_transport()?;
        let sample = read_on_demand_ssh_snapshot(transport.as_ref(), &target)
            .map_err(|_| AppError::ipc(IpcErrorId::MonitorFailed))?;
        let mut status = self
            .database()?
            .get_server_monitor(&server.id)?
            .unwrap_or_else(|| ServerMonitorStatus::disabled(&server.id, crate::time::now_rfc3339()));
        status.last_sample_at = Some(sample.collected_at.clone());
        status.last_sample = Some(sample.clone());
        status.updated_at = crate::time::now_rfc3339();
        self.database()?.put_server_monitor(&status)?;
        self.emit_monitor_changed(&status);
        Ok(sample)
    }

    /// Queries cached history strictly from local isolated desktop SQLite (instant first paint, zero SSH).
    pub fn query_server_monitor_history(&self, query: MonitorHistoryQuery) -> Result<MonitorHistoryResponse> {
        let server = self.require_server(&query.asset_id)?;
        let db = self.database()?;
        db.query_monitor_history(&MonitorHistoryQuery {
            asset_id: server.id,
            ..query
        })
    }

    /// Streams NDJSON (`meta` -> `snapshot` -> chunked streams -> `done`) over a single SSH session,
    /// emitting `monitor://changed` immediately on snapshot arrival before backfill completes.
    pub fn sync_server_monitor(&self, req: SyncMonitorRequest) -> Result<SyncMonitorResult> {
        let server = self.require_verified_server(&req.asset_id)?;
        let _guard = self.monitor.acquire(&server.id)?;
        let target = self.remote_target_for_server(&server)?;
        let current = self
            .database()?
            .get_server_monitor(&server.id)?
            .unwrap_or_else(|| ServerMonitorStatus::disabled(&server.id, crate::time::now_rfc3339()));
        let transport = self.monitor_transport()?;

        match sync_remote_monitor_with_db_provider(
            transport.as_ref(),
            &target,
            || self.database().map_err(|_| ProbeErrorCode::DatabaseError),
            &current,
            &req,
            |snap_status| {
                self.emit_monitor_changed(snap_status);
            },
        ) {
            Ok(result) => {
                self.emit_monitor_changed(&result.status);
                self.activity(
                    ActivityKind::Monitor,
                    ActivityMessageId::MonitorSynced,
                    Some(&server.id),
                    params! {
                        "name" => server.name.clone(),
                        "records" => result.records_applied.to_string(),
                    },
                    true,
                )?;
                Ok(result)
            }
            Err(code) => {
                let mut failed = self.database()?.get_server_monitor(&server.id)?.unwrap_or(current);
                if code == ProbeErrorCode::ServerIdentityMismatch {
                    failed.state = ProbeLifecycleState::Unverified;
                }
                failed.last_error = Some(ProbeErrorInfo {
                    code,
                    detail: None,
                    at: crate::time::now_rfc3339(),
                    rolled_back: false,
                });
                failed.updated_at = crate::time::now_rfc3339();
                self.database()?.put_server_monitor(&failed)?;
                self.emit_monitor_changed(&failed);
                self.activity(
                    ActivityKind::Monitor,
                    ActivityMessageId::MonitorSynced,
                    Some(&server.id),
                    params! {
                        "name" => server.name.clone(),
                        "records" => "0".to_string(),
                    },
                    false,
                )?;
                Err(AppError::ipc_with(
                    IpcErrorId::MonitorFailed,
                    params! {"code" => format!("{code:?}")},
                ))
            }
        }
    }

    /// Updates remote probe retention/budget policy (7-90d, 32-512 MiB) and aligns local cache immediately.
    pub fn update_server_monitor_policy(&self, req: UpdateMonitorPolicyRequest) -> Result<MonitorActionResult> {
        let server = self.require_verified_server(&req.asset_id)?;
        let _guard = self.monitor.acquire(&server.id)?;
        let target = self.remote_target_for_server(&server)?;
        let current = self
            .database()?
            .get_server_monitor(&server.id)?
            .unwrap_or_else(|| ServerMonitorStatus::disabled(&server.id, crate::time::now_rfc3339()));
        let transport = self.monitor_transport()?;
        let result = update_remote_monitor_policy(
            transport.as_ref(),
            &target,
            &current,
            req.retention_days,
            req.budget_mib,
        );

        let ok = result.status.last_error.is_none();
        {
            let db = self.database()?;
            db.put_server_monitor(&result.status)?;
            if ok && let Some(ref cov) = result.status.coverage {
                let _ = db.trim_monitor_cache_to_coverage(&server.id, cov);
            }
        }
        self.emit_monitor_changed(&result.status);
        self.activity(
            ActivityKind::Monitor,
            ActivityMessageId::MonitorPolicyUpdated,
            Some(&server.id),
            params! {
                "name" => server.name.clone(),
                "days" => result.status.retention_days.to_string(),
            },
            ok,
        )?;
        Ok(result)
    }
}
