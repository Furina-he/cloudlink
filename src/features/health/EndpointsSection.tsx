// P15e 网站与接口检查紧凑列表及配置弹窗（本机/外部检查分开呈现、证书到期与缺口统计）
import { GlobeIcon, PlusIcon, RefreshCwIcon, ShieldAlertIcon, Trash2Icon } from "lucide-react"
import { useState } from "react"

import type { EndpointCheckLocation, EndpointCheckResult, EndpointOverviewItem, ServerAsset } from "@/bindings"
import { ListGroup, PrefRow } from "@/components/app/SettingsList"
import { StatusDot, type DotTone } from "@/components/app/StatusDot"
import { Badge } from "@/components/ui/badge"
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
import { Label } from "@/components/ui/label"
import { Spinner } from "@/components/ui/spinner"
import { toast } from "@/components/ui/toast"
import { toastError } from "@/features/servers/actions"
import { copy } from "@/lib/copy"
import { useMonitorStore } from "@/stores/monitor"

function outcomeTone(outcome?: EndpointCheckResult["outcome"]): DotTone {
  if (!outcome) return "off"
  if (outcome === "ok") return "ok"
  if (outcome === "cert-expiring" || outcome === "checker-offline") return "warn"
  return "err"
}

function checkResultText(res?: EndpointCheckResult): string {
  if (!res) return copy.health.endpoints.notChecked
  const label = copy.health.endpoints.outcome[res.outcome]
  const statusPart = res.httpStatus != null ? `${res.httpStatus}` : label
  const latencyPart = res.latencyMs != null ? `${res.latencyMs} ms` : ""
  if (res.outcome === "ok") {
    return [statusPart, latencyPart].filter(Boolean).join(" · ")
  }
  return [label, res.httpStatus != null ? `HTTP ${res.httpStatus}` : "", latencyPart].filter(Boolean).join(" · ")
}

export function EndpointsSection({
  endpoints,
  servers,
}: {
  endpoints: EndpointOverviewItem[]
  servers: ServerAsset[]
}) {
  const [addOpen, setAddOpen] = useState(false)
  const [checkingId, setCheckingId] = useState<string | null>(null)
  const eCopy = copy.health.endpoints

  const runCheck = async (id: string) => {
    setCheckingId(id)
    try {
      await useMonitorStore.getState().runEndpointCheck(id)
      toast.add({ title: eCopy.checked, type: "success" })
    } catch (e) {
      toastError(e)
    } finally {
      setCheckingId(null)
    }
  }

  const remove = async (id: string) => {
    try {
      await useMonitorStore.getState().deleteEndpoint(id)
    } catch (e) {
      toastError(e)
    }
  }

  return (
    <>
      <ListGroup
        id="health-endpoints"
        title={eCopy.sectionTitle}
        count={endpoints.length}
        action={
          <Button
            variant="ghost"
            size="sm"
            onClick={() => setAddOpen(true)}
            data-testid="health-add-endpoint-btn"
          >
            <PlusIcon data-icon="inline-start" />
            {eCopy.addBtn}
          </Button>
        }
      >
        {endpoints.length === 0 ? (
          <PrefRow label={eCopy.empty} />
        ) : (
          endpoints.map((item) => {
            const ep = item.endpoint
            const certDays =
              [item.latestLocal, ...item.latestExternal]
                .map((check) => check?.certDaysRemaining)
                .filter((days): days is number => days != null)
                .sort((a, b) => a - b)[0]
            const worstTone: DotTone =
              outcomeTone(item.latestLocal?.outcome) === "err" ||
              item.latestExternal.some((r) => outcomeTone(r.outcome) === "err")
                ? "err"
                : outcomeTone(item.latestLocal?.outcome) === "warn" ||
                    item.latestExternal.some((r) => outcomeTone(r.outcome) === "warn")
                  ? "warn"
                  : item.latestLocal || item.latestExternal.length > 0
                    ? "ok"
                    : "off"
            return (
              <PrefRow
                key={ep.id}
                label={
                  <span className="inline-flex flex-wrap items-center gap-1.5" data-testid={`health-endpoint-${ep.id}`}>
                    <StatusDot tone={worstTone} />
                    <GlobeIcon className="size-3.5 text-muted-foreground" aria-hidden />
                    <span>{ep.name}</span>
                    <span className="font-mono text-xs font-normal text-muted-foreground">{ep.url}</span>
                  </span>
                }
                hint={
                  <span className="flex flex-wrap items-center gap-x-2 gap-y-0.5 tabular-nums">
                    {ep.locations.map((location) => {
                      const local = location.kind === "local"
                      const result = local ? item.latestLocal : item.latestExternal.find((r) => r.locationId === location.id)
                      return (
                        <span key={location.id}>
                          {local ? eCopy.localLabel : eCopy.externalLocation(location.label)}：{checkResultText(result)}
                        </span>
                      )
                    })}
                    {item.recentChecks.some((result) => result.outcome !== "checker-offline") && (
                      <span>{eCopy.coverage(item.coverageRatio, item.gapCount)}</span>
                    )}
                  </span>
                }
              >
                <div className="flex shrink-0 items-center gap-1.5">
                  {certDays != null && (
                    <Badge variant={certDays <= 14 ? "warning" : "secondary"} className="gap-1 tabular-nums">
                      {certDays <= 14 && <ShieldAlertIcon className="size-3" aria-hidden />}
                      {eCopy.certDays(certDays)}
                    </Badge>
                  )}
                  <Button
                    variant="secondary"
                    size="sm"
                    disabled={checkingId === ep.id}
                    onClick={() => void runCheck(ep.id)}
                    data-testid={`health-check-endpoint-${ep.id}`}
                  >
                    {checkingId === ep.id ? (
                      <Spinner data-icon="inline-start" aria-hidden />
                    ) : (
                      <RefreshCwIcon data-icon="inline-start" />
                    )}
                    {eCopy.checkNow}
                  </Button>
                  <Button
                    variant="toolbar"
                    size="icon-xs"
                    aria-label={`${eCopy.deleteBtn} ${ep.name}`}
                    onClick={() => void remove(ep.id)}
                  >
                    <Trash2Icon className="size-3.5" />
                  </Button>
                </div>
              </PrefRow>
            )
          })
        )}
      </ListGroup>

      <AddEndpointDialog open={addOpen} onOpenChange={setAddOpen} servers={servers} />
    </>
  )
}

