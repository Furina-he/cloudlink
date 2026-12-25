//! P15b desktop Backend integration tests:
//! - Cold start, cached first paint (zero SSH), and true snapshot-first paint independent of slow chunk backfill
//! - Multi-server cache isolation (`srv-a` vs `srv-b`)
//! - Same-timestamp multi-record pagination across chunk boundaries + mid-stream disconnect resume (zero dupes, zero misses)
//! - Idempotent full backfill
//! - Source DB rotation, rollup revision change, retention trimming, and `ServerIdentityMismatch` realignment/rejection
//! - Non-overlapping tiered history stitching (`5m` -> `1m` -> `raw`)

use std::collections::HashMap;
use std::sync::{Arc, Barrier, Mutex, mpsc};
use std::time::Duration;

use super::tests::Fixture;
use crate::error::AppError;
use crate::model::asset::Asset;
use crate::model::misc::{ActivityKind, ActivityMessageId, ActivityQuery, IpcErrorId};
use crate::model::monitor::*;
use crate::monitor::cache::LocalDirArtifactSource;
use crate::monitor::lifecycle::{ProbeSshTransport, RemoteExecOutput, RemoteSshTarget};
use crate::monitor_contract::{SyncCursor, SyncNdjsonFrame, SyncRequest, SyncStreamKind};

fn ipc_err_id(err: AppError) -> IpcErrorId {
    match err {
        AppError::Ipc { id, .. } => id,
        other => panic!("expected AppError::Ipc, got {other:?}"),
    }
}

#[derive(Clone)]
struct RemoteServerDataset {
    source_db_id: String,
    host_identity: String,
    rollup_revision: u64,
    retention_days: u32,
    budget_bytes: u64,
    trimmed_by_budget: bool,
    host_raw: Vec<HostSample>,
    host_1m: Vec<HostRollupSample>,
    host_5m: Vec<HostRollupSample>,
    services: Vec<ServiceStateRecord>,
    events: Vec<MonitorEvent>,
    gaps: Vec<CollectionGap>,
}

impl RemoteServerDataset {
    fn coverage(&self) -> MonitorCoverageInfo {
        let raw_start = self.host_raw.iter().map(|s| s.collected_at_ms).min();
        let raw_end = self.host_raw.iter().map(|s| s.collected_at_ms).max();
        let h1_start = self.host_1m.iter().map(|r| r.bucket_start_ms).min();
        let h5_start = self.host_5m.iter().map(|r| r.bucket_start_ms).min();
        let ev_start = self.events.iter().map(|e| e.observed_at_ms).min();
        let earliest = [raw_start, h1_start, h5_start, ev_start].into_iter().flatten().min();
        let latest = [
            raw_end,
            self.host_1m.iter().map(|r| r.bucket_end_ms).max(),
            self.host_5m.iter().map(|r| r.bucket_end_ms).max(),
            self.events.iter().map(|e| e.observed_at_ms).max(),
        ]
        .into_iter()
        .flatten()
        .max();
        MonitorCoverageInfo {
            source_db_id: self.source_db_id.clone(),
            host_identity: self.host_identity.clone(),
            rollup_revision: self.rollup_revision,
            retention_days: self.retention_days,
            budget_bytes: self.budget_bytes,
            storage_bytes: 1_048_576,
            earliest_available_ms: earliest,
            latest_available_ms: latest,
            host_raw_start_ms: raw_start,
            host_1m_start_ms: h1_start,
            host_5m_start_ms: h5_start,
            container_start_ms: None,
            events_start_ms: ev_start,
            trimmed_by_budget: self.trimmed_by_budget,
            trimmed_reason: self.trimmed_by_budget.then(|| "evicted-container-raw".into()),
            last_pruned_at_ms: latest,
        }
    }
}

struct StreamingMockState {
    datasets: HashMap<String, RemoteServerDataset>,
    fail_after_chunks: Option<usize>,
    pause_after_snapshot: Option<(mpsc::Sender<()>, Arc<Barrier>)>,
    ssh_calls: usize,
    sync_calls: usize,
}

struct StreamingMockTransport {
    state: Mutex<StreamingMockState>,
}

impl StreamingMockTransport {
    fn new() -> Self {
        Self {
            state: Mutex::new(StreamingMockState {
                datasets: HashMap::new(),
                fail_after_chunks: None,
                pause_after_snapshot: None,
                ssh_calls: 0,
                sync_calls: 0,
            }),
        }
    }

    fn set_dataset(&self, asset_id: &str, ds: RemoteServerDataset) {
        self.state.lock().unwrap().datasets.insert(asset_id.to_string(), ds);
    }
}

fn mock_caps() -> ProbeCapabilities {
    ProbeCapabilities {
        host_metrics: ProbeCapabilityAvailability::Available,
        cgroup_v2: ProbeCapabilityAvailability::Available,
        systemd_dbus: ProbeCapabilityAvailability::Available,
        docker_events: ProbeCapabilityAvailability::Unavailable,
        listening_sockets: 0,
        running_user: "cloudlink-probe".into(),
        running_uid: 998,
        has_docker_socket_access: false,
    }
}

impl ProbeSshTransport for StreamingMockTransport {
    fn run_remote(
        &self,
        target: &RemoteSshTarget,
        _remote_cmd: &str,
        stdin: &[u8],
        _timeout: Duration,
    ) -> Result<RemoteExecOutput, ProbeErrorCode> {
        let mut st = self.state.lock().unwrap();
        st.ssh_calls += 1;
        let script = String::from_utf8_lossy(stdin);
        if script.contains("set-policy") {
            let days = script
                .split("--retention-days ")
                .nth(1)
                .and_then(|s| s.split_whitespace().next())
                .and_then(|n| n.parse::<u32>().ok())
                .unwrap_or(30);
            let ds = st
                .datasets
                .get_mut(&target.asset_id)
                .ok_or(ProbeErrorCode::ReadbackFailed)?;
            ds.retention_days = days;
            // Simulate retention trimming when shortened to <= 7 days
            if let Some(latest_ms) = ds.coverage().latest_available_ms {
                let cutoff = latest_ms - i64::from(days) * 86_400_000;
                ds.host_5m.retain(|r| r.bucket_start_ms >= cutoff);
                ds.host_1m.retain(|r| r.bucket_start_ms >= cutoff);
                ds.events.retain(|e| e.observed_at_ms >= cutoff);
            }
            let cov = ds.coverage();
            return Ok(RemoteExecOutput {
                exit_code: 0,
                stdout: serde_json::to_vec(&cov).unwrap(),
                stderr: Vec::new(),
            });
        }
        Ok(RemoteExecOutput {
            exit_code: 0,
            stdout: Vec::new(),
            stderr: Vec::new(),
        })
    }

