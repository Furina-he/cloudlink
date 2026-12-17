//! Shared, bounded audit writer for the hook and runner. Import and full
//! redaction live in `operations` on storage-enabled builds.
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

use guard_rules::runtime;

pub fn safe_text(text: &str, limit: usize) -> String {
    let redacted = guard_rules::redact(text);
    redacted
        .chars()
        .take(limit)
        .filter(|c| *c == '\n' || *c == '\t' || !c.is_control())
        .collect()
}

pub fn append(root: &Path, at: &str, bytes: &[u8]) {
    let Some(date) = at.get(..10) else { return };
    if !date.bytes().all(|b| b.is_ascii_digit() || b == b'-') || bytes.is_empty() {
        return;
    }
    if runtime::read_owned_json(&root.join(".cloudlink.json"), "data", runtime::MAX_RUNTIME).is_err()
        || runtime::read_owned_json(&root.join("guard/.cloudlink.json"), "guard", runtime::MAX_RUNTIME).is_err()
    {
        return;
    }
    let directory = root.join("guard/log");
    if !runtime::safe_path(&directory) || fs::create_dir_all(&directory).is_err() {
        return;
    }
    let marker = directory.join(".cloudlink.json");
    if runtime::read_owned_json(&marker, "operation-log", runtime::MAX_RUNTIME).is_err() {
        if !fs::read_dir(&directory).is_ok_and(|mut entries| entries.next().is_none()) {
            return;
        }
        let Ok(mut file) = OpenOptions::new().write(true).create_new(true).open(&marker) else {
            return;
        };
        if file
            .write_all(b"{\"managedBy\":\"cloudlink\",\"kind\":\"operation-log\"}\n")
            .is_err()
        {
            return;
        }
    }

    let path = directory.join(format!("{date}.jsonl"));
    if !runtime::safe_path(&path)
        || fs::symlink_metadata(&path).is_ok_and(|metadata| {
            !metadata.is_file()
                || runtime::is_link(&metadata)
                || metadata.len().saturating_add(bytes.len() as u64) > 32 * 1024 * 1024
        })
    {
        return;
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = file.write_all(bytes);
    }
}
