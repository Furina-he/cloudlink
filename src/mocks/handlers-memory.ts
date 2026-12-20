// Mock 命令：P11c 分层共享记忆（PRD §3.5、§3.6、F-312、§8.8.3）
// 记忆修改、回退、删除与旧笔记并入绝不触发 recompile()。
import { emit } from "@tauri-apps/api/event"

import type {
  MemoryBacklink,
  MemoryEntry,
  MemoryEntryDetail,
  MemoryEntryInput,
  MemoryGraphEdge,
  MemoryGraphNode,
  MemoryGraphSnapshot,
  MemoryIndex,
  MemoryLink,
  MemoryLinkInput,
  MemoryMaintenanceRequest,
  MemoryNodeKind,
  MemoryOrganizeReasonId,
  MemoryOverview,
  MemoryRevertRequest,
  MemoryRevision,
  MemorySearchHit,
  MemorySearchQuery,
  MemorySearchResult,
  PromoteLegacyNoteRequest,
} from "@/bindings"
import { disabledExports, INJECTION, secretRule } from "./lint"
import { handleOf } from "@/stores/assets"
import { db, fail, logActivity, newId, now } from "./state"

const INDEX_LINE_LIMIT = 200
const INDEX_BYTE_LIMIT = 20 * 1024

function securityCheck(text: string) {
  const rule = secretRule(text)
  if (rule) fail("memory-has-secret", { rule })
  if (INJECTION.test(text)) fail("memory-has-injection")
}

function slugOf(raw: string, fallback: string): string {
  const clean = raw
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9-]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 48)
  return clean || fallback
}

function filePathFor(input: Pick<MemoryEntry, "scope" | "topic" | "assetId" | "projectId">): string {
  if (input.scope === "global") return `global/${input.topic}.md`
  if (input.scope === "asset") {
    const asset = db.assets.find((a) => a.id === input.assetId)
    const slug = slugOf(asset ? handleOf(asset) : input.assetId ?? "asset", "asset")
    return `assets/${slug}.md`
  }
  const pid = slugOf(input.projectId ?? "project", "project")
  return `projects/${pid}/${input.topic}.md`
}

export function buildMemoryIndex(): MemoryIndex {
  const visible = db.memoryEntries.filter((e) => e.status !== "archived")
  const openTasks = db.tasks.filter((t) => !["completed", "failed", "cancelled"].includes(t.status) && !t.handoffArchived)
  const today = now().slice(0, 10)
  const lines: string[] = [
    "# CloudLink Shared Memory Index",
    `> Updated: ${today} | Budget: <= ${INDEX_LINE_LIMIT} lines / ${INDEX_BYTE_LIMIT / 1024} KiB | Scoped view`,
    "",
  ]
  if (openTasks.length > 0) {
    lines.push("## Active tasks & handoffs")
    for (const t of openTasks) {
      lines.push(
        `- [${t.updatedAt.slice(0, 10)}] ${t.title} (${t.status}${t.resultUnknown ? " [verify-first]" : ""}) -> \`${t.handoffPath ?? `handoffs/${t.taskKey}.md`}\` (task \`${t.id}\`)`
      )
    }
    lines.push("")
  }
  const items = visible.map((e) => ({
    id: e.id,
    scope: e.scope,
    topic: e.topic,
    filePath: e.filePath,
    title: e.title,
    kind: e.kind,
    status: e.status,
    writtenDate: e.writtenDate,
    verifiedAt: e.verifiedAt,
    assetId: e.assetId,
    projectId: e.projectId,
    revision: e.revision,
  }))
  for (const [scope, heading] of [
    ["global", "## Global"],
    ["project", "## Projects"],
    ["asset", "## Assets"],
  ] as const) {
    const group = visible.filter((e) => e.scope === scope)
    if (group.length === 0) continue
    lines.push(heading)
    for (const e of group) {
      lines.push(`- [${e.writtenDate}] ${e.title} (${e.kind}) -> \`${e.filePath}\` (\`${e.id}\` v${e.revision})`)
    }
    lines.push("")
  }
  const markdown = `${lines.join("\n")}\n`
  const lineCount = markdown.split("\n").length - 1
  const byteCount = new TextEncoder().encode(markdown).length
  const conflictCount = visible.filter((e) => e.status === "conflicted" || e.conflictIds.length > 0).length
  const staleCount = visible.filter((e) => e.status === "possibly-stale").length
  const reasons: MemoryOrganizeReasonId[] = []
  if (lineCount >= 160) reasons.push("index-near-line-limit")
  if (byteCount >= 16 * 1024) reasons.push("index-near-byte-limit")
  if (db.memoryOrganizeMeta.writesSinceOrganize >= 20) reasons.push("writes-since-organize")
  if (conflictCount > 0) reasons.push("conflicts-present")
  if (staleCount > 0) reasons.push("stale-entries-present")

  return {
    markdown,
    lineCount,
    byteCount,
    lineLimit: INDEX_LINE_LIMIT,
    byteLimit: INDEX_BYTE_LIMIT,
    truncated: lineCount > INDEX_LINE_LIMIT || byteCount > INDEX_BYTE_LIMIT,
    entries: items,
    l2Advice: {
      needed: reasons.length > 0,
      reasons,
      writesSinceOrganize: db.memoryOrganizeMeta.writesSinceOrganize,
      indexLines: lineCount,
      indexBytes: byteCount,
      conflictCount,
      staleCount,
      suggestedPrompt:
        reasons.length > 0
          ? "Review visible CloudLink shared memory via `cloudlink-guard memory index` and `read`. Merge duplicate experience entries and re-verify or archive possibly-stale items, while strictly preserving all `user-convention` entries, conflicting evidence, immutable revision history, and active task handoffs."
          : "",
    },
  }
}

