//! 具名 IPC 命令、持久化协调、后台任务与护栏/收件箱管理。

mod assets;
pub mod backend;
mod cli_setup;
pub mod commands;
mod delegation;
mod execution;
mod feedback;
mod github;
mod hub;
mod jobs;
mod memory;
mod monitor;
mod projects;
mod publication;
mod remote;
pub mod requests;
mod reset;
mod routes;
mod startup;
mod update;

pub use backend::{Backend, EventSink, TauriEvents};
pub use execution::begin_runtime;
pub use monitor::MonitorNotifier;

#[cfg(test)]
mod p12_tests;
#[cfg(test)]
mod p13_tests;
#[cfg(test)]
mod p15_suite_tests;
#[cfg(test)]
mod p15a_tests;
#[cfg(test)]
mod p15b_tests;
#[cfg(test)]
mod p4c_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod update_tests;
