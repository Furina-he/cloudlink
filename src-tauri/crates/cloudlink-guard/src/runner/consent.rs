//! A private, process-bound local MCP transport. Shell arguments and hook decisions
//! never enter the response channel. Only the signed interactive host may open it.
use std::io::{self, BufRead, Read, Write};
use std::path::Path;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use cloudlink_core::execution::Consent;
use serde_json::{Value, json};

const PROTOCOL: &str = "2025-11-25";

#[cfg(windows)]
fn trusted_parent() -> bool {
    use cloudlink_core::proc;
    use std::os::windows::ffi::OsStringExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
    }
    let mut buffer = [0u16; 512];
    // SAFETY: the buffer is writable for the specified number of UTF-16 units.
    let size = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if size == 0 || size >= buffer.len() {
        return false;
    }
    let system = std::path::PathBuf::from(std::ffi::OsString::from_wide(&buffer[..size]));
    let ps = system.join("WindowsPowerShell/v1.0");
    // Verify once at connection time. Do not resolve programs/modules via the caller's PATH.
    let mut check = proc::command(ps.join("powershell.exe"));
    check.current_dir(&system).env("PSModulePath", ps.join("Modules")).args([
        "-NoProfile", "-NonInteractive", "-Command", r#"
        $ErrorActionPreference = 'Stop'
        $guard = Get-CimInstance Win32_Process -Filter ('ProcessId=' + (Get-CimInstance Win32_Process -Filter "ProcessId=$PID").ParentProcessId)
        $client = Get-CimInstance Win32_Process -Filter ('ProcessId=' + $guard.ParentProcessId)
        if ($client.Name -ne 'claude.exe' -or $client.CreationDate -gt $guard.CreationDate -or !$client.CommandLine) { exit 1 }
        if ($client.CommandLine -match '(?:^|\s)"?(?:-p|--print|--input-format|--output-format|--sdk-url|--permission-prompt-tool)(?:["=\s]|$)') { exit 1 }
        $sig = Get-AuthenticodeSignature -LiteralPath $client.ExecutablePath
        if ($sig.Status -ne 'Valid' -or $sig.SignerCertificate.GetNameInfo('SimpleName', $false) -ne 'Anthropic, PBC') { exit 1 }
        $version = [version][Diagnostics.FileVersionInfo]::GetVersionInfo($client.ExecutablePath).ProductVersion
        if ($version -lt [version]'2.1.332') { exit 1 }
        Write-Output 'verified'
        "#,
    ]);
    proc::run(check, proc::RunOpts::default()).is_ok_and(|out| out.success() && out.stdout_str().trim() == "verified")
}

#[cfg(not(windows))]
fn trusted_parent() -> bool {
    false
}

fn send(message: Value) -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "{message}")?;
    out.flush()
}

fn reply(id: &Value, result: Value) -> io::Result<()> {
    send(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

fn error(id: &Value, code: i32, message: &str) -> io::Result<()> {
    send(json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}))
}

pub(super) struct Host<'a> {
    incoming: &'a Receiver<Value>,
    call_id: &'a Value,
}

