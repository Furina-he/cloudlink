import {
  ChevronRightIcon,
  EllipsisIcon,
  FolderGit2Icon,
  InfoIcon,
  PencilIcon,
  PlusIcon,
  Trash2Icon,
} from "lucide-react"
import { useMemo, useRef, useState } from "react"

import type { MemoryEntry, Project, ProjectLink, ProjectLinkRole, ProjectWorkspace } from "@/bindings"
import { invocationName } from "@/components/app/InvocationAvatar"
import { CopyValue, FoldRow, ListGroup, ListNote, PrefRow } from "@/components/app/SettingsList"
import { CONN_STATE, StateText } from "@/components/app/StateBadge"
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog"
import { Button } from "@/components/ui/button"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { Input } from "@/components/ui/input"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { Spinner } from "@/components/ui/spinner"
import { toast } from "@/components/ui/toast"
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip"
import { MemoryEditorDialog } from "@/features/activity/MemoryEditorDialog"
import { MemoryRevisionsDialog } from "@/features/activity/MemoryRevisionsDialog"
import { TaskHandoffDialog } from "@/features/activity/TaskHandoffDialog"
import { TaskRow } from "@/features/activity/TasksSection"
import { toastError } from "@/features/servers/actions"
import { DetailPage, DetailTitle, ProblemRow } from "@/features/servers/DetailParts"
import { copy } from "@/lib/copy"
import { useAssetStore } from "@/stores/assets"
import { useMemoryStore } from "@/stores/memory"
import { linkTargetLabel, projectToInput, selectProjectIssues, useProjectStore } from "@/stores/projects"
import { useTaskStore } from "@/stores/tasks"
import { useUIStore } from "@/stores/ui"
import { evidenceText, PROJECT_LINK_ROLES } from "./linkHelpers"
import { ProjectEditorDialog } from "./ProjectEditorDialog"
import { ProjectName } from "./ProjectName"
import { ProjectRemoteSection } from "./ProjectRemoteSection"

