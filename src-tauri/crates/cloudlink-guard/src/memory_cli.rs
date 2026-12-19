//! P11c / P14b 本机受管 CLI：`cloudlink-guard memory <index|search|links|read|write>` 与 `cloudlink-guard handoff <list|load|save>`。
//! - 严格以自身二进制上级数据目录作为唯一根，绝不读取 `HOME`/`USERPROFILE`/`APPDATA`/`CLOUDLINK_HOME`。
//! - 每次读写即时从 SQLite 核验当前运行环境与目标／资源的最新授权范围，撤权立即生效。
//! - 写前经过密钥扫描与注入拦截，且只写受管 `memory/` 目录与 SQLite，绝不触发 Skill 重编译。

use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Write};
use std::path::Path;

use cloudlink_core::db::Db;
use cloudlink_core::error::AppError;
use cloudlink_core::memory::{self, tasks};
use cloudlink_core::model::delivery::AgentBrand;
use cloudlink_core::model::env::EnvId;
use cloudlink_core::model::guard::{InvocationProvenance, InvocationSource};
use cloudlink_core::model::memory::{
    MemoryEntryInput, MemoryKind, MemoryLinkInput, MemoryLinkRelation, MemoryLinkVerification, MemoryNodeKind,
    MemoryScope, MemorySearchQuery, MemorySource,
};
use cloudlink_core::model::misc::IpcErrorId;
use cloudlink_core::model::task::{
    DeliveryStepStatus, TaskChannel, TaskDeliveryChecks, TaskDeliveryStep, TaskInput, TaskQuery, TaskStatus,
};
use cloudlink_core::paths::{self, Paths};
use cloudlink_core::time;
use guard_rules::runtime;
use serde_json::{Value, json};

const MAX_MEMORY_STDIN: u64 = 32 * 1024;

pub(crate) fn run(args: &[String], root: Option<&Path>) -> i32 {
    let result = match root {
        Some(root) => run_inner(args, root),
        None => Err(AppError::ipc(IpcErrorId::Internal)),
    };
    match result {
        Ok(value) => {
            if let Ok(mut bytes) = serde_json::to_vec(&value) {
                bytes.push(b'\n');
                let _ = std::io::stdout().lock().write_all(&bytes);
            }
            0
        }
        Err(err) => {
            write_error(&err);
            125
        }
    }
}

fn write_error(err: &AppError) {
    let ipc = err.to_ipc();
    let reason_id = serde_json::to_value(ipc.id)
        .ok()
        .and_then(|v| v.as_str().map(String::from))
        .unwrap_or_else(|| "internal".into());
    let message = match ipc.id {
        IpcErrorId::MemoryHasSecret => "Blocked: secret or credential detected. Remove sensitive values and rewrite.",
        IpcErrorId::MemoryHasInjection => "Blocked: prompt-injection pattern detected. Rewrite as plain factual notes.",
        IpcErrorId::MemoryExportDisabled => "Remove server fields with export disabled before sharing the note.",
        IpcErrorId::MemoryConventionProtected => {
            "Blocked: user conventions cannot be overwritten automatically. Record a separate note referencing the conflict if needed."
        }
        IpcErrorId::MemoryStale => "Conflict: memory revision is stale. Re-read the entry and retry.",
        IpcErrorId::TaskScopeRequired => "Select --asset <id> or --project <id> before creating a handoff.",
        IpcErrorId::TaskEvidenceRequired => {
            "Provide --last-outcome, --run-summary and verified delivery results before clearing an unknown outcome."
        }
        IpcErrorId::TaskStale => "Conflict: task revision is stale. Reload the handoff and retry.",
        IpcErrorId::ScopeDenied => "Denied: requested resource, memory, or task is outside the authorized scope.",
        IpcErrorId::NotFound => "Not found: requested memory entry, task, project, or resource does not exist.",
        IpcErrorId::SettingsInvalid => {
            "Invalid input: check required flags (--env, --target/--asset) and field limits."
        }
        _ => "Unavailable: local CloudLink storage could not be accessed.",
    };
    let mut payload = json!({
        "source": "cloudlink",
        "reasonId": reason_id,
        "message": message,
    });
    if let Some(params) = ipc.params {
        payload["params"] = json!(params);
    }
    if let Ok(mut bytes) = serde_json::to_vec(&payload) {
        bytes.push(b'\n');
        let _ = std::io::stderr().lock().write_all(&bytes);
    }
}

fn isolated_paths(root: &Path) -> Result<Paths, AppError> {
    paths::validate_directory(root)?;
    runtime::read_owned_json(&root.join(".cloudlink.json"), "data", runtime::MAX_RUNTIME)
        .map_err(|_| AppError::internal("data root is not owned by CloudLink"))?;
    let db_path = root.join("data.db");
    paths::validate_file(&db_path)?;
    if !db_path.is_file() {
        return Err(AppError::internal("CloudLink database does not exist"));
    }
    Ok(Paths {
        data_dir: root.to_path_buf(),
        user_home: root.join("home"),
        wsl_root: root.join("wsl"),
        isolated: true,
    })
}

fn read_bounded_stdin() -> Result<String, AppError> {
    let mut bytes = Vec::new();
    std::io::stdin().take(MAX_MEMORY_STDIN + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_MEMORY_STDIN {
        return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
    }
    String::from_utf8(bytes).map_err(|_| AppError::ipc(IpcErrorId::SettingsInvalid))
}

fn parse_env(raw: Option<String>) -> Result<EnvId, AppError> {
    let value = raw.ok_or_else(|| AppError::ipc(IpcErrorId::SettingsInvalid))?;
    if value.is_empty() || value.len() > 256 || value.chars().any(char::is_control) {
        return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
    }
    EnvId::parse(&value).ok_or_else(|| AppError::ipc(IpcErrorId::SettingsInvalid))
}

fn parse_agent_caller(raw: Option<&str>) -> Result<Option<InvocationSource>, AppError> {
    let Some(agent) = raw else {
        return Ok(None);
    };
    let canonical = crate::runner::normalize_agent(agent).ok_or_else(|| AppError::ipc(IpcErrorId::SettingsInvalid))?;
    let brand: AgentBrand = serde_json::from_value(Value::String(canonical.to_string()))
        .map_err(|_| AppError::ipc(IpcErrorId::SettingsInvalid))?;
    Ok(Some(InvocationSource {
        agent: Some(brand),
        provenance: InvocationProvenance::SelfReported,
    }))
}

fn parse_memory_scope(raw: &str) -> Result<MemoryScope, AppError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "global" => Ok(MemoryScope::Global),
        "asset" => Ok(MemoryScope::Asset),
        "project" => Ok(MemoryScope::Project),
        _ => Err(AppError::ipc(IpcErrorId::SettingsInvalid)),
    }
}

