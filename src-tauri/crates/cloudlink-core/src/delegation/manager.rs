//! P12c 后台委派运行管理器、幂等提交、取消核实、真实进程输出/Diff 采集与任务双向接力（PRD F-315、§8.8.7）。

use std::collections::{BTreeSet, HashMap};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use crate::db::Db;
use crate::error::{AppError, Result};
use crate::memory::{VisibilityScope, tasks};
use crate::model::delegation::{
    CancelTaskRunRequest, DelegateTaskRequest, ExecutionModeChoice, Executor,
    SwitchTaskExecutorRequest,
};
use crate::model::delivery::AgentBrand;
use crate::model::env::EnvId;
use crate::model::guard::{InvocationProvenance, InvocationSource};
use crate::model::misc::IpcErrorId;
use crate::model::project::Project;
use crate::model::remote::RemoteReturnScope;
use crate::model::task::{
    DeliveryStepStatus, PatchApplyState, Task, TaskChannel, TaskDeliveryChecks, TaskDeliveryStep,
    TaskFileDiff, TaskInput, TaskStatus,
};
use crate::params as p;
use crate::paths::Paths;

const MAX_CAPTURE_BYTES: usize = 256 * 1024;
const MAX_DIFF_BYTES: usize = 16 * 1024;
const MAX_DIFF_FILES: usize = 24;
const WSL_PID_MARKER: &str = "CLOUDLINK_WSL_PID=";

#[derive(Debug, Clone)]
pub struct DelegatedRunRequest {
    pub task_id: String,
    pub run_id: String,
    pub executor: Executor,
    pub workspace_path: Option<String>,
    pub prompt: String,
    pub read_only_phase: bool,
    pub summary_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DelegatedRunStatus {
    Running,
    Succeeded {
        summary: String,
        tests_passed: Option<bool>,
        diffs: Vec<TaskFileDiff>,
    },
    Failed {
        summary: String,
        tests_passed: Option<bool>,
        diffs: Vec<TaskFileDiff>,
    },
    Cancelled {
        summary: String,
        diffs: Vec<TaskFileDiff>,
    },
    Unknown {
        summary: String,
        diffs: Vec<TaskFileDiff>,
    },
}

#[derive(Debug, Clone)]
pub struct DelegatedRunEvent {
    pub task_id: String,
    pub run_id: String,
    pub status: DelegatedRunStatus,
}

pub trait DelegatedRunHandle: Send + Sync {
    fn external_ref(&self) -> String;
    fn poll_status(&self) -> DelegatedRunStatus;
    /// 请求停止并核实是否已停止：返回 true 表示已核实停止，false 表示停止状态未知（需标为 needs-verification）
    fn cancel_and_verify(&self) -> bool;
}

pub trait DelegationDriver: Send + Sync {
    fn start(&self, req: &DelegatedRunRequest) -> Result<Arc<dyn DelegatedRunHandle>>;
}

/// 将 Windows / WSL UNC / Linux 路径转为 WSL 发行版内部 POSIX 路径
pub fn to_wsl_path(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with('/') {
        return trimmed.to_string();
    }
    let normalized = trimmed.replace('\\', "/");
    for prefix in ["//wsl.localhost/", "//wsl$/"] {
        if let Some(rest) = normalized
            .to_ascii_lowercase()
            .strip_prefix(prefix)
            .map(|_| &normalized[prefix.len()..])
            && let Some((_, tail)) = rest.split_once('/')
        {
            return format!("/{}", tail.trim_start_matches('/'));
        }
    }
    let bytes = normalized.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let drive = (bytes[0] as char).to_ascii_lowercase();
        let rest = normalized[2..].trim_start_matches('/');
        if rest.is_empty() {
            return format!("/mnt/{drive}");
        }
        return format!("/mnt/{drive}/{rest}");
    }
    normalized
}

/// 真实进程委派驱动：支持 Windows 与 WSL 下的 `codex exec` / `claude -p`，捕获真实输出与工作区 Git Diff
pub struct ProcessDelegationDriver;

impl ProcessDelegationDriver {
    /// 按目标执行环境（Windows 或 WSL）构造非交互式执行命令，prompt 通过 stdin 传入避免多行/批处理转义问题
    pub fn build_command(req: &DelegatedRunRequest) -> Result<Command> {
        if req.executor.remote {
            return Err(AppError::ipc(IpcErrorId::ExecutorUnavailable));
        }
        let bin = req
            .executor
            .binary_path
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| AppError::ipc(IpcErrorId::ExecutorUnavailable))?;

        let mut cmd = if let Some(distro) = req.executor.env_id.wsl_distro() {
            let mut wsl = Command::new("wsl.exe");
            wsl.args(["-d", distro]);
            let wsl_ws = req.workspace_path.as_deref().map(to_wsl_path);
            if let Some(ws) = &wsl_ws {
                wsl.args(["--cd", ws]);
            }
            // 用 exec "$@" 替换 sh 自身，使 $$ 精确等于实际 Agent 的 Linux PID，供停止核实使用
            wsl.args([
                "--",
                "sh",
                "-c",
                r#"printf 'CLOUDLINK_WSL_PID=%s\n' "$$" >&2; exec "$@""#,
                "cloudlink-delegate",
                bin,
            ]);
            match req.executor.agent {
                AgentBrand::Codex => {
                    wsl.args(["exec", "--json"]);
                    if req.read_only_phase {
                        wsl.args(["--sandbox", "read-only"]);
                    }
                    if let Some(ws) = &wsl_ws {
                        wsl.args(["--cd", ws]);
                    }
                    wsl.arg("-");
                }
                AgentBrand::ClaudeCode => {
                    wsl.args(["-p", "--output-format", "json"]);
                    if req.read_only_phase {
                        wsl.args(["--permission-mode", "plan"]);
                    }
                }
                AgentBrand::Orca => {
                    wsl.args(["orchestrate", "run", "--json"]);
                    if req.read_only_phase {
                        wsl.arg("--read-only");
                    }
                    if let Some(ws) = &wsl_ws {
                        wsl.args(["--workspace", ws]);
                    }
                }
                _ => return Err(AppError::ipc(IpcErrorId::ExecutorUnavailable)),
            }
            wsl
        } else {
            let mut win = Command::new(bin);
            match req.executor.agent {
                AgentBrand::Codex => {
                    win.args(["exec", "--json"]);
                    if req.read_only_phase {
                        win.args(["--sandbox", "read-only"]);
                    }
                    if let Some(ws) = &req.workspace_path {
                        win.args(["--cd", ws]);
                        win.current_dir(Path::new(ws));
                    }
                    win.arg("-");
                }
                AgentBrand::ClaudeCode => {
                    win.args(["-p", "--output-format", "json"]);
                    if req.read_only_phase {
                        win.args(["--permission-mode", "plan"]);
                    }
                    if let Some(ws) = &req.workspace_path {
                        win.current_dir(Path::new(ws));
                    }
                }
                AgentBrand::Orca => {
                    win.args(["orchestrate", "run", "--json"]);
                    if req.read_only_phase {
                        win.arg("--read-only");
                    }
                    if let Some(ws) = &req.workspace_path {
                        win.args(["--workspace", ws]);
                        win.current_dir(Path::new(ws));
                    }
                }
                _ => return Err(AppError::ipc(IpcErrorId::ExecutorUnavailable)),
            }
            win
        };

        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        Ok(cmd)
    }

    /// 启动命令并挂接输出/Diff 采集（生产 `start` 与受控测试共用）
    pub fn spawn_command(
        req: &DelegatedRunRequest,
        mut cmd: Command,
    ) -> Result<Arc<dyn DelegatedRunHandle>> {
        let baseline = snapshot_workspace_baseline(&req.executor.env_id, req.workspace_path.as_deref());
        let mut child = cmd
            .spawn()
            .map_err(|_| AppError::ipc(IpcErrorId::ExecutorUnavailable))?;

        let ext_ref = if let Some(distro) = req.executor.env_id.wsl_distro() {
            format!("wsl:{distro}:hostpid:{}", child.id())
        } else {
            format!("pid:{}", child.id())
        };

        // 异步写入 prompt 后关闭 stdin，避免大 prompt 阻塞管道
        let mut readers: Vec<JoinHandle<()>> = Vec::new();
        if let Some(mut stdin) = child.stdin.take() {
            let prompt_bytes = req.prompt.as_bytes().to_vec();
            let _ = std::thread::Builder::new()
                .name("cloudlink-delegate-stdin".into())
                .spawn(move || {
                    let _ = stdin.write_all(&prompt_bytes);
                    let _ = stdin.flush();
                });
        }

        let stdout_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
        if let Some(stdout) = child.stdout.take() {
            let sink = Arc::clone(&stdout_buf);
            if let Ok(jh) = std::thread::Builder::new()
                .name("cloudlink-delegate-stdout".into())
                .spawn(move || read_bounded(stdout, &sink, None))
            {
                readers.push(jh);
            }
        }

        let stderr_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
        let wsl_pid = Arc::new(Mutex::new(None::<u32>));
        if let Some(stderr) = child.stderr.take() {
            let sink = Arc::clone(&stderr_buf);
            let pid_slot = if req.executor.env_id.is_windows() {
                None
            } else {
                Some(Arc::clone(&wsl_pid))
            };
            if let Ok(jh) = std::thread::Builder::new()
                .name("cloudlink-delegate-stderr".into())
                .spawn(move || read_bounded(stderr, &sink, pid_slot))
            {
                readers.push(jh);
            }
        }

        Ok(Arc::new(ProcessRunHandle {
            ext_ref,
            run_id: req.run_id.clone(),
            agent: req.executor.agent,
            env_id: req.executor.env_id.clone(),
            workspace_path: req.workspace_path.clone(),
            baseline,
            child: Mutex::new(Some(child)),
            stdout_buf,
            stderr_buf,
            wsl_pid,
            readers: Mutex::new(readers),
            final_status: Mutex::new(None),
        }))
    }
}

fn read_bounded<R: Read>(mut reader: R, sink: &Arc<Mutex<Vec<u8>>>, wsl_pid: Option<Arc<Mutex<Option<u32>>>>) {
    let mut chunk = [0u8; 4096];
    let mut header_buf = String::new();
    let mut pid_found = wsl_pid.is_none();
    loop {
        match reader.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let slice = &chunk[..n];
                if !pid_found {
                    header_buf.push_str(&String::from_utf8_lossy(slice));
                    if let Some(idx) = header_buf.find(WSL_PID_MARKER) {
                        let tail = &header_buf[idx + WSL_PID_MARKER.len()..];
                        if let Some(nl) = tail.find('\n') {
                            let digits = tail[..nl].trim();
                            if let Ok(pid) = digits.parse::<u32>()
                                && let Some(slot) = &wsl_pid
                                && let Ok(mut g) = slot.lock()
                            {
                                *g = Some(pid);
                            }
                            pid_found = true;
                        }
                    } else if header_buf.len() > 256 {
                        pid_found = true;
                    }
                }
                if let Ok(mut buf) = sink.lock() {
                    let remaining = MAX_CAPTURE_BYTES.saturating_sub(buf.len());
                    if remaining > 0 {
                        let take = n.min(remaining);
                        buf.extend_from_slice(&slice[..take]);
                    }
                }
            }
        }
    }
}

struct ProcessRunHandle {
    ext_ref: String,
    run_id: String,
    agent: AgentBrand,
    env_id: EnvId,
    workspace_path: Option<String>,
    baseline: HashMap<String, Option<String>>,
    child: Mutex<Option<Child>>,
    stdout_buf: Arc<Mutex<Vec<u8>>>,
    stderr_buf: Arc<Mutex<Vec<u8>>>,
    wsl_pid: Arc<Mutex<Option<u32>>>,
    readers: Mutex<Vec<JoinHandle<()>>>,
    final_status: Mutex<Option<DelegatedRunStatus>>,
}

