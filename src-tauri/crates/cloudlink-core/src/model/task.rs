//! P11c 可持久化任务与交接数据模型（PRD §3.6、F-315、§8.8.3、§8.8.7）。
//! 简单查询只记操作；多步协作、等待或交接使用稳定任务 ID 贯穿全过程，每次接手或重试记录独立执行 ID。

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::delegation::ExecutionModeChoice;
use super::env::EnvId;
use super::guard::{InvocationSource, Operation};
use super::memory::MemoryEntry;
use super::remote::RemoteReturnScope;

/// 任务状态（PRD §6.12、§8.8.7）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "task.ts")]
pub enum TaskStatus {
    Pending,
    WaitingDevice,
    InProgress,
    WaitingConfirmation,
    Cancelling,
    NeedsVerification,
    WaitingAcceptance,
    Completed,
    Failed,
    Cancelled,
}

impl TaskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            TaskStatus::Pending => "pending",
            TaskStatus::WaitingDevice => "waiting-device",
            TaskStatus::InProgress => "in-progress",
            TaskStatus::WaitingConfirmation => "waiting-confirmation",
            TaskStatus::Cancelling => "cancelling",
            TaskStatus::NeedsVerification => "needs-verification",
            TaskStatus::WaitingAcceptance => "waiting-acceptance",
            TaskStatus::Completed => "completed",
            TaskStatus::Failed => "failed",
            TaskStatus::Cancelled => "cancelled",
        }
    }

    /// 仅已结束状态（已完成/失败/已取消）才会在超过 14 天未更新后自动归档交接。
    pub fn is_ended(self) -> bool {
        matches!(self, TaskStatus::Completed | TaskStatus::Failed | TaskStatus::Cancelled)
    }

    pub fn needs_attention(self) -> bool {
        matches!(
            self,
            TaskStatus::WaitingDevice
                | TaskStatus::WaitingConfirmation
                | TaskStatus::NeedsVerification
                | TaskStatus::WaitingAcceptance
        )
    }
}

/// 任务执行通道
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "task.ts")]
pub enum TaskChannel {
    LocalSkill,
    LocalCli,
    Desktop,
    RemoteMcp,
    Delegated,
}

/// 交付子阶段状态（PRD §8.8.7 第 6 条：代码改动、测试构建、提交推送、部署、线上验证各自独立记录）
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "task.ts")]
pub enum DeliveryStepStatus {
    #[default]
    NotStarted,
    InProgress,
    Passed,
    Failed,
    Unknown,
    Skipped,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "task.ts")]
pub struct TaskDeliveryStep {
    pub status: DeliveryStepStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub evidence: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub verified_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "task.ts")]
pub struct TaskDeliveryChecks {
    #[serde(default)]
    pub code_change: TaskDeliveryStep,
    #[serde(default)]
    pub test_build: TaskDeliveryStep,
    #[serde(default)]
    pub commit_push: TaskDeliveryStep,
    #[serde(default)]
    pub deploy: TaskDeliveryStep,
    #[serde(default)]
    pub online_verify: TaskDeliveryStep,
    /// P13c：区分执行结束、测试结果与用户目标达成情况
    #[serde(default)]
    pub user_goal: TaskDeliveryStep,
}

impl TaskDeliveryChecks {
    pub fn has_unknown(&self) -> bool {
        [
            &self.code_change,
            &self.test_build,
            &self.commit_push,
            &self.deploy,
            &self.online_verify,
            &self.user_goal,
        ]
        .iter()
        .any(|step| step.status == DeliveryStepStatus::Unknown)
    }
}

/// 工作区文件改动的应用状态（PRD P12b：区分生成补丁、修改副本与原工作区已应用）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "task.ts")]
pub enum PatchApplyState {
    PatchGenerated,
    CopyModified,
    WorkspaceApplied,
}

/// 远程直接编辑或委派执行产生的脱敏 Diff 记录
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "task.ts")]
pub struct TaskFileDiff {
    pub id: String,
    pub workspace_id: String,
    pub file_path: String,
    pub unified_diff: String,
    pub patch_state: PatchApplyState,
    pub lines_added: u32,
    pub lines_removed: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub verified_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub run_id: Option<String>,
    pub created_at: String,
}

