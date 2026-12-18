// Mock 命令：P11c 可持久化任务与交接（PRD §3.6、F-315、§8.8.3、§8.8.7）
import { emit } from "@tauri-apps/api/event"

import type {
  HandoffRevision,
  Task,
  TaskDeliveryChecks,
  TaskDetail,
  TaskInput,
  TaskQuery,
  TaskStatus,
  TaskStatusUpdateRequest,
} from "@/bindings"
import { INJECTION, secretRule } from "./lint"
import { db, fail, logActivity, newId, now } from "./state"

const ENDED = new Set<TaskStatus>(["completed", "failed", "cancelled"])

const EMPTY_DELIVERY: TaskDeliveryChecks = {
  codeChange: { status: "not-started" },
  testBuild: { status: "not-started" },
  commitPush: { status: "not-started" },
  deploy: { status: "not-started" },
  onlineVerify: { status: "not-started" },
  userGoal: { status: "not-started" },
}

function checkText(text?: string) {
  if (!text) return
  const rule = secretRule(text)
  if (rule) fail("memory-has-secret", { rule })
  if (INJECTION.test(text)) fail("memory-has-injection")
}

function renderHandoff(task: Task, rev: number): string {
  return [
    "---",
    `taskId: ${task.id}`,
    `taskKey: ${task.taskKey}`,
    `revision: ${rev}`,
    `status: ${task.status}`,
    `resultUnknown: ${task.resultUnknown}`,
    `updatedAt: ${task.updatedAt}`,
    "---",
    "",
    `# Handoff: ${task.title}`,
    "",
    ...(task.resultUnknown
      ? [
          "> **WARNING (Verification Required)**: Previous execution outcome is unknown. Verify actual state before making changes or replaying commands.",
          "",
        ]
      : []),
    "## Goal",
    task.goal,
    "",
    ...(task.userConventions.length
      ? ["## User conventions (must preserve)", ...task.userConventions.map((c) => `- ${c}`), ""]
      : []),
    ...(task.lastRealOutcome ? ["## Last real outcome", task.lastRealOutcome, ""] : []),
    "## Delivery",
    ...Object.entries(task.delivery).map(([key, step]) => `- ${key}: ${step.status} ${step.summary ?? step.evidence ?? ""}`),
    "",
    ...(task.nextSteps.length ? ["## Next steps", ...task.nextSteps.map((s) => `- ${s}`), ""] : []),
  ].join("\n")
}

function listTasks(q?: TaskQuery): Task[] {
  const includeEnded = q?.includeEnded ?? false
  const includeArchived = q?.includeArchived ?? false
  return db.tasks
    .filter((t) => (includeEnded || !ENDED.has(t.status)) && (includeArchived || !t.handoffArchived))
    .filter((t) => !q?.projectId || t.projectId === q.projectId)
    .filter((t) => !q?.assetId || t.assetIds.includes(q.assetId))
    .sort((a, b) => Number(ENDED.has(a.status)) - Number(ENDED.has(b.status)) || b.updatedAt.localeCompare(a.updatedAt))
}

function getTaskDetail(id: string): TaskDetail {
  const task = db.tasks.find((t) => t.id === id) ?? fail("not-found")
  const handoffRevisions = db.handoffRevisions[id] ?? []
  const operations = db.operations
    .filter(
      (op) =>
        (task.operationIds.includes(op.id) || op.taskId === id) &&
        (task.assetIds.includes(op.assetId) || (!!task.projectId && op.assetId === `project:${task.projectId}`))
    )
    .sort((a, b) => b.at.localeCompare(a.at))
  const relatedMemory = db.memoryEntries
    .filter(
      (e) =>
        e.taskId === id ||
        (task.projectId && e.projectId === task.projectId) ||
        (e.assetId && task.assetIds.includes(e.assetId))
    )
    .slice(0, 20)
  return { task, handoffRevisions, operations, relatedMemory }
}

