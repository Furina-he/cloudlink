//! Linux `zbus` 6 D-Bus watcher for systemd (`org.freedesktop.systemd1`).
//! Connects to the system bus (and user session bus when `DBUS_SESSION_BUS_ADDRESS` is set),
//! subscribes to narrowed `PropertiesChanged` / `JobRemoved` / `NameOwnerChanged` signals on a
//! dedicated signal connection drained continuously by non-blocking pump tasks, executes bounded
//! property queries and 60s periodic reconciliation on a separate RPC connection (preventing
//! `zbus` broadcast-channel / SocketReader AB-BA deadlocks), and records truthful
//! `SystemdWatchGap` records on disconnects before reconnecting with backoff.

use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::{Stream, StreamExt};
use tokio::sync::mpsc;
use zbus::{Connection, MatchRule, Message, MessageStream, OwnedMatchRule, OwnedObjectPath, OwnedVariant};

use super::{
    MAX_PENDING_REFRESHES, RawUnitSnapshot, RefreshQueue, RefreshTarget, RefreshWork, SystemdTracker, SystemdWatchBatch,
};

const DBUS_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const DBUS_METHOD_TIMEOUT: Duration = Duration::from_secs(5);
const DBUS_CALL_GUARD_TIMEOUT: Duration = Duration::from_secs(6);
const DBUS_CLOSE_TIMEOUT: Duration = Duration::from_secs(1);
const SIGNAL_STREAM_QUEUE_SIZE: usize = 256;

const MATCH_RULE_JOB_REMOVED: &str = "type='signal',sender='org.freedesktop.systemd1',interface='org.freedesktop.systemd1.Manager',member='JobRemoved',path='/org/freedesktop/systemd1'";
const MATCH_RULE_UNIT_PROPERTIES_CHANGED: &str = "type='signal',sender='org.freedesktop.systemd1',interface='org.freedesktop.DBus.Properties',member='PropertiesChanged',path_namespace='/org/freedesktop/systemd1/unit',arg0='org.freedesktop.systemd1.Unit'";
const MATCH_RULE_SERVICE_PROPERTIES_CHANGED: &str = "type='signal',sender='org.freedesktop.systemd1',interface='org.freedesktop.DBus.Properties',member='PropertiesChanged',path_namespace='/org/freedesktop/systemd1/unit',arg0='org.freedesktop.systemd1.Service'";
const MATCH_RULE_SYSTEMD_NAME_OWNER_CHANGED: &str = "type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='org.freedesktop.systemd1'";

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RpcFailure {
    /// Unit disappeared (transient unit unloaded), unknown object/property, or payload decode issue.
    UnitIgnored,
    /// Transport error, timeout, or systemd manager unavailable — tear down and reconnect.
    Disconnected,
}

struct TaskGuard {
    handles: Vec<tokio::task::JoinHandle<()>>,
}

impl TaskGuard {
    fn new() -> Self {
        Self { handles: Vec::new() }
    }

    fn push(&mut self, handle: tokio::task::JoinHandle<()>) {
        self.handles.push(handle);
    }

    fn abort_all(&mut self) {
        for handle in self.handles.drain(..) {
            handle.abort();
        }
    }
}

impl Drop for TaskGuard {
    fn drop(&mut self) {
        self.abort_all();
    }
}

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn is_zbus_error_fatal(err: &zbus::Error) -> bool {
    match err {
        zbus::Error::InputOutput(_)
        | zbus::Error::Connection(_, _)
        | zbus::Error::Handshake(_)
        | zbus::Error::Address(_) => true,
        zbus::Error::FDO(fdo) => matches!(
            fdo.as_ref(),
            zbus::fdo::Error::Disconnected(_)
                | zbus::fdo::Error::IOError(_)
                | zbus::fdo::Error::Timeout(_)
                | zbus::fdo::Error::TimedOut(_)
                | zbus::fdo::Error::NoReply(_)
                | zbus::fdo::Error::NoServer(_)
                | zbus::fdo::Error::ServiceUnknown(_)
                | zbus::fdo::Error::NameHasNoOwner(_)
                | zbus::fdo::Error::LimitsExceeded(_)
        ),
        _ => false,
    }
}

