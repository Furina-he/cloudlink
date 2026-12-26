import {
  ActivityIcon,
  BotIcon,
  ChevronRightIcon,
  HistoryIcon,
  NetworkIcon,
  PlusIcon,
  SearchIcon,
  ServerIcon,
  SettingsIcon,
  XIcon,
  type LucideIcon,
} from "lucide-react"
import {
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type PointerEvent,
  type ReactNode,
} from "react"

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
import { useTargetStore } from "@/stores/targets"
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
/** 拖拽宽度低于最小宽度 64px 时像 Magpie 一样平滑收起回顶栏 */
const SIDEBAR_COLLAPSE_THRESHOLD = SIDEBAR_WIDTH_MIN - 64

/** Magpie 风格侧栏切换图标：左侧边栏开启时左栏轻填色，收起时仅保留外框与分隔线 */
function SidebarToggleIcon({ open }: { open: boolean }) {
  return (
    <svg viewBox="0 0 16 16" className="size-4" aria-hidden>
      <rect
        x="2.5"
        y="3.5"
        width="4"
        height="9"
        rx="1"
        fill="currentColor"
        className={cn("transition-opacity duration-150", open ? "opacity-32" : "opacity-0")}
      />
      <g
        fill="none"
        stroke="currentColor"
        strokeWidth="1.3"
        strokeLinecap="round"
        strokeLinejoin="round"
      >
        <rect x="1.75" y="2.75" width="12.5" height="10.5" rx="2.25" />
        <path d="M6.75 2.75v10.5" />
      </g>
    </svg>
  )
}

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
        <span aria-hidden className="relative z-1 ml-auto text-[11.5px] text-muted-foreground tabular-nums">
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
        className="relative z-1 ml-auto size-1.5 shrink-0 rounded-full bg-warning shadow-[0_0_0_3px_var(--color-warning-soft)]"
      />
    )
  }
  if (id === "activity" && pending) {
    return (
      <>
        <span aria-hidden className="relative z-1 ml-auto size-1.5 shrink-0 rounded-full bg-signal" />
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

/** 右侧操作：搜索、切换导航位置（仅顶栏模式，侧栏模式已移至侧栏左上角对齐区）、+ */
function Actions({ showNavToggle }: { showNavToggle: boolean }) {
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
      {showNavToggle && (
        <IconButton
          label={side ? copy.shell.navToTop : copy.shell.navToSide}
          hint={KEY_HINT.navPosition}
          onClick={() => ui().toggleNavPosition()}
        >
          <SidebarToggleIcon open={side} />
        </IconButton>
      )}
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

/** 顶栏模式导航：6 项分段切换 */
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
  const memoryAssetReturn = useUIStore((s) => s.memoryAssetReturn)
  const selectedTaskId = useUIStore((s) => s.selectedTaskId)

  const assetName = useAssetStore((s) => {
    const id = view === "servers" ? selectedAssetId : view === "health" ? selectedHealthAssetId : null
    return id ? s.byId[id]?.name : undefined
  })
  const returnAssetName = useAssetStore((s) =>
    memoryAssetReturn ? s.byId[memoryAssetReturn.assetId]?.name : undefined
  )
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
      crumb = {
        parentLabel: returnAssetName ?? copy.nav.memory,
        leaf,
        onBack: () => ui().backFromMemory(),
      }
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
    <header
      className={cn(
        "flex h-12 shrink-0 items-center justify-between gap-2.5 border-b border-line bg-background select-none",
        side ? "pr-3 pl-5" : "px-3"
      )}
    >
      {side ? <HeaderBreadcrumb /> : <TopNavItems />}
      <div className="flex shrink-0 items-center gap-2">
        {side && (
          <>
            <div id="view-actions" ref={setToolbarSlot} className="peer flex shrink-0 items-center gap-1.5 empty:hidden" />
            <span aria-hidden className="hidden h-4 w-px shrink-0 bg-line-2 peer-[:not(:empty)]:block" />
          </>
        )}
        <Actions showNavToggle={!side} />
      </div>
    </header>
  )
}

/** 轻量更新侧栏指针微光坐标（Magpie navlamp 触感），不触发 React 重渲染 */
function handleLampMove(e: PointerEvent<HTMLButtonElement>, active: boolean) {
  if (active || e.pointerType === "touch") return
  const rect = e.currentTarget.getBoundingClientRect()
  e.currentTarget.style.setProperty("--lamp-x", `${(e.clientX - rect.left).toFixed(1)}px`)
  e.currentTarget.dataset.lit = "1"
}

function handleLampLeave(e: PointerEvent<HTMLButtonElement>) {
  delete e.currentTarget.dataset.lit
}

function SidebarNavButton({
  id,
  active,
  useSharedHl = false,
}: {
  id: ViewId
  active: boolean
  useSharedHl?: boolean
}) {
  const Icon = VIEW_ICON[id]
  return (
    <button
      type="button"
      data-sidebar-nav-item={id}
      data-sidebar-lamp=""
      aria-current={active ? "page" : undefined}
      onPointerMove={(e) => handleLampMove(e, active)}
      onPointerLeave={handleLampLeave}
      onClick={(e) => {
        delete e.currentTarget.dataset.lit
        useUIStore.getState().goToView(id)
      }}
      className={cn(
        "group/nav relative z-1 flex h-7.5 w-full items-center gap-2.5 rounded-button px-2 text-left text-[13px] transition-colors duration-120 outline-none focus-visible:ring-2 focus-visible:ring-ring",
        active
          ? useSharedHl
            ? "font-medium text-foreground"
            : "bg-(--side-active) font-medium text-foreground shadow-(--seg-edge)"
          : "font-normal text-fg-2 hover:bg-foreground/[0.045] hover:text-foreground active:bg-foreground/[0.07] dark:hover:bg-white/[0.06] dark:active:bg-white/[0.09]"
      )}
    >
      <Icon
        aria-hidden
        strokeWidth={1.65}
        className={cn(
          "size-4 shrink-0 transition-[color,transform] duration-150",
          active ? "text-foreground" : "text-muted-foreground group-hover/nav:text-foreground",
          id === "settings" && "duration-300 group-hover/nav:rotate-45 motion-reduce:transform-none"
        )}
      />
      <span data-nav-label="" className="min-w-0 flex-1 truncate">
        {copy.nav[id]}
      </span>
      <SideNavMark id={id} />
    </button>
  )
}

/**
 * 侧栏底部运行状态条（遵循「正常即隐身」与 Magpie .side-gw 语义）：
 * - Claude Code 可选 Hook 仅在已开启（active）或已启用且异常（broken）时呈现；未安装（not-installed）不误报「护栏未生效」
 * - 开启远程 MCP 时同步呈现连接状态（在线 / 未连接），点击直达对应管理处
 * - 两者皆未开启且无异常时完全隐身，保持侧栏底部安静
 */
function GuardStatusStrip() {
  const guards = useGuardStore((s) => s.statusByEnv)
  const targets = useTargetStore((s) => s.targets)
  const remote = useRemoteStore((s) => s.overview)
  const hub = useHubStore((s) => s.overview)

  const enabledClaudeEnvs = useMemo(() => {
    if (targets.length === 0) return null
    return new Set(targets.filter((t) => t.agent === "claude-code" && t.enabled).map((t) => t.envId))
  }, [targets])

  const list = useMemo(() => Object.values(guards).filter((g) => g !== undefined), [guards])
  const activeGuards = useMemo(() => list.filter((g) => g.state === "active"), [list])
  const brokenGuards = useMemo(
    () =>
      list.filter(
        (g) => g.state === "broken" && (enabledClaudeEnvs === null || enabledClaudeEnvs.has(g.envId))
      ),
    [list, enabledClaudeEnvs]
  )

  const remoteEnabled = Boolean(remote?.config.enabled)
  const remoteOnline = Boolean(
    remoteEnabled &&
      (remote?.status.tunnelState === "running" || hub?.status.connectionState === "connected")
  )

  const hasBroken = brokenGuards.length > 0
  const hasActive = activeGuards.length > 0

  if (!hasBroken && !hasActive && !remoteEnabled) return null

  const denied = activeGuards.reduce((n, g) => n + g.deniedToday, 0)

  let tone: "ok" | "warn" | "off"
  let label: string
  let tip: string
  let onClick: () => void

  if (hasBroken) {
    tone = "warn"
    label = remoteOnline
      ? copy.shell.guardWithRemote(copy.shell.guardBroken)
      : copy.shell.guardBroken
    tip = copy.shell.guardBrokenTip
    onClick = () => useUIStore.getState().jumpToSection("agents", "agents-detected")
  } else if (hasActive) {
    tone = "ok"
    const baseText = copy.shell.guardOn(denied)
    label = remoteOnline ? copy.shell.guardWithRemote(baseText) : baseText
    tip = copy.shell.guardStatusTip(remoteOnline)
    onClick = () => {
      const ui = useUIStore.getState()
      if (remoteOnline) ui.jumpToSection("agents", "agents-remote")
      else ui.setView("activity")
    }
  } else if (remoteOnline) {
    tone = "ok"
    label = copy.shell.remoteOnline
    tip = copy.shell.remoteStatusTip(true)
    onClick = () => useUIStore.getState().jumpToSection("agents", "agents-remote")
  } else {
    tone = "off"
    label = copy.shell.remoteStopped
    tip = copy.shell.remoteStatusTip(false)
    onClick = () => useUIStore.getState().jumpToSection("agents", "agents-remote")
  }

  return (
    <Tooltip>
      <TooltipTrigger
        render={
          <button
            type="button"
            data-testid="sidebar-status-strip"
            data-status-tone={tone}
            onClick={onClick}
            className="flex h-6.5 w-full items-center gap-2 rounded-control px-2 text-left text-xs text-muted-foreground transition-colors duration-120 hover:bg-foreground/[0.045] hover:text-foreground active:bg-foreground/[0.07] dark:hover:bg-white/[0.06] outline-none focus-visible:ring-2 focus-visible:ring-ring"
          />
        }
      >
        <StatusDot tone={tone} />
        <span className="min-w-0 flex-1 truncate tabular-nums">{label}</span>
      </TooltipTrigger>
      <TooltipContent side="right">{tip}</TooltipContent>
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

/** 侧栏模式（F-408、对标 yetone/magpie）：48px 顶部对齐、静态稳定分组、弹簧滑块选中态、底部锚定设置与按需状态条、右缘拖拽调宽与拖到底收起 */
export function AppSidebar() {
  const view = useUIStore((s) => s.view)
  const savedWidth = useUIStore((s) => s.sidebarWidth)
  const narrow = useNarrowViewport()
  const [dragging, setDragging] = useState(false)
  const dragRef = useRef<{ startX: number; startWidth: number } | null>(null)
  const mainListRef = useRef<HTMLDivElement>(null)
  const hlRef = useRef<HTMLSpanElement>(null)
  const hlShownRef = useRef(false)
  const effectiveWidth = narrow ? SIDEBAR_WIDTH_MIN : savedWidth
  const inMainNav = view !== "settings"

  // Magpie navTopGo：单个 z-0 抬起卡片在主导航项间走 GPU transform 滑移；从设置返回或首次挂载时不飞跃，直接定位淡入
  useLayoutEffect(() => {
    const container = mainListRef.current
    const hl = hlRef.current
    if (!container || !hl) return
    if (!inMainNav) {
      hlShownRef.current = false
      hl.style.opacity = "0"
      return
    }
    const activeBtn = container.querySelector<HTMLButtonElement>(`button[data-sidebar-nav-item="${view}"]`)
    if (!activeBtn) return
    const y = activeBtn.offsetTop
    const instant = !hlShownRef.current
    if (instant) {
      hl.dataset.instant = "1"
      hl.style.transform = `translateY(${y}px)`
      hl.style.opacity = "1"
      void hl.offsetHeight
      delete hl.dataset.instant
    } else {
      delete hl.dataset.instant
      hl.style.transform = `translateY(${y}px)`
      hl.style.opacity = "1"
    }
    hlShownRef.current = true
  }, [view, inMainNav])

  useEffect(() => {
    document.body.classList.toggle("sidebar-drag", dragging)
    return () => document.body.classList.remove("sidebar-drag")
  }, [dragging])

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
      <div className="flex h-12 shrink-0 items-center px-3">
        <IconButton
          label={copy.shell.navToTop}
          hint={KEY_HINT.navPosition}
          onClick={() => useUIStore.getState().toggleNavPosition()}
        >
          <SidebarToggleIcon open />
        </IconButton>
      </div>

      <nav
        aria-label={copy.shell.nav}
        onKeyDown={onNavKeyDown}
        className="flex min-h-0 flex-1 flex-col"
      >
        <div className="sidebar-scroll flex min-h-0 flex-1 flex-col overflow-y-auto px-2.5 pt-1 pb-2">
          <div ref={mainListRef} className="relative flex flex-col gap-4">
            <span
              ref={hlRef}
              aria-hidden
              style={{ opacity: 0 }}
              className="sidebar-nav-hl pointer-events-none absolute top-0 right-0 left-0 z-0 h-7.5 rounded-button bg-(--side-active) shadow-(--seg-edge)"
            />
            <div role="group" aria-label={copy.shell.sidebarGroups.infra} className="flex flex-col gap-0.5">
              <div className="relative z-1 px-2 pb-1 text-[11px] font-medium tracking-[0.03em] text-muted-foreground">
                {copy.shell.sidebarGroups.infra}
              </div>
              {INFRA_VIEWS.map((id) => (
                <SidebarNavButton key={id} id={id} active={view === id} useSharedHl />
              ))}
            </div>

            <div role="group" aria-label={copy.shell.sidebarGroups.collab} className="flex flex-col gap-0.5">
              <div className="relative z-1 px-2 pb-1 text-[11px] font-medium tracking-[0.03em] text-muted-foreground">
                {copy.shell.sidebarGroups.collab}
              </div>
              {COLLAB_VIEWS.map((id) => (
                <SidebarNavButton key={id} id={id} active={view === id} useSharedHl />
              ))}
            </div>
          </div>
        </div>

        <div className="flex shrink-0 flex-col gap-1 border-t border-line-2 px-2.5 py-2">
          <SidebarNavButton id="settings" active={view === "settings"} />
          <GuardStatusStrip />
        </div>
      </nav>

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
            const want = dragRef.current.startWidth + (e.clientX - dragRef.current.startX)
            if (want < SIDEBAR_COLLAPSE_THRESHOLD) {
              const saved = dragRef.current.startWidth
              if (e.currentTarget.hasPointerCapture(e.pointerId)) {
                e.currentTarget.releasePointerCapture(e.pointerId)
              }
              dragRef.current = null
              setDragging(false)
              const ui = useUIStore.getState()
              ui.setSidebarWidth(saved)
              ui.setNavPosition("top")
              return
            }
            useUIStore.getState().setSidebarWidth(want)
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
