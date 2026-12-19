//! P15d 服务只读详情：
//! - 按完整 64 位容器 ID 关联 cgroup v2 缓存指标、受限 Docker 生命周期事件与按需 SSH 只读元数据（严禁猜同名）；
//! - 禁止查询 `Config.Env`、`Cmd`、`Args` 或任何凭据文件（PRD §5.5、§8.9 #6）；
//! - 关注服务（`monitor_watched_services`）与资源「关键服务」完全独立，绝不修改 `ServerAsset.services[].critical`；
//! - 按需限量读取服务日志（上限 200 行 / 64 KiB）并做凭据与密钥脱敏；
//! - 仅提供查看和筛选，绝不提供服务启停或重启操作。

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use regex::Regex;

use crate::db::Db;
use crate::model::asset::{ServerAsset, ServiceKind};
use crate::model::monitor::{
    ContainerRollupSample, MonitorHistoryQuery, ProbeCapabilityAvailability, ServiceHealthSnapshot,
    ServiceLogsRequest, ServiceLogsResponse, ServiceStateRecord, WatchedServiceKind,
};
use crate::monitor::lifecycle::{ProbeSshTransport, RemoteSshTarget};

pub const MAX_LOG_LINES: u32 = 200;
pub const MAX_LOG_BYTES: usize = 64 * 1024;

/// 验证服务名称或完整容器 ID 仅包含安全字符，杜绝任何 shell 注入。
pub fn is_safe_service_ref(raw: &str) -> bool {
    let trimmed = raw.trim();
    !trimmed.is_empty()
        && trimmed.len() <= 128
        && !trimmed.starts_with('-')
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'@' | b':'))
}

/// 严格拒绝将原始 Docker 控制套接字作为增强事件源，确保探针绝不获得 Docker 完整控制权（PRD §8.9 #7）。
pub fn is_allowed_docker_events_source(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() || s.len() > 256 {
        return false;
    }
    let lower = s.to_ascii_lowercase();
    if lower.contains("docker.sock") || lower.contains("podman.sock") {
        return false;
    }
    lower == "journald"
        || lower.starts_with("http://127.0.0.1:")
        || lower.starts_with("http://localhost:")
        || lower.starts_with("file://")
}

/// 日志行脱敏：剥离 Bearer/Token/Password/Secret/Private Key 片段，返回脱敏后文本及命中次数。
pub fn redact_log_line(line: &str) -> (String, u32) {
    let patterns: &[(&str, &str)] = &[
        (
            r"(?i)(authorization\s*[:=]\s*bearer\s+)[A-Za-z0-9._\-+/=]{8,}",
            "${1}[REDACTED]",
        ),
        (
            r"(?i)\b(password|passwd|pwd|secret|api[_-]?key|access[_-]?token|refresh[_-]?token|private[_-]?key)\s*[:=]\s*([^\s,;'\x22]{3,})",
            "${1}=[REDACTED]",
        ),
        (r"\b(ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{16,}\b", "[REDACTED_TOKEN]"),
        (r"\b(sk-[A-Za-z0-9_\-]{16,})\b", "[REDACTED_KEY]"),
        (r"\b(AKIA[0-9A-Z]{16})\b", "[REDACTED_AWS_KEY]"),
        (r"-----BEGIN [A-Z ]*PRIVATE KEY-----", "[REDACTED_PRIVATE_KEY]"),
    ];
    let mut out = line.to_string();
    let mut count = 0u32;
    for (pat, repl) in patterns {
        if let Ok(re) = Regex::new(pat) {
            let matches = re.find_iter(&out).count() as u32;
            if matches > 0 {
                count = count.saturating_add(matches);
                out = re.replace_all(&out, *repl).into_owned();
            }
        }
    }
    (out, count)
}

