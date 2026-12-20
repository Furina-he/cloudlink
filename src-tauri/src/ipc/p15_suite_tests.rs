//! P15c–P15g 桌面后端集成验收测试（全隔离 tempdir，零真实 SSH / 网络 / OS 通知 / OS 凭据库）：
//! - P15c：告警去重、冷却合并、恢复区分、离线回补汇总、OS 通知禁用降级、点击定位只定位不执行；
//! - P15d：关注服务与资源关键服务严格独立、原始 `docker.sock` 拒绝、按完整 64 位容器 ID 关联与权限不足显式提示、日志限量脱敏；
//! - P15e：网站/接口本机与外部结果分离、预期状态/超时/证书临期/采集端失联区分、覆盖率与缺口统计；
//! - P15g：用户确认 VPS ↔ OCI 去重关联、SSH 失败 + OCI RUNNING 双真态、解除关联、跨账号同名隔离、事件关联操作/Wiki 且零自动重编译或自动写 Wiki。

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::MonitorNotifier;
use super::tests::Fixture;
use crate::error::AppError;
use crate::model::asset::*;
use crate::model::env::EnvId;
use crate::model::guard::{Operation, OperationDecision};
use crate::model::memory::{MemoryEntry, MemoryKind, MemoryScope, MemorySource, MemoryStatus};
use crate::model::misc::IpcErrorId;
use crate::model::monitor::*;
use crate::monitor::alerts::DesktopNotificationMessage;
use crate::monitor::endpoint::EndpointChecker;
use crate::monitor::lifecycle::{ProbeSshTransport, RemoteExecOutput, RemoteSshTarget};

fn ipc_err_id(err: AppError) -> IpcErrorId {
    match err {
        AppError::Ipc { id, .. } => id,
        other => panic!("expected AppError::Ipc, got {other:?}"),
    }
}

struct RecordingNotifier {
    fail_with: Mutex<Option<String>>,
    sent: Mutex<Vec<DesktopNotificationMessage>>,
}

impl RecordingNotifier {
    fn ok() -> Self {
        Self {
            fail_with: Mutex::new(None),
            sent: Mutex::new(Vec::new()),
        }
    }
    fn set_failure(&self, reason: Option<&str>) {
        *self.fail_with.lock().unwrap() = reason.map(String::from);
    }
    fn messages(&self) -> Vec<DesktopNotificationMessage> {
        self.sent.lock().unwrap().clone()
    }
}

impl MonitorNotifier for RecordingNotifier {
    fn notify(&self, msg: &DesktopNotificationMessage) -> std::result::Result<(), String> {
        if let Some(err) = self.fail_with.lock().unwrap().clone() {
            return Err(err);
        }
        self.sent.lock().unwrap().push(msg.clone());
        Ok(())
    }
}

type SshResponder = Box<dyn Fn(&str, &[u8]) -> std::result::Result<RemoteExecOutput, ProbeErrorCode> + Send + Sync>;

struct ScriptedSshTransport {
    responder: SshResponder,
}

impl ProbeSshTransport for ScriptedSshTransport {
    fn run_remote(
        &self,
        _target: &RemoteSshTarget,
        command: &str,
        stdin: &[u8],
        _timeout: Duration,
    ) -> std::result::Result<RemoteExecOutput, ProbeErrorCode> {
        (self.responder)(command, stdin)
    }
}

struct StubEndpointChecker {
    local_outcome: Mutex<EndpointCheckOutcome>,
    local_status: Mutex<Option<u16>>,
    local_cert_days: Mutex<Option<i64>>,
}

impl StubEndpointChecker {
    fn new(outcome: EndpointCheckOutcome, status: Option<u16>, cert_days: Option<i64>) -> Self {
        Self {
            local_outcome: Mutex::new(outcome),
            local_status: Mutex::new(status),
            local_cert_days: Mutex::new(cert_days),
        }
    }
}

impl EndpointChecker for StubEndpointChecker {
    fn check_local(&self, endpoint: &MonitorEndpoint, location: &EndpointCheckLocation) -> EndpointCheckResult {
        let now_ms = crate::time::now_secs() * 1000;
        let days = *self.local_cert_days.lock().unwrap();
        EndpointCheckResult {
            check_id: format!("chk_local_{}", ulid::Ulid::generate()),
            endpoint_id: endpoint.id.clone(),
            location_id: location.id.clone(),
            location_kind: location.kind,
            location_label: location.label.clone(),
            outcome: *self.local_outcome.lock().unwrap(),
            http_status: *self.local_status.lock().unwrap(),
            latency_ms: Some(41),
            cert_expires_at: days.map(|d| crate::time::format_rfc3339(crate::time::now_secs() + d * 86_400)),
            cert_days_remaining: days,
            error: None,
            checked_at: crate::time::now_rfc3339(),
            checked_at_ms: now_ms,
        }
    }

