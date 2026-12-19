//! 桌面端与自托管 Hub 之间的双向 `wss://` 帧协议与受保护 HTTP 同步载荷（PRD §8.8.5）。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::db::remote::{OAuthRegisteredClient, RemoteTokenRecord};
use crate::model::asset::Asset;
use crate::model::delegation::{Executor, GlobalExecutionConfig};
use crate::model::guard::Operation;
use crate::model::hub::{
    HubSyncConflict, OfflineCloudAdapterConfig, OfflineServerAccess,
};
use crate::model::memory::{MemoryEntry, MemoryLink, MemoryRevision};
use crate::model::monitor::{
    CollectionGap, EndpointCheckResult, HostRollupSample, HostSample, MonitorCloudLink, MonitorEndpoint,
    MonitorEvent, ServerMonitorStatus,
};
use crate::model::project::Project;
use crate::model::remote::RemoteClient;
use crate::model::task::{HandoffRevision, Task};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubDeletion {
    pub kind: String,
    pub id: String,
    pub revision: i64,
}

/// 经由桌面端推送到 Hub 的受控增量同步包（绝不含本机密码或未授权资产）
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubSyncBundle {
    /// 桌面端单调授权修订号（Hub 严格拒绝旧修订号覆盖已撤销授权）
    pub auth_revision: u64,
    pub sync_seq: u64,
    pub sent_at: String,
    #[serde(default)]
    pub assets: Vec<Asset>,
    #[serde(default)]
    pub projects: Vec<Project>,
    #[serde(default)]
    pub deletions: Vec<HubDeletion>,
    #[serde(default)]
    pub memory_entries: Vec<MemoryEntry>,
    #[serde(default)]
    pub memory_revisions: Vec<MemoryRevision>,
    #[serde(default)]
    pub memory_links: Vec<MemoryLink>,
    #[serde(default)]
    pub tasks: Vec<Task>,
    #[serde(default)]
    pub handoffs: Vec<HandoffRevision>,
    #[serde(default)]
    pub operations: Vec<Operation>,
    #[serde(default)]
    pub remote_clients: Vec<RemoteClient>,
    #[serde(default)]
    pub remote_tokens: Vec<RemoteTokenRecord>,
    #[serde(default)]
    pub oauth_clients: Vec<OAuthRegisteredClient>,
    #[serde(default)]
    pub offline_servers: Vec<OfflineServerAccess>,
    #[serde(default)]
    pub offline_clouds: Vec<OfflineCloudAdapterConfig>,
    #[serde(default)]
    pub executors: Vec<Executor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_config: Option<GlobalExecutionConfig>,
    #[serde(default)]
    pub pending_revocation_ids: Vec<String>,
    /// P15f：可选运行状况同步包（仅包含已授权且显式开启 `hub_sync_enabled` 的资产）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monitor: Option<HubMonitorSyncPayload>,
}

/// P15f：单台已授权且开启 Hub 同步服务器的增量运行状况数据
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubMonitorAssetSync {
    pub asset_id: String,
    pub status: ServerMonitorStatus,
    #[serde(default)]
    pub host_raw: Vec<HostSample>,
    #[serde(default)]
    pub host_rollups: Vec<HostRollupSample>,
    #[serde(default)]
    pub events: Vec<MonitorEvent>,
    #[serde(default)]
    pub gaps: Vec<CollectionGap>,
}

/// P15f：随 `HubSyncBundle` 增量同步到 Hub 的受控只读运行状况子包
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubMonitorSyncPayload {
    #[serde(default)]
    pub page_id: String,
    #[serde(default)]
    pub scope_revision: u64,
    #[serde(default)]
    pub hub_id: Option<String>,
    #[serde(default)]
    pub servers: Vec<HubMonitorAssetSync>,
    #[serde(default)]
    pub endpoints: Vec<MonitorEndpoint>,
    #[serde(default)]
    pub endpoint_checks: Vec<EndpointCheckResult>,
    #[serde(default)]
    pub cloud_links: Vec<MonitorCloudLink>,
}

