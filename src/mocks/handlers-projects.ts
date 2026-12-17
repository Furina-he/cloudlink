// Mock 命令：P11b 项目与工作区登记、按需发现候选、重新核实与删除（PRD §3.6、F-111、F-112）
import type {
  Asset,
  CliAsset,
  CliScopeItem,
  EnvId,
  Project,
  ProjectDeleteResult,
  ProjectDiscoverRequest,
  ProjectDiscoverResult,
  ProjectInput,
  ProjectLink,
  ProjectLinkInput,
  ProjectLinkRole,
  ProjectLinkSource,
  ProjectLinkVerification,
  ProjectSaveResult,
  ProjectWorkspace,
  ProjectWorkspaceInput,
  WorkspaceRemoteAccess,
  WorkspaceStatus,
} from "@/bindings"
import { deriveRelations } from "./relations"
import { db, EMPTY_PROJECT_EXEC_PREF, EMPTY_PROJECT_REMOTE, fail, logActivity, newId, now, recompile } from "./state"

const DISABLED_REMOTE_ACCESS: WorkspaceRemoteAccess = {
  enabled: false,
  readFiles: false,
  editFiles: false,
  runCommands: false,
  delegateOnly: false,
  summaryOnly: false,
}

export function isScopeItemAuthorized(cli: CliAsset, item: CliScopeItem): boolean {
  if (cli.cliProvider === "github") {
    const gh = cli.github
    if (gh?.mode === "auto" && !gh.migrationPending) {
      return !gh.excludedRepoIds.includes(item.id)
    }
    return item.selected
  }
  if (cli.cloudScope?.mode === "auto") {
    return !cli.cloudScope.excludedIds.includes(item.id)
  }
  return item.selected
}

function defaultWorkspaceLabel(path: string): string {
  const trimmed = path.replace(/[\\/]+$/, "")
  const last = trimmed.split(/[\\/]/).pop()?.trim()
  return last ? `${last}/` : trimmed
}

function normalizeWorkspacePath(envId: EnvId, raw: string): string {
  const trimmed = raw.trim()
  if (!trimmed || trimmed.includes("\0")) fail("workspace-invalid")
  const segs = trimmed.split(/[\\/]/)
  if (segs.includes("..")) fail("workspace-invalid")
  if (envId === "windows") {
    if (!/^[A-Za-z]:[\\/]/.test(trimmed)) fail("workspace-invalid")
    return trimmed.replaceAll("/", "\\").replace(/\\+$/, "")
  }
  if (!trimmed.startsWith("/")) fail("workspace-invalid")
  return trimmed.length > 1 ? trimmed.replace(/\/+$/, "") : trimmed
}

function mockFingerprint(envId: EnvId, normalized: string): string {
  return `${envId}|${envId === "windows" ? normalized.toLowerCase() : normalized}`
}

function inspectWorkspace(
  input: ProjectWorkspaceInput,
  previous?: ProjectWorkspace,
  ts = now()
): ProjectWorkspace {
  const normalized = normalizeWorkspacePath(input.envId, input.path)
  const env = db.environments.find((e) => e.id === input.envId)
  const lower = normalized.toLowerCase()
  const fp = mockFingerprint(input.envId, normalized)
  let status: WorkspaceStatus = "ok"
  let canonicalFingerprint: string | undefined = fp
  if (!env?.available) {
    status = "env-unavailable"
    canonicalFingerprint = previous?.canonicalFingerprint
  } else if (lower.includes("symlink") || lower.includes("junction")) {
    status = "symlink-blocked"
    canonicalFingerprint = previous?.canonicalFingerprint
  } else if (lower.includes("missing") || lower.includes("deleted")) {
    status = "missing"
    canonicalFingerprint = previous?.canonicalFingerprint
  } else if (
    lower.includes("moved") ||
    lower.includes("changed") ||
    (previous?.id && db.changedWorkspaces.has(previous.id)) ||
    (previous?.canonicalFingerprint && previous.canonicalFingerprint !== fp)
  ) {
    status = "path-changed"
    canonicalFingerprint = `${fp}#moved`
  }
  return {
    id: input.id ?? previous?.id ?? newId("ws"),
    deviceId: "local",
    deviceLabel: "本机",
    envId: input.envId,
    path: normalized,
    label: input.label?.trim() || defaultWorkspaceLabel(normalized),
    canonicalFingerprint,
    mode: previous?.mode ?? "confirm-changes",
    remoteAccess: { ...DISABLED_REMOTE_ACCESS },
    status,
    checkedAt: ts,
    createdAt: previous?.createdAt ?? ts,
    updatedAt: ts,
  }
}

