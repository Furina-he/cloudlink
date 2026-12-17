import { LinkIcon, RefreshCwIcon, ServerIcon, UnplugIcon } from "lucide-react"
import { useState } from "react"

import type {
  CliAsset,
  HubConflictResolution,
  HubConnectionState,
  HubSyncConflict,
  OfflineCapabilityStatus,
  OfflineResourcePreview,
} from "@/bindings"
import { CopyValue, FoldRow, PrefRow } from "@/components/app/SettingsList"
import { StatusDot, type DotTone } from "@/components/app/StatusDot"
import { Button } from "@/components/ui/button"
import { Spinner } from "@/components/ui/spinner"
import { toast } from "@/components/ui/toast"
import { toastError } from "@/features/servers/actions"
import { copy } from "@/lib/copy"
import { formatRelative } from "@/lib/format"
import { useAssetStore } from "@/stores/assets"
import { useHubStore } from "@/stores/hub"
import { DeployHubDialog, OfflineCloudDialog, PairHubDialog } from "./HubDialogs"

function hubTone(state: HubConnectionState, conflicts: number, pendingRev: number): DotTone {
  if (conflicts > 0 || pendingRev > 0) return "warn"
  if (state === "connected") return "ok"
  if (state === "error") return "err"
  if (state === "connecting" || state === "reconnecting") return "warn"
  return "off"
}

function previewTone(status: OfflineCapabilityStatus): DotTone {
  if (status === "available-offline") return "ok"
  if (status === "pending-sync") return "warn"
  return "off"
}

