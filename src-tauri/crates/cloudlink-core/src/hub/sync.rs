//! 自托管 Hub 双向增量合并、并发冲突保留、权威授权防回流与离机能力预览计算（PRD F-313、F-315、§8.8.5）。

use std::collections::{BTreeSet, HashMap};

use crate::db::Db;
use crate::monitor::endpoint::scoped_endpoint;
use crate::error::Result;
use crate::model::asset::Asset;
use crate::model::hub::{
    CloudOfflineCredentialStatus, HubConfig, HubConflictResolution, HubConnectionState,
    HubRuntimeStatus, HubSyncConflict, HubSyncEntityKind, HubSyncState, OfflineCapabilityStatus,
    OfflineReasonId, OfflineResourceKind, OfflineResourcePreview,
};
use crate::model::memory::{MemoryEntry, MemoryLink, MemoryNodeKind, MemoryStaleReasonId, MemoryStatus};
use crate::model::misc::IpcErrorId;
use crate::model::task::{Task, TaskStatus};
use crate::model::Detail;
use crate::hub::protocol::{
    HubMonitorAssetSync, HubMonitorSyncPayload, HubRevocationPayload, HubSyncBundle, HubSyncDelta, TaskReconcileItem,
};
use crate::error::AppError;

/// 从桌面端构造受控同步包：只包含已授权给至少一个未撤销远程客户端或已显式开启离机访问的资源与项目，
/// 绝不导出本机未授权资源、密码或本机私钥路径内容。
pub fn build_desktop_sync_bundle(db: &Db, now_iso: &str) -> Result<HubSyncBundle> {
    let auth_revision = db.get_hub_auth_revision()?;
    let hub_cfg = db.get_hub_config()?;
    let clients = db.list_remote_clients()?;
    let offline_servers = db.list_offline_servers()?;
    let offline_clouds = db.list_offline_clouds()?;
    let pending_revs = db.list_pending_revocations(true)?;

    let mut allowed_assets = BTreeSet::new();
    let mut allowed_projects = BTreeSet::new();
    for c in &clients {
        if c.revoked {
            continue;
        }
        for g in &c.asset_grants {
            if g.has_any() {
                allowed_assets.insert(g.asset_id.clone());
            }
        }
        for g in &c.project_grants {
            if g.has_any() {
                allowed_projects.insert(g.project_id.clone());
            }
        }
    }
    for s in &offline_servers {
        if s.enabled {
            allowed_assets.insert(s.asset_id.clone());
        }
    }
    for cl in &offline_clouds {
        if cl.enabled {
            allowed_assets.insert(cl.asset_id.clone());
        }
    }

    let all_assets = db.list_assets()?;
    let all_projects = db.list_projects()?;
    let assets: Vec<Asset> = all_assets
        .iter()
        .filter(|a| allowed_assets.contains(a.id()))
        .cloned()
        .map(sanitize_asset_for_hub)
        .collect();

    let projects: Vec<_> = all_projects
        .iter()
        .filter(|p| allowed_projects.contains(&p.id))
        .cloned()
        .collect();

    let allowed_assets: BTreeSet<String> = assets.iter().map(|a| a.id().to_owned()).collect();
    let allowed_projects: BTreeSet<String> = projects.iter().map(|p| p.id.clone()).collect();
    let hub_scope = crate::memory::VisibilityScope::restricted_with_projects(
        allowed_assets.iter().cloned(),
        allowed_projects.iter().cloned(),
    );
    let memory_entries: Vec<MemoryEntry> = db
        .list_memory_entries()?
        .into_iter()
        .filter(|m| {
            memory_visible_for_hub(m, &allowed_assets, &allowed_projects)
                && hub_scope.entry_visible(m, &all_assets, &all_projects)
        })
        .collect();
    let visible_memory_ids: BTreeSet<String> = memory_entries.iter().map(|m| m.id.clone()).collect();
    let link_allowed = |link: &MemoryLink| {
        crate::memory::wiki::link_visible(&hub_scope, &all_assets, link, |kind, id| {
            link_endpoint_allowed(kind, id, &allowed_projects, &allowed_assets, &visible_memory_ids)
        })
    };
    let mut memory_revisions = Vec::new();
    for entry in &memory_entries {
        memory_revisions.extend(crate::memory::wiki::project_revisions(
            db, entry, &hub_scope, &all_assets, &all_projects, link_allowed,
        )?);
    }
    let memory_links: Vec<MemoryLink> = db.list_memory_links()?.into_iter().filter(link_allowed).collect();

    let all_tasks = db.list_tasks()?;
    let tasks: Vec<Task> = all_tasks
        .into_iter()
        .filter(|t| task_visible_for_hub(t, &allowed_assets, &allowed_projects))
        .collect();
    let mut handoffs = Vec::new();
    for t in &tasks {
        if let Ok(list) = db.list_handoff_revisions(&t.id) {
            handoffs.extend(list);
        }
    }

    let operations = db
        .list_operations(&crate::model::guard::OperationQuery {
            limit: 200,
            ..Default::default()
        })?
        .into_iter()
        .filter(|op| allowed_assets.contains(&op.asset_id))
        .collect();

    let remote_tokens = db.list_active_remote_tokens(None)?;
    let executors = db.list_executors()?;
    let execution_config = Some(db.get_execution_config()?);

    // P15f：仅同步已授权且显式开启 Hub 同步的服务器运行状况、其关联站点检查与双端均授权的云去重关联
    let mut synced_monitor_assets = BTreeSet::new();
    db.reconcile_monitor_scope(&allowed_assets)?;
    let mut monitor_servers = Vec::new();
    // Independent, oldest-first queues. Bound each page across the whole inventory.
    let limit = (1000 / assets.len().max(1)).max(1) as i64;
    for asset in &assets {
        if asset.as_server().is_none() {
            continue;
        }
        let aid = asset.id();
        let sync_cfg = db.get_monitor_hub_sync_config(aid)?;
        let Some(status) = db.get_server_monitor(aid)? else {
            continue;
        };
        if !sync_cfg.hub_sync_enabled || !status.hub_sync_enabled {
            continue;
        }
        let (host_raw, host_rollups, events, gaps) = db.export_monitor_asset_for_hub(aid, limit)?;
        synced_monitor_assets.insert(aid.to_string());
        monitor_servers.push(HubMonitorAssetSync {
            asset_id: aid.to_string(),
            status,
            host_raw,
            host_rollups,
            events,
            gaps,
        });
    }
    let mut monitor_endpoints = Vec::new();
    let mut monitor_endpoint_checks = Vec::new();
    let all_endpoints = db.list_monitor_endpoints()?;
    let check_limit = (300 / all_endpoints.len().max(1)).max(1) as i64;
    for ep in all_endpoints {
        if let Some(ep) = scoped_endpoint(ep, |id| synced_monitor_assets.contains(id)) {
            monitor_endpoint_checks.extend(db.pending_endpoint_checks(&ep, check_limit)?);
            monitor_endpoints.push(ep);
        }
    }
    let monitor_cloud_links = db
        .list_monitor_cloud_links()?
        .into_iter()
        .filter(|l| synced_monitor_assets.contains(&l.asset_id) && allowed_assets.contains(&l.cli_asset_id))
        .collect();
    let monitor = Some(HubMonitorSyncPayload {
        page_id: crate::new_id("mpage"),
        hub_id: hub_cfg.hub_id.clone(),
        scope_revision: auth_revision,
        servers: monitor_servers,
        endpoints: monitor_endpoints,
        endpoint_checks: monitor_endpoint_checks,
        cloud_links: monitor_cloud_links,
    });

    Ok(HubSyncBundle {
        auth_revision,
        sync_seq: hub_cfg.last_sync_seq.saturating_add(1),
        sent_at: now_iso.to_string(),
        assets,
        projects,
        deletions: db.hub_deletions()?,
        memory_entries,
        memory_revisions,
        memory_links,
        tasks,
        handoffs,
        operations,
        remote_clients: clients,
        remote_tokens,
        oauth_clients: Vec::new(),
        offline_servers,
        offline_clouds,
        executors,
        execution_config,
        pending_revocation_ids: pending_revs.into_iter().map(|r| r.id).collect(),
        monitor,
    })
}

