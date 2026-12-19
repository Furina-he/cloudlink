// P15c 原生 SVG 历史曲线与联动时间游标（PRD §7.3：禁止引入额外图表依赖；必须提供可读数值、键盘定位与显式采集缺口）
import { AlertTriangleIcon, XIcon } from "lucide-react"
import { useMemo, useState, type KeyboardEvent } from "react"

import type { CollectionGap, MonitorEvent, TieredHostPoint } from "@/bindings"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { copy } from "@/lib/copy"
import { formatBytes, formatDateTime, formatTime } from "@/lib/format"
import { cn } from "@/lib/utils"
import type { HealthFocusedEvent } from "@/stores/ui"
import { formatRate } from "./formatters"

interface PlotSegment {
  points: string
}

interface GapLine {
  x1: number
  y1: number
  x2: number
  y2: number
}

function buildMetricGeometry(
  series: TieredHostPoint[],
  gaps: CollectionGap[],
  valueOf: (p: TieredHostPoint) => number | null,
  fromMs: number,
  toMs: number,
  width: number,
  height: number,
  padX: number,
  padY: number,
  maxValue: number
): {
  segments: PlotSegment[]
  gapLines: GapLine[]
  gapRects: { x: number; w: number; id: string }[]
  coords: { x: number; y: number; val: number; idx: number }[]
} {
  const span = Math.max(1, toMs - fromMs)
  const plotW = width - padX * 2
  const plotH = height - padY * 2
  const xOf = (ms: number) => +(padX + Math.max(0, Math.min(1, (ms - fromMs) / span)) * plotW).toFixed(1)
  const yOf = (val: number) => +(height - padY - (Math.max(0, Math.min(maxValue, val)) / maxValue) * plotH).toFixed(1)

  const gapRects = gaps
    .filter((g) => g.endMs >= fromMs && g.startMs <= toMs)
    .map((g) => {
      const x1 = xOf(Math.max(g.startMs, fromMs))
      const x2 = xOf(Math.min(g.endMs, toMs))
      return { x: x1, w: Math.max(4, +(x2 - x1).toFixed(1)), id: g.gapId }
    })

  const segments: PlotSegment[] = []
  const gapLines: GapLine[] = []
  const coords: { x: number; y: number; val: number; idx: number }[] = []

  let current: string[] = []
  let prev: { ms: number; x: number; y: number } | null = null

  for (let i = 0; i < series.length; i += 1) {
    const p = series[i]
    const val = valueOf(p)
    if (val == null || !Number.isFinite(val)) {
      if (current.length > 0) {
        segments.push({ points: current.join(" ") })
        current = []
      }
      continue
    }
    const x = xOf(p.bucketStartMs)
    const y = yOf(val)
    coords.push({ x, y, val, idx: i })

    // 显式判断两点间是否存在已知采样缺口或跨桶断档（绝不连实线补零）
    const expectedStepMs = p.layer === "raw" ? 90_000 : p.layer === "1m" ? 180_000 : 900_000
    const crossedGap =
      prev !== null &&
      (p.bucketStartMs - prev.ms > expectedStepMs ||
        gaps.some((g) => g.startMs >= prev!.ms && g.startMs <= p.bucketStartMs))

    if (crossedGap && prev !== null) {
      if (current.length > 0) {
        segments.push({ points: current.join(" ") })
        current = []
      }
      gapLines.push({ x1: prev.x, y1: prev.y, x2: x, y2: y })
    }
    current.push(`${x},${y}`)
    prev = { ms: p.bucketEndMs || p.bucketStartMs, x, y }
  }
  if (current.length > 0) {
    segments.push({ points: current.join(" ") })
  }

  return { segments, gapLines, gapRects, coords }
}

