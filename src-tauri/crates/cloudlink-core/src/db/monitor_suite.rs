//! SQLite v19 迁移与 P15c–P15g 持久化：
//! - `monitor_alerts` & `monitor_alert_prefs`（P15c 异常去重、冷却合并、离线补传汇总与 Windows 通知记录）
//! - `monitor_watched_services` & `monitor_service_lifecycle`（P15d 关注服务与受限 Docker 生命周期事件）
//! - `monitor_endpoints` & `monitor_endpoint_checks`（P15e 网站与接口检查配置及多位置历史）
//! - `monitor_cloud_links`（P15g 用户显式确认的 VPS ↔ 云实例去重关联）
//! - `monitor_hub_sync_state`（P15f 可选 Hub 增量同步游标与待补传状态）

use rusqlite::{OptionalExtension, params};

use super::{Db, from_json, to_json};
use crate::error::Result;
use crate::model::monitor::{
    CollectionGap, ContainerLifecycleEvent, EndpointCheckResult, HostRollupSample, HostSample, MonitorAlert,
    MonitorAlertPrefs, MonitorCloudLink, MonitorEndpoint, MonitorEvent, MonitorHubSyncConfig, ServerMonitorStatus,
    WatchedServiceEntry, WatchedServiceKind,
};

const KEY_MONITOR_ALERT_PREFS: &str = "monitor_alert_prefs";

