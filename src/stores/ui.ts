// UI 状态（PRD 7.5）。主题不在这里，由 ThemeProvider 管理
import { create } from "zustand"

import type { CliProvider, MemoryNodeKind } from "@/bindings"
import type { ViewId } from "@/lib/copy"

export const VIEWS: ViewId[] = ["servers", "health", "agents", "memory", "activity", "settings"]

/** 导航位置（F-408）：顶栏或左侧栏，记在 localStorage */
export type NavPosition = "top" | "side"
const NAV_KEY = "cloudlink-nav-position"
function readNav(): NavPosition {
  try {
    return localStorage.getItem(NAV_KEY) === "side" ? "side" : "top"
  } catch {
    return "top"
  }
}

/** 侧栏宽度（P17b，184–256px，默认 208px），记在 localStorage */
export const SIDEBAR_WIDTH_MIN = 184
export const SIDEBAR_WIDTH_MAX = 256
export const SIDEBAR_WIDTH_DEFAULT = 208
const SIDEBAR_WIDTH_KEY = "cloudlink-sidebar-width"

export function clampSidebarWidth(width: number): number {
  if (!Number.isFinite(width)) return SIDEBAR_WIDTH_DEFAULT
  return Math.max(SIDEBAR_WIDTH_MIN, Math.min(SIDEBAR_WIDTH_MAX, Math.round(width)))
}

function readSidebarWidth(): number {
  try {
    const raw = localStorage.getItem(SIDEBAR_WIDTH_KEY)
    if (!raw) return SIDEBAR_WIDTH_DEFAULT
    const parsed = Number(raw)
    return Number.isFinite(parsed) ? clampSidebarWidth(parsed) : SIDEBAR_WIDTH_DEFAULT
  } catch {
    return SIDEBAR_WIDTH_DEFAULT
  }
}

export interface SectionAnchor {
  view: ViewId
  id: string
  seq: number
}

/** 详情视图的 3 个 Tab（PRD 6.4）：画像与规则、连接配置、动态 */

/** 添加资源的弹窗（PRD 6.5、P11b）：选类型、项目、SSH 表单或某个云平台的向导 */
export type CreateKind = "pick" | "project" | "ssh" | CliProvider

/** OCI 实例旁的「同时加为 SSH 服务器」预填的字段（F-104 AC4） */
export interface CreatePrefill {
  host: string
  name: string
}

/** Agent 页的二级页（PRD 6.6）：资源关系、运维约定、护栏规则；main 为 Agent 页本身 */
export type AgentsPage = "main" | "relations" | "conventions" | "rules"

/**
 * 离开当前对象前的确认（PRD 6.4）。服务器详情、新建表单、Agent 页有未保存修改时注册：
 * 返回 true 表示已拦下，由它弹出「放弃修改 / 继续编辑」，确认后再调用 proceed
 */
export type LeaveGuard = (proceed: () => void) => boolean

let leaveGuard: LeaveGuard | null = null

export function setLeaveGuard(guard: LeaveGuard | null) {
  leaveGuard = guard
}

/** force：保存成功、删除服务器这类内部跳转，不再询问；then：真的跳转之后再做的事（例如筛选活动） */
export interface NavOptions {
  force?: boolean
  then?: () => void
}

function guarded(opts: NavOptions | undefined, action: () => void) {
  const run = () => {
    action()
    opts?.then?.()
  }
  if (!opts?.force && leaveGuard?.(run)) return
  run()
}

/** 预览 Dialog 的定位请求：每次 seq 加一，跳到指定文件，lint 为 true 时聚焦检查结果 */
export interface PreviewFocus {
  seq: number
  file?: string
  lint?: boolean
}

/** 从 Skill 预览告警一键直达资源编辑弹窗的一次性意图（P10d） */
export interface PendingEdit {
  assetId: string
  kind: "profile" | "connection"
}

/** P14 记忆图谱节点引用 */
export interface MemoryNodeRef {
  kind: MemoryNodeKind
  id: string
}

/** P14 记忆图谱画布视野（平移、缩放、是否自动适配） */
export interface MemoryViewportState {
  tx: number
  ty: number
  scale: number
  autoFit: boolean
}

