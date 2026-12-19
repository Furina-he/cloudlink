// Mock 命令：P15a / P15b 持续监测探针生命周期、本地分层历史缓存、增量同步与策略调整
import { emit } from "@tauri-apps/api/event"

import type {
  CollectionGap,
  HostSample,
  InstallMonitorRequest,
  MonitorActionResult,
  MonitorCoverageInfo,
  MonitorEvent,
  MonitorHistoryQuery,
  MonitorHistoryResponse,
  ProbeErrorCode,
  ProbeServiceScope,
  ServerMonitorStatus,
  ServiceStateRecord,
  SyncMonitorRequest,
  SyncMonitorResult,
  TieredHostPoint,
  UninstallMonitorRequest,
  UpdateMonitorPolicyRequest,
} from "@/bindings"
import { db, fail, logActivity, now, serverById } from "./state"

let monitorRevision = 1

function monitorScenario(): string {
  if (typeof window === "undefined") return ""
  return new URLSearchParams(window.location.search).get("monitorScenario") ?? ""
}

function defaultStatus(assetId: string): ServerMonitorStatus {
  return {
    assetId,
    enabled: false,
    state: "disabled",
    serviceScope: "none",
    persistence: "unknown",
    budgetBytes: 128 * 1024 * 1024,
    retentionDays: 30,
    historyPreserved: false,
    updatedAt: now(),
  }
}

function mockSample(source: "probe" | "ssh-snapshot", storageBytes: number): HostSample {
  const ts = now()
  const ms = Date.parse(ts)
  return {
    schemaVersion: 1,
    sampleId: `${source}:boot-mock:${ms}`,
    source,
    collectedAt: ts,
    collectedAtMs: ms,
    bootId: "boot-mock-0001",
    uptimeSecs: 432_180,
    cpuUsagePct: source === "probe" ? 14.2 : 11.8,
    cpuCores: 4,
    load1m: 0.42,
    load5m: 0.35,
    load15m: 0.28,
    memTotalBytes: 4 * 1024 * 1024 * 1024,
    memUsedBytes: 1_840 * 1024 * 1024,
    memAvailableBytes: 2_256 * 1024 * 1024,
    swapTotalBytes: 1024 * 1024 * 1024,
    swapUsedBytes: 64 * 1024 * 1024,
    diskRootTotalBytes: 40 * 1024 * 1024 * 1024,
    diskRootUsedBytes: 13_800 * 1024 * 1024,
    diskReadBytesPerSec: source === "probe" ? 4096 : undefined,
    diskWriteBytesPerSec: source === "probe" ? 12288 : undefined,
    netRxBytesPerSec: source === "probe" ? 32768 : undefined,
    netTxBytesPerSec: source === "probe" ? 16384 : undefined,
    clockJumped: false,
    counterReset: false,
    storageBytes,
  }
}

function buildMockCoverage(
  assetId: string,
  retentionDays: number,
  budgetBytes: number,
  storageBytes: number,
  trimmedByBudget: boolean
): MonitorCoverageInfo {
  const nowMs = Date.parse(now())
  const spanDays = trimmedByBudget ? Math.min(retentionDays, 9) : Math.min(retentionDays, 14)
  const earliestMs = nowMs - spanDays * 86_400_000
  return {
    sourceDbId: `pdb_mock_${assetId}`,
    hostIdentity: `mock-host-id:${assetId}`,
    rollupRevision: 1,
    retentionDays,
    budgetBytes,
    storageBytes,
    earliestAvailableMs: earliestMs,
    latestAvailableMs: nowMs,
    hostRawStartMs: nowMs - 24 * 3_600_000,
    host1mStartMs: nowMs - Math.min(spanDays, 7) * 86_400_000,
    host5mStartMs: earliestMs,
    containerStartMs: earliestMs,
    eventsStartMs: earliestMs,
    trimmedByBudget,
    trimmedReason: trimmedByBudget ? "evicted-container-raw" : undefined,
    lastPrunedAtMs: nowMs - 60_000,
  }
}

