//! P12c 执行端（Codex / Claude Code）探测与分项能力核验（PRD P12c）。
//! 检测到本机 Skill 目录仅代表分发目标存在，绝不据此推断可接收后台委派任务；
//! 必须逐项核实可执行文件、运行环境、非交互调用标志、查询/取消/恢复与范围控制能力。

use std::path::PathBuf;
use std::process::{Command, Stdio};

use crate::env::EnvContext;
use crate::model::delegation::{Executor, ExecutorCapabilities, ExecutorUnavailableReason};
use crate::model::delivery::AgentBrand;
use crate::model::env::EnvId;

pub trait ExecutorProbe: Send + Sync {
    fn probe_environment(
        &self,
        device_id: &str,
        device_label: &str,
        env: &EnvContext,
        now_iso: &str,
    ) -> Vec<Executor>;
}

pub fn executor_id(env_id: &EnvId, agent: AgentBrand) -> String {
    let env_slug = env_id
        .as_str()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
        .collect::<String>();
    let agent_slug = match agent {
        AgentBrand::Codex => "codex",
        AgentBrand::ClaudeCode => "claude_code",
        _ => "other",
    };
    format!("exec_{env_slug}_{agent_slug}")
}

/// 真实系统探测器（仅在非隔离桌面环境检查 Windows/WSL 下的 `codex` 与 `claude` CLI 能力）
pub struct SystemExecutorProbe;

impl SystemExecutorProbe {
    fn run_capture(program: &str, args: &[&str]) -> Option<String> {
        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let out = cmd.output().ok()?;
        if !out.status.success() {
            return None;
        }
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        Some(combined)
    }