impl Host<'_> {
    pub(super) fn live(&self) -> bool {
        matches!(self.incoming.try_recv(), Err(TryRecvError::Empty))
    }

    pub(super) fn confirm(&self, request: &str, route: &Value, input: &Value) -> Consent {
        let impact = if input["entry"] == "danger" {
            "High risk. May interrupt service or destroy data."
        } else {
            "This changes the resource."
        };
        let mut details = format!(
            "Target {} ({}, {})\n{} {}",
            route["handle"], input["assetId"], input["envId"], input["entry"], input["args"]
        );
        for (label, value) in [
            ("Tool", &input["tool"]),
            ("Account", &route["account"]),
            ("Identity", &input["identity"]),
            ("Folder", &input["cwd"]),
            ("File digest", &input["inputDigest"]),
        ] {
            if !value.is_null() {
                details.push_str(&format!("\n{label} {value}"));
            }
        }
        if details.len() > 4096
            || details
                .chars()
                .any(|c| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        {
            return Consent::Unverified;
        }
        let mut message = format!("CloudLink · {impact}\n");
        // Claude Code clips long lines in its terminal form. Wrap the escaped values explicitly.
        for line in details.lines() {
            for chunk in line.chars().collect::<Vec<_>>().chunks(52) {
                message.extend(chunk);
                message.push('\n');
            }
        }
        message.push_str("Allow this operation once?");
        if send(
            json!({"jsonrpc":"2.0","id":request,"method":"elicitation/create","params":{
            "mode":"form","message":message,"requestedSchema":{"type":"object","properties":{
                "approve":{"type":"boolean","title":"Allow once","default":false}},"required":["approve"]}}}),
        )
        .is_err()
        {
            return Consent::Unverified;
        }
        let deadline = Instant::now() + Duration::from_secs(300);
        while let Ok(msg) = self
            .incoming
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            if msg["method"] == "notifications/cancelled" && &msg["params"]["requestId"] == self.call_id {
                return Consent::Cancelled;
            }
            if msg["method"] == "ping" && reply(&msg["id"], json!({})).is_ok() {
                continue;
            }
            if msg["method"] == "tools/call" {
                let _ = error(&msg["id"], -32000, "An approval is pending");
                continue;
            }
            return answer(request, &msg);
        }
        Consent::Unverified
    }
}

fn answer(request: &str, msg: &Value) -> Consent {
    if msg["id"] != request || msg.get("method").is_some() || msg.get("error").is_some() {
        return Consent::Unverified;
    }
    match msg["result"]["action"].as_str() {
        Some("accept") if msg["result"]["content"]["approve"] == true => Consent::Once,
        Some("accept" | "decline") => Consent::Rejected,
        Some("cancel") => Consent::Cancelled,
        _ => Consent::Unverified,
    }
}

fn tool() -> Value {
    json!({"name":"change","description":"Run one CloudLink change after the user reviews its target and impact. Use the exact Connect entry and separate argument strings.",
        "_meta":{"anthropic/requiresUserInteraction":true},"inputSchema":{"type":"object","additionalProperties":false,
        "required":["entry","assetId","envId","args"],"properties":{
            "entry":{"type":"string","enum":["exec","danger","put"]},"assetId":{"type":"string"},"envId":{"type":"string"},
            "args":{"type":"array","items":{"type":"string"}},"tool":{"type":"string","enum":["git"]},
            "timeoutSec":{"type":"integer","minimum":1,"maximum":3600}}}})
}

fn parse_change(params: &Value, default_agent: Option<&str>) -> Option<super::Parsed> {
    let args = params["arguments"].as_object()?;
    let entry = args.get("entry")?.as_str()?;
    if params["name"] != "change"
        || !matches!(entry, "exec" | "danger" | "put")
        || args.keys().any(|key| {
            !matches!(
                key.as_str(),
                "entry" | "envId" | "assetId" | "args" | "tool" | "timeoutSec"
            )
        })
    {
        return None;
    }
    let mut argv = vec![entry.to_owned()];
    if let Some(agent) = default_agent {
        argv.extend(["--agent".into(), agent.into()]);
    }
    for (key, flag) in [("envId", "--env"), ("assetId", "--asset"), ("tool", "--tool")] {
        if let Some(value) = args.get(key) {
            argv.extend([flag.into(), value.as_str()?.into()]);
        }
    }
    if let Some(timeout) = args.get("timeoutSec") {
        argv.extend(["--timeout".into(), timeout.as_u64()?.to_string()]);
    }
    argv.push("--".into());
    for arg in args.get("args")?.as_array()? {
        argv.push(arg.as_str()?.to_owned());
    }
    super::parse(&argv).ok()
}