export function verifyProjectLinks(assets: Asset[], links: ProjectLink[]): ProjectLink[] {
  const byId = new Map(assets.map((a) => [a.id, a]))
  return links.map((link) => {
    const asset = byId.get(link.assetId)
    if (!asset) return { ...link, verification: "asset-missing" as ProjectLinkVerification }
    if (!link.scopeItemId) return { ...link, verification: "valid" as ProjectLinkVerification }
    if (asset.type !== "cli") return { ...link, verification: "scope-item-missing" as ProjectLinkVerification }
    const item = asset.cli.scope.find((x) => x.id === link.scopeItemId)
    if (!item) return { ...link, verification: "scope-item-missing" as ProjectLinkVerification }
    return {
      ...link,
      scopeItemName: item.name,
      scopeItemKind: item.kind,
      verification: isScopeItemAuthorized(asset, item) ? "valid" : "scope-item-excluded",
    }
  })
}

function linkKey(
  assetId: string,
  scopeItemId: string | undefined,
  role: ProjectLinkRole,
  domain: string | undefined
): string {
  return `${assetId}|${scopeItemId ?? ""}|${role}|${(domain ?? "").toLowerCase()}`
}

function zoneMatchesDomain(zone: string, domain: string): boolean {
  const z = zone.trim().replace(/\.$/, "").toLowerCase()
  const d = domain.trim().replace(/\.$/, "").toLowerCase()
  return d === z || d.endsWith(`.${z}`)
}

function findAuthorizedGithubRepo(assets: Asset[], repoName: string): { asset: CliAsset; item: CliScopeItem } | null {
  for (const a of assets) {
    if (a.type !== "cli" || a.cliProvider !== "github") continue
    const item = a.cli.scope.find(
      (x) => x.kind === "repo" && isScopeItemAuthorized(a, x) && x.name.toLowerCase() === repoName.toLowerCase()
    )
    if (item) return { asset: a, item }
  }
  return null
}