impl ProcessRunHandle {
    fn join_readers(&self) {
        if let Ok(mut guards) = self.readers.lock() {
            for handle in guards.drain(..) {
                let _ = handle.join();
            }
        }
    }

    fn captured_outputs(&self) -> (Vec<u8>, Vec<u8>) {
        let out = self.stdout_buf.lock().map(|g| g.clone()).unwrap_or_default();
        let err = self.stderr_buf.lock().map(|g| g.clone()).unwrap_or_default();
        (out, err)
    }

    fn collect_diffs(&self) -> Vec<TaskFileDiff> {
        let now_iso = crate::time::now_rfc3339();
        collect_workspace_diffs(
            &self.env_id,
            self.workspace_path.as_deref(),
            &self.run_id,
            &self.baseline,
            &now_iso,
        )
    }
}

impl DelegatedRunHandle for ProcessRunHandle {
    fn external_ref(&self) -> String {
        if let Some(distro) = self.env_id.wsl_distro()
            && let Ok(guard) = self.wsl_pid.lock()
            && let Some(pid) = *guard
        {
            return format!("wsl:{distro}:pid:{pid}");
        }
        self.ext_ref.clone()
    }

    fn poll_status(&self) -> DelegatedRunStatus {
        if let Ok(guard) = self.final_status.lock()
            && let Some(st) = guard.as_ref()
        {
            return st.clone();
        }
        let mut child_guard = match self.child.lock() {
            Ok(g) => g,
            Err(_) => {
                return DelegatedRunStatus::Unknown {
                    summary: "Unable to inspect delegated process state".into(),
                    diffs: Vec::new(),
                };
            }
        };
        let Some(child) = child_guard.as_mut() else {
            return DelegatedRunStatus::Unknown {
                summary: "Delegated process handle missing".into(),
                diffs: Vec::new(),
            };
        };
        match child.try_wait() {
            Ok(None) => DelegatedRunStatus::Running,
            Ok(Some(status)) => {
                *child_guard = None;
                drop(child_guard);
                self.join_readers();
                let (stdout, stderr) = self.captured_outputs();
                let (summary, tests_passed) = if self.agent == AgentBrand::Codex {
                    let (message, passed) = codex_results(&stdout);
                    // Raw JSONL includes command output and must never become the task summary.
                    let summary = message.unwrap_or_else(|| format!("Codex exited with status {status}"));
                    (summary, passed)
                } else {
                    (parse_process_summary(self.agent, &stdout, &stderr, status.code(), status.success()), None)
                };
                let diffs = self.collect_diffs();
                let resolved = if status.success() {
                    DelegatedRunStatus::Succeeded {
                        summary,
                        tests_passed,
                        diffs,
                    }
                } else {
                    DelegatedRunStatus::Failed {
                        summary,
                        tests_passed,
                        diffs,
                    }
                };
                if let Ok(mut slot) = self.final_status.lock() {
                    *slot = Some(resolved.clone());
                }
                resolved
            }
            Err(_) => DelegatedRunStatus::Unknown {
                summary: "Could not verify delegated process exit status".into(),
                diffs: Vec::new(),
            },
        }
    }

    fn cancel_and_verify(&self) -> bool {
        if let Ok(guard) = self.final_status.lock()
            && guard.is_some()
        {
            return true;
        }
        let Ok(mut child_guard) = self.child.lock() else {
            return false;
        };
        let Some(child) = child_guard.as_mut() else {
            return true;
        };
        // 若进程已经自然退出，先直接核实退出并采集已有产物
        if matches!(child.try_wait(), Ok(Some(_))) {
            *child_guard = None;
            drop(child_guard);
            self.join_readers();
            let diffs = self.collect_diffs();
            if let Ok(mut slot) = self.final_status.lock()
                && slot.is_none()
            {
                *slot = Some(DelegatedRunStatus::Cancelled {
                    summary: "Delegated run exited before cancellation completed".into(),
                    diffs,
                });
            }
            return true;
        }

        // WSL 进程需同步终止并核实发行版内的真实 Linux PID，避免仅杀 wsl.exe 留下孤儿进程
        let wsl_stopped = if let Some(distro) = self.env_id.wsl_distro() {
            let linux_pid = self.wsl_pid.lock().ok().and_then(|g| *g);
            if let Some(pid) = linux_pid {
                stop_and_verify_wsl_pid(distro, pid)
            } else {
                false
            }
        } else {
            true
        };

        let host_stopped = if child.kill().is_err() {
            matches!(child.try_wait(), Ok(Some(_)))
        } else {
            child.wait().is_ok()
        };

        let verified = wsl_stopped && host_stopped;
        if verified {
            *child_guard = None;
            drop(child_guard);
            self.join_readers();
            let diffs = self.collect_diffs();
            if let Ok(mut slot) = self.final_status.lock() {
                *slot = Some(DelegatedRunStatus::Cancelled {
                    summary: "Delegated run cancelled and stop verified".into(),
                    diffs,
                });
            }
        }
        verified
    }
}

