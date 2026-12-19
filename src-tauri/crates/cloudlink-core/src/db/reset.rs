//! A reset intent survives crashes. Vault cleanup receipts are never discarded before deletion succeeds.

use super::Db;
use crate::error::{AppError, Result};
use crate::model::misc::{IpcErrorId, Settings};

const RESET_PENDING: &str = "reset_pending";

impl Db {
    pub fn reset_pending(&self) -> Result<bool> {
        Ok(self.get_kv(RESET_PENDING)?.unwrap_or(false))
    }

    pub fn begin_reset(&self) -> Result<()> {
        self.put_kv(RESET_PENDING, &true)
    }

    /// File cleanup must have completed first. Retain environment/settings data until finalization,
    /// so a failed vault cleanup can be retried on this launch or after reopening the application.
    pub fn reset_domain(&self) -> Result<()> {
        if !self.reset_pending()? {
            return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
        }
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT OR IGNORE INTO password_cleanup(key) SELECT key FROM password_refs",
            [],
        )?;
        for table in [
            "hub_task_versions",
            "hub_device_links",
            "hub_processed_deliveries",
            "hub_pending_revocations",
            "hub_sync_conflicts",
            "hub_offline_clouds",
            "hub_offline_servers",
            "remote_sessions",
            "remote_tokens",
            "remote_oauth_codes",
            "remote_oauth_clients",
            "remote_clients",
            "executors",
            "inclusions",
            "deliveries",
            "targets",
            "probe_results",
            "probe_snapshots",
            "generated_keys",
            "pending_keys",
            "password_refs",
            "password_staging",
            "operations",
            "notes",
            "activity",
            "ingest_claims",
            "memory_files",
            "memory_imports",
            "memory_requests",
            "task_requests",
            "handoff_revisions",
            "tasks",
            "memory_links",
            "memory_revisions",
            "memory_entries",
            "hub_deletions",
            "monitor_hub_sync_state",
            "monitor_cloud_links",
            "monitor_endpoint_checks",
            "monitor_endpoints",
            "monitor_service_lifecycle",
            "monitor_watched_services",
            "monitor_alerts",
            "monitor_gaps",
            "monitor_events",
            "monitor_service_states",
            "monitor_container_rollups",
            "monitor_container_raw",
            "monitor_host_rollups",
            "monitor_host_raw",
            "monitor_sync_cursors",
            "monitor_sync_state",
            "server_monitors",
            "projects",
            "assets",
        ] {
            tx.execute(&format!("DELETE FROM {table}"), [])?;
        }
        tx.execute(
            "DELETE FROM settings WHERE key != ?1 AND key != ?2",
            [RESET_PENDING, super::KEY_SETTINGS],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn finish_reset(&self, settings: &Settings) -> Result<()> {
        if !self.password_cleanup()?.is_empty() {
            return Err(AppError::ipc(IpcErrorId::ResetIncomplete));
        }
        // Clear deleted credentials/notes from SQLite free pages and checkpoint the WAL.
        self.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); VACUUM;")?;
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM settings", [])?;
        self.put_settings(settings)?;
        tx.commit()?;
        self.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        Ok(())
    }
}
