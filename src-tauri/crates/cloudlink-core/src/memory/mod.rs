//! P11c 分层共享记忆与任务交接核心引擎（PRD §3.5、§3.6、F-312、F-315、§8.8.3、§8.8.7）。
//! - 写前执行 gitleaks 密钥扫描与指令注入检查；命中直接拒绝并提示重写。
//! - 所有修改与回退均写入不可变 `.revisions/` 快照，记忆变更不触发 Skill 重编译。
//! - 按当前调用方可见范围严格过滤索引、正文、修订、任务与交接；多资源无法可靠拆分时整条隐藏。

pub mod fs;
pub mod tasks;
pub mod wiki;

pub use wiki::{backlinks_for_node, build_graph, delete_link, entry_detail, save_link, search_entries};

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use sha2::{Digest, Sha256};

use crate::compile::{lint, render, secrets::Scanner};
use crate::db::{Db, MemoryOrganizeMeta};
use crate::error::{AppError, Result};
use crate::model::Detail;
use crate::model::asset::Asset;
use crate::model::env::EnvId;
use crate::model::guard::InvocationSource;
use crate::model::memory::*;
use crate::model::misc::{ActivityItem, ActivityKind, ActivityMessageId, IpcErrorId};
use crate::model::notes::{AgentNoteFlag, AgentNoteStatus};
use crate::model::project::{Project, ProjectLinkStatus, ProjectLinkVerification};
use crate::model::task::Task;
use crate::params;
use crate::paths::Paths;
use crate::time;

/// `MEMORY.md` 索引硬预算（PRD §3.5、§8.8.3：≤ 200 行、约 20KB）
pub const INDEX_MAX_LINES: usize = 200;
pub const INDEX_MAX_BYTES: usize = 20 * 1024;
/// L2 整理建议阈值
const L2_LINE_THRESHOLD: usize = 160;
const L2_BYTE_THRESHOLD: usize = 16 * 1024;
const L2_WRITE_THRESHOLD: u32 = 20;

const MAX_TITLE_CHARS: usize = 160;
const MAX_CONTENT_BYTES: usize = 16 * 1024;
const MAX_EVIDENCE_CHARS: usize = 500;

/// 调用方可见范围：桌面 UI 为 `Unrestricted`（本机全部），CLI／远程按已授权资源与项目集合严格收敛。
#[derive(Debug, Clone, Default)]
pub struct VisibilityScope {
    /// `None` 表示桌面全量视图；`Some(set)` 表示仅允许披露 `set` 内的资源。
    pub allowed_asset_ids: Option<BTreeSet<String>>,
    /// 远程客户端显式授权的项目集合（支持只有工作区、无关联服务器的项目读写交接与记忆）。
    /// `None` 表示本机 CLI 模式（按资产关联判断项目可见性）或桌面全量视图。
    pub allowed_project_ids: Option<BTreeSet<String>>,
}

impl VisibilityScope {
    pub fn desktop() -> Self {
        Self {
            allowed_asset_ids: None,
            allowed_project_ids: None,
        }
    }

    pub fn restricted(asset_ids: impl IntoIterator<Item = String>) -> Self {
        Self {
            allowed_asset_ids: Some(asset_ids.into_iter().collect()),
            allowed_project_ids: None,
        }
    }

    pub fn restricted_with_projects(
        asset_ids: impl IntoIterator<Item = String>,
        project_ids: impl IntoIterator<Item = String>,
    ) -> Self {
        Self {
            allowed_asset_ids: Some(asset_ids.into_iter().collect()),
            allowed_project_ids: Some(project_ids.into_iter().collect()),
        }
    }

    pub fn allows_explicit_project(&self, project_id: &str) -> bool {
        self.allowed_project_ids
            .as_ref()
            .is_some_and(|allowed| allowed.contains(project_id))
    }

    pub fn allows_asset(&self, asset_id: &str) -> bool {
        match &self.allowed_asset_ids {
            None => true,
            Some(allowed) => allowed.contains(asset_id),
        }
    }

    pub fn allows_all_assets(&self, asset_ids: &[String]) -> bool {
        match &self.allowed_asset_ids {
            None => true,
            Some(allowed) => asset_ids.iter().all(|id| allowed.contains(id)),
        }
    }

    /// 某项目在当前范围下是否可见：显式项目授权直接允许；本机 CLI 模式要求至少有一项已确认且有效的关联资源在范围内。
    pub fn project_visible(&self, project: &Project) -> bool {
        if self.allowed_asset_ids.is_none() && self.allowed_project_ids.is_none() {
            return true;
        }
        if let Some(allowed_projects) = &self.allowed_project_ids {
            return allowed_projects.contains(&project.id);
        }
        let Some(allowed) = &self.allowed_asset_ids else {
            return true;
        };
        project.links.iter().any(|l| {
            l.status == ProjectLinkStatus::Confirmed
                && l.verification == ProjectLinkVerification::Valid
                && allowed.contains(&l.asset_id)
        })
    }

    /// 项目已确认关联的资源是否全部处于当前可见范围内（用于判断未标注 `asset_ids` 的项目级内容是否可能泄露其他资源）。
    /// 对显式授权且零关联服务器的纯工作区项目，不存在未授权资产可泄漏，允许读写其自身交接与记忆。
    pub fn project_fully_visible(&self, project: &Project) -> bool {
        if self.allowed_asset_ids.is_none() && self.allowed_project_ids.is_none() {
            return true;
        }
        let confirmed: Vec<&str> = project
            .links
            .iter()
            .filter(|l| l.status == ProjectLinkStatus::Confirmed && l.verification == ProjectLinkVerification::Valid)
            .map(|l| l.asset_id.as_str())
            .collect();
        if let Some(allowed_projects) = &self.allowed_project_ids {
            if !allowed_projects.contains(&project.id) {
                return false;
            }
            return match &self.allowed_asset_ids {
                None => true,
                Some(allowed) => confirmed.iter().all(|id| allowed.contains(*id)),
            };
        }
        let Some(allowed) = &self.allowed_asset_ids else {
            return true;
        };
        !confirmed.is_empty() && confirmed.iter().all(|id| allowed.contains(*id))
    }

    /// 判断文本是否意外提及了未授权资源的 ID 或公开标识（防未标记资源在全局文本中泄漏）。
    pub fn mentions_unauthorized_asset(&self, text: &str, assets: &[Asset]) -> bool {
        let Some(allowed) = &self.allowed_asset_ids else {
            return false;
        };
        let lower = text.to_ascii_lowercase();
        for asset in assets {
            if allowed.contains(asset.id()) {
                continue;
            }
            if contains_identifier(&lower, &asset.id().to_ascii_lowercase()) {
                return true;
            }
            let handle = asset.handle().trim().to_ascii_lowercase();
            if handle.len() >= 3 && contains_identifier(&lower, &handle) {
                return true;
            }
            let name = asset.name().trim().to_ascii_lowercase();
            if name.chars().count() >= 2 && lower.contains(&name) {
                return true;
            }
        }
        false
    }

    /// 判断一条记忆在当前调用方范围下是否允许披露（PRD §8.8.3：多资源无法可靠拆分时整条隐藏）。
    pub fn entry_visible(&self, entry: &MemoryEntry, assets: &[Asset], projects: &[Project]) -> bool {
        if entry.status == MemoryStatus::Archived {
            return false;
        }
        let Some(allowed) = &self.allowed_asset_ids else {
            return true;
        };
        if !entry.asset_ids.iter().all(|id| allowed.contains(id))
            || self
                .check_memory_text(assets, &entry.title, &entry.content, entry.verification_evidence.as_deref())
                .is_err()
        {
            return false;
        }
        match entry.scope {
            MemoryScope::Asset => entry.asset_id.as_deref().is_some_and(|id| allowed.contains(id)),
            MemoryScope::Project => {
                let Some(project) = entry
                    .project_id
                    .as_deref()
                    .and_then(|pid| projects.iter().find(|p| p.id == pid))
                else {
                    return false;
                };
                self.project_visible(project) && (!entry.asset_ids.is_empty() || self.project_fully_visible(project))
            }
            MemoryScope::Global => true,
        }
    }

    pub(crate) fn check_memory_text(
        &self,
        assets: &[Asset],
        title: &str,
        content: &str,
        evidence: Option<&str>,
    ) -> Result<()> {
        let Some(allowed) = &self.allowed_asset_ids else {
            return Ok(());
        };
        let text = [title, content, evidence.unwrap_or_default()];
        if text.iter().any(|value| self.mentions_unauthorized_asset(value, assets)) {
            return Err(AppError::ipc(IpcErrorId::ScopeDenied));
        }
        // Global and project notes may contain a server field even without an explicit asset ID.
        for asset in assets {
            if contains_disabled_export(asset, &text) {
                return Err(AppError::ipc(if allowed.contains(asset.id()) {
                    IpcErrorId::MemoryExportDisabled
                } else {
                    IpcErrorId::ScopeDenied
                }));
            }
        }
        Ok(())
    }

