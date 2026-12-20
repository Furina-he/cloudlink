// 手写契约（P11c 自动记忆，PRD §3.5、§3.6、F-312、§8.8.3）
import type { InvocationSource } from "./guard"
import type { Detail } from "./misc"

export type MemoryScope = "global" | "asset" | "project"

export type MemoryKind = "user-convention" | "verified-fact" | "experience" | "inferred"

export type MemoryStatus = "active" | "possibly-stale" | "conflicted" | "archived"

export type MemorySource =
  | "user"
  | "agent"
  | "migration-asset-notes"
  | "migration-inbox"
  | "l1-maintenance"
  | "l2-organize"

export type MemoryStaleReasonId =
  | "service-missing"
  | "asset-missing"
  | "project-missing"
  | "conflict-detected"

export type MemoryOrganizeReasonId =
  | "index-near-line-limit"
  | "index-near-byte-limit"
  | "writes-since-organize"
  | "conflicts-present"
  | "stale-entries-present"
  | "duplicates-suspected"

export interface MemoryEntry {
  id: string
  scope: MemoryScope
  topic: string
  filePath: string
  assetId?: string
  assetIds: string[]
  projectId?: string
  title: string
  content: string
  kind: MemoryKind
  status: MemoryStatus
  staleReason?: Detail<MemoryStaleReasonId>
  conflictIds: string[]
  source: MemorySource
  caller?: InvocationSource
  taskId?: string
  operationId?: string
  verificationEvidence?: string
  verifiedAt?: string
  writtenDate: string
  revision: number
  legacySourceKey?: string
  createdAt: string
  updatedAt: string
}

export interface MemoryRevision {
  id: string
  entryId: string
  revision: number
  title: string
  content: string
  kind: MemoryKind
  status: MemoryStatus
  assetIds: string[]
  source: MemorySource
  caller?: InvocationSource
  verificationEvidence?: string
  verifiedAt?: string
  revertedFromRevision?: number
  links?: MemoryLink[]
  snapshotPath: string
  createdAt: string
}

export interface MemoryIndexItem {
  id: string
  scope: MemoryScope
  topic: string
  filePath: string
  title: string
  kind: MemoryKind
  status: MemoryStatus
  writtenDate: string
  verifiedAt?: string
  assetId?: string
  projectId?: string
  revision: number
}

export interface MemoryOrganizeAdvice {
  needed: boolean
  reasons: MemoryOrganizeReasonId[]
  writesSinceOrganize: number
  indexLines: number
  indexBytes: number
  conflictCount: number
  staleCount: number
  suggestedPrompt: string
}

export interface MemoryIndex {
  markdown: string
  lineCount: number
  byteCount: number
  lineLimit: number
  byteLimit: number
  truncated: boolean
  entries: MemoryIndexItem[]
  l2Advice: MemoryOrganizeAdvice
}

export interface MemoryMigrationStatus {
  completed: boolean
  migratedAssetNotes: number
  migratedInboxNotes: number
  skippedFlaggedNotes: number
  lastRunAt?: string
}

export interface MemoryOverview {
  syncPending: boolean
  entries: MemoryEntry[]
  links: MemoryLink[]
  index: MemoryIndex
  migration: MemoryMigrationStatus
}

export interface MemoryEntryInput {
  idempotencyKey?: string
  id?: string
  expectedRevision?: number
  scope: MemoryScope
  topic?: string
  assetId?: string
  assetIds: string[]
  projectId?: string
  title: string
  content: string
  kind: MemoryKind
  verificationEvidence?: string
  verified?: boolean
  taskId?: string
  operationId?: string
  conflictsWith?: string
  resolveConflicts?: boolean
  links?: MemoryLinkInput[]
  removeLinkIds?: string[]
}

export interface MemoryRevertRequest {
  entryId: string
  targetRevision: number
  expectedRevision?: number
}

export interface MemoryMaintenanceRequest {
  markOrganized?: boolean
}

export interface PromoteLegacyNoteRequest {
  id: string
  text?: string
}

export type MemoryNodeKind = "project" | "asset" | "memory"

export type MemoryLinkRelation =
  | "documents"
  | "depends-on"
  | "deploys-to"
  | "relates-to"
  | "supersedes"
  | "conflicts-with"
  | "derived-from"
  | "troubleshooting"

export type MemoryLinkSource =
  | "confirmed-project-link"
  | "asset-relation"
  | "memory-scope"
  | "agent"
  | "user"

export type MemoryLinkVerification = "verified" | "unverified"

export interface MemoryLink {
  id: string
  fromKind: MemoryNodeKind
  fromId: string
  toKind: MemoryNodeKind
  toId: string
  relation: MemoryLinkRelation
  meaning?: string
  source: MemoryLinkSource
  verification: MemoryLinkVerification
  caller?: InvocationSource
  evidence?: string
  revision: number
  createdAt: string
  updatedAt: string
}

export interface MemoryLinkInput {
  expectedRevision?: number
  id?: string
  fromKind?: MemoryNodeKind
  fromId?: string
  toKind: MemoryNodeKind
  toId: string
  relation: MemoryLinkRelation
  meaning?: string
  verification?: MemoryLinkVerification
  evidence?: string
}

export interface MemoryBacklink {
  revision?: number
  linkId: string
  peerKind: MemoryNodeKind
  peerId: string
  peerTitle: string
  peerSubtitle?: string
  direction: string
  relation: MemoryLinkRelation
  meaning?: string
  source: MemoryLinkSource
  verification: MemoryLinkVerification
  evidence?: string
  removable: boolean
}

export interface MemorySearchQuery {
  query?: string
  scope?: MemoryScope
  projectId?: string
  assetId?: string
  topic?: string
  nodeKind?: MemoryNodeKind
  nodeId?: string
  limit?: number
}

export interface MemorySearchHit {
  entry: MemoryEntry
  snippet: string
  score: number
  links: MemoryBacklink[]
}

export interface MemorySearchResult {
  hits: MemorySearchHit[]
  totalVisible: number
}

export interface MemoryGraphNode {
  key: string
  kind: MemoryNodeKind
  id: string
  title: string
  subtitle?: string
  assetType?: string
  provider?: string
  scope?: MemoryScope
  memoryKind?: MemoryKind
  memoryStatus?: MemoryStatus
  projectId?: string
  assetId?: string
  revision?: number
  verifiedAt?: string
  createdAt?: string
  updatedAt?: string
  recent: boolean
  linkCount: number
}

export interface MemoryGraphEdge {
  id: string
  fromKey: string
  toKey: string
  fromKind: MemoryNodeKind
  fromId: string
  toKind: MemoryNodeKind
  toId: string
  relation: MemoryLinkRelation
  meaning?: string
  source: MemoryLinkSource
  verification: MemoryLinkVerification
  evidence?: string
  removable: boolean
}

export interface MemoryGraphSnapshot {
  nodes: MemoryGraphNode[]
  edges: MemoryGraphEdge[]
  projectCount: number
  assetCount: number
  memoryCount: number
  syncPending: boolean
}

export interface MemoryEntryDetail {
  entry: MemoryEntry
  links: MemoryBacklink[]
  revisions: MemoryRevision[]
}