/** P16e 记忆图谱力导向布局与标签密度设置 */
export interface MemoryLayoutSettings {
  length: number
  repel: number
  labels: 0 | 1 | 2
}

export const DEFAULT_MEMORY_LAYOUT: MemoryLayoutSettings = {
  length: 1,
  repel: 1,
  labels: 1,
}

/** 从图谱进入独立详情前保存的完整上下文，用于连续访问关联后还原 */
export interface MemoryReturnSnapshot {
  viewport: MemoryViewportState
  query: string
  focusKey: string | null
  localFocus: MemoryNodeRef | null
  localHops: 1 | 2
}

/** P16d：从资源详情进入知识页前保存的上下文，返回时还原折叠、滚动位置与焦点 */
export interface MemoryAssetReturnSnapshot {
  assetId: string
  entryId: string
  scrollTop: number
  folds: {
    profile: boolean
    memory: boolean
  }
}

export type HealthTimeRange = "1h" | "6h" | "24h" | "7d" | "30d"

export interface HealthFocusedEvent {
  eventId: string
  observedAtMs: number
}

interface UIState {
  view: ViewId
  /** 本次会话中切换视图的次数，用于判断是否把焦点移到视图标题 */
  viewSwitches: number
  selectedAssetId: string | null
  selectedProjectId: string | null
  /** P15c：运行状况选中的服务器只读详情 ID（null 表示总览卡片网格） */
  selectedHealthAssetId: string | null
  /** P15c：运行状况时间范围（返回时恢复） */
  healthRange: HealthTimeRange
  /** P15c：当前在详情曲线/时间线定位的事件 */
  healthFocusedEvent: HealthFocusedEvent | null
  /** P15c：从运行状况详情返回总览前保存的滚动位置 */
  healthOverviewScroll: number
  /** P11c：动态页选中的任务详情 ID */
  selectedTaskId: string | null
  /** P14：记忆视图当前打开的独立节点详情（null 表示全画布图谱） */
  memoryNode: MemoryNodeRef | null
  /** P14：记忆图谱当前局部聚焦对象（null 表示全图） */
  memoryLocalFocus: MemoryNodeRef | null
  /** P16e：局部图谱跳数（1 跳或 2 跳） */
  memoryLocalHops: 1 | 2
  /** P16e：图谱力导向连线长度、排斥力与标签密度 */
  memoryLayout: MemoryLayoutSettings
  /** P14：记忆图谱当前画布视野 */
  memoryViewport: MemoryViewportState
  /** P14：记忆图谱搜索关键词 */
  memorySearch: string
  /** P14：记忆图谱当前聚焦的节点 key */
  memoryFocusKey: string | null
  /** P14：首次离开图谱进入详情前保存的快照（多跳访问不覆盖，回到图谱时完整恢复） */
  memoryReturn: MemoryReturnSnapshot | null
  /** P16d：从资源详情进入知识页前保存的快照（与图谱返回路径相互独立） */
  memoryAssetReturn: MemoryAssetReturnSnapshot | null
  /** P16d：返回资源详情后待消费的折叠/滚动/焦点恢复上下文 */
  assetRestorePending: MemoryAssetReturnSnapshot | null
  /** P14：递增触发聚焦记忆搜索框（Ctrl+F / `/`） */
  memorySearchFocusSeq: number
  /** P14：从详情回到图谱后待消费的焦点恢复标记 */
  memoryRestorePending: boolean
  /** 添加资源的弹窗（PRD 6.5）；null 表示没有打开 */
  creating: CreateKind | null
  createPrefill: CreatePrefill | null
  /** 从详情返回列表后，焦点回到这一行 */
  returnFocusId: string | null
  returnFocusKind: "asset" | "project" | null
  query: string
  previewOpen: boolean
  /** 预览哪一份总 Skill（运行环境 × Agent，compileKey）；null 或已不存在时取第一份 */
  previewKey: string | null
  previewFocus: PreviewFocus
  /** 一次性自动打开资源编辑弹窗的意图，由详情页消费后立即清空 */
  pendingEdit: PendingEdit | null
  /** 探测 Sheet 打开时显示哪台服务器 */
  probeSheetAssetId: string | null
  commandOpen: boolean
  navPosition: NavPosition
  /** P17b：侧栏宽度（184–256px，默认 208px） */
  sidebarWidth: number
  /** P17b：侧栏二级子导航或状态条触发的锚点滚动请求 */
  sectionAnchor: SectionAnchor | null
  /** 顶栏搜索框展开（PRD 6.3） */
  searchOpen: boolean
  importOpen: boolean
  agentsPage: AgentsPage
  /** 设置 → 数据 →「活动日志」（PRD 6.7：应用自己的活动不混进 Agent 的操作记录） */
  activityLogOpen: boolean
  /** 各视图主滚动区的位置，切回视图时恢复（PRD 6.3） */
  scrollByView: Partial<Record<ViewId, number>>

