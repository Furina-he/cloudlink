//! P15a / P15b 持续监测探针状态与桌面本地隔离缓存持久化（SQLite v17 + v18）。
//! - 所有缓存表均以 `asset_id` 为复合主键前缀并级联删除，多台服务器严格隔离。
//! - 每次分片同步（数据行写入 + 游标推进）均在同一事务内原子提交，断流续传不重不漏。
//! - 支持按最细可用粒度（raw -> 1m -> 5m）无重叠拼接时间线，并保留峰谷与覆盖率。

use std::collections::HashMap;

use rusqlite::{OptionalExtension, params};

use super::{Db, from_json, to_json};
use crate::error::Result;
use crate::model::monitor::{
    CollectionGap, ContainerRollupSample, ContainerSample, HostRollupSample, HostSample, MetricLayer,
    MonitorCoverageInfo, MonitorEvent, MonitorHistoryQuery, MonitorHistoryResponse, ProbeHealthReport,
    ServerMonitorStatus, ServiceStateRecord, SyncCursor, SyncStreamKind, TieredHostPoint,
};

pub use super::monitor_suite::HEALTH_SUITE_MIGRATION;

/// SQLite v17 迁移：P15a 服务器持续监测探针状态表。
pub const MIGRATION: &str = r#"
CREATE TABLE IF NOT EXISTS server_monitors (
    asset_id TEXT PRIMARY KEY REFERENCES assets (id) ON DELETE CASCADE,
    enabled INTEGER NOT NULL DEFAULT 0,
    state TEXT NOT NULL DEFAULT 'disabled',
    updated_at TEXT NOT NULL,
    json TEXT NOT NULL
);
"#;

