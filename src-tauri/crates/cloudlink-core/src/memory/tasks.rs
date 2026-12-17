//! P11c 可持久化任务与短期交接引擎（PRD §3.6、F-315、§8.8.3、§8.8.7）。
//! - 简单查询只记操作，不自动建任务；
//! - 多步协作与交接沿用同一任务 ID，每次不同执行者或显式重试追加独立 `TaskRun`；
//! - 交接文件控预算 8–16KB，仅归档已结束且超过 14 天未更新的交接；
//! - 多候选交接返回歧义待选，结果未知时明确要求先核实现状、禁止自动重放。

use std::collections::BTreeSet;

use serde::Serialize;

use super::{VisibilityScope, commit_changes, request_key, retry_pending_sync, sanitize_slug, security_check};
use crate::db::Db;
use crate::error::{AppError, Result};
use crate::model::asset::Asset;
use crate::model::guard::Operation;
use crate::model::misc::{ActivityItem, ActivityKind, ActivityMessageId, IpcErrorId};
use crate::model::project::{Project, ProjectLinkStatus, ProjectLinkVerification};
use crate::model::task::*;
use crate::params;
use crate::paths::Paths;
use crate::time;

/// 交接文档预算（PRD §3.5、§8.8.3：8–16KB）
pub const HANDOFF_SOFT_BYTES: usize = 8 * 1024;
pub const HANDOFF_MAX_BYTES: usize = 16 * 1024;
/// 仅已结束且超过 14 天未更新的交接才会自动归档
pub const ARCHIVE_AFTER_SECS: i64 = 14 * 86_400;

/// CLI `handoff load` 的结构化响应：支持唯一命中、多候选待选与无匹配。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffLoadOutcome {
    pub status: &'static str,
    pub selection_required: bool,
    pub verification_required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<Task>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest_handoff: Option<HandoffRevision>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<TaskCandidate>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub recent_operations: Vec<Operation>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub revisions: Vec<HandoffRevision>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskCandidate {
    pub id: String,
    pub task_key: String,
    pub title: String,
    pub status: TaskStatus,
    pub result_unknown: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub asset_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_executor: Option<crate::model::guard::InvocationSource>,
    pub next_steps: Vec<String>,
    pub updated_at: String,
}

/// 按调用方范围判断任务是否可见（多资源无法拆分时整条隐藏）。
pub fn task_visible(task: &Task, scope: &VisibilityScope, projects: &[Project]) -> bool {
    let Some(allowed) = &scope.allowed_asset_ids else {
        return true;
    };
    if !task.asset_ids.is_empty() {
        return task.asset_ids.iter().all(|id| allowed.contains(id));
    }
    if let Some(pid) = &task.project_id
        && let Some(project) = projects.iter().find(|p| &p.id == pid)
    {
        return scope.project_fully_visible(project);
    }
    false
}

pub fn handoff_revision_visible(
    task: &Task,
    rev: &HandoffRevision,
    scope: &VisibilityScope,
    projects: &[Project],
) -> bool {
    task_visible(task, scope, projects) && scope.allows_all_assets(&rev.asset_ids)
}

fn operation_visible_for_task(op: &Operation, task: &Task, scope: &VisibilityScope) -> bool {
    if let Some(pid) = &task.project_id
        && op.asset_id == format!("project:{pid}")
    {
        return true;
    }
    scope.allows_asset(&op.asset_id)
}

/// 将已更新的 `Task` 连同最新不可变交接修订快照一并持久化（供后台委派状态推进、取消核实与切换共用）。
pub fn persist_task_snapshot(
    paths: Option<&Paths>,
    db: &Db,
    task: &mut Task,
    now_secs: i64,
) -> Result<HandoffRevision> {
    let assets = db.list_assets()?;
    let projects = db.list_projects()?;
    let next_handoff_rev = task.latest_handoff_revision + 1;
    task.latest_handoff_revision = next_handoff_rev;
    let handoff_path = task
        .handoff_path
        .clone()
        .unwrap_or_else(|| format!("handoffs/{}.md", task.task_key));
    task.handoff_path = Some(handoff_path.clone());
    let markdown = render_handoff_markdown(task, next_handoff_rev, &assets, &projects, now_secs);
    let rev_id = crate::new_id("hrev");
    let snapshot_path = format!(
        ".revisions/handoff_{}/rev_{next_handoff_rev:04}_{rev_id}.md",
        task.id
    );
    let now_iso = time::format_rfc3339(now_secs);
    let handoff_rev = HandoffRevision {
        id: rev_id,
        task_id: task.id.clone(),
        revision: next_handoff_rev,
        status: task.status,
        executor: task.current_executor,
        env_id: task.env_id.clone(),
        asset_ids: task.asset_ids.clone(),
        byte_count: markdown.len() as u32,
        markdown: markdown.clone(),
        snapshot_path: snapshot_path.clone(),
        created_at: now_iso,
    };
    if let Some(paths) = paths {
        let tx = db.memory_transaction()?;
        db.upsert_task_with_handoff(task, Some(&handoff_rev))?;
        db.queue_memory_file(&handoff_path, Some(&markdown))?;
        db.queue_memory_file(&snapshot_path, Some(&markdown))?;
        commit_changes(paths, db, tx, now_secs)?;
    } else {
        db.upsert_task_with_handoff(task, Some(&handoff_rev))?;
    }
    Ok(handoff_rev)
}

