//! P15f 跨模块回归与验收测试（Hub 增量同步、离线补传与去重、授权收窄立即裁剪、电脑关机离机可见范围、
//! 以及本机 Skill CLI 与远程 MCP 在同一时间窗口返回一致证据、来源、覆盖率与采集缺口）。

use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use cloudlink_core::db::Db;
use cloudlink_core::delegation::{DelegationManager, FakeDelegationDriver};
use cloudlink_core::hub::protocol::HubRevocationPayload;
use cloudlink_core::hub::sync::{
    apply_hub_delta_on_desktop, apply_revocation_on_hub, apply_sync_bundle_on_hub, build_desktop_sync_bundle,
};
use cloudlink_core::memory::resolve_cli_scope;
use cloudlink_core::model::asset::*;
use cloudlink_core::model::delivery::{AgentId, Inclusion, Target};
use cloudlink_core::model::env::EnvId;
use cloudlink_core::model::monitor::*;
use cloudlink_core::model::remote::*;
use cloudlink_core::monitor::query::{
    query_authorized_monitor_events, query_authorized_monitor_history, query_authorized_monitor_overview_at,
};
use cloudlink_core::paths::Paths;
use cloudlink_core::remote::consent::FailClosedConsentVerifier;
use cloudlink_core::remote::tools::{DesktopPassthrough, McpToolContext, OverviewCache, dispatch_tool_call, list_tools_for_client};
use cloudlink_core::remote::{InfraCommandExecutor, InfraExecOutput, InfraExecRequest};
use serde_json::{Value, json};

const NOW_ISO: &str = "2026-12-19T08:00:00Z";

struct NoopInfra;
impl InfraCommandExecutor for NoopInfra {
    fn execute(&self, _: &InfraExecRequest) -> std::result::Result<InfraExecOutput, String> {
        Err("noop".into())
    }
}

struct ToggleBridge {
    online: AtomicBool,
}
impl DesktopPassthrough for ToggleBridge {
    fn is_desktop_online(&self) -> bool {
        self.online.load(Ordering::SeqCst)
    }
    fn forward_tool_call(&self, _: &str, _: bool, _: &str, _: &Value) -> std::result::Result<Value, String> {
        Err("passthrough-not-used-for-readonly-monitor".into())
    }
}

fn make_server(id: &str, name: &str, alias: &str) -> Asset {
    Asset::Vps(ServerAsset {
        tag: VpsTag::Tag,
        id: id.into(),
        name: name.into(),
        summary: format!("Summary for {name}"),
        agent: AssetAgent {
            agents: vec!["claude-code".into()],
            mode: Mode::ConfirmChanges,
        },
        guardrails: Guardrails::default(),
        notes: String::new(),
        created_at: NOW_ISO.into(),
        updated_at: NOW_ISO.into(),
        provider: Some("Oracle Cloud".into()),
        region: Some("ap-singapore-1".into()),
        tags: vec![],
        connection: AssetConnection {
            source: ConnectionSource::Managed,
            ssh_alias: alias.into(),
            host: Some("203.0.113.21".into()),
            port: Some(22),
            user: Some("ubuntu".into()),
            auth: None,
            proxy_jump: None,
            defined_in: vec![EnvId::windows()],
            resolved: None,
            verified: Some(ConnectionVerified {
                ok: true,
                at: NOW_ISO.into(),
                env_ids: vec![EnvId::windows()],
            }),
        },
        facts: AssetFacts::default(),
        paths: vec![],
        services: vec![],
        served_hostnames: vec![],
        listening_ports: vec![],
        export: ExportFlags::default(),
        probe: AssetProbeInfo::default(),
    })
}

fn make_oci_cli(id: &str, account: &str) -> Asset {
    Asset::Cli(CliAsset {
        tag: CliTag::Tag,
        id: id.into(),
        name: "Oracle Cloud".into(),
        summary: "OCI compute".into(),
        agent: AssetAgent {
            agents: vec!["claude-code".into()],
            mode: Mode::ConfirmChanges,
        },
        guardrails: Guardrails::default(),
        notes: String::new(),
        created_at: NOW_ISO.into(),
        updated_at: NOW_ISO.into(),
        cli_provider: CliProvider::Oracle,
        handle: "oci".into(),
        account: Some(account.into()),
        cli: CliInfo {
            binary: CliBinary::Oci,
            env_states: BTreeMap::new(),
            scope: vec![],
        },
        cloud_scope: None,
        github: None,
    })
}

