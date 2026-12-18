//! P12 远程接入（客户端、OAuth 2.1 DCR/PKCE/令牌/会话）、全局执行偏好与执行端持久化（SQLite v13）。
//! 明文令牌与 Named Tunnel Token 永不写入此表：令牌只存 SHA-256 摘要，隧道 Token 存入系统凭据库。

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::{Db, from_json, to_json};
use crate::error::{AppError, Result};
use crate::model::delegation::{Executor, GlobalExecutionConfig};
use crate::model::misc::IpcErrorId;
use crate::model::remote::{RemoteConfig, RemoteClient};
use crate::params as p;

pub const KEY_REMOTE_CONFIG: &str = "remote_config";
pub const KEY_EXECUTION_CONFIG: &str = "execution_config";

/// SQLite v13 迁移：远程客户端、OAuth 2.1 状态与执行端表；旧用户均以关闭/空列表起步。
pub const MIGRATION: &str = r#"
CREATE TABLE IF NOT EXISTS remote_clients (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    revoked INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL,
    json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS remote_clients_revoked ON remote_clients (revoked, updated_at DESC);

CREATE TABLE IF NOT EXISTS remote_oauth_clients (
    client_id TEXT PRIMARY KEY,
    created_at TEXT NOT NULL,
    json TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS remote_oauth_codes (
    code_hash TEXT PRIMARY KEY,
    expires_at INTEGER NOT NULL,
    used INTEGER NOT NULL DEFAULT 0,
    json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS remote_oauth_codes_exp ON remote_oauth_codes (expires_at);

CREATE TABLE IF NOT EXISTS remote_tokens (
    token_hash TEXT PRIMARY KEY,
    client_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    revoked INTEGER NOT NULL DEFAULT 0,
    expires_at INTEGER,
    json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS remote_tokens_client ON remote_tokens (client_id, revoked);

CREATE TABLE IF NOT EXISTS remote_sessions (
    session_id TEXT PRIMARY KEY,
    client_id TEXT NOT NULL,
    revoked INTEGER NOT NULL DEFAULT 0,
    expires_at INTEGER NOT NULL,
    json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS remote_sessions_client ON remote_sessions (client_id, revoked);

CREATE TABLE IF NOT EXISTS executors (
    id TEXT PRIMARY KEY,
    env_id TEXT NOT NULL,
    agent TEXT NOT NULL,
    json TEXT NOT NULL
);
"#;

/// RFC 7591 动态注册的 OAuth 客户端记录
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthRegisteredClient {
    pub client_id: String,
    pub client_name: String,
    pub redirect_uris: Vec<String>,
    pub remote_client_id: Option<String>,
    pub token_endpoint_auth_method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret_hash: Option<String>,
    pub created_at: String,
}

/// 一次性 OAuth 2.1 PKCE 授权码记录（仅存哈希，S256 强制校验）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthAuthCodeRecord {
    pub code_hash: String,
    pub oauth_client_id: String,
    pub remote_client_id: String,
    pub redirect_uri: String,
    pub code_challenge: String,
    pub code_challenge_method: String,
    pub scope: String,
    pub resource: Option<String>,
    pub expires_at: i64,
    pub used: bool,
    pub created_at: String,
}

/// 令牌记录（Bearer / OAuth access / OAuth refresh / 一次性配对码 / P14d 专属地址密钥）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RemoteTokenKind {
    Bearer,
    OauthAccess,
    OauthRefresh,
    PairingCode,
    DirectUrl,
}

impl RemoteTokenKind {
    pub fn as_str(self) -> &'static str {
        match self {
            RemoteTokenKind::Bearer => "bearer",
            RemoteTokenKind::OauthAccess => "oauth-access",
            RemoteTokenKind::OauthRefresh => "oauth-refresh",
            RemoteTokenKind::PairingCode => "pairing-code",
            RemoteTokenKind::DirectUrl => "direct-url",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteTokenRecord {
    pub token_hash: String,
    pub client_id: String,
    pub kind: RemoteTokenKind,
    pub scope: String,
    pub revoked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<String>,
}

/// MCP Streamable HTTP 会话记录
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteSessionRecord {
    pub session_id: String,
    pub client_id: String,
    pub protocol_version: String,
    pub supports_elicitation: bool,
    pub revoked: bool,
    pub expires_at: i64,
    pub created_at: String,
    pub last_seen_at: String,
}

impl Db {
    // ---- 远程接入配置 ----

    pub fn get_remote_config(&self) -> Result<RemoteConfig> {
        Ok(self.get_kv(KEY_REMOTE_CONFIG)?.unwrap_or_default())
    }

    pub fn put_remote_config(&self, config: &RemoteConfig) -> Result<()> {
        self.put_kv(KEY_REMOTE_CONFIG, config)
    }

    // ---- 全局任务执行偏好 ----

    pub fn get_execution_config(&self) -> Result<GlobalExecutionConfig> {
        Ok(self.get_kv(KEY_EXECUTION_CONFIG)?.unwrap_or_default())
    }

    pub fn put_execution_config(&self, config: &GlobalExecutionConfig) -> Result<()> {
        self.put_kv(KEY_EXECUTION_CONFIG, config)
    }

    // ---- 远程客户端 ----

    pub fn list_remote_clients(&self) -> Result<Vec<RemoteClient>> {
        let mut stmt = self
            .conn
            .prepare("SELECT json FROM remote_clients ORDER BY revoked ASC, updated_at DESC, id ASC")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.map(|r| from_json(&r?)).collect()
    }

    pub fn get_remote_client(&self, id: &str) -> Result<Option<RemoteClient>> {
        let json: Option<String> = self
            .conn
            .query_row("SELECT json FROM remote_clients WHERE id = ?1", [id], |r| r.get(0))
            .optional()?;
        json.map(|j| from_json(&j)).transpose()
    }

    pub fn require_remote_client(&self, id: &str) -> Result<RemoteClient> {
        self.get_remote_client(id)?
            .ok_or_else(|| AppError::ipc_with(IpcErrorId::NotFound, p! {"id" => id}))
    }

    pub fn upsert_remote_client(&self, client: &RemoteClient) -> Result<()> {
        self.conn.execute(
            "INSERT INTO remote_clients (id, name, revoked, updated_at, json)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (id) DO UPDATE SET
               name = excluded.name,
               revoked = excluded.revoked,
               updated_at = excluded.updated_at,
               json = excluded.json",
            params![
                client.id,
                client.name,
                i32::from(client.revoked),
                client.updated_at,
                to_json(client)?
            ],
        )?;
        Ok(())
    }

    // ---- OAuth 2.1 动态注册、授权码、令牌与会话 ----

    pub fn upsert_oauth_client(&self, record: &OAuthRegisteredClient) -> Result<()> {
        self.conn.execute(
            "INSERT INTO remote_oauth_clients (client_id, created_at, json)
             VALUES (?1, ?2, ?3)
             ON CONFLICT (client_id) DO UPDATE SET json = excluded.json",
            params![record.client_id, record.created_at, to_json(record)?],
        )?;
        Ok(())
    }

    pub fn get_oauth_client(&self, client_id: &str) -> Result<Option<OAuthRegisteredClient>> {
        let json: Option<String> = self
            .conn
            .query_row(
                "SELECT json FROM remote_oauth_clients WHERE client_id = ?1",
                [client_id],
                |r| r.get(0),
            )
            .optional()?;
        json.map(|j| from_json(&j)).transpose()
    }

    pub fn insert_oauth_code(&self, record: &OAuthAuthCodeRecord) -> Result<()> {
        self.conn.execute(
            "INSERT INTO remote_oauth_codes (code_hash, expires_at, used, json)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                record.code_hash,
                record.expires_at,
                i32::from(record.used),
                to_json(record)?
            ],
        )?;
        Ok(())
    }

    /// 原子消费一次性授权码（防止重放，失败返回 None）
    pub fn consume_oauth_code(&self, code_hash: &str, now_secs: i64) -> Result<Option<OAuthAuthCodeRecord>> {
        let tx = self.conn.unchecked_transaction()?;
        let row: Option<(String, i64, i32)> = tx
            .query_row(
                "SELECT json, expires_at, used FROM remote_oauth_codes WHERE code_hash = ?1",
                [code_hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((json, expires_at, used)) = row else {
            tx.commit()?;
            return Ok(None);
        };
        if used != 0 || expires_at < now_secs {
            tx.commit()?;
            return Ok(None);
        }
        let mut record: OAuthAuthCodeRecord = from_json(&json)?;
        record.used = true;
        tx.execute(
            "UPDATE remote_oauth_codes SET used = 1, json = ?2 WHERE code_hash = ?1",
            params![code_hash, to_json(&record)?],
        )?;
        tx.commit()?;
        Ok(Some(record))
    }

    pub fn insert_remote_token(&self, record: &RemoteTokenRecord) -> Result<()> {
        self.conn.execute(
            "INSERT INTO remote_tokens (token_hash, client_id, kind, revoked, expires_at, json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (token_hash) DO UPDATE SET
               revoked = excluded.revoked,
               expires_at = excluded.expires_at,
               json = excluded.json",
            params![
                record.token_hash,
                record.client_id,
                record.kind.as_str(),
                i32::from(record.revoked),
                record.expires_at,
                to_json(record)?
            ],
        )?;
        Ok(())
    }

    pub fn list_active_remote_tokens(&self, kind: Option<RemoteTokenKind>) -> Result<Vec<RemoteTokenRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT json FROM remote_tokens
             WHERE revoked = 0 AND (?1 IS NULL OR kind = ?1)",
        )?;
        let rows = stmt.query_map(params![kind.map(RemoteTokenKind::as_str)], |r| {
            r.get::<_, String>(0)
        })?;
        rows.map(|r| from_json(&r?)).collect()
    }

    pub fn list_active_token_hashes_for_client(&self, client_id: &str) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT token_hash FROM remote_tokens WHERE client_id = ?1 AND revoked = 0")?;
        let rows = stmt.query_map([client_id], |r| r.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<_>>().map_err(Into::into)
    }

    pub fn get_remote_token_record(&self, token_hash: &str) -> Result<Option<RemoteTokenRecord>> {
        let json: Option<String> = self
            .conn
            .query_row(
                "SELECT json FROM remote_tokens WHERE token_hash = ?1",
                [token_hash],
                |r| r.get(0),
            )
            .optional()?;
        json.map(|j| from_json(&j)).transpose()
    }

    pub fn revoke_sessions_for_client(&self, client_id: &str) -> Result<u32> {
        let updated = self.conn.execute(
            "UPDATE remote_sessions SET revoked = 1, json = json_set(json, '$.revoked', json('true'))
             WHERE client_id = ?1 AND revoked = 0",
            [client_id],
        )?;
        Ok(updated as u32)
    }

    pub fn revoke_remote_token(&self, token_hash: &str) -> Result<bool> {
        let json: Option<String> = self
            .conn
            .query_row(
                "SELECT json FROM remote_tokens WHERE token_hash = ?1",
                [token_hash],
                |r| r.get(0),
            )
            .optional()?;
        let Some(json) = json else {
            return Ok(false);
        };
        let mut record: RemoteTokenRecord = from_json(&json)?;
        record.revoked = true;
        let updated = self.conn.execute(
            "UPDATE remote_tokens SET revoked = 1, json = ?2 WHERE token_hash = ?1",
            params![token_hash, to_json(&record)?],
        )?;
        Ok(updated > 0)
    }

    pub fn revoke_tokens_for_client(&self, client_id: &str) -> Result<u32> {
        let mut stmt = self
            .conn
            .prepare("SELECT token_hash, json FROM remote_tokens WHERE client_id = ?1 AND revoked = 0")?;
        let pairs: Vec<(String, String)> = stmt
            .query_map([client_id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        drop(stmt);
        let mut count = 0u32;
        for (hash, json) in pairs {
            let mut rec: RemoteTokenRecord = from_json(&json)?;
            rec.revoked = true;
            self.conn.execute(
                "UPDATE remote_tokens SET revoked = 1, json = ?2 WHERE token_hash = ?1",
                params![hash, to_json(&rec)?],
            )?;
            count += 1;
        }
        self.conn.execute(
            "UPDATE remote_sessions SET revoked = 1, json = json_set(json, '$.revoked', json('true'))
             WHERE client_id = ?1 AND revoked = 0",
            [client_id],
        )?;
        Ok(count)
    }

    pub fn revoke_all_remote_tokens(&self) -> Result<u32> {
        let mut stmt = self
            .conn
            .prepare("SELECT token_hash, json FROM remote_tokens WHERE revoked = 0")?;
        let pairs: Vec<(String, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        drop(stmt);
        let mut count = 0u32;
        for (hash, json) in pairs {
            let mut rec: RemoteTokenRecord = from_json(&json)?;
            rec.revoked = true;
            self.conn.execute(
                "UPDATE remote_tokens SET revoked = 1, json = ?2 WHERE token_hash = ?1",
                params![hash, to_json(&rec)?],
            )?;
            count += 1;
        }
        self.conn.execute(
            "UPDATE remote_sessions SET revoked = 1, json = json_set(json, '$.revoked', json('true'))
             WHERE revoked = 0",
            [],
        )?;
        self.conn
            .execute("UPDATE remote_oauth_codes SET used = 1 WHERE used = 0", [])?;
        Ok(count)
    }

    pub fn upsert_remote_session(&self, session: &RemoteSessionRecord) -> Result<()> {
        self.conn.execute(
            "INSERT INTO remote_sessions (session_id, client_id, revoked, expires_at, json)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (session_id) DO UPDATE SET
               revoked = excluded.revoked,
               expires_at = excluded.expires_at,
               json = excluded.json",
            params![
                session.session_id,
                session.client_id,
                i32::from(session.revoked),
                session.expires_at,
                to_json(session)?
            ],
        )?;
        Ok(())
    }

    pub fn get_remote_session(&self, session_id: &str) -> Result<Option<RemoteSessionRecord>> {
        let json: Option<String> = self
            .conn
            .query_row(
                "SELECT json FROM remote_sessions WHERE session_id = ?1",
                [session_id],
                |r| r.get(0),
            )
            .optional()?;
        json.map(|j| from_json(&j)).transpose()
    }

    pub fn revoke_remote_session(&self, session_id: &str) -> Result<bool> {
        let updated = self.conn.execute(
            "UPDATE remote_sessions SET revoked = 1, json = json_set(json, '$.revoked', json('true'))
             WHERE session_id = ?1",
            [session_id],
        )?;
        Ok(updated > 0)
    }

    // ---- 执行端 ----

    pub fn list_executors(&self) -> Result<Vec<Executor>> {
        let mut stmt = self
            .conn
            .prepare("SELECT json FROM executors ORDER BY env_id ASC, agent ASC, id ASC")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.map(|r| from_json(&r?).map(Executor::restrict_unverified_remote)).collect()
    }

    pub fn get_executor(&self, id: &str) -> Result<Option<Executor>> {
        let json: Option<String> = self
            .conn
            .query_row("SELECT json FROM executors WHERE id = ?1", [id], |r| r.get(0))
            .optional()?;
        json.map(|j| from_json(&j).map(Executor::restrict_unverified_remote)).transpose()
    }

    pub fn upsert_executor(&self, executor: &Executor) -> Result<()> {
        let agent = serde_json::to_value(executor.agent)?;
        self.conn.execute(
            "INSERT INTO executors (id, env_id, agent, json)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (id) DO UPDATE SET
               env_id = excluded.env_id,
               agent = excluded.agent,
               json = excluded.json",
            params![
                executor.id,
                executor.env_id.as_str(),
                agent.as_str().unwrap_or(""),
                to_json(executor)?
            ],
        )?;
        Ok(())
    }

    pub fn replace_executors(&self, executors: &[Executor]) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM executors", [])?;
        for ex in executors {
            let agent = serde_json::to_value(ex.agent)?;
            tx.execute(
                "INSERT INTO executors (id, env_id, agent, json) VALUES (?1, ?2, ?3, ?4)",
                params![
                    ex.id,
                    ex.env_id.as_str(),
                    agent.as_str().unwrap_or(""),
                    to_json(ex)?
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}
