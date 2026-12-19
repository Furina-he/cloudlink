import { beforeEach, describe, expect, it, vi } from "vitest"

import type {
  HostSample,
  MonitorActionResult,
  MonitorHistoryResponse,
  ServerMonitorStatus,
  SyncMonitorResult,
} from "@/bindings"

const ipcMock = vi.hoisted(() => ({
  listServerMonitors: vi.fn<() => Promise<ServerMonitorStatus[]>>(),
  getServerMonitor: vi.fn<(assetId: string) => Promise<ServerMonitorStatus>>(),
  installServerMonitor: vi.fn<() => Promise<MonitorActionResult>>(),
  verifyServerMonitor: vi.fn<() => Promise<MonitorActionResult>>(),
  syncServerMonitor: vi.fn<() => Promise<SyncMonitorResult>>(),
  queryServerMonitorHistory: vi.fn<() => Promise<MonitorHistoryResponse>>(),
  updateServerMonitorPolicy: vi.fn<() => Promise<MonitorActionResult>>(),
  stopServerMonitor: vi.fn<() => Promise<MonitorActionResult>>(),
  uninstallServerMonitor: vi.fn<() => Promise<MonitorActionResult>>(),
  purgeServerMonitorHistory: vi.fn<() => Promise<MonitorActionResult>>(),
  readServerSshSnapshot: vi.fn<() => Promise<HostSample>>(),
}))

vi.mock("@/lib/ipc", async (actual) => {
  const mod = await actual<typeof import("@/lib/ipc")>()
  return { ...mod, ipc: { ...mod.ipc, ...ipcMock } }
})

import { useMonitorStore } from "./monitor"

function makeStatus(overrides: Partial<ServerMonitorStatus> = {}): ServerMonitorStatus {
  return {
    assetId: "ast_hk_edge",
    enabled: false,
    state: "disabled",
    serviceScope: "none",
    persistence: "unknown",
    budgetBytes: 128 * 1024 * 1024,
    retentionDays: 30,
    historyPreserved: false,
    dockerEventsEnabled: false,
    hubSyncEnabled: false,
    updatedAt: "2026-12-19T06:00:00Z",
    ...overrides,
  }
}

