// Mock 命令：P15a 持续监测探针安装、核验、停止、卸载、清理历史与 SSH 按需快照
import { emit } from "@tauri-apps/api/event"

import type {
  HostSample,
  InstallMonitorRequest,
  MonitorActionResult,
  ProbeErrorCode,
  ProbeServiceScope,
  ServerMonitorStatus,
  UninstallMonitorRequest,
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
          { step: "inspect-remote", ok: code !== "ssh-unavailable", code: code === "ssh-unavailable" ? code : undefined, ms: 42 },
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
    const storageBytes = prev.storageBytes ?? 2_480_000
    const sample = mockSample("probe", storageBytes)
    const wasUpgrade = Boolean(prev.installedVersion)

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
      budgetBytes: (r.budgetMib ?? 128) * 1024 * 1024,
      retentionDays: r.retentionDays ?? 30,
      historyPreserved: false,
      hostFingerprint: `mock-host-id:${server.id}`,
      lastError: undefined,
      updatedAt: ts,
    }
    saveAndEmit(next)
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
      logActivity({ kind: "monitor", messageId: "monitor-verified", ok: false, assetId: server.id, params: { name: server.name } })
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
    logActivity({ kind: "monitor", messageId: "monitor-verified", ok: true, assetId: server.id, params: { name: server.name } })
    return {
      status: next,
      steps: [
        { step: "inspect-remote", ok: true, ms: 35 },
        { step: "verify-readback", ok: true, ms: 40 },
      ],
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
    logActivity({ kind: "monitor", messageId: "monitor-stopped", ok: true, assetId: server.id, params: { name: server.name } })
    return { status: next, steps: [{ step: "stop-service", ok: true, ms: 50 }] } satisfies MonitorActionResult
  },

  uninstall_server_monitor: ({ req }) => {
    const r = req as UninstallMonitorRequest
    const server = serverById(r.assetId)
    const prev = getOrDefault(server.id)
    const ts = now()
    const preserved = !r.purgeHistory && Boolean(prev.installedVersion || prev.historyPreserved || prev.storageBytes)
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
