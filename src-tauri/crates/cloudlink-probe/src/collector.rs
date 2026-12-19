//! Host sample collector facade (Linux native implementation vs non-Linux workspace stub).
//! Linux edge-case handling references Beszel v0.21.2 (MIT, see THIRD_PARTY_NOTICES.md):
//! - Memory accounting avoids double-counting `SReclaimable` / `Shmem` and uses saturating subtraction.
//! - Counter wrap / kernel reset / `boot_id` change / clock jump re-establishes baselines instead of fabricating zeros.
//! - Disk and network byte counters filter virtual devices (`loop`, `ram`, `veth`, `docker`, `br-`, `lo`).

use cloudlink_core::monitor_contract::{HostSample, ProbeArch, ProbeCapabilities};

#[cfg(target_os = "linux")]
#[path = "collector_linux.rs"]
mod platform;

#[cfg(not(target_os = "linux"))]
#[path = "collector_stub.rs"]
mod platform;

pub use platform::{
    CollectorState, collect_capabilities, collect_host_sample, current_arch, read_host_oom_kills,
};

/// Computes CPU usage percentage (0..=100) from cumulative kernel CPU ticks.
/// Returns `None` if counters reset or total delta is zero (never fabricates zero on reset).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn compute_cpu_pct(prev_total: u64, prev_idle: u64, curr_total: u64, curr_idle: u64) -> Option<f64> {
    if curr_total <= prev_total || curr_idle < prev_idle {
        return None;
    }
    let delta_total = curr_total - prev_total;
    let delta_idle = curr_idle - prev_idle;
    if delta_total == 0 {
        return None;
    }
    let busy = delta_total.saturating_sub(delta_idle) as f64;
    let pct = (busy / (delta_total as f64)) * 100.0;
    Some(pct.clamp(0.0, 100.0))
}

/// Computes bytes/sec rate across monotonic elapsed seconds, rejecting counter resets.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn compute_rate(prev: u64, curr: u64, elapsed_secs: f64) -> Option<f64> {
    if curr < prev || elapsed_secs <= 0.0 || !elapsed_secs.is_finite() {
        return None;
    }
    Some(((curr - prev) as f64) / elapsed_secs)
}

/// Evaluates whether a Linux block device name represents a physical disk rather than loop/ram/partition.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn is_physical_block_device(name: &str) -> bool {
    if name.is_empty()
        || name.starts_with("loop")
        || name.starts_with("ram")
        || name.starts_with("zram")
        || name.starts_with("dm-")
        || name.starts_with("sr")
        || name.starts_with("fd")
    {
        return false;
    }
    if let Some(rest) = name.strip_prefix("nvme") {
        // Keep nvme0n1, skip partitions like nvme0n1p1
        return !rest.contains('p');
    }
    if name.starts_with("mmcblk") {
        return !name.contains('p');
    }
    // Keep sda / vda / xvda, skip sda1 / vda1 / xvda1
    if name.starts_with("sd") || name.starts_with("vd") || name.starts_with("xvd") || name.starts_with("hd") {
        return !name.bytes().last().is_some_and(|b| b.is_ascii_digit());
    }
    true
}

/// Evaluates whether a Linux network interface should be counted in host network throughput.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn is_counted_network_interface(name: &str) -> bool {
    if name.is_empty() || name == "lo" {
        return false;
    }
    const VIRTUAL_PREFIXES: &[&str] = &[
        "veth",
        "docker",
        "br-",
        "virbr",
        "cni",
        "flannel",
        "cali",
        "cilium",
        "kube-",
        "tun",
        "tap",
        "podman",
    ];
    !VIRTUAL_PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

#[allow(dead_code)]
fn _assert_platform_signatures(
    state: &mut CollectorState,
    storage_bytes: u64,
) -> (ProbeArch, Result<HostSample, String>, fn() -> ProbeCapabilities) {
    let arch = current_arch();
    let sample = collect_host_sample(state, storage_bytes);
    (arch, sample, || {
        // Type-check helper only.
        unreachable!()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_and_rate_formulas_guard_resets() {
        assert_eq!(compute_cpu_pct(100, 80, 200, 150), Some(30.0));
        assert_eq!(compute_cpu_pct(200, 100, 150, 90), None);
        assert_eq!(compute_cpu_pct(100, 80, 100, 80), None);
        assert_eq!(compute_rate(1000, 2500, 15.0), Some(100.0));
        assert_eq!(compute_rate(2500, 1000, 15.0), None);
        assert_eq!(compute_rate(1000, 2000, 0.0), None);
    }

    #[test]
    fn device_filters_skip_virtual_and_partitions() {
        assert!(is_physical_block_device("sda"));
        assert!(!is_physical_block_device("sda1"));
        assert!(is_physical_block_device("nvme0n1"));
        assert!(!is_physical_block_device("nvme0n1p1"));
        assert!(!is_physical_block_device("loop0"));
        assert!(!is_physical_block_device("dm-0"));

        assert!(is_counted_network_interface("eth0"));
        assert!(is_counted_network_interface("ens3"));
        assert!(!is_counted_network_interface("lo"));
        assert!(!is_counted_network_interface("veth1234"));
        assert!(!is_counted_network_interface("docker0"));
        assert!(!is_counted_network_interface("br-abc123"));
    }
}