    fn run_remote_streaming(
        &self,
        target: &RemoteSshTarget,
        _remote_cmd: &str,
        stdin: &[u8],
        _timeout: Duration,
        on_line: &mut dyn FnMut(&str) -> Result<(), ProbeErrorCode>,
    ) -> Result<i32, ProbeErrorCode> {
        let req: SyncRequest = serde_json::from_slice(stdin).map_err(|_| ProbeErrorCode::ReadbackFailed)?;
        let (ds, fail_after, pause) = {
            let mut st = self.state.lock().unwrap();
            st.ssh_calls += 1;
            st.sync_calls += 1;
            let ds = st
                .datasets
                .get(&target.asset_id)
                .cloned()
                .ok_or(ProbeErrorCode::ReadbackFailed)?;
            let fail_after = st.fail_after_chunks.take();
            let pause = st.pause_after_snapshot.take();
            (ds, fail_after, pause)
        };

        let coverage = ds.coverage();
        let db_rotated = req
            .expected_db_id
            .as_deref()
            .is_some_and(|exp| !exp.is_empty() && exp != ds.source_db_id);
        let rollup_changed = req
            .expected_rollup_revision
            .is_some_and(|exp| exp > 0 && exp != ds.rollup_revision);

        let mut reset_streams = Vec::new();
        let mut reset_reason = None;
        if db_rotated {
            reset_streams = SyncStreamKind::ALL.to_vec();
            reset_reason = Some("source-db-rotated".into());
        } else if rollup_changed {
            reset_streams = SyncStreamKind::ALL.into_iter().filter(|s| s.is_rollup()).collect();
            reset_reason = Some("rollup-revision-changed".into());
        }

        let meta = SyncNdjsonFrame::Meta {
            source_db_id: ds.source_db_id.clone(),
            host_identity: ds.host_identity.clone(),
            probe_version: "0.9.0".into(),
            protocol_version: PROBE_PROTOCOL_VERSION,
            rollup_revision: ds.rollup_revision,
            coverage: Box::new(coverage.clone()),
            reset_streams: reset_streams.clone(),
            reset_reason,
        };
        on_line(&serde_json::to_string(&meta).unwrap())?;

        if req.include_snapshot {
            let latest_sample = ds.host_raw.last().cloned();
            let report = ProbeHealthReport {
                ok: true,
                version: "0.9.0".into(),
                protocol_version: PROBE_PROTOCOL_VERSION,
                platform: "linux".into(),
                arch: ProbeArch::X86_64,
                db_schema_version: 2,
                db_bytes: coverage.storage_bytes,
                sample_count: ds.host_raw.len() as u64,
                latest_sample,
                capabilities: mock_caps(),
                checked_at: "2026-12-19T06:00:00Z".into(),
                source_db_id: Some(ds.source_db_id.clone()),
                host_identity: Some(ds.host_identity.clone()),
                rollup_revision: Some(ds.rollup_revision),
                coverage: Some(coverage.clone()),
            };
            let snap = SyncNdjsonFrame::Snapshot {
                report: Box::new(report),
                recent_events: ds.events.iter().rev().take(2).cloned().collect(),
                active_services: ds.services.iter().rev().take(2).cloned().collect(),
                active_containers: Vec::new(),
            };
            on_line(&serde_json::to_string(&snap).unwrap())?;
        }

        if let Some((tx, barrier)) = pause {
            let _ = tx.send(());
            barrier.wait();
        }

        let chunk_size = req.chunk_size.max(1);
        let mut emitted_chunks = 0usize;
        let mut total_records = 0u64;

        for sreq in &req.streams {
            let after = if reset_streams.contains(&sreq.stream) {
                None
            } else {
                sreq.after.as_ref()
            };
            let after_ts = after.map(|c| c.ts_ms).unwrap_or(i64::MIN);
            let after_tie = after.map(|c| c.tie_key.as_str()).unwrap_or("");

            let mut rows: Vec<(SyncCursor, serde_json::Value)> = match sreq.stream {
                SyncStreamKind::HostRaw => ds
                    .host_raw
                    .iter()
                    .filter(|r| {
                        r.collected_at_ms > after_ts
                            || (r.collected_at_ms == after_ts && r.sample_id.as_str() > after_tie)
                    })
                    .map(|r| {
                        (
                            SyncCursor {
                                ts_ms: r.collected_at_ms,
                                tie_key: r.sample_id.clone(),
                            },
                            serde_json::to_value(r).unwrap(),
                        )
                    })
                    .collect(),
                SyncStreamKind::Host1m => ds
                    .host_1m
                    .iter()
                    .filter(|r| r.bucket_start_ms > after_ts || (r.bucket_start_ms == after_ts && "host" > after_tie))
                    .map(|r| {
                        (
                            SyncCursor {
                                ts_ms: r.bucket_start_ms,
                                tie_key: "host".into(),
                            },
                            serde_json::to_value(r).unwrap(),
                        )
                    })
                    .collect(),
                SyncStreamKind::Host5m => ds
                    .host_5m
                    .iter()
                    .filter(|r| r.bucket_start_ms > after_ts || (r.bucket_start_ms == after_ts && "host" > after_tie))
                    .map(|r| {
                        (
                            SyncCursor {
                                ts_ms: r.bucket_start_ms,
                                tie_key: "host".into(),
                            },
                            serde_json::to_value(r).unwrap(),
                        )
                    })
                    .collect(),
                SyncStreamKind::ServiceState => ds
                    .services
                    .iter()
                    .filter(|r| {
                        r.observed_at_ms > after_ts
                            || (r.observed_at_ms == after_ts && r.record_id.as_str() > after_tie)
                    })
                    .map(|r| {
                        (
                            SyncCursor {
                                ts_ms: r.observed_at_ms,
                                tie_key: r.record_id.clone(),
                            },
                            serde_json::to_value(r).unwrap(),
                        )
                    })
                    .collect(),
                SyncStreamKind::Events => {
                    let after_seq = after_tie.parse::<i64>().unwrap_or(0);
                    ds.events
                        .iter()
                        .filter(|r| r.observed_at_ms > after_ts || (r.observed_at_ms == after_ts && r.seq > after_seq))
                        .map(|r| {
                            (
                                SyncCursor {
                                    ts_ms: r.observed_at_ms,
                                    tie_key: format!("{:020}", r.seq),
                                },
                                serde_json::to_value(r).unwrap(),
                            )
                        })
                        .collect()
                }
                SyncStreamKind::Gaps => {
                    let after_seq = after_tie.parse::<i64>().unwrap_or(0);
                    ds.gaps
                        .iter()
                        .filter(|r| r.start_ms > after_ts || (r.start_ms == after_ts && r.seq > after_seq))
                        .map(|r| {
                            (
                                SyncCursor {
                                    ts_ms: r.start_ms,
                                    tie_key: format!("{:020}", r.seq),
                                },
                                serde_json::to_value(r).unwrap(),
                            )
                        })
                        .collect()
                }
                _ => Vec::new(),
            };
            rows.sort_by(|a, b| a.0.ts_ms.cmp(&b.0.ts_ms).then_with(|| a.0.tie_key.cmp(&b.0.tie_key)));

            let total_for_stream = rows.len();
            let mut offset = 0usize;
            let mut seq = 0u32;
            while offset < total_for_stream {
                if let Some(limit_chunks) = fail_after
                    && emitted_chunks >= limit_chunks
                {
                    // Simulate abrupt mid-stream SSH drop without sending Done frame
                    return Err(ProbeErrorCode::TransferTruncated);
                }
                let end = (offset + chunk_size).min(total_for_stream);
                let slice = &rows[offset..end];
                let has_more = end < total_for_stream;
                let next_cursor = slice.last().map(|(c, _)| c.clone());
                let items: Vec<serde_json::Value> = slice.iter().map(|(_, v)| v.clone()).collect();
                seq += 1;
                emitted_chunks += 1;
                total_records += items.len() as u64;
                let frame = SyncNdjsonFrame::Chunk {
                    stream: sreq.stream,
                    chunk_seq: seq,
                    count: items.len(),
                    next_cursor,
                    has_more,
                    items,
                };
                on_line(&serde_json::to_string(&frame).unwrap())?;
                offset = end;
            }
        }

        let done = SyncNdjsonFrame::Done {
            total_chunks: emitted_chunks as u32,
            total_records,
            duration_ms: 12,
        };
        on_line(&serde_json::to_string(&done).unwrap())?;
        Ok(0)
    }
}

