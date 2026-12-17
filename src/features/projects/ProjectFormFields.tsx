import { FolderOpenIcon, InfoIcon, PlusIcon, RefreshCwIcon, Trash2Icon } from "lucide-react"
import { useMemo, useState } from "react"
import { useShallow } from "zustand/react/shallow"

import type {
  EnvId,
  ProjectLinkInput,
  ProjectLinkRole,
  ProjectWorkspace,
  ProjectWorkspaceInput,
} from "@/bindings"
import { ListGroup, ListNote, PrefRow } from "@/components/app/SettingsList"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { Spinner } from "@/components/ui/spinner"
import { toastError } from "@/features/servers/actions"
import { copy } from "@/lib/copy"
import { ipc } from "@/lib/ipc"
import { useAssetStore } from "@/stores/assets"
import { linkTargetLabel, useProjectStore } from "@/stores/projects"
import { useTargetStore } from "@/stores/targets"
import {
  authorizedScopeItems,
  defaultRoleForSelection,
  draftLinkFromProjectLink,
  evidenceText,
  linkDedupKey,
  PROJECT_LINK_ROLES,
} from "./linkHelpers"

export interface ProjectDraft {
  name: string
  summary: string
  workspaces: ProjectWorkspaceInput[]
  links: ProjectLinkInput[]
}

const ALL_SCOPE = "__all__"

