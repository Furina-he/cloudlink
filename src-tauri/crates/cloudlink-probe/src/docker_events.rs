//! P15d 可选增强容器生命周期事件采集器（受限只读事件源，严禁直接连接原始 `docker.sock`）。
//!
//! - 仅接受只读事件流（受限 JSONL 事件代理 / journald 结构化事件），明确拒绝 `/var/run/docker.sock`、`/run/docker.sock`；
//! - 严格按完整 64 位容器 ID 归属事件，同名容器删除重建后准确区分不同实例的退出、重启与健康状态变化；
//! - 记录事件流覆盖起点与断连缺口（`MonitorEventKind::DockerEventsGap` + `CollectionGap`）；
//! - 增强事件源不可用时静默保留基础 `cgroup v2` 与 `systemd` 采集，绝不阻断主机采集。

use crate::storage::ProbeStorage;
use std::collections::HashMap;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

use cloudlink_core::monitor_contract::{
    CollectionGap, ContainerLifecycleEvent, ContainerLifecycleEventKind, MonitorEvent, MonitorEventKind,
    MonitorEventSeverity, ProbeCapabilityAvailability,
};

#[derive(Debug, Clone)]
pub struct DockerEventTracker {
    source_label: String,
    availability: ProbeCapabilityAvailability,
    coverage_start_ms: Option<i64>,
    disconnected_since_ms: Option<i64>,
    last_instance_state: HashMap<String, String>,
    seq: i64,
}

impl Default for DockerEventTracker {
    fn default() -> Self {
        Self::new("docker-events-ro")
    }
}

impl DockerEventTracker {
    pub fn new(source_label: impl Into<String>) -> Self {
        Self {
            source_label: source_label.into(),
            availability: ProbeCapabilityAvailability::Unavailable,
            coverage_start_ms: None,
            disconnected_since_ms: None,
            last_instance_state: HashMap::new(),
            seq: 0,
        }
    }

    /// 拒绝原始 Docker/Podman 控制套接字路径，保证探针绝不获得 Docker 完整控制权（PRD §8.9 #7）。
    pub fn validate_restricted_source(source: &str) -> Result<(), String> {
        let trimmed = source.trim();
        let lower = trimmed.to_ascii_lowercase();
        if trimmed.is_empty() {
            return Err("empty-docker-event-source".into());
        }
        if lower.contains("docker.sock") || lower.contains("podman.sock") {
            return Err("raw-docker-socket-forbidden".into());
        }
        if lower == "journald"
            || lower.starts_with("http://127.0.0.1:")
            || lower.starts_with("http://localhost:")
            || lower.starts_with("file://")
        {
            Ok(())
        } else {
            Err("unsupported-docker-event-source".into())
        }
    }

    pub fn availability(&self) -> ProbeCapabilityAvailability {
        self.availability
    }

    pub fn coverage_start_ms(&self) -> Option<i64> {
        self.coverage_start_ms
    }

    pub fn mark_connected(&mut self, now_ms: i64) -> (Vec<MonitorEvent>, Vec<CollectionGap>) {
        self.availability = ProbeCapabilityAvailability::Available;
        if self.coverage_start_ms.is_none() {
            self.coverage_start_ms = Some(now_ms);
        }
        let mut events = Vec::new();
        let mut gaps = Vec::new();
        if let Some(down_since) = self.disconnected_since_ms.take()
            && now_ms > down_since
        {
            self.seq += 1;
            let duration_secs = ((now_ms - down_since) / 1000).max(1) as u64;
            gaps.push(CollectionGap {
                gap_id: format!("gap:docker:{down_since}:{now_ms}"),
                seq: self.seq,
                start_ms: down_since,
                end_ms: now_ms,
                duration_secs,
                reason: "docker-events-disconnected".into(),
                source: self.source_label.clone(),
            });
            events.push(MonitorEvent {
                event_id: format!("docker-gap:{down_since}:{now_ms}"),
                seq: self.seq,
                kind: MonitorEventKind::DockerEventsGap,
                severity: MonitorEventSeverity::Warning,
                subject_type: "docker".into(),
                subject_id: "events".into(),
                source: self.source_label.clone(),
                observed_at: format_rfc3339_ms(now_ms),
                observed_at_ms: now_ms,
                summary: format!("docker-events-gap:{duration_secs}s"),
                detail: Some(format!("from={down_since} to={now_ms}")),
                value: Some(duration_secs as f64),
                threshold: None,
                resolved_at_ms: Some(now_ms),
            });
        }
        (events, gaps)
    }