fn sample_at(ts_ms: i64, sid: &str, cpu: f64, mem_used: u64) -> HostSample {
    HostSample {
        schema_version: 1,
        sample_id: sid.into(),
        source: "probe".into(),
        collected_at: crate::time::format_rfc3339(ts_ms / 1000),
        collected_at_ms: ts_ms,
        boot_id: "boot-1".into(),
        uptime_secs: 3600,
        cpu_usage_pct: Some(cpu),
        cpu_cores: 4,
        load_1m: 0.5,
        load_5m: 0.4,
        load_15m: 0.3,
        mem_total_bytes: 4_000_000_000,
        mem_used_bytes: mem_used,
        mem_available_bytes: 4_000_000_000u64.saturating_sub(mem_used),
        swap_total_bytes: 0,
        swap_used_bytes: 0,
        disk_root_total_bytes: 40_000_000_000,
        disk_root_used_bytes: 10_000_000_000,
        disk_read_bytes_per_sec: Some(1024.0),
        disk_write_bytes_per_sec: Some(2048.0),
        net_rx_bytes_per_sec: Some(4096.0),
        net_tx_bytes_per_sec: Some(2048.0),
        clock_jumped: false,
        counter_reset: false,
        storage_bytes: 1_048_576,
    }
}

fn rollup_at(
    layer: MetricLayer,
    start_ms: i64,
    width_ms: i64,
    rev: u64,
    cpu_max: f64,
    mem_max: u64,
) -> HostRollupSample {
    HostRollupSample {
        layer,
        bucket_start_ms: start_ms,
        bucket_end_ms: start_ms + width_ms,
        rollup_revision: rev,
        sample_count: 4,
        expected_count: 4,
        coverage_ratio: 1.0,
        cpu_avg_pct: Some(cpu_max * 0.6),
        cpu_min_pct: Some(cpu_max * 0.3),
        cpu_max_pct: Some(cpu_max),
        load_1m_avg: 0.5,
        load_1m_max: 1.2,
        mem_used_avg_bytes: mem_max / 2,
        mem_used_min_bytes: mem_max / 3,
        mem_used_max_bytes: mem_max,
        mem_total_bytes: 4_000_000_000,
        swap_used_max_bytes: 0,
        swap_total_bytes: 0,
        disk_root_used_avg_bytes: 10_000_000_000,
        disk_root_used_max_bytes: 10_000_000_000,
        disk_root_total_bytes: 40_000_000_000,
        disk_read_avg_bps: Some(512.0),
        disk_read_max_bps: Some(1024.0),
        disk_write_avg_bps: Some(1024.0),
        disk_write_max_bps: Some(2048.0),
        net_rx_avg_bps: Some(2048.0),
        net_rx_max_bps: Some(4096.0),
        net_tx_avg_bps: Some(1024.0),
        net_tx_max_bps: Some(2048.0),
        clock_jumped: false,
        counter_reset: false,
    }
}

fn seed_running_monitor(f: &Fixture, asset_id: &str, host_id: &str, db_id: &str) {
    let mut status = ServerMonitorStatus::disabled(asset_id, crate::time::now_rfc3339());
    status.enabled = true;
    status.state = ProbeLifecycleState::Running;
    status.service_scope = ProbeServiceScope::System;
    status.persistence = ProbePersistenceStatus::Guaranteed;
    status.installed_version = Some("0.9.0".into());
    status.arch = Some(ProbeArch::X86_64);
    status.host_fingerprint = Some(host_id.into());
    status.source_db_id = Some(db_id.into());
    f.backend.database().unwrap().put_server_monitor(&status).unwrap();
}