    fn check_probe_ssh(
        &self,
        endpoint: &MonitorEndpoint,
        location: &EndpointCheckLocation,
        transport: &dyn ProbeSshTransport,
        target: &RemoteSshTarget,
    ) -> EndpointCheckResult {
        crate::monitor::endpoint::run_remote_probe_endpoint_check(endpoint, location, transport, target)
    }
}

fn make_oci_asset(id: &str, name: &str, account: &str) -> Asset {
    let alpha = account == "account-alpha";
    let now = crate::time::now_rfc3339();
    Asset::Cli(CliAsset {
        tag: CliTag::Tag,
        id: id.into(),
        name: name.into(),
        summary: "OCI compute".into(),
        agent: AssetAgent {
            agents: vec!["claude-code".into()],
            mode: Mode::ConfirmChanges,
        },
        guardrails: Guardrails::default(),
        notes: String::new(),
        created_at: now.clone(),
        updated_at: now.clone(),
        cli_provider: CliProvider::Oracle,
        handle: format!("oci-{id}"),
        account: Some(account.into()),
        cli: CliInfo {
            binary: CliBinary::Oci,
            env_states: BTreeMap::new(),
            scope: vec![CliScopeItem {
                id: if alpha {
                    "ocid1.instance.alpha.1"
                } else {
                    "ocid1.instance.beta.1"
                }
                .into(),
                name: "prod-node".into(),
                kind: CliScopeKind::Instance,
                selected: true,
                address: Some("203.0.113.9".into()),
                linked_asset_id: None,
                default_branch: None,
                visibility: None,
                repo_source: None,
                oci: Some(OciInstanceMetadata {
                    region: Some("ap-singapore-1".into()),
                    shape: Some("VM.Standard.A1.Flex".into()),
                    lifecycle_state: Some(if alpha { "RUNNING" } else { "STOPPED" }.into()),
                    observed_at: "2026-12-19T10:00:00Z".into(),
                }),
            }],
        },
        cloud_scope: None,
        github: None,
    })
}