    pub fn mark_disconnected(&mut self, now_ms: i64, permission_denied: bool) {
        self.availability = if permission_denied {
            ProbeCapabilityAvailability::PermissionDenied
        } else {
            ProbeCapabilityAvailability::Unavailable
        };
        if self.disconnected_since_ms.is_none() {
            self.disconnected_since_ms = Some(now_ms);
        }
    }

    /// 解析一条 Docker 只读事件 JSON（兼容 Docker Engine `/events` 只读代理输出）并按完整 64 位容器 ID 归属生命周期。
    pub fn ingest_json_line(&mut self, line: &str) -> Option<(ContainerLifecycleEvent, Option<MonitorEvent>)> {
        let v: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
        let ev_type = v.get("Type").and_then(|x| x.as_str()).unwrap_or("");
        if ev_type != "container" {
            return None;
        }
        let actor = v.get("Actor")?;
        let container_id = actor
            .get("ID")
            .and_then(|x| x.as_str())
            .or_else(|| v.get("id").and_then(|x| x.as_str()))?
            .trim()
            .to_string();
        if container_id.len() != 64 || !container_id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let action = v
            .get("Action")
            .and_then(|x| x.as_str())
            .or_else(|| v.get("status").and_then(|x| x.as_str()))?;
        let attrs = actor.get("Attributes");
        let container_name = attrs
            .and_then(|a| a.get("name"))
            .and_then(|x| x.as_str())
            .map(|s| s.trim_start_matches('/').to_string());
        let image = attrs
            .and_then(|a| a.get("image"))
            .and_then(|x| x.as_str())
            .map(str::to_string);
        let exit_code = attrs
            .and_then(|a| a.get("exitCode"))
            .and_then(|x| x.as_str())
            .and_then(|s| s.parse::<i32>().ok());

        let observed_at_ms = v
            .get("timeNano")
            .and_then(|x| x.as_i64())
            .map(|ns| ns / 1_000_000)
            .or_else(|| v.get("time").and_then(|x| x.as_i64()).and_then(|s| s.checked_mul(1000)))?;

        let (kind, health_status) = match action {
            "create" => (ContainerLifecycleEventKind::Create, None),
            "start" => (ContainerLifecycleEventKind::Start, None),
            "die" => (ContainerLifecycleEventKind::Die, None),
            "oom" => (ContainerLifecycleEventKind::Oom, None),
            "restart" => (ContainerLifecycleEventKind::Restart, None),
            "destroy" => (ContainerLifecycleEventKind::Destroy, None),
            "health_status: healthy" => (ContainerLifecycleEventKind::HealthHealthy, Some("healthy".to_string())),
            "health_status: unhealthy" => (
                ContainerLifecycleEventKind::HealthUnhealthy,
                Some("unhealthy".to_string()),
            ),
            _ => return None,
        };

        self.availability = ProbeCapabilityAvailability::Available;
        if self.coverage_start_ms.is_none() {
            self.coverage_start_ms = Some(observed_at_ms);
        }

        self.seq += 1;
        let observed_at = format_rfc3339_ms(observed_at_ms);
        let short_cid: String = container_id.chars().take(12).collect();
        let display_subject = match container_name.as_deref() {
            Some(n) if !n.is_empty() => format!("{n}@{short_cid}"),
            _ => short_cid,
        };
        let timestamp = v.get("timeNano").and_then(|v| v.as_i64()).unwrap_or(observed_at_ms);
        let event_id = format!("ctr:{}:{}:{}", container_id, kind.as_str(), timestamp);

        let prev_state = self
            .last_instance_state
            .insert(container_id.clone(), kind.as_str().to_string());

        let monitor_event = match kind {
            ContainerLifecycleEventKind::Oom => Some(MonitorEvent {
                event_id: format!("ev:{event_id}"),
                seq: self.seq,
                kind: MonitorEventKind::ContainerOom,
                severity: MonitorEventSeverity::Critical,
                subject_type: "container".into(),
                subject_id: display_subject,
                source: self.source_label.clone(),
                observed_at: observed_at.clone(),
                observed_at_ms,
                summary: format!("container-oom:{container_id}"),
                detail: image.as_ref().map(|img| format!("image={img}")),
                value: Some(1.0),
                threshold: Some(1.0),
                resolved_at_ms: None,
            }),
            ContainerLifecycleEventKind::Die => {
                let code = exit_code.unwrap_or(0);
                let is_failure = code != 0;
                Some(MonitorEvent {
                    event_id: format!("ev:{event_id}"),
                    seq: self.seq,
                    kind: if is_failure {
                        MonitorEventKind::ServiceFailed
                    } else {
                        MonitorEventKind::ServiceStopped
                    },
                    severity: if is_failure {
                        MonitorEventSeverity::Critical
                    } else {
                        MonitorEventSeverity::Info
                    },
                    subject_type: "container".into(),
                    subject_id: display_subject,
                    source: self.source_label.clone(),
                    observed_at: observed_at.clone(),
                    observed_at_ms,
                    summary: format!("container-die:exit={code}"),
                    detail: Some(format!("containerId={container_id} exitCode={code}")),
                    value: Some(f64::from(code)),
                    threshold: None,
                    resolved_at_ms: None,
                })
            }
            ContainerLifecycleEventKind::Restart => Some(MonitorEvent {
                event_id: format!("ev:{event_id}"),
                seq: self.seq,
                kind: MonitorEventKind::ServiceRestarted,
                severity: MonitorEventSeverity::Warning,
                subject_type: "container".into(),
                subject_id: display_subject,
                source: self.source_label.clone(),
                observed_at: observed_at.clone(),
                observed_at_ms,
                summary: format!("container-restarted:{container_id}"),
                detail: Some(format!("containerId={container_id}")),
                value: Some(1.0),
                threshold: None,
                resolved_at_ms: None,
            }),
            ContainerLifecycleEventKind::HealthUnhealthy => Some(MonitorEvent {
                event_id: format!("ev:{event_id}"),
                seq: self.seq,
                kind: MonitorEventKind::ServiceFailed,
                severity: MonitorEventSeverity::Warning,
                subject_type: "container".into(),
                subject_id: display_subject,
                source: self.source_label.clone(),
                observed_at: observed_at.clone(),
                observed_at_ms,
                summary: "container-health:unhealthy".into(),
                detail: Some(format!("containerId={container_id}")),
                value: Some(1.0),
                threshold: None,
                resolved_at_ms: None,
            }),
            ContainerLifecycleEventKind::HealthHealthy => {
                if prev_state.as_deref() == Some("health-unhealthy") || prev_state.as_deref() == Some("die") {
                    Some(MonitorEvent {
                        event_id: format!("ev:{event_id}"),
                        seq: self.seq,
                        kind: MonitorEventKind::ServiceRecovered,
                        severity: MonitorEventSeverity::Info,
                        subject_type: "container".into(),
                        subject_id: display_subject,
                        source: self.source_label.clone(),
                        observed_at: observed_at.clone(),
                        observed_at_ms,
                        summary: "container-health:healthy".into(),
                        detail: Some(format!("containerId={container_id}")),
                        value: Some(0.0),
                        threshold: None,
                        resolved_at_ms: Some(observed_at_ms),
                    })
                } else {
                    None
                }
            }
            ContainerLifecycleEventKind::Start => {
                if prev_state.as_deref() == Some("die") || prev_state.as_deref() == Some("oom") {
                    Some(MonitorEvent {
                        event_id: format!("ev:{event_id}"),
                        seq: self.seq,
                        kind: MonitorEventKind::ServiceRestarted,
                        severity: MonitorEventSeverity::Warning,
                        subject_type: "container".into(),
                        subject_id: display_subject,
                        source: self.source_label.clone(),
                        observed_at: observed_at.clone(),
                        observed_at_ms,
                        summary: "container-started-after-die".into(),
                        detail: Some(format!("containerId={container_id}")),
                        value: Some(1.0),
                        threshold: None,
                        resolved_at_ms: None,
                    })
                } else {
                    None
                }
            }
            ContainerLifecycleEventKind::Create | ContainerLifecycleEventKind::Destroy => None,
        };

        if kind == ContainerLifecycleEventKind::Destroy {
            self.last_instance_state.remove(&container_id);
        }
        let lifecycle = ContainerLifecycleEvent {
            event_id,
            container_id,
            container_name,
            image,
            kind,
            exit_code,
            health_status,
            source: self.source_label.clone(),
            observed_at,
            observed_at_ms,
        };
        Some((lifecycle, monitor_event))
    }
}

