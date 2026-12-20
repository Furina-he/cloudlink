// P15a / P15b 持续监测探针手写契约（PRD §6.2.1、§8.9），由 contract.check.ts 与 generated/monitor.ts 双向校验

export type ProbeArch = "x86_64" | "arm64"
export type ProbeServiceScope = "system" | "user" | "none"
export type ProbeServicePreference = "system-preferred" | "system-only" | "user-only"
export type ProbeLifecycleState = "disabled" | "installing" | "running" | "stopped" | "failed" | "unverified"
export type ProbePersistenceStatus = "guaranteed" | "linger-enabled" | "session-only" | "unknown"
export type ProbeCapabilityAvailability = "available" | "unavailable" | "permission-denied"
export type MetricLayer = "raw" | "1m" | "5m"
export type MonitorSyncMode = "snapshot-only" | "incremental" | "full-backfill"
export type MonitorEventSeverity = "info" | "warning" | "critical"

export type MonitorEventKind =
  | "host-reboot"
  | "host-oom"
  | "container-oom"
  | "service-failed"
  | "service-restarted"
  | "service-stopped"
  | "service-recovered"
  | "host-cpu-high"
  | "host-memory-high"
  | "host-disk-high"
  | "host-pressure-recovered"
  | "collection-gap"
  | "systemd-watch-gap"
  | "docker-events-gap"
  | "container-lifecycle"
  | "budget-trimmed"

export type ContainerLifecycleEventKind =
  | "create"
  | "start"
  | "die"
  | "oom"
  | "restart"
  | "health-healthy"
  | "health-unhealthy"
  | "destroy"

export interface ContainerLifecycleEvent {
  eventId: string
  containerId: string
  containerName?: string
  image?: string
  kind: ContainerLifecycleEventKind
  exitCode?: number
  healthStatus?: string
  source: string
  observedAt: string
  observedAtMs: number
}

export type ProbeErrorCode =
  | "manifest-fetch-failed"
  | "signature-missing"
  | "signature-invalid"
  | "version-mismatch"
  | "arch-unsupported"
  | "arch-mismatch"
  | "artifact-checksum-mismatch"
  | "cache-corrupted"
  | "server-identity-mismatch"
  | "transfer-truncated"
  | "unmanaged-conflict"
  | "permission-denied"
  | "systemd-unavailable"
  | "concurrent-operation"
  | "health-check-failed"
  | "rollback-succeeded"
  | "rollback-failed"
  | "ssh-unavailable"
  | "readback-failed"
  | "sample-empty"
  | "database-error"
  | "internal"

export interface ProbeCapabilities {
  hostMetrics: ProbeCapabilityAvailability
  cgroupV2: ProbeCapabilityAvailability
  systemdDbus: ProbeCapabilityAvailability
  dockerEvents: ProbeCapabilityAvailability
  listeningSockets: number
  runningUser: string
  runningUid: number
  hasDockerSocketAccess: boolean
}

export interface ProbeErrorInfo {
  code: ProbeErrorCode
  step?: string
  retryable?: boolean
  durationMs?: number
  detail?: string
  at: string
  rolledBack: boolean
}

export interface ProbeVersionInfo {
  name: string
  version: string
  protocolVersion: number
  platform: string
  arch: ProbeArch
}

export interface HostSample {
  schemaVersion: number
  sampleId: string
  source: string
  collectedAt: string
  collectedAtMs: number
  bootId: string
  uptimeSecs: number
  cpuUsagePct?: number
  cpuCores: number
  load1m: number
  load5m: number
  load15m: number
  memTotalBytes: number
  memUsedBytes: number
  memAvailableBytes: number
  swapTotalBytes: number
  swapUsedBytes: number
  diskRootTotalBytes: number
  diskRootUsedBytes: number
  diskReadBytesPerSec?: number
  diskWriteBytesPerSec?: number
  netRxBytesPerSec?: number
  netTxBytesPerSec?: number
  clockJumped: boolean
  counterReset: boolean
  storageBytes: number
}

