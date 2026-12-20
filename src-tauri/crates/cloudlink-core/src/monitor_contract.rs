//! Shared telemetry & lifecycle contract between `cloudlink-probe` and desktop `cloudlink-core`.
//! Keep this module free of desktop runtime, HTTP server, Hub, or execution dependencies.

use serde::{Deserialize, Serialize};
#[cfg(feature = "storage")]
use ts_rs::TS;

pub const PROBE_PROTOCOL_VERSION: u32 = 1;
pub const PROBE_MANAGED_BY: &str = "cloudlink";
pub const PROBE_ARTIFACT_KIND: &str = "cloudlink-probe";
pub const PROBE_DEFAULT_RETENTION_DAYS: u32 = 30;
pub const PROBE_MIN_RETENTION_DAYS: u32 = 7;
pub const PROBE_MAX_RETENTION_DAYS: u32 = 90;
pub const PROBE_DEFAULT_BUDGET_MIB: u32 = 128;
pub const PROBE_DEFAULT_BUDGET_BYTES: u64 = 128 * 1024 * 1024;
pub const PROBE_DEFAULT_INTERVAL_SECS: u64 = 15;
pub const PROBE_DEFAULT_FLUSH_SECS: u64 = 60;
pub const PROBE_RAW_RETENTION_MS: i64 = 24 * 3600 * 1000;
pub const PROBE_1M_RETENTION_MS: i64 = 7 * 86_400 * 1000;
pub const PROBE_1M_BUCKET_MS: i64 = 60_000;
pub const PROBE_5M_BUCKET_MS: i64 = 300_000;
pub const PROBE_BUDGET_SOFT_PCT: u64 = 85;
pub const PROBE_BUDGET_TARGET_PCT: u64 = 78;
pub const PROBE_DEFAULT_SYNC_CHUNK_SIZE: usize = 250;
pub const PROBE_MAX_SYNC_CHUNK_SIZE: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "storage", derive(TS))]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "storage", ts(export, export_to = "monitor.ts"))]
pub enum ProbeArch {
    X86_64,
    Arm64,
}

impl ProbeArch {
    pub fn as_str(self) -> &'static str {
        match self {
            ProbeArch::X86_64 => "x86_64",
            ProbeArch::Arm64 => "arm64",
        }
    }

    pub fn expected_filename(self) -> &'static str {
        match self {
            ProbeArch::X86_64 => "cloudlink-probe-linux-x86_64",
            ProbeArch::Arm64 => "cloudlink-probe-linux-arm64",
        }
    }

    pub fn elf_machine(self) -> u16 {
        match self {
            ProbeArch::X86_64 => 0x003E,
            ProbeArch::Arm64 => 0x00B7,
        }
    }

    pub fn from_uname_machine(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "x86_64" | "amd64" => Some(ProbeArch::X86_64),
            "aarch64" | "arm64" => Some(ProbeArch::Arm64),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "storage", derive(TS))]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "storage", ts(export, export_to = "monitor.ts"))]
pub enum ProbeServiceScope {
    System,
    User,
    None,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "storage", derive(TS))]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "storage", ts(export, export_to = "monitor.ts"))]
pub enum ProbeServicePreference {
    #[default]
    SystemPreferred,
    SystemOnly,
    UserOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "storage", derive(TS))]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "storage", ts(export, export_to = "monitor.ts"))]
pub enum ProbeLifecycleState {
    Disabled,
    Installing,
    Running,
    Stopped,
    Failed,
    Unverified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "storage", derive(TS))]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "storage", ts(export, export_to = "monitor.ts"))]
pub enum ProbePersistenceStatus {
    Guaranteed,
    LingerEnabled,
    SessionOnly,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "storage", derive(TS))]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "storage", ts(export, export_to = "monitor.ts"))]
pub enum ProbeCapabilityAvailability {
    Available,
    Unavailable,
    PermissionDenied,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "storage", derive(TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "storage", ts(export, export_to = "monitor.ts"))]