// Only consume an explicitly provisioned structured feed. Ordinary dockerd logs do not
// establish coverage and the service account never needs access to the engine socket.
fn journal() -> Command {
    let mut cmd = Command::new("journalctl");
    cmd.args([
        "--no-pager",
        "--quiet",
        "-t",
        "cloudlink-docker-events",
        "-o",
        "json",
        "--output-fields=MESSAGE",
    ])
    .stdin(Stdio::null())
    .stderr(Stdio::null())
    .stdout(Stdio::piped())
    .kill_on_drop(true);
    cmd
}

pub async fn verify_journal() -> Result<String, String> {
    let output = tokio::time::timeout(Duration::from_secs(4), journal().args(["-n", "16"]).output())
        .await
        .map_err(|_| "docker-source-timeout")?
        .map_err(|_| "docker-source-unavailable")?;
    if !output.status.success() {
        return Err("docker-source-unavailable".into());
    }
    let mut tracker = DockerEventTracker::default();
    for line in String::from_utf8_lossy(&output.stdout).lines().rev() {
        if let Ok(row) = serde_json::from_str::<serde_json::Value>(line)
            && let Some(cursor) = row["__CURSOR"].as_str()
            && row["MESSAGE"]
                .as_str()
                .and_then(|msg| tracker.ingest_json_line(msg))
                .is_some()
        {
            return Ok(cursor.to_owned());
        }
    }
    Err("docker-source-unavailable".into())
}

