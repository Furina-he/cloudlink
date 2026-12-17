// Mock 命令：P12c 任务执行偏好、执行端检测与后台委派生命周期
import { emit } from "@tauri-apps/api/event"

import type {
  CancelTaskRunRequest,
  DelegateTaskRequest,
  ExecutionOverview,
  Executor,
  Project,
  RegisterRemoteExecutorRequest,
  SetExecutorEnabledRequest,
  SwitchTaskExecutorRequest,
  Task,
  UpdateExecutionConfigRequest,
  UpdateProjectExecutionPrefRequest,
  UpdateProjectRemoteAccessRequest,
  VerifyRemoteExecutorRequest,
} from "@/bindings"
import { emitHubChanged } from "./handlers-hub"
import { db, defaultExecutors, fail, logActivity, newId, now } from "./state"

function executionOverview(): ExecutionOverview {
  return {
    config: db.executionConfig,
    executors: db.executors,
    deviceId: "local",
    deviceLabel: "本机",
  }
}

function emitExecutorsChanged() {
  void emit("executors://changed", { revision: ++db.collectionRevision })
}

function emitProjectChanged(projectId: string, revision: number) {
  void emit("projects://changed", { projectId, revision })
}

function emitTaskChanged(taskId: string, revision: number) {
  void emit("tasks://changed", { taskId, revision })
}

function detectExecutors(): ExecutionOverview {
  const ts = now()
  const enabledById = new Map(db.executors.map((e) => [e.id, e.enabled]))
  const remotes = db.executors.filter((e) => e.remote)
  db.executors = [
    ...defaultExecutors(ts).map((e) => ({
      ...e,
      enabled: e.available ? (enabledById.get(e.id) ?? false) : false,
    })),
    ...remotes,
  ]
  const available = db.executors.filter((e) => e.available).length
  logActivity({
    kind: "executor",
    messageId: "executor-detected",
    params: { available, total: db.executors.length },
    ok: true,
  })
  emitExecutorsChanged()
  return executionOverview()
}

function updateExecutionConfig(req: UpdateExecutionConfigRequest): ExecutionOverview {
  if (req.expectedRevision !== undefined && req.expectedRevision !== db.executionConfig.revision) {
    fail("execution-stale")
  }
  if (req.defaultPreference !== undefined) db.executionConfig.defaultPreference = req.defaultPreference
  if (req.defaultDeviceId !== undefined) db.executionConfig.defaultDeviceId = req.defaultDeviceId ?? undefined
  if (req.defaultExecutorId !== undefined) db.executionConfig.defaultExecutorId = req.defaultExecutorId ?? undefined
  if (req.allowRemoteDelegation !== undefined) {
    db.executionConfig.allowRemoteDelegation = req.allowRemoteDelegation
  }
  db.executionConfig.revision += 1
  logActivity({ kind: "executor", messageId: "execution-pref-updated", ok: true })
  emitExecutorsChanged()
  return executionOverview()
}

function setExecutorEnabled(req: SetExecutorEnabledRequest): Executor {
  const ex = db.executors.find((e) => e.id === req.executorId) ?? fail("not-found")
  if (req.enabled && !ex.available) fail("executor-unavailable")
  ex.enabled = req.enabled
  logActivity({
    kind: "executor",
    messageId: req.enabled ? "executor-enabled" : "executor-disabled",
    params: { name: ex.label },
    ok: true,
  })
  emitExecutorsChanged()
  return ex
}

function updateProjectRemoteAccess(req: UpdateProjectRemoteAccessRequest): Project {
  const project = db.projects.find((p) => p.id === req.projectId) ?? fail("not-found")
  if (req.expectedRevision !== undefined && req.expectedRevision !== project.revision) fail("project-stale")
  const ra = { ...req.remoteAccess }
  if (!ra.enabled) {
    ra.allowMetadata = false
    ra.allowWsRead = false
    ra.allowWsEdit = false
    ra.allowWsExec = false
    ra.allowDelegate = false
    ra.delegateOnly = false
  } else if (ra.delegateOnly) {
    ra.allowWsRead = false
    ra.allowWsEdit = false
    ra.allowWsExec = false
  }
  project.remoteAccess = ra
  project.workspaces = project.workspaces.map((w) => ({
    ...w,
    remoteAccess: {
      enabled: ra.enabled,
      readFiles: ra.enabled && !ra.delegateOnly && ra.allowWsRead,
      editFiles: ra.enabled && !ra.delegateOnly && ra.allowWsEdit,
      runCommands: ra.enabled && !ra.delegateOnly && ra.allowWsExec,
      delegateOnly: ra.enabled && ra.delegateOnly,
      summaryOnly: ra.summaryOnly,
    },
  }))
  project.revision += 1
  project.updatedAt = now()
  logActivity({ kind: "project", messageId: "project-saved", params: { name: project.name }, ok: true })
  emitProjectChanged(project.id, project.revision)
  return project
}

