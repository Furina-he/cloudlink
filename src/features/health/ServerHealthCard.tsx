// P15c / P15g 服务器运行状况卡片（Quiet Steel 白底细边卡片、CPU 迷你曲线、内存/磁盘进度条、OCI 实例去重条、按台刷新）
import { AlertTriangleIcon, CloudIcon, RefreshCwIcon, ServerIcon } from "lucide-react"

import type { MonitorCloudLink, MonitorHistoryResponse, ServerAsset, ServerMonitorStatus } from "@/bindings"
import { StatusDot } from "@/components/app/StatusDot"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Progress } from "@/components/ui/progress"
import { Spinner } from "@/components/ui/spinner"
import { copy } from "@/lib/copy"
import { formatBytes, formatRelative } from "@/lib/format"
import { cn } from "@/lib/utils"
import {
  deriveServerHealthStatus,
  formatRate,
  formatUptime,
  meterTone,
  ratioPct,
  sourceDisplayText,
} from "./formatters"
import { MiniSparklineSvg } from "./HealthChart"

export function ServerHealthCard({
  asset,
  monitor,
  history,
  cloudLink,
  busy,
  fromMs,
  toMs,
  onOpen,
  onRefreshOne,
}: {
  asset: ServerAsset
  monitor?: ServerMonitorStatus
  history?: MonitorHistoryResponse
  cloudLink?: MonitorCloudLink
  busy?: boolean
  fromMs: number
  toMs: number
  onOpen: () => void
  onRefreshOne: () => void
}) {
  const st = deriveServerHealthStatus(monitor)
  const sample = monitor?.lastSample
  const memPct = ratioPct(sample?.memUsedBytes, sample?.memTotalBytes)
  const diskPct = ratioPct(sample?.diskRootUsedBytes, sample?.diskRootTotalBytes)
  const c = copy.health.card
  const sshDownOciRunning =
    st.isUnreachable && cloudLink?.lifecycleState?.toUpperCase() === "RUNNING"

  const cpuPct = sample?.cpuUsagePct
  const cpuBadgeVariant =
    cpuPct != null && cpuPct >= 85
      ? "destructive"
      : cpuPct != null && cpuPct >= 65
        ? "warning"
        : "secondary"

  return (
    <div
      role="button"
      tabIndex={0}
      onClick={onOpen}
      onKeyDown={(e) => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault()
          onOpen()
        }
      }}
      data-testid={`health-server-card-${asset.id}`}
      className={cn(
        "flex flex-col gap-2.5 rounded-list border border-line bg-card p-3.5 text-left transition-colors",
        "hover:border-signal/45 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
      )}
    >
      {/* Header: brand tile + name + status + CPU badge + per-server refresh */}
      <div className="flex items-start justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2.5">
          <div className="grid size-8 shrink-0 place-items-center rounded-tile bg-pill text-fg-2">
            <ServerIcon className="size-4" aria-hidden />
          </div>
          <div className="min-w-0">
            <div className="truncate text-[13.5px] font-medium text-foreground">{asset.name}</div>
            <div className="mt-0.5 flex flex-wrap items-center gap-1.5 text-xs text-muted-foreground tabular-nums">
              <StatusDot tone={st.tone} />
              <span>{st.label}</span>
              {sample && (
                <>
                  <span aria-hidden className="text-faint">·</span>
                  <span>{c.uptime(formatUptime(sample.uptimeSecs))}</span>
                </>
              )}
            </div>
          </div>
        </div>
        <div className="flex shrink-0 items-center gap-1">
          <Badge variant={cpuBadgeVariant} className="font-mono tabular-nums">
            {cpuPct != null ? `${c.cpu} ${cpuPct.toFixed(1)}%` : c.unavailable}
          </Badge>
          <Button
            variant="toolbar"
            size="icon-xs"
            disabled={busy || !asset.connection.verified?.ok}
            aria-label={`${copy.health.syncNow} ${asset.name}`}
            data-testid={`health-refresh-one-${asset.id}`}
            onClick={(e) => {
              e.stopPropagation()
              onRefreshOne()
            }}
          >
            {busy ? <Spinner className="size-3.5" aria-hidden /> : <RefreshCwIcon className="size-3.5" />}
          </Button>
        </div>
      </div>

      {/* Confirmed OCI cloud instance dedup strip (P15g) */}
      {cloudLink && (
        <div
          className={cn(
            "flex flex-wrap items-center justify-between gap-2 rounded-control border px-2.5 py-1.5 text-xs",
            sshDownOciRunning
              ? "border-warning/35 bg-warning/5 text-foreground"
              : "border-line-2 bg-card-2 text-fg-2"
          )}
          data-testid={`health-oci-strip-${asset.id}`}
        >
          <span className="inline-flex min-w-0 items-center gap-1.5 truncate">
            <CloudIcon className="size-3.5 shrink-0 text-muted-foreground" aria-hidden />
            <span className="truncate">
              {c.ociLinked(cloudLink.instanceName)}
              {cloudLink.region ? ` · ${cloudLink.region}` : ""}
              {cloudLink.shape ? ` · ${cloudLink.shape}` : ""}
            </span>
          </span>
          <Badge variant={cloudLink.lifecycleState?.toUpperCase() === "RUNNING" ? "success" : "secondary"}>
            {cloudLink.lifecycleState ?? "UNKNOWN"}
          </Badge>
          {sshDownOciRunning && (
            <div className="flex w-full items-center gap-1 text-warning">
              <AlertTriangleIcon className="size-3 shrink-0" aria-hidden />
              <span>{c.ociRunningWhileSshDown}</span>
            </div>
          )}
        </div>
      )}

      {/* Native SVG CPU Sparkline (gaps explicitly preserved) */}
      <MiniSparklineSvg
        series={history?.hostSeries ?? []}
        gaps={history?.gaps ?? []}
        fromMs={fromMs}
        toMs={toMs}
        label={`${asset.name} CPU 趋势`}
      />

      {/* Memory & Disk usage bars */}
      <div className="grid grid-cols-2 gap-3">
        <div className="space-y-1">
          <div className="flex items-baseline justify-between text-xs tabular-nums">
            <span className="text-muted-foreground">{c.memory}</span>
            <span className="font-mono text-fg-2">
              {sample && memPct != null
                ? `${formatBytes(sample.memUsedBytes)} (${memPct}%)`
                : c.unavailable}
            </span>
          </div>
          <Progress value={memPct ?? 0} tone={meterTone(memPct, 75, 88)} />
        </div>
        <div className="space-y-1">
          <div className="flex items-baseline justify-between text-xs tabular-nums">
            <span className="text-muted-foreground">{c.disk}</span>
            <span className="font-mono text-fg-2">
              {sample && diskPct != null
                ? `${formatBytes(sample.diskRootUsedBytes)} (${diskPct}%)`
                : c.unavailable}
            </span>
          </div>
          <Progress value={diskPct ?? 0} tone={meterTone(diskPct, 70, 85)} />
        </div>
      </div>

      {/* Footer: Network + observed time + source */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-t border-line-2 pt-2 text-xs text-muted-foreground tabular-nums">
        <span className="font-mono">
          {sample ? `↓ ${formatRate(sample.netRxBytesPerSec)} · ↑ ${formatRate(sample.netTxBytesPerSec)}` : "—"}
        </span>
        <span className="truncate">
          {monitor?.lastSampleAt ? c.observed(formatRelative(monitor.lastSampleAt)) : c.unavailable}
          {" · "}
          {sourceDisplayText(monitor, history?.sourceCacheUpdatedAt)}
        </span>
      </div>
    </div>
  )
}
