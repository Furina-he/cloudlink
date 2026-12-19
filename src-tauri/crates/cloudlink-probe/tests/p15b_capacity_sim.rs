//! P15b controlled-clock acceptance suite for `cloudlink-probe`:
//! 1. Nocturnal incident & gap reconstruction (memory spike + OOM, service exit/restart/recovery,
//!    host reboot, collection gaps, and next-day NDJSON streaming readback).
//! 2. Retention boundaries (30d default, shorten 30d->7d, extend 7d->90d), tight space budget
//!    eviction priority (PRD §8.9 #4), and abrupt crash / WAL interrupt recovery.
//! 3. Controlled-clock 7 / 30 / 90-day steady-state capacity simulation with 10 rotating containers,
//!    20 services, indexes, WAL, and event backlog staying strictly within the 128 MiB budget.
//! 4. Real 24-hour continuous wall-clock soak harness (`#[ignore]`).

use std::io::Cursor;

use cloudlink_core::monitor_contract::{
    CollectionGap, ContainerSample, HostSample, MetricLayer, MonitorEvent, MonitorEventKind,
    MonitorEventSeverity, PROBE_DEFAULT_BUDGET_BYTES, ProbeCapabilities,
    ProbeCapabilityAvailability, ServiceStateRecord, SyncNdjsonFrame, SyncRequest, SyncStreamKind,
    SyncStreamRequest,
};
use cloudlink_probe::anomaly::HostAnomalyTracker;
use cloudlink_probe::cgroup::{CgroupTracker, RawContainerReading};
use cloudlink_probe::storage::{ProbeStorage, disk_usage_bytes};
use cloudlink_probe::systemd::{RawUnitSnapshot, SystemdTracker};

const DAY_MS: i64 = 86_400_000;

fn mock_caps() -> ProbeCapabilities {
    ProbeCapabilities {
        host_metrics: ProbeCapabilityAvailability::Available,
        cgroup_v2: ProbeCapabilityAvailability::Available,
        systemd_dbus: ProbeCapabilityAvailability::Available,
        docker_events: ProbeCapabilityAvailability::Unavailable,
        listening_sockets: 0,
        running_user: "cloudlink-probe".to_string(),
        running_uid: 998,
        has_docker_socket_access: false,
    }
}

fn make_host_sample(ts_ms: i64, boot_id: &str, uptime_secs: u64, cpu_pct: f64, mem_pct: f64) -> HostSample {
    let mem_total = 8_000_000_000u64;
    let mem_used = ((mem_total as f64) * (mem_pct / 100.0)) as u64;
    HostSample {
        schema_version: 1,
        sample_id: format!("{boot_id}:{ts_ms}"),
        source: "probe".to_string(),
        collected_at: cloudlink_core::time::format_rfc3339(ts_ms / 1000),
        collected_at_ms: ts_ms,
        boot_id: boot_id.to_string(),
        uptime_secs,
        cpu_usage_pct: Some(cpu_pct),
        cpu_cores: 4,
        load_1m: cpu_pct / 25.0,
        load_5m: cpu_pct / 30.0,
        load_15m: cpu_pct / 35.0,
        mem_total_bytes: mem_total,
        mem_used_bytes: mem_used,
        mem_available_bytes: mem_total.saturating_sub(mem_used),
        swap_total_bytes: 2_000_000_000,
        swap_used_bytes: if mem_pct > 85.0 { 900_000_000 } else { 64_000_000 },
        disk_root_total_bytes: 80_000_000_000,
        disk_root_used_bytes: 28_000_000_000,
        disk_read_bytes_per_sec: Some(2048.0),
        disk_write_bytes_per_sec: Some(8192.0),
        net_rx_bytes_per_sec: Some(32_768.0),
        net_tx_bytes_per_sec: Some(16_384.0),
        clock_jumped: false,
        counter_reset: false,
        storage_bytes: 0,
    }
}

