import { zodResolver } from "@hookform/resolvers/zod"
import { CircleXIcon } from "lucide-react"
import { useMemo, useState } from "react"
import { useForm, useWatch } from "react-hook-form"
import { z } from "zod"

import type { IpcError, MemoryEntry, MemoryKind, MemoryScope } from "@/bindings"
import { Alert, AlertDescription } from "@/components/ui/alert"
import { Field, FieldError, FieldLabel } from "@/components/ui/field"
import { DraftDialog } from "@/features/servers/DraftDialog"
import { Input } from "@/components/ui/input"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { Switch } from "@/components/ui/switch"
import { Textarea } from "@/components/ui/textarea"
import { toast } from "@/components/ui/toast"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { copy, ipcErrorText } from "@/lib/copy"
import { toIpcError } from "@/lib/ipc"
import { useAssetStore } from "@/stores/assets"
import { useMemoryStore } from "@/stores/memory"
import { useProjectStore } from "@/stores/projects"

const SCOPES: MemoryScope[] = ["global", "asset", "project"]
const KINDS: MemoryKind[] = ["user-convention", "verified-fact", "experience", "inferred"]

const schema = z.object({
  title: z.string().trim().min(1, copy.tasks.required).max(160, copy.tasks.maxChars(160)),
  content: z.string().trim().min(1, copy.tasks.required),
  topic: z.string().trim(),
  evidence: z.string().trim().max(500, copy.tasks.maxChars(500)),
  scope: z.enum(SCOPES),
  assetId: z.string(),
  projectId: z.string(),
  kind: z.enum(KINDS),
  resolveConflicts: z.boolean(),
}).refine((v) => v.scope !== "asset" || !!v.assetId, { path: ["assetId"], message: copy.tasks.required })
  .refine((v) => v.scope !== "project" || !!v.projectId, { path: ["projectId"], message: copy.tasks.required })