fn parse_memory_kind(raw: &str) -> Result<MemoryKind, AppError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "user-convention" => Ok(MemoryKind::UserConvention),
        "verified-fact" => Ok(MemoryKind::VerifiedFact),
        "experience" => Ok(MemoryKind::Experience),
        "inferred" => Ok(MemoryKind::Inferred),
        _ => Err(AppError::ipc(IpcErrorId::SettingsInvalid)),
    }
}

fn parse_node_kind(raw: &str) -> Result<MemoryNodeKind, AppError> {
    MemoryNodeKind::parse(raw).ok_or_else(|| AppError::ipc(IpcErrorId::SettingsInvalid))
}

fn parse_link_relation(raw: &str) -> Result<MemoryLinkRelation, AppError> {
    MemoryLinkRelation::parse(raw).ok_or_else(|| AppError::ipc(IpcErrorId::SettingsInvalid))
}

/// 解析 `--link '<kind>:<id>:<relation>[:<meaning>]'`（例如 `asset:ast_cf:depends-on:CDN proxy`）。
fn parse_link_spec(raw: &str, verification: MemoryLinkVerification) -> Result<MemoryLinkInput, AppError> {
    let mut parts = raw.splitn(4, ':');
    let kind_raw = parts
        .next()
        .ok_or_else(|| AppError::ipc(IpcErrorId::SettingsInvalid))?;
    let id_raw = parts
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::ipc(IpcErrorId::SettingsInvalid))?;
    let rel_raw = parts
        .next()
        .ok_or_else(|| AppError::ipc(IpcErrorId::SettingsInvalid))?;
    let meaning = parts
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    Ok(MemoryLinkInput {
        expected_revision: None,
        id: None,
        from_kind: None,
        from_id: None,
        to_kind: parse_node_kind(kind_raw)?,
        to_id: id_raw.to_string(),
        relation: parse_link_relation(rel_raw)?,
        meaning,
        verification: Some(verification),
        evidence: None,
    })
}

fn parse_task_status(raw: &str) -> Result<TaskStatus, AppError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "pending" => Ok(TaskStatus::Pending),
        "waiting-device" => Ok(TaskStatus::WaitingDevice),
        "in-progress" => Ok(TaskStatus::InProgress),
        "waiting-confirmation" => Ok(TaskStatus::WaitingConfirmation),
        "cancelling" => Ok(TaskStatus::Cancelling),
        "needs-verification" => Ok(TaskStatus::NeedsVerification),
        "waiting-acceptance" => Ok(TaskStatus::WaitingAcceptance),
        "completed" => Ok(TaskStatus::Completed),
        "failed" => Ok(TaskStatus::Failed),
        "cancelled" => Ok(TaskStatus::Cancelled),
        _ => Err(AppError::ipc(IpcErrorId::SettingsInvalid)),
    }
}

fn parse_delivery_step(raw: &str, now_iso: &str) -> Result<TaskDeliveryStep, AppError> {
    let (status_raw, summary) = match raw.split_once(':') {
        Some((s, rest)) => (s.trim(), Some(rest.trim().to_string()).filter(|t| !t.is_empty())),
        None => (raw.trim(), None),
    };
    let status = match status_raw.to_ascii_lowercase().as_str() {
        "not-started" => DeliveryStepStatus::NotStarted,
        "in-progress" => DeliveryStepStatus::InProgress,
        "passed" => DeliveryStepStatus::Passed,
        "failed" => DeliveryStepStatus::Failed,
        "unknown" => DeliveryStepStatus::Unknown,
        "skipped" => DeliveryStepStatus::Skipped,
        _ => return Err(AppError::ipc(IpcErrorId::SettingsInvalid)),
    };
    Ok(TaskDeliveryStep {
        status,
        summary,
        evidence: None,
        verified_at: (status == DeliveryStepStatus::Passed).then(|| now_iso.to_string()),
    })
}

fn validate_session(session: Option<&str>) -> Result<(), AppError> {
    if let Some(s) = session
        && (s.is_empty() || s.len() > 256 || s.chars().any(char::is_control))
    {
        return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
    }
    Ok(())
}

fn next_val<'a>(args: &'a [String], i: &mut usize) -> Result<&'a str, AppError> {
    *i += 1;
    args.get(*i)
        .map(String::as_str)
        .ok_or_else(|| AppError::ipc(IpcErrorId::SettingsInvalid))
}

fn run_inner(args: &[String], root: &Path) -> Result<Value, AppError> {
    let domain = args
        .first()
        .map(String::as_str)
        .ok_or_else(|| AppError::ipc(IpcErrorId::SettingsInvalid))?;
    let sub = args
        .get(1)
        .map(String::as_str)
        .ok_or_else(|| AppError::ipc(IpcErrorId::SettingsInvalid))?;
    let rest = &args[2..];

    let paths = isolated_paths(root)?;
    let db = Db::open(&paths.db_file())?;
    let now_secs = time::now_secs();

    if domain != "monitor" && !matches!(sub, "save" | "write") {
        memory::retry_pending_sync(&paths, &db, now_secs);
    }
    let mut response = match (domain, sub) {
        ("memory", "index") => run_memory_index(&db, rest, now_secs),
        ("memory", "search") => run_memory_search(&db, rest, now_secs),
        ("memory", "links") => run_memory_links(&db, rest, now_secs),
        ("memory", "read") => run_memory_read(&db, rest, now_secs),
        ("memory", "write") => run_memory_write(&paths, &db, rest, now_secs),
        ("handoff", "list") => run_handoff_list(&db, rest),
        ("handoff", "load") => run_handoff_load(&paths, &db, rest),
        ("handoff", "save") => run_handoff_save(&paths, &db, rest, now_secs),
        ("monitor", "overview") => run_monitor_overview(&db, rest, now_secs),
        ("monitor", "history") => run_monitor_history(&db, rest, now_secs),
        ("monitor", "events") => run_monitor_events(&db, rest, now_secs),
        _ => Err(AppError::ipc(IpcErrorId::SettingsInvalid)),
    }?;
    if domain != "monitor" {
        response["syncPending"] = db.memory_sync_pending().unwrap_or(true).into();
    }
    Ok(response)
}