#[derive(Debug, Clone)]
pub struct ParsedDockerContainer {
    pub container_id: String,
    pub name: String,
    pub image: String,
    pub state: String,
    pub exit_code: Option<i32>,
    pub restart_count: Option<u32>,
    pub health_status: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ParsedSystemdUnit {
    pub unit_name: String,
    pub active_state: String,
    pub sub_state: String,
    pub result: Option<String>,
    pub exec_main_status: Option<i32>,
    pub n_restarts: Option<u32>,
}

/// 构造单次只读 SSH 服务元数据查询脚本（绝不读取 `Config.Env` 或敏感命令行参数）。
pub fn build_readonly_service_inspect_script() -> &'static str {
    r#"set -u
echo "===DOCKER_START==="
if command -v docker >/dev/null 2>&1; then
  IDS=$(docker ps -a -q --no-trunc 2>/tmp/cl_docker_err.$$)
  RC=$?
  if [ "$RC" -ne 0 ]; then
    ERR=$(tr '\n' ' ' < /tmp/cl_docker_err.$$ 2>/dev/null || true)
    rm -f /tmp/cl_docker_err.$$
    echo "DOCKER_ERR:$ERR"
  else
    rm -f /tmp/cl_docker_err.$$
    if [ -n "$IDS" ]; then
      docker inspect --format '{{.Id}}	{{.Name}}	{{.Config.Image}}	{{.State.Status}}	{{.State.ExitCode}}	{{.RestartCount}}	{{if .State.Health}}{{.State.Health.Status}}{{else}}none{{end}}' $IDS 2>/dev/null || true
    fi
  fi
else
  echo "DOCKER_UNAVAILABLE"
fi
echo "===SYSTEMD_START==="
if command -v systemctl >/dev/null 2>&1; then
  systemctl list-units --type=service --all --no-legend --plain 2>/dev/null | head -n 80 | while read -r unit load active sub rest; do
    [ -n "$unit" ] || continue
    printf '%s\t%s\t%s\n' "$unit" "$active" "$sub"
  done
else
  echo "SYSTEMD_UNAVAILABLE"
fi
"#
}

pub fn parse_readonly_service_inspect_output(
    stdout: &str,
) -> (
    Vec<ParsedDockerContainer>,
    ProbeCapabilityAvailability,
    Option<String>,
    Vec<ParsedSystemdUnit>,
    ProbeCapabilityAvailability,
) {
    let mut section = "";
    let mut containers = Vec::new();
    let mut docker_avail = ProbeCapabilityAvailability::Available;
    let mut docker_reason: Option<String> = None;
    let mut units = Vec::new();
    let mut systemd_avail = ProbeCapabilityAvailability::Available;

    for raw in stdout.lines() {
        let line = raw.trim();
        if line == "===DOCKER_START===" {
            section = "docker";
            continue;
        }
        if line == "===SYSTEMD_START===" {
            section = "systemd";
            continue;
        }
        if line.is_empty() {
            continue;
        }
        match section {
            "docker" => {
                if line == "DOCKER_UNAVAILABLE" {
                    docker_avail = ProbeCapabilityAvailability::Unavailable;
                    docker_reason = Some("docker-not-installed".into());
                } else if let Some(err) = line.strip_prefix("DOCKER_ERR:") {
                    let lower = err.to_ascii_lowercase();
                    if lower.contains("permission denied") || lower.contains("got permission denied") {
                        docker_avail = ProbeCapabilityAvailability::PermissionDenied;
                        docker_reason = Some("docker-permission-denied".into());
                    } else {
                        docker_avail = ProbeCapabilityAvailability::Unavailable;
                        docker_reason = Some("docker-unavailable".into());
                    }
                } else {
                    let parts: Vec<&str> = line.split('\t').collect();
                    if parts.len() >= 7 {
                        let cid = parts[0].trim().to_string();
                        if cid.len() >= 12 {
                            containers.push(ParsedDockerContainer {
                                container_id: cid,
                                name: parts[1].trim().trim_start_matches('/').to_string(),
                                image: parts[2].trim().to_string(),
                                state: parts[3].trim().to_string(),
                                exit_code: parts[4].trim().parse::<i32>().ok(),
                                restart_count: parts[5].trim().parse::<u32>().ok(),
                                health_status: match parts[6].trim() {
                                    "" | "none" | "<no value>" => None,
                                    other => Some(other.to_string()),
                                },
                            });
                        }
                    }
                }
            }
            "systemd" => {
                if line == "SYSTEMD_UNAVAILABLE" {
                    systemd_avail = ProbeCapabilityAvailability::Unavailable;
                } else {
                    let parts: Vec<&str> = line.split('\t').collect();
                    if parts.len() >= 3 {
                        units.push(ParsedSystemdUnit {
                            unit_name: parts[0].trim().to_string(),
                            active_state: parts[1].trim().to_string(),
                            sub_state: parts[2].trim().to_string(),
                            result: None,
                            exec_main_status: None,
                            n_restarts: None,
                        });
                    }
                }
            }
            _ => {}
        }
    }

    (containers, docker_avail, docker_reason, units, systemd_avail)
}

