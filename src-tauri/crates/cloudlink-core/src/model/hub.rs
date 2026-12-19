//! P13a–c 自托管 Hub、双向同步、离机能力预览、离机 SSH、云平台官方 API 适配器与远程执行端数据模型（PRD F-313–315、§8.8.5）。
//! 配对密钥、云平台 API Token 与 OCI 私钥等凭据绝不落盘 SQLite，统一走受保护凭据通道。

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::asset::CliProvider;
use super::delivery::AgentBrand;
use super::env::EnvId;

/// 远程接入运行方式：模式 A 本机隧道（电脑在线时使用）vs 模式 B 自托管 Hub（电脑关机后也能使用）
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "hub.ts")]
pub enum RemoteRunningMode {
    #[default]
    LocalTunnel,
    SelfHostedHub,
}

/// 桌面端到自托管 Hub 的双向认证 `wss://` 通道状态
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "hub.ts")]
pub enum HubConnectionState {
    #[default]
    Disconnected,
    Connecting,
    Connected,
    Reconnecting,
    Error,
}

/// 同步与撤销确认状态
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "hub.ts")]
pub enum HubSyncState {
    #[default]
    Idle,
    Syncing,
    Synced,
    PendingSync,
    Conflict,
    Error,
}

/// VPS 一键部署形态
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "hub.ts")]
pub enum HubDeployMode {
    #[default]
    SystemdBinary,
    Docker,
}

/// Hub 公网入口 TLS 方式
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "hub.ts")]
pub enum HubTlsMode {
    #[default]
    Acme,
    Tunnel,
    ReverseProxy,
}

/// 并发编辑冲突实体类型
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "hub.ts")]
pub enum HubSyncEntityKind {
    Memory,
    MemoryLink,
    Task,
    Handoff,
    Project,
}

/// 冲突解决策略
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "hub.ts")]
pub enum HubConflictResolution {
    KeepLocal,
    KeepRemote,
    KeepBoth,
}

/// 逐资源离机能力状态（PRD §8.8.5）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "hub.ts")]
pub enum OfflineCapabilityStatus {
    AvailableOffline,
    RequiresDesktop,
    PendingSync,
    Unavailable,
}

/// 离机预览条目类型
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "hub.ts")]
pub enum OfflineResourceKind {
    Vps,
    Cli,
    Workspace,
    Executor,
}

/// 离机能力原因 ID（前端文案由 `copy.ts` 映射，后端不返回中文句子）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "hub.ts")]
pub enum OfflineReasonId {
    HubSshReady,
    CloudApiReady,
    RemoteExecutorReady,
    DesktopWorkspaceOnly,
    DesktopExecutorOnly,
    SshOfflineDisabled,
    CloudApiUnconfigured,
    CloudCredentialInvalid,
    CloudIdentityMismatch,
    RevocationPending,
    SyncPending,
    HubDisconnected,
    ExecutorUnverified,
}

/// 云平台离机认证形态：单行 Token vs OCI 签名身份材料（PRD §8.8.5）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "hub.ts")]
pub enum CloudOfflineAuthKind {
    BearerToken,
    OciSignedKey,
}

/// 云平台离机凭据核验状态
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "hub.ts")]
pub enum CloudOfflineCredentialStatus {
    #[default]
    Unconfigured,
    Verified,
    Invalid,
    Expired,
    IdentityMismatch,
    Unreachable,
}

/// 桌面端持久化 Hub 配置（不含配对密钥明文）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "hub.ts")]
pub struct HubConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub hub_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub hub_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub deployed_asset_id: Option<String>,
    #[serde(default)]
    pub deploy_mode: HubDeployMode,
    #[serde(default)]
    pub tls_mode: HubTlsMode,
    /// 配对密钥只存系统凭据库，此处仅标记是否已配置
    #[serde(default)]
    pub pairing_configured: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub hub_ssh_public_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub hub_ssh_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_synced_at: Option<String>,
    #[serde(default)]
    pub last_sync_seq: u64,
    #[serde(default = "default_revision")]
    pub revision: u64,
}

fn default_revision() -> u64 {
    1
}

impl Default for HubConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            hub_id: None,
            hub_url: None,
            deployed_asset_id: None,
            deploy_mode: HubDeployMode::SystemdBinary,
            tls_mode: HubTlsMode::Acme,
            pairing_configured: false,
            hub_ssh_public_key: None,
            hub_ssh_fingerprint: None,
            last_synced_at: None,
            last_sync_seq: 0,
            revision: 1,
        }
    }
}

/// 桌面端与 Hub 运行状态快照
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "hub.ts")]
pub struct HubRuntimeStatus {
    pub connection_state: HubConnectionState,
    pub sync_state: HubSyncState,
    #[serde(default)]
    pub desktop_online_on_hub: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub hub_version: Option<String>,
    #[serde(default)]
    pub hub_reachable: bool,
    /// 本地已撤销客户端/权限但尚未收到 Hub 确认回执的条目数
    #[serde(default)]
    pub pending_revocations: u32,
    #[serde(default)]
    pub pending_sync_items: u32,
    #[serde(default)]
    pub unresolved_conflicts: u32,
    #[serde(default)]
    pub reconnect_attempt: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub next_retry_sec: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_synced_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_error_id: Option<String>,
    pub checked_at: String,
}

