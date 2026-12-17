//! P12b 授权工作区沙箱工具（`ws_list_files`、`ws_read_file`、`ws_search`、`ws_git_inspect`、`ws_edit_file`、`ws_exec`）。
//! 硬安全边界（PRD F-111、§8.8.7）：
//! 1. 逐级 `symlink_metadata` + Windows `FILE_ATTRIBUTE_REPARSE_POINT (0x400)` 核验，禁止符号链接/Junction 逃逸。
//! 2. 复核工作区 `canonical_fingerprint`，目录移动或被替换立即阻断。
//! 3. 任何档位禁止远程读取、搜索、编辑或回传凭据文件（`.env`、`.env.*`、`*.pem`、`*.key`、私钥等）。
//! 4. 编辑前强制核验文件 SHA-256 版本哈希，冲突返回双方摘要由用户决定，绝不静默覆盖。
//! 5. 原子写入并产出脱敏 Unified Diff 与实际落盘哈希，明确区分补丁生成／修改副本／原工作区已应用。
//! 6. 受管 `.cloudlink.json` 目录或文件沿用所有权校验。

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::compile::secrets;
use crate::error::{AppError, Result};
use crate::fsx;
use crate::model::misc::IpcErrorId;
use crate::model::project::ProjectWorkspace;
use crate::model::task::PatchApplyState;
use crate::params as p;

const MAX_READ_BYTES: usize = 256 * 1024;
const MAX_LIST_ENTRIES: usize = 300;
const MAX_SEARCH_MATCHES: usize = 80;
const MAX_EXEC_OUTPUT_BYTES: usize = 64 * 1024;

/// 任何档位禁止远程访问的凭据文件/目录判定（PRD §8.8.7）
pub fn is_credential_path(rel_path: &str) -> bool {
    let normalized = rel_path.replace('\\', "/");
    let lower = normalized.trim_start_matches("./").to_ascii_lowercase();
    let segments: Vec<&str> = lower.split('/').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return false;
    }
    for seg in &segments {
        if matches!(*seg, ".ssh" | ".aws" | ".gnupg" | ".oci" | ".kube") {
            return true;
        }
    }
    let name = *segments.last().unwrap_or(&"");
    if name == ".env"
        || name.starts_with(".env.")
        || name.ends_with(".pem")
        || name.ends_with(".key")
        || name.ends_with(".p12")
        || name.ends_with(".pfx")
        || name.ends_with(".jks")
        || name.ends_with(".kdbx")
        || name.starts_with("id_rsa")
        || name.starts_with("id_ed25519")
        || name.starts_with("id_ecdsa")
        || name.starts_with("id_dsa")
        || matches!(
            name,
            ".npmrc"
                | ".pypirc"
                | ".netrc"
                | "_netrc"
                | ".git-credentials"
                | "credentials"
                | "credentials.json"
                | "service-account.json"
                | "secrets.json"
                | "secrets.yaml"
                | "secrets.yml"
                | "secrets.toml"
                | "master.key"
                | "shadow"
        )
    {
        return true;
    }
    false
}

/// 计算字节流的 SHA-256 十六进制哈希（用于文件版本并发控制与落盘核实）
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// 核验已登记工作区根目录：存在、非链接/重解析点、祖先无重解析点逃逸且与项目登记的规范指纹一致
pub fn verify_workspace_root(workspace: &ProjectWorkspace) -> Result<PathBuf> {
    verify_workspace_root_with_paths(None, workspace)
}

/// 在给定 `Paths`（用于隔离/WSL 映射）下核验已登记工作区根目录，与 `projects::inspect_workspace` 共用路径解析与指纹算法
pub fn verify_workspace_root_with_paths(
    paths: Option<&crate::paths::Paths>,
    workspace: &ProjectWorkspace,
) -> Result<PathBuf> {
    let normalized = crate::projects::normalize_workspace_path(&workspace.env_id, &workspace.path)
        .map_err(|_| AppError::ipc(IpcErrorId::WorkspacePathBlocked))?;
    let host_path = crate::projects::host_path_for_workspace(paths, &workspace.env_id, &normalized);
    // 与登记时一致：从根目录向下逐级核验祖先，防止符号链接/Windows 重解析点逃逸
    for ancestor in host_path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let meta = fs::symlink_metadata(ancestor)
            .map_err(|_| AppError::ipc(IpcErrorId::WorkspacePathBlocked))?;
        if fsx::is_link(&meta) || !meta.is_dir() {
            return Err(AppError::ipc(IpcErrorId::WorkspacePathBlocked));
        }
    }
    let canonical = fs::canonicalize(&host_path)
        .map_err(|_| AppError::ipc(IpcErrorId::WorkspacePathBlocked))?;
    let registered_fp = crate::projects::dir_fingerprint(&workspace.env_id, &canonical);
    if let Some(expected_fp) = &workspace.canonical_fingerprint
        && expected_fp != &registered_fp
    {
        return Err(AppError::ipc(IpcErrorId::WorkspacePathBlocked));
    }
    Ok(strip_verbatim_prefix(&canonical))
}

fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

/// 在工作区根内安全解析相对路径：拒绝 `..`、绝对路径、控制字符、凭据文件、`.git` 内部与任何符号链接/Junction
pub fn resolve_safe_path(
    workspace: &ProjectWorkspace,
    rel_path: &str,
    allow_missing_leaf: bool,
    for_write: bool,
) -> Result<(PathBuf, String)> {
    resolve_safe_path_with_paths(None, workspace, rel_path, allow_missing_leaf, for_write)
}

pub fn resolve_safe_path_with_paths(
    paths: Option<&crate::paths::Paths>,
    workspace: &ProjectWorkspace,
    rel_path: &str,
    allow_missing_leaf: bool,
    for_write: bool,
) -> Result<(PathBuf, String)> {
    let root = verify_workspace_root_with_paths(paths, workspace)?;
    let trimmed = rel_path.trim().replace('\\', "/");
    if trimmed.chars().any(char::is_control) {
        return Err(AppError::ipc(IpcErrorId::WorkspacePathBlocked));
    }
    let clean_rel = trimmed.trim_start_matches("./").trim_end_matches('/');
    if clean_rel.is_empty() {
        if for_write {
            return Err(AppError::ipc(IpcErrorId::WorkspacePathBlocked));
        }
        return Ok((root, String::new()));
    }
    let rel = Path::new(clean_rel);
    if rel.is_absolute() {
        return Err(AppError::ipc(IpcErrorId::WorkspacePathBlocked));
    }
    let mut parts = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(s) => {
                let text = s.to_string_lossy();
                if text.is_empty() || text == "." || text == ".." {
                    return Err(AppError::ipc(IpcErrorId::WorkspacePathBlocked));
                }
                parts.push(text.into_owned());
            }
            Component::CurDir => {}
            _ => return Err(AppError::ipc(IpcErrorId::WorkspacePathBlocked)),
        }
    }
    if parts.is_empty() {
        return Err(AppError::ipc(IpcErrorId::WorkspacePathBlocked));
    }
    let normalized_rel = parts.join("/");
    if is_credential_path(&normalized_rel) {
        return Err(AppError::ipc_with(
            IpcErrorId::ScopeDenied,
            p! {"reason" => "workspace-credential-blocked"},
        ));
    }
    if parts[0].eq_ignore_ascii_case(".git") {
        return Err(AppError::ipc(IpcErrorId::WorkspacePathBlocked));
    }
    // `.cloudlink.json` 受管文件禁止通过远程工作区编辑覆盖或删除
    if for_write && parts.last().is_some_and(|p| p.eq_ignore_ascii_case(".cloudlink.json")) {
        return Err(AppError::ipc(IpcErrorId::WorkspacePathBlocked));
    }

    let mut cur = root.clone();
    for (idx, seg) in parts.iter().enumerate() {
        cur.push(seg);
        let is_last = idx + 1 == parts.len();
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if fsx::is_link(&meta) {
                    return Err(AppError::ipc(IpcErrorId::WorkspacePathBlocked));
                }
                if !is_last && !meta.is_dir() {
                    return Err(AppError::ipc(IpcErrorId::WorkspacePathBlocked));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && allow_missing_leaf && is_last => {}
            Err(_) => return Err(AppError::ipc(IpcErrorId::NotFound)),
        }
    }
    // 保护 CloudLink 自有受管目录（含 `.cloudlink.json` 的目录禁止远程写入破坏）
    if for_write {
        let mut check_dir = cur.parent();
        while let Some(dir) = check_dir {
            if dir.join(".cloudlink.json").exists() {
                return Err(AppError::ipc(IpcErrorId::WorkspacePathBlocked));
            }
            if dir == root {
                break;
            }
            check_dir = dir.parent();
        }
    }
    Ok((cur, normalized_rel))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceListEntry {
    pub path: String,
    pub kind: String, // "file" | "dir"
    pub size_bytes: u64,
    pub protected_credential: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceListOutput {
    pub entries: Vec<WorkspaceListEntry>,
    pub truncated: bool,
}

/// `ws_list_files`：有界目录列举，跳过 `.git` / `node_modules` / `target`，标注凭据文件为受保护
pub fn ws_list_files(
    workspace: &ProjectWorkspace,
    subpath: Option<&str>,
    max_depth: usize,
) -> Result<WorkspaceListOutput> {
    ws_list_files_in(None, workspace, subpath, max_depth)
}

pub fn ws_list_files_in(
    paths: Option<&crate::paths::Paths>,
    workspace: &ProjectWorkspace,
    subpath: Option<&str>,
    max_depth: usize,
) -> Result<WorkspaceListOutput> {
    let (base, prefix) = resolve_safe_path_with_paths(paths, workspace, subpath.unwrap_or(""), false, false)?;
    let depth_limit = max_depth.clamp(1, 6);
    let mut entries = Vec::new();
    let mut truncated = false;

    fn walk(
        dir: &Path,
        rel_prefix: &str,
        depth: usize,
        max_depth: usize,
        out: &mut Vec<WorkspaceListEntry>,
        truncated: &mut bool,
    ) {
        if depth > max_depth || *truncated {
            return;
        }
        let Ok(rd) = fs::read_dir(dir) else {
            return;
        };
        let mut items: Vec<_> = rd.flatten().collect();
        items.sort_by_key(|e| e.file_name());
        for entry in items {
            if out.len() >= MAX_LIST_ENTRIES {
                *truncated = true;
                return;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if matches!(name.as_str(), ".git" | "node_modules" | "target" | ".next" | "dist") {
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            // 不跟随符号链接或 Windows Junction
            if fsx::is_link(&meta) {
                continue;
            }
            let rel = if rel_prefix.is_empty() {
                name.clone()
            } else {
                format!("{rel_prefix}/{name}")
            };
            let protected = is_credential_path(&rel);
            let is_dir = meta.is_dir();
            out.push(WorkspaceListEntry {
                path: rel.clone(),
                kind: if is_dir { "dir".into() } else { "file".into() },
                size_bytes: if is_dir { 0 } else { meta.len() },
                protected_credential: protected,
            });
            if is_dir && !protected && depth < max_depth {
                walk(&entry.path(), &rel, depth + 1, max_depth, out, truncated);
            }
        }
    }

    walk(&base, &prefix, 1, depth_limit, &mut entries, &mut truncated);
    Ok(WorkspaceListOutput { entries, truncated })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceReadOutput {
    pub path: String,
    pub version_hash: String,
    pub total_lines: usize,
    pub start_line: usize,
    pub end_line: usize,
    pub content: String,
    pub truncated: bool,
}

/// `ws_read_file`：读取有界文本文件并返回用于并发编辑核验的 `version_hash`
pub fn ws_read_file(
    workspace: &ProjectWorkspace,
    rel_path: &str,
    start_line: Option<usize>,
    end_line: Option<usize>,
) -> Result<WorkspaceReadOutput> {
    ws_read_file_in(None, workspace, rel_path, start_line, end_line)
}

pub fn ws_read_file_in(
    paths: Option<&crate::paths::Paths>,
    workspace: &ProjectWorkspace,
    rel_path: &str,
    start_line: Option<usize>,
    end_line: Option<usize>,
) -> Result<WorkspaceReadOutput> {
    let (full, normalized) = resolve_safe_path_with_paths(paths, workspace, rel_path, false, false)?;
    let meta = fs::symlink_metadata(&full)?;
    if fsx::is_link(&meta) || !meta.is_file() {
        return Err(AppError::ipc(IpcErrorId::WorkspacePathBlocked));
    }
    if meta.len() as usize > MAX_READ_BYTES * 2 {
        return Err(AppError::ipc(IpcErrorId::WorkspaceInvalid));
    }
    let bytes = fs::read(&full)?;
    let version_hash = sha256_hex(&bytes);
    let text = String::from_utf8(bytes).map_err(|_| AppError::ipc(IpcErrorId::WorkspaceInvalid))?;
    let lines: Vec<&str> = text.lines().collect();
    let total_lines = lines.len();
    let start = start_line.unwrap_or(1).max(1);
    let end = end_line.unwrap_or(total_lines.max(1)).min(total_lines.max(1));
    let slice = if total_lines == 0 || start > total_lines {
        String::new()
    } else {
        lines[(start - 1)..end].join("\n")
    };
    let mut content = crate::remote::sanitize_public_text(&slice, MAX_READ_BYTES);
    let truncated = content.len() < slice.len() || content.ends_with("...[truncated]");
    if !secrets::Scanner::get().scan(&content).is_empty() {
        content = secrets::Scanner::get().redact(&content);
    }
    Ok(WorkspaceReadOutput {
        path: normalized,
        version_hash,
        total_lines,
        start_line: start,
        end_line: end,
        content,
        truncated,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceSearchHit {
    pub path: String,
    pub line: usize,
    pub preview: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceSearchOutput {
    pub hits: Vec<WorkspaceSearchHit>,
    pub truncated: bool,
}

/// `ws_search`：在工作区文本文件中安全检索，跳过凭据文件与符号链接并对命中行脱敏
pub fn ws_search(
    workspace: &ProjectWorkspace,
    query: &str,
    subpath: Option<&str>,
    use_regex: bool,
) -> Result<WorkspaceSearchOutput> {
    ws_search_in(None, workspace, query, subpath, use_regex)
}

pub fn ws_search_in(
    paths: Option<&crate::paths::Paths>,
    workspace: &ProjectWorkspace,
    query: &str,
    subpath: Option<&str>,
    use_regex: bool,
) -> Result<WorkspaceSearchOutput> {
    let q = query.trim();
    if q.is_empty() || q.len() > 256 {
        return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
    }
    let re = if use_regex {
        Some(Regex::new(q).map_err(|_| AppError::ipc(IpcErrorId::SettingsInvalid))?)
    } else {
        None
    };
    let list = ws_list_files_in(paths, workspace, subpath, 5)?;
    let root = verify_workspace_root_with_paths(paths, workspace)?;
    let mut hits = Vec::new();
    let mut truncated = list.truncated;

    for entry in list.entries {
        if entry.kind != "file" || entry.protected_credential || entry.size_bytes > MAX_READ_BYTES as u64 {
            continue;
        }
        let path = root.join(&entry.path);
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if fsx::is_link(&meta) || !meta.is_file() {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        for (idx, line) in text.lines().enumerate() {
            let matched = match &re {
                Some(r) => r.is_match(line),
                None => line.contains(q),
            };
            if matched {
                if hits.len() >= MAX_SEARCH_MATCHES {
                    truncated = true;
                    break;
                }
                let preview = if secrets::Scanner::get().scan(line).is_empty() {
                    line.chars().take(240).collect()
                } else {
                    "[redacted-secret]".into()
                };
                hits.push(WorkspaceSearchHit {
                    path: entry.path.clone(),
                    line: idx + 1,
                    preview,
                });
            }
        }
        if truncated && hits.len() >= MAX_SEARCH_MATCHES {
            break;
        }
    }
    Ok(WorkspaceSearchOutput { hits, truncated })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceGitInspectOutput {
    pub is_git_repo: bool,
    pub branch: Option<String>,
    pub status_short: String,
    pub diff_stat: String,
    pub recent_log: String,
}

fn run_git_readonly(root: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(root)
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
    let raw = String::from_utf8_lossy(&out.stdout);
    Some(crate::remote::sanitize_public_text(raw.trim(), 16 * 1024))
}

/// `ws_git_inspect`：只读固定 argv 检查工作区 Git 状态（绝不拼接 shell）
pub fn ws_git_inspect(workspace: &ProjectWorkspace) -> Result<WorkspaceGitInspectOutput> {
    ws_git_inspect_in(None, workspace)
}

pub fn ws_git_inspect_in(
    paths: Option<&crate::paths::Paths>,
    workspace: &ProjectWorkspace,
) -> Result<WorkspaceGitInspectOutput> {
    let root = verify_workspace_root_with_paths(paths, workspace)?;
    let inside = run_git_readonly(&root, &["rev-parse", "--is-inside-work-tree"]);
    if inside.as_deref() != Some("true") {
        return Ok(WorkspaceGitInspectOutput {
            is_git_repo: false,
            branch: None,
            status_short: String::new(),
            diff_stat: String::new(),
            recent_log: String::new(),
        });
    }
    Ok(WorkspaceGitInspectOutput {
        is_git_repo: true,
        branch: run_git_readonly(&root, &["branch", "--show-current"]),
        status_short: run_git_readonly(&root, &["status", "--short"]).unwrap_or_default(),
        diff_stat: run_git_readonly(&root, &["diff", "--stat"]).unwrap_or_default(),
        recent_log: run_git_readonly(&root, &["log", "-n", "10", "--oneline"]).unwrap_or_default(),
    })
}

/// 纯 Rust 生成脱敏 Unified Diff 与新增/删除行数统计
pub fn unified_diff(rel_path: &str, before: &str, after: &str) -> (String, u32, u32) {
    let old_lines: Vec<&str> = before.lines().collect();
    let new_lines: Vec<&str> = after.lines().collect();

    // 公共前缀与公共后缀裁剪，保持简洁且确定性
    let mut prefix = 0;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < (old_lines.len() - prefix)
        && suffix < (new_lines.len() - prefix)
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let old_mid = &old_lines[prefix..(old_lines.len() - suffix)];
    let new_mid = &new_lines[prefix..(new_lines.len() - suffix)];
    if old_mid.is_empty() && new_mid.is_empty() {
        return (String::new(), 0, 0);
    }

    let ctx_before = prefix.saturating_sub(2);
    let ctx_after = suffix.min(2);
    let old_start = ctx_before + 1;
    let new_start = ctx_before + 1;
    let old_count = (prefix - ctx_before) + old_mid.len() + ctx_after;
    let new_count = (prefix - ctx_before) + new_mid.len() + ctx_after;

    let mut out = String::new();
    out.push_str(&format!("--- a/{rel_path}\n"));
    out.push_str(&format!("+++ b/{rel_path}\n"));
    out.push_str(&format!(
        "@@ -{old_start},{old_count} +{new_start},{new_count} @@\n"
    ));
    for line in &old_lines[ctx_before..prefix] {
        out.push(' ');
        out.push_str(line);
        out.push('\n');
    }
    for line in old_mid {
        out.push('-');
        out.push_str(line);
        out.push('\n');
    }
    for line in new_mid {
        out.push('+');
        out.push_str(line);
        out.push('\n');
    }
    let tail_start = old_lines.len() - suffix;
    for line in &old_lines[tail_start..(tail_start + ctx_after)] {
        out.push(' ');
        out.push_str(line);
        out.push('\n');
    }
    let sanitized = crate::remote::sanitize_public_text(&out, 32 * 1024);
    (sanitized, new_mid.len() as u32, old_mid.len() as u32)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceEditRequest {
    pub rel_path: String,
    /// 读取时的文件 SHA-256；新建文件传 `None`（要求目标尚不存在）
    pub expected_sha256: Option<String>,
    pub new_content: String,
    /// 若为 true 则仅生成补丁预览而不改动磁盘（区分 PatchGenerated vs WorkspaceApplied）
    #[serde(default)]
    pub dry_run_patch_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceEditOutput {
    pub path: String,
    pub patch_state: PatchApplyState,
    pub before_hash: Option<String>,
    pub after_hash: String,
    pub unified_diff: String,
    pub lines_added: u32,
    pub lines_removed: u32,
}

/// `ws_edit_file`：校验版本哈希、扫描密钥、原子应用改动并返回脱敏 Diff 与实际落盘哈希
pub fn ws_edit_file(
    workspace: &ProjectWorkspace,
    req: &WorkspaceEditRequest,
) -> Result<WorkspaceEditOutput> {
    ws_edit_file_in(None, workspace, req)
}

pub fn ws_edit_file_in(
    paths: Option<&crate::paths::Paths>,
    workspace: &ProjectWorkspace,
    req: &WorkspaceEditRequest,
) -> Result<WorkspaceEditOutput> {
    if req.new_content.len() > MAX_READ_BYTES * 2 {
        return Err(AppError::ipc(IpcErrorId::WorkspaceInvalid));
    }
    if !secrets::Scanner::get().scan(&req.new_content).is_empty() {
        return Err(AppError::ipc(IpcErrorId::MemoryHasSecret));
    }
    let (full, normalized) = resolve_safe_path_with_paths(paths, workspace, &req.rel_path, true, true)?;
    let (before_text, before_hash) = match fs::symlink_metadata(&full) {
        Ok(meta) => {
            if fsx::is_link(&meta) || !meta.is_file() {
                return Err(AppError::ipc(IpcErrorId::WorkspacePathBlocked));
            }
            let bytes = fs::read(&full)?;
            let current_hash = sha256_hex(&bytes);
            if req.expected_sha256.as_deref() != Some(current_hash.as_str()) {
                return Err(AppError::ipc_with(
                    IpcErrorId::WorkspaceConflict,
                    p! {
                        "path" => normalized,
                        "currentHash" => current_hash,
                        "expectedHash" => req.expected_sha256.clone().unwrap_or_else(|| "new-file".into())
                    },
                ));
            }
            let text =
                String::from_utf8(bytes).map_err(|_| AppError::ipc(IpcErrorId::WorkspaceInvalid))?;
            (text, Some(current_hash))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if req.expected_sha256.is_some() {
                return Err(AppError::ipc_with(
                    IpcErrorId::WorkspaceConflict,
                    p! {"path" => normalized, "currentHash" => "missing"},
                ));
            }
            (String::new(), None)
        }
        Err(e) => return Err(e.into()),
    };

    let (diff, added, removed) = unified_diff(&normalized, &before_text, &req.new_content);
    let after_hash = sha256_hex(req.new_content.as_bytes());
    if req.dry_run_patch_only {
        return Ok(WorkspaceEditOutput {
            path: normalized,
            patch_state: PatchApplyState::PatchGenerated,
            before_hash,
            after_hash,
            unified_diff: diff,
            lines_added: added,
            lines_removed: removed,
        });
    }

    let parent = full
        .parent()
        .ok_or_else(|| AppError::ipc(IpcErrorId::WorkspacePathBlocked))?;
    fs::create_dir_all(parent)?;
    // 原子写入同目录临时文件再替换，写入前复检目标非链接
    let tmp = parent.join(format!(
        ".cloudlink-edit-{}-{}.tmp",
        std::process::id(),
        &after_hash[..8]
    ));
    fs::write(&tmp, req.new_content.as_bytes())?;
    if let Ok(meta) = fs::symlink_metadata(&full)
        && fsx::is_link(&meta)
    {
        let _ = fs::remove_file(&tmp);
        return Err(AppError::ipc(IpcErrorId::WorkspacePathBlocked));
    }
    #[cfg(windows)]
    if full.exists() {
        // Windows rename 无法直接覆盖已存在文件：先原子暂存备份，失败回滚
        let bak = parent.join(format!(
            ".cloudlink-bak-{}-{}.tmp",
            std::process::id(),
            &after_hash[..8]
        ));
        let _ = fs::remove_file(&bak);
        fs::rename(&full, &bak)?;
        if let Err(err) = fs::rename(&tmp, &full) {
            let _ = fs::rename(&bak, &full);
            let _ = fs::remove_file(&tmp);
            return Err(err.into());
        }
        let _ = fs::remove_file(&bak);
    } else {
        fs::rename(&tmp, &full)?;
    }
    #[cfg(not(windows))]
    fs::rename(&tmp, &full)?;

    // 落盘后核实实际文件哈希（PRD P12b：核对实际文件状态）
    let verified_bytes = fs::read(&full)?;
    let verified_hash = sha256_hex(&verified_bytes);

    Ok(WorkspaceEditOutput {
        path: normalized,
        patch_state: PatchApplyState::WorkspaceApplied,
        before_hash,
        after_hash: verified_hash,
        unified_diff: diff,
        lines_added: added,
        lines_removed: removed,
    })
}

/// 判断工作区命令是否属于可为「测试与构建」交付阶段提供证据的测试/构建/检查命令（排除 `git status` 等普通命令）
pub fn is_test_or_build_command(program: &str, args: &[String]) -> bool {
    let prog = Path::new(program)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(program)
        .to_ascii_lowercase();
    let prog = prog
        .strip_suffix(".exe")
        .or_else(|| prog.strip_suffix(".cmd"))
        .unwrap_or(&prog);
    match prog {
        "cargo" => matches!(args.first().map(String::as_str), Some("test" | "check" | "clippy" | "build")),
        "pnpm" | "npm" | "yarn" | "npx" => match args.first().map(String::as_str) {
            Some("test" | "typecheck" | "lint" | "build") => true,
            Some("run") => matches!(
                args.get(1).map(String::as_str),
                Some("test" | "typecheck" | "lint" | "check" | "build")
            ),
            _ => false,
        },
        "pytest" | "vitest" | "tsc" | "eslint" => true,
        "go" => matches!(args.first().map(String::as_str), Some("test" | "build" | "vet")),
        "dotnet" => matches!(args.first().map(String::as_str), Some("test" | "build")),
        _ => false,
    }
}

/// 判断工作区命令是否属于受控只读验证命令（测试/构建/检查）或禁止的红线命令
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceExecClass {
    ReadOnlyCheck,
    Mutation,
    RedlineDenied,
}

pub fn classify_workspace_command(program: &str, args: &[String]) -> WorkspaceExecClass {
    let prog = Path::new(program)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(program)
        .to_ascii_lowercase();
    let prog = prog
        .strip_suffix(".exe")
        .or_else(|| prog.strip_suffix(".cmd"))
        .unwrap_or(&prog);
    let full = format!("{prog} {}", args.join(" "));
    let lower = full.to_ascii_lowercase();

    // 禁止任何 shell 包装、凭据读取、环境变量导出、强制推送或删库/破坏命令
    if matches!(
        prog,
        "sh" | "bash" | "zsh" | "cmd" | "powershell" | "pwsh" | "env" | "printenv" | "ssh" | "scp" | "curl" | "wget"
    ) {
        return WorkspaceExecClass::RedlineDenied;
    }
    for token in args {
        if is_credential_path(token)
            || token.contains(".env")
            || token.contains("id_rsa")
            || token.contains("id_ed25519")
            || token.contains("runtime.json")
            || token.contains("policy.json")
        {
            return WorkspaceExecClass::RedlineDenied;
        }
    }
    if lower.contains("push --force") || lower.contains("push -f") || lower.contains("rm -rf") {
        return WorkspaceExecClass::RedlineDenied;
    }

    // 允许的固定开发/测试/构建工具白名单（绝不作为任意程序启动器）
    match prog {
        "git" => match args.first().map(String::as_str) {
            Some("status" | "diff" | "log" | "show" | "branch" | "rev-parse") => WorkspaceExecClass::ReadOnlyCheck,
            _ => WorkspaceExecClass::Mutation,
        },
        "cargo" => match args.first().map(String::as_str) {
            Some("check" | "test" | "clippy" | "fmt" | "metadata") => WorkspaceExecClass::ReadOnlyCheck,
            Some("build" | "run" | "update") => WorkspaceExecClass::Mutation,
            _ => WorkspaceExecClass::RedlineDenied,
        },
        "pnpm" | "npm" | "yarn" | "npx" => match args.first().map(String::as_str) {
            Some("test" | "typecheck" | "lint") => WorkspaceExecClass::ReadOnlyCheck,
            Some("run") if matches!(args.get(1).map(String::as_str), Some("test" | "typecheck" | "lint" | "check")) => {
                WorkspaceExecClass::ReadOnlyCheck
            }
            Some("build" | "run" | "exec") => WorkspaceExecClass::Mutation,
            _ => WorkspaceExecClass::RedlineDenied,
        },
        "pytest" | "vitest" | "tsc" | "eslint" | "go" | "dotnet" => WorkspaceExecClass::ReadOnlyCheck,
        _ => WorkspaceExecClass::RedlineDenied,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceExecOutput {
    pub exit_code: Option<i32>,
    pub duration_ms: u32,
    pub stdout: String,
    pub stderr: String,
    pub git_status_after: Option<String>,
    pub changes_scope_needs_verification: bool,
}

/// `ws_exec`：以固定程序 + argv 在工作区目录内运行（不经 shell），返回有界脱敏输出与改动范围核验标记
pub fn ws_exec(
    workspace: &ProjectWorkspace,
    program: &str,
    args: &[String],
) -> Result<WorkspaceExecOutput> {
    ws_exec_in(None, workspace, program, args)
}

pub fn ws_exec_in(
    paths: Option<&crate::paths::Paths>,
    workspace: &ProjectWorkspace,
    program: &str,
    args: &[String],
) -> Result<WorkspaceExecOutput> {
    if classify_workspace_command(program, args) == WorkspaceExecClass::RedlineDenied {
        return Err(AppError::ipc_with(
            IpcErrorId::ScopeDenied,
            p! {"reason" => "workspace-command-denied"},
        ));
    }
    let root = verify_workspace_root_with_paths(paths, workspace)?;
    let started = Instant::now();
    let mut cmd = Command::new(program);
    cmd.args(args)
        .current_dir(&root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let output = cmd.output().map_err(|e| AppError::internal(format!("workspace exec failed: {e}")))?;
    let duration_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
    let stdout = crate::remote::sanitize_public_text(
        &String::from_utf8_lossy(&output.stdout),
        MAX_EXEC_OUTPUT_BYTES,
    );
    let stderr = crate::remote::sanitize_public_text(
        &String::from_utf8_lossy(&output.stderr),
        MAX_EXEC_OUTPUT_BYTES,
    );
    let git_status_after = run_git_readonly(&root, &["status", "--short"]);
    let changes_scope_needs_verification = git_status_after.is_none();
    Ok(WorkspaceExecOutput {
        exit_code: output.status.code(),
        duration_ms,
        stdout,
        stderr,
        git_status_after,
        changes_scope_needs_verification,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::asset::Mode;
    use crate::model::env::EnvId;
    use crate::model::project::{WorkspaceRemoteAccess, WorkspaceStatus};

    fn make_workspace(dir: &Path) -> ProjectWorkspace {
        let paths = crate::paths::Paths::isolated_in(dir);
        let input = crate::model::project::ProjectWorkspaceInput {
            id: Some("ws_test".into()),
            env_id: EnvId::windows(),
            path: dir.to_string_lossy().into_owned(),
            label: Some("website/".into()),
        };
        let mut ws = crate::projects::build_workspaces(
            &[input],
            &[],
            &[crate::env::EnvContext::windows(&paths)],
            true,
            "2026-12-17T00:00:00Z",
        )
        .unwrap()
        .remove(0);
        assert_eq!(ws.status, WorkspaceStatus::Ok);
        ws.mode = Mode::ConfirmChanges;
        ws.remote_access = WorkspaceRemoteAccess {
            enabled: true,
            read_files: true,
            edit_files: true,
            run_commands: true,
            delegate_only: false,
            summary_only: false,
        };
        ws
    }

    #[test]
    fn blocks_credential_files_and_path_traversal_and_detects_conflicts() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(".env"), "API_KEY=supersecret\n").unwrap();
        fs::write(dir.path().join("id_ed25519"), "-----BEGIN OPENSSH PRIVATE KEY-----\n").unwrap();
        fs::write(dir.path().join("index.ts"), "export const version = 1;\n").unwrap();
        let ws = make_workspace(dir.path());

        // Credential files blocked for read, search, and edit
        assert!(ws_read_file(&ws, ".env", None, None).is_err());
        assert!(ws_read_file(&ws, "id_ed25519", None, None).is_err());
        assert!(ws_read_file(&ws, "../outside.txt", None, None).is_err());

        // Search skips .env completely
        let search = ws_search(&ws, "supersecret", None, false).unwrap();
        assert!(search.hits.is_empty());

        // Read + optimistic edit + conflict detection + verified disk state
        let read = ws_read_file(&ws, "index.ts", None, None).unwrap();
        assert_eq!(read.content, "export const version = 1;");

        // Dry run generates patch without touching disk
        let dry = ws_edit_file(
            &ws,
            &WorkspaceEditRequest {
                rel_path: "index.ts".into(),
                expected_sha256: Some(read.version_hash.clone()),
                new_content: "export const version = 2;\n".into(),
                dry_run_patch_only: true,
            },
        )
        .unwrap();
        assert_eq!(dry.patch_state, PatchApplyState::PatchGenerated);
        assert_eq!(fs::read_to_string(dir.path().join("index.ts")).unwrap(), "export const version = 1;\n");

        // Real edit applies atomically and updates hash
        let applied = ws_edit_file(
            &ws,
            &WorkspaceEditRequest {
                rel_path: "index.ts".into(),
                expected_sha256: Some(read.version_hash.clone()),
                new_content: "export const version = 2;\n".into(),
                dry_run_patch_only: false,
            },
        )
        .unwrap();
        assert_eq!(applied.patch_state, PatchApplyState::WorkspaceApplied);
        assert!(applied.unified_diff.contains("-export const version = 1;"));
        assert!(applied.unified_diff.contains("+export const version = 2;"));
        assert_eq!(fs::read_to_string(dir.path().join("index.ts")).unwrap(), "export const version = 2;\n");

        // Reusing stale hash returns WorkspaceConflict without overwriting disk
        let conflict = ws_edit_file(
            &ws,
            &WorkspaceEditRequest {
                rel_path: "index.ts".into(),
                expected_sha256: Some(read.version_hash),
                new_content: "export const version = 3;\n".into(),
                dry_run_patch_only: false,
            },
        );
        assert!(conflict.is_err());
        assert_eq!(fs::read_to_string(dir.path().join("index.ts")).unwrap(), "export const version = 2;\n");
    }

    #[test]
    fn blocks_symlink_and_windows_junction_escapes_and_managed_cloudlink_files() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("secret.txt"), "outside-data").unwrap();
        let ws = make_workspace(dir.path());

        // Protect .cloudlink.json owned directories
        let managed = dir.path().join("managed");
        fs::create_dir_all(&managed).unwrap();
        fs::write(managed.join(".cloudlink.json"), r#"{"managedBy":"cloudlink"}"#).unwrap();
        assert!(
            ws_edit_file(
                &ws,
                &WorkspaceEditRequest {
                    rel_path: "managed/file.txt".into(),
                    expected_sha256: None,
                    new_content: "tamper".into(),
                    dry_run_patch_only: false,
                },
            )
            .is_err()
        );

        // Windows Junction test (non-admin friendly via mklink /J per CC-SWITCH-EXPERIENCE §4.3)
        #[cfg(windows)]
        {
            let link_path = dir.path().join("escape_dir");
            let status = Command::new("cmd.exe")
                .args(["/D", "/V:OFF", "/C", "mklink /J \"%CL_LINK%\" \"%CL_TARGET%\""])
                .env("CL_LINK", &link_path)
                .env("CL_TARGET", outside.path())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            if status.is_ok_and(|s| s.success()) {
                assert!(ws_read_file(&ws, "escape_dir/secret.txt", None, None).is_err());
                let listed = ws_list_files(&ws, None, 3).unwrap();
                assert!(!listed.entries.iter().any(|e| e.path.contains("escape_dir")));
            }
        }
    }

    #[test]
    fn blocks_workspace_if_directory_fingerprint_changed() {
        let dir = tempfile::tempdir().unwrap();
        let mut ws = make_workspace(dir.path());
        ws.canonical_fingerprint = Some("different-fingerprint".into());
        assert!(ws_list_files(&ws, None, 2).is_err());
    }
}
