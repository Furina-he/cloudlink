//! P13a–c 自托管 Hub 端到端集成验收测试（全隔离临时目录 + 回环 HTTP/WS + 模拟云平台官方 API 端点）：
//! - P13a：Hub 启动、ACME HTTP-01、双向认证配对、反向 `wss://`/`ws://` 挂载、在线透传工作区与离线诚实降级、
//!   离线 SSH 专属公钥执行、幂等去重、并发冲突保留、授权单调防旧快照回流、离线撤销标待同步与重连补发；
//! - P13b：Cloudflare / Vercel / GitHub / Oracle Cloud (OCI RSA-SHA256) 四大云平台离机官方 REST 适配器，
//!   覆盖范围收窄、凭据失效、身份变更、红线拒绝与不可达降级；
//! - P13c：远程执行端独立核验与 Orca 实验性调度接口核验（区分执行结束、测试结果与用户目标达成）。

use std::collections::HashMap;
use std::fs;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http::{Request, Response, StatusCode};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use rsa::RsaPrivateKey;
use rsa::pkcs8::{EncodePrivateKey, LineEnding};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use cloudlink_core::db::Db;
use cloudlink_core::db::hub::HubPendingRevocation;
use cloudlink_core::delegation::{
    DelegationManager, FakeDelegationDriver, apply_remote_executor_verification,
    build_remote_executor, evaluate_orca_experimental_cli,
};
use cloudlink_core::hub::client::{
    DesktopHubConnectionConfig, pair_with_hub_http, push_cloud_credential_http,
    push_revocation_http, spawn_desktop_hub_link, sync_with_hub_http,
};
use cloudlink_core::hub::cloud_api::{
    CloudOfflineSecretMaterial, execute_cloud_api, verify_cloud_adapter,
};
use cloudlink_core::hub::protocol::{HubCredentialPushRequest, HubRevocationPayload};
use cloudlink_core::hub::server::{
    HubServerConfig, OfflineSshRunner, start_hub_server,
};
use cloudlink_core::hub::sync::{
    apply_hub_delta_on_desktop, build_desktop_sync_bundle,
    compute_offline_previews, resolve_hub_conflict,
};
use cloudlink_core::model::asset::*;
use cloudlink_core::model::delegation::ProjectRemoteAccess;
use cloudlink_core::model::delivery::AgentBrand;
use cloudlink_core::model::env::EnvId;
use cloudlink_core::model::github::*;
use cloudlink_core::model::hub::*;
use cloudlink_core::model::memory::*;
use cloudlink_core::model::monitor::{CollectionGap, MonitorHistoryQuery, ServerMonitorStatus};
use cloudlink_core::model::project::*;
use cloudlink_core::model::remote::*;
use cloudlink_core::model::task::*;
use cloudlink_core::paths::Paths;
use cloudlink_core::execution::Consent;
use cloudlink_core::remote::consent::{RemoteConsentPrompt, RemoteConsentVerifier};
use cloudlink_core::remote::oauth;
use cloudlink_core::remote::tools::{DesktopPassthrough, McpToolContext, OverviewCache};
use cloudlink_core::remote::{InfraCommandExecutor, InfraExecOutput, InfraExecRequest};

struct AllowOnceConsent;
impl RemoteConsentVerifier for AllowOnceConsent {
    fn request_once(&self, _prompt: &RemoteConsentPrompt, _supports_elicitation: bool) -> Consent {
        Consent::Once
    }
}

struct FakeDesktopInfra;
impl InfraCommandExecutor for FakeDesktopInfra {
    fn execute(&self, req: &InfraExecRequest) -> Result<InfraExecOutput, String> {
        Ok(InfraExecOutput {
            exit_code: Some(0),
            stdout: format!("desktop-exec: {} {}", req.asset_id, req.args.join(" ")),
            stderr: String::new(),
            duration_ms: 5,
            timed_out: false,
        })
    }
}

struct FakeHubOfflineSsh;
impl OfflineSshRunner for FakeHubOfflineSsh {
    fn run(
        &self,
        server: &ServerAsset,
        hub_private_key_pem: &str,
        remote_cmd: &str,
        _timeout_sec: u32,
    ) -> Result<InfraExecOutput, String> {
        assert!(hub_private_key_pem.contains("BEGIN OPENSSH PRIVATE KEY"));
        Ok(InfraExecOutput {
            exit_code: Some(0),
            stdout: format!("hub-offline-ssh[{}]: {remote_cmd}", server.id),
            stderr: String::new(),
            duration_ms: 7,
            timed_out: false,
        })
    }
}

fn sample_server(id: &str, alias: &str, name: &str) -> Asset {
    Asset::Vps(ServerAsset {
        tag: VpsTag::Tag,
        id: id.into(),
        name: name.into(),
        provider: Some("Tencent Cloud".into()),
        region: Some("HK".into()),
        tags: vec!["edge".into()],
        summary: "Edge reverse proxy".into(),
        connection: AssetConnection {
            source: ConnectionSource::Managed,
            ssh_alias: alias.into(),
            host: Some("203.0.113.10".into()),
            port: Some(22),
            user: Some("root".into()),
            auth: Some(AssetAuth {
                method: AuthMethod::Key,
                identity_file: Default::default(),
                generated_by_cloud_link: false,
                password_saved: false,
            }),
            proxy_jump: Some(None),
            defined_in: vec![EnvId::windows()],
            resolved: Some(ResolvedConnection {
                hostname: "203.0.113.10".into(),
                user: "root".into(),
                port: 22,
                proxy_jump: None,
                resolved_at: "2026-12-18T00:00:00Z".into(),
            }),
            verified: Some(ConnectionVerified {
                ok: true,
                at: "2026-12-18T00:00:00Z".into(),
                env_ids: vec![EnvId::windows()],
            }),
        },
        agent: AssetAgent {
            agents: vec!["claude-code".into()],
            mode: Mode::ConfirmChanges,
        },
        facts: AssetFacts::default(),
        paths: vec![],
        services: vec![],
        served_hostnames: vec!["cloudlink.blessc.com".into()],
        listening_ports: vec![],
        guardrails: Guardrails { rules: vec![] },
        export: ExportFlags {
            resolved_connection: false,
            listening_ports: false,
            image: true,
        },
        notes: String::new(),
        probe: AssetProbeInfo {
            last_run_id: None,
            last_success_at: None,
            status: ProbeState::Never,
        },
        created_at: "2026-12-18T00:00:00Z".into(),
        updated_at: "2026-12-18T00:00:00Z".into(),
    })
}