fn make_client(id: &str, allowed_assets: &[&str], rev: u64) -> RemoteClient {
    RemoteClient {
        id: id.into(),
        name: "Remote Agent".into(),
        preset: RemoteClientPreset::Claude,
        auth_method: RemoteAuthMethod::DirectUrl,
        is_default: false,
        token_prefix: Some("clk_test".into()),
        oauth_client_id: None,
        revoked: false,
        revoked_at: None,
        hub_sync_state: None,
        last_used_at: None,
        last_test_ok: Some(true),
        last_test_at: Some(NOW_ISO.into()),
        last_test_error_id: None,
        capabilities: RemoteClientCapabilities::default(),
        asset_grants: allowed_assets
            .iter()
            .map(|aid| RemoteAssetGrant {
                asset_id: (*aid).into(),
                allow_read: true,
                allow_query: true,
                allow_change: false,
                allow_dangerous: false,
                include_future_scope: false,
                return_scope: RemoteReturnScope::Full,
            })
            .collect(),
        project_grants: vec![],
        revision: rev,
        created_at: NOW_ISO.into(),
        updated_at: NOW_ISO.into(),
    }
}

fn sample(id: &str, ts_ms: i64, cpu: f64) -> HostSample {
    HostSample {
        schema_version: 1,
        sample_id: id.into(),
        source: "probe".into(),
        collected_at: cloudlink_core::time::format_rfc3339(ts_ms / 1000),
        collected_at_ms: ts_ms,
        boot_id: "boot-1".into(),
        uptime_secs: 3600,
        cpu_usage_pct: Some(cpu),
        cpu_cores: 2,
        load_1m: 0.4,
        load_5m: 0.3,
        load_15m: 0.2,
        mem_total_bytes: 4_000_000_000,
        mem_used_bytes: 1_500_000_000,
        mem_available_bytes: 2_500_000_000,
        swap_total_bytes: 0,
        swap_used_bytes: 0,
        disk_root_total_bytes: 40_000_000_000,
        disk_root_used_bytes: 12_000_000_000,
        disk_read_bytes_per_sec: Some(1024.0),
        disk_write_bytes_per_sec: Some(2048.0),
        net_rx_bytes_per_sec: Some(4096.0),
        net_tx_bytes_per_sec: Some(1024.0),
        clock_jumped: false,
        counter_reset: false,
        storage_bytes: 512_000,
    }
}

fn event(id: &str, seq: i64, ts_ms: i64, subject: &str, summary: &str) -> MonitorEvent {
    MonitorEvent {
        event_id: id.into(),
        seq,
        kind: MonitorEventKind::ServiceFailed,
        severity: MonitorEventSeverity::Critical,
        subject_type: "systemd".into(),
        subject_id: subject.into(),
        observed_at: cloudlink_core::time::format_rfc3339(ts_ms / 1000),
        observed_at_ms: ts_ms,
        source: "probe".into(),
        summary: summary.into(),
        detail: Some("exit code 137".into()),
        value: None,
        threshold: None,
        resolved_at_ms: None,
    }
}

fn gap(id: &str, seq: i64, start_ms: i64, end_ms: i64) -> CollectionGap {
    CollectionGap {
        gap_id: id.into(),
        seq,
        start_ms,
        end_ms,
        duration_secs: ((end_ms - start_ms) / 1000).max(0) as u64,
        reason: "probe-restarted".into(),
        source: "probe".into(),
    }
}