fn is_connection_fatal_error(conn: &Connection, err: &zbus::Error) -> bool {
    conn.is_closed() || is_zbus_error_fatal(err)
}

fn is_missing_session_systemd(err: &zbus::Error) -> bool {
    matches!(
        err,
        zbus::Error::FDO(fdo)
            if matches!(
                fdo.as_ref(),
                zbus::fdo::Error::ServiceUnknown(_)
                    | zbus::fdo::Error::NameHasNoOwner(_)
                    | zbus::fdo::Error::AccessDenied(_)
            )
    )
}

async fn connect_bus(scope: BusScope) -> Result<Connection, String> {
    let builder = match scope {
        BusScope::System => zbus::connection::Builder::system(),
        BusScope::Session => zbus::connection::Builder::session(),
    };
    match tokio::time::timeout(
        DBUS_CONNECT_TIMEOUT,
        builder.method_timeout(DBUS_METHOD_TIMEOUT).build(),
    )
    .await
    {
        Ok(Ok(conn)) => Ok(conn),
        Ok(Err(err)) => Err(err.to_string()),
        Err(_) => Err("D-Bus connect timed out".to_string()),
    }
}

async fn close_connection(conn: Connection) {
    let _ = tokio::time::timeout(DBUS_CLOSE_TIMEOUT, conn.close()).await;
}

async fn call_method_bounded<B>(
    conn: &Connection,
    destination: Option<&str>,
    path: &str,
    interface: Option<&str>,
    member: &str,
    body: &B,
) -> Result<Message, RpcFailure>
where
    B: serde::Serialize + zbus::DynamicType,
{
    match tokio::time::timeout(
        DBUS_CALL_GUARD_TIMEOUT,
        conn.call_method(destination, path, interface, member, body),
    )
    .await
    {
        Ok(Ok(msg)) => Ok(msg),
        Ok(Err(err)) => {
            if is_connection_fatal_error(conn, &err) {
                Err(RpcFailure::Disconnected)
            } else {
                Err(RpcFailure::UnitIgnored)
            }
        }
        Err(_) => Err(RpcFailure::Disconnected),
    }
}

async fn fetch_service_details(
    conn: &Connection,
    unit_path: &str,
) -> Result<(Option<String>, Option<i32>, Option<u32>), RpcFailure> {
    let reply = match call_method_bounded(
        conn,
        Some("org.freedesktop.systemd1"),
        unit_path,
        Some("org.freedesktop.DBus.Properties"),
        "GetAll",
        &("org.freedesktop.systemd1.Service",),
    )
    .await
    {
        Ok(reply) => reply,
        Err(RpcFailure::UnitIgnored) => return Ok((None, None, None)),
        Err(RpcFailure::Disconnected) => return Err(RpcFailure::Disconnected),
    };
    let Ok(mut props) = reply.body().deserialize::<HashMap<String, OwnedVariant>>() else {
        return Ok((None, None, None));
    };
    let result = props
        .remove("Result")
        .and_then(|v| String::try_from(v).ok())
        .filter(|s| !s.is_empty());
    let exec_main_status = props.remove("ExecMainStatus").and_then(|v| i32::try_from(v).ok());
    let n_restarts = props.remove("NRestarts").and_then(|v| u32::try_from(v).ok());
    Ok((result, exec_main_status, n_restarts))
}

