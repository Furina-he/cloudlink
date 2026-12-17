import { FolderOpenIcon, InfoIcon, PlusIcon, RefreshCwIcon, Trash2Icon } from "lucide-react"
import { useMemo, useRef, useState } from "react"
import { useFieldArray, useForm, useWatch, type UseFormReturn } from "react-hook-form"
import { useShallow } from "zustand/react/shallow"

import type {
  EnvId,
  ProjectLinkInput,
  ProjectLinkRole,
  ProjectWorkspace,
} from "@/bindings"
import { ListGroup, ListNote, PrefRow } from "@/components/app/SettingsList"
import { Button } from "@/components/ui/button"
import { Field, FieldError, FieldLabel } from "@/components/ui/field"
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
  draftWorkspaceFromProjectWorkspace,
  evidenceText,
  linkDedupKey,
  PROJECT_LINK_ROLES,
} from "./linkHelpers"

import type { ProjectDraft } from "./projectForm"

const ALL_SCOPE = "__all__"

export function ProjectFormFields({
  projectId,
  form,
  autoFocusName = false,
  workspaceStates,
  onWorkspaceStates,
}: {
  projectId?: string
  form: UseFormReturn<ProjectDraft>
  autoFocusName?: boolean
  workspaceStates: Record<string, ProjectWorkspace>
  onWorkspaceStates: (list: ProjectWorkspace[]) => void
}) {
  const assetsById = useAssetStore((s) => s.byId)
  const assets = useAssetStore(useShallow((s) => s.ids.map((id) => s.byId[id])))
  const environments = useTargetStore((s) => s.environments)
  const availableEnvs = useMemo(() => environments.filter((e) => e.available), [environments])

  const { control, getValues, register, setValue, formState: { errors } } = form
  const workspaces = useFieldArray({ control, name: "workspaces", keyName: "key" })
  const links = useFieldArray({ control, name: "links", keyName: "key" })
  const draft = { links: links.fields, workspaces: workspaces.fields }
  const scanId = useRef(0)
  const [discovering, setDiscovering] = useState(false)
  const [discoverNotice, setDiscoverNotice] = useState<string | null>(null)
  const [editingIndex, setEditingIndex] = useState<number | null>(null)
  const controls = useForm({ defaultValues: {
    wsEnv: "windows" as EnvId, wsPath: "", manualAssetId: "", manualScopeId: ALL_SCOPE,
    manualRole: "runtime" as ProjectLinkRole, manualDomain: "", manualSubpath: "",
    editRole: "deployment" as ProjectLinkRole, editDomain: "", editSubpath: "", editNote: "",
  } })
  const [wsEnv, wsPath, manualAssetId, manualScopeId, manualRole, manualDomain, manualSubpath,
    editRole, editDomain, editSubpath, editNote] = useWatch({ control: controls.control,
    name: ["wsEnv", "wsPath", "manualAssetId", "manualScopeId", "manualRole", "manualDomain", "manualSubpath",
      "editRole", "editDomain", "editSubpath", "editNote"],
  })

  const selectedAsset = manualAssetId ? assetsById[manualAssetId] : undefined
  const scopeItems = useMemo(() => (selectedAsset ? authorizedScopeItems(selectedAsset) : []), [selectedAsset])

  const runDiscover = async () => {
    const requestId = ++scanId.current
    const snapshot = structuredClone(getValues())
    setDiscovering(true)
    setDiscoverNotice(null)
    try {
      const res = await useProjectStore.getState().discover({
        projectId, workspaces: snapshot.workspaces, links: snapshot.links,
      })
      if (requestId !== scanId.current) return
      const current = getValues()
      // The candidates belong to the scanned directories and links. Discard superseded scans.
      if (JSON.stringify(current.workspaces) !== JSON.stringify(snapshot.workspaces) ||
          JSON.stringify(current.links) !== JSON.stringify(snapshot.links)) return
      onWorkspaceStates(res.workspaces)
      if (res.workspaces.length) workspaces.replace(res.workspaces.map(draftWorkspaceFromProjectWorkspace))
      const existingKeys = new Set(current.links.map(linkDedupKey))
      const added = res.candidates.map(draftLinkFromProjectLink).filter((link) => !existingKeys.has(linkDedupKey(link)))
      if (added.length) links.append(added, { shouldFocus: false })
      if (!current.name.trim() && !snapshot.name.trim() && res.suggestedName) {
        setValue("name", res.suggestedName, { shouldDirty: true })
      }
      setDiscoverNotice(added.length > 0 ? copy.projects.form.discoverCount(added.length) : copy.projects.form.discoverEmpty)
    } catch (error) {
      if (requestId === scanId.current) toastError(error)
    } finally {
      if (requestId === scanId.current) setDiscovering(false)
    }
  }

  const addWorkspace = (rawPath: string) => {
    const path = rawPath.trim()
    if (!path) return
    const envId = controls.getValues("wsEnv")
    const already = getValues("workspaces").some((w) => w.envId === envId && w.path.toLowerCase() === path.toLowerCase())
    if (!already) workspaces.append({ envId, path }, { shouldFocus: false })
    controls.setValue("wsPath", "")
    void runDiscover()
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

  const setLinkStatus = (idx: number, status: ProjectLinkInput["status"]) => {
    links.update(idx, { ...getValues(`links.${idx}`), status })
  }

  const removeLink = (idx: number) => {
    setEditingIndex(null)
    links.remove(idx)
  }

  const startAdjust = (idx: number) => {
    const link = draft.links[idx]
    if (!link) return
    setEditingIndex(idx)
    controls.setValue("editRole", link.role)
    controls.setValue("editDomain", link.domain ?? "")
    controls.setValue("editSubpath", link.subpath ?? "")
    controls.setValue("editNote", link.note ?? "")
  }

  const saveAdjust = (idx: number) => {
    links.update(idx, {
      ...getValues(`links.${idx}`),
      role: editRole,
      domain: editDomain.trim() || undefined,
      subpath: editSubpath.trim() || undefined,
      note: editNote.trim() || undefined,
    })
    setEditingIndex(null)
  }

  const handleSelectAsset = (assetId: string) => {
    controls.setValue("manualAssetId", assetId)
    const asset = assetsById[assetId]
    const items = asset ? authorizedScopeItems(asset) : []
    const first = items[0]
    controls.setValue("manualScopeId", first ? first.id : ALL_SCOPE)
    controls.setValue("manualRole", asset ? defaultRoleForSelection(asset, first) : "runtime")
    controls.setValue("manualDomain", first?.kind === "zone" ? first.name : "")
    controls.setValue("manualSubpath", "")
  }

  const handleSelectScope = (scopeId: string) => {
    controls.setValue("manualScopeId", scopeId)
    if (!selectedAsset) return
    const item = scopeItems.find((s) => s.id === scopeId)
    controls.setValue("manualRole", defaultRoleForSelection(selectedAsset, item))
    if (item?.kind === "zone") controls.setValue("manualDomain", item.name)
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
    if (existingIdx >= 0) setLinkStatus(existingIdx, "confirmed")
    else links.append(nextLink, { shouldFocus: false })
    controls.setValue("manualDomain", "")
    controls.setValue("manualSubpath", "")
    void runDiscover()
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
            <Select value={editRole} onValueChange={(v) => controls.setValue("editRole", v as ProjectLinkRole)}>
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
                onChange={(e) => controls.setValue("editDomain", e.target.value)}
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
                onChange={(e) => controls.setValue("editSubpath", e.target.value)}
                placeholder={copy.projects.form.manualSubpathPlaceholder}
                className="h-8 font-mono text-xs"
              />
            </label>
          )}
          <label className="flex flex-col gap-1 text-xs text-muted-foreground sm:col-span-2">
            <span>{copy.projects.form.noteLabel}</span>
            <Input
              value={editNote}
              onChange={(e) => controls.setValue("editNote", e.target.value)}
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
        <Field className="gap-1.5">
          <FieldLabel htmlFor="project-name-input" className="text-[13px] font-medium">
            {copy.projects.form.name}
          </FieldLabel>
          <Input
            id="project-name-input"
            data-autofocus={autoFocusName || undefined}
            {...register("name")} aria-invalid={!!errors.name}
            placeholder={copy.projects.form.namePlaceholder}
            autoComplete="off"
          />
          <FieldError errors={[errors.name]} />
        </Field>
        <Field className="gap-1.5">
          <FieldLabel htmlFor="project-summary-input" className="flex items-center gap-1.5 text-[13px] font-medium">
            <span>{copy.projects.form.summary}</span>
            <span className="text-xs font-normal text-muted-foreground">{copy.common.optional}</span>
          </FieldLabel>
          <Input
            id="project-summary-input"
            {...register("summary")} aria-invalid={!!errors.summary}
            placeholder={copy.projects.form.summaryPlaceholder}
            autoComplete="off"
          />
          <FieldError errors={[errors.summary]} />
        </Field>
      </div>

      <ListGroup
        id="project-form-workspaces"
        title={copy.projects.form.workspaces}
        count={draft.workspaces.length}
        action={
          (draft.workspaces.length > 0 || draft.links.length > 0) && (
            <Button type="button" variant="ghost" size="xs" disabled={discovering} onClick={() => void runDiscover()}>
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
              key={ws.key}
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
                onClick={() => workspaces.remove(idx)}
              >
                <Trash2Icon className="size-3.5" />
              </Button>
            </PrefRow>
          )
        })}
        <div className="flex flex-col gap-2 px-3.5 py-3">
          <div className="flex flex-wrap items-center gap-2">
            {availableEnvs.length > 1 && (
              <Select value={wsEnv} onValueChange={(v) => controls.setValue("wsEnv", v as EnvId)}>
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
              onChange={(e) => controls.setValue("wsPath", e.target.value)}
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
              <div key={link.key}>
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
              <div key={link.key}>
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

              <Select value={manualRole} onValueChange={(v) => controls.setValue("manualRole", v as ProjectLinkRole)}>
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
                  onChange={(e) => controls.setValue("manualDomain", e.target.value)}
                  placeholder={copy.projects.form.manualDomainPlaceholder}
                  className="h-8 font-mono text-xs"
                />
              )}

              {manualRole === "source-repo" && (
                <Input
                  aria-label={copy.projects.form.manualSubpath}
                  value={manualSubpath}
                  onChange={(e) => controls.setValue("manualSubpath", e.target.value)}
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