fn seed_monitor_history(db: &Db, asset_id: &str, hub_sync: bool, base_ms: i64) {
    let s1 = sample(&format!("smp_{asset_id}_1"), base_ms - 120_000, 32.5);
    let s2 = sample(&format!("smp_{asset_id}_2"), base_ms - 60_000, 48.0);
    let ev1 = event(&format!("ev_{asset_id}_1"), 1, base_ms - 90_000, "api.service", "api exited");
    let g1 = gap(&format!("gap_{asset_id}_1"), 1, base_ms - 300_000, base_ms - 240_000);
    let mut status = ServerMonitorStatus::disabled(asset_id, NOW_ISO.into());
    status.enabled = true;
    status.state = ProbeLifecycleState::Running;
    status.hub_sync_enabled = hub_sync;
    status.last_sample_at = Some(s2.collected_at.clone());
    status.last_sample = Some(s2.clone());
    status.coverage = Some(MonitorCoverageInfo {
        source_db_id: format!("db-{asset_id}"),
        host_identity: format!("host-{asset_id}"),
        rollup_revision: 1,
        retention_days: 30,
        budget_bytes: 128 * 1024 * 1024,
        storage_bytes: 512_000,
        earliest_available_ms: Some(base_ms - 300_000),
        latest_available_ms: Some(base_ms - 60_000),
        host_raw_start_ms: Some(base_ms - 120_000),
        host_1m_start_ms: None,
        host_5m_start_ms: None,
        container_start_ms: None,
        events_start_ms: Some(base_ms - 90_000),
        trimmed_by_budget: false,
        trimmed_reason: None,
        last_pruned_at_ms: Some(base_ms - 60_000),
    });
    db.upsert_hub_monitor_asset_sync(asset_id, &status, &[s1, s2], &[], &[ev1], &[g1], NOW_ISO)
        .unwrap();
    db.put_monitor_hub_sync_config(
        &MonitorHubSyncConfig {
            asset_id: asset_id.into(),
            hub_sync_enabled: hub_sync,
            last_pushed_at: None,
            pending_count: if hub_sync { 2 } else { 0 },
            offline_visible: hub_sync,
        },
        0,
        0,
    )
    .unwrap();
}

