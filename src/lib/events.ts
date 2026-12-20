// 唯一允许订阅后端事件的地方（PRD 7.3、7.8）：启动时订阅一次，分发到各 store
import { listen, type UnlistenFn } from "@tauri-apps/api/event"

import type {
  ActivityItem,
  BackupEvent,
  CompileStatus,
  CliSetupChangedEvent,
  ConnectionTestedEvent,
  Delivery,
  GuardStatus,
  Inclusion,
  MonitorAlertEvent,
  MonitorChangedEvent,
  MonitorLocateEvent,
  MonitorProgressEvent,
  ProbeFinishedEvent,
  ProbeProgressEvent,
  TrayConfirmMode,
  UpdateStatus,
} from "@/bindings"
import { useActivityStore } from "@/stores/activity"
import { useAssetStore } from "@/stores/assets"
import { useCliStore } from "@/stores/cli"
import { onBackedUp, onTrayConfirmMode } from "@/stores/backups"
import { useConnectionStore } from "@/stores/connection"
import { useDelegationStore } from "@/stores/delegation"
import { useDeliveryStore } from "@/stores/deliveries"
import { useGuardStore } from "@/stores/guard"
import { useHubStore } from "@/stores/hub"
import { useMemoryStore } from "@/stores/memory"
import { useMonitorStore } from "@/stores/monitor"
import { useNotesStore } from "@/stores/notes"
import { useOperationStore } from "@/stores/operations"
import { useProbeStore } from "@/stores/probe"
import { useProjectStore } from "@/stores/projects"
import { useRemoteStore } from "@/stores/remote"
import { useSkillStore } from "@/stores/skills"
import { useTaskStore } from "@/stores/tasks"
import { useUIStore } from "@/stores/ui"
import { useUpdateStore } from "@/stores/update"

export async function subscribeBackendEvents(): Promise<UnlistenFn> {
  const revisions = new Map<string, number>()
  const newer = (key: string, revision: number) => {
    if (revision <= (revisions.get(key) ?? 0)) return false
    revisions.set(key, revision)
    return true
  }
  const subscriptions = await Promise.allSettled([
    listen<ProbeProgressEvent>("probe://progress", (e) =>
      useProbeStore.getState()._onProgress(e.payload)
    ),
    listen<ProbeFinishedEvent>("probe://finished", (e) =>
      useProbeStore.getState()._onFinished(e.payload)
    ),
    listen<ConnectionTestedEvent>("connection://tested", (e) =>
      useConnectionStore.getState()._onTested(e.payload)
    ),
    listen<{ deliveries: Delivery[]; inclusions: Inclusion[] }>(
      "deliveries://changed",
      (e) => {
        useDeliveryStore.getState()._onChanged(e.payload)
        // Shared-directory changes affect physical copies only, never the resource choices.
      }
    ),
    listen<{ statuses: CompileStatus[] }>("compile://finished", (e) =>
      useSkillStore.getState()._onCompiled(e.payload.statuses)
    ),
    listen<{ statuses: GuardStatus[] }>("guard://changed", (e) =>
      useGuardStore.getState()._onChanged(e.payload.statuses)
    ),
    listen<{ assetId: string; count: number; denied: number }>(
      "operations://new",
      (e) => useOperationStore.getState()._onNew(e.payload.assetId)
    ),
    listen<{ assetId: string; count: number }>("notes://new", (e) =>
      useNotesStore.getState()._onNew(e.payload.assetId)
    ),
    listen<{ entryId: string; revision: number }>("memory://changed", ({ payload }) => {
      if (newer(`memory/${payload.entryId}`, payload.revision)) void useMemoryStore.getState().refresh()
    }),
    listen<{ taskId: string; revision: number }>("tasks://changed", ({ payload }) => {
      if (newer(`tasks/${payload.taskId}`, payload.revision)) {
        void useTaskStore.getState().refresh(payload.taskId === "*" ? undefined : payload.taskId)
      }
    }),
    listen<{ revision: number }>("remote://changed", ({ payload }) => {
      if (newer("remote", payload.revision)) void useRemoteStore.getState().refresh()
    }),
    listen<{ revision: number }>("hub://changed", ({ payload }) => {
      if (newer("hub", payload.revision)) void useHubStore.getState().refresh()
    }),
    listen<MonitorChangedEvent>("monitor://changed", ({ payload }) => {
      if (newer(`monitor/${payload.assetId}`, payload.revision)) {
        useMonitorStore.getState()._onChanged(payload.status)
      }
    }),
    listen<MonitorProgressEvent>("monitor://progress", ({ payload }) => {
      useMonitorStore.getState()._onProgress(payload)
    }),
    listen("monitor://endpoint", () => {
      void useMonitorStore.getState().loadEndpoints().catch(() => undefined)
    }),
    listen<MonitorAlertEvent>("monitor://alert", ({ payload }) => {
      if (newer("monitor/alerts", payload.revision)) {
        useMonitorStore.getState()._onAlerts(payload.alerts)
      }
    }),
    listen<MonitorLocateEvent>("monitor://locate-event", ({ payload }) => {
      useUIStore.getState().openHealthEvent(payload.assetId, payload.eventId, payload.observedAtMs)
    }),
    listen<{ revision: number }>("executors://changed", ({ payload }) => {
      if (newer("executors", payload.revision)) void useDelegationStore.getState().refresh()
    }),
    listen<{ projectId: string; revision: number }>("projects://changed", ({ payload }) => {
      if (newer(`projects/${payload.projectId}`, payload.revision)) {
        void useProjectStore.getState().refresh()
        void useMemoryStore.getState().refresh()
      }
    }),
    listen<{ item: ActivityItem }>("activity://new", (e) => {
      useActivityStore.getState()._onNew(e.payload.item)
      // 托盘里切换的档位（F-407）不经过前端，资源列表跟着刷新
      if (e.payload.item.kind === "mode") void useAssetStore.getState().refresh()
    }),
    listen<BackupEvent>("deliveries://backed-up", (e) => onBackedUp(e.payload)),
    listen<TrayConfirmMode>("tray://confirm-mode", (e) =>
      onTrayConfirmMode(e.payload.assetId)
    ),
    listen<CliSetupChangedEvent>("cli-setup://changed", (e) => useCliStore.getState()._onSetupChanged(e.payload)),
    listen<{ status: UpdateStatus }>("update://changed", (e) =>
      useUpdateStore.getState()._onChanged(e.payload.status)
    ),
  ])
  const offs = subscriptions.flatMap((subscription) =>
    subscription.status === "fulfilled" ? [subscription.value] : []
  )
  const failed = subscriptions.find(
    (subscription) => subscription.status === "rejected"
  )
  if (failed) {
    offs.forEach((off) => off())
    throw failed.reason
  }
  return () => offs.forEach((off) => off())
}
