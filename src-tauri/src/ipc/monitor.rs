//! P15a 持续监测探针桌面编排：每台服务器互斥操作、验签缓存、SSH 身份核验、安装/升级回滚、停止、卸载与按需快照。
//! 持续监测与探针状态变化独立于 Skill 编译与分发（PRD §8.9）。

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;

use super::Backend;
use crate::error::{AppError, Result};
use crate::model::asset::{Asset, AuthMethod, ServerAsset};
use crate::model::memory::MemoryStatus;
use crate::model::misc::{ActivityKind, ActivityMessageId, IpcErrorId};
use crate::model::monitor::{
    ConfirmCloudLinkRequest, EndpointLocationKind, EndpointOverviewItem, HostSample, InstallMonitorRequest,
    MonitorActionResult, MonitorAlert, MonitorAlertEvent, MonitorAlertPrefs, MonitorChangedEvent, MonitorCloudLink,
    MonitorEndpoint, MonitorEventRelatedContext, MonitorEventRelatedMemory, MonitorHistoryQuery,
    MonitorHistoryResponse, MonitorHubSyncConfig, MonitorLocateEvent, MonitorProgressEvent, MonitorStepRecord,
    PROBE_DEFAULT_BUDGET_MIB, PROBE_DEFAULT_RETENTION_DAYS, ProbeErrorCode, ProbeErrorInfo, ProbeLifecycleState,
    SaveMonitorEndpointRequest, ServerMonitorStatus, ServiceHealthSnapshot, ServiceLogsRequest, ServiceLogsResponse,
    SetMonitorHubSyncRequest, SetWatchedServiceRequest, SyncMonitorRequest, SyncMonitorResult, UninstallMonitorRequest,
    UpdateDockerEventsConfigRequest, UpdateMonitorAlertPrefsRequest, UpdateMonitorPolicyRequest, WatchedServiceEntry,
};
use crate::monitor::TRUSTED_RELEASE_PUBKEY_B64;
use crate::monitor::alerts::{DesktopNotificationMessage, LIVE_EVENT_GRACE_MS, evaluate_monitor_alerts};
use crate::monitor::cache::{LocalDirArtifactSource, ProbeArtifactCache, ProbeArtifactSource};
use crate::monitor::endpoint::{
    EndpointChecker, SystemEndpointChecker, build_endpoint_overview, is_valid_endpoint_url,
};
use crate::monitor::lifecycle::{
    ProbeSshTransport, RemoteSshTarget, SSH_SYNC_FIRST_LINE_TIMEOUT, SSH_SYNC_TOTAL_TIMEOUT, SystemSshTransport,
    install_or_upgrade_probe_with_progress, read_on_demand_ssh_snapshot, stop_remote_probe, uninstall_remote_probe,
    update_remote_monitor_policy, verify_remote_probe,
};
use crate::monitor::services::{
    build_readonly_service_inspect_script, fetch_readonly_service_logs, inspect_server_services,
    is_allowed_docker_events_source,
};
use crate::monitor::sync::sync_remote_monitor_with_options;
use crate::params;

/// Exponential backoff schedule (seconds) for background monitor polling (PRD §8.9 #8 / P17a):
/// 0 failures -> 60s (1m), 1 failure -> 120s (2m), 2 failures -> 300s (5m), 3+ failures -> 900s (15m).
pub(crate) const POLL_BACKOFF_SECS: [u64; 4] = [60, 120, 300, 900];
const FOREGROUND_PREEMPT_WAIT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
pub(crate) struct PollBackoffState {
    pub consecutive_failures: u32,
    pub last_completed_at: Instant,
}

impl PollBackoffState {
    pub(crate) fn interval_for_failures(consecutive_failures: u32) -> Duration {
        let idx = (consecutive_failures as usize).min(POLL_BACKOFF_SECS.len() - 1);
        Duration::from_secs(POLL_BACKOFF_SECS[idx])
    }

    pub(crate) fn next_interval(&self) -> Duration {
        Self::interval_for_failures(self.consecutive_failures)
    }

    pub(crate) fn is_due_at(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.last_completed_at) >= self.next_interval()
    }
}

struct InFlightEntry {
    background: bool,
    cancel: Arc<AtomicBool>,
}

/// 可注入的桌面系统通知派发器：实机由 `tauri-plugin-notification` 派发，单测注入录制桩绝不触碰真实系统通知中心。
pub trait MonitorNotifier: Send + Sync {
    fn notify(&self, msg: &DesktopNotificationMessage) -> std::result::Result<(), String>;
}

struct NoopMonitorNotifier;
impl MonitorNotifier for NoopMonitorNotifier {
    fn notify(&self, _msg: &DesktopNotificationMessage) -> std::result::Result<(), String> {
        Ok(())
    }
}

pub(super) struct MonitorService {
    in_flight: Mutex<HashMap<String, InFlightEntry>>,
    in_flight_cv: Condvar,
    poll_backoff: Mutex<HashMap<String, PollBackoffState>>,
    revision: AtomicU64,
    alert_revision: AtomicU64,
    shutdown: AtomicBool,
    transport: Mutex<Arc<dyn ProbeSshTransport>>,
    source: Mutex<Arc<dyn ProbeArtifactSource>>,
    pubkey: Mutex<String>,
    target_version: Mutex<String>,
    notifier: Mutex<Arc<dyn MonitorNotifier>>,
    endpoint_checker: Mutex<Arc<dyn EndpointChecker>>,
}

fn default_bundled_probe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("probe")))
        .unwrap_or_else(|| PathBuf::from("probe"))
}

fn format_monitor_steps_detail(
    steps: &[MonitorStepRecord],
    total_ms: u32,
    state: ProbeLifecycleState,
    err: Option<&ProbeErrorInfo>,
) -> String {
    let mut lines = Vec::with_capacity(steps.len() + 1);
    for step in steps {
        let mut line = format!("stage={} ok={} ms={}", step.step, step.ok, step.ms);
        if let Some(code) = step.code {
            line.push_str(&format!(" code={}", code.as_str()));
        }
        lines.push(line);
    }
    if let Some(info) = err {
        let retryable = info.retryable.unwrap_or_else(|| info.code.is_retryable());
        let stage = info.step.as_deref().unwrap_or("unknown");
        let outcome = if info.rolled_back || info.code == ProbeErrorCode::RollbackSucceeded {
            "rolled-back"
        } else if state == ProbeLifecycleState::Unverified {
            "unverified"
        } else {
            "failed"
        };
        let mut summary = format!(
            "result={outcome} stage={stage} code={} retryable={retryable} totalMs={total_ms}",
            info.code.as_str()
        );
        if let Some(reason) = info.detail.as_deref() {
            summary.push_str(&format!(" reason={reason}"));
        }
        lines.push(summary);
    } else {
        lines.push(format!("result=ok totalMs={total_ms}"));
    }
    lines.join("\n")
}

