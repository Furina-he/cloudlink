//! Native Linux collector using `procfs` 0.18 and `zbus` 6 (zero root / zero docker.sock required).
//! References Beszel v0.21.2 (MIT) Linux memory, counter-reset, and virtualization edge-case handling.

use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cloudlink_core::monitor_contract::{HostSample, ProbeArch, ProbeCapabilities, ProbeCapabilityAvailability};
use procfs::{Current, CurrentSI, DiskStats, KernelStats, LoadAverage, Meminfo, Uptime};

use super::{compute_cpu_pct, compute_rate, is_counted_network_interface, is_physical_block_device};

#[derive(Default)]
pub struct CollectorState {
    prev_boot_id: Option<String>,
    prev_wall_ms: Option<i64>,
    prev_instant: Option<Instant>,
    prev_cpu: Option<(u64, u64)>,
    prev_disk: Option<(u64, u64)>,
    prev_net: Option<(u64, u64)>,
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

fn read_boot_id() -> String {
    fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "unknown-boot".to_string())
}

/// Reads cumulative kernel OOM kill count from `/proc/vmstat` (`oom_kill <n>`).
/// Returns `None` if `/proc/vmstat` is unreadable or lacks the counter.
pub fn read_host_oom_kills() -> Option<u64> {
    let text = fs::read_to_string("/proc/vmstat").ok()?;
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        if parts.next() == Some("oom_kill") {
            return parts.next().and_then(|v| v.parse::<u64>().ok());
        }
    }
    None
}

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn read_root_disk_bytes() -> (u64, u64) {
    // Use POSIX `df -kP /` so we avoid introducing extra FFI crates outside PRD §8.1.
    let Ok(output) = Command::new("df").args(["-kP", "/"]).output() else {
        return (0, 0);
    };
    if !output.status.success() {
        return (0, 0);
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let Some(line) = text.lines().nth(1) else {
        return (0, 0);
    };
    let cols: Vec<&str> = line.split_whitespace().collect();
    if cols.len() < 4 {
        return (0, 0);
    }
    let total_kib = cols[1].parse::<u64>().unwrap_or(0);
    let used_kib = cols[2].parse::<u64>().unwrap_or(0);
    (total_kib.saturating_mul(1024), used_kib.saturating_mul(1024))
}

fn read_disk_totals() -> Option<(u64, u64)> {
    let stats = DiskStats::current().ok()?;
    let mut read_bytes = 0u64;
    let mut write_bytes = 0u64;
    for disk in stats.0 {
        if !is_physical_block_device(&disk.name) {
            continue;
        }
        read_bytes = read_bytes.saturating_add(disk.sectors_read.saturating_mul(512));
        write_bytes = write_bytes.saturating_add(disk.sectors_written.saturating_mul(512));
    }
    Some((read_bytes, write_bytes))
}

fn read_net_totals() -> Option<(u64, u64)> {
    let map = procfs::net::dev_status().ok()?;
    let mut rx = 0u64;
    let mut tx = 0u64;
    for (name, dev) in map {
        if !is_counted_network_interface(&name) {
            continue;
        }
        rx = rx.saturating_add(dev.recv_bytes);
        tx = tx.saturating_add(dev.sent_bytes);
    }
    Some((rx, tx))
}

pub fn collect_host_sample(state: &mut CollectorState, storage_bytes: u64) -> Result<HostSample, String> {
    let kernel = KernelStats::current().map_err(|e| format!("read /proc/stat failed: {e}"))?;
    let meminfo = Meminfo::current().map_err(|e| format!("read /proc/meminfo failed: {e}"))?;
    let load = LoadAverage::current().map_err(|e| format!("read /proc/loadavg failed: {e}"))?;
    let uptime = Uptime::current().map_err(|e| format!("read /proc/uptime failed: {e}"))?;

    let now_ms = now_epoch_ms();
    let now_inst = Instant::now();
    let boot_id = read_boot_id();

    let mut clock_jumped = false;
    let mut counter_reset = false;
    let elapsed_secs = match (state.prev_instant, state.prev_wall_ms) {
        (Some(prev_inst), Some(prev_wall)) => {
            let mono = now_inst.saturating_duration_since(prev_inst).as_secs_f64();
            let wall_diff = ((now_ms - prev_wall) as f64) / 1000.0;
            if (wall_diff - mono).abs() > 5.0 || wall_diff < 0.0 {
                clock_jumped = true;
            }
            Some(mono)
        }
        _ => None,
    };

    if let Some(prev_boot) = &state.prev_boot_id
        && prev_boot != &boot_id
    {
        counter_reset = true;
    }

    let cpu = &kernel.total;
    let idle = cpu.idle.saturating_add(cpu.iowait.unwrap_or(0));
    let total = cpu
        .user
        .saturating_add(cpu.nice)
        .saturating_add(cpu.system)
        .saturating_add(idle)
        .saturating_add(cpu.irq.unwrap_or(0))
        .saturating_add(cpu.softirq.unwrap_or(0))
        .saturating_add(cpu.steal.unwrap_or(0));

    let cpu_usage_pct = if counter_reset {
        None
    } else if let Some((pt, pi)) = state.prev_cpu {
        match compute_cpu_pct(pt, pi, total, idle) {
            Some(pct) => Some(pct),
            None => {
                if total < pt || idle < pi {
                    counter_reset = true;
                }
                None
            }
        }
    } else {
        None
    };

    let disk_totals = read_disk_totals();
    let (disk_read_bytes_per_sec, disk_write_bytes_per_sec) = match (state.prev_disk, disk_totals, elapsed_secs) {
        (Some((pr, pw)), Some((cr, cw)), Some(dt)) if !counter_reset && dt > 0.0 => {
            let r = compute_rate(pr, cr, dt);
            let w = compute_rate(pw, cw, dt);
            if r.is_none() || w.is_none() {
                counter_reset = true;
            }
            (r, w)
        }
        _ => (None, None),
    };

    let net_totals = read_net_totals();
    let (net_rx_bytes_per_sec, net_tx_bytes_per_sec) = match (state.prev_net, net_totals, elapsed_secs) {
        (Some((prx, ptx)), Some((crx, ctx)), Some(dt)) if !counter_reset && dt > 0.0 => {
            let rx = compute_rate(prx, crx, dt);
            let tx = compute_rate(ptx, ctx, dt);
            if rx.is_none() || tx.is_none() {
                counter_reset = true;
            }
            (rx, tx)
        }
        _ => (None, None),
    };

    state.prev_boot_id = Some(boot_id.clone());
    state.prev_wall_ms = Some(now_ms);
    state.prev_instant = Some(now_inst);
    state.prev_cpu = Some((total, idle));
    state.prev_disk = disk_totals;
    state.prev_net = net_totals;

    let mem_total = meminfo.mem_total;
    let mem_available = meminfo.mem_available.unwrap_or_else(|| {
        meminfo
            .mem_free
            .saturating_add(meminfo.buffers)
            .saturating_add(meminfo.cached)
            .saturating_add(meminfo.s_reclaimable.unwrap_or(0))
    });
    let mem_used = mem_total.saturating_sub(mem_available);
    let swap_total = meminfo.swap_total;
    let swap_used = swap_total.saturating_sub(meminfo.swap_free);
    let (disk_root_total_bytes, disk_root_used_bytes) = read_root_disk_bytes();

    let collected_at = cloudlink_core::time::format_rfc3339(now_ms / 1000);
    let sample_id = format!("{boot_id}:{now_ms}");

    Ok(HostSample {
        schema_version: 1,
        sample_id,
        source: "probe".to_string(),
        collected_at,
        collected_at_ms: now_ms,
        boot_id,
        uptime_secs: uptime.uptime.max(0.0) as u64,
        cpu_usage_pct,
        cpu_cores: kernel.cpu_time.len().max(1) as u32,
        load_1m: f64::from(load.one),
        load_5m: f64::from(load.five),
        load_15m: f64::from(load.fifteen),
        mem_total_bytes: mem_total,
        mem_used_bytes: mem_used,
        mem_available_bytes: mem_available,
        swap_total_bytes: swap_total,
        swap_used_bytes: swap_used,
        disk_root_total_bytes,
        disk_root_used_bytes,
        disk_read_bytes_per_sec,
        disk_write_bytes_per_sec,
        net_rx_bytes_per_sec,
        net_tx_bytes_per_sec,
        clock_jumped,
        counter_reset,
        storage_bytes,
    })
}

fn current_uid_and_user() -> (u32, String) {
    let uid = fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|text| {
            text.lines().find_map(|line| {
                let rest = line.strip_prefix("Uid:")?;
                rest.split_whitespace().nth(1)?.parse::<u32>().ok()
            })
        })
        .unwrap_or(u32::MAX);

    let user = fs::read_to_string("/etc/passwd")
        .ok()
        .and_then(|passwd| {
            passwd.lines().find_map(|line| {
                let mut parts = line.split(':');
                let name = parts.next()?;
                let _pw = parts.next()?;
                let line_uid = parts.next()?.parse::<u32>().ok()?;
                (line_uid == uid).then(|| name.to_string())
            })
        })
        .unwrap_or_else(|| format!("uid:{uid}"));
    (uid, user)
}