fn sample_cloud(id: &str, provider: CliProvider, account: &str) -> CliAsset {
    CliAsset {
        tag: CliTag::Tag,
        id: id.into(),
        cli_provider: provider,
        handle: format!("{}-{id}", provider.as_str()),
        name: format!("{} Account", provider.as_str()),
        account: Some(account.into()),
        summary: "Cloud test resource".into(),
        cli: CliInfo {
            binary: provider.binary(),
            env_states: Default::default(),
            scope: vec![
                CliScopeItem {
                    id: "zone_allow".into(),
                    kind: CliScopeKind::Zone,
                    name: "cloudlink.blessc.com".into(),
                    selected: true,
                    linked_asset_id: None,
                    oci: None,
                    address: None,
                    default_branch: None,
                    visibility: None,
                    repo_source: None,
                },
                CliScopeItem {
                    id: "zone_excluded".into(),
                    kind: CliScopeKind::Zone,
                    name: "private-excluded.example".into(),
                    selected: false,
                    linked_asset_id: None,
                    oci: None,
                    address: None,
                    default_branch: None,
                    visibility: None,
                    repo_source: None,
                },
            ],
        },
        cloud_scope: Some(CloudScopeConfig {
            mode: CloudScopeMode::Auto,
            selected_ids: vec![],
            excluded_ids: vec!["zone_excluded".into()],
            snapshot_status: CloudSnapshotStatus::Complete,
            snapshot_error_id: None,
            checked_at: None,
            revision: 1,
        }),
        github: (provider == CliProvider::Github).then(|| {
            let mut env_states = std::collections::BTreeMap::new();
            env_states.insert(
                EnvId::windows(),
                GithubSnapshot {
                    status: GithubSnapshotStatus::Complete,
                    identity: Some(GithubIdentity {
                        id: "owner_1".into(),
                        login: account.into(),
                        host: "github.com".into(),
                    }),
                    owner: Some(GithubOwner {
                        id: "owner_1".into(),
                        login: account.into(),
                        kind: GithubOwnerKind::User,
                    }),
                    repos: vec![
                        GithubRepo {
                            id: "repo_main".into(),
                            name: format!("{account}/cloudlink"),
                            owner_id: "owner_1".into(),
                            database_id: None,
                            default_branch: Some("main".into()),
                            visibility: Some(RepoVisibility::Public),
                            selected: true,
                        },
                        GithubRepo {
                            id: "repo_secret".into(),
                            name: format!("{account}/private-vault"),
                            owner_id: "owner_1".into(),
                            database_id: None,
                            default_branch: Some("main".into()),
                            visibility: Some(RepoVisibility::Private),
                            selected: false,
                        },
                    ],
                    checked_at: "2026-12-18T00:00:00Z".into(),
                    last_complete_at: Some("2026-12-18T00:00:00Z".into()),
                    reason_id: None,
                },
            );
            GithubConfig {
                host: "github.com".into(),
                owner: Some(GithubOwner {
                    id: "owner_1".into(),
                    login: account.into(),
                    kind: GithubOwnerKind::User,
                }),
                mode: GithubScopeMode::Auto,
                selected_repo_ids: vec![],
                excluded_repo_ids: vec!["repo_secret".into()],
                revision: 1,
                env_states,
                migration_pending: false,
            }
        }),
        agent: AssetAgent {
            agents: vec!["claude-code".into()],
            mode: Mode::ConfirmChanges,
        },
        guardrails: Guardrails { rules: vec![] },
        notes: String::new(),
        created_at: "2026-12-18T00:00:00Z".into(),
        updated_at: "2026-12-18T00:00:00Z".into(),
    }
}

async fn mcp_call(
    http: &reqwest::Client,
    base_url: &str,
    bearer: &str,
    tool_name: &str,
    arguments: Value,
) -> (u16, Value) {
    let req_bytes = serde_json::to_vec(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": tool_name, "arguments": arguments }
    }))
    .unwrap();
    let resp = http
        .post(format!("{base_url}/mcp"))
        .header("Authorization", format!("Bearer {bearer}"))
        .header("Content-Type", "application/json")
        .body(req_bytes)
        .send()
        .await
        .unwrap();
    let status = resp.status().as_u16();
    let body: Value = resp
        .text()
        .await
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null);
    (status, body)
}

