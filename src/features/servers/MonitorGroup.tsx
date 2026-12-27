// P15a / P15b / P16b 服务器详情内的持续监测探针管理分组（PRD §6.2.1、§8.9，DESIGN.md）
import {
  ActivityIcon,
  AlertTriangleIcon,
  DownloadIcon,
  InfoIcon,
  RefreshCwIcon,
  ShieldAlertIcon,
  Trash2Icon,
} from "lucide-react"
import { useEffect, useState } from "react"

import type { ProbeServicePreference, ServerAsset, ServerMonitorStatus } from "@/bindings"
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
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { Spinner } from "@/components/ui/spinner"
import { toast } from "@/components/ui/toast"
import {
  classifyMonitorState,
  isProbeUpgradeAvailable,
  probeDegradationNotes,
  probeDiagnosticReason,
  sampleSummary,
  type MonitorDisplayKind,
} from "@/features/health/formatters"
import { copy } from "@/lib/copy"
import { formatBytes, formatDuration, formatRelative } from "@/lib/format"
import { useMonitorStore } from "@/stores/monitor"
import { useUIStore } from "@/stores/ui"
import { toastError } from "./actions"

function kindTone(kind: MonitorDisplayKind): DotTone {
  switch (kind) {
    case "running":
      return "ok"
    case "installing":
    case "sync-delayed":
    case "unverified-switch":
    case "stale":
      return "warn"
    case "failed":
    case "identity-mismatch":
      return "err"
    case "stopped":
    case "disabled":
      return "off"
  }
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
    dockerEventsEnabled: false,
    hubSyncEnabled: false,
    updatedAt: "",
  }
}

const HISTORY_LOOKBACK_MS = 7 * 86_400_000

