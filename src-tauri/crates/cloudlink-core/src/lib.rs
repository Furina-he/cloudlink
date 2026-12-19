//! Shared policy and audit code. The standalone runner builds without storage or OS credentials.

pub mod audit;
pub mod execution;
#[cfg(any(feature = "monitor-contract", feature = "storage"))]
pub mod monitor_contract;
pub mod time;

#[cfg(feature = "storage")]
pub mod compile;
#[cfg(feature = "storage")]
pub mod db;
#[cfg(feature = "storage")]
pub mod delegation;
#[cfg(feature = "storage")]
pub mod env;
#[cfg(feature = "storage")]
pub mod error;
#[cfg(feature = "storage")]
pub mod fsx;
#[cfg(feature = "storage")]
pub mod guard;
#[cfg(feature = "storage")]
pub mod hub;
#[cfg(feature = "storage")]
pub mod memory;
#[cfg(feature = "storage")]
pub mod model;
#[cfg(feature = "storage")]
pub mod monitor;
#[cfg(feature = "storage")]
pub mod notes;
#[cfg(feature = "storage")]
pub mod operations;
#[cfg(feature = "storage")]
pub mod paths;
#[cfg(feature = "storage")]
pub mod probe;
#[cfg(feature = "storage")]
pub mod proc;
#[cfg(feature = "storage")]
pub mod projects;
#[cfg(feature = "storage")]
pub mod remote;
#[cfg(feature = "storage")]
pub mod ssh {
    pub mod validate;
}
#[cfg(feature = "storage")]
pub mod workspace;

#[cfg(all(feature = "storage", any(test, feature = "testkit")))]
pub mod testkit;

#[cfg(feature = "storage")]
pub fn new_id(prefix: &str) -> String {
    format!("{prefix}_{}", ulid::Ulid::generate())
}
