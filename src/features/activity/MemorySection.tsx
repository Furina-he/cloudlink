import { CircleXIcon, CopyIcon, InfoIcon, PlusIcon, RefreshCwIcon, TriangleAlertIcon } from "lucide-react"
import { AnimatePresence, motion } from "motion/react"
import { useMemo, useState } from "react"

import type { AgentNote, MemoryEntry, MemoryScope } from "@/bindings"
import { InvocationAvatar, invocationName } from "@/components/app/InvocationAvatar"
import { FoldRow, ListGroup, ListNote, PrefRow } from "@/components/app/SettingsList"
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog"
import { Button } from "@/components/ui/button"
import { Spinner } from "@/components/ui/spinner"
import { Textarea } from "@/components/ui/textarea"
import { toast } from "@/components/ui/toast"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { toastError } from "@/features/servers/actions"
import { copy } from "@/lib/copy"
import { formatDay } from "@/lib/format"
import { toIpcError } from "@/lib/ipc"
import { useAssetStore } from "@/stores/assets"
import { useMemoryStore } from "@/stores/memory"
import { useNotesStore } from "@/stores/notes"
import { useProjectStore } from "@/stores/projects"
import { MemoryEditorDialog } from "./MemoryEditorDialog"
import { MemoryRevisionsDialog } from "./MemoryRevisionsDialog"

type ScopeFilter = "all" | MemoryScope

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

export function MemorySection() {
  const overview = useMemoryStore((s) => s.overview)
  const entries = useMemoryStore((s) => s.entries)
  const maintaining = useMemoryStore((s) => s.maintaining)
  const notesByAsset = useNotesStore((s) => s.byAsset)
  const assetsById = useAssetStore((s) => s.byId)
  const projectsById = useProjectStore((s) => s.byId)

  const [scope, setScope] = useState<ScopeFilter>("all")
  const [editorState, setEditorState] = useState<{ open: boolean; entry?: MemoryEntry }>({ open: false })
  const [revisionsFor, setRevisionsFor] = useState<MemoryEntry | null>(null)
  const [deleteTarget, setDeleteTarget] = useState<MemoryEntry | null>(null)
  const [deleting, setDeleting] = useState(false)

  const legacyNotes = useMemo(
    () => Object.values(notesByAsset).flat().sort((a, b) => b.writtenAt.localeCompare(a.writtenAt)),
    [notesByAsset]
  )

  const activeEntries = useMemo(
    () => entries.filter((e) => e.status !== "archived"),
    [entries]
  )

  const shown = useMemo(
    () => activeEntries.filter((e) => scope === "all" || e.scope === scope),
    [activeEntries, scope]
  )

  const advice = overview?.index.l2Advice
  const idx = overview?.index

  const targetLabel = (e: MemoryEntry) => {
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

  const confirmDelete = () => {
    if (!deleteTarget) return
    const target = deleteTarget
    setDeleting(true)
    void useMemoryStore
      .getState()
      .remove(target.id, target.revision)
      .then(() => {
        setDeleteTarget(null)
        toast.add({ title: copy.memory.deletedToast(target.title) })
      })
      .catch(toastError)
      .finally(() => setDeleting(false))
  }

  const controls = (
    <>
      <ToggleGroup
        aria-label={copy.memory.scopeFilterLabel}
        variant="outline"
        size="sm"
        spacing={0}
        value={[scope]}
        onValueChange={(next) => next[0] && setScope(next[0] as ScopeFilter)}
      >
        {(["all", "global", "asset", "project"] as const).map((s) => (
          <ToggleGroupItem key={s} value={s} className="px-2.5">
            {copy.memory.scope[s]}
          </ToggleGroupItem>
        ))}
      </ToggleGroup>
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
        onClick={() => setEditorState({ open: true })}
      >
        <PlusIcon data-icon="inline-start" />
        {copy.memory.addButton}
      </Button>
    </>
  )

  return (
    <>
      <ListGroup
        id="feed-memory"
        title={copy.memory.sectionTitle}
        count={shown.length}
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

        {shown.length === 0 ? (
          <p className="px-3.5 py-3 text-xs text-muted-foreground">
            {activeEntries.length === 0 ? copy.memory.empty : copy.memory.emptyFiltered}
          </p>
        ) : (
          shown.map((entry) => {
            const isWarn = entry.status === "possibly-stale" || entry.status === "conflicted"
            const who = entry.caller ? invocationName(entry.caller) : copy.memory.source[entry.source]
            const staleText = entry.staleReason
              ? copy.memory.staleReason[entry.staleReason.id](entry.staleReason.params)
              : undefined
            const metaParts = [
              who,
              entry.writtenDate,
              entry.verificationEvidence ? copy.memory.evidencePrefix(entry.verificationEvidence) : undefined,
              `v${entry.revision}`,
            ].filter(Boolean)

            return (
              <PrefRow
                key={entry.id}
                warn={isWarn}
                label={
                  <span className="flex flex-wrap items-baseline gap-x-1.5 gap-y-0.5">
                    <span>{entry.title}</span>
                    <span className="text-xs font-normal text-muted-foreground">
                      · {targetLabel(entry)} · {copy.memory.kind[entry.kind]}
                    </span>
                  </span>
                }
                hint={
                  <span className="flex flex-col gap-0.5">
                    <span className="text-fg-2 break-words whitespace-pre-wrap">{entry.content}</span>
                    <span>{metaParts.join(" · ")}</span>
                    {staleText && <span className="text-warning">{staleText}</span>}
                  </span>
                }
              >
                <Button
                  type="button"
                  variant="ghost"
                  size="xs"
                  onClick={() => setEditorState({ open: true, entry })}
                >
                  {copy.memory.editAction}
                </Button>
                <Button
                  type="button"
                  variant="ghost"
                  size="xs"
                  onClick={() => setRevisionsFor(entry)}
                >
                  {copy.memory.revisionsAction}
                </Button>
                <Button
                  type="button"
                  variant="ghost"
                  size="xs"
                  onClick={() => setDeleteTarget(entry)}
                >
                  {copy.memory.deleteAction}
                </Button>
              </PrefRow>
            )
          })
        )}

        <ListNote icon={<InfoIcon />}>
          {copy.memory.honestNote}
          {idx ? ` ${copy.memory.indexBudget(idx.lineCount, idx.lineLimit, idx.byteCount, idx.byteLimit)}` : ""}
        </ListNote>
      </ListGroup>

      {editorState.open && (
        <MemoryEditorDialog
          entry={editorState.entry}
          onClose={() => setEditorState({ open: false })}
        />
      )}

      {revisionsFor && (
        <MemoryRevisionsDialog
          entry={revisionsFor}
          onClose={() => setRevisionsFor(null)}
        />
      )}

      <AlertDialog open={!!deleteTarget} onOpenChange={(o) => !o && !deleting && setDeleteTarget(null)}>
        <AlertDialogContent size="sm">
          <AlertDialogHeader>
            <AlertDialogTitle>{deleteTarget ? copy.memory.deleteTitle(deleteTarget.title) : ""}</AlertDialogTitle>
            <AlertDialogDescription>{copy.memory.deleteDescription}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={deleting}>{copy.common.cancel}</AlertDialogCancel>
            <AlertDialogAction variant="destructive" disabled={deleting} onClick={confirmDelete}>
              {copy.memory.deleteAction}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  )
}