#[tokio::test]
async fn p13a_hub_pair_online_passthrough_offline_ssh_conflicts_and_revocation_sync() {
    cloudlink_core::remote::ensure_tls_provider();
    let hub_dir = tempfile::tempdir().unwrap();
    let acme_dir = tempfile::tempdir().unwrap();
    fs::write(acme_dir.path().join("acme_token_123456"), "acme-challenge-ok").unwrap();

    let secret = "p13-hub-pairing-secret-0123456789abcdef";
    let mut hub = start_hub_server(HubServerConfig {
        listen_addr: "127.0.0.1:0".into(),
        data_dir: hub_dir.path().to_path_buf(),
        hub_id: "hub_e2e_1".into(),
        public_url: None,
        pairing_secret: secret.into(),
        tls_cert_path: None,
        tls_key_path: None,
        acme_webroot: Some(acme_dir.path().to_path_buf()),
        allow_unauthenticated_initialize: false,
        known_hosts_path: None,
        offline_ssh_runner: Some(Arc::new(FakeHubOfflineSsh)),
        consent_verifier: Some(Arc::new(AllowOnceConsent)),
    })
    .await
    .unwrap();
    let hub_url = format!("http://127.0.0.1:{}", hub.addr.port());
    let http = reqwest::Client::new();

    // 1. ACME HTTP-01 挑战响应与防路径遍历检查
    let acme_ok = http
        .get(format!("{hub_url}/.well-known/acme-challenge/acme_token_123456"))
        .send()
        .await
        .unwrap();
    assert_eq!(acme_ok.status(), 200);
    assert_eq!(acme_ok.text().await.unwrap(), "acme-challenge-ok");
    let acme_trav = http
        .get(format!("{hub_url}/.well-known/acme-challenge/..%2Fhub.master.key"))
        .send()
        .await
        .unwrap();
    assert_eq!(acme_trav.status(), 404);

    // 2. 双向认证配对：错密钥拒绝，正确密钥返回 Hub 专属 ed25519 公钥
    assert!(
        pair_with_hub_http(&hub_url, "wrong-secret-0123456789", "dev_desk", "主力电脑", "0.9.0")
            .await
            .is_err()
    );
    let paired = pair_with_hub_http(&hub_url, secret, "dev_desk", "主力电脑", "0.9.0")
        .await
        .unwrap();
    assert_eq!(paired.hub_id, "hub_e2e_1");
    assert!(paired.hub_ssh_public_key.starts_with("ssh-ed25519 "));
    assert!(paired.hub_ssh_fingerprint.starts_with("SHA256:"));

    // 3. 准备桌面端数据：1 个开启离机 SSH 的服务器、1 个仅在线服务器、1 个含工作区的项目、1 条记忆与 1 个客户端
    let desk_dir = tempfile::tempdir().unwrap();
    let ws_dir = tempfile::tempdir().unwrap();
    fs::write(ws_dir.path().join("README.md"), "# CloudLink Website\n").unwrap();

    let desk_paths = Paths::isolated_in(desk_dir.path());
    fs::create_dir_all(&desk_paths.data_dir).unwrap();
    let desk_db = Arc::new(Mutex::new(Db::open(&desk_paths.db_file()).unwrap()));
    let bearer_token = {
        let db = desk_db.lock().unwrap();
        db.put_remote_config(&RemoteConfig {
            enabled: true,
            running_mode: RemoteRunningMode::SelfHostedHub,
            ..Default::default()
        })
        .unwrap();
        db.put_hub_config(&HubConfig {
            enabled: true,
            hub_id: Some(paired.hub_id.clone()),
            hub_url: Some(hub_url.clone()),
            pairing_configured: true,
            hub_ssh_public_key: Some(paired.hub_ssh_public_key.clone()),
            hub_ssh_fingerprint: Some(paired.hub_ssh_fingerprint.clone()),
            ..Default::default()
        })
        .unwrap();
        db.bump_hub_auth_revision().unwrap();
        db.upsert_asset(&sample_server("ast_hk", "hk-edge", "香港边缘节点"))
            .unwrap();
        db.upsert_asset(&sample_server("ast_sg", "sg-db", "新加坡数据库"))
            .unwrap();
        db.upsert_offline_server(&OfflineServerAccess {
            asset_id: "ast_hk".into(),
            enabled: true,
            key_installed: true,
            key_fingerprint: Some(paired.hub_ssh_fingerprint.clone()),
            verified_at: Some("2026-12-18T00:00:00Z".into()),
            sync_state: HubSyncState::Synced,
            last_error_id: None,
            revision: 1,
        })
        .unwrap();

        let host_env_id = if cfg!(windows) {
            EnvId::windows()
        } else {
            EnvId::parse("linux").unwrap()
        };
        let ws = ProjectWorkspace {
            id: "ws_site".into(),
            device_id: "dev_desk".into(),
            device_label: "主力电脑".into(),
            env_id: host_env_id,
            path: ws_dir.path().to_string_lossy().into_owned(),
            label: Some("官网工作区".into()),
            canonical_fingerprint: None,
            mode: Mode::ConfirmChanges,
            status: WorkspaceStatus::Ok,
            remote_access: WorkspaceRemoteAccess {
                enabled: true,
                read_files: true,
                edit_files: true,
                run_commands: false,
                delegate_only: false,
                summary_only: false,
            },
            checked_at: Some("2026-12-18T00:00:00Z".into()),
            created_at: "2026-12-18T00:00:00Z".into(),
            updated_at: "2026-12-18T00:00:00Z".into(),
        };
        let prj = Project {
            id: "prj_site".into(),
            name: "CloudLink 官网".into(),
            summary: "官网项目".into(),
            revision: 1,
            workspaces: vec![ws],
            links: vec![],
            remote_access: ProjectRemoteAccess {
                enabled: true,
                allow_metadata: true,
                allow_ws_read: true,
                allow_ws_edit: true,
                allow_ws_exec: false,
                allow_delegate: false,
                delegate_only: false,
                summary_only: false,
            },
            execution_pref: Default::default(),
            created_at: "2026-12-18T00:00:00Z".into(),
            updated_at: "2026-12-18T00:00:00Z".into(),
        };
        db.upsert_project(&prj).unwrap();
        db.upsert_memory_entry_synced(&MemoryEntry {
            id: "mem_1".into(),
            scope: MemoryScope::Asset,
            topic: "deploy".into(),
            file_path: "assets/hk-edge.md".into(),
            asset_id: Some("ast_hk".into()),
            asset_ids: vec!["ast_hk".into()],
            project_id: None,
            title: "Nginx reload note".into(),
            content: "Always run nginx -t before reload".into(),
            kind: MemoryKind::VerifiedFact,
            status: MemoryStatus::Active,
            stale_reason: None,
            conflict_ids: vec![],
            source: MemorySource::User,
            caller: None,
            task_id: None,
            operation_id: None,
            verification_evidence: Some("Verified on hk-edge".into()),
            verified_at: Some("2026-12-18T00:00:00Z".into()),
            written_date: "2026-12-18".into(),
            revision: 1,
            legacy_source_key: None,
            created_at: "2026-12-18T00:00:00Z".into(),
            updated_at: "2026-12-18T00:00:00Z".into(),
        })
        .unwrap();

        let (mut client, tok, _) = oauth::create_remote_client(
            &db,
            "Phone Claude",
            RemoteClientPreset::Claude,
            RemoteAuthMethod::Bearer,
            1_766_000_000,
        )
        .unwrap();
        client.asset_grants = vec![
            RemoteAssetGrant {
                asset_id: "ast_hk".into(),
                allow_read: true,
                allow_query: true,
                allow_change: false,
                allow_dangerous: false,
                include_future_scope: false,
                return_scope: RemoteReturnScope::Full,
            },
            RemoteAssetGrant {
                asset_id: "ast_sg".into(),
                allow_read: true,
                allow_query: true,
                allow_change: false,
                allow_dangerous: false,
                include_future_scope: false,
                return_scope: RemoteReturnScope::Full,
            },
        ];
        client.project_grants = vec![RemoteProjectGrant {
            project_id: "prj_site".into(),
            allow_metadata: true,
            allow_memory: true,
            allow_handoff: true,
            allow_ws_read: true,
            allow_ws_edit: true,
            allow_ws_exec: false,
            allow_delegate: false,
            delegate_only: false,
            return_scope: RemoteReturnScope::Full,
        }];
        client.revision = 2;
        db.upsert_remote_client(&client).unwrap();
        tok.unwrap()
    };

    // P15f: exercise multiple acknowledged pages on the actual desktop WebSocket client.
    let observed = cloudlink_core::time::now_secs() * 1000;
    let window = MonitorHistoryQuery {
        asset_id: "ast_hk".into(), from_ms: observed - 60_000, to_ms: observed,
        include_containers: false, include_services: false, include_events: true,
    };
    {
        let db = desk_db.lock().unwrap();
        let mut monitor = ServerMonitorStatus::disabled("ast_hk", cloudlink_core::time::now_rfc3339());
        monitor.hub_sync_enabled = true;
        db.set_monitor_sharing(&monitor).unwrap();
        let gaps: Vec<_> = (0..1001).map(|seq| CollectionGap {
            gap_id: format!("gap_{seq}"), seq, start_ms: observed - 30_000, end_ms: observed,
            duration_secs: 30, reason: "probe-restarted".into(), source: "probe".into(),
        }).collect();
        db.upsert_hub_monitor_asset_sync("ast_hk", &monitor, &[], &[], &[], &gaps, &monitor.updated_at).unwrap();
    }

    // 4. 启动桌面端反向挂载 WebSocket 连接到 Hub
    let desk_ctx = Arc::new(McpToolContext {
        paths: desk_paths,
        db: Arc::clone(&desk_db),
        infra_executor: Arc::new(FakeDesktopInfra),
        consent_verifier: Arc::new(AllowOnceConsent),
        delegation: Arc::new(DelegationManager::new(Arc::new(FakeDelegationDriver::default()))),
        overview_cache: OverviewCache::default(),
        desktop_bridge: None,
    });
    let mut link = spawn_desktop_hub_link(
        DesktopHubConnectionConfig {
            hub_url: hub_url.clone(),
            hub_id: paired.hub_id.clone(),
            pairing_secret: secret.into(),
            device_id: "dev_desk".into(),
            device_label: "主力电脑".into(),
            desktop_version: "0.9.0".into(),
        },
        Arc::clone(&desk_db),
        desk_ctx,
        Arc::new(|| {}),
    );

    // 等待 WS 握手 + 首次同步完成
    for _ in 0..160 {
        if hub.bridge.online_device_id().as_deref() == Some("dev_desk")
            && link.snapshot().sync_state == HubSyncState::Synced
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(hub.bridge.online_device_id().as_deref(), Some("dev_desk"));
    assert_eq!(link.snapshot().connection_state, HubConnectionState::Connected);
    assert_eq!(hub.db.lock().unwrap().query_monitor_history(&window).unwrap().gaps.len(), 1001);
    assert!(desk_db.lock().unwrap().export_monitor_asset_for_hub("ast_hk", 1).unwrap().3.is_empty());
    let first_seq = desk_db.lock().unwrap().get_hub_config().unwrap().last_sync_seq;
    for _ in 0..12 {
        link.trigger_sync();
    }
    for _ in 0..60 {
        if desk_db.lock().unwrap().get_hub_config().unwrap().last_sync_seq > first_seq {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(desk_db.lock().unwrap().get_hub_config().unwrap().last_sync_seq > first_seq);

    // 5. 电脑在线时：通过 Hub `/mcp` 透传读取桌面工作区 `ws_list_files` 成功！
    let (st, ws_online) = mcp_call(
        &http,
        &hub_url,
        &bearer_token,
        "ws_list_files",
        json!({ "projectId": "prj_site", "workspaceId": "ws_site" }),
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(ws_online["result"]["isError"], json!(false));
    assert!(ws_online.to_string().contains("README.md"));

    let (_, online) = mcp_call(
        &http, &hub_url, &bearer_token, "infra_query",
        json!({ "assetId": "ast_sg", "envId": "windows", "args": ["uptime"] }),
    ).await;
    assert!(online.to_string().contains("desktop-exec: ast_sg uptime"), "{online}");

    let bridge = Arc::clone(&hub.bridge);
    let client_id = desk_db.lock().unwrap().list_remote_clients().unwrap()[0].id.clone();
    let edited = tokio::task::spawn_blocking(move || {
        let args = json!({ "projectId":"prj_site", "workspaceId":"ws_site", "path":"README.md",
            "expectedSha256": cloudlink_core::workspace::sha256_hex(b"# CloudLink Website\n"),
            "newContent":"Confirmed edit" });
        let paused = bridge.forward_tool_call(&client_id, false, "ws_edit_file", &args).unwrap();
        assert_eq!(paused["isError"], true);
        bridge.forward_tool_call(&client_id, true, "ws_edit_file", &args).unwrap()
    }).await.unwrap();
    assert_eq!(edited["isError"], false, "{edited}");
    assert_eq!(fs::read_to_string(ws_dir.path().join("README.md")).unwrap(), "Confirmed edit");

    // 6. 校验离机预览：ast_hk=available-offline, ast_sg=requires-desktop, ws_site=requires-desktop
    let previews = {
        let db = desk_db.lock().unwrap();
        let cfg = db.get_hub_config().unwrap();
        let status = HubRuntimeStatus::disconnected("2026-12-18T00:00:00Z".into(), cfg.last_synced_at.clone());
        compute_offline_previews(&db, &cfg, &status).unwrap()
    };
    let hk_prev = previews.iter().find(|p| p.id == "ast_hk").unwrap();
    let sg_prev = previews.iter().find(|p| p.id == "ast_sg").unwrap();
    let ws_prev = previews.iter().find(|p| p.id == "ws_site").unwrap();
    assert_eq!(hk_prev.status, OfflineCapabilityStatus::AvailableOffline);
    assert_eq!(sg_prev.status, OfflineCapabilityStatus::RequiresDesktop);
    assert_eq!(ws_prev.status, OfflineCapabilityStatus::RequiresDesktop);
    assert!(
        !previews.iter().any(|p| p.kind == OfflineResourceKind::Executor),
        "P14a must not advertise executors in Hub offline preview"
    );

    // P14a: Hub 在线时调用旧委派工具也直接返回 delegation_paused
    let (_, del_online) = mcp_call(
        &http,
        &hub_url,
        &bearer_token,
        "task_delegate",
        json!({ "title": "Blocked online", "executorId": "ex_1" }),
    )
    .await;
    assert_eq!(del_online["result"]["isError"], json!(true));
    assert_eq!(
        del_online["result"]["structuredContent"]["error"],
        json!("delegation_paused")
    );

    // 7. 模拟电脑关机（停止桌面 WS 反向挂载连接）
    link.stop();
    for _ in 0..30 {
        if hub.bridge.online_device_id().is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    assert!(hub.bridge.online_device_id().is_none());

    // 8. 关机实测与离机预览严格一致：
    //    (a) 已同步记忆与概览可读且标明 desktopOnline=false
    let (_, ov_offline) = mcp_call(&http, &hub_url, &bearer_token, "infra_overview", json!({})).await;
    assert_eq!(ov_offline["result"]["structuredContent"]["desktopOnline"], json!(false));
    let (_, mem_offline) = mcp_call(&http, &hub_url, &bearer_token, "memory_read", json!({})).await;
    assert!(mem_offline.to_string().contains("Nginx reload note"));

    //    (b) 工作区诚实返回 desktop_offline
    let (_, ws_offline) = mcp_call(
        &http,
        &hub_url,
        &bearer_token,
        "ws_list_files",
        json!({ "projectId": "prj_site", "workspaceId": "ws_site" }),
    )
    .await;
    assert_eq!(ws_offline["result"]["isError"], json!(true));
    assert_eq!(ws_offline["result"]["structuredContent"]["error"], json!("desktop_offline"));

    // P14a: Hub 关机后调用旧委派与改派工具同样明确返回 delegation_paused，而非 desktop_offline
    for paused_tool in ["task_delegate", "task_switch", "execution_options"] {
        let (_, resp) = mcp_call(&http, &hub_url, &bearer_token, paused_tool, json!({})).await;
        assert_eq!(resp["result"]["isError"], json!(true));
        assert_eq!(
            resp["result"]["structuredContent"]["error"],
            json!("delegation_paused"),
            "{paused_tool}: {resp}"
        );
    }

    //    (c) 开启离机 SSH 的 ast_hk 直接通过 Hub 专属公钥执行成功！
    let (_, hk_offline) = mcp_call(
        &http,
        &hub_url,
        &bearer_token,
        "infra_query",
        json!({ "assetId": "ast_hk", "envId": "windows", "args": ["uptime"] }),
    )
    .await;
    assert_eq!(hk_offline["result"]["isError"], json!(false));
    assert!(hk_offline.to_string().contains("hub-offline-ssh[ast_hk]: uptime"));

    //    (d) 未开启离机 SSH 的 ast_sg 诚实报告需要电脑在线
    let (_, sg_offline) = mcp_call(
        &http,
        &hub_url,
        &bearer_token,
        "infra_query",
        json!({ "assetId": "ast_sg", "envId": "windows", "args": ["uptime"] }),
    )
    .await;
    assert_eq!(sg_offline["result"]["isError"], json!(true));
    assert!(sg_offline.to_string().contains("desktop-offline"));

    // 9. 并发编辑冲突保留双方版本 + 投递幂等 + 旧快照不恢复已撤销客户端
    {
        // Hub 端离线修改 mem_1（revision=2）
        let hdb = hub.db.lock().unwrap();
        let mut h_mem = hdb.get_memory_entry("mem_1").unwrap().unwrap();
        h_mem.content = "Hub offline update: check systemd too".into();
        h_mem.revision = 2;
        h_mem.updated_at = "2026-12-18T00:10:00Z".into();
        hdb.upsert_memory_entry_synced(&h_mem).unwrap();
    }
    let (bundle, stale_bundle) = {
        let ddb = desk_db.lock().unwrap();
        // 桌面端也离线修改 mem_1（同 revision=2，内容不同 → 必触发并发冲突）
        let mut d_mem = ddb.get_memory_entry("mem_1").unwrap().unwrap();
        d_mem.content = "Desktop local update: check openresty logs".into();
        d_mem.revision = 2;
        d_mem.updated_at = "2026-12-18T00:12:00Z".into();
        ddb.upsert_memory_entry_synced(&d_mem).unwrap();
        let stale = build_desktop_sync_bundle(&ddb, "2026-12-18T00:12:00Z").unwrap();

        // 撤销客户端并递增权威 auth_revision
        let next_rev = ddb.bump_hub_auth_revision().unwrap();
        let mut clients = ddb.list_remote_clients().unwrap();
        clients[0].revoked = true;
        clients[0].revision += 1;
        ddb.upsert_remote_client(&clients[0]).unwrap();
        ddb.insert_pending_revocation(&HubPendingRevocation {
            id: "rev_1".into(),
            target_kind: "client".into(),
            target_id: clients[0].id.clone(),
            auth_revision: next_rev,
            revoked_client_ids: vec![clients[0].id.clone()],
            revoked_token_hashes: vec![],
            acked: false,
            created_at: "2026-12-18T00:13:00Z".into(),
            acked_at: None,
        })
        .unwrap();
        let latest = build_desktop_sync_bundle(&ddb, "2026-12-18T00:13:00Z").unwrap();
        (latest, stale)
    };

    // 推送同步（同一 delivery_id 重复投递一次，验证幂等去重）
    let out1 = sync_with_hub_http(&hub_url, &paired.hub_id, secret, "dev_desk", "deliv_1", &bundle)
        .await
        .unwrap();
    assert!(!out1.duplicate);
    assert_eq!(out1.delta.monitor_page_id.as_deref(), bundle.monitor.as_ref().map(|page| page.page_id.as_str()));
    assert!(!out1.conflicts.is_empty(), "concurrent edit must preserve both versions as conflict");
    assert!(out1.acked_revocation_ids.contains(&"rev_1".to_string()));
    let out2 = sync_with_hub_http(&hub_url, &paired.hub_id, secret, "dev_desk", "deliv_1", &bundle)
        .await
        .unwrap();
    assert!(out2.duplicate);

    // 尝试用旧 auth_revision 的快照回流：Hub 绝不能恢复已撤销客户端！
    let rejected = sync_with_hub_http(&hub_url, &paired.hub_id, secret, "dev_desk", "deliv_stale", &stale_bundle)
        .await
        .unwrap();
    assert!(rejected.delta.monitor_page_id.is_none());
    let (st_revoked, _) = mcp_call(&http, &hub_url, &bearer_token, "infra_overview", json!({})).await;
    assert_eq!(st_revoked, 401, "revoked client must stay revoked even after stale snapshot arrives");

    // 桌面端合并冲突并解决（KeepBoth 保留两个版本）
    {
        let ddb = desk_db.lock().unwrap();
        let desktop_conflicts = apply_hub_delta_on_desktop(&ddb, &out1.delta, "delta_1", "2026-12-18T00:14:00Z").unwrap();
        assert!(!desktop_conflicts.is_empty());
        let resolved = resolve_hub_conflict(
            &ddb,
            &desktop_conflicts[0].id,
            HubConflictResolution::KeepBoth,
            "2026-12-18T00:15:00Z",
        )
        .unwrap();
        assert!(resolved.resolved);
        let all_mem = ddb.list_memory_entries().unwrap();
        assert!(all_mem.len() >= 2, "KeepBoth must retain both concurrent memory versions");
        assert_eq!(all_mem.iter().filter(|m| m.id.starts_with("mem_1_remote_r")).count(), 1);
        assert!(ddb.delete_memory_entry("mem_1").unwrap());
        apply_hub_delta_on_desktop(&ddb, &out1.delta, "late_memory", "2026-12-18T00:16:00Z").unwrap();
        assert!(ddb.get_memory_entry("mem_1").unwrap().is_none());
    }
    let deleted = build_desktop_sync_bundle(&desk_db.lock().unwrap(), "2026-12-18T00:17:00Z").unwrap();
    for (delivery, snapshot) in [("del_mem", &deleted), ("del_mem_retry", &deleted), ("old_mem", &bundle)] {
        let ack = sync_with_hub_http(&hub_url, &paired.hub_id, secret, "dev_desk", delivery, snapshot).await.unwrap();
        assert!(!ack.delta.memory_entries.iter().any(|m| m.id == "mem_1"));
    }

    // 额外验证独立推送撤销接口 + 受保护凭据推送不入 SQLite
    let _ = push_revocation_http(
        &hub_url,
        &paired.hub_id,
        secret,
        "dev_desk",
        "deliv_rev_2",
        &HubRevocationPayload {
            revocation_id: "rev_2".into(),
            auth_revision: bundle.auth_revision + 1,
            revoked_client_ids: vec![],
            revoked_token_hashes: vec![],
            narrowed_clients: vec![],
        },
    )
    .await
    .unwrap();

    let cf_secret = "cf_token_ultra_secret_never_in_sqlite";
    push_cloud_credential_http(
        &hub_url,
        &paired.hub_id,
        secret,
        "dev_desk",
        &HubCredentialPushRequest {
            delivery_id: "cred_1".into(),
            asset_id: "ast_cf".into(),
            provider: "cloudflare".into(),
            action: "upsert".into(),
            api_token: Some(cf_secret.into()),
            oci_tenancy_ocid: None,
            oci_user_ocid: None,
            oci_fingerprint: None,
            oci_region: None,
            oci_private_key_pem: None,
            api_base_url: None,
        },
    )
    .await
    .unwrap();
    let hub_db_bytes = fs::read(hub_dir.path().join("data").join("data.db")).unwrap();
    assert!(
        !hub_db_bytes
            .windows(cf_secret.len())
            .any(|w| w == cf_secret.as_bytes()),
        "cloud API token must never appear in Hub SQLite"
    );

    hub.stop();
}

/// 启动本地模拟云平台官方 HTTP API 服务器，覆盖 Cloudflare / Vercel / GitHub / OCI 四家适配器
async fn start_mock_cloud_api(
    state: Arc<Mutex<HashMap<String, String>>>,
) -> (SocketAddr, oneshot::Sender<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, mut rx) = oneshot::channel::<()>();

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut rx => break,
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else { continue };
                    let st = Arc::clone(&state);
                    tokio::spawn(async move {
                        let io = TokioIo::new(stream);
                        let svc = service_fn(move |req: Request<Incoming>| {
                            let st_c = Arc::clone(&st);
                            async move {
                                let path = req.uri().path().to_string();
                                let auth = req
                                    .headers()
                                    .get("authorization")
                                    .and_then(|v| v.to_str().ok())
                                    .unwrap_or("")
                                    .to_string();
                                let mode = st_c
                                    .lock()
                                    .unwrap()
                                    .get("mode")
                                    .cloned()
                                    .unwrap_or_else(|| "ok".into());
                                let (code, body) = match (mode.as_str(), path.as_str()) {
                                    ("invalid", _) => (StatusCode::UNAUTHORIZED, json!({"success": false, "error": "unauthorized"})),
                                    // Cloudflare
                                    (_, "/user/tokens/verify") => {
                                        if auth == "Bearer cf_good_token" {
                                            (StatusCode::OK, json!({"success": true, "result": {"id": "tok_cf_1", "status": "active"}}))
                                        } else {
                                            (StatusCode::UNAUTHORIZED, json!({"success": false, "result": {"status": "expired"}}))
                                        }
                                    }
                                    ("mismatch", "/accounts") => (StatusCode::OK, json!({"success": true, "result": [{"id": "acc_other", "name": "other-acct"}]})),
                                    (_, "/accounts") => (StatusCode::OK, json!({"success": true, "result": [{"id": "acc_cf_1", "name": "cf-main"}]})),
                                    (_, "/zones") => (StatusCode::OK, json!({"success": true, "result": [{"id": "zone_allow", "name": "cloudlink.blessc.com"}, {"id": "zone_excluded", "name": "private-excluded.example"}]})),
                                    // Vercel
                                    ("mismatch", "/v2/user") => (StatusCode::OK, json!({"user": {"id": "usr_other", "username": "stranger"}})),
                                    (_, "/v2/user") => (StatusCode::OK, json!({"user": {"id": "usr_v1", "username": "my-team"}})),
                                    (_, "/v2/teams") => (StatusCode::OK, json!({"teams": []})),
                                    (_, "/v9/projects") => (StatusCode::OK, json!({"projects": [{"id": "zone_allow", "name": "cloudlink-web"}, {"id": "zone_excluded", "name": "excluded-proj"}]})),
                                    // GitHub
                                    ("mismatch", "/user") => (StatusCode::OK, json!({"login": "someone-else"})),
                                    (_, "/user") => (StatusCode::OK, json!({"login": "Furina-he"})),
                                    (_, "/users/Furina-he/repos") => (StatusCode::OK, json!([{"id": 1, "name": "cloudlink", "full_name": "Furina-he/cloudlink"}, {"id": 2, "name": "private-vault", "full_name": "Furina-he/private-vault"}])),
                                    // OCI (verifies real RSA-SHA256 Signature header format!)
                                    (_, p) if p.starts_with("/20160918/tenancies/") => {
                                        if !auth.starts_with("Signature version=\"1\"") || !auth.contains("algorithm=\"rsa-sha256\"") {
                                            (StatusCode::UNAUTHORIZED, json!({"code": "NotAuthenticated"}))
                                        } else if mode == "mismatch" {
                                            (StatusCode::OK, json!({"id": "ocid1.tenancy.oc1..other", "name": "wrong-tenancy"}))
                                        } else {
                                            (StatusCode::OK, json!({"id": "ocid1.tenancy.oc1..main", "name": "oci-main"}))
                                        }
                                    }
                                    (_, p) if p.starts_with("/20160918/instances") => {
                                        if !auth.starts_with("Signature version=\"1\"") {
                                            (StatusCode::UNAUTHORIZED, json!({"code": "NotAuthenticated"}))
                                        } else {
                                            (StatusCode::OK, json!([{"id": "zone_allow", "displayName": "arm-box"}, {"id": "zone_excluded", "displayName": "excluded-vm"}]))
                                        }
                                    }
                                    _ => (StatusCode::NOT_FOUND, json!({"error": "not_found"})),
                                };
                                Ok::<_, std::convert::Infallible>(
                                    Response::builder()
                                        .status(code)
                                        .header("content-type", "application/json")
                                        .body(Full::new(Bytes::from(serde_json::to_vec(&body).unwrap())))
                                        .unwrap(),
                                )
                            }
                        });
                        let _ = hyper::server::conn::http1::Builder::new().serve_connection(io, svc).await;
                    });
                }
            }
        }
    });
    (addr, tx)
}