fn clean_list(items: Vec<String>, max_items: usize, max_chars: usize) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for raw in items.into_iter().take(max_items) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.chars().count() > max_chars || trimmed.contains('\0') {
            return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
        }
        security_check(trimmed)?;
        out.push(trimmed.to_string());
    }
    Ok(out)
}

fn check_delivery_step(step: &TaskDeliveryStep) -> Result<()> {
    if let Some(s) = &step.summary {
        security_check(s)?;
    }
    if let Some(e) = &step.evidence {
        security_check(e)?;
    }
    Ok(())
}

fn check_delivery(checks: &TaskDeliveryChecks) -> Result<()> {
    check_delivery_step(&checks.code_change)?;
    check_delivery_step(&checks.test_build)?;
    check_delivery_step(&checks.commit_push)?;
    check_delivery_step(&checks.deploy)?;
    check_delivery_step(&checks.online_verify)?;
    Ok(())
}

fn delivery_resolved(old: &TaskDeliveryChecks, new: &TaskDeliveryChecks) -> bool {
    [
        (&old.code_change, &new.code_change),
        (&old.test_build, &new.test_build),
        (&old.commit_push, &new.commit_push),
        (&old.deploy, &new.deploy),
        (&old.online_verify, &new.online_verify),
    ]
    .iter()
    .all(|(before, after)| {
        after.status != DeliveryStepStatus::Unknown
            && (before.status != DeliveryStepStatus::Unknown
                || matches!(after.status, DeliveryStepStatus::Passed | DeliveryStepStatus::Failed)
                    && [after.evidence.as_deref(), after.summary.as_deref()]
                        .into_iter()
                        .flatten()
                        .any(|value| !value.trim().is_empty()))
    })
}

fn delivery_word(s: DeliveryStepStatus) -> &'static str {
    match s {
        DeliveryStepStatus::NotStarted => "not-started",
        DeliveryStepStatus::InProgress => "in-progress",
        DeliveryStepStatus::Passed => "passed",
        DeliveryStepStatus::Failed => "failed",
        DeliveryStepStatus::Unknown => "unknown",
        DeliveryStepStatus::Skipped => "skipped",
    }
}