  setView: (view: ViewId, opts?: NavOptions) => void
  /** 顶栏的视图切换：再点一次「资源」从详情返回列表（PRD 6.4） */
  goToView: (view: ViewId) => void
  selectAsset: (id: string | null, opts?: NavOptions) => void
  selectProject: (id: string | null, opts?: NavOptions) => void
  openHealthServer: (assetId: string, overviewScroll?: number) => void
  openHealthEvent: (assetId: string, eventId: string, observedAtMs: number) => void
  closeHealthServer: () => void
  setHealthRange: (range: HealthTimeRange) => void
  setHealthFocusedEvent: (focused: HealthFocusedEvent | null) => void
  openTask: (taskId: string) => void
  closeTask: () => void
  setMemoryViewport: (viewport: MemoryViewportState) => void
  setMemorySearch: (query: string) => void
  setMemoryFocusKey: (key: string | null) => void
  focusMemorySearch: () => void
  /** 从项目或资源进入记忆的局部图谱 */
  openMemoryLocalGraph: (focus: MemoryNodeRef) => void
  /** P16e：切换局部图谱 1 跳 / 2 跳 */
  setMemoryLocalHops: (hops: 1 | 2) => void
  /** P16e：调整图谱力导向布局或标签密度 */
  setMemoryLayout: (patch: Partial<MemoryLayoutSettings>) => void
  /** P16e：恢复默认图谱布局设置 */
  resetMemoryLayout: () => void
  /** 退出局部图谱回到全图 */
  clearMemoryLocalGraph: () => void
  /** 从图谱单击或回车进入节点详情，保存当前视野、搜索与焦点 */
  openMemoryNodeFromGraph: (node: MemoryNodeRef) => void
  /** 在详情内沿关联连续跳转（保留首次离开图谱时的返回快照） */
  traverseMemoryNode: (node: MemoryNodeRef) => void
  /** 从动态、项目详情或资源详情直达独立知识详情 */
  openMemoryEntry: (entryId: string, fromAsset?: MemoryAssetReturnSnapshot) => void
  /** 从独立知识详情返回：若来自资源详情则返回原资源并恢复状态，否则回到图谱 */
  backFromMemory: (overrideFocusKey?: string | null) => void
  /** 回到记忆图谱并还原进入详情前的视野、搜索和焦点（节点已删除时可传入替代焦点） */
  backToMemoryGraph: (overrideFocusKey?: string | null) => void
  consumeMemoryRestore: () => void
  consumeAssetRestore: (assetId: string) => MemoryAssetReturnSnapshot | null
  startCreate: (kind?: CreateKind, opts?: NavOptions & { prefill?: CreatePrefill }) => void
  /** 回到资源列表（详情的「← 返回」、Esc、关闭添加弹窗） */
  closeInspector: (opts?: NavOptions) => void
  clearReturnFocus: () => void
  setQuery: (query: string) => void
  openPreview: (focus?: Omit<PreviewFocus, "seq">) => void
  setPreviewOpen: (open: boolean) => void
  setPreviewKey: (key: string) => void
  /** 关闭预览并直达某资源的编辑资料／连接弹窗（P10d） */
  openAssetEditor: (assetId: string, kind: PendingEdit["kind"]) => void
  /** 关闭预览并查看某资源详情（P10d） */
  openAssetDetail: (assetId: string) => void
  /** 关闭预览并直达 Agent 页对应的全局二级页（P10d） */
  openAgentsSubpage: (page: AgentsPage) => void
  /** 详情页消费一次性编辑意图 */
  consumePendingEdit: (assetId: string) => PendingEdit["kind"] | null
  /** 打开某台服务器的探测 Sheet（「探测」按钮、Toast 的「查看」） */
  openProbeSheet: (assetId: string) => void
  closeProbeSheet: () => void
  setCommandOpen: (open: boolean) => void
  setNavPosition: (pos: NavPosition) => void
  toggleNavPosition: () => void
  setSidebarWidth: (width: number) => void
  resetSidebarWidth: () => void
  jumpToSection: (view: ViewId, id: string) => void
  clearSectionAnchor: () => void
  setSearchOpen: (open: boolean) => void
  setImportOpen: (open: boolean) => void
  setAgentsPage: (page: AgentsPage) => void
  setActivityLogOpen: (open: boolean) => void
  saveScroll: (view: ViewId, top: number) => void
}