/// 合并本地缓存（cgroup v2 容器指标、systemd 状态记录、关注集合、关键服务标记）与可选 SSH 实时元数据，
/// 严格按完整 64 位容器 ID 关联，绝不跨同名重建容器混淆实例指标。
pub fn inspect_server_services(
    db: &Db,
    server: &ServerAsset,
    transport: Option<&dyn ProbeSshTransport>,
    target: Option<&RemoteSshTarget>,
    refresh_ssh_metadata: bool,
) -> Vec<ServiceHealthSnapshot> {
    let now_ms = crate::time::now_secs() * 1000;
    let history = db
        .query_monitor_history(&MonitorHistoryQuery {
            asset_id: server.id.clone(),
            from_ms: now_ms - 86_400_000,
            to_ms: now_ms + 60_000,
            include_containers: true,
            include_services: true,
            include_events: false,
        })
        .ok();

    let status = db.get_server_monitor(&server.id).ok().flatten();
    let cgroup_avail = status
        .as_ref()
        .and_then(|s| s.capabilities.as_ref())
        .map(|c| c.cgroup_v2)
        .unwrap_or(ProbeCapabilityAvailability::Unavailable);
    let systemd_cap = status
        .as_ref()
        .and_then(|s| s.capabilities.as_ref())
        .map(|c| c.systemd_dbus)
        .unwrap_or(ProbeCapabilityAvailability::Unavailable);

    let watched_entries = db.list_watched_services(Some(&server.id)).unwrap_or_default();
    let watched_set: HashSet<(String, String)> = watched_entries
        .into_iter()
        .filter(|w| w.watched)
        .map(|w| (w.kind.as_str().to_string(), w.name))
        .collect();

    let critical_docker: HashSet<String> = server
        .services
        .iter()
        .filter(|s| s.critical && s.kind == ServiceKind::Docker)
        .map(|s| s.name.clone())
        .collect();
    let critical_systemd: HashSet<String> = server
        .services
        .iter()
        .filter(|s| s.critical && s.kind == ServiceKind::Systemd)
        .map(|s| s.name.clone())
        .collect();

    // Latest cgroup v2 rollup metrics keyed strictly by full container_id
    let mut latest_cgroup_by_cid: HashMap<String, ContainerRollupSample> = HashMap::new();
    if let Some(ref h) = history {
        for c in &h.containers {
            let replace = latest_cgroup_by_cid
                .get(&c.container_id)
                .is_none_or(|prev| c.bucket_start_ms >= prev.bucket_start_ms);
            if replace {
                latest_cgroup_by_cid.insert(c.container_id.clone(), c.clone());
            }
        }
    }

    // Latest cached systemd record per unit
    let mut latest_systemd_by_unit: HashMap<String, ServiceStateRecord> = HashMap::new();
    if let Some(ref h) = history {
        for rec in &h.services {
            let replace = latest_systemd_by_unit
                .get(&rec.unit_name)
                .is_none_or(|prev| rec.observed_at_ms >= prev.observed_at_ms);
            if replace {
                latest_systemd_by_unit.insert(rec.unit_name.clone(), rec.clone());
            }
        }
    }

    // Optional on-demand SSH read-only metadata
    let mut ssh_containers = Vec::new();
    let mut ssh_docker_avail = ProbeCapabilityAvailability::Unavailable;
    let mut ssh_docker_reason: Option<String> = None;
    let mut ssh_units = Vec::new();
    if refresh_ssh_metadata
        && let (Some(tx), Some(tgt)) = (transport, target)
        && let Ok(out) = tx.run_remote(
            tgt,
            "sh -s",
            build_readonly_service_inspect_script().as_bytes(),
            Duration::from_secs(15),
        )
        && out.exit_code == 0
    {
        let stdout_str = String::from_utf8_lossy(&out.stdout);
        let (c, da, dr, u, _sa) = parse_readonly_service_inspect_output(&stdout_str);
        ssh_containers = c;
        ssh_docker_avail = da;
        ssh_docker_reason = dr;
        ssh_units = u;
    }

    let now_rfc = crate::time::now_rfc3339();
    let mut out = Vec::new();
    let mut matched_cids = HashSet::new();

    // 1. Docker containers from SSH metadata strictly matched by exact full container_id
    for c in ssh_containers {
        let cg = latest_cgroup_by_cid.get(&c.container_id);
        if cg.is_some() {
            matched_cids.insert(c.container_id.clone());
        }
        let metrics_avail = if cg.is_some() {
            ProbeCapabilityAvailability::Available
        } else {
            cgroup_avail
        };
        let unavailable_reason = if cg.is_none() {
            match cgroup_avail {
                ProbeCapabilityAvailability::PermissionDenied => Some("cgroup-v2-permission-denied".into()),
                ProbeCapabilityAvailability::Unavailable => Some("cgroup-v2-unavailable".into()),
                ProbeCapabilityAvailability::Available => Some("no-recent-cgroup-sample".into()),
            }
        } else {
            None
        };
        let exit_reason = match (c.state.as_str(), c.exit_code) {
            ("exited", Some(137)) => Some("SIGKILL / OOM (exit 137)".into()),
            ("exited", Some(code)) if code != 0 => Some(format!("exit-code {code}")),
            _ => None,
        };
        out.push(ServiceHealthSnapshot {
            asset_id: server.id.clone(),
            name: c.name.clone(),
            kind: WatchedServiceKind::Docker,
            instance_id: Some(c.container_id),
            state: c.state,
            sub_state: None,
            health_status: c.health_status,
            exit_code: c.exit_code,
            exit_reason,
            restart_count: c.restart_count,
            cpu_pct: cg.and_then(|m| m.cpu_avg_pct),
            mem_used_bytes: cg.map(|m| m.mem_used_avg_bytes),
            mem_limit_bytes: cg.and_then(|m| m.mem_limit_bytes),
            oom_kill_count: cg.map(|m| m.oom_kill_delta),
            image: Some(c.image),
            watched: watched_set.contains(&("docker".into(), c.name.clone())),
            critical: critical_docker.contains(&c.name),
            source: if cg.is_some() {
                "cgroup-v2+ssh-inspect".into()
            } else {
                "ssh-inspect".into()
            },
            observed_at: Some(now_rfc.clone()),
            metrics_availability: metrics_avail,
            unavailable_reason,
        });
    }

    // 2. Remaining cgroup v2 containers without SSH metadata: identify strictly by short ID, never fabricate health/exit/restarts
    for (cid, cg) in &latest_cgroup_by_cid {
        if matched_cids.contains(cid) {
            continue;
        }
        let short_name = cid.chars().take(12).collect::<String>();
        out.push(ServiceHealthSnapshot {
            asset_id: server.id.clone(),
            name: short_name.clone(),
            kind: WatchedServiceKind::Docker,
            instance_id: Some(cid.clone()),
            state: "unknown".into(),
            sub_state: None,
            health_status: Some("unavailable".into()),
            exit_code: None,
            exit_reason: None,
            restart_count: None,
            cpu_pct: cg.cpu_avg_pct,
            mem_used_bytes: Some(cg.mem_used_avg_bytes),
            mem_limit_bytes: cg.mem_limit_bytes,
            oom_kill_count: Some(cg.oom_kill_delta),
            image: None,
            watched: watched_set.contains(&("docker".into(), short_name)),
            critical: false,
            source: "cgroup-v2".into(),
            observed_at: Some(crate::time::format_rfc3339(cg.bucket_end_ms / 1000)),
            metrics_availability: ProbeCapabilityAvailability::Available,
            unavailable_reason: ssh_docker_reason.clone().or_else(|| {
                if ssh_docker_avail == ProbeCapabilityAvailability::PermissionDenied {
                    Some("docker-permission-denied".into())
                } else {
                    Some("ssh-metadata-not-fetched".into())
                }
            }),
        });
    }

    // 3. Systemd services from cached D-Bus records + SSH units
    let mut seen_units = HashSet::new();
    for (unit_name, rec) in &latest_systemd_by_unit {
        seen_units.insert(unit_name.clone());
        let exit_reason = rec.result.clone().filter(|r| r != "success");
        out.push(ServiceHealthSnapshot {
            asset_id: server.id.clone(),
            name: unit_name.clone(),
            kind: WatchedServiceKind::Systemd,
            instance_id: Some(unit_name.clone()),
            state: rec.active_state.clone(),
            sub_state: Some(rec.sub_state.clone()),
            health_status: None,
            exit_code: rec.exec_main_status,
            exit_reason,
            restart_count: rec.n_restarts,
            cpu_pct: None,
            mem_used_bytes: None,
            mem_limit_bytes: None,
            oom_kill_count: None,
            image: None,
            watched: watched_set.contains(&("systemd".into(), unit_name.clone())),
            critical: critical_systemd.contains(unit_name)
                || critical_systemd.contains(unit_name.trim_end_matches(".service")),
            source: rec.source.clone(),
            observed_at: Some(rec.observed_at.clone()),
            metrics_availability: systemd_cap,
            unavailable_reason: if systemd_cap == ProbeCapabilityAvailability::Available {
                None
            } else {
                Some("systemd-dbus-degraded".into())
            },
        });
    }
    for u in ssh_units {
        if seen_units.contains(&u.unit_name) {
            continue;
        }
        seen_units.insert(u.unit_name.clone());
        out.push(ServiceHealthSnapshot {
            asset_id: server.id.clone(),
            name: u.unit_name.clone(),
            kind: WatchedServiceKind::Systemd,
            instance_id: Some(u.unit_name.clone()),
            state: u.active_state,
            sub_state: Some(u.sub_state),
            health_status: None,
            exit_code: u.exec_main_status,
            exit_reason: u.result,
            restart_count: u.n_restarts,
            cpu_pct: None,
            mem_used_bytes: None,
            mem_limit_bytes: None,
            oom_kill_count: None,
            image: None,
            watched: watched_set.contains(&("systemd".into(), u.unit_name.clone())),
            critical: critical_systemd.contains(&u.unit_name)
                || critical_systemd.contains(u.unit_name.trim_end_matches(".service")),
            source: "ssh-systemctl".into(),
            observed_at: Some(now_rfc.clone()),
            metrics_availability: ProbeCapabilityAvailability::Available,
            unavailable_reason: None,
        });
    }

    // Sort: watched first, then failed/exited/unhealthy, then natural name order
    out.sort_by(|a, b| {
        b.watched
            .cmp(&a.watched)
            .then_with(|| is_service_abnormal(b).cmp(&is_service_abnormal(a)))
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    out
}

fn is_service_abnormal(s: &ServiceHealthSnapshot) -> bool {
    matches!(s.state.as_str(), "failed" | "exited" | "restarting" | "dead")
        || s.health_status.as_deref() == Some("unhealthy")
}

/// 按需通过单次只读 SSH 拉取限量并脱敏的服务日志（最多 200 行 / 64 KiB）。
pub fn fetch_readonly_service_logs(
    transport: &dyn ProbeSshTransport,
    target: &RemoteSshTarget,
    req: &ServiceLogsRequest,
) -> ServiceLogsResponse {
    let fetched_at = crate::time::now_rfc3339();
    let tail = req.tail_lines.unwrap_or(80).clamp(1, MAX_LOG_LINES);
    let target_ref = req
        .instance_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&req.name);

    if !is_safe_service_ref(target_ref) {
        return ServiceLogsResponse {
            asset_id: req.asset_id.clone(),
            kind: req.kind,
            name: req.name.clone(),
            lines: Vec::new(),
            truncated: false,
            redacted_count: 0,
            fetched_at,
            source: "ssh-logs".into(),
            error: Some("invalid-service-identifier".into()),
        };
    }

    let remote_cmd = match req.kind {
        WatchedServiceKind::Docker => format!("docker logs --tail {tail} --timestamps -- '{target_ref}' 2>&1"),
        WatchedServiceKind::Systemd => {
            format!("journalctl -u '{target_ref}' -n {tail} --no-pager -o short-iso 2>&1")
        }
    };

    match transport.run_remote(target, &remote_cmd, &[], Duration::from_secs(12)) {
        Ok(out) => {
            let combined_bytes = if out.stdout.is_empty() {
                &out.stderr
            } else {
                &out.stdout
            };
            let combined = String::from_utf8_lossy(combined_bytes);
            let mut lines = Vec::new();
            let mut total_bytes = 0usize;
            let mut truncated = false;
            let mut redacted_count = 0u32;

            for raw in combined.lines() {
                if lines.len() >= tail as usize || total_bytes >= MAX_LOG_BYTES {
                    truncated = true;
                    break;
                }
                let (clean, hits) = redact_log_line(raw);
                redacted_count = redacted_count.saturating_add(hits);
                total_bytes += clean.len() + 1;
                lines.push(clean);
            }
            let error = if out.exit_code != 0 {
                let lower = combined.to_ascii_lowercase();
                if lower.contains("permission denied") {
                    Some("permission-denied".into())
                } else {
                    Some(format!("exit-status-{}", out.exit_code))
                }
            } else {
                None
            };
            ServiceLogsResponse {
                asset_id: req.asset_id.clone(),
                kind: req.kind,
                name: req.name.clone(),
                lines,
                truncated,
                redacted_count,
                fetched_at,
                source: match req.kind {
                    WatchedServiceKind::Docker => "ssh-docker-logs".into(),
                    WatchedServiceKind::Systemd => "ssh-journalctl".into(),
                },
                error,
            }
        }
        Err(_) => ServiceLogsResponse {
            asset_id: req.asset_id.clone(),
            kind: req.kind,
            name: req.name.clone(),
            lines: Vec::new(),
            truncated: false,
            redacted_count: 0,
            fetched_at,
            source: "ssh-logs".into(),
            error: Some("ssh-unavailable".into()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_secrets_from_service_logs_and_rejects_raw_docker_sock() {
        let (clean, count) = redact_log_line(
            "2026-12-19T02:00:00Z INFO Authorization: Bearer eyJhbGciOiJIUzI1NiJ9 password=supersecret ghp_1234567890abcdef1234",
        );
        assert!(count >= 3);
        assert!(!clean.contains("eyJhbGciOiJIUzI1NiJ9"));
        assert!(!clean.contains("supersecret"));
        assert!(!clean.contains("ghp_1234567890abcdef1234"));

        assert!(!is_allowed_docker_events_source("/var/run/docker.sock"));
        assert!(!is_allowed_docker_events_source("unix:///run/docker.sock"));
        assert!(is_allowed_docker_events_source("journald"));
        assert!(is_allowed_docker_events_source("http://127.0.0.1:23750/events"));
    }

    #[test]
    fn validates_service_identifiers_against_shell_injection() {
        assert!(is_safe_service_ref("nginx.service"));
        assert!(is_safe_service_ref("openresty"));
        assert!(is_safe_service_ref(&"a".repeat(64)));
        assert!(!is_safe_service_ref("nginx; rm -rf /"));
        assert!(!is_safe_service_ref("--privileged"));
        assert!(!is_safe_service_ref("api$(whoami)"));
    }

    #[test]
    fn parses_readonly_docker_and_systemd_output_including_permission_denied() {
        let sample = "===DOCKER_START===\n\
            aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\t/openresty\topenresty:1.21\trunning\t0\t1\thealthy\n\
            bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\t/worker\tworker:1.0\texited\t137\t4\tnone\n\
            ===SYSTEMD_START===\n\
            nginx.service\tactive\trunning\n\
            api.service\tfailed\tfailed\n";
        let (containers, d_avail, d_reason, units, s_avail) = parse_readonly_service_inspect_output(sample);
        assert_eq!(d_avail, ProbeCapabilityAvailability::Available);
        assert!(d_reason.is_none());
        assert_eq!(containers.len(), 2);
        assert_eq!(containers[0].name, "openresty");
        assert_eq!(containers[0].health_status.as_deref(), Some("healthy"));
        assert_eq!(containers[1].exit_code, Some(137));
        assert_eq!(containers[1].health_status, None);
        assert_eq!(s_avail, ProbeCapabilityAvailability::Available);
        assert_eq!(units.len(), 2);

        let denied = "===DOCKER_START===\nDOCKER_ERR:permission denied while trying to connect\n===SYSTEMD_START===\nSYSTEMD_UNAVAILABLE\n";
        let (c2, da2, dr2, u2, sa2) = parse_readonly_service_inspect_output(denied);
        assert!(c2.is_empty());
        assert_eq!(da2, ProbeCapabilityAvailability::PermissionDenied);
        assert_eq!(dr2.as_deref(), Some("docker-permission-denied"));
        assert!(u2.is_empty());
        assert_eq!(sa2, ProbeCapabilityAvailability::Unavailable);
    }
}
