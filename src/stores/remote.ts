// P12a–b 远程接入与按客户端授权 Store（PRD §3.6、F-313、§8.8.4）
import { create } from "zustand"

import type {
  CopyDirectUrlResult,
  CreateDirectUrlRequest,
  CreateRemoteClientRequest,
  CreateRemoteClientResult,
  IpcError,
  RemoteAssetGrant,
  RemoteClient,
  RemoteConfigPatch,
  RemoteOverview,
  RemoteProjectGrant,
  RemoteRevokeAllResult,
  ResetDirectUrlResult,
  SetAssetRemoteGrantRequest,
  TestRemoteClientResult,
  UpdateRemoteClientGrantsRequest,
} from "@/bindings"
import { ipc, toIpcError } from "@/lib/ipc"
import type { LoadStatus } from "./assets"

export interface AssetRemoteSummary {
  clients: RemoteClient[]
  anyChange: boolean
  anyDangerous: boolean
}

export function hasAnyAssetGrant(grant?: RemoteAssetGrant | null): boolean {
  if (!grant) return false
  return grant.allowRead || grant.allowQuery || grant.allowChange || grant.allowDangerous
}

export function hasAnyProjectGrant(grant?: RemoteProjectGrant | null): boolean {
  if (!grant) return false
  return (
    grant.allowMetadata ||
    grant.allowMemory ||
    grant.allowHandoff ||
    grant.allowWsRead ||
    grant.allowWsEdit ||
    grant.allowWsExec ||
    grant.allowDelegate
  )
}

export function formatMaskedDirectUrl(baseUrl: string | undefined, tokenPrefix?: string): string | undefined {
  if (!baseUrl || !baseUrl.startsWith("https://")) return undefined
  const clean = baseUrl.replace(/\/+$/, "")
  const prefix = tokenPrefix && tokenPrefix.length > 0 ? tokenPrefix : "clm_••••"
  return `${clean}/mcp/${prefix}••••••••`
}

export function selectProjectRemoteClients(clients: RemoteClient[], projectId: string): RemoteClient[] {
  return clients.filter(
    (c) => !c.revoked && c.projectGrants.some((g) => g.projectId === projectId && hasAnyProjectGrant(g))
  )
}

/** 计算单个资源的远程授权摘要：只统计未撤销且至少拥有一项授权的客户端 */
export function selectAssetRemoteSummary(clients: RemoteClient[], assetId: string): AssetRemoteSummary {
  const matched: RemoteClient[] = []
  let anyChange = false
  let anyDangerous = false
  for (const client of clients) {
    if (client.revoked) continue
    const g = client.assetGrants.find((item) => item.assetId === assetId && hasAnyAssetGrant(item))
    if (!g) continue
    matched.push(client)
    if (g.allowChange) anyChange = true
    if (g.allowDangerous) anyDangerous = true
  }
  return { clients: matched, anyChange, anyDangerous }
}

/** 判定单个资源的远程授权是否属于首次开放或权限扩大（前端据此要求明确确认，后端同样强校验） */
export function isAssetGrantExpanding(
  prev: RemoteAssetGrant | undefined,
  next: RemoteAssetGrant | undefined
): boolean {
  if (!next || !hasAnyAssetGrant(next)) return false
  if (!prev || !hasAnyAssetGrant(prev)) return true
  return (
    (next.allowRead && !prev.allowRead) ||
    (next.allowQuery && !prev.allowQuery) ||
    (next.allowChange && !prev.allowChange) ||
    (next.allowDangerous && !prev.allowDangerous) ||
    (next.includeFutureScope && !prev.includeFutureScope) ||
    (next.returnScope === "full" && prev.returnScope === "summary-only")
  )
}

/** 判定客户端整体授权变更是否属于首次开放或范围扩大 */
export function isClientGrantsExpanding(
  client: RemoteClient,
  nextAssets: RemoteAssetGrant[],
  nextProjects: RemoteProjectGrant[]
): boolean {
  for (const ng of nextAssets) {
    const prev = client.assetGrants.find((g) => g.assetId === ng.assetId)
    if (isAssetGrantExpanding(prev, ng)) return true
  }
  for (const np of nextProjects) {
    if (!hasAnyProjectGrant(np)) continue
    const prev = client.projectGrants.find((g) => g.projectId === np.projectId)
    if (!prev || !hasAnyProjectGrant(prev)) return true
    if (
      (np.allowMetadata && !prev.allowMetadata) ||
      (np.allowMemory && !prev.allowMemory) ||
      (np.allowHandoff && !prev.allowHandoff) ||
      (np.allowWsRead && !prev.allowWsRead) ||
      (np.allowWsEdit && !prev.allowWsEdit) ||
      (np.allowWsExec && !prev.allowWsExec) ||
      (np.allowDelegate && !prev.allowDelegate) ||
      (!np.delegateOnly && prev.delegateOnly) ||
      (np.returnScope === "full" && prev.returnScope === "summary-only")
    ) {
      return true
    }
  }
  return false
}

