// P15a / P15b 持续监测探针状态与本地缓存历史 store（按服务器 ID 索引，独立于 Skill 编译与资源表单草稿）
import { create } from "zustand"

import type {
  HostSample,
  InstallMonitorRequest,
  IpcError,
  MonitorActionResult,
  MonitorHistoryQuery,
  MonitorHistoryResponse,
  ServerMonitorStatus,
  SyncMonitorRequest,
  SyncMonitorResult,
  UninstallMonitorRequest,
  UpdateMonitorPolicyRequest,
} from "@/bindings"
import { ipc, toIpcError } from "@/lib/ipc"
import type { LoadStatus } from "./assets"

export type MonitorBusyAction =
  | "install"
  | "verify"
  | "sync"
  | "policy"
  | "stop"
  | "uninstall"
  | "purge"
  | "snapshot"

interface MonitorState {
  byAssetId: Record<string, ServerMonitorStatus>
  historyByAssetId: Record<string, MonitorHistoryResponse>
  busyByAssetId: Record<string, MonitorBusyAction | undefined>
  status: LoadStatus
  error: IpcError | null

  load: () => Promise<void>
  refreshOne: (assetId: string) => Promise<ServerMonitorStatus>
  install: (req: InstallMonitorRequest) => Promise<MonitorActionResult>
  verify: (assetId: string) => Promise<MonitorActionResult>
  sync: (req: SyncMonitorRequest) => Promise<SyncMonitorResult>
  loadHistory: (query: MonitorHistoryQuery) => Promise<MonitorHistoryResponse>
  updatePolicy: (req: UpdateMonitorPolicyRequest) => Promise<MonitorActionResult>
  stop: (assetId: string) => Promise<MonitorActionResult>
  uninstall: (req: UninstallMonitorRequest) => Promise<MonitorActionResult>
  purgeHistory: (assetId: string) => Promise<MonitorActionResult>
  readSshSnapshot: (assetId: string) => Promise<HostSample>
  _onChanged: (status: ServerMonitorStatus) => void
}

export const useMonitorStore = create<MonitorState>()((set, get) => {
  const runBusy = async <T,>(assetId: string, action: MonitorBusyAction, work: () => Promise<T>): Promise<T> => {
    set((s) => ({ busyByAssetId: { ...s.busyByAssetId, [assetId]: action } }))
    try {
      return await work()
    } finally {
      set((s) => {
        const next = { ...s.busyByAssetId }
        delete next[assetId]
        return { busyByAssetId: next }
      })
    }
  }

  return {
    byAssetId: {},
    historyByAssetId: {},
    busyByAssetId: {},
    status: "idle",
    error: null,

    load: async () => {
      set({ status: "loading", error: null })
      try {
        const list = await ipc.listServerMonitors()
        const byAssetId: Record<string, ServerMonitorStatus> = {}
        for (const item of list) {
          byAssetId[item.assetId] = item
        }
        set({ byAssetId, status: "ready", error: null })
      } catch (e) {
        set({ status: "error", error: toIpcError(e) })
      }
    },

    refreshOne: async (assetId) => {
      const status = await ipc.getServerMonitor(assetId)
      set((s) => ({ byAssetId: { ...s.byAssetId, [assetId]: status } }))
      return status
    },

    install: (req) =>
      runBusy(req.assetId, "install", async () => {
        const res = await ipc.installServerMonitor(req)
        set((s) => ({ byAssetId: { ...s.byAssetId, [req.assetId]: res.status } }))
        return res
      }),

    verify: (assetId) =>
      runBusy(assetId, "verify", async () => {
        const res = await ipc.verifyServerMonitor(assetId)
        set((s) => ({ byAssetId: { ...s.byAssetId, [assetId]: res.status } }))
        return res
      }),

    sync: (req) =>
      runBusy(req.assetId, "sync", async () => {
        const res = await ipc.syncServerMonitor(req)
        set((s) => ({ byAssetId: { ...s.byAssetId, [req.assetId]: res.status } }))
        return res
      }),

    loadHistory: async (query) => {
      const history = await ipc.queryServerMonitorHistory(query)
      set((s) => ({ historyByAssetId: { ...s.historyByAssetId, [query.assetId]: history } }))
      return history
    },

    updatePolicy: (req) =>
      runBusy(req.assetId, "policy", async () => {
        const res = await ipc.updateServerMonitorPolicy(req)
        set((s) => ({ byAssetId: { ...s.byAssetId, [req.assetId]: res.status } }))
        return res
      }),

    stop: (assetId) =>
      runBusy(assetId, "stop", async () => {
        const res = await ipc.stopServerMonitor(assetId)
        set((s) => ({ byAssetId: { ...s.byAssetId, [assetId]: res.status } }))
        return res
      }),

    uninstall: (req) =>
      runBusy(req.assetId, "uninstall", async () => {
        const res = await ipc.uninstallServerMonitor(req)
        set((s) => {
          const nextHistory = { ...s.historyByAssetId }
          if (req.purgeHistory) delete nextHistory[req.assetId]
          return {
            byAssetId: { ...s.byAssetId, [req.assetId]: res.status },
            historyByAssetId: nextHistory,
          }
        })
        return res
      }),

    purgeHistory: (assetId) =>
      runBusy(assetId, "purge", async () => {
        const res = await ipc.purgeServerMonitorHistory(assetId)
        set((s) => {
          const nextHistory = { ...s.historyByAssetId }
          delete nextHistory[assetId]
          return {
            byAssetId: { ...s.byAssetId, [assetId]: res.status },
            historyByAssetId: nextHistory,
          }
        })
        return res
      }),

    readSshSnapshot: (assetId) =>
      runBusy(assetId, "snapshot", async () => {
        const sample = await ipc.readServerSshSnapshot(assetId)
        const prev = get().byAssetId[assetId]
        const next: ServerMonitorStatus = prev
          ? { ...prev, lastSample: sample, lastSampleAt: sample.collectedAt, updatedAt: sample.collectedAt }
          : {
              assetId,
              enabled: false,
              state: "disabled",
              serviceScope: "none",
              persistence: "unknown",
              lastSample: sample,
              lastSampleAt: sample.collectedAt,
              budgetBytes: 128 * 1024 * 1024,
              retentionDays: 30,
              historyPreserved: false,
              updatedAt: sample.collectedAt,
            }
        set((s) => ({ byAssetId: { ...s.byAssetId, [assetId]: next } }))
        return sample
      }),

    _onChanged: (status) => {
      set((s) => ({ byAssetId: { ...s.byAssetId, [status.assetId]: status } }))
    },
  }
})