function updateProjectExecutionPref(req: UpdateProjectExecutionPrefRequest): Project {
  if (!req.explicitUserIntent) fail("preference-intent-required")
  const project = db.projects.find((p) => p.id === req.projectId) ?? fail("not-found")
  if (req.expectedRevision !== undefined && req.expectedRevision !== project.revision) fail("project-stale")
  project.executionPref = { ...req.executionPref }
  project.revision += 1
  project.updatedAt = now()
  logActivity({
    kind: "executor",
    messageId: "execution-pref-updated",
    params: { name: project.name },
    ok: true,
  })
  emitProjectChanged(project.id, project.revision)
  return project
}

function delegateTask(req: DelegateTaskRequest): Task {
  if (!db.executionConfig.allowRemoteDelegation) fail("delegation-disabled")
  const ex = db.executors.find((e) => e.id === req.executorId) ?? fail("executor-unavailable")
  if (!ex.available || !ex.enabled) fail("executor-unavailable")
  const ts = now()
  let task = req.taskId ? db.tasks.find((t) => t.id === req.taskId) : undefined
  if (task && req.expectedRevision !== undefined && req.expectedRevision !== task.revision) {
    fail("task-stale", { revision: task.revision })
  }
  const runId = newId("run")
  if (!task) {
    const id = newId("tsk")
    task = {
      id,
      taskKey: req.title.toLowerCase().replace(/[^a-z0-9]+/g, "-").slice(0, 32) || id,
      title: req.title,
      goal: req.goal ?? req.title,
      projectId: req.projectId,
      assetIds: req.assetIds,
      status: ex.online ? "in-progress" : req.waitForDevice ? "waiting-device" : "failed",
      initiator: req.initiator,
      currentExecutor: { agent: ex.agent, provenance: "delegated-executor" },
      executionMode: "delegate",
      executorId: ex.id,
      clientId: req.clientId,
      workspaceId: req.workspaceId,
      returnScope: req.returnScope ?? "full",
      readOnlyPhase: req.readOnlyPhase,
      deviceLabel: ex.deviceLabel,
      envId: ex.envId,
      revision: 1,
      idempotencyKey: req.idempotencyKey,
      verifiedResults: [],
      excludedItems: [],
      decisions: [],
      changesSummary: [],
      resultUnknown: false,
      openQuestions: [],
      userConventions: [],
      nextSteps: [],
      operationIds: [],
      delivery: {
        codeChange: { status: "not-started" },
        testBuild: { status: "not-started" },
        commitPush: { status: "not-started" },
        deploy: { status: "not-started" },
        onlineVerify: { status: "not-started" },
        userGoal: { status: "not-started" },
      },
      workspaceDiffs: [],
      runs: [],
      latestHandoffRevision: 1,
      handoffArchived: false,
      createdAt: ts,
      updatedAt: ts,
    }
    db.tasks.unshift(task)
  } else {
    task.status = ex.online ? "in-progress" : req.waitForDevice ? "waiting-device" : "failed"
    task.executionMode = "delegate"
    task.executorId = ex.id
    task.currentExecutor = { agent: ex.agent, provenance: "delegated-executor" }
    task.revision += 1
    task.updatedAt = ts
  }
  task.runs.push({
    id: runId,
    taskId: task.id,
    idempotencyKey: req.idempotencyKey,
    initiator: req.initiator ?? task.initiator,
    executor: { agent: ex.agent, provenance: "delegated-executor" },
    executionMode: "delegate",
    executorId: ex.id,
    clientId: req.clientId,
    deviceLabel: ex.deviceLabel,
    envId: ex.envId,
    channel: "delegated",
    status: task.status,
    summary: `已委派给 ${ex.label}`,
    operationIds: [],
    startedAt: ts,
  })
  logActivity({
    kind: "executor",
    messageId: "task-delegated",
    params: { title: task.title, executor: ex.label },
    ok: true,
  })
  emitTaskChanged(task.id, task.revision)
  return task
}