#[test]
fn p15f_hub_sync_offline_backfill_dedup_and_permission_narrowing() {
    let now_secs = cloudlink_core::time::now_secs();
    let now_ms = now_secs * 1000;

    let desktop_db = Db::open_in_memory().unwrap();
    let hub_db = Db::open_in_memory().unwrap();

    desktop_db.upsert_asset(&make_server("srv_a", "Edge A", "edge-a")).unwrap();
    desktop_db.upsert_asset(&make_server("srv_b", "Private B", "priv-b")).unwrap();
    desktop_db.upsert_asset(&make_oci_cli("cli_oci", "prod-oci")).unwrap();
    desktop_db
        .upsert_remote_client(&make_client("rc_1", &["srv_a", "srv_b", "cli_oci"], 1))
        .unwrap();
    desktop_db.advance_hub_auth_revision(2).unwrap();

    // srv_a enables hub sync; srv_b keeps hub sync OFF
    seed_monitor_history(&desktop_db, "srv_a", true, now_ms);
    seed_monitor_history(&desktop_db, "srv_b", false, now_ms);

    // Add scoped endpoint & cloud link for srv_a
    desktop_db
        .put_monitor_endpoint(&MonitorEndpoint {
            id: "ep_a".into(),
            name: "API Health".into(),
            url: "https://api.example.test/health".into(),
            asset_id: Some("srv_a".into()),
            project_id: None,
            expected_status: 200,
            timeout_ms: 5000,
            interval_secs: 300,
            locations: vec![EndpointCheckLocation {
                id: "local".into(),
                kind: EndpointLocationKind::Local,
                label: "本机".into(),
                asset_id: None,
            }],
            enabled: true,
            created_at: NOW_ISO.into(),
            updated_at: NOW_ISO.into(),
        })
        .unwrap();
    desktop_db
        .insert_endpoint_check_result(&EndpointCheckResult {
            check_id: "chk_1".into(),
            endpoint_id: "ep_a".into(),
            location_id: "local".into(),
            location_kind: EndpointLocationKind::Local,
            location_label: "本机".into(),
            outcome: EndpointCheckOutcome::Ok,
            http_status: Some(200),
            latency_ms: Some(38),
            cert_expires_at: Some("2027-03-01T00:00:00Z".into()),
            cert_days_remaining: Some(72),
            error: None,
            checked_at: NOW_ISO.into(),
            checked_at_ms: now_ms - 30_000,
        })
        .unwrap();
    desktop_db
        .put_monitor_cloud_link(&MonitorCloudLink {
            asset_id: "srv_a".into(),
            cli_asset_id: "cli_oci".into(),
            provider: "oci".into(),
            account: Some("prod-oci".into()),
            instance_id: "ocid1.instance.a".into(),
            instance_name: "edge-a".into(),
            region: Some("ap-singapore-1".into()),
            shape: Some("VM.Standard.A1.Flex".into()),
            lifecycle_state: Some("RUNNING".into()),
            confirmed_at: NOW_ISO.into(),
            last_checked_at: Some(NOW_ISO.into()),
        })
        .unwrap();

    // 1. Initial sync bundle to Hub: ONLY srv_a is included, never srv_b!
    let bundle1 = build_desktop_sync_bundle(&desktop_db, NOW_ISO).unwrap();
    let mon1 = bundle1.monitor.as_ref().expect("monitor payload");
    assert_eq!(mon1.servers.len(), 1);
    assert_eq!(mon1.servers[0].asset_id, "srv_a");
    assert_eq!(mon1.endpoints.len(), 1);
    assert_eq!(mon1.cloud_links.len(), 1);

    let out1 = apply_sync_bundle_on_hub(&hub_db, &bundle1, "deliv-1", NOW_ISO).unwrap();
    assert!(!out1.duplicate);
    apply_hub_delta_on_desktop(&desktop_db, &out1.delta, "desk-deliv-1", NOW_ISO).unwrap();

    // 2. Duplicate delivery_id is idempotent and creates zero duplicates
    let dup = apply_sync_bundle_on_hub(&hub_db, &bundle1, "deliv-1", NOW_ISO).unwrap();
    assert!(dup.duplicate);

    // 3. Offline accumulation on desktop -> reconnect incremental sync backfills without duplicates
    let s3 = sample("smp_srv_a_3", now_ms - 15_000, 77.5);
    let ev2 = event("ev_srv_a_2", 2, now_ms - 10_000, "nginx.service", "nginx restarted offline");
    let st_a = desktop_db.get_server_monitor("srv_a").unwrap().unwrap();
    desktop_db
        .upsert_hub_monitor_asset_sync("srv_a", &st_a, &[s3], &[], &[ev2], &[], NOW_ISO)
        .unwrap();

    let bundle2 = build_desktop_sync_bundle(&desktop_db, NOW_ISO).unwrap();
    let out2 = apply_sync_bundle_on_hub(&hub_db, &bundle2, "deliv-2", NOW_ISO).unwrap();
    assert!(!out2.duplicate);

    let hub_hist = hub_db
        .query_monitor_history(&MonitorHistoryQuery {
            asset_id: "srv_a".into(),
            from_ms: now_ms - 600_000,
            to_ms: now_ms + 60_000,
            include_containers: false,
            include_services: false,
            include_events: true,
        })
        .unwrap();
    // 3 distinct raw points, 2 distinct events, 1 distinct gap -> zero duplicates!
    assert_eq!(hub_hist.host_series.len(), 3);
    assert_eq!(hub_hist.events.len(), 2);
    assert_eq!(hub_hist.gaps.len(), 1);
    // srv_b has zero monitor records on Hub
    assert!(hub_db.get_server_monitor("srv_b").unwrap().is_none());

    // 4. Desktop offline: Hub Remote MCP still serves srv_a authorized monitor data & marks desktopOnline=false
    let dir = tempfile::tempdir().unwrap();
    let hub_db_arc = Arc::new(Mutex::new(hub_db));
    let bridge = Arc::new(ToggleBridge {
        online: AtomicBool::new(false),
    });
    let ctx = McpToolContext {
        paths: Paths::isolated_in(dir.path()),
        db: hub_db_arc.clone(),
        infra_executor: Arc::new(NoopInfra),
        consent_verifier: Arc::new(FailClosedConsentVerifier),
        delegation: Arc::new(DelegationManager::new(Arc::new(FakeDelegationDriver::default()))),
        overview_cache: OverviewCache::default(),
        desktop_bridge: Some(bridge),
    };
    let ov_resp = dispatch_tool_call(
        &ctx,
        "rc_1",
        "monitor_overview",
        &json!({ "fromMs": now_ms - 600_000, "toMs": now_ms + 60_000 }),
        false,
        now_secs,
    );
    assert_eq!(ov_resp["isError"], false, "{ov_resp:?}");
    assert_eq!(ov_resp["structuredContent"]["hubMode"], true);
    assert_eq!(ov_resp["structuredContent"]["desktopOnline"], false);
    assert_eq!(ov_resp["structuredContent"]["endpoints"].as_array().unwrap().len(), 1);
    let srv_a_item = ov_resp["structuredContent"]["servers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["assetId"] == "srv_a")
        .expect("srv_a visible offline on hub");
    assert_eq!(srv_a_item["recentAnomalyCount"], 2);
    assert_eq!(srv_a_item["cloudLink"]["instanceId"], "ocid1.instance.a");

    // 5. Permission narrowing via high-priority revocation immediately trims srv_a from Hub!
    {
        let db = hub_db_arc.lock().unwrap();
        let narrowed = make_client("rc_1", &["srv_b"], 2);
        apply_revocation_on_hub(
            &db,
            &HubRevocationPayload {
                revocation_id: "rev-narrow-1".into(),
                auth_revision: 3,
                revoked_client_ids: vec![],
                revoked_token_hashes: vec![],
                narrowed_clients: vec![narrowed],
            },
            "rev-deliv-1",
            NOW_ISO,
        )
        .unwrap();
        assert!(db.get_server_monitor("srv_a").unwrap().is_none());
        assert!(db.list_monitor_endpoints().unwrap().is_empty());
        assert!(db.list_monitor_cloud_links().unwrap().is_empty());

        // Stale bundle with older auth_revision (2 < 3) must NOT resurrect srv_a monitor cache!
        apply_sync_bundle_on_hub(&db, &bundle2, "stale-deliv-3", NOW_ISO).unwrap();
        assert!(db.get_server_monitor("srv_a").unwrap().is_none());
    }

    // Remote MCP immediately denies srv_a after narrowing
    let denied = dispatch_tool_call(
        &ctx,
        "rc_1",
        "monitor_history",
        &json!({ "assetId": "srv_a", "fromMs": now_ms - 600_000, "toMs": now_ms }),
        false,
        now_secs,
    );
    assert_eq!(denied["isError"], true);
    assert_eq!(denied["structuredContent"]["error"], "remote_scope_restricted");
}

#[test]
fn p15f_local_cli_and_remote_mcp_return_identical_window_evidence_and_gaps() {
    let now_secs = cloudlink_core::time::now_secs();
    let now_ms = now_secs * 1000;
    let from_ms = now_ms - 600_000;
    let to_ms = now_ms + 60_000;

    let mut db = Db::open_in_memory().unwrap();
    db.upsert_asset(&make_server("srv_a", "Edge A", "edge-a")).unwrap();
    db.upsert_asset(&make_server("srv_b", "Secret B", "secret-b")).unwrap();
    seed_monitor_history(&db, "srv_a", false, now_ms);
    seed_monitor_history(&db, "srv_b", false, now_ms);

    // Local Skill target `claude-code` on windows authorized ONLY for `srv_a`
    db.upsert_target(&Target {
        id: "tgt_win_cc".into(),
        env_id: EnvId::windows(),
        agent: AgentId::ClaudeCode,
        agent_key: "claude-code".into(),
        label: "Claude Code".into(),
        path: r"C:\fixture\.claude\skills".into(),
        detected: true,
        enabled: true,
    })
    .unwrap();
    db.replace_inclusions(&[Inclusion {
        asset_id: "srv_a".into(),
        env_id: EnvId::windows(),
        agent_key: "claude-code".into(),
        included: true,
        reason: None,
    }])
    .unwrap();

    // Remote MCP client ALSO authorized ONLY for `srv_a`
    db.upsert_remote_client(&make_client("rc_parity", &["srv_a"], 1))
        .unwrap();

    // Local CLI path (same functions called by `cloudlink-guard monitor ...`)
    let cli_scope = resolve_cli_scope(&db, &EnvId::windows(), Some("claude-code"), None).unwrap();
    assert!(cli_scope.allows_asset("srv_a"));
    assert!(!cli_scope.allows_asset("srv_b"));
    let allowed_set: HashSet<String> = cli_scope
        .allowed_asset_ids
        .as_ref()
        .unwrap()
        .iter()
        .cloned()
        .collect();

    let cli_overview = query_authorized_monitor_overview_at(&db, Some(&allowed_set), from_ms, to_ms).unwrap();
    let cli_history = query_authorized_monitor_history(&db, Some(&allowed_set), "srv_a", from_ms, to_ms)
        .unwrap()
        .expect("srv_a history");
    let cli_events = query_authorized_monitor_events(&db, Some(&allowed_set), None, from_ms, to_ms, 50).unwrap();
    // Unauthorized srv_b returns None for local CLI
    assert!(
        query_authorized_monitor_history(&db, Some(&allowed_set), "srv_b", from_ms, to_ms)
            .unwrap()
            .is_none()
    );

    // Remote MCP path
    let tools = list_tools_for_client(&db, &db.require_remote_client("rc_parity").unwrap());
    let tool_names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(tool_names.contains(&"monitor_overview"));
    assert!(tool_names.contains(&"monitor_history"));
    assert!(tool_names.contains(&"monitor_events"));

    let dir = tempfile::tempdir().unwrap();
    let ctx = McpToolContext {
        paths: Paths::isolated_in(dir.path()),
        db: Arc::new(Mutex::new(db)),
        infra_executor: Arc::new(NoopInfra),
        consent_verifier: Arc::new(FailClosedConsentVerifier),
        delegation: Arc::new(DelegationManager::new(Arc::new(FakeDelegationDriver::default()))),
        overview_cache: OverviewCache::default(),
        desktop_bridge: None,
    };

    let mcp_ov = dispatch_tool_call(
        &ctx,
        "rc_parity",
        "monitor_overview",
        &json!({ "fromMs": from_ms, "toMs": to_ms }),
        false,
        now_secs,
    );
    let mcp_hist = dispatch_tool_call(
        &ctx,
        "rc_parity",
        "monitor_history",
        &json!({ "assetId": "srv_a", "fromMs": from_ms, "toMs": to_ms }),
        false,
        now_secs,
    );
    let mcp_ev = dispatch_tool_call(
        &ctx,
        "rc_parity",
        "monitor_events",
        &json!({ "fromMs": from_ms, "toMs": to_ms, "limit": 50 }),
        false,
        now_secs,
    );
    let mcp_denied = dispatch_tool_call(
        &ctx,
        "rc_parity",
        "monitor_history",
        &json!({ "assetId": "srv_b", "fromMs": from_ms, "toMs": to_ms }),
        false,
        now_secs,
    );

    assert_eq!(mcp_ov["isError"], false);
    assert_eq!(mcp_hist["isError"], false);
    assert_eq!(mcp_ev["isError"], false);
    assert_eq!(mcp_denied["isError"], true);
    assert_eq!(mcp_denied["structuredContent"]["error"], "remote_scope_restricted");

    // Exact parity between local Skill CLI and Remote MCP on the same time window!
    assert_eq!(
        serde_json::to_value(&cli_overview.servers).unwrap(),
        mcp_ov["structuredContent"]["servers"]
    );
    assert_eq!(
        serde_json::to_value(&cli_history).unwrap(),
        mcp_hist["structuredContent"]
    );
    assert_eq!(
        serde_json::to_value(&cli_events).unwrap(),
        mcp_ev["structuredContent"]
    );
}
