// P15c / P15d / P15f / P15g 服务器运行状况只读详情：
// - 联动原生 SVG 历史曲线 + 键盘游标 + 缺口标注 + 事件时间线定位
// - 同时间段操作记录与相关 Wiki 知识入口（连续采样不触发 Skill 重编译或自动写 Wiki）
// - P15d 只读服务详情（关注独立于关键服务、权限不足明示、按需限量脱敏日志、无启停按钮、可选受限 Docker 事件源）
// - P15f 可选 Hub 同步开关、P15g 云实例去重关联确认/解除
import {
  ActivityIcon,
  AlertTriangleIcon,
  BookOpenIcon,
  ChevronLeftIcon,
  CloudIcon,
  EyeIcon,
  EyeOffIcon,
  FileTextIcon,
  InfoIcon,
  Link2Icon,
  RefreshCwIcon,
  ServerIcon,
  Settings2Icon,
  Unlink2Icon,
} from "lucide-react"
import { useEffect, useMemo, useRef, useState } from "react"
import { createPortal } from "react-dom"
import { useShallow } from "zustand/react/shallow"

import type {
  CliAsset,
  MonitorEvent,
  MonitorEventRelatedContext,
  ServerAsset,
  ServiceHealthSnapshot,
  ServiceLogsResponse,
} from "@/bindings"
import { ListGroup, ListNote, PrefRow } from "@/components/app/SettingsList"
import { StatusDot } from "@/components/app/StatusDot"
import { useToolbarSlot } from "@/components/app/ViewShell"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { ScrollArea } from "@/components/ui/scroll-area"
import { Spinner } from "@/components/ui/spinner"
import { Switch } from "@/components/ui/switch"
import { toast } from "@/components/ui/toast"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { toastError } from "@/features/servers/actions"
import { copy } from "@/lib/copy"
import { formatBytes, formatDateTime, formatRelative, formatTime } from "@/lib/format"
import { cn } from "@/lib/utils"
import { useAssetStore } from "@/stores/assets"
import { useMonitorStore } from "@/stores/monitor"
import { useOperationStore } from "@/stores/operations"
import { useUIStore, type HealthTimeRange } from "@/stores/ui"
import { CloudLinkDialog } from "./CloudLinkDialog"
import {
  deriveServerHealthStatus,
  HEALTH_RANGES,
  eventWindowMs,
  isProbeUpgradeAvailable,
  probeDegradationNotes,
  probeDiagnosticReason,
  sampleSummary,
  sourceDisplayText,
} from "./formatters"
import { LinkedHealthCharts } from "./HealthChart"

