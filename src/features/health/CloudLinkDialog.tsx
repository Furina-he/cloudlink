// P15g 用户显式确认关联 VPS 与 OCI 云实例（同一台 VPS 仅展示一张卡与一份计数）
import { CloudIcon, Link2Icon } from "lucide-react"
import { useMemo, useState } from "react"

import type { CliAsset, ServerAsset } from "@/bindings"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { Spinner } from "@/components/ui/spinner"
import { toast } from "@/components/ui/toast"
import { toastError } from "@/features/servers/actions"
import { copy } from "@/lib/copy"
import { formatDateTime } from "@/lib/format"
import { cn } from "@/lib/utils"
import { useMonitorStore } from "@/stores/monitor"

interface CandidateInstance {
  cliAssetId: string
  account: string
  instanceId: string
  instanceName: string
  region?: string
  shape?: string
  lifecycleState?: string
  observedAt?: string
}

export function CloudLinkDialog({
  open,
  onOpenChange,
  server,
  cliAssets,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  server: ServerAsset
  cliAssets: CliAsset[]
}) {
  const candidates = useMemo<CandidateInstance[]>(() => {
    const out: CandidateInstance[] = []
    for (const cli of cliAssets) {
      if (cli.cliProvider !== "oracle") continue
      const items = cli.cli.scope ?? []
      for (const item of items) {
        if (item.kind !== "instance" || !item.selected) continue
        out.push({
          cliAssetId: cli.id,
          account: cli.account ?? cli.name,
          instanceId: item.id,
          instanceName: item.name,
          ...item.oci,
        })
      }
    }
    return out
  }, [cliAssets])

  const [selectedKey, setSelectedKey] = useState<string>("")
  const [saving, setSaving] = useState(false)
  const selected = candidates.find((c) => `${c.cliAssetId}:${c.instanceId}` === selectedKey) ?? candidates[0]
  const cCopy = copy.health.cloud

  const confirm = async () => {
    if (!selected) return
    setSaving(true)
    try {
      await useMonitorStore.getState().confirmCloudLink({
        assetId: server.id,
        cliAssetId: selected.cliAssetId,
        instanceId: selected.instanceId,
        instanceName: selected.instanceName,
      })
      onOpenChange(false)
      toast.add({ title: cCopy.linked(selected.instanceName), type: "success" })
    } catch (e) {
      toastError(e)
    } finally {
      setSaving(false)
    }
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-lg">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <Link2Icon className="size-4" aria-hidden />
            {cCopy.linkDialogTitle(server.name)}
          </DialogTitle>
          <DialogDescription>{cCopy.linkDialogDesc}</DialogDescription>
        </DialogHeader>

        {candidates.length === 0 ? (
          <div className="rounded-control border border-dashed border-line bg-card-2 px-3 py-5 text-center text-xs text-muted-foreground">
            {cCopy.noCandidates}
          </div>
        ) : (
          <div className="max-h-72 divide-y divide-line-2 overflow-y-auto rounded-list border border-line bg-card">
            {candidates.map((cand) => {
              const key = `${cand.cliAssetId}:${cand.instanceId}`
              const active = selected && `${selected.cliAssetId}:${selected.instanceId}` === key
              return (
                <button
                  key={key}
                  title={cand.instanceId}
                  type="button"
                  aria-pressed={active}
                  onClick={() => setSelectedKey(key)}
                  className={cn(
                    "flex w-full items-center justify-between gap-2 px-3.5 py-2.5 text-left transition-colors",
                    active ? "bg-signal-soft" : "hover:bg-card-2"
                  )}
                >
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-1.5 text-[13px] font-medium text-foreground">
                      <CloudIcon className="size-3.5 text-muted-foreground" aria-hidden />
                      <span className="truncate">{cand.instanceName}</span>
                    </div>
                    <div className="mt-0.5 text-xs text-muted-foreground">
                      {cand.account}
                      {cand.region ? ` · ${cand.region}` : ""}
                      {cand.shape ? ` · ${cand.shape}` : ""}
                    </div>
                    {cand.observedAt && (
                      <div className="text-xs text-muted-foreground">{cCopy.lastChecked(formatDateTime(cand.observedAt))}</div>
                    )}
                  </div>
                  <div className="shrink-0 text-right font-mono text-xs">
                    <div>{cand.lifecycleState ?? copy.health.card.unknown}</div>
                    <div className="text-muted-foreground">{cand.instanceId.slice(-10)}</div>
                  </div>
                </button>
              )
            })}
          </div>
        )}

        <DialogFooter>
          <Button variant="ghost" onClick={() => onOpenChange(false)}>
            {copy.common.cancel}
          </Button>
          <Button disabled={saving || !selected} onClick={() => void confirm()}>
            {saving && <Spinner data-icon="inline-start" aria-hidden />}
            {cCopy.confirmLink}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
