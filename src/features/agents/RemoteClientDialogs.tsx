import { useMemo, useState } from "react"

import type {
  CreateRemoteClientResult,
  RemoteAssetGrant,
  RemoteAuthMethod,
  RemoteClient,
  RemoteClientPreset,
  RemoteProjectGrant,
  RemoteReturnScope,
} from "@/bindings"
import { CopyValue, ListGroup, PrefRow } from "@/components/app/SettingsList"
import { Button } from "@/components/ui/button"
import { Checkbox } from "@/components/ui/checkbox"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { Input } from "@/components/ui/input"
import { ScrollArea } from "@/components/ui/scroll-area"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { Spinner } from "@/components/ui/spinner"
import { toast } from "@/components/ui/toast"
import { toastError } from "@/features/servers/actions"
import { copy } from "@/lib/copy"
import { useAssetStore } from "@/stores/assets"
import { useProjectStore } from "@/stores/projects"
import { isClientGrantsExpanding, useRemoteStore } from "@/stores/remote"

const PRESETS: RemoteClientPreset[] = ["claude", "chatgpt", "gemini", "cursor", "codex", "orca", "custom"]
const AUTH_METHODS: RemoteAuthMethod[] = ["oauth-pkce", "bearer"]
const RETURN_SCOPES: RemoteReturnScope[] = ["full", "summary-only"]

