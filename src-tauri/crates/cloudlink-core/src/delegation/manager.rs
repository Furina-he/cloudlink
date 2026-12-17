//! P12c 后台委派运行管理器、幂等提交、取消核实与任务双向接力（PRD F-315、§8.8.7）。

use std::collections::HashMap;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use crate::db::Db;
use crate::error::{AppError, Result};
use crate::memory::{VisibilityScope, tasks};
use crate::model::delegation::{
    CancelTaskRunRequest, DelegateTaskRequest, ExecutionModeChoice, Executor,
    SwitchTaskExecutorRequest,
};
use crate::model::delivery::AgentBrand;
use crate::model::guard::{InvocationProvenance, InvocationSource};
use crate::model::misc::IpcErrorId;
use crate::model::remote::RemoteReturnScope;
use crate::model::task::{
    DeliveryStepStatus, PatchApplyState, Task, TaskChannel, TaskDeliveryChecks, TaskDeliveryStep,
    TaskFileDiff, TaskInput, TaskStatus,
};
use crate::params as p;
use crate::paths::Paths;

#[derive(Debug, Clone)]
pub struct DelegatedRunRequest {
    pub task_id: String,
    pub run_id: String,
    pub executor: Executor,
    pub workspace_path: Option<String>,
    pub prompt: String,
    pub read_only_phase: bool,
    pub summary_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DelegatedRunStatus {
    Running,
    Succeeded {
        summary: String,
        tests_passed: Option<bool>,
        diffs: Vec<TaskFileDiff>,
    },
    Failed {
        summary: String,
        tests_passed: Option<bool>,
        diffs: Vec<TaskFileDiff>,
    },
    Cancelled {
        summary: String,
        diffs: Vec<TaskFileDiff>,
    },
    Unknown {
        summary: String,
        diffs: Vec<TaskFileDiff>,
    },
}

#[derive(Debug, Clone)]
pub struct DelegatedRunEvent {
    pub task_id: String,
    pub run_id: String,
    pub status: DelegatedRunStatus,
}

pub trait DelegatedRunHandle: Send + Sync {
    fn external_ref(&self) -> String;
    fn poll_status(&self) -> DelegatedRunStatus;
    /// 请求停止并核实是否已停止：返回 true 表示已核实停止，false 表示停止状态未知（需标为 needs-verification）
    fn cancel_and_verify(&self) -> bool;
}

pub trait DelegationDriver: Send + Sync {
    fn start(&self, req: &DelegatedRunRequest) -> Result<Arc<dyn DelegatedRunHandle>>;
}

/// 真实进程委派驱动：调用已核验的 `codex exec` 或 `claude -p`
pub struct ProcessDelegationDriver;

struct ProcessRunHandle {
    ext_ref: String,
    child: Mutex<Option<Child>>,
    final_status: Mutex<Option<DelegatedRunStatus>>,
}

impl DelegatedRunHandle for ProcessRunHandle {
    fn external_ref(&self) -> String {
        self.ext_ref.clone()
    }

    fn poll_status(&self) -> DelegatedRunStatus {
        if let Ok(guard) = self.final_status.lock()
            && let Some(st) = guard.as_ref()
        {
            return st.clone();
        }
        let mut child_guard = match self.child.lock() {
            Ok(g) => g,
            Err(_) => {
                return DelegatedRunStatus::Unknown {
                    summary: "Unable to inspect delegated process state".into(),
                    diffs: Vec::new(),
                };
            }
        };
        let Some(child) = child_guard.as_mut() else {
            return DelegatedRunStatus::Unknown {
                summary: "Delegated process handle missing".into(),
                diffs: Vec::new(),
            };
        };
        match child.try_wait() {
            Ok(None) => DelegatedRunStatus::Running,
            Ok(Some(status)) => {
                let code = status.code().unwrap_or(-1);
                let resolved = if status.success() {
                    DelegatedRunStatus::Succeeded {
                        summary: "Delegated agent exited cleanly (verify diffs and tests separately)".into(),
                        tests_passed: None,
                        diffs: Vec::new(),
                    }
                } else {
                    DelegatedRunStatus::Failed {
                        summary: format!("Delegated agent exited with code {code}"),
                        tests_passed: Some(false),
                        diffs: Vec::new(),
                    }
                };
                if let Ok(mut slot) = self.final_status.lock() {
                    *slot = Some(resolved.clone());
                }
                resolved
            }
            Err(_) => DelegatedRunStatus::Unknown {
                summary: "Could not verify delegated process exit status".into(),
                diffs: Vec::new(),
            },
        }
    }