impl MonitorService {
    pub(super) fn new() -> Self {
        Self {
            in_flight: Mutex::new(HashMap::new()),
            in_flight_cv: Condvar::new(),
            poll_backoff: Mutex::new(HashMap::new()),
            revision: AtomicU64::new(1),
            alert_revision: AtomicU64::new(1),
            shutdown: AtomicBool::new(false),
            transport: Mutex::new(Arc::new(SystemSshTransport)),
            source: Mutex::new(Arc::new(LocalDirArtifactSource::new(default_bundled_probe_dir()))),
            pubkey: Mutex::new(TRUSTED_RELEASE_PUBKEY_B64.to_string()),
            target_version: Mutex::new(env!("CARGO_PKG_VERSION").to_string()),
            notifier: Mutex::new(Arc::new(NoopMonitorNotifier)),
            endpoint_checker: Mutex::new(Arc::new(SystemEndpointChecker)),
        }
    }

    pub(super) fn set_bundled_dir(&self, dir: PathBuf) {
        if let Ok(mut guard) = self.source.lock() {
            *guard = Arc::new(LocalDirArtifactSource::new(dir));
        }
    }

    pub(super) fn set_notifier(&self, notifier: Arc<dyn MonitorNotifier>) {
        if let Ok(mut guard) = self.notifier.lock() {
            *guard = notifier;
        }
    }

    #[cfg(test)]
    pub(super) fn set_endpoint_checker(&self, checker: Arc<dyn EndpointChecker>) {
        *self.endpoint_checker.lock().unwrap() = checker;
    }

    /// Acquires the per-server monitor lock for a foreground user action.
    /// If only a background poll currently holds the lock, cancels it cooperatively and waits briefly
    /// to take over instead of failing with `MonitorBusy` (PRD §8.9 #8 / P17a).
    pub(super) fn acquire(&self, asset_id: &str) -> Result<InFlightGuard<'_>> {
        let mut map = self
            .in_flight
            .lock()
            .map_err(|_| AppError::internal("monitor concurrency lock unavailable"))?;
        let deadline = Instant::now() + FOREGROUND_PREEMPT_WAIT;
        loop {
            match map.get(asset_id) {
                None => {
                    map.insert(
                        asset_id.to_string(),
                        InFlightEntry {
                            background: false,
                            cancel: Arc::new(AtomicBool::new(false)),
                        },
                    );
                    return Ok(InFlightGuard {
                        in_flight: &self.in_flight,
                        in_flight_cv: &self.in_flight_cv,
                        asset_id: asset_id.to_string(),
                    });
                }
                Some(entry) if entry.background => {
                    entry.cancel.store(true, Ordering::SeqCst);
                    let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                        return Err(AppError::ipc_with(
                            IpcErrorId::MonitorBusy,
                            params! {"assetId" => asset_id},
                        ));
                    };
                    let (guard, timeout) = self
                        .in_flight_cv
                        .wait_timeout(map, remaining)
                        .map_err(|_| AppError::internal("monitor concurrency lock unavailable"))?;
                    map = guard;
                    if timeout.timed_out() && map.contains_key(asset_id) {
                        return Err(AppError::ipc_with(
                            IpcErrorId::MonitorBusy,
                            params! {"assetId" => asset_id},
                        ));
                    }
                }
                Some(_) => {
                    return Err(AppError::ipc_with(
                        IpcErrorId::MonitorBusy,
                        params! {"assetId" => asset_id},
                    ));
                }
            }
        }
    }

    /// Acquires the per-server lock for a background scheduled poll without preempting any task.
    pub(super) fn acquire_background(&self, asset_id: &str) -> Result<(InFlightGuard<'_>, Arc<AtomicBool>)> {
        let mut map = self
            .in_flight
            .lock()
            .map_err(|_| AppError::internal("monitor concurrency lock unavailable"))?;
        if map.contains_key(asset_id) {
            return Err(AppError::ipc_with(
                IpcErrorId::MonitorBusy,
                params! {"assetId" => asset_id},
            ));
        }
        let cancel = Arc::new(AtomicBool::new(false));
        map.insert(
            asset_id.to_string(),
            InFlightEntry {
                background: true,
                cancel: Arc::clone(&cancel),
            },
        );
        Ok((
            InFlightGuard {
                in_flight: &self.in_flight,
                in_flight_cv: &self.in_flight_cv,
                asset_id: asset_id.to_string(),
            },
            cancel,
        ))
    }

    pub(super) fn cancel_all_background(&self) {
        if let Ok(map) = self.in_flight.lock() {
            for entry in map.values() {
                if entry.background {
                    entry.cancel.store(true, Ordering::SeqCst);
                }
            }
        }
    }

    pub(super) fn record_poll_result(&self, asset_id: &str, ok: bool, completed_at: Instant) {
        if let Ok(mut map) = self.poll_backoff.lock() {
            let failures = if ok {
                0
            } else {
                map.get(asset_id)
                    .map_or(1, |prev| prev.consecutive_failures.saturating_add(1))
            };
            map.insert(
                asset_id.to_string(),
                PollBackoffState {
                    consecutive_failures: failures,
                    last_completed_at: completed_at,
                },
            );
        }
    }

    pub(super) fn reset_poll_backoff(&self, asset_id: &str) {
        if let Ok(mut map) = self.poll_backoff.lock() {
            map.remove(asset_id);
        }
    }

    pub(super) fn retain_poll_backoff(&self, valid_ids: &[String]) {
        if let Ok(mut map) = self.poll_backoff.lock() {
            map.retain(|id, _| valid_ids.iter().any(|valid| valid == id));
        }
    }

    pub(super) fn is_poll_due(&self, asset_id: &str, now: Instant) -> bool {
        let Ok(map) = self.poll_backoff.lock() else {
            return true;
        };
        map.get(asset_id).is_none_or(|state| state.is_due_at(now))
    }

    pub(super) fn last_completed_at(&self, asset_id: &str) -> Option<Instant> {
        self.poll_backoff
            .lock()
            .ok()
            .and_then(|map| map.get(asset_id).map(|s| s.last_completed_at))
    }

    #[cfg(test)]
    pub(crate) fn poll_backoff_state(&self, asset_id: &str) -> Option<PollBackoffState> {
        self.poll_backoff.lock().unwrap().get(asset_id).cloned()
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

pub(super) struct InFlightGuard<'a> {
    in_flight: &'a Mutex<HashMap<String, InFlightEntry>>,
    in_flight_cv: &'a Condvar,
    asset_id: String,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut map) = self.in_flight.lock() {
            map.remove(&self.asset_id);
        }
        self.in_flight_cv.notify_all();
    }
}

fn can_poll(status: &ServerMonitorStatus) -> bool {
    status.enabled
        && status.installed_version.is_some()
        && status.service_scope != crate::model::monitor::ProbeServiceScope::None
        && matches!(
            status.state,
            ProbeLifecycleState::Running | ProbeLifecycleState::Unverified
        )
        && status
            .last_error
            .as_ref()
            .is_none_or(|error| error.code != ProbeErrorCode::ServerIdentityMismatch)
}

