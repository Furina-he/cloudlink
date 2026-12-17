//! `~/.cloudlink/memory/` 受管目录读写与安全清理（PRD §3.5、原则 6、CC-SWITCH 3.3）。
//! 仅操作通过 `.cloudlink.json` 所有权校验且无符号链接／Windows 重解析点的普通目录与文件。

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use serde_json::json;

use crate::error::{AppError, Result};
use crate::fsx;
use crate::model::misc::IpcErrorId;
use crate::paths::{self, Paths};

pub const MEMORY_MARKER_KIND: &str = "memory";
const MAX_MARKER_BYTES: u64 = 256 * 1024;

/// 验证相对路径：仅允许普通子路径，禁止 `..`、绝对路径、盘符和控制字符。
pub fn safe_relative(rel: &str) -> Result<PathBuf> {
    if rel.is_empty() || rel.len() > 256 || rel.chars().any(char::is_control) || rel.contains('\\') {
        return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
    }
    let path = Path::new(rel);
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_str().ok_or_else(|| AppError::ipc(IpcErrorId::SettingsInvalid))?;
                if s.is_empty() || s == "." || s == ".." {
                    return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
                }
                out.push(seg);
            }
            _ => return Err(AppError::ipc(IpcErrorId::SettingsInvalid)),
        }
    }
    if out.as_os_str().is_empty() {
        return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
    }
    Ok(out)
}

fn check_marker(dir: &Path) -> Result<()> {
    let marker_path = dir.join(".cloudlink.json");
    paths::validate_file(&marker_path)?;
    let meta = fs::symlink_metadata(&marker_path)?;
    if !meta.is_file() || fsx::is_link(&meta) || meta.len() > MAX_MARKER_BYTES {
        return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
    }
    let value: serde_json::Value = serde_json::from_slice(&fs::read(&marker_path)?)?;
    if value["managedBy"] != "cloudlink" || value["kind"] != MEMORY_MARKER_KIND {
        return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
    }
    Ok(())
}

/// 确保 `~/.cloudlink/memory/` 及其子目录安全存在并带有合法所有权标记。
pub fn ensure_tree(paths: &Paths) -> Result<PathBuf> {
    let root = paths.memory_dir();
    paths::validate_directory(&paths.data_dir)?;
    paths::validate_directory(&root)?;
    let existed = root.exists();
    if !existed {
        fs::create_dir_all(&root)?;
    }
    let marker_path = root.join(".cloudlink.json");
    if !marker_path.exists() {
        if existed && fs::read_dir(&root)?.next().is_some() {
            return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
        }
        let marker = serde_json::to_vec(&json!({
            "managedBy": "cloudlink",
            "kind": MEMORY_MARKER_KIND,
            "version": 1
        }))?;
        fsx::write_atomic(&marker_path, &marker)?;
    } else {
        check_marker(&root)?;
    }
    for sub in ["global", "assets", "projects", "handoffs", "handoffs/archive", ".revisions"] {
        let dir = root.join(sub);
        paths::validate_directory(&dir)?;
        if !dir.exists() {
            fs::create_dir_all(&dir)?;
        }
    }
    Ok(root)
}

/// 原子写入受管记忆文件（自动校验整条路径无符号链接／重解析点）。
pub fn write_managed(paths: &Paths, rel: &str, content: &[u8]) -> Result<PathBuf> {
    let root = ensure_tree(paths)?;
    let safe_rel = safe_relative(rel)?;
    let full = root.join(&safe_rel);
    if let Some(parent) = full.parent() {
        paths::validate_directory(parent)?;
        if !parent.exists() {
            fs::create_dir_all(parent)?;
        }
    }
    paths::validate_file(&full)?;
    fsx::write_atomic(&full, content)?;
    Ok(full)
}

/// 安全移除一个不再需要的受管文件（不跟随符号链接）。
pub fn remove_managed_file(paths: &Paths, rel: &str) -> Result<()> {
    let root = paths.memory_dir();
    if !root.exists() {
        return Ok(());
    }
    paths::validate_directory(&root)?;
    check_marker(&root)?;
    let safe_rel = safe_relative(rel)?;
    let full = root.join(safe_rel);
    paths::validate_file(&full)?;
    match fs::symlink_metadata(&full) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
        Ok(meta) if meta.is_file() && !fsx::is_link(&meta) => {
            fs::remove_file(&full)?;
            Ok(())
        }
        Ok(_) => Err(AppError::ipc(IpcErrorId::SettingsInvalid)),
    }
}

/// 同步指定子目录下的 `.md` 文件集合，清除孤立的旧受管文件。
pub fn prune_stale_md_files(paths: &Paths, subdir: &str, keep_rel_paths: &BTreeSet<String>) -> Result<()> {
    let root = paths.memory_dir();
    if !root.exists() {
        return Ok(());
    }
    paths::validate_directory(&root)?;
    check_marker(&root)?;
    let sub_rel = safe_relative(subdir)?;
    let target = root.join(&sub_rel);
    if !target.exists() {
        return Ok(());
    }
    paths::validate_directory_tree(&target)?;
    prune_dir_recursive(&root, &target, keep_rel_paths)
}

fn prune_dir_recursive(root: &Path, dir: &Path, keep: &BTreeSet<String>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if fsx::is_link(&meta) {
            return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
        }
        if meta.is_dir() {
            // 保留 handoffs/archive 不在普通 handoffs 修剪时误删
            if path.file_name().and_then(|s| s.to_str()) == Some("archive") {
                continue;
            }
            prune_dir_recursive(root, &path, keep)?;
            if fs::read_dir(&path)?.next().is_none()
                && path != root.join("global")
                && path != root.join("assets")
                && path != root.join("projects")
                && path != root.join("handoffs")
            {
                let _ = fs::remove_dir(&path);
            }
        } else if meta.is_file() && path.extension().and_then(|s| s.to_str()) == Some("md") {
            let rel = path
                .strip_prefix(root)
                .map_err(|_| AppError::ipc(IpcErrorId::SettingsInvalid))?
                .to_string_lossy()
                .replace('\\', "/");
            if !keep.contains(&rel) {
                fs::remove_file(&path)?;
            }
        }
    }
    Ok(())
}

/// 重置前预检：`memory/` 若存在，必须具备合法所有权且整棵目录树不含任何链接或重解析点。
pub fn preflight_cleanup(paths: &Paths) -> Result<()> {
    let root = paths.memory_dir();
    match fs::symlink_metadata(&root) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
        Ok(meta) if fsx::is_link(&meta) || !meta.is_dir() => {
            return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
        }
        Ok(_) => {}
    }
    paths::validate_directory_tree(&root)?;
    check_marker(&root)?;
    Ok(())
}

/// 重置清理受管 `memory/` 目录（调用方必须先通过 `preflight_cleanup`）。
pub fn cleanup(paths: &Paths) -> Result<()> {
    preflight_cleanup(paths)?;
    let root = paths.memory_dir();
    if !root.exists() {
        return Ok(());
    }
    remove_dir_checked(&root)?;
    Ok(())
}

fn remove_dir_checked(dir: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(dir)?;
    if fsx::is_link(&meta) || !meta.is_dir() {
        return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if fsx::is_link(&meta) {
            return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
        }
        if meta.is_dir() {
            remove_dir_checked(&path)?;
        } else if meta.is_file() {
            fs::remove_file(&path)?;
        } else {
            return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
        }
    }
    fs::remove_dir(dir)?;
    Ok(())
}
