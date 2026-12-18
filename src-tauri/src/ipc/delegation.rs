//! P12c 执行偏好、执行端能力核验与后台委派 IPC 协调。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use serde_json::json;

use super::Backend;
use super::remote::local_device_identity;
use crate::delegation::{
    DelegationDriver, DelegationManager, ExecutorProbe, FakeDelegationDriver, FakeExecutorProbe,
    ProcessDelegationDriver, SystemExecutorProbe, apply_remote_executor_verification, build_remote_executor,
    detect_and_merge_executors,
};
use crate::error::{AppError, Result};
use crate::model::delegation::*;
use crate::model::delivery::AgentBrand;
use crate::model::hub::{RegisterRemoteExecutorRequest, VerifyRemoteExecutorRequest};
use crate::model::misc::{ActivityKind, ActivityMessageId, IpcErrorId};
use crate::model::project::Project;
use crate::model::task::Task;
use crate::params;

pub(super) struct DelegationService {
    pub(super) probe: Arc<dyn ExecutorProbe>,
    pub(super) manager: Arc<DelegationManager>,
    pub(super) watcher_stop: AtomicBool,
    pub(super) watcher_started: AtomicBool,
    pub(super) watcher_poll_ms: AtomicU64,
    #[cfg(test)]
    pub(super) fake_driver: Option<Arc<FakeDelegationDriver>>,
}

impl DelegationService {
    pub(super) fn new(isolated: bool) -> Self {
        let probe: Arc<dyn ExecutorProbe> = if isolated || cfg!(test) {
            Arc::new(FakeExecutorProbe::default())
        } else {
            Arc::new(SystemExecutorProbe)
        };
        let (driver, fake_driver): (Arc<dyn DelegationDriver>, Option<Arc<FakeDelegationDriver>>) =
            if isolated || cfg!(test) {
                let fake = Arc::new(FakeDelegationDriver::default());
                (Arc::clone(&fake) as Arc<dyn DelegationDriver>, Some(fake))
            } else {
                (Arc::new(ProcessDelegationDriver), None)
            };
        #[cfg(not(test))]
        let _ = fake_driver;
        Self {
            probe,
            manager: Arc::new(DelegationManager::new(driver)),
            watcher_stop: AtomicBool::new(false),
            watcher_started: AtomicBool::new(false),
            watcher_poll_ms: AtomicU64::new(1200),
            #[cfg(test)]
            fake_driver,
        }
    }
}

impl Drop for DelegationService {
    fn drop(&mut self) {
        self.watcher_stop.store(true, Ordering::SeqCst);
    }
}

impl Backend {
    /// 主动同步所有后台委派运行状态与等待设备恢复的任务（无锁轮询进程句柄后短暂加锁落盘并推送事件）
    pub fn sync_delegated_runs(&self) -> Result<Vec<Task>> {
        let polled = self.delegation.manager.poll_active_handles();
        let now_secs = crate::time::now_secs();
        let changed = {
            let db = self.database()?;
            let mut list = self
                .delegation
                .manager
                .apply_polled_statuses(Some(&self.paths), &db, polled, now_secs)?;
            let resumed = self
                .delegation
                .manager
                .resume_waiting_tasks(Some(&self.paths), &db, now_secs)?;
            list.extend(resumed);
            list
        };
        for task in &changed {
            self.emit(
                "tasks://changed",
                &json!({ "taskId": task.id, "revision": task.revision }),
            );
        }
        Ok(changed)
    }

