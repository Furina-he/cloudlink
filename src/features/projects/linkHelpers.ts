import type {
  Asset,
  CliAsset,
  CliScopeItem,
  ProjectLink,
  ProjectLinkInput,
  ProjectLinkRole,
  ProjectWorkspace,
  ProjectWorkspaceInput,
} from "@/bindings"
import { copy } from "@/lib/copy"

export const PROJECT_LINK_ROLES: ProjectLinkRole[] = [
  "source-repo",
  "deployment",
  "domain",
  "runtime",
  "release-source",
  "dependency",
]

export function isCliScopeAuthorized(cli: CliAsset, item: CliScopeItem): boolean {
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

export function authorizedScopeItems(asset: Asset): CliScopeItem[] {
  if (asset.type !== "cli") return []
  return asset.cli.scope.filter((item) => isCliScopeAuthorized(asset, item))
}

export function defaultRoleForSelection(asset: Asset, scopeItem?: CliScopeItem): ProjectLinkRole {
  if (asset.type === "vps") return "runtime"
  if (scopeItem) {
    if (scopeItem.kind === "repo") return "source-repo"
    if (scopeItem.kind === "zone") return "domain"
    if (scopeItem.kind === "worker" || scopeItem.kind === "pages" || scopeItem.kind === "project") return "deployment"
    if (scopeItem.kind === "instance") return "dependency"
  }
  if (asset.cliProvider === "github") return "source-repo"
  if (asset.cliProvider === "oracle") return "dependency"
  return "deployment"
}

export function evidenceText(link: Pick<ProjectLink, "evidence">): string {
  return copy.projects.evidence[link.evidence.id](link.evidence.params)
}

export function linkDedupKey(
  l: Pick<ProjectLinkInput, "assetId" | "scopeItemId" | "role" | "domain">
): string {
  return `${l.assetId}|${l.scopeItemId ?? ""}|${l.role}|${(l.domain ?? "").trim().toLowerCase()}`
}

export function draftLinkFromProjectLink(link: ProjectLink): ProjectLinkInput {
  return {
    id: link.id,
    assetId: link.assetId,
    scopeItemId: link.scopeItemId,
    scopeItemName: link.scopeItemName,
    scopeItemKind: link.scopeItemKind,
    domain: link.domain,
    subpath: link.subpath,
    role: link.role,
    source: link.source,
    evidence: link.evidence,
    status: link.status,
    note: link.note,
  }
}

export function draftWorkspaceFromProjectWorkspace(w: ProjectWorkspace): ProjectWorkspaceInput {
  return {
    id: w.id,
    envId: w.envId,
    path: w.path,
    label: w.label,
  }
}