/** 服务器卡片上的紧凑 CPU 迷你曲线（44px 高，保留采样断档虚线与异常峰值标记） */
export function MiniSparklineSvg({
  series,
  gaps,
  fromMs,
  toMs,
  label,
}: {
  series: TieredHostPoint[]
  gaps: CollectionGap[]
  fromMs: number
  toMs: number
  label: string
}) {
  const geom = useMemo(
    () => buildMetricGeometry(series, gaps, (p) => p.cpuAvgPct ?? null, fromMs, toMs, 240, 44, 4, 5, 100),
    [series, gaps, fromMs, toMs]
  )

  if (geom.coords.length === 0) {
    return (
      <svg viewBox="0 0 240 44" className="block h-11 w-full" role="img" aria-label={label}>
        <line
          x1="4"
          y1="22"
          x2="236"
          y2="22"
          className="stroke-faint"
          strokeWidth="1.25"
          strokeDasharray="3 3"
        />
      </svg>
    )
  }

  const peak = geom.coords.reduce((best, cur) => (cur.val > best.val ? cur : best), geom.coords[0])

  return (
    <svg viewBox="0 0 240 44" className="block h-11 w-full" role="img" aria-label={label}>
      {geom.gapRects.map((r) => (
        <rect key={r.id} x={r.x} y={2} width={r.w} height={40} className="fill-warning/10" rx={2} />
      ))}
      {geom.gapLines.map((g, i) => (
        <line
          key={i}
          x1={g.x1}
          y1={g.y1}
          x2={g.x2}
          y2={g.y2}
          className="stroke-faint"
          strokeWidth="1.25"
          strokeDasharray="3 3"
        />
      ))}
      {geom.segments.map((seg, i) => (
        <polyline
          key={i}
          points={seg.points}
          fill="none"
          className="stroke-signal"
          strokeWidth="1.75"
          strokeLinecap="round"
          strokeLinejoin="round"
        />
      ))}
      {peak.val >= 80 && <circle cx={peak.x} cy={peak.y} r="3" className="fill-destructive" />}
    </svg>
  )
}

function closestPointIndex(series: TieredHostPoint[], targetMs: number): number {
  if (series.length === 0) return 0
  let bestIdx = 0
  let bestDiff = Math.abs(series[0].bucketStartMs - targetMs)
  for (let i = 1; i < series.length; i += 1) {
    const diff = Math.abs(series[i].bucketStartMs - targetMs)
    if (diff < bestDiff) {
      bestDiff = diff
      bestIdx = i
    }
  }
  return bestIdx
}

function MetricTrackSvg({
  title,
  unit,
  series,
  gaps,
  events,
  valueOf,
  fromMs,
  toMs,
  maxValue,
  cursorIdx,
  onSelectIndex,
  onSelectEvent,
  focusedEventId,
}: {
  title: string
  unit: string
  series: TieredHostPoint[]
  gaps: CollectionGap[]
  events: MonitorEvent[]
  valueOf: (p: TieredHostPoint) => number | null
  fromMs: number
  toMs: number
  maxValue: number
  cursorIdx: number
  onSelectIndex: (idx: number) => void
  onSelectEvent: (ev: MonitorEvent) => void
  focusedEventId?: string
}) {
  const width = 680
  const height = 112
  const padX = 8
  const padY = 10
  const geom = useMemo(
    () => buildMetricGeometry(series, gaps, valueOf, fromMs, toMs, width, height, padX, padY, maxValue),
    [series, gaps, valueOf, fromMs, toMs, maxValue]
  )
  const span = Math.max(1, toMs - fromMs)
  const xOf = (ms: number) => +(padX + Math.max(0, Math.min(1, (ms - fromMs) / span)) * (width - padX * 2)).toFixed(1)

  const activePoint = series[cursorIdx]
  const activeVal = activePoint ? valueOf(activePoint) : null
  const activeCoord = geom.coords.find((c) => c.idx === cursorIdx)

  return (
    <div className="rounded-tile border border-line-2 bg-card-2 p-3">
      <div className="mb-1.5 flex items-center justify-between gap-2">
        <span className="text-[13px] font-medium text-foreground">{title}</span>
        <span className="font-mono text-xs text-fg-2 tabular-nums">
          {activeVal != null ? `${activeVal.toFixed(1)}${unit}` : "—"}
        </span>
      </div>
      <svg
        viewBox={`0 0 ${width} ${height}`}
        className="block h-28 w-full"
        role="img"
        aria-label={`${title} 趋势曲线`}
      >
        {/* Reference hairlines */}
        {[0.25, 0.5, 0.75].map((ratio) => {
          const y = +(height - padY - ratio * (height - padY * 2)).toFixed(1)
          return <line key={ratio} x1={padX} y1={y} x2={width - padX} y2={y} className="stroke-line-2" strokeWidth="1" />
        })}
        {/* Explicit collection gaps */}
        {geom.gapRects.map((r) => (
          <rect key={r.id} x={r.x} y={padY} width={r.w} height={height - padY * 2} className="fill-warning/10" rx={2} />
        ))}
        {geom.gapLines.map((g, i) => (
          <line
            key={i}
            x1={g.x1}
            y1={g.y1}
            x2={g.x2}
            y2={g.y2}
            className="stroke-faint"
            strokeWidth="1.5"
            strokeDasharray="4 3"
          />
        ))}
        {/* Data segments */}
        {geom.segments.map((seg, i) => (
          <polyline
            key={i}
            points={seg.points}
            fill="none"
            className="stroke-signal"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
          />
        ))}
        {/* Event vertical pins */}
        {events.map((ev) => {
          const x = xOf(ev.observedAtMs)
          const isFocused = ev.eventId === focusedEventId
          return (
            <g
              key={ev.eventId}
              className="cursor-pointer"
              onClick={() => onSelectEvent(ev)}
            >
              <line
                x1={x}
                y1={padY}
                x2={x}
                y2={height - padY}
                className={cn(
                  ev.severity === "critical" ? "stroke-destructive" : "stroke-warning",
                  isFocused ? "opacity-100" : "opacity-55"
                )}
                strokeWidth={isFocused ? 2 : 1}
                strokeDasharray={isFocused ? undefined : "2 2"}
              />
              <circle
                cx={x}
                cy={padY + 4}
                r={isFocused ? 4.5 : 3}
                className={ev.severity === "critical" ? "fill-destructive" : "fill-warning"}
              />
            </g>
          )
        })}
        {/* Active keyboard/click cursor */}
        {activeCoord && (
          <>
            <line
              x1={activeCoord.x}
              y1={padY}
              x2={activeCoord.x}
              y2={height - padY}
              className="stroke-foreground/35"
              strokeWidth="1"
            />
            <circle cx={activeCoord.x} cy={activeCoord.y} r="4" className="fill-signal stroke-card" strokeWidth="1.5" />
          </>
        )}
        {/* Click targets per sample */}
        {geom.coords.map((c) => (
          <circle
            key={c.idx}
            cx={c.x}
            cy={c.y}
            r="7"
            fill="transparent"
            className="cursor-pointer"
            onClick={() => onSelectIndex(c.idx)}
          />
        ))}
      </svg>
    </div>
  )
}

