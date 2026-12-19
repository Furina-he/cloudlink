// P15a 服务器详情内的持续监测探针管理分组（PRD §6.2.1、§8.9，DESIGN.md）
import { ActivityIcon, InfoIcon, RefreshCwIcon, ShieldAlertIcon, Trash2Icon } from "lucide-react"
import { useEffect, useState } from "react"

import type { ProbeLifecycleState, ProbeServicePreference, ServerAsset, ServerMonitorStatus } from "@/bindings"
import { ListGroup, ListNote, PrefRow } from "@/components/app/SettingsList"
import { StatusDot, type DotTone } from "@/components/app/StatusDot"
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
import { Spinner } from "@/components/ui/spinner"
import { toast } from "@/components/ui/toast"
import { copy } from "@/lib/copy"
import { formatBytes, formatRelative } from "@/lib/format"
import { useMonitorStore } from "@/stores/monitor"
import { toastError } from "./actions"

function stateTone(state: ProbeLifecycleState): DotTone {
  switch (state) {
    case "running":
      return "ok"
    case "unverified":
    case "installing":
      return "warn"
    case "failed":
      return "err"
    case "stopped":
    case "disabled":
      return "off"
  }
}

function pct(used: number, total: number): string {
  if (!total || total <= 0) return "—"
  return `${Math.round((used / total) * 100)}%`
}

function defaultStatus(assetId: string): ServerMonitorStatus {
  return {
    assetId,
    enabled: false,
    state: "disabled",
    serviceScope: "none",
    persistence: "unknown",
    budgetBytes: 128 * 1024 * 1024,
    retentionDays: 30,
    historyPreserved: false,
    updatedAt: "",
  }
}

