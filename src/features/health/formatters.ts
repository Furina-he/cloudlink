import type { HostSample, ServerMonitorStatus } from "@/bindings"
import type { DotTone } from "@/components/app/StatusDot"
import { copy } from "@/lib/copy"
import { formatBytes } from "@/lib/format"
import type { HealthTimeRange } from "@/stores/ui"

export const RANGE_HOURS: Record<HealthTimeRange, number> = {
  "1h": 1,
  "6h": 6,
  "24h": 24,
  "7d": 24 * 7,
  "30d": 24 * 30,
}

export const HEALTH_RANGES: HealthTimeRange[] = ["1h", "6h", "24h", "7d", "30d"]

export function rangeWindowMs(range: HealthTimeRange, nowMs = Date.now()): { fromMs: number; toMs: number } {
  return {
    fromMs: nowMs - RANGE_HOURS[range] * 3_600_000,
    toMs: nowMs,
  }
}

export function eventWindowMs(range: HealthTimeRange, observedAtMs?: number, nowMs = Date.now()) {
  const current = rangeWindowMs(range, nowMs)
  if (observedAtMs == null || (observedAtMs >= current.fromMs && observedAtMs <= nowMs)) return current
  const halfSpan = (nowMs - current.fromMs) / 2
  return { fromMs: observedAtMs - halfSpan, toMs: observedAtMs + halfSpan }
}

export function sampleSummary(sample: HostSample) {
  const pct = (used: number, total: number) => total > 0 ? Math.round((used / total) * 100) + "%" : "—"
  return copy.monitor.sampleSummary(
    sample.cpuUsagePct != null ? `${sample.cpuUsagePct.toFixed(1)}%` : "—",
    `${formatBytes(sample.memUsedBytes)} / ${formatBytes(sample.memTotalBytes)} (${pct(sample.memUsedBytes, sample.memTotalBytes)})`,
    pct(sample.diskRootUsedBytes, sample.diskRootTotalBytes)
  )
}

export function formatUptime(secs?: number): string {
  if (secs == null || !Number.isFinite(secs) || secs < 0) return "—"
  const days = Math.floor(secs / 86_400)
  const hours = Math.floor((secs % 86_400) / 3_600)
  const mins = Math.floor((secs % 3_600) / 60)
  if (days > 0) return `${days} 天 ${hours} 小时`
  if (hours > 0) return `${hours} 小时 ${mins} 分钟`
  return `${Math.max(1, mins)} 分钟`
}

export function formatRate(bps?: number): string {
  if (bps == null || !Number.isFinite(bps) || bps < 0) return "—"
  return `${formatBytes(bps)}/s`
}

export function ratioPct(used?: number, total?: number): number | null {
  if (used == null || total == null || total <= 0) return null
  return Math.max(0, Math.min(100, Math.round((used / total) * 100)))
}

export function meterTone(pct: number | null, warnAt: number, errAt: number): "default" | "warning" | "destructive" {
  if (pct == null) return "default"
  if (pct >= errAt) return "destructive"
  if (pct >= warnAt) return "warning"
  return "default"
}

const STALE_THRESHOLD_MS = 15 * 60_000

export type MonitorDisplayKind =
  | "disabled"
  | "installing"
  | "running"
  | "stopped"
  | "failed"
  | "identity-mismatch"
  | "sync-delayed"
  | "unverified-switch"
  | "stale"

export function classifyMonitorState(
  status?: ServerMonitorStatus,
  nowMs = Date.now()
): MonitorDisplayKind {
  if (!status || status.state === "disabled") return "disabled"
  if (status.state === "installing") return "installing"
  if (status.state === "stopped") return "stopped"
  if (status.lastError?.code === "server-identity-mismatch") return "identity-mismatch"
  if (status.state === "failed") return "failed"
  if (status.state === "unverified") {
    const isSyncDelayed =
      Boolean(status.installedVersion) &&
      (status.lastError?.step === "sync-monitor" ||
        (status.lastError?.code === "ssh-unavailable" &&
          Boolean(status.lastSyncedAt || status.lastSample)))
    return isSyncDelayed ? "sync-delayed" : "unverified-switch"
  }
  const sampleMs = status.lastSampleAt ? Date.parse(status.lastSampleAt) : NaN
  if (Number.isFinite(sampleMs) && nowMs - sampleMs > STALE_THRESHOLD_MS) return "stale"
  return "running"
}

