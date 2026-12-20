//! 资源（PRD 3.3）：服务器（SSH，`type: "vps"`）和云平台（CLI，`type: "cli"`）

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::env::EnvId;

/// 判别字段 `type` 的取值。两类资源各自带一个只接受固定字面量的标记，
/// 这样 `Asset` 用 untagged 反序列化时不会把一类误认成另一类
macro_rules! literal_tag {
    ($name:ident, $lit:literal) => {
        #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
        pub enum $name {
            #[default]
            #[serde(rename = $lit)]
            Tag,
        }
    };
}
literal_tag!(VpsTag, "vps");
literal_tag!(CliTag, "cli");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "asset.ts")]
pub enum AssetType {
    Vps,
    Cli,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "asset.ts")]
pub enum CliProvider {
    Cloudflare,
    Vercel,
    Oracle,
    /// F-110（2026-11-08）：GitHub 作为云平台 CLI 接入，开放范围是仓库
    Github,
}

impl CliProvider {
    pub fn as_str(self) -> &'static str {
        match self {
            CliProvider::Cloudflare => "cloudflare",
            CliProvider::Vercel => "vercel",
            CliProvider::Oracle => "oracle",
            CliProvider::Github => "github",
        }
    }
    pub fn binary(self) -> CliBinary {
        match self {
            CliProvider::Cloudflare => CliBinary::Cf,
            CliProvider::Vercel => CliBinary::Vercel,
            CliProvider::Oracle => CliBinary::Oci,
            CliProvider::Github => CliBinary::Gh,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "asset.ts")]
pub enum FieldSource {
    Manual,
    Probe,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "asset.ts")]
pub enum ProbeState {
    Never,
    Ok,
    Stale,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "asset.ts")]
pub enum Mode {
    /// Legacy inputs are conservatively interpreted as confirmation, never automation.
    #[serde(alias = "read-only", alias = "standard")]
    ConfirmChanges,
    AutoOps,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::ConfirmChanges => "confirm-changes",
            Mode::AutoOps => "auto-ops",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "asset.ts")]
pub enum ConnectionSource {
    Managed,
    Imported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "asset.ts")]
pub enum AuthMethod {
    Key,
    Agent,
    Password,
}

impl AuthMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            AuthMethod::Key => "key",
            AuthMethod::Agent => "agent",
            AuthMethod::Password => "password",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "asset.ts")]
pub struct ResolvedConnection {
    pub hostname: String,
    pub user: String,
    pub port: u16,
    pub proxy_jump: Option<String>,
    pub resolved_at: String,
}

/// 按运行环境分别记录的私钥路径
pub type IdentityFiles = BTreeMap<EnvId, String>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "asset.ts")]
pub struct AssetAuth {
    pub method: AuthMethod,
    #[ts(type = "Partial<Record<EnvId, string>>")]
    pub identity_file: IdentityFiles,
    pub generated_by_cloud_link: bool,
    pub password_saved: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "asset.ts")]
pub struct ConnectionVerified {
    pub ok: bool,
    pub at: String,
    pub env_ids: Vec<EnvId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "asset.ts")]
pub struct AssetConnection {
    pub source: ConnectionSource,
    pub ssh_alias: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub auth: Option<AssetAuth>,
    // managed 时总是输出（可能为 null）；imported 时不输出
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "super::double_option"
    )]
    #[ts(optional, type = "string | null")]
    pub proxy_jump: Option<Option<String>>,
    pub defined_in: Vec<EnvId>,
    pub resolved: Option<ResolvedConnection>,
    pub verified: Option<ConnectionVerified>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "asset.ts")]
pub struct AssetAgent {
    pub agents: Vec<String>,
    pub mode: Mode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "asset.ts")]
pub enum PanelType {
    #[serde(rename = "1panel")]
    OnePanel,
    Bt,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "asset.ts")]
pub struct PanelInfo {
    #[serde(rename = "type")]
    pub kind: PanelType,
    pub install_path: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "asset.ts")]
pub struct AssetFacts {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub os: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub kernel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub arch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cpu_cores: Option<u32>,
    #[serde(rename = "memoryTotalMiB", default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub memory_total_mib: Option<u32>,
    #[serde(rename = "diskTotalGiB", default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub disk_total_gib: Option<u32>,
    // 没有探测过时不输出；探测过、没有面板时为 null
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "super::double_option"
    )]
    #[ts(optional, type = "PanelInfo | null")]
    pub panel: Option<Option<PanelInfo>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "asset.ts")]
