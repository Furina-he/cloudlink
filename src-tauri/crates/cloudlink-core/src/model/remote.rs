//! P12a–b 远程接入（MCP、OAuth 2.1、托管 cloudflared 隧道与按客户端授权）数据模型（PRD §3.6、F-313、§8.8.4）。
//! 远程入口与各资源远程授权初始均关闭；新增资源默认只同步给本机目标，绝不自动开放给远程客户端。

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::hub::{HubSyncState, RemoteRunningMode};

/// 隧道模式：Quick 临时域名或 Named 固定域名（PRD §8.8.4）
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "remote.ts")]
pub enum RemoteTunnelMode {
    #[default]
    Quick,
    Named,
}

/// 托管 `cloudflared` 状态机（PRD §8.8.4）
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "remote.ts")]
pub enum RemoteTunnelState {
    #[default]
    Stopped,
    Starting,
    Running,
    Reconnecting,
    Error,
}

/// `cloudflared` 二进制检测与按需下载状态
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "remote.ts")]
pub struct CloudflaredStatus {
    pub installed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub version: Option<String>,
    /// true 表示位于 `~/.cloudlink/bin/` 的受管副本；false 表示系统 PATH 中已安装的副本
    pub managed: bool,
    #[serde(default)]
    pub downloading: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error_id: Option<String>,
}

/// 远程接入持久化配置（不含任何明文令牌或隧道 Token）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "remote.ts")]
pub struct RemoteConfig {
    /// 远程入口默认关闭（PRD F-313 AC1）
    #[serde(default)]
    pub enabled: bool,
    /// 运行方式：模式 A 本机隧道（默认）或模式 B 自托管 Hub（P13a）
    #[serde(default)]
    pub running_mode: RemoteRunningMode,
    #[serde(default)]
    pub tunnel_mode: RemoteTunnelMode,
    /// Named Tunnel Token 保存在凭据库，此处只记录是否已配置
    #[serde(default)]
    pub named_tunnel_token_configured: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub named_tunnel_hostname: Option<String>,
    /// 0 表示由操作系统在 `127.0.0.1` 上自动分配空闲端口
    #[serde(default)]
    pub public_port: u16,
    /// 默认关闭：仅放行部分网页客户端校验 URL 时的 `initialize` 探测，`tools/list` 与 `tools/call` 始终严格鉴权
    #[serde(default)]
    pub allow_unauthenticated_initialize: bool,
    #[serde(default = "default_revision")]
    pub revision: u64,
}

fn default_revision() -> u64 {
    1
}

impl Default for RemoteConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            running_mode: RemoteRunningMode::LocalTunnel,
            tunnel_mode: RemoteTunnelMode::Quick,
            named_tunnel_token_configured: false,
            named_tunnel_hostname: None,
            public_port: 0,
            allow_unauthenticated_initialize: false,
            revision: 1,
        }
    }
}

/// 远程数据面（`PublicServer` + `cloudflared`）运行状态快照
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "remote.ts")]
pub struct RemoteServerStatus {
    pub running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub listen_addr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub public_url: Option<String>,
    // Quick 隧道重启导致临时域名发生变化，尚未重新复制专属地址时为 true
    #[serde(default)]
    pub public_url_changed: bool,
    pub tunnel_state: RemoteTunnelState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tunnel_error_id: Option<String>,
    #[serde(default)]
    pub reconnect_attempt: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub next_retry_sec: Option<u32>,
    pub cloudflared: CloudflaredStatus,
    pub revision: u64,
    pub checked_at: String,
}

impl RemoteServerStatus {
    pub fn stopped(revision: u64, cloudflared: CloudflaredStatus, checked_at: String) -> Self {
        Self {
            running: false,
            listen_addr: None,
            public_url: None,
            public_url_changed: false,
            tunnel_state: RemoteTunnelState::Stopped,
            tunnel_error_id: None,
            reconnect_attempt: 0,
            next_retry_sec: None,
            cloudflared,
            revision,
            checked_at,
        }
    }
}