function saveTask(input: TaskInput, messageId: "task-saved" | "task-status-updated" = "task-saved"): Task {
  const key = input.idempotencyKey?.trim()
  if (key) {
    const dup = db.tasks.find((t) => t.idempotencyKey === key || t.id === db.taskRequests.get(key))
    if (dup) {
      if (input.id && dup.id !== input.id) fail("scope-denied")
      return dup
    }
  }
  const title = input.title.trim()
  if (!title) fail("settings-invalid")
  checkText(title)
  checkText(input.goal)
  checkText(input.lastRealOutcome)
  checkText(input.runSummary)
  for (const list of [
    input.verifiedResults,
    input.excludedItems,
    input.decisions,
    input.changesSummary,
    input.openQuestions,
    input.userConventions,
    input.nextSteps,
  ]) {
    list?.forEach(checkText)
  }

  const existing = input.id ? db.tasks.find((t) => t.id === input.id) ?? fail("not-found") : undefined
  const current = existing?.runs.at(-1)
  if (current?.channel === "delegated" && !current.finishedAt && !ENDED.has(current.status) && current.status !== "needs-verification") fail("task-stale")
  if (existing && input.expectedRevision !== undefined && existing.revision !== input.expectedRevision) {
    fail("task-stale", { revision: existing.revision })
  }

  const ts = now()
  const id = existing?.id ?? newId("tsk")
  const taskKey = existing?.taskKey ?? `${title.toLowerCase().replace(/[^a-z0-9]+/g, "-").slice(0, 24) || "task"}-${id.slice(-4)}`
  const wasUnknown = existing?.resultUnknown || existing?.status === "needs-verification" ||
    Object.values(existing?.delivery ?? EMPTY_DELIVERY).some((step) => step.status === "unknown")
  const verifying = wasUnknown && input.resultUnknown === false
  const delivery = input.delivery ?? existing?.delivery ?? structuredClone(EMPTY_DELIVERY)
  const resultUnknown = input.status === "needs-verification" || Object.values(delivery).some((step) => step.status === "unknown") || (input.resultUnknown ?? wasUnknown)
  for (const step of Object.values(delivery)) {
    checkText(step.summary)
    checkText(step.evidence)
  }
  if (verifying) {
    if (resultUnknown || !input.lastRealOutcome?.trim() || input.lastRealOutcome.trim() === existing?.lastRealOutcome || !input.runSummary?.trim()) {
      fail("task-evidence-required")
    }
    for (const name of Object.keys(delivery) as (keyof TaskDeliveryChecks)[]) {
      const step = delivery[name]
      if (step.status === "unknown" || (existing?.delivery[name].status === "unknown" &&
        (!["passed", "failed"].includes(step.status) || !(step.summary?.trim() || step.evidence?.trim())))) {
        fail("task-evidence-required")
      }
    }
  }
  if (resultUnknown && input.status === "completed") fail("task-evidence-required")
  let status: TaskStatus = input.status ?? (verifying ? "in-progress" : existing?.status ?? "in-progress")
  if (resultUnknown && !ENDED.has(status)) status = "needs-verification"
  const projectId = input.projectId ?? existing?.projectId
  const project = db.projects.find((p) => p.id === projectId)
  if (projectId && !project && projectId !== existing?.projectId) fail("not-found")
  const assetIds = new Set([...(existing?.assetIds ?? []), ...input.assetIds])
  if (!existing && !assetIds.size) {
    for (const link of project?.links ?? []) {
      if (link.status === "confirmed" && link.verification === "valid") assetIds.add(link.assetId)
    }
  }
  for (const assetId of assetIds) {
    if (!db.assets.some((asset) => asset.id === assetId) && !existing?.assetIds.includes(assetId)) fail("not-found")
  }
  const nextRev = (existing?.revision ?? 0) + 1
  const nextHandoffRev = (existing?.latestHandoffRevision ?? 0) + 1
  const initiator = existing?.initiator ?? input.executor
  const currentExecutor = input.executor ?? existing?.currentExecutor

  const conventions = input.userConventions ?? existing?.userConventions ?? []

  const runs = structuredClone(existing?.runs ?? [])
  const execChanged = !!existing && !!input.executor && existing.currentExecutor?.agent !== input.executor.agent
  const channel = input.channel ?? "desktop"
  const prev = runs.at(-1)
  const newOperations = [...new Set(input.operationIds)].filter((id) => id.trim() && !existing?.operationIds.includes(id))
  if (!prev || execChanged || input.runSummary || prev.channel !== channel) {
    if (prev && !prev.finishedAt && (execChanged || prev.channel !== channel)) {
      prev.finishedAt = ts
    }
    runs.push({
      id: newId("run"),
      taskId: id,
      idempotencyKey: input.idempotencyKey,
      initiator,
      executor: channel === "desktop" ? input.executor : currentExecutor,
      deviceLabel: input.deviceLabel ?? existing?.deviceLabel ?? "本机",
      envId: input.envId ?? existing?.envId,
      channel,
      status,
      summary: input.runSummary?.trim() || undefined,
      operationIds: newOperations,
      startedAt: ts,
      finishedAt: ENDED.has(status) ? ts : undefined,
    })
  } else {
    prev.status = status
    prev.operationIds.push(...newOperations)
    if (ENDED.has(status) && !prev.finishedAt) prev.finishedAt = ts
  }

  const task: Task = {
    id,
    taskKey,
    title,
    goal: input.goal?.trim() ?? existing?.goal ?? title,
    projectId: project?.id,
    assetIds: [...assetIds].sort(),
    status,
    initiator,
    currentExecutor,
    executionMode: existing?.executionMode,
    executorId: existing?.executorId,
    clientId: existing?.clientId,
    workspaceId: existing?.workspaceId,
    grantRevision: existing?.grantRevision,
    returnScope: existing?.returnScope,
    readOnlyPhase: existing?.readOnlyPhase ?? false,
    deviceLabel: input.deviceLabel ?? existing?.deviceLabel ?? "本机",
    envId: input.envId ?? existing?.envId,
    revision: nextRev,
    idempotencyKey: existing ? existing.idempotencyKey : key,
    verifiedResults: input.verifiedResults ?? existing?.verifiedResults ?? [],
    excludedItems: input.excludedItems ?? existing?.excludedItems ?? [],
    decisions: input.decisions ?? existing?.decisions ?? [],
    changesSummary: input.changesSummary ?? existing?.changesSummary ?? [],
    lastRealOutcome: input.lastRealOutcome === undefined ? existing?.lastRealOutcome : input.lastRealOutcome.trim() || undefined,
    resultUnknown,
    openQuestions: input.openQuestions ?? existing?.openQuestions ?? [],
    userConventions: conventions,
    nextSteps: input.nextSteps ?? existing?.nextSteps ?? [],
    operationIds: [...(existing?.operationIds ?? []), ...newOperations],
    delivery,
    workspaceDiffs: existing?.workspaceDiffs ?? [],
    runs,
    latestHandoffRevision: nextHandoffRev,
    handoffArchived: false,
    handoffPath: `handoffs/${taskKey}.md`,
    createdAt: existing?.createdAt ?? ts,
    updatedAt: ts,
    endedAt: ENDED.has(status) ? existing?.endedAt ?? ts : undefined,
  }

  const markdown = renderHandoff(task, nextHandoffRev)
  const hrev: HandoffRevision = {
    id: newId("hrev"),
    taskId: id,
    revision: nextHandoffRev,
    status,
    executor: currentExecutor,
    envId: task.envId,
    assetIds: task.assetIds,
    markdown,
    byteCount: new TextEncoder().encode(markdown).length,
    snapshotPath: `.revisions/handoff_${id}/rev_${String(nextHandoffRev).padStart(4, "0")}.md`,
    createdAt: ts,
  }

  if (key) db.taskRequests.set(key, id)
  if (existing) db.tasks[db.tasks.indexOf(existing)] = task
  else db.tasks.unshift(task)
  db.handoffRevisions[id] = [hrev, ...(db.handoffRevisions[id] ?? [])]

  logActivity({
    kind: "task",
    assetId: task.assetIds[0],
    messageId,
    params: { title: task.title, status: task.status, revision: task.revision },
    ok: true,
  })
  void emit("tasks://changed", { taskId: id, revision: task.revision })
  void emit("memory://changed", { entryId: "*", revision: ++db.collectionRevision })
  return task
}

