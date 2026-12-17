// Mock 命令：P13a–b 自托管 Hub、双向同步、离机能力预览、离机 SSH 与云平台官方 API 适配器
import { emit } from "@tauri-apps/api/event"

import type {
  DeployHubRequest,
  DeployHubResult,
  HubOverview,
  OfflineCapabilityStatus,
  OfflineCloudAdapterConfig,
  OfflineReasonId,
  OfflineResourcePreview,
  PairHubRequest,
  ResolveHubConflictRequest,
  SaveOfflineCloudAdapterRequest,
  SetOfflineServerAccessRequest,
} from "@/bindings"
import { cliById, db, fail, logActivity, newId, now, serverById } from "./state"

export function computeMockPreviews(): OfflineResourcePreview[] {
  const paired = Boolean(db.hubConfig.enabled && db.hubConfig.hubId && db.hubConfig.hubUrl)
  const previews: OfflineResourcePreview[] = []

  for (const asset of db.assets) {
    if (asset.type === "vps") {
      const cfg = db.offlineServers.find((s) => s.assetId === asset.id)
      let status: OfflineCapabilityStatus = "requires-desktop"
      let reasonId: OfflineReasonId = "ssh-offline-disabled"
      let detail: string | undefined
      if (!paired) {
        status = "unavailable"
        reasonId = "hub-disconnected"
      } else if (cfg?.enabled && cfg.keyInstalled) {
        status = cfg.syncState === "pending-sync" ? "pending-sync" : "available-offline"
        reasonId = cfg.syncState === "pending-sync" ? "sync-pending" : "hub-ssh-ready"
        detail = cfg.keyFingerprint
      }
      previews.push({
        kind: "vps",
        id: asset.id,
        name: asset.name,
        status,
        reasonId,
        verifiedAt: cfg?.verifiedAt,
        detail,
      })
    } else {
      const cfg = db.offlineClouds.find((c) => c.assetId === asset.id)
      let status: OfflineCapabilityStatus = "requires-desktop"
      let reasonId: OfflineReasonId = "cloud-api-unconfigured"
      let detail: string | undefined
      if (!paired) {
        status = "unavailable"
        reasonId = "hub-disconnected"
      } else if (cfg?.enabled) {
        if (cfg.status === "verified") {
          status = cfg.syncState === "pending-sync" ? "pending-sync" : "available-offline"
          reasonId = cfg.syncState === "pending-sync" ? "sync-pending" : "cloud-api-ready"
          detail = cfg.verifiedIdentity
        } else if (cfg.status === "invalid" || cfg.status === "expired") {
          status = "unavailable"
          reasonId = "cloud-credential-invalid"
        } else if (cfg.status === "identity-mismatch") {
          status = "unavailable"
          reasonId = "cloud-identity-mismatch"
        }
      }
      previews.push({
        kind: "cli",
        id: asset.id,
        name: asset.name,
        status,
        reasonId,
        verifiedAt: cfg?.verifiedAt,
        detail,
      })
    }
  }

  for (const project of db.projects) {
    for (const ws of project.workspaces) {
      previews.push({
        kind: "workspace",
        id: ws.id,
        name: ws.label ?? ws.id,
        projectName: project.name,
        status: "requires-desktop",
        reasonId: "desktop-workspace-only",
        verifiedAt: ws.checkedAt,
        detail: ws.deviceLabel,
      })
    }
  }

  for (const ex of db.executors) {
    let status: OfflineCapabilityStatus
    let reasonId: OfflineReasonId
    if (ex.remote) {
      if (!paired) {
        status = "unavailable"
        reasonId = "hub-disconnected"
      } else if (ex.available && ex.enabled) {
        status = "available-offline"
        reasonId = "remote-executor-ready"
      } else {
        status = "unavailable"
        reasonId = "executor-unverified"
      }
    } else {
      status = "requires-desktop"
      reasonId = "desktop-executor-only"
    }
    previews.push({
      kind: "executor",
      id: ex.id,
      name: ex.label,
      status,
      reasonId,
      verifiedAt: ex.verifiedAt,
      detail: ex.deviceLabel,
    })
  }

  return previews
}