#[test]
fn p15c_alerts_dedup_coalesce_recovery_backfill_os_disabled_and_locate_event() {
    let f = Fixture::new();
    let srv = f.seed_ready_server();
    let asset_id = srv.id().to_string();
    let notifier = Arc::new(RecordingNotifier::ok());
    f.backend.set_monitor_notifier(notifier.clone());

    let now_ms = crate::time::now_secs() * 1000;
    let now_iso = crate::time::now_rfc3339();

    // Evaluate: 2 offline backfilled events (>20m ago) + 2 live repeated anomalies within cooldown + 1 recovery
    let events = vec![
        MonitorEvent {
            event_id: "ev_old_1".into(),
            seq: 1,
            kind: MonitorEventKind::HostMemoryHigh,
            severity: MonitorEventSeverity::Warning,
            subject_type: "host".into(),
            subject_id: "memory".into(),
            observed_at: crate::time::format_rfc3339((now_ms - 3_600_000) / 1000),
            observed_at_ms: now_ms - 3_600_000,
            source: "probe".into(),
            summary: "Memory peaked at 94%".into(),
            detail: None,
            value: Some(94.0),
            threshold: Some(90.0),
            resolved_at_ms: None,
        },
        MonitorEvent {
            event_id: "ev_old_2".into(),
            seq: 2,
            kind: MonitorEventKind::ServiceFailed,
            severity: MonitorEventSeverity::Critical,
            subject_type: "systemd".into(),
            subject_id: "worker.service".into(),
            observed_at: crate::time::format_rfc3339((now_ms - 3_500_000) / 1000),
            observed_at_ms: now_ms - 3_500_000,
            source: "probe".into(),
            summary: "worker exited overnight".into(),
            detail: None,
            value: None,
            threshold: None,
            resolved_at_ms: None,
        },
        MonitorEvent {
            event_id: "ev_live_1".into(),
            seq: 3,
            kind: MonitorEventKind::ServiceFailed,
            severity: MonitorEventSeverity::Critical,
            subject_type: "systemd".into(),
            subject_id: "api.service".into(),
            observed_at: now_iso.clone(),
            observed_at_ms: now_ms - 20_000,
            source: "probe".into(),
            summary: "api exited".into(),
            detail: None,
            value: None,
            threshold: None,
            resolved_at_ms: None,
        },
        MonitorEvent {
            event_id: "ev_live_2".into(),
            seq: 4,
            kind: MonitorEventKind::ServiceFailed,
            severity: MonitorEventSeverity::Critical,
            subject_type: "systemd".into(),
            subject_id: "api.service".into(),
            observed_at: now_iso.clone(),
            observed_at_ms: now_ms - 5_000,
            source: "probe".into(),
            summary: "api exited again".into(),
            detail: None,
            value: None,
            threshold: None,
            resolved_at_ms: None,
        },
        MonitorEvent {
            event_id: "ev_rec_1".into(),
            seq: 5,
            kind: MonitorEventKind::ServiceRecovered,
            severity: MonitorEventSeverity::Info,
            subject_type: "systemd".into(),
            subject_id: "api.service".into(),
            observed_at: now_iso.clone(),
            observed_at_ms: now_ms - 1_000,
            source: "probe".into(),
            summary: "api active again".into(),
            detail: None,
            value: None,
            threshold: None,
            resolved_at_ms: None,
        },
    ];

    {
        let db = f.backend.database().unwrap();
        let outcome = crate::monitor::alerts::evaluate_monitor_alerts(
            &db,
            &asset_id,
            srv.name(),
            &events,
            now_ms - 60_000,
            &now_iso,
        )
        .unwrap();
        // 2 old events collapsed into 1 backfill summary + 2 live same-subject anomalies coalesced into 1 + 1 recovery = 3 notifications
        let backfill_notifs: Vec<_> = outcome.notifications.iter().filter(|n| n.is_backfill_summary).collect();
        assert_eq!(backfill_notifs.len(), 1);
        assert_eq!(outcome.notifications.len(), 3);

        // Coalesced live alert has count == 2
        let coalesced = outcome
            .created_or_updated
            .iter()
            .find(|a| a.event_id == "ev_live_1")
            .expect("coalesced live alert");
        assert_eq!(coalesced.count, 2);

        // Re-running on identical events produces ZERO duplicate alerts/notifications!
        let rerun = crate::monitor::alerts::evaluate_monitor_alerts(
            &db,
            &asset_id,
            srv.name(),
            &events,
            now_ms - 60_000,
            &now_iso,
        )
        .unwrap();
        assert!(rerun.created_or_updated.is_empty());
        assert!(rerun.notifications.is_empty());
    }

    // Acknowledge single & all alerts via Backend IPC
    let alerts = f.backend.list_monitor_alerts(Some(asset_id.clone()), Some(50)).unwrap();
    assert!(!alerts.is_empty());
    let first_id = alerts[0].id.clone();
    let acked = f.backend.acknowledge_monitor_alert(&first_id).unwrap().unwrap();
    assert!(acked.acknowledged);
    let _ = f
        .backend
        .acknowledge_all_monitor_alerts(Some(asset_id.clone()))
        .unwrap();

    // Update notification prefs & verify locate_monitor_event emits locate event ONLY (zero mutations)
    let updated_prefs = f
        .backend
        .update_monitor_alert_prefs(UpdateMonitorAlertPrefsRequest {
            enabled: Some(true),
            notify_recovery: Some(false),
            backfill_summary_enabled: Some(true),
            cooldown_secs: Some(600),
        })
        .unwrap();
    assert_eq!(updated_prefs.cooldown_secs, 600);
    assert!(!updated_prefs.notify_recovery);

    f.events.clear();
    let toast = serde_json::json!({
        "actionId": "tap", "inputValue": null,
        "notification": {"id": 7, "extra": {"monitorEvent": {
            "assetId": asset_id, "eventId": "ev_live_1", "observedAtMs": now_ms - 20_000,
        }}},
    });
    let action = serde_json::from_value(toast).unwrap();
    let target = crate::monitor_notification_target(&action).unwrap();
    assert_eq!(target.observed_at_ms, now_ms - 20_000);
    f.backend
        .locate_monitor_event(target.asset_id, target.event_id, target.observed_at_ms)
        .unwrap();
    let locate_payloads = f.events.payloads("monitor://locate-event");
    assert_eq!(locate_payloads.len(), 1);
    assert_eq!(locate_payloads[0]["assetId"], asset_id);
    assert_eq!(locate_payloads[0]["eventId"], "ev_live_1");

    // Simulate OS notifications disabled via failing notifier
    notifier.set_failure(Some("os-notifications-disabled"));
    assert!(
        notifier
            .notify(&DesktopNotificationMessage {
                alert_id: "alt_x".into(),
                asset_id: asset_id.clone(),
                event_id: "ev_x".into(),
                observed_at_ms: now_ms,
                title: "t".into(),
                body: "b".into(),
                is_recovery: false,
                is_backfill_summary: false,
            })
            .is_err()
    );
    assert!(notifier.messages().is_empty());
}