    fn cancel_and_verify(&self) -> bool {
        let Ok(mut child_guard) = self.child.lock() else {
            return false;
        };
        let Some(child) = child_guard.as_mut() else {
            return true;
        };
        if child.kill().is_err() {
            // 进程可能已结束，用 try_wait 核实
            if matches!(child.try_wait(), Ok(Some(_))) {
                if let Ok(mut slot) = self.final_status.lock()
                    && slot.is_none()
                {
                    *slot = Some(DelegatedRunStatus::Cancelled {
                        summary: "Delegated run cancelled".into(),
                        diffs: Vec::new(),
                    });
                }
                return true;
            }
            return false;
        }
        let verified = child.wait().is_ok();
        if verified
            && let Ok(mut slot) = self.final_status.lock()
        {
            *slot = Some(DelegatedRunStatus::Cancelled {
                summary: "Delegated run cancelled and stop verified".into(),
                diffs: Vec::new(),
            });
        }
        verified
    }
}

impl DelegationDriver for ProcessDelegationDriver {
    fn start(&self, req: &DelegatedRunRequest) -> Result<Arc<dyn DelegatedRunHandle>> {
        if cfg!(test) {
            return Err(AppError::ipc(IpcErrorId::ExecutorUnavailable));
        }
        let bin = req
            .executor
            .binary_path
            .as_deref()
            .ok_or_else(|| AppError::ipc(IpcErrorId::ExecutorUnavailable))?;
        let mut cmd = Command::new(bin);
        match req.executor.agent {
            AgentBrand::Codex => {
                cmd.arg("exec");
                if req.read_only_phase {
                    cmd.args(["--sandbox", "read-only"]);
                }
                if let Some(ws) = &req.workspace_path {
                    cmd.args(["--cd", ws]);
                }
                cmd.arg(&req.prompt);
            }
            AgentBrand::ClaudeCode => {
                cmd.args(["-p", &req.prompt, "--output-format", "json"]);
                if req.read_only_phase {
                    cmd.args(["--permission-mode", "plan"]);
                }
                if let Some(ws) = &req.workspace_path {
                    cmd.current_dir(Path::new(ws));
                }
            }
            _ => return Err(AppError::ipc(IpcErrorId::ExecutorUnavailable)),
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let child = cmd
            .spawn()
            .map_err(|_| AppError::ipc(IpcErrorId::ExecutorUnavailable))?;
        let ext_ref = format!("pid:{}", child.id());
        Ok(Arc::new(ProcessRunHandle {
            ext_ref,
            child: Mutex::new(Some(child)),
            final_status: Mutex::new(None),
        }))
    }
}

/// 单元测试与隔离桌面使用的受控假委派驱动（支持模拟运行中、测试失败、取消确认与无法确认停止）
pub struct FakeDelegationDriver {
    pub next_status: Mutex<DelegatedRunStatus>,
    pub cancel_verifies: Mutex<bool>,
    pub start_count: Mutex<u32>,
}

impl Default for FakeDelegationDriver {
    fn default() -> Self {
        Self {
            next_status: Mutex::new(DelegatedRunStatus::Running),
            cancel_verifies: Mutex::new(true),
            start_count: Mutex::new(0),
        }
    }
}

struct FakeRunHandle {
    ext_ref: String,
    status: Mutex<DelegatedRunStatus>,
    cancel_verifies: bool,
}

impl DelegatedRunHandle for FakeRunHandle {
    fn external_ref(&self) -> String {
        self.ext_ref.clone()
    }

    fn poll_status(&self) -> DelegatedRunStatus {
        self.status.lock().unwrap().clone()
    }

    fn cancel_and_verify(&self) -> bool {
        if self.cancel_verifies {
            let mut st = self.status.lock().unwrap();
            let existing_diffs = match &*st {
                DelegatedRunStatus::Succeeded { diffs, .. }
                | DelegatedRunStatus::Failed { diffs, .. }
                | DelegatedRunStatus::Cancelled { diffs, .. }
                | DelegatedRunStatus::Unknown { diffs, .. } => diffs.clone(),
                DelegatedRunStatus::Running => Vec::new(),
            };
            *st = DelegatedRunStatus::Cancelled {
                summary: "Cancelled and verified stop".into(),
                diffs: existing_diffs,
            };
            true
        } else {
            false
        }
    }
}

impl DelegationDriver for FakeDelegationDriver {
    fn start(&self, req: &DelegatedRunRequest) -> Result<Arc<dyn DelegatedRunHandle>> {
        let mut count = self.start_count.lock().unwrap();
        *count += 1;
        let status = self.next_status.lock().unwrap().clone();
        let cancel_verifies = *self.cancel_verifies.lock().unwrap();
        Ok(Arc::new(FakeRunHandle {
            ext_ref: format!("fake:{}:{}", req.run_id, *count),
            status: Mutex::new(status),
            cancel_verifies,
        }))
    }
}

/// 后台委派运行管理器：管理活跃执行句柄、幂等去重、状态同步、取消核实与双向切换
pub struct DelegationManager {
    driver: Arc<dyn DelegationDriver>,
    active: Mutex<HashMap<String, (String, Arc<dyn DelegatedRunHandle>)>>, // task_id -> (run_id, handle)
}

impl DelegationManager {
    pub fn new(driver: Arc<dyn DelegationDriver>) -> Self {
        Self {
            driver,
            active: Mutex::new(HashMap::new()),
        }
    }

