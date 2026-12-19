//! Read-only cgroup v2 container metric collector (PRD §6.2.1 & §8.9 #1).
//! Strictly reads `/sys/fs/cgroup` without `docker.sock` access and never fabricates container
//! health status, restart counts, or exit reasons.

use std::collections::{HashMap, HashSet};

use cloudlink_core::monitor_contract::{
    ContainerSample, MonitorEvent, MonitorEventKind, MonitorEventSeverity,
};

#[cfg(target_os = "linux")]
#[path = "cgroup_linux.rs"]
mod platform;

#[cfg(not(target_os = "linux"))]
mod platform {
    use super::RawContainerReading;

    pub fn scan_cgroup_v2_containers() -> Vec<RawContainerReading> {
        Vec::new()
    }
}

pub use platform::scan_cgroup_v2_containers;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawContainerReading {
    pub container_id: String,
    pub cgroup_path: String,
    pub cpu_usage_usec: Option<u64>,
    pub mem_used_bytes: u64,
    pub mem_limit_bytes: Option<u64>,
    pub oom_kill_count: u64,
    pub io_read_bytes: Option<u64>,
    pub io_write_bytes: Option<u64>,
}

#[derive(Debug, Clone)]
struct PrevContainerCounters {
    ts_ms: i64,
    cpu_usage_usec: Option<u64>,
    io_read_bytes: Option<u64>,
    io_write_bytes: Option<u64>,
    oom_kill_count: u64,
}

#[derive(Debug, Default)]
pub struct CgroupTracker {
    prev: HashMap<String, PrevContainerCounters>,
}

impl CgroupTracker {
    pub fn observe(
        &mut self,
        readings: &[RawContainerReading],
        collected_at_ms: i64,
    ) -> (Vec<ContainerSample>, Vec<MonitorEvent>) {
        let collected_at = cloudlink_core::time::format_rfc3339(collected_at_ms / 1000);
        let mut samples = Vec::with_capacity(readings.len());
        let mut events = Vec::new();
        let mut seen = HashSet::with_capacity(readings.len());

        for r in readings {
            seen.insert(r.container_id.clone());
            let mut counter_reset = false;
            let mut cpu_usage_pct = None;
            let mut io_read_bytes_per_sec = None;
            let mut io_write_bytes_per_sec = None;

            if let Some(prev) = self.prev.get(&r.container_id) {
                let elapsed_ms = collected_at_ms.saturating_sub(prev.ts_ms);
                if elapsed_ms > 0 {
                    let elapsed_secs = (elapsed_ms as f64) / 1000.0;
                    if let (Some(prev_cpu), Some(curr_cpu)) = (prev.cpu_usage_usec, r.cpu_usage_usec) {
                        if curr_cpu >= prev_cpu {
                            let delta_usec = (curr_cpu - prev_cpu) as f64;
                            // 100% = 1 full core = 1_000_000 usec / sec => usec / (elapsed_secs * 10_000)
                            let pct = delta_usec / (elapsed_secs * 10_000.0);
                            if pct.is_finite() {
                                cpu_usage_pct = Some(pct.max(0.0));
                            }
                        } else {
                            counter_reset = true;
                        }
                    }
                    if let (Some(pr), Some(cr)) = (prev.io_read_bytes, r.io_read_bytes) {
                        if cr >= pr {
                            io_read_bytes_per_sec = Some(((cr - pr) as f64) / elapsed_secs);
                        } else {
                            counter_reset = true;
                        }
                    }
                    if let (Some(pw), Some(cw)) = (prev.io_write_bytes, r.io_write_bytes) {
                        if cw >= pw {
                            io_write_bytes_per_sec = Some(((cw - pw) as f64) / elapsed_secs);
                        } else {
                            counter_reset = true;
                        }
                    }
                }

                if r.oom_kill_count > prev.oom_kill_count {
                    let delta = r.oom_kill_count - prev.oom_kill_count;
                    events.push(MonitorEvent {
                        event_id: format!(
                            "evt:container-oom:{}:{collected_at_ms}:{}",
                            r.container_id, r.oom_kill_count
                        ),
                        seq: 0,
                        kind: MonitorEventKind::ContainerOom,
                        severity: MonitorEventSeverity::Critical,
                        subject_type: "container".to_string(),
                        subject_id: r.container_id.clone(),
                        source: "cgroup-v2".to_string(),
                        observed_at: collected_at.clone(),
                        observed_at_ms: collected_at_ms,
                        summary: format!("container-oom:{}", short_id(&r.container_id)),
                        detail: Some(format!("delta={delta} total={}", r.oom_kill_count)),
                        value: Some(delta as f64),
                        threshold: Some(1.0),
                        resolved_at_ms: None,
                    });
                } else if r.oom_kill_count < prev.oom_kill_count {
                    counter_reset = true;
                }
            }

            self.prev.insert(
                r.container_id.clone(),
                PrevContainerCounters {
                    ts_ms: collected_at_ms,
                    cpu_usage_usec: r.cpu_usage_usec,
                    io_read_bytes: r.io_read_bytes,
                    io_write_bytes: r.io_write_bytes,
                    oom_kill_count: r.oom_kill_count,
                },
            );

            samples.push(ContainerSample {
                sample_id: format!("ctr:{}:{collected_at_ms}", r.container_id),
                container_id: r.container_id.clone(),
                cgroup_path: r.cgroup_path.clone(),
                source: "cgroup-v2".to_string(),
                collected_at: collected_at.clone(),
                collected_at_ms,
                cpu_usage_pct,
                mem_used_bytes: r.mem_used_bytes,
                mem_limit_bytes: r.mem_limit_bytes,
                oom_kill_count: r.oom_kill_count,
                io_read_bytes_per_sec,
                io_write_bytes_per_sec,
                counter_reset,
            });
        }

        // Drop disappeared containers so container churn never leaks tracker state.
        self.prev.retain(|id, _| seen.contains(id));

        (samples, events)
    }
}

