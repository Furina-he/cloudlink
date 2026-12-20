//! P12a–c 远程 MCP 工具集与动态授权裁剪（PRD §8.8.2、§8.8.4、§8.8.6–7）。
//! - `tools/list` 按当前客户端的实际授权与 `delegate_only` 限制动态生成：
//!   无直接工作区权限或仅允许委派时隐藏 `ws_*` 工具；调用时同样独立重验。
//! - 所有受管基础设施命令复用 `cloudlink_core::execution::decide` 与 `guard-rules`。
//! - 每次需要确认的变更或高危操作必须经 `RemoteLaunchPermit` 核验单次许可，绝不采信模型自报或明文 confirm_token。
//! - 30 秒巡检读缓存按 `(client_id, grant_revision, asset_count)` 隔离。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::db::Db;
use crate::delegation::{
    DelegationManager, ExecutionDecisionContext, resolve_execution, sanitize_task_for_return_scope,
};
use crate::execution::{Decision, decide};
use crate::memory::{self, VisibilityScope, tasks};
use crate::model::asset::{Asset, Mode};
use crate::model::delegation::{
    CancelTaskRunRequest, DelegateTaskRequest, ExecutionModeChoice, ExecutionPreference,
    ProjectExecutionPreference, SwitchTaskExecutorRequest,
};
use crate::model::delivery::AgentBrand;
use crate::model::env::EnvId;
use crate::model::execution::ExecutionState;
use crate::model::guard::{
    GuardReasonId, InvocationProvenance, InvocationSource, Operation, OperationDecision,
    OperationQuery, OperationSource,
};
use crate::model::memory::{
    MemoryEntry, MemoryEntryInput, MemoryKind, MemoryLinkInput, MemoryNodeKind, MemoryScope, MemorySearchQuery,
};
use crate::model::misc::IpcErrorId;
use crate::model::project::{Project, ProjectLinkStatus, ProjectWorkspace};
use crate::model::remote::{RemoteClient, RemoteClientPreset, RemoteProjectGrant, RemoteReturnScope};
use crate::model::task::{Task, TaskChannel, TaskFileDiff, TaskInput, TaskQuery};
use crate::paths::Paths;
use crate::remote::consent::{RemoteConsentPrompt, RemoteLaunchPermit, SharedConsentVerifier};
use crate::remote::{
    InfraExecRequest, SharedInfraExecutor, hash_secret, sanitize_public_text,
};
use crate::workspace::{self, WorkspaceEditRequest, WorkspaceExecClass};

const OVERVIEW_CACHE_TTL: Duration = Duration::from_secs(30);

/// 30 秒按授权范围隔离的 `infra_overview` 缓存（内部共享 Arc，便于桌面端与运行中服务即时失效）
#[derive(Clone, Default)]
pub struct OverviewCache {
    entries: Arc<Mutex<HashMap<String, (Instant, Value)>>>,
}

impl OverviewCache {
    pub fn get(&self, key: &str) -> Option<Value> {
        let guard = self.entries.lock().ok()?;
        let (at, val) = guard.get(key)?;
        if at.elapsed() < OVERVIEW_CACHE_TTL {
            Some(val.clone())
        } else {
            None
        }
    }

    pub fn insert(&self, key: String, val: Value) {
        if let Ok(mut guard) = self.entries.lock() {
            guard.retain(|_, (at, _)| at.elapsed() < OVERVIEW_CACHE_TTL);
            guard.insert(key, (Instant::now(), val));
        }
    }

    pub fn clear(&self) {
        if let Ok(mut guard) = self.entries.lock() {
            guard.clear();
        }
    }
}

/// Hub 反向挂载通道抽象：桌面在线时由 Hub 透传需要访问本机工作区、本机云 CLI 或本机执行端的调用；
/// 桌面离线时诚实返回 `desktop-offline`（PRD §8.8.5）。
pub trait DesktopPassthrough: Send + Sync {
    fn is_desktop_online(&self) -> bool;
    fn forward_tool_call(
        &self,
        client_id: &str,
        supports_elicitation: bool,
        tool_name: &str,
        arguments: &Value,
    ) -> std::result::Result<Value, String>;
}

pub type SharedDesktopBridge = Arc<dyn DesktopPassthrough>;

pub struct McpToolContext {
    pub paths: Paths,
    pub db: Arc<Mutex<Db>>,
    pub infra_executor: SharedInfraExecutor,
    pub consent_verifier: SharedConsentVerifier,
    pub delegation: Arc<DelegationManager>,
    pub overview_cache: OverviewCache,
    pub desktop_bridge: Option<SharedDesktopBridge>,
}

fn client_caller(client: &RemoteClient) -> InvocationSource {
    let agent = match client.preset {
        RemoteClientPreset::Claude => Some(AgentBrand::ClaudeCode),
        RemoteClientPreset::Cursor => Some(AgentBrand::Cursor),
        RemoteClientPreset::Codex => Some(AgentBrand::Codex),
        RemoteClientPreset::Gemini => Some(AgentBrand::GeminiCli),
        _ => None,
    };
    InvocationSource {
        agent,
        provenance: InvocationProvenance::RemoteClient,
    }
}

fn client_asset_ids(client: &RemoteClient) -> Vec<String> {
    client
        .asset_grants
        .iter()
        .filter(|g| g.has_any())
        .map(|g| g.asset_id.clone())
        .collect()
}

fn client_visibility(client: &RemoteClient) -> VisibilityScope {
    VisibilityScope::restricted_with_projects(
        client_asset_ids(client),
        client
            .project_grants
            .iter()
            .filter(|g| g.has_any())
            .map(|g| g.project_id.clone()),
    )
}

fn client_memory_visibility(client: &RemoteClient) -> VisibilityScope {
    VisibilityScope::restricted_with_projects(
        client_asset_ids(client),
        client
            .project_grants
            .iter()
            .filter(|g| g.allow_memory)
            .map(|g| g.project_id.clone()),
    )
}

fn client_handoff_visibility(client: &RemoteClient) -> VisibilityScope {
    VisibilityScope::restricted_with_projects(
        client_asset_ids(client),
        client
            .project_grants
            .iter()
            .filter(|g| g.allow_handoff)
            .map(|g| g.project_id.clone()),
    )
}

/// 将已记录的审计操作关联回指定持久化任务（幂等去重，重试不重复计入）
fn link_operation_to_task(db: &Db, task_id: Option<&str>, op: &Operation) {
    let Some(tid) = task_id else {
        return;
    };
    let Ok(Some(mut task)) = db.get_task(tid) else {
        return;
    };
    let mut changed = false;
    if !task.operation_ids.contains(&op.id) {
        task.operation_ids.push(op.id.clone());
        changed = true;
    }
    if let Some(last_run) = task.runs.last_mut()
        && !last_run.operation_ids.contains(&op.id)
    {
        last_run.operation_ids.push(op.id.clone());
        changed = true;
    }
    if changed {
        let _ = db.upsert_task(&task);
    }
}

fn project_allows_direct_ws(
    project: &Project,
    grant: &RemoteProjectGrant,
    ws: &ProjectWorkspace,
) -> (bool, bool, bool) {
    if !project.remote_access.enabled
        || project.remote_access.delegate_only
        || grant.delegate_only
        || !ws.remote_access.enabled
        || ws.remote_access.delegate_only
    {
        return (false, false, false);
    }
    let read = project.remote_access.allow_ws_read && grant.allow_ws_read && ws.remote_access.read_files;
    let edit = project.remote_access.allow_ws_edit && grant.allow_ws_edit && ws.remote_access.edit_files;
    let exec = project.remote_access.allow_ws_exec && grant.allow_ws_exec && ws.remote_access.run_commands;
    (read, edit, exec)
}

fn any_workspace_caps(
    client: &RemoteClient,
    projects: &[Project],
) -> (bool, bool, bool) {
    let mut read = false;
    let mut edit = false;
    let mut exec = false;
    for grant in &client.project_grants {
        if let Some(prj) = projects.iter().find(|p| p.id == grant.project_id) {
            for ws in &prj.workspaces {
                let (r, e, x) = project_allows_direct_ws(prj, grant, ws);
                read |= r;
                edit |= e;
                exec |= x;
            }
        }
    }
    (read, edit, exec)
}

fn tool_def(name: &str, description: &str, schema: Value, read_only: bool, destructive: bool) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": schema,
        "annotations": {
            "readOnlyHint": read_only,
            "destructiveHint": destructive,
            "idempotentHint": read_only,
            "openWorldHint": !read_only
        }
    })
}

