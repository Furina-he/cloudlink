//! P11b 项目关联与工作区元数据发现（F-111、F-112，PRD §3.6）。
//! - 只按用户显式选择或核实动作按需只读扫描目录元数据，日常编辑免监听；
//! - 绝不读取凭据文件（`.env*`、`*.pem`、`*.key`、`id_*` 等），绝不跟随符号链接或 Windows 重解析点；
//! - 关联候选只匹配当前已授权范围，不修改任何资源的本机分发、执行档位或远程授权。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;
use sha2::{Digest, Sha256};

use crate::compile::relations;
use crate::env::EnvContext;
use crate::error::{AppError, Result};
use crate::fsx;
use crate::model::Detail;
use crate::model::asset::{Asset, CliAsset, CliProvider, CliScopeItem, CliScopeKind, Mode, RepoSource};
use crate::model::compile::RelationKind;
use crate::model::env::EnvId;
use crate::model::misc::IpcErrorId;
use crate::model::project::*;
use crate::params;

const MAX_METADATA_BYTES: u64 = 64 * 1024;
const MAX_PARENT_GIT_DEPTH: usize = 3;

pub const LOCAL_DEVICE_ID: &str = "local";

pub fn local_device_label(isolated: bool) -> String {
    if isolated {
        return LOCAL_DEVICE_ID.to_string();
    }
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s.len() <= 64 && !s.chars().any(char::is_control))
        .unwrap_or_else(|| LOCAL_DEVICE_ID.to_string())
}

/// 校验用户登记的工作区路径格式（不访问磁盘）：必须为目标运行环境的绝对路径，禁止 `..`、`\\?\` 和控制字符。
pub fn normalize_workspace_path(env_id: &EnvId, raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 1024 || trimmed.chars().any(char::is_control) {
        return Err(AppError::ipc(IpcErrorId::WorkspaceInvalid));
    }
    if trimmed.starts_with(r"\\?\") || trimmed.starts_with(r"\\.\") {
        return Err(AppError::ipc(IpcErrorId::WorkspaceInvalid));
    }
    if env_id == &EnvId::windows() {
        let bytes = trimmed.as_bytes();
        let has_drive = bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/');
        if !has_drive {
            return Err(AppError::ipc(IpcErrorId::WorkspaceInvalid));
        }
        let path = Path::new(trimmed);
        if path.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(AppError::ipc(IpcErrorId::WorkspaceInvalid));
        }
        let normalized = trimmed.trim_end_matches(['\\', '/']);
        if normalized.len() == 2 && normalized.ends_with(':') {
            Ok(format!("{normalized}\\"))
        } else {
            Ok(normalized.to_string())
        }
    } else {
        if !trimmed.starts_with('/') || trimmed.contains(['\\', ':']) {
            return Err(AppError::ipc(IpcErrorId::WorkspaceInvalid));
        }
        for seg in trimmed.split('/') {
            if seg == ".." {
                return Err(AppError::ipc(IpcErrorId::WorkspaceInvalid));
            }
        }
        let normalized = trimmed.trim_end_matches('/');
        Ok(if normalized.is_empty() {
            "/".to_string()
        } else {
            normalized.to_string()
        })
    }
}

pub fn default_workspace_label(path: &str) -> String {
    let trimmed = path.trim_end_matches(['\\', '/']);
    let last = trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed).trim();
    if last.is_empty() {
        trimmed.to_string()
    } else {
        format!("{last}/")
    }
}

#[derive(Debug, Clone)]
pub struct WorkspaceInspection {
    pub status: WorkspaceStatus,
    pub canonical_fingerprint: Option<String>,
    pub host_path: Option<PathBuf>,
    pub default_label: String,
}

pub fn dir_fingerprint(env_id: &EnvId, canonical: &Path) -> String {
    let mut hasher = Sha256::new();
    hasher.update(env_id.as_str().as_bytes());
    hasher.update(b"|");
    hasher.update(canonical.to_string_lossy().as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

/// 将已规范化的环境工作区路径映射到当前宿主机可访问路径（与 `inspect_workspace` 保持同一解析规则）。
pub fn host_path_for_workspace(
    paths: Option<&crate::paths::Paths>,
    env_id: &EnvId,
    normalized_path: &str,
) -> PathBuf {
    if env_id == &EnvId::windows() {
        return PathBuf::from(normalized_path);
    }
    let Some(distro) = env_id.wsl_distro() else {
        return PathBuf::from(normalized_path);
    };
    if let Some(p) = paths {
        return EnvContext::wsl(p, distro, crate::env::WslInfo::default()).to_host(normalized_path);
    }
    #[cfg(windows)]
    {
        let mut out = PathBuf::from(format!(r"\\wsl.localhost\{distro}"));
        for seg in normalized_path.split('/') {
            if !seg.is_empty() && seg != "." && seg != ".." {
                out.push(seg);
            }
        }
        out
    }
    #[cfg(not(windows))]
    {
        PathBuf::from(normalized_path)
    }
}

/// 逐级检查目录及其祖先是否为符号链接/Windows 重解析点，并核实目录存在与规范指纹。
pub fn inspect_workspace(
    env: Option<&EnvContext>,
    env_id: &EnvId,
    raw_path: &str,
    previous_fingerprint: Option<&str>,
) -> Result<WorkspaceInspection> {
    let normalized = normalize_workspace_path(env_id, raw_path)?;
    let default_label = default_workspace_label(&normalized);
    let Some(env) = env.filter(|e| e.available) else {
        return Ok(WorkspaceInspection {
            status: WorkspaceStatus::EnvUnavailable,
            canonical_fingerprint: previous_fingerprint.map(String::from),
            host_path: None,
            default_label,
        });
    };
    let host_path = env.to_host(&normalized);
    // Walk from filesystem root downward so linked ancestors are caught before descending.
    for ancestor in host_path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        match fs::symlink_metadata(ancestor) {
            Ok(meta) => {
                if fsx::is_link(&meta) {
                    return Ok(WorkspaceInspection {
                        status: WorkspaceStatus::SymlinkBlocked,
                        canonical_fingerprint: previous_fingerprint.map(String::from),
                        host_path: None,
                        default_label,
                    });
                }
                if !meta.is_dir() {
                    return Ok(WorkspaceInspection {
                        status: WorkspaceStatus::Missing,
                        canonical_fingerprint: previous_fingerprint.map(String::from),
                        host_path: None,
                        default_label,
                    });
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(WorkspaceInspection {
                    status: WorkspaceStatus::Missing,
                    canonical_fingerprint: previous_fingerprint.map(String::from),
                    host_path: None,
                    default_label,
                });
            }
            Err(_) => {
                return Ok(WorkspaceInspection {
                    status: WorkspaceStatus::Unverified,
                    canonical_fingerprint: previous_fingerprint.map(String::from),
                    host_path: None,
                    default_label,
                });
            }
        }
    }
    let canonical = fs::canonicalize(&host_path).unwrap_or_else(|_| host_path.clone());
    let fingerprint = dir_fingerprint(env_id, &canonical);
    let status = match previous_fingerprint {
        Some(prev) if prev != fingerprint => WorkspaceStatus::PathChanged,
        _ => WorkspaceStatus::Ok,
    };
    Ok(WorkspaceInspection {
        status,
        canonical_fingerprint: Some(fingerprint),
        host_path: Some(host_path),
        default_label,
    })
}

/// 严禁读取凭据文件名模式（PRD §8.8.7、原则 1）
fn is_credential_filename(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == ".env"
        || lower.starts_with(".env.")
        || lower.ends_with(".pem")
        || lower.ends_with(".key")
        || lower.ends_with(".p12")
        || lower.ends_with(".pfx")
        || lower.starts_with("id_")
        || lower == ".npmrc"
        || lower == ".netrc"
        || lower.contains("secret")
        || lower.contains("credential")
}

/// 在已核实的普通目录内读取受限大小的纯文本元数据文件：拒绝 `..`、拒绝链接、拒绝凭据文件。
fn read_safe_metadata_file(root: &Path, rel: &str) -> Option<String> {
    let rel_clean = rel.trim().trim_start_matches("./").trim_start_matches(".\\");
    if rel_clean.is_empty() || rel_clean.len() > 256 || rel_clean.chars().any(char::is_control) {
        return None;
    }
    let rel_path = Path::new(rel_clean);
    if rel_path.is_absolute() {
        return None;
    }
    let mut current = root.to_path_buf();
    for component in rel_path.components() {
        let Component::Normal(seg) = component else {
            return None;
        };
        let seg_str = seg.to_string_lossy();
        if is_credential_filename(&seg_str) {
            return None;
        }
        current.push(seg);
        let meta = fs::symlink_metadata(&current).ok()?;
        if fsx::is_link(&meta) {
            return None;
        }
    }
    let meta = fs::symlink_metadata(&current).ok()?;
    if !meta.is_file() || fsx::is_link(&meta) {
        return None;
    }
    let mut file = fs::File::open(&current).ok()?;
    let mut buf = Vec::with_capacity(meta.len().min(MAX_METADATA_BYTES) as usize);
    file.by_ref()
        .take(MAX_METADATA_BYTES + 1)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() as u64 > MAX_METADATA_BYTES {
        buf.truncate(MAX_METADATA_BYTES as usize);
    }
    Some(String::from_utf8_lossy(&buf).into_owned())
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkspaceMetadata {
    pub suggested_name: Option<String>,
    pub git_remote: Option<(String, RepoSource, Option<String>)>,
    pub package_repo: Option<(String, RepoSource)>,
    pub cloudflare_workers: Vec<(String, String)>,
    pub cloudflare_domains: Vec<(String, String)>,
    pub release_sources: Vec<(String, RepoSource)>,
    pub vercel_projects: Vec<(String, Option<String>, Option<String>)>,
}

fn parse_git_origin_url(content: &str) -> Option<String> {
    let mut in_origin = false;
    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let header = line[1..line.len() - 1].trim();
            in_origin = header.eq_ignore_ascii_case("remote \"origin\"");
            continue;
        }
        if in_origin
            && let Some((k, v)) = line.split_once('=')
            && k.trim().eq_ignore_ascii_case("url")
        {
            return Some(v.trim().to_string());
        }
    }
    None
}

fn detect_git_remote(root: &Path, allowed_hosts: &[String]) -> Option<(String, RepoSource, Option<String>)> {
    let mut current = root.to_path_buf();
    let mut subpath_parts: Vec<String> = Vec::new();
    for depth in 0..=MAX_PARENT_GIT_DEPTH {
        if let Some(text) = read_safe_metadata_file(&current, ".git/config")
            && let Some(url) = parse_git_origin_url(&text)
            && let Some(source) = RepoSource::from_remote(&url, allowed_hosts)
        {
            let subpath = if subpath_parts.is_empty() {
                None
            } else {
                let mut parts = subpath_parts;
                parts.reverse();
                Some(format!("{}/", parts.join("/")))
            };
            return Some((".git/config".to_string(), source, subpath));
        }
        if depth == MAX_PARENT_GIT_DEPTH {
            break;
        }
        let Some(name) = current.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            break;
        };
        let Some(parent) = current.parent() else {
            break;
        };
        if let Ok(meta) = fs::symlink_metadata(parent) {
            if fsx::is_link(&meta) || !meta.is_dir() {
                break;
            }
        } else {
            break;
        }
        subpath_parts.push(name);
        current = parent.to_path_buf();
    }
    None
}