impl HubRuntimeStatus {
    pub fn disconnected(checked_at: String, last_synced_at: Option<String>) -> Self {
        Self {
            connection_state: HubConnectionState::Disconnected,
            sync_state: HubSyncState::Idle,
            desktop_online_on_hub: false,
            hub_version: None,
            hub_reachable: false,
            pending_revocations: 0,
            pending_sync_items: 0,
            unresolved_conflicts: 0,
            reconnect_attempt: 0,
            next_retry_sec: None,
            last_synced_at,
            last_error_id: None,
            checked_at,
        }
    }
}

/// 并发编辑冲突记录（保留两端版本，提示用户核对）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "hub.ts")]
pub struct HubSyncConflict {
    pub id: String,
    pub entity_kind: HubSyncEntityKind,
    pub entity_id: String,
    pub title: String,
    pub local_revision: u64,
    pub remote_revision: u64,
    pub local_summary: String,
    pub remote_summary: String,
    pub local_updated_at: String,
    pub remote_updated_at: String,
    pub detected_at: String,
    #[serde(default)]
    pub resolved: bool,
}

/// 逐资源离机能力预览（与关机后实测能力严格一致）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "hub.ts")]
pub struct OfflineResourcePreview {
    pub kind: OfflineResourceKind,
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub project_name: Option<String>,
    pub status: OfflineCapabilityStatus,
    pub reason_id: OfflineReasonId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub verified_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub detail: Option<String>,
}

/// 单台 SSH 服务器的离机访问配置（逐台启用，仅启用后才安装 Hub 专属 ed25519 公钥）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "hub.ts")]
pub struct OfflineServerAccess {
    pub asset_id: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub key_installed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub key_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub verified_at: Option<String>,
    #[serde(default)]
    pub sync_state: HubSyncState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_error_id: Option<String>,
    #[serde(default = "default_revision")]
    pub revision: u64,
}

/// 单个云平台的离机官方 REST 适配器配置（不含明文 Token 或 OCI 私钥）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "hub.ts")]
pub struct OfflineCloudAdapterConfig {
    pub asset_id: String,
    pub provider: CliProvider,
    #[serde(default)]
    pub enabled: bool,
    pub auth_kind: CloudOfflineAuthKind,
    #[serde(default)]
    pub credential_configured: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub verified_identity: Option<String>,
    #[serde(default)]
    pub verified_operations: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub oci_tenancy_ocid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub oci_user_ocid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub oci_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub oci_region: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub api_base_url: Option<String>,
    #[serde(default)]
    pub status: CloudOfflineCredentialStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_error_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub verified_at: Option<String>,
    #[serde(default)]
    pub sync_state: HubSyncState,
    #[serde(default = "default_revision")]
    pub revision: u64,
}

/// 自托管 Hub 桌面总览快照
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "hub.ts")]
pub struct HubOverview {
    pub config: HubConfig,
    pub status: HubRuntimeStatus,
    pub offline_servers: Vec<OfflineServerAccess>,
    pub offline_clouds: Vec<OfflineCloudAdapterConfig>,
    pub previews: Vec<OfflineResourcePreview>,
    pub conflicts: Vec<HubSyncConflict>,
}

/// 选择已验证 VPS 一键部署自托管 Hub 请求
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "hub.ts")]
pub struct DeployHubRequest {
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub domain: Option<String>,
    pub tls_mode: HubTlsMode,
    pub deploy_mode: HubDeployMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub listen_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tunnel_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expected_revision: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "hub.ts")]
pub struct DeployHubResult {
    pub overview: HubOverview,
    pub hub_url: String,
    pub deployed_steps: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub dry_run_script: Option<String>,
}

/// 配对已有自托管 Hub 请求
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "hub.ts")]
pub struct PairHubRequest {
    pub hub_url: String,
    pub pairing_secret: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub hub_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tls_mode: Option<HubTlsMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub deployed_asset_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub deploy_mode: Option<HubDeployMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expected_revision: Option<u64>,
}

/// 逐台启用或撤回 SSH 离机访问（安装/撤回 Hub 专属 ed25519 公钥）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "hub.ts")]
pub struct SetOfflineServerAccessRequest {
    pub asset_id: String,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expected_revision: Option<u64>,
}

/// 配置云平台离机官方 REST 适配器凭据
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "hub.ts")]
pub struct SaveOfflineCloudAdapterRequest {
    pub asset_id: String,
    pub enabled: bool,
    /// Cloudflare / Vercel / GitHub 单行 API Token（传空字符串表示清除，None 表示保留原值）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub api_token: Option<String>,
    /// OCI 签名身份字段（仅 provider == oracle 使用）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub oci_tenancy_ocid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub oci_user_ocid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub oci_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub oci_region: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub oci_private_key_pem: Option<String>,
    /// 可选自定义或测试 API 端点覆盖
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub api_base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expected_revision: Option<u64>,
}

/// 解决并发同步冲突
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "hub.ts")]
pub struct ResolveHubConflictRequest {
    pub conflict_id: String,
    pub resolution: HubConflictResolution,
}

/// 登记远程执行端（P13b/P13c：按设备独立登记，须额外验证，Hub 在线不等于执行端可用）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "hub.ts")]
pub struct RegisterRemoteExecutorRequest {
    pub device_id: String,
    pub device_label: String,
    pub env_id: EnvId,
    pub agent: AgentBrand,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub endpoint_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ssh_asset_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub binary_path: Option<String>,
    #[serde(default)]
    pub experimental: bool,
}

/// 核验已登记远程执行端请求
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "hub.ts")]
pub struct VerifyRemoteExecutorRequest {
    pub executor_id: String,
}