pub struct ProbeCapabilities {
    pub host_metrics: ProbeCapabilityAvailability,
    pub cgroup_v2: ProbeCapabilityAvailability,
    pub systemd_dbus: ProbeCapabilityAvailability,
    pub docker_events: ProbeCapabilityAvailability,
    pub listening_sockets: u32,
    pub running_user: String,
    pub running_uid: u32,
    pub has_docker_socket_access: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "storage", derive(TS))]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "storage", ts(export, export_to = "monitor.ts"))]
pub enum ProbeErrorCode {
    ManifestFetchFailed,
    SignatureMissing,
    SignatureInvalid,
    VersionMismatch,
    ArchUnsupported,
    ArchMismatch,
    ArtifactChecksumMismatch,
    CacheCorrupted,
    ServerIdentityMismatch,
    TransferTruncated,
    UnmanagedConflict,
    PermissionDenied,
    SystemdUnavailable,
    ConcurrentOperation,
    HealthCheckFailed,
    RollbackSucceeded,
    RollbackFailed,
    SshUnavailable,
    ReadbackFailed,
    SampleEmpty,
    DatabaseError,
    Internal,
}

impl ProbeErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ManifestFetchFailed => "manifest-fetch-failed",
            Self::SignatureMissing => "signature-missing",
            Self::SignatureInvalid => "signature-invalid",
            Self::VersionMismatch => "version-mismatch",
            Self::ArchUnsupported => "arch-unsupported",
            Self::ArchMismatch => "arch-mismatch",
            Self::ArtifactChecksumMismatch => "artifact-checksum-mismatch",
            Self::CacheCorrupted => "cache-corrupted",
            Self::ServerIdentityMismatch => "server-identity-mismatch",
            Self::TransferTruncated => "transfer-truncated",
            Self::UnmanagedConflict => "unmanaged-conflict",
            Self::PermissionDenied => "permission-denied",
            Self::SystemdUnavailable => "systemd-unavailable",
            Self::ConcurrentOperation => "concurrent-operation",
            Self::HealthCheckFailed => "health-check-failed",
            Self::RollbackSucceeded => "rollback-succeeded",
            Self::RollbackFailed => "rollback-failed",
            Self::SshUnavailable => "ssh-unavailable",
            Self::ReadbackFailed => "readback-failed",
            Self::SampleEmpty => "sample-empty",
            Self::DatabaseError => "database-error",
            Self::Internal => "internal",
        }
    }

    pub const fn is_retryable(self) -> bool {
        matches!(
            self,
            Self::SshUnavailable
                | Self::TransferTruncated
                | Self::HealthCheckFailed
                | Self::ReadbackFailed
                | Self::SampleEmpty
                | Self::RollbackSucceeded
                | Self::RollbackFailed
                | Self::ConcurrentOperation
                | Self::CacheCorrupted
                | Self::DatabaseError
                | Self::Internal
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "storage", derive(TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "storage", ts(export, export_to = "monitor.ts"))]
pub struct ProbeErrorInfo {
    pub code: ProbeErrorCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub step: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub retryable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub duration_ms: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub detail: Option<String>,
    pub at: String,
    #[serde(default)]
    pub rolled_back: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "storage", derive(TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "storage", ts(export, export_to = "monitor.ts"))]
pub struct ProbeVersionInfo {
    pub name: String,
    pub version: String,
    pub protocol_version: u32,
    pub platform: String,
    pub arch: ProbeArch,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "storage", derive(TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "storage", ts(export, export_to = "monitor.ts"))]
pub struct HostSample {
    pub schema_version: u32,
    pub sample_id: String,
    pub source: String,
    pub collected_at: String,
    pub collected_at_ms: i64,
    pub boot_id: String,
    pub uptime_secs: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub cpu_usage_pct: Option<f64>,
    pub cpu_cores: u32,
    pub load_1m: f64,
    pub load_5m: f64,
    pub load_15m: f64,
    pub mem_total_bytes: u64,
    pub mem_used_bytes: u64,
    pub mem_available_bytes: u64,
    pub swap_total_bytes: u64,
    pub swap_used_bytes: u64,
    pub disk_root_total_bytes: u64,
    pub disk_root_used_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub disk_read_bytes_per_sec: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub disk_write_bytes_per_sec: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub net_rx_bytes_per_sec: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub net_tx_bytes_per_sec: Option<f64>,
    pub clock_jumped: bool,
    pub counter_reset: bool,
    pub storage_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "storage", derive(TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "storage", ts(export, export_to = "monitor.ts"))]
pub struct ProbeHealthReport {
    pub ok: bool,
    pub version: String,
    pub protocol_version: u32,
    pub platform: String,
    pub arch: ProbeArch,
    pub db_schema_version: u32,
    pub db_bytes: u64,
    pub sample_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub latest_sample: Option<HostSample>,
    pub capabilities: ProbeCapabilities,
    pub checked_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub source_db_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub host_identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub rollup_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub coverage: Option<MonitorCoverageInfo>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "storage", derive(TS))]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "storage", ts(export, export_to = "monitor.ts"))]