pub struct AssetPath {
    pub key: String,
    pub label: String,
    pub path: String,
    pub source: FieldSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub repo_source: Option<RepoSource>,
}

/// Only the public GitHub origin identity is retained. URL credentials, deploy-hook
/// URLs, gitCredentialId and arbitrary CLI response fields never enter the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export, export_to = "asset.ts")]
pub struct RepoSource {
    pub host: String,
    pub owner: String,
    pub repo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub repo_id: Option<String>,
}

impl RepoSource {
    pub fn valid(&self) -> bool {
        super::github::valid_github_host(&self.host)
            && super::github::valid_github_owner(&self.owner)
            && !self.repo.is_empty()
            && self.repo.len() <= 100
            && self.repo != "."
            && self.repo != ".."
            && self
                .repo
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
            && self.repo_id.as_ref().is_none_or(|id| {
                !id.is_empty()
                    && id.len() <= 133
                    && (id.len() <= 20 && id.bytes().all(|byte| byte.is_ascii_digit())
                        || super::github::valid_github_ids(std::slice::from_ref(id)))
            })
    }

    pub fn from_remote(remote: &str, allowed_hosts: &[String]) -> Option<Self> {
        if remote.len() > 2048
            || remote
                .chars()
                .any(|character| character.is_control() || character.is_whitespace())
            || remote.contains(['?', '#', '%', '\\'])
        {
            return None;
        }
        let (host, path) = if let Some(remote) = remote.strip_prefix("git@") {
            remote.split_once(':')?
        } else if let Some(remote) = remote.strip_prefix("https://") {
            if remote.contains('@') {
                return None;
            }
            remote.split_once('/')?
        } else if let Some(remote) = remote.strip_prefix("ssh://git@") {
            remote.split_once('/')?
        } else {
            return None;
        };
        let host = host
            .strip_suffix(":443")
            .or_else(|| host.strip_suffix(":22"))
            .unwrap_or(host)
            .to_ascii_lowercase();
        let host = if host == "ssh.github.com"
            && allowed_hosts
                .iter()
                .any(|allowed| allowed.eq_ignore_ascii_case("github.com"))
        {
            "github.com".to_string()
        } else {
            host
        };
        if !allowed_hosts.iter().any(|allowed| allowed.eq_ignore_ascii_case(&host)) {
            return None;
        }
        let (owner, repo) = path.strip_suffix(".git").unwrap_or(path).split_once('/')?;
        let source = Self {
            host,
            owner: owner.into(),
            repo: repo.into(),
            repo_id: None,
        };
        source.valid().then_some(source)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "asset.ts")]
pub enum Proto {
    Tcp,
    Udp,
}

impl Proto {
    pub fn as_str(self) -> &'static str {
        match self {
            Proto::Tcp => "tcp",
            Proto::Udp => "udp",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "asset.ts")]
pub struct PortMapping {
    pub host_ip: String,
    pub host_port: u16,
    pub container_port: u16,
    pub proto: Proto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "asset.ts")]
pub enum ServiceKind {
    Docker,
    Systemd,
}

impl ServiceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ServiceKind::Docker => "docker",
            ServiceKind::Systemd => "systemd",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "asset.ts")]
pub struct Service {
    pub kind: ServiceKind,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub image: Option<String>,
    pub ports: Vec<PortMapping>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub role: Option<String>,
    pub critical: bool,
    pub source: FieldSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_seen_at: Option<String>,
    pub missing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub sanitized: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "asset.ts")]
pub struct ListeningPort {
    pub addr: String,
    pub port: u16,
    pub proto: Proto,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "asset.ts")]
pub struct GuardrailRule {
    pub id: String,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "asset.ts")]
pub struct Guardrails {
    pub rules: Vec<GuardrailRule>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "asset.ts")]
pub struct ExportFlags {
    pub resolved_connection: bool,
    pub listening_ports: bool,
    pub image: bool,
}