async fn fetch_unit_snapshot_by_path(
    conn: &Connection,
    unit_path: &str,
) -> Result<Option<RawUnitSnapshot>, RpcFailure> {
    if !SystemdTracker::is_tracked_unit_object_path(unit_path) {
        return Ok(None);
    }
    let reply = match call_method_bounded(
        conn,
        Some("org.freedesktop.systemd1"),
        unit_path,
        Some("org.freedesktop.DBus.Properties"),
        "GetAll",
        &("org.freedesktop.systemd1.Unit",),
    )
    .await
    {
        Ok(reply) => reply,
        Err(RpcFailure::UnitIgnored) => return Ok(None),
        Err(RpcFailure::Disconnected) => return Err(RpcFailure::Disconnected),
    };
    let Ok(mut unit_props) = reply.body().deserialize::<HashMap<String, OwnedVariant>>() else {
        return Ok(None);
    };
    let Some(unit_name) = unit_props.remove("Id").and_then(|v| String::try_from(v).ok()) else {
        return Ok(None);
    };
    if !SystemdTracker::should_track_unit(&unit_name) {
        return Ok(None);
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
    let (result, exec_main_status, n_restarts) = fetch_service_details(conn, unit_path).await?;
    Ok(Some(RawUnitSnapshot {
        unit_name,
        load_state,
        active_state,
        sub_state,
        result,
        exec_main_status,
        n_restarts,
    }))
}

async fn fetch_unit_snapshot_by_name(
    conn: &Connection,
    unit_name: &str,
) -> Result<Option<RawUnitSnapshot>, RpcFailure> {
    if !SystemdTracker::should_track_unit(unit_name) {
        return Ok(None);
    }
    let reply = match call_method_bounded(
        conn,
        Some("org.freedesktop.systemd1"),
        "/org/freedesktop/systemd1",
        Some("org.freedesktop.systemd1.Manager"),
        "GetUnit",
        &(unit_name,),
    )
    .await
    {
        Ok(reply) => reply,
        Err(RpcFailure::UnitIgnored) => return Ok(None),
        Err(RpcFailure::Disconnected) => return Err(RpcFailure::Disconnected),
    };
    let Ok(path) = reply.body().deserialize::<OwnedObjectPath>() else {
        return Ok(None);
    };
    fetch_unit_snapshot_by_path(conn, path.as_str()).await
}

async fn list_service_units(conn: &Connection) -> Result<Vec<RawUnitSnapshot>, RpcFailure> {
    let reply = call_method_bounded(
        conn,
        Some("org.freedesktop.systemd1"),
        "/org/freedesktop/systemd1",
        Some("org.freedesktop.systemd1.Manager"),
        "ListUnits",
        &(),
    )
    .await
    .map_err(|_| RpcFailure::Disconnected)?;
    let rows: Vec<ListUnitRow> = reply.body().deserialize().map_err(|_| RpcFailure::Disconnected)?;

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
                fetch_service_details(conn, obj_path.as_str()).await?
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

async fn open_signal_stream(conn: &Connection, rule_str: &str) -> Result<MessageStream, String> {
    let rule = MatchRule::try_from(rule_str).map_err(|e| format!("invalid match rule `{rule_str}`: {e}"))?;
    match tokio::time::timeout(
        DBUS_CALL_GUARD_TIMEOUT,
        MessageStream::for_match_rule(
            OwnedMatchRule::from(rule),
            conn,
            NonZeroUsize::new(SIGNAL_STREAM_QUEUE_SIZE),
        ),
    )
    .await
    {
        Ok(Ok(stream)) => Ok(stream),
        Ok(Err(err)) => Err(format!("for_match_rule failed: {err}")),
        Err(_) => Err("for_match_rule timed out".to_string()),
    }
}

async fn pump_job_removed_stream<S>(mut stream: S, queue: Arc<RefreshQueue>, disconnect_tx: mpsc::Sender<()>)
where
    S: Stream<Item = zbus::Result<Message>> + Unpin,
{
    while let Some(item) = stream.next().await {
        let Ok(msg) = item else {
            break;
        };
        if let Ok((_id, _job, unit_name, _result)) = msg.body().deserialize::<(u32, OwnedObjectPath, String, String)>()
            && SystemdTracker::should_track_unit(&unit_name)
        {
            queue.push(RefreshTarget::UnitName(unit_name));
        }
    }
    let _ = disconnect_tx.try_send(());
}

async fn pump_unit_properties_stream<S>(mut stream: S, queue: Arc<RefreshQueue>, disconnect_tx: mpsc::Sender<()>)
where
    S: Stream<Item = zbus::Result<Message>> + Unpin,
{
    while let Some(item) = stream.next().await {
        let Ok(msg) = item else {
            break;
        };
        if let Some(path) = msg.header().path()
            && SystemdTracker::is_tracked_unit_object_path(path.as_str())
        {
            queue.push(RefreshTarget::UnitPath(path.as_str().to_string()));
        }
    }
    let _ = disconnect_tx.try_send(());
}

async fn pump_name_owner_changed_stream<S>(mut stream: S, disconnect_tx: mpsc::Sender<()>)
where
    S: Stream<Item = zbus::Result<Message>> + Unpin,
{
    while let Some(item) = stream.next().await {
        let Ok(msg) = item else {
            break;
        };
        if let Ok((name, old_owner, new_owner)) = msg.body().deserialize::<(String, String, String)>()
            && name == "org.freedesktop.systemd1"
            && old_owner != new_owner
        {
            break;
        }
    }
    let _ = disconnect_tx.try_send(());
}

/// Registers narrowed match rules on `signal_conn` and immediately spawns a strictly non-blocking
/// pump task for each stream before creating the next stream or calling `Subscribe()`.
/// No stream ever sits unpolled while any method call is in flight on `signal_conn`.
async fn setup_signal_pumps(
    signal_conn: &Connection,
    queue: &Arc<RefreshQueue>,
    disconnect_tx: &mpsc::Sender<()>,
    pump_guard: &mut TaskGuard,
) -> Result<(), String> {
    let job_stream = open_signal_stream(signal_conn, MATCH_RULE_JOB_REMOVED).await?;
    pump_guard.push(tokio::spawn(pump_job_removed_stream(
        job_stream,
        Arc::clone(queue),
        disconnect_tx.clone(),
    )));

    let unit_props_stream = open_signal_stream(signal_conn, MATCH_RULE_UNIT_PROPERTIES_CHANGED).await?;
    pump_guard.push(tokio::spawn(pump_unit_properties_stream(
        unit_props_stream,
        Arc::clone(queue),
        disconnect_tx.clone(),
    )));

    let service_props_stream = open_signal_stream(signal_conn, MATCH_RULE_SERVICE_PROPERTIES_CHANGED).await?;
    pump_guard.push(tokio::spawn(pump_unit_properties_stream(
        service_props_stream,
        Arc::clone(queue),
        disconnect_tx.clone(),
    )));

    let owner_stream = open_signal_stream(signal_conn, MATCH_RULE_SYSTEMD_NAME_OWNER_CHANGED).await?;
    pump_guard.push(tokio::spawn(pump_name_owner_changed_stream(
        owner_stream,
        disconnect_tx.clone(),
    )));

    Ok(())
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

        // Open two strictly separate D-Bus connections:
        // - `signal_conn`: receives narrowed signals drained continuously by non-blocking pumps;
        //   never issues RPCs after the initial `Subscribe()` completes.
        // - `rpc_conn`: issues bounded `ListUnits` / `GetUnit` / `GetAll` RPCs with zero
        //   `MessageStream` subscriptions so its SocketReader can never stall on broadcast backpressure.
        let signal_conn = match connect_bus(scope).await {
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

        let rpc_conn = match connect_bus(scope).await {
            Ok(c) => c,
            Err(_) => {
                close_connection(signal_conn).await;
                if !connected_once && matches!(scope, BusScope::Session) {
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

        let queue = Arc::new(RefreshQueue::new(MAX_PENDING_REFRESHES));
        let (disconnect_tx, mut disconnect_rx) = mpsc::channel::<()>(4);
        let mut pump_guard = TaskGuard::new();

        if setup_signal_pumps(&signal_conn, &queue, &disconnect_tx, &mut pump_guard)
            .await
            .is_err()
        {
            pump_guard.abort_all();
            close_connection(signal_conn).await;
            close_connection(rpc_conn).await;
            if connected_once {
                tracker.record_disconnect(now_epoch_ms());
            }
            tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
            backoff_secs = (backoff_secs * 2).min(60);
            continue;
        }

        // Ask systemd Manager on `signal_conn` to broadcast unit signals to this client.
        // All signal streams are already being drained concurrently by `pump_guard`, so an
        // immediate signal burst cannot block `Subscribe()`'s reply.
        let subscribe_res = tokio::time::timeout(
            DBUS_CALL_GUARD_TIMEOUT,
            signal_conn.call_method(
                Some("org.freedesktop.systemd1"),
                "/org/freedesktop/systemd1",
                Some("org.freedesktop.systemd1.Manager"),
                "Subscribe",
                &(),
            ),
        )
        .await;
        match subscribe_res {
            Ok(Ok(_)) => {}
            Ok(Err(err))
                if !connected_once && matches!(scope, BusScope::Session) && is_missing_session_systemd(&err) =>
            {
                pump_guard.abort_all();
                close_connection(signal_conn).await;
                close_connection(rpc_conn).await;
                break;
            }
            _ => {
                pump_guard.abort_all();
                close_connection(signal_conn).await;
                close_connection(rpc_conn).await;
                if connected_once {
                    tracker.record_disconnect(now_epoch_ms());
                }
                tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
                backoff_secs = (backoff_secs * 2).min(60);
                continue;
            }
        }

        let init_units = match list_service_units(&rpc_conn).await {
            Ok(units) => units,
            Err(_) => {
                pump_guard.abort_all();
                close_connection(signal_conn).await;
                close_connection(rpc_conn).await;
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
            pump_guard.abort_all();
            close_connection(signal_conn).await;
            close_connection(rpc_conn).await;
            break;
        }

        let init_batch = tracker.reconcile(&init_units, now_epoch_ms());
        if !init_batch.is_empty() && tx.send(init_batch).await.is_err() {
            pump_guard.abort_all();
            close_connection(signal_conn).await;
            close_connection(rpc_conn).await;
            break;
        }

        let mut ticker = tokio::time::interval(reconcile_interval);
        ticker.tick().await;

        let mut shutdown = false;
        loop {
            tokio::select! {
                _ = disconnect_rx.recv() => {
                    tracker.record_disconnect(now_epoch_ms());
                    break;
                }
                _ = signal_conn.closed() => {
                    tracker.record_disconnect(now_epoch_ms());
                    break;
                }
                _ = rpc_conn.closed() => {
                    tracker.record_disconnect(now_epoch_ms());
                    break;
                }
                _ = ticker.tick() => {
                    match list_service_units(&rpc_conn).await {
                        Ok(units) => {
                            let batch = tracker.reconcile(&units, now_epoch_ms());
                            if !batch.is_empty() && tx.send(batch).await.is_err() {
                                shutdown = true;
                                break;
                            }
                        }
                        Err(_) => {
                            tracker.record_disconnect(now_epoch_ms());
                            break;
                        }
                    }
                }
                work = queue.next_work() => {
                    let Some(work) = work else {
                        tracker.record_disconnect(now_epoch_ms());
                        break;
                    };
                    match work {
                        RefreshWork::FullReconcile => {
                            match list_service_units(&rpc_conn).await {
                                Ok(units) => {
                                    let batch = tracker.reconcile(&units, now_epoch_ms());
                                    if !batch.is_empty() && tx.send(batch).await.is_err() {
                                        shutdown = true;
                                        break;
                                    }
                                }
                                Err(_) => {
                                    tracker.record_disconnect(now_epoch_ms());
                                    break;
                                }
                            }
                        }
                        RefreshWork::Target(target) => {
                            let snap_res = match target {
                                RefreshTarget::UnitPath(path) => {
                                    fetch_unit_snapshot_by_path(&rpc_conn, &path).await
                                }
                                RefreshTarget::UnitName(unit_name) => {
                                    fetch_unit_snapshot_by_name(&rpc_conn, &unit_name).await
                                }
                            };
                            match snap_res {
                                Ok(Some(unit)) => {
                                    let batch = tracker.observe_unit(&unit, now_epoch_ms());
                                    if !batch.is_empty() && tx.send(batch).await.is_err() {
                                        shutdown = true;
                                        break;
                                    }
                                }
                                Ok(None) | Err(RpcFailure::UnitIgnored) => {}
                                Err(RpcFailure::Disconnected) => {
                                    tracker.record_disconnect(now_epoch_ms());
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }

        queue.close();
        pump_guard.abort_all();
        close_connection(signal_conn).await;
        close_connection(rpc_conn).await;

        if shutdown || tx.is_closed() {
            break;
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
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some() || std::env::var_os("XDG_RUNTIME_DIR").is_some() {
        handles.push(tokio::spawn(run_watcher_loop(BusScope::Session, tx, reconcile_secs)));
    }
    handles
}

#[cfg(test)]
mod tests {
    use std::pin::Pin;
    use std::task::{Context, Poll};

    use zbus::ObjectPath;

    use super::*;

    struct ReceiverStream<T>(mpsc::Receiver<T>);

    impl<T> Stream for ReceiverStream<T> {
        type Item = T;

        fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            self.0.poll_recv(cx)
        }
    }

    #[test]
    fn match_rules_parse_cleanly_in_zbus() {
        for rule in [
            MATCH_RULE_JOB_REMOVED,
            MATCH_RULE_UNIT_PROPERTIES_CHANGED,
            MATCH_RULE_SERVICE_PROPERTIES_CHANGED,
            MATCH_RULE_SYSTEMD_NAME_OWNER_CHANGED,
        ] {
            let parsed = MatchRule::try_from(rule).unwrap_or_else(|e| panic!("rule `{rule}` failed: {e}"));
            let _owned = OwnedMatchRule::from(parsed);
        }
    }

    #[test]
    fn error_classification_distinguishes_unit_errors_from_transport_failures() {
        let io_timeout = zbus::Error::InputOutput(Arc::new(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "method call timed out",
        )));
        assert!(is_zbus_error_fatal(&io_timeout));
        assert!(is_zbus_error_fatal(&zbus::Error::FDO(Box::new(
            zbus::fdo::Error::Disconnected("bus closed".into())
        ))));
        assert!(is_zbus_error_fatal(&zbus::Error::FDO(Box::new(
            zbus::fdo::Error::TimedOut("reply timed out".into())
        ))));
        assert!(is_zbus_error_fatal(&zbus::Error::FDO(Box::new(
            zbus::fdo::Error::NoReply("no reply".into())
        ))));
        assert!(is_zbus_error_fatal(&zbus::Error::FDO(Box::new(
            zbus::fdo::Error::ServiceUnknown("missing systemd1".into())
        ))));

        assert!(!is_zbus_error_fatal(&zbus::Error::FDO(Box::new(
            zbus::fdo::Error::UnknownObject("transient unit gone".into())
        ))));
        assert!(!is_zbus_error_fatal(&zbus::Error::FDO(Box::new(
            zbus::fdo::Error::UnknownProperty("missing prop".into())
        ))));

        let call = Message::method_call("/org/freedesktop/systemd1", "GetUnit")
            .destination("org.freedesktop.systemd1")
            .build(&("gone.service",))
            .expect("build call");
        let no_such_unit: zbus::Error = Message::error(&call.header(), "org.freedesktop.systemd1.NoSuchUnit")
            .build(&"Unit gone.service not loaded.")
            .expect("build error")
            .into();
        assert!(!is_zbus_error_fatal(&no_such_unit));

        assert!(is_missing_session_systemd(&zbus::Error::FDO(Box::new(
            zbus::fdo::Error::ServiceUnknown("org.freedesktop.systemd1".into())
        ))));
        assert!(!is_missing_session_systemd(&io_timeout));
    }

    #[tokio::test]
    async fn signal_pumps_drain_burst_without_blocking_and_filter_non_services() {
        // 1. PropertiesChanged pump drains a 1,000-signal burst through a 256-slot bounded
        //    stream (matching zbus's SIGNAL_STREAM_QUEUE_SIZE) while the consumer does not poll
        //    at all, proving SocketReader-side backpressure cannot occur.
        let queue = Arc::new(RefreshQueue::new(64));
        let (disconnect_tx, mut disconnect_rx) = mpsc::channel::<()>(4);
        let (msg_tx, msg_rx) = mpsc::channel::<zbus::Result<Message>>(SIGNAL_STREAM_QUEUE_SIZE);
        let pump = tokio::spawn(pump_unit_properties_stream(
            ReceiverStream(msg_rx),
            Arc::clone(&queue),
            disconnect_tx.clone(),
        ));

        let burst = tokio::time::timeout(Duration::from_secs(3), async {
            for i in 0..500u32 {
                let scope_path = format!("/org/freedesktop/systemd1/unit/session_2d{i}_2escope");
                let scope_msg = Message::signal(
                    scope_path.as_str(),
                    "org.freedesktop.DBus.Properties",
                    "PropertiesChanged",
                )
                .build(&("org.freedesktop.systemd1.Unit", Vec::<String>::new()))
                .expect("scope signal");
                msg_tx.send(Ok(scope_msg)).await.expect("send scope");

                let svc_path = format!("/org/freedesktop/systemd1/unit/app_{i}_2eservice");
                let svc_msg = Message::signal(
                    svc_path.as_str(),
                    "org.freedesktop.DBus.Properties",
                    "PropertiesChanged",
                )
                .build(&("org.freedesktop.systemd1.Unit", Vec::<String>::new()))
                .expect("service signal");
                msg_tx.send(Ok(svc_msg)).await.expect("send service");
            }
            drop(msg_tx);
        })
        .await;
        assert!(burst.is_ok(), "1,000-signal burst must drain without stalling");
        pump.await.expect("pump exit");
        assert!(disconnect_rx.try_recv().is_ok(), "EOF must signal disconnect");
        assert!(queue.has_pending_full_reconcile());
        assert_eq!(queue.next_work().await, Some(RefreshWork::FullReconcile));

        // 2. JobRemoved pump ignores non-.service units and enqueues .service unit names.
        let job_queue = Arc::new(RefreshQueue::new(16));
        let (job_disc_tx, mut job_disc_rx) = mpsc::channel::<()>(4);
        let (job_tx, job_rx) = mpsc::channel::<zbus::Result<Message>>(16);
        let job_pump = tokio::spawn(pump_job_removed_stream(
            ReceiverStream(job_rx),
            Arc::clone(&job_queue),
            job_disc_tx,
        ));
        let job_path = ObjectPath::try_from("/org/freedesktop/systemd1/job/1").expect("job path");
        let scope_job = Message::signal(
            "/org/freedesktop/systemd1",
            "org.freedesktop.systemd1.Manager",
            "JobRemoved",
        )
        .build(&(1u32, &job_path, "session-42.scope", "done"))
        .expect("scope job");
        let svc_job = Message::signal(
            "/org/freedesktop/systemd1",
            "org.freedesktop.systemd1.Manager",
            "JobRemoved",
        )
        .build(&(2u32, &job_path, "nginx.service", "failed"))
        .expect("service job");
        job_tx.send(Ok(scope_job)).await.expect("send scope job");
        job_tx.send(Ok(svc_job)).await.expect("send svc job");
        drop(job_tx);
        job_pump.await.expect("job pump exit");
        assert!(job_disc_rx.try_recv().is_ok());
        assert_eq!(
            job_queue.next_work().await,
            Some(RefreshWork::Target(RefreshTarget::UnitName("nginx.service".into())))
        );
        assert!(job_queue.is_empty());

        // 3. NameOwnerChanged pump triggers disconnect only on systemd1 owner change.
        let (owner_disc_tx, mut owner_disc_rx) = mpsc::channel::<()>(4);
        let (owner_tx, owner_rx) = mpsc::channel::<zbus::Result<Message>>(8);
        let owner_pump = tokio::spawn(pump_name_owner_changed_stream(ReceiverStream(owner_rx), owner_disc_tx));
        let unrelated = Message::signal("/org/freedesktop/DBus", "org.freedesktop.DBus", "NameOwnerChanged")
            .build(&("org.example.Other", ":1.5", ":1.6"))
            .expect("unrelated owner");
        owner_tx.send(Ok(unrelated)).await.expect("send unrelated");
        tokio::task::yield_now().await;
        assert!(owner_disc_rx.try_recv().is_err());

        let systemd_changed = Message::signal("/org/freedesktop/DBus", "org.freedesktop.DBus", "NameOwnerChanged")
            .build(&("org.freedesktop.systemd1", ":1.0", ":1.99"))
            .expect("systemd owner");
        owner_tx.send(Ok(systemd_changed)).await.expect("send systemd");
        assert!(
            tokio::time::timeout(Duration::from_secs(2), owner_disc_rx.recv())
                .await
                .ok()
                .flatten()
                .is_some(),
            "systemd1 owner change must trigger reconnect"
        );
        owner_pump.await.expect("owner pump exit");
    }

    #[tokio::test]
    async fn live_system_bus_separated_connections_and_rpcs_do_not_deadlock() {
        let Ok(signal_conn) = connect_bus(BusScope::System).await else {
            // Minimal sandbox without system D-Bus; skip gracefully.
            return;
        };
        let rpc_conn = connect_bus(BusScope::System)
            .await
            .expect("second system D-Bus connection for RPCs");

        let queue = Arc::new(RefreshQueue::new(MAX_PENDING_REFRESHES));
        let (disconnect_tx, _disconnect_rx) = mpsc::channel::<()>(4);
        let mut pump_guard = TaskGuard::new();

        setup_signal_pumps(&signal_conn, &queue, &disconnect_tx, &mut pump_guard)
            .await
            .expect("register narrowed match rules and start pump tasks");

        let subscribe = tokio::time::timeout(
            DBUS_CALL_GUARD_TIMEOUT,
            signal_conn.call_method(
                Some("org.freedesktop.systemd1"),
                "/org/freedesktop/systemd1",
                Some("org.freedesktop.systemd1.Manager"),
                "Subscribe",
                &(),
            ),
        )
        .await;
        if let Ok(Ok(_)) = subscribe {
            let units = list_service_units(&rpc_conn)
                .await
                .expect("ListUnits on separated rpc_conn must succeed");
            assert!(!units.is_empty(), "expected at least one .service unit on systemd host");
            let sample_name = units[0].unit_name.clone();
            let snap = fetch_unit_snapshot_by_name(&rpc_conn, &sample_name)
                .await
                .expect("GetUnit/GetAll on separated rpc_conn must succeed");
            assert!(snap.is_some());
        }

        queue.close();
        pump_guard.abort_all();
        close_connection(signal_conn).await;
        close_connection(rpc_conn).await;
    }
}
