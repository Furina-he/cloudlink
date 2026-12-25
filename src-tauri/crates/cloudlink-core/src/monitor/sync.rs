//! Single-SSH streaming NDJSON sync engine for `cloudlink-probe` (PRD §8.9 #6 & #7).
//! - Streams `meta` -> `snapshot` -> chunked `(ts_ms, tie_key)` streams -> `done` over ONE SSH session.
//! - Acquires the desktop DB only per-frame (never across network waits) so concurrent cache reads
//!   paint the latest snapshot immediately while historical backfill streams in the background.
//! - Commits each chunk's rows + cursor advance in a single atomic SQLite transaction so disconnects
//!   mid-stream resume with zero duplicates and zero silent misses.
//! - Automatically detects and realigns on source DB rotation, rollup revision changes, retention
//!   trimming, and refuses mismatched host identities (`ServerIdentityMismatch`).

use std::ops::Deref;
use std::time::{Duration, Instant};

use crate::db::Db;
use crate::db::monitor::MonitorSyncStateRecord;
use crate::model::monitor::{
    MonitorCoverageInfo, MonitorSyncMode, ServerMonitorStatus, SyncMonitorRequest, SyncMonitorResult,
};
use crate::monitor::lifecycle::{
    DIAG_PROBE_READBACK_FAILED, ProbeSshTransport, RemoteSshTarget, SSH_SYNC_FIRST_LINE_TIMEOUT,
    SSH_SYNC_TOTAL_TIMEOUT, TransportError, build_sync_remote_cmd, on_pinned_host, sample_is_fresh,
};
use std::sync::atomic::AtomicBool;
use crate::monitor_contract::{
    PROBE_DEFAULT_SYNC_CHUNK_SIZE, PROBE_MAX_SYNC_CHUNK_SIZE, ProbeErrorCode, ProbeLifecycleState, ProbeServiceScope,
    SyncNdjsonFrame, SyncRequest, SyncStreamKind, SyncStreamRequest,
};

/// Convenience entry point when the caller already owns `&Db` (e.g. unit/integration tests).
pub fn sync_remote_monitor<F>(
    transport: &dyn ProbeSshTransport,
    target: &RemoteSshTarget,
    db: &Db,
    current: &ServerMonitorStatus,
    req: &SyncMonitorRequest,
    on_snapshot_ready: F,
) -> Result<SyncMonitorResult, ProbeErrorCode>
where
    F: FnMut(&ServerMonitorStatus),
{
    sync_remote_monitor_with_db_provider(transport, target, || Ok(db), current, req, on_snapshot_ready)
}

/// Core streaming sync engine acquiring the DB handle per frame so concurrent UI cache reads
/// never contend on the DB mutex while waiting for remote SSH chunks.
pub fn sync_remote_monitor_with_db_provider<D, P, F>(
    transport: &dyn ProbeSshTransport,
    target: &RemoteSshTarget,
    acquire_db: P,
    current: &ServerMonitorStatus,
    req: &SyncMonitorRequest,
    on_snapshot_ready: F,
) -> Result<SyncMonitorResult, ProbeErrorCode>
where
    D: Deref<Target = Db>,
    P: Fn() -> Result<D, ProbeErrorCode>,
    F: FnMut(&ServerMonitorStatus),
{
    sync_remote_monitor_with_options(
        transport,
        target,
        acquire_db,
        current,
        req,
        SSH_SYNC_FIRST_LINE_TIMEOUT,
        SSH_SYNC_TOTAL_TIMEOUT,
        None,
        on_snapshot_ready,
    )
    .map_err(|err| err.code)
}