impl Default for ExportFlags {
    /// F-105：解析后的连接信息和监听端口默认关，镜像版本默认开
    fn default() -> Self {
        ExportFlags {
            resolved_connection: false,
            listening_ports: false,
            image: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "asset.ts")]
pub struct AssetProbeInfo {
    pub last_run_id: Option<String>,
    pub last_success_at: Option<String>,
    pub status: ProbeState,
}

impl Default for AssetProbeInfo {
    fn default() -> Self {
        AssetProbeInfo {
            last_run_id: None,
            last_success_at: None,
            status: ProbeState::Never,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "asset.ts")]
pub struct ServerAsset {
    #[serde(rename = "type")]
    #[ts(rename = "type", type = "\"vps\"")]
    pub tag: VpsTag,
    pub id: String,
    pub name: String,
    pub summary: String,
    pub agent: AssetAgent,
    pub guardrails: Guardrails,
    pub notes: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub region: Option<String>,
    pub tags: Vec<String>,
    pub connection: AssetConnection,
    pub facts: AssetFacts,
    pub paths: Vec<AssetPath>,
    pub services: Vec<Service>,
    pub served_hostnames: Vec<String>,
    pub listening_ports: Vec<ListeningPort>,
    pub export: ExportFlags,
    pub probe: AssetProbeInfo,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "asset.ts")]
pub struct CliEnvState {
    pub installed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub path: Option<String>,
    pub authenticated: bool,
    pub expired: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub accounts: Option<Vec<String>>,
    pub checked_at: String,
}

/// F-104 AC2（P9b）：前端只传 provider / 环境 / 安装方式，命令由后端查固定表
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "asset.ts")]
pub struct CliSetupRequest {
    pub provider: CliProvider,
    pub env_id: EnvId,
    pub method: String,
}

/// 返回这次设置的 ID 和初始阶段，避免事件先于 IPC 返回时界面闪空
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "asset.ts")]
pub struct CliSetupStarted {
    pub id: String,
    pub state: CliSetupState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub step: Option<CliSetupStep>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "asset.ts")]
pub enum CliSetupState {
    WaitingInstall,
    WaitingLogin,
    Ready,
    Failed,
    TimedOut,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "asset.ts")]
pub enum CliSetupStep {
    Install,
    Login,
}

/// `cli-setup://changed`：阶段进度，命令结果仍以重新检测为准
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "asset.ts")]
pub struct CliSetupChangedEvent {
    pub id: String,
    pub provider: CliProvider,
    pub env_id: EnvId,
    pub state: CliSetupState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub step: Option<CliSetupStep>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "asset.ts")]
pub enum CliScopeKind {
    Zone,
    Worker,
    Pages,
    Project,
    Instance,
    /// GitHub 仓库（F-110 AC1）
    Repo,
}

/// GitHub 仓库的可见性（F-110 AC1）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "asset.ts")]
pub enum RepoVisibility {
    Public,
    Private,
    Internal,
}

impl RepoVisibility {
    pub fn as_str(self) -> &'static str {
        match self {
            RepoVisibility::Public => "public",
            RepoVisibility::Private => "private",
            RepoVisibility::Internal => "internal",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "asset.ts")]
pub struct CliScopeItem {
    pub id: String,
    pub kind: CliScopeKind,
    pub name: String,
    pub selected: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub linked_asset_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub address: Option<String>,
    /// 仓库的默认分支（只有 repo）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub default_branch: Option<String>,
    /// 仓库的可见性（只有 repo）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub visibility: Option<RepoVisibility>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub repo_source: Option<RepoSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub oci: Option<OciInstanceMetadata>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "asset.ts")]
pub struct OciInstanceMetadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub region: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub shape: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub lifecycle_state: Option<String>,
    pub observed_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "asset.ts")]
pub enum CliBinary {
    /// 2026-11-19（P9c）：Cloudflare 的 CLI 由 wrangler 换成 cf。旧数据里的
    /// `"wrangler"` 仍能读出，序列化统一写 `"cf"`，不需要数据库迁移。
    #[serde(alias = "wrangler")]
    Cf,
    Vercel,
    Oci,
    Gh,
}

impl CliBinary {
    pub fn as_str(self) -> &'static str {
        match self {
            CliBinary::Cf => "cf",
            CliBinary::Vercel => "vercel",
            CliBinary::Oci => "oci",
            CliBinary::Gh => "gh",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "asset.ts")]
pub struct CliInfo {
    pub binary: CliBinary,
    #[ts(type = "Partial<Record<EnvId, CliEnvState>>")]
    pub env_states: BTreeMap<EnvId, CliEnvState>,
    pub scope: Vec<CliScopeItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "asset.ts")]
