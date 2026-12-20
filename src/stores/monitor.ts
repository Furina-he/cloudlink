// P15a–P15g 持续监测探针状态、本地历史、告警、服务只读详情、网站检查、Hub 同步与云实例去重 store
import { create } from "zustand"

import type {
  ConfirmCloudLinkRequest,
  EndpointOverviewItem,
  HostSample,
  InstallMonitorRequest,
  IpcError,
  MonitorActionResult,
  MonitorAlert,
  MonitorAlertPrefs,
  MonitorCloudLink,
  MonitorEndpoint,
  MonitorEventRelatedContext,
  MonitorHistoryQuery,
  MonitorHistoryResponse,
  MonitorHubSyncConfig,
  MonitorProgressEvent,
  ProbeServicePreference,
  SaveMonitorEndpointRequest,
  ServerMonitorStatus,
  ServiceHealthSnapshot,
  ServiceLogsRequest,
  ServiceLogsResponse,
  SetMonitorHubSyncRequest,
  SetWatchedServiceRequest,
  SyncMonitorRequest,
  SyncMonitorResult,
  UninstallMonitorRequest,
  UpdateDockerEventsConfigRequest,
  UpdateMonitorAlertPrefsRequest,
  UpdateMonitorPolicyRequest,
  WatchedServiceEntry,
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
  | "services"
  | "docker-events"
  | "hub-sync"

export interface MonitorDialogRequest {
  assetId: string
  mode: "install" | "settings"
  servicePreference?: ProbeServicePreference
}

interface MonitorState {
  byAssetId: Record<string, ServerMonitorStatus>
  historyByAssetId: Record<string, MonitorHistoryResponse>
  servicesByAssetId: Record<string, ServiceHealthSnapshot[]>
  busyByAssetId: Record<string, MonitorBusyAction | undefined>
  progressByAssetId: Record<string, MonitorProgressEvent | undefined>
  dialog: MonitorDialogRequest | null
  alerts: MonitorAlert[]
  alertPrefs: MonitorAlertPrefs
  watchedServices: WatchedServiceEntry[]
  endpoints: EndpointOverviewItem[]
  cloudLinksByAssetId: Record<string, MonitorCloudLink>
  hubSyncByAssetId: Record<string, MonitorHubSyncConfig>
  status: LoadStatus
  error: IpcError | null

  openInstallDialog: (
    assetId: string,
    mode?: "install" | "settings",
    servicePreference?: ProbeServicePreference
  ) => void
  closeInstallDialog: () => void
  load: () => Promise<void>
  refreshOne: (assetId: string) => Promise<ServerMonitorStatus>
  install: (req: InstallMonitorRequest) => Promise<MonitorActionResult>
  verify: (assetId: string) => Promise<MonitorActionResult>
  verifyAndRecover: (assetId: string) => Promise<{ verified: MonitorActionResult; synced?: SyncMonitorResult }>
  sync: (req: SyncMonitorRequest) => Promise<SyncMonitorResult>
  loadHistory: (query: MonitorHistoryQuery) => Promise<MonitorHistoryResponse>
  updatePolicy: (req: UpdateMonitorPolicyRequest) => Promise<MonitorActionResult>
  stop: (assetId: string) => Promise<MonitorActionResult>
  uninstall: (req: UninstallMonitorRequest) => Promise<MonitorActionResult>
  purgeHistory: (assetId: string) => Promise<MonitorActionResult>
  readSshSnapshot: (assetId: string) => Promise<HostSample>
  // P15c alerts
  loadAlerts: (assetId?: string) => Promise<MonitorAlert[]>
  updateAlertPrefs: (req: UpdateMonitorAlertPrefsRequest) => Promise<MonitorAlertPrefs>
  ackAlert: (alertId: string) => Promise<void>
  ackAllAlerts: (assetId?: string) => Promise<void>
  locateEvent: (assetId: string, eventId: string, observedAtMs: number) => Promise<void>
  // P15d services
  inspectServices: (assetId: string, refreshSsh?: boolean) => Promise<ServiceHealthSnapshot[]>
  setWatchedService: (req: SetWatchedServiceRequest) => Promise<WatchedServiceEntry>
  fetchServiceLogs: (req: ServiceLogsRequest) => Promise<ServiceLogsResponse>
  updateDockerEventsConfig: (req: UpdateDockerEventsConfigRequest) => Promise<ServerMonitorStatus>
  // P15e endpoints
  loadEndpoints: (windowHours?: number) => Promise<EndpointOverviewItem[]>
  saveEndpoint: (req: SaveMonitorEndpointRequest) => Promise<MonitorEndpoint>
  deleteEndpoint: (id: string) => Promise<void>
  runEndpointCheck: (id: string) => Promise<EndpointOverviewItem>
  // P15f Hub sync
  setHubSync: (req: SetMonitorHubSyncRequest) => Promise<MonitorHubSyncConfig>
  // P15g cloud dedup & event context
  loadCloudLinks: () => Promise<void>
  confirmCloudLink: (req: ConfirmCloudLinkRequest) => Promise<MonitorCloudLink>
  removeCloudLink: (assetId: string) => Promise<void>
  getEventContext: (assetId: string, eventId: string, observedAtMs: number) => Promise<MonitorEventRelatedContext>
  _onChanged: (status: ServerMonitorStatus) => void
  _onProgress: (event: MonitorProgressEvent) => void
  _onAlerts: (alerts: MonitorAlert[]) => void
}

const DEFAULT_ALERT_PREFS: MonitorAlertPrefs = {
  enabled: true,
  notifyRecovery: true,
  backfillSummaryEnabled: true,
  cooldownSecs: 300,
  osNotificationsAvailable: true,
}

export const useMonitorStore = create<MonitorState>()((set, get) => {
  const historyRequests = new Map<string, MonitorHistoryQuery>()
  const applyRemoval = (res: MonitorActionResult, purge: boolean) => {
    const { assetId, state } = res.status
    set((s) => {
      const byAssetId = { ...s.byAssetId, [assetId]: res.status }
      if (!purge || state !== "disabled" || res.status.historyPreserved) return { byAssetId }
      historyRequests.delete(assetId)
      const historyByAssetId = { ...s.historyByAssetId }
      const servicesByAssetId = { ...s.servicesByAssetId }
      delete historyByAssetId[assetId]
      delete servicesByAssetId[assetId]
      return { byAssetId, historyByAssetId, servicesByAssetId, alerts: s.alerts.filter((a) => a.assetId !== assetId) }
    })
    return res
  }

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
    servicesByAssetId: {},
    busyByAssetId: {},
    progressByAssetId: {},
    dialog: null,
    alerts: [],
    alertPrefs: DEFAULT_ALERT_PREFS,
    watchedServices: [],
    endpoints: [],
    cloudLinksByAssetId: {},
    hubSyncByAssetId: {},
    status: "idle",
    error: null,

    openInstallDialog: (assetId, mode = "install", servicePreference) =>
      set({ dialog: { assetId, mode, servicePreference } }),

    closeInstallDialog: () => set({ dialog: null }),

    load: async () => {
      set({ status: "loading", error: null })
      try {
        const list = await ipc.listServerMonitors()
        const byAssetId: Record<string, ServerMonitorStatus> = {}
        for (const item of list) {
          byAssetId[item.assetId] = item
        }
        const [alertsRes, prefsRes, watchedRes, endpointsRes, linksRes, hubRes] = await Promise.allSettled([
          ipc.listMonitorAlerts(undefined, 100),
          ipc.getMonitorAlertPrefs(),
          ipc.listWatchedServices(),
          ipc.listMonitorEndpoints(24),
          ipc.listMonitorCloudLinks(),
          ipc.listMonitorHubSyncConfigs(),
        ])
        const cloudLinksByAssetId: Record<string, MonitorCloudLink> = {}
        if (linksRes.status === "fulfilled" && Array.isArray(linksRes.value)) {
          for (const link of linksRes.value) {
            cloudLinksByAssetId[link.assetId] = link
          }
        }
        const hubSyncByAssetId: Record<string, MonitorHubSyncConfig> = {}
        if (hubRes.status === "fulfilled" && Array.isArray(hubRes.value)) {
          for (const cfg of hubRes.value) {
            hubSyncByAssetId[cfg.assetId] = cfg
          }
        }
        set({
          byAssetId,
          alerts: alertsRes.status === "fulfilled" && Array.isArray(alertsRes.value) ? alertsRes.value : [],
          alertPrefs: prefsRes.status === "fulfilled" && prefsRes.value ? prefsRes.value : DEFAULT_ALERT_PREFS,
          watchedServices:
            watchedRes.status === "fulfilled" && Array.isArray(watchedRes.value) ? watchedRes.value : [],
          endpoints:
            endpointsRes.status === "fulfilled" && Array.isArray(endpointsRes.value) ? endpointsRes.value : [],
          cloudLinksByAssetId,
          hubSyncByAssetId,
          status: "ready",
          error: null,
        })
      } catch (e) {
        set({ status: "error", error: toIpcError(e) })
      }
    },

    refreshOne: async (assetId) => {
      const status = await ipc.getServerMonitor(assetId)
      set((s) => ({ byAssetId: { ...s.byAssetId, [assetId]: status } }))
      return status
    },

    install: (req) => {
      if (get().busyByAssetId[req.assetId]) {
        return Promise.reject({ id: "monitor-busy", params: { assetId: req.assetId } } satisfies IpcError)
      }
      return runBusy(req.assetId, "install", async () => {
        set((s) => ({
          progressByAssetId: {
            ...s.progressByAssetId,
            [req.assetId]: {
              assetId: req.assetId,
              stage: "inspect-remote",
              stepIndex: 0,
              totalSteps: 4,
              steps: [],
            },
          },
        }))
        try {
          const res = await ipc.installServerMonitor(req)
          set((s) => ({ byAssetId: { ...s.byAssetId, [req.assetId]: res.status } }))
          return res
        } finally {
          set((s) => {
            const next = { ...s.progressByAssetId }
            delete next[req.assetId]
            return { progressByAssetId: next }
          })
        }
      })
    },

    verify: (assetId) =>
      runBusy(assetId, "verify", async () => {
        const res = await ipc.verifyServerMonitor(assetId)
        set((s) => ({ byAssetId: { ...s.byAssetId, [assetId]: res.status } }))
        return res
      }),

    verifyAndRecover: async (assetId) => {
      const verified = await get().verify(assetId)
      if (
        verified.status.state === "running" &&
        verified.status.enabled &&
        verified.status.installedVersion &&
        verified.status.serviceScope !== "none"
      ) {
        const synced = await get().sync({ assetId, mode: "incremental" })
        return { verified, synced }
      }
      return { verified }
    },

    sync: (req) =>
      runBusy(req.assetId, "sync", async () => {
        const res = await ipc.syncServerMonitor(req)
        set((s) => ({ byAssetId: { ...s.byAssetId, [req.assetId]: res.status } }))
        void get().loadAlerts().catch(() => undefined)
        return res
      }),

    loadHistory: async (query) => {
      historyRequests.set(query.assetId, query)
      const history = await ipc.queryServerMonitorHistory(query)
      if (historyRequests.get(query.assetId) === query) {
        set((s) => ({ historyByAssetId: { ...s.historyByAssetId, [query.assetId]: history } }))
        historyRequests.delete(query.assetId)
      }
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
      runBusy(req.assetId, "uninstall", async () =>
        applyRemoval(await ipc.uninstallServerMonitor(req), req.purgeHistory),
      ),

    purgeHistory: (assetId) =>
      runBusy(assetId, "purge", async () => applyRemoval(await ipc.purgeServerMonitorHistory(assetId), true)),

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
              dockerEventsEnabled: false,
              hubSyncEnabled: false,
              updatedAt: sample.collectedAt,
            }
        set((s) => ({ byAssetId: { ...s.byAssetId, [assetId]: next } }))
        return sample
      }),

    loadAlerts: async (assetId) => {
      const list = await ipc.listMonitorAlerts(assetId, 100)
      if (!assetId) {
        set({ alerts: list })
      }
      return list
    },

    updateAlertPrefs: async (req) => {
      const prefs = await ipc.updateMonitorAlertPrefs(req)
      set({ alertPrefs: prefs })
      return prefs
    },

    ackAlert: async (alertId) => {
      await ipc.acknowledgeMonitorAlert(alertId)
      set((s) => ({
        alerts: s.alerts.map((a) => (a.id === alertId ? { ...a, acknowledged: true } : a)),
      }))
    },

    ackAllAlerts: async (assetId) => {
      await ipc.acknowledgeAllMonitorAlerts(assetId)
      set((s) => ({
        alerts: s.alerts.map((a) => (!assetId || a.assetId === assetId ? { ...a, acknowledged: true } : a)),
      }))
    },

    locateEvent: async (assetId, eventId, observedAtMs) => {
      await ipc.locateMonitorEvent(assetId, eventId, observedAtMs)
    },

    inspectServices: (assetId, refreshSsh = false) =>
      runBusy(assetId, "services", async () => {
        const list = await ipc.inspectServerServices(assetId, refreshSsh)
        set((s) => ({ servicesByAssetId: { ...s.servicesByAssetId, [assetId]: list } }))
        return list
      }),

    setWatchedService: async (req) => {
      const entry = await ipc.setWatchedService(req)
      set((s) => {
        const others = s.watchedServices.filter(
          (w) => !(w.assetId === req.assetId && w.kind === req.kind && w.name === req.name)
        )
        const nextWatched = entry.watched ? [...others, entry] : others
        const prevSvcs = s.servicesByAssetId[req.assetId]
        const nextSvcs = prevSvcs
          ? prevSvcs.map((svc) =>
              svc.kind === req.kind && svc.name === req.name ? { ...svc, watched: entry.watched } : svc
            )
          : prevSvcs
        return {
          watchedServices: nextWatched,
          servicesByAssetId: nextSvcs
            ? { ...s.servicesByAssetId, [req.assetId]: nextSvcs }
            : s.servicesByAssetId,
        }
      })
      return entry
    },

    fetchServiceLogs: (req) => ipc.fetchServiceLogs(req),

    updateDockerEventsConfig: (req) =>
      runBusy(req.assetId, "docker-events", async () => {
        const next = await ipc.updateDockerEventsConfig(req)
        set((s) => ({ byAssetId: { ...s.byAssetId, [req.assetId]: next } }))
        return next
      }),

    loadEndpoints: async (windowHours = 24) => {
      const endpoints = await ipc.listMonitorEndpoints(windowHours)
      set({ endpoints })
      return endpoints
    },

    saveEndpoint: async (req) => {
      const ep = await ipc.saveMonitorEndpoint(req)
      await get().loadEndpoints()
      return ep
    },

    deleteEndpoint: async (id) => {
      await ipc.deleteMonitorEndpoint(id)
      set((s) => ({ endpoints: s.endpoints.filter((item) => item.endpoint.id !== id) }))
    },

    runEndpointCheck: async (id) => {
      const updated = await ipc.runMonitorEndpointCheck(id)
      set((s) => ({
        endpoints: s.endpoints.map((item) => (item.endpoint.id === id ? updated : item)),
      }))
      return updated
    },

    setHubSync: (req) =>
      runBusy(req.assetId, "hub-sync", async () => {
        const cfg = await ipc.setMonitorHubSync(req)
        set((s) => {
          const prev = s.byAssetId[req.assetId]
          return {
            hubSyncByAssetId: { ...s.hubSyncByAssetId, [req.assetId]: cfg },
            byAssetId: prev
              ? { ...s.byAssetId, [req.assetId]: { ...prev, hubSyncEnabled: cfg.hubSyncEnabled } }
              : s.byAssetId,
          }
        })
        return cfg
      }),

    loadCloudLinks: async () => {
      const links = await ipc.listMonitorCloudLinks()
      set({ cloudLinksByAssetId: Object.fromEntries(links.map((link) => [link.assetId, link])) })
    },

    confirmCloudLink: async (req) => {
      const link = await ipc.confirmMonitorCloudLink(req)
      set((s) => {
        const next = { ...s.cloudLinksByAssetId }
        for (const prev of Object.values(next)) {
          if (prev.cliAssetId === link.cliAssetId && prev.instanceId === link.instanceId) delete next[prev.assetId]
        }
        next[link.assetId] = link
        return { cloudLinksByAssetId: next }
      })
      return link
    },

    removeCloudLink: async (assetId) => {
      await ipc.removeMonitorCloudLink(assetId)
      set((s) => {
        const next = { ...s.cloudLinksByAssetId }
        delete next[assetId]
        return { cloudLinksByAssetId: next }
      })
    },

    getEventContext: (assetId, eventId, observedAtMs) =>
      ipc.getMonitorEventContext(assetId, eventId, observedAtMs),

    _onChanged: (status) => {
      set((s) => ({ byAssetId: { ...s.byAssetId, [status.assetId]: status } }))
    },

    _onProgress: (event) => {
      set((s) => ({ progressByAssetId: { ...s.progressByAssetId, [event.assetId]: event } }))
    },

    _onAlerts: (incoming) => {
      set((s) => {
        const map = new Map(s.alerts.map((a) => [a.id, a]))
        for (const a of incoming) {
          map.set(a.id, a)
        }
        const merged = Array.from(map.values()).sort((a, b) =>
          Number(a.acknowledged) - Number(b.acknowledged) || b.observedAtMs - a.observedAtMs,
        )
        return { alerts: merged.slice(0, 100) }
      })
    },
  }
})
