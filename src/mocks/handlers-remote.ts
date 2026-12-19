// Mock 命令：P12a–b 远程接入、托管 cloudflared 隧道与按客户端授权
import { emit } from "@tauri-apps/api/event"

import type {
  CopyDirectUrlResult,
  CreateDirectUrlRequest,
  CreateRemoteClientRequest,
  CreateRemoteClientResult,
  RemoteClient,
  RemoteConfigPatch,
  RemoteOverview,
  RemoteRevokeAllResult,
  ResetDirectUrlResult,
  SetAssetRemoteGrantRequest,
  TestRemoteClientResult,
  UpdateRemoteClientGrantsRequest,
} from "@/bindings"
import {
  formatMaskedDirectUrl,
  hasAnyAssetGrant,
  hasAnyProjectGrant,
  isAssetGrantExpanding,
  isClientGrantsExpanding,
} from "@/stores/remote"
import { emitHubChanged } from "./handlers-hub"
import { db, fail, logActivity, newId, now } from "./state"

function remoteOverview(): RemoteOverview {
  return {
    config: db.remoteConfig,
    status: db.remoteStatus,
    clients: db.remoteClients,
    deviceId: "local",
    deviceLabel: "本机",
  }
}

function emitRemoteChanged() {
  db.remoteStatus.revision += 1
  db.remoteStatus.checkedAt = now()
  void emit("remote://changed", { revision: db.remoteStatus.revision })
}

function genDirectSecret(): { secret: string; prefix: string } {
  const rand = `${Math.random().toString(36).slice(2, 10)}${Math.random().toString(36).slice(2, 10)}${Date.now().toString(36)}`
  const secret = `clm_${rand}`
  return { secret, prefix: secret.slice(0, 8) }
}

function ensureDefaultDirectUrl() {
  const hasActive = db.remoteClients.some((c) => !c.revoked && c.authMethod === "direct-url")
  if (hasActive) return
  const ts = now()
  const id = newId("rc")
  const { secret, prefix } = genDirectSecret()
  db.directUrlSecrets.set(id, secret)
  db.remoteClients.unshift({
    id,
    name: "默认专属地址",
    preset: "custom",
    authMethod: "direct-url",
    isDefault: true,
    tokenPrefix: prefix,
    revoked: false,
    capabilities: {
      verified: false,
      supportsElicitation: false,
      supportsCards: false,
      supportsStreaming: false,
      supportsNotifications: false,
    },
    assetGrants: [],
    projectGrants: [],
    revision: 1,
    createdAt: ts,
    updatedAt: ts,
  })
  logActivity({ kind: "remote", messageId: "remote-direct-url-created", params: { name: "默认专属地址", prefix }, ok: true })
}

function startRemoteServer(): RemoteOverview {
  if (!db.remoteStatus.cloudflared.installed) fail("tunnel-binary-missing")
  if (db.remoteConfig.tunnelMode === "named" && !db.remoteConfig.namedTunnelTokenConfigured) {
    fail("tunnel-config-invalid")
  }
  const port = db.remoteConfig.publicPort || 47921
  let url: string
  let publicUrlChanged = db.remoteStatus.publicUrlChanged
  if (db.remoteConfig.tunnelMode === "named" && db.remoteConfig.namedTunnelHostname) {
    url = `https://${db.remoteConfig.namedTunnelHostname}`
    publicUrlChanged = false
  } else {
    db.quickTunnelCounter += 1
    url =
      db.quickTunnelCounter <= 1
        ? "https://quiet-steel-demo.trycloudflare.com"
        : `https://quiet-steel-${db.quickTunnelCounter}.trycloudflare.com`
    if (db.quickTunnelCounter > 1) {
      publicUrlChanged = true
    }
  }
  db.remoteStatus = {
    ...db.remoteStatus,
    running: true,
    listenAddr: `127.0.0.1:${port}`,
    publicUrl: url,
    publicUrlChanged,
    tunnelState: "running",
    tunnelErrorId: undefined,
    reconnectAttempt: 0,
    nextRetrySec: undefined,
  }
  logActivity({ kind: "remote", messageId: "tunnel-connected", params: { url }, ok: true })
  emitRemoteChanged()
  return remoteOverview()
}