/// 渲染受控预算（≤ 16KB，目标 8–16KB）的交接 Markdown，优先保留目标、用户约定、未知警示与下一步。
pub fn render_handoff_markdown(
    task: &Task,
    revision: u64,
    assets: &[Asset],
    projects: &[Project],
    now_secs: i64,
) -> String {
    let project_name = task
        .project_id
        .as_deref()
        .and_then(|pid| projects.iter().find(|p| p.id == pid))
        .map(|p| format!("{} (`{}`)", p.name, p.id))
        .unwrap_or_else(|| "none".into());
    let resource_labels: Vec<String> = task
        .asset_ids
        .iter()
        .map(|id| {
            assets
                .iter()
                .find(|a| a.id() == id)
                .map(|a| format!("{} (`{}`)", a.name(), a.id()))
                .unwrap_or_else(|| format!("`{id}`"))
        })
        .collect();
    let executor_label = task
        .current_executor
        .as_ref()
        .and_then(|c| c.agent)
        .map(|a| {
            serde_json::to_value(a)
                .ok()
                .and_then(|v| v.as_str().map(String::from))
                .unwrap_or_else(|| "unknown".into())
        })
        .unwrap_or_else(|| "unknown".into());

    let render_with_limits = |list_limit: usize, item_chars: usize| -> String {
        let mut s = String::new();
        s.push_str(&format!(
            "---\ntaskId: {}\ntaskKey: {}\nrevision: {}\nstatus: {}\nresultUnknown: {}\nupdatedAt: {}\n---\n\n",
            task.id,
            task.task_key,
            revision,
            task.status.as_str(),
            task.result_unknown,
            time::format_rfc3339(now_secs)
        ));
        s.push_str(&format!("# Handoff: {}\n\n", task.title));
        s.push_str(&format!("- **Project**: {project_name}\n"));
        s.push_str(&format!(
            "- **Authorized resources**: {}\n",
            if resource_labels.is_empty() {
                "none".into()
            } else {
                resource_labels.join(", ")
            }
        ));
        s.push_str(&format!(
            "- **Current executor**: {} ({})\n",
            executor_label, task.device_label
        ));
        s.push_str(&format!("- **Status**: `{}`\n\n", task.status.as_str()));

        if task.result_unknown || task.status == TaskStatus::NeedsVerification {
            s.push_str("> **WARNING (Verification Required)**: The previous execution outcome is unknown. Run read-only checks to verify actual live state before making changes or replaying any command.\n\n");
        }

        s.push_str("## Goal\n");
        s.push_str(&truncate_chars(&task.goal, item_chars * 2));
        s.push_str("\n\n");

        if !task.user_conventions.is_empty() {
            s.push_str("## User conventions (must preserve)\n");
            for item in &task.user_conventions {
                s.push_str(&format!("- {}\n", truncate_chars(item, item_chars)));
            }
            s.push('\n');
        }

        if let Some(outcome) = &task.last_real_outcome {
            s.push_str("## Last real outcome\n");
            s.push_str(&truncate_chars(outcome, item_chars * 2));
            s.push_str("\n\n");
        }

        if !task.open_questions.is_empty() {
            s.push_str("## Pending verification / open questions\n");
            for item in task.open_questions.iter().take(list_limit) {
                s.push_str(&format!("- {}\n", truncate_chars(item, item_chars)));
            }
            s.push('\n');
        }

        if !task.next_steps.is_empty() {
            s.push_str("## Next steps\n");
            for item in task.next_steps.iter().take(list_limit) {
                s.push_str(&format!("- {}\n", truncate_chars(item, item_chars)));
            }
            s.push('\n');
        }

        s.push_str("## Delivery stages\n");
        for (label, step) in [
            ("Code change", &task.delivery.code_change),
            ("Test & build", &task.delivery.test_build),
            ("Commit & push", &task.delivery.commit_push),
            ("Deploy", &task.delivery.deploy),
            ("Online verification", &task.delivery.online_verify),
        ] {
            let note = step
                .summary
                .as_deref()
                .or(step.evidence.as_deref())
                .map(|t| format!(" — {}", truncate_chars(t, item_chars)))
                .unwrap_or_default();
            s.push_str(&format!("- {label}: `{}`{note}\n", delivery_word(step.status)));
        }
        s.push('\n');

        let append_section = |out: &mut String, heading: &str, items: &[String]| {
            if items.is_empty() {
                return;
            }
            out.push_str(&format!("## {heading}\n"));
            for item in items.iter().take(list_limit) {
                out.push_str(&format!("- {}\n", truncate_chars(item, item_chars)));
            }
            out.push('\n');
        };
        append_section(&mut s, "Verified results", &task.verified_results);
        append_section(&mut s, "Changes made", &task.changes_summary);
        append_section(&mut s, "Decisions", &task.decisions);
        append_section(&mut s, "Excluded / ruled out", &task.excluded_items);

        if !task.runs.is_empty() {
            s.push_str("## Execution trail\n");
            for run in task.runs.iter().rev().take(list_limit) {
                let who = run
                    .executor
                    .as_ref()
                    .and_then(|e| e.agent)
                    .and_then(|a| serde_json::to_value(a).ok())
                    .and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_else(|| {
                        if run.channel == TaskChannel::Desktop {
                            "user"
                        } else {
                            "unknown"
                        }
                        .into()
                    });
                let summary = run
                    .summary
                    .as_deref()
                    .map(|t| format!(" — {}", truncate_chars(t, item_chars)))
                    .unwrap_or_default();
                s.push_str(&format!(
                    "- `{}` ({}, {}, {}){summary}\n",
                    run.id,
                    who,
                    run.status.as_str(),
                    run.started_at
                ));
            }
            s.push('\n');
        }
        s
    };

    for (list_limit, item_chars) in [(32, 400), (16, 240), (8, 160), (4, 96)] {
        let candidate = render_with_limits(list_limit, item_chars);
        if candidate.len() <= HANDOFF_MAX_BYTES {
            return candidate;
        }
    }
    let mut hard = render_with_limits(3, 64);
    if hard.len() > HANDOFF_MAX_BYTES {
        let mut end = HANDOFF_MAX_BYTES.saturating_sub(64);
        while end > 0 && !hard.is_char_boundary(end) {
            end -= 1;
        }
        hard.truncate(end);
        hard.push_str("\n\n> [Trimmed to stay within 16 KiB handoff budget]\n");
    }
    hard
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() > max_chars {
        format!("{}…", s.chars().take(max_chars.saturating_sub(1)).collect::<String>())
    } else {
        s.to_string()
    }
}

fn unique_task_key(db: &Db, title: &str, id: &str) -> Result<String> {
    let base = sanitize_slug(title, "task");
    let short = id
        .chars()
        .rev()
        .take(6)
        .collect::<String>()
        .chars()
        .rev()
        .collect::<String>()
        .to_ascii_lowercase();
    let candidate = format!("{base}-{short}");
    let existing = db.list_tasks()?;
    if !existing.iter().any(|t| t.task_key == candidate) {
        return Ok(candidate);
    }
    Ok(sanitize_slug(id, "task"))
}

/// 创建或更新持久化任务并写入不可变交接修订（免重编译 Skill）。
pub fn save_task(
    paths: &Paths,
    db: &Db,
    input: TaskInput,
    scope_guard: &VisibilityScope,
    now_secs: i64,
) -> Result<(Task, HandoffRevision)> {
    let (task, handoff, _) = save_task_with_activity(paths, db, input, scope_guard, now_secs)?;
    Ok((task, handoff))
}

pub fn save_task_with_activity(
    paths: &Paths,
    db: &Db,
    input: TaskInput,
    scope_guard: &VisibilityScope,
    now_secs: i64,
) -> Result<(Task, HandoffRevision, Option<ActivityItem>)> {
    persist_task(paths, db, input, scope_guard, now_secs, ActivityMessageId::TaskSaved)
}

