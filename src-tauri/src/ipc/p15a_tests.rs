//! P15a desktop Backend integration tests (isolated temp dirs + injected SSH/artifact harnesses).

use std::fs;
use std::sync::{Arc, Barrier, Mutex, mpsc};
use std::time::Duration;

use super::tests::Fixture;
use crate::error::AppError;
use crate::model::asset::Asset;
use crate::model::misc::{ActivityKind, ActivityMessageId, ActivityQuery, IpcErrorId};
use crate::model::monitor::*;
use crate::monitor::cache::LocalDirArtifactSource;
use crate::monitor::lifecycle::{ProbeSshTransport, RemoteExecOutput, RemoteSshTarget};
use crate::monitor::verify::sha256_hex;
use crate::monitor::verify::test_signer::{EphemeralMinisignKey, fake_elf};

fn ipc_err_id(err: AppError) -> IpcErrorId {
    match err {
        AppError::Ipc { id, .. } => id,
        other => panic!("expected AppError::Ipc, got {other:?}"),
    }
}

struct FakeRemoteState {
    env_stdout: String,
    activate_exit: i32,
    activate_stderr: String,
    snapshot_stdout: String,
    snapshot_fail: Option<ProbeErrorCode>,
    ssh_fail: bool,
    entered: Option<mpsc::Sender<()>>,
    barrier: Option<Arc<Barrier>>,
    calls: usize,
}

struct FakeProbeTransport {
    state: Mutex<FakeRemoteState>,
}

impl FakeProbeTransport {
    fn new(arch: &str, version: &str) -> Self {
        let sample = HostSample {
            schema_version: 1,
            sample_id: "boot-p15a:1700000000000".into(),
            source: "probe".into(),
            collected_at: "2026-12-19T06:00:00Z".into(),
            collected_at_ms: crate::time::parse_rfc3339("2026-12-19T06:00:00Z").unwrap() * 1000,
            boot_id: "boot-p15a".into(),
            uptime_secs: 640,
            cpu_usage_pct: Some(7.5),
            cpu_cores: 4,
            load_1m: 0.22,
            load_5m: 0.18,
            load_15m: 0.14,
            mem_total_bytes: 4_000_000_000,
            mem_used_bytes: 1_200_000_000,
            mem_available_bytes: 2_800_000_000,
            swap_total_bytes: 0,
            swap_used_bytes: 0,
            disk_root_total_bytes: 40_000_000_000,
            disk_root_used_bytes: 9_000_000_000,
            disk_read_bytes_per_sec: Some(128.0),
            disk_write_bytes_per_sec: Some(512.0),
            net_rx_bytes_per_sec: Some(256.0),
            net_tx_bytes_per_sec: Some(64.0),
            clock_jumped: false,
            counter_reset: false,
            storage_bytes: 16384,
        };
        let report = ProbeHealthReport {
            ok: true,
            version: version.into(),
            protocol_version: PROBE_PROTOCOL_VERSION,
            platform: "linux".into(),
            arch: ProbeArch::from_uname_machine(arch).unwrap(),
            db_schema_version: 1,
            db_bytes: 16384,
            sample_count: 1,
            latest_sample: Some(sample),
            capabilities: ProbeCapabilities {
                host_metrics: ProbeCapabilityAvailability::Available,
                cgroup_v2: ProbeCapabilityAvailability::Available,
                systemd_dbus: ProbeCapabilityAvailability::Available,
                docker_events: ProbeCapabilityAvailability::Unavailable,
                listening_sockets: 0,
                running_user: "cloudlink-probe".into(),
                running_uid: 998,
                has_docker_socket_access: false,
            },
            checked_at: "2026-12-19T06:00:01Z".into(),
            source_db_id: Some("db_p15a_1".into()),
            host_identity: Some("host-p15a".into()),
            rollup_revision: Some(1),
            coverage: None,
        };
        Self {
            state: Mutex::new(FakeRemoteState {
                env_stdout: format!(
                    "OS=Linux\nARCH={arch}\nHOST_ID=host-p15a\nUID=1000\nCAN_SUDO=1\nSYSTEMD_SYSTEM=1\nSYSTEMD_USER=1\nUSER_LINGER=yes\nSYS_INFO=0 0 0\nUSR_INFO=0 0 0\nSYS_ACTIVE=0\nUSR_ACTIVE=0\n"
                ),
                activate_exit: 0,
                activate_stderr: String::new(),
                snapshot_stdout: serde_json::to_string(&report).unwrap(),
                snapshot_fail: None,
                ssh_fail: false,
                entered: None,
                barrier: None,
                calls: 0,
            }),
        }
    }
}

