// Mock 命令：P14a 暂缓后台委派执行，保留只读概览、项目远程访问与既有任务取消
import { emit } from "@tauri-apps/api/event"

import type {
  CancelTaskRunRequest,
  ExecutionOverview,
  Project,
  Task,
  UpdateProjectRemoteAccessRequest,
} from "@/bindings"
import { db, fail, logActivity, now } from "./state"

function executionOverview(): ExecutionOverview {
  return {
    config: db.executionConfig,
    executors: db.executors,
    deviceId: "local",
    deviceLabel: "本机",
  }
}

function delegationPaused(): never {
  return fail("delegation-paused")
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

function emitProjectChanged(projectId: string, revision: number) {
  void emit("projects://changed", { projectId, revision })
}

function emitTaskChanged(taskId: string, revision: number) {
  void emit("tasks://changed", { taskId, revision })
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

type Args = Record<string, unknown>

export const delegationHandlers: Record<string, (a: Args) => unknown> = {
  get_execution_overview: () => executionOverview(),
  detect_executors: () => delegationPaused(),
  update_execution_config: () => delegationPaused(),
  set_executor_enabled: () => delegationPaused(),
  update_project_remote_access: (a) => updateProjectRemoteAccess(a.req as UpdateProjectRemoteAccessRequest),
  update_project_execution_pref: () => delegationPaused(),
  delegate_task: () => delegationPaused(),
  switch_task_executor: () => delegationPaused(),
  cancel_task_run: (a) => cancelTaskRun(a.req as CancelTaskRunRequest),
  register_remote_executor: () => delegationPaused(),
  verify_remote_executor: () => delegationPaused(),
  remove_remote_executor: () => delegationPaused(),
}