export function getMemoryOverview(): MemoryOverview {
  return {
    entries: [...db.memoryEntries].sort((a, b) => b.updatedAt.localeCompare(a.updatedAt)),
    links: structuredClone(db.memoryLinks),
    index: buildMemoryIndex(),
    migration: db.memoryMigration,
    syncPending: false,
  }
}

function saveMemoryEntry(input: MemoryEntryInput): MemoryEntry {
  const key = input.idempotencyKey?.trim()
  if (key) {
    const saved = db.memoryEntries.find((entry) => entry.id === db.memoryRequests.get(key))
    if (saved) {
      if (input.id && input.id !== saved.id) fail("scope-denied")
      return saved
    }
  }
  const title = input.title.trim()
  const content = input.content.trim()
  if (!title || !content) fail("settings-invalid")
  securityCheck(title)
  securityCheck(content)
  if (input.verificationEvidence?.trim()) securityCheck(input.verificationEvidence)

  const ts = now()
  const existing = input.id ? db.memoryEntries.find((e) => e.id === input.id) ?? fail("not-found") : undefined
  if (existing && input.expectedRevision !== undefined && existing.revision !== input.expectedRevision) {
    fail("memory-stale")
  }

  const assetId = input.scope === "asset" ? input.assetId : undefined
  const projectId = input.scope === "project" ? input.projectId : undefined
  if (input.scope === "asset" && !assetId) fail("settings-invalid")
  if (input.scope === "project" && !projectId) fail("settings-invalid")

  const assetIds = [...new Set([...(input.assetIds ?? []), ...(assetId ? [assetId] : [])])]
  const defaultTopic = input.scope === "global" ? "conventions" : input.scope === "project" ? "overview" : slugOf(assetId ?? "asset", "asset")
  const topic = slugOf(input.topic ?? "", defaultTopic)
  const id = existing?.id ?? newId("mem")
  const revision = existing ? existing.revision + 1 : 1
  const resolveConflicts = input.resolveConflicts === true
  const conflictIds = resolveConflicts ? [] : existing?.conflictIds ?? []

  const entry: MemoryEntry = {
    id,
    scope: input.scope,
    topic,
    filePath: filePathFor({ scope: input.scope, topic, assetId, projectId }),
    assetId,
    assetIds,
    projectId,
    title,
    content,
    kind: input.kind,
    status: conflictIds.length > 0 ? "conflicted" : "active",
    staleReason: conflictIds.length > 0 ? { id: "conflict-detected" } : undefined,
    conflictIds,
    source: "user",
    taskId: input.taskId ?? existing?.taskId,
    operationId: input.operationId ?? existing?.operationId,
    verificationEvidence: input.verificationEvidence?.trim() || undefined,
    verifiedAt: ts,
    writtenDate: ts.slice(0, 10),
    revision,
    legacySourceKey: existing?.legacySourceKey,
    createdAt: existing?.createdAt ?? ts,
    updatedAt: ts,
  }

  const rev: MemoryRevision = {
    id: newId("mrev"),
    entryId: id,
    revision,
    title: entry.title,
    content: entry.content,
    kind: entry.kind,
    status: entry.status,
    assetIds: entry.assetIds,
    source: "user",
    verificationEvidence: entry.verificationEvidence,
    verifiedAt: entry.verifiedAt,
    snapshotPath: `.revisions/${id}/rev_${String(revision).padStart(4, "0")}.md`,
    createdAt: ts,
  }

  const previousLinks = db.memoryLinks
  db.memoryLinks = structuredClone(previousLinks)
  try {
    if (input.removeLinkIds?.length) {
      const rm = new Set(input.removeLinkIds)
      db.memoryLinks = db.memoryLinks.filter((l) => !rm.has(l.id))
    }
    if (input.links?.length) {
      for (const li of input.links) {
        upsertMockLink({ ...li, fromKind: li.fromKind ?? "memory", fromId: li.fromId ?? id }, "user", ts)
      }
    }
  } catch (error) {
    db.memoryLinks = previousLinks
    throw error
  }
  if (input.removeLinkIds?.length) {
    const removed = new Set(input.removeLinkIds)
    previousLinks.filter((link) => removed.has(link.id)).forEach(rememberLinkDeletion)
  }
  if (existing) {
    Object.assign(existing, entry)
  } else {
    db.memoryEntries.unshift(entry)
  }
  rev.links = db.memoryLinks
    .filter((l) => (l.fromKind === "memory" && l.fromId === id) || (l.toKind === "memory" && l.toId === id))
    .map((l) => structuredClone(l))
  db.memoryRevisions[id] = [rev, ...(db.memoryRevisions[id] ?? [])]
  if (key) db.memoryRequests.set(key, id)
  db.memoryOrganizeMeta.writesSinceOrganize += 1

  logActivity({
    kind: "memory",
    assetId: entry.assetId,
    messageId: "memory-saved",
    params: { title: entry.title, scope: entry.scope, revision: entry.revision },
    ok: true,
  })
  void emit("memory://changed", { entryId: entry.id, revision: entry.revision })
  return entry
}