/// 远程接入认证方式：默认专属地址直连（P14d），兼容旧版 OAuth 2.1 PKCE 与静态 Bearer Header
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "remote.ts")]
pub enum RemoteAuthMethod {
    #[default]
    OauthPkce,
    Bearer,
    DirectUrl,
}

/// 结果回传范围（PRD §3.6、§8.8.7）
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "remote.ts")]
pub enum RemoteReturnScope {
    #[default]
    Full,
    SummaryOnly,
}

/// 常见远程客户端预设（含 Orca，PRD P12a）
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "remote.ts")]
pub enum RemoteClientPreset {
    #[default]
    Claude,
    Chatgpt,
    Gemini,
    Cursor,
    Codex,
    Orca,
    Custom,
}

/// 客户端实测能力记录（PRD P12a：仅记录真实握手或试连核实到的能力）
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "remote.ts")]
pub struct RemoteClientCapabilities {
    #[serde(default)]
    pub verified: bool,
    /// 是否支持 MCP 原生 `elicitation/create` 单次确认
    #[serde(default)]
    pub supports_elicitation: bool,
    #[serde(default)]
    pub supports_cards: bool,
    #[serde(default)]
    pub supports_streaming: bool,
    #[serde(default)]
    pub supports_notifications: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub protocol_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub client_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub client_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub verified_at: Option<String>,
}

/// 客户端对单台服务器或云平台资源的远程授权（独立于本机目录分发）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "remote.ts")]
pub struct RemoteAssetGrant {
    pub asset_id: String,
    #[serde(default)]
    pub allow_read: bool,
    #[serde(default)]
    pub allow_query: bool,
    #[serde(default)]
    pub allow_change: bool,
    #[serde(default)]
    pub allow_dangerous: bool,
    /// 自动跟随云平台／GitHub 时，未来新增与私有项是否跟随本授权
    #[serde(default)]
    pub include_future_scope: bool,
    #[serde(default)]
    pub return_scope: RemoteReturnScope,
}

impl RemoteAssetGrant {
    pub fn has_any(&self) -> bool {
        self.allow_read || self.allow_query || self.allow_change || self.allow_dangerous
    }
}

/// 客户端对单个项目的远程授权
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "remote.ts")]
pub struct RemoteProjectGrant {
    pub project_id: String,
    #[serde(default)]
    pub allow_metadata: bool,
    #[serde(default)]
    pub allow_memory: bool,
    #[serde(default)]
    pub allow_handoff: bool,
    #[serde(default)]
    pub allow_ws_read: bool,
    #[serde(default)]
    pub allow_ws_edit: bool,
    #[serde(default)]
    pub allow_ws_exec: bool,
    #[serde(default)]
    pub allow_delegate: bool,
    /// 仅允许委派：隐藏并拦截当前客户端的直接工作区读写／执行能力
    #[serde(default)]
    pub delegate_only: bool,
    #[serde(default)]
    pub return_scope: RemoteReturnScope,
}

impl RemoteProjectGrant {
    pub fn has_any(&self) -> bool {
        self.allow_metadata
            || self.allow_memory
            || self.allow_handoff
            || self.allow_ws_read
            || self.allow_ws_edit
            || self.allow_ws_exec
            || self.allow_delegate
    }
}