function discoverCandidates(
  assets: Asset[],
  workspaces: ProjectWorkspace[],
  existingLinks: ProjectLinkInput[],
  ts = now()
): { suggestedName?: string; candidates: ProjectLink[] } {
  const seen = new Set(existingLinks.map((l) => linkKey(l.assetId, l.scopeItemId, l.role, l.domain)))
  const knownDomains = new Set(
    existingLinks
      .filter((l) => l.status !== "ignored" && l.domain)
      .map((l) => l.domain!.toLowerCase())
  )
  const out: ProjectLink[] = []
  let suggestedName: string | undefined

  const push = (draft: {
    assetId: string
    scopeItemId?: string
    scopeItemName?: string
    scopeItemKind?: CliScopeItem["kind"]
    domain?: string
    subpath?: string
    role: ProjectLinkRole
    source: ProjectLinkSource
    evidence: ProjectLink["evidence"]
  }) => {
    const key = linkKey(draft.assetId, draft.scopeItemId, draft.role, draft.domain)
    if (seen.has(key)) return
    seen.add(key)
    if (draft.domain) knownDomains.add(draft.domain.toLowerCase())
    out.push({
      id: newId("lnk"),
      ...draft,
      status: "candidate",
      verification: "valid",
      createdAt: ts,
      updatedAt: ts,
    })
  }

  for (const ws of workspaces) {
    if (ws.status !== "ok") continue
    const lower = ws.path.toLowerCase()

    // Website fixture: website/ -> source-repo (website/), cloudlink-web (deployment), cloudlink.blessc.com (domain), Furina-he/cloudlink (release-source)
    if (lower.includes("website")) {
      suggestedName ??= "cloudlink-website"
      const ghRepo = findAuthorizedGithubRepo(assets, "Furina-he/cloudlink")
      if (ghRepo) {
        push({
          assetId: ghRepo.asset.id,
          scopeItemId: ghRepo.item.id,
          scopeItemName: ghRepo.item.name,
          scopeItemKind: ghRepo.item.kind,
          subpath: "website/",
          role: "source-repo",
          source: "workspace-metadata",
          evidence: {
            id: "workspace-git-remote",
            params: { file: "../.git/config", repo: ghRepo.item.name, subpath: "website/" },
          },
        })
        push({
          assetId: ghRepo.asset.id,
          scopeItemId: ghRepo.item.id,
          scopeItemName: ghRepo.item.name,
          scopeItemKind: ghRepo.item.kind,
          role: "release-source",
          source: "workspace-metadata",
          evidence: {
            id: "workspace-release-source",
            params: { file: "worker/index.js", repo: ghRepo.item.name },
          },
        })
      }
      for (const cf of assets.filter((a): a is CliAsset => a.type === "cli" && a.cliProvider === "cloudflare")) {
        const worker = cf.cli.scope.find(
          (i) => (i.kind === "worker" || i.kind === "pages") && isScopeItemAuthorized(cf, i) && i.name.toLowerCase() === "cloudlink-web"
        )
        if (worker) {
          push({
            assetId: cf.id,
            scopeItemId: worker.id,
            scopeItemName: worker.name,
            scopeItemKind: worker.kind,
            role: "deployment",
            source: "workspace-metadata",
            evidence: {
              id: "workspace-cloudflare-worker",
              params: { file: "cloudflare.config.ts", name: worker.name },
            },
          })
        }
        const zone = cf.cli.scope.find(
          (i) => i.kind === "zone" && isScopeItemAuthorized(cf, i) && zoneMatchesDomain(i.name, "cloudlink.blessc.com")
        )
        if (zone) {
          push({
            assetId: cf.id,
            scopeItemId: zone.id,
            scopeItemName: zone.name,
            scopeItemKind: zone.kind,
            domain: "cloudlink.blessc.com",
            role: "domain",
            source: "workspace-metadata",
            evidence: {
              id: "workspace-cloudflare-domain",
              params: { file: "cloudflare.config.ts", domain: "cloudlink.blessc.com", zone: zone.name },
            },
          })
        }
      }
    }

    if (lower.includes("shop")) {
      suggestedName ??= "shop-web"
      const ghRepo = findAuthorizedGithubRepo(assets, "octo-dev/shop-web")
      if (ghRepo) {
        push({
          assetId: ghRepo.asset.id,
          scopeItemId: ghRepo.item.id,
          scopeItemName: ghRepo.item.name,
          scopeItemKind: ghRepo.item.kind,
          role: "source-repo",
          source: "workspace-metadata",
          evidence: { id: "workspace-git-remote", params: { file: ".git/config", repo: ghRepo.item.name } },
        })
      }
      for (const vc of assets.filter((a): a is CliAsset => a.type === "cli" && a.cliProvider === "vercel")) {
        const prj = vc.cli.scope.find((i) => i.kind === "project" && isScopeItemAuthorized(vc, i) && i.name === "web-app")
        if (prj) {
          push({
            assetId: vc.id,
            scopeItemId: prj.id,
            scopeItemName: prj.name,
            scopeItemKind: prj.kind,
            role: "deployment",
            source: "workspace-metadata",
            evidence: { id: "workspace-vercel-project", params: { file: ".vercel/project.json", name: prj.name } },
          })
        }
      }
    }

    if (lower.includes("api")) {
      suggestedName ??= "api"
      const ghRepo = findAuthorizedGithubRepo(assets, "octo-dev/api")
      if (ghRepo) {
        push({
          assetId: ghRepo.asset.id,
          scopeItemId: ghRepo.item.id,
          scopeItemName: ghRepo.item.name,
          scopeItemKind: ghRepo.item.kind,
          role: "source-repo",
          source: "workspace-metadata",
          evidence: { id: "workspace-git-remote", params: { file: ".git/config", repo: ghRepo.item.name } },
        })
      }
      knownDomains.add("api.example.com")
    }
  }

  // Server servedHostnames matching
  for (const domain of [...knownDomains]) {
    for (const a of assets) {
      if (a.type !== "vps") continue
      if (a.servedHostnames.some((h) => h.trim().replace(/\.$/, "").toLowerCase() === domain)) {
        push({
          assetId: a.id,
          role: "runtime",
          source: "asset-profile",
          evidence: { id: "server-served-hostname", params: { domain, server: a.name } },
        })
      }
    }
  }

  // Reuse existing derived relations
  const seedAssets = new Set<string>([
    ...existingLinks.filter((l) => l.status === "confirmed").map((l) => l.assetId),
    ...out.map((l) => l.assetId),
  ])
  const seedScopes = new Set<string>([
    ...existingLinks
      .filter((l) => l.status === "confirmed" && l.scopeItemId)
      .map((l) => `${l.assetId}|${l.scopeItemId}`),
    ...out.filter((l) => l.scopeItemId).map((l) => `${l.assetId}|${l.scopeItemId}`),
  ])

  if (seedAssets.size > 0) {
    const byId = new Map(assets.map((a) => [a.id, a]))
    for (const rel of deriveRelations(assets)) {
      if (rel.kind === "dns" || rel.kind === "site") {
        const cf = byId.get(rel.assetIds[0])
        const srv = byId.get(rel.assetIds[1])
        if (cf?.type !== "cli" || srv?.type !== "vps") continue
        const zoneId = rel.id.split(":")[2]
        const zone = cf.cli.scope.find((i) => i.id === zoneId && isScopeItemAuthorized(cf, i))
        const cfSeeded = (zone && seedScopes.has(`${cf.id}|${zone.id}`)) || (seedAssets.has(cf.id) && ![...seedScopes].some((k) => k.startsWith(`${cf.id}|`)))
        const srvSeeded = seedAssets.has(srv.id)
        const evId = rel.kind === "dns" ? "relation-dns" : "relation-site"
        if (cfSeeded && !srvSeeded) {
          push({
            assetId: srv.id,
            role: "runtime",
            source: "existing-relation",
            evidence: { id: evId, params: { zone: zone?.name ?? "", target: srv.name } },
          })
        } else if (srvSeeded && zone) {
          push({
            assetId: cf.id,
            scopeItemId: zone.id,
            scopeItemName: zone.name,
            scopeItemKind: zone.kind,
            domain: zone.name,
            role: "domain",
            source: "existing-relation",
            evidence: { id: evId, params: { zone: zone.name, target: srv.name } },
          })
        }
      } else if (rel.kind === "proxy-jump") {
        const from = byId.get(rel.assetIds[0])
        const via = byId.get(rel.assetIds[1])
        if (from && via && seedAssets.has(from.id) && !seedAssets.has(via.id)) {
          push({
            assetId: via.id,
            role: "dependency",
            source: "existing-relation",
            evidence: { id: "relation-proxy-jump", params: { from: from.name, via: via.name } },
          })
        }
      }
    }
  }

  return { suggestedName, candidates: out }
}

