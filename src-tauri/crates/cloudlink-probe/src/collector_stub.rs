//! Non-Linux workspace stub so Windows Cargo builds and cross-platform unit tests pass cleanly
//! without pulling Linux-only `procfs` or `zbus` crates.

use cloudlink_core::monitor_contract::{
    HostSample, ProbeArch, ProbeCapabilities, ProbeCapabilityAvailability,
};

#[derive(Default)]
pub struct CollectorState {
    _unused: (),
}

pub fn current_arch() -> ProbeArch {
    #[cfg(target_arch = "aarch64")]
    {
        ProbeArch::Arm64
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        ProbeArch::X86_64
    }
}

pub fn collect_host_sample(_state: &mut CollectorState, _storage_bytes: u64) -> Result<HostSample, String> {
    Err("cloudlink-probe native collection is only supported on Linux".to_string())
}

pub fn read_host_oom_kills() -> Option<u64> {
    None
}

pub async fn collect_capabilities() -> ProbeCapabilities {
    ProbeCapabilities {
        host_metrics: ProbeCapabilityAvailability::Unavailable,
        cgroup_v2: ProbeCapabilityAvailability::Unavailable,
        systemd_dbus: ProbeCapabilityAvailability::Unavailable,
        docker_events: ProbeCapabilityAvailability::Unavailable,
        listening_sockets: 0,
        running_user: "unsupported".to_string(),
        running_uid: 0,
        has_docker_socket_access: false,
    }
}