/// 按当前客户端授权动态生成 `tools/list`：隐藏无权限或仅委派项目下的 `ws_*` 与未授权工具（PRD P12b）
pub fn list_tools_for_client(db: &Db, client: &RemoteClient) -> Vec<Value> {
    let projects = db.list_projects().unwrap_or_default();
    let exec_cfg = db.get_execution_config().unwrap_or_default();
    let paused = crate::delegation::delegation_paused();
    let mut tools = Vec::new();

    // P12a 发现与上下文
    tools.push(tool_def(
        "infra_overview",
        "List resources and projects currently authorized for this client.",
        json!({"type": "object", "properties": {}}),
        true,
        false,
    ));
    tools.push(tool_def(
        "infra_get_asset",
        "Get sanitized details for one authorized server or cloud CLI resource.",
        json!({"type": "object", "properties": {"assetId": {"type": "string"}}, "required": ["assetId"]}),
        true,
        false,
    ));
    tools.push(tool_def(
        "infra_recent_activity",
        "Inspect recent audited operations for authorized resources.",
        json!({"type": "object", "properties": {"assetId": {"type": "string"}, "limit": {"type": "integer"}}}),
        true,
        false,
    ));
    tools.push(tool_def(
        "project_list",
        "List authorized projects and confirmed links.",
        json!({"type": "object", "properties": {}}),
        true,
        false,
    ));
    tools.push(tool_def(
        "project_get",
        "Inspect one authorized project and its authorized links/workspaces.",
        json!({"type": "object", "properties": {"projectId": {"type": "string"}}, "required": ["projectId"]}),
        true,
        false,
    ));

    // P12a / P14b 共享 Wiki 记忆与任务交接（按授权过滤）
    tools.push(tool_def(
        "memory_index",
        "Read the scope-filtered MEMORY.md index for authorized resources and projects.",
        json!({"type": "object", "properties": {"projectId": {"type": "string"}}}),
        true,
        false,
    ));
    tools.push(tool_def(
        "memory_search",
        "Search scope-filtered shared wiki pages and linked neighbors by keywords, project, asset, topic, or node.",
        json!({
            "type": "object",
            "properties": {
                "query": {"type": "string"},
                "scope": {"type": "string", "enum": ["global", "asset", "project"]},
                "projectId": {"type": "string"},
                "assetId": {"type": "string"},
                "topic": {"type": "string"},
                "nodeKind": {"type": "string", "enum": ["project", "asset", "memory"]},
                "nodeId": {"type": "string"},
                "limit": {"type": "integer", "minimum": 1, "maximum": 100}
            }
        }),
        true,
        false,
    ));
    tools.push(tool_def(
        "memory_read",
        "Read scope-filtered shared memory entries together with their authorized links and optional revision history.",
        json!({
            "type": "object",
            "properties": {
                "id": {"type": "string"},
                "projectId": {"type": "string"},
                "assetId": {"type": "string"},
                "topic": {"type": "string"},
                "includeRevisions": {"type": "boolean"}
            }
        }),
        true,
        false,
    ));
    tools.push(tool_def(
        "memory_write",
        "Create or update a shared wiki memory entry (prefer updating existing entries via id + expectedRevision) and explicit links after automatic secret, injection, and scope checks.",
        json!({
            "type": "object",
            "properties": {
                "id": {"type": "string"},
                "expectedRevision": {"type": "integer", "minimum": 1},
                "idempotencyKey": {"type": "string"},
                "scope": {"type": "string", "enum": ["global", "asset", "project"]},
                "assetId": {"type": "string"},
                "assetIds": {"type": "array", "items": {"type": "string"}},
                "projectId": {"type": "string"},
                "topic": {"type": "string"},
                "title": {"type": "string"},
                "content": {"type": "string"},
                "kind": {"type": "string", "enum": ["user-convention", "verified-fact", "experience", "inferred"]},
                "evidence": {"type": "string"},
                "verified": {"type": "boolean"},
                "taskId": {"type": "string"},
                "operationId": {"type": "string"},
                "conflictsWith": {"type": "string"},
                "resolveConflicts": {"type": "boolean"},
                "links": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": {"type": "string"},
                            "expectedRevision": {"type":"integer", "minimum":1},
                            "fromKind": {"type": "string", "enum": ["project", "asset", "memory"]},
                            "fromId": {"type": "string"},
                            "toKind": {"type": "string", "enum": ["project", "asset", "memory"]},
                            "toId": {"type": "string"},
                            "relation": {"type": "string", "enum": ["documents", "depends-on", "deploys-to", "relates-to", "supersedes", "conflicts-with", "derived-from", "troubleshooting"]},
                            "meaning": {"type": "string"},
                            "verification": {"type": "string", "enum": ["verified", "unverified"]},
                            "evidence": {"type": "string"}
                        },
                        "required": ["toKind", "toId", "relation"]
                    }
                },
                "removeLinkIds": {"type": "array", "items": {"type": "string"}}
            },
            "required": ["scope", "title", "content"]
        }),
        false,
        false,
    ));
    tools.push(tool_def(
        "handoff_list",
        "List authorized tasks and handoff statuses.",
        json!({"type": "object", "properties": {"projectId": {"type": "string"}, "assetId": {"type": "string"}, "includeEnded": {"type": "boolean"}}}),
        true,
        false,
    ));
    tools.push(tool_def(
        "handoff_load",
        "Load a task handoff; returns candidates when ambiguous and flags verification when result is unknown.",
        json!({"type": "object", "properties": {"taskId": {"type": "string"}, "projectId": {"type": "string"}, "assetId": {"type": "string"}}}),
        true,
        false,
    ));
    tools.push(tool_def(
        "handoff_save",
        "Save progress and next steps for a persistent task handoff.",
        json!({
            "type": "object",
            "properties": {
                "taskId": {"type": "string"},
                "idempotencyKey": {"type": "string"},
                "title": {"type": "string"},
                "goal": {"type": "string"},
                "projectId": {"type": "string"},
                "assetIds": {"type": "array", "items": {"type": "string"}},
                "verifiedResults": {"type": "array", "items": {"type": "string"}},
                "expectedRevision": {"type": "integer", "minimum": 1},
                "excludedItems": {"type": "array", "items": {"type": "string"}},
                "decisions": {"type": "array", "items": {"type": "string"}},
                "changesSummary": {"type": "array", "items": {"type": "string"}},
                "userConventions": {"type": "array", "items": {"type": "string"}},
                "lastRealOutcome": {"type": "string"},
                "resultUnknown": {"type": "boolean"},
                "userGoal": {
                    "type": "object",
                    "properties": {
                        "status": {"enum": ["not-started", "in-progress", "passed", "failed", "unknown", "skipped"]},
                        "summary": {"type": "string"},
                        "evidence": {"type": "string"}
                    },
                    "required": ["status"]
                },
                "openQuestions": {"type": "array", "items": {"type": "string"}},
                "nextSteps": {"type": "array", "items": {"type": "string"}}
            },
            "required": ["title"]
        }),
        false,
        false,
    ));

    // P12b 基础设施直接执行工具（按授权动态展示）
    let can_query = client.asset_grants.iter().any(|g| g.allow_query);
    let can_change = client.asset_grants.iter().any(|g| g.allow_change);
    let can_danger = client.asset_grants.iter().any(|g| g.allow_dangerous);
    if can_query {
        tools.push(tool_def(
            "monitor_overview",
            "Read-only health overview of authorized servers and endpoints (source, observed time, coverage, anomalies, and confirmed cloud links).",
            json!({
                "type": "object",
                "properties": {
                    "windowHours": {"type": "integer", "minimum": 1, "maximum": 2160},
                    "fromMs": {"type": "integer"},
                    "toMs": {"type": "integer"}
                }
            }),
            true,
            false,
        ));
        tools.push(tool_def(
            "monitor_history",
            "Read-only tiered metric history, events, and explicit collection gaps for one authorized server within a time window.",
            json!({
                "type": "object",
                "properties": {
                    "assetId": {"type": "string"},
                    "fromMs": {"type": "integer"},
                    "toMs": {"type": "integer"},
                    "windowHours": {"type": "integer", "minimum": 1, "maximum": 2160}
                },
                "required": ["assetId"]
            }),
            true,
            false,
        ));
        tools.push(tool_def(
            "monitor_events",
            "Read-only timeline of health anomalies, recoveries, and explicit collection gaps for authorized servers within a time window.",
            json!({
                "type": "object",
                "properties": {
                    "assetId": {"type": "string"},
                    "fromMs": {"type": "integer"},
                    "toMs": {"type": "integer"},
                    "windowHours": {"type": "integer", "minimum": 1, "maximum": 2160},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 500}
                }
            }),
            true,
            false,
        ));
        tools.push(tool_def(
            "infra_query",
            "Run a read-only inspection query on an authorized SSH server or cloud CLI resource.",
            json!({
                "type": "object",
                "properties": {
                    "assetId": {"type": "string"},
                    "envId": {"type": "string"},
                    "args": {"type": "array", "items": {"type": "string"}},
                    "tool": {"type": "string"},
                    "taskId": {"type": "string"}
                },
                "required": ["assetId", "args"]
            }),
            true,
            false,
        ));
    }
    if can_change {
        tools.push(tool_def(
            "infra_auto",
            "Run an auto-ops routine change on an authorized resource currently in auto-ops mode.",
            json!({
                "type": "object",
                "properties": {
                    "assetId": {"type": "string"},
                    "envId": {"type": "string"},
                    "args": {"type": "array", "items": {"type": "string"}},
                    "tool": {"type": "string"},
                    "taskId": {"type": "string"}
                },
                "required": ["assetId", "args"]
            }),
            false,
            false,
        ));
        tools.push(tool_def(
            "infra_exec",
            "Run a routine change requiring one-time user confirmation on an authorized resource.",
            json!({
                "type": "object",
                "properties": {
                    "assetId": {"type": "string"},
                    "envId": {"type": "string"},
                    "args": {"type": "array", "items": {"type": "string"}},
                    "tool": {"type": "string"},
                    "taskId": {"type": "string"}
                },
                "required": ["assetId", "args"]
            }),
            false,
            false,
        ));
    }
    if can_danger {
        tools.push(tool_def(
            "infra_exec_dangerous",
            "Run a high-risk operation (data delete, reboot, firewall, SSH config, critical service) requiring fresh one-time user confirmation in both modes.",
            json!({
                "type": "object",
                "properties": {
                    "assetId": {"type": "string"},
                    "envId": {"type": "string"},
                    "args": {"type": "array", "items": {"type": "string"}},
                    "tool": {"type": "string"},
                    "taskId": {"type": "string"}
                },
                "required": ["assetId", "args"]
            }),
            false,
            true,
        ));
    }

    // P12b 工作区工具：仅在存在非 delegate_only 且已授权的工作区时暴露
    let (ws_read, ws_edit, ws_exec) = any_workspace_caps(client, &projects);
    if ws_read {
        tools.push(tool_def(
            "ws_list_files",
            "List files inside an authorized non-delegate-only project workspace.",
            json!({"type": "object", "properties": {"projectId": {"type": "string"}, "workspaceId": {"type": "string"}, "subpath": {"type": "string"}, "maxDepth": {"type": "integer"}}, "required": ["projectId", "workspaceId"]}),
            true,
            false,
        ));
        tools.push(tool_def(
            "ws_read_file",
            "Read a text file in an authorized workspace (credential files are always blocked) and return its versionHash.",
            json!({"type": "object", "properties": {"projectId": {"type": "string"}, "workspaceId": {"type": "string"}, "path": {"type": "string"}, "startLine": {"type": "integer"}, "endLine": {"type": "integer"}}, "required": ["projectId", "workspaceId", "path"]}),
            true,
            false,
        ));
        tools.push(tool_def(
            "ws_search",
            "Search text across an authorized workspace (skips credential files).",
            json!({"type": "object", "properties": {"projectId": {"type": "string"}, "workspaceId": {"type": "string"}, "query": {"type": "string"}, "subpath": {"type": "string"}, "regex": {"type": "boolean"}}, "required": ["projectId", "workspaceId", "query"]}),
            true,
            false,
        ));
        tools.push(tool_def(
            "ws_git_inspect",
            "Inspect read-only git branch, status, diff summary and recent commits in an authorized workspace.",
            json!({"type": "object", "properties": {"projectId": {"type": "string"}, "workspaceId": {"type": "string"}}, "required": ["projectId", "workspaceId"]}),
            true,
            false,
        ));
    }
    if ws_edit {
        tools.push(tool_def(
            "ws_edit_file",
            "Atomically edit a file in an authorized workspace using expectedSha256 optimistic concurrency and sanitized diff tracking.",
            json!({
                "type": "object",
                "properties": {
                    "projectId": {"type": "string"},
                    "workspaceId": {"type": "string"},
                    "path": {"type": "string"},
                    "expectedSha256": {"type": "string"},
                    "newContent": {"type": "string"},
                    "dryRunPatchOnly": {"type": "boolean"},
                    "taskId": {"type": "string"}
                },
                "required": ["projectId", "workspaceId", "path", "newContent"]
            }),
            false,
            false,
        ));
    }
    if ws_exec {
        tools.push(tool_def(
            "ws_exec",
            "Run an allowlisted build/test/check command in an authorized workspace without shell interpolation.",
            json!({
                "type": "object",
                "properties": {
                    "projectId": {"type": "string"},
                    "workspaceId": {"type": "string"},
                    "program": {"type": "string"},
                    "args": {"type": "array", "items": {"type": "string"}},
                    "taskId": {"type": "string"}
                },
                "required": ["projectId", "workspaceId", "program"]
            }),
            false,
            false,
        ));
    }

    // P12c 执行方式选择与委派工具（P14a 暂缓收起发起、改派与偏好入口，保留任务查询与取消）
    if !paused {
        tools.push(tool_def(
            "execution_options",
            "Evaluate direct vs delegated execution options based on current permissions, project preference, global preference and explicit user choice.",
            json!({
                "type": "object",
                "properties": {
                    "projectId": {"type": "string"},
                    "explicitMode": {"type": "string", "enum": ["direct", "delegate"]},
                    "explicitExecutorId": {"type": "string"},
                    "explicitDeviceId": {"type": "string"},
                    "isPlainReadOnlyQuery": {"type": "boolean"},
                    "readOnlyPhase": {"type": "boolean"}
                }
            }),
            true,
            false,
        ));
        tools.push(tool_def(
            "execution_remember_preference",
            "Save an explicit project execution preference when the user explicitly opted to remember it for this project.",
            json!({
                "type": "object",
                "properties": {
                    "projectId": {"type": "string"},
                    "expectedRevision": {"type": "integer"},
                    "mode": {"type": ["string", "null"], "enum": ["ask-as-needed", "prefer-direct", "prefer-delegate", null]},
                    "defaultDeviceId": {"type": ["string", "null"]},
                    "defaultExecutorId": {"type": ["string", "null"]},
                    "explicitUserIntent": {"type": "boolean"}
                },
                "required": ["projectId", "explicitUserIntent"]
            }),
            false,
            false,
        ));

        let client_can_delegate = exec_cfg.allow_remote_delegation
            && client.project_grants.iter().any(|g| g.allow_delegate);
        if client_can_delegate {
            tools.push(tool_def(
                "task_delegate",
                "Delegate a task to a verified and enabled Coding Agent executor with idempotency and scope checks.",
                json!({
                    "type": "object",
                    "properties": {
                        "taskId": {"type": "string"},
                        "idempotencyKey": {"type": "string"},
                        "projectId": {"type": "string"},
                        "title": {"type": "string"},
                        "goal": {"type": "string"},
                        "assetIds": {"type": "array", "items": {"type": "string"}},
                        "workspaceId": {"type": "string"},
                        "executorId": {"type": "string"},
                        "readOnlyPhase": {"type": "boolean"},
                        "waitForDevice": {"type": "boolean"}
                    },
                    "required": ["title", "executorId"]
                }),
                false,
                false,
            ));
        }
    }
    tools.push(tool_def(
        "task_status",
        "Query live status, delivery checks and permitted results for an authorized task.",
        json!({"type": "object", "properties": {"taskId": {"type": "string"}}, "required": ["taskId"]}),
        true,
        false,
    ));
    if !paused {
        tools.push(tool_def(
            "task_switch",
            "Switch a task between direct and delegated execution (or another verified executor) preserving the same taskId.",
            json!({
                "type": "object",
                "properties": {
                    "taskId": {"type": "string"},
                    "expectedRevision": {"type": "integer"},
                    "mode": {"type": "string", "enum": ["direct", "delegate"]},
                    "executorId": {"type": "string"},
                    "workspaceId": {"type": "string"},
                    "reason": {"type": "string"},
                    "idempotencyKey": {"type": "string"}
                },
                "required": ["taskId", "mode"]
            }),
            false,
            false,
        ));
    }
    tools.push(tool_def(
        "task_cancel",
        "Cancel an active delegated task and verify executor stop while preserving produced diffs.",
        json!({
            "type": "object",
            "properties": {
                "taskId": {"type": "string"},
                "expectedRevision": {"type": "integer"},
                "reason": {"type": "string"}
            },
            "required": ["taskId"]
        }),
        false,
        false,
    ));

    tools
}

fn ok_result(payload: Value) -> Value {
    let text = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".into());
    json!({
        "content": [{"type": "text", "text": text}],
        "structuredContent": payload,
        "isError": false
    })
}

fn err_result(code: &str, message: &str, extra: Option<Value>) -> Value {
    let mut payload = json!({
        "error": code,
        "message": sanitize_public_text(message, 1024)
    });
    if let Some(Value::Object(map)) = extra
        && let Some(obj) = payload.as_object_mut()
    {
        for (k, v) in map {
            obj.insert(k, v);
        }
    }
    let text = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".into());
    json!({
        "content": [{"type": "text", "text": text}],
        "structuredContent": payload,
        "isError": true
    })
}

