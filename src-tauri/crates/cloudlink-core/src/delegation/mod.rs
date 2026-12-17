//! P12c 执行方式选择、执行端能力探测与后台任务委派（PRD F-314、F-315、§8.8.6–7）。

pub mod executors;
pub mod manager;
pub mod policy;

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