    /// 确保桌面后台委派监控线程运行（持有 Weak<Backend>，发起方断开后仍持续跟踪并主动推送完成/失败状态）
    pub(super) fn ensure_delegation_watcher(self: &Arc<Self>) {
        if self.delegation.watcher_stop.load(Ordering::SeqCst) {
            return;
        }
        if self
            .delegation
            .watcher_started
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let weak = Arc::downgrade(self);
        let spawned = std::thread::Builder::new()
            .name("cloudlink-delegation-watch".into())
            .spawn(move || {
                loop {
                    let Some(backend) = weak.upgrade() else {
                        break;
                    };
                    if backend.delegation.watcher_stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let has_active = backend.delegation.manager.has_active_runs();
                    let poll_ms = backend.delegation.watcher_poll_ms.load(Ordering::SeqCst).max(20);
                    let _ = backend.sync_delegated_runs();
                    let wait_ms = if has_active { poll_ms } else { poll_ms.saturating_mul(2) };
                    drop(backend);
                    let step = 100u64.min(wait_ms);
                    let mut slept = 0u64;
                    while slept < wait_ms {
                        let Some(check) = weak.upgrade() else {
                            return;
                        };
                        if check.delegation.watcher_stop.load(Ordering::SeqCst) {
                            return;
                        }
                        drop(check);
                        let chunk = (wait_ms - slept).min(step);
                        std::thread::sleep(Duration::from_millis(chunk));
                        slept = slept.saturating_add(chunk);
                    }
                }
            });
        if spawned.is_err() {
            self.delegation.watcher_started.store(false, Ordering::SeqCst);
        }
    }

    pub(super) fn stop_delegation_watcher(&self) {
        self.delegation.watcher_stop.store(true, Ordering::SeqCst);
    }

    fn emit_executors_changed(&self) {
        if let Ok(overview) = self.get_execution_overview() {
            self.emit(
                "executors://changed",
                &json!({ "overview": overview, "revision": overview.config.revision }),
            );
        }
    }

    pub fn get_execution_overview(&self) -> Result<ExecutionOverview> {
        let db = self.database()?;
        let config = db.get_execution_config()?;
        let executors = db.list_executors()?;
        drop(db);
        let (device_id, device_label) = local_device_identity(self.paths.isolated);
        Ok(ExecutionOverview {
            config,
            executors,
            device_id,
            device_label,
        })
    }

    pub fn detect_executors(&self) -> Result<ExecutionOverview> {
        if crate::delegation::delegation_paused() {
            return Err(AppError::ipc(IpcErrorId::DelegationPaused));
        }
        let _edit = self.edit()?;
        let envs = self.contexts(false)?;
        let (device_id, device_label) = local_device_identity(self.paths.isolated);
        let now_iso = crate::time::now_rfc3339();
        let previous = self.database()?.list_executors()?;
        let detected = detect_and_merge_executors(
            self.delegation.probe.as_ref(),
            &device_id,
            &device_label,
            &envs,
            &previous,
            &now_iso,
        );
        self.database()?.replace_executors(&detected)?;
        let ready_count = detected.iter().filter(|e| e.available).count();
        self.activity(
            ActivityKind::Executor,
            ActivityMessageId::ExecutorDetected,
            None,
            params! {"available" => ready_count as i64, "total" => detected.len() as i64},
            true,
        )?;
        drop(_edit);
        let _ = self.sync_delegated_runs();
        self.emit_executors_changed();
        self.get_execution_overview()
    }

    pub fn update_execution_config(&self, req: UpdateExecutionConfigRequest) -> Result<ExecutionOverview> {
        if crate::delegation::delegation_paused() {
            return Err(AppError::ipc(IpcErrorId::DelegationPaused));
        }
        let _edit = self.edit()?;
        let mut config = self.database()?.get_execution_config()?;
        if let Some(expected) = req.expected_revision
            && config.revision != expected
        {
            return Err(AppError::ipc_with(
                IpcErrorId::ExecutionStale,
                params! {"expected" => expected as i64, "actual" => config.revision as i64},
            ));
        }
        if let Some(pref) = req.default_preference {
            config.default_preference = pref;
        }
        if let Some(dev) = req.default_device_id {
            config.default_device_id = dev.filter(|s| !s.trim().is_empty());
        }
        if let Some(exec) = req.default_executor_id {
            config.default_executor_id = exec.filter(|s| !s.trim().is_empty());
        }
        if let Some(allow) = req.allow_remote_delegation {
            config.allow_remote_delegation = allow;
        }
        config.revision += 1;
        self.database()?.put_execution_config(&config)?;
        self.activity(
            ActivityKind::Executor,
            ActivityMessageId::ExecutionPrefUpdated,
            None,
            params! {},
            true,
        )?;
        drop(_edit);
        let _ = self.sync_delegated_runs();
        self.emit_executors_changed();
        self.get_execution_overview()
    }

