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
use crate::model::task::TaskStatus;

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

    // 全局吊销并轮换全部令牌
    let rotated = f.backend.revoke_all_remote_tokens().unwrap();
    assert_eq!(rotated.revoked_clients, 1);
    assert!(rotated.revoked_tokens >= 1);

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

    // 全局默认：按需选择，远程委派默认关闭
    let exec_overview = f.backend.get_execution_overview().unwrap();
    assert_eq!(
        exec_overview.config.default_preference,
        ExecutionPreference::AskAsNeeded
    );
    assert!(!exec_overview.config.allow_remote_delegation);

    // 检测执行端（FakeExecutorProbe 返回已验证可用的与不可用的执行端）
    let detected = f.backend.detect_executors().unwrap();
    assert!(!detected.executors.is_empty());
    let available = detected
        .executors
        .iter()
        .find(|e| e.available)
        .expect("at least one available executor")
        .clone();

    // 启用已验证执行端
    let enabled_ex = f
        .backend
        .set_executor_enabled(SetExecutorEnabledRequest {
            executor_id: available.id.clone(),
            enabled: true,
        })
        .unwrap();
    assert!(enabled_ex.enabled);

    // 不可用执行端拒绝启用
    if let Some(unavail) = detected.executors.iter().find(|e| !e.available) {
        let err = f
            .backend
            .set_executor_enabled(SetExecutorEnabledRequest {
                executor_id: unavail.id.clone(),
                enabled: true,
            })
            .unwrap_err();
        assert_eq!(ipc_err_id(err), IpcErrorId::ExecutorUnavailable);
    }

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

    // 项目执行偏好：未显式声明用户意图必须拒绝
    let no_intent = f
        .backend
        .update_project_execution_pref(UpdateProjectExecutionPrefRequest {
            project_id: project.id.clone(),
            expected_revision: Some(project.revision),
            execution_pref: ProjectExecutionPreference {
                mode: Some(ExecutionPreference::PreferDelegate),
                default_device_id: None,
                default_executor_id: Some(available.id.clone()),
            },
            explicit_user_intent: false,
        })
        .unwrap_err();
    assert_eq!(ipc_err_id(no_intent), IpcErrorId::PreferenceIntentRequired);

    // 显式确认后保存项目偏好
    let project = f
        .backend
        .update_project_execution_pref(UpdateProjectExecutionPrefRequest {
            project_id: project.id.clone(),
            expected_revision: Some(project.revision),
            execution_pref: ProjectExecutionPreference {
                mode: Some(ExecutionPreference::PreferDelegate),
                default_device_id: None,
                default_executor_id: Some(available.id.clone()),
            },
            explicit_user_intent: true,
        })
        .unwrap();
    assert_eq!(project.execution_pref.mode, Some(ExecutionPreference::PreferDelegate));

    // 开启项目远程访问并勾选 delegate_only：直接读写工作区开关必须被自动清空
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

    // 未开启全局 allow_remote_delegation 时，远程委派任务必须拒绝
    let denied_delegate = f
        .backend
        .delegate_task(DelegateTaskRequest {
            task_id: None,
            expected_revision: None,
            idempotency_key: Some("p12-idem-1".into()),
            project_id: Some(project.id.clone()),
            title: "Update landing page".into(),
            goal: Some("Refresh hero copy".into()),
            asset_ids: vec![],
            workspace_id: Some(project.workspaces[0].id.clone()),
            executor_id: available.id.clone(),
            initiator: None,
            client_id: Some("rc_remote".into()),
            return_scope: Some(RemoteReturnScope::SummaryOnly),
            read_only_phase: false,
            wait_for_device: false,
        })
        .unwrap_err();
    assert_eq!(ipc_err_id(denied_delegate), IpcErrorId::DelegationDisabled);

    // 开启允许远程委派后，委派 → 切换执行者 → 取消运行全链路通过
    f.backend
        .update_execution_config(UpdateExecutionConfigRequest {
            expected_revision: Some(exec_overview.config.revision),
            allow_remote_delegation: Some(true),
            default_preference: Some(ExecutionPreference::AskAsNeeded),
            ..Default::default()
        })
        .unwrap();

    let delegated = f
        .backend
        .delegate_task(DelegateTaskRequest {
            task_id: None,
            expected_revision: None,
            idempotency_key: Some("p12-idem-2".into()),
            project_id: Some(project.id.clone()),
            title: "Update landing page".into(),
            goal: Some("Refresh hero copy".into()),
            asset_ids: vec![],
            workspace_id: Some(project.workspaces[0].id.clone()),
            executor_id: available.id.clone(),
            initiator: None,
            client_id: None,
            return_scope: Some(RemoteReturnScope::SummaryOnly),
            read_only_phase: false,
            wait_for_device: false,
        })
        .unwrap();
    assert_eq!(delegated.execution_mode, Some(ExecutionModeChoice::Delegate));
    assert_eq!(delegated.executor_id.as_deref(), Some(available.id.as_str()));

    // 项目启用了 delegate_only，直接切换为 Direct 必须被拦截
    let blocked_switch = f
        .backend
        .switch_task_executor(SwitchTaskExecutorRequest {
            task_id: delegated.id.clone(),
            expected_revision: Some(delegated.revision),
            mode: ExecutionModeChoice::Direct,
            executor_id: None,
            reason: Some("Try direct while delegate_only".into()),
            idempotency_key: None,
        })
        .unwrap_err();
    assert_eq!(ipc_err_id(blocked_switch), IpcErrorId::ScopeDenied);

    // 关闭项目 delegate_only 后，允许同 task_id 切换为 Direct
    f.backend
        .update_project_remote_access(UpdateProjectRemoteAccessRequest {
            project_id: project.id.clone(),
            expected_revision: Some(project.revision),
            remote_access: ProjectRemoteAccess {
                enabled: true,
                allow_metadata: true,
                allow_ws_read: true,
                allow_ws_edit: false,
                allow_ws_exec: false,
                allow_delegate: true,
                delegate_only: false,
                summary_only: true,
            },
        })
        .unwrap();

    let switched = f
        .backend
        .switch_task_executor(SwitchTaskExecutorRequest {
            task_id: delegated.id.clone(),
            expected_revision: Some(delegated.revision),
            mode: ExecutionModeChoice::Direct,
            executor_id: None,
            reason: Some("Switch to direct verification".into()),
            idempotency_key: None,
        })
        .unwrap();
    assert_eq!(switched.id, delegated.id);
    assert_eq!(switched.execution_mode, Some(ExecutionModeChoice::Direct));

    let cancelled = f
        .backend
        .cancel_task_run(CancelTaskRunRequest {
            task_id: switched.id.clone(),
            expected_revision: Some(switched.revision),
            reason: Some("User stopped".into()),
        })
        .unwrap();
    assert!(matches!(
        cancelled.status,
        TaskStatus::Cancelled | TaskStatus::NeedsVerification
    ));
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
fn p12c_background_delegation_watcher_tracks_exited_run_without_caller_poll() {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    use crate::delegation::DelegatedRunStatus;

    let f = Fixture::new();
    f.backend.delegation.watcher_poll_ms.store(30, Ordering::SeqCst);

    let detected = f.backend.detect_executors().unwrap();
    let available = detected.executors.iter().find(|e| e.available).unwrap().clone();
    f.backend
        .set_executor_enabled(SetExecutorEnabledRequest {
            executor_id: available.id.clone(),
            enabled: true,
        })
        .unwrap();

    let task = f
        .backend
        .delegate_task(DelegateTaskRequest {
            task_id: None,
            expected_revision: None,
            idempotency_key: Some("bg-watch-1".into()),
            project_id: None,
            title: "Background fix".into(),
            goal: Some("Finish after chat closes".into()),
            asset_ids: vec![],
            workspace_id: None,
            executor_id: available.id,
            initiator: None,
            client_id: None,
            return_scope: None,
            read_only_phase: false,
            wait_for_device: false,
        })
        .unwrap();
    assert_eq!(task.status, TaskStatus::InProgress);

    // 模拟发起会话已关闭且未再轮询，而后台 Agent 进程退出完成
    f.backend
        .delegation
        .fake_driver
        .as_ref()
        .expect("fake driver in test")
        .transition_running(DelegatedRunStatus::Succeeded {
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