fn sanitize_asset_for_hub(mut asset: Asset) -> Asset {
    if let Asset::Cli(ref mut cli) = asset && cli.cli_provider == crate::model::asset::CliProvider::Oracle {
        let scope = cli.effective_cloud_scope();
        cli.cli.scope.retain(|item| item.selected && scope.includes(&item.id));
    }
    // 清理桌面本机私钥文件路径与密码保存状态，不向 Hub 泄漏宿主机用户目录
    if let Asset::Vps(ref mut vps) = asset
        && let Some(ref mut auth) = vps.connection.auth
    {
        auth.identity_file.clear();
        auth.password_saved = false;
    }
    asset
}

fn link_endpoint_allowed(
    kind: MemoryNodeKind,
    id: &str,
    allowed_projects: &BTreeSet<String>,
    allowed_assets: &BTreeSet<String>,
    allowed_memories: &BTreeSet<String>,
) -> bool {
    match kind {
        MemoryNodeKind::Project => allowed_projects.contains(id),
        MemoryNodeKind::Asset => allowed_assets.contains(id),
        MemoryNodeKind::Memory => allowed_memories.contains(id),
    }
}

fn memory_visible_for_hub(
    entry: &MemoryEntry,
    allowed_assets: &BTreeSet<String>,
    allowed_projects: &BTreeSet<String>,
) -> bool {
    if !entry.asset_ids.is_empty() && !entry.asset_ids.iter().all(|id| allowed_assets.contains(id)) {
        return false;
    }
    if let Some(aid) = &entry.asset_id
        && !allowed_assets.contains(aid)
    {
        return false;
    }
    if let Some(pid) = &entry.project_id
        && !allowed_projects.contains(pid)
    {
        return false;
    }
    true
}

fn task_visible_for_hub(
    task: &Task,
    allowed_assets: &BTreeSet<String>,
    allowed_projects: &BTreeSet<String>,
) -> bool {
    if !task.asset_ids.is_empty() && !task.asset_ids.iter().all(|id| allowed_assets.contains(id)) {
        return false;
    }
    if let Some(pid) = &task.project_id
        && !allowed_projects.contains(pid)
    {
        return false;
    }
    true
}

/// 构造 Hub 侧返回给桌面的离机变更增量包（绝不回传客户端授权，防止旧快照覆盖管理端权威决定）
pub fn build_hub_delta(db: &Db, now_iso: &str) -> Result<HubSyncDelta> {
    let hub_cfg = db.get_hub_config()?;
    let memory_entries = db.list_memory_entries()?;
    let mut memory_revisions = Vec::new();
    for entry in &memory_entries {
        if let Ok(revs) = db.list_memory_revisions(&entry.id) {
            memory_revisions.extend(revs);
        }
    }
    let memory_links = db.list_memory_links()?;
    let tasks = db.list_tasks()?;
    let mut handoffs = Vec::new();
    for t in &tasks {
        if let Ok(list) = db.list_handoff_revisions(&t.id) {
            handoffs.extend(list);
        }
    }
    let operations = db.list_operations(&crate::model::guard::OperationQuery {
        limit: 200,
        ..Default::default()
    })?;
    Ok(HubSyncDelta {
        monitor_page_id: None,
        sync_seq: hub_cfg.last_sync_seq,
        generated_at: now_iso.to_string(),
        deletions: db.hub_deletions()?,
        memory_entries,
        memory_revisions,
        memory_links,
        tasks,
        handoffs,
        operations,
    })
}

pub struct HubSyncApplyOutcome {
    pub duplicate: bool,
    pub applied_seq: u64,
    pub auth_revision: u64,
    pub conflicts: Vec<HubSyncConflict>,
    pub acked_revocation_ids: Vec<String>,
    pub delta: HubSyncDelta,
}

