import { FolderGit2Icon } from "lucide-react"
import { useState } from "react"

import type { ProjectWorkspace } from "@/bindings"
import { Button } from "@/components/ui/button"
import { ScrollArea } from "@/components/ui/scroll-area"
import { Separator } from "@/components/ui/separator"
import { Spinner } from "@/components/ui/spinner"
import { toast } from "@/components/ui/toast"
import { toastError } from "@/features/servers/actions"
import { CreateHeader } from "@/features/servers/CreateParts"
import { LeaveDialog, useLeaveGuard } from "@/features/servers/LeaveDialog"
import { copy } from "@/lib/copy"
import { useProjectStore } from "@/stores/projects"
import { useUIStore } from "@/stores/ui"
import { ProjectFormFields, type ProjectDraft } from "./ProjectFormFields"

const EMPTY_DRAFT: ProjectDraft = {
  name: "",
  summary: "",
  workspaces: [],
  links: [],
}

export function NewProjectForm() {
  const [draft, setDraft] = useState<ProjectDraft>(EMPTY_DRAFT)
  const [workspaceStates, setWorkspaceStates] = useState<Record<string, ProjectWorkspace>>({})
  const [saving, setSaving] = useState(false)

  const dirty =
    draft.name.trim().length > 0 ||
    draft.summary.trim().length > 0 ||
    draft.workspaces.length > 0 ||
    draft.links.length > 0

  const guard = useLeaveGuard(dirty && !saving, () => setDraft(EMPTY_DRAFT))

  const handleWorkspaceStates = (list: ProjectWorkspace[]) => {
    setWorkspaceStates((prev) => {
      const next = { ...prev }
      for (const w of list) next[`${w.envId}|${w.path.toLowerCase()}`] = w
      return next
    })
  }

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault()
    if (!draft.name.trim() || saving) return
    setSaving(true)
    try {
      const res = await useProjectStore.getState().save({
        name: draft.name.trim(),
        summary: draft.summary.trim(),
        workspaces: draft.workspaces,
        links: draft.links,
      })
      toast.add({ title: copy.projects.saved(res.project.name) })
      useUIStore.getState().selectProject(res.project.id, { force: true })
    } catch (err) {
      toastError(err)
    } finally {
      setSaving(false)
    }
  }

  return (
    <form onSubmit={(e) => void handleSubmit(e)} className="flex h-full min-h-0 flex-col">
      <CreateHeader
        title={copy.create.titleProject}
        titleId="create-project-title"
        icon={<FolderGit2Icon className="size-4 shrink-0 text-fg-2" aria-hidden />}
      />
      <ScrollArea layout="flex" className="min-h-0 flex-1">
        <div className="p-4 pb-6">
          <ProjectFormFields
            draft={draft}
            onChange={setDraft}
            autoFocusName
            workspaceStates={workspaceStates}
            onWorkspaceStates={handleWorkspaceStates}
          />
        </div>
      </ScrollArea>
      <Separator />
      <div className="flex shrink-0 flex-wrap items-center justify-end gap-2 px-4 py-3">
        <span className="mr-auto min-w-0 text-xs text-muted-foreground">{copy.projects.form.footHint}</span>
        <Button type="button" variant="ghost" size="sm" disabled={saving} onClick={() => useUIStore.getState().closeInspector()}>
          {copy.common.cancel}
        </Button>
        <Button type="submit" size="sm" disabled={saving || !draft.name.trim()}>
          {saving && <Spinner data-icon="inline-start" aria-hidden />}
          {saving ? copy.projects.form.saving : copy.projects.form.submitCreate}
        </Button>
      </div>
      <LeaveDialog guard={guard} />
    </form>
  )
}
