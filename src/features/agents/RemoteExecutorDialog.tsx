import { useMemo, useState } from "react"

import type { AgentBrand, ServerAsset } from "@/bindings"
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
import { toast } from "@/components/ui/toast"
import { toastError } from "@/features/servers/actions"
import { copy } from "@/lib/copy"
import { useAssetStore } from "@/stores/assets"
import { useDelegationStore } from "@/stores/delegation"

const REMOTE_AGENTS: AgentBrand[] = ["codex", "claude-code", "orca"]
const NONE = "__none__"

export function RemoteExecutorDialog({ onClose }: { onClose: () => void }) {
  const byId = useAssetStore((s) => s.byId)
  const verifiedServers = useMemo(
    () =>
      Object.values(byId).filter(
        (a): a is ServerAsset => a.type === "vps" && Boolean(a.connection.verified?.ok)
      ),
    [byId]
  )

  const [deviceLabel, setDeviceLabel] = useState(() => verifiedServers[0]?.name ?? "")
  const [agent, setAgent] = useState<AgentBrand>("codex")
  const [label, setLabel] = useState(() =>
    verifiedServers[0] ? `Codex · ${verifiedServers[0].name}` : ""
  )
  const [sshAssetId, setSshAssetId] = useState<string>(() => verifiedServers[0]?.id ?? NONE)
  const [endpointUrl, setEndpointUrl] = useState("")
  const [binaryPath, setBinaryPath] = useState("")
  const [saving, setSaving] = useState(false)

  const canSubmit =
    !saving &&
    deviceLabel.trim().length > 0 &&
    label.trim().length > 0 &&
    (sshAssetId !== NONE || endpointUrl.trim().length > 0)

  const submit = async () => {
    if (!canSubmit) return
    setSaving(true)
    const cleanDevice = deviceLabel.trim()
    const slug = cleanDevice.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "") || "remote"
    try {
      await useDelegationStore.getState().registerRemoteExecutor({
        deviceId: `dev_${slug}`,
        deviceLabel: cleanDevice,
        envId: "linux",
        agent,
        label: label.trim(),
        sshAssetId: sshAssetId === NONE ? undefined : sshAssetId,
        endpointUrl: sshAssetId === NONE ? endpointUrl.trim() : undefined,
        binaryPath: binaryPath.trim() || undefined,
        experimental: agent === "orca",
      })
      toast.add({ title: copy.delegation.remoteRegisteredToast(label.trim()), type: "success" })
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
          <DialogTitle className="text-sm font-semibold">{copy.delegation.remoteDialogTitle}</DialogTitle>
          <DialogDescription className="text-xs text-muted-foreground">
            {copy.delegation.remoteDialogDescription}
          </DialogDescription>
        </DialogHeader>
        <ScrollArea className="min-h-0 flex-1">
          <div className="flex flex-col gap-3.5 px-5 py-4">
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <label className="flex flex-col gap-1.5 text-[13px] font-medium">
                <span>{copy.delegation.remoteDialogDeviceLabel}</span>
                <Input
                  value={deviceLabel}
                  onChange={(e) => setDeviceLabel(e.target.value)}
                  placeholder={copy.delegation.remoteDialogDevicePlaceholder}
                  autoFocus
                  className="h-8 text-[13px]"
                />
              </label>

              <label className="flex flex-col gap-1.5 text-[13px] font-medium">
                <span>{copy.delegation.remoteDialogAgentLabel}</span>
                <Select
                  value={agent}
                  onValueChange={(v) => {
                    const next = v as AgentBrand
                    setAgent(next)
                    if (deviceLabel.trim()) {
                      setLabel(`${copy.brand[next]} · ${deviceLabel.trim()}`)
                    }
                  }}
                >
                  <SelectTrigger size="sm" aria-label={copy.delegation.remoteDialogAgentLabel} className="w-full">
                    <SelectValue>{(v: string) => copy.brand[v as AgentBrand]}</SelectValue>
                  </SelectTrigger>
                  <SelectContent>
                    {REMOTE_AGENTS.map((brand) => (
                      <SelectItem key={brand} value={brand}>
                        {copy.brand[brand]}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </label>
            </div>

            <label className="flex flex-col gap-1.5 text-[13px] font-medium">
              <span>{copy.delegation.remoteDialogLabelLabel}</span>
              <Input
                value={label}
                onChange={(e) => setLabel(e.target.value)}
                placeholder={copy.delegation.remoteDialogLabelPlaceholder}
                className="h-8 text-[13px]"
              />
            </label>

            <label className="flex flex-col gap-1.5 text-[13px] font-medium">
              <span>{copy.delegation.remoteDialogSshLabel}</span>
              <Select value={sshAssetId} onValueChange={(v) => setSshAssetId(v as string)}>
                <SelectTrigger size="sm" aria-label={copy.delegation.remoteDialogSshLabel} className="w-full">
                  <SelectValue>
                    {(v: string) =>
                      v === NONE
                        ? copy.delegation.remoteDialogSshNone
                        : verifiedServers.find((s) => s.id === v)?.name ?? v
                    }
                  </SelectValue>
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value={NONE}>{copy.delegation.remoteDialogSshNone}</SelectItem>
                  {verifiedServers.map((srv) => (
                    <SelectItem key={srv.id} value={srv.id}>
                      {srv.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </label>

            {sshAssetId === NONE && (
              <label className="flex flex-col gap-1.5 text-[13px] font-medium">
                <span>{copy.delegation.remoteDialogEndpointLabel}</span>
                <Input
                  value={endpointUrl}
                  onChange={(e) => setEndpointUrl(e.target.value)}
                  placeholder={copy.delegation.remoteDialogEndpointPlaceholder}
                  className="h-8 font-mono text-xs"
                />
              </label>
            )}

            <label className="flex flex-col gap-1.5 text-[13px] font-medium">
              <span>{copy.delegation.remoteDialogBinaryLabel}</span>
              <Input
                value={binaryPath}
                onChange={(e) => setBinaryPath(e.target.value)}
                placeholder={copy.delegation.remoteDialogBinaryPlaceholder}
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
            {copy.delegation.remoteDialogSubmit}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