export function MonitorGroup({ asset, embedded = false }: { asset: ServerAsset; embedded?: boolean }) {
  const stored = useMonitorStore((s) => s.byAssetId[asset.id])
  const history = useMonitorStore((s) => s.historyByAssetId[asset.id])
  const busy = useMonitorStore((s) => s.busyByAssetId[asset.id])
  const progress = useMonitorStore((s) => s.progressByAssetId[asset.id])
  const [confirmUninstall, setConfirmUninstall] = useState(false)
  const [confirmPurge, setConfirmPurge] = useState(false)

  useEffect(() => {
    if (!stored) {
      void useMonitorStore.getState().refreshOne(asset.id).catch(() => undefined)
    }
    const nowMs = Date.now()
    void useMonitorStore
      .getState()
      .loadHistory({
        assetId: asset.id,
        fromMs: nowMs - HISTORY_LOOKBACK_MS,
        toMs: nowMs,
        includeContainers: false,
        includeServices: true,
        includeEvents: true,
      })
      .catch(() => undefined)
  }, [asset.id, stored])

  const monitor = stored ?? defaultStatus(asset.id)
  const verified = Boolean(asset.connection.verified?.ok)
  const kind: MonitorDisplayKind = busy === "install" ? "installing" : classifyMonitorState(monitor)
  const isBusy = Boolean(busy) || monitor.state === "installing"
  const m = copy.monitor

  const refreshCachedHistory = () => {
    const nowMs = Date.now()
    return useMonitorStore
      .getState()
      .loadHistory({
        assetId: asset.id,
        fromMs: nowMs - HISTORY_LOOKBACK_MS,
        toMs: nowMs,
        includeContainers: false,
        includeServices: true,
        includeEvents: true,
      })
      .catch(() => undefined)
  }

  const openInstall = (servicePreference?: ProbeServicePreference) => {
    useMonitorStore.getState().openInstallDialog(asset.id, "install", servicePreference)
  }

  const runVerify = async (withRecover = false) => {
    try {
      if (withRecover) {
        const { verified: res, synced } = await useMonitorStore.getState().verifyAndRecover(asset.id)
        if (res.status.state === "running") {
          await refreshCachedHistory()
          toast.add({
            title: m.toast.verifiedRecovered(asset.name, synced?.recordsApplied ?? 0),
            type: "success",
          })
        } else if (res.status.state !== "unverified") {
          toast.add({ title: m.toast.verified(asset.name), type: "success" })
        }
      } else {
        const res = await useMonitorStore.getState().verify(asset.id)
        if (res.status.state === "running") {
          await refreshCachedHistory()
          toast.add({ title: m.toast.verified(asset.name), type: "success" })
        } else if (res.status.state !== "unverified") {
          toast.add({ title: m.toast.verified(asset.name), type: "success" })
        }
      }
    } catch (e) {
      toastError(e)
    }
  }

  const runSync = async () => {
    try {
      const res = await useMonitorStore.getState().sync({
        assetId: asset.id,
        mode: "incremental",
      })
      await refreshCachedHistory()
      toast.add({ title: m.toast.synced(asset.name, res.recordsApplied), type: "success" })
    } catch (e) {
      toastError(e)
    }
  }

  const runRetentionChange = async (nextDays: string | null) => {
    if (!nextDays) return
    const parsed = Number(nextDays)
    if (!Number.isFinite(parsed) || parsed === monitor.retentionDays) return
    try {
      const res = await useMonitorStore.getState().updatePolicy({
        assetId: asset.id,
        retentionDays: parsed,
      })
      if (!res.status.lastError) {
        await refreshCachedHistory()
        toast.add({ title: m.toast.policyUpdated(asset.name, res.status.retentionDays), type: "success" })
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
      if (res.status.state === "disabled" && !res.status.historyPreserved) {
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
  const sampleLine = sample ? sampleSummary(sample) : null

  const coverage = monitor.coverage ?? history?.coverage
  const coverageSpanDays =
    coverage?.earliestAvailableMs != null && coverage?.latestAvailableMs != null
      ? Math.max(0, (coverage.latestAvailableMs - coverage.earliestAvailableMs) / 86_400_000)
      : null
  const syncedText = monitor.lastSyncedAt
    ? m.coverageSyncedAt(formatRelative(monitor.lastSyncedAt))
    : m.coverageNotSynced

  const recentEvents = history?.events ?? []
  const recentGaps = history?.gaps ?? []
  const latestEvent = recentEvents.length > 0 ? recentEvents[recentEvents.length - 1] : null

  const headerAction = verified ? (
    <Button
      variant="ghost"
      size="sm"
      disabled={isBusy}
      onClick={() => void (monitor.installedVersion ? runVerify(kind === "sync-delayed") : runSnapshot())}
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

  const retentionStr = String(monitor.retentionDays || 30)
  const diagReason = probeDiagnosticReason(monitor)
  const upgradeAvailable = isProbeUpgradeAvailable(monitor.installedVersion, monitor.targetVersion)
  const degradationNotes = probeDegradationNotes(monitor)

  const statusText =
    kind === "installing"
      ? progress
        ? `${m.stateLabel.installing} ${progress.stepIndex + 1}/${progress.totalSteps}`
        : m.stateLabel.installing
      : kind === "identity-mismatch"
        ? m.identityMismatchTitle
        : kind === "sync-delayed"
          ? m.syncDelayedTitle
          : m.stateLabel[monitor.state]

  const statusHint =
    !verified
      ? m.needVerifyHint
      : kind === "installing"
        ? (progress ? (m.stageLabel[progress.stage] ?? progress.stage) : m.dialog.installDescription)
        : kind === "identity-mismatch"
          ? m.identityMismatchHint
          : kind === "sync-delayed"
            ? m.syncDelayedHint(monitor.lastSyncedAt ? formatRelative(monitor.lastSyncedAt) : undefined, diagReason)
            : kind === "unverified-switch"
              ? m.unverifiedSwitchHint
              : monitor.state === "disabled"
                ? m.toggleHint
                : monitor.lastVerifiedAt
                  ? `最近核实于 ${formatRelative(monitor.lastVerifiedAt)}`
                  : undefined

  const errStage = monitor.lastError?.step
    ? (m.stageLabel[monitor.lastError.step] ?? monitor.lastError.step)
    : undefined

  const showZeroListenerNote =
    !embedded ||
    Boolean(monitor.installedVersion || monitor.lastError || sampleLine || monitor.historyPreserved)

  const monitorBody = (
    <>
      <PrefRow
        label={
          <span className="inline-flex items-center gap-1.5" data-testid="monitor-status-label">
            <StatusDot tone={kindTone(kind)} />
            <span>{embedded ? `${m.groupTitle} · ${statusText}` : statusText}</span>
          </span>
        }
        hint={statusHint}
      >
        <div className="flex flex-wrap items-center justify-end gap-1.5">
          {embedded && (kind === "disabled" || kind === "running" || kind === "stale" || kind === "stopped") && headerAction}
          {embedded && kind === "failed" && monitor.installedVersion && headerAction}
          {kind === "installing" && (
            <Button
              variant="secondary"
              size="sm"
              onClick={() => openInstall()}
              data-testid="monitor-progress-btn"
            >
              <Spinner data-icon="inline-start" aria-hidden />
              {m.dialog.viewProgress}
            </Button>
          )}
          {kind === "disabled" && (
            <Button
              size="sm"
              disabled={!verified || isBusy}
              onClick={() => openInstall("system-preferred")}
              data-testid="monitor-install-btn"
            >
              <ActivityIcon data-icon="inline-start" />
              {m.actions.enable}
            </Button>
          )}
          {(kind === "running" || kind === "stale") && (
            <>
              <Button
                variant="secondary"
                size="sm"
                disabled={!verified || isBusy}
                onClick={() => void runSync()}
                data-testid="monitor-sync-btn"
              >
                {busy === "sync" ? (
                  <Spinner data-icon="inline-start" aria-hidden />
                ) : (
                  <DownloadIcon data-icon="inline-start" />
                )}
                {m.actions.sync}
              </Button>
              <Button
                variant="secondary"
                size="sm"
                disabled={isBusy}
                onClick={() => void runStop()}
                data-testid="monitor-stop-btn"
              >
                {busy === "stop" && <Spinner data-icon="inline-start" aria-hidden />}
                {m.actions.stop}
              </Button>
              <Button
                variant="ghost"
                size="sm"
                disabled={isBusy}
                onClick={() => setConfirmUninstall(true)}
                data-testid="monitor-uninstall-btn"
              >
                {m.actions.uninstall}
              </Button>
            </>
          )}
          {kind === "stopped" && (
            <>
              <Button
                size="sm"
                disabled={!verified || isBusy}
                onClick={() => openInstall(monitor.serviceScope === "user" ? "user-only" : "system-preferred")}
                data-testid="monitor-resume-btn"
              >
                {m.actions.resume}
              </Button>
              <Button
                variant="ghost"
                size="sm"
                disabled={isBusy}
                onClick={() => setConfirmUninstall(true)}
                data-testid="monitor-uninstall-btn"
              >
                {m.actions.uninstall}
              </Button>
            </>
          )}
          {kind === "identity-mismatch" && (
            <Button
              variant="secondary"
              size="sm"
              disabled={!verified || isBusy}
              onClick={() => void runVerify(false)}
              data-testid="monitor-verify-btn"
            >
              {busy === "verify" && <Spinner data-icon="inline-start" aria-hidden />}
              {m.actions.reverifyConnection}
            </Button>
          )}
          {(kind === "sync-delayed" || kind === "unverified-switch") && (
            <>
              <Button
                size="sm"
                disabled={!verified || isBusy}
                onClick={() => void runVerify(true)}
                data-testid="monitor-verify-btn"
              >
                {busy === "verify" || busy === "sync" ? (
                  <Spinner data-icon="inline-start" aria-hidden />
                ) : (
                  <RefreshCwIcon data-icon="inline-start" />
                )}
                {m.actions.verify}
              </Button>
              {monitor.installedVersion && (
                <Button
                  variant="ghost"
                  size="sm"
                  disabled={!verified || isBusy}
                  onClick={() => void runSnapshot()}
                  data-testid="monitor-snapshot-fallback-btn"
                >
                  {busy === "snapshot" && <Spinner data-icon="inline-start" aria-hidden />}
                  {m.actions.refreshSnapshot}
                </Button>
              )}
            </>
          )}
          {kind === "failed" && (
            <>
              <Button
                size="sm"
                disabled={!verified || isBusy}
                onClick={() => openInstall("system-preferred")}
                data-testid="monitor-retry-btn"
              >
                {m.actions.retry}
              </Button>
              {embedded && !monitor.installedVersion ? (
                headerAction
              ) : (
                <Button
                  variant="secondary"
                  size="sm"
                  disabled={!verified || isBusy}
                  onClick={() => void runSnapshot()}
                  data-testid="monitor-snapshot-fallback-btn"
                >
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
              <span>
                {errStage ? `${errStage}：${m.error[monitor.lastError.code]}` : m.error[monitor.lastError.code]}
              </span>
            </span>
          }
          hint={
            <span className="flex flex-col gap-0.5">
              {diagReason && <span>{diagReason}</span>}
              <span className="font-mono text-[11px] text-muted-foreground tabular-nums">
                {[
                  monitor.lastError.code,
                  monitor.lastError.durationMs != null && formatDuration(monitor.lastError.durationMs),
                ]
                  .filter(Boolean)
                  .join(" · ")}
              </span>
            </span>
          }
        >
          <div className="flex flex-wrap items-center justify-end gap-1.5">
            {monitor.lastError.code === "permission-denied" && verified && (
              <Button
                variant="secondary"
                size="sm"
                disabled={isBusy}
                onClick={() => openInstall("user-only")}
                data-testid="monitor-install-user-btn"
              >
                {m.actions.installUser}
              </Button>
            )}
            <Button
              variant="ghost"
              size="sm"
              onClick={() => useUIStore.getState().setActivityLogOpen(true)}
              data-testid="monitor-open-log-btn"
            >
              {m.dialog.viewActivityLog}
            </Button>
          </div>
        </PrefRow>
      )}

      {monitor.installedVersion && (
        <>
          <PrefRow
            label={m.rows.runtime}
            hint={
              degradationNotes.length > 0 ? (
                <span className="flex flex-col gap-0.5">
                  <span>{m.persistenceLabel[monitor.persistence]}</span>
                  {degradationNotes.map((note) => (
                    <span key={note} data-testid="monitor-degradation-note">
                      {note}
                    </span>
                  ))}
                </span>
              ) : (
                m.persistenceLabel[monitor.persistence]
              )
            }
          >
            <span className="text-xs text-fg-2" data-testid="monitor-scope-value">
              {m.scopeLabel[monitor.serviceScope]}
              {monitor.runningUser ? ` · ${monitor.runningUser}` : ""}
            </span>
          </PrefRow>
          <PrefRow
            label={m.rows.version}
            hint={
              upgradeAvailable && monitor.installedVersion && monitor.targetVersion
                ? m.upgradeRowHint(monitor.installedVersion, monitor.targetVersion)
                : undefined
            }
          >
            <div className="flex flex-wrap items-center justify-end gap-2">
              <span className="font-mono text-xs text-fg-2 tabular-nums" data-testid="monitor-version-value">
                {monitor.installedVersion}
                {monitor.arch ? ` · linux/${monitor.arch}` : ""}
              </span>
              {upgradeAvailable && monitor.targetVersion && verified && !isBusy && (
                <Button
                  variant="secondary"
                  size="xs"
                  onClick={() => openInstall(monitor.serviceScope === "user" ? "user-only" : "system-preferred")}
                  data-testid="monitor-upgrade-btn"
                >
                  {m.upgradeAction(monitor.targetVersion)}
                </Button>
              )}
            </div>
          </PrefRow>
          <PrefRow label={m.rows.storage}>
            <span className="text-xs text-fg-2 tabular-nums" data-testid="monitor-storage-value">
              {m.storageSummary(
                formatBytes(monitor.storageBytes ?? 0),
                formatBytes(monitor.budgetBytes),
                monitor.retentionDays
              )}
            </span>
          </PrefRow>
          <PrefRow label={m.rows.retention} hint={m.retentionHint}>
            <Select
              value={retentionStr}
              onValueChange={(val) => void runRetentionChange(val)}
              disabled={!verified || isBusy || monitor.state !== "running"}
            >
              <SelectTrigger size="sm" className="min-w-24 text-xs" data-testid="monitor-retention-select">
                <SelectValue>{m.retentionDaysLabel(monitor.retentionDays || 30)}</SelectValue>
              </SelectTrigger>
              <SelectContent align="end">
                {m.retentionOptions.map((days) => (
                  <SelectItem key={days} value={String(days)} data-testid={`monitor-retention-opt-${days}`}>
                    {m.retentionDaysLabel(days)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </PrefRow>
          {coverageSpanDays != null && (
            <PrefRow label={m.rows.coverage}>
              <span className="text-xs text-fg-2 tabular-nums" data-testid="monitor-coverage-value">
                {m.coverageSummary(m.coverageSpanDays(coverageSpanDays), syncedText)}
              </span>
            </PrefRow>
          )}
          {coverage?.trimmedByBudget && (
            <PrefRow
              warn
              label={
                <span className="inline-flex items-center gap-1.5" data-testid="monitor-budget-trimmed-row">
                  <AlertTriangleIcon className="size-3.5 shrink-0" aria-hidden />
                  <span>{m.budgetTrimmedNotice}</span>
                </span>
              }
            />
          )}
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

      {(recentEvents.length > 0 || recentGaps.length > 0) && (
        <PrefRow
          warn={recentEvents.some((e) => e.severity === "critical")}
          label={m.rows.recentEvents}
          hint={
            latestEvent
              ? `${m.eventKindLabel[latestEvent.kind]}（${latestEvent.subjectId}）· ${formatRelative(latestEvent.observedAt)}`
              : undefined
          }
        >
          <span className="text-xs text-fg-2 tabular-nums" data-testid="monitor-events-summary-value">
            {m.eventSummary(recentEvents.length, recentGaps.length)}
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

      {showZeroListenerNote && <ListNote icon={<InfoIcon aria-hidden />}>{m.zeroListenerNote}</ListNote>}
    </>
  )

  return (
    <>
      {embedded ? (
        <div id="detail-monitor" className="divide-y divide-line-2">
          {monitorBody}
        </div>
      ) : (
        <ListGroup id="detail-monitor" title={m.groupTitle} action={headerAction}>
          {monitorBody}
        </ListGroup>
      )}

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
