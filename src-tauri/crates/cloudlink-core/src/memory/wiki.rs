//! P14 Agent 维护的 Wiki 与记忆图谱核心引擎（PRD §3.6、F-316、§8.8.3）。
//! - 严格遵循「先按当前调用方权限过滤页面、关系两端、关系本身与依据，再生成搜索摘要、反向引用、聚合计数与同步内容」。
//! - 显式知识链接要求至少一端为知识节点（`Memory`），绝不伪造项目与资源绑定或扩大授权。
//! - 标题与同名消歧副标题每次读取时按当前记录实时解析，改名、回退、删除后索引、图谱和反向引用保持一致。

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::compile::relations;
use crate::db::Db;
use crate::error::{AppError, Result};
use crate::model::asset::{Asset, CliProvider};
use crate::model::compile::SkillConfig;
use crate::model::guard::InvocationSource;
use crate::model::memory::*;
use crate::model::misc::IpcErrorId;
use crate::model::project::{Project, ProjectLinkRole, ProjectLinkStatus, ProjectLinkVerification};
use crate::params;
use crate::paths::Paths;
use crate::time;

use super::{VisibilityScope, commit_changes, security_check};

const MAX_MEANING_CHARS: usize = 160;
const MAX_LINK_EVIDENCE_CHARS: usize = 500;
const RECENT_WINDOW_SECS: i64 = 24 * 60 * 60;

pub fn node_key(kind: MemoryNodeKind, id: &str) -> String {
    format!("{}:{id}", kind.as_str())
}

fn short_id(id: &str) -> &str {
    if id.len() > 12 { &id[id.len() - 6..] } else { id }
}

fn role_label(role: ProjectLinkRole) -> &'static str {
    match role {
        ProjectLinkRole::SourceRepo => "source-repo",
        ProjectLinkRole::Deployment => "deployment",
        ProjectLinkRole::Domain => "domain",
        ProjectLinkRole::Runtime => "runtime",
        ProjectLinkRole::ReleaseSource => "release-source",
        ProjectLinkRole::Dependency => "dependency",
    }
}

fn provider_key(provider: CliProvider) -> &'static str {
    match provider {
        CliProvider::Cloudflare => "cloudflare",
        CliProvider::Vercel => "vercel",
        CliProvider::Oracle => "oracle",
        CliProvider::Github => "github",
    }
}

struct NodeMeta {
    kind: MemoryNodeKind,
    id: String,
    title: String,
    subtitle: Option<String>,
    asset_type: Option<String>,
    provider: Option<String>,
    scope: Option<MemoryScope>,
    memory_kind: Option<MemoryKind>,
    memory_status: Option<MemoryStatus>,
    project_id: Option<String>,
    asset_id: Option<String>,
    revision: Option<u64>,
    verified_at: Option<String>,
    created_at: Option<String>,
    updated_at: Option<String>,
    recent: bool,
}

pub(crate) fn link_visible(
    scope: &VisibilityScope,
    assets: &[Asset],
    link: &MemoryLink,
    visible: impl Fn(MemoryNodeKind, &str) -> bool,
) -> bool {
    visible(link.from_kind, &link.from_id)
        && visible(link.to_kind, &link.to_id)
        && scope
            .check_memory_text(
                assets,
                link.meaning.as_deref().unwrap_or_default(),
                "",
                link.evidence.as_deref(),
            )
            .is_ok()
}

pub(crate) fn project_revisions(
    db: &Db,
    entry: &MemoryEntry,
    scope: &VisibilityScope,
    assets: &[Asset],
    projects: &[Project],
    link_allowed: impl Fn(&MemoryLink) -> bool,
) -> Result<Vec<MemoryRevision>> {
    let mut revisions = db.list_memory_revisions(&entry.id)?;
    revisions.retain(|rev| scope.revision_visible(entry, rev, assets, projects));
    for rev in &mut revisions {
        if let Some(links) = &mut rev.links {
            links.retain(&link_allowed);
        }
    }
    Ok(revisions)
}

struct VisibleUniverse<'a> {
    all_assets: &'a [Asset],
    all_projects: &'a [Project],
    entries: BTreeMap<String, &'a MemoryEntry>,
    meta: HashMap<String, NodeMeta>,
    edges: Vec<MemoryGraphEdge>,
    adjacency: HashMap<String, Vec<usize>>,
    link_revisions: HashMap<String, u64>,
}