#[test]
fn p15b_snapshot_first_paint_independent_of_backfill_and_multi_server_isolation() {
    let f = Fixture::new();
    let srv_a = f.seed_ready_server();
    let id_a = srv_a.id().to_string();

    // Seed a second verified server for strict multi-server isolation check
    let mut srv_b = srv_a.as_server().unwrap().clone();
    srv_b.id = "ast_srv_b".into();
    srv_b.name = "Server B".into();
    srv_b.connection.ssh_alias = "srv-b".into();
    srv_b.connection.host = Some("198.51.100.22".into());
    let id_b = srv_b.id.clone();
    f.backend.database().unwrap().upsert_asset(&Asset::Vps(srv_b)).unwrap();

    seed_running_monitor(&f, &id_a, "host-a", "pdb-a-1");
    seed_running_monitor(&f, &id_b, "host-b", "pdb-b-1");

    let empty_dir = tempfile::tempdir().unwrap();
    let transport = Arc::new(StreamingMockTransport::new());
    f.backend.set_monitor_harness(
        transport.clone(),
        Arc::new(LocalDirArtifactSource::new(empty_dir.path())),
        "unused",
        "0.9.0",
    );

    let base_ms = crate::time::now_secs() * 1000 - 60_000;
    // 1. Cold start: querying cache returns empty cleanly with ZERO SSH calls
    let cold = f
        .backend
        .query_server_monitor_history(MonitorHistoryQuery {
            asset_id: id_a.clone(),
            from_ms: base_ms - 3_600_000,
            to_ms: base_ms + 3_600_000,
            include_containers: false,
            include_services: true,
            include_events: true,
        })
        .unwrap();
    assert!(cold.host_series.is_empty());
    assert_eq!(transport.state.lock().unwrap().ssh_calls, 0);

    // Populate distinct datasets for Server A and Server B
    transport.set_dataset(
        &id_a,
        RemoteServerDataset {
            source_db_id: "pdb-a-1".into(),
            host_identity: "host-a".into(),
            rollup_revision: 1,
            retention_days: 30,
            budget_bytes: PROBE_DEFAULT_BUDGET_BYTES,
            trimmed_by_budget: false,
            host_raw: vec![
                sample_at(base_ms, "a:1", 20.0, 1_100_000_000),
                sample_at(base_ms + 15_000, "a:2", 35.0, 1_400_000_000),
                sample_at(base_ms + 30_000, "a:3", 77.5, 2_800_000_000),
            ],
            host_1m: vec![],
            host_5m: vec![],
            services: vec![],
            events: vec![MonitorEvent {
                event_id: "evt:a:1".into(),
                seq: 1,
                kind: MonitorEventKind::HostMemoryHigh,
                severity: MonitorEventSeverity::Critical,
                subject_type: "host".into(),
                subject_id: "memory".into(),
                source: "probe".into(),
                observed_at: crate::time::format_rfc3339(base_ms / 1000),
                observed_at_ms: base_ms + 30_000,
                summary: "host-memory-high:memory".into(),
                detail: None,
                value: Some(93.0),
                threshold: Some(92.0),
                resolved_at_ms: None,
            }],
            gaps: vec![],
        },
    );
    transport.set_dataset(
        &id_b,
        RemoteServerDataset {
            source_db_id: "pdb-b-1".into(),
            host_identity: "host-b".into(),
            rollup_revision: 1,
            retention_days: 30,
            budget_bytes: PROBE_DEFAULT_BUDGET_BYTES,
            trimmed_by_budget: false,
            host_raw: vec![sample_at(base_ms + 5_000, "b:1", 11.0, 600_000_000)],
            host_1m: vec![],
            host_5m: vec![],
            services: vec![],
            events: vec![MonitorEvent {
                event_id: "evt:b:1".into(),
                seq: 1,
                kind: MonitorEventKind::HostReboot,
                severity: MonitorEventSeverity::Critical,
                subject_type: "host".into(),
                subject_id: "host".into(),
                source: "probe".into(),
                observed_at: crate::time::format_rfc3339(base_ms / 1000),
                observed_at_ms: base_ms + 5_000,
                summary: "host-reboot".into(),
                detail: None,
                value: None,
                threshold: None,
                resolved_at_ms: None,
            }],
            gaps: vec![],
        },
    );

    // 2. Snapshot-first paint independent of slow chunk backfill:
    // Pause streaming transport right after Snapshot frame; verify UI/cache reader can ALREADY
    // read the fresh snapshot concurrently while historical chunks are blocked at the barrier!
    let (snap_tx, snap_rx) = mpsc::channel();
    let barrier = Arc::new(Barrier::new(2));
    transport.state.lock().unwrap().pause_after_snapshot = Some((snap_tx, barrier.clone()));

    let backend_bg = Arc::clone(&f.backend);
    let id_a_bg = id_a.clone();
    let handle = std::thread::spawn(move || {
        backend_bg.sync_server_monitor(SyncMonitorRequest {
            asset_id: id_a_bg,
            mode: MonitorSyncMode::Incremental,
            window_hours: None,
            chunk_size: Some(1),
        })
    });

    // Wait until Snapshot frame has been persisted and emitted, while Chunks have NOT arrived yet
    snap_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("snapshot should arrive before backfill completes");

    let mid_sync_cache = f
        .backend
        .query_server_monitor_history(MonitorHistoryQuery {
            asset_id: id_a.clone(),
            from_ms: base_ms - 60_000,
            to_ms: base_ms + 60_000,
            include_containers: false,
            include_services: true,
            include_events: true,
        })
        .unwrap();
    // Latest snapshot (77.5% CPU) is already readable on first paint BEFORE chunks arrive!
    assert_eq!(mid_sync_cache.host_series.len(), 1);
    assert_eq!(mid_sync_cache.host_series[0].cpu_avg_pct, Some(77.5));
    assert_eq!(mid_sync_cache.events.len(), 1);

    // A policy edit while the SSH backlog is still in transit must survive the final status write.
    f.backend
        .set_monitor_hub_sync(SetMonitorHubSyncRequest {
            asset_id: id_a.clone(),
            enabled: true,
        })
        .unwrap();
    // Release barrier so chunk backfill finishes
    barrier.wait();
    let sync_a = handle.join().unwrap().expect("sync_a ok");
    assert!(sync_a.snapshot_updated);
    assert!(sync_a.status.hub_sync_enabled);
    assert!(f.backend.get_server_monitor(&id_a).unwrap().hub_sync_enabled);
    assert_eq!(sync_a.records_applied, 4); // 3 raw + 1 event

    // Sync Server B and confirm strict multi-server isolation
    assert!(f.backend.monitor_work().unwrap().0.iter().any(|s| s.asset_id == id_b));
    let sync_b = f.backend.poll_server_monitor(id_b.clone()).unwrap();
    assert!(
        !f.backend
            .list_monitor_alerts(Some(id_b.clone()), None)
            .unwrap()
            .is_empty()
    );
    assert_eq!(sync_b.records_applied, 2);

    // Cached reads require ZERO additional SSH calls and keep Server A & B strictly isolated
    let calls_before = transport.state.lock().unwrap().ssh_calls;
    let hist_a = f
        .backend
        .query_server_monitor_history(MonitorHistoryQuery {
            asset_id: id_a.clone(),
            from_ms: base_ms - 60_000,
            to_ms: base_ms + 60_000,
            include_containers: false,
            include_services: true,
            include_events: true,
        })
        .unwrap();
    let hist_b = f
        .backend
        .query_server_monitor_history(MonitorHistoryQuery {
            asset_id: id_b.clone(),
            from_ms: base_ms - 60_000,
            to_ms: base_ms + 60_000,
            include_containers: false,
            include_services: true,
            include_events: true,
        })
        .unwrap();
    assert_eq!(transport.state.lock().unwrap().ssh_calls, calls_before);
    assert_eq!(hist_a.host_series.len(), 3);
    assert_eq!(hist_a.events.len(), 1);
    assert_eq!(hist_a.events[0].event_id, "evt:a:1");
    assert_eq!(hist_b.host_series.len(), 1);
    assert_eq!(hist_b.events.len(), 1);
    assert_eq!(hist_b.events[0].event_id, "evt:b:1");
}

