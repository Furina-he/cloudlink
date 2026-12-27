// 唯一允许调用 invoke 的地方（PRD 7.3、7.8）
import { invoke } from "@tauri-apps/api/core"
import { open } from "@tauri-apps/plugin-dialog"
import { revealItemInDir } from "@tauri-apps/plugin-opener"

import type {
  ActivityItem,
  ActivityQuery,
  AddCustomTargetRequest,
  AgentNote,
  Asset,
  AssetInput,
  CancelTaskRunRequest,
  CliEnvState,
  CliProvider,
  CliScopeItem,
  CliSetupRequest,
  CliSetupStarted,
  CloudScopeSaveRequest,
  CompilePreview,
  CompileStatus,
  ConfirmCloudLinkRequest,
  ConnectionTestRequest,
  CopyDirectUrlResult,
  CreateDirectUrlRequest,
  CreateRemoteClientRequest,
  CreateRemoteClientResult,
  DelegateTaskRequest,
  Delivery,
  DeleteResult,
  DeployHubRequest,
  DeployHubResult,
  DistributeResult,
  EndpointOverviewItem,
  EnvId,
  Environment,
  ExecutionOverview,
  Executor,
  GuardRules,
  GuardStatus,
  GithubScopeRequest,
  GithubScopeResult,
  GithubScopeSaveRequest,
  HubOverview,
  HostSample,
  InstallMonitorRequest,
  MonitorActionResult,
  MonitorAlert,
  MonitorAlertPrefs,
  MonitorCloudLink,
  MonitorEndpoint,
  MonitorEventRelatedContext,
  MonitorHistoryQuery,
  MonitorHistoryResponse,
  MonitorHubSyncConfig,
  RuntimeStatus,
  SaveMonitorEndpointRequest,
  ServiceHealthSnapshot,
  ServiceLogsRequest,
  ServiceLogsResponse,
  SetMonitorHubSyncRequest,
  SetWatchedServiceRequest,
  UpdateDockerEventsConfigRequest,
  UpdateMonitorAlertPrefsRequest,
  WatchedServiceEntry,
  ImportHost,
  Inclusion,
  IpcError,
  KeyCheck,
  KeyCheckRequest,
  MemoryEntry,
  MemoryEntryDetail,
  MemoryEntryInput,
  MemoryGraphSnapshot,
  MemoryLink,
  MemoryLinkInput,
  MemoryMaintenanceRequest,
  MemoryNodeKind,
  MemoryOverview,
  MemoryRevertRequest,
  MemoryRevision,
  MemorySearchQuery,
  MemorySearchResult,
  Mode,
  Operation,
  OperationQuery,
  PairHubRequest,
  PreviewRequest,
  PromoteLegacyNoteRequest,
  Project,
  ProjectDeleteResult,
  ProjectDiscoverRequest,
  ProjectDiscoverResult,
  ProjectInput,
  ProjectSaveResult,
  RegisterRemoteExecutorRequest,
  Relation,
  RemoteClient,
  RemoteConfigPatch,
  RemoteOverview,
  RemoteRevokeAllResult,
  ResetDirectUrlResult,
  ResolveHubConflictRequest,
  SaveOfflineCloudAdapterRequest,
  SaveResult,
  ServerMonitorStatus,
  SyncMonitorRequest,
  SyncMonitorResult,
  UpdateMonitorPolicyRequest,
  SetAssetRemoteGrantRequest,
  SetExecutorEnabledRequest,
  SetOfflineServerAccessRequest,
  Settings,
  SkillConfig,
  SshConfigStatus,
  SshHostList,
  SwitchTaskExecutorRequest,
  Target,
  Task,
  TaskDetail,
  TaskInput,
  TaskQuery,
  TaskStatusUpdateRequest,
  TestRemoteClientResult,
  TrayCopy,
  UninstallMonitorRequest,
  UpdateExecutionConfigRequest,
  UpdateProjectExecutionPrefRequest,
  UpdateProjectRemoteAccessRequest,
  UpdateRemoteClientGrantsRequest,
  UpdateStatus,
  VerifyRemoteExecutorRequest,
  Theme,
} from "@/bindings"

