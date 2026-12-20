import { CircleXIcon } from "lucide-react"
import { useEffect, type ComponentType } from "react"
import { useHotkeys } from "react-hotkeys-hook"

import { AppHeader, AppSidebar } from "@/components/app/AppHeader"
import { CommandMenu } from "@/components/app/CommandMenu"
import { UpdateDialog } from "@/components/app/UpdateDialog"
import { Alert, AlertAction, AlertDescription, AlertTitle } from "@/components/ui/alert"
import { Button } from "@/components/ui/button"
import { ActivityView } from "@/features/activity/ActivityView"
import { AgentsView } from "@/features/agents/AgentsView"
import { GuardDialogs } from "@/features/agents/GuardDialogs"
import { HealthView } from "@/features/health/HealthView"
import { MonitorInstallDialog } from "@/features/health/MonitorInstallDialog"
import { MemoryView } from "@/features/memory/MemoryView"
import { serverActions } from "@/features/servers/actions"
import { HostKeyDialog } from "@/features/servers/HostKeyDialog"
import { ImportDialog } from "@/features/servers/ImportDialog"
import { ServerActionDialogs } from "@/features/servers/ServerActionDialogs"
import { ServersView } from "@/features/servers/ServersView"
import { ActivityLogSheet, SettingsView } from "@/features/settings/SettingsView"
import { copy, ipcErrorText, type ViewId } from "@/lib/copy"
import { HOTKEY_OPTIONS, HOTKEYS, isModalOpen, SINGLE_KEY_OPTIONS, VIEW_BY_DIGIT } from "@/lib/hotkeys"
import { cn } from "@/lib/utils"
import { useDeliveryStore } from "@/stores/deliveries"
import { useGuardStore } from "@/stores/guard"
import { useMemoryStore } from "@/stores/memory"
import { syncTrayCopy } from "@/stores/backups"
import { loadAll, useLoadError } from "@/stores/load"
import { useNotesStore } from "@/stores/notes"
import { useTaskStore } from "@/stores/tasks"
import { togglePreview, useUIStore } from "@/stores/ui"

const VIEW_COMPONENT: Record<ViewId, ComponentType<{ focusTitle: boolean }>> = {
  servers: ServersView,
  health: HealthView,
  agents: AgentsView,
  memory: MemoryView,
  activity: ActivityView,
  settings: SettingsView,
}

/** 任一数据源加载失败时，在视图上方给出错误和「重试」；内部错误追加「打开日志目录」（PRD 6.10） */
function LoadErrorAlert() {
  const error = useLoadError()
  if (!error) return null
  return (
    <Alert variant="destructive" className={cn("m-3 mb-0 w-auto", error.id === "internal" && "has-data-[slot=alert-action]:pr-52")}>
      <CircleXIcon />
      <AlertTitle>{copy.shell.loadFailed}</AlertTitle>
      <AlertDescription>{ipcErrorText(error.id, error.params)}</AlertDescription>
      <AlertAction className="flex gap-1.5">
        <Button size="sm" variant="outline" onClick={loadAll}>
          {copy.shell.retry}
        </Button>
        {error.id === "internal" && (
          <Button size="sm" variant="outline" onClick={serverActions.openLogs}>
            {copy.common.openLogs}
          </Button>
        )}
      </AlertAction>
    </Alert>
  )
}

/**
 * 副本检查（F-309）：窗口重新聚焦时检查，30 秒内最多一次；缺失和被改动的副本由后端自动恢复（被改动的先备份）。
 * 护栏与笔记在窗口可见时每 60 秒读取，重新聚焦或恢复可见时立即读取（F-307/308）。
 * 云平台的一键安装登录由后端自己轮询（F-104 AC2），不依赖窗口重新获得焦点。
 */
const RECHECK_MS = 30_000

function useRecheckOnFocus() {
  useEffect(() => {
    let last = Date.now()
    let refreshing = false
    const refreshFeedback = async () => {
      if (refreshing || document.visibilityState !== "visible") return
      refreshing = true
      try {
        // F-307/308 & P11c: refresh notes, guard logs, shared memory and tasks.
        await Promise.allSettled([
          useNotesStore.getState().load(),
          useGuardStore.getState().load(),
          useMemoryStore.getState().refresh(),
          useTaskStore.getState().refresh(useUIStore.getState().selectedTaskId ?? undefined),
        ])
      } finally {
        refreshing = false
      }
    }
    const onFocus = () => {
      void refreshFeedback()
      if (Date.now() - last < RECHECK_MS || useDeliveryStore.getState().status !== "ready") return
      last = Date.now()
      void useDeliveryStore.getState().checkAll().catch(() => {})
    }
    const onVisible = () => { void refreshFeedback() }
    const timer = window.setInterval(() => { void refreshFeedback() }, 60_000)
    window.addEventListener("focus", onFocus)
    document.addEventListener("visibilitychange", onVisible)
    return () => {
      window.clearInterval(timer)
      window.removeEventListener("focus", onFocus)
      document.removeEventListener("visibilitychange", onVisible)
    }
  }, [])
}