fn sanitize_asset_view(asset: &Asset, grant: &crate::model::remote::RemoteAssetGrant) -> Value {
    match asset {
        Asset::Vps(s) => {
            let mut obj = json!({
                "id": s.id,
                "type": "vps",
                "name": s.name,
                "mode": s.agent.mode,
                "summary": s.summary,
                "provider": s.provider,
                "region": s.region,
                "tags": s.tags,
                "servedHostnames": s.served_hostnames,
                "services": s.services.iter().map(|svc| json!({
                    "name": svc.name,
                    "kind": svc.kind,
                    "role": svc.role,
                    "critical": svc.critical,
                    "missing": svc.missing
                })).collect::<Vec<_>>(),
                "grant": {
                    "allowQuery": grant.allow_query,
                    "allowChange": grant.allow_change,
                    "allowDangerous": grant.allow_dangerous,
                    "returnScope": grant.return_scope
                }
            });
            if s.export.resolved_connection
                && let Some(resolved) = &s.connection.resolved
            {
                obj["resolvedConnection"] = json!({
                    "hostname": resolved.hostname,
                    "port": resolved.port,
                    "user": resolved.user
                });
            }
            if s.export.listening_ports {
                obj["listeningPorts"] = serde_json::to_value(&s.listening_ports).unwrap_or(json!([]));
            }
            obj
        }
        Asset::Cli(c) => json!({
            "id": c.id,
            "type": "cli",
            "name": c.name,
            "provider": c.cli_provider,
            "mode": c.agent.mode,
            "summary": c.summary,
            "account": c.account,
            "grant": {
                "allowQuery": grant.allow_query,
                "allowChange": grant.allow_change,
                "allowDangerous": grant.allow_dangerous,
                "includeFutureScope": grant.include_future_scope,
                "returnScope": grant.return_scope
            }
        }),
    }
}

fn sanitize_project_view(
    project: &Project,
    grant: &RemoteProjectGrant,
    visible_asset_ids: &[String],
) -> Value {
    let links: Vec<Value> = project
        .links
        .iter()
        .filter(|l| l.status == ProjectLinkStatus::Confirmed && visible_asset_ids.contains(&l.asset_id))
        .map(|l| {
            json!({
                "id": l.id,
                "assetId": l.asset_id,
                "role": l.role,
                "scopeItemId": l.scope_item_id,
                "scopeItemName": l.scope_item_name,
                "domain": l.domain,
                "verification": l.verification
            })
        })
        .collect();
    let workspaces: Vec<Value> = project
        .workspaces
        .iter()
        .map(|w| {
            let (r, e, x) = project_allows_direct_ws(project, grant, w);
            json!({
                "id": w.id,
                "label": w.label.clone().unwrap_or_else(|| w.id.clone()),
                "deviceLabel": w.device_label,
                "envId": w.env_id,
                "mode": w.mode,
                "status": w.status,
                "directAccess": { "read": r, "edit": e, "exec": x }
            })
        })
        .collect();
    let paused = crate::delegation::delegation_paused();
    let mut view = json!({
        "id": project.id,
        "name": project.name,
        "summary": project.summary,
        "revision": project.revision,
        "links": links,
        "workspaces": workspaces,
        "remoteAccess": {
            "delegateOnly": project.remote_access.delegate_only || grant.delegate_only,
            "summaryOnly": project.remote_access.summary_only || grant.return_scope == RemoteReturnScope::SummaryOnly,
            "allowDelegate": !paused && project.remote_access.allow_delegate && grant.allow_delegate,
            "delegationPaused": paused
        }
    });
    if !paused {
        view["executionPref"] = serde_json::to_value(&project.execution_pref).unwrap_or(Value::Null);
    }
    view
}

fn asset_policy_json(asset: &Asset, env_id: &str) -> Value {
    match asset {
        Asset::Vps(s) => json!({
            "kind": "vps",
            "mode": s.agent.mode,
            "criticalServices": s.services.iter().filter(|svc| svc.critical).map(|svc| svc.name.clone()).collect::<Vec<_>>()
        }),
        Asset::Cli(c) => {
            let mut val = json!({
                "kind": "cli",
                "mode": c.agent.mode,
                "provider": c.cli_provider,
                "account": c.account,
                "envId": env_id,
                "scope": c.cli.scope.iter().filter(|i| i.selected).map(|i| json!({
                    "id": i.id,
                    "name": i.name,
                    "kind": i.kind
                })).collect::<Vec<_>>()
            });
            if let Some(cs) = &c.cloud_scope {
                val["scopeMode"] = serde_json::to_value(cs.mode).unwrap_or(json!("manual"));
                val["excludedScope"] = serde_json::to_value(&cs.excluded_ids).unwrap_or(json!([]));
            }
            if let Some(gh) = &c.github {
                val["github"] = serde_json::to_value(gh).unwrap_or(Value::Null);
            }
            val
        }
    }
}

