//! Linux `zbus` 6 D-Bus watcher for systemd (`org.freedesktop.systemd1`).
//! Connects to the system bus (and user session bus when `DBUS_SESSION_BUS_ADDRESS` is set),
//! subscribes to `PropertiesChanged` / `JobRemoved` signals, performs 60s periodic reconciliation,
//! and records truthful `SystemdWatchGap` records on disconnects before reconnecting with backoff.

use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::StreamExt;
use tokio::sync::mpsc;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};
use zbus::{Connection, MatchRule, MessageStream, OwnedMatchRule};

use super::{RawUnitSnapshot, SystemdTracker, SystemdWatchBatch};

type ListUnitRow = (
    String,
    String,
    String,
    String,
    String,
    String,
    OwnedObjectPath,
    u32,
    String,
    OwnedObjectPath,
);

#[derive(Clone, Copy)]
enum BusScope {
    System,
    Session,
}

impl BusScope {
    fn source_name(self) -> &'static str {
        match self {
            BusScope::System => "systemd-dbus",
            BusScope::Session => "systemd-user-dbus",
        }
    }
}

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

async fn connect_bus(scope: BusScope) -> zbus::Result<Connection> {
    match scope {
        BusScope::System => Connection::system().await,
        BusScope::Session => Connection::session().await,
    }
}

async fn fetch_service_details(
    conn: &Connection,
    unit_path: &str,
) -> (Option<String>, Option<i32>, Option<u32>) {
    let Ok(reply) = conn
        .call_method(
            Some("org.freedesktop.systemd1"),
            unit_path,
            Some("org.freedesktop.DBus.Properties"),
            "GetAll",
            &("org.freedesktop.systemd1.Service",),
        )
        .await
    else {
        return (None, None, None);
    };
    let Ok(mut props) = reply.body().deserialize::<HashMap<String, OwnedValue>>() else {
        return (None, None, None);
    };
    let result = props
        .remove("Result")
        .and_then(|v| String::try_from(v).ok())
        .filter(|s| !s.is_empty());
    let exec_main_status = props
        .remove("ExecMainStatus")
        .and_then(|v| i32::try_from(v).ok());
    let n_restarts = props
        .remove("NRestarts")
        .and_then(|v| u32::try_from(v).ok());
    (result, exec_main_status, n_restarts)
}

async fn fetch_unit_snapshot_by_path(conn: &Connection, unit_path: &str) -> Option<RawUnitSnapshot> {
    let reply = conn
        .call_method(
            Some("org.freedesktop.systemd1"),
            unit_path,
            Some("org.freedesktop.DBus.Properties"),
            "GetAll",
            &("org.freedesktop.systemd1.Unit",),
        )
        .await
        .ok()?;
    let mut unit_props = reply.body().deserialize::<HashMap<String, OwnedValue>>().ok()?;
    let unit_name = unit_props.remove("Id").and_then(|v| String::try_from(v).ok())?;
    if !SystemdTracker::should_track_unit(&unit_name) {
        return None;
    }
    let load_state = unit_props
        .remove("LoadState")
        .and_then(|v| String::try_from(v).ok())
        .unwrap_or_else(|| "loaded".to_string());
    let active_state = unit_props
        .remove("ActiveState")
        .and_then(|v| String::try_from(v).ok())
        .unwrap_or_default();
    let sub_state = unit_props
        .remove("SubState")
        .and_then(|v| String::try_from(v).ok())
        .unwrap_or_default();
    let (result, exec_main_status, n_restarts) = fetch_service_details(conn, unit_path).await;
    Some(RawUnitSnapshot {
        unit_name,
        load_state,
        active_state,
        sub_state,
        result,
        exec_main_status,
        n_restarts,
    })
}

async fn fetch_unit_snapshot_by_name(conn: &Connection, unit_name: &str) -> Option<RawUnitSnapshot> {
    if !SystemdTracker::should_track_unit(unit_name) {
        return None;
    }
    let reply = conn
        .call_method(
            Some("org.freedesktop.systemd1"),
            "/org/freedesktop/systemd1",
            Some("org.freedesktop.systemd1.Manager"),
            "GetUnit",
            &(unit_name,),
        )
        .await
        .ok()?;
    let path: OwnedObjectPath = reply.body().deserialize().ok()?;
    fetch_unit_snapshot_by_path(conn, path.as_str()).await
}

async fn list_service_units(conn: &Connection) -> Result<Vec<RawUnitSnapshot>, String> {
    let reply = conn
        .call_method(
            Some("org.freedesktop.systemd1"),
            "/org/freedesktop/systemd1",
            Some("org.freedesktop.systemd1.Manager"),
            "ListUnits",
            &(),
        )
        .await
        .map_err(|e| format!("ListUnits failed: {e}"))?;
    let rows: Vec<ListUnitRow> = reply
        .body()
        .deserialize()
        .map_err(|e| format!("decode ListUnits failed: {e}"))?;

    let mut out = Vec::new();
    for (unit_name, _desc, load_state, active_state, sub_state, _following, obj_path, _job_id, _job_type, _job_path) in
        rows
    {
        if !SystemdTracker::should_track_unit(&unit_name) {
            continue;
        }
        // Only issue extra GetAll calls for failed/restarting units during bulk reconcile to keep D-Bus quiet.
        let (result, exec_main_status, n_restarts) =
            if active_state == "failed" || sub_state == "auto-restart" || active_state == "activating" {
                fetch_service_details(conn, obj_path.as_str()).await
            } else {
                (None, None, None)
            };
        out.push(RawUnitSnapshot {
            unit_name,
            load_state,
            active_state,
            sub_state,
            result,
            exec_main_status,
            n_restarts,
        });
    }
    Ok(out)
}