pub fn source_available(storage: &ProbeStorage) -> bool {
    storage.get_meta("docker_events").ok().flatten().as_deref() == Some("journald")
        && storage.get_meta("docker_connected").ok().flatten().as_deref() == Some("1")
}

async fn follow_journal(storage: &mut ProbeStorage, tracker: &mut DockerEventTracker) -> Result<(), String> {
    let cursor = storage.get_meta("docker_cursor")?.ok_or("docker-no-cursor")?;
    let mut child = journal()
        .args(["--follow", "--no-tail", "--after-cursor", &cursor])
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut lines = BufReader::new(child.stdout.take().ok_or("docker-no-stdout")?).lines();
    let mut poll = tokio::time::interval(Duration::from_secs(1));
    poll.tick().await;
    let mut connected = false;
    loop {
        tokio::select! {
            _ = poll.tick() => {
                if storage.get_meta("docker_events")?.as_deref() != Some("journald") { return Ok(()); }
                if !connected {
                    let now_ms = cloudlink_core::time::now_secs() * 1000;
                    let (events, gaps) = tracker.mark_connected(now_ms);
                    storage.commit_telemetry(&[], &[], &[], &events, &gaps)?;
                    storage.set_meta("docker_connected", "1")?;
                    storage.set_meta_if_missing("docker_coverage_start_ms", &now_ms.to_string())?;
                    connected = true;
                }
            }
            line = lines.next_line() => {
                let line = line.map_err(|e| e.to_string())?.ok_or("docker-stream-ended")?;
                let row: serde_json::Value = serde_json::from_str(&line).map_err(|_| "docker-invalid-entry")?;
                let next = row["__CURSOR"].as_str().ok_or("docker-no-cursor")?;
                if let Some((item, anomaly)) = row["MESSAGE"].as_str().and_then(|msg| tracker.ingest_json_line(msg)) {
                    storage.record_docker_event(&item, anomaly)?;
                }
                storage.set_meta("docker_cursor", next)?;
            }
        }
    }
}

pub async fn watch_journal(path: std::path::PathBuf) {
    let Ok(mut storage) = ProbeStorage::open_rw(&path) else {
        return;
    };
    let mut tracker = DockerEventTracker::new("journald");
    let _ = storage.set_meta("docker_connected", "0");
    loop {
        if storage.get_meta("docker_events").ok().flatten().as_deref() == Some("journald") {
            let result = follow_journal(&mut storage, &mut tracker).await;
            let _ = storage.set_meta("docker_connected", "0");
            if result.is_err() {
                tracker.mark_disconnected(cloudlink_core::time::now_secs() * 1000, false);
                tokio::time::sleep(Duration::from_secs(4)).await;
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

fn format_rfc3339_ms(ms: i64) -> String {
    // Pure integer UTC RFC3339 formatter without pulling chrono
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let hour = sod / 3600;
    let min = (sod % 3600) / 60;
    let sec = sod % 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}Z")
}