/// 分发并执行单次 MCP `tools/call`（每步重验撤销态、授权范围、资源档位、单次确认与返回裁剪）
pub fn dispatch_tool_call(
    ctx: &McpToolContext,
    client_id: &str,
    name: &str,
    args: &Value,
    supports_elicitation: bool,
    now_secs: i64,
) -> Value {
    let db_guard = match ctx.db.lock() {
        Ok(g) => g,
        Err(_) => return err_result("internal_error", "Database unavailable", None),
    };
    let Ok(Some(client)) = db_guard.get_remote_client(client_id) else {
        return err_result("remote_unauthorized", "Client not found", None);
    };
    if client.revoked {
        return err_result("remote_unauthorized", "Client connection has been revoked", None);
    }

    // P14a：委派、改派与执行偏好旧调用在桌面与 Hub 上一律立即返回暂缓状态
    if crate::delegation::delegation_paused()
        && matches!(
            name,
            "task_delegate" | "task_switch" | "execution_options" | "execution_remember_preference"
        )
    {
        return err_result(
            "delegation_paused",
            "Coding Agent delegation and execution preference controls are currently paused. Use direct tools and task handoffs instead.",
            Some(json!({ "paused": true, "reasonId": "delegation-paused" })),
        );
    }

    // Desktop owns process handles. Never run an offline fallback or wait on the
    // bridge while holding the database needed by sync and revocation.
    if let Some(bridge) = &ctx.desktop_bridge
        && matches!(name, "task_delegate" | "task_cancel" | "task_switch" | "task_status")
    {
        if bridge.is_desktop_online() {
            drop(db_guard);
            return bridge.forward_tool_call(&client.id, supports_elicitation, name, args)
                .unwrap_or_else(|e| err_result("desktop_passthrough_failed", &e, None));
        }
        if name != "task_status" {
            return err_result("desktop_offline", "desktop-offline", Some(json!({"requiresDesktop": true})));
        }
    }
    let visible_asset_ids = client_asset_ids(&client);
    let memory_scope = client_memory_visibility(&client);
    let handoff_scope = client_handoff_visibility(&client);

    match name {
        "monitor_overview" => {
            let allowed_set: std::collections::HashSet<String> = client
                .asset_grants
                .iter()
                .filter(|g| g.allow_query)
                .map(|g| g.asset_id.clone())
                .collect();
            let window_hours = args
                .get("windowHours")
                .and_then(Value::as_u64)
                .unwrap_or(24)
                .clamp(1, 24 * 90) as i64;
            let to_ms = args
                .get("toMs")
                .and_then(Value::as_i64)
                .unwrap_or(now_secs * 1000);
            let from_ms = args
                .get("fromMs")
                .and_then(Value::as_i64)
                .unwrap_or(to_ms - window_hours * 3_600_000);
            match crate::monitor::query::query_authorized_monitor_overview_at(
                &db_guard,
                Some(&allowed_set),
                from_ms,
                to_ms,
            ) {
                Ok(ov) => {
                    let mut payload = serde_json::to_value(ov).unwrap_or_else(|_| json!({}));
                    if let Some(bridge) = &ctx.desktop_bridge {
                        payload["hubMode"] = json!(true);
                        payload["desktopOnline"] = json!(bridge.is_desktop_online());
                    }
                    ok_result(payload)
                }
                Err(e) => err_result("internal_error", &e.to_string(), None),
            }
        }
        "monitor_history" => {
            let Some(asset_id) = args.get("assetId").and_then(Value::as_str) else {
                return err_result("invalid_params", "assetId is required", None);
            };
            if client.asset_grant(asset_id).is_none_or(|g| !g.allow_query) {
                return err_result(
                    "remote_scope_restricted",
                    "Resource is not authorized for read-only monitor queries",
                    None,
                );
            }
            let allowed_set: std::collections::HashSet<String> = client
                .asset_grants
                .iter()
                .filter(|g| g.allow_query)
                .map(|g| g.asset_id.clone())
                .collect();
            let window_hours = args
                .get("windowHours")
                .and_then(Value::as_u64)
                .unwrap_or(24)
                .clamp(1, 24 * 90) as i64;
            let to_ms = args
                .get("toMs")
                .and_then(Value::as_i64)
                .unwrap_or(now_secs * 1000);
            let from_ms = args
                .get("fromMs")
                .and_then(Value::as_i64)
                .unwrap_or(to_ms - window_hours * 3_600_000);
            match crate::monitor::query::query_authorized_monitor_history(
                &db_guard,
                Some(&allowed_set),
                asset_id,
                from_ms,
                to_ms,
            ) {
                Ok(Some(win)) => {
                    let mut payload = serde_json::to_value(win).unwrap_or_else(|_| json!({}));
                    if let Some(bridge) = &ctx.desktop_bridge {
                        payload["hubMode"] = json!(true);
                        payload["desktopOnline"] = json!(bridge.is_desktop_online());
                    }
                    ok_result(payload)
                }
                Ok(None) => err_result("not_found", "Server monitor history not found", None),
                Err(e) => err_result("internal_error", &e.to_string(), None),
            }
        }
        "monitor_events" => {
            let filter_asset = args.get("assetId").and_then(Value::as_str);
            if let Some(aid) = filter_asset
                && client.asset_grant(aid).is_none_or(|g| !g.allow_query)
            {
                return err_result(
                    "remote_scope_restricted",
                    "Resource is not authorized for read-only monitor queries",
                    None,
                );
            }
            let allowed_set: std::collections::HashSet<String> = client
                .asset_grants
                .iter()
                .filter(|g| g.allow_query)
                .map(|g| g.asset_id.clone())
                .collect();
            let window_hours = args
                .get("windowHours")
                .and_then(Value::as_u64)
                .unwrap_or(24)
                .clamp(1, 24 * 90) as i64;
            let to_ms = args
                .get("toMs")
                .and_then(Value::as_i64)
                .unwrap_or(now_secs * 1000);
            let from_ms = args
                .get("fromMs")
                .and_then(Value::as_i64)
                .unwrap_or(to_ms - window_hours * 3_600_000);
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(100)
                .clamp(1, 500) as usize;
            match crate::monitor::query::query_authorized_monitor_events(
                &db_guard,
                Some(&allowed_set),
                filter_asset,
                from_ms,
                to_ms,
                limit,
            ) {
                Ok(win) => {
                    let mut payload = serde_json::to_value(win).unwrap_or_else(|_| json!({}));
                    if let Some(bridge) = &ctx.desktop_bridge {
                        payload["hubMode"] = json!(true);
                        payload["desktopOnline"] = json!(bridge.is_desktop_online());
                    }
                    ok_result(payload)
                }
                Err(e) => err_result("internal_error", &e.to_string(), None),
            }
        }
        "infra_overview" => {
            let assets = db_guard.list_assets().unwrap_or_default();
            let projects = db_guard.list_projects().unwrap_or_default();
            let desktop_online = ctx
                .desktop_bridge
                .as_ref()
                .map(|b| b.is_desktop_online())
                .unwrap_or(true);
            let last_synced_at = db_guard
                .get_hub_config()
                .ok()
                .and_then(|c| c.last_synced_at);
            let cache_key = format!(
                "{}:{}:{}:{}:{}",
                client.id,
                client.revision,
                assets.len(),
                projects.len(),
                desktop_online
            );
            if let Some(cached) = ctx.overview_cache.get(&cache_key) {
                return ok_result(cached);
            }
            let asset_views: Vec<Value> = assets
                .iter()
                .filter_map(|a| client.asset_grant(a.id()).map(|g| sanitize_asset_view(a, g)))
                .collect();
            let project_views: Vec<Value> = projects
                .iter()
                .filter_map(|p| {
                    client
                        .project_grant(&p.id)
                        .filter(|g| p.remote_access.enabled && g.allow_metadata)
                        .map(|g| sanitize_project_view(p, g, &visible_asset_ids))
                })
                .collect();
            let mut payload = json!({
                "assets": asset_views,
                "projects": project_views,
                "grantRevision": client.revision,
                "desktopOnline": desktop_online
            });
            if ctx.desktop_bridge.is_some() {
                payload["hubMode"] = json!(true);
                payload["lastSyncedAt"] = json!(last_synced_at);
            }
            ctx.overview_cache.insert(cache_key, payload.clone());
            ok_result(payload)
        }
        "infra_get_asset" => {
            let Some(asset_id) = args.get("assetId").and_then(Value::as_str) else {
                return err_result("invalid_params", "assetId is required", None);
            };
            let Some(grant) = client.asset_grant(asset_id) else {
                return err_result("remote_scope_restricted", "Resource is not authorized for this client", None);
            };
            let Ok(Some(asset)) = db_guard.get_asset(asset_id) else {
                return err_result("not_found", "Resource not found", None);
            };
            ok_result(sanitize_asset_view(&asset, grant))
        }
        "infra_recent_activity" => {
            let filter_asset = args.get("assetId").and_then(Value::as_str);
            if let Some(aid) = filter_asset
                && client.asset_grant(aid).is_none()
            {
                return err_result("remote_scope_restricted", "Resource is not authorized for this client", None);
            }
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(20)
                .clamp(1, 50) as u32;
            let ops = db_guard
                .list_operations(&OperationQuery {
                    asset_id: filter_asset.map(String::from),
                    limit,
                    ..Default::default()
                })
                .unwrap_or_default();
            let filtered: Vec<Value> = ops
                .into_iter()
                .filter_map(|op| {
                    let grant = client.asset_grant(&op.asset_id)?;
                    let summary_only = grant.return_scope == RemoteReturnScope::SummaryOnly
                        || op.return_scope == Some(RemoteReturnScope::SummaryOnly);
                    Some(json!({
                        "id": op.id,
                        "assetId": op.asset_id,
                        "at": op.at,
                        "command": sanitize_public_text(&op.command, 512),
                        "decision": op.decision,
                        "reasonId": op.reason_id,
                        "source": op.source,
                        "exitCode": op.exit_code,
                        "durationMs": op.duration_ms,
                        "diff": if summary_only { Value::Null } else { op.diff.map(Value::String).unwrap_or(Value::Null) }
                    }))
                })
                .collect();
            ok_result(json!({ "operations": filtered }))
        }
        "project_list" => {
            let projects = db_guard.list_projects().unwrap_or_default();
            let views: Vec<Value> = projects
                .iter()
                .filter_map(|p| {
                    client
                        .project_grant(&p.id)
                        .filter(|g| p.remote_access.enabled && g.allow_metadata)
                        .map(|g| sanitize_project_view(p, g, &visible_asset_ids))
                })
                .collect();
            ok_result(json!({ "projects": views }))
        }
        "project_get" => {
            let Some(pid) = args.get("projectId").and_then(Value::as_str) else {
                return err_result("invalid_params", "projectId is required", None);
            };
            let Some(grant) = client.project_grant(pid).filter(|g| g.allow_metadata) else {
                return err_result("remote_scope_restricted", "Project is not authorized for this client", None);
            };
            let Ok(Some(project)) = db_guard.get_project(pid) else {
                return err_result("not_found", "Project not found", None);
            };
            if !project.remote_access.enabled {
                return err_result("remote_scope_restricted", "Remote access is disabled on this project", None);
            }
            ok_result(sanitize_project_view(&project, grant, &visible_asset_ids))
        }
        "memory_index" => {
            let project_filter = args.get("projectId").and_then(Value::as_str);
            if let Some(pid) = project_filter
                && client.project_grant(pid).is_none_or(|g| !g.allow_memory)
            {
                return err_result("remote_scope_restricted", "Project memory is not authorized", None);
            }
            let assets = db_guard.list_assets().unwrap_or_default();
            let projects = db_guard.list_projects().unwrap_or_default();
            match memory::build_index(&db_guard, &memory_scope, project_filter, &assets, &projects, now_secs) {
                Ok(idx) => ok_result(serde_json::to_value(idx).unwrap_or(json!({}))),
                Err(e) => map_memory_error(&e),
            }
        }
        "memory_search" => {
            let scope_filter = match args.get("scope").and_then(Value::as_str) {
                None => None,
                Some("global") => Some(MemoryScope::Global),
                Some("asset") => Some(MemoryScope::Asset),
                Some("project") => Some(MemoryScope::Project),
                Some(_) => return err_result("invalid_params", "Invalid memory scope", None),
            };
            let pid = args.get("projectId").and_then(Value::as_str);
            if let Some(p) = pid
                && client.project_grant(p).is_none_or(|g| !g.allow_memory)
            {
                return err_result("remote_scope_restricted", "Project memory is not authorized", None);
            }
            let aid = args.get("assetId").and_then(Value::as_str);
            if let Some(a) = aid
                && client.asset_grant(a).is_none()
            {
                return err_result("remote_scope_restricted", "Resource is not authorized", None);
            }
            let node_kind = match args.get("nodeKind").and_then(Value::as_str) {
                None => None,
                Some(raw) => match parse_node_kind(raw) {
                    Some(k) => Some(k),
                    None => return err_result("invalid_params", "Invalid nodeKind", None),
                },
            };
            let node_id = args.get("nodeId").and_then(Value::as_str).map(String::from);
            if node_kind.is_some() != node_id.is_some() {
                return err_result("invalid_params", "nodeKind and nodeId must be provided together", None);
            }
            if let (Some(nk), Some(nid)) = (node_kind, node_id.as_deref()) {
                match nk {
                    MemoryNodeKind::Project if client.project_grant(nid).is_none_or(|g| !g.allow_memory) => {
                        return err_result("remote_scope_restricted", "Project memory is not authorized", None);
                    }
                    MemoryNodeKind::Asset if client.asset_grant(nid).is_none() => {
                        return err_result("remote_scope_restricted", "Resource is not authorized", None);
                    }
                    _ => {}
                }
            }
            let query = MemorySearchQuery {
                query: args.get("query").and_then(Value::as_str).map(String::from),
                scope: scope_filter,
                project_id: pid.map(String::from),
                asset_id: aid.map(String::from),
                topic: args.get("topic").and_then(Value::as_str).map(String::from),
                node_kind,
                node_id,
                limit: args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .map(|n| n.clamp(1, 100) as u32),
            };
            let projects = db_guard.list_projects().unwrap_or_default();
            match memory::search_entries(&db_guard, &memory_scope, &query, now_secs) {
                Ok(mut res) => {
                    for hit in &mut res.hits {
                        if is_entry_summary_only(&client, &projects, &hit.entry) {
                            hit.entry.content = sanitize_public_text(&hit.entry.content, 240);
                            hit.snippet = sanitize_public_text(&hit.snippet, 160);
                        }
                    }
                    ok_result(serde_json::to_value(res).unwrap_or(json!({})))
                }
                Err(e) => map_memory_error(&e),
            }
        }
        "memory_read" => {
            let id = args.get("id").and_then(Value::as_str);
            let pid = args.get("projectId").and_then(Value::as_str);
            let aid = args.get("assetId").and_then(Value::as_str);
            let topic = args.get("topic").and_then(Value::as_str);
            let include_revisions = args
                .get("includeRevisions")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if let Some(p) = pid
                && client.project_grant(p).is_none_or(|g| !g.allow_memory)
            {
                return err_result("remote_scope_restricted", "Project memory is not authorized", None);
            }
            if let Some(a) = aid
                && client.asset_grant(a).is_none()
            {
                return err_result("remote_scope_restricted", "Resource is not authorized", None);
            }
            let projects = db_guard.list_projects().unwrap_or_default();
            match memory::read_entries(&db_guard, &memory_scope, id, None, None, pid, topic) {
                Ok(entries) => {
                    let mut filtered_entries: Vec<Value> = Vec::new();
                    let mut details = match memory::read_entry_relations(&db_guard, &memory_scope, &entries, include_revisions, now_secs) {
                        Ok(details) => details,
                        Err(e) => return map_memory_error(&e),
                    };
                    let mut links_by_entry = serde_json::Map::new();
                    let mut revisions_by_entry = serde_json::Map::new();
                    for mut e in entries {
                        if !e
                            .project_id
                            .as_deref()
                            .is_none_or(|p| client.project_grant(p).is_some_and(|g| g.allow_memory))
                        {
                            continue;
                        }
                        if let Some(a) = aid
                            && e.asset_id.as_deref() != Some(a)
                            && !e.asset_ids.iter().any(|x| x == a)
                        {
                            continue;
                        }
                        let summary_only = is_entry_summary_only(&client, &projects, &e);
                        let Some(detail) = details.remove(&e.id) else { continue };
                        links_by_entry.insert(e.id.clone(), serde_json::to_value(detail.links).unwrap_or(json!([])));
                        if include_revisions {
                            let mut revs = detail.revisions;
                            if summary_only {
                                for r in &mut revs {
                                    r.content = sanitize_public_text(&r.content, 240);
                                }
                            }
                            revisions_by_entry.insert(e.id.clone(), serde_json::to_value(revs).unwrap_or(json!([])));
                        }
                        if summary_only {
                            e.content = sanitize_public_text(&e.content, 240);
                        }
                        filtered_entries.push(serde_json::to_value(e).unwrap_or(Value::Null));
                    }
                    let mut payload = json!({
                        "entries": filtered_entries,
                        "linksByEntry": links_by_entry,
                    });
                    if include_revisions {
                        payload["revisionsByEntry"] = Value::Object(revisions_by_entry);
                    }
                    ok_result(payload)
                }
                Err(e) => map_memory_error(&e),
            }
        }
        "memory_write" => {
            let scope_str = args.get("scope").and_then(Value::as_str).unwrap_or("");
            let mem_scope = match scope_str {
                "global" => MemoryScope::Global,
                "asset" => MemoryScope::Asset,
                "project" => MemoryScope::Project,
                _ => return err_result("invalid_params", "Invalid memory scope", None),
            };
            let asset_id = args.get("assetId").and_then(Value::as_str).map(String::from);
            let mut asset_ids: Vec<String> = args
                .get("assetIds")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default();
            if let Some(aid) = &asset_id {
                if client.asset_grant(aid).is_none() {
                    return err_result("remote_scope_restricted", "Asset is not authorized for memory write", None);
                }
                if !asset_ids.contains(aid) {
                    asset_ids.push(aid.clone());
                }
            }
            if asset_ids.iter().any(|aid| client.asset_grant(aid).is_none()) {
                return err_result("remote_scope_restricted", "One or more assets are not authorized for memory write", None);
            }
            let project_id = args.get("projectId").and_then(Value::as_str).map(String::from);
            if let Some(pid) = &project_id
                && client.project_grant(pid).is_none_or(|g| !g.allow_memory)
            {
                return err_result("remote_scope_restricted", "Project is not authorized for memory write", None);
            }
            let links: Option<Vec<MemoryLinkInput>> = match args.get("links") {
                None | Some(Value::Null) => None,
                Some(raw) => match serde_json::from_value::<Vec<MemoryLinkInput>>(raw.clone()) {
                    Ok(list) => Some(list),
                    Err(_) => return err_result("invalid_params", "Invalid links payload", None),
                },
            };
            if let Some(list) = &links {
                for l in list {
                    if let (Some(fk), Some(fid)) = (l.from_kind, l.from_id.as_deref()) {
                        match fk {
                            MemoryNodeKind::Asset if client.asset_grant(fid).is_none() => {
                                return err_result("remote_scope_restricted", "Link asset is not authorized", None);
                            }
                            MemoryNodeKind::Project if client.project_grant(fid).is_none_or(|g| !g.allow_memory) => {
                                return err_result("remote_scope_restricted", "Link project is not authorized", None);
                            }
                            _ => {}
                        }
                    }
                    match l.to_kind {
                        MemoryNodeKind::Asset if client.asset_grant(&l.to_id).is_none() => {
                            return err_result("remote_scope_restricted", "Link target asset is not authorized", None);
                        }
                        MemoryNodeKind::Project if client.project_grant(&l.to_id).is_none_or(|g| !g.allow_memory) => {
                            return err_result("remote_scope_restricted", "Link target project is not authorized", None);
                        }
                        _ => {}
                    }
                }
            }
            let remove_link_ids: Option<Vec<String>> = args
                .get("removeLinkIds")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(String::from)
                        .collect()
                });
            let kind = match args.get("kind").and_then(Value::as_str) {
                Some("user-convention") => MemoryKind::UserConvention,
                Some("verified-fact") => MemoryKind::VerifiedFact,
                Some("inferred") => MemoryKind::Inferred,
                _ => MemoryKind::Experience,
            };
            let verified = args
                .get("verified")
                .and_then(Value::as_bool)
                .or_else(|| (kind == MemoryKind::VerifiedFact).then_some(true));
            let input = MemoryEntryInput {
                id: args.get("id").and_then(Value::as_str).map(String::from),
                expected_revision: args.get("expectedRevision").and_then(Value::as_u64),
                idempotency_key: args.get("idempotencyKey").and_then(Value::as_str).map(String::from),
                scope: mem_scope,
                asset_id,
                asset_ids,
                project_id,
                topic: args.get("topic").and_then(Value::as_str).map(String::from),
                title: args.get("title").and_then(Value::as_str).unwrap_or("").to_string(),
                content: args.get("content").and_then(Value::as_str).unwrap_or("").to_string(),
                kind,
                verification_evidence: args.get("evidence").and_then(Value::as_str).map(String::from),
                verified,
                task_id: args.get("taskId").and_then(Value::as_str).map(String::from),
                operation_id: args.get("operationId").and_then(Value::as_str).map(String::from),
                conflicts_with: args.get("conflictsWith").and_then(Value::as_str).map(String::from),
                resolve_conflicts: args.get("resolveConflicts").and_then(Value::as_bool),
                links,
                remove_link_ids,
            };
            match memory::save_entry(
                &ctx.paths,
                &db_guard,
                input,
                crate::model::memory::MemorySource::Agent,
                Some(client_caller(&client)),
                &memory_scope,
                now_secs,
            ) {
                Ok(entry) => {
                    ctx.overview_cache.clear();
                    let backlinks = memory::backlinks_for_node(
                        &db_guard,
                        &memory_scope,
                        MemoryNodeKind::Memory,
                        &entry.id,
                        now_secs,
                    )
                    .unwrap_or_default();
                    let mut val = serde_json::to_value(&entry).unwrap_or(json!({}));
                    if let Some(obj) = val.as_object_mut() {
                        obj.insert("links".into(), serde_json::to_value(backlinks).unwrap_or(json!([])));
                    }
                    ok_result(val)
                }
                Err(e) => map_memory_error(&e),
            }
        }
        "handoff_list" => {
            let pid = args.get("projectId").and_then(Value::as_str);
            if let Some(p) = pid
                && client.project_grant(p).is_none_or(|g| !g.allow_handoff)
            {
                return err_result("remote_scope_restricted", "Project handoffs are not authorized", None);
            }
            let query = TaskQuery {
                project_id: pid.map(String::from),
                asset_id: args.get("assetId").and_then(Value::as_str).map(String::from),
                include_ended: args.get("includeEnded").and_then(Value::as_bool),
                include_archived: Some(false),
            };
            match tasks::list_tasks(&db_guard, &handoff_scope, &query) {
                Ok(list) => {
                    let projects = db_guard.list_projects().unwrap_or_default();
                    let safe: Vec<Task> = list
                        .into_iter()
                        .filter(|t| {
                            t.project_id.as_deref().is_none_or(|p| {
                                client.project_grant(p).is_some_and(|g| g.allow_handoff)
                            })
                        })
                        .map(|t| {
                            let scope_mode = effective_task_return_scope(&client, &projects, &t);
                            sanitize_task_for_return_scope(&t, scope_mode)
                        })
                        .collect();
                    ok_result(json!({ "tasks": safe }))
                }
                Err(e) => err_result("handoff_error", &e.to_string(), None),
            }
        }
        "handoff_load" => {
            let task_id = args.get("taskId").and_then(Value::as_str);
            let pid = args.get("projectId").and_then(Value::as_str);
            let aid = args.get("assetId").and_then(Value::as_str);
            if let Some(p) = pid
                && client.project_grant(p).is_none_or(|g| !g.allow_handoff)
            {
                return err_result("remote_scope_restricted", "Project handoffs are not authorized", None);
            }
            match tasks::load_handoff(&db_guard, &handoff_scope, task_id, pid, aid, false) {
                Ok(mut outcome) => {
                    let projects = db_guard.list_projects().unwrap_or_default();
                    if let Some(t) = outcome.task.as_ref() {
                        if let Some(tp) = &t.project_id
                            && client.project_grant(tp).is_none_or(|g| !g.allow_handoff)
                        {
                            return err_result("remote_scope_restricted", "Task project is not authorized", None);
                        }
                        let rs = effective_task_return_scope(&client, &projects, t);
                        outcome.task = Some(sanitize_task_for_return_scope(t, rs));
                        if rs == RemoteReturnScope::SummaryOnly
                            && let Some(h) = outcome.latest_handoff.as_mut()
                        {
                            h.markdown = sanitize_public_text(&h.markdown, 600);
                        }
                    }
                    ok_result(serde_json::to_value(outcome).unwrap_or(json!({})))
                }
                Err(e) => err_result("remote_scope_restricted", &e.to_string(), None),
            }
        }
        "handoff_save" => {
            let pid = args.get("projectId").and_then(Value::as_str).map(String::from);
            if let Some(p) = &pid
                && client.project_grant(p).is_none_or(|g| !g.allow_handoff)
            {
                return err_result("remote_scope_restricted", "Project handoffs are not authorized", None);
            }
            let asset_ids: Vec<String> = args
                .get("assetIds")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default();
            if asset_ids.iter().any(|aid| client.asset_grant(aid).is_none()) {
                return err_result("remote_scope_restricted", "One or more assets are not authorized", None);
            }
            let str_vec = |k: &str| -> Option<Vec<String>> {
                args.get(k)
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
            };
            let task_id = args.get("taskId").and_then(Value::as_str);
            let mut expected_revision = args.get("expectedRevision").and_then(Value::as_u64);
            let mut delivery = None;
            if let Some(goal) = args.get("userGoal") {
                let Ok(step) = serde_json::from_value(goal.clone()) else {
                    return err_result("handoff_error", "Invalid userGoal", None);
                };
                let mut checks = match task_id {
                    Some(id) => {
                        let Ok(existing) = db_guard.require_task(id) else {
                            return err_result("handoff_error", "Task unavailable", None);
                        };
                        expected_revision.get_or_insert(existing.revision);
                        existing.delivery
                    }
                    None => Default::default(),
                };
                checks.user_goal = step;
                delivery = Some(checks);
            }
            let input = TaskInput {
                id: task_id.map(String::from),
                expected_revision,
                idempotency_key: args.get("idempotencyKey").and_then(Value::as_str).map(String::from),
                title: args.get("title").and_then(Value::as_str).unwrap_or("").to_string(),
                goal: args.get("goal").and_then(Value::as_str).map(String::from),
                project_id: pid,
                asset_ids,
                status: None,
                device_label: Some(client.name.clone()),
                env_id: None,
                verified_results: str_vec("verifiedResults"),
                excluded_items: str_vec("excludedItems"),
                decisions: str_vec("decisions"),
                changes_summary: str_vec("changesSummary"),
                last_real_outcome: args.get("lastRealOutcome").and_then(Value::as_str).map(String::from),
                result_unknown: args.get("resultUnknown").and_then(Value::as_bool),
                open_questions: str_vec("openQuestions"),
                user_conventions: str_vec("userConventions"),
                next_steps: str_vec("nextSteps"),
                operation_ids: Vec::new(),
                delivery,
                run_summary: Some(format!("Handoff updated by {}", client.name)),
                executor: Some(client_caller(&client)),
                channel: Some(TaskChannel::RemoteMcp),
            };
            match tasks::save_task(&ctx.paths, &db_guard, input, &handoff_scope, now_secs) {
                Ok((task, _)) => ok_result(serde_json::to_value(task).unwrap_or(json!({}))),
                Err(e) => err_result("handoff_error", &e.to_string(), None),
            }
        }
        "infra_query" | "infra_auto" | "infra_exec" | "infra_exec_dangerous" => {
            // 释放桌面共享数据库锁，避免确认等待与外部慢查询阻塞其他桌面操作
            drop(db_guard);
            handle_infra_tool(ctx, &client, name, args, supports_elicitation, now_secs)
        }
        "ws_list_files" | "ws_read_file" | "ws_search" | "ws_git_inspect" | "ws_edit_file" | "ws_exec" => {
            // 释放桌面共享数据库锁，避免确认等待与外部工作区读写/构建命令阻塞其他桌面操作
            drop(db_guard);
            handle_workspace_tool(ctx, &client, name, args, supports_elicitation, now_secs)
        }
        "execution_options" => handle_execution_options(&db_guard, &client, args),
        "execution_remember_preference" => handle_remember_preference(&db_guard, &client, args, now_secs),
        "task_delegate" => handle_task_delegate(ctx, &db_guard, &client, args, now_secs),
        "task_status" => handle_task_status(ctx, &db_guard, &client, args, now_secs),
        "task_switch" => handle_task_switch(ctx, &db_guard, &client, args, now_secs),
        "task_cancel" => handle_task_cancel(ctx, &db_guard, &client, args, now_secs),
        _ => err_result("tool_not_found", "Unknown tool", None),
    }
}