function buildMockHistory(
  assetId: string,
  coverage: MonitorCoverageInfo,
  includeNocturnalIncident: boolean
): MonitorHistoryResponse {
  const nowMs = Date.parse(now())
  const fromMs = coverage.earliestAvailableMs ?? nowMs - 24 * 3_600_000
  const hostSeries: TieredHostPoint[] = []
  for (let i = 12; i >= 0; i -= 1) {
    const bucketStartMs = nowMs - i * 300_000
    const isSpike = includeNocturnalIncident && i === 6
    hostSeries.push({
      layer: i <= 2 ? "raw" : "5m",
      bucketStartMs,
      bucketEndMs: i <= 2 ? bucketStartMs : bucketStartMs + 300_000,
      cpuAvgPct: isSpike ? 88.4 : 16.5,
      cpuMinPct: isSpike ? 42.0 : 11.2,
      cpuMaxPct: isSpike ? 96.2 : 24.8,
      memUsedAvgBytes: isSpike ? 3_650 * 1024 * 1024 : 1_840 * 1024 * 1024,
      memUsedMinBytes: 1_720 * 1024 * 1024,
      memUsedMaxBytes: isSpike ? 3_880 * 1024 * 1024 : 1_960 * 1024 * 1024,
      memTotalBytes: 4 * 1024 * 1024 * 1024,
      swapUsedMaxBytes: isSpike ? 512 * 1024 * 1024 : 64 * 1024 * 1024,
      diskRootUsedMaxBytes: 13_800 * 1024 * 1024,
      diskRootTotalBytes: 40 * 1024 * 1024 * 1024,
      load1mAvg: isSpike ? 4.2 : 0.42,
      load1mMax: isSpike ? 5.1 : 0.65,
      diskReadAvgBps: 4096,
      diskWriteAvgBps: 12288,
      netRxAvgBps: 32768,
      netTxAvgBps: 16384,
      sampleCount: i <= 2 ? 1 : 20,
      coverageRatio: 1.0,
      source: "probe",
      clockJumped: false,
      counterReset: false,
    })
  }

  const events: MonitorEvent[] = includeNocturnalIncident
    ? [
        {
          eventId: `evt:mem:${assetId}:1`,
          seq: 1,
          kind: "host-memory-high",
          severity: "critical",
          subjectType: "host",
          subjectId: "memory",
          source: "probe",
          observedAt: new Date(nowMs - 6 * 300_000).toISOString(),
          observedAtMs: nowMs - 6 * 300_000,
          summary: "host-memory-high:memory",
          detail: "pct=94.7 peak=94.7",
          value: 94.7,
          threshold: 92,
        },
        {
          eventId: `evt:svc:${assetId}:2`,
          seq: 2,
          kind: "service-failed",
          severity: "critical",
          subjectType: "service",
          subjectId: "nginx.service",
          source: "systemd-dbus",
          observedAt: new Date(nowMs - 5 * 300_000).toISOString(),
          observedAtMs: nowMs - 5 * 300_000,
          summary: "service-failed:nginx.service",
          detail: "state=active->failed result=exit-code exit=1",
          value: 1,
        },
        {
          eventId: `evt:reboot:${assetId}:3`,
          seq: 3,
          kind: "host-reboot",
          severity: "critical",
          subjectType: "host",
          subjectId: "host",
          source: "probe",
          observedAt: new Date(nowMs - 3 * 300_000).toISOString(),
          observedAtMs: nowMs - 3 * 300_000,
          summary: "host-reboot",
          detail: "prev_boot=boot-0 curr_boot=boot-1",
        },
      ]
    : []

  const gaps: CollectionGap[] = includeNocturnalIncident
    ? [
        {
          gapId: `gap:reboot:${assetId}:1`,
          seq: 1,
          startMs: nowMs - 3 * 300_000 - 180_000,
          endMs: nowMs - 3 * 300_000,
          durationSecs: 180,
          reason: "host-reboot",
          source: "probe",
        },
      ]
    : []

  const services: ServiceStateRecord[] = [
    {
      recordId: `svc:cp:nginx:${nowMs}`,
      unitName: "nginx.service",
      source: "systemd-dbus",
      observedAt: new Date(nowMs - 60_000).toISOString(),
      observedAtMs: nowMs - 60_000,
      activeState: "active",
      subState: "running",
      loadState: "loaded",
      result: "success",
      execMainStatus: 0,
      nRestarts: includeNocturnalIncident ? 1 : 0,
      isCheckpoint: true,
    },
  ]

  return {
    assetId,
    fromMs,
    toMs: nowMs,
    sourceCacheUpdatedAt: now(),
    coverage,
    hostSeries,
    containers: [],
    services,
    events,
    gaps,
    overallCoverageRatio: 1.0,
  }
}

