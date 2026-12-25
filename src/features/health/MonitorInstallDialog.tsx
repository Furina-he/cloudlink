// P16b 共用持续监测安装确认、进度与设置弹窗（PRD §6.2.1、§6.5，DESIGN.md）
// 新建服务器、资源详情、运行状况卡片和主机详情四个入口共用此弹窗，关闭弹窗后安装可在后台继续。
import { CheckIcon, CircleIcon, ShieldAlertIcon } from "lucide-react"
import { useState } from "react"

import type { ProbeServicePreference, ServerAsset } from "@/bindings"
import { PrefRow } from "@/components/app/SettingsList"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { Spinner } from "@/components/ui/spinner"
import { toast } from "@/components/ui/toast"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { toastError } from "@/features/servers/actions"
import { copy } from "@/lib/copy"
import { formatDuration, formatRelative } from "@/lib/format"
import { cn } from "@/lib/utils"
import { useAssetStore } from "@/stores/assets"
import { useMonitorStore } from "@/stores/monitor"
import { useUIStore } from "@/stores/ui"
import {
  isProbeUpgradeAvailable,
  probeDegradationNotes,
  probeDiagnosticReason,
  rangeWindowMs,
} from "./formatters"

const FALLBACK_RETENTION_DAYS = 30

export function MonitorInstallDialog() {
  const dialog = useMonitorStore((s) => s.dialog)
  const asset = useAssetStore((s) => (dialog ? s.byId[dialog.assetId] : undefined))
  const server = asset?.type === "vps" ? (asset as ServerAsset) : undefined
  const monitor = useMonitorStore((s) => (dialog ? s.byAssetId[dialog.assetId] : undefined))
  const busy = useMonitorStore((s) => (dialog ? s.busyByAssetId[dialog.assetId] : undefined))
  const progress = useMonitorStore((s) => (dialog ? s.progressByAssetId[dialog.assetId] : undefined))

  const dialogKey = dialog ? `${dialog.assetId}:${dialog.mode}:${dialog.servicePreference ?? ""}` : ""
  const currentRetentionDays =
    typeof monitor?.retentionDays === "number" && Number.isFinite(monitor.retentionDays) && monitor.retentionDays > 0
      ? monitor.retentionDays
      : FALLBACK_RETENTION_DAYS
  const retentionChoices = (copy.monitor.retentionOptions as readonly number[]).includes(currentRetentionDays)
    ? [...copy.monitor.retentionOptions]
    : [...copy.monitor.retentionOptions, currentRetentionDays].sort((a, b) => a - b)
  const defaultPref: ProbeServicePreference =
    dialog?.servicePreference ?? (monitor?.serviceScope === "user" ? "user-only" : "system-preferred")

  const [draft, setDraft] = useState<{
    key: string
    retentionDays: number
    servicePreference: ProbeServicePreference
  } | null>(null)

  const retentionDays = draft?.key === dialogKey ? draft.retentionDays : currentRetentionDays
  const servicePreference = draft?.key === dialogKey ? draft.servicePreference : defaultPref

  const setRetentionDays = (nextDays: number) =>
    setDraft({ key: dialogKey, retentionDays: nextDays, servicePreference })
  const setServicePreference = (nextPref: ProbeServicePreference) =>
    setDraft({ key: dialogKey, retentionDays, servicePreference: nextPref })

  const open = Boolean(dialog && server)
  const installing = busy === "install" || monitor?.state === "installing"
  const savingPolicy = busy === "policy"
  const verifying = busy === "verify" || busy === "sync"
  // P16b: 固定打开弹窗时的操作意图，避免后台刷新把状态变为 unverified 后把「保存设置」悄悄变成「重新安装」
  const isSettings = dialog?.mode === "settings"
  const settingsBlocked = isSettings && monitor?.state !== "running"
  const isRetry = !isSettings && monitor?.state === "failed"
  const d = copy.monitor.dialog
  const m = copy.monitor

  const title = !server
    ? d.installTitle
    : installing
      ? d.installingTitle(server.name)
      : isSettings
        ? d.settingsTitle
        : isRetry
          ? d.retryTitle
          : d.installTitle

  const close = () => useMonitorStore.getState().closeInstallDialog()

  const refreshHistoryFor = (assetId: string) => {
    const range = useUIStore.getState().healthRange
    return useMonitorStore
      .getState()
      .loadHistory({
        assetId,
        ...rangeWindowMs(range),
        includeContainers: true,
        includeServices: true,
        includeEvents: true,
      })
      .catch(() => undefined)
  }

  const handleVerifyFromSettings = async () => {
    if (!server) return
    const assetId = server.id
    const serverName = server.name
    try {
      const { verified: vRes, synced } = await useMonitorStore.getState().verifyAndRecover(assetId)
      if (vRes.status.state === "running") {
        void refreshHistoryFor(assetId)
        toast.add({
          title: m.toast.verifiedRecovered(serverName, synced?.recordsApplied ?? 0),
          type: "success",
        })
      } else if (vRes.status.lastError) {
        toast.add({ title: m.error[vRes.status.lastError.code], type: "warning" })
      }
    } catch (e) {
      toastError(e)
    }
  }

  const handleConfirm = async () => {
    if (!dialog || !server) return
    const assetId = server.id
    const serverName = server.name
    if (isSettings) {
      if (settingsBlocked) {
        await handleVerifyFromSettings()
        return
      }
      // 配置未发生变化时跳过写入，避免无意义的 SetPolicy 和探针清理任务
      if (monitor?.retentionDays === retentionDays) {
        close()
        return
      }
      try {
        const res = await useMonitorStore.getState().updatePolicy({
          assetId,
          retentionDays,
        })
        if (!res.status.lastError) {
          void refreshHistoryFor(assetId)
          toast.add({ title: m.toast.policyUpdated(serverName, res.status.retentionDays), type: "success" })
          if (useMonitorStore.getState().dialog?.assetId === assetId) close()
        }
      } catch (e) {
        toastError(e)
      }
      return
    }

    try {
      const res = await useMonitorStore.getState().install({
        assetId,
        servicePreference,
        retentionDays,
        budgetMib: Math.max(32, Math.round((monitor?.budgetBytes || 128 * 1024 * 1024) / (1024 * 1024))),
      })
      const stillOpen = useMonitorStore.getState().dialog?.assetId === assetId
      if (res.status.state === "running" && !res.status.lastError) {
        void refreshHistoryFor(assetId)
        toast.add({ title: m.toast.installed(serverName), type: "success" })
        if (stillOpen) close()
      } else if (res.status.lastError?.rolledBack) {
        toast.add({ title: m.toast.rolledBack(serverName), type: "warning" })
        if (stillOpen) close()
      } else if (res.status.lastError) {
        const stageText = res.status.lastError.step
          ? (m.stageLabel[res.status.lastError.step] ?? res.status.lastError.step)
          : undefined
        toast.add({
          title: stageText ? `${m.stateLabel[res.status.state]} · ${stageText}` : m.stateLabel[res.status.state],
          description: m.error[res.status.lastError.code],
          type: "warning",
        })
      }
    } catch (e) {
      toastError(e)
    }
  }

  const activeIdx = progress?.stepIndex ?? 0
  const lastErr = monitor?.lastError
  const failedStageText = lastErr?.step ? (m.stageLabel[lastErr.step] ?? lastErr.step) : undefined
  const diagReason = probeDiagnosticReason(monitor)
  const upgradeAvailable = isProbeUpgradeAvailable(monitor?.installedVersion, monitor?.targetVersion)
  const degradationNotes = probeDegradationNotes(monitor)

  return (
    <Dialog open={open} onOpenChange={(next) => !next && close()}>
      <DialogContent
        variant="editor"
        className="w-[min(540px,calc(100vw-2rem))] sm:max-w-[540px]"
        data-testid="monitor-install-dialog"
      >
        <DialogHeader className="shrink-0 border-b border-line-2 px-5 py-3.5 pr-11">
          <DialogTitle variant="editor">{title}</DialogTitle>
        </DialogHeader>

        <div className="min-h-0 flex-1 overflow-y-auto p-4" data-testid="monitor-dialog-body">
          {installing ? (
            <div
              className="divide-y divide-line-2 rounded-list border border-line bg-card"
              role="status"
              data-testid="monitor-install-steps"
            >
              {m.installSteps.map((step, index) => {
                const done = index < activeIdx
                const current = index === activeIdx
                return (
                  <div
                    key={step.id}
                    className={cn(
                      "flex items-center gap-2.5 px-3.5 py-2.5 text-[13px]",
                      done && "text-foreground",
                      current && "font-medium text-foreground",
                      !done && !current && "text-muted-foreground"
                    )}
                    data-testid={`monitor-step-${step.id}`}
                    data-step-state={done ? "done" : current ? "active" : "pending"}
                  >
                    <span className="grid size-4 shrink-0 place-items-center">
                      {done ? (
                        <CheckIcon className="size-3.5 text-success" aria-hidden />
                      ) : current ? (
                        <Spinner className="size-3.5" aria-hidden />
                      ) : (
                        <CircleIcon className="size-2.5 text-faint" aria-hidden />
                      )}
                    </span>
                    <span>{step.label}</span>
                  </div>
                )
              })}
            </div>
          ) : server ? (
            <div className="divide-y divide-line-2 rounded-list border border-line bg-card">
              <PrefRow
                label={server.name}
                hint={
                  <span className="flex flex-col gap-0.5">
                    <span>
                      {isSettings
                        ? d.settingsDescription(
                            m.scopeLabel[monitor?.serviceScope ?? "none"],
                            monitor?.lastSampleAt
                              ? copy.health.card.observed(formatRelative(monitor.lastSampleAt))
                              : copy.health.sourceLabel.none
                          )
                        : d.installDescription}
                    </span>
                    {isSettings &&
                      degradationNotes.map((note) => (
                        <span key={note} data-testid="monitor-dialog-degradation">
                          {note}
                        </span>
                      ))}
                  </span>
                }
              />
              {isSettings && upgradeAvailable && monitor?.installedVersion && monitor?.targetVersion && !settingsBlocked && (
                <PrefRow
                  label={m.upgradeRowTitle}
                  hint={m.upgradeRowHint(monitor.installedVersion, monitor.targetVersion)}
                >
                  <Button
                    variant="secondary"
                    size="sm"
                    disabled={savingPolicy || verifying || !server.connection.verified?.ok}
                    onClick={() =>
                      useMonitorStore
                        .getState()
                        .openInstallDialog(server.id, "install", monitor.serviceScope === "user" ? "user-only" : "system-preferred")
                    }
                    data-testid="monitor-dialog-upgrade-btn"
                  >
                    {m.upgradeAction(monitor.targetVersion)}
                  </Button>
                </PrefRow>
              )}
              {settingsBlocked && (
                <PrefRow
                  warn
                  label={
                    <span className="inline-flex items-center gap-1.5" data-testid="monitor-dialog-state-changed">
                      <ShieldAlertIcon className="size-3.5 shrink-0" aria-hidden />
                      <span>{d.settingsStateChangedTitle(m.stateLabel[monitor?.state ?? "unverified"])}</span>
                    </span>
                  }
                  hint={d.settingsStateChangedHint}
                />
              )}
              {lastErr && (
                <PrefRow
                  warn
                  label={
                    <span className="inline-flex items-center gap-1.5" data-testid="monitor-dialog-error">
                      <ShieldAlertIcon className="size-3.5 shrink-0" aria-hidden />
                      <span>{failedStageText ? d.lastAttemptLabel(failedStageText) : m.stateLabel[monitor?.state ?? "failed"]}</span>
                    </span>
                  }
                  hint={
                    <span className="flex flex-col gap-1">
                      <span>{diagReason ? `${diagReason} · ${m.error[lastErr.code]}` : m.error[lastErr.code]}</span>
                      <span className="font-mono text-[11px] text-muted-foreground tabular-nums">
                        {[lastErr.code, lastErr.durationMs != null && formatDuration(lastErr.durationMs)]
                          .filter(Boolean)
                          .join(" · ")}
                      </span>
                    </span>
                  }
                >
                  <Button
                    variant="ghost"
                    size="xs"
                    onClick={() => {
                      close()
                      useUIStore.getState().setActivityLogOpen(true)
                    }}
                    data-testid="monitor-dialog-open-log"
                  >
                    {d.viewActivityLog}
                  </Button>
                </PrefRow>
              )}
              <PrefRow label={d.samplingTitle} hint={d.samplingDesc} />
              <PrefRow label={d.retentionTitle} hint={d.retentionDesc}>
                <ToggleGroup
                  variant="segmented"
                  size="segmented"
                  spacing={0}
                  aria-label={d.retentionTitle}
                  value={[String(retentionDays)]}
                  onValueChange={(next) => {
                    if (next[0]) setRetentionDays(Number(next[0]))
                  }}
                  data-testid="monitor-dialog-retention"
                >
                  {retentionChoices.map((days) => (
                    <ToggleGroupItem
                      key={days}
                      value={String(days)}
                      className="px-2.5"
                      data-testid={`monitor-dialog-days-${days}`}
                    >
                      {m.retentionDaysLabel(days)}
                    </ToggleGroupItem>
                  ))}
                </ToggleGroup>
              </PrefRow>
              {!isSettings && (
                <PrefRow label={d.scopeTitle} hint={d.scopeDesc}>
                  <ToggleGroup
                    variant="segmented"
                    size="segmented"
                    spacing={0}
                    aria-label={d.scopeTitle}
                    value={[servicePreference]}
                    onValueChange={(next) => {
                      if (next[0]) setServicePreference(next[0] as ProbeServicePreference)
                    }}
                    data-testid="monitor-dialog-scope"
                  >
                    <ToggleGroupItem
                      value="system-preferred"
                      className="rounded-control! px-2.5 text-xs"
                      data-testid="monitor-dialog-scope-system"
                    >
                      {d.scopeSystem}
                    </ToggleGroupItem>
                    <ToggleGroupItem
                      value="user-only"
                      className="rounded-control! px-2.5 text-xs"
                      data-testid="monitor-dialog-scope-user"
                    >
                      {d.scopeUser}
                    </ToggleGroupItem>
                  </ToggleGroup>
                </PrefRow>
              )}
            </div>
          ) : null}
        </div>

        <DialogFooter className="mx-0 mb-0 shrink-0 rounded-none border-t border-line-2 bg-card px-5 py-3">
          {installing ? (
            <Button onClick={close} data-testid="monitor-dialog-background-btn">
              {d.backgroundBtn}
            </Button>
          ) : (
            <>
              <Button variant="ghost" onClick={close} disabled={savingPolicy || verifying} data-testid="monitor-dialog-cancel-btn">
                {d.cancel}
              </Button>
              <Button
                onClick={() => void handleConfirm()}
                disabled={savingPolicy || verifying || !server?.connection.verified?.ok}
                data-testid="monitor-dialog-confirm-btn"
              >
                {(savingPolicy || verifying) && <Spinner data-icon="inline-start" aria-hidden />}
                {settingsBlocked
                  ? verifying
                    ? d.verifyingText
                    : m.actions.verify
                  : isSettings
                    ? d.confirmSettings
                    : isRetry
                      ? d.confirmRetry
                      : d.confirmInstall}
              </Button>
            </>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