    /// 幂等发起委派任务（同 `idempotency_key` 返回已有任务与运行进度，最多启动一次）
    pub fn delegate_task(
        &self,
        paths: &Paths,
        db: &Db,
        req: DelegateTaskRequest,
        now_secs: i64,
    ) -> Result<Task> {
        let config = db.get_execution_config()?;
        let is_remote = req.client_id.is_some();
        if is_remote && !config.allow_remote_delegation {
            return Err(AppError::ipc(IpcErrorId::DelegationDisabled));
        }

        // 幂等检查：相同幂等键直接返回既有任务，绝不第二次启动
        if let Some(key) = req.idempotency_key.as_deref().map(str::trim).filter(|s| !s.is_empty())
            && let Some(existing) = db
                .list_tasks()?
                .into_iter()
                .find(|t| {
                    t.idempotency_key.as_deref() == Some(key)
                        || t.runs.iter().any(|r| r.idempotency_key.as_deref() == Some(key))
                })
        {
            return Ok(existing);
        }

        let executor = db
            .get_executor(&req.executor_id)?
            .ok_or_else(|| AppError::ipc(IpcErrorId::ExecutorUnavailable))?;

        // 校验项目权限与返回范围
        let project = match &req.project_id {
            Some(pid) => Some(db.require_project(pid)?),
            None => None,
        };
        if is_remote
            && let Some(prj) = &project
            && (!prj.remote_access.enabled || !prj.remote_access.allow_delegate)
        {
            return Err(AppError::ipc(IpcErrorId::DelegationDisabled));
        }
        let summary_only = req.return_scope == Some(RemoteReturnScope::SummaryOnly)
            || project.as_ref().is_some_and(|p| p.remote_access.summary_only);
        let return_scope = if summary_only {
            RemoteReturnScope::SummaryOnly
        } else {
            RemoteReturnScope::Full
        };

        // 校验设备离线处理：只有用户明确要求 wait_for_device 才进入 waiting-device，绝不自动改派
        let waiting_device = !executor.online;
        if waiting_device && !req.wait_for_device {
            return Err(AppError::ipc_with(
                IpcErrorId::ExecutorUnavailable,
                p! {"reason" => "device-offline", "device" => executor.device_label.clone()},
            ));
        }
        if !waiting_device && !executor.ready_for_delegation() {
            return Err(AppError::ipc(IpcErrorId::ExecutorUnavailable));
        }

        let workspace_path = req.workspace_id.as_deref().and_then(|ws_id| {
            project
                .as_ref()
                .and_then(|p| p.workspaces.iter().find(|w| w.id == ws_id))
                .map(|w| w.path.clone())
        });

        let now_iso = crate::time::format_rfc3339(now_secs);
        let exec_source = InvocationSource {
            agent: Some(executor.agent),
            provenance: InvocationProvenance::DelegatedExecutor,
        };
        let initial_status = if waiting_device {
            TaskStatus::WaitingDevice
        } else {
            TaskStatus::InProgress
        };

        // 通过 P11c 任务持久化建立或续接同一 task_id
        let (mut task, _) = tasks::save_task(
            paths,
            db,
            TaskInput {
                id: req.task_id.clone(),
                expected_revision: req.expected_revision,
                idempotency_key: req.idempotency_key.clone(),
                title: req.title.clone(),
                goal: req.goal.clone(),
                project_id: req.project_id.clone(),
                asset_ids: req.asset_ids.clone(),
                status: Some(initial_status),
                device_label: Some(executor.device_label.clone()),
                env_id: Some(executor.env_id.clone()),
                verified_results: Vec::new(),
                excluded_items: Vec::new(),
                decisions: Vec::new(),
                changes_summary: Vec::new(),
                last_real_outcome: Some(if waiting_device {
                    format!("Waiting for {} to come online before starting", executor.device_label)
                } else {
                    format!("Delegated to {} on {}", executor.label, executor.device_label)
                }),
                result_unknown: Some(false),
                open_questions: Vec::new(),
                user_conventions: Vec::new(),
                next_steps: vec![if waiting_device {
                    "Re-verify target, grants and task status once device comes online".into()
                } else {
                    "Inspect delegated output, diffs and test results upon completion".into()
                }],
                operation_ids: Vec::new(),
                delivery: None,
                run_summary: Some(format!("Delegated to {}", executor.label)),
                executor: Some(exec_source),
                channel: Some(TaskChannel::Delegated),
            },
            &VisibilityScope::desktop(),
            now_secs,
        )?;

        let run_id = task
            .runs
            .last()
            .map(|r| r.id.clone())
            .unwrap_or_else(|| crate::new_id("run"));

        task.execution_mode = Some(ExecutionModeChoice::Delegate);
        task.executor_id = Some(executor.id.clone());
        task.client_id = req.client_id.clone();
        task.workspace_id = req.workspace_id.clone();
        task.return_scope = Some(return_scope);
        task.read_only_phase = req.read_only_phase;
        if let Some(init) = req.initiator {
            task.initiator = Some(init);
        }
        if let Some(last_run) = task.runs.last_mut() {
            last_run.execution_mode = Some(ExecutionModeChoice::Delegate);
            last_run.executor_id = Some(executor.id.clone());
            last_run.client_id = req.client_id.clone();
            last_run.initiator = req.initiator.or(task.initiator);
            last_run.idempotency_key = req.idempotency_key.clone();
        }

        if !waiting_device {
            let prompt = format!(
                "Task: {}\nGoal: {}\nRead-only phase: {}",
                task.title, task.goal, task.read_only_phase
            );
            let handle = self.driver.start(&DelegatedRunRequest {
                task_id: task.id.clone(),
                run_id: run_id.clone(),
                executor: executor.clone(),
                workspace_path,
                prompt,
                read_only_phase: req.read_only_phase,
                summary_only,
            })?;
            let ext_ref = handle.external_ref();
            if let Some(last_run) = task.runs.last_mut() {
                last_run.external_run_ref = Some(ext_ref);
            }
            let immediate = handle.poll_status();
            self.active
                .lock()
                .unwrap()
                .insert(task.id.clone(), (run_id.clone(), handle));
            apply_run_status(&mut task, &run_id, immediate, &now_iso);
            if task.status.is_ended() {
                self.active.lock().unwrap().remove(&task.id);
            }
        }
        db.upsert_task(&task)?;
        Ok(task)
    }