impl<'a> VisibleUniverse<'a> {
    fn build(
        scope: &VisibilityScope,
        all_assets: &'a [Asset],
        all_projects: &'a [Project],
        all_entries: &'a [MemoryEntry],
        all_links: &[MemoryLink],
        skill_config: &SkillConfig,
        now_secs: i64,
    ) -> Self {
        let mut projects = BTreeMap::new();
        for p in all_projects {
            if scope.project_visible(p) {
                projects.insert(p.id.clone(), p);
            }
        }
        let mut assets = BTreeMap::new();
        for a in all_assets {
            if scope.allows_asset(a.id()) {
                assets.insert(a.id().to_string(), a);
            }
        }
        let mut entries = BTreeMap::new();
        for e in all_entries {
            if scope.entry_visible(e, all_assets, all_projects) {
                entries.insert(e.id.clone(), e);
            }
        }

        // 同名检测：按节点类型分别统计小写标题出现次数，同名时在副标题显式附稳定 ID / 范围消歧。
        let mut prj_name_counts: HashMap<String, usize> = HashMap::new();
        for p in projects.values() {
            *prj_name_counts.entry(p.name.trim().to_ascii_lowercase()).or_default() += 1;
        }
        let mut ast_name_counts: HashMap<String, usize> = HashMap::new();
        for a in assets.values() {
            *ast_name_counts.entry(a.name().trim().to_ascii_lowercase()).or_default() += 1;
        }
        let mut mem_name_counts: HashMap<String, usize> = HashMap::new();
        for e in entries.values() {
            *mem_name_counts.entry(e.title.trim().to_ascii_lowercase()).or_default() += 1;
        }

        // 预先推导每个资源归属的第一个可见项目（供图谱聚类使用）
        let mut asset_owner_project: HashMap<String, String> = HashMap::new();
        for p in projects.values() {
            for link in &p.links {
                if link.status == ProjectLinkStatus::Confirmed
                    && link.verification == ProjectLinkVerification::Valid
                    && assets.contains_key(&link.asset_id)
                {
                    asset_owner_project
                        .entry(link.asset_id.clone())
                        .or_insert_with(|| p.id.clone());
                }
            }
        }

        let mut meta = HashMap::new();

        for p in projects.values() {
            let dup = prj_name_counts
                .get(&p.name.trim().to_ascii_lowercase())
                .copied()
                .unwrap_or(0)
                > 1;
            let confirmed_count = p
                .links
                .iter()
                .filter(|l| {
                    l.status == ProjectLinkStatus::Confirmed
                        && l.verification == ProjectLinkVerification::Valid
                        && assets.contains_key(&l.asset_id)
                })
                .count();
            let base = if !p.summary.trim().is_empty() {
                p.summary.trim().to_string()
            } else {
                format!("{confirmed_count} links")
            };
            let subtitle = if dup {
                Some(format!("{base} · {}", p.id))
            } else {
                Some(base)
            };
            let key = node_key(MemoryNodeKind::Project, &p.id);
            meta.insert(
                key,
                NodeMeta {
                    kind: MemoryNodeKind::Project,
                    id: p.id.clone(),
                    title: p.name.clone(),
                    subtitle,
                    asset_type: None,
                    provider: None,
                    scope: None,
                    memory_kind: None,
                    memory_status: None,
                    project_id: Some(p.id.clone()),
                    asset_id: None,
                    revision: Some(p.revision),
                    verified_at: None,
                    created_at: Some(p.created_at.clone()),
                    updated_at: Some(p.updated_at.clone()),
                    recent: false,
                },
            );
        }

        for a in assets.values() {
            let dup = ast_name_counts
                .get(&a.name().trim().to_ascii_lowercase())
                .copied()
                .unwrap_or(0)
                > 1;
            let (asset_type, provider, raw_sub) = match a {
                Asset::Vps(s) => {
                    let sub = if !s.connection.ssh_alias.trim().is_empty() {
                        s.connection.ssh_alias.trim().to_string()
                    } else {
                        "ssh".into()
                    };
                    ("vps".to_string(), None, sub)
                }
                Asset::Cli(c) => {
                    let prov = provider_key(c.cli_provider).to_string();
                    let sub = c
                        .account
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(String::from)
                        .unwrap_or_else(|| prov.clone());
                    ("cli".to_string(), Some(prov), sub)
                }
            };
            let subtitle = if dup {
                Some(format!("{raw_sub} · {}", short_id(a.id())))
            } else {
                Some(raw_sub)
            };
            let key = node_key(MemoryNodeKind::Asset, a.id());
            meta.insert(
                key,
                NodeMeta {
                    kind: MemoryNodeKind::Asset,
                    id: a.id().to_string(),
                    title: a.name().to_string(),
                    subtitle,
                    asset_type: Some(asset_type),
                    provider,
                    scope: None,
                    memory_kind: None,
                    memory_status: None,
                    project_id: asset_owner_project.get(a.id()).cloned(),
                    asset_id: Some(a.id().to_string()),
                    revision: None,
                    verified_at: None,
                    created_at: Some(match a {
                        Asset::Vps(s) => s.created_at.clone(),
                        Asset::Cli(c) => c.created_at.clone(),
                    }),
                    updated_at: Some(match a {
                        Asset::Vps(s) => s.updated_at.clone(),
                        Asset::Cli(c) => c.updated_at.clone(),
                    }),
                    recent: false,
                },
            );
        }

        // 先收集所有可见显式链接，便于推算记忆所属项目与防重复投影
        let mut explicit_edges: Vec<MemoryGraphEdge> = Vec::new();
        let mut explicit_pairs: BTreeSet<(String, String)> = BTreeSet::new();
        let mut mem_linked_project: HashMap<String, String> = HashMap::new();

        for link in all_links {
            let from_key = node_key(link.from_kind, &link.from_id);
            let to_key = node_key(link.to_kind, &link.to_id);
            if from_key == to_key {
                continue;
            }
            if !link_visible(scope, all_assets, link, |kind, id| {
                endpoint_visible(kind, id, &projects, &assets, &entries)
            }) {
                continue;
            }
            if link.from_kind == MemoryNodeKind::Memory && link.to_kind == MemoryNodeKind::Project {
                mem_linked_project
                    .entry(link.from_id.clone())
                    .or_insert_with(|| link.to_id.clone());
            } else if link.to_kind == MemoryNodeKind::Memory && link.from_kind == MemoryNodeKind::Project {
                mem_linked_project
                    .entry(link.to_id.clone())
                    .or_insert_with(|| link.from_id.clone());
            }
            let pair = if from_key < to_key {
                (from_key.clone(), to_key.clone())
            } else {
                (to_key.clone(), from_key.clone())
            };
            explicit_pairs.insert(pair);
            explicit_edges.push(MemoryGraphEdge {
                id: link.id.clone(),
                from_key,
                to_key,
                from_kind: link.from_kind,
                from_id: link.from_id.clone(),
                to_kind: link.to_kind,
                to_id: link.to_id.clone(),
                relation: link.relation,
                meaning: link.meaning.clone(),
                source: link.source,
                verification: link.verification,
                evidence: link.evidence.clone(),
                removable: matches!(link.source, MemoryLinkSource::Agent | MemoryLinkSource::User),
            });
        }

        for e in entries.values() {
            let dup = mem_name_counts
                .get(&e.title.trim().to_ascii_lowercase())
                .copied()
                .unwrap_or(0)
                > 1;
            let scope_target = match e.scope {
                MemoryScope::Global => format!("global · {}", e.topic),
                MemoryScope::Project => {
                    let pname = e
                        .project_id
                        .as_deref()
                        .and_then(|pid| projects.get(pid))
                        .map(|p| p.name.as_str())
                        .unwrap_or("project");
                    format!("{pname} · {}", e.topic)
                }
                MemoryScope::Asset => {
                    let aname = e
                        .asset_id
                        .as_deref()
                        .and_then(|aid| assets.get(aid))
                        .map(|a| a.name())
                        .unwrap_or("asset");
                    format!("{aname} · {}", e.topic)
                }
            };
            let subtitle = if dup {
                Some(format!("{scope_target} · {}", short_id(&e.id)))
            } else {
                Some(scope_target)
            };
            let owner_project = e
                .project_id
                .clone()
                .filter(|pid| projects.contains_key(pid))
                .or_else(|| mem_linked_project.get(&e.id).cloned())
                .or_else(|| {
                    e.asset_id
                        .as_deref()
                        .and_then(|aid| asset_owner_project.get(aid).cloned())
                });
            let recent = time::parse_rfc3339(&e.updated_at)
                .is_some_and(|ts| now_secs.saturating_sub(ts) <= RECENT_WINDOW_SECS && ts <= now_secs + 300);
            let key = node_key(MemoryNodeKind::Memory, &e.id);
            meta.insert(
                key,
                NodeMeta {
                    kind: MemoryNodeKind::Memory,
                    id: e.id.clone(),
                    title: e.title.clone(),
                    subtitle,
                    asset_type: None,
                    provider: None,
                    scope: Some(e.scope),
                    memory_kind: Some(e.kind),
                    memory_status: Some(e.status),
                    project_id: owner_project,
                    asset_id: e.asset_id.clone().filter(|aid| assets.contains_key(aid)),
                    revision: Some(e.revision),
                    verified_at: e.verified_at.clone(),
                    created_at: Some(e.created_at.clone()),
                    updated_at: Some(e.updated_at.clone()),
                    recent,
                },
            );
        }

        let mut edges: Vec<MemoryGraphEdge> = Vec::new();
        let mut seen_ids: BTreeSet<String> = BTreeSet::new();

        // 1. 投影已确认的项目 → 资源关联
        for p in projects.values() {
            let mut by_asset: BTreeMap<&str, Vec<&crate::model::project::ProjectLink>> = BTreeMap::new();
            for l in &p.links {
                if l.status == ProjectLinkStatus::Confirmed
                    && l.verification == ProjectLinkVerification::Valid
                    && assets.contains_key(&l.asset_id)
                {
                    by_asset.entry(l.asset_id.as_str()).or_default().push(l);
                }
            }
            for (aid, list) in by_asset {
                let relation = if list.iter().any(|l| l.role == ProjectLinkRole::Deployment) {
                    MemoryLinkRelation::DeploysTo
                } else if list
                    .iter()
                    .any(|l| matches!(l.role, ProjectLinkRole::Dependency | ProjectLinkRole::ReleaseSource))
                {
                    MemoryLinkRelation::DependsOn
                } else {
                    MemoryLinkRelation::RelatesTo
                };
                let mut parts: Vec<String> = Vec::new();
                for l in &list {
                    let item = l
                        .domain
                        .as_deref()
                        .or(l.scope_item_name.as_deref())
                        .map(|t| format!("{} ({t})", role_label(l.role)))
                        .unwrap_or_else(|| role_label(l.role).to_string());
                    if !parts.contains(&item) {
                        parts.push(item);
                    }
                }
                let meaning = parts.join(", ");
                if scope.check_memory_text(all_assets, &meaning, "", None).is_err() {
                    continue;
                }
                let id = format!("prj:{}:{aid}", p.id);
                if seen_ids.insert(id.clone()) {
                    edges.push(MemoryGraphEdge {
                        id,
                        from_key: node_key(MemoryNodeKind::Project, &p.id),
                        to_key: node_key(MemoryNodeKind::Asset, aid),
                        from_kind: MemoryNodeKind::Project,
                        from_id: p.id.clone(),
                        to_kind: MemoryNodeKind::Asset,
                        to_id: aid.to_string(),
                        relation,
                        meaning: Some(meaning),
                        source: MemoryLinkSource::ConfirmedProjectLink,
                        verification: MemoryLinkVerification::Verified,
                        evidence: None,
                        removable: false,
                    });
                }
            }
        }

        // 2. 投影可见资源之间的自动关系（仅使用已过滤的 visible_assets 集合）
        let visible_assets_vec: Vec<Asset> = assets.values().map(|a| (*a).clone()).collect();
        for rel in relations::derive(&visible_assets_vec) {
            if skill_config.hidden_relations.contains(&rel.id) || rel.asset_ids.len() < 2 {
                continue;
            }
            let from_id = &rel.asset_ids[0];
            let to_id = &rel.asset_ids[1];
            if from_id == to_id || !assets.contains_key(from_id) || !assets.contains_key(to_id) {
                continue;
            }
            let relation = match rel.kind {
                crate::model::compile::RelationKind::Deployment => MemoryLinkRelation::DeploysTo,
                crate::model::compile::RelationKind::ProxyJump => MemoryLinkRelation::DependsOn,
                _ => MemoryLinkRelation::RelatesTo,
            };
            let meaning = match rel.kind {
                crate::model::compile::RelationKind::ProxyJump => "proxy-jump".to_string(),
                crate::model::compile::RelationKind::SameHost => "same-host".to_string(),
                crate::model::compile::RelationKind::Dns => "dns".to_string(),
                crate::model::compile::RelationKind::Site => "site".to_string(),
                crate::model::compile::RelationKind::Instance => "instance".to_string(),
                crate::model::compile::RelationKind::Deployment => "deployment".to_string(),
            };
            let id = format!("rel:{}", rel.id);
            if seen_ids.insert(id.clone()) {
                edges.push(MemoryGraphEdge {
                    id,
                    from_key: node_key(MemoryNodeKind::Asset, from_id),
                    to_key: node_key(MemoryNodeKind::Asset, to_id),
                    from_kind: MemoryNodeKind::Asset,
                    from_id: from_id.clone(),
                    to_kind: MemoryNodeKind::Asset,
                    to_id: to_id.clone(),
                    relation,
                    meaning: Some(meaning),
                    source: MemoryLinkSource::AssetRelation,
                    verification: MemoryLinkVerification::Verified,
                    evidence: None,
                    removable: false,
                });
            }
        }

        // 3. 加入已过滤的显式知识关联
        for edge in explicit_edges {
            if seen_ids.insert(edge.id.clone()) {
                edges.push(edge);
            }
        }

        // 4. 为尚未建立显式链接的旧/常规记忆补充作用域归属投影边（兼容 v0.9.0 存量记忆）
        for e in entries.values() {
            let mem_key = node_key(MemoryNodeKind::Memory, &e.id);
            let ver = if e.kind == MemoryKind::Inferred {
                MemoryLinkVerification::Unverified
            } else {
                MemoryLinkVerification::Verified
            };
            if let Some(pid) = &e.project_id
                && projects.contains_key(pid)
            {
                let target_key = node_key(MemoryNodeKind::Project, pid);
                let pair = if mem_key < target_key {
                    (mem_key.clone(), target_key.clone())
                } else {
                    (target_key.clone(), mem_key.clone())
                };
                if !explicit_pairs.contains(&pair) {
                    let id = format!("scope:prj:{}:{pid}", e.id);
                    if seen_ids.insert(id.clone()) {
                        edges.push(MemoryGraphEdge {
                            id,
                            from_key: mem_key.clone(),
                            to_key: target_key,
                            from_kind: MemoryNodeKind::Memory,
                            from_id: e.id.clone(),
                            to_kind: MemoryNodeKind::Project,
                            to_id: pid.clone(),
                            relation: MemoryLinkRelation::Documents,
                            meaning: Some(e.topic.clone()),
                            source: MemoryLinkSource::MemoryScope,
                            verification: ver,
                            evidence: None,
                            removable: false,
                        });
                    }
                }
            }
            let mut scope_assets: BTreeSet<&str> = e.asset_ids.iter().map(String::as_str).collect();
            if let Some(aid) = &e.asset_id {
                scope_assets.insert(aid.as_str());
            }
            for aid in scope_assets {
                if !assets.contains_key(aid) {
                    continue;
                }
                let target_key = node_key(MemoryNodeKind::Asset, aid);
                let pair = if mem_key < target_key {
                    (mem_key.clone(), target_key.clone())
                } else {
                    (target_key.clone(), mem_key.clone())
                };
                if !explicit_pairs.contains(&pair) {
                    let id = format!("scope:ast:{}:{aid}", e.id);
                    if seen_ids.insert(id.clone()) {
                        edges.push(MemoryGraphEdge {
                            id,
                            from_key: mem_key.clone(),
                            to_key: target_key,
                            from_kind: MemoryNodeKind::Memory,
                            from_id: e.id.clone(),
                            to_kind: MemoryNodeKind::Asset,
                            to_id: aid.to_string(),
                            relation: MemoryLinkRelation::Documents,
                            meaning: Some(e.topic.clone()),
                            source: MemoryLinkSource::MemoryScope,
                            verification: ver,
                            evidence: None,
                            removable: false,
                        });
                    }
                }
            }
        }

        let mut adjacency = HashMap::<String, Vec<usize>>::new();
        for (index, edge) in edges.iter().enumerate() {
            adjacency.entry(edge.from_key.clone()).or_default().push(index);
            adjacency.entry(edge.to_key.clone()).or_default().push(index);
        }
        Self {
            adjacency,
            link_revisions: all_links.iter().map(|link| (link.id.clone(), link.revision)).collect(),
            all_assets,
            all_projects,
            entries,
            meta,
            edges,
        }
    }

