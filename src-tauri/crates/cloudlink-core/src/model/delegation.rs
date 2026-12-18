//! P12c 执行方式选择、执行偏好与可验证执行端模型（PRD §3.6、F-314、F-315、§8.8.6–7）。

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::delivery::AgentBrand;
use super::env::EnvId;
use super::guard::InvocationSource;
use super::remote::RemoteReturnScope;

/// 执行偏好（PRD §3.6：全局默认「按需选择」，项目缺省继承，也可显式选择「按需选择」覆盖全局优先项）
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "delegation.ts")]
pub enum ExecutionPreference {
    #[default]
    AskAsNeeded,
    PreferDirect,
    PreferDelegate,
}

/// 单次任务或本次选择的执行方式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "delegation.ts")]
pub enum ExecutionModeChoice {
    Direct,
    Delegate,
}

/// 项目级执行偏好：字段为 `None` 表示跟随全局，各自可独立恢复继承
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "delegation.ts")]
pub struct ProjectExecutionPreference {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mode: Option<ExecutionPreference>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub default_device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub default_executor_id: Option<String>,
}

/// 项目级远程访问权限与返回约束（独立于执行偏好；初始全部关闭）
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "delegation.ts")]
pub struct ProjectRemoteAccess {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub allow_metadata: bool,
    #[serde(default)]
    pub allow_ws_read: bool,
    #[serde(default)]
    pub allow_ws_edit: bool,
    #[serde(default)]
    pub allow_ws_exec: bool,
    #[serde(default)]
    pub allow_delegate: bool,
    /// 仅允许委派：隐藏并拒绝直接读写源码和运行工作区命令（PRD §8.8.6）
    #[serde(default)]
    pub delegate_only: bool,
    /// 仅回传摘要与测试结论：不回传源码、原始输出与完整 Diff
    #[serde(default)]
    pub summary_only: bool,
}

/// 全局任务执行偏好设置（Agent → 任务执行，PRD §6.6、§8.8.6）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "delegation.ts")]
pub struct GlobalExecutionConfig {
    #[serde(default)]
    pub default_preference: ExecutionPreference,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub default_device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub default_executor_id: Option<String>,
    /// 远程委派任务总开关，默认关闭（PRD §6.6）
    #[serde(default)]
    pub allow_remote_delegation: bool,
    #[serde(default = "default_revision")]
    pub revision: u64,
}

fn default_revision() -> u64 {
    1
}

impl Default for GlobalExecutionConfig {
    fn default() -> Self {
        Self {
            default_preference: ExecutionPreference::AskAsNeeded,
            default_device_id: None,
            default_executor_id: None,
            allow_remote_delegation: false,
            revision: 1,
        }
    }
}

/// 执行端分项已验证能力（检测到 Skill 目录仅表示本机分发目标，不代表可执行后台任务）
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "delegation.ts")]
pub struct ExecutorCapabilities {
    #[serde(default)]
    pub can_start: bool,
    #[serde(default)]
    pub can_query: bool,
    #[serde(default)]
    pub can_cancel: bool,
    #[serde(default)]
    pub can_resume: bool,
    #[serde(default)]
    pub enforces_scope: bool,
    #[serde(default)]
    pub returns_diff: bool,
    #[serde(default)]
    pub supports_summary_only: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "delegation.ts")]
pub enum ExecutorUnavailableReason {
    BinaryMissing,
    EnvUnavailable,
    AuthMissing,
    UnsupportedCli,
    ScopeNotEnforceable,
    Disabled,
    DeviceOffline,
    ExperimentalUnverified,
    RemoteUnreachable,
}

/// 经探测与分项能力验证的执行端（首批评估 Codex 与 Claude Code，PRD P12c）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "delegation.ts")]
pub struct Executor {
    pub id: String,
    pub device_id: String,
    pub device_label: String,
    pub env_id: EnvId,
    pub agent: AgentBrand,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub binary_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub version: Option<String>,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub online: bool,
    #[serde(default)]
    pub available: bool,
    /// P13b：true 表示按设备单独登记的远程执行端（须额外验证，Hub 在线不等于执行端可用）
    #[serde(default)]
    pub remote: bool,
    /// P13c：true 表示实验性外部编排接口（如 Orca），未通过当前版本核验前保持不可用
    #[serde(default)]
    pub experimental: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub endpoint_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ssh_asset_id: Option<String>,
    #[serde(default)]
    pub capabilities: ExecutorCapabilities,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub unavailable_reason: Option<ExecutorUnavailableReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub verified_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub evidence: Option<String>,
}