export function hubOverview(): HubOverview {
  const unresolved = db.hubConflicts.filter((c) => !c.resolved)
  const pendingRevocations = db.remoteClients.filter((c) => c.hubSyncState === "pending-sync").length
  db.hubStatus.unresolvedConflicts = unresolved.length
  db.hubStatus.pendingRevocations = pendingRevocations
  db.hubStatus.checkedAt = now()
  if (unresolved.length > 0) {
    db.hubStatus.syncState = "conflict"
  } else if (pendingRevocations > 0 && db.hubConfig.enabled) {
    db.hubStatus.syncState = "pending-sync"
  } else if (db.hubConfig.enabled) {
    db.hubStatus.syncState = "synced"
  } else {
    db.hubStatus.syncState = "idle"
  }
  return {
    config: db.hubConfig,
    status: db.hubStatus,
    offlineServers: db.offlineServers,
    offlineClouds: db.offlineClouds,
    previews: computeMockPreviews(),
    conflicts: unresolved,
  }
}

export function emitHubChanged() {
  void emit("hub://changed", { revision: ++db.collectionRevision })
}

function deployHubToVps(req: DeployHubRequest): DeployHubResult {
  const srv = serverById(req.assetId)
  if (!srv.connection.verified?.ok) return fail("hub-deploy-failed")
  const domain =
    req.domain?.trim().replace(/^https?:\/\//i, "").replace(/\/.*$/, "") ||
    srv.connection.resolved?.hostname ||
    srv.connection.host ||
    `${srv.connection.sshAlias}.example.test`
  const hubUrl = `https://${domain}`
  const ts = now()
  const hubId = newId("hub")
  db.hubPairingSecret = `hubsec_mock_${hubId}`
  db.hubConfig = {
    enabled: true,
    hubId,
    hubUrl,
    deployedAssetId: srv.id,
    deployMode: req.deployMode,
    tlsMode: req.tlsMode,
    pairingConfigured: true,
    hubSshPublicKey: `ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMockHubKey${hubId} cloudlink-hub-${hubId}`,
    hubSshFingerprint: `SHA256:mockHub${hubId.slice(-8)}`,
    lastSyncedAt: ts,
    lastSyncSeq: db.hubConfig.lastSyncSeq + 1,
    revision: db.hubConfig.revision + 1,
  }
  db.hubStatus = {
    ...db.hubStatus,
    connectionState: "connected",
    syncState: "synced",
    desktopOnlineOnHub: true,
    hubVersion: "0.9.0",
    hubReachable: true,
    lastSyncedAt: ts,
    lastErrorId: undefined,
    checkedAt: ts,
  }
  db.remoteConfig.runningMode = "self-hosted-hub"
  db.remoteConfig.revision += 1
  logActivity({
    kind: "hub",
    assetId: srv.id,
    messageId: "hub-deployed",
    params: { name: srv.name, url: hubUrl },
    ok: true,
  })
  emitHubChanged()
  void emit("remote://changed", { revision: ++db.remoteStatus.revision })
  return {
    overview: hubOverview(),
    hubUrl,
    deployedSteps: ["verify-vps", "prepare-runtime-dir", "write-restricted-env", "install-service", "verify-health"],
  }
}

function pairExistingHub(req: PairHubRequest): HubOverview {
  const url = req.hubUrl.trim().replace(/\/+$/, "")
  if (!url.startsWith("https://") && !url.startsWith("http://127.0.0.1") && !url.startsWith("http://localhost")) {
    fail("hub-pair-failed")
  }
  if (req.pairingSecret.trim().length < 16) fail("hub-auth-failed")
  const ts = now()
  const hubId = req.hubId?.trim() || newId("hub")
  db.hubPairingSecret = req.pairingSecret.trim()
  db.hubConfig = {
    ...db.hubConfig,
    enabled: true,
    hubId,
    hubUrl: url,
    tlsMode: req.tlsMode ?? "reverse-proxy",
    deployMode: req.deployMode ?? db.hubConfig.deployMode,
    deployedAssetId: req.deployedAssetId ?? db.hubConfig.deployedAssetId,
    pairingConfigured: true,
    hubSshPublicKey: `ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMockHubKey${hubId} cloudlink-hub-${hubId}`,
    hubSshFingerprint: `SHA256:mockHub${hubId.slice(-8)}`,
    lastSyncedAt: ts,
    lastSyncSeq: db.hubConfig.lastSyncSeq + 1,
    revision: db.hubConfig.revision + 1,
  }
  db.hubStatus = {
    ...db.hubStatus,
    connectionState: "connected",
    syncState: "synced",
    desktopOnlineOnHub: true,
    hubVersion: "0.9.0",
    hubReachable: true,
    lastSyncedAt: ts,
    lastErrorId: undefined,
    checkedAt: ts,
  }
  db.remoteConfig.runningMode = "self-hosted-hub"
  db.remoteConfig.revision += 1
  logActivity({ kind: "hub", messageId: "hub-paired", params: { url }, ok: true })
  emitHubChanged()
  void emit("remote://changed", { revision: ++db.remoteStatus.revision })
  return hubOverview()
}

function disconnectHub(): HubOverview {
  db.hubConfig.enabled = false
  db.hubConfig.revision += 1
  db.hubStatus = {
    ...db.hubStatus,
    connectionState: "disconnected",
    syncState: "idle",
    desktopOnlineOnHub: false,
    hubReachable: false,
    checkedAt: now(),
  }
  logActivity({ kind: "hub", messageId: "hub-disconnected", ok: true })
  emitHubChanged()
  return hubOverview()
}

function syncHubNow(): HubOverview {
  if (!db.hubConfig.hubUrl || !db.hubConfig.hubId) fail("hub-not-configured")
  const ts = now()
  db.hubConfig.lastSyncedAt = ts
  db.hubConfig.lastSyncSeq += 1
  db.hubStatus.lastSyncedAt = ts
  db.hubStatus.connectionState = "connected"
  db.hubStatus.desktopOnlineOnHub = true
  db.hubStatus.hubReachable = true
  for (const c of db.remoteClients) {
    if (c.hubSyncState === "pending-sync") c.hubSyncState = "synced"
  }
  for (const s of db.offlineServers) {
    if (s.syncState === "pending-sync") s.syncState = "synced"
  }
  for (const cl of db.offlineClouds) {
    if (cl.syncState === "pending-sync") cl.syncState = "synced"
  }
  logActivity({
    kind: "hub",
    messageId: "hub-synced",
    params: { conflicts: db.hubConflicts.filter((c) => !c.resolved).length },
    ok: true,
  })
  emitHubChanged()
  void emit("remote://changed", { revision: ++db.remoteStatus.revision })
  return hubOverview()
}

function setOfflineServerAccess(req: SetOfflineServerAccessRequest): HubOverview {
  if (!db.hubConfig.hubSshPublicKey) fail("hub-not-configured")
  const srv = db.assets.find((a) => a.id === req.assetId && a.type === "vps") ?? fail("not-found")
  const ts = now()
  const idx = db.offlineServers.findIndex((s) => s.assetId === req.assetId)
  const prev = idx >= 0 ? db.offlineServers[idx] : undefined
  const next = {
    assetId: srv.id,
    enabled: req.enabled,
    keyInstalled: req.enabled,
    keyFingerprint: req.enabled ? db.hubConfig.hubSshFingerprint : undefined,
    verifiedAt: ts,
    syncState: "synced" as const,
    revision: (prev?.revision ?? 0) + 1,
  }
  if (idx >= 0) db.offlineServers[idx] = next
  else db.offlineServers.push(next)
  logActivity({
    kind: "hub",
    assetId: srv.id,
    messageId: req.enabled ? "hub-ssh-enabled" : "hub-ssh-revoked",
    params: { name: srv.name },
    ok: true,
  })
  emitHubChanged()
  return hubOverview()
}

function saveOfflineCloudAdapter(req: SaveOfflineCloudAdapterRequest): HubOverview {
  const cli = cliById(req.assetId)
  const isOci = cli.cliProvider === "oracle"
  const idx = db.offlineClouds.findIndex((c) => c.assetId === cli.id)
  const prev = idx >= 0 ? db.offlineClouds[idx] : undefined
  const secret = db.hubCloudSecrets.get(cli.id) ?? {}
  let changed = false
  if (req.apiToken !== undefined) {
    secret.apiToken = req.apiToken.trim() || undefined
    changed = true
  }
  if (req.ociPrivateKeyPem !== undefined) {
    secret.ociPrivateKeyPem = req.ociPrivateKeyPem.trim() || undefined
    changed = true
  }
  db.hubCloudSecrets.set(cli.id, secret)

  const ociTenancyOcid = req.ociTenancyOcid ?? prev?.ociTenancyOcid
  const ociUserOcid = req.ociUserOcid ?? prev?.ociUserOcid
  const ociFingerprint = req.ociFingerprint ?? prev?.ociFingerprint
  const ociRegion = req.ociRegion ?? prev?.ociRegion
  const credentialConfigured = isOci
    ? Boolean(ociTenancyOcid && ociUserOcid && ociFingerprint && secret.ociPrivateKeyPem)
    : Boolean(secret.apiToken)

  const next: OfflineCloudAdapterConfig = {
    assetId: cli.id,
    provider: cli.cliProvider,
    enabled: req.enabled,
    authKind: isOci ? "oci-signed-key" : "bearer-token",
    credentialConfigured,
    verifiedIdentity: changed || !req.enabled ? undefined : prev?.verifiedIdentity,
    verifiedOperations: changed || !req.enabled ? [] : prev?.verifiedOperations ?? [],
    ociTenancyOcid,
    ociUserOcid,
    ociFingerprint,
    ociRegion,
    apiBaseUrl: req.apiBaseUrl ?? prev?.apiBaseUrl,
    status: !req.enabled || !credentialConfigured || changed ? "unconfigured" : prev?.status ?? "unconfigured",
    verifiedAt: changed || !req.enabled ? undefined : prev?.verifiedAt,
    syncState: "synced",
    revision: (prev?.revision ?? 0) + 1,
  }
  if (idx >= 0) db.offlineClouds[idx] = next
  else db.offlineClouds.push(next)
  logActivity({
    kind: "hub",
    assetId: cli.id,
    messageId: "hub-cloud-configured",
    params: { name: cli.name },
    ok: true,
  })
  emitHubChanged()
  return hubOverview()
}

function verifyOfflineCloudAdapter(assetId: string): HubOverview {
  const cli = cliById(assetId)
  const cfg = db.offlineClouds.find((c) => c.assetId === assetId)
  const secret = db.hubCloudSecrets.get(assetId)
  const ts = now()
  if (!cfg || !cfg.credentialConfigured) {
    if (cfg) {
      cfg.status = "unconfigured"
      cfg.verifiedAt = ts
    }
    emitHubChanged()
    return hubOverview()
  }
  const token = secret?.apiToken ?? ""
  const bad = token.includes("invalid")
  const mismatch = token.includes("wrong")
  cfg.status = bad ? "invalid" : mismatch ? "identity-mismatch" : "verified"
  cfg.verifiedIdentity = cfg.status === "verified" ? (cli.account ?? cli.handle) : undefined
  cfg.verifiedOperations = cfg.status === "verified" ? ["list", "get"] : []
  cfg.lastErrorId = cfg.status === "verified" ? undefined : cfg.status
  cfg.verifiedAt = ts
  cfg.revision += 1
  logActivity({
    kind: "hub",
    assetId: cli.id,
    messageId: "hub-cloud-verified",
    params: { name: cli.name },
    ok: cfg.status === "verified",
  })
  emitHubChanged()
  return hubOverview()
}

function resolveHubConflict(req: ResolveHubConflictRequest): HubOverview {
  const conflict = db.hubConflicts.find((c) => c.id === req.conflictId) ?? fail("not-found")
  conflict.resolved = true
  logActivity({
    kind: "hub",
    messageId: "hub-conflict-resolved",
    params: { title: conflict.title },
    ok: true,
  })
  emitHubChanged()
  return hubOverview()
}

type Args = Record<string, unknown>

export const hubHandlers: Record<string, (a: Args) => unknown> = {
  get_hub_overview: () => hubOverview(),
  deploy_hub_to_vps: (a) => deployHubToVps(a.req as DeployHubRequest),
  pair_existing_hub: (a) => pairExistingHub(a.req as PairHubRequest),
  disconnect_hub: () => disconnectHub(),
  sync_hub_now: () => syncHubNow(),
  set_offline_server_access: (a) => setOfflineServerAccess(a.req as SetOfflineServerAccessRequest),
  save_offline_cloud_adapter: (a) => saveOfflineCloudAdapter(a.req as SaveOfflineCloudAdapterRequest),
  verify_offline_cloud_adapter: (a) => verifyOfflineCloudAdapter(a.assetId as string),
  resolve_hub_conflict: (a) => resolveHubConflict(a.req as ResolveHubConflictRequest),
}