export function ProjectDetail({ project }: { project: Project }) {
  const titleRef = useRef<HTMLHeadingElement>(null)
  const assetsById = useAssetStore((s) => s.byId)
  const verifying = useProjectStore((s) => s.verifyingIds.includes(project.id))

  const [editorOpen, setEditorOpen] = useState(false)
  const [confirmDelete, setConfirmDelete] = useState(false)
  const [unlinkTarget, setUnlinkTarget] = useState<ProjectLink | null>(null)
  const [removeWsTarget, setRemoveWsTarget] = useState<ProjectWorkspace | null>(null)
  const [mutating, setMutating] = useState(false)

  const [adjustingLinkId, setAdjustingLinkId] = useState<string | null>(null)
  const [adjRole, setAdjRole] = useState<ProjectLinkRole>("deployment")
  const [adjDomain, setAdjDomain] = useState("")
  const [adjSubpath, setAdjSubpath] = useState("")
  const [adjNote, setAdjNote] = useState("")
  const [memEditor, setMemEditor] = useState<{ open: boolean; entry?: MemoryEntry }>({ open: false })
  const [memRevisionsFor, setMemRevisionsFor] = useState<MemoryEntry | null>(null)
  const [taskCreateOpen, setTaskCreateOpen] = useState(false)

  const allMemories = useMemoryStore((s) => s.entries)
  const allTasks = useTaskStore((s) => s.items)
  const projectMemories = useMemo(
    () => allMemories.filter((e) => e.status !== "archived" && e.projectId === project.id),
    [allMemories, project.id]
  )
  const projectTasks = useMemo(
    () => allTasks.filter((t) => t.projectId === project.id),
    [allTasks, project.id]
  )

  const confirmed = project.links.filter((l) => l.status === "confirmed")
  const candidates = project.links.filter((l) => l.status === "candidate")
  const ignored = project.links.filter((l) => l.status === "ignored")
  const devLinks = confirmed.filter((l) => l.role === "source-repo" || l.role === "release-source")
  const deployLinks = confirmed.filter((l) => l.role !== "source-repo" && l.role !== "release-source")
  const issues = selectProjectIssues(project)
  const hasWarn = issues.brokenWorkspaces > 0 || issues.brokenLinks > 0 || issues.pendingCandidates > 0

  const statusWord =
    issues.brokenWorkspaces > 0
      ? copy.projects.rowWorkspaceIssue(issues.brokenWorkspaces)
      : issues.brokenLinks > 0
        ? copy.projects.rowBroken(issues.brokenLinks)
        : issues.pendingCandidates > 0
          ? copy.projects.rowPending(issues.pendingCandidates)
          : copy.projects.rowHealthy

  const handleVerify = () => {
    void useProjectStore
      .getState()
      .verify(project.id)
      .then((res) => {
        const added = res.project.links.filter((l) => l.status === "candidate").length
        toast.add({ title: added > 0 ? copy.projects.verifiedWithCandidates(added) : copy.projects.verified })
      })
      .catch(toastError)
  }

  const updateLinkStatus = (linkId: string, status: ProjectLink["status"], toastMsg: string) => {
    void useProjectStore
      .getState()
      .update(project.id, (latest) => {
        const input = projectToInput(latest)
        return {
          ...input,
          links: input.links.map((l) => (l.id === linkId ? { ...l, status } : l)),
        }
      })
      .then(() => toast.add({ title: toastMsg }))
      .catch(toastError)
  }

  const startAdjust = (link: ProjectLink) => {
    setAdjustingLinkId(link.id)
    setAdjRole(link.role)
    setAdjDomain(link.domain ?? "")
    setAdjSubpath(link.subpath ?? "")
    setAdjNote(link.note ?? "")
  }

  const saveAdjust = (linkId: string) => {
    setMutating(true)
    void useProjectStore
      .getState()
      .update(project.id, (latest) => {
        const input = projectToInput(latest)
        return {
          ...input,
          links: input.links.map((l) =>
            l.id === linkId
              ? {
                  ...l,
                  role: adjRole,
                  domain: adjDomain.trim() || undefined,
                  subpath: adjSubpath.trim() || undefined,
                  note: adjNote.trim() || undefined,
                }
              : l
          ),
        }
      })
      .then(() => {
        setAdjustingLinkId(null)
        toast.add({ title: copy.projects.saved(project.name) })
      })
      .catch(toastError)
      .finally(() => setMutating(false))
  }

  const confirmUnlink = () => {
    if (!unlinkTarget) return
    const targetId = unlinkTarget.id
    setMutating(true)
    void useProjectStore
      .getState()
      .update(project.id, (latest) => {
        const input = projectToInput(latest)
        return { ...input, links: input.links.filter((l) => l.id !== targetId) }
      })
      .then(() => {
        setUnlinkTarget(null)
        toast.add({ title: copy.projects.unlinked })
      })
      .catch(toastError)
      .finally(() => setMutating(false))
  }

  const confirmRemoveWorkspace = () => {
    if (!removeWsTarget) return
    const wsId = removeWsTarget.id
    setMutating(true)
    void useProjectStore
      .getState()
      .update(project.id, (latest) => {
        const input = projectToInput(latest)
        return { ...input, workspaces: input.workspaces.filter((w) => w.id !== wsId) }
      })
      .then(() => {
        setRemoveWsTarget(null)
        toast.add({ title: copy.projects.removedWorkspace })
      })
      .catch(toastError)
      .finally(() => setMutating(false))
  }

  const handleDeleteProject = () => {
    setMutating(true)
    void useProjectStore
      .getState()
      .remove(project.id)
      .then(() => {
        setConfirmDelete(false)
        useUIStore.getState().closeInspector({ force: true })
        toast.add({ title: copy.projects.deleted(project.name) })
      })
      .catch(toastError)
      .finally(() => setMutating(false))
  }

  const renderAdjustPanel = (link: ProjectLink) => {
    if (adjustingLinkId !== link.id) return null
    return (
      <div className="flex flex-col gap-2.5 border-t border-line-2 bg-card-2 px-3.5 py-3">
        <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
          <label className="flex flex-col gap-1 text-xs text-muted-foreground">
            <span>{copy.projects.form.roleLabel}</span>
            <Select value={adjRole} onValueChange={(v) => setAdjRole(v as ProjectLinkRole)}>
              <SelectTrigger size="sm" aria-label={copy.projects.form.roleLabel} className="w-full">
                <SelectValue>{(v: string) => copy.projects.role[v as ProjectLinkRole]}</SelectValue>
              </SelectTrigger>
              <SelectContent>
                {PROJECT_LINK_ROLES.map((r) => (
                  <SelectItem key={r} value={r}>
                    {copy.projects.role[r]}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </label>
          {adjRole === "domain" && (
            <label className="flex flex-col gap-1 text-xs text-muted-foreground">
              <span>{copy.projects.form.manualDomain}</span>
              <Input
                value={adjDomain}
                onChange={(e) => setAdjDomain(e.target.value)}
                placeholder={copy.projects.form.manualDomainPlaceholder}
                className="h-8 font-mono text-xs"
              />
            </label>
          )}
          {adjRole === "source-repo" && (
            <label className="flex flex-col gap-1 text-xs text-muted-foreground">
              <span>{copy.projects.form.subpathLabel}</span>
              <Input
                value={adjSubpath}
                onChange={(e) => setAdjSubpath(e.target.value)}
                placeholder={copy.projects.form.manualSubpathPlaceholder}
                className="h-8 font-mono text-xs"
              />
            </label>
          )}
          <label className="flex flex-col gap-1 text-xs text-muted-foreground sm:col-span-2">
            <span>{copy.projects.form.noteLabel}</span>
            <Input value={adjNote} onChange={(e) => setAdjNote(e.target.value)} className="h-8 text-xs" />
          </label>
        </div>
        <div className="flex justify-end gap-1.5">
          <Button type="button" variant="ghost" size="xs" disabled={mutating} onClick={() => setAdjustingLinkId(null)}>
            {copy.projects.form.cancelEdit}
          </Button>
          <Button type="button" size="xs" disabled={mutating} onClick={() => saveAdjust(link.id)}>
            {copy.projects.form.saveEdit}
          </Button>
        </div>
      </div>
    )
  }

  const renderConfirmedLink = (link: ProjectLink) => {
    const asset = assetsById[link.assetId]
    const target = linkTargetLabel(link, assetsById)
    const invalid = link.verification !== "valid"
    const meta = [
      copy.projects.role[link.role],
      asset ? asset.name : undefined,
      evidenceText(link),
      link.note,
    ]
      .filter(Boolean)
      .join(" · ")

    return (
      <div key={link.id}>
        <PrefRow
          warn={invalid}
          label={
            asset ? (
              <button
                type="button"
                onClick={() => {
                  const ui = useUIStore.getState()
                  if (ui.view === "memory") ui.traverseMemoryNode({ kind: "asset", id: asset.id })
                  else ui.selectAsset(asset.id)
                }}
                className="inline-flex max-w-full items-center gap-1 text-left outline-none hover:underline focus-visible:ring-2 focus-visible:ring-ring rounded-xs"
              >
                <span className="truncate">{target}</span>
                <ChevronRightIcon className="size-3.5 shrink-0 text-faint" aria-hidden />
              </button>
            ) : (
              target
            )
          }
          hint={
            <>
              <span>{meta}</span>
              {invalid && (
                <span className="mt-0.5 block text-warning">
                  {copy.projects.linkVerification[link.verification]}
                </span>
              )}
            </>
          }
        >
          <Button type="button" variant="ghost" size="xs" onClick={() => startAdjust(link)}>
            {copy.projects.adjustLink}
          </Button>
          <Button type="button" variant="ghost" size="xs" onClick={() => setUnlinkTarget(link)}>
            {copy.projects.unlink}
          </Button>
        </PrefRow>
        {renderAdjustPanel(link)}
      </div>
    )
  }

  const sep = <span className="text-faint" aria-hidden>·</span>

  const actions = (
    <>
      <Button variant="outline" size="sm" disabled={verifying} onClick={handleVerify}>
        {verifying && <Spinner data-icon="inline-start" aria-hidden />}
        {verifying ? copy.projects.verifying : copy.projects.verify}
      </Button>
      <DropdownMenu>
        <Tooltip>
          <TooltipTrigger
            render={
              <DropdownMenuTrigger
                render={<Button variant="ghost" size="icon-sm" aria-label={copy.common.more} data-detail-more />}
              />
            }
          >
            <EllipsisIcon />
          </TooltipTrigger>
          <TooltipContent>{copy.common.more}</TooltipContent>
        </Tooltip>
        <DropdownMenuContent align="end" className="w-auto min-w-44">
          <DropdownMenuGroup>
            <DropdownMenuItem onClick={() => setEditorOpen(true)}>
              <PencilIcon />
              {copy.projects.edit}
            </DropdownMenuItem>
          </DropdownMenuGroup>
          <DropdownMenuSeparator />
          <DropdownMenuGroup>
            <DropdownMenuItem variant="destructive" onClick={() => setConfirmDelete(true)}>
              <Trash2Icon />
              {copy.projects.delete}
            </DropdownMenuItem>
          </DropdownMenuGroup>
        </DropdownMenuContent>
      </DropdownMenu>
    </>
  )

  return (
    <>
      <DetailPage>
        <DetailTitle
          mark={<FolderGit2Icon className="size-5" aria-hidden />}
          name={project.name}
          nameControl={<ProjectName project={project} />}
          handle={project.id}
          titleRef={titleRef}
          actions={actions}
          status={
            <>
              <StateText tone={hasWarn ? "warning" : "success"} icon={hasWarn ? CONN_STATE.changed.icon : CONN_STATE.connected.icon}>
                {statusWord}
              </StateText>
              {sep}
              <span>{copy.projects.statusLine(confirmed.length, project.workspaces.length)}</span>
              {project.summary && (
                <>
                  {sep}
                  <span className="truncate">{project.summary}</span>
                </>
              )}
            </>
          }
        />

        {candidates.length > 0 && (
          <ListGroup id="project-candidates" title={copy.projects.groups.candidates} count={candidates.length}>
            {candidates.map((link) => {
              const target = linkTargetLabel(link, assetsById)
              const assetName = assetsById[link.assetId]?.name
              return (
                <div key={link.id}>
                  <PrefRow
                    warn
                    label={target}
                    hint={`${copy.projects.role[link.role]}${assetName ? ` · ${assetName}` : ""} · ${evidenceText(link)}`}
                  >
                    <Button
                      type="button"
                      size="xs"
                      onClick={() => updateLinkStatus(link.id, "confirmed", copy.projects.confirmedLink)}
                    >
                      {copy.projects.confirmLink}
                    </Button>
                    <Button type="button" variant="outline" size="xs" onClick={() => startAdjust(link)}>
                      {copy.projects.adjustLink}
                    </Button>
                    <Button
                      type="button"
                      variant="ghost"
                      size="xs"
                      onClick={() => updateLinkStatus(link.id, "ignored", copy.projects.ignoredLink)}
                    >
                      {copy.projects.ignoreLink}
                    </Button>
                  </PrefRow>
                  {renderAdjustPanel(link)}
                </div>
              )
            })}
          </ListGroup>
        )}

        <ListGroup
          id="project-dev"
          title={copy.projects.groups.dev}
          action={
            <Button variant="ghost" size="sm" onClick={() => setEditorOpen(true)}>
              <PencilIcon data-icon="inline-start" />
              {copy.detail.edit}
            </Button>
          }
        >
          {devLinks.map(renderConfirmedLink)}
          {project.workspaces.map((w) => (
            <div key={w.id}>
              <PrefRow
                warn={w.status !== "ok"}
                label={w.label || w.path}
                hint={copy.projects.workspaceMeta(
                  w.deviceLabel,
                  copy.env.long(w.envId),
                  copy.mode[w.mode],
                  w.remoteAccess.delegateOnly
                    ? copy.projects.workspaceRemoteState.delegateOnly
                    : w.remoteAccess.enabled
                      ? copy.projects.workspaceRemoteState.on
                      : copy.projects.workspaceRemoteState.off
                )}
              >
                <CopyValue value={w.path} label={w.label || w.path} className="max-w-72" />
                <Button type="button" variant="ghost" size="xs" onClick={() => setRemoveWsTarget(w)}>
                  {copy.projects.removeWorkspace}
                </Button>
              </PrefRow>
              {w.status !== "ok" && (
                <ProblemRow
                  title={copy.projects.workspaceStatus[w.status]}
                  reason={w.path}
                  action={copy.projects.verify}
                  busy={verifying}
                  onAction={handleVerify}
                />
              )}
            </div>
          ))}
          {devLinks.length === 0 && project.workspaces.length === 0 && (
            <p className="px-3.5 py-3 text-xs text-muted-foreground">{copy.projects.emptyDev}</p>
          )}
          <ListNote icon={<InfoIcon />}>{copy.projects.workspaceHonest}</ListNote>
        </ListGroup>

        <ListGroup id="project-deploy" title={copy.projects.groups.deploy}>
          {deployLinks.length > 0 ? (
            deployLinks.map(renderConfirmedLink)
          ) : (
            <p className="px-3.5 py-3 text-xs text-muted-foreground">{copy.projects.emptyDeploy}</p>
          )}
        </ListGroup>

        <ProjectRemoteSection project={project} />

        <ListGroup
          id="project-memory"
          title={copy.memory.projectSectionTitle}
          count={projectMemories.length}
          action={
            <div className="flex items-center gap-1">
              <Button type="button" variant="ghost" size="sm" onClick={() => setMemEditor({ open: true })}>
                <PlusIcon data-icon="inline-start" />
                {copy.memory.addButton}
              </Button>
              <Button
                type="button"
                variant="ghost"
                size="sm"
                onClick={() =>
                  useUIStore.getState().openMemoryLocalGraph({ kind: "project", id: project.id })
                }
              >
                {copy.memory.graph.viewLocalGraph}
                <ChevronRightIcon data-icon="inline-end" />
              </Button>
            </div>
          }
        >
          {projectMemories.length === 0 ? (
            <p className="px-3.5 py-3 text-xs text-muted-foreground">{copy.memory.emptyProject}</p>
          ) : (
            projectMemories.map((m) => {
              const who = m.caller ? invocationName(m.caller) : copy.memory.source[m.source]
              const warn = m.status === "possibly-stale" || m.status === "conflicted"
              const openDetail = () => {
                const ui = useUIStore.getState()
                if (ui.view === "memory") ui.traverseMemoryNode({ kind: "memory", id: m.id })
                else ui.openMemoryEntry(m.id)
              }
              return (
                <PrefRow
                  key={m.id}
                  warn={warn}
                  label={
                    <span className="flex flex-wrap items-baseline gap-x-1.5">
                      <button
                        type="button"
                        onClick={openDetail}
                        className="rounded-xs text-left outline-none hover:underline focus-visible:ring-2 focus-visible:ring-ring"
                      >
                        {m.title}
                      </button>
                      <span className="text-xs font-normal text-muted-foreground">
                        · {copy.memory.kind[m.kind]} · v{m.revision}
                      </span>
                    </span>
                  }
                  hint={`${m.content} · ${who} · ${m.writtenDate}`}
                >
                  <Button type="button" variant="ghost" size="xs" onClick={() => setMemEditor({ open: true, entry: m })}>
                    {copy.memory.editAction}
                  </Button>
                  <Button type="button" variant="ghost" size="xs" onClick={() => setMemRevisionsFor(m)}>
                    {copy.memory.revisionsAction}
                  </Button>
                </PrefRow>
              )
            })
          )}
        </ListGroup>

        <ListGroup
          id="project-tasks"
          title={copy.tasks.sectionRecent}
          count={projectTasks.length}
          action={
            <Button type="button" variant="ghost" size="sm" onClick={() => setTaskCreateOpen(true)}>
              <PlusIcon data-icon="inline-start" />
              {copy.tasks.actionNew}
            </Button>
          }
        >
          {projectTasks.length === 0 ? (
            <p className="px-3.5 py-3 text-xs text-muted-foreground">{copy.tasks.emptyProjectTasks}</p>
          ) : (
            projectTasks.map((t) => <TaskRow key={t.id} task={t} />)
          )}
        </ListGroup>

        {ignored.length > 0 && (
          <ListGroup id="project-ignored" title={copy.projects.groups.ignored} count={ignored.length}>
            <FoldRow label={copy.projects.groups.ignored} hint={copy.projects.ignoredHint(ignored.length)}>
              {ignored.map((link) => {
                const target = linkTargetLabel(link, assetsById)
                return (
                  <PrefRow
                    key={link.id}
                    label={target}
                    hint={`${copy.projects.role[link.role]} · ${evidenceText(link)}`}
                  >
                    <Button
                      type="button"
                      variant="outline"
                      size="xs"
                      onClick={() => updateLinkStatus(link.id, "candidate", copy.projects.restoreLink)}
                    >
                      {copy.projects.restoreLink}
                    </Button>
                  </PrefRow>
                )
              })}
            </FoldRow>
          </ListGroup>
        )}
      </DetailPage>

      {editorOpen && <ProjectEditorDialog project={project} onClose={() => setEditorOpen(false)} />}
      {memEditor.open && (
        <MemoryEditorDialog
          entry={memEditor.entry}
          defaultScope="project"
          defaultProjectId={project.id}
          onClose={() => setMemEditor({ open: false })}
        />
      )}
      {memRevisionsFor && (
        <MemoryRevisionsDialog entry={memRevisionsFor} onClose={() => setMemRevisionsFor(null)} />
      )}
      {taskCreateOpen && (
        <TaskHandoffDialog defaultProjectId={project.id} onClose={() => setTaskCreateOpen(false)} />
      )}

      <AlertDialog open={confirmDelete} onOpenChange={(o) => !mutating && setConfirmDelete(o)}>
        <AlertDialogContent size="sm">
          <AlertDialogHeader>
            <AlertDialogTitle>{copy.projects.deleteTitle(project.name)}</AlertDialogTitle>
            <AlertDialogDescription>{copy.projects.deleteDescription}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={mutating}>{copy.common.cancel}</AlertDialogCancel>
            <AlertDialogAction variant="destructive" disabled={mutating} onClick={handleDeleteProject}>
              {copy.projects.delete}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>

      <AlertDialog open={!!unlinkTarget} onOpenChange={(o) => !o && !mutating && setUnlinkTarget(null)}>
        <AlertDialogContent size="sm">
          <AlertDialogHeader>
            <AlertDialogTitle>
              {unlinkTarget ? copy.projects.unlinkTitle(linkTargetLabel(unlinkTarget, assetsById)) : ""}
            </AlertDialogTitle>
            <AlertDialogDescription>{copy.projects.unlinkDescription}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={mutating}>{copy.common.cancel}</AlertDialogCancel>
            <AlertDialogAction disabled={mutating} onClick={confirmUnlink}>
              {copy.projects.unlink}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>

      <AlertDialog open={!!removeWsTarget} onOpenChange={(o) => !o && !mutating && setRemoveWsTarget(null)}>
        <AlertDialogContent size="sm">
          <AlertDialogHeader>
            <AlertDialogTitle>
              {removeWsTarget ? copy.projects.removeWorkspaceTitle(removeWsTarget.label || removeWsTarget.path) : ""}
            </AlertDialogTitle>
            <AlertDialogDescription>{copy.projects.removeWorkspaceDescription}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={mutating}>{copy.common.cancel}</AlertDialogCancel>
            <AlertDialogAction disabled={mutating} onClick={confirmRemoveWorkspace}>
              {copy.projects.removeWorkspace}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  )
}