/// 已配对的远程 MCP 客户端
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "remote.ts")]
pub struct RemoteClient {
    pub id: String,
    pub name: String,
    pub preset: RemoteClientPreset,
    pub auth_method: RemoteAuthMethod,
    // true 表示开启远程接入时自动生成的默认专属地址
    #[serde(default)]
    pub is_default: bool,
    /// 仅用于界面辨识的令牌前缀（如 `clk_a1b2`），明文令牌永不落盘
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub token_prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub oauth_client_id: Option<String>,
    #[serde(default)]
    pub revoked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub revoked_at: Option<String>,
    /// 当配置了自托管 Hub 时记录授权/撤销同步回执状态（无法确认 Hub 收到撤销时标为 `pending-sync`）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub hub_sync_state: Option<HubSyncState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_used_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_test_ok: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_test_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_test_error_id: Option<String>,
    #[serde(default)]
    pub capabilities: RemoteClientCapabilities,
    #[serde(default)]
    pub asset_grants: Vec<RemoteAssetGrant>,
    #[serde(default)]
    pub project_grants: Vec<RemoteProjectGrant>,
    pub revision: u64,
    pub created_at: String,
    pub updated_at: String,
}

impl RemoteClient {
    pub fn asset_grant(&self, asset_id: &str) -> Option<&RemoteAssetGrant> {
        self.asset_grants.iter().find(|g| g.asset_id == asset_id && g.has_any())
    }

    pub fn project_grant(&self, project_id: &str) -> Option<&RemoteProjectGrant> {
        self.project_grants
            .iter()
            .find(|g| g.project_id == project_id && g.has_any())
    }
}

/// 桌面端远程接入总览快照
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "remote.ts")]
pub struct RemoteOverview {
    pub config: RemoteConfig,
    pub status: RemoteServerStatus,
    pub clients: Vec<RemoteClient>,
    pub device_id: String,
    pub device_label: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "remote.ts")]
pub struct RemoteConfigPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expected_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub running_mode: Option<RemoteRunningMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tunnel_mode: Option<RemoteTunnelMode>,
    /// 传入非空字符串时写入系统凭据库；传入空字符串时清除；省略则保持原值
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub named_tunnel_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub named_tunnel_hostname: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub public_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub allow_unauthenticated_initialize: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "remote.ts")]
pub struct CreateRemoteClientRequest {
    pub name: String,
    pub preset: RemoteClientPreset,
    pub auth_method: RemoteAuthMethod,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "remote.ts")]
pub struct CreateRemoteClientResult {
    pub client: RemoteClient,
    /// 仅在创建 Bearer 客户端或生成一次性 OAuth 配对码时返回一次，之后不再回显
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub bearer_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pairing_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mcp_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub oauth_metadata_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "remote.ts")]
pub struct UpdateRemoteClientGrantsRequest {
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expected_revision: Option<u64>,
    pub asset_grants: Vec<RemoteAssetGrant>,
    pub project_grants: Vec<RemoteProjectGrant>,
    /// 首次开放或扩大授权范围时必须经用户明确确认
    #[serde(default)]
    pub confirmed_scope_expansion: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "remote.ts")]
pub struct SetAssetRemoteGrantRequest {
    pub client_id: String,
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expected_revision: Option<u64>,
    /// None 表示撤回该客户端对此资源的全部远程授权
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub grant: Option<RemoteAssetGrant>,
    #[serde(default)]
    pub confirmed_scope_expansion: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "remote.ts")]
pub struct TestRemoteClientResult {
    pub ok: bool,
    #[serde(default)]
    pub local_server_ok: bool,
    #[serde(default)]
    pub tunnel_running: bool,
    #[serde(default)]
    pub client_handshake_verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub status_code: Option<u16>,
    pub latency_ms: u32,
    pub capabilities: RemoteClientCapabilities,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error_id: Option<String>,
    pub checked_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "remote.ts")]
pub struct RemoteRevokeAllResult {
    pub revoked_clients: u32,
    pub revoked_tokens: u32,
    pub config_revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "remote.ts")]
pub struct CreateDirectUrlRequest {
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "remote.ts")]
pub struct CopyDirectUrlResult {
    pub url: String,
    pub client_id: String,
    pub masked_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "remote.ts")]
pub struct ResetDirectUrlResult {
    pub client: RemoteClient,
    pub hub_sync_pending: bool,
}
