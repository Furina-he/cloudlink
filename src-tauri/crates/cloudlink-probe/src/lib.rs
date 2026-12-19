//! Library facade for `cloudlink-probe`, exposing host/cgroup/systemd collectors,
//! anomaly detection, tiered rollups, SQLite WAL v2 storage, and NDJSON sync export
//! for both the probe binary and controlled-clock integration tests.

pub mod anomaly;
pub mod cgroup;
pub mod collector;
pub mod docker_events;
pub mod rollup;
pub mod storage;
pub mod systemd;
