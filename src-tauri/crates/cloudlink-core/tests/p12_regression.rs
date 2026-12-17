//! P12a–c 永久跨模块回归测试集：覆盖工作区指纹一致性、无服务器工作区项目交接、
//! 外部查询不占共享 DB 锁与任务操作关联、委派全生命周期/取消核实/幂等改派/离线恢复、
//! 工作区自动携带与多工作区显式选择、以及多执行端无默认时不静默猜选。

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use cloudlink_core::db::Db;
use cloudlink_core::delegation::*;
use cloudlink_core::env::EnvContext;
use cloudlink_core::error::{AppError, Result};
use cloudlink_core::memory::{VisibilityScope, tasks};
use cloudlink_core::model::asset::{Asset, Mode, ServerAsset};
use cloudlink_core::model::delegation::*;
use cloudlink_core::model::env::EnvId;
use cloudlink_core::model::guard::OperationQuery;
use cloudlink_core::model::project::*;
use cloudlink_core::model::remote::*;
use cloudlink_core::model::task::{DeliveryStepStatus, TaskInput, TaskStatus};
use cloudlink_core::paths::Paths;
use cloudlink_core::remote::{
    InfraCommandExecutor, InfraExecOutput, InfraExecRequest,
    consent::FailClosedConsentVerifier,
    tools::{McpToolContext, dispatch_tool_call},
};
use cloudlink_core::{projects, workspace};
use serde_json::json;

const NOW: i64 = 1_766_000_000;
const NOW_ISO: &str = "2026-12-17T00:00:00Z";

#[derive(Default)]
struct ControlledDriver {
    fail: AtomicBool,
    starts: AtomicUsize,
    stops: Arc<AtomicUsize>,
    requests: Mutex<Vec<DelegatedRunRequest>>,
}

struct RunningHandle(Arc<AtomicUsize>);

impl DelegatedRunHandle for RunningHandle {
    fn external_ref(&self) -> String {
        "reg-run".into()
    }
    fn poll_status(&self) -> DelegatedRunStatus {
        DelegatedRunStatus::Running
    }
    fn cancel_and_verify(&self) -> bool {
        self.0.fetch_add(1, Ordering::SeqCst);
        true
    }
}

impl DelegationDriver for ControlledDriver {
    fn start(&self, req: &DelegatedRunRequest) -> Result<Arc<dyn DelegatedRunHandle>> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        if self.fail.load(Ordering::SeqCst) {
            return Err(AppError::internal("driver launch failed"));
        }
        self.requests.lock().unwrap().push(req.clone());
        Ok(Arc::new(RunningHandle(self.stops.clone())))
    }
}

fn base_fixture() -> (tempfile::TempDir, Paths, Db, DelegateTaskRequest) {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::isolated_in(dir.path());
    let db = Db::open_in_memory().unwrap();
    let mut ex = FakeExecutorProbe::default().executors[0].clone();
    ex.enabled = true;
    db.upsert_executor(&ex).unwrap();
    let req = DelegateTaskRequest {
        task_id: None,
        expected_revision: None,
        idempotency_key: Some("reg-step-1".into()),
        project_id: None,
        title: "Verify headline".into(),
        goal: None,
        asset_ids: vec![],
        workspace_id: None,
        executor_id: ex.id,
        initiator: None,
        client_id: None,
        return_scope: None,
        read_only_phase: false,
        wait_for_device: false,
    };
    (dir, paths, db, req)
}

fn make_server(id: &str, name: &str) -> ServerAsset {
    serde_json::from_value(json!({
        "type": "vps",
        "id": id,
        "name": name,
        "summary": "Edge server",
        "agent": { "agents": [], "mode": "confirm-changes" },
        "guardrails": { "rules": [] },
        "notes": "",
        "createdAt": NOW_ISO,
        "updatedAt": NOW_ISO,
        "tags": [],
        "connection": {
            "source": "managed",
            "sshAlias": format!("alias-{id}"),
            "host": "203.0.113.10",
            "port": 22,
            "user": "root",
            "definedIn": ["windows"]
        },
        "facts": {},
        "paths": [],
        "services": [],
        "servedHostnames": [],
        "listeningPorts": [],
        "export": {
            "resolvedConnection": false,
            "listeningPorts": false,
            "image": false,
            "osDetails": false
        },
        "probe": { "status": "never" }
    }))
    .unwrap()
}

struct UnusedInfra;
impl InfraCommandExecutor for UnusedInfra {
    fn execute(&self, _: &InfraExecRequest) -> std::result::Result<InfraExecOutput, String> {
        unreachable!("unexpected infra execution")
    }
}

