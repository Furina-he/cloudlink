import { CircleXIcon } from "lucide-react"
import { useMemo, useState } from "react"

import type { AgentBrand, IpcError, Task, TaskStatus } from "@/bindings"
import { Alert, AlertDescription } from "@/components/ui/alert"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { Input } from "@/components/ui/input"
import { ScrollArea } from "@/components/ui/scroll-area"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { Spinner } from "@/components/ui/spinner"
import { Switch } from "@/components/ui/switch"
import { Textarea } from "@/components/ui/textarea"
import { toast } from "@/components/ui/toast"
import { copy, ipcErrorText } from "@/lib/copy"
import { toIpcError } from "@/lib/ipc"
import { useProjectStore } from "@/stores/projects"
import { useTaskStore } from "@/stores/tasks"

const NONE = "__none__"
const TASK_STATUSES: TaskStatus[] = [
  "in-progress",
  "needs-verification",
  "waiting-confirmation",
  "waiting-acceptance",
  "waiting-device",
  "pending",
  "completed",
  "failed",
  "cancelled",
]
const EXECUTOR_BRANDS: AgentBrand[] = [
  "claude-code",
  "codex",
  "cursor",
  "antigravity",
  "gemini-cli",
  "windsurf",
  "opencode",
  "trae",
  "kiro",
]

const splitLines = (raw: string) =>
  raw
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter(Boolean)