export function HealthDetailView({ asset }: { asset: ServerAsset }) {
  const monitor = useMonitorStore((s) => s.byAssetId[asset.id])
  const history = useMonitorStore((s) => s.historyByAssetId[asset.id])
  const services = useMonitorStore((s) => s.servicesByAssetId[asset.id])
  const busy = useMonitorStore((s) => s.busyByAssetId[asset.id])
  const progress = useMonitorStore((s) => s.progressByAssetId[asset.id])
  const cloudLink = useMonitorStore((s) => s.cloudLinksByAssetId[asset.id])
  const cliAssets = useAssetStore(
    useShallow((s) =>
      s.ids
        .map((id) => s.byId[id])
        .filter((a): a is CliAsset => a?.type === "cli")
    )
  )

  const range = useUIStore((s) => s.healthRange)
  const focusedEvent = useUIStore((s) => s.healthFocusedEvent)
  const toolbarSlot = useToolbarSlot()

  const [serviceFilter, setServiceFilter] = useState<"all" | "watched" | "abnormal">("all")
  const [logsDialog, setLogsDialog] = useState<{ svc: ServiceHealthSnapshot; data: ServiceLogsResponse | null; loading: boolean } | null>(null)
  const [eventContext, setEventContext] = useState<MonitorEventRelatedContext | null>(null)
  const [cloudDialogOpen, setCloudDialogOpen] = useState(false)

  const timelineRow = useRef<HTMLDivElement>(null)
  const canSync = Boolean(monitor?.enabled && monitor.installedVersion)
  const windowBounds = eventWindowMs(range, focusedEvent?.observedAtMs)
  const alertId = useMonitorStore((s) => focusedEvent && s.alerts.find((a) =>
    !a.acknowledged && a.assetId === asset.id && a.eventId === focusedEvent.eventId
  )?.id)
  const located = Boolean(focusedEvent && history?.events.some((ev) => ev.eventId === focusedEvent.eventId))

  useEffect(() => {
    if (!located || !timelineRow.current) return
    timelineRow.current.focus({ preventScroll: true })
    timelineRow.current.scrollIntoView({ block: "center" })
  }, [focusedEvent, located])

  useEffect(() => {
    if (located && timelineRow.current && alertId) {
      void useMonitorStore.getState().ackAlert(alertId).catch(toastError)
    }
  }, [alertId, located])

  // Load cached history & cached services immediately (zero SSH on first paint!)
  useEffect(() => {
    void useMonitorStore
      .getState()
      .loadHistory({
        assetId: asset.id,
        ...eventWindowMs(range, focusedEvent?.observedAtMs),
        includeContainers: true,
        includeServices: true,
        includeEvents: true,
      })
      .catch(() => undefined)
  }, [asset.id, range, focusedEvent?.observedAtMs, monitor?.lastSyncedAt])

  useEffect(() => {
    void useMonitorStore
      .getState()
      .inspectServices(asset.id, false)
      .catch(() => undefined)
  }, [asset.id, monitor?.lastSyncedAt])

  // Load related operations & Wiki context when an event is focused
  useEffect(() => {
    if (!focusedEvent) return
    let cancelled = false
    void useMonitorStore
      .getState()
      .getEventContext(asset.id, focusedEvent.eventId, focusedEvent.observedAtMs)
      .then((ctx) => {
        if (!cancelled) setEventContext(ctx)
      })
      .catch(() => undefined)
    return () => {
      cancelled = true
    }
  }, [asset.id, focusedEvent])

  const st = deriveServerHealthStatus(monitor)
  const diagReason = probeDiagnosticReason(monitor)
  const upgradeAvailable = isProbeUpgradeAvailable(monitor?.installedVersion, monitor?.targetVersion)
  const degradationNotes = probeDegradationNotes(monitor)
  const verified = Boolean(asset.connection.verified?.ok)
  const hCopy = copy.health
  const mCopy = copy.monitor
  const sCopy = hCopy.services
  const linkedState = cloudLink?.lifecycleState ?? hCopy.card.unknown
  const linkedRunning = linkedState === "RUNNING"
  const installing = busy === "install" || st.kind === "installing"

  const runVerify = async () => {
    try {
      if (st.kind === "sync-delayed") {
        const { verified: vRes, synced } = await useMonitorStore.getState().verifyAndRecover(asset.id)
        if (vRes.status.state === "running") {
          void useMonitorStore
            .getState()
            .loadHistory({
              assetId: asset.id,
              ...eventWindowMs(range, focusedEvent?.observedAtMs),
              includeContainers: true,
              includeServices: true,
              includeEvents: true,
            })
            .catch(() => undefined)
          toast.add({
            title: mCopy.toast.verifiedRecovered(asset.name, synced?.recordsApplied ?? 0),
            type: "success",
          })
        } else if (vRes.status.lastError) {
          toast.add({ title: mCopy.error[vRes.status.lastError.code], type: "warning" })
        }
      } else {
        const res = await useMonitorStore.getState().verify(asset.id)
        if (res.status.state === "running" || res.status.state === "stopped" || res.status.state === "disabled") {
          toast.add({ title: mCopy.toast.verified(asset.name), type: "success" })
        } else if (res.status.lastError) {
          toast.add({ title: mCopy.error[res.status.lastError.code], type: "warning" })
        }
      }
    } catch (e) {
      toastError(e)
    }
  }

  const runSync = async () => {
    try {
      if (!canSync) {
        await useMonitorStore.getState().readSshSnapshot(asset.id)
        toast.add({ title: copy.monitor.toast.snapshotRead(asset.name), type: "success" })
        return
      }
      const res = await useMonitorStore.getState().sync({ assetId: asset.id, mode: "incremental" })
      toast.add({ title: copy.monitor.toast.synced(asset.name, res.recordsApplied), type: "success" })
    } catch (e) {
      toastError(e)
    }
  }

  const refreshServicesSsh = async () => {
    try {
      await useMonitorStore.getState().inspectServices(asset.id, true)
      toast.add({ title: sCopy.refreshed, type: "success" })
    } catch (e) {
      toastError(e)
    }
  }

  const toggleWatch = async (svc: ServiceHealthSnapshot) => {
    try {
      await useMonitorStore.getState().setWatchedService({
        assetId: asset.id,
        kind: svc.kind,
        name: svc.name,
        watched: !svc.watched,
      })
    } catch (e) {
      toastError(e)
    }
  }

  const openLogs = async (svc: ServiceHealthSnapshot) => {
    setLogsDialog({ svc, data: null, loading: true })
    try {
      const data = await useMonitorStore.getState().fetchServiceLogs({
        assetId: asset.id,
        kind: svc.kind,
        name: svc.name,
        instanceId: svc.instanceId,
        tailLines: 100,
      })
      setLogsDialog({ svc, data, loading: false })
    } catch (e) {
      setLogsDialog(null)
      toastError(e)
    }
  }

  const selectEvent = (ev: MonitorEvent) => {
    useUIStore.getState().setHealthFocusedEvent({ eventId: ev.eventId, observedAtMs: ev.observedAtMs })
  }

  const filteredServices = useMemo(() => {
    const list = services ?? []
    if (serviceFilter === "watched") return list.filter((s) => s.watched)
    if (serviceFilter === "abnormal") {
      return list.filter(
        (s) =>
          ["failed", "exited", "restarting", "dead"].includes(s.state) ||
          s.healthStatus === "unhealthy"
      )
    }
    return list
  }, [services, serviceFilter])

  const coverage = monitor?.coverage ?? history?.coverage
  const events = history?.events ?? []
  const gaps = history?.gaps ?? []

  const detailTools = (
    <div className="flex flex-wrap items-center gap-1.5">
      <ToggleGroup
        variant="segmented"
        size="segmented"
        spacing={0}
        aria-label={hCopy.timeRange}
        value={[range]}
        onValueChange={(next) => {
          if (next[0]) useUIStore.getState().setHealthRange(next[0] as HealthTimeRange)
        }}
      >
        {HEALTH_RANGES.map((r) => (
          <ToggleGroupItem key={r} value={r} className="px-2 text-xs">
            {hCopy.ranges[r]}
          </ToggleGroupItem>
        ))}
      </ToggleGroup>
      {!st.isIdentityMismatch && (
        <Button
          variant="outline"
          size="sm"
          disabled={!verified || Boolean(busy)}
          onClick={() => void runSync()}
          data-testid={canSync ? "health-detail-sync-btn" : "health-detail-snapshot-btn"}
        >
          {busy === "sync" || busy === "snapshot" ? <Spinner data-icon="inline-start" aria-hidden /> : <RefreshCwIcon data-icon="inline-start" />}
          <span className={toolbarSlot ? "max-[920px]:sr-only" : undefined}>
            {canSync ? hCopy.syncNow : hCopy.card.snapshot}
          </span>
        </Button>
      )}
      <Button
        variant="ghost"
        size="sm"
        onClick={() => useUIStore.getState().openAssetDetail(asset.id)}
        data-testid="health-manage-resource-btn"
      >
        <Settings2Icon data-icon="inline-start" />
        <span className={toolbarSlot ? "max-[980px]:sr-only" : undefined}>
          {hCopy.manageInResources}
        </span>
      </Button>
    </div>
  )

  return (
    <ScrollArea className="min-h-0 flex-1">
      {toolbarSlot && createPortal(detailTools, toolbarSlot)}
      <div className={cn("mx-auto max-w-4xl space-y-4 px-5 pb-10", toolbarSlot ? "pt-5" : "pt-4")} data-testid="health-detail-view">
        {/* Top back & action bar (顶栏模式保留；侧栏模式已由单层页头面包屑与工具槽承接) */}
        {!toolbarSlot && (
          <div className="flex flex-wrap items-center justify-between gap-2">
            <Button
              variant="ghost"
              size="sm"
              onClick={() => useUIStore.getState().closeHealthServer()}
              data-testid="health-back-btn"
            >
              <ChevronLeftIcon data-icon="inline-start" />
              {hCopy.backToOverview}
            </Button>
            {detailTools}
          </div>
        )}

        {/* Title & Source Status Header */}
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-3">
            <div className="grid size-10 shrink-0 place-items-center rounded-[10px] bg-pill text-fg-2">
              <ServerIcon className="size-5" aria-hidden />
            </div>
            <div>
              <h1 id="view-title" tabIndex={-1} className="text-lg font-semibold leading-snug outline-none">
                {asset.name}
              </h1>
              <div className="mt-0.5 flex flex-wrap items-center gap-1.5 text-xs text-muted-foreground tabular-nums">
                <StatusDot tone={st.tone} />
                <span>{st.label}</span>
                <span>·</span>
                <span>{sourceDisplayText(monitor, history?.sourceCacheUpdatedAt)}</span>
                {monitor?.lastSampleAt && (
                  <>
                    <span>·</span>
                    <span>{hCopy.card.observed(formatRelative(monitor.lastSampleAt))}</span>
                  </>
                )}
                {history?.sourceCacheUpdatedAt && (
                  <>
                    <span>·</span>
                    <span>{hCopy.card.cacheUpdated(formatRelative(history.sourceCacheUpdatedAt))}</span>
                  </>
                )}
              </div>
            </div>
          </div>
        </div>

        {/* P16b: Unified Monitor Status & Install/Verify Action Row */}
        <ListGroup id="health-detail-monitor-summary" title={mCopy.groupTitle}>
          <PrefRow
            warn={st.kind === "identity-mismatch" || st.kind === "sync-delayed" || st.kind === "unverified-switch" || st.kind === "failed"}
            label={
              <span className="inline-flex items-center gap-1.5" data-testid="health-detail-monitor-status">
                <StatusDot tone={st.tone} />
                <span>
                  {mCopy.groupTitle} · {st.label}
                </span>
              </span>
            }
            hint={
              <span className="flex flex-col gap-1">
                <span>
                  {!verified
                    ? mCopy.needVerifyHint
                    : st.kind === "identity-mismatch"
                      ? mCopy.identityMismatchHint
                      : st.kind === "sync-delayed"
                        ? mCopy.syncDelayedHint(
                            monitor?.lastSyncedAt ? formatRelative(monitor.lastSyncedAt) : undefined,
                            diagReason
                          )
                        : st.kind === "unverified-switch"
                          ? [diagReason, mCopy.unverifiedSwitchHint].filter(Boolean).join(" · ")
                          : st.kind === "failed" && monitor?.lastError
                            ? [
                                monitor.lastError.step ? (mCopy.stageLabel[monitor.lastError.step] ?? monitor.lastError.step) : undefined,
                                diagReason ?? mCopy.error[monitor.lastError.code],
                                monitor.lastError.code,
                              ]
                                .filter(Boolean)
                                .join(" · ")
                            : st.kind === "running" || st.kind === "stale"
                              ? `${mCopy.scopeLabel[monitor?.serviceScope ?? "none"]} · ${mCopy.retentionDaysLabel(monitor?.retentionDays ?? 30)}`
                              : mCopy.toggleHint}
                </span>
                {degradationNotes.map((note) => (
                  <span key={note} className="text-muted-foreground" data-testid="health-detail-degradation-note">
                    {note}
                  </span>
                ))}
                {upgradeAvailable && monitor?.targetVersion && verified && (st.kind === "running" || st.kind === "stale") && (
                  <span>
                    <button
                      type="button"
                      className="text-xs text-signal underline-offset-2 hover:underline"
                      onClick={() =>
                        useMonitorStore
                          .getState()
                          .openInstallDialog(asset.id, "install", monitor.serviceScope === "user" ? "user-only" : "system-preferred")
                      }
                      data-testid="health-detail-upgrade-btn"
                    >
                      {mCopy.upgradeAvailable(monitor.targetVersion)}
                    </button>
                  </span>
                )}
                {monitor?.lastError && (
                  <span>
                    <button
                      type="button"
                      className="text-xs text-signal underline-offset-2 hover:underline"
                      onClick={() => useUIStore.getState().setActivityLogOpen(true)}
                      data-testid="health-detail-open-log"
                    >
                      {mCopy.dialog.viewActivityLog}
                    </button>
                  </span>
                )}
              </span>
            }
          >
            <div className="flex flex-wrap items-center justify-end gap-1.5">
              {!verified ? (
                <Button
                  variant="secondary"
                  size="sm"
                  onClick={() => useUIStore.getState().openAssetDetail(asset.id)}
                  data-testid="health-detail-test-btn"
                >
                  {mCopy.actions.testConnection}
                </Button>
              ) : installing ? (
                <Button
                  variant="secondary"
                  size="sm"
                  onClick={() => useMonitorStore.getState().openInstallDialog(asset.id, "install")}
                  data-testid="health-detail-progress-btn"
                >
                  <Spinner data-icon="inline-start" aria-hidden />
                  {mCopy.dialog.progressText((progress?.stepIndex ?? 0) + 1, progress?.totalSteps ?? 4)}
                </Button>
              ) : st.kind === "identity-mismatch" ? (
                <Button
                  variant="secondary"
                  size="sm"
                  onClick={() => useUIStore.getState().openAssetEditor(asset.id, "connection")}
                  data-testid="health-detail-reverify-btn"
                >
                  {mCopy.actions.reverifyConnection}
                </Button>
              ) : st.kind === "sync-delayed" || st.kind === "unverified-switch" ? (
                <Button
                  size="sm"
                  disabled={Boolean(busy)}
                  onClick={() => void runVerify()}
                  data-testid="health-detail-verify-btn"
                >
                  {busy === "verify" ? <Spinner data-icon="inline-start" aria-hidden /> : <RefreshCwIcon data-icon="inline-start" />}
                  {busy === "verify" ? mCopy.dialog.verifyingText : mCopy.actions.verify}
                </Button>
              ) : st.kind === "running" || st.kind === "stale" ? (
                <Button
                  variant="secondary"
                  size="sm"
                  disabled={Boolean(busy)}
                  onClick={() => useMonitorStore.getState().openInstallDialog(asset.id, "settings")}
                  data-testid="health-detail-settings-btn"
                >
                  <Settings2Icon data-icon="inline-start" />
                  {mCopy.actions.settings}
                </Button>
              ) : (
                <>
                  <Button
                    variant="ghost"
                    size="sm"
                    disabled={Boolean(busy)}
                    onClick={() => void runSync()}
                    data-testid="health-detail-quick-snapshot-btn"
                  >
                    {mCopy.actions.refreshSnapshot}
                  </Button>
                  <Button
                    size="sm"
                    disabled={Boolean(busy)}
                    onClick={() => useMonitorStore.getState().openInstallDialog(asset.id, "install")}
                    data-testid="health-detail-install-btn"
                  >
                    <ActivityIcon data-icon="inline-start" />
                    {st.kind === "failed"
                      ? mCopy.actions.retry
                      : st.kind === "stopped"
                        ? mCopy.actions.resume
                        : mCopy.actions.enable}
                  </Button>
                </>
              )}
            </div>
          </PrefRow>
        </ListGroup>

        {/* Quick actions row kept for cloud link below */}
        <div className="flex flex-wrap items-center justify-end gap-2">

          <div className="flex items-center gap-1.5">
            {cloudLink ? (
              <Button
                variant="ghost"
                size="sm"
                onClick={() => void useMonitorStore.getState().removeCloudLink(asset.id)}
                data-testid="health-unlink-cloud-btn"
              >
                <Unlink2Icon data-icon="inline-start" />
                {hCopy.cloud.unlinkBtn}
              </Button>
            ) : (
              <Button
                variant="ghost"
                size="sm"
                onClick={() => setCloudDialogOpen(true)}
                data-testid="health-link-cloud-btn"
              >
                <Link2Icon data-icon="inline-start" />
                {hCopy.cloud.linkBtn}
              </Button>
            )}
          </div>
        </div>

        {/* Confirmed OCI Cloud Instance dual-truth status card */}
        {cloudLink && (
          <ListGroup id="health-detail-cloud-link" title={hCopy.cloud.sectionTitle}>
            <PrefRow
              warn={st.isUnreachable && linkedRunning}
              label={
                <span className="inline-flex items-center gap-1.5">
                  <CloudIcon className="size-3.5 text-muted-foreground" aria-hidden />
                  <span>{cloudLink.instanceName}</span>
                </span>
              }
              hint={[
                st.isUnreachable && linkedRunning && hCopy.card.ociRunningWhileSshDown,
                cloudLink.account ?? cloudLink.provider,
                cloudLink.region,
                cloudLink.shape,
                cloudLink.lastCheckedAt && hCopy.cloud.lastChecked(formatDateTime(cloudLink.lastCheckedAt)),
              ].filter(Boolean).join(" · ")}
            >
              <Badge variant="secondary">{linkedState}</Badge>
            </PrefRow>
          </ListGroup>
        )}

        {/* Linked SVG Multi-Metric Charts */}
        {!canSync && monitor?.lastSample?.source === "ssh-snapshot" && (
          <ListGroup id="health-detail-snapshot" title={copy.monitor.rows.latestSample}>
            <PrefRow label={sampleSummary(monitor.lastSample)} hint={hCopy.card.snapshotHint} />
          </ListGroup>
        )}
        {focusedEvent && !located && history && history.fromMs <= focusedEvent.observedAtMs && history.toMs >= focusedEvent.observedAtMs && (
          <ListNote>{hCopy.charts.missingEvent}</ListNote>
        )}
        {(canSync || history?.hostSeries.length || focusedEvent) ? (
          <LinkedHealthCharts
            series={history?.hostSeries ?? []}
            gaps={gaps}
            events={events}
            fromMs={history?.fromMs ?? windowBounds.fromMs}
            toMs={history?.toMs ?? windowBounds.toMs}
            focusedEvent={focusedEvent}
            onSelectEvent={selectEvent}
            onClearFocus={() => useUIStore.getState().setHealthFocusedEvent(null)}
          />
        ) : null}

        {/* Coverage, Budget & Optional Hub Sync */}
        <ListGroup id="health-detail-coverage" title={hCopy.charts.coverageRow}>
          <PrefRow
            label={hCopy.charts.actualSpan}
            hint={
              coverage?.earliestAvailableMs != null && coverage?.latestAvailableMs != null
                ? `${formatDateTime(new Date(coverage.earliestAvailableMs).toISOString())} — ${formatDateTime(new Date(coverage.latestAvailableMs).toISOString())}`
                : hCopy.charts.noCoverage
            }
          >
            <span className="text-xs text-fg-2 tabular-nums">
              {history ? hCopy.charts.coverageRatio(history.overallCoverageRatio) : "—"}
              {coverage ? ` · ${hCopy.charts.retention(coverage.retentionDays)}` : ""}
            </span>
          </PrefRow>
          {coverage?.trimmedByBudget && (
            <PrefRow
              warn
              label={
                <span className="inline-flex items-center gap-1.5">
                  <AlertTriangleIcon className="size-3.5 shrink-0" aria-hidden />
                  <span>{copy.monitor.budgetTrimmedNotice}</span>
                </span>
              }
            />
          )}
          <PrefRow
            label={hCopy.cloud.hubSyncLabel}
            labelFor="health-hub-sync-switch"
            hint={hCopy.cloud.hubSyncHint}
          >
            <Switch
              id="health-hub-sync-switch"
              checked={Boolean(monitor?.hubSyncEnabled)}
              disabled={busy === "hub-sync"}
              onCheckedChange={(enabled) =>
                void useMonitorStore.getState().setHubSync({ assetId: asset.id, enabled }).catch(toastError)
              }
              data-testid="health-hub-sync-switch"
            />
          </PrefRow>
        </ListGroup>

        {/* Event & Gap Timeline + Activity & Wiki Knowledge Context (P15c + P15g) */}
        <ListGroup id="health-detail-timeline" title={hCopy.timeline.title} count={events.length + gaps.length}>
          {events.length === 0 && gaps.length === 0 ? (
            <PrefRow label={hCopy.timeline.empty} />
          ) : (
            <>
              {events.map((ev) => {
                const isFocused = focusedEvent?.eventId === ev.eventId
                return (
                  <div
                    key={ev.eventId}
                    ref={isFocused ? timelineRow : undefined}
                    role="button"
                    tabIndex={0}
                    onClick={() => selectEvent(ev)}
                    onKeyDown={(e) => {
                      if (e.target === e.currentTarget && (e.key === "Enter" || e.key === " ")) {
                        e.preventDefault()
                        selectEvent(ev)
                      }
                    }}
                    data-testid={`health-timeline-event-${ev.eventId}`}
                    className={cn(
                      "px-3.5 py-2.5 transition-colors outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring",
                      isFocused ? "bg-signal-soft" : "hover:bg-card-2"
                    )}
                  >
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="flex flex-wrap items-center gap-1.5 text-[13px] font-medium text-foreground">
                        <StatusDot
                          tone={ev.severity === "critical" ? "err" : ev.severity === "warning" ? "warn" : "ok"}
                        />
                        <span>{copy.monitor.eventKindLabel[ev.kind]}</span>
                        <span className="font-mono text-xs text-fg-2">{ev.subjectId}</span>
                      </div>
                      <span className="font-mono text-xs text-muted-foreground tabular-nums">
                        {formatTime(ev.observedAt)} · {ev.source}
                      </span>
                    </div>
                    <div className="mt-0.5 text-xs text-muted-foreground">
                      {ev.summary}
                      {ev.detail ? `（${ev.detail}）` : ""}
                    </div>

                    {/* Related Activity Ops & Wiki Knowledge links when focused (P15g) */}
                    {isFocused && eventContext?.assetId === asset.id && eventContext.eventId === ev.eventId && (
                      <div
                        className="mt-2 flex flex-wrap items-center gap-2 border-t border-line-2 pt-2"
                        onClick={(e) => e.stopPropagation()}
                        data-testid="health-event-related-context"
                      >
                        <Button
                          variant="secondary"
                          size="sm"
                          data-testid="health-event-open-operations"
                          onClick={() => useUIStore.getState().setView("activity", {
                            then: () => {
                              useUIStore.getState().closeTask()
                              void useOperationStore.getState().loadFeed(asset.id, false, {
                                fromMs: eventContext.windowFromMs,
                                toMs: eventContext.windowToMs,
                              })
                            },
                          })}
                        >
                          <ActivityIcon data-icon="inline-start" />
                          {hCopy.timeline.viewOps(eventContext.operationsCount)}
                        </Button>
                        {eventContext.relatedMemories.length > 0 ? (
                          eventContext.relatedMemories.map((mem) => (
                            <Button
                              key={mem.id}
                              variant="ghost"
                              size="sm"
                              onClick={() => useUIStore.getState().openMemoryEntry(mem.id)}
                              data-testid={`health-event-wiki-link-${mem.id}`}
                            >
                              <BookOpenIcon data-icon="inline-start" />
                              {mem.title}
                            </Button>
                          ))
                        ) : (
                          <span className="text-xs text-muted-foreground">{hCopy.timeline.noRelatedWiki}</span>
                        )}
                      </div>
                    )}
                  </div>
                )
              })}
              {gaps.map((gap) => (
                <PrefRow
                  key={gap.gapId}
                  warn
                  label={`${hCopy.timeline.gapTitle} · ${gap.reason}`}
                  hint={`${formatDateTime(new Date(gap.startMs).toISOString())} — ${formatDateTime(new Date(gap.endMs).toISOString())} · 来源 ${gap.source}`}
                >
                  <span className="font-mono text-xs text-warning tabular-nums">{gap.durationSecs}s</span>
                </PrefRow>
              ))}
            </>
          )}
        </ListGroup>

        {/* P15d Read-Only Service Details (NO start/stop controls!) */}
        <ListGroup
          id="health-detail-services"
          title={sCopy.detailTitle}
          count={filteredServices.length}
          action={
            <div className="flex items-center gap-1.5">
              <ToggleGroup
                variant="segmented"
                size="segmented"
                spacing={0}
                value={[serviceFilter]}
                onValueChange={(next) => {
                  if (next[0]) setServiceFilter(next[0] as "all" | "watched" | "abnormal")
                }}
              >
                <ToggleGroupItem value="all" className="px-2">{sCopy.filterAll}</ToggleGroupItem>
                <ToggleGroupItem value="watched" className="px-2">{sCopy.filterWatched}</ToggleGroupItem>
                <ToggleGroupItem value="abnormal" className="px-2">{sCopy.filterAbnormal}</ToggleGroupItem>
              </ToggleGroup>
              <Button
                variant="ghost"
                size="sm"
                disabled={!verified || busy === "services"}
                onClick={() => void refreshServicesSsh()}
                data-testid="health-refresh-services-btn"
              >
                {busy === "services" ? <Spinner data-icon="inline-start" aria-hidden /> : <RefreshCwIcon data-icon="inline-start" />}
                {sCopy.refreshMeta}
              </Button>
            </div>
          }
        >
          <PrefRow
            label={sCopy.dockerEventsTitle}
            labelFor="health-docker-events-switch"
            hint={sCopy.dockerEventsHint}
          >
            <Switch
              id="health-docker-events-switch"
              checked={Boolean(monitor?.dockerEventsEnabled)}
              disabled={!verified || !canSync || monitor?.state !== "running" || Boolean(busy)}
              onCheckedChange={(enabled) =>
                void useMonitorStore
                  .getState()
                  .updateDockerEventsConfig({
                    assetId: asset.id,
                    enabled,
                    source: enabled ? "journald" : undefined,
                  })
                  .catch(toastError)
              }
              data-testid="health-docker-events-switch"
            />
          </PrefRow>

          {filteredServices.length === 0 ? (
            <PrefRow label={sCopy.emptyFilter} />
          ) : (
            filteredServices.map((svc) => {
              const abnormal =
                ["failed", "exited", "restarting", "dead"].includes(svc.state) ||
                svc.healthStatus === "unhealthy"
              return (
                <PrefRow
                  key={`${svc.kind}:${svc.name}:${svc.instanceId ?? ""}`}
                  warn={abnormal}
                  label={
                    <span className="inline-flex flex-wrap items-center gap-1.5" data-testid={`health-service-row-${svc.name}`}>
                      <StatusDot tone={abnormal ? "err" : svc.state === "running" || svc.state === "active" ? "ok" : "off"} />
                      <span>{svc.name}</span>
                      <Badge variant="secondary">{svc.kind}</Badge>
                      {svc.critical && <Badge variant="warning">{sCopy.criticalBadge}</Badge>}
                      {svc.healthStatus && svc.healthStatus !== "none" && (
                        <Badge variant={svc.healthStatus === "healthy" ? "success" : "warning"}>
                          {svc.healthStatus}
                        </Badge>
                      )}
                    </span>
                  }
                  hint={
                    <span className="flex flex-wrap items-center gap-x-2 gap-y-0.5 tabular-nums">
                      <span>
                        状态：{svc.state}
                        {svc.subState ? ` (${svc.subState})` : ""}
                      </span>
                      {svc.restartCount != null && <span>· 重启 {svc.restartCount} 次</span>}
                      {svc.exitReason && <span>· 退出原因：{svc.exitReason}</span>}
                      {svc.metricsAvailability === "available" && svc.memUsedBytes != null ? (
                        <span>
                          · CPU {svc.cpuPct != null ? `${svc.cpuPct.toFixed(1)}%` : "—"} · 内存{" "}
                          {formatBytes(svc.memUsedBytes)}
                        </span>
                      ) : svc.metricsAvailability !== "available" ? (
                        <span className="text-warning">· {sCopy.unavailableMetric(svc.unavailableReason)}</span>
                      ) : null}
                      <span>· 来源 {svc.source}</span>
                    </span>
                  }
                >
                  <div className="flex shrink-0 items-center gap-1.5">
                    <Button
                      variant={svc.watched ? "secondary" : "ghost"}
                      size="sm"
                      onClick={() => void toggleWatch(svc)}
                      data-testid={`health-watch-toggle-${svc.name}`}
                    >
                      {svc.watched ? <EyeOffIcon data-icon="inline-start" /> : <EyeIcon data-icon="inline-start" />}
                      {svc.watched ? sCopy.unwatch : sCopy.watch}
                    </Button>
                    <Button
                      variant="ghost"
                      size="sm"
                      disabled={!verified}
                      onClick={() => void openLogs(svc)}
                      data-testid={`health-service-logs-btn-${svc.name}`}
                    >
                      <FileTextIcon data-icon="inline-start" />
                      {sCopy.logsBtn}
                    </Button>
                  </div>
                </PrefRow>
              )
            })
          )}
          <ListNote icon={<InfoIcon aria-hidden />}>{sCopy.readonlyNote}</ListNote>
        </ListGroup>
      </div>

      {/* Bounded Redacted Service Logs Dialog (P15d) */}
      <Dialog open={Boolean(logsDialog)} onOpenChange={(o) => !o && setLogsDialog(null)}>
        <DialogContent className="sm:max-w-2xl">
          <DialogHeader>
            <DialogTitle>{logsDialog ? sCopy.logsTitle(logsDialog.svc.name) : ""}</DialogTitle>
            <DialogDescription>
              {logsDialog?.data && (
                <span className="flex flex-wrap items-center gap-2 text-xs">
                  <span>来源：{logsDialog.data.source}</span>
                  {logsDialog.data.redactedCount > 0 && (
                    <Badge variant="warning">{sCopy.logsRedacted(logsDialog.data.redactedCount)}</Badge>
                  )}
                  {logsDialog.data.truncated && <Badge variant="secondary">{sCopy.logsTruncated}</Badge>}
                </span>
              )}
            </DialogDescription>
          </DialogHeader>
          {logsDialog?.loading ? (
            <div className="flex items-center justify-center py-8 text-xs text-muted-foreground">
              <Spinner className="mr-2" aria-hidden />
              正在按需读取并脱敏日志…
            </div>
          ) : logsDialog?.data?.error ? (
            <div className="rounded-control border border-destructive/30 bg-destructive/5 px-3 py-2 text-xs text-destructive">
              读取失败：{logsDialog.data.error}
            </div>
          ) : (
            <ScrollArea className="max-h-80 rounded-control border border-line bg-card-2 p-3">
              <pre
                className="font-mono text-xs leading-relaxed whitespace-pre-wrap text-fg-2 select-text"
                data-testid="health-service-logs-output"
              >
                {logsDialog?.data?.lines.length ? logsDialog.data.lines.join("\n") : sCopy.logsEmpty}
              </pre>
            </ScrollArea>
          )}
        </DialogContent>
      </Dialog>

      <CloudLinkDialog
        open={cloudDialogOpen}
        onOpenChange={setCloudDialogOpen}
        server={asset}
        cliAssets={cliAssets}
      />
    </ScrollArea>
  )
}