fn run_memory_index(db: &Db, args: &[String], now_secs: i64) -> Result<Value, AppError> {
    let mut env = None;
    let mut target = None;
    let mut asset = None;
    let mut project = None;
    let mut agent = None;
    let mut session = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--env" if env.is_none() => env = Some(next_val(args, &mut i)?.to_string()),
            "--target" if target.is_none() => target = Some(next_val(args, &mut i)?.to_string()),
            "--asset" if asset.is_none() => asset = Some(next_val(args, &mut i)?.to_string()),
            "--project" if project.is_none() => project = Some(next_val(args, &mut i)?.to_string()),
            "--agent" if agent.is_none() => agent = Some(next_val(args, &mut i)?.to_string()),
            "--session" if session.is_none() => session = Some(next_val(args, &mut i)?.to_string()),
            _ => return Err(AppError::ipc(IpcErrorId::SettingsInvalid)),
        }
        i += 1;
    }

    let env_id = parse_env(env)?;
    let _ = parse_agent_caller(agent.as_deref())?;
    validate_session(session.as_deref())?;

    let scope = memory::resolve_cli_scope(db, &env_id, target.as_deref(), asset.as_deref())?;
    let assets = db.list_assets()?;
    let projects = db.list_projects()?;
    let index = memory::build_index(db, &scope, project.as_deref(), &assets, &projects, now_secs)?;
    let mut value = serde_json::to_value(index)?;
    value["source"] = "cloudlink".into();
    Ok(value)
}

fn run_memory_search(db: &Db, args: &[String], now_secs: i64) -> Result<Value, AppError> {
    let mut env = None;
    let mut target = None;
    let mut asset = None;
    let mut query_text = None;
    let mut mem_scope = None;
    let mut project = None;
    let mut topic = None;
    let mut node_kind = None;
    let mut node_id = None;
    let mut limit = None;
    let mut agent = None;
    let mut session = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--env" if env.is_none() => env = Some(next_val(args, &mut i)?.to_string()),
            "--target" if target.is_none() => target = Some(next_val(args, &mut i)?.to_string()),
            "--asset" if asset.is_none() => asset = Some(next_val(args, &mut i)?.to_string()),
            "--query" if query_text.is_none() => query_text = Some(next_val(args, &mut i)?.to_string()),
            "--scope" if mem_scope.is_none() => mem_scope = Some(parse_memory_scope(next_val(args, &mut i)?)?),
            "--project" if project.is_none() => project = Some(next_val(args, &mut i)?.to_string()),
            "--topic" if topic.is_none() => topic = Some(next_val(args, &mut i)?.to_string()),
            "--node-kind" if node_kind.is_none() => node_kind = Some(parse_node_kind(next_val(args, &mut i)?)?),
            "--node-id" if node_id.is_none() => node_id = Some(next_val(args, &mut i)?.to_string()),
            "--limit" if limit.is_none() => {
                limit = Some(
                    next_val(args, &mut i)?
                        .parse::<u32>()
                        .map_err(|_| AppError::ipc(IpcErrorId::SettingsInvalid))?,
                );
            }
            "--agent" if agent.is_none() => agent = Some(next_val(args, &mut i)?.to_string()),
            "--session" if session.is_none() => session = Some(next_val(args, &mut i)?.to_string()),
            _ => return Err(AppError::ipc(IpcErrorId::SettingsInvalid)),
        }
        i += 1;
    }

    if node_kind.is_some() != node_id.is_some() {
        return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
    }
    let env_id = parse_env(env)?;
    let _ = parse_agent_caller(agent.as_deref())?;
    validate_session(session.as_deref())?;

    let scope = memory::resolve_cli_scope(
        db,
        &env_id,
        target.as_deref(),
        if target.is_some() { None } else { asset.as_deref() },
    )?;
    let query = MemorySearchQuery {
        query: query_text,
        scope: mem_scope,
        project_id: project,
        asset_id: asset,
        topic,
        node_kind,
        node_id,
        limit,
    };
    let result = memory::search_entries(db, &scope, &query, now_secs)?;
    let mut out = serde_json::to_value(result)?;
    out["source"] = "cloudlink".into();
    Ok(out)
}

fn run_memory_links(db: &Db, args: &[String], now_secs: i64) -> Result<Value, AppError> {
    let mut env = None;
    let mut target = None;
    let mut asset = None;
    let mut id = None;
    let mut project = None;
    let mut node_kind = None;
    let mut node_id = None;
    let mut agent = None;
    let mut session = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--env" if env.is_none() => env = Some(next_val(args, &mut i)?.to_string()),
            "--target" if target.is_none() => target = Some(next_val(args, &mut i)?.to_string()),
            "--asset" if asset.is_none() => asset = Some(next_val(args, &mut i)?.to_string()),
            "--id" if id.is_none() => id = Some(next_val(args, &mut i)?.to_string()),
            "--project" if project.is_none() => project = Some(next_val(args, &mut i)?.to_string()),
            "--node-kind" if node_kind.is_none() => node_kind = Some(parse_node_kind(next_val(args, &mut i)?)?),
            "--node-id" if node_id.is_none() => node_id = Some(next_val(args, &mut i)?.to_string()),
            "--agent" if agent.is_none() => agent = Some(next_val(args, &mut i)?.to_string()),
            "--session" if session.is_none() => session = Some(next_val(args, &mut i)?.to_string()),
            _ => return Err(AppError::ipc(IpcErrorId::SettingsInvalid)),
        }
        i += 1;
    }

    if node_kind.is_some() != node_id.is_some() {
        return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
    }
    let env_id = parse_env(env)?;
    let _ = parse_agent_caller(agent.as_deref())?;
    validate_session(session.as_deref())?;

    let scope = memory::resolve_cli_scope(
        db,
        &env_id,
        target.as_deref(),
        if target.is_some() { None } else { asset.as_deref() },
    )?;
    let (resolved_kind, resolved_id) = match (node_kind, node_id, id, project, asset) {
        (Some(k), Some(nid), _, _, _) => (k, nid),
        (None, None, Some(eid), _, _) => (MemoryNodeKind::Memory, eid),
        (None, None, None, Some(pid), _) => (MemoryNodeKind::Project, pid),
        (None, None, None, None, Some(aid)) => (MemoryNodeKind::Asset, aid),
        _ => return Err(AppError::ipc(IpcErrorId::SettingsInvalid)),
    };
    let links = memory::backlinks_for_node(db, &scope, resolved_kind, &resolved_id, now_secs)?;
    Ok(json!({
        "source": "cloudlink",
        "nodeKind": resolved_kind,
        "nodeId": resolved_id,
        "links": links,
    }))
}

