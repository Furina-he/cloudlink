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
use cloudlink_core::model::task::{DeliveryStepStatus, TaskStatus};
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

fn seed_legacy_task(
    db: &Db,
    id: &str,
    status: TaskStatus,
    ext_ref: Option<&str>,
    project_id: Option<&str>,
) -> cloudlink_core::model::task::Task {
    let task: cloudlink_core::model::task::Task = serde_json::from_value(json!({
        "id": id,
        "taskKey": id,
        "title": format!("Legacy {id}"),
        "goal": "Upgrade compatibility check",
        "projectId": project_id,
        "status": status,
        "executionMode": "delegate",
        "executorId": "ex_win_codex",
        "deviceLabel": "Desktop",
        "envId": "windows",
        "revision": 2,
        "resultUnknown": status == TaskStatus::NeedsVerification,
        "latestHandoffRevision": 1,
        "createdAt": NOW_ISO,
        "updatedAt": NOW_ISO,
        "runs": [{
            "id": format!("run_{id}"),
            "taskId": id,
            "executionMode": "delegate",
            "executorId": "ex_win_codex",
            "deviceLabel": "Desktop",
            "envId": "windows",
            "channel": "delegated",
            "status": status,
            "externalRunRef": ext_ref,
            "operationIds": [],
            "startedAt": NOW_ISO
        }]
    }))
    .unwrap();
    db.upsert_task(&task).unwrap();
    task
}

#[test]
fn p14a_delegation_paused_upgrade_matrix_and_existing_run_controls() {
    // 1. New delegation & switch requests return DelegationPaused and NEVER call driver.start
    {
        let (_dir, paths, db, req) = base_fixture();
        let driver = Arc::new(ControlledDriver::default());
        let mgr = DelegationManager::new(driver.clone());
        let err = mgr.delegate_task(&paths, &db, req.clone(), NOW).unwrap_err();
        assert_eq!(err.to_ipc().id, cloudlink_core::model::misc::IpcErrorId::DelegationPaused);
        assert_eq!(driver.starts.load(Ordering::SeqCst), 0);

        let running = seed_legacy_task(&db, "tsk_inprog", TaskStatus::InProgress, Some("pid:11"), None);
        let sw_err = mgr
            .switch_task_executor(
                &paths,
                &db,
                SwitchTaskExecutorRequest {
                    task_id: running.id,
                    expected_revision: Some(running.revision),
                    mode: ExecutionModeChoice::Delegate,
                    executor_id: Some(req.executor_id),
                    reason: None,
                    idempotency_key: Some("reg-switch-paused".into()),
                },
                NOW + 1,
            )
            .unwrap_err();
        assert_eq!(sw_err.to_ipc().id, cloudlink_core::model::misc::IpcErrorId::DelegationPaused);
        assert_eq!(driver.starts.load(Ordering::SeqCst), 0);
    }

    // 2. Startup upgrade matrix across running, queued (pending & waiting-device), cancelling, and unknown tasks
    {
        let (_dir, paths, db, _req) = base_fixture();
        let driver = Arc::new(ControlledDriver::default());
        let mgr = DelegationManager::new(driver.clone());

        let t_run = seed_legacy_task(&db, "tsk_up_run", TaskStatus::InProgress, Some("pid:1"), None);
        let t_cancel = seed_legacy_task(&db, "tsk_up_cancel", TaskStatus::Cancelling, Some("pid:2"), None);
        let t_wait = seed_legacy_task(&db, "tsk_up_wait", TaskStatus::WaitingDevice, None, None);
        let t_pend = seed_legacy_task(&db, "tsk_up_pend", TaskStatus::Pending, None, None);
        let t_unk = seed_legacy_task(&db, "tsk_up_unk", TaskStatus::NeedsVerification, Some("pid:3"), None);

        let reconciled = mgr.reconcile_orphaned_runs_on_startup(&paths, &db, NOW).unwrap();
        assert_eq!(reconciled.len(), 2);
        assert_eq!(db.require_task(&t_run.id).unwrap().status, TaskStatus::NeedsVerification);
        assert!(db.require_task(&t_run.id).unwrap().result_unknown);
        assert_eq!(db.require_task(&t_cancel.id).unwrap().status, TaskStatus::NeedsVerification);
        assert_eq!(db.require_task(&t_unk.id).unwrap().status, TaskStatus::NeedsVerification);

        // Old queued tasks must NEVER auto-launch even when executor is online
        assert!(mgr.resume_waiting_tasks(Some(&paths), &db, NOW + 1).unwrap().is_empty());
        assert_eq!(mgr.refresh_task_run(&db, &t_wait.id, NOW + 1).unwrap().status, TaskStatus::WaitingDevice);
        assert_eq!(mgr.refresh_task_run(&db, &t_pend.id, NOW + 1).unwrap().status, TaskStatus::Pending);
        assert_eq!(driver.starts.load(Ordering::SeqCst), 0);

        // Queued tasks can be cancelled cleanly
        let c_wait = mgr
            .cancel_task_run_with_paths(
                Some(&paths),
                &db,
                CancelTaskRunRequest {
                    task_id: t_wait.id,
                    expected_revision: Some(t_wait.revision),
                    reason: Some("Paused".into()),
                },
                NOW + 2,
            )
            .unwrap();
        assert_eq!(c_wait.status, TaskStatus::Cancelled);
        let c_pend = mgr
            .cancel_task_run_with_paths(
                Some(&paths),
                &db,
                CancelTaskRunRequest {
                    task_id: t_pend.id,
                    expected_revision: Some(t_pend.revision),
                    reason: Some("Paused".into()),
                },
                NOW + 2,
            )
            .unwrap();
        assert_eq!(c_pend.status, TaskStatus::Cancelled);
    }

    // 3. Already-running tracked handle can still be polled and verified-cancelled while paused
    {
        let (_dir, paths, db, _) = base_fixture();
        let driver = Arc::new(ControlledDriver::default());
        let mgr = DelegationManager::new(driver.clone());
        let task = seed_legacy_task(&db, "tsk_active", TaskStatus::InProgress, Some("reg-run"), None);
        mgr.track_existing_run(
            task.id.clone(),
            task.runs[0].id.clone(),
            Arc::new(RunningHandle(driver.stops.clone())),
        );

        // Unchanged poll preserves revision
        let polled = mgr.refresh_task_run_with_paths(Some(&paths), &db, &task.id, NOW + 2).unwrap();
        assert_eq!(polled.revision, task.revision);

        // Verified cancel stops the live handle once and persists Cancelled handoff snapshot
        let stopped = mgr
            .cancel_task_run_with_paths(
                Some(&paths),
                &db,
                CancelTaskRunRequest {
                    task_id: task.id.clone(),
                    expected_revision: Some(task.revision),
                    reason: None,
                },
                NOW + 5,
            )
            .unwrap();
        assert_eq!(stopped.status, TaskStatus::Cancelled);
        assert_eq!(driver.stops.load(Ordering::SeqCst), 1);
        assert_eq!(driver.starts.load(Ordering::SeqCst), 0);
        let snaps = db.list_handoff_revisions(&task.id).unwrap();
        assert_eq!(snaps[0].status, TaskStatus::Cancelled);
    }
}