function stopRemoteServer(): RemoteOverview {
  db.remoteStatus = {
    ...db.remoteStatus,
    running: false,
    listenAddr: undefined,
    publicUrl: undefined,
    tunnelState: "stopped",
    tunnelErrorId: undefined,
    reconnectAttempt: 0,
    nextRetrySec: undefined,
  }
  emitRemoteChanged()
  return remoteOverview()
}

function updateRemoteConfig(patch: RemoteConfigPatch): RemoteOverview {
  if (patch.expectedRevision !== undefined && patch.expectedRevision !== db.remoteConfig.revision) {
    fail("remote-stale")
  }
  const wasEnabled = db.remoteConfig.enabled
  const nextRunningMode = patch.runningMode ?? db.remoteConfig.runningMode
  const nextMode = patch.tunnelMode ?? db.remoteConfig.tunnelMode
  const nextHostname =
    patch.namedTunnelHostname !== undefined
      ? patch.namedTunnelHostname.trim().replace(/^https?:\/\//i, "").replace(/\/.*$/, "") || undefined
      : db.remoteConfig.namedTunnelHostname
  const nextTokenConfigured =
    patch.namedTunnelToken !== undefined
      ? patch.namedTunnelToken.trim().length > 0
      : db.remoteConfig.namedTunnelTokenConfigured
  if (nextMode === "named" && (!nextHostname || !nextTokenConfigured)) {
    fail("tunnel-config-invalid")
  }

  const tunnelChanged =
    (patch.publicPort !== undefined && patch.publicPort !== db.remoteConfig.publicPort) ||
    nextMode !== db.remoteConfig.tunnelMode ||
    nextHostname !== db.remoteConfig.namedTunnelHostname ||
    patch.namedTunnelToken !== undefined

  db.remoteConfig.runningMode = nextRunningMode
  db.remoteConfig.tunnelMode = nextMode
  db.remoteConfig.namedTunnelHostname = nextHostname
  if (patch.namedTunnelToken !== undefined) {
    if (patch.namedTunnelToken.trim()) {
      db.namedTunnelToken = patch.namedTunnelToken.trim()
      db.remoteConfig.namedTunnelTokenConfigured = true
    } else {
      db.namedTunnelToken = null
      db.remoteConfig.namedTunnelTokenConfigured = false
    }
  }
  if (patch.publicPort !== undefined) db.remoteConfig.publicPort = patch.publicPort
  if (patch.allowUnauthenticatedInitialize !== undefined) {
    db.remoteConfig.allowUnauthenticatedInitialize = patch.allowUnauthenticatedInitialize
  }
  if (patch.enabled !== undefined) db.remoteConfig.enabled = patch.enabled
  db.remoteConfig.revision += 1

  if (db.remoteConfig.enabled !== wasEnabled) {
    logActivity({
      kind: "remote",
      messageId: db.remoteConfig.enabled ? "remote-enabled" : "remote-disabled",
      ok: true,
    })
  }
  if (db.remoteConfig.enabled) {
    ensureDefaultDirectUrl()
    if (db.remoteConfig.runningMode === "self-hosted-hub") {
      db.remoteStatus.publicUrlChanged = false
      if (db.remoteStatus.running) return stopRemoteServer()
    } else if (!db.remoteStatus.running || tunnelChanged) {
      if (db.remoteConfig.tunnelMode === "named") {
        db.remoteStatus.publicUrlChanged = false
      }
      if (db.remoteConfig.tunnelMode === "quick" || db.remoteConfig.namedTunnelTokenConfigured) {
        return startRemoteServer()
      }
    }
  } else if (db.remoteStatus.running) {
    return stopRemoteServer()
  }
  emitRemoteChanged()
  return remoteOverview()
}

function downloadCloudflared(): RemoteOverview {
  db.remoteStatus.cloudflared = {
    installed: true,
    path: "C:\\Users\\me\\.cloudlink\\bin\\cloudflared.exe",
    version: "cloudflared 2026.2.1",
    managed: true,
    downloading: false,
  }
  emitRemoteChanged()
  return remoteOverview()
}

function createRemoteClient(req: CreateRemoteClientRequest): CreateRemoteClientResult {
  const name = req.name.trim()
  if (!name) fail("settings-invalid")
  const ts = now()
  const id = newId("rc")
  const bearerToken = req.authMethod === "bearer" ? `clk_${Math.random().toString(36).slice(2, 10)}_${id}` : undefined
  const pairingCode = req.authMethod === "oauth-pkce" ? `pair_${Math.random().toString(36).slice(2, 8).toUpperCase()}` : undefined
  const client: RemoteClient = {
    id,
    name,
    preset: req.preset,
    authMethod: req.authMethod,
    isDefault: false,
    tokenPrefix: bearerToken?.slice(0, 8),
    oauthClientId: req.authMethod === "oauth-pkce" ? `oauth_${id}` : undefined,
    revoked: false,
    capabilities: {
      verified: false,
      supportsElicitation: false,
      supportsCards: false,
      supportsStreaming: false,
      supportsNotifications: false,
    },
    assetGrants: [],
    projectGrants: [],
    revision: 1,
    createdAt: ts,
    updatedAt: ts,
  }
  db.remoteClients.unshift(client)
  logActivity({ kind: "remote", messageId: "remote-client-created", params: { name }, ok: true })
  emitRemoteChanged()
  const base =
    db.remoteConfig.runningMode === "self-hosted-hub" && db.hubConfig.hubUrl
      ? db.hubConfig.hubUrl
      : db.remoteStatus.publicUrl ?? (db.remoteStatus.listenAddr ? `http://${db.remoteStatus.listenAddr}` : undefined)
  return {
    client,
    bearerToken,
    pairingCode,
    mcpUrl: base ? `${base}/mcp` : undefined,
    oauthMetadataUrl: base ? `${base}/.well-known/oauth-protected-resource` : undefined,
  }
}

function createRemoteDirectUrl(req: CreateDirectUrlRequest): RemoteClient {
  const name = req.name.trim()
  if (!name || name.length > 80) fail("settings-invalid")
  const ts = now()
  const id = newId("rc")
  const { secret, prefix } = genDirectSecret()
  db.directUrlSecrets.set(id, secret)
  const client: RemoteClient = {
    id,
    name,
    preset: "custom",
    authMethod: "direct-url",
    isDefault: false,
    tokenPrefix: prefix,
    revoked: false,
    capabilities: {
      verified: false,
      supportsElicitation: false,
      supportsCards: false,
      supportsStreaming: false,
      supportsNotifications: false,
    },
    assetGrants: [],
    projectGrants: [],
    revision: 1,
    createdAt: ts,
    updatedAt: ts,
  }
  db.remoteClients.unshift(client)
  logActivity({ kind: "remote", messageId: "remote-direct-url-created", params: { name, prefix }, ok: true })
  emitRemoteChanged()
  return client
}

function copyRemoteDirectUrl(clientId: string): CopyDirectUrlResult {
  const client = db.remoteClients.find((c) => c.id === clientId) ?? fail("not-found")
  if (client.revoked) fail("scope-denied")
  if (client.authMethod !== "direct-url") fail("settings-invalid")
  const base =
    db.remoteConfig.runningMode === "self-hosted-hub"
      ? db.hubConfig.enabled && db.hubConfig.hubUrl?.startsWith("https://")
        ? db.hubConfig.hubUrl
        : undefined
      : db.remoteStatus.running &&
          db.remoteStatus.tunnelState === "running" &&
          db.remoteStatus.publicUrl?.startsWith("https://")
        ? db.remoteStatus.publicUrl
        : undefined
  if (!base) return fail("remote-public-url-unavailable")
  const secret = db.directUrlSecrets.get(client.id) ?? fail("not-found")
  if (db.remoteStatus.publicUrlChanged) {
    db.remoteStatus.publicUrlChanged = false
    emitRemoteChanged()
  }
  const clean = base.replace(/\/+$/, "")
  return {
    url: `${clean}/mcp/${secret}`,
    clientId: client.id,
    maskedUrl: formatMaskedDirectUrl(clean, client.tokenPrefix) ?? `${clean}/mcp/clm_••••`,
  }
}

function resetRemoteDirectUrl(clientId: string): ResetDirectUrlResult {
  const client = db.remoteClients.find((c) => c.id === clientId) ?? fail("not-found")
  if (client.revoked) fail("scope-denied")
  if (client.authMethod !== "direct-url") fail("settings-invalid")
  const { secret, prefix } = genDirectSecret()
  db.directUrlSecrets.set(client.id, secret)
  client.tokenPrefix = prefix
  client.revision += 1
  client.updatedAt = now()
  let hubSyncPending = false
  if (db.hubConfig.hubId && db.hubConfig.pairingConfigured) {
    hubSyncPending = db.hubStatus.connectionState !== "connected"
    client.hubSyncState = hubSyncPending ? "pending-sync" : "synced"
    emitHubChanged()
  }
  logActivity({ kind: "remote", messageId: "remote-direct-url-reset", params: { name: client.name, prefix, pending: String(hubSyncPending) }, ok: !hubSyncPending })
  emitRemoteChanged()
  return { client, hubSyncPending }
}

function updateRemoteClientGrants(req: UpdateRemoteClientGrantsRequest): RemoteClient {
  const client = db.remoteClients.find((c) => c.id === req.clientId) ?? fail("not-found")
  if (client.revoked) fail("scope-denied")
  if (req.expectedRevision !== undefined && req.expectedRevision !== client.revision) fail("remote-stale")
  if (isClientGrantsExpanding(client, req.assetGrants, req.projectGrants) && !req.confirmedScopeExpansion) {
    fail("remote-scope-confirmation-required")
  }
  client.assetGrants = req.assetGrants.filter(hasAnyAssetGrant)
  client.projectGrants = req.projectGrants.filter(hasAnyProjectGrant)
  client.revision += 1
  client.updatedAt = now()
  logActivity({ kind: "remote", messageId: "remote-client-updated", params: { name: client.name }, ok: true })
  emitRemoteChanged()
  return client
}

function setAssetRemoteGrant(req: SetAssetRemoteGrantRequest): RemoteClient {
  const client = db.remoteClients.find((c) => c.id === req.clientId) ?? fail("not-found")
  if (client.revoked) fail("scope-denied")
  if (req.expectedRevision !== undefined && req.expectedRevision !== client.revision) fail("remote-stale")
  const prev = client.assetGrants.find((g) => g.assetId === req.assetId)
  if (isAssetGrantExpanding(prev, req.grant) && !req.confirmedScopeExpansion) {
    fail("remote-scope-confirmation-required")
  }
  client.assetGrants = client.assetGrants.filter((g) => g.assetId !== req.assetId)
  if (req.grant && hasAnyAssetGrant(req.grant)) {
    client.assetGrants.push({ ...req.grant, assetId: req.assetId })
  }
  client.revision += 1
  client.updatedAt = now()
  logActivity({ kind: "remote", messageId: "remote-client-updated", params: { name: client.name }, ok: true })
  emitRemoteChanged()
  return client
}

function testRemoteClient(clientId: string): TestRemoteClientResult {
  const client = db.remoteClients.find((c) => c.id === clientId) ?? fail("not-found")
  const ts = now()
  const localServerOk = db.remoteStatus.running && !client.revoked
  const tunnelRunning =
    localServerOk && db.remoteStatus.tunnelState === "running" && !!db.remoteStatus.publicUrl
  // 绝不因本机 /health 伪造 client.capabilities.verified：仅反映真实 MCP initialize 握手状态
  const clientHandshakeVerified = client.capabilities.verified
  const ok = localServerOk && tunnelRunning && clientHandshakeVerified
  const errorId = client.revoked
    ? "remote-unauthorized"
    : !localServerOk
      ? "remote-disabled"
      : !tunnelRunning
        ? "tunnel-not-running"
        : !clientHandshakeVerified
          ? "client-handshake-pending"
          : undefined
  client.lastTestOk = ok
  client.lastTestAt = ts
  client.lastTestErrorId = errorId
  client.updatedAt = ts
  logActivity({ kind: "remote", messageId: "remote-client-tested", params: { name: client.name }, ok })
  emitRemoteChanged()
  return {
    ok,
    localServerOk,
    tunnelRunning,
    clientHandshakeVerified,
    statusCode: localServerOk ? 200 : undefined,
    latencyMs: localServerOk ? 38 : 0,
    capabilities: client.capabilities,
    errorId,
    checkedAt: ts,
  }
}

function revokeRemoteClient(clientId: string): RemoteClient {
  const client = db.remoteClients.find((c) => c.id === clientId) ?? fail("not-found")
  const ts = now()
  client.revoked = true
  client.revokedAt = ts
  client.assetGrants = []
  client.projectGrants = []
  client.revision += 1
  client.updatedAt = ts
  if (client.authMethod === "direct-url") {
    db.directUrlSecrets.delete(client.id)
  }
  if (db.hubConfig.hubId && db.hubConfig.pairingConfigured) {
    client.hubSyncState = db.hubStatus.connectionState === "connected" ? "synced" : "pending-sync"
    emitHubChanged()
  }
  logActivity({ kind: "remote", messageId: "remote-client-revoked", params: { name: client.name }, ok: true })
  emitRemoteChanged()
  return client
}

function revokeAllRemoteTokens(): RemoteRevokeAllResult {
  const ts = now()
  let revokedClients = 0
  for (const c of db.remoteClients) {
    if (!c.revoked) {
      c.revoked = true
      c.revokedAt = ts
      c.assetGrants = []
      c.projectGrants = []
      c.revision += 1
      c.updatedAt = ts
      if (c.authMethod === "direct-url") {
        db.directUrlSecrets.delete(c.id)
      }
      if (db.hubConfig.hubId && db.hubConfig.pairingConfigured) {
        c.hubSyncState = db.hubStatus.connectionState === "connected" ? "synced" : "pending-sync"
      }
      revokedClients += 1
    }
  }
  const revokedTokens = revokedClients * 2
  db.remoteConfig.revision += 1
  logActivity({
    kind: "remote",
    messageId: "remote-tokens-rotated",
    params: { clients: revokedClients, tokens: revokedTokens },
    ok: true,
  })
  emitRemoteChanged()
  return { revokedClients, revokedTokens, configRevision: db.remoteConfig.revision }
}

type Args = Record<string, unknown>

export const remoteHandlers: Record<string, (a: Args) => unknown> = {
  get_remote_overview: () => remoteOverview(),
  update_remote_config: (a) => updateRemoteConfig(a.patch as RemoteConfigPatch),
  download_cloudflared: () => downloadCloudflared(),
  start_remote_server: () => startRemoteServer(),
  stop_remote_server: () => stopRemoteServer(),
  create_remote_client: (a) => createRemoteClient(a.req as CreateRemoteClientRequest),
  create_remote_direct_url: (a) => createRemoteDirectUrl(a.req as CreateDirectUrlRequest),
  copy_remote_direct_url: (a) => copyRemoteDirectUrl(a.clientId as string),
  reset_remote_direct_url: (a) => resetRemoteDirectUrl(a.clientId as string),
  update_remote_client_grants: (a) => updateRemoteClientGrants(a.req as UpdateRemoteClientGrantsRequest),
  set_asset_remote_grant: (a) => setAssetRemoteGrant(a.req as SetAssetRemoteGrantRequest),
  test_remote_client: (a) => testRemoteClient(a.clientId as string),
  revoke_remote_client: (a) => revokeRemoteClient(a.clientId as string),
  revoke_all_remote_tokens: () => revokeAllRemoteTokens(),
}
