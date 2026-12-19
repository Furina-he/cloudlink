//! P11c 共享记忆、修订、持久化任务与交接表持久化（SQLite v11）。

use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use super::{Db, from_json, to_json};
use crate::error::{AppError, Result};
use crate::model::guard::Operation;
use crate::model::memory::{MemoryEntry, MemoryLink, MemoryMigrationStatus, MemoryNodeKind, MemoryRevision};
use crate::model::misc::IpcErrorId;
use crate::model::task::{HandoffRevision, Task, TaskStatus};
use crate::params as p;

pub const MIGRATION: &str = r#"
CREATE TABLE IF NOT EXISTS memory_entries (
    id TEXT PRIMARY KEY,
    scope TEXT NOT NULL,
    asset_id TEXT,
    project_id TEXT,
    status TEXT NOT NULL,
    legacy_source_key TEXT UNIQUE,
    updated_at TEXT NOT NULL,
    json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS memory_entries_scope ON memory_entries (scope, updated_at);
CREATE INDEX IF NOT EXISTS memory_entries_asset ON memory_entries (asset_id);
CREATE INDEX IF NOT EXISTS memory_entries_project ON memory_entries (project_id);

CREATE TABLE IF NOT EXISTS memory_revisions (
    id TEXT PRIMARY KEY,
    entry_id TEXT NOT NULL REFERENCES memory_entries (id) ON DELETE CASCADE,
    revision INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    json TEXT NOT NULL,
    UNIQUE (entry_id, revision)
);
CREATE INDEX IF NOT EXISTS memory_revisions_entry ON memory_revisions (entry_id, revision DESC);

CREATE TABLE IF NOT EXISTS tasks (
    id TEXT PRIMARY KEY,
    task_key TEXT NOT NULL UNIQUE,
    project_id TEXT,
    status TEXT NOT NULL,
    idempotency_key TEXT UNIQUE,
    updated_at TEXT NOT NULL,
    json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS tasks_status ON tasks (status, updated_at DESC);
CREATE INDEX IF NOT EXISTS tasks_project ON tasks (project_id, updated_at DESC);

CREATE TABLE IF NOT EXISTS handoff_revisions (
    id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL REFERENCES tasks (id) ON DELETE CASCADE,
    revision INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    json TEXT NOT NULL,
    UNIQUE (task_id, revision)
);
CREATE INDEX IF NOT EXISTS handoff_revisions_task ON handoff_revisions (task_id, revision DESC);
"#;

pub const RETRY_MIGRATION: &str = r#"
CREATE TABLE IF NOT EXISTS memory_imports (source_key TEXT PRIMARY KEY);
INSERT OR IGNORE INTO memory_imports SELECT legacy_source_key FROM memory_entries WHERE legacy_source_key IS NOT NULL;
CREATE TABLE IF NOT EXISTS memory_requests (
    request_key TEXT PRIMARY KEY, entry_id TEXT NOT NULL REFERENCES memory_entries(id) ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS task_requests (
    request_key TEXT PRIMARY KEY, task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE
);
INSERT OR IGNORE INTO task_requests SELECT idempotency_key, id FROM tasks WHERE idempotency_key IS NOT NULL;
INSERT OR IGNORE INTO task_requests
    SELECT json_extract(run.value, '$.idempotencyKey'), tasks.id FROM tasks, json_each(tasks.json, '$.runs') run
    WHERE json_extract(run.value, '$.idempotencyKey') IS NOT NULL;
CREATE TABLE IF NOT EXISTS memory_files (path TEXT PRIMARY KEY, markdown TEXT);
"#;

/// SQLite v16 迁移：P14 Wiki 知识关联持久化与 Hub 同步删除记录触发器（PRD §3.6、§8.8.3）。
pub const WIKI_LINKS_MIGRATION: &str = r#"
CREATE TABLE IF NOT EXISTS memory_links (
    id TEXT PRIMARY KEY,
    from_kind TEXT NOT NULL,
    from_id TEXT NOT NULL,
    to_kind TEXT NOT NULL,
    to_id TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS memory_links_from ON memory_links (from_kind, from_id);
CREATE INDEX IF NOT EXISTS memory_links_to ON memory_links (to_kind, to_id);
CREATE TRIGGER IF NOT EXISTS hub_memory_link_deleted AFTER DELETE ON memory_links BEGIN
    INSERT OR REPLACE INTO hub_deletions VALUES ('memory_link', OLD.id, json_extract(OLD.json, '$.revision') + 1);
END;
"#;

const KEY_MIGRATION: &str = "memory_migration_v1";
const KEY_ORGANIZE_META: &str = "memory_organize_meta";

// Earlier clients could clear the top-level flag while a delivery step was still unknown.
fn read_task(json: &str) -> Result<Task> {
    let mut task: Task = from_json(json)?;
    task.result_unknown |= task.status == TaskStatus::NeedsVerification || task.delivery.has_unknown();
    if task.result_unknown && !matches!(task.status, TaskStatus::Failed | TaskStatus::Cancelled) {
        task.status = TaskStatus::NeedsVerification;
    }
    Ok(task)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryOrganizeMeta {
    pub writes_since_organize: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_organized_at: Option<String>,
}

impl Db {
    // Serialize read/validate/write across the desktop and independent CLI processes.
    pub(crate) fn memory_transaction(&self) -> Result<Transaction<'_>> {
        Ok(Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?)
    }

    pub(crate) fn queue_memory_file(&self, path: &str, markdown: Option<&str>) -> Result<()> {
        self.conn.execute(
            "INSERT INTO memory_files VALUES (?1, ?2) ON CONFLICT(path) DO UPDATE SET markdown = excluded.markdown",
            params![path, markdown],
        )?;
        Ok(())
    }

    pub(crate) fn pending_files(&self) -> Result<Vec<(String, Option<String>)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT path, markdown FROM memory_files ORDER BY markdown IS NULL")?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn memory_sync_pending(&self) -> Result<bool> {
        Ok(self.get_kv("memory_sync_pending")?.unwrap_or(false))
    }

    pub(crate) fn set_memory_sync_pending(&self, pending: bool) -> Result<()> {
        if !pending {
            self.conn.execute("DELETE FROM memory_files", [])?;
        }
        self.put_kv("memory_sync_pending", &pending)
    }

    pub(crate) fn memory_imported(&self, key: &str) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM memory_imports WHERE source_key=?1)",
            [key],
            |r| r.get(0),
        )?)
    }

    pub(crate) fn record_memory_request(&self, key: &str, id: &str) -> Result<()> {
        self.conn
            .execute("INSERT INTO memory_requests VALUES (?1, ?2)", [key, id])?;
        Ok(())
    }

    pub(crate) fn memory_request(&self, key: &str) -> Result<Option<MemoryEntry>> {
        let id: Option<String> = self
            .conn
            .query_row(
                "SELECT entry_id FROM memory_requests WHERE request_key=?1",
                [key],
                |r| r.get(0),
            )
            .optional()?;
        id.map(|id| self.require_memory_entry(&id)).transpose()
    }

    pub(crate) fn record_task_request(&self, key: &str, id: &str) -> Result<()> {
        self.conn
            .execute("INSERT INTO task_requests VALUES (?1, ?2)", [key, id])?;
        Ok(())
    }

    // ---- 记忆元数据（迁移与 L2 计数）----

    pub fn get_memory_migration(&self) -> Result<MemoryMigrationStatus> {
        Ok(self.get_kv(KEY_MIGRATION)?.unwrap_or_default())
    }

    pub fn put_memory_migration(&self, status: &MemoryMigrationStatus) -> Result<()> {
        self.put_kv(KEY_MIGRATION, status)
    }

    pub fn get_memory_organize_meta(&self) -> Result<MemoryOrganizeMeta> {
        Ok(self.get_kv(KEY_ORGANIZE_META)?.unwrap_or_default())
    }

    pub fn put_memory_organize_meta(&self, meta: &MemoryOrganizeMeta) -> Result<()> {
        self.put_kv(KEY_ORGANIZE_META, meta)
    }

    // ---- 共享记忆条目与修订 ----

    pub fn list_memory_entries(&self) -> Result<Vec<MemoryEntry>> {
        let mut stmt = self
            .conn
            .prepare("SELECT json FROM memory_entries ORDER BY updated_at DESC, id DESC")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.map(|r| from_json(&r?)).collect()
    }

    pub fn get_memory_entry(&self, id: &str) -> Result<Option<MemoryEntry>> {
        let json: Option<String> = self
            .conn
            .query_row("SELECT json FROM memory_entries WHERE id = ?1", [id], |r| r.get(0))
            .optional()?;
        json.map(|j| from_json(&j)).transpose()
    }

    pub fn require_memory_entry(&self, id: &str) -> Result<MemoryEntry> {
        self.get_memory_entry(id)?
            .ok_or_else(|| AppError::ipc_with(IpcErrorId::NotFound, p! {"id" => id}))
    }

    pub fn get_memory_by_legacy_key(&self, key: &str) -> Result<Option<MemoryEntry>> {
        let json: Option<String> = self
            .conn
            .query_row(
                "SELECT json FROM memory_entries WHERE legacy_source_key = ?1",
                [key],
                |r| r.get(0),
            )
            .optional()?;
        json.map(|j| from_json(&j)).transpose()
    }

    pub(crate) fn upsert_memory_entry_with_revision(&self, entry: &MemoryEntry, rev: &MemoryRevision) -> Result<()> {
        if let Some(key) = &entry.legacy_source_key {
            self.conn
                .execute("INSERT OR IGNORE INTO memory_imports VALUES (?1)", [key])?;
        }
        self.conn.execute(
            "INSERT INTO memory_entries (id, scope, asset_id, project_id, status, legacy_source_key, updated_at, json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (id) DO UPDATE SET
               scope = excluded.scope,
               asset_id = excluded.asset_id,
               project_id = excluded.project_id,
               status = excluded.status,
               legacy_source_key = COALESCE(memory_entries.legacy_source_key, excluded.legacy_source_key),
               updated_at = excluded.updated_at,
               json = excluded.json",
            params![
                entry.id,
                entry.scope.as_str(),
                entry.asset_id,
                entry.project_id,
                entry.status.as_str(),
                entry.legacy_source_key,
                entry.updated_at,
                to_json(entry)?,
            ],
        )?;
        self.conn.execute(
            "INSERT INTO memory_revisions (id, entry_id, revision, created_at, json)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![rev.id, rev.entry_id, rev.revision as i64, rev.created_at, to_json(rev)?],
        )?;
        Ok(())
    }

    /// 仅更新状态/过期标记（如 L1 维护标为可能过期），不新建用户正文修订。
    pub fn update_memory_entry_metadata(&self, entry: &MemoryEntry) -> Result<()> {
        self.conn.execute(
            "UPDATE memory_entries SET status = ?2, updated_at = ?3, json = ?4 WHERE id = ?1",
            params![entry.id, entry.status.as_str(), entry.updated_at, to_json(entry)?],
        )?;
        Ok(())
    }

    /// Hub 同步路径写入记忆条目（幂等 upsert）
    pub fn upsert_memory_entry_synced(&self, entry: &MemoryEntry) -> Result<()> {
        self.conn.execute(
            "INSERT INTO memory_entries (id, scope, asset_id, project_id, status, legacy_source_key, updated_at, json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (id) DO UPDATE SET
               scope = excluded.scope,
               asset_id = excluded.asset_id,
               project_id = excluded.project_id,
               status = excluded.status,
               legacy_source_key = COALESCE(memory_entries.legacy_source_key, excluded.legacy_source_key),
               updated_at = excluded.updated_at,
               json = excluded.json",
            params![
                entry.id,
                entry.scope.as_str(),
                entry.asset_id,
                entry.project_id,
                entry.status.as_str(),
                entry.legacy_source_key,
                entry.updated_at,
                to_json(entry)?,
            ],
        )?;
        Ok(())
    }

    /// Only the Hub cache follows changes in the desktop's authorized link projection.
    pub(crate) fn upsert_hub_revision_projection(&self, rev: &MemoryRevision) -> Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO memory_revisions (id, entry_id, revision, created_at, json)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET json = json_set(memory_revisions.json, '$.links', json_extract(excluded.json, '$.links'))
             WHERE json_extract(memory_revisions.json, '$.links') IS NOT json_extract(excluded.json, '$.links')",
            params![rev.id, rev.entry_id, rev.revision as i64, rev.created_at, to_json(rev)?],
        )?;
        Ok(())
    }

    /// Hub 同步路径幂等写入不可变记忆修订
    pub fn insert_memory_revision_ignore(&self, rev: &MemoryRevision) -> Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO memory_revisions (id, entry_id, revision, created_at, json)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![rev.id, rev.entry_id, rev.revision as i64, rev.created_at, to_json(rev)?],
        )?;
        Ok(())
    }

    /// Hub 同步路径幂等写入不可变交接修订
    pub fn insert_handoff_revision_ignore(&self, rev: &HandoffRevision) -> Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO handoff_revisions (id, task_id, revision, created_at, json)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![rev.id, rev.task_id, rev.revision as i64, rev.created_at, to_json(rev)?],
        )?;
        Ok(())
    }

    pub fn delete_memory_entry(&self, id: &str) -> Result<bool> {
        Ok(self.conn.execute("DELETE FROM memory_entries WHERE id = ?1", [id])? > 0)
    }

    pub fn list_memory_revisions(&self, entry_id: &str) -> Result<Vec<MemoryRevision>> {
        let mut stmt = self
            .conn
            .prepare("SELECT json FROM memory_revisions WHERE entry_id = ?1 ORDER BY revision DESC")?;
        let rows = stmt.query_map([entry_id], |r| r.get::<_, String>(0))?;
        rows.map(|r| from_json(&r?)).collect()
    }

    pub fn get_memory_revision(&self, entry_id: &str, revision: u64) -> Result<Option<MemoryRevision>> {
        let json: Option<String> = self
            .conn
            .query_row(
                "SELECT json FROM memory_revisions WHERE entry_id = ?1 AND revision = ?2",
                params![entry_id, revision as i64],
                |r| r.get(0),
            )
            .optional()?;
        json.map(|j| from_json(&j)).transpose()
    }

    // ---- P14 Wiki 知识关联 ----

    pub fn list_memory_links(&self) -> Result<Vec<MemoryLink>> {
        let mut stmt = self
            .conn
            .prepare("SELECT json FROM memory_links ORDER BY updated_at DESC, id ASC")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.map(|r| from_json(&r?)).collect()
    }

    pub fn list_memory_links_for_node(&self, kind: MemoryNodeKind, id: &str) -> Result<Vec<MemoryLink>> {
        let k = kind.as_str();
        let mut stmt = self.conn.prepare(
            "SELECT json FROM memory_links
             WHERE (from_kind = ?1 AND from_id = ?2) OR (to_kind = ?1 AND to_id = ?2)
             ORDER BY updated_at DESC, id ASC",
        )?;
        let rows = stmt.query_map(params![k, id], |r| r.get::<_, String>(0))?;
        rows.map(|r| from_json(&r?)).collect()
    }

    pub fn get_memory_link(&self, id: &str) -> Result<Option<MemoryLink>> {
        let json: Option<String> = self
            .conn
            .query_row("SELECT json FROM memory_links WHERE id = ?1", [id], |r| r.get(0))
            .optional()?;
        json.map(|j| from_json(&j)).transpose()
    }

    pub fn upsert_memory_link(&self, link: &MemoryLink) -> Result<()> {
        self.conn.execute(
            "DELETE FROM hub_deletions WHERE kind = 'memory_link' AND id = ?1 AND revision <= ?2",
            params![link.id, link.revision as i64],
        )?;
        self.conn.execute(
            "INSERT INTO memory_links (id, from_kind, from_id, to_kind, to_id, updated_at, json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (id) DO UPDATE SET
               from_kind = excluded.from_kind,
               from_id = excluded.from_id,
               to_kind = excluded.to_kind,
               to_id = excluded.to_id,
               updated_at = excluded.updated_at,
               json = excluded.json",
            params![
                link.id,
                link.from_kind.as_str(),
                link.from_id,
                link.to_kind.as_str(),
                link.to_id,
                link.updated_at,
                to_json(link)?,
            ],
        )?;
        Ok(())
    }

    pub fn delete_memory_link(&self, id: &str) -> Result<bool> {
        Ok(self
            .conn
            .execute("DELETE FROM memory_links WHERE id = ?1", [id])?
            > 0)
    }

    pub fn delete_memory_links_for_node(&self, kind: MemoryNodeKind, id: &str) -> Result<usize> {
        let k = kind.as_str();
        Ok(self.conn.execute(
            "DELETE FROM memory_links WHERE (from_kind = ?1 AND from_id = ?2) OR (to_kind = ?1 AND to_id = ?2)",
            params![k, id],
        )?)
    }

    // ---- 持久化任务与交接修订 ----

    pub fn list_tasks(&self) -> Result<Vec<Task>> {
        let mut stmt = self
            .conn
            .prepare("SELECT json FROM tasks ORDER BY updated_at DESC, id DESC")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.map(|r| read_task(&r?)).collect()
    }

    pub fn get_task(&self, id: &str) -> Result<Option<Task>> {
        let json: Option<String> = self
            .conn
            .query_row("SELECT json FROM tasks WHERE id = ?1", [id], |r| r.get(0))
            .optional()?;
        json.map(|j| read_task(&j)).transpose()
    }

    pub fn get_task_by_idempotency_key(&self, key: &str) -> Result<Option<Task>> {
        let json: Option<String> = self
            .conn
            .query_row(
                "SELECT json FROM tasks JOIN task_requests ON tasks.id = task_requests.task_id WHERE request_key = ?1",
                [key],
                |r| r.get(0),
            )
            .optional()?;
        json.map(|j| read_task(&j)).transpose()
    }

    pub fn require_task(&self, id: &str) -> Result<Task> {
        self.get_task(id)?
            .ok_or_else(|| AppError::ipc_with(IpcErrorId::NotFound, p! {"id" => id}))
    }

    pub fn upsert_task(&self, task: &Task) -> Result<()> {
        self.upsert_task_with_handoff(task, None)
    }

    pub(crate) fn upsert_task_with_handoff(&self, task: &Task, rev: Option<&HandoffRevision>) -> Result<()> {
        self.conn.execute(
            "INSERT INTO tasks (id, task_key, project_id, status, idempotency_key, updated_at, json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (id) DO UPDATE SET
               task_key = excluded.task_key,
               project_id = excluded.project_id,
               status = excluded.status,
               idempotency_key = COALESCE(tasks.idempotency_key, excluded.idempotency_key),
               updated_at = excluded.updated_at,
               json = excluded.json",
            params![
                task.id,
                task.task_key,
                task.project_id,
                task.status.as_str(),
                task.idempotency_key,
                task.updated_at,
                to_json(task)?,
            ],
        )?;
        if let Some(rev) = rev {
            self.conn.execute(
                "INSERT INTO handoff_revisions (id, task_id, revision, created_at, json)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![rev.id, rev.task_id, rev.revision as i64, rev.created_at, to_json(rev)?],
            )?;
        }
        Ok(())
    }

    pub fn delete_task(&self, id: &str) -> Result<bool> {
        Ok(self.conn.execute("DELETE FROM tasks WHERE id = ?1", [id])? > 0)
    }

    pub fn list_handoff_revisions(&self, task_id: &str) -> Result<Vec<HandoffRevision>> {
        let mut stmt = self
            .conn
            .prepare("SELECT json FROM handoff_revisions WHERE task_id = ?1 ORDER BY revision DESC")?;
        let rows = stmt.query_map([task_id], |r| r.get::<_, String>(0))?;
        rows.map(|r| from_json(&r?)).collect()
    }

    pub(crate) fn task_operations(&self, task: &Task) -> Result<Vec<Operation>> {
        if task.operation_ids.is_empty() && task.id.is_empty() {
            return Ok(Vec::new());
        }
        let project_asset = task.project_id.as_deref().map(|pid| format!("project:{pid}"));
        let mut stmt = self.conn.prepare(
            "SELECT json FROM operations
             WHERE (id IN (SELECT value FROM json_each(?1)) OR json_extract(json, '$.taskId') = ?3)
               AND (asset_id IN (SELECT value FROM json_each(?2)) OR (?4 IS NOT NULL AND asset_id = ?4))
             ORDER BY at DESC, id DESC",
        )?;
        let rows = stmt.query_map(
            params![
                to_json(&task.operation_ids)?,
                to_json(&task.asset_ids)?,
                &task.id,
                project_asset,
            ],
            |r| r.get::<_, String>(0),
        )?;
        rows.map(|row| from_json(&row?)).collect()
    }
}