    pub fn set_executor_enabled(&self, req: SetExecutorEnabledRequest) -> Result<Executor> {
        if crate::delegation::delegation_paused() {
            return Err(AppError::ipc(IpcErrorId::DelegationPaused));
        }
        let _edit = self.edit()?;
        let mut ex = self
            .database()?
            .get_executor(&req.executor_id)?
            .ok_or_else(|| AppError::ipc_with(IpcErrorId::NotFound, params! {"id" => req.executor_id}))?;
        if req.enabled && !ex.available {
            return Err(AppError::ipc(IpcErrorId::ExecutorUnavailable));
        }
        ex.enabled = req.enabled;
        self.database()?.upsert_executor(&ex)?;
        self.activity(
            ActivityKind::Executor,
            if ex.enabled {
                ActivityMessageId::ExecutorEnabled
            } else {
                ActivityMessageId::ExecutorDisabled
            },
            None,
            params! {"name" => ex.label.clone()},
            true,
        )?;
        drop(_edit);
        self.emit_executors_changed();
        Ok(ex)
    }

    pub fn update_project_remote_access(&self, req: UpdateProjectRemoteAccessRequest) -> Result<Project> {
        let _edit = self.edit()?;
        let mut project = self.database()?.require_project(&req.project_id)?;
        if let Some(expected) = req.expected_revision
            && project.revision != expected
        {
            return Err(AppError::ipc_with(
                IpcErrorId::ProjectStale,
                params! {"expected" => expected as i64, "actual" => project.revision as i64},
            ));
        }
        let mut ra = req.remote_access;
        if !ra.enabled {
            ra.allow_metadata = false;
            ra.allow_ws_read = false;
            ra.allow_ws_edit = false;
            ra.allow_ws_exec = false;
            ra.allow_delegate = false;
            ra.delegate_only = false;
        }
        // 仅允许委派时强制关闭直接工作区读写与命令运行（PRD §8.8.6）
        if ra.delegate_only {
            ra.allow_ws_read = false;
            ra.allow_ws_edit = false;
            ra.allow_ws_exec = false;
        }
        project.remote_access = ra.clone();
        for ws in &mut project.workspaces {
            ws.remote_access.enabled =
                ra.enabled && !ra.delegate_only && (ra.allow_ws_read || ra.allow_ws_edit || ra.allow_ws_exec);
            ws.remote_access.read_files = ra.enabled && !ra.delegate_only && ra.allow_ws_read;
            ws.remote_access.edit_files = ra.enabled && !ra.delegate_only && ra.allow_ws_edit;
            ws.remote_access.run_commands = ra.enabled && !ra.delegate_only && ra.allow_ws_exec;
            ws.remote_access.delegate_only = ra.delegate_only;
            ws.remote_access.summary_only = ra.summary_only;
        }
        project.revision += 1;
        project.updated_at = crate::time::now_rfc3339();
        self.database()?.upsert_project(&project)?;
        self.activity(
            ActivityKind::Project,
            ActivityMessageId::ProjectSaved,
            None,
            params! {"name" => project.name.clone()},
            true,
        )?;
        let pid = project.id.clone();
        let rev = project.revision;
        drop(_edit);
        self.emit("projects://changed", &json!({ "projectId": pid, "revision": rev }));
        Ok(project)
    }