/// Two-phase streaming sync engine with configurable handshake/backfill timeouts, cooperative
/// cancellation, and structured desensitized diagnostics (P17a).
#[allow(clippy::too_many_arguments)]
pub fn sync_remote_monitor_with_options<D, P, F>(
    transport: &dyn ProbeSshTransport,
    target: &RemoteSshTarget,
    acquire_db: P,
    current: &ServerMonitorStatus,
    req: &SyncMonitorRequest,
    first_line_timeout: Duration,
    total_timeout: Duration,
    cancel: Option<&AtomicBool>,
    mut on_snapshot_ready: F,
) -> Result<SyncMonitorResult, TransportError>
where
    D: Deref<Target = Db>,
    P: Fn() -> Result<D, ProbeErrorCode>,
    F: FnMut(&ServerMonitorStatus),
{
    if current.service_scope == ProbeServiceScope::None {
        return Err(TransportError::with_diagnostic(
            ProbeErrorCode::ReadbackFailed,
            DIAG_PROBE_READBACK_FAILED,
        ));
    }

    let started = Instant::now();
    let asset_id = current.asset_id.clone();

    let (prev_state, saved_cursors) = {
        let db = acquire_db()?;
        let state = db
            .get_monitor_sync_state(&asset_id)
            .map_err(|_| ProbeErrorCode::DatabaseError)?;
        let cursors = db
            .list_monitor_sync_cursors(&asset_id)
            .map_err(|_| ProbeErrorCode::DatabaseError)?;
        (state, cursors)
    };

    let pinned_identity = current
        .host_fingerprint
        .clone()
        .or_else(|| prev_state.as_ref().and_then(|s| s.host_identity.clone()));
    let expected_db_id = prev_state
        .as_ref()
        .and_then(|s| s.source_db_id.clone())
        .or_else(|| current.source_db_id.clone());
    let expected_rollup_revision = prev_state.as_ref().map(|s| s.rollup_revision).filter(|r| *r > 0);

    let chunk_size = req
        .chunk_size
        .map(|n| (n as usize).clamp(1, PROBE_MAX_SYNC_CHUNK_SIZE))
        .unwrap_or(PROBE_DEFAULT_SYNC_CHUNK_SIZE);

    let window_from_ms = req.window_hours.map(|hours| {
        let now_ms = crate::time::now_secs().saturating_mul(1000);
        now_ms.saturating_sub(i64::from(hours.max(1)).saturating_mul(3_600_000))
    });

    let streams = match req.mode {
        MonitorSyncMode::SnapshotOnly => Vec::new(),
        MonitorSyncMode::Incremental => SyncStreamKind::ALL
            .into_iter()
            .map(|stream| {
                let after = saved_cursors.get(&stream).cloned();
                let from_ms = if after.is_none() { window_from_ms } else { None };
                SyncStreamRequest {
                    stream,
                    after,
                    from_ms,
                    to_ms: None,
                    limit: None,
                }
            })
            .collect(),
        MonitorSyncMode::FullBackfill => SyncStreamKind::ALL
            .into_iter()
            .map(|stream| SyncStreamRequest {
                stream,
                after: None,
                from_ms: window_from_ms,
                to_ms: None,
                limit: None,
            })
            .collect(),
    };

    let wire_req = SyncRequest {
        include_snapshot: true,
        chunk_size,
        expected_db_id: expected_db_id.clone(),
        expected_host_identity: pinned_identity.clone(),
        expected_rollup_revision,
        streams,
    };
    let stdin_bytes = serde_json::to_vec(&wire_req).map_err(|_| ProbeErrorCode::Internal)?;
    let command = build_sync_remote_cmd(current.service_scope)?;
    let ctl = if current.service_scope == ProbeServiceScope::User {
        r#"export XDG_RUNTIME_DIR="/run/user/$(id -u)"; export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"; systemctl --user"#
    } else {
        "systemctl"
    };
    let remote_cmd = on_pinned_host(
        pinned_identity.as_deref(),
        &format!(
            r#"state=$({ctl} show -p ActiveState --value cloudlink-probe.service 2>/dev/null || echo unknown)
printf 'CLOUDLINK_SERVICE=%s\n' "$state"
{command}"#
        ),
    )?;
    let mut service_active = None;
    let snapshot_only = matches!(req.mode, MonitorSyncMode::SnapshotOnly);

    let mut status = current.clone();
    let mut latest_coverage: Option<MonitorCoverageInfo> = current.coverage.clone();
    let mut latest_source_db_id = expected_db_id;
    let mut preview_rotated_db = false;
    let mut latest_host_identity = pinned_identity.clone();
    let mut latest_rollup_revision = expected_rollup_revision.unwrap_or(0);
    let mut realigned = false;
    let mut realign_reason: Option<String> = None;
    let mut snapshot_updated = false;
    let mut snapshot_ms = 0u32;
    let mut chunks_applied = 0u32;
    let mut records_applied = 0u64;
    let mut any_has_more = false;
    let mut saw_meta = false;
    let mut saw_done = false;

    let exit_code = transport.run_remote_streaming_phased(
        target,
        &remote_cmd,
        &stdin_bytes,
        first_line_timeout,
        total_timeout,
        cancel,
        &mut |line| {
            if !saw_meta && let Some(state) = line.strip_prefix("CLOUDLINK_SERVICE=") {
                service_active = match state {
                    "active" => Some(true),
                    "inactive" | "failed" => Some(false),
                    _ => None,
                };
                return Ok(());
            }
            let frame: SyncNdjsonFrame = serde_json::from_str(line).map_err(|_| ProbeErrorCode::ReadbackFailed)?;
            match frame {
                SyncNdjsonFrame::Meta {
                    source_db_id,
                    host_identity,
                    rollup_revision,
                    coverage,
                    reset_streams,
                    reset_reason,
                    ..
                } => {
                    let coverage = *coverage;
                    if let Some(pinned) = pinned_identity.as_deref()
                        && !pinned.is_empty()
                        && !host_identity.is_empty()
                        && pinned != host_identity
                    {
                        return Err(ProbeErrorCode::ServerIdentityMismatch);
                    }
                    saw_meta = true;

                    let mut effective_resets = reset_streams;
                    let mut effective_reason = reset_reason;
                    if effective_resets.is_empty()
                        && let Some(prev_db) = prev_state.as_ref().and_then(|s| s.source_db_id.as_deref())
                        && !prev_db.is_empty()
                        && prev_db != source_db_id
                    {
                        effective_resets = SyncStreamKind::ALL.to_vec();
                        effective_reason = Some("source-db-rotated".to_string());
                    }
                    if snapshot_only {
                        // Keep the cached history's identity and coverage together until a stream realigns it.
                        preview_rotated_db = latest_source_db_id.as_ref().is_some_and(|id| *id != source_db_id);
                        if !preview_rotated_db {
                            latest_source_db_id = Some(source_db_id);
                            latest_coverage = Some(coverage);
                        }
                        return Ok(());
                    }

                    {
                        let db = acquire_db()?;
                        if !effective_resets.is_empty() {
                            // Older probes replay all rollups. Keep the readable cache until each replacement arrives.
                            effective_resets
                                .retain(|s| !s.is_rollup() || effective_reason.as_deref() == Some("source-db-rotated"));
                            db.realign_monitor_cache_streams(&asset_id, &effective_resets, effective_reason.as_deref())
                                .map_err(|_| ProbeErrorCode::DatabaseError)?;
                            realigned = true;
                            realign_reason = effective_reason;
                        }

                        latest_source_db_id = Some(source_db_id.clone());
                        latest_host_identity = Some(host_identity.clone());
                        latest_rollup_revision = rollup_revision;
                        latest_coverage = Some(coverage.clone());

                        let now = crate::time::now_rfc3339();
                        db.put_monitor_sync_state(&MonitorSyncStateRecord {
                            asset_id: asset_id.clone(),
                            source_db_id: Some(source_db_id),
                            host_identity: Some(host_identity),
                            rollup_revision,
                            coverage: Some(coverage),
                            last_synced_at: prev_state.as_ref().and_then(|s| s.last_synced_at.clone()),
                            last_realigned_reason: realign_reason.clone(),
                            updated_at: now,
                        })
                        .map_err(|_| ProbeErrorCode::DatabaseError)?;
                    }
                }
                SyncNdjsonFrame::Snapshot {
                    report,
                    recent_events,
                    active_services,
                    active_containers,
                } => {
                    if !saw_meta {
                        return Err(ProbeErrorCode::TransferTruncated);
                    }
                    let report = *report;
                    let fresh = sample_is_fresh(&report);
                    if let Some(pinned) = pinned_identity.as_deref()
                        && let Some(rep_id) = report.host_identity.as_deref()
                        && !pinned.is_empty()
                        && !rep_id.is_empty()
                        && pinned != rep_id
                    {
                        return Err(ProbeErrorCode::ServerIdentityMismatch);
                    }
                    {
                        let db = acquire_db()?;
                        if !preview_rotated_db {
                            db.apply_monitor_sync_snapshot(
                                &asset_id,
                                &report,
                                &recent_events,
                                &active_services,
                                &active_containers,
                            )
                            .map_err(|_| ProbeErrorCode::DatabaseError)?;
                        }

                        let now = crate::time::now_rfc3339();
                        status.installed_version = Some(report.version);
                        status.arch = Some(report.arch);
                        status.running_user = Some(report.capabilities.running_user.clone());
                        status.last_verified_at = Some(now.clone());
                        status.last_sample_at = report.latest_sample.as_ref().map(|s| s.collected_at.clone());
                        status.last_sample = report.latest_sample.clone();
                        status.docker_events_enabled = report.capabilities.docker_events
                            == crate::monitor_contract::ProbeCapabilityAvailability::Available
                            && service_active == Some(true);
                        status.docker_events_source = status.docker_events_enabled.then(|| "journald".into());
                        status.capabilities = Some(report.capabilities);
                        status.storage_bytes = Some(report.db_bytes);
                        status.source_db_id.clone_from(&latest_source_db_id);
                        if let Some(id) = report.host_identity.or_else(|| latest_host_identity.clone()) {
                            status.host_fingerprint = Some(id);
                        }
                        if !preview_rotated_db && let Some(cov) = report.coverage.or_else(|| latest_coverage.clone()) {
                            status.retention_days = cov.retention_days;
                            status.budget_bytes = cov.budget_bytes;
                            status.storage_bytes = Some(cov.storage_bytes);
                            latest_coverage = Some(cov.clone());
                            status.coverage = Some(cov);
                        }
                        status.state = match service_active {
                            Some(true) if fresh && status.enabled => ProbeLifecycleState::Running,
                            Some(false) => ProbeLifecycleState::Stopped,
                            None if current.state == ProbeLifecycleState::Stopped => ProbeLifecycleState::Stopped,
                            _ => ProbeLifecycleState::Unverified,
                        };
                        status.last_error = None;
                        status.updated_at = now;

                        db.save_monitor_readback(&mut status)
                            .map_err(|_| ProbeErrorCode::DatabaseError)?;
                    }

                    snapshot_updated = true;
                    snapshot_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
                    // DB guard is dropped before notifying UI so immediate history queries never block.
                    on_snapshot_ready(&status);
                }
                SyncNdjsonFrame::Chunk {
                    stream,
                    next_cursor,
                    has_more,
                    items,
                    ..
                } => {
                    if !saw_meta || snapshot_only {
                        return Err(ProbeErrorCode::TransferTruncated);
                    }
                    let applied = {
                        let db = acquire_db()?;
                        db.apply_monitor_sync_chunk(&asset_id, stream, &items, next_cursor.as_ref())
                            .map_err(|_| ProbeErrorCode::DatabaseError)?
                    };
                    chunks_applied = chunks_applied.saturating_add(1);
                    records_applied = records_applied.saturating_add(applied as u64);
                    any_has_more |= has_more;
                }
                SyncNdjsonFrame::Done { .. } => {
                    saw_done = true;
                }
            }
            Ok(())
        },
    )?;

    if exit_code == 49 {
        return Err(TransportError::new(ProbeErrorCode::ServerIdentityMismatch));
    }
    if exit_code == 48 {
        return Err(TransportError::with_diagnostic(
            ProbeErrorCode::ReadbackFailed,
            DIAG_PROBE_READBACK_FAILED,
        ));
    }
    if exit_code != 0 || !saw_meta || !saw_done {
        return Err(if exit_code == 255 {
            TransportError::new(ProbeErrorCode::SshUnavailable)
        } else if !saw_meta {
            TransportError::with_diagnostic(ProbeErrorCode::TransferTruncated, DIAG_PROBE_READBACK_FAILED)
        } else {
            TransportError::new(ProbeErrorCode::TransferTruncated)
        });
    }

    let synced_at = crate::time::now_rfc3339();
    if !snapshot_only {
        status.last_synced_at = Some(synced_at.clone());
    }
    status.updated_at = synced_at.clone();
    if let Some(ref cov) = latest_coverage {
        status.coverage = Some(cov.clone());
        status.retention_days = cov.retention_days;
        status.budget_bytes = cov.budget_bytes;
        status.storage_bytes = Some(cov.storage_bytes);
    }
    {
        let db = acquire_db()?;
        db.save_monitor_readback(&mut status)
            .map_err(|_| ProbeErrorCode::DatabaseError)?;
        if !snapshot_only {
            if let Some(cov) = latest_coverage.as_ref() {
                let trimmed = db
                    .trim_monitor_cache_to_coverage(&asset_id, cov)
                    .map_err(|_| ProbeErrorCode::DatabaseError)?;
                if trimmed > 0 && !realigned {
                    realigned = true;
                    realign_reason = Some(
                        if cov.trimmed_by_budget {
                            "budget-trimmed"
                        } else {
                            "retention-trimmed"
                        }
                        .into(),
                    );
                }
            }
            db.put_monitor_sync_state(&MonitorSyncStateRecord {
                asset_id: asset_id.clone(),
                source_db_id: latest_source_db_id,
                host_identity: latest_host_identity,
                rollup_revision: latest_rollup_revision,
                coverage: latest_coverage.clone(),
                last_synced_at: Some(synced_at.clone()),
                last_realigned_reason: realign_reason.clone(),
                updated_at: synced_at,
            })
            .map_err(|_| ProbeErrorCode::DatabaseError)?;
        }
    }

    Ok(SyncMonitorResult {
        asset_id,
        status,
        coverage: latest_coverage,
        realigned,
        realign_reason,
        snapshot_updated,
        chunks_applied,
        records_applied,
        has_more: any_has_more,
        snapshot_ms,
        total_ms: started.elapsed().as_millis().min(u32::MAX as u128) as u32,
    })
}