function updateTaskStatus(req: TaskStatusUpdateRequest): Task {
  const existing = db.tasks.find((t) => t.id === req.id) ?? fail("not-found")
  const resultUnknown = req.resultUnknown
  return saveTask({
    id: existing.id,
    expectedRevision: req.expectedRevision,
    title: existing.title,
    goal: existing.goal,
    projectId: existing.projectId,
    assetIds: existing.assetIds,
    status: req.status,
    deviceLabel: existing.deviceLabel,
    envId: existing.envId,
    verifiedResults: existing.verifiedResults,
    excludedItems: existing.excludedItems,
    decisions: existing.decisions,
    changesSummary: existing.changesSummary,
    lastRealOutcome: req.lastRealOutcome ?? existing.lastRealOutcome,
    resultUnknown,
    openQuestions: req.resultUnknown === false ? [] : existing.openQuestions,
    userConventions: existing.userConventions,
    nextSteps: req.nextSteps ?? existing.nextSteps,
    operationIds: existing.operationIds,
    delivery: req.delivery ?? existing.delivery,
    runSummary: req.runSummary,
    executor: req.executor,
    channel: "desktop",
  }, "task-status-updated")
}

function deleteTask(id: string) {
  const idx = db.tasks.findIndex((t) => t.id === id)
  if (idx < 0) fail("not-found")
  const current = db.tasks[idx].runs.at(-1)
  if (current?.channel === "delegated" && !current.finishedAt && !ENDED.has(current.status)) fail("task-stale")
  const [removed] = db.tasks.splice(idx, 1)
  delete db.handoffRevisions[id]
  logActivity({
    kind: "task",
    assetId: removed.assetIds[0],
    messageId: "task-deleted",
    params: { title: removed.title },
    ok: true,
  })
  void emit("tasks://changed", { taskId: id, revision: removed.revision + 1 })
  void emit("memory://changed", { entryId: "*", revision: ++db.collectionRevision })
}

type Args = Record<string, unknown>

export const taskHandlers: Record<string, (a: Args) => unknown> = {
  list_tasks: (a) => listTasks(a.q as TaskQuery | undefined),
  get_task_detail: (a) => getTaskDetail(a.id as string),
  save_task: (a) => saveTask(a.input as TaskInput),
  update_task_status: (a) => updateTaskStatus(a.req as TaskStatusUpdateRequest),
  delete_task: (a) => deleteTask(a.id as string),
}
