// P15c 未读异常告警条与 Windows 系统通知偏好设置弹窗（PRD §6.2.1、§8.9 #5）
import { AlertTriangleIcon, BellIcon, BellOffIcon, CheckIcon, CrosshairIcon } from "lucide-react"

import type { MonitorAlert, MonitorAlertPrefs } from "@/bindings"
import { PrefRow } from "@/components/app/SettingsList"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { Switch } from "@/components/ui/switch"
import { copy } from "@/lib/copy"
import { formatRelative } from "@/lib/format"
import { useMonitorStore } from "@/stores/monitor"
import { useUIStore } from "@/stores/ui"

export function HealthAlertsBar({
  alerts,
  prefs,
}: {
  alerts: MonitorAlert[]
  prefs: MonitorAlertPrefs
}) {
  const unread = alerts.filter((a) => !a.acknowledged)
  const osDisabled = !prefs.osNotificationsAvailable
  const aCopy = copy.health.alerts

  if (unread.length === 0 && !osDisabled) return null

  return (
    <div className="mb-3 space-y-2" data-testid="health-alerts-bar">
      {osDisabled && (
        <div
          className="flex items-center gap-2 rounded-list border border-warning/35 bg-warning/5 px-3 py-2 text-xs text-foreground"
          data-testid="health-os-notify-disabled-banner"
        >
          <BellOffIcon className="size-3.5 shrink-0 text-warning" aria-hidden />
          <span>{aCopy.osDisabledNotice}</span>
        </div>
      )}

      {unread.length > 0 && (
        <div className="overflow-hidden rounded-list border border-line bg-card">
          <div className="flex items-center justify-between gap-2 border-b border-line-2 bg-warning/5 px-3.5 py-2">
            <div className="flex items-center gap-1.5 text-[13px] font-medium text-foreground">
              <AlertTriangleIcon className="size-3.5 text-warning" aria-hidden />
              <span>{aCopy.bannerTitle(unread.length)}</span>
            </div>
            <Button
              variant="ghost"
              size="sm"
              onClick={() => void useMonitorStore.getState().ackAllAlerts()}
              data-testid="health-ack-all-btn"
            >
              <CheckIcon data-icon="inline-start" />
              {aCopy.ackAll}
            </Button>
          </div>
          <div className="divide-y divide-line-2">
            {unread.slice(0, 3).map((alert) => (
              <div key={alert.id} className="flex flex-wrap items-center justify-between gap-2 px-3.5 py-2.5">
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-1.5 text-[13px] font-medium text-foreground">
                    <span>{alert.assetName}</span>
                    <span className="text-muted-foreground">·</span>
                    <span>{copy.monitor.eventKindLabel[alert.kind]}</span>
                    {alert.isBackfillSummary && (
                      <Badge variant="warning">{aCopy.backfillBadge(alert.count)}</Badge>
                    )}
                    {!alert.isBackfillSummary && alert.count > 1 && (
                      <Badge variant="secondary">{aCopy.coalescedBadge(alert.count)}</Badge>
                    )}
                    {alert.isRecovery && <Badge variant="success">{aCopy.recoveryBadge}</Badge>}
                  </div>
                  <div className="mt-0.5 text-xs text-muted-foreground tabular-nums">
                    {alert.summary} · {formatRelative(alert.observedAt)}
                  </div>
                </div>
                <div className="flex shrink-0 items-center gap-1.5">
                  <Button
                    variant="secondary"
                    size="sm"
                    data-testid={`health-alert-locate-${alert.id}`}
                    onClick={() => {
                      useUIStore.getState().openHealthEvent(alert.assetId, alert.eventId, alert.observedAtMs)
                      void useMonitorStore.getState().ackAlert(alert.id)
                    }}
                  >
                    <CrosshairIcon data-icon="inline-start" />
                    {aCopy.locate}
                  </Button>
                  <Button
                    variant="ghost"
                    size="sm"
                    onClick={() => void useMonitorStore.getState().ackAlert(alert.id)}
                  >
                    {aCopy.ack}
                  </Button>
                </div>
              </div>
            ))}
          </div>
        </div>
      )}
    </div>
  )
}

export function HealthAlertPrefsDialog({
  open,
  onOpenChange,
  prefs,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  prefs: MonitorAlertPrefs
}) {
  const aCopy = copy.health.alerts
  const update = (patch: Partial<MonitorAlertPrefs>) => {
    void useMonitorStore.getState().updateAlertPrefs(patch)
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-lg">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <BellIcon className="size-4" aria-hidden />
            {aCopy.prefsTitle}
          </DialogTitle>
          <DialogDescription>{aCopy.prefsHint}</DialogDescription>
        </DialogHeader>
        <div className="overflow-hidden rounded-list border border-line bg-card divide-y divide-line-2">
          <PrefRow label={aCopy.prefsTitle} labelFor="health-notify-enabled">
            <Switch
              id="health-notify-enabled"
              checked={prefs.enabled}
              onCheckedChange={(enabled) => update({ enabled })}
            />
          </PrefRow>
          <PrefRow label={aCopy.notifyRecovery} labelFor="health-notify-recovery">
            <Switch
              id="health-notify-recovery"
              checked={prefs.notifyRecovery}
              disabled={!prefs.enabled}
              onCheckedChange={(notifyRecovery) => update({ notifyRecovery })}
            />
          </PrefRow>
          <PrefRow label={aCopy.backfillSummary} labelFor="health-notify-backfill">
            <Switch
              id="health-notify-backfill"
              checked={prefs.backfillSummaryEnabled}
              disabled={!prefs.enabled}
              onCheckedChange={(backfillSummaryEnabled) => update({ backfillSummaryEnabled })}
            />
          </PrefRow>
          {!prefs.osNotificationsAvailable && (
            <PrefRow warn label={aCopy.osDisabledNotice} />
          )}
        </div>
      </DialogContent>
    </Dialog>
  )
}
