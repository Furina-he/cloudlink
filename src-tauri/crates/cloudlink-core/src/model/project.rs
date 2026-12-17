//! 项目与工作区数据模型（PRD §3.6、F-111、F-112）。
//! 稳定 ID 与 revision 独立于资源分发选择、执行档位和远程授权；工作区路径与源码绝不写入本机总 Skill。

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::Detail;
use super::asset::{CliScopeKind, Mode};
use super::compile::CompileStatus;
use super::delegation::{ProjectExecutionPreference, ProjectRemoteAccess};
use super::delivery::{Delivery, Inclusion};
use super::env::EnvId;

/// 项目关联角色（PRD §3.6、F-112）
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "project.ts")]
pub enum ProjectLinkRole {
    SourceRepo,
    Deployment,
    Domain,
    Runtime,
    ReleaseSource,
    Dependency,
}

impl ProjectLinkRole {
    pub fn as_str(self) -> &'static str {
        match self {
            ProjectLinkRole::SourceRepo => "source-repo",
            ProjectLinkRole::Deployment => "deployment",
            ProjectLinkRole::Domain => "domain",
            ProjectLinkRole::Runtime => "runtime",
            ProjectLinkRole::ReleaseSource => "release-source",
            ProjectLinkRole::Dependency => "dependency",
        }
    }

    pub fn skill_label(self) -> &'static str {
        match self {
            ProjectLinkRole::SourceRepo => "source repo",
            ProjectLinkRole::Deployment => "deployment",
            ProjectLinkRole::Domain => "domain",
            ProjectLinkRole::Runtime => "runtime",
            ProjectLinkRole::ReleaseSource => "release source",
            ProjectLinkRole::Dependency => "dependency",
        }
    }
}

/// 关联发现来源
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "project.ts")]
pub enum ProjectLinkSource {
    Manual,
    ExistingRelation,
    WorkspaceMetadata,
    AssetProfile,
}

/// 关联确认状态
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "project.ts")]
pub enum ProjectLinkStatus {
    Confirmed,
    Candidate,
    Ignored,
}

/// 关联核实状态（F-112 AC3：关联失效时先核实）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "project.ts")]
pub enum ProjectLinkVerification {
    Valid,
    AssetMissing,
    ScopeItemMissing,
    ScopeItemExcluded,
}

/// 关联依据 ID（后端只返回 ID 与参数，界面文案在 `copy.ts` 拼装）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "project.ts")]
pub enum ProjectEvidenceId {
    Manual,
    WorkspaceGitRemote,
    WorkspacePackageRepo,
    WorkspaceCloudflareWorker,
    WorkspaceCloudflareDomain,
    WorkspaceReleaseSource,
    WorkspaceVercelProject,
    RelationDns,
    RelationSite,
    RelationDeployment,
    RelationInstance,
    RelationProxyJump,
    ServerServedHostname,
}

/// 项目与资源的关联关系
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "project.ts")]
pub struct ProjectLink {
    pub id: String,
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub scope_item_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub scope_item_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub scope_item_kind: Option<CliScopeKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub domain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub subpath: Option<String>,
    pub role: ProjectLinkRole,
    pub source: ProjectLinkSource,
    pub evidence: Detail<ProjectEvidenceId>,
    pub status: ProjectLinkStatus,
    pub verification: ProjectLinkVerification,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub note: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// 工作区可用状态（PRD §3.6：运行环境或目录变更须重新核实）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "project.ts")]
pub enum WorkspaceStatus {
    Ok,
    Missing,
    PathChanged,
    EnvUnavailable,
    SymlinkBlocked,
    Unverified,
}

/// 工作区远程授权（P11b 登记时恒为空/关闭，留待 P12 单独授权开放）
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "project.ts")]
pub struct WorkspaceRemoteAccess {
    pub enabled: bool,
    pub read_files: bool,
    pub edit_files: bool,
    pub run_commands: bool,
    pub delegate_only: bool,
    pub summary_only: bool,
}

/// 项目登记的可选本机工作区（PRD §3.6、F-111 AC1）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "project.ts")]
pub struct ProjectWorkspace {
    pub id: String,
    pub device_id: String,
    pub device_label: String,
    pub env_id: EnvId,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub canonical_fingerprint: Option<String>,
    pub mode: Mode,
    pub remote_access: WorkspaceRemoteAccess,
    pub status: WorkspaceStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub checked_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// 项目（PRD §3.6、F-112）：支持同名项目，以稳定 ID 与 revision 区分
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "project.ts")]
pub struct Project {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub revision: u64,
    pub workspaces: Vec<ProjectWorkspace>,
    pub links: Vec<ProjectLink>,
    /// P12b–c：项目远程访问权限与返回约束，初始全部关闭，独立于执行偏好
    #[serde(default)]
    pub remote_access: ProjectRemoteAccess,
    /// P12c：项目执行偏好（字段为 None 时继承全局设置）
    #[serde(default)]
    pub execution_pref: ProjectExecutionPreference,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "project.ts")]
pub struct ProjectLinkInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub id: Option<String>,
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub scope_item_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub scope_item_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub scope_item_kind: Option<CliScopeKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub domain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub subpath: Option<String>,
    pub role: ProjectLinkRole,
    pub source: ProjectLinkSource,
    pub evidence: Detail<ProjectEvidenceId>,
    pub status: ProjectLinkStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "project.ts")]
pub struct ProjectWorkspaceInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub id: Option<String>,
    pub env_id: EnvId,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "project.ts")]
pub struct ProjectInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expected_revision: Option<u64>,
    pub name: String,
    pub summary: String,
    pub workspaces: Vec<ProjectWorkspaceInput>,
    pub links: Vec<ProjectLinkInput>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "project.ts")]
pub struct ProjectDiscoverRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub project_id: Option<String>,
    pub workspaces: Vec<ProjectWorkspaceInput>,
    pub links: Vec<ProjectLinkInput>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "project.ts")]
pub struct ProjectDiscoverResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub suggested_name: Option<String>,
    pub workspaces: Vec<ProjectWorkspace>,
    pub candidates: Vec<ProjectLink>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "project.ts")]
pub struct ProjectSaveResult {
    pub project: Project,
    pub statuses: Vec<CompileStatus>,
    pub inclusions: Vec<Inclusion>,
    pub deliveries: Vec<Delivery>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "project.ts")]
pub struct ProjectDeleteResult {
    pub statuses: Vec<CompileStatus>,
    pub inclusions: Vec<Inclusion>,
    pub deliveries: Vec<Delivery>,
}
