import {
  ChevronLeftIcon,
  ChevronRightIcon,
  CopyIcon,
  FolderGit2Icon,
  InfoIcon,
  PencilIcon,
  PlusIcon,
  RotateCcwIcon,
  ServerIcon,
  Trash2Icon,
} from "lucide-react"
import { useEffect, useRef, useState } from "react"

import type { MemoryBacklink, MemoryEntry, MemoryRevision } from "@/bindings"
import { invocationName } from "@/components/app/InvocationAvatar"
import { ProviderMark } from "@/components/app/ProviderMark"
import { ListGroup, ListNote, PrefRow } from "@/components/app/SettingsList"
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
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { toast } from "@/components/ui/toast"
import { MemoryEditorDialog } from "@/features/activity/MemoryEditorDialog"
import { MemoryRevisionsDialog } from "@/features/activity/MemoryRevisionsDialog"
import { toastError } from "@/features/servers/actions"
import { DetailPage } from "@/features/servers/DetailParts"
import { copy } from "@/lib/copy"
import { formatDay, formatTime } from "@/lib/format"
import { cn } from "@/lib/utils"
import { useAssetStore } from "@/stores/assets"
import { useMemoryStore } from "@/stores/memory"
import { useUIStore } from "@/stores/ui"
import { MemoryLinkDialog } from "./MemoryLinkDialog"

function PeerTile({ link }: { link: MemoryBacklink }) {
  const asset = useAssetStore((s) => (link.peerKind === "asset" ? s.byId[link.peerId] : undefined))
  if (link.peerKind === "project") {
    return (
      <div className="flex size-8 shrink-0 items-center justify-center rounded-tile bg-signal-soft text-signal">
        <FolderGit2Icon className="size-4" aria-hidden />
      </div>
    )
  }
  if (link.peerKind === "asset") {
    if (asset?.type === "cli") {
      return (
        <div className="flex size-8 shrink-0 items-center justify-center rounded-tile border border-line bg-card">
          <ProviderMark provider={asset.cliProvider} className="size-4.5" />
        </div>
      )
    }
    return (
      <div className="flex size-8 shrink-0 items-center justify-center rounded-tile bg-pill text-fg-2">
        <ServerIcon className="size-4" aria-hidden />
      </div>
    )
  }
  return (
    <div className="mg-diamond-tile size-8 shrink-0 rounded-tile">
      <span className="mg-diamond-glyph" aria-hidden />
    </div>
  )
}