    fn backlinks(&self, kind: MemoryNodeKind, id: &str) -> Vec<MemoryBacklink> {
        let key = node_key(kind, id);
        let mut out = Vec::new();
        for &index in self.adjacency.get(&key).into_iter().flatten() {
            let edge = &self.edges[index];
            let (outgoing, peer_key) = if edge.from_key == key {
                (true, &edge.to_key)
            } else if edge.to_key == key {
                (false, &edge.from_key)
            } else {
                continue;
            };
            let Some(peer) = self.meta.get(peer_key) else {
                continue;
            };
            out.push(MemoryBacklink {
                link_id: edge.id.clone(),
                revision: self.link_revisions.get(&edge.id).copied(),
                peer_kind: peer.kind,
                peer_id: peer.id.clone(),
                peer_title: peer.title.clone(),
                peer_subtitle: peer.subtitle.clone(),
                direction: if outgoing { "outgoing".into() } else { "incoming".into() },
                relation: edge.relation,
                meaning: edge.meaning.clone(),
                source: edge.source,
                verification: edge.verification,
                evidence: edge.evidence.clone(),
                removable: edge.removable,
            });
        }
        out
    }

    fn verify_node_access(&self, db: &Db, kind: MemoryNodeKind, id: &str) -> Result<()> {
        let key = node_key(kind, id);
        if self.meta.contains_key(&key) {
            return Ok(());
        }
        let exists = match kind {
            MemoryNodeKind::Project => self.all_projects.iter().any(|p| p.id == id),
            MemoryNodeKind::Asset => self.all_assets.iter().any(|a| a.id() == id),
            MemoryNodeKind::Memory => db.get_memory_entry(id)?.is_some(),
        };
        if exists {
            Err(AppError::ipc(IpcErrorId::ScopeDenied))
        } else {
            Err(AppError::ipc_with(IpcErrorId::NotFound, params! {"id" => id}))
        }
    }
}