#[test]
fn p15b_same_timestamp_multi_records_disconnect_resume_and_realignment() {
    let f = Fixture::new();
    let srv = f.seed_ready_server();
    let asset_id = srv.id().to_string();
    seed_running_monitor(&f, &asset_id, "host-fixed-1", "pdb-rev-1");

    let empty_dir = tempfile::tempdir().unwrap();
    let transport = Arc::new(StreamingMockTransport::new());
    f.backend.set_monitor_harness(
        transport.clone(),
        Arc::new(LocalDirArtifactSource::new(empty_dir.path())),
        "unused",
        "0.9.0",
    );

    let same_ts = 1_750_000_000_000i64;
    // 7 distinct events and 5 distinct service states sharing the EXACT SAME timestamp!
    let same_ts_events: Vec<MonitorEvent> = (1..=7i64)
        .map(|seq| MonitorEvent {
            event_id: format!("evt:burst:{seq}"),
            seq,
            kind: MonitorEventKind::ServiceFailed,
            severity: MonitorEventSeverity::Critical,
            subject_type: "service".into(),
            subject_id: format!("svc-{seq}.service"),
            source: "systemd-dbus".into(),
            observed_at: crate::time::format_rfc3339(same_ts / 1000),
            observed_at_ms: same_ts,
            summary: format!("service-failed:svc-{seq}.service"),
            detail: None,
            value: Some(seq as f64),
            threshold: None,
            resolved_at_ms: None,
        })
        .collect();
    let same_ts_services: Vec<ServiceStateRecord> = (1..=5usize)
        .map(|i| ServiceStateRecord {
            record_id: format!("svc:burst:{i:02}"),
            unit_name: format!("svc-{i}.service"),
            source: "systemd-dbus".into(),
            observed_at: crate::time::format_rfc3339(same_ts / 1000),
            observed_at_ms: same_ts,
            active_state: "failed".into(),
            sub_state: "failed".into(),
            load_state: "loaded".into(),
            result: Some("exit-code".into()),
            exec_main_status: Some(1),
            n_restarts: Some(1),
            is_checkpoint: false,
        })
        .collect();

    let ds1 = RemoteServerDataset {
        source_db_id: "pdb-rev-1".into(),
        host_identity: "host-fixed-1".into(),
        rollup_revision: 1,
        retention_days: 30,
        budget_bytes: PROBE_DEFAULT_BUDGET_BYTES,
        trimmed_by_budget: false,
        host_raw: vec![sample_at(same_ts, "s:1", 25.0, 1_500_000_000)],
        host_1m: vec![rollup_at(
            MetricLayer::Rollup1m,
            same_ts - 120_000,
            60_000,
            1,
            40.0,
            2_000_000_000,
        )],
        host_5m: vec![
            rollup_at(
                MetricLayer::Rollup5m,
                same_ts - 20 * 86_400_000,
                300_000,
                1,
                55.0,
                2_200_000_000,
            ),
            rollup_at(
                MetricLayer::Rollup5m,
                same_ts - 2 * 86_400_000,
                300_000,
                1,
                60.0,
                2_400_000_000,
            ),
        ],
        services: same_ts_services,
        events: same_ts_events,
        gaps: vec![CollectionGap {
            gap_id: "gap:1".into(),
            seq: 1,
            start_ms: same_ts - 600_000,
            end_ms: same_ts - 300_000,
            duration_secs: 300,
            reason: "probe-gap".into(),
            source: "probe".into(),
        }],
    };
    transport.set_dataset(&asset_id, ds1.clone());

    // 1. Mid-stream disconnect after 4 chunks (splitting right across same-timestamp records!)
    transport.state.lock().unwrap().fail_after_chunks = Some(4);
    let err = f
        .backend
        .sync_server_monitor(SyncMonitorRequest {
            asset_id: asset_id.clone(),
            mode: MonitorSyncMode::Incremental,
            window_hours: None,
            chunk_size: Some(2),
        })
        .unwrap_err();
    assert_eq!(ipc_err_id(err), IpcErrorId::MonitorFailed);

    // 2. Retry incremental sync: resumes cleanly from persisted `(ts_ms, tie_key)` cursors -> ZERO dupes, ZERO misses
    let resumed = f
        .backend
        .sync_server_monitor(SyncMonitorRequest {
            asset_id: asset_id.clone(),
            mode: MonitorSyncMode::Incremental,
            window_hours: None,
            chunk_size: Some(2),
        })
        .unwrap();
    assert!(!resumed.realigned);

    let full_hist = f
        .backend
        .query_server_monitor_history(MonitorHistoryQuery {
            asset_id: asset_id.clone(),
            from_ms: same_ts - 30 * 86_400_000,
            to_ms: same_ts + 60_000,
            include_containers: false,
            include_services: true,
            include_events: true,
        })
        .unwrap();
    assert_eq!(full_hist.events.len(), 7, "all 7 same-timestamp events must arrive");
    assert_eq!(full_hist.services.len(), 5, "all 5 same-timestamp services must arrive");
    assert_eq!(full_hist.gaps.len(), 1);
    // Non-overlapping stitched series: 2 (5m) + 1 (1m) + 1 (raw) = 4 strictly ascending points
    assert_eq!(full_hist.host_series.len(), 4);
    for w in full_hist.host_series.windows(2) {
        assert!(
            w[0].bucket_end_ms <= w[1].bucket_start_ms,
            "tiered series must not overlap"
        );
    }

    // 3. Full backfill idempotency: zero duplicates
    let _backfill = f
        .backend
        .sync_server_monitor(SyncMonitorRequest {
            asset_id: asset_id.clone(),
            mode: MonitorSyncMode::FullBackfill,
            window_hours: None,
            chunk_size: Some(2),
        })
        .unwrap();
    let after_backfill = f
        .backend
        .query_server_monitor_history(MonitorHistoryQuery {
            asset_id: asset_id.clone(),
            from_ms: same_ts - 30 * 86_400_000,
            to_ms: same_ts + 60_000,
            include_containers: false,
            include_services: true,
            include_events: true,
        })
        .unwrap();
    assert_eq!(after_backfill.events.len(), 7);
    assert_eq!(after_backfill.services.len(), 5);

    // 4. Retention policy change 30d -> 7d trims 20-day-old 5m rollup from BOTH remote & desktop cache
    let policy_res = f
        .backend
        .update_server_monitor_policy(UpdateMonitorPolicyRequest {
            asset_id: asset_id.clone(),
            retention_days: 7,
            budget_mib: None,
        })
        .unwrap();
    assert_eq!(policy_res.status.retention_days, 7);
    let after_trim = f
        .backend
        .query_server_monitor_history(MonitorHistoryQuery {
            asset_id: asset_id.clone(),
            from_ms: same_ts - 30 * 86_400_000,
            to_ms: same_ts + 60_000,
            include_containers: false,
            include_services: true,
            include_events: true,
        })
        .unwrap();
    // 20-day-old 5m point trimmed, leaving 2-day-old 5m + 1m + raw = 3 points
    assert_eq!(after_trim.host_series.len(), 3);

    // 5. Rollup revision change (1 -> 2): realigns rollups only, preserves events!
    let mut ds_rollup_v2 = transport.state.lock().unwrap().datasets.get(&asset_id).unwrap().clone();
    ds_rollup_v2.rollup_revision = 2;
    ds_rollup_v2.host_1m = vec![rollup_at(
        MetricLayer::Rollup1m,
        same_ts - 120_000,
        60_000,
        2,
        88.0,
        3_100_000_000,
    )];
    transport.set_dataset(&asset_id, ds_rollup_v2);
    let rev_res = f
        .backend
        .sync_server_monitor(SyncMonitorRequest {
            asset_id: asset_id.clone(),
            mode: MonitorSyncMode::Incremental,
            window_hours: None,
            chunk_size: Some(4),
        })
        .unwrap();
    assert!(rev_res.realigned);
    assert_eq!(rev_res.realign_reason.as_deref(), Some("rollup-revision-changed"));
    let hist_v2 = f
        .backend
        .query_server_monitor_history(MonitorHistoryQuery {
            asset_id: asset_id.clone(),
            from_ms: same_ts - 300_000,
            to_ms: same_ts + 60_000,
            include_containers: false,
            include_services: false,
            include_events: true,
        })
        .unwrap();
    assert!(
        hist_v2
            .host_series
            .iter()
            .any(|p| p.layer == MetricLayer::Rollup1m && p.cpu_max_pct == Some(88.0))
    );
    assert_eq!(
        hist_v2.events.len(),
        7,
        "rollup revision realignment must not wipe events"
    );

    // 6. Source DB rotation (`pdb-rev-1` -> `pdb-rev-2`): wipes stale rows and reloads cleanly
    transport.set_dataset(
        &asset_id,
        RemoteServerDataset {
            source_db_id: "pdb-rev-2".into(),
            host_identity: "host-fixed-1".into(),
            rollup_revision: 1,
            retention_days: 7,
            budget_bytes: PROBE_DEFAULT_BUDGET_BYTES,
            trimmed_by_budget: false,
            host_raw: vec![sample_at(same_ts + 60_000, "newdb:1", 12.0, 900_000_000)],
            host_1m: vec![],
            host_5m: vec![],
            services: vec![],
            events: vec![],
            gaps: vec![],
        },
    );
    let preview = f
        .backend
        .sync_server_monitor(SyncMonitorRequest {
            asset_id: asset_id.clone(),
            mode: MonitorSyncMode::SnapshotOnly,
            window_hours: None,
            chunk_size: None,
        })
        .unwrap();
    assert!(!preview.realigned);
    assert_eq!(preview.status.source_db_id.as_deref(), Some("pdb-rev-1"));
    assert_eq!(preview.status.last_synced_at, rev_res.status.last_synced_at);
    assert_eq!(preview.status.last_sample.unwrap().sample_id, "newdb:1");
    let still_cached = f
        .backend
        .query_server_monitor_history(MonitorHistoryQuery {
            asset_id: asset_id.clone(),
            from_ms: same_ts - 300_000,
            to_ms: same_ts + 60_000,
            include_containers: false,
            include_services: false,
            include_events: true,
        })
        .unwrap();
    assert_eq!(still_cached.host_series, hist_v2.host_series);
    assert_eq!(still_cached.events, hist_v2.events);

    let rot_res = f
        .backend
        .sync_server_monitor(SyncMonitorRequest {
            asset_id: asset_id.clone(),
            mode: MonitorSyncMode::Incremental,
            window_hours: None,
            chunk_size: Some(4),
        })
        .unwrap();
    assert!(rot_res.realigned);
    assert_eq!(rot_res.realign_reason.as_deref(), Some("source-db-rotated"));
    let hist_rot = f
        .backend
        .query_server_monitor_history(MonitorHistoryQuery {
            asset_id: asset_id.clone(),
            from_ms: same_ts - 30 * 86_400_000,
            to_ms: same_ts + 120_000,
            include_containers: false,
            include_services: true,
            include_events: true,
        })
        .unwrap();
    assert_eq!(hist_rot.host_series.len(), 1);
    assert!(hist_rot.events.is_empty());

    // 7. Server identity change (`host-fixed-1` -> `host-imposter`): refused immediately, cache untouched!
    transport.set_dataset(
        &asset_id,
        RemoteServerDataset {
            source_db_id: "pdb-imposter".into(),
            host_identity: "host-imposter".into(),
            rollup_revision: 1,
            retention_days: 30,
            budget_bytes: PROBE_DEFAULT_BUDGET_BYTES,
            trimmed_by_budget: false,
            host_raw: vec![sample_at(same_ts + 120_000, "evil:1", 99.0, 3_900_000_000)],
            host_1m: vec![],
            host_5m: vec![],
            services: vec![],
            events: vec![],
            gaps: vec![],
        },
    );
    let id_err = f
        .backend
        .sync_server_monitor(SyncMonitorRequest {
            asset_id: asset_id.clone(),
            mode: MonitorSyncMode::Incremental,
            window_hours: None,
            chunk_size: Some(4),
        })
        .unwrap_err();
    assert_eq!(ipc_err_id(id_err), IpcErrorId::MonitorFailed);
    let after_mismatch = f.backend.get_server_monitor(&asset_id).unwrap();
    assert_eq!(after_mismatch.state, ProbeLifecycleState::Unverified);
    assert_eq!(
        after_mismatch.last_error.as_ref().map(|e| e.code),
        Some(ProbeErrorCode::ServerIdentityMismatch)
    );
    let untouched = f
        .backend
        .query_server_monitor_history(MonitorHistoryQuery {
            asset_id: asset_id.clone(),
            from_ms: same_ts - 30 * 86_400_000,
            to_ms: same_ts + 240_000,
            include_containers: false,
            include_services: true,
            include_events: true,
        })
        .unwrap();
    // Imposter sample was NOT ingested into cache!
    assert_eq!(untouched.host_series.len(), 1);
    assert_eq!(untouched.host_series[0].cpu_avg_pct, Some(12.0));

    // Activity logs recorded sync and policy updates cleanly
    let acts = f
        .backend
        .list_activity(ActivityQuery {
            before: None,
            limit: 20,
            kinds: Some(vec![ActivityKind::Monitor]),
            asset_id: Some(asset_id),
        })
        .unwrap();
    assert!(acts.iter().any(|a| a.message_id == ActivityMessageId::MonitorSynced));
    assert!(
        acts.iter()
            .any(|a| a.message_id == ActivityMessageId::MonitorPolicyUpdated)
    );
}

