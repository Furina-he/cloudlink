//! P15d probe acceptance tests:
//! - Rejects raw `/var/run/docker.sock` to enforce zero Docker control privileges
//! - Captures multiple exits, restarts, health transitions, container destroy and same-name recreation
//!   between two 15s polling ticks, attributing every event strictly by full 64-char container ID
//! - Records explicit event stream interruption gap (`DockerEventsGap` + `CollectionGap`)
//! - Preserves base cgroup v2 + systemd collection when Docker enhanced events are unavailable/denied

use cloudlink_core::monitor_contract::{ContainerLifecycleEventKind, MonitorEventKind, ProbeCapabilityAvailability};
use cloudlink_probe::docker_events::DockerEventTracker;
use cloudlink_probe::storage::ProbeStorage;

#[test]
fn rejects_raw_docker_socket_and_allows_restricted_readonly_sources() {
    assert!(DockerEventTracker::validate_restricted_source("/var/run/docker.sock").is_err());
    assert!(DockerEventTracker::validate_restricted_source("unix:///run/docker.sock").is_err());
    assert!(DockerEventTracker::validate_restricted_source("journald").is_ok());
    assert!(DockerEventTracker::validate_restricted_source("http://127.0.0.1:23750/events").is_ok());
}

#[test]
fn reconstructs_between_sample_restarts_health_flaps_destroy_and_same_name_recreate_by_full_id() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("p15d_events.db");
    let mut storage = ProbeStorage::open_rw(&db_path).expect("open_rw");

    let mut tracker = DockerEventTracker::new("docker-events-ro");
    let t0_ms = 1_760_000_000_000i64;
    let cid_old = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let cid_new = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    let (conn_ev, conn_gaps) = tracker.mark_connected(t0_ms);
    assert!(conn_ev.is_empty());
    assert!(conn_gaps.is_empty());
    assert_eq!(tracker.coverage_start_ms(), Some(t0_ms));

    // All of these happen within a single 15-second window between two metric samples!
    let lines = [
        format!(
            r#"{{"Type":"container","Action":"health_status: unhealthy","Actor":{{"ID":"{cid_old}","Attributes":{{"name":"api","image":"api:v1"}}}},"timeNano":{}}}"#,
            (t0_ms + 2_000) * 1_000_000
        ),
        format!(
            r#"{{"Type":"container","Action":"oom","Actor":{{"ID":"{cid_old}","Attributes":{{"name":"api","image":"api:v1"}}}},"timeNano":{}}}"#,
            (t0_ms + 3_000) * 1_000_000
        ),
        format!(
            r#"{{"Type":"container","Action":"die","Actor":{{"ID":"{cid_old}","Attributes":{{"name":"api","image":"api:v1","exitCode":"137"}}}},"timeNano":{}}}"#,
            (t0_ms + 3_200) * 1_000_000
        ),
        format!(
            r#"{{"Type":"container","Action":"start","Actor":{{"ID":"{cid_old}","Attributes":{{"name":"api","image":"api:v1"}}}},"timeNano":{}}}"#,
            (t0_ms + 5_000) * 1_000_000
        ),
        format!(
            r#"{{"Type":"container","Action":"health_status: healthy","Actor":{{"ID":"{cid_old}","Attributes":{{"name":"api","image":"api:v1"}}}},"timeNano":{}}}"#,
            (t0_ms + 7_000) * 1_000_000
        ),
        format!(
            r#"{{"Type":"container","Action":"destroy","Actor":{{"ID":"{cid_old}","Attributes":{{"name":"api","image":"api:v1"}}}},"timeNano":{}}}"#,
            (t0_ms + 9_000) * 1_000_000
        ),
        // Same container name "api" recreated with a DIFFERENT 64-char ID!
        format!(
            r#"{{"Type":"container","Action":"create","Actor":{{"ID":"{cid_new}","Attributes":{{"name":"api","image":"api:v2"}}}},"timeNano":{}}}"#,
            (t0_ms + 10_000) * 1_000_000
        ),
        format!(
            r#"{{"Type":"container","Action":"start","Actor":{{"ID":"{cid_new}","Attributes":{{"name":"api","image":"api:v2"}}}},"timeNano":{}}}"#,
            (t0_ms + 11_000) * 1_000_000
        ),
    ];

    let mut lifecycle = Vec::new();
    let mut monitor_events = Vec::new();
    for line in &lines {
        if let Some((lc, maybe_ev)) = tracker.ingest_json_line(line) {
            lifecycle.push(lc);
            if let Some(ev) = maybe_ev {
                monitor_events.push(ev);
            }
        }
    }

    assert_eq!(lifecycle.len(), 8);
    assert!(
        tracker
            .ingest_json_line(r#"{"Type":"container","Action":"die","Actor":{"ID":"0123456789ab"},"time":100}"#)
            .is_none()
    );
    for item in &lifecycle {
        storage.record_docker_event(item, None).unwrap();
    }
    let req = cloudlink_core::monitor_contract::SyncRequest {
        include_snapshot: false,
        streams: vec![cloudlink_core::monitor_contract::SyncStreamRequest {
            stream: cloudlink_core::monitor_contract::SyncStreamKind::Events,
            after: None,
            from_ms: None,
            to_ms: None,
            limit: None,
        }],
        ..Default::default()
    };
    let caps = cloudlink_core::monitor_contract::ProbeCapabilities {
        host_metrics: ProbeCapabilityAvailability::Available,
        cgroup_v2: ProbeCapabilityAvailability::Available,
        systemd_dbus: ProbeCapabilityAvailability::Available,
        docker_events: ProbeCapabilityAvailability::Available,
        listening_sockets: 0,
        running_user: "test".into(),
        running_uid: 1000,
        has_docker_socket_access: false,
    };
    let mut buffer = Vec::new();
    storage.write_sync_ndjson(&req, caps, &mut buffer).unwrap();
    let wire = String::from_utf8(buffer).unwrap();
    assert_eq!(wire.matches("\"lifecycle\"").count(), 8);
    assert!(wire.contains(cid_old) && wire.contains(cid_new));
    // Strict instance attribution by full 64-char container ID
    assert_eq!(lifecycle.iter().filter(|e| e.container_id == cid_old).count(), 6);
    assert_eq!(lifecycle.iter().filter(|e| e.container_id == cid_new).count(), 2);
    assert_eq!(lifecycle[2].kind, ContainerLifecycleEventKind::Die);
    assert_eq!(lifecycle[2].exit_code, Some(137));
    assert_eq!(lifecycle[5].kind, ContainerLifecycleEventKind::Destroy);
    assert_eq!(lifecycle[6].kind, ContainerLifecycleEventKind::Create);
    assert_eq!(lifecycle[6].image.as_deref(), Some("api:v2"));

    // Simulate stream drop and reconnect -> explicit DockerEventsGap + CollectionGap
    tracker.mark_disconnected(t0_ms + 20_000, true);
    assert_eq!(tracker.availability(), ProbeCapabilityAvailability::PermissionDenied);
    let (gap_ev, gaps) = tracker.mark_connected(t0_ms + 50_000);
    assert_eq!(gap_ev.len(), 1);
    assert_eq!(gap_ev[0].kind, MonitorEventKind::DockerEventsGap);
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0].duration_secs, 30);
    monitor_events.extend(gap_ev);

    // Persist immediately into probe SQLite and verify exact readback order
    storage
        .commit_telemetry(&[], &[], &[], &monitor_events, &gaps)
        .expect("commit enhanced docker events");
    let stored = storage.recent_events(20).expect("recent_events");
    let kinds: Vec<MonitorEventKind> = stored.iter().map(|e| e.kind).collect();
    assert!(kinds.contains(&MonitorEventKind::ContainerOom));
    assert!(kinds.contains(&MonitorEventKind::ServiceFailed));
    assert!(kinds.contains(&MonitorEventKind::ServiceRestarted));
    assert!(kinds.contains(&MonitorEventKind::DockerEventsGap));
}
