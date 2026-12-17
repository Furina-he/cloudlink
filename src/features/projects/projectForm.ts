import { zodResolver } from "@hookform/resolvers/zod"
import { useForm } from "react-hook-form"
import { z } from "zod"

import type { ProjectLinkInput, ProjectWorkspaceInput } from "@/bindings"
import { copy } from "@/lib/copy"

const schema = z.object({
  name: z.string().trim().min(1, copy.projects.form.nameRequired).refine((text) => [...text].length <= 100, copy.tasks.maxChars(100)),
  summary: z.string().trim().refine((text) => [...text].length <= 1000, copy.tasks.maxChars(1000)),
  workspaces: z.array(z.custom<ProjectWorkspaceInput>()),
  links: z.array(z.custom<ProjectLinkInput>()),
})

export type ProjectDraft = z.infer<typeof schema>

export function useProjectForm(defaultValues: ProjectDraft) {
  return useForm({ resolver: zodResolver(schema), defaultValues })
}
