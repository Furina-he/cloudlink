import {
  ActivityIcon,
  BotIcon,
  ChevronRightIcon,
  HistoryIcon,
  NetworkIcon,
  PanelLeftIcon,
  PanelTopIcon,
  PlusIcon,
  SearchIcon,
  ServerIcon,
  SettingsIcon,
  XIcon,
  type LucideIcon,
} from "lucide-react"
import { useEffect, useMemo, useRef, useState, type KeyboardEvent, type ReactNode } from "react"

import { Keys } from "@/components/app/Keys"
import { StatusDot } from "@/components/app/StatusDot"
import { UpdateReminder } from "@/components/app/UpdateReminder"
import { setToolbarSlot } from "@/components/app/ViewShell"
import { Button } from "@/components/ui/button"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip"
import { classifyMonitorState } from "@/features/health/formatters"
import { copy, type ViewId } from "@/lib/copy"
import { KEY_HINT } from "@/lib/hotkeys"
import { cn } from "@/lib/utils"
import { useAssetStore } from "@/stores/assets"
import { useGuardStore } from "@/stores/guard"
import { useHubStore } from "@/stores/hub"
import { selectHasMemoryAttention, useMemoryStore } from "@/stores/memory"
import { useMonitorStore } from "@/stores/monitor"
import { useNotesStore } from "@/stores/notes"
import { useProjectStore } from "@/stores/projects"
import { useRemoteStore } from "@/stores/remote"
import { isTaskAttention, useTaskStore } from "@/stores/tasks"
import {
  SIDEBAR_WIDTH_MAX,
  SIDEBAR_WIDTH_MIN,
  VIEWS,
  useUIStore,
  type AgentsPage,
} from "@/stores/ui"

const VIEW_ICON: Record<ViewId, LucideIcon> = {
  servers: ServerIcon,
  health: ActivityIcon,
  agents: BotIcon,
  memory: NetworkIcon,
  activity: HistoryIcon,
  settings: SettingsIcon,
}

const INFRA_VIEWS: ViewId[] = ["servers", "health"]
const COLLAB_VIEWS: ViewId[] = ["agents", "memory", "activity"]

/** 资源数（muted，没有资源时不显示 0）、运行状况异常标记（仅侧栏）与「动态」待处理圆点（PRD 6.2） */
function useNavMarks() {
  const count = useAssetStore((s) => (s.status === "ready" ? s.ids.length : null))
  const pendingNotes = useNotesStore((s) => Object.values(s.byAsset).some((list) => list.length > 0))
  const pendingTasks = useTaskStore((s) => s.items.some(isTaskAttention))
  const pendingMemory = useMemoryStore((s) => selectHasMemoryAttention(s.entries))
  const healthAlerts = useMonitorStore((s) => s.alerts.length > 0)
  const healthAbnormal = useMonitorStore((s) =>
    Object.values(s.byAssetId).some((m) => {
      const k = classifyMonitorState(m)
      return k === "sync-delayed" || k === "failed" || k === "identity-mismatch" || k === "stale"
    })
  )
  return {
    count,
    pending: pendingNotes || pendingTasks || pendingMemory,
    healthWarn: healthAlerts || healthAbnormal,
  }
}

function TopNavMark({ id }: { id: ViewId }) {
  const { count, pending } = useNavMarks()
  if (id === "servers" && count) {
    return (
      <>
        <span aria-hidden className="text-xs text-muted-foreground tabular-nums">
          {count}
        </span>
        <span className="sr-only">{copy.navBadge.servers(count)}</span>
      </>
    )
  }
  if (id === "activity" && pending) {
    return (
      <>
        <span aria-hidden className="size-1.5 rounded-full bg-signal" />
        <span className="sr-only">{copy.shell.activityPending}</span>
      </>
    )
  }
  return null
}

