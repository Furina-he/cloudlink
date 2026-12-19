//! P12a–c 后端端到端集成测试（全部运行在隔离临时目录与内存凭据库中，绝不接触真实环境、网络或系统凭据库）。

use std::fs;

use super::tests::{Fixture, server_input};
use crate::error::AppError;
use crate::model::asset::{Asset, AssetInput};
use crate::model::delegation::*;
use crate::model::env::EnvId;
use crate::model::misc::IpcErrorId;
use crate::model::project::{ProjectInput, ProjectWorkspaceInput};
use crate::model::remote::*;
use crate::model::task::{Task, TaskStatus};

fn ipc_err_id(err: AppError) -> IpcErrorId {
    match err {
        AppError::Ipc { id, .. } => id,
        other => panic!("expected AppError::Ipc, got {other:?}"),
    }
}

fn second_server_input(alias: &str) -> AssetInput {
    let mut base = crate::testkit::sg_db();
    base.connection.ssh_alias = alias.into();
    base.connection.defined_in = vec![EnvId::windows()];
    AssetInput::Vps(server_input(&base, None))
}

#[test]
fn p12a_remote_defaults_off_named_token_isolated_in_vault_and_scope_confirmation_enforced() {
    let f = Fixture::new();

    // 默认关闭且客户端为空
    let overview = f.backend.get_remote_overview().unwrap();
    assert!(!overview.config.enabled);
    assert!(!overview.status.running);
    assert!(overview.clients.is_empty());

    // 保存 Named Tunnel Token：存入凭据库，绝不以明文落盘 SQLite
    let secret_token = "eyJhIjoiZmFrZS1uYW1lZC10dW5uZWwtdG9rZW4ifQ==";
    let updated = f
        .backend
        .update_remote_config(RemoteConfigPatch {
            expected_revision: Some(overview.config.revision),
            tunnel_mode: Some(RemoteTunnelMode::Named),
            named_tunnel_token: Some(secret_token.into()),
            named_tunnel_hostname: Some("mcp.example.test".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(updated.config.named_tunnel_token_configured);
    assert_eq!(
        updated.config.named_tunnel_hostname.as_deref(),
        Some("mcp.example.test")
    );
    let raw_db = fs::read(f.paths.db_file()).unwrap();
    assert!(
        !raw_db.windows(secret_token.len()).any(|w| w == secret_token.as_bytes()),
        "Named Tunnel token must never appear in SQLite bytes"
    );

    // 切回 Quick 模式并开启远程接入（FakeTunnelRuntime 模拟启动 PublicServer + 隧道）
    let started = f
        .backend
        .update_remote_config(RemoteConfigPatch {
            expected_revision: Some(updated.config.revision),
            enabled: Some(true),
            tunnel_mode: Some(RemoteTunnelMode::Quick),
            ..Default::default()
        })
        .unwrap();
    assert!(started.config.enabled);
    assert!(started.status.running);
    assert!(started.status.listen_addr.is_some());
    assert!(started.status.public_url.is_some());
    // P14d：开启远程接入后自动创建一条默认专属地址且初始开放范围为空
    assert_eq!(started.clients.len(), 1);
    assert_eq!(started.clients[0].auth_method, RemoteAuthMethod::DirectUrl);
    assert!(started.clients[0].is_default);
    assert!(started.clients[0].asset_grants.is_empty());
    assert!(started.clients[0].project_grants.is_empty());

    // 创建一台已验证服务器：新增资源绝不自动开放给远程客户端
    let saved_asset = f.seed_ready_server();
    let asset_id = match &saved_asset {
        Asset::Vps(s) => s.id.clone(),
        _ => panic!("expected vps"),
    };

    // 创建远程客户端（初始授权为空，一次返回明文 Bearer 令牌且不落盘明文）
    let created = f
        .backend
        .create_remote_client(CreateRemoteClientRequest {
            name: "Orca 手机端".into(),
            preset: RemoteClientPreset::Orca,
            auth_method: RemoteAuthMethod::Bearer,
        })
        .unwrap();
    assert!(created.client.asset_grants.is_empty());
    assert!(created.client.project_grants.is_empty());
    let bearer = created.bearer_token.clone().expect("bearer returned once");
    assert!(created.mcp_url.as_deref().unwrap_or("").ends_with("/mcp"));
    let raw_db_after = fs::read(f.paths.db_file()).unwrap();
    assert!(
        !raw_db_after.windows(bearer.len()).any(|w| w == bearer.as_bytes()),
        "Plaintext bearer token must never be stored in SQLite"
    );

    // 试连未完成真实 MCP 握手的客户端：必须诚实报告本机服务与隧道就绪但客户端尚未握手，绝不伪造 verified=true
    let pending = f.backend.test_remote_client(&created.client.id).unwrap();
    assert!(!pending.ok);
    assert!(pending.local_server_ok);
    assert!(pending.tunnel_running);
    assert!(!pending.client_handshake_verified);
    assert_eq!(pending.status_code, Some(200));
    assert_eq!(pending.error_id.as_deref(), Some("client-handshake-pending"));
    assert!(!pending.capabilities.verified);

    // 经真实 loopback /mcp 完成一次带 Bearer 的 initialize 握手后，试连才报告 verified=true
    let listen = started.status.listen_addr.as_deref().expect("listen addr");
    let init_body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": { "elicitation": { "form": {} } },
            "clientInfo": { "name": "Orca iOS", "version": "1.2.0" }
        }
    })
    .to_string();
    {
        use std::io::{Read, Write};
        let mut stream = std::net::TcpStream::connect(listen).unwrap();
        let req = format!(
            "POST /mcp HTTP/1.1\r\nHost: {listen}\r\nAuthorization: Bearer {bearer}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{init_body}",
            init_body.len()
        );
        stream.write_all(req.as_bytes()).unwrap();
        let mut resp = String::new();
        stream.read_to_string(&mut resp).unwrap();
        assert!(resp.starts_with("HTTP/1.1 200"), "unexpected HTTP response: {resp}");
    }
    let tested = f.backend.test_remote_client(&created.client.id).unwrap();
    assert!(tested.ok);
    assert!(tested.local_server_ok);
    assert!(tested.tunnel_running);
    assert!(tested.client_handshake_verified);
    assert_eq!(tested.status_code, Some(200));
    assert!(tested.capabilities.verified);
    assert!(tested.capabilities.supports_elicitation);

    // 首次开放资源授权：未勾选 confirmed_scope_expansion 必须拒绝
    let unconfirmed = f.backend.set_asset_remote_grant(SetAssetRemoteGrantRequest {
        client_id: created.client.id.clone(),
        asset_id: asset_id.clone(),
        expected_revision: Some(created.client.revision),
        grant: Some(RemoteAssetGrant {
            asset_id: asset_id.clone(),
            allow_read: true,
            allow_query: true,
            allow_change: false,
            allow_dangerous: false,
            include_future_scope: false,
            return_scope: RemoteReturnScope::Full,
        }),
        confirmed_scope_expansion: false,
    });
    assert_eq!(
        ipc_err_id(unconfirmed.unwrap_err()),
        IpcErrorId::RemoteScopeConfirmationRequired
    );

    // 确认后授权成功
    let granted = f
        .backend
        .set_asset_remote_grant(SetAssetRemoteGrantRequest {
            client_id: created.client.id.clone(),
            asset_id: asset_id.clone(),
            expected_revision: Some(created.client.revision),
            grant: Some(RemoteAssetGrant {
                asset_id: asset_id.clone(),
                allow_read: true,
                allow_query: true,
                allow_change: false,
                allow_dangerous: false,
                include_future_scope: false,
                return_scope: RemoteReturnScope::Full,
            }),
            confirmed_scope_expansion: true,
        })
        .unwrap();
    assert_eq!(granted.asset_grants.len(), 1);

    // 此时再新增第二台服务器：现有客户端绝不能自动获得新资源权限
    let saved2 = f.backend.save_asset(second_server_input("sg-p12")).unwrap();
    let asset_id2 = match &saved2.asset {
        Asset::Vps(s) => s.id.clone(),
        _ => panic!("expected vps"),
    };
    let overview_after_new = f.backend.get_remote_overview().unwrap();
    let c_after = overview_after_new
        .clients
        .iter()
        .find(|c| c.id == created.client.id)
        .unwrap();
    assert!(c_after.asset_grant(&asset_id2).is_none());

    // 全局吊销并轮换全部令牌（含自动创建的默认专属地址 + 本测试创建的 Bearer 客户端）
    let rotated = f.backend.revoke_all_remote_tokens().unwrap();
    assert_eq!(rotated.revoked_clients, 2);
    assert!(rotated.revoked_tokens >= 2);

    // reset_data 会停止远程服务并清空所有 P12 表
    f.backend.reset_data().unwrap();
    let reset_overview = f.backend.get_remote_overview().unwrap();
    assert!(!reset_overview.config.enabled);
    assert!(!reset_overview.status.running);
    assert!(reset_overview.clients.is_empty());
}