export function HubAccessSection() {
  const overview = useHubStore((s) => s.overview)
  const busy = useHubStore((s) => s.busy)
  const assetsById = useAssetStore((s) => s.byId)

  const [deployOpen, setDeployOpen] = useState(false)
  const [pairOpen, setPairOpen] = useState(false)
  const [cloudDialogAsset, setCloudDialogAsset] = useState<CliAsset | null>(null)
  const [workingId, setWorkingId] = useState<string | null>(null)

  if (!overview) return null
  const { config, status, offlineServers, offlineClouds, previews, conflicts } = overview
  const paired = Boolean(config.enabled && config.hubId && config.hubUrl)
  const mcpUrl = config.hubUrl ? `${config.hubUrl.replace(/\/+$/, "")}/mcp` : undefined

  const offlineCount = previews.filter((p) => p.status === "available-offline").length
  const desktopOnlyCount = previews.filter((p) => p.status === "requires-desktop").length
  const unavailableCount = previews.filter((p) => p.status === "unavailable" || p.status === "pending-sync").length

  const handleSync = () => {
    void useHubStore
      .getState()
      .syncNow()
      .then(() => toast.add({ title: copy.hub.syncedToast, type: "success" }))
      .catch(toastError)
  }

  const handleDisconnect = () => {
    void useHubStore
      .getState()
      .disconnect()
      .then(() => toast.add({ title: copy.hub.disconnectedToast }))
      .catch(toastError)
  }

  const handleToggleOfflineSsh = (item: OfflineResourcePreview) => {
    const existing = offlineServers.find((s) => s.assetId === item.id)
    const nextEnabled = !(existing?.enabled && existing.keyInstalled)
    setWorkingId(item.id)
    void useHubStore
      .getState()
      .setOfflineServerAccess({
        assetId: item.id,
        enabled: nextEnabled,
        expectedRevision: existing?.revision,
      })
      .then(() =>
        toast.add({
          title: nextEnabled ? copy.hub.sshEnabledToast(item.name) : copy.hub.sshRevokedToast(item.name),
          type: "success",
        })
      )
      .catch(toastError)
      .finally(() => setWorkingId(null))
  }

  const handleVerifyCloud = (item: OfflineResourcePreview) => {
    setWorkingId(item.id)
    void useHubStore
      .getState()
      .verifyOfflineCloudAdapter(item.id)
      .then((next) => {
        const updated = next.offlineClouds.find((c) => c.assetId === item.id)
        if (updated?.status === "verified") {
          toast.add({
            title: copy.hub.cloudVerifiedToast(item.name, updated.verifiedIdentity),
            type: "success",
          })
        } else {
          toast.add({
            title: copy.hub.cloudVerifyFailedToast(
              item.name,
              copy.hub.cloudStatus[updated?.status ?? "unconfigured"]
            ),
            type: "error",
          })
        }
      })
      .catch(toastError)
      .finally(() => setWorkingId(null))
  }

  const handleResolveConflict = (conflict: HubSyncConflict, resolution: HubConflictResolution) => {
    setWorkingId(conflict.id)
    void useHubStore
      .getState()
      .resolveConflict({ conflictId: conflict.id, resolution })
      .then(() => toast.add({ title: copy.hub.conflictResolution[resolution], type: "success" }))
      .catch(toastError)
      .finally(() => setWorkingId(null))
  }

  return (
    <>
      <PrefRow
        warn={paired && (status.connectionState === "error" || status.pendingRevocations > 0 || conflicts.length > 0)}
        label={
          <span className="inline-flex items-center gap-1.5">
            <StatusDot tone={hubTone(status.connectionState, conflicts.length, status.pendingRevocations)} />
            <span>
              {copy.hub.statusTitle}
              {paired ? ` · ${copy.hub.connectionState[status.connectionState]}` : ""}
            </span>
          </span>
        }
        hint={
          paired
            ? copy.hub.statusHint(
                copy.hub.syncState[status.syncState],
                status.lastSyncedAt ? formatRelative(status.lastSyncedAt) : undefined,
                status.pendingRevocations
              )
            : copy.hub.unpairedHint
        }
      >
        {paired ? (
          <>
            <Button type="button" variant="outline" size="xs" disabled={busy} onClick={handleSync}>
              {busy ? <Spinner data-icon="inline-start" aria-hidden /> : <RefreshCwIcon data-icon="inline-start" />}
              {busy ? copy.hub.syncing : copy.hub.syncNow}
            </Button>
            <Button type="button" variant="ghost" size="xs" disabled={busy} onClick={handleDisconnect}>
              <UnplugIcon data-icon="inline-start" />
              {copy.hub.disconnect}
            </Button>
          </>
        ) : (
          <>
            <Button type="button" size="xs" disabled={busy} onClick={() => setDeployOpen(true)}>
              <ServerIcon data-icon="inline-start" />
              {copy.hub.deployButton}
            </Button>
            <Button type="button" variant="outline" size="xs" disabled={busy} onClick={() => setPairOpen(true)}>
              <LinkIcon data-icon="inline-start" />
              {copy.hub.pairButton}
            </Button>
          </>
        )}
      </PrefRow>

      {paired && status.pendingRevocations > 0 && (
        <PrefRow warn label={copy.hub.pendingRevBanner(status.pendingRevocations)} />
      )}

      {paired && mcpUrl && (
        <PrefRow label={copy.hub.mcpUrlTitle} hint={copy.hub.mcpUrlHint}>
          <CopyValue value={mcpUrl} label={copy.hub.mcpUrlTitle} className="max-w-80" />
        </PrefRow>
      )}

      {paired && config.hubSshFingerprint && (
        <PrefRow label={copy.hub.sshKeyTitle} hint={copy.hub.sshKeyHint}>
          <CopyValue value={config.hubSshFingerprint} label={copy.hub.sshKeyTitle} className="max-w-80" />
        </PrefRow>
      )}

      {conflicts.map((conflict) => (
        <PrefRow
          key={conflict.id}
          warn
          label={`${copy.hub.conflictGroupTitle} · ${copy.hub.conflictEntity[conflict.entityKind]} · ${conflict.title}`}
          hint={copy.hub.conflictHint(conflict.localRevision, conflict.remoteRevision)}
        >
          <Button
            type="button"
            variant="outline"
            size="xs"
            disabled={workingId === conflict.id}
            onClick={() => handleResolveConflict(conflict, "keep-local")}
          >
            {copy.hub.conflictKeepLocal}
          </Button>
          <Button
            type="button"
            variant="outline"
            size="xs"
            disabled={workingId === conflict.id}
            onClick={() => handleResolveConflict(conflict, "keep-remote")}
          >
            {copy.hub.conflictKeepRemote}
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="xs"
            disabled={workingId === conflict.id}
            onClick={() => handleResolveConflict(conflict, "keep-both")}
          >
            {copy.hub.conflictKeepBoth}
          </Button>
        </PrefRow>
      ))}

      {paired && (
        <FoldRow
          defaultOpen
          label={copy.hub.previewFoldTitle}
          hint={copy.hub.previewSummary(offlineCount, desktopOnlyCount, unavailableCount)}
        >
          {previews.length === 0 ? (
            <p className="px-3.5 py-3 text-xs text-muted-foreground">{copy.hub.previewEmpty}</p>
          ) : (
            previews.map((item) => {
              const cliAsset =
                item.kind === "cli" && assetsById[item.id]?.type === "cli"
                  ? (assetsById[item.id] as CliAsset)
                  : undefined
              const cloudCfg = item.kind === "cli" ? offlineClouds.find((c) => c.assetId === item.id) : undefined
              const sshCfg = item.kind === "vps" ? offlineServers.find((s) => s.assetId === item.id) : undefined
              const sshOn = Boolean(sshCfg?.enabled && sshCfg.keyInstalled)
              const rowBusy = workingId === item.id || busy

              return (
                <PrefRow
                  key={`${item.kind}:${item.id}`}
                  warn={
                    item.reasonId === "cloud-credential-invalid" ||
                    item.reasonId === "cloud-identity-mismatch" ||
                    item.reasonId === "revocation-pending"
                  }
                  label={
                    <span className="inline-flex flex-wrap items-center gap-x-1.5">
                      <StatusDot tone={previewTone(item.status)} />
                      <span>{item.name}</span>
                      <span className="text-xs font-normal text-muted-foreground">
                        · {copy.hub.previewKind[item.kind]} · {copy.hub.previewStatus[item.status]}
                      </span>
                    </span>
                  }
                  hint={
                    item.detail
                      ? `${copy.hub.previewReason[item.reasonId]} · ${item.detail}`
                      : copy.hub.previewReason[item.reasonId]
                  }
                >
                  {item.kind === "vps" ? (
                    <Button
                      type="button"
                      variant={sshOn ? "ghost" : "outline"}
                      size="xs"
                      disabled={rowBusy}
                      onClick={() => handleToggleOfflineSsh(item)}
                    >
                      {workingId === item.id && <Spinner data-icon="inline-start" aria-hidden />}
                      {sshOn ? copy.hub.sshRevoke : copy.hub.sshEnable}
                    </Button>
                  ) : item.kind === "cli" && cliAsset ? (
                    <>
                      {cloudCfg?.credentialConfigured && cloudCfg.enabled && (
                        <Button
                          type="button"
                          variant="ghost"
                          size="xs"
                          disabled={rowBusy}
                          onClick={() => handleVerifyCloud(item)}
                        >
                          {workingId === item.id && <Spinner data-icon="inline-start" aria-hidden />}
                          {workingId === item.id ? copy.hub.cloudVerifying : copy.hub.cloudVerify}
                        </Button>
                      )}
                      <Button
                        type="button"
                        variant="outline"
                        size="xs"
                        disabled={rowBusy}
                        onClick={() => setCloudDialogAsset(cliAsset)}
                      >
                        {cloudCfg?.credentialConfigured ? copy.hub.cloudManage : copy.hub.cloudConfigure}
                      </Button>
                    </>
                  ) : (
                    <span className="text-xs text-muted-foreground">{copy.hub.previewStatus[item.status]}</span>
                  )}
                </PrefRow>
              )
            })
          )}
        </FoldRow>
      )}

      {deployOpen && <DeployHubDialog onClose={() => setDeployOpen(false)} />}
      {pairOpen && <PairHubDialog onClose={() => setPairOpen(false)} />}
      {cloudDialogAsset && (
        <OfflineCloudDialog
          asset={cloudDialogAsset}
          existing={offlineClouds.find((c) => c.assetId === cloudDialogAsset.id)}
          onClose={() => setCloudDialogAsset(null)}
        />
      )}
    </>
  )
}
