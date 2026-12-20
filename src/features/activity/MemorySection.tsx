import {
  ChevronRightIcon,
  CircleXIcon,
  CopyIcon,
  InfoIcon,
  PlusIcon,
  RefreshCwIcon,
  TriangleAlertIcon,
} from "lucide-react"
import { AnimatePresence, motion } from "motion/react"
import { useMemo, useState } from "react"

import type { AgentNote, MemoryEntry } from "@/bindings"
import { InvocationAvatar, invocationName } from "@/components/app/InvocationAvatar"
import { FoldRow, ListGroup, ListNote, PrefRow } from "@/components/app/SettingsList"
import { Button } from "@/components/ui/button"
import { Spinner } from "@/components/ui/spinner"
import { Textarea } from "@/components/ui/textarea"
import { toast } from "@/components/ui/toast"
import { toastError } from "@/features/servers/actions"
import { copy } from "@/lib/copy"
import { formatDay, formatRelative } from "@/lib/format"
import { toIpcError } from "@/lib/ipc"
import { cn } from "@/lib/utils"
import { useAssetStore } from "@/stores/assets"
import { useMemoryStore } from "@/stores/memory"
import { useNotesStore } from "@/stores/notes"
import { useProjectStore } from "@/stores/projects"
import { useUIStore } from "@/stores/ui"
import { MemoryEditorDialog } from "./MemoryEditorDialog"

/** 旧收件箱待核对笔记行：命中密钥需编辑后才可并入共享记忆，疑似注入只能忽略（PRD §6.7） */
function LegacyNoteRow({ note }: { note: AgentNote }) {
  const name = useAssetStore((s) => s.byId[note.assetId]?.name ?? copy.feed.deletedAsset)
  const [editing, setEditing] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const secret = note.flags.includes("secret")
  const injection = note.flags.includes("injection")
  const textId = `legacy-note-${note.id}`

  const promote = async (text?: string) => {
    setBusy(true)
    try {
      await useMemoryStore.getState().promoteLegacyNote({ id: note.id, text })
      toast.add({ title: copy.memory.legacyPromoted(name), type: "success" })
    } catch (e) {
      if (toIpcError(e).id === "memory-export-disabled") setEditing(text ?? note.text)
      toastError(e)
    } finally {
      setBusy(false)
    }
  }

  const dismiss = () =>
    void useNotesStore
      .getState()
      .dismiss([note.id])
      .then(() => toast.add({ title: copy.feed.dismissed }))
      .catch(toastError)

  return (
    <div role="listitem" className="flex flex-col gap-2 px-3.5 py-3">
      <div className="flex items-center gap-2.5">
        <InvocationAvatar />
        <span className="flex-1 text-[13px] font-medium">{copy.feed.noteAsk(name)}</span>
        <time dateTime={note.writtenAt} className="text-xs text-muted-foreground">
          {formatDay(note.writtenAt)}
        </time>
      </div>
      <div className="flex flex-col gap-2 pl-8">
        {editing === null ? (
          <p id={textId} className="text-[13px] break-words whitespace-pre-wrap">
            {note.text}
          </p>
        ) : (
          <Textarea
            aria-label={copy.feed.editLabel}
            value={editing}
            onChange={(e) => setEditing(e.target.value)}
            rows={3}
            autoFocus
          />
        )}
        {secret && (
          <p className="flex items-center gap-1.5 text-xs text-warning">
            <TriangleAlertIcon className="size-3.5 shrink-0" aria-hidden />
            <span className="font-medium">{copy.feed.needsEdit}</span>
            {copy.feed.secretHint}
          </p>
        )}
        {injection && (
          <p className="flex items-center gap-1.5 text-xs text-destructive">
            <CircleXIcon className="size-3.5 shrink-0" aria-hidden />
            {copy.feed.injectionHint}
          </p>
        )}
        <div className="flex gap-1.5">
          {editing === null ? (
            <>
              {!injection &&
                (secret ? (
                  <Button size="sm" disabled={busy} onClick={() => setEditing(note.text)} aria-describedby={textId}>
                    {copy.feed.edit}
                  </Button>
                ) : (
                  <Button size="sm" disabled={busy} onClick={() => void promote()} aria-describedby={textId}>
                    {busy && <Spinner data-icon="inline-start" aria-hidden />}
                    {copy.memory.legacyPromote}
                  </Button>
                ))}
              <Button variant="outline" size="sm" disabled={busy} onClick={dismiss} aria-describedby={textId}>
                {copy.feed.dismiss}
              </Button>
            </>
          ) : (
            <>
              <Button size="sm" disabled={busy || !editing.trim()} onClick={() => void promote(editing.trim())}>
                {busy && <Spinner data-icon="inline-start" aria-hidden />}
                {copy.memory.legacyPromote}
              </Button>
              <Button variant="outline" size="sm" onClick={() => setEditing(null)}>
                {copy.feed.cancelEdit}
              </Button>
            </>
          )}
        </div>
      </div>
    </div>
  )
}

