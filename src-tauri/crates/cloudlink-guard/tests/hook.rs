use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use guard_rules::runtime;
use serde_json::{Value, json};

struct Fixture {
    root: PathBuf,
    exe: PathBuf,
    runtime: Option<guard_rules::runtime::RuntimeOwner>,
}

impl Fixture {
    fn new() -> Self {
        let suffix = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir()
            .join(format!("cloudlink-guard-{}-{suffix}", std::process::id()))
            .join("含空格 guard data");
        fs::create_dir_all(root.join("bin")).unwrap();
        fs::create_dir_all(root.join("guard")).unwrap();
        let exe = root.join("bin").join(if cfg!(windows) {
            "cloudlink-guard.exe"
        } else {
            "cloudlink-guard"
        });
        fs::copy(env!("CARGO_BIN_EXE_cloudlink-guard"), &exe).unwrap();
        fs::write(
            root.join(".cloudlink.json"),
            b"{\"managedBy\":\"cloudlink\",\"kind\":\"data\"}",
        )
        .unwrap();
        fs::write(
            root.join("guard/.cloudlink.json"),
            b"{\"managedBy\":\"cloudlink\",\"kind\":\"guard\",\"policyOwned\":true}",
        )
        .unwrap();
        let runtime = guard_rules::runtime::RuntimeOwner::start(&root, "hook-test").unwrap();
        runtime.publish("active").unwrap();
        fs::create_dir(root.join("routes")).unwrap();
        let fixture = Self {
            root,
            exe,
            runtime: Some(runtime),
        };
        fixture.policy(json!({"version":1,"resources":[{"id":"ast-test","kind":"vps","handle":"test-vps","mode":"confirm-changes","envIds":["windows","wsl:Fixture"],"hosts":[],"criticalServices":[]}]}));
        fixture
    }

    fn policy(&self, mut value: Value) {
        if value.is_object() {
            value["managedBy"] = "cloudlink".into();
            value["kind"] = "guard-policy".into();
            value["runtimePid"] = std::process::id().into();
        }
        let bytes = serde_json::to_vec(&value).unwrap();
        fs::write(self.root.join("guard/policy.json"), &bytes).unwrap();
        if !guard_rules::policy_valid(&value) {
            return;
        }
        let dir = self.root.join("routes");
        let config = dir.join("fixture.conf");
        let hash = runtime::digest(b"fixture");
        fs::write(&config, b"fixture").unwrap();
        let mut policy = value["resources"][0].clone();
        policy["envId"] = "windows".into();
        policy["protectedPaths"] = json!(["runtime.json", "policy.json", "routes"]);
        policy["runtimePid"] = value["runtimePid"].clone();
        let route = json!({"policy":policy,"enabled":true,"kind":"vps","assetId":"ast-test","envId":"windows","mode":policy["mode"],"handle":"test-vps","alias":"test-vps","sshPath":self.exe,"configPath":config,"configHash":hash});
        let manifest = json!({"managedBy":"cloudlink","kind":"execution-routes","version":runtime::VERSION,"installationId":runtime::installation_id(&self.root).unwrap(),"revision":1,"isolated":true,"userHome":self.root,"allowedRoots":[self.root],"policyHash":runtime::digest(&bytes),"resources":[route]});
        fs::write(dir.join(".cloudlink.json"),serde_json::to_vec(&json!({"managedBy":"cloudlink","kind":"execution-routes","manifestOwned":true,"manifestHash":runtime::digest(&serde_json::to_vec(&manifest).unwrap()),"files":{"fixture.conf":hash}})).unwrap()).unwrap();
        fs::write(dir.join("manifest.json"), serde_json::to_vec(&manifest).unwrap()).unwrap();
    }