export function ProjectFormFields({
  projectId,
  draft,
  onChange,
  autoFocusName = false,
  workspaceStates,
  onWorkspaceStates,
}: {
  projectId?: string
  draft: ProjectDraft
  onChange: (next: ProjectDraft) => void
  autoFocusName?: boolean
  workspaceStates: Record<string, ProjectWorkspace>
  onWorkspaceStates: (list: ProjectWorkspace[]) => void
}) {
  const assetsById = useAssetStore((s) => s.byId)
  const assets = useAssetStore(useShallow((s) => s.ids.map((id) => s.byId[id])))
  const environments = useTargetStore((s) => s.environments)
  const availableEnvs = useMemo(() => environments.filter((e) => e.available), [environments])

  const [wsEnv, setWsEnv] = useState<EnvId>("windows")
  const [wsPath, setWsPath] = useState("")
  const [discovering, setDiscovering] = useState(false)
  const [discoverNotice, setDiscoverNotice] = useState<string | null>(null)

  const [manualAssetId, setManualAssetId] = useState<string>("")
  const [manualScopeId, setManualScopeId] = useState<string>(ALL_SCOPE)
  const [manualRole, setManualRole] = useState<ProjectLinkRole>("runtime")
  const [manualDomain, setManualDomain] = useState("")
  const [manualSubpath, setManualSubpath] = useState("")

  const [editingIndex, setEditingIndex] = useState<number | null>(null)
  const [editRole, setEditRole] = useState<ProjectLinkRole>("deployment")
  const [editDomain, setEditDomain] = useState("")
  const [editSubpath, setEditSubpath] = useState("")
  const [editNote, setEditNote] = useState("")

  const selectedAsset = manualAssetId ? assetsById[manualAssetId] : undefined
  const scopeItems = useMemo(() => (selectedAsset ? authorizedScopeItems(selectedAsset) : []), [selectedAsset])

  const runDiscover = async (nextDraft: ProjectDraft) => {
    setDiscovering(true)
    setDiscoverNotice(null)
    try {
      const res = await useProjectStore.getState().discover({
        projectId,
        workspaces: nextDraft.workspaces,
        links: nextDraft.links,
      })
      onWorkspaceStates(res.workspaces)
      const mergedWorkspaces = res.workspaces.map((w) => ({
        id: w.id,
        envId: w.envId,
        path: w.path,
        label: w.label,
      }))
      const existingKeys = new Set(nextDraft.links.map(linkDedupKey))
      const added = res.candidates
        .map(draftLinkFromProjectLink)
        .filter((c) => !existingKeys.has(linkDedupKey(c)))
      const suggested = !nextDraft.name.trim() && res.suggestedName ? res.suggestedName : nextDraft.name
      onChange({
        ...nextDraft,
        name: suggested,
        workspaces: mergedWorkspaces.length ? mergedWorkspaces : nextDraft.workspaces,
        links: [...nextDraft.links, ...added],
      })
      setDiscoverNotice(added.length > 0 ? copy.projects.form.discoverCount(added.length) : copy.projects.form.discoverEmpty)
    } catch (e) {
      toastError(e)
    } finally {
      setDiscovering(false)
    }
  }

  const addWorkspace = (rawPath: string) => {
    const trimmed = rawPath.trim()
    if (!trimmed) return
    const already = draft.workspaces.some(
      (w) => w.envId === wsEnv && w.path.toLowerCase() === trimmed.toLowerCase()
    )
    const nextWorkspaces = already ? draft.workspaces : [...draft.workspaces, { envId: wsEnv, path: trimmed }]
    const nextDraft: ProjectDraft = { ...draft, workspaces: nextWorkspaces }
    setWsPath("")
    onChange(nextDraft)
    void runDiscover(nextDraft)
  }

  const pickDirectory = async () => {
    try {
      const picked = await ipc.pickDirectory()
      if (typeof picked === "string" && picked.trim()) {
        addWorkspace(picked)
      }
    } catch (e) {
      toastError(e)
    }
  }

  const removeWorkspace = (idx: number) => {
    onChange({ ...draft, workspaces: draft.workspaces.filter((_, i) => i !== idx) })
  }

  const setLinkStatus = (idx: number, status: ProjectLinkInput["status"]) => {
    onChange({
      ...draft,
      links: draft.links.map((l, i) => (i === idx ? { ...l, status } : l)),
    })
  }

  const removeLink = (idx: number) => {
    if (editingIndex === idx) setEditingIndex(null)
    onChange({ ...draft, links: draft.links.filter((_, i) => i !== idx) })
  }

  const startAdjust = (idx: number) => {
    const link = draft.links[idx]
    if (!link) return
    setEditingIndex(idx)
    setEditRole(link.role)
    setEditDomain(link.domain ?? "")
    setEditSubpath(link.subpath ?? "")
    setEditNote(link.note ?? "")
  }

  const saveAdjust = (idx: number) => {
    onChange({
      ...draft,
      links: draft.links.map((l, i) =>
        i === idx
          ? {
              ...l,
              role: editRole,
              domain: editDomain.trim() || undefined,
              subpath: editSubpath.trim() || undefined,
              note: editNote.trim() || undefined,
            }
          : l
      ),
    })
    setEditingIndex(null)
  }

  const handleSelectAsset = (assetId: string) => {
    setManualAssetId(assetId)
    const asset = assetsById[assetId]
    const items = asset ? authorizedScopeItems(asset) : []
    const first = items[0]
    setManualScopeId(first ? first.id : ALL_SCOPE)
    setManualRole(asset ? defaultRoleForSelection(asset, first) : "runtime")
    setManualDomain(first?.kind === "zone" ? first.name : "")
    setManualSubpath("")
  }

  const handleSelectScope = (scopeId: string) => {
    setManualScopeId(scopeId)
    if (!selectedAsset) return
    const item = scopeItems.find((s) => s.id === scopeId)
    setManualRole(defaultRoleForSelection(selectedAsset, item))
    if (item?.kind === "zone") setManualDomain(item.name)
  }

  const addManualLink = () => {
    if (!selectedAsset) return
    const scopeItem = manualScopeId !== ALL_SCOPE ? scopeItems.find((s) => s.id === manualScopeId) : undefined
    const nextLink: ProjectLinkInput = {
      assetId: selectedAsset.id,
      scopeItemId: scopeItem?.id,
      scopeItemName: scopeItem?.name,
      scopeItemKind: scopeItem?.kind,
      domain: manualRole === "domain" ? manualDomain.trim() || (scopeItem?.kind === "zone" ? scopeItem.name : undefined) : undefined,
      subpath: manualRole === "source-repo" ? manualSubpath.trim() || undefined : undefined,
      role: manualRole,
      source: "manual",
      evidence: { id: "manual" },
      status: "confirmed",
    }
    const key = linkDedupKey(nextLink)
    const existingIdx = draft.links.findIndex((l) => linkDedupKey(l) === key)
    const nextLinks =
      existingIdx >= 0
        ? draft.links.map((l, i) => (i === existingIdx ? { ...l, status: "confirmed" as const } : l))
        : [...draft.links, nextLink]
    const nextDraft: ProjectDraft = { ...draft, links: nextLinks }
    onChange(nextDraft)
    setManualDomain("")
    setManualSubpath("")
    void runDiscover(nextDraft)
  }

  const candidates = draft.links
    .map((link, index) => ({ link, index }))
    .filter(({ link }) => link.status === "candidate")
  const confirmed = draft.links
    .map((link, index) => ({ link, index }))
    .filter(({ link }) => link.status === "confirmed")

  const renderInlineAdjust = (idx: number) => {
    if (editingIndex !== idx) return null
    return (
      <div className="flex flex-col gap-2.5 border-t border-line-2 bg-card-2 px-3.5 py-3">
        <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
          <label className="flex flex-col gap-1 text-xs text-muted-foreground">
            <span>{copy.projects.form.roleLabel}</span>
            <Select value={editRole} onValueChange={(v) => setEditRole(v as ProjectLinkRole)}>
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
          {editRole === "domain" && (
            <label className="flex flex-col gap-1 text-xs text-muted-foreground">
              <span>{copy.projects.form.manualDomain}</span>
              <Input
                value={editDomain}
                onChange={(e) => setEditDomain(e.target.value)}
                placeholder={copy.projects.form.manualDomainPlaceholder}
                className="h-8 font-mono text-xs"
              />
            </label>
          )}
          {editRole === "source-repo" && (
            <label className="flex flex-col gap-1 text-xs text-muted-foreground">
              <span>{copy.projects.form.subpathLabel}</span>
              <Input
                value={editSubpath}
                onChange={(e) => setEditSubpath(e.target.value)}
                placeholder={copy.projects.form.manualSubpathPlaceholder}
                className="h-8 font-mono text-xs"
              />
            </label>
          )}
          <label className="flex flex-col gap-1 text-xs text-muted-foreground sm:col-span-2">
            <span>{copy.projects.form.noteLabel}</span>
            <Input
              value={editNote}
              onChange={(e) => setEditNote(e.target.value)}
              className="h-8 text-xs"
            />
          </label>
        </div>
        <div className="flex justify-end gap-1.5">
          <Button type="button" variant="ghost" size="xs" onClick={() => setEditingIndex(null)}>
            {copy.projects.form.cancelEdit}
          </Button>
          <Button type="button" size="xs" onClick={() => saveAdjust(idx)}>
            {copy.projects.form.saveEdit}
          </Button>
        </div>
      </div>
    )
  }

  return (
    <div className="flex flex-col gap-4">
      <div className="flex flex-col gap-3">
        <div className="flex flex-col gap-1.5">
          <label htmlFor="project-name-input" className="text-[13px] font-medium">
            {copy.projects.form.name}
          </label>
          <Input
            id="project-name-input"
            data-autofocus={autoFocusName || undefined}
            value={draft.name}
            onChange={(e) => onChange({ ...draft, name: e.target.value })}
            placeholder={copy.projects.form.namePlaceholder}
            autoComplete="off"
          />
        </div>
        <div className="flex flex-col gap-1.5">
          <label htmlFor="project-summary-input" className="flex items-center gap-1.5 text-[13px] font-medium">
            <span>{copy.projects.form.summary}</span>
            <span className="text-xs font-normal text-muted-foreground">{copy.common.optional}</span>
          </label>
          <Input
            id="project-summary-input"
            value={draft.summary}
            onChange={(e) => onChange({ ...draft, summary: e.target.value })}
            placeholder={copy.projects.form.summaryPlaceholder}
            autoComplete="off"
          />
        </div>
      </div>

      <ListGroup
        id="project-form-workspaces"
        title={copy.projects.form.workspaces}
        count={draft.workspaces.length}
        action={
          (draft.workspaces.length > 0 || draft.links.length > 0) && (
            <Button type="button" variant="ghost" size="xs" disabled={discovering} onClick={() => void runDiscover(draft)}>
              {discovering ? <Spinner data-icon="inline-start" aria-hidden /> : <RefreshCwIcon data-icon="inline-start" />}
              {discovering ? copy.projects.form.discovering : copy.projects.form.discoverNow}
            </Button>
          )
        }
      >
        {draft.workspaces.map((ws, idx) => {
          const inspected = workspaceStates[`${ws.envId}|${ws.path.toLowerCase()}`]
          const warn = inspected && inspected.status !== "ok"
          return (
            <PrefRow
              key={`${ws.envId}:${ws.path}:${idx}`}
              warn={warn}
              label={ws.label || ws.path}
              hint={
                <span className="flex flex-wrap items-center gap-x-1.5">
                  <span>{copy.env.short(ws.envId)}</span>
                  <span aria-hidden className="text-faint">·</span>
                  <span className="font-mono break-all">{ws.path}</span>
                  {warn && (
                    <>
                      <span aria-hidden className="text-faint">·</span>
                      <span className="text-warning">{copy.projects.workspaceStatus[inspected.status]}</span>
                    </>
                  )}
                </span>
              }
            >
              <Button
                type="button"
                variant="ghost"
                size="icon-xs"
                aria-label={copy.common.remove(ws.label || ws.path)}
                onClick={() => removeWorkspace(idx)}
              >
                <Trash2Icon className="size-3.5" />
              </Button>
            </PrefRow>
          )
        })}
        <div className="flex flex-col gap-2 px-3.5 py-3">
          <div className="flex flex-wrap items-center gap-2">
            {availableEnvs.length > 1 && (
              <Select value={wsEnv} onValueChange={(v) => setWsEnv(v as EnvId)}>
                <SelectTrigger size="sm" aria-label={copy.projects.form.workspaceEnv} className="w-28 shrink-0">
                  <SelectValue>{(v: string) => copy.env.short(v as EnvId)}</SelectValue>
                </SelectTrigger>
                <SelectContent>
                  {availableEnvs.map((env) => (
                    <SelectItem key={env.id} value={env.id}>
                      {copy.env.long(env.id)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            )}
            <Input
              aria-label={copy.projects.form.workspaces}
              value={wsPath}
              onChange={(e) => setWsPath(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  e.preventDefault()
                  addWorkspace(wsPath)
                }
              }}
              placeholder={copy.projects.form.workspacePathPlaceholder}
              className="min-w-44 flex-1 font-mono text-xs"
            />
            <Button type="button" variant="outline" size="sm" onClick={() => void pickDirectory()}>
              <FolderOpenIcon data-icon="inline-start" />
              {copy.projects.form.pickDir}
            </Button>
            <Button type="button" variant="secondary" size="sm" disabled={!wsPath.trim() || discovering} onClick={() => addWorkspace(wsPath)}>
              {discovering && <Spinner data-icon="inline-start" aria-hidden />}
              {copy.projects.form.addAndDiscover}
            </Button>
          </div>
          <p className="text-xs text-muted-foreground">{discoverNotice ?? copy.projects.form.workspacesHint}</p>
        </div>
        <ListNote icon={<InfoIcon />}>{copy.projects.workspaceHonest}</ListNote>
      </ListGroup>

      {candidates.length > 0 && (
        <ListGroup id="project-form-candidates" title={copy.projects.form.candidatesTitle} count={candidates.length}>
          {candidates.map(({ link, index }) => {
            const target = linkTargetLabel(
              { ...link, id: link.id ?? String(index), verification: "valid", createdAt: "", updatedAt: "" },
              assetsById
            )
            const assetName = assetsById[link.assetId]?.name
            return (
              <div key={`${linkDedupKey(link)}:${index}`}>
                <PrefRow
                  warn
                  label={target}
                  hint={`${copy.projects.role[link.role]}${assetName ? ` · ${assetName}` : ""} · ${evidenceText(link)}`}
                >
                  <Button type="button" size="xs" onClick={() => setLinkStatus(index, "confirmed")}>
                    {copy.projects.confirmLink}
                  </Button>
                  <Button type="button" variant="outline" size="xs" onClick={() => startAdjust(index)}>
                    {copy.projects.adjustLink}
                  </Button>
                  <Button type="button" variant="ghost" size="xs" onClick={() => setLinkStatus(index, "ignored")}>
                    {copy.projects.ignoreLink}
                  </Button>
                </PrefRow>
                {renderInlineAdjust(index)}
              </div>
            )
          })}
          <ListNote icon={<InfoIcon />}>{copy.projects.form.candidatesHint}</ListNote>
        </ListGroup>
      )}

      {confirmed.length > 0 && (
        <ListGroup id="project-form-confirmed" title={copy.projects.form.confirmedTitle} count={confirmed.length}>
          {confirmed.map(({ link, index }) => {
            const target = linkTargetLabel(
              { ...link, id: link.id ?? String(index), verification: "valid", createdAt: "", updatedAt: "" },
              assetsById
            )
            const assetName = assetsById[link.assetId]?.name
            return (
              <div key={`${linkDedupKey(link)}:${index}`}>
                <PrefRow
                  label={target}
                  hint={`${copy.projects.role[link.role]}${assetName ? ` · ${assetName}` : ""} · ${evidenceText(link)}${link.note ? ` · ${link.note}` : ""}`}
                >
                  <Button type="button" variant="outline" size="xs" onClick={() => startAdjust(index)}>
                    {copy.projects.adjustLink}
                  </Button>
                  <Button type="button" variant="ghost" size="xs" onClick={() => removeLink(index)}>
                    {copy.projects.unlink}
                  </Button>
                </PrefRow>
                {renderInlineAdjust(index)}
              </div>
            )
          })}
        </ListGroup>
      )}

      <ListGroup id="project-form-manual" title={copy.projects.form.manualTitle}>
        {assets.length === 0 ? (
          <p className="px-3.5 py-3 text-xs text-muted-foreground">{copy.projects.form.noAssetsYet}</p>
        ) : (
          <div className="flex flex-col gap-2.5 px-3.5 py-3">
            <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
              <Select value={manualAssetId} onValueChange={(v) => v && handleSelectAsset(v)}>
                <SelectTrigger size="sm" aria-label={copy.projects.form.manualAsset} className="w-full">
                  <SelectValue placeholder={copy.projects.form.manualAssetPlaceholder}>
                    {(v: string) => (v && assetsById[v] ? assetsById[v].name : copy.projects.form.manualAssetPlaceholder)}
                  </SelectValue>
                </SelectTrigger>
                <SelectContent>
                  {assets.map((a) => (
                    <SelectItem key={a.id} value={a.id}>
                      {a.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>

              <Select value={manualRole} onValueChange={(v) => setManualRole(v as ProjectLinkRole)}>
                <SelectTrigger size="sm" aria-label={copy.projects.form.manualRole} className="w-full">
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

              {selectedAsset?.type === "cli" && scopeItems.length > 0 && (
                <Select value={manualScopeId} onValueChange={(v) => v && handleSelectScope(v)}>
                  <SelectTrigger size="sm" aria-label={copy.projects.form.manualScope} className="w-full">
                    <SelectValue>
                      {(v: string) =>
                        v === ALL_SCOPE
                          ? copy.projects.form.manualScopeAll
                          : (scopeItems.find((s) => s.id === v)?.name ?? copy.projects.form.manualScopeAll)
                      }
                    </SelectValue>
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value={ALL_SCOPE}>{copy.projects.form.manualScopeAll}</SelectItem>
                    {scopeItems.map((item) => (
                      <SelectItem key={item.id} value={item.id}>
                        {item.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              )}

              {manualRole === "domain" && (
                <Input
                  aria-label={copy.projects.form.manualDomain}
                  value={manualDomain}
                  onChange={(e) => setManualDomain(e.target.value)}
                  placeholder={copy.projects.form.manualDomainPlaceholder}
                  className="h-8 font-mono text-xs"
                />
              )}

              {manualRole === "source-repo" && (
                <Input
                  aria-label={copy.projects.form.manualSubpath}
                  value={manualSubpath}
                  onChange={(e) => setManualSubpath(e.target.value)}
                  placeholder={copy.projects.form.manualSubpathPlaceholder}
                  className="h-8 font-mono text-xs"
                />
              )}
            </div>
            <div className="flex justify-end">
              <Button type="button" variant="secondary" size="xs" disabled={!selectedAsset} onClick={addManualLink}>
                <PlusIcon data-icon="inline-start" />
                {copy.projects.form.manualAdd}
              </Button>
            </div>
          </div>
        )}
      </ListGroup>
    </div>
  )
}