fn run_memory_read(db: &Db, args: &[String], now_secs: i64) -> Result<Value, AppError> {
    let mut env = None;
    let mut target = None;
    let mut asset = None;
    let mut id = None;
    let mut path = None;
    let mut mem_scope = None;
    let mut project = None;
    let mut topic = None;
    let mut include_revisions = false;
    let mut agent = None;
    let mut session = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--env" if env.is_none() => env = Some(next_val(args, &mut i)?.to_string()),
            "--target" if target.is_none() => target = Some(next_val(args, &mut i)?.to_string()),
            "--asset" if asset.is_none() => asset = Some(next_val(args, &mut i)?.to_string()),
            "--id" if id.is_none() => id = Some(next_val(args, &mut i)?.to_string()),
            "--path" if path.is_none() => path = Some(next_val(args, &mut i)?.to_string()),
            "--scope" if mem_scope.is_none() => mem_scope = Some(parse_memory_scope(next_val(args, &mut i)?)?),
            "--project" if project.is_none() => project = Some(next_val(args, &mut i)?.to_string()),
            "--topic" if topic.is_none() => topic = Some(next_val(args, &mut i)?.to_string()),
            "--revisions" => include_revisions = true,
            "--agent" if agent.is_none() => agent = Some(next_val(args, &mut i)?.to_string()),
            "--session" if session.is_none() => session = Some(next_val(args, &mut i)?.to_string()),
            _ => return Err(AppError::ipc(IpcErrorId::SettingsInvalid)),
        }
        i += 1;
    }

    let env_id = parse_env(env)?;
    let _ = parse_agent_caller(agent.as_deref())?;
    validate_session(session.as_deref())?;

    let scope = memory::resolve_cli_scope(db, &env_id, target.as_deref(), asset.as_deref())?;
    let entries = memory::read_entries(
        db,
        &scope,
        id.as_deref(),
        path.as_deref(),
        mem_scope,
        project.as_deref(),
        topic.as_deref(),
    )?;

    let details = memory::read_entry_relations(db, &scope, &entries, include_revisions, now_secs)?;
    let mut links_map = BTreeMap::new();
    let mut revisions = BTreeMap::new();
    for (id, detail) in details {
        links_map.insert(id.clone(), detail.links);
        if include_revisions {
            revisions.insert(id, detail.revisions);
        }
    }

    let mut out = json!({
        "source": "cloudlink",
        "entries": entries,
        "links": links_map,
    });
    if include_revisions {
        out["revisions"] = serde_json::to_value(revisions)?;
    }
    Ok(out)
}

fn run_memory_write(paths: &Paths, db: &Db, args: &[String], now_secs: i64) -> Result<Value, AppError> {
    let mut env = None;
    let mut target = None;
    let mut scope_asset = None;
    let mut entry_id = None;
    let mut idempotency_key = None;
    let mut expected_revision = None;
    let mut mem_scope = None;
    let mut topic = None;
    let mut project = None;
    let mut extra_assets: Vec<String> = Vec::new();
    let mut title = None;
    let mut content = None;
    let mut from_stdin = false;
    let mut from_stdin_json = false;
    let mut kind = None;
    let mut evidence = None;
    let mut verified = None;
    let mut task_id = None;
    let mut operation_id = None;
    let mut conflicts_with = None;
    let mut resolve_conflicts = None;
    let mut extra_links: Vec<MemoryLinkInput> = Vec::new();
    let mut remove_link_ids: Vec<String> = Vec::new();
    let mut agent = None;
    let mut session = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--env" if env.is_none() => env = Some(next_val(args, &mut i)?.to_string()),
            "--target" if target.is_none() => target = Some(next_val(args, &mut i)?.to_string()),
            "--asset" if scope_asset.is_none() => scope_asset = Some(next_val(args, &mut i)?.to_string()),
            "--assets" => {
                for part in next_val(args, &mut i)?.split(',') {
                    let trimmed = part.trim();
                    if !trimmed.is_empty() {
                        extra_assets.push(trimmed.to_string());
                    }
                }
            }
            "--linked-asset" => extra_assets.push(next_val(args, &mut i)?.to_string()),
            "--id" if entry_id.is_none() => entry_id = Some(next_val(args, &mut i)?.to_string()),
            "--idempotency-key" if idempotency_key.is_none() => {
                idempotency_key = Some(next_val(args, &mut i)?.to_string())
            }
            "--expected-revision" if expected_revision.is_none() => {
                expected_revision = Some(
                    next_val(args, &mut i)?
                        .parse::<u64>()
                        .map_err(|_| AppError::ipc(IpcErrorId::SettingsInvalid))?,
                );
            }
            "--scope" if mem_scope.is_none() => mem_scope = Some(parse_memory_scope(next_val(args, &mut i)?)?),
            "--topic" if topic.is_none() => topic = Some(next_val(args, &mut i)?.to_string()),
            "--project" if project.is_none() => project = Some(next_val(args, &mut i)?.to_string()),
            "--title" if title.is_none() => title = Some(next_val(args, &mut i)?.to_string()),
            "--content" if content.is_none() => content = Some(next_val(args, &mut i)?.to_string()),
            "--stdin" => from_stdin = true,
            "--stdin-json" => from_stdin_json = true,
            "--kind" if kind.is_none() => kind = Some(parse_memory_kind(next_val(args, &mut i)?)?),
            "--evidence" if evidence.is_none() => evidence = Some(next_val(args, &mut i)?.to_string()),
            "--verified" => verified = Some(true),
            "--task" if task_id.is_none() => task_id = Some(next_val(args, &mut i)?.to_string()),
            "--operation" if operation_id.is_none() => operation_id = Some(next_val(args, &mut i)?.to_string()),
            "--conflicts-with" if conflicts_with.is_none() => {
                conflicts_with = Some(next_val(args, &mut i)?.to_string())
            }
            "--resolve-conflicts" => resolve_conflicts = Some(true),
            "--link" => extra_links.push(parse_link_spec(
                next_val(args, &mut i)?,
                MemoryLinkVerification::Verified,
            )?),
            "--link-unverified" => extra_links.push(parse_link_spec(
                next_val(args, &mut i)?,
                MemoryLinkVerification::Unverified,
            )?),
            "--unlink" => remove_link_ids.push(next_val(args, &mut i)?.to_string()),
            "--agent" if agent.is_none() => agent = Some(next_val(args, &mut i)?.to_string()),
            "--session" if session.is_none() => session = Some(next_val(args, &mut i)?.to_string()),
            _ => return Err(AppError::ipc(IpcErrorId::SettingsInvalid)),
        }
        i += 1;
    }

    if from_stdin && from_stdin_json {
        return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
    }

    let env_id = parse_env(env)?;
    let caller = parse_agent_caller(agent.as_deref())?;
    validate_session(session.as_deref())?;

    let scope_guard = memory::resolve_cli_scope(
        db,
        &env_id,
        target.as_deref(),
        if target.is_some() { None } else { scope_asset.as_deref() },
    )?;
    if let Some(a) = &scope_asset
        && !scope_guard.allows_asset(a)
    {
        return Err(AppError::ipc(IpcErrorId::ScopeDenied));
    }

    let input = if from_stdin_json {
        let raw = read_bounded_stdin()?;
        let mut parsed: MemoryEntryInput =
            serde_json::from_str(&raw).map_err(|_| AppError::ipc(IpcErrorId::SettingsInvalid))?;
        if let Some(key) = idempotency_key {
            parsed.idempotency_key = Some(key);
        }
        if let Some(id) = entry_id {
            parsed.id = Some(id);
        }
        if let Some(rev) = expected_revision {
            parsed.expected_revision = Some(rev);
        }
        if let Some(s) = mem_scope {
            parsed.scope = s;
        }
        if let Some(t) = topic {
            parsed.topic = Some(t);
        }
        if let Some(a) = scope_asset {
            if parsed.scope == MemoryScope::Asset && parsed.asset_id.is_none() {
                parsed.asset_id = Some(a);
            } else if !parsed.asset_ids.contains(&a) {
                parsed.asset_ids.push(a);
            }
        }
        parsed.asset_ids.extend(extra_assets);
        if let Some(p) = project {
            parsed.project_id = Some(p);
        }
        if let Some(t) = title {
            parsed.title = t;
        }
        if let Some(c) = content {
            parsed.content = c;
        }
        if let Some(k) = kind {
            parsed.kind = k;
        }
        if let Some(ev) = evidence {
            parsed.verification_evidence = Some(ev);
        }
        if let Some(v) = verified {
            parsed.verified = Some(v);
        }
        if let Some(tid) = task_id {
            parsed.task_id = Some(tid);
        }
        if let Some(oid) = operation_id {
            parsed.operation_id = Some(oid);
        }
        if let Some(cid) = conflicts_with {
            parsed.conflicts_with = Some(cid);
        }
        if let Some(rc) = resolve_conflicts {
            parsed.resolve_conflicts = Some(rc);
        }
        if !extra_links.is_empty() {
            parsed.links.get_or_insert_with(Vec::new).extend(extra_links);
        }
        if !remove_link_ids.is_empty() {
            parsed
                .remove_link_ids
                .get_or_insert_with(Vec::new)
                .extend(remove_link_ids);
        }
        parsed
    } else {
        let resolved_content = if from_stdin {
            read_bounded_stdin()?
        } else {
            content.ok_or_else(|| AppError::ipc(IpcErrorId::SettingsInvalid))?
        };
        let resolved_scope = mem_scope.unwrap_or_else(|| {
            if project.is_some() {
                MemoryScope::Project
            } else if scope_asset.is_some() {
                MemoryScope::Asset
            } else {
                MemoryScope::Global
            }
        });
        let resolved_title = title.ok_or_else(|| AppError::ipc(IpcErrorId::SettingsInvalid))?;
        MemoryEntryInput {
            idempotency_key,
            id: entry_id,
            expected_revision,
            scope: resolved_scope,
            topic,
            asset_id: if resolved_scope == MemoryScope::Asset {
                scope_asset.clone()
            } else {
                None
            },
            asset_ids: {
                let mut ids = extra_assets;
                if let Some(a) = scope_asset
                    && !ids.contains(&a)
                {
                    ids.push(a);
                }
                ids
            },
            project_id: project,
            title: resolved_title,
            content: resolved_content,
            kind: kind.unwrap_or(MemoryKind::Experience),
            verification_evidence: evidence,
            verified,
            task_id,
            operation_id,
            conflicts_with,
            resolve_conflicts,
            links: (!extra_links.is_empty()).then_some(extra_links),
            remove_link_ids: (!remove_link_ids.is_empty()).then_some(remove_link_ids),
        }
    };

    let saved = memory::save_entry(paths, db, input, MemorySource::Agent, caller, &scope_guard, now_secs)?;
    let links = memory::backlinks_for_node(db, &scope_guard, MemoryNodeKind::Memory, &saved.id, now_secs)?;

    Ok(json!({
        "source": "cloudlink",
        "entry": saved,
        "links": links,
    }))
}

