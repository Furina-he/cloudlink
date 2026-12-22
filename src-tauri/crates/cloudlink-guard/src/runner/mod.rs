//! A checked local execution entry, independent of the desktop lifetime.

pub(super) mod consent;
mod process;
mod transfer;

#[cfg(test)]
use std::fs;
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

use cloudlink_core::execution::{self, Consent, Decision, Launch};
use guard_rules::{ExecutionChannel, routes, runtime};
use serde_json::{Value, json};

#[derive(Debug)]
pub(super) struct Error {
    reason: &'static str,
}
impl Error {
    fn new(reason: &'static str) -> Self {
        Self { reason }
    }
}
impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        let reason = match error.to_string().as_str() {
            "runtime-invalid" => "runtime-invalid",
            "runtime-not-ready" => "runtime-not-ready",
            "execution-route-invalid" => "execution-route-invalid",
            "execution-routes-stale" => "execution-routes-stale",
            "execution-resource-unavailable" => "execution-resource-unavailable",
            _ => "execution-unavailable",
        };
        Self { reason }
    }
}
type Result<T> = std::result::Result<T, Error>;

struct Parsed {
    input: Value,
    status: bool,
}

pub(crate) fn normalize_agent(agent: &str) -> Option<&'static str> {
    // Kept aligned with model::delivery::AgentBrand; the desktop validates the enum again.
    match agent.trim().to_ascii_lowercase().as_str() {
        "claude-code" => Some("claude-code"),
        "codex" => Some("codex"),
        "cursor" => Some("cursor"),
        "windsurf" => Some("windsurf"),
        "gemini-cli" => Some("gemini-cli"),
        "antigravity" | "agy" => Some("antigravity"),
        "copilot" => Some("copilot"),
        "opencode" => Some("opencode"),
        "cline" => Some("cline"),
        "roo-code" => Some("roo-code"),
        "kilo-code" => Some("kilo-code"),
        "goose" => Some("goose"),
        "amp" => Some("amp"),
        "qwen-code" => Some("qwen-code"),
        "droid" => Some("droid"),
        "augment" => Some("augment"),
        "crush" => Some("crush"),
        "junie" => Some("junie"),
        "warp" => Some("warp"),
        "trae" => Some("trae"),
        "trae-cn" => Some("trae-cn"),
        "kiro" => Some("kiro"),
        "continue" => Some("continue"),
        _ => None,
    }
}

fn known_agent(agent: &str) -> bool {
    // Exact canonical AgentBrand IDs only; JSON protocol rejects aliases or mixed case.
    matches!(
        agent,
        "claude-code"
            | "codex"
            | "cursor"
            | "windsurf"
            | "gemini-cli"
            | "antigravity"
            | "copilot"
            | "opencode"
            | "cline"
            | "roo-code"
            | "kilo-code"
            | "goose"
            | "amp"
            | "qwen-code"
            | "droid"
            | "augment"
            | "crush"
            | "junie"
            | "warp"
            | "trae"
            | "trae-cn"
            | "kiro"
            | "continue"
    )
}

fn metadata_valid(input: &Value) -> bool {
    input.get("caller").is_none_or(|caller| {
        caller.is_null()
            || caller.as_object().is_some_and(|caller| {
                caller.keys().all(|key| key == "agent" || key == "provenance")
                    && match caller.get("provenance").and_then(Value::as_str) {
                        Some("self-reported") => caller.get("agent").and_then(Value::as_str).is_some_and(known_agent),
                        Some("unknown") => caller.get("agent").is_none_or(Value::is_null),
                        _ => false,
                    }
            })
    }) && input.get("sessionId").is_none_or(|session| {
        session.is_null()
            || session.as_str().is_some_and(|session| {
                !session.is_empty() && session.len() <= 256 && !session.chars().any(char::is_control)
            })
    })
}