function rememberLinkDeletion(link: MemoryLink) {
  db.deletedLinkRevisions.set(link.id, link.revision + 1)
}

function revertMemoryEntry(req: MemoryRevertRequest): MemoryEntry {
  const entry = db.memoryEntries.find((e) => e.id === req.entryId) ?? fail("not-found")
  if (req.expectedRevision !== undefined && entry.revision !== req.expectedRevision) fail("memory-stale")
  const revs = db.memoryRevisions[req.entryId] ?? []
  const target = revs.find((r) => r.revision === req.targetRevision) ?? fail("not-found")
  securityCheck(target.title)
  securityCheck(target.content)

  const ts = now()
  const nextRev = entry.revision + 1
  entry.title = target.title
  entry.content = target.content
  entry.kind = target.kind
  entry.status = "active"
  entry.staleReason = undefined
  entry.assetIds = [...target.assetIds]
  entry.verificationEvidence = target.verificationEvidence
  entry.verifiedAt = ts
  entry.writtenDate = ts.slice(0, 10)
  entry.revision = nextRev
  entry.source = "user"
  entry.caller = undefined
  entry.updatedAt = ts

  if (target.links) {
    db.memoryLinks = db.memoryLinks.filter((link) => {
      const incident = (link.fromKind === "memory" && link.fromId === entry.id) ||
        (link.toKind === "memory" && link.toId === entry.id)
      if (incident) rememberLinkDeletion(link)
      return !incident
    })
    for (const saved of target.links) {
      const revision = Math.max(saved.revision, db.deletedLinkRevisions.get(saved.id) ?? 0) + 1
      db.deletedLinkRevisions.delete(saved.id)
      db.memoryLinks.push({ ...structuredClone(saved), revision, updatedAt: ts })
    }
  }
  const rev: MemoryRevision = {
    id: newId("mrev"),
    entryId: entry.id,
    revision: nextRev,
    title: entry.title,
    content: entry.content,
    kind: entry.kind,
    status: entry.status,
    assetIds: entry.assetIds,
    source: "user",
    verificationEvidence: entry.verificationEvidence,
    verifiedAt: entry.verifiedAt,
    revertedFromRevision: req.targetRevision,
    links: db.memoryLinks
      .filter((l) => (l.fromKind === "memory" && l.fromId === entry.id) || (l.toKind === "memory" && l.toId === entry.id))
      .map((l) => structuredClone(l)),
    snapshotPath: `.revisions/${entry.id}/rev_${String(nextRev).padStart(4, "0")}.md`,
    createdAt: ts,
  }
  db.memoryRevisions[entry.id] = [rev, ...revs]

  logActivity({
    kind: "memory",
    assetId: entry.assetId,
    messageId: "memory-reverted",
    params: { title: entry.title, from: req.targetRevision, revision: nextRev },
    ok: true,
  })
  void emit("memory://changed", { entryId: entry.id, revision: entry.revision })
  return entry
}

