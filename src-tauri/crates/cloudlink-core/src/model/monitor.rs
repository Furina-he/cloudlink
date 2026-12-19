//! P15a 持续监测探针桌面模型与 IPC 契约（PRD §6.2.1、§8.9）

use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub use crate::monitor_contract::{
    CollectionGap, ContainerRollupSample, ContainerSample, HostRollupSample, HostSample, MetricLayer,
    MonitorCoverageInfo, MonitorEvent, MonitorEventKind, MonitorEventSeverity, PROBE_1M_BUCKET_MS,
    PROBE_1M_RETENTION_MS, PROBE_5M_BUCKET_MS, PROBE_ARTIFACT_KIND, PROBE_BUDGET_SOFT_PCT,
    PROBE_BUDGET_TARGET_PCT, PROBE_DEFAULT_BUDGET_BYTES, PROBE_DEFAULT_BUDGET_MIB, PROBE_DEFAULT_FLUSH_SECS,
    PROBE_DEFAULT_INTERVAL_SECS, PROBE_DEFAULT_RETENTION_DAYS, PROBE_DEFAULT_SYNC_CHUNK_SIZE, PROBE_MANAGED_BY,
    PROBE_MAX_RETENTION_DAYS, PROBE_MAX_SYNC_CHUNK_SIZE, PROBE_MIN_RETENTION_DAYS, PROBE_PROTOCOL_VERSION,
    PROBE_RAW_RETENTION_MS, ProbeArch, ProbeArtifactEntry, ProbeArtifactManifest, ProbeCapabilities,
    ProbeCapabilityAvailability, ProbeErrorCode, ProbeErrorInfo, ProbeHealthReport, ProbeLifecycleState,
    ProbeOwnershipMarker, ProbePersistenceStatus, ProbeServicePreference, ProbeServiceScope, ProbeVersionInfo,
    ServiceStateRecord, SyncCursor, SyncNdjsonFrame, SyncRequest, SyncStreamKind, SyncStreamRequest,
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct ServerMonitorStatus {
    pub asset_id: String,
    pub enabled: bool,
    pub state: ProbeLifecycleState,
    pub service_scope: ProbeServiceScope,
    pub persistence: ProbePersistenceStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub installed_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub target_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub arch: Option<ProbeArch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub running_user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_verified_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_sample_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_sample: Option<HostSample>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub capabilities: Option<ProbeCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub storage_bytes: Option<u64>,
    pub budget_bytes: u64,
    pub retention_days: u32,
    pub history_preserved: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub host_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source_db_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub coverage: Option<MonitorCoverageInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_synced_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_error: Option<ProbeErrorInfo>,
    pub updated_at: String,
}

impl ServerMonitorStatus {
    pub fn disabled(asset_id: impl Into<String>, now: String) -> Self {
        Self {
            asset_id: asset_id.into(),
            enabled: false,
            state: ProbeLifecycleState::Disabled,
            service_scope: ProbeServiceScope::None,
            persistence: ProbePersistenceStatus::Unknown,
            installed_version: None,
            target_version: None,
            arch: None,
            running_user: None,
            last_verified_at: None,
            last_sample_at: None,
            last_sample: None,
            capabilities: None,
            storage_bytes: None,
            budget_bytes: PROBE_DEFAULT_BUDGET_BYTES,
            retention_days: PROBE_DEFAULT_RETENTION_DAYS,
            history_preserved: false,
            host_fingerprint: None,
            source_db_id: None,
            coverage: None,
            last_synced_at: None,
            last_error: None,
            updated_at: now,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct InstallMonitorRequest {
    pub asset_id: String,
    #[serde(default)]
    pub service_preference: ProbeServicePreference,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub retention_days: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub budget_mib: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct UninstallMonitorRequest {
    pub asset_id: String,
    #[serde(default)]
    pub purge_history: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct MonitorStepRecord {
    pub step: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub code: Option<ProbeErrorCode>,
    pub ms: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct MonitorActionResult {
    pub status: ServerMonitorStatus,
    pub steps: Vec<MonitorStepRecord>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct MonitorChangedEvent {
    pub asset_id: String,
    pub status: ServerMonitorStatus,
    pub revision: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "monitor.ts")]
pub enum MonitorSyncMode {
    SnapshotOnly,
    #[default]
    Incremental,
    FullBackfill,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct SyncMonitorRequest {
    pub asset_id: String,
    #[serde(default)]
    pub mode: MonitorSyncMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub window_hours: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub chunk_size: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct SyncMonitorResult {
    pub asset_id: String,
    pub status: ServerMonitorStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub coverage: Option<MonitorCoverageInfo>,
    pub realigned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub realign_reason: Option<String>,
    pub snapshot_updated: bool,
    pub chunks_applied: u32,
    pub records_applied: u64,
    pub has_more: bool,
    pub snapshot_ms: u32,
    pub total_ms: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct MonitorHistoryQuery {
    pub asset_id: String,
    pub from_ms: i64,
    pub to_ms: i64,
    #[serde(default)]
    pub include_containers: bool,
    #[serde(default)]
    pub include_services: bool,
    #[serde(default)]
    pub include_events: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct TieredHostPoint {
    pub layer: MetricLayer,
    pub bucket_start_ms: i64,
    pub bucket_end_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cpu_avg_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cpu_min_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cpu_max_pct: Option<f64>,
    pub mem_used_avg_bytes: u64,
    pub mem_used_min_bytes: u64,
    pub mem_used_max_bytes: u64,
    pub mem_total_bytes: u64,
    pub swap_used_max_bytes: u64,
    pub disk_root_used_max_bytes: u64,
    pub disk_root_total_bytes: u64,
    pub load_1m_avg: f64,
    pub load_1m_max: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub disk_read_avg_bps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub disk_write_avg_bps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub net_rx_avg_bps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub net_tx_avg_bps: Option<f64>,
    pub sample_count: u32,
    pub coverage_ratio: f64,
    pub source: String,
    pub clock_jumped: bool,
    pub counter_reset: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct MonitorHistoryResponse {
    pub asset_id: String,
    pub from_ms: i64,
    pub to_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source_cache_updated_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub coverage: Option<MonitorCoverageInfo>,
    pub host_series: Vec<TieredHostPoint>,
    pub containers: Vec<ContainerRollupSample>,
    pub services: Vec<ServiceStateRecord>,
    pub events: Vec<MonitorEvent>,
    pub gaps: Vec<CollectionGap>,
    pub overall_coverage_ratio: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct UpdateMonitorPolicyRequest {
    pub asset_id: String,
    pub retention_days: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub budget_mib: Option<u32>,
}
