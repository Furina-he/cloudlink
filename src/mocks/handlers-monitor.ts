// Mock 命令：P15a / P15b 持续监测探针生命周期、本地分层历史缓存、增量同步与策略调整
import { emit } from "@tauri-apps/api/event"

import type {
  CollectionGap,
  ConfirmCloudLinkRequest,
  EndpointCheckResult,
  EndpointOverviewItem,
  HostSample,
  InstallMonitorRequest,
  MonitorActionResult,
  MonitorAlert,
  MonitorAlertPrefs,
  MonitorCloudLink,
  MonitorCoverageInfo,
  MonitorEndpoint,
  MonitorEvent,
  MonitorEventRelatedContext,
  MonitorHistoryQuery,
  MonitorHistoryResponse,
  MonitorHubSyncConfig,
  ProbeErrorCode,
  ProbeServiceScope,
  SaveMonitorEndpointRequest,
  ServerMonitorStatus,
  ServiceHealthSnapshot,
  ServiceLogsRequest,
  ServiceLogsResponse,
  ServiceStateRecord,
  SetMonitorHubSyncRequest,
  SetWatchedServiceRequest,
  SyncMonitorRequest,
  SyncMonitorResult,
  TieredHostPoint,
  UninstallMonitorRequest,
  UpdateDockerEventsConfigRequest,
  UpdateMonitorAlertPrefsRequest,
  UpdateMonitorPolicyRequest,
  WatchedServiceEntry,
} from "@/bindings"
import { version as probeVersion } from "../../package.json"
import { db, fail, logActivity, now, serverById, sleep } from "./state"

const installAttemptCounts = new Map<string, number>()

const INSTALL_PROGRESS_STAGES = [
  "inspect-remote",
  "verify-artifact",
  "transfer-binary",
  "activate-service",
] as const

function emitMonitorProgress(assetId: string, stepIndex: number) {
  const stage = INSTALL_PROGRESS_STAGES[Math.min(stepIndex, INSTALL_PROGRESS_STAGES.length - 1)]
  void emit("monitor://progress", {
    assetId,
    stage,
    stepIndex,
    totalSteps: INSTALL_PROGRESS_STAGES.length,
    steps: [...INSTALL_PROGRESS_STAGES],
  })
}

function formatStepTrace(steps: Array<{ step: string; ok: boolean; code?: ProbeErrorCode; ms: number }>): string {
  return steps
    .map((s) => `${s.step}: ${s.ok ? "ok" : `error=${s.code ?? "failed"}`} (${s.ms}ms)`)
    .join("\n")
}

function isRetryableCode(code: ProbeErrorCode): boolean {
  return code === "ssh-unavailable" || code === "transfer-truncated" || code === "health-check-failed" || code === "readback-failed"
}

let monitorRevision = 1
let mockAlertPrefs: MonitorAlertPrefs = {
  enabled: true,
  notifyRecovery: true,
  backfillSummaryEnabled: true,
  cooldownSecs: 300,
  osNotificationsAvailable: true,
}
const mockAlerts: MonitorAlert[] = []
const mockWatchedServices = new Map<string, WatchedServiceEntry>()
const mockEndpoints = new Map<string, MonitorEndpoint>()
const mockEndpointChecks = new Map<string, EndpointCheckResult[]>()
const mockCloudLinks = new Map<string, MonitorCloudLink>()
const mockHubSync = new Map<string, MonitorHubSyncConfig>()
let mockHealthSeeded = false

function catalogLink(assetId: string, cliAssetId: string, instanceId: string, confirmedAt: string): MonitorCloudLink {
  const cli = db.assets.find((a) => a.id === cliAssetId)
  if (cli?.type !== "cli" || cli.cliProvider !== "oracle") return fail("settings-invalid")
  const item = cli.cli.scope.find((i) => i.id === instanceId && i.kind === "instance" && i.selected)
  if (!item) return fail("settings-invalid")
  return {
    assetId, cliAssetId, instanceId, confirmedAt,
    provider: "oracle", account: cli.account ?? undefined, instanceName: item.name,
    region: item.oci?.region, shape: item.oci?.shape,
    lifecycleState: item.oci?.lifecycleState, lastCheckedAt: item.oci?.observedAt,
  }
}