function deleteMemoryEntry(id: string, expectedRevision?: number) {
  const idx = db.memoryEntries.findIndex((e) => e.id === id)
  if (idx < 0) fail("not-found")
  const entry = db.memoryEntries[idx]
  if (expectedRevision !== undefined && entry.revision !== expectedRevision) fail("memory-stale")
  db.memoryEntries.splice(idx, 1)
  delete db.memoryRevisions[id]
  db.memoryLinks = db.memoryLinks.filter(
    (l) => !((l.fromKind === "memory" && l.fromId === id) || (l.toKind === "memory" && l.toId === id))
  )
  logActivity({
    kind: "memory",
    assetId: entry.assetId,
    messageId: "memory-deleted",
    params: { title: entry.title },
    ok: true,
  })
  void emit("memory://changed", { entryId: id, revision: entry.revision + 1 })
}

function runMemoryMaintenance(req?: MemoryMaintenanceRequest): MemoryOverview {
  const ts = now()
  const assetIds = new Set(db.assets.map((a) => a.id))
  const projectIds = new Set(db.projects.map((p) => p.id))
  for (const e of db.memoryEntries) {
    if (e.status === "archived" || e.status === "conflicted") continue
    if (e.projectId && !projectIds.has(e.projectId)) {
      e.status = "possibly-stale"
      e.staleReason = { id: "project-missing" }
    } else if (e.assetIds.some((aid) => !assetIds.has(aid))) {
      e.status = "possibly-stale"
      e.staleReason = { id: "asset-missing" }
    }
  }
  if (req?.markOrganized) {
    db.memoryOrganizeMeta = { writesSinceOrganize: 0, lastOrganizedAt: ts }
  }
  logActivity({
    kind: "memory",
    messageId: "memory-maintained",
    params: { entries: db.memoryEntries.length, organized: req?.markOrganized ? "yes" : "no" },
    ok: true,
  })
  void emit("memory://changed", { entryId: "*", revision: ++db.collectionRevision })
  return getMemoryOverview()
}

function promoteLegacyNote(req: PromoteLegacyNoteRequest): MemoryEntry {
  const note = db.notes.find((n) => n.id === req.id && n.status === "pending") ?? fail("not-found")
  if (note.flags.includes("injection")) fail("memory-has-injection")
  if (note.flags.includes("secret") && (req.text === undefined || req.text.trim() === note.text.trim())) {
    fail("note-has-secret")
  }
  const text = (req.text ?? note.text).trim()
  if (!text || [...text].length > 500) fail("settings-invalid")
  securityCheck(text)

  const asset = db.assets.find((a) => a.id === note.assetId) ?? fail("not-found")
  if (disabledExports(asset).some(([, value]) => text.includes(value))) fail("memory-export-disabled")
  const ts = now()
  const slug = slugOf(handleOf(asset), "asset")
  const id = newId("mem")
  const firstSentence = text.split(/[。.;；\n]/)[0]?.trim() || text
  const title = firstSentence.length > 72 ? `${firstSentence.slice(0, 71)}…` : firstSentence
  const entry: MemoryEntry = {
    id,
    scope: "asset",
    topic: slug,
    filePath: `assets/${slug}.md`,
    assetId: asset.id,
    assetIds: [asset.id],
    title,
    content: text,
    kind: "experience",
    status: "active",
    conflictIds: [],
    source: "migration-inbox",
    verificationEvidence: "核对旧收件箱笔记后并入",
    verifiedAt: ts,
    writtenDate: note.writtenAt.slice(0, 10),
    revision: 1,
    legacySourceKey: `inbox-note:${note.id}`,
    createdAt: ts,
    updatedAt: ts,
  }
  const rev: MemoryRevision = {
    id: newId("mrev"),
    entryId: id,
    revision: 1,
    title,
    content: text,
    kind: "experience",
    status: "active",
    assetIds: [asset.id],
    source: "migration-inbox",
    verificationEvidence: entry.verificationEvidence,
    verifiedAt: ts,
    snapshotPath: `.revisions/${id}/rev_0001.md`,
    createdAt: ts,
  }
  db.memoryEntries.unshift(entry)
  db.memoryRevisions[id] = [rev]
  note.text = text
  note.flags = []
  note.status = "merged"

  logActivity({
    kind: "memory",
    assetId: asset.id,
    messageId: "memory-saved",
    params: { title: entry.title, scope: entry.scope, revision: 1 },
    ok: true,
  })
  void emit("notes://new", { assetId: asset.id, count: 0 })
  void emit("memory://changed", { entryId: id, revision: entry.revision })
  return entry
}

function nodeKey(kind: MemoryNodeKind, id: string): string {
  return `${kind}:${id}`
}

function shortId(id: string): string {
  return id.length > 12 ? id.slice(-6) : id
}

