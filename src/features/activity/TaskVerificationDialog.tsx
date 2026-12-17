import { zodResolver } from "@hookform/resolvers/zod"
import { useState } from "react"
import { Controller, useForm } from "react-hook-form"
import { z } from "zod"

import type { Task, TaskDeliveryChecks } from "@/bindings"
import { Field, FieldError, FieldLabel } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Textarea } from "@/components/ui/textarea"
import { toast } from "@/components/ui/toast"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { toastError } from "@/features/servers/actions"
import { DraftDialog } from "@/features/servers/DraftDialog"
import { copy } from "@/lib/copy"
import { useTaskStore } from "@/stores/tasks"

const schema = z.object({
  evidence: z.string().trim().min(1, copy.tasks.required).max(500, copy.tasks.maxChars(500)),
  outcome: z.string().trim().min(1, copy.tasks.required).max(500, copy.tasks.maxChars(500)),
  remaining: z.string(),
  steps: z.array(z.object({
    key: z.enum(["codeChange", "testBuild", "commitPush", "deploy", "onlineVerify", "userGoal"]),
    status: z.enum(["unknown", "passed", "failed"]).refine((value) => value !== "unknown"),
  })),
})

export function TaskVerificationDialog({ task: latest, onClose }: { task: Task; onClose: () => void }) {
  const [task] = useState(() => structuredClone(latest))
  const [requestId] = useState(() => crypto.randomUUID())
  const keys = Object.keys(task.delivery) as (keyof TaskDeliveryChecks)[]
  const form = useForm({
    resolver: zodResolver(schema),
    mode: "onChange",
    defaultValues: {
      evidence: "",
      outcome: "",
      remaining: "",
      steps: keys.filter((key) => task.delivery[key].status === "unknown").map((key) => ({ key, status: "unknown" as const })),
    },
  })
  const { register, control, formState: { errors, isDirty, isValid, isSubmitting } } = form
  const save = form.handleSubmit(async ({ outcome, evidence, remaining, steps }) => {
    const delivery = structuredClone(task.delivery)
    const verifiedAt = new Date().toISOString()
    for (const { key, status } of steps) delivery[key] = { status, evidence, summary: outcome, verifiedAt }
    try {
      await useTaskStore.getState().save({
        id: task.id,
        expectedRevision: task.revision,
        idempotencyKey: requestId,
        title: task.title,
        assetIds: task.assetIds,
        status: "in-progress",
        channel: "desktop",
        delivery,
        resultUnknown: false,
        lastRealOutcome: outcome,
        runSummary: copy.tasks.verifySummary(evidence),
        openQuestions: remaining.split(/\r?\n/).map((line) => line.trim()).filter(Boolean),
        verifiedResults: [...task.verifiedResults.slice(-39), outcome],
        changesSummary: [], decisions: [], excludedItems: [], userConventions: [], nextSteps: [], operationIds: [],
      })
      toast.add({ title: copy.tasks.verifiedToast, type: "success" })
      onClose()
    } catch (error) {
      toastError(error)
      await useTaskStore.getState().refresh(task.id)
    }
  })
  const stale = latest.revision !== task.revision
  return (
    <DraftDialog
      title={copy.tasks.verifyTitle}
      name={task.title}
      hint={stale ? copy.ipcError["task-stale"]() : copy.tasks.verifyHint}
      dirty={isDirty}
      busy={isSubmitting}
      saveEnabled={isValid && !stale}
      saveLabel={copy.tasks.verifySubmit}
      onSave={() => void save()}
      onClose={onClose}
    >
      {task.openQuestions.length > 0 && (
        <p className="text-xs whitespace-pre-wrap text-muted-foreground">{task.openQuestions.join("\n")}</p>
      )}
      <Field className="gap-1.5">
        <FieldLabel htmlFor="verify-source">{copy.tasks.verifyEvidence}</FieldLabel>
        <Input id="verify-source" autoFocus {...register("evidence")} placeholder={copy.tasks.evidencePlaceholder} />
        <FieldError errors={[errors.evidence]} />
      </Field>
      <Field className="gap-1.5">
        <FieldLabel htmlFor="verify-outcome">{copy.tasks.verifyOutcome}</FieldLabel>
        <Input id="verify-outcome" {...register("outcome")} />
        <FieldError errors={[errors.outcome]} />
      </Field>
      {form.getValues("steps").map(({ key }, index) => {
        const label = copy.tasks.verifyStep(copy.tasks.deliveryStep[key])
        return (
          <Field key={key} orientation="horizontal" className="justify-between">
            <FieldLabel>{label}</FieldLabel>
            <Controller control={control} name={`steps.${index}.status`} render={({ field }) => (
              <ToggleGroup aria-label={label} variant="outline" size="sm" spacing={0}
                value={[field.value]} onValueChange={(values) => values[0] && field.onChange(values[0])}>
                {(["passed", "failed"] as const).map((status) => (
                  <ToggleGroupItem key={status} value={status} className="px-3">{copy.tasks.deliveryStatus[status]}</ToggleGroupItem>
                ))}
              </ToggleGroup>
            )} />
          </Field>
        )
      })}
      <Field className="gap-1.5">
        <FieldLabel htmlFor="verify-remaining">{copy.tasks.verifyRemaining}</FieldLabel>
        <Textarea id="verify-remaining" rows={2} {...register("remaining")} />
      </Field>
    </DraftDialog>
  )
}
