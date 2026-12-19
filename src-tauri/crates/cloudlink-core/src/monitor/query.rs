//! P15f 本机 Skill CLI 与远程 MCP 共用的只读运行状况查询层（PRD §8.9 #6）。
//! - 严格按调用方授权的 `allowed_asset_ids` 过滤，确保越权资源、事件、站点与关联零泄漏；
//! - 同一时间窗口返回一致的来源、观测时间、覆盖率、样本与采集缺口。

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::db::Db;
use crate::error::Result;
use crate::model::monitor::{
    CollectionGap, EndpointOverviewItem, MonitorCloudLink, MonitorCoverageInfo, MonitorEvent, MonitorHistoryQuery,
    ProbeLifecycleState, TieredHostPoint,
};
use crate::monitor::endpoint::build_endpoint_overview;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorOverviewServerItem {
    pub asset_id: String,
    pub asset_name: String,
    pub state: ProbeLifecycleState,
    pub source: String,
    pub observed_at: Option<String>,
    pub cpu_pct: Option<f64>,
    pub mem_used_bytes: Option<u64>,
    pub mem_total_bytes: Option<u64>,
    pub disk_used_bytes: Option<u64>,
    pub disk_total_bytes: Option<u64>,
    pub uptime_secs: Option<u64>,
    pub recent_anomaly_count: usize,
    pub coverage: Option<MonitorCoverageInfo>,
    pub cloud_link: Option<MonitorCloudLink>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentMonitorOverview {
    pub queried_at: String,
    pub window_from_ms: i64,
    pub window_to_ms: i64,
    pub servers: Vec<MonitorOverviewServerItem>,
    pub endpoints: Vec<EndpointOverviewItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentMonitorHistoryWindow {
    pub asset_id: String,
    pub asset_name: String,
    pub from_ms: i64,
    pub to_ms: i64,
    pub source: String,
    pub cache_updated_at: Option<String>,
    pub coverage: Option<MonitorCoverageInfo>,
    pub overall_coverage_ratio: f64,
    pub points_count: usize,
    pub host_series: Vec<TieredHostPoint>,
    pub events: Vec<MonitorEvent>,
    pub gaps: Vec<CollectionGap>,
    pub cloud_link: Option<MonitorCloudLink>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentMonitorEventItem {
    pub asset_id: String,
    pub asset_name: String,
    pub event: MonitorEvent,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentMonitorGapItem {
    pub asset_id: String,
    pub asset_name: String,
    pub gap: CollectionGap,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentMonitorEventsWindow {
    pub from_ms: i64,
    pub to_ms: i64,
    pub events: Vec<AgentMonitorEventItem>,
    pub gaps: Vec<AgentMonitorGapItem>,
}

/// 按调用方授权资产范围构建一致的只读运行状况总览（本机 Skill CLI、远程 MCP、Hub 离机查询共用）。
pub fn query_authorized_monitor_overview(
    db: &Db,
    allowed_asset_ids: Option<&HashSet<String>>,
    window_hours: u32,
) -> Result<AgentMonitorOverview> {
    let now_ms = crate::time::now_secs() * 1000;
    let hours = i64::from(window_hours.clamp(1, 24 * 90));
    let from_ms = now_ms - hours * 3_600_000;
    query_authorized_monitor_overview_at(db, allowed_asset_ids, from_ms, now_ms)
}

/// 指定精确 `[from_ms, to_ms]` 时间窗口构建一致的只读运行状况总览，确保本机 Skill CLI 与远程 MCP 在同窗口返回相同证据与缺口。
pub fn query_authorized_monitor_overview_at(
    db: &Db,
    allowed_asset_ids: Option<&HashSet<String>>,
    from_ms: i64,
    to_ms: i64,
) -> Result<AgentMonitorOverview> {
    let now_ms = to_ms;

    let assets = db.list_assets()?;
    let links: std::collections::HashMap<String, MonitorCloudLink> = db
        .list_monitor_cloud_links()?
        .into_iter()
        .map(|l| (l.asset_id.clone(), l))
        .collect();

    let mut servers = Vec::new();
    for asset in assets {
        let Some(srv) = asset.as_server() else {
            continue;
        };
        if let Some(allow) = allowed_asset_ids
            && !allow.contains(&srv.id)
        {
            continue;
        }
        let st = db.get_server_monitor(&srv.id)?;
        let hist = db.query_monitor_history(&MonitorHistoryQuery {
            asset_id: srv.id.clone(),
            from_ms,
            to_ms: now_ms,
            include_containers: false,
            include_services: false,
            include_events: true,
        })?;
        let recent_anomaly_count = hist
            .events
            .iter()
            .filter(|e| !e.kind.is_recovery())
            .count();
        let sample = st.as_ref().and_then(|s| s.last_sample.as_ref());
        let cloud_link = links.get(&srv.id).and_then(|link| {
            // 仅在调用方同样有权看到关联云资产（或无限制本机调用）时返回云实例详情
            if allowed_asset_ids.is_none_or(|a| a.contains(&link.cli_asset_id)) {
                Some(link.clone())
            } else {
                None
            }
        });
        servers.push(MonitorOverviewServerItem {
            asset_id: srv.id.clone(),
            asset_name: srv.name.clone(),
            state: st
                .as_ref()
                .map(|s| s.state)
                .unwrap_or(ProbeLifecycleState::Disabled),
            source: sample
                .map(|s| s.source.clone())
                .unwrap_or_else(|| "none".into()),
            observed_at: st.as_ref().and_then(|s| s.last_sample_at.clone()),
            cpu_pct: sample.and_then(|s| s.cpu_usage_pct),
            mem_used_bytes: sample.map(|s| s.mem_used_bytes),
            mem_total_bytes: sample.map(|s| s.mem_total_bytes),
            disk_used_bytes: sample.map(|s| s.disk_root_used_bytes),
            disk_total_bytes: sample.map(|s| s.disk_root_total_bytes),
            uptime_secs: sample.map(|s| s.uptime_secs),
            recent_anomaly_count,
            coverage: hist.coverage.or_else(|| st.and_then(|s| s.coverage)),
            cloud_link,
        });
    }

    let all_endpoints = db.list_monitor_endpoints()?;
    let mut endpoints = Vec::new();
    for ep in all_endpoints {
        if let Some(allow) = allowed_asset_ids {
            let allowed = ep
                .asset_id
                .as_ref()
                .is_some_and(|aid| allow.contains(aid));
            if !allowed {
                continue;
            }
        }
        endpoints.push(build_endpoint_overview(db, ep, from_ms, now_ms)?);
    }

    Ok(AgentMonitorOverview {
        queried_at: crate::time::now_rfc3339(),
        window_from_ms: from_ms,
        window_to_ms: now_ms,
        servers,
        endpoints,
    })
}

/// 按调用方授权范围查询单台服务器在指定时间窗口内的分层指标、事件与采集缺口。
pub fn query_authorized_monitor_history(
    db: &Db,
    allowed_asset_ids: Option<&HashSet<String>>,
    asset_id: &str,
    from_ms: i64,
    to_ms: i64,
) -> Result<Option<AgentMonitorHistoryWindow>> {
    if let Some(allow) = allowed_asset_ids
        && !allow.contains(asset_id)
    {
        return Ok(None);
    }
    let Some(asset) = db.get_asset(asset_id)? else {
        return Ok(None);
    };
    let Some(srv) = asset.as_server() else {
        return Ok(None);
    };
    let hist = db.query_monitor_history(&MonitorHistoryQuery {
        asset_id: srv.id.clone(),
        from_ms,
        to_ms,
        include_containers: false,
        include_services: true,
        include_events: true,
    })?;
    let st = db.get_server_monitor(&srv.id)?;
    let cloud_link = db.get_monitor_cloud_link(&srv.id)?.and_then(|link| {
        if allowed_asset_ids.is_none_or(|a| a.contains(&link.cli_asset_id)) {
            Some(link)
        } else {
            None
        }
    });
    let source = hist
        .host_series
        .last()
        .map(|p| p.source.clone())
        .or_else(|| st.as_ref().and_then(|s| s.last_sample.as_ref()).map(|s| s.source.clone()))
        .unwrap_or_else(|| "none".into());
    Ok(Some(AgentMonitorHistoryWindow {
        asset_id: srv.id.clone(),
        asset_name: srv.name.clone(),
        from_ms,
        to_ms,
        source,
        cache_updated_at: hist.source_cache_updated_at,
        coverage: hist.coverage.or_else(|| st.and_then(|s| s.coverage)),
        overall_coverage_ratio: hist.overall_coverage_ratio,
        points_count: hist.host_series.len(),
        host_series: hist.host_series,
        events: hist.events,
        gaps: hist.gaps,
        cloud_link,
    }))
}

/// 按调用方授权范围查询指定时间窗口内的异常事件与采集缺口（支持单台过滤或全部已授权服务器汇总）。
pub fn query_authorized_monitor_events(
    db: &Db,
    allowed_asset_ids: Option<&HashSet<String>>,
    asset_id_filter: Option<&str>,
    from_ms: i64,
    to_ms: i64,
    limit: usize,
) -> Result<AgentMonitorEventsWindow> {
    let limit = limit.clamp(1, 500);
    let assets = db.list_assets()?;
    let mut events = Vec::new();
    let mut gaps = Vec::new();

    for asset in assets {
        let Some(srv) = asset.as_server() else {
            continue;
        };
        if let Some(filter) = asset_id_filter
            && srv.id != filter
        {
            continue;
        }
        if let Some(allow) = allowed_asset_ids
            && !allow.contains(&srv.id)
        {
            continue;
        }
        let hist = db.query_monitor_history(&MonitorHistoryQuery {
            asset_id: srv.id.clone(),
            from_ms,
            to_ms,
            include_containers: false,
            include_services: false,
            include_events: true,
        })?;
        for ev in hist.events {
            events.push(AgentMonitorEventItem {
                asset_id: srv.id.clone(),
                asset_name: srv.name.clone(),
                event: ev,
            });
        }
        for gap in hist.gaps {
            gaps.push(AgentMonitorGapItem {
                asset_id: srv.id.clone(),
                asset_name: srv.name.clone(),
                gap,
            });
        }
    }

    events.sort_by(|a, b| {
        b.event
            .observed_at_ms
            .cmp(&a.event.observed_at_ms)
            .then_with(|| b.event.event_id.cmp(&a.event.event_id))
    });
    events.truncate(limit);
    gaps.sort_by(|a, b| {
        b.gap
            .start_ms
            .cmp(&a.gap.start_ms)
            .then_with(|| b.gap.gap_id.cmp(&a.gap.gap_id))
    });

    Ok(AgentMonitorEventsWindow {
        from_ms,
        to_ms,
        events,
        gaps,
    })
}