function switchTaskExecutor(req: SwitchTaskExecutorRequest, workspaceId?: string): Task {
  const task = db.tasks.find((t) => t.id === req.taskId) ?? fail("not-found")
  if (req.expectedRevision !== undefined && req.expectedRevision !== task.revision) {
    fail("task-stale", { revision: task.revision })
  }
  const project = task.projectId ? db.projects.find((p) => p.id === task.projectId) : undefined
  if (req.mode === "direct" && project?.remoteAccess.delegateOnly) {
    fail("scope-denied")
  }
  const ts = now()
  let label = "当前发起端直接执行"
  if (req.mode === "delegate") {
    if (!db.executionConfig.allowRemoteDelegation) fail("delegation-disabled")
    const ex = db.executors.find((e) => e.id === req.executorId) ?? fail("executor-unavailable")
    if (!ex.available || !ex.enabled) fail("executor-unavailable")
    const resolvedWsId =
      workspaceId ?? task.workspaceId ?? (project?.workspaces.length === 1 ? project.workspaces[0].id : undefined)
    if (project && project.workspaces.length > 1 && !resolvedWsId) {
      fail("workspace-invalid")
    }
    task.executionMode = "delegate"
    task.executorId = ex.id
    task.workspaceId = resolvedWsId
    task.currentExecutor = { agent: ex.agent, provenance: "delegated-executor" }
    task.deviceLabel = ex.deviceLabel
    task.envId = ex.envId
    label = ex.label
  } else {
    task.executionMode = "direct"
    task.executorId = undefined
    task.currentExecutor = task.initiator ?? { agent: "claude-code", provenance: "remote-client" }
  }
  task.revision += 1
  task.latestHandoffRevision += 1
  task.updatedAt = ts
  task.runs.push({
    id: newId("run"),
    taskId: task.id,
    initiator: task.initiator,
    executor: task.currentExecutor,
    executionMode: req.mode,
    executorId: task.executorId,
    deviceLabel: task.deviceLabel,
    envId: task.envId,
    channel: req.mode === "delegate" ? "delegated" : "remote-mcp",
    status: task.status,
    summary: req.reason?.trim() || `已切换为${label}`,
    operationIds: [],
    startedAt: ts,
  })
  const rev = {
    id: newId("hrev"),
    taskId: task.id,
    revision: task.latestHandoffRevision,
    status: task.status,
    executor: task.currentExecutor,
    envId: task.envId,
    assetIds: task.assetIds,
    markdown: `---\ntaskId: ${task.id}\nrevision: ${task.latestHandoffRevision}\nmode: ${req.mode}\n---\n\n# Handoff: ${task.title}\n\nSwitched executor to ${label}.\n`,
    byteCount: 160,
    snapshotPath: `.revisions/handoff_${task.id}/rev_${String(task.latestHandoffRevision).padStart(4, "0")}.md`,
    createdAt: ts,
  }
  db.handoffRevisions[task.id] = [rev, ...(db.handoffRevisions[task.id] ?? [])]
  logActivity({
    kind: "executor",
    messageId: "task-switched",
    params: { title: task.title },
    ok: true,
  })
  emitTaskChanged(task.id, task.revision)
  return task
}

function cancelTaskRun(req: CancelTaskRunRequest): Task {
  const task = db.tasks.find((t) => t.id === req.taskId) ?? fail("not-found")
  if (req.expectedRevision !== undefined && req.expectedRevision !== task.revision) {
    fail("task-stale", { revision: task.revision })
  }
  const ts = now()
  task.status = "cancelled"
  task.endedAt = ts
  task.revision += 1
  task.updatedAt = ts
  const lastRun = task.runs.at(-1)
  if (lastRun && !lastRun.finishedAt) {
    lastRun.status = "cancelled"
    lastRun.finishedAt = ts
  }
  logActivity({
    kind: "executor",
    messageId: "task-cancel-requested",
    params: { title: task.title },
    ok: true,
  })
  emitTaskChanged(task.id, task.revision)
  return task
}