fn parse(args: &[String]) -> Result<Parsed> {
    let Some(entry) = args.first().map(String::as_str) else {
        return Err(Error::new("execution-input-invalid"));
    };
    let kind = match entry {
        "query" | "auto" | "exec" | "danger" => "exec",
        "status" | "put" | "get" | "discover" => entry,
        _ => return Err(Error::new("execution-input-invalid")),
    };
    if kind == "status" {
        return if args.len() == 1 {
            Ok(Parsed {
                input: Value::Null,
                status: true,
            })
        } else {
            Err(Error::new("execution-input-invalid"))
        };
    }
    let mut env = None;
    let mut asset = None;
    let mut tool = None;
    let mut agent = None;
    let mut session_id = None;
    let mut timeout = None;
    let mut trailing = Vec::new();
    let mut index = 1;
    while index < args.len() {
        let arg = &args[index];
        if arg == "--" {
            trailing.extend_from_slice(&args[index + 1..]);
            break;
        }
        if arg.starts_with('-') {
            let value = args
                .get(index + 1)
                .ok_or_else(|| Error::new("execution-input-invalid"))?;
            match arg.as_str() {
                "--env" if env.is_none() => env = Some(value.clone()),
                "--asset" if asset.is_none() => asset = Some(value.clone()),
                "--tool" if tool.is_none() && value == "git" => tool = Some(value.clone()),
                "--agent" if agent.is_none() => {
                    let canonical = normalize_agent(value).ok_or_else(|| Error::new("execution-input-invalid"))?;
                    agent = Some(canonical.to_string());
                }
                "--session" if session_id.is_none() => session_id = Some(value.clone()),
                "--timeout" if timeout.is_none() => {
                    timeout = Some(
                        value
                            .parse::<u64>()
                            .map_err(|_| Error::new("execution-input-invalid"))?,
                    )
                }
                _ => return Err(Error::new("execution-input-invalid")),
            }
            index += 2;
        } else {
            return Err(Error::new("execution-input-invalid"));
        }
    }
    let env = env
        .filter(|env| !env.is_empty() && env.len() <= 256 && !env.chars().any(char::is_control))
        .ok_or_else(|| Error::new("execution-input-invalid"))?;
    let timeout = timeout.unwrap_or(90);
    if !(1..=3600).contains(&timeout) {
        return Err(Error::new("execution-input-invalid"));
    }
    let asset = asset.ok_or_else(|| Error::new("execution-input-invalid"))?;
    let cwd = std::env::current_dir()
        .map_err(Error::from)?
        .to_str()
        .ok_or_else(|| Error::new("execution-path-invalid"))?
        .to_string();
    let mut input = json!({"envId":env,"assetId":asset,"entry":entry,"kind":kind,"args":trailing,"tool":tool,"timeoutSec":timeout,"cwd":cwd});
    if let Some(agent) = agent {
        input["caller"] = json!({"agent":agent,"provenance":"self-reported"});
    }
    if let Some(session_id) = session_id {
        input["sessionId"] = session_id.into();
    }
    if !metadata_valid(&input) {
        return Err(Error::new("execution-input-invalid"));
    }
    routes::validate_input(&input).map_err(Error::from)?;
    Ok(Parsed { input, status: false })
}
fn diagnostic(value: &Value) {
    let mut value = value.clone();
    if value["reasonId"] == "execution-route-invalid" {
        value["stage"] = "local-route".into();
        value["sent"] = false.into();
    }
    if let Ok(mut bytes) = serde_json::to_vec(&value) {
        bytes.push(b'\n');
        let _ = std::io::stderr().lock().write_all(&bytes);
    }
}
fn ready(root: &Path) -> Result<Value> {
    let start = Instant::now();
    loop {
        let snapshot = runtime::snapshot(root).map_err(Error::from)?;
        match snapshot["state"].as_str() {
            Some("active" | "stopped") => return Ok(snapshot),
            Some("starting" | "stopping") if start.elapsed() < Duration::from_secs(3) => {
                std::thread::sleep(Duration::from_millis(50))
            }
            Some("starting" | "stopping") => return Err(Error::new("runtime-not-ready")),
            _ => return Err(Error::new("runtime-invalid")),
        }
    }
}
fn map_guard_reason(reason: &str) -> &'static str {
    match reason {
        "execution-entry-mismatch" => "execution-entry-mismatch",
        "execution-consent-unverified" => "execution-consent-unverified",
        "execution-rejected" => "execution-rejected",
        "execution-cancelled" => "execution-cancelled",
        "execution-channel" => "execution-channel",
        "runtime-protected" => "runtime-protected",
        "cli-account" => "cli-account",
        "cli-scope" => "cli-scope",
        "cli-identity" => "cli-identity",
        "credential-read" => "credential-read",
        "cli-env-export" => "cli-env-export",
        "github-repo-delete" => "github-repo-delete",
        "github-default-force" => "github-default-force",
        "github-delete" => "github-delete",
        "github-dangerous" => "github-dangerous",
        "volume-delete" => "volume-delete",
        "data-delete" => "data-delete",
        "cli-destroy" => "cli-destroy",
        "host-reboot" => "host-reboot",
        "firewall" => "firewall",
        "ssh-config" => "ssh-config",
        "critical-service" => "critical-service",
        "opaque-script" => "opaque-script",
        "file-transfer" => "file-transfer",
        "read-only" => "read-only",
        "cli-write" => "cli-write",
        "unparsed" => "unparsed",
        _ => "execution-unavailable",
    }
}