fn valid_hostname(host: &str) -> bool {
    let h = host.trim().trim_end_matches('.');
    !h.is_empty()
        && h.len() <= 253
        && h.contains('.')
        && !h.starts_with('.')
        && !h.ends_with('.')
        && !h.contains("..")
        && h.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
}

fn parse_cloudflare_config(file: &str, text: &str, out: &mut WorkspaceMetadata) -> Option<String> {
    static NAME_JS: OnceLock<Regex> = OnceLock::new();
    static NAME_TOML: OnceLock<Regex> = OnceLock::new();
    static DOMAINS_ARR: OnceLock<Regex> = OnceLock::new();
    static QUOTED: OnceLock<Regex> = OnceLock::new();
    static PATTERN_RE: OnceLock<Regex> = OnceLock::new();
    static ENTRY_RE: OnceLock<Regex> = OnceLock::new();

    let name_re = if file.ends_with(".toml") {
        NAME_TOML.get_or_init(|| Regex::new(r#"(?m)^\s*name\s*=\s*["']([A-Za-z0-9._-]{1,100})["']"#).unwrap())
    } else {
        NAME_JS.get_or_init(|| Regex::new(r#"["']?name["']?\s*:\s*["']([A-Za-z0-9._-]{1,100})["']"#).unwrap())
    };
    if let Some(cap) = name_re.captures(text) {
        let name = cap[1].to_string();
        if !out.cloudflare_workers.iter().any(|(_, n)| n.eq_ignore_ascii_case(&name)) {
            out.cloudflare_workers.push((file.to_string(), name));
        }
    }

    let quoted = QUOTED.get_or_init(|| Regex::new(r#"["']([A-Za-z0-9.-]+\.[A-Za-z]{2,})["']"#).unwrap());
    let domains_arr = DOMAINS_ARR.get_or_init(|| Regex::new(r#"(?s)["']?domains["']?\s*[:=]\s*\[([^\]]{0,2048})\]"#).unwrap());
    for cap in domains_arr.captures_iter(text) {
        for q in quoted.captures_iter(&cap[1]) {
            let domain = q[1].to_ascii_lowercase();
            if valid_hostname(&domain)
                && !out.cloudflare_domains.iter().any(|(_, d)| d.eq_ignore_ascii_case(&domain))
            {
                out.cloudflare_domains.push((file.to_string(), domain));
            }
        }
    }

    let pattern_re = PATTERN_RE
        .get_or_init(|| Regex::new(r#"["']?pattern["']?\s*[:=]\s*["']([A-Za-z0-9.-]+\.[A-Za-z]{2,})(?:/[^"']*)?["']"#).unwrap());
    for cap in pattern_re.captures_iter(text) {
        let domain = cap[1].to_ascii_lowercase();
        if valid_hostname(&domain)
            && !out.cloudflare_domains.iter().any(|(_, d)| d.eq_ignore_ascii_case(&domain))
        {
            out.cloudflare_domains.push((file.to_string(), domain));
        }
    }

    let entry_re = ENTRY_RE
        .get_or_init(|| Regex::new(r#"["']?(?:entrypoint|main)["']?\s*[:=]\s*["']([A-Za-z0-9._/-]{1,160})["']"#).unwrap());
    entry_re.captures(text).map(|cap| cap[1].to_string())
}

fn parse_release_sources(file: &str, text: &str, out: &mut WorkspaceMetadata) {
    static DIRECT_RE: OnceLock<Regex> = OnceLock::new();
    static REPO_CONST_RE: OnceLock<Regex> = OnceLock::new();

    let direct_re = DIRECT_RE.get_or_init(|| {
        Regex::new(r#"https://github\.com/([A-Za-z0-9-]{1,39})/([A-Za-z0-9._-]{1,100})/releases(?:/|\b)"#).unwrap()
    });
    let mut found = Vec::new();
    for cap in direct_re.captures_iter(text) {
        found.push((cap[1].to_string(), cap[2].to_string()));
    }

    if text.contains("github.com/") && text.contains("/releases") {
        let const_re = REPO_CONST_RE.get_or_init(|| {
            Regex::new(r#"(?i)(?:REPO|REPOSITORY)\s*[:=]\s*["']([A-Za-z0-9-]{1,39})/([A-Za-z0-9._-]{1,100})["']"#)
                .unwrap()
        });
        for cap in const_re.captures_iter(text) {
            found.push((cap[1].to_string(), cap[2].to_string()));
        }
    }

    for (owner, repo) in found {
        let source = RepoSource {
            host: "github.com".to_string(),
            owner,
            repo,
            repo_id: None,
        };
        if source.valid()
            && !out.release_sources.iter().any(|(_, existing)| {
                existing.host.eq_ignore_ascii_case(&source.host)
                    && existing.owner.eq_ignore_ascii_case(&source.owner)
                    && existing.repo.eq_ignore_ascii_case(&source.repo)
            })
        {
            out.release_sources.push((file.to_string(), source));
        }
    }
}

/// 按需只读扫描已验证的本机工作区目录元数据。
pub fn scan_workspace_metadata(root: &Path, allowed_hosts: &[String]) -> WorkspaceMetadata {
    let mut meta = WorkspaceMetadata::default();
    let hosts: Vec<String> = if allowed_hosts.is_empty() {
        vec!["github.com".to_string()]
    } else {
        allowed_hosts.to_vec()
    };

    if let Some(pkg_text) = read_safe_metadata_file(root, "package.json")
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&pkg_text)
    {
        if let Some(name) = val
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 100 && !s.chars().any(char::is_control))
        {
            meta.suggested_name = Some(name.to_string());
        }
        let repo_url = val
            .get("repository")
            .and_then(|r| r.as_str().or_else(|| r.get("url").and_then(|u| u.as_str())));
        if let Some(raw_url) = repo_url {
            let cleaned = raw_url.trim().strip_prefix("git+").unwrap_or(raw_url.trim());
            if let Some(source) = RepoSource::from_remote(cleaned, &hosts) {
                meta.package_repo = Some(("package.json".to_string(), source));
            }
        }
    }

    meta.git_remote = detect_git_remote(root, &hosts);

    let mut script_candidates: Vec<String> = Vec::new();
    for cf_file in [
        "cloudflare.config.ts",
        "cloudflare.config.js",
        "cloudflare.config.mjs",
        "wrangler.toml",
        "wrangler.json",
        "wrangler.jsonc",
    ] {
        if let Some(text) = read_safe_metadata_file(root, cf_file)
            && let Some(entry) = parse_cloudflare_config(cf_file, &text, &mut meta)
        {
            let clean = entry.trim().trim_start_matches("./").to_string();
            if !clean.is_empty() && !script_candidates.contains(&clean) {
                script_candidates.push(clean);
            }
        }
    }

    for fallback in ["worker/index.js", "worker/index.ts", "src/worker.js", "src/worker.ts"] {
        if !script_candidates.iter().any(|s| s == fallback) {
            script_candidates.push(fallback.to_string());
        }
    }
    for script in script_candidates {
        if let Some(text) = read_safe_metadata_file(root, &script) {
            parse_release_sources(&script, &text, &mut meta);
        }
    }

    if let Some(text) = read_safe_metadata_file(root, ".vercel/project.json")
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&text)
    {
        let pid = val.get("projectId").and_then(|v| v.as_str()).map(String::from);
        let pname = val.get("projectName").and_then(|v| v.as_str()).map(String::from);
        if pid.is_some() || pname.is_some() {
            meta.vercel_projects
                .push((".vercel/project.json".to_string(), pid, pname));
        }
    }
    if let Some(text) = read_safe_metadata_file(root, "vercel.json")
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&text)
        && let Some(pname) = val.get("name").and_then(|v| v.as_str()).map(String::from)
    {
        meta.vercel_projects.push(("vercel.json".to_string(), None, Some(pname)));
    }

    meta
}

/// 判断某个 CLI 资源下的子项是否在当前有效授权范围内（绝不泄露已排除或未勾选的私有项）。
pub fn is_scope_item_authorized(cli: &CliAsset, item: &CliScopeItem) -> bool {
    if !item.selected {
        return false;
    }
    if cli.cli_provider == CliProvider::Github {
        let Some(cfg) = cli.github.as_ref() else {
            return true;
        };
        if cfg.migration_pending {
            return false;
        }
        let Some(owner) = cfg.owner.as_ref() else {
            return false;
        };
        if let Some(repo) = cfg
            .env_states
            .values()
            .flat_map(|s| &s.repos)
            .find(|r| r.id == item.id)
        {
            return repo.owner_id == owner.id && cfg.includes(repo);
        }
        return match cfg.mode {
            crate::model::github::GithubScopeMode::Auto => !cfg.excluded_repo_ids.contains(&item.id),
            crate::model::github::GithubScopeMode::Manual => cfg.selected_repo_ids.contains(&item.id),
        };
    }
    match &cli.cloud_scope {
        Some(cfg) => cfg.includes(&item.id),
        None => true,
    }
}

/// 核实项目的全部关联项（F-112 AC3：资源被删、子项缺失或被排除时保留记录并标注失效，绝不静默删改）。
pub fn verify_project_links(assets: &[Asset], links: &mut [ProjectLink]) -> bool {
    let mut changed = false;
    for link in links {
        let Some(asset) = assets.iter().find(|a| a.id() == link.asset_id) else {
            if link.verification != ProjectLinkVerification::AssetMissing {
                link.verification = ProjectLinkVerification::AssetMissing;
                changed = true;
            }
            continue;
        };
        let next = match (&link.scope_item_id, asset) {
            (Some(scope_id), Asset::Cli(cli)) => {
                if let Some(item) = cli.cli.scope.iter().find(|i| &i.id == scope_id) {
                    if link.scope_item_name.as_deref() != Some(item.name.as_str()) {
                        link.scope_item_name = Some(item.name.clone());
                        changed = true;
                    }
                    if link.scope_item_kind != Some(item.kind) {
                        link.scope_item_kind = Some(item.kind);
                        changed = true;
                    }
                    if is_scope_item_authorized(cli, item) {
                        ProjectLinkVerification::Valid
                    } else {
                        ProjectLinkVerification::ScopeItemExcluded
                    }
                } else if cli.cli_provider == CliProvider::Github
                    && let Some(cfg) = cli.github.as_ref()
                    && let Some(repo) = cfg
                        .env_states
                        .values()
                        .flat_map(|s| &s.repos)
                        .find(|r| &r.id == scope_id)
                {
                    if link.scope_item_name.as_deref() != Some(repo.name.as_str()) {
                        link.scope_item_name = Some(repo.name.clone());
                        changed = true;
                    }
                    if !cfg.migration_pending
                        && cfg.owner.as_ref().is_some_and(|o| o.id == repo.owner_id)
                        && cfg.includes(repo)
                    {
                        ProjectLinkVerification::Valid
                    } else {
                        ProjectLinkVerification::ScopeItemExcluded
                    }
                } else {
                    ProjectLinkVerification::ScopeItemMissing
                }
            }
            (Some(_), Asset::Vps(_)) => ProjectLinkVerification::ScopeItemMissing,
            (None, _) => ProjectLinkVerification::Valid,
        };
        if link.verification != next {
            link.verification = next;
            changed = true;
        }
    }
    changed
}

type LinkKey = (String, Option<String>, ProjectLinkRole, Option<String>);

fn link_key(
    asset_id: &str,
    scope_item_id: Option<&str>,
    role: ProjectLinkRole,
    domain: Option<&str>,
) -> LinkKey {
    (
        asset_id.to_string(),
        scope_item_id.map(String::from),
        role,
        domain.map(|d| d.trim().to_ascii_lowercase()),
    )
}

fn find_github_repo<'a>(assets: &'a [Asset], source: &RepoSource) -> Option<(&'a CliAsset, &'a CliScopeItem)> {
    let full_name = format!("{}/{}", source.owner, source.repo);
    for cli in assets
        .iter()
        .filter_map(Asset::as_cli)
        .filter(|c| c.cli_provider == CliProvider::Github)
    {
        if let Some(cfg) = cli.github.as_ref() {
            if cfg.migration_pending || !cfg.host.eq_ignore_ascii_case(&source.host) {
                continue;
            }
            if let Some(owner) = cfg.owner.as_ref()
                && !owner.login.eq_ignore_ascii_case(&source.owner)
            {
                continue;
            }
        }
        if let Some(item) = cli.cli.scope.iter().find(|item| {
            item.kind == CliScopeKind::Repo
                && is_scope_item_authorized(cli, item)
                && (item.name.eq_ignore_ascii_case(&full_name)
                    || source.repo_id.as_ref().is_some_and(|rid| rid == &item.id))
        }) {
            return Some((cli, item));
        }
    }
    None
}

fn zone_matches_domain(zone: &str, domain: &str) -> bool {
    let z = zone.trim().trim_end_matches('.').to_ascii_lowercase();
    let d = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    !z.is_empty() && (d == z || d.ends_with(&format!(".{z}")))
}

/// 综合工作区元数据与现有资源关系生成候选关联；已确认或已忽略的同一关联不重复推荐。
pub fn discover_candidates(
    assets: &[Asset],
    existing_links: &[ProjectLink],
    workspace_scans: &[WorkspaceMetadata],
    now: &str,
) -> Vec<ProjectLink> {
    struct CandidateDraft {
        asset_id: String,
        scope_item_id: Option<String>,
        scope_item_name: Option<String>,
        scope_item_kind: Option<CliScopeKind>,
        domain: Option<String>,
        subpath: Option<String>,
        role: ProjectLinkRole,
        source: ProjectLinkSource,
        evidence: Detail<ProjectEvidenceId>,
    }

    struct Collector<'a> {
        now: &'a str,
        seen: BTreeSet<LinkKey>,
        known_domains: BTreeSet<String>,
        out: Vec<ProjectLink>,
    }

    impl<'a> Collector<'a> {
        fn push(&mut self, draft: CandidateDraft) {
            let key = link_key(
                &draft.asset_id,
                draft.scope_item_id.as_deref(),
                draft.role,
                draft.domain.as_deref(),
            );
            if !self.seen.insert(key) {
                return;
            }
            if let Some(d) = draft.domain.as_ref() {
                self.known_domains.insert(d.to_ascii_lowercase());
            }
            self.out.push(ProjectLink {
                id: crate::new_id("lnk"),
                asset_id: draft.asset_id,
                scope_item_id: draft.scope_item_id,
                scope_item_name: draft.scope_item_name,
                scope_item_kind: draft.scope_item_kind,
                domain: draft.domain,
                subpath: draft.subpath,
                role: draft.role,
                source: draft.source,
                evidence: draft.evidence,
                status: ProjectLinkStatus::Candidate,
                verification: ProjectLinkVerification::Valid,
                note: None,
                created_at: self.now.to_string(),
                updated_at: self.now.to_string(),
            });
        }
    }

    let mut collector = Collector {
        now,
        seen: existing_links
            .iter()
            .map(|l| {
                link_key(
                    &l.asset_id,
                    l.scope_item_id.as_deref(),
                    l.role,
                    l.domain.as_deref(),
                )
            })
            .collect(),
        known_domains: existing_links
            .iter()
            .filter(|l| l.status != ProjectLinkStatus::Ignored)
            .filter_map(|l| l.domain.as_ref().map(|d| d.to_ascii_lowercase()))
            .collect(),
        out: Vec::new(),
    };

    // 1. 工作区元数据匹配已授权资产
    for scan in workspace_scans {
        if let Some((file, source, subpath)) = &scan.git_remote
            && let Some((gh, repo)) = find_github_repo(assets, source)
        {
            let mut p = params! {"file" => file.clone(), "repo" => repo.name.clone()};
            if let Some(sub) = subpath {
                p.insert("subpath".into(), sub.clone().into());
            }
            collector.push(CandidateDraft {
                asset_id: gh.id.clone(),
                scope_item_id: Some(repo.id.clone()),
                scope_item_name: Some(repo.name.clone()),
                scope_item_kind: Some(repo.kind),
                domain: None,
                subpath: subpath.clone(),
                role: ProjectLinkRole::SourceRepo,
                source: ProjectLinkSource::WorkspaceMetadata,
                evidence: Detail::with(ProjectEvidenceId::WorkspaceGitRemote, p),
            });
        }

        if let Some((file, source)) = &scan.package_repo
            && let Some((gh, repo)) = find_github_repo(assets, source)
        {
            collector.push(CandidateDraft {
                asset_id: gh.id.clone(),
                scope_item_id: Some(repo.id.clone()),
                scope_item_name: Some(repo.name.clone()),
                scope_item_kind: Some(repo.kind),
                domain: None,
                subpath: None,
                role: ProjectLinkRole::SourceRepo,
                source: ProjectLinkSource::WorkspaceMetadata,
                evidence: Detail::with(
                    ProjectEvidenceId::WorkspacePackageRepo,
                    params! {"file" => file.clone(), "repo" => repo.name.clone()},
                ),
            });
        }

        for (file, worker_name) in &scan.cloudflare_workers {
            for cf in assets
                .iter()
                .filter_map(Asset::as_cli)
                .filter(|c| c.cli_provider == CliProvider::Cloudflare)
            {
                if let Some(item) = cf.cli.scope.iter().find(|item| {
                    matches!(item.kind, CliScopeKind::Worker | CliScopeKind::Pages)
                        && is_scope_item_authorized(cf, item)
                        && item.name.eq_ignore_ascii_case(worker_name)
                }) {
                    collector.push(CandidateDraft {
                        asset_id: cf.id.clone(),
                        scope_item_id: Some(item.id.clone()),
                        scope_item_name: Some(item.name.clone()),
                        scope_item_kind: Some(item.kind),
                        domain: None,
                        subpath: None,
                        role: ProjectLinkRole::Deployment,
                        source: ProjectLinkSource::WorkspaceMetadata,
                        evidence: Detail::with(
                            ProjectEvidenceId::WorkspaceCloudflareWorker,
                            params! {"file" => file.clone(), "name" => item.name.clone()},
                        ),
                    });
                }
            }
        }

        for (file, domain) in &scan.cloudflare_domains {
            collector.known_domains.insert(domain.to_ascii_lowercase());
            for cf in assets
                .iter()
                .filter_map(Asset::as_cli)
                .filter(|c| c.cli_provider == CliProvider::Cloudflare)
            {
                if let Some(zone) = cf.cli.scope.iter().find(|item| {
                    item.kind == CliScopeKind::Zone
                        && is_scope_item_authorized(cf, item)
                        && zone_matches_domain(&item.name, domain)
                }) {
                    collector.push(CandidateDraft {
                        asset_id: cf.id.clone(),
                        scope_item_id: Some(zone.id.clone()),
                        scope_item_name: Some(zone.name.clone()),
                        scope_item_kind: Some(zone.kind),
                        domain: Some(domain.clone()),
                        subpath: None,
                        role: ProjectLinkRole::Domain,
                        source: ProjectLinkSource::WorkspaceMetadata,
                        evidence: Detail::with(
                            ProjectEvidenceId::WorkspaceCloudflareDomain,
                            params! {"file" => file.clone(), "domain" => domain.clone(), "zone" => zone.name.clone()},
                        ),
                    });
                }
            }
        }

        for (file, source) in &scan.release_sources {
            if let Some((gh, repo)) = find_github_repo(assets, source) {
                collector.push(CandidateDraft {
                    asset_id: gh.id.clone(),
                    scope_item_id: Some(repo.id.clone()),
                    scope_item_name: Some(repo.name.clone()),
                    scope_item_kind: Some(repo.kind),
                    domain: None,
                    subpath: None,
                    role: ProjectLinkRole::ReleaseSource,
                    source: ProjectLinkSource::WorkspaceMetadata,
                    evidence: Detail::with(
                        ProjectEvidenceId::WorkspaceReleaseSource,
                        params! {"file" => file.clone(), "repo" => repo.name.clone()},
                    ),
                });
            }
        }

        for (file, pid, pname) in &scan.vercel_projects {
            for vc in assets
                .iter()
                .filter_map(Asset::as_cli)
                .filter(|c| c.cli_provider == CliProvider::Vercel)
            {
                if let Some(item) = vc.cli.scope.iter().find(|item| {
                    item.kind == CliScopeKind::Project
                        && is_scope_item_authorized(vc, item)
                        && (pid.as_ref().is_some_and(|id| id == &item.id)
                            || pname.as_ref().is_some_and(|n| item.name.eq_ignore_ascii_case(n)))
                }) {
                    collector.push(CandidateDraft {
                        asset_id: vc.id.clone(),
                        scope_item_id: Some(item.id.clone()),
                        scope_item_name: Some(item.name.clone()),
                        scope_item_kind: Some(item.kind),
                        domain: None,
                        subpath: None,
                        role: ProjectLinkRole::Deployment,
                        source: ProjectLinkSource::WorkspaceMetadata,
                        evidence: Detail::with(
                            ProjectEvidenceId::WorkspaceVercelProject,
                            params! {"file" => file.clone(), "name" => item.name.clone()},
                        ),
                    });
                }
            }
        }
    }

    // 2. 根据已知项目域名匹配服务器承载站点（AssetProfile）
    let known_domains_snapshot: Vec<String> = collector.known_domains.iter().cloned().collect();
    for domain in known_domains_snapshot {
        for server in assets.iter().filter_map(Asset::as_server) {
            if server
                .served_hostnames
                .iter()
                .any(|h| h.trim().trim_end_matches('.').eq_ignore_ascii_case(&domain))
            {
                collector.push(CandidateDraft {
                    asset_id: server.id.clone(),
                    scope_item_id: None,
                    scope_item_name: None,
                    scope_item_kind: None,
                    domain: None,
                    subpath: None,
                    role: ProjectLinkRole::Runtime,
                    source: ProjectLinkSource::AssetProfile,
                    evidence: Detail::with(
                        ProjectEvidenceId::ServerServedHostname,
                        params! {"domain" => domain.clone(), "server" => server.name.clone()},
                    ),
                });
            }
        }
    }

    // 3. 复用现有资源关系（compile::relations::derive）提出关联候选
    let seed_assets: BTreeSet<String> = existing_links
        .iter()
        .filter(|l| l.status == ProjectLinkStatus::Confirmed)
        .map(|l| l.asset_id.clone())
        .chain(collector.out.iter().map(|l| l.asset_id.clone()))
        .collect();
    let seed_scopes: BTreeSet<(String, String)> = existing_links
        .iter()
        .filter(|l| l.status == ProjectLinkStatus::Confirmed)
        .chain(collector.out.iter())
        .filter_map(|l| Some((l.asset_id.clone(), l.scope_item_id.clone()?)))
        .collect();

    if !seed_assets.is_empty() {
        let asset_map: BTreeMap<&str, &Asset> = assets.iter().map(|a| (a.id(), a)).collect();
        for rel in relations::derive(assets) {
            match rel.kind {
                RelationKind::Dns | RelationKind::Site => {
                    let Some(cf_id) = rel.asset_ids.first() else { continue };
                    let Some(srv_id) = rel.asset_ids.get(1) else { continue };
                    let Some(Asset::Cli(cf)) = asset_map.get(cf_id.as_str()).copied() else {
                        continue;
                    };
                    let Some(Asset::Vps(srv)) = asset_map.get(srv_id.as_str()).copied() else {
                        continue;
                    };
                    let zone_id = rel.id.split(':').nth(2);
                    let zone_item = zone_id
                        .and_then(|zid| cf.cli.scope.iter().find(|i| i.id == zid))
                        .filter(|i| is_scope_item_authorized(cf, i));
                    let cf_seeded = zone_item
                        .is_some_and(|z| seed_scopes.contains(&(cf.id.clone(), z.id.clone())))
                        || (seed_assets.contains(cf_id)
                            && !seed_scopes.iter().any(|(aid, _)| aid == cf_id));
                    let srv_seeded = seed_assets.contains(srv_id);
                    let ev_id = if rel.kind == RelationKind::Dns {
                        ProjectEvidenceId::RelationDns
                    } else {
                        ProjectEvidenceId::RelationSite
                    };
                    if cf_seeded && !srv_seeded {
                        let zone_name = zone_item.map(|z| z.name.clone()).unwrap_or_default();
                        collector.push(CandidateDraft {
                            asset_id: srv.id.clone(),
                            scope_item_id: None,
                            scope_item_name: None,
                            scope_item_kind: None,
                            domain: None,
                            subpath: None,
                            role: ProjectLinkRole::Runtime,
                            source: ProjectLinkSource::ExistingRelation,
                            evidence: Detail::with(
                                ev_id,
                                params! {"zone" => zone_name, "target" => srv.name.clone()},
                            ),
                        });
                    } else if srv_seeded && let Some(z) = zone_item {
                        collector.push(CandidateDraft {
                            asset_id: cf.id.clone(),
                            scope_item_id: Some(z.id.clone()),
                            scope_item_name: Some(z.name.clone()),
                            scope_item_kind: Some(z.kind),
                            domain: Some(z.name.clone()),
                            subpath: None,
                            role: ProjectLinkRole::Domain,
                            source: ProjectLinkSource::ExistingRelation,
                            evidence: Detail::with(
                                ev_id,
                                params! {"zone" => z.name.clone(), "target" => srv.name.clone()},
                            ),
                        });
                    }
                }
                RelationKind::Deployment => {
                    let Some(gh_id) = rel.asset_ids.first() else { continue };
                    let Some(target_id) = rel.asset_ids.get(1) else { continue };
                    let Some(Asset::Cli(gh)) = asset_map.get(gh_id.as_str()).copied() else {
                        continue;
                    };
                    let Some(target) = asset_map.get(target_id.as_str()).copied() else {
                        continue;
                    };
                    let Some(repo_id) = rel.params.get("repoId").and_then(|v| match v {
                        crate::model::ParamValue::Str(s) => Some(s.as_str()),
                        _ => None,
                    }) else {
                        continue;
                    };
                    let Some(repo_item) = gh
                        .cli
                        .scope
                        .iter()
                        .find(|i| i.id == repo_id && is_scope_item_authorized(gh, i))
                    else {
                        continue;
                    };
                    let gh_seeded = seed_scopes.contains(&(gh.id.clone(), repo_item.id.clone()));
                    let target_seeded = seed_assets.contains(target_id);
                    if gh_seeded && !target_seeded {
                        let (scope_item, role) = match target {
                            Asset::Cli(cli) => {
                                let scope_key = rel.id.split(':').nth(4);
                                let found = scope_key
                                    .and_then(|k| cli.cli.scope.iter().find(|i| i.id == k))
                                    .filter(|i| is_scope_item_authorized(cli, i));
                                (found, ProjectLinkRole::Deployment)
                            }
                            Asset::Vps(_) => (None, ProjectLinkRole::Runtime),
                        };
                        collector.push(CandidateDraft {
                            asset_id: target.id().to_string(),
                            scope_item_id: scope_item.map(|i| i.id.clone()),
                            scope_item_name: scope_item.map(|i| i.name.clone()),
                            scope_item_kind: scope_item.map(|i| i.kind),
                            domain: None,
                            subpath: None,
                            role,
                            source: ProjectLinkSource::ExistingRelation,
                            evidence: Detail::with(
                                ProjectEvidenceId::RelationDeployment,
                                params! {"repo" => repo_item.name.clone(), "target" => target.name().to_string()},
                            ),
                        });
                    } else if target_seeded && !gh_seeded {
                        collector.push(CandidateDraft {
                            asset_id: gh.id.clone(),
                            scope_item_id: Some(repo_item.id.clone()),
                            scope_item_name: Some(repo_item.name.clone()),
                            scope_item_kind: Some(repo_item.kind),
                            domain: None,
                            subpath: None,
                            role: ProjectLinkRole::SourceRepo,
                            source: ProjectLinkSource::ExistingRelation,
                            evidence: Detail::with(
                                ProjectEvidenceId::RelationDeployment,
                                params! {"repo" => repo_item.name.clone(), "target" => target.name().to_string()},
                            ),
                        });
                    }
                }
                RelationKind::Instance => {
                    let Some(oci_id) = rel.asset_ids.first() else { continue };
                    let Some(srv_id) = rel.asset_ids.get(1) else { continue };
                    let Some(Asset::Cli(oci)) = asset_map.get(oci_id.as_str()).copied() else {
                        continue;
                    };
                    let Some(Asset::Vps(srv)) = asset_map.get(srv_id.as_str()).copied() else {
                        continue;
                    };
                    let inst_id = rel.id.split(':').nth(2);
                    let inst = inst_id
                        .and_then(|id| oci.cli.scope.iter().find(|i| i.id == id))
                        .filter(|i| is_scope_item_authorized(oci, i));
                    if seed_assets.contains(srv_id)
                        && let Some(inst) = inst
                    {
                        collector.push(CandidateDraft {
                            asset_id: oci.id.clone(),
                            scope_item_id: Some(inst.id.clone()),
                            scope_item_name: Some(inst.name.clone()),
                            scope_item_kind: Some(inst.kind),
                            domain: None,
                            subpath: None,
                            role: ProjectLinkRole::Dependency,
                            source: ProjectLinkSource::ExistingRelation,
                            evidence: Detail::with(
                                ProjectEvidenceId::RelationInstance,
                                params! {"instance" => inst.name.clone(), "server" => srv.name.clone()},
                            ),
                        });
                    } else if inst.is_some_and(|i| seed_scopes.contains(&(oci.id.clone(), i.id.clone())))
                        && !seed_assets.contains(srv_id)
                    {
                        let inst_name = inst.map(|i| i.name.clone()).unwrap_or_default();
                        collector.push(CandidateDraft {
                            asset_id: srv.id.clone(),
                            scope_item_id: None,
                            scope_item_name: None,
                            scope_item_kind: None,
                            domain: None,
                            subpath: None,
                            role: ProjectLinkRole::Runtime,
                            source: ProjectLinkSource::ExistingRelation,
                            evidence: Detail::with(
                                ProjectEvidenceId::RelationInstance,
                                params! {"instance" => inst_name, "server" => srv.name.clone()},
                            ),
                        });
                    }
                }
                RelationKind::ProxyJump => {
                    let Some(from_id) = rel.asset_ids.first() else { continue };
                    let Some(via_id) = rel.asset_ids.get(1) else { continue };
                    if seed_assets.contains(from_id) && !seed_assets.contains(via_id)
                        && let (Some(from), Some(via)) = (
                            asset_map.get(from_id.as_str()).copied(),
                            asset_map.get(via_id.as_str()).copied(),
                        )
                    {
                        collector.push(CandidateDraft {
                            asset_id: via.id().to_string(),
                            scope_item_id: None,
                            scope_item_name: None,
                            scope_item_kind: None,
                            domain: None,
                            subpath: None,
                            role: ProjectLinkRole::Dependency,
                            source: ProjectLinkSource::ExistingRelation,
                            evidence: Detail::with(
                                ProjectEvidenceId::RelationProxyJump,
                                params! {"from" => from.name().to_string(), "via" => via.name().to_string()},
                            ),
                        });
                    }
                }
                RelationKind::SameHost => {}
            }
        }
    }

    collector.out
}

/// 收集所有 GitHub 资源的允许主机名（用于安全解析 git remote）
pub fn allowed_github_hosts(assets: &[Asset]) -> Vec<String> {
    let mut hosts = vec!["github.com".to_string()];
    for cli in assets
        .iter()
        .filter_map(Asset::as_cli)
        .filter(|c| c.cli_provider == CliProvider::Github)
    {
        if let Some(cfg) = &cli.github
            && !hosts.iter().any(|h| h.eq_ignore_ascii_case(&cfg.host))
        {
            hosts.push(cfg.host.clone());
        }
    }
    hosts
}

/// 构造待持久化的工作区列表：新建工作区固定默认确认变更与关闭远程访问。
pub fn build_workspaces(
    inputs: &[ProjectWorkspaceInput],
    previous: &[ProjectWorkspace],
    envs: &[EnvContext],
    isolated: bool,
    now: &str,
) -> Result<Vec<ProjectWorkspace>> {
    let device_label = local_device_label(isolated);
    let mut out = Vec::with_capacity(inputs.len());
    let mut seen_keys = BTreeSet::new();
    for item in inputs {
        let normalized = normalize_workspace_path(&item.env_id, &item.path)?;
        let dedup_key = if item.env_id == EnvId::windows() {
            format!("{}|{}", item.env_id.as_str(), normalized.to_ascii_lowercase())
        } else {
            format!("{}|{normalized}", item.env_id.as_str())
        };
        if !seen_keys.insert(dedup_key) {
            continue;
        }
        let existing = item
            .id
            .as_deref()
            .and_then(|id| previous.iter().find(|w| w.id == id));
        let env = envs.iter().find(|e| e.id == item.env_id);
        // Updating a workspace path explicitly re-establishes the baseline fingerprint for that saved path.
        let same_path = existing.is_some_and(|w| w.env_id == item.env_id && w.path == normalized);
        let prev_fp = if same_path {
            existing.and_then(|w| w.canonical_fingerprint.as_deref())
        } else {
            None
        };
        let inspected = inspect_workspace(env, &item.env_id, &normalized, prev_fp)?;
        let label = item
            .label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or(Some(inspected.default_label));
        out.push(ProjectWorkspace {
            id: existing.map(|w| w.id.clone()).unwrap_or_else(|| crate::new_id("ws")),
            device_id: existing
                .map(|w| w.device_id.clone())
                .unwrap_or_else(|| LOCAL_DEVICE_ID.to_string()),
            device_label: existing
                .map(|w| w.device_label.clone())
                .unwrap_or_else(|| device_label.clone()),
            env_id: item.env_id.clone(),
            path: normalized,
            label,
            canonical_fingerprint: inspected.canonical_fingerprint,
            mode: existing.map(|w| w.mode).unwrap_or(Mode::ConfirmChanges),
            remote_access: existing
                .map(|w| w.remote_access.clone())
                .unwrap_or_default(),
            status: inspected.status,
            checked_at: Some(now.to_string()),
            created_at: existing
                .map(|w| w.created_at.clone())
                .unwrap_or_else(|| now.to_string()),
            updated_at: now.to_string(),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::asset::{CliBinary, CloudScopeConfig, CloudScopeMode, CloudSnapshotStatus, RepoVisibility};
    use crate::model::github::*;
    use crate::paths::Paths;
    use crate::testkit;

    fn website_assets() -> (Asset, Asset, Asset) {
        let mut cf = testkit::cloudflare();
        cf.cli.scope = vec![
            CliScopeItem {
                id: "zone_blessc".into(),
                kind: CliScopeKind::Zone,
                name: "blessc.com".into(),
                selected: true,
                linked_asset_id: None,
                oci: None,
                address: None,
                default_branch: None,
                visibility: None,
                repo_source: None,
            },
            CliScopeItem {
                id: "worker_cloudlink_web".into(),
                kind: CliScopeKind::Worker,
                name: "cloudlink-web".into(),
                selected: true,
                linked_asset_id: None,
                oci: None,
                address: None,
                default_branch: None,
                visibility: None,
                repo_source: None,
            },
            CliScopeItem {
                id: "worker_excluded".into(),
                kind: CliScopeKind::Worker,
                name: "internal-worker".into(),
                selected: false,
                linked_asset_id: None,
                oci: None,
                address: None,
                default_branch: None,
                visibility: None,
                repo_source: None,
            },
        ];
        cf.cloud_scope = Some(CloudScopeConfig {
            mode: CloudScopeMode::Auto,
            excluded_ids: vec!["worker_excluded".into()],
            selected_ids: vec![],
            snapshot_status: CloudSnapshotStatus::Complete,
            snapshot_error_id: None,
            checked_at: Some(testkit::NOW.into()),
            revision: 1,
        });

        let mut gh = testkit::github();
        gh.account = Some("Furina-he".into());
        gh.cli.scope = vec![
            CliScopeItem {
                id: "repo:R_cloudlink".into(),
                kind: CliScopeKind::Repo,
                name: "Furina-he/cloudlink".into(),
                selected: true,
                linked_asset_id: None,
                oci: None,
                address: None,
                default_branch: Some("main".into()),
                visibility: Some(RepoVisibility::Public),
                repo_source: None,
            },
            CliScopeItem {
                id: "repo:R_private_excluded".into(),
                kind: CliScopeKind::Repo,
                name: "Furina-he/secret-repo".into(),
                selected: false,
                linked_asset_id: None,
                oci: None,
                address: None,
                default_branch: Some("main".into()),
                visibility: Some(RepoVisibility::Private),
                repo_source: None,
            },
        ];
        gh.github = Some(GithubConfig {
            host: "github.com".into(),
            owner: Some(GithubOwner {
                id: "U_furina".into(),
                login: "Furina-he".into(),
                kind: GithubOwnerKind::User,
            }),
            mode: GithubScopeMode::Auto,
            selected_repo_ids: vec![],
            excluded_repo_ids: vec!["repo:R_private_excluded".into()],
            revision: 1,
            migration_pending: false,
            env_states: BTreeMap::from([(
                EnvId::windows(),
                GithubSnapshot {
                    status: GithubSnapshotStatus::Complete,
                    identity: Some(GithubIdentity {
                        id: "U_furina".into(),
                        login: "Furina-he".into(),
                        host: "github.com".into(),
                    }),
                    owner: Some(GithubOwner {
                        id: "U_furina".into(),
                        login: "Furina-he".into(),
                        kind: GithubOwnerKind::User,
                    }),
                    checked_at: testkit::NOW.into(),
                    last_complete_at: Some(testkit::NOW.into()),
                    reason_id: None,
                    repos: vec![
                        GithubRepo {
                            id: "repo:R_cloudlink".into(),
                            name: "Furina-he/cloudlink".into(),
                            owner_id: "U_furina".into(),
                            database_id: Some("1001".into()),
                            default_branch: Some("main".into()),
                            visibility: Some(RepoVisibility::Public),
                            selected: true,
                        },
                        GithubRepo {
                            id: "repo:R_private_excluded".into(),
                            name: "Furina-he/secret-repo".into(),
                            owner_id: "U_furina".into(),
                            database_id: Some("1002".into()),
                            default_branch: Some("main".into()),
                            visibility: Some(RepoVisibility::Private),
                            selected: false,
                        },
                    ],
                },
            )]),
        });

        let mut srv = testkit::hk_edge();
        srv.served_hostnames = vec!["api.example.com".into()];
        (Asset::Cli(cf), Asset::Cli(gh), Asset::Vps(srv))
    }

    #[test]
    fn website_fixture_distinguishes_source_worker_domain_and_release_source() {
        let dir = tempfile::tempdir().unwrap();
        let website = dir.path().join("website");
        fs::create_dir_all(website.join("worker")).unwrap();
        fs::write(
            website.join("package.json"),
            r#"{"name":"cloudlink-website","private":true}"#,
        )
        .unwrap();
        fs::write(
            website.join("cloudflare.config.ts"),
            r#"export default {
  worker: {
    name: "cloudlink-web",
    entrypoint: "./worker/index.js",
    domains: ["cloudlink.blessc.com"],
  },
}"#,
        )
        .unwrap();
        fs::write(
            website.join("worker/index.js"),
            r#"const REPO = "Furina-he/cloudlink"
const LATEST_RELEASE_PAGE = `https://github.com/${REPO}/releases/latest`
const DOWNLOAD_PREFIX = `https://github.com/${REPO}/releases/download/`"#,
        )
        .unwrap();
        // Credentials in workspace must never be read or affect discovery.
        fs::write(
            website.join(".env"),
            "CLOUDFLARE_API_TOKEN=supersecret\nREPO=\"Furina-he/secret-repo\"",
        )
        .unwrap();

        let (cf, gh, srv) = website_assets();
        let assets = vec![cf.clone(), gh.clone(), srv];
        let meta = scan_workspace_metadata(&website, &allowed_github_hosts(&assets));
        assert_eq!(meta.suggested_name.as_deref(), Some("cloudlink-website"));
        assert_eq!(
            meta.cloudflare_workers,
            vec![("cloudflare.config.ts".into(), "cloudlink-web".into())]
        );
        assert_eq!(
            meta.cloudflare_domains,
            vec![("cloudflare.config.ts".into(), "cloudlink.blessc.com".into())]
        );
        assert_eq!(meta.release_sources.len(), 1);
        assert_eq!(meta.release_sources[0].1.owner, "Furina-he");
        assert_eq!(meta.release_sources[0].1.repo, "cloudlink");

        let candidates = discover_candidates(&assets, &[], &[meta], testkit::NOW);
        assert_eq!(candidates.len(), 3, "{candidates:#?}");

        let deploy = candidates
            .iter()
            .find(|c| c.role == ProjectLinkRole::Deployment)
            .expect("deployment worker candidate");
        assert_eq!(deploy.asset_id, cf.id());
        assert_eq!(deploy.scope_item_id.as_deref(), Some("worker_cloudlink_web"));
        assert_eq!(deploy.scope_item_name.as_deref(), Some("cloudlink-web"));
        assert_eq!(deploy.evidence.id, ProjectEvidenceId::WorkspaceCloudflareWorker);

        let domain = candidates
            .iter()
            .find(|c| c.role == ProjectLinkRole::Domain)
            .expect("domain candidate");
        assert_eq!(domain.asset_id, cf.id());
        assert_eq!(domain.scope_item_id.as_deref(), Some("zone_blessc"));
        assert_eq!(domain.domain.as_deref(), Some("cloudlink.blessc.com"));
        assert_eq!(domain.evidence.id, ProjectEvidenceId::WorkspaceCloudflareDomain);

        let release = candidates
            .iter()
            .find(|c| c.role == ProjectLinkRole::ReleaseSource)
            .expect("release source candidate");
        assert_eq!(release.asset_id, gh.id());
        assert_eq!(release.scope_item_id.as_deref(), Some("repo:R_cloudlink"));
        assert_eq!(release.scope_item_name.as_deref(), Some("Furina-he/cloudlink"));
        assert_eq!(release.evidence.id, ProjectEvidenceId::WorkspaceReleaseSource);
    }

    #[test]
    fn excluded_scope_items_are_filtered_from_discovery_and_flagged_on_verify() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("internal");
        fs::create_dir_all(ws.join(".git")).unwrap();
        fs::write(
            ws.join(".git/config"),
            "[remote \"origin\"]\n\turl = git@github.com:Furina-he/secret-repo.git\n",
        )
        .unwrap();
        fs::write(
            ws.join("cloudflare.config.ts"),
            r#"export default { worker: { name: "internal-worker" } }"#,
        )
        .unwrap();

        let (cf, gh, srv) = website_assets();
        let assets = vec![cf.clone(), gh.clone(), srv];
        let meta = scan_workspace_metadata(&ws, &allowed_github_hosts(&assets));
        let candidates = discover_candidates(&assets, &[], &[meta], testkit::NOW);
        assert!(
            candidates.is_empty(),
            "excluded worker and excluded repo must not be proposed: {candidates:?}"
        );

        let mut links = vec![ProjectLink {
            id: "lnk_1".into(),
            asset_id: gh.id().into(),
            scope_item_id: Some("repo:R_private_excluded".into()),
            scope_item_name: Some("Furina-he/secret-repo".into()),
            scope_item_kind: Some(CliScopeKind::Repo),
            domain: None,
            subpath: None,
            role: ProjectLinkRole::SourceRepo,
            source: ProjectLinkSource::Manual,
            evidence: Detail::new(ProjectEvidenceId::Manual),
            status: ProjectLinkStatus::Confirmed,
            verification: ProjectLinkVerification::Valid,
            note: None,
            created_at: testkit::NOW.into(),
            updated_at: testkit::NOW.into(),
        }];
        assert!(verify_project_links(&assets, &mut links));
        assert_eq!(links[0].verification, ProjectLinkVerification::ScopeItemExcluded);
    }

    #[test]
    fn workspace_inspection_detects_missing_path_change_and_symlink() {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::isolated_in(temp.path());
        let env = EnvContext::windows(&paths);
        let ws_dir = temp.path().join("my-site");
        fs::create_dir_all(&ws_dir).unwrap();
        let raw = ws_dir.to_string_lossy().into_owned();

        let first = inspect_workspace(Some(&env), &EnvId::windows(), &raw, None).unwrap();
        assert_eq!(first.status, WorkspaceStatus::Ok);
        assert!(first.canonical_fingerprint.is_some());

        // Different previous fingerprint signals path change needing verification.
        let changed = inspect_workspace(Some(&env), &EnvId::windows(), &raw, Some("different-fp")).unwrap();
        assert_eq!(changed.status, WorkspaceStatus::PathChanged);

        // Removing directory flags missing without deleting any other files.
        fs::remove_dir(&ws_dir).unwrap();
        let missing = inspect_workspace(
            Some(&env),
            &EnvId::windows(),
            &raw,
            first.canonical_fingerprint.as_deref(),
        )
        .unwrap();
        assert_eq!(missing.status, WorkspaceStatus::Missing);

        // Unavailable env flags EnvUnavailable.
        let unavail = inspect_workspace(None, &EnvId::wsl("Ubuntu-24.04"), "/home/me/site", None).unwrap();
        assert_eq!(unavail.status, WorkspaceStatus::EnvUnavailable);

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let target = temp.path().join("real-target");
            fs::create_dir_all(&target).unwrap();
            let link = temp.path().join("linked-ws");
            match std::os::windows::fs::symlink_dir(&target, &link) {
                Ok(()) => {}
                Err(error) if error.raw_os_error() == Some(1314) => {
                    let result = crate::proc::command("cmd.exe")
                        .args(["/D", "/V:OFF", "/C"])
                        .raw_arg(r#"mklink /J "%CLOUDLINK_TEST_LINK%" "%CLOUDLINK_TEST_TARGET%""#)
                        .env("CLOUDLINK_TEST_LINK", &link)
                        .env("CLOUDLINK_TEST_TARGET", &target)
                        .output()
                        .unwrap();
                    assert!(result.status.success());
                }
                Err(error) => panic!("cannot create junction: {error}"),
            }
            let blocked = inspect_workspace(Some(&env), &EnvId::windows(), &link.to_string_lossy(), None).unwrap();
            assert_eq!(blocked.status, WorkspaceStatus::SymlinkBlocked);
            fs::remove_dir(&link).unwrap();
        }
    }

    #[test]
    fn reuses_existing_relations_and_respects_ignored_candidates() {
        let mut hk = testkit::hk_edge();
        hk.served_hostnames = vec!["api.example.com".into()];
        let mut sg = testkit::sg_db();
        sg.connection.proxy_jump = Some(Some("hk-edge".into()));
        let mut cf = testkit::cloudflare();
        cf.cli.scope = vec![CliScopeItem {
            id: "zone_1".into(),
            kind: CliScopeKind::Zone,
            name: "example.com".into(),
            selected: true,
            linked_asset_id: Some(hk.id.clone()),
            oci: None,
            address: None,
            default_branch: None,
            visibility: None,
            repo_source: None,
        }];
        let assets = vec![Asset::Vps(hk.clone()), Asset::Vps(sg.clone()), Asset::Cli(cf.clone())];
        let confirmed_cf = ProjectLink {
            id: "lnk_cf".into(),
            asset_id: cf.id.clone(),
            scope_item_id: Some("zone_1".into()),
            scope_item_name: Some("example.com".into()),
            scope_item_kind: Some(CliScopeKind::Zone),
            domain: Some("example.com".into()),
            subpath: None,
            role: ProjectLinkRole::Domain,
            source: ProjectLinkSource::Manual,
            evidence: Detail::new(ProjectEvidenceId::Manual),
            status: ProjectLinkStatus::Confirmed,
            verification: ProjectLinkVerification::Valid,
            note: None,
            created_at: testkit::NOW.into(),
            updated_at: testkit::NOW.into(),
        };
        let found = discover_candidates(&assets, std::slice::from_ref(&confirmed_cf), &[], testkit::NOW);
        assert!(
            found
                .iter()
                .any(|c| c.asset_id == hk.id && c.role == ProjectLinkRole::Runtime && c.evidence.id == ProjectEvidenceId::RelationDns),
            "{found:?}"
        );
        // Once ignored, it must not be suggested again.
        let mut ignored = found[0].clone();
        ignored.status = ProjectLinkStatus::Ignored;
        let again = discover_candidates(&assets, &[confirmed_cf, ignored], &[], testkit::NOW);
        assert!(again.iter().all(|c| c.asset_id != hk.id));
        let _ = CliBinary::Cf;
    }
}
