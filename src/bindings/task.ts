// 手写契约（P11c 任务与交接，PRD §3.6、F-315、§8.8.3、§8.8.7）
import type { ExecutionModeChoice } from "./delegation"
import type { EnvId } from "./env"
import type { InvocationSource, Operation } from "./guard"
import type { MemoryEntry } from "./memory"
import type { RemoteReturnScope } from "./remote"

export type TaskStatus =
  | "pending"
  | "waiting-device"
  | "in-progress"
  | "waiting-confirmation"
  | "cancelling"
  | "needs-verification"
  | "waiting-acceptance"
  | "completed"
  | "failed"
  | "cancelled"

export type TaskChannel = "local-skill" | "local-cli" | "desktop" | "remote-mcp" | "delegated"

export type DeliveryStepStatus = "not-started" | "in-progress" | "passed" | "failed" | "unknown" | "skipped"

export interface TaskDeliveryStep {
  status: DeliveryStepStatus
  summary?: string
  evidence?: string
  verifiedAt?: string
}

export interface TaskDeliveryChecks {
  codeChange: TaskDeliveryStep
  testBuild: TaskDeliveryStep
  commitPush: TaskDeliveryStep
  deploy: TaskDeliveryStep
  onlineVerify: TaskDeliveryStep
  userGoal: TaskDeliveryStep
}

export type PatchApplyState = "patch-generated" | "copy-modified" | "workspace-applied"

export interface TaskFileDiff {
  id: string
  workspaceId: string
  filePath: string
  unifiedDiff: string
  patchState: PatchApplyState
  linesAdded: number
  linesRemoved: number
  verifiedHash?: string
  runId?: string
  createdAt: string
}

export interface TaskRun {
  id: string
  taskId: string
  idempotencyKey?: string
  initiator?: InvocationSource
  executor?: InvocationSource
  executionMode?: ExecutionModeChoice
  executorId?: string
  clientId?: string
  externalRunRef?: string
  deviceLabel: string
  envId?: EnvId
  channel: TaskChannel
  status: TaskStatus
  summary?: string
  operationIds: string[]
  startedAt: string
  finishedAt?: string
}

export interface Task {
  id: string
  taskKey: string
  title: string
  goal: string
  projectId?: string
  assetIds: string[]
  status: TaskStatus
  initiator?: InvocationSource
  currentExecutor?: InvocationSource
  executionMode?: ExecutionModeChoice
  executorId?: string
  clientId?: string
  workspaceId?: string
  grantRevision?: number
  returnScope?: RemoteReturnScope
  readOnlyPhase: boolean
  deviceLabel: string
  envId?: EnvId
  revision: number
  idempotencyKey?: string
  verifiedResults: string[]
  excludedItems: string[]
  decisions: string[]
  changesSummary: string[]
  lastRealOutcome?: string
  resultUnknown: boolean
  openQuestions: string[]
  userConventions: string[]
  nextSteps: string[]
  operationIds: string[]
  delivery: TaskDeliveryChecks
  workspaceDiffs: TaskFileDiff[]
  runs: TaskRun[]
  latestHandoffRevision: number
  handoffArchived: boolean
  handoffPath?: string
  createdAt: string
  updatedAt: string
  endedAt?: string
}

export interface HandoffRevision {
  id: string
  taskId: string
  revision: number
  status: TaskStatus
  executor?: InvocationSource
  envId?: EnvId
  assetIds: string[]
  markdown: string
  byteCount: number
  snapshotPath: string
  createdAt: string
}

export interface TaskQuery {
  projectId?: string
  assetId?: string
  includeEnded?: boolean
  includeArchived?: boolean
}

export interface TaskDetail {
  task: Task
  handoffRevisions: HandoffRevision[]
  operations: Operation[]
  relatedMemory: MemoryEntry[]
}

export interface TaskInput {
  id?: string
  expectedRevision?: number
  idempotencyKey?: string
  title: string
  goal?: string
  projectId?: string
  assetIds: string[]
  status?: TaskStatus
  deviceLabel?: string
  envId?: EnvId
  verifiedResults?: string[]
  excludedItems?: string[]
  decisions?: string[]
  changesSummary?: string[]
  lastRealOutcome?: string
  resultUnknown?: boolean
  openQuestions?: string[]
  userConventions?: string[]
  nextSteps?: string[]
  operationIds: string[]
  delivery?: TaskDeliveryChecks
  runSummary?: string
  executor?: InvocationSource
  channel?: TaskChannel
}

export interface TaskStatusUpdateRequest {
  id: string
  expectedRevision?: number
  status: TaskStatus
  resultUnknown?: boolean
  lastRealOutcome?: string
  runSummary?: string
  nextSteps?: string[]
  delivery?: TaskDeliveryChecks
  executor?: InvocationSource
}
