import { CircleXIcon, CopyIcon } from "lucide-react"
import { useEffect, useMemo, useRef, useState } from "react"

import type { Operation } from "@/bindings"
import { InvocationAvatar, invocationChannel, invocationName } from "@/components/app/InvocationAvatar"
import { StatusDot } from "@/components/app/StatusDot"
import { useScrollRestore, useViewTitleFocus } from "@/components/app/ViewShell"
import { Alert, AlertAction, AlertDescription, AlertTitle } from "@/components/ui/alert"
import { Button } from "@/components/ui/button"
import { ScrollArea } from "@/components/ui/scroll-area"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { toast } from "@/components/ui/toast"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip"
import { useDelayedFlag } from "@/hooks/use-delayed-flag"
import { copy, ipcErrorText } from "@/lib/copy"
import { dayKey, formatDateTime, formatDay, formatRelative } from "@/lib/format"
import { operationRiskReason, operationStatus } from "@/lib/operation-status"
import { cn } from "@/lib/utils"
import { useAssetStore } from "@/stores/assets"
import { useOperationStore } from "@/stores/operations"
import { useUIStore } from "@/stores/ui"
import { MemorySection } from "./MemorySection"
import { TaskDetailView } from "./TaskDetailView"
import { TasksSection } from "./TasksSection"

type Filter = "all" | "denied" | "allowed"

/** 一条操作记录（DESIGN.md Feed Row）：头像 → 命令 → 资源 → 结果 → 时间，列宽固定 */
function FeedRow({ op }: { op: Operation }) {
  const name = useAssetStore((s) => {
    const a = s.byId[op.assetId]
    return a ? a.name : copy.feed.deletedAsset
  })
  const denied = op.decision === "denied"
  const status = operationStatus(op)
  const riskReason = operationRiskReason(op)
  const copyCommand = () =>
    void navigator.clipboard
      .writeText(op.command)
      .then(() => toast.add({ title: copy.common.copiedValue(op.command) }))
      .catch(() => undefined)
  return (
    <div role="listitem" className="group/feed flex min-h-11 items-center gap-3 px-3.5 py-2">
      <InvocationAvatar caller={op.caller} channel={op.source} />
      <div className="flex min-w-0 flex-1 flex-col gap-0.5">
        <div className="flex min-w-0 items-center gap-1">
          <code className="truncate font-mono text-xs select-text" title={op.command}>
            {op.command}
          </code>
          <Button
            variant="ghost"
            size="icon-xs"
            className="shrink-0 opacity-0 group-hover/feed:opacity-100 focus-visible:opacity-100"
            aria-label={copy.feed.copyCommand}
            onClick={copyCommand}
          >
            <CopyIcon />
          </Button>
        </div>
        <span className="truncate text-xs text-muted-foreground">
          {copy.execution.callerAndChannel(invocationName(op.caller), invocationChannel(op.source))}
        </span>
      </div>
      <span className="w-24 shrink-0 truncate text-xs text-muted-foreground">{name}</span>
      <span className="flex w-40 shrink-0 items-center text-xs">
        {denied ? (
          <Tooltip>
            <TooltipTrigger
              render={
                <span
                  tabIndex={0}
                  className={cn(
                    "flex min-w-0 items-center rounded-sm outline-none focus-visible:ring-2 focus-visible:ring-ring",
                    status.tone === "err" ? "text-destructive" : "text-fg-2"
                  )}
                />
              }
            >
              <StatusDot tone={status.tone} />
              <span className="truncate">
                {status.text}
                {op.reasonId && ` · ${copy.feed.reasonShort(op.reasonId)}`}
              </span>
            </TooltipTrigger>
            {op.reasonId && <TooltipContent>{copy.guardReason[op.reasonId]}</TooltipContent>}
          </Tooltip>
        ) : riskReason || op.decision === "asked" ? (
          <Tooltip>
            <TooltipTrigger
              render={
                <span
                  tabIndex={0}
                  className={cn(
                    "flex min-w-0 items-center rounded-sm outline-none focus-visible:ring-2 focus-visible:ring-ring",
                    status.tone === "err" ? "text-destructive" : "text-fg-2"
                  )}
                />
              }
            >
              <StatusDot tone={status.tone === "off" ? "warn" : status.tone} />
              <span className="truncate">
                {status.text}
                {riskReason && <span className="text-warning">{` · ${copy.feed.reasonShort(riskReason)}`}</span>}
              </span>
            </TooltipTrigger>
            <TooltipContent>
              {[
                op.decision === "asked" ? copy.feed.askedHint : null,
                riskReason ? copy.guardReason[riskReason] : null,
                op.reasonId && op.reasonId !== riskReason ? copy.guardReason[op.reasonId] : null,
              ]
                .filter(Boolean)
                .join(" · ")}
            </TooltipContent>
          </Tooltip>
        ) : (
          <span className="flex min-w-0 items-center text-fg-2">
            <StatusDot tone={status.tone} />
            <span className="truncate" title={status.text}>
              {status.text}
            </span>
          </span>
        )}
      </span>
      <time dateTime={op.at} className="w-16 shrink-0 text-right text-xs text-muted-foreground tabular-nums">
        {formatRelative(op.at)}
      </time>
    </div>
  )
}