export type CliEnvStates = Partial<Record<EnvId, CliEnvState>>

export const ipc = {
  detectEnvironments: () => invoke<Environment[]>("detect_environments"),
  listSshHosts: (envId?: EnvId) =>
    invoke<SshHostList>("list_ssh_hosts", { envId }),
  listAssets: () => invoke<Asset[]>("list_assets"),
  listProjects: () => invoke<Project[]>("list_projects"),
  discoverProjectCandidates: (req: ProjectDiscoverRequest) =>
    invoke<ProjectDiscoverResult>("discover_project_candidates", { req }),
  saveProject: (input: ProjectInput) => invoke<ProjectSaveResult>("save_project", { input }),
  verifyProject: (id: string) => invoke<ProjectSaveResult>("verify_project", { id }),
  deleteProject: (id: string) => invoke<ProjectDeleteResult>("delete_project", { id }),
  saveAsset: (input: AssetInput) => invoke<SaveResult>("save_asset", { input }),
  /** removeGeneratedKey：一并删除 CloudLink 生成或复制的密钥（F-101 AC2，2026-10-31 补充） */
  deleteAsset: (id: string, opts: { removeGeneratedKey: boolean }) =>
    invoke<DeleteResult>("delete_asset", { id, opts }),
  importHosts: (hosts: ImportHost[], probeAfter: boolean) =>
    invoke<Asset[]>("import_hosts", { hosts, probeAfter }),
  /** 结果经 connection://tested 返回 */
  testConnection: (req: ConnectionTestRequest) =>
    invoke<{ testId: string }>("test_connection", { req }),
  cancelConnectionTest: (testId: string) =>
    invoke<void>("cancel_connection_test", { testId }),
  trustHostKey: (testId: string, fingerprint: string) =>
    invoke<void>("trust_host_key", { testId, fingerprint }),
  /** 写入系统凭据库；null 为删除；P18 起允许任意托管 SSH 服务器更新或清除保留密码 */
  setPassword: (assetId: string, password: string | null) =>
    invoke<void>("set_password", { assetId, password }),
  /** P18：仅桌面端 UI 按需读取系统凭据库中保留的原密码用于脱敏显露或复制；绝不记录日志或暴露给外部 */
  getSavedPassword: (assetId: string) =>
    invoke<string | null>("get_saved_password", { assetId }),
  convertToKeyAuth: (assetId: string) =>
    invoke<Asset>("convert_to_key_auth", { assetId }),
  /** F-108 AC4：复制到该发行版的 ~/.ssh/，600 权限，重名加后缀；返回副本路径（2026-10-31 补充） */
  copyKeyToWsl: (req: { source: string; envId: EnvId }) =>
    invoke<{ path: string }>("copy_key_to_wsl", { req }),
  /** Windows：复制一份只有当前用户能读的副本到 ~/.ssh/；WSL 与 copyKeyToWsl 相同（F-108） */
  copyKeyToSshDir: (req: { source: string; envId: EnvId }) =>
    invoke<{ path: string }>("copy_key_to_ssh_dir", { req }),
  /** 私钥预检：权限、格式、密码短语（F-108），只读 */
  checkKey: (req: KeyCheckRequest) => invoke<KeyCheck>("check_key", { req }),
  getSshConfigStatus: () => invoke<SshConfigStatus[]>("get_ssh_config_status"),
  addSshInclude: (envId: EnvId) =>
    invoke<SshConfigStatus>("add_ssh_include", { envId }),
  /** P8a：返回实际送达快照和共用目录的受影响 Agent，不以选择/列入冒充成功。 */
  setDistribute: (assetId: string, agentKey: string, on: boolean) =>
    invoke<DistributeResult>("set_distribute", { assetId, agentKey, on }),
  /** 批量设置单个资源的多个 Agent 分发开关，合并为一次发布。 */
  setDistributeMany: (assetId: string, agentKeys: string[], on: boolean) =>
    invoke<DistributeResult>("set_distribute_many", { assetId, agentKeys, on }),
  setMode: (assetId: string, mode: Mode) =>
    invoke<SaveResult>("set_mode", { assetId, mode }),
  /** F-104 AC1：只检测已启用 Agent 所在的运行环境（Login Shell）；带 assetId 时同时更新这项资源 */
  detectCliEnvironment: (req: {
    provider: CliProvider
    assetId?: string
    account?: string
  }) => invoke<CliEnvStates>("detect_cli_environment", { req }),
  /** F-104 AC2（P9b）：按固定命令表安装并登录；cf／vercel／gh 在后台打开浏览器，OCI 保留终端；进度走 `cli-setup://changed` */
  startCliSetup: (req: CliSetupRequest) =>
    invoke<CliSetupStarted>("start_cli_setup", { req }),
  /** F-104 AC3：拉取账号下的可选资源；带 assetId 时保留已勾选的项并更新这项资源 */
  refreshCliScope: (req: {
    provider: CliProvider
    assetId?: string
    account?: string
  }) => invoke<CliScopeItem[]>("refresh_cli_scope", { req }),
  /** 范围勾选立即生效（PRD 6.4），重新编译（2026-11-02 补充） */
  setCliScope: (assetId: string, selectedIds: string[]) =>
    invoke<SaveResult>("set_cli_scope", { assetId, selectedIds }),
  saveCloudScope: (req: CloudScopeSaveRequest) =>
    invoke<SaveResult>("save_cloud_scope", { req }),
  getGithubScope: (req: GithubScopeRequest) => invoke<GithubScopeResult>("get_github_scope", { req }),
  saveGithubScope: (req: GithubScopeSaveRequest) => invoke<SaveResult>("save_github_scope", { req }),
  getRuntimeStatus: () => invoke<RuntimeStatus>("get_runtime_status"),
  startProbe: (assetId: string) =>
    invoke<{ runId: string }>("start_probe", { assetId }),
  cancelProbe: (runId: string) => invoke<void>("cancel_probe", { runId }),
  /** 只用于待确认项 */
  confirmProbeItems: (runId: string, changeIds: string[]) =>
    invoke<SaveResult>("confirm_probe_items", { runId, changeIds }),
  undoProbe: (runId: string) => invoke<SaveResult>("undo_probe", { runId }),
  getSkillConfig: () => invoke<SkillConfig>("get_skill_config"),
  /** CloudLink 从资源推出的关系，标出用户隐藏的（2026-11-07） */
  listRelations: () => invoke<Relation[]>("list_relations"),
  saveSkillConfig: (input: SkillConfig) =>
    invoke<CompileStatus[]>("save_skill_config", { input }),
  /** 带草稿时预览草稿 */
  previewSkill: (req: PreviewRequest) =>
    invoke<CompilePreview>("preview_skill", { req }),
  getCompileStatus: () => invoke<CompileStatus[]>("get_compile_status"),
  listTargets: () => invoke<Target[]>("list_targets"),
  setTargetEnabled: (id: string, enabled: boolean) =>
    invoke<Target>("set_target_enabled", { id, enabled }),
  setTargetsEnabled: (ids: string[], enabled: boolean) =>
    invoke<Target[]>("set_targets_enabled", { ids, enabled }),
  addCustomTarget: (req: AddCustomTargetRequest) =>
    invoke<Target>("add_custom_target", { req }),
  removeCustomTarget: (id: string) =>
    invoke<void>("remove_custom_target", { id }),
  listInclusions: () => invoke<Inclusion[]>("list_inclusions"),
  listDeliveries: () => invoke<Delivery[]>("list_deliveries"),
  checkDeliveries: () => invoke<Delivery[]>("check_deliveries"),
  /** F-309 AC3「备份并接管」：目录里的同名 Skill 移进备份，再写入 */
  takeOverTarget: (id: string) => invoke<Delivery>("take_over_target", { id }),
  /** F-309「撤销」：备份写回原处，这个目标停用（暂停自动同步） */
  undoBackup: (backupId: string) => invoke<Target>("undo_backup", { backupId }),
  /** F-407 AC2：处于标准运维的生产资源全部切回只读，返回切回的名称 */
  allReadOnly: () => invoke<string[]>("all_read_only"),
  /** F-407：托盘菜单的文字只在 copy.ts，启动时交给 Rust */
  setTrayCopy: (copy: TrayCopy) => invoke<void>("set_tray_copy", { copy }),
  removeAllDeliveries: () => invoke<void>("remove_all_deliveries"),
  getGuardStatus: () => invoke<GuardStatus[]>("get_guard_status"),
  installGuard: (envId: EnvId) =>
    invoke<GuardStatus>("install_guard", { envId }),
  removeGuard: (envId: EnvId) => invoke<GuardStatus>("remove_guard", { envId }),
  getGuardRules: () => invoke<GuardRules>("get_guard_rules"),
  listOperations: (q: OperationQuery) =>
    invoke<Operation[]>("list_operations", { q }),
  listNotes: (assetId?: string) =>
    invoke<AgentNote[]>("list_notes", { assetId }),
  /** text 为编辑后的内容 */
  mergeNotes: (items: { id: string; text?: string }[]) =>
    invoke<SaveResult>("merge_notes", { items }),
  dismissNotes: (ids: string[]) => invoke<void>("dismiss_notes", { ids }),
  /** P11c / P14b：共享记忆、Wiki 图谱与任务交接（全部免重编译 Skill） */
  getMemoryOverview: () => invoke<MemoryOverview>("get_memory_overview"),
  listMemoryRevisions: (entryId: string) =>
    invoke<MemoryRevision[]>("list_memory_revisions", { entryId }),
  getMemoryGraph: (focusKind?: MemoryNodeKind, focusId?: string, hops?: number) =>
    invoke<MemoryGraphSnapshot>("get_memory_graph", { focusKind, focusId, hops }),
  searchMemory: (query: MemorySearchQuery) =>
    invoke<MemorySearchResult>("search_memory", { query }),
  getMemoryDetail: (entryId: string) =>
    invoke<MemoryEntryDetail>("get_memory_detail", { entryId }),
  saveMemoryLink: (input: MemoryLinkInput) =>
    invoke<MemoryLink>("save_memory_link", { input }),
  deleteMemoryLink: (id: string) =>
    invoke<void>("delete_memory_link", { id }),
  saveMemoryEntry: (input: MemoryEntryInput) =>
    invoke<MemoryEntry>("save_memory_entry", { input }),
  revertMemoryEntry: (req: MemoryRevertRequest) =>
    invoke<MemoryEntry>("revert_memory_entry", { req }),
  deleteMemoryEntry: (id: string, expectedRevision?: number) =>
    invoke<void>("delete_memory_entry", { id, expectedRevision }),
  runMemoryMaintenance: (req?: MemoryMaintenanceRequest) =>
    invoke<MemoryOverview>("run_memory_maintenance", { req }),
  promoteLegacyNote: (req: PromoteLegacyNoteRequest) =>
    invoke<MemoryEntry>("promote_legacy_note", { req }),
  listTasks: (q?: TaskQuery) => invoke<Task[]>("list_tasks", { q }),
  getTaskDetail: (id: string) => invoke<TaskDetail>("get_task_detail", { id }),
  saveTask: (input: TaskInput) => invoke<Task>("save_task", { input }),
  updateTaskStatus: (req: TaskStatusUpdateRequest) =>
    invoke<Task>("update_task_status", { req }),
  deleteTask: (id: string) => invoke<void>("delete_task", { id }),
  /** P12a–b：远程接入、托管 cloudflared 隧道与按客户端授权 */
  getRemoteOverview: () => invoke<RemoteOverview>("get_remote_overview"),
  updateRemoteConfig: (patch: RemoteConfigPatch) =>
    invoke<RemoteOverview>("update_remote_config", { patch }),
  downloadCloudflared: () => invoke<RemoteOverview>("download_cloudflared"),
  startRemoteServer: () => invoke<RemoteOverview>("start_remote_server"),
  stopRemoteServer: () => invoke<RemoteOverview>("stop_remote_server"),
  createRemoteClient: (req: CreateRemoteClientRequest) =>
    invoke<CreateRemoteClientResult>("create_remote_client", { req }),
  createRemoteDirectUrl: (req: CreateDirectUrlRequest) =>
    invoke<RemoteClient>("create_remote_direct_url", { req }),
  copyRemoteDirectUrl: (clientId: string) =>
    invoke<CopyDirectUrlResult>("copy_remote_direct_url", { clientId }),
  resetRemoteDirectUrl: (clientId: string) =>
    invoke<ResetDirectUrlResult>("reset_remote_direct_url", { clientId }),
  updateRemoteClientGrants: (req: UpdateRemoteClientGrantsRequest) =>
    invoke<RemoteClient>("update_remote_client_grants", { req }),
  setAssetRemoteGrant: (req: SetAssetRemoteGrantRequest) =>
    invoke<RemoteClient>("set_asset_remote_grant", { req }),
  testRemoteClient: (clientId: string) =>
    invoke<TestRemoteClientResult>("test_remote_client", { clientId }),
  revokeRemoteClient: (clientId: string) =>
    invoke<RemoteClient>("revoke_remote_client", { clientId }),
  revokeAllRemoteTokens: () =>
    invoke<RemoteRevokeAllResult>("revoke_all_remote_tokens"),
  /** P12c：任务执行偏好、已验证执行端与后台委派 */
  getExecutionOverview: () => invoke<ExecutionOverview>("get_execution_overview"),
  detectExecutors: () => invoke<ExecutionOverview>("detect_executors"),
  updateExecutionConfig: (req: UpdateExecutionConfigRequest) =>
    invoke<ExecutionOverview>("update_execution_config", { req }),
  setExecutorEnabled: (req: SetExecutorEnabledRequest) =>
    invoke<Executor>("set_executor_enabled", { req }),
  updateProjectRemoteAccess: (req: UpdateProjectRemoteAccessRequest) =>
    invoke<Project>("update_project_remote_access", { req }),
  updateProjectExecutionPref: (req: UpdateProjectExecutionPrefRequest) =>
    invoke<Project>("update_project_execution_pref", { req }),
  delegateTask: (req: DelegateTaskRequest) => invoke<Task>("delegate_task", { req }),
  switchTaskExecutor: (req: SwitchTaskExecutorRequest, workspaceId?: string) =>
    invoke<Task>("switch_task_executor", { req, workspaceId }),
  cancelTaskRun: (req: CancelTaskRunRequest) => invoke<Task>("cancel_task_run", { req }),
  /** P13b/c：远程执行端登记、独立核验与移除 */
  registerRemoteExecutor: (req: RegisterRemoteExecutorRequest) =>
    invoke<ExecutionOverview>("register_remote_executor", { req }),
  verifyRemoteExecutor: (req: VerifyRemoteExecutorRequest) =>
    invoke<ExecutionOverview>("verify_remote_executor", { req }),
  removeRemoteExecutor: (executorId: string) =>
    invoke<ExecutionOverview>("remove_remote_executor", { executorId }),
  /** P13a–b：自托管 Hub、离机 SSH 公钥与云平台官方 API 适配器 */
  getHubOverview: () => invoke<HubOverview>("get_hub_overview"),
  deployHubToVps: (req: DeployHubRequest) => invoke<DeployHubResult>("deploy_hub_to_vps", { req }),
  pairExistingHub: (req: PairHubRequest) => invoke<HubOverview>("pair_existing_hub", { req }),
  disconnectHub: () => invoke<HubOverview>("disconnect_hub"),
  syncHubNow: () => invoke<HubOverview>("sync_hub_now"),
  setOfflineServerAccess: (req: SetOfflineServerAccessRequest) =>
    invoke<HubOverview>("set_offline_server_access", { req }),
  saveOfflineCloudAdapter: (req: SaveOfflineCloudAdapterRequest) =>
    invoke<HubOverview>("save_offline_cloud_adapter", { req }),
  verifyOfflineCloudAdapter: (assetId: string) =>
    invoke<HubOverview>("verify_offline_cloud_adapter", { assetId }),
  resolveHubConflict: (req: ResolveHubConflictRequest) =>
    invoke<HubOverview>("resolve_hub_conflict", { req }),
  /** P15a：持续监测探针安装、验证、停止、卸载、清理历史与按需 SSH 快照 */
  listServerMonitors: () => invoke<ServerMonitorStatus[]>("list_server_monitors"),
  getServerMonitor: (assetId: string) =>
    invoke<ServerMonitorStatus>("get_server_monitor", { assetId }),
  installServerMonitor: (req: InstallMonitorRequest) =>
    invoke<MonitorActionResult>("install_server_monitor", { req }),
  verifyServerMonitor: (assetId: string) =>
    invoke<MonitorActionResult>("verify_server_monitor", { assetId }),
  stopServerMonitor: (assetId: string) =>
    invoke<MonitorActionResult>("stop_server_monitor", { assetId }),
  uninstallServerMonitor: (req: UninstallMonitorRequest) =>
    invoke<MonitorActionResult>("uninstall_server_monitor", { req }),
  purgeServerMonitorHistory: (assetId: string) =>
    invoke<MonitorActionResult>("purge_server_monitor_history", { assetId }),
  readServerSshSnapshot: (assetId: string) =>
    invoke<HostSample>("read_server_ssh_snapshot", { assetId }),
  syncServerMonitor: (req: SyncMonitorRequest) =>
    invoke<SyncMonitorResult>("sync_server_monitor", { req }),
  queryServerMonitorHistory: (query: MonitorHistoryQuery) =>
    invoke<MonitorHistoryResponse>("query_server_monitor_history", { query }),
  updateServerMonitorPolicy: (req: UpdateMonitorPolicyRequest) =>
    invoke<MonitorActionResult>("update_server_monitor_policy", { req }),
  /** P15c–g：告警通知、只读服务详情与脱敏日志、网站检查、Hub 同步与云实例去重 */
  listMonitorAlerts: (assetId?: string, limit?: number) =>
    invoke<MonitorAlert[]>("list_monitor_alerts", { assetId, limit }),
  getMonitorAlertPrefs: () => invoke<MonitorAlertPrefs>("get_monitor_alert_prefs"),
  updateMonitorAlertPrefs: (req: UpdateMonitorAlertPrefsRequest) =>
    invoke<MonitorAlertPrefs>("update_monitor_alert_prefs", { req }),
  acknowledgeMonitorAlert: (alertId: string) =>
    invoke<MonitorAlert | null>("acknowledge_monitor_alert", { alertId }),
  acknowledgeAllMonitorAlerts: (assetId?: string) =>
    invoke<number>("acknowledge_all_monitor_alerts", { assetId }),
  locateMonitorEvent: (assetId: string, eventId: string, observedAtMs: number) =>
    invoke<void>("locate_monitor_event", { assetId, eventId, observedAtMs }),
  inspectServerServices: (assetId: string, refreshSsh = false) =>
    invoke<ServiceHealthSnapshot[]>("inspect_server_services", { assetId, refreshSsh }),
  listWatchedServices: (assetId?: string) =>
    invoke<WatchedServiceEntry[]>("list_watched_services", { assetId }),
  setWatchedService: (req: SetWatchedServiceRequest) =>
    invoke<WatchedServiceEntry>("set_watched_service", { req }),
  fetchServiceLogs: (req: ServiceLogsRequest) =>
    invoke<ServiceLogsResponse>("fetch_service_logs", { req }),
  updateDockerEventsConfig: (req: UpdateDockerEventsConfigRequest) =>
    invoke<ServerMonitorStatus>("update_docker_events_config", { req }),
  listMonitorEndpoints: (windowHours?: number) =>
    invoke<EndpointOverviewItem[]>("list_monitor_endpoints", { windowHours }),
  saveMonitorEndpoint: (req: SaveMonitorEndpointRequest) =>
    invoke<MonitorEndpoint>("save_monitor_endpoint", { req }),
  deleteMonitorEndpoint: (id: string) =>
    invoke<void>("delete_monitor_endpoint", { id }),
  runMonitorEndpointCheck: (id: string) =>
    invoke<EndpointOverviewItem>("run_monitor_endpoint_check", { id }),
  listMonitorHubSyncConfigs: () =>
    invoke<MonitorHubSyncConfig[]>("list_monitor_hub_sync_configs"),
  setMonitorHubSync: (req: SetMonitorHubSyncRequest) =>
    invoke<MonitorHubSyncConfig>("set_monitor_hub_sync", { req }),
  listMonitorCloudLinks: () =>
    invoke<MonitorCloudLink[]>("list_monitor_cloud_links"),
  confirmMonitorCloudLink: (req: ConfirmCloudLinkRequest) =>
    invoke<MonitorCloudLink>("confirm_monitor_cloud_link", { req }),
  removeMonitorCloudLink: (assetId: string) =>
    invoke<void>("remove_monitor_cloud_link", { assetId }),
  getMonitorEventContext: (assetId: string, eventId: string, observedAtMs: number) =>
    invoke<MonitorEventRelatedContext>("get_monitor_event_context", { assetId, eventId, observedAtMs }),
  listActivity: (q: ActivityQuery) =>
    invoke<ActivityItem[]>("list_activity", { q }),
  getSettings: () => invoke<Settings>("get_settings"),
  updateSettings: (patch: Partial<Settings>) =>
    invoke<Settings>("update_settings", { patch }),
  getProbeScript: () => invoke<string>("get_probe_script"),
  /** 清空数据（P3 契约扩展，2026-10-29 用户确认；v3 起同时删除托管 ssh 配置、凭据库中的密码、护栏 hook、收件箱和操作记录） */
  resetData: () => invoke<void>("reset_data"),
  /** F-406：当前版本和最近一次检查的结果 */
  getUpdateStatus: () => invoke<UpdateStatus>("get_update_status"),
  /**
   * F-406：ready 时安装后台下好的安装包（「重启以更新」），有进行中的任务时返回 update-busy，Windows 上开始安装后应用退出；
   * 后台下载失败（available 带 error）时重新下载（「重试」），进度经 update://changed
   */
  installUpdate: () => invoke<void>("install_update"),
  /** 在文件管理器中显示（PRD 7.3：plugin-opener 的 revealItemInDir） */
  revealInDir: (path: string) => revealItemInDir(path),
  /** 选择目录（PRD 7.3：plugin-dialog 的 open({ directory: true })）；取消时返回 null */
  pickDirectory: () => open({ directory: true, multiple: false }),
  /** 选择私钥文件（PRD 6.5）；取消时返回 null */
  pickFile: () => open({ directory: false, multiple: false }),
  /** P8b：系统标题栏配色与前端偏好一致；窗口控制保留原生行为。 */
  setWindowTheme: (theme: Theme) => invoke<void>("set_window_theme", { theme }),
}

/** 把 invoke 的拒绝值规整为 IpcError。后端约定抛出 { id, params } */
export function toIpcError(err: unknown): IpcError {
  if (err && typeof err === "object" && "id" in err) {
    return err as IpcError
  }
  return { id: "internal", params: { message: String(err) } }
}