export interface HostRollupSample {
  layer: MetricLayer
  bucketStartMs: number
  bucketEndMs: number
  rollupRevision: number
  sampleCount: number
  expectedCount: number
  coverageRatio: number
  cpuAvgPct?: number
  cpuMinPct?: number
  cpuMaxPct?: number
  load1mAvg: number
  load1mMax: number
  memUsedAvgBytes: number
  memUsedMinBytes: number
  memUsedMaxBytes: number
  memTotalBytes: number
  swapUsedMaxBytes: number
  swapTotalBytes: number
  diskRootUsedAvgBytes: number
  diskRootUsedMaxBytes: number
  diskRootTotalBytes: number
  diskReadAvgBps?: number
  diskReadMaxBps?: number
  diskWriteAvgBps?: number
  diskWriteMaxBps?: number
  netRxAvgBps?: number
  netRxMaxBps?: number
  netTxAvgBps?: number
  netTxMaxBps?: number
  clockJumped: boolean
  counterReset: boolean
}

export interface ContainerSample {
  sampleId: string
  containerId: string
  cgroupPath: string
  source: string
  collectedAt: string
  collectedAtMs: number
  cpuUsagePct?: number
  memUsedBytes: number
  memLimitBytes?: number
  oomKillCount: number
  ioReadBytesPerSec?: number
  ioWriteBytesPerSec?: number
  counterReset: boolean
}

export interface ContainerRollupSample {
  layer: MetricLayer
  containerId: string
  bucketStartMs: number
  bucketEndMs: number
  rollupRevision: number
  sampleCount: number
  expectedCount: number
  coverageRatio: number
  cpuAvgPct?: number
  cpuMaxPct?: number
  memUsedAvgBytes: number
  memUsedMaxBytes: number
  memLimitBytes?: number
  oomKillDelta: number
}

export interface ServiceStateRecord {
  recordId: string
  unitName: string
  source: string
  observedAt: string
  observedAtMs: number
  activeState: string
  subState: string
  loadState: string
  result?: string
  execMainStatus?: number
  nRestarts?: number
  isCheckpoint: boolean
}

export interface MonitorEvent {
  eventId: string
  seq: number
  kind: MonitorEventKind
  severity: MonitorEventSeverity
  subjectType: string
  subjectId: string
  source: string
  observedAt: string
  observedAtMs: number
  summary: string
  detail?: string
  value?: number
  threshold?: number
  resolvedAtMs?: number
}

export interface CollectionGap {
  gapId: string
  seq: number
  startMs: number
  endMs: number
  durationSecs: number
  reason: string
  source: string
}

export interface MonitorCoverageInfo {
  sourceDbId: string
  hostIdentity: string
  rollupRevision: number
  retentionDays: number
  budgetBytes: number
  storageBytes: number
  earliestAvailableMs?: number
  latestAvailableMs?: number
  hostRawStartMs?: number
  host1mStartMs?: number
  host5mStartMs?: number
  containerStartMs?: number
  eventsStartMs?: number
  trimmedByBudget: boolean
  trimmedReason?: string
  lastPrunedAtMs?: number
}

export interface ProbeHealthReport {
  ok: boolean
  version: string
  protocolVersion: number
  platform: string
  arch: ProbeArch
  dbSchemaVersion: number
  dbBytes: number
  sampleCount: number
  latestSample?: HostSample
  capabilities: ProbeCapabilities
  checkedAt: string
  sourceDbId?: string
  hostIdentity?: string
  rollupRevision?: number
  coverage?: MonitorCoverageInfo
}

export interface ProbeArtifactEntry {
  platform: string
  arch: ProbeArch
  filename: string
  sha256: string
  size: number
}

export interface ProbeArtifactManifest {
  schemaVersion: number
  product: string
  version: string
  protocolVersion: number
  builtAt: string
  artifacts: ProbeArtifactEntry[]
}

export interface ServerMonitorStatus {
  assetId: string
  enabled: boolean
  state: ProbeLifecycleState
  serviceScope: ProbeServiceScope
  persistence: ProbePersistenceStatus
  installedVersion?: string
  targetVersion?: string
  arch?: ProbeArch
  runningUser?: string
  lastVerifiedAt?: string
  lastSampleAt?: string
  lastSample?: HostSample
  capabilities?: ProbeCapabilities
  storageBytes?: number
  budgetBytes: number
  retentionDays: number
  historyPreserved: boolean
  hostFingerprint?: string
  sourceDbId?: string
  coverage?: MonitorCoverageInfo
  lastSyncedAt?: string
  dockerEventsEnabled: boolean
  dockerEventsSource?: string
  hubSyncEnabled: boolean
  lastError?: ProbeErrorInfo
  updatedAt: string
}

