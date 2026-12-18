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
  graphStatus: LoadStatus
  graphError: IpcError | null
  detailById: Record<string, MemoryEntryDetail>
  status: LoadStatus
  error: IpcError | null
  maintaining: boolean

  load: () => Promise<void>
  loadGraph: (focus?: MemoryGraphFocus | null) => Promise<MemoryGraphSnapshot | null>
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

export const useMemoryStore = create<MemoryState>()((set, get) => ({
  overview: null,
  entries: [],
  graph: null,
  layoutNodes: [],
  stablePositions: new Map<string, Point>(),
  graphFocus: null,
  graphStatus: "idle",
  graphError: null,
  detailById: {},
  status: "idle",
  error: null,
  maintaining: false,

  load: async () => {
    set({ status: "loading", graphStatus: "loading", error: null, graphError: null })
    try {
      const [overview, graph] = await Promise.all([ipc.getMemoryOverview(), ipc.getMemoryGraph()])
      const { layoutNodes, stablePositions } = computeGraphLayout(graph, get().stablePositions, null)
      set({
        overview,
        entries: overview.entries,
        graph,
        layoutNodes,
        stablePositions,
        graphFocus: null,
        status: "ready",
        graphStatus: "ready",
        error: null,
        graphError: null,
      })
    } catch (e) {
      const err = toIpcError(e)
      set({ status: "error", graphStatus: "error", error: err, graphError: err })
    }
  },

  loadGraph: async (focus = null) => {
    set({ graphStatus: "loading", graphError: null })
    try {
      const graph = await ipc.getMemoryGraph(focus?.kind, focus?.id)
      const { layoutNodes, stablePositions } = computeGraphLayout(graph, get().stablePositions, focus)
      set({ graph, layoutNodes, stablePositions, graphFocus: focus, graphStatus: "ready", graphError: null })
      return graph
    } catch (e) {
      const err = toIpcError(e)
      if (focus && err.id === "not-found") {
        // 局部聚焦的目标已被删除或撤权，自动退回全图
        try {
          const full = await ipc.getMemoryGraph()
          const { layoutNodes, stablePositions } = computeGraphLayout(full, get().stablePositions, null)
          set({ graph: full, layoutNodes, stablePositions, graphFocus: null, graphStatus: "ready", graphError: null })
          return full
        } catch (fallbackErr) {
          set({ graphStatus: "error", graphError: toIpcError(fallbackErr) })
          return null
        }
      }
      set({ graphStatus: "error", graphError: err })
      return null
    }
  },

  refresh: async (activeDetailId) => {
    try {
      let focus = get().graphFocus
      const [overview, graph] = await Promise.all([
        ipc.getMemoryOverview(),
        ipc.getMemoryGraph(focus?.kind, focus?.id).catch(async (e) => {
          if (focus && toIpcError(e).id === "not-found") {
            focus = null
            set({ graphFocus: null })
            return ipc.getMemoryGraph()
          }
          throw e
        }),
      ])
      const { layoutNodes, stablePositions } = computeGraphLayout(graph, get().stablePositions, focus)
      const validIds = new Set(overview.entries.map((e) => e.id))
      const nextDetails: Record<string, MemoryEntryDetail> = {}
      for (const [id, detail] of Object.entries(get().detailById)) {
        if (validIds.has(id)) nextDetails[id] = detail
      }
      set({
        overview,
        entries: overview.entries,
        graph,
        layoutNodes,
        stablePositions,
        detailById: nextDetails,
        status: "ready",
        graphStatus: "ready",
        error: null,
        graphError: null,
      })
      const refreshId = activeDetailId ?? Object.keys(nextDetails)[0]
      if (refreshId && validIds.has(refreshId)) {
        void get()
          .loadDetail(refreshId)
          .catch(() => undefined)
      }
    } catch {
      // 静默刷新失败不打断用户当前界面
    }
  },

  loadDetail: async (entryId) => {
    try {
      const detail = await ipc.getMemoryDetail(entryId)
      set((s) => ({ detailById: { ...s.detailById, [entryId]: detail } }))
      return detail
    } catch (e) {
      const err = toIpcError(e)
      if (err.id === "not-found") {
        set((s) => {
          const next = { ...s.detailById }
          delete next[entryId]
          return { detailById: next }
        })
      }
      throw err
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
      const focus = get().graphFocus
      const graph = await ipc.getMemoryGraph(focus?.kind, focus?.id).catch(() => get().graph)
      const computed = graph ? computeGraphLayout(graph, get().stablePositions, focus) : null
      set({
        overview,
        entries: overview.entries,
        graph,
        ...(computed ?? {}),
        status: "ready",
        graphStatus: graph ? "ready" : get().graphStatus,
        error: null,
      })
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