/// SQLite v18 迁移：P15b 桌面本地多服务器隔离历史缓存与同步游标表。
pub const HISTORY_MIGRATION: &str = r#"
CREATE TABLE IF NOT EXISTS monitor_sync_state (
    asset_id TEXT PRIMARY KEY REFERENCES assets (id) ON DELETE CASCADE,
    source_db_id TEXT,
    host_identity TEXT,
    rollup_revision INTEGER NOT NULL DEFAULT 0,
    coverage_json TEXT,
    last_synced_at TEXT,
    last_realigned_reason TEXT,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS monitor_sync_cursors (
    asset_id TEXT NOT NULL REFERENCES assets (id) ON DELETE CASCADE,
    stream TEXT NOT NULL,
    last_ts_ms INTEGER NOT NULL,
    last_tie_key TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (asset_id, stream)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS monitor_host_raw (
    asset_id TEXT NOT NULL REFERENCES assets (id) ON DELETE CASCADE,
    collected_at_ms INTEGER NOT NULL,
    sample_id TEXT NOT NULL,
    json TEXT NOT NULL,
    PRIMARY KEY (asset_id, collected_at_ms, sample_id)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS monitor_host_rollups (
    asset_id TEXT NOT NULL REFERENCES assets (id) ON DELETE CASCADE,
    layer TEXT NOT NULL,
    bucket_start_ms INTEGER NOT NULL,
    rollup_revision INTEGER NOT NULL,
    json TEXT NOT NULL,
    PRIMARY KEY (asset_id, layer, bucket_start_ms)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS monitor_container_raw (
    asset_id TEXT NOT NULL REFERENCES assets (id) ON DELETE CASCADE,
    collected_at_ms INTEGER NOT NULL,
    container_id TEXT NOT NULL,
    json TEXT NOT NULL,
    PRIMARY KEY (asset_id, collected_at_ms, container_id)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS monitor_container_rollups (
    asset_id TEXT NOT NULL REFERENCES assets (id) ON DELETE CASCADE,
    layer TEXT NOT NULL,
    bucket_start_ms INTEGER NOT NULL,
    container_id TEXT NOT NULL,
    rollup_revision INTEGER NOT NULL,
    json TEXT NOT NULL,
    PRIMARY KEY (asset_id, layer, bucket_start_ms, container_id)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS monitor_service_states (
    asset_id TEXT NOT NULL REFERENCES assets (id) ON DELETE CASCADE,
    observed_at_ms INTEGER NOT NULL,
    record_id TEXT NOT NULL,
    unit_name TEXT NOT NULL,
    json TEXT NOT NULL,
    PRIMARY KEY (asset_id, observed_at_ms, record_id)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS idx_monitor_service_unit
    ON monitor_service_states (asset_id, unit_name, observed_at_ms);

CREATE TABLE IF NOT EXISTS monitor_events (
    asset_id TEXT NOT NULL REFERENCES assets (id) ON DELETE CASCADE,
    observed_at_ms INTEGER NOT NULL,
    event_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    kind TEXT NOT NULL,
    severity TEXT NOT NULL,
    json TEXT NOT NULL,
    PRIMARY KEY (asset_id, observed_at_ms, event_id)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS idx_monitor_events_seq
    ON monitor_events (asset_id, observed_at_ms, seq);

CREATE TABLE IF NOT EXISTS monitor_gaps (
    asset_id TEXT NOT NULL REFERENCES assets (id) ON DELETE CASCADE,
    start_ms INTEGER NOT NULL,
    end_ms INTEGER NOT NULL,
    gap_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    json TEXT NOT NULL,
    PRIMARY KEY (asset_id, start_ms, gap_id)
) WITHOUT ROWID;
"#;

#[derive(Debug, Clone, Default)]
pub struct MonitorSyncStateRecord {
    pub asset_id: String,
    pub source_db_id: Option<String>,
    pub host_identity: Option<String>,
    pub rollup_revision: u64,
    pub coverage: Option<MonitorCoverageInfo>,
    pub last_synced_at: Option<String>,
    pub last_realigned_reason: Option<String>,
    pub updated_at: String,
}

impl Db {
    pub fn get_server_monitor(&self, asset_id: &str) -> Result<Option<ServerMonitorStatus>> {
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT json FROM server_monitors WHERE asset_id = ?1",
                params![asset_id],
                |row| row.get(0),
            )
            .optional()?;
        raw.map(|s| from_json(&s)).transpose()
    }

    pub fn list_server_monitors(&self) -> Result<Vec<ServerMonitorStatus>> {
        let mut stmt = self
            .conn
            .prepare("SELECT json FROM server_monitors ORDER BY asset_id ASC")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(from_json(&row?)?);
        }
        Ok(out)
    }

    // SSH requests can outlive an edit to the local sharing policy. Never write back the old switch.
    pub fn save_monitor_readback(&self, status: &mut ServerMonitorStatus) -> Result<()> {
        if let Some(latest) = self.get_server_monitor(&status.asset_id)? {
            status.hub_sync_enabled = latest.hub_sync_enabled;
        }
        self.put_server_monitor(status)
    }

    pub fn put_server_monitor(&self, status: &ServerMonitorStatus) -> Result<()> {
        let state = serde_json::to_value(status.state)?
            .as_str()
            .unwrap_or("disabled")
            .to_string();
        self.conn.execute(
            "INSERT OR REPLACE INTO server_monitors(asset_id, enabled, state, updated_at, json) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                status.asset_id,
                i32::from(status.enabled),
                state,
                status.updated_at,
                to_json(status)?
            ],
        )?;
        Ok(())
    }

    pub fn delete_server_monitor(&self, asset_id: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM server_monitors WHERE asset_id = ?1", params![asset_id])?;
        Ok(())
    }

    // ---- P15b 桌面本地历史缓存与同步状态 ----

    pub fn get_monitor_sync_state(&self, asset_id: &str) -> Result<Option<MonitorSyncStateRecord>> {
        type RawState = (
            Option<String>,
            Option<String>,
            i64,
            Option<String>,
            Option<String>,
            Option<String>,
            String,
        );
        let row: Option<RawState> = self
            .conn
            .query_row(
                r#"
                SELECT source_db_id, host_identity, rollup_revision, coverage_json,
                       last_synced_at, last_realigned_reason, updated_at
                FROM monitor_sync_state
                WHERE asset_id = ?1
                "#,
                params![asset_id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                    ))
                },
            )
            .optional()?;
        match row {
            None => Ok(None),
            Some((
                source_db_id,
                host_identity,
                rollup_revision,
                coverage_json,
                last_synced_at,
                last_realigned_reason,
                updated_at,
            )) => {
                let coverage = coverage_json.as_deref().map(from_json).transpose()?;
                Ok(Some(MonitorSyncStateRecord {
                    asset_id: asset_id.to_string(),
                    source_db_id,
                    host_identity,
                    rollup_revision: rollup_revision.max(0) as u64,
                    coverage,
                    last_synced_at,
                    last_realigned_reason,
                    updated_at,
                }))
            }
        }
    }

    pub fn put_monitor_sync_state(&self, state: &MonitorSyncStateRecord) -> Result<()> {
        let coverage_json = state.coverage.as_ref().map(to_json).transpose()?;
        self.conn.execute(
            r#"
            INSERT INTO monitor_sync_state (
                asset_id, source_db_id, host_identity, rollup_revision,
                coverage_json, last_synced_at, last_realigned_reason, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
            ON CONFLICT (asset_id) DO UPDATE SET
                source_db_id = excluded.source_db_id,
                host_identity = excluded.host_identity,
                rollup_revision = excluded.rollup_revision,
                coverage_json = excluded.coverage_json,
                last_synced_at = excluded.last_synced_at,
                last_realigned_reason = excluded.last_realigned_reason,
                updated_at = excluded.updated_at
            "#,
            params![
                state.asset_id,
                state.source_db_id,
                state.host_identity,
                state.rollup_revision as i64,
                coverage_json,
                state.last_synced_at,
                state.last_realigned_reason,
                state.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn list_monitor_sync_cursors(&self, asset_id: &str) -> Result<HashMap<SyncStreamKind, SyncCursor>> {
        let mut stmt = self.conn.prepare(
            "SELECT stream, last_ts_ms, last_tie_key FROM monitor_sync_cursors WHERE asset_id = ?1",
        )?;
        let rows = stmt.query_map(params![asset_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?))
        })?;
        let mut out = HashMap::new();
        for row in rows {
            let (stream_str, ts_ms, tie_key) = row?;
            if let Some(stream) = SyncStreamKind::from_str_code(&stream_str) {
                out.insert(stream, SyncCursor { ts_ms, tie_key });
            }
        }
        Ok(out)
    }

    /// 将已清理的远端状态和本地历史、告警、游标一起提交，失败时保留上次可重试的状态。
    pub fn save_monitor_purge(&self, status: &mut ServerMonitorStatus) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        self.save_monitor_readback(status)?;
        let asset_id = &status.asset_id;
        for sql in [
            "DELETE FROM monitor_sync_cursors WHERE asset_id = ?1",
            "DELETE FROM monitor_host_raw WHERE asset_id = ?1",
            "DELETE FROM monitor_host_rollups WHERE asset_id = ?1",
            "DELETE FROM monitor_container_raw WHERE asset_id = ?1",
            "DELETE FROM monitor_container_rollups WHERE asset_id = ?1",
            "DELETE FROM monitor_service_states WHERE asset_id = ?1",
            "DELETE FROM monitor_service_lifecycle WHERE asset_id = ?1",
            "DELETE FROM monitor_events WHERE asset_id = ?1",
            "DELETE FROM monitor_alerts WHERE asset_id = ?1",
            "DELETE FROM monitor_gaps WHERE asset_id = ?1",
            "DELETE FROM monitor_sync_state WHERE asset_id = ?1",
        ] {
            tx.execute(sql, params![asset_id])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// 针对指定流（例如源库重建全流重置，或 rollup revision 变更仅重置聚合流）原子清空对应表与游标。
    pub fn realign_monitor_cache_streams(
        &self,
        asset_id: &str,
        streams: &[SyncStreamKind],
        reason: Option<&str>,
    ) -> Result<()> {
        if streams.is_empty() {
            return Ok(());
        }
        let tx = self.conn.unchecked_transaction()?;
        for stream in streams {
            match stream {
                SyncStreamKind::HostRaw => {
                    tx.execute("DELETE FROM monitor_host_raw WHERE asset_id = ?1", params![asset_id])?;
                }
                SyncStreamKind::Host1m => {
                    tx.execute(
                        "DELETE FROM monitor_host_rollups WHERE asset_id = ?1 AND layer = '1m'",
                        params![asset_id],
                    )?;
                }
                SyncStreamKind::Host5m => {
                    tx.execute(
                        "DELETE FROM monitor_host_rollups WHERE asset_id = ?1 AND layer = '5m'",
                        params![asset_id],
                    )?;
                }
                SyncStreamKind::ContainerRaw => {
                    tx.execute(
                        "DELETE FROM monitor_container_raw WHERE asset_id = ?1",
                        params![asset_id],
                    )?;
                }
                SyncStreamKind::Container1m => {
                    tx.execute(
                        "DELETE FROM monitor_container_rollups WHERE asset_id = ?1 AND layer = '1m'",
                        params![asset_id],
                    )?;
                }
                SyncStreamKind::Container5m => {
                    tx.execute(
                        "DELETE FROM monitor_container_rollups WHERE asset_id = ?1 AND layer = '5m'",
                        params![asset_id],
                    )?;
                }
                SyncStreamKind::ServiceState => {
                    tx.execute(
                        "DELETE FROM monitor_service_states WHERE asset_id = ?1",
                        params![asset_id],
                    )?;
                }
                SyncStreamKind::Events => {
                    tx.execute("DELETE FROM monitor_service_lifecycle WHERE asset_id = ?1", [asset_id])?;
                    tx.execute("DELETE FROM monitor_alerts WHERE asset_id = ?1", [asset_id])?;
                    tx.execute("DELETE FROM monitor_events WHERE asset_id = ?1", params![asset_id])?;
                }
                SyncStreamKind::Gaps => {
                    tx.execute("DELETE FROM monitor_gaps WHERE asset_id = ?1", params![asset_id])?;
                }
            }
            tx.execute(
                "DELETE FROM monitor_sync_cursors WHERE asset_id = ?1 AND stream = ?2",
                params![asset_id, stream.as_str()],
            )?;
        }
        if let Some(reason_str) = reason {
            let now = crate::time::now_rfc3339();
            tx.execute(
                "UPDATE monitor_sync_state SET last_realigned_reason = ?2, updated_at = ?3 WHERE asset_id = ?1",
                params![asset_id, reason_str, now],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// 当远端因保留期缩短或空间预算裁切掉旧历史时，同步裁切桌面本地缓存中早于远端有效起点的旧行，
    /// 保持两端真实可回溯范围一致。
    pub fn trim_monitor_cache_to_coverage(&self, asset_id: &str, coverage: &MonitorCoverageInfo) -> Result<usize> {
        let tx = self.conn.unchecked_transaction()?;
        let mut removed = 0usize;

        if let Some(raw_start) = coverage.host_raw_start_ms {
            removed += tx.execute(
                "DELETE FROM monitor_host_raw WHERE asset_id = ?1 AND collected_at_ms < ?2",
                params![asset_id, raw_start],
            )?;
        }
        if let Some(h1_start) = coverage.host_1m_start_ms {
            removed += tx.execute(
                "DELETE FROM monitor_host_rollups WHERE asset_id = ?1 AND layer = '1m' AND bucket_start_ms < ?2",
                params![asset_id, h1_start],
            )?;
        }
        if let Some(h5_start) = coverage.host_5m_start_ms {
            removed += tx.execute(
                "DELETE FROM monitor_host_rollups WHERE asset_id = ?1 AND layer = '5m' AND bucket_start_ms < ?2",
                params![asset_id, h5_start],
            )?;
        }
        if let Some(ctr_start) = coverage.container_start_ms {
            removed += tx.execute(
                "DELETE FROM monitor_container_raw WHERE asset_id = ?1 AND collected_at_ms < ?2",
                params![asset_id, ctr_start],
            )?;
            removed += tx.execute(
                "DELETE FROM monitor_container_rollups WHERE asset_id = ?1 AND bucket_start_ms < ?2",
                params![asset_id, ctr_start],
            )?;
        }
        if let Some(ev_start) = coverage.events_start_ms {
            tx.execute("DELETE FROM monitor_service_lifecycle WHERE asset_id=?1 AND observed_at_ms < ?2", params![asset_id,ev_start])?;
            tx.execute("DELETE FROM monitor_alerts WHERE asset_id=?1 AND observed_at_ms < ?2", params![asset_id,ev_start])?;
            removed += tx.execute(
                "DELETE FROM monitor_events WHERE asset_id = ?1 AND observed_at_ms < ?2",
                params![asset_id, ev_start],
            )?;
        }
        if let Some(earliest) = coverage.earliest_available_ms {
            removed += tx.execute(
                "DELETE FROM monitor_gaps WHERE asset_id = ?1 AND end_ms < ?2",
                params![asset_id, earliest],
            )?;
            removed += tx.execute(
                "DELETE FROM monitor_service_states WHERE asset_id = ?1 AND observed_at_ms < ?2",
                params![asset_id, earliest],
            )?;
            if coverage.host_5m_start_ms.is_none() {
                removed += tx.execute(
                    "DELETE FROM monitor_host_rollups WHERE asset_id = ?1 AND layer = '5m' AND bucket_start_ms < ?2",
                    params![asset_id, earliest],
                )?;
            }
            if coverage.host_1m_start_ms.is_none() {
                removed += tx.execute(
                    "DELETE FROM monitor_host_rollups WHERE asset_id = ?1 AND layer = '1m' AND bucket_start_ms < ?2",
                    params![asset_id, earliest],
                )?;
            }
        }
        tx.commit()?;
        Ok(removed)
    }

    /// 收到 NDJSON `Snapshot` 帧后立即原子写入最新样本、近期事件、活跃服务与容器快照，
    /// 不推进历史回补游标，保证首屏秒开独立于全量历史回补且不遗漏中间历史。
    pub fn apply_monitor_sync_snapshot(
        &self,
        asset_id: &str,
        report: &ProbeHealthReport,
        recent_events: &[MonitorEvent],
        active_services: &[ServiceStateRecord],
        active_containers: &[ContainerSample],
    ) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        if let Some(sample) = &report.latest_sample {
            tx.execute(
                "INSERT OR IGNORE INTO monitor_host_raw(asset_id, collected_at_ms, sample_id, json) VALUES (?1, ?2, ?3, ?4)",
                params![asset_id, sample.collected_at_ms, sample.sample_id, to_json(sample)?],
            )?;
        }
        for ev in recent_events {
            tx.execute(
                "INSERT OR IGNORE INTO monitor_events(asset_id, observed_at_ms, event_id, seq, kind, severity, json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    asset_id,
                    ev.observed_at_ms,
                    ev.event_id,
                    ev.seq,
                    ev.kind.as_str(),
                    ev.severity.as_str(),
                    to_json(ev)?
                ],
            )?;
        }
        for svc in active_services {
            tx.execute(
                "INSERT OR REPLACE INTO monitor_service_states(asset_id, observed_at_ms, record_id, unit_name, json) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![asset_id, svc.observed_at_ms, svc.record_id, svc.unit_name, to_json(svc)?],
            )?;
        }
        for ctr in active_containers {
            tx.execute(
                "INSERT OR REPLACE INTO monitor_container_raw(asset_id, collected_at_ms, container_id, json) VALUES (?1, ?2, ?3, ?4)",
                params![asset_id, ctr.collected_at_ms, ctr.container_id, to_json(ctr)?],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// 原子提交单个 NDJSON `Chunk` 分片：写入全部记录（幂等去重）并在同一事务内推进该流游标。
    pub fn apply_monitor_sync_chunk(
        &self,
        asset_id: &str,
        stream: SyncStreamKind,
        items: &[serde_json::Value],
        next_cursor: Option<&SyncCursor>,
    ) -> Result<usize> {
        let tx = self.conn.unchecked_transaction()?;
        let mut applied = 0usize;

        match stream {
            SyncStreamKind::HostRaw => {
                let mut stmt = tx.prepare_cached(
                    "INSERT OR IGNORE INTO monitor_host_raw(asset_id, collected_at_ms, sample_id, json) VALUES (?1, ?2, ?3, ?4)",
                )?;
                for val in items {
                    let item: HostSample = serde_json::from_value(val.clone())?;
                    stmt.execute(params![
                        asset_id,
                        item.collected_at_ms,
                        item.sample_id,
                        to_json(&item)?
                    ])?;
                    applied += 1;
                }
            }
            SyncStreamKind::Host1m | SyncStreamKind::Host5m => {
                let mut stmt = tx.prepare_cached(
                    "INSERT INTO monitor_host_rollups(asset_id, layer, bucket_start_ms, rollup_revision, json) VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(asset_id, layer, bucket_start_ms) DO UPDATE SET rollup_revision=excluded.rollup_revision, json=excluded.json, delivered=0
                     WHERE monitor_host_rollups.json <> excluded.json",
                )?;
                for val in items {
                    let item: HostRollupSample = serde_json::from_value(val.clone())?;
                    stmt.execute(params![
                        asset_id,
                        item.layer.as_str(),
                        item.bucket_start_ms,
                        item.rollup_revision as i64,
                        to_json(&item)?
                    ])?;
                    applied += 1;
                }
            }
            SyncStreamKind::ContainerRaw => {
                let mut stmt = tx.prepare_cached(
                    "INSERT OR REPLACE INTO monitor_container_raw(asset_id, collected_at_ms, container_id, json) VALUES (?1, ?2, ?3, ?4)",
                )?;
                for val in items {
                    let item: ContainerSample = serde_json::from_value(val.clone())?;
                    stmt.execute(params![
                        asset_id,
                        item.collected_at_ms,
                        item.container_id,
                        to_json(&item)?
                    ])?;
                    applied += 1;
                }
            }
            SyncStreamKind::Container1m | SyncStreamKind::Container5m => {
                let mut stmt = tx.prepare_cached(
                    "INSERT OR REPLACE INTO monitor_container_rollups(asset_id, layer, bucket_start_ms, container_id, rollup_revision, json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )?;
                for val in items {
                    let item: ContainerRollupSample = serde_json::from_value(val.clone())?;
                    stmt.execute(params![
                        asset_id,
                        item.layer.as_str(),
                        item.bucket_start_ms,
                        item.container_id,
                        item.rollup_revision as i64,
                        to_json(&item)?
                    ])?;
                    applied += 1;
                }
            }
            SyncStreamKind::ServiceState => {
                let mut stmt = tx.prepare_cached(
                    "INSERT OR REPLACE INTO monitor_service_states(asset_id, observed_at_ms, record_id, unit_name, json) VALUES (?1, ?2, ?3, ?4, ?5)",
                )?;
                for val in items {
                    let item: ServiceStateRecord = serde_json::from_value(val.clone())?;
                    stmt.execute(params![
                        asset_id,
                        item.observed_at_ms,
                        item.record_id,
                        item.unit_name,
                        to_json(&item)?
                    ])?;
                    applied += 1;
                }
            }
            SyncStreamKind::Events => {
                let mut stmt = tx.prepare_cached(
                    "INSERT OR IGNORE INTO monitor_events(asset_id, observed_at_ms, event_id, seq, kind, severity, json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                )?;
                for val in items {
                    let item: MonitorEvent = serde_json::from_value(val.clone())?;
                    if let Some(raw) = val.get("lifecycle") {
                        let event: crate::model::monitor::ContainerLifecycleEvent = serde_json::from_value(raw.clone())?;
                        if item.event_id != format!("ev:{}", event.event_id) || item.observed_at_ms != event.observed_at_ms || event.container_id.len() != 64 {
                            return Err(crate::error::AppError::internal("invalid container event"));
                        }
                        self.write_container_lifecycle_events(asset_id, &[event])?;
                    }
                    stmt.execute(params![
                        asset_id,
                        item.observed_at_ms,
                        item.event_id,
                        item.seq,
                        item.kind.as_str(),
                        item.severity.as_str(),
                        to_json(&item)?
                    ])?;
                    applied += 1;
                }
            }
            SyncStreamKind::Gaps => {
                let mut stmt = tx.prepare_cached(
                    "INSERT OR IGNORE INTO monitor_gaps(asset_id, start_ms, end_ms, gap_id, seq, json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )?;
                for val in items {
                    let item: CollectionGap = serde_json::from_value(val.clone())?;
                    stmt.execute(params![
                        asset_id,
                        item.start_ms,
                        item.end_ms,
                        item.gap_id,
                        item.seq,
                        to_json(&item)?
                    ])?;
                    applied += 1;
                }
            }
        }

        if let Some(cursor) = next_cursor {
            let now = crate::time::now_rfc3339();
            tx.execute(
                r#"
                INSERT INTO monitor_sync_cursors(asset_id, stream, last_ts_ms, last_tie_key, updated_at)
                VALUES (?1, ?2, ?3, ?4, ?5)
                ON CONFLICT (asset_id, stream) DO UPDATE SET
                    last_ts_ms = excluded.last_ts_ms,
                    last_tie_key = excluded.last_tie_key,
                    updated_at = excluded.updated_at
                "#,
                params![asset_id, stream.as_str(), cursor.ts_ms, cursor.tie_key, now],
            )?;
        }

        tx.commit()?;
        Ok(applied)
    }

    /// 直接从桌面本地隔离缓存读取分层主机时间线、容器、服务、事件与采样缺口（零 SSH 往返）。
    pub fn query_monitor_history(&self, query: &MonitorHistoryQuery) -> Result<MonitorHistoryResponse> {
        let from_ms = query.from_ms;
        let to_ms = query.to_ms.max(from_ms);
        let sync_state = self.get_monitor_sync_state(&query.asset_id)?;

        let host_raw = self.load_cached_host_raw(&query.asset_id, from_ms, to_ms)?;
        let host_1m = self.load_cached_host_rollups(&query.asset_id, MetricLayer::Rollup1m, from_ms, to_ms)?;
        let host_5m = self.load_cached_host_rollups(&query.asset_id, MetricLayer::Rollup5m, from_ms, to_ms)?;
        let host_series = stitch_tiered_host_series(from_ms, to_ms, &host_raw, &host_1m, &host_5m);

        // A raw point covers one sampling interval. Clip overlaps, partial buckets and window edges.
        let mut covered_ms = 0.0;
        let mut next_ms = from_ms;
        for point in &host_series {
            let start = next_ms.max(point.bucket_start_ms);
            let end = if point.layer == MetricLayer::Raw {
                point.bucket_start_ms.saturating_add(crate::monitor_contract::PROBE_DEFAULT_INTERVAL_SECS as i64 * 1000)
            } else { point.bucket_end_ms }.min(to_ms);
            if end > start {
                covered_ms += (end - start) as f64 * point.coverage_ratio.clamp(0.0, 1.0);
                next_ms = end;
            }
        }
        let overall_coverage_ratio = (covered_ms / to_ms.saturating_sub(from_ms).max(1) as f64).clamp(0.0, 1.0);

        let containers = if query.include_containers {
            self.load_cached_containers(&query.asset_id, from_ms, to_ms)?
        } else {
            Vec::new()
        };

        let services = if query.include_services {
            self.load_cached_services(&query.asset_id, from_ms, to_ms)?
        } else {
            Vec::new()
        };

        let (events, gaps) = if query.include_events {
            (
                self.load_cached_events(&query.asset_id, from_ms, to_ms)?,
                self.load_cached_gaps(&query.asset_id, from_ms, to_ms)?,
            )
        } else {
            (Vec::new(), Vec::new())
        };

        Ok(MonitorHistoryResponse {
            asset_id: query.asset_id.clone(),
            from_ms,
            to_ms,
            source_cache_updated_at: sync_state.as_ref().and_then(|s| s.last_synced_at.clone()),
            coverage: sync_state.and_then(|s| s.coverage),
            host_series,
            containers,
            services,
            events,
            gaps,
            overall_coverage_ratio,
        })
    }

    fn load_cached_host_raw(&self, asset_id: &str, from_ms: i64, to_ms: i64) -> Result<Vec<HostSample>> {
        let mut stmt = self.conn.prepare(
            "SELECT json FROM monitor_host_raw WHERE asset_id = ?1 AND collected_at_ms >= ?2 AND collected_at_ms <= ?3 ORDER BY collected_at_ms ASC, sample_id ASC",
        )?;
        let rows = stmt.query_map(params![asset_id, from_ms, to_ms], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(from_json(&r?)?);
        }
        Ok(out)
    }

    fn load_cached_host_rollups(
        &self,
        asset_id: &str,
        layer: MetricLayer,
        from_ms: i64,
        to_ms: i64,
    ) -> Result<Vec<HostRollupSample>> {
        let mut stmt = self.conn.prepare(
            "SELECT json FROM monitor_host_rollups WHERE asset_id = ?1 AND layer = ?2 AND bucket_start_ms >= ?3 AND bucket_start_ms <= ?4 ORDER BY bucket_start_ms ASC",
        )?;
        let width = if layer == MetricLayer::Rollup1m { 60_000 } else { 300_000 };
        let rows = stmt.query_map(params![asset_id, layer.as_str(), from_ms.saturating_sub(width - 1), to_ms], |r| {
            r.get::<_, String>(0)
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(from_json(&r?)?);
        }
        Ok(out)
    }

    fn load_cached_containers(
        &self,
        asset_id: &str,
        from_ms: i64,
        to_ms: i64,
    ) -> Result<Vec<ContainerRollupSample>> {
        let span_ms = to_ms.saturating_sub(from_ms);
        let preferred_layer = if span_ms > 7 * 86_400_000 {
            MetricLayer::Rollup5m
        } else {
            MetricLayer::Rollup1m
        };
        let mut out = self.load_cached_container_rollups(asset_id, preferred_layer, from_ms, to_ms)?;
        if out.is_empty() {
            let fallback = if preferred_layer == MetricLayer::Rollup5m {
                MetricLayer::Rollup1m
            } else {
                MetricLayer::Rollup5m
            };
            out = self.load_cached_container_rollups(asset_id, fallback, from_ms, to_ms)?;
        }
        if out.is_empty() {
            // Fall back to raw container samples projected into single-sample rollups.
            let mut stmt = self.conn.prepare(
                "SELECT json FROM monitor_container_raw WHERE asset_id = ?1 AND collected_at_ms >= ?2 AND collected_at_ms <= ?3 ORDER BY collected_at_ms ASC, container_id ASC",
            )?;
            let rows = stmt.query_map(params![asset_id, from_ms, to_ms], |r| r.get::<_, String>(0))?;
            for r in rows {
                let raw: ContainerSample = from_json(&r?)?;
                out.push(ContainerRollupSample {
                    layer: MetricLayer::Raw,
                    container_id: raw.container_id,
                    bucket_start_ms: raw.collected_at_ms,
                    bucket_end_ms: raw.collected_at_ms,
                    rollup_revision: 0,
                    sample_count: 1,
                    expected_count: 1,
                    coverage_ratio: 1.0,
                    cpu_avg_pct: raw.cpu_usage_pct,
                    cpu_max_pct: raw.cpu_usage_pct,
                    mem_used_avg_bytes: raw.mem_used_bytes,
                    mem_used_max_bytes: raw.mem_used_bytes,
                    mem_limit_bytes: raw.mem_limit_bytes,
                    oom_kill_delta: 0,
                });
            }
        }
        Ok(out)
    }

    fn load_cached_container_rollups(
        &self,
        asset_id: &str,
        layer: MetricLayer,
        from_ms: i64,
        to_ms: i64,
    ) -> Result<Vec<ContainerRollupSample>> {
        let mut stmt = self.conn.prepare(
            "SELECT json FROM monitor_container_rollups WHERE asset_id = ?1 AND layer = ?2 AND bucket_start_ms >= ?3 AND bucket_start_ms <= ?4 ORDER BY bucket_start_ms ASC, container_id ASC",
        )?;
        let rows = stmt.query_map(params![asset_id, layer.as_str(), from_ms, to_ms], |r| {
            r.get::<_, String>(0)
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(from_json(&r?)?);
        }
        Ok(out)
    }

    fn load_cached_services(
        &self,
        asset_id: &str,
        from_ms: i64,
        to_ms: i64,
    ) -> Result<Vec<ServiceStateRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT json FROM monitor_service_states WHERE asset_id = ?1 AND observed_at_ms >= ?2 AND observed_at_ms <= ?3 ORDER BY observed_at_ms ASC, record_id ASC",
        )?;
        let rows = stmt.query_map(params![asset_id, from_ms, to_ms], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(from_json(&r?)?);
        }
        Ok(out)
    }

    fn load_cached_events(&self, asset_id: &str, from_ms: i64, to_ms: i64) -> Result<Vec<MonitorEvent>> {
        let mut stmt = self.conn.prepare(
            "SELECT json FROM monitor_events WHERE asset_id = ?1 AND observed_at_ms >= ?2 AND observed_at_ms <= ?3 ORDER BY observed_at_ms ASC, seq ASC, event_id ASC",
        )?;
        let rows = stmt.query_map(params![asset_id, from_ms, to_ms], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(from_json(&r?)?);
        }
        Ok(out)
    }

    fn load_cached_gaps(&self, asset_id: &str, from_ms: i64, to_ms: i64) -> Result<Vec<CollectionGap>> {
        let mut stmt = self.conn.prepare(
            "SELECT json FROM monitor_gaps WHERE asset_id = ?1 AND end_ms >= ?2 AND start_ms <= ?3 ORDER BY start_ms ASC, seq ASC, gap_id ASC",
        )?;
        let rows = stmt.query_map(params![asset_id, from_ms, to_ms], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(from_json(&r?)?);
        }
        Ok(out)
    }
}

fn raw_to_point(s: &HostSample) -> TieredHostPoint {
    TieredHostPoint {
        layer: MetricLayer::Raw,
        bucket_start_ms: s.collected_at_ms,
        bucket_end_ms: s.collected_at_ms,
        cpu_avg_pct: s.cpu_usage_pct,
        cpu_min_pct: s.cpu_usage_pct,
        cpu_max_pct: s.cpu_usage_pct,
        mem_used_avg_bytes: s.mem_used_bytes,
        mem_used_min_bytes: s.mem_used_bytes,
        mem_used_max_bytes: s.mem_used_bytes,
        mem_total_bytes: s.mem_total_bytes,
        swap_used_max_bytes: s.swap_used_bytes,
        disk_root_used_max_bytes: s.disk_root_used_bytes,
        disk_root_total_bytes: s.disk_root_total_bytes,
        load_1m_avg: s.load_1m,
        load_1m_max: s.load_1m,
        disk_read_avg_bps: s.disk_read_bytes_per_sec,
        disk_write_avg_bps: s.disk_write_bytes_per_sec,
        net_rx_avg_bps: s.net_rx_bytes_per_sec,
        net_tx_avg_bps: s.net_tx_bytes_per_sec,
        sample_count: 1,
        coverage_ratio: 1.0,
        source: s.source.clone(),
        clock_jumped: s.clock_jumped,
        counter_reset: s.counter_reset,
    }
}

fn rollup_to_point(r: &HostRollupSample) -> TieredHostPoint {
    TieredHostPoint {
        layer: r.layer,
        bucket_start_ms: r.bucket_start_ms,
        bucket_end_ms: r.bucket_end_ms,
        cpu_avg_pct: r.cpu_avg_pct,
        cpu_min_pct: r.cpu_min_pct,
        cpu_max_pct: r.cpu_max_pct,
        mem_used_avg_bytes: r.mem_used_avg_bytes,
        mem_used_min_bytes: r.mem_used_min_bytes,
        mem_used_max_bytes: r.mem_used_max_bytes,
        mem_total_bytes: r.mem_total_bytes,
        swap_used_max_bytes: r.swap_used_max_bytes,
        disk_root_used_max_bytes: r.disk_root_used_max_bytes,
        disk_root_total_bytes: r.disk_root_total_bytes,
        load_1m_avg: r.load_1m_avg,
        load_1m_max: r.load_1m_max,
        disk_read_avg_bps: r.disk_read_avg_bps,
        disk_write_avg_bps: r.disk_write_avg_bps,
        net_rx_avg_bps: r.net_rx_avg_bps,
        net_tx_avg_bps: r.net_tx_avg_bps,
        sample_count: r.sample_count,
        coverage_ratio: r.coverage_ratio,
        source: "probe".to_string(),
        clock_jumped: r.clock_jumped,
        counter_reset: r.counter_reset,
    }
}

/// 按窗口跨度与可用分层无重叠拼接最细时间线：
/// - `<= 48h` 优先使用 `raw`，在 `raw` 起点之前无缝回落到 `1m`，再之前回落到 `5m`；
/// - `<= 7d` 优先使用 `1m`，在 `1m` 之前回落到 `5m`，在 `1m` 之后拼接最新未封桶 `raw`；
/// - `> 7d` 优先使用 `5m`，在 `5m` 之后无缝拼接 `1m` 与最新 `raw`。
fn stitch_tiered_host_series(
    from_ms: i64,
    to_ms: i64,
    raw: &[HostSample],
    m1: &[HostRollupSample],
    m5: &[HostRollupSample],
) -> Vec<TieredHostPoint> {
    let span_ms = to_ms.saturating_sub(from_ms);
    let mut points = Vec::new();

    if span_ms <= 48 * 3_600_000 {
        let raw_start = raw.first().map(|s| s.collected_at_ms);
        let m1_cutoff = raw_start.unwrap_or(i64::MAX);
        let m1_filtered: Vec<&HostRollupSample> = m1
            .iter()
            .filter(|r| r.bucket_end_ms <= m1_cutoff)
            .collect();
        let m5_cutoff = m1_filtered
            .first()
            .map(|r| r.bucket_start_ms)
            .or(raw_start)
            .unwrap_or(i64::MAX);

        for r in m5.iter().filter(|r| r.bucket_end_ms <= m5_cutoff) {
            points.push(rollup_to_point(r));
        }
        for r in m1_filtered {
            points.push(rollup_to_point(r));
        }
        for s in raw {
            points.push(raw_to_point(s));
        }
    } else if span_ms <= 7 * 86_400_000 {
        let m1_start = m1.first().map(|r| r.bucket_start_ms);
        let m1_end = m1.last().map(|r| r.bucket_end_ms);
        let m5_cutoff = m1_start.unwrap_or_else(|| raw.first().map(|s| s.collected_at_ms).unwrap_or(i64::MAX));
        for r in m5.iter().filter(|r| r.bucket_end_ms <= m5_cutoff) {
            points.push(rollup_to_point(r));
        }
        for r in m1 {
            points.push(rollup_to_point(r));
        }
        let raw_after = m1_end
            .or_else(|| m5.last().map(|r| r.bucket_end_ms))
            .unwrap_or(i64::MIN);
        for s in raw.iter().filter(|s| s.collected_at_ms >= raw_after) {
            points.push(raw_to_point(s));
        }
    } else {
        let m5_end = m5.last().map(|r| r.bucket_end_ms);
        for r in m5 {
            points.push(rollup_to_point(r));
        }
        let m1_after = m5_end.unwrap_or(i64::MIN);
        let m1_tail: Vec<&HostRollupSample> = m1
            .iter()
            .filter(|r| r.bucket_start_ms >= m1_after)
            .collect();
        let m1_tail_end = m1_tail.last().map(|r| r.bucket_end_ms).or(m5_end);
        for r in m1_tail {
            points.push(rollup_to_point(r));
        }
        let raw_after = m1_tail_end.unwrap_or(i64::MIN);
        for s in raw.iter().filter(|s| s.collected_at_ms >= raw_after) {
            points.push(raw_to_point(s));
        }
    }

    points.sort_by_key(|p| (p.bucket_start_ms, p.bucket_end_ms));
    points
}
