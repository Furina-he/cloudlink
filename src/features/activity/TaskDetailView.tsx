import {
  CheckCircle2Icon,
  ChevronLeftIcon,
  CopyIcon,
  EllipsisIcon,
  RefreshCwIcon,
  Trash2Icon,
  XCircleIcon,
} from "lucide-react"
import { useEffect, useRef, useState } from "react"

import type { DeliveryStepStatus, TaskDeliveryChecks } from "@/bindings"
import { InvocationAvatar, invocationName } from "@/components/app/InvocationAvatar"
import { FoldRow, ListGroup, PrefRow } from "@/components/app/SettingsList"
import { StatusDot, type DotTone } from "@/components/app/StatusDot"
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
import { CodeBlock, CodeBlockContent } from "@/components/ui/code-block"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { toast } from "@/components/ui/toast"
import { Trace } from "@/components/ui/trace"
import { toastError } from "@/features/servers/actions"
import { DetailPage } from "@/features/servers/DetailParts"
import { OperationLine } from "@/features/servers/sections/OperationsSection"
import { copy } from "@/lib/copy"
import { formatDay, formatTime } from "@/lib/format"
import { useMemoryStore } from "@/stores/memory"
import { useProjectStore } from "@/stores/projects"
import { isTaskEnded, useTaskStore } from "@/stores/tasks"
import { useUIStore } from "@/stores/ui"
import { TaskHandoffDialog } from "./TaskHandoffDialog"
import { TaskVerificationDialog } from "./TaskVerificationDialog"
import { taskStatusTone } from "./TasksSection"

const DELIVERY_KEYS: (keyof TaskDeliveryChecks)[] = [
  "codeChange",
  "testBuild",
  "commitPush",
  "deploy",
  "onlineVerify",
  "userGoal",
]

function stepTone(status: DeliveryStepStatus): DotTone {
  if (status === "passed") return "ok"
  if (status === "failed") return "err"
  if (status === "unknown" || status === "in-progress") return "warn"
  return "off"
}

function BulletList({ items }: { items: string[] }) {
  return (
    <ul className="flex flex-col gap-1 text-[13px] leading-relaxed text-fg-2">
      {items.map((item, idx) => (
        <li key={idx} className="flex items-start gap-2">
          <span aria-hidden className="mt-0.5 text-muted-foreground">•</span>
          <span className="break-words whitespace-pre-wrap">{item}</span>
        </li>
      ))}
    </ul>
  )
}