export function MonitorGroup({ asset }: { asset: ServerAsset }) {
  const stored = useMonitorStore((s) => s.byAssetId[asset.id])
  const busy = useMonitorStore((s) => s.busyByAssetId[asset.id])
  const [confirmUninstall, setConfirmUninstall] = useState(false)
  const [confirmPurge, setConfirmPurge] = useState(false)

  useEffect(() => {
    if (!stored) {
      void useMonitorStore.getState().refreshOne(asset.id).catch(() => undefined)
    }
  }, [asset.id, stored])

  const monitor = stored ?? defaultStatus(asset.id)
  const verified = Boolean(asset.connection.verified?.ok)
  const isBusy = Boolean(busy) || monitor.state === "installing"
  const m = copy.monitor

  const runInstall = async (servicePreference: ProbeServicePreference = "system-preferred") => {
    try {
      const res = await useMonitorStore.getState().install({
        assetId: asset.id,
        servicePreference,
        retentionDays: monitor.retentionDays || 30,
        budgetMib: Math.max(32, Math.round((monitor.budgetBytes || 128 * 1024 * 1024) / (1024 * 1024))),
      })
      if (res.status.state === "running" && !res.status.lastError) {
        toast.add({ title: m.toast.installed(asset.name), type: "success" })
      } else if (res.status.lastError?.rolledBack) {
        toast.add({ title: m.toast.rolledBack(asset.name), type: "warning" })
      }
    } catch (e) {
      toastError(e)
    }
  }

  const runVerify = async () => {
    try {
      const res = await useMonitorStore.getState().verify(asset.id)
      if (res.status.state !== "unverified") {
        toast.add({ title: m.toast.verified(asset.name), type: "success" })
      }
    } catch (e) {
      toastError(e)
    }
  }

  const runStop = async () => {
    try {
      const res = await useMonitorStore.getState().stop(asset.id)
      if (res.status.state === "stopped") {
        toast.add({ title: m.toast.stopped(asset.name), type: "success" })
      }
    } catch (e) {
      toastError(e)
    }
  }

  const runUninstall = async () => {
    setConfirmUninstall(false)
    try {
      const res = await useMonitorStore.getState().uninstall({ assetId: asset.id, purgeHistory: false })
      if (res.status.state === "disabled") {
        toast.add({ title: m.toast.uninstalled(asset.name), type: "success" })
      }
    } catch (e) {
      toastError(e)
    }
  }

  const runPurge = async () => {
    setConfirmPurge(false)
    try {
      const res = await useMonitorStore.getState().purgeHistory(asset.id)
      if (!res.status.historyPreserved) {
        toast.add({ title: m.toast.purged(asset.name), type: "success" })
      }
    } catch (e) {
      toastError(e)
    }
  }

  const runSnapshot = async () => {
    try {
      await useMonitorStore.getState().readSshSnapshot(asset.id)
      toast.add({ title: m.toast.snapshotRead(asset.name), type: "success" })
    } catch (e) {
      toastError(e)
    }
  }

  const sample = monitor.lastSample
  const sampleLine = sample
    ? m.sampleSummary(
        sample.cpuUsagePct != null ? `${sample.cpuUsagePct.toFixed(1)}%` : "—",
        `${formatBytes(sample.memUsedBytes)} / ${formatBytes(sample.memTotalBytes)} (${pct(sample.memUsedBytes, sample.memTotalBytes)})`,
        pct(sample.diskRootUsedBytes, sample.diskRootTotalBytes)
      )
    : null

  const headerAction = verified ? (
    <Button
      variant="ghost"
      size="sm"
      disabled={isBusy}
      onClick={() => void (monitor.installedVersion ? runVerify() : runSnapshot())}
      data-testid="monitor-header-action"
    >
      {busy === "verify" || busy === "snapshot" ? (
        <Spinner data-icon="inline-start" aria-hidden />
      ) : (
        <RefreshCwIcon data-icon="inline-start" />
      )}
      {monitor.installedVersion ? m.actions.verify : m.actions.refreshSnapshot}
    </Button>
  ) : undefined

  return (
    <>
      <ListGroup id="detail-monitor" title={m.groupTitle} action={headerAction}>
        <PrefRow
          label={
            <span className="inline-flex items-center gap-1.5" data-testid="monitor-status-label">
              <StatusDot tone={stateTone(monitor.state)} />
              <span>{m.stateLabel[monitor.state]}</span>
            </span>
          }
          hint={
            !verified
              ? m.needVerifyHint
              : monitor.state === "disabled"
                ? m.toggleHint
                : monitor.state === "unverified"
                  ? m.unverifiedHint
                  : monitor.lastVerifiedAt
                    ? `最近核实于 ${formatRelative(monitor.lastVerifiedAt)}`
                    : undefined
          }
        >
          <div className="flex flex-wrap items-center justify-end gap-1.5">
            {monitor.state === "disabled" && (
              <Button
                size="sm"
                disabled={!verified || isBusy}
                onClick={() => void runInstall("system-preferred")}
                data-testid="monitor-install-btn"
              >
                {busy === "install" ? <Spinner data-icon="inline-start" aria-hidden /> : <ActivityIcon data-icon="inline-start" />}
                {m.actions.enable}
              </Button>
            )}
            {monitor.state === "running" && (
              <>
                <Button variant="secondary" size="sm" disabled={isBusy} onClick={() => void runStop()} data-testid="monitor-stop-btn">
                  {busy === "stop" && <Spinner data-icon="inline-start" aria-hidden />}
                  {m.actions.stop}
                </Button>
                <Button variant="ghost" size="sm" disabled={isBusy} onClick={() => setConfirmUninstall(true)} data-testid="monitor-uninstall-btn">
                  {m.actions.uninstall}
                </Button>
              </>
            )}
            {monitor.state === "stopped" && (
              <>
                <Button size="sm" disabled={!verified || isBusy} onClick={() => void runInstall(monitor.serviceScope === "user" ? "user-only" : "system-preferred")} data-testid="monitor-resume-btn">
                  {busy === "install" && <Spinner data-icon="inline-start" aria-hidden />}
                  {m.actions.resume}
                </Button>
                <Button variant="ghost" size="sm" disabled={isBusy} onClick={() => setConfirmUninstall(true)} data-testid="monitor-uninstall-btn">
                  {m.actions.uninstall}
                </Button>
              </>
            )}
            {(monitor.state === "failed" || monitor.state === "unverified") && (
              <>
                <Button size="sm" disabled={!verified || isBusy} onClick={() => void runInstall("system-preferred")} data-testid="monitor-retry-btn">
                  {busy === "install" && <Spinner data-icon="inline-start" aria-hidden />}
                  {m.actions.retry}
                </Button>
                {monitor.installedVersion && (
                  <Button variant="secondary" size="sm" disabled={!verified || isBusy} onClick={() => void runSnapshot()} data-testid="monitor-snapshot-fallback-btn">
                    {busy === "snapshot" && <Spinner data-icon="inline-start" aria-hidden />}
                    {m.actions.refreshSnapshot}
                  </Button>
                )}
              </>
            )}
          </div>
        </PrefRow>

        {monitor.lastError && (
          <PrefRow
            warn
            label={
              <span className="inline-flex items-center gap-1.5" data-testid="monitor-error-row">
                <ShieldAlertIcon className="size-3.5 shrink-0" aria-hidden />
                <span>{m.error[monitor.lastError.code]}</span>
              </span>
            }
            hint={monitor.lastError.detail}
          >
            {monitor.lastError.code === "permission-denied" && verified && (
              <Button
                variant="secondary"
                size="sm"
                disabled={isBusy}
                onClick={() => void runInstall("user-only")}
                data-testid="monitor-install-user-btn"
              >
                {m.actions.installUser}
              </Button>
            )}
          </PrefRow>
        )}

        {monitor.installedVersion && (
          <>
            <PrefRow label={m.rows.runtime} hint={m.persistenceLabel[monitor.persistence]}>
              <span className="text-xs text-fg-2" data-testid="monitor-scope-value">
                {m.scopeLabel[monitor.serviceScope]}
                {monitor.runningUser ? ` · ${monitor.runningUser}` : ""}
              </span>
            </PrefRow>
            <PrefRow label={m.rows.version}>
              <span className="font-mono text-xs text-fg-2 tabular-nums" data-testid="monitor-version-value">
                {monitor.installedVersion}
                {monitor.arch ? ` · linux/${monitor.arch}` : ""}
              </span>
            </PrefRow>
            <PrefRow label={m.rows.storage}>
              <span className="text-xs text-fg-2 tabular-nums">
                {m.storageSummary(
                  formatBytes(monitor.storageBytes ?? 0),
                  formatBytes(monitor.budgetBytes),
                  monitor.retentionDays
                )}
              </span>
            </PrefRow>
          </>
        )}

        {sampleLine && sample && (
          <PrefRow
            label={m.rows.latestSample}
            hint={`${sample.source === "probe" ? m.sampleSourceProbe : m.sampleSourceSsh} · ${formatRelative(sample.collectedAt)}`}
          >
            <span className="font-mono text-xs text-fg-2 tabular-nums" data-testid="monitor-sample-value">
              {sampleLine}
            </span>
          </PrefRow>
        )}

        {monitor.state === "disabled" && monitor.historyPreserved && (
          <PrefRow label={m.rows.history} hint={m.historyPreservedHint}>
            <Button
              variant="ghost"
              size="sm"
              className="text-destructive hover:text-destructive"
              disabled={!verified || isBusy}
              onClick={() => setConfirmPurge(true)}
              data-testid="monitor-purge-history-btn"
            >
              <Trash2Icon data-icon="inline-start" />
              {m.actions.purgeHistory}
            </Button>
          </PrefRow>
        )}

        <ListNote icon={<InfoIcon aria-hidden />}>{m.zeroListenerNote}</ListNote>
      </ListGroup>

      <AlertDialog open={confirmUninstall} onOpenChange={setConfirmUninstall}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{m.uninstallDialog.title(asset.name)}</AlertDialogTitle>
            <AlertDialogDescription>{m.uninstallDialog.description}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{m.uninstallDialog.cancel}</AlertDialogCancel>
            <AlertDialogAction onClick={() => void runUninstall()} data-testid="monitor-confirm-uninstall">
              {m.uninstallDialog.confirm}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>

      <AlertDialog open={confirmPurge} onOpenChange={setConfirmPurge}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{m.purgeDialog.title(asset.name)}</AlertDialogTitle>
            <AlertDialogDescription>{m.purgeDialog.description}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{m.purgeDialog.cancel}</AlertDialogCancel>
            <AlertDialogAction
              variant="destructive"
              onClick={() => void runPurge()}
              data-testid="monitor-confirm-purge"
            >
              {m.purgeDialog.confirm}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  )
}