export function NewDirectUrlDialog({ onClose }: { onClose: () => void }) {
  const [name, setName] = useState("")
  const [saving, setSaving] = useState(false)

  const submit = async () => {
    const trimmed = name.trim()
    if (!trimmed) return
    setSaving(true)
    try {
      const created = await useRemoteStore.getState().createDirectUrl({ name: trimmed })
      toast.add({ title: copy.remote.directUrlAddToast(created.name), type: "success" })
      onClose()
    } catch (e) {
      toastError(e)
    } finally {
      setSaving(false)
    }
  }

  return (
    <Dialog open onOpenChange={(o) => !o && !saving && onClose()}>
      <DialogContent variant="editor" closeLabel={copy.common.close} className="sm:max-w-[440px]">
        <form
          onSubmit={(e) => {
            e.preventDefault()
            void submit()
          }}
        >
          <DialogHeader className="border-b border-line-2 px-5 py-4">
            <DialogTitle className="text-sm font-semibold">{copy.remote.directUrlAddTitle}</DialogTitle>
            <DialogDescription className="text-xs text-muted-foreground">
              {copy.remote.directUrlAddDescription}
            </DialogDescription>
          </DialogHeader>
          <div className="flex flex-col gap-3 px-5 py-4">
            <label className="flex flex-col gap-1.5 text-[13px] font-medium">
              <span>{copy.remote.directUrlAddName}</span>
              <Input
                value={name}
                onChange={(e) => setName(e.target.value)}
                placeholder={copy.remote.directUrlAddPlaceholder}
                maxLength={80}
                autoFocus
                className="h-8 text-[13px]"
              />
            </label>
          </div>
          <DialogFooter className="mx-0 mb-0 rounded-b-dialog border-t border-line-2 bg-card px-5 py-3">
            <Button type="button" variant="ghost" size="sm" disabled={saving} onClick={onClose}>
              {copy.common.cancel}
            </Button>
            <Button type="submit" size="sm" disabled={saving || !name.trim()}>
              {saving && <Spinner data-icon="inline-start" aria-hidden />}
              {copy.remote.directUrlAddSubmit}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}

export function NewRemoteClientDialog({ onClose }: { onClose: () => void }) {
  const [name, setName] = useState("")
  const [preset, setPreset] = useState<RemoteClientPreset>("claude")
  const [authMethod, setAuthMethod] = useState<RemoteAuthMethod>("oauth-pkce")
  const [saving, setSaving] = useState(false)
  const [created, setCreated] = useState<CreateRemoteClientResult | null>(null)

  const submit = async () => {
    const trimmed = name.trim()
    if (!trimmed) return
    setSaving(true)
    try {
      const res = await useRemoteStore.getState().createClient({ name: trimmed, preset, authMethod })
      setCreated(res)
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
          <DialogTitle className="text-sm font-semibold">{copy.remote.newClientTitle}</DialogTitle>
          <DialogDescription className="text-xs text-muted-foreground">
            {copy.remote.newClientDescription}
          </DialogDescription>
        </DialogHeader>
        <ScrollArea layout="flex" className="min-h-0 flex-1">
          <div className="flex flex-col gap-3.5 px-5 py-4">
            {!created ? (
              <>
                <label className="flex flex-col gap-1.5 text-[13px] font-medium">
                  <span>{copy.remote.newClientName}</span>
                  <Input
                    value={name}
                    onChange={(e) => setName(e.target.value)}
                    placeholder={copy.remote.newClientNamePlaceholder}
                    autoFocus
                    className="h-8 text-[13px]"
                  />
                </label>
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                  <label className="flex flex-col gap-1.5 text-[13px] font-medium">
                    <span>{copy.remote.newClientPreset}</span>
                    <Select
                      value={preset}
                      onValueChange={(v) => {
                        const next = v as RemoteClientPreset
                        setPreset(next)
                        if (next === "orca") setAuthMethod("bearer")
                      }}
                    >
                      <SelectTrigger size="sm" aria-label={copy.remote.newClientPreset} className="w-full">
                        <SelectValue>{(v: string) => copy.remote.preset[v as RemoteClientPreset]}</SelectValue>
                      </SelectTrigger>
                      <SelectContent>
                        {PRESETS.map((p) => (
                          <SelectItem key={p} value={p}>
                            {copy.remote.preset[p]}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </label>
                  <label className="flex flex-col gap-1.5 text-[13px] font-medium">
                    <span>{copy.remote.newClientAuth}</span>
                    <Select value={authMethod} onValueChange={(v) => setAuthMethod(v as RemoteAuthMethod)}>
                      <SelectTrigger size="sm" aria-label={copy.remote.newClientAuth} className="w-full">
                        <SelectValue>{(v: string) => copy.remote.authMethod[v as RemoteAuthMethod]}</SelectValue>
                      </SelectTrigger>
                      <SelectContent>
                        {AUTH_METHODS.map((m) => (
                          <SelectItem key={m} value={m}>
                            {copy.remote.authMethod[m]}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </label>
                </div>
              </>
            ) : (
              <ListGroup id="new-client-secret" title={copy.remote.newClientSecretTitle}>
                {created.mcpUrl && (
                  <PrefRow label={copy.remote.newClientMcpUrlLabel}>
                    <CopyValue value={created.mcpUrl} label={copy.remote.newClientMcpUrlLabel} className="max-w-72" />
                  </PrefRow>
                )}
                {created.bearerToken && (
                  <PrefRow label={copy.remote.newClientBearerLabel}>
                    <CopyValue
                      value={created.bearerToken}
                      label={copy.remote.newClientBearerLabel}
                      className="max-w-72"
                    />
                  </PrefRow>
                )}
                {created.pairingCode && (
                  <PrefRow label={copy.remote.newClientPairingLabel}>
                    <CopyValue
                      value={created.pairingCode}
                      label={copy.remote.newClientPairingLabel}
                      className="max-w-72"
                    />
                  </PrefRow>
                )}
                <p className="px-3.5 py-2.5 text-xs leading-relaxed text-muted-foreground">
                  {copy.remote.newClientOrcaHint}
                </p>
              </ListGroup>
            )}
          </div>
        </ScrollArea>
        <DialogFooter className="mx-0 mb-0 rounded-b-dialog border-t border-line-2 bg-card px-5 py-3">
          {!created ? (
            <>
              <Button type="button" variant="ghost" size="sm" disabled={saving} onClick={onClose}>
                {copy.common.cancel}
              </Button>
              <Button type="button" size="sm" disabled={saving || !name.trim()} onClick={() => void submit()}>
                {saving && <Spinner data-icon="inline-start" aria-hidden />}
                {copy.remote.newClientCreate}
              </Button>
            </>
          ) : (
            <Button type="button" size="sm" onClick={onClose}>
              {copy.common.done}
            </Button>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

function emptyAssetGrant(assetId: string): RemoteAssetGrant {
  return {
    assetId,
    allowRead: false,
    allowQuery: false,
    allowChange: false,
    allowDangerous: false,
    includeFutureScope: false,
    returnScope: "full",
  }
}

function emptyProjectGrant(projectId: string): RemoteProjectGrant {
  return {
    projectId,
    allowMetadata: false,
    allowMemory: false,
    allowHandoff: false,
    allowWsRead: false,
    allowWsEdit: false,
    allowWsExec: false,
    allowDelegate: false,
    delegateOnly: false,
    returnScope: "full",
  }
}

export function RemoteClientGrantsDialog({ client, onClose }: { client: RemoteClient; onClose: () => void }) {
  const assetIds = useAssetStore((s) => s.ids)
  const assetsById = useAssetStore((s) => s.byId)
  const projectIds = useProjectStore((s) => s.ids)
  const projectsById = useProjectStore((s) => s.byId)

  const assets = useMemo(() => assetIds.map((id) => assetsById[id]).filter(Boolean), [assetIds, assetsById])
  const projects = useMemo(() => projectIds.map((id) => projectsById[id]).filter(Boolean), [projectIds, projectsById])

  const [assetMap, setAssetMap] = useState<Record<string, RemoteAssetGrant>>(() => {
    const out: Record<string, RemoteAssetGrant> = {}
    for (const a of assets) {
      out[a.id] = structuredClone(client.assetGrants.find((g) => g.assetId === a.id) ?? emptyAssetGrant(a.id))
    }
    return out
  })
  const [projectMap, setProjectMap] = useState<Record<string, RemoteProjectGrant>>(() => {
    const out: Record<string, RemoteProjectGrant> = {}
    for (const p of projects) {
      out[p.id] = structuredClone(client.projectGrants.find((g) => g.projectId === p.id) ?? emptyProjectGrant(p.id))
    }
    return out
  })
  const [confirmed, setConfirmed] = useState(false)
  const [saving, setSaving] = useState(false)

  const nextAssets = useMemo(() => Object.values(assetMap), [assetMap])
  const nextProjects = useMemo(() => Object.values(projectMap), [projectMap])
  const expanding = useMemo(
    () => isClientGrantsExpanding(client, nextAssets, nextProjects),
    [client, nextAssets, nextProjects]
  )

  const patchAsset = (assetId: string, patch: Partial<RemoteAssetGrant>) => {
    setConfirmed(false)
    setAssetMap((prev) => ({
      ...prev,
      [assetId]: { ...(prev[assetId] ?? emptyAssetGrant(assetId)), ...patch },
    }))
  }

  const patchProject = (projectId: string, patch: Partial<RemoteProjectGrant>) => {
    setConfirmed(false)
    setProjectMap((prev) => {
      const merged = { ...(prev[projectId] ?? emptyProjectGrant(projectId)), ...patch }
      if (merged.delegateOnly) {
        merged.allowWsRead = false
        merged.allowWsEdit = false
        merged.allowWsExec = false
      }
      return { ...prev, [projectId]: merged }
    })
  }

  const save = async () => {
    if (expanding && !confirmed) return
    setSaving(true)
    try {
      await useRemoteStore.getState().updateClientGrants({
        clientId: client.id,
        expectedRevision: client.revision,
        assetGrants: nextAssets,
        projectGrants: nextProjects,
        confirmedScopeExpansion: expanding ? confirmed : false,
      })
      toast.add({ title: copy.remote.grantsSavedToast(client.name), type: "success" })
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
          <DialogTitle className="text-sm font-semibold">{copy.remote.grantsTitle(client.name)}</DialogTitle>
          <DialogDescription className="text-xs text-muted-foreground">
            {copy.remote.grantsDescription}
          </DialogDescription>
        </DialogHeader>
        <ScrollArea layout="flex" className="min-h-0 flex-1">
          <div className="flex flex-col gap-4 px-5 py-4">
            <ListGroup id="client-asset-grants" title={copy.remote.grantsAssetsGroup} count={assets.length}>
              {assets.length === 0 ? (
                <p className="px-3.5 py-3 text-xs text-muted-foreground">{copy.servers.noServers}</p>
              ) : (
                assets.map((asset) => {
                  const g = assetMap[asset.id] ?? emptyAssetGrant(asset.id)
                  const isAutoCloud =
                    asset.type === "cli" &&
                    ((asset.cliProvider === "github" && asset.github?.mode === "auto") ||
                      (asset.cliProvider !== "github" && asset.cloudScope?.mode === "auto"))
                  return (
                    <div key={asset.id} className="flex flex-col gap-2 px-3.5 py-3">
                      <div className="flex items-center justify-between gap-2">
                        <span className="text-[13px] font-medium">
                          {asset.name}{" "}
                          <span className="text-xs font-normal text-muted-foreground">
                            · {copy.mode[asset.agent.mode]}
                          </span>
                        </span>
                        <Select
                          value={g.returnScope}
                          onValueChange={(v) => patchAsset(asset.id, { returnScope: v as RemoteReturnScope })}
                        >
                          <SelectTrigger size="sm" aria-label={copy.remote.rowDialogReturnScope} className="h-7 w-40">
                            <SelectValue>{(v: string) => copy.remote.returnScope[v as RemoteReturnScope]}</SelectValue>
                          </SelectTrigger>
                          <SelectContent>
                            {RETURN_SCOPES.map((rs) => (
                              <SelectItem key={rs} value={rs}>
                                {copy.remote.returnScope[rs]}
                              </SelectItem>
                            ))}
                          </SelectContent>
                        </Select>
                      </div>
                      <div className="flex flex-wrap gap-x-4 gap-y-2 text-xs text-fg-2">
                        <label className="flex items-center gap-1.5">
                          <Checkbox
                            checked={g.allowRead}
                            onCheckedChange={(on) => patchAsset(asset.id, { allowRead: Boolean(on) })}
                          />
                          <span>{copy.remote.grantsPermRead}</span>
                        </label>
                        <label className="flex items-center gap-1.5">
                          <Checkbox
                            checked={g.allowQuery}
                            onCheckedChange={(on) => patchAsset(asset.id, { allowQuery: Boolean(on) })}
                          />
                          <span>{copy.remote.grantsPermQuery}</span>
                        </label>
                        <label className="flex items-center gap-1.5">
                          <Checkbox
                            checked={g.allowChange}
                            onCheckedChange={(on) => patchAsset(asset.id, { allowChange: Boolean(on) })}
                          />
                          <span>{copy.remote.grantsPermChange}</span>
                        </label>
                        <label className="flex items-center gap-1.5">
                          <Checkbox
                            checked={g.allowDangerous}
                            onCheckedChange={(on) => patchAsset(asset.id, { allowDangerous: Boolean(on) })}
                          />
                          <span>{copy.remote.grantsPermDangerous}</span>
                        </label>
                        {isAutoCloud && (
                          <label className="flex items-center gap-1.5 text-warning">
                            <Checkbox
                              checked={g.includeFutureScope}
                              onCheckedChange={(on) => patchAsset(asset.id, { includeFutureScope: Boolean(on) })}
                            />
                            <span>{copy.remote.grantsPermFuture}</span>
                          </label>
                        )}
                      </div>
                    </div>
                  )
                })
              )}
            </ListGroup>

            {projects.length > 0 && (
              <ListGroup id="client-project-grants" title={copy.remote.grantsProjectsGroup} count={projects.length}>
                {projects.map((project) => {
                  const g = projectMap[project.id] ?? emptyProjectGrant(project.id)
                  const hadDelegateOnly = client.projectGrants.some(
                    (prev) => prev.projectId === project.id && prev.delegateOnly
                  )
                  const directLocked = g.delegateOnly || project.remoteAccess.delegateOnly
                  return (
                    <div key={project.id} className="flex flex-col gap-2 px-3.5 py-3">
                      <div className="flex items-center justify-between gap-2">
                        <span className="text-[13px] font-medium">{project.name}</span>
                        <Select
                          value={g.returnScope}
                          onValueChange={(v) => patchProject(project.id, { returnScope: v as RemoteReturnScope })}
                        >
                          <SelectTrigger size="sm" aria-label={copy.remote.rowDialogReturnScope} className="h-7 w-40">
                            <SelectValue>{(v: string) => copy.remote.returnScope[v as RemoteReturnScope]}</SelectValue>
                          </SelectTrigger>
                          <SelectContent>
                            {RETURN_SCOPES.map((rs) => (
                              <SelectItem key={rs} value={rs}>
                                {copy.remote.returnScope[rs]}
                              </SelectItem>
                            ))}
                          </SelectContent>
                        </Select>
                      </div>
                      <div className="flex flex-wrap gap-x-4 gap-y-2 text-xs text-fg-2">
                        <label className="flex items-center gap-1.5">
                          <Checkbox
                            checked={g.allowMetadata}
                            onCheckedChange={(on) => patchProject(project.id, { allowMetadata: Boolean(on) })}
                          />
                          <span>{copy.remote.grantsPermMeta}</span>
                        </label>
                        <label className="flex items-center gap-1.5">
                          <Checkbox
                            checked={g.allowMemory}
                            onCheckedChange={(on) => patchProject(project.id, { allowMemory: Boolean(on) })}
                          />
                          <span>{copy.remote.grantsPermMemory}</span>
                        </label>
                        <label className="flex items-center gap-1.5">
                          <Checkbox
                            checked={g.allowHandoff}
                            onCheckedChange={(on) => patchProject(project.id, { allowHandoff: Boolean(on) })}
                          />
                          <span>{copy.remote.grantsPermHandoff}</span>
                        </label>
                        <label className="flex items-center gap-1.5">
                          <Checkbox
                            checked={!directLocked && g.allowWsRead}
                            disabled={directLocked}
                            onCheckedChange={(on) => patchProject(project.id, { allowWsRead: Boolean(on) })}
                          />
                          <span className={directLocked ? "text-muted-foreground" : undefined}>
                            {copy.remote.grantsPermWsRead}
                          </span>
                        </label>
                        <label className="flex items-center gap-1.5">
                          <Checkbox
                            checked={!directLocked && g.allowWsEdit}
                            disabled={directLocked}
                            onCheckedChange={(on) => patchProject(project.id, { allowWsEdit: Boolean(on) })}
                          />
                          <span className={directLocked ? "text-muted-foreground" : undefined}>
                            {copy.remote.grantsPermWsEdit}
                          </span>
                        </label>
                        <label className="flex items-center gap-1.5">
                          <Checkbox
                            checked={!directLocked && g.allowWsExec}
                            disabled={directLocked}
                            onCheckedChange={(on) => patchProject(project.id, { allowWsExec: Boolean(on) })}
                          />
                          <span className={directLocked ? "text-muted-foreground" : undefined}>
                            {copy.remote.grantsPermWsExec}
                          </span>
                        </label>
                        {(hadDelegateOnly || g.delegateOnly) && (
                          <label className="flex items-center gap-1.5 text-warning">
                            <Checkbox
                              checked={g.delegateOnly}
                              onCheckedChange={(on) => patchProject(project.id, { delegateOnly: Boolean(on) })}
                            />
                            <span>{copy.remote.grantsPermDelegateOnly}</span>
                          </label>
                        )}
                      </div>
                    </div>
                  )
                })}
              </ListGroup>
            )}

            {expanding && (
              <label className="flex items-start gap-2 rounded-control border border-line bg-warning-soft px-3.5 py-2.5 text-xs text-foreground">
                <Checkbox
                  checked={confirmed}
                  onCheckedChange={(on) => setConfirmed(Boolean(on))}
                  className="mt-0.5"
                />
                <span className="leading-relaxed">{copy.remote.grantsConfirmExpansion}</span>
              </label>
            )}
          </div>
        </ScrollArea>
        <DialogFooter className="mx-0 mb-0 rounded-b-dialog border-t border-line-2 bg-card px-5 py-3">
          <Button type="button" variant="ghost" size="sm" disabled={saving} onClick={onClose}>
            {copy.common.cancel}
          </Button>
          <Button
            type="button"
            size="sm"
            disabled={saving || (expanding && !confirmed)}
            onClick={() => void save()}
          >
            {saving && <Spinner data-icon="inline-start" aria-hidden />}
            {copy.remote.grantsSave}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
