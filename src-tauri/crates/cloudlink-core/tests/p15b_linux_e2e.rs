//! Native Linux x86_64 / ARM64 isolated closed-loop E2E acceptance suite for P15b:
//! - Installs real compiled `cloudlink-probe` (system scope) over ephemeral `sshd`
//! - Triggers a real transient systemd failing service (`systemd-run`) and verifies real `zbus` 6
//!   D-Bus subscription captures `ServiceFailed` into local SQLite v2 immediately
//! - Streams NDJSON (`meta` -> `snapshot` -> chunks -> `done`) over a SINGLE SSH session into
//!   a real desktop isolated cache `Db`, asserting snapshot-first callback arrival before Done
//! - Verifies incremental cursor idempotency (zero duplicates), remote `set-policy` (30d -> 14d -> 90d),
//!   and source DB rotation (`source-db-rotated`) cache realignment.

#![cfg(target_os = "linux")]

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use cloudlink_core::db::Db;
use cloudlink_core::model::asset::Asset;
use cloudlink_core::model::monitor::{MonitorHistoryQuery, MonitorSyncMode, SyncMonitorRequest};
use cloudlink_core::monitor::cache::{LocalDirArtifactSource, ProbeArtifactCache};
use cloudlink_core::monitor::lifecycle::{
    RemoteSshTarget, SystemSshTransport, install_or_upgrade_probe, stop_remote_probe, uninstall_remote_probe,
    update_remote_monitor_policy,
};
use cloudlink_core::monitor::sync::sync_remote_monitor;
use cloudlink_core::monitor_contract::{
    MonitorEventKind, ProbeArch, ProbeLifecycleState, ProbeServicePreference, ProbeServiceScope,
};
use cloudlink_core::testkit;

fn current_linux_arch() -> ProbeArch {
    #[cfg(target_arch = "aarch64")]
    {
        ProbeArch::Arm64
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        ProbeArch::X86_64
    }
}

fn env_path(key: &str) -> PathBuf {
    PathBuf::from(std::env::var(key).unwrap_or_else(|_| panic!("missing env {key}")))
}

fn ssh_target(alias: &str) -> RemoteSshTarget {
    RemoteSshTarget {
        asset_id: format!("srv_{alias}"),
        alias: alias.to_string(),
        command_factory: None,
        ssh_exe: PathBuf::from("ssh"),
        ssh_config: Some(env_path("CLOUDLINK_TEST_SSH_CONFIG")),
        known_hosts: Some(env_path("CLOUDLINK_TEST_SSH_KNOWN_HOSTS")),
        extra_args: Vec::new(),
    }
}