fn run_handoff_list(db: &Db, args: &[String]) -> Result<Value, AppError> {
    let mut env = None;
    let mut target = None;
    let mut asset = None;
    let mut project = None;
    let mut status_filter = "open".to_string();
    let mut include_archived = false;
    let mut agent = None;
    let mut session = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--env" if env.is_none() => env = Some(next_val(args, &mut i)?.to_string()),
            "--target" if target.is_none() => target = Some(next_val(args, &mut i)?.to_string()),
            "--asset" if asset.is_none() => asset = Some(next_val(args, &mut i)?.to_string()),
            "--project" if project.is_none() => project = Some(next_val(args, &mut i)?.to_string()),
            "--status" => status_filter = next_val(args, &mut i)?.to_ascii_lowercase(),
            "--include-archived" => include_archived = true,
            "--agent" if agent.is_none() => agent = Some(next_val(args, &mut i)?.to_string()),
            "--session" if session.is_none() => session = Some(next_val(args, &mut i)?.to_string()),
            _ => return Err(AppError::ipc(IpcErrorId::SettingsInvalid)),
        }
        i += 1;
    }

    if !matches!(status_filter.as_str(), "open" | "all" | "ended") {
        return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
    }

    let env_id = parse_env(env)?;
    let _ = parse_agent_caller(agent.as_deref())?;
    validate_session(session.as_deref())?;

    let scope = memory::resolve_cli_scope(db, &env_id, target.as_deref(), asset.as_deref())?;
    let mut tasks = tasks::list_tasks(
        db,
        &scope,
        &TaskQuery {
            project_id: project,
            asset_id: asset,
            include_ended: Some(status_filter != "open"),
            include_archived: Some(include_archived),
        },
    )?;
    if status_filter == "ended" {
        tasks.retain(|t| t.status.is_ended());
    }
    Ok(json!({
        "source": "cloudlink",
        "tasks": tasks,
    }))
}

fn run_handoff_load(paths: &Paths, db: &Db, args: &[String]) -> Result<Value, AppError> {
    let mut env = None;
    let mut target = None;
    let mut asset = None;
    let mut task_id = None;
    let mut project = None;
    let mut include_revisions = false;
    let mut agent = None;
    let mut session = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--env" if env.is_none() => env = Some(next_val(args, &mut i)?.to_string()),
            "--target" if target.is_none() => target = Some(next_val(args, &mut i)?.to_string()),
            "--asset" if asset.is_none() => asset = Some(next_val(args, &mut i)?.to_string()),
            "--task" if task_id.is_none() => task_id = Some(next_val(args, &mut i)?.to_string()),
            "--project" if project.is_none() => project = Some(next_val(args, &mut i)?.to_string()),
            "--revisions" => include_revisions = true,
            "--agent" if agent.is_none() => agent = Some(next_val(args, &mut i)?.to_string()),
            "--session" if session.is_none() => session = Some(next_val(args, &mut i)?.to_string()),
            _ => return Err(AppError::ipc(IpcErrorId::SettingsInvalid)),
        }
        i += 1;
    }

    let env_id = parse_env(env)?;
    let _ = parse_agent_caller(agent.as_deref())?;
    validate_session(session.as_deref())?;

    let scope = memory::resolve_cli_scope(db, &env_id, target.as_deref(), asset.as_deref())?;
    let mut outcome = tasks::load_handoff(
        db,
        &scope,
        task_id.as_deref(),
        project.as_deref(),
        asset.as_deref(),
        include_revisions,
    )?;
    if let Some(task) = &outcome.task
        && !task.operation_ids.is_empty()
    {
        outcome.recent_operations = cloudlink_core::operations::with_pending_logs(
            paths,
            db,
            task,
            outcome.recent_operations,
            time::now_secs(),
        )?;
    }
    let mut out = serde_json::to_value(outcome)?;
    out["source"] = "cloudlink".into();
    Ok(out)
}

