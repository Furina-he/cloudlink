//! Host-level anomaly and collection-gap detection for `cloudlink-probe` (PRD §8.9 #1 & #3).
//! Tracks reboots, OOM kills, collection gaps, sustained resource pressure, and recovery with
//! hysteresis so nocturnal spikes and silent outages are reliably persisted for next-day review.

use cloudlink_core::monitor_contract::{
    CollectionGap, HostSample, MonitorEvent, MonitorEventKind, MonitorEventSeverity,
};

const MEM_WARN_PCT: f64 = 85.0;
const MEM_CRIT_PCT: f64 = 92.0;
const MEM_RECOVER_PCT: f64 = 80.0;

const CPU_WARN_PCT: f64 = 90.0;
const CPU_CRIT_PCT: f64 = 98.0;
const CPU_RECOVER_PCT: f64 = 80.0;

const DISK_WARN_PCT: f64 = 85.0;
const DISK_CRIT_PCT: f64 = 92.0;
const DISK_RECOVER_PCT: f64 = 80.0;

#[derive(Debug, Clone, Default)]
pub struct AnomalyOutput {
    pub events: Vec<MonitorEvent>,
    pub gaps: Vec<CollectionGap>,
    pub immediate_flush: bool,
}

#[derive(Debug, Clone, Default)]
struct PressureTracker {
    consecutive_high: u32,
    active: Option<MonitorEventSeverity>,
    peak_pct: f64,
}

impl PressureTracker {
    #[allow(clippy::too_many_arguments)]
    fn observe(
        &mut self,
        pct: f64,
        warn_pct: f64,
        crit_pct: f64,
        recover_pct: f64,
        warn_ticks: u32,
        crit_ticks: u32,
        subject_id: &str,
        high_kind: MonitorEventKind,
        observed_at: &str,
        observed_at_ms: i64,
        events: &mut Vec<MonitorEvent>,
        immediate_flush: &mut bool,
    ) {
        if !pct.is_finite() {
            return;
        }
        if pct >= warn_pct {
            self.consecutive_high = self.consecutive_high.saturating_add(1);
            if pct > self.peak_pct {
                self.peak_pct = pct;
            }
            let target_sev = if pct >= crit_pct && self.consecutive_high >= crit_ticks {
                Some((MonitorEventSeverity::Critical, crit_pct))
            } else if self.consecutive_high >= warn_ticks {
                Some((MonitorEventSeverity::Warning, warn_pct))
            } else {
                None
            };
            if let Some((sev, threshold)) = target_sev {
                let should_emit = match self.active {
                    None => true,
                    Some(MonitorEventSeverity::Warning) if sev == MonitorEventSeverity::Critical => true,
                    _ => false,
                };
                if should_emit {
                    self.active = Some(sev);
                    if sev == MonitorEventSeverity::Critical {
                        *immediate_flush = true;
                    }
                    events.push(MonitorEvent {
                        event_id: format!(
                            "evt:{}:{}:{}:{}",
                            high_kind.as_str(),
                            subject_id,
                            sev.as_str(),
                            observed_at_ms
                        ),
                        seq: 0,
                        kind: high_kind,
                        severity: sev,
                        subject_type: "host".to_string(),
                        subject_id: subject_id.to_string(),
                        source: "probe".to_string(),
                        observed_at: observed_at.to_string(),
                        observed_at_ms,
                        summary: format!("{}:{}", high_kind.as_str(), subject_id),
                        detail: Some(format!("pct={pct:.1} peak={:.1}", self.peak_pct)),
                        value: Some((pct * 10.0).round() / 10.0),
                        threshold: Some(threshold),
                        resolved_at_ms: None,
                    });
                }
            }
        } else {
            self.consecutive_high = 0;
            if self.active.is_some() && pct < recover_pct {
                let peak = self.peak_pct;
                self.active = None;
                self.peak_pct = 0.0;
                events.push(MonitorEvent {
                    event_id: format!("evt:host-pressure-recovered:{subject_id}:{observed_at_ms}"),
                    seq: 0,
                    kind: MonitorEventKind::HostPressureRecovered,
                    severity: MonitorEventSeverity::Info,
                    subject_type: "host".to_string(),
                    subject_id: subject_id.to_string(),
                    source: "probe".to_string(),
                    observed_at: observed_at.to_string(),
                    observed_at_ms,
                    summary: format!("host-pressure-recovered:{subject_id}"),
                    detail: Some(format!("pct={pct:.1} peak={peak:.1}")),
                    value: Some((pct * 10.0).round() / 10.0),
                    threshold: Some(recover_pct),
                    resolved_at_ms: Some(observed_at_ms),
                });
            }
        }
    }
}

