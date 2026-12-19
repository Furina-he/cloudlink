//! Linux read-only `/sys/fs/cgroup` v2 walker (bounded depth, never touches `docker.sock`).

use std::fs;
use std::path::Path;

use super::{
    RawContainerReading, extract_container_id, parse_cpu_usage_usec, parse_io_stat_bytes,
    parse_memory_effective_bytes, parse_memory_limit_bytes, parse_memory_oom_kill,
};

const CGROUP_ROOT: &str = "/sys/fs/cgroup";
const MAX_WALK_DEPTH: usize = 5;
const MAX_CONTAINERS: usize = 256;

fn read_container_dir(dir: &Path, rel_path: &str, container_id: String) -> Option<RawContainerReading> {
    let mem_current = fs::read_to_string(dir.join("memory.current")).ok()?;
    let mem_stat = fs::read_to_string(dir.join("memory.stat")).ok();
    let mem_used_bytes = parse_memory_effective_bytes(&mem_current, mem_stat.as_deref())?;
    let mem_limit_bytes = fs::read_to_string(dir.join("memory.max"))
        .ok()
        .and_then(|s| parse_memory_limit_bytes(&s));
    let cpu_usage_usec = fs::read_to_string(dir.join("cpu.stat"))
        .ok()
        .and_then(|s| parse_cpu_usage_usec(&s));
    let oom_kill_count = fs::read_to_string(dir.join("memory.events"))
        .ok()
        .map(|s| parse_memory_oom_kill(&s))
        .unwrap_or(0);
    let (io_read_bytes, io_write_bytes) = match fs::read_to_string(dir.join("io.stat")) {
        Ok(text) => {
            let (r, w) = parse_io_stat_bytes(&text);
            (Some(r), Some(w))
        }
        Err(_) => (None, None),
    };
    Some(RawContainerReading {
        container_id,
        cgroup_path: rel_path.to_string(),
        cpu_usage_usec,
        mem_used_bytes,
        mem_limit_bytes,
        oom_kill_count,
        io_read_bytes,
        io_write_bytes,
    })
}

fn walk_dir(root: &Path, current: &Path, depth: usize, out: &mut Vec<RawContainerReading>) {
    if depth > MAX_WALK_DEPTH || out.len() >= MAX_CONTAINERS {
        return;
    }
    let Ok(entries) = fs::read_dir(current) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= MAX_CONTAINERS {
            break;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_dir() || ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if let Some(container_id) = extract_container_id(&rel_str) {
            if let Some(reading) = read_container_dir(&path, &rel_str, container_id) {
                out.push(reading);
            }
            // Do not descend inside a container's own nested cgroups.
            continue;
        }
        walk_dir(root, &path, depth + 1, out);
    }
}

pub fn scan_cgroup_v2_containers() -> Vec<RawContainerReading> {
    let root = Path::new(CGROUP_ROOT);
    if !root.join("cgroup.controllers").is_file() {
        return Vec::new();
    }
    let mut out = Vec::new();
    walk_dir(root, root, 0, &mut out);
    out.sort_by(|a, b| a.container_id.cmp(&b.container_id));
    out
}
