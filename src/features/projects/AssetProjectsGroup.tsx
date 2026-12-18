import { ChevronRightIcon, FolderGit2Icon, InfoIcon } from "lucide-react"
import { useMemo } from "react"
import { useShallow } from "zustand/react/shallow"

import { ListGroup, ListNote } from "@/components/app/SettingsList"
import { copy } from "@/lib/copy"
import { selectProjectsForAsset, useProjectStore } from "@/stores/projects"
import { useUIStore } from "@/stores/ui"

/** 在服务器或云平台详情里条件展示「所属项目」，无关联时不占用界面空间 */
export function AssetProjectsGroup({ assetId }: { assetId: string }) {
  const { byId, ids } = useProjectStore(useShallow((s) => ({ byId: s.byId, ids: s.ids })))
  const items = useMemo(() => selectProjectsForAsset({ byId, ids }, assetId), [byId, ids, assetId])
  if (items.length === 0) return null

  return (
    <ListGroup id="detail-projects" title={copy.detail.groups.projects} count={items.length}>
      {items.map(({ project, roles }) => (
        <button
          key={project.id}
          type="button"
          onClick={() => {
            const ui = useUIStore.getState()
            if (ui.view === "memory") ui.traverseMemoryNode({ kind: "project", id: project.id })
            else ui.selectProject(project.id)
          }}
          className="flex min-h-12 w-full items-center gap-3 px-3.5 py-2.5 text-left outline-none hover:bg-card-2 focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
        >
          <FolderGit2Icon className="size-4 shrink-0 text-muted-foreground" aria-hidden />
          <span className="flex min-w-0 flex-1 flex-col gap-0.5">
            <span className="truncate text-[13px] font-medium">{project.name}</span>
            <span className="truncate text-xs text-muted-foreground">
              {roles.map((r) => copy.projects.role[r]).join(" · ")}
            </span>
          </span>
          <ChevronRightIcon className="size-4 shrink-0 text-faint" aria-hidden />
        </button>
      ))}
      <ListNote icon={<InfoIcon />}>{copy.projects.assetBacklinksHint}</ListNote>
    </ListGroup>
  )
}
