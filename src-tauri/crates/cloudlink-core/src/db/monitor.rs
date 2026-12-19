//! P15a 持续监测探针状态持久化（SQLite v17）。
//! 新建、升级和导入的服务器均不写入或默认 `enabled = 0, state = 'disabled'`，保证默认关闭。

use rusqlite::{OptionalExtension, params};

use super::{Db, from_json, to_json};
use crate::error::Result;
use crate::model::monitor::ServerMonitorStatus;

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
}
