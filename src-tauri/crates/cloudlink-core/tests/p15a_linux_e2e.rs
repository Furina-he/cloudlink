//! Native Linux x86_64 / ARM64 isolated closed-loop E2E acceptance suite for P15a.
//! Run in `probe-artifacts.yml` on both `ubuntu-latest` (x86_64) and `ubuntu-24.04-arm` (ARM64):
//!   CLOUDLINK_TEST_PROBE_DIST=... CLOUDLINK_TEST_SSH_CONFIG=... CLOUDLINK_TEST_SSH_KNOWN_HOSTS=... \
//!   cargo test --locked --manifest-path src-tauri/Cargo.toml -p cloudlink-core --features testkit \
//!     --test p15a_linux_e2e -- --ignored --nocapture

#![cfg(target_os = "linux")]

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use cloudlink_core::monitor::cache::{LocalDirArtifactSource, ProbeArtifactCache};
use cloudlink_core::monitor::lifecycle::{
    ProbeSshTransport, RemoteExecOutput, RemoteSshTarget, SystemSshTransport, build_stage_transfer_command,
    install_or_upgrade_probe, read_on_demand_ssh_snapshot, stop_remote_probe, uninstall_remote_probe,
    verify_remote_probe,
};
use cloudlink_core::monitor::verify::test_signer::EphemeralMinisignKey;
use cloudlink_core::monitor::verify::{select_artifact, sha256_hex, verify_artifact_bytes, verify_signed_manifest};
use cloudlink_core::monitor_contract::{
    PROBE_ARTIFACT_KIND, PROBE_PROTOCOL_VERSION, ProbeArch, ProbeArtifactEntry, ProbeArtifactManifest, ProbeErrorCode,
    ProbeLifecycleState, ProbePersistenceStatus, ProbeServicePreference, ProbeServiceScope,
};

fn current_linux_arch() -> ProbeArch {
    #[cfg(target_arch = "aarch64")]
    {
        ProbeArch::Arm64
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        ProbeArch::X86_64
    }
}

fn env_path(key: &str) -> PathBuf {
    PathBuf::from(std::env::var(key).unwrap_or_else(|_| panic!("missing env {key}")))
}

fn ssh_target(alias: &str) -> RemoteSshTarget {
    RemoteSshTarget {
        asset_id: format!("srv_{alias}"),
        alias: alias.to_string(),
        command_factory: None,
        ssh_exe: PathBuf::from("ssh"),
        ssh_config: Some(env_path("CLOUDLINK_TEST_SSH_CONFIG")),
        known_hosts: Some(env_path("CLOUDLINK_TEST_SSH_KNOWN_HOSTS")),
        extra_args: Vec::new(),
    }
}