function useGlobalHotkeys() {
  const ui = useUIStore.getState
  useHotkeys(HOTKEYS.command, () => ui().setCommandOpen(!ui().commandOpen), HOTKEY_OPTIONS)
  useHotkeys(
    HOTKEYS.views,
    (e) => {
      const view = VIEW_BY_DIGIT[e.code.replace("Digit", "").replace("Numpad", "")]
      if (view && !isModalOpen()) ui().setView(view)
    },
    HOTKEY_OPTIONS
  )
  useHotkeys(HOTKEYS.navPosition, () => ui().toggleNavPosition(), HOTKEY_OPTIONS)
  useHotkeys(HOTKEYS.settings, () => !isModalOpen() && ui().setView("settings"), HOTKEY_OPTIONS)
  useHotkeys(
    HOTKEYS.search,
    () => {
      if (isModalOpen()) return
      if (ui().view === "memory" && !ui().memoryNode) ui().focusMemorySearch()
      else ui().setSearchOpen(true)
    },
    HOTKEY_OPTIONS
  )
  useHotkeys(
    HOTKEYS.focusSearch,
    () => {
      if (isModalOpen()) return
      if (ui().view === "memory" && !ui().memoryNode) ui().focusMemorySearch()
      else ui().setSearchOpen(true)
    },
    SINGLE_KEY_OPTIONS
  )
  useHotkeys(HOTKEYS.newServer, () => !isModalOpen() && ui().startCreate(), HOTKEY_OPTIONS)
  // Esc 从详情返回列表或图谱（PRD 6.7.1、6.9）；浮层打开时交给浮层，输入框里的 Esc 留给输入框
  useHotkeys(
    HOTKEYS.escape,
    () => {
      if (isModalOpen()) return
      if (ui().view === "servers") ui().closeInspector()
      else if (ui().view === "health" && ui().selectedHealthAssetId) ui().closeHealthServer()
      else if (ui().view === "memory" && ui().memoryNode) ui().backToMemoryGraph()
      else if (ui().view === "activity" && ui().selectedTaskId) ui().closeTask()
    },
    SINGLE_KEY_OPTIONS
  )
  // 预览开着时它就是最上层的浮层，Ctrl+\ 直接关掉；其余浮层打开时不响应
  useHotkeys(HOTKEYS.preview, () => (ui().previewOpen || !isModalOpen()) && togglePreview(), HOTKEY_OPTIONS)
}

export function App() {
  const view = useUIStore((s) => s.view)
  // 首次渲染不抢焦点；之后每次切换视图，焦点移到新视图标题（PRD 6.12）
  const switched = useUIStore((s) => s.viewSwitches > 0)
  const View = VIEW_COMPONENT[view]
  const side = useUIStore((s) => s.navPosition === "side")

  useGlobalHotkeys()
  useRecheckOnFocus()
  useEffect(() => {
    loadAll()
    // 托盘（F-407）由 Rust 创建，菜单文字从 copy.ts 交过去
    syncTrayCopy()
  }, [])

  return (
    // 紧凑窗口（PRD 6.2）：顶部一体栏，下面是单个视图，没有侧栏和左右分栏
    <div className="flex h-svh min-w-0 overflow-hidden bg-background">
      <a
        href="#view-title"
        className="sr-only z-50 rounded-lg bg-background px-3 py-2 text-sm ring-2 ring-ring focus:not-sr-only focus:fixed focus:top-2 focus:left-2"
      >
        {copy.app.skipToMain}
      </a>
      {side && <AppSidebar />}
      <div className="flex min-w-0 flex-1 flex-col">
        <AppHeader />
        <main className="flex min-h-0 flex-1 flex-col">
          <LoadErrorAlert />
          <View key={view} focusTitle={switched} />
        </main>
      </div>
      <CommandMenu />
      <ImportDialog />
      <HostKeyDialog />
      <ServerActionDialogs />
      <GuardDialogs />
      <MonitorInstallDialog />
      <ActivityLogSheet />
      <UpdateDialog />
    </div>
  )
}

export default App