function SideNavMark({ id }: { id: ViewId }) {
  const { count, pending, healthWarn } = useNavMarks()
  if (id === "servers" && count) {
    return (
      <>
        <span aria-hidden className="ml-auto text-xs text-muted-foreground tabular-nums">
          {count}
        </span>
        <span className="sr-only">{copy.navBadge.servers(count)}</span>
      </>
    )
  }
  if (id === "health" && healthWarn) {
    return (
      <span
        title={copy.shell.healthAttention}
        aria-hidden
        className="ml-auto size-1.5 shrink-0 rounded-full bg-warning shadow-[0_0_0_3px_var(--color-warning-soft)]"
      />
    )
  }
  if (id === "activity" && pending) {
    return (
      <>
        <span aria-hidden className="ml-auto size-1.5 shrink-0 rounded-full bg-signal" />
        <span className="sr-only">{copy.shell.activityPending}</span>
      </>
    )
  }
  return null
}

function IconButton({
  label,
  hint,
  onClick,
  children,
}: {
  label: string
  hint?: readonly string[]
  onClick: () => void
  children: ReactNode
}) {
  return (
    <Tooltip>
      <TooltipTrigger render={<Button variant="toolbar" size="icon-sm" aria-label={label} onClick={onClick} />}>
        {children}
      </TooltipTrigger>
      <TooltipContent>
        {label}
        {hint && <Keys keys={hint} />}
      </TooltipContent>
    </Tooltip>
  )
}

/** 顶栏搜索（PRD 6.3）：按钮或 Ctrl+F、/ 展开，过滤资源 */
function SearchControl() {
  const open = useUIStore((s) => s.searchOpen)
  const query = useUIStore((s) => s.query)
  const ref = useRef<HTMLInputElement>(null)
  const ui = useUIStore.getState
  useEffect(() => {
    if (open) ref.current?.focus()
  }, [open])
  if (!open) {
    return (
      <IconButton label={copy.shell.search} hint={KEY_HINT.focusSearch} onClick={() => ui().setSearchOpen(true)}>
        <SearchIcon />
      </IconButton>
    )
  }
  return (
    <div className="flex h-7 w-44 items-center gap-1.5 rounded-control bg-pill px-2 text-ctl-fg focus-within:ring-2 focus-within:ring-ring max-[859px]:w-36">
      <SearchIcon className="size-3.5 shrink-0" aria-hidden />
      <input
        ref={ref}
        id="resource-search"
        value={query}
        placeholder={copy.servers.searchPlaceholder}
        aria-label={copy.servers.searchLabel}
        className="min-w-0 flex-1 bg-transparent text-[13px] text-foreground outline-none placeholder:text-muted-foreground"
        onChange={(e) => {
          if (ui().view !== "servers") ui().setView("servers")
          ui().setQuery(e.target.value)
        }}
        onKeyDown={(e) => {
          if (e.key !== "Escape") return
          e.stopPropagation()
          if (query) ui().setQuery("")
          else ui().setSearchOpen(false)
        }}
        onBlur={() => !query && ui().setSearchOpen(false)}
      />
      {query && (
        <Button
          variant="toolbar"
          size="icon-xs"
          aria-label={copy.servers.clearSearch}
          onMouseDown={(e) => e.preventDefault()}
          onClick={() => ui().setQuery("")}
        >
          <XIcon />
        </Button>
      )}
    </div>
  )
}

/** 右侧操作：搜索、切换导航位置、+；系统负责窗口控制。 */
function Actions() {
  const side = useUIStore((s) => s.navPosition === "side")
  const onServers = useUIStore((s) => s.view === "servers")
  const onMemoryGraph = useUIStore((s) => s.view === "memory" && s.memoryNode === null)
  const noAssets = useAssetStore((s) => s.status === "ready" && s.ids.length === 0)
  const noProjects = useProjectStore((s) => s.status === "ready" && s.ids.length === 0)
  const ui = useUIStore.getState
  return (
    <div className="flex shrink-0 items-center gap-1">
      <UpdateReminder />
      {!onMemoryGraph && <SearchControl />}
      <IconButton
        label={side ? copy.shell.navToTop : copy.shell.navToSide}
        hint={KEY_HINT.navPosition}
        onClick={() => ui().toggleNavPosition()}
      >
        {side ? <PanelTopIcon /> : <PanelLeftIcon />}
      </IconButton>
      {!(onServers && noAssets && noProjects) && (
        <Tooltip>
          <TooltipTrigger
            render={
              <Button
                variant="add"
                size="icon-sm"
                className="ml-0.5"
                aria-label={copy.shell.add}
                onClick={() => ui().startCreate()}
              />
            }
          >
            <PlusIcon />
          </TooltipTrigger>
          <TooltipContent>
            {copy.shell.add} <Keys keys={KEY_HINT.newServer} />
          </TooltipContent>
        </Tooltip>
      )}
    </div>
  )
}