pub enum CloudScopeMode {
    Auto,
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "asset.ts")]
pub enum CloudSnapshotStatus {
    Complete,
    Partial,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "asset.ts")]
pub struct CloudScopeConfig {
    pub mode: CloudScopeMode,
    pub excluded_ids: Vec<String>,
    pub selected_ids: Vec<String>,
    pub snapshot_status: CloudSnapshotStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub snapshot_error_id: Option<super::misc::IpcErrorId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub checked_at: Option<String>,
    pub revision: u64,
}

impl CloudScopeConfig {
    pub fn auto_default() -> Self {
        Self {
            mode: CloudScopeMode::Auto,
            excluded_ids: Vec::new(),
            selected_ids: Vec::new(),
            snapshot_status: CloudSnapshotStatus::Complete,
            snapshot_error_id: None,
            checked_at: None,
            revision: 1,
        }
    }

    pub fn legacy(scope: &[CliScopeItem]) -> Self {
        let mut selected_ids: Vec<String> = scope.iter().filter(|i| i.selected).map(|i| i.id.clone()).collect();
        selected_ids.sort();
        selected_ids.dedup();
        Self {
            mode: CloudScopeMode::Manual,
            excluded_ids: Vec::new(),
            selected_ids,
            snapshot_status: CloudSnapshotStatus::Complete,
            snapshot_error_id: None,
            checked_at: None,
            revision: 1,
        }
    }

    pub fn includes(&self, id: &str) -> bool {
        match self.mode {
            CloudScopeMode::Auto => !self.excluded_ids.iter().any(|x| x == id),
            CloudScopeMode::Manual => self.selected_ids.iter().any(|x| x == id),
        }
    }

    pub fn canonicalize(&mut self) {
        self.excluded_ids.sort();
        self.excluded_ids.dedup();
        self.selected_ids.sort();
        self.selected_ids.dedup();
    }

    /// Timestamps and snapshot diagnostics do not change authority and must not advance
    /// revision or invalidate pending approvals.
    pub fn same_authority(&self, other: &Self) -> bool {
        let mut left = self.clone();
        let mut right = other.clone();
        left.canonicalize();
        right.canonicalize();
        left.mode == right.mode && left.excluded_ids == right.excluded_ids && left.selected_ids == right.selected_ids
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export, export_to = "asset.ts")]
pub struct CloudScopeCreateInput {
    pub mode: CloudScopeMode,
    pub selected_ids: Vec<String>,
    pub excluded_ids: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export, export_to = "asset.ts")]
pub struct CloudScopeSaveRequest {
    pub asset_id: String,
    pub expected_revision: u64,
    pub mode: CloudScopeMode,
    pub selected_ids: Vec<String>,
    pub excluded_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "asset.ts")]
pub struct CliAsset {
    #[serde(rename = "type")]
    #[ts(rename = "type", type = "\"cli\"")]
    pub tag: CliTag,
    pub id: String,
    pub name: String,
    pub summary: String,
    pub agent: AssetAgent,
    pub guardrails: Guardrails,
    pub notes: String,
    pub created_at: String,
    pub updated_at: String,
    pub cli_provider: CliProvider,
    pub handle: String,
    pub account: Option<String>,
    pub cli: CliInfo,
    // F-104 (2026-11-21): dynamic auto/manual scope for Cloudflare, Vercel, and Oracle Cloud.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cloud_scope: Option<CloudScopeConfig>,
    // F-110: stable resource ownership is independent from the active gh login.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub github: Option<super::github::GithubConfig>,
}

impl CliAsset {
    /// Returns the explicit cloud scope config, or conservatively derives manual mode from legacy scope.
    pub fn effective_cloud_scope(&self) -> CloudScopeConfig {
        self.cloud_scope
            .clone()
            .unwrap_or_else(|| CloudScopeConfig::legacy(&self.cli.scope))
    }

    /// A valid login does not authorize an incomplete or unbound repository scope.
    pub fn github_scope_ready(&self, env_id: &EnvId) -> bool {
        self.github.as_ref().is_some_and(|config| {
            !config.migration_pending
                && config.owner.as_ref().is_some_and(|owner| {
                    config.env_states.get(env_id).is_some_and(|snapshot| {
                        snapshot.status == super::github::GithubSnapshotStatus::Complete
                            && snapshot.identity.is_some()
                            && snapshot.owner.as_ref().is_some_and(|actual| actual.id == owner.id)
                    })
                })
        })
    }

