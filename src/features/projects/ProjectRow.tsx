import { ChevronRightIcon, FolderGit2Icon, PencilIcon, RefreshCwIcon, Trash2Icon } from "lucide-react"
import { motion } from "motion/react"
import { useState } from "react"

import type { Project } from "@/bindings"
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
import { ContextMenu, ContextMenuContent, ContextMenuItem, ContextMenuSeparator, ContextMenuTrigger } from "@/components/ui/context-menu"
import { Spinner } from "@/components/ui/spinner"
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip"
import { toast } from "@/components/ui/toast"
import { toastError } from "@/features/servers/actions"
import { copy } from "@/lib/copy"
import { cn } from "@/lib/utils"
import { useAssetStore } from "@/stores/assets"
import { selectProjectIssues, selectProjectSummary, useProjectStore } from "@/stores/projects"
import { useUIStore } from "@/stores/ui"

export function ProjectRow({ project, fresh }: { project: Project; fresh: boolean }) {
  const assetsById = useAssetStore((s) => s.byId)
  const verifying = useProjectStore((s) => s.verifyingIds.includes(project.id))
  const [confirmDelete, setConfirmDelete] = useState(false)
  const [deleting, setDeleting] = useState(false)

  const summary = selectProjectSummary(project, assetsById) || copy.projects.emptySummary
  const issues = selectProjectIssues(project)
  const hasWarn = issues.brokenWorkspaces > 0 || issues.brokenLinks > 0 || issues.pendingCandidates > 0
  const needsVerify = issues.brokenWorkspaces > 0 || issues.brokenLinks > 0

  const issueText =
    issues.brokenWorkspaces > 0
      ? copy.projects.rowWorkspaceIssue(issues.brokenWorkspaces)
      : issues.brokenLinks > 0
        ? copy.projects.rowBroken(issues.brokenLinks)
        : issues.pendingCandidates > 0
          ? copy.projects.rowPending(issues.pendingCandidates)
          : undefined

  const openDetail = () => useUIStore.getState().selectProject(project.id)

  const handleVerify = () => {
    void useProjectStore
      .getState()
      .verify(project.id)
      .then((res) => {
        const added = res.project.links.filter((l) => l.status === "candidate").length
        toast.add({ title: added > 0 ? copy.projects.verifiedWithCandidates(added) : copy.projects.verified })
      })
      .catch(toastError)
  }

  const handleDelete = () => {
    setDeleting(true)
    void useProjectStore
      .getState()
      .remove(project.id)
      .then(() => {
        setConfirmDelete(false)
        toast.add({ title: copy.projects.deleted(project.name) })
      })
      .catch(toastError)
      .finally(() => setDeleting(false))
  }

  return (
    <>
      <motion.div
        role="listitem"
        data-fresh={fresh || undefined}
        initial={fresh ? { opacity: 0 } : false}
        animate={{ opacity: 1 }}
        transition={{ duration: 0.18 }}
        className="transition-colors duration-500 data-fresh:bg-pill-hover"
      >
        <ContextMenu>
          <ContextMenuTrigger
            render={
              <div className="group/row relative flex min-h-14 items-center gap-3 px-3.5 py-2 has-[[data-grid-cell]:hover]:bg-card-2 has-[[data-grid-cell]:focus-visible]:ring-2 has-[[data-grid-cell]:focus-visible]:ring-ring has-[[data-grid-cell]:focus-visible]:ring-inset" />
            }
          >
            <button
              type="button"
              data-grid-cell
              data-project-id={project.id}
              aria-label={copy.projects.rowOpen(project.name, issueText ?? summary)}
              onClick={openDetail}
              className="absolute inset-0 outline-none"
            />
            <div className="pointer-events-none relative flex size-8 shrink-0 items-center justify-center rounded-tile border border-line bg-card text-fg-2">
              <FolderGit2Icon className="size-4" aria-hidden />
            </div>
            <div className="pointer-events-none relative flex min-w-0 flex-1 flex-col gap-0.5">
              <div className="flex min-w-0 items-baseline gap-2">
                <span className="truncate text-[13.5px] font-medium">{project.name}</span>
              </div>
              <div className="flex min-w-0 items-center gap-1.5 text-xs text-muted-foreground">
                <Tooltip>
                  <TooltipTrigger render={<span className="pointer-events-auto inline-flex size-3.5 items-center justify-center" />}>
                    <span
                      aria-hidden
                      className={cn(
                        "size-1.75 rounded-full",
                        hasWarn
                          ? "bg-warning shadow-[0_0_0_3px_var(--color-warning-soft)]"
                          : "bg-success shadow-[0_0_0_3px_var(--color-success-soft)]"
                      )}
                    />
                  </TooltipTrigger>
                  <TooltipContent>{issueText ?? copy.projects.rowHealthy}</TooltipContent>
                </Tooltip>
                {issueText && (
                  <>
                    <span className="shrink-0 text-warning">{issueText}</span>
                    <span aria-hidden className="text-faint">·</span>
                  </>
                )}
                <span className="truncate">{summary}</span>
              </div>
            </div>
            <div className="relative z-10 flex shrink-0 items-center gap-3">
              {needsVerify && (
                <button
                  type="button"
                  disabled={verifying}
                  onClick={handleVerify}
                  className="inline-flex h-6.5 shrink-0 items-center gap-1.5 rounded-button bg-pill px-2.5 text-xs font-medium text-foreground outline-none hover:bg-pill-hover focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-60"
                >
                  {verifying && <Spinner className="size-3.5" aria-hidden />}
                  {copy.projects.verify}
                </button>
              )}
              <ChevronRightIcon aria-hidden className="pointer-events-none size-4 text-faint" />
            </div>
          </ContextMenuTrigger>
          <ContextMenuContent className="w-auto min-w-44">
            <ContextMenuItem onClick={openDetail}>
              <PencilIcon />
              {copy.projects.edit}
            </ContextMenuItem>
            <ContextMenuItem onClick={handleVerify} disabled={verifying}>
              <RefreshCwIcon />
              {copy.projects.verify}
            </ContextMenuItem>
            <ContextMenuSeparator />
            <ContextMenuItem variant="destructive" onClick={() => setConfirmDelete(true)}>
              <Trash2Icon />
              {copy.projects.delete}
            </ContextMenuItem>
          </ContextMenuContent>
        </ContextMenu>
      </motion.div>

      <AlertDialog open={confirmDelete} onOpenChange={(o) => !deleting && setConfirmDelete(o)}>
        <AlertDialogContent size="sm">
          <AlertDialogHeader>
            <AlertDialogTitle>{copy.projects.deleteTitle(project.name)}</AlertDialogTitle>
            <AlertDialogDescription>{copy.projects.deleteDescription}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={deleting}>{copy.common.cancel}</AlertDialogCancel>
            <AlertDialogAction variant="destructive" disabled={deleting} onClick={handleDelete}>
              {copy.projects.delete}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  )
}