fn run_handoff_save(paths: &Paths, db: &Db, args: &[String], now_secs: i64) -> Result<Value, AppError> {
    let mut env = None;
    let mut target = None;
    let mut scope_asset = None;
    let mut task_id = None;
    let mut expected_revision = None;
    let mut idempotency_key = None;
    let mut project = None;
    let mut extra_assets: Vec<String> = Vec::new();
    let mut title = None;
    let mut goal = None;
    let mut status = None;
    let mut device_label = None;
    let mut verified_results: Vec<String> = Vec::new();
    let mut excluded_items: Vec<String> = Vec::new();
    let mut decisions: Vec<String> = Vec::new();
    let mut changes_summary: Vec<String> = Vec::new();
    let mut last_real_outcome = None;
    let mut result_unknown = None;
    let mut open_questions: Vec<String> = Vec::new();
    let mut user_conventions: Vec<String> = Vec::new();
    let mut next_steps: Vec<String> = Vec::new();
    let mut operation_ids: Vec<String> = Vec::new();
    let mut run_summary = None;
    let mut delivery_code = None;
    let mut delivery_test = None;
    let mut delivery_commit = None;
    let mut delivery_deploy = None;
    let mut delivery_verify = None;
    let mut delivery_user_goal = None;
    let mut from_stdin_json = false;
    let mut agent = None;
    let mut session = None;

    let now_iso = time::format_rfc3339(now_secs);

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--env" if env.is_none() => env = Some(next_val(args, &mut i)?.to_string()),
            "--target" if target.is_none() => target = Some(next_val(args, &mut i)?.to_string()),
            "--asset" if scope_asset.is_none() => scope_asset = Some(next_val(args, &mut i)?.to_string()),
            "--assets" => {
                for part in next_val(args, &mut i)?.split(',') {
                    let trimmed = part.trim();
                    if !trimmed.is_empty() {
                        extra_assets.push(trimmed.to_string());
                    }
                }
            }
            "--linked-asset" => extra_assets.push(next_val(args, &mut i)?.to_string()),
            "--task" if task_id.is_none() => task_id = Some(next_val(args, &mut i)?.to_string()),
            "--expected-revision" if expected_revision.is_none() => {
                expected_revision = Some(
                    next_val(args, &mut i)?
                        .parse::<u64>()
                        .map_err(|_| AppError::ipc(IpcErrorId::SettingsInvalid))?,
                );
            }
            "--idempotency-key" if idempotency_key.is_none() => {
                idempotency_key = Some(next_val(args, &mut i)?.to_string())
            }
            "--detach-project" if project.is_none() => project = Some(String::new()),
            "--project" if project.is_none() => project = Some(next_val(args, &mut i)?.to_string()),
            "--title" if title.is_none() => title = Some(next_val(args, &mut i)?.to_string()),
            "--goal" if goal.is_none() => goal = Some(next_val(args, &mut i)?.to_string()),
            "--status" if status.is_none() => status = Some(parse_task_status(next_val(args, &mut i)?)?),
            "--device-label" if device_label.is_none() => device_label = Some(next_val(args, &mut i)?.to_string()),
            "--verified-result" => verified_results.push(next_val(args, &mut i)?.to_string()),
            "--excluded" => excluded_items.push(next_val(args, &mut i)?.to_string()),
            "--decision" => decisions.push(next_val(args, &mut i)?.to_string()),
            "--change" => changes_summary.push(next_val(args, &mut i)?.to_string()),
            "--last-outcome" if last_real_outcome.is_none() => {
                last_real_outcome = Some(next_val(args, &mut i)?.to_string())
            }
            "--result-unknown" => result_unknown = Some(true),
            "--result-verified" => result_unknown = Some(false),
            "--open-question" => open_questions.push(next_val(args, &mut i)?.to_string()),
            "--convention" => user_conventions.push(next_val(args, &mut i)?.to_string()),
            "--next-step" => next_steps.push(next_val(args, &mut i)?.to_string()),
            "--operation" => operation_ids.push(next_val(args, &mut i)?.to_string()),
            "--run-summary" if run_summary.is_none() => run_summary = Some(next_val(args, &mut i)?.to_string()),
            "--delivery-code" if delivery_code.is_none() => {
                delivery_code = Some(parse_delivery_step(next_val(args, &mut i)?, &now_iso)?)
            }
            "--delivery-test" if delivery_test.is_none() => {
                delivery_test = Some(parse_delivery_step(next_val(args, &mut i)?, &now_iso)?)
            }
            "--delivery-commit" if delivery_commit.is_none() => {
                delivery_commit = Some(parse_delivery_step(next_val(args, &mut i)?, &now_iso)?)
            }
            "--delivery-deploy" if delivery_deploy.is_none() => {
                delivery_deploy = Some(parse_delivery_step(next_val(args, &mut i)?, &now_iso)?)
            }
            "--delivery-user-goal" if delivery_user_goal.is_none() => {
                delivery_user_goal = Some(parse_delivery_step(next_val(args, &mut i)?, &now_iso)?)
            }
            "--delivery-verify" if delivery_verify.is_none() => {
                delivery_verify = Some(parse_delivery_step(next_val(args, &mut i)?, &now_iso)?)
            }
            "--stdin-json" => from_stdin_json = true,
            "--agent" if agent.is_none() => agent = Some(next_val(args, &mut i)?.to_string()),
            "--session" if session.is_none() => session = Some(next_val(args, &mut i)?.to_string()),
            _ => return Err(AppError::ipc(IpcErrorId::SettingsInvalid)),
        }
        i += 1;
    }

    let env_id = parse_env(env)?;
    let caller = parse_agent_caller(agent.as_deref())?;
    validate_session(session.as_deref())?;

    let scope_guard = memory::resolve_cli_scope(
        db,
        &env_id,
        target.as_deref(),
        if target.is_some() { None } else { scope_asset.as_deref() },
    )?;
    if let Some(a) = &scope_asset
        && !scope_guard.allows_asset(a)
    {
        return Err(AppError::ipc(IpcErrorId::ScopeDenied));
    }

    let mut input = if from_stdin_json {
        let raw = read_bounded_stdin()?;
        serde_json::from_str::<TaskInput>(&raw).map_err(|_| AppError::ipc(IpcErrorId::SettingsInvalid))?
    } else {
        TaskInput {
            id: None,
            expected_revision: None,
            idempotency_key: None,
            title: String::new(),
            goal: None,
            project_id: None,
            asset_ids: Vec::new(),
            status: None,
            device_label: None,
            env_id: None,
            verified_results: None,
            excluded_items: None,
            decisions: None,
            changes_summary: None,
            last_real_outcome: None,
            result_unknown: None,
            open_questions: None,
            user_conventions: None,
            next_steps: None,
            operation_ids: Vec::new(),
            delivery: None,
            run_summary: None,
            executor: None,
            channel: None,
        }
    };

    if let Some(tid) = task_id {
        input.id = Some(tid);
    }
    if let Some(rev) = expected_revision {
        input.expected_revision = Some(rev);
    }
    if let Some(idem) = idempotency_key {
        input.idempotency_key = Some(idem);
    }
    if let Some(p) = project {
        input.project_id = Some(p);
    }
    if let Some(a) = scope_asset
        && !input.asset_ids.contains(&a)
    {
        input.asset_ids.push(a);
    }
    for a in extra_assets {
        if !input.asset_ids.contains(&a) {
            input.asset_ids.push(a);
        }
    }
    if let Some(t) = title {
        input.title = t;
    }
    if let Some(g) = goal {
        input.goal = Some(g);
    }
    if let Some(s) = status {
        input.status = Some(s);
    }
    if let Some(d) = device_label {
        input.device_label = Some(d);
    }
    input.env_id = Some(env_id);
    if !verified_results.is_empty() {
        input.verified_results = Some(verified_results);
    }
    if !excluded_items.is_empty() {
        input.excluded_items = Some(excluded_items);
    }
    if !decisions.is_empty() {
        input.decisions = Some(decisions);
    }
    if !changes_summary.is_empty() {
        input.changes_summary = Some(changes_summary);
    }
    if let Some(o) = last_real_outcome {
        input.last_real_outcome = Some(o);
    }
    if let Some(u) = result_unknown {
        input.result_unknown = Some(u);
    }
    if !open_questions.is_empty() {
        input.open_questions = Some(open_questions);
    }
    if !user_conventions.is_empty() {
        input.user_conventions = Some(user_conventions);
    }
    if !next_steps.is_empty() {
        input.next_steps = Some(next_steps);
    }
    input.operation_ids.extend(operation_ids);
    if let Some(s) = run_summary {
        input.run_summary = Some(s);
    }
    if let Some(exec) = caller {
        input.executor = Some(exec);
    }
    input.channel = Some(TaskChannel::LocalCli);

    // 若是更新既有任务且未传标题或只改了部分交付阶段，先校验可见性再继承现有字段
    if let Some(existing_id) = input.id.as_deref() {
        let projects = db.list_projects()?;
        let existing = db.require_task(existing_id)?;
        if !tasks::task_visible(&existing, &scope_guard, &projects) {
            return Err(AppError::ipc(IpcErrorId::ScopeDenied));
        }
        input.expected_revision.get_or_insert(existing.revision);
        if input.title.trim().is_empty() {
            input.title = existing.title.clone();
        }
        if delivery_code.is_some()
            || delivery_test.is_some()
            || delivery_commit.is_some()
            || delivery_deploy.is_some()
            || delivery_verify.is_some() || delivery_user_goal.is_some()
        {
            let mut merged = input.delivery.take().unwrap_or_else(|| existing.delivery.clone());
            if let Some(s) = delivery_code {
                merged.code_change = s;
            }
            if let Some(s) = delivery_test {
                merged.test_build = s;
            }
            if let Some(s) = delivery_commit {
                merged.commit_push = s;
            }
            if let Some(s) = delivery_deploy {
                merged.deploy = s;
            }
            if let Some(s) = delivery_verify {
                merged.online_verify = s;
            }
            if let Some(s) = delivery_user_goal { merged.user_goal = s; }
        input.delivery = Some(merged);
        }
    } else if delivery_code.is_some()
        || delivery_test.is_some()
        || delivery_commit.is_some()
        || delivery_deploy.is_some()
        || delivery_verify.is_some() || delivery_user_goal.is_some()
    {
        let mut merged = input.delivery.take().unwrap_or_else(TaskDeliveryChecks::default);
        if let Some(s) = delivery_code {
            merged.code_change = s;
        }
        if let Some(s) = delivery_test {
            merged.test_build = s;
        }
        if let Some(s) = delivery_commit {
            merged.commit_push = s;
        }
        if let Some(s) = delivery_deploy {
            merged.deploy = s;
        }
        if let Some(s) = delivery_verify {
            merged.online_verify = s;
        }
        if let Some(s) = delivery_user_goal { merged.user_goal = s; }
        input.delivery = Some(merged);
    }

    let (task, handoff) = tasks::save_task(paths, db, input, &scope_guard, now_secs)?;

    Ok(json!({
        "source": "cloudlink",
        "task": task,
        "handoff": handoff,
    }))
}