    /// 判断一条记忆修订是否可见（即使当前版本移除了某资源，含未授权资源的历史修订也不可披露）。
    pub fn revision_visible(
        &self,
        entry: &MemoryEntry,
        rev: &MemoryRevision,
        assets: &[Asset],
        projects: &[Project],
    ) -> bool {
        if !self.entry_visible(entry, assets, projects) {
            return false;
        }
        if !self.allows_all_assets(&rev.asset_ids) {
            return false;
        }
        self.check_memory_text(assets, &rev.title, &rev.content, rev.verification_evidence.as_deref())
            .is_ok()
    }
}

fn contains_disabled_export(asset: &Asset, texts: &[&str]) -> bool {
    asset.as_server().is_some_and(|server| {
        lint::disabled_exports(server)
            .iter()
            .any(|(_, value)| texts.iter().any(|text| text.contains(value)))
    })
}

fn contains_identifier(haystack_lower: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return false;
    }
    let bytes = haystack_lower.as_bytes();
    let nbytes = needle_lower.as_bytes();
    let mut start = 0;
    while let Some(pos) = haystack_lower[start..].find(needle_lower) {
        let abs = start + pos;
        let before_ok = abs == 0 || !is_ident_byte(bytes[abs - 1]);
        let after_idx = abs + nbytes.len();
        let after_ok = after_idx >= bytes.len() || !is_ident_byte(bytes[after_idx]);
        if before_ok && after_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')
}

/// 根据 SQLite 里的最新 `targets` / `inclusions` / `deliveries` 解析本机 CLI 的严格可见范围。
/// 撤权后立即生效，不依赖任何过期缓存。
pub fn resolve_cli_scope(
    db: &Db,
    env_id: &EnvId,
    target_agent_key: Option<&str>,
    explicit_asset_id: Option<&str>,
) -> Result<VisibilityScope> {
    if target_agent_key.is_none() && explicit_asset_id.is_none() {
        return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
    }
    let assets = db.list_assets()?;
    let targets = db.list_targets()?;
    let inclusions = db.list_inclusions()?;
    let deliveries = db.list_deliveries()?;

    let mut allowed: BTreeSet<String> = if let Some(agent_key) = target_agent_key {
        let enabled_targets: Vec<_> = targets
            .iter()
            .filter(|t| t.enabled && &t.env_id == env_id && t.agent_key == agent_key)
            .collect();
        if enabled_targets.is_empty() {
            return Err(AppError::ipc(IpcErrorId::ScopeDenied));
        }
        let mut ids: BTreeSet<String> = inclusions
            .iter()
            .filter(|i| i.included && &i.env_id == env_id && i.agent_key == agent_key)
            .map(|i| i.asset_id.clone())
            .collect();
        // 同步核对资源最新勾选状态，撤选立即收窄。
        ids.retain(|id| {
            assets
                .iter()
                .find(|a| a.id() == id)
                .is_some_and(|a| a.agent().agents.iter().any(|k| k == agent_key))
        });
        // 若存在共用目录交集回执（delivery.asset_ids），按实际送达交集再收窄。
        for target in &enabled_targets {
            if let Some(delivery) = deliveries.iter().find(|d| d.target_id == target.id)
                && let Some(delivered_ids) = &delivery.asset_ids
            {
                let delivered: BTreeSet<&str> = delivered_ids.iter().map(String::as_str).collect();
                ids.retain(|id| delivered.contains(id.as_str()));
            }
        }
        ids
    } else {
        // 仅传 `--asset` 时，核验该资源在目标环境中对至少一个已启用目标有效列入，并严格收敛为仅此单项资源。
        let aid = explicit_asset_id.expect("checked above");
        let enabled_keys: BTreeSet<&str> = targets
            .iter()
            .filter(|t| t.enabled && &t.env_id == env_id)
            .map(|t| t.agent_key.as_str())
            .collect();
        let valid = assets.iter().find(|a| a.id() == aid).is_some_and(|asset| {
            inclusions.iter().any(|i| {
                i.included
                    && i.asset_id == aid
                    && &i.env_id == env_id
                    && enabled_keys.contains(i.agent_key.as_str())
                    && asset.agent().agents.iter().any(|k| k == &i.agent_key)
            })
        });
        if !valid {
            return Err(AppError::ipc(IpcErrorId::ScopeDenied));
        }
        BTreeSet::from([aid.to_string()])
    };

    if let Some(aid) = explicit_asset_id {
        if !allowed.contains(aid) {
            return Err(AppError::ipc(IpcErrorId::ScopeDenied));
        }
        allowed.retain(|id| id == aid);
    }
    Ok(VisibilityScope::restricted(allowed))
}

/// 写前安检（PRD §8.8.3）：先执行 gitleaks 密钥扫描，再检查疑似指令注入；命中立即拒绝。
pub fn security_check(text: &str) -> Result<()> {
    if text.contains('\0') {
        return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
    }
    if let Some((_, rule)) = Scanner::get().scan(text).into_iter().next() {
        return Err(AppError::ipc_with(
            IpcErrorId::MemoryHasSecret,
            params! {"rule" => rule},
        ));
    }
    if lint::looks_like_injection(text) {
        return Err(AppError::ipc(IpcErrorId::MemoryHasInjection));
    }
    Ok(())
}