/** 顶栏模式导航：6 项分段切换，不展开二级子导航 */
function TopNavItems() {
  const view = useUIStore((s) => s.view)
  return (
    <nav aria-label={copy.shell.nav}>
      <ToggleGroup
        variant="nav"
        size="nav"
        spacing={0.5}
        orientation="horizontal"
        className="shrink-0"
        value={[view]}
        onValueChange={(next) => {
          if (next[0] && VIEWS.includes(next[0] as ViewId)) {
            useUIStore.getState().goToView(next[0] as ViewId)
          }
        }}
      >
        {VIEWS.map((id) => (
          <ToggleGroupItem
            key={id}
            value={id}
            aria-current={view === id ? "page" : undefined}
            onClick={() => {
              if (view === id) useUIStore.getState().goToView(id)
            }}
          >
            <span>{copy.nav[id]}</span>
            <TopNavMark id={id} />
          </ToggleGroupItem>
        ))}
      </ToggleGroup>
    </nav>
  )
}

const AGENTS_SUBPAGE_TITLE: Record<Exclude<AgentsPage, "main">, string> = {
  relations: copy.agents.relations,
  conventions: copy.agents.conventions,
  rules: copy.agents.rules,
}

/** 侧栏模式单层页头左侧：视图根级为 h2；进入详情/二级页时展示可点击面包屑（父级按钮 › 当前 h2） */
function HeaderBreadcrumb() {
  const view = useUIStore((s) => s.view)
  const selectedAssetId = useUIStore((s) => s.selectedAssetId)
  const selectedProjectId = useUIStore((s) => s.selectedProjectId)
  const selectedHealthAssetId = useUIStore((s) => s.selectedHealthAssetId)
  const agentsPage = useUIStore((s) => s.agentsPage)
  const memoryNode = useUIStore((s) => s.memoryNode)
  const selectedTaskId = useUIStore((s) => s.selectedTaskId)

  const assetName = useAssetStore((s) => {
    const id = view === "servers" ? selectedAssetId : view === "health" ? selectedHealthAssetId : null
    return id ? s.byId[id]?.name : undefined
  })
  const projectName = useProjectStore((s) =>
    view === "servers" && selectedProjectId ? s.byId[selectedProjectId]?.name : undefined
  )
  const memoryTitle = useMemoryStore((s) => {
    if (view !== "memory" || !memoryNode) return undefined
    if (memoryNode.kind === "memory") return s.entries.find((e) => e.id === memoryNode.id)?.title
    return undefined
  })
  const memoryPeerAsset = useAssetStore((s) =>
    view === "memory" && memoryNode?.kind === "asset" ? s.byId[memoryNode.id]?.name : undefined
  )
  const memoryPeerProject = useProjectStore((s) =>
    view === "memory" && memoryNode?.kind === "project" ? s.byId[memoryNode.id]?.name : undefined
  )
  const taskTitle = useTaskStore((s) =>
    view === "activity" && selectedTaskId ? s.items.find((t) => t.id === selectedTaskId)?.title : undefined
  )

  const ui = useUIStore.getState
  let crumb: { parentLabel: string; leaf: string; onBack: () => void } | null = null

  if (view === "servers" && projectName) {
    crumb = { parentLabel: copy.nav.servers, leaf: projectName, onBack: () => ui().closeInspector() }
  } else if (view === "servers" && assetName) {
    crumb = { parentLabel: copy.nav.servers, leaf: assetName, onBack: () => ui().closeInspector() }
  } else if (view === "health" && assetName) {
    crumb = { parentLabel: copy.nav.health, leaf: assetName, onBack: () => ui().closeHealthServer() }
  } else if (view === "agents" && agentsPage !== "main") {
    crumb = {
      parentLabel: copy.nav.agents,
      leaf: AGENTS_SUBPAGE_TITLE[agentsPage],
      onBack: () => ui().setAgentsPage("main"),
    }
  } else if (view === "memory" && memoryNode) {
    const leaf = memoryTitle ?? memoryPeerAsset ?? memoryPeerProject
    if (leaf) {
      crumb = { parentLabel: copy.nav.memory, leaf, onBack: () => ui().backFromMemory() }
    }
  } else if (view === "activity" && taskTitle) {
    crumb = { parentLabel: copy.nav.activity, leaf: taskTitle, onBack: () => ui().closeTask() }
  }

  if (!crumb) {
    return <h2 className="min-w-0 flex-1 truncate text-[14px] font-semibold text-foreground">{copy.nav[view]}</h2>
  }

  return (
    <nav aria-label={copy.shell.breadcrumb} className="flex min-w-0 flex-1 items-center gap-1 text-[13.5px]">
      <button
        type="button"
        onClick={crumb.onBack}
        data-testid="header-breadcrumb-parent"
        className="-ml-1.5 shrink-0 rounded-control px-1.5 py-0.5 text-muted-foreground transition-colors hover:bg-pill hover:text-foreground outline-none focus-visible:ring-2 focus-visible:ring-ring"
      >
        {crumb.parentLabel}
      </button>
      <ChevronRightIcon className="size-3.5 shrink-0 text-faint" aria-hidden />
      <h2 className="min-w-0 truncate text-[14px] font-semibold text-foreground">{crumb.leaf}</h2>
    </nav>
  )
}