/// Hub 侧幂等接收桌面端同步包：
/// 1. 同一 `delivery_id` 重复投递直接返回幂等应答；
/// 2. `bundle.auth_revision < current_auth_revision` 时拒绝旧快照覆盖客户端授权/令牌（防旧状态回流）；
/// 3. 对并发修改的记忆和任务保留双方版本并登记 `HubSyncConflict`；
/// 4. 合并 `TaskRun`（按执行 ID）与 `Operation`（按 ID 幂等插入）。
pub fn apply_sync_bundle_on_hub(
    db: &Db,
    bundle: &HubSyncBundle,
    delivery_id: &str,
    now_iso: &str,
) -> Result<HubSyncApplyOutcome> {
    let tx = db.memory_transaction()?;
    let current_auth_rev = db.get_hub_auth_revision()?;
    let mut cfg = db.get_hub_config()?;
    if !db.claim_hub_delivery(delivery_id, now_iso)? {
        let delta = build_hub_delta(db, now_iso)?;
        return Ok(HubSyncApplyOutcome {
            duplicate: true,
            applied_seq: cfg.last_sync_seq,
            auth_revision: current_auth_rev,
            conflicts: db.list_hub_conflicts(false)?,
            acked_revocation_ids: if bundle.auth_revision == current_auth_rev {
                bundle.pending_revocation_ids.clone()
            } else {
                Vec::new()
            },
            delta,
        });
    }

    // 1. 授权与客户端：只接受 auth_revision >= current_auth_rev，绝不让旧快照复活已撤销客户端或扩宽范围
    let auth_applied = bundle.auth_revision >= current_auth_rev;
    // Keep the previous inventory until evidence mentioning a just-revoked asset has been checked.
    let previous_assets = db.list_assets()?;
    let effective_auth_rev = if auth_applied {
        db.advance_hub_auth_revision(bundle.auth_revision)?;
        // 同步管理端权威客户端状态；已撤销客户端永远不能被同版本或更旧版本还原
        let existing_clients: HashMap<String, _> = db
            .list_remote_clients()?
            .into_iter()
            .map(|c| (c.id.clone(), c))
            .collect();
        for incoming in &bundle.remote_clients {
            if let Some(prev) = existing_clients.get(&incoming.id)
                && prev.revoked
                && !incoming.revoked
                && incoming.revision <= prev.revision
            {
                continue;
            }
            db.upsert_remote_client(incoming)?;
            if incoming.revoked {
                let _ = db.revoke_tokens_for_client(&incoming.id);
            }
        }
        // 只同步未撤销客户端对应的令牌哈希，并以桌面权威列表吊销 Hub 上已失效的专属地址旧密钥与旧会话
        let revoked_clients: BTreeSet<String> = db
            .list_remote_clients()?
            .into_iter()
            .filter(|c| c.revoked)
            .map(|c| c.id)
            .collect();
        let mut incoming_direct_hashes: BTreeSet<&str> = BTreeSet::new();
        for tok in &bundle.remote_tokens {
            if revoked_clients.contains(&tok.client_id) || tok.revoked {
                let _ = db.revoke_remote_token(&tok.token_hash);
            } else {
                if tok.kind == crate::db::remote::RemoteTokenKind::DirectUrl {
                    incoming_direct_hashes.insert(tok.token_hash.as_str());
                }
                db.insert_remote_token(tok)?;
            }
        }
        for existing in db.list_active_remote_tokens(Some(crate::db::remote::RemoteTokenKind::DirectUrl))? {
            if !incoming_direct_hashes.contains(existing.token_hash.as_str()) {
                let _ = db.revoke_remote_token(&existing.token_hash);
                let _ = db.revoke_sessions_for_client(&existing.client_id);
            }
        }
        for oc in &bundle.oauth_clients {
            db.upsert_oauth_client(oc)?;
        }
        bundle.auth_revision
    } else {
        current_auth_rev
    };

    // 2. 资产与项目：移除已不在本次权威授权列表中的离线同步资产（避免撤权后残留）
    if auth_applied {
        let incoming_asset_ids: BTreeSet<&str> = bundle.assets.iter().map(|a| a.id()).collect();
        for old in &previous_assets {
            if !incoming_asset_ids.contains(old.id()) {
                let _ = db.delete_asset(old.id());
            }
        }
        for asset in &bundle.assets {
            db.upsert_asset(asset)?;
        }
        let incoming_project_ids: BTreeSet<&str> = bundle.projects.iter().map(|p| p.id.as_str()).collect();
        for old in db.list_projects()? {
            if !incoming_project_ids.contains(old.id.as_str()) {
                let _ = db.delete_project(&old.id);
            }
        }
        for project in &bundle.projects {
            db.upsert_project(project)?;
        }
        for srv in &bundle.offline_servers {
            db.upsert_offline_server(srv)?;
        }
        for cl in &bundle.offline_clouds {
            db.upsert_offline_cloud(cl)?;
        }
        if let Some(exec_cfg) = &bundle.execution_config {
            db.put_execution_config(exec_cfg)?;
        }
        for ex in &bundle.executors {
            db.upsert_executor(ex)?;
        }

        // P15f：应用已授权运行状况增量并立即裁剪撤权/关闭同步资产的监控残留
        let incoming_monitor_ids: BTreeSet<&str> = bundle
            .monitor
            .as_ref()
            .map(|m| {
                m.servers
                    .iter()
                    .map(|s| s.asset_id.as_str())
                    .filter(|aid| incoming_asset_ids.contains(aid))
                    .collect()
            })
            .unwrap_or_default();
        for existing_aid in db.list_hub_synced_monitor_asset_ids()? {
            if !incoming_monitor_ids.contains(existing_aid.as_str()) {
                db.purge_hub_monitor_for_asset(&existing_aid)?;
            }
        }
        if let Some(mon) = &bundle.monitor {
            for srv in &mon.servers {
                if !incoming_asset_ids.contains(srv.asset_id.as_str()) || srv.status.asset_id != srv.asset_id {
                    return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
                }
                if let Some(old) = db.get_server_monitor(&srv.asset_id)?
                    && old.source_db_id.is_some() && old.source_db_id != srv.status.source_db_id {
                    db.purge_hub_monitor_for_asset(&srv.asset_id)?;
                }
                db.upsert_hub_monitor_asset_sync(
                    &srv.asset_id,
                    &srv.status,
                    &srv.host_raw,
                    &srv.host_rollups,
                    &srv.events,
                    &srv.gaps,
                    now_iso,
                )?;
            }
            let endpoints: HashMap<_,_> = mon.endpoints.iter().cloned()
                .filter_map(|ep| scoped_endpoint(ep, |id| incoming_monitor_ids.contains(id)))
                .map(|ep| (ep.id.clone(), ep)).collect();
            for old in db.list_monitor_endpoints()? {
                if !endpoints.contains_key(&old.id) { db.delete_monitor_endpoint(&old.id)?; }
            }
            for ep in endpoints.values() {
                db.put_monitor_endpoint(ep)?;
                db.prune_endpoint_checks(ep)?;
            }
            for check in &mon.endpoint_checks {
                if endpoints.get(&check.endpoint_id).is_some_and(|ep| ep.locations.iter().any(|loc| loc.id == check.location_id && loc.kind == check.location_kind)) {
                    db.insert_endpoint_check_result(check)?;
                } else { return Err(AppError::ipc(IpcErrorId::SettingsInvalid)); }
            }
            for old in db.list_monitor_cloud_links()? {
                if !mon.cloud_links.iter().any(|link| link.asset_id == old.asset_id && incoming_monitor_ids.contains(link.asset_id.as_str()) && incoming_asset_ids.contains(link.cli_asset_id.as_str())) {
                    db.delete_monitor_cloud_link(&old.asset_id)?;
                }
            }
            for link in &mon.cloud_links {
                if incoming_monitor_ids.contains(link.asset_id.as_str())
                    && incoming_asset_ids.contains(link.cli_asset_id.as_str())
                {
                    db.put_monitor_cloud_link(link)?;
                }
            }
        } else {
            // 若旧包未携带监控子包，清理孤儿站点检查记录
            for existing_ep in db.list_monitor_endpoints()? {
                if existing_ep
                    .asset_id
                    .as_deref()
                    .is_some_and(|aid| !incoming_asset_ids.contains(aid))
                {
                    let _ = db.delete_monitor_endpoint(&existing_ep.id);
                }
            }
        }
    }

    // 3. 记忆与任务：增量合并 + 并发编辑冲突保留双方版本
    let mut conflicts = Vec::new();
    for deletion in &bundle.deletions {
        db.apply_hub_deletion(deletion, false)?;
    }
    for entry in &bundle.memory_entries {
        if let Some(conflict) = merge_memory_entry(db, entry, now_iso, false)? {
            conflicts.push(conflict);
        }
    }
    for rev in &bundle.memory_revisions {
        if auth_applied && !db.hub_deleted("memory", &rev.entry_id)? {
            db.upsert_hub_revision_projection(rev)?;
        }
    }
    for link in &bundle.memory_links {
        if auth_applied && let Some(conflict) = merge_memory_link(db, link, now_iso, false)? {
            conflicts.push(conflict);
        }
    }
    if auth_applied {
        // 移除已撤权端点残留的离机知识关联，防止撤权后反向引用残留
        let hub_assets: BTreeSet<String> = db.list_assets()?.into_iter().map(|a| a.id().to_string()).collect();
        let hub_projects: BTreeSet<String> = db.list_projects()?.into_iter().map(|p| p.id).collect();
        let hub_memories: BTreeSet<String> = db.list_memory_entries()?.into_iter()
            .filter(|m| memory_visible_for_hub(m, &hub_assets, &hub_projects))
            .map(|m| m.id).collect();
        let scope = crate::memory::VisibilityScope::restricted_with_projects(
            hub_assets.iter().cloned(), hub_projects.iter().cloned(),
        );
        for existing in db.list_memory_links()? {
            if !crate::memory::wiki::link_visible(&scope, &previous_assets, &existing, |kind, id| {
                link_endpoint_allowed(kind, id, &hub_projects, &hub_assets, &hub_memories)
            }) {
                db.delete_memory_link(&existing.id)?;
                // Scope pruning must never become a desktop deletion.
                db.clear_hub_deletion("memory_link", &existing.id)?;
            }
        }
    }
    for task in &bundle.tasks {
        if let Some(conflict) = merge_task(db, task, now_iso)? {
            conflicts.push(conflict);
        }
    }
    for handoff in &bundle.handoffs {
        if !db.hub_deleted("task", &handoff.task_id)? { db.insert_handoff_revision_ignore(handoff)?; }
    }
    for op in &bundle.operations {
        let _ = db.add_operation(op);
    }

    cfg.last_sync_seq = cfg.last_sync_seq.max(bundle.sync_seq);
    cfg.last_synced_at = Some(now_iso.to_string());
    db.put_hub_config(&cfg)?;

    let mut delta = build_hub_delta(db, now_iso)?;
    if auth_applied && let Some(page) = &bundle.monitor {
        delta.monitor_page_id = Some(page.page_id.clone());
    }
    tx.commit()?;
    Ok(HubSyncApplyOutcome {
        duplicate: false,
        applied_seq: cfg.last_sync_seq,
        auth_revision: effective_auth_rev,
        conflicts,
        acked_revocation_ids: if auth_applied {
            bundle.pending_revocation_ids.clone()
        } else {
            Vec::new()
        },
        delta,
    })
}