impl ProbeSshTransport for FakeProbeTransport {
    fn run_remote(
        &self,
        _target: &RemoteSshTarget,
        remote_cmd: &str,
        stdin: &[u8],
        _timeout: Duration,
    ) -> Result<RemoteExecOutput, ProbeErrorCode> {
        let (entered, barrier) = {
            let mut st = self.state.lock().unwrap();
            st.calls += 1;
            if st.ssh_fail {
                return Err(ProbeErrorCode::SshUnavailable);
            }
            (st.entered.take(), st.barrier.take())
        };
        if let Some(tx) = entered {
            let _ = tx.send(());
        }
        if let Some(b) = barrier {
            b.wait();
        }
        let st = self.state.lock().unwrap();
        let stdin_str = String::from_utf8_lossy(stdin);
        if stdin_str.contains("SYS_INFO=$(check_scope") {
            return Ok(RemoteExecOutput {
                exit_code: 0,
                stdout: st.env_stdout.as_bytes().to_vec(),
                stderr: Vec::new(),
            });
        }
        if remote_cmd.contains("cloudlink-probe-stage") {
            return Ok(RemoteExecOutput {
                exit_code: 0,
                stdout: b"STAGED_DIR=/tmp/cloudlink-probe-stage.123456\nSTAGED_BIN=/tmp/cloudlink-probe-stage.123456/cloudlink-probe\n".to_vec(),
                stderr: Vec::new(),
            });
        }
        if stdin_str.contains("CLOUDLINK_SYS_ACTIVATE") || stdin_str.contains("CLOUDLINK_UNIT_EOF") {
            return Ok(RemoteExecOutput {
                exit_code: st.activate_exit,
                stdout: st.snapshot_stdout.as_bytes().to_vec(),
                stderr: st.activate_stderr.as_bytes().to_vec(),
            });
        }
        if stdin_str.contains("snapshot --db") {
            if let Some(err) = st.snapshot_fail {
                return Err(err);
            }
            return Ok(RemoteExecOutput {
                exit_code: 0,
                stdout: st.snapshot_stdout.as_bytes().to_vec(),
                stderr: Vec::new(),
            });
        }
        if stdin_str.contains("CLOUDLINK_STOPPED") {
            return Ok(RemoteExecOutput {
                exit_code: 0,
                stdout: b"CLOUDLINK_STOPPED=1\n".to_vec(),
                stderr: Vec::new(),
            });
        }
        if stdin_str.contains("UNINSTALLED=1") {
            let preserved = !stdin_str.contains("PURGE=1");
            return Ok(RemoteExecOutput {
                exit_code: 0,
                stdout: format!("UNINSTALLED=1\nHISTORY_PRESERVED={}\n", i32::from(preserved)).into_bytes(),
                stderr: Vec::new(),
            });
        }
        if stdin_str.contains("BOOT_ID=$(cat /proc/sys/kernel/random/boot_id") {
            return Ok(RemoteExecOutput {
                exit_code: 0,
                stdout: b"BOOT_ID=ssh-boot\nCORES=2\nCPU1=100 0 50 850 0 0 0 0\nCPU2=110 0 55 935 0 0 0 0\nUPTIME=1200\nLOAD=0.10 0.12 0.15\nMEM=2048000 1024000 0 0\nDISK=20480000 4096000\n".to_vec(),
                stderr: Vec::new(),
            });
        }
        Ok(RemoteExecOutput {
            exit_code: 1,
            stdout: Vec::new(),
            stderr: b"unknown command".to_vec(),
        })
    }
}