#[tokio::test]
async fn p13b_cloud_adapters_verify_scope_narrowing_invalid_credentials_identity_mismatch_and_oci_signing() {
    let mock_state = Arc::new(Mutex::new(HashMap::new()));
    let (addr, shutdown) = start_mock_cloud_api(Arc::clone(&mock_state)).await;
    let base = format!("http://127.0.0.1:{}", addr.port());

    // 1. Cloudflare：单行 Token 核验、排除项收窄与凭据失效/身份不匹配
    let cf_asset = sample_cloud("ast_cf", CliProvider::Cloudflare, "acc_cf_1");
    let cf_cfg = OfflineCloudAdapterConfig {
        asset_id: cf_asset.id.clone(),
        provider: CliProvider::Cloudflare,
        enabled: true,
        auth_kind: CloudOfflineAuthKind::BearerToken,
        credential_configured: true,
        verified_identity: None,
        verified_operations: vec![],
        oci_tenancy_ocid: None,
        oci_user_ocid: None,
        oci_fingerprint: None,
        oci_region: None,
        api_base_url: Some(base.clone()),
        status: CloudOfflineCredentialStatus::Verified,
        last_error_id: None,
        verified_at: None,
        sync_state: HubSyncState::Synced,
        revision: 1,
    };
    let cf_secret = CloudOfflineSecretMaterial {
        api_token: Some("cf_good_token".into()),
        oci_private_key_pem: None,
    };
    let v_cf = verify_cloud_adapter(&cf_asset, &cf_cfg, &cf_secret).await;
    assert_eq!(v_cf.status, CloudOfflineCredentialStatus::Verified);
    assert_eq!(v_cf.verified_identity.as_deref(), Some("cf-main"));

    // 列表返回必须过滤被排除的 zone_excluded，且直接请求被排除项必须拒绝
    let zones = execute_cloud_api(&cf_asset, &cf_cfg, &cf_secret, &["zones".into(), "list".into()])
        .await
        .unwrap();
    assert!(zones.stdout.contains("zone_allow"));
    assert!(!zones.stdout.contains("zone_excluded"));
    let denied_zone = execute_cloud_api(
        &cf_asset,
        &cf_cfg,
        &cf_secret,
        &["zones".into(), "get".into(), "--zone".into(), "zone_excluded".into()],
    )
    .await;
    assert_eq!(denied_zone.unwrap_err(), "scope-denied");

    // 身份变更检测
    mock_state.lock().unwrap().insert("mode".into(), "mismatch".into());
    let v_cf_mismatch = verify_cloud_adapter(&cf_asset, &cf_cfg, &cf_secret).await;
    assert_eq!(v_cf_mismatch.status, CloudOfflineCredentialStatus::IdentityMismatch);

    // 凭据失效检测
    mock_state.lock().unwrap().insert("mode".into(), "invalid".into());
    let v_cf_invalid = verify_cloud_adapter(&cf_asset, &cf_cfg, &cf_secret).await;
    assert_eq!(v_cf_invalid.status, CloudOfflineCredentialStatus::Invalid);

    // 恢复正常模式测试 Vercel、GitHub、OCI
    mock_state.lock().unwrap().insert("mode".into(), "ok".into());

    // 2. Vercel：核验、列表收窄过滤、env pull 红线拦截
    let vc_asset = sample_cloud("ast_vc", CliProvider::Vercel, "my-team");
    let vc_cfg = OfflineCloudAdapterConfig {
        asset_id: vc_asset.id.clone(),
        provider: CliProvider::Vercel,
        ..cf_cfg.clone()
    };
    let vc_secret = CloudOfflineSecretMaterial {
        api_token: Some("vc_token".into()),
        oci_private_key_pem: None,
    };
    assert_eq!(
        verify_cloud_adapter(&vc_asset, &vc_cfg, &vc_secret).await.status,
        CloudOfflineCredentialStatus::Verified
    );
    let vc_list = execute_cloud_api(&vc_asset, &vc_cfg, &vc_secret, &["projects".into()])
        .await
        .unwrap();
    assert!(vc_list.stdout.contains("cloudlink-web"));
    assert!(!vc_list.stdout.contains("excluded-proj"));
    assert_eq!(
        execute_cloud_api(&vc_asset, &vc_cfg, &vc_secret, &["env".into(), "pull".into()])
            .await
            .unwrap_err(),
        "redline-credential-denied"
    );

    // 3. GitHub：核验、排除仓库过滤、repo delete 红线拦截
    let gh_asset = sample_cloud("ast_gh", CliProvider::Github, "Furina-he");
    let gh_cfg = OfflineCloudAdapterConfig {
        asset_id: gh_asset.id.clone(),
        provider: CliProvider::Github,
        ..cf_cfg.clone()
    };
    let gh_secret = CloudOfflineSecretMaterial {
        api_token: Some("ghp_test".into()),
        oci_private_key_pem: None,
    };
    assert_eq!(
        verify_cloud_adapter(&gh_asset, &gh_cfg, &gh_secret).await.status,
        CloudOfflineCredentialStatus::Verified
    );
    let gh_list = execute_cloud_api(&gh_asset, &gh_cfg, &gh_secret, &["repo".into(), "list".into()])
        .await
        .unwrap();
    assert!(gh_list.stdout.contains("Furina-he/cloudlink"));
    assert!(!gh_list.stdout.contains("private-vault"));
    assert_eq!(
        execute_cloud_api(
            &gh_asset,
            &gh_cfg,
            &gh_secret,
            &["repo".into(), "delete".into(), "Furina-he/cloudlink".into()]
        )
        .await
        .unwrap_err(),
        "redline-credential-denied"
    );

    // 4. Oracle Cloud (OCI)：动态生成临时 RSA-2048 私钥，验证真实 RSA-SHA256 签名请求、范围收窄与身份不匹配
    let mut rng = rand::thread_rng();
    let rsa_priv = RsaPrivateKey::new(&mut rng, 2048).unwrap();
    let pem = rsa_priv.to_pkcs8_pem(LineEnding::LF).unwrap().to_string();
    let oci_asset = sample_cloud("ast_oci", CliProvider::Oracle, "DEFAULT");
    let oci_cfg = OfflineCloudAdapterConfig {
        asset_id: oci_asset.id.clone(),
        provider: CliProvider::Oracle,
        enabled: true,
        auth_kind: CloudOfflineAuthKind::OciSignedKey,
        credential_configured: true,
        verified_identity: None,
        verified_operations: vec![],
        oci_tenancy_ocid: Some("ocid1.tenancy.oc1..main".into()),
        oci_user_ocid: Some("ocid1.user.oc1..u1".into()),
        oci_fingerprint: Some("aa:bb:cc:dd".into()),
        oci_region: Some("us-ashburn-1".into()),
        api_base_url: Some(base.clone()),
        status: CloudOfflineCredentialStatus::Verified,
        last_error_id: None,
        verified_at: None,
        sync_state: HubSyncState::Synced,
        revision: 1,
    };
    let oci_secret = CloudOfflineSecretMaterial {
        api_token: None,
        oci_private_key_pem: Some(pem),
    };
    let v_oci = verify_cloud_adapter(&oci_asset, &oci_cfg, &oci_secret).await;
    assert_eq!(v_oci.status, CloudOfflineCredentialStatus::Verified);
    assert_eq!(v_oci.verified_identity.as_deref(), Some("oci-main"));

    let oci_list = execute_cloud_api(
        &oci_asset,
        &oci_cfg,
        &oci_secret,
        &["compute".into(), "instance".into(), "list".into()],
    )
    .await
    .unwrap();
    assert!(oci_list.stdout.contains("arm-box"));
    assert!(!oci_list.stdout.contains("excluded-vm"));

    // 停止模拟端点，验证离线不可达降级
    let _ = shutdown.send(());
    tokio::time::sleep(Duration::from_millis(30)).await;
    let unreachable = verify_cloud_adapter(&cf_asset, &cf_cfg, &cf_secret).await;
    assert_eq!(unreachable.status, CloudOfflineCredentialStatus::Unreachable);
}

