import { useMemo, useState } from "react"

import type { Project, ProjectWorkspace } from "@/bindings"
import { toast } from "@/components/ui/toast"
import { toastError } from "@/features/servers/actions"
import { DraftDialog } from "@/features/servers/DraftDialog"
import { copy } from "@/lib/copy"
import { useProjectStore } from "@/stores/projects"
import { draftLinkFromProjectLink, draftWorkspaceFromProjectWorkspace } from "./linkHelpers"
import { ProjectFormFields, type ProjectDraft } from "./ProjectFormFields"

function draftOf(project: Project): ProjectDraft {
  return {
    name: project.name,
    summary: project.summary,
    workspaces: project.workspaces.map(draftWorkspaceFromProjectWorkspace),
    links: project.links.map(draftLinkFromProjectLink),
  }
}

export function ProjectEditorDialog({ project, onClose }: { project: Project; onClose: () => void }) {
  const initial = useMemo(() => draftOf(project), [project])
  const [draft, setDraft] = useState<ProjectDraft>(initial)
  const [workspaceStates, setWorkspaceStates] = useState<Record<string, ProjectWorkspace>>(() =>
    Object.fromEntries(project.workspaces.map((w) => [`${w.envId}|${w.path.toLowerCase()}`, w]))
  )
  const [busy, setBusy] = useState(false)

  const dirty = useMemo(() => JSON.stringify(draft) !== JSON.stringify(initial), [draft, initial])

  const handleWorkspaceStates = (list: ProjectWorkspace[]) => {
    setWorkspaceStates((prev) => {
      const next = { ...prev }
      for (const w of list) next[`${w.envId}|${w.path.toLowerCase()}`] = w
      return next
    })
  }

  const handleSave = () => {
    if (!draft.name.trim() || busy) return
    setBusy(true)
    void useProjectStore
      .getState()
      .save({
        id: project.id,
        expectedRevision: project.revision,
        name: draft.name.trim(),
        summary: draft.summary.trim(),
        workspaces: draft.workspaces,
        links: draft.links,
      })
      .then((res) => {
        toast.add({ title: copy.projects.saved(res.project.name) })
        onClose()
      })
      .catch(toastError)
      .finally(() => setBusy(false))
  }

  return (
    <DraftDialog
      title={copy.projects.edit}
      name={project.name}
      hint={copy.projects.form.editHint}
      dirty={dirty}
      busy={busy}
      saveEnabled={!!draft.name.trim()}
      saveLabel={copy.projects.form.submitEdit}
      onClose={onClose}
      onSave={handleSave}
    >
      <ProjectFormFields
        projectId={project.id}
        draft={draft}
        onChange={setDraft}
        workspaceStates={workspaceStates}
        onWorkspaceStates={handleWorkspaceStates}
      />
    </DraftDialog>
  )
}
