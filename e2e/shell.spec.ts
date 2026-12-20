import { expect, test } from "@playwright/test"

import { collectConsoleErrors, detailTitle, openServer, ready, row, shot } from "./helpers"

// 应用外壳（PRD 6.2、6.11、6.12）：顶栏或侧栏、五项导航与标记、快捷键、命令面板
const NAV_VIEWS = ["资源", "Agent", "记忆", "动态", "设置"]
const SHORTCUT_VIEWS = ["资源", "Agent", "动态", "设置"]

test.describe("应用外壳", () => {
  test("顶栏：五项导航、资源数和动态圆点；不重复应用名、不自绘窗口按钮或拖动区", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await ready(page)
    const nav = page.getByRole("navigation", { name: "主导航" })
    for (const v of NAV_VIEWS) await expect(nav.getByRole("button", { name: new RegExp(`^${v}`) })).toBeVisible()
    await expect(nav.getByRole("button", { name: /^资源/ })).toHaveAttribute("aria-current", "page")
    await expect(nav.getByText("共 6 项资源")).toBeAttached()
    await expect(nav.getByText("有待确认的事项")).toBeAttached()
    await expect(page.locator("aside")).toHaveCount(0)
    await expect(page.getByRole("navigation", { name: "当前位置" })).toHaveCount(0)
    await expect(page.getByText("WSL Ubuntu-24.04")).toHaveCount(0)
    const banner = page.getByRole("banner")
    for (const name of ["搜索资源", "导航移到左侧", "添加"]) await expect(banner.getByRole("button", { name, exact: true })).toBeVisible()
    for (const name of ["最小化", "最大化或还原", "关闭"]) await expect(banner.getByRole("button", { name, exact: true })).toHaveCount(0)
    await expect(banner.getByText("CloudLink", { exact: true })).toHaveCount(0)
    await expect(page.locator("[data-tauri-drag-region]")).toHaveCount(0)
    // 浏览器只验证下层应用导航；真正的系统标题栏和窗口操作由隔离桌面验收覆盖。
    await shot(page, "shell-01-header")
    expect(errors).toEqual([])
  })

  test("Ctrl+Shift+S 切到侧栏并记住；侧栏底部是护栏状态", async ({ page }) => {
    await ready(page)
    await page.keyboard.press("Control+Shift+S")
    const aside = page.locator("aside")
    await expect(aside.getByRole("navigation", { name: "主导航" })).toBeVisible()
    await expect(aside.getByText("CloudLink", { exact: true })).toHaveCount(0)
    await expect(aside.getByText(/^护栏运行中/)).toBeVisible()
    await expect(page.getByRole("banner").getByRole("heading", { name: "资源" })).toBeVisible()
    await page.reload()
    await expect(page.locator("aside")).toBeVisible()
    await page.getByRole("button", { name: "导航移到顶部" }).click()
    await expect(page.locator("aside")).toHaveCount(0)
  })

  test("Ctrl+1 到 Ctrl+4 切换视图，焦点移到新视图标题", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await ready(page)
    for (const [i, v] of [...SHORTCUT_VIEWS.entries()].reverse()) {
      await page.keyboard.press(`Control+${i + 1}`)
      const h1 = page.getByRole("heading", { level: 1, name: v })
      await expect(h1).toBeAttached()
      await expect(h1).toBeFocused()
    }
    expect(errors).toEqual([])
  })

  test("命令面板：三组；按标识打开资源；跨视图跳转后仍停在那项资源的详情", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await ready(page)
    await page.keyboard.press("Control+k")
    const dialog = page.getByRole("dialog")
    const input = dialog.getByPlaceholder("输入视图、资源名称、标识或操作")
    await expect(input).toBeFocused()
    for (const g of ["跳转", "资源", "系统"]) await expect(dialog.getByText(g, { exact: true })).toBeVisible()
    await shot(page, "shell-02-command")

    await page.keyboard.type("sg-db")
    await expect(dialog.getByRole("option", { selected: true })).toContainText("新加坡数据库")
    await page.keyboard.press("Enter")
    await expect(dialog).toBeHidden()
    await expect(detailTitle(page)).toHaveText("新加坡数据库")

    await page.keyboard.press("Control+k")
    await expect(input).toBeFocused()
    await page.keyboard.type("前往设置")
    await page.keyboard.press("Enter")
    await expect(page.getByRole("heading", { level: 1, name: "设置" })).toBeVisible()
    await page.keyboard.press("Control+1")
    await expect(detailTitle(page)).toHaveText("新加坡数据库")
    // 再点顶栏「资源」回到列表
    await page.getByRole("navigation", { name: "主导航" }).getByRole("button", { name: /^资源/ }).click()
    await expect(detailTitle(page)).toHaveCount(0)
    await expect(row(page, "sg-db")).toBeVisible()
    expect(errors).toEqual([])
  })

  test("命令面板：针对当前资源的命令写出标识，输入标识就能搜到；没打开资源时不出现", async ({ page }) => {
    await ready(page)
    await page.keyboard.press("Control+k")
    const dialog = page.getByRole("dialog")
    await expect(dialog.getByRole("option", { name: /^测试 .+ 的连接$/ })).toHaveCount(0)
    await expect(dialog.getByRole("option", { name: "添加 GitHub" })).toHaveCount(1)
    await expect(dialog.getByRole("option", { name: /云平台 CLI/ })).toHaveCount(0)
    await expect(dialog.getByRole("option", { name: "全部改为确认变更" })).toHaveCount(1)
    await page.keyboard.press("Escape")
    await expect(dialog).toBeHidden()

    await openServer(page, "hk-edge")
    await page.keyboard.press("Control+k")
    await page.keyboard.type("hk-edge")
    await expect(dialog.getByRole("option", { name: "测试 香港边缘节点 的连接" })).toBeVisible()
    await expect(dialog.getByRole("option", { name: "探测 香港边缘节点" })).toBeVisible()
    await expect(dialog.getByRole("option", { name: /^把 香港边缘节点 切换为/ })).toBeVisible()
  })

  test("Ctrl+\\ 打开和关闭预览；设置页会先切到 Agent 页", async ({ page }) => {
    await ready(page)
    await page.keyboard.press("Control+Backslash")
    const dialog = page.getByRole("dialog", { name: "预览 Skill" })
    await expect(dialog).toBeVisible()
    // 宽窗口下左侧文件树切换文件，不再是一排标签
    const tree = dialog.getByRole("navigation", { name: "文件" })
    await expect(tree.getByRole("button", { name: /^SKILL\.md/ })).toHaveAttribute("aria-current", "page")
    await expect(dialog.getByRole("tab")).toHaveCount(0)
    await tree.getByRole("button", { name: /^health-check\.md/ }).click()
    await expect(tree.getByRole("button", { name: /^health-check\.md/ })).toHaveAttribute("aria-current", "page")
    await page.keyboard.press("Control+Backslash")
    await expect(dialog).toBeHidden()

    await page.keyboard.press("Control+4")
    await page.keyboard.press("Control+Backslash")
    await expect(dialog).toBeVisible()
    // Dialog 是模态的，背后的页面不在无障碍树里，用 DOM 确认已切到 Agent 页
    await expect(page.locator("h1#view-title")).toHaveText("Agent")
  })

  test("跳到主内容链接", async ({ page }) => {
    await ready(page)
    await page.keyboard.press("Tab")
    await expect(page.getByRole("link", { name: "跳到主内容" })).toBeFocused()
    await page.keyboard.press("Enter")
    await expect(page.getByRole("heading", { level: 1, name: "资源" })).toBeFocused()
  })

  test("最小窗口 760×520：资源行仍是两行，名称不被截断", async ({ page }) => {
    await page.setViewportSize({ width: 760, height: 520 })
    await ready(page)
    const rows = page.locator("[role=listitem]")
    await expect(rows).toHaveCount(6)
    for (const box of await rows.evaluateAll((els) => els.map((el) => el.getBoundingClientRect().height))) {
      expect(box).toBeGreaterThanOrEqual(56)
      expect(box).toBeLessThanOrEqual(64)
    }
    // 名称都完整显示（没有省略号）
    const clipped = await page.locator("#server-list .truncate").evaluateAll((els) => els.filter((el) => el.scrollWidth > el.clientWidth).map((el) => el.textContent))
    expect(clipped).toEqual([])
    await shot(page, "shell-03-760")
  })

  test("减少动态效果：弹层不缩放、不滑动，只淡入；没开时照常", async ({ browser }) => {
    // 取弹层上 tw-animate-css 用的缩放变量和 Sheet 的位移；动画进行中读也一样，变量在元素上而不是关键帧里
    const motionOf = async (reducedMotion: "reduce" | "no-preference") => {
      const context = await browser.newContext({ reducedMotion, viewport: { width: 900, height: 640 } })
      const page = await context.newPage()
      await ready(page)
      await page.keyboard.press("Control+n")
      const dialog = page.locator("[data-slot=dialog-content]")
      await expect(dialog).toBeVisible()
      const dialogScale = await dialog.evaluate((el) => getComputedStyle(el).getPropertyValue("--tw-enter-scale").trim())
      await page.keyboard.press("Escape")
      await expect(dialog).toHaveCount(0)
      await page.keyboard.press("Control+4")
      await page.getByRole("button", { name: "查看活动日志" }).click()
      const sheet = page.locator("[data-slot=sheet-content]")
      await expect(sheet).toBeVisible()
      // 开着的 Sheet 本来就没有位移，要看的是进场时的样式：关掉过渡、加上进场标记再读，读到的就是目标值
      const sheetShift = await sheet.evaluate((el) => {
        el.style.transition = "none"
        el.setAttribute("data-starting-style", "")
        const shift = getComputedStyle(el).translate
        el.removeAttribute("data-starting-style")
        el.style.transition = ""
        return shift
      })
      await context.close()
      return { dialogScale, sheetShift }
    }
    expect(await motionOf("reduce")).toEqual({ dialogScale: "1", sheetShift: "none" })
    const normal = await motionOf("no-preference")
    expect(normal.dialogScale).not.toBe("1")
    expect(normal.sheetShift).not.toBe("none")
  })
})

