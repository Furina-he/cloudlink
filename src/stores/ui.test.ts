import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

import {
  clampSidebarWidth,
  SIDEBAR_WIDTH_DEFAULT,
  SIDEBAR_WIDTH_MAX,
  SIDEBAR_WIDTH_MIN,
  useUIStore,
} from "./ui"

describe("P17b sidebar width & section anchor state", () => {
  let backing: Map<string, string>

  beforeEach(() => {
    backing = new Map()
    vi.stubGlobal("localStorage", {
      getItem: (k: string) => backing.get(k) ?? null,
      setItem: (k: string, v: string) => {
        backing.set(k, v)
      },
      removeItem: (k: string) => {
        backing.delete(k)
      },
      clear: () => backing.clear(),
    })
    useUIStore.setState({
      view: "servers",
      agentsPage: "main",
      sidebarWidth: SIDEBAR_WIDTH_DEFAULT,
      sectionAnchor: null,
    })
  })

  afterEach(() => {
    vi.unstubAllGlobals()
  })

  it("clamps sidebar width within 184..256 and persists to localStorage", () => {
    expect(clampSidebarWidth(100)).toBe(SIDEBAR_WIDTH_MIN)
    expect(clampSidebarWidth(400)).toBe(SIDEBAR_WIDTH_MAX)
    expect(clampSidebarWidth(224.6)).toBe(225)

    useUIStore.getState().setSidebarWidth(240)
    expect(useUIStore.getState().sidebarWidth).toBe(240)
    expect(backing.get("cloudlink-sidebar-width")).toBe("240")

    useUIStore.getState().resetSidebarWidth()
    expect(useUIStore.getState().sidebarWidth).toBe(SIDEBAR_WIDTH_DEFAULT)
    expect(backing.get("cloudlink-sidebar-width")).toBe(String(SIDEBAR_WIDTH_DEFAULT))
  })

  it("jumps to view section anchors and resets Agents subpage when targeting main sections", () => {
    useUIStore.setState({ view: "agents", agentsPage: "rules" })
    useUIStore.getState().jumpToSection("agents", "agents-remote")
    const st = useUIStore.getState()
    expect(st.view).toBe("agents")
    expect(st.agentsPage).toBe("main")
    expect(st.sectionAnchor?.id).toBe("agents-remote")
  })
})