fn is_policy_denial_reason(reason: &str) -> bool {
    matches!(
        reason,
        "cli-account"
            | "cli-scope"
            | "cli-identity"
            | "github-default-force"
            | "github-repo-delete"
            | "runtime-protected"
    )
}

#[allow(clippy::too_many_arguments)]
fn audit(
    root: &Path,
    input: &Value,
    request_id: &str,
    epoch: &str,
    output: &process::Finished,
    decision: &str,
    detail: Option<&str>,
    risk_reason: Option<&str>,
) {
    let at = cloudlink_core::time::now_rfc3339();
    let args = input["args"]
        .as_array()
        .map(|args| args.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" "))
        .unwrap_or_default();
    let command = match input["kind"].as_str() {
        Some("discover") => "discover".into(),
        Some(kind @ ("put" | "get")) => format!("{kind} {args}"),
        _ => args,
    };
    let mut value = json!({"id":format!("exec_{request_id}"),"source":"runner","checked":true,"epoch":epoch,
        "requestId":request_id,"assetId":input["assetId"],"envId":input["envId"],"at":at,"sessionId":crate::safe_text(input["sessionId"].as_str().unwrap_or_default(),256),"cwd":crate::safe_text(input["cwd"].as_str().unwrap_or_default(),4096),
        "command":crate::safe_text(&command,16384),"decision":decision,"executionState":output.state,"durationMs":output.duration_ms});
    if metadata_valid(input)
        && let Some(caller) = input.get("caller").filter(|caller| !caller.is_null())
    {
        value["caller"] = caller.clone();
    }
    if let Some(code) = output.exit_code {
        value["exitCode"] = json!(code);
    }
    if let Some(reason) = detail {
        value["reasonId"] = map_guard_reason(reason).into();
    }
    if let Some(risk) = risk_reason.filter(|r| guard_rules::is_risk_reason(r)) {
        value["riskReasonId"] = map_guard_reason(risk).into();
    }
    if let Ok(mut bytes) = serde_json::to_vec(&value) {
        bytes.push(b'\n');
        cloudlink_core::audit::append(root, &at, &bytes);
    }
}

struct Request<'a> {
    root: &'a Path,
    session: &'a Value,
    manifest: &'a Value,
    route: &'a Value,
    input: &'a Value,
    id: &'a str,
    local_cli: bool,
}