function upsertMockLink(input: MemoryLinkInput, source: "user" | "agent", ts: string): MemoryLink {
  const fromKind = input.fromKind ?? fail("settings-invalid")
  const fromId = input.fromId?.trim() || fail("settings-invalid")
  const toKind = input.toKind
  const toId = input.toId.trim() || fail("settings-invalid")
  if (fromKind === toKind && fromId === toId) fail("settings-invalid")
  if (fromKind !== "memory" && toKind !== "memory") fail("settings-invalid")
  if (input.meaning?.trim()) securityCheck(input.meaning)
  if (input.evidence?.trim()) securityCheck(input.evidence)
  const existing = input.id
    ? db.memoryLinks.find((l) => l.id === input.id)
    : db.memoryLinks.find(
        (l) =>
          l.fromKind === fromKind &&
          l.fromId === fromId &&
          l.toKind === toKind &&
          l.toId === toId &&
          l.relation === input.relation
      )
  if (input.expectedRevision !== undefined && existing?.revision !== input.expectedRevision) fail("memory-stale")
  const next: MemoryLink = {
    id: existing?.id ?? newId("mlk"),
    fromKind,
    fromId,
    toKind,
    toId,
    relation: input.relation,
    meaning: input.meaning?.trim() || existing?.meaning,
    source,
    verification: input.verification ?? existing?.verification ?? "verified",
    caller: existing?.caller,
    evidence: input.evidence?.trim() || existing?.evidence,
    revision: existing ? existing.revision + 1 : 1,
    createdAt: existing?.createdAt ?? ts,
    updatedAt: ts,
  }
  if (existing) {
    Object.assign(existing, next)
  } else {
    db.memoryLinks.push(next)
  }
  return next
}