fn stop_and_verify_wsl_pid(distro: &str, pid: u32) -> bool {
    let mut cmd = Command::new("wsl.exe");
    cmd.args([
        "-d",
        distro,
        "--",
        "sh",
        "-c",
        r#"kill -TERM "$1" 2>/dev/null || true; sleep 0.2; if kill -0 "$1" 2>/dev/null; then kill -KILL "$1" 2>/dev/null || true; sleep 0.1; fi; ! kill -0 "$1" 2>/dev/null"#,
        "cloudlink-cancel",
        &pid.to_string(),
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd.status().is_ok_and(|s| s.success())
}

// Only completed CLI tool events attest to a test/build process exit. Never infer
// success from the Agent's prose, a compound shell command, or a truncated stream.
fn codex_results(stdout: &[u8]) -> (Option<String>, Option<bool>) {
    let mut message = None;
    let mut passed = None;
    for line in stdout.split(|c| *c == b'\n') {
        let Ok(event) = serde_json::from_slice::<serde_json::Value>(line) else { continue; };
        if event["type"] != "item.completed" { continue; }
        let item = &event["item"];
        if item["type"] == "agent_message" {
            if let Some(text) = item["text"].as_str() {
                message = Some(crate::remote::sanitize_public_text(text, 600));
            }
            continue;
        }
        if item["type"] != "command_execution" { continue; }
        let (Some(command), Some(code)) = (item["command"].as_str(), item["exit_code"].as_i64()) else { continue; };
        if !matches!(item["status"].as_str(), Some("completed" | "failed")) { continue; }
        let command = command.trim();
        let command = command.split_once(" -lc ").filter(|(shell, _)| {
            matches!(*shell, "bash" | "/bin/bash" | "sh" | "/bin/sh" | "zsh" | "/bin/zsh")
        }).map_or(command, |(_, cmd)| cmd.trim_matches(['\'', '"']));
        let command = command.split_once(" -Command ").filter(|(shell, _)| {
            let name = shell.trim_matches('"').rsplit(['/', '\\']).next().unwrap_or_default();
            matches!(name.to_ascii_lowercase().as_str(), "pwsh.exe" | "powershell.exe" | "pwsh" | "powershell")
        }).map_or(command, |(_, cmd)| cmd.trim_matches(['\'', '"']));
        if !command.bytes().all(|b| b.is_ascii_alphanumeric() || b" -_./:".contains(&b)) { continue; }
        let words: Vec<_> = command.split_whitespace().collect();
        if matches!(words.as_slice(),
            ["cargo" | "go", "test" | "build", ..] | ["pnpm" | "yarn", "test" | "build", ..]
            | ["npm", "test", ..] | ["npm" | "pnpm" | "yarn", "run", "test" | "build", ..]
            | ["pytest", ..] | ["python" | "python3", "-m", "pytest", ..])
            && !words.iter().any(|word| matches!(*word, "--help" | "-h" | "--version" | "--dry-run" | "--no-run" | "--list" | "--collect-only" | "--collectonly" | "--if-present"))
        {
            passed = Some(passed.unwrap_or(true) && code == 0 && item["status"] == "completed");
        }
    }
    if stdout.len() >= MAX_CAPTURE_BYTES && passed == Some(true) { passed = None; }
    (message, passed)
}

fn parse_process_summary(
    agent: AgentBrand,
    stdout: &[u8],
    stderr: &[u8],
    exit_code: Option<i32>,
    success: bool,
) -> String {
    let raw_out = String::from_utf8_lossy(stdout);
    let raw_err: String = String::from_utf8_lossy(stderr)
        .lines()
        .filter(|line| !line.trim_start().starts_with(WSL_PID_MARKER))
        .collect::<Vec<_>>()
        .join("\n");

    if agent == AgentBrand::ClaudeCode {
        let trimmed = raw_out.trim();
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed)
            && let Some(text) = val.get("result").and_then(|v| v.as_str())
            && !text.trim().is_empty()
        {
            return crate::remote::sanitize_public_text(text.trim(), 600);
        }
        for line in trimmed.lines().rev() {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(line.trim())
                && let Some(text) = val.get("result").and_then(|v| v.as_str())
                && !text.trim().is_empty()
            {
                return crate::remote::sanitize_public_text(text.trim(), 600);
            }
        }
    }

    let primary = if success { raw_out.trim() } else { raw_err.trim() };
    let fallback = if success { raw_err.trim() } else { raw_out.trim() };
    let chosen = if !primary.is_empty() { primary } else { fallback };
    if !chosen.is_empty() {
        let tail_lines: Vec<&str> = chosen.lines().rev().take(8).collect();
        let tail: String = tail_lines.into_iter().rev().collect::<Vec<_>>().join("\n");
        return crate::remote::sanitize_public_text(&tail, 600);
    }
    if success {
        "Delegated agent exited cleanly (verify diffs and tests separately)".into()
    } else {
        format!("Delegated agent exited with code {}", exit_code.unwrap_or(-1))
    }
}

fn run_git_capture(env_id: &EnvId, workspace_path: &str, args: &[&str]) -> Option<Vec<u8>> {
    let mut cmd = if let Some(distro) = env_id.wsl_distro() {
        let wsl_ws = to_wsl_path(workspace_path);
        let mut c = Command::new("wsl.exe");
        c.args(["-d", distro, "--", "git", "-C", &wsl_ws]);
        c.args(args);
        c
    } else {
        let mut c = Command::new("git");
        c.args(["-C", workspace_path]);
        c.args(args);
        c
    };
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().ok()?;
    out.status.success().then_some(out.stdout)
}

fn parse_porcelain_entries(raw: &[u8]) -> Vec<(String, bool)> {
    let text = String::from_utf8_lossy(raw);
    let mut entries = Vec::new();
    for line in text.lines() {
        if line.len() < 4 {
            continue;
        }
        let status = &line[..2];
        let mut rel = line[3..].trim();
        if let Some((_, renamed)) = rel.split_once(" -> ") {
            rel = renamed.trim();
        }
        let rel = rel.trim_matches('"').replace('\\', "/");
        if rel.is_empty() {
            continue;
        }
        let untracked = status == "??";
        entries.push((rel, untracked));
    }
    entries
}

fn file_hash_in_workspace(env_id: &EnvId, workspace_path: &str, rel: &str) -> Option<String> {
    if env_id.is_windows() {
        let path = Path::new(workspace_path).join(rel);
        let bytes = std::fs::read(path).ok()?;
        Some(crate::workspace::sha256_hex(&bytes))
    } else {
        let out = run_git_capture(env_id, workspace_path, &["hash-object", "--", rel])?;
        let hash = String::from_utf8_lossy(&out).trim().to_string();
        (!hash.is_empty()).then_some(hash)
    }
}

fn snapshot_workspace_baseline(
    env_id: &EnvId,
    workspace_path: Option<&str>,
) -> HashMap<String, Option<String>> {
    let mut map = HashMap::new();
    let Some(ws) = workspace_path else {
        return map;
    };
    let Some(status_bytes) = run_git_capture(env_id, ws, &["status", "--porcelain=v1", "-uall"]) else {
        return map;
    };
    for (rel, _) in parse_porcelain_entries(&status_bytes) {
        if crate::workspace::is_credential_path(&rel) {
            continue;
        }
        let hash = file_hash_in_workspace(env_id, ws, &rel);
        map.insert(rel, hash);
    }
    map
}

fn collect_workspace_diffs(
    env_id: &EnvId,
    workspace_path: Option<&str>,
    run_id: &str,
    baseline: &HashMap<String, Option<String>>,
    now_iso: &str,
) -> Vec<TaskFileDiff> {
    let Some(ws) = workspace_path else {
        return Vec::new();
    };
    let Some(status_bytes) = run_git_capture(env_id, ws, &["status", "--porcelain=v1", "-uall"]) else {
        return Vec::new();
    };
    let mut diffs = Vec::new();
    for (rel, untracked) in parse_porcelain_entries(&status_bytes) {
        if diffs.len() >= MAX_DIFF_FILES {
            break;
        }
        if crate::workspace::is_credential_path(&rel) {
            continue;
        }
        let after_hash = file_hash_in_workspace(env_id, ws, &rel);
        if let Some(prev_hash) = baseline.get(&rel)
            && prev_hash == &after_hash
        {
            continue;
        }
        let raw_diff = if untracked {
            if env_id.is_windows() {
                let path = Path::new(ws).join(&rel);
                match std::fs::read(&path) {
                    Ok(bytes) if !bytes.contains(&0) => {
                        let content = String::from_utf8_lossy(&bytes);
                        let mut lines = vec![
                            "--- /dev/null".to_string(),
                            format!("+++ b/{rel}"),
                        ];
                        for line in content.lines().take(200) {
                            lines.push(format!("+{line}"));
                        }
                        lines.join("\n")
                    }
                    _ => format!("--- /dev/null\n+++ b/{rel}\n+[binary or unreadable file]"),
                }
            } else {
                format!("--- /dev/null\n+++ b/{rel}\n+[new file created in WSL workspace]")
            }
        } else {
            run_git_capture(env_id, ws, &["diff", "--no-color", "--unified=3", "--", &rel])
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_default()
        };
        let sanitized = crate::remote::sanitize_public_text(&raw_diff, MAX_DIFF_BYTES);
        let mut added = 0u32;
        let mut removed = 0u32;
        for line in sanitized.lines() {
            if line.starts_with('+') && !line.starts_with("+++") {
                added += 1;
            } else if line.starts_with('-') && !line.starts_with("---") {
                removed += 1;
            }
        }
        diffs.push(TaskFileDiff {
            id: crate::new_id("diff"),
            workspace_id: String::new(),
            file_path: rel,
            unified_diff: sanitized,
            patch_state: PatchApplyState::WorkspaceApplied,
            lines_added: added,
            lines_removed: removed,
            verified_hash: after_hash,
            run_id: Some(run_id.to_string()),
            created_at: now_iso.to_string(),
        });
    }
    diffs
}

impl DelegationDriver for ProcessDelegationDriver {
    fn start(&self, req: &DelegatedRunRequest) -> Result<Arc<dyn DelegatedRunHandle>> {
        if cfg!(test) {
            return Err(AppError::ipc(IpcErrorId::ExecutorUnavailable));
        }
        let cmd = Self::build_command(req)?;
        Self::spawn_command(req, cmd)
    }
}

/// 单元测试与隔离桌面使用的受控假委派驱动（支持模拟运行中、后续后台退出、测试失败、取消确认与无法确认停止）
pub struct FakeDelegationDriver {
    pub next_status: Mutex<DelegatedRunStatus>,
    pub cancel_verifies: Mutex<bool>,
    pub start_count: Mutex<u32>,
    handles: Mutex<Vec<std::sync::Weak<Mutex<DelegatedRunStatus>>>>,
}

impl Default for FakeDelegationDriver {
    fn default() -> Self {
        Self {
            next_status: Mutex::new(DelegatedRunStatus::Running),
            cancel_verifies: Mutex::new(true),
            start_count: Mutex::new(0),
            handles: Mutex::new(Vec::new()),
        }
    }
}

impl FakeDelegationDriver {
    /// 将仍在运行中的模拟句柄推进为新的终态（用于测试发起方关闭后的后台持续跟踪）
    pub fn transition_running(&self, status: DelegatedRunStatus) {
        let mut guards = self.handles.lock().unwrap();
        guards.retain(|w| w.strong_count() > 0);
        for weak in guards.iter() {
            if let Some(cell) = weak.upgrade()
                && let Ok(mut st) = cell.lock()
                && matches!(*st, DelegatedRunStatus::Running)
            {
                *st = status.clone();
            }
        }
    }
}

struct FakeRunHandle {
    ext_ref: String,
    status: Arc<Mutex<DelegatedRunStatus>>,
    cancel_verifies: bool,
}

impl DelegatedRunHandle for FakeRunHandle {
    fn external_ref(&self) -> String {
        self.ext_ref.clone()
    }

    fn poll_status(&self) -> DelegatedRunStatus {
        self.status.lock().unwrap().clone()
    }

    fn cancel_and_verify(&self) -> bool {
        if self.cancel_verifies {
            let mut st = self.status.lock().unwrap();
            let existing_diffs = extract_diffs(&st);
            *st = DelegatedRunStatus::Cancelled {
                summary: "Cancelled and verified stop".into(),
                diffs: existing_diffs,
            };
            true
        } else {
            false
        }
    }
}

impl DelegationDriver for FakeDelegationDriver {
    fn start(&self, req: &DelegatedRunRequest) -> Result<Arc<dyn DelegatedRunHandle>> {
        let mut count = self.start_count.lock().unwrap();
        *count += 1;
        let status = Arc::new(Mutex::new(self.next_status.lock().unwrap().clone()));
        let cancel_verifies = *self.cancel_verifies.lock().unwrap();
        self.handles.lock().unwrap().push(Arc::downgrade(&status));
        Ok(Arc::new(FakeRunHandle {
            ext_ref: format!("fake:{}:{}", req.run_id, *count),
            status,
            cancel_verifies,
        }))
    }
}

type ActiveRunEntry = (String, Arc<dyn DelegatedRunHandle>);

/// 后台委派运行管理器：管理活跃执行句柄、幂等去重、状态同步、取消核实与双向切换
pub struct DelegationManager {
    driver: Arc<dyn DelegationDriver>,
    active: Mutex<HashMap<String, ActiveRunEntry>>, // task_id -> (run_id, handle)
}

impl DelegationManager {
    pub fn new(driver: Arc<dyn DelegationDriver>) -> Self {
        Self {
            driver,
            active: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn is_active_run(&self, task_id: &str, run_id: &str) -> bool {
        self.active.lock().is_ok_and(|runs| runs.get(task_id).is_some_and(|(id, _)| id == run_id))
    }

    pub fn has_active_runs(&self) -> bool {
        self.active.lock().is_ok_and(|g| !g.is_empty())
    }

    /// 供测试挂接已在途的存量委派句柄（仅用于查询与取消核实，绝不启动新委派）
    #[doc(hidden)]
    pub fn track_existing_run(
        &self,
        task_id: String,
        run_id: String,
        handle: Arc<dyn DelegatedRunHandle>,
    ) {
        if let Ok(mut guard) = self.active.lock() {
            guard.insert(task_id, (run_id, handle));
        }
    }

    /// 幂等发起委派任务（P14a 暂缓新委派与旧队列启动）
    pub fn delegate_task(
        &self,
        paths: &Paths,
        db: &Db,
        req: DelegateTaskRequest,
        now_secs: i64,
    ) -> Result<Task> {
        if super::delegation_paused() {
            return Err(AppError::ipc(IpcErrorId::DelegationPaused));
        }
        let config = db.get_execution_config()?;
        let is_remote = req.client_id.is_some();
        if is_remote && !config.allow_remote_delegation {
            return Err(AppError::ipc(IpcErrorId::DelegationDisabled));
        }

        // 幂等检查：相同幂等键直接返回既有任务；若处于 waiting-device 且设备已恢复在线，则按原键核验并启动一次
        if let Some(key) = req.idempotency_key.as_deref().map(str::trim).filter(|s| !s.is_empty())
            && let Some(mut existing) = find_task_by_idempotency_key(db, key)?
        {
            if existing.status == TaskStatus::WaitingDevice
                && existing
                    .runs
                    .last()
                    .is_some_and(|r| r.external_run_ref.is_none() && r.status == TaskStatus::WaitingDevice)
            {
                return self.try_resume_waiting_task(Some(paths), db, existing, now_secs);
            }
            if existing.status == TaskStatus::Pending
                && existing.runs.last().is_some_and(|r| r.external_run_ref.is_none())
            {
                existing.status = TaskStatus::NeedsVerification;
                existing.result_unknown = true;
                existing.last_real_outcome = Some(
                    "Previous delegation launch did not finish recording startup; verify actual state before retrying."
                        .into(),
                );
                existing.revision += 1;
                existing.updated_at = crate::time::format_rfc3339(now_secs);
                let _ = tasks::persist_task_snapshot(Some(paths), db, &mut existing, now_secs);
            }
            return Ok(existing);
        }

        // 若续接已有任务，先阻断未核实停止或仍在运行的旧委派，防止双执行者并发
        let existing_before = req.task_id.as_deref().map(|id| db.require_task(id)).transpose()?;
        if let Some(prev) = &existing_before
            && (self.active.lock().unwrap().contains_key(&prev.id) || has_unverified_delegated_run(prev))
        {
            return Err(AppError::ipc_with(
                IpcErrorId::TaskStale,
                p! {"reason" => "previous-run-not-verified-stopped"},
            ));
        }

        let executor = db
            .get_executor(&req.executor_id)?
            .ok_or_else(|| AppError::ipc(IpcErrorId::ExecutorUnavailable))?;

        // 校验项目权限、客户端撤销态与返回范围（全部在持久化与启动之前完成）
        let project = match &req.project_id {
            Some(pid) => Some(db.require_project(pid)?),
            None => None,
        };
        if let Some(cid) = req.client_id.as_deref()
            && let Some(client) = db.get_remote_client(cid)?
        {
            if client.revoked {
                return Err(AppError::ipc(IpcErrorId::ScopeDenied));
            }
            if let Some(prj) = &project
                && client.project_grant(&prj.id).is_none_or(|g| !g.allow_delegate)
            {
                return Err(AppError::ipc(IpcErrorId::DelegationDisabled));
            }
        }
        if is_remote
            && let Some(prj) = &project
            && (!prj.remote_access.enabled || !prj.remote_access.allow_delegate)
        {
            return Err(AppError::ipc(IpcErrorId::DelegationDisabled));
        }

        let summary_only = req.return_scope == Some(RemoteReturnScope::SummaryOnly)
            || project.as_ref().is_some_and(|p| p.remote_access.summary_only);
        let return_scope = if summary_only {
            RemoteReturnScope::SummaryOnly
        } else {
            RemoteReturnScope::Full
        };

        // 校验设备离线处理：只有用户明确要求 wait_for_device 才进入 waiting-device，绝不自动改派
        if executor.remote {
            return Err(AppError::ipc(IpcErrorId::ExecutorUnavailable));
        }
        let waiting_device = !executor.online;
        if waiting_device && !req.wait_for_device {
            return Err(AppError::ipc_with(
                IpcErrorId::ExecutorUnavailable,
                p! {"reason" => "device-offline", "device" => executor.device_label.clone()},
            ));
        }
        if !waiting_device && !executor.ready_for_delegation() {
            return Err(AppError::ipc(IpcErrorId::ExecutorUnavailable));
        }

        // 解析并核验工作区：单工作区项目自动携带，多工作区且未指定时要求调用方明确选择
        let effective_ws_id = req
            .workspace_id
            .as_deref()
            .or_else(|| existing_before.as_ref().and_then(|t| t.workspace_id.as_deref()));
        let resolved_ws = resolve_delegation_workspace(
            Some(paths),
            project.as_ref(),
            effective_ws_id,
            &executor,
        )?;
        let resolved_ws_id = resolved_ws.as_ref().map(|(id, _, _)| id.clone());
        let workspace_path = resolved_ws.as_ref().map(|(_, path, _)| path.clone());
        let workspace_label = resolved_ws
            .as_ref()
            .map(|(id, _, label)| label.clone().unwrap_or_else(|| id.clone()));

        let now_iso = crate::time::format_rfc3339(now_secs);
        let exec_source = InvocationSource {
            agent: Some(executor.agent),
            provenance: InvocationProvenance::DelegatedExecutor,
        };
        // 启动前先落库 Pending（或 WaitingDevice），绝不在 driver.start 成功前写成 InProgress
        let initial_status = if waiting_device {
            TaskStatus::WaitingDevice
        } else {
            TaskStatus::Pending
        };
        let prior_outcome = existing_before
            .as_ref()
            .and_then(|t| t.last_real_outcome.clone());

        let (mut task, _) = tasks::save_task(
            paths,
            db,
            TaskInput {
                id: req.task_id.clone(),
                expected_revision: req.expected_revision,
                idempotency_key: req.idempotency_key.clone(),
                title: req.title.clone(),
                goal: req.goal.clone(),
                project_id: req.project_id.clone(),
                asset_ids: req.asset_ids.clone(),
                status: Some(initial_status),
                device_label: Some(executor.device_label.clone()),
                env_id: Some(executor.env_id.clone()),
                verified_results: None,
                excluded_items: None,
                decisions: None,
                changes_summary: None,
                last_real_outcome: Some(if waiting_device {
                    format!("Waiting for {} to come online before starting", executor.device_label)
                } else {
                    format!("Preparing delegation to {} on {}", executor.label, executor.device_label)
                }),
                result_unknown: Some(false),
                open_questions: None,
                user_conventions: None,
                next_steps: existing_before.is_none().then(|| {
                    vec![if waiting_device {
                        "Re-verify target, grants and task status once device comes online".into()
                    } else {
                        "Inspect delegated output, diffs and test results upon completion".into()
                    }]
                }),
                operation_ids: Vec::new(),
                delivery: None,
                run_summary: Some(format!("Delegated to {}", executor.label)),
                executor: Some(exec_source),
                channel: Some(TaskChannel::Delegated),
            },
            &VisibilityScope::desktop(),
            now_secs,
        )?;

        let run_id = task
            .runs
            .last()
            .map(|r| r.id.clone())
            .unwrap_or_else(|| crate::new_id("run"));

        task.execution_mode = Some(ExecutionModeChoice::Delegate);
        task.executor_id = Some(executor.id.clone());
        task.client_id = req.client_id.clone();
        task.workspace_id = resolved_ws_id;
        task.return_scope = Some(return_scope);
        task.read_only_phase = req.read_only_phase;
        if let Some(init) = req.initiator {
            task.initiator = Some(init);
        }
        if let Some(last_run) = task.runs.last_mut() {
            last_run.execution_mode = Some(ExecutionModeChoice::Delegate);
            last_run.executor_id = Some(executor.id.clone());
            last_run.client_id = req.client_id.clone();
            last_run.initiator = req.initiator.or(task.initiator);
            last_run.idempotency_key = req.idempotency_key.clone();
        }

        if waiting_device {
            db.upsert_task(&task)?;
            return Ok(task);
        }

        let prompt = build_delegation_prompt(
            db,
            &task,
            workspace_label.as_deref(),
            prior_outcome.as_deref(),
            summary_only,
        );
        match self.driver.start(&DelegatedRunRequest {
            task_id: task.id.clone(),
            run_id: run_id.clone(),
            executor: executor.clone(),
            workspace_path,
            prompt,
            read_only_phase: req.read_only_phase,
            summary_only,
        }) {
            Ok(handle) => {
                let ext_ref = handle.external_ref();
                task.status = TaskStatus::InProgress;
                task.last_real_outcome = Some(format!(
                    "Delegated to {} on {}",
                    executor.label, executor.device_label
                ));
                if let Some(last_run) = task.runs.last_mut() {
                    last_run.external_run_ref = Some(ext_ref);
                    last_run.status = TaskStatus::InProgress;
                }
                let immediate = handle.poll_status();
                let still_running = matches!(immediate, DelegatedRunStatus::Running);
                if still_running {
                    self.active
                        .lock()
                        .unwrap()
                        .insert(task.id.clone(), (run_id.clone(), handle));
                }
                apply_run_status(&mut task, &run_id, immediate, &now_iso);
                tasks::persist_task_snapshot(Some(paths), db, &mut task, now_secs)?;
                Ok(task)
            }
            Err(err) => {
                // 启动失败必须真实落盘为 Failed，绝不留下虚假的 InProgress
                let failure_msg = format!(
                    "Failed to launch delegated executor {}: {err}",
                    executor.label
                );
                task.status = TaskStatus::Failed;
                task.ended_at = Some(now_iso.clone());
                task.result_unknown = false;
                task.last_real_outcome = Some(failure_msg.clone());
                if let Some(last_run) = task.runs.last_mut() {
                    last_run.status = TaskStatus::Failed;
                    last_run.summary = Some(failure_msg);
                    last_run.finished_at = Some(now_iso.clone());
                }
                task.revision += 1;
                task.updated_at = now_iso;
                let _ = tasks::persist_task_snapshot(Some(paths), db, &mut task, now_secs);
                Err(err)
            }
        }
    }

    /// 轮询某个任务的后台委派状态并将最新结果回写持久化（状态无变化时不增加 revision；若等待设备已上线则重新核验并启动）
    pub fn refresh_task_run(&self, db: &Db, task_id: &str, now_secs: i64) -> Result<Task> {
        self.refresh_task_run_with_paths(None, db, task_id, now_secs)
    }

    pub fn refresh_task_run_with_paths(
        &self,
        paths: Option<&Paths>,
        db: &Db,
        task_id: &str,
        now_secs: i64,
    ) -> Result<Task> {
        let task = db.require_task(task_id)?;
        if task.status == TaskStatus::WaitingDevice {
            return self.try_resume_waiting_task(paths, db, task, now_secs);
        }
        let active_entry = self.active.lock().unwrap().get(task_id).cloned();
        if let Some((run_id, handle)) = active_entry {
            let status = handle.poll_status();
            self.apply_polled_statuses(paths, db, vec![(task_id.to_owned(), run_id, status)], now_secs)?;
            return db.require_task(task_id);
        }
        Ok(task)
    }

    /// 在不持有数据库锁的情况下轮询全部活跃句柄（供桌面后台监控线程安全调用）
    pub fn poll_active_handles(&self) -> Vec<(String, String, DelegatedRunStatus)> {
        let snapshot: Vec<(String, String, Arc<dyn DelegatedRunHandle>)> = self
            .active
            .lock()
            .map(|g| {
                g.iter()
                    .map(|(tid, (rid, h))| (tid.clone(), rid.clone(), Arc::clone(h)))
                    .collect()
            })
            .unwrap_or_default();
        snapshot
            .into_iter()
            .map(|(tid, rid, h)| {
                let status = h.poll_status();
                (tid, rid, status)
            })
            .collect()
    }

    /// 将无锁轮询得到的状态变更批量回写数据库并生成新交接修订（仅对有实际状态变化的任务推进 revision）
    pub fn apply_polled_statuses(
        &self,
        paths: Option<&Paths>,
        db: &Db,
        polled: Vec<(String, String, DelegatedRunStatus)>,
        now_secs: i64,
    ) -> Result<Vec<Task>> {
        let mut changed = Vec::new();
        let now_iso = crate::time::format_rfc3339(now_secs);
        for (task_id, run_id, status) in polled {
            let ended = !matches!(status, DelegatedRunStatus::Running);
            let mut active = self.active.lock().unwrap();
            if active.get(&task_id).is_none_or(|(id, _)| id != &run_id) {
                continue;
            }
            let Some(mut task) = db.get_task(&task_id)? else {
                if ended {
                    active.remove(&task_id);
                }
                continue;
            };
            if task.runs.last().is_none_or(|run| run.id != run_id || run.finished_at.is_some()) {
                if ended {
                    active.remove(&task_id);
                }
                continue;
            }
            let before = task.clone();
            apply_run_status(&mut task, &run_id, status, &now_iso);
            if task != before {
                task.revision += 1;
                task.updated_at = now_iso.clone();
                tasks::persist_task_snapshot(paths, db, &mut task, now_secs)?;
                changed.push(task);
            }
            if ended { active.remove(&task_id); }
        }
        Ok(changed)
    }

    /// 扫描全部 `waiting-device` 任务：P14a 暂缓期间绝不自动启动旧队列委派
    pub fn resume_waiting_tasks(
        &self,
        paths: Option<&Paths>,
        db: &Db,
        now_secs: i64,
    ) -> Result<Vec<Task>> {
        if super::delegation_paused() {
            return Ok(Vec::new());
        }
        let waiting_ids: BTreeSet<String> = db
            .list_tasks()?
            .into_iter()
            .filter(|t| t.status == TaskStatus::WaitingDevice)
            .map(|t| t.id)
            .collect();
        let mut changed = Vec::new();
        for tid in waiting_ids {
            let Some(before) = db.get_task(&tid)? else {
                continue;
            };
            let before_rev = before.revision;
            if let Ok(after) = self.try_resume_waiting_task(paths, db, before, now_secs)
                && after.revision != before_rev
            {
                changed.push(after);
            }
        }
        Ok(changed)
    }

    /// 桌面冷启动时收束上次进程退出前尚未结束的孤儿委派任务，标为 `needs-verification` 而非永久 `in-progress`
    pub fn reconcile_orphaned_runs_on_startup(
        &self,
        paths: &Paths,
        db: &Db,
        now_secs: i64,
    ) -> Result<Vec<Task>> {
        let mut updated = Vec::new();
        let now_iso = crate::time::format_rfc3339(now_secs);
        for mut task in db.list_tasks()? {
            if self.active.lock().unwrap().contains_key(&task.id) {
                continue;
            }
            let orphaned = task.execution_mode == Some(ExecutionModeChoice::Delegate)
                && matches!(
                    task.status,
                    TaskStatus::InProgress | TaskStatus::Cancelling | TaskStatus::Pending
                )
                && task.runs.iter().any(|r| {
                    r.channel == TaskChannel::Delegated
                        && r.external_run_ref.is_some()
                        && r.finished_at.is_none()
                });
            if !orphaned {
                continue;
            }
            task.status = TaskStatus::NeedsVerification;
            task.result_unknown = true;
            task.last_real_outcome = Some(
                "CloudLink restarted while a delegated run was in progress; verify actual state before continuing."
                    .into(),
            );
            for run in &mut task.runs {
                if run.channel == TaskChannel::Delegated && run.finished_at.is_none() {
                    run.status = TaskStatus::NeedsVerification;
                }
            }
            task.revision += 1;
            task.updated_at = now_iso.clone();
            tasks::persist_task_snapshot(Some(paths), db, &mut task, now_secs)?;
            updated.push(task);
        }
        Ok(updated)
    }

    fn try_resume_waiting_task(
        &self,
        paths: Option<&Paths>,
        db: &Db,
        mut task: Task,
        now_secs: i64,
    ) -> Result<Task> {
        if super::delegation_paused() {
            return Ok(task);
        }
        if task.status != TaskStatus::WaitingDevice {
            return Ok(task);
        }
        if self.active.lock().unwrap().contains_key(&task.id) {
            return Ok(task);
        }
        let Some(exec_id) = task.executor_id.clone() else {
            return Ok(task);
        };
        let Some(executor) = db.get_executor(&exec_id)? else {
            return Ok(task);
        };
        if !executor.online || !executor.ready_for_delegation() {
            return Ok(task);
        }

        // PRD §8.8.6：设备恢复在线后，启动前必须重新核对全局开关、客户端撤销态、项目权限与工作区指纹
        let now_iso = crate::time::format_rfc3339(now_secs);
        let config = db.get_execution_config()?;
        let project = match &task.project_id {
            Some(pid) => db.get_project(pid)?,
            None => None,
        };
        let mut denial_reason: Option<&'static str> = None;
        if let Some(cid) = task.client_id.as_deref() {
            if !config.allow_remote_delegation {
                denial_reason = Some("Remote delegation was disabled while waiting for device.");
            } else if let Some(client) = db.get_remote_client(cid)? {
                if client.revoked {
                    denial_reason = Some("Remote client was revoked while waiting for device.");
                } else if let Some(pid) = task.project_id.as_deref()
                    && client.project_grant(pid).is_none_or(|g| !g.allow_delegate)
                {
                    denial_reason = Some("Project delegation grant was revoked while waiting for device.");
                }
            }
            if denial_reason.is_none()
                && let Some(prj) = &project
                && (!prj.remote_access.enabled || !prj.remote_access.allow_delegate)
            {
                denial_reason = Some("Project remote delegation was disabled while waiting for device.");
            }
        }
        if task.project_id.is_some() && project.is_none() {
            denial_reason = Some("Target project no longer exists.");
        }

        let resolved_ws = if denial_reason.is_none() {
            match resolve_delegation_workspace(
                paths,
                project.as_ref(),
                task.workspace_id.as_deref(),
                &executor,
            ) {
                Ok(ws) => ws,
                Err(_) => {
                    denial_reason = Some("Target workspace failed verification when device came online.");
                    None
                }
            }
        } else {
            None
        };

        if let Some(reason) = denial_reason {
            task.status = TaskStatus::Failed;
            task.ended_at = Some(now_iso.clone());
            task.result_unknown = false;
            task.last_real_outcome = Some(reason.into());
            if let Some(last) = task.runs.last_mut()
                && last.finished_at.is_none()
            {
                last.status = TaskStatus::Failed;
                last.summary = Some(reason.into());
                last.finished_at = Some(now_iso.clone());
            }
            task.revision += 1;
            task.updated_at = now_iso;
            tasks::persist_task_snapshot(paths, db, &mut task, now_secs)?;
            return Ok(task);
        }

        let workspace_path = resolved_ws.as_ref().map(|(_, path, _)| path.clone());
        let workspace_label = resolved_ws
            .as_ref()
            .map(|(id, _, label)| label.clone().unwrap_or_else(|| id.clone()));
        if task.workspace_id.is_none() {
            task.workspace_id = resolved_ws.as_ref().map(|(id, _, _)| id.clone());
        }
        let run_id = task
            .runs
            .last()
            .map(|r| r.id.clone())
            .unwrap_or_else(|| crate::new_id("run"));
        let summary_only = task.return_scope == Some(RemoteReturnScope::SummaryOnly)
            || project.as_ref().is_some_and(|p| p.remote_access.summary_only);
        let prompt = build_delegation_prompt(
            db,
            &task,
            workspace_label.as_deref(),
            task.last_real_outcome.as_deref(),
            summary_only,
        );

        match self.driver.start(&DelegatedRunRequest {
            task_id: task.id.clone(),
            run_id: run_id.clone(),
            executor: executor.clone(),
            workspace_path,
            prompt,
            read_only_phase: task.read_only_phase,
            summary_only,
        }) {
            Ok(handle) => {
                let ext_ref = handle.external_ref();
                task.status = TaskStatus::InProgress;
                task.last_real_outcome = Some(format!(
                    "Device {} came online; delegated to {}",
                    executor.device_label, executor.label
                ));
                if let Some(last) = task.runs.last_mut() {
                    last.external_run_ref = Some(ext_ref);
                    last.status = TaskStatus::InProgress;
                }
                let immediate = handle.poll_status();
                if matches!(immediate, DelegatedRunStatus::Running) {
                    self.active
                        .lock()
                        .unwrap()
                        .insert(task.id.clone(), (run_id.clone(), handle));
                }
                apply_run_status(&mut task, &run_id, immediate, &now_iso);
                task.revision += 1;
                task.updated_at = now_iso;
                tasks::persist_task_snapshot(paths, db, &mut task, now_secs)?;
                Ok(task)
            }
            Err(err) => {
                let msg = format!(
                    "Device {} came online, but launching {} failed: {err}",
                    executor.device_label, executor.label
                );
                task.status = TaskStatus::Failed;
                task.ended_at = Some(now_iso.clone());
                task.last_real_outcome = Some(msg.clone());
                if let Some(last) = task.runs.last_mut() {
                    last.status = TaskStatus::Failed;
                    last.summary = Some(msg);
                    last.finished_at = Some(now_iso.clone());
                }
                task.revision += 1;
                task.updated_at = now_iso;
                tasks::persist_task_snapshot(paths, db, &mut task, now_secs)?;
                Err(err)
            }
        }
    }

    /// 取消进行中的委派任务：核实停止前绝不移除句柄；无法核实停止则保留句柄、标为 `needs-verification` 并写入交接修订
    pub fn cancel_task_run(
        &self,
        db: &Db,
        req: CancelTaskRunRequest,
        now_secs: i64,
    ) -> Result<Task> {
        self.cancel_task_run_with_paths(None, db, req, now_secs)
    }

    pub fn cancel_task_run_with_paths(
        &self,
        paths: Option<&Paths>,
        db: &Db,
        req: CancelTaskRunRequest,
        now_secs: i64,
    ) -> Result<Task> {
        let mut task = db.require_task(&req.task_id)?;
        if let Some(expected) = req.expected_revision
            && task.revision != expected
        {
            return Err(AppError::ipc_with(
                IpcErrorId::TaskStale,
                p! {"expected" => expected as i64, "actual" => task.revision as i64},
            ));
        }
        let now_iso = crate::time::format_rfc3339(now_secs);
        // 先读取句柄但不移除：只有 cancel_and_verify 返回 true 后才释放句柄
        let active_entry = self.active.lock().unwrap().get(&req.task_id).cloned();

        if let Some((run_id, handle)) = active_entry {
            task.status = TaskStatus::Cancelling;
            task.revision += 1;
            task.updated_at = now_iso.clone();
            db.upsert_task(&task)?;

            let stopped = handle.cancel_and_verify();
            let final_status = handle.poll_status();
            if stopped {
                let mut guard = self.active.lock().unwrap();
                if guard.get(&req.task_id).is_some_and(|(id, _)| id == &run_id) {
                    guard.remove(&req.task_id);
                }
                drop(guard);
                apply_run_status(
                    &mut task,
                    &run_id,
                    match final_status {
                        DelegatedRunStatus::Cancelled { summary, diffs } => {
                            DelegatedRunStatus::Cancelled { summary, diffs }
                        }
                        other => DelegatedRunStatus::Cancelled {
                            summary: req
                                .reason
                                .unwrap_or_else(|| "Task cancelled and stop verified".into()),
                            diffs: extract_diffs(&other),
                        },
                    },
                    &now_iso,
                );
            } else {
                // 无法核实原执行已停止：保留句柄、标明结果待核实并保留实际改动（PRD §8.8.7）
                let existing_diffs = extract_diffs(&final_status);
                apply_diffs_to_task(&mut task, existing_diffs, &now_iso);
                task.status = TaskStatus::NeedsVerification;
                task.result_unknown = true;
                task.last_real_outcome = Some(
                    "Cancel requested, but executor stop could not be verified. Check actual state before continuing."
                        .into(),
                );
                if let Some(run) = task.runs.iter_mut().find(|r| r.id == run_id) {
                    run.status = TaskStatus::NeedsVerification;
                }
            }
        } else if has_unverified_delegated_run(&task) {
            // 无活跃句柄但存在尚未核实停止的委派运行：绝不静默伪造 Cancelled，持续保持 NeedsVerification
            task.status = TaskStatus::NeedsVerification;
            task.result_unknown = true;
            task.last_real_outcome = Some(
                "Previous delegated execution stop could not be verified without an active handle. Check actual state before continuing."
                    .into(),
            );
            if let Some(last) = task.runs.last_mut()
                && last.finished_at.is_none()
            {
                last.status = TaskStatus::NeedsVerification;
            }
        } else {
            task.status = TaskStatus::Cancelled;
            task.ended_at = Some(now_iso.clone());
            task.result_unknown = false;
            task.last_real_outcome = Some(req.reason.unwrap_or_else(|| "Task cancelled".into()));
            if let Some(last) = task.runs.last_mut()
                && last.finished_at.is_none()
            {
                last.status = TaskStatus::Cancelled;
                last.finished_at = Some(now_iso.clone());
            }
        }
        task.revision += 1;
        task.updated_at = now_iso;
        tasks::persist_task_snapshot(paths, db, &mut task, now_secs)?;
        Ok(task)
    }

    /// 任务中途双向切换执行者（直接 ↔ 委派 ↔ 更换 Agent）：
    /// 顺序严格保证：1) 幂等检查 → 2) 修订号与目标前置校验 → 3) 核实旧执行已停止 → 4) 启动新执行并记录交接
    pub fn switch_task_executor(
        &self,
        paths: &Paths,
        db: &Db,
        req: SwitchTaskExecutorRequest,
        now_secs: i64,
    ) -> Result<Task> {
        self.switch_task_executor_in_workspace(paths, db, req, None, now_secs)
    }

    pub fn switch_task_executor_in_workspace(
        &self,
        paths: &Paths,
        db: &Db,
        req: SwitchTaskExecutorRequest,
        workspace_id: Option<String>,
        now_secs: i64,
    ) -> Result<Task> {
        if super::delegation_paused() {
            return Err(AppError::ipc(IpcErrorId::DelegationPaused));
        }
        // 1. 幂等优先：重复改派直接返回已生效任务，绝不停止刚刚接手的新执行者
        if let Some(key) = req.idempotency_key.as_deref().map(str::trim).filter(|s| !s.is_empty())
            && let Some(matched) = find_task_by_idempotency_key(db, key)?
        {
            if matched.id != req.task_id {
                return Err(AppError::ipc(IpcErrorId::ScopeDenied));
            }
            return Ok(matched);
        }

        // 2. 校验任务存在与乐观锁修订号（均在停止旧执行之前）
        let mut existing = db.require_task(&req.task_id)?;
        if let Some(expected) = req.expected_revision
            && existing.revision != expected
        {
            return Err(AppError::ipc_with(
                IpcErrorId::TaskStale,
                p! {"expected" => expected as i64, "actual" => existing.revision as i64},
            ));
        }

        // 3. 校验所有目标前置条件（新执行端/权限/工作区全部可用后才停止旧执行）
        let project = existing
            .project_id
            .as_deref()
            .map(|pid| db.require_project(pid))
            .transpose()?;
        let mut resolved_ws_id = workspace_id.or_else(|| existing.workspace_id.clone());

        match req.mode {
            ExecutionModeChoice::Direct => {
                let grant_delegate_only = existing
                    .client_id
                    .as_deref()
                    .and_then(|cid| db.get_remote_client(cid).ok().flatten())
                    .and_then(|c| {
                        existing
                            .project_id
                            .as_deref()
                            .and_then(|pid| c.project_grant(pid).map(|g| g.delegate_only))
                    })
                    .unwrap_or(false);
                if project.as_ref().is_some_and(|p| p.remote_access.delegate_only) || grant_delegate_only {
                    return Err(AppError::ipc_with(
                        IpcErrorId::ScopeDenied,
                        p! {"reason" => "delegate-only-blocked"},
                    ));
                }
            }
            ExecutionModeChoice::Delegate => {
                if existing.client_id.is_some() {
                    if !db.get_execution_config()?.allow_remote_delegation {
                        return Err(AppError::ipc(IpcErrorId::DelegationDisabled));
                    }
                    if project
                        .as_ref()
                        .is_some_and(|p| !p.remote_access.enabled || !p.remote_access.allow_delegate)
                    {
                        return Err(AppError::ipc(IpcErrorId::DelegationDisabled));
                    }
                }
                let target_id = req
                    .executor_id
                    .as_deref()
                    .ok_or_else(|| AppError::ipc(IpcErrorId::ExecutorUnavailable))?;
                let target_executor = db
                    .get_executor(target_id)?
                    .ok_or_else(|| AppError::ipc(IpcErrorId::ExecutorUnavailable))?;
                if !target_executor.online || !target_executor.ready_for_delegation() {
                    return Err(AppError::ipc(IpcErrorId::ExecutorUnavailable));
                }
                let ws = resolve_delegation_workspace(
                    Some(paths),
                    project.as_ref(),
                    resolved_ws_id.as_deref(),
                    &target_executor,
                )?;
                resolved_ws_id = ws.map(|(id, _, _)| id);
            }
        }

        // 4. 目标校验全部通过后，再核实旧执行是否已停止；若无法核实，保留句柄并阻断切换
        let now_iso = crate::time::format_rfc3339(now_secs);
        let active_entry = self.active.lock().unwrap().get(&req.task_id).cloned();
        if let Some((prev_run_id, handle)) = active_entry {
            if !handle.cancel_and_verify() {
                existing.status = TaskStatus::NeedsVerification;
                existing.result_unknown = true;
                existing.last_real_outcome = Some(
                    "Previous execution could not be confirmed stopped; verify state before switching executor."
                        .into(),
                );
                existing.revision += 1;
                existing.updated_at = now_iso;
                if let Some(r) = existing.runs.iter_mut().find(|r| r.id == prev_run_id) {
                    r.status = TaskStatus::NeedsVerification;
                }
                tasks::persist_task_snapshot(Some(paths), db, &mut existing, now_secs)?;
                return Ok(existing);
            }
            let final_status = handle.poll_status();
            let mut guard = self.active.lock().unwrap();
            if guard.get(&req.task_id).is_some_and(|(id, _)| id == &prev_run_id) {
                guard.remove(&req.task_id);
            }
            drop(guard);
            apply_diffs_to_task(&mut existing, extract_diffs(&final_status), &now_iso);
            if let Some(r) = existing.runs.iter_mut().find(|r| r.id == prev_run_id) {
                r.status = TaskStatus::Cancelled;
                if r.finished_at.is_none() {
                    r.finished_at = Some(now_iso.clone());
                }
            }
            existing.status = TaskStatus::Cancelled;
            existing.result_unknown = false;
            existing.revision += 1;
            existing.updated_at = now_iso.clone();
            db.upsert_task(&existing)?;
        } else if has_unverified_delegated_run(&existing) {
            // 上一次停止结果未核实且无句柄可核验：严禁在无证据情况下启动第二份执行
            existing.status = TaskStatus::NeedsVerification;
            existing.result_unknown = true;
            existing.last_real_outcome = Some(
                "Previous execution stop has not been verified; check actual state before switching executor."
                    .into(),
            );
            existing.revision += 1;
            existing.updated_at = now_iso;
            tasks::persist_task_snapshot(Some(paths), db, &mut existing, now_secs)?;
            return Ok(existing);
        } else if existing.status == TaskStatus::WaitingDevice {
            if let Some(last) = existing.runs.last_mut()
                && last.finished_at.is_none()
            {
                last.status = TaskStatus::Cancelled;
                last.finished_at = Some(now_iso.clone());
            }
            existing.status = TaskStatus::Cancelled;
            existing.revision += 1;
            existing.updated_at = now_iso.clone();
            db.upsert_task(&existing)?;
        }

        // 5. 执行目标切换
        match req.mode {
            ExecutionModeChoice::Direct => {
                let (mut task, _) = tasks::save_task(
                    paths,
                    db,
                    TaskInput {
                        id: Some(existing.id.clone()),
                        expected_revision: Some(existing.revision),
                        idempotency_key: req.idempotency_key,
                        title: existing.title.clone(),
                        goal: Some(existing.goal.clone()),
                        project_id: existing.project_id.clone(),
                        asset_ids: existing.asset_ids.clone(),
                        status: Some(TaskStatus::InProgress),
                        device_label: Some(existing.device_label.clone()),
                        env_id: existing.env_id.clone(),
                        verified_results: None,
                        excluded_items: None,
                        decisions: None,
                        changes_summary: None,
                        last_real_outcome: Some(
                            req.reason
                                .unwrap_or_else(|| "Switched back to direct execution".into()),
                        ),
                        result_unknown: Some(false),
                        open_questions: None,
                        user_conventions: None,
                        next_steps: None,
                        operation_ids: existing.operation_ids.clone(),
                        delivery: Some(existing.delivery.clone()),
                        run_summary: Some("Switched to direct execution".into()),
                        executor: existing.initiator,
                        channel: Some(TaskChannel::RemoteMcp),
                    },
                    &VisibilityScope::desktop(),
                    now_secs,
                )?;
                task.execution_mode = Some(ExecutionModeChoice::Direct);
                task.executor_id = None;
                if let Some(last) = task.runs.last_mut() {
                    last.execution_mode = Some(ExecutionModeChoice::Direct);
                }
                db.upsert_task(&task)?;
                Ok(task)
            }
            ExecutionModeChoice::Delegate => {
                let target_executor_id = req
                    .executor_id
                    .ok_or_else(|| AppError::ipc(IpcErrorId::ExecutorUnavailable))?;
                self.delegate_task(
                    paths,
                    db,
                    DelegateTaskRequest {
                        task_id: Some(existing.id.clone()),
                        expected_revision: Some(existing.revision),
                        idempotency_key: req.idempotency_key,
                        project_id: existing.project_id.clone(),
                        title: existing.title.clone(),
                        goal: Some(existing.goal.clone()),
                        asset_ids: existing.asset_ids.clone(),
                        workspace_id: resolved_ws_id,
                        executor_id: target_executor_id,
                        initiator: existing.initiator,
                        client_id: existing.client_id.clone(),
                        return_scope: existing.return_scope,
                        read_only_phase: existing.read_only_phase,
                        wait_for_device: false,
                    },
                    now_secs,
                )
            }
        }
    }
}

fn find_task_by_idempotency_key(db: &Db, key: &str) -> Result<Option<Task>> {
    if let Some(task) = db.get_task_by_idempotency_key(key)? {
        return Ok(Some(task));
    }
    Ok(db.list_tasks()?.into_iter().find(|t| {
        t.idempotency_key.as_deref() == Some(key)
            || t.runs.iter().any(|r| r.idempotency_key.as_deref() == Some(key))
    }))
}

fn has_unverified_delegated_run(task: &Task) -> bool {
    if matches!(
        task.status,
        TaskStatus::NeedsVerification | TaskStatus::Cancelling
    ) || task.result_unknown
    {
        return true;
    }
    task.runs.iter().any(|r| {
        r.channel == TaskChannel::Delegated
            && r.external_run_ref.is_some()
            && r.finished_at.is_none()
            && !r.status.is_ended()
    })
}

fn resolve_delegation_workspace(
    paths: Option<&Paths>,
    project: Option<&Project>,
    requested_ws_id: Option<&str>,
    executor: &Executor,
) -> Result<Option<(String, String, Option<String>)>> {
    let Some(prj) = project else {
        if requested_ws_id.is_some() {
            return Err(AppError::ipc(IpcErrorId::WorkspaceInvalid));
        }
        return Ok(None);
    };
    if let Some(ws_id) = requested_ws_id {
        let ws = prj
            .workspaces
            .iter()
            .find(|w| w.id == ws_id)
            .ok_or_else(|| AppError::ipc(IpcErrorId::WorkspaceInvalid))?;
        crate::workspace::verify_workspace_root_with_paths(paths, ws)?;
        return Ok(Some((ws.id.clone(), ws.path.clone(), ws.label.clone())));
    }
    if prj.workspaces.is_empty() {
        return Ok(None);
    }
    if prj.workspaces.len() == 1 {
        let ws = &prj.workspaces[0];
        crate::workspace::verify_workspace_root_with_paths(paths, ws)?;
        return Ok(Some((ws.id.clone(), ws.path.clone(), ws.label.clone())));
    }
    let env_matches: Vec<_> = prj
        .workspaces
        .iter()
        .filter(|w| w.env_id == executor.env_id)
        .collect();
    if env_matches.len() == 1 {
        let ws = env_matches[0];
        crate::workspace::verify_workspace_root_with_paths(paths, ws)?;
        return Ok(Some((ws.id.clone(), ws.path.clone(), ws.label.clone())));
    }
    Err(AppError::ipc_with(
        IpcErrorId::WorkspaceInvalid,
        p! {"reason" => "workspace-selection-required"},
    ))
}

fn build_delegation_prompt(
    db: &Db,
    task: &Task,
    workspace_label: Option<&str>,
    prior_outcome: Option<&str>,
    summary_only: bool,
) -> String {
    let mut lines = vec![
        format!("Task: {}", task.title),
        format!("Goal: {}", task.goal),
        format!("Read-only phase: {}", task.read_only_phase),
        format!(
            "Return scope: {}",
            if summary_only { "summary-only" } else { "full" }
        ),
    ];
    if let Some(ws) = workspace_label {
        lines.push(format!("Workspace: {ws}"));
    }
    let push_section = |lines: &mut Vec<String>, heading: &str, items: &[String]| {
        if !items.is_empty() {
            lines.push(format!("{heading}:"));
            for item in items.iter().take(12) {
                lines.push(format!("- {}", crate::remote::sanitize_public_text(item, 400)));
            }
        }
    };
    push_section(&mut lines, "Verified results", &task.verified_results);
    push_section(&mut lines, "Excluded items", &task.excluded_items);
    push_section(&mut lines, "Decisions", &task.decisions);
    push_section(&mut lines, "User conventions", &task.user_conventions);
    push_section(&mut lines, "Previous changes", &task.changes_summary);
    if let Some(outcome) = prior_outcome
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(task.last_real_outcome.as_deref())
    {
        lines.push(format!(
            "Last real outcome: {}",
            crate::remote::sanitize_public_text(outcome, 400)
        ));
    }
    push_section(&mut lines, "Open questions", &task.open_questions);
    push_section(&mut lines, "Next steps", &task.next_steps);

    let delivery_lines: Vec<String> = [
        ("code_change", &task.delivery.code_change),
        ("test_build", &task.delivery.test_build),
        ("commit_push", &task.delivery.commit_push),
        ("deploy", &task.delivery.deploy),
        ("online_verify", &task.delivery.online_verify),
        ("user_goal", &task.delivery.user_goal),
    ]
    .into_iter()
    .filter(|(_, step)| step.status != DeliveryStepStatus::NotStarted)
    .map(|(name, step)| {
        format!(
            "- {name}: {:?}{}",
            step.status,
            step.summary
                .as_deref()
                .map(|s| format!(" ({})", crate::remote::sanitize_public_text(s, 180)))
                .unwrap_or_default()
        )
    })
    .collect();
    if !delivery_lines.is_empty() {
        lines.push("Delivery checks:".into());
        lines.extend(delivery_lines);
    }

    if let Ok(ops) = db.task_operations(task)
        && !ops.is_empty()
    {
        lines.push("Recent verified operations:".into());
        for op in ops.into_iter().take(5) {
            lines.push(format!(
                "- [{}] {} (exit: {:?})",
                op.at,
                crate::remote::sanitize_public_text(&op.command, 200),
                op.exit_code
            ));
        }
    }
    lines.join("\n")
}

fn extract_diffs(status: &DelegatedRunStatus) -> Vec<TaskFileDiff> {
    match status {
        DelegatedRunStatus::Succeeded { diffs, .. }
        | DelegatedRunStatus::Failed { diffs, .. }
        | DelegatedRunStatus::Cancelled { diffs, .. }
        | DelegatedRunStatus::Unknown { diffs, .. } => diffs.clone(),
        DelegatedRunStatus::Running => Vec::new(),
    }
}

fn apply_diffs_to_task(task: &mut Task, diffs: Vec<TaskFileDiff>, now_iso: &str) {
    let default_ws_id = task.workspace_id.clone().unwrap_or_else(|| "workspace".into());
    for mut diff in diffs {
        if diff.workspace_id.is_empty() {
            diff.workspace_id = default_ws_id.clone();
        }
        if !task.workspace_diffs.iter().any(|d| d.id == diff.id) {
            if diff.patch_state == PatchApplyState::WorkspaceApplied {
                task.delivery.code_change = TaskDeliveryStep {
                    status: DeliveryStepStatus::Passed,
                    summary: Some(format!(
                        "Updated {} (+{} / -{})",
                        diff.file_path, diff.lines_added, diff.lines_removed
                    )),
                    evidence: diff.verified_hash.clone(),
                    verified_at: Some(now_iso.into()),
                };
            }
            task.workspace_diffs.push(diff);
        }
    }
}

fn apply_run_status(task: &mut Task, run_id: &str, status: DelegatedRunStatus, now_iso: &str) {
    let mut target_run = task.runs.iter_mut().find(|r| r.id == run_id);
    match status {
        DelegatedRunStatus::Running => {
            if let Some(r) = target_run {
                r.status = TaskStatus::InProgress;
            }
        }
        DelegatedRunStatus::Succeeded {
            summary,
            tests_passed,
            diffs,
        } => {
            if let Some(r) = target_run.as_mut() {
                r.status = if tests_passed == Some(false) {
                    TaskStatus::Failed
                } else {
                    TaskStatus::WaitingAcceptance
                };
                r.summary = Some(summary.clone());
                r.finished_at = Some(now_iso.into());
            }
            apply_diffs_to_task(task, diffs, now_iso);
            if let Some(passed) = tests_passed {
                task.delivery.test_build = TaskDeliveryStep {
                    status: if passed {
                        DeliveryStepStatus::Passed
                    } else {
                        DeliveryStepStatus::Failed
                    },
                    summary: Some(if passed {
                        "Tests/build passed".into()
                    } else {
                        "Agent finished, but tests/build failed".into()
                    }),
                    evidence: None,
                    verified_at: Some(now_iso.into()),
                };
            }
            // Agent 正常结束不自动等于测试通过或已发布（PRD P12c）
            task.status = if tests_passed == Some(false) {
                TaskStatus::Failed
            } else {
                TaskStatus::WaitingAcceptance
            };
            task.last_real_outcome = Some(summary);
            task.result_unknown = false;
        }
        DelegatedRunStatus::Failed {
            summary,
            tests_passed,
            diffs,
        } => {
            if let Some(r) = target_run.as_mut() {
                r.status = TaskStatus::Failed;
                r.summary = Some(summary.clone());
                r.finished_at = Some(now_iso.into());
            }
            apply_diffs_to_task(task, diffs, now_iso);
            if tests_passed == Some(false) {
                task.delivery.test_build = TaskDeliveryStep {
                    status: DeliveryStepStatus::Failed,
                    summary: Some(summary.clone()),
                    evidence: None,
                    verified_at: Some(now_iso.into()),
                };
            }
            task.status = TaskStatus::Failed;
            task.ended_at = Some(now_iso.into());
            task.last_real_outcome = Some(summary);
            task.result_unknown = false;
        }
        DelegatedRunStatus::Cancelled { summary, diffs } => {
            if let Some(r) = target_run.as_mut() {
                r.status = TaskStatus::Cancelled;
                r.summary = Some(summary.clone());
                r.finished_at = Some(now_iso.into());
            }
            apply_diffs_to_task(task, diffs, now_iso);
            task.status = TaskStatus::Cancelled;
            task.ended_at = Some(now_iso.into());
            task.last_real_outcome = Some(summary);
            task.result_unknown = false;
        }
        DelegatedRunStatus::Unknown { summary, diffs } => {
            if let Some(r) = target_run.as_mut() {
                r.status = TaskStatus::NeedsVerification;
                r.summary = Some(summary.clone());
            }
            apply_diffs_to_task(task, diffs, now_iso);
            task.status = TaskStatus::NeedsVerification;
            task.result_unknown = true;
            task.last_real_outcome = Some(summary);
        }
    }
}

/// 按返回范围裁剪任务数据：`SummaryOnly` 下剥离源码 Diff 与原始详细内容，只保留脱敏摘要与交付验证结论
pub fn sanitize_task_for_return_scope(task: &Task, scope: RemoteReturnScope) -> Task {
    if scope == RemoteReturnScope::Full && task.return_scope != Some(RemoteReturnScope::SummaryOnly) {
        return task.clone();
    }
    let mut out = task.clone();
    out.workspace_diffs = out
        .workspace_diffs
        .into_iter()
        .map(|mut d| {
            d.unified_diff = "[omitted under summary-only return scope]".into();
            d
        })
        .collect();
    out.delivery = TaskDeliveryChecks {
        code_change: sanitize_step(&out.delivery.code_change),
        test_build: sanitize_step(&out.delivery.test_build),
        commit_push: sanitize_step(&out.delivery.commit_push),
        deploy: sanitize_step(&out.delivery.deploy),
        online_verify: sanitize_step(&out.delivery.online_verify),
        user_goal: sanitize_step(&out.delivery.user_goal),
    };
    out
}

fn sanitize_step(step: &TaskDeliveryStep) -> TaskDeliveryStep {
    TaskDeliveryStep {
        status: step.status,
        summary: step
            .summary
            .as_deref()
            .map(|s| crate::remote::sanitize_public_text(s, 240)),
        evidence: None,
        verified_at: step.verified_at.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::delegation::executors::FakeExecutorProbe;
    use crate::model::delegation::GlobalExecutionConfig;

    fn seed_legacy_delegated_task(db: &Db, id: &str, status: TaskStatus, ext_ref: Option<&str>) -> Task {
        let now_iso = "2026-12-17T00:00:00Z";
        let task: Task = serde_json::from_value(serde_json::json!({
            "id": id,
            "taskKey": id,
            "title": format!("Legacy task {id}"),
            "goal": "Verify upgrade compatibility",
            "status": status,
            "executionMode": "delegate",
            "executorId": "ex_win_codex",
            "deviceLabel": "Desktop",
            "envId": "windows",
            "revision": 2,
            "resultUnknown": status == TaskStatus::NeedsVerification,
            "latestHandoffRevision": 1,
            "createdAt": now_iso,
            "updatedAt": now_iso,
            "runs": [{
                "id": format!("run_{id}"),
                "taskId": id,
                "executionMode": "delegate",
                "executorId": "ex_win_codex",
                "deviceLabel": "Desktop",
                "envId": "windows",
                "channel": "delegated",
                "status": status,
                "externalRunRef": ext_ref,
                "operationIds": [],
                "startedAt": now_iso
            }]
        }))
        .unwrap();
        db.upsert_task(&task).unwrap();
        task
    }

    #[test]
    fn paused_delegation_blocks_new_and_queued_launches_but_keeps_existing_run_controls() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::isolated_in(dir.path());
        let db = Db::open_in_memory().unwrap();
        db.put_execution_config(&GlobalExecutionConfig {
            allow_remote_delegation: true,
            ..Default::default()
        })
        .unwrap();
        let mut ex = FakeExecutorProbe::default().executors[0].clone();
        ex.enabled = true;
        db.upsert_executor(&ex).unwrap();

        let driver = Arc::new(FakeDelegationDriver::default());
        let mgr = DelegationManager::new(Arc::clone(&driver) as Arc<dyn DelegationDriver>);
        let now = 1_766_000_000;

        // 1. New delegation & switch are paused and never call driver.start
        let err = mgr
            .delegate_task(
                &paths,
                &db,
                DelegateTaskRequest {
                    task_id: None,
                    expected_revision: None,
                    idempotency_key: Some("idem-1".into()),
                    project_id: None,
                    title: "Fix download worker".into(),
                    goal: Some("Update installer matcher".into()),
                    asset_ids: vec![],
                    workspace_id: None,
                    executor_id: ex.id.clone(),
                    initiator: Some(InvocationSource {
                        agent: Some(AgentBrand::ClaudeCode),
                        provenance: InvocationProvenance::RemoteClient,
                    }),
                    client_id: Some("rc_1".into()),
                    return_scope: Some(RemoteReturnScope::SummaryOnly),
                    read_only_phase: false,
                    wait_for_device: false,
                },
                now,
            )
            .unwrap_err();
        assert_eq!(err.to_ipc().id, IpcErrorId::DelegationPaused);

        // 2. Queued waiting-device & pending legacy tasks never auto-start, and can be cancelled
        let queued = seed_legacy_delegated_task(&db, "tsk_wait", TaskStatus::WaitingDevice, None);
        let pending = seed_legacy_delegated_task(&db, "tsk_pend", TaskStatus::Pending, None);
        assert!(mgr.resume_waiting_tasks(Some(&paths), &db, now + 1).unwrap().is_empty());
        assert_eq!(mgr.refresh_task_run_with_paths(Some(&paths), &db, &queued.id, now + 1).unwrap().status, TaskStatus::WaitingDevice);
        assert_eq!(*driver.start_count.lock().unwrap(), 0);
        let cancelled_q = mgr
            .cancel_task_run_with_paths(
                Some(&paths),
                &db,
                CancelTaskRunRequest {
                    task_id: queued.id.clone(),
                    expected_revision: Some(queued.revision),
                    reason: Some("Paused".into()),
                },
                now + 2,
            )
            .unwrap();
        assert_eq!(cancelled_q.status, TaskStatus::Cancelled);
        let cancelled_p = mgr
            .cancel_task_run_with_paths(
                Some(&paths),
                &db,
                CancelTaskRunRequest {
                    task_id: pending.id.clone(),
                    expected_revision: Some(pending.revision),
                    reason: Some("Paused".into()),
                },
                now + 2,
            )
            .unwrap();
        assert_eq!(cancelled_p.status, TaskStatus::Cancelled);

        // 3. Summary-only still strips diffs and switch returns DelegationPaused
        let mut with_diff = seed_legacy_delegated_task(&db, "tsk_live", TaskStatus::InProgress, Some("pid:42"));
        with_diff.workspace_diffs.push(TaskFileDiff {
            id: "diff_1".into(),
            workspace_id: "ws_1".into(),
            file_path: "worker/index.js".into(),
            unified_diff: "-old\n+secret_code".into(),
            patch_state: PatchApplyState::WorkspaceApplied,
            lines_added: 1,
            lines_removed: 1,
            verified_hash: Some("h1".into()),
            run_id: None,
            created_at: "2026-12-17T00:00:00Z".into(),
        });
        let summary_view = sanitize_task_for_return_scope(&with_diff, RemoteReturnScope::SummaryOnly);
        assert!(!summary_view.workspace_diffs[0].unified_diff.contains("secret_code"));

        assert!(tasks::delete_task(&paths, &db, &with_diff.id, now + 3).is_err());
        let sw_err = mgr
            .switch_task_executor(
                &paths,
                &db,
                SwitchTaskExecutorRequest {
                    task_id: with_diff.id.clone(),
                    expected_revision: Some(with_diff.revision),
                    mode: ExecutionModeChoice::Direct,
                    executor_id: None,
                    reason: Some("Verify directly".into()),
                    idempotency_key: None,
                },
                now + 5,
            )
            .unwrap_err();
        assert_eq!(sw_err.to_ipc().id, IpcErrorId::DelegationPaused);
        assert_eq!(*driver.start_count.lock().unwrap(), 0);
    }

    #[test]
    fn codex_test_evidence_requires_a_completed_test_command() {
        let events = br#"{"type":"item.completed","item":{"type":"command_execution","command":"/bin/bash -lc 'cargo test'","exit_code":101,"status":"failed"}}
{"type":"item.completed","item":{"type":"command_execution","command":"pnpm build","exit_code":0,"status":"completed"}}
{"type":"item.completed","item":{"type":"agent_message","text":"Finished"}}"#;
        let (message, passed) = codex_results(events);
        assert_eq!(passed, Some(false));
        assert_eq!(message.as_deref(), Some("Finished"));
        let ambiguous = br#"{"type":"item.completed","item":{"type":"command_execution","command":"cargo test || true","exit_code":0,"status":"completed"}}"#;
        assert_eq!(codex_results(ambiguous).1, None);
        let passed = br#"{"type":"item.completed","item":{"type":"command_execution","command":"pnpm test","exit_code":0,"status":"completed"}}"#;
        assert_eq!(codex_results(passed).1, Some(true));
    }

    #[test]
    fn agent_exit_zero_with_failed_tests_marks_test_build_failed_on_existing_run() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::isolated_in(dir.path());
        let db = Db::open_in_memory().unwrap();
        let task = seed_legacy_delegated_task(&db, "tsk_ref", TaskStatus::InProgress, Some("pid:100"));

        let driver = Arc::new(FakeDelegationDriver::default());
        *driver.next_status.lock().unwrap() = DelegatedRunStatus::Succeeded {
            summary: "Edited file, test suite failed".into(),
            tests_passed: Some(false),
            diffs: vec![TaskFileDiff {
                id: "diff_2".into(),
                workspace_id: "ws_1".into(),
                file_path: "src/app.ts".into(),
                unified_diff: "-a\n+b".into(),
                patch_state: PatchApplyState::WorkspaceApplied,
                lines_added: 1,
                lines_removed: 1,
                verified_hash: Some("abc".into()),
                run_id: None,
                created_at: "2026-12-17T00:00:00Z".into(),
            }],
        };
        let handle = driver
            .start(&DelegatedRunRequest {
                task_id: task.id.clone(),
                run_id: task.runs[0].id.clone(),
                executor: FakeExecutorProbe::default().executors[0].clone(),
                workspace_path: None,
                prompt: String::new(),
                read_only_phase: false,
                summary_only: false,
            })
            .unwrap();
        let mgr = DelegationManager::new(driver);
        mgr.track_existing_run(task.id.clone(), task.runs[0].id.clone(), handle);
        let polled = mgr.refresh_task_run_with_paths(Some(&paths), &db, &task.id, 1_766_000_005).unwrap();
        assert_eq!(polled.status, TaskStatus::Failed);
        assert_eq!(polled.delivery.code_change.status, DeliveryStepStatus::Passed);
        assert_eq!(polled.delivery.test_build.status, DeliveryStepStatus::Failed);
        assert_eq!(polled.delivery.commit_push.status, DeliveryStepStatus::NotStarted);
        assert_eq!(polled.delivery.deploy.status, DeliveryStepStatus::NotStarted);
    }

    #[test]
    fn unverified_cancel_marks_existing_run_needs_verification() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::isolated_in(dir.path());
        let db = Db::open_in_memory().unwrap();
        let task = seed_legacy_delegated_task(&db, "tsk_long", TaskStatus::InProgress, Some("pid:200"));

        let driver = Arc::new(FakeDelegationDriver::default());
        *driver.cancel_verifies.lock().unwrap() = false;
        let handle = driver
            .start(&DelegatedRunRequest {
                task_id: task.id.clone(),
                run_id: task.runs[0].id.clone(),
                executor: FakeExecutorProbe::default().executors[0].clone(),
                workspace_path: None,
                prompt: String::new(),
                read_only_phase: false,
                summary_only: false,
            })
            .unwrap();
        let mgr = DelegationManager::new(driver);
        mgr.track_existing_run(task.id.clone(), task.runs[0].id.clone(), handle);

        let cancelled = mgr
            .cancel_task_run_with_paths(
                Some(&paths),
                &db,
                CancelTaskRunRequest {
                    task_id: task.id,
                    expected_revision: Some(task.revision),
                    reason: Some("User requested stop".into()),
                },
                1_766_000_010,
            )
            .unwrap();
        assert_eq!(cancelled.status, TaskStatus::NeedsVerification);
        assert!(cancelled.result_unknown);
    }

    #[test]
    fn process_driver_builds_wsl_command_and_captures_real_stdout_and_git_diff() {
        // 1. 验证 WSL 路径转换与命令参数构造（必须走 wsl.exe 而非 Windows 直接拉起 Linux 路径）
        assert_eq!(to_wsl_path(r"D:\desk\project"), "/mnt/d/desk/project");
        assert_eq!(to_wsl_path(r"\\wsl.localhost\Ubuntu\home\dev\app"), "/home/dev/app");
        assert_eq!(to_wsl_path("/home/dev/app"), "/home/dev/app");

        let mut wsl_exec = FakeExecutorProbe::default().executors[0].clone();
        wsl_exec.env_id = EnvId::wsl("Ubuntu");
        wsl_exec.binary_path = Some("/usr/local/bin/codex".into());
        wsl_exec.enabled = true;
        let wsl_req = DelegatedRunRequest {
            task_id: "tsk_wsl".into(),
            run_id: "run_wsl".into(),
            executor: wsl_exec,
            workspace_path: Some("/home/dev/site".into()),
            prompt: "Update headline".into(),
            read_only_phase: true,
            summary_only: false,
        };
        let mut remote_req = wsl_req.clone();
        remote_req.executor.remote = true;
        assert!(ProcessDelegationDriver::build_command(&remote_req).is_err());
        let wsl_cmd = ProcessDelegationDriver::build_command(&wsl_req).unwrap();
        assert_eq!(wsl_cmd.get_program(), "wsl.exe");
        let args: Vec<String> = wsl_cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.windows(2).any(|w| w == ["-d", "Ubuntu"]));
        assert!(args.windows(2).any(|w| w == ["--cd", "/home/dev/site"]));
        assert!(args.contains(&"/usr/local/bin/codex".to_string()));
        assert!(args.windows(2).any(|w| w == ["exec", "--json"]));
        assert!(args.windows(2).any(|w| w == ["--sandbox", "read-only"]));

        // 2. 在临时 git 仓库里用真实受控命令验证 stdout 捕获、真实 Diff 采集、且非零退出不冒充测试失败
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path();
        let git_ok = Command::new("git")
            .args(["-C", &ws.to_string_lossy(), "init"])
            .status()
            .is_ok_and(|s| s.success());
        if git_ok {
            let _ = Command::new("git")
                .args(["-C", &ws.to_string_lossy(), "config", "user.email", "test@example.com"])
                .status();
            let _ = Command::new("git")
                .args(["-C", &ws.to_string_lossy(), "config", "user.name", "Test"])
                .status();
            std::fs::write(ws.join("index.html"), "<h1>Old</h1>\n").unwrap();
            let _ = Command::new("git")
                .args(["-C", &ws.to_string_lossy(), "add", "index.html"])
                .status();
            let _ = Command::new("git")
                .args(["-C", &ws.to_string_lossy(), "commit", "-m", "init"])
                .status();

            let mut win_exec = FakeExecutorProbe::default().executors[0].clone();
            win_exec.agent = AgentBrand::ClaudeCode;
            let req = DelegatedRunRequest {
                task_id: "tsk_real".into(),
                run_id: "run_real".into(),
                executor: win_exec,
                workspace_path: Some(ws.to_string_lossy().into_owned()),
                prompt: "ignored".into(),
                read_only_phase: false,
                summary_only: false,
            };
            let mut cmd = if cfg!(windows) {
                let mut c = Command::new("cmd.exe");
                c.current_dir(ws).args([
                    "/C",
                    r#"echo ^<h1^>New^</h1^> > index.html & echo {"result":"Updated headline to New","is_error":false}"#,
                ]);
                c
            } else {
                let mut c = Command::new("sh");
                c.current_dir(ws).args([
                    "-c",
                    r#"printf '<h1>New</h1>\n' > index.html && printf '{"result":"Updated headline to New","is_error":false}\n'"#,
                ]);
                c
            };
            cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
            let handle = ProcessDelegationDriver::spawn_command(&req, cmd).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let final_st = loop {
                let st = handle.poll_status();
                if !matches!(st, DelegatedRunStatus::Running) || std::time::Instant::now() > deadline {
                    break st;
                }
                std::thread::sleep(std::time::Duration::from_millis(30));
            };
            match final_st {
                DelegatedRunStatus::Succeeded {
                    summary,
                    tests_passed,
                    diffs,
                } => {
                    assert!(summary.contains("Updated headline to New"), "summary={summary}");
                    assert_eq!(tests_passed, None, "exit 0 must not claim tests_passed=true");
                    assert_eq!(diffs.len(), 1, "expected 1 real git diff, got {diffs:?}");
                    assert_eq!(diffs[0].file_path, "index.html");
                    assert!(diffs[0].unified_diff.contains("New"));
                    assert!(diffs[0].verified_hash.is_some());
                }
                other => panic!("expected Succeeded, got {other:?}"),
            }

            // 3. 验证非零退出不伪造 tests_passed = Some(false)
            let mut fail_cmd = if cfg!(windows) {
                let mut c = Command::new("cmd.exe");
                c.current_dir(ws).args(["/C", "echo auth token expired 1>&2 & exit /B 2"]);
                c
            } else {
                let mut c = Command::new("sh");
                c.current_dir(ws).args(["-c", "echo auth token expired >&2; exit 2"]);
                c
            };
            fail_cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
            let fail_handle = ProcessDelegationDriver::spawn_command(&req, fail_cmd).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let fail_st = loop {
                let st = fail_handle.poll_status();
                if !matches!(st, DelegatedRunStatus::Running) || std::time::Instant::now() > deadline {
                    break st;
                }
                std::thread::sleep(std::time::Duration::from_millis(30));
            };
            match fail_st {
                DelegatedRunStatus::Failed {
                    summary,
                    tests_passed,
                    ..
                } => {
                    assert!(summary.contains("auth token expired"), "summary={summary}");
                    assert_eq!(tests_passed, None, "non-zero process exit must not fabricate failed tests");
                }
                other => panic!("expected Failed, got {other:?}"),
            }
        }
    }
}
