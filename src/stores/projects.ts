import { create } from "zustand"

import type {
  Asset,
  IpcError,
  Project,
  ProjectDeleteResult,
  ProjectDiscoverRequest,
  ProjectDiscoverResult,
  ProjectInput,
  ProjectLink,
  ProjectLinkRole,
  ProjectSaveResult,
  UpdateProjectExecutionPrefRequest,
  UpdateProjectRemoteAccessRequest,
} from "@/bindings"
import { ipc, toIpcError } from "@/lib/ipc"
import { handleOf, type LoadStatus } from "./assets"
import { useDeliveryStore } from "./deliveries"
import { useMemoryStore } from "./memory"
import { useSkillStore } from "./skills"

export interface ProjectState {
  byId: Record<string, Project>
  ids: string[]
  status: LoadStatus
  error: IpcError | null
  freshIds: string[]
  verifyingIds: string[]

  flash: (ids: string[]) => void
  load: () => Promise<void>
  refresh: () => Promise<void>
  discover: (req: ProjectDiscoverRequest) => Promise<ProjectDiscoverResult>
  save: (input: ProjectInput) => Promise<ProjectSaveResult>
  update: (id: string, build: (latest: Project) => ProjectInput) => Promise<ProjectSaveResult>
  verify: (id: string) => Promise<ProjectSaveResult>
  updateRemoteAccess: (req: UpdateProjectRemoteAccessRequest) => Promise<Project>
  updateExecutionPref: (req: UpdateProjectExecutionPrefRequest) => Promise<Project>
  remove: (id: string) => Promise<ProjectDeleteResult>
  _upsert: (project: Project) => void
}

const markFresh = (set: (fn: (s: ProjectState) => Partial<ProjectState>) => void, ids: string[]) => {
  set(() => ({ freshIds: ids }))
  setTimeout(() => set((s) => (s.freshIds === ids ? { freshIds: [] } : {})), 2400)
}

export function projectToInput(project: Project): ProjectInput {
  return {
    id: project.id,
    expectedRevision: project.revision,
    name: project.name,
    summary: project.summary,
    workspaces: project.workspaces.map((w) => ({
      id: w.id,
      envId: w.envId,
      path: w.path,
      label: w.label,
    })),
    links: project.links.map((l) => ({
      id: l.id,
      assetId: l.assetId,
      scopeItemId: l.scopeItemId,
      scopeItemName: l.scopeItemName,
      scopeItemKind: l.scopeItemKind,
      domain: l.domain,
      subpath: l.subpath,
      role: l.role,
      source: l.source,
      evidence: l.evidence,
      status: l.status,
      note: l.note,
    })),
  }
}

export const useProjectStore = create<ProjectState>()((set, get) => {
  const pending = new Map<string, Promise<void>>()
  const enqueue = <T,>(id: string, run: () => Promise<T>): Promise<T> => {
    const task = (pending.get(id) ?? Promise.resolve()).then(run)
    const settled = task.then(() => undefined, () => undefined)
    pending.set(id, settled)
    void settled.then(() => {
      if (pending.get(id) === settled) pending.delete(id)
    })
    return task
  }

  const persist = async (input: ProjectInput): Promise<ProjectSaveResult> => {
    let result: ProjectSaveResult
    try {
      result = await ipc.saveProject(input)
    } catch (e) {
      throw toIpcError(e)
    }
    get()._upsert(result.project)
    useSkillStore.getState()._onCompiled(result.statuses)
    useDeliveryStore.getState()._onChanged(result)
    if (!input.id) markFresh(set, [result.project.id])
    void useMemoryStore.getState().refresh()
    return result
  }

  return {
    byId: {},
    ids: [],
    status: "idle",
    error: null,
    freshIds: [],
    verifyingIds: [],

    flash: (ids) => markFresh(set, ids),

    load: async () => {
      set({ status: "loading", error: null })
      try {
        const list = await ipc.listProjects()
        set({
          byId: Object.fromEntries(list.map((p) => [p.id, p])),
          ids: list.map((p) => p.id),
          status: "ready",
        })
      } catch (e) {
        set({ status: "error", error: toIpcError(e) })
      }
    },

    refresh: async () => {
      try {
        const list = await ipc.listProjects()
        set({
          byId: Object.fromEntries(list.map((p) => [p.id, p])),
          ids: list.map((p) => p.id),
        })
      } catch {
        // 静默刷新失败不打断当前操作
      }
    },

    discover: async (req) => {
      try {
        return await ipc.discoverProjectCandidates(req)
      } catch (e) {
        throw toIpcError(e)
      }
    },

    save: (input) => (input.id ? enqueue(input.id, () => persist(input)) : persist(input)),

    update: (id, build) =>
      enqueue(id, () => {
        const latest = get().byId[id]
        if (!latest) throw { id: "not-found" } satisfies IpcError
        return persist({ ...build(latest), id, expectedRevision: latest.revision })
      }),

    verify: (id) =>
      enqueue(id, async () => {
        set((s) => ({ verifyingIds: s.verifyingIds.includes(id) ? s.verifyingIds : [...s.verifyingIds, id] }))
        try {
          const result = await ipc.verifyProject(id)
          get()._upsert(result.project)
          useSkillStore.getState()._onCompiled(result.statuses)
          useDeliveryStore.getState()._onChanged(result)
          return result
        } catch (e) {
          throw toIpcError(e)
        } finally {
          set((s) => ({ verifyingIds: s.verifyingIds.filter((x) => x !== id) }))
        }
      }),

    updateRemoteAccess: (req) =>
      enqueue(req.projectId, async () => {
        try {
          const latest = get().byId[req.projectId]
          const project = await ipc.updateProjectRemoteAccess({
            ...req,
            expectedRevision: req.expectedRevision ?? latest?.revision,
          })
          get()._upsert(project)
          return project
        } catch (e) {
          throw toIpcError(e)
        }
      }),

    updateExecutionPref: (req) =>
      enqueue(req.projectId, async () => {
        try {
          const latest = get().byId[req.projectId]
          const project = await ipc.updateProjectExecutionPref({
            ...req,
            expectedRevision: req.expectedRevision ?? latest?.revision,
          })
          get()._upsert(project)
          return project
        } catch (e) {
          throw toIpcError(e)
        }
      }),

    remove: (id) =>
      enqueue(id, async () => {
        let result: ProjectDeleteResult
        try {
          result = await ipc.deleteProject(id)
        } catch (e) {
          throw toIpcError(e)
        }
        set((s) => {
          const byId = { ...s.byId }
          delete byId[id]
          return { byId, ids: s.ids.filter((x) => x !== id) }
        })
        useSkillStore.getState()._onCompiled(result.statuses)
        useDeliveryStore.getState()._onChanged(result)
        void useMemoryStore.getState().refresh()
        return result
      }),

    _upsert: (project) =>
      set((s) => ({
        byId: { ...s.byId, [project.id]: project },
        ids: s.ids.includes(project.id) ? s.ids : [...s.ids, project.id],
      })),
  }
})

