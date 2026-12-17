// 手写契约（PRD §3.6、F-111、F-112）：项目与可选本机工作区
import type { CliScopeKind, Mode } from "./asset"
import type { CompileStatus } from "./compile"
import type { ProjectExecutionPreference, ProjectRemoteAccess } from "./delegation"
import type { Delivery, Inclusion } from "./delivery"
import type { EnvId } from "./env"
import type { Detail } from "./misc"

export type ProjectLinkRole =
  | "source-repo"
  | "deployment"
  | "domain"
  | "runtime"
  | "release-source"
  | "dependency"

export type ProjectLinkSource =
  | "manual"
  | "existing-relation"
  | "workspace-metadata"
  | "asset-profile"

export type ProjectLinkStatus = "confirmed" | "candidate" | "ignored"

export type ProjectLinkVerification =
  | "valid"
  | "asset-missing"
  | "scope-item-missing"
  | "scope-item-excluded"

export type ProjectEvidenceId =
  | "manual"
  | "workspace-git-remote"
  | "workspace-package-repo"
  | "workspace-cloudflare-worker"
  | "workspace-cloudflare-domain"
  | "workspace-release-source"
  | "workspace-vercel-project"
  | "relation-dns"
  | "relation-site"
  | "relation-deployment"
  | "relation-instance"
  | "relation-proxy-jump"
  | "server-served-hostname"

export interface ProjectLink {
  id: string
  assetId: string
  scopeItemId?: string
  scopeItemName?: string
  scopeItemKind?: CliScopeKind
  domain?: string
  subpath?: string
  role: ProjectLinkRole
  source: ProjectLinkSource
  evidence: Detail<ProjectEvidenceId>
  status: ProjectLinkStatus
  verification: ProjectLinkVerification
  note?: string
  createdAt: string
  updatedAt: string
}

export type WorkspaceStatus =
  | "ok"
  | "missing"
  | "path-changed"
  | "env-unavailable"
  | "symlink-blocked"
  | "unverified"

export interface WorkspaceRemoteAccess {
  enabled: boolean
  readFiles: boolean
  editFiles: boolean
  runCommands: boolean
  delegateOnly: boolean
  summaryOnly: boolean
}

export interface ProjectWorkspace {
  id: string
  deviceId: string
  deviceLabel: string
  envId: EnvId
  path: string
  label?: string
  canonicalFingerprint?: string
  mode: Mode
  remoteAccess: WorkspaceRemoteAccess
  status: WorkspaceStatus
  checkedAt?: string
  createdAt: string
  updatedAt: string
}

export interface Project {
  id: string
  name: string
  summary: string
  revision: number
  workspaces: ProjectWorkspace[]
  links: ProjectLink[]
  remoteAccess: ProjectRemoteAccess
  executionPref: ProjectExecutionPreference
  createdAt: string
  updatedAt: string
}

export interface ProjectLinkInput {
  id?: string
  assetId: string
  scopeItemId?: string
  scopeItemName?: string
  scopeItemKind?: CliScopeKind
  domain?: string
  subpath?: string
  role: ProjectLinkRole
  source: ProjectLinkSource
  evidence: Detail<ProjectEvidenceId>
  status: ProjectLinkStatus
  note?: string
}

export interface ProjectWorkspaceInput {
  id?: string
  envId: EnvId
  path: string
  label?: string
}

export interface ProjectInput {
  id?: string
  expectedRevision?: number
  name: string
  summary: string
  workspaces: ProjectWorkspaceInput[]
  links: ProjectLinkInput[]
}

export interface ProjectDiscoverRequest {
  projectId?: string
  workspaces: ProjectWorkspaceInput[]
  links: ProjectLinkInput[]
}

export interface ProjectDiscoverResult {
  suggestedName?: string
  workspaces: ProjectWorkspace[]
  candidates: ProjectLink[]
}

export interface ProjectSaveResult {
  project: Project
  statuses: CompileStatus[]
  inclusions: Inclusion[]
  deliveries: Delivery[]
}

export interface ProjectDeleteResult {
  statuses: CompileStatus[]
  inclusions: Inclusion[]
  deliveries: Delivery[]
}
