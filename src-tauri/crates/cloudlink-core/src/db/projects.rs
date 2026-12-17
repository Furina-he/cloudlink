//! P11b 项目表持久化（SQLite v10）：以稳定 ID 为主键，允许同名项目共存。

use rusqlite::{OptionalExtension, params};

use super::{Db, from_json, to_json};
use crate::error::{AppError, Result};
use crate::model::misc::IpcErrorId;
use crate::model::project::Project;
use crate::params as p;

pub const MIGRATION: &str = r#"
CREATE TABLE IF NOT EXISTS projects (
    id TEXT PRIMARY KEY,
    created_at TEXT NOT NULL,
    json TEXT NOT NULL
);
"#;

impl Db {
    pub fn list_projects(&self) -> Result<Vec<Project>> {
        let mut stmt = self
            .conn
            .prepare("SELECT json FROM projects ORDER BY created_at, id")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.map(|r| from_json(&r?)).collect()
    }

    pub fn get_project(&self, id: &str) -> Result<Option<Project>> {
        let json: Option<String> = self
            .conn
            .query_row("SELECT json FROM projects WHERE id = ?1", [id], |r| r.get(0))
            .optional()?;
        json.map(|j| from_json(&j)).transpose()
    }

    pub fn require_project(&self, id: &str) -> Result<Project> {
        self.get_project(id)?
            .ok_or_else(|| AppError::ipc_with(IpcErrorId::NotFound, p! {"id" => id}))
    }

    pub fn upsert_project(&self, project: &Project) -> Result<()> {
        self.conn.execute(
            "INSERT INTO projects (id, created_at, json) VALUES (?1, ?2, ?3)
             ON CONFLICT (id) DO UPDATE SET json = excluded.json",
            params![project.id, project.created_at, to_json(project)?],
        )?;
        Ok(())
    }

    pub fn delete_project(&self, id: &str) -> Result<bool> {
        Ok(self.conn.execute("DELETE FROM projects WHERE id = ?1", [id])? > 0)
    }
}
