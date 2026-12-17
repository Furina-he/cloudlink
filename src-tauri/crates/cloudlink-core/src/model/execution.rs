//! Runtime and audit states. Legacy approval states remain readable as history.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "execution.ts")]
pub enum RuntimeState {
    Starting,
    Active,
    Stopping,
    Stopped,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "execution.ts")]
pub struct RuntimeStatus {
    pub state: RuntimeState,
    pub epoch: String,
    pub revision: u64,
    pub checked_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "execution.ts")]
pub enum ExecutionState {
    Waiting,
    Approved,
    Dispatching,
    Running,
    Paused,
    Denied,
    Rejected,
    Expired,
    Cancelled,
    Succeeded,
    Failed,
    Unknown,
}

impl ExecutionState {
    pub fn terminal(self) -> bool {
        matches!(
            self,
            Self::Paused
                | Self::Denied
                | Self::Rejected
                | Self::Expired
                | Self::Cancelled
                | Self::Succeeded
                | Self::Failed
                | Self::Unknown
        )
    }
}
