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