fn parse_node_kind(raw: &str) -> Option<MemoryNodeKind> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "project" => Some(MemoryNodeKind::Project),
        "asset" => Some(MemoryNodeKind::Asset),
        "memory" => Some(MemoryNodeKind::Memory),
        _ => None,
    }
}

fn is_entry_summary_only(client: &RemoteClient, projects: &[Project], entry: &MemoryEntry) -> bool {
    if let Some(pid) = entry.project_id.as_deref() {
        if client
            .project_grant(pid)
            .is_some_and(|g| g.return_scope == RemoteReturnScope::SummaryOnly)
        {
            return true;
        }
        if projects
            .iter()
            .find(|pr| pr.id == pid)
            .is_some_and(|pr| pr.remote_access.summary_only)
        {
            return true;
        }
    }
    if entry
        .asset_id
        .as_deref()
        .is_some_and(|aid| client.asset_grant(aid).is_some_and(|g| g.return_scope == RemoteReturnScope::SummaryOnly))
    {
        return true;
    }
    entry
        .asset_ids
        .iter()
        .any(|aid| client.asset_grant(aid).is_some_and(|g| g.return_scope == RemoteReturnScope::SummaryOnly))
}

fn map_memory_error(err: &crate::error::AppError) -> Value {
    let ipc = err.to_ipc();
    let reason_id = serde_json::to_value(ipc.id)
        .ok()
        .and_then(|v| v.as_str().map(String::from))
        .unwrap_or_else(|| "internal".into());
    let (code, msg) = match ipc.id {
        IpcErrorId::MemoryStale => (
            "memory_stale",
            "Memory entry revision is stale; re-read the entry and retry with the latest expectedRevision.",
        ),
        IpcErrorId::MemoryConventionProtected => (
            "memory_convention_protected",
            "User conventions cannot be overwritten automatically; record a separate entry referencing conflictsWith if needed.",
        ),
        IpcErrorId::MemoryHasSecret => (
            "memory_has_secret",
            "Blocked: secret or credential detected in memory entry or link.",
        ),
        IpcErrorId::MemoryHasInjection => (
            "memory_has_injection",
            "Blocked: prompt-injection pattern detected in memory entry or link.",
        ),
        IpcErrorId::MemoryExportDisabled => (
            "memory_export_disabled",
            "Blocked: entry contains server fields with export disabled.",
        ),
        IpcErrorId::ScopeDenied => (
            "remote_scope_restricted",
            "Requested memory entry, node, or link is outside the authorized scope.",
        ),
        IpcErrorId::NotFound => (
            "not_found",
            "Requested memory entry, link, project, or resource was not found.",
        ),
        IpcErrorId::SettingsInvalid => ("invalid_params", "Invalid memory request parameters."),
        _ => ("memory_rejected", "Memory operation could not be completed."),
    };
    err_result(code, msg, Some(json!({ "reasonId": reason_id })))
}

fn effective_task_return_scope(
    client: &RemoteClient,
    projects: &[Project],
    task: &Task,
) -> RemoteReturnScope {
    if task.return_scope == Some(RemoteReturnScope::SummaryOnly) {
        return RemoteReturnScope::SummaryOnly;
    }
    if let Some(pid) = &task.project_id {
        if client
            .project_grant(pid)
            .is_some_and(|g| g.return_scope == RemoteReturnScope::SummaryOnly)
        {
            return RemoteReturnScope::SummaryOnly;
        }
        if projects
            .iter()
            .find(|p| p.id == *pid)
            .is_some_and(|p| p.remote_access.summary_only)
        {
            return RemoteReturnScope::SummaryOnly;
        }
    }
    if task.asset_ids.iter().any(|aid| {
        client
            .asset_grant(aid)
            .is_some_and(|g| g.return_scope == RemoteReturnScope::SummaryOnly)
    }) {
        return RemoteReturnScope::SummaryOnly;
    }
    RemoteReturnScope::Full
}