pub struct HostAnomalyTracker {
    gap_threshold_ms: i64,
    last_collected_ms: Option<i64>,
    last_boot_id: Option<String>,
    last_uptime_secs: Option<u64>,
    last_oom_kills: Option<u64>,
    cpu_pressure: PressureTracker,
    mem_pressure: PressureTracker,
    disk_pressure: PressureTracker,
}

impl HostAnomalyTracker {
    pub fn new(interval_secs: u64, last_collected_ms: Option<i64>, last_boot_id: Option<String>) -> Self {
        let gap_threshold_ms = (interval_secs.max(1).saturating_mul(3).saturating_mul(1000)).max(45_000) as i64;
        Self {
            gap_threshold_ms,
            last_collected_ms,
            last_boot_id,
            last_uptime_secs: None,
            last_oom_kills: None,
            cpu_pressure: PressureTracker::default(),
            mem_pressure: PressureTracker::default(),
            disk_pressure: PressureTracker::default(),
        }
    }

    pub fn observe(&mut self, sample: &HostSample, host_oom_kills: Option<u64>) -> AnomalyOutput {
        let mut out = AnomalyOutput::default();
        let ts_ms = sample.collected_at_ms;
        let ts_iso = &sample.collected_at;

        // 1. Reboot detection (boot_id change or substantial uptime drop on advancing clock).
        let mut reboot_detected = false;
        let mut reboot_detail = None;
        if let Some(prev_boot) = &self.last_boot_id
            && prev_boot != &sample.boot_id
            && !sample.boot_id.is_empty()
        {
            reboot_detected = true;
            reboot_detail = Some(format!("prev_boot={prev_boot} curr_boot={}", sample.boot_id));
        } else if let (Some(prev_up), Some(prev_ms)) = (self.last_uptime_secs, self.last_collected_ms)
            && ts_ms > prev_ms
            && !sample.clock_jumped
            && sample.uptime_secs.saturating_add(60) < prev_up
        {
            reboot_detected = true;
            reboot_detail = Some(format!("prev_uptime={prev_up} curr_uptime={}", sample.uptime_secs));
        }

        if reboot_detected {
            out.immediate_flush = true;
            out.events.push(MonitorEvent {
                event_id: format!("evt:host-reboot:{}:{ts_ms}", sample.boot_id),
                seq: 0,
                kind: MonitorEventKind::HostReboot,
                severity: MonitorEventSeverity::Critical,
                subject_type: "host".to_string(),
                subject_id: "host".to_string(),
                source: "probe".to_string(),
                observed_at: ts_iso.clone(),
                observed_at_ms: ts_ms,
                summary: "host-reboot".to_string(),
                detail: reboot_detail,
                value: Some(sample.uptime_secs as f64),
                threshold: None,
                resolved_at_ms: None,
            });
            // Reset pressure streaks across a host reboot.
            self.cpu_pressure = PressureTracker::default();
            self.mem_pressure = PressureTracker::default();
            self.disk_pressure = PressureTracker::default();
            self.last_oom_kills = None;
        }

        // 2. Collection gap detection (downtime, probe stop, or forward clock jump).
        if let Some(prev_ms) = self.last_collected_ms {
            let delta_ms = ts_ms.saturating_sub(prev_ms);
            if delta_ms > self.gap_threshold_ms {
                let duration_secs = (delta_ms / 1000).max(1) as u64;
                let reason = if reboot_detected {
                    "host-reboot"
                } else if sample.clock_jumped {
                    "clock-jump"
                } else {
                    "probe-gap"
                };
                out.immediate_flush = true;
                out.gaps.push(CollectionGap {
                    gap_id: format!("gap:{reason}:{prev_ms}:{ts_ms}"),
                    seq: 0,
                    start_ms: prev_ms,
                    end_ms: ts_ms,
                    duration_secs,
                    reason: reason.to_string(),
                    source: "probe".to_string(),
                });
                if !reboot_detected {
                    out.events.push(MonitorEvent {
                        event_id: format!("evt:collection-gap:{prev_ms}:{ts_ms}"),
                        seq: 0,
                        kind: MonitorEventKind::CollectionGap,
                        severity: MonitorEventSeverity::Warning,
                        subject_type: "host".to_string(),
                        subject_id: "host".to_string(),
                        source: "probe".to_string(),
                        observed_at: ts_iso.clone(),
                        observed_at_ms: ts_ms,
                        summary: format!("collection-gap:{reason}"),
                        detail: Some(format!("duration_secs={duration_secs}")),
                        value: Some(duration_secs as f64),
                        threshold: Some((self.gap_threshold_ms / 1000) as f64),
                        resolved_at_ms: Some(ts_ms),
                    });
                }
            }
        }

        // 3. Host kernel OOM counter delta (`/proc/vmstat` `oom_kill`).
        if let Some(curr_oom) = host_oom_kills {
            if let Some(prev_oom) = self.last_oom_kills
                && curr_oom > prev_oom
            {
                let delta = curr_oom - prev_oom;
                out.immediate_flush = true;
                out.events.push(MonitorEvent {
                    event_id: format!("evt:host-oom:{ts_ms}:{curr_oom}"),
                    seq: 0,
                    kind: MonitorEventKind::HostOom,
                    severity: MonitorEventSeverity::Critical,
                    subject_type: "host".to_string(),
                    subject_id: "host".to_string(),
                    source: "probe".to_string(),
                    observed_at: ts_iso.clone(),
                    observed_at_ms: ts_ms,
                    summary: "host-oom".to_string(),
                    detail: Some(format!("delta={delta} total={curr_oom}")),
                    value: Some(delta as f64),
                    threshold: Some(1.0),
                    resolved_at_ms: None,
                });
            }
            self.last_oom_kills = Some(curr_oom);
        }

        // 4. Sustained CPU / Memory / Root Disk pressure and hysteresis recovery.
        if let Some(cpu_pct) = sample.cpu_usage_pct {
            self.cpu_pressure.observe(
                cpu_pct,
                CPU_WARN_PCT,
                CPU_CRIT_PCT,
                CPU_RECOVER_PCT,
                3,
                3,
                "cpu",
                MonitorEventKind::HostCpuHigh,
                ts_iso,
                ts_ms,
                &mut out.events,
                &mut out.immediate_flush,
            );
        }

        if sample.mem_total_bytes > 0 {
            let mem_pct = ((sample.mem_used_bytes as f64) / (sample.mem_total_bytes as f64)) * 100.0;
            self.mem_pressure.observe(
                mem_pct,
                MEM_WARN_PCT,
                MEM_CRIT_PCT,
                MEM_RECOVER_PCT,
                2,
                1,
                "memory",
                MonitorEventKind::HostMemoryHigh,
                ts_iso,
                ts_ms,
                &mut out.events,
                &mut out.immediate_flush,
            );
        }

        if sample.disk_root_total_bytes > 0 {
            let disk_pct = ((sample.disk_root_used_bytes as f64) / (sample.disk_root_total_bytes as f64)) * 100.0;
            self.disk_pressure.observe(
                disk_pct,
                DISK_WARN_PCT,
                DISK_CRIT_PCT,
                DISK_RECOVER_PCT,
                2,
                1,
                "disk-root",
                MonitorEventKind::HostDiskHigh,
                ts_iso,
                ts_ms,
                &mut out.events,
                &mut out.immediate_flush,
            );
        }

        self.last_collected_ms = Some(ts_ms);
        if !sample.boot_id.is_empty() {
            self.last_boot_id = Some(sample.boot_id.clone());
        }
        self.last_uptime_secs = Some(sample.uptime_secs);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_sample(ts_ms: i64, boot: &str, uptime: u64, cpu: f64, mem_pct: f64, disk_pct: f64) -> HostSample {
        let mem_total = 10_000_000_000u64;
        let mem_used = ((mem_total as f64) * (mem_pct / 100.0)) as u64;
        let disk_total = 100_000_000_000u64;
        let disk_used = ((disk_total as f64) * (disk_pct / 100.0)) as u64;
        HostSample {
            schema_version: 1,
            sample_id: format!("{boot}:{ts_ms}"),
            source: "probe".to_string(),
            collected_at: cloudlink_core::time::format_rfc3339(ts_ms / 1000),
            collected_at_ms: ts_ms,
            boot_id: boot.to_string(),
            uptime_secs: uptime,
            cpu_usage_pct: Some(cpu),
            cpu_cores: 4,
            load_1m: 1.0,
            load_5m: 1.0,
            load_15m: 1.0,
            mem_total_bytes: mem_total,
            mem_used_bytes: mem_used,
            mem_available_bytes: mem_total - mem_used,
            swap_total_bytes: 0,
            swap_used_bytes: 0,
            disk_root_total_bytes: disk_total,
            disk_root_used_bytes: disk_used,
            disk_read_bytes_per_sec: None,
            disk_write_bytes_per_sec: None,
            net_rx_bytes_per_sec: None,
            net_tx_bytes_per_sec: None,
            clock_jumped: false,
            counter_reset: false,
            storage_bytes: 0,
        }
    }

    #[test]
    fn detects_reboot_gap_oom_and_nocturnal_memory_spike_recovery() {
        let base = 1_750_000_000_000i64;
        let mut tracker = HostAnomalyTracker::new(15, Some(base), Some("boot-1".to_string()));

        // Normal sample after 15s (baseline OOM = 2)
        let o1 = tracker.observe(&mk_sample(base + 15_000, "boot-1", 1000, 20.0, 50.0, 40.0), Some(2));
        assert!(o1.events.is_empty());
        assert!(o1.gaps.is_empty());

        // Sudden nocturnal memory spike (95%) + OOM kill (2 -> 3) triggers immediate flush
        let o2 = tracker.observe(&mk_sample(base + 30_000, "boot-1", 1015, 25.0, 95.0, 40.0), Some(3));
        assert!(o2.immediate_flush);
        assert!(o2.events.iter().any(|e| e.kind == MonitorEventKind::HostOom));
        assert!(
            o2.events
                .iter()
                .any(|e| e.kind == MonitorEventKind::HostMemoryHigh && e.severity == MonitorEventSeverity::Critical)
        );

        // Memory recovers below 80%
        let o3 = tracker.observe(&mk_sample(base + 45_000, "boot-1", 1030, 20.0, 62.0, 40.0), Some(3));
        assert!(
            o3.events
                .iter()
                .any(|e| e.kind == MonitorEventKind::HostPressureRecovered && e.subject_id == "memory")
        );

        // Standalone 3-minute probe gap without reboot
        let o4 = tracker.observe(
            &mk_sample(base + 225_000, "boot-1", 1210, 20.0, 55.0, 40.0),
            Some(3),
        );
        assert!(o4.immediate_flush);
        assert_eq!(o4.gaps.len(), 1);
        assert_eq!(o4.gaps[0].reason, "probe-gap");
        assert!(o4.events.iter().any(|e| e.kind == MonitorEventKind::CollectionGap));

        // Host reboot across a 2-minute outage
        let o5 = tracker.observe(
            &mk_sample(base + 345_000, "boot-2", 25, 15.0, 30.0, 40.0),
            Some(0),
        );
        assert!(o5.immediate_flush);
        assert!(o5.events.iter().any(|e| e.kind == MonitorEventKind::HostReboot));
        assert_eq!(o5.gaps.len(), 1);
        assert_eq!(o5.gaps[0].reason, "host-reboot");
    }

    #[test]
    fn cpu_requires_sustained_ticks_before_firing() {
        let base = 1_750_000_000_000i64;
        let mut tracker = HostAnomalyTracker::new(15, None, None);
        assert!(
            tracker
                .observe(&mk_sample(base, "b1", 100, 95.0, 40.0, 40.0), None)
                .events
                .is_empty()
        );
        assert!(
            tracker
                .observe(&mk_sample(base + 15_000, "b1", 115, 95.0, 40.0, 40.0), None)
                .events
                .is_empty()
        );
        let third = tracker.observe(&mk_sample(base + 30_000, "b1", 130, 95.0, 40.0, 40.0), None);
        assert!(third.events.iter().any(|e| e.kind == MonitorEventKind::HostCpuHigh));
    }
}