function listProjects(): Project[] {
  return db.projects.map((p) => ({
    ...p,
    links: verifyProjectLinks(db.assets, p.links),
  }))
}

function discoverProjectCandidates(req: ProjectDiscoverRequest): ProjectDiscoverResult {
  const ts = now()
  const existing = req.projectId ? db.projects.find((p) => p.id === req.projectId) : undefined
  const workspaces = req.workspaces.map((w) => {
    const prev = w.id ? existing?.workspaces.find((x) => x.id === w.id) : undefined
    return inspectWorkspace(w, prev, ts)
  })
  const mergedLinks: ProjectLinkInput[] = [...req.links]
  if (existing) {
    for (const l of existing.links) {
      if (
        !mergedLinks.some(
          (x) =>
            linkKey(x.assetId, x.scopeItemId, x.role, x.domain) ===
            linkKey(l.assetId, l.scopeItemId, l.role, l.domain)
        )
      ) {
        mergedLinks.push({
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
        })
      }
    }
  }
  const { suggestedName, candidates } = discoverCandidates(db.assets, workspaces, mergedLinks, ts)
  return { suggestedName, workspaces, candidates }
}

function saveProject(input: ProjectInput): ProjectSaveResult {
  const name = input.name.trim()
  if (!name) fail("settings-invalid")
  const ts = now()
  const existing = input.id ? db.projects.find((p) => p.id === input.id) ?? fail("not-found") : undefined
  if (existing && input.expectedRevision !== undefined && existing.revision !== input.expectedRevision) {
    fail("project-stale")
  }
  const workspaces = input.workspaces.map((w) => {
    const prev = w.id ? existing?.workspaces.find((x) => x.id === w.id) : undefined
    return inspectWorkspace(w, prev, ts)
  })
  const rawLinks: ProjectLink[] = input.links.map((l) => {
    const prev = l.id ? existing?.links.find((x) => x.id === l.id) : undefined
    return {
      id: l.id ?? prev?.id ?? newId("lnk"),
      assetId: l.assetId,
      scopeItemId: l.scopeItemId,
      scopeItemName: l.scopeItemName,
      scopeItemKind: l.scopeItemKind,
      domain: l.domain?.trim() || undefined,
      subpath: l.subpath?.trim() || undefined,
      role: l.role,
      source: l.source,
      evidence: l.evidence,
      status: l.status,
      verification: "valid",
      note: l.note?.trim() || undefined,
      createdAt: prev?.createdAt ?? ts,
      updatedAt: ts,
    }
  })
  const links = verifyProjectLinks(db.assets, rawLinks)
  const project: Project = {
    id: existing?.id ?? newId("prj"),
    name,
    summary: input.summary.trim(),
    revision: (existing?.revision ?? 0) + 1,
    workspaces,
    links,
    remoteAccess: existing?.remoteAccess ?? { ...EMPTY_PROJECT_REMOTE },
    executionPref: existing?.executionPref ?? { ...EMPTY_PROJECT_EXEC_PREF },
    createdAt: existing?.createdAt ?? ts,
    updatedAt: ts,
  }
  const idx = db.projects.findIndex((p) => p.id === project.id)
  if (idx >= 0) db.projects[idx] = project
  else db.projects.push(project)
  logActivity({ kind: "project", messageId: "project-saved", params: { name: project.name }, ok: true })
  const statuses = recompile()
  return { project, statuses, inclusions: db.inclusions, deliveries: db.deliveries }
}

