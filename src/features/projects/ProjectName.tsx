import { zodResolver } from "@hookform/resolvers/zod"
import { useRef, useState } from "react"
import { useForm } from "react-hook-form"
import { z } from "zod"

import type { Project } from "@/bindings"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { toast } from "@/components/ui/toast"
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip"
import { toastError } from "@/features/servers/actions"
import { copy } from "@/lib/copy"
import { projectToInput, useProjectStore } from "@/stores/projects"

const schema = z.object({ name: z.string().trim().min(1, "name-required") })

export function ProjectName({ project }: { project: Project }) {
  const [editing, setEditing] = useState(false)
  const committing = useRef(false)
  const cancelled = useRef(false)
  const buttonRef = useRef<HTMLButtonElement>(null)
  const form = useForm<{ name: string }>({ resolver: zodResolver(schema), defaultValues: { name: project.name } })

  const begin = () => {
    const selection = window.getSelection()
    if (selection?.toString() && buttonRef.current?.contains(selection.anchorNode)) return
    cancelled.current = false
    form.reset({ name: project.name })
    setEditing(true)
    requestAnimationFrame(() => form.setFocus("name", { shouldSelect: true }))
  }

  const commit = () => {
    if (committing.current || cancelled.current) return
    committing.current = true
    void form
      .handleSubmit(async ({ name }) => {
        const current = useProjectStore.getState().byId[project.id]
        if (current && name === current.name) {
          setEditing(false)
          return
        }
        let oldName = project.name
        try {
          await useProjectStore.getState().update(project.id, (latest) => {
            oldName = latest.name
            return { ...projectToInput(latest), name }
          })
          setEditing(false)
          toast.add({
            title: copy.projects.rename.saved,
            actionProps: {
              children: copy.common.undo,
              onClick: () => {
                void useProjectStore
                  .getState()
                  .update(project.id, (latest) => ({ ...projectToInput(latest), name: oldName }))
                  .catch(toastError)
              },
            },
          })
        } catch {
          form.setError("name", { type: "server", message: "rename-failed" })
        }
      })()
      .finally(() => {
        committing.current = false
      })
  }

  const cancel = () => {
    cancelled.current = true
    form.reset({ name: project.name })
    setEditing(false)
    requestAnimationFrame(() => buttonRef.current?.focus({ preventScroll: true }))
  }

  const error = form.formState.errors.name
  return (
    <div className="flex min-w-0 flex-col gap-1">
      {editing ? (
        <Input
          variant="title"
          aria-label={copy.projects.rename.input}
          aria-invalid={!!error || undefined}
          aria-describedby={error ? "project-rename-error" : undefined}
          disabled={form.formState.isSubmitting}
          autoComplete="off"
          {...form.register("name")}
          onBlur={commit}
          onKeyDown={(e) => {
            if (e.nativeEvent.isComposing || e.keyCode === 229) return
            if (e.key === "Enter") {
              e.preventDefault()
              e.stopPropagation()
              commit()
            }
            if (e.key === "Escape") {
              e.preventDefault()
              e.stopPropagation()
              cancel()
            }
          }}
        />
      ) : (
        <Tooltip>
          <TooltipTrigger render={<Button ref={buttonRef} variant="title" size="title" aria-label={copy.projects.rename.label(project.name)} onClick={begin} />}>
            <span className="min-w-0 truncate">{project.name}</span>
          </TooltipTrigger>
          <TooltipContent>{copy.projects.rename.hint}</TooltipContent>
        </Tooltip>
      )}
      {error && (
        <span id="project-rename-error" role="alert" className="text-xs leading-normal font-normal text-destructive">
          {error.message === "name-required" ? copy.projects.rename.empty : copy.projects.rename.failed}
        </span>
      )}
    </div>
  )
}