impl Backend {
    pub(crate) fn start_monitor_scheduler(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        std::thread::spawn(move || {
            let mut jobs = HashMap::<String, std::thread::JoinHandle<()>>::new();
            loop {
                let Some(backend) = weak.upgrade() else { break };
                backend.wait_for_startup();
                if backend.monitor.shutdown.load(Ordering::SeqCst) {
                    break;
                }
                jobs.retain(|_, job| !job.is_finished());
                let epoch = backend.reset_epoch.load(Ordering::SeqCst);
                if let Ok((mut monitors, endpoints)) = backend.monitor_work() {
                    let valid_ids: Vec<String> = monitors.iter().map(|s| s.asset_id.clone()).collect();
                    backend.monitor.retain_poll_backoff(&valid_ids);
                    monitors.sort_by_key(|status| backend.monitor.last_completed_at(&status.asset_id));
                    let now = Instant::now();
                    // Reserve independent capacity for HTTPS checks and SSH backfills.
                    for status in monitors {
                        if jobs.keys().filter(|key| key.starts_with("server:")).count() >= 4 {
                            break;
                        }
                        let id = status.asset_id;
                        let key = format!("server:{id}");
                        if jobs.contains_key(&key) || !backend.monitor.is_poll_due(&id, now) {
                            continue;
                        }
                        let worker = Arc::clone(&backend);
                        jobs.insert(
                            key,
                            std::thread::spawn(move || {
                                if worker.monitor_active(epoch) {
                                    let _ = worker.poll_server_monitor(id);
                                }
                            }),
                        );
                    }
                    for id in endpoints {
                        if jobs.keys().filter(|key| key.starts_with("endpoint:")).count() >= 4 {
                            break;
                        }
                        let key = format!("endpoint:{id}");
                        if jobs.contains_key(&key) {
                            continue;
                        }
                        let worker = Arc::clone(&backend);
                        jobs.insert(
                            key,
                            std::thread::spawn(move || {
                                if worker.monitor_active(epoch) {
                                    let _ = worker.check_endpoint(&id, true);
                                }
                            }),
                        );
                    }
                }
                drop(backend);
                std::thread::sleep(Duration::from_secs(5));
            }
        });
    }

    pub(super) fn stop_monitor_scheduler(&self) {
        self.monitor.shutdown.store(true, Ordering::SeqCst);
        self.monitor.cancel_all_background();
    }

    fn monitor_active(&self, epoch: u64) -> bool {
        !self.monitor.shutdown.load(Ordering::SeqCst)
            && !self.resetting.load(Ordering::SeqCst)
            && self.reset_epoch.load(Ordering::SeqCst) == epoch
    }

    pub(super) fn monitor_work(&self) -> Result<(Vec<ServerMonitorStatus>, Vec<String>)> {
        let db = self.database()?;
        if self.resetting.load(Ordering::SeqCst) || db.reset_pending()? {
            return Ok((vec![], vec![]));
        }
        let servers = db.list_server_monitors()?.into_iter().filter(can_poll).collect();
        let endpoints = db.due_monitor_endpoints(crate::time::now_secs() * 1000)?;
        Ok((servers, endpoints))
    }

    pub(super) fn poll_server_monitor(&self, asset_id: String) -> Result<SyncMonitorResult> {
        self.sync_monitor(
            SyncMonitorRequest {
                asset_id,
                mode: Default::default(),
                window_hours: None,
                chunk_size: None,
            },
            true,
        )
    }

    pub fn set_monitor_notifier(&self, notifier: Arc<dyn MonitorNotifier>) {
        self.monitor.set_notifier(notifier);
    }

    pub fn set_monitor_bundled_dir(&self, dir: PathBuf) {
        self.monitor.set_bundled_dir(dir);
    }

