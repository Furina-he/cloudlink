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

export function deriveServerHealthStatus(
  status?: ServerMonitorStatus,
  nowMs = Date.now()
): { tone: DotTone; label: string; isStale: boolean; isUnreachable: boolean; hasPartialMetrics: boolean } {
  const s = copy.health.status
  if (!status || status.state === "disabled") {
    return { tone: "off", label: s.disabled, isStale: false, isUnreachable: false, hasPartialMetrics: false }
  }
  const hasPartialMetrics = Boolean(
    status.capabilities &&
      (status.capabilities.cgroupV2 !== "available" || status.capabilities.systemdDbus !== "available")
  )
  if (status.state === "stopped") {
    return { tone: "off", label: s.stopped, isStale: false, isUnreachable: false, hasPartialMetrics }
  }
  if (status.lastError?.code === "ssh-unavailable") {
    return { tone: "warn", label: s.unreachable, isStale: true, isUnreachable: true, hasPartialMetrics }
  }
  if (status.state === "failed") {
    return { tone: "err", label: s.failed, isStale: false, isUnreachable: false, hasPartialMetrics }
  }
  if (status.state === "unverified") {
    return { tone: "warn", label: s.unverified, isStale: true, isUnreachable: false, hasPartialMetrics }
  }
  const sampleMs = status.lastSampleAt ? Date.parse(status.lastSampleAt) : NaN
  const isStale = Number.isFinite(sampleMs) && nowMs - sampleMs > STALE_THRESHOLD_MS
  if (isStale) {
    return { tone: "warn", label: s.stale, isStale: true, isUnreachable: false, hasPartialMetrics }
  }
  if (hasPartialMetrics) {
    return { tone: "ok", label: `${s.running} · ${s.partial}`, isStale: false, isUnreachable: false, hasPartialMetrics }
  }
  return { tone: "ok", label: s.running, isStale: false, isUnreachable: false, hasPartialMetrics: false }
}

export function sourceDisplayText(status?: ServerMonitorStatus, cacheUpdatedAt?: string): string {
  const src = status?.lastSample?.source
  if (status?.lastError?.code === "ssh-unavailable" && cacheUpdatedAt) {
    return copy.health.sourceLabel["cached-probe"]
  }
  if (src === "probe") return copy.health.sourceLabel.probe
  if (src === "ssh-snapshot") return copy.health.sourceLabel["ssh-snapshot"]
  if (src === "hub") return copy.health.sourceLabel.hub
  return copy.health.sourceLabel.none
}
