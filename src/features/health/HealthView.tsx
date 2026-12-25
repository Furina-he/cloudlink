// P15c–g 运行状况主视图（服务器自适应卡片网格、缓存优先首屏、按台增量刷新、关注服务、网站与接口、云平台去重）
import { ActivityIcon, BellIcon, BoxIcon, ChevronRightIcon, CloudIcon, GlobeIcon, RefreshCwIcon, ServerIcon, TriangleAlertIcon } from "lucide-react"
import { useEffect, useRef, useState } from "react"
import { createPortal } from "react-dom"
import { useShallow } from "zustand/react/shallow"

import type { CliAsset, ServerAsset } from "@/bindings"
import { ProviderMark } from "@/components/app/ProviderMark"
import { ListGroup, PrefRow } from "@/components/app/SettingsList"
import { StatusDot } from "@/components/app/StatusDot"
import { useToolbarSlot, useViewTitleFocus } from "@/components/app/ViewShell"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Empty, EmptyContent, EmptyDescription, EmptyMedia, EmptyTitle } from "@/components/ui/empty"
import { Spinner } from "@/components/ui/spinner"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { toast } from "@/components/ui/toast"
import { toastError } from "@/features/servers/actions"
import { copy } from "@/lib/copy"
import { cn } from "@/lib/utils"
import { useAssetStore } from "@/stores/assets"
import { useMonitorStore } from "@/stores/monitor"
import { useUIStore, type HealthTimeRange } from "@/stores/ui"
import { EndpointsSection } from "./EndpointsSection"
import { classifyMonitorState, HEALTH_RANGES, rangeWindowMs } from "./formatters"
import { HealthAlertPrefsDialog, HealthAlertsBar } from "./HealthAlertsBar"
import { HealthDetailView } from "./HealthDetailView"
import { ServerHealthCard } from "./ServerHealthCard"

