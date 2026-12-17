//! Agent 目标、列入与分发（PRD 3.4、4.5）

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::Detail;
use super::env::EnvId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "delivery.ts")]
pub enum AgentId {
    ClaudeCode,
    /// 通用目录 `~/.agents/skills`：Codex、Cursor、Gemini CLI 等大多数 Agent 都读这里（4.5）
    Universal,
    Antigravity,
    Trae,
    TraeCn,
    Kiro,
    Continue,
    Custom,
}

impl AgentId {
    /// CloudLink 自己维护的目标，按显示顺序
    pub const BUILTIN: [AgentId; 7] = [
        AgentId::ClaudeCode,
        AgentId::Universal,
        AgentId::Antigravity,
        AgentId::Trae,
        AgentId::TraeCn,
        AgentId::Kiro,
        AgentId::Continue,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            AgentId::ClaudeCode => "claude-code",
            AgentId::Universal => "universal",
            AgentId::Antigravity => "antigravity",
            AgentId::Trae => "trae",
            AgentId::TraeCn => "trae-cn",
            AgentId::Kiro => "kiro",
            AgentId::Continue => "continue",
            AgentId::Custom => "custom",
        }
    }

    /// 内置目标的全局 skills 目录（相对家目录）
    pub fn skills_dir(self) -> Option<&'static [&'static str]> {
        Some(match self {
            AgentId::ClaudeCode => &[".claude", "skills"],
            AgentId::Universal => &[".agents", "skills"],
            AgentId::Antigravity => &[".gemini", "config", "skills"],
            AgentId::Trae => &[".trae", "skills"],
            AgentId::TraeCn => &[".trae-cn", "skills"],
            AgentId::Kiro => &[".kiro", "skills"],
            AgentId::Continue => &[".continue", "skills"],
            AgentId::Custom => return None,
        })
    }

    /// 存进数据库的名称；界面按 AgentId 取文案，不用它
    pub fn default_label(self) -> &'static str {
        match self {
            AgentId::ClaudeCode => "Claude Code",
            AgentId::Universal => "Agent Skills",
            AgentId::Antigravity => "Antigravity",
            AgentId::Trae => "Trae",
            AgentId::TraeCn => "Trae CN",
            AgentId::Kiro => "Kiro",
            AgentId::Continue => "Continue",
            AgentId::Custom => "Custom",
        }
    }

    /// Claude Code 和通用目录总是列出；只认自己目录的 Agent 检测到以后才加
    pub fn always_listed(self) -> bool {
        matches!(self, AgentId::ClaudeCode | AgentId::Universal)
    }
}

/// CloudLink 认得的 Agent 品牌（2026-11-07）。检测依据和读取的目录见 `deliver::agents`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "delivery.ts")]
pub enum AgentBrand {
    ClaudeCode,
    Codex,
    Cursor,
    Windsurf,
    GeminiCli,
    Antigravity,
    Copilot,
    Opencode,
    Cline,
    RooCode,
    KiloCode,
    Goose,
    Amp,
    QwenCode,
    Droid,
    Augment,
    Crush,
    Junie,
    Warp,
    Trae,
    TraeCn,
    Kiro,
    Continue,
    /// P13c：Orca 工作台／实验性外部编排执行端
    Orca,
}

/// 某个运行环境里检测到的一个 Agent，和它读取的目标（第一个是它主要使用的那个）
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "delivery.ts")]
pub struct DetectedAgent {
    pub brand: AgentBrand,
    pub reads: Vec<AgentId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "delivery.ts")]
pub struct Target {
    pub id: String,
    pub env_id: EnvId,
    pub agent: AgentId,
    pub agent_key: String,
    pub label: String,
    pub path: String,
    pub enabled: bool,
    pub detected: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "delivery.ts")]
pub enum InclusionReasonId {
    AgentOff,
    Unverified,
    EnvUnavailable,
    PasswordOnly,
    NotDefined,
    NotWritten,
    IncludeMissing,
    NoKeyInEnv,
    CliNotInstalled,
    CliNotLoggedIn,
    GithubScopeUnverified,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "delivery.ts")]
pub struct Inclusion {
    pub asset_id: String,
    pub env_id: EnvId,
    pub agent_key: String,
    pub included: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<Detail<InclusionReasonId>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "delivery.ts")]
pub enum DeliveryStatus {
    Ok,
    Pending,
    Missing,
    Modified,
    Outdated,
    Conflict,
    /// 父目录或写入失败，不是外来的同名 Skill。
    Broken,
    /// 未单独写入：跨环境共用，或停用成员仍共享其他目标的副本。
    Shared,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "delivery.ts")]
pub struct Delivery {
    pub id: String,
    pub target_id: String,
    pub env_id: EnvId,
    pub path: String,
    pub status: DeliveryStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub status_detail: Option<Detail<String>>,
    pub checked_at: String,
    // 实际写入目录的分发单位，送达数量按它去重。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub unit_id: Option<String>,
    // 同环境共用真实目录的 Agent；不包含 D15 的跨环境成员。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub shared_agent_keys: Option<Vec<String>>,
    // Resources in the current successful physical copy, distinct from user choices/readiness.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub asset_ids: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "delivery.ts")]
pub struct AddCustomTargetRequest {
    pub env_id: EnvId,
    pub label: String,
    pub path: String,
}

/// F-309：为什么备份了一个副本
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "delivery.ts")]
pub enum BackupReason {
    /// 副本被改动过：改动的版本备份后恢复
    Modified,
    /// 目录里已有不是 CloudLink 创建的同名 Skill：用户点了「备份并接管」
    Takeover,
}

/// `deliveries://backed-up`：提示条「已恢复，改动的版本已备份 · 撤销」
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "delivery.ts")]
pub struct BackupEvent {
    pub backup_id: String,
    pub target_id: String,
    pub reason: BackupReason,
}
