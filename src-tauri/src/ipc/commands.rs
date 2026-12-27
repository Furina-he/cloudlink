//! IPC entry points. Arguments retain Tauri's default camelCase mapping.
//! All backend work runs outside the async event loop, including database reads.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::Serialize;
use tauri::State;

use super::backend::Backend;
use super::requests::{CliRequest, CopyKeyRequest, DeleteOptions, MergeNote, SettingsPatch, TerminalRequest};
use crate::error::{AppError, Result};
use crate::model::asset::{
    Asset, AssetInput, CliEnvState, CliScopeItem, CliSetupRequest, CliSetupStarted, CloudScopeSaveRequest, ImportHost,
    Mode,
};
use crate::model::compile::{CompilePreview, CompileStatus, PreviewRequest, Relation, SkillConfig};
use crate::model::connection::{ConnectionTestRequest, KeyCheck, KeyCheckRequest};
use crate::model::delegation::{
    CancelTaskRunRequest, DelegateTaskRequest, ExecutionOverview, Executor, SetExecutorEnabledRequest,
    SwitchTaskExecutorRequest, UpdateExecutionConfigRequest, UpdateProjectExecutionPrefRequest,
    UpdateProjectRemoteAccessRequest,
};
use crate::model::delivery::{AddCustomTargetRequest, Delivery, Inclusion, Target};
use crate::model::env::{EnvId, Environment, SshConfigStatus, SshHostList};
use crate::model::execution::RuntimeStatus;
use crate::model::github::{GithubScopeRequest, GithubScopeResult, GithubScopeSaveRequest};
use crate::model::guard::{GuardRules, GuardStatus, Operation, OperationQuery};
use crate::model::hub::{
    DeployHubRequest, DeployHubResult, HubOverview, PairHubRequest, RegisterRemoteExecutorRequest,
    ResolveHubConflictRequest, SaveOfflineCloudAdapterRequest, SetOfflineServerAccessRequest,
    VerifyRemoteExecutorRequest,
};
use crate::model::memory::{
    MemoryEntry, MemoryEntryDetail, MemoryEntryInput, MemoryGraphSnapshot, MemoryLink, MemoryLinkInput,
    MemoryMaintenanceRequest, MemoryNodeKind, MemoryOverview, MemoryRevertRequest, MemoryRevision, MemorySearchQuery,
    MemorySearchResult, PromoteLegacyNoteRequest,
};
use crate::model::misc::{ActivityItem, ActivityQuery, DeleteResult, SaveResult, Settings, UpdateStatus};
use crate::model::monitor::{
    ConfirmCloudLinkRequest, EndpointOverviewItem, HostSample, InstallMonitorRequest, MonitorActionResult,
    MonitorAlert, MonitorAlertPrefs, MonitorCloudLink, MonitorEndpoint, MonitorEventRelatedContext,
    MonitorHistoryQuery, MonitorHistoryResponse, MonitorHubSyncConfig, SaveMonitorEndpointRequest, ServerMonitorStatus,
    ServiceHealthSnapshot, ServiceLogsRequest, ServiceLogsResponse, SetMonitorHubSyncRequest, SetWatchedServiceRequest,
    SyncMonitorRequest, SyncMonitorResult, UninstallMonitorRequest, UpdateDockerEventsConfigRequest,
    UpdateMonitorAlertPrefsRequest, UpdateMonitorPolicyRequest, WatchedServiceEntry,
};
use crate::model::notes::AgentNote;
use crate::model::project::{
    Project, ProjectDeleteResult, ProjectDiscoverRequest, ProjectDiscoverResult, ProjectInput, ProjectSaveResult,
};
use crate::model::remote::{
    CopyDirectUrlResult, CreateDirectUrlRequest, CreateRemoteClientRequest, CreateRemoteClientResult, RemoteClient,
    RemoteConfigPatch, RemoteOverview, RemoteRevokeAllResult, ResetDirectUrlResult, SetAssetRemoteGrantRequest,
    TestRemoteClientResult, UpdateRemoteClientGrantsRequest,
};
use crate::model::task::{Task, TaskDetail, TaskInput, TaskQuery, TaskStatusUpdateRequest};

