// P11c 可持久化任务与交接 Store（PRD §3.6、F-315、§8.8.3、§8.8.7）
import { create } from "zustand"

import type {
  CancelTaskRunRequest,
  DelegateTaskRequest,
  IpcError,
  SwitchTaskExecutorRequest,
  Task,
  TaskDetail,
  TaskInput,
  TaskStatus,
  TaskStatusUpdateRequest,
} from "@/bindings"
import { ipc, toIpcError } from "@/lib/ipc"
import type { LoadStatus } from "./assets"

export const ENDED_TASK_STATUSES: ReadonlySet<TaskStatus> = new Set(["completed", "failed", "cancelled"])
export const ATTENTION_TASK_STATUSES: ReadonlySet<TaskStatus> = new Set([
  "waiting-device",
  "waiting-confirmation",
  "needs-verification",
  "waiting-acceptance",
])

export function isTaskEnded(status: TaskStatus): boolean {
  return ENDED_TASK_STATUSES.has(status)
}

export function isTaskAttention(task: Task): boolean {
  return !isTaskEnded(task.status) && (task.resultUnknown || ATTENTION_TASK_STATUSES.has(task.status))
}

interface TaskState {
  items: Task[]
  detailById: Record<string, TaskDetail>
  status: LoadStatus
  error: IpcError | null

  load: () => Promise<void>
  refresh: (taskId?: string) => Promise<void>
  loadDetail: (id: string) => Promise<TaskDetail>
  save: (input: TaskInput) => Promise<Task>
  updateStatus: (req: TaskStatusUpdateRequest) => Promise<Task>
  delegate: (req: DelegateTaskRequest) => Promise<Task>
  switchExecutor: (req: SwitchTaskExecutorRequest, workspaceId?: string) => Promise<Task>
  cancelRun: (req: CancelTaskRunRequest) => Promise<Task>
  remove: (id: string) => Promise<void>
}

export const useTaskStore = create<TaskState>()((set, get) => ({
  items: [],
  detailById: {},
  status: "idle",
  error: null,

  load: async () => {
    set({ status: "loading", error: null })
    try {
      const items = await ipc.listTasks({ includeEnded: true, includeArchived: true })
      set({ items, status: "ready", error: null })
    } catch (e) {
      set({ status: "error", error: toIpcError(e) })
    }
  },

  refresh: async (taskId) => {
    try {
      const items = await ipc.listTasks({ includeEnded: true, includeArchived: true })
      set({ items, status: "ready", error: null })
      if (taskId && get().detailById[taskId]) {
        const exists = items.some((t) => t.id === taskId)
        if (exists) {
          const detail = await ipc.getTaskDetail(taskId)
          set((s) => ({ detailById: { ...s.detailById, [taskId]: detail } }))
        } else {
          set((s) => {
            const next = { ...s.detailById }
            delete next[taskId]
            return { detailById: next }
          })
        }
      }
    } catch {
      // 静默刷新失败不打断用户当前页面
    }
  },

  loadDetail: async (id) => {
    const detail = await ipc.getTaskDetail(id)
    set((s) => ({ detailById: { ...s.detailById, [id]: detail } }))
    return detail
  },

  save: async (input) => {
    const saved = await ipc.saveTask(input)
    await get().refresh(saved.id)
    return saved
  },

  updateStatus: async (req) => {
    const updated = await ipc.updateTaskStatus(req)
    await get().refresh(updated.id)
    return updated
  },

  delegate: async (req) => {
    const updated = await ipc.delegateTask(req)
    await get().refresh(updated.id)
    return updated
  },

  switchExecutor: async (req, workspaceId) => {
    const updated = await ipc.switchTaskExecutor(req, workspaceId)
    await get().refresh(updated.id)
    return updated
  },

  cancelRun: async (req) => {
    const updated = await ipc.cancelTaskRun(req)
    await get().refresh(updated.id)
    return updated
  },

  remove: async (id) => {
    await ipc.deleteTask(id)
    set((s) => {
      const next = { ...s.detailById }
      delete next[id]
      return {
        items: s.items.filter((t) => t.id !== id),
        detailById: next,
      }
    })
  },
}))