export function MemoryEditorDialog({
  entry: initialEntry,
  defaultScope,
  defaultAssetId,
  defaultProjectId,
  onClose,
}: {
  entry?: MemoryEntry
  defaultScope?: MemoryScope
  defaultAssetId?: string
  defaultProjectId?: string
  onClose: () => void
}) {
  const assetIds = useAssetStore((s) => s.ids)
  const assetsById = useAssetStore((s) => s.byId)
  const projectIds = useProjectStore((s) => s.ids)
  const projectsById = useProjectStore((s) => s.byId)

  const assets = useMemo(() => assetIds.map((id) => assetsById[id]).filter(Boolean), [assetIds, assetsById])
  const projects = useMemo(() => projectIds.map((id) => projectsById[id]).filter(Boolean), [projectIds, projectsById])

  const [entry] = useState(() => structuredClone(initialEntry))
  const [requestId] = useState(() => crypto.randomUUID())
  const [error, setError] = useState<IpcError | null>(null)
  const form = useForm({ resolver: zodResolver(schema), defaultValues: {
    scope: entry?.scope ?? defaultScope ?? (defaultProjectId ? "project" : defaultAssetId ? "asset" : "global"),
    assetId: entry?.assetId ?? defaultAssetId ?? assets[0]?.id ?? "",
    projectId: entry?.projectId ?? defaultProjectId ?? projects[0]?.id ?? "",
    kind: entry?.kind ?? "experience",
    title: entry?.title ?? "",
    topic: entry?.topic ?? "",
    content: entry?.content ?? "",
    evidence: entry?.verificationEvidence ?? "",
    resolveConflicts: false,
  } })
  const { register, control, setValue, formState: { isDirty, isSubmitting, errors } } = form
  const { title, scope, assetId, projectId, kind, content, resolveConflicts } = useWatch({ control })
  const canSave = !!title?.trim() && !!content?.trim() && (scope !== "asset" || !!assetId) && (scope !== "project" || !!projectId)
  const handleSave = form.handleSubmit(async (values) => {
    setError(null)
    const { title, scope, assetId, projectId, kind, content, topic, evidence, resolveConflicts } = values
    try {
      const saved = await useMemoryStore.getState().save({
        id: entry?.id,
        expectedRevision: entry?.revision,
        idempotencyKey: requestId,
        scope,
        topic: topic.trim() || undefined,
        assetId: scope === "asset" ? assetId : undefined,
        assetIds: entry?.assetIds ?? (scope === "asset" && assetId ? [assetId] : []),
        projectId: scope === "project" ? projectId : undefined,
        title: title.trim(),
        content: content.trim(),
        kind,
        verificationEvidence: evidence.trim() || undefined,
        verified: true,
        resolveConflicts: resolveConflicts || undefined,
      })
      const pending = useMemoryStore.getState().overview?.syncPending
      toast.add({ title: pending ? copy.memory.syncPending : copy.memory.savedToast(saved.title) })
      onClose()
    } catch (e) {
      setError(toIpcError(e))
    }
  })

  return (
    <DraftDialog
      title={entry ? copy.memory.editorEditTitle : copy.memory.editorCreateTitle}
      name={copy.memory.editorDescription}
      hint=""
      dirty={isDirty}
      busy={isSubmitting}
      saveEnabled={canSave}
      saveLabel={copy.memory.saveSubmit}
      onSave={() => void handleSave()}
      onClose={onClose}
    >
      {error && (
        <Alert variant="destructive">
          <CircleXIcon />
          <AlertDescription>{ipcErrorText(error.id, error.params)}</AlertDescription>
        </Alert>
      )}

      <div className="flex flex-col gap-1.5">
        <FieldLabel className="text-[13px]">{copy.memory.fieldScope}</FieldLabel>
        {entry ? (
          <span className="text-xs text-muted-foreground">
            {copy.memory.scope[entry.scope]}
            {entry.assetId && assetsById[entry.assetId] ? ` · ${assetsById[entry.assetId].name}` : ""}
            {entry.projectId && projectsById[entry.projectId] ? ` · ${projectsById[entry.projectId].name}` : ""}
          </span>
        ) : (
          <ToggleGroup
            aria-label={copy.memory.fieldScope}
            variant="segmented"
            size="segmented"
            spacing={0}
            value={scope ? [scope] : []}
            onValueChange={(next) => next[0] && setValue("scope", next[0] as MemoryScope, { shouldDirty: true })}
          >
            {SCOPES.map((s) => (
              <ToggleGroupItem key={s} value={s} className="px-3">
                {copy.memory.scope[s]}
              </ToggleGroupItem>
            ))}
          </ToggleGroup>
        )}
      </div>

      {!entry && scope === "asset" && (
        <Field className="gap-1.5">
          <FieldLabel className="text-[13px]">{copy.memory.fieldAsset}</FieldLabel>
          <Select value={assetId} onValueChange={(v) => v && setValue("assetId", v as string, { shouldDirty: true })}>
            <SelectTrigger size="sm" aria-label={copy.memory.fieldAsset} className="w-full">
              <SelectValue>{(v: string) => assetsById[v]?.name ?? copy.common.none}</SelectValue>
            </SelectTrigger>
            <SelectContent>
              {assets.map((a) => (
                <SelectItem key={a.id} value={a.id}>
                  {a.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
      )}

      {!entry && scope === "project" && (
        <Field className="gap-1.5">
          <FieldLabel className="text-[13px]">{copy.memory.fieldProject}</FieldLabel>
          <Select value={projectId} onValueChange={(v) => v && setValue("projectId", v as string, { shouldDirty: true })}>
            <SelectTrigger size="sm" aria-label={copy.memory.fieldProject} className="w-full">
              <SelectValue>{(v: string) => projectsById[v]?.name ?? copy.common.none}</SelectValue>
            </SelectTrigger>
            <SelectContent>
              {projects.map((p) => (
                <SelectItem key={p.id} value={p.id}>
                  {p.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
      )}

      <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
        <Field className="gap-1.5">
          <FieldLabel className="text-[13px]">{copy.memory.fieldKind}</FieldLabel>
          <Select value={kind} onValueChange={(v) => v && setValue("kind", v as MemoryKind, { shouldDirty: true })}>
            <SelectTrigger size="sm" aria-label={copy.memory.fieldKind} className="w-full">
              <SelectValue>{(v: string) => copy.memory.kind[v as MemoryKind]}</SelectValue>
            </SelectTrigger>
            <SelectContent>
              {KINDS.map((k) => (
                <SelectItem key={k} value={k}>
                  {copy.memory.kind[k]}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
        <Field className="gap-1.5">
          <FieldLabel htmlFor="topic" className="text-[13px]">{copy.memory.fieldTopic}</FieldLabel>
          <Input
            id="topic" {...register("topic")} aria-invalid={!!errors.topic}
            placeholder={copy.memory.fieldTopicPlaceholder}
            className="h-8 font-mono text-xs"
          />
          <FieldError errors={[errors.topic]} />
        </Field>
      </div>

      <Field className="gap-1.5">
        <FieldLabel htmlFor="title" className="text-[13px]">{copy.memory.fieldTitle}</FieldLabel>
        <Input
          id="title" {...register("title")} aria-invalid={!!errors.title}
          placeholder={copy.memory.fieldTitlePlaceholder}
          className="text-[13px]"
          autoFocus
        />
        <FieldError errors={[errors.title]} />
      </Field>

      <Field className="gap-1.5">
        <FieldLabel htmlFor="content" className="text-[13px]">{copy.memory.fieldContent}</FieldLabel>
        <Textarea
          id="content" {...register("content")} aria-invalid={!!errors.content}
          placeholder={copy.memory.fieldContentPlaceholder}
          rows={4}
          className="text-[13px]"
        />
        <FieldError errors={[errors.content]} />
      </Field>

      <Field className="gap-1.5">
        <FieldLabel htmlFor="evidence" className="text-[13px]">{copy.memory.fieldEvidence}</FieldLabel>
        <Input
          id="evidence" {...register("evidence")} aria-invalid={!!errors.evidence}
          placeholder={copy.memory.fieldEvidencePlaceholder}
          className="text-[13px]"
        />
        <FieldError errors={[errors.evidence]} />
      </Field>

      {entry?.status === "conflicted" && (
        <Field orientation="horizontal" className="justify-between gap-3 rounded-list border border-line-2 bg-card-2 px-3 py-2.5">
          <span className="text-xs text-foreground">{copy.memory.resolveConflictLabel}</span>
          <Switch size="sm" aria-label={copy.memory.resolveConflictLabel} checked={!!resolveConflicts} onCheckedChange={(v) => setValue("resolveConflicts", v, { shouldDirty: true })} />
        </Field>
      )}
    </DraftDialog>
  )
}
