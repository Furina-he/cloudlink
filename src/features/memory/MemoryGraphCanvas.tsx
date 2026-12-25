import {
  FolderGit2Icon,
  Maximize2Icon,
  MinusIcon,
  NetworkIcon,
  PlayIcon,
  PlusIcon,
  RotateCcwIcon,
  SearchIcon,
  ServerIcon,
  Settings2Icon,
  SquareIcon,
  XIcon,
} from "lucide-react"
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react"

import type { CliProvider, MemoryGraphNode, MemoryNodeKind } from "@/bindings"
import { ProviderMark } from "@/components/app/ProviderMark"
import { Button } from "@/components/ui/button"
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip"
import { MemoryEditorDialog } from "@/features/activity/MemoryEditorDialog"
import { copy } from "@/lib/copy"
import { cn } from "@/lib/utils"
import { useMemoryStore } from "@/stores/memory"
import { DEFAULT_MEMORY_LAYOUT, useUIStore, type MemoryLayoutSettings } from "@/stores/ui"
import {
  buildClusterView,
  buildSimNodes,
  CLUSTER_SCALE_THRESHOLD,
  computeFitTransform,
  findDirectionalNode,
  formatEdgeCanvasLabel,
  placeScreenLabels,
  runForceSettle,
  sortMemoriesByFirstRecorded,
  stepForceLayout,
  zoomAroundPoint,
  type ClusterNode,
  type Point,
  type SimNode,
} from "./layout"

type MotionMode = "" | "enter" | "drag" | "settle" | "layout" | "play"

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
        <span>
          {node.clusterKind === "asset"
            ? copy.memory.graph.resourceClusterLabel
            : copy.memory.graph.clusterLabel}
        </span>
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

function useReducedMotion(): boolean {
  const [reduced, setReduced] = useState(() =>
    typeof window !== "undefined" && typeof window.matchMedia === "function"
      ? window.matchMedia("(prefers-reduced-motion: reduce)").matches
      : false
  )
  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") return
    const mq = window.matchMedia("(prefers-reduced-motion: reduce)")
    const onChange = () => setReduced(mq.matches)
    onChange()
    mq.addEventListener("change", onChange)
    return () => mq.removeEventListener("change", onChange)
  }, [])
  return reduced
}