fn endpoint_visible(
    kind: MemoryNodeKind,
    id: &str,
    projects: &BTreeMap<String, &Project>,
    assets: &BTreeMap<String, &Asset>,
    entries: &BTreeMap<String, &MemoryEntry>,
) -> bool {
    match kind {
        MemoryNodeKind::Project => projects.contains_key(id),
        MemoryNodeKind::Asset => assets.contains_key(id),
        MemoryNodeKind::Memory => entries.contains_key(id),
    }
}

fn validate_endpoint_in_tx(
    db: &Db,
    scope: &VisibilityScope,
    assets: &[Asset],
    projects: &[Project],
    pending_entry_id: Option<&str>,
    kind: MemoryNodeKind,
    id: &str,
) -> Result<()> {
    let trimmed = id.trim();
    if trimmed.is_empty() {
        return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
    }
    match kind {
        MemoryNodeKind::Project => {
            let project = projects
                .iter()
                .find(|p| p.id == trimmed)
                .ok_or_else(|| AppError::ipc_with(IpcErrorId::NotFound, params! {"id" => trimmed}))?;
            if !scope.project_visible(project) {
                return Err(AppError::ipc(IpcErrorId::ScopeDenied));
            }
            Ok(())
        }
        MemoryNodeKind::Asset => {
            if !assets.iter().any(|a| a.id() == trimmed) {
                return Err(AppError::ipc_with(IpcErrorId::NotFound, params! {"id" => trimmed}));
            }
            if !scope.allows_asset(trimmed) {
                return Err(AppError::ipc(IpcErrorId::ScopeDenied));
            }
            Ok(())
        }
        MemoryNodeKind::Memory => {
            if pending_entry_id == Some(trimmed) {
                return Ok(());
            }
            let entry = db.require_memory_entry(trimmed)?;
            if !scope.entry_visible(&entry, assets, projects) {
                return Err(AppError::ipc(IpcErrorId::ScopeDenied));
            }
            Ok(())
        }
    }
}

