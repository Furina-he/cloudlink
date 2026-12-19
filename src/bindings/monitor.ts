// P15a 持续监测探针手写契约（PRD §6.2.1、§8.9），由 contract.check.ts 与 generated/monitor.ts 双向校验

export type ProbeArch = "x86_64" | "arm64"
export type ProbeServiceScope = "system" | "user" | "none"
export type ProbeServicePreference = "system-preferred" | "system-only" | "user-only"
export type ProbeLifecycleState = "disabled" | "installing" | "running" | "stopped" | "failed" | "unverified"
export type ProbePersistenceStatus = "guaranteed" | "linger-enabled" | "session-only" | "unknown"
export type ProbeCapabilityAvailability = "available" | "unavailable" | "permission-denied"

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