    /// Retains previously delivered targets when identity/owner remain consistent and only
    /// repository enumeration timed out (`partial` / `scope-timeout`); never retains on `denied`.
    pub fn github_scope_retained(&self, env_id: &EnvId) -> bool {
        self.github.as_ref().is_some_and(|config| {
            !config.migration_pending
                && config.owner.as_ref().is_some_and(|owner| {
                    config.env_states.get(env_id).is_some_and(|snapshot| {
                        snapshot.status == super::github::GithubSnapshotStatus::Partial
                            && snapshot.reason_id.as_deref() == Some("scope-timeout")
                            && snapshot.last_complete_at.is_some()
                            && snapshot.identity.is_some()
                            && snapshot.owner.as_ref().is_some_and(|actual| actual.id == owner.id)
                    })
                })
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(untagged)]
#[ts(export, export_to = "asset.ts")]
#[allow(
    clippy::large_enum_variant,
    reason = "数据模型，按引用传递；装箱会让 serde 与 ts-rs 的结构变复杂"
)]
pub enum Asset {
    Vps(ServerAsset),
    Cli(CliAsset),
}

impl Asset {
    pub fn id(&self) -> &str {
        match self {
            Asset::Vps(a) => &a.id,
            Asset::Cli(a) => &a.id,
        }
    }
    pub fn kind(&self) -> AssetType {
        match self {
            Asset::Vps(_) => AssetType::Vps,
            Asset::Cli(_) => AssetType::Cli,
        }
    }
    /// Skill 里的名字：服务器取别名，云平台取标识（前端 `handleOf`）
    pub fn handle(&self) -> &str {
        match self {
            Asset::Vps(a) => &a.connection.ssh_alias,
            Asset::Cli(a) => &a.handle,
        }
    }
    pub fn name(&self) -> &str {
        match self {
            Asset::Vps(a) => &a.name,
            Asset::Cli(a) => &a.name,
        }
    }
    pub fn summary(&self) -> &str {
        match self {
            Asset::Vps(a) => &a.summary,
            Asset::Cli(a) => &a.summary,
        }
    }
    pub fn agent(&self) -> &AssetAgent {
        match self {
            Asset::Vps(a) => &a.agent,
            Asset::Cli(a) => &a.agent,
        }
    }
    pub fn agent_mut(&mut self) -> &mut AssetAgent {
        match self {
            Asset::Vps(a) => &mut a.agent,
            Asset::Cli(a) => &mut a.agent,
        }
    }
    pub fn guardrails(&self) -> &Guardrails {
        match self {
            Asset::Vps(a) => &a.guardrails,
            Asset::Cli(a) => &a.guardrails,
        }
    }
    pub fn notes(&self) -> &str {
        match self {
            Asset::Vps(a) => &a.notes,
            Asset::Cli(a) => &a.notes,
        }
    }
    pub fn created_at(&self) -> &str {
        match self {
            Asset::Vps(a) => &a.created_at,
            Asset::Cli(a) => &a.created_at,
        }
    }
    pub fn as_server(&self) -> Option<&ServerAsset> {
        match self {
            Asset::Vps(a) => Some(a),
            Asset::Cli(_) => None,
        }
    }
    pub fn as_cli(&self) -> Option<&CliAsset> {
        match self {
            Asset::Cli(a) => Some(a),
            Asset::Vps(_) => None,
        }
    }
}

/// 录入的连接（save_asset）。imported 只有别名，连接信息由用户的 ssh config 维护
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "source", rename_all = "camelCase", rename_all_fields = "camelCase")]
#[ts(export, export_to = "asset.ts")]
pub enum ConnectionInput {
    Managed {
        ssh_alias: String,
        host: String,
        port: u16,
        user: String,
        auth: AuthInput,
        proxy_jump: Option<String>,
        defined_in: Vec<EnvId>,
    },
    Imported {
        ssh_alias: String,
    },
}

impl ConnectionInput {
    pub fn ssh_alias(&self) -> &str {
        match self {
            ConnectionInput::Managed { ssh_alias, .. } | ConnectionInput::Imported { ssh_alias } => ssh_alias,
        }
    }
}

