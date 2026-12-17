import { useState } from "react"
import { useWatch } from "react-hook-form"

import type { Project, ProjectWorkspace } from "@/bindings"
import { toast } from "@/components/ui/toast"
import { toastError } from "@/features/servers/actions"
import { DraftDialog } from "@/features/servers/DraftDialog"
import { copy } from "@/lib/copy"
import { useProjectStore } from "@/stores/projects"
import { draftLinkFromProjectLink, draftWorkspaceFromProjectWorkspace } from "./linkHelpers"
import { ProjectFormFields } from "./ProjectFormFields"
import { useProjectForm, type ProjectDraft } from "./projectForm"

function draftOf(project: Project): ProjectDraft {
  return {
    name: project.name,
    summary: project.summary,
    workspaces: project.workspaces.map(draftWorkspaceFromProjectWorkspace),
    links: project.links.map(draftLinkFromProjectLink),
  }
}

export function ProjectEditorDialog({ project, onClose }: { project: Project; onClose: () => void }) {
  const [initial] = useState(() => structuredClone(project))
  const form = useProjectForm(draftOf(initial))
  const name = useWatch({ control: form.control, name: "name" })
  const { isDirty: dirty, isSubmitting: saving } = form.formState
  const [workspaceStates, setWorkspaceStates] = useState<Record<string, ProjectWorkspace>>(() =>
    Object.fromEntries(project.workspaces.map((w) => [`${w.envId}|${w.path.toLowerCase()}`, w]))
  )
  const handleWorkspaceStates = (list: ProjectWorkspace[]) => {
    setWorkspaceStates((prev) => {
      const next = { ...prev }
      for (const w of list) next[`${w.envId}|${w.path.toLowerCase()}`] = w
      return next
    })
  }

  const handleSubmit = form.handleSubmit(async (draft) => {
    try {
      const res = await useProjectStore.getState().save({ ...draft, id: initial.id, expectedRevision: initial.revision })
      toast.add({ title: copy.projects.saved(res.project.name) })
      onClose()
    } catch (error) {
      toastError(error)
    }
  })

  return (
    <DraftDialog
      title={copy.projects.edit}
      name={project.name}
      hint={copy.projects.form.editHint}
      dirty={dirty}
      busy={saving}
      saveEnabled={!!name.trim()}
      saveLabel={copy.projects.form.submitEdit}
      onClose={onClose}
      onSave={() => void handleSubmit()}
    >
      <ProjectFormFields
        projectId={project.id}
        form={form}
        workspaceStates={workspaceStates}
        onWorkspaceStates={handleWorkspaceStates}
      />
    </DraftDialog>
  )
}