export interface InstallMonitorRequest {
  assetId: string
  servicePreference: ProbeServicePreference
  retentionDays?: number
  budgetMib?: number
}

export interface UninstallMonitorRequest {
  assetId: string
  purgeHistory: boolean
}

export interface MonitorStepRecord {
  step: string
  ok: boolean
  code?: ProbeErrorCode
  ms: number
}

export interface MonitorActionResult {
  status: ServerMonitorStatus
  steps: MonitorStepRecord[]
}

export interface MonitorChangedEvent {
  assetId: string
  status: ServerMonitorStatus
  revision: number
}

export interface MonitorProgressEvent {
  assetId: string
  stage: string
  stepIndex: number
  totalSteps: number
  steps: MonitorStepRecord[]
}

export interface SyncMonitorRequest {
  assetId: string
  mode: MonitorSyncMode
  windowHours?: number
  chunkSize?: number
}

export interface SyncMonitorResult {
  assetId: string
  status: ServerMonitorStatus
  coverage?: MonitorCoverageInfo
  realigned: boolean
  realignReason?: string
  snapshotUpdated: boolean
  chunksApplied: number
  recordsApplied: number
  hasMore: boolean
  snapshotMs: number
  totalMs: number
}

export interface MonitorHistoryQuery {
  assetId: string
  fromMs: number
  toMs: number
  includeContainers: boolean
  includeServices: boolean
  includeEvents: boolean
}

export interface TieredHostPoint {
  layer: MetricLayer
  bucketStartMs: number
  bucketEndMs: number
  cpuAvgPct?: number
  cpuMinPct?: number
  cpuMaxPct?: number
  memUsedAvgBytes: number
  memUsedMinBytes: number
  memUsedMaxBytes: number
  memTotalBytes: number
  swapUsedMaxBytes: number
  diskRootUsedMaxBytes: number
  diskRootTotalBytes: number
  load1mAvg: number
  load1mMax: number
  diskReadAvgBps?: number
  diskWriteAvgBps?: number
  netRxAvgBps?: number
  netTxAvgBps?: number
  sampleCount: number
  coverageRatio: number
  source: string
  clockJumped: boolean
  counterReset: boolean
}

export interface MonitorHistoryResponse {
  assetId: string
  fromMs: number
  toMs: number
  sourceCacheUpdatedAt?: string
  coverage?: MonitorCoverageInfo
  hostSeries: TieredHostPoint[]
  containers: ContainerRollupSample[]
  services: ServiceStateRecord[]
  events: MonitorEvent[]
  gaps: CollectionGap[]
  overallCoverageRatio: number
}

export interface UpdateMonitorPolicyRequest {
  assetId: string
  retentionDays: number
  budgetMib?: number
}

export interface MonitorAlert {
  id: string
  assetId: string
  assetName: string
  eventId: string
  dedupKey: string
  kind: MonitorEventKind
  severity: MonitorEventSeverity
  subjectType: string
  subjectId: string
  summary: string
  observedAt: string
  observedAtMs: number
  count: number
  isRecovery: boolean
  isBackfillSummary: boolean
  backfillFromMs?: number
  backfillToMs?: number
  notifiedOs: boolean
  acknowledged: boolean
  createdAt: string
}

export interface MonitorAlertPrefs {
  enabled: boolean
  notifyRecovery: boolean
  backfillSummaryEnabled: boolean
  cooldownSecs: number
  osNotificationsAvailable: boolean
  lastOsError?: string
}

export interface UpdateMonitorAlertPrefsRequest {
  enabled?: boolean
  notifyRecovery?: boolean
  backfillSummaryEnabled?: boolean
  cooldownSecs?: number
}

export interface MonitorAlertEvent {
  alerts: MonitorAlert[]
  revision: number
}

