import { zodResolver } from "@hookform/resolvers/zod"
import { CircleXIcon } from "lucide-react"
import { useMemo, useState } from "react"
import { useForm, useWatch } from "react-hook-form"
import { z } from "zod"

import type { AgentBrand, IpcError, Task, TaskStatus } from "@/bindings"
import { Alert, AlertDescription } from "@/components/ui/alert"
import { Button } from "@/components/ui/button"
import { Field, FieldError, FieldLabel } from "@/components/ui/field"
import { DraftDialog } from "@/features/servers/DraftDialog"
import { Input } from "@/components/ui/input"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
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

const schema = z.object({
  title: z.string().trim().min(1, copy.tasks.required).max(160, copy.tasks.maxChars(160)),
  goal: z.string().trim().max(2000, copy.tasks.maxChars(2000)),
  projectId: z.string(),
  status: z.enum(TASK_STATUSES),
  executorBrand: z.string(),
  lastOutcome: z.string().trim(),
  resultUnknown: z.boolean(),
  nextStepsText: z.string(),
  conventionsText: z.string(),
  runSummary: z.string().trim(),
})

function valuesOf(task?: Task, defaultProjectId?: string): z.infer<typeof schema> {
  return {
    title: task?.title ?? "",
    goal: task?.goal ?? "",
    projectId: task?.projectId ?? defaultProjectId ?? NONE,
    status: task?.status ?? "in-progress",
    executorBrand: task?.currentExecutor?.agent ?? NONE,
    lastOutcome: task?.lastRealOutcome ?? "",
    resultUnknown: task?.resultUnknown || task?.status === "needs-verification",
    nextStepsText: task?.nextSteps.join("\n") ?? "",
    conventionsText: task?.userConventions.join("\n") ?? "",
    runSummary: "",
  }
}