fn short_id(id: &str) -> &str {
    id.get(..12).unwrap_or(id)
}

fn is_hex_container_id(candidate: &str) -> bool {
    let len = candidate.len();
    (len == 64 || len == 12 || len == 32)
        && candidate
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Extracts a container ID from a relative cgroup v2 directory path (Docker, containerd, Podman, kubepods).
/// Returns `None` for non-container systemd units, slices, or host user sessions.
pub fn extract_container_id(rel_path: &str) -> Option<String> {
    let normalized = rel_path.trim_matches('/');
    if normalized.is_empty() {
        return None;
    }
    let last = normalized.rsplit('/').next()?;
    if last.ends_with(".slice") || last.ends_with(".service") {
        return None;
    }
    if let Some(stem) = last.strip_suffix(".scope") {
        for prefix in [
            "docker-",
            "cri-containerd-",
            "containerd-",
            "libpod-",
            "crio-",
        ] {
            if let Some(id) = stem.strip_prefix(prefix)
                && is_hex_container_id(id)
            {
                return Some(id.to_string());
            }
        }
        return None;
    }
    if is_hex_container_id(last)
        && (normalized.starts_with("docker/")
            || normalized.contains("/docker/")
            || normalized.starts_with("kubepods")
            || normalized.contains("/containerd/"))
    {
        return Some(last.to_string());
    }
    None
}

pub fn parse_cpu_usage_usec(text: &str) -> Option<u64> {
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        if parts.next() == Some("usage_usec") {
            return parts.next().and_then(|v| v.parse::<u64>().ok());
        }
    }
    None
}

/// Computes effective working-set memory (`memory.current - inactive_file`), referencing Beszel v0.21.2.
pub fn parse_memory_effective_bytes(current_text: &str, stat_text: Option<&str>) -> Option<u64> {
    let current = current_text.trim().parse::<u64>().ok()?;
    let inactive_file = stat_text
        .and_then(|s| {
            s.lines().find_map(|line| {
                let mut parts = line.split_whitespace();
                (parts.next() == Some("inactive_file"))
                    .then(|| parts.next().and_then(|v| v.parse::<u64>().ok()))
                    .flatten()
            })
        })
        .unwrap_or(0);
    Some(current.saturating_sub(inactive_file))
}