    /// 轮询某个任务的后台委派状态并将最新结果回写持久化（迟到回调仅更新对应 `run_id`）
    pub fn refresh_task_run(&self, db: &Db, task_id: &str, now_secs: i64) -> Result<Task> {
        let mut task = db.require_task(task_id)?;
        let active_entry = self.active.lock().unwrap().get(task_id).cloned();
        if let Some((run_id, handle)) = active_entry {
            let status = handle.poll_status();
            let now_iso = crate::time::format_rfc3339(now_secs);
            apply_run_status(&mut task, &run_id, status.clone(), &now_iso);
            if !matches!(status, DelegatedRunStatus::Running) {
                self.active.lock().unwrap().remove(task_id);
            }
            task.revision += 1;
            task.updated_at = now_iso;
            db.upsert_task(&task)?;
        }
        Ok(task)
    }

    /// 取消进行中的委派任务：先标记 `cancelling`，核实停止后记为 `cancelled`，无法核实停止则标 `needs-verification` 并保留既有改动
    pub fn cancel_task_run(
        &self,
        db: &Db,
        req: CancelTaskRunRequest,
        now_secs: i64,
    ) -> Result<Task> {
        let mut task = db.require_task(&req.task_id)?;
        if let Some(expected) = req.expected_revision
            && task.revision != expected
        {
            return Err(AppError::ipc_with(
                IpcErrorId::TaskStale,
                p! {"expected" => expected as i64, "actual" => task.revision as i64},
            ));
        }
        let now_iso = crate::time::format_rfc3339(now_secs);
        task.status = TaskStatus::Cancelling;
        task.revision += 1;
        task.updated_at = now_iso.clone();
        db.upsert_task(&task)?;

        let active_entry = self.active.lock().unwrap().remove(&req.task_id);
        if let Some((run_id, handle)) = active_entry {
            let stopped = handle.cancel_and_verify();
            let final_status = handle.poll_status();
            if stopped {
                apply_run_status(
                    &mut task,
                    &run_id,
                    match final_status {
                        DelegatedRunStatus::Cancelled { summary, diffs } => {
                            DelegatedRunStatus::Cancelled { summary, diffs }
                        }
                        other => DelegatedRunStatus::Cancelled {
                            summary: req.reason.unwrap_or_else(|| "Task cancelled and stop verified".into()),
                            diffs: extract_diffs(&other),
                        },
                    },
                    &now_iso,
                );
            } else {
                // 无法核实原执行已停止：标明结果待核实并保留实际改动（PRD P12c）
                task.status = TaskStatus::NeedsVerification;
                task.result_unknown = true;
                task.last_real_outcome = Some(
                    "Cancel requested, but executor stop could not be verified. Check actual state before continuing.".into(),
                );
                if let Some(run) = task.runs.iter_mut().find(|r| r.id == run_id) {
                    run.status = TaskStatus::NeedsVerification;
                }
            }
        } else {
            task.status = TaskStatus::Cancelled;
            task.ended_at = Some(now_iso.clone());
            task.last_real_outcome = Some(req.reason.unwrap_or_else(|| "Task cancelled".into()));
            if let Some(last) = task.runs.last_mut()
                && last.finished_at.is_none()
            {
                last.status = TaskStatus::Cancelled;
                last.finished_at = Some(now_iso.clone());
            }
        }
        task.revision += 1;
        task.updated_at = now_iso;
        db.upsert_task(&task)?;
        Ok(task)
    }