fn handle_infra_tool(
    ctx: &McpToolContext,
    client: &RemoteClient,
    tool_name: &str,
    args: &Value,
    supports_elicitation: bool,
    now_secs: i64,
) -> Value {
    let entry = match tool_name {
        "infra_query" => "query",
        "infra_auto" => "auto",
        "infra_exec" => "exec",
        "infra_exec_dangerous" => "danger",
        _ => return err_result("invalid_params", "Unknown entry", None),
    };
    let Some(asset_id) = args.get("assetId").and_then(Value::as_str) else {
        return err_result("invalid_params", "assetId is required", None);
    };
    let Some(cmd_args) = args.get("args").and_then(Value::as_array).and_then(|arr| {
        arr.iter()
            .map(|v| v.as_str().map(String::from))
            .collect::<Option<Vec<_>>>()
    }) else {
        return err_result("invalid_params", "args must be an array of strings", None);
    };
    if cmd_args.is_empty() {
        return err_result("invalid_params", "args cannot be empty", None);
    }

    let Some(grant) = client.asset_grant(asset_id).cloned() else {
        return err_result("remote_scope_restricted", "Resource is not authorized for this client", None);
    };
    let perm_ok = match entry {
        "query" => grant.allow_query,
        "auto" | "exec" => grant.allow_change,
        "danger" => grant.allow_dangerous,
        _ => false,
    };
    if !perm_ok {
        return err_result(
            "remote_scope_restricted",
            "Client grant does not allow this risk level on the resource",
            None,
        );
    }

    let task_id = args.get("taskId").and_then(Value::as_str).map(String::from);
    let env_id = args
        .get("envId")
        .and_then(Value::as_str)
        .unwrap_or("windows")
        .to_string();
    let tool = args.get("tool").and_then(Value::as_str).map(String::from);

    // 1. 短暂持锁读取资产、任务只读阶段限制并做护栏预判；随后立刻释放数据库锁
    let (asset_name, policy_fp, eval_input, decision, desktop_only) = {
        let Ok(db) = ctx.db.lock() else {
            return err_result("internal_error", "Database unavailable", None);
        };
        let Ok(Some(asset)) = db.get_asset(asset_id) else {
            return err_result("not_found", "Resource not found", None);
        };
        // 若关联了处于 read_only_phase 的任务（「先查，改之前问我」），即使资源在 auto-ops 也禁止自动变更
        if entry != "query"
            && let Some(tid) = &task_id
            && let Ok(Some(t)) = db.get_task(tid)
            && t.read_only_phase
        {
            return err_result(
                "read_only_phase_paused",
                "Task is locked to read-only investigation phase; ask user before starting changes.",
                Some(json!({ "taskId": tid, "readOnlyPhase": true })),
            );
        }
        let policy = asset_policy_json(&asset, &env_id);
        let policy_fp = hash_secret(&serde_json::to_string(&policy).unwrap_or_default());
        let eval_input = json!({
            "kind": "exec",
            "entry": entry,
            "args": cmd_args,
            "tool": tool
        });
        let decision = decide(&policy, &eval_input);
        let desktop_only = ctx.desktop_bridge.is_some() && match &asset {
            Asset::Vps(_) => !db.get_offline_server(asset_id).ok().flatten().is_some_and(|s| s.enabled && s.key_installed),
            Asset::Cli(_) => !db.get_offline_cloud(asset_id).ok().flatten().is_some_and(|c| c.enabled && c.credential_configured),
        };
        (asset.name().to_string(), policy_fp, eval_input, decision, desktop_only)
    };

    if desktop_only && let Some(bridge) = &ctx.desktop_bridge {
        return bridge.forward_tool_call(&client.id, supports_elicitation, tool_name, args)
            .unwrap_or_else(|e| err_result("desktop_passthrough_failed", &e, Some(json!({"requiresDesktop": true}))));
    }
    let command_display = sanitize_public_text(&cmd_args.join(" "), 512);
    let now_iso = crate::time::format_rfc3339(now_secs);
    let request_id = crate::new_id("mreq");

    let record_op = |decision: OperationDecision,
                     reason_id: Option<GuardReasonId>,
                     state: ExecutionState,
                     exit_code: Option<i32>,
                     duration_ms: Option<u32>| {
        let op = Operation {
            id: crate::new_id("op"),
            asset_id: asset_id.to_string(),
            env_id: EnvId::parse(&env_id).unwrap_or_else(EnvId::windows),
            at: now_iso.clone(),
            session_id: format!("mcp:{}", client.id),
            cwd: "remote-mcp".into(),
            command: command_display.clone(),
            decision,
            reason_id,
            risk_reason_id: None,
            source: Some(OperationSource::RemoteMcp),
            caller: Some(client_caller(client)),
            checked: Some(true),
            execution_state: Some(state),
            request_id: Some(request_id.clone()),
            epoch: None,
            exit_code,
            duration_ms,
            client_id: Some(client.id.clone()),
            client_name: Some(client.name.clone()),
            task_id: task_id.clone(),
            run_id: None,
            workspace_id: None,
            diff: None,
            return_scope: Some(grant.return_scope),
        };
        if let Ok(db) = ctx.db.lock() {
            let _ = db.add_operation(&op);
            link_operation_to_task(&db, task_id.as_deref(), &op);
        }
    };

    match decision {
        Decision::Deny(reason) => {
            record_op(
                OperationDecision::Denied,
                parse_guard_reason(&reason),
                ExecutionState::Denied,
                None,
                None,
            );
            return err_result(
                "guard_denied",
                &format!("Operation blocked by CloudLink guard: {reason}"),
                Some(json!({"reasonId": reason})),
            );
        }
        Decision::WrongEntry(required) => {
            record_op(
                OperationDecision::Denied,
                Some(GuardReasonId::ExecutionEntryMismatch),
                ExecutionState::Denied,
                None,
                None,
            );
            let mapped_tool = match required {
                "query" => "infra_query",
                "auto" => "infra_auto",
                "exec" => "infra_exec",
                "danger" => "infra_exec_dangerous",
                _ => "infra_exec",
            };
            return err_result(
                "wrong_entry",
                &format!("Use `{mapped_tool}` for this operation under current resource mode."),
                Some(json!({"requiredTool": mapped_tool, "requiredEntry": required})),
            );
        }
        Decision::Allow => {}
        Decision::Confirm => {
            // 2. 在无数据库锁状态下等待远程客户端单次确认（绝不采信模型参数或 confirm_token）
            let input_digest = hash_secret(&serde_json::to_string(&eval_input).unwrap_or_default());
            let prompt = RemoteConsentPrompt {
                request_id: request_id.clone(),
                client_id: client.id.clone(),
                risk_level: entry.into(),
                target_name: asset_name,
                action_summary: command_display.clone(),
                impact_summary: if entry == "danger" {
                    "High-risk operation requires explicit fresh confirmation".into()
                } else {
                    "Resource is in confirm-changes mode".into()
                },
                grant_revision: client.revision,
                input_digest: input_digest.clone(),
            };
            let permit = match RemoteLaunchPermit::authorize(
                &prompt,
                &policy_fp,
                asset_id,
                supports_elicitation,
                ctx.consent_verifier.as_ref(),
            ) {
                Ok(p) => p,
                Err(err) => {
                    record_op(
                        OperationDecision::Denied,
                        parse_guard_reason(err.reason_id()),
                        ExecutionState::Denied,
                        None,
                        None,
                    );
                    return err_result(
                        "confirmation_required",
                        if err == crate::remote::consent::RemotePermitError::Unverified {
                            "This client cannot verify one-time user confirmation reliably. Operation paused; read-only queries remain available."
                        } else {
                            "Operation was not approved by user."
                        },
                        Some(json!({"reasonId": err.reason_id(), "paused": true})),
                    );
                }
            };

            // 3. 消费许可前短暂加锁重读数据库：核实客户端未撤销、授权修订未漂移、资源模式未收紧
            let recheck = {
                let Ok(db) = ctx.db.lock() else {
                    return err_result("internal_error", "Database unavailable", None);
                };
                let Ok(Some(fresh_client)) = db.get_remote_client(&client.id) else {
                    return err_result("remote_unauthorized", "Client no longer exists", None);
                };
                let Ok(Some(fresh_asset)) = db.get_asset(asset_id) else {
                    return err_result("not_found", "Resource no longer exists", None);
                };
                if fresh_client.revoked || fresh_client.asset_grant(asset_id).is_none() {
                    Err(("remote_unauthorized", GuardReasonId::RemoteUnauthorized, "Authorization was revoked before execution", None))
                } else {
                    let fresh_fp = hash_secret(
                        &serde_json::to_string(&asset_policy_json(&fresh_asset, &env_id)).unwrap_or_default(),
                    );
                    permit
                        .consume(
                            &request_id,
                            &fresh_client.id,
                            fresh_client.revision,
                            &fresh_fp,
                            asset_id,
                            &input_digest,
                        )
                        .map_err(|err| {
                            (
                                "permit_invalidated",
                                GuardReasonId::ExecutionConsentUnverified,
                                "Resource mode or grant changed during confirmation; re-confirm before retrying.",
                                Some(err.reason_id()),
                            )
                        })
                }
            };
            if let Err((code, reason_id, msg, err_reason)) = recheck {
                record_op(
                    OperationDecision::Denied,
                    Some(reason_id),
                    ExecutionState::Denied,
                    None,
                    None,
                );
                return err_result(
                    code,
                    msg,
                    err_reason.map(|r| json!({"reasonId": r})),
                );
            }
        }
    }

    // 4. 在完全不持有数据库锁的情况下执行外部 SSH / CLI 命令
    let exec_req = InfraExecRequest {
        asset_id: asset_id.to_string(),
        env_id: env_id.clone(),
        entry: entry.to_string(),
        tool,
        args: cmd_args,
        timeout_sec: args.get("timeoutSec").and_then(Value::as_u64).unwrap_or(60).clamp(5, 300) as u32,
    };
    match ctx.infra_executor.execute(&exec_req) {
        Ok(out) => {
            let state = if out.timed_out {
                ExecutionState::Unknown
            } else if out.exit_code == Some(0) {
                ExecutionState::Succeeded
            } else {
                ExecutionState::Failed
            };
            record_op(
                OperationDecision::Allowed,
                None,
                state,
                out.exit_code,
                Some(out.duration_ms),
            );
            let summary_only = grant.return_scope == RemoteReturnScope::SummaryOnly;
            ok_result(json!({
                "assetId": asset_id,
                "exitCode": out.exit_code,
                "durationMs": out.duration_ms,
                "timedOut": out.timed_out,
                "stdout": if summary_only { Value::String("[omitted under summary-only return scope]".into()) } else { Value::String(sanitize_public_text(&out.stdout, 32 * 1024)) },
                "stderr": if summary_only { Value::String(String::new()) } else { Value::String(sanitize_public_text(&out.stderr, 8 * 1024)) },
                "returnScope": grant.return_scope
            }))
        }
        Err(e) => {
            record_op(
                OperationDecision::Allowed,
                Some(GuardReasonId::ExecutionUnavailable),
                ExecutionState::Failed,
                None,
                None,
            );
            err_result("execution_failed", &e, None)
        }
    }
}