fn prepare_signed_dir(version: &str, arch: ProbeArch) -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let signer = EphemeralMinisignKey::from_seed([11u8; 32], *b"P15AKEY1");
    let bin = fake_elf(arch, format!("probe-{version}").as_bytes());
    let manifest = ProbeArtifactManifest {
        schema_version: 1,
        product: PROBE_ARTIFACT_KIND.into(),
        version: version.into(),
        protocol_version: PROBE_PROTOCOL_VERSION,
        built_at: "2026-12-19T06:00:00Z".into(),
        artifacts: vec![ProbeArtifactEntry {
            platform: "linux".into(),
            arch,
            filename: arch.expected_filename().into(),
            sha256: sha256_hex(&bin),
            size: bin.len() as u64,
        }],
    };
    let bytes = serde_json::to_vec_pretty(&manifest).unwrap();
    let sig = signer.sign_prehashed_b64_wrapped(&bytes, &format!("timestamp:1\tversion:{version}"));
    fs::write(dir.path().join("probe-manifest.json"), &bytes).unwrap();
    fs::write(dir.path().join("probe-manifest.json.sig"), &sig).unwrap();
    fs::write(dir.path().join(arch.expected_filename()), &bin).unwrap();
    (dir, signer.public_key_b64_wrapped())
}