/// 冷启动时先等后台的启动工作做完（`startup.rs`）：环境检测、Agent 目标、第一次对账和修改锁都在它后面。
/// 等待发生在阻塞线程池里，不占 async 运行时的工作线程
async fn blocking<T, F>(state: State<'_, Arc<Backend>>, work: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce(&Arc<Backend>) -> Result<T> + Send + 'static,
{
    run(state, true, work).await
}

/// 首屏要用、只读数据库或静态内容的命令不等启动工作；它们不碰运行环境，也不拿修改锁
async fn early<T, F>(state: State<'_, Arc<Backend>>, work: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce(&Arc<Backend>) -> Result<T> + Send + 'static,
{
    run(state, false, work).await
}

async fn run<T, F>(state: State<'_, Arc<Backend>>, wait: bool, work: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce(&Arc<Backend>) -> Result<T> + Send + 'static,
{
    let backend = Arc::clone(state.inner());
    tokio::task::spawn_blocking(move || {
        if wait {
            backend.wait_for_startup();
        }
        work(&backend)
    })
    .await
    .map_err(|_| AppError::internal("IPC background task unavailable"))?
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionTestStarted {
    test_id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeStarted {
    run_id: String,
}

#[derive(Serialize)]
pub struct CopiedKey {
    path: String,
}

#[tauri::command]
pub async fn detect_environments(state: State<'_, Arc<Backend>>) -> Result<Vec<Environment>> {
    blocking(state, |backend| backend.detect_environments()).await
}

#[tauri::command]
pub async fn list_ssh_hosts(state: State<'_, Arc<Backend>>, env_id: Option<EnvId>) -> Result<SshHostList> {
    blocking(state, move |backend| backend.list_ssh_hosts(env_id.as_ref())).await
}

#[tauri::command]
pub async fn list_assets(state: State<'_, Arc<Backend>>) -> Result<Vec<Asset>> {
    early(state, |backend| backend.list_assets()).await
}

#[tauri::command]
pub async fn save_asset(state: State<'_, Arc<Backend>>, input: AssetInput) -> Result<SaveResult> {
    blocking(state, move |backend| backend.save_asset(input)).await
}

#[tauri::command]
pub async fn delete_asset(state: State<'_, Arc<Backend>>, id: String, opts: DeleteOptions) -> Result<DeleteResult> {
    blocking(state, move |backend| {
        backend.delete_asset(&id, opts.remove_generated_key)
    })
    .await
}

#[tauri::command]
pub async fn list_projects(state: State<'_, Arc<Backend>>) -> Result<Vec<Project>> {
    early(state, |backend| backend.list_projects()).await
}

#[tauri::command]
pub async fn discover_project_candidates(
    state: State<'_, Arc<Backend>>,
    req: ProjectDiscoverRequest,
) -> Result<ProjectDiscoverResult> {
    blocking(state, move |backend| backend.discover_project_candidates(req)).await
}

#[tauri::command]
pub async fn save_project(state: State<'_, Arc<Backend>>, input: ProjectInput) -> Result<ProjectSaveResult> {
    blocking(state, move |backend| backend.save_project(input)).await
}

#[tauri::command]
pub async fn verify_project(state: State<'_, Arc<Backend>>, id: String) -> Result<ProjectSaveResult> {
    blocking(state, move |backend| backend.verify_project(&id)).await
}

#[tauri::command]
pub async fn delete_project(state: State<'_, Arc<Backend>>, id: String) -> Result<ProjectDeleteResult> {
    blocking(state, move |backend| backend.delete_project(&id)).await
}

#[tauri::command]
pub async fn import_hosts(
    state: State<'_, Arc<Backend>>,
    hosts: Vec<ImportHost>,
    probe_after: bool,
) -> Result<Vec<Asset>> {
    blocking(state, move |backend| backend.import_hosts(hosts, probe_after)).await
}

#[tauri::command]
pub async fn test_connection(
    state: State<'_, Arc<Backend>>,
    req: ConnectionTestRequest,
) -> Result<ConnectionTestStarted> {
    blocking(state, move |backend| {
        backend.start_test(req).map(|test_id| ConnectionTestStarted { test_id })
    })
    .await
}

#[tauri::command]
pub async fn cancel_connection_test(state: State<'_, Arc<Backend>>, test_id: String) -> Result<()> {
    blocking(state, move |backend| backend.cancel_connection_test(&test_id)).await
}

#[tauri::command]
pub async fn trust_host_key(state: State<'_, Arc<Backend>>, test_id: String, fingerprint: String) -> Result<()> {
    blocking(state, move |backend| backend.trust_host_key(&test_id, &fingerprint)).await
}

#[tauri::command]
pub async fn set_password(state: State<'_, Arc<Backend>>, asset_id: String, password: Option<String>) -> Result<()> {
    blocking(state, move |backend| backend.set_password(&asset_id, password)).await
}

#[tauri::command]
pub async fn get_saved_password(state: State<'_, Arc<Backend>>, asset_id: String) -> Result<Option<String>> {
    blocking(state, move |backend| backend.get_saved_password(&asset_id)).await
}

#[tauri::command]
pub async fn convert_to_key_auth(state: State<'_, Arc<Backend>>, asset_id: String) -> Result<Asset> {
    blocking(state, move |backend| backend.convert_to_key_auth(&asset_id)).await
}

#[tauri::command]
pub async fn copy_key_to_wsl(state: State<'_, Arc<Backend>>, req: CopyKeyRequest) -> Result<CopiedKey> {
    blocking(state, move |backend| {
        backend
            .copy_key_to_wsl(&req.source, &req.env_id)
            .map(|path| CopiedKey { path })
    })
    .await
}

#[tauri::command]
pub async fn copy_key_to_ssh_dir(state: State<'_, Arc<Backend>>, req: CopyKeyRequest) -> Result<CopiedKey> {
    blocking(state, move |backend| {
        backend
            .copy_key_to_ssh_dir(&req.source, &req.env_id)
            .map(|path| CopiedKey { path })
    })
    .await
}

#[tauri::command]
pub async fn check_key(state: State<'_, Arc<Backend>>, req: KeyCheckRequest) -> Result<KeyCheck> {
    blocking(state, move |backend| backend.check_key(&req)).await
}

#[tauri::command]
pub async fn list_relations(state: State<'_, Arc<Backend>>) -> Result<Vec<Relation>> {
    blocking(state, |backend| backend.list_relations()).await
}

#[tauri::command]
pub async fn get_ssh_config_status(state: State<'_, Arc<Backend>>) -> Result<Vec<SshConfigStatus>> {
    blocking(state, |backend| backend.get_ssh_config_status()).await
}

#[tauri::command]
pub async fn add_ssh_include(state: State<'_, Arc<Backend>>, env_id: EnvId) -> Result<SshConfigStatus> {
    blocking(state, move |backend| backend.add_ssh_include(&env_id)).await
}

#[tauri::command]
pub async fn set_distribute(
    state: State<'_, Arc<Backend>>,
    asset_id: String,
    agent_key: String,
    on: bool,
) -> Result<crate::model::misc::DistributeResult> {
    blocking(state, move |backend| backend.set_distribute(&asset_id, &agent_key, on)).await
}

#[tauri::command]
pub async fn set_distribute_many(
    state: State<'_, Arc<Backend>>,
    asset_id: String,
    agent_keys: Vec<String>,
    on: bool,
) -> Result<crate::model::misc::DistributeResult> {
    blocking(state, move |backend| {
        backend.set_distribute_many(&asset_id, &agent_keys, on)
    })
    .await
}

#[tauri::command]
pub async fn set_mode(state: State<'_, Arc<Backend>>, asset_id: String, mode: Mode) -> Result<SaveResult> {
    blocking(state, move |backend| backend.set_mode(&asset_id, mode)).await
}

#[tauri::command]
pub async fn all_read_only(state: State<'_, Arc<Backend>>) -> Result<Vec<String>> {
    blocking(state, |backend| backend.all_read_only()).await
}

#[tauri::command]
pub async fn detect_cli_environment(
    state: State<'_, Arc<Backend>>,
    req: CliRequest,
) -> Result<BTreeMap<EnvId, CliEnvState>> {
    blocking(state, move |backend| backend.detect_cli_environment(req)).await
}

#[tauri::command]
pub async fn start_cli_setup(state: State<'_, Arc<Backend>>, req: CliSetupRequest) -> Result<CliSetupStarted> {
    blocking(state, move |backend| backend.start_cli_setup(req)).await
}

#[tauri::command]
pub async fn refresh_cli_scope(state: State<'_, Arc<Backend>>, req: CliRequest) -> Result<Vec<CliScopeItem>> {
    blocking(state, move |backend| backend.refresh_cli_scope(req)).await
}

#[tauri::command]
pub async fn set_cli_scope(
    state: State<'_, Arc<Backend>>,
    asset_id: String,
    selected_ids: Vec<String>,
) -> Result<SaveResult> {
    blocking(state, move |backend| backend.set_cli_scope(&asset_id, &selected_ids)).await
}

#[tauri::command]
pub async fn save_cloud_scope(state: State<'_, Arc<Backend>>, req: CloudScopeSaveRequest) -> Result<SaveResult> {
    blocking(state, move |backend| backend.save_cloud_scope(req)).await
}

#[tauri::command]
pub async fn get_github_scope(state: State<'_, Arc<Backend>>, req: GithubScopeRequest) -> Result<GithubScopeResult> {
    blocking(state, move |backend| backend.get_github_scope(req)).await
}

#[tauri::command]
pub async fn save_github_scope(state: State<'_, Arc<Backend>>, req: GithubScopeSaveRequest) -> Result<SaveResult> {
    blocking(state, move |backend| backend.save_github_scope(req)).await
}

#[tauri::command]
pub async fn get_runtime_status(state: State<'_, Arc<Backend>>) -> Result<RuntimeStatus> {
    early(state, |backend| backend.get_runtime_status()).await
}

#[tauri::command]
pub async fn open_env_terminal(state: State<'_, Arc<Backend>>, req: TerminalRequest) -> Result<()> {
    blocking(state, move |backend| {
        backend.cli.open_terminal(&backend.context(&req.env_id)?, &req.command)
    })
    .await
}

#[tauri::command]
pub async fn start_probe(state: State<'_, Arc<Backend>>, asset_id: String) -> Result<ProbeStarted> {
    blocking(state, move |backend| {
        backend.start_probe(&asset_id).map(|run_id| ProbeStarted { run_id })
    })
    .await
}

#[tauri::command]
pub async fn cancel_probe(state: State<'_, Arc<Backend>>, run_id: String) -> Result<()> {
    blocking(state, move |backend| backend.cancel_probe(&run_id)).await
}

#[tauri::command]
pub async fn confirm_probe_items(
    state: State<'_, Arc<Backend>>,
    run_id: String,
    change_ids: Vec<String>,
) -> Result<SaveResult> {
    blocking(state, move |backend| backend.confirm_probe_items(&run_id, &change_ids)).await
}

#[tauri::command]
pub async fn undo_probe(state: State<'_, Arc<Backend>>, run_id: String) -> Result<SaveResult> {
    blocking(state, move |backend| backend.undo_probe(&run_id)).await
}

#[tauri::command]
pub async fn get_skill_config(state: State<'_, Arc<Backend>>) -> Result<SkillConfig> {
    early(state, |backend| backend.get_skill_config()).await
}

#[tauri::command]
pub async fn save_skill_config(state: State<'_, Arc<Backend>>, input: SkillConfig) -> Result<Vec<CompileStatus>> {
    blocking(state, move |backend| backend.save_skill_config(input)).await
}

#[tauri::command]
pub async fn preview_skill(state: State<'_, Arc<Backend>>, req: PreviewRequest) -> Result<CompilePreview> {
    blocking(state, move |backend| backend.preview_skill(req)).await
}

#[tauri::command]
pub async fn get_compile_status(state: State<'_, Arc<Backend>>) -> Result<Vec<CompileStatus>> {
    blocking(state, |backend| backend.get_compile_status()).await
}

#[tauri::command]
pub async fn list_targets(state: State<'_, Arc<Backend>>) -> Result<Vec<Target>> {
    blocking(state, |backend| backend.list_targets()).await
}

#[tauri::command]
pub async fn set_target_enabled(state: State<'_, Arc<Backend>>, id: String, enabled: bool) -> Result<Target> {
    blocking(state, move |backend| backend.set_target_enabled(&id, enabled)).await
}

#[tauri::command]
pub async fn set_targets_enabled(
    state: State<'_, Arc<Backend>>,
    ids: Vec<String>,
    enabled: bool,
) -> Result<Vec<Target>> {
    blocking(state, move |backend| backend.set_targets_enabled(&ids, enabled)).await
}

#[tauri::command]
pub async fn add_custom_target(state: State<'_, Arc<Backend>>, req: AddCustomTargetRequest) -> Result<Target> {
    blocking(state, move |backend| backend.add_custom_target(req)).await
}

#[tauri::command]
pub async fn remove_custom_target(state: State<'_, Arc<Backend>>, id: String) -> Result<()> {
    blocking(state, move |backend| backend.remove_custom_target(&id)).await
}

#[tauri::command]
pub async fn list_inclusions(state: State<'_, Arc<Backend>>) -> Result<Vec<Inclusion>> {
    blocking(state, |backend| backend.list_inclusions()).await
}

#[tauri::command]
pub async fn list_deliveries(state: State<'_, Arc<Backend>>) -> Result<Vec<Delivery>> {
    blocking(state, |backend| backend.list_deliveries()).await
}

#[tauri::command]
pub async fn check_deliveries(state: State<'_, Arc<Backend>>) -> Result<Vec<Delivery>> {
    blocking(state, |backend| backend.check_deliveries()).await
}

#[tauri::command]
pub async fn take_over_target(state: State<'_, Arc<Backend>>, id: String) -> Result<Delivery> {
    blocking(state, move |backend| backend.take_over_target(&id)).await
}

#[tauri::command]
pub async fn undo_backup(state: State<'_, Arc<Backend>>, backup_id: String) -> Result<Target> {
    blocking(state, move |backend| backend.undo_backup(&backup_id)).await
}

#[tauri::command]
pub async fn remove_all_deliveries(state: State<'_, Arc<Backend>>) -> Result<()> {
    blocking(state, |backend| backend.remove_all_deliveries()).await
}

#[tauri::command]
pub async fn list_activity(state: State<'_, Arc<Backend>>, q: ActivityQuery) -> Result<Vec<ActivityItem>> {
    blocking(state, move |backend| backend.list_activity(q)).await
}

#[tauri::command]
pub async fn get_settings(state: State<'_, Arc<Backend>>) -> Result<Settings> {
    blocking(state, |backend| backend.get_settings()).await
}

#[tauri::command]
pub async fn update_settings(state: State<'_, Arc<Backend>>, patch: SettingsPatch) -> Result<Settings> {
    blocking(state, move |backend| backend.update_settings(patch)).await
}

#[tauri::command]
pub async fn get_probe_script(state: State<'_, Arc<Backend>>) -> Result<&'static str> {
    early(state, |_| Ok(crate::probe::SCRIPT)).await
}

#[tauri::command]
pub async fn get_guard_status(state: State<'_, Arc<Backend>>) -> Result<Vec<GuardStatus>> {
    blocking(state, |backend| backend.get_guard_status()).await
}

#[tauri::command]
pub async fn install_guard(state: State<'_, Arc<Backend>>, env_id: EnvId) -> Result<GuardStatus> {
    blocking(state, move |backend| backend.install_guard(&env_id)).await
}

#[tauri::command]
pub async fn remove_guard(state: State<'_, Arc<Backend>>, env_id: EnvId) -> Result<GuardStatus> {
    blocking(state, move |backend| backend.remove_guard(&env_id)).await
}

#[tauri::command]
pub async fn get_guard_rules(state: State<'_, Arc<Backend>>) -> Result<GuardRules> {
    early(state, |_| Ok(serde_json::from_value(guard_rules::rules())?)).await
}

#[tauri::command]
pub async fn list_operations(state: State<'_, Arc<Backend>>, q: OperationQuery) -> Result<Vec<Operation>> {
    blocking(state, move |backend| backend.list_operations(q)).await
}

#[tauri::command]
pub async fn list_notes(state: State<'_, Arc<Backend>>, asset_id: Option<String>) -> Result<Vec<AgentNote>> {
    blocking(state, move |backend| backend.list_notes(asset_id.as_deref())).await
}

#[tauri::command]
pub async fn merge_notes(state: State<'_, Arc<Backend>>, items: Vec<MergeNote>) -> Result<SaveResult> {
    blocking(state, move |backend| backend.merge_notes(items)).await
}

#[tauri::command]
pub async fn dismiss_notes(state: State<'_, Arc<Backend>>, ids: Vec<String>) -> Result<()> {
    blocking(state, move |backend| backend.dismiss_notes(&ids)).await
}

#[tauri::command]
pub async fn get_memory_overview(state: State<'_, Arc<Backend>>) -> Result<MemoryOverview> {
    blocking(state, |backend| backend.get_memory_overview()).await
}

#[tauri::command]
pub async fn list_memory_revisions(state: State<'_, Arc<Backend>>, entry_id: String) -> Result<Vec<MemoryRevision>> {
    blocking(state, move |backend| backend.list_memory_revisions(&entry_id)).await
}

#[tauri::command]
pub async fn get_memory_graph(
    state: State<'_, Arc<Backend>>,
    focus_kind: Option<MemoryNodeKind>,
    focus_id: Option<String>,
    hops: Option<u8>,
) -> Result<MemoryGraphSnapshot> {
    blocking(state, move |backend| {
        backend.get_memory_graph(focus_kind, focus_id, hops)
    })
    .await
}

#[tauri::command]
pub async fn search_memory(state: State<'_, Arc<Backend>>, query: MemorySearchQuery) -> Result<MemorySearchResult> {
    blocking(state, move |backend| backend.search_memory(query)).await
}

#[tauri::command]
pub async fn get_memory_detail(state: State<'_, Arc<Backend>>, entry_id: String) -> Result<MemoryEntryDetail> {
    blocking(state, move |backend| backend.get_memory_detail(&entry_id)).await
}

#[tauri::command]
pub async fn save_memory_link(state: State<'_, Arc<Backend>>, input: MemoryLinkInput) -> Result<MemoryLink> {
    blocking(state, move |backend| backend.save_memory_link(input)).await
}

#[tauri::command]
pub async fn delete_memory_link(state: State<'_, Arc<Backend>>, id: String) -> Result<()> {
    blocking(state, move |backend| backend.delete_memory_link(&id)).await
}

#[tauri::command]
pub async fn save_memory_entry(state: State<'_, Arc<Backend>>, input: MemoryEntryInput) -> Result<MemoryEntry> {
    blocking(state, move |backend| backend.save_memory_entry(input)).await
}

#[tauri::command]
pub async fn revert_memory_entry(state: State<'_, Arc<Backend>>, req: MemoryRevertRequest) -> Result<MemoryEntry> {
    blocking(state, move |backend| backend.revert_memory_entry(req)).await
}

#[tauri::command]
pub async fn delete_memory_entry(
    state: State<'_, Arc<Backend>>,
    id: String,
    expected_revision: Option<u64>,
) -> Result<()> {
    blocking(state, move |backend| {
        backend.delete_memory_entry(&id, expected_revision)
    })
    .await
}

#[tauri::command]
pub async fn run_memory_maintenance(
    state: State<'_, Arc<Backend>>,
    req: Option<MemoryMaintenanceRequest>,
) -> Result<MemoryOverview> {
    blocking(state, move |backend| backend.run_memory_maintenance(req)).await
}

#[tauri::command]
pub async fn promote_legacy_note(state: State<'_, Arc<Backend>>, req: PromoteLegacyNoteRequest) -> Result<MemoryEntry> {
    blocking(state, move |backend| backend.promote_legacy_note(req)).await
}

#[tauri::command]
pub async fn list_tasks(state: State<'_, Arc<Backend>>, q: Option<TaskQuery>) -> Result<Vec<Task>> {
    blocking(state, move |backend| backend.list_tasks(q)).await
}

#[tauri::command]
pub async fn get_task_detail(state: State<'_, Arc<Backend>>, id: String) -> Result<TaskDetail> {
    blocking(state, move |backend| backend.get_task_detail(&id)).await
}

#[tauri::command]
pub async fn save_task(state: State<'_, Arc<Backend>>, input: TaskInput) -> Result<Task> {
    blocking(state, move |backend| backend.save_task(input)).await
}

#[tauri::command]
pub async fn update_task_status(state: State<'_, Arc<Backend>>, req: TaskStatusUpdateRequest) -> Result<Task> {
    blocking(state, move |backend| backend.update_task_status(req)).await
}

#[tauri::command]
pub async fn delete_task(state: State<'_, Arc<Backend>>, id: String) -> Result<()> {
    blocking(state, move |backend| backend.delete_task(&id)).await
}

#[tauri::command]
pub async fn get_remote_overview(state: State<'_, Arc<Backend>>) -> Result<RemoteOverview> {
    early(state, |backend| backend.get_remote_overview()).await
}

#[tauri::command]
pub async fn update_remote_config(state: State<'_, Arc<Backend>>, patch: RemoteConfigPatch) -> Result<RemoteOverview> {
    blocking(state, move |backend| backend.update_remote_config(patch)).await
}

#[tauri::command]
pub async fn download_cloudflared(state: State<'_, Arc<Backend>>) -> Result<RemoteOverview> {
    blocking(state, |backend| backend.download_cloudflared()).await
}

#[tauri::command]
pub async fn start_remote_server(state: State<'_, Arc<Backend>>) -> Result<RemoteOverview> {
    blocking(state, |backend| backend.start_remote_server()).await
}

#[tauri::command]
pub async fn stop_remote_server(state: State<'_, Arc<Backend>>) -> Result<RemoteOverview> {
    blocking(state, |backend| backend.stop_remote_server()).await
}

#[tauri::command]
pub async fn create_remote_client(
    state: State<'_, Arc<Backend>>,
    req: CreateRemoteClientRequest,
) -> Result<CreateRemoteClientResult> {
    blocking(state, move |backend| backend.create_remote_client(req)).await
}

#[tauri::command]
pub async fn create_remote_direct_url(
    state: State<'_, Arc<Backend>>,
    req: CreateDirectUrlRequest,
) -> Result<RemoteClient> {
    blocking(state, move |backend| backend.create_remote_direct_url(req)).await
}

#[tauri::command]
pub async fn copy_remote_direct_url(state: State<'_, Arc<Backend>>, client_id: String) -> Result<CopyDirectUrlResult> {
    blocking(state, move |backend| backend.copy_remote_direct_url(&client_id)).await
}

#[tauri::command]
pub async fn reset_remote_direct_url(
    state: State<'_, Arc<Backend>>,
    client_id: String,
) -> Result<ResetDirectUrlResult> {
    blocking(state, move |backend| backend.reset_remote_direct_url(&client_id)).await
}

#[tauri::command]
pub async fn update_remote_client_grants(
    state: State<'_, Arc<Backend>>,
    req: UpdateRemoteClientGrantsRequest,
) -> Result<RemoteClient> {
    blocking(state, move |backend| backend.update_remote_client_grants(req)).await
}

#[tauri::command]
pub async fn set_asset_remote_grant(
    state: State<'_, Arc<Backend>>,
    req: SetAssetRemoteGrantRequest,
) -> Result<RemoteClient> {
    blocking(state, move |backend| backend.set_asset_remote_grant(req)).await
}

#[tauri::command]
pub async fn test_remote_client(state: State<'_, Arc<Backend>>, client_id: String) -> Result<TestRemoteClientResult> {
    blocking(state, move |backend| backend.test_remote_client(&client_id)).await
}

#[tauri::command]
pub async fn revoke_remote_client(state: State<'_, Arc<Backend>>, client_id: String) -> Result<RemoteClient> {
    blocking(state, move |backend| backend.revoke_remote_client(&client_id)).await
}

#[tauri::command]
pub async fn revoke_all_remote_tokens(state: State<'_, Arc<Backend>>) -> Result<RemoteRevokeAllResult> {
    blocking(state, |backend| backend.revoke_all_remote_tokens()).await
}

#[tauri::command]
pub async fn get_execution_overview(state: State<'_, Arc<Backend>>) -> Result<ExecutionOverview> {
    early(state, |backend| backend.get_execution_overview()).await
}

#[tauri::command]
pub async fn detect_executors(state: State<'_, Arc<Backend>>) -> Result<ExecutionOverview> {
    blocking(state, |backend| backend.detect_executors()).await
}

#[tauri::command]
pub async fn update_execution_config(
    state: State<'_, Arc<Backend>>,
    req: UpdateExecutionConfigRequest,
) -> Result<ExecutionOverview> {
    blocking(state, move |backend| backend.update_execution_config(req)).await
}

#[tauri::command]
pub async fn set_executor_enabled(state: State<'_, Arc<Backend>>, req: SetExecutorEnabledRequest) -> Result<Executor> {
    blocking(state, move |backend| backend.set_executor_enabled(req)).await
}

#[tauri::command]
pub async fn update_project_remote_access(
    state: State<'_, Arc<Backend>>,
    req: UpdateProjectRemoteAccessRequest,
) -> Result<Project> {
    blocking(state, move |backend| backend.update_project_remote_access(req)).await
}

#[tauri::command]
pub async fn update_project_execution_pref(
    state: State<'_, Arc<Backend>>,
    req: UpdateProjectExecutionPrefRequest,
) -> Result<Project> {
    blocking(state, move |backend| backend.update_project_execution_pref(req)).await
}

#[tauri::command]
pub async fn delegate_task(state: State<'_, Arc<Backend>>, req: DelegateTaskRequest) -> Result<Task> {
    blocking(state, move |backend| backend.delegate_task(req)).await
}

#[tauri::command]
pub async fn switch_task_executor(
    state: State<'_, Arc<Backend>>,
    req: SwitchTaskExecutorRequest,
    workspace_id: Option<String>,
) -> Result<Task> {
    blocking(state, move |backend| {
        backend.switch_task_executor_in_workspace(req, workspace_id)
    })
    .await
}

#[tauri::command]
pub async fn cancel_task_run(state: State<'_, Arc<Backend>>, req: CancelTaskRunRequest) -> Result<Task> {
    blocking(state, move |backend| backend.cancel_task_run(req)).await
}

#[tauri::command]
pub async fn register_remote_executor(
    state: State<'_, Arc<Backend>>,
    req: RegisterRemoteExecutorRequest,
) -> Result<ExecutionOverview> {
    blocking(state, move |backend| backend.register_remote_executor(req)).await
}

#[tauri::command]
pub async fn verify_remote_executor(
    state: State<'_, Arc<Backend>>,
    req: VerifyRemoteExecutorRequest,
) -> Result<ExecutionOverview> {
    blocking(state, move |backend| backend.verify_remote_executor(req)).await
}

#[tauri::command]
pub async fn remove_remote_executor(state: State<'_, Arc<Backend>>, executor_id: String) -> Result<ExecutionOverview> {
    blocking(state, move |backend| backend.remove_remote_executor(&executor_id)).await
}

#[tauri::command]
pub async fn get_hub_overview(state: State<'_, Arc<Backend>>) -> Result<HubOverview> {
    early(state, |backend| backend.get_hub_overview()).await
}

#[tauri::command]
pub async fn deploy_hub_to_vps(state: State<'_, Arc<Backend>>, req: DeployHubRequest) -> Result<DeployHubResult> {
    blocking(state, move |backend| backend.deploy_hub_to_vps(req)).await
}

#[tauri::command]
pub async fn pair_existing_hub(state: State<'_, Arc<Backend>>, req: PairHubRequest) -> Result<HubOverview> {
    blocking(state, move |backend| backend.pair_existing_hub(req)).await
}

#[tauri::command]
pub async fn disconnect_hub(state: State<'_, Arc<Backend>>) -> Result<HubOverview> {
    blocking(state, |backend| backend.disconnect_hub()).await
}

#[tauri::command]
pub async fn sync_hub_now(state: State<'_, Arc<Backend>>) -> Result<HubOverview> {
    blocking(state, |backend| backend.sync_hub_now()).await
}

#[tauri::command]
pub async fn set_offline_server_access(
    state: State<'_, Arc<Backend>>,
    req: SetOfflineServerAccessRequest,
) -> Result<HubOverview> {
    blocking(state, move |backend| backend.set_offline_server_access(req)).await
}

#[tauri::command]
pub async fn save_offline_cloud_adapter(
    state: State<'_, Arc<Backend>>,
    req: SaveOfflineCloudAdapterRequest,
) -> Result<HubOverview> {
    blocking(state, move |backend| backend.save_offline_cloud_adapter(req)).await
}

#[tauri::command]
pub async fn verify_offline_cloud_adapter(state: State<'_, Arc<Backend>>, asset_id: String) -> Result<HubOverview> {
    blocking(state, move |backend| backend.verify_offline_cloud_adapter(&asset_id)).await
}

#[tauri::command]
pub async fn resolve_hub_conflict(
    state: State<'_, Arc<Backend>>,
    req: ResolveHubConflictRequest,
) -> Result<HubOverview> {
    blocking(state, move |backend| backend.resolve_hub_conflict(req)).await
}

#[tauri::command]
pub async fn list_server_monitors(state: State<'_, Arc<Backend>>) -> Result<Vec<ServerMonitorStatus>> {
    early(state, |backend| backend.list_server_monitors()).await
}

#[tauri::command]
pub async fn get_server_monitor(state: State<'_, Arc<Backend>>, asset_id: String) -> Result<ServerMonitorStatus> {
    early(state, move |backend| backend.get_server_monitor(&asset_id)).await
}

#[tauri::command]
pub async fn install_server_monitor(
    state: State<'_, Arc<Backend>>,
    req: InstallMonitorRequest,
) -> Result<MonitorActionResult> {
    blocking(state, move |backend| backend.install_server_monitor(req)).await
}

#[tauri::command]
pub async fn verify_server_monitor(state: State<'_, Arc<Backend>>, asset_id: String) -> Result<MonitorActionResult> {
    blocking(state, move |backend| backend.verify_server_monitor(&asset_id)).await
}

#[tauri::command]
pub async fn stop_server_monitor(state: State<'_, Arc<Backend>>, asset_id: String) -> Result<MonitorActionResult> {
    blocking(state, move |backend| backend.stop_server_monitor(&asset_id)).await
}

#[tauri::command]
pub async fn uninstall_server_monitor(
    state: State<'_, Arc<Backend>>,
    req: UninstallMonitorRequest,
) -> Result<MonitorActionResult> {
    blocking(state, move |backend| backend.uninstall_server_monitor(req)).await
}

#[tauri::command]
pub async fn purge_server_monitor_history(
    state: State<'_, Arc<Backend>>,
    asset_id: String,
) -> Result<MonitorActionResult> {
    blocking(state, move |backend| backend.purge_server_monitor_history(&asset_id)).await
}

#[tauri::command]
pub async fn read_server_ssh_snapshot(state: State<'_, Arc<Backend>>, asset_id: String) -> Result<HostSample> {
    blocking(state, move |backend| backend.read_server_ssh_snapshot(&asset_id)).await
}

#[tauri::command]
pub async fn sync_server_monitor(state: State<'_, Arc<Backend>>, req: SyncMonitorRequest) -> Result<SyncMonitorResult> {
    blocking(state, move |backend| backend.sync_server_monitor(req)).await
}

#[tauri::command]
pub async fn query_server_monitor_history(
    state: State<'_, Arc<Backend>>,
    query: MonitorHistoryQuery,
) -> Result<MonitorHistoryResponse> {
    early(state, move |backend| backend.query_server_monitor_history(query)).await
}

#[tauri::command]
pub async fn update_server_monitor_policy(
    state: State<'_, Arc<Backend>>,
    req: UpdateMonitorPolicyRequest,
) -> Result<MonitorActionResult> {
    blocking(state, move |backend| backend.update_server_monitor_policy(req)).await
}

#[tauri::command]
pub async fn list_monitor_alerts(
    state: State<'_, Arc<Backend>>,
    asset_id: Option<String>,
    limit: Option<u32>,
) -> Result<Vec<MonitorAlert>> {
    early(state, move |backend| backend.list_monitor_alerts(asset_id, limit)).await
}

#[tauri::command]
pub async fn get_monitor_alert_prefs(state: State<'_, Arc<Backend>>) -> Result<MonitorAlertPrefs> {
    early(state, |backend| backend.get_monitor_alert_prefs()).await
}

#[tauri::command]
pub async fn update_monitor_alert_prefs(
    state: State<'_, Arc<Backend>>,
    req: UpdateMonitorAlertPrefsRequest,
) -> Result<MonitorAlertPrefs> {
    blocking(state, move |backend| backend.update_monitor_alert_prefs(req)).await
}

#[tauri::command]
pub async fn acknowledge_monitor_alert(
    state: State<'_, Arc<Backend>>,
    alert_id: String,
) -> Result<Option<MonitorAlert>> {
    blocking(state, move |backend| backend.acknowledge_monitor_alert(&alert_id)).await
}

#[tauri::command]
pub async fn acknowledge_all_monitor_alerts(state: State<'_, Arc<Backend>>, asset_id: Option<String>) -> Result<u32> {
    blocking(state, move |backend| backend.acknowledge_all_monitor_alerts(asset_id)).await
}

#[tauri::command]
pub async fn locate_monitor_event(
    state: State<'_, Arc<Backend>>,
    asset_id: String,
    event_id: String,
    observed_at_ms: i64,
) -> Result<()> {
    early(state, move |backend| {
        backend.locate_monitor_event(asset_id, event_id, observed_at_ms)
    })
    .await
}

#[tauri::command]
pub async fn inspect_server_services(
    state: State<'_, Arc<Backend>>,
    asset_id: String,
    refresh_ssh: bool,
) -> Result<Vec<ServiceHealthSnapshot>> {
    blocking(state, move |backend| {
        backend.inspect_server_services(&asset_id, refresh_ssh)
    })
    .await
}

#[tauri::command]
pub async fn list_watched_services(
    state: State<'_, Arc<Backend>>,
    asset_id: Option<String>,
) -> Result<Vec<WatchedServiceEntry>> {
    early(state, move |backend| backend.list_watched_services(asset_id)).await
}

#[tauri::command]
pub async fn set_watched_service(
    state: State<'_, Arc<Backend>>,
    req: SetWatchedServiceRequest,
) -> Result<WatchedServiceEntry> {
    blocking(state, move |backend| backend.set_watched_service(req)).await
}

#[tauri::command]
pub async fn fetch_service_logs(
    state: State<'_, Arc<Backend>>,
    req: ServiceLogsRequest,
) -> Result<ServiceLogsResponse> {
    blocking(state, move |backend| backend.fetch_service_logs(req)).await
}

#[tauri::command]
pub async fn update_docker_events_config(
    state: State<'_, Arc<Backend>>,
    req: UpdateDockerEventsConfigRequest,
) -> Result<ServerMonitorStatus> {
    blocking(state, move |backend| backend.update_docker_events_config(req)).await
}

#[tauri::command]
pub async fn list_monitor_endpoints(
    state: State<'_, Arc<Backend>>,
    window_hours: Option<u32>,
) -> Result<Vec<EndpointOverviewItem>> {
    early(state, move |backend| backend.list_monitor_endpoints(window_hours)).await
}

#[tauri::command]
pub async fn save_monitor_endpoint(
    state: State<'_, Arc<Backend>>,
    req: SaveMonitorEndpointRequest,
) -> Result<MonitorEndpoint> {
    blocking(state, move |backend| backend.save_monitor_endpoint(req)).await
}

#[tauri::command]
pub async fn delete_monitor_endpoint(state: State<'_, Arc<Backend>>, id: String) -> Result<()> {
    blocking(state, move |backend| backend.delete_monitor_endpoint(&id)).await
}

#[tauri::command]
pub async fn run_monitor_endpoint_check(state: State<'_, Arc<Backend>>, id: String) -> Result<EndpointOverviewItem> {
    blocking(state, move |backend| backend.run_monitor_endpoint_check(&id)).await
}

#[tauri::command]
pub async fn list_monitor_hub_sync_configs(state: State<'_, Arc<Backend>>) -> Result<Vec<MonitorHubSyncConfig>> {
    early(state, |backend| backend.list_monitor_hub_sync_configs()).await
}

#[tauri::command]
pub async fn set_monitor_hub_sync(
    state: State<'_, Arc<Backend>>,
    req: SetMonitorHubSyncRequest,
) -> Result<MonitorHubSyncConfig> {
    blocking(state, move |backend| backend.set_monitor_hub_sync(req)).await
}

#[tauri::command]
pub async fn list_monitor_cloud_links(state: State<'_, Arc<Backend>>) -> Result<Vec<MonitorCloudLink>> {
    early(state, |backend| backend.list_monitor_cloud_links()).await
}

#[tauri::command]
pub async fn confirm_monitor_cloud_link(
    state: State<'_, Arc<Backend>>,
    req: ConfirmCloudLinkRequest,
) -> Result<MonitorCloudLink> {
    blocking(state, move |backend| backend.confirm_monitor_cloud_link(req)).await
}

#[tauri::command]
pub async fn remove_monitor_cloud_link(state: State<'_, Arc<Backend>>, asset_id: String) -> Result<()> {
    blocking(state, move |backend| backend.remove_monitor_cloud_link(&asset_id)).await
}

#[tauri::command]
pub async fn get_monitor_event_context(
    state: State<'_, Arc<Backend>>,
    asset_id: String,
    event_id: String,
    observed_at_ms: i64,
) -> Result<MonitorEventRelatedContext> {
    early(state, move |backend| {
        backend.get_monitor_event_context(&asset_id, &event_id, observed_at_ms)
    })
    .await
}

#[tauri::command]
pub async fn reset_data(state: State<'_, Arc<Backend>>) -> Result<()> {
    blocking(state, |backend| backend.reset_data()).await
}

#[tauri::command]
pub async fn get_update_status(state: State<'_, Arc<Backend>>) -> Result<UpdateStatus> {
    early(state, |backend| Ok(backend.update_status())).await
}

#[tauri::command]
pub async fn install_update(state: State<'_, Arc<Backend>>) -> Result<()> {
    blocking(state, |backend| backend.install_update()).await
}

/// F-407：托盘菜单的文字（只在 copy.ts 里），收到后创建或重建托盘
#[tauri::command]
pub fn set_tray_copy(app: tauri::AppHandle, copy: crate::tray::TrayCopy) {
    crate::tray::set_copy(&app, copy);
}