pub(crate) struct LinkWriteContext<'a> {
    pub default_from: Option<(MemoryNodeKind, &'a str)>,
    pub source: MemoryLinkSource,
    pub caller: Option<InvocationSource>,
    pub default_verification: MemoryLinkVerification,
    pub scope: &'a VisibilityScope,
    pub assets: &'a [Asset],
    pub projects: &'a [Project],
    pub now_iso: &'a str,
}

pub(crate) fn upsert_link_in_tx(db: &Db, input: &MemoryLinkInput, ctx: &LinkWriteContext<'_>) -> Result<MemoryLink> {
    let (from_kind, from_id) = match (input.from_kind, input.from_id.as_deref(), ctx.default_from) {
        (Some(k), Some(id), _) => (k, id.trim().to_string()),
        (None, None, Some((k, id))) => (k, id.to_string()),
        _ => return Err(AppError::ipc(IpcErrorId::SettingsInvalid)),
    };
    let to_kind = input.to_kind;
    let to_id = input.to_id.trim().to_string();
    if from_id.is_empty() || to_id.is_empty() || (from_kind == to_kind && from_id == to_id) {
        return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
    }
    // 知识关联至少一端必须是知识节点，绝不伪造项目与资源绑定或扩大授权（PRD §3.6、§8.8.3）。
    if from_kind != MemoryNodeKind::Memory && to_kind != MemoryNodeKind::Memory {
        return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
    }

    let meaning = input
        .meaning
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    if meaning
        .as_deref()
        .is_some_and(|m| m.chars().count() > MAX_MEANING_CHARS || m.chars().any(char::is_control))
    {
        return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
    }
    let evidence = input
        .evidence
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    if evidence
        .as_deref()
        .is_some_and(|e| e.chars().count() > MAX_LINK_EVIDENCE_CHARS || e.contains('\0'))
    {
        return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
    }

    if let Some(m) = &meaning {
        security_check(m)?;
    }
    if let Some(e) = &evidence {
        security_check(e)?;
    }
    ctx.scope.check_memory_text(
        ctx.assets,
        meaning.as_deref().unwrap_or_default(),
        "",
        evidence.as_deref(),
    )?;

    let pending_entry_id = ctx
        .default_from
        .and_then(|(k, id)| (k == MemoryNodeKind::Memory).then_some(id));
    validate_endpoint_in_tx(
        db,
        ctx.scope,
        ctx.assets,
        ctx.projects,
        pending_entry_id,
        from_kind,
        &from_id,
    )?;
    validate_endpoint_in_tx(
        db,
        ctx.scope,
        ctx.assets,
        ctx.projects,
        pending_entry_id,
        to_kind,
        &to_id,
    )?;

    let existing = if let Some(id) = input.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        db.get_memory_link(id)?
    } else {
        db.list_memory_links_for_node(from_kind, &from_id)?
            .into_iter()
            .find(|l| {
                l.from_kind == from_kind
                    && l.from_id == from_id
                    && l.to_kind == to_kind
                    && l.to_id == to_id
                    && l.relation == input.relation
            })
    };

    if let Some(link) = &existing {
        validate_endpoint_in_tx(
            db,
            ctx.scope,
            ctx.assets,
            ctx.projects,
            pending_entry_id,
            link.from_kind,
            &link.from_id,
        )?;
        validate_endpoint_in_tx(
            db,
            ctx.scope,
            ctx.assets,
            ctx.projects,
            pending_entry_id,
            link.to_kind,
            &link.to_id,
        )?;
        ctx.scope.check_memory_text(
            ctx.assets,
            link.meaning.as_deref().unwrap_or_default(),
            "",
            link.evidence.as_deref(),
        )?;
    }
    if input
        .expected_revision
        .is_some_and(|expected| existing.as_ref().map(|l| l.revision) != Some(expected))
    {
        return Err(AppError::ipc(IpcErrorId::MemoryStale));
    }

    let verification = input.verification.unwrap_or_else(|| {
        existing
            .as_ref()
            .map(|l| l.verification)
            .unwrap_or(ctx.default_verification)
    });

    let link = MemoryLink {
        id: existing
            .as_ref()
            .map(|l| l.id.clone())
            .unwrap_or_else(|| crate::new_id("mlk")),
        from_kind,
        from_id,
        to_kind,
        to_id,
        relation: input.relation,
        meaning: meaning.or_else(|| existing.as_ref().and_then(|l| l.meaning.clone())),
        source: ctx.source,
        verification,
        caller: ctx.caller.or_else(|| existing.as_ref().and_then(|l| l.caller)),
        evidence: evidence.or_else(|| existing.as_ref().and_then(|l| l.evidence.clone())),
        revision: existing.as_ref().map(|l| l.revision + 1).unwrap_or(1),
        created_at: existing
            .as_ref()
            .map(|l| l.created_at.clone())
            .unwrap_or_else(|| ctx.now_iso.to_string()),
        updated_at: ctx.now_iso.to_string(),
    };

    db.upsert_memory_link(&link)?;
    Ok(link)
}