/** 原生系统栏下方的 48px 应用导航：顶栏模式靠左分段导航，侧栏模式靠左单层页头/面包屑 + 页级工具槽 */
export function AppHeader() {
  const side = useUIStore((s) => s.navPosition === "side")
  return (
    <header className="flex h-12 shrink-0 items-center justify-between gap-2.5 border-b border-line bg-background px-3 select-none">
      {side ? <HeaderBreadcrumb /> : <TopNavItems />}
      <div className="flex shrink-0 items-center gap-2">
        {side && (
          <>
            <div id="view-actions" ref={setToolbarSlot} className="peer flex shrink-0 items-center gap-1.5 empty:hidden" />
            <span aria-hidden className="hidden h-4 w-px shrink-0 bg-line-2 peer-[:not(:empty)]:block" />
          </>
        )}
        <Actions />
      </div>
    </header>
  )
}

function SidebarNavButton({ id, active }: { id: ViewId; active: boolean }) {
  const Icon = VIEW_ICON[id]
  return (
    <button
      type="button"
      data-sidebar-nav-item={id}
      aria-current={active ? "page" : undefined}
      onClick={() => useUIStore.getState().goToView(id)}
      className={cn(
        "group/nav flex h-8 w-full items-center gap-2 rounded-control px-2.5 text-left text-[13px] transition-[background-color,color,box-shadow] duration-120 outline-none focus-visible:ring-2 focus-visible:ring-ring",
        active
          ? "bg-(--side-active) font-medium text-foreground shadow-(--seg-edge)"
          : "font-normal text-fg-2 hover:bg-pill hover:text-foreground active:bg-pill-hover"
      )}
    >
      <Icon
        aria-hidden
        strokeWidth={1.75}
        className={cn(
          "size-4 shrink-0 transition-colors duration-120",
          active ? "text-foreground" : "text-muted-foreground group-hover/nav:text-foreground"
        )}
      />
      <span className="min-w-0 flex-1 truncate">{copy.nav[id]}</span>
      <SideNavMark id={id} />
    </button>
  )
}

function SubNavList({
  label,
  items,
}: {
  label: string
  items: { key: string; text: string; active?: boolean; onClick: () => void }[]
}) {
  return (
    <div
      role="group"
      aria-label={label}
      data-testid="sidebar-subnav"
      className="mt-0.5 mb-1 ml-4.5 flex flex-col gap-0.5 border-l border-line-2 pl-2.5"
    >
      {items.map((item) => (
        <button
          key={item.key}
          type="button"
          data-subnav-item={item.key}
          aria-current={item.active ? "location" : undefined}
          onClick={item.onClick}
          className={cn(
            "flex h-6.5 w-full items-center rounded-control px-2 text-left text-[12.5px] transition-colors duration-120 outline-none focus-visible:ring-2 focus-visible:ring-ring",
            item.active
              ? "bg-pill font-medium text-foreground"
              : "text-muted-foreground hover:bg-pill hover:text-foreground active:bg-pill-hover"
          )}
        >
          <span className="truncate">{item.text}</span>
        </button>
      ))}
    </div>
  )
}