#[test]
fn p15a_default_off_install_lifecycle_rollback_snapshot_and_concurrency() {
    let f = Fixture::new();
    let saved = f.seed_ready_server();
    let asset_id = match saved {
        Asset::Vps(s) => s.id,
        _ => panic!("expected server"),
    };

    let (src_dir, pubkey) = prepare_signed_dir("0.9.0", ProbeArch::X86_64);
    let transport = Arc::new(FakeProbeTransport::new("x86_64", "0.9.0"));
    f.backend.set_monitor_harness(
        transport.clone(),
        Arc::new(LocalDirArtifactSource::new(src_dir.path())),
        pubkey,
        "0.9.0",
    );

    // 1. Default off & zero install calls when user has not opted in
    let initial = f.backend.get_server_monitor(&asset_id).unwrap();
    assert!(!initial.enabled);
    assert_eq!(initial.state, ProbeLifecycleState::Disabled);
    assert_eq!(transport.state.lock().unwrap().calls, 0);

    // 2. On-demand SSH snapshot works even when probe is disabled
    let snap = f.backend.read_server_ssh_snapshot(&asset_id).unwrap();
    assert_eq!(snap.source, "ssh-snapshot");
    assert_eq!(snap.cpu_cores, 2);

    // 3. Install closed loop: Running only after readback succeeds, zero Skill recompilation
    let installed = f
        .backend
        .install_server_monitor(InstallMonitorRequest {
            asset_id: asset_id.clone(),
            service_preference: ProbeServicePreference::SystemPreferred,
            retention_days: Some(30),
            budget_mib: Some(128),
        })
        .unwrap();
    assert_eq!(installed.status.state, ProbeLifecycleState::Running);
    assert_eq!(installed.status.service_scope, ProbeServiceScope::System);
    assert_eq!(installed.status.persistence, ProbePersistenceStatus::Guaranteed);
    assert_eq!(installed.status.installed_version.as_deref(), Some("0.9.0"));
    assert_eq!(installed.status.capabilities.as_ref().unwrap().listening_sockets, 0);
    assert!(!installed.status.capabilities.as_ref().unwrap().has_docker_socket_access);
    assert!(
        f.backend
            .paths
            .probe_cache_dir()
            .join("0.9.0/x86_64/.cloudlink.json")
            .is_file()
    );

    // Activity logged under ActivityKind::Monitor
    let activities = f
        .backend
        .list_activity(ActivityQuery {
            before: None,
            limit: 20,
            kinds: Some(vec![ActivityKind::Monitor]),
            asset_id: Some(asset_id.clone()),
        })
        .unwrap();
    assert!(
        activities
            .iter()
            .any(|a| a.message_id == ActivityMessageId::MonitorInstalled && a.ok)
    );

    // 4. Upgrade health check failure triggers automatic rollback while keeping old version running
    {
        let mut st = transport.state.lock().unwrap();
        st.activate_exit = 46;
        st.activate_stderr = "CLOUDLINK_ERR=HEALTH_FAILED_ROLLED_BACK".into();
    }
    let rb = f
        .backend
        .install_server_monitor(InstallMonitorRequest {
            asset_id: asset_id.clone(),
            service_preference: ProbeServicePreference::SystemPreferred,
            retention_days: Some(30),
            budget_mib: Some(128),
        })
        .unwrap();
    assert_eq!(rb.status.state, ProbeLifecycleState::Running);
    assert_eq!(rb.status.installed_version.as_deref(), Some("0.9.0"));
    assert!(rb.status.last_error.as_ref().unwrap().rolled_back);

    // 5. Verify fails over SSH -> marks Unverified (never silently claims Running)
    {
        let mut st = transport.state.lock().unwrap();
        st.activate_exit = 0;
        st.activate_stderr.clear();
        st.ssh_fail = true;
    }
    let unv = f.backend.verify_server_monitor(&asset_id).unwrap();
    assert_eq!(unv.status.state, ProbeLifecycleState::Unverified);
    transport.state.lock().unwrap().ssh_fail = false;

    // 6. Stop -> Uninstall keeping history -> Explicit history purge
    let stopped = f.backend.stop_server_monitor(&asset_id).unwrap();
    assert_eq!(stopped.status.state, ProbeLifecycleState::Stopped);
    assert!(f.backend.monitor_work().unwrap().0.is_empty());

    let kept = f
        .backend
        .uninstall_server_monitor(UninstallMonitorRequest {
            asset_id: asset_id.clone(),
            purge_history: false,
        })
        .unwrap();
    assert_eq!(kept.status.state, ProbeLifecycleState::Disabled);
    assert!(kept.status.history_preserved);

    {
        let mut st = transport.state.lock().unwrap();
        st.env_stdout = st.env_stdout.replace("SYS_INFO=0 0 0", "SYS_INFO=0 0 1");
    }
    let verified = f.backend.verify_server_monitor(&asset_id).unwrap();
    assert!(verified.status.history_preserved);
    assert_eq!(verified.status.service_scope, ProbeServiceScope::System);
    assert!(verified.status.installed_version.is_none());
    let purged = f.backend.purge_server_monitor_history(&asset_id).unwrap();
    assert_eq!(purged.status.state, ProbeLifecycleState::Disabled);
    assert!(!purged.status.history_preserved);

    // 7. Concurrent install on the same server is rejected with MonitorBusy
    let (tx, rx) = mpsc::channel();
    let barrier = Arc::new(Barrier::new(2));
    {
        let mut st = transport.state.lock().unwrap();
        st.entered = Some(tx);
        st.barrier = Some(Arc::clone(&barrier));
    }
    let backend_bg = Arc::clone(&f.backend);
    let aid_bg = asset_id.clone();
    let handle = std::thread::spawn(move || {
        backend_bg.install_server_monitor(InstallMonitorRequest {
            asset_id: aid_bg,
            service_preference: ProbeServicePreference::SystemPreferred,
            retention_days: Some(30),
            budget_mib: Some(128),
        })
    });
    rx.recv_timeout(Duration::from_secs(5))
        .expect("background install entered SSH transport");
    let concurrent_err = f
        .backend
        .install_server_monitor(InstallMonitorRequest {
            asset_id: asset_id.clone(),
            service_preference: ProbeServicePreference::SystemPreferred,
            retention_days: Some(30),
            budget_mib: Some(128),
        })
        .unwrap_err();
    assert_eq!(ipc_err_id(concurrent_err), IpcErrorId::MonitorBusy);
    barrier.wait();
    assert_eq!(
        handle.join().unwrap().unwrap().status.state,
        ProbeLifecycleState::Running
    );
}