/// Hub 侧接收桌面端高优先级撤销推送（立即收紧令牌与授权，防止撤权延迟窗口）
pub fn apply_revocation_on_hub(
    db: &Db,
    payload: &HubRevocationPayload,
    delivery_id: &str,
    now_iso: &str,
) -> Result<u64> {
    // Only record a successful delivery once revocation and all affected monitor projections commit.
    let tx = db.memory_transaction()?;
    let current = db.get_hub_auth_revision()?;
    if !db.claim_hub_delivery(delivery_id, now_iso)? {
        return Ok(current);
    }
    if payload.auth_revision < current {
        tx.commit()?;
        return Ok(current);
    }
    let next = db.advance_hub_auth_revision(payload.auth_revision)?;
    for client_id in &payload.revoked_client_ids {
        let _ = db.revoke_tokens_for_client(client_id);
        if let Some(mut client) = db.get_remote_client(client_id)? {
            client.revoked = true;
            client.revoked_at = Some(now_iso.to_string());
            client.updated_at = now_iso.to_string();
            db.upsert_remote_client(&client)?;
        }
    }
    for hash in &payload.revoked_token_hashes {
        let direct_client_id = db
            .get_remote_token_record(hash)?
            .filter(|rec| rec.kind == crate::db::remote::RemoteTokenKind::DirectUrl)
            .map(|rec| rec.client_id);
        let _ = db.revoke_remote_token(hash);
        if let Some(cid) = direct_client_id {
            let _ = db.revoke_sessions_for_client(&cid);
        }
    }
    for narrowed in &payload.narrowed_clients {
        db.upsert_remote_client(narrowed)?;
        if narrowed.revoked {
            let _ = db.revoke_tokens_for_client(&narrowed.id);
        }
    }
    // P15f：高优先级撤权或收窄后立即裁剪不再对任何活跃客户端或离机服务可见的监控缓存
    let mut still_allowed = BTreeSet::new();
    for client in db.list_remote_clients()? {
        if client.revoked {
            continue;
        }
        for g in &client.asset_grants {
            if g.has_any() {
                still_allowed.insert(g.asset_id.clone());
            }
        }
    }
    for srv in db.list_offline_servers()? {
        if srv.enabled {
            still_allowed.insert(srv.asset_id);
        }
    }
    for cloud in db.list_offline_clouds()? {
        if cloud.enabled {
            still_allowed.insert(cloud.asset_id);
        }
    }
    for existing_aid in db.list_hub_synced_monitor_asset_ids()? {
        if !still_allowed.contains(&existing_aid) {
            db.purge_hub_monitor_for_asset(&existing_aid)?;
        }
    }
    for ep in db.list_monitor_endpoints()? {
        let id = ep.id.clone();
        if let Some(scoped) = scoped_endpoint(ep, |aid| still_allowed.contains(aid)) {
            db.put_monitor_endpoint(&scoped)?;
            db.prune_endpoint_checks(&scoped)?;
        } else { db.delete_monitor_endpoint(&id)?; }
    }
    for link in db.list_monitor_cloud_links()? {
        if !still_allowed.contains(&link.asset_id) || !still_allowed.contains(&link.cli_asset_id) { db.delete_monitor_cloud_link(&link.asset_id)?; }
    }
    tx.commit()?;
    Ok(next)
}

/// 桌面端合并来自 Hub 的离机增量更新（只合记忆、任务、交接、操作；授权永远以桌面管理端为准）
pub fn apply_hub_delta_on_desktop(
    db: &Db,
    delta: &HubSyncDelta,
    delivery_id: &str,
    now_iso: &str,
) -> Result<Vec<HubSyncConflict>> {
    let tx = db.memory_transaction()?;
    if !db.claim_hub_delivery(delivery_id, now_iso)? {
        return Ok(Vec::new());
    }
    let mut conflicts = Vec::new();
    for deletion in &delta.deletions {
        db.apply_hub_deletion(deletion, true)?;
    }
    for entry in &delta.memory_entries {
        if let Some(conflict) = merge_memory_entry(db, entry, now_iso, true)? {
            conflicts.push(conflict);
        }
    }
    for rev in &delta.memory_revisions {
        if !db.hub_deleted("memory", &rev.entry_id)? { db.insert_memory_revision_ignore(rev)?; }
    }
    for link in &delta.memory_links {
        if let Some(conflict) = merge_memory_link(db, link, now_iso, true)? {
            conflicts.push(conflict);
        }
    }
    let mut updated_tasks = BTreeSet::new();
    for task in &delta.tasks {
        let before = db.get_task(&task.id)?;
        if let Some(conflict) = merge_task(db, task, now_iso)? {
            conflicts.push(conflict);
        } else if before.as_ref().is_none_or(|old| old.revision < task.revision)
            && !db.hub_deleted("task", &task.id)?
        {
            updated_tasks.insert(task.id.as_str());
            db.set_memory_sync_pending(true)?;
        }
    }
    for handoff in &delta.handoffs {
        if db.hub_deleted("task", &handoff.task_id)? {
            continue;
        }
        db.insert_handoff_revision_ignore(handoff)?;
        if updated_tasks.contains(handoff.task_id.as_str()) {
            let task = db.require_task(&handoff.task_id)?;
            if !task.handoff_archived && handoff.revision == task.latest_handoff_revision
                && let Some(path) = task.handoff_path
            {
                db.queue_memory_file(&path, Some(&handoff.markdown))?;
                db.queue_memory_file(&handoff.snapshot_path, Some(&handoff.markdown))?;
            }
        }
    }
    for op in &delta.operations {
        let _ = db.add_operation(op);
    }
    let mut cfg = db.get_hub_config()?;
    cfg.last_sync_seq = cfg.last_sync_seq.max(delta.sync_seq);
    cfg.last_synced_at = Some(now_iso.to_string());
    db.put_hub_config(&cfg)?;
    tx.commit()?;
    Ok(conflicts)
}