function dayTitle(iso: string) {
  const key = dayKey(iso)
  const today = new Date()
  if (key === dayKey(today.toISOString())) return copy.activityView.today
  today.setDate(today.getDate() - 1)
  if (key === dayKey(today.toISOString())) return copy.activityView.yesterday
  return formatDay(iso)
}

const ALL = "__all__"

/** 操作记录：分段筛选「全部 / 已拦截 / 已允许」，可按资源过滤；按天分组 */
function OperationLog() {
  const feed = useOperationStore((s) => s.feed)
  const status = useOperationStore((s) => s.feedStatus)
  const error = useOperationStore((s) => s.feedError)
  const hasMore = useOperationStore((s) => s.feedHasMore)
  const assetId = useOperationStore((s) => s.feedAssetId)
  const feedWindow = useOperationStore((s) => s.feedWindow)
  const log = useRef<HTMLElement>(null)
  useEffect(() => {
    if (feedWindow) log.current?.scrollIntoView({ block: "start" })
  }, [feedWindow])
  const ids = useAssetStore((s) => s.ids)
  const byId = useAssetStore((s) => s.byId)
  const assets = useMemo(() => ids.map((id) => byId[id]).filter(Boolean), [ids, byId])
  const nameOf = (id: string) => (byId[id] ? byId[id].name : copy.feed.deletedAsset)
  const [filter, setFilter] = useState<Filter>("all")
  const firstLoad = (status === "idle" || status === "loading") && feed.length === 0
  const showSkeleton = useDelayedFlag(firstLoad)

  useEffect(() => {
    if (useOperationStore.getState().feedStatus === "idle") void useOperationStore.getState().loadFeed(null)
  }, [])

  const shown = useMemo(() => feed.filter((o) => filter === "all" || o.decision === filter), [feed, filter])
  const days = useMemo(() => {
    const map = new Map<string, Operation[]>()
    for (const o of shown) map.set(dayKey(o.at), [...(map.get(dayKey(o.at)) ?? []), o])
    return [...map.values()]
  }, [shown])
  const filtered = filter !== "all" || assetId !== null
  const clear = () => {
    setFilter("all")
    void useOperationStore.getState().loadFeed(null)
  }

  const controls = (
    <>
      <Select
        value={assetId ?? ALL}
        onValueChange={(v) => void useOperationStore.getState().loadFeed(v === ALL ? null : (v as string))}
      >
        <SelectTrigger size="sm" aria-label={copy.feed.assetFilter} className="h-7 w-36">
          <SelectValue>{(v: string) => (v === ALL ? copy.feed.allAssets : nameOf(v))}</SelectValue>
        </SelectTrigger>
        <SelectContent>
          <SelectItem value={ALL}>{copy.feed.allAssets}</SelectItem>
          {assets.map((a) => (
            <SelectItem key={a.id} value={a.id}>
              {a.name}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
      <ToggleGroup
        aria-label={copy.feed.filterLabel}
        variant="segmented"
        size="segmented"
        spacing={0}
        value={[filter]}
        onValueChange={(next) => next[0] && setFilter(next[0] as Filter)}
      >
        {(["all", "denied", "allowed"] as const).map((f) => (
          <ToggleGroupItem key={f} value={f} className="px-2.5">
            {copy.feed.filter[f]}
          </ToggleGroupItem>
        ))}
      </ToggleGroup>
    </>
  )

  return (
    <section ref={log} aria-labelledby="feed-log" className="flex flex-col gap-2">
      <div className="flex min-h-7 flex-wrap items-center gap-2 px-1">
        <h3 id="feed-log" className="text-[13px] font-semibold">
          {copy.feed.log}
        </h3>
        <span className="ml-auto flex items-center gap-2">{controls}</span>
      </div>
      {feedWindow && (
        <div className="flex flex-wrap items-center gap-2 px-1 text-xs text-muted-foreground" data-testid="feed-event-window">
          <span className="tabular-nums">
            {formatDateTime(new Date(feedWindow.fromMs).toISOString())} — {formatDateTime(new Date(feedWindow.toMs).toISOString())}
          </span>
          <Button size="xs" variant="ghost" onClick={clear}>{copy.feed.clearFilter}</Button>
        </div>
      )}
      {error && (
        <Alert variant="destructive">
          <CircleXIcon />
          <AlertTitle>{copy.shell.loadFailed}</AlertTitle>
          <AlertDescription>{ipcErrorText(error.id, error.params)}</AlertDescription>
          <AlertAction>
            <Button size="sm" variant="outline" onClick={() => void useOperationStore.getState().loadFeed(assetId, false, feedWindow)}>
              {copy.common.retry}
            </Button>
          </AlertAction>
        </Alert>
      )}
      {firstLoad ? (
        showSkeleton && (
          <div className="flex flex-col gap-2" aria-busy="true" aria-label={copy.feed.loading}>
            <Skeleton className="h-11 rounded-list" />
            <Skeleton className="h-11 rounded-list" />
          </div>
        )
      ) : shown.length === 0 ? (
        !error && (
          <div className="flex flex-col items-start gap-2 rounded-list border border-line bg-card px-3.5 py-3 text-[13px] text-muted-foreground">
            {filtered ? copy.feed.noMatch : copy.feed.empty}
            {filtered && !feedWindow && (
              <Button variant="outline" size="sm" onClick={clear}>
                {copy.feed.clearFilter}
              </Button>
            )}
          </div>
        )
      ) : (
        days.map((list) => {
          const key = dayKey(list[0].at)
          return (
            <div key={key} className="flex flex-col gap-1.5">
              <h4 id={`feed-day-${key}`} className="px-1 pt-1 text-xs text-muted-foreground">
                {dayTitle(list[0].at)}
              </h4>
              <div
                role="list"
                aria-labelledby={`feed-day-${key}`}
                className="divide-y divide-line-2 overflow-hidden rounded-list border border-line bg-card"
              >
                {list.map((op) => (
                  <FeedRow key={op.id} op={op} />
                ))}
              </div>
            </div>
          )
        })
      )}
      {hasMore && (
        <div>
          <Button
            variant="outline"
            size="sm"
            disabled={status === "loading"}
            onClick={() => void useOperationStore.getState().loadFeed(assetId, true)}
          >
            {status === "loading" && <Spinner data-icon="inline-start" aria-hidden />}
            {copy.feed.loadMore}
          </Button>
        </div>
      )}
      <p className="px-1 pt-1 text-xs text-muted-foreground">{copy.feed.scopeNote}</p>
    </section>
  )
}

/** 动态视图（PRD 6.7、P11c）：进行中任务（可选）、操作记录、共享记忆（含旧待核对笔记入口）。应用活动日志在设置 → 数据 */
export function ActivityView({ focusTitle }: { focusTitle: boolean }) {
  const rootRef = useRef<HTMLDivElement>(null)
  const titleRef = useRef<HTMLHeadingElement>(null)
  const selectedTaskId = useUIStore((s) => s.selectedTaskId)
  useViewTitleFocus(titleRef, focusTitle && !selectedTaskId)
  useScrollRestore("activity", () => rootRef.current?.querySelector<HTMLElement>("[data-slot=scroll-area-viewport]"), !selectedTaskId)
  if (selectedTaskId) {
    return <TaskDetailView taskId={selectedTaskId} />
  }
  return (
    <ScrollArea ref={rootRef} className="min-h-0 flex-1">
      <div className="mx-auto flex w-full max-w-190 flex-col gap-5 px-5 pt-5 pb-10">
        <h1 ref={titleRef} id="view-title" tabIndex={-1} className="sr-only">
          {copy.nav.activity}
        </h1>
        <TasksSection />
        <OperationLog />
        <MemorySection />
      </div>
    </ScrollArea>
  )
}