export interface MonitorLocateEvent {
  assetId: string
  eventId: string
  observedAtMs: number
}

export type WatchedServiceKind = "docker" | "systemd"

export interface WatchedServiceEntry {
  assetId: string
  kind: WatchedServiceKind
  name: string
  watched: boolean
  updatedAt: string
}

export interface SetWatchedServiceRequest {
  assetId: string
  kind: WatchedServiceKind
  name: string
  watched: boolean
}

export interface ServiceHealthSnapshot {
  assetId: string
  name: string
  kind: WatchedServiceKind
  instanceId?: string
  state: string
  subState?: string
  healthStatus?: string
  exitCode?: number
  exitReason?: string
  restartCount?: number
  cpuPct?: number
  memUsedBytes?: number
  memLimitBytes?: number
  oomKillCount?: number
  image?: string
  watched: boolean
  critical: boolean
  source: string
  observedAt?: string
  metricsAvailability: ProbeCapabilityAvailability
  unavailableReason?: string
}

export interface ServiceLogsRequest {
  assetId: string
  kind: WatchedServiceKind
  name: string
  instanceId?: string
  tailLines?: number
}

export interface ServiceLogsResponse {
  assetId: string
  kind: WatchedServiceKind
  name: string
  lines: string[]
  truncated: boolean
  redactedCount: number
  fetchedAt: string
  source: string
  error?: string
}

export interface UpdateDockerEventsConfigRequest {
  assetId: string
  enabled: boolean
  source?: string
}

export type EndpointLocationKind = "local" | "probe" | "hub"

export interface EndpointCheckLocation {
  id: string
  kind: EndpointLocationKind
  label: string
  assetId?: string
}

export interface MonitorEndpoint {
  id: string
  name: string
  url: string
  assetId?: string
  projectId?: string
  expectedStatus: number
  timeoutMs: number
  intervalSecs: number
  locations: EndpointCheckLocation[]
  enabled: boolean
  createdAt: string
  updatedAt: string
}

export type EndpointCheckOutcome =
  | "ok"
  | "target-failed"
  | "timeout"
  | "cert-expiring"
  | "checker-offline"

export interface EndpointCheckResult {
  checkId: string
  endpointId: string
  locationId: string
  locationKind: EndpointLocationKind
  locationLabel: string
  outcome: EndpointCheckOutcome
  httpStatus?: number
  latencyMs?: number
  certExpiresAt?: string
  certDaysRemaining?: number
  error?: string
  checkedAt: string
  checkedAtMs: number
}

export interface SaveMonitorEndpointRequest {
  id?: string
  name: string
  url: string
  assetId?: string
  projectId?: string
  expectedStatus?: number
  timeoutMs?: number
  intervalSecs?: number
  locations: EndpointCheckLocation[]
  enabled: boolean
}

export interface EndpointOverviewItem {
  endpoint: MonitorEndpoint
  latestLocal?: EndpointCheckResult
  latestExternal: EndpointCheckResult[]
  recentChecks: EndpointCheckResult[]
  coverageRatio: number
  gapCount: number
}

export interface MonitorHubSyncConfig {
  assetId: string
  hubSyncEnabled: boolean
  lastPushedAt?: string
  pendingCount: number
  offlineVisible: boolean
}

export interface SetMonitorHubSyncRequest {
  assetId: string
  enabled: boolean
}

export interface MonitorCloudLink {
  assetId: string
  cliAssetId: string
  provider: string
  account?: string
  instanceId: string
  instanceName: string
  region?: string
  shape?: string
  lifecycleState?: string
  confirmedAt: string
  lastCheckedAt?: string
}

export interface ConfirmCloudLinkRequest {
  assetId: string
  cliAssetId: string
  instanceId: string
  instanceName: string
  region?: string
  shape?: string
  lifecycleState?: string
}

export interface MonitorEventRelatedMemory {
  id: string
  title: string
  scope: string
  updatedAt: string
}

export interface MonitorEventRelatedContext {
  assetId: string
  eventId: string
  windowFromMs: number
  windowToMs: number
  operationsCount: number
  relatedMemories: MonitorEventRelatedMemory[]
}