#[test]
fn p15d_readonly_services_watch_independent_of_critical_redacted_logs_and_docker_sock_rejected() {
    let f = Fixture::new();
    let srv = f.seed_ready_server();
    let asset_id = srv.id().to_string();

    // Seed 2 services on ServerAsset: nginx (critical=true), worker (critical=false)
    {
        let db = f.backend.database().unwrap();
        let mut s = match db.require_asset(&asset_id).unwrap() {
            Asset::Vps(v) => v,
            _ => unreachable!(),
        };
        s.services = vec![
            Service {
                kind: ServiceKind::Docker,
                name: "nginx".into(),
                image: Some("openresty:alpine".into()),
                role: Some("proxy".into()),
                critical: true,
                source: FieldSource::Manual,
                last_seen_at: None,
                missing: false,
                ports: vec![],
                sanitized: None,
            },
            Service {
                kind: ServiceKind::Systemd,
                name: "worker.service".into(),
                image: None,
                role: Some("queue".into()),
                critical: false,
                source: FieldSource::Manual,
                last_seen_at: None,
                missing: false,
                ports: vec![],
                sanitized: None,
            },
        ];
        db.upsert_asset(&Asset::Vps(s)).unwrap();
    }

    // Watch worker & unwatch nginx -> MUST NOT mutate ServerAsset.services[].critical!
    let w = f
        .backend
        .set_watched_service(SetWatchedServiceRequest {
            asset_id: asset_id.clone(),
            kind: WatchedServiceKind::Systemd,
            name: "worker.service".into(),
            watched: true,
        })
        .unwrap();
    assert!(w.watched);
    let _ = f
        .backend
        .set_watched_service(SetWatchedServiceRequest {
            asset_id: asset_id.clone(),
            kind: WatchedServiceKind::Docker,
            name: "nginx".into(),
            watched: false,
        })
        .unwrap();

    let reloaded = match f.backend.database().unwrap().require_asset(&asset_id).unwrap() {
        Asset::Vps(v) => v,
        _ => unreachable!(),
    };
    assert!(reloaded.services.iter().find(|s| s.name == "nginx").unwrap().critical);
    assert!(
        !reloaded
            .services
            .iter()
            .find(|s| s.name == "worker.service")
            .unwrap()
            .critical
    );

    // Raw docker.sock MUST be strictly rejected!
    let err = f
        .backend
        .update_docker_events_config(UpdateDockerEventsConfigRequest {
            asset_id: asset_id.clone(),
            enabled: true,
            source: Some("/var/run/docker.sock".into()),
        })
        .unwrap_err();
    assert_eq!(ipc_err_id(err), IpcErrorId::SettingsInvalid);

    // Saving a request alone cannot turn a missing probe into an available event source.
    let enable = UpdateDockerEventsConfigRequest {
        asset_id: asset_id.clone(),
        enabled: true,
        source: Some("journald".into()),
    };
    assert!(f.backend.update_docker_events_config(enable.clone()).is_err());
    let mut status = ServerMonitorStatus::disabled(&asset_id, crate::time::now_rfc3339());
    status.enabled = true;
    status.service_scope = ProbeServiceScope::System;
    status.state = ProbeLifecycleState::Running;
    status.host_fingerprint = Some("fixture-host".into());
    f.backend.database().unwrap().put_server_monitor(&status).unwrap();
    f.backend.set_monitor_harness(
        Arc::new(ScriptedSshTransport {
            responder: Box::new(|_, stdin| {
                let script = String::from_utf8_lossy(stdin);
                assert!(script.contains("docker-events --db") && script.contains("fixture-host"));
                Ok(RemoteExecOutput {
                    exit_code: 0,
                    stdout: b"CLOUDLINK_DOCKER_EVENTS=1\n".to_vec(),
                    stderr: vec![],
                })
            }),
        }),
        Arc::new(crate::monitor::cache::LocalDirArtifactSource::new(
            f.paths.data_dir.clone(),
        )),
        String::new(),
        "0.10.0",
    );
    // Restricted journald source is accepted
    let ok_cfg = f
        .backend
        .update_docker_events_config(UpdateDockerEventsConfigRequest {
            asset_id: asset_id.clone(),
            enabled: true,
            source: Some("journald".into()),
        })
        .unwrap();
    assert!(ok_cfg.docker_events_enabled);
    assert_eq!(ok_cfg.docker_events_source.as_deref(), Some("journald"));

    // Mock SSH transport returning 250 log lines with embedded credentials + read-only inspect metadata
    let full_cid = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let cid_owned = full_cid.to_string();
    let transport = Arc::new(ScriptedSshTransport {
        responder: Box::new(move |cmd, stdin| {
            if cmd.contains("journalctl") || cmd.contains("docker logs") {
                let mut out = String::new();
                out.push_str(
                    "2026-12-19T08:00:01Z Authorization: Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9_SECRET\n",
                );
                out.push_str("2026-12-19T08:00:02Z password=UltraSecretPassword123\n");
                out.push_str("2026-12-19T08:00:03Z token ghp_1234567890abcdef1234567890abcdef1234\n");
                for i in 0..240 {
                    out.push_str(&format!("2026-12-19T08:01:{:02}Z worker tick {i}\n", i % 60));
                }
                return Ok(RemoteExecOutput {
                    exit_code: 0,
                    stdout: out.into_bytes(),
                    stderr: Vec::new(),
                });
            }
            // Read-only inspect script passed on stdin must NEVER query Config.Env / Cmd / Args
            let stdin_str = String::from_utf8_lossy(stdin);
            assert!(
                !stdin_str.contains("Config.Env"),
                "must never query Config.Env: {stdin_str}"
            );
            let stdout = format!(
                "===DOCKER_START===\n{cid_owned}\tnginx\topenresty:alpine\trunning\t0\t1\thealthy\n===SYSTEMD_START===\nworker.service\tfailed\tfailed\n"
            );
            Ok(RemoteExecOutput {
                exit_code: 0,
                stdout: stdout.into_bytes(),
                stderr: Vec::new(),
            })
        }),
    });
    f.backend.set_monitor_harness(
        transport,
        Arc::new(crate::monitor::cache::LocalDirArtifactSource::new(
            f.paths.data_dir.clone(),
        )),
        String::new(),
        "0.9.0",
    );

    // Bounded redacted logs: capped at <=200 lines & secrets scrubbed
    let logs = f
        .backend
        .fetch_service_logs(ServiceLogsRequest {
            asset_id: asset_id.clone(),
            kind: WatchedServiceKind::Systemd,
            name: "worker.service".into(),
            instance_id: None,
            tail_lines: Some(500),
        })
        .unwrap();
    assert!(logs.error.is_none());
    assert!(logs.truncated);
    assert!(logs.lines.len() <= 200);
    assert!(logs.redacted_count >= 3);
    let joined = logs.lines.join("\n");
    assert!(!joined.contains("UltraSecretPassword123"));
    assert!(!joined.contains("eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9_SECRET"));
    assert!(!joined.contains("ghp_1234567890abcdef1234567890abcdef1234"));

    // Read-only service inspect correlates full 64-char ID, marks unavailable cgroup metrics honestly
    let inspected = f.backend.inspect_server_services(&asset_id, true).unwrap();
    let nginx = inspected.iter().find(|s| s.name == "nginx").expect("nginx row");
    assert_eq!(nginx.instance_id.as_deref(), Some(full_cid));
    assert!(nginx.critical);
    assert!(!nginx.watched);
    assert_eq!(nginx.health_status.as_deref(), Some("healthy"));

    let worker = inspected
        .iter()
        .find(|s| s.name == "worker.service")
        .expect("worker row");
    assert!(!worker.critical);
    assert!(worker.watched);
    assert_eq!(worker.state, "failed");
}