fn scope_allowed_set(scope: &memory::VisibilityScope) -> Option<HashSet<String>> {
    scope
        .allowed_asset_ids
        .as_ref()
        .map(|s| s.iter().cloned().collect())
}

fn resolve_monitor_window(
    now_secs: i64,
    from_ms: Option<i64>,
    to_ms: Option<i64>,
    window_hours: Option<u32>,
) -> (i64, i64) {
    let hours = i64::from(window_hours.unwrap_or(24).clamp(1, 24 * 90));
    let to = to_ms.unwrap_or(now_secs * 1000);
    let from = from_ms.unwrap_or(to - hours * 3_600_000);
    (from.min(to), to)
}

fn run_monitor_overview(db: &Db, args: &[String], now_secs: i64) -> Result<Value, AppError> {
    let mut env = None;
    let mut target = None;
    let mut asset = None;
    let mut window_hours = None;
    let mut from_ms = None;
    let mut to_ms = None;
    let mut agent = None;
    let mut session = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--env" if env.is_none() => env = Some(next_val(args, &mut i)?.to_string()),
            "--target" if target.is_none() => target = Some(next_val(args, &mut i)?.to_string()),
            "--asset" if asset.is_none() => asset = Some(next_val(args, &mut i)?.to_string()),
            "--window-hours" if window_hours.is_none() => {
                window_hours = Some(
                    next_val(args, &mut i)?
                        .parse::<u32>()
                        .map_err(|_| AppError::ipc(IpcErrorId::SettingsInvalid))?,
                );
            }
            "--from-ms" if from_ms.is_none() => {
                from_ms = Some(
                    next_val(args, &mut i)?
                        .parse::<i64>()
                        .map_err(|_| AppError::ipc(IpcErrorId::SettingsInvalid))?,
                );
            }
            "--to-ms" if to_ms.is_none() => {
                to_ms = Some(
                    next_val(args, &mut i)?
                        .parse::<i64>()
                        .map_err(|_| AppError::ipc(IpcErrorId::SettingsInvalid))?,
                );
            }
            "--agent" if agent.is_none() => agent = Some(next_val(args, &mut i)?.to_string()),
            "--session" if session.is_none() => session = Some(next_val(args, &mut i)?.to_string()),
            _ => return Err(AppError::ipc(IpcErrorId::SettingsInvalid)),
        }
        i += 1;
    }

    let env_id = parse_env(env)?;
    let _ = parse_agent_caller(agent.as_deref())?;
    validate_session(session.as_deref())?;

    let scope = memory::resolve_cli_scope(db, &env_id, target.as_deref(), asset.as_deref())?;
    let allowed = scope_allowed_set(&scope);
    let (from, to) = resolve_monitor_window(now_secs, from_ms, to_ms, window_hours);
    let overview = cloudlink_core::monitor::query::query_authorized_monitor_overview_at(
        db,
        allowed.as_ref(),
        from,
        to,
    )?;
    let mut out = serde_json::to_value(overview)?;
    out["source"] = "cloudlink".into();
    Ok(out)
}