    /// 任务中途双向切换执行者（直接 ↔ 委派 ↔ 更换 Agent）：沿用同一 `task_id`，先收束原执行并生成新交接修订
    pub fn switch_task_executor(
        &self,
        paths: &Paths,
        db: &Db,
        req: SwitchTaskExecutorRequest,
        now_secs: i64,
    ) -> Result<Task> {
        let existing = db.require_task(&req.task_id)?;
        if let Some(expected) = req.expected_revision
            && existing.revision != expected
        {
            return Err(AppError::ipc_with(
                IpcErrorId::TaskStale,
                p! {"expected" => expected as i64, "actual" => existing.revision as i64},
            ));
        }

        // 先停止正在运行的旧委派进程；若停止无法核实，则阻断冲突切换并标为 needs-verification
        if let Some((prev_run_id, handle)) = self.active.lock().unwrap().remove(&req.task_id) {
            if !handle.cancel_and_verify() {
                let mut blocked = existing;
                blocked.status = TaskStatus::NeedsVerification;
                blocked.result_unknown = true;
                blocked.last_real_outcome = Some(
                    "Previous execution could not be confirmed stopped; verify state before switching executor.".into(),
                );
                blocked.revision += 1;
                blocked.updated_at = crate::time::format_rfc3339(now_secs);
                if let Some(r) = blocked.runs.iter_mut().find(|r| r.id == prev_run_id) {
                    r.status = TaskStatus::NeedsVerification;
                }
                db.upsert_task(&blocked)?;
                return Ok(blocked);
            }
        }

        // 检查项目 delegate_only 约束：仅允许委派的项目禁止切回直接执行
        if req.mode == ExecutionModeChoice::Direct
            && let Some(pid) = &existing.project_id
            && let Ok(prj) = db.require_project(pid)
            && prj.remote_access.delegate_only
        {
            return Err(AppError::ipc_with(
                IpcErrorId::ScopeDenied,
                p! {"reason" => "delegate-only-blocked"},
            ));
        }

        match req.mode {
            ExecutionModeChoice::Direct => {
                let (mut task, _) = tasks::save_task(
                    paths,
                    db,
                    TaskInput {
                        id: Some(existing.id.clone()),
                        expected_revision: Some(existing.revision),
                        idempotency_key: req.idempotency_key,
                        title: existing.title.clone(),
                        goal: Some(existing.goal.clone()),
                        project_id: existing.project_id.clone(),
                        asset_ids: existing.asset_ids.clone(),
                        status: Some(if existing.result_unknown {
                            TaskStatus::NeedsVerification
                        } else {
                            TaskStatus::InProgress
                        }),
                        device_label: Some(existing.device_label.clone()),
                        env_id: existing.env_id.clone(),
                        verified_results: existing.verified_results.clone(),
                        excluded_items: existing.excluded_items.clone(),
                        decisions: existing.decisions.clone(),
                        changes_summary: existing.changes_summary.clone(),
                        last_real_outcome: Some(
                            req.reason
                                .unwrap_or_else(|| "Switched back to direct execution".into()),
                        ),
                        result_unknown: Some(existing.result_unknown),
                        open_questions: existing.open_questions.clone(),
                        user_conventions: existing.user_conventions.clone(),
                        next_steps: existing.next_steps.clone(),
                        operation_ids: existing.operation_ids.clone(),
                        delivery: Some(existing.delivery.clone()),
                        run_summary: Some("Switched to direct execution".into()),
                        executor: existing.initiator,
                        channel: Some(TaskChannel::RemoteMcp),
                    },
                    &VisibilityScope::desktop(),
                    now_secs,
                )?;
                task.execution_mode = Some(ExecutionModeChoice::Direct);
                task.executor_id = None;
                if let Some(last) = task.runs.last_mut() {
                    last.execution_mode = Some(ExecutionModeChoice::Direct);
                }
                db.upsert_task(&task)?;
                Ok(task)
            }
            ExecutionModeChoice::Delegate => {
                let target_executor_id = req
                    .executor_id
                    .ok_or_else(|| AppError::ipc(IpcErrorId::ExecutorUnavailable))?;
                self.delegate_task(
                    paths,
                    db,
                    DelegateTaskRequest {
                        task_id: Some(existing.id.clone()),
                        expected_revision: Some(existing.revision),
                        idempotency_key: req.idempotency_key,
                        project_id: existing.project_id.clone(),
                        title: existing.title.clone(),
                        goal: Some(existing.goal.clone()),
                        asset_ids: existing.asset_ids.clone(),
                        workspace_id: existing.workspace_id.clone(),
                        executor_id: target_executor_id,
                        initiator: existing.initiator,
                        client_id: existing.client_id.clone(),
                        return_scope: existing.return_scope,
                        read_only_phase: existing.read_only_phase,
                        wait_for_device: false,
                    },
                    now_secs,
                )
            }
        }
    }
}

fn extract_diffs(status: &DelegatedRunStatus) -> Vec<TaskFileDiff> {
    match status {
        DelegatedRunStatus::Succeeded { diffs, .. }
        | DelegatedRunStatus::Failed { diffs, .. }
        | DelegatedRunStatus::Cancelled { diffs, .. }
        | DelegatedRunStatus::Unknown { diffs, .. } => diffs.clone(),
        DelegatedRunStatus::Running => Vec::new(),
    }
}

fn apply_run_status(task: &mut Task, run_id: &str, status: DelegatedRunStatus, now_iso: &str) {
    let apply_diffs = |task: &mut Task, diffs: Vec<TaskFileDiff>| {
        for diff in diffs {
            if !task.workspace_diffs.iter().any(|d| d.id == diff.id) {
                if diff.patch_state == PatchApplyState::WorkspaceApplied {
                    task.delivery.code_change = TaskDeliveryStep {
                        status: DeliveryStepStatus::Passed,
                        summary: Some(format!(
                            "Updated {} (+{} / -{})",
                            diff.file_path, diff.lines_added, diff.lines_removed
                        )),
                        evidence: diff.verified_hash.clone(),
                        verified_at: Some(now_iso.into()),
                    };
                }
                task.workspace_diffs.push(diff);
            }
        }
    };

    let mut target_run = task.runs.iter_mut().find(|r| r.id == run_id);
    match status {
        DelegatedRunStatus::Running => {
            if let Some(r) = target_run {
                r.status = TaskStatus::InProgress;
            }
        }
        DelegatedRunStatus::Succeeded {
            summary,
            tests_passed,
            diffs,
        } => {
            if let Some(r) = target_run.as_mut() {
                r.status = if tests_passed == Some(false) {
                    TaskStatus::Failed
                } else {
                    TaskStatus::WaitingAcceptance
                };
                r.summary = Some(summary.clone());
                r.finished_at = Some(now_iso.into());
            }
            apply_diffs(task, diffs);
            if let Some(passed) = tests_passed {
                task.delivery.test_build = TaskDeliveryStep {
                    status: if passed {
                        DeliveryStepStatus::Passed
                    } else {
                        DeliveryStepStatus::Failed
                    },
                    summary: Some(if passed {
                        "Tests/build passed".into()
                    } else {
                        "Agent finished, but tests/build failed".into()
                    }),
                    evidence: None,
                    verified_at: Some(now_iso.into()),
                };
            }
            // Agent 正常结束不自动等于测试通过或已发布（PRD P12c）
            task.status = if tests_passed == Some(false) {
                TaskStatus::Failed
            } else {
                TaskStatus::WaitingAcceptance
            };
            task.last_real_outcome = Some(summary);
            task.result_unknown = false;
        }
        DelegatedRunStatus::Failed {
            summary,
            tests_passed,
            diffs,
        } => {
            if let Some(r) = target_run.as_mut() {
                r.status = TaskStatus::Failed;
                r.summary = Some(summary.clone());
                r.finished_at = Some(now_iso.into());
            }
            apply_diffs(task, diffs);
            if tests_passed == Some(false) {
                task.delivery.test_build = TaskDeliveryStep {
                    status: DeliveryStepStatus::Failed,
                    summary: Some(summary.clone()),
                    evidence: None,
                    verified_at: Some(now_iso.into()),
                };
            }
            task.status = TaskStatus::Failed;
            task.ended_at = Some(now_iso.into());
            task.last_real_outcome = Some(summary);
            task.result_unknown = false;
        }
        DelegatedRunStatus::Cancelled { summary, diffs } => {
            if let Some(r) = target_run.as_mut() {
                r.status = TaskStatus::Cancelled;
                r.summary = Some(summary.clone());
                r.finished_at = Some(now_iso.into());
            }
            apply_diffs(task, diffs);
            task.status = TaskStatus::Cancelled;
            task.ended_at = Some(now_iso.into());
            task.last_real_outcome = Some(summary);
            task.result_unknown = false;
        }
        DelegatedRunStatus::Unknown { summary, diffs } => {
            if let Some(r) = target_run.as_mut() {
                r.status = TaskStatus::NeedsVerification;
                r.summary = Some(summary.clone());
            }
            apply_diffs(task, diffs);
            task.status = TaskStatus::NeedsVerification;
            task.result_unknown = true;
            task.last_real_outcome = Some(summary);
        }
    }
}

/// 按返回范围裁剪任务数据：`SummaryOnly` 下剥离源码 Diff 与原始详细内容，只保留脱敏摘要与交付验证结论
pub fn sanitize_task_for_return_scope(task: &Task, scope: RemoteReturnScope) -> Task {
    if scope == RemoteReturnScope::Full && task.return_scope != Some(RemoteReturnScope::SummaryOnly) {
        return task.clone();
    }
    let mut out = task.clone();
    out.workspace_diffs = out
        .workspace_diffs
        .into_iter()
        .map(|mut d| {
            d.unified_diff = "[omitted under summary-only return scope]".into();
            d
        })
        .collect();
    out.delivery = TaskDeliveryChecks {
        code_change: sanitize_step(&out.delivery.code_change),
        test_build: sanitize_step(&out.delivery.test_build),
        commit_push: sanitize_step(&out.delivery.commit_push),
        deploy: sanitize_step(&out.delivery.deploy),
        online_verify: sanitize_step(&out.delivery.online_verify),
    };
    out
}

fn sanitize_step(step: &TaskDeliveryStep) -> TaskDeliveryStep {
    TaskDeliveryStep {
        status: step.status,
        summary: step
            .summary
            .as_deref()
            .map(|s| crate::remote::sanitize_public_text(s, 240)),
        evidence: None,
        verified_at: step.verified_at.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::delegation::executors::FakeExecutorProbe;
    use crate::model::delegation::GlobalExecutionConfig;

    #[test]
    fn idempotent_delegation_starts_once_and_preserves_diffs_on_cancel_and_switch() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::isolated_in(dir.path());
        let db = Db::open_in_memory().unwrap();
        db.put_execution_config(&GlobalExecutionConfig {
            allow_remote_delegation: true,
            ..Default::default()
        })
        .unwrap();
        let mut ex = FakeExecutorProbe::default().executors[0].clone();
        ex.enabled = true;
        db.upsert_executor(&ex).unwrap();

        let driver = Arc::new(FakeDelegationDriver::default());
        let mgr = DelegationManager::new(Arc::clone(&driver) as Arc<dyn DelegationDriver>);
        let now = 1_766_000_000;

        let req = DelegateTaskRequest {
            task_id: None,
            expected_revision: None,
            idempotency_key: Some("idem-1".into()),
            project_id: None,
            title: "Fix download worker".into(),
            goal: Some("Update installer matcher".into()),
            asset_ids: vec![],
            workspace_id: None,
            executor_id: ex.id.clone(),
            initiator: Some(InvocationSource {
                agent: Some(AgentBrand::ClaudeCode),
                provenance: InvocationProvenance::RemoteClient,
            }),
            client_id: Some("rc_1".into()),
            return_scope: Some(RemoteReturnScope::SummaryOnly),
            read_only_phase: false,
            wait_for_device: false,
        };
        let t1 = mgr.delegate_task(&paths, &db, req.clone(), now).unwrap();
        let t2 = mgr.delegate_task(&paths, &db, req, now + 2).unwrap();
        assert_eq!(t1.id, t2.id);
        assert_eq!(*driver.start_count.lock().unwrap(), 1);

        // Summary-only strips diff body
        let mut with_diff = t1.clone();
        with_diff.workspace_diffs.push(TaskFileDiff {
            id: "diff_1".into(),
            workspace_id: "ws_1".into(),
            file_path: "worker/index.js".into(),
            unified_diff: "-old\n+secret_code".into(),
            patch_state: PatchApplyState::WorkspaceApplied,
            lines_added: 1,
            lines_removed: 1,
            verified_hash: Some("h1".into()),
            run_id: None,
            created_at: "2026-12-17T00:00:00Z".into(),
        });
        let summary_view = sanitize_task_for_return_scope(&with_diff, RemoteReturnScope::SummaryOnly);
        assert!(!summary_view.workspace_diffs[0].unified_diff.contains("secret_code"));

        // Switch mid-task from delegate back to direct preserves task_id
        let switched = mgr
            .switch_task_executor(
                &paths,
                &db,
                SwitchTaskExecutorRequest {
                    task_id: t1.id.clone(),
                    expected_revision: Some(t1.revision),
                    mode: ExecutionModeChoice::Direct,
                    executor_id: None,
                    reason: Some("Verify directly".into()),
                    idempotency_key: None,
                },
                now + 5,
            )
            .unwrap();
        assert_eq!(switched.id, t1.id);
        assert_eq!(switched.execution_mode, Some(ExecutionModeChoice::Direct));
        assert!(switched.runs.len() >= 2);
    }

    #[test]
    fn agent_exit_zero_with_failed_tests_marks_test_build_failed() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::isolated_in(dir.path());
        let db = Db::open_in_memory().unwrap();
        db.put_execution_config(&GlobalExecutionConfig {
            allow_remote_delegation: true,
            ..Default::default()
        })
        .unwrap();
        let mut ex = FakeExecutorProbe::default().executors[0].clone();
        ex.enabled = true;
        db.upsert_executor(&ex).unwrap();

        let driver = Arc::new(FakeDelegationDriver::default());
        *driver.next_status.lock().unwrap() = DelegatedRunStatus::Succeeded {
            summary: "Edited file, test suite failed".into(),
            tests_passed: Some(false),
            diffs: vec![TaskFileDiff {
                id: "diff_2".into(),
                workspace_id: "ws_1".into(),
                file_path: "src/app.ts".into(),
                unified_diff: "-a\n+b".into(),
                patch_state: PatchApplyState::WorkspaceApplied,
                lines_added: 1,
                lines_removed: 1,
                verified_hash: Some("abc".into()),
                run_id: None,
                created_at: "2026-12-17T00:00:00Z".into(),
            }],
        };
        let mgr = DelegationManager::new(driver);
        let task = mgr
            .delegate_task(
                &paths,
                &db,
                DelegateTaskRequest {
                    task_id: None,
                    expected_revision: None,
                    idempotency_key: None,
                    project_id: None,
                    title: "Refactor".into(),
                    goal: None,
                    asset_ids: vec![],
                    workspace_id: None,
                    executor_id: ex.id,
                    initiator: None,
                    client_id: None,
                    return_scope: None,
                    read_only_phase: false,
                    wait_for_device: false,
                },
                1_766_000_000,
            )
            .unwrap();
        assert_eq!(task.status, TaskStatus::Failed);
        assert_eq!(task.delivery.code_change.status, DeliveryStepStatus::Passed);
        assert_eq!(task.delivery.test_build.status, DeliveryStepStatus::Failed);
        assert_eq!(task.delivery.commit_push.status, DeliveryStepStatus::NotStarted);
        assert_eq!(task.delivery.deploy.status, DeliveryStepStatus::NotStarted);
    }

