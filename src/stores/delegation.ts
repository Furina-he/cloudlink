// P12c 任务执行偏好与可验证执行端 Store（PRD §3.6、F-314、F-315、§8.8.6–7）
import { create } from "zustand"

import type {
  ExecutionOverview,
  ExecutionPreference,
  Executor,
  GlobalExecutionConfig,
  IpcError,
  ProjectExecutionPreference,
  RegisterRemoteExecutorRequest,
  SetExecutorEnabledRequest,
  UpdateExecutionConfigRequest,
  VerifyRemoteExecutorRequest,
} from "@/bindings"
import { ipc, toIpcError } from "@/lib/ipc"
import type { LoadStatus } from "./assets"

export interface EffectiveExecutionPref {
  mode: ExecutionPreference
  modeInherited: boolean
  deviceId?: string
  deviceInherited: boolean
  executorId?: string
  executorInherited: boolean
}

/** 计算项目当前实际生效的执行偏好（区分继承自全局与项目覆盖） */
export function selectEffectiveExecutionPref(
  global: GlobalExecutionConfig | undefined,
  project: ProjectExecutionPreference | undefined
): EffectiveExecutionPref {
  const gMode = global?.defaultPreference ?? "ask-as-needed"
  return {
    mode: project?.mode ?? gMode,
    modeInherited: project?.mode == null,
    deviceId: project?.defaultDeviceId ?? global?.defaultDeviceId,
    deviceInherited: project?.defaultDeviceId == null,
    executorId: project?.defaultExecutorId ?? global?.defaultExecutorId,
    executorInherited: project?.defaultExecutorId == null,
  }
}

/** 筛选已在线、可用、已启用且通过分项能力核验的执行端 */
export function selectReadyExecutors(executors: Executor[]): Executor[] {
  return executors.filter(
    (ex) =>
      ex.online &&
      ex.available &&
      ex.enabled &&
      ex.capabilities.canStart &&
      ex.capabilities.canQuery &&
      ex.capabilities.canCancel &&
      ex.capabilities.enforcesScope
  )
}

interface DelegationState {
  overview: ExecutionOverview | null
  status: LoadStatus
  error: IpcError | null
  detecting: boolean

  load: () => Promise<void>
  refresh: () => Promise<void>
  detect: () => Promise<ExecutionOverview>
  updateConfig: (req: UpdateExecutionConfigRequest) => Promise<ExecutionOverview>
  setExecutorEnabled: (req: SetExecutorEnabledRequest) => Promise<Executor>
  registerRemoteExecutor: (req: RegisterRemoteExecutorRequest) => Promise<ExecutionOverview>
  verifyRemoteExecutor: (req: VerifyRemoteExecutorRequest) => Promise<ExecutionOverview>
  removeRemoteExecutor: (executorId: string) => Promise<ExecutionOverview>
}

export const useDelegationStore = create<DelegationState>()((set, get) => ({
  overview: null,
  status: "idle",
  error: null,
  detecting: false,

  load: async () => {
    set({ status: "loading", error: null })
    try {
      const overview = await ipc.getExecutionOverview()
      set({ overview, status: "ready", error: null })
    } catch (e) {
      set({ status: "error", error: toIpcError(e) })
    }
  },

  refresh: async () => {
    try {
      const overview = await ipc.getExecutionOverview()
      set({ overview, status: "ready", error: null })
    } catch {
      // 静默刷新不打断当前操作
    }
  },

  detect: async () => {
    set({ detecting: true })
    try {
      const overview = await ipc.detectExecutors()
      set({ overview, status: "ready", error: null })
      return overview
    } catch (e) {
      throw toIpcError(e)
    } finally {
      set({ detecting: false })
    }
  },

  updateConfig: async (req) => {
    try {
      const overview = await ipc.updateExecutionConfig(req)
      set({ overview, status: "ready", error: null })
      return overview
    } catch (e) {
      throw toIpcError(e)
    }
  },

  setExecutorEnabled: async (req) => {
    try {
      const executor = await ipc.setExecutorEnabled(req)
      await get().refresh()
      return executor
    } catch (e) {
      throw toIpcError(e)
    }
  },

  registerRemoteExecutor: async (req) => {
    try {
      const overview = await ipc.registerRemoteExecutor(req)
      set({ overview, status: "ready", error: null })
      return overview
    } catch (e) {
      throw toIpcError(e)
    }
  },

  verifyRemoteExecutor: async (req) => {
    try {
      const overview = await ipc.verifyRemoteExecutor(req)
      set({ overview, status: "ready", error: null })
      return overview
    } catch (e) {
      throw toIpcError(e)
    }
  },

  removeRemoteExecutor: async (executorId) => {
    try {
      const overview = await ipc.removeRemoteExecutor(executorId)
      set({ overview, status: "ready", error: null })
      return overview
    } catch (e) {
      throw toIpcError(e)
    }
  },
}))