test.describe("键盘焦点（P6 无障碍复查）", () => {
  test("Ctrl+N 打开添加弹窗时焦点在第一张类型卡片上，不经过带 Tooltip 的关闭按钮，按一次 Esc 就关闭", async ({ page }) => {
    await ready(page)
    await page.keyboard.press("Control+n")
    const dialog = page.getByRole("dialog", { name: "添加资源" })
    await expect(dialog.getByRole("button", { name: /^SSH 服务器/ })).toBeFocused()
    await expect(page.locator("[data-slot=tooltip-content]")).toHaveCount(0)
    await page.keyboard.press("Escape")
    await expect(dialog).toHaveCount(0)
  })

  test("从顶栏「+」打开时焦点在第一个类型上，关闭后回到「+」", async ({ page }) => {
    await ready(page)
    const add = page.getByRole("banner").getByRole("button", { name: "添加", exact: true })
    await add.focus()
    await page.keyboard.press("Enter")
    await expect(page.getByRole("dialog").locator("[data-autofocus]")).toBeFocused()
    await expect(page.locator("[data-slot=tooltip-content]")).toHaveCount(0)
    await page.keyboard.press("Escape")
    await expect(page.getByRole("dialog")).toHaveCount(0)
    await expect(add).toBeFocused()
  })

  test("详情没有 Tab：从标题开始按 Tab 依次经过返回之后的操作和设置行", async ({ page }) => {
    await ready(page)
    await row(page, "hk-edge").focus()
    await page.keyboard.press("Enter")
    await expect(detailTitle(page)).toBeFocused()
    await expect(page.getByRole("tab")).toHaveCount(0)
    // 标题中的快捷改名可聚焦；之后依次是「测试连接」「⋯」和 Agent 权限设置（P16b 已将静态探测移入「服务与目录」）。
    await page.keyboard.press("Tab")
    await expect(page.getByRole("button", { name: "重命名 香港边缘节点" })).toBeFocused()
    await page.keyboard.press("Tab")
    await expect(page.getByRole("button", { name: "测试连接", exact: true })).toBeFocused()
    await page.keyboard.press("Tab")
    await expect(page.getByRole("button", { name: "更多操作", exact: true })).toBeFocused()
    await page.keyboard.press("Tab")
    await expect(page.getByRole("button", { name: "确认变更", exact: true })).toBeFocused()
  })

  test("护栏规则二级页：标题接收焦点，Esc 返回 Agent 页", async ({ page }) => {
    await ready(page)
    await page.keyboard.press("Control+2")
    await page.getByRole("button", { name: /^护栏规则/ }).click()
    await expect(page.getByRole("heading", { level: 1, name: "护栏规则" })).toBeFocused()
    await expect(page.getByRole("heading", { name: "两档都直接执行查询" })).toBeVisible()
    await page.keyboard.press("Escape")
    await expect(page.getByRole("button", { name: /^护栏规则/ })).toBeVisible()
  })

  test("移除护栏的确认框焦点停在「取消」上", async ({ page }) => {
    await ready(page)
    await page.keyboard.press("Control+2")
    await page.getByRole("button", { name: "Claude Code 的更多操作" }).click()
    await page.getByRole("menuitem", { name: /^移除护栏/ }).first().click()
    const confirm = page.getByRole("alertdialog")
    await expect(confirm.getByRole("button", { name: "取消" })).toBeFocused()
  })

  test("导入对话框打开时焦点不落在底部的开关上；Tab 先到「全选」", async ({ page }) => {
    await ready(page)
    await page.keyboard.press("Control+k")
    await page.keyboard.type("从 ssh config 导入")
    await page.keyboard.press("Enter")
    const dialog = page.getByRole("dialog", { name: "从 ssh config 导入主机" })
    await expect(dialog.getByRole("checkbox", { name: "全选" })).toBeVisible()
    await expect(dialog.getByRole("switch")).not.toBeFocused()
    await page.keyboard.press("Tab")
    await expect(dialog.getByRole("checkbox", { name: "全选" })).toBeFocused()
  })
})
