//! SQLite WAL v2 persistence, tiered rollups, retention/budget eviction, and NDJSON sync export
//! for `cloudlink-probe` (PRD §8.9 #3, #4, #7).
//! Readback subcommands (`snapshot`, `health`, `query`, `sync`) open strictly read-only (`query_only = ON`).

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use cloudlink_core::monitor_contract::{
    CollectionGap, ContainerLifecycleEvent, ContainerRollupSample, ContainerSample, HostRollupSample, HostSample,
    MetricLayer, MonitorCoverageInfo, MonitorEvent, MonitorEventKind, MonitorEventSeverity, PROBE_1M_BUCKET_MS,
    PROBE_1M_RETENTION_MS, PROBE_5M_BUCKET_MS, PROBE_BUDGET_SOFT_PCT, PROBE_BUDGET_TARGET_PCT,
    PROBE_DEFAULT_BUDGET_BYTES, PROBE_DEFAULT_RETENTION_DAYS, PROBE_MAX_SYNC_CHUNK_SIZE, PROBE_PROTOCOL_VERSION,
    PROBE_RAW_RETENTION_MS, ProbeCapabilities, ProbeHealthReport, ServiceStateRecord, SyncCursor, SyncNdjsonFrame,
    SyncRequest, SyncStreamKind, clamp_budget_mib, clamp_retention_days, compute_host_identity,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

use crate::rollup::{
    aggregate_container_1m_to_5m, aggregate_container_raw_bucket, aggregate_host_1m_to_5m, aggregate_host_raw_bucket,
    align_bucket_start,
};

pub const PROBE_DB_SCHEMA_VERSION: u32 = 2;

static DB_ID_COUNTER: AtomicU64 = AtomicU64::new(1);

fn generate_db_id() -> String {
    if let Ok(uuid) = fs::read_to_string("/proc/sys/kernel/random/uuid") {
        let trimmed = uuid.trim();
        if !trimmed.is_empty() {
            return format!("pdb_{trimmed}");
        }
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let seq = DB_ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("pdb_{nanos:x}_{pid:x}_{seq:x}")
}

pub fn detect_host_identity() -> String {
    let os = if cfg!(target_os = "linux") {
        "Linux"
    } else {
        std::env::consts::OS
    };
    let mid = fs::read_to_string("/etc/machine-id")
        .or_else(|_| fs::read_to_string("/var/lib/dbus/machine-id"))
        .or_else(|_| fs::read_to_string("/proc/sys/kernel/hostname"))
        .map(|s| s.trim().to_string())
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string());
    compute_host_identity(os, &mid)
}

#[derive(Debug, Clone, Default)]
pub struct MaintenanceStats {
    pub host_1m_upserted: usize,
    pub host_5m_upserted: usize,
    pub container_1m_upserted: usize,
    pub container_5m_upserted: usize,
    pub time_pruned_rows: usize,
    pub budget_evicted_rows: usize,
    pub trimmed_by_budget: bool,
    pub trimmed_reason: Option<String>,
    pub eviction_stages: Vec<String>,
    pub final_disk_bytes: u64,
}

pub struct ProbeStorage {
    conn: Connection,
    db_path: PathBuf,
}

const SCHEMA_V2_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS host_samples (
    collected_at_ms INTEGER PRIMARY KEY,
    sample_id TEXT NOT NULL UNIQUE,
    json TEXT NOT NULL
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS host_rollups (
    layer TEXT NOT NULL,
    bucket_start_ms INTEGER NOT NULL,
    bucket_end_ms INTEGER NOT NULL,
    rollup_revision INTEGER NOT NULL,
    sample_count INTEGER NOT NULL,
    expected_count INTEGER NOT NULL,
    coverage_ratio REAL NOT NULL,
    cpu_avg REAL,
    cpu_min REAL,
    cpu_max REAL,
    load_1m_avg REAL NOT NULL,
    load_1m_max REAL NOT NULL,
    mem_used_avg INTEGER NOT NULL,
    mem_used_min INTEGER NOT NULL,
    mem_used_max INTEGER NOT NULL,
    mem_total INTEGER NOT NULL,
    swap_used_max INTEGER NOT NULL,
    swap_total INTEGER NOT NULL,
    disk_root_used_avg INTEGER NOT NULL,
    disk_root_used_max INTEGER NOT NULL,
    disk_root_total INTEGER NOT NULL,
    disk_read_avg REAL,
    disk_read_max REAL,
    disk_write_avg REAL,
    disk_write_max REAL,
    net_rx_avg REAL,
    net_rx_max REAL,
    net_tx_avg REAL,
    net_tx_max REAL,
    clock_jumped INTEGER NOT NULL DEFAULT 0,
    counter_reset INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (layer, bucket_start_ms)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS container_samples_raw (
    collected_at_ms INTEGER NOT NULL,
    container_id TEXT NOT NULL,
    sample_id TEXT NOT NULL,
    cgroup_path TEXT NOT NULL,
    source TEXT NOT NULL,
    cpu_pct REAL,
    mem_used INTEGER NOT NULL,
    mem_limit INTEGER,
    oom_kill_count INTEGER NOT NULL,
    io_read_bps REAL,
    io_write_bps REAL,
    counter_reset INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (collected_at_ms, container_id)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS container_rollups (
    layer TEXT NOT NULL,
    bucket_start_ms INTEGER NOT NULL,
    container_id TEXT NOT NULL,
    bucket_end_ms INTEGER NOT NULL,
    rollup_revision INTEGER NOT NULL,
    sample_count INTEGER NOT NULL,
    expected_count INTEGER NOT NULL,
    coverage_ratio REAL NOT NULL,
    cpu_avg REAL,
    cpu_max REAL,
    mem_used_avg INTEGER NOT NULL,
    mem_used_max INTEGER NOT NULL,
    mem_limit INTEGER,
    oom_kill_delta INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (layer, bucket_start_ms, container_id)
) WITHOUT ROWID;

CREATE INDEX IF NOT EXISTS host_rollup_changes ON host_rollups(layer, rollup_revision, bucket_start_ms);
CREATE INDEX IF NOT EXISTS container_rollup_changes ON container_rollups(layer, rollup_revision, bucket_start_ms, container_id);

CREATE TABLE IF NOT EXISTS service_states (
    observed_at_ms INTEGER NOT NULL,
    record_id TEXT NOT NULL,
    unit_name TEXT NOT NULL,
    source TEXT NOT NULL,
    active_state TEXT NOT NULL,
    sub_state TEXT NOT NULL,
    load_state TEXT NOT NULL,
    result TEXT,
    exec_main_status INTEGER,
    n_restarts INTEGER,
    is_checkpoint INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (observed_at_ms, record_id)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS idx_service_states_unit ON service_states (unit_name, observed_at_ms);

CREATE TABLE IF NOT EXISTS probe_events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    event_id TEXT NOT NULL UNIQUE,
    observed_at_ms INTEGER NOT NULL,
    kind TEXT NOT NULL,
    severity TEXT NOT NULL,
    subject_type TEXT NOT NULL,
    subject_id TEXT NOT NULL,
    source TEXT NOT NULL,
    summary TEXT NOT NULL,
    detail TEXT,
    value REAL,
    threshold REAL,
    resolved_at_ms INTEGER
);
CREATE INDEX IF NOT EXISTS idx_probe_events_ts_seq ON probe_events (observed_at_ms, seq);

CREATE TABLE IF NOT EXISTS docker_lifecycle (
    event_id TEXT PRIMARY KEY REFERENCES probe_events(event_id) ON DELETE CASCADE,
    json TEXT NOT NULL
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS collection_gaps (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    gap_id TEXT NOT NULL UNIQUE,
    start_ms INTEGER NOT NULL,
    end_ms INTEGER NOT NULL,
    duration_secs INTEGER NOT NULL,
    reason TEXT NOT NULL,
    source TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_collection_gaps_start_seq ON collection_gaps (start_ms, seq);
"#;

impl ProbeStorage {
    pub fn open_rw(db_path: &Path) -> Result<Self, String> {
        if let Some(parent) = db_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|e| format!("create db parent failed: {e}"))?;
        }
        let is_new = !db_path.exists() || fs::metadata(db_path).map(|m| m.len() == 0).unwrap_or(true);
        let conn = Connection::open(db_path).map_err(|e| format!("open sqlite failed: {e}"))?;
        if is_new {
            conn.execute_batch("PRAGMA auto_vacuum = INCREMENTAL;")
                .map_err(|e| format!("set incremental auto_vacuum failed: {e}"))?;
        } else {
            let av: i64 = conn.query_row("PRAGMA auto_vacuum;", [], |r| r.get(0)).unwrap_or(0);
            if av != 2 {
                // Upgrade v1 database to incremental auto_vacuum once while still small.
                let _ = conn.execute_batch("PRAGMA auto_vacuum = INCREMENTAL; VACUUM;");
            }
        }
        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA busy_timeout = 5000;
            PRAGMA foreign_keys = ON;
            PRAGMA temp_store = MEMORY;
            "#,
        )
        .map_err(|e| format!("configure sqlite pragmas failed: {e}"))?;
        conn.execute_batch(SCHEMA_V2_SQL)
            .map_err(|e| format!("init probe v2 schema failed: {e}"))?;

        let storage = Self {
            conn,
            db_path: db_path.to_path_buf(),
        };
        storage.set_meta("schema_version", &PROBE_DB_SCHEMA_VERSION.to_string())?;
        storage.set_meta_if_missing("created_at", &cloudlink_core::time::now_rfc3339())?;
        storage.set_meta("probe_version", env!("CARGO_PKG_VERSION"))?;
        storage.set_meta_if_missing("db_id", &generate_db_id())?;
        storage.set_meta_if_missing("host_identity", &detect_host_identity())?;
        storage.set_meta_if_missing("rollup_revision", "1")?;
        storage.set_meta_if_missing("retention_days", &PROBE_DEFAULT_RETENTION_DAYS.to_string())?;
        storage.set_meta_if_missing("budget_bytes", &PROBE_DEFAULT_BUDGET_BYTES.to_string())?;
        storage.set_meta_if_missing("trimmed_by_budget", "0")?;
        Ok(storage)
    }

    /// Opens the probe SQLite database strictly for reading (`PRAGMA query_only = ON`).
    pub fn open_ro(db_path: &Path) -> Result<Self, String> {
        if !db_path.is_file() {
            return Err("probe database not found".to_string());
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = match Connection::open_with_flags(db_path, flags) {
            Ok(c) => c,
            Err(_) => {
                let uri = format!("file:{}?mode=ro&immutable=1", db_path.display());
                Connection::open_with_flags(
                    uri,
                    OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX,
                )
                .map_err(|e| format!("open sqlite read-only failed: {e}"))?
            }
        };
        let _ = conn.execute_batch("PRAGMA busy_timeout = 5000; PRAGMA query_only = ON;");
        Ok(Self {
            conn,
            db_path: db_path.to_path_buf(),
        })
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub fn get_meta(&self, key: &str) -> Result<Option<String>, String> {
        self.conn
            .query_row("SELECT value FROM meta WHERE key = ?1", params![key], |row| row.get(0))
            .optional()
            .map_err(|e| format!("query meta[{key}] failed: {e}"))
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT OR REPLACE INTO meta(key, value) VALUES (?1, ?2)",
                params![key, value],
            )
            .map_err(|e| format!("write meta[{key}] failed: {e}"))?;
        Ok(())
    }

    pub fn set_meta_if_missing(&self, key: &str, value: &str) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT OR IGNORE INTO meta(key, value) VALUES (?1, ?2)",
                params![key, value],
            )
            .map_err(|e| format!("write meta[{key}] failed: {e}"))?;
        Ok(())
    }

    pub fn db_id(&self) -> Result<String, String> {
        Ok(self.get_meta("db_id")?.unwrap_or_else(|| "pdb_legacy".to_string()))
    }

    pub fn host_identity(&self) -> Result<String, String> {
        Ok(self.get_meta("host_identity")?.unwrap_or_else(detect_host_identity))
    }

    pub fn set_host_identity(&self, identity: &str) -> Result<(), String> {
        if !identity.trim().is_empty() {
            self.set_meta("host_identity", identity.trim())?;
        }
        Ok(())
    }

    pub fn rollup_revision(&self) -> Result<u64, String> {
        Ok(self
            .get_meta("rollup_revision")?
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(1))
    }

    fn bump_rollup_revision(&self) -> Result<u64, String> {
        let next = self.rollup_revision()?.saturating_add(1);
        self.set_meta("rollup_revision", &next.to_string())?;
        Ok(next)
    }

    pub fn retention_days(&self) -> Result<u32, String> {
        Ok(self
            .get_meta("retention_days")?
            .and_then(|v| v.parse::<u32>().ok())
            .map(clamp_retention_days)
            .unwrap_or(PROBE_DEFAULT_RETENTION_DAYS))
    }

    pub fn budget_bytes(&self) -> Result<u64, String> {
        Ok(self
            .get_meta("budget_bytes")?
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(PROBE_DEFAULT_BUDGET_BYTES))
    }

    pub fn set_policy(&self, retention_days: u32, budget_mib: Option<u32>) -> Result<(u32, u64), String> {
        let ret = clamp_retention_days(retention_days);
        self.set_meta("retention_days", &ret.to_string())?;
        let budget_bytes = if let Some(mib) = budget_mib {
            u64::from(clamp_budget_mib(mib)) * 1024 * 1024
        } else {
            self.budget_bytes()?
        };
        self.set_meta("budget_bytes", &budget_bytes.to_string())?;
        self.set_meta("policy_override", "1")?;
        self.set_meta("trimmed_by_budget", "0")?;
        Ok((ret, budget_bytes))
    }

    /// Applies CLI `--retention-days` and `--budget-mib` defaults on `run` startup unless an
    /// explicit `set-policy` override was persisted in `meta`.
    pub fn apply_cli_policy_defaults(&self, retention_days: u32, budget_mib: u32) -> Result<(u32, u64), String> {
        if self.get_meta("policy_override")?.as_deref() == Some("1") {
            return Ok((self.retention_days()?, self.budget_bytes()?));
        }
        let ret = clamp_retention_days(retention_days);
        let budget_bytes = u64::from(clamp_budget_mib(budget_mib)) * 1024 * 1024;
        self.set_meta("retention_days", &ret.to_string())?;
        self.set_meta("budget_bytes", &budget_bytes.to_string())?;
        Ok((ret, budget_bytes))
    }

    /// Sets an exact byte budget (used by controlled-clock budget pressure tests).
    pub fn set_budget_bytes_raw(&self, budget_bytes: u64) -> Result<(), String> {
        self.set_meta("budget_bytes", &budget_bytes.to_string())
    }

    pub fn last_collected_state(&self) -> Result<(Option<i64>, Option<String>), String> {
        let last_ms = self.get_meta("last_collected_ms")?.and_then(|v| v.parse::<i64>().ok());
        let last_boot = self.get_meta("last_boot_id")?;
        Ok((last_ms, last_boot))
    }

    pub fn schema_version(&self) -> Result<u32, String> {
        let raw = self.get_meta("schema_version")?;
        Ok(raw.and_then(|v| v.parse::<u32>().ok()).unwrap_or(0))
    }

    pub fn sample_count(&self) -> Result<u64, String> {
        let raw_count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM host_samples", [], |row| row.get(0))
            .map_err(|e| format!("count host_samples failed: {e}"))?;
        Ok(raw_count.max(0) as u64)
    }

    pub fn db_bytes(&self) -> u64 {
        disk_usage_bytes(&self.db_path)
    }

    pub fn insert_samples(&mut self, samples: &[HostSample]) -> Result<usize, String> {
        self.commit_telemetry(samples, &[], &[], &[], &[])
    }

    pub fn record_docker_event(
        &mut self,
        item: &ContainerLifecycleEvent,
        anomaly: Option<MonitorEvent>,
    ) -> Result<(), String> {
        let event = anomaly.unwrap_or_else(|| MonitorEvent {
            event_id: format!("ev:{}", item.event_id),
            seq: 0,
            kind: MonitorEventKind::ContainerLifecycle,
            severity: MonitorEventSeverity::Info,
            subject_type: "container".into(),
            subject_id: item.container_name.clone().unwrap_or_else(|| item.container_id.clone()),
            source: item.source.clone(),
            observed_at: item.observed_at.clone(),
            observed_at_ms: item.observed_at_ms,
            summary: item.kind.as_str().into(),
            detail: Some(format!("containerId={}", item.container_id)),
            value: None,
            threshold: None,
            resolved_at_ms: None,
        });
        let tx = self.conn.transaction().map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT OR IGNORE INTO probe_events(event_id, observed_at_ms, kind, severity, subject_type, subject_id,
            source, summary, detail, value, threshold, resolved_at_ms) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
            params![
                event.event_id,
                event.observed_at_ms,
                event.kind.as_str(),
                event.severity.as_str(),
                event.subject_type,
                event.subject_id,
                event.source,
                event.summary,
                event.detail,
                event.value,
                event.threshold,
                event.resolved_at_ms
            ],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT OR IGNORE INTO docker_lifecycle(event_id,json) VALUES (?1,?2)",
            params![event.event_id, serde_json::to_string(item).map_err(|e| e.to_string())?],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())
    }

    /// Atomically commits host samples, container samples, service states, critical events, and collection gaps
    /// in a single transaction, then runs passive WAL checkpointing so readers see committed rows immediately.
    pub fn commit_telemetry(
        &mut self,
        host_samples: &[HostSample],
        container_samples: &[ContainerSample],
        service_states: &[ServiceStateRecord],
        events: &[MonitorEvent],
        gaps: &[CollectionGap],
    ) -> Result<usize, String> {
        if host_samples.is_empty()
            && container_samples.is_empty()
            && service_states.is_empty()
            && events.is_empty()
            && gaps.is_empty()
        {
            return Ok(0);
        }
        let tx = self.conn.transaction().map_err(|e| format!("begin tx failed: {e}"))?;
        let mut total = 0usize;

        if !host_samples.is_empty() {
            let mut stmt = tx
                .prepare_cached(
                    "INSERT OR REPLACE INTO host_samples(collected_at_ms, sample_id, json) VALUES (?1, ?2, ?3)",
                )
                .map_err(|e| format!("prepare host insert failed: {e}"))?;
            let mut latest_ms: Option<i64> = None;
            let mut latest_boot: Option<&str> = None;
            for sample in host_samples {
                let json = serde_json::to_string(sample).map_err(|e| format!("serialize host sample failed: {e}"))?;
                stmt.execute(params![sample.collected_at_ms, sample.sample_id, json])
                    .map_err(|e| format!("insert host sample failed: {e}"))?;
                if latest_ms.is_none_or(|prev| sample.collected_at_ms >= prev) {
                    latest_ms = Some(sample.collected_at_ms);
                    latest_boot = Some(&sample.boot_id);
                }
                total += 1;
            }
            if let Some(ms) = latest_ms {
                tx.execute(
                    "INSERT OR REPLACE INTO meta(key, value) VALUES ('last_collected_ms', ?1)",
                    params![ms.to_string()],
                )
                .map_err(|e| format!("update last_collected_ms failed: {e}"))?;
            }
            if let Some(boot) = latest_boot {
                tx.execute(
                    "INSERT OR REPLACE INTO meta(key, value) VALUES ('last_boot_id', ?1)",
                    params![boot],
                )
                .map_err(|e| format!("update last_boot_id failed: {e}"))?;
            }
        }

        if !container_samples.is_empty() {
            let mut stmt = tx
                .prepare_cached(
                    r#"
                    INSERT OR REPLACE INTO container_samples_raw(
                        collected_at_ms, container_id, sample_id, cgroup_path, source,
                        cpu_pct, mem_used, mem_limit, oom_kill_count, io_read_bps, io_write_bps, counter_reset
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                    "#,
                )
                .map_err(|e| format!("prepare container insert failed: {e}"))?;
            for c in container_samples {
                stmt.execute(params![
                    c.collected_at_ms,
                    c.container_id,
                    c.sample_id,
                    c.cgroup_path,
                    c.source,
                    c.cpu_usage_pct,
                    c.mem_used_bytes as i64,
                    c.mem_limit_bytes.map(|v| v as i64),
                    c.oom_kill_count as i64,
                    c.io_read_bytes_per_sec,
                    c.io_write_bytes_per_sec,
                    i32::from(c.counter_reset),
                ])
                .map_err(|e| format!("insert container sample failed: {e}"))?;
                total += 1;
            }
        }

        if !service_states.is_empty() {
            let mut stmt = tx
                .prepare_cached(
                    r#"
                    INSERT OR REPLACE INTO service_states(
                        observed_at_ms, record_id, unit_name, source, active_state, sub_state,
                        load_state, result, exec_main_status, n_restarts, is_checkpoint
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                    "#,
                )
                .map_err(|e| format!("prepare service_states insert failed: {e}"))?;
            for s in service_states {
                stmt.execute(params![
                    s.observed_at_ms,
                    s.record_id,
                    s.unit_name,
                    s.source,
                    s.active_state,
                    s.sub_state,
                    s.load_state,
                    s.result,
                    s.exec_main_status,
                    s.n_restarts.map(i64::from),
                    i32::from(s.is_checkpoint),
                ])
                .map_err(|e| format!("insert service_state failed: {e}"))?;
                total += 1;
            }
        }

        if !events.is_empty() {
            let mut stmt = tx
                .prepare_cached(
                    r#"
                    INSERT OR IGNORE INTO probe_events(
                        event_id, observed_at_ms, kind, severity, subject_type, subject_id,
                        source, summary, detail, value, threshold, resolved_at_ms
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                    "#,
                )
                .map_err(|e| format!("prepare probe_events insert failed: {e}"))?;
            for ev in events {
                stmt.execute(params![
                    ev.event_id,
                    ev.observed_at_ms,
                    ev.kind.as_str(),
                    ev.severity.as_str(),
                    ev.subject_type,
                    ev.subject_id,
                    ev.source,
                    ev.summary,
                    ev.detail,
                    ev.value,
                    ev.threshold,
                    ev.resolved_at_ms,
                ])
                .map_err(|e| format!("insert probe_event failed: {e}"))?;
                total += 1;
            }
        }

        if !gaps.is_empty() {
            let mut stmt = tx
                .prepare_cached(
                    r#"
                    INSERT OR IGNORE INTO collection_gaps(
                        gap_id, start_ms, end_ms, duration_secs, reason, source
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                    "#,
                )
                .map_err(|e| format!("prepare collection_gaps insert failed: {e}"))?;
            for g in gaps {
                stmt.execute(params![
                    g.gap_id,
                    g.start_ms,
                    g.end_ms,
                    g.duration_secs as i64,
                    g.reason,
                    g.source,
                ])
                .map_err(|e| format!("insert collection_gap failed: {e}"))?;
                total += 1;
            }
        }

        tx.commit().map_err(|e| format!("commit tx failed: {e}"))?;
        let _ = self.conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);");
        Ok(total)
    }

    /// Materializes 1m rollups from raw samples and 5m rollups from 1m rollups for all buckets
    /// up to `now_ms`. Uses controlled clock `now_ms` so tests can deterministically advance days/months.
    pub fn materialize_rollups(
        &mut self,
        now_ms: i64,
        interval_secs: u64,
    ) -> Result<(usize, usize, usize, usize), String> {
        // Reserve a revision before any writes so a crash cannot reuse a partially applied revision.
        let next_rev = self.bump_rollup_revision()?;
        let mut host_1m_changed = 0usize;
        let mut host_5m_changed = 0usize;
        let mut container_1m_changed = 0usize;
        let mut container_5m_changed = 0usize;

        // 1. Host raw -> 1m rollups
        let last_host_1m_raw_ms = self
            .get_meta("rollup_host_1m_watermark_ms")?
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(i64::MIN);
        let raw_scan_from = if last_host_1m_raw_ms == i64::MIN {
            i64::MIN
        } else {
            align_bucket_start(last_host_1m_raw_ms, PROBE_1M_BUCKET_MS)
        };
        let host_raw = self.load_host_raw_range(raw_scan_from, now_ms)?;
        let mut host_1m_buckets: BTreeMap<i64, Vec<HostSample>> = BTreeMap::new();
        let mut max_host_raw_ms = last_host_1m_raw_ms;
        for sample in host_raw {
            max_host_raw_ms = max_host_raw_ms.max(sample.collected_at_ms);
            let b = align_bucket_start(sample.collected_at_ms, PROBE_1M_BUCKET_MS);
            host_1m_buckets.entry(b).or_default().push(sample);
        }

        let mut touched_host_5m_buckets = BTreeMap::<i64, ()>::new();
        let mut host_1m_rows = Vec::new();
        for (bucket_start, samples) in &host_1m_buckets {
            if let Some(rollup) = aggregate_host_raw_bucket(
                MetricLayer::Rollup1m,
                *bucket_start,
                PROBE_1M_BUCKET_MS,
                samples,
                interval_secs,
                next_rev,
            ) {
                touched_host_5m_buckets.insert(align_bucket_start(*bucket_start, PROBE_5M_BUCKET_MS), ());
                host_1m_rows.push(rollup);
            }
        }
        if !host_1m_rows.is_empty() {
            host_1m_changed = self.upsert_host_rollups(&host_1m_rows)?;
            self.set_meta("rollup_host_1m_watermark_ms", &max_host_raw_ms.to_string())?;
        }

        // 2. Host 1m -> 5m rollups
        let mut host_5m_rows = Vec::new();
        for bucket_5m in touched_host_5m_buckets.keys() {
            let children =
                self.load_host_rollups_range(MetricLayer::Rollup1m, *bucket_5m, *bucket_5m + PROBE_5M_BUCKET_MS - 1)?;
            if let Some(r5) = aggregate_host_1m_to_5m(*bucket_5m, &children, interval_secs, next_rev) {
                host_5m_rows.push(r5);
            }
        }
        if !host_5m_rows.is_empty() {
            host_5m_changed = self.upsert_host_rollups(&host_5m_rows)?;
        }

        // 3. Container raw -> 1m rollups
        let last_c_1m_raw_ms = self
            .get_meta("rollup_container_1m_watermark_ms")?
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(i64::MIN);
        let c_scan_from = if last_c_1m_raw_ms == i64::MIN {
            i64::MIN
        } else {
            align_bucket_start(last_c_1m_raw_ms, PROBE_1M_BUCKET_MS)
        };
        let c_raw = self.load_container_raw_range(c_scan_from, now_ms)?;
        let mut c_1m_buckets: BTreeMap<(i64, String), Vec<ContainerSample>> = BTreeMap::new();
        let mut max_c_raw_ms = last_c_1m_raw_ms;
        for c in c_raw {
            max_c_raw_ms = max_c_raw_ms.max(c.collected_at_ms);
            let b = align_bucket_start(c.collected_at_ms, PROBE_1M_BUCKET_MS);
            c_1m_buckets.entry((b, c.container_id.clone())).or_default().push(c);
        }

        let mut touched_c_5m_buckets: BTreeMap<(i64, String), ()> = BTreeMap::new();
        let mut c_1m_rows = Vec::new();
        for ((bucket_start, cid), samples) in &c_1m_buckets {
            if let Some(rollup) = aggregate_container_raw_bucket(
                MetricLayer::Rollup1m,
                cid,
                *bucket_start,
                PROBE_1M_BUCKET_MS,
                samples,
                interval_secs,
                next_rev,
            ) {
                touched_c_5m_buckets.insert((align_bucket_start(*bucket_start, PROBE_5M_BUCKET_MS), cid.clone()), ());
                c_1m_rows.push(rollup);
            }
        }
        if !c_1m_rows.is_empty() {
            container_1m_changed = self.upsert_container_rollups(&c_1m_rows)?;
            self.set_meta("rollup_container_1m_watermark_ms", &max_c_raw_ms.to_string())?;
        }

        // 4. Container 1m -> 5m rollups
        let mut c_5m_rows = Vec::new();
        for (bucket_5m, cid) in touched_c_5m_buckets.keys() {
            let children = self.load_container_rollups_range_for(
                MetricLayer::Rollup1m,
                cid,
                *bucket_5m,
                *bucket_5m + PROBE_5M_BUCKET_MS - 1,
            )?;
            if let Some(r5) = aggregate_container_1m_to_5m(cid, *bucket_5m, &children, interval_secs, next_rev) {
                c_5m_rows.push(r5);
            }
        }
        if !c_5m_rows.is_empty() {
            container_5m_changed = self.upsert_container_rollups(&c_5m_rows)?;
        }

        Ok((
            host_1m_changed,
            host_5m_changed,
            container_1m_changed,
            container_5m_changed,
        ))
    }

    fn upsert_host_rollups(&mut self, rows: &[HostRollupSample]) -> Result<usize, String> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| format!("begin host rollup tx failed: {e}"))?;
        let mut n = 0usize;
        {
            let mut stmt = tx
                .prepare_cached(
                    r#"
                    INSERT OR REPLACE INTO host_rollups(
                        layer, bucket_start_ms, bucket_end_ms, rollup_revision,
                        sample_count, expected_count, coverage_ratio,
                        cpu_avg, cpu_min, cpu_max,
                        load_1m_avg, load_1m_max,
                        mem_used_avg, mem_used_min, mem_used_max, mem_total,
                        swap_used_max, swap_total,
                        disk_root_used_avg, disk_root_used_max, disk_root_total,
                        disk_read_avg, disk_read_max, disk_write_avg, disk_write_max,
                        net_rx_avg, net_rx_max, net_tx_avg, net_tx_max,
                        clock_jumped, counter_reset
                    ) VALUES (
                        ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                        ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31
                    )
                    "#,
                )
                .map_err(|e| format!("prepare host rollup insert failed: {e}"))?;
            for r in rows {
                stmt.execute(params![
                    r.layer.as_str(),
                    r.bucket_start_ms,
                    r.bucket_end_ms,
                    r.rollup_revision as i64,
                    i64::from(r.sample_count),
                    i64::from(r.expected_count),
                    r.coverage_ratio,
                    r.cpu_avg_pct,
                    r.cpu_min_pct,
                    r.cpu_max_pct,
                    r.load_1m_avg,
                    r.load_1m_max,
                    r.mem_used_avg_bytes as i64,
                    r.mem_used_min_bytes as i64,
                    r.mem_used_max_bytes as i64,
                    r.mem_total_bytes as i64,
                    r.swap_used_max_bytes as i64,
                    r.swap_total_bytes as i64,
                    r.disk_root_used_avg_bytes as i64,
                    r.disk_root_used_max_bytes as i64,
                    r.disk_root_total_bytes as i64,
                    r.disk_read_avg_bps,
                    r.disk_read_max_bps,
                    r.disk_write_avg_bps,
                    r.disk_write_max_bps,
                    r.net_rx_avg_bps,
                    r.net_rx_max_bps,
                    r.net_tx_avg_bps,
                    r.net_tx_max_bps,
                    i32::from(r.clock_jumped),
                    i32::from(r.counter_reset),
                ])
                .map_err(|e| format!("insert host rollup failed: {e}"))?;
                n += 1;
            }
        }
        tx.commit().map_err(|e| format!("commit host rollups failed: {e}"))?;
        Ok(n)
    }

    fn upsert_container_rollups(&mut self, rows: &[ContainerRollupSample]) -> Result<usize, String> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| format!("begin container rollup tx failed: {e}"))?;
        let mut n = 0usize;
        {
            let mut stmt = tx
                .prepare_cached(
                    r#"
                    INSERT OR REPLACE INTO container_rollups(
                        layer, bucket_start_ms, container_id, bucket_end_ms, rollup_revision,
                        sample_count, expected_count, coverage_ratio,
                        cpu_avg, cpu_max, mem_used_avg, mem_used_max, mem_limit, oom_kill_delta
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
                    "#,
                )
                .map_err(|e| format!("prepare container rollup insert failed: {e}"))?;
            for r in rows {
                stmt.execute(params![
                    r.layer.as_str(),
                    r.bucket_start_ms,
                    r.container_id,
                    r.bucket_end_ms,
                    r.rollup_revision as i64,
                    i64::from(r.sample_count),
                    i64::from(r.expected_count),
                    r.coverage_ratio,
                    r.cpu_avg_pct,
                    r.cpu_max_pct,
                    r.mem_used_avg_bytes as i64,
                    r.mem_used_max_bytes as i64,
                    r.mem_limit_bytes.map(|v| v as i64),
                    r.oom_kill_delta as i64,
                ])
                .map_err(|e| format!("insert container rollup failed: {e}"))?;
                n += 1;
            }
        }
        tx.commit()
            .map_err(|e| format!("commit container rollups failed: {e}"))?;
        Ok(n)
    }

    /// Runs rollup materialization, time-based tiered retention pruning, and space-budget eviction
    /// strictly following PRD §8.9 #4 eviction order, reclaiming disk via `incremental_vacuum` + WAL truncate.
    pub fn run_maintenance(&mut self, now_ms: i64, interval_secs: u64) -> Result<MaintenanceStats, String> {
        let (h1, h5, c1, c5) = self.materialize_rollups(now_ms, interval_secs)?;
        let retention_days = self.retention_days()?;
        let budget_bytes = self.budget_bytes()?;

        let raw_cutoff = now_ms - PROBE_RAW_RETENTION_MS;
        let retention_ms = i64::from(retention_days) * 86_400 * 1000;
        let m1_cutoff = now_ms - PROBE_1M_RETENTION_MS.min(retention_ms);
        let max_cutoff = now_ms - retention_ms;

        let mut time_pruned = 0usize;
        {
            let tx = self
                .conn
                .transaction()
                .map_err(|e| format!("begin retention tx failed: {e}"))?;
            time_pruned += tx
                .execute(
                    "DELETE FROM host_samples WHERE collected_at_ms < ?1",
                    params![raw_cutoff],
                )
                .map_err(|e| format!("prune host_samples failed: {e}"))?;
            time_pruned += tx
                .execute(
                    "DELETE FROM container_samples_raw WHERE collected_at_ms < ?1",
                    params![raw_cutoff],
                )
                .map_err(|e| format!("prune container_samples_raw failed: {e}"))?;
            time_pruned += tx
                .execute(
                    "DELETE FROM host_rollups WHERE layer = '1m' AND bucket_start_ms < ?1",
                    params![m1_cutoff],
                )
                .map_err(|e| format!("prune host 1m rollups failed: {e}"))?;
            time_pruned += tx
                .execute(
                    "DELETE FROM container_rollups WHERE layer = '1m' AND bucket_start_ms < ?1",
                    params![m1_cutoff],
                )
                .map_err(|e| format!("prune container 1m rollups failed: {e}"))?;
            time_pruned += tx
                .execute(
                    "DELETE FROM host_rollups WHERE layer = '5m' AND bucket_start_ms < ?1",
                    params![max_cutoff],
                )
                .map_err(|e| format!("prune host 5m rollups failed: {e}"))?;
            time_pruned += tx
                .execute(
                    "DELETE FROM container_rollups WHERE layer = '5m' AND bucket_start_ms < ?1",
                    params![max_cutoff],
                )
                .map_err(|e| format!("prune container 5m rollups failed: {e}"))?;
            time_pruned += tx
                .execute(
                    "DELETE FROM service_states WHERE observed_at_ms < ?1",
                    params![max_cutoff],
                )
                .map_err(|e| format!("prune service_states failed: {e}"))?;
            time_pruned += tx
                .execute(
                    "DELETE FROM probe_events WHERE observed_at_ms < ?1",
                    params![max_cutoff],
                )
                .map_err(|e| format!("prune probe_events failed: {e}"))?;
            time_pruned += tx
                .execute("DELETE FROM collection_gaps WHERE end_ms < ?1", params![max_cutoff])
                .map_err(|e| format!("prune collection_gaps failed: {e}"))?;
            tx.commit().map_err(|e| format!("commit retention tx failed: {e}"))?;
        }
        if time_pruned > 0 {
            let _ = self
                .conn
                .execute_batch("PRAGMA incremental_vacuum(1024); PRAGMA wal_checkpoint(TRUNCATE);");
        }

        // Phase 2: Budget enforcement (db + wal + shm <= soft_limit with reserved safety margin)
        let soft_limit = (budget_bytes.saturating_mul(PROBE_BUDGET_SOFT_PCT)) / 100;
        let target_limit = (budget_bytes.saturating_mul(PROBE_BUDGET_TARGET_PCT)) / 100;
        let mut budget_evicted = 0usize;
        let mut trimmed_by_budget = false;
        let mut eviction_stages: Vec<String> = Vec::new();

        if self.db_bytes() > soft_limit {
            let _ = self
                .conn
                .execute_batch("PRAGMA incremental_vacuum(2048); PRAGMA wal_checkpoint(TRUNCATE);");

            let recent_host_keep_ms = now_ms - 3_600 * 1000;
            let mut guard_rounds = 0u32;
            while self.db_bytes() > target_limit && guard_rounds < 48 {
                guard_rounds += 1;
                let (deleted, stage_reason) = self.evict_one_budget_step(recent_host_keep_ms)?;
                if deleted == 0 {
                    break;
                }
                budget_evicted += deleted;
                trimmed_by_budget = true;
                if eviction_stages.last().map(String::as_str) != Some(stage_reason) {
                    eviction_stages.push(stage_reason.to_string());
                }
                let _ = self
                    .conn
                    .execute_batch("PRAGMA incremental_vacuum(2048); PRAGMA wal_checkpoint(TRUNCATE);");
            }
        }
        let trimmed_reason = if eviction_stages.is_empty() {
            None
        } else {
            Some(eviction_stages.join(","))
        };

        if trimmed_by_budget {
            self.set_meta("trimmed_by_budget", "1")?;
            if let Some(ref reason) = trimmed_reason {
                self.set_meta("trimmed_reason", reason)?;
            }
            // Emit one deduplicated budget-trimmed event per hour bucket.
            let hour_bucket = now_ms.div_euclid(3_600_000);
            let ev = MonitorEvent {
                event_id: format!("budget-trimmed:{hour_bucket}"),
                seq: 0,
                kind: MonitorEventKind::BudgetTrimmed,
                severity: MonitorEventSeverity::Warning,
                subject_type: "probe".into(),
                subject_id: "storage".into(),
                source: "probe".into(),
                observed_at: cloudlink_core::time::format_rfc3339(now_ms / 1000),
                observed_at_ms: now_ms,
                summary: format!("budget-trimmed:{}", trimmed_reason.as_deref().unwrap_or("budget")),
                detail: Some(format!(
                    "rows={} reason={}",
                    budget_evicted,
                    trimmed_reason.as_deref().unwrap_or("budget")
                )),
                value: Some(self.db_bytes() as f64),
                threshold: Some(budget_bytes as f64),
                resolved_at_ms: None,
            };
            let _ = self.commit_telemetry(&[], &[], &[], &[ev], &[]);
        }

        self.set_meta("last_pruned_at_ms", &now_ms.to_string())?;
        Ok(MaintenanceStats {
            host_1m_upserted: h1,
            host_5m_upserted: h5,
            container_1m_upserted: c1,
            container_5m_upserted: c5,
            time_pruned_rows: time_pruned,
            budget_evicted_rows: budget_evicted,
            trimmed_by_budget,
            trimmed_reason,
            eviction_stages,
            final_disk_bytes: self.db_bytes(),
        })
    }

    /// Evicts one crash-safe batch strictly in PRD §8.9 #4 priority order:
    /// 1. Oldest container raw samples
    /// 2. Oldest container 1m rollups
    /// 3. Oldest container 5m rollups
    /// 4. Oldest host raw samples older than 1h
    /// 5. Oldest host 1m rollups
    /// 6. Oldest host 5m rollups
    /// 7. Oldest service checkpoint records
    /// 8. Oldest events (absolute last resort, keeping recent events)
    fn evict_one_budget_step(&mut self, recent_host_keep_ms: i64) -> Result<(usize, &'static str), String> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| format!("begin eviction tx failed: {e}"))?;

        let steps: &[(&str, &str)] = &[
            (
                "evicted-container-raw",
                "DELETE FROM container_samples_raw WHERE (collected_at_ms, container_id) IN (SELECT collected_at_ms, container_id FROM container_samples_raw ORDER BY collected_at_ms ASC LIMIT 1000)",
            ),
            (
                "evicted-container-1m",
                "DELETE FROM container_rollups WHERE layer = '1m' AND (bucket_start_ms, container_id) IN (SELECT bucket_start_ms, container_id FROM container_rollups WHERE layer = '1m' ORDER BY bucket_start_ms ASC LIMIT 1000)",
            ),
            (
                "evicted-container-5m",
                "DELETE FROM container_rollups WHERE layer = '5m' AND (bucket_start_ms, container_id) IN (SELECT bucket_start_ms, container_id FROM container_rollups WHERE layer = '5m' ORDER BY bucket_start_ms ASC LIMIT 1000)",
            ),
        ];
        for (reason, sql) in steps {
            let n = tx.execute(sql, []).map_err(|e| format!("evict {reason} failed: {e}"))?;
            if n > 0 {
                tx.commit().map_err(|e| format!("commit evict tx failed: {e}"))?;
                return Ok((n, *reason));
            }
        }

        let n_host_raw = tx
            .execute(
                "DELETE FROM host_samples WHERE collected_at_ms IN (SELECT collected_at_ms FROM host_samples WHERE collected_at_ms < ?1 ORDER BY collected_at_ms ASC LIMIT 500)",
                params![recent_host_keep_ms],
            )
            .map_err(|e| format!("evict host raw failed: {e}"))?;
        if n_host_raw > 0 {
            tx.commit().map_err(|e| format!("commit evict host raw failed: {e}"))?;
            return Ok((n_host_raw, "evicted-host-raw"));
        }

        let late_steps: &[(&str, &str)] = &[
            (
                "evicted-host-1m",
                "DELETE FROM host_rollups WHERE layer = '1m' AND bucket_start_ms IN (SELECT bucket_start_ms FROM host_rollups WHERE layer = '1m' ORDER BY bucket_start_ms ASC LIMIT 500)",
            ),
            (
                "evicted-host-5m",
                "DELETE FROM host_rollups WHERE layer = '5m' AND bucket_start_ms IN (SELECT bucket_start_ms FROM host_rollups WHERE layer = '5m' ORDER BY bucket_start_ms ASC LIMIT 500)",
            ),
            (
                "evicted-service-checkpoints",
                "DELETE FROM service_states WHERE is_checkpoint = 1 AND (observed_at_ms, record_id) IN (SELECT observed_at_ms, record_id FROM service_states WHERE is_checkpoint = 1 ORDER BY observed_at_ms ASC LIMIT 500)",
            ),
            (
                "evicted-old-events",
                "DELETE FROM probe_events WHERE seq IN (SELECT seq FROM probe_events ORDER BY observed_at_ms ASC, seq ASC LIMIT 200) AND (SELECT COUNT(*) FROM probe_events) > 200",
            ),
        ];
        for (reason, sql) in late_steps {
            let n = tx.execute(sql, []).map_err(|e| format!("evict {reason} failed: {e}"))?;
            if n > 0 {
                tx.commit().map_err(|e| format!("commit evict tx failed: {e}"))?;
                return Ok((n, *reason));
            }
        }

        tx.commit().map_err(|e| format!("commit empty evict tx failed: {e}"))?;
        Ok((0, "none"))
    }

    pub fn coverage_info(&self) -> Result<MonitorCoverageInfo, String> {
        let min_i64 = |sql: &str| -> Result<Option<i64>, String> {
            self.conn
                .query_row(sql, [], |r| r.get::<_, Option<i64>>(0))
                .map_err(|e| format!("coverage query failed: {e}"))
        };
        let host_raw_start = min_i64("SELECT MIN(collected_at_ms) FROM host_samples")?;
        let host_raw_end = min_i64("SELECT MAX(collected_at_ms) FROM host_samples")?;
        let host_1m_start = min_i64("SELECT MIN(bucket_start_ms) FROM host_rollups WHERE layer = '1m'")?;
        let host_5m_start = min_i64("SELECT MIN(bucket_start_ms) FROM host_rollups WHERE layer = '5m'")?;
        let host_rollup_end = min_i64("SELECT MAX(bucket_end_ms) FROM host_rollups")?;
        let c_raw_start = min_i64("SELECT MIN(collected_at_ms) FROM container_samples_raw")?;
        let c_rollup_start = min_i64("SELECT MIN(bucket_start_ms) FROM container_rollups")?;
        let container_start = [c_raw_start, c_rollup_start].into_iter().flatten().min();
        let events_start = min_i64("SELECT MIN(observed_at_ms) FROM probe_events")?;
        let events_end = min_i64("SELECT MAX(observed_at_ms) FROM probe_events")?;

        let earliest = [
            host_raw_start,
            host_1m_start,
            host_5m_start,
            container_start,
            events_start,
        ]
        .into_iter()
        .flatten()
        .min();
        let latest = [host_raw_end, host_rollup_end, events_end].into_iter().flatten().max();

        let trimmed_by_budget = self.get_meta("trimmed_by_budget")?.as_deref() == Some("1");
        let trimmed_reason = self.get_meta("trimmed_reason")?;
        let last_pruned_at_ms = self.get_meta("last_pruned_at_ms")?.and_then(|v| v.parse::<i64>().ok());

        Ok(MonitorCoverageInfo {
            source_db_id: self.db_id()?,
            host_identity: self.host_identity()?,
            rollup_revision: self.rollup_revision()?,
            retention_days: self.retention_days()?,
            budget_bytes: self.budget_bytes()?,
            storage_bytes: self.db_bytes(),
            earliest_available_ms: earliest,
            latest_available_ms: latest,
            host_raw_start_ms: host_raw_start,
            host_1m_start_ms: host_1m_start,
            host_5m_start_ms: host_5m_start,
            container_start_ms: container_start,
            events_start_ms: events_start,
            trimmed_by_budget,
            trimmed_reason,
            last_pruned_at_ms,
        })
    }

    pub fn latest_sample(&self) -> Result<Option<HostSample>, String> {
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT json FROM host_samples ORDER BY collected_at_ms DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| format!("query latest sample failed: {e}"))?;
        raw.map(|s| serde_json::from_str(&s).map_err(|e| format!("decode sample failed: {e}")))
            .transpose()
    }

    pub fn query_samples(&self, since_ms: Option<i64>, limit: usize) -> Result<Vec<HostSample>, String> {
        let capped = limit.clamp(1, 10_000) as i64;
        let mut out = Vec::new();
        if let Some(since) = since_ms {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT json FROM host_samples WHERE collected_at_ms > ?1 ORDER BY collected_at_ms ASC LIMIT ?2",
                )
                .map_err(|e| format!("prepare query failed: {e}"))?;
            let rows = stmt
                .query_map(params![since, capped], |row| row.get::<_, String>(0))
                .map_err(|e| format!("execute query failed: {e}"))?;
            for row in rows {
                let raw = row.map_err(|e| format!("read row failed: {e}"))?;
                out.push(serde_json::from_str(&raw).map_err(|e| format!("decode sample failed: {e}"))?);
            }
        } else {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT json FROM (SELECT collected_at_ms, json FROM host_samples ORDER BY collected_at_ms DESC LIMIT ?1) ORDER BY collected_at_ms ASC",
                )
                .map_err(|e| format!("prepare query failed: {e}"))?;
            let rows = stmt
                .query_map(params![capped], |row| row.get::<_, String>(0))
                .map_err(|e| format!("execute query failed: {e}"))?;
            for row in rows {
                let raw = row.map_err(|e| format!("read row failed: {e}"))?;
                out.push(serde_json::from_str(&raw).map_err(|e| format!("decode sample failed: {e}"))?);
            }
        }
        Ok(out)
    }

    pub fn recent_events(&self, limit: usize) -> Result<Vec<MonitorEvent>, String> {
        let capped = limit.clamp(1, 500) as i64;
        let mut stmt = self
            .conn
            .prepare(
                r#"
                SELECT seq, event_id, observed_at_ms, kind, severity, subject_type, subject_id,
                       source, summary, detail, value, threshold, resolved_at_ms
                FROM (
                    SELECT seq, event_id, observed_at_ms, kind, severity, subject_type, subject_id,
                           source, summary, detail, value, threshold, resolved_at_ms
                    FROM probe_events ORDER BY observed_at_ms DESC, seq DESC LIMIT ?1
                ) ORDER BY observed_at_ms ASC, seq ASC
                "#,
            )
            .map_err(|e| format!("prepare recent_events failed: {e}"))?;
        let rows = stmt
            .query_map(params![capped], map_event_row)
            .map_err(|e| format!("query recent_events failed: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("decode event row failed: {e}"))?);
        }
        Ok(out)
    }

    pub fn latest_service_states(&self) -> Result<Vec<ServiceStateRecord>, String> {
        let mut stmt = self
            .conn
            .prepare(
                r#"
                SELECT s.observed_at_ms, s.record_id, s.unit_name, s.source, s.active_state,
                       s.sub_state, s.load_state, s.result, s.exec_main_status, s.n_restarts, s.is_checkpoint
                FROM service_states s
                INNER JOIN (
                    SELECT unit_name, MAX(observed_at_ms) AS max_ts FROM service_states GROUP BY unit_name
                ) latest ON s.unit_name = latest.unit_name AND s.observed_at_ms = latest.max_ts
                ORDER BY s.unit_name ASC
                "#,
            )
            .map_err(|e| format!("prepare latest_service_states failed: {e}"))?;
        let rows = stmt
            .query_map([], map_service_row)
            .map_err(|e| format!("query latest_service_states failed: {e}"))?;
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for r in rows {
            let rec = r.map_err(|e| format!("decode service row failed: {e}"))?;
            if seen.insert(rec.unit_name.clone()) {
                out.push(rec);
            }
        }
        Ok(out)
    }

    pub fn latest_container_samples(&self) -> Result<Vec<ContainerSample>, String> {
        let max_ts: Option<i64> = self
            .conn
            .query_row("SELECT MAX(collected_at_ms) FROM container_samples_raw", [], |r| {
                r.get(0)
            })
            .map_err(|e| format!("query latest container ts failed: {e}"))?;
        let Some(ts) = max_ts else {
            return Ok(Vec::new());
        };
        self.load_container_raw_range(ts, ts)
    }

    fn load_host_raw_range(&self, from_ms: i64, to_ms: i64) -> Result<Vec<HostSample>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT json FROM host_samples WHERE collected_at_ms >= ?1 AND collected_at_ms <= ?2 ORDER BY collected_at_ms ASC",
            )
            .map_err(|e| format!("prepare host raw range failed: {e}"))?;
        let rows = stmt
            .query_map(params![from_ms, to_ms], |r| r.get::<_, String>(0))
            .map_err(|e| format!("query host raw range failed: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            let raw = r.map_err(|e| format!("read host raw row failed: {e}"))?;
            out.push(serde_json::from_str(&raw).map_err(|e| format!("decode host raw failed: {e}"))?);
        }
        Ok(out)
    }

    pub fn load_host_rollups_range(
        &self,
        layer: MetricLayer,
        from_ms: i64,
        to_ms: i64,
    ) -> Result<Vec<HostRollupSample>, String> {
        let mut stmt = self
            .conn
            .prepare(
                r#"
                SELECT layer, bucket_start_ms, bucket_end_ms, rollup_revision,
                       sample_count, expected_count, coverage_ratio,
                       cpu_avg, cpu_min, cpu_max,
                       load_1m_avg, load_1m_max,
                       mem_used_avg, mem_used_min, mem_used_max, mem_total,
                       swap_used_max, swap_total,
                       disk_root_used_avg, disk_root_used_max, disk_root_total,
                       disk_read_avg, disk_read_max, disk_write_avg, disk_write_max,
                       net_rx_avg, net_rx_max, net_tx_avg, net_tx_max,
                       clock_jumped, counter_reset
                FROM host_rollups
                WHERE layer = ?1 AND bucket_start_ms >= ?2 AND bucket_start_ms <= ?3
                ORDER BY bucket_start_ms ASC
                "#,
            )
            .map_err(|e| format!("prepare host rollup range failed: {e}"))?;
        let rows = stmt
            .query_map(params![layer.as_str(), from_ms, to_ms], map_host_rollup_row)
            .map_err(|e| format!("query host rollup range failed: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("decode host rollup row failed: {e}"))?);
        }
        Ok(out)
    }

    fn load_container_raw_range(&self, from_ms: i64, to_ms: i64) -> Result<Vec<ContainerSample>, String> {
        let mut stmt = self
            .conn
            .prepare(
                r#"
                SELECT collected_at_ms, container_id, sample_id, cgroup_path, source,
                       cpu_pct, mem_used, mem_limit, oom_kill_count, io_read_bps, io_write_bps, counter_reset
                FROM container_samples_raw
                WHERE collected_at_ms >= ?1 AND collected_at_ms <= ?2
                ORDER BY collected_at_ms ASC, container_id ASC
                "#,
            )
            .map_err(|e| format!("prepare container raw range failed: {e}"))?;
        let rows = stmt
            .query_map(params![from_ms, to_ms], map_container_raw_row)
            .map_err(|e| format!("query container raw range failed: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("decode container raw row failed: {e}"))?);
        }
        Ok(out)
    }

    fn load_container_rollups_range_for(
        &self,
        layer: MetricLayer,
        container_id: &str,
        from_ms: i64,
        to_ms: i64,
    ) -> Result<Vec<ContainerRollupSample>, String> {
        let mut stmt = self
            .conn
            .prepare(
                r#"
                SELECT layer, bucket_start_ms, container_id, bucket_end_ms, rollup_revision,
                       sample_count, expected_count, coverage_ratio,
                       cpu_avg, cpu_max, mem_used_avg, mem_used_max, mem_limit, oom_kill_delta
                FROM container_rollups
                WHERE layer = ?1 AND container_id = ?2 AND bucket_start_ms >= ?3 AND bucket_start_ms <= ?4
                ORDER BY bucket_start_ms ASC
                "#,
            )
            .map_err(|e| format!("prepare container rollup range failed: {e}"))?;
        let rows = stmt
            .query_map(
                params![layer.as_str(), container_id, from_ms, to_ms],
                map_container_rollup_row,
            )
            .map_err(|e| format!("query container rollup range failed: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("decode container rollup row failed: {e}"))?);
        }
        Ok(out)
    }

    pub fn query_gaps(&self) -> Result<Vec<CollectionGap>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT seq, gap_id, start_ms, end_ms, duration_secs, reason, source FROM collection_gaps ORDER BY start_ms ASC, seq ASC",
            )
            .map_err(|e| format!("prepare query_gaps failed: {e}"))?;
        let rows = stmt
            .query_map([], map_gap_row)
            .map_err(|e| format!("query_gaps failed: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("decode gap row failed: {e}"))?);
        }
        Ok(out)
    }

    /// Streams NDJSON frames (`meta` -> optional `snapshot` -> chunked streams -> `done`) to `out`,
    /// flushing immediately after `snapshot` and after every `chunk` so the desktop reader can paint
    /// latest state independently of full backfill completion.
    pub fn write_sync_ndjson<W: Write>(
        &self,
        req: &SyncRequest,
        capabilities: ProbeCapabilities,
        out: &mut W,
    ) -> Result<(), String> {
        let started = Instant::now();
        let coverage = self.coverage_info()?;
        let source_db_id = coverage.source_db_id.clone();
        let host_identity = coverage.host_identity.clone();
        let rollup_revision = coverage.rollup_revision;

        let db_rotated = req
            .expected_db_id
            .as_deref()
            .is_some_and(|expected| !expected.is_empty() && expected != source_db_id);
        let mut reset_streams = Vec::new();
        let mut reset_reason = None;
        if db_rotated {
            reset_streams = SyncStreamKind::ALL.to_vec();
            reset_reason = Some("source-db-rotated".to_string());
        }

        let meta_frame = SyncNdjsonFrame::Meta {
            source_db_id: source_db_id.clone(),
            host_identity: host_identity.clone(),
            probe_version: env!("CARGO_PKG_VERSION").to_string(),
            protocol_version: PROBE_PROTOCOL_VERSION,
            rollup_revision,
            coverage: Box::new(coverage.clone()),
            reset_streams: reset_streams.clone(),
            reset_reason: reset_reason.clone(),
        };
        write_ndjson_line(out, &meta_frame)?;

        if req.include_snapshot {
            let latest_sample = self.latest_sample()?;
            let sample_count = self.sample_count()?;
            let ok = self.schema_version()? >= 1 && capabilities.listening_sockets == 0;
            let report = ProbeHealthReport {
                ok,
                version: env!("CARGO_PKG_VERSION").to_string(),
                protocol_version: PROBE_PROTOCOL_VERSION,
                platform: std::env::consts::OS.to_string(),
                arch: crate::collector::current_arch(),
                db_schema_version: self.schema_version()?,
                db_bytes: self.db_bytes(),
                sample_count,
                latest_sample,
                capabilities,
                checked_at: cloudlink_core::time::now_rfc3339(),
                source_db_id: Some(source_db_id.clone()),
                host_identity: Some(host_identity.clone()),
                rollup_revision: Some(rollup_revision),
                coverage: Some(coverage.clone()),
            };
            let snap_frame = SyncNdjsonFrame::Snapshot {
                report: Box::new(report),
                recent_events: self.recent_events(50)?,
                active_services: self.latest_service_states()?,
                active_containers: self.latest_container_samples()?,
            };
            write_ndjson_line(out, &snap_frame)?;
        }

        // Stop before sending historical chunks if host identity mismatched caller expectation.
        if req
            .expected_host_identity
            .as_deref()
            .is_some_and(|exp| !exp.is_empty() && exp != host_identity)
        {
            let done = SyncNdjsonFrame::Done {
                total_chunks: 0,
                total_records: 0,
                duration_ms: started.elapsed().as_millis().min(u64::MAX as u128) as u64,
            };
            write_ndjson_line(out, &done)?;
            return Ok(());
        }

        let chunk_size = req.chunk_size.clamp(1, PROBE_MAX_SYNC_CHUNK_SIZE);
        let mut total_chunks = 0u32;
        let mut total_records = 0u64;

        for stream_req in &req.streams {
            let mut cursor = if reset_streams.contains(&stream_req.stream) {
                None
            } else {
                stream_req.after.clone()
            };
            let max_stream_rows = stream_req.limit.unwrap_or(usize::MAX);
            let mut emitted_for_stream = 0usize;
            let mut chunk_seq = 0u32;

            loop {
                if emitted_for_stream >= max_stream_rows {
                    break;
                }
                let take = chunk_size.min(max_stream_rows - emitted_for_stream);
                let (items, next_cursor, has_more) = self.read_stream_chunk(
                    stream_req.stream,
                    cursor.as_ref(),
                    stream_req.from_ms,
                    stream_req.to_ms,
                    take,
                )?;
                if items.is_empty() {
                    break;
                }
                chunk_seq += 1;
                total_chunks += 1;
                let count = items.len();
                emitted_for_stream += count;
                total_records += count as u64;
                let more_remaining = has_more && emitted_for_stream < max_stream_rows;
                let frame = SyncNdjsonFrame::Chunk {
                    stream: stream_req.stream,
                    chunk_seq,
                    count,
                    next_cursor: next_cursor.clone(),
                    has_more: more_remaining,
                    items,
                };
                write_ndjson_line(out, &frame)?;
                cursor = next_cursor;
                if !more_remaining {
                    break;
                }
            }
        }

        let done = SyncNdjsonFrame::Done {
            total_chunks,
            total_records,
            duration_ms: started.elapsed().as_millis().min(u64::MAX as u128) as u64,
        };
        write_ndjson_line(out, &done)?;
        Ok(())
    }

    fn read_stream_chunk(
        &self,
        stream: SyncStreamKind,
        after: Option<&SyncCursor>,
        from_ms: Option<i64>,
        to_ms: Option<i64>,
        limit: usize,
    ) -> Result<(Vec<serde_json::Value>, Option<SyncCursor>, bool), String> {
        let fetch = (limit.saturating_add(1)) as i64;
        let min_ts = from_ms.unwrap_or(i64::MIN);
        let max_ts = to_ms.unwrap_or(i64::MAX);
        // Legacy rollup cursors used bucket time. Resume those streams once from the beginning.
        let after = after.filter(|c| !stream.is_rollup() || c.tie_key.starts_with("rev:"));
        let after_ts = after.map(|c| c.ts_ms).unwrap_or(i64::MIN);
        let after_tie = after.map(|c| c.tie_key.as_str()).unwrap_or("");

        let mut rows_out: Vec<(SyncCursor, serde_json::Value)> = Vec::new();

        match stream {
            SyncStreamKind::HostRaw => {
                let mut stmt = self
                    .conn
                    .prepare(
                        r#"
                        SELECT collected_at_ms, sample_id, json
                        FROM host_samples
                        WHERE collected_at_ms >= ?1 AND collected_at_ms <= ?2
                          AND (collected_at_ms > ?3 OR (collected_at_ms = ?3 AND sample_id > ?4))
                        ORDER BY collected_at_ms ASC, sample_id ASC
                        LIMIT ?5
                        "#,
                    )
                    .map_err(|e| format!("prepare sync host_raw failed: {e}"))?;
                let iter = stmt
                    .query_map(params![min_ts, max_ts, after_ts, after_tie, fetch], |r| {
                        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
                    })
                    .map_err(|e| format!("query sync host_raw failed: {e}"))?;
                for item in iter {
                    let (ts, sid, raw) = item.map_err(|e| format!("read sync host_raw failed: {e}"))?;
                    let val: serde_json::Value =
                        serde_json::from_str(&raw).map_err(|e| format!("decode host_raw json failed: {e}"))?;
                    rows_out.push((
                        SyncCursor {
                            ts_ms: ts,
                            tie_key: sid,
                        },
                        val,
                    ));
                }
            }
            SyncStreamKind::Host1m | SyncStreamKind::Host5m => {
                let layer = if stream == SyncStreamKind::Host1m { "1m" } else { "5m" };
                let mut stmt = self
                    .conn
                    .prepare(
                        r#"
                        SELECT layer, bucket_start_ms, bucket_end_ms, rollup_revision,
                               sample_count, expected_count, coverage_ratio,
                               cpu_avg, cpu_min, cpu_max,
                               load_1m_avg, load_1m_max,
                               mem_used_avg, mem_used_min, mem_used_max, mem_total,
                               swap_used_max, swap_total,
                               disk_root_used_avg, disk_root_used_max, disk_root_total,
                               disk_read_avg, disk_read_max, disk_write_avg, disk_write_max,
                               net_rx_avg, net_rx_max, net_tx_avg, net_tx_max,
                               clock_jumped, counter_reset
                        FROM host_rollups
                        WHERE layer = ?1 AND bucket_start_ms >= ?2 AND bucket_start_ms <= ?3
                          AND rollup_revision >= ?4
                          AND (rollup_revision > ?4 OR printf('rev:%020d:', bucket_start_ms) > ?5)
                        ORDER BY rollup_revision, bucket_start_ms
                        LIMIT ?6
                        "#,
                    )
                    .map_err(|e| format!("prepare sync host_rollups failed: {e}"))?;
                let iter = stmt
                    .query_map(
                        params![layer, min_ts, max_ts, after_ts, after_tie, fetch],
                        map_host_rollup_row,
                    )
                    .map_err(|e| format!("query sync host_rollups failed: {e}"))?;
                for item in iter {
                    let rec = item.map_err(|e| format!("read sync host_rollup failed: {e}"))?;
                    let cursor = SyncCursor {
                        ts_ms: rec.rollup_revision as i64,
                        tie_key: format!("rev:{:020}:", rec.bucket_start_ms),
                    };
                    let val = serde_json::to_value(&rec).map_err(|e| format!("encode host_rollup failed: {e}"))?;
                    rows_out.push((cursor, val));
                }
            }
            SyncStreamKind::ContainerRaw => {
                let mut stmt = self
                    .conn
                    .prepare(
                        r#"
                        SELECT collected_at_ms, container_id, sample_id, cgroup_path, source,
                               cpu_pct, mem_used, mem_limit, oom_kill_count, io_read_bps, io_write_bps, counter_reset
                        FROM container_samples_raw
                        WHERE collected_at_ms >= ?1 AND collected_at_ms <= ?2
                          AND (collected_at_ms > ?3 OR (collected_at_ms = ?3 AND container_id > ?4))
                        ORDER BY collected_at_ms ASC, container_id ASC
                        LIMIT ?5
                        "#,
                    )
                    .map_err(|e| format!("prepare sync container_raw failed: {e}"))?;
                let iter = stmt
                    .query_map(
                        params![min_ts, max_ts, after_ts, after_tie, fetch],
                        map_container_raw_row,
                    )
                    .map_err(|e| format!("query sync container_raw failed: {e}"))?;
                for item in iter {
                    let rec = item.map_err(|e| format!("read sync container_raw failed: {e}"))?;
                    let cursor = SyncCursor {
                        ts_ms: rec.collected_at_ms,
                        tie_key: rec.container_id.clone(),
                    };
                    let val = serde_json::to_value(&rec).map_err(|e| format!("encode container_raw failed: {e}"))?;
                    rows_out.push((cursor, val));
                }
            }
            SyncStreamKind::Container1m | SyncStreamKind::Container5m => {
                let layer = if stream == SyncStreamKind::Container1m {
                    "1m"
                } else {
                    "5m"
                };
                let mut stmt = self
                    .conn
                    .prepare(
                        r#"
                        SELECT layer, bucket_start_ms, container_id, bucket_end_ms, rollup_revision,
                               sample_count, expected_count, coverage_ratio,
                               cpu_avg, cpu_max, mem_used_avg, mem_used_max, mem_limit, oom_kill_delta
                        FROM container_rollups
                        WHERE layer = ?1 AND bucket_start_ms >= ?2 AND bucket_start_ms <= ?3
                          AND rollup_revision >= ?4
                          AND (rollup_revision > ?4 OR printf('rev:%020d:%s', bucket_start_ms, container_id) > ?5)
                        ORDER BY rollup_revision, bucket_start_ms, container_id
                        LIMIT ?6
                        "#,
                    )
                    .map_err(|e| format!("prepare sync container_rollups failed: {e}"))?;
                let iter = stmt
                    .query_map(
                        params![layer, min_ts, max_ts, after_ts, after_tie, fetch],
                        map_container_rollup_row,
                    )
                    .map_err(|e| format!("query sync container_rollups failed: {e}"))?;
                for item in iter {
                    let rec = item.map_err(|e| format!("read sync container_rollup failed: {e}"))?;
                    let cursor = SyncCursor {
                        ts_ms: rec.rollup_revision as i64,
                        tie_key: format!("rev:{:020}:{}", rec.bucket_start_ms, rec.container_id),
                    };
                    let val = serde_json::to_value(&rec).map_err(|e| format!("encode container_rollup failed: {e}"))?;
                    rows_out.push((cursor, val));
                }
            }
            SyncStreamKind::ServiceState => {
                let mut stmt = self
                    .conn
                    .prepare(
                        r#"
                        SELECT observed_at_ms, record_id, unit_name, source, active_state, sub_state,
                               load_state, result, exec_main_status, n_restarts, is_checkpoint
                        FROM service_states
                        WHERE observed_at_ms >= ?1 AND observed_at_ms <= ?2
                          AND (observed_at_ms > ?3 OR (observed_at_ms = ?3 AND record_id > ?4))
                        ORDER BY observed_at_ms ASC, record_id ASC
                        LIMIT ?5
                        "#,
                    )
                    .map_err(|e| format!("prepare sync service_states failed: {e}"))?;
                let iter = stmt
                    .query_map(params![min_ts, max_ts, after_ts, after_tie, fetch], map_service_row)
                    .map_err(|e| format!("query sync service_states failed: {e}"))?;
                for item in iter {
                    let rec = item.map_err(|e| format!("read sync service_state failed: {e}"))?;
                    let cursor = SyncCursor {
                        ts_ms: rec.observed_at_ms,
                        tie_key: rec.record_id.clone(),
                    };
                    let val = serde_json::to_value(&rec).map_err(|e| format!("encode service_state failed: {e}"))?;
                    rows_out.push((cursor, val));
                }
            }
            SyncStreamKind::Events => {
                let after_seq = after_tie.parse::<i64>().unwrap_or(0);
                let mut stmt = self
                    .conn
                    .prepare(
                        r#"
                        SELECT seq, event_id, observed_at_ms, kind, severity, subject_type, subject_id,
                               source, summary, detail, value, threshold, resolved_at_ms,
                               (SELECT json FROM docker_lifecycle d WHERE d.event_id=probe_events.event_id)
                        FROM probe_events
                        WHERE observed_at_ms >= ?1 AND observed_at_ms <= ?2
                          AND seq > ?3
                        ORDER BY seq
                        LIMIT ?4
                        "#,
                    )
                    .map_err(|e| format!("prepare sync events failed: {e}"))?;
                let iter = stmt
                    .query_map(params![min_ts, max_ts, after_seq, fetch], |r| {
                        Ok((map_event_row(r)?, r.get::<_, Option<String>>(13)?))
                    })
                    .map_err(|e| format!("query sync events failed: {e}"))?;
                for item in iter {
                    let (rec, lifecycle) = item.map_err(|e| format!("read sync event failed: {e}"))?;
                    let cursor = SyncCursor {
                        ts_ms: rec.observed_at_ms,
                        tie_key: format!("{:020}", rec.seq),
                    };
                    let mut val = serde_json::to_value(&rec).map_err(|e| format!("encode event failed: {e}"))?;
                    if let Some(raw) = lifecycle {
                        val["lifecycle"] = serde_json::from_str(&raw).map_err(|e| format!("decode lifecycle: {e}"))?;
                    }
                    rows_out.push((cursor, val));
                }
            }
            SyncStreamKind::Gaps => {
                let after_seq = after_tie.parse::<i64>().unwrap_or(0);
                let mut stmt = self
                    .conn
                    .prepare(
                        r#"
                        SELECT seq, gap_id, start_ms, end_ms, duration_secs, reason, source
                        FROM collection_gaps
                        WHERE start_ms >= ?1 AND start_ms <= ?2
                          AND seq > ?3
                        ORDER BY seq
                        LIMIT ?4
                        "#,
                    )
                    .map_err(|e| format!("prepare sync gaps failed: {e}"))?;
                let iter = stmt
                    .query_map(params![min_ts, max_ts, after_seq, fetch], map_gap_row)
                    .map_err(|e| format!("query sync gaps failed: {e}"))?;
                for item in iter {
                    let rec = item.map_err(|e| format!("read sync gap failed: {e}"))?;
                    let cursor = SyncCursor {
                        ts_ms: rec.start_ms,
                        tie_key: format!("{:020}", rec.seq),
                    };
                    let val = serde_json::to_value(&rec).map_err(|e| format!("encode gap failed: {e}"))?;
                    rows_out.push((cursor, val));
                }
            }
        }

        let has_more = rows_out.len() > limit;
        if has_more {
            rows_out.truncate(limit);
        }
        let next_cursor = rows_out.last().map(|(c, _)| c.clone());
        let items = rows_out.into_iter().map(|(_, v)| v).collect();
        Ok((items, next_cursor, has_more))
    }
}

fn write_ndjson_line<W: Write>(out: &mut W, frame: &SyncNdjsonFrame) -> Result<(), String> {
    let line = serde_json::to_string(frame).map_err(|e| format!("serialize ndjson frame failed: {e}"))?;
    writeln!(out, "{line}").map_err(|e| format!("write ndjson frame failed: {e}"))?;
    out.flush().map_err(|e| format!("flush ndjson frame failed: {e}"))?;
    Ok(())
}

fn map_host_rollup_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<HostRollupSample> {
    let layer_raw: String = r.get(0)?;
    Ok(HostRollupSample {
        layer: MetricLayer::from_str_code(&layer_raw).unwrap_or(MetricLayer::Rollup1m),
        bucket_start_ms: r.get(1)?,
        bucket_end_ms: r.get(2)?,
        rollup_revision: r.get::<_, i64>(3)?.max(0) as u64,
        sample_count: r.get::<_, i64>(4)?.max(0) as u32,
        expected_count: r.get::<_, i64>(5)?.max(0) as u32,
        coverage_ratio: r.get(6)?,
        cpu_avg_pct: r.get(7)?,
        cpu_min_pct: r.get(8)?,
        cpu_max_pct: r.get(9)?,
        load_1m_avg: r.get(10)?,
        load_1m_max: r.get(11)?,
        mem_used_avg_bytes: r.get::<_, i64>(12)?.max(0) as u64,
        mem_used_min_bytes: r.get::<_, i64>(13)?.max(0) as u64,
        mem_used_max_bytes: r.get::<_, i64>(14)?.max(0) as u64,
        mem_total_bytes: r.get::<_, i64>(15)?.max(0) as u64,
        swap_used_max_bytes: r.get::<_, i64>(16)?.max(0) as u64,
        swap_total_bytes: r.get::<_, i64>(17)?.max(0) as u64,
        disk_root_used_avg_bytes: r.get::<_, i64>(18)?.max(0) as u64,
        disk_root_used_max_bytes: r.get::<_, i64>(19)?.max(0) as u64,
        disk_root_total_bytes: r.get::<_, i64>(20)?.max(0) as u64,
        disk_read_avg_bps: r.get(21)?,
        disk_read_max_bps: r.get(22)?,
        disk_write_avg_bps: r.get(23)?,
        disk_write_max_bps: r.get(24)?,
        net_rx_avg_bps: r.get(25)?,
        net_rx_max_bps: r.get(26)?,
        net_tx_avg_bps: r.get(27)?,
        net_tx_max_bps: r.get(28)?,
        clock_jumped: r.get::<_, i32>(29)? != 0,
        counter_reset: r.get::<_, i32>(30)? != 0,
    })
}

fn map_container_raw_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ContainerSample> {
    let ts: i64 = r.get(0)?;
    Ok(ContainerSample {
        collected_at: cloudlink_core::time::format_rfc3339(ts / 1000),
        collected_at_ms: ts,
        container_id: r.get(1)?,
        sample_id: r.get(2)?,
        cgroup_path: r.get(3)?,
        source: r.get(4)?,
        cpu_usage_pct: r.get(5)?,
        mem_used_bytes: r.get::<_, i64>(6)?.max(0) as u64,
        mem_limit_bytes: r.get::<_, Option<i64>>(7)?.map(|v| v.max(0) as u64),
        oom_kill_count: r.get::<_, i64>(8)?.max(0) as u64,
        io_read_bytes_per_sec: r.get(9)?,
        io_write_bytes_per_sec: r.get(10)?,
        counter_reset: r.get::<_, i32>(11)? != 0,
    })
}

fn map_container_rollup_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ContainerRollupSample> {
    let layer_raw: String = r.get(0)?;
    Ok(ContainerRollupSample {
        layer: MetricLayer::from_str_code(&layer_raw).unwrap_or(MetricLayer::Rollup1m),
        bucket_start_ms: r.get(1)?,
        container_id: r.get(2)?,
        bucket_end_ms: r.get(3)?,
        rollup_revision: r.get::<_, i64>(4)?.max(0) as u64,
        sample_count: r.get::<_, i64>(5)?.max(0) as u32,
        expected_count: r.get::<_, i64>(6)?.max(0) as u32,
        coverage_ratio: r.get(7)?,
        cpu_avg_pct: r.get(8)?,
        cpu_max_pct: r.get(9)?,
        mem_used_avg_bytes: r.get::<_, i64>(10)?.max(0) as u64,
        mem_used_max_bytes: r.get::<_, i64>(11)?.max(0) as u64,
        mem_limit_bytes: r.get::<_, Option<i64>>(12)?.map(|v| v.max(0) as u64),
        oom_kill_delta: r.get::<_, i64>(13)?.max(0) as u64,
    })
}

fn map_service_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ServiceStateRecord> {
    let ts: i64 = r.get(0)?;
    Ok(ServiceStateRecord {
        observed_at: cloudlink_core::time::format_rfc3339(ts / 1000),
        observed_at_ms: ts,
        record_id: r.get(1)?,
        unit_name: r.get(2)?,
        source: r.get(3)?,
        active_state: r.get(4)?,
        sub_state: r.get(5)?,
        load_state: r.get(6)?,
        result: r.get(7)?,
        exec_main_status: r.get(8)?,
        n_restarts: r.get::<_, Option<i64>>(9)?.map(|v| v.max(0) as u32),
        is_checkpoint: r.get::<_, i32>(10)? != 0,
    })
}

fn map_event_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<MonitorEvent> {
    let ts: i64 = r.get(2)?;
    let kind_raw: String = r.get(3)?;
    let sev_raw: String = r.get(4)?;
    Ok(MonitorEvent {
        seq: r.get(0)?,
        event_id: r.get(1)?,
        observed_at: cloudlink_core::time::format_rfc3339(ts / 1000),
        observed_at_ms: ts,
        kind: MonitorEventKind::from_str_code(&kind_raw).unwrap_or(MonitorEventKind::CollectionGap),
        severity: MonitorEventSeverity::from_str_code(&sev_raw).unwrap_or(MonitorEventSeverity::Info),
        subject_type: r.get(5)?,
        subject_id: r.get(6)?,
        source: r.get(7)?,
        summary: r.get(8)?,
        detail: r.get(9)?,
        value: r.get(10)?,
        threshold: r.get(11)?,
        resolved_at_ms: r.get(12)?,
    })
}

fn map_gap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<CollectionGap> {
    Ok(CollectionGap {
        seq: r.get(0)?,
        gap_id: r.get(1)?,
        start_ms: r.get(2)?,
        end_ms: r.get(3)?,
        duration_secs: r.get::<_, i64>(4)?.max(0) as u64,
        reason: r.get(5)?,
        source: r.get(6)?,
    })
}

pub fn disk_usage_bytes(db_path: &Path) -> u64 {
    let base = db_path.as_os_str();
    let mut wal = base.to_os_string();
    wal.push("-wal");
    let mut shm = base.to_os_string();
    shm.push("-shm");
    [db_path.to_path_buf(), PathBuf::from(wal), PathBuf::from(shm)]
        .into_iter()
        .filter_map(|p| fs::symlink_metadata(p).ok().filter(|m| m.is_file()).map(|m| m.len()))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use cloudlink_core::monitor_contract::{ProbeCapabilityAvailability, SyncStreamRequest};

    fn sample(ts_ms: i64, cpu: Option<f64>, mem_used: u64) -> HostSample {
        HostSample {
            schema_version: 1,
            sample_id: format!("boot1:{ts_ms}"),
            source: "probe".to_string(),
            collected_at: cloudlink_core::time::format_rfc3339(ts_ms / 1000),
            collected_at_ms: ts_ms,
            boot_id: "boot1".to_string(),
            uptime_secs: 120,
            cpu_usage_pct: cpu,
            cpu_cores: 4,
            load_1m: 0.25,
            load_5m: 0.2,
            load_15m: 0.15,
            mem_total_bytes: 4_000_000_000,
            mem_used_bytes: mem_used,
            mem_available_bytes: 4_000_000_000 - mem_used,
            swap_total_bytes: 0,
            swap_used_bytes: 0,
            disk_root_total_bytes: 40_000_000_000,
            disk_root_used_bytes: 10_000_000_000,
            disk_read_bytes_per_sec: Some(1024.0),
            disk_write_bytes_per_sec: Some(2048.0),
            net_rx_bytes_per_sec: Some(512.0),
            net_tx_bytes_per_sec: Some(256.0),
            clock_jumped: false,
            counter_reset: false,
            storage_bytes: 4096,
        }
    }

    fn container_sample(ts_ms: i64, cid: &str, mem: u64) -> ContainerSample {
        ContainerSample {
            sample_id: format!("{cid}:{ts_ms}"),
            container_id: cid.into(),
            cgroup_path: format!("/sys/fs/cgroup/system.slice/docker-{cid}.scope"),
            source: "cgroup-v2".into(),
            collected_at: cloudlink_core::time::format_rfc3339(ts_ms / 1000),
            collected_at_ms: ts_ms,
            cpu_usage_pct: Some(5.0),
            mem_used_bytes: mem,
            mem_limit_bytes: Some(512_000_000),
            oom_kill_count: 0,
            io_read_bytes_per_sec: Some(64.0),
            io_write_bytes_per_sec: Some(128.0),
            counter_reset: false,
        }
    }

    fn dummy_caps() -> ProbeCapabilities {
        ProbeCapabilities {
            host_metrics: ProbeCapabilityAvailability::Available,
            cgroup_v2: ProbeCapabilityAvailability::Available,
            systemd_dbus: ProbeCapabilityAvailability::Available,
            docker_events: ProbeCapabilityAvailability::Unavailable,
            listening_sockets: 0,
            running_user: "cloudlink-probe".into(),
            running_uid: 999,
            has_docker_socket_access: false,
        }
    }

    #[test]
    fn round_trips_samples_and_read_only_queries() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("probe.db");
        let mut rw = ProbeStorage::open_rw(&db_path).expect("open rw");
        assert_eq!(rw.schema_version().expect("schema"), PROBE_DB_SCHEMA_VERSION);
        assert_eq!(rw.sample_count().expect("empty"), 0);

        let inserted = rw
            .insert_samples(&[
                sample(1_700_000_000_000, None, 1_000_000_000),
                sample(1_700_000_015_000, Some(12.5), 1_500_000_000),
            ])
            .expect("insert");
        assert_eq!(inserted, 2);
        assert!(rw.db_bytes() > 0);

        let ro = ProbeStorage::open_ro(&db_path).expect("open ro");
        assert_eq!(ro.sample_count().expect("count"), 2);
        let latest = ro.latest_sample().expect("latest").expect("some");
        assert_eq!(latest.collected_at_ms, 1_700_000_015_000);
        assert_eq!(latest.cpu_usage_pct, Some(12.5));

        let delta = ro.query_samples(Some(1_700_000_000_000), 100).expect("delta");
        assert_eq!(delta.len(), 1);
        assert_eq!(delta[0].sample_id, "boot1:1700000015000");
    }

    #[test]
    fn enforces_30d_boundary_shorten_extend_and_budget_eviction_order() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("probe.db");
        let mut rw = ProbeStorage::open_rw(&db_path).expect("open rw");

        let day_ms = 86_400_000i64;
        let t0 = 1_700_000_000_000i64;
        // Write samples spanning day 0, day 20, day 29, and day 31
        let mut host_batch = Vec::new();
        for day in [0, 10, 20, 29, 31] {
            let base = t0 + day * day_ms;
            for step in 0..4 {
                host_batch.push(sample(base + step * 15_000, Some(25.0), 1_200_000_000));
            }
        }
        let mut c_batch = Vec::new();
        for i in 0..400 {
            c_batch.push(container_sample(t0 + 31 * day_ms - i * 15_000, "ctr_alpha", 64_000_000));
            c_batch.push(container_sample(t0 + 31 * day_ms - i * 15_000, "ctr_beta", 96_000_000));
        }
        let ev_day0 = MonitorEvent {
            event_id: "ev-day0".into(),
            seq: 0,
            kind: MonitorEventKind::HostReboot,
            severity: MonitorEventSeverity::Warning,
            subject_type: "host".into(),
            subject_id: "host".into(),
            source: "probe".into(),
            observed_at: cloudlink_core::time::format_rfc3339(t0 / 1000),
            observed_at_ms: t0,
            summary: "day0 reboot".into(),
            detail: None,
            value: None,
            threshold: None,
            resolved_at_ms: None,
        };
        let ev_recent = MonitorEvent {
            event_id: "ev-recent".into(),
            seq: 0,
            kind: MonitorEventKind::HostMemoryHigh,
            severity: MonitorEventSeverity::Critical,
            subject_type: "host".into(),
            subject_id: "host".into(),
            source: "probe".into(),
            observed_at: cloudlink_core::time::format_rfc3339((t0 + 31 * day_ms) / 1000),
            observed_at_ms: t0 + 31 * day_ms,
            summary: "recent mem peak".into(),
            detail: None,
            value: Some(94.0),
            threshold: Some(90.0),
            resolved_at_ms: None,
        };
        rw.commit_telemetry(&host_batch, &c_batch, &[], &[ev_day0, ev_recent], &[])
            .expect("commit");

        // Run maintenance at day 31 under default 30d retention:
        // Day 0 is >30d old -> pruned; Day 10 & 20 stay in 5m; Day 29 stays in 1m + 5m; Day 31 stays in raw + 1m + 5m.
        let now_day31 = t0 + 31 * day_ms + 60_000;
        let stats = rw.run_maintenance(now_day31, 15).expect("maint 30d");
        assert!(stats.host_5m_upserted >= 5);
        let r5 = rw
            .load_host_rollups_range(MetricLayer::Rollup5m, i64::MIN, i64::MAX)
            .unwrap();
        assert!(r5.iter().all(|r| r.bucket_start_ms >= now_day31 - 30 * day_ms));
        assert!(r5.iter().any(|r| r.bucket_start_ms >= t0 + 10 * day_ms));
        let evs = rw.recent_events(20).unwrap();
        assert!(!evs.iter().any(|e| e.event_id == "ev-day0"));
        assert!(evs.iter().any(|e| e.event_id == "ev-recent"));

        // Shorten retention 30d -> 7d: day 10 and day 20 must be pruned immediately!
        rw.set_policy(7, None).unwrap();
        rw.run_maintenance(now_day31, 15).unwrap();
        let r5_short = rw
            .load_host_rollups_range(MetricLayer::Rollup5m, i64::MIN, i64::MAX)
            .unwrap();
        assert!(r5_short.iter().all(|r| r.bucket_start_ms >= now_day31 - 7 * day_ms));

        // Extend retention 7d -> 90d: coverage reports truthful earliest_available_ms (never fabricates pruned days!)
        rw.set_policy(90, None).unwrap();
        let cov = rw.coverage_info().unwrap();
        assert_eq!(cov.retention_days, 90);
        assert!(cov.earliest_available_ms.unwrap() >= now_day31 - 7 * day_ms - 300_000);

        // Tight budget triggers eviction of oldest container fine-grained samples FIRST while keeping recent event!
        // Add enough container raw rows so container data occupies real B-tree pages beyond the base SQLite overhead.
        let mut bulk_containers = Vec::new();
        for i in 0..800i64 {
            let ts = now_day31 - 12 * 3_600_000 + i * 15_000;
            bulk_containers.push(ContainerSample {
                sample_id: format!("c-bulk-{i}"),
                container_id: format!("{i:064x}"),
                cgroup_path: format!("system.slice/docker-{i:064x}.scope"),
                source: "cgroup-v2".into(),
                collected_at: cloudlink_core::time::format_rfc3339(ts / 1000),
                collected_at_ms: ts,
                cpu_usage_pct: Some(15.0),
                mem_used_bytes: 128_000_000,
                mem_limit_bytes: Some(512_000_000),
                oom_kill_count: 0,
                io_read_bytes_per_sec: Some(1024.0),
                io_write_bytes_per_sec: Some(2048.0),
                counter_reset: false,
            });
        }
        rw.commit_telemetry(&[], &bulk_containers, &[], &[], &[])
            .expect("commit bulk containers");
        let current_bytes = rw.db_bytes();
        rw.set_budget_bytes_raw((current_bytes * 60) / 100).unwrap();
        let evict_stats = rw.run_maintenance(now_day31, 15).unwrap();
        assert!(evict_stats.trimmed_by_budget);
        assert!(evict_stats.budget_evicted_rows > 0);
        assert!(
            evict_stats
                .eviction_stages
                .first()
                .is_some_and(|r| r.contains("container")),
            "expected container samples evicted first, got {:?}",
            evict_stats.eviction_stages
        );
        let evs_after = rw.recent_events(20).unwrap();
        assert!(evs_after.iter().any(|e| e.event_id == "ev-recent"));
    }

    #[test]
    fn rollup_sync_replays_changed_buckets_only() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = ProbeStorage::open_rw(&dir.path().join("probe.db")).unwrap();
        let samples: Vec<_> = (0..120).map(|i| sample(i * 15_000, Some(5.0), 123)).collect();
        db.insert_samples(&samples).unwrap();
        db.materialize_rollups(1_800_000, 15).unwrap();
        let (_, after, _) = db
            .read_stream_chunk(SyncStreamKind::Host1m, None, None, None, 100)
            .unwrap();
        let old_rev = db.rollup_revision().unwrap();
        db.insert_samples(&[sample(1_800_000, Some(35.0), 150)]).unwrap();
        db.materialize_rollups(1_800_000, 15).unwrap();
        let req = SyncRequest {
            expected_rollup_revision: Some(old_rev),
            streams: vec![SyncStreamRequest {
                stream: SyncStreamKind::Host1m,
                after,
                from_ms: None,
                to_ms: None,
                limit: None,
            }],
            ..Default::default()
        };
        let mut buf = Vec::new();
        db.write_sync_ndjson(&req, dummy_caps(), &mut buf).unwrap();
        let mut count = 0;
        for line in String::from_utf8(buf).unwrap().lines() {
            match serde_json::from_str(line).unwrap() {
                SyncNdjsonFrame::Meta { reset_streams, .. } => assert!(reset_streams.is_empty()),
                SyncNdjsonFrame::Chunk { items, .. } => count += items.len(),
                _ => {}
            }
        }
        assert!((1..=2).contains(&count));
    }

    #[test]
    fn streams_same_timestamp_multi_records_with_zero_duplicates_or_misses() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("probe.db");
        let mut rw = ProbeStorage::open_rw(&db_path).expect("open rw");
        let ts = 1_700_000_000_000i64;
        // 5 events and 5 containers at the EXACT same millisecond!
        let mut events = Vec::new();
        let mut containers = Vec::new();
        for i in 0..5 {
            events.push(MonitorEvent {
                event_id: format!("ev-same-{i}"),
                seq: 0,
                kind: MonitorEventKind::ServiceRestarted,
                severity: MonitorEventSeverity::Warning,
                subject_type: "service".into(),
                subject_id: format!("svc-{i}.service"),
                source: "systemd-dbus".into(),
                observed_at: cloudlink_core::time::format_rfc3339(ts / 1000),
                observed_at_ms: ts,
                summary: format!("svc-{i} restarted"),
                detail: None,
                value: None,
                threshold: None,
                resolved_at_ms: None,
            });
            containers.push(container_sample(ts, &format!("ctr-{i:02}"), 10_000_000));
        }
        rw.commit_telemetry(&[sample(ts, Some(10.0), 1_000_000_000)], &containers, &[], &events, &[])
            .unwrap();

        let ro = ProbeStorage::open_ro(&db_path).unwrap();
        // Force tiny chunk_size = 2 and simulate stopping after 1 chunk then resuming from cursor!
        let req1 = SyncRequest {
            include_snapshot: true,
            chunk_size: 2,
            expected_db_id: None,
            expected_host_identity: None,
            expected_rollup_revision: None,
            streams: vec![
                SyncStreamRequest {
                    stream: SyncStreamKind::Events,
                    after: None,
                    from_ms: None,
                    to_ms: None,
                    limit: Some(2),
                },
                SyncStreamRequest {
                    stream: SyncStreamKind::ContainerRaw,
                    after: None,
                    from_ms: None,
                    to_ms: None,
                    limit: Some(2),
                },
            ],
        };
        let mut buf1 = Vec::new();
        ro.write_sync_ndjson(&req1, dummy_caps(), &mut buf1).unwrap();
        let frames1: Vec<SyncNdjsonFrame> = String::from_utf8(buf1)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert!(matches!(frames1[0], SyncNdjsonFrame::Meta { .. }));
        assert!(matches!(frames1[1], SyncNdjsonFrame::Snapshot { .. }));

        let mut seen_events = Vec::new();
        let mut seen_ctrs = Vec::new();
        let mut ev_cursor = None;
        let mut ctr_cursor = None;
        for f in frames1 {
            if let SyncNdjsonFrame::Chunk {
                stream,
                next_cursor,
                items,
                ..
            } = f
            {
                match stream {
                    SyncStreamKind::Events => {
                        ev_cursor = next_cursor;
                        for it in items {
                            seen_events.push(serde_json::from_value::<MonitorEvent>(it).unwrap().event_id);
                        }
                    }
                    SyncStreamKind::ContainerRaw => {
                        ctr_cursor = next_cursor;
                        for it in items {
                            seen_ctrs.push(serde_json::from_value::<ContainerSample>(it).unwrap().container_id);
                        }
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(seen_events.len(), 2);
        assert_eq!(seen_ctrs.len(), 2);

        // Resume from cursors to fetch the remaining 3 same-timestamp records!
        let req2 = SyncRequest {
            include_snapshot: false,
            chunk_size: 2,
            expected_db_id: Some(ro.db_id().unwrap()),
            expected_host_identity: Some(ro.host_identity().unwrap()),
            expected_rollup_revision: Some(ro.rollup_revision().unwrap()),
            streams: vec![
                SyncStreamRequest {
                    stream: SyncStreamKind::Events,
                    after: ev_cursor,
                    from_ms: None,
                    to_ms: None,
                    limit: None,
                },
                SyncStreamRequest {
                    stream: SyncStreamKind::ContainerRaw,
                    after: ctr_cursor,
                    from_ms: None,
                    to_ms: None,
                    limit: None,
                },
            ],
        };
        let mut buf2 = Vec::new();
        ro.write_sync_ndjson(&req2, dummy_caps(), &mut buf2).unwrap();
        for line in String::from_utf8(buf2).unwrap().lines() {
            if let SyncNdjsonFrame::Chunk { stream, items, .. } = serde_json::from_str(line).unwrap() {
                match stream {
                    SyncStreamKind::Events => {
                        for it in items {
                            seen_events.push(serde_json::from_value::<MonitorEvent>(it).unwrap().event_id);
                        }
                    }
                    SyncStreamKind::ContainerRaw => {
                        for it in items {
                            seen_ctrs.push(serde_json::from_value::<ContainerSample>(it).unwrap().container_id);
                        }
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(
            seen_events,
            vec!["ev-same-0", "ev-same-1", "ev-same-2", "ev-same-3", "ev-same-4"]
        );
        assert_eq!(seen_ctrs, vec!["ctr-00", "ctr-01", "ctr-02", "ctr-03", "ctr-04"]);
    }
}
