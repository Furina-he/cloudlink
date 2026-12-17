import { RotateCcwIcon } from "lucide-react"
import { useEffect, useState } from "react"

import type { MemoryEntry, MemoryRevision } from "@/bindings"
import { invocationName } from "@/components/app/InvocationAvatar"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { ScrollArea } from "@/components/ui/scroll-area"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { toast } from "@/components/ui/toast"
import { toastError } from "@/features/servers/actions"
import { copy } from "@/lib/copy"
import { formatDay, formatTime } from "@/lib/format"
import { useMemoryStore } from "@/stores/memory"

export function MemoryRevisionsDialog({
  entry,
  onClose,
}: {
  entry: MemoryEntry
  onClose: () => void
}) {
  const latest = useMemoryStore((s) => s.entries.find((e) => e.id === entry.id) ?? entry)
  const [revisions, setRevisions] = useState<MemoryRevision[]>([])
  const [loading, setLoading] = useState(true)
  const [revertingRev, setRevertingRev] = useState<number | null>(null)

  useEffect(() => {
    let active = true
    void useMemoryStore
      .getState()
      .listRevisions(entry.id)
      .then((list) => {
        if (active) setRevisions(list)
      })
      .catch((e) => {
        if (active) toastError(e)
      })
      .finally(() => {
        if (active) setLoading(false)
      })
    return () => {
      active = false
    }
  }, [entry.id])

  const handleRevert = async (targetRevision: number) => {
    setRevertingRev(targetRevision)
    try {
      const updated = await useMemoryStore.getState().revert({
        entryId: latest.id,
        targetRevision,
        expectedRevision: latest.revision,
      })
      toast.add({ title: copy.memory.revertedToast(updated.title, updated.revision), type: "success" })
      const list = await useMemoryStore.getState().listRevisions(entry.id)
      setRevisions(list)
    } catch (e) {
      toastError(e)
    } finally {
      setRevertingRev(null)
    }
  }

  return (
    <Dialog open onOpenChange={(open) => !open && revertingRev === null && onClose()}>
      <DialogContent variant="editor" closeLabel={copy.common.close} className="sm:max-w-[560px]">
        <DialogHeader className="shrink-0 border-b border-line-2 px-5 py-4 pr-12">
          <DialogTitle className="text-[15px] font-semibold">
            {copy.memory.revisionsTitle(latest.title)}
          </DialogTitle>
          <DialogDescription className="text-xs text-muted-foreground">
            {copy.memory.revisionsDescription}
          </DialogDescription>
        </DialogHeader>
        <ScrollArea layout="flex" className="min-h-0 flex-1">
          <div className="divide-y divide-line-2 px-5 py-2">
            {loading ? (
              <div className="flex flex-col gap-2 py-3">
                <Skeleton className="h-16 rounded-list" />
                <Skeleton className="h-16 rounded-list" />
              </div>
            ) : revisions.length === 0 ? (
              <p className="py-4 text-xs text-muted-foreground">{copy.memory.revisionsEmpty}</p>
            ) : (
              revisions.map((rev) => {
                const isCurrent = rev.revision === latest.revision
                const who = rev.caller ? invocationName(rev.caller) : copy.memory.source[rev.source]
                const busy = revertingRev === rev.revision
                return (
                  <div key={rev.id} className="flex flex-col gap-1.5 py-3">
                    <div className="flex items-center gap-2">
                      <span className="font-mono text-xs font-semibold tabular-nums">v{rev.revision}</span>
                      {isCurrent && (
                        <span className="rounded bg-pill px-1.5 py-0.5 text-[11px] font-medium text-foreground">
                          {copy.memory.revisionCurrent}
                        </span>
                      )}
                      {rev.revertedFromRevision !== undefined && (
                        <span className="text-xs text-muted-foreground">
                          {copy.memory.revisionRevertedFrom(rev.revertedFromRevision)}
                        </span>
                      )}
                      <span className="text-xs text-muted-foreground">
                        · {who} · {copy.memory.kind[rev.kind]} · {formatDay(rev.createdAt)} {formatTime(rev.createdAt)}
                      </span>
                      {!isCurrent && (
                        <Button
                          type="button"
                          variant="outline"
                          size="xs"
                          className="ml-auto"
                          disabled={revertingRev !== null}
                          onClick={() => void handleRevert(rev.revision)}
                        >
                          {busy ? (
                            <Spinner data-icon="inline-start" aria-hidden />
                          ) : (
                            <RotateCcwIcon data-icon="inline-start" aria-hidden />
                          )}
                          {copy.memory.revertAction}
                        </Button>
                      )}
                    </div>
                    <p className="text-[13px] font-medium">{rev.title}</p>
                    <p className="text-[13px] leading-relaxed break-words whitespace-pre-wrap text-fg-2">
                      {rev.content}
                    </p>
                    {rev.verificationEvidence && (
                      <p className="text-xs text-muted-foreground">
                        {copy.memory.evidencePrefix(rev.verificationEvidence)}
                      </p>
                    )}
                  </div>
                )
              })
            )}
          </div>
        </ScrollArea>
        <DialogFooter className="shrink-0 border-t border-line-2 px-5 py-3">
          <Button type="button" variant="outline" size="sm" onClick={onClose}>
            {copy.common.close}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
