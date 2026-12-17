//! P11c 分层自动记忆数据模型（PRD §3.5、§3.6、F-312、§8.8.3）。
//! 按全局、资产、项目分层，写前经密钥和注入检测，每次修改与回退均产生不可变修订。

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::Detail;
use super::guard::InvocationSource;

/// 记忆层级（PRD §3.5、§8.8.3）
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "memory.ts")]
pub enum MemoryScope {
    Global,
    Asset,
    Project,
}

impl MemoryScope {
    pub fn as_str(self) -> &'static str {
        match self {
            MemoryScope::Global => "global",
            MemoryScope::Asset => "asset",
            MemoryScope::Project => "project",
        }
    }
}

/// 记忆可信度分类（PRD §8.8.3：明确区分用户约定、验证事实、经验和待核实推断）
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "memory.ts")]
pub enum MemoryKind {
    UserConvention,
    VerifiedFact,
    Experience,
    Inferred,
}

impl MemoryKind {
    pub fn priority(self) -> u8 {
        match self {
            MemoryKind::UserConvention => 0,
            MemoryKind::VerifiedFact => 1,
            MemoryKind::Experience => 2,
            MemoryKind::Inferred => 3,
        }
    }

    pub fn label_en(self) -> &'static str {
        match self {
            MemoryKind::UserConvention => "user-convention",
            MemoryKind::VerifiedFact => "verified-fact",
            MemoryKind::Experience => "experience",
            MemoryKind::Inferred => "inferred",
        }
    }
}

/// 记忆条目状态
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "memory.ts")]
pub enum MemoryStatus {
    Active,
    PossiblyStale,
    Conflicted,
    Archived,
}

impl MemoryStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            MemoryStatus::Active => "active",
            MemoryStatus::PossiblyStale => "possibly-stale",
            MemoryStatus::Conflicted => "conflicted",
            MemoryStatus::Archived => "archived",
        }
    }
}

/// 记忆来源
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "memory.ts")]
pub enum MemorySource {
    User,
    Agent,
    MigrationAssetNotes,
    MigrationInbox,
    L1Maintenance,
    L2Organize,
}

/// 过期或异常标注原因 ID（文案在 `copy.ts`）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "memory.ts")]
pub enum MemoryStaleReasonId {
    ServiceMissing,
    AssetMissing,
    ProjectMissing,
    ConflictDetected,
}

/// L2 整理建议触发原因 ID
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "memory.ts")]
pub enum MemoryOrganizeReasonId {
    IndexNearLineLimit,
    IndexNearByteLimit,
    WritesSinceOrganize,
    ConflictsPresent,
    StaleEntriesPresent,
    DuplicatesSuspected,
}

/// 一条分层共享记忆
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "memory.ts")]
pub struct MemoryEntry {
    pub id: String,
    pub scope: MemoryScope,
    pub topic: String,
    pub file_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub asset_id: Option<String>,
    // 该条目提及或依赖的全部资源稳定 ID；用于严格按可见范围过滤与多资源整条隐藏。
    #[serde(default)]
    pub asset_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub project_id: Option<String>,
    pub title: String,
    pub content: String,
    pub kind: MemoryKind,
    pub status: MemoryStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub stale_reason: Option<Detail<MemoryStaleReasonId>>,
    #[serde(default)]
    pub conflict_ids: Vec<String>,
    pub source: MemorySource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub caller: Option<InvocationSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub operation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub verification_evidence: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub verified_at: Option<String>,
    // L1 规范化后的绝对日期（YYYY-MM-DD）
    pub written_date: String,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub legacy_source_key: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// 记忆不可变修订快照（PRD §3.5、§8.8.3：回退也生成新修订，保留历史）
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "memory.ts")]
pub struct MemoryRevision {
    pub id: String,
    pub entry_id: String,
    pub revision: u64,
    pub title: String,
    pub content: String,
    pub kind: MemoryKind,
    pub status: MemoryStatus,
    #[serde(default)]
    pub asset_ids: Vec<String>,
    pub source: MemorySource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub caller: Option<InvocationSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub verification_evidence: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub verified_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reverted_from_revision: Option<u64>,
    pub snapshot_path: String,
    pub created_at: String,
}

/// `MEMORY.md` 索引条目指针
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "memory.ts")]
pub struct MemoryIndexItem {
    pub id: String,
    pub scope: MemoryScope,
    pub topic: String,
    pub file_path: String,
    pub title: String,
    pub kind: MemoryKind,
    pub status: MemoryStatus,
    pub written_date: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub verified_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub asset_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub project_id: Option<String>,
    pub revision: u64,
}

/// L2 整理建议（无需另配模型服务，提示当前 Agent 去重压缩）
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "memory.ts")]
pub struct MemoryOrganizeAdvice {
    pub needed: bool,
    pub reasons: Vec<MemoryOrganizeReasonId>,
    pub writes_since_organize: u32,
    pub index_lines: u32,
    pub index_bytes: u32,
    pub conflict_count: u32,
    pub stale_count: u32,
    pub suggested_prompt: String,
}

/// 过滤并控预算后的 `MEMORY.md` 索引快照（≤ 200 行、约 20KB）
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "memory.ts")]
pub struct MemoryIndex {
    pub markdown: String,
    pub line_count: u32,
    pub byte_count: u32,
    pub line_limit: u32,
    pub byte_limit: u32,
    pub truncated: bool,
    pub entries: Vec<MemoryIndexItem>,
    pub l2_advice: MemoryOrganizeAdvice,
}

/// 旧笔记与收件箱迁移状态（支持中断后幂等重试）
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "memory.ts")]
pub struct MemoryMigrationStatus {
    pub completed: bool,
    pub migrated_asset_notes: u32,
    pub migrated_inbox_notes: u32,
    pub skipped_flagged_notes: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_run_at: Option<String>,
}

/// 桌面端共享记忆总览快照
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "memory.ts")]
pub struct MemoryOverview {
    pub sync_pending: bool,
    pub entries: Vec<MemoryEntry>,
    pub index: MemoryIndex,
    pub migration: MemoryMigrationStatus,
}

/// 新建或编辑记忆输入
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "memory.ts")]
pub struct MemoryEntryInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub idempotency_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expected_revision: Option<u64>,
    pub scope: MemoryScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub topic: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub asset_id: Option<String>,
    #[serde(default)]
    pub asset_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub project_id: Option<String>,
    pub title: String,
    pub content: String,
    pub kind: MemoryKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub verification_evidence: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub verified: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub operation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub conflicts_with: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub resolve_conflicts: Option<bool>,
}

/// 回退记忆修订请求
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "memory.ts")]
pub struct MemoryRevertRequest {
    pub entry_id: String,
    pub target_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expected_revision: Option<u64>,
}

/// L1 维护 / L2 整理确认请求
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "memory.ts")]
pub struct MemoryMaintenanceRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mark_organized: Option<bool>,
}

/// 将旧收件箱待处理笔记核对并入共享记忆的请求（不触发 Skill 重编译）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "memory.ts")]
pub struct PromoteLegacyNoteRequest {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub text: Option<String>,
}