fn prepare_dual_arch_signed_dir(version: &str) -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let signer = EphemeralMinisignKey::from_seed([23u8; 32], *b"P16ADUAL");
    let x64 = fake_elf(ProbeArch::X86_64, format!("probe-x64-{version}").as_bytes());
    let arm64 = fake_elf(ProbeArch::Arm64, format!("probe-arm64-{version}").as_bytes());
    let manifest = ProbeArtifactManifest {
        schema_version: 1,
        product: PROBE_ARTIFACT_KIND.into(),
        version: version.into(),
        protocol_version: PROBE_PROTOCOL_VERSION,
        built_at: "2026-12-20T06:00:00Z".into(),
        artifacts: vec![
            ProbeArtifactEntry {
                platform: "linux".into(),
                arch: ProbeArch::X86_64,
                filename: ProbeArch::X86_64.expected_filename().into(),
                sha256: sha256_hex(&x64),
                size: x64.len() as u64,
            },
            ProbeArtifactEntry {
                platform: "linux".into(),
                arch: ProbeArch::Arm64,
                filename: ProbeArch::Arm64.expected_filename().into(),
                sha256: sha256_hex(&arm64),
                size: arm64.len() as u64,
            },
        ],
    };
    let bytes = serde_json::to_vec_pretty(&manifest).unwrap();
    let sig = signer.sign_prehashed_b64_wrapped(&bytes, &format!("timestamp:1\tversion:{version}"));
    fs::write(dir.path().join("probe-manifest.json"), &bytes).unwrap();
    fs::write(dir.path().join("probe-manifest.json.sig"), &sig).unwrap();
    fs::write(dir.path().join(ProbeArch::X86_64.expected_filename()), &x64).unwrap();
    fs::write(dir.path().join(ProbeArch::Arm64.expected_filename()), &arm64).unwrap();
    (dir, signer.public_key_b64_wrapped())
}

