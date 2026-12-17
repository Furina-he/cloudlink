import { useMemo, useState } from "react"

import type {
  CliAsset,
  HubDeployMode,
  HubTlsMode,
  OfflineCloudAdapterConfig,
  ServerAsset,
} from "@/bindings"
import { Button } from "@/components/ui/button"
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
import { Switch } from "@/components/ui/switch"
import { Textarea } from "@/components/ui/textarea"
import { toast } from "@/components/ui/toast"
import { toastError } from "@/features/servers/actions"
import { copy } from "@/lib/copy"
import { useAssetStore } from "@/stores/assets"
import { useHubStore } from "@/stores/hub"

const TLS_MODES: HubTlsMode[] = ["acme", "tunnel", "reverse-proxy"]
const DEPLOY_MODES: HubDeployMode[] = ["systemd-binary", "docker"]

export function DeployHubDialog({ onClose }: { onClose: () => void }) {
  const byId = useAssetStore((s) => s.byId)
  const expectedRevision = useHubStore((s) => s.overview?.config.revision)
  const verifiedServers = useMemo(
    () =>
      Object.values(byId).filter(
        (a): a is ServerAsset => a.type === "vps" && Boolean(a.connection.verified?.ok)
      ),
    [byId]
  )

  const [assetId, setAssetId] = useState<string>(() => verifiedServers[0]?.id ?? "")
  const [domain, setDomain] = useState("")
  const [tlsMode, setTlsMode] = useState<HubTlsMode>("acme")
  const [deployMode, setDeployMode] = useState<HubDeployMode>("systemd-binary")
  const [listenPort, setListenPort] = useState("8787")
  const [tunnelToken, setTunnelToken] = useState("")
  const [saving, setSaving] = useState(false)

  const canSubmit = !saving && Boolean(assetId) && Number(listenPort) >= 1024 && Number(listenPort) <= 65535

  const submit = async () => {
    if (!canSubmit) return
    setSaving(true)
    try {
      const res = await useHubStore.getState().deployToVps({
        assetId,
        domain: domain.trim() || undefined,
        tlsMode,
        deployMode,
        listenPort: Number(listenPort),
        tunnelToken: tlsMode === "tunnel" && tunnelToken.trim() ? tunnelToken.trim() : undefined,
        expectedRevision,
      })
      toast.add({ title: copy.hub.deployedToast(res.hubUrl), type: "success" })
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
          <DialogTitle className="text-sm font-semibold">{copy.hub.deployTitle}</DialogTitle>
          <DialogDescription className="text-xs text-muted-foreground">
            {copy.hub.deployDescription}
          </DialogDescription>
        </DialogHeader>
        <ScrollArea className="min-h-0 flex-1">
          <div className="flex flex-col gap-3.5 px-5 py-4">
            {verifiedServers.length === 0 ? (
              <p className="text-xs text-muted-foreground">{copy.hub.deployNoVerifiedServers}</p>
            ) : (
              <>
                <label className="flex flex-col gap-1.5 text-[13px] font-medium">
                  <span>{copy.hub.deployServerLabel}</span>
                  <Select value={assetId} onValueChange={(v) => setAssetId(v as string)}>
                    <SelectTrigger size="sm" aria-label={copy.hub.deployServerLabel} className="w-full">
                      <SelectValue>
                        {(v: string) => verifiedServers.find((s) => s.id === v)?.name ?? v}
                      </SelectValue>
                    </SelectTrigger>
                    <SelectContent>
                      {verifiedServers.map((srv) => (
                        <SelectItem key={srv.id} value={srv.id}>
                          {srv.name}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </label>

                <label className="flex flex-col gap-1.5 text-[13px] font-medium">
                  <span>{copy.hub.deployDomainLabel}</span>
                  <Input
                    value={domain}
                    onChange={(e) => setDomain(e.target.value)}
                    placeholder={copy.hub.deployDomainPlaceholder}
                    className="h-8 font-mono text-xs"
                  />
                </label>

                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                  <label className="flex flex-col gap-1.5 text-[13px] font-medium">
                    <span>{copy.hub.deployTlsLabel}</span>
                    <Select value={tlsMode} onValueChange={(v) => setTlsMode(v as HubTlsMode)}>
                      <SelectTrigger size="sm" aria-label={copy.hub.deployTlsLabel} className="w-full">
                        <SelectValue>{(v: string) => copy.hub.tlsMode[v as HubTlsMode]}</SelectValue>
                      </SelectTrigger>
                      <SelectContent>
                        {TLS_MODES.map((m) => (
                          <SelectItem key={m} value={m}>
                            {copy.hub.tlsMode[m]}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </label>

                  <label className="flex flex-col gap-1.5 text-[13px] font-medium">
                    <span>{copy.hub.deployModeLabel}</span>
                    <Select value={deployMode} onValueChange={(v) => setDeployMode(v as HubDeployMode)}>
                      <SelectTrigger size="sm" aria-label={copy.hub.deployModeLabel} className="w-full">
                        <SelectValue>{(v: string) => copy.hub.deployMode[v as HubDeployMode]}</SelectValue>
                      </SelectTrigger>
                      <SelectContent>
                        {DEPLOY_MODES.map((m) => (
                          <SelectItem key={m} value={m}>
                            {copy.hub.deployMode[m]}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </label>
                </div>

                <label className="flex flex-col gap-1.5 text-[13px] font-medium">
                  <span>{copy.hub.deployPortLabel}</span>
                  <Input
                    type="number"
                    min={1024}
                    max={65535}
                    value={listenPort}
                    onChange={(e) => setListenPort(e.target.value)}
                    className="h-8 w-36 font-mono text-xs"
                  />
                </label>

                {tlsMode === "tunnel" && (
                  <label className="flex flex-col gap-1.5 text-[13px] font-medium">
                    <span>{copy.hub.deployTunnelTokenLabel}</span>
                    <Input
                      type="password"
                      value={tunnelToken}
                      onChange={(e) => setTunnelToken(e.target.value)}
                      className="h-8 font-mono text-xs"
                    />
                  </label>
                )}
              </>
            )}
          </div>
        </ScrollArea>
        <DialogFooter className="mx-0 mb-0 rounded-b-dialog border-t border-line-2 bg-card px-5 py-3">
          <Button type="button" variant="ghost" size="sm" disabled={saving} onClick={onClose}>
            {copy.common.cancel}
          </Button>
          <Button type="button" size="sm" disabled={!canSubmit} onClick={() => void submit()}>
            {saving && <Spinner data-icon="inline-start" aria-hidden />}
            {saving ? copy.hub.deploying : copy.hub.deploySubmit}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

export function PairHubDialog({ onClose }: { onClose: () => void }) {
  const expectedRevision = useHubStore((s) => s.overview?.config.revision)
  const [hubUrl, setHubUrl] = useState("")
  const [pairingSecret, setPairingSecret] = useState("")
  const [saving, setSaving] = useState(false)

  const canSubmit = !saving && hubUrl.trim().length > 0 && pairingSecret.trim().length >= 16

  const submit = async () => {
    if (!canSubmit) return
    setSaving(true)
    try {
      await useHubStore.getState().pairExisting({
        hubUrl: hubUrl.trim(),
        pairingSecret: pairingSecret.trim(),
        expectedRevision,
      })
      toast.add({ title: copy.hub.pairedToast, type: "success" })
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
          <DialogTitle className="text-sm font-semibold">{copy.hub.pairTitle}</DialogTitle>
          <DialogDescription className="text-xs text-muted-foreground">
            {copy.hub.pairDescription}
          </DialogDescription>
        </DialogHeader>
        <ScrollArea className="min-h-0 flex-1">
          <div className="flex flex-col gap-3.5 px-5 py-4">
            <label className="flex flex-col gap-1.5 text-[13px] font-medium">
              <span>{copy.hub.pairUrlLabel}</span>
              <Input
                value={hubUrl}
                onChange={(e) => setHubUrl(e.target.value)}
                placeholder={copy.hub.pairUrlPlaceholder}
                autoFocus
                className="h-8 font-mono text-xs"
              />
            </label>
            <label className="flex flex-col gap-1.5 text-[13px] font-medium">
              <span>{copy.hub.pairSecretLabel}</span>
              <Input
                type="password"
                value={pairingSecret}
                onChange={(e) => setPairingSecret(e.target.value)}
                placeholder={copy.hub.pairSecretPlaceholder}
                className="h-8 font-mono text-xs"
              />
            </label>
          </div>
        </ScrollArea>
        <DialogFooter className="mx-0 mb-0 rounded-b-dialog border-t border-line-2 bg-card px-5 py-3">
          <Button type="button" variant="ghost" size="sm" disabled={saving} onClick={onClose}>
            {copy.common.cancel}
          </Button>
          <Button type="button" size="sm" disabled={!canSubmit} onClick={() => void submit()}>
            {saving && <Spinner data-icon="inline-start" aria-hidden />}
            {saving ? copy.hub.pairing : copy.hub.pairSubmit}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

export function OfflineCloudDialog({
  asset,
  existing,
  onClose,
}: {
  asset: CliAsset
  existing?: OfflineCloudAdapterConfig
  onClose: () => void
}) {
  const isOci = asset.cliProvider === "oracle"
  const [enabled, setEnabled] = useState(existing?.enabled ?? true)
  const [apiToken, setApiToken] = useState("")
  const [ociTenancy, setOciTenancy] = useState(existing?.ociTenancyOcid ?? "")
  const [ociUser, setOciUser] = useState(existing?.ociUserOcid ?? "")
  const [ociFingerprint, setOciFingerprint] = useState(existing?.ociFingerprint ?? "")
  const [ociRegion, setOciRegion] = useState(existing?.ociRegion ?? "")
  const [ociPem, setOciPem] = useState("")
  const [saving, setSaving] = useState(false)

  const submit = async (andVerify: boolean) => {
    setSaving(true)
    try {
      await useHubStore.getState().saveOfflineCloudAdapter({
        assetId: asset.id,
        enabled,
        apiToken: !isOci && apiToken.trim() ? apiToken.trim() : undefined,
        ociTenancyOcid: isOci ? ociTenancy.trim() || undefined : undefined,
        ociUserOcid: isOci ? ociUser.trim() || undefined : undefined,
        ociFingerprint: isOci ? ociFingerprint.trim() || undefined : undefined,
        ociRegion: isOci ? ociRegion.trim() || undefined : undefined,
        ociPrivateKeyPem: isOci && ociPem.trim() ? ociPem.trim() : undefined,
        expectedRevision: existing?.revision,
      })
      if (andVerify && enabled) {
        const next = await useHubStore.getState().verifyOfflineCloudAdapter(asset.id)
        const updated = next.offlineClouds.find((c) => c.assetId === asset.id)
        if (updated?.status === "verified") {
          toast.add({
            title: copy.hub.cloudVerifiedToast(asset.name, updated.verifiedIdentity),
            type: "success",
          })
        } else {
          toast.add({
            title: copy.hub.cloudVerifyFailedToast(
              asset.name,
              copy.hub.cloudStatus[updated?.status ?? "unconfigured"]
            ),
            type: "error",
          })
        }
      } else {
        toast.add({ title: copy.hub.cloudSavedToast(asset.name), type: "success" })
      }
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
          <DialogTitle className="text-sm font-semibold">
            {copy.hub.cloudDialogTitle(asset.name)}
          </DialogTitle>
          <DialogDescription className="text-xs text-muted-foreground">
            {isOci ? copy.hub.cloudDialogOciHint : copy.hub.cloudDialogBearerHint}
          </DialogDescription>
        </DialogHeader>
        <ScrollArea className="min-h-0 flex-1">
          <div className="flex flex-col gap-3.5 px-5 py-4">
            <div className="flex items-center justify-between gap-3">
              <span className="text-[13px] font-medium">{copy.hub.cloudEnableLabel}</span>
              <Switch
                checked={enabled}
                disabled={saving}
                onCheckedChange={setEnabled}
                aria-label={copy.hub.cloudEnableLabel}
              />
            </div>

            {enabled && !isOci && (
              <label className="flex flex-col gap-1.5 text-[13px] font-medium">
                <span>{copy.hub.cloudTokenLabel}</span>
                <Input
                  type="password"
                  value={apiToken}
                  onChange={(e) => setApiToken(e.target.value)}
                  placeholder={
                    existing?.credentialConfigured
                      ? copy.hub.cloudTokenConfigured
                      : copy.hub.cloudTokenPlaceholder
                  }
                  autoFocus
                  className="h-8 font-mono text-xs"
                />
              </label>
            )}

            {enabled && isOci && (
              <>
                <label className="flex flex-col gap-1.5 text-[13px] font-medium">
                  <span>{copy.hub.cloudOciTenancyLabel}</span>
                  <Input
                    value={ociTenancy}
                    onChange={(e) => setOciTenancy(e.target.value)}
                    placeholder="ocid1.tenancy.oc1..aaaa..."
                    className="h-8 font-mono text-xs"
                  />
                </label>
                <label className="flex flex-col gap-1.5 text-[13px] font-medium">
                  <span>{copy.hub.cloudOciUserLabel}</span>
                  <Input
                    value={ociUser}
                    onChange={(e) => setOciUser(e.target.value)}
                    placeholder="ocid1.user.oc1..aaaa..."
                    className="h-8 font-mono text-xs"
                  />
                </label>
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                  <label className="flex flex-col gap-1.5 text-[13px] font-medium">
                    <span>{copy.hub.cloudOciFingerprintLabel}</span>
                    <Input
                      value={ociFingerprint}
                      onChange={(e) => setOciFingerprint(e.target.value)}
                      placeholder="aa:bb:cc:dd:..."
                      className="h-8 font-mono text-xs"
                    />
                  </label>
                  <label className="flex flex-col gap-1.5 text-[13px] font-medium">
                    <span>{copy.hub.cloudOciRegionLabel}</span>
                    <Input
                      value={ociRegion}
                      onChange={(e) => setOciRegion(e.target.value)}
                      placeholder="us-ashburn-1"
                      className="h-8 font-mono text-xs"
                    />
                  </label>
                </div>
                <label className="flex flex-col gap-1.5 text-[13px] font-medium">
                  <span>{copy.hub.cloudOciKeyLabel}</span>
                  <Textarea
                    rows={4}
                    value={ociPem}
                    onChange={(e) => setOciPem(e.target.value)}
                    placeholder={
                      existing?.credentialConfigured
                        ? copy.hub.cloudTokenConfigured
                        : copy.hub.cloudOciKeyPlaceholder
                    }
                    className="font-mono text-xs"
                  />
                </label>
              </>
            )}
          </div>
        </ScrollArea>
        <DialogFooter className="mx-0 mb-0 rounded-b-dialog border-t border-line-2 bg-card px-5 py-3">
          <Button type="button" variant="ghost" size="sm" disabled={saving} onClick={onClose}>
            {copy.common.cancel}
          </Button>
          <Button type="button" variant="outline" size="sm" disabled={saving} onClick={() => void submit(false)}>
            {copy.hub.cloudSave}
          </Button>
          {enabled && (
            <Button type="button" size="sm" disabled={saving} onClick={() => void submit(true)}>
              {saving && <Spinner data-icon="inline-start" aria-hidden />}
              {copy.hub.cloudSaveAndVerify}
            </Button>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