export const useUIStore = create<UIState>()((set, get) => ({
      view: "servers",
      viewSwitches: 0,
      selectedAssetId: null,
      selectedProjectId: null,
      selectedHealthAssetId: null,
      healthRange: "24h",
      healthFocusedEvent: null,
      healthOverviewScroll: 0,
      selectedTaskId: null,
      memoryNode: null,
      memoryLocalFocus: null,
      memoryLocalHops: 1,
      memoryLayout: { ...DEFAULT_MEMORY_LAYOUT },
      memoryViewport: { tx: 0, ty: 0, scale: 1, autoFit: true },
      memorySearch: "",
      memoryFocusKey: null,
      memoryReturn: null,
      memoryAssetReturn: null,
      assetRestorePending: null,
      memorySearchFocusSeq: 0,
      memoryRestorePending: false,
      creating: null,
      createPrefill: null,
      returnFocusId: null,
      returnFocusKind: null,
      query: "",
      previewOpen: false,
      previewKey: null,
      previewFocus: { seq: 0 },
      pendingEdit: null,
      probeSheetAssetId: null,
      commandOpen: false,
      navPosition: readNav(),
      sidebarWidth: readSidebarWidth(),
      sectionAnchor: null,
      searchOpen: false,
      importOpen: false,
      agentsPage: "main",
      activityLogOpen: false,
      scrollByView: {},

      setView: (view, opts) => {
        if (get().view === view) {
          opts?.then?.()
          return
        }
        guarded(opts, () => set((s) => ({ view, viewSwitches: s.viewSwitches + 1, previewOpen: false, pendingEdit: null, agentsPage: "main" })))
      },
      goToView: (view) => {
        if (get().view === view && view === "servers") get().closeInspector()
        else if (get().view === view && view === "health") get().closeHealthServer()
        else if (get().view === view && view === "agents") get().setAgentsPage("main")
        else if (get().view === view && view === "memory") get().backToMemoryGraph()
        else if (get().view === view && view === "activity") get().closeTask()
        else get().setView(view)
      },
      openHealthServer: (assetId, overviewScroll) =>
        set((s) => ({
          view: "health",
          viewSwitches: s.view === "health" ? s.viewSwitches : s.viewSwitches + 1,
          selectedHealthAssetId: assetId,
          healthFocusedEvent: null,
          healthOverviewScroll: overviewScroll ?? s.healthOverviewScroll,
        })),
      openHealthEvent: (assetId, eventId, observedAtMs) =>
        set((s) => ({
          view: "health",
          viewSwitches: s.view === "health" ? s.viewSwitches : s.viewSwitches + 1,
          selectedHealthAssetId: assetId,
          healthFocusedEvent: { eventId, observedAtMs },
        })),
      closeHealthServer: () => set({ selectedHealthAssetId: null, healthFocusedEvent: null }),
      setHealthRange: (healthRange) => set({ healthRange, healthFocusedEvent: null }),
      setHealthFocusedEvent: (healthFocusedEvent) => set({ healthFocusedEvent }),
      openTask: (taskId) => {
        const stay = get().view === "activity"
        guarded({ force: stay }, () =>
          set((st) => ({
            view: "activity",
            viewSwitches: st.view === "activity" ? st.viewSwitches : st.viewSwitches + 1,
            selectedTaskId: taskId,
            previewOpen: false,
            probeSheetAssetId: null,
          }))
        )
      },
      closeTask: () => set({ selectedTaskId: null }),
      setMemoryViewport: (memoryViewport) => set({ memoryViewport }),
      setMemorySearch: (memorySearch) => set({ memorySearch }),
      setMemoryFocusKey: (memoryFocusKey) => set({ memoryFocusKey }),
      focusMemorySearch: () => set((s) => ({ memorySearchFocusSeq: s.memorySearchFocusSeq + 1 })),
      openMemoryLocalGraph: (focus) => {
        const stay = get().view === "memory" && get().memoryNode === null
        guarded({ force: stay }, () =>
          set((st) => ({
            view: "memory",
            viewSwitches: st.view === "memory" ? st.viewSwitches : st.viewSwitches + 1,
            memoryNode: null,
            memoryLocalFocus: focus,
            memoryLocalHops: 1,
            memoryViewport: { tx: 0, ty: 0, scale: 1, autoFit: true },
            memorySearch: "",
            memoryFocusKey: null,
            memoryReturn: null,
            memoryAssetReturn: null,
            previewOpen: false,
            probeSheetAssetId: null,
          }))
        )
      },
      setMemoryLocalHops: (memoryLocalHops) =>
        set({
          memoryLocalHops,
          memoryViewport: { tx: 0, ty: 0, scale: 1, autoFit: true },
        }),
      setMemoryLayout: (patch) =>
        set((s) => ({ memoryLayout: { ...s.memoryLayout, ...patch } })),
      resetMemoryLayout: () =>
        set({
          memoryLayout: { ...DEFAULT_MEMORY_LAYOUT },
          memoryViewport: { tx: 0, ty: 0, scale: 1, autoFit: true },
        }),
      clearMemoryLocalGraph: () =>
        set({
          memoryLocalFocus: null,
          memoryLocalHops: 1,
          memoryViewport: { tx: 0, ty: 0, scale: 1, autoFit: true },
        }),
      openMemoryNodeFromGraph: (node) =>
        set((s) => ({
          memoryNode: node,
          memoryFocusKey: `${node.kind}:${node.id}`,
          memoryAssetReturn: null,
          memoryReturn: s.memoryReturn ?? {
            viewport: { ...s.memoryViewport, autoFit: false },
            query: s.memorySearch,
            focusKey: `${node.kind}:${node.id}`,
            localFocus: s.memoryLocalFocus,
            localHops: s.memoryLocalHops,
          },
        })),
      traverseMemoryNode: (node) => {
        const stay = get().view === "memory"
        guarded({ force: stay }, () =>
          set((st) => ({
            view: "memory",
            viewSwitches: st.view === "memory" ? st.viewSwitches : st.viewSwitches + 1,
            memoryNode: node,
            memoryReturn:
              st.memoryAssetReturn
                ? null
                : (st.memoryReturn ?? {
                    viewport: { ...st.memoryViewport, autoFit: st.memoryViewport.autoFit },
                    query: st.memorySearch,
                    focusKey: st.memoryFocusKey ?? `${node.kind}:${node.id}`,
                    localFocus: st.memoryLocalFocus,
                    localHops: st.memoryLocalHops,
                  }),
            previewOpen: false,
            probeSheetAssetId: null,
          }))
        )
      },
      openMemoryEntry: (entryId, fromAsset) => {
        const stay = get().view === "memory"
        guarded({ force: stay }, () =>
          set((st) => ({
            view: "memory",
            viewSwitches: st.view === "memory" ? st.viewSwitches : st.viewSwitches + 1,
            memoryNode: { kind: "memory", id: entryId },
            memoryFocusKey: `memory:${entryId}`,
            memoryReturn: fromAsset ? null : st.memoryReturn,
            memoryAssetReturn: fromAsset ?? null,
            previewOpen: false,
            probeSheetAssetId: null,
          }))
        )
      },
      backFromMemory: (overrideFocusKey) => {
        const snap = get().memoryAssetReturn
        if (snap) {
          set((s) => ({
            view: "servers",
            viewSwitches: s.view === "servers" ? s.viewSwitches : s.viewSwitches + 1,
            selectedAssetId: snap.assetId,
            selectedProjectId: null,
            creating: null,
            createPrefill: null,
            pendingEdit: null,
            memoryNode: null,
            memoryAssetReturn: null,
            assetRestorePending: snap,
            previewOpen: false,
            probeSheetAssetId: null,
          }))
          return
        }
        get().backToMemoryGraph(overrideFocusKey)
      },
      backToMemoryGraph: (overrideFocusKey) =>
        set((s) => {
          if (!s.memoryNode) return {}
          const snap = s.memoryReturn
          const nextFocus =
            overrideFocusKey !== undefined ? overrideFocusKey : (snap?.focusKey ?? s.memoryFocusKey)
          return {
            memoryNode: null,
            memoryReturn: null,
            memoryAssetReturn: null,
            memoryViewport: snap ? snap.viewport : s.memoryViewport,
            memorySearch: snap ? snap.query : s.memorySearch,
            memoryLocalFocus: snap ? snap.localFocus : s.memoryLocalFocus,
            memoryLocalHops: snap ? snap.localHops : s.memoryLocalHops,
            memoryFocusKey: nextFocus,
            memoryRestorePending: true,
          }
        }),
      consumeMemoryRestore: () => set({ memoryRestorePending: false }),
      consumeAssetRestore: (assetId) => {
        const pending = get().assetRestorePending
        if (!pending || pending.assetId !== assetId) return null
        set({ assetRestorePending: null })
        return pending
      },
      selectAsset: (selectedAssetId, opts) => {
        const s = get()
        if (s.selectedAssetId === selectedAssetId && !s.selectedProjectId && !s.creating) return
        // 切到另一项资源时回到默认 Tab；云平台和服务器的 Tab 内容不同，停在「动态」没有意义
        guarded(opts, () => set({ selectedAssetId, selectedProjectId: null, creating: null, createPrefill: null, pendingEdit: null }))
      },
      selectProject: (selectedProjectId, opts) => {
        const s = get()
        if (s.selectedProjectId === selectedProjectId && !s.selectedAssetId && !s.creating) return
        guarded(opts, () => set({ selectedProjectId, selectedAssetId: null, creating: null, createPrefill: null, pendingEdit: null }))
      },
      closeInspector: (opts) => {
        const s = get()
        if (!s.selectedAssetId && !s.selectedProjectId && !s.creating) return
        const returnFocusId = s.selectedProjectId ?? s.selectedAssetId
        const returnFocusKind = s.selectedProjectId ? "project" : s.selectedAssetId ? "asset" : null
        guarded(opts, () =>
          set({
            selectedAssetId: null,
            selectedProjectId: null,
            creating: null,
            createPrefill: null,
            pendingEdit: null,
            returnFocusId,
            returnFocusKind,
          })
        )
      },
      clearReturnFocus: () => set({ returnFocusId: null, returnFocusKind: null }),
      startCreate: (kind = "pick", opts) =>
        guarded(opts, () =>
          set((s) => ({
            creating: kind,
            createPrefill: opts?.prefill ?? null,
            selectedAssetId: null,
            selectedProjectId: null,
            view: "servers",
            viewSwitches: s.view === "servers" ? s.viewSwitches : s.viewSwitches + 1,
          }))
        ),
      setQuery: (query) => set({ query }),
      openPreview: (focus) =>
        set((s) => ({ previewOpen: true, probeSheetAssetId: null, previewFocus: { ...focus, seq: s.previewFocus.seq + 1 } })),
      setPreviewOpen: (previewOpen) => set(previewOpen ? { previewOpen, probeSheetAssetId: null } : { previewOpen }),
      setPreviewKey: (previewKey) => set({ previewKey }),
      openAssetEditor: (assetId, kind) => {
        const s = get()
        const stay = s.view === "servers" && s.selectedAssetId === assetId && !s.creating
        guarded({ force: stay }, () =>
          set((st) => ({
            view: "servers",
            viewSwitches: st.view === "servers" ? st.viewSwitches : st.viewSwitches + 1,
            selectedAssetId: assetId,
            selectedProjectId: null,
            creating: null,
            createPrefill: null,
            previewOpen: false,
            probeSheetAssetId: null,
            pendingEdit: { assetId, kind },
          }))
        )
      },
      openAssetDetail: (assetId) => {
        const s = get()
        const stay = s.view === "servers" && s.selectedAssetId === assetId && !s.creating
        guarded({ force: stay }, () =>
          set((st) => ({
            view: "servers",
            viewSwitches: st.view === "servers" ? st.viewSwitches : st.viewSwitches + 1,
            selectedAssetId: assetId,
            selectedProjectId: null,
            creating: null,
            createPrefill: null,
            previewOpen: false,
            probeSheetAssetId: null,
            pendingEdit: null,
          }))
        )
      },
      openAgentsSubpage: (page) => {
        const s = get()
        const stay = s.view === "agents"
        guarded({ force: stay }, () =>
          set((st) => ({
            view: "agents",
            viewSwitches: st.view === "agents" ? st.viewSwitches : st.viewSwitches + 1,
            agentsPage: page,
            previewOpen: false,
            probeSheetAssetId: null,
          }))
        )
      },
      consumePendingEdit: (assetId) => {
        const p = get().pendingEdit
        if (!p || p.assetId !== assetId) return null
        set({ pendingEdit: null })
        return p.kind
      },
      openProbeSheet: (assetId) => {
        const s = get()
        // 就在这台服务器的详情里时不离开，不用确认；预览和探测共用右侧，同时只开一个
        const stay = s.view === "servers" && s.selectedAssetId === assetId && !s.creating
        guarded({ force: stay }, () =>
          set((st) => ({
            selectedAssetId: assetId,
            selectedProjectId: null,
            creating: null,
            view: "servers",
            viewSwitches: st.view === "servers" ? st.viewSwitches : st.viewSwitches + 1,
            probeSheetAssetId: assetId,
            previewOpen: false,
          }))
        )
      },
      closeProbeSheet: () => set({ probeSheetAssetId: null }),
      setCommandOpen: (commandOpen) => set({ commandOpen }),
      setNavPosition: (navPosition) => {
        try {
          localStorage.setItem(NAV_KEY, navPosition)
        } catch {
          // 存不下就只在本次会话生效
        }
        set({ navPosition })
      },
      toggleNavPosition: () => get().setNavPosition(get().navPosition === "top" ? "side" : "top"),
      setSidebarWidth: (width) => {
        const clamped = clampSidebarWidth(width)
        try {
          localStorage.setItem(SIDEBAR_WIDTH_KEY, String(clamped))
        } catch {
          // 存不下就只在本次会话生效
        }
        set({ sidebarWidth: clamped })
      },
      resetSidebarWidth: () => get().setSidebarWidth(SIDEBAR_WIDTH_DEFAULT),
      jumpToSection: (view, id) => {
        const stay = get().view === view
        guarded({ force: stay }, () =>
          set((s) => ({
            view,
            viewSwitches: s.view === view ? s.viewSwitches : s.viewSwitches + 1,
            agentsPage: view === "agents" ? "main" : s.agentsPage,
            selectedAssetId: view === "servers" ? null : s.selectedAssetId,
            selectedProjectId: view === "servers" ? null : s.selectedProjectId,
            creating: view === "servers" ? null : s.creating,
            previewOpen: false,
            sectionAnchor: { view, id, seq: (s.sectionAnchor?.seq ?? 0) + 1 },
          }))
        )
      },
      clearSectionAnchor: () => set({ sectionAnchor: null }),
      setSearchOpen: (searchOpen) => set(searchOpen ? { searchOpen } : { searchOpen, query: "" }),
      setImportOpen: (importOpen) => set({ importOpen }),
      setAgentsPage: (agentsPage) => set({ agentsPage }),
      setActivityLogOpen: (activityLogOpen) => set({ activityLogOpen }),
      saveScroll: (view, top) => set((s) => ({ scrollByView: { ...s.scrollByView, [view]: top } })),
}))

/** 命令面板的「预览 Skill」：在当前视图打开预览；设置页没有预览，先切到 Agent 页再打开 */
export function openPreviewHere() {
  const s = useUIStore.getState()
  if (s.view === "settings" || s.view === "activity" || s.view === "memory") s.setView("agents", { then: () => useUIStore.getState().openPreview() })
  else s.openPreview()
}

/** Ctrl+\（PRD 6.9）：开着就关，否则同「预览 Skill」 */
export function togglePreview() {
  if (useUIStore.getState().previewOpen) useUIStore.getState().setPreviewOpen(false)
  else openPreviewHere()
}