#[test]
fn p13c_remote_executors_and_orca_experimental_verification_and_goal_separation() {
    // 1. 远程执行端初始必为未验证不可用（Hub 在线 ≠ 执行端可用）
    let reg = build_remote_executor(
        &RegisterRemoteExecutorRequest {
            device_id: "dev_vps_hk".into(),
            device_label: "香港编译机".into(),
            env_id: EnvId::parse("linux").unwrap(),
            agent: AgentBrand::Codex,
            label: "Codex · 香港编译机".into(),
            endpoint_url: None,
            ssh_asset_id: Some("ast_hk".into()),
            binary_path: Some("/usr/local/bin/codex".into()),
            experimental: false,
        },
        "2026-12-18T00:00:00Z",
    );
    assert!(reg.remote);
    assert!(!reg.available);
    assert!(!reg.ready_for_delegation());

    let verified_remote = apply_remote_executor_verification(
        reg,
        true,
        Some("0.160.0".into()),
        "Usage: codex exec --cd <dir> --sandbox read-only resume",
        "2026-12-18T00:01:00Z",
    );
    assert!(verified_remote.online);
    assert!(!verified_remote.available);
    assert!(!verified_remote.ready_for_delegation());
    assert!(!verified_remote.capabilities.can_start);

    let orca_unverified = evaluate_orca_experimental_cli(
        "local",
        "本机",
        EnvId::windows(),
        Some("orca.exe".into()),
        Some("0.4.0-exp".into()),
        "orca mcp-client only",
        "2026-12-18T00:00:00Z",
    );
    assert!(orca_unverified.experimental);
    assert!(!orca_unverified.available);
    assert_eq!(
        orca_unverified.unavailable_reason,
        Some(cloudlink_core::model::delegation::ExecutorUnavailableReason::ExperimentalUnverified)
    );

    // 全部必需能力验证通过后才开放实验性委派
    let orca_verified = evaluate_orca_experimental_cli(
        "local",
        "本机",
        EnvId::windows(),
        Some("orca.exe".into()),
        Some("0.6.0".into()),
        "orca orchestrate run --workspace <dir> --json --summary; commands: status, cancel, resume",
        "2026-12-18T00:01:00Z",
    );
    assert!(orca_verified.available);
    assert!(orca_verified.capabilities.can_start);
    assert!(orca_verified.capabilities.can_query);
    assert!(orca_verified.capabilities.can_cancel);
    assert!(orca_verified.capabilities.can_resume);
    assert!(orca_verified.capabilities.enforces_scope);

    // 3. 验收区分：执行结束（code_change=Passed）、测试失败（test_build=Failed）、用户目标未达成（user_goal=NotStarted/Unknown）
    let checks = TaskDeliveryChecks {
        code_change: TaskDeliveryStep {
            status: DeliveryStepStatus::Passed,
            summary: Some("Patched handler".into()),
            evidence: Some("diff:1".into()),
            verified_at: Some("2026-12-18T00:02:00Z".into()),
        },
        test_build: TaskDeliveryStep {
            status: DeliveryStepStatus::Failed,
            summary: Some("2 tests failed".into()),
            evidence: Some("exit=1".into()),
            verified_at: Some("2026-12-18T00:02:10Z".into()),
        },
        user_goal: TaskDeliveryStep {
            status: DeliveryStepStatus::Unknown,
            summary: Some("Download verification pending after test fix".into()),
            evidence: None,
            verified_at: None,
        },
        ..Default::default()
    };
    assert!(checks.has_unknown());
    assert_eq!(checks.code_change.status, DeliveryStepStatus::Passed);
    assert_eq!(checks.test_build.status, DeliveryStepStatus::Failed);
    assert_eq!(checks.user_goal.status, DeliveryStepStatus::Unknown);
}