impl Request<'_> {
    fn check_start(&self, launch: Launch) -> Result<()> {
        let Self {
            root,
            manifest,
            route,
            input,
            id,
            local_cli,
            ..
        } = *self;
        if input["kind"] == "put"
            && input["inputDigest"].as_str() != Some(&transfer::input_digest(manifest, route, input)?)
        {
            return Err(Error::new("execution-input-changed"));
        }
        if route["provider"] == "github"
            && input["identity"] != process::github_preflight(manifest, route, input, local_cli)?
        {
            return Err(Error::new("execution-identity-changed"));
        }
        let latest = routes::load(root)?;
        let session = runtime::snapshot(root)?;
        launch.consume(id, &session, &latest, input).map_err(Error::new)
    }

    fn perform(&self, launch: Launch, host: Option<&consent::Host<'_>>, risk_reason: Option<&str>) -> process::Finished {
        let Self {
            root,
            session,
            manifest,
            route,
            input,
            id,
            ..
        } = *self;
        let now = Instant::now();
        let result = (|| {
            let mut pending = Some(launch);
            let mut before = || {
                self.check_start(pending.take().ok_or_else(|| Error::new("execution-permit-invalid"))?)?;
                if host.is_some_and(|host| !host.live()) {
                    return Err(Error::new("execution-cancelled"));
                }
                Ok(())
            };
            let mut started = || {
                let unknown = process::Finished {
                    state: "unknown",
                    ..Default::default()
                };
                audit(
                    root,
                    input,
                    id,
                    epoch(session),
                    &unknown,
                    "allowed",
                    risk_reason,
                    risk_reason,
                );
                Ok(())
            };
            let timeout = Duration::from_secs(input["timeoutSec"].as_u64().unwrap_or(90));
            match input["kind"].as_str() {
                Some("put" | "get") => transfer::run(
                    manifest,
                    route,
                    input,
                    timeout,
                    host.is_some(),
                    &mut before,
                    &mut started,
                ),
                Some("discover") => process::discover(manifest, route, input, &mut before, &mut started),
                Some("exec") => {
                    let spec = process::spec(manifest, route, input, None, false)?;
                    process::drive(&spec, &[], timeout, host.is_some(), &mut before, &mut started)
                }
                _ => Err(Error::new("execution-input-invalid")),
            }
        })();
        match result {
            Ok(mut output) => {
                if route["kind"] == "vps" && output.exit_code == Some(255) {
                    output.state = "unknown";
                    output.reason = Some("execution-result-unknown");
                }
                // `cf` aborts destructive commands without --force in non-interactive runs,
                // prints `Aborted.` and exits 0. Nothing was executed.
                if route["provider"] == "cloudflare"
                    && output.state == "succeeded"
                    && std::str::from_utf8(&output.stderr).is_ok_and(|text| text.trim_end().ends_with("Aborted."))
                {
                    output.state = "failed";
                    output.reason = Some("cli-aborted");
                }
                output
            }
            Err(error) => process::Finished {
                state: "failed",
                duration_ms: now.elapsed().as_millis() as u64,
                reason: Some(error.reason),
                ..process::Finished::default()
            },
        }
    }
}

fn epoch(session: &Value) -> &str {
    session["epoch"]
        .as_str()
        .or_else(|| session["installationId"].as_str())
        .unwrap_or_default()
}

fn resolve(manifest: &Value, input: &Value) -> Result<Value> {
    let route = routes::select(
        manifest,
        input["assetId"].as_str().unwrap_or_default(),
        input["envId"].as_str().unwrap_or_default(),
    )?;
    routes::validate_route_input(&route, input)?;
    Ok(route)
}

pub(super) fn hook_prompt(root: &Path, args: &[String]) -> Option<Value> {
    let parsed = parse(args).ok()?;
    if parsed.status {
        return None;
    }
    let input = &parsed.input;
    let manifest = routes::load(root).ok()?;
    let route = resolve(&manifest, input).ok()?;
    let verdict = execution::decide_for(ExecutionChannel::LocalCli, &route["policy"], input);
    let handle = crate::safe_text(route["handle"].as_str()?, 256);
    let env_id = crate::safe_text(input["envId"].as_str()?, 256);
    match verdict.decision {
        Decision::Deny(reason) if guard_rules::is_local_hard_deny(Some(reason.as_str())) => {
            let explain = match reason.as_str() {
                "cli-account" => "The cloud account does not match this configured resource.",
                "cli-scope" => "The requested target is outside the configured CloudLink scope.",
                "cli-identity" => "Changing CLI login identity is not allowed.",
                "runtime-protected" => "Modifying CloudLink runtime or policy files is forbidden.",
                _ => "Blocked by CloudLink guard.",
            };
            Some(json!({
                "hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "permissionDecision": "deny",
                    "permissionDecisionReason": format!("CloudLink · {handle} · {env_id}. {explain} Do not bypass this block."),
                }
            }))
        }
        Decision::Confirm => {
            let impact = match verdict.risk_reason.as_deref() {
                Some("credential-read" | "cli-env-export") => {
                    "High-risk credential access or transfer. Confirm the target and never write secrets into memory or handoffs."
                }
                Some("github-repo-delete") => {
                    "High-risk GitHub repository deletion. Verify the repository name before allowing."
                }
                Some("github-default-force") => {
                    "High-risk force-push to the default or unspecified branch. Verify branch impact before allowing."
                }
                Some(_) => "High-risk change. Check service impact and potential data loss before allowing.",
                None if input["entry"] == "danger" => {
                    "High-risk change. Check service impact and potential data loss before allowing."
                }
                None if input["kind"] == "put" => {
                    "Single-file upload to the remote host. Review paths before allowing."
                }
                None => "This operation changes the resource. Review target and command before allowing.",
            };
            Some(json!({
                "hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "permissionDecision": "ask",
                    "permissionDecisionReason": format!("CloudLink · {handle} · {env_id}. {impact}"),
                }
            }))
        }
        _ => None,
    }
}

