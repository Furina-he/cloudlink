//! Parse, validate and merge probe observations independently of SSH and desktop credentials.
mod merge;
mod parse;

use crate::model::asset::{AssetFacts, AssetPath, FieldSource, ListeningPort, RepoSource, Service};
pub use merge::{MergeResult, confirm, merge, undo};
pub use parse::{parse, parse_for_paths};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_OUTPUT: usize = 64 * 1024;
pub const MAX_VALUE_CHARS: usize = 128;

pub fn safe_work_dir(path: &AssetPath) -> bool {
    path.source == FieldSource::Manual
        && !path.key.is_empty()
        && path.key.len() <= 64
        && path
            .key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        && path.path.starts_with('/')
        && path.path != "/"
        && path.path.len() <= 4096
        && !path.path.chars().any(char::is_control)
        && !path.path.split('/').any(|part| part == "..")
}

#[derive(Debug, Clone)]
pub struct RepoObservation {
    pub path: String,
    pub source: Option<RepoSource>,
}

/// 内部解析结果，不含 raw stdout/stderr。失败段不能用于推断服务已经消失。
#[derive(Debug, Clone, Default)]
pub struct ProbeData {
    pub facts: AssetFacts,
    pub services: Vec<Service>,
    pub listening_ports: Vec<ListeningPort>,
    pub tools: Vec<String>,
    pub repo_sources: BTreeMap<String, RepoObservation>,
    pub failed_sections: Vec<String>,
    pub valid: bool,
    pub successful_sections: BTreeSet<String>,
    pub suspicious_fields: BTreeSet<String>,
    pub suspicious_services: BTreeSet<String>,
}