/// 单次执行／接力记录（PRD §3.6：同一任务可包含多次不同执行者或重试，各自有独立执行 ID）
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "task.ts")]
pub struct TaskRun {
    pub id: String,
    pub task_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub idempotency_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub initiator: Option<InvocationSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub executor: Option<InvocationSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub execution_mode: Option<ExecutionModeChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub executor_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub external_run_ref: Option<String>,
    pub device_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub env_id: Option<EnvId>,
    pub channel: TaskChannel,
    pub status: TaskStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub summary: Option<String>,
    #[serde(default)]
    pub operation_ids: Vec<String>,
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub finished_at: Option<String>,
}

/// 可持久化任务
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "task.ts")]
pub struct Task {
    pub id: String,
    pub task_key: String,
    pub title: String,
    pub goal: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub asset_ids: Vec<String>,
    pub status: TaskStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub initiator: Option<InvocationSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub current_executor: Option<InvocationSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub execution_mode: Option<ExecutionModeChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub executor_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub grant_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub return_scope: Option<RemoteReturnScope>,
    /// 「先查，需要改再问我」：限定只读排查阶段，进入修改前暂停
    #[serde(default)]
    pub read_only_phase: bool,
    pub device_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub env_id: Option<EnvId>,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub idempotency_key: Option<String>,
    #[serde(default)]
    pub verified_results: Vec<String>,
    #[serde(default)]
    pub excluded_items: Vec<String>,
    #[serde(default)]
    pub decisions: Vec<String>,
    #[serde(default)]
    pub changes_summary: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_real_outcome: Option<String>,
    // 上一次执行结果是否未知（超时/断线等）；为 true 时接手必须先核实现状，禁止自动重放。
    #[serde(default)]
    pub result_unknown: bool,
    #[serde(default)]
    pub open_questions: Vec<String>,
    #[serde(default)]
    pub user_conventions: Vec<String>,
    #[serde(default)]
    pub next_steps: Vec<String>,
    #[serde(default)]
    pub operation_ids: Vec<String>,
    #[serde(default)]
    pub delivery: TaskDeliveryChecks,
    #[serde(default)]
    pub workspace_diffs: Vec<TaskFileDiff>,
    #[serde(default)]
    pub runs: Vec<TaskRun>,
    pub latest_handoff_revision: u64,
    #[serde(default)]
    pub handoff_archived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub handoff_path: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ended_at: Option<String>,
}

/// 不可变交接修订快照（预算 8–16KB）
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "task.ts")]
pub struct HandoffRevision {
    pub id: String,
    pub task_id: String,
    pub revision: u64,
    pub status: TaskStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub executor: Option<InvocationSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub env_id: Option<EnvId>,
    #[serde(default)]
    pub asset_ids: Vec<String>,
    pub markdown: String,
    pub byte_count: u32,
    pub snapshot_path: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "task.ts")]
pub struct TaskQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub asset_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub include_ended: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub include_archived: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "task.ts")]
pub struct TaskDetail {
    pub task: Task,
    pub handoff_revisions: Vec<HandoffRevision>,
    pub operations: Vec<Operation>,
    pub related_memory: Vec<MemoryEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "task.ts")]
pub struct TaskInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expected_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub idempotency_key: Option<String>,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub goal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub asset_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub status: Option<TaskStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub device_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub env_id: Option<EnvId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub verified_results: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub excluded_items: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub decisions: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub changes_summary: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_real_outcome: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub result_unknown: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub open_questions: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub user_conventions: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub next_steps: Option<Vec<String>>,
    #[serde(default)]
    pub operation_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub delivery: Option<TaskDeliveryChecks>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub run_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub executor: Option<InvocationSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub channel: Option<TaskChannel>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "task.ts")]
pub struct TaskStatusUpdateRequest {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expected_revision: Option<u64>,
    pub status: TaskStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub result_unknown: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_real_outcome: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub run_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub next_steps: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub delivery: Option<TaskDeliveryChecks>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub executor: Option<InvocationSource>,
}