#[test]
#[ignore = "Requires disposable Linux runner with ephemeral sshd, systemd, and compiled cloudlink-probe"]
fn p15b_real_linux_systemd_dbus_streaming_sync_policy_and_rotation_e2e() {
    let dist_dir = env_path("CLOUDLINK_TEST_PROBE_DIST");
    let version = std::env::var("CLOUDLINK_TEST_PROBE_VERSION").unwrap_or_else(|_| "0.9.0".into());
    let pubkey = fs::read_to_string(dist_dir.join("ephemeral.pub"))
        .expect("read ephemeral.pub")
        .trim()
        .to_string();

    let cache_root = tempfile::tempdir().expect("cache tempdir");
    let cache = ProbeArtifactCache::with_pubkey(cache_root.path().join("probe-cache"), pubkey);
    let source = LocalDirArtifactSource::new(&dist_dir);
    let transport = SystemSshTransport;
    let target = ssh_target("clsudo");

    let db = Db::open_in_memory().expect("open desktop db");
    let mut server = testkit::hk_edge();
    server.id = target.asset_id.clone();
    server.connection.ssh_alias = target.alias.clone();
    db.upsert_asset(&Asset::Vps(server)).expect("upsert server");

    // 1. Install real compiled probe as low-privilege system service
    let installed = install_or_upgrade_probe(
        &transport,
        &target,
        &cache,
        &source,
        &version,
        ProbeServicePreference::SystemPreferred,
        30,
        128,
        None,
    );
    assert_eq!(
        installed.status.state,
        ProbeLifecycleState::Running,
        "install failed: {:?}",
        installed.status.last_error
    );
    assert_eq!(installed.status.service_scope, ProbeServiceScope::System);
    assert_eq!(installed.status.arch, Some(current_linux_arch()));
    db.put_server_monitor(&installed.status).expect("persist status");

    // Allow zbus D-Bus watcher a moment to complete initial Subscribe + ListUnits baseline
    std::thread::sleep(Duration::from_secs(2));

    // 2. Trigger a real transient failing systemd service and wait briefly for immediate D-Bus flush
    let unit_name = "cloudlink-p15b-fail-test.service";
    let _ = Command::new("sudo")
        .args(["systemctl", "reset-failed", unit_name])
        .status();
    let _ = Command::new("sudo")
        .args([
            "systemd-run",
            "--unit",
            unit_name,
            "/bin/sh",
            "-c",
            "sleep 0.3; exit 42",
        ])
        .status();

    // Poll single-SSH streaming sync until real zbus ServiceFailed event is captured (max ~10s)
    let mut synced_status = installed.status.clone();
    let mut captured_service_fail = false;
    let mut snapshot_fired_count = 0usize;

    for attempt in 0..8 {
        std::thread::sleep(Duration::from_secs(1));
        let mut snap_ready = false;
        let sync_res = sync_remote_monitor(
            &transport,
            &target,
            &db,
            &synced_status,
            &SyncMonitorRequest {
                asset_id: target.asset_id.clone(),
                mode: MonitorSyncMode::Incremental,
                window_hours: None,
                chunk_size: Some(2),
            },
            |st| {
                assert!(st.last_sample.is_some());
                snap_ready = true;
            },
        )
        .unwrap_or_else(|e| panic!("attempt {attempt} sync_remote_monitor failed: {e:?}"));
        assert!(snap_ready, "on_snapshot_ready must fire during streaming sync");
        snapshot_fired_count += 1;
        synced_status = sync_res.status;
        assert!(sync_res.coverage.is_some());

        let now_ms = cloudlink_core::time::now_secs() * 1000;
        let hist = db
            .query_monitor_history(&MonitorHistoryQuery {
                asset_id: target.asset_id.clone(),
                from_ms: now_ms - 3_600_000,
                to_ms: now_ms + 60_000,
                include_containers: true,
                include_services: true,
                include_events: true,
            })
            .expect("query_monitor_history");
        assert!(!hist.host_series.is_empty(), "desktop cache must contain host samples");
        if hist
            .events
            .iter()
            .any(|e| e.kind == MonitorEventKind::ServiceFailed && e.subject_id == unit_name)
        {
            captured_service_fail = true;
            break;
        }
    }
    let _ = Command::new("sudo")
        .args(["systemctl", "reset-failed", unit_name])
        .status();

    assert!(snapshot_fired_count >= 1);
    assert!(
        captured_service_fail,
        "real zbus 6 D-Bus watcher must capture ServiceFailed for {unit_name}"
    );

    // 3. Idempotent full backfill: verify exact event count does not duplicate
    let now_ms = cloudlink_core::time::now_secs() * 1000;
    let before_backfill = db
        .query_monitor_history(&MonitorHistoryQuery {
            asset_id: target.asset_id.clone(),
            from_ms: now_ms - 3_600_000,
            to_ms: now_ms + 60_000,
            include_containers: false,
            include_services: true,
            include_events: true,
        })
        .unwrap();
    let fail_count_before = before_backfill
        .events
        .iter()
        .filter(|e| e.subject_id == unit_name)
        .count();
    let _ = sync_remote_monitor(
        &transport,
        &target,
        &db,
        &synced_status,
        &SyncMonitorRequest {
            asset_id: target.asset_id.clone(),
            mode: MonitorSyncMode::FullBackfill,
            window_hours: None,
            chunk_size: Some(2),
        },
        |_| {},
    )
    .expect("full backfill");
    let after_backfill = db
        .query_monitor_history(&MonitorHistoryQuery {
            asset_id: target.asset_id.clone(),
            from_ms: now_ms - 3_600_000,
            to_ms: now_ms + 60_000,
            include_containers: false,
            include_services: true,
            include_events: true,
        })
        .unwrap();
    let fail_count_after = after_backfill
        .events
        .iter()
        .filter(|e| e.subject_id == unit_name)
        .count();
    assert_eq!(
        fail_count_before, fail_count_after,
        "full backfill must produce zero duplicates"
    );

    // 4. Remote retention policy update over SSH (30d -> 14d -> 90d)
    let pol14 = update_remote_monitor_policy(&transport, &target, &synced_status, 14, None);
    assert!(
        pol14.status.last_error.is_none(),
        "set-policy 14d failed: {:?}",
        pol14.status.last_error
    );
    assert_eq!(pol14.status.retention_days, 14);
    assert_eq!(pol14.status.coverage.as_ref().map(|c| c.retention_days), Some(14));

    let pol90 = update_remote_monitor_policy(&transport, &target, &pol14.status, 90, None);
    assert!(pol90.status.last_error.is_none());
    assert_eq!(pol90.status.retention_days, 90);
    synced_status = pol90.status;

    // 5. Real source DB rotation realignment (`stop` -> wipe remote `probe.db` -> re-install -> sync)
    let stopped = stop_remote_probe(&transport, &target, &synced_status);
    assert_eq!(stopped.status.state, ProbeLifecycleState::Stopped);
    let history = sync_remote_monitor(
        &transport,
        &target,
        &db,
        &stopped.status,
        &SyncMonitorRequest {
            asset_id: target.asset_id.clone(),
            mode: MonitorSyncMode::Incremental,
            window_hours: None,
            chunk_size: None,
        },
        |_| {},
    )
    .unwrap();
    assert_eq!(history.status.state, ProbeLifecycleState::Stopped);
    assert!(history.status.last_sample.is_some());
    let rm_status = Command::new("sudo")
        .args([
            "rm",
            "-f",
            "/var/lib/cloudlink-probe/probe.db",
            "/var/lib/cloudlink-probe/probe.db-wal",
            "/var/lib/cloudlink-probe/probe.db-shm",
        ])
        .status()
        .expect("rm remote probe db");
    assert!(rm_status.success());

    let reinstalled = install_or_upgrade_probe(
        &transport,
        &target,
        &cache,
        &source,
        &version,
        ProbeServicePreference::SystemPreferred,
        30,
        128,
        Some(&stopped.status),
    );
    assert_eq!(reinstalled.status.state, ProbeLifecycleState::Running);
    let rot_sync = sync_remote_monitor(
        &transport,
        &target,
        &db,
        &reinstalled.status,
        &SyncMonitorRequest {
            asset_id: target.asset_id.clone(),
            mode: MonitorSyncMode::Incremental,
            window_hours: None,
            chunk_size: Some(4),
        },
        |_| {},
    )
    .expect("sync after db rotation");
    assert!(
        rot_sync.realigned,
        "rotated remote DB must trigger desktop cache realignment"
    );
    assert_eq!(rot_sync.realign_reason.as_deref(), Some("source-db-rotated"));

    // 6. Clean teardown (uninstall + explicit history purge)
    let purged = uninstall_remote_probe(&transport, &target, &rot_sync.status, true);
    assert_eq!(purged.status.state, ProbeLifecycleState::Disabled);
    assert!(!purged.status.history_preserved);
}
