import {
  useEffect,
  useLayoutEffect,
  useRef,
  useSyncExternalStore,
  type ReactNode,
  type RefObject,
} from "react"

import { ScrollArea } from "@/components/ui/scroll-area"
import type { ViewId } from "@/lib/copy"
import { useUIStore } from "@/stores/ui"

let toolbarSlotEl: HTMLElement | null = null
const toolbarListeners = new Set<() => void>()

/** 由侧栏模式下的 AppHeader 通过回调 ref 登记/注销 #view-actions 容器 */
export function setToolbarSlot(el: HTMLElement | null) {
  if (toolbarSlotEl === el) return
  toolbarSlotEl = el
  for (const listener of toolbarListeners) listener()
}

function subscribeToolbarSlot(listener: () => void) {
  toolbarListeners.add(listener)
  return () => {
    toolbarListeners.delete(listener)
  }
}

function getToolbarSlot() {
  return toolbarSlotEl
}

/** 工具栏里给视图操作预留的位置（侧栏模式下 AppHeader 的 #view-actions），用 portal 渲染进去 */
export function useToolbarSlot() {
  const side = useUIStore((s) => s.navPosition === "side")
  const slot = useSyncExternalStore(subscribeToolbarSlot, getToolbarSlot, () => null)
  return side ? slot : null
}

/** 响应侧栏二级子导航（.nav-sub）或底部状态条触发的锚点平滑定位 */
export function useSectionAnchorScroll(view: ViewId) {
  const anchor = useUIStore((s) => (s.sectionAnchor?.view === view ? s.sectionAnchor : null))
  useEffect(() => {
    if (!anchor) return
    const reduced = window.matchMedia?.("(prefers-reduced-motion: reduce)").matches
    const scroll = () => {
      const el = document.getElementById(anchor.id)
      if (!el) return false
      el.scrollIntoView({ behavior: reduced ? "auto" : "smooth", block: "start" })
      return true
    }
    if (scroll()) {
      useUIStore.getState().clearSectionAnchor()
      return
    }
    const raf = window.requestAnimationFrame(() => {
      scroll()
      useUIStore.getState().clearSectionAnchor()
    })
    return () => window.cancelAnimationFrame(raf)
  }, [anchor])
}

/** 由视图切换触发的挂载才把焦点移到 h1（PRD 6.14），首次启动不抢焦点 */
export function useViewTitleFocus(ref: RefObject<HTMLElement | null>, focusTitle: boolean) {
  useEffect(() => {
    if (focusTitle) ref.current?.focus()
  }, [focusTitle, ref])
}

/**
 * 主滚动区的位置记在 useUIStore，切回视图时恢复（PRD 6.3）。
 * ready 为 false 时滚动区还没渲染（例如首次加载的 Skeleton），变为 true 后再接管
 */
export function useScrollRestore(
  view: ViewId,
  getViewport: () => HTMLElement | null | undefined,
  ready = true
) {
  const getRef = useRef(getViewport)
  useLayoutEffect(() => {
    if (!ready) return
    const viewport = getRef.current()
    if (!viewport) return
    viewport.scrollTop = useUIStore.getState().scrollByView[view] ?? 0
    return () => useUIStore.getState().saveScroll(view, viewport.scrollTop)
  }, [view, ready])
}

/** 一级视图的外框：h1 标题（tabIndex=-1，切换视图后接收焦点）加可滚动的内容区 */
export function ViewShell({
  view,
  title,
  focusTitle,
  titleHidden = false,
  children,
}: {
  view: ViewId
  title: string
  /** 由视图切换触发的挂载才移动焦点，首次启动不抢焦点 */
  focusTitle: boolean
  /** 标题只给读屏器（和资源配电盘一样，内容自己有可见的标题） */
  titleHidden?: boolean
  children: ReactNode
}) {
  const rootRef = useRef<HTMLDivElement>(null)
  const titleRef = useRef<HTMLHeadingElement>(null)

  useScrollRestore(view, () =>
    rootRef.current?.querySelector<HTMLElement>("[data-slot=scroll-area-viewport]")
  )
  useViewTitleFocus(titleRef, focusTitle)

  return (
    // 内容容器是 flex 列并且至少一屏高，首次启动的空状态（Empty 是 flex-1）才能铺满可视高度
    <ScrollArea ref={rootRef} className="min-h-0 flex-1" contentClassName="flex min-h-full flex-col">
      <div className="flex flex-1 flex-col gap-4 p-3">
        <h1
          id="view-title"
          ref={titleRef}
          tabIndex={-1}
          className={titleHidden ? "sr-only" : "text-base font-semibold outline-none"}
        >
          {title}
        </h1>
        {children}
      </div>
    </ScrollArea>
  )
}
