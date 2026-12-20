//! P15a 持续监测探针桌面模型与 IPC 契约（PRD §6.2.1、§8.9）

use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub use crate::monitor_contract::{
    CollectionGap, ContainerLifecycleEvent, ContainerLifecycleEventKind, ContainerRollupSample, ContainerSample,
    HostRollupSample, HostSample, MetricLayer, MonitorCoverageInfo, MonitorEvent, MonitorEventKind,
    MonitorEventSeverity, PROBE_1M_BUCKET_MS, PROBE_1M_RETENTION_MS, PROBE_5M_BUCKET_MS, PROBE_ARTIFACT_KIND,
    PROBE_BUDGET_SOFT_PCT, PROBE_BUDGET_TARGET_PCT, PROBE_DEFAULT_BUDGET_BYTES, PROBE_DEFAULT_BUDGET_MIB,
    PROBE_DEFAULT_FLUSH_SECS, PROBE_DEFAULT_INTERVAL_SECS, PROBE_DEFAULT_RETENTION_DAYS,
    PROBE_DEFAULT_SYNC_CHUNK_SIZE, PROBE_MANAGED_BY, PROBE_MAX_RETENTION_DAYS, PROBE_MAX_SYNC_CHUNK_SIZE,
    PROBE_MIN_RETENTION_DAYS, PROBE_PROTOCOL_VERSION, PROBE_RAW_RETENTION_MS, ProbeArch, ProbeArtifactEntry,
    ProbeArtifactManifest, ProbeCapabilities, ProbeCapabilityAvailability, ProbeErrorCode, ProbeErrorInfo,
    ProbeHealthReport, ProbeLifecycleState, ProbeOwnershipMarker, ProbePersistenceStatus, ProbeServicePreference,
    ProbeServiceScope, ProbeVersionInfo, ServiceStateRecord, SyncCursor, SyncNdjsonFrame, SyncRequest, SyncStreamKind,
    SyncStreamRequest,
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
    #[serde(default)]
    pub docker_events_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub docker_events_source: Option<String>,
    #[serde(default)]
    pub hub_sync_enabled: bool,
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
            docker_events_enabled: false,
            docker_events_source: None,
            hub_sync_enabled: false,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct MonitorProgressEvent {
    pub asset_id: String,
    pub stage: String,
    pub step_index: u32,
    pub total_steps: u32,
    pub steps: Vec<MonitorStepRecord>,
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

// ---- P15c: Alerts & Windows desktop notifications ----

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct MonitorAlert {
    pub id: String,
    pub asset_id: String,
    pub asset_name: String,
    pub event_id: String,
    pub dedup_key: String,
    pub kind: MonitorEventKind,
    pub severity: MonitorEventSeverity,
    pub subject_type: String,
    pub subject_id: String,
    pub summary: String,
    pub observed_at: String,
    pub observed_at_ms: i64,
    pub count: u32,
    pub is_recovery: bool,
    pub is_backfill_summary: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub backfill_from_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub backfill_to_ms: Option<i64>,
    pub notified_os: bool,
    pub acknowledged: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct MonitorAlertPrefs {
    pub enabled: bool,
    pub notify_recovery: bool,
    pub backfill_summary_enabled: bool,
    pub cooldown_secs: u64,
    pub os_notifications_available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_os_error: Option<String>,
}

impl Default for MonitorAlertPrefs {
    fn default() -> Self {
        Self {
            enabled: true,
            notify_recovery: true,
            backfill_summary_enabled: true,
            cooldown_secs: 300,
            os_notifications_available: true,
            last_os_error: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct UpdateMonitorAlertPrefsRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub notify_recovery: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub backfill_summary_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cooldown_secs: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct MonitorAlertEvent {
    pub alerts: Vec<MonitorAlert>,
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct MonitorLocateEvent {
    pub asset_id: String,
    pub event_id: String,
    pub observed_at_ms: i64,
}

// ---- P15d: Read-only service details, watched services & optional Docker event enhancement ----

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "monitor.ts")]
pub enum WatchedServiceKind {
    Docker,
    Systemd,
}

impl WatchedServiceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Docker => "docker",
            Self::Systemd => "systemd",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct WatchedServiceEntry {
    pub asset_id: String,
    pub kind: WatchedServiceKind,
    pub name: String,
    pub watched: bool,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct SetWatchedServiceRequest {
    pub asset_id: String,
    pub kind: WatchedServiceKind,
    pub name: String,
    pub watched: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct ServiceHealthSnapshot {
    pub asset_id: String,
    pub name: String,
    pub kind: WatchedServiceKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub instance_id: Option<String>,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub sub_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub health_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub exit_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub restart_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cpu_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mem_used_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mem_limit_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub oom_kill_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub image: Option<String>,
    pub watched: bool,
    pub critical: bool,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub observed_at: Option<String>,
    pub metrics_availability: ProbeCapabilityAvailability,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub unavailable_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct ServiceLogsRequest {
    pub asset_id: String,
    pub kind: WatchedServiceKind,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub instance_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tail_lines: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct ServiceLogsResponse {
    pub asset_id: String,
    pub kind: WatchedServiceKind,
    pub name: String,
    pub lines: Vec<String>,
    pub truncated: bool,
    pub redacted_count: u32,
    pub fetched_at: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct UpdateDockerEventsConfigRequest {
    pub asset_id: String,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source: Option<String>,
}

// ---- P15e: Website & API endpoint checks ----

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "monitor.ts")]
pub enum EndpointLocationKind {
    Local,
    Probe,
    Hub,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct EndpointCheckLocation {
    pub id: String,
    pub kind: EndpointLocationKind,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub asset_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct MonitorEndpoint {
    pub id: String,
    pub name: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub asset_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub project_id: Option<String>,
    pub expected_status: u16,
    pub timeout_ms: u32,
    pub interval_secs: u32,
    pub locations: Vec<EndpointCheckLocation>,
    pub enabled: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "monitor.ts")]
pub enum EndpointCheckOutcome {
    Ok,
    TargetFailed,
    Timeout,
    CertExpiring,
    CheckerOffline,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct EndpointCheckResult {
    pub check_id: String,
    pub endpoint_id: String,
    pub location_id: String,
    pub location_kind: EndpointLocationKind,
    pub location_label: String,
    pub outcome: EndpointCheckOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub http_status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub latency_ms: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cert_expires_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cert_days_remaining: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
    pub checked_at: String,
    pub checked_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct SaveMonitorEndpointRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub id: Option<String>,
    pub name: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub asset_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expected_status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub timeout_ms: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub interval_secs: Option<u32>,
    pub locations: Vec<EndpointCheckLocation>,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct EndpointOverviewItem {
    pub endpoint: MonitorEndpoint,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub latest_local: Option<EndpointCheckResult>,
    pub latest_external: Vec<EndpointCheckResult>,
    pub recent_checks: Vec<EndpointCheckResult>,
    pub coverage_ratio: f64,
    pub gap_count: u32,
}

// ---- P15f: Hub sync config & Agent read-only query DTOs ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct MonitorHubSyncConfig {
    pub asset_id: String,
    pub hub_sync_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_pushed_at: Option<String>,
    pub pending_count: u32,
    pub offline_visible: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct SetMonitorHubSyncRequest {
    pub asset_id: String,
    pub enabled: bool,
}

// ---- P15g: Cloud instance deduplication & event-to-knowledge links ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct MonitorCloudLink {
    pub asset_id: String,
    pub cli_asset_id: String,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub account: Option<String>,
    pub instance_id: String,
    pub instance_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub region: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub shape: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub lifecycle_state: Option<String>,
    pub confirmed_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_checked_at: Option<String>,
}

impl MonitorCloudLink {
    pub fn from_catalog(
        cli: &super::asset::CliAsset,
        asset_id: &str,
        instance_id: &str,
        confirmed_at: String,
    ) -> Option<Self> {
        use super::asset::{CliProvider, CliScopeKind};
        if cli.cli_provider != CliProvider::Oracle || !cli.effective_cloud_scope().includes(instance_id) {
            return None;
        }
        let item = cli.cli.scope.iter().find(|item| {
            item.selected && item.kind == CliScopeKind::Instance && item.id == instance_id
        })?;
        let data = item.oci.as_ref();
        Some(Self {
            asset_id: asset_id.into(),
            cli_asset_id: cli.id.clone(),
            provider: cli.cli_provider.as_str().into(),
            account: cli.account.clone(),
            instance_id: item.id.clone(),
            instance_name: item.name.clone(),
            region: data.and_then(|d| d.region.clone()),
            shape: data.and_then(|d| d.shape.clone()),
            lifecycle_state: data.and_then(|d| d.lifecycle_state.clone()),
            confirmed_at,
            last_checked_at: data.map(|d| d.observed_at.clone()),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct ConfirmCloudLinkRequest {
    pub asset_id: String,
    pub cli_asset_id: String,
    pub instance_id: String,
    pub instance_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub region: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub shape: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub lifecycle_state: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct MonitorEventRelatedMemory {
    pub id: String,
    pub title: String,
    pub scope: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "monitor.ts")]
pub struct MonitorEventRelatedContext {
    pub asset_id: String,
    pub event_id: String,
    pub window_from_ms: i64,
    pub window_to_ms: i64,
    pub operations_count: u32,
    pub related_memories: Vec<MonitorEventRelatedMemory>,
}