/// 独立创建或更新一条知识关联（需通过权限、密钥与注入检查，不触发 Skill 重编译）。
pub fn save_link(
    paths: &Paths,
    db: &Db,
    input: MemoryLinkInput,
    source: MemoryLinkSource,
    caller: Option<InvocationSource>,
    scope: &VisibilityScope,
    now_secs: i64,
) -> Result<MemoryLink> {
    let tx = db.memory_transaction()?;
    let assets = db.list_assets()?;
    let projects = db.list_projects()?;
    let now_iso = time::format_rfc3339(now_secs);
    let ctx = LinkWriteContext {
        default_from: None,
        source,
        caller,
        default_verification: MemoryLinkVerification::Verified,
        scope,
        assets: &assets,
        projects: &projects,
        now_iso: &now_iso,
    };
    let link = upsert_link_in_tx(db, &input, &ctx)?;
    commit_changes(paths, db, tx, now_secs)?;
    Ok(link)
}

/// 移除一条显式知识关联（只删除该链接，绝不修改项目绑定、资源或授权，免重编译 Skill）。
pub fn delete_link(paths: &Paths, db: &Db, link_id: &str, scope: &VisibilityScope, now_secs: i64) -> Result<()> {
    let tx = db.memory_transaction()?;
    let link = db
        .get_memory_link(link_id)?
        .ok_or_else(|| AppError::ipc_with(IpcErrorId::NotFound, params! {"id" => link_id}))?;
    let assets = db.list_assets()?;
    let projects = db.list_projects()?;
    validate_endpoint_in_tx(db, scope, &assets, &projects, None, link.from_kind, &link.from_id)?;
    validate_endpoint_in_tx(db, scope, &assets, &projects, None, link.to_kind, &link.to_id)?;
    db.delete_memory_link(link_id)?;
    commit_changes(paths, db, tx, now_secs)?;
    Ok(())
}

/// 按当前调用方权限构建全量或局部（1 跳）记忆图谱快照（所有节点、边与数量均在权限过滤后生成）。
pub fn build_graph(
    db: &Db,
    scope: &VisibilityScope,
    focus: Option<(MemoryNodeKind, &str)>,
    now_secs: i64,
) -> Result<MemoryGraphSnapshot> {
    build_graph_hops(db, scope, focus, 1, now_secs)
}

/// P16e：按当前调用方权限构建全量或 1–2 跳局部记忆图谱快照（返回首次记录时间 `created_at` 与归属资源 `asset_id`）。
pub fn build_graph_hops(
    db: &Db,
    scope: &VisibilityScope,
    focus: Option<(MemoryNodeKind, &str)>,
    hops: u8,
    now_secs: i64,
) -> Result<MemoryGraphSnapshot> {
    let assets = db.list_assets()?;
    let projects = db.list_projects()?;
    let entries = db.list_memory_entries()?;
    let links = db.list_memory_links()?;
    let skill_config = db.get_skill_config().unwrap_or_default();
    let universe = VisibleUniverse::build(scope, &assets, &projects, &entries, &links, &skill_config, now_secs);

    let (kept_keys, edges) = if let Some((kind, id)) = focus {
        universe.verify_node_access(db, kind, id)?;
        let center = node_key(kind, id);
        let depth = hops.clamp(1, 2);
        let mut keep = BTreeSet::from([center]);
        for _ in 0..depth {
            let frontier = keep.clone();
            for edge in &universe.edges {
                if frontier.contains(&edge.from_key) {
                    keep.insert(edge.to_key.clone());
                } else if frontier.contains(&edge.to_key) {
                    keep.insert(edge.from_key.clone());
                }
            }
        }
        let filtered_edges: Vec<MemoryGraphEdge> = universe
            .edges
            .iter()
            .filter(|e| keep.contains(&e.from_key) && keep.contains(&e.to_key))
            .cloned()
            .collect();
        (Some(keep), filtered_edges)
    } else {
        (None, universe.edges.clone())
    };

    let mut link_counts: HashMap<&str, u32> = HashMap::new();
    for e in &edges {
        *link_counts.entry(e.from_key.as_str()).or_default() += 1;
        *link_counts.entry(e.to_key.as_str()).or_default() += 1;
    }

    let mut nodes: Vec<MemoryGraphNode> = universe
        .meta
        .iter()
        .filter(|(k, _)| kept_keys.as_ref().is_none_or(|set| set.contains(*k)))
        .map(|(k, m)| MemoryGraphNode {
            key: k.clone(),
            kind: m.kind,
            id: m.id.clone(),
            title: m.title.clone(),
            subtitle: m.subtitle.clone(),
            asset_type: m.asset_type.clone(),
            provider: m.provider.clone(),
            scope: m.scope,
            memory_kind: m.memory_kind,
            memory_status: m.memory_status,
            project_id: m.project_id.clone(),
            asset_id: m.asset_id.clone(),
            revision: m.revision,
            verified_at: m.verified_at.clone(),
            created_at: m.created_at.clone(),
            updated_at: m.updated_at.clone(),
            recent: m.recent,
            link_count: link_counts.get(k.as_str()).copied().unwrap_or(0),
        })
        .collect();

    nodes.sort_by(|a, b| {
        a.kind
            .cmp(&b.kind)
            .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
            .then_with(|| a.id.cmp(&b.id))
    });

    let project_count = nodes.iter().filter(|n| n.kind == MemoryNodeKind::Project).count() as u32;
    let asset_count = nodes.iter().filter(|n| n.kind == MemoryNodeKind::Asset).count() as u32;
    let memory_count = nodes.iter().filter(|n| n.kind == MemoryNodeKind::Memory).count() as u32;

    Ok(MemoryGraphSnapshot {
        nodes,
        edges,
        project_count,
        asset_count,
        memory_count,
        sync_pending: db.memory_sync_pending()?,
    })
}

