//! P12c 执行偏好、执行端能力核验与后台委派 IPC 协调。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use serde_json::json;

use super::Backend;
use super::remote::local_device_identity;
use crate::delegation::{
    DelegationDriver, DelegationManager, ExecutorProbe, FakeDelegationDriver, FakeExecutorProbe,
    ProcessDelegationDriver, SystemExecutorProbe, detect_and_merge_executors,
};
use crate::error::{AppError, Result};
use crate::model::delegation::*;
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
}