/// Fail one activation call after the file swap. All rollback calls still use the real systemd manager.
struct FailActivation(&'static str);

impl ProbeSshTransport for FailActivation {
    fn run_remote(
        &self,
        target: &RemoteSshTarget,
        command: &str,
        input: &[u8],
        timeout: Duration,
    ) -> Result<RemoteExecOutput, ProbeErrorCode> {
        if command == "sh -s"
            && let Ok(script) = std::str::from_utf8(input)
            && let Some((setup, activation)) = script.split_once("trap rollback EXIT")
        {
            let call = format!("\nctl {}", self.0);
            assert!(activation.contains(&call));
            let failed = activation.replacen(&call, "\nfalse", 1);
            let script = format!("{setup}trap rollback EXIT{failed}");
            return SystemSshTransport.run_remote(target, command, script.as_bytes(), timeout);
        }
        SystemSshTransport.run_remote(target, command, input, timeout)
    }
}

#[test]
#[ignore = "Requires disposable Linux runner with ephemeral sshd, systemd, and compiled cloudlink-probe"]
fn p15a_full_dual_arch_build_install_readback_and_lifecycle_e2e() {
    let dist_dir = env_path("CLOUDLINK_TEST_PROBE_DIST");
    let broken_bin_path = env_path("CLOUDLINK_TEST_BROKEN_PROBE");
    let version = std::env::var("CLOUDLINK_TEST_PROBE_VERSION").unwrap_or_else(|_| "0.9.0".into());
    let arch = current_linux_arch();
    let other_arch = match arch {
        ProbeArch::X86_64 => ProbeArch::Arm64,
        ProbeArch::Arm64 => ProbeArch::X86_64,
    };

    let pubkey = fs::read_to_string(dist_dir.join("ephemeral.pub"))
        .expect("read ephemeral.pub")
        .trim()
        .to_string();
    let manifest_bytes = fs::read(dist_dir.join("probe-manifest.json")).expect("read manifest");
    let sig_raw = fs::read_to_string(dist_dir.join("probe-manifest.json.sig")).expect("read sig");
    let bin_bytes = fs::read(dist_dir.join(arch.expected_filename())).expect("read compiled probe binary");

    // 1. Cryptographic signature, version, arch, checksum & cache corruption rejection paths
    let manifest = verify_signed_manifest(&manifest_bytes, &sig_raw, &pubkey, Some(&version))
        .expect("valid ephemeral manifest signature");
    let entry = select_artifact(&manifest, arch).expect("matching arch entry");
    verify_artifact_bytes(&bin_bytes, entry, arch).expect("real ELF binary passes sha256 + ELF e_machine");

    assert_eq!(
        verify_signed_manifest(&manifest_bytes, "", &pubkey, Some(&version)),
        Err(ProbeErrorCode::SignatureMissing)
    );
    let wrong_key = EphemeralMinisignKey::from_seed([0x42; 32], *b"WRONGKEY");
    assert_eq!(
        verify_signed_manifest(
            &manifest_bytes,
            &sig_raw,
            &wrong_key.public_key_b64_wrapped(),
            Some(&version)
        ),
        Err(ProbeErrorCode::SignatureInvalid)
    );
    assert_eq!(
        verify_signed_manifest(&manifest_bytes, &sig_raw, &pubkey, Some("9.9.9")),
        Err(ProbeErrorCode::VersionMismatch)
    );
    assert_eq!(
        verify_artifact_bytes(&bin_bytes, entry, other_arch),
        Err(ProbeErrorCode::ArchMismatch)
    );
    let mut damaged = bin_bytes.clone();
    let mid = damaged.len() / 2;
    damaged[mid] ^= 0xff;
    assert_eq!(
        verify_artifact_bytes(&damaged, entry, arch),
        Err(ProbeErrorCode::ArtifactChecksumMismatch)
    );

    // Cache verification + corrupted cache detection
    let cache_root = tempfile::tempdir().expect("cache tempdir");
    let cache = ProbeArtifactCache::with_pubkey(cache_root.path().join("probe-cache"), pubkey.clone());
    let source = LocalDirArtifactSource::new(&dist_dir);
    let cached = cache
        .resolve_verified(&source, &version, arch, false)
        .expect("cache verified binary");
    let mut corrupt_cache = fs::read(&cached.cache_path).unwrap();
    corrupt_cache[0] ^= 0x55;
    fs::write(&cached.cache_path, &corrupt_cache).unwrap();
    assert_eq!(
        cache.load_verified_cached(&version, arch).unwrap_err(),
        ProbeErrorCode::CacheCorrupted
    );
    // Recover corrupted cache cleanly
    cache
        .resolve_verified(&source, &version, arch, true)
        .expect("recover corrupted cache");

    let transport = SystemSshTransport;
    let sudo_target = ssh_target("clsudo");
    let nosudo_target = ssh_target("cluser");

    // 2. On-demand SSH snapshot works with zero probe installed
    let ssh_snap = read_on_demand_ssh_snapshot(&transport, &sudo_target).expect("on-demand SSH snapshot");
    assert_eq!(ssh_snap.source, "ssh-snapshot");
    assert!(ssh_snap.mem_total_bytes > 0);

    // 3. Truncated transfer over real SSH is rejected before execution or activation
    let stage_cmd = build_stage_transfer_command(entry.size, &entry.sha256).unwrap();
    let truncated = &bin_bytes[..bin_bytes.len() / 2];
    let trunc_out = transport
        .run_remote(&sudo_target, &stage_cmd, truncated, Duration::from_secs(30))
        .expect("run truncated transfer");
    assert_eq!(trunc_out.exit_code, 41);
    assert!(String::from_utf8_lossy(&trunc_out.stderr).contains("TRANSFER_TRUNCATED"));

    // 4. Existing unmanaged file collision is refused without overwriting
    let _ = Command::new("sudo")
        .args([
            "sh",
            "-c",
            "mkdir -p /opt/cloudlink-probe/bin && echo unmanaged > /opt/cloudlink-probe/bin/cloudlink-probe",
        ])
        .status();
    let conflict = install_or_upgrade_probe(
        &transport,
        &sudo_target,
        &cache,
        &source,
        &version,
        ProbeServicePreference::SystemOnly,
        30,
        128,
        None,
    );
    assert_eq!(conflict.status.state, ProbeLifecycleState::Failed);
    assert_eq!(
        conflict.status.last_error.as_ref().unwrap().code,
        ProbeErrorCode::UnmanagedConflict
    );
    assert_eq!(
        fs::read_to_string("/opt/cloudlink-probe/bin/cloudlink-probe")
            .unwrap()
            .trim(),
        "unmanaged"
    );
    assert!(
        Command::new("sudo")
            .args(["rm", "--", "/opt/cloudlink-probe/bin/cloudlink-probe"])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("sudo")
            .args(["rmdir", "/opt/cloudlink-probe/bin", "/opt/cloudlink-probe"])
            .status()
            .unwrap()
            .success()
    );

    // Directories without a binary must never be adopted, even when the data path alone exists.
    for dir in ["/opt/cloudlink-probe", "/var/lib/cloudlink-probe"] {
        let sentinel = format!("{dir}/keep");
        assert!(Command::new("sudo").args(["mkdir", dir]).status().unwrap().success());
        assert!(
            Command::new("sudo")
                .args(["touch", &sentinel])
                .status()
                .unwrap()
                .success()
        );
        let conflict = install_or_upgrade_probe(
            &transport,
            &sudo_target,
            &cache,
            &source,
            &version,
            ProbeServicePreference::SystemOnly,
            30,
            128,
            None,
        );
        assert_eq!(
            conflict.status.last_error.unwrap().code,
            ProbeErrorCode::UnmanagedConflict
        );
        assert!(std::path::Path::new(&sentinel).exists());
        assert!(Command::new("sudo").args(["rm", &sentinel]).status().unwrap().success());
        assert!(Command::new("sudo").args(["rmdir", dir]).status().unwrap().success());
    }

    // 5. Permission denied for non-sudo SSH account under SystemOnly
    let denied = install_or_upgrade_probe(
        &transport,
        &nosudo_target,
        &cache,
        &source,
        &version,
        ProbeServicePreference::SystemOnly,
        30,
        128,
        None,
    );
    assert_eq!(denied.status.state, ProbeLifecycleState::Failed);
    assert_eq!(
        denied.status.last_error.as_ref().unwrap().code,
        ProbeErrorCode::PermissionDenied
    );

    // 6. Full system-level install -> low-privilege execution -> zero listeners -> local SQLite -> SSH readback
    let installed = install_or_upgrade_probe(
        &transport,
        &sudo_target,
        &cache,
        &source,
        &version,
        ProbeServicePreference::SystemOnly,
        30,
        128,
        None,
    );
    assert_eq!(
        installed.status.state,
        ProbeLifecycleState::Running,
        "install failed: {:?} steps={:?}",
        installed.status.last_error,
        installed.steps
    );
    assert_eq!(installed.status.service_scope, ProbeServiceScope::System);
    assert_eq!(installed.status.persistence, ProbePersistenceStatus::Guaranteed);
    assert_eq!(installed.status.installed_version.as_deref(), Some(version.as_str()));
    assert_eq!(installed.status.arch, Some(arch));
    let caps = installed.status.capabilities.as_ref().expect("capabilities");
    assert_eq!(caps.running_user, "cloudlink-probe");
    assert_ne!(caps.running_uid, 0);
    assert_eq!(caps.listening_sockets, 0);
    assert!(!caps.has_docker_socket_access);
    let first_sample = installed.status.last_sample.as_ref().expect("real host sample");
    assert_eq!(first_sample.source, "probe");
    assert!(first_sample.mem_total_bytes > 0);
    assert!(first_sample.cpu_cores >= 1);

    // 7. Idempotent repeat install succeeds cleanly
    let repeat = install_or_upgrade_probe(
        &transport,
        &sudo_target,
        &cache,
        &source,
        &version,
        ProbeServicePreference::SystemOnly,
        30,
        128,
        Some(&installed.status),
    );
    assert_eq!(repeat.status.state, ProbeLifecycleState::Running);

    // A changed unit must be restored even if the failure precedes health polling.
    let unit = "/etc/systemd/system/cloudlink-probe.service";
    let prior = fs::read(unit).unwrap();
    for step in ["daemon-reload", "enable", "restart"] {
        let failure = install_or_upgrade_probe(
            &FailActivation(step),
            &sudo_target,
            &cache,
            &source,
            &version,
            ProbeServicePreference::SystemOnly,
            14,
            64,
            Some(&repeat.status),
        );
        assert_eq!(
            failure.status.last_error.unwrap().code,
            ProbeErrorCode::RollbackSucceeded,
            "{step}"
        );
        assert_eq!(failure.status.retention_days, repeat.status.retention_days);
        assert_eq!(fs::read(unit).unwrap(), prior);
        let restored = verify_remote_probe(&transport, &sudo_target, &repeat.status);
        assert_eq!(restored.status.state, ProbeLifecycleState::Running);
        assert_eq!(restored.status.source_db_id, repeat.status.source_db_id);
    }

    // 8. Upgrade to a broken binary triggers health-check failure + automatic rollback preserving old version & data
    let broken_bytes = fs::read(&broken_bin_path).expect("read broken probe binary");
    let broken_dir = tempfile::tempdir().expect("broken dir");
    let rb_signer = EphemeralMinisignKey::from_seed([0x77; 32], *b"RBKEY001");
    let broken_version = "0.9.1-broken";
    let broken_manifest = ProbeArtifactManifest {
        schema_version: 1,
        product: PROBE_ARTIFACT_KIND.into(),
        version: broken_version.into(),
        protocol_version: PROBE_PROTOCOL_VERSION,
        built_at: "2026-12-19T06:00:00Z".into(),
        artifacts: vec![ProbeArtifactEntry {
            platform: "linux".into(),
            arch,
            filename: arch.expected_filename().into(),
            sha256: sha256_hex(&broken_bytes),
            size: broken_bytes.len() as u64,
        }],
    };
    let bm_bytes = serde_json::to_vec_pretty(&broken_manifest).unwrap();
    let bm_sig = rb_signer.sign_prehashed_b64_wrapped(&bm_bytes, &format!("timestamp:1\tversion:{broken_version}"));
    fs::write(broken_dir.path().join("probe-manifest.json"), &bm_bytes).unwrap();
    fs::write(broken_dir.path().join("probe-manifest.json.sig"), &bm_sig).unwrap();
    fs::write(broken_dir.path().join(arch.expected_filename()), &broken_bytes).unwrap();
    let rb_cache =
        ProbeArtifactCache::with_pubkey(cache_root.path().join("rb-cache"), rb_signer.public_key_b64_wrapped());
    let rb_source = LocalDirArtifactSource::new(broken_dir.path());
    let rb_res = install_or_upgrade_probe(
        &transport,
        &sudo_target,
        &rb_cache,
        &rb_source,
        broken_version,
        ProbeServicePreference::SystemOnly,
        30,
        128,
        Some(&repeat.status),
    );
    assert_eq!(rb_res.status.state, ProbeLifecycleState::Running);
    assert_eq!(rb_res.status.installed_version.as_deref(), Some(version.as_str()));
    assert_eq!(
        rb_res.status.last_error.as_ref().unwrap().code,
        ProbeErrorCode::RollbackSucceeded
    );
    assert!(rb_res.status.last_error.as_ref().unwrap().rolled_back);

    // Verify rolled-back old service is active and old data is readable over SSH
    let verified_after_rb = verify_remote_probe(&transport, &sudo_target, &rb_res.status);
    assert_eq!(verified_after_rb.status.state, ProbeLifecycleState::Running);
    assert_eq!(
        verified_after_rb.status.installed_version.as_deref(),
        Some(version.as_str())
    );
    assert!(verified_after_rb.status.last_sample.is_some());

    // 8b. Service restart recovery (simulated daemon crash/restart -> systemd recovers cleanly & data stays readable)
    let restart_status = Command::new("sudo")
        .args(["systemctl", "restart", "cloudlink-probe.service"])
        .status()
        .expect("systemctl restart");
    assert!(
        restart_status.success(),
        "systemctl restart cloudlink-probe.service failed"
    );
    std::thread::sleep(Duration::from_secs(1));
    let after_restart = verify_remote_probe(&transport, &sudo_target, &verified_after_rb.status);
    assert_eq!(after_restart.status.state, ProbeLifecycleState::Running);
    assert!(after_restart.status.last_sample.is_some());

    // 8c. Unreachable remote during verify transitions state to Unverified (never silently fakes Running)
    let unreachable_target = RemoteSshTarget {
        asset_id: sudo_target.asset_id.clone(),
        alias: "nonexistent-alias-p15a".into(),
        command_factory: None,
        ssh_exe: PathBuf::from("ssh"),
        ssh_config: sudo_target.ssh_config.clone(),
        known_hosts: sudo_target.known_hosts.clone(),
        extra_args: vec!["-o".into(), "ConnectTimeout=2".into()],
    };
    let unverified = verify_remote_probe(&transport, &unreachable_target, &after_restart.status);
    assert_eq!(unverified.status.state, ProbeLifecycleState::Unverified);

    // 9. Explicit stop -> service inactive -> verify sees Stopped -> restart restores Running
    let mut different_host = after_restart.status.clone();
    different_host.host_fingerprint = Some("0".repeat(64));
    let refused = stop_remote_probe(&transport, &sudo_target, &different_host);
    assert_eq!(
        refused.status.last_error.unwrap().code,
        ProbeErrorCode::ServerIdentityMismatch
    );
    assert_eq!(
        verify_remote_probe(&transport, &sudo_target, &after_restart.status)
            .status
            .state,
        ProbeLifecycleState::Running
    );
    let stopped = stop_remote_probe(&transport, &sudo_target, &after_restart.status);
    assert_eq!(stopped.status.state, ProbeLifecycleState::Stopped);
    let verified_stopped = verify_remote_probe(&transport, &sudo_target, &stopped.status);
    assert_eq!(verified_stopped.status.state, ProbeLifecycleState::Stopped);

    let resumed = install_or_upgrade_probe(
        &transport,
        &sudo_target,
        &cache,
        &source,
        &version,
        ProbeServicePreference::SystemOnly,
        30,
        128,
        Some(&verified_stopped.status),
    );
    assert_eq!(resumed.status.state, ProbeLifecycleState::Running);

    // 10. Uninstall keeping history -> DB persists; Explicit purge -> DB removed
    assert!(
        Command::new("sudo")
            .args(["touch", "/opt/cloudlink-probe/keep"])
            .status()
            .unwrap()
            .success()
    );
    let uninstalled = uninstall_remote_probe(&transport, &sudo_target, &resumed.status, false);
    assert!(std::path::Path::new("/opt/cloudlink-probe/keep").exists());
    assert!(
        Command::new("sudo")
            .args(["rm", "/opt/cloudlink-probe/keep"])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("sudo")
            .args(["rmdir", "/opt/cloudlink-probe"])
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(uninstalled.status.state, ProbeLifecycleState::Disabled);
    assert!(uninstalled.status.history_preserved);
    assert!(
        Command::new("sudo")
            .args(["test", "-f", "/var/lib/cloudlink-probe/probe.db"])
            .status()
            .unwrap()
            .success(),
        "probe.db must remain after uninstall with purge_history=false"
    );

    let purged = uninstall_remote_probe(&transport, &sudo_target, &uninstalled.status, true);
    assert_eq!(purged.status.state, ProbeLifecycleState::Disabled);
    assert!(!purged.status.history_preserved);
    assert!(
        !Command::new("sudo")
            .args(["test", "-e", "/var/lib/cloudlink-probe"])
            .status()
            .unwrap()
            .success(),
        "/var/lib/cloudlink-probe must be deleted after explicit purge"
    );

    // 11. User-level service lifecycle (non-sudo account `cluser`) with linger enabled
    // Enable linger for cluser on the disposable runner and ensure user@<uid>.service is active
    // so systemd --user manager is ready and survives SSH session exit.
    let cluser_uid = String::from_utf8_lossy(
        &Command::new("id")
            .args(["-u", "cluser"])
            .output()
            .expect("id -u cluser")
            .stdout,
    )
    .trim()
    .to_string();
    let linger_ok = Command::new("sudo")
        .args(["loginctl", "enable-linger", "cluser"])
        .status()
        .is_ok_and(|s| s.success());
    if linger_ok && !cluser_uid.is_empty() {
        let _ = Command::new("sudo")
            .args(["systemctl", "start", &format!("user@{cluser_uid}.service")])
            .status();
        let runtime_sock = PathBuf::from(format!("/run/user/{cluser_uid}/systemd/private"));
        let bus_sock = PathBuf::from(format!("/run/user/{cluser_uid}/bus"));
        for _ in 0..20 {
            if runtime_sock.exists() && bus_sock.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        let unowned = transport
            .run_remote(
                &nosudo_target,
                "sh -s",
                br#"set -eu
base="$HOME/.local/share/cloudlink-probe"
mkdir -p "$HOME/.local/share"
mkdir "$base"
printf keep > "$base/sentinel"
"#,
                Duration::from_secs(10),
            )
            .unwrap();
        assert_eq!(unowned.exit_code, 0);
        let refused = install_or_upgrade_probe(
            &transport,
            &nosudo_target,
            &cache,
            &source,
            &version,
            ProbeServicePreference::UserOnly,
            30,
            128,
            None,
        );
        assert_eq!(
            refused.status.last_error.unwrap().code,
            ProbeErrorCode::UnmanagedConflict
        );
        let untouched = transport
            .run_remote(
                &nosudo_target,
                "sh -s",
                br#"set -eu
base="$HOME/.local/share/cloudlink-probe"
[ "$(cat "$base/sentinel")" = keep ]
rm -- "$base/sentinel"
rmdir "$base"
"#,
                Duration::from_secs(10),
            )
            .unwrap();
        assert_eq!(untouched.exit_code, 0);
        let user_install = install_or_upgrade_probe(
            &transport,
            &nosudo_target,
            &cache,
            &source,
            &version,
            ProbeServicePreference::UserOnly,
            30,
            128,
            None,
        );
        assert_eq!(
            user_install.status.state,
            ProbeLifecycleState::Running,
            "user service install failed: {:?} steps={:?}",
            user_install.status.last_error,
            user_install.steps
        );
        assert_eq!(user_install.status.service_scope, ProbeServiceScope::User);
        assert_eq!(user_install.status.persistence, ProbePersistenceStatus::LingerEnabled);
        assert_eq!(user_install.status.capabilities.as_ref().unwrap().listening_sockets, 0);

        // Fresh SSH session after previous SSH exited verifies service stayed alive!
        let user_verified = verify_remote_probe(&transport, &nosudo_target, &user_install.status);
        assert_eq!(user_verified.status.state, ProbeLifecycleState::Running);
        assert!(user_verified.status.last_sample.is_some());

        let failure = install_or_upgrade_probe(
            &FailActivation("restart"),
            &nosudo_target,
            &cache,
            &source,
            &version,
            ProbeServicePreference::UserOnly,
            14,
            64,
            Some(&user_verified.status),
        );
        assert_eq!(
            failure.status.last_error.unwrap().code,
            ProbeErrorCode::RollbackSucceeded
        );
        assert_eq!(
            verify_remote_probe(&transport, &nosudo_target, &user_verified.status)
                .status
                .state,
            ProbeLifecycleState::Running
        );
        let user_uninstalled = uninstall_remote_probe(&transport, &nosudo_target, &user_verified.status, false);
        assert_eq!(user_uninstalled.status.state, ProbeLifecycleState::Disabled);
        assert!(user_uninstalled.status.history_preserved);

        let user_purged = uninstall_remote_probe(&transport, &nosudo_target, &user_uninstalled.status, true);
        assert_eq!(user_purged.status.state, ProbeLifecycleState::Disabled);
        assert!(!user_purged.status.history_preserved);
    }
}

#[allow(dead_code)]
fn _assert_transport_type(_: &RemoteExecOutput) {}
