import {
  ActivityIcon,
  ArrowDownIcon,
  ArrowUpIcon,
  ChevronRightIcon,
  CpuIcon,
  HardDriveIcon,
  MemoryStickIcon,
  RefreshCwIcon,
  ServerIcon,
  Settings2Icon,
} from "lucide-react"

import { useEffect } from "react"

import type {
  MonitorCloudLink,
  MonitorHistoryResponse,
  MonitorProgressEvent,
  ServerAsset,
  ServerMonitorStatus,
} from "@/bindings"
import { ProviderMark } from "@/components/app/ProviderMark"
import { StatusDot } from "@/components/app/StatusDot"
import { Button } from "@/components/ui/button"
import { Progress } from "@/components/ui/progress"
import { Spinner } from "@/components/ui/spinner"
import { copy } from "@/lib/copy"
import { formatBytes, formatRelative } from "@/lib/format"
import { cn } from "@/lib/utils"
import { useMonitorStore, type MonitorBusyAction } from "@/stores/monitor"
import type { HealthTimeRange } from "@/stores/ui"
import { useUIStore } from "@/stores/ui"
import {
  deriveServerHealthStatus,
  formatRate,
  formatUptime,
  isProbeUpgradeAvailable,
  meterTone,
  probeDiagnosticReason,
  rangeWindowMs,
  ratioPct,
  sourceDisplayText,
} from "./formatters"
import { MiniSparklineSvg } from "./HealthChart"

function CapacityMeter({
  kind,
  used,
  total,
}: {
  kind: "memory" | "disk"
  used: number
  total: number
}) {
  const pct = ratioPct(used, total)
  const Icon = kind === "memory" ? MemoryStickIcon : HardDriveIcon
  const label = copy.health.card[kind]
  const tone =
    kind === "memory" ? meterTone(pct, 75, 88) : meterTone(pct, 70, 85)
  return (
    <div className="min-w-0 space-y-1.5">
      <div className="flex items-center gap-1.5 text-xs text-fg-2">
        <Icon className="size-3.5" aria-hidden />
        {label}
        <span className="ml-auto text-[13px] font-semibold text-foreground">
          {pct == null ? "—" : pct + "%"}
        </span>
      </div>
      {pct != null && (
        <>
          <Progress
            aria-label={label}
            value={pct}
            tone={tone}
            className={cn(
              "[&_[data-slot=progress-track]]:h-1.5",
              tone === "default" &&
                (kind === "memory"
                  ? "[&_[data-slot=progress-indicator]]:bg-chart-3"
                  : "[&_[data-slot=progress-indicator]]:bg-fg-2")
            )}
          />
          <div className="text-xs text-muted-foreground">
            {formatBytes(used)} / {formatBytes(total)}
          </div>
        </>
      )}
    </div>
  )
}

