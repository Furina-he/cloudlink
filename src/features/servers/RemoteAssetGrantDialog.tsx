import { useMemo, useState } from "react"

import type { Asset, RemoteAssetGrant, RemoteClient, RemoteReturnScope } from "@/bindings"
import { ListGroup } from "@/components/app/SettingsList"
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
import { ScrollArea } from "@/components/ui/scroll-area"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { Spinner } from "@/components/ui/spinner"
import { toast } from "@/components/ui/toast"
import { copy } from "@/lib/copy"
import { hasAnyAssetGrant, isAssetGrantExpanding, useRemoteStore } from "@/stores/remote"
import { useUIStore } from "@/stores/ui"
import { toastError } from "./actions"

const RETURN_SCOPES: RemoteReturnScope[] = ["full", "summary-only"]

function defaultGrant(assetId: string): RemoteAssetGrant {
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

function ClientAssetRow({
  client,
  asset,
  isAutoCloud,
}: {
  client: RemoteClient
  asset: Asset
  isAutoCloud: boolean
}) {
  const existing = client.assetGrants.find((g) => g.assetId === asset.id)
  const [draft, setDraft] = useState<RemoteAssetGrant>(() =>
    structuredClone(existing ?? defaultGrant(asset.id))
  )
  const [confirmed, setConfirmed] = useState(false)
  const [saving, setSaving] = useState(false)

  const expanding = useMemo(() => isAssetGrantExpanding(existing, draft), [existing, draft])
  const dirty = useMemo(() => {
    const base = existing ?? defaultGrant(asset.id)
    return JSON.stringify(base) !== JSON.stringify(draft)
  }, [existing, draft, asset.id])

  const patch = (next: Partial<RemoteAssetGrant>) => {
    setConfirmed(false)
    setDraft((prev) => ({ ...prev, ...next }))
  }

  const save = async () => {
    if (expanding && !confirmed) return
    setSaving(true)
    try {
      const nextGrant = hasAnyAssetGrant(draft) ? draft : undefined
      await useRemoteStore.getState().setAssetGrant({
        clientId: client.id,
        assetId: asset.id,
        expectedRevision: client.revision,
        grant: nextGrant,
        confirmedScopeExpansion: expanding ? confirmed : false,
      })
      toast.add({
        title: nextGrant
          ? copy.remote.rowDialogSavedToast(client.name, asset.name)
          : copy.remote.rowDialogRevokedToast(client.name, asset.name),
        type: "success",
      })
    } catch (e) {
      toastError(e)
    } finally {
      setSaving(false)
    }
  }

  const revoke = async () => {
    setSaving(true)
    try {
      await useRemoteStore.getState().setAssetGrant({
        clientId: client.id,
        assetId: asset.id,
        expectedRevision: client.revision,
        grant: undefined,
        confirmedScopeExpansion: false,
      })
      setDraft(defaultGrant(asset.id))
      setConfirmed(false)
      toast.add({ title: copy.remote.rowDialogRevokedToast(client.name, asset.name) })
    } catch (e) {
      toastError(e)
    } finally {
      setSaving(false)
    }
  }

  return (
    <div className="flex flex-col gap-2.5 px-3.5 py-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="text-[13px] font-medium">
          {client.name}{" "}
          <span className="text-xs font-normal text-muted-foreground">
            ·{" "}
            {client.authMethod === "direct-url"
              ? copy.remote.directUrlMeta(client.tokenPrefix)
              : `${copy.remote.preset[client.preset]} · ${copy.remote.authMethodShort[client.authMethod]}`}
          </span>
        </span>
        <Select
          value={draft.returnScope}
          onValueChange={(v) => patch({ returnScope: v as RemoteReturnScope })}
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
          <Checkbox checked={draft.allowRead} onCheckedChange={(on) => patch({ allowRead: Boolean(on) })} />
          <span>{copy.remote.grantsPermRead}</span>
        </label>
        <label className="flex items-center gap-1.5">
          <Checkbox checked={draft.allowQuery} onCheckedChange={(on) => patch({ allowQuery: Boolean(on) })} />
          <span>{copy.remote.grantsPermQuery}</span>
        </label>
        <label className="flex items-center gap-1.5">
          <Checkbox checked={draft.allowChange} onCheckedChange={(on) => patch({ allowChange: Boolean(on) })} />
          <span>{copy.remote.grantsPermChange}</span>
        </label>
        <label className="flex items-center gap-1.5">
          <Checkbox
            checked={draft.allowDangerous}
            onCheckedChange={(on) => patch({ allowDangerous: Boolean(on) })}
          />
          <span>{copy.remote.grantsPermDangerous}</span>
        </label>
        {isAutoCloud && (
          <label className="flex items-center gap-1.5 text-warning">
            <Checkbox
              checked={draft.includeFutureScope}
              onCheckedChange={(on) => patch({ includeFutureScope: Boolean(on) })}
            />
            <span>{copy.remote.grantsPermFuture}</span>
          </label>
        )}
      </div>

      {expanding && (
        <label className="flex items-start gap-2 rounded-control border border-line bg-warning-soft px-3 py-2 text-xs text-foreground">
          <Checkbox
            checked={confirmed}
            onCheckedChange={(on) => setConfirmed(Boolean(on))}
            className="mt-0.5"
          />
          <span className="leading-relaxed">{copy.remote.grantsConfirmExpansion}</span>
        </label>
      )}

      <div className="flex items-center justify-end gap-1.5">
        {existing && hasAnyAssetGrant(existing) && (
          <Button type="button" variant="ghost" size="xs" disabled={saving} onClick={() => void revoke()}>
            {copy.remote.rowDialogRevoke}
          </Button>
        )}
        <Button
          type="button"
          size="xs"
          disabled={saving || !dirty || (expanding && !confirmed)}
          onClick={() => void save()}
        >
          {saving && <Spinner data-icon="inline-start" aria-hidden />}
          {copy.remote.rowDialogSave}
        </Button>
      </div>
    </div>
  )
}

export function RemoteAssetGrantDialog({ asset, onClose }: { asset: Asset; onClose: () => void }) {
  const clients = useRemoteStore((s) => s.overview?.clients ?? [])
  const activeClients = useMemo(() => clients.filter((c) => !c.revoked), [clients])
  const activeDirect = useMemo(
    () =>
      activeClients
        .filter((c) => c.authMethod === "direct-url")
        .sort((a, b) => (a.isDefault === b.isDefault ? 0 : a.isDefault ? -1 : 1)),
    [activeClients]
  )
  const activeLegacy = useMemo(
    () => activeClients.filter((c) => c.authMethod !== "direct-url"),
    [activeClients]
  )
  const isAutoCloud =
    asset.type === "cli" &&
    ((asset.cliProvider === "github" && asset.github?.mode === "auto") ||
      (asset.cliProvider !== "github" && asset.cloudScope?.mode === "auto"))

  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent variant="editor" closeLabel={copy.common.close}>
        <DialogHeader className="border-b border-line-2 px-5 py-4">
          <DialogTitle className="text-sm font-semibold">{copy.remote.rowDialogTitle(asset.name)}</DialogTitle>
          <DialogDescription className="text-xs text-muted-foreground">
            {copy.remote.rowDialogDescription}
          </DialogDescription>
        </DialogHeader>
        <ScrollArea className="min-h-0 flex-1">
          <div className="flex flex-col gap-3 px-5 py-4">
            <p className="text-xs text-fg-2">{copy.remote.rowDialogModeNote(copy.mode[asset.agent.mode])}</p>
            {isAutoCloud && (
              <p className="rounded-control border border-line bg-warning-soft px-3 py-2 text-xs text-foreground">
                {copy.remote.rowDialogAutoScopeWarn}
              </p>
            )}
            {activeClients.length === 0 ? (
              <div className="flex flex-col items-start gap-2 rounded-list border border-line bg-card px-3.5 py-3 text-xs text-muted-foreground">
                <span>{copy.remote.rowDialogNoClients}</span>
                <Button
                  type="button"
                  variant="outline"
                  size="xs"
                  onClick={() => {
                    onClose()
                    useUIStore.getState().setView("agents")
                  }}
                >
                  {copy.agentSection.goAgents}
                </Button>
              </div>
            ) : (
              <>
                {activeDirect.length > 0 && (
                  <ListGroup
                    id="asset-remote-direct"
                    title={copy.remote.rowDialogDirectGroup}
                    count={activeDirect.length}
                  >
                    {activeDirect.map((client) => (
                      <ClientAssetRow
                        key={`${client.id}-${client.revision}`}
                        client={client}
                        asset={asset}
                        isAutoCloud={isAutoCloud}
                      />
                    ))}
                  </ListGroup>
                )}
                {activeLegacy.length > 0 && (
                  <ListGroup
                    id="asset-remote-legacy"
                    title={copy.remote.rowDialogLegacyGroup}
                    count={activeLegacy.length}
                  >
                    {activeLegacy.map((client) => (
                      <ClientAssetRow
                        key={`${client.id}-${client.revision}`}
                        client={client}
                        asset={asset}
                        isAutoCloud={isAutoCloud}
                      />
                    ))}
                  </ListGroup>
                )}
              </>
            )}
          </div>
        </ScrollArea>
        <DialogFooter className="mx-0 mb-0 rounded-b-dialog border-t border-line-2 bg-card px-5 py-3">
          <Button type="button" variant="outline" size="sm" onClick={onClose}>
            {copy.common.close}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