#[test]
fn p17a_backoff_preemption_diagnostics_and_target_version_alignment() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    use super::monitor::PollBackoffState;
    use crate::monitor::lifecycle::{DIAG_SSH_HANDSHAKE_TIMEOUT, TransportError};

    // 1. Exponential backoff schedule: 1m -> 2m -> 5m -> 15m (capped)
    assert_eq!(PollBackoffState::interval_for_failures(0), Duration::from_secs(60));
    assert_eq!(PollBackoffState::interval_for_failures(1), Duration::from_secs(120));
    assert_eq!(PollBackoffState::interval_for_failures(2), Duration::from_secs(300));
    assert_eq!(PollBackoffState::interval_for_failures(3), Duration::from_secs(900));
    assert_eq!(PollBackoffState::interval_for_failures(8), Duration::from_secs(900));

    let f = Fixture::new();
    let srv = f.seed_ready_server();
    let asset_id = srv.id().to_string();
    seed_running_monitor(&f, &asset_id, "host-p17a", "pdb-p17a");

    struct PreemptableTransport {
        bg_entered: Mutex<Option<mpsc::Sender<()>>>,
        fail_with_diag: AtomicBool,
        block_streaming: AtomicBool,
        bg_saw_cancel: AtomicBool,
    }

    impl ProbeSshTransport for PreemptableTransport {
        fn run_remote(
            &self,
            _target: &RemoteSshTarget,
            _remote_cmd: &str,
            stdin: &[u8],
            _timeout: Duration,
        ) -> Result<RemoteExecOutput, ProbeErrorCode> {
            let script = String::from_utf8_lossy(stdin);
            if script.contains("SYS_INFO=$(check_scope") {
                return Ok(RemoteExecOutput {
                    exit_code: 0,
                    stdout: b"OS=Linux\nARCH=x86_64\nHOST_ID=host-p17a\nUID=1000\nCAN_SUDO=1\nSYSTEMD_SYSTEM=1\nSYSTEMD_USER=1\nUSER_LINGER=yes\nSYS_INFO=1 0 1\nUSR_INFO=0 0 0\nSYS_ACTIVE=1\nUSR_ACTIVE=0\n".to_vec(),
                    stderr: Vec::new(),
                });
            }
            if script.contains("snapshot --db") {
                let sample = sample_at(crate::time::now_secs() * 1000, "p17:verify:1", 14.0, 1_000_000_000);
                let report = ProbeHealthReport {
                    ok: true,
                    version: "0.10.0".into(),
                    protocol_version: PROBE_PROTOCOL_VERSION,
                    platform: "linux".into(),
                    arch: ProbeArch::X86_64,
                    db_schema_version: 2,
                    db_bytes: 16_384,
                    sample_count: 1,
                    latest_sample: Some(sample),
                    capabilities: mock_caps(),
                    checked_at: crate::time::now_rfc3339(),
                    source_db_id: Some("pdb-p17a".into()),
                    host_identity: Some("host-p17a".into()),
                    rollup_revision: Some(1),
                    coverage: None,
                };
                return Ok(RemoteExecOutput {
                    exit_code: 0,
                    stdout: serde_json::to_vec(&report).unwrap(),
                    stderr: Vec::new(),
                });
            }
            // On-demand SSH snapshot script
            Ok(RemoteExecOutput {
                exit_code: 0,
                stdout: b"BOOT_ID=boot-p17\nCORES=4\nCPU1=100 0 50 850 0 0 0 0\nCPU2=120 0 60 920 0 0 0 0\nUPTIME=1200\nLOAD=0.25 0.20 0.15\nMEM=4194304 2097152 0 0\nDISK=41943040 10485760\n".to_vec(),
                stderr: Vec::new(),
            })
        }

        fn run_remote_streaming_phased(
            &self,
            _target: &RemoteSshTarget,
            _remote_cmd: &str,
            _stdin: &[u8],
            _first_line_timeout: Duration,
            _total_timeout: Duration,
            cancel: Option<&AtomicBool>,
            _on_line: &mut dyn FnMut(&str) -> Result<(), ProbeErrorCode>,
        ) -> Result<i32, TransportError> {
            if let Some(tx) = self.bg_entered.lock().unwrap().take() {
                let _ = tx.send(());
            }
            if self.block_streaming.load(Ordering::SeqCst) {
                let deadline = Instant::now() + Duration::from_secs(5);
                while Instant::now() < deadline {
                    if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                        self.bg_saw_cancel.store(true, Ordering::SeqCst);
                        return Err(TransportError::cancelled());
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            if self.fail_with_diag.load(Ordering::SeqCst) {
                return Err(TransportError::with_diagnostic(
                    ProbeErrorCode::SshUnavailable,
                    DIAG_SSH_HANDSHAKE_TIMEOUT,
                ));
            }
            Err(TransportError::new(ProbeErrorCode::SshUnavailable))
        }
    }

    let transport = Arc::new(PreemptableTransport {
        bg_entered: Mutex::new(None),
        fail_with_diag: AtomicBool::new(true),
        block_streaming: AtomicBool::new(false),
        bg_saw_cancel: AtomicBool::new(false),
    });
    let empty_dir = tempfile::tempdir().unwrap();
    f.backend.set_monitor_harness(
        transport.clone(),
        Arc::new(LocalDirArtifactSource::new(empty_dir.path())),
        "unused",
        "0.12.0",
    );

    // 2. Built-in targetVersion aligns to desktop version without overwriting older installedVersion
    let aligned = f.backend.get_server_monitor(&asset_id).unwrap();
    assert_eq!(aligned.installed_version.as_deref(), Some("0.9.0"));
    assert_eq!(aligned.target_version.as_deref(), Some("0.12.0"));
    let listed = f.backend.list_server_monitors().unwrap();
    assert_eq!(listed[0].installed_version.as_deref(), Some("0.9.0"));
    assert_eq!(listed[0].target_version.as_deref(), Some("0.12.0"));

    // 3. Consecutive background failures escalate backoff (1 -> 2 -> 3) and record desensitized diagnostic
    let _ = f.backend.poll_server_monitor(asset_id.clone()).unwrap_err();
    let st1 = f.backend.monitor.poll_backoff_state(&asset_id).unwrap();
    assert_eq!(st1.consecutive_failures, 1);
    assert_eq!(st1.next_interval(), Duration::from_secs(120));

    let failed = f.backend.get_server_monitor(&asset_id).unwrap();
    assert_eq!(failed.state, ProbeLifecycleState::Unverified);
    assert_eq!(
        failed.last_error.as_ref().and_then(|e| e.detail.as_deref()),
        Some(DIAG_SSH_HANDSHAKE_TIMEOUT)
    );
    let acts = f
        .backend
        .list_activity(ActivityQuery {
            before: None,
            limit: 10,
            kinds: Some(vec![ActivityKind::Monitor]),
            asset_id: Some(asset_id.clone()),
        })
        .unwrap();
    assert!(acts.iter().any(|a| {
        a.message_id == ActivityMessageId::MonitorSynced
            && a.detail
                .as_deref()
                .is_some_and(|d| d.contains("reason=ssh-handshake-timeout"))
    }));

    let _ = f.backend.poll_server_monitor(asset_id.clone()).unwrap_err();
    assert_eq!(
        f.backend.monitor.poll_backoff_state(&asset_id).unwrap().next_interval(),
        Duration::from_secs(300)
    );
    let _ = f.backend.poll_server_monitor(asset_id.clone()).unwrap_err();
    assert_eq!(
        f.backend.monitor.poll_backoff_state(&asset_id).unwrap().next_interval(),
        Duration::from_secs(900)
    );

    // 4. Foreground verify preempts an in-flight background poll instead of returning MonitorBusy,
    //    and clears backoff upon success!
    let (entered_tx, entered_rx) = mpsc::channel();
    transport.block_streaming.store(true, Ordering::SeqCst);
    *transport.bg_entered.lock().unwrap() = Some(entered_tx);
    let bg_backend = Arc::clone(&f.backend);
    let bg_id = asset_id.clone();
    let bg_handle = std::thread::spawn(move || bg_backend.poll_server_monitor(bg_id));

    entered_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("background poll should enter streaming transport");

    let verify_res = f
        .backend
        .verify_server_monitor(&asset_id)
        .expect("foreground verify preempts background");
    assert_eq!(verify_res.status.state, ProbeLifecycleState::Running);
    assert_eq!(verify_res.status.installed_version.as_deref(), Some("0.10.0"));
    assert_eq!(verify_res.status.target_version.as_deref(), Some("0.12.0"));
    assert!(transport.bg_saw_cancel.load(Ordering::SeqCst));
    let _ = bg_handle.join().unwrap();

    // Backoff reset to 0 failures (60s normal interval) after successful foreground verify
    let after_ok = f.backend.monitor.poll_backoff_state(&asset_id).unwrap();
    assert_eq!(after_ok.consecutive_failures, 0);
    assert_eq!(after_ok.next_interval(), Duration::from_secs(60));

    // 5. Foreground read_server_ssh_snapshot also preempts an in-flight background poll
    let (entered_tx2, entered_rx2) = mpsc::channel();
    *transport.bg_entered.lock().unwrap() = Some(entered_tx2);
    transport.bg_saw_cancel.store(false, Ordering::SeqCst);
    let bg_backend2 = Arc::clone(&f.backend);
    let bg_id2 = asset_id.clone();
    let bg_handle2 = std::thread::spawn(move || bg_backend2.poll_server_monitor(bg_id2));

    entered_rx2
        .recv_timeout(Duration::from_secs(2))
        .expect("second background poll should enter streaming transport");
    let snap = f
        .backend
        .read_server_ssh_snapshot(&asset_id)
        .expect("foreground snapshot preempts background");
    assert_eq!(snap.source, "ssh-snapshot");
    assert!(transport.bg_saw_cancel.load(Ordering::SeqCst));
    let _ = bg_handle2.join().unwrap();
}