#[test]
fn p14a_mcp_hides_delegation_tools_preserves_delegate_only_and_keeps_direct_handoff() {
    let (_dir, ctx, ws_id) = workspace_only_context();

    // 1. tools/list hides delegation tools and keeps direct + task status/cancel + handoff
    {
        let db = ctx.db.lock().unwrap();
        let client = db.require_remote_client("rc_reg").unwrap();
        let names: Vec<String> = cloudlink_core::remote::tools::list_tools_for_client(&db, &client)
            .into_iter()
            .filter_map(|t| t.get("name").and_then(|v| v.as_str()).map(String::from))
            .collect();
        for paused_tool in [
            "task_delegate",
            "task_switch",
            "execution_options",
            "execution_remember_preference",
        ] {
            assert!(!names.contains(&paused_tool.to_string()), "unexpected {paused_tool} in {names:?}");
        }
        for kept in ["task_status", "task_cancel", "handoff_load", "handoff_save", "ws_read_file"] {
            assert!(names.contains(&kept.to_string()), "missing {kept} in {names:?}");
        }
    }

    // 2. Legacy calls to paused MCP tools return explicit delegation_paused
    for tool in ["task_delegate", "task_switch", "execution_options", "execution_remember_preference"] {
        let resp = dispatch_tool_call(&ctx, "rc_reg", tool, &json!({}), true, NOW);
        assert_eq!(resp["isError"], true);
        assert_eq!(resp["structuredContent"]["error"], "delegation_paused", "{tool}: {resp:?}");
        assert_eq!(resp["structuredContent"]["paused"], true);
    }

    // 3. Direct project keeps working & handoff can be loaded across Agents
    let saved = dispatch_tool_call(
        &ctx,
        "rc_reg",
        "handoff_save",
        &json!({
            "projectId": "prj_local",
            "title": "Direct investigation",
            "verifiedResults": ["Checked hello.txt directly"],
            "nextSteps": ["Continue from another Agent"]
        }),
        true,
        NOW + 1,
    );
    assert_eq!(saved["isError"], false, "{saved:?}");
    let tid = saved["structuredContent"]["id"].as_str().unwrap().to_string();
    let loaded = dispatch_tool_call(&ctx, "rc_reg", "handoff_load", &json!({"taskId": tid}), true, NOW + 2);
    assert_eq!(loaded["isError"], false, "{loaded:?}");
    assert_eq!(loaded["structuredContent"]["task"]["verifiedResults"][0], "Checked hello.txt directly");

    // 4. Setting delegate_only on project still hides and blocks ws_* (never widens on P14a)
    {
        let db = ctx.db.lock().unwrap();
        let mut prj = db.require_project("prj_local").unwrap();
        prj.remote_access.delegate_only = true;
        db.upsert_project(&prj).unwrap();
        let client = db.require_remote_client("rc_reg").unwrap();
        let names: Vec<String> = cloudlink_core::remote::tools::list_tools_for_client(&db, &client)
            .into_iter()
            .filter_map(|t| t.get("name").and_then(|v| v.as_str()).map(String::from))
            .collect();
        assert!(!names.contains(&"ws_read_file".to_string()));
    }
    let blocked = dispatch_tool_call(
        &ctx,
        "rc_reg",
        "ws_read_file",
        &json!({"projectId": "prj_local", "workspaceId": ws_id, "path": "hello.txt"}),
        true,
        NOW + 3,
    );
    assert_eq!(blocked["isError"], true);
    assert_eq!(blocked["structuredContent"]["error"], "delegate_only_blocked");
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