function registerRemoteExecutor(req: RegisterRemoteExecutorRequest): ExecutionOverview {
  if (!req.deviceId.trim() || !req.deviceLabel.trim() || !req.label.trim()) fail("settings-invalid")
  const ts = now()
  const ex: Executor = {
    id: newId("exec_rem"),
    deviceId: req.deviceId.trim(),
    deviceLabel: req.deviceLabel.trim(),
    envId: req.envId,
    agent: req.agent,
    label: req.label.trim(),
    binaryPath: req.binaryPath,
    enabled: false,
    online: false,
    available: false,
    remote: true,
    experimental: req.experimental || req.agent === "orca",
    endpointUrl: req.endpointUrl,
    sshAssetId: req.sshAssetId,
    capabilities: {
      canStart: false,
      canQuery: false,
      canCancel: false,
      canResume: false,
      enforcesScope: false,
      returnsDiff: false,
      supportsSummaryOnly: false,
    },
    unavailableReason: req.experimental || req.agent === "orca" ? "experimental-unverified" : "remote-unreachable",
    verifiedAt: ts,
  }
  db.executors.push(ex)
  logActivity({
    kind: "executor",
    assetId: req.sshAssetId,
    messageId: "remote-executor-registered",
    params: { name: ex.label },
    ok: true,
  })
  emitExecutorsChanged()
  emitHubChanged()
  return executionOverview()
}

function verifyRemoteExecutor(req: VerifyRemoteExecutorRequest): ExecutionOverview {
  const ex = db.executors.find((e) => e.id === req.executorId && e.remote) ?? fail("not-found")
  const ts = now()
  ex.verifiedAt = ts
  if (ex.agent === "orca" || ex.experimental) {
    ex.online = true
    ex.available = false
    ex.unavailableReason = "experimental-unverified"
  } else if (ex.endpointUrl?.includes("unreachable")) {
    ex.online = false
    ex.available = false
    ex.unavailableReason = "remote-unreachable"
  } else {
    ex.online = true
    ex.available = true
    ex.version = ex.agent === "codex" ? "codex-cli 0.34.0" : "2.1.14"
    ex.unavailableReason = undefined
    ex.capabilities = {
      canStart: true,
      canQuery: true,
      canCancel: true,
      canResume: true,
      enforcesScope: true,
      returnsDiff: true,
      supportsSummaryOnly: true,
    }
  }
  logActivity({
    kind: "executor",
    assetId: ex.sshAssetId,
    messageId: "remote-executor-verified",
    params: { name: ex.label },
    ok: ex.available,
  })
  emitExecutorsChanged()
  emitHubChanged()
  return executionOverview()
}

function removeRemoteExecutor(executorId: string): ExecutionOverview {
  const idx = db.executors.findIndex((e) => e.id === executorId && e.remote)
  if (idx < 0) fail("not-found")
  db.executors.splice(idx, 1)
  emitExecutorsChanged()
  emitHubChanged()
  return executionOverview()
}

type Args = Record<string, unknown>

export const delegationHandlers: Record<string, (a: Args) => unknown> = {
  get_execution_overview: () => executionOverview(),
  detect_executors: () => detectExecutors(),
  update_execution_config: (a) => updateExecutionConfig(a.req as UpdateExecutionConfigRequest),
  set_executor_enabled: (a) => setExecutorEnabled(a.req as SetExecutorEnabledRequest),
  update_project_remote_access: (a) => updateProjectRemoteAccess(a.req as UpdateProjectRemoteAccessRequest),
  update_project_execution_pref: (a) => updateProjectExecutionPref(a.req as UpdateProjectExecutionPrefRequest),
  delegate_task: (a) => delegateTask(a.req as DelegateTaskRequest),
  switch_task_executor: (a) =>
    switchTaskExecutor(a.req as SwitchTaskExecutorRequest, a.workspaceId as string | undefined),
  cancel_task_run: (a) => cancelTaskRun(a.req as CancelTaskRunRequest),
  register_remote_executor: (a) => registerRemoteExecutor(a.req as RegisterRemoteExecutorRequest),
  verify_remote_executor: (a) => verifyRemoteExecutor(a.req as VerifyRemoteExecutorRequest),
  remove_remote_executor: (a) => removeRemoteExecutor(a.executorId as string),
}