fn session(root: &Path, incoming: Receiver<Value>, expected_client: &str, default_agent: Option<&str>) -> io::Result<()> {
    let mut initialized = false;
    let mut ready = false;
    for msg in &incoming {
        let id = &msg["id"];
        let params = &msg["params"];
        match msg["method"].as_str() {
            Some("initialize") if !initialized => {
                if params["clientInfo"]["name"] != expected_client
                    || !params["capabilities"]["elicitation"]["form"].is_object()
                {
                    return error(id, -32602, "Interactive trusted host with form elicitation required");
                }
                initialized = true;
                reply(
                    id,
                    json!({"protocolVersion":PROTOCOL,"capabilities":{"tools":{}},
                    "serverInfo":{"name":"cloudlink","version":env!("CARGO_PKG_VERSION")}}),
                )?;
            }
            Some("notifications/initialized") if initialized => ready = true,
            Some("ping") => reply(id, json!({}))?,
            Some("tools/list") if ready => reply(id, json!({"tools":[tool()]}))?,
            Some("tools/call") if ready && !id.is_null() => {
                let Some(parsed) = parse_change(params, default_agent) else {
                    error(id, -32602, "Invalid change request")?;
                    continue;
                };
                let host = Host {
                    incoming: &incoming,
                    call_id: id,
                };
                let (code, result) = super::execute(parsed, root, Some(&host)).unwrap_or_else(|e| {
                    (
                        125,
                        json!({"source":"cloudlink","state":"unavailable","reasonId":e.reason,"started":false}),
                    )
                });
                reply(
                    id,
                    json!({"isError":code!=0,"content":[{"type":"text","text":result.to_string()}]}),
                )?;
            }
            _ if !id.is_null() && msg.get("method").is_some() => error(id, -32601, "Method not found")?,
            _ => (),
        }
    }
    Ok(())
}

fn spawn_stdin_reader() -> Receiver<Value> {
    let (tx, rx) = mpsc::sync_channel(8);
    std::thread::spawn(move || {
        let mut input = io::stdin().lock();
        loop {
            let mut line = Vec::new();
            if input
                .by_ref()
                .take(crate::MAX_INPUT + 1)
                .read_until(b'\n', &mut line)
                .is_err()
                || !line.ends_with(b"\n")
                || line.len() as u64 > crate::MAX_INPUT
            {
                break;
            }
            let Ok(msg) = serde_json::from_slice::<Value>(&line) else {
                break;
            };
            if msg["jsonrpc"] != "2.0" || tx.send(msg).is_err() {
                break;
            }
        }
    });
    rx
}

pub(crate) fn serve(root: Option<&Path>) -> i32 {
    let Some(root) = root else { return 125 };
    if !trusted_parent() {
        return 125;
    }
    let rx = spawn_stdin_reader();
    i32::from(session(root, rx, "claude-code", Some("claude-code")).is_err())
}

/// 仅接受持有当前有效 `RuntimeOwner` 租约的 CloudLink 桌面端直接子进程打开的私有确认通道（用于转发远程 MCP 已核实的单次许可）。
pub(crate) fn serve_desktop(root: Option<&Path>) -> i32 {
    let Some(root) = root else { return 125 };
    if !guard_rules::runtime::verify_owner_parent(root).unwrap_or(false) {
        return 125;
    }
    let rx = spawn_stdin_reader();
    i32::from(session(root, rx, "cloudlink-desktop", None).is_err())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_fresh_explicit_form_answer_authorizes_the_call() {
        let mut response = json!({"id":"first", "result":{"action":"accept", "content":{"approve":true}}});
        assert_eq!(answer("first", &response), Consent::Once);
        assert_eq!(answer("second", &response), Consent::Unverified);
        for invalid in [json!(false), json!("true"), Value::Null] {
            response["result"]["content"]["approve"] = invalid;
            assert_eq!(answer("first", &response), Consent::Rejected);
        }
        response["result"]["action"] = "cancel".into();
        assert_eq!(answer("first", &response), Consent::Cancelled);
        let mut params = json!({"name":"change", "arguments":{"envId":"windows", "entry":"exec", "assetId":"a", "args":["docker restart api"]}});
        assert!(parse_change(&params, Some("claude-code")).is_some());
        assert!(parse_change(&params, None).is_some());
        params["arguments"]["approve"] = true.into();
        assert!(parse_change(&params, Some("claude-code")).is_none());
    }
}