/** P14 动态页「记忆更新」（PRD §6.7、DESIGN.md）：展示实际写入的变更并直达「记忆」详情，保留旧笔记核对路径 */
export function MemorySection() {
  const overview = useMemoryStore((s) => s.overview)
  const entries = useMemoryStore((s) => s.entries)
  const links = useMemoryStore((s) => s.links)
  const maintaining = useMemoryStore((s) => s.maintaining)
  const notesByAsset = useNotesStore((s) => s.byAsset)
  const assetsById = useAssetStore((s) => s.byId)
  const projectsById = useProjectStore((s) => s.byId)

  const [editorOpen, setEditorOpen] = useState(false)

  const legacyNotes = useMemo(
    () => Object.values(notesByAsset).flat().sort((a, b) => b.writtenAt.localeCompare(a.writtenAt)),
    [notesByAsset]
  )

  const activeEntries = useMemo(
    () => entries.filter((e) => e.status !== "archived"),
    [entries]
  )

  const relatedNamesByEntry = useMemo(() => {
    const map = new Map<string, string[]>()
    const entryTitles = new Map(activeEntries.map((e) => [e.id, e.title]))
    const add = (entryId: string, name?: string) => {
      if (!name) return
      const list = map.get(entryId) ?? []
      if (!list.includes(name)) list.push(name)
      map.set(entryId, list)
    }
    for (const entry of activeEntries) {
      if (entry.projectId) add(entry.id, projectsById[entry.projectId]?.name)
      if (entry.assetId) add(entry.id, assetsById[entry.assetId]?.name)
      for (const aid of entry.assetIds) add(entry.id, assetsById[aid]?.name)
    }
    const resolvePeer = (kind: "project" | "asset" | "memory", id: string) =>
      kind === "asset" ? assetsById[id]?.name : kind === "project" ? projectsById[id]?.name : entryTitles.get(id)
    for (const link of links) {
      if (link.fromKind === "memory") add(link.fromId, resolvePeer(link.toKind, link.toId))
      if (link.toKind === "memory") add(link.toId, resolvePeer(link.fromKind, link.fromId))
    }
    return map
  }, [activeEntries, links, assetsById, projectsById])

  const advice = overview?.index.l2Advice
  const idx = overview?.index

  const targetSummary = (e: MemoryEntry) => {
    const related = relatedNamesByEntry.get(e.id) ?? []
    if (related.length > 0) return copy.memory.updates.relationSummary(related.slice(0, 3))
    if (e.scope === "global") return `${copy.memory.globalTarget} · ${e.topic}`
    if (e.scope === "asset") return (e.assetId && assetsById[e.assetId]?.name) ?? copy.feed.deletedAsset
    const pName = (e.projectId && projectsById[e.projectId]?.name) ?? copy.tasks.noProject
    return `${pName} · ${e.topic}`
  }

  const handleCopyOrganizePrompt = () => {
    if (!advice?.suggestedPrompt) return
    void navigator.clipboard
      .writeText(advice.suggestedPrompt)
      .then(() => toast.add({ title: copy.memory.organizeCopied }))
      .catch(() => undefined)
  }

  const handleMaintain = (markOrganized = false) => {
    void useMemoryStore
      .getState()
      .maintain({ markOrganized })
      .then(() => toast.add({ title: markOrganized ? copy.memory.organizeMarked : copy.memory.maintainedToast }))
      .catch(toastError)
  }

  const controls = (
    <div className="flex items-center gap-1">
      <Button
        type="button"
        variant="ghost"
        size="sm"
        disabled={maintaining}
        onClick={() => handleMaintain(false)}
      >
        {maintaining ? <Spinner data-icon="inline-start" aria-hidden /> : <RefreshCwIcon data-icon="inline-start" />}
        {copy.memory.maintainButton}
      </Button>
      <Button
        type="button"
        variant="outline"
        size="sm"
        onClick={() => setEditorOpen(true)}
      >
        <PlusIcon data-icon="inline-start" />
        {copy.memory.addButton}
      </Button>
      <Button
        type="button"
        variant="ghost"
        size="sm"
        onClick={() => useUIStore.getState().setView("memory")}
      >
        {copy.memory.graph.openGraph}
        <ChevronRightIcon data-icon="inline-end" />
      </Button>
    </div>
  )

  return (
    <>
      <ListGroup
        id="feed-memory"
        title={copy.memory.updates.sectionTitle}
        count={activeEntries.length}
        action={controls}
      >
        {overview?.syncPending && <PrefRow warn label={copy.memory.syncPending} />}
        {advice?.needed && (
          <PrefRow
            warn
            label={copy.memory.organizeTitle}
            hint={advice.reasons.map((r) => copy.memory.organizeReason[r]).join(" · ")}
          >
            <Button type="button" variant="outline" size="xs" onClick={handleCopyOrganizePrompt}>
              <CopyIcon data-icon="inline-start" />
              {copy.memory.organizeCopyPrompt}
            </Button>
            <Button
              type="button"
              variant="ghost"
              size="xs"
              disabled={maintaining}
              onClick={() => handleMaintain(true)}
            >
              {copy.memory.organizeMarkDone}
            </Button>
          </PrefRow>
        )}

        {legacyNotes.length > 0 && (
          <FoldRow
            defaultOpen
            label={copy.memory.legacyFoldTitle}
            hint={copy.memory.legacyFoldHint(legacyNotes.length)}
            plain
          >
            <div role="list" aria-label={copy.memory.legacyFoldTitle} className="divide-y divide-line-2">
              <AnimatePresence initial={false}>
                {legacyNotes.map((n) => (
                  <motion.div key={n.id} layout exit={{ opacity: 0, y: -4, transition: { duration: 0.12 } }}>
                    <LegacyNoteRow note={n} />
                  </motion.div>
                ))}
              </AnimatePresence>
            </div>
          </FoldRow>
        )}

        {activeEntries.length === 0 ? (
          <p className="px-3.5 py-3 text-xs text-muted-foreground">{copy.memory.updates.empty}</p>
        ) : (
          activeEntries.slice(0, 8).map((entry) => {
            const isWarn =
              entry.status === "possibly-stale" ||
              entry.status === "conflicted" ||
              entry.kind === "inferred"
            const who = entry.caller ? invocationName(entry.caller) : copy.memory.source[entry.source]
            const staleText = entry.staleReason
              ? copy.memory.staleReason[entry.staleReason.id](entry.staleReason.params)
              : undefined

            return (
              <button
                key={entry.id}
                type="button"
                data-activity-memory={entry.id}
                onClick={() => useUIStore.getState().openMemoryEntry(entry.id)}
                className={cn(
                  "flex min-h-14 w-full items-center gap-3 px-3.5 py-2.5 text-left outline-none hover:bg-card-2 focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset",
                  isWarn && "bg-warning/5 hover:bg-warning/8"
                )}
              >
                <InvocationAvatar caller={entry.caller} />
                <span className="flex min-w-0 flex-1 flex-col gap-0.5">
                  <span className="flex flex-wrap items-center gap-1.5">
                    <span className="truncate text-[13.5px] font-medium">{entry.title}</span>
                    <span
                      className={cn(
                        "inline-flex h-5 shrink-0 items-center rounded-[5px] px-1.5 font-mono text-[11px] tabular-nums",
                        isWarn ? "bg-warning-soft text-warning" : "bg-pill text-fg-2"
                      )}
                    >
                      v{entry.revision}
                    </span>
                  </span>
                  <span className="truncate text-xs text-muted-foreground">
                    {who} · {copy.memory.kind[entry.kind]} · {targetSummary(entry)}
                    {staleText ? ` · ${staleText}` : ""}
                  </span>
                </span>
                <time
                  dateTime={entry.updatedAt}
                  className="shrink-0 text-xs text-muted-foreground tabular-nums"
                >
                  {formatRelative(entry.updatedAt)}
                </time>
                <ChevronRightIcon className="size-4 shrink-0 text-faint" aria-hidden />
              </button>
            )
          })
        )}

        <ListNote icon={<InfoIcon />}>
          {copy.memory.honestNote}
          {idx ? ` ${copy.memory.indexBudget(idx.lineCount, idx.lineLimit, idx.byteCount, idx.byteLimit)}` : ""}
        </ListNote>
      </ListGroup>

      {editorOpen && <MemoryEditorDialog onClose={() => setEditorOpen(false)} />}
    </>
  )
}