pub fn sanitize_slug(raw: &str, fallback: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().to_ascii_lowercase().chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            out.push(ch);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 64 {
            break;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

fn asset_slug(assets: &[Asset], asset_id: &str) -> String {
    let refs: Vec<&Asset> = assets.iter().collect();
    let names = render::detail_names(&refs);
    names
        .get(asset_id)
        .cloned()
        .unwrap_or_else(|| sanitize_slug(asset_id, "asset"))
}

fn entry_file_path(
    scope: MemoryScope,
    topic: &str,
    asset_id: Option<&str>,
    project_id: Option<&str>,
    assets: &[Asset],
) -> String {
    match scope {
        MemoryScope::Global => format!("global/{topic}.md"),
        MemoryScope::Asset => {
            let slug = asset_id
                .map(|id| asset_slug(assets, id))
                .unwrap_or_else(|| sanitize_slug(topic, "asset"));
            format!("assets/{slug}.md")
        }
        MemoryScope::Project => {
            let pid = project_id
                .map(|p| sanitize_slug(p, "project"))
                .unwrap_or_else(|| "project".into());
            format!("projects/{pid}/{topic}.md")
        }
    }
}

fn sha256_short(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let mut hex = String::with_capacity(16);
    for b in &digest[..8] {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

fn normalize_written_date(raw: Option<&str>, fallback_secs: i64) -> String {
    if let Some(raw) = raw {
        if let Some(secs) = time::parse_rfc3339(raw) {
            return time::format_date(secs);
        }
        if raw.len() == 10
            && let Some(secs) = time::parse_rfc3339(&format!("{raw}T00:00:00Z"))
        {
            return time::format_date(secs);
        }
    }
    time::format_date(fallback_secs)
}

fn render_revision_snapshot(entry: &MemoryEntry, rev: &MemoryRevision) -> String {
    let mut lines = vec![
        "---".to_string(),
        format!("entryId: {}", entry.id),
        format!("revision: {}", rev.revision),
        format!("scope: {}", entry.scope.as_str()),
        format!("kind: {}", rev.kind.label_en()),
        format!("status: {}", rev.status.as_str()),
        format!("createdAt: {}", rev.created_at),
    ];
    if let Some(from) = rev.reverted_from_revision {
        lines.push(format!("revertedFromRevision: {from}"));
    }
    if let Some(verified) = &rev.verified_at {
        lines.push(format!("verifiedAt: {verified}"));
    }
    lines.push("---".into());
    lines.push(String::new());
    lines.push(format!("# {}", rev.title));
    lines.push(String::new());
    lines.push(rev.content.clone());
    if let Some(evidence) = &rev.verification_evidence {
        lines.push(String::new());
        lines.push(format!("> Verification: {evidence}"));
    }
    lines.push(String::new());
    lines.join("\n")
}

fn render_topic_markdown(file_path: &str, entries: &[&MemoryEntry], all_links: &[MemoryLink]) -> String {
    let mut out = String::new();
    out.push_str(&format!("# {file_path}\n\n"));
    out.push_str("> Managed by CloudLink shared memory. Edit via CloudLink or `cloudlink-guard memory`.\n\n");
    let mut sorted: Vec<&MemoryEntry> = entries.to_vec();
    sorted.sort_by(|a, b| {
        a.kind
            .priority()
            .cmp(&b.kind.priority())
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    for entry in sorted {
        let status_tag = match entry.status {
            MemoryStatus::Active => "",
            MemoryStatus::PossiblyStale => " [possibly-stale]",
            MemoryStatus::Conflicted => " [conflict]",
            MemoryStatus::Archived => " [archived]",
        };
        let verified = entry
            .verified_at
            .as_deref()
            .map(|v| format!(" | verified: {}", normalize_written_date(Some(v), 0)))
            .unwrap_or_default();
        out.push_str(&format!(
            "## {} (`{}` · {} · {}{}){}\n\n",
            entry.title,
            entry.id,
            entry.kind.label_en(),
            entry.written_date,
            verified,
            status_tag
        ));
        out.push_str(entry.content.trim());
        out.push('\n');
        if let Some(evidence) = &entry.verification_evidence {
            out.push_str(&format!("\n- Verification: {evidence}\n"));
        }
        let incident: Vec<String> = all_links
            .iter()
            .filter(|l| {
                (l.from_kind == MemoryNodeKind::Memory && l.from_id == entry.id)
                    || (l.to_kind == MemoryNodeKind::Memory && l.to_id == entry.id)
            })
            .map(|l| {
                let (dir, peer_kind, peer_id) = if l.from_kind == MemoryNodeKind::Memory && l.from_id == entry.id {
                    ("->", l.to_kind.as_str(), l.to_id.as_str())
                } else {
                    ("<-", l.from_kind.as_str(), l.from_id.as_str())
                };
                let status = if l.verification == MemoryLinkVerification::Unverified {
                    " [unverified]"
                } else {
                    ""
                };
                match l.meaning.as_deref() {
                    Some(m) if !m.trim().is_empty() => {
                        format!("{dir} `{peer_kind}:{peer_id}` ({}: {m}{status})", l.relation.as_str())
                    }
                    _ => format!("{dir} `{peer_kind}:{peer_id}` ({}{status})", l.relation.as_str()),
                }
            })
            .collect();
        if !incident.is_empty() {
            out.push_str(&format!("\n- Links: {}\n", incident.join("; ")));
        }
        if !entry.conflict_ids.is_empty() {
            out.push_str(&format!("\n- Conflicts with: {}\n", entry.conflict_ids.join(", ")));
        }
        out.push('\n');
    }
    out
}

/// 写回全部受管主题 Markdown 文件与 `MEMORY.md`（不触发 Skill 重编译）。
fn sync_materialized_files(paths: &Paths, db: &Db, now_secs: i64) -> Result<()> {
    // Lock the writer before reading the queue so an older process can never publish a stale view last.
    let tx = db.memory_transaction()?;
    for (path, markdown) in db.pending_files()? {
        if let Some(text) = markdown {
            fs::write_managed(paths, &path, text.as_bytes())?;
        } else {
            fs::remove_managed_file(paths, &path)?;
        }
    }
    let assets = db.list_assets()?;
    let projects = db.list_projects()?;
    let entries = db.list_memory_entries()?;
    let all_links = db.list_memory_links()?;
    let active_entries: Vec<&MemoryEntry> = entries.iter().filter(|e| e.status != MemoryStatus::Archived).collect();

    let mut by_file: BTreeMap<String, Vec<&MemoryEntry>> = BTreeMap::new();
    for entry in &active_entries {
        by_file.entry(entry.file_path.clone()).or_default().push(entry);
    }

    let mut keep_global = BTreeSet::new();
    let mut keep_assets = BTreeSet::new();
    let mut keep_projects = BTreeSet::new();

    for (rel, list) in &by_file {
        let md = render_topic_markdown(rel, list, &all_links);
        fs::write_managed(paths, rel, md.as_bytes())?;
        if rel.starts_with("global/") {
            keep_global.insert(rel.clone());
        } else if rel.starts_with("assets/") {
            keep_assets.insert(rel.clone());
        } else if rel.starts_with("projects/") {
            keep_projects.insert(rel.clone());
        }
    }
    fs::prune_stale_md_files(paths, "global", &keep_global)?;
    fs::prune_stale_md_files(paths, "assets", &keep_assets)?;
    fs::prune_stale_md_files(paths, "projects", &keep_projects)?;

    let index = build_index(db, &VisibilityScope::desktop(), None, &assets, &projects, now_secs)?;
    fs::write_managed(paths, "MEMORY.md", index.markdown.as_bytes())?;
    db.set_memory_sync_pending(false)?;
    tx.commit()?;
    Ok(())
}

pub fn retry_pending_sync(paths: &Paths, db: &Db, now_secs: i64) {
    if db.memory_sync_pending().unwrap_or(true)
        && let Err(err) = sync_materialized_files(paths, db, now_secs)
    {
        log::warn!("Saved to SQLite; Markdown synchronization pending: {err}");
    }
}

fn commit_changes(paths: &Paths, db: &Db, tx: rusqlite::Transaction<'_>, now_secs: i64) -> Result<()> {
    db.set_memory_sync_pending(true)?;
    tx.commit()?;
    retry_pending_sync(paths, db, now_secs);
    Ok(())
}

fn request_key(raw: Option<&str>) -> Result<Option<&str>> {
    let key = raw.map(str::trim).filter(|key| !key.is_empty());
    if let Some(value) = key {
        if value.len() > 256 || value.chars().any(char::is_control) {
            return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
        }
        security_check(value)?;
    }
    Ok(key)
}

/// 生成按调用方可见范围过滤并控预算（≤ 200 行、≤ 20KB）的 `MEMORY.md` 索引与 L2 整理建议。
pub fn build_index(
    db: &Db,
    scope: &VisibilityScope,
    project_filter: Option<&str>,
    assets: &[Asset],
    projects: &[Project],
    now_secs: i64,
) -> Result<MemoryIndex> {
    let all_entries = db.list_memory_entries()?;
    let all_tasks = db.list_tasks()?;
    let meta = db.get_memory_organize_meta()?;

    let mut visible_entries: Vec<&MemoryEntry> = all_entries
        .iter()
        .filter(|e| scope.entry_visible(e, assets, projects))
        .filter(|e| project_filter.is_none_or(|pid| e.project_id.as_deref() == Some(pid)))
        .collect();

    visible_entries.sort_by(|a, b| {
        a.kind
            .priority()
            .cmp(&b.kind.priority())
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| a.id.cmp(&b.id))
    });

    let visible_open_tasks: Vec<&Task> = all_tasks
        .iter()
        .filter(|t| !t.status.is_ended() && !t.handoff_archived)
        .filter(|t| tasks::task_visible(t, scope, projects))
        .filter(|t| project_filter.is_none_or(|pid| t.project_id.as_deref() == Some(pid)))
        .collect();

    let mut lines: Vec<String> = vec![
        "# CloudLink Shared Memory Index".into(),
        format!(
            "> Updated: {} | Budget: <= {} lines / {} KiB | Scoped view",
            time::format_date(now_secs),
            INDEX_MAX_LINES,
            INDEX_MAX_BYTES / 1024
        ),
        String::new(),
    ];
    let mut byte_total: usize = lines.iter().map(|l| l.len() + 1).sum();
    let mut truncated = false;
    let mut index_items = Vec::new();

    let push_line = |line: String, lines: &mut Vec<String>, byte_total: &mut usize| -> bool {
        let extra = line.len() + 1;
        // 预留 2 行和 160 字节给截断说明，严格不超过 200 行与 20KB。
        if lines.len() + 2 > INDEX_MAX_LINES || *byte_total + extra + 160 > INDEX_MAX_BYTES {
            return false;
        }
        lines.push(line);
        *byte_total += extra;
        true
    };

    if !visible_open_tasks.is_empty() && push_line("## Active tasks & handoffs".into(), &mut lines, &mut byte_total) {
        for task in &visible_open_tasks {
            let unknown = if task.result_unknown { " [verify-first]" } else { "" };
            let ptr = task.handoff_path.as_deref().unwrap_or("handoffs/");
            let line = format!(
                "- [{}] {} ({}{}) -> `{}` (task `{}`)",
                normalize_written_date(Some(&task.updated_at), now_secs),
                compact_one_line(&task.title, 80),
                task.status.as_str(),
                unknown,
                ptr,
                task.id
            );
            if !push_line(line, &mut lines, &mut byte_total) {
                truncated = true;
                break;
            }
        }
        let _ = push_line(String::new(), &mut lines, &mut byte_total);
    }

    let visible_projects_map: BTreeMap<&str, &Project> = projects
        .iter()
        .filter(|p| scope.project_visible(p))
        .map(|p| (p.id.as_str(), p))
        .collect();
    let visible_assets_map: BTreeMap<&str, &Asset> = assets
        .iter()
        .filter(|a| scope.allows_asset(a.id()))
        .map(|a| (a.id(), a))
        .collect();

    let sections = [
        (MemoryScope::Global, "## Global"),
        (MemoryScope::Project, "## Projects"),
        (MemoryScope::Asset, "## Assets"),
    ];

    for (sec_scope, heading) in sections {
        let group: Vec<&MemoryEntry> = visible_entries
            .iter()
            .copied()
            .filter(|e| e.scope == sec_scope)
            .collect();
        if group.is_empty() {
            continue;
        }
        if !push_line(heading.into(), &mut lines, &mut byte_total) {
            truncated = true;
            break;
        }
        for entry in group {
            let tag = match entry.status {
                MemoryStatus::PossiblyStale => " [possibly-stale]",
                MemoryStatus::Conflicted => " [conflict]",
                _ => match entry.kind {
                    MemoryKind::Inferred => " [unverified]",
                    MemoryKind::UserConvention => " [convention]",
                    _ => "",
                },
            };
            let owner_prefix = match entry.scope {
                MemoryScope::Project => entry
                    .project_id
                    .as_deref()
                    .and_then(|pid| visible_projects_map.get(pid))
                    .map(|p| format!("[{}] ", compact_one_line(&p.name, 40)))
                    .unwrap_or_default(),
                MemoryScope::Asset => entry
                    .asset_id
                    .as_deref()
                    .and_then(|aid| visible_assets_map.get(aid))
                    .map(|a| format!("[{}] ", compact_one_line(a.name(), 40)))
                    .unwrap_or_default(),
                MemoryScope::Global => String::new(),
            };
            let line = format!(
                "- [{}] {}{} ({}{}) -> `{}` (`{}` v{})",
                entry.written_date,
                owner_prefix,
                compact_one_line(&entry.title, 84),
                entry.kind.label_en(),
                tag,
                entry.file_path,
                entry.id,
                entry.revision
            );
            if !push_line(line, &mut lines, &mut byte_total) {
                truncated = true;
                break;
            }
            index_items.push(MemoryIndexItem {
                id: entry.id.clone(),
                scope: entry.scope,
                topic: entry.topic.clone(),
                file_path: entry.file_path.clone(),
                title: entry.title.clone(),
                kind: entry.kind,
                status: entry.status,
                written_date: entry.written_date.clone(),
                verified_at: entry.verified_at.clone(),
                asset_id: entry.asset_id.clone(),
                project_id: entry.project_id.clone(),
                revision: entry.revision,
            });
        }
        let _ = push_line(String::new(), &mut lines, &mut byte_total);
    }

    if truncated {
        let omitted = visible_entries.len().saturating_sub(index_items.len());
        lines.push(format!(
            "> Truncated to fit budget ({omitted} more entries available via `memory read`). Consider L2 organization."
        ));
    }

    let markdown = lines.join("\n") + "\n";
    let line_count = markdown.lines().count();
    let byte_count = markdown.len();
    let l2_advice = compute_l2_advice(&visible_entries, &meta, line_count, byte_count, truncated);

    Ok(MemoryIndex {
        markdown,
        line_count: line_count as u32,
        byte_count: byte_count as u32,
        line_limit: INDEX_MAX_LINES as u32,
        byte_limit: INDEX_MAX_BYTES as u32,
        truncated,
        entries: index_items,
        l2_advice,
    })
}

fn compute_l2_advice(
    visible_entries: &[&MemoryEntry],
    meta: &MemoryOrganizeMeta,
    line_count: usize,
    byte_count: usize,
    truncated: bool,
) -> MemoryOrganizeAdvice {
    let mut reasons = Vec::new();
    if truncated || line_count >= L2_LINE_THRESHOLD {
        reasons.push(MemoryOrganizeReasonId::IndexNearLineLimit);
    }
    if truncated || byte_count >= L2_BYTE_THRESHOLD {
        reasons.push(MemoryOrganizeReasonId::IndexNearByteLimit);
    }
    if meta.writes_since_organize >= L2_WRITE_THRESHOLD {
        reasons.push(MemoryOrganizeReasonId::WritesSinceOrganize);
    }
    let conflict_count = visible_entries
        .iter()
        .filter(|e| e.status == MemoryStatus::Conflicted || !e.conflict_ids.is_empty())
        .count() as u32;
    if conflict_count > 0 {
        reasons.push(MemoryOrganizeReasonId::ConflictsPresent);
    }
    let stale_count = visible_entries
        .iter()
        .filter(|e| e.status == MemoryStatus::PossiblyStale)
        .count() as u32;
    if stale_count > 0 {
        reasons.push(MemoryOrganizeReasonId::StaleEntriesPresent);
    }
    // 同一范围与主题下条目过多时提醒去重
    let mut topic_counts: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    for entry in visible_entries {
        *topic_counts
            .entry((entry.scope.as_str(), entry.file_path.as_str()))
            .or_default() += 1;
    }
    if topic_counts.values().any(|&c| c >= 12) {
        reasons.push(MemoryOrganizeReasonId::DuplicatesSuspected);
    }

    let needed = !reasons.is_empty();
    let suggested_prompt = if needed {
        "Review visible CloudLink shared memory via `cloudlink-guard memory index` and `read`. Merge duplicate experience entries and re-verify or archive possibly-stale items, while strictly preserving all `user-convention` entries, conflicting evidence, immutable revision history, and active task handoffs.".into()
    } else {
        String::new()
    };

    MemoryOrganizeAdvice {
        needed,
        reasons,
        writes_since_organize: meta.writes_since_organize,
        index_lines: line_count as u32,
        index_bytes: byte_count as u32,
        conflict_count,
        stale_count,
        suggested_prompt,
    }
}

fn compact_one_line(s: &str, max_chars: usize) -> String {
    let clean: String = s
        .split(['\r', '\n'])
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if clean.chars().count() > max_chars {
        format!("{}…", clean.chars().take(max_chars - 1).collect::<String>())
    } else {
        clean
    }
}

/// 按可见范围保存（新建或更新）一条共享记忆；保留用户约定优先级与冲突记录。
pub fn save_entry(
    paths: &Paths,
    db: &Db,
    input: MemoryEntryInput,
    source: MemorySource,
    caller: Option<InvocationSource>,
    scope_guard: &VisibilityScope,
    now_secs: i64,
) -> Result<MemoryEntry> {
    save_entry_with_activity(paths, db, input, source, caller, scope_guard, now_secs).map(|(entry, _)| entry)
}

/// Commit the activity alongside the request receipt. A replay has no new event to deliver.
pub fn save_entry_with_activity(
    paths: &Paths,
    db: &Db,
    input: MemoryEntryInput,
    source: MemorySource,
    caller: Option<InvocationSource>,
    scope_guard: &VisibilityScope,
    now_secs: i64,
) -> Result<(MemoryEntry, Option<ActivityItem>)> {
    let title = input.title.trim();
    let content = input.content.trim();
    if title.is_empty()
        || title.chars().count() > MAX_TITLE_CHARS
        || title.chars().any(char::is_control)
        || content.is_empty()
        || content.len() > MAX_CONTENT_BYTES
    {
        return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
    }
    let evidence = input
        .verification_evidence
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    if evidence
        .as_deref()
        .is_some_and(|e| e.chars().count() > MAX_EVIDENCE_CHARS || e.contains('\0'))
    {
        return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
    }

    // 写前密钥与指令注入检查（PRD §8.8.3）
    security_check(title)?;
    security_check(content)?;
    if let Some(ev) = &evidence {
        security_check(ev)?;
    }

    let tx = db.memory_transaction()?;
    let assets = db.list_assets()?;
    let projects = db.list_projects()?;
    let key = request_key(input.idempotency_key.as_deref())?;
    if let Some(key) = key
        && let Some(entry) = db.memory_request(key)?
    {
        if !scope_guard.entry_visible(&entry, &assets, &projects) || input.id.as_ref().is_some_and(|id| id != &entry.id)
        {
            return Err(AppError::ipc(IpcErrorId::ScopeDenied));
        }
        tx.commit()?;
        retry_pending_sync(paths, db, now_secs);
        return Ok((entry, None));
    }

    // 校验范围归属与调用方授权边界
    let mut asset_ids_set: BTreeSet<String> = input
        .asset_ids
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if let Some(aid) = input.asset_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        asset_ids_set.insert(aid.to_string());
    }
    let (asset_id, project_id) = match input.scope {
        MemoryScope::Global => (None, None),
        MemoryScope::Asset => {
            let aid = input
                .asset_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| AppError::ipc(IpcErrorId::SettingsInvalid))?;
            if !assets.iter().any(|a| a.id() == aid) {
                return Err(AppError::ipc_with(IpcErrorId::NotFound, params! {"id" => aid}));
            }
            asset_ids_set.insert(aid.to_string());
            (Some(aid.to_string()), None)
        }
        MemoryScope::Project => {
            let pid = input
                .project_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| AppError::ipc(IpcErrorId::SettingsInvalid))?;
            let project = projects
                .iter()
                .find(|p| p.id == pid)
                .ok_or_else(|| AppError::ipc_with(IpcErrorId::NotFound, params! {"id" => pid}))?;
            if !scope_guard.project_visible(project) {
                return Err(AppError::ipc(IpcErrorId::ScopeDenied));
            }
            // 受限调用方写入项目记忆但未显式列举 assetIds 时，自动限定在其可见的项目关联资源内。
            if asset_ids_set.is_empty()
                && let Some(allowed) = &scope_guard.allowed_asset_ids
            {
                for link in &project.links {
                    if link.status == ProjectLinkStatus::Confirmed
                        && link.verification == ProjectLinkVerification::Valid
                        && allowed.contains(&link.asset_id)
                    {
                        asset_ids_set.insert(link.asset_id.clone());
                    }
                }
            }
            (None, Some(pid.to_string()))
        }
    };

    let asset_ids: Vec<String> = asset_ids_set.into_iter().collect();
    if !scope_guard.allows_all_assets(&asset_ids) {
        return Err(AppError::ipc(IpcErrorId::ScopeDenied));
    }
    scope_guard.check_memory_text(&assets, title, content, evidence.as_deref())?;

    let default_topic = match input.scope {
        MemoryScope::Global => "conventions".to_string(),
        MemoryScope::Asset => asset_id
            .as_deref()
            .map(|id| asset_slug(&assets, id))
            .unwrap_or_else(|| "asset".into()),
        MemoryScope::Project => "overview".to_string(),
    };
    let topic = input
        .topic
        .as_deref()
        .map(|t| sanitize_slug(t, &default_topic))
        .unwrap_or(default_topic);
    let file_path = entry_file_path(input.scope, &topic, asset_id.as_deref(), project_id.as_deref(), &assets);

    let now_iso = time::format_rfc3339(now_secs);
    let today = time::format_date(now_secs);

    let existing = input.id.as_deref().map(|id| db.require_memory_entry(id)).transpose()?;

    if let Some(old) = &existing {
        if !scope_guard.entry_visible(old, &assets, &projects) {
            return Err(AppError::ipc(IpcErrorId::ScopeDenied));
        }
        if let Some(expected) = input.expected_revision
            && old.revision != expected
        {
            return Err(AppError::ipc(IpcErrorId::MemoryStale));
        }
        // PRD §8.8.3：用户明确约定优先，Agent 不可静默覆盖用户约定。
        if old.kind == MemoryKind::UserConvention && source != MemorySource::User {
            return Err(AppError::ipc_with(
                IpcErrorId::MemoryConventionProtected,
                params! {"id" => old.id.clone()},
            ));
        }
    }

    // 检查是否存在与已有用户约定或其他条目的冲突（保留双方及冲突依据）
    let mut conflict_ids: BTreeSet<String> = existing
        .as_ref()
        .filter(|_| input.resolve_conflicts != Some(true))
        .map(|e| e.conflict_ids.iter().cloned().collect())
        .unwrap_or_default();
    if let Some(explicit_conflict) = input.conflicts_with.as_deref().map(str::trim).filter(|s| !s.is_empty())
        && let Some(other) = db.get_memory_entry(explicit_conflict)?
        && scope_guard.entry_visible(&other, &assets, &projects)
    {
        conflict_ids.insert(other.id);
    }

    let mut conflict_targets_to_link: Vec<MemoryEntry> = Vec::new();
    if existing.is_none() && source != MemorySource::User {
        let all_entries = db.list_memory_entries()?;
        for other in all_entries {
            if other.status == MemoryStatus::Archived {
                continue;
            }
            let same_bucket = other.scope == input.scope
                && other.asset_id == asset_id
                && other.project_id == project_id
                && other.topic == topic;
            let same_title = other.title.eq_ignore_ascii_case(title);
            if same_bucket
                && other.kind == MemoryKind::UserConvention
                && (same_title || input.kind == MemoryKind::UserConvention)
                && other.content.trim() != content
            {
                conflict_ids.insert(other.id.clone());
                conflict_targets_to_link.push(other);
            }
        }
    }

    let has_conflict = !conflict_ids.is_empty() && input.resolve_conflicts != Some(true);
    let status = if has_conflict {
        MemoryStatus::Conflicted
    } else {
        MemoryStatus::Active
    };
    let stale_reason = if has_conflict {
        Some(Detail::new(MemoryStaleReasonId::ConflictDetected))
    } else {
        None
    };

    // Agent 未经用户确认不能自行伪造 user-convention，降级为 experience 或待核实。
    let effective_kind = if source == MemorySource::Agent && input.kind == MemoryKind::UserConvention {
        MemoryKind::Experience
    } else {
        input.kind
    };

    let verified_at = if input.verified == Some(true)
        || (effective_kind == MemoryKind::VerifiedFact && evidence.is_some())
        || source == MemorySource::User
    {
        Some(now_iso.clone())
    } else {
        existing.as_ref().and_then(|e| e.verified_at.clone())
    };

    let id = existing
        .as_ref()
        .map(|e| e.id.clone())
        .unwrap_or_else(|| crate::new_id("mem"));
    let next_rev = existing.as_ref().map(|e| e.revision + 1).unwrap_or(1);

    let entry = MemoryEntry {
        id: id.clone(),
        scope: input.scope,
        topic,
        file_path,
        asset_id,
        asset_ids: asset_ids.clone(),
        project_id,
        title: title.to_string(),
        content: content.to_string(),
        kind: effective_kind,
        status,
        stale_reason,
        conflict_ids: conflict_ids.into_iter().collect(),
        source,
        caller,
        task_id: input
            .task_id
            .or_else(|| existing.as_ref().and_then(|e| e.task_id.clone())),
        operation_id: input
            .operation_id
            .or_else(|| existing.as_ref().and_then(|e| e.operation_id.clone())),
        verification_evidence: evidence.clone(),
        verified_at: verified_at.clone(),
        written_date: today,
        revision: next_rev,
        legacy_source_key: existing.as_ref().and_then(|e| e.legacy_source_key.clone()),
        created_at: existing
            .as_ref()
            .map(|e| e.created_at.clone())
            .unwrap_or_else(|| now_iso.clone()),
        updated_at: now_iso.clone(),
    };

    // 先落盘主条目，再在同一事务内校验并应用知识关联，随后把关联快照写入不可变修订。
    db.upsert_memory_entry_synced(&entry)?;
    if let Some(remove_ids) = &input.remove_link_ids {
        for link_id in remove_ids {
            if let Some(link) = db.get_memory_link(link_id)? {
                let incident = (link.from_kind == MemoryNodeKind::Memory && link.from_id == entry.id)
                    || (link.to_kind == MemoryNodeKind::Memory && link.to_id == entry.id);
                if incident {
                    db.delete_memory_link(link_id)?;
                }
            }
        }
    }
    if let Some(link_inputs) = &input.links {
        let link_source = if source == MemorySource::User {
            MemoryLinkSource::User
        } else {
            MemoryLinkSource::Agent
        };
        let default_ver = if effective_kind == MemoryKind::Inferred {
            MemoryLinkVerification::Unverified
        } else {
            MemoryLinkVerification::Verified
        };
        let link_ctx = wiki::LinkWriteContext {
            default_from: Some((MemoryNodeKind::Memory, &entry.id)),
            source: link_source,
            caller,
            default_verification: default_ver,
            scope: scope_guard,
            assets: &assets,
            projects: &projects,
            now_iso: &now_iso,
        };
        for link_input in link_inputs {
            wiki::upsert_link_in_tx(db, link_input, &link_ctx)?;
        }
    }
    let snapshot_links = db.list_memory_links_for_node(MemoryNodeKind::Memory, &entry.id)?;

    let rev_id = crate::new_id("mrev");
    let snapshot_path = format!(".revisions/{id}/rev_{next_rev:04}_{rev_id}.md");
    let revision = MemoryRevision {
        id: rev_id,
        entry_id: id.clone(),
        revision: next_rev,
        title: entry.title.clone(),
        content: entry.content.clone(),
        kind: entry.kind,
        status: entry.status,
        asset_ids,
        source,
        caller,
        verification_evidence: evidence,
        verified_at,
        reverted_from_revision: None,
        links: Some(snapshot_links),
        snapshot_path: snapshot_path.clone(),
        created_at: now_iso.clone(),
    };

    let snapshot_md = render_revision_snapshot(&entry, &revision);
    db.queue_memory_file(&snapshot_path, Some(&snapshot_md))?;
    db.upsert_memory_entry_with_revision(&entry, &revision)?;

    if let Some(key) = key {
        db.record_memory_request(key, &entry.id)?;
    }

    // 将冲突反向引用记录在原用户约定上（不改变用户约定的 Active 权威状态与正文）
    for mut other in conflict_targets_to_link {
        if !other.conflict_ids.contains(&entry.id) {
            other.conflict_ids.push(entry.id.clone());
            other.updated_at = now_iso.clone();
            db.update_memory_entry_metadata(&other)?;
        }
    }

    // 解决冲突时清除其他条目的反向冲突指针
    if input.resolve_conflicts == Some(true)
        && let Some(old) = &existing
    {
        for cid in &old.conflict_ids {
            if let Some(mut other) = db.get_memory_entry(cid)? {
                other.conflict_ids.retain(|x| x != &entry.id);
                if other.conflict_ids.is_empty() && other.status == MemoryStatus::Conflicted {
                    other.status = MemoryStatus::Active;
                    other.stale_reason = None;
                }
                db.update_memory_entry_metadata(&other)?;
            }
        }
    }

    let mut meta = db.get_memory_organize_meta()?;
    meta.writes_since_organize = meta.writes_since_organize.saturating_add(1);
    db.put_memory_organize_meta(&meta)?;

    let activity = ActivityItem {
        id: crate::new_id("act"),
        at: now_iso,
        kind: ActivityKind::Memory,
        asset_id: entry.asset_id.clone(),
        message_id: ActivityMessageId::MemorySaved,
        params: Some(params! {
            "title" => entry.title.clone(),
            "scope" => entry.scope.as_str(),
            "revision" => entry.revision as i64
        }),
        duration_ms: None,
        detail: None,
        ok: true,
    };
    db.add_activity(&activity)?;
    commit_changes(paths, db, tx, now_secs)?;
    Ok((entry, Some(activity)))
}

/// 回退记忆到历史修订：生成一个新的不可变修订（`revision + 1`），保留原修订与完整历史（PRD §3.6、§8.8.3）。
pub fn revert_entry(paths: &Paths, db: &Db, req: MemoryRevertRequest, now_secs: i64) -> Result<MemoryEntry> {
    let tx = db.memory_transaction()?;
    let mut entry = db.require_memory_entry(&req.entry_id)?;
    if let Some(expected) = req.expected_revision
        && entry.revision != expected
    {
        return Err(AppError::ipc(IpcErrorId::MemoryStale));
    }
    let target = db
        .get_memory_revision(&req.entry_id, req.target_revision)?
        .ok_or_else(|| AppError::ipc(IpcErrorId::NotFound))?;

    security_check(&target.title)?;
    security_check(&target.content)?;

    let now_iso = time::format_rfc3339(now_secs);
    let next_rev = entry.revision + 1;
    entry.title = target.title.clone();
    entry.content = target.content.clone();
    entry.kind = target.kind;
    entry.status = MemoryStatus::Active;
    entry.stale_reason = None;
    entry.asset_ids = target.asset_ids.clone();
    entry.verification_evidence = target.verification_evidence.clone();
    entry.verified_at = Some(now_iso.clone());
    entry.written_date = time::format_date(now_secs);
    entry.revision = next_rev;
    entry.source = MemorySource::User;
    entry.caller = None;
    entry.updated_at = now_iso.clone();

    // 若目标修订记录了关联快照，恢复仍存在的端点关联并记录到新修订（保留不可变历史）
    if let Some(saved_links) = &target.links {
        let assets = db.list_assets()?;
        let projects = db.list_projects()?;
        let entries = db.list_memory_entries()?;
        let endpoint_exists = |kind: MemoryNodeKind, eid: &str| match kind {
            MemoryNodeKind::Project => projects.iter().any(|p| p.id == eid),
            MemoryNodeKind::Asset => assets.iter().any(|a| a.id() == eid),
            MemoryNodeKind::Memory => entries.iter().any(|e| e.id == eid && e.status != MemoryStatus::Archived),
        };
        let current_links = db.list_memory_links_for_node(MemoryNodeKind::Memory, &entry.id)?;
        let prev_revs: BTreeMap<String, u64> = current_links.iter().map(|l| (l.id.clone(), l.revision)).collect();
        db.delete_memory_links_for_node(MemoryNodeKind::Memory, &entry.id)?;
        for saved in saved_links {
            if !endpoint_exists(saved.from_kind, &saved.from_id) || !endpoint_exists(saved.to_kind, &saved.to_id) {
                continue;
            }
            if let Some(m) = &saved.meaning
                && security_check(m).is_err()
            {
                continue;
            }
            if let Some(ev) = &saved.evidence
                && security_check(ev).is_err()
            {
                continue;
            }
            let mut restored = saved.clone();
            let base_rev = prev_revs
                .get(&saved.id)
                .copied()
                .unwrap_or(saved.revision)
                .max(saved.revision);
            restored.revision = base_rev.saturating_add(1);
            restored.updated_at = now_iso.clone();
            db.upsert_memory_link(&restored)?;
        }
    }
    let restored_links = db.list_memory_links_for_node(MemoryNodeKind::Memory, &entry.id)?;

    let rev_id = crate::new_id("mrev");
    let snapshot_path = format!(".revisions/{}/rev_{next_rev:04}_{rev_id}.md", entry.id);
    let revision = MemoryRevision {
        id: rev_id,
        entry_id: entry.id.clone(),
        revision: next_rev,
        title: entry.title.clone(),
        content: entry.content.clone(),
        kind: entry.kind,
        status: entry.status,
        asset_ids: entry.asset_ids.clone(),
        source: MemorySource::User,
        caller: None,
        verification_evidence: entry.verification_evidence.clone(),
        verified_at: entry.verified_at.clone(),
        reverted_from_revision: Some(req.target_revision),
        links: Some(restored_links),
        snapshot_path: snapshot_path.clone(),
        created_at: now_iso,
    };

    let snapshot_md = render_revision_snapshot(&entry, &revision);
    db.queue_memory_file(&snapshot_path, Some(&snapshot_md))?;
    db.upsert_memory_entry_with_revision(&entry, &revision)?;
    commit_changes(paths, db, tx, now_secs)?;
    Ok(entry)
}

/// 删除一条记忆条目并更新受管 Markdown 与 `MEMORY.md`（不触发 Skill 重编译）。
pub fn delete_entry(paths: &Paths, db: &Db, id: &str, expected_revision: Option<u64>, now_secs: i64) -> Result<()> {
    let tx = db.memory_transaction()?;
    let entry = db.require_memory_entry(id)?;
    if let Some(expected) = expected_revision
        && entry.revision != expected
    {
        return Err(AppError::ipc(IpcErrorId::MemoryStale));
    }
    for cid in &entry.conflict_ids {
        if let Some(mut other) = db.get_memory_entry(cid)? {
            other.conflict_ids.retain(|x| x != id);
            if other.conflict_ids.is_empty() && other.status == MemoryStatus::Conflicted {
                other.status = MemoryStatus::Active;
                other.stale_reason = None;
            }
            db.update_memory_entry_metadata(&other)?;
        }
    }
    db.delete_memory_links_for_node(MemoryNodeKind::Memory, id)?;
    db.delete_memory_entry(id)?;
    commit_changes(paths, db, tx, now_secs)?;
    Ok(())
}

/// 按调用方范围读取记忆条目（支持按 ID、相对路径、层级或项目过滤）。
pub fn read_entries(
    db: &Db,
    scope_guard: &VisibilityScope,
    id: Option<&str>,
    file_path: Option<&str>,
    mem_scope: Option<MemoryScope>,
    project_id: Option<&str>,
    topic: Option<&str>,
) -> Result<Vec<MemoryEntry>> {
    let assets = db.list_assets()?;
    let projects = db.list_projects()?;
    if let Some(path) = file_path {
        fs::safe_relative(path)?;
    }
    if let Some(id) = id {
        let Some(entry) = db.get_memory_entry(id)? else {
            return Err(AppError::ipc_with(IpcErrorId::NotFound, params! {"id" => id}));
        };
        if !scope_guard.entry_visible(&entry, &assets, &projects) {
            return Err(AppError::ipc(IpcErrorId::ScopeDenied));
        }
        return Ok(vec![entry]);
    }
    let list: Vec<MemoryEntry> = db
        .list_memory_entries()?
        .into_iter()
        .filter(|e| scope_guard.entry_visible(e, &assets, &projects))
        .filter(|e| file_path.is_none_or(|p| e.file_path == p))
        .filter(|e| mem_scope.is_none_or(|s| e.scope == s))
        .filter(|e| project_id.is_none_or(|pid| e.project_id.as_deref() == Some(pid)))
        .filter(|e| topic.is_none_or(|t| e.topic == t))
        .collect();
    Ok(list)
}

/// 按调用方范围读取某记忆条目的修订历史（绝不披露含未授权资源的历史快照）。
pub fn list_visible_revisions(db: &Db, scope_guard: &VisibilityScope, entry_id: &str) -> Result<Vec<MemoryRevision>> {
    let assets = db.list_assets()?;
    let projects = db.list_projects()?;
    let entry = db.require_memory_entry(entry_id)?;
    if !scope_guard.entry_visible(&entry, &assets, &projects) {
        return Err(AppError::ipc(IpcErrorId::ScopeDenied));
    }
    let revisions = db
        .list_memory_revisions(entry_id)?
        .into_iter()
        .filter(|rev| scope_guard.revision_visible(&entry, rev, &assets, &projects))
        .collect();
    Ok(revisions)
}

/// L1 自动维护（PRD §8.8.3）：
/// 1. 规范绝对日期；
/// 2. 探测中已消失的服务或已删除的资源标注为 `possibly-stale`（保留用户约定）；
/// 3. 仅归档已结束且超过 14 天未更新的交接；
/// 4. 刷新 `MEMORY.md` 预算与 L2 整理建议。
pub fn run_l1_maintenance(paths: &Paths, db: &Db, mark_organized: bool, now_secs: i64) -> Result<MemoryIndex> {
    let tx = db.memory_transaction()?;
    let assets = db.list_assets()?;
    let projects = db.list_projects()?;
    let entries = db.list_memory_entries()?;
    let now_iso = time::format_rfc3339(now_secs);

    for mut entry in entries {
        if entry.status == MemoryStatus::Archived {
            continue;
        }
        let mut changed = false;
        let normalized_date = normalize_written_date(Some(&entry.written_date), now_secs);
        if entry.written_date != normalized_date {
            entry.written_date = normalized_date;
            changed = true;
        }

        // 检查关联资源与服务是否已失效；用户明确约定不因服务名匹配自动覆盖，仅资源删除时提示。
        let stale_check = detect_stale_reason(&entry, &assets, &projects);
        match stale_check {
            Some(reason)
                if entry.status != MemoryStatus::Conflicted
                    && (entry.status != MemoryStatus::PossiblyStale
                        || entry.stale_reason.as_ref() != Some(&reason)) =>
            {
                entry.status = MemoryStatus::PossiblyStale;
                entry.stale_reason = Some(reason);
                entry.updated_at = now_iso.clone();
                changed = true;
            }
            None if entry.status == MemoryStatus::PossiblyStale => {
                entry.status = MemoryStatus::Active;
                entry.stale_reason = None;
                entry.updated_at = now_iso.clone();
                changed = true;
            }
            _ => {}
        }

        if changed {
            db.update_memory_entry_metadata(&entry)?;
        }
    }

    // 清理已消失端点对应的孤立显式知识关联
    let refreshed_entries = db.list_memory_entries()?;
    let _ = wiki::prune_dangling_links_in_tx(db, &assets, &projects, &refreshed_entries)?;

    // 仅归档已结束且超过 14 天未更新的交接（绝不归档进行中任务）
    tasks::archive_expired_ended_handoffs(db, now_secs)?;

    if mark_organized {
        let meta = MemoryOrganizeMeta {
            writes_since_organize: 0,
            last_organized_at: Some(now_iso),
        };
        db.put_memory_organize_meta(&meta)?;
    }

    let index = build_index(db, &VisibilityScope::desktop(), None, &assets, &projects, now_secs)?;
    commit_changes(paths, db, tx, now_secs)?;
    Ok(index)
}

fn detect_stale_reason(
    entry: &MemoryEntry,
    assets: &[Asset],
    projects: &[Project],
) -> Option<Detail<MemoryStaleReasonId>> {
    if let Some(pid) = &entry.project_id
        && !projects.iter().any(|p| &p.id == pid)
    {
        return Some(Detail::new(MemoryStaleReasonId::ProjectMissing));
    }
    for aid in &entry.asset_ids {
        let Some(asset) = assets.iter().find(|a| a.id() == aid) else {
            return Some(Detail::new(MemoryStaleReasonId::AssetMissing));
        };
        if let Asset::Vps(server) = asset {
            let probe_secs = server.probe.last_success_at.as_deref().and_then(time::parse_rfc3339);
            let verified_secs = entry.verified_at.as_deref().and_then(time::parse_rfc3339);
            let verified_after_probe = matches!((verified_secs, probe_secs), (Some(v), Some(p)) if v >= p);
            if verified_after_probe {
                continue;
            }
            let combined = format!("{}\n{}", entry.title, entry.content).to_ascii_lowercase();
            for svc in &server.services {
                if svc.missing && svc.name.len() >= 2 && contains_identifier(&combined, &svc.name.to_ascii_lowercase())
                {
                    return Some(Detail::with(
                        MemoryStaleReasonId::ServiceMissing,
                        params! {"service" => svc.name.clone()},
                    ));
                }
            }
        }
    }
    None
}

fn parse_legacy_note_line(raw: &str, fallback_secs: i64) -> Option<(String, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let stripped = trimmed.strip_prefix("- ").unwrap_or(trimmed).trim();
    if stripped.is_empty() {
        return None;
    }
    if let Some(date_prefix) = stripped.get(..10)
        && stripped.as_bytes().get(10) == Some(&b':')
        && let Some(secs) = time::parse_rfc3339(&format!("{date_prefix}T00:00:00Z"))
    {
        let body = stripped[11..].trim();
        if !body.is_empty() {
            return Some((time::format_date(secs), body.to_string()));
        }
    }
    Some((time::format_date(fallback_secs), stripped.to_string()))
}

fn derive_title(body: &str) -> String {
    let first = body.split(['。', '.', '；', ';', '\n']).next().unwrap_or(body).trim();
    compact_one_line(if first.is_empty() { body } else { first }, 72)
}

/// 按 PRD §3.6 幂等迁移 `assets.notes` 与 `inbox/`：
/// - 保留已并入（进入共享记忆）、未处理（保持原 `notes` 表待处理状态与原可见范围）和已忽略的区别；
/// - 中断后重试按稳定 `legacy_source_key` 去重，零重复条目；
/// - 命中密钥或指令注入的旧行绝不自动共享，记入 `skipped_flagged_notes` 并留待用户处理。
pub fn migrate_legacy_notes(paths: &Paths, db: &Db, now_secs: i64) -> Result<MemoryMigrationStatus> {
    // 先把残留 inbox/ 文件安全读入 notes 表（不丢失用户待处理条目，失败不阻断已并入迁移）
    let _ = crate::notes::ingest(paths, db, now_secs);
    let tx = db.memory_transaction()?;
    let mut status = db.get_memory_migration()?;

    let assets = db.list_assets()?;
    let now_iso = time::format_rfc3339(now_secs);
    let mut changed = false;

    // After the first successful import, edits to the profile stay local. Explicitly
    // merged inbox records below keep their own stable source IDs.
    let legacy_profiles = if status.completed { &[][..] } else { assets.as_slice() };
    for asset in legacy_profiles {
        let notes_text = asset.notes().trim();
        if notes_text.is_empty() {
            continue;
        }
        let updated_at = match asset {
            Asset::Vps(s) => s.updated_at.as_str(),
            Asset::Cli(c) => c.updated_at.as_str(),
        };
        let fallback_secs = time::parse_rfc3339(updated_at).unwrap_or(now_secs);
        for raw_line in notes_text.lines() {
            let Some((written_date, body)) = parse_legacy_note_line(raw_line, fallback_secs) else {
                continue;
            };
            let legacy_key = format!("asset-notes:{}:{}", asset.id(), sha256_short(&body));
            if db.memory_imported(&legacy_key)? {
                continue;
            }
            if security_check(&body).is_err() || contains_disabled_export(asset, &[&body]) {
                status.skipped_flagged_notes = status.skipped_flagged_notes.saturating_add(1);
                continue;
            }
            let title = derive_title(&body);
            let slug = asset_slug(&assets, asset.id());
            let id = crate::new_id("mem");
            let entry = MemoryEntry {
                id: id.clone(),
                scope: MemoryScope::Asset,
                topic: slug.clone(),
                file_path: format!("assets/{slug}.md"),
                asset_id: Some(asset.id().to_string()),
                asset_ids: vec![asset.id().to_string()],
                project_id: None,
                title: title.clone(),
                content: body.clone(),
                kind: MemoryKind::Experience,
                status: MemoryStatus::Active,
                stale_reason: None,
                conflict_ids: Vec::new(),
                source: MemorySource::MigrationAssetNotes,
                caller: None,
                task_id: None,
                operation_id: None,
                verification_evidence: Some("Migrated from confirmed asset notes".into()),
                verified_at: Some(format!("{written_date}T00:00:00Z")),
                written_date,
                revision: 1,
                legacy_source_key: Some(legacy_key),
                created_at: now_iso.clone(),
                updated_at: now_iso.clone(),
            };
            let rev_id = crate::new_id("mrev");
            let snapshot_path = format!(".revisions/{id}/rev_0001_{rev_id}.md");
            let revision = MemoryRevision {
                id: rev_id,
                entry_id: id,
                revision: 1,
                title,
                content: body,
                kind: entry.kind,
                status: entry.status,
                asset_ids: entry.asset_ids.clone(),
                source: MemorySource::MigrationAssetNotes,
                caller: None,
                verification_evidence: entry.verification_evidence.clone(),
                verified_at: entry.verified_at.clone(),
                reverted_from_revision: None,
                links: None,
                snapshot_path: snapshot_path.clone(),
                created_at: now_iso.clone(),
            };
            let snapshot_md = render_revision_snapshot(&entry, &revision);
            db.queue_memory_file(&snapshot_path, Some(&snapshot_md))?;
            db.upsert_memory_entry_with_revision(&entry, &revision)?;
            status.migrated_asset_notes = status.migrated_asset_notes.saturating_add(1);
            changed = true;
        }
    }

    // 2. 检查历史 `notes` 表：仅迁移 `status == Merged` 且尚未通过 `assets.notes` 迁入的记录；
    //    `Pending` 和 `Dismissed` 保持原状态，绝不静默共享。
    let merged_notes = db.list_notes(None, Some(AgentNoteStatus::Merged))?;
    for note in merged_notes {
        let Some(asset) = assets.iter().find(|a| a.id() == note.asset_id) else {
            continue;
        };
        let asset_key = format!("asset-notes:{}:{}", note.asset_id, sha256_short(note.text.trim()));
        let inbox_key = format!("inbox-note:{}", note.id);
        if db.memory_imported(&asset_key)? || db.memory_imported(&inbox_key)? {
            continue;
        }
        let body = note.text.trim();
        if body.is_empty() || security_check(body).is_err() || contains_disabled_export(asset, &[body]) {
            continue;
        }
        let written_date = normalize_written_date(Some(&note.written_at), now_secs);
        let title = derive_title(body);
        let slug = asset_slug(&assets, asset.id());
        let id = crate::new_id("mem");
        let entry = MemoryEntry {
            id: id.clone(),
            scope: MemoryScope::Asset,
            topic: slug.clone(),
            file_path: format!("assets/{slug}.md"),
            asset_id: Some(asset.id().to_string()),
            asset_ids: vec![asset.id().to_string()],
            project_id: None,
            title: title.clone(),
            content: body.to_string(),
            kind: MemoryKind::Experience,
            status: MemoryStatus::Active,
            stale_reason: None,
            conflict_ids: Vec::new(),
            source: MemorySource::MigrationInbox,
            caller: None,
            task_id: None,
            operation_id: None,
            verification_evidence: Some("Migrated from confirmed legacy inbox note".into()),
            verified_at: Some(note.written_at.clone()),
            written_date,
            revision: 1,
            legacy_source_key: Some(inbox_key),
            created_at: now_iso.clone(),
            updated_at: now_iso.clone(),
        };
        let rev_id = crate::new_id("mrev");
        let snapshot_path = format!(".revisions/{id}/rev_0001_{rev_id}.md");
        let revision = MemoryRevision {
            id: rev_id,
            entry_id: id,
            revision: 1,
            title,
            content: body.to_string(),
            kind: entry.kind,
            status: entry.status,
            asset_ids: entry.asset_ids.clone(),
            source: MemorySource::MigrationInbox,
            caller: None,
            verification_evidence: entry.verification_evidence.clone(),
            verified_at: entry.verified_at.clone(),
            reverted_from_revision: None,
            links: None,
            snapshot_path: snapshot_path.clone(),
            created_at: now_iso.clone(),
        };
        let snapshot_md = render_revision_snapshot(&entry, &revision);
        db.queue_memory_file(&snapshot_path, Some(&snapshot_md))?;
        db.upsert_memory_entry_with_revision(&entry, &revision)?;
        status.migrated_inbox_notes = status.migrated_inbox_notes.saturating_add(1);
        changed = true;
    }

    status.completed = true;
    status.last_run_at = Some(now_iso);
    db.put_memory_migration(&status)?;
    if changed || !paths.memory_dir().join("MEMORY.md").exists() {
        db.set_memory_sync_pending(true)?;
    }
    tx.commit()?;
    retry_pending_sync(paths, db, now_secs);
    Ok(status)
}

/// 核对并并入一条旧收件箱待处理笔记到共享记忆（完成用户并入决定后才共享，免重编译 Skill）。
pub fn promote_legacy_note(
    paths: &Paths,
    db: &Db,
    req: PromoteLegacyNoteRequest,
    now_secs: i64,
) -> Result<MemoryEntry> {
    let tx = db.memory_transaction()?;
    let mut note = db
        .get_note(&req.id)?
        .ok_or_else(|| AppError::ipc_with(IpcErrorId::NotFound, params! {"id" => req.id.clone()}))?;
    if note.status != AgentNoteStatus::Pending {
        return Err(AppError::ipc(IpcErrorId::NotFound));
    }
    if note.flags.contains(&AgentNoteFlag::Injection) {
        return Err(AppError::ipc(IpcErrorId::MemoryHasInjection));
    }
    if note.flags.contains(&AgentNoteFlag::Secret)
        && req
            .text
            .as_deref()
            .is_none_or(|edited| edited.trim() == note.text.trim())
    {
        return Err(AppError::ipc(IpcErrorId::NoteHasSecret));
    }
    let body = req
        .text
        .as_deref()
        .map(str::trim)
        .unwrap_or(note.text.trim())
        .to_string();
    if body.is_empty() || body.chars().count() > 500 || body.chars().any(char::is_control) {
        return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
    }
    security_check(&body)?;

    let asset = db.require_asset(&note.asset_id)?;
    if contains_disabled_export(&asset, &[&body]) {
        return Err(AppError::ipc(IpcErrorId::MemoryExportDisabled));
    }
    let legacy_key = format!("inbox-note:{}", note.id);
    if let Some(existing) = db.get_memory_by_legacy_key(&legacy_key)? {
        note.status = AgentNoteStatus::Merged;
        db.upsert_note(&note)?;
        tx.commit()?;
        return Ok(existing);
    }

    let assets = db.list_assets()?;
    let now_iso = time::format_rfc3339(now_secs);
    let written_date = normalize_written_date(Some(&note.written_at), now_secs);
    let slug = asset_slug(&assets, asset.id());
    let title = derive_title(&body);
    let id = crate::new_id("mem");
    let entry = MemoryEntry {
        id: id.clone(),
        scope: MemoryScope::Asset,
        topic: slug.clone(),
        file_path: format!("assets/{slug}.md"),
        asset_id: Some(asset.id().to_string()),
        asset_ids: vec![asset.id().to_string()],
        project_id: None,
        title: title.clone(),
        content: body.clone(),
        kind: MemoryKind::Experience,
        status: MemoryStatus::Active,
        stale_reason: None,
        conflict_ids: Vec::new(),
        source: MemorySource::MigrationInbox,
        caller: None,
        task_id: None,
        operation_id: None,
        verification_evidence: Some("Reviewed and merged from legacy note".into()),
        verified_at: Some(now_iso.clone()),
        written_date,
        revision: 1,
        legacy_source_key: Some(legacy_key),
        created_at: now_iso.clone(),
        updated_at: now_iso.clone(),
    };
    let rev_id = crate::new_id("mrev");
    let snapshot_path = format!(".revisions/{id}/rev_0001_{rev_id}.md");
    let revision = MemoryRevision {
        id: rev_id,
        entry_id: id,
        revision: 1,
        title,
        content: body,
        kind: entry.kind,
        status: entry.status,
        asset_ids: entry.asset_ids.clone(),
        source: MemorySource::MigrationInbox,
        caller: None,
        verification_evidence: entry.verification_evidence.clone(),
        verified_at: entry.verified_at.clone(),
        reverted_from_revision: None,
        links: None,
        snapshot_path: snapshot_path.clone(),
        created_at: now_iso,
    };
    let snapshot_md = render_revision_snapshot(&entry, &revision);
    db.queue_memory_file(&snapshot_path, Some(&snapshot_md))?;
    db.upsert_memory_entry_with_revision(&entry, &revision)?;

    note.text = entry.content.clone();
    note.flags.clear();
    note.status = AgentNoteStatus::Merged;
    db.upsert_note(&note)?;

    commit_changes(paths, db, tx, now_secs)?;
    Ok(entry)
}
