import {
  FolderGit2Icon,
  Maximize2Icon,
  MinusIcon,
  NetworkIcon,
  PlusIcon,
  SearchIcon,
  ServerIcon,
  XIcon,
} from "lucide-react"
import { useCallback, useEffect, useMemo, useRef, useState } from "react"

import type { CliProvider, MemoryGraphNode, MemoryNodeKind } from "@/bindings"
import { ProviderMark } from "@/components/app/ProviderMark"
import { Button } from "@/components/ui/button"
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip"
import { MemoryEditorDialog } from "@/features/activity/MemoryEditorDialog"
import { copy } from "@/lib/copy"
import { cn } from "@/lib/utils"
import { useMemoryStore } from "@/stores/memory"
import { useUIStore } from "@/stores/ui"
import {
  buildClusterView,
  CLUSTER_SCALE_THRESHOLD,
  computeFitTransform,
  findDirectionalNode,
  formatEdgeCanvasLabel,
  measureEdgeLabelWidth,
  zoomAroundPoint,
  type ClusterNode,
} from "./layout"

function kindLegendDot(kind: MemoryNodeKind) {
  if (kind === "project") {
    return <span className="inline-block size-2.5 shrink-0 rounded-full bg-signal" aria-hidden />
  }
  if (kind === "asset") {
    return (
      <span
        className="inline-block size-2.5 shrink-0 rounded-full border-[1.5px] border-ctl-fg bg-card"
        aria-hidden
      />
    )
  }
  return (
    <span
      className="inline-block size-2 shrink-0 rotate-45 rounded-[1.5px] border-[1.5px] border-ctl-fg bg-card"
      aria-hidden
    />
  )
}

function NodeShape({ node }: { node: ClusterNode }) {
  if (node.kind === "cluster") {
    return (
      <span className="mg-shape-cluster">
        <strong>{node.count}</strong>
        <span>{copy.memory.graph.clusterLabel}</span>
      </span>
    )
  }
  if (node.kind === "project") {
    return (
      <span className="mg-shape-project">
        <FolderGit2Icon className="size-5" aria-hidden />
      </span>
    )
  }
  if (node.kind === "asset") {
    return (
      <span className="mg-shape-asset">
        {node.assetType === "cli" && node.provider ? (
          <ProviderMark provider={node.provider as CliProvider} className="size-4.5" />
        ) : (
          <ServerIcon className="size-4" aria-hidden />
        )}
      </span>
    )
  }
  return (
    <span className="mg-shape-memory-wrap">
      <span className="mg-shape-memory" />
    </span>
  )
}