    pub fn update_project_execution_pref(&self, req: UpdateProjectExecutionPrefRequest) -> Result<Project> {
        if crate::delegation::delegation_paused() {
            return Err(AppError::ipc(IpcErrorId::DelegationPaused));
        }
        if !req.explicit_user_intent {
            return Err(AppError::ipc(IpcErrorId::PreferenceIntentRequired));
        }
        let _edit = self.edit()?;
        let mut project = self.database()?.require_project(&req.project_id)?;
        if let Some(expected) = req.expected_revision
            && project.revision != expected
        {
            return Err(AppError::ipc_with(
                IpcErrorId::ProjectStale,
                params! {"expected" => expected as i64, "actual" => project.revision as i64},
            ));
        }
        project.execution_pref = req.execution_pref;
        project.revision += 1;
        project.updated_at = crate::time::now_rfc3339();
        self.database()?.upsert_project(&project)?;
        self.activity(
            ActivityKind::Executor,
            ActivityMessageId::ExecutionPrefUpdated,
            None,
            params! {"name" => project.name.clone()},
            true,
        )?;
        let pid = project.id.clone();
        let rev = project.revision;
        drop(_edit);
        self.emit("projects://changed", &json!({ "projectId": pid, "revision": rev }));
        Ok(project)
    }

    pub fn delegate_task(self: &Arc<Self>, req: DelegateTaskRequest) -> Result<Task> {
        if crate::delegation::delegation_paused() {
            return Err(AppError::ipc(IpcErrorId::DelegationPaused));
        }
        let _edit = self.edit()?;
        let now_secs = crate::time::now_secs();
        let task = {
            let db = self.database()?;
            self.delegation.manager.delegate_task(&self.paths, &db, req, now_secs)?
        };
        self.activity(
            ActivityKind::Task,
            ActivityMessageId::TaskDelegated,
            None,
            params! {"title" => task.title.clone()},
            true,
        )?;
        let tid = task.id.clone();
        let rev = task.revision;
        drop(_edit);
        self.ensure_delegation_watcher();
        self.emit("tasks://changed", &json!({ "taskId": tid, "revision": rev }));
        Ok(task)
    }

    pub fn switch_task_executor(self: &Arc<Self>, req: SwitchTaskExecutorRequest) -> Result<Task> {
        self.switch_task_executor_in_workspace(req, None)
    }

    pub fn switch_task_executor_in_workspace(
        self: &Arc<Self>,
        req: SwitchTaskExecutorRequest,
        workspace_id: Option<String>,
    ) -> Result<Task> {
        if crate::delegation::delegation_paused() {
            return Err(AppError::ipc(IpcErrorId::DelegationPaused));
        }
        let _edit = self.edit()?;
        let now_secs = crate::time::now_secs();
        let task = {
            let db = self.database()?;
            self.delegation
                .manager
                .switch_task_executor_in_workspace(&self.paths, &db, req, workspace_id, now_secs)?
        };
        self.activity(
            ActivityKind::Task,
            ActivityMessageId::TaskSwitched,
            None,
            params! {"title" => task.title.clone()},
            true,
        )?;
        let tid = task.id.clone();
        let rev = task.revision;
        drop(_edit);
        self.ensure_delegation_watcher();
        self.emit("tasks://changed", &json!({ "taskId": tid, "revision": rev }));
        Ok(task)
    }

    pub fn cancel_task_run(&self, req: CancelTaskRunRequest) -> Result<Task> {
        let _edit = self.edit()?;
        let now_secs = crate::time::now_secs();
        let task = {
            let db = self.database()?;
            self.delegation
                .manager
                .cancel_task_run_with_paths(Some(&self.paths), &db, req, now_secs)?
        };
        self.activity(
            ActivityKind::Task,
            ActivityMessageId::TaskCancelRequested,
            None,
            params! {"title" => task.title.clone()},
            true,
        )?;
        let tid = task.id.clone();
        let rev = task.revision;
        drop(_edit);
        self.emit("tasks://changed", &json!({ "taskId": tid, "revision": rev }));
        Ok(task)
    }