fn prepare(manifest: &Value, route: &Value, parsed: &mut Parsed, local_cli: bool) -> Result<()> {
    if ["put", "get"].contains(&parsed.input["kind"].as_str().unwrap_or_default()) {
        let index = if parsed.input["kind"] == "put" { 0 } else { 1 };
        let value = parsed.input["args"][index]
            .as_str()
            .ok_or_else(|| Error::new("execution-input-invalid"))?;
        let path = if value.starts_with('/') || std::path::Path::new(value).is_absolute() {
            routes::local_path(route, value).map_err(Error::from)?
        } else {
            routes::local_path(route, parsed.input["cwd"].as_str().unwrap_or_default())
                .map_err(Error::from)?
                .join(value)
        };
        if !routes::path_allowed(manifest, &path) {
            return Err(Error::new("execution-path-invalid"));
        }
        parsed.input["args"][index] = Value::String(
            path.to_str()
                .ok_or_else(|| Error::new("execution-path-invalid"))?
                .to_string(),
        );
    }
    if parsed.input["kind"] == "put" {
        parsed.input["inputDigest"] = Value::String(transfer::input_digest(manifest, route, &parsed.input)?);
    }
    if route["provider"] == "github" {
        parsed.input["identity"] = process::github_preflight(manifest, route, &parsed.input, local_cli)?;
    }
    Ok(())
}

fn run_inner(args: &[String], root: &Path) -> Result<i32> {
    let parsed = parse(args)?;
    if parsed.status {
        let session = runtime::snapshot(root)?;
        let checked = matches!(session["state"].as_str(), Some("active" | "stopped")) && routes::load(root).is_ok();
        let value = json!({"source":"cloudlink","version":runtime::VERSION,"installationId":session["installationId"],"epoch":session["epoch"],"state":session["state"],"pid":session["pid"],"checked":checked});
        writeln!(std::io::stdout().lock(), "{value}").map_err(|_| Error::new("execution-output-disconnected"))?;
        return Ok(0);
    }
    let (code, report) = execute(parsed, root, None)?;
    diagnostic(&report);
    Ok(code)
}