pub fn parse_memory_limit_bytes(max_text: &str) -> Option<u64> {
    let trimmed = max_text.trim();
    if trimmed.is_empty() || trimmed == "max" {
        return None;
    }
    trimmed.parse::<u64>().ok()
}

pub fn parse_memory_oom_kill(events_text: &str) -> u64 {
    for line in events_text.lines() {
        let mut parts = line.split_whitespace();
        if parts.next() == Some("oom_kill") {
            return parts.next().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
        }
    }
    0
}

pub fn parse_io_stat_bytes(io_text: &str) -> (u64, u64) {
    let mut rbytes = 0u64;
    let mut wbytes = 0u64;
    for line in io_text.lines() {
        for token in line.split_whitespace().skip(1) {
            if let Some(v) = token.strip_prefix("rbytes=").and_then(|s| s.parse::<u64>().ok()) {
                rbytes = rbytes.saturating_add(v);
            } else if let Some(v) = token.strip_prefix("wbytes=").and_then(|s| s.parse::<u64>().ok()) {
                wbytes = wbytes.saturating_add(v);
            }
        }
    }
    (rbytes, wbytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_container_ids_and_ignores_host_units() {
        let hex64 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        assert_eq!(
            extract_container_id(&format!("system.slice/docker-{hex64}.scope")).as_deref(),
            Some(hex64)
        );
        assert_eq!(
            extract_container_id(&format!("user.slice/user-1000.slice/libpod-{hex64}.scope")).as_deref(),
            Some(hex64)
        );
        assert_eq!(
            extract_container_id(&format!("docker/{hex64}")).as_deref(),
            Some(hex64)
        );
        assert_eq!(extract_container_id("system.slice/nginx.service"), None);
        assert_eq!(extract_container_id("user.slice/user-1000.slice/session-1.scope"), None);
    }

    #[test]
    fn parses_cgroup_v2_files_and_tracks_cpu_and_oom() {
        assert_eq!(parse_cpu_usage_usec("usage_usec 2500000\nuser_usec 1000\n"), Some(2_500_000));
        assert_eq!(
            parse_memory_effective_bytes("104857600\n", Some("anon 40000000\ninactive_file 4857600\n")),
            Some(100_000_000)
        );
        assert_eq!(parse_memory_limit_bytes("max\n"), None);
        assert_eq!(parse_memory_limit_bytes("536870912\n"), Some(536_870_912));
        assert_eq!(parse_memory_oom_kill("low 0\noom 1\noom_kill 2\n"), 2);
        assert_eq!(
            parse_io_stat_bytes("8:0 rbytes=1024 wbytes=2048 rios=1\n8:16 rbytes=512 wbytes=1024\n"),
            (1536, 3072)
        );

        let mut tracker = CgroupTracker::default();
        let hex = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789".to_string();
        let r1 = RawContainerReading {
            container_id: hex.clone(),
            cgroup_path: format!("system.slice/docker-{hex}.scope"),
            cpu_usage_usec: Some(1_000_000),
            mem_used_bytes: 50_000_000,
            mem_limit_bytes: Some(500_000_000),
            oom_kill_count: 0,
            io_read_bytes: Some(10_000),
            io_write_bytes: Some(20_000),
        };
        let (s1, e1) = tracker.observe(&[r1], 1_750_000_000_000);
        assert_eq!(s1.len(), 1);
        assert!(s1[0].cpu_usage_pct.is_none());
        assert!(e1.is_empty());

        let r2 = RawContainerReading {
            container_id: hex.clone(),
            cgroup_path: format!("system.slice/docker-{hex}.scope"),
            cpu_usage_usec: Some(8_500_000), // +7.5s CPU over 15s wall = 50% of 1 core
            mem_used_bytes: 90_000_000,
            mem_limit_bytes: Some(500_000_000),
            oom_kill_count: 1,
            io_read_bytes: Some(25_000),
            io_write_bytes: Some(50_000),
        };
        let (s2, e2) = tracker.observe(&[r2], 1_750_000_015_000);
        assert!((s2[0].cpu_usage_pct.unwrap() - 50.0).abs() < 0.01);
        assert_eq!(e2.len(), 1);
        assert_eq!(e2[0].kind, MonitorEventKind::ContainerOom);
    }
}