function ResourcesSubNav() {
  const selectedAssetId = useUIStore((s) => s.selectedAssetId)
  const selectedProjectId = useUIStore((s) => s.selectedProjectId)
  const creating = useUIStore((s) => s.creating)
  const assetIds = useAssetStore((s) => s.ids)
  const byId = useAssetStore((s) => s.byId)
  const projectCount = useProjectStore((s) => s.ids.length)
  const [activeKey, setActiveKey] = useState<string | null>(null)

  const hasServers = useMemo(() => assetIds.some((id) => byId[id]?.type === "vps"), [assetIds, byId])
  const hasClis = useMemo(() => assetIds.some((id) => byId[id]?.type === "cli"), [assetIds, byId])

  if (selectedAssetId || selectedProjectId || creating) return null

  const items: { key: string; text: string; id: string }[] = []
  if (projectCount > 0) items.push({ key: "projects", text: copy.shell.subNav.projects, id: "group-projects" })
  if (hasServers) items.push({ key: "servers", text: copy.shell.subNav.servers, id: "group-servers" })
  if (hasClis) items.push({ key: "clis", text: copy.shell.subNav.clis, id: "group-clis" })
  if (items.length < 2) return null

  return (
    <SubNavList
      label={copy.shell.subNav.resources}
      items={items.map((item) => ({
        key: item.key,
        text: item.text,
        active: activeKey === item.key,
        onClick: () => {
          setActiveKey(item.key)
          useUIStore.getState().jumpToSection("servers", item.id)
        },
      }))}
    />
  )
}

function AgentsSubNav() {
  const agentsPage = useUIStore((s) => s.agentsPage)
  const [mainAnchor, setMainAnchor] = useState<"targets" | "remote">("targets")
  const ui = useUIStore.getState
  const items = [
    {
      key: "targets",
      text: copy.shell.subNav.agentsTargets,
      active: agentsPage === "main" && mainAnchor === "targets",
      onClick: () => {
        setMainAnchor("targets")
        ui().jumpToSection("agents", "agents-detected")
      },
    },
    {
      key: "remote",
      text: copy.shell.subNav.agentsRemote,
      active: agentsPage === "main" && mainAnchor === "remote",
      onClick: () => {
        setMainAnchor("remote")
        ui().jumpToSection("agents", "agents-remote")
      },
    },
    {
      key: "relations",
      text: copy.shell.subNav.agentsRelations,
      active: agentsPage === "relations",
      onClick: () => ui().setAgentsPage("relations"),
    },
    {
      key: "conventions",
      text: copy.shell.subNav.agentsConventions,
      active: agentsPage === "conventions",
      onClick: () => ui().setAgentsPage("conventions"),
    },
    {
      key: "rules",
      text: copy.shell.subNav.agentsRules,
      active: agentsPage === "rules",
      onClick: () => ui().setAgentsPage("rules"),
    },
  ]
  return <SubNavList label={copy.shell.subNav.agents} items={items} />
}

function SettingsSubNav() {
  const [activeKey, setActiveKey] = useState<"appearance" | "data" | "danger">("appearance")
  const ui = useUIStore.getState
  const items = [
    {
      key: "appearance",
      text: copy.shell.subNav.settingsAppearance,
      active: activeKey === "appearance",
      onClick: () => {
        setActiveKey("appearance")
        ui().jumpToSection("settings", "settings-appearance")
      },
    },
    {
      key: "data",
      text: copy.shell.subNav.settingsData,
      active: activeKey === "data",
      onClick: () => {
        setActiveKey("data")
        ui().jumpToSection("settings", "settings-data")
      },
    },
    {
      key: "danger",
      text: copy.shell.subNav.settingsDanger,
      active: activeKey === "danger",
      onClick: () => {
        setActiveKey("danger")
        ui().jumpToSection("settings", "settings-danger")
      },
    },
  ]
  return <SubNavList label={copy.shell.subNav.settings} items={items} />
}