fn link_summary(link: &MemoryLink) -> String {
    format!("{} → {} · {} · {:?} · {} · {}", link.from_id, link.to_id, link.relation.as_str(),
        link.verification, link.meaning.as_deref().unwrap_or_default(), link.evidence.as_deref().unwrap_or_default())
}

fn merge_memory_link(db: &Db, incoming: &MemoryLink, now_iso: &str, desktop: bool) -> Result<Option<HubSyncConflict>> {
    if let Some(deleted_rev) = db.hub_deletion_revision("memory_link", &incoming.id)? {
        if deleted_rev >= incoming.revision as i64 {
            return Ok(None);
        }
        db.clear_hub_deletion("memory_link", &incoming.id)?;
    }
    if (incoming.from_kind == MemoryNodeKind::Memory && db.hub_deleted("memory", &incoming.from_id)?)
        || (incoming.to_kind == MemoryNodeKind::Memory && db.hub_deleted("memory", &incoming.to_id)?)
    {
        return Ok(None);
    }
    if let Some(local) = db.get_memory_link(&incoming.id)? {
        if local == *incoming || local.revision > incoming.revision {
            return Ok(None);
        }
        if local.revision == incoming.revision {
            let conflict = HubSyncConflict {
                id: format!("hcf_link_{}_{}", local.id, local.revision),
                entity_kind: HubSyncEntityKind::MemoryLink,
                entity_id: local.id.clone(),
                title: local.meaning.clone().unwrap_or_else(|| local.relation.as_str().to_string()),
                local_revision: local.revision,
                remote_revision: incoming.revision,
                local_summary: link_summary(&local),
                remote_summary: link_summary(incoming),
                local_updated_at: local.updated_at.clone(),
                remote_updated_at: incoming.updated_at.clone(),
                detected_at: now_iso.to_string(),
                resolved: false,
            };
            // Keep the Hub version in the delta. Only the desktop owns the resolution.
            if desktop {
                if let Some(saved) = db.get_hub_conflict(&conflict.id)? {
                    return Ok(Some(saved));
                }
                db.save_conflict_version(&conflict.id, incoming)?;
                db.upsert_hub_conflict(&conflict)?;
            }
            return Ok(Some(conflict));
        }
    }
    db.upsert_memory_link(incoming)?;
    if desktop {
        db.set_memory_sync_pending(true)?;
    }
    Ok(None)
}

/// 合并单条记忆：同 ID 同修订且内容一致跳过；一方严格领先且内容演进则快进；
/// 若两端均修改产生分歧（同 revision 内容不同，或内容分叉），保留双方版本并生成 `HubSyncConflict`！
fn merge_memory_entry(db: &Db, incoming: &MemoryEntry, now_iso: &str, desktop: bool) -> Result<Option<HubSyncConflict>> {
    if db.hub_deleted("memory", &incoming.id)? { return Ok(None); }
    let Some(mut local) = db.get_memory_entry(&incoming.id)? else {
        db.upsert_memory_entry_synced(incoming)?;
        if desktop { db.set_memory_sync_pending(true)?; }
        return Ok(None);
    };
    if local.title == incoming.title && local.content == incoming.content {
        if incoming.revision > local.revision {
            db.upsert_memory_entry_synced(incoming)?;
            if desktop { db.set_memory_sync_pending(true)?; }
        }
        return Ok(None);
    }
    // 严格顺序演进且旧版本未在本地被额外改写
    if incoming.revision > local.revision && local.updated_at <= incoming.updated_at {
        db.upsert_memory_entry_synced(incoming)?;
        if desktop { db.set_memory_sync_pending(true)?; }
        return Ok(None);
    }
    if local.revision > incoming.revision && incoming.updated_at <= local.updated_at {
        return Ok(None);
    }

    // 检测到并发编辑分歧：保留本地主条目并把远端版本以冲突副本保存，绝不静默丢弃任一端修改
    let conflict_id = format!("hcf_mem_{}_{}_{}", local.id, local.revision, incoming.revision);
    let conflict = HubSyncConflict {
        id: conflict_id,
        entity_kind: HubSyncEntityKind::Memory,
        entity_id: local.id.clone(),
        title: local.title.clone(),
        local_revision: local.revision,
        remote_revision: incoming.revision,
        local_summary: truncate_summary(&local.content, 160),
        remote_summary: truncate_summary(&incoming.content, 160),
        local_updated_at: local.updated_at.clone(),
        remote_updated_at: incoming.updated_at.clone(),
        detected_at: now_iso.to_string(),
        resolved: false,
    };
    // The Hub returns its original in the delta. Only the desktop owns the
    // conflict copy, otherwise each round can fork the previous copy again.
    if !desktop {
        return Ok(Some(conflict));
    }
    if let Some(existing) = db.get_hub_conflict(&conflict.id)? {
        return Ok((!existing.resolved).then_some(existing));
    }
    let copy_id = format!("{}_remote_r{}", incoming.id, incoming.revision);
    let mut remote_copy = incoming.clone();
    remote_copy.id = copy_id.clone();
    remote_copy.status = MemoryStatus::Conflicted;
    remote_copy.stale_reason = Some(Detail::new(MemoryStaleReasonId::ConflictDetected));
    if !remote_copy.conflict_ids.contains(&local.id) {
        remote_copy.conflict_ids.push(local.id.clone());
    }
    db.upsert_memory_entry_synced(&remote_copy)?;

    local.status = MemoryStatus::Conflicted;
    local.stale_reason = Some(Detail::new(MemoryStaleReasonId::ConflictDetected));
    if !local.conflict_ids.contains(&copy_id) {
        local.conflict_ids.push(copy_id);
    }
    db.upsert_memory_entry_synced(&local)?;

    db.set_memory_sync_pending(true)?;
    db.upsert_hub_conflict(&conflict)?;
    Ok(Some(conflict))
}