fn execute(mut parsed: Parsed, root: &Path, host: Option<&consent::Host<'_>>) -> Result<(i32, Value)> {
    let session = ready(root)?;
    let id = runtime::nonce()?;
    let manifest = routes::load(root)?;
    let route = resolve(&manifest, &parsed.input)?;
    let mut suggested = None;
    let mut reason = None;
    let local_cli = host.is_none();
    let channel = if local_cli {
        ExecutionChannel::LocalCli
    } else {
        ExecutionChannel::RemoteMcp
    };
    let verdict = execution::decide_for(channel, &route["policy"], &parsed.input);
    // Never read a transfer source or start a metadata client for a red line,
    // a wrong entry, or an operation with no available consent channel.
    if host.is_some() && verdict.decision == Decision::Allow {
        return Err(Error::new("execution-entry-mismatch"));
    }
    let prepare_err = if matches!(verdict.decision, Decision::Allow | Decision::Confirm) {
        prepare(&manifest, &route, &mut parsed, local_cli).err()
    } else {
        None
    };
    let input = &parsed.input;
    let (decision, output) = if let Some(err) = prepare_err {
        let policy_deny = is_policy_denial_reason(err.reason);
        if policy_deny {
            reason = Some(err.reason.to_string());
        }
        (
            if policy_deny { "denied" } else { "allowed" },
            process::Finished {
                state: if policy_deny { "denied" } else { "failed" },
                reason: Some(err.reason),
                ..Default::default()
            },
        )
    } else {
        let verified = Launch::authorize_for(channel, &id, &session, &manifest, input, |id, route, input| {
            host.map_or(Consent::Unverified, |host| host.confirm(id, route, input))
        });
        match verified {
            Ok(launch) => {
                let request = Request {
                    root,
                    session: &session,
                    manifest: &manifest,
                    route: &route,
                    input,
                    id: &id,
                    local_cli,
                };
                ("allowed", request.perform(launch, host, verdict.risk_reason.as_deref()))
            }
            Err(block) => {
                let mut state = "denied";
                let code = match block {
                    Decision::WrongEntry(correct) => {
                        suggested = Some(correct);
                        "execution-entry-mismatch"
                    }
                    Decision::Confirm => {
                        state = "paused";
                        "execution-consent-unverified"
                    }
                    Decision::Deny(detail) => {
                        reason = Some(detail);
                        "execution-unavailable"
                    }
                    Decision::Allow => unreachable!(),
                };
                (
                    "denied",
                    process::Finished {
                        state,
                        reason: Some(code),
                        ..Default::default()
                    },
                )
            }
        }
    };
    let risk = if decision == "allowed" {
        verdict.risk_reason.as_deref()
    } else {
        None
    };
    let report_risk = risk.or_else(|| suggested.and(verdict.risk_reason.as_deref()));
    let detail = reason.as_deref().or(output.reason).or(risk);
    audit(root, input, &id, epoch(&session), &output, decision, detail, risk);
    let mut report = json!({"source":"cloudlink","checked":true,"requestId":id,"operationId":format!("exec_{id}"),"state":output.state,"exitCode":output.exit_code,"durationMs":output.duration_ms,"reasonId":detail});
    if let Some(risk_id) = report_risk {
        report["riskReasonId"] = risk_id.into();
    }
    if host.is_some() {
        report["stdout"] = String::from_utf8_lossy(&output.stdout).as_ref().into();
        report["stderr"] = String::from_utf8_lossy(&output.stderr).as_ref().into();
    }
    if let Some(entry) = suggested {
        report["suggestedEntry"] = entry.into();
        if local_cli {
            report["hardDenied"] = false.into();
            if entry == "auto" {
                report["nextAction"] = "retry-with-suggested-entry".into();
                report["hint"] = "Entry tier too low, NOT a hard guard block. This resource is in auto-ops: re-run this exact CloudLink runner with entry 'auto' directly.".into();
            } else {
                report["nextAction"] = "confirm-then-run-suggested-entry".into();
                report["hint"] = format!(
                    "Entry tier too low, NOT a hard guard block. Local CLI runs '{entry}' directly without any external approval channel. Explain the target and risk in chat; once the user confirms (or if they already confirmed this exact action), immediately re-run this exact CloudLink runner with entry '{entry}' instead of asking the user to run it manually."
                )
                .into();
            }
        }
    } else if local_cli && output.state == "denied" {
        report["hardDenied"] = true.into();
    }
    if output.state == "paused" {
        report["availableEntry"] = "query".into();
        report["requiredCapability"] = "verified-one-time-consent".into();
        report["approvalTool"] = "mcp__cloudlink__change".into();
    }
    if decision == "denied" {
        report["started"] = false.into();
    }
    let code = if output.state == "succeeded" {
        0
    } else {
        output.exit_code.filter(|code| *code != 0).unwrap_or(125)
    };
    Ok((code, report))
}