fn handle_workspace_tool(
    ctx: &McpToolContext,
    client: &RemoteClient,
    tool_name: &str,
    args: &Value,
    supports_elicitation: bool,
    now_secs: i64,
) -> Value {
    let Some(project_id) = args.get("projectId").and_then(Value::as_str) else {
        return err_result("invalid_params", "projectId is required", None);
    };
    let Some(workspace_id) = args.get("workspaceId").and_then(Value::as_str) else {
        return err_result("invalid_params", "workspaceId is required", None);
    };
    let Some(grant) = client.project_grant(project_id).cloned() else {
        return err_result("remote_scope_restricted", "Project is not authorized for this client", None);
    };
    let task_id = args.get("taskId").and_then(Value::as_str).map(String::from);

    // 1. 短暂持锁读取项目、工作区权限与任务只读阶段，随后释放数据库锁
    let (project, ws, task_read_only_phase) = {
        let Ok(db) = ctx.db.lock() else {
            return err_result("internal_error", "Database unavailable", None);
        };
        let Ok(Some(project)) = db.get_project(project_id) else {
            return err_result("not_found", "Project not found", None);
        };
        let Some(ws) = project.workspaces.iter().find(|w| w.id == workspace_id).cloned() else {
            return err_result("not_found", "Workspace not found", None);
        };
        let ro_phase = task_id
            .as_deref()
            .and_then(|tid| db.get_task(tid).ok().flatten())
            .is_some_and(|t| t.read_only_phase);
        (project, ws, ro_phase)
    };

    if project.remote_access.delegate_only || grant.delegate_only || ws.remote_access.delegate_only {
        return err_result(
            "delegate_only_blocked",
            "Project is restricted to delegate-only; direct workspace tools are disabled.",
            Some(json!({"reasonId": "delegate-only-blocked"})),
        );
    }
    let (can_read, can_edit, can_exec) = project_allows_direct_ws(&project, &grant, &ws);
    let summary_only = project.remote_access.summary_only
        || grant.return_scope == RemoteReturnScope::SummaryOnly
        || ws.remote_access.summary_only;

    // Hub 模式下，本机工作区工具依赖桌面电脑在线：在线时通过双向认证 wss:// 透传，离线时明确告知需要电脑在线
    if let Some(bridge) = &ctx.desktop_bridge {
        let permitted = match tool_name {
            "ws_list_files" | "ws_search" | "ws_git_inspect" => can_read,
            "ws_read_file" => can_read && !summary_only,
            "ws_edit_file" => can_edit && !task_read_only_phase,
            "ws_exec" => can_exec && !task_read_only_phase,
            _ => false,
        };
        if !permitted {
            return err_result("remote_scope_restricted", "Workspace operation is not permitted", None);
        }
        if !bridge.is_desktop_online() {
            return err_result(
                "desktop_offline",
                "This workspace lives on your desktop computer, which is currently offline.",
                Some(json!({ "requiresDesktop": true, "workspaceId": ws.id })),
            );
        }
        return match bridge.forward_tool_call(&client.id, supports_elicitation, tool_name, args) {
            Ok(val) => val,
            Err(e) => err_result("desktop_passthrough_failed", &e, Some(json!({ "requiresDesktop": true }))),
        };
    }

    match tool_name {
        "ws_list_files" => {
            if !can_read {
                return err_result("remote_scope_restricted", "Workspace read access is not enabled", None);
            }
            let subpath = args.get("subpath").and_then(Value::as_str);
            let depth = args.get("maxDepth").and_then(Value::as_u64).unwrap_or(3) as usize;
            match workspace::ws_list_files_in(Some(&ctx.paths), &ws, subpath, depth) {
                Ok(out) => ok_result(serde_json::to_value(out).unwrap_or(json!({}))),
                Err(e) => err_result("workspace_error", &e.to_string(), None),
            }
        }
        "ws_read_file" => {
            if !can_read {
                return err_result("remote_scope_restricted", "Workspace read access is not enabled", None);
            }
            if summary_only {
                return err_result(
                    "summary_only_restricted",
                    "Raw source file reads are restricted under summary-only return scope.",
                    None,
                );
            }
            let Some(path) = args.get("path").and_then(Value::as_str) else {
                return err_result("invalid_params", "path is required", None);
            };
            let start = args.get("startLine").and_then(Value::as_u64).map(|v| v as usize);
            let end = args.get("endLine").and_then(Value::as_u64).map(|v| v as usize);
            match workspace::ws_read_file_in(Some(&ctx.paths), &ws, path, start, end) {
                Ok(out) => ok_result(serde_json::to_value(out).unwrap_or(json!({}))),
                Err(e) => err_result("workspace_blocked", &e.to_string(), None),
            }
        }
        "ws_search" => {
            if !can_read {
                return err_result("remote_scope_restricted", "Workspace read access is not enabled", None);
            }
            let Some(query) = args.get("query").and_then(Value::as_str) else {
                return err_result("invalid_params", "query is required", None);
            };
            let subpath = args.get("subpath").and_then(Value::as_str);
            let regex = args.get("regex").and_then(Value::as_bool).unwrap_or(false);
            match workspace::ws_search_in(Some(&ctx.paths), &ws, query, subpath, regex) {
                Ok(mut out) => {
                    if summary_only {
                        for hit in &mut out.hits {
                            hit.preview = "[omitted under summary-only scope]".into();
                        }
                    }
                    ok_result(serde_json::to_value(out).unwrap_or(json!({})))
                }
                Err(e) => err_result("workspace_error", &e.to_string(), None),
            }
        }
        "ws_git_inspect" => {
            if !can_read {
                return err_result("remote_scope_restricted", "Workspace read access is not enabled", None);
            }
            match workspace::ws_git_inspect_in(Some(&ctx.paths), &ws) {
                Ok(out) => ok_result(serde_json::to_value(out).unwrap_or(json!({}))),
                Err(e) => err_result("workspace_error", &e.to_string(), None),
            }
        }
        "ws_edit_file" => {
            if !can_edit {
                return err_result("remote_scope_restricted", "Workspace edit access is not enabled", None);
            }
            let Some(path) = args.get("path").and_then(Value::as_str) else {
                return err_result("invalid_params", "path is required", None);
            };
            let Some(new_content) = args.get("newContent").and_then(Value::as_str) else {
                return err_result("invalid_params", "newContent is required", None);
            };
            let dry_run = args.get("dryRunPatchOnly").and_then(Value::as_bool).unwrap_or(false);
            if !dry_run && task_read_only_phase {
                return err_result(
                    "read_only_phase_paused",
                    "Task is in read-only phase; confirm before editing workspace files.",
                    None,
                );
            }
            // confirm-changes 档位的实际写入必须取得单次确认（不持数据库锁等待确认，执行前重验最新授权）
            if !dry_run && ws.mode == Mode::ConfirmChanges {
                let req_id = crate::new_id("wreq");
                let content_hash = workspace::sha256_hex(new_content.as_bytes());
                let input_digest = hash_secret(&format!("{project_id}|{workspace_id}|{path}|{content_hash}"));
                let prompt = RemoteConsentPrompt {
                    request_id: req_id.clone(),
                    client_id: client.id.clone(),
                    risk_level: "workspace-edit".into(),
                    target_name: ws.label.clone().unwrap_or_else(|| ws.id.clone()),
                    action_summary: format!("Edit workspace file {path}"),
                    impact_summary: "Workspace is in confirm-changes mode".into(),
                    grant_revision: client.revision,
                    input_digest: input_digest.clone(),
                };
                let permit = match RemoteLaunchPermit::authorize(
                    &prompt,
                    "ws-confirm",
                    workspace_id,
                    supports_elicitation,
                    ctx.consent_verifier.as_ref(),
                ) {
                    Ok(p) => p,
                    Err(e) => {
                        return err_result(
                            "confirmation_required",
                            "Workspace edit requires verified one-time user confirmation.",
                            Some(json!({"reasonId": e.reason_id(), "paused": true})),
                        );
                    }
                };
                let recheck = {
                    let Ok(db) = ctx.db.lock() else {
                        return err_result("internal_error", "Database unavailable", None);
                    };
                    let Ok(Some(fresh_client)) = db.get_remote_client(&client.id) else {
                        return err_result("remote_unauthorized", "Client no longer exists", None);
                    };
                    let Ok(Some(fresh_prj)) = db.get_project(project_id) else {
                        return err_result("not_found", "Project no longer exists", None);
                    };
                    let Some(fresh_ws) = fresh_prj.workspaces.iter().find(|w| w.id == workspace_id) else {
                        return err_result("not_found", "Workspace no longer exists", None);
                    };
                    let Some(fresh_grant) = fresh_client.project_grant(project_id) else {
                        return err_result("remote_unauthorized", "Project authorization was revoked", None);
                    };
                    let (_, still_edit, _) = project_allows_direct_ws(&fresh_prj, fresh_grant, fresh_ws);
                    if fresh_client.revoked || !still_edit {
                        Err("remote_unauthorized")
                    } else {
                        permit
                            .consume(
                                &req_id,
                                &fresh_client.id,
                                fresh_client.revision,
                                "ws-confirm",
                                workspace_id,
                                &input_digest,
                            )
                            .map_err(|_| "permit_invalidated")
                    }
                };
                if let Err(code) = recheck {
                    return err_result(code, "Confirmation expired or authorization changed", None);
                }
            }
            let edit_req = WorkspaceEditRequest {
                rel_path: path.to_string(),
                expected_sha256: args.get("expectedSha256").and_then(Value::as_str).map(String::from),
                new_content: new_content.to_string(),
                dry_run_patch_only: dry_run,
            };
            match workspace::ws_edit_file_in(Some(&ctx.paths), &ws, &edit_req) {
                Ok(out) => {
                    let now_iso = crate::time::format_rfc3339(now_secs);
                    let op = Operation {
                        id: crate::new_id("op"),
                        asset_id: format!("project:{project_id}"),
                        env_id: ws.env_id.clone(),
                        at: now_iso.clone(),
                        session_id: format!("mcp:{}", client.id),
                        cwd: ws.label.clone().unwrap_or_else(|| ws.id.clone()),
                        command: format!("ws_edit_file {}", out.path),
                        decision: OperationDecision::Allowed,
                        reason_id: None,
                        risk_reason_id: None,
                        source: Some(OperationSource::RemoteMcp),
                        caller: Some(client_caller(client)),
                        checked: Some(true),
                        execution_state: Some(ExecutionState::Succeeded),
                        request_id: None,
                        epoch: None,
                        exit_code: Some(0),
                        duration_ms: Some(1),
                        client_id: Some(client.id.clone()),
                        client_name: Some(client.name.clone()),
                        task_id: task_id.clone(),
                        run_id: None,
                        workspace_id: Some(ws.id.clone()),
                        diff: Some(out.unified_diff.clone()),
                        return_scope: Some(if summary_only {
                            RemoteReturnScope::SummaryOnly
                        } else {
                            RemoteReturnScope::Full
                        }),
                    };
                    if let Ok(db) = ctx.db.lock() {
                        let _ = db.add_operation(&op);
                        link_operation_to_task(&db, task_id.as_deref(), &op);
                        if let Some(tid) = &task_id
                            && let Ok(Some(mut t)) = db.get_task(tid)
                        {
                            t.workspace_diffs.push(TaskFileDiff {
                                id: crate::new_id("diff"),
                                workspace_id: ws.id.clone(),
                                file_path: out.path.clone(),
                                unified_diff: out.unified_diff.clone(),
                                patch_state: out.patch_state,
                                lines_added: out.lines_added,
                                lines_removed: out.lines_removed,
                                verified_hash: Some(out.after_hash.clone()),
                                run_id: None,
                                created_at: now_iso.clone(),
                            });
                            if out.patch_state == crate::model::task::PatchApplyState::WorkspaceApplied {
                                t.delivery.code_change = crate::model::task::TaskDeliveryStep {
                                    status: crate::model::task::DeliveryStepStatus::Passed,
                                    summary: Some(format!(
                                        "Applied edit to {} (+{}/-{})",
                                        out.path, out.lines_added, out.lines_removed
                                    )),
                                    evidence: Some(out.after_hash.clone()),
                                    verified_at: Some(now_iso),
                                };
                            }
                            t.revision += 1;
                            let _ = db.upsert_task(&t);
                        }
                    }
                    let mut resp = serde_json::to_value(&out).unwrap_or(json!({}));
                    if summary_only {
                        resp["unifiedDiff"] = Value::String("[omitted under summary-only scope]".into());
                    }
                    ok_result(resp)
                }
                Err(e) => err_result("workspace_edit_failed", &e.to_string(), None),
            }
        }
        "ws_exec" => {
            if !can_exec {
                return err_result("remote_scope_restricted", "Workspace command execution is not enabled", None);
            }
            let Some(program) = args.get("program").and_then(Value::as_str) else {
                return err_result("invalid_params", "program is required", None);
            };
            let cmd_args: Vec<String> = args
                .get("args")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
                .unwrap_or_default();
            let class = workspace::classify_workspace_command(program, &cmd_args);
            if class == WorkspaceExecClass::RedlineDenied {
                return err_result("workspace_command_denied", "Command is not permitted in workspace sandbox", None);
            }
            if class == WorkspaceExecClass::Mutation && task_read_only_phase {
                return err_result(
                    "read_only_phase_paused",
                    "Task is in read-only phase; confirm before running mutating workspace commands.",
                    None,
                );
            }
            if class == WorkspaceExecClass::Mutation && ws.mode == Mode::ConfirmChanges {
                let req_id = crate::new_id("wexec");
                let input_digest = hash_secret(&format!("{project_id}|{workspace_id}|{program}|{}", cmd_args.join(" ")));
                let prompt = RemoteConsentPrompt {
                    request_id: req_id.clone(),
                    client_id: client.id.clone(),
                    risk_level: "workspace-exec".into(),
                    target_name: ws.label.clone().unwrap_or_else(|| ws.id.clone()),
                    action_summary: format!("{program} {}", cmd_args.join(" ")),
                    impact_summary: "Workspace mutation command requires one-time confirmation".into(),
                    grant_revision: client.revision,
                    input_digest: input_digest.clone(),
                };
                let permit = match RemoteLaunchPermit::authorize(
                    &prompt,
                    "ws-exec",
                    workspace_id,
                    supports_elicitation,
                    ctx.consent_verifier.as_ref(),
                ) {
                    Ok(p) => p,
                    Err(e) => {
                        return err_result(
                            "confirmation_required",
                            "Workspace command requires verified one-time user confirmation.",
                            Some(json!({"reasonId": e.reason_id(), "paused": true})),
                        );
                    }
                };
                let recheck = {
                    let Ok(db) = ctx.db.lock() else {
                        return err_result("internal_error", "Database unavailable", None);
                    };
                    let Ok(Some(fresh_client)) = db.get_remote_client(&client.id) else {
                        return err_result("remote_unauthorized", "Client no longer exists", None);
                    };
                    let Ok(Some(fresh_prj)) = db.get_project(project_id) else {
                        return err_result("not_found", "Project no longer exists", None);
                    };
                    let Some(fresh_ws) = fresh_prj.workspaces.iter().find(|w| w.id == workspace_id) else {
                        return err_result("not_found", "Workspace no longer exists", None);
                    };
                    let Some(fresh_grant) = fresh_client.project_grant(project_id) else {
                        return err_result("remote_unauthorized", "Project authorization was revoked", None);
                    };
                    let (_, _, still_exec) = project_allows_direct_ws(&fresh_prj, fresh_grant, fresh_ws);
                    if fresh_client.revoked || !still_exec {
                        Err("remote_unauthorized")
                    } else {
                        permit
                            .consume(
                                &req_id,
                                &fresh_client.id,
                                fresh_client.revision,
                                "ws-exec",
                                workspace_id,
                                &input_digest,
                            )
                            .map_err(|_| "permit_invalidated")
                    }
                };
                if let Err(code) = recheck {
                    return err_result(code, "Confirmation expired or authorization changed", None);
                }
            }
            match workspace::ws_exec_in(Some(&ctx.paths), &ws, program, &cmd_args) {
                Ok(mut out) => {
                    let now_iso = crate::time::format_rfc3339(now_secs);
                    let cmd_display = sanitize_public_text(&format!("{program} {}", cmd_args.join(" ")), 512);
                    let op = Operation {
                        id: crate::new_id("op"),
                        asset_id: format!("project:{project_id}"),
                        env_id: ws.env_id.clone(),
                        at: now_iso.clone(),
                        session_id: format!("mcp:{}", client.id),
                        cwd: ws.label.clone().unwrap_or_else(|| ws.id.clone()),
                        command: cmd_display.clone(),
                        decision: OperationDecision::Allowed,
                        reason_id: None,
                        risk_reason_id: None,
                        source: Some(OperationSource::RemoteMcp),
                        caller: Some(client_caller(client)),
                        checked: Some(true),
                        execution_state: Some(if out.exit_code == Some(0) {
                            ExecutionState::Succeeded
                        } else {
                            ExecutionState::Failed
                        }),
                        request_id: None,
                        epoch: None,
                        exit_code: out.exit_code,
                        duration_ms: Some(out.duration_ms),
                        client_id: Some(client.id.clone()),
                        client_name: Some(client.name.clone()),
                        task_id: task_id.clone(),
                        run_id: None,
                        workspace_id: Some(ws.id.clone()),
                        diff: None,
                        return_scope: Some(if summary_only {
                            RemoteReturnScope::SummaryOnly
                        } else {
                            RemoteReturnScope::Full
                        }),
                    };
                    if let Ok(db) = ctx.db.lock() {
                        let _ = db.add_operation(&op);
                        link_operation_to_task(&db, task_id.as_deref(), &op);
                        // 仅当运行的是实际测试/构建/检查命令时才写入 test_build 交付证据（排除 git status 等普通命令）
                        if workspace::is_test_or_build_command(program, &cmd_args)
                            && let Some(tid) = &task_id
                            && let Ok(Some(mut t)) = db.get_task(tid)
                        {
                            let passed = out.exit_code == Some(0);
                            t.delivery.test_build = crate::model::task::TaskDeliveryStep {
                                status: if passed {
                                    crate::model::task::DeliveryStepStatus::Passed
                                } else {
                                    crate::model::task::DeliveryStepStatus::Failed
                                },
                                summary: Some(format!("{cmd_display} exited with {:?}", out.exit_code)),
                                evidence: Some(format!("op:{} ({}ms)", op.id, out.duration_ms)),
                                verified_at: Some(now_iso),
                            };
                            t.revision += 1;
                            let _ = db.upsert_task(&t);
                        }
                    }
                    if summary_only {
                        out.stdout = "[omitted under summary-only scope]".into();
                        out.stderr = String::new();
                    }
                    ok_result(serde_json::to_value(out).unwrap_or(json!({})))
                }
                Err(e) => err_result("workspace_exec_failed", &e.to_string(), None),
            }
        }
        _ => err_result("tool_not_found", "Unknown workspace tool", None),
    }
}