impl Executor {
    // Host reachability and CLI help do not attest to a remote run transport.
    pub(crate) fn restrict_unverified_remote(mut self) -> Self {
        if self.remote {
            self.enabled = false;
            self.available = false;
            self.capabilities = ExecutorCapabilities::default();
            if self.online {
                self.unavailable_reason = Some(ExecutorUnavailableReason::ExperimentalUnverified);
                self.evidence = Some("Host reachable; remote run transport unavailable".into());
            }
        }
        self
    }

    /// 是否可实际接收委派任务：必须在线、可用、已启用且至少通过启动/查询/取消/范围核验
    pub fn ready_for_delegation(&self) -> bool {
        !self.remote
            && self.online
            && self.available
            && self.enabled
            && self.capabilities.can_start
            && self.capabilities.can_query
            && self.capabilities.can_cancel
            && self.capabilities.enforces_scope
    }
}

/// 桌面端任务执行与执行端总览
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "delegation.ts")]
pub struct ExecutionOverview {
    pub config: GlobalExecutionConfig,
    pub executors: Vec<Executor>,
    pub device_id: String,
    pub device_label: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "delegation.ts")]
pub struct UpdateExecutionConfigRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expected_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub default_preference: Option<ExecutionPreference>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "super::double_option")]
    #[ts(optional)]
    pub default_device_id: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "super::double_option")]
    #[ts(optional)]
    pub default_executor_id: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub allow_remote_delegation: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "delegation.ts")]
pub struct SetExecutorEnabledRequest {
    pub executor_id: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "delegation.ts")]
pub struct UpdateProjectRemoteAccessRequest {
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expected_revision: Option<u64>,
    pub remote_access: ProjectRemoteAccess,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "delegation.ts")]
pub struct UpdateProjectExecutionPrefRequest {
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expected_revision: Option<u64>,
    pub execution_pref: ProjectExecutionPreference,
    /// PRD §8.8.6：只有用户明确勾选或表达长期意图时才允许保存项目偏好
    pub explicit_user_intent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "delegation.ts")]
pub struct DelegateTaskRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expected_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub idempotency_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub project_id: Option<String>,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub goal: Option<String>,
    #[serde(default)]
    pub asset_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub workspace_id: Option<String>,
    pub executor_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub initiator: Option<InvocationSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub return_scope: Option<RemoteReturnScope>,
    #[serde(default)]
    pub read_only_phase: bool,
    /// 设备离线时仅在用户明确选择等待上线后才进入 waiting-device
    #[serde(default)]
    pub wait_for_device: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "delegation.ts")]
pub struct SwitchTaskExecutorRequest {
    pub task_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expected_revision: Option<u64>,
    pub mode: ExecutionModeChoice,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub executor_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "delegation.ts")]
pub struct CancelTaskRunRequest {
    pub task_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expected_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<String>,
}

/// 对话内执行方式选择结果（PRD §8.8.6，兼顾原生卡片与纯文字客户端）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "delegation.ts")]
pub enum ExecutionOptionAction {
    Direct,
    Delegate,
    WaitDevice,
    SwitchExecutor,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "delegation.ts")]
pub struct ExecutionChoiceOption {
    pub action: ExecutionOptionAction,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub executor_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub device_label: Option<String>,
    pub recommended: bool,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "delegation.ts")]
pub enum ExecutionResolutionKind {
    Direct,
    Delegate,
    NeedsChoice,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "delegation.ts")]
pub enum ExecutionPreferenceSource {
    Explicit,
    Project,
    Global,
    Suggestion,
    Policy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "delegation.ts")]
pub struct ExecutionResolution {
    pub kind: ExecutionResolutionKind,
    pub effective_preference: ExecutionPreference,
    pub source: ExecutionPreferenceSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub selected_mode: Option<ExecutionModeChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub selected_executor_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub device_label: Option<String>,
    pub read_only_phase: bool,
    pub delegate_only: bool,
    pub summary_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason_id: Option<String>,
    pub options: Vec<ExecutionChoiceOption>,
    pub text_prompt: String,
    pub can_remember_for_project: bool,
    pub preference_saved: bool,
}