async fn run_watcher_loop(scope: BusScope, tx: mpsc::Sender<SystemdWatchBatch>, reconcile_secs: u64) {
    let mut tracker = SystemdTracker::new(scope.source_name());
    let mut backoff_secs = 2u64;
    let mut connected_once = false;
    let reconcile_interval = Duration::from_secs(reconcile_secs.max(15));

    loop {
        if tx.is_closed() {
            break;
        }
        let conn = match connect_bus(scope).await {
            Ok(c) => c,
            Err(_) => {
                if !connected_once && matches!(scope, BusScope::Session) {
                    // No user systemd bus in this environment; exit optional session watcher quietly.
                    break;
                }
                if connected_once {
                    tracker.record_disconnect(now_epoch_ms());
                }
                tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
                backoff_secs = (backoff_secs * 2).min(60);
                continue;
            }
        };

        // Ask systemd Manager to broadcast unit signals to this client.
        let _ = conn
            .call_method(
                Some("org.freedesktop.systemd1"),
                "/org/freedesktop/systemd1",
                Some("org.freedesktop.systemd1.Manager"),
                "Subscribe",
                &(),
            )
            .await;

        let rule = match MatchRule::try_from("type='signal',sender='org.freedesktop.systemd1'") {
            Ok(r) => OwnedMatchRule::from(r),
            Err(_) => break,
        };
        let mut stream = match MessageStream::for_match_rule(rule, &conn, NonZeroUsize::new(256)).await {
            Ok(s) => s,
            Err(_) => {
                if connected_once {
                    tracker.record_disconnect(now_epoch_ms());
                }
                tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
                backoff_secs = (backoff_secs * 2).min(60);
                continue;
            }
        };

        connected_once = true;
        backoff_secs = 2;
        let reconnect_batch = tracker.record_reconnect(now_epoch_ms());
        if !reconnect_batch.is_empty() && tx.send(reconnect_batch).await.is_err() {
            break;
        }

        if let Ok(units) = list_service_units(&conn).await {
            let init_batch = tracker.reconcile(&units, now_epoch_ms());
            if !init_batch.is_empty() && tx.send(init_batch).await.is_err() {
                break;
            }
        }

        let mut ticker = tokio::time::interval(reconcile_interval);
        ticker.tick().await;

        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    match list_service_units(&conn).await {
                        Ok(units) => {
                            let batch = tracker.reconcile(&units, now_epoch_ms());
                            if !batch.is_empty() && tx.send(batch).await.is_err() {
                                return;
                            }
                        }
                        Err(_) => {
                            tracker.record_disconnect(now_epoch_ms());
                            break;
                        }
                    }
                }
                maybe_msg = stream.next() => {
                    let Some(Ok(msg)) = maybe_msg else {
                        tracker.record_disconnect(now_epoch_ms());
                        break;
                    };
                    let header = msg.header();
                    let member = header.member().map(|m| m.as_str().to_string()).unwrap_or_default();
                    let path = header.path().map(|p| p.as_str().to_string()).unwrap_or_default();

                    let snapshot = if member == "PropertiesChanged"
                        && path.starts_with("/org/freedesktop/systemd1/unit/")
                    {
                        if let Ok((iface, _changed, _invalidated)) =
                            msg.body().deserialize::<(String, HashMap<String, OwnedValue>, Vec<String>)>()
                            && (iface == "org.freedesktop.systemd1.Unit"
                                || iface == "org.freedesktop.systemd1.Service")
                        {
                            fetch_unit_snapshot_by_path(&conn, &path).await
                        } else {
                            None
                        }
                    } else if member == "JobRemoved" {
                        if let Ok((_id, _job, unit_name, _result)) =
                            msg.body().deserialize::<(u32, OwnedObjectPath, String, String)>()
                        {
                            fetch_unit_snapshot_by_name(&conn, &unit_name).await
                        } else {
                            None
                        }
                    } else {
                        None
                    };

                    if let Some(unit) = snapshot {
                        let batch = tracker.observe_unit(&unit, now_epoch_ms());
                        if !batch.is_empty() && tx.send(batch).await.is_err() {
                            return;
                        }
                    }
                }
            }
        }

        tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
        backoff_secs = (backoff_secs * 2).min(60);
    }
}

pub fn spawn_systemd_watchers(
    tx: mpsc::Sender<SystemdWatchBatch>,
    reconcile_secs: u64,
) -> Vec<tokio::task::JoinHandle<()>> {
    let mut handles = Vec::new();
    handles.push(tokio::spawn(run_watcher_loop(
        BusScope::System,
        tx.clone(),
        reconcile_secs,
    )));
    // When running in user-service scope (XDG_RUNTIME_DIR / DBUS_SESSION_BUS_ADDRESS present),
    // also observe the user systemd manager so user-scoped services are tracked cleanly.
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some()
        || std::env::var_os("XDG_RUNTIME_DIR").is_some()
    {
        handles.push(tokio::spawn(run_watcher_loop(
            BusScope::Session,
            tx,
            reconcile_secs,
        )));
    }
    handles
}