/** P14 独立单列知识详情页（PRD §6.7.1、DESIGN.md）：正文、双向关联、修订历史与回退 */
export function MemoryDetailView({
  entryId,
  onMissing,
}: {
  entryId: string
  onMissing: () => void
}) {
  const titleRef = useRef<HTMLHeadingElement>(null)
  const cachedDetail = useMemoryStore((s) => s.detailById[entryId])
  const storeEntry = useMemoryStore((s) => s.entries.find((e) => e.id === entryId))
  const graphRecent = useMemoryStore((s) => {
    const node = s.graph?.nodes.find((n) => n.kind === "memory" && n.id === entryId)
    if (node) return node.recent
    const entry = s.entries.find((e) => e.id === entryId)
    return entry ? Date.now() - Date.parse(entry.updatedAt) <= 86_400_000 : false
  })
  const overview = useMemoryStore((s) => s.overview)
  const side = useUIStore((s) => s.navPosition === "side")
  const assetReturn = useUIStore((s) => s.memoryAssetReturn)
  const returnAssetName = useAssetStore((s) => (assetReturn ? s.byId[assetReturn.assetId]?.name : undefined))
  const totalCount = useMemoryStore((s) => s.entries.filter((e) => e.status !== "archived").length)

  const [loading, setLoading] = useState(!cachedDetail)
  const [editorOpen, setEditorOpen] = useState(false)
  const [linkDialogOpen, setLinkDialogOpen] = useState(false)
  const [revisionsDialogOpen, setRevisionsDialogOpen] = useState(false)
  const [deleteOpen, setDeleteOpen] = useState(false)
  const [busyAction, setBusyAction] = useState<string | null>(null)

  useEffect(() => {
    let active = true
    void useMemoryStore
      .getState()
      .loadDetail(entryId)
      .then(() => {
        if (active) setLoading(false)
      })
      .catch((e) => {
        if (!active) return
        setLoading(false)
        if (e && typeof e === "object" && "id" in e && e.id === "not-found") {
          onMissing()
        } else {
          toastError(e)
        }
      })
    return () => {
      active = false
    }
  }, [entryId, onMissing])

  const entry: MemoryEntry | undefined = cachedDetail?.entry ?? storeEntry
  const links: MemoryBacklink[] = cachedDetail?.links ?? []
  const revisions: MemoryRevision[] = cachedDetail?.revisions ?? []

  const loadedEntryId = entry?.id
  useEffect(() => {
    if (loadedEntryId) titleRef.current?.focus({ preventScroll: true })
  }, [loadedEntryId])

  if (!entry) {
    if (loading) {
      return (
        <DetailPage>
          <Skeleton className="h-7 w-24 rounded-button" />
          <Skeleton className="h-12 w-full rounded-list" />
          <Skeleton className="h-32 w-full rounded-list" />
        </DetailPage>
      )
    }
    return null
  }

  const who = entry.caller ? invocationName(entry.caller) : copy.memory.source[entry.source]
  const isWarn =
    entry.status === "possibly-stale" || entry.status === "conflicted" || entry.kind === "inferred"
  const staleBannerTitle = entry.staleReason
    ? copy.memory.staleReason[entry.staleReason.id](entry.staleReason.params)
    : entry.kind === "inferred"
      ? copy.memory.detail.inferredBannerTitle
      : null
  const recent = graphRecent
  const advice = overview?.index.l2Advice

  const handleVerify = async () => {
    setBusyAction("verify")
    try {
      await useMemoryStore.getState().save({
        id: entry.id,
        expectedRevision: entry.revision,
        scope: entry.scope,
        topic: entry.topic,
        assetId: entry.assetId,
        assetIds: entry.assetIds,
        projectId: entry.projectId,
        title: entry.title,
        content: entry.content,
        kind: entry.kind === "inferred" ? "verified-fact" : entry.kind,
        verificationEvidence: entry.verificationEvidence,
        verified: true,
        resolveConflicts: entry.status === "conflicted" ? true : undefined,
      })
      toast.add({ title: copy.memory.detail.verifiedToast, type: "success" })
    } catch (e) {
      toastError(e)
    } finally {
      setBusyAction(null)
    }
  }

  const handleRemoveLink = async (linkId: string) => {
    setBusyAction(`unlink:${linkId}`)
    try {
      await useMemoryStore.getState().removeLink(linkId)
      await useMemoryStore.getState().loadDetail(entry.id)
      toast.add({ title: copy.memory.detail.linkRemovedToast })
    } catch (e) {
      toastError(e)
    } finally {
      setBusyAction(null)
    }
  }

  const handleRevert = async (targetRevision: number) => {
    setBusyAction(`revert:${targetRevision}`)
    try {
      const updated = await useMemoryStore.getState().revert({
        entryId: entry.id,
        targetRevision,
        expectedRevision: entry.revision,
      })
      await useMemoryStore.getState().loadDetail(entry.id)
      toast.add({
        title: copy.memory.revertedToast(updated.title, updated.revision),
        type: "success",
      })
    } catch (e) {
      toastError(e)
    } finally {
      setBusyAction(null)
    }
  }

  const handleDelete = async () => {
    setBusyAction("delete")
    try {
      await useMemoryStore.getState().remove(entry.id, entry.revision)
      setDeleteOpen(false)
      toast.add({ title: copy.memory.deletedToast(entry.title) })
      onMissing()
    } catch (e) {
      toastError(e)
    } finally {
      setBusyAction(null)
    }
  }

  const handleCopyOrganize = () => {
    if (!advice?.suggestedPrompt) return
    void navigator.clipboard
      .writeText(advice.suggestedPrompt)
      .then(() => toast.add({ title: copy.memory.organizeCopied }))
      .catch(() => undefined)
  }

  const handleMarkOrganized = async () => {
    setBusyAction("organize")
    try {
      await useMemoryStore.getState().maintain({ markOrganized: true })
      toast.add({ title: copy.memory.organizeMarked })
    } catch (e) {
      toastError(e)
    } finally {
      setBusyAction(null)
    }
  }

  const dateLine = entry.verifiedAt
    ? copy.memory.detail.verifiedAt(`${formatDay(entry.verifiedAt)} ${formatTime(entry.verifiedAt)}`)
    : copy.memory.detail.recordedAt(entry.writtenDate)

  return (
    <>
      <DetailPage>
        <header className="flex flex-col gap-1.5">
          {!side && (
            <Button
              variant="ghost"
              size="sm"
              className="-ml-2 w-fit text-muted-foreground"
              onClick={() => useUIStore.getState().backFromMemory()}
              data-testid="memory-detail-back-btn"
            >
              <ChevronLeftIcon data-icon="inline-start" />
              {assetReturn && returnAssetName
                ? copy.memory.graph.backToResource(returnAssetName)
                : copy.memory.graph.backToGraph}
            </Button>
          )}
          <div className="flex min-w-0 items-center gap-3">
            <div className="mg-diamond-tile size-10 shrink-0 rounded-[10px]">
              <span className="mg-diamond-glyph" data-size="lg" aria-hidden />
            </div>
            <h2
              id="detail-title"
              ref={titleRef}
              tabIndex={-1}
              className="min-w-0 flex-1 text-lg font-semibold outline-none"
            >
              {entry.title}
            </h2>
            <div className="ml-auto flex shrink-0 items-center gap-1.5">
              <Button variant="outline" size="sm" onClick={() => setEditorOpen(true)}>
                <PencilIcon data-icon="inline-start" />
                {copy.memory.editAction}
              </Button>
              <Button variant="ghost" size="sm" onClick={() => setDeleteOpen(true)}>
                <Trash2Icon data-icon="inline-start" />
                {copy.memory.deleteAction}
              </Button>
            </div>
          </div>
          <div className="flex min-h-5 flex-wrap items-center gap-x-2 gap-y-1 pl-13 text-xs text-muted-foreground">
            <span
              className={cn(
                "inline-flex h-5 items-center rounded-[5px] px-1.5 text-[11.5px] font-medium",
                isWarn
                  ? "bg-warning-soft text-warning"
                  : recent
                    ? "bg-signal-soft text-signal"
                    : "bg-pill text-fg-2"
              )}
            >
              {copy.memory.kind[entry.kind]}
            </span>
            <span>{who}</span>
            <span className="text-faint" aria-hidden>
              ·
            </span>
            <span>{dateLine}</span>
            <span className="text-faint" aria-hidden>
              ·
            </span>
            <span className="font-mono tabular-nums">v{entry.revision}</span>
          </div>
        </header>

        {staleBannerTitle && (
          <div className="overflow-hidden rounded-list border border-line bg-card">
            <PrefRow
              warn
              label={staleBannerTitle}
              hint={copy.memory.detail.staleBannerHint}
            >
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={busyAction !== null}
                onClick={() => void handleVerify()}
              >
                {busyAction === "verify" && <Spinner data-icon="inline-start" aria-hidden />}
                {copy.memory.detail.verifyAction}
              </Button>
            </PrefRow>
          </div>
        )}

        <ListGroup
          id="memory-detail-body"
          title={copy.memory.detail.bodyTitle}
          action={<span className="font-mono text-xs text-muted-foreground">{entry.filePath}</span>}
        >
          <div className="px-3.5 py-3">
            <p className="text-[13px] leading-relaxed break-words whitespace-pre-wrap select-text">
              {entry.content}
            </p>
          </div>
          {entry.verificationEvidence && (
            <PrefRow
              label={copy.memory.detail.evidenceTitle}
              hint={entry.verificationEvidence}
            />
          )}
          {advice?.needed && (
            <ListNote icon={<InfoIcon />}>
              <span className="flex flex-1 flex-wrap items-center gap-2">
                <span className="min-w-0 flex-1">
                  {copy.memory.detail.organizeInline(totalCount)}
                </span>
                <Button
                  type="button"
                  variant="ghost"
                  size="xs"
                  onClick={handleCopyOrganize}
                >
                  <CopyIcon data-icon="inline-start" />
                  {copy.memory.organizeCopyPrompt}
                </Button>
                <Button
                  type="button"
                  variant="ghost"
                  size="xs"
                  disabled={busyAction !== null}
                  onClick={() => void handleMarkOrganized()}
                >
                  {copy.memory.organizeMarkDone}
                </Button>
              </span>
            </ListNote>
          )}
        </ListGroup>

        <ListGroup
          id="memory-detail-links"
          title={copy.memory.detail.linksTitle}
          count={cachedDetail ? links.length : undefined}
          action={
            <Button
              type="button"
              variant="ghost"
              size="sm"
              onClick={() => setLinkDialogOpen(true)}
            >
              <PlusIcon data-icon="inline-start" />
              {copy.memory.detail.addLink}
            </Button>
          }
        >
          {!cachedDetail && loading ? (
            <div className="flex flex-col gap-2 px-3.5 py-3">
              <Skeleton className="h-11 rounded-control" />
              <Skeleton className="h-11 rounded-control" />
            </div>
          ) : links.length === 0 ? (
            <p className="px-3.5 py-3 text-xs text-muted-foreground">
              {copy.memory.detail.linksEmpty}
            </p>
          ) : (
            links.map((link) => {
              const relLabel = link.meaning || copy.memory.linkRelation[link.relation]
              const dirLabel =
                link.direction === "incoming"
                  ? copy.memory.linkDirection.incoming
                  : copy.memory.linkDirection.outgoing
              const unlinking = busyAction === `unlink:${link.linkId}`
              return (
                <div
                  key={link.linkId}
                  data-memory-link-row={`${link.peerKind}:${link.peerId}`}
                  className="flex min-h-14 items-center gap-2.5 px-3.5 py-2 hover:bg-card-2"
                >
                  <button
                    type="button"
                    data-memory-traverse={`${link.peerKind}:${link.peerId}`}
                    onClick={() =>
                      useUIStore
                        .getState()
                        .traverseMemoryNode({ kind: link.peerKind, id: link.peerId })
                    }
                    className="flex min-w-0 flex-1 items-center gap-3 rounded-control py-0.5 text-left outline-none focus-visible:ring-2 focus-visible:ring-ring"
                  >
                    <PeerTile link={link} />
                    <span className="flex min-w-0 flex-1 flex-col gap-0.5">
                      <span className="flex flex-wrap items-center gap-1.5">
                        <span className="truncate text-[13.5px] font-medium">{link.peerTitle}</span>
                        <span
                          className={cn(
                            "inline-flex h-5 shrink-0 items-center rounded-[5px] px-1.5 text-[11.5px]",
                            link.verification === "unverified"
                              ? "bg-warning-soft text-warning"
                              : "bg-pill text-fg-2"
                          )}
                        >
                          {relLabel}
                          {link.verification === "unverified"
                            ? ` · ${copy.memory.linkVerification.unverified}`
                            : ""}
                        </span>
                      </span>
                      <span className="truncate text-xs text-muted-foreground">
                        {dirLabel}
                        {link.peerSubtitle ? ` · ${link.peerSubtitle}` : ""}
                        {link.evidence ? ` · ${link.evidence}` : ""}
                      </span>
                    </span>
                    <ChevronRightIcon className="size-4 shrink-0 text-faint" aria-hidden />
                  </button>
                  {link.removable && (
                    <Button
                      type="button"
                      variant="ghost"
                      size="xs"
                      disabled={busyAction !== null}
                      onClick={() => void handleRemoveLink(link.linkId)}
                    >
                      {unlinking && <Spinner data-icon="inline-start" aria-hidden />}
                      {copy.memory.detail.removeLink}
                    </Button>
                  )}
                </div>
              )
            })
          )}
          <ListNote icon={<InfoIcon />}>{copy.memory.detail.linksHonest}</ListNote>
        </ListGroup>

        <ListGroup
          id="memory-detail-revisions"
          title={copy.memory.detail.revisionsTitle}
          count={cachedDetail ? revisions.length : undefined}
          action={
            revisions.length > 0 ? (
              <Button
                type="button"
                variant="ghost"
                size="sm"
                onClick={() => setRevisionsDialogOpen(true)}
              >
                {copy.memory.detail.allRevisionsAction}
                <ChevronRightIcon data-icon="inline-end" />
              </Button>
            ) : undefined
          }
        >
          {!cachedDetail && loading ? (
            <div className="px-3.5 py-3">
              <Skeleton className="h-11 rounded-control" />
            </div>
          ) : revisions.length === 0 ? (
            <p className="px-3.5 py-3 text-xs text-muted-foreground">
              {copy.memory.revisionsEmpty}
            </p>
          ) : (
            revisions.slice(0, 6).map((rev) => {
              const isCurrent = rev.revision === entry.revision
              const revWho = rev.caller
                ? invocationName(rev.caller)
                : copy.memory.source[rev.source]
              const reverting = busyAction === `revert:${rev.revision}`
              return (
                <PrefRow
                  key={rev.id}
                  label={
                    <span className="flex flex-wrap items-baseline gap-x-1.5">
                      <span className="font-mono text-xs font-semibold tabular-nums">
                        v{rev.revision}
                      </span>
                      <span className="text-xs font-normal text-muted-foreground">
                        · {revWho} · {formatDay(rev.createdAt)} {formatTime(rev.createdAt)}
                        {isCurrent ? ` · ${copy.memory.revisionCurrent}` : ""}
                        {rev.revertedFromRevision !== undefined
                          ? ` · ${copy.memory.revisionRevertedFrom(rev.revertedFromRevision)}`
                          : ""}
                      </span>
                    </span>
                  }
                  hint={rev.content}
                >
                  {!isCurrent && (
                    <Button
                      type="button"
                      variant="ghost"
                      size="xs"
                      disabled={busyAction !== null}
                      onClick={() => void handleRevert(rev.revision)}
                    >
                      {reverting ? (
                        <Spinner data-icon="inline-start" aria-hidden />
                      ) : (
                        <RotateCcwIcon data-icon="inline-start" aria-hidden />
                      )}
                      {copy.memory.revertAction}
                    </Button>
                  )}
                </PrefRow>
              )
            })
          )}
        </ListGroup>
      </DetailPage>

      {editorOpen && (
        <MemoryEditorDialog
          entry={entry}
          onClose={() => {
            setEditorOpen(false)
            void useMemoryStore
              .getState()
              .loadDetail(entry.id)
              .catch(() => undefined)
          }}
        />
      )}

      {linkDialogOpen && (
        <MemoryLinkDialog
          entryId={entry.id}
          onClose={() => {
            setLinkDialogOpen(false)
            void useMemoryStore
              .getState()
              .loadDetail(entry.id)
              .catch(() => undefined)
          }}
        />
      )}

      {revisionsDialogOpen && (
        <MemoryRevisionsDialog
          entry={entry}
          onClose={() => {
            setRevisionsDialogOpen(false)
            void useMemoryStore
              .getState()
              .loadDetail(entry.id)
              .catch(() => undefined)
          }}
        />
      )}

      <AlertDialog open={deleteOpen} onOpenChange={(o) => !busyAction && setDeleteOpen(o)}>
        <AlertDialogContent size="sm">
          <AlertDialogHeader>
            <AlertDialogTitle>{copy.memory.deleteTitle(entry.title)}</AlertDialogTitle>
            <AlertDialogDescription>{copy.memory.deleteDescription}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={busyAction !== null}>{copy.common.cancel}</AlertDialogCancel>
            <AlertDialogAction
              variant="destructive"
              disabled={busyAction !== null}
              onClick={() => void handleDelete()}
            >
              {copy.memory.deleteAction}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  )
}
