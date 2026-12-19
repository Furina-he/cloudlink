//! On-demand read-only SSH current host snapshot when `cloudlink-probe` is not installed,
//! stopped, or installation failed (PRD §6.2.1 & P15a step 3).

use crate::monitor_contract::{HostSample, ProbeErrorCode};

/// Read-only POSIX shell script collecting current host snapshot without modifying anything on VPS.
pub const SSH_SNAPSHOT_SCRIPT: &str = r#"set -eu
BOOT_ID=$(cat /proc/sys/kernel/random/boot_id 2>/dev/null || echo unknown-boot)
CORES=$(nproc 2>/dev/null || grep -c '^processor' /proc/cpuinfo 2>/dev/null || echo 1)
CPU1=$(awk '/^cpu / {print $2,$3,$4,$5,$6,$7,$8,$9}' /proc/stat 2>/dev/null || echo "0 0 0 0 0 0 0 0")
sleep 0.2 2>/dev/null || sleep 1
CPU2=$(awk '/^cpu / {print $2,$3,$4,$5,$6,$7,$8,$9}' /proc/stat 2>/dev/null || echo "0 0 0 0 0 0 0 0")
UPTIME=$(awk '{print int($1)}' /proc/uptime 2>/dev/null || echo 0)
LOAD=$(awk '{print $1,$2,$3}' /proc/loadavg 2>/dev/null || echo "0 0 0")
MEM=$(awk '
  /^MemTotal:/ {t=$2}
  /^MemAvailable:/ {a=$2}
  /^MemFree:/ {f=$2}
  /^Buffers:/ {b=$2}
  /^Cached:/ {c=$2}
  /^SReclaimable:/ {r=$2}
  /^SwapTotal:/ {st=$2}
  /^SwapFree:/ {sf=$2}
  END {
    if (a == "") a = f + b + c + r;
    printf "%d %d %d %d\n", t+0, a+0, st+0, sf+0
  }
' /proc/meminfo 2>/dev/null || echo "0 0 0 0")
DISK=$(df -kP / 2>/dev/null | awk 'NR==2 {print $2, $3}' || echo "0 0")
printf 'BOOT_ID=%s\nCORES=%s\nCPU1=%s\nCPU2=%s\nUPTIME=%s\nLOAD=%s\nMEM=%s\nDISK=%s\n' \
  "$BOOT_ID" "$CORES" "$CPU1" "$CPU2" "$UPTIME" "$LOAD" "$MEM" "$DISK"
"#;

fn parse_cpu_line(line: &str) -> Option<(u64, u64)> {
    let nums: Vec<u64> = line
        .split_whitespace()
        .filter_map(|s| s.parse::<u64>().ok())
        .collect();
    if nums.len() < 4 {
        return None;
    }
    let idle = nums[3].saturating_add(nums.get(4).copied().unwrap_or(0));
    let total = nums.iter().copied().fold(0u64, u64::saturating_add);
    Some((total, idle))
}

pub fn parse_ssh_snapshot(stdout: &str) -> Result<HostSample, ProbeErrorCode> {
    let mut boot_id = "unknown-boot".to_string();
    let mut cores = 1u32;
    let mut cpu1 = None;
    let mut cpu2 = None;
    let mut uptime_secs = 0u64;
    let mut load = (0.0f64, 0.0f64, 0.0f64);
    let mut mem = (0u64, 0u64, 0u64, 0u64);
    let mut disk = (0u64, 0u64);

    for line in stdout.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let v = v.trim();
        match k {
            "BOOT_ID" if !v.is_empty() => boot_id = v.to_string(),
            "CORES" => cores = v.parse::<u32>().unwrap_or(1).max(1),
            "CPU1" => cpu1 = parse_cpu_line(v),
            "CPU2" => cpu2 = parse_cpu_line(v),
            "UPTIME" => uptime_secs = v.parse::<u64>().unwrap_or(0),
            "LOAD" => {
                let p: Vec<f64> = v.split_whitespace().filter_map(|s| s.parse().ok()).collect();
                if p.len() >= 3 {
                    load = (p[0], p[1], p[2]);
                }
            }
            "MEM" => {
                let p: Vec<u64> = v.split_whitespace().filter_map(|s| s.parse().ok()).collect();
                if p.len() >= 4 {
                    mem = (
                        p[0].saturating_mul(1024),
                        p[1].saturating_mul(1024),
                        p[2].saturating_mul(1024),
                        p[3].saturating_mul(1024),
                    );
                }
            }
            "DISK" => {
                let p: Vec<u64> = v.split_whitespace().filter_map(|s| s.parse().ok()).collect();
                if p.len() >= 2 {
                    disk = (p[0].saturating_mul(1024), p[1].saturating_mul(1024));
                }
            }
            _ => {}
        }
    }

    if mem.0 == 0 {
        return Err(ProbeErrorCode::ReadbackFailed);
    }

    let cpu_usage_pct = match (cpu1, cpu2) {
        (Some((t1, i1)), Some((t2, i2))) if t2 > t1 && i2 >= i1 => {
            let dt = t2 - t1;
            let di = i2 - i1;
            Some((((dt.saturating_sub(di)) as f64) / (dt as f64) * 100.0).clamp(0.0, 100.0))
        }
        _ => None,
    };

    let now_secs = crate::time::now_secs();
    let now_ms = now_secs * 1000;
    let mem_used = mem.0.saturating_sub(mem.1);
    let swap_used = mem.2.saturating_sub(mem.3);

    Ok(HostSample {
        schema_version: 1,
        sample_id: format!("ssh:{boot_id}:{now_ms}"),
        source: "ssh-snapshot".to_string(),
        collected_at: crate::time::format_rfc3339(now_secs),
        collected_at_ms: now_ms,
        boot_id,
        uptime_secs,
        cpu_usage_pct,
        cpu_cores: cores,
        load_1m: load.0,
        load_5m: load.1,
        load_15m: load.2,
        mem_total_bytes: mem.0,
        mem_used_bytes: mem_used,
        mem_available_bytes: mem.1,
        swap_total_bytes: mem.2,
        swap_used_bytes: swap_used,
        disk_root_total_bytes: disk.0,
        disk_root_used_bytes: disk.1,
        disk_read_bytes_per_sec: None,
        disk_write_bytes_per_sec: None,
        net_rx_bytes_per_sec: None,
        net_tx_bytes_per_sec: None,
        clock_jumped: false,
        counter_reset: false,
        storage_bytes: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ssh_snapshot_output() {
        let out = "\
BOOT_ID=11111111-2222-3333-4444-555555555555
CORES=4
CPU1=100 0 50 850 0 0 0 0
CPU2=120 0 60 920 0 0 0 0
UPTIME=86400
LOAD=0.35 0.40 0.25
MEM=4096000 3072000 1024000 512000
DISK=41943040 10485760
";
        let sample = parse_ssh_snapshot(out).expect("parse");
        assert_eq!(sample.source, "ssh-snapshot");
        assert_eq!(sample.cpu_cores, 4);
        assert_eq!(sample.cpu_usage_pct, Some(30.0));
        assert_eq!(sample.mem_total_bytes, 4_096_000 * 1024);
        assert_eq!(sample.mem_used_bytes, 1_024_000 * 1024);
        assert_eq!(sample.swap_used_bytes, 512_000 * 1024);
        assert_eq!(sample.disk_root_total_bytes, 41_943_040 * 1024);
    }
}
