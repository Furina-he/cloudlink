//! P12c 执行偏好、执行端能力核验与后台委派 IPC 协调。

use std::sync::Arc;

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
}

impl DelegationService {
    pub(super) fn new(isolated: bool) -> Self {
        let probe: Arc<dyn ExecutorProbe> = if isolated || cfg!(test) {
            Arc::new(FakeExecutorProbe::default())
        } else {
            Arc::new(SystemExecutorProbe)
        };
        let driver: Arc<dyn DelegationDriver> = if isolated || cfg!(test) {
            Arc::new(FakeDelegationDriver::default())
        } else {
            Arc::new(ProcessDelegationDriver)
        };
        Self {
            probe,
            manager: Arc::new(DelegationManager::new(driver)),
        }
    }
}

impl Backend {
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

    pub fn delegate_task(&self, req: DelegateTaskRequest) -> Result<Task> {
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
        self.emit("tasks://changed", &json!({ "taskId": tid, "revision": rev }));
        Ok(task)
    }

    pub fn switch_task_executor(&self, req: SwitchTaskExecutorRequest) -> Result<Task> {
        let _edit = self.edit()?;
        let now_secs = crate::time::now_secs();
        let task = {
            let db = self.database()?;
            self.delegation
                .manager
                .switch_task_executor(&self.paths, &db, req, now_secs)?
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
        self.emit("tasks://changed", &json!({ "taskId": tid, "revision": rev }));
        Ok(task)
    }

    pub fn cancel_task_run(&self, req: CancelTaskRunRequest) -> Result<Task> {
        let _edit = self.edit()?;
        let now_secs = crate::time::now_secs();
        let task = {
            let db = self.database()?;
            self.delegation.manager.cancel_task_run(&db, req, now_secs)?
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