/// 查询某个节点在当前调用方权限下的全部双向关联（含方向、含义、验证状态与实时标题）。
pub fn backlinks_for_node(
    db: &Db,
    scope: &VisibilityScope,
    kind: MemoryNodeKind,
    id: &str,
    now_secs: i64,
) -> Result<Vec<MemoryBacklink>> {
    let assets = db.list_assets()?;
    let projects = db.list_projects()?;
    let entries = db.list_memory_entries()?;
    let links = db.list_memory_links()?;
    let skill_config = db.get_skill_config().unwrap_or_default();
    let universe = VisibleUniverse::build(scope, &assets, &projects, &entries, &links, &skill_config, now_secs);
    universe.verify_node_access(db, kind, id)?;
    Ok(universe.backlinks(kind, id))
}

/// One authorized graph and adjacency index per CLI/MCP batch, including optional history.
pub fn read_entry_relations(
    db: &Db,
    scope: &VisibilityScope,
    entries: &[MemoryEntry],
    include_revisions: bool,
    now_secs: i64,
) -> Result<BTreeMap<String, MemoryEntryDetail>> {
    if entries.is_empty() {
        return Ok(BTreeMap::new());
    }
    let assets = db.list_assets()?;
    let projects = db.list_projects()?;
    let all_entries = db.list_memory_entries()?;
    let links = db.list_memory_links()?;
    let skill_config = db.get_skill_config().unwrap_or_default();
    let universe = VisibleUniverse::build(scope, &assets, &projects, &all_entries, &links, &skill_config, now_secs);
    let mut details = BTreeMap::new();
    for requested in entries {
        let id = &requested.id;
        let entry = *universe
            .entries
            .get(id)
            .ok_or_else(|| AppError::ipc(IpcErrorId::ScopeDenied))?;
        let revisions = if include_revisions {
            project_revisions(db, entry, scope, &assets, &projects, |link| {
                link_visible(scope, &assets, link, |kind, id| {
                    universe.meta.contains_key(&node_key(kind, id))
                })
            })?
        } else {
            Vec::new()
        };
        details.insert(
            id.clone(),
            MemoryEntryDetail {
                entry: entry.clone(),
                links: universe.backlinks(MemoryNodeKind::Memory, id),
                revisions,
            },
        );
    }
    Ok(details)
}

/// 获取单篇知识页的完整详情（正文、授权内双向关联与授权内不可变修订历史）。
pub fn entry_detail(db: &Db, scope: &VisibilityScope, entry_id: &str, now_secs: i64) -> Result<MemoryEntryDetail> {
    let entry = db.require_memory_entry(entry_id)?;
    read_entry_relations(db, scope, &[entry], true, now_secs)?
        .remove(entry_id)
        .ok_or_else(|| AppError::ipc(IpcErrorId::ScopeDenied))
}

fn make_snippet(content: &str, tokens: &[String]) -> String {
    let clean: String = content
        .split(['\r', '\n'])
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let max_chars = 160usize;
    if clean.chars().count() <= max_chars {
        return clean;
    }
    let lower = clean.to_ascii_lowercase();
    let first_byte = tokens.iter().filter_map(|t| lower.find(t.as_str())).min().unwrap_or(0);
    let char_pos = clean[..first_byte.min(clean.len())].chars().count();
    let start_char = char_pos.saturating_sub(40);
    let chars: Vec<char> = clean.chars().collect();
    let end_char = (start_char + max_chars).min(chars.len());
    let slice: String = chars[start_char..end_char].iter().collect();
    let prefix = if start_char > 0 { "…" } else { "" };
    let suffix = if end_char < chars.len() { "…" } else { "" };
    format!("{prefix}{slice}{suffix}")
}

