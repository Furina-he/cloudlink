import { useMemo, useState } from "react"

import type { ExecutionModeChoice, Task } from "@/bindings"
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
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { Spinner } from "@/components/ui/spinner"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { toast } from "@/components/ui/toast"
import { toastError } from "@/features/servers/actions"
import { copy } from "@/lib/copy"
import { selectReadyExecutors, useDelegationStore } from "@/stores/delegation"
import { useProjectStore } from "@/stores/projects"
import { useTaskStore } from "@/stores/tasks"

export function TaskDelegateDialog({ task, onClose }: { task: Task; onClose: () => void }) {
  const executors = useDelegationStore((s) => s.overview?.executors ?? [])
  const project = useProjectStore((s) => (task.projectId ? s.byId[task.projectId] : undefined))
  const readyExecutors = useMemo(() => selectReadyExecutors(executors), [executors])
  const delegateOnly = !!project?.remoteAccess.delegateOnly

  const [mode, setMode] = useState<ExecutionModeChoice>(() =>
    delegateOnly ? "delegate" : task.executionMode === "delegate" ? "direct" : "delegate"
  )
  const [executorId, setExecutorId] = useState<string>(
    () => task.executorId ?? readyExecutors[0]?.id ?? ""
  )
  const workspaces = project?.workspaces ?? []
  const needsWorkspacePick = mode === "delegate" && workspaces.length > 1 && !task.workspaceId
  const [workspaceId, setWorkspaceId] = useState<string>(
    () => task.workspaceId ?? workspaces[0]?.id ?? ""
  )
  const [reason, setReason] = useState("")
  const [saving, setSaving] = useState(false)

  const canSubmit =
    !saving &&
    (mode === "direct"
      ? !delegateOnly
      : readyExecutors.some((ex) => ex.id === executorId) &&
        (!needsWorkspacePick || workspaces.some((w) => w.id === workspaceId)))

  const submit = async () => {
    if (!canSubmit) return
    setSaving(true)
    try {
      const updated = await useTaskStore.getState().switchExecutor(
        {
          taskId: task.id,
          expectedRevision: task.revision,
          mode,
          executorId: mode === "delegate" ? executorId : undefined,
          reason: reason.trim() || undefined,
        },
        mode === "delegate" && workspaceId ? workspaceId : undefined
      )
      const blocked =
        updated.status === "needs-verification" &&
        (updated.runs.length === task.runs.length ||
          updated.executionMode !== mode ||
          (mode === "delegate" && updated.executorId !== executorId))
      if (blocked) {
        toast.add({ title: copy.tasks.switchNeedsVerificationToast, type: "warning" })
      } else {
        toast.add({ title: copy.tasks.switchedToast, type: "success" })
      }
      onClose()
    } catch (e) {
      toastError(e)
    } finally {
      setSaving(false)
    }
  }

  return (
    <Dialog open onOpenChange={(o) => !o && !saving && onClose()}>
      <DialogContent variant="editor" closeLabel={copy.common.close}>
        <DialogHeader className="border-b border-line-2 px-5 py-4">
          <DialogTitle className="text-sm font-semibold">{copy.tasks.delegateTitle}</DialogTitle>
          <DialogDescription className="text-xs text-muted-foreground">
            {copy.tasks.delegateDescription}
          </DialogDescription>
        </DialogHeader>
        <div className="flex flex-col gap-4 px-5 py-4">
          <div className="flex flex-col gap-1.5">
            <span className="text-[13px] font-medium">{copy.tasks.delegateModeLabel}</span>
            <ToggleGroup
              aria-label={copy.tasks.delegateModeLabel}
              variant="segmented"
              size="segmented"
              spacing={0}
              value={[mode]}
              onValueChange={(vals) => {
                const next = vals[0] as ExecutionModeChoice | undefined
                if (next && !(next === "direct" && delegateOnly)) setMode(next)
              }}
            >
              <ToggleGroupItem value="direct" disabled={delegateOnly} className="px-3">
                {copy.tasks.delegateModeDirect}
              </ToggleGroupItem>
              <ToggleGroupItem value="delegate" className="px-3">
                {copy.tasks.delegateModeDelegate}
              </ToggleGroupItem>
            </ToggleGroup>
            {delegateOnly && (
              <p className="text-xs text-warning">{copy.tasks.delegateOnlyNotice}</p>
            )}
          </div>

          {mode === "delegate" && (
            <div className="flex flex-col gap-1.5">
              <span className="text-[13px] font-medium">{copy.tasks.delegateExecutorLabel}</span>
              {readyExecutors.length === 0 ? (
                <p className="rounded-control border border-line bg-warning-soft px-3 py-2 text-xs text-foreground">
                  {copy.tasks.delegateEmptyExecutors}
                </p>
              ) : (
                <Select value={executorId} onValueChange={(v) => setExecutorId(v as string)}>
                  <SelectTrigger size="sm" aria-label={copy.tasks.delegateExecutorLabel} className="w-full">
                    <SelectValue>
                      {(v: string) =>
                        readyExecutors.find((e) => e.id === v)?.label ?? readyExecutors[0]?.label ?? ""
                      }
                    </SelectValue>
                  </SelectTrigger>
                  <SelectContent>
                    {readyExecutors.map((ex) => (
                      <SelectItem key={ex.id} value={ex.id}>
                        {ex.label}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              )}
            </div>
          )}

          {needsWorkspacePick && (
            <div className="flex flex-col gap-1.5">
              <span className="text-[13px] font-medium">{copy.tasks.delegateWorkspaceLabel}</span>
              <Select value={workspaceId} onValueChange={(v) => setWorkspaceId(v as string)}>
                <SelectTrigger size="sm" aria-label={copy.tasks.delegateWorkspaceLabel} className="w-full">
                  <SelectValue>
                    {(v: string) => {
                      const ws = workspaces.find((w) => w.id === v) ?? workspaces[0]
                      return ws ? (ws.label || ws.path) : ""
                    }}
                  </SelectValue>
                </SelectTrigger>
                <SelectContent>
                  {workspaces.map((ws) => (
                    <SelectItem key={ws.id} value={ws.id}>
                      {ws.label || ws.path}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
          )}

          <label className="flex flex-col gap-1.5 text-[13px] font-medium">
            <span>{copy.tasks.delegateReasonLabel}</span>
            <Input
              value={reason}
              onChange={(e) => setReason(e.target.value)}
              placeholder={copy.tasks.delegateReasonPlaceholder}
              className="h-8 text-[13px]"
            />
          </label>
        </div>
        <DialogFooter className="mx-0 mb-0 rounded-b-dialog border-t border-line-2 bg-card px-5 py-3">
          <Button type="button" variant="ghost" size="sm" disabled={saving} onClick={onClose}>
            {copy.common.cancel}
          </Button>
          <Button type="button" size="sm" disabled={!canSubmit} onClick={() => void submit()}>
            {saving && <Spinner data-icon="inline-start" aria-hidden />}
            {copy.tasks.delegateSubmit}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