/** P14 全画布记忆图谱（PRD §6.7.1、DESIGN.md）：平移、围绕指针缩放、项目聚合、键盘搜索与一跳高亮 */
export function MemoryGraphCanvas({ focusTitle }: { focusTitle: boolean }) {
  const titleRef = useRef<HTMLHeadingElement>(null)
  const stageRef = useRef<HTMLDivElement>(null)
  const searchInputRef = useRef<HTMLInputElement>(null)
  const dragRef = useRef<{
    pointerId: number
    startX: number
    startY: number
    origTx: number
    origTy: number
    moved: boolean
  } | null>(null)

  const graph = useMemoryStore((s) => s.graph)
  const layoutNodes = useMemoryStore((s) => s.layoutNodes)
  const graphFocus = useMemoryStore((s) => s.graphFocus)
  const graphStatus = useMemoryStore((s) => s.graphStatus)
  const entries = useMemoryStore((s) => s.entries)
  const sideNav = useUIStore((s) => s.navPosition === "side")
  const viewport = useUIStore((s) => s.memoryViewport)
  const query = useUIStore((s) => s.memorySearch)
  const focusKey = useUIStore((s) => s.memoryFocusKey)
  const localFocus = useUIStore((s) => s.memoryLocalFocus)
  const searchFocusSeq = useUIStore((s) => s.memorySearchFocusSeq)
  const restorePending = useUIStore((s) => s.memoryRestorePending)

  const [stageSize, setStageSize] = useState({ w: 0, h: 0 })
  const [panning, setPanning] = useState(false)
  const [hoverKey, setHoverKey] = useState<string | null>(null)
  const [searchOpen, setSearchOpen] = useState(false)
  const [searchIdx, setSearchIdx] = useState(0)
  const [createOpen, setCreateOpen] = useState(false)

  // 切换视图时聚焦标题（PRD §6.12）；从详情返回图谱时不抢节点焦点（只读初始状态，不订阅 consume 后变回 false）
  useEffect(() => {
    if (focusTitle && !useUIStore.getState().memoryRestorePending) {
      titleRef.current?.focus({ preventScroll: true })
    }
  }, [focusTitle])

  // Ctrl+F / `/` 聚焦图谱搜索框
  const lastSearchSeqRef = useRef(searchFocusSeq)
  useEffect(() => {
    if (searchFocusSeq !== lastSearchSeqRef.current) {
      lastSearchSeqRef.current = searchFocusSeq
      searchInputRef.current?.focus({ preventScroll: true })
      searchInputRef.current?.select()
    }
  }, [searchFocusSeq])

  const emptyGraph = graph?.nodes.length === 0

  // 监测画布尺寸
  useEffect(() => {
    const el = stageRef.current
    if (!el) return
    const update = () => {
      const rect = el.getBoundingClientRect()
      setStageSize((prev) =>
        prev.w === Math.round(rect.width) && prev.h === Math.round(rect.height)
          ? prev
          : { w: Math.round(rect.width), h: Math.round(rect.height) }
      )
    }
    update()
    const observer = new ResizeObserver(update)
    observer.observe(el)
    return () => observer.disconnect()
  }, [emptyGraph])

  // 根据 localFocus 拉取对应图谱快照
  useEffect(() => {
    void useMemoryStore.getState().loadGraph(localFocus)
  }, [localFocus])

  const localCenterKey = localFocus ? `${localFocus.kind}:${localFocus.id}` : null
  const focusMatches = graphFocus?.kind === localFocus?.kind && graphFocus?.id === localFocus?.id
  const rawNodes = useMemo(() => graph?.nodes ?? [], [graph])
  const rawEdges = useMemo(() => graph?.edges ?? [], [graph])

  const clusterCandidate = useMemo(
    () =>
      buildClusterView(layoutNodes, rawEdges, (a, m) =>
        copy.memory.graph.clusterSubtitle(a, m)
      ),
    [layoutNodes, rawEdges]
  )

  const clusterThreshold = stageSize.w > 0 && stageSize.w < 640 ? 0.58 : CLUSTER_SCALE_THRESHOLD
  const clustered =
    !localFocus && viewport.scale < clusterThreshold && clusterCandidate.hasClusters

  const displayNodes: ClusterNode[] = useMemo(() => {
    if (clustered) return clusterCandidate.nodes
    return layoutNodes.map((n) => ({
      key: n.key,
      kind: n.kind,
      id: n.id,
      title: n.title,
      subtitle: n.subtitle,
      assetType: n.assetType,
      provider: n.provider,
      memoryKind: n.memoryKind,
      memoryStatus: n.memoryStatus,
      recent: n.recent,
      x: n.x,
      y: n.y,
    }))
  }, [clustered, clusterCandidate.nodes, layoutNodes])

  const displayNodeMap = useMemo(
    () => new Map(displayNodes.map((n) => [n.key, n])),
    [displayNodes]
  )

  const displayEdges = useMemo(() => {
    if (clustered) return clusterCandidate.edges
    return rawEdges.map((e) => {
      const rawLabel =
        e.source === "confirmed-project-link"
          ? copy.memory.linkRelation[e.relation]
          : e.meaning || copy.memory.linkRelation[e.relation]
      return {
        id: e.id,
        fromKey: e.fromKey,
        toKey: e.toKey,
        label: formatEdgeCanvasLabel(rawLabel),
        verification: e.verification,
      }
    })
  }, [clustered, clusterCandidate.edges, rawEdges])

  // 自动适配全图（首次打开、切换局部/全图或点击「适配全图」时执行）
  useEffect(() => {
    if (!focusMatches || graphStatus !== "ready") return
    if (!viewport.autoFit || stageSize.w <= 0 || stageSize.h <= 0 || layoutNodes.length === 0) return
    const fit = computeFitTransform(layoutNodes, stageSize.w, stageSize.h)
    useUIStore.getState().setMemoryViewport({ ...fit, autoFit: false })
  }, [focusMatches, graphStatus, viewport.autoFit, stageSize.w, stageSize.h, layoutNodes])

  // 从详情返回图谱后，将键盘焦点精确还原到原节点（若该节点已消失则聚焦搜索框）
  useEffect(() => {
    if (!restorePending || !focusMatches || graphStatus !== "ready" || stageSize.w <= 0) return
    useUIStore.getState().consumeMemoryRestore()
    if (focusKey) {
      const btn = stageRef.current?.querySelector<HTMLButtonElement>(
        `button[data-mg-node="${CSS.escape(focusKey)}"]`
      )
      if (btn) {
        btn.focus({ preventScroll: true })
        return
      }
    }
    searchInputRef.current?.focus({ preventScroll: true })
  }, [restorePending, focusKey, focusMatches, stageSize.w, graphStatus])

  // 搜索匹配（始终在所有可见节点上搜索，包括当前被聚合的知识页，且覆盖知识正文与依据）
  const entryById = useMemo(() => new Map(entries.map((e) => [e.id, e])), [entries])
  const trimmedQuery = query.trim().toLowerCase()
  const searchMatches: MemoryGraphNode[] = useMemo(() => {
    if (!trimmedQuery) return []
    const tokens = trimmedQuery.split(/\s+/).filter(Boolean)
    return rawNodes
      .filter((n) => {
        const entry = n.kind === "memory" ? entryById.get(n.id) : undefined
        const hay = [
          n.title,
          n.subtitle,
          n.id,
          entry?.topic,
          entry?.content,
          entry?.verificationEvidence,
        ]
          .filter(Boolean)
          .join(" ")
          .toLowerCase()
        return tokens.every((t) => hay.includes(t))
      })
  }, [rawNodes, trimmedQuery, entryById])

  const clampedSearchIdx = Math.min(searchIdx, Math.max(0, searchMatches.length - 1))
  const selectedOption = useRef<HTMLButtonElement>(null)
  useEffect(() => {
    if (searchOpen) selectedOption.current?.scrollIntoView({ block: "nearest" })
  }, [clampedSearchIdx, searchOpen, searchMatches])

  const matchKeySet = useMemo(() => {
    const set = new Set<string>()
    for (const m of searchMatches) {
      set.add(m.key)
      if (clustered && m.projectId) set.add(`project:${m.projectId}`)
    }
    return set
  }, [searchMatches, clustered])

  const activeKey = hoverKey ?? focusKey
  const adjacentSet = useMemo(() => {
    const set = new Set<string>()
    if (!activeKey || !displayNodeMap.has(activeKey)) return set
    set.add(activeKey)
    for (const e of displayEdges) {
      if (e.fromKey === activeKey) set.add(e.toKey)
      else if (e.toKey === activeKey) set.add(e.fromKey)
    }
    return set
  }, [activeKey, displayNodeMap, displayEdges])

  const handleFit = useCallback(() => {
    if (stageSize.w <= 0 || stageSize.h <= 0) return
    const fit = computeFitTransform(layoutNodes, stageSize.w, stageSize.h)
    useUIStore.getState().setMemoryViewport({ ...fit, autoFit: false })
  }, [layoutNodes, stageSize.w, stageSize.h])

  const handleZoomDelta = useCallback(
    (delta: number) => {
      const cur = useUIStore.getState().memoryViewport
      const pivotX = stageSize.w > 0 ? stageSize.w / 2 : 400
      const pivotY = stageSize.h > 0 ? stageSize.h / 2 : 300
      const next = zoomAroundPoint(cur, cur.scale + delta, pivotX, pivotY)
      useUIStore.getState().setMemoryViewport({ ...next, autoFit: false })
    },
    [stageSize.w, stageSize.h]
  )

  const handleActivateNode = useCallback(
    (node: ClusterNode) => {
      if (node.kind === "cluster") {
        // 点击聚合簇：放大居中展开该项目
        const targetScale = 0.96
        const tx = Math.round(stageSize.w / 2 - node.x * targetScale)
        const ty = Math.round(stageSize.h / 2 - node.y * targetScale)
        useUIStore.getState().setMemoryViewport({ tx, ty, scale: targetScale, autoFit: false })
        useUIStore.getState().setMemoryFocusKey(`project:${node.id}`)
        return
      }
      useUIStore.getState().openMemoryNodeFromGraph({ kind: node.kind, id: node.id })
    },
    [stageSize.w, stageSize.h]
  )

  const handlePickSearch = (node: MemoryGraphNode) => {
    setSearchOpen(false)
    useUIStore.getState().openMemoryNodeFromGraph({ kind: node.kind, id: node.id })
  }

  const clearSearch = () => {
    useUIStore.getState().setMemorySearch("")
    setSearchOpen(false)
    setSearchIdx(0)
    searchInputRef.current?.focus({ preventScroll: true })
  }

  // 指针平移（拖动画布空白区域）
  const onPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return
    const target = e.target as HTMLElement
    if (target.closest("[data-mg-hud]") || target.closest("[data-mg-node]")) return
    const cur = useUIStore.getState().memoryViewport
    dragRef.current = {
      pointerId: e.pointerId,
      startX: e.clientX,
      startY: e.clientY,
      origTx: cur.tx,
      origTy: cur.ty,
      moved: false,
    }
    e.currentTarget.setPointerCapture(e.pointerId)
    setPanning(true)
    setSearchOpen(false)
  }

  const onPointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current
    if (!drag || drag.pointerId !== e.pointerId) return
    const dx = e.clientX - drag.startX
    const dy = e.clientY - drag.startY
    if (Math.abs(dx) > 2 || Math.abs(dy) > 2) drag.moved = true
    const cur = useUIStore.getState().memoryViewport
    useUIStore.getState().setMemoryViewport({
      tx: Math.round(drag.origTx + dx),
      ty: Math.round(drag.origTy + dy),
      scale: cur.scale,
      autoFit: false,
    })
  }

  const onPointerUp = (e: React.PointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current
    if (!drag || drag.pointerId !== e.pointerId) return
    if (!drag.moved) {
      useUIStore.getState().setMemoryFocusKey(null)
    }
    dragRef.current = null
    setPanning(false)
    if (e.currentTarget.hasPointerCapture(e.pointerId)) {
      e.currentTarget.releasePointerCapture(e.pointerId)
    }
  }

  // 滚轮围绕指针缩放
  const onWheel = (e: React.WheelEvent<HTMLDivElement>) => {
    const target = e.target as HTMLElement
    if (target.closest("[data-mg-hud]")) return
    e.preventDefault()
    const rect = stageRef.current?.getBoundingClientRect()
    if (!rect) return
    const pivotX = e.clientX - rect.left
    const pivotY = e.clientY - rect.top
    const cur = useUIStore.getState().memoryViewport
    const factor = e.deltaY < 0 ? 1.1 : 1 / 1.1
    const next = zoomAroundPoint(cur, cur.scale * factor, pivotX, pivotY)
    useUIStore.getState().setMemoryViewport({ ...next, autoFit: false })
  }

  const onNodeKeyDown = (node: ClusterNode, e: React.KeyboardEvent<HTMLButtonElement>) => {
    if (
      e.key === "ArrowLeft" ||
      e.key === "ArrowRight" ||
      e.key === "ArrowUp" ||
      e.key === "ArrowDown"
    ) {
      e.preventDefault()
      const nextKey = findDirectionalNode(node.key, e.key, displayNodes)
      if (nextKey) {
        useUIStore.getState().setMemoryFocusKey(nextKey)
        stageRef.current
          ?.querySelector<HTMLButtonElement>(`button[data-mg-node="${CSS.escape(nextKey)}"]`)
          ?.focus({ preventScroll: true })
      }
    } else if (e.key === "Escape") {
      e.stopPropagation()
      useUIStore.getState().setMemoryFocusKey(null)
      setHoverKey(null)
    }
  }

  const onStageKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    const target = e.target as HTMLElement
    if (target.tagName === "INPUT" || target.tagName === "TEXTAREA") return
    if (e.key === "+" || e.key === "=") {
      e.preventDefault()
      handleZoomDelta(0.15)
    } else if (e.key === "-") {
      e.preventDefault()
      handleZoomDelta(-0.15)
    } else if (e.key === "0") {
      e.preventDefault()
      handleFit()
    }
  }

  if (emptyGraph) {
    return (
      <>
        <div className="flex min-h-0 flex-1 flex-col items-center justify-center px-6 py-10 text-center">
          <h1 id="view-title" ref={titleRef} tabIndex={-1} className="sr-only">
            {copy.memory.graph.title}
          </h1>
          <div className="mb-4 flex size-13 items-center justify-center rounded-[12px] border border-line bg-card text-fg-2">
            <NetworkIcon className="size-6" aria-hidden />
          </div>
          <h2 className="text-[17px] font-semibold tracking-tight">
            {copy.memory.graph.emptyTitle}
          </h2>
          <p className="mt-2 max-w-[440px] text-[13px] leading-relaxed text-muted-foreground">
            {copy.memory.graph.emptyHint}
          </p>
          <p className="mt-4 rounded-tile border border-line bg-card px-3.5 py-2 text-[13px] text-fg-2 select-text">
            {copy.memory.graph.emptyExample}
          </p>
          <div className="mt-5 flex flex-wrap items-center justify-center gap-2">
            <Button onClick={() => setCreateOpen(true)}>
              <PlusIcon data-icon="inline-start" />
              {copy.memory.graph.emptyCreateMemory}
            </Button>
            <Button variant="outline" onClick={() => useUIStore.getState().setView("servers")}>
              <ServerIcon data-icon="inline-start" />
              {copy.memory.graph.emptyGoResources}
            </Button>
          </div>
        </div>
        {createOpen && <MemoryEditorDialog onClose={() => setCreateOpen(false)} />}
      </>
    )
  }

  const localNode = localCenterKey ? rawNodes.find((n) => n.key === localCenterKey) : null
  const compactHud = stageSize.w > 0 && stageSize.w < 680

  return (
    <div
      ref={stageRef}
      data-mg-stage="true"
      data-panning={panning ? "true" : "false"}
      data-clustered={clustered ? "true" : "false"}
      className="mg-stage"
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
      onPointerCancel={onPointerUp}
      onWheel={onWheel}
      onKeyDown={onStageKeyDown}
    >
      {/* 画布平移与缩放层 */}
      <div
        data-mg-viewport="true"
        data-tx={viewport.tx}
        data-ty={viewport.ty}
        data-scale={viewport.scale}
        className="mg-viewport"
        style={{
          transform: `translate(${viewport.tx}px, ${viewport.ty}px) scale(${viewport.scale})`,
        }}
      >
        <svg className="mg-edges" aria-hidden="true">
          {displayEdges.map((edge) => {
            const from = displayNodeMap.get(edge.fromKey)
            const to = displayNodeMap.get(edge.toKey)
            if (!from || !to) return null
            const isHi =
              !!activeKey && (edge.fromKey === activeKey || edge.toKey === activeKey)
            const isDim =
              (!!activeKey && !isHi) ||
              (!!trimmedQuery && !matchKeySet.has(edge.fromKey) && !matchKeySet.has(edge.toKey))
            return (
              <line
                key={edge.id}
                className="mg-edge"
                data-unverified={edge.verification === "unverified" ? "true" : "false"}
                data-hi={isHi ? "true" : "false"}
                data-dim={isDim ? "true" : "false"}
                x1={from.x}
                y1={from.y}
                x2={to.x}
                y2={to.y}
              />
            )
          })}
          {displayEdges.map((edge) => {
            const from = displayNodeMap.get(edge.fromKey)
            const to = displayNodeMap.get(edge.toKey)
            if (!from || !to || !edge.label) return null
            const isHi =
              !!activeKey && (edge.fromKey === activeKey || edge.toKey === activeKey)
            if (!isHi) return null
            const mx = Math.round((from.x + to.x) / 2)
            const my = Math.round((from.y + to.y) / 2)
            const w = measureEdgeLabelWidth(edge.label)
            return (
              <g key={`lbl:${edge.id}`}>
                <rect
                  className="mg-edge-label-bg"
                  x={mx - Math.round(w / 2)}
                  y={my - 10}
                  width={w}
                  height={20}
                />
                <text className="mg-edge-label" x={mx} y={my + 4}>
                  {edge.label}
                </text>
              </g>
            )
          })}
        </svg>

        {displayNodes.map((node) => {
          const isHi = !!activeKey && adjacentSet.has(node.key)
          const isSearchHit = !!trimmedQuery && matchKeySet.has(node.key)
          const isDim = (!!activeKey && !isHi) || (!!trimmedQuery && !isSearchHit)
          const isStale =
            node.kind === "memory" &&
            (node.memoryStatus === "possibly-stale" ||
              node.memoryStatus === "conflicted" ||
              node.memoryKind === "inferred")
          const ariaLabel =
            node.kind === "cluster"
              ? copy.memory.graph.clusterAria(
                  node.title,
                  node.count ?? 1,
                  node.subtitle ?? ""
                )
              : copy.memory.graph.nodeAria(
                  copy.memory.nodeKind[node.kind],
                  node.title,
                  node.subtitle
                )

          return (
            <button
              key={node.key}
              type="button"
              className="mg-node"
              data-mg-node={node.key}
              data-kind={node.kind}
              data-id={node.id}
              data-hi={isHi || isSearchHit ? "true" : "false"}
              data-dim={isDim ? "true" : "false"}
              data-recent={node.kind === "memory" && node.recent ? "true" : "false"}
              data-stale={isStale ? "true" : "false"}
              style={{ left: `${node.x}px`, top: `${node.y}px` }}
              aria-label={ariaLabel}
              onMouseEnter={() => setHoverKey(node.key)}
              onMouseLeave={() => setHoverKey((prev) => (prev === node.key ? null : prev))}
              onFocus={() => useUIStore.getState().setMemoryFocusKey(node.key)}
              onClick={() => handleActivateNode(node)}
              onKeyDown={(e) => onNodeKeyDown(node, e)}
            >
              <NodeShape node={node} />
              <span className="mg-label">{node.title}</span>
              {node.kind === "cluster" && node.subtitle && (
                <span className="mg-sublabel">{node.subtitle}</span>
              )}
            </button>
          )
        })}
      </div>

      {/* 左上 HUD：页名、局部聚焦标记或安静计数 */}
      <div
        data-mg-hud="tl"
        className="pointer-events-auto absolute top-3.5 left-4 z-20 flex items-center gap-2"
      >
        <h1
          id="view-title"
          ref={titleRef}
          tabIndex={-1}
          className={cn(
            "outline-none",
            sideNav ? "sr-only" : "text-[14px] font-semibold text-foreground"
          )}
        >
          {copy.memory.graph.title}
        </h1>
        {localNode ? (
          <span className="inline-flex h-6.5 items-center gap-1.5 rounded-button border border-line bg-card px-2.5 text-xs text-fg-2 shadow-xs">
            <span>{copy.memory.graph.localPrefix(localNode.title)}</span>
            <button
              type="button"
              onClick={() => useUIStore.getState().clearMemoryLocalGraph()}
              className="font-medium text-signal hover:underline focus-visible:outline-2 focus-visible:outline-signal"
            >
              {copy.memory.graph.backToFullGraph}
            </button>
          </span>
        ) : (
          graph && (
            <span className="text-xs text-muted-foreground tabular-nums">
              {clustered
                ? copy.memory.graph.clusterHint
                : copy.memory.graph.counts(
                    graph.projectCount,
                    graph.assetCount,
                    graph.memoryCount
                  )}
            </span>
          )
        )}
      </div>

      {/* 右上 HUD：画布唯一搜索框与键盘可达结果列表 */}
      <div
        data-mg-hud="tr"
        className={cn(
          "pointer-events-auto absolute top-3 right-4 z-25 flex flex-col gap-1.5",
          compactHud ? "w-52" : "w-62"
        )}
      >
        <div className="mg-hud-surface flex h-7.5 items-center gap-1.5 rounded-tile px-2.5 shadow-xs focus-within:border-signal focus-within:ring-2 focus-within:ring-signal/25">
          <SearchIcon className="size-3.5 shrink-0 text-muted-foreground" aria-hidden />
          <input
            ref={searchInputRef}
            type="text"
            data-mg-search="true"
            value={query}
            placeholder={copy.memory.graph.searchPlaceholder}
            aria-label={copy.memory.graph.searchLabel}
            autoComplete="off"
            spellCheck={false}
            className="min-w-0 flex-1 bg-transparent text-[12.5px] text-foreground outline-none placeholder:text-muted-foreground select-text"
            onFocus={() => setSearchOpen(true)}
            onChange={(e) => {
              useUIStore.getState().setMemorySearch(e.target.value)
              setSearchOpen(true)
              setSearchIdx(0)
            }}
            onKeyDown={(e) => {
              if (e.key === "Escape") {
                e.stopPropagation()
                if (searchOpen && trimmedQuery) {
                  setSearchOpen(false)
                } else if (trimmedQuery) {
                  clearSearch()
                } else {
                  e.currentTarget.blur()
                }
              } else if (e.key === "ArrowDown" && searchMatches.length > 0) {
                e.preventDefault()
                setSearchOpen(true)
                setSearchIdx((i) => (i + 1) % searchMatches.length)
              } else if (e.key === "ArrowUp" && searchMatches.length > 0) {
                e.preventDefault()
                setSearchOpen(true)
                setSearchIdx((i) => (i - 1 + searchMatches.length) % searchMatches.length)
              } else if (e.key === "Enter" && searchMatches.length > 0) {
                e.preventDefault()
                handlePickSearch(searchMatches[clampedSearchIdx])
              }
            }}
          />
          {query && (
            <button
              type="button"
              aria-label={copy.memory.graph.clearSearch}
              onClick={clearSearch}
              className="flex size-5 items-center justify-center rounded-[5px] text-muted-foreground hover:bg-pill hover:text-foreground"
            >
              <XIcon className="size-3" aria-hidden />
            </button>
          )}
        </div>

        {searchOpen && trimmedQuery && (
          <div className="mg-hud-surface rounded-[10px] p-1 shadow-md">
            {searchMatches.length > 0 && (
              <div className="px-2 py-1 text-xs text-muted-foreground" role="status">
                {copy.memory.graph.searchCount(searchMatches.length)}
              </div>
            )}
            <div role="listbox" aria-label={copy.memory.graph.searchResultsLabel} className="max-h-60 overflow-y-auto">
              {searchMatches.length === 0 ? (
                <div className="flex flex-col items-center gap-2 px-2.5 py-3 text-center text-xs text-muted-foreground">
                  <span>{copy.memory.graph.searchEmpty}</span>
                  <Button type="button" variant="outline" size="xs" onClick={clearSearch}>
                    {copy.memory.graph.clearSearch}
                  </Button>
                </div>
              ) : (
                searchMatches.map((m, idx) => (
                  <button
                    key={m.key}
                    type="button"
                    ref={idx === clampedSearchIdx ? selectedOption : undefined}
                    role="option"
                    aria-selected={idx === clampedSearchIdx}
                    data-mg-pick={m.key}
                    onMouseMove={() => setSearchIdx(idx)}
                    onClick={() => handlePickSearch(m)}
                    className={cn(
                      "flex w-full items-center gap-2 rounded-button px-2 py-1.5 text-left outline-none",
                      idx === clampedSearchIdx ? "bg-pill" : "hover:bg-pill"
                    )}
                  >
                    {kindLegendDot(m.kind)}
                    <span className="flex min-w-0 flex-1 flex-col gap-0.5">
                      <span className="truncate text-[12.5px] font-medium text-foreground">
                        {m.title}
                      </span>
                      {m.subtitle && (
                        <span className="truncate text-[11.5px] text-muted-foreground">
                          {m.subtitle}
                        </span>
                      )}
                    </span>
                  </button>
                ))
              )}
            </div>
          </div>
        )}
      </div>

      {/* 左下 HUD：图例 */}
      <div
        data-mg-hud="bl"
        aria-label={copy.memory.graph.legendLabel}
        className={cn(
          "mg-hud-surface pointer-events-auto absolute bottom-3.5 left-4 z-20 flex items-center rounded-tile text-fg-2",
          compactHud ? "gap-2 px-2.5 py-1 text-[11.5px]" : "gap-3 px-3 py-1.5 text-xs"
        )}
      >
        <span className="inline-flex items-center gap-1.5 whitespace-nowrap">
          {kindLegendDot("project")}
          {copy.memory.nodeKind.project}
        </span>
        <span className="inline-flex items-center gap-1.5 whitespace-nowrap">
          {kindLegendDot("asset")}
          {copy.memory.nodeKind.asset}
        </span>
        <span className="inline-flex items-center gap-1.5 whitespace-nowrap">
          {kindLegendDot("memory")}
          {copy.memory.nodeKind.memory}
        </span>
        <span className="h-3 w-px bg-line" aria-hidden />
        <span className="inline-flex items-center gap-1.5 whitespace-nowrap">
          <span className="inline-block w-4 border-t-[1.5px] border-ctl-fg" aria-hidden />
          {copy.memory.linkVerification.verified}
        </span>
        <span className="inline-flex items-center gap-1.5 whitespace-nowrap">
          <span
            className="inline-block w-4 border-t-[1.5px] border-dashed border-muted-foreground"
            aria-hidden
          />
          {copy.memory.linkVerification.unverified}
        </span>
      </div>

      {/* 右下 HUD：缩放与适配全图 */}
      <div
        data-mg-hud="br"
        className="mg-hud-surface pointer-events-auto absolute right-4 bottom-3.5 z-20 flex items-center gap-0.5 rounded-tile p-0.5"
      >
        <Tooltip>
          <TooltipTrigger
            render={
              <Button
                type="button"
                variant="toolbar"
                size="icon-xs"
                aria-label={copy.memory.graph.zoomOut}
                onClick={() => handleZoomDelta(-0.15)}
              />
            }
          >
            <MinusIcon />
          </TooltipTrigger>
          <TooltipContent>{copy.memory.graph.zoomOut}</TooltipContent>
        </Tooltip>
        <span
          data-mg-zoom-value="true"
          className="min-w-10 text-center text-[11.5px] text-muted-foreground tabular-nums"
        >
          {Math.round(viewport.scale * 100)}%
        </span>
        <Tooltip>
          <TooltipTrigger
            render={
              <Button
                type="button"
                variant="toolbar"
                size="icon-xs"
                aria-label={copy.memory.graph.zoomIn}
                onClick={() => handleZoomDelta(0.15)}
              />
            }
          >
            <PlusIcon />
          </TooltipTrigger>
          <TooltipContent>{copy.memory.graph.zoomIn}</TooltipContent>
        </Tooltip>
        <Button
          type="button"
          variant="toolbar"
          size="xs"
          aria-label={copy.memory.graph.fitAll}
          onClick={handleFit}
          className="px-2 text-xs text-fg-2"
        >
          <Maximize2Icon className="size-3" aria-hidden />
          {copy.memory.graph.fitAll}
        </Button>
      </div>
    </div>
  )
}