/** 服务器只读详情中的联动多指标历史曲线（CPU + 内存 + 键盘逐点读数 + 事件定位 + 缺口标注） */
export function LinkedHealthCharts({
  series,
  gaps,
  events,
  fromMs,
  toMs,
  focusedEvent,
  onSelectEvent,
  onClearFocus,
}: {
  series: TieredHostPoint[]
  gaps: CollectionGap[]
  events: MonitorEvent[]
  fromMs: number
  toMs: number
  focusedEvent: HealthFocusedEvent | null
  onSelectEvent: (ev: MonitorEvent) => void
  onClearFocus: () => void
}) {
  const focusKey = focusedEvent ? `${focusedEvent.eventId}:${focusedEvent.observedAtMs}` : "none"
  const [manualCursor, setManualCursor] = useState<{ key: string; idx: number } | null>(null)

  const defaultIdx =
    series.length === 0
      ? 0
      : focusedEvent
        ? closestPointIndex(series, focusedEvent.observedAtMs)
        : series.length - 1
  const rawIdx = manualCursor?.key === focusKey ? manualCursor.idx : defaultIdx
  const safeIdx = series.length > 0 ? Math.max(0, Math.min(rawIdx, series.length - 1)) : 0
  const current = series[safeIdx]
  const focusedMeta = focusedEvent ? events.find((e) => e.eventId === focusedEvent.eventId) : undefined

  const selectIndex = (idx: number) => {
    setManualCursor({ key: focusKey, idx })
  }

  const handleKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (series.length === 0) return
    if (e.key === "ArrowLeft") {
      e.preventDefault()
      selectIndex(Math.max(0, safeIdx - 1))
    } else if (e.key === "ArrowRight") {
      e.preventDefault()
      selectIndex(Math.min(series.length - 1, safeIdx + 1))
    } else if (e.key === "Home") {
      e.preventDefault()
      selectIndex(0)
    } else if (e.key === "End") {
      e.preventDefault()
      selectIndex(series.length - 1)
    }
  }

  const c = copy.health.charts

  return (
    <section className="rounded-list border border-line bg-card p-3.5" data-testid="health-linked-charts">
      <div className="mb-2.5 flex flex-wrap items-center justify-between gap-2">
        <div>
          <h3 className="text-[13px] font-semibold text-foreground">{c.title}</h3>
          <p className="text-xs text-muted-foreground">{c.keyboardHint}</p>
        </div>
        <div className="flex flex-wrap items-center gap-1.5">
          {gaps.length > 0 && (
            <Badge variant="warning" className="gap-1">
              <AlertTriangleIcon className="size-3" aria-hidden />
              {c.gapNotice(gaps.length)}
            </Badge>
          )}
          {focusedMeta && (
            <Badge variant="secondary" className="gap-1" data-testid="health-located-event-badge">
              <span>
                {c.locatedEvent(copy.monitor.eventKindLabel[focusedMeta.kind], formatTime(focusedMeta.observedAt))}
              </span>
              <Button
                variant="ghost"
                size="icon-xs"
                aria-label={c.clearLocate}
                onClick={onClearFocus}
              >
                <XIcon className="size-3" />
              </Button>
            </Badge>
          )}
        </div>
      </div>

      {series.length === 0 ? (
        <div className="rounded-tile border border-dashed border-line bg-card-2 px-4 py-6 text-center text-xs text-muted-foreground">
          {c.noData}
        </div>
      ) : (
        <div
          tabIndex={0}
          role="region"
          aria-label={c.title}
          onKeyDown={handleKeyDown}
          className="space-y-2.5 rounded-tile outline-none focus-visible:ring-2 focus-visible:ring-ring"
          data-testid="health-chart-scrub-region"
        >
          {/* Readable numeric readout bar (keyboard & screen-reader accessible, never hover-only) */}
          {current && (
            <div
              className="flex flex-wrap items-center justify-between gap-2 rounded-control border border-line-2 bg-card-2 px-2.5 py-1.5 text-xs tabular-nums"
              data-testid="health-chart-readout"
            >
              <div className="flex flex-wrap items-center gap-2 text-fg-2">
                <span className="font-mono font-medium text-foreground">
                  {formatDateTime(new Date(current.bucketStartMs).toISOString())}
                </span>
                <span>·</span>
                <span>
                  {current.layer === "raw"
                    ? c.layerRaw
                    : current.layer === "1m"
                      ? c.layer1m
                      : c.layer5m}
                </span>
                <span>·</span>
                <span>{c.coverageRatio(current.coverageRatio)}</span>
              </div>
              <div className="flex flex-wrap items-center gap-3 font-mono text-fg-2">
                <span>
                  CPU {current.cpuAvgPct != null ? `${current.cpuAvgPct.toFixed(1)}%` : "—"}
                  {current.cpuMaxPct != null && current.layer !== "raw" ? ` (峰值 ${current.cpuMaxPct.toFixed(1)}%)` : ""}
                </span>
                <span>
                  内存 {formatBytes(current.memUsedAvgBytes)} / {formatBytes(current.memTotalBytes)}
                </span>
                <span>负载 {current.load1mAvg.toFixed(2)}</span>
                <span>
                  ↓ {formatRate(current.netRxAvgBps)} · ↑ {formatRate(current.netTxAvgBps)}
                </span>
              </div>
            </div>
          )}

          <MetricTrackSvg
            title={c.cpuTitle}
            unit="%"
            series={series}
            gaps={gaps}
            events={events}
            valueOf={(p) => p.cpuAvgPct ?? null}
            fromMs={fromMs}
            toMs={toMs}
            maxValue={100}
            cursorIdx={safeIdx}
            onSelectIndex={selectIndex}
            onSelectEvent={onSelectEvent}
            focusedEventId={focusedEvent?.eventId}
          />

          <MetricTrackSvg
            title={c.memTitle}
            unit="%"
            series={series}
            gaps={gaps}
            events={events}
            valueOf={(p) =>
              p.memTotalBytes > 0 ? Math.min(100, (p.memUsedAvgBytes / p.memTotalBytes) * 100) : null
            }
            fromMs={fromMs}
            toMs={toMs}
            maxValue={100}
            cursorIdx={safeIdx}
            onSelectIndex={selectIndex}
            onSelectEvent={onSelectEvent}
            focusedEventId={focusedEvent?.eventId}
          />
        </div>
      )}
    </section>
  )
}
