//! Desktop lifetime and updater handoff. The runner validates owned projections independently.
use std::sync::MutexGuard;

use guard_rules::runtime;
use serde_json::json;

use super::Backend;
use crate::error::{AppError, Result};
use crate::model::execution::{RuntimeState, RuntimeStatus};
use crate::model::misc::IpcErrorId;
use crate::paths::Paths;

pub fn begin_runtime(paths: &Paths) -> Result<runtime::RuntimeOwner> {
    paths.validate_startup()?;
    std::fs::create_dir_all(&paths.data_dir)?;
    super::backend::ensure_data_marker(paths)?;
    Ok(runtime::RuntimeOwner::start(&paths.data_dir, &runtime::nonce()?)?)
}

pub(super) struct DesktopRuntime {
    pub(super) owner: runtime::RuntimeOwner,
    pub(super) state: RuntimeState,
    pub(super) routes_current: bool,
    revision: u64,
}

impl DesktopRuntime {
    pub(super) fn new(owner: runtime::RuntimeOwner) -> Self {
        Self {
            owner,
            state: RuntimeState::Starting,
            routes_current: false,
            revision: 0,
        }
    }

    fn status(&self) -> RuntimeStatus {
        RuntimeStatus {
            state: self.state,
            epoch: self.owner.epoch().into(),
            revision: self.revision,
            checked_at: crate::time::now_rfc3339(),
            reason_id: (self.state == RuntimeState::Unknown).then(|| "execution-unavailable".into()),
        }
    }
}

impl Backend {
    pub(super) fn execution(&self) -> Result<MutexGuard<'_, DesktopRuntime>> {
        self.execution
            .lock()
            .map_err(|_| AppError::ipc(IpcErrorId::ExecutionUnavailable))
    }

    pub fn get_runtime_status(&self) -> Result<RuntimeStatus> {
        Ok(self.execution()?.status())
    }

    pub(super) fn activate_execution(&self) -> Result<()> {
        let mut service = self.execution()?;
        // No current routes is a readiness error, never an unchecked shortcut.
        if !service.routes_current || !self.paths.data_dir.join("routes/manifest.json").is_file() {
            return Err(AppError::ipc(IpcErrorId::ExecutionUnavailable));
        }
        service.owner.publish("active")?;
        service.state = RuntimeState::Active;
        service.revision += 1;
        self.emit("runtime://changed", &json!({"status":service.status()}));
        Ok(())
    }

    pub fn stop_execution(&self) {
        self.stop_monitor_scheduler();
        self.stop_delegation_watcher();
        self.stop_hub_on_exit();
        self.stop_remote_on_exit();
        let Ok(_edit) = self.mutation.lock() else { return };
        let Ok(mut service) = self.execution() else { return };
        if matches!(service.state, RuntimeState::Stopping | RuntimeState::Stopped) {
            return;
        }
        let _ = service.owner.publish("stopping");
        service.state = RuntimeState::Stopping;
        let _ = service.owner.publish("stopped");
        service.state = RuntimeState::Stopped;
    }
}

#[cfg(test)]
mod tests;
