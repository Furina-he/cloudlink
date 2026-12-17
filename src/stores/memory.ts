// P11c 分层共享记忆 Store（PRD §3.5、§3.6、F-312、§8.8.3）
// 记忆编辑、回退、删除与旧笔记并入全部免重新编译 Skill。
import { create } from "zustand"

import type {
  IpcError,
  MemoryEntry,
  MemoryEntryInput,
  MemoryMaintenanceRequest,
  MemoryOverview,
  MemoryRevertRequest,
  MemoryRevision,
  PromoteLegacyNoteRequest,
} from "@/bindings"
import { ipc, toIpcError } from "@/lib/ipc"
import type { LoadStatus } from "./assets"
import { useNotesStore } from "./notes"

interface MemoryState {
  overview: MemoryOverview | null
  entries: MemoryEntry[]
  status: LoadStatus
  error: IpcError | null
  maintaining: boolean

  load: () => Promise<void>
  refresh: () => Promise<void>
  save: (input: MemoryEntryInput) => Promise<MemoryEntry>
  revert: (req: MemoryRevertRequest) => Promise<MemoryEntry>
  remove: (id: string, expectedRevision?: number) => Promise<void>
  maintain: (req?: MemoryMaintenanceRequest) => Promise<MemoryOverview>
  promoteLegacyNote: (req: PromoteLegacyNoteRequest) => Promise<MemoryEntry>
  listRevisions: (entryId: string) => Promise<MemoryRevision[]>
}

export const useMemoryStore = create<MemoryState>()((set, get) => ({
  overview: null,
  entries: [],
  status: "idle",
  error: null,
  maintaining: false,

  load: async () => {
    set({ status: "loading", error: null })
    try {
      const overview = await ipc.getMemoryOverview()
      set({ overview, entries: overview.entries, status: "ready", error: null })
    } catch (e) {
      set({ status: "error", error: toIpcError(e) })
    }
  },

  refresh: async () => {
    try {
      const overview = await ipc.getMemoryOverview()
      set({ overview, entries: overview.entries, status: "ready", error: null })
    } catch {
      // 静默刷新失败不打断用户当前界面
    }
  },

  save: async (input) => {
    const saved = await ipc.saveMemoryEntry(input)
    await get().refresh()
    return saved
  },

  revert: async (req) => {
    const reverted = await ipc.revertMemoryEntry(req)
    await get().refresh()
    return reverted
  },

  remove: async (id, expectedRevision) => {
    await ipc.deleteMemoryEntry(id, expectedRevision)
    await get().refresh()
  },

  maintain: async (req) => {
    set({ maintaining: true })
    try {
      const overview = await ipc.runMemoryMaintenance(req)
      set({ overview, entries: overview.entries, status: "ready", error: null })
      return overview
    } finally {
      set({ maintaining: false })
    }
  },

  promoteLegacyNote: async (req) => {
    const entry = await ipc.promoteLegacyNote(req)
    await Promise.allSettled([get().refresh(), useNotesStore.getState().load()])
    return entry
  },

  listRevisions: (entryId) => ipc.listMemoryRevisions(entryId),
}))

export function selectHasMemoryAttention(entries: MemoryEntry[]): boolean {
  return entries.some((e) => e.status === "conflicted")
}