export function ServerHealthCard({
  asset,
  monitor,
  history,
  range,
  cloudLink,
  busyAction,
  progress,
  onOpen,
  onRefreshOne,
  onVerifyOne,
}: {
  asset: ServerAsset
  monitor?: ServerMonitorStatus
  history?: MonitorHistoryResponse
  range: HealthTimeRange
  cloudLink?: MonitorCloudLink
  busyAction?: MonitorBusyAction
  progress?: MonitorProgressEvent
  onOpen: () => void
  onRefreshOne: () => void
  onVerifyOne: () => void
}) {
  useEffect(() => {
    void useMonitorStore.getState().loadHistory({
      assetId: asset.id,
      ...rangeWindowMs(range),
      includeContainers: false,
      includeServices: false,
      includeEvents: true,
    }).catch(() => undefined)
  }, [asset.id, range, monitor?.lastSyncedAt])

  const st = deriveServerHealthStatus(monitor)
  const sample = monitor?.lastSample
  const c = copy.health.card
  const m = copy.monitor
  const hasHistory = Boolean(history?.hostSeries.length)
  const compact = !sample && !hasHistory
  const verified = Boolean(asset.connection.verified?.ok)
  const busy = Boolean(busyAction)
  const installing = busyAction === "install" || st.kind === "installing"
  const verifying = busyAction === "verify"
  const cpu = sample?.cpuUsagePct
  const peak = history?.hostSeries.reduce(
    (max, p) => Math.max(max, p.cpuMaxPct ?? p.cpuAvgPct ?? -1),
    -1
  )
  const linkedState = cloudLink?.lifecycleState ?? c.unknown
  const source = sourceDisplayText(monitor, history?.sourceCacheUpdatedAt)
  const observedAt = monitor?.lastSampleAt ?? sample?.collectedAt

  const openInstall = (mode: "install" | "settings" = "install") =>
    useMonitorStore.getState().openInstallDialog(asset.id, mode)

  const diagReason = probeDiagnosticReason(monitor)
  const upgradeAvailable = isProbeUpgradeAvailable(monitor?.installedVersion, monitor?.targetVersion)

  const subtitleExtra =
    !verified
      ? c.verify
      : st.kind === "sync-delayed"
        ? [diagReason, monitor?.lastSyncedAt && m.coverageSyncedAt(formatRelative(monitor.lastSyncedAt))]
            .filter(Boolean)
            .join(" · ") || undefined
        : st.kind === "unverified-switch" && diagReason
          ? diagReason
          : st.kind === "failed"
            ? [
                monitor?.lastError?.step && (m.stageLabel[monitor.lastError.step] ?? monitor.lastError.step),
                diagReason,
              ]
                .filter(Boolean)
                .join(" · ") || undefined
            : sample
              ? c.uptime(formatUptime(sample.uptimeSecs))
              : undefined

  return (
    <div
      role="button"
      tabIndex={0}
      onClick={onOpen}
      onKeyDown={(e) => {
        if (e.currentTarget !== e.target) return
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault()
          onOpen()
        }
      }}
      data-testid={`health-server-card-${asset.id}`}
      className={cn(
        "flex min-w-0 flex-col gap-3 overflow-hidden rounded-list border border-line bg-card p-3.5 text-left tabular-nums transition-colors",
        "hover:border-signal/45 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none",
        compact && "col-span-full py-2.5"
      )}
    >
      <div className="flex flex-wrap items-center gap-2.5">
        <div
          className={cn(
            "grid size-8 shrink-0 place-items-center rounded-tile",
            compact ? "bg-pill text-ctl-fg" : "bg-ink text-card"
          )}
        >
          <ServerIcon className="size-4" aria-hidden />
        </div>
        <div className="min-w-0 flex-1">
          <div className="truncate text-[13px] font-semibold">{asset.name}</div>
          <div className="mt-0.5 flex flex-wrap items-center gap-1 text-xs text-muted-foreground">
            <StatusDot tone={st.tone} />
            <span>{st.label}</span>
            {subtitleExtra && <span>· {subtitleExtra}</span>}
          </div>
        </div>
        <div
          className="flex flex-wrap items-center gap-1.5"
          onClick={(e) => e.stopPropagation()}
        >
          {!verified ? (
            <Button
              variant="secondary"
              size="xs"
              data-testid={`health-card-test-${asset.id}`}
              onClick={() => useUIStore.getState().openAssetDetail(asset.id)}
            >
              {m.actions.testConnection}
            </Button>
          ) : installing ? (
            <Button
              variant="secondary"
              size="xs"
              data-testid={`health-card-progress-${asset.id}`}
              onClick={() => openInstall("install")}
            >
              <Spinner className="size-3" aria-hidden />
              {m.dialog.progressText((progress?.stepIndex ?? 0) + 1, progress?.totalSteps ?? 4)}
            </Button>
          ) : st.kind === "identity-mismatch" ? (
            <Button
              variant="secondary"
              size="xs"
              data-testid={`health-card-reverify-${asset.id}`}
              onClick={() => useUIStore.getState().openAssetEditor(asset.id, "connection")}
            >
              {m.actions.reverifyConnection}
            </Button>
          ) : st.kind === "sync-delayed" || st.kind === "unverified-switch" ? (
            <Button
              variant="secondary"
              size="xs"
              disabled={busy}
              data-testid={`health-card-verify-${asset.id}`}
              onClick={onVerifyOne}
            >
              {verifying ? <Spinner className="size-3" aria-hidden /> : <RefreshCwIcon className="size-3" />}
              {verifying ? m.dialog.verifyingText : m.actions.verify}
            </Button>
          ) : st.kind === "running" || st.kind === "stale" ? (
            <>
              <Button
                variant="toolbar"
                size="icon-sm"
                disabled={busy}
                aria-label={`${copy.health.syncNow} ${asset.name}`}
                title={copy.health.syncNow}
                data-testid={`health-refresh-one-${asset.id}`}
                onClick={onRefreshOne}
              >
                {busyAction === "sync" ? (
                  <Spinner className="size-3.5" aria-hidden />
                ) : (
                  <RefreshCwIcon className="size-3.5" />
                )}
              </Button>
              <Button
                variant="secondary"
                size="xs"
                disabled={busy}
                title={upgradeAvailable && monitor?.targetVersion ? m.upgradeAvailable(monitor.targetVersion) : undefined}
                data-upgrade-available={upgradeAvailable || undefined}
                data-testid={`health-card-settings-${asset.id}`}
                onClick={() => openInstall("settings")}
              >
                <Settings2Icon className="size-3" aria-hidden />
                {m.actions.settings}
                {upgradeAvailable && <span aria-hidden className="size-1.5 rounded-full bg-signal" />}
              </Button>
            </>
          ) : (
            <>
              <Button
                variant="ghost"
                size="xs"
                disabled={busy}
                aria-label={`${c.snapshot} ${asset.name}`}
                data-testid={`health-refresh-one-${asset.id}`}
                onClick={onRefreshOne}
              >
                {busyAction === "snapshot" ? (
                  <Spinner className="size-3" aria-hidden />
                ) : (
                  <RefreshCwIcon className="size-3" aria-hidden />
                )}
                {c.snapshot}
              </Button>
              <Button
                size="xs"
                disabled={busy}
                data-testid={`health-card-install-${asset.id}`}
                onClick={() => openInstall("install")}
              >
                <ActivityIcon className="size-3" aria-hidden />
                {st.kind === "failed"
                  ? m.actions.retry
                  : st.kind === "stopped"
                    ? m.actions.resume
                    : m.actions.enable}
              </Button>
            </>
          )}
        </div>
        <ChevronRightIcon className="size-4 shrink-0 text-faint" aria-hidden />
      </div>

      {!compact && (
        <div className="-mx-3.5 bg-gradient-to-b from-card to-chart-2/5">
          <div className="flex items-center gap-1.5 px-3.5 text-xs text-fg-2">
            <CpuIcon className="size-3.5" aria-hidden />
            {c.cpu}
            <span
              className={cn(
                "text-lg leading-tight font-semibold text-foreground",
                cpu != null && cpu >= 65 && "text-warning",
                cpu != null && cpu >= 85 && "text-destructive"
              )}
            >
              {cpu != null ? cpu.toFixed(1) + "%" : "—"}
            </span>
            {peak != null && peak >= 0 && (
              <span
                className={cn(
                  "ml-1 text-muted-foreground",
                  peak >= 85 && "text-destructive"
                )}
              >
                {c.peak} {peak.toFixed(1)}%
              </span>
            )}
            {history?.gaps.length ? (
              <span className="ml-auto text-warning">
                {copy.health.charts.gapNotice(history.gaps.length)}
              </span>
            ) : null}
          </div>
          {history && hasHistory ? (
            <MiniSparklineSvg
              series={history.hostSeries}
              gaps={history.gaps}
              fromMs={history.fromMs}
              toMs={history.toMs}
              label={c.cpuTrend(asset.name)}
            />
          ) : (
            <p className="px-3.5 py-2 text-xs text-muted-foreground">
              {sample?.source === "ssh-snapshot" && !monitor?.enabled
                ? c.snapshotHint
                : c.noTrend}
            </p>
          )}
        </div>
      )}

      {sample && (
        <>
          <div className="grid grid-cols-2 gap-5">
            <CapacityMeter
              kind="memory"
              used={sample.memUsedBytes}
              total={sample.memTotalBytes}
            />
            <CapacityMeter
              kind="disk"
              used={sample.diskRootUsedBytes}
              total={sample.diskRootTotalBytes}
            />
          </div>
          <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-fg-2">
            <span className="inline-flex items-center gap-1">
              <ArrowDownIcon className="size-3.5 text-signal" aria-hidden />
              <span className="sr-only">{c.download}</span>
              {formatRate(sample.netRxBytesPerSec)}
            </span>
            <span className="inline-flex items-center gap-1">
              <ArrowUpIcon className="size-3.5 text-signal" aria-hidden />
              <span className="sr-only">{c.upload}</span>
              {formatRate(sample.netTxBytesPerSec)}
            </span>
            <span className="ml-auto text-muted-foreground">
              {source}
              {observedAt && " · " + formatRelative(observedAt)}
            </span>
          </div>
        </>
      )}

      {cloudLink && (
        <div
          className={cn(
            "-mx-3.5 mt-auto flex items-center gap-2 border-t border-line-2 bg-card-2 px-3.5 py-2 text-xs text-fg-2",
            compact ? "-mb-2.5" : "-mb-3.5"
          )}
          data-testid={`health-oci-strip-${asset.id}`}
          title={[cloudLink.instanceName, cloudLink.region, cloudLink.shape, cloudLink.lastCheckedAt && copy.health.cloud.lastChecked(formatRelative(cloudLink.lastCheckedAt))]
            .filter(Boolean)
            .join(" · ")}
        >
          <ProviderMark provider="oracle" className="size-3.5" />
          <span className="truncate">
            {cloudLink.instanceName}
            {cloudLink.region && " · " + cloudLink.region}
          </span>
          <span className="ml-auto shrink-0 font-medium">
            {cloudLink.lastCheckedAt ? copy.health.cloud.lastState(linkedState) : linkedState}
          </span>
        </div>
      )}
    </div>
  )
}