#[test]
fn p12bc_executors_project_remote_delegate_only_and_task_lifecycle() {
    let f = Fixture::new();

    // 全局默认：只读查询仍可用，保留历史偏好设置
    let exec_overview = f.backend.get_execution_overview().unwrap();
    assert_eq!(
        exec_overview.config.default_preference,
        ExecutionPreference::AskAsNeeded
    );
    assert!(!exec_overview.config.allow_remote_delegation);

    // P14a：执行端检测、偏好修改、执行端启停均返回暂缓状态
    assert_eq!(
        ipc_err_id(f.backend.detect_executors().unwrap_err()),
        IpcErrorId::DelegationPaused
    );
    assert_eq!(
        ipc_err_id(
            f.backend
                .update_execution_config(UpdateExecutionConfigRequest {
                    expected_revision: Some(exec_overview.config.revision),
                    allow_remote_delegation: Some(true),
                    ..Default::default()
                })
                .unwrap_err()
        ),
        IpcErrorId::DelegationPaused
    );
    assert_eq!(
        ipc_err_id(
            f.backend
                .set_executor_enabled(SetExecutorEnabledRequest {
                    executor_id: "ex_any".into(),
                    enabled: true,
                })
                .unwrap_err()
        ),
        IpcErrorId::DelegationPaused
    );

    // 创建带本机工作区的项目
    let ws_dir = f.paths.data_dir.join("p12-project-ws");
    fs::create_dir_all(&ws_dir).unwrap();
    let project = f
        .backend
        .save_project(ProjectInput {
            id: None,
            expected_revision: None,
            name: "Website P12".into(),
            summary: "Demo site".into(),
            workspaces: vec![ProjectWorkspaceInput {
                id: None,
                env_id: EnvId::windows(),
                path: ws_dir.to_string_lossy().into_owned(),
                label: Some("website/".into()),
            }],
            links: vec![],
        })
        .unwrap()
        .project;
    assert!(!project.remote_access.enabled);
    assert!(project.execution_pref.mode.is_none());

    // P14a：项目执行偏好修改返回暂缓状态，不改写已有偏好
    assert_eq!(
        ipc_err_id(
            f.backend
                .update_project_execution_pref(UpdateProjectExecutionPrefRequest {
                    project_id: project.id.clone(),
                    expected_revision: Some(project.revision),
                    execution_pref: ProjectExecutionPreference {
                        mode: Some(ExecutionPreference::PreferDelegate),
                        default_device_id: None,
                        default_executor_id: None,
                    },
                    explicit_user_intent: true,
                })
                .unwrap_err()
        ),
        IpcErrorId::DelegationPaused
    );

    // 存量 delegate_only 项目保持强制关闭直接工作区读写与运行权限，绝不静默扩权
    let project = f
        .backend
        .update_project_remote_access(UpdateProjectRemoteAccessRequest {
            project_id: project.id.clone(),
            expected_revision: Some(project.revision),
            remote_access: ProjectRemoteAccess {
                enabled: true,
                allow_metadata: true,
                allow_ws_read: true,
                allow_ws_edit: true,
                allow_ws_exec: true,
                allow_delegate: true,
                delegate_only: true,
                summary_only: true,
            },
        })
        .unwrap();
    assert!(project.remote_access.delegate_only);
    assert!(!project.remote_access.allow_ws_read);
    assert!(!project.remote_access.allow_ws_edit);
    assert!(!project.remote_access.allow_ws_exec);
    assert!(project.workspaces[0].remote_access.delegate_only);
    assert!(!project.workspaces[0].remote_access.read_files);

    // P14a：新委派与改派请求均明确返回 DelegationPaused
    let paused_delegate = f
        .backend
        .delegate_task(DelegateTaskRequest {
            task_id: None,
            expected_revision: None,
            idempotency_key: Some("p14a-idem-1".into()),
            project_id: Some(project.id.clone()),
            title: "Update landing page".into(),
            goal: Some("Refresh hero copy".into()),
            asset_ids: vec![],
            workspace_id: Some(project.workspaces[0].id.clone()),
            executor_id: "ex_win_codex".into(),
            initiator: None,
            client_id: Some("rc_remote".into()),
            return_scope: Some(RemoteReturnScope::SummaryOnly),
            read_only_phase: false,
            wait_for_device: false,
        })
        .unwrap_err();
    assert_eq!(ipc_err_id(paused_delegate), IpcErrorId::DelegationPaused);

    // 写入一条存量已委派待执行任务，确认改派拒绝，且取消仍可用
    let legacy_task: Task = serde_json::from_value(serde_json::json!({
        "id": "tsk_legacy_p14a",
        "taskKey": "legacy-p14a",
        "title": "Legacy delegated task",
        "goal": "Check cancel & verify",
        "projectId": project.id,
        "status": "waiting-device",
        "executionMode": "delegate",
        "executorId": "ex_win_codex",
        "deviceLabel": "Desktop",
        "envId": "windows",
        "revision": 1,
        "resultUnknown": false,
        "latestHandoffRevision": 1,
        "createdAt": "2026-12-17T00:00:00Z",
        "updatedAt": "2026-12-17T00:00:00Z",
        "runs": [{
            "id": "run_legacy_1",
            "taskId": "tsk_legacy_p14a",
            "executionMode": "delegate",
            "executorId": "ex_win_codex",
            "deviceLabel": "Desktop",
            "envId": "windows",
            "channel": "delegated",
            "status": "waiting-device",
            "operationIds": [],
            "startedAt": "2026-12-17T00:00:00Z"
        }]
    }))
    .unwrap();
    f.backend.database().unwrap().upsert_task(&legacy_task).unwrap();

    // 后台同步不会启动旧队列任务
    assert!(f.backend.sync_delegated_runs().unwrap().is_empty());
    assert_eq!(
        f.backend
            .database()
            .unwrap()
            .require_task(&legacy_task.id)
            .unwrap()
            .status,
        TaskStatus::WaitingDevice
    );

    let paused_switch = f
        .backend
        .switch_task_executor(SwitchTaskExecutorRequest {
            task_id: legacy_task.id.clone(),
            expected_revision: Some(legacy_task.revision),
            mode: ExecutionModeChoice::Direct,
            executor_id: None,
            reason: Some("Switch blocked while paused".into()),
            idempotency_key: None,
        })
        .unwrap_err();
    assert_eq!(ipc_err_id(paused_switch), IpcErrorId::DelegationPaused);

    let cancelled = f
        .backend
        .cancel_task_run(CancelTaskRunRequest {
            task_id: legacy_task.id.clone(),
            expected_revision: Some(legacy_task.revision),
            reason: Some("User stopped queued legacy task".into()),
        })
        .unwrap();
    assert_eq!(cancelled.status, TaskStatus::Cancelled);
}