#[test]
fn p15e_endpoints_local_vs_external_cert_expiry_timeout_and_checker_offline() {
    let f = Fixture::new();
    let srv = f.seed_ready_server();
    let asset_id = srv.id().to_string();

    // 1. Save endpoint with BOTH local and external (probe) locations
    let ep = f
        .backend
        .save_monitor_endpoint(SaveMonitorEndpointRequest {
            id: None,
            name: "Main API".into(),
            url: "https://api.example.test/health".into(),
            asset_id: Some(asset_id.clone()),
            project_id: None,
            expected_status: Some(200),
            timeout_ms: Some(5000),
            interval_secs: Some(300),
            locations: vec![
                EndpointCheckLocation {
                    id: "local".into(),
                    kind: EndpointLocationKind::Local,
                    label: "本机".into(),
                    asset_id: None,
                },
                EndpointCheckLocation {
                    id: format!("probe:{asset_id}"),
                    kind: EndpointLocationKind::Probe,
                    label: srv.name().to_string(),
                    asset_id: Some(asset_id.clone()),
                },
            ],
            enabled: true,
        })
        .unwrap();

    // 2. Local returns CertExpiring (10d left), remote SSH probe is unreachable -> CheckerOffline (NEVER TargetFailed!)
    let checker = Arc::new(StubEndpointChecker::new(
        EndpointCheckOutcome::CertExpiring,
        Some(200),
        Some(10),
    ));
    f.backend.set_monitor_endpoint_checker(checker);

    let ssh_fail = Arc::new(ScriptedSshTransport {
        responder: Box::new(|_, _| Err(ProbeErrorCode::SshUnavailable)),
    });
    f.backend.set_monitor_harness(
        ssh_fail,
        Arc::new(crate::monitor::cache::LocalDirArtifactSource::new(
            f.paths.data_dir.clone(),
        )),
        String::new(),
        "0.9.0",
    );

    assert_eq!(f.backend.monitor_work().unwrap().1, vec![ep.id.clone()]);
    let ov1 = f.backend.check_endpoint(&ep.id, true).unwrap();
    assert!(f.backend.monitor_work().unwrap().1.is_empty());
    assert!(f.backend.check_endpoint(&ep.id, true).is_err());
    assert_eq!(f.events.payloads("monitor://endpoint").len(), 1);
    assert_eq!(
        f.backend
            .database()
            .unwrap()
            .due_monitor_endpoints(crate::time::now_secs() * 1000 + 301_000)
            .unwrap(),
        vec![ep.id.clone()]
    );
    let local = ov1.latest_local.as_ref().expect("local check present");
    assert_eq!(local.outcome, EndpointCheckOutcome::CertExpiring);
    assert_eq!(local.http_status, Some(200));
    assert_eq!(local.cert_days_remaining, Some(10));

    assert_eq!(ov1.latest_external.len(), 1);
    assert_eq!(ov1.latest_external[0].outcome, EndpointCheckOutcome::CheckerOffline);

    // 3. Remote SSH succeeds but curl hits timeout (rc=28) -> Timeout!
    let ssh_timeout = Arc::new(ScriptedSshTransport {
        responder: Box::new(|_, _| {
            Ok(RemoteExecOutput {
                exit_code: 0,
                stdout: b"CURL_RC=28\nCURL_OUT=000\t5.001\nCERT_END=\n".to_vec(),
                stderr: Vec::new(),
            })
        }),
    });
    f.backend.set_monitor_harness(
        ssh_timeout,
        Arc::new(crate::monitor::cache::LocalDirArtifactSource::new(
            f.paths.data_dir.clone(),
        )),
        String::new(),
        "0.9.0",
    );
    let ov2 = f.backend.run_monitor_endpoint_check(&ep.id).unwrap();
    assert_eq!(ov2.latest_external[0].outcome, EndpointCheckOutcome::Timeout);

    // Re-saving a target retains both histories. A reused location ID must not move them to another server.
    let mut edit = SaveMonitorEndpointRequest {
        id: Some(ep.id.clone()),
        name: "Renamed API".into(),
        url: ep.url.clone(),
        asset_id: ep.asset_id.clone(),
        project_id: None,
        expected_status: None,
        timeout_ms: None,
        interval_secs: None,
        locations: ep.locations.clone(),
        enabled: true,
    };
    f.backend.save_monitor_endpoint(edit.clone()).unwrap();
    assert_eq!(
        f.backend.list_monitor_endpoints(Some(24)).unwrap()[0]
            .recent_checks
            .len(),
        4
    );
    let mut other = srv.as_server().unwrap().clone();
    other.id = "srv_other".into();
    other.connection.ssh_alias = "other".into();
    other.name = "Other VPS".into();
    f.backend.database().unwrap().upsert_asset(&Asset::Vps(other)).unwrap();
    let mut location = edit.locations.pop().unwrap();
    f.backend.save_monitor_endpoint(edit.clone()).unwrap();
    let retired_id = location.id.clone();
    location.asset_id = Some("srv_other".into());
    location.label = "Other VPS".into();
    edit.locations.push(location);
    edit.locations.push(EndpointCheckLocation {
        id: "new-probe".into(),
        kind: EndpointLocationKind::Probe,
        label: srv.name().into(),
        asset_id: Some(asset_id.clone()),
    });
    edit.locations[0].asset_id = None;
    let changed = f.backend.save_monitor_endpoint(edit).unwrap();
    assert!(changed.asset_id.is_none());
    assert!(changed.locations[0].asset_id.is_none());
    assert_ne!(changed.locations[1].id, retired_id);
    assert!(
        f.backend.list_monitor_endpoints(Some(24)).unwrap()[0]
            .recent_checks
            .is_empty()
    );
    let db = f.backend.database().unwrap();
    assert_eq!(
        db.list_endpoint_check_results(&ep.id, 0, i64::MAX, 10).unwrap().len(),
        4
    );
    for server in [asset_id.as_str(), "srv_other"] {
        let visible = crate::monitor::endpoint::scoped_endpoint(changed.clone(), |id| id == server).unwrap();
        assert_eq!(visible.locations.len(), 1);
        assert_eq!(visible.locations[0].asset_id.as_deref(), Some(server));
        assert!(db.visible_endpoint_checks(&visible, 0, i64::MAX).unwrap().is_empty());
    }
    drop(db);

    // 4. Delete endpoint cleans up cleanly
    f.backend.delete_monitor_endpoint(&ep.id).unwrap();
    assert!(f.backend.list_monitor_endpoints(Some(24)).unwrap().is_empty());
}