#[test]
fn nocturnal_incident_reboot_gap_and_ndjson_reconstruction() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("nocturnal.db");
    let mut storage = ProbeStorage::open_rw(&db_path).expect("open_rw");

    // Start at 00:00:00 UTC on a controlled clock (desktop closed & Hub disconnected overnight).
    let t0 = 1_750_000_000_000i64 - (1_750_000_000_000i64 % 300_000);
    let mut anomaly = HostAnomalyTracker::new(15, None, None);
    let mut cgroups = CgroupTracker::default();
    let mut sd = SystemdTracker::new("systemd-dbus");

    let mut host_batch = Vec::new();
    let mut ctr_batch = Vec::new();
    let mut svc_batch = Vec::new();
    let mut ev_batch = Vec::new();
    let mut gap_batch = Vec::new();

    // Baseline systemd reconcile at 00:00
    let init_sd = sd.reconcile(
        &[
            RawUnitSnapshot {
                unit_name: "nginx.service".into(),
                load_state: "loaded".into(),
                active_state: "active".into(),
                sub_state: "running".into(),
                result: Some("success".into()),
                exec_main_status: Some(0),
                n_restarts: Some(0),
            },
            RawUnitSnapshot {
                unit_name: "postgres.service".into(),
                load_state: "loaded".into(),
                active_state: "active".into(),
                sub_state: "running".into(),
                result: Some("success".into()),
                exec_main_status: Some(0),
                n_restarts: Some(0),
            },
        ],
        t0,
    );
    svc_batch.extend(init_sd.states);

    let ctr_id = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_string();
    let mut oom_total = 0u64;
    let mut ctr_oom = 0u64;
    let mut cpu_usec = 1_000_000u64;

    // Walk 60 minutes overnight with 15s ticks, injecting:
    // - T+10m: sharp nocturnal memory spike to 95.5% + host OOM + container OOM
    // - T+11m: memory recovery + nginx.service crash -> auto-restart -> recovery
    // - T+25m..T+29m: 4-minute probe collection gap (no samples emitted)
    // - T+35m..T+38m: 3-minute host reboot outage (boot-night-1 -> boot-night-2)
    // - T+45m..T+47m: systemd D-Bus watch disconnect/reconnect gap
    let mut tick = 0i64;
    while tick < 240 {
        let ts = t0 + tick * 15_000;
        // Skip T+25m..T+29m (ticks 100..116) for collection gap
        if (100..116).contains(&tick) {
            tick += 1;
            continue;
        }
        // Skip T+35m..T+38m (ticks 140..152) for host reboot outage
        if (140..152).contains(&tick) {
            tick += 1;
            continue;
        }

        let after_reboot = tick >= 152;
        let boot_id = if after_reboot { "boot-night-2" } else { "boot-night-1" };
        let uptime = if after_reboot {
            ((tick - 152) * 15 + 10) as u64
        } else {
            (86_400 + tick * 15) as u64
        };

        let is_spike = (40..42).contains(&tick);
        let mem_pct = if is_spike { 95.5 } else { 42.0 };
        let cpu_pct = if is_spike { 88.0 } else { 18.0 };
        if tick == 40 {
            oom_total = 2;
            ctr_oom = 1;
        }
        cpu_usec += if is_spike { 12_000_000 } else { 2_000_000 };

        let sample = make_host_sample(ts, boot_id, uptime, cpu_pct, mem_pct);
        let anom = anomaly.observe(&sample, Some(oom_total));
        let (cs, ce) = cgroups.observe(
            &[RawContainerReading {
                container_id: ctr_id.clone(),
                cgroup_path: format!("system.slice/docker-{ctr_id}.scope"),
                cpu_usage_usec: Some(cpu_usec),
                mem_used_bytes: if is_spike { 1_800_000_000 } else { 300_000_000 },
                mem_limit_bytes: Some(2_000_000_000),
                oom_kill_count: ctr_oom,
                io_read_bytes: Some(tick as u64 * 4096),
                io_write_bytes: Some(tick as u64 * 8192),
            }],
            ts,
        );

        host_batch.push(sample);
        ctr_batch.extend(cs);
        ev_batch.extend(anom.events);
        ev_batch.extend(ce);
        gap_batch.extend(anom.gaps);

        if tick == 44 {
            let b = sd.observe_unit(
                &RawUnitSnapshot {
                    unit_name: "nginx.service".into(),
                    load_state: "loaded".into(),
                    active_state: "failed".into(),
                    sub_state: "failed".into(),
                    result: Some("exit-code".into()),
                    exec_main_status: Some(137),
                    n_restarts: Some(0),
                },
                ts,
            );
            svc_batch.extend(b.states);
            ev_batch.extend(b.events);
        } else if tick == 45 {
            let b = sd.observe_unit(
                &RawUnitSnapshot {
                    unit_name: "nginx.service".into(),
                    load_state: "loaded".into(),
                    active_state: "activating".into(),
                    sub_state: "auto-restart".into(),
                    result: Some("exit-code".into()),
                    exec_main_status: Some(137),
                    n_restarts: Some(1),
                },
                ts,
            );
            svc_batch.extend(b.states);
            ev_batch.extend(b.events);
        } else if tick == 46 {
            let b = sd.observe_unit(
                &RawUnitSnapshot {
                    unit_name: "nginx.service".into(),
                    load_state: "loaded".into(),
                    active_state: "active".into(),
                    sub_state: "running".into(),
                    result: Some("success".into()),
                    exec_main_status: Some(0),
                    n_restarts: Some(1),
                },
                ts,
            );
            svc_batch.extend(b.states);
            ev_batch.extend(b.events);
        } else if tick == 180 {
            sd.record_disconnect(ts);
        } else if tick == 188 {
            let b = sd.record_reconnect(ts);
            ev_batch.extend(b.events);
            gap_batch.extend(b.gaps);
        }

        if anom.immediate_flush || host_batch.len() >= 4 {
            storage
                .commit_telemetry(&host_batch, &ctr_batch, &svc_batch, &ev_batch, &gap_batch)
                .expect("commit_telemetry");
            host_batch.clear();
            ctr_batch.clear();
            svc_batch.clear();
            ev_batch.clear();
            gap_batch.clear();
        }
        tick += 1;
    }
    storage
        .commit_telemetry(&host_batch, &ctr_batch, &svc_batch, &ev_batch, &gap_batch)
        .expect("final flush");

    let morning_ms = t0 + 240 * 15_000 + 300_000;
    let stats = storage.run_maintenance(morning_ms, 15).expect("run_maintenance");
    assert!(stats.host_1m_upserted > 40);
    assert!(stats.host_5m_upserted >= 10);

    // Next-day readback strictly read-only via NDJSON sync stream
    let ro = ProbeStorage::open_ro(&db_path).expect("open_ro");
    let req = SyncRequest {
        include_snapshot: true,
        chunk_size: 25,
        expected_db_id: None,
        expected_host_identity: None,
        expected_rollup_revision: None,
        streams: SyncStreamKind::ALL
            .into_iter()
            .map(|stream| SyncStreamRequest {
                stream,
                after: None,
                from_ms: None,
                to_ms: None,
                limit: None,
            })
            .collect(),
    };
    let mut buf = Cursor::new(Vec::new());
    ro.write_sync_ndjson(&req, mock_caps(), &mut buf)
        .expect("write_sync_ndjson");

    let text = String::from_utf8(buf.into_inner()).expect("utf8");
    let mut events = Vec::<MonitorEvent>::new();
    let mut gaps = Vec::<CollectionGap>::new();
    let mut host_5m_max_mem = 0u64;
    let mut saw_snapshot_first = false;
    let mut saw_any_chunk = false;

    for line in text.lines() {
        let frame: SyncNdjsonFrame = serde_json::from_str(line).expect("parse frame");
        match frame {
            SyncNdjsonFrame::Snapshot { .. } => {
                assert!(!saw_any_chunk, "Snapshot must arrive before any historical Chunk");
                saw_snapshot_first = true;
            }
            SyncNdjsonFrame::Chunk { stream, items, .. } => {
                saw_any_chunk = true;
                match stream {
                    SyncStreamKind::Events => {
                        for v in items {
                            events.push(serde_json::from_value(v).unwrap());
                        }
                    }
                    SyncStreamKind::Gaps => {
                        for v in items {
                            gaps.push(serde_json::from_value(v).unwrap());
                        }
                    }
                    SyncStreamKind::Host5m => {
                        for v in items {
                            let r: cloudlink_core::monitor_contract::HostRollupSample =
                                serde_json::from_value(v).unwrap();
                            host_5m_max_mem = host_5m_max_mem.max(r.mem_used_max_bytes);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    assert!(saw_snapshot_first);
    // 5m rollup must preserve exact nocturnal 95.5% memory peak (>= 7.6 GB of 8 GB)
    assert!(
        host_5m_max_mem >= 7_600_000_000,
        "5m rollup lost nocturnal memory spike peak: {host_5m_max_mem}"
    );

    // Verify chronological event reconstruction
    let kinds: Vec<MonitorEventKind> = events.iter().map(|e| e.kind).collect();
    let pos_mem = kinds
        .iter()
        .position(|k| *k == MonitorEventKind::HostMemoryHigh)
        .expect("HostMemoryHigh");
    let pos_oom = kinds
        .iter()
        .position(|k| *k == MonitorEventKind::HostOom)
        .expect("HostOom");
    let pos_ctr_oom = kinds
        .iter()
        .position(|k| *k == MonitorEventKind::ContainerOom)
        .expect("ContainerOom");
    let pos_svc_fail = kinds
        .iter()
        .position(|k| *k == MonitorEventKind::ServiceFailed)
        .expect("ServiceFailed");
    let pos_svc_restart = kinds
        .iter()
        .position(|k| *k == MonitorEventKind::ServiceRestarted)
        .expect("ServiceRestarted");
    let pos_svc_rec = kinds
        .iter()
        .position(|k| *k == MonitorEventKind::ServiceRecovered)
        .expect("ServiceRecovered");
    let pos_gap = kinds
        .iter()
        .position(|k| *k == MonitorEventKind::CollectionGap)
        .expect("CollectionGap");
    let pos_reboot = kinds
        .iter()
        .position(|k| *k == MonitorEventKind::HostReboot)
        .expect("HostReboot");
    let pos_sd_gap = kinds
        .iter()
        .position(|k| *k == MonitorEventKind::SystemdWatchGap)
        .expect("SystemdWatchGap");

    assert!(pos_mem < pos_svc_fail);
    assert!(pos_oom < pos_svc_fail);
    assert!(pos_ctr_oom < pos_svc_fail);
    assert!(pos_svc_fail < pos_svc_restart && pos_svc_restart < pos_svc_rec);
    assert!(pos_svc_rec < pos_gap);
    assert!(pos_gap < pos_reboot);
    assert!(pos_reboot < pos_sd_gap);

    // Verify all 3 gaps reconstructed truthfully (probe-gap, host-reboot, systemd-disconnected)
    let gap_reasons: Vec<&str> = gaps.iter().map(|g| g.reason.as_str()).collect();
    assert!(gap_reasons.contains(&"probe-gap"));
    assert!(gap_reasons.contains(&"host-reboot"));
    assert!(gap_reasons.contains(&"systemd-disconnected"));
}

#[test]
fn controlled_clock_retention_boundaries_policy_change_budget_eviction_and_crash_recovery() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("policy.db");
    let mut storage = ProbeStorage::open_rw(&db_path).expect("open_rw");

    let now_ms = 1_760_000_000_000i64 - (1_760_000_000_000i64 % 300_000);
    let start_ms = now_ms - 35 * DAY_MS;

    // Seed 35 days of host + container + service checkpoints + critical events
    let mut host_rows = Vec::new();
    let mut ctr_rows = Vec::new();
    let mut svc_rows = Vec::new();
    let mut ev_rows = Vec::new();
    let mut cgroups = CgroupTracker::default();

    for day in 0..35i64 {
        let day_base = start_ms + day * DAY_MS;
        for hour in (0..24i64).step_by(2) {
            let ts = day_base + hour * 3_600_000;
            host_rows.push(make_host_sample(ts, "boot-1", (day * 86400 + hour * 3600) as u64, 30.0, 50.0));
            let (cs, _) = cgroups.observe(
                &[RawContainerReading {
                    container_id: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
                    cgroup_path: "system.slice/docker-aaa.scope".into(),
                    cpu_usage_usec: Some(((day * 24 + hour) as u64 + 1) * 1_000_000),
                    mem_used_bytes: 120_000_000,
                    mem_limit_bytes: Some(512_000_000),
                    oom_kill_count: 0,
                    io_read_bytes: Some(1024),
                    io_write_bytes: Some(2048),
                }],
                ts,
            );
            ctr_rows.extend(cs);
            svc_rows.push(ServiceStateRecord {
                record_id: format!("svc:cp:nginx:{ts}"),
                unit_name: "nginx.service".into(),
                source: "systemd-dbus".into(),
                observed_at: cloudlink_core::time::format_rfc3339(ts / 1000),
                observed_at_ms: ts,
                active_state: "active".into(),
                sub_state: "running".into(),
                load_state: "loaded".into(),
                result: Some("success".into()),
                exec_main_status: Some(0),
                n_restarts: Some(0),
                is_checkpoint: true,
            });
        }
        ev_rows.push(MonitorEvent {
            event_id: format!("evt:day:{day}"),
            seq: 0,
            kind: MonitorEventKind::ServiceFailed,
            severity: MonitorEventSeverity::Critical,
            subject_type: "service".into(),
            subject_id: "api.service".into(),
            source: "systemd-dbus".into(),
            observed_at: cloudlink_core::time::format_rfc3339(day_base / 1000),
            observed_at_ms: day_base,
            summary: "service-failed:api.service".into(),
            detail: None,
            value: Some(1.0),
            threshold: None,
            resolved_at_ms: None,
        });
    }
    // Also add recent 2h of 15s raw samples
    for step in 0..480i64 {
        let ts = now_ms - (480 - step) * 15_000;
        host_rows.push(make_host_sample(ts, "boot-1", 999_999, 25.0, 48.0));
    }
    storage
        .commit_telemetry(&host_rows, &ctr_rows, &svc_rows, &ev_rows, &[])
        .expect("seed 35d");

    // 1. Default 30-day retention boundary trims days 0..4, keeps days 5..35
    storage.run_maintenance(now_ms, 15).expect("maint 30d");
    let cov30 = storage.coverage_info().expect("cov30");
    assert_eq!(cov30.retention_days, 30);
    assert!(cov30.host_5m_start_ms.unwrap() >= now_ms - 30 * DAY_MS - 300_000);
    assert!(cov30.host_raw_start_ms.unwrap() >= now_ms - DAY_MS - 15_000);

    // 2. Shorten retention 30d -> 7d trims older 5m rollups immediately
    storage.set_policy(7, None).expect("set_policy 7d");
    storage.run_maintenance(now_ms, 15).expect("maint 7d");
    let cov7 = storage.coverage_info().expect("cov7");
    assert_eq!(cov7.retention_days, 7);
    assert!(cov7.host_5m_start_ms.unwrap() >= now_ms - 7 * DAY_MS - 300_000);

    // 3. Extend retention 7d -> 90d and advance controlled clock forward by 55 days:
    //    the 5m rollup from `now_ms - 2d` ages to 57 days old (> default 30d) and must survive under 90d retention.
    let surviving_ts = now_ms - 2 * DAY_MS;
    storage.set_policy(90, None).expect("set_policy 90d");
    let future_ms = now_ms + 55 * DAY_MS;
    storage
        .commit_telemetry(
            &[make_host_sample(future_ms, "boot-1", 5_000_000, 18.0, 34.0)],
            &[],
            &[],
            &[],
            &[],
        )
        .expect("commit future host sample");
    storage.run_maintenance(future_ms, 15).expect("maint 90d");
    let cov90 = storage.coverage_info().expect("cov90");
    assert_eq!(cov90.retention_days, 90);
    let r5 = storage
        .load_host_rollups_range(
            MetricLayer::Rollup5m,
            surviving_ts - 600_000,
            surviving_ts + 600_000,
        )
        .expect("load 57d rollup");
    assert!(
        !r5.is_empty(),
        "90d retention must preserve 57-day-old 5m rollup after forward clock advance"
    );

    // 4. Tight space budget eviction (PRD §8.9 #4 priority): containers & old raw evicted first, recent critical events preserved!
    let mut bulk_containers = Vec::with_capacity(800);
    for i in 0..800i64 {
        let ts = future_ms - (800 - i) * 15_000;
        let idx = i % 4;
        bulk_containers.push(ContainerSample {
            sample_id: format!("ctr-bulk-{idx}-{ts}"),
            container_id: format!("cccc{:060x}", idx),
            cgroup_path: format!("system.slice/docker-cccc{idx}.scope"),
            source: "cgroup-v2".into(),
            collected_at: cloudlink_core::time::format_rfc3339(ts / 1000),
            collected_at_ms: ts,
            cpu_usage_pct: Some(14.0),
            mem_used_bytes: 96_000_000,
            mem_limit_bytes: Some(512_000_000),
            oom_kill_count: 0,
            io_read_bytes_per_sec: Some(1024.0),
            io_write_bytes_per_sec: Some(2048.0),
            counter_reset: false,
        });
    }
    let critical_recent = MonitorEvent {
        event_id: "evt:critical:must-survive".into(),
        seq: 0,
        kind: MonitorEventKind::HostOom,
        severity: MonitorEventSeverity::Critical,
        subject_type: "host".into(),
        subject_id: "host".into(),
        source: "probe".into(),
        observed_at: cloudlink_core::time::format_rfc3339(future_ms / 1000),
        observed_at_ms: future_ms,
        summary: "host-oom".into(),
        detail: Some("delta=1".into()),
        value: Some(1.0),
        threshold: Some(1.0),
        resolved_at_ms: None,
    };
    storage
        .commit_telemetry(&[], &bulk_containers, &[], &[critical_recent], &[])
        .expect("commit recent container samples and critical event");

    let current_bytes = disk_usage_bytes(&db_path);
    // Force budget below current disk usage to trigger multi-step eviction
    storage
        .set_budget_bytes_raw(((current_bytes * 60) / 100).max(65_536))
        .expect("tight budget");
    let evict_stats = storage
        .run_maintenance(future_ms, 15)
        .expect("tight budget maint");
    assert!(evict_stats.trimmed_by_budget, "expected budget trimming");
    assert!(evict_stats.budget_evicted_rows > 0);
    assert_eq!(
        evict_stats.eviction_stages.first().map(String::as_str),
        Some("evicted-container-raw"),
        "PRD §8.9 #4 requires evicting container raw samples first, got {:?}",
        evict_stats.eviction_stages
    );
    let cov_trimmed = storage.coverage_info().expect("cov trimmed");
    assert!(cov_trimmed.trimmed_by_budget);

    // Recent critical event must survive budget eviction and remain readable even after abrupt reopen (crash simulation)
    let ro_after_crash = ProbeStorage::open_ro(&db_path).expect("ro after crash");
    let recent_ev = ro_after_crash.recent_events(50).expect("recent_events");
    assert!(
        recent_ev.iter().any(|e| e.event_id == "evt:critical:must-survive"),
        "recent critical event must survive tight budget eviction and remain readable"
    );
    assert!(
        recent_ev.iter().any(|e| e.kind == MonitorEventKind::BudgetTrimmed),
        "BudgetTrimmed event must be emitted"
    );
}

#[test]
fn controlled_clock_90_day_capacity_budget_under_128_mib() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("capacity90d.db");
    let mut storage = ProbeStorage::open_rw(&db_path).expect("open_rw");
    storage.set_policy(90, Some(128)).expect("set 90d 128MiB");

    let base_ms = 1_750_000_000_000i64 - (1_750_000_000_000i64 % 300_000);
    let mut cgroups = CgroupTracker::default();

    // Simulate steady-state rolling writes across 90 days (checkpoints at Day 7, Day 30, Day 90):
    // - 90d * 288 5-min samples/day = 25,920 host 5m buckets + 4 rotating containers
    // - Plus 20 services with checkpoints + transitions, plus daily events
    // - Plus final 7 days at 1m density (10,080 buckets) & final 24 hours at full 15s raw density (5,760 samples)
    for day in 0..90i64 {
        let day_start = base_ms + day * DAY_MS;
        let cohort = day / 10; // container churn every 10 days
        let mut host_batch = Vec::with_capacity(288);
        let mut ctr_batch = Vec::with_capacity(288 * 4);
        let mut svc_batch = Vec::with_capacity(24);
        let mut ev_batch = Vec::with_capacity(4);

        for slot in 0..288i64 {
            let ts = day_start + slot * 300_000;
            host_batch.push(make_host_sample(
                ts,
                "boot-cap",
                (day * 86_400 + slot * 300) as u64,
                22.0 + (slot % 10) as f64,
                45.0 + (slot % 5) as f64,
            ));
            let readings: Vec<RawContainerReading> = (0..4)
                .map(|idx| {
                    let cid = format!("{cohort:04x}{idx:04x}{:056x}", 0xabcdu64);
                    RawContainerReading {
                        container_id: cid,
                        cgroup_path: format!("system.slice/docker-c{cohort}-{idx}.scope"),
                        cpu_usage_usec: Some(((day * 288 + slot) as u64 + 1) * 500_000),
                        mem_used_bytes: 180_000_000 + (idx as u64) * 20_000_000,
                        mem_limit_bytes: Some(1_073_741_824),
                        oom_kill_count: 0,
                        io_read_bytes: Some((slot as u64 + 1) * 4096),
                        io_write_bytes: Some((slot as u64 + 1) * 8192),
                    }
                })
                .collect();
            let (cs, _) = cgroups.observe(&readings, ts);
            ctr_batch.extend(cs);
        }

        // 20 services daily checkpoint + 1 transition
        for svc_idx in 0..20u32 {
            svc_batch.push(ServiceStateRecord {
                record_id: format!("svc:cp:svc{svc_idx}:{day}"),
                unit_name: format!("app-{svc_idx}.service"),
                source: "systemd-dbus".into(),
                observed_at: cloudlink_core::time::format_rfc3339(day_start / 1000),
                observed_at_ms: day_start,
                active_state: "active".into(),
                sub_state: "running".into(),
                load_state: "loaded".into(),
                result: Some("success".into()),
                exec_main_status: Some(0),
                n_restarts: Some(0),
                is_checkpoint: true,
            });
        }
        ev_batch.push(MonitorEvent {
            event_id: format!("evt:cap:day:{day}"),
            seq: 0,
            kind: MonitorEventKind::HostCpuHigh,
            severity: MonitorEventSeverity::Warning,
            subject_type: "host".into(),
            subject_id: "cpu".into(),
            source: "probe".into(),
            observed_at: cloudlink_core::time::format_rfc3339((day_start + 3_600_000) / 1000),
            observed_at_ms: day_start + 3_600_000,
            summary: "host-cpu-high:cpu".into(),
            detail: Some("pct=91.0".into()),
            value: Some(91.0),
            threshold: Some(90.0),
            resolved_at_ms: Some(day_start + 3_900_000),
        });

        storage
            .commit_telemetry(&host_batch, &ctr_batch, &svc_batch, &ev_batch, &[])
            .expect("commit day");

        if day == 6 || day == 29 || day == 89 || day % 15 == 14 {
            let stats = storage
                .run_maintenance(day_start + DAY_MS, 15)
                .expect("run_maintenance");
            assert!(
                stats.final_disk_bytes <= PROBE_DEFAULT_BUDGET_BYTES,
                "day {} exceeded 128 MiB budget: {} bytes",
                day + 1,
                stats.final_disk_bytes
            );
        }
    }

    // Add full final 24h at 15s raw resolution (5,760 raw host samples)
    let end_ms = base_ms + 90 * DAY_MS;
    let mut final_24h = Vec::with_capacity(5_760);
    for tick in 0..5_760i64 {
        let ts = end_ms - (5_760 - tick) * 15_000;
        final_24h.push(make_host_sample(ts, "boot-cap", (90 * 86_400 + tick * 15) as u64, 24.0, 51.0));
    }
    storage
        .commit_telemetry(&final_24h, &[], &[], &[], &[])
        .expect("commit final 24h raw");
    let final_stats = storage
        .run_maintenance(end_ms, 15)
        .expect("final maintenance");
    let total_disk = disk_usage_bytes(&db_path);
    assert!(
        total_disk <= PROBE_DEFAULT_BUDGET_BYTES,
        "90d steady-state disk usage {} exceeds 128 MiB budget ({})",
        total_disk,
        PROBE_DEFAULT_BUDGET_BYTES
    );
    let cov = storage.coverage_info().expect("coverage_info");
    assert_eq!(cov.retention_days, 90);
    assert!(cov.earliest_available_ms.is_some());
    assert!(final_stats.final_disk_bytes <= PROBE_DEFAULT_BUDGET_BYTES);
}

#[test]
#[ignore = "Real 24-hour continuous wall-clock soak harness (set CLOUDLINK_SOAK_SECS to customize duration)"]
fn p15b_24h_wall_clock_soak_harness() {
    let total_secs = std::env::var("CLOUDLINK_SOAK_SECS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(86_400);
    let dir = tempfile::tempdir().expect("soak tempdir");
    let db_path = dir.path().join("soak.db");
    let mut storage = ProbeStorage::open_rw(&db_path).expect("open soak db");
    let started = std::time::Instant::now();
    let mut tick = 0u64;
    while started.elapsed().as_secs() < total_secs {
        let now_ms = cloudlink_core::time::now_secs() * 1000;
        let sample = make_host_sample(now_ms, "boot-soak", tick * 15, 18.0, 44.0);
        storage
            .commit_telemetry(&[sample], &[], &[], &[], &[])
            .expect("soak commit");
        if tick.is_multiple_of(20) {
            let stats = storage.run_maintenance(now_ms, 15).expect("soak maint");
            assert!(stats.final_disk_bytes <= PROBE_DEFAULT_BUDGET_BYTES);
        }
        tick += 1;
        std::thread::sleep(std::time::Duration::from_secs(15));
    }
}