interface RemoteState {
  overview: RemoteOverview | null
  status: LoadStatus
  error: IpcError | null
  busy: boolean

  load: () => Promise<void>
  refresh: () => Promise<void>
  updateConfig: (patch: RemoteConfigPatch) => Promise<RemoteOverview>
  downloadCloudflared: () => Promise<RemoteOverview>
  startServer: () => Promise<RemoteOverview>
  stopServer: () => Promise<RemoteOverview>
  createClient: (req: CreateRemoteClientRequest) => Promise<CreateRemoteClientResult>
  createDirectUrl: (req: CreateDirectUrlRequest) => Promise<RemoteClient>
  copyDirectUrl: (clientId: string) => Promise<CopyDirectUrlResult>
  resetDirectUrl: (clientId: string) => Promise<ResetDirectUrlResult>
  updateClientGrants: (req: UpdateRemoteClientGrantsRequest) => Promise<RemoteClient>
  setAssetGrant: (req: SetAssetRemoteGrantRequest) => Promise<RemoteClient>
  testClient: (clientId: string) => Promise<TestRemoteClientResult>
  revokeClient: (clientId: string) => Promise<RemoteClient>
  revokeAllTokens: () => Promise<RemoteRevokeAllResult>
}

export const useRemoteStore = create<RemoteState>()((set, get) => ({
  overview: null,
  status: "idle",
  error: null,
  busy: false,

  load: async () => {
    set({ status: "loading", error: null })
    try {
      const overview = await ipc.getRemoteOverview()
      set({ overview, status: "ready", error: null })
    } catch (e) {
      set({ status: "error", error: toIpcError(e) })
    }
  },

  refresh: async () => {
    try {
      const overview = await ipc.getRemoteOverview()
      set({ overview, status: "ready", error: null })
    } catch {
      // 静默刷新不打断用户当前页面
    }
  },

  updateConfig: async (patch) => {
    set({ busy: true })
    try {
      const overview = await ipc.updateRemoteConfig(patch)
      set({ overview, status: "ready", error: null })
      return overview
    } catch (e) {
      throw toIpcError(e)
    } finally {
      set({ busy: false })
    }
  },

  downloadCloudflared: async () => {
    set({ busy: true })
    try {
      const overview = await ipc.downloadCloudflared()
      set({ overview, status: "ready", error: null })
      return overview
    } catch (e) {
      throw toIpcError(e)
    } finally {
      set({ busy: false })
    }
  },

  startServer: async () => {
    set({ busy: true })
    try {
      const overview = await ipc.startRemoteServer()
      set({ overview, status: "ready", error: null })
      return overview
    } catch (e) {
      throw toIpcError(e)
    } finally {
      set({ busy: false })
    }
  },

  stopServer: async () => {
    set({ busy: true })
    try {
      const overview = await ipc.stopRemoteServer()
      set({ overview, status: "ready", error: null })
      return overview
    } catch (e) {
      throw toIpcError(e)
    } finally {
      set({ busy: false })
    }
  },

  createClient: async (req) => {
    try {
      const result = await ipc.createRemoteClient(req)
      await get().refresh()
      return result
    } catch (e) {
      throw toIpcError(e)
    }
  },

  createDirectUrl: async (req) => {
    set({ busy: true })
    try {
      const client = await ipc.createRemoteDirectUrl(req)
      await get().refresh()
      return client
    } catch (e) {
      throw toIpcError(e)
    } finally {
      set({ busy: false })
    }
  },

  copyDirectUrl: async (clientId) => {
    try {
      const result = await ipc.copyRemoteDirectUrl(clientId)
      void get().refresh()
      return result
    } catch (e) {
      throw toIpcError(e)
    }
  },

  resetDirectUrl: async (clientId) => {
    set({ busy: true })
    try {
      const result = await ipc.resetRemoteDirectUrl(clientId)
      await get().refresh()
      return result
    } catch (e) {
      throw toIpcError(e)
    } finally {
      set({ busy: false })
    }
  },

  updateClientGrants: async (req) => {
    try {
      const client = await ipc.updateRemoteClientGrants(req)
      await get().refresh()
      return client
    } catch (e) {
      throw toIpcError(e)
    }
  },

  setAssetGrant: async (req) => {
    try {
      const client = await ipc.setAssetRemoteGrant(req)
      await get().refresh()
      return client
    } catch (e) {
      throw toIpcError(e)
    }
  },

  testClient: async (clientId) => {
    try {
      const result = await ipc.testRemoteClient(clientId)
      await get().refresh()
      return result
    } catch (e) {
      throw toIpcError(e)
    }
  },

  revokeClient: async (clientId) => {
    try {
      const client = await ipc.revokeRemoteClient(clientId)
      await get().refresh()
      return client
    } catch (e) {
      throw toIpcError(e)
    }
  },

  revokeAllTokens: async () => {
    set({ busy: true })
    try {
      const result = await ipc.revokeAllRemoteTokens()
      await get().refresh()
      return result
    } catch (e) {
      throw toIpcError(e)
    } finally {
      set({ busy: false })
    }
  },
}))