pub(super) fn run(args: &[String], root: Option<&Path>) -> i32 {
    match root
        .ok_or_else(|| Error::new("execution-root-unavailable"))
        .and_then(|root| run_inner(args, root))
    {
        Ok(code) => code,
        Err(error) => {
            diagnostic(&json!({"source":"cloudlink","reasonId":error.reason,"state":"unavailable"}));
            125
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| s.to_string()).collect()
    }
    #[test]
    fn parser_never_accepts_self_approval_or_ambiguous_input() {
        assert!(
            parse(&strings(&[
                "exec", "--env", "windows", "--asset", "ast_1", "--", "uptime"
            ]))
            .is_ok()
        );
        for args in [
            vec![
                "exec",
                "--env",
                "windows",
                "--asset",
                "ast_1",
                "--approved",
                "1",
                "--",
                "reboot",
            ],
            vec!["exec", "--asset", "ast_1", "--", "uptime"],
            vec!["wait", "--env", "windows", "req_1.bad"],
            vec!["status", "--approved"],
            vec![
                "danger",
                "--env",
                "windows",
                "--asset",
                "a",
                "--confirm-token",
                "model",
                "--",
                "reboot",
            ],
            vec![
                "auto",
                "--env",
                "windows",
                "--asset",
                "a",
                "--timeout",
                "3",
                "--timeout",
                "15",
                "--",
                "uptime",
            ],
        ] {
            assert!(parse(&strings(&args)).is_err());
        }
    }
    #[test]
    fn caller_is_an_explicit_self_report_and_wait_cannot_replace_it() {
        let input = parse(&strings(&[
            "exec",
            "--env",
            "windows",
            "--asset",
            "ast_1",
            "--agent",
            "codex",
            "--session",
            "original-session",
            "--",
            "uptime",
        ]))
        .unwrap()
        .input;
        assert_eq!(input["caller"], json!({"agent":"codex","provenance":"self-reported"}));
        assert_eq!(input["sessionId"], "original-session");
        for alias in ["antigravity", "Antigravity", "agy"] {
            let parsed = parse(&strings(&[
                "exec", "--env", "windows", "--asset", "ast_1", "--agent", alias, "--", "uptime",
            ]))
            .unwrap()
            .input;
            assert_eq!(
                parsed["caller"],
                json!({"agent":"antigravity","provenance":"self-reported"})
            );
        }
        let unknown = parse(&strings(&[
            "exec", "--env", "windows", "--asset", "ast_1", "--", "uptime",
        ]))
        .unwrap()
        .input;
        assert!(unknown.get("caller").is_none() && unknown.get("sessionId").is_none());
        let ticket = format!("req_1.{}", "a".repeat(64));
        for (option, value) in [("--agent", "codex"), ("--session", "replacement-session")] {
            assert!(parse(&strings(&["wait", "--env", "windows", option, value, &ticket])).is_err());
        }
        for (option, value) in [("--agent", "unrecognized"), ("--session", "invalid\nsession")] {
            assert!(
                parse(&strings(&[
                    "exec", "--env", "windows", "--asset", "ast_1", option, value, "--", "uptime"
                ]))
                .is_err()
            );
        }
        let mut spoofed = input;
        spoofed["caller"]["provenance"] = "hook".into();
        assert!(!metadata_valid(&spoofed));
        spoofed["caller"]["provenance"] = "self-reported".into();
        spoofed["sessionId"] = "x".repeat(257).into();
        assert!(!metadata_valid(&spoofed));
    }

    #[test]
    fn result_audit_keeps_the_original_caller_and_bounded_session() {
        let root = std::env::temp_dir().join(format!("cloudlink-caller-audit-{}", runtime::nonce().unwrap()));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("guard")).unwrap();
        fs::write(
            root.join(".cloudlink.json"),
            br#"{"managedBy":"cloudlink","kind":"data"}"#,
        )
        .unwrap();
        fs::write(
            root.join("guard/.cloudlink.json"),
            br#"{"managedBy":"cloudlink","kind":"guard"}"#,
        )
        .unwrap();
        let caller = json!({"agent":"codex","provenance":"self-reported"});
        let input = json!({"assetId":"ast_1","envId":"windows","args":["uptime"],"cwd":root,"caller":caller,"sessionId":"original-session"});
        let output = process::Finished {
            state: "succeeded",
            exit_code: Some(0),
            duration_ms: 42,
            ..Default::default()
        };
        audit(&root, &input, "req_1", "fixture-epoch", &output, "allowed", None, None);
        let directory = root.join("guard/log");
        let log = fs::read_dir(&directory)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.extension().is_some_and(|extension| extension == "jsonl"))
            .unwrap();
        let record: Value = serde_json::from_slice(&fs::read(&log).unwrap()).unwrap();
        assert_eq!(record["caller"], caller);
        assert_eq!(record["sessionId"], "original-session");
        assert_eq!(record["source"], "runner");
        for (directory, kind) in [
            (&root, "data"),
            (&root.join("guard"), "guard"),
            (&directory, "operation-log"),
        ] {
            runtime::read_owned_json(&directory.join(".cloudlink.json"), kind, runtime::MAX_RUNTIME).unwrap();
        }
        for path in [
            log,
            directory.join(".cloudlink.json"),
            root.join("guard/.cloudlink.json"),
            root.join(".cloudlink.json"),
        ] {
            assert!(runtime::safe_path(&path) && !runtime::is_link(&fs::symlink_metadata(&path).unwrap()));
            fs::remove_file(path).unwrap();
        }
        fs::remove_dir(directory).unwrap();
        fs::remove_dir(root.join("guard")).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
