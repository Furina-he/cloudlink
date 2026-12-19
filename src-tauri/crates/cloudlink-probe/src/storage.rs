//! SQLite WAL persistence for `cloudlink-probe` (PRD §8.9).
//! Readback subcommands (`snapshot`, `health`, `query`) open with read-only / `query_only` safety.

use std::fs;
use std::path::{Path, PathBuf};

use cloudlink_core::monitor_contract::HostSample;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

pub const PROBE_DB_SCHEMA_VERSION: u32 = 1;

pub struct ProbeStorage {
    conn: Connection,
    db_path: PathBuf,
}

impl ProbeStorage {
    pub fn open_rw(db_path: &Path) -> Result<Self, String> {
        if let Some(parent) = db_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|e| format!("create db parent failed: {e}"))?;
        }
        let conn = Connection::open(db_path).map_err(|e| format!("open sqlite failed: {e}"))?;
        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA busy_timeout = 5000;
            PRAGMA foreign_keys = ON;
            CREATE TABLE IF NOT EXISTS meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            ) WITHOUT ROWID;
            CREATE TABLE IF NOT EXISTS host_samples (
                collected_at_ms INTEGER PRIMARY KEY,
                sample_id TEXT NOT NULL UNIQUE,
                json TEXT NOT NULL
            ) WITHOUT ROWID;
            "#,
        )
        .map_err(|e| format!("init probe schema failed: {e}"))?;
        conn.execute(
            "INSERT OR REPLACE INTO meta(key, value) VALUES ('schema_version', ?1)",
            params![PROBE_DB_SCHEMA_VERSION.to_string()],
        )
        .map_err(|e| format!("write schema_version failed: {e}"))?;
        conn.execute(
            "INSERT OR IGNORE INTO meta(key, value) VALUES ('created_at', ?1)",
            params![cloudlink_core::time::now_rfc3339()],
        )
        .map_err(|e| format!("write created_at failed: {e}"))?;
        conn.execute(
            "INSERT OR REPLACE INTO meta(key, value) VALUES ('probe_version', ?1)",
            params![env!("CARGO_PKG_VERSION")],
        )
        .map_err(|e| format!("write probe_version failed: {e}"))?;
        Ok(Self {
            conn,
            db_path: db_path.to_path_buf(),
        })
    }

    /// Opens the probe SQLite database strictly for reading.
    /// When WAL `-shm` exists and is writable by the caller, opens normally; otherwise falls back to
    /// SQLite immutable URI if needed while always enforcing `PRAGMA query_only = ON`.
    pub fn open_ro(db_path: &Path) -> Result<Self, String> {
        if !db_path.is_file() {
            return Err("probe database not found".to_string());
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = match Connection::open_with_flags(db_path, flags) {
            Ok(c) => c,
            Err(_) => {
                // Retry read-only without mutating WAL if caller only has read access to parent dir.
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

    pub fn insert_samples(&mut self, samples: &[HostSample]) -> Result<usize, String> {
        if samples.is_empty() {
            return Ok(0);
        }
        let tx = self
            .conn
            .transaction()
            .map_err(|e| format!("begin tx failed: {e}"))?;
        let mut inserted = 0usize;
        {
            let mut stmt = tx
                .prepare_cached(
                    "INSERT OR REPLACE INTO host_samples(collected_at_ms, sample_id, json) VALUES (?1, ?2, ?3)",
                )
                .map_err(|e| format!("prepare insert failed: {e}"))?;
            for sample in samples {
                let json = serde_json::to_string(sample).map_err(|e| format!("serialize sample failed: {e}"))?;
                stmt.execute(params![sample.collected_at_ms, sample.sample_id, json])
                    .map_err(|e| format!("insert sample failed: {e}"))?;
                inserted += 1;
            }
        }
        tx.commit().map_err(|e| format!("commit tx failed: {e}"))?;
        let _ = self.conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);");
        Ok(inserted)
    }

    pub fn schema_version(&self) -> Result<u32, String> {
        let raw: Option<String> = self
            .conn
            .query_row("SELECT value FROM meta WHERE key = 'schema_version'", [], |row| {
                row.get(0)
            })
            .optional()
            .map_err(|e| format!("query schema_version failed: {e}"))?;
        Ok(raw.and_then(|v| v.parse::<u32>().ok()).unwrap_or(0))
    }

    pub fn sample_count(&self) -> Result<u64, String> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM host_samples", [], |row| row.get(0))
            .map_err(|e| format!("count samples failed: {e}"))?;
        Ok(count.max(0) as u64)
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
                .prepare("SELECT json FROM host_samples WHERE collected_at_ms > ?1 ORDER BY collected_at_ms ASC LIMIT ?2")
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

    pub fn db_bytes(&self) -> u64 {
        disk_usage_bytes(&self.db_path)
    }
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

    fn sample(ts_ms: i64, cpu: Option<f64>) -> HostSample {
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
            mem_used_bytes: 1_000_000_000,
            mem_available_bytes: 3_000_000_000,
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

    #[test]
    fn round_trips_samples_and_read_only_queries() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("probe.db");
        let mut rw = ProbeStorage::open_rw(&db_path).expect("open rw");
        assert_eq!(rw.schema_version().expect("schema"), PROBE_DB_SCHEMA_VERSION);
        assert_eq!(rw.sample_count().expect("empty"), 0);

        let inserted = rw
            .insert_samples(&[sample(1_700_000_000_000, None), sample(1_700_000_015_000, Some(12.5))])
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
}