// ---------- selectors ----------

const collator = new Intl.Collator("zh-CN", { numeric: true })

export function linkTargetLabel(link: ProjectLink, assetsById: Record<string, Asset>): string {
  if (link.domain) return link.domain
  if (link.scopeItemName) return link.subpath ? `${link.scopeItemName} (${link.subpath})` : link.scopeItemName
  return assetsById[link.assetId]?.name ?? link.assetId
}

export function matchesProjectQuery(project: Project, assetsById: Record<string, Asset>, query: string): boolean {
  const q = query.trim().toLowerCase()
  if (!q) return true
  const fields: string[] = [
    project.name,
    project.summary,
    ...project.workspaces.flatMap((w) => [w.label ?? "", w.path]),
    ...project.links
      .filter((l) => l.status !== "ignored")
      .flatMap((l) => {
        const asset = assetsById[l.assetId]
        return [
          l.domain ?? "",
          l.scopeItemName ?? "",
          l.subpath ?? "",
          l.note ?? "",
          asset?.name ?? "",
          asset ? handleOf(asset) : "",
        ]
      }),
  ]
  return fields.some((s) => s.toLowerCase().includes(q))
}

export function selectFilteredProjects(
  state: Pick<ProjectState, "byId" | "ids">,
  assetsById: Record<string, Asset>,
  query: string
): Project[] {
  return state.ids
    .map((id) => state.byId[id])
    .filter((p): p is Project => !!p && matchesProjectQuery(p, assetsById, query))
    .sort((a, b) => collator.compare(a.name, b.name) || a.id.localeCompare(b.id))
}

export function selectProjectSummary(project: Project, assetsById: Record<string, Asset>): string {
  const confirmed = project.links.filter((l) => l.status === "confirmed")
  const primary = confirmed
    .filter((l) => l.role === "domain" || l.role === "deployment")
    .map((l) => linkTargetLabel(l, assetsById))
  if (primary.length > 0) return primary.slice(0, 2).join(" · ")
  const fallback = confirmed.map((l) => linkTargetLabel(l, assetsById))
  if (fallback.length > 0) return fallback.slice(0, 2).join(" · ")
  const workspaces = project.workspaces.map((w) => w.label || w.path)
  if (workspaces.length > 0) return workspaces.slice(0, 2).join(" · ")
  return ""
}

export interface ProjectIssues {
  pendingCandidates: number
  brokenLinks: number
  brokenWorkspaces: number
}

export function selectProjectIssues(project: Project): ProjectIssues {
  return {
    pendingCandidates: project.links.filter((l) => l.status === "candidate").length,
    brokenLinks: project.links.filter((l) => l.status === "confirmed" && l.verification !== "valid").length,
    brokenWorkspaces: project.workspaces.filter((w) => w.status !== "ok").length,
  }
}

export function selectProjectsForAsset(
  state: Pick<ProjectState, "byId" | "ids">,
  assetId: string
): { project: Project; roles: ProjectLinkRole[] }[] {
  const out: { project: Project; roles: ProjectLinkRole[] }[] = []
  for (const id of state.ids) {
    const project = state.byId[id]
    if (!project) continue
    const roles: ProjectLinkRole[] = []
    for (const link of project.links) {
      if (link.status === "confirmed" && link.assetId === assetId && !roles.includes(link.role)) {
        roles.push(link.role)
      }
    }
    if (roles.length > 0) out.push({ project, roles })
  }
  return out.sort((a, b) => collator.compare(a.project.name, b.project.name) || a.project.id.localeCompare(b.project.id))
}