function ensureHealthShowcaseSeed() {
  const scen = monitorScenario()
  if (mockHealthSeeded) return
  if (
    scen !== "health-showcase" &&
    scen !== "os-notify-disabled" &&
    scen !== "sync-timeout" &&
    scen !== "identity-mismatch" &&
    scen !== "unverified-switch" &&
    scen !== "probe-upgrade"
  ) {
    return
  }
  mockHealthSeeded = true

  const ts = now()
  const nowMs = Date.parse(ts)
  const hk = db.assets.find((a) => a.type === "vps" && a.connection.sshAlias === "hk-edge")
  const sg = db.assets.find((a) => a.type === "vps" && a.connection.sshAlias === "sg-db")

  if (scen === "sync-timeout" && hk) {
    const staleMs = nowMs - 45 * 60_000
    const staleTs = new Date(staleMs).toISOString()
    const cov = buildMockCoverage(hk.id, 30, 128 * 1024 * 1024, 3_200_000, false)
    const sample = { ...mockSample("probe", 3_200_000), collectedAt: staleTs, collectedAtMs: staleMs }
    db.serverMonitors.set(hk.id, {
      assetId: hk.id,
      enabled: true,
      state: "unverified",
      serviceScope: "system",
      persistence: "guaranteed",
      installedVersion: probeVersion,
      targetVersion: probeVersion,
      arch: "x86_64",
      runningUser: "cloudlink-probe",
      lastVerifiedAt: staleTs,
      lastSampleAt: staleTs,
      lastSample: sample,
      storageBytes: 3_200_000,
      budgetBytes: 128 * 1024 * 1024,
      retentionDays: 30,
      historyPreserved: false,
      hostFingerprint: `mock-host-id:${hk.id}`,
      sourceDbId: cov.sourceDbId,
      coverage: cov,
      lastSyncedAt: staleTs,
      dockerEventsEnabled: false,
      hubSyncEnabled: false,
      lastError: {
        code: "ssh-unavailable",
        at: ts,
        rolledBack: false,
        step: "sync-monitor",
        retryable: true,
        durationMs: 15_012,
        detail: "ssh-handshake-timeout",
      },
      updatedAt: ts,
    })
    db.monitorHistoryCache.set(hk.id, buildMockHistory(hk.id, cov, false))
    return
  }

  if (scen === "identity-mismatch" && hk) {
    const cov = buildMockCoverage(hk.id, 30, 128 * 1024 * 1024, 3_200_000, false)
    const sample = mockSample("probe", 3_200_000)
    db.serverMonitors.set(hk.id, {
      assetId: hk.id,
      enabled: true,
      state: "unverified",
      serviceScope: "system",
      persistence: "guaranteed",
      installedVersion: probeVersion,
      targetVersion: probeVersion,
      arch: "x86_64",
      runningUser: "cloudlink-probe",
      lastVerifiedAt: ts,
      lastSampleAt: ts,
      lastSample: sample,
      storageBytes: 3_200_000,
      budgetBytes: 128 * 1024 * 1024,
      retentionDays: 30,
      historyPreserved: false,
      hostFingerprint: `mock-host-id:${hk.id}`,
      sourceDbId: cov.sourceDbId,
      coverage: cov,
      lastSyncedAt: ts,
      dockerEventsEnabled: false,
      hubSyncEnabled: false,
      lastError: {
        code: "server-identity-mismatch",
        at: ts,
        rolledBack: false,
        step: "inspect-remote",
        retryable: false,
        durationMs: 88,
      },
      updatedAt: ts,
    })
    db.monitorHistoryCache.set(hk.id, buildMockHistory(hk.id, cov, false))
    return
  }

  if (scen === "unverified-switch" && hk) {
    db.serverMonitors.set(hk.id, {
      assetId: hk.id,
      enabled: true,
      state: "unverified",
      serviceScope: "system",
      persistence: "guaranteed",
      targetVersion: probeVersion,
      arch: "x86_64",
      runningUser: "cloudlink-probe",
      budgetBytes: 128 * 1024 * 1024,
      retentionDays: 30,
      historyPreserved: false,
      hostFingerprint: `mock-host-id:${hk.id}`,
      dockerEventsEnabled: false,
      hubSyncEnabled: false,
      lastError: {
        code: "ssh-unavailable",
        at: ts,
        rolledBack: false,
        step: "activate-service",
        retryable: true,
        durationMs: 640,
      },
      updatedAt: ts,
    })
    return
  }

  if (scen === "os-notify-disabled") {
    mockAlertPrefs = {
      ...mockAlertPrefs,
      osNotificationsAvailable: false,
      lastOsError: "windows-notifications-disabled",
    }
  }

  if (hk) {
    const cov = buildMockCoverage(hk.id, 30, 128 * 1024 * 1024, 3_620_000, false)
    const sample = mockSample("probe", 3_620_000)
    db.serverMonitors.set(hk.id, {
      assetId: hk.id,
      enabled: true,
      state: "running",
      serviceScope: "system",
      persistence: "guaranteed",
      installedVersion: scen === "probe-upgrade" ? "0.10.0" : probeVersion,
      targetVersion: probeVersion,
      arch: "x86_64",
      runningUser: "cloudlink-probe",
      lastVerifiedAt: ts,
      lastSampleAt: ts,
      lastSample: sample,
      capabilities: {
        hostMetrics: "available",
        cgroupV2: "available",
        systemdDbus: scen === "probe-upgrade" ? "unavailable" : "available",
        dockerEvents: "available",
        listeningSockets: 0,
        runningUser: "cloudlink-probe",
        runningUid: 998,
        hasDockerSocketAccess: false,
      },
      storageBytes: 3_620_000,
      budgetBytes: 128 * 1024 * 1024,
      retentionDays: 30,
      historyPreserved: false,
      hostFingerprint: `mock-host-id:${hk.id}`,
      sourceDbId: cov.sourceDbId,
      coverage: cov,
      lastSyncedAt: ts,
      dockerEventsEnabled: true,
      dockerEventsSource: "journald",
      hubSyncEnabled: true,
      updatedAt: ts,
    })
    db.monitorHistoryCache.set(hk.id, buildMockHistory(hk.id, cov, true))
    mockWatchedServices.set(`${hk.id}:docker:openresty`, {
      assetId: hk.id,
      kind: "docker",
      name: "openresty",
      watched: true,
      updatedAt: ts,
    })
    mockWatchedServices.set(`${hk.id}:systemd:nginx.service`, {
      assetId: hk.id,
      kind: "systemd",
      name: "nginx.service",
      watched: true,
      updatedAt: ts,
    })
    const operation = db.operations.find((op) => op.assetId === hk.id)
    if (operation) {
      db.operations.push({
        ...operation, id: "op_hk_incident", at: new Date(nowMs - 48 * 300_000).toISOString(),
        command: "ssh hk-edge 'systemctl status nginx'", decision: "allowed", reasonId: undefined,
      })
    }
    mockAlerts.push({
      id: "alt_mock_backfill_1",
      assetId: hk.id,
      assetName: hk.name,
      eventId: `evt:mem:${hk.id}:1`,
      dedupKey: "backfill:nocturnal",
      kind: "host-memory-high",
      severity: "critical",
      subjectType: "host",
      subjectId: "memory",
      summary: "离线期间补回 3 条异常事件（含内存峰值 94.7% 与 nginx.service 异常退出）",
      observedAt: new Date(nowMs - 48 * 300_000).toISOString(),
      observedAtMs: nowMs - 48 * 300_000,
      count: 3,
      isRecovery: false,
      isBackfillSummary: true,
      backfillFromMs: nowMs - 48 * 300_000,
      backfillToMs: nowMs - 24 * 300_000,
      notifiedOs: scen !== "os-notify-disabled",
      acknowledged: false,
      createdAt: ts,
    })
    mockCloudLinks.set(hk.id, catalogLink(hk.id, "ast_oracle", "ocid1.instance.oc1.ap-singapore-1.hkedge01", ts))
    mockHubSync.set(hk.id, {
      assetId: hk.id,
      hubSyncEnabled: true,
      lastPushedAt: ts,
      pendingCount: 0,
      offlineVisible: true,
    })
  }

  if (sg) {
    const staleMs = nowMs - 38 * 60_000
    const staleTs = new Date(staleMs).toISOString()
    const cov = buildMockCoverage(sg.id, 30, 128 * 1024 * 1024, 122 * 1024 * 1024, true)
    const sample = { ...mockSample("probe", 122 * 1024 * 1024), collectedAt: staleTs, collectedAtMs: staleMs, cpuUsagePct: 31.4 }
    db.serverMonitors.set(sg.id, {
      assetId: sg.id,
      enabled: true,
      state: "unverified",
      serviceScope: "system",
      persistence: "guaranteed",
      installedVersion: "0.10.0",
      targetVersion: probeVersion,
      arch: "x86_64",
      runningUser: "cloudlink-probe",
      lastVerifiedAt: staleTs,
      lastSampleAt: staleTs,
      lastSample: sample,
      capabilities: {
        hostMetrics: "available",
        cgroupV2: "permission-denied",
        systemdDbus: "unavailable",
        dockerEvents: "unavailable",
        listeningSockets: 0,
        runningUser: "cloudlink-probe",
        runningUid: 998,
        hasDockerSocketAccess: false,
      },
      storageBytes: 122 * 1024 * 1024,
      budgetBytes: 128 * 1024 * 1024,
      retentionDays: 30,
      historyPreserved: false,
      hostFingerprint: `mock-host-id:${sg.id}`,
      sourceDbId: cov.sourceDbId,
      coverage: cov,
      lastSyncedAt: staleTs,
      dockerEventsEnabled: false,
      hubSyncEnabled: false,
      lastError: {
        code: "ssh-unavailable",
        step: "sync-monitor",
        retryable: true,
        durationMs: 15_014,
        detail: "ssh-handshake-timeout",
        at: ts,
        rolledBack: false,
      },
      updatedAt: ts,
    })
    db.monitorHistoryCache.set(sg.id, buildMockHistory(sg.id, cov, false))
    mockCloudLinks.set(sg.id, catalogLink(sg.id, "ast_oracle", "ocid1.instance.oc1.ap-singapore-1.sgdb01", ts))
  }

  const ep1: MonitorEndpoint = {
    id: "ep_mock_site",
    name: "官网首页",
    url: "https://cloudlink.blessc.com",
    assetId: hk?.id,
    expectedStatus: 200,
    timeoutMs: 8000,
    intervalSecs: 300,
    locations: [
      { id: "local", kind: "local", label: "本机桌面" },
      ...(hk ? [{ id: `probe:${hk.id}`, kind: "probe" as const, label: hk.name, assetId: hk.id }] : []),
    ],
    enabled: true,
    createdAt: ts,
    updatedAt: ts,
  }
  const ep2: MonitorEndpoint = {
    id: "ep_mock_api",
    name: "API 健康检查",
    url: "https://api.example.com/health",
    assetId: hk?.id,
    expectedStatus: 200,
    timeoutMs: 8000,
    intervalSecs: 300,
    locations: [
      { id: "local", kind: "local", label: "本机桌面" },
      ...(hk ? [{ id: `probe:${hk.id}`, kind: "probe" as const, label: hk.name, assetId: hk.id }] : []),
    ],
    enabled: true,
    createdAt: ts,
    updatedAt: ts,
  }
  mockEndpoints.set(ep1.id, ep1)
  mockEndpoints.set(ep2.id, ep2)
  mockEndpointChecks.set(ep1.id, [
    {
      checkId: "chk_1",
      endpointId: ep1.id,
      locationId: "local",
      locationKind: "local",
      locationLabel: "本机桌面",
      outcome: "ok",
      httpStatus: 200,
      latencyMs: 138,
      certExpiresAt: new Date(nowMs + 64 * 86_400_000).toISOString(),
      certDaysRemaining: 64,
      checkedAt: ts,
      checkedAtMs: nowMs,
    },
    ...(hk
      ? [
          {
            checkId: "chk_2",
            endpointId: ep1.id,
            locationId: `probe:${hk.id}`,
            locationKind: "probe" as const,
            locationLabel: hk.name,
            outcome: "ok" as const,
            httpStatus: 200,
            latencyMs: 62,
            certExpiresAt: new Date(nowMs + 64 * 86_400_000).toISOString(),
            certDaysRemaining: 64,
            checkedAt: ts,
            checkedAtMs: nowMs,
          },
        ]
      : []),
  ])
  mockEndpointChecks.set(ep2.id, [
    {
      checkId: "chk_3",
      endpointId: ep2.id,
      locationId: "local",
      locationKind: "local",
      locationLabel: "本机桌面",
      outcome: "target-failed",
      httpStatus: 502,
      latencyMs: 812,
      certExpiresAt: new Date(nowMs + 10 * 86_400_000).toISOString(),
      certDaysRemaining: 10,
      error: "expected-status-200-got-502",
      checkedAt: ts,
      checkedAtMs: nowMs,
    },
    ...(hk
      ? [
          {
            checkId: "chk_4",
            endpointId: ep2.id,
            locationId: `probe:${hk.id}`,
            locationKind: "probe" as const,
            locationLabel: hk.name,
            outcome: "cert-expiring" as const,
            httpStatus: 200,
            latencyMs: 19,
            certExpiresAt: new Date(nowMs + 10 * 86_400_000).toISOString(),
            certDaysRemaining: 10,
            error: "tls-certificate-expiring",
            checkedAt: ts,
            checkedAtMs: nowMs,
          },
        ]
      : []),
  ])
}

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
    dockerEventsEnabled: false,
    hubSyncEnabled: false,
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
  const stepMs = 300_000 // True 5-minute buckets across 24h (288 buckets), matching real Rust probe 5m rollup layer
  const gapStartMs = nowMs - 28 * stepMs
  const gapEndMs = nowMs - 24 * stepMs // Explicit 20-minute host-reboot collection gap
  for (let i = 287; i >= 0; i -= 1) {
    const bucketStartMs = nowMs - i * stepMs
    if (includeNocturnalIncident && bucketStartMs > gapStartMs && bucketStartMs < gapEndMs) {
      continue
    }
    const isSpike = includeNocturnalIncident && i >= 46 && i <= 49
    const wave = Math.sin(i * 0.14) * 7 + Math.cos(i * 0.06) * 4
    const cpuBase = Math.max(8, Math.min(48, 22 + wave))
    const memBaseMb = Math.round(1_680 + Math.sin(i * 0.09) * 260)
    hostSeries.push({
      layer: "5m",
      bucketStartMs,
      bucketEndMs: bucketStartMs + stepMs,
      cpuAvgPct: isSpike ? (i === 48 ? 88.4 : 72.5) : Number(cpuBase.toFixed(1)),
      cpuMinPct: isSpike ? 42.0 : Number(Math.max(4, cpuBase - 5.5).toFixed(1)),
      cpuMaxPct: isSpike ? 96.2 : Number(Math.min(99, cpuBase + 8.4).toFixed(1)),
      memUsedAvgBytes: (isSpike ? 3_650 : memBaseMb) * 1024 * 1024,
      memUsedMinBytes: (memBaseMb - 120) * 1024 * 1024,
      memUsedMaxBytes: (isSpike ? 3_880 : memBaseMb + 140) * 1024 * 1024,
      memTotalBytes: 4 * 1024 * 1024 * 1024,
      swapUsedMaxBytes: isSpike ? 512 * 1024 * 1024 : 64 * 1024 * 1024,
      diskRootUsedMaxBytes: 13_800 * 1024 * 1024,
      diskRootTotalBytes: 40 * 1024 * 1024 * 1024,
      load1mAvg: isSpike ? 4.2 : Number((0.35 + Math.abs(Math.sin(i * 0.12)) * 0.45).toFixed(2)),
      load1mMax: isSpike ? 5.1 : 0.95,
      diskReadAvgBps: 4096,
      diskWriteAvgBps: 12288,
      netRxAvgBps: 32768,
      netTxAvgBps: 16384,
      sampleCount: 20,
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
          observedAt: new Date(nowMs - 48 * stepMs).toISOString(),
          observedAtMs: nowMs - 48 * stepMs,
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
          observedAt: new Date(nowMs - 46 * stepMs).toISOString(),
          observedAtMs: nowMs - 46 * stepMs,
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
          observedAt: new Date(gapEndMs).toISOString(),
          observedAtMs: gapEndMs,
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
          startMs: gapStartMs,
          endMs: gapEndMs,
          durationSecs: 1200,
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
  list_server_monitors: () => {
    ensureHealthShowcaseSeed()
    return db.assets
      .filter((a) => a.type === "vps")
      .map((a) => getOrDefault(a.id))
  },

  get_server_monitor: ({ assetId }) => {
    ensureHealthShowcaseSeed()
    const server = serverById(assetId as string)
    return getOrDefault(server.id)
  },

  install_server_monitor: async ({ req }) => {
    const r = req as InstallMonitorRequest
    const server = serverById(r.assetId)
    if (!server.connection.verified?.ok) {
      fail("monitor-not-verified")
    }
    const prev = getOrDefault(server.id)
    const scen = monitorScenario()
    const ts = now()
    const attempt = (installAttemptCounts.get(server.id) ?? 0) + 1
    installAttemptCounts.set(server.id, attempt)

    const slow = scen === "install-slow"
    emitMonitorProgress(server.id, 0)
    if (slow) await sleep(180)
    emitMonitorProgress(server.id, 1)
    if (slow) await sleep(180)

    const failWith = (
      code: ProbeErrorCode,
      failedStep: string,
      rolledBack = false,
      forceUnverified = false
    ): MonitorActionResult => {
      const steps: Array<{ step: string; ok: boolean; code?: ProbeErrorCode; ms: number }> = [
        {
          step: "inspect-remote",
          ok: failedStep !== "inspect-remote",
          code: failedStep === "inspect-remote" ? code : undefined,
          ms: 42,
        },
        ...(failedStep !== "inspect-remote"
          ? [
              {
                step: "verify-artifact",
                ok: failedStep !== "verify-artifact",
                code: failedStep === "verify-artifact" ? code : undefined,
                ms: 19,
              },
            ]
          : []),
        ...(failedStep === "transfer-binary" || failedStep === "activate-service"
          ? [
              {
                step: "transfer-binary",
                ok: failedStep !== "transfer-binary",
                code: failedStep === "transfer-binary" ? code : undefined,
                ms: failedStep === "transfer-binary" ? 360 : 95,
              },
            ]
          : []),
        ...(failedStep === "activate-service"
          ? [{ step: "activate-service", ok: false, code, ms: 128 }]
          : []),
      ]
      const durationMs = steps.reduce((sum, s) => sum + s.ms, 0)
      const isUnverified = forceUnverified || (failedStep === "activate-service" && code === "ssh-unavailable")
      const next: ServerMonitorStatus = {
        ...prev,
        enabled: isUnverified ? true : prev.enabled,
        state: rolledBack ? "running" : isUnverified ? "unverified" : "failed",
        arch: prev.arch ?? (server.connection.sshAlias.includes("arm") ? "arm64" : "x86_64"),
        serviceScope: isUnverified
          ? r.servicePreference === "user-only"
            ? "user"
            : "system"
          : prev.serviceScope,
        hostFingerprint: prev.hostFingerprint ?? `mock-host-id:${server.id}`,
        lastError: {
          code,
          at: ts,
          rolledBack,
          step: failedStep,
          retryable: isRetryableCode(code),
          durationMs,
        },
        updatedAt: ts,
      }
      saveAndEmit(next)
      logActivity({
        kind: "monitor",
        messageId: rolledBack
          ? "monitor-rolled-back"
          : isUnverified
            ? "monitor-install-unverified"
            : "monitor-install-failed",
        ok: false,
        assetId: server.id,
        durationMs,
        detail: formatStepTrace(steps),
        params: {
          name: server.name,
          version: prev.installedVersion ?? probeVersion,
          stage: failedStep,
          errorCode: code,
        },
      })
      return { status: next, steps }
    }

    if (scen === "signature-invalid") return failWith("signature-invalid", "verify-artifact")
    if (scen === "unmanaged-conflict") return failWith("unmanaged-conflict", "inspect-remote")
    if (scen === "permission-denied" && r.servicePreference !== "user-only") {
      return failWith("permission-denied", "activate-service")
    }
    if (scen === "rollback" && prev.installedVersion) {
      return failWith("rollback-succeeded", "activate-service", true)
    }
    if (scen === "install-fail") return failWith("health-check-failed", "activate-service")
    if (scen === "transfer-fail-once" && attempt === 1) {
      emitMonitorProgress(server.id, 2)
      return failWith("transfer-truncated", "transfer-binary")
    }

    emitMonitorProgress(server.id, 2)
    if (slow) await sleep(180)
    emitMonitorProgress(server.id, 3)
    if (slow) await sleep(180)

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
      installedVersion: probeVersion,
      targetVersion: probeVersion,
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
      dockerEventsEnabled: prev.dockerEventsEnabled,
      dockerEventsSource: prev.dockerEventsSource,
      hubSyncEnabled: prev.hubSyncEnabled,
      lastError: undefined,
      updatedAt: ts,
    }
    saveAndEmit(next)
    if (scen === "nocturnal-incident" || trimmedByBudget) {
      db.monitorHistoryCache.set(server.id, buildMockHistory(server.id, coverage, scen === "nocturnal-incident"))
    }
    const okSteps = [
      { step: "inspect-remote", ok: true, ms: 38 },
      { step: "select-scope", ok: true, ms: 2 },
      { step: "verify-artifact", ok: true, ms: 18 },
      { step: "transfer-binary", ok: true, ms: 95 },
      { step: "activate-service", ok: true, ms: 160 },
      { step: "verify-readback", ok: true, ms: 44 },
    ]
    const totalMs = okSteps.reduce((sum, s) => sum + s.ms, 0)
    logActivity({
      kind: "monitor",
      messageId: wasUpgrade ? "monitor-upgraded" : "monitor-installed",
      ok: true,
      assetId: server.id,
      durationMs: totalMs,
      detail: formatStepTrace(okSteps),
      params: { name: server.name, version: probeVersion },
    })
    return {
      status: next,
      steps: okSteps,
    } satisfies MonitorActionResult
  },

  verify_server_monitor: ({ assetId }) => {
    const server = serverById(assetId as string)
    if (!server.connection.verified?.ok) fail("monitor-not-verified")
    const prev = getOrDefault(server.id)
    const ts = now()
    if (monitorScenario() === "unverified") {
      const steps = [{ step: "inspect-remote", ok: false, code: "ssh-unavailable" as const, ms: 55 }]
      const next: ServerMonitorStatus = {
        ...prev,
        state: "unverified",
        lastError: {
          code: "ssh-unavailable",
          at: ts,
          rolledBack: false,
          step: "inspect-remote",
          retryable: true,
          durationMs: 55,
        },
        updatedAt: ts,
      }
      saveAndEmit(next)
      logActivity({
        kind: "monitor",
        messageId: "monitor-verified",
        ok: false,
        assetId: server.id,
        durationMs: 55,
        detail: formatStepTrace(steps),
        params: { name: server.name, errorCode: "ssh-unavailable" },
      })
      return {
        status: next,
        steps,
      } satisfies MonitorActionResult
    }
    const hasRemoteProbe = Boolean(prev.installedVersion || (prev.state === "unverified" && prev.serviceScope !== "none"))
    const sample = hasRemoteProbe && prev.state !== "stopped" ? mockSample("probe", prev.storageBytes ?? 2_480_000) : prev.lastSample
    const coverage =
      hasRemoteProbe && !prev.coverage
        ? buildMockCoverage(server.id, prev.retentionDays || 30, prev.budgetBytes || 128 * 1024 * 1024, prev.storageBytes ?? 2_480_000, false)
        : prev.coverage
    const next: ServerMonitorStatus = {
      ...prev,
      enabled: hasRemoteProbe ? true : prev.enabled,
      installedVersion: hasRemoteProbe ? (prev.installedVersion ?? probeVersion) : prev.installedVersion,
      targetVersion: hasRemoteProbe ? (prev.targetVersion ?? probeVersion) : prev.targetVersion,
      state: hasRemoteProbe ? (prev.state === "stopped" ? "stopped" : "running") : "disabled",
      coverage,
      sourceDbId: coverage?.sourceDbId ?? prev.sourceDbId,
      lastVerifiedAt: ts,
      lastSampleAt: sample?.collectedAt ?? prev.lastSampleAt,
      lastSample: sample,
      lastError: undefined,
      updatedAt: ts,
    }
    saveAndEmit(next)
    const okSteps = [
      { step: "inspect-remote", ok: true, ms: 35 },
      { step: "verify-readback", ok: true, ms: 40 },
    ]
    logActivity({
      kind: "monitor",
      messageId: "monitor-verified",
      ok: true,
      assetId: server.id,
      durationMs: 75,
      detail: formatStepTrace(okSteps),
      params: { name: server.name },
    })
    return {
      status: next,
      steps: okSteps,
    } satisfies MonitorActionResult
  },

  sync_server_monitor: ({ req }) => {
    const r = req as SyncMonitorRequest
    const server = serverById(r.assetId)
    if (!server.connection.verified?.ok) fail("monitor-not-verified")
    const prev = getOrDefault(server.id)
    if (!prev.enabled || !prev.installedVersion || prev.serviceScope === "none") return fail("monitor-failed")
    if (prev.lastError?.code === "server-identity-mismatch") return fail("monitor-failed")
    const scen = monitorScenario()
    const ts = now()
    if (prev.state === "stopped") {
      const status = { ...prev, lastSyncedAt: ts, lastVerifiedAt: ts, updatedAt: ts }
      saveAndEmit(status)
      return {
        assetId: server.id, status, coverage: prev.coverage, realigned: false, snapshotUpdated: true,
        chunksApplied: 0, recordsApplied: 0, hasMore: false, snapshotMs: 28, totalMs: 84,
      } satisfies SyncMonitorResult
    }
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
    const freshHistory = buildMockHistory(server.id, coverage, scen === "nocturnal-incident" || mockAlerts.some((a) => a.assetId === server.id))
    const existingHistory = db.monitorHistoryCache.get(server.id)
    const mergedSeriesMap = new Map<number, TieredHostPoint>()
    for (const pt of existingHistory?.hostSeries ?? []) mergedSeriesMap.set(pt.bucketStartMs, pt)
    for (const pt of freshHistory.hostSeries) mergedSeriesMap.set(pt.bucketStartMs, pt)
    const history: MonitorHistoryResponse = {
      ...freshHistory,
      hostSeries: Array.from(mergedSeriesMap.values()).sort((a, b) => a.bucketStartMs - b.bucketStartMs),
    }
    db.monitorHistoryCache.set(server.id, history)

    const next: ServerMonitorStatus = {
      ...prev,
      state: "running",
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
      durationMs: 84,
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
    const hostSeries = cached.hostSeries.filter((p) => p.bucketEndMs > q.fromMs && p.bucketStartMs < q.toMs)
    const coveredMs = hostSeries.reduce((sum, p) => {
      const span = Math.min(q.toMs, p.bucketEndMs) - Math.max(q.fromMs, p.bucketStartMs)
      return sum + span * p.coverageRatio
    }, 0)
    return {
      ...cached,
      fromMs: q.fromMs,
      toMs: q.toMs,
      hostSeries,
      overallCoverageRatio: Math.min(1, coveredMs / Math.max(1, q.toMs - q.fromMs)),
      containers: q.includeContainers ? cached.containers : [],
      services: q.includeServices ? cached.services : [],
      events: q.includeEvents
        ? cached.events.filter((e) => e.observedAtMs >= q.fromMs && e.observedAtMs <= q.toMs)
        : [],
      gaps: q.includeEvents ? cached.gaps.filter((g) => g.endMs >= q.fromMs && g.startMs <= q.toMs) : [],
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
      dockerEventsEnabled: false,
      dockerEventsSource: undefined,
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
      for (let i = mockAlerts.length - 1; i >= 0; i -= 1) {
        if (mockAlerts[i].assetId === server.id) mockAlerts.splice(i, 1)
      }
    }
    const next: ServerMonitorStatus = {
      ...prev,
      enabled: false,
      state: "disabled",
      serviceScope: r.purgeHistory ? "none" : prev.serviceScope,
      persistence: "unknown",
      installedVersion: undefined,
      dockerEventsEnabled: false,
      dockerEventsSource: undefined,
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

  list_monitor_alerts: ({ assetId }) => {
    ensureHealthShowcaseSeed()
    return assetId ? mockAlerts.filter((a) => a.assetId === assetId) : [...mockAlerts]
  },

  get_monitor_alert_prefs: () => {
    ensureHealthShowcaseSeed()
    return mockAlertPrefs
  },

  update_monitor_alert_prefs: ({ req }) => {
    const r = req as UpdateMonitorAlertPrefsRequest
    mockAlertPrefs = {
      ...mockAlertPrefs,
      ...(r.enabled !== undefined ? { enabled: r.enabled } : {}),
      ...(r.notifyRecovery !== undefined ? { notifyRecovery: r.notifyRecovery } : {}),
      ...(r.backfillSummaryEnabled !== undefined ? { backfillSummaryEnabled: r.backfillSummaryEnabled } : {}),
      ...(r.cooldownSecs !== undefined ? { cooldownSecs: r.cooldownSecs } : {}),
    }
    return mockAlertPrefs
  },

  acknowledge_monitor_alert: ({ alertId }) => {
    const target = mockAlerts.find((a) => a.id === alertId)
    if (target) target.acknowledged = true
    return target ?? null
  },

  acknowledge_all_monitor_alerts: ({ assetId }) => {
    let n = 0
    for (const a of mockAlerts) {
      if (!a.acknowledged && (!assetId || a.assetId === assetId)) {
        a.acknowledged = true
        n += 1
      }
    }
    return n
  },

  locate_monitor_event: ({ assetId, eventId, observedAtMs }) => {
    void emit("monitor://locate-event", { assetId, eventId, observedAtMs })
    return null
  },

  inspect_server_services: ({ assetId }) => {
    ensureHealthShowcaseSeed()
    const server = serverById(assetId as string)
    const st = getOrDefault(server.id)
    const cgroupDenied = st.capabilities?.cgroupV2 === "permission-denied"
    const ts = now()
    const out: ServiceHealthSnapshot[] = server.services.map((svc, idx) => {
      const kind = svc.kind === "docker" ? "docker" : "systemd"
      const watched = mockWatchedServices.get(`${server.id}:${kind}:${svc.name}`)?.watched ?? false
      return {
        assetId: server.id,
        name: svc.name,
        kind,
        instanceId: kind === "docker" ? `${idx + 1}`.repeat(64) : `${svc.name}.service`,
        state: kind === "docker" ? "running" : "active",
        subState: kind === "systemd" ? "running" : undefined,
        healthStatus: kind === "docker" ? (idx === 0 ? "healthy" : "none") : undefined,
        exitCode: 0,
        restartCount: idx === 0 ? 1 : 0,
        cpuPct: cgroupDenied ? undefined : idx === 0 ? 4.2 : 1.1,
        memUsedBytes: cgroupDenied ? undefined : (idx === 0 ? 218 : 64) * 1024 * 1024,
        memLimitBytes: cgroupDenied ? undefined : 512 * 1024 * 1024,
        oomKillCount: cgroupDenied ? undefined : 0,
        image: svc.image,
        watched,
        critical: svc.critical,
        source: cgroupDenied ? "ssh-inspect" : kind === "docker" ? "cgroup-v2+ssh-inspect" : "systemd-dbus",
        observedAt: ts,
        metricsAvailability: cgroupDenied ? "permission-denied" : "available",
        unavailableReason: cgroupDenied ? "cgroup-v2-permission-denied" : undefined,
      }
    })
    if (out.length === 0 && st.state === "running") {
      out.push({
        assetId: server.id,
        name: "nginx.service",
        kind: "systemd",
        instanceId: "nginx.service",
        state: "active",
        subState: "running",
        exitCode: 0,
        restartCount: 1,
        watched: mockWatchedServices.get(`${server.id}:systemd:nginx.service`)?.watched ?? false,
        critical: false,
        source: "systemd-dbus",
        observedAt: ts,
        metricsAvailability: "available",
      })
    }
    return out
  },

  list_watched_services: ({ assetId }) => {
    ensureHealthShowcaseSeed()
    const all = Array.from(mockWatchedServices.values()).filter((w) => w.watched)
    return assetId ? all.filter((w) => w.assetId === assetId) : all
  },

  set_watched_service: ({ req }) => {
    const r = req as SetWatchedServiceRequest
    const entry: WatchedServiceEntry = {
      assetId: r.assetId,
      kind: r.kind,
      name: r.name,
      watched: r.watched,
      updatedAt: now(),
    }
    const key = `${r.assetId}:${r.kind}:${r.name}`
    if (r.watched) mockWatchedServices.set(key, entry)
    else mockWatchedServices.delete(key)
    return entry
  },

  fetch_service_logs: ({ req }) => {
    const r = req as ServiceLogsRequest
    return {
      assetId: r.assetId,
      kind: r.kind,
      name: r.name,
      lines: [
        `${now()} INFO [${r.name}] listening on :443`,
        `${now()} WARN [${r.name}] upstream retry authorization=[REDACTED]`,
        `${now()} INFO [${r.name}] health check passed`,
      ],
      truncated: false,
      redactedCount: 1,
      fetchedAt: now(),
      source: r.kind === "docker" ? "ssh-docker-logs" : "ssh-journalctl",
    } satisfies ServiceLogsResponse
  },

  update_docker_events_config: ({ req }) => {
    const r = req as UpdateDockerEventsConfigRequest
    const server = serverById(r.assetId)
    if (r.enabled && r.source && r.source !== "journald") {
      fail("settings-invalid")
    }
    const prev = getOrDefault(server.id)
    if (!prev.installedVersion || prev.state !== "running") return fail("monitor-failed")
    const next: ServerMonitorStatus = {
      ...prev,
      dockerEventsEnabled: r.enabled,
      dockerEventsSource: r.enabled ? (r.source || "journald") : undefined,
      updatedAt: now(),
    }
    saveAndEmit(next)
    return next
  },

  list_monitor_endpoints: () => {
    ensureHealthShowcaseSeed()
    return Array.from(mockEndpoints.values()).map((ep): EndpointOverviewItem => {
      const checks = (mockEndpointChecks.get(ep.id) ?? []).filter((check) =>
        ep.locations.some((loc) => loc.id === check.locationId && loc.kind === check.locationKind),
      )
      const latestByLoc = new Map<string, EndpointCheckResult>()
      for (const chk of checks) {
        const prev = latestByLoc.get(chk.locationId)
        if (!prev || chk.checkedAtMs >= prev.checkedAtMs) {
          latestByLoc.set(chk.locationId, chk)
        }
      }
      const latestLocal = Array.from(latestByLoc.values()).find((c) => c.locationKind === "local")
      const latestExternal = Array.from(latestByLoc.values())
        .filter((c) => c.locationKind !== "local")
        .sort((a, b) => a.locationLabel.localeCompare(b.locationLabel))
      const valid = checks.filter((c) => c.outcome !== "checker-offline")
      const ok = valid.filter((c) => c.outcome === "ok" || c.outcome === "cert-expiring")
      return {
        endpoint: ep,
        latestLocal,
        latestExternal,
        recentChecks: checks,
        coverageRatio: valid.length > 0 ? ok.length / valid.length : 0,
        gapCount: 0,
      }
    })
  },

  save_monitor_endpoint: ({ req }) => {
    const r = req as SaveMonitorEndpointRequest
    const ts = now()
    const id = r.id ?? `ep_${Date.now()}`
    const prev = mockEndpoints.get(id)
    const ep: MonitorEndpoint = {
      id,
      name: r.name.trim(),
      url: r.url.trim(),
      assetId: r.assetId,
      projectId: r.projectId,
      expectedStatus: r.expectedStatus ?? 200,
      timeoutMs: r.timeoutMs ?? 10_000,
      intervalSecs: r.intervalSecs ?? 300,
      locations: r.locations,
      enabled: r.enabled,
      createdAt: prev?.createdAt ?? ts,
      updatedAt: ts,
    }
    mockEndpoints.set(id, ep)
    return ep
  },

  delete_monitor_endpoint: ({ id }) => {
    mockEndpoints.delete(id as string)
    mockEndpointChecks.delete(id as string)
    return null
  },

  run_monitor_endpoint_check: ({ id }) => {
    const ep = mockEndpoints.get(id as string)
    if (!ep) return fail("not-found")
    const ts = now()
    const nowMs = Date.parse(ts)
    const checks: EndpointCheckResult[] = ep.locations.map((loc, idx) => ({
      checkId: `chk_${nowMs}_${idx}`,
      endpointId: ep.id,
      locationId: loc.id,
      locationKind: loc.kind,
      locationLabel: loc.label,
      outcome: "ok",
      httpStatus: ep.expectedStatus,
      latencyMs: loc.kind === "local" ? 112 : 34,
      certExpiresAt: ep.url.startsWith("https://") ? new Date(nowMs + 72 * 86_400_000).toISOString() : undefined,
      certDaysRemaining: ep.url.startsWith("https://") ? 72 : undefined,
      checkedAt: ts,
      checkedAtMs: nowMs,
    }))
    mockEndpointChecks.set(ep.id, [...(mockEndpointChecks.get(ep.id) ?? []), ...checks])
    return {
      endpoint: ep,
      latestLocal: checks.find((c) => c.locationKind === "local"),
      latestExternal: checks.filter((c) => c.locationKind !== "local"),
      recentChecks: mockEndpointChecks.get(ep.id) ?? [],
      coverageRatio: 1,
      gapCount: 0,
    } satisfies EndpointOverviewItem
  },

  list_monitor_hub_sync_configs: () => {
    ensureHealthShowcaseSeed()
    return Array.from(mockHubSync.values())
  },

  set_monitor_hub_sync: ({ req }) => {
    const r = req as SetMonitorHubSyncRequest
    const prev = getOrDefault(r.assetId)
    const cfg: MonitorHubSyncConfig = {
      assetId: r.assetId,
      hubSyncEnabled: r.enabled,
      lastPushedAt: r.enabled ? now() : undefined,
      pendingCount: 0,
      offlineVisible: r.enabled,
    }
    mockHubSync.set(r.assetId, cfg)
    saveAndEmit({ ...prev, hubSyncEnabled: r.enabled, updatedAt: now() })
    return cfg
  },

  list_monitor_cloud_links: () => {
    ensureHealthShowcaseSeed()
    return Array.from(mockCloudLinks.values())
  },

  confirm_monitor_cloud_link: ({ req }) => {
    const r = req as ConfirmCloudLinkRequest
    const link = catalogLink(r.assetId, r.cliAssetId, r.instanceId, now())
    for (const old of mockCloudLinks.values()) {
      if (old.cliAssetId === link.cliAssetId && old.instanceId === link.instanceId) mockCloudLinks.delete(old.assetId)
    }
    mockCloudLinks.set(r.assetId, link)
    return link
  },

  remove_monitor_cloud_link: ({ assetId }) => {
    mockCloudLinks.delete(assetId as string)
    return null
  },

  get_monitor_event_context: ({ assetId, eventId, observedAtMs }) => {
    const ms = Number(observedAtMs)
    const mems = db.memoryEntries
      .filter((m) => m.assetId === assetId || m.assetIds.includes(assetId as string))
      .slice(0, 5)
      .map((m) => ({ id: m.id, title: m.title, scope: m.scope, updatedAt: m.updatedAt }))
    return {
      assetId: assetId as string,
      eventId: eventId as string,
      windowFromMs: ms - 30 * 60_000,
      windowToMs: ms + 30 * 60_000,
      operationsCount: db.operations.filter((o) => o.assetId === assetId && Math.abs(Date.parse(o.at) - ms) <= 30 * 60_000).length,
      relatedMemories: mems,
    } satisfies MonitorEventRelatedContext
  },
}