function GuardStatusStrip() {
  const guards = useGuardStore((s) => s.statusByEnv)
  const remote = useRemoteStore((s) => s.overview)
  const hub = useHubStore((s) => s.overview)
  const list = useMemo(() => Object.values(guards).filter((g) => g !== undefined), [guards])
  if (list.length === 0) return null
  const active = list.some((g) => g.state === "active")
  const denied = list.reduce((n, g) => n + g.deniedToday, 0)
  const remoteOnline = Boolean(
    remote?.config.enabled &&
      (remote.status.tunnelState === "running" || hub?.status.connectionState === "connected")
  )
  const baseText = active ? copy.shell.guardOn(denied) : copy.shell.guardOff
  const label = remoteOnline ? copy.shell.guardWithRemote(baseText) : baseText

  const handleClick = () => {
    const ui = useUIStore.getState()
    if (!active) {
      ui.jumpToSection("agents", "agents-detected")
    } else if (remoteOnline) {
      ui.jumpToSection("agents", "agents-remote")
    } else {
      ui.setView("activity")
    }
  }

  return (
    <Tooltip>
      <TooltipTrigger
        render={
          <button
            type="button"
            data-testid="sidebar-status-strip"
            onClick={handleClick}
            className="flex h-6.5 w-full items-center gap-2 rounded-control px-2.5 text-left text-xs text-muted-foreground transition-colors duration-120 hover:bg-pill hover:text-foreground active:bg-pill-hover outline-none focus-visible:ring-2 focus-visible:ring-ring"
          />
        }
      >
        <StatusDot tone={active ? "ok" : "warn"} />
        <span className="min-w-0 flex-1 truncate tabular-nums">{label}</span>
      </TooltipTrigger>
      <TooltipContent side="right">{copy.shell.guardStatusTip(remoteOnline)}</TooltipContent>
    </Tooltip>
  )
}

function useNarrowViewport() {
  const [narrow, setNarrow] = useState(() =>
    typeof window !== "undefined" && typeof window.matchMedia === "function"
      ? window.matchMedia("(max-width: 859px)").matches
      : false
  )
  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") return
    const mq = window.matchMedia("(max-width: 859px)")
    const onChange = () => setNarrow(mq.matches)
    onChange()
    mq.addEventListener("change", onChange)
    return () => mq.removeEventListener("change", onChange)
  }, [])
  return narrow
}