fn persist_task(
    paths: &Paths,
    db: &Db,
    input: TaskInput,
    scope_guard: &VisibilityScope,
    now_secs: i64,
    message_id: ActivityMessageId,
) -> Result<(Task, HandoffRevision, Option<ActivityItem>)> {
    let tx = db.memory_transaction()?;
    let key = request_key(input.idempotency_key.as_deref())?;
    // Look up all successful requests before checking the now stale revision of a retry.
    if let Some(idem) = key
        && let Some(existing) = db.get_task_by_idempotency_key(idem)?
    {
        let projects = db.list_projects()?;
        if !task_visible(&existing, scope_guard, &projects) || input.id.as_ref().is_some_and(|id| id != &existing.id) {
            return Err(AppError::ipc(IpcErrorId::ScopeDenied));
        }
        let latest = db
            .list_handoff_revisions(&existing.id)?
            .into_iter()
            .next()
            .ok_or_else(|| AppError::ipc(IpcErrorId::NotFound))?;
        tx.commit()?;
        retry_pending_sync(paths, db, now_secs);
        return Ok((existing, latest, None));
    }

    let assets = db.list_assets()?;
    let projects = db.list_projects()?;

    let existing = input.id.as_deref().map(|id| db.require_task(id)).transpose()?;
    if let Some(old) = &existing {
        if !task_visible(old, scope_guard, &projects) {
            return Err(AppError::ipc(IpcErrorId::ScopeDenied));
        }
        if let Some(expected) = input.expected_revision
            && old.revision != expected
        {
            return Err(AppError::ipc_with(
                IpcErrorId::TaskStale,
                params! {"revision" => old.revision as i64},
            ));
        }
    }

    let title = input.title.trim();
    if title.is_empty() || title.chars().count() > 160 || title.chars().any(char::is_control) {
        return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
    }
    let goal = input
        .goal
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| existing.as_ref().map(|task| task.goal.as_str()))
        .unwrap_or(title);
    if goal.chars().count() > 2000 || goal.contains('\0') {
        return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
    }
    security_check(title)?;
    security_check(goal)?;

    if let Some(outcome) = &input.last_real_outcome {
        security_check(outcome)?;
    }
    if let Some(summary) = &input.run_summary {
        security_check(summary)?;
    }
    if let Some(delivery) = &input.delivery {
        check_delivery(delivery)?;
    }

    let verified_results = clean_list(input.verified_results, 40, 500)?;
    let excluded_items = clean_list(input.excluded_items, 40, 500)?;
    let decisions = clean_list(input.decisions, 40, 500)?;
    let changes_summary = clean_list(input.changes_summary, 40, 500)?;
    let open_questions = clean_list(input.open_questions, 40, 500)?;
    let user_conventions = clean_list(input.user_conventions, 40, 500)?;
    let next_steps = clean_list(input.next_steps, 40, 500)?;

    let old_project = existing.as_ref().and_then(|task| task.project_id.as_deref());
    // Explicit empty selection detaches. A removed project must not strand an earlier task.
    let project_id = input
        .project_id
        .as_deref()
        .or(old_project)
        .filter(|id| !id.is_empty())
        .filter(|id| Some(*id) != old_project || projects.iter().any(|project| project.id == *id))
        .map(str::to_owned);
    if let Some(pid) = &project_id {
        let project = projects
            .iter()
            .find(|p| &p.id == pid)
            .ok_or_else(|| AppError::ipc_with(IpcErrorId::NotFound, params! {"id" => pid.clone()}))?;
        if !scope_guard.project_visible(project) {
            return Err(AppError::ipc(IpcErrorId::ScopeDenied));
        }
    }

    let mut asset_ids_set: BTreeSet<String> = if !input.asset_ids.is_empty() {
        input.asset_ids.into_iter().filter(|s| !s.trim().is_empty()).collect()
    } else if let Some(old) = &existing {
        old.asset_ids.iter().cloned().collect()
    } else if let Some(pid) = &project_id {
        projects
            .iter()
            .find(|p| &p.id == pid)
            .map(|p| {
                p.links
                    .iter()
                    .filter(|l| {
                        l.status == ProjectLinkStatus::Confirmed
                            && l.verification == ProjectLinkVerification::Valid
                            && scope_guard.allows_asset(&l.asset_id)
                    })
                    .map(|l| l.asset_id.clone())
                    .collect()
            })
            .unwrap_or_default()
    } else {
        BTreeSet::new()
    };
    // 校验所有引用的资源均在当前范围授权内
    for aid in &asset_ids_set {
        // Keep historical resource IDs as visibility constraints even after deletion.
        if !assets.iter().any(|a| a.id() == aid) && !existing.as_ref().is_some_and(|task| task.asset_ids.contains(aid))
        {
            return Err(AppError::ipc_with(IpcErrorId::NotFound, params! {"id" => aid.clone()}));
        }
        if !scope_guard.allows_asset(aid) {
            return Err(AppError::ipc(IpcErrorId::ScopeDenied));
        }
    }
    if asset_ids_set.is_empty()
        && let Some(allowed) = &scope_guard.allowed_asset_ids
    {
        let explicit_project_ok = project_id
            .as_deref()
            .is_some_and(|pid| scope_guard.allows_explicit_project(pid));
        if !explicit_project_ok {
            if allowed.len() != 1 || project_id.is_some() {
                return Err(AppError::ipc(IpcErrorId::TaskScopeRequired));
            }
            asset_ids_set.extend(allowed.iter().cloned());
        }
    }
    if let Some(old) = &existing {
        // A narrower update must not expose earlier results for other resources.
        asset_ids_set.extend(old.asset_ids.iter().cloned());
    }
    let asset_ids: Vec<String> = asset_ids_set.into_iter().collect();

    let now_iso = time::format_rfc3339(now_secs);
    let was_unknown = existing.as_ref().is_some_and(|task| task.result_unknown);
    let verifying = was_unknown && input.result_unknown == Some(false);
    let result_unknown = input.status == Some(TaskStatus::NeedsVerification)
        || input.delivery.as_ref().is_some_and(TaskDeliveryChecks::has_unknown)
        || input.result_unknown.unwrap_or(was_unknown);
    if verifying {
        let old = existing.as_ref().expect("previous unknown result");
        let outcome = input.last_real_outcome.as_deref().unwrap_or_default().trim();
        if result_unknown
            || outcome.is_empty()
            || Some(outcome) == old.last_real_outcome.as_deref()
            || input.run_summary.as_deref().is_none_or(|text| text.trim().is_empty())
            || !delivery_resolved(&old.delivery, input.delivery.as_ref().unwrap_or(&old.delivery))
        {
            return Err(AppError::ipc(IpcErrorId::TaskEvidenceRequired));
        }
    }
    if result_unknown && input.status == Some(TaskStatus::Completed) {
        return Err(AppError::ipc(IpcErrorId::TaskEvidenceRequired));
    }
    let status = match input.status {
        Some(status @ (TaskStatus::Cancelled | TaskStatus::Failed)) => status,
        _ if result_unknown => TaskStatus::NeedsVerification,
        Some(status) => status,
        None if verifying => TaskStatus::InProgress,
        None => existing
            .as_ref()
            .map(|task| task.status)
            .unwrap_or(TaskStatus::InProgress),
    };

    let id = existing
        .as_ref()
        .map(|t| t.id.clone())
        .unwrap_or_else(|| crate::new_id("tsk"));
    let task_key = existing
        .as_ref()
        .map(|t| t.task_key.clone())
        .unwrap_or_else(|| unique_task_key(db, title, &id).unwrap_or_else(|_| sanitize_slug(&id, "task")));

    let device_label = input
        .device_label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .or_else(|| existing.as_ref().map(|t| t.device_label.clone()))
        .unwrap_or_else(|| "本机".into());
    let env_id = input
        .env_id
        .or_else(|| existing.as_ref().and_then(|t| t.env_id.clone()));

    let initiator = existing.as_ref().and_then(|t| t.initiator).or(input.executor);
    let current_executor = input
        .executor
        .or_else(|| existing.as_ref().and_then(|t| t.current_executor));

    // 保留已有用户约定并与新传入去重合并（用户约定不丢失）
    let mut merged_conventions = existing
        .as_ref()
        .map(|t| t.user_conventions.clone())
        .unwrap_or_default();
    for c in user_conventions {
        if !merged_conventions.iter().any(|x| x.eq_ignore_ascii_case(&c)) {
            merged_conventions.push(c);
        }
    }

    let mut merged_ops: Vec<String> = existing.as_ref().map(|t| t.operation_ids.clone()).unwrap_or_default();
    let mut run_ops = Vec::new();
    for op_id in input.operation_ids {
        if !op_id.trim().is_empty() && !merged_ops.contains(&op_id) {
            run_ops.push(op_id.clone());
            merged_ops.push(op_id);
        }
    }

    let mut runs = existing.as_ref().map(|t| t.runs.clone()).unwrap_or_default();
    let channel = input.channel.unwrap_or(TaskChannel::LocalCli);
    let manual = channel == TaskChannel::Desktop && input.executor.is_none();
    let executor_changed = existing
        .as_ref()
        .is_some_and(|old| input.executor.is_some() && old.current_executor != input.executor);
    let should_append_run = runs.is_empty()
        || executor_changed
        || input.run_summary.is_some()
        || runs.last().is_some_and(|run| run.channel != channel);
    if should_append_run {
        if let Some(prev) = runs.last_mut()
            && prev.finished_at.is_none()
            && (executor_changed || prev.channel != channel)
        {
            prev.finished_at = Some(now_iso.clone());
        }
        runs.push(TaskRun {
            id: crate::new_id("run"),
            task_id: id.clone(),
            idempotency_key: key.map(str::to_owned),
            initiator,
            executor: if manual { None } else { current_executor },
            execution_mode: existing.as_ref().and_then(|t| t.execution_mode),
            executor_id: existing.as_ref().and_then(|t| t.executor_id.clone()),
            client_id: existing.as_ref().and_then(|t| t.client_id.clone()),
            external_run_ref: None,
            device_label: device_label.clone(),
            env_id: env_id.clone(),
            channel,
            status,
            summary: input
                .run_summary
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            operation_ids: run_ops,
            started_at: now_iso.clone(),
            finished_at: status.is_ended().then(|| now_iso.clone()),
        });
    } else if let Some(last) = runs.last_mut() {
        last.status = status;
        last.operation_ids.extend(run_ops);
        if status.is_ended() && last.finished_at.is_none() {
            last.finished_at = Some(now_iso.clone());
        }
    }

    let next_rev = existing.as_ref().map(|t| t.revision + 1).unwrap_or(1);
    let next_handoff_rev = existing.as_ref().map(|t| t.latest_handoff_revision + 1).unwrap_or(1);
    let handoff_path = format!("handoffs/{task_key}.md");

    // 若之前已归档而如今被重新激活，先清理旧归档文件
    if existing.as_ref().is_some_and(|t| t.handoff_archived) {
        db.queue_memory_file(&format!("handoffs/archive/{task_key}.md"), None)?;
    }

    let ended_at = if status.is_ended() {
        existing
            .as_ref()
            .and_then(|t| t.ended_at.clone())
            .or_else(|| Some(now_iso.clone()))
    } else {
        None
    };

    let task = Task {
        id: id.clone(),
        task_key: task_key.clone(),
        title: title.to_string(),
        goal: goal.to_string(),
        project_id,
        asset_ids: asset_ids.clone(),
        status,
        initiator,
        current_executor,
        execution_mode: existing.as_ref().and_then(|t| t.execution_mode),
        executor_id: existing.as_ref().and_then(|t| t.executor_id.clone()),
        client_id: existing.as_ref().and_then(|t| t.client_id.clone()),
        workspace_id: existing.as_ref().and_then(|t| t.workspace_id.clone()),
        grant_revision: existing.as_ref().and_then(|t| t.grant_revision),
        return_scope: existing.as_ref().and_then(|t| t.return_scope),
        read_only_phase: existing.as_ref().is_some_and(|t| t.read_only_phase),
        device_label,
        env_id: env_id.clone(),
        revision: next_rev,
        idempotency_key: existing
            .as_ref()
            .map_or_else(|| key.map(str::to_owned), |task| task.idempotency_key.clone()),
        verified_results: if verified_results.is_empty() {
            existing
                .as_ref()
                .map(|t| t.verified_results.clone())
                .unwrap_or_default()
        } else {
            verified_results
        },
        excluded_items: if excluded_items.is_empty() {
            existing.as_ref().map(|t| t.excluded_items.clone()).unwrap_or_default()
        } else {
            excluded_items
        },
        decisions: if decisions.is_empty() {
            existing.as_ref().map(|t| t.decisions.clone()).unwrap_or_default()
        } else {
            decisions
        },
        changes_summary: if changes_summary.is_empty() {
            existing.as_ref().map(|t| t.changes_summary.clone()).unwrap_or_default()
        } else {
            changes_summary
        },
        last_real_outcome: input
            .last_real_outcome
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| existing.as_ref().and_then(|t| t.last_real_outcome.clone())),
        result_unknown,
        open_questions: if open_questions.is_empty() && !verifying {
            existing.as_ref().map(|t| t.open_questions.clone()).unwrap_or_default()
        } else {
            open_questions
        },
        user_conventions: merged_conventions,
        next_steps: if next_steps.is_empty() {
            existing.as_ref().map(|t| t.next_steps.clone()).unwrap_or_default()
        } else {
            next_steps
        },
        operation_ids: merged_ops,
        delivery: input
            .delivery
            .or_else(|| existing.as_ref().map(|t| t.delivery.clone()))
            .unwrap_or_default(),
        workspace_diffs: existing
            .as_ref()
            .map(|t| t.workspace_diffs.clone())
            .unwrap_or_default(),
        runs,
        latest_handoff_revision: next_handoff_rev,
        handoff_archived: false,
        handoff_path: Some(handoff_path.clone()),
        created_at: existing
            .as_ref()
            .map(|t| t.created_at.clone())
            .unwrap_or_else(|| now_iso.clone()),
        updated_at: now_iso.clone(),
        ended_at,
    };

    let markdown = render_handoff_markdown(&task, next_handoff_rev, &assets, &projects, now_secs);
    let rev_id = crate::new_id("hrev");
    let snapshot_path = format!(".revisions/handoff_{id}/rev_{next_handoff_rev:04}_{rev_id}.md");
    let handoff_rev = HandoffRevision {
        id: rev_id,
        task_id: id,
        revision: next_handoff_rev,
        status: task.status,
        executor: current_executor,
        env_id,
        asset_ids,
        byte_count: markdown.len() as u32,
        markdown: markdown.clone(),
        snapshot_path: snapshot_path.clone(),
        created_at: now_iso,
    };

    db.upsert_task_with_handoff(&task, Some(&handoff_rev))?;
    if let Some(key) = key {
        db.record_task_request(key, &task.id)?;
    }
    db.queue_memory_file(&handoff_path, Some(&markdown))?;
    db.queue_memory_file(&snapshot_path, Some(&markdown))?;
    let activity = ActivityItem {
        id: crate::new_id("act"),
        at: task.updated_at.clone(),
        kind: ActivityKind::Task,
        asset_id: task.asset_ids.first().cloned(),
        message_id,
        params: Some(params! {
            "title" => task.title.clone(),
            "status" => task.status.as_str(),
            "revision" => task.revision as i64
        }),
        duration_ms: None,
        detail: None,
        ok: true,
    };
    db.add_activity(&activity)?;
    commit_changes(paths, db, tx, now_secs)?;
    Ok((task, handoff_rev, Some(activity)))
}