    #[cfg(test)]
    pub(crate) fn set_monitor_endpoint_checker(&self, checker: Arc<dyn EndpointChecker>) {
        self.monitor.set_endpoint_checker(checker);
    }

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
        let conn = &server.connection;
        let verified = conn
            .verified
            .as_ref()
            .filter(|v| v.ok)
            .ok_or_else(|| AppError::ipc(IpcErrorId::MonitorNotVerified))?;
        let password_auth = conn
            .auth
            .as_ref()
            .is_some_and(|auth| auth.method == AuthMethod::Password);
        let env = self
            .contexts(true)?
            .into_iter()
            .find(|env| {
                env.available
                    && conn.defined_in.contains(&env.id)
                    && verified.env_ids.contains(&env.id)
                    && (env.is_windows() || (!password_auth && !env.isolated))
            })
            .ok_or_else(|| AppError::ipc(IpcErrorId::MonitorNotVerified))?;
        let tools = self.tools()?;
        let alias = conn.ssh_alias.clone();
        if !crate::ssh::validate::alias_ok(&alias)
            || crate::ssh::managed::check_isolated_config(&env, &env.ssh_config_native()).is_err()
        {
            return Err(AppError::ipc(IpcErrorId::MonitorNotVerified));
        }
        let password = if password_auth {
            let host = crate::ssh::managed::ManagedHost::from_asset(&Asset::Vps(server.clone()), &env)
                .ok_or_else(|| AppError::ipc(IpcErrorId::PasswordTargetChanged))?;
            if !crate::ssh::readback_mismatches(&tools, &env, &host).is_empty() {
                return Err(AppError::ipc(IpcErrorId::PasswordTargetChanged));
            }
            Some(self.saved_password(
                &server.id,
                &super::jobs::connection_input(conn),
                &AtomicBool::new(false),
            )?)
        } else {
            None
        };
        let asset_id = server.id.clone();
        let expected = conn.clone();
        let database = self.db.clone();
        Ok(RemoteSshTarget {
            asset_id: server.id.clone(),
            alias: alias.clone(),
            ssh_exe: tools.windows_ssh.clone(),
            ssh_config: Some(env.ssh_config_native().into()),
            known_hosts: Some(env.known_hosts_native().into()),
            extra_args: Vec::new(),
            command_factory: Some(Arc::new(move |remote| {
                let asset = database
                    .lock()
                    .map_err(|_| ProbeErrorCode::DatabaseError)?
                    .require_asset(&asset_id)
                    .map_err(|_| ProbeErrorCode::ServerIdentityMismatch)?;
                if asset.as_server().is_none_or(|s| s.connection != expected) || cfg!(test) {
                    return Err(ProbeErrorCode::ServerIdentityMismatch);
                }
                let mut cmd = crate::probe::ssh_remote_command(&tools, &env, &alias, password.is_some(), remote);
                let Some(secret) = &password else {
                    return Ok((cmd, None));
                };
                let mut broker = crate::secret::askpass::AskpassBroker::start(secret.clone())
                    .map_err(|_| ProbeErrorCode::SshUnavailable)?;
                broker.configure(&mut cmd).map_err(|_| ProbeErrorCode::SshUnavailable)?;
                Ok((cmd, Some(Box::new(move || broker.poll()))))
            })),
        })
    }

    pub(super) fn emit_monitor_changed(&self, status: &ServerMonitorStatus) {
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
        let target_version = self.monitor_target_version()?;
        let db = self.database()?;
        let assets = db.list_assets()?;
        let stored = db.list_server_monitors()?;
        let mut by_id: std::collections::HashMap<String, ServerMonitorStatus> =
            stored.into_iter().map(|s| (s.asset_id.clone(), s)).collect();
        let now = crate::time::now_rfc3339();
        let mut out = Vec::new();
        for asset in assets {
            if let Some(srv) = asset.as_server() {
                let mut status = by_id
                    .remove(&srv.id)
                    .unwrap_or_else(|| ServerMonitorStatus::disabled(&srv.id, now.clone()));
                status.target_version = Some(target_version.clone());
                out.push(status);
            }
        }
        Ok(out)
    }

    pub fn get_server_monitor(&self, asset_id: &str) -> Result<ServerMonitorStatus> {
        let server = self.require_server(asset_id)?;
        let target_version = self.monitor_target_version()?;
        let db = self.database()?;
        let mut status = db
            .get_server_monitor(&server.id)?
            .unwrap_or_else(|| ServerMonitorStatus::disabled(&server.id, crate::time::now_rfc3339()));
        status.target_version = Some(target_version);
        Ok(status)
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

        let started = Instant::now();
        let asset_id_for_progress = server.id.clone();
        let mut result = install_or_upgrade_probe_with_progress(
            transport.as_ref(),
            &target,
            &cache,
            source.as_ref(),
            &target_version,
            req.service_preference,
            retention,
            budget_mib,
            previous.as_ref(),
            |stage, step_index, steps| {
                let payload = MonitorProgressEvent {
                    asset_id: asset_id_for_progress.clone(),
                    stage: stage.to_string(),
                    step_index,
                    total_steps: 4,
                    steps: steps.to_vec(),
                };
                self.emit("monitor://progress", &json!(payload));
            },
        );
        let elapsed_ms = started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;
        let steps_ms = result.steps.iter().fold(0u32, |acc, s| acc.saturating_add(s.ms));
        let total_ms = elapsed_ms.max(steps_ms);

        self.database()?.save_monitor_readback(&mut result.status)?;
        self.emit_monitor_changed(&result.status);

        let (msg_id, ok) = match (&result.status.state, &result.status.last_error) {
            (ProbeLifecycleState::Running, None) if was_upgrade => (ActivityMessageId::MonitorUpgraded, true),
            (ProbeLifecycleState::Running, None) => (ActivityMessageId::MonitorInstalled, true),
            (_, Some(err)) if err.rolled_back || err.code == ProbeErrorCode::RollbackSucceeded => {
                (ActivityMessageId::MonitorRolledBack, false)
            }
            (ProbeLifecycleState::Unverified, _) => (ActivityMessageId::MonitorInstallUnverified, false),
            _ => (ActivityMessageId::MonitorInstallFailed, false),
        };
        let mut activity_params = params! {
            "name" => server.name.clone(),
            "version" => result.status.installed_version.clone().unwrap_or(target_version)
        };
        if let Some(err) = result.status.last_error.as_ref() {
            let stage = err
                .step
                .clone()
                .or_else(|| result.steps.iter().rev().find(|s| !s.ok).map(|s| s.step.clone()))
                .unwrap_or_else(|| "unknown".into());
            activity_params.insert("stage".into(), stage.into());
            activity_params.insert("errorCode".into(), err.code.as_str().into());
            if let Some(reason) = err.detail.as_ref() {
                activity_params.insert("reason".into(), reason.clone().into());
            }
            let retryable = err.retryable.unwrap_or_else(|| err.code.is_retryable());
            activity_params.insert("retryable".into(), if retryable { "true" } else { "false" }.into());
        }
        let detail = format_monitor_steps_detail(
            &result.steps,
            total_ms,
            result.status.state,
            result.status.last_error.as_ref(),
        );
        self.activity_with_detail(
            ActivityKind::Monitor,
            msg_id,
            Some(&server.id),
            activity_params,
            Some(total_ms),
            Some(detail),
            ok,
        )?;

        Ok(result)
    }

    pub fn verify_server_monitor(&self, asset_id: &str) -> Result<MonitorActionResult> {
        let server = self.require_verified_server(asset_id)?;
        self.monitor.reset_poll_backoff(&server.id);
        let _guard = self.monitor.acquire(&server.id)?;
        let target_version = self.monitor_target_version()?;
        let target = self.remote_target_for_server(&server)?;
        let current = self
            .database()?
            .get_server_monitor(&server.id)?
            .unwrap_or_else(|| ServerMonitorStatus::disabled(&server.id, crate::time::now_rfc3339()));
        let transport = self.monitor_transport()?;
        let started = Instant::now();
        let mut result = verify_remote_probe(transport.as_ref(), &target, &current);
        result.status.target_version = Some(target_version);
        let elapsed_ms = started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;
        let steps_ms = result.steps.iter().fold(0u32, |acc, s| acc.saturating_add(s.ms));
        let total_ms = elapsed_ms.max(steps_ms);

        self.database()?.save_monitor_readback(&mut result.status)?;
        self.emit_monitor_changed(&result.status);
        let ok = matches!(
            result.status.state,
            ProbeLifecycleState::Running | ProbeLifecycleState::Stopped | ProbeLifecycleState::Disabled
        );
        if ok {
            self.monitor.record_poll_result(&server.id, true, Instant::now());
        }
        let mut activity_params = params! {"name" => server.name.clone()};
        if let Some(err) = result.status.last_error.as_ref() {
            if let Some(stage) = &err.step {
                activity_params.insert("stage".into(), stage.clone().into());
            }
            activity_params.insert("errorCode".into(), err.code.as_str().into());
            if let Some(reason) = err.detail.as_ref() {
                activity_params.insert("reason".into(), reason.clone().into());
            }
            let retryable = err.retryable.unwrap_or_else(|| err.code.is_retryable());
            activity_params.insert("retryable".into(), if retryable { "true" } else { "false" }.into());
        }
        let detail = format_monitor_steps_detail(
            &result.steps,
            total_ms,
            result.status.state,
            result.status.last_error.as_ref(),
        );
        self.activity_with_detail(
            ActivityKind::Monitor,
            ActivityMessageId::MonitorVerified,
            Some(&server.id),
            activity_params,
            Some(total_ms),
            Some(detail),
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
        let mut result = stop_remote_probe(transport.as_ref(), &target, &current);

        self.database()?.save_monitor_readback(&mut result.status)?;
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
        let mut result = uninstall_remote_probe(transport.as_ref(), &target, &current, req.purge_history);

        let ok = result.status.state == ProbeLifecycleState::Disabled;
        if req.purge_history && ok {
            self.database()?.save_monitor_purge(&mut result.status)?;
        } else {
            self.database()?.save_monitor_readback(&mut result.status)?;
        }
        if ok && result.status.hub_sync_enabled {
            self.request_hub_sync();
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
        self.monitor.reset_poll_backoff(asset_id);
        let _guard = self.monitor.acquire(asset_id)?;
        let target_version = self.monitor_target_version()?;
        let server = self.require_verified_server(asset_id)?;
        let target = self.remote_target_for_server(&server)?;
        let transport = self.monitor_transport()?;
        let sample = read_on_demand_ssh_snapshot(transport.as_ref(), &target)
            .map_err(|_| AppError::ipc(IpcErrorId::MonitorFailed))?;
        let mut status = self
            .database()?
            .get_server_monitor(&server.id)?
            .unwrap_or_else(|| ServerMonitorStatus::disabled(&server.id, crate::time::now_rfc3339()));
        status.target_version = Some(target_version);
        status.last_sample_at = Some(sample.collected_at.clone());
        status.last_sample = Some(sample.clone());
        status.updated_at = crate::time::now_rfc3339();
        self.database()?.save_monitor_readback(&mut status)?;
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
        self.sync_monitor(req, false)
    }

    fn sync_monitor(&self, req: SyncMonitorRequest, background: bool) -> Result<SyncMonitorResult> {
        let epoch = self.reset_epoch.load(Ordering::SeqCst);
        let (_guard, cancel) = if background {
            let (guard, cancel) = self.monitor.acquire_background(&req.asset_id)?;
            (guard, Some(cancel))
        } else {
            self.monitor.reset_poll_backoff(&req.asset_id);
            (self.monitor.acquire(&req.asset_id)?, None)
        };
        let target_version = self.monitor_target_version()?;
        let server = self.require_verified_server(&req.asset_id)?;
        let current = self.get_server_monitor(&server.id)?;
        let was_running = current.state == ProbeLifecycleState::Running;
        if background && !can_poll(&current) {
            return Err(AppError::ipc(IpcErrorId::MonitorNotVerified));
        }
        let target = self.remote_target_for_server(&server)?;
        let transport = self.monitor_transport()?;
        let started = Instant::now();

        match sync_remote_monitor_with_options(
            transport.as_ref(),
            &target,
            || {
                let db = self.database().map_err(|_| ProbeErrorCode::DatabaseError)?;
                if !self.monitor_active(epoch) {
                    return Err(ProbeErrorCode::DatabaseError);
                }
                Ok(db)
            },
            &current,
            &req,
            SSH_SYNC_FIRST_LINE_TIMEOUT,
            SSH_SYNC_TOTAL_TIMEOUT,
            cancel.as_deref(),
            |snap_status| {
                let mut aligned = snap_status.clone();
                aligned.target_version = Some(target_version.clone());
                self.emit_monitor_changed(&aligned);
            },
        ) {
            Ok(mut result) => {
                result.status.target_version = Some(target_version);
                self.monitor.record_poll_result(&server.id, true, Instant::now());
                self.emit_monitor_changed(&result.status);
                // Evaluate newly synced anomaly/recovery events for deduplicated alerts & Windows notifications
                if let Err(err) = self.process_synced_alerts(&server) {
                    log::warn!("monitor alert evaluation skipped for {}: {err:?}", server.id);
                }
                if result.status.hub_sync_enabled {
                    self.request_hub_sync();
                }
                if background {
                    return Ok(result);
                }
                self.activity_with_detail(
                    ActivityKind::Monitor,
                    ActivityMessageId::MonitorSynced,
                    Some(&server.id),
                    params! {
                        "name" => server.name.clone(),
                        "records" => result.records_applied.to_string(),
                    },
                    Some(result.total_ms),
                    None,
                    true,
                )?;
                Ok(result)
            }
            Err(err) => {
                if background && (err.cancelled || cancel.as_deref().is_some_and(|c| c.load(Ordering::SeqCst))) {
                    // Preempted by a foreground user action or shutdown; do not overwrite status or bump backoff.
                    return Err(AppError::ipc_with(
                        IpcErrorId::MonitorBusy,
                        params! {"assetId" => server.id.clone()},
                    ));
                }
                let code = err.code;
                let elapsed_ms = started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;
                if background {
                    self.monitor.record_poll_result(&server.id, false, Instant::now());
                }
                let db = self.database()?;
                if !self.monitor_active(epoch) {
                    return Err(AppError::ipc(IpcErrorId::ResetIncomplete));
                }
                let mut failed = db.get_server_monitor(&server.id)?.unwrap_or(current);
                failed.target_version = Some(target_version);
                if code == ProbeErrorCode::ServerIdentityMismatch || failed.state == ProbeLifecycleState::Running {
                    failed.state = ProbeLifecycleState::Unverified;
                }
                let retryable = code.is_retryable();
                failed.last_error = Some(ProbeErrorInfo {
                    code,
                    step: Some("sync-monitor".into()),
                    retryable: Some(retryable),
                    duration_ms: Some(elapsed_ms),
                    detail: err.diagnostic.clone(),
                    at: crate::time::now_rfc3339(),
                    rolled_back: false,
                });
                failed.updated_at = crate::time::now_rfc3339();
                db.put_server_monitor(&failed)?;
                drop(db);
                self.emit_monitor_changed(&failed);
                if !background || was_running {
                    let mut detail = format!(
                        "stage=sync-monitor ok=false code={} retryable={retryable} totalMs={elapsed_ms}",
                        code.as_str()
                    );
                    let mut activity_params = params! {
                        "name" => server.name.clone(),
                        "records" => "0".to_string(),
                        "stage" => "sync-monitor".to_string(),
                        "errorCode" => code.as_str().to_string(),
                        "retryable" => if retryable { "true" } else { "false" }.to_string(),
                    };
                    if let Some(reason) = err.diagnostic.as_deref() {
                        detail.push_str(&format!(" reason={reason}"));
                        activity_params.insert("reason".into(), reason.to_string().into());
                    }
                    self.activity_with_detail(
                        ActivityKind::Monitor,
                        ActivityMessageId::MonitorSynced,
                        Some(&server.id),
                        activity_params,
                        Some(elapsed_ms),
                        Some(detail),
                        false,
                    )?;
                }
                Err(AppError::ipc_with(
                    IpcErrorId::MonitorFailed,
                    params! {"code" => code.as_str().to_string()},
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
        let mut result = update_remote_monitor_policy(
            transport.as_ref(),
            &target,
            &current,
            req.retention_days,
            req.budget_mib,
        );

        let ok = result.status.last_error.is_none();
        {
            let db = self.database()?;
            db.save_monitor_readback(&mut result.status)?;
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

    // ---- P15c: Alerts & Windows desktop notifications ----

    fn emit_monitor_alerts(&self, alerts: Vec<MonitorAlert>) {
        if alerts.is_empty() {
            return;
        }
        let revision = self.monitor.alert_revision.fetch_add(1, Ordering::SeqCst) + 1;
        self.emit("monitor://alert", &json!(MonitorAlertEvent { alerts, revision }));
    }

    fn process_synced_alerts(&self, server: &ServerAsset) -> Result<()> {
        let now_ms = crate::time::now_secs() * 1000;
        let now_rfc = crate::time::now_rfc3339();
        let outcome = {
            let db = self.database()?;
            let events = db.pending_monitor_events(&server.id, now_ms - 90 * 86_400_000, now_ms + 60_000)?;
            let live_cutoff_ms = now_ms.saturating_sub(LIVE_EVENT_GRACE_MS);
            evaluate_monitor_alerts(&db, &server.id, &server.name, &events, live_cutoff_ms, &now_rfc)?
        };

        if outcome.created_or_updated.is_empty() {
            return Ok(());
        }

        let notifier = self
            .monitor
            .notifier
            .lock()
            .map(|g| Arc::clone(&*g))
            .map_err(|_| AppError::internal("monitor notifier lock unavailable"))?;

        let mut updated_alerts = outcome.created_or_updated;
        if !outcome.notifications.is_empty() {
            let mut os_failed_reason: Option<String> = None;
            let mut notified_ids = HashSet::new();
            for msg in &outcome.notifications {
                match notifier.notify(msg) {
                    Ok(()) => {
                        notified_ids.insert(msg.alert_id.clone());
                    }
                    Err(e) => {
                        os_failed_reason = Some(e);
                    }
                }
            }
            let db = self.database()?;
            for alert in &mut updated_alerts {
                if notified_ids.contains(&alert.id)
                    && let Some(updated) = db.mark_monitor_notified(&alert.id)?
                {
                    *alert = updated;
                }
            }
            let mut prefs = db.get_monitor_alert_prefs()?;
            if let Some(reason) = os_failed_reason {
                prefs.os_notifications_available = false;
                prefs.last_os_error = Some(reason);
                let _ = db.put_monitor_alert_prefs(&prefs);
            } else if !prefs.os_notifications_available || prefs.last_os_error.is_some() {
                prefs.os_notifications_available = true;
                prefs.last_os_error = None;
                let _ = db.put_monitor_alert_prefs(&prefs);
            }
        }

        self.emit_monitor_alerts(updated_alerts);
        Ok(())
    }

    pub fn list_monitor_alerts(&self, asset_id: Option<String>, limit: Option<u32>) -> Result<Vec<MonitorAlert>> {
        let db = self.database()?;
        db.list_monitor_alerts(asset_id.as_deref(), limit.unwrap_or(100) as usize)
    }

    pub fn get_monitor_alert_prefs(&self) -> Result<MonitorAlertPrefs> {
        self.database()?.get_monitor_alert_prefs()
    }

    pub fn update_monitor_alert_prefs(&self, req: UpdateMonitorAlertPrefsRequest) -> Result<MonitorAlertPrefs> {
        let db = self.database()?;
        let mut prefs = db.get_monitor_alert_prefs()?;
        if let Some(enabled) = req.enabled {
            prefs.enabled = enabled;
        }
        if let Some(notify_recovery) = req.notify_recovery {
            prefs.notify_recovery = notify_recovery;
        }
        if let Some(backfill) = req.backfill_summary_enabled {
            prefs.backfill_summary_enabled = backfill;
        }
        if let Some(cooldown) = req.cooldown_secs {
            prefs.cooldown_secs = cooldown.clamp(30, 86_400);
        }
        db.put_monitor_alert_prefs(&prefs)?;
        Ok(prefs)
    }

    pub fn acknowledge_monitor_alert(&self, alert_id: &str) -> Result<Option<MonitorAlert>> {
        self.database()?.acknowledge_monitor_alert(alert_id)
    }

    pub fn acknowledge_all_monitor_alerts(&self, asset_id: Option<String>) -> Result<u32> {
        let count = self.database()?.acknowledge_all_monitor_alerts(asset_id.as_deref())?;
        Ok(count as u32)
    }

    /// 通知点击或事件定位入口：只定位不执行任何修改。
    pub fn locate_monitor_event(&self, asset_id: String, event_id: String, observed_at_ms: i64) -> Result<()> {
        let _ = self.require_server(&asset_id)?;
        self.emit(
            "monitor://locate-event",
            &json!(MonitorLocateEvent {
                asset_id,
                event_id,
                observed_at_ms,
            }),
        );
        Ok(())
    }

    // ---- P15d: Read-only service details, watched services & bounded redacted logs ----

    pub fn inspect_server_services(&self, asset_id: &str, refresh_ssh: bool) -> Result<Vec<ServiceHealthSnapshot>> {
        let server = if refresh_ssh {
            self.require_verified_server(asset_id)?
        } else {
            self.require_server(asset_id)?
        };
        let metadata = if refresh_ssh {
            let target = self.remote_target_for_server(&server)?;
            let output = self
                .monitor_transport()?
                .run_remote(
                    &target,
                    "sh -s",
                    build_readonly_service_inspect_script().as_bytes(),
                    std::time::Duration::from_secs(15),
                )
                .map_err(|_| AppError::ipc(IpcErrorId::MonitorFailed))?;
            if output.exit_code != 0
                || !output
                    .stdout
                    .windows(b"===DOCKER_START===".len())
                    .any(|w| w == b"===DOCKER_START===")
            {
                return Err(AppError::ipc(IpcErrorId::MonitorFailed));
            }
            Some(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            None
        };
        let db = self.database()?;
        Ok(inspect_server_services(&db, &server, metadata.as_deref()))
    }

    pub fn list_watched_services(&self, asset_id: Option<String>) -> Result<Vec<WatchedServiceEntry>> {
        self.database()?.list_watched_services(asset_id.as_deref())
    }

    /// 关注服务严格独立于资源「关键服务」标记，绝不修改 `ServerAsset.services[].critical`。
    pub fn set_watched_service(&self, req: SetWatchedServiceRequest) -> Result<WatchedServiceEntry> {
        let server = self.require_server(&req.asset_id)?;
        let trimmed = req.name.trim();
        if trimmed.is_empty() || trimmed.len() > 128 {
            return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
        }
        let entry = WatchedServiceEntry {
            asset_id: server.id,
            kind: req.kind,
            name: trimmed.to_string(),
            watched: req.watched,
            updated_at: crate::time::now_rfc3339(),
        };
        self.database()?.set_watched_service(&entry)?;
        Ok(entry)
    }

    pub fn fetch_service_logs(&self, req: ServiceLogsRequest) -> Result<ServiceLogsResponse> {
        let server = self.require_verified_server(&req.asset_id)?;
        let target = self.remote_target_for_server(&server)?;
        let transport = self.monitor_transport()?;
        Ok(fetch_readonly_service_logs(transport.as_ref(), &target, &req))
    }

    pub fn update_docker_events_config(&self, req: UpdateDockerEventsConfigRequest) -> Result<ServerMonitorStatus> {
        let source = req.source.as_deref().unwrap_or("journald");
        if req.enabled && (!is_allowed_docker_events_source(source) || source != "journald") {
            return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
        }
        let _guard = self.monitor.acquire(&req.asset_id)?;
        let server = self.require_verified_server(&req.asset_id)?;
        let mut status = self.get_server_monitor(&server.id)?;
        let script = crate::monitor::lifecycle::build_docker_events_script(status.service_scope, req.enabled)
            .map_err(|_| AppError::ipc(IpcErrorId::MonitorFailed))?;
        let target = self.remote_target_for_server(&server)?;
        let output = crate::monitor::lifecycle::run_pinned_script(
            self.monitor_transport()?.as_ref(),
            &target,
            &status,
            &script,
            std::time::Duration::from_secs(25),
        )
        .map_err(|_| AppError::ipc(IpcErrorId::MonitorFailed))?;
        if output.exit_code != 0
            || String::from_utf8_lossy(&output.stdout).trim()
                != format!("CLOUDLINK_DOCKER_EVENTS={}", u8::from(req.enabled))
        {
            return Err(AppError::ipc(IpcErrorId::MonitorFailed));
        }
        status.docker_events_enabled = req.enabled;
        status.docker_events_source = req.enabled.then(|| source.to_owned());
        if let Some(caps) = &mut status.capabilities {
            use crate::model::monitor::ProbeCapabilityAvailability;
            caps.docker_events = if req.enabled {
                ProbeCapabilityAvailability::Available
            } else {
                ProbeCapabilityAvailability::Unavailable
            };
        }
        status.updated_at = crate::time::now_rfc3339();
        self.database()?.save_monitor_readback(&mut status)?;
        self.emit_monitor_changed(&status);
        Ok(status)
    }

    // ---- P15e: Website & API endpoint checks ----

    pub fn list_monitor_endpoints(&self, window_hours: Option<u32>) -> Result<Vec<EndpointOverviewItem>> {
        let now_ms = crate::time::now_secs() * 1000;
        let hours = i64::from(window_hours.unwrap_or(24).clamp(1, 24 * 90));
        let from_ms = now_ms - hours * 3_600_000;
        let db = self.database()?;
        let endpoints = db.list_monitor_endpoints()?;
        let mut out = Vec::with_capacity(endpoints.len());
        for ep in endpoints {
            out.push(build_endpoint_overview(&db, ep, from_ms, now_ms)?);
        }
        Ok(out)
    }

    pub fn save_monitor_endpoint(&self, mut req: SaveMonitorEndpointRequest) -> Result<MonitorEndpoint> {
        let name = req.name.trim();
        let url = req.url.trim();
        if name.is_empty() || name.len() > 80 || !is_valid_endpoint_url(url) || req.locations.is_empty() {
            return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
        }
        // A local observation may be shared with a single explicitly associated server.
        // A multi-server check has no implicit owner, regardless of selection order.
        if let Some(owner) = &req.asset_id {
            self.require_server(owner)?;
            if req
                .locations
                .iter()
                .filter_map(|loc| loc.asset_id.as_ref())
                .any(|id| id != owner)
            {
                req.asset_id = None;
            }
        }
        let mut ids = HashSet::new();
        for loc in &mut req.locations {
            if loc.kind == EndpointLocationKind::Local && loc.asset_id.is_none() {
                loc.asset_id.clone_from(&req.asset_id);
            }
            if loc.id.trim().is_empty()
                || !ids.insert(loc.id.clone())
                || (loc.kind == EndpointLocationKind::Probe && loc.asset_id.is_none())
            {
                return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
            }
            if let Some(id) = &loc.asset_id {
                self.require_server(id)?;
            }
        }
        let now = crate::time::now_rfc3339();
        let ep = {
            let db = self.database()?;
            let existing = req
                .id
                .as_deref()
                .map(|id| db.get_monitor_endpoint(id))
                .transpose()?
                .flatten();
            if let Some(prior) = &existing {
                for loc in &mut req.locations {
                    let same_location = prior.locations.iter().any(|old| {
                        old.id == loc.id
                            && old.kind == loc.kind
                            && old.owner(prior.asset_id.as_deref()) == loc.asset_id.as_deref()
                    });
                    // Results are keyed by location id. A new binding must never inherit the previous history.
                    if !same_location && db.endpoint_location_has_history(&prior.id, &loc.id)? {
                        loc.id = format!("loc_{}", ulid::Ulid::generate());
                    }
                }
            }
            let ep = MonitorEndpoint {
                id: existing
                    .as_ref()
                    .map(|e| e.id.clone())
                    .unwrap_or_else(|| format!("ep_{}", ulid::Ulid::generate())),
                name: name.to_string(),
                url: url.to_string(),
                asset_id: req.asset_id,
                project_id: req.project_id,
                expected_status: req.expected_status.unwrap_or(200).clamp(100, 599),
                timeout_ms: req.timeout_ms.unwrap_or(10_000).clamp(1_000, 30_000),
                interval_secs: req.interval_secs.unwrap_or(300).clamp(30, 3_600),
                locations: req.locations,
                enabled: req.enabled,
                created_at: existing.map(|e| e.created_at).unwrap_or_else(|| now.clone()),
                updated_at: now,
            };
            db.put_monitor_endpoint(&ep)?;
            ep
        };
        self.request_hub_sync();
        self.activity(
            ActivityKind::Monitor,
            ActivityMessageId::MonitorEndpointSaved,
            ep.asset_id.as_deref(),
            params! {"name" => ep.name.clone()},
            true,
        )?;
        Ok(ep)
    }

    pub fn delete_monitor_endpoint(&self, id: &str) -> Result<()> {
        let existing = {
            let db = self.database()?;
            let existing = db.get_monitor_endpoint(id)?;
            if !db.delete_monitor_endpoint(id)? {
                return Err(AppError::ipc(IpcErrorId::NotFound));
            }
            existing
        };
        self.request_hub_sync();
        if let Some(ep) = existing {
            self.activity(
                ActivityKind::Monitor,
                ActivityMessageId::MonitorEndpointDeleted,
                ep.asset_id.as_deref(),
                params! {"name" => ep.name},
                true,
            )?;
        }
        Ok(())
    }

    pub fn run_monitor_endpoint_check(&self, id: &str) -> Result<EndpointOverviewItem> {
        self.check_endpoint(id, false)
    }

    pub(super) fn check_endpoint(&self, id: &str, scheduled: bool) -> Result<EndpointOverviewItem> {
        let epoch = self.reset_epoch.load(Ordering::SeqCst);
        let _guard = self.monitor.acquire(&format!("endpoint:{id}"))?;
        let ep = {
            let db = self.database()?;
            let ep = db
                .get_monitor_endpoint(id)?
                .ok_or_else(|| AppError::ipc(IpcErrorId::NotFound))?;
            if scheduled
                && (!ep.enabled
                    || !db
                        .due_monitor_endpoints(crate::time::now_secs() * 1000)?
                        .contains(&ep.id))
            {
                return Err(AppError::ipc(IpcErrorId::MonitorBusy));
            }
            ep
        };
        let checker = self
            .monitor
            .endpoint_checker
            .lock()
            .map(|g| Arc::clone(&*g))
            .map_err(|_| AppError::internal("endpoint checker lock unavailable"))?;
        let transport = self.monitor_transport()?;

        let mut results = Vec::with_capacity(ep.locations.len());
        for loc in &ep.locations {
            if !self.monitor_active(epoch) {
                return Err(AppError::ipc(IpcErrorId::ResetIncomplete));
            }
            let res = match loc.kind {
                EndpointLocationKind::Local => checker.check_local(&ep, loc),
                EndpointLocationKind::Probe | EndpointLocationKind::Hub => {
                    if let Some(aid) = loc.asset_id.as_deref()
                        && let Ok(srv) = self.require_verified_server(aid)
                        && let Ok(target) = self.remote_target_for_server(&srv)
                    {
                        checker.check_probe_ssh(&ep, loc, transport.as_ref(), &target)
                    } else {
                        crate::model::monitor::EndpointCheckResult {
                            check_id: format!("chk_{}", ulid::Ulid::generate()),
                            endpoint_id: ep.id.clone(),
                            location_id: loc.id.clone(),
                            location_kind: loc.kind,
                            location_label: loc.label.clone(),
                            outcome: crate::model::monitor::EndpointCheckOutcome::CheckerOffline,
                            http_status: None,
                            latency_ms: None,
                            cert_expires_at: None,
                            cert_days_remaining: None,
                            error: Some("checker-server-unavailable".into()),
                            checked_at: crate::time::now_rfc3339(),
                            checked_at_ms: crate::time::now_secs() * 1000,
                        }
                    }
                }
            };
            results.push(res);
        }

        let now_ms = crate::time::now_secs() * 1000;
        let db = self.database()?;
        if !self.monitor_active(epoch) || !db.save_endpoint_checks(&ep, &results)? {
            return Err(AppError::ipc(IpcErrorId::MonitorBusy));
        }
        let overview = build_endpoint_overview(&db, ep, now_ms - 86_400_000, now_ms + 60_000)?;
        drop(db);
        self.emit("monitor://endpoint", &json!({"endpointId": id}));
        self.request_hub_sync();
        Ok(overview)
    }

    // ---- P15f: Hub monitor sync config ----

    pub fn list_monitor_hub_sync_configs(&self) -> Result<Vec<MonitorHubSyncConfig>> {
        self.database()?.list_monitor_hub_sync_configs()
    }

    pub fn set_monitor_hub_sync(&self, req: SetMonitorHubSyncRequest) -> Result<MonitorHubSyncConfig> {
        let server = self.require_server(&req.asset_id)?;
        let (status, cfg) = {
            let db = self.database()?;
            let mut status = db
                .get_server_monitor(&server.id)?
                .unwrap_or_else(|| ServerMonitorStatus::disabled(&server.id, crate::time::now_rfc3339()));
            status.hub_sync_enabled = req.enabled;
            status.updated_at = crate::time::now_rfc3339();
            let cfg = db.set_monitor_sharing(&status)?;
            (status, cfg)
        };
        self.emit_monitor_changed(&status);
        self.request_hub_sync();
        self.activity(
            ActivityKind::Monitor,
            ActivityMessageId::MonitorHubSyncUpdated,
            Some(&server.id),
            params! {"name" => server.name},
            true,
        )?;
        Ok(cfg)
    }

    // ---- P15g: Cloud instance deduplication & event-to-knowledge links ----

    pub fn list_monitor_cloud_links(&self) -> Result<Vec<MonitorCloudLink>> {
        self.database()?.list_monitor_cloud_links()
    }

    pub fn confirm_monitor_cloud_link(&self, req: ConfirmCloudLinkRequest) -> Result<MonitorCloudLink> {
        let server = self.require_server(&req.asset_id)?;
        let link = {
            let db = self.database()?;
            let cli_asset = db.require_asset(&req.cli_asset_id)?;
            let Asset::Cli(cli) = cli_asset else {
                return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
            };
            let link =
                MonitorCloudLink::from_catalog(&cli, &server.id, req.instance_id.trim(), crate::time::now_rfc3339())
                    .ok_or_else(|| AppError::ipc(IpcErrorId::SettingsInvalid))?;
            db.put_monitor_cloud_link(&link)?;
            link
        };
        self.request_hub_sync();
        self.activity(
            ActivityKind::Monitor,
            ActivityMessageId::MonitorCloudLinked,
            Some(&server.id),
            params! {"name" => server.name, "instance" => link.instance_name.clone()},
            true,
        )?;
        Ok(link)
    }

    pub fn remove_monitor_cloud_link(&self, asset_id: &str) -> Result<()> {
        let server = self.require_server(asset_id)?;
        {
            let db = self.database()?;
            let _ = db.delete_monitor_cloud_link(&server.id)?;
        }
        self.request_hub_sync();
        self.activity(
            ActivityKind::Monitor,
            ActivityMessageId::MonitorCloudUnlinked,
            Some(&server.id),
            params! {"name" => server.name},
            true,
        )?;
        Ok(())
    }

    /// 定位事件前后窗口内的操作记录数量及与该服务器相关的共享 Wiki 知识页面（只读，绝不自动写入 Wiki）。
    pub fn get_monitor_event_context(
        &self,
        asset_id: &str,
        event_id: &str,
        observed_at_ms: i64,
    ) -> Result<MonitorEventRelatedContext> {
        let server = self.require_server(asset_id)?;
        let window_from_ms = observed_at_ms.saturating_sub(30 * 60_000);
        let window_to_ms = observed_at_ms.saturating_add(30 * 60_000);
        let db = self.database()?;
        let operations_count = db.count_asset_operations(&server.id, window_from_ms, window_to_ms)?;

        // Gather related project IDs for this server so project-scoped Wiki entries are discoverable too
        let related_project_ids: HashSet<String> = db
            .list_projects()?
            .into_iter()
            .filter(|p| p.links.iter().any(|l| l.asset_id == server.id))
            .map(|p| p.id)
            .collect();

        let related_memories: Vec<MonitorEventRelatedMemory> = db
            .list_memory_entries()?
            .into_iter()
            .filter(|m| {
                m.status != MemoryStatus::Archived
                    && (m.asset_id.as_deref() == Some(server.id.as_str())
                        || m.asset_ids.iter().any(|id| id == &server.id)
                        || m.project_id
                            .as_ref()
                            .is_some_and(|pid| related_project_ids.contains(pid)))
            })
            .take(8)
            .map(|m| MonitorEventRelatedMemory {
                id: m.id,
                title: m.title,
                scope: m.scope.as_str().to_string(),
                updated_at: m.updated_at,
            })
            .collect();

        Ok(MonitorEventRelatedContext {
            asset_id: server.id,
            event_id: event_id.to_string(),
            window_from_ms,
            window_to_ms,
            operations_count,
            related_memories,
        })
    }
}
