//! P12c 执行方式选择、执行端能力探测与后台任务委派（PRD F-314、F-315、§8.8.6–7）。
//! P14a 过渡期暂缓新委派、改派、执行偏好与执行端管理；保留存量查询、核实、取消与历史记录。

pub mod executors;
pub mod manager;
pub mod policy;

/// P14a 暂缓标志：阻止新建、改派、旧队列自动启动和执行端管理，保留既有任务查询、核实与取消。
pub fn delegation_paused() -> bool {
    true
}

pub use executors::{
    ExecutorProbe, FakeExecutorProbe, SystemExecutorProbe, apply_remote_executor_verification,
    build_remote_executor, detect_and_merge_executors, evaluate_orca_experimental_cli,
};
pub use manager::{
    DelegatedRunEvent, DelegatedRunHandle, DelegatedRunRequest, DelegatedRunStatus,
    DelegationDriver, DelegationManager, FakeDelegationDriver, ProcessDelegationDriver,
    sanitize_task_for_return_scope,
};
pub use policy::{ExecutionDecisionContext, resolve_execution};