/// 按调用方权限检索共享知识页与邻接关系（先过滤再生成摘要、反向引用与数量，PRD §8.8.3 规则 4）。
pub fn search_entries(
    db: &Db,
    scope: &VisibilityScope,
    query: &MemorySearchQuery,
    now_secs: i64,
) -> Result<MemorySearchResult> {
    let assets = db.list_assets()?;
    let projects = db.list_projects()?;
    let entries = db.list_memory_entries()?;
    let links = db.list_memory_links()?;
    let skill_config = db.get_skill_config().unwrap_or_default();
    let universe = VisibleUniverse::build(scope, &assets, &projects, &entries, &links, &skill_config, now_secs);

    if let Some(pid) = query.project_id.as_deref() {
        universe.verify_node_access(db, MemoryNodeKind::Project, pid)?;
    }
    if let Some(aid) = query.asset_id.as_deref() {
        universe.verify_node_access(db, MemoryNodeKind::Asset, aid)?;
    }
    if let (Some(nk), Some(nid)) = (query.node_kind, query.node_id.as_deref()) {
        universe.verify_node_access(db, nk, nid)?;
    }

    let neighbor_entry_ids: Option<BTreeSet<String>> = match (query.node_kind, query.node_id.as_deref()) {
        (Some(nk), Some(nid)) => {
            let mut set = BTreeSet::new();
            if nk == MemoryNodeKind::Memory {
                set.insert(nid.to_string());
            }
            for bl in universe.backlinks(nk, nid) {
                if bl.peer_kind == MemoryNodeKind::Memory {
                    set.insert(bl.peer_id);
                }
            }
            Some(set)
        }
        _ => None,
    };

    let raw_query = query.query.as_deref().map(str::trim).unwrap_or("");
    let tokens: Vec<String> = raw_query
        .split_whitespace()
        .map(|t| t.to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect();

    let mut scored: Vec<MemorySearchHit> = Vec::new();
    for entry in universe.entries.values() {
        if let Some(s) = query.scope
            && entry.scope != s
        {
            continue;
        }
        if let Some(pid) = query.project_id.as_deref() {
            let linked = entry.project_id.as_deref() == Some(pid)
                || universe.edges.iter().any(|e| {
                    (e.from_kind == MemoryNodeKind::Memory
                        && e.from_id == entry.id
                        && e.to_kind == MemoryNodeKind::Project
                        && e.to_id == pid)
                        || (e.to_kind == MemoryNodeKind::Memory
                            && e.to_id == entry.id
                            && e.from_kind == MemoryNodeKind::Project
                            && e.from_id == pid)
                });
            if !linked {
                continue;
            }
        }
        if let Some(aid) = query.asset_id.as_deref() {
            let linked = entry.asset_id.as_deref() == Some(aid)
                || entry.asset_ids.iter().any(|x| x == aid)
                || universe.edges.iter().any(|e| {
                    (e.from_kind == MemoryNodeKind::Memory
                        && e.from_id == entry.id
                        && e.to_kind == MemoryNodeKind::Asset
                        && e.to_id == aid)
                        || (e.to_kind == MemoryNodeKind::Memory
                            && e.to_id == entry.id
                            && e.from_kind == MemoryNodeKind::Asset
                            && e.from_id == aid)
                });
            if !linked {
                continue;
            }
        }
        if let Some(t) = query.topic.as_deref().map(str::trim).filter(|s| !s.is_empty())
            && !entry.topic.eq_ignore_ascii_case(t)
        {
            continue;
        }
        if let Some(set) = &neighbor_entry_ids
            && !set.contains(&entry.id)
        {
            continue;
        }

        let backlinks = universe.backlinks(MemoryNodeKind::Memory, &entry.id);
        let score = if tokens.is_empty() {
            10u32.saturating_sub(u32::from(entry.kind.priority()))
        } else {
            let id_l = entry.id.to_ascii_lowercase();
            let title_l = entry.title.to_ascii_lowercase();
            let topic_l = entry.topic.to_ascii_lowercase();
            let content_l = entry.content.to_ascii_lowercase();
            let evidence_l = entry
                .verification_evidence
                .as_deref()
                .unwrap_or_default()
                .to_ascii_lowercase();
            let peer_text = backlinks
                .iter()
                .map(|b| {
                    format!(
                        "{} {} {} {}",
                        b.peer_title,
                        b.peer_subtitle.as_deref().unwrap_or_default(),
                        b.meaning.as_deref().unwrap_or_default(),
                        b.evidence.as_deref().unwrap_or_default()
                    )
                })
                .collect::<Vec<_>>()
                .join(" ")
                .to_ascii_lowercase();

            let mut total = 0u32;
            let mut matched_all = true;
            for tok in &tokens {
                let mut tok_score = 0u32;
                if id_l == *tok {
                    tok_score += 100;
                }
                if title_l.contains(tok) {
                    tok_score += 30;
                }
                if topic_l.contains(tok) {
                    tok_score += 18;
                }
                if content_l.contains(tok) {
                    tok_score += 12;
                }
                if evidence_l.contains(tok) {
                    tok_score += 10;
                }
                if peer_text.contains(tok) {
                    tok_score += 8;
                }
                if tok_score == 0 {
                    matched_all = false;
                    break;
                }
                total = total.saturating_add(tok_score);
            }
            if !matched_all {
                continue;
            }
            // 用户约定与验证事实轻微加权
            total.saturating_add(4u32.saturating_sub(u32::from(entry.kind.priority())))
        };

        scored.push(MemorySearchHit {
            entry: (*entry).clone(),
            snippet: make_snippet(&entry.content, &tokens),
            score,
            links: backlinks,
        });
    }

    scored.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.entry.kind.priority().cmp(&b.entry.kind.priority()))
            .then_with(|| b.entry.updated_at.cmp(&a.entry.updated_at))
            .then_with(|| a.entry.id.cmp(&b.entry.id))
    });

    let total_visible = scored.len() as u32;
    let limit = query.limit.unwrap_or(20).clamp(1, 100) as usize;
    scored.truncate(limit);

    Ok(MemorySearchResult {
        hits: scored,
        total_visible,
    })
}

/// L1 维护清理已失效端点对应的孤立显式知识链接（项目/资源/知识节点被删除后调用）。
pub(crate) fn prune_dangling_links_in_tx(
    db: &Db,
    assets: &[Asset],
    projects: &[Project],
    entries: &[MemoryEntry],
) -> Result<usize> {
    let asset_ids: BTreeSet<&str> = assets.iter().map(Asset::id).collect();
    let project_ids: BTreeSet<&str> = projects.iter().map(|p| p.id.as_str()).collect();
    let entry_ids: BTreeSet<&str> = entries
        .iter()
        .filter(|e| e.status != MemoryStatus::Archived)
        .map(|e| e.id.as_str())
        .collect();

    let exists = |kind: MemoryNodeKind, id: &str| match kind {
        MemoryNodeKind::Project => project_ids.contains(id),
        MemoryNodeKind::Asset => asset_ids.contains(id),
        MemoryNodeKind::Memory => entry_ids.contains(id),
    };

    let mut removed = 0usize;
    for link in db.list_memory_links()? {
        if (!exists(link.from_kind, &link.from_id) || !exists(link.to_kind, &link.to_id))
            && db.delete_memory_link(&link.id)?
        {
            removed += 1;
        }
    }
    Ok(removed)
}