/// 桌面端快捷更新任务状态（核实结果、切换执行者、标记完成、取消等），生成新交接修订。
pub fn update_task_status(paths: &Paths, db: &Db, req: TaskStatusUpdateRequest, now_secs: i64) -> Result<Task> {
    update_task_status_with_activity(paths, db, req, now_secs).map(|(task, _)| task)
}

pub fn update_task_status_with_activity(
    paths: &Paths,
    db: &Db,
    req: TaskStatusUpdateRequest,
    now_secs: i64,
) -> Result<(Task, Option<ActivityItem>)> {
    let existing = db.require_task(&req.id)?;
    let input = TaskInput {
        id: Some(existing.id.clone()),
        expected_revision: Some(req.expected_revision.unwrap_or(existing.revision)),
        idempotency_key: None,
        title: existing.title.clone(),
        goal: Some(existing.goal.clone()),
        project_id: existing.project_id.clone(),
        asset_ids: existing.asset_ids.clone(),
        status: Some(req.status),
        device_label: Some(existing.device_label.clone()),
        env_id: existing.env_id.clone(),
        verified_results: existing.verified_results.clone(),
        excluded_items: existing.excluded_items.clone(),
        decisions: existing.decisions.clone(),
        changes_summary: existing.changes_summary.clone(),
        last_real_outcome: req.last_real_outcome.or(existing.last_real_outcome.clone()),
        result_unknown: req.result_unknown,
        open_questions: if req.result_unknown == Some(false) {
            Vec::new()
        } else {
            existing.open_questions.clone()
        },
        user_conventions: existing.user_conventions.clone(),
        next_steps: req.next_steps.unwrap_or_else(|| existing.next_steps.clone()),
        operation_ids: existing.operation_ids.clone(),
        delivery: req.delivery.or(Some(existing.delivery.clone())),
        run_summary: req.run_summary,
        executor: req.executor,
        channel: Some(TaskChannel::Desktop),
    };
    let (task, _, activity) = persist_task(
        paths,
        db,
        input,
        &VisibilityScope::desktop(),
        now_secs,
        ActivityMessageId::TaskStatusUpdated,
    )?;
    Ok((task, activity))
}