/// Fast-forward complete task snapshots and preserve both versions on divergence.
fn merge_task(db: &Db, incoming: &Task, now_iso: &str) -> Result<Option<HubSyncConflict>> {
    if db.hub_deleted("task", &incoming.id)? { return Ok(None); }
    let Some(local) = db.get_task(&incoming.id)? else {
        db.upsert_task(incoming)?;
        return Ok(None);
    };
    if local == *incoming || (local.revision > incoming.revision && incoming.updated_at <= local.updated_at) {
        return Ok(None);
    }
    if incoming.revision > local.revision && local.updated_at <= incoming.updated_at {
        // Take the entire newer snapshot, including evidence and updates to existing run IDs.
        let mut merged = incoming.clone();
        for run in local.runs.iter().rev() {
            if !merged.runs.iter().any(|r| r.id == run.id) {
                merged.runs.insert(0, run.clone());
            }
        }
        for id in &local.operation_ids {
            if !merged.operation_ids.contains(id) { merged.operation_ids.push(id.clone()); }
        }
        for diff in &local.workspace_diffs {
            if !merged.workspace_diffs.iter().any(|d| d.id == diff.id) { merged.workspace_diffs.push(diff.clone()); }
        }
        db.upsert_task(&merged)?;
        return Ok(None);
    }
    // Keep the current version intact while the user decides. The desktop constructs
    // its own conflict from the delta so local/remote always refer to the right side.
    let conflict = HubSyncConflict {
        id: format!("hcf_task_{}_{}_{}", local.id, local.revision, incoming.revision),
        entity_kind: HubSyncEntityKind::Task,
        entity_id: local.id.clone(),
        title: local.title.clone(),
        local_revision: local.revision,
        remote_revision: incoming.revision,
        local_summary: format!(
            "{} · {}",
            local.status.as_str(),
            local.next_steps.first().map(String::as_str).unwrap_or(&local.goal)
        ),
        remote_summary: format!(
            "{} · {}",
            incoming.status.as_str(),
            incoming.next_steps.first().map(String::as_str).unwrap_or(&incoming.goal)
        ),
        local_updated_at: local.updated_at.clone(),
        remote_updated_at: incoming.updated_at.clone(),
        detected_at: now_iso.to_string(),
        resolved: false,
    };
    db.save_conflict_version(&conflict.id, incoming)?;
    db.upsert_hub_conflict(&conflict)?;
    Ok(Some(conflict))
}

fn save_resolution(db: &Db, task: &mut Task, now_iso: &str) -> Result<()> {
    let now = crate::time::parse_rfc3339(now_iso).unwrap_or_else(crate::time::now_secs);
    task.updated_at = now_iso.into();
    let rev = crate::memory::tasks::persist_task_snapshot(None, db, task, now)?;
    if let Some(path) = &task.handoff_path { db.queue_memory_file(path, Some(&rev.markdown))?; }
    db.queue_memory_file(&rev.snapshot_path, Some(&rev.markdown))?;
    Ok(())
}

/// 解决并发冲突（保留本机、采用 Hub 或保留两版）
pub fn resolve_hub_conflict(
    db: &Db,
    conflict_id: &str,
    resolution: HubConflictResolution,
    now_iso: &str,
) -> Result<HubSyncConflict> {
    let tx = db.memory_transaction()?;
    let mut conflict = db
        .get_hub_conflict(conflict_id)?
        .ok_or_else(|| AppError::ipc(IpcErrorId::NotFound))?;
    if conflict.resolved { return Ok(conflict); }
    if conflict.entity_kind == HubSyncEntityKind::MemoryLink {
        let mut local = db.get_memory_link(&conflict.entity_id)?.ok_or_else(|| AppError::ipc(IpcErrorId::MemoryStale))?;
        if local.revision != conflict.local_revision {
            return Err(AppError::ipc(IpcErrorId::MemoryStale));
        }
        let mut remote = db.take_conflict_version::<MemoryLink>(conflict_id)?
            .ok_or_else(|| AppError::ipc(IpcErrorId::MemoryStale))?;
        match resolution {
            HubConflictResolution::KeepLocal => {}
            HubConflictResolution::KeepRemote => local = remote,
            HubConflictResolution::KeepBoth => {
                remote.id = crate::new_id("mlk");
                remote.revision = 1;
                remote.updated_at = now_iso.into();
                db.upsert_memory_link(&remote)?;
            }
        }
        local.revision = conflict.local_revision.max(conflict.remote_revision) + 1;
        local.updated_at = now_iso.into();
        db.upsert_memory_link(&local)?;
        db.set_memory_sync_pending(true)?;
    } else if conflict.entity_kind == HubSyncEntityKind::Task {
        let mut local = db.require_task(&conflict.entity_id)?;
        let mut remote = db.take_conflict_version::<Task>(conflict_id)?.ok_or_else(|| AppError::ipc(IpcErrorId::TaskStale))?;
        if local.revision != conflict.local_revision || crate::memory::tasks::has_active_delegation(&local) {
            return Err(AppError::ipc(IpcErrorId::TaskStale));
        }
        let revision = local.revision.max(remote.revision).saturating_add(1);
        let handoff = local.latest_handoff_revision.max(remote.latest_handoff_revision);
        match resolution {
            HubConflictResolution::KeepLocal => {}
            HubConflictResolution::KeepRemote => local = remote,
            HubConflictResolution::KeepBoth => {
                remote.id = crate::new_id("tsk");
                remote.task_key = remote.id.clone();
                remote.idempotency_key = None;
                remote.handoff_path = None;
                remote.handoff_archived = false;
                remote.latest_handoff_revision = 0;
                for run in &mut remote.runs {
                    run.task_id = remote.id.clone();
                    run.idempotency_key = None;
                }
                save_resolution(db, &mut remote, now_iso)?;
            }
        }
        local.revision = revision;
        local.latest_handoff_revision = handoff;
        save_resolution(db, &mut local, now_iso)?;
    } else if conflict.entity_kind == HubSyncEntityKind::Memory {
        let mut local = db.get_memory_entry(&conflict.entity_id)?.ok_or_else(|| AppError::ipc(IpcErrorId::NotFound))?;
        let remote_copy_id = format!("{}_remote_r{}", conflict.entity_id, conflict.remote_revision);
        match resolution {
            HubConflictResolution::KeepLocal => {
                local.status = MemoryStatus::Active;
                local.stale_reason = None;
                local.conflict_ids.retain(|id| id != &remote_copy_id);
                local.revision = local.revision.saturating_add(1);
                local.updated_at = now_iso.to_string();
                db.upsert_memory_entry_synced(&local)?;
                let _ = db.delete_memory_entry(&remote_copy_id);
            }
            HubConflictResolution::KeepRemote => {
                if let Some(remote_copy) = db.get_memory_entry(&remote_copy_id)? {
                    local.title = remote_copy.title;
                    local.content = remote_copy.content;
                }
                local.status = MemoryStatus::Active;
                local.stale_reason = None;
                local.conflict_ids.retain(|id| id != &remote_copy_id);
                local.revision = local.revision.saturating_add(1);
                local.updated_at = now_iso.to_string();
                db.upsert_memory_entry_synced(&local)?;
                let _ = db.delete_memory_entry(&remote_copy_id);
            }
            HubConflictResolution::KeepBoth => {
                local.status = MemoryStatus::Active;
                local.stale_reason = None;
                local.revision = local.revision.saturating_add(1);
                local.updated_at = now_iso.to_string();
                db.upsert_memory_entry_synced(&local)?;
                if let Some(mut remote_copy) = db.get_memory_entry(&remote_copy_id)? {
                    remote_copy.status = MemoryStatus::Active;
                    remote_copy.stale_reason = None;
                    remote_copy.updated_at = now_iso.to_string();
                    db.upsert_memory_entry_synced(&remote_copy)?;
                }
            }
        }
    } else { return Err(AppError::ipc(IpcErrorId::SettingsInvalid)); }
    db.set_memory_sync_pending(true)?;
    conflict.resolved = true;
    db.upsert_hub_conflict(&conflict)?;
    tx.commit()?;
    Ok(conflict)
}