    fn run(&self, input: &[u8], args: &[&str]) -> Output {
        let mut child = Command::new(&self.exe)
            .args(args)
            .env("HOME", self.root.join("unused-home"))
            .env("USERPROFILE", self.root.join("unused-profile"))
            .env("APPDATA", self.root.join("unused-appdata"))
            .env("CLOUDLINK_HOME", self.root.join("deliberately-wrong-root"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if let Some(mut stdin) = child.stdin.take() {
            // Missing policy/self-test intentionally need not consume stdin.
            let _ = stdin.write_all(input);
        }
        child.wait_with_output().unwrap()
    }

    fn bash(&self, command: &str) -> Output {
        self.run(&serde_json::to_vec(&json!({"hook_event_name":"PreToolUse","tool_name":"Bash","session_id":"fixture-session","cwd":"/fixture/project","tool_input":{"command":command}})).unwrap(), &["--env", "windows"])
    }

    fn records(&self) -> Vec<Value> {
        let directory = self.root.join("guard/log");
        if !directory.exists() {
            return Vec::new();
        }
        fs::read_dir(directory)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.path().extension().is_some_and(|e| e == "jsonl"))
            .flat_map(|e| {
                fs::read_to_string(e.path())
                    .unwrap()
                    .lines()
                    .map(|line| serde_json::from_str(line).unwrap())
                    .collect::<Vec<Value>>()
            })
            .collect()
    }
}

fn no_links(path: &Path) -> bool {
    let metadata = fs::symlink_metadata(path).unwrap();
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !metadata.file_type().is_symlink()
        && (!metadata.is_dir() || fs::read_dir(path).unwrap().all(|e| no_links(&e.unwrap().path())))
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let parent = self.root.parent().unwrap();
        let temporary = fs::canonicalize(std::env::temp_dir()).unwrap();
        let resolved = fs::canonicalize(parent).unwrap();
        assert!(resolved.starts_with(&temporary) && resolved != temporary);
        assert!(no_links(parent));
        guard_rules::runtime::read_owned_json(
            &self.root.join(".cloudlink.json"),
            "data",
            guard_rules::runtime::MAX_RUNTIME,
        )
        .unwrap();
        fs::remove_dir_all(parent).unwrap();
    }
}

#[test]
fn a_shell_cannot_impersonate_the_interactive_consent_host() {
    let fixture = Fixture::new();
    let result = fixture.run(
        br#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"clientInfo":{"name":"claude-code"}}}"#,
        &["consent-stdio"],
    );
    assert_eq!(result.status.code(), Some(125));
    assert!(fixture.records().is_empty());
}

#[test]
fn stopped_hooks_still_check_and_a_damaged_record_never_means_exit() {
    let mut fixture = Fixture::new();
    fixture.runtime.take();
    let record = json!({"managedBy":"cloudlink","kind":"runtime","version":runtime::VERSION,
        "installationId":guard_rules::runtime::installation_id(&fixture.root).unwrap(),
        "epoch":"dead","pid":u32::MAX,"processCreated":"0","state":"stopped"});
    fs::write(fixture.root.join("runtime.json"), serde_json::to_vec(&record).unwrap()).unwrap();
    assert!(fixture.bash("ssh test-vps uptime").stdout.is_empty());
    assert!(!fixture.bash("ssh test-vps reboot").stdout.is_empty());
    for (entry, command, state) in [
        ("query", "cat .env", "denied"),
        ("auto", "reboot", "denied"),
        ("exec", "docker restart api", "paused"),
        ("danger", "reboot", "paused"),
    ] {
        let output = fixture.run(b"", &[entry, "--env", "windows", "--asset", "ast-test", "--", command]);
        assert_eq!(output.status.code(), Some(125));
        let result: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(result["state"], state, "{result}");
        assert_eq!(result["checked"], true);
    }
    let retired = fixture.run(
        b"",
        &["wait", "--env", "windows", &format!("req_old.{}", "f".repeat(64))],
    );
    assert_eq!(retired.status.code(), Some(125));
    fs::write(fixture.root.join("runtime.json"), b"{").unwrap();
    let output = fixture.bash("ssh test-vps uptime");
    let deny: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(deny["hookSpecificOutput"]["permissionDecision"], "deny");
}