export function TaskDetailView({ taskId }: { taskId: string }) {
  const titleRef = useRef<HTMLHeadingElement>(null)
  const side = useUIStore((s) => s.navPosition === "side")
  const detail = useTaskStore((s) => s.detailById[taskId])
  const taskFromList = useTaskStore((s) => s.items.find((t) => t.id === taskId))
  const task = taskFromList && taskFromList.revision > (detail?.task.revision ?? 0) ? taskFromList : detail?.task ?? taskFromList
  const syncPending = useMemoryStore((s) => s.overview?.syncPending)
  const projectName = useProjectStore((s) => (task?.projectId ? s.byId[task.projectId]?.name : undefined))

  const [loadedTaskId, setLoadedTaskId] = useState<string | null>(detail ? taskId : null)
  const loading = !detail && loadedTaskId !== taskId
  const [busy, setBusy] = useState(false)
  const [handoffOpen, setHandoffOpen] = useState(false)
  const [verifyOpen, setVerifyOpen] = useState(false)
  const [confirmCancel, setConfirmCancel] = useState(false)
  const [confirmDelete, setConfirmDelete] = useState(false)

  useEffect(() => {
    let active = true
    void useTaskStore
      .getState()
      .loadDetail(taskId)
      .catch((e) => {
        if (active) toastError(e)
      })
      .finally(() => {
        if (active) setLoadedTaskId(taskId)
      })
    return () => {
      active = false
    }
  }, [taskId])

  useEffect(() => {
    titleRef.current?.focus({ preventScroll: true })
  }, [taskId])

  if (!task && loading) {
    return (
      <DetailPage>
        <Button
          variant="ghost"
          size="sm"
          className="-ml-2 w-fit text-muted-foreground"
          onClick={() => useUIStore.getState().closeTask()}
        >
          <ChevronLeftIcon data-icon="inline-start" />
          {copy.tasks.backToActivity}
        </Button>
        <Skeleton className="h-12 rounded-list" />
        <Skeleton className="h-44 rounded-list" />
      </DetailPage>
    )
  }

  if (!task) {
    return (
      <DetailPage>
        <Button
          variant="ghost"
          size="sm"
          className="-ml-2 w-fit text-muted-foreground"
          onClick={() => useUIStore.getState().closeTask()}
        >
          <ChevronLeftIcon data-icon="inline-start" />
          {copy.tasks.backToActivity}
        </Button>
        <p className="text-[13px] text-muted-foreground">{copy.ipcError["not-found"]()}</p>
      </DetailPage>
    )
  }

  const tone = taskStatusTone(task)
  const ended = isTaskEnded(task.status)
  const needsVerify = !ended && (task.resultUnknown || task.status === "needs-verification")
  const run = task.runs.at(-1)
  const unsettled = run?.channel === "delegated" && !run.finishedAt && !isTaskEnded(run.status)
  const active = unsettled && (run.status === "in-progress" || run.status === "cancelling")
  const delegatedQueuePaused =
    !ended && task.executionMode === "delegate" && (task.status === "pending" || task.status === "waiting-device")
  const initiatorLabel = task.initiator ? invocationName(task.initiator) : copy.tasks.fieldExecutorUnassigned
  const executorLabel = task.currentExecutor ? invocationName(task.currentExecutor) : initiatorLabel
  const latestHandoff = detail?.handoffRevisions[0]

  const runUpdate = async (
    nextStatus: "completed" | "cancelled",
    opts: { runSummary: string; toastText: string }
  ) => {
    setBusy(true)
    try {
      if (nextStatus === "cancelled" && (task.executionMode === "delegate" || task.clientId)) {
        await useTaskStore.getState().cancelRun({
          taskId: task.id,
          expectedRevision: task.revision,
          reason: opts.runSummary,
        })
        toast.add({ title: copy.tasks.cancelRequestedToast, type: "success" })
      } else {
        await useTaskStore.getState().updateStatus({
          id: task.id,
          expectedRevision: task.revision,
          status: nextStatus,
          runSummary: opts.runSummary,
        })
        toast.add({ title: opts.toastText, type: "success" })
      }
    } catch (e) {
      toastError(e)
    } finally {
      setBusy(false)
    }
  }

  const handleDelete = async () => {
    setBusy(true)
    try {
      await useTaskStore.getState().remove(task.id)
      setConfirmDelete(false)
      useUIStore.getState().closeTask()
      toast.add({ title: copy.tasks.deletedToast })
    } catch (e) {
      toastError(e)
    } finally {
      setBusy(false)
    }
  }

  const copyLatestHandoff = () => {
    if (!latestHandoff) return
    void navigator.clipboard
      .writeText(latestHandoff.markdown)
      .then(() => toast.add({ title: copy.tasks.copiedHandoff }))
      .catch(() => undefined)
  }

  return (
    <>
      <DetailPage>
        <header className="flex flex-col gap-1.5">
          {!side && (
            <Button
              variant="ghost"
              size="sm"
              className="-ml-2 w-fit text-muted-foreground"
              onClick={() => useUIStore.getState().closeTask()}
            >
              <ChevronLeftIcon data-icon="inline-start" />
              {copy.tasks.backToActivity}
            </Button>
          )}
          <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-2">
            <div className="flex min-w-52 flex-1 items-center gap-3">
              <InvocationAvatar caller={task.currentExecutor ?? task.initiator} />
              <h2
                id="detail-title"
                ref={titleRef}
                tabIndex={-1}
                className="min-w-0 flex-1 text-lg font-semibold outline-none"
              >
                {task.title}
              </h2>
            </div>
            <div className="ml-auto flex shrink-0 items-center gap-1.5">
              {!ended && (
                <>
                  <Button variant="outline" size="sm" disabled={busy || active} onClick={() => setHandoffOpen(true)}>
                    <RefreshCwIcon data-icon="inline-start" />
                    {copy.tasks.actionHandoff}
                  </Button>
                  <Button
                    variant={needsVerify ? "outline" : "default"}
                    size="sm"
                    disabled={busy || needsVerify || active}
                    onClick={() =>
                      void runUpdate("completed", {
                        runSummary: copy.tasks.completeSummary,
                        toastText: copy.tasks.completedToast,
                      })
                    }
                  >
                    {copy.tasks.actionComplete}
                  </Button>
                </>
              )}
              <DropdownMenu>
                <DropdownMenuTrigger
                  render={<Button variant="ghost" size="icon-sm" aria-label={copy.common.more} />}
                >
                  <EllipsisIcon />
                </DropdownMenuTrigger>
                <DropdownMenuContent align="end" className="w-auto min-w-44">
                  {!ended && (
                    <DropdownMenuGroup>
                      <DropdownMenuItem onClick={() => setConfirmCancel(true)}>
                        <XCircleIcon />
                        {copy.tasks.actionCancel}
                      </DropdownMenuItem>
                    </DropdownMenuGroup>
                  )}
                  {latestHandoff && (
                    <DropdownMenuGroup>
                      <DropdownMenuItem onClick={copyLatestHandoff}>
                        <CopyIcon />
                        {copy.tasks.copyHandoff}
                      </DropdownMenuItem>
                    </DropdownMenuGroup>
                  )}
                  {(!ended || latestHandoff) && <DropdownMenuSeparator />}
                  <DropdownMenuGroup>
                    <DropdownMenuItem disabled={unsettled} variant="destructive" onClick={() => setConfirmDelete(true)}>
                      <Trash2Icon />
                      {copy.tasks.actionDelete}
                    </DropdownMenuItem>
                  </DropdownMenuGroup>
                </DropdownMenuContent>
              </DropdownMenu>
            </div>
          </div>
          <div className="flex min-h-5 flex-wrap items-center gap-x-2 gap-y-1 pl-10 text-xs text-muted-foreground">
            <span className="inline-flex items-center gap-1.5">
              <StatusDot tone={tone} />
              <span className="font-medium text-foreground">{copy.tasks.status[task.status]}</span>
            </span>
            <span aria-hidden className="text-faint">·</span>
            <span>{copy.tasks.metaLine(projectName ?? copy.tasks.noProject, initiatorLabel, executorLabel, task.deviceLabel)}</span>
            {task.executionMode && (
              <>
                <span aria-hidden className="text-faint">·</span>
                <span>{copy.tasks.modeBadge[task.executionMode]}</span>
              </>
            )}
            {task.returnScope === "summary-only" && (
              <>
                <span aria-hidden className="text-faint">·</span>
                <span>{copy.tasks.summaryOnlyBadge}</span>
              </>
            )}
            <span aria-hidden className="text-faint">·</span>
            <span className="font-mono">{task.id}</span>
          </div>
        </header>

        {syncPending && <p role="status" className="text-xs text-muted-foreground">{copy.memory.syncPending}</p>}

        {delegatedQueuePaused && (
          <section
            aria-label={copy.tasks.delegatedQueuePausedTitle}
            className="overflow-hidden rounded-list border border-line bg-card"
          >
            <PrefRow
              warn
              label={copy.tasks.delegatedQueuePausedTitle}
              hint={copy.tasks.delegatedQueuePausedHint}
            >
              <Button size="sm" variant="outline" disabled={busy} onClick={() => setConfirmCancel(true)}>
                {copy.tasks.actionCancel}
              </Button>
            </PrefRow>
          </section>
        )}

        {needsVerify && (
          <section
            aria-label={copy.tasks.unknownBannerTitle}
            className="overflow-hidden rounded-list border border-line bg-card"
          >
            <PrefRow
              warn
              label={copy.tasks.unknownBannerTitle}
              hint={copy.tasks.unknownBannerHint}
            >
              <Button
                size="sm"
                disabled={busy}
                onClick={() => setVerifyOpen(true)}
              >
                {busy ? <Spinner data-icon="inline-start" aria-hidden /> : <CheckCircle2Icon data-icon="inline-start" />}
                {copy.tasks.actionVerify}
              </Button>
            </PrefRow>
          </section>
        )}

        <ListGroup id="task-delivery" title={copy.tasks.deliveryTitle}>
          {DELIVERY_KEYS.map((key) => {
            const step = task.delivery[key]
            return (
              <PrefRow
                key={key}
                warn={step.status === "unknown" || step.status === "failed"}
                label={copy.tasks.deliveryStep[key]}
                hint={step.summary ?? step.evidence}
              >
                <span className="inline-flex items-center gap-1.5 text-xs text-fg-2">
                  <StatusDot tone={stepTone(step.status)} />
                  <span>{copy.tasks.deliveryStatus[step.status]}</span>
                </span>
              </PrefRow>
            )
          })}
        </ListGroup>

        <ListGroup id="task-summary" title={copy.tasks.summaryGroup}>
          <PrefRow label={copy.tasks.goalLabel} block>
            <p className="text-[13px] leading-relaxed text-fg-2">{task.goal}</p>
          </PrefRow>
          {task.lastRealOutcome && (
            <PrefRow label={copy.tasks.lastOutcomeLabel} warn={task.resultUnknown} block>
              <p className="text-[13px] leading-relaxed text-fg-2">{task.lastRealOutcome}</p>
            </PrefRow>
          )}
          {task.verifiedResults.length > 0 && (
            <PrefRow label={copy.tasks.verifiedLabel} block>
              <BulletList items={task.verifiedResults} />
            </PrefRow>
          )}
          {task.openQuestions.length > 0 && (
            <PrefRow label={copy.tasks.openQuestionsLabel} warn block>
              <BulletList items={task.openQuestions} />
            </PrefRow>
          )}
          {task.userConventions.length > 0 && (
            <PrefRow label={copy.tasks.conventionsLabel} block>
              <BulletList items={task.userConventions} />
            </PrefRow>
          )}
          {task.nextSteps.length > 0 && (
            <PrefRow label={copy.tasks.nextStepsLabel} block>
              <BulletList items={task.nextSteps} />
            </PrefRow>
          )}
          {task.changesSummary.length > 0 && (
            <PrefRow label={copy.tasks.changesLabel} block>
              <BulletList items={task.changesSummary} />
            </PrefRow>
          )}
          {task.decisions.length > 0 && (
            <PrefRow label={copy.tasks.decisionsLabel} block>
              <BulletList items={task.decisions} />
            </PrefRow>
          )}
          {task.excludedItems.length > 0 && (
            <PrefRow label={copy.tasks.excludedLabel} block>
              <BulletList items={task.excludedItems} />
            </PrefRow>
          )}
        </ListGroup>

        {task.workspaceDiffs.length > 0 && (
          <ListGroup
            id="task-diffs"
            title={copy.tasks.diffsGroup}
            count={task.workspaceDiffs.length}
          >
            {task.workspaceDiffs.map((diff) => (
              <PrefRow
                key={diff.id}
                label={
                  <span className="flex flex-wrap items-baseline gap-x-2">
                    <span className="font-mono text-xs">{diff.filePath}</span>
                    <span className="text-xs font-normal text-muted-foreground tabular-nums">
                      +{diff.linesAdded} / -{diff.linesRemoved} · {copy.tasks.patchState[diff.patchState]}
                    </span>
                  </span>
                }
                block
              >
                <CodeBlock size="sm">
                  <CodeBlockContent wrap>{diff.unifiedDiff}</CodeBlockContent>
                </CodeBlock>
              </PrefRow>
            ))}
          </ListGroup>
        )}

        {task.runs.length > 0 && (
          <ListGroup id="task-runs" title={copy.tasks.runsGroup} count={task.runs.length}>
            {[...task.runs].reverse().map((run) => {
              const who = run.executor ? invocationName(run.executor) : run.channel === "desktop" ? copy.tasks.user : copy.tasks.fieldExecutorUnassigned
              return (
                <div key={run.id} className="flex items-start gap-3 px-3.5 py-2.5">
                  <InvocationAvatar caller={run.executor} />
                  <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                    <span className="text-[13px] font-medium">
                      {copy.tasks.runMeta(
                        who,
                        copy.tasks.channel[run.channel],
                        run.deviceLabel,
                        copy.tasks.status[run.status]
                      )}
                    </span>
                    {run.summary && <span className="text-xs text-fg-2">{run.summary}</span>}
                    <span className="font-mono text-xs text-muted-foreground">
                      {run.id} · {formatDay(run.startedAt)} {formatTime(run.startedAt)}
                    </span>
                  </div>
                </div>
              )
            })}
          </ListGroup>
        )}

        <ListGroup id="task-ops" title={copy.tasks.opsGroup} count={detail?.operations.length ?? 0}>
          {detail && detail.operations.length > 0 ? (
            <Trace role="list" aria-label={copy.tasks.opsGroup} className="px-3.5 py-2">
              {detail.operations.map((op) => (
                <OperationLine key={op.id} op={op} />
              ))}
            </Trace>
          ) : (
            <p className="px-3.5 py-3 text-xs text-muted-foreground">{copy.tasks.opsEmpty}</p>
          )}
        </ListGroup>

        {detail && detail.relatedMemory.length > 0 && (
          <ListGroup
            id="task-memory"
            title={copy.tasks.relatedMemoryGroup}
            count={detail.relatedMemory.length}
          >
            {detail.relatedMemory.map((m) => (
              <PrefRow
                key={m.id}
                label={`${m.title} · ${copy.memory.kind[m.kind]}`}
                hint={`${m.content} · ${m.writtenDate} · v${m.revision}`}
              />
            ))}
          </ListGroup>
        )}

        {detail && detail.handoffRevisions.length > 0 && (
          <ListGroup
            id="task-handoffs"
            title={copy.tasks.handoffsGroup}
            count={detail.handoffRevisions.length}
          >
            <FoldRow
              label={copy.tasks.handoffFoldLabel(detail.handoffRevisions.length)}
              hint={copy.tasks.handoffFoldHint}
            >
              {detail.handoffRevisions.map((rev) => (
                <PrefRow
                  key={rev.id}
                  label={copy.tasks.handoffRevLabel(rev.revision, rev.byteCount)}
                  hint={`${rev.executor ? invocationName(rev.executor) : copy.tasks.fieldExecutorUnassigned} · ${formatDay(rev.createdAt)} ${formatTime(rev.createdAt)}`}
                  block
                >
                  <CodeBlock size="sm">
                    <CodeBlockContent wrap>{rev.markdown}</CodeBlockContent>
                  </CodeBlock>
                </PrefRow>
              ))}
            </FoldRow>
          </ListGroup>
        )}
      </DetailPage>

      {handoffOpen && <TaskHandoffDialog task={task} onClose={() => setHandoffOpen(false)} />}
      {verifyOpen && <TaskVerificationDialog task={task} onClose={() => setVerifyOpen(false)} />}

      <AlertDialog open={confirmCancel} onOpenChange={(o) => !busy && setConfirmCancel(o)}>
        <AlertDialogContent size="sm">
          <AlertDialogHeader>
            <AlertDialogTitle>{copy.tasks.cancelTitle(task.title)}</AlertDialogTitle>
            <AlertDialogDescription>{copy.tasks.cancelDescription}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={busy}>{copy.common.cancel}</AlertDialogCancel>
            <AlertDialogAction
              disabled={busy}
              onClick={() => {
                setConfirmCancel(false)
                void runUpdate("cancelled", {
                  runSummary: copy.tasks.cancelSummary,
                  toastText: copy.tasks.cancelledToast,
                })
              }}
            >
              {copy.tasks.actionCancel}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>

      <AlertDialog open={confirmDelete} onOpenChange={(o) => !busy && setConfirmDelete(o)}>
        <AlertDialogContent size="sm">
          <AlertDialogHeader>
            <AlertDialogTitle>{copy.tasks.deleteTitle(task.title)}</AlertDialogTitle>
            <AlertDialogDescription>{copy.tasks.deleteDescription}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={busy}>{copy.common.cancel}</AlertDialogCancel>
            <AlertDialogAction variant="destructive" disabled={busy} onClick={() => void handleDelete()}>
              {copy.tasks.actionDelete}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  )
}