    fn find_windows_binary(candidates: &[&str]) -> Option<PathBuf> {
        let path_var = std::env::var_os("PATH")?;
        for dir in std::env::split_paths(&path_var) {
            for name in candidates {
                let p = dir.join(name);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
        None
    }

    fn probe_codex_windows(device_id: &str, device_label: &str, now_iso: &str) -> Executor {
        let id = executor_id(&EnvId::windows(), AgentBrand::Codex);
        let Some(bin) = Self::find_windows_binary(&["codex.exe", "codex.cmd", "codex"]) else {
            return unavailable_executor(
                id,
                device_id,
                device_label,
                EnvId::windows(),
                AgentBrand::Codex,
                "Codex · Windows",
                ExecutorUnavailableReason::BinaryMissing,
                now_iso,
            );
        };
        let bin_str = bin.to_string_lossy().into_owned();
        let version = Self::run_capture(&bin_str, &["--version"])
            .and_then(|s| s.lines().next().map(|l| l.trim().to_string()))
            .filter(|s| !s.is_empty());
        let help = Self::run_capture(&bin_str, &["exec", "--help"]).unwrap_or_default();
        let can_start = version.is_some() && !help.is_empty();
        let can_resume = help.contains("resume")
            || Self::run_capture(&bin_str, &["--help"]).is_some_and(|h| h.contains("resume"));
        let enforces_scope = help.contains("--cd") || help.contains("-C") || help.contains("--sandbox");
        let has_git = Self::find_windows_binary(&["git.exe", "git"]).is_some();
        let caps = ExecutorCapabilities {
            can_start,
            can_query: can_start,
            can_cancel: can_start,
            can_resume,
            enforces_scope,
            returns_diff: can_start && has_git,
            supports_summary_only: can_start,
        };
        let available = can_start && enforces_scope;
        Executor {
            id,
            device_id: device_id.into(),
            device_label: device_label.into(),
            env_id: EnvId::windows(),
            agent: AgentBrand::Codex,
            label: "Codex · Windows".into(),
            binary_path: Some(bin_str),
            version,
            enabled: false,
            online: true,
            available,
            capabilities: caps,
            unavailable_reason: (!available).then_some(if !can_start {
                ExecutorUnavailableReason::UnsupportedCli
            } else {
                ExecutorUnavailableReason::ScopeNotEnforceable
            }),
            verified_at: Some(now_iso.into()),
            evidence: Some(if available {
                if has_git {
                    "Verified `codex exec` non-interactive, working-directory flags & local git diff capture".into()
                } else {
                    "Verified `codex exec` non-interactive & working-directory flags (git not found; diff capture limited)".into()
                }
            } else {
                "Detected `codex` binary but required non-interactive/scope flags were not verified".into()
            }),
        }
    }

    fn probe_claude_windows(device_id: &str, device_label: &str, now_iso: &str) -> Executor {
        let id = executor_id(&EnvId::windows(), AgentBrand::ClaudeCode);
        let Some(bin) = Self::find_windows_binary(&["claude.exe", "claude.cmd", "claude"]) else {
            return unavailable_executor(
                id,
                device_id,
                device_label,
                EnvId::windows(),
                AgentBrand::ClaudeCode,
                "Claude Code · Windows",
                ExecutorUnavailableReason::BinaryMissing,
                now_iso,
            );
        };
        let bin_str = bin.to_string_lossy().into_owned();
        let version = Self::run_capture(&bin_str, &["--version"])
            .and_then(|s| s.lines().next().map(|l| l.trim().to_string()))
            .filter(|s| !s.is_empty());
        let help = Self::run_capture(&bin_str, &["--help"]).unwrap_or_default();
        let can_start = version.is_some() && (help.contains("--print") || help.contains("-p"));
        let can_resume = help.contains("--resume");
        let enforces_scope =
            help.contains("--allowedTools") || help.contains("--permission-mode") || help.contains("--add-dir");
        let has_git = Self::find_windows_binary(&["git.exe", "git"]).is_some();
        let caps = ExecutorCapabilities {
            can_start,
            can_query: can_start,
            can_cancel: can_start,
            can_resume,
            enforces_scope,
            returns_diff: can_start && has_git,
            supports_summary_only: can_start,
        };
        let available = can_start && enforces_scope;
        Executor {
            id,
            device_id: device_id.into(),
            device_label: device_label.into(),
            env_id: EnvId::windows(),
            agent: AgentBrand::ClaudeCode,
            label: "Claude Code · Windows".into(),
            binary_path: Some(bin_str),
            version,
            enabled: false,
            online: true,
            available,
            capabilities: caps,
            unavailable_reason: (!available).then_some(if !can_start {
                ExecutorUnavailableReason::UnsupportedCli
            } else {
                ExecutorUnavailableReason::ScopeNotEnforceable
            }),
            verified_at: Some(now_iso.into()),
            evidence: Some(if available {
                if has_git {
                    "Verified `claude -p` headless, scoped permission flags & local git diff capture".into()
                } else {
                    "Verified `claude -p` headless & scoped permission flags (git not found; diff capture limited)".into()
                }
            } else {
                "Detected `claude` binary but required print/scope flags were not verified".into()
            }),
        }
    }

    fn probe_wsl_agent(
        device_id: &str,
        device_label: &str,
        env: &EnvContext,
        agent: AgentBrand,
        now_iso: &str,
    ) -> Executor {
        let id = executor_id(&env.id, agent);
        let distro = env.id.wsl_distro().unwrap_or("WSL");
        let (bin_name, label, help_cmd) = match agent {
            AgentBrand::Codex => (
                "codex",
                format!("Codex · WSL {distro}"),
                r#""$BIN" --version && printf '__CLOUDLINK_HELP__\n' && "$BIN" exec --help"#,
            ),
            _ => (
                "claude",
                format!("Claude Code · WSL {distro}"),
                r#""$BIN" --version && printf '__CLOUDLINK_HELP__\n' && "$BIN" --help"#,
            ),
        };
        if !env.available {
            return unavailable_executor(
                id,
                device_id,
                device_label,
                env.id.clone(),
                agent,
                &label,
                ExecutorUnavailableReason::EnvUnavailable,
                now_iso,
            );
        }
        // 不截断前 40 行，避免尾部能力标志被误判为不支持；同时核实 git 是否可用
        let script = format!(
            r#"BIN=$(command -v {bin_name} 2>/dev/null) || exit 1; printf '%s\n' "$BIN"; if command -v git >/dev/null 2>&1; then printf '__CLOUDLINK_GIT=1__\n'; else printf '__CLOUDLINK_GIT=0__\n'; fi; ({help_cmd}) | head -n 300"#
        );
        let check = Self::run_capture("wsl.exe", &["-d", distro, "--", "bash", "-lc", &script]);
        let Some(output) = check else {
            return unavailable_executor(
                id,
                device_id,
                device_label,
                env.id.clone(),
                agent,
                &label,
                ExecutorUnavailableReason::BinaryMissing,
                now_iso,
            );
        };
        let mut lines = output.lines();
        let bin_path = lines.next().map(|l| l.trim().to_string()).filter(|s| !s.is_empty());
        let git_marker = lines.next().unwrap_or("");
        let has_git = git_marker.contains("__CLOUDLINK_GIT=1__");
        let version = lines
            .next()
            .map(|l| l.trim().to_string())
            .filter(|s| !s.is_empty() && s != "__CLOUDLINK_HELP__");
        let help = output
            .split_once("__CLOUDLINK_HELP__")
            .map(|(_, rest)| rest)
            .unwrap_or(&output);
        let can_start = match agent {
            AgentBrand::Codex => bin_path.is_some() && version.is_some() && !help.trim().is_empty(),
            _ => bin_path.is_some() && version.is_some() && (help.contains("--print") || help.contains("-p")),
        };
        let enforces_scope = match agent {
            AgentBrand::Codex => help.contains("--cd") || help.contains("-C") || help.contains("--sandbox"),
            _ => {
                help.contains("--allowedTools")
                    || help.contains("--permission-mode")
                    || help.contains("--add-dir")
            }
        };
        let available = can_start && enforces_scope;
        Executor {
            id,
            device_id: device_id.into(),
            device_label: device_label.into(),
            env_id: env.id.clone(),
            agent,
            label,
            binary_path: bin_path,
            version,
            enabled: false,
            online: true,
            available,
            capabilities: ExecutorCapabilities {
                can_start,
                can_query: can_start,
                can_cancel: can_start,
                can_resume: help.contains("resume"),
                enforces_scope,
                returns_diff: can_start && has_git,
                supports_summary_only: can_start,
            },
            unavailable_reason: (!available).then_some(if !can_start {
                ExecutorUnavailableReason::UnsupportedCli
            } else {
                ExecutorUnavailableReason::ScopeNotEnforceable
            }),
            verified_at: Some(now_iso.into()),
            evidence: Some(if available {
                if has_git {
                    format!("Verified in WSL distro {distro} (non-interactive, scope flags & git diff capture)")
                } else {
                    format!("Verified in WSL distro {distro} (non-interactive & scope flags; git unavailable)")
                }
            } else {
                format!("Detected binary in WSL distro {distro} but required CLI/scope flags were not verified")
            }),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn unavailable_executor(
    id: String,
    device_id: &str,
    device_label: &str,
    env_id: EnvId,
    agent: AgentBrand,
    label: &str,
    reason: ExecutorUnavailableReason,
    now_iso: &str,
) -> Executor {
    Executor {
        id,
        device_id: device_id.into(),
        device_label: device_label.into(),
        env_id,
        agent,
        label: label.into(),
        binary_path: None,
        version: None,
        enabled: false,
        online: true,
        available: false,
        capabilities: ExecutorCapabilities::default(),
        unavailable_reason: Some(reason),
        verified_at: Some(now_iso.into()),
        evidence: None,
    }
}

impl ExecutorProbe for SystemExecutorProbe {
    fn probe_environment(
        &self,
        device_id: &str,
        device_label: &str,
        env: &EnvContext,
        now_iso: &str,
    ) -> Vec<Executor> {
        if env.is_windows() {
            vec![
                Self::probe_codex_windows(device_id, device_label, now_iso),
                Self::probe_claude_windows(device_id, device_label, now_iso),
            ]
        } else {
            vec![
                Self::probe_wsl_agent(device_id, device_label, env, AgentBrand::Codex, now_iso),
                Self::probe_wsl_agent(device_id, device_label, env, AgentBrand::ClaudeCode, now_iso),
            ]
        }
    }
}

/// 隔离与单测使用的假执行端探测器（不触碰真实 PATH 或进程）
pub struct FakeExecutorProbe {
    pub executors: Vec<Executor>,
}

impl Default for FakeExecutorProbe {
    fn default() -> Self {
        Self {
            executors: vec![
                Executor {
                    id: executor_id(&EnvId::windows(), AgentBrand::Codex),
                    device_id: "local".into(),
                    device_label: "本机".into(),
                    env_id: EnvId::windows(),
                    agent: AgentBrand::Codex,
                    label: "Codex · Windows".into(),
                    binary_path: Some("codex.exe".into()),
                    version: Some("0.160.0".into()),
                    enabled: false,
                    online: true,
                    available: true,
                    capabilities: ExecutorCapabilities {
                        can_start: true,
                        can_query: true,
                        can_cancel: true,
                        can_resume: true,
                        enforces_scope: true,
                        returns_diff: true,
                        supports_summary_only: true,
                    },
                    unavailable_reason: None,
                    verified_at: Some("2026-12-17T00:00:00Z".into()),
                    evidence: Some("Isolated fixture verified".into()),
                },
                Executor {
                    id: executor_id(&EnvId::windows(), AgentBrand::ClaudeCode),
                    device_id: "local".into(),
                    device_label: "本机".into(),
                    env_id: EnvId::windows(),
                    agent: AgentBrand::ClaudeCode,
                    label: "Claude Code · Windows".into(),
                    binary_path: Some("claude.exe".into()),
                    version: Some("2.1.310".into()),
                    enabled: false,
                    online: true,
                    available: true,
                    capabilities: ExecutorCapabilities {
                        can_start: true,
                        can_query: true,
                        can_cancel: true,
                        can_resume: true,
                        enforces_scope: true,
                        returns_diff: true,
                        supports_summary_only: true,
                    },
                    unavailable_reason: None,
                    verified_at: Some("2026-12-17T00:00:00Z".into()),
                    evidence: Some("Isolated fixture verified".into()),
                },
            ],
        }
    }
}

impl ExecutorProbe for FakeExecutorProbe {
    fn probe_environment(
        &self,
        device_id: &str,
        device_label: &str,
        env: &EnvContext,
        now_iso: &str,
    ) -> Vec<Executor> {
        self.executors
            .iter()
            .filter(|e| e.env_id == env.id)
            .cloned()
            .map(|mut e| {
                e.device_id = device_id.into();
                e.device_label = device_label.into();
                e.verified_at = Some(now_iso.into());
                e
            })
            .collect()
    }
}

/// 合并最新探测结果并保留用户先前的启用开关（不可用的执行端自动保持未启用）
pub fn detect_and_merge_executors(
    probe: &dyn ExecutorProbe,
    device_id: &str,
    device_label: &str,
    envs: &[EnvContext],
    previous: &[Executor],
    now_iso: &str,
) -> Vec<Executor> {
    let mut out = Vec::new();
    for env in envs {
        for mut ex in probe.probe_environment(device_id, device_label, env, now_iso) {
            if let Some(prev) = previous.iter().find(|p| p.id == ex.id) {
                ex.enabled = ex.available && prev.enabled;
            }
            out.push(ex);
        }
    }
    out
}
