//! P15a 持续监测探针桌面模型与 IPC 契约（PRD §6.2.1、§8.9）

use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub use crate::monitor_contract::{
    HostSample, PROBE_ARTIFACT_KIND, PROBE_DEFAULT_BUDGET_BYTES, PROBE_DEFAULT_BUDGET_MIB,
    PROBE_DEFAULT_FLUSH_SECS, PROBE_DEFAULT_INTERVAL_SECS, PROBE_DEFAULT_RETENTION_DAYS, PROBE_MANAGED_BY,
    PROBE_MAX_RETENTION_DAYS, PROBE_MIN_RETENTION_DAYS, PROBE_PROTOCOL_VERSION, ProbeArch, ProbeArtifactEntry,
    ProbeArtifactManifest, ProbeCapabilities, ProbeCapabilityAvailability, ProbeErrorCode, ProbeErrorInfo,
    ProbeHealthReport, ProbeLifecycleState, ProbeOwnershipMarker, ProbePersistenceStatus, ProbeServicePreference,
    ProbeServiceScope, ProbeVersionInfo,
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
