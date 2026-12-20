// P11c/P14 分层共享记忆与知识图谱 Store（PRD §3.5、§3.6、F-312、F-316、§8.8.3）
// 记忆编辑、关联、回退、删除与旧笔记并入全部免重新编译 Skill。
import { create } from "zustand"

import type {
  IpcError,
  MemoryEntry,
  MemoryEntryDetail,
  MemoryEntryInput,
  MemoryGraphSnapshot,
  MemoryLink,
  MemoryLinkInput,
  MemoryMaintenanceRequest,
  MemoryNodeKind,
  MemoryOverview,
  MemoryRevertRequest,
  MemoryRevision,
  MemorySearchQuery,
  MemorySearchResult,
  PromoteLegacyNoteRequest,
} from "@/bindings"
import { ipc, toIpcError } from "@/lib/ipc"
import {
  layoutGraph,
  type MemoryLayoutOptions,
  type Point,
  type PositionedNode,
} from "@/features/memory/layout"
import type { LoadStatus } from "./assets"
import { useNotesStore } from "./notes"
import { useUIStore } from "./ui"

export interface MemoryGraphFocus {
  kind: MemoryNodeKind
  id: string
}

interface ScopedPositions {
  layoutKey: string
  positions: Map<string, Point>
}

function graphScopeKey(focus: MemoryGraphFocus | null, hops: 1 | 2): string {
  return focus ? `${focus.kind}:${focus.id}:${hops}` : "full"
}

function layoutOptionsKey(opts: Pick<MemoryLayoutOptions, "length" | "repel">): string {
  return `${opts.length}:${opts.repel}`
}

interface MemoryState {
  overview: MemoryOverview | null
  entries: MemoryEntry[]
  /** 独立于图谱画布局部子图的全量显式知识关联，供资源详情与动态页始终准确计算关联记忆（P16d） */
  links: MemoryLink[]
  graph: MemoryGraphSnapshot | null
  layoutNodes: PositionedNode[]
  stablePositions: Map<string, Point>
  stablePositionsByScope: Record<string, ScopedPositions>
  graphFocus: MemoryGraphFocus | null
  graphHops: 1 | 2
  graphStatus: LoadStatus
  graphError: IpcError | null
  detailById: Record<string, MemoryEntryDetail>
  status: LoadStatus
  error: IpcError | null
  maintaining: boolean

  load: () => Promise<void>
  loadGraph: (focus?: MemoryGraphFocus | null, hops?: 1 | 2) => Promise<MemoryGraphSnapshot | null>
  setGraphPositions: (
    positions: ReadonlyMap<string, Point>,
    overrideLayout?: Pick<MemoryLayoutOptions, "length" | "repel">
  ) => void
  resetGraphPositions: (overrideLayout?: Pick<MemoryLayoutOptions, "length" | "repel">) => void
  refresh: (activeDetailId?: string) => Promise<void>
  loadDetail: (entryId: string) => Promise<MemoryEntryDetail>
  save: (input: MemoryEntryInput) => Promise<MemoryEntry>
  saveLink: (input: MemoryLinkInput) => Promise<MemoryLink>
  removeLink: (id: string) => Promise<void>
  search: (query: MemorySearchQuery) => Promise<MemorySearchResult>
  revert: (req: MemoryRevertRequest) => Promise<MemoryEntry>
  remove: (id: string, expectedRevision?: number) => Promise<void>
  maintain: (req?: MemoryMaintenanceRequest) => Promise<MemoryOverview>
  promoteLegacyNote: (req: PromoteLegacyNoteRequest) => Promise<MemoryEntry>
  listRevisions: (entryId: string) => Promise<MemoryRevision[]>
}

function computeGraphLayout(
  graph: MemoryGraphSnapshot,
  prevByScope: Record<string, ScopedPositions>,
  focus: MemoryGraphFocus | null,
  hops: 1 | 2,
  layout: Pick<MemoryLayoutOptions, "length" | "repel">
): {
  layoutNodes: PositionedNode[]
  stablePositions: Map<string, Point>
  stablePositionsByScope: Record<string, ScopedPositions>
} {
  const localKey = focus ? `${focus.kind}:${focus.id}` : null
  const scopeKey = graphScopeKey(focus, hops)
  const layoutKey = layoutOptionsKey(layout)
  const cached = prevByScope[scopeKey]
  const reusable = cached?.layoutKey === layoutKey ? cached.positions : undefined
  const result = layoutGraph(graph.nodes, graph.edges, reusable, localKey, layout)
  return {
    layoutNodes: result.nodes,
    stablePositions: result.positions,
    stablePositionsByScope: {
      ...prevByScope,
      [scopeKey]: { layoutKey, positions: result.positions },
    },
  }
}