/// Hub 传回桌面端的离机增量更新（只含记忆、任务、交接与脱敏操作记录，绝不含授权覆盖）
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubSyncDelta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monitor_page_id: Option<String>,
    pub sync_seq: u64,
    pub generated_at: String,
    #[serde(default)]
    pub deletions: Vec<HubDeletion>,
    #[serde(default)]
    pub memory_entries: Vec<MemoryEntry>,
    #[serde(default)]
    pub memory_revisions: Vec<MemoryRevision>,
    #[serde(default)]
    pub memory_links: Vec<MemoryLink>,
    #[serde(default)]
    pub tasks: Vec<Task>,
    #[serde(default)]
    pub handoffs: Vec<HandoffRevision>,
    #[serde(default)]
    pub operations: Vec<Operation>,
}

/// 单条高优先级撤销推送载荷
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubRevocationPayload {
    pub revocation_id: String,
    pub auth_revision: u64,
    #[serde(default)]
    pub revoked_client_ids: Vec<String>,
    #[serde(default)]
    pub revoked_token_hashes: Vec<String>,
    #[serde(default)]
    pub narrowed_clients: Vec<RemoteClient>,
}

/// 重连时核实任务在执行端上的最后真实结果
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskReconcileItem {
    pub task_id: String,
    pub last_run_id: Option<String>,
    pub still_running: bool,
    pub verified_status: String,
    pub summary: Option<String>,
}

/// 桌面 ↔ Hub 双向 `wss://` 帧
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum HubWsFrame {
    Hello {
        device_id: String,
        device_label: String,
        desktop_version: String,
        auth_revision: u64,
        last_sync_seq: u64,
    },
    HelloAck {
        hub_id: String,
        hub_version: String,
        auth_revision: u64,
        sync_seq: u64,
        hub_ssh_public_key: String,
        hub_ssh_fingerprint: String,
        in_flight_task_ids: Vec<String>,
    },
    SyncPush {
        delivery_id: String,
        bundle: HubSyncBundle,
    },
    SyncAck {
        delivery_id: String,
        applied_seq: u64,
        auth_revision: u64,
        duplicate: bool,
        conflicts: Vec<HubSyncConflict>,
        acked_revocation_ids: Vec<String>,
        delta: HubSyncDelta,
    },
    RevocationPush {
        delivery_id: String,
        payload: HubRevocationPayload,
    },
    RevocationAck {
        delivery_id: String,
        revocation_id: String,
        auth_revision: u64,
    },
    /// 桌面在线时，Hub 将需要访问本机工作区、本机云 CLI 或本机执行端的 MCP 工具调用透传给桌面
    PassthroughRequest {
        request_id: String,
        client_id: String,
        session_id: Option<String>,
        supports_elicitation: bool,
        tool_name: String,
        arguments: Value,
    },
    ConsentRequest {
        request_id: String,
        prompt: crate::remote::consent::RemoteConsentPrompt,
    },
    ConsentReply {
        request_id: String,
        prompt_id: String,
        decision: String,
    },
    PassthroughResponse {
        request_id: String,
        result: Value,
        is_error: bool,
    },
    TaskReconcileRequest {
        delivery_id: String,
        task_ids: Vec<String>,
    },
    TaskReconcileResponse {
        delivery_id: String,
        items: Vec<TaskReconcileItem>,
    },
    Ping {
        ts: i64,
    },
    Pong {
        ts: i64,
    },
}

/// `POST /hub/v1/pair` 请求与响应
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubPairHttpRequest {
    pub device_id: String,
    pub device_label: String,
    pub desktop_version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubPairHttpResponse {
    pub hub_id: String,
    pub hub_version: String,
    pub hub_ssh_public_key: String,
    pub hub_ssh_fingerprint: String,
    pub auth_revision: u64,
    pub sync_seq: u64,
}

/// `POST /hub/v1/credentials`：经双向签名通道把单个云平台离机凭据写入或移除出 Hub 静态加密凭据库
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubCredentialPushRequest {
    pub delivery_id: String,
    pub asset_id: String,
    pub provider: String,
    pub action: String, // "upsert" | "delete"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oci_tenancy_ocid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oci_user_ocid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oci_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oci_region: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oci_private_key_pem: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_base_url: Option<String>,
}

/// `GET /hub/v1/status` 响应
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubStatusHttpResponse {
    pub hub_id: String,
    pub hub_version: String,
    pub desktop_online: bool,
    pub auth_revision: u64,
    pub sync_seq: u64,
    pub hub_ssh_fingerprint: String,
    pub unresolved_conflicts: u32,
}