/// `Pick<AssetAuth, "method" | "identityFile">`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "asset.ts")]
pub struct AuthInput {
    pub method: AuthMethod,
    #[ts(type = "Partial<Record<EnvId, string>>")]
    pub identity_file: IdentityFiles,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "asset.ts")]
pub struct ServerAssetInput {
    #[serde(rename = "type")]
    #[ts(rename = "type", type = "\"vps\"")]
    pub tag: VpsTag,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub id: Option<String>,
    pub name: String,
    pub summary: String,
    pub guardrails: Guardrails,
    pub notes: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub region: Option<String>,
    pub tags: Vec<String>,
    pub connection: ConnectionInput,
    pub facts: AssetFacts,
    pub paths: Vec<AssetPath>,
    pub services: Vec<Service>,
    pub served_hostnames: Vec<String>,
    pub listening_ports: Vec<ListeningPort>,
    pub export: ExportFlags,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub test_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "asset.ts")]
pub struct CliAssetInput {
    #[serde(rename = "type")]
    #[ts(rename = "type", type = "\"cli\"")]
    pub tag: CliTag,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub id: Option<String>,
    pub name: String,
    pub summary: String,
    pub guardrails: Guardrails,
    pub notes: String,
    pub cli_provider: CliProvider,
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub scope: Option<Vec<CliScopeItem>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cloud_scope: Option<CloudScopeCreateInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub github: Option<super::github::GithubCreateInput>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(untagged)]
#[ts(export, export_to = "asset.ts")]
#[allow(clippy::large_enum_variant, reason = "同 Asset")]
pub enum AssetInput {
    Vps(ServerAssetInput),
    Cli(CliAssetInput),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "asset.ts")]
pub struct ImportHost {
    pub alias: String,
    pub defined_in: Vec<EnvId>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untagged_asset_respects_type_literal() {
        let cli = serde_json::json!({
            "type": "cli", "id": "ast_1", "name": "Cloudflare", "summary": "",
            "agent": { "agents": [], "mode": "confirm-changes" }, "guardrails": { "rules": [] }, "notes": "",
            "createdAt": "2026-11-01T00:00:00Z", "updatedAt": "2026-11-01T00:00:00Z",
            "cliProvider": "cloudflare", "handle": "cloudflare", "account": null,
            "cli": { "binary": "cf", "envStates": {}, "scope": [] }
        });
        let a: Asset = serde_json::from_value(cli.clone()).unwrap();
        assert_eq!(a.kind(), AssetType::Cli);
        assert_eq!(serde_json::to_value(&a).unwrap(), cli);
        // Legacy snapshots containing the removed `production` field deserialize cleanly and drop it on write.
        let mut legacy = cli.clone();
        legacy["production"] = serde_json::Value::Bool(true);
        let parsed: Asset = serde_json::from_value(legacy).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), cli);
        let mut wrong = cli;
        wrong["type"] = "vps".into();
        assert!(serde_json::from_value::<Asset>(wrong).is_err());
    }

    #[test]
    fn repository_origin_projection_rejects_credentials_unknown_hosts_and_injection() {
        let hosts = vec!["github.com".to_string(), "git.example.com".to_string()];
        for remote in [
            "git@github.com:acme/app.git",
            "https://github.com/acme/app.git",
            "ssh://git@ssh.github.com:443/acme/app.git",
        ] {
            let source = RepoSource::from_remote(remote, &hosts).unwrap();
            assert_eq!(
                (source.host.as_str(), source.owner.as_str(), source.repo.as_str()),
                ("github.com", "acme", "app")
            );
        }
        for remote in [
            "https://token@github.com/acme/app.git",
            "https://user:pass@github.com/acme/app.git",
            "git@unknown.example:acme/app.git",
            "https://github.com/acme/app.git?token=fake",
            "https://github.com/acme/%61pp.git",
            "https://github.com/acme/..",
            "git@github.com:acme/app.git\n@@status git 0",
        ] {
            assert!(RepoSource::from_remote(remote, &hosts).is_none(), "{remote:?}");
        }
    }

    #[test]
    fn connection_input_is_tagged_by_source() {
        let v = serde_json::json!({ "source": "imported", "sshAlias": "sg-db" });
        let c: ConnectionInput = serde_json::from_value(v).unwrap();
        assert_eq!(c.ssh_alias(), "sg-db");
    }
}