/** P14 / P16e 全画布可调动态记忆图谱（PRD F-316、§6.7.1、DESIGN.md） */
export function MemoryGraphCanvas({ focusTitle }: { focusTitle: boolean }) {
  const titleRef = useRef<HTMLHeadingElement>(null)
  const stageRef = useRef<HTMLDivElement>(null)
  const searchInputRef = useRef<HTMLInputElement>(null)
  const nodeElsRef = useRef<Map<string, HTMLButtonElement>>(new Map())
  const lineElsRef = useRef<Map<string, SVGLineElement>>(new Map())

  const dragRef = useRef<{
    pointerId: number
    nodeKey: string | null
    startX: number
    startY: number
    origTx: number
    origTy: number
    origNx: number
    origNy: number
    dragged: boolean
    pausedMotion: MotionMode
  } | null>(null)
  const suppressClickRef = useRef(false)
  const lastPaintedRef = useRef<Map<string, Point>>(new Map())

  // 力导向与动画帧可变状态（高频 60fps 帧内直接写 DOM，收敛后回写 store）
  const frameRef = useRef<number | null>(null)
  const motionModeRef = useRef<MotionMode>("")
  const simRef = useRef<SimNode[]>([])
  const simAnchorRef = useRef<Map<string, Point>>(new Map())
  const motionTargetsRef = useRef<Map<string, Point>>(new Map())
  const motionStartRef = useRef(0)
  const motionLastRef = useRef(0)
  const motionStillRef = useRef(0)
  const lastEnteredIdentityRef = useRef<string | null>(null)

  const reducedMotion = useReducedMotion()

  const graph = useMemoryStore((s) => s.graph)
  const layoutNodes = useMemoryStore((s) => s.layoutNodes)
  const graphFocus = useMemoryStore((s) => s.graphFocus)
  const graphHops = useMemoryStore((s) => s.graphHops)
  const graphStatus = useMemoryStore((s) => s.graphStatus)
  const entries = useMemoryStore((s) => s.entries)
  const sideNav = useUIStore((s) => s.navPosition === "side")
  const viewport = useUIStore((s) => s.memoryViewport)
  const query = useUIStore((s) => s.memorySearch)
  const focusKey = useUIStore((s) => s.memoryFocusKey)
  const localFocus = useUIStore((s) => s.memoryLocalFocus)
  const localHops = useUIStore((s) => s.memoryLocalHops)
  const layoutSettings = useUIStore((s) => s.memoryLayout)
  const searchFocusSeq = useUIStore((s) => s.memorySearchFocusSeq)
  const restorePending = useUIStore((s) => s.memoryRestorePending)

  const [stageSize, setStageSize] = useState({ w: 0, h: 0 })
  const [panning, setPanning] = useState(false)
  const [hoverKey, setHoverKey] = useState<string | null>(null)
  const [searchOpen, setSearchOpen] = useState(false)
  const [searchIdx, setSearchIdx] = useState(0)
  const [createOpen, setCreateOpen] = useState(false)
  const [settingsOpen, setSettingsOpen] = useState(false)
  const [motionMode, setMotionMode] = useState<MotionMode>("")

  // 切换视图时聚焦标题（PRD §6.12）；从详情返回图谱时不抢节点焦点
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

  // 根据 localFocus 与 localHops 拉取对应图谱快照
  useEffect(() => {
    void useMemoryStore.getState().loadGraph(localFocus, localHops)
  }, [localFocus, localHops])

  const localCenterKey = localFocus ? `${localFocus.kind}:${localFocus.id}` : null
  const focusMatches =
    graphFocus?.kind === localFocus?.kind &&
    graphFocus?.id === localFocus?.id &&
    (!localFocus || graphHops === localHops)
  const rawNodes = useMemo(() => graph?.nodes ?? [], [graph])
  const rawEdges = useMemo(() => graph?.edges ?? [], [graph])

  // 记住初始锚点供力导向调节和拖曳时提供弱约束
  const graphIdentity = useMemo(
    () =>
      [
        localCenterKey ?? "full",
        localFocus ? localHops : 0,
        ...rawNodes.map((n) => n.key),
        ...rawEdges.map((e) => e.id),
      ].join("|"),
    [localCenterKey, localFocus, localHops, rawNodes, rawEdges]
  )

  useEffect(() => {
    if (layoutNodes.length === 0) return
    const nextAnchors = new Map<string, Point>()
    for (const n of layoutNodes) {
      const existing = simAnchorRef.current.get(n.key)
      nextAnchors.set(n.key, existing ?? { x: n.x, y: n.y })
    }
    simAnchorRef.current = nextAnchors
  }, [graphIdentity, layoutNodes])

  const fitScale = useMemo(() => {
    if (stageSize.w <= 0 || stageSize.h <= 0 || layoutNodes.length === 0) return 1
    return computeFitTransform(layoutNodes, stageSize.w, stageSize.h).scale
  }, [layoutNodes, stageSize.w, stageSize.h])

  const clusterCandidate = useMemo(
    () =>
      buildClusterView(
        layoutNodes,
        rawEdges,
        (a, m) => copy.memory.graph.clusterSubtitle(a, m),
        (m) => copy.memory.graph.resourceClusterSubtitle(m)
      ),
    [layoutNodes, rawEdges]
  )

  const clusterThreshold = fitScale * CLUSTER_SCALE_THRESHOLD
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
      assetId: n.assetId,
      projectId: n.projectId,
      memoryKind: n.memoryKind,
      memoryStatus: n.memoryStatus,
      createdAt: n.createdAt,
      updatedAt: n.updatedAt,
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
        source: e.source,
        verification: e.verification,
      }
    })
  }, [clustered, clusterCandidate.edges, rawEdges])

  // 按首次记录时间 createdAt 排序的可见记忆列表（修订旧页只改 updatedAt，顺序恒定）
  const replayMemories = useMemo(
    () => sortMemoriesByFirstRecorded(rawNodes),
    [rawNodes]
  )
  const replayOrderAttr = useMemo(
    () => replayMemories.map((m) => m.id).join(","),
    [replayMemories]
  )

  // 最新引用的实时镜像，供 rAF 回调读取而不重绑循环
  const liveRef = useRef({
    displayNodes,
    displayEdges,
    rawEdges,
    layoutNodes,
    layoutSettings,
    localCenterKey,
    clustered,
    reducedMotion,
    replayMemories,
  })
  useLayoutEffect(() => {
    liveRef.current = {
      displayNodes,
      displayEdges,
      rawEdges,
      layoutNodes,
      layoutSettings,
      localCenterKey,
      clustered,
      reducedMotion,
      replayMemories,
    }
  }, [
    displayNodes,
    displayEdges,
    rawEdges,
    layoutNodes,
    layoutSettings,
    localCenterKey,
    clustered,
    reducedMotion,
    replayMemories,
  ])

  // 直接把指定世界坐标绘制到 DOM（零 React 重渲染，60fps 丝滑）
  const paintCoords = useCallback((coords: ReadonlyMap<string, Point>) => {
    const vp = useUIStore.getState().memoryViewport
    const { displayNodes: nodes, displayEdges: edges } = liveRef.current
    const screen = new Map<string, Point>()
    for (const n of nodes) {
      const pt = coords.get(n.key) ?? { x: n.x, y: n.y }
      lastPaintedRef.current.set(n.key, pt)
      const px = Math.round(pt.x * vp.scale + vp.tx)
      const py = Math.round(pt.y * vp.scale + vp.ty)
      screen.set(n.key, { x: px, y: py })
      const btn = nodeElsRef.current.get(n.key)
      if (btn) {
        btn.style.left = `${px}px`
        btn.style.top = `${py}px`
      }
    }
    for (const edge of edges) {
      const a = screen.get(edge.fromKey)
      const b = screen.get(edge.toKey)
      const line = lineElsRef.current.get(edge.id)
      if (a && b && line) {
        line.setAttribute("x1", String(a.x))
        line.setAttribute("y1", String(a.y))
        line.setAttribute("x2", String(b.x))
        line.setAttribute("y2", String(b.y))
      }
    }
  }, [])

  // 无条件停止当前动画帧并恢复节点可交互与最终坐标
  const finishMotion = useCallback((commitSim: boolean) => {
    if (frameRef.current !== null) {
      cancelAnimationFrame(frameRef.current)
      frameRef.current = null
    }
    const prevMode = motionModeRef.current
    motionModeRef.current = ""

    for (const btn of nodeElsRef.current.values()) {
      btn.style.removeProperty("opacity")
      btn.disabled = false
    }
    for (const line of lineElsRef.current.values()) {
      line.style.removeProperty("opacity")
    }

    const { clustered: isClustered, displayNodes: nodes } = liveRef.current
    if (commitSim && !isClustered && simRef.current.length > 0) {
      const committed = new Map<string, Point>()
      for (const s of simRef.current) {
        s.vx = 0
        s.vy = 0
        committed.set(s.key, { x: s.x, y: s.y })
      }
      paintCoords(committed)
      useMemoryStore.getState().setGraphPositions(committed)
    } else if (prevMode === "enter" || prevMode === "play") {
      const restored = new Map<string, Point>(
        nodes.map((n) => [n.key, motionTargetsRef.current.get(n.key) ?? { x: n.x, y: n.y }])
      )
      paintCoords(restored)
    }
    if (prevMode !== "") {
      setMotionMode("")
    }
  }, [paintCoords])

  // 组件卸载时无条件停止所有动画帧
  useEffect(() => {
    return () => {
      if (frameRef.current !== null) {
        cancelAnimationFrame(frameRef.current)
        frameRef.current = null
      }
      motionModeRef.current = ""
    }
  }, [])

  // 减少动态效果或聚合态切换时立即停止动画
  useEffect(() => {
    if (reducedMotion || clustered) {
      finishMotion(false)
    }
  }, [reducedMotion, clustered, finishMotion])

  // 启动入场展开 / 时间回放 / 力导向拖动与布局重排
  const startMotion = useCallback(
    (action: Exclude<MotionMode, "">, overrideLayout?: MemoryLayoutSettings) => {
      if (liveRef.current.reducedMotion) {
        finishMotion(false)
        return
      }
      if (frameRef.current !== null) {
        cancelAnimationFrame(frameRef.current)
        frameRef.current = null
      }

      const {
        displayNodes: nodes,
        displayEdges: edges,
        rawEdges: forceEdges,
        layoutNodes: positioned,
        replayMemories: orderedMemories,
      } = liveRef.current
      if (nodes.length === 0) return

      motionModeRef.current = action
      setMotionMode(action)
      const nowMs = performance.now()
      motionStartRef.current = nowMs
      motionLastRef.current = nowMs
      motionStillRef.current = 0

      // 构建邻接表和目标坐标（供 enter / play 生长插值）
      const neighborOrigin = new Map<string, Point>()
      if (action === "enter" || action === "play") {
        const targets = new Map<string, Point>(nodes.map((n) => [n.key, { x: n.x, y: n.y }]))
        motionTargetsRef.current = targets
        for (const e of edges) {
          if (!neighborOrigin.has(e.fromKey)) {
            const tp = targets.get(e.toKey)
            if (tp) neighborOrigin.set(e.fromKey, tp)
          }
          if (!neighborOrigin.has(e.toKey)) {
            const fp = targets.get(e.fromKey)
            if (fp) neighborOrigin.set(e.toKey, fp)
          }
        }
      }

      // 为按首次记录时间回放计算延迟（同一时间戳批次同步展开）
      const delayByKey = new Map<string, number>()
      if (action === "play") {
        const stamps = [
          ...new Set(orderedMemories.map((m) => m.createdAt ?? m.updatedAt ?? m.id)),
        ]
        const stepMs = Math.min(320, 4200 / Math.max(1, stamps.length))
        for (const m of orderedMemories) {
          const stamp = m.createdAt ?? m.updatedAt ?? m.id
          delayByKey.set(m.key, Math.max(0, stamps.indexOf(stamp)) * stepMs)
        }
      }

      // 力导向模式初始化 SimNode（若已在拖动中则沿用当前 simRef）
      if ((action === "layout" || action === "drag" || action === "settle") && simRef.current.length !== positioned.length) {
        simRef.current = buildSimNodes(positioned, forceEdges, simAnchorRef.current)
      }

      const applyGrow = (elapsed: number): boolean => {
        const replaying = motionModeRef.current === "play"
        const targets = motionTargetsRef.current
        const coords = new Map<string, Point>()
        const alphaByKey = new Map<string, number>()
        let done = true

        for (const n of nodes) {
          const target = targets.get(n.key) ?? { x: n.x, y: n.y }
          const delay = replaying ? (delayByKey.get(n.key) ?? 0) : n.kind === "memory" ? 40 : 0
          const duration = replaying ? 460 : 340
          const t =
            replaying && n.kind !== "memory"
              ? 1
              : Math.min(1, Math.max(0, (elapsed - delay) / duration))
          const origin = neighborOrigin.get(n.key) ?? { x: 0, y: 0 }
          const dist = (1 - t) ** 3 * (n.kind === "memory" ? 1 : 0.28)
          coords.set(n.key, {
            x: target.x + (origin.x - target.x) * dist,
            y: target.y + (origin.y - target.y) * dist,
          })
          const alpha = replaying ? Math.min(1, t * 3.5) : Math.max(0.25, Math.min(1, t * 2.5))
          alphaByKey.set(n.key, alpha)
          const btn = nodeElsRef.current.get(n.key)
          if (btn) {
            btn.style.opacity = String(alpha)
            if (replaying) btn.disabled = t === 0
          }
          if (t < 1) done = false
        }
        for (const edge of edges) {
          const line = lineElsRef.current.get(edge.id)
          if (line) {
            const a = alphaByKey.get(edge.fromKey) ?? 1
            const b = alphaByKey.get(edge.toKey) ?? 1
            line.style.opacity = String(Math.min(a, b))
          }
        }
        paintCoords(coords)
        return done
      }

      if (action === "enter" || action === "play") {
        applyGrow(0)
      }

      const tick = (now: number) => {
        const currentMode = motionModeRef.current
        if (!currentMode) {
          frameRef.current = null
          return
        }
        const elapsed = now - motionStartRef.current
        if (currentMode === "enter" || currentMode === "play") {
          if (applyGrow(elapsed)) {
            finishMotion(false)
            return
          }
        } else {
          const opts = overrideLayout ?? useUIStore.getState().memoryLayout
          const fixedKey =
            currentMode === "drag"
              ? (dragRef.current?.nodeKey ?? null)
              : liveRef.current.localCenterKey
          const stepMs = 1000 / 60
          const steps = Math.min(4, Math.max(1, Math.floor((now - motionLastRef.current) / stepMs)))
          for (let i = 0; i < steps; i++) {
            const speed = stepForceLayout(simRef.current, liveRef.current.rawEdges, opts, fixedKey)
            motionStillRef.current = speed < 0.045 ? motionStillRef.current + 1 : 0
            motionLastRef.current += stepMs
          }
          if (now - motionLastRef.current > 90) motionLastRef.current = now
          const coords = new Map<string, Point>(
            simRef.current.map((s) => [s.key, { x: s.x, y: s.y }])
          )
          paintCoords(coords)
          // 拖动指针按下期间持续随动；松手进入 settle 或 layout 重排后严格收敛停止
          if (currentMode !== "drag" && (motionStillRef.current >= 5 || elapsed > 1800)) {
            finishMotion(true)
            return
          }
        }
        frameRef.current = requestAnimationFrame(tick)
      }

      frameRef.current = requestAnimationFrame(tick)
    },
    [finishMotion, paintCoords]
  )

  // 自动适配全图（首次打开、切换局部/跳数/全图或点击「适配全图」时执行）
  useEffect(() => {
    if (!focusMatches || graphStatus !== "ready") return
    if (!viewport.autoFit || stageSize.w <= 0 || stageSize.h <= 0 || layoutNodes.length === 0) return
    const fit = computeFitTransform(layoutNodes, stageSize.w, stageSize.h)
    useUIStore.getState().setMemoryViewport({ ...fit, autoFit: false })
  }, [focusMatches, graphStatus, viewport.autoFit, stageSize.w, stageSize.h, layoutNodes])

  // 新图谱加载就绪时执行轻盈入场展开（从详情返回、减少动态效果或聚合态直接静止呈现）
  useEffect(() => {
    if (!focusMatches || graphStatus !== "ready" || stageSize.w <= 0 || layoutNodes.length === 0) {
      return
    }
    if (viewport.autoFit) return
    if (lastEnteredIdentityRef.current === graphIdentity) return
    lastEnteredIdentityRef.current = graphIdentity
    if (restorePending || reducedMotion || clustered) return
    startMotion("enter")
  }, [
    focusMatches,
    graphStatus,
    stageSize.w,
    layoutNodes.length,
    viewport.autoFit,
    graphIdentity,
    restorePending,
    reducedMotion,
    clustered,
    startMotion,
  ])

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

  // 回放期间按 Esc 立即停止回放并恢复完整图谱（无论当前焦点位于画布何处）
  useEffect(() => {
    if (motionMode !== "play") return
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault()
        e.stopPropagation()
        finishMotion(false)
      }
    }
    window.addEventListener("keydown", onKeyDown, true)
    return () => window.removeEventListener("keydown", onKeyDown, true)
  }, [motionMode, finishMotion])

  // 搜索匹配（始终在所有可见节点上搜索，包括当前被聚合的知识页，且覆盖知识正文与依据）
  const entryById = useMemo(() => new Map(entries.map((e) => [e.id, e])), [entries])
  const trimmedQuery = query.trim().toLowerCase()
  const searchMatches: MemoryGraphNode[] = useMemo(() => {
    if (!trimmedQuery) return []
    const tokens = trimmedQuery.split(/\s+/).filter(Boolean)
    return rawNodes.filter((n) => {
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
      if (clustered) {
        const parentCluster = clusterCandidate.memberToCluster.get(m.key)
        if (parentCluster) set.add(parentCluster)
      }
    }
    return set
  }, [searchMatches, clustered, clusterCandidate.memberToCluster])

  const activeKey = motionMode === "play" ? null : (hoverKey ?? focusKey)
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

  // 计算屏幕坐标 + 碰撞避让标签与边说明
  const screenNodes = useMemo(
    () =>
      displayNodes.map((n) => {
        const isStale =
          n.kind === "memory" &&
          (n.memoryStatus === "possibly-stale" ||
            n.memoryStatus === "conflicted" ||
            n.memoryKind === "inferred")
        const priority = n.kind === "memory" ? (isStale || n.recent ? 2 : 1) : 3
        const isSelected = activeKey === n.key
        const isSearchHit = !!trimmedQuery && matchKeySet.has(n.key)
        const isAdj = !!activeKey && adjacentSet.has(n.key)
        const rank = isSelected ? 7 : isSearchHit ? 6 : isAdj ? priority + 3 : priority
        return {
          node: n,
          px: Math.round(n.x * viewport.scale + viewport.tx),
          py: Math.round(n.y * viewport.scale + viewport.ty),
          rank,
          isStale,
          isSearchHit,
          isAdj,
        }
      }),
    [displayNodes, viewport.scale, viewport.tx, viewport.ty, activeKey, trimmedQuery, matchKeySet, adjacentSet]
  )

  const screenNodeMap = useMemo(
    () => new Map(screenNodes.map((s) => [s.node.key, s])),
    [screenNodes]
  )

  const labelResult = useMemo(
    () =>
      placeScreenLabels(
        screenNodes.map((s) => ({
          key: s.node.key,
          kind: s.node.kind,
          title: s.node.title,
          subtitle:
            s.node.kind === "cluster" && s.node.clusterKind !== "asset"
              ? s.node.subtitle
              : undefined,
          px: s.px,
          py: s.py,
          rank: s.rank,
          ownerKey: s.node.assetId ?? s.node.projectId,
        })),
        displayEdges,
        stageSize.w,
        stageSize.h,
        viewport.scale,
        fitScale,
        layoutSettings.labels,
        activeKey,
        motionMode === ""
      ),
    [
      screenNodes,
      displayEdges,
      stageSize.w,
      stageSize.h,
      viewport.scale,
      fitScale,
      layoutSettings.labels,
      activeKey,
      motionMode,
    ]
  )

  const handleFit = useCallback(() => {
    finishMotion(false)
    if (stageSize.w <= 0 || stageSize.h <= 0) return
    const fit = computeFitTransform(layoutNodes, stageSize.w, stageSize.h)
    useUIStore.getState().setMemoryViewport({ ...fit, autoFit: false })
  }, [finishMotion, layoutNodes, stageSize.w, stageSize.h])

  const handleZoomDelta = useCallback(
    (delta: number) => {
      if (graphStatus !== "ready" || layoutNodes.length === 0) return
      finishMotion(false)
      const cur = useUIStore.getState().memoryViewport
      const pivotX = stageSize.w > 0 ? stageSize.w / 2 : 400
      const pivotY = stageSize.h > 0 ? stageSize.h / 2 : 300
      const next = zoomAroundPoint(cur, cur.scale + delta, pivotX, pivotY)
      useUIStore.getState().setMemoryViewport({ ...next, autoFit: false })
    },
    [finishMotion, graphStatus, layoutNodes.length, stageSize.w, stageSize.h]
  )

  const handleLayoutSettingChange = useCallback(
    (patch: Partial<MemoryLayoutSettings>) => {
      finishMotion(false)
      const next = { ...useUIStore.getState().memoryLayout, ...patch }
      useUIStore.getState().setMemoryLayout(patch)
      if ("labels" in patch && !("length" in patch) && !("repel" in patch)) {
        return
      }
      if (clustered) {
        simAnchorRef.current.clear()
        simRef.current = []
        useMemoryStore.getState().resetGraphPositions(next)
        return
      }
      simRef.current = buildSimNodes(layoutNodes, rawEdges, simAnchorRef.current)
      if (reducedMotion) {
        const settleBudget = simRef.current.length > 120 ? 45 : undefined
        const maxIter = simRef.current.length <= 80 ? 150 : simRef.current.length <= 200 ? 60 : 30
        runForceSettle(simRef.current, rawEdges, next, maxIter, localCenterKey, settleBudget)
        const settled = new Map<string, Point>(simRef.current.map((s) => [s.key, { x: s.x, y: s.y }]))
        useMemoryStore.getState().setGraphPositions(settled, next)
        return
      }
      startMotion("layout", next)
    },
    [finishMotion, clustered, layoutNodes, rawEdges, reducedMotion, localCenterKey, startMotion]
  )

  const handleResetLayout = useCallback(() => {
    finishMotion(false)
    simAnchorRef.current.clear()
    simRef.current = []
    useUIStore.getState().resetMemoryLayout()
    useMemoryStore.getState().resetGraphPositions(DEFAULT_MEMORY_LAYOUT)
    setSettingsOpen(false)
  }, [finishMotion])

  const handleReplayToggle = useCallback(() => {
    const stopping = motionModeRef.current === "play"
    setSettingsOpen(false)
    finishMotion(false)
    if (!stopping) {
      startMotion("play")
    }
  }, [finishMotion, startMotion])

  const handleActivateNode = useCallback(
    (node: ClusterNode) => {
      finishMotion(false)
      if (node.kind === "cluster") {
        // 点击项目簇或资源簇：放大居中展开该簇
        const targetScale = Math.max(0.96, fitScale)
        const tx = Math.round(stageSize.w / 2 - node.x * targetScale)
        const ty = Math.round(stageSize.h / 2 - node.y * targetScale)
        useUIStore.getState().setMemoryViewport({ tx, ty, scale: targetScale, autoFit: false })
        useUIStore.getState().setMemoryFocusKey(node.key)
        return
      }
      useUIStore.getState().openMemoryNodeFromGraph({ kind: node.kind, id: node.id })
    },
    [finishMotion, fitScale, stageSize.w, stageSize.h]
  )

  const handlePickSearch = (node: MemoryGraphNode) => {
    finishMotion(false)
    setSearchOpen(false)
    useUIStore.getState().openMemoryNodeFromGraph({ kind: node.kind, id: node.id })
  }

  const clearSearch = () => {
    useUIStore.getState().setMemorySearch("")
    setSearchOpen(false)
    setSearchIdx(0)
    searchInputRef.current?.focus({ preventScroll: true })
  }

  // 指针按下：既支持拖动画布空白区域平移，也支持拖动节点带动邻居随动（>4px 判定拖动，短按进详情）
  const onPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return
    const target = e.target as HTMLElement
    if (target.closest("[data-mg-hud]")) return
    const nodeBtn = target.closest<HTMLButtonElement>("[data-mg-node]")
    const nodeKey = nodeBtn?.dataset.mgNode ?? null
    const node = nodeKey ? displayNodeMap.get(nodeKey) : undefined
    let pausedMotion: MotionMode = ""
    if (motionModeRef.current) {
      if (node) {
        // 按下节点时原地暂停当前帧，避免节点在 pointerup/click 之前跳走导致点击落空
        pausedMotion = motionModeRef.current
        if (frameRef.current !== null) {
          cancelAnimationFrame(frameRef.current)
          frameRef.current = null
        }
      } else {
        finishMotion(motionModeRef.current === "layout" || motionModeRef.current === "settle")
      }
    }
    const origPt = node
      ? (pausedMotion ? lastPaintedRef.current.get(node.key) : undefined) ?? { x: node.x, y: node.y }
      : { x: 0, y: 0 }
    const cur = useUIStore.getState().memoryViewport
    dragRef.current = {
      pointerId: e.pointerId,
      nodeKey: node ? node.key : null,
      startX: e.clientX,
      startY: e.clientY,
      origTx: cur.tx,
      origTy: cur.ty,
      origNx: origPt.x,
      origNy: origPt.y,
      dragged: false,
      pausedMotion,
    }
    suppressClickRef.current = false
    setSearchOpen(false)
    if (!nodeKey) {
      e.currentTarget.setPointerCapture(e.pointerId)
      setPanning(true)
    }
  }

  const onPointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current
    if (!drag || drag.pointerId !== e.pointerId) return
    const dx = e.clientX - drag.startX
    const dy = e.clientY - drag.startY
    if (!drag.dragged && Math.hypot(dx, dy) < 4) return
    if (!drag.dragged) {
      drag.dragged = true
      suppressClickRef.current = true
      if (drag.pausedMotion) {
        for (const btn of nodeElsRef.current.values()) {
          btn.style.removeProperty("opacity")
          btn.disabled = false
        }
        for (const line of lineElsRef.current.values()) {
          line.style.removeProperty("opacity")
        }
        if (drag.nodeKey && !clustered) {
          const painted = lastPaintedRef.current
          simRef.current = buildSimNodes(layoutNodes, rawEdges, simAnchorRef.current).map((s) => {
            const pt = painted.get(s.key)
            return pt ? { ...s, x: pt.x, y: pt.y } : s
          })
        } else {
          finishMotion(drag.pausedMotion === "layout" || drag.pausedMotion === "settle")
        }
        drag.pausedMotion = ""
      }
      if (!e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.setPointerCapture(e.pointerId)
      }
      setPanning(true)
    }
    const cur = useUIStore.getState().memoryViewport
    if (drag.nodeKey && !clustered) {
      if (simRef.current.length !== layoutNodes.length) {
        simRef.current = buildSimNodes(layoutNodes, rawEdges, simAnchorRef.current)
      }
      const simNode = simRef.current.find((s) => s.key === drag.nodeKey)
      if (simNode) {
        simNode.x = drag.origNx + dx / cur.scale
        simNode.y = drag.origNy + dy / cur.scale
        simNode.vx = 0
        simNode.vy = 0
      }
      if (reducedMotion) {
        for (let i = 0; i < 8; i++) {
          stepForceLayout(simRef.current, rawEdges, layoutSettings, drag.nodeKey)
        }
        paintCoords(new Map(simRef.current.map((s) => [s.key, { x: s.x, y: s.y }])))
      } else {
        paintCoords(new Map(simRef.current.map((s) => [s.key, { x: s.x, y: s.y }])))
        if (motionModeRef.current !== "drag") {
          startMotion("drag")
        }
      }
    } else {
      useUIStore.getState().setMemoryViewport({
        tx: Math.round(drag.origTx + dx),
        ty: Math.round(drag.origTy + dy),
        scale: cur.scale,
        autoFit: false,
      })
    }
  }

  const onPointerUp = (e: React.PointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current
    if (!drag || drag.pointerId !== e.pointerId) return
    const movedNode = Boolean(drag.nodeKey && !clustered && drag.dragged)
    const clickedBlank = !drag.nodeKey && !drag.dragged
    const pausedMotion = drag.pausedMotion
    dragRef.current = null
    setPanning(false)
    if (e.currentTarget.hasPointerCapture(e.pointerId)) {
      e.currentTarget.releasePointerCapture(e.pointerId)
    }
    if (clickedBlank) {
      useUIStore.getState().setMemoryFocusKey(null)
    } else if (movedNode) {
      useUIStore.getState().setMemoryFocusKey(null)
      setHoverKey(null)
      if (reducedMotion) {
        runForceSettle(simRef.current, rawEdges, layoutSettings, 60, localCenterKey)
        const settled = new Map<string, Point>(simRef.current.map((s) => [s.key, { x: s.x, y: s.y }]))
        paintCoords(settled)
        useMemoryStore.getState().setGraphPositions(settled)
      } else {
        // 松手后切换为阻尼收敛阶段，最多 1800ms 内严格停止 rAF 并落盘最终位置
        motionStartRef.current = performance.now()
        motionStillRef.current = 0
        motionModeRef.current = "settle"
        setMotionMode("settle")
        if (frameRef.current === null) {
          startMotion("settle")
        }
      }
    } else if (pausedMotion) {
      // 等待 click 优先触发 handleActivateNode；若未触发点击（例如取消按下），再安全收尾
      window.setTimeout(() => {
        if (motionModeRef.current === pausedMotion) {
          finishMotion(pausedMotion === "layout" || pausedMotion === "settle")
        }
      }, 0)
    }
  }

  const onClickCapture = (e: React.MouseEvent<HTMLDivElement>) => {
    if (suppressClickRef.current && e.detail > 0) {
      e.stopPropagation()
      e.preventDefault()
    }
    suppressClickRef.current = false
  }

  // 滚轮围绕指针缩放
  const onWheel = (e: React.WheelEvent<HTMLDivElement>) => {
    const target = e.target as HTMLElement
    if (target.closest("[data-mg-hud]")) return
    e.preventDefault()
    if (motionModeRef.current) finishMotion(false)
    const rect = stageRef.current?.getBoundingClientRect()
    if (!rect) return
    const pivotX = e.clientX - rect.left
    const pivotY = e.clientY - rect.top
    const cur = useUIStore.getState().memoryViewport
    const factor = e.deltaY < 0 ? 1.12 : 1 / 1.12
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
      if (motionModeRef.current === "play") {
        finishMotion(false)
        return
      }
      useUIStore.getState().setMemoryFocusKey(null)
      setHoverKey(null)
    }
  }

  const onStageKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    const target = e.target as HTMLElement
    if (target.tagName === "INPUT" || target.tagName === "TEXTAREA") return
    if (e.key === "Escape" && motionModeRef.current === "play") {
      e.preventDefault()
      e.stopPropagation()
      finishMotion(false)
      return
    }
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
  const replayPlaying = motionMode === "play"
  const replayDisabled = reducedMotion || clustered || replayMemories.length === 0
  const replayLabel = reducedMotion
    ? copy.memory.graph.replayDisabledReducedMotion
    : clustered
      ? copy.memory.graph.replayDisabledClustered
      : replayMemories.length === 0
        ? copy.memory.graph.replayDisabledEmpty
        : replayPlaying
          ? copy.memory.graph.replayStop
          : copy.memory.graph.replayStart

  const hasNonDefaultLayout =
    layoutSettings.length !== DEFAULT_MEMORY_LAYOUT.length ||
    layoutSettings.repel !== DEFAULT_MEMORY_LAYOUT.repel ||
    layoutSettings.labels !== DEFAULT_MEMORY_LAYOUT.labels

  return (
    <div
      ref={stageRef}
      data-mg-stage="true"
      data-panning={panning ? "true" : "false"}
      data-clustered={clustered ? "true" : "false"}
      data-motion={motionMode}
      data-replay-order={replayOrderAttr}
      className="mg-stage"
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
      onPointerCancel={onPointerUp}
      onClickCapture={onClickCapture}
      onWheel={onWheel}
      onKeyDown={onStageKeyDown}
    >
      {/* 画布屏幕空间投影层（字号与标签碰撞避让在像素空间计算，不因缩放发虚） */}
      <div
        data-mg-viewport="true"
        data-tx={viewport.tx}
        data-ty={viewport.ty}
        data-scale={viewport.scale}
        className="mg-viewport"
      >
        <svg className="mg-edges" aria-hidden="true">
          {displayEdges.map((edge) => {
            const from = screenNodeMap.get(edge.fromKey)
            const to = screenNodeMap.get(edge.toKey)
            if (!from || !to) return null
            const isHi =
              !!activeKey && (edge.fromKey === activeKey || edge.toKey === activeKey)
            const isDim =
              (!!activeKey && !isHi) ||
              (!!trimmedQuery && !matchKeySet.has(edge.fromKey) && !matchKeySet.has(edge.toKey))
            return (
              <line
                key={edge.id}
                ref={(el) => {
                  if (el) lineElsRef.current.set(edge.id, el)
                  else lineElsRef.current.delete(edge.id)
                }}
                className="mg-edge"
                data-unverified={edge.verification === "unverified" ? "true" : "false"}
                data-hi={isHi ? "true" : "false"}
                data-dim={isDim ? "true" : "false"}
                x1={from.px}
                y1={from.py}
                x2={to.px}
                y2={to.py}
              />
            )
          })}
        </svg>

        {labelResult.captions.length > 0 && (
          <div className="mg-captions" aria-hidden="true">
            {labelResult.captions.map((c) => (
              <span
                key={c.id}
                className="mg-edge-caption"
                style={{ left: `${c.x}px`, top: `${c.y}px` }}
              >
                {c.text}
              </span>
            ))}
          </div>
        )}

        {screenNodes.map(({ node, px, py, isStale, isSearchHit, isAdj }) => {
          const isDim = (!!activeKey && !isAdj) || (!!trimmedQuery && !isSearchHit)
          const placement = labelResult.labels.get(node.key)
          const labelVisible = placement ? placement.visible : true
          const offsetX = placement?.offsetX ?? 0
          const offsetY = placement?.offsetY ?? 26

          const ariaLabel =
            node.kind === "cluster"
              ? node.clusterKind === "asset"
                ? copy.memory.graph.resourceClusterAria(
                    node.title,
                    node.count ?? 1,
                    node.subtitle ?? ""
                  )
                : copy.memory.graph.clusterAria(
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
              ref={(el) => {
                if (el) nodeElsRef.current.set(node.key, el)
                else nodeElsRef.current.delete(node.key)
              }}
              type="button"
              className="mg-node"
              data-mg-node={node.key}
              data-kind={node.kind}
              data-cluster-kind={node.clusterKind}
              data-id={node.id}
              data-hi={isAdj || isSearchHit ? "true" : "false"}
              data-dim={isDim ? "true" : "false"}
              data-no-label={labelVisible ? "false" : "true"}
              data-recent={node.kind === "memory" && node.recent ? "true" : "false"}
              data-stale={isStale ? "true" : "false"}
              style={{ left: `${px}px`, top: `${py}px` }}
              aria-label={ariaLabel}
              onMouseEnter={() => {
                if (!dragRef.current && motionModeRef.current !== "play") setHoverKey(node.key)
              }}
              onMouseLeave={() => setHoverKey((prev) => (prev === node.key ? null : prev))}
              onFocus={() => useUIStore.getState().setMemoryFocusKey(node.key)}
              onClick={() => handleActivateNode(node)}
              onKeyDown={(e) => onNodeKeyDown(node, e)}
            >
              <NodeShape node={node} />
              {(() => {
                const showSub =
                  node.kind === "cluster" && node.clusterKind !== "asset" && Boolean(node.subtitle)
                return (
                  <>
                    <span
                      className="mg-label"
                      style={{
                        left: `calc(50% + ${offsetX}px)`,
                        top: `calc(50% + ${showSub ? offsetY - 8 : offsetY}px)`,
                      }}
                    >
                      {node.title}
                    </span>
                    {showSub && (
                      <span
                        className="mg-sublabel"
                        style={{
                          left: `calc(50% + ${offsetX}px)`,
                          top: `calc(50% + ${offsetY + 9}px)`,
                        }}
                      >
                        {node.subtitle}
                      </span>
                    )}
                  </>
                )
              })()}
            </button>
          )
        })}
      </div>

      {/* 左上 HUD：页名、局部聚焦标记（含 1 跳 / 2 跳切换）或安静计数 */}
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
          <span className="inline-flex h-7.5 items-center gap-1.5 rounded-tile border border-line bg-card px-2 text-xs text-fg-2 shadow-xs">
            <span className={cn("truncate", compactHud ? "max-w-28" : "max-w-44")} title={localNode.title}>
              {copy.memory.graph.localPrefix(localNode.title)}
            </span>
            <ToggleGroup
              variant="segmented"
              size="segmented"
              spacing={0}
              aria-label={copy.memory.graph.hopsLabel}
              value={[String(localHops)]}
              onValueChange={(vals) => {
                const next = vals[0] === "2" ? 2 : vals[0] === "1" ? 1 : null
                if (next && next !== localHops) {
                  finishMotion(false)
                  useUIStore.getState().setMemoryLocalHops(next)
                }
              }}
            >
              <ToggleGroupItem
                value="1"
                data-testid="mg-hops-1"
                className="h-5.5 px-2 text-xs"
              >
                {copy.memory.graph.hopsOption(1)}
              </ToggleGroupItem>
              <ToggleGroupItem
                value="2"
                data-testid="mg-hops-2"
                className="h-5.5 px-2 text-xs"
              >
                {copy.memory.graph.hopsOption(2)}
              </ToggleGroupItem>
            </ToggleGroup>
            <button
              type="button"
              onClick={() => {
                finishMotion(false)
                useUIStore.getState().clearMemoryLocalGraph()
              }}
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

      {/* 左下 HUD：图例（零项目时安静隐藏项目图例） */}
      <div
        data-mg-hud="bl"
        aria-label={copy.memory.graph.legendLabel}
        className={cn(
          "mg-hud-surface pointer-events-auto absolute bottom-3.5 left-4 z-20 flex items-center rounded-tile text-fg-2",
          compactHud ? "gap-2 px-2.5 py-1 text-[11.5px]" : "gap-3 px-3 py-1.5 text-xs"
        )}
      >
        {(graph?.projectCount ?? 0) > 0 && (
          <span className="inline-flex items-center gap-1.5 whitespace-nowrap">
            {kindLegendDot("project")}
            {copy.memory.nodeKind.project}
          </span>
        )}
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

      {/* 右下 HUD：按时间回放、布局设置弹层、缩放与适配全图 */}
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
                data-testid="mg-replay-btn"
                aria-label={replayLabel}
                aria-pressed={replayPlaying}
                disabled={replayDisabled}
                onClick={handleReplayToggle}
              />
            }
          >
            {replayPlaying ? <SquareIcon className="size-3" /> : <PlayIcon className="size-3.5" />}
          </TooltipTrigger>
          <TooltipContent>{replayLabel}</TooltipContent>
        </Tooltip>

        <Popover open={settingsOpen} onOpenChange={setSettingsOpen}>
          <Tooltip>
            <TooltipTrigger
              render={
                <PopoverTrigger
                  render={
                    <Button
                      type="button"
                      variant="toolbar"
                      size="icon-xs"
                      data-testid="mg-settings-btn"
                      aria-label={copy.memory.graph.settingsLabel}
                      aria-expanded={settingsOpen}
                    />
                  }
                />
              }
            >
              <Settings2Icon className="size-3.5" />
            </TooltipTrigger>
            <TooltipContent>{copy.memory.graph.settingsLabel}</TooltipContent>
          </Tooltip>

          <PopoverContent
            side="top"
            align="end"
            sideOffset={8}
            data-mg-hud="settings"
            data-testid="mg-settings-popover"
            className="w-60 p-2"
          >
            <div className="flex flex-col divide-y divide-line">
              <div className="flex items-center justify-between gap-3 py-2 first:pt-1">
                <span className="text-[13px] text-foreground">{copy.memory.graph.settingLinkLength}</span>
                <ToggleGroup
                  variant="segmented"
                  size="segmented"
                  spacing={0}
                  aria-label={copy.memory.graph.settingLinkLength}
                  value={[String(layoutSettings.length)]}
                  onValueChange={(vals) => {
                    const n = Number(vals[0])
                    if (Number.isFinite(n) && n !== layoutSettings.length) {
                      handleLayoutSettingChange({ length: n })
                    }
                  }}
                >
                  <ToggleGroupItem value="0.65" data-testid="mg-len-short" className="h-6 px-2 text-xs">
                    {copy.memory.graph.settingShort}
                  </ToggleGroupItem>
                  <ToggleGroupItem value="1" data-testid="mg-len-medium" className="h-6 px-2 text-xs">
                    {copy.memory.graph.settingMedium}
                  </ToggleGroupItem>
                  <ToggleGroupItem value="1.45" data-testid="mg-len-long" className="h-6 px-2 text-xs">
                    {copy.memory.graph.settingLong}
                  </ToggleGroupItem>
                </ToggleGroup>
              </div>

              <div className="flex items-center justify-between gap-3 py-2">
                <span className="text-[13px] text-foreground">{copy.memory.graph.settingRepel}</span>
                <ToggleGroup
                  variant="segmented"
                  size="segmented"
                  spacing={0}
                  aria-label={copy.memory.graph.settingRepel}
                  value={[String(layoutSettings.repel)]}
                  onValueChange={(vals) => {
                    const n = Number(vals[0])
                    if (Number.isFinite(n) && n !== layoutSettings.repel) {
                      handleLayoutSettingChange({ repel: n })
                    }
                  }}
                >
                  <ToggleGroupItem value="0.4" data-testid="mg-repel-weak" className="h-6 px-2 text-xs">
                    {copy.memory.graph.settingWeak}
                  </ToggleGroupItem>
                  <ToggleGroupItem value="1" data-testid="mg-repel-medium" className="h-6 px-2 text-xs">
                    {copy.memory.graph.settingMedium}
                  </ToggleGroupItem>
                  <ToggleGroupItem value="2.1" data-testid="mg-repel-strong" className="h-6 px-2 text-xs">
                    {copy.memory.graph.settingStrong}
                  </ToggleGroupItem>
                </ToggleGroup>
              </div>

              <div className="flex items-center justify-between gap-3 py-2">
                <span className="text-[13px] text-foreground">{copy.memory.graph.settingLabels}</span>
                <ToggleGroup
                  variant="segmented"
                  size="segmented"
                  spacing={0}
                  aria-label={copy.memory.graph.settingLabels}
                  value={[String(layoutSettings.labels)]}
                  onValueChange={(vals) => {
                    const n = Number(vals[0])
                    if ((n === 0 || n === 1 || n === 2) && n !== layoutSettings.labels) {
                      handleLayoutSettingChange({ labels: n })
                    }
                  }}
                >
                  <ToggleGroupItem value="0" data-testid="mg-labels-few" className="h-6 px-2 text-xs">
                    {copy.memory.graph.settingFew}
                  </ToggleGroupItem>
                  <ToggleGroupItem value="1" data-testid="mg-labels-medium" className="h-6 px-2 text-xs">
                    {copy.memory.graph.settingMedium}
                  </ToggleGroupItem>
                  <ToggleGroupItem value="2" data-testid="mg-labels-many" className="h-6 px-2 text-xs">
                    {copy.memory.graph.settingMany}
                  </ToggleGroupItem>
                </ToggleGroup>
              </div>
            </div>

            <div className="mt-1 border-t border-line pt-1.5">
              <Button
                type="button"
                variant="ghost"
                size="xs"
                data-testid="mg-reset-layout-btn"
                onClick={handleResetLayout}
                className={cn("w-full justify-start text-xs", !hasNonDefaultLayout && "text-muted-foreground")}
              >
                <RotateCcwIcon className="size-3" aria-hidden />
                {copy.memory.graph.resetLayout}
              </Button>
            </div>
          </PopoverContent>
        </Popover>

        <span className="mx-0.5 h-3.5 w-px bg-line" aria-hidden />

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
          {!compactHud && copy.memory.graph.fitAll}
        </Button>
      </div>
    </div>
  )
}