fn run_monitor_history(db: &Db, args: &[String], now_secs: i64) -> Result<Value, AppError> {
    let mut env = None;
    let mut target = None;
    let mut asset = None;
    let mut window_hours = None;
    let mut from_ms = None;
    let mut to_ms = None;
    let mut agent = None;
    let mut session = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--env" if env.is_none() => env = Some(next_val(args, &mut i)?.to_string()),
            "--target" if target.is_none() => target = Some(next_val(args, &mut i)?.to_string()),
            "--asset" if asset.is_none() => asset = Some(next_val(args, &mut i)?.to_string()),
            "--window-hours" if window_hours.is_none() => {
                window_hours = Some(
                    next_val(args, &mut i)?
                        .parse::<u32>()
                        .map_err(|_| AppError::ipc(IpcErrorId::SettingsInvalid))?,
                );
            }
            "--from-ms" if from_ms.is_none() => {
                from_ms = Some(
                    next_val(args, &mut i)?
                        .parse::<i64>()
                        .map_err(|_| AppError::ipc(IpcErrorId::SettingsInvalid))?,
                );
            }
            "--to-ms" if to_ms.is_none() => {
                to_ms = Some(
                    next_val(args, &mut i)?
                        .parse::<i64>()
                        .map_err(|_| AppError::ipc(IpcErrorId::SettingsInvalid))?,
                );
            }
            "--agent" if agent.is_none() => agent = Some(next_val(args, &mut i)?.to_string()),
            "--session" if session.is_none() => session = Some(next_val(args, &mut i)?.to_string()),
            _ => return Err(AppError::ipc(IpcErrorId::SettingsInvalid)),
        }
        i += 1;
    }

    let env_id = parse_env(env)?;
    let _ = parse_agent_caller(agent.as_deref())?;
    validate_session(session.as_deref())?;
    let asset_id = asset
        .clone()
        .ok_or_else(|| AppError::ipc(IpcErrorId::SettingsInvalid))?;

    let scope = memory::resolve_cli_scope(
        db,
        &env_id,
        target.as_deref(),
        if target.is_some() { None } else { asset.as_deref() },
    )?;
    if !scope.allows_asset(&asset_id) {
        return Err(AppError::ipc(IpcErrorId::ScopeDenied));
    }
    let allowed = scope_allowed_set(&scope);
    let (from, to) = resolve_monitor_window(now_secs, from_ms, to_ms, window_hours);
    let win = cloudlink_core::monitor::query::query_authorized_monitor_history(
        db,
        allowed.as_ref(),
        &asset_id,
        from,
        to,
    )?
    .ok_or_else(|| AppError::ipc(IpcErrorId::NotFound))?;
    let mut out = serde_json::to_value(win)?;
    out["source"] = "cloudlink".into();
    Ok(out)
}

fn run_monitor_events(db: &Db, args: &[String], now_secs: i64) -> Result<Value, AppError> {
    let mut env = None;
    let mut target = None;
    let mut asset = None;
    let mut window_hours = None;
    let mut from_ms = None;
    let mut to_ms = None;
    let mut limit = None;
    let mut agent = None;
    let mut session = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--env" if env.is_none() => env = Some(next_val(args, &mut i)?.to_string()),
            "--target" if target.is_none() => target = Some(next_val(args, &mut i)?.to_string()),
            "--asset" if asset.is_none() => asset = Some(next_val(args, &mut i)?.to_string()),
            "--window-hours" if window_hours.is_none() => {
                window_hours = Some(
                    next_val(args, &mut i)?
                        .parse::<u32>()
                        .map_err(|_| AppError::ipc(IpcErrorId::SettingsInvalid))?,
                );
            }
            "--from-ms" if from_ms.is_none() => {
                from_ms = Some(
                    next_val(args, &mut i)?
                        .parse::<i64>()
                        .map_err(|_| AppError::ipc(IpcErrorId::SettingsInvalid))?,
                );
            }
            "--to-ms" if to_ms.is_none() => {
                to_ms = Some(
                    next_val(args, &mut i)?
                        .parse::<i64>()
                        .map_err(|_| AppError::ipc(IpcErrorId::SettingsInvalid))?,
                );
            }
            "--limit" if limit.is_none() => {
                limit = Some(
                    next_val(args, &mut i)?
                        .parse::<usize>()
                        .map_err(|_| AppError::ipc(IpcErrorId::SettingsInvalid))?,
                );
            }
            "--agent" if agent.is_none() => agent = Some(next_val(args, &mut i)?.to_string()),
            "--session" if session.is_none() => session = Some(next_val(args, &mut i)?.to_string()),
            _ => return Err(AppError::ipc(IpcErrorId::SettingsInvalid)),
        }
        i += 1;
    }

    let env_id = parse_env(env)?;
    let _ = parse_agent_caller(agent.as_deref())?;
    validate_session(session.as_deref())?;

    let scope = memory::resolve_cli_scope(
        db,
        &env_id,
        target.as_deref(),
        if target.is_some() { None } else { asset.as_deref() },
    )?;
    if let Some(aid) = asset.as_deref()
        && !scope.allows_asset(aid)
    {
        return Err(AppError::ipc(IpcErrorId::ScopeDenied));
    }
    let allowed = scope_allowed_set(&scope);
    let (from, to) = resolve_monitor_window(now_secs, from_ms, to_ms, window_hours);
    let win = cloudlink_core::monitor::query::query_authorized_monitor_events(
        db,
        allowed.as_ref(),
        asset.as_deref(),
        from,
        to,
        limit.unwrap_or(100),
    )?;
    let mut out = serde_json::to_value(win)?;
    out["source"] = "cloudlink".into();
    Ok(out)
}