/// 桌面重连 Hub 时，核实 Hub 上标记为进行中的任务是否仍在当前执行端运行；
/// 若实际运行状态无法核实，标为 `NeedsVerification` 防止重复执行或假成功。
pub fn apply_task_reconciliation(
    db: &Db,
    items: &[TaskReconcileItem],
    now_iso: &str,
) -> Result<Vec<Task>> {
    let mut updated = Vec::new();
    for item in items {
        let Some(mut task) = db.get_task(&item.task_id)? else {
            continue;
        };
        if item.last_run_id.as_deref() != task.runs.last().map(|r| r.id.as_str()) { continue; }
        if !item.still_running && matches!(task.status, TaskStatus::InProgress | TaskStatus::Cancelling) {
            task.status = TaskStatus::NeedsVerification;
            task.result_unknown = true;
            task.revision = task.revision.saturating_add(1);
            task.updated_at = now_iso.to_string();
            let note = item
                .summary
                .clone()
                .unwrap_or_else(|| "Executor disconnected before completion; verify real state before continuing".into());
            if !task.open_questions.contains(&note) {
                task.open_questions.push(note);
            }
            db.upsert_task(&task)?;
            updated.push(task);
        }
    }
    Ok(updated)
}

/// 逐资源计算离机能力预览（PRD §8.8.5：必须与电脑关机后的实测可用性完全一致！）
pub fn compute_offline_previews(
    db: &Db,
    hub_cfg: &HubConfig,
    hub_status: &HubRuntimeStatus,
) -> Result<Vec<OfflineResourcePreview>> {
    let assets = db.list_assets()?;
    let projects = db.list_projects()?;
    let offline_servers: HashMap<String, _> = db
        .list_offline_servers()?
        .into_iter()
        .map(|s| (s.asset_id.clone(), s))
        .collect();
    let offline_clouds: HashMap<String, _> = db
        .list_offline_clouds()?
        .into_iter()
        .map(|c| (c.asset_id.clone(), c))
        .collect();
    let executors = db.list_executors()?;
    let pending_revs = db.list_pending_revocations(true)?;
    let hub_paired = hub_cfg.enabled && hub_cfg.pairing_configured && hub_cfg.hub_url.is_some();

    let mut out = Vec::new();

    // 1. SSH 服务器与云平台资源
    for asset in &assets {
        match asset {
            Asset::Vps(vps) => {
                let off = offline_servers.get(&vps.id);
                let (status, reason_id, verified_at, detail) = if !hub_paired {
                    (
                        OfflineCapabilityStatus::Unavailable,
                        OfflineReasonId::HubDisconnected,
                        None,
                        None,
                    )
                } else if let Some(rec) = off {
                    if !rec.enabled {
                        (
                            OfflineCapabilityStatus::RequiresDesktop,
                            OfflineReasonId::SshOfflineDisabled,
                            rec.verified_at.clone(),
                            None,
                        )
                    } else if rec.sync_state == HubSyncState::PendingSync {
                        (
                            OfflineCapabilityStatus::PendingSync,
                            OfflineReasonId::SyncPending,
                            rec.verified_at.clone(),
                            rec.key_fingerprint.clone(),
                        )
                    } else if rec.key_installed {
                        (
                            OfflineCapabilityStatus::AvailableOffline,
                            OfflineReasonId::HubSshReady,
                            rec.verified_at.clone(),
                            rec.key_fingerprint.clone(),
                        )
                    } else {
                        (
                            OfflineCapabilityStatus::Unavailable,
                            OfflineReasonId::SshOfflineDisabled,
                            rec.verified_at.clone(),
                            rec.last_error_id.clone(),
                        )
                    }
                } else {
                    (
                        OfflineCapabilityStatus::RequiresDesktop,
                        OfflineReasonId::SshOfflineDisabled,
                        None,
                        None,
                    )
                };
                out.push(OfflineResourcePreview {
                    kind: OfflineResourceKind::Vps,
                    id: vps.id.clone(),
                    name: vps.name.clone(),
                    project_name: None,
                    status,
                    reason_id,
                    verified_at,
                    detail,
                });
            }
            Asset::Cli(cli) => {
                let off = offline_clouds.get(&cli.id);
                let (status, reason_id, verified_at, detail) = if !hub_paired {
                    (
                        OfflineCapabilityStatus::Unavailable,
                        OfflineReasonId::HubDisconnected,
                        None,
                        None,
                    )
                } else if let Some(rec) = off {
                    if !rec.enabled || !rec.credential_configured {
                        (
                            OfflineCapabilityStatus::RequiresDesktop,
                            OfflineReasonId::CloudApiUnconfigured,
                            rec.verified_at.clone(),
                            None,
                        )
                    } else if rec.sync_state == HubSyncState::PendingSync {
                        (
                            OfflineCapabilityStatus::PendingSync,
                            OfflineReasonId::SyncPending,
                            rec.verified_at.clone(),
                            rec.verified_identity.clone(),
                        )
                    } else {
                        match rec.status {
                            CloudOfflineCredentialStatus::Verified => (
                                OfflineCapabilityStatus::AvailableOffline,
                                OfflineReasonId::CloudApiReady,
                                rec.verified_at.clone(),
                                rec.verified_identity.clone(),
                            ),
                            CloudOfflineCredentialStatus::IdentityMismatch => (
                                OfflineCapabilityStatus::Unavailable,
                                OfflineReasonId::CloudIdentityMismatch,
                                rec.verified_at.clone(),
                                rec.last_error_id.clone(),
                            ),
                            CloudOfflineCredentialStatus::Invalid
                            | CloudOfflineCredentialStatus::Expired => (
                                OfflineCapabilityStatus::Unavailable,
                                OfflineReasonId::CloudCredentialInvalid,
                                rec.verified_at.clone(),
                                rec.last_error_id.clone(),
                            ),
                            CloudOfflineCredentialStatus::Unreachable => (
                                OfflineCapabilityStatus::PendingSync,
                                OfflineReasonId::SyncPending,
                                rec.verified_at.clone(),
                                rec.last_error_id.clone(),
                            ),
                            CloudOfflineCredentialStatus::Unconfigured => (
                                OfflineCapabilityStatus::RequiresDesktop,
                                OfflineReasonId::CloudApiUnconfigured,
                                rec.verified_at.clone(),
                                None,
                            ),
                        }
                    }
                } else {
                    (
                        OfflineCapabilityStatus::RequiresDesktop,
                        OfflineReasonId::CloudApiUnconfigured,
                        None,
                        None,
                    )
                };
                out.push(OfflineResourcePreview {
                    kind: OfflineResourceKind::Cli,
                    id: cli.id.clone(),
                    name: cli.name.clone(),
                    project_name: None,
                    status,
                    reason_id,
                    verified_at,
                    detail,
                });
            }
        }
    }

    // 2. 工作区：本机目录永远依赖电脑在线
    for project in &projects {
        for ws in &project.workspaces {
            out.push(OfflineResourcePreview {
                kind: OfflineResourceKind::Workspace,
                id: ws.id.clone(),
                name: ws.label.clone().unwrap_or_else(|| ws.id.clone()),
                project_name: Some(project.name.clone()),
                status: OfflineCapabilityStatus::RequiresDesktop,
                reason_id: OfflineReasonId::DesktopWorkspaceOnly,
                verified_at: ws.checked_at.clone(),
                detail: Some(ws.device_label.clone()),
            });
        }
    }

    // 3. 执行端：P14a 暂缓委派期间不对外宣称执行端离机或在线委派能力
    if !crate::delegation::delegation_paused() {
        for ex in &executors {
            let (status, reason_id) = if ex.remote {
                if !hub_paired {
                    (OfflineCapabilityStatus::Unavailable, OfflineReasonId::HubDisconnected)
                } else if ex.ready_for_delegation() {
                    (OfflineCapabilityStatus::AvailableOffline, OfflineReasonId::RemoteExecutorReady)
                } else {
                    (OfflineCapabilityStatus::Unavailable, OfflineReasonId::ExecutorUnverified)
                }
            } else {
                (OfflineCapabilityStatus::RequiresDesktop, OfflineReasonId::DesktopExecutorOnly)
            };
            out.push(OfflineResourcePreview {
                kind: OfflineResourceKind::Executor,
                id: ex.id.clone(),
                name: ex.label.clone(),
                project_name: None,
                status,
                reason_id,
                verified_at: ex.verified_at.clone(),
                detail: Some(ex.device_label.clone()),
            });
        }
    }

    // 若存在未同步到 Hub 的撤销记录，对原本可用项标注同步待确认提示（不扩大可用性）
    if !pending_revs.is_empty() && hub_status.connection_state != HubConnectionState::Connected {
        for item in &mut out {
            if item.status == OfflineCapabilityStatus::AvailableOffline {
                item.status = OfflineCapabilityStatus::PendingSync;
                item.reason_id = OfflineReasonId::RevocationPending;
            }
        }
    }

    Ok(out)
}