/** 侧栏模式（F-408、P17b 对标 Magpie）：16px 图标、心智分组、底部锚定设置与可点击状态条、上下文二级子导航、右缘拖拽调宽 */
export function AppSidebar() {
  const view = useUIStore((s) => s.view)
  const savedWidth = useUIStore((s) => s.sidebarWidth)
  const narrow = useNarrowViewport()
  const [dragging, setDragging] = useState(false)
  const dragRef = useRef<{ startX: number; startWidth: number } | null>(null)
  const effectiveWidth = narrow ? SIDEBAR_WIDTH_MIN : savedWidth

  const onNavKeyDown = (e: KeyboardEvent<HTMLElement>) => {
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return
    const buttons = Array.from(
      e.currentTarget.querySelectorAll<HTMLButtonElement>("button[data-sidebar-nav-item]")
    )
    const idx = buttons.indexOf(document.activeElement as HTMLButtonElement)
    if (idx === -1 || buttons.length === 0) return
    e.preventDefault()
    const next = buttons[(idx + (e.key === "ArrowDown" ? 1 : -1) + buttons.length) % buttons.length]
    next?.focus()
  }

  return (
    <aside
      data-testid="app-sidebar"
      style={{ width: `${effectiveWidth}px` }}
      className="relative flex shrink-0 flex-col border-r border-line bg-sidebar select-none"
    >
      <nav
        aria-label={copy.shell.nav}
        onKeyDown={onNavKeyDown}
        className="flex min-h-0 flex-1 flex-col"
      >
        <div className="sidebar-scroll flex min-h-0 flex-1 flex-col gap-3.5 overflow-y-auto px-2.5 pt-3 pb-2">
          <div role="group" aria-label={copy.shell.sidebarGroups.infra} className="flex flex-col gap-0.5">
            <div className="px-2.5 pb-1 text-[11px] font-medium text-muted-foreground">
              {copy.shell.sidebarGroups.infra}
            </div>
            {INFRA_VIEWS.map((id) => (
              <div key={id} className="flex flex-col">
                <SidebarNavButton id={id} active={view === id} />
                {id === "servers" && view === "servers" && <ResourcesSubNav />}
              </div>
            ))}
          </div>

          <div role="group" aria-label={copy.shell.sidebarGroups.collab} className="flex flex-col gap-0.5">
            <div className="px-2.5 pb-1 text-[11px] font-medium text-muted-foreground">
              {copy.shell.sidebarGroups.collab}
            </div>
            {COLLAB_VIEWS.map((id) => (
              <div key={id} className="flex flex-col">
                <SidebarNavButton id={id} active={view === id} />
                {id === "agents" && view === "agents" && <AgentsSubNav />}
              </div>
            ))}
          </div>
        </div>

        <div className="flex shrink-0 flex-col gap-0.5 border-t border-line-2 px-2.5 pt-2 pb-1">
          <SidebarNavButton id="settings" active={view === "settings"} />
          {view === "settings" && <SettingsSubNav />}
        </div>
      </nav>

      <div className="shrink-0 px-2.5 pb-2">
        <GuardStatusStrip />
      </div>

      {!narrow && (
        <div
          role="separator"
          tabIndex={0}
          aria-orientation="vertical"
          aria-label={copy.shell.sidebarResize}
          aria-valuemin={SIDEBAR_WIDTH_MIN}
          aria-valuemax={SIDEBAR_WIDTH_MAX}
          aria-valuenow={effectiveWidth}
          data-testid="sidebar-resizer"
          data-dragging={dragging || undefined}
          onDoubleClick={() => useUIStore.getState().resetSidebarWidth()}
          onPointerDown={(e) => {
            if (e.button !== 0) return
            e.preventDefault()
            e.currentTarget.setPointerCapture(e.pointerId)
            dragRef.current = { startX: e.clientX, startWidth: effectiveWidth }
            setDragging(true)
          }}
          onPointerMove={(e) => {
            if (!dragRef.current) return
            const delta = e.clientX - dragRef.current.startX
            useUIStore.getState().setSidebarWidth(dragRef.current.startWidth + delta)
          }}
          onPointerUp={(e) => {
            if (!dragRef.current) return
            if (e.currentTarget.hasPointerCapture(e.pointerId)) {
              e.currentTarget.releasePointerCapture(e.pointerId)
            }
            dragRef.current = null
            setDragging(false)
          }}
          onPointerCancel={() => {
            dragRef.current = null
            setDragging(false)
          }}
          onKeyDown={(e) => {
            const ui = useUIStore.getState()
            if (e.key === "ArrowLeft") {
              e.preventDefault()
              ui.setSidebarWidth(effectiveWidth - 8)
            } else if (e.key === "ArrowRight") {
              e.preventDefault()
              ui.setSidebarWidth(effectiveWidth + 8)
            } else if (e.key === "Home") {
              e.preventDefault()
              ui.setSidebarWidth(SIDEBAR_WIDTH_MIN)
            } else if (e.key === "End") {
              e.preventDefault()
              ui.setSidebarWidth(SIDEBAR_WIDTH_MAX)
            } else if (e.key === "Enter" || e.key === " ") {
              e.preventDefault()
              ui.resetSidebarWidth()
            }
          }}
          className="group/resizer absolute top-0 -right-1 bottom-0 z-20 flex w-2 cursor-col-resize items-stretch justify-center outline-none focus-visible:ring-2 focus-visible:ring-ring"
        >
          <span
            aria-hidden
            className={cn(
              "w-0.5 transition-colors duration-120",
              dragging ? "bg-signal" : "bg-transparent group-hover/resizer:bg-signal/45"
            )}
          />
        </div>
      )}
    </aside>
  )
}