#[test]
fn direct_calls_use_the_channel_and_an_owned_runner_is_not_rechecked() {
    let fixture = Fixture::new();
    fixture.policy(json!({"version":1,"resources":[{"id":"ast-test","kind":"vps","handle":"test-vps","mode":"auto-ops","envIds":["windows"],"hosts":[],"criticalServices":[]}]}));
    assert!(!fixture.bash("ssh test-vps reboot").stdout.is_empty());
    let change = format!(
        "'{}' danger --env windows --asset ast-test -- 'reboot'",
        fixture.exe.to_string_lossy().replace('\\', "/")
    );
    let ask: Value = serde_json::from_slice(&fixture.bash(&change).stdout).unwrap();
    assert_eq!(ask["hookSpecificOutput"]["permissionDecision"], "ask");
    let command = format!(
        "'{}' exec --env windows --asset ast-test -- 'cat .env'",
        fixture.exe.to_string_lossy().replace('\\', "/")
    );
    assert!(fixture.bash(&command).stdout.is_empty());
    assert_eq!(fixture.records().len(), 1);
}

#[test]
fn status_reports_no_capability_or_endpoint_to_the_terminal() {
    let fixture = Fixture::new();
    let output = fixture.run(b"", &["status"]);
    assert!(output.status.success());
    let status: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(status["state"], "active");
    assert!(status.get("capability").is_none() && status.get("endpoint").is_none());
}

#[test]
fn denied_json_is_a_real_hook_response_and_operation_is_redacted() {
    let fixture = Fixture::new();
    let output = fixture.bash("ssh test-vps 'echo password=fixture-private > .env'");
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let deny: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(deny["hookSpecificOutput"]["hookEventName"], "PreToolUse");
    assert_eq!(deny["hookSpecificOutput"]["permissionDecision"], "deny");
    assert!(!String::from_utf8_lossy(&output.stdout).contains("fixture-private"));
    let records = fixture.records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["assetId"], "ast-test");
    assert_eq!(records[0]["decision"], "denied");
    assert_eq!(records[0]["reasonId"], "credential-read");
    assert!(!records[0].to_string().contains("fixture-private"));
    assert!(records[0]["command"].as_str().unwrap().contains("[已隐藏]"));
    assert!(!fixture.root.join("deliberately-wrong-root").exists());
}

#[test]
fn direct_queries_defer_to_the_host_and_keep_the_actual_hook_caller() {
    let fixture = Fixture::new();
    let output = fixture.bash("ssh test-vps uptime");
    assert!(output.status.success() && output.stdout.is_empty() && output.stderr.is_empty());
    let records = fixture.records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["decision"], "allowed");
    assert_eq!(records[0]["source"], "hook");
    assert_eq!(records[0]["caller"], json!({"agent":"claude-code","provenance":"hook"}));
    assert_eq!(records[0]["sessionId"], "fixture-session");
}

#[test]
fn malformed_or_unrelated_input_is_silent_with_a_healthy_policy() {
    let fixture = Fixture::new();
    for input in [
        b"not-json".as_slice(),
        b"{\"tool_name\":\"Read\",\"tool_input\":{\"command\":\"ssh test-vps reboot\"}}",
        b"{\"tool_name\":\"Bash\",\"tool_input\":{\"command\":42}}",
    ] {
        let output = fixture.run(input, &["--env", "windows"]);
        assert!(output.status.success() && output.stdout.is_empty() && output.stderr.is_empty());
    }
    assert!(fixture.bash("git status").stdout.is_empty());
    assert!(fixture.records().is_empty());
}

#[test]
fn invalid_policy_never_bypasses_a_running_or_damaged_runtime() {
    let fixture = Fixture::new();
    fixture.policy(Value::Null);
    let assert_blocked = || {
        let output = fixture.bash("ssh test-vps uptime");
        let denied: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(denied["hookSpecificOutput"]["permissionDecision"], "deny");
    };
    assert_blocked();
    guard_rules::runtime::read_owned_json(
        &fixture.root.join("guard/.cloudlink.json"),
        "guard",
        guard_rules::runtime::MAX_RUNTIME,
    )
    .unwrap();
    assert!(no_links(&fixture.root.join("guard")));
    fs::remove_file(fixture.root.join("guard/policy.json")).unwrap();
    assert_blocked();
    guard_rules::runtime::read_owned_json(
        &fixture.root.join("runtime.json"),
        "runtime",
        guard_rules::runtime::MAX_RUNTIME,
    )
    .unwrap();
    assert!(no_links(&fixture.root));
    fs::write(fixture.root.join("runtime.json"), b"{").unwrap();
    assert_blocked();
}