fn count_own_listening_sockets() -> u32 {
    let mut own_inodes = HashSet::new();
    if let Ok(entries) = fs::read_dir("/proc/self/fd") {
        for entry in entries.flatten() {
            if let Ok(target) = fs::read_link(entry.path())
                && let Some(raw) = target.to_str()
                && let Some(inner) = raw.strip_prefix("socket:[").and_then(|s| s.strip_suffix(']'))
                && let Ok(inode) = inner.parse::<u64>()
            {
                own_inodes.insert(inode);
            }
        }
    }
    if own_inodes.is_empty() {
        return 0;
    }
    let mut listening = 0u32;
    for path in ["/proc/net/tcp", "/proc/net/tcp6"] {
        if let Ok(text) = fs::read_to_string(path) {
            for line in text.lines().skip(1) {
                let cols: Vec<&str> = line.split_whitespace().collect();
                if cols.len() >= 10
                    && cols[3] == "0A"
                    && let Ok(inode) = cols[9].parse::<u64>()
                    && own_inodes.contains(&inode)
                {
                    listening += 1;
                }
            }
        }
    }
    listening
}

fn detect_cgroup_v2() -> ProbeCapabilityAvailability {
    let path = Path::new("/sys/fs/cgroup/cgroup.controllers");
    match fs::read_to_string(path) {
        Ok(_) => ProbeCapabilityAvailability::Available,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => ProbeCapabilityAvailability::PermissionDenied,
        Err(_) => ProbeCapabilityAvailability::Unavailable,
    }
}