fn truncate_summary(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim().replace('\n', " ");
    let mut out: String = trimmed.chars().take(max_chars).collect();
    if trimmed.chars().count() > max_chars {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: &str = "2026-12-18T10:00:00Z";

    #[test]
    fn equal_revision_link_edits_wait_for_resolution_and_converge() {
        let db = Db::open_in_memory().unwrap();
        let hub = Db::open_in_memory().unwrap();
        let local: MemoryLink = serde_json::from_value(serde_json::json!({
            "id":"mlk_1", "fromKind":"memory", "fromId":"m1", "toKind":"asset", "toId":"a1",
            "relation":"documents", "source":"agent", "verification":"verified", "revision":2,
            "createdAt": NOW, "updatedAt": NOW, "evidence":"local"
        })).unwrap();
        let mut remote = local.clone();
        remote.evidence = Some("remote".into());
        db.upsert_memory_link(&local).unwrap();
        hub.upsert_memory_link(&remote).unwrap();
        merge_memory_link(&hub, &local, NOW, false).unwrap();
        let conflict = merge_memory_link(&db, &remote, NOW, true).unwrap().unwrap();
        merge_memory_link(&db, &remote, NOW, true).unwrap();
        assert_eq!(db.list_hub_conflicts(true).unwrap().len(), 1);
        assert_eq!(db.get_memory_link(&local.id).unwrap().unwrap(), local);
        resolve_hub_conflict(&db, &conflict.id, HubConflictResolution::KeepBoth, NOW).unwrap();
        for link in db.list_memory_links().unwrap() {
            merge_memory_link(&hub, &link, NOW, false).unwrap();
        }
        assert_eq!(db.list_memory_links().unwrap().len(), 2);
        assert_eq!(hub.list_memory_links().unwrap(), db.list_memory_links().unwrap());
    }

    fn task() -> Task {
        serde_json::from_value(serde_json::json!({
            "id":"tsk_test", "taskKey":"test", "title":"Test", "goal":"Verify",
            "deviceLabel":"Desktop", "status":"in-progress", "revision":1,
            "latestHandoffRevision":0, "createdAt":NOW, "updatedAt":NOW
        })).unwrap()
    }

    #[test]
    fn task_evidence_and_deletion_survive_replay() {
        let db = Db::open_in_memory().unwrap();
        let mut incoming = task();
        db.upsert_task(&incoming).unwrap();
        incoming.revision += 1;
        incoming.verified_results.push("passed".into());
        merge_task(&db, &incoming, NOW).unwrap();
        assert_eq!(db.require_task(&incoming.id).unwrap(), incoming);
        db.delete_task(&incoming.id).unwrap();
        let hub = Db::open_in_memory().unwrap();
        hub.upsert_task(&incoming).unwrap();
        let stale = build_hub_delta(&hub, NOW).unwrap();
        let bundle = build_desktop_sync_bundle(&db, NOW).unwrap();
        apply_sync_bundle_on_hub(&hub, &bundle, "first", NOW).unwrap();
        apply_sync_bundle_on_hub(&hub, &bundle, "repeat", NOW).unwrap();
        apply_hub_delta_on_desktop(&db, &stale, "late", NOW).unwrap();
        assert!(db.get_task(&incoming.id).unwrap().is_none());
        assert!(hub.get_task(&incoming.id).unwrap().is_none());
    }

    #[test]
    fn task_conflict_choices_preserve_selected_versions() {
        for choice in [HubConflictResolution::KeepLocal, HubConflictResolution::KeepRemote, HubConflictResolution::KeepBoth] {
            let db = Db::open_in_memory().unwrap();
            let mut incoming = task();
            db.upsert_task(&incoming).unwrap();
            incoming.title = "Hub title".into();
            let conflict = merge_task(&db, &incoming, NOW).unwrap().unwrap();
            resolve_hub_conflict(&db, &conflict.id, choice, NOW).unwrap();
            let local = db.require_task(&incoming.id).unwrap();
            assert_eq!(local.title, if choice == HubConflictResolution::KeepRemote { "Hub title" } else { "Test" });
            assert_eq!(db.list_tasks().unwrap().len(), if choice == HubConflictResolution::KeepBoth { 2 } else { 1 });
            assert!(local.revision > incoming.revision);
            assert!(db.list_hub_conflicts(false).unwrap().is_empty());
        }
    }
}