fn workspace_only_context() -> (tempfile::TempDir, McpToolContext, String) {
    let (dir, paths, db, _) = base_fixture();
    let folder = dir.path().join("MixedCaseProject");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("hello.txt"), "hello world\n").unwrap();

    let input = ProjectWorkspaceInput {
        id: None,
        env_id: EnvId::windows(),
        path: folder.to_string_lossy().into_owned(),
        label: Some("site/".into()),
    };
    let mut workspaces =
        projects::build_workspaces(&[input], &[], &[EnvContext::windows(&paths)], true, NOW_ISO)
            .unwrap();
    assert_eq!(workspaces[0].status, WorkspaceStatus::Ok);
    workspaces[0].mode = Mode::AutoOps;
    workspaces[0].remote_access = WorkspaceRemoteAccess {
        enabled: true,
        read_files: true,
        edit_files: true,
        run_commands: true,
        delegate_only: false,
        summary_only: false,
    };
    let ws_id = workspaces[0].id.clone();

    let project = Project {
        id: "prj_local".into(),
        name: "MixedCaseProject".into(),
        summary: String::new(),
        revision: 1,
        workspaces,
        links: vec![],
        remote_access: ProjectRemoteAccess {
            enabled: true,
            allow_metadata: true,
            allow_ws_read: true,
            allow_ws_edit: true,
            allow_ws_exec: true,
            allow_delegate: true,
            delegate_only: false,
            summary_only: false,
        },
        execution_pref: Default::default(),
        created_at: NOW_ISO.into(),
        updated_at: NOW_ISO.into(),
    };
    db.upsert_project(&project).unwrap();
    let client: RemoteClient = serde_json::from_value(json!({
        "id": "rc_reg", "name": "RegressionClient", "preset": "custom", "authMethod": "oauth-pkce",
        "projectGrants": [{
            "projectId": "prj_local",
            "allowMetadata": true, "allowHandoff": true, "allowMemory": true,
            "allowWsRead": true, "allowWsEdit": true, "allowWsExec": true, "allowDelegate": true
        }],
        "revision": 1, "createdAt": NOW_ISO, "updatedAt": NOW_ISO
    }))
    .unwrap();
    db.upsert_remote_client(&client).unwrap();
    db.put_remote_config(&RemoteConfig {
        enabled: true,
        ..Default::default()
    })
    .unwrap();
    db.put_execution_config(&GlobalExecutionConfig {
        allow_remote_delegation: true,
        ..Default::default()
    })
    .unwrap();
    let ctx = McpToolContext {
        paths,
        db: Arc::new(Mutex::new(db)),
        infra_executor: Arc::new(UnusedInfra),
        consent_verifier: Arc::new(FailClosedConsentVerifier),
        delegation: Arc::new(DelegationManager::new(Arc::new(ControlledDriver::default()))),
        overview_cache: Default::default(),
        desktop_bridge: None,
    };
    (dir, ctx, ws_id)
}

#[test]
fn registered_workspace_works_across_all_ws_tools_and_ws_exec_classifies_delivery_honestly() {
    let (_dir, ctx, ws_id) = workspace_only_context();

    // 1. Registered workspace passes fingerprint verification for list/read/search/edit
    let listed = dispatch_tool_call(
        &ctx,
        "rc_reg",
        "ws_list_files",
        &json!({"projectId": "prj_local", "workspaceId": ws_id}),
        true,
        NOW,
    );
    assert_eq!(listed["isError"], false, "{listed:?}");

    let read = dispatch_tool_call(
        &ctx,
        "rc_reg",
        "ws_read_file",
        &json!({"projectId": "prj_local", "workspaceId": ws_id, "path": "hello.txt"}),
        true,
        NOW,
    );
    assert_eq!(read["structuredContent"]["content"], "hello world");

    let search = dispatch_tool_call(
        &ctx,
        "rc_reg",
        "ws_search",
        &json!({"projectId": "prj_local", "workspaceId": ws_id, "query": "hello"}),
        true,
        NOW,
    );
    assert_eq!(search["isError"], false, "{search:?}");

    // 2. Save workspace-only project handoff & run ws_exec(git --version):
    //    must link Operation to task WITHOUT marking delivery.test_build passed!
    let saved = dispatch_tool_call(
        &ctx,
        "rc_reg",
        "handoff_save",
        &json!({"projectId": "prj_local", "title": "Inspect git"}),
        true,
        NOW,
    );
    assert_eq!(saved["isError"], false, "{saved:?}");
    let task_id = saved["structuredContent"]["id"].as_str().unwrap().to_string();

    let exec_res = dispatch_tool_call(
        &ctx,
        "rc_reg",
        "ws_exec",
        &json!({"projectId": "prj_local", "workspaceId": ws_id, "taskId": task_id, "program": "git", "args": ["--version"]}),
        true,
        NOW + 1,
    );
    assert_eq!(exec_res["isError"], false, "{exec_res:?}");

    let db = ctx.db.lock().unwrap();
    let detail = tasks::get_task_detail(&db, &VisibilityScope::desktop(), &task_id).unwrap();
    assert_eq!(detail.operations.len(), 1);
    assert_eq!(detail.task.delivery.test_build.status, DeliveryStepStatus::NotStarted);

    // 3. Direct classifier unit check
    assert!(!workspace::is_test_or_build_command("git", &["status".into()]));
    assert!(workspace::is_test_or_build_command("cargo", &["test".into()]));
    assert!(workspace::is_test_or_build_command("pnpm", &["build".into()]));
}

