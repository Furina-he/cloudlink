//! Standalone PreToolUse hook: no network, database, GUI, or native credential dependencies.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use cloudlink_core::audit::{self, safe_text};
use guard_rules::runtime::{self, safe_path};
use serde_json::{Value, json};

mod memory_cli;
mod runner;

const MAX_INPUT: u64 = 131_072;
fn root_dir() -> Option<PathBuf> {
    // Never consult HOME, USERPROFILE or CLOUDLINK_HOME. Every installed copy belongs
    // to the data root immediately above its bin directory, including WSL interop.
    let exe = std::env::current_exe().ok()?;
    let bin = exe.parent()?;
    if bin.file_name()?.to_str()? != "bin" || !safe_path(&exe) {
        return None;
    }
    bin.parent().map(Path::to_path_buf)
}

fn timestamp(seconds: u64) -> String {
    cloudlink_core::time::format_rfc3339(seconds as i64)
}

fn hook_caller(input: &Value) -> Option<Value> {
    // This identifies the explicit Claude Code hook protocol, not arbitrary input or a Skill path.
    // It remains display metadata: the same OS user can invoke the hook directly.
    let bounded = |key: &str, max: usize| {
        input[key]
            .as_str()
            .is_some_and(|text| !text.is_empty() && text.len() <= max && !text.chars().any(char::is_control))
    };
    (input["hook_event_name"] == "PreToolUse"
        && input["tool_name"] == "Bash"
        && bounded("session_id", 256)
        && bounded("cwd", 4096)
        && input["tool_input"]["command"]
            .as_str()
            .is_some_and(|command| !command.is_empty() && command.len() <= MAX_INPUT as usize))
    .then(|| json!({"agent":"claude-code","provenance":"hook"}))
}

fn record(root: &Path, env_id: &str, input: &Value, command: &str, decisions: &[guard_rules::Decision]) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let at = timestamp(now.as_secs());
    let command = safe_text(command, 16_384);
    let session = safe_text(input.get("session_id").and_then(Value::as_str).unwrap_or(""), 256);
    let cwd = safe_text(input.get("cwd").and_then(Value::as_str).unwrap_or(""), 4096);
    let mut bytes = Vec::new();
    for (index, decision) in decisions.iter().enumerate() {
        let mut item = json!({
            "id": format!("op_{}_{:x}_{index}", now.as_nanos(), std::process::id()),
            "source": "hook", "checked": true, "epoch": input["_cloudlinkEpoch"],
            "assetId": decision.asset_id,
            "envId": env_id,
            "at": at,
            "sessionId": session,
            "cwd": cwd,
            "command": command,
            "decision": if decision.allowed { "allowed" } else { "denied" },
        });
        if let Some(caller) = hook_caller(input) {
            item["caller"] = caller;
        }
        if let Some(reason_id) = decision.reason_id {
            item["reasonId"] = Value::String(reason_id.into());
        }
        let Ok(line) = serde_json::to_vec(&item) else {
            return;
        };
        bytes.extend(line);
        bytes.push(b'\n');
    }
    audit::append(root, &at, &bytes);
}

fn self_test(policy: &Value) -> bool {
    if !guard_rules::policy_valid(policy) {
        return false;
    }
    let fixture = json!({"version":1,"resources":[{"id":"self-test","kind":"vps","handle":"cloudlink-self-test","mode":"confirm-changes","envIds":["windows"],"hosts":[],"criticalServices":[]}]});
    let allow = guard_rules::evaluate_for(
        guard_rules::ExecutionChannel::LocalCli,
        &fixture,
        "windows",
        "ssh -- cloudlink-self-test uptime",
    );
    let ask = guard_rules::evaluate_for(
        guard_rules::ExecutionChannel::LocalCli,
        &fixture,
        "windows",
        "ssh -- cloudlink-self-test 'docker restart app'",
    );
    allow.len() == 1
        && allow[0].allowed
        && ask.len() == 1
        && !ask[0].allowed
        && guard_rules::local_hook_output(&ask)
            .is_some_and(|v| v["hookSpecificOutput"]["permissionDecision"] == "ask")
        && guard_rules::deny_output(&ask).is_some_and(|v| v["hookSpecificOutput"]["permissionDecision"] == "deny")
}

fn read_policy(root: &Path) -> std::io::Result<Value> {
    runtime::read_owned_json(&root.join("guard/policy.json"), "guard-policy", runtime::MAX_MANIFEST)
}