const SYSTEMD_DETECT_TIMEOUT: Duration = Duration::from_secs(5);

async fn detect_systemd_dbus() -> ProbeCapabilityAvailability {
    let Ok(Ok(conn)) = tokio::time::timeout(
        SYSTEMD_DETECT_TIMEOUT,
        zbus::connection::Builder::system()
            .method_timeout(SYSTEMD_DETECT_TIMEOUT)
            .build(),
    )
    .await
    else {
        return ProbeCapabilityAvailability::Unavailable;
    };
    let reply = tokio::time::timeout(
        SYSTEMD_DETECT_TIMEOUT,
        conn.call_method(
            Some("org.freedesktop.systemd1"),
            "/org/freedesktop/systemd1",
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &("org.freedesktop.systemd1.Manager", "Version"),
        ),
    )
    .await;
    let availability = match reply {
        Ok(Ok(_)) => ProbeCapabilityAvailability::Available,
        Ok(Err(zbus::Error::FDO(fdo))) if matches!(fdo.as_ref(), zbus::fdo::Error::AccessDenied(_)) => {
            ProbeCapabilityAvailability::PermissionDenied
        }
        Ok(Err(e)) if e.to_string().to_ascii_lowercase().contains("accessdenied") => {
            ProbeCapabilityAvailability::PermissionDenied
        }
        _ => ProbeCapabilityAvailability::Unavailable,
    };
    let _ = tokio::time::timeout(Duration::from_secs(1), conn.close()).await;
    availability
}

fn has_docker_socket_write_access() -> bool {
    let sock = Path::new("/var/run/docker.sock");
    fs::OpenOptions::new().read(true).write(true).open(sock).is_ok()
}

pub async fn collect_capabilities() -> ProbeCapabilities {
    let (running_uid, running_user) = current_uid_and_user();
    let host_metrics = if KernelStats::current().is_ok() && Meminfo::current().is_ok() {
        ProbeCapabilityAvailability::Available
    } else {
        ProbeCapabilityAvailability::PermissionDenied
    };
    let cgroup_v2 = detect_cgroup_v2();
    let systemd_dbus = detect_systemd_dbus().await;
    let listening_sockets = count_own_listening_sockets();
    let has_docker_socket_access = has_docker_socket_write_access();
    ProbeCapabilities {
        host_metrics,
        cgroup_v2,
        systemd_dbus,
        docker_events: ProbeCapabilityAvailability::Unavailable,
        listening_sockets,
        running_user,
        running_uid,
        has_docker_socket_access,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn detect_systemd_dbus_completes_within_timeout() {
        let res = tokio::time::timeout(SYSTEMD_DETECT_TIMEOUT + Duration::from_secs(2), detect_systemd_dbus()).await;
        assert!(
            res.is_ok(),
            "detect_systemd_dbus must always complete within bounded timeout"
        );
    }
}
