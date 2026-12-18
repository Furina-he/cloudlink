//! P13a–c 桌面端 Backend 集成验收测试（全隔离临时目录 + 内存凭据库 + 真实回环 Hub/Mock API，绝不触碰真实配置）。

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::time::Duration;

use super::tests::Fixture;
use crate::error::AppError;
use crate::hub::server::{HubServerConfig, start_hub_server};
use crate::model::asset::{Asset, AssetAgent, CliAsset, CliBinary, CliInfo, CliProvider, CliTag, Guardrails, Mode};
use crate::model::delegation::{ExecutorUnavailableReason, SetExecutorEnabledRequest};
use crate::model::delivery::AgentBrand;
use crate::model::env::EnvId;
use crate::model::hub::*;
use crate::model::misc::IpcErrorId;
use crate::model::remote::{CreateRemoteClientRequest, RemoteAuthMethod, RemoteClientPreset};

fn ipc_err_id(err: AppError) -> IpcErrorId {
    match err {
        AppError::Ipc { id, .. } => id,
        other => panic!("expected AppError::Ipc, got {other:?}"),
    }
}

#[test]
fn p13a_desktop_hub_deploy_pair_ssh_revocation_pending_sync_and_reset() {
    crate::remote::ensure_tls_provider();
    let f = Fixture::new();

    // 默认未配置 Hub
    let init = f.backend.get_hub_overview().unwrap();
    assert!(!init.config.enabled);
    assert!(!init.config.pairing_configured);
    assert!(init.offline_servers.is_empty());
    assert!(init.conflicts.is_empty());

    // 准备一台已验证服务器
    let saved_asset = f.seed_ready_server();
    let asset_id = match &saved_asset {
        Asset::Vps(s) => s.id.clone(),
        _ => panic!("expected vps"),
    };

    // 1. 一键部署到已验证服务器（隔离模式执行干跑并脱敏脚本，密钥仅进凭据库不入 SQLite）
    let deployed = f
        .backend
        .deploy_hub_to_vps(DeployHubRequest {
            asset_id: asset_id.clone(),
            domain: Some("hub.example.test".into()),
            tls_mode: HubTlsMode::Acme,
            deploy_mode: HubDeployMode::SystemdBinary,
            listen_port: Some(8787),
            tunnel_token: None,
            expected_revision: Some(init.config.revision),
        })
        .unwrap();
    assert_eq!(deployed.hub_url, "https://hub.example.test");
    assert!(deployed.overview.config.pairing_configured);
    assert!(deployed.overview.config.hub_ssh_public_key.is_some());
    assert!(deployed.dry_run_script.as_deref().unwrap_or("").contains("<REDACTED>"));

    // 2. 启动真实回环自托管 Hub，验证错误密钥拒绝 & 正确密钥双向认证配对 + 反向 WS 连接
    let hub_dir = tempfile::tempdir().unwrap();
    let hub_secret = "desktop-p13-pairing-secret-0123456789abcdef";
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let mut hub = rt
        .block_on(start_hub_server(HubServerConfig {
            listen_addr: "127.0.0.1:0".into(),
            data_dir: hub_dir.path().to_path_buf(),
            hub_id: "hub_desktop_e2e".into(),
            public_url: None,
            pairing_secret: hub_secret.into(),
            tls_cert_path: None,
            tls_key_path: None,
            acme_webroot: None,
            allow_unauthenticated_initialize: false,
            known_hosts_path: None,
            offline_ssh_runner: None,
            consent_verifier: None,
        }))
        .unwrap();
    let hub_url = format!("http://127.0.0.1:{}", hub.addr.port());

    let bad = f
        .backend
        .pair_existing_hub(PairHubRequest {
            hub_url: hub_url.clone(),
            pairing_secret: "wrong-pairing-secret-0123456789".into(),
            hub_id: None,
            tls_mode: None,
            deployed_asset_id: None,
            deploy_mode: None,
            expected_revision: None,
        })
        .unwrap_err();
    assert_eq!(ipc_err_id(bad), IpcErrorId::HubAuthFailed);

    let paired = f
        .backend
        .pair_existing_hub(PairHubRequest {
            hub_url: hub_url.clone(),
            pairing_secret: hub_secret.into(),
            hub_id: Some("hub_desktop_e2e".into()),
            tls_mode: Some(HubTlsMode::ReverseProxy),
            deployed_asset_id: Some(asset_id.clone()),
            deploy_mode: Some(HubDeployMode::Docker),
            expected_revision: None,
        })
        .unwrap();
    assert!(paired.config.enabled);
    assert_eq!(paired.config.hub_id.as_deref(), Some("hub_desktop_e2e"));
    assert!(
        paired
            .config
            .hub_ssh_public_key
            .as_deref()
            .unwrap_or("")
            .starts_with("ssh-ed25519 ")
    );
    let remote_ov = f.backend.get_remote_overview().unwrap();
    assert_eq!(remote_ov.config.running_mode, RemoteRunningMode::SelfHostedHub);

    // 配对密钥绝不能以明文落盘 SQLite
    let raw_db = fs::read(f.paths.db_file()).unwrap();
    assert!(
        !raw_db.windows(hub_secret.len()).any(|w| w == hub_secret.as_bytes()),
        "Hub pairing secret must never appear in desktop SQLite"
    );

    // 等待反向 WS 连接建立
    let mut connected = false;
    for _ in 0..40 {
        let ov = f.backend.get_hub_overview().unwrap();
        if ov.status.connection_state == HubConnectionState::Connected {
            connected = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(connected, "desktop reverse WS uplink should connect to loopback Hub");

    // 3. 逐台开启 / 撤回服务器离机 SSH 公钥，验证离机能力预览同步切换
    let ssh_on = f
        .backend
        .set_offline_server_access(SetOfflineServerAccessRequest {
            asset_id: asset_id.clone(),
            enabled: true,
            expected_revision: None,
        })
        .unwrap();
    let srv_preview_on = ssh_on
        .previews
        .iter()
        .find(|p| p.id == asset_id)
        .expect("server preview");
    assert_eq!(srv_preview_on.status, OfflineCapabilityStatus::AvailableOffline);

    let ssh_off = f
        .backend
        .set_offline_server_access(SetOfflineServerAccessRequest {
            asset_id: asset_id.clone(),
            enabled: false,
            expected_revision: None,
        })
        .unwrap();
    let srv_preview_off = ssh_off
        .previews
        .iter()
        .find(|p| p.id == asset_id)
        .expect("server preview");
    assert_eq!(srv_preview_off.status, OfflineCapabilityStatus::RequiresDesktop);

    // 4. 创建远程客户端，验证 MCP 地址指向 Hub；然后关闭 Hub 模拟 Hub 离线，撤销客户端必须诚实标为「撤销待同步」
    let created = f
        .backend
        .create_remote_client(CreateRemoteClientRequest {
            name: "手机 Claude".into(),
            preset: RemoteClientPreset::Claude,
            auth_method: RemoteAuthMethod::Bearer,
        })
        .unwrap();
    assert_eq!(created.mcp_url.as_deref(), Some(format!("{hub_url}/mcp").as_str()));

    hub.stop();
    std::thread::sleep(Duration::from_millis(50));

    let revoked = f.backend.revoke_remote_client(&created.client.id).unwrap();
    assert!(revoked.revoked);
    assert_eq!(
        revoked.hub_sync_state,
        Some(HubSyncState::PendingSync),
        "revoking while Hub is unreachable must mark client pending-sync"
    );
    let after_revoke = f.backend.get_hub_overview().unwrap();
    assert_eq!(after_revoke.status.pending_revocations, 1);

    // 5. reset_data 必须清理 Hub 配置、待同步队列和凭据库中的配对密钥
    f.backend.reset_data().unwrap();
    let after_reset = f.backend.get_hub_overview().unwrap();
    assert!(!after_reset.config.enabled);
    assert!(!after_reset.config.pairing_configured);
    assert_eq!(after_reset.status.pending_revocations, 0);
    assert!(f.backend.credentials.get("hub:pairing-secret").unwrap().is_none());
}

#[test]
fn p13b_p13c_offline_cloud_vault_isolation_and_remote_orca_executors() {
    crate::remote::ensure_tls_provider();
    let f = Fixture::new();

    // 1. 准备一台 Cloudflare CLI 资源与极简本地模拟 API 端点（核验单行 Token）
    let cf_id = "ast_cf_p13_test".to_string();
    let cf_asset = Asset::Cli(CliAsset {
        tag: CliTag::Tag,
        id: cf_id.clone(),
        name: "Cloudflare 主账号".into(),
        summary: "Cloudflare test account".into(),
        agent: AssetAgent {
            agents: vec![],
            mode: Mode::ConfirmChanges,
        },
        guardrails: Guardrails::default(),
        notes: String::new(),
        created_at: "2026-12-18T00:00:00Z".into(),
        updated_at: "2026-12-18T00:00:00Z".into(),
        cli_provider: CliProvider::Cloudflare,
        handle: "cf-main".into(),
        account: Some("acc_1".into()),
        cli: CliInfo {
            binary: CliBinary::Cf,
            env_states: Default::default(),
            scope: vec![],
        },
        cloud_scope: None,
        github: None,
    });
    f.backend.database().unwrap().upsert_asset(&cf_asset).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server_stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_flag = Arc::clone(&server_stop);
    let _mock_thread = std::thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        while !stop_flag.load(std::sync::atomic::Ordering::SeqCst) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let mut buf = [0u8; 2048];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let body = if req.contains("GET /accounts") {
                        r#"{"success":true,"result":[{"id":"acc_1","name":"cf-prod"}]}"#
                    } else {
                        r#"{"success":true,"result":{"id":"tok_1","status":"active"}}"#
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes());
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    let cf_token = "cf_desktop_secret_token_never_in_sqlite";
    let saved_adapter = f
        .backend
        .save_offline_cloud_adapter(SaveOfflineCloudAdapterRequest {
            asset_id: cf_id.clone(),
            enabled: true,
            api_token: Some(cf_token.into()),
            oci_tenancy_ocid: None,
            oci_user_ocid: None,
            oci_fingerprint: None,
            oci_region: None,
            oci_private_key_pem: None,
            api_base_url: Some(format!("http://127.0.0.1:{port}")),
            expected_revision: None,
        })
        .unwrap();
    let cfg = saved_adapter
        .offline_clouds
        .iter()
        .find(|c| c.asset_id == cf_id)
        .unwrap();
    assert!(cfg.credential_configured);
    assert_eq!(cfg.status, CloudOfflineCredentialStatus::Unconfigured);

    let raw_db = fs::read(f.paths.db_file()).unwrap();
    assert!(
        !raw_db.windows(cf_token.len()).any(|w| w == cf_token.as_bytes()),
        "Cloud offline API token must never appear in SQLite"
    );

    let verified_adapter = f.backend.verify_offline_cloud_adapter(&cf_id).unwrap();
    server_stop.store(true, std::sync::atomic::Ordering::SeqCst);
    let verified_cfg = verified_adapter
        .offline_clouds
        .iter()
        .find(|c| c.asset_id == cf_id)
        .unwrap();
    assert_eq!(verified_cfg.status, CloudOfflineCredentialStatus::Verified);
    assert_eq!(verified_cfg.verified_identity.as_deref(), Some("cf-prod"));

    // 2. P13b/P13c：登记远程 Codex 与远程实验性 Orca 执行端，验证独立核验与重检保留
    let srv = f.seed_ready_server();
    let srv_id = srv.id().to_string();

    let reg_codex = f
        .backend
        .register_remote_executor(RegisterRemoteExecutorRequest {
            device_id: "dev_hk_build".into(),
            device_label: "香港编译机".into(),
            env_id: EnvId::parse("linux").unwrap(),
            agent: AgentBrand::Codex,
            label: "Codex · 香港编译机".into(),
            endpoint_url: None,
            ssh_asset_id: Some(srv_id.clone()),
            binary_path: Some("/usr/local/bin/codex".into()),
            experimental: false,
        })
        .unwrap();
    let codex_ex = reg_codex
        .executors
        .iter()
        .find(|e| e.device_id == "dev_hk_build" && e.agent == AgentBrand::Codex)
        .expect("remote codex registered");
    assert!(codex_ex.remote);
    assert!(!codex_ex.available);
    assert_eq!(
        ipc_err_id(
            f.backend
                .set_executor_enabled(SetExecutorEnabledRequest {
                    executor_id: codex_ex.id.clone(),
                    enabled: true,
                })
                .unwrap_err()
        ),
        IpcErrorId::ExecutorUnavailable
    );

    let after_verify = f
        .backend
        .verify_remote_executor(VerifyRemoteExecutorRequest {
            executor_id: codex_ex.id.clone(),
        })
        .unwrap();
    let verified_codex = after_verify.executors.iter().find(|e| e.id == codex_ex.id).unwrap();
    assert!(verified_codex.online);
    assert!(!verified_codex.available);
    assert!(!verified_codex.capabilities.can_start);
    assert_eq!(
        ipc_err_id(
            f.backend
                .set_executor_enabled(SetExecutorEnabledRequest {
                    executor_id: codex_ex.id.clone(),
                    enabled: true,
                })
                .unwrap_err()
        ),
        IpcErrorId::ExecutorUnavailable
    );

    // 重新检测本机执行端不得清空已登记的远程执行端
    let after_redetect = f.backend.detect_executors().unwrap();
    assert!(
        after_redetect
            .executors
            .iter()
            .any(|e| e.id == codex_ex.id && !e.enabled),
        "local redetection must preserve registered remote executors without enabling them"
    );

    // 远程 Orca（实验性）：核验后未暴露完整调度标志，必须保持 ExperimentalUnverified
    let reg_orca = f
        .backend
        .register_remote_executor(RegisterRemoteExecutorRequest {
            device_id: "dev_hk_build".into(),
            device_label: "香港编译机".into(),
            env_id: EnvId::parse("linux").unwrap(),
            agent: AgentBrand::Orca,
            label: "Orca · 香港编译机".into(),
            endpoint_url: None,
            ssh_asset_id: Some(srv_id),
            binary_path: Some("/usr/local/bin/orca".into()),
            experimental: true,
        })
        .unwrap();
    let orca_ex = reg_orca
        .executors
        .iter()
        .find(|e| e.agent == AgentBrand::Orca && e.remote)
        .unwrap();
    let after_orca_verify = f
        .backend
        .verify_remote_executor(VerifyRemoteExecutorRequest {
            executor_id: orca_ex.id.clone(),
        })
        .unwrap();
    let orca_checked = after_orca_verify.executors.iter().find(|e| e.id == orca_ex.id).unwrap();
    assert!(!orca_checked.available);
    assert_eq!(
        orca_checked.unavailable_reason,
        Some(ExecutorUnavailableReason::ExperimentalUnverified)
    );

    // 移除远程执行端
    let after_rm = f.backend.remove_remote_executor(&orca_ex.id).unwrap();
    assert!(!after_rm.executors.iter().any(|e| e.id == orca_ex.id));
}