function buildMockGraph(focusKind?: MemoryNodeKind, focusId?: string, hops?: number): MemoryGraphSnapshot {
  const nowMs = Date.now()
  const prjMap = new Map(db.projects.map((p) => [p.id, p]))
  const astMap = new Map(db.assets.map((a) => [a.id, a]))
  const memMap = new Map(db.memoryEntries.filter((e) => e.status !== "archived").map((e) => [e.id, e]))

  const prjCounts = new Map<string, number>()
  for (const p of prjMap.values()) {
    const k = p.name.trim().toLowerCase()
    prjCounts.set(k, (prjCounts.get(k) ?? 0) + 1)
  }
  const astCounts = new Map<string, number>()
  for (const a of astMap.values()) {
    const k = a.name.trim().toLowerCase()
    astCounts.set(k, (astCounts.get(k) ?? 0) + 1)
  }
  const memCounts = new Map<string, number>()
  for (const e of memMap.values()) {
    const k = e.title.trim().toLowerCase()
    memCounts.set(k, (memCounts.get(k) ?? 0) + 1)
  }

  const assetOwner = new Map<string, string>()
  for (const p of prjMap.values()) {
    for (const l of p.links) {
      if (l.status === "confirmed" && l.verification === "valid" && astMap.has(l.assetId) && !assetOwner.has(l.assetId)) {
        assetOwner.set(l.assetId, p.id)
      }
    }
  }

  const edges: MemoryGraphEdge[] = []
  const seenIds = new Set<string>()
  const explicitPairs = new Set<string>()
  const memOwner = new Map<string, string>()

  const hasEndpoint = (kind: MemoryNodeKind, id: string) =>
    kind === "project" ? prjMap.has(id) : kind === "asset" ? astMap.has(id) : memMap.has(id)

  for (const l of db.memoryLinks) {
    if (!hasEndpoint(l.fromKind, l.fromId) || !hasEndpoint(l.toKind, l.toId)) continue
    const fk = nodeKey(l.fromKind, l.fromId)
    const tk = nodeKey(l.toKind, l.toId)
    if (fk === tk) continue
    if (l.fromKind === "memory" && l.toKind === "project" && !memOwner.has(l.fromId)) memOwner.set(l.fromId, l.toId)
    if (l.toKind === "memory" && l.fromKind === "project" && !memOwner.has(l.toId)) memOwner.set(l.toId, l.fromId)
    explicitPairs.add(fk < tk ? `${fk}|${tk}` : `${tk}|${fk}`)
    if (seenIds.add(l.id)) {
      edges.push({
        id: l.id,
        fromKey: fk,
        toKey: tk,
        fromKind: l.fromKind,
        fromId: l.fromId,
        toKind: l.toKind,
        toId: l.toId,
        relation: l.relation,
        meaning: l.meaning,
        source: l.source,
        verification: l.verification,
        evidence: l.evidence,
        removable: l.source === "agent" || l.source === "user",
      })
    }
  }

  for (const p of prjMap.values()) {
    const byAsset = new Map<string, typeof p.links>()
    for (const l of p.links) {
      if (l.status === "confirmed" && l.verification === "valid" && astMap.has(l.assetId)) {
        const list = byAsset.get(l.assetId) ?? []
        list.push(l)
        byAsset.set(l.assetId, list)
      }
    }
    for (const [aid, list] of byAsset) {
      const id = `prj:${p.id}:${aid}`
      if (seenIds.has(id)) continue
      seenIds.add(id)
      const relation = list.some((l) => l.role === "deployment")
        ? "deploys-to"
        : list.some((l) => l.role === "dependency" || l.role === "release-source")
          ? "depends-on"
          : "relates-to"
      const meaning = [...new Set(list.map((l) => (l.domain || l.scopeItemName ? `${l.role} (${l.domain || l.scopeItemName})` : l.role)))].join(", ")
      edges.push({
        id,
        fromKey: nodeKey("project", p.id),
        toKey: nodeKey("asset", aid),
        fromKind: "project",
        fromId: p.id,
        toKind: "asset",
        toId: aid,
        relation,
        meaning,
        source: "confirmed-project-link",
        verification: "verified",
        removable: false,
      })
    }
  }

  // 资源自动关系（与 Rust wiki.rs relations::derive 对齐：DNS 指向与跳板机依赖）
  if (astMap.has("ast_cloudflare") && astMap.has("ast_hk_edge") && !seenIds.has("rel:dns:ast_cloudflare:ast_hk_edge")) {
    seenIds.add("rel:dns:ast_cloudflare:ast_hk_edge")
    edges.push({
      id: "rel:dns:ast_cloudflare:ast_hk_edge",
      fromKey: nodeKey("asset", "ast_cloudflare"),
      toKey: nodeKey("asset", "ast_hk_edge"),
      fromKind: "asset",
      fromId: "ast_cloudflare",
      toKind: "asset",
      toId: "ast_hk_edge",
      relation: "relates-to",
      meaning: "dns",
      source: "asset-relation",
      verification: "verified",
      removable: false,
    })
  }
  if (astMap.has("ast_sg_db") && astMap.has("ast_hk_edge") && !seenIds.has("rel:proxy:ast_sg_db:ast_hk_edge")) {
    seenIds.add("rel:proxy:ast_sg_db:ast_hk_edge")
    edges.push({
      id: "rel:proxy:ast_sg_db:ast_hk_edge",
      fromKey: nodeKey("asset", "ast_sg_db"),
      toKey: nodeKey("asset", "ast_hk_edge"),
      fromKind: "asset",
      fromId: "ast_sg_db",
      toKind: "asset",
      toId: "ast_hk_edge",
      relation: "depends-on",
      meaning: "proxy-jump",
      source: "asset-relation",
      verification: "verified",
      removable: false,
    })
  }

  for (const e of memMap.values()) {
    const mk = nodeKey("memory", e.id)
    const verification = e.kind === "inferred" ? "unverified" : "verified"
    if (e.projectId && prjMap.has(e.projectId)) {
      const pk = nodeKey("project", e.projectId)
      const pair = mk < pk ? `${mk}|${pk}` : `${pk}|${mk}`
      const id = `scope:prj:${e.id}:${e.projectId}`
      if (!explicitPairs.has(pair) && !seenIds.has(id)) {
        seenIds.add(id)
        edges.push({
          id,
          fromKey: mk,
          toKey: pk,
          fromKind: "memory",
          fromId: e.id,
          toKind: "project",
          toId: e.projectId,
          relation: "documents",
          meaning: e.topic,
          source: "memory-scope",
          verification,
          removable: false,
        })
      }
    }
    const scopeAssets = new Set([...e.assetIds, ...(e.assetId ? [e.assetId] : [])])
    for (const aid of scopeAssets) {
      if (!astMap.has(aid)) continue
      const ak = nodeKey("asset", aid)
      const pair = mk < ak ? `${mk}|${ak}` : `${ak}|${mk}`
      const id = `scope:ast:${e.id}:${aid}`
      if (!explicitPairs.has(pair) && !seenIds.has(id)) {
        seenIds.add(id)
        edges.push({
          id,
          fromKey: mk,
          toKey: ak,
          fromKind: "memory",
          fromId: e.id,
          toKind: "asset",
          toId: aid,
          relation: "documents",
          meaning: e.topic,
          source: "memory-scope",
          verification,
          removable: false,
        })
      }
    }
  }

  const allNodes = new Map<string, MemoryGraphNode>()
  for (const p of prjMap.values()) {
    const dup = (prjCounts.get(p.name.trim().toLowerCase()) ?? 0) > 1
    const base = p.summary.trim() || `${p.links.filter((l) => l.status === "confirmed").length} links`
    allNodes.set(nodeKey("project", p.id), {
      key: nodeKey("project", p.id),
      kind: "project",
      id: p.id,
      title: p.name,
      subtitle: dup ? `${base} · ${p.id}` : base,
      projectId: p.id,
      revision: p.revision,
      createdAt: p.createdAt,
      updatedAt: p.updatedAt,
      recent: false,
      linkCount: 0,
    })
  }
  for (const a of astMap.values()) {
    const dup = (astCounts.get(a.name.trim().toLowerCase()) ?? 0) > 1
    const rawSub = a.type === "vps" ? a.connection.sshAlias || "ssh" : a.account || a.cliProvider
    allNodes.set(nodeKey("asset", a.id), {
      key: nodeKey("asset", a.id),
      kind: "asset",
      id: a.id,
      title: a.name,
      subtitle: dup ? `${rawSub} · ${shortId(a.id)}` : rawSub,
      assetType: a.type,
      provider: a.type === "cli" ? a.cliProvider : undefined,
      projectId: assetOwner.get(a.id),
      assetId: a.id,
      createdAt: a.createdAt,
      updatedAt: a.updatedAt,
      recent: false,
      linkCount: 0,
    })
  }
  for (const e of memMap.values()) {
    const dup = (memCounts.get(e.title.trim().toLowerCase()) ?? 0) > 1
    const targetName =
      e.scope === "global"
        ? `global · ${e.topic}`
        : e.scope === "project"
          ? `${prjMap.get(e.projectId ?? "")?.name ?? "project"} · ${e.topic}`
          : `${astMap.get(e.assetId ?? "")?.name ?? "asset"} · ${e.topic}`
    const updatedMs = Date.parse(e.updatedAt)
    allNodes.set(nodeKey("memory", e.id), {
      key: nodeKey("memory", e.id),
      kind: "memory",
      id: e.id,
      title: e.title,
      subtitle: dup ? `${targetName} · ${shortId(e.id)}` : targetName,
      scope: e.scope,
      memoryKind: e.kind,
      memoryStatus: e.status,
      projectId: e.projectId ?? memOwner.get(e.id) ?? (e.assetId ? assetOwner.get(e.assetId) : undefined),
      assetId: e.assetId && astMap.has(e.assetId) ? e.assetId : undefined,
      revision: e.revision,
      verifiedAt: e.verifiedAt,
      createdAt: e.createdAt,
      updatedAt: e.updatedAt,
      recent: Number.isFinite(updatedMs) && nowMs - updatedMs <= 24 * 60 * 60 * 1000,
      linkCount: 0,
    })
  }

  let keptEdges = edges
  let keptKeys: Set<string> | null = null
  if (focusKind && focusId) {
    const center = nodeKey(focusKind, focusId)
    if (!allNodes.has(center)) fail("not-found", { id: focusId })
    const depth = Math.max(1, Math.min(2, Math.round(hops ?? 1)))
    keptKeys = new Set([center])
    for (let step = 0; step < depth; step++) {
      const frontier = new Set(keptKeys)
      for (const edge of edges) {
        if (frontier.has(edge.fromKey)) keptKeys.add(edge.toKey)
        if (frontier.has(edge.toKey)) keptKeys.add(edge.fromKey)
      }
    }
    keptEdges = edges.filter((e) => keptKeys!.has(e.fromKey) && keptKeys!.has(e.toKey))
  }

  const deg = new Map<string, number>()
  for (const e of keptEdges) {
    deg.set(e.fromKey, (deg.get(e.fromKey) ?? 0) + 1)
    deg.set(e.toKey, (deg.get(e.toKey) ?? 0) + 1)
  }
  const nodes = [...allNodes.values()]
    .filter((n) => !keptKeys || keptKeys.has(n.key))
    .map((n) => ({ ...n, linkCount: deg.get(n.key) ?? 0 }))

  return {
    nodes,
    edges: keptEdges,
    projectCount: nodes.filter((n) => n.kind === "project").length,
    assetCount: nodes.filter((n) => n.kind === "asset").length,
    memoryCount: nodes.filter((n) => n.kind === "memory").length,
    syncPending: false,
  }
}