pub enum MetricLayer {
    Raw,
    #[serde(rename = "1m")]
    Rollup1m,
    #[serde(rename = "5m")]
    Rollup5m,
}

impl MetricLayer {
    pub fn as_str(self) -> &'static str {
        match self {
            MetricLayer::Raw => "raw",
            MetricLayer::Rollup1m => "1m",
            MetricLayer::Rollup5m => "5m",
        }
    }

    pub fn from_str_code(raw: &str) -> Option<Self> {
        match raw {
            "raw" => Some(MetricLayer::Raw),
            "1m" => Some(MetricLayer::Rollup1m),
            "5m" => Some(MetricLayer::Rollup5m),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "storage", derive(TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "storage", ts(export, export_to = "monitor.ts"))]
pub struct HostRollupSample {
    pub layer: MetricLayer,
    pub bucket_start_ms: i64,
    pub bucket_end_ms: i64,
    pub rollup_revision: u64,
    pub sample_count: u32,
    pub expected_count: u32,
    pub coverage_ratio: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub cpu_avg_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub cpu_min_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub cpu_max_pct: Option<f64>,
    pub load_1m_avg: f64,
    pub load_1m_max: f64,
    pub mem_used_avg_bytes: u64,
    pub mem_used_min_bytes: u64,
    pub mem_used_max_bytes: u64,
    pub mem_total_bytes: u64,
    pub swap_used_max_bytes: u64,
    pub swap_total_bytes: u64,
    pub disk_root_used_avg_bytes: u64,
    pub disk_root_used_max_bytes: u64,
    pub disk_root_total_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub disk_read_avg_bps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub disk_read_max_bps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub disk_write_avg_bps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub disk_write_max_bps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub net_rx_avg_bps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub net_rx_max_bps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub net_tx_avg_bps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub net_tx_max_bps: Option<f64>,
    pub clock_jumped: bool,
    pub counter_reset: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "storage", derive(TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "storage", ts(export, export_to = "monitor.ts"))]
pub struct ContainerSample {
    pub sample_id: String,
    pub container_id: String,
    pub cgroup_path: String,
    pub source: String,
    pub collected_at: String,
    pub collected_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub cpu_usage_pct: Option<f64>,
    pub mem_used_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub mem_limit_bytes: Option<u64>,
    pub oom_kill_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub io_read_bytes_per_sec: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub io_write_bytes_per_sec: Option<f64>,
    pub counter_reset: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "storage", derive(TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "storage", ts(export, export_to = "monitor.ts"))]
pub struct ContainerRollupSample {
    pub layer: MetricLayer,
    pub container_id: String,
    pub bucket_start_ms: i64,
    pub bucket_end_ms: i64,
    pub rollup_revision: u64,
    pub sample_count: u32,
    pub expected_count: u32,
    pub coverage_ratio: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub cpu_avg_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub cpu_max_pct: Option<f64>,
    pub mem_used_avg_bytes: u64,
    pub mem_used_max_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub mem_limit_bytes: Option<u64>,
    pub oom_kill_delta: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "storage", derive(TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "storage", ts(export, export_to = "monitor.ts"))]
pub struct ServiceStateRecord {
    pub record_id: String,
    pub unit_name: String,
    pub source: String,
    pub observed_at: String,
    pub observed_at_ms: i64,
    pub active_state: String,
    pub sub_state: String,
    pub load_state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub result: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub exec_main_status: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub n_restarts: Option<u32>,
    pub is_checkpoint: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "storage", derive(TS))]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "storage", ts(export, export_to = "monitor.ts"))]