#[test]
fn p12a_named_tunnel_validates_before_vault_and_supervisor_tracks_delayed_url_and_backoff() {
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use crate::paths::Paths;
    use crate::remote::tunnel::{RunningTunnel, TunnelRuntime};

    struct ScriptedTunnel {
        alive: Arc<AtomicBool>,
        url: Arc<Mutex<Option<String>>>,
    }
    impl RunningTunnel for ScriptedTunnel {
        fn public_url(&self) -> Option<String> {
            self.url.lock().unwrap().clone()
        }
        fn poll_alive(&mut self) -> bool {
            self.alive.load(Ordering::SeqCst)
        }
        fn stop(&mut self) {
            self.alive.store(false, Ordering::SeqCst);
        }
    }

    struct ScriptedRuntime {
        spawns: AtomicU32,
        fail_spawns: AtomicBool,
        current_alive: Mutex<Arc<AtomicBool>>,
        current_url: Mutex<Arc<Mutex<Option<String>>>>,
        next_initial_url: Mutex<Option<String>>,
    }
    impl TunnelRuntime for ScriptedRuntime {
        fn detect(&self, _paths: &Paths) -> CloudflaredStatus {
            CloudflaredStatus {
                installed: true,
                path: Some("fake-cloudflared".into()),
                version: Some("cloudflared 2026.2.1".into()),
                managed: true,
                downloading: false,
                error_id: None,
            }
        }
        fn download(&self, paths: &Paths) -> std::result::Result<CloudflaredStatus, String> {
            Ok(self.detect(paths))
        }
        fn spawn_tunnel(
            &self,
            _binary: &Path,
            _local_port: u16,
            _mode: RemoteTunnelMode,
            _named_token: Option<&str>,
            _named_hostname: Option<&str>,
        ) -> std::result::Result<Box<dyn RunningTunnel>, String> {
            self.spawns.fetch_add(1, Ordering::SeqCst);
            if self.fail_spawns.load(Ordering::SeqCst) {
                return Err("tunnel-exited".into());
            }
            let alive = Arc::new(AtomicBool::new(true));
            let init_url = self.next_initial_url.lock().unwrap().clone();
            let url = Arc::new(Mutex::new(init_url));
            *self.current_alive.lock().unwrap() = Arc::clone(&alive);
            *self.current_url.lock().unwrap() = Arc::clone(&url);
            Ok(Box::new(ScriptedTunnel { alive, url }))
        }
    }

    let f = Fixture::new();

    // 1. Named Tunnel 缺少域名时必须在写凭据库之前拒绝，绝不污染凭据库
    let bad = f
        .backend
        .update_remote_config(RemoteConfigPatch {
            tunnel_mode: Some(RemoteTunnelMode::Named),
            named_tunnel_token: Some("secret-should-not-save".into()),
            named_tunnel_hostname: Some("".into()),
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(ipc_err_id(bad), IpcErrorId::TunnelConfigInvalid);
    assert!(
        f.backend
            .credentials
            .get("cloudlink:remote:named_tunnel_token")
            .unwrap()
            .is_none()
    );

    // 2. 注入可控隧道运行时（退避单位 20ms）验证异步 Quick URL 发现 + 意外退出立即清缓存 + 退避重启 + 停止取消重连
    let rt = Arc::new(ScriptedRuntime {
        spawns: AtomicU32::new(0),
        fail_spawns: AtomicBool::new(false),
        current_alive: Mutex::new(Arc::new(AtomicBool::new(false))),
        current_url: Mutex::new(Arc::new(Mutex::new(None))),
        next_initial_url: Mutex::new(None),
    });
    f.backend
        .set_tunnel_runtime_for_test(Arc::clone(&rt) as Arc<dyn TunnelRuntime>, 20);

    let started = f
        .backend
        .update_remote_config(RemoteConfigPatch {
            enabled: Some(true),
            tunnel_mode: Some(RemoteTunnelMode::Quick),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(started.status.tunnel_state, RemoteTunnelState::Starting);
    assert!(started.status.public_url.is_none());

    // 模拟 cloudflared 稍后打印出 trycloudflare.com URL
    *rt.current_url.lock().unwrap().lock().unwrap() = Some("https://delayed-quick.trycloudflare.com".into());
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let ov = f.backend.get_remote_overview().unwrap();
        if ov.status.tunnel_state == RemoteTunnelState::Running
            && ov.status.public_url.as_deref() == Some("https://delayed-quick.trycloudflare.com")
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "delayed quick url was not picked up: {:?}",
            ov.status
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    // 3. 模拟隧道进程意外退出：即使曾缓存过 public_url，也必须立刻清空并进入重连，再由 supervisor 自动重启
    *rt.next_initial_url.lock().unwrap() = Some("https://recovered-quick.trycloudflare.com".into());
    rt.current_alive.lock().unwrap().store(false, Ordering::SeqCst);
    let after_drop = f.backend.get_remote_overview().unwrap();
    assert_ne!(after_drop.status.tunnel_state, RemoteTunnelState::Running);
    assert!(after_drop.status.public_url.is_none());

    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let ov = f.backend.get_remote_overview().unwrap();
        if rt.spawns.load(Ordering::SeqCst) >= 2
            && ov.status.tunnel_state == RemoteTunnelState::Running
            && ov.status.public_url.as_deref() == Some("https://recovered-quick.trycloudflare.com")
        {
            assert_eq!(ov.status.reconnect_attempt, 0);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "tunnel supervisor did not respawn: spawns={}, status={:?}",
            rt.spawns.load(Ordering::SeqCst),
            ov.status
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    // 4. 停止远程服务立即取消后台退避重连
    rt.fail_spawns.store(true, Ordering::SeqCst);
    rt.current_alive.lock().unwrap().store(false, Ordering::SeqCst);
    f.backend.stop_remote_server().unwrap();
    let frozen_spawns = rt.spawns.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(120));
    assert_eq!(rt.spawns.load(Ordering::SeqCst), frozen_spawns);
    let stopped = f.backend.get_remote_overview().unwrap();
    assert_eq!(stopped.status.tunnel_state, RemoteTunnelState::Stopped);
    assert!(stopped.status.public_url.is_none());
}

#[test]
fn p12c_background_delegation_watcher_tracks_existing_exited_run_without_caller_poll() {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    use crate::delegation::{DelegatedRunRequest, DelegatedRunStatus, DelegationDriver, FakeExecutorProbe};

    let f = Fixture::new();
    f.backend.delegation.watcher_poll_ms.store(30, Ordering::SeqCst);

    let task: Task = serde_json::from_value(serde_json::json!({
        "id": "tsk_bg_watch",
        "taskKey": "bg-watch",
        "title": "Background fix",
        "goal": "Finish after chat closes",
        "status": "in-progress",
        "executionMode": "delegate",
        "executorId": "ex_win_codex",
        "deviceLabel": "Desktop",
        "envId": "windows",
        "revision": 1,
        "resultUnknown": false,
        "latestHandoffRevision": 1,
        "createdAt": "2026-12-17T00:00:00Z",
        "updatedAt": "2026-12-17T00:00:00Z",
        "runs": [{
            "id": "run_bg_1",
            "taskId": "tsk_bg_watch",
            "executionMode": "delegate",
            "executorId": "ex_win_codex",
            "deviceLabel": "Desktop",
            "envId": "windows",
            "channel": "delegated",
            "status": "in-progress",
            "externalRunRef": "fake:1",
            "operationIds": [],
            "startedAt": "2026-12-17T00:00:00Z"
        }]
    }))
    .unwrap();
    f.backend.database().unwrap().upsert_task(&task).unwrap();
    let driver = f.backend.delegation.fake_driver.as_ref().expect("fake driver in test");
    let handle = driver
        .start(&DelegatedRunRequest {
            task_id: task.id.clone(),
            run_id: "run_bg_1".into(),
            executor: FakeExecutorProbe::default().executors[0].clone(),
            workspace_path: None,
            prompt: String::new(),
            read_only_phase: false,
            summary_only: false,
        })
        .unwrap();
    f.backend
        .delegation
        .manager
        .track_existing_run(task.id.clone(), "run_bg_1".into(), handle);
    f.backend.ensure_delegation_watcher();

    // 模拟发起会话已关闭且未再轮询，而存量后台 Agent 进程退出完成
    driver.transition_running(DelegatedRunStatus::Succeeded {
        summary: "Background agent completed edit".into(),
        tests_passed: None,
        diffs: vec![],
    });

    // 仅检查底层数据库（不触发 list_tasks / task_status），验证后台监控线程自动落盘新状态与交接快照
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let current = f.backend.database().unwrap().require_task(&task.id).unwrap();
        if current.status == TaskStatus::WaitingAcceptance {
            let snaps = f.backend.database().unwrap().list_handoff_revisions(&task.id).unwrap();
            assert_eq!(snaps[0].status, TaskStatus::WaitingAcceptance);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "background delegation watcher did not update exited task; status={:?}",
            current.status
        );
        std::thread::sleep(Duration::from_millis(25));
    }

    f.backend.stop_execution();
}

#[test]
fn p14d_direct_url_upgrade_isolation_https_copy_quick_change_reset_and_hub_pending_sync() {
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use crate::model::hub::{HubSyncState, RemoteRunningMode};
    use crate::model::misc::ActivityQuery;
    use crate::paths::Paths;
    use crate::remote::tunnel::{RunningTunnel, TunnelRuntime};

    struct SwapUrlTunnel {
        alive: Arc<AtomicBool>,
        url: String,
    }
    impl RunningTunnel for SwapUrlTunnel {
        fn public_url(&self) -> Option<String> {
            Some(self.url.clone())
        }
        fn poll_alive(&mut self) -> bool {
            self.alive.load(Ordering::SeqCst)
        }
        fn stop(&mut self) {
            self.alive.store(false, Ordering::SeqCst);
        }
    }

    struct SwapUrlRuntime {
        next_url: Mutex<String>,
        current_alive: Mutex<Arc<AtomicBool>>,
    }
    impl TunnelRuntime for SwapUrlRuntime {
        fn detect(&self, _paths: &Paths) -> CloudflaredStatus {
            CloudflaredStatus {
                installed: true,
                path: Some("fake-cloudflared".into()),
                version: Some("cloudflared 2026.2.1".into()),
                managed: true,
                downloading: false,
                error_id: None,
            }
        }
        fn download(&self, paths: &Paths) -> std::result::Result<CloudflaredStatus, String> {
            Ok(self.detect(paths))
        }
        fn spawn_tunnel(
            &self,
            _binary: &Path,
            _local_port: u16,
            _mode: RemoteTunnelMode,
            _named_token: Option<&str>,
            _named_hostname: Option<&str>,
        ) -> std::result::Result<Box<dyn RunningTunnel>, String> {
            let alive = Arc::new(AtomicBool::new(true));
            *self.current_alive.lock().unwrap() = Arc::clone(&alive);
            Ok(Box::new(SwapUrlTunnel {
                alive,
                url: self.next_url.lock().unwrap().clone(),
            }))
        }
    }

    let f = Fixture::new();
    let asset = f.seed_ready_server();
    let asset_id = asset.id().to_string();

    // 1. 模拟从 v0.9.0 升级：预先存在带授权的旧版 Bearer 客户端，开启远程后新生成的默认专属地址绝不合并旧授权
    let legacy = f
        .backend
        .create_remote_client(CreateRemoteClientRequest {
            name: "旧版客户端".into(),
            preset: RemoteClientPreset::Orca,
            auth_method: RemoteAuthMethod::Bearer,
        })
        .unwrap();
    f.backend
        .set_asset_remote_grant(SetAssetRemoteGrantRequest {
            client_id: legacy.client.id.clone(),
            asset_id: asset_id.clone(),
            expected_revision: Some(legacy.client.revision),
            grant: Some(RemoteAssetGrant {
                asset_id: asset_id.clone(),
                allow_read: true,
                allow_query: true,
                allow_change: false,
                allow_dangerous: false,
                include_future_scope: false,
                return_scope: RemoteReturnScope::Full,
            }),
            confirmed_scope_expansion: true,
        })
        .unwrap();

    let rt = Arc::new(SwapUrlRuntime {
        next_url: Mutex::new("https://first-quick.trycloudflare.com".into()),
        current_alive: Mutex::new(Arc::new(AtomicBool::new(false))),
    });
    f.backend
        .set_tunnel_runtime_for_test(Arc::clone(&rt) as Arc<dyn TunnelRuntime>, 20);

    let enabled = f
        .backend
        .update_remote_config(RemoteConfigPatch {
            enabled: Some(true),
            tunnel_mode: Some(RemoteTunnelMode::Quick),
            ..Default::default()
        })
        .unwrap();
    let default_direct = enabled
        .clients
        .iter()
        .find(|c| c.auth_method == RemoteAuthMethod::DirectUrl && c.is_default)
        .expect("default direct url created");
    assert!(default_direct.asset_grants.is_empty());
    assert!(default_direct.project_grants.is_empty());
    assert!(!enabled.status.public_url_changed);

    // 2. 主动复制返回完整 HTTPS URL，且 SQLite 与活动日志中绝不出现明文密钥
    let copied = f.backend.copy_remote_direct_url(&default_direct.id).unwrap();
    assert!(copied.url.starts_with("https://first-quick.trycloudflare.com/mcp/clm_"));
    let secret_v1 = copied.url.rsplit("/mcp/").next().unwrap().to_string();
    assert!(!copied.masked_url.contains(&secret_v1));
    let raw_db = fs::read(f.paths.db_file()).unwrap();
    assert!(!raw_db.windows(secret_v1.len()).any(|w| w == secret_v1.as_bytes()));
    let activities = f
        .backend
        .list_activity(ActivityQuery {
            before: None,
            limit: 50,
            kinds: None,
            asset_id: None,
        })
        .unwrap();
    for item in &activities {
        let serialized = serde_json::to_string(item).unwrap();
        assert!(!serialized.contains(&secret_v1), "activity leaked secret: {serialized}");
    }

    // 3. Quick 临时域名变化时标出 public_url_changed，再次复制后自动清除
    *rt.next_url.lock().unwrap() = "https://second-quick.trycloudflare.com".into();
    rt.current_alive.lock().unwrap().store(false, Ordering::SeqCst);
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let ov = f.backend.get_remote_overview().unwrap();
        if ov.status.public_url.as_deref() == Some("https://second-quick.trycloudflare.com") {
            assert!(ov.status.public_url_changed);
            break;
        }
        assert!(Instant::now() < deadline, "quick url did not change: {:?}", ov.status);
        std::thread::sleep(Duration::from_millis(20));
    }
    let copied2 = f.backend.copy_remote_direct_url(&default_direct.id).unwrap();
    assert!(
        copied2
            .url
            .starts_with("https://second-quick.trycloudflare.com/mcp/clm_")
    );
    assert!(!f.backend.get_remote_overview().unwrap().status.public_url_changed);

    // 4. 隧道停止时拒绝返回明文 http://127.0.0.1 地址
    f.backend.stop_remote_server().unwrap();
    assert_eq!(
        ipc_err_id(f.backend.copy_remote_direct_url(&default_direct.id).unwrap_err()),
        IpcErrorId::RemotePublicUrlUnavailable
    );
    f.backend.start_remote_server().unwrap();

    // 5. 新建独立专属地址并重置默认地址，验证新旧密钥替换与零明文落盘
    let second = f
        .backend
        .create_remote_direct_url(CreateDirectUrlRequest {
            name: "只读分析地址".into(),
        })
        .unwrap();
    assert!(!second.is_default);
    assert!(second.asset_grants.is_empty());

    let reset_res = f.backend.reset_remote_direct_url(&default_direct.id).unwrap();
    assert!(!reset_res.hub_sync_pending);
    let copied_after_reset = f.backend.copy_remote_direct_url(&default_direct.id).unwrap();
    let secret_v2 = copied_after_reset.url.rsplit("/mcp/").next().unwrap().to_string();
    assert_ne!(secret_v1, secret_v2);
    let alternate = format!("remote:direct-url:{}:alternate", default_direct.id);
    assert!(f.backend.credentials.get(&alternate).unwrap().is_some());

    // 6. 配置离线 Hub 后重置专属地址，必须诚实标出 pending-sync，且 HTTP 协议 Hub 拒绝复制
    {
        let db = f.backend.database().unwrap();
        let mut hcfg = db.get_hub_config().unwrap();
        hcfg.enabled = true;
        hcfg.hub_id = Some("hub_offline_p14d".into());
        hcfg.hub_url = Some("http://127.0.0.1:9".into());
        hcfg.pairing_configured = true;
        db.put_hub_config(&hcfg).unwrap();
    }
    f.backend
        .update_remote_config(RemoteConfigPatch {
            running_mode: Some(RemoteRunningMode::SelfHostedHub),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        ipc_err_id(f.backend.copy_remote_direct_url(&default_direct.id).unwrap_err()),
        IpcErrorId::RemotePublicUrlUnavailable
    );
    let offline_reset = f.backend.reset_remote_direct_url(&default_direct.id).unwrap();
    assert!(offline_reset.hub_sync_pending);
    assert_eq!(offline_reset.client.hub_sync_state, Some(HubSyncState::PendingSync));

    // A revocation acknowledgement alone cannot confirm publication. An older sync cannot clear it either.
    {
        let db = f.backend.database().unwrap();
        let pending = db.list_pending_revocations(true).unwrap();
        let revoke = pending.iter().find(|r| r.target_kind == "direct-url-reset").unwrap();
        let publish = pending.iter().find(|r| r.target_kind == "direct-url-publish").unwrap();
        let now = crate::time::now_rfc3339();
        db.ack_pending_revocation(&revoke.id, &now).unwrap();
        db.ack_hub_sync(&[], &now).unwrap();
        let state = || db.require_remote_client(&default_direct.id).unwrap().hub_sync_state;
        assert_eq!(state(), Some(HubSyncState::PendingSync));
        db.ack_hub_sync(std::slice::from_ref(&publish.id), &now).unwrap();
        assert_eq!(state(), Some(HubSyncState::Synced));
    }

    // 7. reset_data 必须清理凭据库中的所有专属地址密钥
    let key1 = format!("remote:direct-url:{}", default_direct.id);
    let key2 = format!("remote:direct-url:{}", second.id);
    assert!(f.backend.credentials.get(&key1).unwrap().is_some());
    assert!(f.backend.credentials.get(&key2).unwrap().is_some());
    f.backend.reset_data().unwrap();
    assert!(f.backend.credentials.get(&alternate).unwrap().is_none());
    assert!(f.backend.credentials.get(&key1).unwrap().is_none());
    assert!(f.backend.credentials.get(&key2).unwrap().is_none());
}