function mockBacklinks(kind: MemoryNodeKind, id: string): MemoryBacklink[] {
  const graph = buildMockGraph()
  const byKey = new Map(graph.nodes.map((n) => [n.key, n]))
  const key = nodeKey(kind, id)
  const out: MemoryBacklink[] = []
  for (const e of graph.edges) {
    const outgoing = e.fromKey === key
    const incoming = e.toKey === key
    if (!outgoing && !incoming) continue
    const peer = byKey.get(outgoing ? e.toKey : e.fromKey)
    if (!peer) continue
    out.push({
      linkId: e.id,
      revision: db.memoryLinks.find((link) => link.id === e.id)?.revision,
      peerKind: peer.kind,
      peerId: peer.id,
      peerTitle: peer.title,
      peerSubtitle: peer.subtitle,
      direction: outgoing ? "outgoing" : "incoming",
      relation: e.relation,
      meaning: e.meaning,
      source: e.source,
      verification: e.verification,
      evidence: e.evidence,
      removable: e.removable,
    })
  }
  return out
}

function searchMemory(query: MemorySearchQuery): MemorySearchResult {
  const tokens = (query.query ?? "")
    .trim()
    .toLowerCase()
    .split(/\s+/)
    .filter(Boolean)
  const hits: MemorySearchHit[] = []
  for (const entry of db.memoryEntries) {
    if (entry.status === "archived") continue
    if (query.scope && entry.scope !== query.scope) continue
    if (query.projectId && entry.projectId !== query.projectId) continue
    if (query.assetId && entry.assetId !== query.assetId && !entry.assetIds.includes(query.assetId)) continue
    if (query.topic && entry.topic.toLowerCase() !== query.topic.toLowerCase()) continue
    const links = mockBacklinks("memory", entry.id)
    const hay = `${entry.id} ${entry.title} ${entry.topic} ${entry.content} ${entry.verificationEvidence ?? ""} ${links.map((l) => `${l.peerTitle} ${l.meaning ?? ""}`).join(" ")}`.toLowerCase()
    if (tokens.some((t) => !hay.includes(t))) continue
    hits.push({
      entry,
      snippet: entry.content.slice(0, 160),
      score: tokens.length ? 30 : 10,
      links,
    })
  }
  const totalVisible = hits.length
  return { hits: hits.slice(0, query.limit ?? 20), totalVisible }
}

