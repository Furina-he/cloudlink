// Mock 命令：P11c 分层共享记忆（PRD §3.5、§3.6、F-312、§8.8.3）
// 记忆修改、回退、删除与旧笔记并入绝不触发 recompile()。
import { emit } from "@tauri-apps/api/event"

import type {
  MemoryEntry,
  MemoryEntryInput,
  MemoryIndex,
  MemoryMaintenanceRequest,
  MemoryOrganizeReasonId,
  MemoryOverview,
  MemoryRevertRequest,
  MemoryRevision,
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

  if (existing) {
    Object.assign(existing, entry)
  } else {
    db.memoryEntries.unshift(entry)
  }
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

type Args = Record<string, unknown>

export const memoryHandlers: Record<string, (a: Args) => unknown> = {
  get_memory_overview: () => getMemoryOverview(),
  list_memory_revisions: (a) => db.memoryRevisions[a.entryId as string] ?? [],
  save_memory_entry: (a) => saveMemoryEntry(a.input as MemoryEntryInput),
  revert_memory_entry: (a) => revertMemoryEntry(a.req as MemoryRevertRequest),
  delete_memory_entry: (a) => deleteMemoryEntry(a.id as string, a.expectedRevision as number | undefined),
  run_memory_maintenance: (a) => runMemoryMaintenance(a.req as MemoryMaintenanceRequest | undefined),
  promote_legacy_note: (a) => promoteLegacyNote(a.req as PromoteLegacyNoteRequest),
}