export function TaskHandoffDialog({
  task,
  defaultProjectId,
  onClose,
}: {
  task?: Task
  defaultProjectId?: string
  onClose: () => void
}) {
  const projectIds = useProjectStore((s) => s.ids)
  const projectsById = useProjectStore((s) => s.byId)
  const projects = useMemo(() => projectIds.map((id) => projectsById[id]).filter(Boolean), [projectIds, projectsById])

  const [title, setTitle] = useState(task?.title ?? "")
  const [goal, setGoal] = useState(task?.goal ?? "")
  const [projectId, setProjectId] = useState(task?.projectId ?? defaultProjectId ?? NONE)
  const [status, setStatus] = useState<TaskStatus>(task?.status ?? "in-progress")
  const [executorBrand, setExecutorBrand] = useState<string>(task?.currentExecutor?.agent ?? NONE)
  const [lastOutcome, setLastOutcome] = useState(task?.lastRealOutcome ?? "")
  const [resultUnknown, setResultUnknown] = useState(task?.resultUnknown ?? false)
  const [nextStepsText, setNextStepsText] = useState(task?.nextSteps.join("\n") ?? "")
  const [conventionsText, setConventionsText] = useState(task?.userConventions.join("\n") ?? "")
  const [runSummary, setRunSummary] = useState("")
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<IpcError | null>(null)

  const canSave = !!title.trim() && !busy

  const handleSave = async () => {
    if (!canSave) return
    setBusy(true)
    setError(null)
    try {
      const pid = projectId === NONE ? undefined : projectId
      const project = pid ? projectsById[pid] : undefined
      const defaultAssets =
        task?.assetIds ??
        (project ? [...new Set(project.links.filter((l) => l.status === "confirmed").map((l) => l.assetId))] : [])
      await useTaskStore.getState().save({
        id: task?.id,
        expectedRevision: task?.revision,
        title: title.trim(),
        goal: goal.trim() || undefined,
        projectId: pid,
        assetIds: defaultAssets,
        status,
        verifiedResults: task?.verifiedResults ?? [],
        excludedItems: task?.excludedItems ?? [],
        decisions: task?.decisions ?? [],
        changesSummary: task?.changesSummary ?? [],
        lastRealOutcome: lastOutcome.trim() || undefined,
        resultUnknown,
        openQuestions: resultUnknown ? task?.openQuestions ?? [] : [],
        userConventions: splitLines(conventionsText),
        nextSteps: splitLines(nextStepsText),
        operationIds: task?.operationIds ?? [],
        delivery: task?.delivery,
        runSummary: runSummary.trim() || undefined,
        executor:
          executorBrand !== NONE
            ? { agent: executorBrand as AgentBrand, provenance: "self-reported" }
            : undefined,
        channel: "desktop",
      })
      toast.add({ title: copy.tasks.savedToast, type: "success" })
      onClose()
    } catch (e) {
      setError(toIpcError(e))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Dialog open onOpenChange={(open) => !open && !busy && onClose()}>
      <DialogContent variant="editor" closeLabel={copy.common.close} className="sm:max-w-[540px]">
        <DialogHeader className="shrink-0 border-b border-line-2 px-5 py-4 pr-12">
          <DialogTitle className="text-[15px] font-semibold">
            {task ? copy.tasks.handoffDialogTitle : copy.tasks.handoffDialogCreateTitle}
          </DialogTitle>
          <DialogDescription className="text-xs text-muted-foreground">
            {copy.tasks.handoffDialogDescription}
          </DialogDescription>
        </DialogHeader>
        <ScrollArea layout="flex" className="min-h-0 flex-1">
          <div className="flex flex-col gap-3.5 px-5 py-4">
            {error && (
              <Alert variant="destructive">
                <CircleXIcon />
                <AlertDescription>{ipcErrorText(error.id, error.params)}</AlertDescription>
              </Alert>
            )}

            <label className="flex flex-col gap-1.5">
              <span className="text-[13px] font-medium">{copy.tasks.fieldTitle}</span>
              <Input
                value={title}
                onChange={(e) => setTitle(e.target.value)}
                placeholder={copy.tasks.fieldTitlePlaceholder}
                className="text-[13px]"
                autoFocus
              />
            </label>

            <label className="flex flex-col gap-1.5">
              <span className="text-[13px] font-medium">{copy.tasks.fieldGoal}</span>
              <Input
                value={goal}
                onChange={(e) => setGoal(e.target.value)}
                placeholder={copy.tasks.fieldGoalPlaceholder}
                className="text-[13px]"
              />
            </label>

            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <label className="flex flex-col gap-1.5">
                <span className="text-[13px] font-medium">{copy.tasks.fieldProject}</span>
                <Select value={projectId} onValueChange={(v) => setProjectId(v as string)}>
                  <SelectTrigger size="sm" aria-label={copy.tasks.fieldProject} className="w-full">
                    <SelectValue>{(v: string) => (v === NONE ? copy.tasks.noProject : projectsById[v]?.name ?? copy.tasks.noProject)}</SelectValue>
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value={NONE}>{copy.tasks.noProject}</SelectItem>
                    {projects.map((p) => (
                      <SelectItem key={p.id} value={p.id}>
                        {p.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </label>

              <label className="flex flex-col gap-1.5">
                <span className="text-[13px] font-medium">{copy.tasks.fieldStatus}</span>
                <Select value={status} onValueChange={(v) => setStatus(v as TaskStatus)}>
                  <SelectTrigger size="sm" aria-label={copy.tasks.fieldStatus} className="w-full">
                    <SelectValue>{(v: string) => copy.tasks.status[v as TaskStatus]}</SelectValue>
                  </SelectTrigger>
                  <SelectContent>
                    {TASK_STATUSES.map((st) => (
                      <SelectItem key={st} value={st}>
                        {copy.tasks.status[st]}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </label>
            </div>

            <label className="flex flex-col gap-1.5">
              <span className="text-[13px] font-medium">{copy.tasks.fieldExecutor}</span>
              <Select value={executorBrand} onValueChange={(v) => setExecutorBrand(v as string)}>
                <SelectTrigger size="sm" aria-label={copy.tasks.fieldExecutor} className="w-full">
                  <SelectValue>
                    {(v: string) => (v === NONE ? copy.tasks.fieldExecutorUnassigned : copy.brand[v as AgentBrand])}
                  </SelectValue>
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value={NONE}>{copy.tasks.fieldExecutorUnassigned}</SelectItem>
                  {EXECUTOR_BRANDS.map((brand) => (
                    <SelectItem key={brand} value={brand}>
                      {copy.brand[brand]}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </label>

            <label className="flex flex-col gap-1.5">
              <span className="text-[13px] font-medium">{copy.tasks.fieldOutcome}</span>
              <Input
                value={lastOutcome}
                onChange={(e) => setLastOutcome(e.target.value)}
                placeholder={copy.tasks.fieldOutcomePlaceholder}
                className="text-[13px]"
              />
            </label>

            <label className="flex items-center justify-between gap-3 rounded-list border border-line-2 bg-card-2 px-3 py-2.5">
              <span className="text-xs text-foreground">{copy.tasks.fieldResultUnknown}</span>
              <Switch size="sm" checked={resultUnknown} onCheckedChange={setResultUnknown} />
            </label>

            <label className="flex flex-col gap-1.5">
              <span className="text-[13px] font-medium">{copy.tasks.fieldNextSteps}</span>
              <Textarea
                value={nextStepsText}
                onChange={(e) => setNextStepsText(e.target.value)}
                rows={3}
                className="text-[13px]"
              />
            </label>

            <label className="flex flex-col gap-1.5">
              <span className="text-[13px] font-medium">{copy.tasks.fieldConventions}</span>
              <Textarea
                value={conventionsText}
                onChange={(e) => setConventionsText(e.target.value)}
                rows={2}
                className="text-[13px]"
              />
            </label>

            <label className="flex flex-col gap-1.5">
              <span className="text-[13px] font-medium">{copy.tasks.fieldRunSummary}</span>
              <Input
                value={runSummary}
                onChange={(e) => setRunSummary(e.target.value)}
                placeholder={copy.tasks.fieldRunSummaryPlaceholder}
                className="text-[13px]"
              />
            </label>
          </div>
        </ScrollArea>
        <DialogFooter className="shrink-0 border-t border-line-2 px-5 py-3">
          <Button type="button" variant="outline" size="sm" disabled={busy} onClick={onClose}>
            {copy.common.cancel}
          </Button>
          <Button type="button" size="sm" disabled={!canSave} onClick={() => void handleSave()}>
            {busy && <Spinner data-icon="inline-start" aria-hidden />}
            {busy ? copy.tasks.saving : copy.tasks.saveSubmit}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