function getMemoryDetail(entryId: string): MemoryEntryDetail {
  const entry = db.memoryEntries.find((e) => e.id === entryId) ?? fail("not-found", { id: entryId })
  return {
    entry,
    links: mockBacklinks("memory", entry.id),
    revisions: db.memoryRevisions[entry.id] ?? [],
  }
}

function saveMemoryLink(input: MemoryLinkInput): MemoryLink {
  const ts = now()
  const link = upsertMockLink(input, "user", ts)
  logActivity({
    kind: "memory",
    messageId: "memory-link-saved",
    params: { relation: link.relation, from: link.fromId, to: link.toId },
    ok: true,
  })
  void emit("memory://changed", { entryId: "*", revision: ++db.collectionRevision })
  return link
}

function deleteMemoryLink(id: string) {
  const idx = db.memoryLinks.findIndex((l) => l.id === id)
  if (idx < 0) fail("not-found", { id })
  const [removed] = db.memoryLinks.splice(idx, 1)
  rememberLinkDeletion(removed)
  logActivity({
    kind: "memory",
    messageId: "memory-link-deleted",
    params: { relation: removed.relation, from: removed.fromId, to: removed.toId },
    ok: true,
  })
  void emit("memory://changed", { entryId: "*", revision: ++db.collectionRevision })
}

type Args = Record<string, unknown>

export const memoryHandlers: Record<string, (a: Args) => unknown> = {
  get_memory_overview: () => getMemoryOverview(),
  list_memory_revisions: (a) => db.memoryRevisions[a.entryId as string] ?? [],
  get_memory_graph: (a) =>
    buildMockGraph(
      a.focusKind as MemoryNodeKind | undefined,
      a.focusId as string | undefined,
      a.hops as number | undefined
    ),
  search_memory: (a) => searchMemory((a.query as MemorySearchQuery | undefined) ?? {}),
  get_memory_detail: (a) => getMemoryDetail(a.entryId as string),
  save_memory_link: (a) => saveMemoryLink(a.input as MemoryLinkInput),
  delete_memory_link: (a) => deleteMemoryLink(a.id as string),
  save_memory_entry: (a) => saveMemoryEntry(a.input as MemoryEntryInput),
  revert_memory_entry: (a) => revertMemoryEntry(a.req as MemoryRevertRequest),
  delete_memory_entry: (a) => deleteMemoryEntry(a.id as string, a.expectedRevision as number | undefined),
  run_memory_maintenance: (a) => runMemoryMaintenance(a.req as MemoryMaintenanceRequest | undefined),
  promote_legacy_note: (a) => promoteLegacyNote(a.req as PromoteLegacyNoteRequest),
}