describe("useMonitorStore (P15a / P15b)", () => {
  beforeEach(() => {
    vi.clearAllMocks()
    useMonitorStore.setState({
      byAssetId: {},
      historyByAssetId: {},
      busyByAssetId: {},
      status: "idle",
      error: null,
    })
  })

  it("loads default-off monitors and updates on install/stop/uninstall/purge", async () => {
    const disabled = makeStatus()
    ipcMock.listServerMonitors.mockResolvedValue([disabled])
    await useMonitorStore.getState().load()
    expect(useMonitorStore.getState().byAssetId.ast_hk_edge?.state).toBe("disabled")
    expect(useMonitorStore.getState().byAssetId.ast_hk_edge?.enabled).toBe(false)

    const running = makeStatus({
      enabled: true,
      state: "running",
      serviceScope: "system",
      persistence: "guaranteed",
      installedVersion: "0.9.0",
      arch: "x86_64",
    })
    ipcMock.installServerMonitor.mockResolvedValue({ status: running, steps: [] })
    await useMonitorStore.getState().install({
      assetId: "ast_hk_edge",
      servicePreference: "system-preferred",
    })
    expect(useMonitorStore.getState().byAssetId.ast_hk_edge?.state).toBe("running")
    expect(useMonitorStore.getState().busyByAssetId.ast_hk_edge).toBeUndefined()

    const stopped = makeStatus({ ...running, state: "stopped" })
    ipcMock.stopServerMonitor.mockResolvedValue({ status: stopped, steps: [] })
    await useMonitorStore.getState().stop("ast_hk_edge")
    expect(useMonitorStore.getState().byAssetId.ast_hk_edge?.state).toBe("stopped")

    const uninstalled = makeStatus({ state: "disabled", enabled: false, historyPreserved: true })
    ipcMock.uninstallServerMonitor.mockResolvedValue({ status: uninstalled, steps: [] })
    await useMonitorStore.getState().uninstall({ assetId: "ast_hk_edge", purgeHistory: false })
    expect(useMonitorStore.getState().byAssetId.ast_hk_edge?.historyPreserved).toBe(true)

    const purged = makeStatus({ state: "disabled", enabled: false, historyPreserved: false })
    ipcMock.purgeServerMonitorHistory.mockResolvedValue({ status: purged, steps: [] })
    await useMonitorStore.getState().purgeHistory("ast_hk_edge")
    expect(useMonitorStore.getState().byAssetId.ast_hk_edge?.historyPreserved).toBe(false)
  })

  it("stores on-demand SSH snapshot without enabling the probe", async () => {
    const sample: HostSample = {
      schemaVersion: 1,
      sampleId: "ssh:boot:1",
      source: "ssh-snapshot",
      collectedAt: "2026-12-19T06:01:00Z",
      collectedAtMs: 1_766_124_060_000,
      bootId: "boot",
      uptimeSecs: 300,
      cpuUsagePct: 9.4,
      cpuCores: 2,
      load1m: 0.1,
      load5m: 0.1,
      load15m: 0.1,
      memTotalBytes: 2_000_000_000,
      memUsedBytes: 500_000_000,
      memAvailableBytes: 1_500_000_000,
      swapTotalBytes: 0,
      swapUsedBytes: 0,
      diskRootTotalBytes: 20_000_000_000,
      diskRootUsedBytes: 4_000_000_000,
      clockJumped: false,
      counterReset: false,
      storageBytes: 0,
    }
    ipcMock.readServerSshSnapshot.mockResolvedValue(sample)
    await useMonitorStore.getState().readSshSnapshot("ast_hk_edge")
    const st = useMonitorStore.getState().byAssetId.ast_hk_edge
    expect(st?.enabled).toBe(false)
    expect(st?.state).toBe("disabled")
    expect(st?.lastSample?.source).toBe("ssh-snapshot")
  })

  it("syncs history, updates retention policy, and clears cached history on purge", async () => {
    const syncedStatus = makeStatus({
      enabled: true,
      state: "running",
      serviceScope: "system",
      persistence: "guaranteed",
      installedVersion: "0.9.0",
      lastSyncedAt: "2026-12-19T06:05:00Z",
      retentionDays: 30,
    })
    ipcMock.syncServerMonitor.mockResolvedValue({
      assetId: "ast_hk_edge",
      status: syncedStatus,
      realigned: false,
      snapshotUpdated: true,
      chunksApplied: 2,
      recordsApplied: 18,
      hasMore: false,
      snapshotMs: 25,
      totalMs: 70,
    })
    const syncRes = await useMonitorStore.getState().sync({
      assetId: "ast_hk_edge",
      mode: "incremental",
    })
    expect(syncRes.recordsApplied).toBe(18)
    expect(useMonitorStore.getState().byAssetId.ast_hk_edge?.lastSyncedAt).toBe("2026-12-19T06:05:00Z")

    const hist: MonitorHistoryResponse = {
      assetId: "ast_hk_edge",
      fromMs: 1_766_000_000_000,
      toMs: 1_766_124_000_000,
      hostSeries: [],
      containers: [],
      services: [],
      events: [],
      gaps: [],
      overallCoverageRatio: 1,
    }
    ipcMock.queryServerMonitorHistory.mockResolvedValue(hist)
    await useMonitorStore.getState().loadHistory({
      assetId: "ast_hk_edge",
      fromMs: hist.fromMs,
      toMs: hist.toMs,
      includeContainers: false,
      includeServices: true,
      includeEvents: true,
    })
    expect(useMonitorStore.getState().historyByAssetId.ast_hk_edge?.overallCoverageRatio).toBe(1)

    const updatedPolicy = makeStatus({ ...syncedStatus, retentionDays: 60 })
    ipcMock.updateServerMonitorPolicy.mockResolvedValue({ status: updatedPolicy, steps: [] })
    await useMonitorStore.getState().updatePolicy({ assetId: "ast_hk_edge", retentionDays: 60 })
    expect(useMonitorStore.getState().byAssetId.ast_hk_edge?.retentionDays).toBe(60)

    const failed = makeStatus({ state: "unverified", historyPreserved: true })
    ipcMock.purgeServerMonitorHistory.mockResolvedValueOnce({ status: failed, steps: [] })
    await useMonitorStore.getState().purgeHistory("ast_hk_edge")
    expect(useMonitorStore.getState().historyByAssetId.ast_hk_edge).toEqual(hist)

    const purged = makeStatus({ state: "disabled", enabled: false, historyPreserved: false })
    ipcMock.purgeServerMonitorHistory.mockResolvedValue({ status: purged, steps: [] })
    await useMonitorStore.getState().purgeHistory("ast_hk_edge")
    expect(useMonitorStore.getState().historyByAssetId.ast_hk_edge).toBeUndefined()
  })
})
