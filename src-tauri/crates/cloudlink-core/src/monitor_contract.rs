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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "storage", derive(TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "storage", ts(export, export_to = "monitor.ts"))]
pub struct ProbeErrorInfo {
    pub code: ProbeErrorCode,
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