export function deriveServerHealthStatus(
  status?: ServerMonitorStatus,
  nowMs = Date.now()
): {
  kind: MonitorDisplayKind
  tone: DotTone
  label: string
  isStale: boolean
  isUnreachable: boolean
  isIdentityMismatch: boolean
  hasPartialMetrics: boolean
} {
  const s = copy.health.status
  const kind = classifyMonitorState(status, nowMs)
  const hasPartialMetrics = Boolean(
    status?.capabilities &&
      (status.capabilities.cgroupV2 !== "available" || status.capabilities.systemdDbus !== "available")
  )
  switch (kind) {
    case "disabled":
      return { kind, tone: "off", label: s.disabled, isStale: false, isUnreachable: false, isIdentityMismatch: false, hasPartialMetrics: false }
    case "installing":
      return { kind, tone: "warn", label: s.installing, isStale: false, isUnreachable: false, isIdentityMismatch: false, hasPartialMetrics }
    case "stopped":
      return { kind, tone: "off", label: s.stopped, isStale: false, isUnreachable: false, isIdentityMismatch: false, hasPartialMetrics }
    case "identity-mismatch":
      return { kind, tone: "err", label: s.identityMismatch, isStale: true, isUnreachable: false, isIdentityMismatch: true, hasPartialMetrics }
    case "failed":
      return { kind, tone: "err", label: s.failed, isStale: false, isUnreachable: false, isIdentityMismatch: false, hasPartialMetrics }
    case "sync-delayed":
      return {
        kind,
        tone: "warn",
        label: status?.lastError?.step === "sync-monitor" ? s.delayed : s.unreachable,
        isStale: true,
        isUnreachable: true,
        isIdentityMismatch: false,
        hasPartialMetrics,
      }
    case "unverified-switch":
      return { kind, tone: "warn", label: s.unverified, isStale: true, isUnreachable: status?.lastError?.code === "ssh-unavailable", isIdentityMismatch: false, hasPartialMetrics }
    case "stale":
      return { kind, tone: "warn", label: s.stale, isStale: true, isUnreachable: false, isIdentityMismatch: false, hasPartialMetrics }
    case "running":
      if (hasPartialMetrics) {
        return { kind, tone: "ok", label: `${s.running} · ${s.partial}`, isStale: false, isUnreachable: false, isIdentityMismatch: false, hasPartialMetrics }
      }
      return { kind, tone: "ok", label: s.running, isStale: false, isUnreachable: false, isIdentityMismatch: false, hasPartialMetrics: false }
  }
}

export function sourceDisplayText(status?: ServerMonitorStatus, cacheUpdatedAt?: string): string {
  const src = status?.lastSample?.source
  if (
    (status?.lastError?.code === "ssh-unavailable" || status?.lastError?.step === "sync-monitor") &&
    (cacheUpdatedAt || status?.lastSyncedAt || status?.lastSample)
  ) {
    return copy.health.sourceLabel["cached-probe"]
  }
  if (src === "probe") return copy.health.sourceLabel.probe
  if (src === "ssh-snapshot") return copy.health.sourceLabel["ssh-snapshot"]
  if (src === "hub") return copy.health.sourceLabel.hub
  return copy.health.sourceLabel.none
}

function parseSemverTuple(raw?: string): [number, number, number] | null {
  if (!raw) return null
  const match = raw.trim().replace(/^v/i, "").match(/^(\d+)\.(\d+)\.(\d+)/)
  if (!match) return null
  return [Number(match[1]), Number(match[2]), Number(match[3])]
}

/** 内置探针版本严格高于服务器已安装版本时返回 true（P17a 温和升级提示） */
export function isProbeUpgradeAvailable(installed?: string, target?: string): boolean {
  const a = parseSemverTuple(installed)
  const b = parseSemverTuple(target)
  if (!a || !b) return false
  if (b[0] !== a[0]) return b[0] > a[0]
  if (b[1] !== a[1]) return b[1] > a[1]
  return b[2] > a[2]
}

/** 将脱敏后的诊断 ID 映射为可读中文短句 */
export function probeDiagnosticReason(status?: ServerMonitorStatus): string | undefined {
  return copy.monitor.diagnosticText(status?.lastError?.detail)
}

/** 能力降级说明（如 systemdDbus / cgroupV2 不可用，但主机指标仍正常采集） */
export function probeDegradationNotes(status?: ServerMonitorStatus): string[] {
  const caps = status?.capabilities
  if (!caps) return []
  const notes: string[] = []
  if (caps.systemdDbus !== "available") notes.push(copy.monitor.degradedSystemdDbus)
  if (caps.cgroupV2 !== "available") notes.push(copy.monitor.degradedCgroupV2)
  return notes
}