#[test]
fn p15g_oci_dedup_dual_truth_cross_account_event_context_and_zero_auto_recompile_or_wiki() {
    let f = Fixture::new();
    let srv1 = f.seed_ready_server();
    let srv1_id = srv1.id().to_string();

    // Add second VPS & two OCI CLI accounts with SAME instance name `prod-node`
    let mut srv2_inner = match srv1.clone() {
        Asset::Vps(v) => v,
        _ => unreachable!(),
    };
    srv2_inner.id = "ast_vps_second".into();
    srv2_inner.name = "Second VPS".into();
    srv2_inner.connection.ssh_alias = "second-vps".into();
    {
        let db = f.backend.database().unwrap();
        db.upsert_asset(&Asset::Vps(srv2_inner)).unwrap();
        db.upsert_asset(&make_oci_asset("cli_oci_1", "OCI Prod", "account-alpha"))
            .unwrap();
        db.upsert_asset(&make_oci_asset("cli_oci_2", "OCI Staging", "account-beta"))
            .unwrap();
    }

    // Record compile status & Wiki count BEFORE monitoring + cloud linking
    let compile_before = f.backend.database().unwrap().get_compile_statuses().unwrap();

    // Confirm links for SAME instance name across two DIFFERENT OCI accounts -> both coexist!
    let link1 = f
        .backend
        .confirm_monitor_cloud_link(ConfirmCloudLinkRequest {
            asset_id: srv1_id.clone(),
            cli_asset_id: "cli_oci_1".into(),
            instance_id: "ocid1.instance.alpha.1".into(),
            instance_name: "prod-node".into(),
            region: Some("ap-singapore-1".into()),
            shape: Some("VM.Standard.A1.Flex".into()),
            lifecycle_state: Some("RUNNING".into()),
        })
        .unwrap();
    let link2 = f
        .backend
        .confirm_monitor_cloud_link(ConfirmCloudLinkRequest {
            asset_id: "ast_vps_second".into(),
            cli_asset_id: "cli_oci_2".into(),
            instance_id: "ocid1.instance.beta.1".into(),
            instance_name: "prod-node".into(),
            region: Some("us-ashburn-1".into()),
            shape: Some("VM.Standard.E2.1.Micro".into()),
            lifecycle_state: Some("RUNNING".into()),
        })
        .unwrap();
    assert_eq!(link1.instance_name, "prod-node");
    assert_eq!(link2.instance_name, "prod-node");
    assert_eq!(link2.lifecycle_state.as_deref(), Some("STOPPED"));
    assert_eq!(link2.region.as_deref(), Some("ap-singapore-1"));
    assert_eq!(link2.last_checked_at.as_deref(), Some("2026-12-19T10:00:00Z"));
    assert_eq!(f.backend.list_monitor_cloud_links().unwrap().len(), 2);

    {
        let db = f.backend.database().unwrap();
        let mut cli = db.require_asset("cli_oci_2").unwrap().as_cli().unwrap().clone();
        cli.cli.scope[0].oci = None;
        db.upsert_asset(&Asset::Cli(cli.clone())).unwrap();
        let legacy = db.get_monitor_cloud_link("ast_vps_second").unwrap().unwrap();
        assert!(legacy.lifecycle_state.is_none() && legacy.region.is_none() && legacy.last_checked_at.is_none());
        cli.cli.scope[0].selected = false;
        db.upsert_asset(&Asset::Cli(cli.clone())).unwrap();
        cli.cli.scope[0].selected = true;
        db.upsert_asset(&Asset::Cli(cli)).unwrap();
        assert!(db.get_monitor_cloud_link("ast_vps_second").unwrap().is_none());
    }

    // Dual truth: SSH monitor state is Unverified (SshUnavailable) while OCI lifecycle_state remains RUNNING!
    {
        let db = f.backend.database().unwrap();
        let mut st = ServerMonitorStatus::disabled(&srv1_id, crate::time::now_rfc3339());
        st.enabled = true;
        st.state = ProbeLifecycleState::Unverified;
        st.last_error = Some(ProbeErrorInfo {
            code: ProbeErrorCode::SshUnavailable,
            step: Some("sync-monitor".into()),
            retryable: Some(true),
            duration_ms: None,
            detail: Some("connection refused".into()),
            at: crate::time::now_rfc3339(),
            rolled_back: false,
        });
        db.put_server_monitor(&st).unwrap();
    }
    let st_now = f.backend.get_server_monitor(&srv1_id).unwrap();
    let cloud_now = f
        .backend
        .list_monitor_cloud_links()
        .unwrap()
        .into_iter()
        .find(|l| l.asset_id == srv1_id)
        .unwrap();
    assert_eq!(st_now.state, ProbeLifecycleState::Unverified);
    assert_eq!(
        st_now.last_error.as_ref().map(|e| e.code),
        Some(ProbeErrorCode::SshUnavailable)
    );
    assert_eq!(cloud_now.lifecycle_state.as_deref(), Some("RUNNING"));

    // Event -> same-window Operations & related Wiki pages (and ZERO auto-Wiki-creation!)
    let now_secs = crate::time::now_secs();
    let now_ms = now_secs * 1000;
    let now_iso = crate::time::format_rfc3339(now_secs);
    {
        let db = f.backend.database().unwrap();
        let op = Operation {
            id: "op_window_1".into(),
            asset_id: srv1_id.clone(),
            env_id: EnvId::windows(),
            at: now_iso.clone(),
            session_id: "sess_1".into(),
            cwd: "/".into(),
            command: "ssh -- dev-box 'systemctl status api'".into(),
            decision: OperationDecision::Allowed,
            reason_id: None,
            risk_reason_id: None,
            source: None,
            caller: None,
            checked: Some(true),
            execution_state: None,
            request_id: None,
            epoch: None,
            exit_code: Some(0),
            duration_ms: Some(120),
            client_id: None,
            client_name: None,
            task_id: None,
            run_id: None,
            workspace_id: None,
            diff: None,
            return_scope: None,
        };
        db.add_operation(&op).unwrap();
        for i in 0..101 {
            db.add_operation(&Operation {
                id: format!("later_{i:03}"),
                at: crate::time::format_rfc3339(now_secs + 3600),
                ..op.clone()
            })
            .unwrap();
        }
        let mut query = crate::model::guard::OperationQuery {
            asset_id: Some(srv1_id.clone()),
            from_ms: Some(now_ms - 1_800_000),
            to_ms: Some(now_ms + 1_800_000),
            limit: 100,
            ..Default::default()
        };
        assert_eq!(db.list_operations(&query).unwrap(), vec![op.clone()]);
        query.to_ms = None;
        let page = db.list_operations(&query).unwrap();
        query.before = Some(page[99].at.clone());
        query.before_id = Some(page[99].id.clone());
        let remaining = db.list_operations(&query).unwrap();
        assert_eq!(remaining.len(), 2);
        assert_eq!(remaining[0].id, "later_000");
        assert_eq!(remaining[1].id, op.id);
        db.upsert_memory_entry_synced(&MemoryEntry {
            id: "mem_srv1_runbook".into(),
            scope: MemoryScope::Asset,
            topic: "oom-runbook".into(),
            file_path: "memory/assets/oom-runbook.md".into(),
            asset_id: Some(srv1_id.clone()),
            asset_ids: vec![srv1_id.clone()],
            project_id: None,
            title: "Server OOM Recovery Runbook".into(),
            content: "Check systemd journal and free memory.".into(),
            kind: MemoryKind::Experience,
            status: MemoryStatus::Active,
            stale_reason: None,
            conflict_ids: vec![],
            source: MemorySource::User,
            caller: None,
            task_id: None,
            operation_id: None,
            verification_evidence: None,
            verified_at: Some(now_iso.clone()),
            written_date: "2026-12-19".into(),
            revision: 1,
            legacy_source_key: None,
            created_at: now_iso.clone(),
            updated_at: now_iso,
        })
        .unwrap();
    }

    let mem_count_before = f.backend.database().unwrap().list_memory_entries().unwrap().len();
    let ctx = f
        .backend
        .get_monitor_event_context(&srv1_id, "ev_oom_1", now_ms)
        .unwrap();
    assert_eq!(ctx.operations_count, 1);
    assert_eq!(ctx.related_memories.len(), 1);
    assert_eq!(ctx.related_memories[0].id, "mem_srv1_runbook");

    // Unlink restores independence cleanly
    f.backend.remove_monitor_cloud_link(&srv1_id).unwrap();
    assert!(f.backend.list_monitor_cloud_links().unwrap().is_empty());

    // Zero auto-Wiki-create & zero auto-Skill-recompile!
    let mem_count_after = f.backend.database().unwrap().list_memory_entries().unwrap().len();
    let compile_after = f.backend.database().unwrap().get_compile_statuses().unwrap();
    assert_eq!(mem_count_before, mem_count_after);
    assert_eq!(compile_before, compile_after);
}
