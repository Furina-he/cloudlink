//! systemd D-Bus service state tracking, event diffing, and periodic reconciliation (PRD §8.9 #1).
//! Subscribes to systemd D-Bus signals on Linux and reconciles periodically; on disconnect,
//! records a truthful `SystemdWatchGap` + `CollectionGap` and reconciles immediately on reconnect.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Mutex;

use cloudlink_core::monitor_contract::{
    CollectionGap, MonitorEvent, MonitorEventKind, MonitorEventSeverity, ServiceStateRecord,
};
use tokio::sync::{Notify, mpsc};

#[cfg(target_os = "linux")]
#[path = "systemd_linux.rs"]
mod platform;

#[cfg(not(target_os = "linux"))]
mod platform {
    use super::SystemdWatchBatch;
    use tokio::sync::mpsc;

    pub fn spawn_systemd_watchers(
        _tx: mpsc::Sender<SystemdWatchBatch>,
        _reconcile_secs: u64,
    ) -> Vec<tokio::task::JoinHandle<()>> {
        Vec::new()
    }
}

pub use platform::spawn_systemd_watchers;

const CHECKPOINT_INTERVAL_MS: i64 = 15 * 60 * 1000;
const MAX_TRACKED_UNITS: usize = 512;
pub const MAX_PENDING_REFRESHES: usize = 512;
pub const SYSTEMD_UNIT_PATH_PREFIX: &str = "/org/freedesktop/systemd1/unit/";
const SERVICE_ESCAPED_SUFFIX: &str = "_2eservice";

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RefreshTarget {
    UnitPath(String),
    UnitName(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefreshWork {
    Target(RefreshTarget),
    FullReconcile,
}

struct RefreshQueueInner {
    order: VecDeque<RefreshTarget>,
    queued: HashSet<RefreshTarget>,
    full_reconcile: bool,
    closed: bool,
}

/// Bounded, deduplicating work queue decoupled from D-Bus signal streams.
/// Producers (`push`) never await or block; bursts exceeding capacity coalesce into a
/// single `RefreshWork::FullReconcile` so D-Bus socket readers never stall.
pub struct RefreshQueue {
    max_pending: usize,
    inner: Mutex<RefreshQueueInner>,
    notify: Notify,
}

impl RefreshQueue {
    pub fn new(max_pending: usize) -> Self {
        Self {
            max_pending: max_pending.max(1),
            inner: Mutex::new(RefreshQueueInner {
                order: VecDeque::new(),
                queued: HashSet::new(),
                full_reconcile: false,
                closed: false,
            }),
            notify: Notify::new(),
        }
    }

    pub fn push(&self, target: RefreshTarget) {
        let should_notify = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.closed || inner.full_reconcile || inner.queued.contains(&target) {
                false
            } else if inner.order.len() >= self.max_pending {
                inner.order.clear();
                inner.queued.clear();
                inner.full_reconcile = true;
                true
            } else {
                inner.queued.insert(target.clone());
                inner.order.push_back(target);
                true
            }
        };
        if should_notify {
            self.notify.notify_one();
        }
    }

    pub fn close(&self) {
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.closed = true;
        }
        self.notify.notify_one();
    }

    pub fn len(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).order.len()
    }

    pub fn is_empty(&self) -> bool {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.order.is_empty() && !inner.full_reconcile
    }

    pub fn has_pending_full_reconcile(&self) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).full_reconcile
    }

    fn try_pop_or_closed(&self) -> Option<Option<RefreshWork>> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.full_reconcile {
            inner.full_reconcile = false;
            return Some(Some(RefreshWork::FullReconcile));
        }
        if let Some(target) = inner.order.pop_front() {
            inner.queued.remove(&target);
            return Some(Some(RefreshWork::Target(target)));
        }
        if inner.closed {
            return Some(None);
        }
        None
    }

    /// Cancel-safe wait for the next deduplicated refresh item or `None` once closed and drained.
    pub async fn next_work(&self) -> Option<RefreshWork> {
        loop {
            if let Some(result) = self.try_pop_or_closed() {
                return result;
            }
            self.notify.notified().await;
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawUnitSnapshot {
    pub unit_name: String,
    pub load_state: String,
    pub active_state: String,
    pub sub_state: String,
    pub result: Option<String>,
    pub exec_main_status: Option<i32>,
    pub n_restarts: Option<u32>,
}

#[derive(Debug, Clone, Default)]
pub struct SystemdWatchBatch {
    pub states: Vec<ServiceStateRecord>,
    pub events: Vec<MonitorEvent>,
    pub gaps: Vec<CollectionGap>,
    pub immediate_flush: bool,
}

impl SystemdWatchBatch {
    pub fn is_empty(&self) -> bool {
        self.states.is_empty() && self.events.is_empty() && self.gaps.is_empty()
    }
}

#[derive(Debug, Clone)]
struct TrackedUnit {
    load_state: String,
    active_state: String,
    sub_state: String,
    result: Option<String>,
    exec_main_status: Option<i32>,
    n_restarts: Option<u32>,
}

pub struct SystemdTracker {
    source: String,
    initialized: bool,
    units: HashMap<String, TrackedUnit>,
    last_checkpoint_ms: Option<i64>,
    disconnected_since_ms: Option<i64>,
    seq_counter: u64,
}

impl SystemdTracker {
    pub fn new(source: impl Into<String>) -> Self {
        Self {
            source: source.into(),
            initialized: false,
            units: HashMap::new(),
            last_checkpoint_ms: None,
            disconnected_since_ms: None,
            seq_counter: 0,
        }
    }

    pub fn should_track_unit(unit_name: &str) -> bool {
        unit_name.ends_with(".service")
    }

    /// Matches systemd D-Bus unit object paths corresponding to `.service` units
    /// (`/org/freedesktop/systemd1/unit/<escaped>_2eservice`), filtering out `.scope`,
    /// `.slice`, `.mount`, `.socket`, etc. before issuing any D-Bus property queries.
    pub fn is_tracked_unit_object_path(unit_path: &str) -> bool {
        let Some(escaped) = unit_path.strip_prefix(SYSTEMD_UNIT_PATH_PREFIX) else {
            return false;
        };
        escaped.len() > SERVICE_ESCAPED_SUFFIX.len()
            && !escaped.contains('/')
            && escaped.ends_with(SERVICE_ESCAPED_SUFFIX)
    }

    fn has_service_details(result: &Option<String>, exec_main_status: Option<i32>, n_restarts: Option<u32>) -> bool {
        result.is_some() || exec_main_status.is_some() || n_restarts.is_some()
    }

    fn next_seq(&mut self) -> u64 {
        self.seq_counter = self.seq_counter.saturating_add(1);
        self.seq_counter
    }

    fn make_state_record(
        &mut self,
        unit: &RawUnitSnapshot,
        observed_at_ms: i64,
        is_checkpoint: bool,
    ) -> ServiceStateRecord {
        let seq = self.next_seq();
        let observed_at = cloudlink_core::time::format_rfc3339(observed_at_ms / 1000);
        ServiceStateRecord {
            record_id: format!(
                "svc:{}:{}:{observed_at_ms}:{seq}",
                if is_checkpoint { "cp" } else { "tr" },
                unit.unit_name
            ),
            unit_name: unit.unit_name.clone(),
            source: self.source.clone(),
            observed_at,
            observed_at_ms,
            active_state: unit.active_state.clone(),
            sub_state: unit.sub_state.clone(),
            load_state: unit.load_state.clone(),
            result: unit.result.clone(),
            exec_main_status: unit.exec_main_status,
            n_restarts: unit.n_restarts,
            is_checkpoint,
        }
    }

    fn format_detail(unit: &RawUnitSnapshot, prev_active: Option<&str>) -> Option<String> {
        let mut parts = Vec::new();
        if let Some(prev) = prev_active {
            parts.push(format!("state={prev}->{}", unit.active_state));
        } else {
            parts.push(format!("state={}", unit.active_state));
        }
        if !unit.sub_state.is_empty() {
            parts.push(format!("sub={}", unit.sub_state));
        }
        if let Some(res) = &unit.result
            && !res.is_empty()
        {
            parts.push(format!("result={res}"));
        }
        if let Some(code) = unit.exec_main_status {
            parts.push(format!("exit={code}"));
        }
        if let Some(restarts) = unit.n_restarts {
            parts.push(format!("restarts={restarts}"));
        }
        Some(parts.join(" "))
    }

    fn is_failure_result(result: Option<&str>) -> bool {
        matches!(
            result,
            Some(r) if !r.is_empty() && r != "success"
        )
    }

    /// Processes a single real-time D-Bus unit property update or job transition.
    pub fn observe_unit(&mut self, unit: &RawUnitSnapshot, observed_at_ms: i64) -> SystemdWatchBatch {
        let mut batch = SystemdWatchBatch::default();
        if !Self::should_track_unit(&unit.unit_name) {
            return batch;
        }
        if self.units.len() >= MAX_TRACKED_UNITS && !self.units.contains_key(&unit.unit_name) {
            return batch;
        }

        let observed_at = cloudlink_core::time::format_rfc3339(observed_at_ms / 1000);
        let prev = self.units.get(&unit.unit_name).cloned();
        let curr_tracked = TrackedUnit {
            load_state: unit.load_state.clone(),
            active_state: unit.active_state.clone(),
            sub_state: unit.sub_state.clone(),
            result: unit.result.clone(),
            exec_main_status: unit.exec_main_status,
            n_restarts: unit.n_restarts,
        };
        let state_changed = match &prev {
            None => true,
            Some(p) => {
                p.active_state != curr_tracked.active_state
                    || p.sub_state != curr_tracked.sub_state
                    || p.result != curr_tracked.result
                    || p.exec_main_status != curr_tracked.exec_main_status
                    || p.n_restarts != curr_tracked.n_restarts
                    || p.load_state != curr_tracked.load_state
            }
        };
        let benign_initial_enrichment = prev.as_ref().is_some_and(|p| {
            p.load_state == curr_tracked.load_state
                && p.active_state == curr_tracked.active_state
                && p.sub_state == curr_tracked.sub_state
                && !Self::has_service_details(&p.result, p.exec_main_status, p.n_restarts)
                && !Self::is_failure_result(curr_tracked.result.as_deref())
        });

        self.units.insert(unit.unit_name.clone(), curr_tracked);

        if !state_changed || benign_initial_enrichment {
            return batch;
        }

        let prev_active = prev.as_ref().map(|p| p.active_state.as_str());
        let prev_sub = prev.as_ref().map(|p| p.sub_state.as_str());
        let prev_restarts = prev.as_ref().and_then(|p| p.n_restarts);
        let curr_restarts = unit.n_restarts.unwrap_or(0);

        let became_failed = unit.active_state == "failed" && prev_active != Some("failed")
            || (Self::is_failure_result(unit.result.as_deref())
                && !Self::is_failure_result(prev.as_ref().and_then(|p| p.result.as_deref()))
                && unit.active_state != "active");

        let restarted = prev_restarts.is_some_and(|prev_n| curr_restarts > prev_n)
            || (unit.sub_state == "auto-restart" && prev_sub != Some("auto-restart"));

        let recovered =
            unit.active_state == "active" && (prev_active == Some("failed") || prev_sub == Some("auto-restart"));

        let stopped = unit.active_state == "inactive" && prev_active == Some("active") && !became_failed;

        if became_failed {
            let seq = self.next_seq();
            batch.immediate_flush = true;
            batch.events.push(MonitorEvent {
                event_id: format!("evt:service-failed:{}:{observed_at_ms}:{seq}", unit.unit_name),
                seq: 0,
                kind: MonitorEventKind::ServiceFailed,
                severity: MonitorEventSeverity::Critical,
                subject_type: "service".to_string(),
                subject_id: unit.unit_name.clone(),
                source: self.source.clone(),
                observed_at: observed_at.clone(),
                observed_at_ms,
                summary: format!("service-failed:{}", unit.unit_name),
                detail: Self::format_detail(unit, prev_active),
                value: unit.exec_main_status.map(f64::from),
                threshold: None,
                resolved_at_ms: None,
            });
        }

        if restarted {
            let seq = self.next_seq();
            batch.immediate_flush = true;
            batch.events.push(MonitorEvent {
                event_id: format!("evt:service-restarted:{}:{observed_at_ms}:{seq}", unit.unit_name),
                seq: 0,
                kind: MonitorEventKind::ServiceRestarted,
                severity: MonitorEventSeverity::Warning,
                subject_type: "service".to_string(),
                subject_id: unit.unit_name.clone(),
                source: self.source.clone(),
                observed_at: observed_at.clone(),
                observed_at_ms,
                summary: format!("service-restarted:{}", unit.unit_name),
                detail: Self::format_detail(unit, prev_active),
                value: Some(curr_restarts as f64),
                threshold: None,
                resolved_at_ms: None,
            });
        }

        if recovered {
            let seq = self.next_seq();
            batch.immediate_flush = true;
            batch.events.push(MonitorEvent {
                event_id: format!("evt:service-recovered:{}:{observed_at_ms}:{seq}", unit.unit_name),
                seq: 0,
                kind: MonitorEventKind::ServiceRecovered,
                severity: MonitorEventSeverity::Info,
                subject_type: "service".to_string(),
                subject_id: unit.unit_name.clone(),
                source: self.source.clone(),
                observed_at: observed_at.clone(),
                observed_at_ms,
                summary: format!("service-recovered:{}", unit.unit_name),
                detail: Self::format_detail(unit, prev_active),
                value: None,
                threshold: None,
                resolved_at_ms: Some(observed_at_ms),
            });
        }

        if stopped {
            let seq = self.next_seq();
            batch.events.push(MonitorEvent {
                event_id: format!("evt:service-stopped:{}:{observed_at_ms}:{seq}", unit.unit_name),
                seq: 0,
                kind: MonitorEventKind::ServiceStopped,
                severity: MonitorEventSeverity::Info,
                subject_type: "service".to_string(),
                subject_id: unit.unit_name.clone(),
                source: self.source.clone(),
                observed_at,
                observed_at_ms,
                summary: format!("service-stopped:{}", unit.unit_name),
                detail: Self::format_detail(unit, prev_active),
                value: None,
                threshold: None,
                resolved_at_ms: None,
            });
        }

        if became_failed || restarted || recovered || stopped || prev.is_some() {
            batch.states.push(self.make_state_record(unit, observed_at_ms, false));
        }

        batch
    }

    /// Reconciles full `ListUnits` snapshot: establishes initial state on startup, catches any
    /// transitions missed during D-Bus hiccups, and emits periodic low-frequency checkpoints.
    pub fn reconcile(&mut self, units: &[RawUnitSnapshot], observed_at_ms: i64) -> SystemdWatchBatch {
        let mut batch = SystemdWatchBatch::default();
        let mut seen = HashSet::new();
        let is_initial = !self.initialized;
        let emit_checkpoint = is_initial
            || self
                .last_checkpoint_ms
                .is_none_or(|prev| observed_at_ms.saturating_sub(prev) >= CHECKPOINT_INTERVAL_MS);

        for unit in units {
            if !Self::should_track_unit(&unit.unit_name) {
                continue;
            }
            if seen.len() >= MAX_TRACKED_UNITS {
                break;
            }
            seen.insert(unit.unit_name.clone());

            if is_initial {
                self.units.insert(
                    unit.unit_name.clone(),
                    TrackedUnit {
                        load_state: unit.load_state.clone(),
                        active_state: unit.active_state.clone(),
                        sub_state: unit.sub_state.clone(),
                        result: unit.result.clone(),
                        exec_main_status: unit.exec_main_status,
                        n_restarts: unit.n_restarts,
                    },
                );
                if unit.active_state == "active" || unit.active_state == "failed" {
                    batch.states.push(self.make_state_record(unit, observed_at_ms, true));
                }
            } else {
                // Bulk `ListUnits` omits Service interface details for healthy units to avoid
                // redundant RPCs; preserve previously enriched details when core unit states are
                // unchanged so periodic reconciliation does not flap between `Some(...)` and `None`.
                let effective: Cow<'_, RawUnitSnapshot> =
                    if !Self::has_service_details(&unit.result, unit.exec_main_status, unit.n_restarts)
                        && let Some(prev) = self.units.get(&unit.unit_name)
                        && prev.load_state == unit.load_state
                        && prev.active_state == unit.active_state
                        && prev.sub_state == unit.sub_state
                        && Self::has_service_details(&prev.result, prev.exec_main_status, prev.n_restarts)
                    {
                        Cow::Owned(RawUnitSnapshot {
                            unit_name: unit.unit_name.clone(),
                            load_state: unit.load_state.clone(),
                            active_state: unit.active_state.clone(),
                            sub_state: unit.sub_state.clone(),
                            result: prev.result.clone(),
                            exec_main_status: prev.exec_main_status,
                            n_restarts: prev.n_restarts,
                        })
                    } else {
                        Cow::Borrowed(unit)
                    };
                let sub = self.observe_unit(&effective, observed_at_ms);
                let had_transition = !sub.states.is_empty();
                batch.immediate_flush |= sub.immediate_flush;
                batch.states.extend(sub.states);
                batch.events.extend(sub.events);
                batch.gaps.extend(sub.gaps);
                if emit_checkpoint
                    && !had_transition
                    && (effective.active_state == "active" || effective.active_state == "failed")
                {
                    batch
                        .states
                        .push(self.make_state_record(&effective, observed_at_ms, true));
                }
            }
        }

        self.units.retain(|name, _| seen.contains(name));
        self.initialized = true;
        if emit_checkpoint {
            self.last_checkpoint_ms = Some(observed_at_ms);
        }
        batch
    }

    pub fn record_disconnect(&mut self, disconnected_at_ms: i64) {
        if self.disconnected_since_ms.is_none() {
            self.disconnected_since_ms = Some(disconnected_at_ms);
        }
    }

    pub fn record_reconnect(&mut self, reconnected_at_ms: i64) -> SystemdWatchBatch {
        let mut batch = SystemdWatchBatch::default();
        let Some(start_ms) = self.disconnected_since_ms.take() else {
            return batch;
        };
        let end_ms = reconnected_at_ms.max(start_ms);
        let duration_secs = ((end_ms - start_ms) / 1000).max(1) as u64;
        let seq = self.next_seq();
        batch.immediate_flush = true;
        batch.gaps.push(CollectionGap {
            gap_id: format!("gap:systemd-disconnected:{start_ms}:{end_ms}:{seq}"),
            seq: 0,
            start_ms,
            end_ms,
            duration_secs,
            reason: "systemd-disconnected".to_string(),
            source: self.source.clone(),
        });
        batch.events.push(MonitorEvent {
            event_id: format!("evt:systemd-watch-gap:{start_ms}:{end_ms}:{seq}"),
            seq: 0,
            kind: MonitorEventKind::SystemdWatchGap,
            severity: MonitorEventSeverity::Warning,
            subject_type: "systemd".to_string(),
            subject_id: self.source.clone(),
            source: self.source.clone(),
            observed_at: cloudlink_core::time::format_rfc3339(end_ms / 1000),
            observed_at_ms: end_ms,
            summary: "systemd-watch-gap".to_string(),
            detail: Some(format!("duration_secs={duration_secs}")),
            value: Some(duration_secs as f64),
            threshold: None,
            resolved_at_ms: Some(end_ms),
        });
        batch
    }
}

pub fn start_systemd_watchers(
    tx: mpsc::Sender<SystemdWatchBatch>,
    reconcile_secs: u64,
) -> Vec<tokio::task::JoinHandle<()>> {
    spawn_systemd_watchers(tx, reconcile_secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_unit(name: &str, active: &str, sub: &str, result: Option<&str>, restarts: Option<u32>) -> RawUnitSnapshot {
        RawUnitSnapshot {
            unit_name: name.to_string(),
            load_state: "loaded".to_string(),
            active_state: active.to_string(),
            sub_state: sub.to_string(),
            result: result.map(str::to_string),
            exec_main_status: if active == "failed" { Some(1) } else { Some(0) },
            n_restarts: restarts,
        }
    }

    #[test]
    fn tracks_service_failure_restart_recovery_and_dbus_watch_gap() {
        let base = 1_750_000_000_000i64;
        let mut tracker = SystemdTracker::new("systemd-dbus");

        // Initial reconcile emits checkpoint without false failure alert
        let init = tracker.reconcile(
            &[mk_unit("nginx.service", "active", "running", Some("success"), Some(0))],
            base,
        );
        assert_eq!(init.states.len(), 1);
        assert!(init.states[0].is_checkpoint);
        assert!(init.events.is_empty());

        // Service crashes and enters failed
        let failed = tracker.observe_unit(
            &mk_unit("nginx.service", "failed", "failed", Some("exit-code"), Some(0)),
            base + 10_000,
        );
        assert!(failed.immediate_flush);
        assert!(failed.events.iter().any(|e| e.kind == MonitorEventKind::ServiceFailed));

        // Service restarts and recovers
        let restarted = tracker.observe_unit(
            &mk_unit(
                "nginx.service",
                "activating",
                "auto-restart",
                Some("exit-code"),
                Some(1),
            ),
            base + 15_000,
        );
        assert!(restarted.immediate_flush);
        assert!(
            restarted
                .events
                .iter()
                .any(|e| e.kind == MonitorEventKind::ServiceRestarted)
        );

        let recovered = tracker.observe_unit(
            &mk_unit("nginx.service", "active", "running", Some("success"), Some(1)),
            base + 20_000,
        );
        assert!(recovered.immediate_flush);
        assert!(
            recovered
                .events
                .iter()
                .any(|e| e.kind == MonitorEventKind::ServiceRecovered)
        );

        // D-Bus disconnect and reconnect creates a truthful watch gap
        tracker.record_disconnect(base + 30_000);
        let gap_batch = tracker.record_reconnect(base + 95_000);
        assert!(gap_batch.immediate_flush);
        assert_eq!(gap_batch.gaps.len(), 1);
        assert_eq!(gap_batch.gaps[0].reason, "systemd-disconnected");
        assert!(
            gap_batch
                .events
                .iter()
                .any(|e| e.kind == MonitorEventKind::SystemdWatchGap)
        );
    }

    #[test]
    fn tracked_unit_object_path_filters_only_service_units() {
        assert!(SystemdTracker::is_tracked_unit_object_path(
            "/org/freedesktop/systemd1/unit/nginx_2eservice"
        ));
        assert!(SystemdTracker::is_tracked_unit_object_path(
            "/org/freedesktop/systemd1/unit/cloudlink_2dprobe_2eservice"
        ));
        assert!(SystemdTracker::is_tracked_unit_object_path(
            "/org/freedesktop/systemd1/unit/user_401000_2eservice"
        ));

        assert!(!SystemdTracker::is_tracked_unit_object_path(
            "/org/freedesktop/systemd1/unit/session_2d42_2escope"
        ));
        assert!(!SystemdTracker::is_tracked_unit_object_path(
            "/org/freedesktop/systemd1/unit/docker_2dabc_2escope"
        ));
        assert!(!SystemdTracker::is_tracked_unit_object_path(
            "/org/freedesktop/systemd1/unit/system_2eslice"
        ));
        assert!(!SystemdTracker::is_tracked_unit_object_path(
            "/org/freedesktop/systemd1/unit/boot_2emount"
        ));
        assert!(!SystemdTracker::is_tracked_unit_object_path(
            "/org/freedesktop/systemd1/unit/_2eservice"
        ));
        assert!(!SystemdTracker::is_tracked_unit_object_path(
            "/org/freedesktop/systemd1/unit/nested/nginx_2eservice"
        ));
        assert!(!SystemdTracker::is_tracked_unit_object_path(
            "/org/freedesktop/systemd1"
        ));
    }

    #[tokio::test]
    async fn refresh_queue_deduplicates_coalesces_bursts_and_never_blocks() {
        let queue = RefreshQueue::new(4);

        // Deduplicates repeated targets while preserving FIFO ordering of distinct targets.
        for _ in 0..20 {
            queue.push(RefreshTarget::UnitName("a.service".into()));
        }
        queue.push(RefreshTarget::UnitPath(
            "/org/freedesktop/systemd1/unit/b_2eservice".into(),
        ));
        queue.push(RefreshTarget::UnitName("a.service".into()));
        assert_eq!(queue.len(), 2);
        assert!(!queue.has_pending_full_reconcile());

        assert_eq!(
            queue.next_work().await,
            Some(RefreshWork::Target(RefreshTarget::UnitName("a.service".into())))
        );
        assert_eq!(
            queue.next_work().await,
            Some(RefreshWork::Target(RefreshTarget::UnitPath(
                "/org/freedesktop/systemd1/unit/b_2eservice".into()
            )))
        );
        assert!(queue.is_empty());

        // Burst well above capacity never blocks and coalesces into a single FullReconcile.
        for i in 0..500 {
            queue.push(RefreshTarget::UnitName(format!("svc-{i}.service")));
        }
        assert!(queue.has_pending_full_reconcile());
        assert_eq!(queue.len(), 0);
        assert_eq!(queue.next_work().await, Some(RefreshWork::FullReconcile));
        assert!(!queue.has_pending_full_reconcile());

        // Subsequent pushes work normally again after FullReconcile is popped.
        queue.push(RefreshTarget::UnitName("post-burst.service".into()));
        queue.close();
        assert_eq!(
            queue.next_work().await,
            Some(RefreshWork::Target(RefreshTarget::UnitName(
                "post-burst.service".into()
            )))
        );
        assert_eq!(queue.next_work().await, None);
    }

    #[test]
    fn reconcile_and_observe_do_not_flap_on_benign_metadata_enrichment() {
        let base = 1_750_000_000_000i64;
        let mut tracker = SystemdTracker::new("systemd-dbus");

        // Initial bulk ListUnits snapshot omits Service details for healthy active units.
        let bulk_dbus = RawUnitSnapshot {
            unit_name: "dbus.service".into(),
            load_state: "loaded".into(),
            active_state: "active".into(),
            sub_state: "running".into(),
            result: None,
            exec_main_status: None,
            n_restarts: None,
        };
        let bulk_worker = RawUnitSnapshot {
            unit_name: "worker.service".into(),
            load_state: "loaded".into(),
            active_state: "active".into(),
            sub_state: "running".into(),
            result: None,
            exec_main_status: None,
            n_restarts: None,
        };
        let init = tracker.reconcile(&[bulk_dbus.clone(), bulk_worker.clone()], base);
        assert_eq!(init.states.len(), 2);
        assert!(init.states.iter().all(|s| s.is_checkpoint));
        assert!(init.events.is_empty());

        // Benign PropertiesChanged enriches details (success/0/0 and historical restarts=2)
        // without emitting spurious state transitions or false ServiceRestarted alerts.
        let enriched_dbus = mk_unit("dbus.service", "active", "running", Some("success"), Some(0));
        let obs_dbus = tracker.observe_unit(&enriched_dbus, base + 5_000);
        assert!(obs_dbus.is_empty(), "benign enrichment must not emit transition");

        let enriched_worker = mk_unit("worker.service", "active", "running", Some("success"), Some(2));
        let obs_worker = tracker.observe_unit(&enriched_worker, base + 6_000);
        assert!(
            obs_worker.is_empty(),
            "discovering historical restart count on healthy unit must not emit ServiceRestarted"
        );

        // Next 60s bulk reconcile omits details again; tracker must preserve enriched metadata
        // instead of flapping back to None and writing bogus svc:tr records.
        let rec60 = tracker.reconcile(&[bulk_dbus.clone(), bulk_worker.clone()], base + 60_000);
        assert!(rec60.is_empty(), "periodic reconcile must not flap healthy units");

        // Real subsequent restart increment (2 -> 3) IS detected accurately.
        let worker_restarted = mk_unit("worker.service", "active", "running", Some("success"), Some(3));
        let obs_restart = tracker.observe_unit(&worker_restarted, base + 70_000);
        assert!(obs_restart.immediate_flush);
        assert!(
            obs_restart
                .events
                .iter()
                .any(|e| e.kind == MonitorEventKind::ServiceRestarted)
        );
        assert_eq!(obs_restart.states.len(), 1);

        // Real stop detected via bulk reconcile (active -> inactive) does NOT carry over stale metadata.
        let stopped_worker = RawUnitSnapshot {
            unit_name: "worker.service".into(),
            load_state: "loaded".into(),
            active_state: "inactive".into(),
            sub_state: "dead".into(),
            result: None,
            exec_main_status: None,
            n_restarts: None,
        };
        let rec_stop = tracker.reconcile(&[bulk_dbus, stopped_worker], base + 120_000);
        assert!(
            rec_stop
                .events
                .iter()
                .any(|e| e.kind == MonitorEventKind::ServiceStopped && e.subject_id == "worker.service")
        );
        assert_eq!(rec_stop.states.len(), 1);
        assert_eq!(rec_stop.states[0].unit_name, "worker.service");
        assert_eq!(rec_stop.states[0].result, None);
    }
}