pub const HEALTH_SUITE_MIGRATION: &str = r#"
CREATE TABLE IF NOT EXISTS monitor_alerts (
    id TEXT PRIMARY KEY,
    asset_id TEXT NOT NULL REFERENCES assets (id) ON DELETE CASCADE,
    event_id TEXT NOT NULL,
    dedup_key TEXT NOT NULL,
    observed_at_ms INTEGER NOT NULL,
    acknowledged INTEGER NOT NULL DEFAULT 0,
    json TEXT NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_monitor_alerts_event
    ON monitor_alerts (asset_id, event_id);
CREATE INDEX IF NOT EXISTS idx_monitor_alerts_dedup
    ON monitor_alerts (asset_id, dedup_key, observed_at_ms DESC);

CREATE TABLE IF NOT EXISTS monitor_watched_services (
    asset_id TEXT NOT NULL REFERENCES assets (id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    watched INTEGER NOT NULL DEFAULT 1,
    updated_at TEXT NOT NULL,
    json TEXT NOT NULL,
    PRIMARY KEY (asset_id, kind, name)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS monitor_service_lifecycle (
    asset_id TEXT NOT NULL REFERENCES assets (id) ON DELETE CASCADE,
    observed_at_ms INTEGER NOT NULL,
    event_id TEXT NOT NULL,
    container_id TEXT NOT NULL,
    json TEXT NOT NULL,
    PRIMARY KEY (asset_id, observed_at_ms, event_id)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS idx_monitor_service_lifecycle_cid
    ON monitor_service_lifecycle (asset_id, container_id, observed_at_ms);

CREATE TABLE IF NOT EXISTS monitor_endpoints (
    id TEXT PRIMARY KEY,
    asset_id TEXT REFERENCES assets (id) ON DELETE SET NULL,
    project_id TEXT REFERENCES projects (id) ON DELETE SET NULL,
    name TEXT NOT NULL,
    url TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    updated_at TEXT NOT NULL,
    json TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS monitor_endpoint_checks (
    endpoint_id TEXT NOT NULL REFERENCES monitor_endpoints (id) ON DELETE CASCADE,
    location_id TEXT NOT NULL,
    checked_at_ms INTEGER NOT NULL,
    check_id TEXT NOT NULL,
    json TEXT NOT NULL,
    PRIMARY KEY (endpoint_id, location_id, checked_at_ms, check_id)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS monitor_cloud_links (
    asset_id TEXT PRIMARY KEY REFERENCES assets (id) ON DELETE CASCADE,
    cli_asset_id TEXT NOT NULL REFERENCES assets (id) ON DELETE CASCADE,
    instance_id TEXT NOT NULL,
    confirmed_at TEXT NOT NULL,
    json TEXT NOT NULL,
    UNIQUE (cli_asset_id, instance_id)
);

CREATE TABLE IF NOT EXISTS monitor_hub_sync_state (
    asset_id TEXT PRIMARY KEY REFERENCES assets (id) ON DELETE CASCADE,
    hub_sync_enabled INTEGER NOT NULL DEFAULT 0,
    last_pushed_at TEXT,
    last_event_ts_ms INTEGER NOT NULL DEFAULT 0,
    last_rollup_ts_ms INTEGER NOT NULL DEFAULT 0,
    pending_count INTEGER NOT NULL DEFAULT 0,
    json TEXT NOT NULL
);
"#;

pub const MONITOR_RECEIPTS_MIGRATION: &str = r#"
-- An old confirmation cannot follow a changed account or reappear when a removed instance is reselected.
CREATE TRIGGER IF NOT EXISTS prune_monitor_cloud_links AFTER UPDATE OF json ON assets
WHEN EXISTS (SELECT 1 FROM monitor_cloud_links WHERE cli_asset_id = NEW.id)
BEGIN
    DELETE FROM monitor_cloud_links WHERE cli_asset_id = NEW.id AND (
        json_extract(NEW.json, '$.cliProvider') IS NOT 'oracle'
        OR json_extract(NEW.json, '$.account') IS NOT json_extract(monitor_cloud_links.json, '$.account')
        OR NOT EXISTS (
            SELECT 1 FROM json_each(NEW.json, '$.cli.scope') item
            WHERE json_extract(item.value, '$.id') = monitor_cloud_links.instance_id
              AND json_extract(item.value, '$.kind') = 'instance' AND json_extract(item.value, '$.selected') = 1
        )
    );
END;
CREATE INDEX IF NOT EXISTS pending_raw ON monitor_host_raw(asset_id, collected_at_ms, sample_id) WHERE delivered=0;
CREATE INDEX IF NOT EXISTS pending_rollup ON monitor_host_rollups(asset_id, bucket_start_ms, layer) WHERE delivered=0;
CREATE INDEX IF NOT EXISTS pending_event ON monitor_events(asset_id, observed_at_ms, event_id) WHERE delivered=0;
CREATE INDEX IF NOT EXISTS pending_gap ON monitor_gaps(asset_id, start_ms, gap_id) WHERE delivered=0;
CREATE INDEX IF NOT EXISTS endpoint_check_time ON monitor_endpoint_checks(endpoint_id, checked_at_ms);
CREATE INDEX IF NOT EXISTS pending_check ON monitor_endpoint_checks(endpoint_id, checked_at_ms, location_id, check_id) WHERE delivered=0;
"#;

impl Db {
    // ---- P15c Alerts & Notification Prefs ----

    pub fn get_monitor_alert_prefs(&self) -> Result<MonitorAlertPrefs> {
        Ok(self.get_kv(KEY_MONITOR_ALERT_PREFS)?.unwrap_or_default())
    }

    pub fn put_monitor_alert_prefs(&self, prefs: &MonitorAlertPrefs) -> Result<()> {
        self.put_kv(KEY_MONITOR_ALERT_PREFS, prefs)
    }

    pub fn pending_monitor_events(&self, asset_id: &str, from_ms: i64, to_ms: i64) -> Result<Vec<MonitorEvent>> {
        let mut stmt = self.conn.prepare(
            "SELECT e.json FROM monitor_events e
             WHERE e.asset_id=?1 AND e.observed_at_ms BETWEEN ?2 AND ?3
             AND e.kind NOT IN ('collection-gap', 'systemd-watch-gap', 'docker-events-gap', 'container-lifecycle')
             AND NOT EXISTS (SELECT 1 FROM monitor_alerts a WHERE a.asset_id=e.asset_id AND a.event_id=e.event_id)
             ORDER BY e.observed_at_ms, e.seq, e.event_id",
        )?;
        let rows = stmt.query_map(params![asset_id, from_ms, to_ms], |r| r.get::<_, String>(0))?;
        rows.map(|row| from_json(&row?)).collect()
    }

    pub fn has_monitor_alert_for_event(&self, asset_id: &str, event_id: &str) -> Result<bool> {
        let count: i64 = self.conn.query_row(
            "SELECT count(*) FROM monitor_alerts WHERE asset_id = ?1 AND event_id = ?2",
            params![asset_id, event_id],
            |r| r.get(0),
        )?;
        Ok(count > 0)
    }

    pub fn find_recent_alert_by_dedup_key(
        &self,
        asset_id: &str,
        dedup_key: &str,
        since_ms: i64,
    ) -> Result<Option<MonitorAlert>> {
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT json FROM monitor_alerts WHERE asset_id = ?1 AND dedup_key = ?2 AND observed_at_ms >= ?3 ORDER BY observed_at_ms DESC LIMIT 1",
                params![asset_id, dedup_key, since_ms],
                |r| r.get(0),
            )
            .optional()?;
        raw.map(|s| from_json(&s)).transpose()
    }

    pub fn upsert_monitor_alert(&self, alert: &MonitorAlert) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO monitor_alerts(id, asset_id, event_id, dedup_key, observed_at_ms, acknowledged, json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                alert.id,
                alert.asset_id,
                alert.event_id,
                alert.dedup_key,
                alert.observed_at_ms,
                i32::from(alert.acknowledged),
                to_json(alert)?
            ],
        )?;
        Ok(())
    }

    pub fn list_monitor_alerts(&self, asset_id: Option<&str>, limit: usize) -> Result<Vec<MonitorAlert>> {
        let limit = limit.clamp(1, 500) as i64;
        let mut out = Vec::new();
        if let Some(aid) = asset_id {
            let mut stmt = self.conn.prepare(
                "SELECT json FROM monitor_alerts WHERE asset_id = ?1 ORDER BY observed_at_ms DESC LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![aid, limit], |r| r.get::<_, String>(0))?;
            for r in rows {
                out.push(from_json(&r?)?);
            }
        } else {
            let mut stmt = self
                .conn
                .prepare("SELECT json FROM monitor_alerts ORDER BY observed_at_ms DESC LIMIT ?1")?;
            let rows = stmt.query_map(params![limit], |r| r.get::<_, String>(0))?;
            for r in rows {
                out.push(from_json(&r?)?);
            }
        }
        Ok(out)
    }

    pub fn acknowledge_monitor_alert(&self, alert_id: &str) -> Result<Option<MonitorAlert>> {
        let raw: Option<String> = self
            .conn
            .query_row("SELECT json FROM monitor_alerts WHERE id = ?1", params![alert_id], |r| {
                r.get(0)
            })
            .optional()?;
        let Some(s) = raw else {
            return Ok(None);
        };
        let mut alert: MonitorAlert = from_json(&s)?;
        alert.acknowledged = true;
        self.upsert_monitor_alert(&alert)?;
        Ok(Some(alert))
    }

    pub fn acknowledge_all_monitor_alerts(&self, asset_id: Option<&str>) -> Result<usize> {
        let alerts = self.list_monitor_alerts(asset_id, 500)?;
        let mut updated = 0usize;
        for mut alert in alerts {
            if !alert.acknowledged {
                alert.acknowledged = true;
                self.upsert_monitor_alert(&alert)?;
                updated += 1;
            }
        }
        Ok(updated)
    }

    // ---- P15d Watched Services & Container Lifecycle Events ----

    pub fn list_watched_services(&self, asset_id: Option<&str>) -> Result<Vec<WatchedServiceEntry>> {
        let mut out = Vec::new();
        if let Some(aid) = asset_id {
            let mut stmt = self.conn.prepare(
                "SELECT json FROM monitor_watched_services WHERE asset_id = ?1 AND watched = 1 ORDER BY kind ASC, name ASC",
            )?;
            let rows = stmt.query_map(params![aid], |r| r.get::<_, String>(0))?;
            for r in rows {
                out.push(from_json(&r?)?);
            }
        } else {
            let mut stmt = self.conn.prepare(
                "SELECT json FROM monitor_watched_services WHERE watched = 1 ORDER BY asset_id ASC, kind ASC, name ASC",
            )?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            for r in rows {
                out.push(from_json(&r?)?);
            }
        }
        Ok(out)
    }

    pub fn set_watched_service(&self, entry: &WatchedServiceEntry) -> Result<()> {
        if entry.watched {
            self.conn.execute(
                "INSERT OR REPLACE INTO monitor_watched_services(asset_id, kind, name, watched, updated_at, json) VALUES (?1, ?2, ?3, 1, ?4, ?5)",
                params![
                    entry.asset_id,
                    entry.kind.as_str(),
                    entry.name,
                    entry.updated_at,
                    to_json(entry)?
                ],
            )?;
        } else {
            self.conn.execute(
                "DELETE FROM monitor_watched_services WHERE asset_id = ?1 AND kind = ?2 AND name = ?3",
                params![entry.asset_id, entry.kind.as_str(), entry.name],
            )?;
        }
        Ok(())
    }

    pub fn is_service_watched(&self, asset_id: &str, kind: WatchedServiceKind, name: &str) -> Result<bool> {
        let count: i64 = self.conn.query_row(
            "SELECT count(*) FROM monitor_watched_services WHERE asset_id = ?1 AND kind = ?2 AND name = ?3 AND watched = 1",
            params![asset_id, kind.as_str(), name],
            |r| r.get(0),
        )?;
        Ok(count > 0)
    }

    pub fn insert_container_lifecycle_events(&self, asset_id: &str, events: &[ContainerLifecycleEvent]) -> Result<usize> {
        let tx = self.conn.unchecked_transaction()?;
        let inserted = self.write_container_lifecycle_events(asset_id, events)?;
        tx.commit()?;
        Ok(inserted)
    }

    pub(super) fn write_container_lifecycle_events(&self, asset_id: &str, events: &[ContainerLifecycleEvent]) -> Result<usize> {
        let mut inserted = 0usize;
        for ev in events {
            inserted += self.conn.execute(
                "INSERT OR IGNORE INTO monitor_service_lifecycle(asset_id, observed_at_ms, event_id, container_id, json) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![asset_id, ev.observed_at_ms, ev.event_id, ev.container_id, to_json(ev)?],
            )?;
        }
        Ok(inserted)
    }

    pub fn list_container_lifecycle_events(
        &self,
        asset_id: &str,
        from_ms: i64,
        to_ms: i64,
        container_id: Option<&str>,
    ) -> Result<Vec<ContainerLifecycleEvent>> {
        let mut out = Vec::new();
        if let Some(cid) = container_id {
            let mut stmt = self.conn.prepare(
                "SELECT json FROM monitor_service_lifecycle WHERE asset_id = ?1 AND container_id = ?2 AND observed_at_ms >= ?3 AND observed_at_ms <= ?4 ORDER BY observed_at_ms ASC, event_id ASC",
            )?;
            let rows = stmt.query_map(params![asset_id, cid, from_ms, to_ms], |r| r.get::<_, String>(0))?;
            for r in rows {
                out.push(from_json(&r?)?);
            }
        } else {
            let mut stmt = self.conn.prepare(
                "SELECT json FROM monitor_service_lifecycle WHERE asset_id = ?1 AND observed_at_ms >= ?2 AND observed_at_ms <= ?3 ORDER BY observed_at_ms ASC, event_id ASC",
            )?;
            let rows = stmt.query_map(params![asset_id, from_ms, to_ms], |r| r.get::<_, String>(0))?;
            for r in rows {
                out.push(from_json(&r?)?);
            }
        }
        Ok(out)
    }

    // ---- P15e Endpoints & Checks ----

    pub fn list_monitor_endpoints(&self) -> Result<Vec<MonitorEndpoint>> {
        let mut stmt = self
            .conn
            .prepare("SELECT json FROM monitor_endpoints ORDER BY lower(name) ASC, id ASC")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(from_json(&r?)?);
        }
        Ok(out)
    }

    pub fn due_monitor_endpoints(&self, now_ms: i64) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT ep.id, (SELECT max(checked_at_ms) FROM monitor_endpoint_checks WHERE endpoint_id=ep.id) AS checked
             FROM monitor_endpoints ep WHERE ep.enabled=1
             AND (checked IS NULL OR checked + json_extract(ep.json, '$.intervalSecs') * 1000 <= ?1 OR checked > ?1 + 60000)
             ORDER BY checked, ep.id",
        )?;
        let rows = stmt.query_map([now_ms], |row| row.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn get_monitor_endpoint(&self, id: &str) -> Result<Option<MonitorEndpoint>> {
        let raw: Option<String> = self
            .conn
            .query_row("SELECT json FROM monitor_endpoints WHERE id = ?1", params![id], |r| {
                r.get(0)
            })
            .optional()?;
        raw.map(|s| from_json(&s)).transpose()
    }

    pub fn endpoint_location_has_history(&self, endpoint_id: &str, location_id: &str) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM monitor_endpoint_checks WHERE endpoint_id=?1 AND location_id=?2)",
            params![endpoint_id, location_id],
            |row| row.get(0),
        )?)
    }

    pub fn put_monitor_endpoint(&self, ep: &MonitorEndpoint) -> Result<()> {
        self.conn.execute(
            "INSERT INTO monitor_endpoints(id, asset_id, project_id, name, url, enabled, updated_at, json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET asset_id=excluded.asset_id, project_id=excluded.project_id, name=excluded.name,
             url=excluded.url, enabled=excluded.enabled, updated_at=excluded.updated_at, json=excluded.json",
            params![
                ep.id,
                ep.asset_id,
                ep.project_id,
                ep.name,
                ep.url,
                i32::from(ep.enabled),
                ep.updated_at,
                to_json(ep)?
            ],
        )?;
        Ok(())
    }

    pub fn delete_monitor_endpoint(&self, id: &str) -> Result<bool> {
        Ok(self
            .conn
            .execute("DELETE FROM monitor_endpoints WHERE id = ?1", params![id])?
            > 0)
    }

    pub fn save_endpoint_checks(&self, ep: &MonitorEndpoint, results: &[EndpointCheckResult]) -> Result<bool> {
        let tx = self.conn.unchecked_transaction()?;
        if self.get_monitor_endpoint(&ep.id)?.as_ref() != Some(ep) {
            return Ok(false);
        }
        for result in results {
            self.insert_endpoint_check_result(result)?;
        }
        tx.commit()?;
        Ok(true)
    }

    pub fn insert_endpoint_check_result(&self, check: &EndpointCheckResult) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO monitor_endpoint_checks(endpoint_id, location_id, checked_at_ms, check_id, json) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                check.endpoint_id,
                check.location_id,
                check.checked_at_ms,
                check.check_id,
                to_json(check)?
            ],
        )?;
        Ok(())
    }

    pub fn visible_endpoint_checks(&self, ep: &MonitorEndpoint, from: i64, to: i64) -> Result<Vec<EndpointCheckResult>> {
        let ids: Vec<_> = ep.locations.iter().map(|l| &l.id).collect();
        let mut stmt = self.conn.prepare("SELECT json FROM monitor_endpoint_checks WHERE endpoint_id=?1
            AND checked_at_ms BETWEEN ?2 AND ?3 AND location_id IN (SELECT value FROM json_each(?4))
            ORDER BY checked_at_ms, check_id")?;
        let rows = stmt.query_map(params![ep.id, from, to, to_json(&ids)?], |r| r.get::<_, String>(0))?;
        rows.map(|row| from_json(&row?)).collect()
    }

    pub fn list_endpoint_check_results(
        &self,
        endpoint_id: &str,
        from_ms: i64,
        to_ms: i64,
        limit: usize,
    ) -> Result<Vec<EndpointCheckResult>> {
        let limit = limit.clamp(1, 1000) as i64;
        let mut stmt = self.conn.prepare(
            "SELECT json FROM monitor_endpoint_checks WHERE endpoint_id = ?1 AND checked_at_ms >= ?2 AND checked_at_ms <= ?3 ORDER BY checked_at_ms DESC, check_id DESC LIMIT ?4",
        )?;
        let rows = stmt.query_map(params![endpoint_id, from_ms, to_ms, limit], |r| {
            r.get::<_, String>(0)
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(from_json(&r?)?);
        }
        out.reverse();
        Ok(out)
    }

    // ---- P15g Cloud Instance Links ----

    // Persist the confirmation, but always resolve mutable facts from the current authorized catalog.
    // This also discards synthetic RUNNING and IP-as-region values written by older desktop builds.
    fn resolved_cloud_links(&self, asset_id: Option<&str>) -> Result<Vec<MonitorCloudLink>> {
        let mut stmt = self.conn.prepare(
            "SELECT json FROM monitor_cloud_links WHERE ?1 IS NULL OR asset_id=?1 ORDER BY asset_id",
        )?;
        let rows = stmt.query_map([asset_id], |row| row.get::<_, String>(0))?;
        let mut catalogs = std::collections::HashMap::new();
        let mut links = Vec::new();
        for row in rows {
            let saved: MonitorCloudLink = from_json(&row?)?;
            let cli = match catalogs.entry(saved.cli_asset_id) {
                std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => {
                    let Some(crate::model::asset::Asset::Cli(cli)) = self.get_asset(entry.key())? else { continue; };
                    entry.insert(cli)
                }
            };
            if cli.account == saved.account
                && let Some(link) = MonitorCloudLink::from_catalog(cli, &saved.asset_id, &saved.instance_id, saved.confirmed_at)
            {
                links.push(link);
            }
        }
        Ok(links)
    }

    pub fn list_monitor_cloud_links(&self) -> Result<Vec<MonitorCloudLink>> {
        self.resolved_cloud_links(None)
    }

    pub fn get_monitor_cloud_link(&self, asset_id: &str) -> Result<Option<MonitorCloudLink>> {
        Ok(self.resolved_cloud_links(Some(asset_id))?.pop())
    }

    pub fn put_monitor_cloud_link(&self, link: &MonitorCloudLink) -> Result<()> {
        // Both unique constraints are resolved atomically, including a move to another server.
        self.conn.execute(
            "INSERT OR REPLACE INTO monitor_cloud_links(asset_id, cli_asset_id, instance_id, confirmed_at, json) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                link.asset_id,
                link.cli_asset_id,
                link.instance_id,
                link.confirmed_at,
                to_json(link)?
            ],
        )?;
        Ok(())
    }

    pub fn delete_monitor_cloud_link(&self, asset_id: &str) -> Result<bool> {
        Ok(self
            .conn
            .execute("DELETE FROM monitor_cloud_links WHERE asset_id = ?1", params![asset_id])?
            > 0)
    }

    // ---- P15f Hub Monitor Sync Watermarks ----

    pub fn get_monitor_hub_sync_config(&self, asset_id: &str) -> Result<MonitorHubSyncConfig> {
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT json FROM monitor_hub_sync_state WHERE asset_id = ?1",
                params![asset_id],
                |r| r.get(0),
            )
            .optional()?;
        match raw {
            Some(s) => from_json(&s),
            None => Ok(MonitorHubSyncConfig {
                asset_id: asset_id.to_string(),
                hub_sync_enabled: false,
                last_pushed_at: None,
                pending_count: 0,
                offline_visible: false,
            }),
        }
    }

    pub fn set_monitor_sharing(&self, status: &ServerMonitorStatus) -> Result<MonitorHubSyncConfig> {
        let tx = self.conn.unchecked_transaction()?;
        let mut cfg = self.get_monitor_hub_sync_config(&status.asset_id)?;
        if cfg.hub_sync_enabled != status.hub_sync_enabled {
            self.reset_monitor_delivery(&status.asset_id)?;
            self.bump_hub_auth_revision()?;
            cfg.last_pushed_at = None;
        }
        cfg.hub_sync_enabled = status.hub_sync_enabled;
        cfg.offline_visible = status.hub_sync_enabled;
        self.put_monitor_hub_sync_config(&cfg, 0, 0)?;
        self.put_server_monitor(status)?;
        tx.commit()?;
        Ok(cfg)
    }

    pub fn put_monitor_hub_sync_config(
        &self,
        cfg: &MonitorHubSyncConfig,
        last_event_ts_ms: i64,
        last_rollup_ts_ms: i64,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO monitor_hub_sync_state(asset_id, hub_sync_enabled, last_pushed_at, last_event_ts_ms, last_rollup_ts_ms, pending_count, json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                cfg.asset_id,
                i32::from(cfg.hub_sync_enabled),
                cfg.last_pushed_at,
                last_event_ts_ms,
                last_rollup_ts_ms,
                cfg.pending_count as i64,
                to_json(cfg)?
            ],
        )?;
        Ok(())
    }

    pub fn get_monitor_hub_sync_watermarks(&self, asset_id: &str) -> Result<(i64, i64)> {
        let row: Option<(i64, i64)> = self
            .conn
            .query_row(
                "SELECT last_event_ts_ms, last_rollup_ts_ms FROM monitor_hub_sync_state WHERE asset_id = ?1",
                params![asset_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        Ok(row.unwrap_or((0, 0)))
    }

    pub fn list_monitor_hub_sync_configs(&self) -> Result<Vec<MonitorHubSyncConfig>> {
        let mut stmt = self
            .conn
            .prepare("SELECT json FROM monitor_hub_sync_state ORDER BY asset_id ASC")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(from_json(&r?)?);
        }
        Ok(out)
    }

    /// 桌面端为 Hub 增量同步导出指定资产的监控样本、分层聚合、事件与缺口（受限于有界窗口，避免巨包）。
    #[allow(clippy::type_complexity)]
    pub fn export_monitor_asset_for_hub(
        &self,
        asset_id: &str,
        limit: i64,
    ) -> Result<(
        Vec<HostSample>,
        Vec<HostRollupSample>,
        Vec<MonitorEvent>,
        Vec<CollectionGap>,
    )> {
        let mut raw_stmt = self.conn.prepare(
            "SELECT json FROM monitor_host_raw WHERE asset_id = ?1 AND delivered=0 ORDER BY collected_at_ms, sample_id LIMIT ?2",
        )?;
        let mut host_raw = Vec::new();
        for row in raw_stmt.query_map(params![asset_id, limit], |r| r.get::<_, String>(0))? {
            host_raw.push(from_json(&row?)?);
        }

        let mut rollup_stmt = self.conn.prepare(
            "SELECT json FROM monitor_host_rollups WHERE asset_id = ?1 AND delivered=0 ORDER BY bucket_start_ms, layer LIMIT ?2",
        )?;
        let mut host_rollups = Vec::new();
        for row in rollup_stmt.query_map(params![asset_id, limit], |r| r.get::<_, String>(0))? {
            host_rollups.push(from_json(&row?)?);
        }

        let mut ev_stmt = self.conn.prepare(
            "SELECT json FROM monitor_events WHERE asset_id = ?1 AND delivered=0 ORDER BY observed_at_ms, event_id LIMIT ?2",
        )?;
        let mut events = Vec::new();
        for row in ev_stmt.query_map(params![asset_id, limit], |r| r.get::<_, String>(0))? {
            events.push(from_json(&row?)?);
        }

        let mut gap_stmt = self.conn.prepare(
            "SELECT json FROM monitor_gaps WHERE asset_id = ?1 AND delivered=0 ORDER BY start_ms, gap_id LIMIT ?2",
        )?;
        let mut gaps = Vec::new();
        for row in gap_stmt.query_map(params![asset_id, limit], |r| r.get::<_, String>(0))? {
            gaps.push(from_json(&row?)?);
        }

        Ok((host_raw, host_rollups, events, gaps))
    }

    /// Hub 侧幂等写入来自桌面端的已授权监控数据（可直接在外层事务中调用，绝不开启嵌套事务）。
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_hub_monitor_asset_sync(
        &self,
        asset_id: &str,
        status: &ServerMonitorStatus,
        host_raw: &[HostSample],
        host_rollups: &[HostRollupSample],
        events: &[MonitorEvent],
        gaps: &[CollectionGap],
        now_iso: &str,
    ) -> Result<()> {
        self.put_server_monitor(status)?;
        for s in host_raw {
            self.conn.execute(
                "INSERT OR REPLACE INTO monitor_host_raw(asset_id, collected_at_ms, sample_id, json) VALUES (?1, ?2, ?3, ?4)",
                params![asset_id, s.collected_at_ms, s.sample_id, to_json(s)?],
            )?;
        }
        for r in host_rollups {
            self.conn.execute(
                "INSERT OR REPLACE INTO monitor_host_rollups(asset_id, layer, bucket_start_ms, rollup_revision, json) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    asset_id,
                    r.layer.as_str(),
                    r.bucket_start_ms,
                    r.rollup_revision as i64,
                    to_json(r)?
                ],
            )?;
        }
        for ev in events {
            self.conn.execute(
                "INSERT OR REPLACE INTO monitor_events(asset_id, observed_at_ms, event_id, seq, kind, severity, json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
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
        for gap in gaps {
            self.conn.execute(
                "INSERT OR REPLACE INTO monitor_gaps(asset_id, start_ms, end_ms, gap_id, seq, json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    asset_id,
                    gap.start_ms,
                    gap.end_ms,
                    gap.gap_id,
                    gap.seq,
                    to_json(gap)?
                ],
            )?;
        }
        let coverage_json = status.coverage.as_ref().map(to_json).transpose()?;
        let synced_at = status.last_sample_at.as_deref().unwrap_or(now_iso);
        self.conn.execute(
            r#"
            INSERT INTO monitor_sync_state (
                asset_id, source_db_id, host_identity, rollup_revision,
                coverage_json, last_synced_at, last_realigned_reason, updated_at
            ) VALUES (?1, NULL, NULL, 1, ?2, ?3, NULL, ?4)
            ON CONFLICT (asset_id) DO UPDATE SET
                coverage_json = COALESCE(excluded.coverage_json, monitor_sync_state.coverage_json),
                last_synced_at = excluded.last_synced_at,
                updated_at = excluded.updated_at
            "#,
            params![asset_id, coverage_json, synced_at, now_iso],
        )?;
        Ok(())
    }

    /// 列出当前数据库中已有运行状况状态或历史缓存的全部资产 ID（用于 Hub 侧授权收窄裁剪）。
    pub fn list_hub_synced_monitor_asset_ids(&self) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            r#"
            SELECT DISTINCT asset_id FROM server_monitors
            UNION SELECT DISTINCT asset_id FROM monitor_host_raw
            UNION SELECT DISTINCT asset_id FROM monitor_host_rollups
            UNION SELECT DISTINCT asset_id FROM monitor_events
            UNION SELECT DISTINCT asset_id FROM monitor_gaps
            UNION SELECT DISTINCT asset_id FROM monitor_cloud_links
            "#,
        )?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// 授权收窄、撤权或关闭 Hub 同步时，立即彻底清理 Hub 上该资产的全部运行状况缓存与关联（可安全在外层事务内调用）。
    pub fn purge_hub_monitor_for_asset(&self, asset_id: &str) -> Result<()> {
        for sql in [
            "DELETE FROM server_monitors WHERE asset_id = ?1",
            "DELETE FROM monitor_sync_state WHERE asset_id = ?1",
            "DELETE FROM monitor_sync_cursors WHERE asset_id = ?1",
            "DELETE FROM monitor_host_raw WHERE asset_id = ?1",
            "DELETE FROM monitor_host_rollups WHERE asset_id = ?1",
            "DELETE FROM monitor_container_raw WHERE asset_id = ?1",
            "DELETE FROM monitor_container_rollups WHERE asset_id = ?1",
            "DELETE FROM monitor_service_states WHERE asset_id = ?1",
            "DELETE FROM monitor_events WHERE asset_id = ?1",
            "DELETE FROM monitor_gaps WHERE asset_id = ?1",
            "DELETE FROM monitor_alerts WHERE asset_id = ?1",
            "DELETE FROM monitor_watched_services WHERE asset_id = ?1",
            "DELETE FROM monitor_service_lifecycle WHERE asset_id = ?1",
            "DELETE FROM monitor_cloud_links WHERE asset_id = ?1 OR cli_asset_id = ?1",
            "DELETE FROM monitor_hub_sync_state WHERE asset_id = ?1",
        ] {
            self.conn.execute(sql, params![asset_id])?;
        }
        Ok(())
    }

    // Mark only the rows represented by this exact, acknowledged page. Late backfill stays pending
    // even if its timestamp precedes every row in the page. A revised bucket must be sent again.
    pub fn ack_monitor_page(&self, page: &crate::hub::protocol::HubMonitorSyncPayload, delta: &crate::hub::protocol::HubSyncDelta, now_iso: &str) -> Result<bool> {
        if page.page_id.is_empty() || delta.monitor_page_id.as_deref() != Some(page.page_id.as_str())
            || self.get_hub_auth_revision()? != page.scope_revision || self.get_hub_config()?.hub_id != page.hub_id {
            return Ok(false);
        }
        let tx = self.conn.unchecked_transaction()?;
        let mut more = false;
        for server in &page.servers {
            let id = &server.asset_id;
            let mut cfg = self.get_monitor_hub_sync_config(id)?;
            if !cfg.hub_sync_enabled { continue; }
            let Some(current) = self.get_server_monitor(id)? else { continue; };
            if current.source_db_id != server.status.source_db_id || current.host_fingerprint != server.status.host_fingerprint {
                more = true;
                continue;
            }
            for sample in &server.host_raw {
                tx.prepare_cached("UPDATE monitor_host_raw SET delivered=1 WHERE asset_id=?1 AND collected_at_ms=?2 AND sample_id=?3")?
                    .execute(params![id, sample.collected_at_ms, sample.sample_id])?;
            }
            for bucket in &server.host_rollups {
                tx.prepare_cached("UPDATE monitor_host_rollups SET delivered=1 WHERE asset_id=?1 AND layer=?2 AND bucket_start_ms=?3 AND rollup_revision=?4")?
                    .execute(params![id, bucket.layer.as_str(), bucket.bucket_start_ms, bucket.rollup_revision as i64])?;
            }
            for event in &server.events {
                tx.prepare_cached("UPDATE monitor_events SET delivered=1 WHERE asset_id=?1 AND observed_at_ms=?2 AND event_id=?3")?
                    .execute(params![id, event.observed_at_ms, event.event_id])?;
            }
            for gap in &server.gaps {
                tx.prepare_cached("UPDATE monitor_gaps SET delivered=1 WHERE asset_id=?1 AND start_ms=?2 AND gap_id=?3 AND end_ms=?4")?
                    .execute(params![id, gap.start_ms, gap.gap_id, gap.end_ms])?;
            }
            cfg.pending_count = tx.query_row(
                "SELECT (SELECT count(*) FROM monitor_host_raw WHERE asset_id=?1 AND delivered=0)
                      + (SELECT count(*) FROM monitor_host_rollups WHERE asset_id=?1 AND delivered=0)
                      + (SELECT count(*) FROM monitor_events WHERE asset_id=?1 AND delivered=0)
                      + (SELECT count(*) FROM monitor_gaps WHERE asset_id=?1 AND delivered=0)", [id], |r| r.get(0))?;
            more |= cfg.pending_count > 0;
            cfg.last_pushed_at = Some(now_iso.to_string());
            cfg.offline_visible = true;
            self.put_monitor_hub_sync_config(&cfg, 0, 0)?;
        }
        for check in &page.endpoint_checks {
            tx.prepare_cached("UPDATE monitor_endpoint_checks SET delivered=1 WHERE endpoint_id=?1 AND location_id=?2 AND checked_at_ms=?3 AND check_id=?4")?
                .execute(params![check.endpoint_id, check.location_id, check.checked_at_ms, check.check_id])?;
        }
        for ep in &page.endpoints {
            more |= !self.pending_endpoint_checks(ep, 1)?.is_empty();
        }
        tx.commit()?;
        Ok(more)
    }

    pub fn pending_endpoint_checks(&self, ep: &MonitorEndpoint, limit: i64) -> Result<Vec<EndpointCheckResult>> {
        let mut stmt = self.conn.prepare(
            "SELECT json FROM monitor_endpoint_checks WHERE endpoint_id=?1 AND delivered=0
             AND location_id IN (SELECT value FROM json_each(?2)) ORDER BY checked_at_ms, location_id, check_id LIMIT ?3")?;
        let ids: Vec<_> = ep.locations.iter().map(|loc| &loc.id).collect();
        let rows = stmt.query_map(params![ep.id, to_json(&ids)?, limit], |r| r.get::<_, String>(0))?;
        rows.map(|row| from_json(&row?)).collect()
    }

    pub fn reconcile_monitor_scope(&self, ids: &std::collections::BTreeSet<String>) -> Result<()> {
        let hub_id = self.get_hub_config()?.hub_id;
        let previous: (Option<String>, std::collections::BTreeSet<String>) = self.get_kv("monitor_delivery_scope")?.unwrap_or_default();
        if previous.0 == hub_id && &previous.1 == ids { return Ok(()); }
        let tx = self.conn.unchecked_transaction()?;
        for id in ids {
            if previous.0 != hub_id || !previous.1.contains(id) { self.reset_monitor_delivery(id)?; }
        }
        self.put_kv("monitor_delivery_scope", &(hub_id, ids))?;
        tx.commit()?;
        Ok(())
    }

    pub fn reset_monitor_delivery(&self, id: &str) -> Result<()> {
        for sql in [
            "UPDATE monitor_host_raw SET delivered=0 WHERE asset_id=?1 AND delivered=1",
            "UPDATE monitor_host_rollups SET delivered=0 WHERE asset_id=?1 AND delivered=1",
            "UPDATE monitor_events SET delivered=0 WHERE asset_id=?1 AND delivered=1",
            "UPDATE monitor_gaps SET delivered=0 WHERE asset_id=?1 AND delivered=1",
            "UPDATE monitor_endpoint_checks SET delivered=0 WHERE delivered=1 AND endpoint_id IN
             (SELECT id FROM monitor_endpoints ep WHERE ep.asset_id=?1 OR EXISTS
             (SELECT 1 FROM json_each(ep.json, '$.locations') loc WHERE json_extract(loc.value, '$.assetId')=?1))",
        ] { self.conn.execute(sql, [id])?; }
        Ok(())
    }

    pub fn prune_endpoint_checks(&self, ep: &MonitorEndpoint) -> Result<()> {
        let ids: Vec<_> = ep.locations.iter().map(|l| &l.id).collect();
        self.conn.execute("DELETE FROM monitor_endpoint_checks WHERE endpoint_id=?1 AND location_id NOT IN (SELECT value FROM json_each(?2))", params![ep.id, to_json(&ids)?])?;
        Ok(())
    }
}