pub enum MonitorEventKind {
    HostReboot,
    HostOom,
    ContainerOom,
    ServiceFailed,
    ServiceRestarted,
    ServiceStopped,
    ServiceRecovered,
    HostCpuHigh,
    HostMemoryHigh,
    HostDiskHigh,
    HostPressureRecovered,
    CollectionGap,
    SystemdWatchGap,
    DockerEventsGap,
    ContainerLifecycle,
    BudgetTrimmed,
}

impl MonitorEventKind {
    pub fn is_recovery(self) -> bool {
        matches!(
            self,
            MonitorEventKind::ServiceRecovered | MonitorEventKind::HostPressureRecovered
        )
    }

    pub fn as_str(self) -> &'static str {
        match self {
            MonitorEventKind::HostReboot => "host-reboot",
            MonitorEventKind::HostOom => "host-oom",
            MonitorEventKind::ContainerOom => "container-oom",
            MonitorEventKind::ServiceFailed => "service-failed",
            MonitorEventKind::ServiceRestarted => "service-restarted",
            MonitorEventKind::ServiceStopped => "service-stopped",
            MonitorEventKind::ServiceRecovered => "service-recovered",
            MonitorEventKind::HostCpuHigh => "host-cpu-high",
            MonitorEventKind::HostMemoryHigh => "host-memory-high",
            MonitorEventKind::HostDiskHigh => "host-disk-high",
            MonitorEventKind::HostPressureRecovered => "host-pressure-recovered",
            MonitorEventKind::CollectionGap => "collection-gap",
            MonitorEventKind::SystemdWatchGap => "systemd-watch-gap",
            MonitorEventKind::DockerEventsGap => "docker-events-gap",
            MonitorEventKind::ContainerLifecycle => "container-lifecycle",
            MonitorEventKind::BudgetTrimmed => "budget-trimmed",
        }
    }

    pub fn from_str_code(raw: &str) -> Option<Self> {
        match raw {
            "host-reboot" => Some(MonitorEventKind::HostReboot),
            "host-oom" => Some(MonitorEventKind::HostOom),
            "container-oom" => Some(MonitorEventKind::ContainerOom),
            "service-failed" => Some(MonitorEventKind::ServiceFailed),
            "service-restarted" => Some(MonitorEventKind::ServiceRestarted),
            "service-stopped" => Some(MonitorEventKind::ServiceStopped),
            "service-recovered" => Some(MonitorEventKind::ServiceRecovered),
            "host-cpu-high" => Some(MonitorEventKind::HostCpuHigh),
            "host-memory-high" => Some(MonitorEventKind::HostMemoryHigh),
            "host-disk-high" => Some(MonitorEventKind::HostDiskHigh),
            "host-pressure-recovered" => Some(MonitorEventKind::HostPressureRecovered),
            "collection-gap" => Some(MonitorEventKind::CollectionGap),
            "systemd-watch-gap" => Some(MonitorEventKind::SystemdWatchGap),
            "docker-events-gap" => Some(MonitorEventKind::DockerEventsGap),
            "container-lifecycle" => Some(MonitorEventKind::ContainerLifecycle),
            "budget-trimmed" => Some(MonitorEventKind::BudgetTrimmed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "storage", derive(TS))]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "storage", ts(export, export_to = "monitor.ts"))]