function verifyProject(id: string): ProjectSaveResult {
  const idx = db.projects.findIndex((p) => p.id === id)
  if (idx < 0) fail("not-found")
  const existing = db.projects[idx]
  const ts = now()
  const workspaces = existing.workspaces.map((w) =>
    inspectWorkspace({ id: w.id, envId: w.envId, path: w.path, label: w.label }, w, ts)
  )
  const verifiedLinks = verifyProjectLinks(db.assets, existing.links)
  const { candidates } = discoverCandidates(
    db.assets,
    workspaces,
    verifiedLinks.map((l) => ({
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
    ts
  )
  const project: Project = {
    ...existing,
    revision: existing.revision + 1,
    workspaces,
    links: [...verifiedLinks, ...candidates],
    updatedAt: ts,
  }
  db.projects[idx] = project
  logActivity({ kind: "project", messageId: "project-verified", params: { name: project.name }, ok: true })
  const statuses = recompile()
  return { project, statuses, inclusions: db.inclusions, deliveries: db.deliveries }
}

function deleteProject(id: string): ProjectDeleteResult {
  const existing = db.projects.find((p) => p.id === id) ?? fail("not-found")
  db.projects = db.projects.filter((p) => p.id !== id)
  logActivity({ kind: "project", messageId: "project-deleted", params: { name: existing.name }, ok: true })
  const statuses = recompile()
  return { statuses, inclusions: db.inclusions, deliveries: db.deliveries }
}

type Args = Record<string, unknown>

export const projectHandlers: Record<string, (a: Args) => unknown> = {
  list_projects: () => listProjects(),
  discover_project_candidates: (a) => discoverProjectCandidates(a.req as ProjectDiscoverRequest),
  save_project: (a) => saveProject(a.input as ProjectInput),
  verify_project: (a) => verifyProject(a.id as string),
  delete_project: (a) => deleteProject(a.id as string),
}
