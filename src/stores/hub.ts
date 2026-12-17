// P13a–b 自托管 Hub、离机能力预览、离机 SSH 与云平台官方 API 适配器 Store（PRD §3.6、§6.6、§8.8.5）
import { create } from "zustand"

import type {
  DeployHubRequest,
  DeployHubResult,
  HubOverview,
  IpcError,
  PairHubRequest,
  ResolveHubConflictRequest,
  SaveOfflineCloudAdapterRequest,
  SetOfflineServerAccessRequest,
} from "@/bindings"
import { ipc, toIpcError } from "@/lib/ipc"
import type { LoadStatus } from "./assets"
import { useRemoteStore } from "./remote"

interface HubState {
  overview: HubOverview | null
  status: LoadStatus
  error: IpcError | null
  busy: boolean

  load: () => Promise<void>
  refresh: () => Promise<void>
  deployToVps: (req: DeployHubRequest) => Promise<DeployHubResult>
  pairExisting: (req: PairHubRequest) => Promise<HubOverview>
  disconnect: () => Promise<HubOverview>
  syncNow: () => Promise<HubOverview>
  setOfflineServerAccess: (req: SetOfflineServerAccessRequest) => Promise<HubOverview>
  saveOfflineCloudAdapter: (req: SaveOfflineCloudAdapterRequest) => Promise<HubOverview>
  verifyOfflineCloudAdapter: (assetId: string) => Promise<HubOverview>
  resolveConflict: (req: ResolveHubConflictRequest) => Promise<HubOverview>
}

export const useHubStore = create<HubState>()((set) => ({
  overview: null,
  status: "idle",
  error: null,
  busy: false,

  load: async () => {
    set({ status: "loading", error: null })
    try {
      const overview = await ipc.getHubOverview()
      set({ overview, status: "ready", error: null })
    } catch (e) {
      set({ status: "error", error: toIpcError(e) })
    }
  },

  refresh: async () => {
    try {
      const overview = await ipc.getHubOverview()
      set({ overview, status: "ready", error: null })
    } catch {
      // 静默刷新不打断用户当前页面
    }
  },

  deployToVps: async (req) => {
    set({ busy: true })
    try {
      const res = await ipc.deployHubToVps(req)
      set({ overview: res.overview, status: "ready", error: null })
      void useRemoteStore.getState().refresh()
      return res
    } catch (e) {
      throw toIpcError(e)
    } finally {
      set({ busy: false })
    }
  },

  pairExisting: async (req) => {
    set({ busy: true })
    try {
      const overview = await ipc.pairExistingHub(req)
      set({ overview, status: "ready", error: null })
      void useRemoteStore.getState().refresh()
      return overview
    } catch (e) {
      throw toIpcError(e)
    } finally {
      set({ busy: false })
    }
  },

  disconnect: async () => {
    set({ busy: true })
    try {
      const overview = await ipc.disconnectHub()
      set({ overview, status: "ready", error: null })
      return overview
    } catch (e) {
      throw toIpcError(e)
    } finally {
      set({ busy: false })
    }
  },

  syncNow: async () => {
    set({ busy: true })
    try {
      const overview = await ipc.syncHubNow()
      set({ overview, status: "ready", error: null })
      void useRemoteStore.getState().refresh()
      return overview
    } catch (e) {
      throw toIpcError(e)
    } finally {
      set({ busy: false })
    }
  },

  setOfflineServerAccess: async (req) => {
    set({ busy: true })
    try {
      const overview = await ipc.setOfflineServerAccess(req)
      set({ overview, status: "ready", error: null })
      return overview
    } catch (e) {
      throw toIpcError(e)
    } finally {
      set({ busy: false })
    }
  },

  saveOfflineCloudAdapter: async (req) => {
    set({ busy: true })
    try {
      const overview = await ipc.saveOfflineCloudAdapter(req)
      set({ overview, status: "ready", error: null })
      return overview
    } catch (e) {
      throw toIpcError(e)
    } finally {
      set({ busy: false })
    }
  },

  verifyOfflineCloudAdapter: async (assetId) => {
    set({ busy: true })
    try {
      const overview = await ipc.verifyOfflineCloudAdapter(assetId)
      set({ overview, status: "ready", error: null })
      return overview
    } catch (e) {
      throw toIpcError(e)
    } finally {
      set({ busy: false })
    }
  },

  resolveConflict: async (req) => {
    set({ busy: true })
    try {
      const overview = await ipc.resolveHubConflict(req)
      set({ overview, status: "ready", error: null })
      return overview
    } catch (e) {
      throw toIpcError(e)
    } finally {
      set({ busy: false })
    }
  },
}))