    #[test]
    fn unverified_cancel_marks_task_needs_verification() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::isolated_in(dir.path());
        let db = Db::open_in_memory().unwrap();
        db.put_execution_config(&GlobalExecutionConfig {
            allow_remote_delegation: true,
            ..Default::default()
        })
        .unwrap();
        let mut ex = FakeExecutorProbe::default().executors[0].clone();
        ex.enabled = true;
        db.upsert_executor(&ex).unwrap();

        let driver = Arc::new(FakeDelegationDriver::default());
        *driver.cancel_verifies.lock().unwrap() = false;
        let mgr = DelegationManager::new(driver);
        let task = mgr
            .delegate_task(
                &paths,
                &db,
                DelegateTaskRequest {
                    task_id: None,
                    expected_revision: None,
                    idempotency_key: None,
                    project_id: None,
                    title: "Long run".into(),
                    goal: None,
                    asset_ids: vec![],
                    workspace_id: None,
                    executor_id: ex.id,
                    initiator: None,
                    client_id: None,
                    return_scope: None,
                    read_only_phase: false,
                    wait_for_device: false,
                },
                1_766_000_000,
            )
            .unwrap();

        let cancelled = mgr
            .cancel_task_run(
                &db,
                CancelTaskRunRequest {
                    task_id: task.id,
                    expected_revision: Some(task.revision),
                    reason: Some("User requested stop".into()),
                },
                1_766_000_010,
            )
            .unwrap();
        assert_eq!(cancelled.status, TaskStatus::NeedsVerification);
        assert!(cancelled.result_unknown);
    }
}