pub enum ContainerLifecycleEventKind {
    Create,
    Start,
    Die,
    Oom,
    Restart,
    HealthHealthy,
    HealthUnhealthy,
    Destroy,
}

impl ContainerLifecycleEventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Start => "start",
            Self::Die => "die",
            Self::Oom => "oom",
            Self::Restart => "restart",
            Self::HealthHealthy => "health-healthy",
            Self::HealthUnhealthy => "health-unhealthy",
            Self::Destroy => "destroy",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "storage", derive(TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "storage", ts(export, export_to = "monitor.ts"))]
pub struct ContainerLifecycleEvent {
    pub event_id: String,
    pub container_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub container_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub image: Option<String>,
    pub kind: ContainerLifecycleEventKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub health_status: Option<String>,
    pub source: String,
    pub observed_at: String,
    pub observed_at_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "storage", derive(TS))]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "storage", ts(export, export_to = "monitor.ts"))]
pub enum MonitorEventSeverity {
    Info,
    Warning,
    Critical,
}

impl MonitorEventSeverity {
    pub fn as_str(self) -> &'static str {
        match self {
            MonitorEventSeverity::Info => "info",
            MonitorEventSeverity::Warning => "warning",
            MonitorEventSeverity::Critical => "critical",
        }
    }

    pub fn from_str_code(raw: &str) -> Option<Self> {
        match raw {
            "info" => Some(MonitorEventSeverity::Info),
            "warning" => Some(MonitorEventSeverity::Warning),
            "critical" => Some(MonitorEventSeverity::Critical),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "storage", derive(TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "storage", ts(export, export_to = "monitor.ts"))]
pub struct MonitorEvent {
    pub event_id: String,
    pub seq: i64,
    pub kind: MonitorEventKind,
    pub severity: MonitorEventSeverity,
    pub subject_type: String,
    pub subject_id: String,
    pub source: String,
    pub observed_at: String,
    pub observed_at_ms: i64,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub value: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub threshold: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub resolved_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "storage", derive(TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "storage", ts(export, export_to = "monitor.ts"))]
pub struct CollectionGap {
    pub gap_id: String,
    pub seq: i64,
    pub start_ms: i64,
    pub end_ms: i64,
    pub duration_secs: u64,
    pub reason: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "storage", derive(TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "storage", ts(export, export_to = "monitor.ts"))]
pub struct MonitorCoverageInfo {
    pub source_db_id: String,
    pub host_identity: String,
    pub rollup_revision: u64,
    pub retention_days: u32,
    pub budget_bytes: u64,
    pub storage_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub earliest_available_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub latest_available_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub host_raw_start_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub host_1m_start_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub host_5m_start_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub container_start_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub events_start_ms: Option<i64>,
    pub trimmed_by_budget: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub trimmed_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "storage", ts(optional))]
    pub last_pruned_at_ms: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SyncStreamKind {
    HostRaw,
    Host1m,
    Host5m,
    ContainerRaw,
    Container1m,
    Container5m,
    ServiceState,
    Events,
    Gaps,
}