export function HealthView({ focusTitle }: { focusTitle: boolean }) {
  const titleRef = useRef<HTMLHeadingElement>(null)
  useViewTitleFocus(titleRef, focusTitle)
  const selectedId = useUIStore((s) => s.selectedHealthAssetId)
  const toolbarSlot = useToolbarSlot()
  const range = useUIStore((s) => s.healthRange)
  const savedScroll = useUIStore((s) => s.healthOverviewScroll)

  const servers = useAssetStore(
    useShallow((s) =>
      s.ids
        .map((id) => s.byId[id])
        .filter((a): a is ServerAsset => a?.type === "vps")
        .sort((a, b) => a.name.localeCompare(b.name, "zh-CN", { numeric: true }))
    )
  )
  const cliAssets = useAssetStore(
    useShallow((s) =>
      s.ids
        .map((id) => s.byId[id])
        .filter((a): a is CliAsset => a?.type === "cli")
        .sort((a, b) => a.name.localeCompare(b.name, "zh-CN", { numeric: true }))
    )
  )

  const monitors = useMonitorStore((s) => s.byAssetId)
  const histories = useMonitorStore((s) => s.historyByAssetId)
  const busyByAsset = useMonitorStore((s) => s.busyByAssetId)
  const progressByAsset = useMonitorStore((s) => s.progressByAssetId)
  const alerts = useMonitorStore((s) => s.alerts)
  const alertPrefs = useMonitorStore((s) => s.alertPrefs)
  const watchedServices = useMonitorStore((s) => s.watchedServices)
  const endpoints = useMonitorStore((s) => s.endpoints)
  const cloudLinks = useMonitorStore((s) => s.cloudLinksByAssetId)

  const [refreshingAll, setRefreshingAll] = useState(false)
  const [prefsOpen, setPrefsOpen] = useState(false)
  const scrollRef = useRef<HTMLDivElement>(null)

  useEffect(() => {
    void useMonitorStore.getState().loadCloudLinks().catch(() => undefined)
  }, [cliAssets])

  // Restore scroll position when returning from server detail
  useEffect(() => {
    if (!selectedId && scrollRef.current && savedScroll > 0) {
      scrollRef.current.scrollTop = savedScroll
    }
  }, [selectedId, savedScroll])

  const selectedServer = selectedId ? servers.find((s) => s.id === selectedId) : undefined
  if (selectedServer) {
    return <HealthDetailView asset={selectedServer} />
  }

  const hCopy = copy.health

  if (servers.length === 0) {
    return (
      <div className="flex min-h-0 flex-1 items-center justify-center p-6">
        <h1 ref={titleRef} id="view-title" tabIndex={-1} className="sr-only">
          {hCopy.pageTitle}
        </h1>
        <Empty>
          <EmptyMedia variant="icon">
            <ActivityIcon />
          </EmptyMedia>
          <EmptyTitle>{hCopy.emptyTitle}</EmptyTitle>
          <EmptyDescription>{hCopy.emptyDesc}</EmptyDescription>
          <EmptyContent>
            <Button onClick={() => useUIStore.getState().setView("servers")} data-testid="health-empty-back-btn">
              <ServerIcon data-icon="inline-start" />
              {hCopy.backToResources}
            </Button>
          </EmptyContent>
        </Empty>
      </div>
    )
  }

  const refreshOne = async (srv: ServerAsset) => {
    const mon = monitors[srv.id]
    const kind = classifyMonitorState(mon)
    if (kind === "identity-mismatch") return
    try {
      if (mon?.enabled && mon.installedVersion && (kind === "running" || kind === "stale")) {
        await useMonitorStore.getState().sync({ assetId: srv.id, mode: "incremental" })
      } else if (srv.connection.verified?.ok) {
        await useMonitorStore.getState().readSshSnapshot(srv.id)
      }
    } catch {
      // Per-server failure is reflected on that server card without blocking other servers
    }
  }

  const verifyOne = async (srv: ServerAsset) => {
    const mon = monitors[srv.id]
    const kind = classifyMonitorState(mon)
    try {
      if (kind === "sync-delayed") {
        const { verified, synced } = await useMonitorStore.getState().verifyAndRecover(srv.id)
        if (verified.status.state === "running") {
          void useMonitorStore
            .getState()
            .loadHistory({
              assetId: srv.id,
              ...rangeWindowMs(range),
              includeContainers: false,
              includeServices: false,
              includeEvents: true,
            })
            .catch(() => undefined)
          toast.add({
            title: copy.monitor.toast.verifiedRecovered(srv.name, synced?.recordsApplied ?? 0),
            type: "success",
          })
        } else if (verified.status.lastError) {
          toast.add({ title: copy.monitor.error[verified.status.lastError.code], type: "warning" })
        }
      } else {
        const res = await useMonitorStore.getState().verify(srv.id)
        if (res.status.state === "running") {
          toast.add({ title: copy.monitor.toast.verified(srv.name), type: "success" })
        } else if (res.status.lastError) {
          toast.add({ title: copy.monitor.error[res.status.lastError.code], type: "warning" })
        }
      }
    } catch (e) {
      toastError(e)
    }
  }

  const refreshAllPerServer = async () => {
    setRefreshingAll(true)
    try {
      await Promise.allSettled(
        servers.filter((s) => Boolean(s.connection.verified?.ok)).map((srv) => refreshOne(srv))
      )
    } finally {
      setRefreshingAll(false)
    }
  }

  const anomalyCount = servers.reduce((acc, srv) => {
    const evs = histories[srv.id]?.events ?? []
    return acc + evs.filter((e) => e.severity === "critical" || e.severity === "warning").length
  }, 0)

  const hasData = (srv: ServerAsset) => Boolean(monitors[srv.id]?.lastSample || histories[srv.id]?.hostSeries.length)
  const sampled = servers.filter(hasData)
  const displayServers = [...sampled, ...servers.filter((s) => !hasData(s))]
  const summary = [
    { icon: ServerIcon, label: hCopy.summary.servers, count: servers.length },
    { icon: BoxIcon, label: hCopy.summary.watchedServices, count: watchedServices.length },
    { icon: GlobeIcon, label: hCopy.summary.endpoints, count: endpoints.length },
    { icon: TriangleAlertIcon, label: hCopy.summary.anomalies, count: anomalyCount, warn: anomalyCount > 0 },
  ]

  // Confirmed linked OCI instances are deduplicated into the server card; compute remaining standalone cloud items
  const linkedInstanceKeys = new Set(
    Object.values(cloudLinks).map((l) => `${l.cliAssetId}:${l.instanceId}`)
  )

  const pageTools = (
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
        data-testid="health-range-group"
      >
        {HEALTH_RANGES.map((r) => (
          <ToggleGroupItem key={r} value={r} className="px-2 text-xs">
            {hCopy.ranges[r]}
          </ToggleGroupItem>
        ))}
      </ToggleGroup>
      <Button
        variant="outline"
        size="sm"
        disabled={refreshingAll}
        onClick={() => void refreshAllPerServer()}
        data-testid="health-refresh-all-btn"
      >
        {refreshingAll ? <Spinner data-icon="inline-start" aria-hidden /> : <RefreshCwIcon data-icon="inline-start" />}
        <span className={toolbarSlot ? "max-[900px]:sr-only" : undefined}>
          {refreshingAll ? hCopy.refreshing : hCopy.refreshAll}
        </span>
      </Button>
      <Button
        variant="toolbar"
        size="icon-sm"
        aria-label={hCopy.alerts.prefsTitle}
        onClick={() => setPrefsOpen(true)}
        data-testid="health-alert-prefs-btn"
      >
        <BellIcon className="size-4" />
      </Button>
    </div>
  )

  return (
    <div ref={scrollRef} className="min-h-0 flex-1 overflow-y-auto">
      {toolbarSlot && createPortal(pageTools, toolbarSlot)}
      <div className="mx-auto max-w-4xl space-y-4 px-5 pt-5 pb-10" data-testid="health-overview">
        {toolbarSlot ? (
          <h1 ref={titleRef} id="view-title" tabIndex={-1} className="sr-only">
            {hCopy.pageTitle}
          </h1>
        ) : (
          <div className="flex flex-wrap items-center justify-between gap-2.5">
            <h1 ref={titleRef} id="view-title" tabIndex={-1} className="text-lg font-semibold outline-none">
              {hCopy.pageTitle}
            </h1>
            <div className="ml-auto">{pageTools}</div>
          </div>
        )}

        <div
          data-testid="health-kpi-card"
          className="grid grid-cols-4 divide-x divide-line-2 rounded-list border border-line bg-card"
        >
          {summary.map(({ icon: Icon, label, count, warn }) => (
            <div key={label} className="flex flex-col items-start gap-1 px-4 py-3">
              <strong
                className={cn(
                  "text-[22px] leading-none font-semibold tracking-tight tabular-nums",
                  warn ? "text-warning" : "text-foreground"
                )}
              >
                {count}
              </strong>
              <span className="inline-flex max-w-full items-center gap-1 text-[11.5px] text-muted-foreground">
                <Icon className={cn("size-3 shrink-0", warn ? "text-warning" : "text-ctl-fg")} aria-hidden />
                <span className="truncate">{label}</span>
              </span>
            </div>
          ))}
        </div>
        <HealthAlertsBar alerts={alerts} prefs={alertPrefs} />

        {/* Adaptive 2-column / 1-column Server Health Cards */}
        <section aria-label={hCopy.summary.servers}>
          {sampled.length === 0 && servers.every((s) => !monitors[s.id]?.enabled) && (
            <p className="mb-2 flex items-center gap-2 px-1 text-xs text-fg-2">
              <ActivityIcon className="size-4 shrink-0 text-signal" aria-hidden />
              {hCopy.firstReading}
            </p>
          )}
          <div
            className={sampled.length > 1 ? "grid grid-cols-[repeat(auto-fit,minmax(min(100%,365px),1fr))] gap-3" : "grid grid-cols-1 gap-3"}
            data-testid="health-server-grid"
          >
            {displayServers.map((srv) => (
              <ServerHealthCard
                key={srv.id}
                asset={srv}
                monitor={monitors[srv.id]}
                history={histories[srv.id]}
                range={range}
                cloudLink={cloudLinks[srv.id]}
                busyAction={busyByAsset[srv.id]}
                progress={progressByAsset[srv.id]}
                onOpen={() =>
                  useUIStore
                    .getState()
                    .openHealthServer(srv.id, scrollRef.current?.scrollTop ?? 0)
                }
                onRefreshOne={() => void refreshOne(srv)}
                onVerifyOne={() => void verifyOne(srv)}
              />
            ))}
          </div>
        </section>

        {/* Compact Watched Services List (P15d) */}
        <ListGroup id="health-watched-services" title={hCopy.services.sectionTitle} count={watchedServices.length}>
          {watchedServices.length === 0 ? (
            <PrefRow label={hCopy.services.noWatched} />
          ) : (
            watchedServices.map((w) => {
              const srv = servers.find((s) => s.id === w.assetId)
              if (!srv) return null
              return (
                <div
                  key={`${w.assetId}:${w.kind}:${w.name}`}
                  role="button"
                  tabIndex={0}
                  onClick={() =>
                    useUIStore
                      .getState()
                      .openHealthServer(srv.id, scrollRef.current?.scrollTop ?? 0)
                  }
                  onKeyDown={(e) => {
                    if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault()
                      useUIStore
                        .getState()
                        .openHealthServer(srv.id, scrollRef.current?.scrollTop ?? 0)
                    }
                  }}
                  className="flex items-center justify-between gap-2 px-3.5 py-2.5 transition-colors hover:bg-card-2 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
                >
                  <div className="min-w-0">
                    <div className="flex items-center gap-1.5 text-[13px] font-medium text-foreground">
                      <span>{w.name}</span>
                      <Badge variant="secondary">{w.kind}</Badge>
                    </div>
                    <div className="mt-0.5 text-xs text-muted-foreground">{srv.name}</div>
                  </div>
                  <ChevronRightIcon className="size-4 text-faint" aria-hidden />
                </div>
              )
            })
          )}
        </ListGroup>

        {/* Compact Websites & API Endpoints List (P15e) */}
        <EndpointsSection endpoints={endpoints} servers={servers} />

        {/* Compact Cloud Platform Status List (deduplicated against confirmed OCI links) */}
        {cliAssets.length > 0 && (
          <ListGroup id="health-cloud-platforms" title={hCopy.platformTitle} count={cliAssets.length}>
            {cliAssets.map((cli) => {
              const instances = (cli.cli.scope ?? []).filter((i) => i.kind === "instance" && i.selected)
              const linkedCount = instances.filter((i) => linkedInstanceKeys.has(`${cli.id}:${i.id}`)).length
              const envReady = Object.values(cli.cli.envStates ?? {}).some((e) => e?.installed && e?.authenticated)
              return (
                <PrefRow
                  key={cli.id}
                  label={
                    <span className="inline-flex items-center gap-2">
                      <ProviderMark provider={cli.cliProvider} className="size-4" />
                      <span>{cli.name}</span>
                    </span>
                  }
                  hint={
                    <span className="inline-flex flex-wrap items-center gap-1.5">
                      <StatusDot tone={envReady ? "ok" : "warn"} />
                      <span>{cli.account ?? (envReady ? hCopy.platformReady : hCopy.platformLogin)}</span>
                      {linkedCount > 0 && (
                        <>
                          <span>·</span>
                          <span className="inline-flex items-center gap-1">
                            <CloudIcon className="size-3" aria-hidden />
                            {hCopy.platformMerged(linkedCount)}
                          </span>
                        </>
                      )}
                    </span>
                  }
                >
                  <Button
                    variant="ghost"
                    size="sm"
                    onClick={() => useUIStore.getState().openAssetDetail(cli.id)}
                  >
                    {hCopy.viewResource}
                  </Button>
                </PrefRow>
              )
            })}
          </ListGroup>
        )}
      </div>

      <HealthAlertPrefsDialog open={prefsOpen} onOpenChange={setPrefsOpen} prefs={alertPrefs} />
    </div>
  )
}