/// 删除任务及其当前交接文件。
pub fn delete_task(paths: &Paths, db: &Db, id: &str, now_secs: i64) -> Result<()> {
    let tx = db.memory_transaction()?;
    let task = db.require_task(id)?;
    if let Some(rel) = &task.handoff_path {
        db.queue_memory_file(rel, None)?;
    }
    db.delete_task(id)?;
    commit_changes(paths, db, tx, now_secs)?;
    Ok(())
}

/// 按项目、资源和未完成状态查询可见任务列表（未完成任务优先，再按更新时间倒序）。
pub fn list_tasks(db: &Db, scope: &VisibilityScope, query: &TaskQuery) -> Result<Vec<Task>> {
    let projects = db.list_projects()?;
    let include_ended = query.include_ended.unwrap_or(false);
    let include_archived = query.include_archived.unwrap_or(false);
    let mut list: Vec<Task> = db
        .list_tasks()?
        .into_iter()
        .filter(|t| task_visible(t, scope, &projects))
        .filter(|t| include_ended || !t.status.is_ended())
        .filter(|t| include_archived || !t.handoff_archived)
        .filter(|t| {
            query
                .project_id
                .as_deref()
                .is_none_or(|pid| t.project_id.as_deref() == Some(pid))
        })
        .filter(|t| {
            query
                .asset_id
                .as_deref()
                .is_none_or(|aid| t.asset_ids.iter().any(|x| x == aid))
        })
        .collect();
    list.sort_by(|a, b| {
        a.status
            .is_ended()
            .cmp(&b.status.is_ended())
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(list)
}

/// 读取桌面端任务详情（含交接历史、关联操作与相关记忆）。
pub fn get_task_detail(db: &Db, scope: &VisibilityScope, id: &str) -> Result<TaskDetail> {
    let assets = db.list_assets()?;
    let projects = db.list_projects()?;
    let task = db.require_task(id)?;
    if !task_visible(&task, scope, &projects) {
        return Err(AppError::ipc(IpcErrorId::ScopeDenied));
    }
    let handoff_revisions = db
        .list_handoff_revisions(id)?
        .into_iter()
        .filter(|rev| handoff_revision_visible(&task, rev, scope, &projects))
        .collect();
    let operations = db
        .task_operations(&task)?
        .into_iter()
        .filter(|op| operation_visible_for_task(op, &task, scope))
        .collect();
    let related_memory = db
        .list_memory_entries()?
        .into_iter()
        .filter(|e| scope.entry_visible(e, &assets, &projects))
        .filter(|e| {
            e.task_id.as_deref() == Some(id)
                || (task.project_id.is_some() && e.project_id == task.project_id)
                || e.asset_id.as_ref().is_some_and(|aid| task.asset_ids.contains(aid))
        })
        .take(20)
        .collect();
    Ok(TaskDetail {
        task,
        handoff_revisions,
        operations,
        related_memory,
    })
}

/// CLI `handoff load`：
/// - 指定 `--task` 时按范围核对并加载；
/// - 未指定 `--task` 且匹配多个未完成任务时，返回 `ambiguous` + `selectionRequired: true`，绝不替用户猜；
/// - 上次结果未知时标 `verificationRequired: true`，并附带近期可见操作用于断线恢复。
pub fn load_handoff(
    db: &Db,
    scope: &VisibilityScope,
    task_id: Option<&str>,
    project_id: Option<&str>,
    asset_id: Option<&str>,
    include_revisions: bool,
) -> Result<HandoffLoadOutcome> {
    let projects = db.list_projects()?;
    let target = if let Some(id) = task_id {
        let task = db.require_task(id)?;
        if !task_visible(&task, scope, &projects) {
            return Err(AppError::ipc(IpcErrorId::ScopeDenied));
        }
        task
    } else {
        let matches = list_tasks(
            db,
            scope,
            &TaskQuery {
                project_id: project_id.map(String::from),
                asset_id: asset_id.map(String::from),
                include_ended: Some(false),
                include_archived: Some(false),
            },
        )?;
        if matches.is_empty() {
            return Ok(HandoffLoadOutcome {
                status: "none",
                selection_required: false,
                verification_required: false,
                warning: None,
                task: None,
                latest_handoff: None,
                candidates: Vec::new(),
                recent_operations: Vec::new(),
                revisions: Vec::new(),
            });
        }
        if matches.len() > 1 {
            let candidates = matches
                .into_iter()
                .map(|t| TaskCandidate {
                    id: t.id,
                    task_key: t.task_key,
                    title: t.title,
                    status: t.status,
                    result_unknown: t.result_unknown,
                    project_id: t.project_id,
                    asset_ids: t.asset_ids,
                    current_executor: t.current_executor,
                    next_steps: t.next_steps,
                    updated_at: t.updated_at,
                })
                .collect();
            return Ok(HandoffLoadOutcome {
                status: "ambiguous",
                selection_required: true,
                verification_required: false,
                warning: Some(
                    "Multiple unfinished tasks match this scope. Ask the user to select a task ID before continuing."
                        .into(),
                ),
                task: None,
                latest_handoff: None,
                candidates,
                recent_operations: Vec::new(),
                revisions: Vec::new(),
            });
        }
        matches.into_iter().next().expect("exactly one")
    };

    let all_revs: Vec<HandoffRevision> = db
        .list_handoff_revisions(&target.id)?
        .into_iter()
        .filter(|rev| handoff_revision_visible(&target, rev, scope, &projects))
        .collect();
    let latest_handoff = all_revs.first().cloned();
    let recent_operations = db
        .task_operations(&target)?
        .into_iter()
        .filter(|op| operation_visible_for_task(op, &target, scope))
        .collect();
    let verification_required = target.result_unknown || target.status == TaskStatus::NeedsVerification;
    let warning = verification_required.then(|| {
        "Previous execution outcome is unknown. Verify actual state with read-only queries before modifying resources or replaying actions."
            .into()
    });

    Ok(HandoffLoadOutcome {
        status: "loaded",
        selection_required: false,
        verification_required,
        warning,
        task: Some(target),
        latest_handoff,
        candidates: Vec::new(),
        recent_operations,
        revisions: if include_revisions { all_revs } else { Vec::new() },
    })
}

/// 仅归档已结束且超过 14 天未更新的交接（PRD §8.8.3、P11c 第 1 条）。
/// 未结束的任务哪怕超过 14 天也绝不归档。
pub(super) fn archive_expired_ended_handoffs(db: &Db, now_secs: i64) -> Result<u32> {
    let mut archived_count = 0u32;
    let tasks = db.list_tasks()?;
    for mut task in tasks {
        if task.handoff_archived || !task.status.is_ended() {
            continue;
        }
        let Some(updated_secs) = time::parse_rfc3339(&task.updated_at) else {
            continue;
        };
        if now_secs - updated_secs <= ARCHIVE_AFTER_SECS {
            continue;
        }
        let active_rel = format!("handoffs/{}.md", task.task_key);
        let archive_rel = format!("handoffs/archive/{}.md", task.task_key);
        if let Some(latest) = db.list_handoff_revisions(&task.id)?.into_iter().next() {
            db.queue_memory_file(&archive_rel, Some(&latest.markdown))?;
        }
        db.queue_memory_file(&active_rel, None)?;
        task.revision += 1;
        task.handoff_archived = true;
        task.handoff_path = Some(archive_rel);
        db.upsert_task_with_handoff(&task, None)?;
        archived_count += 1;
    }
    Ok(archived_count)
}
