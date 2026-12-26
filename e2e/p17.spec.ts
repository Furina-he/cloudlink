import { mkdirSync } from "node:fs"
import { fileURLToPath } from "node:url"
import { expect, test, type Page } from "@playwright/test"

import { collectConsoleErrors, openServer, ready } from "./helpers"

const P17_SHOTS = fileURLToPath(new URL("../../test-results/p17", import.meta.url))
mkdirSync(P17_SHOTS, { recursive: true })

async function p17Shot(page: Page, name: string) {
  await page.mouse.move(0, 0)
  await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur())
  await page.screenshot({ path: `${P17_SHOTS}/${name}.png`, animations: "disabled" })
}

test.describe("P17 探针同步韧性与 Magpie 界面精修", () => {
  test("P17a：同步延迟脱敏诊断原因、探针温和升级提示与能力降级说明", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await page.setViewportSize({ width: 1000, height: 680 })
    await ready(page, "?monitorScenario=health-showcase")

    // 运行状况卡片：sg-db 呈现脱敏诊断原因（SSH 握手超时 15 秒）
    await page.locator("nav button", { hasText: "运行状况" }).first().click()
    await expect(page.getByTestId("health-overview")).toBeVisible()
    const sgCard = page.getByTestId("health-server-card-ast_sg_db")
    await expect(sgCard).toContainText("SSH 握手超时（15 秒）")

    // 运行状况详情：点击卡片进入，展示能力降级说明与活动日志入口（同步延迟时不催促升级，先核实恢复）
    await sgCard.click({ position: { x: 24, y: 18 } })
    await expect(page.getByTestId("health-detail-view")).toBeVisible()
    await expect(page.getByTestId("health-detail-view")).toContainText("systemd 事件订阅暂不可用")
    await expect(page.getByTestId("health-detail-open-log")).toBeVisible()

    // probe-upgrade 场景：运行状况卡片显示升级信号点，详情与服务器 MonitorGroup 温和展示升级与降级说明
    await ready(page, "?monitorScenario=probe-upgrade")
    await page.locator("nav button", { hasText: "运行状况" }).first().click()
    await expect(page.getByTestId("health-card-settings-ast_hk_edge")).toHaveAttribute("data-upgrade-available", "true")
    await page.getByTestId("health-server-card-ast_hk_edge").click({ position: { x: 24, y: 18 } })
    await expect(page.getByTestId("health-detail-upgrade-btn")).toBeVisible()
    await expect(page.getByTestId("health-detail-view")).toContainText("systemd 事件订阅暂不可用")
    await page.locator("nav button", { hasText: "资源" }).first().click()
    await openServer(page, "hk-edge")
    const monitorGroup = page.locator("#detail-monitor").locator("..")
    await expect(monitorGroup).toBeVisible()
    await expect(page.getByTestId("monitor-upgrade-btn")).toBeVisible()
    await expect(page.locator("main")).toContainText("systemd 事件订阅暂不可用")

    expect(errors).toEqual([])
  })

  test("P17b：Magpie 侧栏图标、稳定分组（无多余折叠子栏）、按需状态条、拖拽调宽与拖到底收起、单层面包屑页头", async ({
    page,
  }) => {
    const errors = collectConsoleErrors(page)
    await page.setViewportSize({ width: 1000, height: 680 })
    await page.addInitScript(() => {
      if (!sessionStorage.getItem("p17-init-done")) {
        localStorage.setItem("cloudlink-nav-position", "side")
        localStorage.removeItem("cloudlink-sidebar-width")
        sessionStorage.setItem("p17-init-done", "1")
      }
    })
    await ready(page, "?monitorScenario=health-showcase")

    const sidebar = page.getByTestId("app-sidebar")
    await expect(sidebar).toBeVisible()

    // 1. 全部 6 项一级导航具备 16px 图标与正确心智分组，侧栏左上角承接切换顶栏按钮且不展开冗余子导航
    const navButtons = sidebar.locator("button[data-sidebar-nav-item]")
    await expect(navButtons).toHaveCount(6)
    const iconCount = await navButtons.locator("svg").count()
    expect(iconCount).toBe(6)
    await expect(sidebar.getByText("基础设施", { exact: true })).toBeVisible()
    await expect(sidebar.getByText("协作与知识", { exact: true })).toBeVisible()
    await expect(sidebar.getByRole("button", { name: "导航移到顶部" })).toBeVisible()
    await expect(sidebar.getByTestId("sidebar-subnav")).toHaveCount(0)

    // 2. 底部锚定「设置」与可点击运行状态条（Claude Code 护栏已开启时展示）
    const statusStrip = page.getByTestId("sidebar-status-strip")
    await expect(statusStrip).toBeVisible()
    await expect(statusStrip).toContainText(/^护栏运行中/)

    // 3. 拖拽调宽（184..256）持久化与双击恢复默认（208px）
    const initialWidth = await sidebar.evaluate((el) => Math.round(el.getBoundingClientRect().width))
    expect(initialWidth).toBe(208)
    const resizer = page.getByTestId("sidebar-resizer")
    const box = await resizer.boundingBox()
    expect(box).not.toBeNull()
    await page.mouse.move(box!.x + box!.width / 2, box!.y + 120)
    await page.mouse.down()
    await page.mouse.move(box!.x + box!.width / 2 + 40, box!.y + 120)
    await page.mouse.up()
    const widened = await sidebar.evaluate((el) => Math.round(el.getBoundingClientRect().width))
    expect(widened).toBeGreaterThanOrEqual(240)
    expect(widened).toBeLessThanOrEqual(256)
    await page.reload()
    await expect(page.getByTestId("app-sidebar")).toBeVisible()
    const persisted = await page.getByTestId("app-sidebar").evaluate((el) => Math.round(el.getBoundingClientRect().width))
    expect(persisted).toBe(widened)
    await page.getByTestId("sidebar-resizer").dblclick()
    const resetWidth = await page.getByTestId("app-sidebar").evaluate((el) => Math.round(el.getBoundingClientRect().width))
    expect(resetWidth).toBe(208)

    // 4. 运行状况：无双顶栏，页级工具收敛到单层 header #view-actions；4 格 KPI 白卡可见
    await sidebar.locator("button[data-sidebar-nav-item='health']").click()
    await expect(page.getByTestId("health-overview")).toBeVisible()
    await expect(page.getByTestId("health-kpi-card")).toBeVisible()
    const headerTools = page.locator("header #view-actions")
    await expect(headerTools.getByTestId("health-range-group")).toBeVisible()
    await expect(headerTools.getByTestId("health-refresh-all-btn")).toBeVisible()

    // 5. Agent 页：不展开冗余侧栏子项；通过页面内「护栏规则」进入二级页，页头面包屑可点击返回且正文不重复「‹ Agent」按钮
    await sidebar.locator("button[data-sidebar-nav-item='agents']").click()
    await expect(sidebar.getByTestId("sidebar-subnav")).toHaveCount(0)
    await expect(headerTools.getByRole("button", { name: "预览 Skill" })).toBeVisible()
    await page.getByRole("button", { name: /^护栏规则/ }).click()
    await expect(page.getByRole("heading", { level: 1, name: "护栏规则" })).toBeVisible()
    await expect(page.locator("main").getByRole("button", { name: "返回 Agent" })).toHaveCount(0)
    const crumbNav = page.getByRole("banner").getByRole("navigation", { name: "当前位置" })
    await expect(crumbNav).toBeVisible()
    await expect(crumbNav).toContainText("护栏规则")
    await page.getByTestId("header-breadcrumb-parent").click()
    await expect(headerTools.getByRole("button", { name: "预览 Skill" })).toBeVisible()

    // 6. 设置页：同样不展开冗余子项，「设置」按钮位置保持稳定不跳动
    const settingsBtn = sidebar.locator("button[data-sidebar-nav-item='settings']")
    const settingsBeforeY = (await settingsBtn.boundingBox())!.y
    await settingsBtn.click()
    await expect(sidebar.getByTestId("sidebar-subnav")).toHaveCount(0)
    const settingsAfterY = (await settingsBtn.boundingBox())!.y
    expect(Math.abs(settingsAfterY - settingsBeforeY)).toBeLessThanOrEqual(1)

    // 7. 点击底部状态条跳转到动态视图
    await page.getByTestId("sidebar-status-strip").click()
    await expect(page.getByRole("heading", { name: "操作记录" })).toBeVisible()

    // 8. 窄窗 760×520 自动收窄侧栏至 184px 且运行状况无横向溢出
    await page.setViewportSize({ width: 760, height: 520 })
    const narrowWidth = await page.getByTestId("app-sidebar").evaluate((el) => Math.round(el.getBoundingClientRect().width))
    expect(narrowWidth).toBe(184)
    await page.getByTestId("app-sidebar").locator("button[data-sidebar-nav-item='health']").click()
    await expect(page.getByTestId("health-overview")).toBeVisible()
    const overflowX = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)
    expect(overflowX).toBeLessThanOrEqual(2)

    // 9. 向左拖到底（<120px）像 Magpie 一样收起回顶栏，且保留之前保存的宽度
    await page.setViewportSize({ width: 1000, height: 680 })
    const collapseBox = (await page.getByTestId("sidebar-resizer").boundingBox())!
    await page.mouse.move(collapseBox.x + collapseBox.width / 2, collapseBox.y + 120)
    await page.mouse.down()
    await page.mouse.move(90, collapseBox.y + 120)
    await page.mouse.up()
    await expect(page.getByTestId("app-sidebar")).toHaveCount(0)

    expect(errors).toEqual([])
  })

  test("P17b 状态条「正常即隐身」：未安装可选 Claude Code 护栏且远程未开时隐藏，真实异常时才提示", async ({
    page,
  }) => {
    const errors = collectConsoleErrors(page)
    await page.setViewportSize({ width: 1000, height: 680 })
    await page.addInitScript(() => localStorage.setItem("cloudlink-nav-position", "side"))

    // 1. 仅未安装 Claude Code Hook、远程未开：不误报「护栏未生效」，状态条隐身
    await ready(page, "?mock=guard-off")
    await expect(page.getByTestId("app-sidebar")).toBeVisible()
    await expect(page.getByTestId("sidebar-status-strip")).toHaveCount(0)
    await expect(page.getByTestId("app-sidebar")).not.toContainText("护栏未生效")
    await p17Shot(page, "p17-servers-side-noguard-1000")

    // 2. 已启用的 Claude Code Hook 真实异常（degraded）：展示琥珀提示「Claude Code 护栏异常」
    await ready(page, "?mock=degraded")
    const brokenStrip = page.getByTestId("sidebar-status-strip")
    await expect(brokenStrip).toBeVisible()
    await expect(brokenStrip).toHaveAttribute("data-status-tone", "warn")
    await expect(brokenStrip).toContainText("Claude Code 护栏异常")

    expect(errors).toEqual([])
  })

  test("P17c：按钮尺度与去下沉、统一凹槽分段器、灰底弹出 Select 与 760px 单列对齐", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await page.setViewportSize({ width: 1000, height: 680 })
    await page.addInitScript(() => localStorage.setItem("cloudlink-nav-position", "side"))
    await ready(page, "?monitorScenario=health-showcase")

    // 无任何 Button 残留 translate-y-px
    const jitterCount = await page.locator("[data-slot='button']").evaluateAll((els) =>
      els.filter((el) => el.className.includes("translate-y-px")).length
    )
    expect(jitterCount).toBe(0)

    // 设置页：全部 Segmented Control 使用 segmented 凹槽变体（无 outline 拼框）
    await page.locator("button[data-sidebar-nav-item='settings']").click()
    await expect(page.locator("[data-slot='toggle-group'][data-variant='segmented']")).toHaveCount(3)
    await expect(page.locator("[data-slot='toggle-group'][data-variant='outline']")).toHaveCount(0)

    // 动态页：筛选使用 segmented + 灰底弹出 Select + 760px 内容宽度
    await page.locator("button[data-sidebar-nav-item='activity']").click()
    await expect(page.locator("[data-slot='toggle-group'][data-variant='segmented']")).toHaveCount(1)
    const selectTrigger = page.locator("[data-slot='select-trigger']").first()
    await expect(selectTrigger).toBeVisible()
    const triggerBg = await selectTrigger.evaluate((el) => getComputedStyle(el).backgroundColor)
    expect(triggerBg).not.toBe("rgba(0, 0, 0, 0)")

    // 服务器详情：档位切换使用 segmented 凹槽变体
    await page.locator("button[data-sidebar-nav-item='servers']").click()
    await openServer(page, "hk-edge")
    await expect(page.locator("[data-slot='toggle-group'][data-variant='segmented']")).toHaveCount(1)

    expect(errors).toEqual([])
  })

  test("P17 视觉验收截图（1000×680 与 760×520、浅/深色、顶栏/侧栏）", async ({ page }) => {
    const errors = collectConsoleErrors(page)

    // --- 1000×680 侧栏 浅色 ---
    await page.setViewportSize({ width: 1000, height: 680 })
    await page.addInitScript(() => {
      localStorage.setItem("cloudlink-nav-position", "side")
      localStorage.setItem("cloudlink-sidebar-width", "208")
    })
    await page.emulateMedia({ colorScheme: "light" })
    await ready(page, "?monitorScenario=health-showcase")
    await p17Shot(page, "p17-servers-side-light-1000")

    // 服务器详情（含面包屑 + 凹槽档位切换）
    await openServer(page, "hk-edge")
    await p17Shot(page, "p17-detail-side-light-1000")
    // 点击面包屑父级返回资源列表
    await page.getByTestId("header-breadcrumb-parent").click()
    await expect(page.locator("[data-grid-cell][data-handle='hk-edge']")).toBeVisible()

    // 运行状况（无双顶栏 + KPI 白卡 + 脱敏诊断与升级提示）
    await page.locator("button[data-sidebar-nav-item='health']").click()
    await expect(page.getByTestId("health-overview")).toBeVisible()
    await expect(page.getByTestId("health-server-card-ast_sg_db")).toContainText("峰值")
    await p17Shot(page, "p17-health-side-light-1000")

    // Agent（无冗余侧栏子项 + 页头预览按钮）与 护栏规则（含面包屑，无重复返回按钮）
    await page.locator("button[data-sidebar-nav-item='agents']").click()
    await expect(page.getByRole("list", { name: "已检测到" })).toBeVisible()
    await p17Shot(page, "p17-agents-side-light-1000")
    await page.getByRole("button", { name: /^护栏规则/ }).click()
    await expect(page.getByRole("heading", { level: 1, name: "护栏规则" })).toBeVisible()
    await p17Shot(page, "p17-agents-rules-side-light-1000")

    // 动态（760px 对齐 + 灰底弹出 Select + 凹槽筛选）
    await page.locator("button[data-sidebar-nav-item='activity']").click()
    await expect(page.getByRole("heading", { level: 4, name: "今天" })).toBeVisible()
    await p17Shot(page, "p17-activity-side-light-1000")

    // 打开下拉选择检查 rounded-popover 与 --shadow
    await page.locator("[data-slot='select-trigger']").first().click()
    await expect(page.locator("[data-slot='select-content']")).toBeVisible()
    await p17Shot(page, "p17-select-popover-light-1000")
    await page.keyboard.press("Escape")

    // 设置（无冗余侧栏子项 + 全部凹槽滑块 + 轻危险重置按钮 + 强确认 AlertDialog）
    await page.locator("button[data-sidebar-nav-item='settings']").click()
    await expect(page.getByRole("heading", { level: 3, name: "危险操作" })).toBeAttached()
    await p17Shot(page, "p17-settings-side-light-1000")

    // 滚动到危险操作并打开重置确认弹窗核查两级危险按钮（浅色 + 深色）
    const resetBtn = page.getByRole("button", { name: /^重置 CloudLink/ })
    await resetBtn.scrollIntoViewIfNeeded()
    await resetBtn.click()
    await expect(page.getByRole("alertdialog")).toBeVisible()
    await p17Shot(page, "p17-danger-dialog-light-1000")
    await page.evaluate(() => document.documentElement.classList.add("dark"))
    await p17Shot(page, "p17-danger-dialog-dark-1000")
    await page.keyboard.press("Escape")
    await expect(page.getByRole("alertdialog")).toHaveCount(0)

    // --- 1000×680 侧栏 深色 ---
    await page.locator("#settings-appearance").scrollIntoViewIfNeeded()
    await p17Shot(page, "p17-settings-side-dark-1000")

    await page.locator("button[data-sidebar-nav-item='health']").click()
    await expect(page.getByTestId("health-overview")).toBeVisible()
    await p17Shot(page, "p17-health-side-dark-1000")

    await page.locator("button[data-sidebar-nav-item='servers']").click()
    await expect(page.locator("[data-grid-cell][data-handle='hk-edge']")).toBeVisible()
    await p17Shot(page, "p17-servers-side-dark-1000")

    await page.locator("button[data-sidebar-nav-item='activity']").click()
    await expect(page.getByRole("heading", { name: "操作记录" })).toBeVisible()
    await p17Shot(page, "p17-activity-side-dark-1000")

    // --- 760×520 紧凑窗口 侧栏 浅色 ---
    await page.evaluate(() => document.documentElement.classList.remove("dark"))
    await page.setViewportSize({ width: 760, height: 520 })
    await page.locator("button[data-sidebar-nav-item='servers']").click()
    await expect(page.locator("[data-grid-cell][data-handle='hk-edge']")).toBeVisible()
    await p17Shot(page, "p17-servers-side-light-760")

    await page.locator("button[data-sidebar-nav-item='health']").click()
    await expect(page.getByTestId("health-overview")).toBeVisible()
    await p17Shot(page, "p17-health-side-light-760")

    // --- 1000×680 顶栏 浅色 & 深色 ---
    await page.setViewportSize({ width: 1000, height: 680 })
    await page.getByRole("button", { name: "导航移到顶部" }).click()
    await expect(page.getByTestId("health-overview")).toBeVisible()
    await p17Shot(page, "p17-health-top-light-1000")

    await page.locator("nav button", { hasText: "资源" }).first().click()
    await expect(page.locator("[data-grid-cell][data-handle='hk-edge']")).toBeVisible()
    await p17Shot(page, "p17-servers-top-light-1000")

    await page.evaluate(() => document.documentElement.classList.add("dark"))
    await p17Shot(page, "p17-servers-top-dark-1000")

    expect(errors).toEqual([])
  })
})