function AddEndpointDialog({
  open,
  onOpenChange,
  servers,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  servers: ServerAsset[]
}) {
  const [name, setName] = useState("")
  const [url, setUrl] = useState("https://")
  const [expectedStatus, setExpectedStatus] = useState("200")
  const [timeoutMs, setTimeoutMs] = useState("8000")
  const [useLocal, setUseLocal] = useState(true)
  const [probeAssetIds, setProbeAssetIds] = useState<string[]>([])
  const [saving, setSaving] = useState(false)
  const dCopy = copy.health.endpoints.dialog

  const verifiedServers = servers.filter((s) => Boolean(s.connection.verified?.ok))

  const toggleProbe = (id: string, checked: boolean) => {
    setProbeAssetIds((prev) => (checked ? [...prev.filter((x) => x !== id), id] : prev.filter((x) => x !== id)))
  }

  const submit = async () => {
    const locations: EndpointCheckLocation[] = []
    if (useLocal) {
      locations.push({ id: "local", kind: "local", label: dCopy.localCheck })
    }
    for (const id of probeAssetIds) {
      const srv = servers.find((s) => s.id === id)
      if (srv) {
        locations.push({ id: `probe:${srv.id}`, kind: "probe", label: srv.name, assetId: srv.id })
      }
    }
    if (!name.trim() || !url.trim() || locations.length === 0) return
    setSaving(true)
    try {
      await useMonitorStore.getState().saveEndpoint({
        name: name.trim(),
        url: url.trim(),
        assetId: probeAssetIds.length === 1 ? probeAssetIds[0] : undefined,
        expectedStatus: Number(expectedStatus) || 200,
        timeoutMs: Number(timeoutMs) || 8000,
        intervalSecs: 300,
        locations,
        enabled: true,
      })
      setName("")
      setUrl("https://")
      setProbeAssetIds([])
      onOpenChange(false)
      toast.add({ title: dCopy.added, type: "success" })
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
          <DialogTitle>{dCopy.title}</DialogTitle>
          <DialogDescription>{dCopy.description}</DialogDescription>
        </DialogHeader>
        <div className="space-y-3">
          <div className="space-y-1.5">
            <Label htmlFor="ep-name">{dCopy.name}</Label>
            <Input
              id="ep-name"
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder={dCopy.nameHint}
            />
          </div>
          <div className="space-y-1.5">
            <Label htmlFor="ep-url">{dCopy.url}</Label>
            <Input
              id="ep-url"
              value={url}
              onChange={(e) => setUrl(e.target.value)}
              placeholder={dCopy.urlHint}
              className="font-mono"
            />
          </div>
          <div className="grid grid-cols-2 gap-3">
            <div className="space-y-1.5">
              <Label htmlFor="ep-status">{dCopy.expectedStatus}</Label>
              <Input
                id="ep-status"
                type="number"
                value={expectedStatus}
                onChange={(e) => setExpectedStatus(e.target.value)}
                className="font-mono tabular-nums"
              />
            </div>
            <div className="space-y-1.5">
              <Label htmlFor="ep-timeout">{dCopy.timeoutMs}</Label>
              <Input
                id="ep-timeout"
                type="number"
                value={timeoutMs}
                onChange={(e) => setTimeoutMs(e.target.value)}
                className="font-mono tabular-nums"
              />
            </div>
          </div>
          <div className="space-y-2">
            <Label>{dCopy.locations}</Label>
            <div className="space-y-2 rounded-control border border-line bg-card-2 p-2.5 text-xs">
              <label className="flex items-center gap-2">
                <Checkbox checked={useLocal} onCheckedChange={(v) => setUseLocal(Boolean(v))} />
                <span>{dCopy.localCheck}</span>
              </label>
              {verifiedServers.map((srv) => (
                <label key={srv.id} className="flex items-center gap-2">
                  <Checkbox
                    checked={probeAssetIds.includes(srv.id)}
                    onCheckedChange={(v) => toggleProbe(srv.id, Boolean(v))}
                  />
                  <span>{dCopy.probeCheck(srv.name)}</span>
                </label>
              ))}
            </div>
          </div>
        </div>
        <DialogFooter>
          <Button variant="ghost" onClick={() => onOpenChange(false)}>
            {copy.common.cancel}
          </Button>
          <Button
            disabled={saving || !name.trim() || !url.trim() || (!useLocal && probeAssetIds.length === 0)}
            onClick={() => void submit()}
            data-testid="health-save-endpoint-btn"
          >
            {saving && <Spinner data-icon="inline-start" aria-hidden />}
            {dCopy.save}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
