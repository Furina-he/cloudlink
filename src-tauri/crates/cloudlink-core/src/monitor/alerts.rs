//! P15c 异常告警去重、冷却合并、恢复区分与离线补传汇总引擎（PRD §6.2.1、§8.9 #5）。
//!
//! - 按 `event_id` 严格去重，重复同步永不重复弹窗；
//! - 同一 `(asset_id, kind, subject_id)` 在冷却窗（默认 300s）内合并计数，避免告警风暴；
//! - 明确区分异常事件与恢复事件（`ServiceRecovered` / `HostPressureRecovered`）；
//! - 退出/离线期间由探针保留的历史事件在重连回补时按时间段合并为 1 条摘要告警，不逐条刷屏；
//! - 仅输出资源名、事件类型与时间，严禁泄露命令、路径或凭据；点击通知仅定位事件，不执行任何变更。

use ulid::Ulid;

use crate::db::Db;
use crate::error::Result;
use crate::model::monitor::{
    MonitorAlert, MonitorAlertPrefs, MonitorEvent, MonitorEventKind, MonitorEventSeverity,
};

/// 离线回补与实时事件的默认分界缓冲（120 秒）：早于 `live_cutoff_ms` 的批量未见事件视为退出/离线期间补回。
pub const LIVE_EVENT_GRACE_MS: i64 = 120_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopNotificationMessage {
    pub alert_id: String,
    pub asset_id: String,
    pub event_id: String,
    pub observed_at_ms: i64,
    pub title: String,
    pub body: String,
    pub is_recovery: bool,
    pub is_backfill_summary: bool,
}

#[derive(Debug, Clone, Default)]
pub struct AlertEvaluationOutcome {
    pub created_or_updated: Vec<MonitorAlert>,
    pub notifications: Vec<DesktopNotificationMessage>,
    pub coalesced_count: usize,
    pub skipped_duplicates: usize,
}

fn is_alertable_event(ev: &MonitorEvent, prefs: &MonitorAlertPrefs) -> bool {
    match ev.kind {
        MonitorEventKind::CollectionGap
        | MonitorEventKind::SystemdWatchGap
        | MonitorEventKind::DockerEventsGap
        | MonitorEventKind::ContainerLifecycle => false,
        MonitorEventKind::ServiceRecovered | MonitorEventKind::HostPressureRecovered => prefs.notify_recovery,
        MonitorEventKind::BudgetTrimmed => ev.severity != MonitorEventSeverity::Info,
        _ => true,
    }
}

pub fn event_kind_label_zh(kind: MonitorEventKind) -> &'static str {
    match kind {
        MonitorEventKind::HostReboot => "主机重启",
        MonitorEventKind::HostOom => "主机内存耗尽 (OOM)",
        MonitorEventKind::ContainerOom => "容器触发 OOM",
        MonitorEventKind::ServiceFailed => "服务异常退出",
        MonitorEventKind::ServiceRestarted => "服务重启",
        MonitorEventKind::ServiceStopped => "服务已停止",
        MonitorEventKind::ServiceRecovered => "服务已恢复",
        MonitorEventKind::HostCpuHigh => "CPU 持续高压",
        MonitorEventKind::HostMemoryHigh => "内存持续高压",
        MonitorEventKind::HostDiskHigh => "磁盘空间高压",
        MonitorEventKind::HostPressureRecovered => "资源压力已恢复",
        MonitorEventKind::CollectionGap => "采集断档",
        MonitorEventKind::SystemdWatchGap => "systemd 订阅中断",
        MonitorEventKind::DockerEventsGap => "容器事件流中断",
        MonitorEventKind::ContainerLifecycle => "容器状态变化",
        MonitorEventKind::BudgetTrimmed => "历史空间预算已裁剪",
    }
}

fn dedup_key_for(ev: &MonitorEvent) -> String {
    format!("{}:{}", ev.kind.as_str(), ev.subject_id)
}

fn format_notification_message(alert: &MonitorAlert) -> DesktopNotificationMessage {
    let label = event_kind_label_zh(alert.kind);
    let title = if alert.is_backfill_summary {
        format!("{} · 离线期间有 {} 条异常事件", alert.asset_name, alert.count)
    } else if alert.is_recovery {
        format!("{} · 已恢复：{}", alert.asset_name, label)
    } else {
        format!("{} · {}", alert.asset_name, label)
    };
    let body = if alert.is_backfill_summary {
        format!("重连后已补齐离线期间记录（最近：{}），点击查看时间线。", label)
    } else if alert.count > 1 {
        format!("{}（近期合并 {} 次）· 点击定位事件", alert.subject_id, alert.count)
    } else {
        format!("{} · 点击定位事件", alert.subject_id)
    };
    DesktopNotificationMessage {
        alert_id: alert.id.clone(),
        asset_id: alert.asset_id.clone(),
        event_id: alert.event_id.clone(),
        observed_at_ms: alert.observed_at_ms,
        title,
        body,
        is_recovery: alert.is_recovery,
        is_backfill_summary: alert.is_backfill_summary,
    }
}

