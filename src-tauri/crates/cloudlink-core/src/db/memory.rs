//! P11c 共享记忆、修订、持久化任务与交接表持久化（SQLite v11）。

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::{Db, from_json, to_json};
use crate::error::{AppError, Result};
use crate::model::guard::Operation;
use crate::model::memory::{MemoryEntry, MemoryMigrationStatus, MemoryRevision};
use crate::model::misc::IpcErrorId;
use crate::model::task::{HandoffRevision, Task};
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

const KEY_MIGRATION: &str = "memory_migration_v1";
const KEY_ORGANIZE_META: &str = "memory_organize_meta";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryOrganizeMeta {
    pub writes_since_organize: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_organized_at: Option<String>,
}

impl Db {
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

    pub fn upsert_memory_entry_with_revision(&self, entry: &MemoryEntry, rev: &MemoryRevision) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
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
        tx.execute(
            "INSERT INTO memory_revisions (id, entry_id, revision, created_at, json)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![rev.id, rev.entry_id, rev.revision as i64, rev.created_at, to_json(rev)?],
        )?;
        tx.commit()?;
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

    // ---- 持久化任务与交接修订 ----

    pub fn list_tasks(&self) -> Result<Vec<Task>> {
        let mut stmt = self
            .conn
            .prepare("SELECT json FROM tasks ORDER BY updated_at DESC, id DESC")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.map(|r| from_json(&r?)).collect()
    }

    pub fn get_task(&self, id: &str) -> Result<Option<Task>> {
        let json: Option<String> = self
            .conn
            .query_row("SELECT json FROM tasks WHERE id = ?1", [id], |r| r.get(0))
            .optional()?;
        json.map(|j| from_json(&j)).transpose()
    }

    pub fn get_task_by_idempotency_key(&self, key: &str) -> Result<Option<Task>> {
        let json: Option<String> = self
            .conn
            .query_row("SELECT json FROM tasks WHERE idempotency_key = ?1", [key], |r| r.get(0))
            .optional()?;
        json.map(|j| from_json(&j)).transpose()
    }

    pub fn require_task(&self, id: &str) -> Result<Task> {
        self.get_task(id)?
            .ok_or_else(|| AppError::ipc_with(IpcErrorId::NotFound, p! {"id" => id}))
    }

    pub fn upsert_task_with_handoff(&self, task: &Task, rev: Option<&HandoffRevision>) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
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
            tx.execute(
                "INSERT INTO handoff_revisions (id, task_id, revision, created_at, json)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![rev.id, rev.task_id, rev.revision as i64, rev.created_at, to_json(rev)?],
            )?;
        }
        tx.commit()?;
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

    /// 读取指定资源集合的近期操作记录（用于任务详情与断线恢复）
    pub fn list_recent_operations_for_assets(&self, asset_ids: &[String], limit: u32) -> Result<Vec<Operation>> {
        if asset_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut stmt = self
            .conn
            .prepare("SELECT asset_id, json FROM operations ORDER BY at DESC, id DESC LIMIT ?1")?;
        let scan = (limit as i64).saturating_mul(10).max(200);
        let rows = stmt.query_map([scan], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (asset_id, json) = row?;
            if asset_ids.contains(&asset_id) {
                out.push(from_json(&json)?);
                if out.len() >= limit as usize {
                    break;
                }
            }
        }
        Ok(out)
    }
}