#[test]
fn p16a_bundled_dual_arch_diagnostics_and_retry_reconciliation() {
    let f = Fixture::new();
    let saved = f.seed_ready_server();
    let asset_id = match saved {
        Asset::Vps(s) => s.id,
        _ => panic!("expected server"),
    };

    let (bundle_dir, pubkey) = prepare_dual_arch_signed_dir("0.10.0");

    // 1. ARM64 server installs from bundled local dir without network access (empty cache)
    let arm_transport = Arc::new(FakeProbeTransport::new("aarch64", "0.10.0"));
    f.backend.set_monitor_harness(
        arm_transport.clone(),
        Arc::new(LocalDirArtifactSource::new(bundle_dir.path())),
        pubkey.clone(),
        "0.10.0",
    );
    let arm_ok = f
        .backend
        .install_server_monitor(InstallMonitorRequest {
            asset_id: asset_id.clone(),
            service_preference: ProbeServicePreference::SystemPreferred,
            retention_days: Some(30),
            budget_mib: Some(128),
        })
        .unwrap();
    assert_eq!(arm_ok.status.state, ProbeLifecycleState::Running);
    assert_eq!(arm_ok.status.arch, Some(ProbeArch::Arm64));
    assert_eq!(arm_ok.status.installed_version.as_deref(), Some("0.10.0"));

    // 2. Tampered bundled binary is blocked BEFORE SSH transfer (only inspect-remote runs)
    let x64_transport = Arc::new(FakeProbeTransport::new("x86_64", "0.10.0"));
    let bad_bundle = tempfile::tempdir().unwrap();
    fs::copy(
        bundle_dir.path().join("probe-manifest.json"),
        bad_bundle.path().join("probe-manifest.json"),
    )
    .unwrap();
    fs::copy(
        bundle_dir.path().join("probe-manifest.json.sig"),
        bad_bundle.path().join("probe-manifest.json.sig"),
    )
    .unwrap();
    let mut bad_x64 = fs::read(bundle_dir.path().join(ProbeArch::X86_64.expected_filename())).unwrap();
    bad_x64[32] ^= 0xff;
    fs::write(bad_bundle.path().join(ProbeArch::X86_64.expected_filename()), &bad_x64).unwrap();

    // Reset monitor state to Disabled and clear cache before testing pre-transfer block
    f.backend
        .database()
        .unwrap()
        .put_server_monitor(&ServerMonitorStatus::disabled(&asset_id, crate::time::now_rfc3339()))
        .unwrap();
    let _ = fs::remove_dir_all(f.backend.paths.probe_cache_dir());
    f.backend.set_monitor_harness(
        x64_transport.clone(),
        Arc::new(LocalDirArtifactSource::new(bad_bundle.path())),
        pubkey.clone(),
        "0.10.0",
    );
    let blocked = f
        .backend
        .install_server_monitor(InstallMonitorRequest {
            asset_id: asset_id.clone(),
            service_preference: ProbeServicePreference::SystemPreferred,
            retention_days: Some(30),
            budget_mib: Some(128),
        })
        .unwrap();
    assert_eq!(blocked.status.state, ProbeLifecycleState::Failed);
    let err = blocked.status.last_error.as_ref().unwrap();
    assert_eq!(err.code, ProbeErrorCode::ArtifactChecksumMismatch);
    assert_eq!(err.step.as_deref(), Some("verify-artifact"));
    assert_eq!(err.retryable, Some(false));
    assert_eq!(
        x64_transport.state.lock().unwrap().calls,
        1,
        "must reject tampered artifact before SSH transfer"
    );

    // 3. Retry with valid bundled dir succeeds AND Activity Log retains BOTH prior failure & new success
    f.backend.set_monitor_harness(
        x64_transport.clone(),
        Arc::new(LocalDirArtifactSource::new(bundle_dir.path())),
        pubkey.clone(),
        "0.10.0",
    );
    let recovered = f
        .backend
        .install_server_monitor(InstallMonitorRequest {
            asset_id: asset_id.clone(),
            service_preference: ProbeServicePreference::SystemPreferred,
            retention_days: Some(30),
            budget_mib: Some(128),
        })
        .unwrap();
    assert_eq!(recovered.status.state, ProbeLifecycleState::Running);
    assert_eq!(recovered.status.arch, Some(ProbeArch::X86_64));

    let activities = f
        .backend
        .list_activity(ActivityQuery {
            before: None,
            limit: 20,
            kinds: Some(vec![ActivityKind::Monitor]),
            asset_id: Some(asset_id.clone()),
        })
        .unwrap();
    let failed_act = activities
        .iter()
        .find(|a| a.message_id == ActivityMessageId::MonitorInstallFailed && !a.ok)
        .expect("prior failed attempt preserved in activity log");
    let failed_params = failed_act.params.as_ref().unwrap();
    assert_eq!(failed_params.get("stage"), Some(&"verify-artifact".into()));
    assert_eq!(
        failed_params.get("errorCode"),
        Some(&"artifact-checksum-mismatch".into())
    );
    assert_eq!(failed_params.get("retryable"), Some(&"false".into()));
    assert!(failed_act.duration_ms.is_some());
    assert!(
        failed_act
            .detail
            .as_deref()
            .is_some_and(|d| d.contains("stage=verify-artifact") && d.contains("code=artifact-checksum-mismatch"))
    );
    assert!(
        activities
            .iter()
            .any(|a| a.message_id == ActivityMessageId::MonitorInstalled && a.ok && a.duration_ms.is_some())
    );

    // 4. Retry reconciliation: if previous attempt ended Unverified while remote already switched & is healthy,
    // retrying reconciles directly to Running without redundant binary transfer!
    let mut unverified = recovered.status.clone();
    unverified.state = ProbeLifecycleState::Unverified;
    unverified.installed_version = None;
    f.backend.database().unwrap().put_server_monitor(&unverified).unwrap();
    {
        let mut st = x64_transport.state.lock().unwrap();
        st.env_stdout = st
            .env_stdout
            .replace("SYS_INFO=0 0 0", "SYS_INFO=1 0 1")
            .replace("SYS_ACTIVE=0", "SYS_ACTIVE=1");
        st.calls = 0;
    }
    let reconciled = f
        .backend
        .install_server_monitor(InstallMonitorRequest {
            asset_id: asset_id.clone(),
            service_preference: ProbeServicePreference::SystemPreferred,
            retention_days: Some(30),
            budget_mib: Some(128),
        })
        .unwrap();
    assert_eq!(reconciled.status.state, ProbeLifecycleState::Running);
    assert_eq!(reconciled.status.installed_version.as_deref(), Some("0.10.0"));
    assert_eq!(
        x64_transport.state.lock().unwrap().calls,
        2,
        "only inspect-remote + verify-readback should run when remote already switched"
    );
    assert!(!reconciled.steps.iter().any(|s| s.step == "transfer-binary"));

    // 5. P16 review #12: With valid cache ALREADY populated for 0.10.0 x86_64, tampered bundled binary is still rejected before transfer
    f.backend
        .database()
        .unwrap()
        .put_server_monitor(&ServerMonitorStatus::disabled(&asset_id, crate::time::now_rfc3339()))
        .unwrap();
    {
        let mut st = x64_transport.state.lock().unwrap();
        st.env_stdout = st
            .env_stdout
            .replace("SYS_INFO=1 0 1", "SYS_INFO=0 0 0")
            .replace("SYS_ACTIVE=1", "SYS_ACTIVE=0");
        st.calls = 0;
    }
    f.backend.set_monitor_harness(
        x64_transport.clone(),
        Arc::new(LocalDirArtifactSource::new(bad_bundle.path())),
        pubkey.clone(),
        "0.10.0",
    );
    let cached_tamper = f
        .backend
        .install_server_monitor(InstallMonitorRequest {
            asset_id: asset_id.clone(),
            service_preference: ProbeServicePreference::SystemPreferred,
            retention_days: Some(30),
            budget_mib: Some(128),
        })
        .unwrap();
    assert_eq!(cached_tamper.status.state, ProbeLifecycleState::Failed);
    assert_eq!(
        cached_tamper.status.last_error.as_ref().unwrap().code,
        ProbeErrorCode::ArtifactChecksumMismatch
    );
    assert_eq!(
        x64_transport.state.lock().unwrap().calls,
        1,
        "valid cache must never bypass bundled binary integrity check"
    );

    // 6. P16 review #02: When monitor is Unverified and remote service is active but readback times out,
    // install must keep Unverified without retransferring, and log MonitorInstallUnverified
    f.backend.set_monitor_harness(
        x64_transport.clone(),
        Arc::new(LocalDirArtifactSource::new(bundle_dir.path())),
        pubkey,
        "0.10.0",
    );
    let mut unverified_timeout = recovered.status.clone();
    unverified_timeout.state = ProbeLifecycleState::Unverified;
    unverified_timeout.installed_version = None;
    f.backend
        .database()
        .unwrap()
        .put_server_monitor(&unverified_timeout)
        .unwrap();
    {
        let mut st = x64_transport.state.lock().unwrap();
        st.env_stdout = st
            .env_stdout
            .replace("SYS_INFO=0 0 0", "SYS_INFO=1 0 1")
            .replace("SYS_ACTIVE=0", "SYS_ACTIVE=1");
        st.snapshot_fail = Some(ProbeErrorCode::SshUnavailable);
        st.calls = 0;
    }
    let stayed_unverified = f
        .backend
        .install_server_monitor(InstallMonitorRequest {
            asset_id: asset_id.clone(),
            service_preference: ProbeServicePreference::SystemPreferred,
            retention_days: Some(30),
            budget_mib: Some(128),
        })
        .unwrap();
    assert_eq!(stayed_unverified.status.state, ProbeLifecycleState::Unverified);
    assert_eq!(
        stayed_unverified.status.last_error.as_ref().unwrap().code,
        ProbeErrorCode::SshUnavailable
    );
    assert!(
        !stayed_unverified.steps.iter().any(|s| s.step == "transfer-binary"),
        "uncertain readback must never fall through to retransfer"
    );
    let post_activities = f
        .backend
        .list_activity(ActivityQuery {
            before: None,
            limit: 10,
            kinds: Some(vec![ActivityKind::Monitor]),
            asset_id: Some(asset_id),
        })
        .unwrap();
    let unverified_act = post_activities
        .iter()
        .find(|a| a.message_id == ActivityMessageId::MonitorInstallUnverified)
        .expect("unverified outcome must be logged separately from install failure");
    assert!(!unverified_act.ok);
    assert!(
        unverified_act
            .detail
            .as_deref()
            .is_some_and(|d| d.contains("result=unverified")),
        "detail should record result=unverified: {:?}",
        unverified_act.detail
    );
}