fn handle_execution_options(db: &Db, client: &RemoteClient, args: &Value) -> Value {
    let global = db.get_execution_config().unwrap_or_default();
    let executors = db.list_executors().unwrap_or_default();
    let project_id = args.get("projectId").and_then(Value::as_str);
    let project = project_id.and_then(|pid| db.get_project(pid).ok().flatten());
    let grant = project_id.and_then(|pid| client.project_grant(pid));

    let direct_authorized = match (&project, grant) {
        (Some(p), Some(g)) => {
            !p.remote_access.delegate_only
                && !g.delegate_only
                && (g.allow_ws_read
                    || g.allow_ws_edit
                    || g.allow_ws_exec
                    || client.asset_grants.iter().any(|a| a.allow_query || a.allow_change))
        }
        _ => client.asset_grants.iter().any(|a| a.allow_query || a.allow_change),
    };

    let explicit_mode = match args.get("explicitMode").and_then(Value::as_str) {
        Some("direct") => Some(ExecutionModeChoice::Direct),
        Some("delegate") => Some(ExecutionModeChoice::Delegate),
        _ => None,
    };
    let resolution = resolve_execution(
        &global,
        project.as_ref(),
        grant,
        &executors,
        &ExecutionDecisionContext {
            explicit_mode,
            explicit_executor_id: args.get("explicitExecutorId").and_then(Value::as_str).map(String::from),
            explicit_device_id: args.get("explicitDeviceId").and_then(Value::as_str).map(String::from),
            is_plain_read_only_query: args
                .get("isPlainReadOnlyQuery")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            read_only_phase: args
                .get("readOnlyPhase")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            direct_authorized,
            remember_for_project: false,
        },
    );
    ok_result(serde_json::to_value(resolution).unwrap_or(json!({})))
}

fn handle_remember_preference(
    db: &Db,
    client: &RemoteClient,
    args: &Value,
    now_secs: i64,
) -> Value {
    let explicit_intent = args
        .get("explicitUserIntent")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !explicit_intent {
        return err_result(
            "preference_intent_required",
            "Saving a project execution preference requires explicit user opt-in.",
            Some(json!({"preferenceSaved": false})),
        );
    }
    let Some(project_id) = args.get("projectId").and_then(Value::as_str) else {
        return err_result("invalid_params", "projectId is required", Some(json!({"preferenceSaved": false})));
    };
    if client.project_grant(project_id).is_none() {
        return err_result("remote_scope_restricted", "Project is not authorized for this client", Some(json!({"preferenceSaved": false})));
    }
    let Ok(Some(mut project)) = db.get_project(project_id) else {
        return err_result("not_found", "Project not found", Some(json!({"preferenceSaved": false})));
    };
    if let Some(expected) = args.get("expectedRevision").and_then(Value::as_u64)
        && project.revision != expected
    {
        return err_result(
            "project_stale",
            "Project changed concurrently; current one-time choice still applies, retry saving preference if needed.",
            Some(json!({"preferenceSaved": false, "actualRevision": project.revision})),
        );
    }
    let mode = match args.get("mode") {
        Some(Value::String(s)) => match s.as_str() {
            "ask-as-needed" => Some(ExecutionPreference::AskAsNeeded),
            "prefer-direct" => Some(ExecutionPreference::PreferDirect),
            "prefer-delegate" => Some(ExecutionPreference::PreferDelegate),
            _ => return err_result("invalid_params", "Invalid execution preference", None),
        },
        _ => None,
    };
    project.execution_pref = ProjectExecutionPreference {
        mode,
        default_device_id: args.get("defaultDeviceId").and_then(Value::as_str).map(String::from),
        default_executor_id: args.get("defaultExecutorId").and_then(Value::as_str).map(String::from),
    };
    project.revision += 1;
    project.updated_at = crate::time::format_rfc3339(now_secs);
    if let Err(e) = db.upsert_project(&project) {
        return err_result("save_failed", &e.to_string(), Some(json!({"preferenceSaved": false})));
    }
    ok_result(json!({
        "preferenceSaved": true,
        "projectId": project.id,
        "projectName": project.name,
        "revision": project.revision,
        "executionPref": project.execution_pref
    }))
}

fn handle_task_delegate(
    ctx: &McpToolContext,
    db: &Db,
    client: &RemoteClient,
    args: &Value,
    now_secs: i64,
) -> Value {
    let project_id = args.get("projectId").and_then(Value::as_str).map(String::from);
    let mut return_scope = RemoteReturnScope::Full;
    if let Some(pid) = &project_id {
        let Some(grant) = client.project_grant(pid) else {
            return err_result("remote_scope_restricted", "Project is not authorized for delegation", None);
        };
        if !grant.allow_delegate {
            return err_result("delegation_disabled", "Delegation is not authorized on this project", None);
        }
        return_scope = grant.return_scope;
    }
    let Some(title) = args.get("title").and_then(Value::as_str) else {
        return err_result("invalid_params", "title is required", None);
    };
    let Some(executor_id) = args.get("executorId").and_then(Value::as_str) else {
        return err_result("invalid_params", "executorId is required", None);
    };
    let asset_ids: Vec<String> = args
        .get("assetIds")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
        .unwrap_or_default();
    if asset_ids.iter().any(|aid| client.asset_grant(aid).is_none()) {
        return err_result("remote_scope_restricted", "One or more assets are not authorized", None);
    }

    let req = DelegateTaskRequest {
        task_id: args.get("taskId").and_then(Value::as_str).map(String::from),
        expected_revision: args.get("expectedRevision").and_then(Value::as_u64),
        idempotency_key: args.get("idempotencyKey").and_then(Value::as_str).map(String::from),
        project_id,
        title: title.to_string(),
        goal: args.get("goal").and_then(Value::as_str).map(String::from),
        asset_ids,
        workspace_id: args.get("workspaceId").and_then(Value::as_str).map(String::from),
        executor_id: executor_id.to_string(),
        initiator: Some(client_caller(client)),
        client_id: Some(client.id.clone()),
        return_scope: Some(return_scope),
        read_only_phase: args.get("readOnlyPhase").and_then(Value::as_bool).unwrap_or(false),
        wait_for_device: args.get("waitForDevice").and_then(Value::as_bool).unwrap_or(false),
    };
    match ctx.delegation.delegate_task(&ctx.paths, db, req, now_secs) {
        Ok(task) => {
            let projects = db.list_projects().unwrap_or_default();
            let eff = effective_task_return_scope(client, &projects, &task);
            ok_result(serde_json::to_value(sanitize_task_for_return_scope(&task, eff)).unwrap_or(json!({})))
        }
        Err(e) => err_result("delegate_failed", &e.to_string(), None),
    }
}

fn handle_task_status(
    ctx: &McpToolContext,
    db: &Db,
    client: &RemoteClient,
    args: &Value,
    now_secs: i64,
) -> Value {
    let Some(task_id) = args.get("taskId").and_then(Value::as_str) else {
        return err_result("invalid_params", "taskId is required", None);
    };
    let current = if ctx.desktop_bridge.is_some() {
        db.require_task(task_id)
    } else {
        ctx.delegation.refresh_task_run_with_paths(Some(&ctx.paths), db, task_id, now_secs)
    };
    let task = match current {
        Ok(t) => t,
        Err(e) => return err_result("not_found", &e.to_string(), None),
    };
    let projects = db.list_projects().unwrap_or_default();
    let scope = client_visibility(client);
    if !tasks::task_visible(&task, &scope, &projects)
        && task.client_id.as_deref() != Some(client.id.as_str())
    {
        return err_result("remote_scope_restricted", "Task is outside authorized scope", None);
    }
    if let Some(pid) = &task.project_id
        && client.project_grant(pid).is_none()
    {
        return err_result("remote_scope_restricted", "Task project is no longer authorized", None);
    }
    let eff = effective_task_return_scope(client, &projects, &task);
    ok_result(serde_json::to_value(sanitize_task_for_return_scope(&task, eff)).unwrap_or(json!({})))
}

fn handle_task_switch(
    ctx: &McpToolContext,
    db: &Db,
    client: &RemoteClient,
    args: &Value,
    now_secs: i64,
) -> Value {
    let Some(task_id) = args.get("taskId").and_then(Value::as_str) else {
        return err_result("invalid_params", "taskId is required", None);
    };
    let mode = match args.get("mode").and_then(Value::as_str) {
        Some("direct") => ExecutionModeChoice::Direct,
        Some("delegate") => ExecutionModeChoice::Delegate,
        _ => return err_result("invalid_params", "mode must be direct or delegate", None),
    };
    let projects = db.list_projects().unwrap_or_default();
    let Ok(existing) = db.require_task(task_id) else {
        return err_result("not_found", "Task not found", None);
    };
    let scope = client_visibility(client);
    if !tasks::task_visible(&existing, &scope, &projects)
        && existing.client_id.as_deref() != Some(client.id.as_str())
    {
        return err_result("remote_scope_restricted", "Task is outside authorized scope", None);
    }
    if let Some(pid) = &existing.project_id {
        let Some(grant) = client.project_grant(pid) else {
            return err_result("remote_scope_restricted", "Task project is no longer authorized", None);
        };
        if mode == ExecutionModeChoice::Delegate && !grant.allow_delegate {
            return err_result("delegation_disabled", "Delegation is not authorized on this project", None);
        }
        if mode == ExecutionModeChoice::Direct && grant.delegate_only {
            return err_result("remote_scope_restricted", "Project grant is delegate-only", None);
        }
    }
    let workspace_id = args.get("workspaceId").and_then(Value::as_str).map(String::from);
    let req = SwitchTaskExecutorRequest {
        task_id: task_id.to_string(),
        expected_revision: args.get("expectedRevision").and_then(Value::as_u64),
        mode,
        executor_id: args.get("executorId").and_then(Value::as_str).map(String::from),
        reason: args.get("reason").and_then(Value::as_str).map(String::from),
        idempotency_key: args.get("idempotencyKey").and_then(Value::as_str).map(String::from),
    };
    match ctx
        .delegation
        .switch_task_executor_in_workspace(&ctx.paths, db, req, workspace_id, now_secs)
    {
        Ok(task) => {
            let eff = effective_task_return_scope(client, &projects, &task);
            ok_result(serde_json::to_value(sanitize_task_for_return_scope(&task, eff)).unwrap_or(json!({})))
        }
        Err(e) => err_result("switch_failed", &e.to_string(), None),
    }
}

fn handle_task_cancel(
    ctx: &McpToolContext,
    db: &Db,
    client: &RemoteClient,
    args: &Value,
    now_secs: i64,
) -> Value {
    let Some(task_id) = args.get("taskId").and_then(Value::as_str) else {
        return err_result("invalid_params", "taskId is required", None);
    };
    let projects = db.list_projects().unwrap_or_default();
    let Ok(existing) = db.require_task(task_id) else {
        return err_result("not_found", "Task not found", None);
    };
    let scope = client_visibility(client);
    if !tasks::task_visible(&existing, &scope, &projects)
        && existing.client_id.as_deref() != Some(client.id.as_str())
    {
        return err_result("remote_scope_restricted", "Task is outside authorized scope", None);
    }
    if let Some(pid) = &existing.project_id
        && client.project_grant(pid).is_none()
    {
        return err_result("remote_scope_restricted", "Task project is no longer authorized", None);
    }
    let req = CancelTaskRunRequest {
        task_id: task_id.to_string(),
        expected_revision: args.get("expectedRevision").and_then(Value::as_u64),
        reason: args.get("reason").and_then(Value::as_str).map(String::from),
    };
    match ctx
        .delegation
        .cancel_task_run_with_paths(Some(&ctx.paths), db, req, now_secs)
    {
        Ok(task) => {
            let eff = effective_task_return_scope(client, &projects, &task);
            ok_result(serde_json::to_value(sanitize_task_for_return_scope(&task, eff)).unwrap_or(json!({})))
        }
        Err(e) => err_result("cancel_failed", &e.to_string(), None),
    }
}

fn parse_guard_reason(raw: &str) -> Option<GuardReasonId> {
    serde_json::from_value(Value::String(raw.to_string())).ok()
}