#[test]
fn delegation_lifecycle_failures_unverified_cancel_switch_ordering_and_waiting_resume() {
    // 1. Failed launch persists Failed and never turns into InProgress on retry
    {
        let (_dir, paths, db, req) = base_fixture();
        let driver = Arc::new(ControlledDriver::default());
        let mgr = DelegationManager::new(driver.clone());
        driver.fail.store(true, Ordering::SeqCst);
        assert!(mgr.delegate_task(&paths, &db, req.clone(), NOW).is_err());
        let retry = mgr.delegate_task(&paths, &db, req, NOW + 1).unwrap();
        assert_eq!(retry.status, TaskStatus::Failed);
        assert_eq!(driver.starts.load(Ordering::SeqCst), 1);
    }

    // 2. Repeated unverified cancel keeps handle and blocks switching to a 2nd executor
    {
        let (_dir, paths, db, req) = base_fixture();
        let driver = Arc::new(FakeDelegationDriver::default());
        *driver.cancel_verifies.lock().unwrap() = false;
        let mgr = DelegationManager::new(driver.clone());
        let task = mgr.delegate_task(&paths, &db, req.clone(), NOW).unwrap();
        let first = mgr
            .cancel_task_run(
                &db,
                CancelTaskRunRequest {
                    task_id: task.id.clone(),
                    expected_revision: Some(task.revision),
                    reason: None,
                },
                NOW + 1,
            )
            .unwrap();
        assert_eq!(first.status, TaskStatus::NeedsVerification);
        let second = mgr
            .cancel_task_run(
                &db,
                CancelTaskRunRequest {
                    task_id: task.id.clone(),
                    expected_revision: Some(first.revision),
                    reason: None,
                },
                NOW + 2,
            )
            .unwrap();
        assert_eq!(second.status, TaskStatus::NeedsVerification);
        let switched = mgr
            .switch_task_executor(
                &paths,
                &db,
                SwitchTaskExecutorRequest {
                    task_id: task.id,
                    expected_revision: Some(second.revision),
                    mode: ExecutionModeChoice::Delegate,
                    executor_id: Some(req.executor_id),
                    reason: None,
                    idempotency_key: Some("reg-new-attempt".into()),
                },
                NOW + 3,
            )
            .unwrap();
        assert_eq!(switched.status, TaskStatus::NeedsVerification);
        assert_eq!(*driver.start_count.lock().unwrap(), 1);
    }

    // 3. Unavailable replacement keeps old run alive; retried switch keeps new run alive; verified stop writes handoff snapshot
    {
        let (_dir, paths, db, req) = base_fixture();
        let driver = Arc::new(ControlledDriver::default());
        let mgr = DelegationManager::new(driver.clone());
        let mut second = db.get_executor(&req.executor_id).unwrap().unwrap();
        second.id = "ex_second".into();
        db.upsert_executor(&second).unwrap();

        let mut task = mgr.delegate_task(&paths, &db, req, NOW).unwrap();
        task.verified_results.push("Verified in build B42".into());
        db.upsert_task(&task).unwrap();

        // Unavailable target fails before stopping old run
        assert!(
            mgr.switch_task_executor(
                &paths,
                &db,
                SwitchTaskExecutorRequest {
                    task_id: task.id.clone(),
                    expected_revision: Some(task.revision),
                    mode: ExecutionModeChoice::Delegate,
                    executor_id: Some("missing-agent".into()),
                    reason: None,
                    idempotency_key: None,
                },
                NOW + 1,
            )
            .is_err()
        );
        assert_eq!(driver.stops.load(Ordering::SeqCst), 0);

        // Unchanged poll preserves revision
        let polled = mgr.refresh_task_run(&db, &task.id, NOW + 2).unwrap();
        assert_eq!(polled.revision, task.revision);

        // Idempotent switch stops old run once, carries B42 into prompt, and retry doesn't stop new run
        let sw_req = SwitchTaskExecutorRequest {
            task_id: task.id.clone(),
            expected_revision: Some(task.revision),
            mode: ExecutionModeChoice::Delegate,
            executor_id: Some(second.id),
            reason: None,
            idempotency_key: Some("reg-switch-1".into()),
        };
        let switched = mgr.switch_task_executor(&paths, &db, sw_req.clone(), NOW + 3).unwrap();
        let retried = mgr.switch_task_executor(&paths, &db, sw_req, NOW + 4).unwrap();
        assert_eq!(retried.status, TaskStatus::InProgress);
        assert_eq!(driver.stops.load(Ordering::SeqCst), 1);
        assert_eq!(driver.starts.load(Ordering::SeqCst), 2);
        assert!(driver.requests.lock().unwrap().last().unwrap().prompt.contains("B42"));

        // Verified cancel records latest handoff snapshot with Cancelled status
        let stopped = mgr
            .cancel_task_run(
                &db,
                CancelTaskRunRequest {
                    task_id: switched.id.clone(),
                    expected_revision: Some(switched.revision),
                    reason: None,
                },
                NOW + 5,
            )
            .unwrap();
        assert_eq!(stopped.status, TaskStatus::Cancelled);
        let snaps = db.list_handoff_revisions(&switched.id).unwrap();
        assert_eq!(snaps[0].status, TaskStatus::Cancelled);
    }

    // 4. WaitingDevice resumes once when device comes online
    {
        let (_dir, paths, db, mut req) = base_fixture();
        let mut ex = db.get_executor(&req.executor_id).unwrap().unwrap();
        ex.online = false;
        db.upsert_executor(&ex).unwrap();
        req.wait_for_device = true;
        let driver = Arc::new(ControlledDriver::default());
        let mgr = DelegationManager::new(driver.clone());
        let waiting = mgr.delegate_task(&paths, &db, req.clone(), NOW).unwrap();
        assert_eq!(waiting.status, TaskStatus::WaitingDevice);
        ex.online = true;
        db.upsert_executor(&ex).unwrap();
        let resumed = mgr.refresh_task_run(&db, &waiting.id, NOW + 10).unwrap();
        assert_eq!(resumed.status, TaskStatus::InProgress);
        let retry = mgr.delegate_task(&paths, &db, req, NOW + 11).unwrap();
        assert_eq!(retry.status, TaskStatus::InProgress);
        assert_eq!(driver.starts.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn multi_workspace_switch_requires_explicit_workspace_and_policy_asks_without_default() {
    // Policy: PreferDelegate with two ready agents and no default asks for a target
    let mut agents = FakeExecutorProbe::default().executors;
    for a in &mut agents {
        a.enabled = true;
    }
    let decision = resolve_execution(
        &GlobalExecutionConfig {
            allow_remote_delegation: true,
            default_preference: ExecutionPreference::PreferDelegate,
            ..Default::default()
        },
        None,
        None,
        &agents,
        &Default::default(),
    );
    assert_eq!(decision.kind, ExecutionResolutionKind::NeedsChoice);

    // Multi-workspace project rejects implicit switch, accepts explicit workspace_id
    let (dir, ctx, _) = workspace_only_context();
    let second_dir = dir.path().join("SecondWorkspace");
    std::fs::create_dir_all(&second_dir).unwrap();
    let db = ctx.db.lock().unwrap();
    let mut prj = db.require_project("prj_local").unwrap();
    let extra = projects::build_workspaces(
        &[ProjectWorkspaceInput {
            id: None,
            env_id: EnvId::windows(),
            path: second_dir.to_string_lossy().into_owned(),
            label: Some("worker/".into()),
        }],
        &[],
        &[EnvContext::windows(&ctx.paths)],
        true,
        NOW_ISO,
    )
    .unwrap();
    let second_ws_id = extra[0].id.clone();
    let second_ws_path = extra[0].path.clone();
    prj.workspaces.extend(extra);
    db.upsert_project(&prj).unwrap();

    let executor = db.list_executors().unwrap().remove(0);
    let input: TaskInput = serde_json::from_value(json!({
        "projectId": "prj_local",
        "title": "Switch multi-workspace task",
        "channel": "desktop"
    }))
    .unwrap();
    let (task, _) = tasks::save_task(&ctx.paths, &db, input, &VisibilityScope::desktop(), NOW).unwrap();
    let driver = Arc::new(ControlledDriver::default());
    let mgr = DelegationManager::new(driver.clone());

    // Without workspace_id -> rejected without launching
    assert!(
        mgr.switch_task_executor(
            &ctx.paths,
            &db,
            SwitchTaskExecutorRequest {
                task_id: task.id.clone(),
                expected_revision: Some(task.revision),
                mode: ExecutionModeChoice::Delegate,
                executor_id: Some(executor.id.clone()),
                reason: None,
                idempotency_key: None,
            },
            NOW + 1,
        )
        .is_err()
    );
    assert_eq!(driver.starts.load(Ordering::SeqCst), 0);

    // With explicit workspace_id -> launches with exact workspace path
    let switched = mgr
        .switch_task_executor_in_workspace(
            &ctx.paths,
            &db,
            SwitchTaskExecutorRequest {
                task_id: task.id,
                expected_revision: Some(task.revision),
                mode: ExecutionModeChoice::Delegate,
                executor_id: Some(executor.id),
                reason: None,
                idempotency_key: None,
            },
            Some(second_ws_id.clone()),
            NOW + 2,
        )
        .unwrap();
    assert_eq!(switched.workspace_id.as_deref(), Some(second_ws_id.as_str()));
    assert_eq!(
        driver.requests.lock().unwrap()[0].workspace_path.as_deref(),
        Some(second_ws_path.as_str())
    );
}

#[derive(Default)]
struct LockCheckInfra {
    db: Mutex<Option<std::sync::Weak<Mutex<Db>>>>,
    unlocked_during_exec: AtomicBool,
}

impl InfraCommandExecutor for LockCheckInfra {
    fn execute(&self, _: &InfraExecRequest) -> std::result::Result<InfraExecOutput, String> {
        let db = self.db.lock().unwrap().as_ref().unwrap().upgrade().unwrap();
        self.unlocked_during_exec
            .store(db.try_lock().is_ok(), Ordering::SeqCst);
        Ok(InfraExecOutput {
            stdout: "up 3 days".into(),
            stderr: String::new(),
            exit_code: Some(0),
            duration_ms: 8,
            timed_out: false,
        })
    }
}

#[test]
fn external_infra_query_releases_db_lock_and_links_operation_to_task_detail() {
    let (_dir, mut ctx, _) = workspace_only_context();
    let srv = make_server("ast_reg_edge", "Reg Edge");
    let aid = srv.id.clone();
    {
        let db = ctx.db.lock().unwrap();
        db.upsert_asset(&Asset::Vps(srv)).unwrap();
        let mut client = db.require_remote_client("rc_reg").unwrap();
        client.asset_grants.push(RemoteAssetGrant {
            asset_id: aid.clone(),
            allow_read: true,
            allow_query: true,
            allow_change: false,
            allow_dangerous: false,
            include_future_scope: false,
            return_scope: RemoteReturnScope::Full,
        });
        db.upsert_remote_client(&client).unwrap();
    }
    let probe = Arc::new(LockCheckInfra::default());
    *probe.db.lock().unwrap() = Some(Arc::downgrade(&ctx.db));
    ctx.infra_executor = probe.clone();

    let saved = dispatch_tool_call(
        &ctx,
        "rc_reg",
        "handoff_save",
        &json!({"assetIds": [aid], "title": "Check uptime"}),
        true,
        NOW,
    );
    assert_eq!(saved["isError"], false);
    let tid = saved["structuredContent"]["id"].as_str().unwrap().to_string();

    let query = dispatch_tool_call(
        &ctx,
        "rc_reg",
        "infra_query",
        &json!({"assetId": aid, "taskId": tid, "args": ["uptime"]}),
        true,
        NOW + 1,
    );
    assert_eq!(query["structuredContent"]["stdout"], "up 3 days");
    assert!(probe.unlocked_during_exec.load(Ordering::SeqCst));

    let db = ctx.db.lock().unwrap();
    let ops = db
        .list_operations(&OperationQuery {
            asset_id: None,
            before: None,
            limit: 10,
        })
        .unwrap();
    assert_eq!(ops[0].task_id.as_deref(), Some(tid.as_str()));
    let detail = tasks::get_task_detail(&db, &VisibilityScope::desktop(), &tid).unwrap();
    assert_eq!(detail.operations.len(), 1);
    assert_eq!(detail.task.delivery.test_build.status, DeliveryStepStatus::NotStarted);
}