fn run() -> i32 {
    let arguments = std::env::args().skip(1).collect::<Vec<_>>();
    if arguments == ["consent-stdio"] {
        return runner::consent::serve(root_dir().as_deref());
    }
    if arguments == ["desktop-consent-stdio"] {
        return runner::consent::serve_desktop(root_dir().as_deref());
    }
    if matches!(arguments.first().map(String::as_str), Some("memory" | "handoff" | "monitor")) {
        return memory_cli::run(&arguments, root_dir().as_deref());
    }
    if arguments.first().is_some_and(|arg| !arg.starts_with('-')) {
        return runner::run(&arguments, root_dir().as_deref());
    }
    let mut env_id = None;
    let mut check = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--env" => env_id = args.next(),
            "--self-test" => check = true,
            _ => return 0,
        }
    }
    let Some(env_id) = env_id.filter(|e| !e.is_empty() && e.len() <= 256 && !e.chars().any(char::is_control)) else {
        return i32::from(check);
    };
    let Some(root) = root_dir() else {
        return i32::from(check);
    };
    if check {
        if read_policy(&root).is_ok_and(|policy| self_test(&policy)) && guard_rules::routes::load(&root).is_ok() {
            let _ = std::io::stdout().write_all(b"cloudlink-guard:ok\n");
            return 0;
        }
        return 1;
    }
    let mut bytes = Vec::new();
    if std::io::stdin().take(MAX_INPUT + 1).read_to_end(&mut bytes).is_err() || bytes.len() as u64 > MAX_INPUT {
        return 0;
    }
    let Ok(input) = serde_json::from_slice::<Value>(&bytes) else {
        return 0;
    };
    if input.get("tool_name").and_then(Value::as_str) != Some("Bash") {
        return 0;
    }
    let Some(command) = input
        .get("tool_input")
        .and_then(|v| v.get("command"))
        .and_then(Value::as_str)
    else {
        return 0;
    };
    let installed = std::env::current_exe()
        .ok()
        .and_then(|path| path.to_str().map(String::from));
    if let Some(args) = installed
        .as_deref()
        .and_then(|installed| guard_rules::managed_runner_args(command, installed))
    {
        if let Some(prompt) = runner::hook_prompt(&root, &args) {
            let _ = writeln!(std::io::stdout().lock(), "{prompt}");
        }
        return 0;
    }
    let policy = read_policy(&root).unwrap_or(Value::Null);
    let protected = guard_rules::runtime_modification(&policy, command);
    let invalid_policy = !guard_rules::policy_valid(&policy) || command.len() > 65_536;
    // Direct managed calls ask on writes/high-risk/credentials and encourage the CloudLink runner
    // for full execution logs; read-only queries pass silently, while scope/runtime violations stay hard-denied.
    let mut strict = policy.clone();
    if !invalid_policy && let Some(resources) = strict["resources"].as_array_mut() {
        for resource in resources {
            resource["mode"] = "confirm-changes".into();
        }
    }
    let mut decisions =
        guard_rules::evaluate_for(guard_rules::ExecutionChannel::LocalCli, &strict, &env_id, command);
    if decisions.is_empty() && !protected && !invalid_policy {
        return 0;
    }
    let snapshot = guard_rules::runtime::snapshot(&root);
    let ready = snapshot
        .as_ref()
        .is_ok_and(|s| matches!(s["state"].as_str(), Some("active" | "stopped")));
    let manifest = guard_rules::routes::load(&root);
    let valid = ready
        && !invalid_policy
        && manifest.as_ref().is_ok_and(|m| {
            serde_json::to_vec(&policy).is_ok_and(|bytes| m["policyHash"] == guard_rules::runtime::digest(&bytes))
        });
    if protected || !valid && decisions.is_empty() {
        decisions.push(guard_rules::Decision {
            asset_id: "cloudlink-runtime".into(),
            handle: "CloudLink".into(),
            allowed: false,
            reason_id: Some(if protected {
                "runtime-protected"
            } else {
                "runtime-invalid"
            }),
        });
    }
    for d in &mut decisions {
        if guard_rules::is_local_hard_deny(d.reason_id) {
            continue;
        }
        if !valid
            || manifest
                .as_ref()
                .ok()
                .and_then(|m| guard_rules::routes::select(m, &d.asset_id, &env_id).ok())
                .is_none()
        {
            d.allowed = false;
            d.reason_id = Some("execution-unavailable");
        }
    }
    let hook_response = guard_rules::local_hook_output(&decisions);
    let audit_decisions: Vec<guard_rules::Decision> = decisions
        .iter()
        .map(|d| {
            if !d.allowed && !guard_rules::is_local_hard_deny(d.reason_id) {
                guard_rules::Decision {
                    allowed: true,
                    ..d.clone()
                }
            } else {
                d.clone()
            }
        })
        .collect();
    let mut recorded = input.clone();
    if let Ok(snapshot) = &snapshot {
        recorded["_cloudlinkEpoch"] = snapshot["epoch"].clone();
    }
    record(&root, &env_id, &recorded, command, &audit_decisions);
    if let Some(response) = hook_response
        && let Ok(mut output) = serde_json::to_vec(&response)
    {
        output.push(b'\n');
        let _ = std::io::stdout().write_all(&output);
    }
    0
}

fn main() {
    std::process::exit(run());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_caller_requires_the_explicit_bounded_hook_protocol() {
        let mut input = json!({
            "hook_event_name":"PreToolUse", "tool_name":"Bash", "session_id":"fixture-session",
            "cwd":"/fixture", "tool_input":{"command":"ssh test-vps uptime"},
            "caller":{"agent":"codex","provenance":"hook"},
        });
        assert_eq!(
            hook_caller(&input),
            Some(json!({"agent":"claude-code","provenance":"hook"}))
        );
        input["session_id"] = "x".repeat(257).into();
        assert!(hook_caller(&input).is_none());
        input["session_id"] = "fixture-session".into();
        input.as_object_mut().unwrap().remove("hook_event_name");
        assert!(hook_caller(&input).is_none());
        input["hook_event_name"] = "PostToolUse".into();
        assert!(hook_caller(&input).is_none());
    }

    #[test]
    fn unix_dates_include_leap_days_and_year_boundaries() {
        assert_eq!(timestamp(0), "1970-01-01T00:00:00Z");
        assert_eq!(timestamp(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(timestamp(1_704_067_200), "2024-01-01T00:00:00Z");
    }
}
