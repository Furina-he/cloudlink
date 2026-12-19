//! P13 自托管 Hub 持久化（SQLite v14）：Hub 配置、单调授权修订、离机 SSH 与云平台适配器元数据、
//! 并发同步冲突、待确认撤销队列、投递幂等表以及 Hub 侧配对设备表。
//! 所有密钥（配对密钥、Hub SSH 私钥、云平台 API Token、OCI PEM 私钥）绝不写入 SQLite。

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::{Db, from_json, to_json};
use crate::error::Result;
use crate::hub::protocol::HubDeletion;
use crate::model::hub::{
    HubConfig, HubSyncConflict, OfflineCloudAdapterConfig, OfflineServerAccess,
};

pub const KEY_HUB_CONFIG: &str = "hub_config";
pub const KEY_HUB_AUTH_REVISION: &str = "hub_auth_revision";

/// SQLite v14 迁移：P13 自托管 Hub、离机资源、冲突、待同步撤销与投递幂等表。
pub const MIGRATION: &str = r#"
CREATE TABLE IF NOT EXISTS hub_offline_servers (
    asset_id TEXT PRIMARY KEY,
    enabled INTEGER NOT NULL DEFAULT 0,
    json TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS hub_offline_clouds (
    asset_id TEXT PRIMARY KEY,
    provider TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 0,
    json TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS hub_sync_conflicts (
    id TEXT PRIMARY KEY,
    entity_kind TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    resolved INTEGER NOT NULL DEFAULT 0,
    detected_at TEXT NOT NULL,
    json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS hub_sync_conflicts_open ON hub_sync_conflicts (resolved, detected_at DESC);

CREATE TABLE IF NOT EXISTS hub_pending_revocations (
    id TEXT PRIMARY KEY,
    target_kind TEXT NOT NULL,
    target_id TEXT NOT NULL,
    auth_revision INTEGER NOT NULL,
    acked INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS hub_pending_revocations_open ON hub_pending_revocations (acked, auth_revision ASC);

CREATE TABLE IF NOT EXISTS hub_processed_deliveries (
    delivery_id TEXT PRIMARY KEY,
    received_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS hub_device_links (
    device_id TEXT PRIMARY KEY,
    device_label TEXT NOT NULL,
    online INTEGER NOT NULL DEFAULT 0,
    last_seen_at TEXT NOT NULL,
    json TEXT NOT NULL
);
"#;

/// 待 Hub 确认的撤销或权限收窄记录（PRD §8.8.4、P13a）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubPendingRevocation {
    pub id: String,
    pub target_kind: String,
    pub target_id: String,
    pub auth_revision: u64,
    #[serde(default)]
    pub revoked_client_ids: Vec<String>,
    #[serde(default)]
    pub revoked_token_hashes: Vec<String>,
    #[serde(default)]
    pub acked: bool,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acked_at: Option<String>,
}

/// Hub 侧记录的已配对桌面设备（明文密钥永不落盘，仅保存哈希与元数据）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubDeviceLink {
    pub device_id: String,
    pub device_label: String,
    pub online: bool,
    pub auth_revision: u64,
    pub last_sync_seq: u64,
    pub last_seen_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop_version: Option<String>,
}

// v15. Record deletions in the same transaction, including writes from the standalone CLI.
pub const SYNC_MIGRATION: &str = r#"
CREATE TABLE IF NOT EXISTS hub_deletions (
    kind TEXT NOT NULL, id TEXT NOT NULL, revision INTEGER NOT NULL,
    PRIMARY KEY (kind, id)
);
CREATE TRIGGER IF NOT EXISTS hub_memory_deleted AFTER DELETE ON memory_entries BEGIN
    INSERT OR REPLACE INTO hub_deletions VALUES ('memory', OLD.id, json_extract(OLD.json, '$.revision') + 1);
END;
CREATE TRIGGER IF NOT EXISTS hub_task_deleted AFTER DELETE ON tasks BEGIN
    INSERT OR REPLACE INTO hub_deletions VALUES ('task', OLD.id, json_extract(OLD.json, '$.revision') + 1);
END;
CREATE TABLE IF NOT EXISTS hub_task_versions (conflict_id TEXT PRIMARY KEY, json TEXT NOT NULL);
"#;

impl Db {
    pub(crate) fn hub_deletions(&self) -> Result<Vec<HubDeletion>> {
        let mut stmt = self.conn.prepare("SELECT kind, id, revision FROM hub_deletions ORDER BY kind, id")?;
        let rows = stmt.query_map([], |row| Ok(HubDeletion {
            kind: row.get(0)?, id: row.get(1)?, revision: row.get(2)?,
        }))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub(crate) fn hub_deleted(&self, kind: &str, id: &str) -> Result<bool> {
        Ok(self.conn.query_row("SELECT EXISTS (SELECT 1 FROM hub_deletions WHERE kind=?1 AND id=?2)", params![kind, id], |row| row.get(0))?)
    }

    pub(crate) fn hub_deletion_revision(&self, kind: &str, id: &str) -> Result<Option<i64>> {
        Ok(self
            .conn
            .query_row(
                "SELECT revision FROM hub_deletions WHERE kind=?1 AND id=?2",
                params![kind, id],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub(crate) fn clear_hub_deletion(&self, kind: &str, id: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM hub_deletions WHERE kind=?1 AND id=?2",
            params![kind, id],
        )?;
        Ok(())
    }

    pub(crate) fn apply_hub_deletion(&self, deletion: &HubDeletion, desktop: bool) -> Result<()> {
        let id = &deletion.id;
        if self.hub_deleted(&deletion.kind, id)? {
            return Ok(());
        }
        match deletion.kind.as_str() {
            "memory" => {
                self.delete_memory_links_for_node(crate::model::memory::MemoryNodeKind::Memory, id)?;
                self.delete_memory_entry(id)?;
            }
            "memory_link" => {
                if let Some(existing) = self.get_memory_link(id)?
                    && (existing.revision as i64) >= deletion.revision
                {
                    return Ok(());
                }
                self.delete_memory_link(id)?;
            }
            "task" => {
                if let Some(task) = self.get_task(id)? {
                    if desktop && crate::memory::tasks::has_active_delegation(&task) {
                        return Ok(());
                    }
                    if desktop && let Some(path) = task.handoff_path {
                        self.queue_memory_file(&path, None)?;
                    }
                    self.delete_task(id)?;
                }
            }
            _ => return Ok(()),
        }
        if desktop {
            self.set_memory_sync_pending(true)?;
        }
        self.conn.execute("INSERT INTO hub_deletions VALUES (?1, ?2, ?3)
            ON CONFLICT(kind,id) DO UPDATE SET revision=max(revision,excluded.revision)",
            params![deletion.kind,id,deletion.revision])?;
        Ok(())
    }

    // The v15 JSON store is keyed by namespaced conflict IDs (tasks and Wiki links).
    pub(crate) fn save_conflict_version<T: Serialize>(&self, conflict_id: &str, version: &T) -> Result<()> {
        self.conn.execute("INSERT OR REPLACE INTO hub_task_versions VALUES (?1, ?2)", params![conflict_id,to_json(version)?])?;
        Ok(())
    }

    pub(crate) fn take_conflict_version<T: serde::de::DeserializeOwned>(&self, conflict_id: &str) -> Result<Option<T>> {
        let json: Option<String> = self.conn.query_row("DELETE FROM hub_task_versions WHERE conflict_id=?1 RETURNING json", [conflict_id], |r| r.get(0)).optional()?;
        json.map(|j| from_json(&j)).transpose()
    }

    // ---- Hub 配置与单调授权修订 ----

    pub fn get_hub_config(&self) -> Result<HubConfig> {
        Ok(self.get_kv(KEY_HUB_CONFIG)?.unwrap_or_default())
    }

    pub fn put_hub_config(&self, config: &HubConfig) -> Result<()> {
        self.put_kv(KEY_HUB_CONFIG, config)
    }

    /// 授权权威修订号（单调递增，防止旧 Hub 快照恢复已撤销的客户端或收窄的权限）
    pub fn get_hub_auth_revision(&self) -> Result<u64> {
        Ok(self.get_kv(KEY_HUB_AUTH_REVISION)?.unwrap_or(0))
    }

    pub fn bump_hub_auth_revision(&self) -> Result<u64> {
        let next = self.get_hub_auth_revision()?.saturating_add(1);
        self.put_kv(KEY_HUB_AUTH_REVISION, &next)?;
        Ok(next)
    }

    pub fn advance_hub_auth_revision(&self, incoming: u64) -> Result<u64> {
        let current = self.get_hub_auth_revision()?;
        let next = current.max(incoming);
        if next > current {
            self.put_kv(KEY_HUB_AUTH_REVISION, &next)?;
        }
        Ok(next)
    }

    // ---- 离机 SSH 服务器访问 ----

    pub fn list_offline_servers(&self) -> Result<Vec<OfflineServerAccess>> {
        let mut stmt = self
            .conn
            .prepare("SELECT json FROM hub_offline_servers ORDER BY asset_id ASC")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.map(|r| from_json(&r?)).collect()
    }

    pub fn get_offline_server(&self, asset_id: &str) -> Result<Option<OfflineServerAccess>> {
        let json: Option<String> = self
            .conn
            .query_row(
                "SELECT json FROM hub_offline_servers WHERE asset_id = ?1",
                [asset_id],
                |r| r.get(0),
            )
            .optional()?;
        json.map(|j| from_json(&j)).transpose()
    }

    pub fn upsert_offline_server(&self, record: &OfflineServerAccess) -> Result<()> {
        self.conn.execute(
            "INSERT INTO hub_offline_servers (asset_id, enabled, json)
             VALUES (?1, ?2, ?3)
             ON CONFLICT (asset_id) DO UPDATE SET
               enabled = excluded.enabled,
               json = excluded.json",
            params![record.asset_id, i32::from(record.enabled), to_json(record)?],
        )?;
        Ok(())
    }

    pub fn delete_offline_server(&self, asset_id: &str) -> Result<bool> {
        Ok(self
            .conn
            .execute("DELETE FROM hub_offline_servers WHERE asset_id = ?1", [asset_id])?
            > 0)
    }

    // ---- 离机云平台官方 REST 适配器 ----

    pub fn list_offline_clouds(&self) -> Result<Vec<OfflineCloudAdapterConfig>> {
        let mut stmt = self
            .conn
            .prepare("SELECT json FROM hub_offline_clouds ORDER BY provider ASC, asset_id ASC")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.map(|r| from_json(&r?)).collect()
    }

    pub fn get_offline_cloud(&self, asset_id: &str) -> Result<Option<OfflineCloudAdapterConfig>> {
        let json: Option<String> = self
            .conn
            .query_row(
                "SELECT json FROM hub_offline_clouds WHERE asset_id = ?1",
                [asset_id],
                |r| r.get(0),
            )
            .optional()?;
        json.map(|j| from_json(&j)).transpose()
    }

    pub fn upsert_offline_cloud(&self, record: &OfflineCloudAdapterConfig) -> Result<()> {
        self.conn.execute(
            "INSERT INTO hub_offline_clouds (asset_id, provider, enabled, json)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (asset_id) DO UPDATE SET
               provider = excluded.provider,
               enabled = excluded.enabled,
               json = excluded.json",
            params![
                record.asset_id,
                record.provider.as_str(),
                i32::from(record.enabled),
                to_json(record)?
            ],
        )?;
        Ok(())
    }

    pub fn delete_offline_cloud(&self, asset_id: &str) -> Result<bool> {
        Ok(self
            .conn
            .execute("DELETE FROM hub_offline_clouds WHERE asset_id = ?1", [asset_id])?
            > 0)
    }

    // ---- 并发同步冲突 ----

    pub fn list_hub_conflicts(&self, include_resolved: bool) -> Result<Vec<HubSyncConflict>> {
        let mut stmt = self.conn.prepare(
            "SELECT json FROM hub_sync_conflicts
             WHERE (?1 = 1 OR resolved = 0)
             ORDER BY resolved ASC, detected_at DESC, id ASC",
        )?;
        let rows = stmt.query_map([i32::from(include_resolved)], |r| r.get::<_, String>(0))?;
        rows.map(|r| from_json(&r?)).collect()
    }

    pub fn get_hub_conflict(&self, id: &str) -> Result<Option<HubSyncConflict>> {
        let json: Option<String> = self
            .conn
            .query_row("SELECT json FROM hub_sync_conflicts WHERE id = ?1", [id], |r| r.get(0))
            .optional()?;
        json.map(|j| from_json(&j)).transpose()
    }

    pub fn upsert_hub_conflict(&self, conflict: &HubSyncConflict) -> Result<()> {
        let kind = serde_json::to_value(conflict.entity_kind)?;
        self.conn.execute(
            "INSERT INTO hub_sync_conflicts (id, entity_kind, entity_id, resolved, detected_at, json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (id) DO UPDATE SET
               resolved = excluded.resolved,
               json = excluded.json",
            params![
                conflict.id,
                kind.as_str().unwrap_or("memory"),
                conflict.entity_id,
                i32::from(conflict.resolved),
                conflict.detected_at,
                to_json(conflict)?
            ],
        )?;
        Ok(())
    }

    // ---- 待同步撤销队列 ----

    pub fn insert_pending_revocation(&self, rev: &HubPendingRevocation) -> Result<()> {
        self.conn.execute(
            "INSERT INTO hub_pending_revocations (id, target_kind, target_id, auth_revision, acked, created_at, json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (id) DO UPDATE SET
               acked = excluded.acked,
               json = excluded.json",
            params![
                rev.id,
                rev.target_kind,
                rev.target_id,
                rev.auth_revision as i64,
                i32::from(rev.acked),
                rev.created_at,
                to_json(rev)?
            ],
        )?;
        Ok(())
    }

    pub fn list_pending_revocations(&self, only_unacked: bool) -> Result<Vec<HubPendingRevocation>> {
        let mut stmt = self.conn.prepare(
            "SELECT json FROM hub_pending_revocations
             WHERE (?1 = 0 OR acked = 0)
             ORDER BY auth_revision ASC, id ASC",
        )?;
        let rows = stmt.query_map([i32::from(only_unacked)], |r| r.get::<_, String>(0))?;
        rows.map(|r| from_json(&r?)).collect()
    }

    pub fn ack_hub_sync(&self, ids: &[String], now: &str) -> Result<()> {
        let tx = self.memory_transaction()?;
        for id in ids {
            self.ack_pending_revocation(id, now)?;
        }
        let remaining = self.list_pending_revocations(true)?;
        for mut client in self.list_remote_clients()? {
            let pending = remaining.iter().any(|p| p.target_id == client.id || p.revoked_client_ids.contains(&client.id));
            let state = if pending { crate::model::hub::HubSyncState::PendingSync } else { crate::model::hub::HubSyncState::Synced };
            if client.hub_sync_state != Some(state) {
                client.hub_sync_state = Some(state);
                self.upsert_remote_client(&client)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn ack_pending_revocation(&self, id: &str, acked_at: &str) -> Result<bool> {
        let json: Option<String> = self
            .conn
            .query_row("SELECT json FROM hub_pending_revocations WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .optional()?;
        let Some(json) = json else {
            return Ok(false);
        };
        let mut rec: HubPendingRevocation = from_json(&json)?;
        rec.acked = true;
        rec.acked_at = Some(acked_at.to_string());
        let updated = self.conn.execute(
            "UPDATE hub_pending_revocations SET acked = 1, json = ?2 WHERE id = ?1",
            params![id, to_json(&rec)?],
        )?;
        Ok(updated > 0)
    }

    // ---- 投递幂等记录 ----

    /// 若 `delivery_id` 尚未处理则登记并返回 `true`；重复投递返回 `false`。
    pub fn claim_hub_delivery(&self, delivery_id: &str, received_at: &str) -> Result<bool> {
        if delivery_id.trim().is_empty() {
            return Ok(false);
        }
        let inserted = self.conn.execute(
            "INSERT OR IGNORE INTO hub_processed_deliveries (delivery_id, received_at) VALUES (?1, ?2)",
            params![delivery_id, received_at],
        )?;
        Ok(inserted > 0)
    }

    pub fn has_hub_delivery(&self, delivery_id: &str) -> Result<bool> {
        let count: i64 = self.conn.query_row(
            "SELECT count(*) FROM hub_processed_deliveries WHERE delivery_id = ?1",
            [delivery_id],
            |r| r.get(0),
        )?;
        Ok(count > 0)
    }

    // ---- Hub 侧已配对桌面设备 ----

    pub fn upsert_hub_device_link(&self, link: &HubDeviceLink) -> Result<()> {
        self.conn.execute(
            "INSERT INTO hub_device_links (device_id, device_label, online, last_seen_at, json)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (device_id) DO UPDATE SET
               device_label = excluded.device_label,
               online = excluded.online,
               last_seen_at = excluded.last_seen_at,
               json = excluded.json",
            params![
                link.device_id,
                link.device_label,
                i32::from(link.online),
                link.last_seen_at,
                to_json(link)?
            ],
        )?;
        Ok(())
    }

    pub fn list_hub_device_links(&self) -> Result<Vec<HubDeviceLink>> {
        let mut stmt = self
            .conn
            .prepare("SELECT json FROM hub_device_links ORDER BY online DESC, last_seen_at DESC")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.map(|r| from_json(&r?)).collect()
    }

    pub fn set_hub_device_online(&self, device_id: &str, online: bool, seen_at: &str) -> Result<()> {
        let existing: Option<String> = self
            .conn
            .query_row(
                "SELECT json FROM hub_device_links WHERE device_id = ?1",
                [device_id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(json) = existing {
            let mut link: HubDeviceLink = from_json(&json)?;
            link.online = online;
            link.last_seen_at = seen_at.to_string();
            self.upsert_hub_device_link(&link)?;
        }
        Ok(())
    }

    pub fn delete_executor(&self, id: &str) -> Result<bool> {
        Ok(self.conn.execute("DELETE FROM executors WHERE id = ?1", [id])? > 0)
    }
}