/// 针对一次增量/全量同步落库的新事件，执行去重、冷却合并、离线回补汇总并生成待发送的 Windows 通知列表。
pub fn evaluate_monitor_alerts(
    db: &Db,
    asset_id: &str,
    asset_name: &str,
    events: &[MonitorEvent],
    live_cutoff_ms: i64,
    now_rfc3339: &str,
) -> Result<AlertEvaluationOutcome> {
    let mut outcome = AlertEvaluationOutcome::default();
    if events.is_empty() {
        return Ok(outcome);
    }

    let tx = db.memory_transaction()?;
    let prefs = db.get_monitor_alert_prefs()?;
    let mut unseen: Vec<&MonitorEvent> = Vec::new();
    for ev in events {
        if !is_alertable_event(ev, &prefs) {
            continue;
        }
        if db.has_monitor_alert_for_event(asset_id, &ev.event_id)? {
            outcome.skipped_duplicates += 1;
            continue;
        }
        unseen.push(ev);
    }
    if unseen.is_empty() {
        return Ok(outcome);
    }

    unseen.sort_by_key(|e| (e.observed_at_ms, e.seq));

    let mut backfill_batch: Vec<&MonitorEvent> = Vec::new();
    let mut live_batch: Vec<&MonitorEvent> = Vec::new();
    for ev in unseen {
        if ev.observed_at_ms < live_cutoff_ms {
            backfill_batch.push(ev);
        } else {
            live_batch.push(ev);
        }
    }

    // 1. 离线/退出期间补回的历史事件：超过 1 条时按时段合并为 1 条摘要通知，同时记录每条原事件避免再次触发
    if !backfill_batch.is_empty() {
        if backfill_batch.len() > 1 && prefs.backfill_summary_enabled {
            let first = backfill_batch.first().expect("non-empty");
            let last = backfill_batch.last().expect("non-empty");
            let max_severity = if backfill_batch
                .iter()
                .any(|e| e.severity == MonitorEventSeverity::Critical)
            {
                MonitorEventSeverity::Critical
            } else if backfill_batch
                .iter()
                .any(|e| e.severity == MonitorEventSeverity::Warning)
            {
                MonitorEventSeverity::Warning
            } else {
                MonitorEventSeverity::Info
            };
            let alert = MonitorAlert {
                id: format!("alt_{}", Ulid::generate()),
                asset_id: asset_id.to_string(),
                asset_name: asset_name.to_string(),
                event_id: last.event_id.clone(),
                dedup_key: format!("backfill:{}:{}", first.observed_at_ms, last.observed_at_ms),
                kind: last.kind,
                severity: max_severity,
                subject_type: last.subject_type.clone(),
                subject_id: last.subject_id.clone(),
                summary: format!("离线期间补回 {} 条异常事件", backfill_batch.len()),
                observed_at: last.observed_at.clone(),
                observed_at_ms: last.observed_at_ms,
                count: backfill_batch.len() as u32,
                is_recovery: false,
                is_backfill_summary: true,
                backfill_from_ms: Some(first.observed_at_ms),
                backfill_to_ms: Some(last.observed_at_ms),
                notified_os: false,
                acknowledged: false,
                created_at: now_rfc3339.to_string(),
            };
            db.upsert_monitor_alert(&alert)?;
            // 为其余事件写入已确认的去重占位，防止后续全量回补再次生成重复通知
            for ev in &backfill_batch {
                if ev.event_id == last.event_id {
                    continue;
                }
                let marker = MonitorAlert {
                    id: format!("alt_{}", Ulid::generate()),
                    asset_id: asset_id.to_string(),
                    asset_name: asset_name.to_string(),
                    event_id: ev.event_id.clone(),
                    dedup_key: format!("backfill-marker:{}", ev.event_id),
                    kind: ev.kind,
                    severity: ev.severity,
                    subject_type: ev.subject_type.clone(),
                    subject_id: ev.subject_id.clone(),
                    summary: ev.summary.clone(),
                    observed_at: ev.observed_at.clone(),
                    observed_at_ms: ev.observed_at_ms,
                    count: 1,
                    is_recovery: ev.kind.is_recovery(),
                    is_backfill_summary: false,
                    backfill_from_ms: None,
                    backfill_to_ms: None,
                    notified_os: false,
                    acknowledged: true,
                    created_at: now_rfc3339.to_string(),
                };
                db.upsert_monitor_alert(&marker)?;
            }
            if prefs.enabled {
                outcome.notifications.push(format_notification_message(&alert));
            }
            outcome.created_or_updated.push(alert);
        } else {
            // 仅 1 条离线事件或用户关闭了汇总：照常规去重落库
            live_batch.extend(backfill_batch);
            live_batch.sort_by_key(|e| (e.observed_at_ms, e.seq));
        }
    }

    // 2. 实时新事件：按 (asset_id, kind, subject_id) 冷却窗去重合并
    let cooldown_ms = (prefs.cooldown_secs as i64).saturating_mul(1000);
    for ev in live_batch {
        let dedup_key = dedup_key_for(ev);
        let since_ms = ev.observed_at_ms.saturating_sub(cooldown_ms);
        if let Some(mut existing) = db.find_recent_alert_by_dedup_key(asset_id, &dedup_key, since_ms, ev.observed_at_ms)? {
            // Keep the original event ID, time and summary paired with the toast. Count within that fixed window.
            existing.count = existing.count.saturating_add(1);
            db.upsert_monitor_alert(&existing)?;
            // 仍登记当前 event_id 的去重记录（静默，不再次推送桌面通知）
            if ev.event_id != existing.event_id {
                let shadow = MonitorAlert {
                    id: format!("alt_{}", Ulid::generate()),
                    asset_id: asset_id.to_string(),
                    asset_name: asset_name.to_string(),
                    event_id: ev.event_id.clone(),
                    dedup_key: format!("coalesced:{dedup_key}"),
                    kind: ev.kind,
                    severity: ev.severity,
                    subject_type: ev.subject_type.clone(),
                    subject_id: ev.subject_id.clone(),
                    summary: ev.summary.clone(),
                    observed_at: ev.observed_at.clone(),
                    observed_at_ms: ev.observed_at_ms,
                    count: 1,
                    is_recovery: ev.kind.is_recovery(),
                    is_backfill_summary: false,
                    backfill_from_ms: None,
                    backfill_to_ms: None,
                    notified_os: false,
                    acknowledged: true,
                    created_at: now_rfc3339.to_string(),
                };
                db.upsert_monitor_alert(&shadow)?;
            }
            outcome.coalesced_count += 1;
            if let Some(slot) = outcome.created_or_updated.iter_mut().find(|a| a.id == existing.id) {
                *slot = existing;
            } else {
                outcome.created_or_updated.push(existing);
            }
            continue;
        }

        let alert = MonitorAlert {
            id: format!("alt_{}", Ulid::generate()),
            asset_id: asset_id.to_string(),
            asset_name: asset_name.to_string(),
            event_id: ev.event_id.clone(),
            dedup_key,
            kind: ev.kind,
            severity: ev.severity,
            subject_type: ev.subject_type.clone(),
            subject_id: ev.subject_id.clone(),
            summary: ev.summary.clone(),
            observed_at: ev.observed_at.clone(),
            observed_at_ms: ev.observed_at_ms,
            count: 1,
            is_recovery: ev.kind.is_recovery(),
            is_backfill_summary: false,
            backfill_from_ms: None,
            backfill_to_ms: None,
            notified_os: false,
            acknowledged: false,
            created_at: now_rfc3339.to_string(),
        };
        db.upsert_monitor_alert(&alert)?;
        if prefs.enabled {
            outcome.notifications.push(format_notification_message(&alert));
        }
        outcome.created_or_updated.push(alert);
    }

    tx.commit()?;
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::asset::Asset;
    use crate::testkit;

    fn sample_event(id: &str, kind: MonitorEventKind, subject: &str, ts_ms: i64) -> MonitorEvent {
        MonitorEvent {
            event_id: id.into(),
            seq: 1,
            kind,
            severity: if kind.is_recovery() {
                MonitorEventSeverity::Info
            } else {
                MonitorEventSeverity::Critical
            },
            subject_type: "service".into(),
            subject_id: subject.into(),
            source: "systemd-dbus".into(),
            observed_at: crate::time::format_rfc3339(ts_ms / 1000),
            observed_at_ms: ts_ms,
            summary: format!("{}:{subject}", kind.as_str()),
            detail: None,
            value: Some(1.0),
            threshold: None,
            resolved_at_ms: None,
        }
    }

    #[test]
    fn deduplicates_coalesces_distinguishes_recovery_and_summarizes_offline_backfill() {
        let db = Db::open_in_memory().expect("db");
        let srv = testkit::hk_edge();
        let asset_id = srv.id.clone();
        db.upsert_asset(&Asset::Vps(srv)).expect("upsert");

        let live_cutoff = 1_760_000_000_000i64;
        // 1. Offline backfill of 3 events before live_cutoff collapses into 1 summary notification
        let offline = vec![
            sample_event("off-1", MonitorEventKind::HostMemoryHigh, "memory", live_cutoff - 3_600_000),
            sample_event("off-2", MonitorEventKind::HostOom, "host", live_cutoff - 3_540_000),
            sample_event("off-3", MonitorEventKind::ServiceFailed, "nginx.service", live_cutoff - 3_480_000),
        ];
        let res1 = evaluate_monitor_alerts(&db, &asset_id, "香港边缘节点", &offline, live_cutoff, "2026-12-19T08:00:00Z")
            .expect("eval offline");
        assert_eq!(res1.notifications.len(), 1);
        assert!(res1.notifications[0].is_backfill_summary);
        assert!(res1.notifications[0].title.contains("3 条异常事件"));

        // Replaying exact same offline events produces 0 notifications
        let res1_dup =
            evaluate_monitor_alerts(&db, &asset_id, "香港边缘节点", &offline, live_cutoff, "2026-12-19T08:01:00Z")
                .expect("eval dup");
        assert_eq!(res1_dup.notifications.len(), 0);
        assert_eq!(res1_dup.skipped_duplicates, 3);

        // 2. Live events: two ServiceFailed for same unit within 300s cooldown coalesce into 1 notification;
        //    followed by ServiceRecovered emits a distinct recovery notification!
        let live = vec![
            sample_event("live-1", MonitorEventKind::ServiceFailed, "api.service", live_cutoff + 10_000),
            sample_event("live-2", MonitorEventKind::ServiceFailed, "api.service", live_cutoff + 60_000),
            sample_event("live-3", MonitorEventKind::ServiceRecovered, "api.service", live_cutoff + 90_000),
        ];
        let res2 = evaluate_monitor_alerts(&db, &asset_id, "香港边缘节点", &live, live_cutoff, "2026-12-19T08:02:00Z")
            .expect("eval live");
        assert_eq!(res2.coalesced_count, 1);
        assert_eq!(res2.notifications.len(), 2);
        assert!(!res2.notifications[0].is_recovery);
        assert!(res2.notifications[1].is_recovery);
        assert_eq!(res2.notifications[0].event_id, "live-1");
        assert_eq!(res2.notifications[1].event_id, "live-3");
        let grouped = &res2.created_or_updated[0];
        assert_eq!(grouped.observed_at_ms, live[0].observed_at_ms);
        assert_eq!(grouped.count, 2);
        let unread = db.list_monitor_alerts(None, 3).unwrap();
        assert!(unread.iter().all(|alert| !alert.acknowledged));
        db.acknowledge_monitor_alert(&grouped.id).unwrap();
        let notified = db.mark_monitor_notified(&grouped.id).unwrap().unwrap();
        assert!(notified.acknowledged && notified.notified_os);
        assert_eq!(db.acknowledge_all_monitor_alerts(None).unwrap(), 2);
        assert!(db.list_monitor_alerts(None, 5).unwrap().iter().all(|a| a.acknowledged));
    }

    #[test]
    fn disabled_prefs_records_alerts_without_dispatching_os_notifications() {
        let db = Db::open_in_memory().expect("db");
        let srv = testkit::hk_edge();
        let asset_id = srv.id.clone();
        db.upsert_asset(&Asset::Vps(srv)).expect("upsert");

        db.put_monitor_alert_prefs(&MonitorAlertPrefs {
            enabled: false,
            ..MonitorAlertPrefs::default()
        })
        .expect("disable alerts");

        let ts = 1_760_000_500_000i64;
        let evs = vec![sample_event("quiet-1", MonitorEventKind::HostOom, "host", ts)];
        let res = evaluate_monitor_alerts(&db, &asset_id, "香港边缘节点", &evs, ts - 10_000, "2026-12-19T08:05:00Z")
            .expect("eval");
        assert!(res.notifications.is_empty(), "OS notifications must be suppressed when disabled");
        assert_eq!(res.created_or_updated.len(), 1, "timeline alert record must still persist");
    }
}