#[test]
fn actual_policy_self_test_has_no_audit_side_effect_and_rejects_invalid_policy() {
    let fixture = Fixture::new();
    let output = fixture.run(b"", &["--self-test", "--env", "windows"]);
    assert!(output.status.success());
    assert_eq!(output.stdout, b"cloudlink-guard:ok\n");
    assert!(fixture.records().is_empty());
    fixture.policy(json!({"version":99,"resources":[]}));
    let output = fixture.run(b"", &["--self-test", "--env", "windows"]);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty() && output.stderr.is_empty());
}

#[test]
fn inbox_rotation_and_environment_identity_are_independent_of_process_home() {
    let fixture = Fixture::new();
    fixture.bash("ssh test-vps uptime");
    let log = fs::read_dir(fixture.root.join("guard/log"))
        .unwrap()
        .filter_map(Result::ok)
        .find(|e| e.path().extension().is_some_and(|e| e == "jsonl"))
        .unwrap()
        .path();
    let rotated = log.with_extension("processing");
    fs::rename(&log, &rotated).unwrap();
    let output = fixture.run(
        &serde_json::to_vec(&json!({"tool_name":"Bash","tool_input":{"command":"ssh test-vps uptime"}})).unwrap(),
        &["--env", "wsl:Fixture"],
    );
    assert!(output.status.success() && !output.stdout.is_empty());
    assert!(log.exists() && rotated.exists());
    assert_eq!(fixture.records()[0]["envId"], "wsl:Fixture");
    assert!(fixture.records()[0].get("caller").is_none());
}

#[test]
fn foreign_log_marker_is_preserved_while_denial_still_works() {
    let fixture = Fixture::new();
    let log_dir = fixture.root.join("guard/log");
    fs::create_dir(&log_dir).unwrap();
    fs::write(log_dir.join(".cloudlink.json"), b"{\"managedBy\":\"someone-else\"}").unwrap();
    fs::write(log_dir.join("personal.txt"), b"unchanged").unwrap();
    let output = fixture.bash("ssh test-vps reboot");
    assert!(!output.stdout.is_empty());
    assert!(fixture.records().is_empty());
    assert_eq!(fs::read(log_dir.join("personal.txt")).unwrap(), b"unchanged");
}

#[test]
fn bounded_input_and_invalid_arguments_do_not_crash_or_emit_diagnostics() {
    let fixture = Fixture::new();
    for (bytes, args) in [
        (vec![b'x'; 140_000], vec!["--env", "windows"]),
        (b"{}".to_vec(), vec!["--env"]),
        (b"{}".to_vec(), vec!["--unknown"]),
    ] {
        let output = fixture.run(&bytes, &args);
        assert!(output.status.success() && output.stdout.is_empty() && output.stderr.is_empty());
    }
}

#[cfg(windows)]
#[test]
fn a_junction_log_directory_is_never_followed_or_modified() {
    let fixture = Fixture::new();
    let outside = fixture.root.parent().unwrap().join("external");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("sentinel.txt"), b"unchanged").unwrap();
    let log_dir = fixture.root.join("guard/log");
    let status = Command::new("cmd.exe")
        .args(["/D", "/V:OFF", "/C", "mklink", "/J"])
        .arg(&log_dir)
        .arg(&outside)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
    let output = fixture.bash("ssh test-vps reboot");
    assert!(!output.stdout.is_empty());
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
    assert_eq!(fs::read(outside.join("sentinel.txt")).unwrap(), b"unchanged");
    fs::remove_dir(log_dir).unwrap();
}
