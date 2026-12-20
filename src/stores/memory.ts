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
import { layoutGraph, type Point, type PositionedNode } from "@/features/memory/layout"
import type { LoadStatus } from "./assets"
import { useNotesStore } from "./notes"
import { useUIStore } from "./ui"

export interface MemoryGraphFocus {
  kind: MemoryNodeKind
  id: string
}

interface MemoryState {
  overview: MemoryOverview | null
  entries: MemoryEntry[]
  graph: MemoryGraphSnapshot | null
  layoutNodes: PositionedNode[]
  stablePositions: Map<string, Point>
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
  setGraphPositions: (positions: ReadonlyMap<string, Point>) => void
  resetGraphPositions: () => void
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
  prevPositions: Map<string, Point>,
  focus: MemoryGraphFocus | null
): { layoutNodes: PositionedNode[]; stablePositions: Map<string, Point> } {
  const localKey = focus ? `${focus.kind}:${focus.id}` : null
  const result = layoutGraph(graph.nodes, graph.edges, localKey ? undefined : prevPositions, localKey)
  return {
    layoutNodes: result.nodes,
    stablePositions: localKey ? prevPositions : result.positions,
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
  graph: null,
  layoutNodes: [],
  stablePositions: new Map<string, Point>(),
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
      const layout = computeGraphLayout(graph, get().stablePositions, focus)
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

  setGraphPositions: (positions) => {
    set((s) => {
      if (s.layoutNodes.length === 0) return {}
      const nextMap = new Map(s.stablePositions)
      const nextNodes = s.layoutNodes.map((n) => {
        const pt = positions.get(n.key)
        if (!pt) return n
        const rounded = { x: Math.round(pt.x), y: Math.round(pt.y) }
        if (!s.graphFocus) nextMap.set(n.key, rounded)
        return { ...n, x: rounded.x, y: rounded.y }
      })
      return { layoutNodes: nextNodes, stablePositions: nextMap }
    })
  },

  resetGraphPositions: () => {
    const { graph, graphFocus } = get()
    if (!graph) {
      set({ stablePositions: new Map() })
      return
    }
    const localKey = graphFocus ? `${graphFocus.kind}:${graphFocus.id}` : null
    const fresh = layoutGraph(graph.nodes, graph.edges, undefined, localKey)
    set({
      layoutNodes: fresh.nodes,
      stablePositions: localKey ? new Map() : fresh.positions,
    })
  },

  refresh: async (activeDetailId) => {
    const request = ++overviewRequest
    const graph = get().loadGraph(requestedFocus, requestedHops)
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