impl SyncStreamKind {
    pub const ALL: [SyncStreamKind; 9] = [
        SyncStreamKind::HostRaw,
        SyncStreamKind::Host1m,
        SyncStreamKind::Host5m,
        SyncStreamKind::ContainerRaw,
        SyncStreamKind::Container1m,
        SyncStreamKind::Container5m,
        SyncStreamKind::ServiceState,
        SyncStreamKind::Events,
        SyncStreamKind::Gaps,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            SyncStreamKind::HostRaw => "host-raw",
            SyncStreamKind::Host1m => "host-1m",
            SyncStreamKind::Host5m => "host-5m",
            SyncStreamKind::ContainerRaw => "container-raw",
            SyncStreamKind::Container1m => "container-1m",
            SyncStreamKind::Container5m => "container-5m",
            SyncStreamKind::ServiceState => "service-state",
            SyncStreamKind::Events => "events",
            SyncStreamKind::Gaps => "gaps",
        }
    }

    pub fn from_str_code(raw: &str) -> Option<Self> {
        match raw {
            "host-raw" => Some(SyncStreamKind::HostRaw),
            "host-1m" => Some(SyncStreamKind::Host1m),
            "host-5m" => Some(SyncStreamKind::Host5m),
            "container-raw" => Some(SyncStreamKind::ContainerRaw),
            "container-1m" => Some(SyncStreamKind::Container1m),
            "container-5m" => Some(SyncStreamKind::Container5m),
            "service-state" => Some(SyncStreamKind::ServiceState),
            "events" => Some(SyncStreamKind::Events),
            "gaps" => Some(SyncStreamKind::Gaps),
            _ => None,
        }
    }

    pub fn is_rollup(self) -> bool {
        matches!(
            self,
            SyncStreamKind::Host1m | SyncStreamKind::Host5m | SyncStreamKind::Container1m | SyncStreamKind::Container5m
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncCursor {
    pub ts_ms: i64,
    pub tie_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStreamRequest {
    pub stream: SyncStreamKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<SyncCursor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncRequest {
    #[serde(default = "default_true")]
    pub include_snapshot: bool,
    #[serde(default = "default_chunk_size")]
    pub chunk_size: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_db_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_host_identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_rollup_revision: Option<u64>,
    #[serde(default)]
    pub streams: Vec<SyncStreamRequest>,
}

fn default_true() -> bool {
    true
}

fn default_chunk_size() -> usize {
    PROBE_DEFAULT_SYNC_CHUNK_SIZE
}

impl Default for SyncRequest {
    fn default() -> Self {
        Self {
            include_snapshot: true,
            chunk_size: PROBE_DEFAULT_SYNC_CHUNK_SIZE,
            expected_db_id: None,
            expected_host_identity: None,
            expected_rollup_revision: None,
            streams: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum SyncNdjsonFrame {
    #[serde(rename_all = "camelCase")]
    Meta {
        source_db_id: String,
        host_identity: String,
        probe_version: String,
        protocol_version: u32,
        rollup_revision: u64,
        coverage: Box<MonitorCoverageInfo>,
        #[serde(default)]
        reset_streams: Vec<SyncStreamKind>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reset_reason: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Snapshot {
        report: Box<ProbeHealthReport>,
        #[serde(default)]
        recent_events: Vec<MonitorEvent>,
        #[serde(default)]
        active_services: Vec<ServiceStateRecord>,
        #[serde(default)]
        active_containers: Vec<ContainerSample>,
    },
    #[serde(rename_all = "camelCase")]
    Chunk {
        stream: SyncStreamKind,
        chunk_seq: u32,
        count: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next_cursor: Option<SyncCursor>,
        has_more: bool,
        items: Vec<serde_json::Value>,
    },
    #[serde(rename_all = "camelCase")]
    Done {
        total_chunks: u32,
        total_records: u64,
        duration_ms: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "storage", derive(TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "storage", ts(export, export_to = "monitor.ts"))]
pub struct ProbeArtifactEntry {
    pub platform: String,
    pub arch: ProbeArch,
    pub filename: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "storage", derive(TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "storage", ts(export, export_to = "monitor.ts"))]
pub struct ProbeArtifactManifest {
    pub schema_version: u32,
    pub product: String,
    pub version: String,
    pub protocol_version: u32,
    pub built_at: String,
    pub artifacts: Vec<ProbeArtifactEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeOwnershipMarker {
    pub managed_by: String,
    pub kind: String,
    pub version: String,
    pub arch: ProbeArch,
    pub sha256: String,
    pub service_scope: ProbeServiceScope,
    pub installed_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_sha256: Option<String>,
}

pub fn is_valid_sha256_hex(hex: &str) -> bool {
    hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn is_valid_probe_version(version: &str) -> bool {
    let trimmed = version.trim();
    !trimmed.is_empty()
        && trimmed.len() <= 64
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
        && trimmed.bytes().next().is_some_and(|b| b.is_ascii_digit())
}

pub fn validate_elf_for_arch(bytes: &[u8], arch: ProbeArch) -> bool {
    if bytes.len() < 20 {
        return false;
    }
    // ELF magic + 64-bit (class=2) + little-endian (data=1) + e_machine
    if &bytes[0..4] != b"\x7fELF" || bytes[4] != 2 || bytes[5] != 1 {
        return false;
    }
    let e_machine = u16::from_le_bytes([bytes[18], bytes[19]]);
    e_machine == arch.elf_machine()
}

pub fn clamp_retention_days(days: u32) -> u32 {
    days.clamp(PROBE_MIN_RETENTION_DAYS, PROBE_MAX_RETENTION_DAYS)
}

pub fn clamp_budget_mib(mib: u32) -> u32 {
    mib.clamp(32, 512)
}

/// Computes `sha256("{os}:{machine_id}")` as lowercase hex without extra dependencies,
/// matching the remote SSH `printf '%s:%s' "$OS" "$MID" | sha256sum` identity contract.
pub fn compute_host_identity(os: &str, machine_id: &str) -> String {
    let input = format!("{os}:{machine_id}");
    sha256_hex_bytes(input.as_bytes())
}

pub fn sha256_hex_bytes(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[i * 4], chunk[i * 4 + 1], chunk[i * 4 + 2], chunk[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(&mut out, "{word:08x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_linux_arches_and_elf_headers() {
        assert_eq!(ProbeArch::from_uname_machine("x86_64"), Some(ProbeArch::X86_64));
        assert_eq!(ProbeArch::from_uname_machine("amd64"), Some(ProbeArch::X86_64));
        assert_eq!(ProbeArch::from_uname_machine("aarch64"), Some(ProbeArch::Arm64));
        assert_eq!(ProbeArch::from_uname_machine("arm64"), Some(ProbeArch::Arm64));
        assert_eq!(ProbeArch::from_uname_machine("armv7l"), None);
        assert_eq!(ProbeArch::from_uname_machine("riscv64"), None);

        let mut x64 = vec![0u8; 64];
        x64[0..4].copy_from_slice(b"\x7fELF");
        x64[4] = 2;
        x64[5] = 1;
        x64[18..20].copy_from_slice(&0x003Eu16.to_le_bytes());
        assert!(validate_elf_for_arch(&x64, ProbeArch::X86_64));
        assert!(!validate_elf_for_arch(&x64, ProbeArch::Arm64));

        let mut arm = x64.clone();
        arm[18..20].copy_from_slice(&0x00B7u16.to_le_bytes());
        assert!(validate_elf_for_arch(&arm, ProbeArch::Arm64));
        assert!(!validate_elf_for_arch(&arm, ProbeArch::X86_64));
    }

    #[test]
    fn validates_version_and_sha256_formats() {
        assert!(is_valid_probe_version("0.9.0"));
        assert!(is_valid_probe_version("0.9.1-rc.1"));
        assert!(!is_valid_probe_version(""));
        assert!(!is_valid_probe_version("../0.9.0"));
        assert!(!is_valid_probe_version("v0.9.0"));
        assert!(is_valid_sha256_hex(&"a".repeat(64)));
        assert!(!is_valid_sha256_hex(&"A".repeat(64)));
        assert!(!is_valid_sha256_hex(&"a".repeat(63)));
    }
}