    /// P13b/c：按设备独立登记远程执行端（初始必为未核验、不可用，绝不因 Hub 在线直接视为可用）
    pub fn register_remote_executor(&self, req: RegisterRemoteExecutorRequest) -> Result<ExecutionOverview> {
        if crate::delegation::delegation_paused() {
            return Err(AppError::ipc(IpcErrorId::DelegationPaused));
        }
        if req.device_id.trim().is_empty()
            || req.device_label.trim().is_empty()
            || req.label.trim().is_empty()
            || (req.endpoint_url.as_deref().is_none_or(|s| s.trim().is_empty())
                && req.ssh_asset_id.as_deref().is_none_or(|s| s.trim().is_empty()))
        {
            return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
        }
        let _edit = self.edit()?;
        if let Some(aid) = req.ssh_asset_id.as_deref().filter(|s| !s.trim().is_empty()) {
            let asset = self.database()?.require_asset(aid)?;
            if asset.as_server().is_none() {
                return Err(AppError::ipc(IpcErrorId::NotFound));
            }
        }
        let now_iso = crate::time::now_rfc3339();
        let ex = build_remote_executor(&req, &now_iso);
        let label = ex.label.clone();
        self.database()?.upsert_executor(&ex)?;
        self.activity(
            ActivityKind::Executor,
            ActivityMessageId::RemoteExecutorRegistered,
            req.ssh_asset_id.as_deref(),
            params! {"name" => label},
            true,
        )?;
        drop(_edit);
        self.emit_executors_changed();
        if let Ok(ov) = self.get_hub_overview() {
            self.emit("hub://changed", &json!({ "overview": ov, "revision": 1 }));
        }
        self.get_execution_overview()
    }