// Keep the requested focus separate from the last rendered snapshot while IPC is in flight.
let requestedFocus: MemoryGraphFocus | null = null
let requestedHops: 1 | 2 = 1
let graphRequest = 0
let overviewRequest = 0
const detailRequests = new Map<string, symbol>()

export const useMemoryStore = create<MemoryState>()((set, get) => ({
  overview: null,
  entries: [],
  links: [],
  graph: null,
  layoutNodes: [],
  stablePositions: new Map<string, Point>(),
  stablePositionsByScope: {},
  graphFocus: null,
  graphHops: 1,
  graphStatus: "idle",
  graphError: null,
  detailById: {},
  status: "idle",
  error: null,
  maintaining: false,

  load: async () => {
    set({ status: "loading", error: null })
    const ui = useUIStore.getState()
    requestedFocus = ui.memoryLocalFocus
    requestedHops = ui.memoryLocalHops
    await get().refresh()
  },

  loadGraph: async (focus = null, hops) => {
    const request = ++graphRequest
    const nextHops: 1 | 2 = focus ? (hops ?? useUIStore.getState().memoryLocalHops) : 1
    requestedFocus = focus
    requestedHops = nextHops
    set({ graphStatus: "loading", graphError: null })
    try {
      const graph = await ipc.getMemoryGraph(focus?.kind, focus?.id, focus ? nextHops : undefined)
      if (request !== graphRequest) return null
      const layoutSettings = useUIStore.getState().memoryLayout
      const layout = computeGraphLayout(
        graph,
        get().stablePositionsByScope,
        focus,
        nextHops,
        layoutSettings
      )
      set({
        graph,
        ...layout,
        graphFocus: focus,
        graphHops: nextHops,
        graphStatus: "ready",
        graphError: null,
      })
      return graph
    } catch (e) {
      if (request !== graphRequest) return null
      const err = toIpcError(e)
      if (focus && (err.id === "not-found" || err.id === "scope-denied")) {
        const ui = useUIStore.getState()
        if (ui.memoryLocalFocus?.id === focus.id && ui.memoryLocalFocus.kind === focus.kind) {
          ui.clearMemoryLocalGraph()
        }
        return get().loadGraph(null, 1)
      }
      set({ graphStatus: "error", graphError: err })
      return null
    }
  },

  setGraphPositions: (positions, overrideLayout) => {
    set((s) => {
      if (s.layoutNodes.length === 0) return {}
      const scopeKey = graphScopeKey(s.graphFocus, s.graphHops)
      const layoutKey = layoutOptionsKey(overrideLayout ?? useUIStore.getState().memoryLayout)
      const prev = s.stablePositionsByScope[scopeKey]?.positions ?? s.stablePositions
      const nextMap = new Map(prev)
      const nextNodes = s.layoutNodes.map((n) => {
        const pt = positions.get(n.key)
        if (!pt) return n
        const rounded = { x: Math.round(pt.x), y: Math.round(pt.y) }
        nextMap.set(n.key, rounded)
        return { ...n, x: rounded.x, y: rounded.y }
      })
      return {
        layoutNodes: nextNodes,
        stablePositions: nextMap,
        stablePositionsByScope: {
          ...s.stablePositionsByScope,
          [scopeKey]: { layoutKey, positions: nextMap },
        },
      }
    })
  },

  resetGraphPositions: (overrideLayout) => {
    const { graph, graphFocus, graphHops, stablePositionsByScope } = get()
    const activeLayout = overrideLayout ?? useUIStore.getState().memoryLayout
    if (!graph) {
      set({ stablePositions: new Map(), stablePositionsByScope: {} })
      return
    }
    const localKey = graphFocus ? `${graphFocus.kind}:${graphFocus.id}` : null
    const scopeKey = graphScopeKey(graphFocus, graphHops)
    const layoutKey = layoutOptionsKey(activeLayout)
    const fresh = layoutGraph(graph.nodes, graph.edges, undefined, localKey, activeLayout)
    set({
      layoutNodes: fresh.nodes,
      stablePositions: fresh.positions,
      stablePositionsByScope: overrideLayout
        ? { ...stablePositionsByScope, [scopeKey]: { layoutKey, positions: fresh.positions } }
        : { [scopeKey]: { layoutKey, positions: fresh.positions } },
    })
  },

  refresh: async (activeDetailId) => {
    const request = ++overviewRequest
    // P16e 性能隔离：仅当用户正在记忆视图时刷新图谱与布局，避免冷启动或停留在资源页时执行大规模图谱计算
    const graph =
      useUIStore.getState().view === "memory"
        ? get().loadGraph(requestedFocus, requestedHops)
        : Promise.resolve(null)
    try {
      const overview = await ipc.getMemoryOverview()
      if (request !== overviewRequest) return
      const { memoryNode } = useUIStore.getState()
      const refreshId = memoryNode?.kind === "memory" ? memoryNode.id : activeDetailId
      const active = overview.entries.find((entry) => entry.id === refreshId && entry.status !== "archived")
      const cached = active && get().detailById[active.id]
      // Links and peer names may change without incrementing the page revision.
      detailRequests.clear()
      set({
        overview,
        entries: overview.entries,
        links: overview.links ?? [],
        detailById: active && cached?.entry.revision === active.revision ? { [active.id]: cached } : {},
        status: "ready",
        error: null,
      })
      if (active) await get().loadDetail(active.id).catch(() => undefined)
    } catch (e) {
      if (request === overviewRequest && get().status === "loading") {
        set({ status: "error", error: toIpcError(e) })
      }
    } finally {
      await graph
    }
  },

  loadDetail: async (entryId) => {
    const request = Symbol()
    detailRequests.set(entryId, request)
    try {
      const detail = await ipc.getMemoryDetail(entryId)
      if (detailRequests.get(entryId) === request) {
        set((s) => ({ detailById: { ...s.detailById, [entryId]: detail } }))
      }
      return detail
    } catch (e) {
      const err = toIpcError(e)
      if (detailRequests.get(entryId) === request && (err.id === "not-found" || err.id === "scope-denied")) {
        set((s) => {
          const next = { ...s.detailById }
          delete next[entryId]
          return { detailById: next }
        })
      }
      throw err
    } finally {
      if (detailRequests.get(entryId) === request) detailRequests.delete(entryId)
    }
  },

  save: async (input) => {
    const saved = await ipc.saveMemoryEntry(input)
    await get().refresh(saved.id)
    return saved
  },

  saveLink: async (input) => {
    const link = await ipc.saveMemoryLink(input)
    const detailId =
      link.fromKind === "memory" ? link.fromId : link.toKind === "memory" ? link.toId : undefined
    await get().refresh(detailId)
    return link
  },

  removeLink: async (id) => {
    await ipc.deleteMemoryLink(id)
    await get().refresh()
  },

  search: (query) => ipc.searchMemory(query),

  revert: async (req) => {
    const reverted = await ipc.revertMemoryEntry(req)
    await get().refresh(reverted.id)
    return reverted
  },

  remove: async (id, expectedRevision) => {
    await ipc.deleteMemoryEntry(id, expectedRevision)
    set((s) => {
      const next = { ...s.detailById }
      delete next[id]
      return { detailById: next }
    })
    await get().refresh()
  },

  maintain: async (req) => {
    set({ maintaining: true })
    try {
      const overview = await ipc.runMemoryMaintenance(req)
      await get().refresh()
      return overview
    } finally {
      set({ maintaining: false })
    }
  },

  promoteLegacyNote: async (req) => {
    const entry = await ipc.promoteLegacyNote(req)
    await Promise.allSettled([get().refresh(entry.id), useNotesStore.getState().load()])
    return entry
  },

  listRevisions: (entryId) => ipc.listMemoryRevisions(entryId),
}))

export function selectHasMemoryAttention(entries: MemoryEntry[]): boolean {
  return entries.some((e) => e.status === "conflicted")
}