#[tokio::test]
async fn p14b_hub_wiki_links_sync_disconnect_reconnect_and_revocation_narrowing() {
    let hub_dir = tempfile::tempdir().unwrap();
    let desk_dir = tempfile::tempdir().unwrap();
    let secret = "p14b-hub-wiki-sync-secret-0123456789";

    let mut hub = start_hub_server(HubServerConfig {
        listen_addr: "127.0.0.1:0".into(),
        data_dir: hub_dir.path().to_path_buf(),
        hub_id: "hub_p14b".into(),
        public_url: None,
        pairing_secret: secret.into(),
        tls_cert_path: None,
        tls_key_path: None,
        acme_webroot: None,
        allow_unauthenticated_initialize: false,
        known_hosts_path: None,
        offline_ssh_runner: Some(Arc::new(FakeHubOfflineSsh)),
        consent_verifier: Some(Arc::new(AllowOnceConsent)),
    })
    .await
    .unwrap();
    let hub_url = format!("http://127.0.0.1:{}", hub.addr.port());
    let http = reqwest::Client::new();
    let paired = pair_with_hub_http(&hub_url, secret, "dev_desk", "主力电脑", "0.9.1")
        .await
        .unwrap();

    let desk_paths = Paths::isolated_in(desk_dir.path());
    fs::create_dir_all(&desk_paths.data_dir).unwrap();
    let desk_db = Arc::new(Mutex::new(Db::open(&desk_paths.db_file()).unwrap()));
    let now_secs = cloudlink_core::time::now_secs() - 60;
    let now_iso = cloudlink_core::time::format_rfc3339(now_secs);

    let (client_full_id, bearer_full, bearer_restricted, entry_id, initial_link_id) = {
        let db = desk_db.lock().unwrap();
        db.put_remote_config(&RemoteConfig {
            enabled: true,
            running_mode: RemoteRunningMode::SelfHostedHub,
            ..Default::default()
        })
        .unwrap();
        db.upsert_asset(&sample_server("ast_hk", "hk-edge", "香港边缘节点"))
            .unwrap();
        db.upsert_asset(&sample_server("ast_sg", "sg-db", "新加坡数据库"))
            .unwrap();

        let prj = Project {
            id: "prj_site".into(),
            name: "CloudLink 官网".into(),
            summary: "官网与下载路由".into(),
            revision: 1,
            workspaces: vec![],
            links: vec![],
            remote_access: ProjectRemoteAccess {
                enabled: true,
                allow_metadata: true,
                allow_ws_read: false,
                allow_ws_edit: false,
                allow_ws_exec: false,
                allow_delegate: false,
                delegate_only: false,
                summary_only: false,
            },
            execution_pref: Default::default(),
            created_at: now_iso.clone(),
            updated_at: now_iso.clone(),
        };
        db.upsert_project(&prj).unwrap();

        let (mut full_client, full_tok, _) = oauth::create_remote_client(
            &db,
            "Full Agent",
            RemoteClientPreset::Claude,
            RemoteAuthMethod::Bearer,
            now_secs,
        )
        .unwrap();
        full_client.asset_grants = vec![RemoteAssetGrant {
            asset_id: "ast_hk".into(),
            allow_read: true,
            allow_query: true,
            allow_change: false,
            allow_dangerous: false,
            include_future_scope: false,
            return_scope: RemoteReturnScope::Full,
        }];
        full_client.project_grants = vec![RemoteProjectGrant {
            project_id: "prj_site".into(),
            allow_metadata: true,
            allow_memory: true,
            allow_handoff: true,
            allow_ws_read: false,
            allow_ws_edit: false,
            allow_ws_exec: false,
            allow_delegate: false,
            delegate_only: false,
            return_scope: RemoteReturnScope::Full,
        }];
        full_client.revision = 2;
        db.upsert_remote_client(&full_client).unwrap();

        // 第三个受限客户端：只授权 ast_sg（未授权 ast_hk 和 prj_site）
        let (mut rest_client, rest_tok, _) = oauth::create_remote_client(
            &db,
            "Restricted SG Agent",
            RemoteClientPreset::Cursor,
            RemoteAuthMethod::Bearer,
            now_secs,
        )
        .unwrap();
        rest_client.asset_grants = vec![RemoteAssetGrant {
            asset_id: "ast_sg".into(),
            allow_read: true,
            allow_query: true,
            allow_change: false,
            allow_dangerous: false,
            include_future_scope: false,
            return_scope: RemoteReturnScope::Full,
        }];
        rest_client.revision = 2;
        db.upsert_remote_client(&rest_client).unwrap();

        let entry = cloudlink_core::memory::save_entry(
            &desk_paths,
            &db,
            MemoryEntryInput {
                idempotency_key: Some("hub-wiki-1".into()),
                id: None,
                expected_revision: None,
                scope: MemoryScope::Project,
                topic: Some("download".into()),
                asset_id: None,
                asset_ids: vec!["ast_hk".into()],
                project_id: Some("prj_site".into()),
                title: "官网下载直链说明".into(),
                content: "下载请求经香港节点转发至最新版本包。".into(),
                kind: MemoryKind::VerifiedFact,
                verification_evidence: Some("curl check".into()),
                verified: Some(true),
                task_id: None,
                operation_id: None,
                conflicts_with: None,
                resolve_conflicts: None,
                links: Some(vec![MemoryLinkInput {
                    expected_revision: None,
                    id: None,
                    from_kind: None,
                    from_id: None,
                    to_kind: MemoryNodeKind::Asset,
                    to_id: "ast_hk".into(),
                    relation: MemoryLinkRelation::Troubleshooting,
                    meaning: Some("香港下载反代".into()),
                    verification: Some(MemoryLinkVerification::Verified),
                    evidence: None,
                }]),
                remove_link_ids: None,
            },
            MemorySource::Agent,
            None,
            &cloudlink_core::memory::VisibilityScope::desktop(),
            now_secs,
        )
        .unwrap();
        let link_id = db
            .list_memory_links_for_node(MemoryNodeKind::Memory, &entry.id)
            .unwrap()[0]
            .id
            .clone();
        (full_client.id, full_tok.unwrap(), rest_tok.unwrap(), entry.id, link_id)
    };

    // 1. 首次同步到 Hub：验证知识页与显式 memory_links 均已同步
    let bundle_1 = build_desktop_sync_bundle(&desk_db.lock().unwrap(), "2026-12-18T10:00:00Z").unwrap();
    assert_eq!(bundle_1.memory_links.len(), 1);
    sync_with_hub_http(&hub_url, &paired.hub_id, secret, "dev_desk", "p14b_sync_1", &bundle_1)
        .await
        .unwrap();

    // 2. 桌面未挂载（离机状态）：获授权客户端在 Hub 上检索并按 ID + expectedRevision 修订原页并追加关联
    let (_, search_ok) = mcp_call(
        &http,
        &hub_url,
        &bearer_full,
        "memory_search",
        json!({ "query": "香港节点" }),
    )
    .await;
    assert_eq!(search_ok["result"]["structuredContent"]["totalVisible"], json!(1));
    assert_eq!(
        search_ok["result"]["structuredContent"]["hits"][0]["links"]
            .as_array()
            .unwrap()
            .len(),
        2, // explicit hk link + scope project link
        "{search_ok}"
    );

    // 受限客户端只见自己授权子图，搜不到官网下载知识页与任何链接
    let (_, search_restricted) = mcp_call(
        &http,
        &hub_url,
        &bearer_restricted,
        "memory_search",
        json!({ "query": "香港节点" }),
    )
    .await;
    assert_eq!(search_restricted["result"]["structuredContent"]["totalVisible"], json!(0));

    // 获授权客户端在 Hub 离线期间修订知识页为 v2 并新增显式项目关联
    let (_, hub_upd) = mcp_call(
        &http,
        &hub_url,
        &bearer_full,
        "memory_write",
        json!({
            "id": entry_id,
            "expectedRevision": 1,
            "scope": "project",
            "projectId": "prj_site",
            "assetIds": ["ast_hk"],
            "topic": "download",
            "title": "官网下载直链说明",
            "content": "离机排查确认：已恢复 302 跳转并验证校验和。",
            "kind": "verified-fact",
            "evidence": "hub curl 302",
            "links": [
                {
                    "toKind": "project",
                    "toId": "prj_site",
                    "relation": "documents",
                    "meaning": "官网下载架构文档",
                    "verification": "verified"
                }
            ]
        }),
    )
    .await;
    assert_eq!(hub_upd["result"]["isError"], json!(false), "{hub_upd}");
    assert_eq!(hub_upd["result"]["structuredContent"]["revision"], json!(2));

    // 3. 桌面重连并同步：拉回 Hub 离线期间更新的知识页 v2 与新增显式 memory_link
    let bundle_2 = build_desktop_sync_bundle(&desk_db.lock().unwrap(), "2026-12-18T10:05:00Z").unwrap();
    let ack2 = sync_with_hub_http(&hub_url, &paired.hub_id, secret, "dev_desk", "p14b_sync_2", &bundle_2)
        .await
        .unwrap();
    assert!(ack2.delta.memory_entries.iter().any(|e| e.id == entry_id && e.revision == 2));
    assert!(ack2.delta.memory_links.len() >= 2);
    {
        let ddb = desk_db.lock().unwrap();
        let conflicts = apply_hub_delta_on_desktop(&ddb, &ack2.delta, "p14b_delta_2", "2026-12-18T10:06:00Z").unwrap();
        assert!(conflicts.is_empty());
        let merged = ddb.require_memory_entry(&entry_id).unwrap();
        assert_eq!(merged.revision, 2);
        assert!(merged.content.contains("已恢复 302"));
        assert_eq!(ddb.list_memory_links().unwrap().len(), 2);

        // 桌面删除一条显式链接并收窄客户端项目权限
        ddb.delete_memory_link(&initial_link_id).unwrap();
        let mut narrowed = ddb.require_remote_client(&client_full_id).unwrap();
        narrowed.project_grants.clear();
        narrowed.revision += 1;
        ddb.upsert_remote_client(&narrowed).unwrap();
        ddb.bump_hub_auth_revision().unwrap();
    }

    // 4. 推送收窄与链接墓碑：Hub 立即删除旧链接、清缓存并收窄检索/索引结果
    let bundle_3 = build_desktop_sync_bundle(&desk_db.lock().unwrap(), "2026-12-18T10:08:00Z").unwrap();
    let ack3 = sync_with_hub_http(&hub_url, &paired.hub_id, secret, "dev_desk", "p14b_sync_3", &bundle_3)
        .await
        .unwrap();
    assert!(!ack3.delta.memory_links.iter().any(|l| l.id == initial_link_id));
    assert!(hub.db.lock().unwrap().get_memory_link(&initial_link_id).unwrap().is_none());

    let (_, search_after_revoke) = mcp_call(
        &http,
        &hub_url,
        &bearer_full,
        "memory_search",
        json!({ "query": "302" }),
    )
    .await;
    assert_eq!(search_after_revoke["result"]["structuredContent"]["totalVisible"], json!(0));
    let (_, ov_after_revoke) = mcp_call(&http, &hub_url, &bearer_full, "infra_overview", json!({})).await;
    assert!(
        ov_after_revoke["result"]["structuredContent"]["projects"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    hub.stop();
}


// Run only on disposable Linux runners. Exercise the release binary via the generated
// systemd script. The release directory and ACME issuer are local test fixtures.
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires an isolated systemd runner"]
async fn install_restart_and_upgrade_hub() {
    use cloudlink_core::hub::deploy::build_deploy_plan;
    use std::process::Command;
    let dist = std::env::var("CLOUDLINK_TEST_HUB_DIST").unwrap();
    let secret = "isolated-runner-pairing-secret";
    let req = DeployHubRequest {
        asset_id: "test".into(), domain: Some("localhost".into()),
        tls_mode: HubTlsMode::Acme, deploy_mode: HubDeployMode::SystemdBinary,
        listen_port: None, tunnel_token: None, expected_revision: None,
    };
    let plan = build_deploy_plan(&req, "hub_ci", secret, "localhost").unwrap();
    let script = plan.script.replace("https://github.com/Furina-he/cloudlink/releases/latest/download", &format!("file://{dist}"));
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("deploy.sh");
    let script = script.lines().filter(|line| !line.starts_with("certbot certonly ")).collect::<Vec<_>>().join("\n");
    fs::write(&file, script).unwrap();
    let mut previous_key = None;
    for _ in 0..2 {
        assert!(Command::new("sudo").arg("sh").arg(&file).status().unwrap().success());
        assert!(Command::new("sudo").args(["systemctl", "restart", "cloudlink-hub"]).status().unwrap().success());
        assert!(Command::new("curl").args(["--retry", "5", "--retry-connrefused", "-fsS", "https://localhost/health"]).status().unwrap().success());
        let paired = pair_with_hub_http("https://localhost", secret, "dev_ci", "CI", "test").await.unwrap();
        assert_eq!(paired.hub_id, "hub_ci");
        if let Some(previous) = previous_key { assert_eq!(paired.hub_ssh_public_key, previous); }
        previous_key = Some(paired.hub_ssh_public_key);
    }
}