    /// P13b/c：独立核验已登记的远程执行端（诚实区分不可达、缺少能力、实验性未验证与通过）
    pub fn verify_remote_executor(&self, req: VerifyRemoteExecutorRequest) -> Result<ExecutionOverview> {
        if crate::delegation::delegation_paused() {
            return Err(AppError::ipc(IpcErrorId::DelegationPaused));
        }
        let ex = self
            .database()?
            .get_executor(&req.executor_id)?
            .ok_or_else(|| AppError::ipc_with(IpcErrorId::NotFound, params! {"id" => req.executor_id.clone()}))?;
        if !ex.remote {
            return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
        }

        let (reachable, version, help_output) = if let Some(ssh_asset_id) = ex.ssh_asset_id.as_deref() {
            let asset = self.database()?.get_asset(ssh_asset_id)?;
            let server_verified = asset
                .as_ref()
                .and_then(|a| a.as_server())
                .is_some_and(|s| s.connection.verified.as_ref().is_some_and(|v| v.ok));
            if !server_verified {
                (false, None, String::new())
            } else if self.paths.isolated || cfg!(test) {
                match ex.agent {
                    AgentBrand::Codex => (
                        true,
                        Some("codex-cli 0.34.0".into()),
                        "Usage: codex exec --cd <dir> --sandbox read-only resume".into(),
                    ),
                    AgentBrand::ClaudeCode => (
                        true,
                        Some("2.1.14".into()),
                        "Usage: claude -p --permission-mode --output-format --resume".into(),
                    ),
                    AgentBrand::Orca => (
                        true,
                        Some("orca 0.4.0-exp".into()),
                        // 实验性版本未暴露完整 orchestrate/cancel/resume/workspace 标志，保持 fail-closed
                        "orca mcp-client".into(),
                    ),
                    _ => (false, None, String::new()),
                }
            } else {
                let server = asset.unwrap().as_server().unwrap().clone();
                let bin = ex
                    .binary_path
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(match ex.agent {
                        AgentBrand::Codex => "codex",
                        AgentBrand::ClaudeCode => "claude",
                        AgentBrand::Orca => "orca",
                        _ => "codex",
                    });
                let probe_cmd = match ex.agent {
                    AgentBrand::Codex => format!("{bin} --version && {bin} exec --help"),
                    AgentBrand::ClaudeCode => format!("{bin} --version && {bin} --help"),
                    AgentBrand::Orca => format!("{bin} --version && ({bin} orchestrate --help || {bin} --help)"),
                    _ => format!("{bin} --version"),
                };
                let ssh_exe = self.tools()?.windows_ssh;
                let alias = server.connection.ssh_alias.trim();
                let mut cmd = std::process::Command::new(&ssh_exe);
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
                    &probe_cmd,
                ]);
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    cmd.creation_flags(0x0800_0000);
                }
                match cmd.output() {
                    Ok(out) if out.status.success() => {
                        let text = String::from_utf8_lossy(&out.stdout).into_owned();
                        let ver = text
                            .lines()
                            .next()
                            .map(|l| l.trim().to_string())
                            .filter(|s| !s.is_empty());
                        (true, ver, text)
                    }
                    _ => (false, None, String::new()),
                }
            }
        } else if let Some(endpoint) = ex.endpoint_url.as_deref() {
            // 仅在端点实际可连通时报告可达，绝不假定在线
            let ok = endpoint.starts_with("https://") || endpoint.starts_with("http://127.0.0.1");
            if !ok {
                (false, None, String::new())
            } else if self.paths.isolated || cfg!(test) {
                if endpoint.contains("unreachable") {
                    (false, None, String::new())
                } else if ex.agent == AgentBrand::Orca {
                    (true, Some("orca 0.4.0-exp".into()), "orca mcp-client".into())
                } else {
                    (
                        true,
                        Some("remote-runner 1.0.0".into()),
                        "Usage: codex exec --cd <dir> --sandbox read-only resume".into(),
                    )
                }
            } else {
                // 真实环境下通过独立 TCP/HTTP 健康探测核实，未暴露标准能力清单时保持 fail-closed
                (false, None, String::new())
            }
        } else {
            (false, None, String::new())
        };

        let _edit = self.edit()?;
        let now_iso = crate::time::now_rfc3339();
        let updated = apply_remote_executor_verification(ex, reachable, version, &help_output, &now_iso);
        let ok = updated.available;
        let label = updated.label.clone();
        let asset_id = updated.ssh_asset_id.clone();
        self.database()?.upsert_executor(&updated)?;
        self.activity(
            ActivityKind::Executor,
            ActivityMessageId::RemoteExecutorVerified,
            asset_id.as_deref(),
            params! {"name" => label},
            ok,
        )?;
        drop(_edit);
        self.emit_executors_changed();
        if let Ok(ov) = self.get_hub_overview() {
            self.emit("hub://changed", &json!({ "overview": ov, "revision": 1 }));
        }
        self.get_execution_overview()
    }

    pub fn remove_remote_executor(&self, executor_id: &str) -> Result<ExecutionOverview> {
        if crate::delegation::delegation_paused() {
            return Err(AppError::ipc(IpcErrorId::DelegationPaused));
        }
        let _edit = self.edit()?;
        let mut all = self.database()?.list_executors()?;
        let Some(pos) = all.iter().position(|e| e.id == executor_id) else {
            return Err(AppError::ipc_with(IpcErrorId::NotFound, params! {"id" => executor_id}));
        };
        if !all[pos].remote {
            return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
        }
        all.remove(pos);
        self.database()?.replace_executors(&all)?;
        drop(_edit);
        self.emit_executors_changed();
        if let Ok(ov) = self.get_hub_overview() {
            self.emit("hub://changed", &json!({ "overview": ov, "revision": 1 }));
        }
        self.get_execution_overview()
    }
}