function getOrDefault(assetId: string): ServerMonitorStatus {
  return db.serverMonitors.get(assetId) ?? defaultStatus(assetId)
}

function saveAndEmit(status: ServerMonitorStatus) {
  db.serverMonitors.set(status.assetId, status)
  monitorRevision += 1
  void emit("monitor://changed", { assetId: status.assetId, status, revision: monitorRevision })
}

export const monitorHandlers: Record<string, (args: Record<string, unknown>) => unknown> = {
  list_server_monitors: () =>
    db.assets
      .filter((a) => a.type === "vps")
      .map((a) => getOrDefault(a.id)),

  get_server_monitor: ({ assetId }) => {
    const server = serverById(assetId as string)
    return getOrDefault(server.id)
  },

  install_server_monitor: ({ req }) => {
    const r = req as InstallMonitorRequest
    const server = serverById(r.assetId)
    if (!server.connection.verified?.ok) {
      fail("monitor-not-verified")
    }
    const prev = getOrDefault(server.id)
    const scen = monitorScenario()
    const ts = now()

    const failWith = (code: ProbeErrorCode, rolledBack = false): MonitorActionResult => {
      const next: ServerMonitorStatus = {
        ...prev,
        state: rolledBack ? "running" : code === "ssh-unavailable" ? "unverified" : "failed",
        lastError: { code, at: ts, rolledBack },
        updatedAt: ts,
      }
      saveAndEmit(next)
      logActivity({
        kind: "monitor",
        messageId: rolledBack ? "monitor-rolled-back" : "monitor-install-failed",
        ok: false,
        assetId: server.id,
        params: { name: server.name, version: prev.installedVersion ?? "0.9.0" },
      })
      return {
        status: next,
        steps: [
          {
            step: "inspect-remote",
            ok: code !== "ssh-unavailable",
            code: code === "ssh-unavailable" ? code : undefined,
            ms: 42,
          },
          { step: "activate-service", ok: false, code, ms: 128 },
        ],
      }
    }

    if (scen === "signature-invalid") return failWith("signature-invalid")
    if (scen === "unmanaged-conflict") return failWith("unmanaged-conflict")
    if (scen === "permission-denied" && r.servicePreference !== "user-only") return failWith("permission-denied")
    if (scen === "rollback" && prev.installedVersion) return failWith("rollback-succeeded", true)
    if (scen === "install-fail") return failWith("health-check-failed")

    const isUser = r.servicePreference === "user-only" || scen === "user-session-only" || scen === "user-linger"
    const scope: ProbeServiceScope = isUser ? "user" : "system"
    const persistence = !isUser
      ? "guaranteed"
      : scen === "user-session-only"
        ? "session-only"
        : "linger-enabled"
    const trimmedByBudget = scen === "budget-trimmed"
    const storageBytes = trimmedByBudget ? 122 * 1024 * 1024 : (prev.storageBytes ?? 2_480_000)
    const budgetBytes = (r.budgetMib ?? 128) * 1024 * 1024
    const retentionDays = r.retentionDays ?? 30
    const sample = mockSample("probe", storageBytes)
    const wasUpgrade = Boolean(prev.installedVersion)
    const coverage = buildMockCoverage(server.id, retentionDays, budgetBytes, storageBytes, trimmedByBudget)

    const next: ServerMonitorStatus = {
      assetId: server.id,
      enabled: true,
      state: "running",
      serviceScope: scope,
      persistence,
      installedVersion: "0.9.0",
      targetVersion: "0.9.0",
      arch: server.connection.sshAlias.includes("arm") ? "arm64" : "x86_64",
      runningUser: scope === "system" ? "cloudlink-probe" : (server.connection.user ?? "ubuntu"),
      lastVerifiedAt: ts,
      lastSampleAt: sample.collectedAt,
      lastSample: sample,
      capabilities: {
        hostMetrics: "available",
        cgroupV2: "available",
        systemdDbus: "available",
        dockerEvents: "unavailable",
        listeningSockets: 0,
        runningUser: scope === "system" ? "cloudlink-probe" : (server.connection.user ?? "ubuntu"),
        runningUid: scope === "system" ? 998 : 1000,
        hasDockerSocketAccess: false,
      },
      storageBytes,
      budgetBytes,
      retentionDays,
      historyPreserved: false,
      hostFingerprint: `mock-host-id:${server.id}`,
      sourceDbId: coverage.sourceDbId,
      coverage,
      lastSyncedAt: prev.lastSyncedAt,
      lastError: undefined,
      updatedAt: ts,
    }
    saveAndEmit(next)
    if (scen === "nocturnal-incident" || trimmedByBudget) {
      db.monitorHistoryCache.set(server.id, buildMockHistory(server.id, coverage, scen === "nocturnal-incident"))
    }
    logActivity({
      kind: "monitor",
      messageId: wasUpgrade ? "monitor-upgraded" : "monitor-installed",
      ok: true,
      assetId: server.id,
      params: { name: server.name, version: "0.9.0" },
    })
    return {
      status: next,
      steps: [
        { step: "inspect-remote", ok: true, ms: 38 },
        { step: "select-scope", ok: true, ms: 2 },
        { step: "verify-artifact", ok: true, ms: 18 },
        { step: "transfer-binary", ok: true, ms: 95 },
        { step: "activate-service", ok: true, ms: 160 },
        { step: "verify-readback", ok: true, ms: 44 },
      ],
    } satisfies MonitorActionResult
  },

  verify_server_monitor: ({ assetId }) => {
    const server = serverById(assetId as string)
    if (!server.connection.verified?.ok) fail("monitor-not-verified")
    const prev = getOrDefault(server.id)
    const ts = now()
    if (monitorScenario() === "unverified") {
      const next: ServerMonitorStatus = {
        ...prev,
        state: "unverified",
        lastError: { code: "ssh-unavailable", at: ts, rolledBack: false },
        updatedAt: ts,
      }
      saveAndEmit(next)
      logActivity({
        kind: "monitor",
        messageId: "monitor-verified",
        ok: false,
        assetId: server.id,
        params: { name: server.name },
      })
      return {
        status: next,
        steps: [{ step: "inspect-remote", ok: false, code: "ssh-unavailable", ms: 55 }],
      } satisfies MonitorActionResult
    }
    const sample = prev.installedVersion ? mockSample("probe", prev.storageBytes ?? 2_480_000) : prev.lastSample
    const next: ServerMonitorStatus = {
      ...prev,
      state: prev.installedVersion ? (prev.state === "stopped" ? "stopped" : "running") : "disabled",
      lastVerifiedAt: ts,
      lastSampleAt: sample?.collectedAt ?? prev.lastSampleAt,
      lastSample: sample,
      lastError: undefined,
      updatedAt: ts,
    }
    saveAndEmit(next)
    logActivity({
      kind: "monitor",
      messageId: "monitor-verified",
      ok: true,
      assetId: server.id,
      params: { name: server.name },
    })
    return {
      status: next,
      steps: [
        { step: "inspect-remote", ok: true, ms: 35 },
        { step: "verify-readback", ok: true, ms: 40 },
      ],
    } satisfies MonitorActionResult
  },

  sync_server_monitor: ({ req }) => {
    const r = req as SyncMonitorRequest
    const server = serverById(r.assetId)
    if (!server.connection.verified?.ok) fail("monitor-not-verified")
    const prev = getOrDefault(server.id)
    const scen = monitorScenario()
    const ts = now()
    const trimmedByBudget = scen === "budget-trimmed" || Boolean(prev.coverage?.trimmedByBudget)
    const storageBytes = trimmedByBudget ? 122 * 1024 * 1024 : (prev.storageBytes ?? 3_120_000)
    const coverage = buildMockCoverage(
      server.id,
      prev.retentionDays || 30,
      prev.budgetBytes || 128 * 1024 * 1024,
      storageBytes,
      trimmedByBudget
    )
    const sample = mockSample("probe", storageBytes)
    const history = buildMockHistory(server.id, coverage, scen === "nocturnal-incident")
    db.monitorHistoryCache.set(server.id, history)

    const next: ServerMonitorStatus = {
      ...prev,
      lastSampleAt: sample.collectedAt,
      lastSample: sample,
      lastVerifiedAt: ts,
      lastSyncedAt: ts,
      storageBytes,
      sourceDbId: coverage.sourceDbId,
      coverage,
      lastError: undefined,
      updatedAt: ts,
    }
    saveAndEmit(next)
    const recordsApplied = history.hostSeries.length + history.events.length + history.gaps.length + history.services.length
    logActivity({
      kind: "monitor",
      messageId: "monitor-synced",
      ok: true,
      assetId: server.id,
      params: { name: server.name, records: recordsApplied },
    })
    return {
      assetId: server.id,
      status: next,
      coverage,
      realigned: false,
      snapshotUpdated: true,
      chunksApplied: 2,
      recordsApplied,
      hasMore: false,
      snapshotMs: 28,
      totalMs: 84,
    } satisfies SyncMonitorResult
  },

  query_server_monitor_history: ({ query }) => {
    const q = query as MonitorHistoryQuery
    const server = serverById(q.assetId)
    const cached = db.monitorHistoryCache.get(server.id)
    if (!cached) {
      return {
        assetId: server.id,
        fromMs: q.fromMs,
        toMs: q.toMs,
        sourceCacheUpdatedAt: getOrDefault(server.id).lastSyncedAt,
        coverage: getOrDefault(server.id).coverage,
        hostSeries: [],
        containers: [],
        services: [],
        events: [],
        gaps: [],
        overallCoverageRatio: 0,
      } satisfies MonitorHistoryResponse
    }
    return {
      ...cached,
      fromMs: q.fromMs,
      toMs: q.toMs,
      containers: q.includeContainers ? cached.containers : [],
      services: q.includeServices ? cached.services : [],
      events: q.includeEvents ? cached.events : [],
      gaps: q.includeEvents ? cached.gaps : [],
    } satisfies MonitorHistoryResponse
  },

  update_server_monitor_policy: ({ req }) => {
    const r = req as UpdateMonitorPolicyRequest
    const server = serverById(r.assetId)
    if (!server.connection.verified?.ok) fail("monitor-not-verified")
    const prev = getOrDefault(server.id)
    const ts = now()
    const retentionDays = Math.min(90, Math.max(7, Math.round(r.retentionDays)))
    const budgetBytes = r.budgetMib
      ? Math.min(512, Math.max(32, Math.round(r.budgetMib))) * 1024 * 1024
      : prev.budgetBytes
    const trimmedByBudget = monitorScenario() === "budget-trimmed" && retentionDays >= 14
    const storageBytes = trimmedByBudget
      ? 122 * 1024 * 1024
      : Math.min(prev.storageBytes ?? 2_480_000, Math.round(budgetBytes * 0.6))
    const coverage = buildMockCoverage(server.id, retentionDays, budgetBytes, storageBytes, trimmedByBudget)

    const next: ServerMonitorStatus = {
      ...prev,
      retentionDays,
      budgetBytes,
      storageBytes,
      coverage,
      lastError: undefined,
      updatedAt: ts,
    }
    saveAndEmit(next)
    const prevHist = db.monitorHistoryCache.get(server.id)
    if (prevHist) {
      db.monitorHistoryCache.set(server.id, { ...prevHist, coverage })
    }
    logActivity({
      kind: "monitor",
      messageId: "monitor-policy-updated",
      ok: true,
      assetId: server.id,
      params: { name: server.name, days: retentionDays },
    })
    return {
      status: next,
      steps: [{ step: "update-policy", ok: true, ms: 46 }],
    } satisfies MonitorActionResult
  },

  stop_server_monitor: ({ assetId }) => {
    const server = serverById(assetId as string)
    const prev = getOrDefault(server.id)
    const ts = now()
    const next: ServerMonitorStatus = {
      ...prev,
      state: "stopped",
      lastVerifiedAt: ts,
      lastError: undefined,
      updatedAt: ts,
    }
    saveAndEmit(next)
    logActivity({
      kind: "monitor",
      messageId: "monitor-stopped",
      ok: true,
      assetId: server.id,
      params: { name: server.name },
    })
    return { status: next, steps: [{ step: "stop-service", ok: true, ms: 50 }] } satisfies MonitorActionResult
  },

  uninstall_server_monitor: ({ req }) => {
    const r = req as UninstallMonitorRequest
    const server = serverById(r.assetId)
    const prev = getOrDefault(server.id)
    const ts = now()
    const preserved = !r.purgeHistory && Boolean(prev.installedVersion || prev.historyPreserved || prev.storageBytes)
    if (r.purgeHistory) {
      db.monitorHistoryCache.delete(server.id)
    }
    const next: ServerMonitorStatus = {
      ...prev,
      enabled: false,
      state: "disabled",
      serviceScope: r.purgeHistory ? "none" : prev.serviceScope,
      persistence: "unknown",
      installedVersion: undefined,
      runningUser: undefined,
      capabilities: undefined,
      storageBytes: r.purgeHistory ? undefined : prev.storageBytes,
      coverage: r.purgeHistory ? undefined : prev.coverage,
      sourceDbId: r.purgeHistory ? undefined : prev.sourceDbId,
      lastSyncedAt: r.purgeHistory ? undefined : prev.lastSyncedAt,
      lastSample: r.purgeHistory ? undefined : prev.lastSample,
      lastSampleAt: r.purgeHistory ? undefined : prev.lastSampleAt,
      historyPreserved: preserved,
      lastVerifiedAt: ts,
      lastError: undefined,
      updatedAt: ts,
    }
    saveAndEmit(next)
    logActivity({
      kind: "monitor",
      messageId: r.purgeHistory ? "monitor-history-purged" : "monitor-uninstalled",
      ok: true,
      assetId: server.id,
      params: { name: server.name },
    })
    return { status: next, steps: [{ step: "uninstall-probe", ok: true, ms: 65 }] } satisfies MonitorActionResult
  },

  purge_server_monitor_history: ({ assetId }) =>
    monitorHandlers.uninstall_server_monitor({
      req: { assetId: assetId as string, purgeHistory: true } satisfies UninstallMonitorRequest,
    }),

  read_server_ssh_snapshot: ({ assetId }) => {
    const server = serverById(assetId as string)
    if (!server.connection.verified?.ok) fail("monitor-not-verified")
    const prev = getOrDefault(server.id)
    const sample = mockSample("ssh-snapshot", 0)
    const next: ServerMonitorStatus = {
      ...prev,
      lastSampleAt: sample.collectedAt,
      lastSample: sample,
      updatedAt: sample.collectedAt,
    }
    saveAndEmit(next)
    return sample
  },
}
