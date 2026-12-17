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

    // 试连应通过真实本地 PublicServer /health 探测并记录 capabilities.verified
    let tested = f.backend.test_remote_client(&created.client.id).unwrap();
    assert!(tested.ok);
    assert_eq!(tested.status_code, Some(200));
    assert!(tested.capabilities.verified);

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