export function TaskHandoffDialog({
  task: latest,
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

  const [task, setTask] = useState(() => structuredClone(latest))
  const [requestId] = useState(() => crypto.randomUUID())
  const [merged, setMerged] = useState(false)
  const [error, setError] = useState<IpcError | null>(null)
  const form = useForm({ resolver: zodResolver(schema), defaultValues: valuesOf(task, defaultProjectId) })
  const { register, control, setValue, formState: { dirtyFields, isDirty, isSubmitting, errors } } = form
  const { title, status, projectId, executorBrand, resultUnknown } = useWatch({ control })
  const conflict = latest && task && latest.revision > task.revision
  const locked = task?.resultUnknown || task?.status === "needs-verification"
  const mergeLatest = () => {
    if (!latest) return
    const draft = form.getValues()
    form.reset(valuesOf(latest))
    for (const field of Object.keys(dirtyFields) as (keyof typeof draft)[]) {
      setValue(field, draft[field], { shouldDirty: true })
    }
    setTask(structuredClone(latest))
    setMerged(true)
    setError(null)
  }
  const handleSave = form.handleSubmit(async (values) => {
    if (conflict) return
    setError(null)
    const { title, goal, projectId, status, executorBrand, resultUnknown, lastOutcome, nextStepsText, conventionsText, runSummary } = values
    try {
      const pid = projectId === NONE ? "" : projectId
      const project = pid ? projectsById[pid] : undefined
      const defaultAssets =
        task?.assetIds ??
        (project ? [...new Set(project.links.filter((l) => l.status === "confirmed" && l.verification === "valid").map((l) => l.assetId))] : [])
      await useTaskStore.getState().save({
        id: task?.id,
        expectedRevision: task?.revision,
        idempotencyKey: requestId,
        title: title.trim(),
        goal: task ? goal.trim() : goal.trim() || undefined,
        projectId: pid,
        assetIds: defaultAssets,
        status,
        verifiedResults: task?.verifiedResults ?? [],
        excludedItems: task?.excludedItems ?? [],
        decisions: task?.decisions ?? [],
        changesSummary: task?.changesSummary ?? [],
        lastRealOutcome: lastOutcome.trim(),
        resultUnknown,
        openQuestions: task?.openQuestions ?? [],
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
      const failure = toIpcError(e)
      setError(failure)
      if (task && failure.id === "task-stale") await useTaskStore.getState().refresh(task.id)
    }
  })

  return (
    <DraftDialog
      title={task ? copy.tasks.handoffDialogTitle : copy.tasks.handoffDialogCreateTitle}
      name={task?.title ?? copy.tasks.handoffDialogDescription}
      hint={conflict ? copy.tasks.conflict(task.revision, latest.revision) : merged ? copy.tasks.mergeHint : ""}
      actions={conflict && <Button type="button" size="sm" variant="outline" onClick={mergeLatest}>{copy.tasks.mergeDraft}</Button>}
      dirty={isDirty}
      busy={isSubmitting}
      saveEnabled={!!title?.trim() && !conflict}
      saveLabel={copy.tasks.saveSubmit}
      onSave={() => void handleSave()}
      onClose={onClose}
    >
      {error && (
        <Alert variant="destructive">
          <CircleXIcon />
          <AlertDescription>{ipcErrorText(error.id, error.params)}</AlertDescription>
        </Alert>
      )}

      <Field className="gap-1.5">
        <FieldLabel htmlFor="title" className="text-[13px]">{copy.tasks.fieldTitle}</FieldLabel>
        <Input
          id="title" {...register("title")} aria-invalid={!!errors.title}
          placeholder={copy.tasks.fieldTitlePlaceholder}
          className="text-[13px]"
          autoFocus
        />
        <FieldError errors={[errors.title]} />
      </Field>

      <Field className="gap-1.5">
        <FieldLabel htmlFor="goal" className="text-[13px]">{copy.tasks.fieldGoal}</FieldLabel>
        <Input
          id="goal" {...register("goal")} aria-invalid={!!errors.goal}
          placeholder={copy.tasks.fieldGoalPlaceholder}
          className="text-[13px]"
        />
        <FieldError errors={[errors.goal]} />
      </Field>

      <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
        <Field className="gap-1.5">
          <FieldLabel className="text-[13px]">{copy.tasks.fieldProject}</FieldLabel>
          <Select value={projectId} onValueChange={(v) => v && setValue("projectId", v as string, { shouldDirty: true })}>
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
        </Field>

        <Field className="gap-1.5">
          <FieldLabel className="text-[13px]">{copy.tasks.fieldStatus}</FieldLabel>
          <Select value={status} onValueChange={(v) => {
            if (!v) return
            setValue("status", v as TaskStatus, { shouldDirty: true })
            if (!locked) setValue("resultUnknown", v === "needs-verification", { shouldDirty: true })
          }}>
            <SelectTrigger size="sm" aria-label={copy.tasks.fieldStatus} className="w-full">
              <SelectValue>{(v: string) => copy.tasks.status[v as TaskStatus]}</SelectValue>
            </SelectTrigger>
            <SelectContent>
              {TASK_STATUSES.map((st) => (
                <SelectItem key={st} value={st} disabled={locked && !["needs-verification", "cancelled", "failed"].includes(st)}>
                  {copy.tasks.status[st]}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
      </div>

      <Field className="gap-1.5">
        <FieldLabel className="text-[13px]">{copy.tasks.fieldExecutor}</FieldLabel>
        <Select value={executorBrand} onValueChange={(v) => v && setValue("executorBrand", v as string, { shouldDirty: true })}>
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
      </Field>

      <Field className="gap-1.5">
        <FieldLabel htmlFor="lastOutcome" className="text-[13px]">{copy.tasks.fieldOutcome}</FieldLabel>
        <Input
          id="lastOutcome" {...register("lastOutcome")} aria-invalid={!!errors.lastOutcome}
          placeholder={copy.tasks.fieldOutcomePlaceholder}
          className="text-[13px]"
        />
        <FieldError errors={[errors.lastOutcome]} />
      </Field>

      <Field orientation="horizontal" className="justify-between gap-3 rounded-list border border-line-2 bg-card-2 px-3 py-2.5">
        <span className="text-xs text-foreground">{locked ? copy.tasks.verificationLocked : copy.tasks.fieldResultUnknown}</span>
        <Switch size="sm" aria-label={copy.tasks.fieldResultUnknown} disabled={locked} checked={!!resultUnknown}
          onCheckedChange={(value) => {
            setValue("resultUnknown", value, { shouldDirty: true })
            if (value || status === "needs-verification") setValue("status", value ? "needs-verification" : "in-progress", { shouldDirty: true })
          }} />
      </Field>

      <Field className="gap-1.5">
        <FieldLabel htmlFor="nextStepsText" className="text-[13px]">{copy.tasks.fieldNextSteps}</FieldLabel>
        <Textarea
          id="nextStepsText" {...register("nextStepsText")} aria-invalid={!!errors.nextStepsText}
          rows={3}
          className="text-[13px]"
        />
        <FieldError errors={[errors.nextStepsText]} />
      </Field>

      <Field className="gap-1.5">
        <FieldLabel htmlFor="conventionsText" className="text-[13px]">{copy.tasks.fieldConventions}</FieldLabel>
        <Textarea
          id="conventionsText" {...register("conventionsText")} aria-invalid={!!errors.conventionsText}
          rows={2}
          className="text-[13px]"
        />
        <FieldError errors={[errors.conventionsText]} />
      </Field>

      <Field className="gap-1.5">
        <FieldLabel htmlFor="runSummary" className="text-[13px]">{copy.tasks.fieldRunSummary}</FieldLabel>
        <Input
          id="runSummary" {...register("runSummary")} aria-invalid={!!errors.runSummary}
          placeholder={copy.tasks.fieldRunSummaryPlaceholder}
          className="text-[13px]"
        />
        <FieldError errors={[errors.runSummary]} />
      </Field>
    </DraftDialog>
  )
}
