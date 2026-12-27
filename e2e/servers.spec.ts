import { expect, test, type Page } from "@playwright/test"

import { back, collectConsoleErrors, detailTitle, editResource, inspector, openServer, ready, row, setSshAlias, shot, toastText } from "./helpers"

// 资源视图（PRD 6.4、6.5、6.10）：两行资源列表、全宽查看详情、当前页编辑草稿、SSH 一步到位与云平台 CLI 向导

// 填表时标题是「添加 SSH 服务器」，点连接后同一个区域切到「连接 <显示名称>」的连接过程
const sshForm = (page: Page) => page.getByRole("region", { name: /^(添加 SSH 服务器|连接 )/ })
const connectEnable = (page: Page) => sshForm(page).getByRole("button", { name: /^(连接并启用|重新连接)/ })

/** 连接过程里就地问的「让 Agent 能用别名连接」（PRD 6.5） */
const includeAsk = (page: Page) => sshForm(page).getByTestId("connect-include")

/** 添加 SSH 服务器：填地址、用户和名称；这里默认改选 ssh-agent，不用填密码或选私钥文件 */
async function fillNew(page: Page, name: string, host: string, user = "root", method = "ssh-agent", alias?: string) {
  await page.keyboard.press("Control+n")
  await page.getByRole("button", { name: /^SSH 服务器/ }).click()
  const form = sshForm(page)
  await expect(form.getByLabel("地址")).toBeFocused()
  await form.getByLabel("地址").fill(host)
  await form.getByLabel("用户").fill(user)
  await form.getByRole("radio", { name: method, exact: true }).or(form.getByRole("button", { name: method, exact: true })).click()
  await form.getByLabel(/^名称/).fill(name)
  if (alias) await setSshAlias(form, alias)
  return form
}

test.describe("资源视图：PRD 6.10 状态", () => {
  test("首次加载：超过 150ms 显示 Skeleton", async ({ page }) => {
    await page.goto("/?mock=slow")
    await expect(page.locator("#server-list [data-slot=skeleton]").first()).toBeVisible()
    await shot(page, "state-01-loading")
    await expect(row(page, "hk-edge")).toBeVisible({ timeout: 10_000 })
  })

  test("列表为空：居中引导、不含虚构别名或复制按钮的示例、添加和导入；顶栏不显示 +", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await page.goto("/?mock=empty")
    await expect(page.getByRole("heading", { name: "添加第一项资源或项目" })).toBeVisible()
    await expect(page.getByText("看看服务器的磁盘还剩多少，或检查这个项目的线上部署状态", { exact: true })).toBeVisible()
    await expect(page.getByText("看看 hk-edge 的磁盘还剩多少")).toHaveCount(0)
    await expect(page.getByRole("button", { name: "复制示例" })).toHaveCount(0)
    await expect(page.getByRole("button", { name: "从 ~/.ssh/config 导入 · 3 台" })).toBeVisible()
    // 列的是 Agent 品牌，不列「通用目录」这样的目录名（PRD 6.9）
    const detected = page.getByText(/检测到.*资源启用后会自动同步给它们/)
    await expect(detected).toBeVisible()
    await expect(detected).toContainText("Claude Code")
    await expect(detected).not.toContainText("通用目录")
    await expect(page.getByRole("banner").getByRole("button", { name: "添加", exact: true })).toHaveCount(0)
    // 没有资源时导航上的「资源」不显示 0
    await expect(page.getByRole("navigation", { name: "主导航" }).getByRole("button", { name: /^资源/ })).toHaveText("资源")
    // 内容在可视高度里上下居中
    const viewport = (await page.locator("main [data-slot=scroll-area-viewport]").first().boundingBox())!
    const block = (await page.getByRole("heading", { name: "添加第一项资源或项目" }).locator("xpath=../..").boundingBox())!
    expect(Math.abs(block.y + block.height / 2 - (viewport.y + viewport.height / 2))).toBeLessThan(24)
    await shot(page, "state-02-empty")
    await page.getByRole("button", { name: "添加资源", exact: true }).click()
    await expect(page.getByRole("dialog", { name: "添加资源" })).toBeVisible()
    await page.getByRole("button", { name: /^SSH 服务器/ }).click()
    await expect(sshForm(page)).toBeVisible()
    expect(errors).toEqual([])
  })

  test("搜索无结果：没有匹配的资源，清除搜索", async ({ page }) => {
    await ready(page)
    await page.keyboard.press("/")
    await page.keyboard.type("不存在的主机")
    await expect(page.getByText("没有匹配的资源")).toBeVisible()
    await shot(page, "state-03-no-match")
    await page.locator("#server-list").getByRole("button", { name: "清除搜索" }).click()
    await expect(row(page, "dev-box")).toBeVisible()
  })

  test("IPC 失败：错误提示带重试和打开日志目录，重试后恢复", async ({ page }) => {
    await page.goto("/?mock=fail")
    const alert = page.getByRole("alert").filter({ hasText: "加载数据失败" })
    await expect(alert).toContainText("database is locked")
    await expect(alert.getByRole("button", { name: "打开日志目录" })).toBeVisible()
    await shot(page, "state-04-ipc-error")
    await alert.getByRole("button", { name: "重试" }).click()
    await expect(row(page, "hk-edge")).toBeVisible()
    await expect(alert).toBeHidden()
  })

  test("首屏：两组两行单名称资源行；自动运维保持中性样式；异常就地给出修复按钮；正常即隐身", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await ready(page)
    await expect(page.locator("#detail-title")).toHaveCount(0)
    await expect(page.getByRole("heading", { level: 2, name: /^服务器/ })).toBeVisible()
    await expect(page.getByRole("heading", { level: 2, name: /^云平台/ })).toBeVisible()
    await expect(page.getByText("权限档位")).toHaveCount(0)
    // 自动运维保持中性样式（P10a 移除琥珀色提醒与生产标记）
    const sgMode = page.getByRole("button", { name: /^新加坡数据库 的档位：自动运维$/ })
    await expect(sgMode).toBeVisible()
    await expect(sgMode).not.toHaveClass(/text-warning/)
    await expect(page.getByRole("button", { name: /^香港边缘节点 的档位：确认变更$/ })).toBeVisible()
    // dev-box 只用密码；vercel 在 WSL 未登录
    const list = page.locator("#server-list")
    await expect(list.getByRole("button", { name: "改用密钥登录" })).toBeVisible()
    await expect(list.getByText("WSL 未登录")).toBeVisible()
    await expect(list.getByRole("button", { name: "去登录" })).toBeVisible()
    // 云平台不写账号和范围摘要，这些在详情里
    await expect(list.getByText(/me@example.com|2 个域名/)).toHaveCount(0)
    await expect(list.getByText("生产", { exact: true })).toHaveCount(0)
    // 单名称体验：列表行不并排挂出 SSH 别名
    await expect(list.getByText("hk-edge", { exact: true })).toHaveCount(0)
    await expect(list.getByText("sg-db", { exact: true })).toHaveCount(0)
    await expect(list.getByText("dev-box", { exact: true })).toHaveCount(0)
    // 正常连接不写「已连接 · Ubuntu …」，云平台不写「vercel Vercel · vercel」
    await expect(list.getByText(/已连接|Ubuntu|已就绪|生产环境已启用自动运维/)).toHaveCount(0)
    await expect(list.getByText("cf", { exact: true })).toHaveCount(0)
    await shot(page, "state-05-panel")
    expect(errors).toEqual([])
  })

  test("点击资源行进入全宽详情，焦点在标题；Esc、「‹ 资源」都回到列表，焦点回到那一行", async ({ page }) => {
    await ready(page)
    await openServer(page, "hk-edge")
    await expect(detailTitle(page)).toBeFocused()
    await expect(detailTitle(page)).toHaveText("香港边缘节点")
    const panel = inspector(page)
    // 详情标题不并排显示 SSH 别名；「连接信息」默认收在服务器分组卡内，展开后显示 SSH Host
    await expect(panel.locator("header").getByText("hk-edge", { exact: true })).toHaveCount(0)
    const serverSection = panel.locator("section").filter({ has: page.locator("#detail-server") })
    const connFold = serverSection.getByTestId("fold-connection")
    await expect(connFold).toHaveAttribute("aria-expanded", "false")
    await expect(connFold).toContainText("hk-edge")
    await connFold.click()
    await expect(serverSection.getByText("SSH Host", { exact: true })).toBeVisible()
    await expect(serverSection.getByText("hk-edge", { exact: true }).first()).toBeVisible()
    // Agent 权限组无生产环境开关
    await expect(panel.getByRole("switch", { name: "生产环境" })).toHaveCount(0)
    // 没有 Tab：一路向下是分组的设置式列表
    await expect(panel.getByRole("tab")).toHaveCount(0)
    for (const g of ["Agent 权限", "服务器", "资料与记忆", "红线", "最近动态"]) {
      await expect(panel.getByRole("heading", { level: 3, name: new RegExp(`^${g}`) })).toBeVisible()
    }
    await page.keyboard.press("Escape")
    await expect(detailTitle(page)).toHaveCount(0)
    await expect(row(page, "hk-edge")).toBeFocused()
    await openServer(page, "sg-db")
    await back(page)
    await expect(row(page, "sg-db")).toBeFocused()
  })

  test("详情：未列入时才浮现问题行和修复入口；编译警告；最近动态有笔记和操作记录", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await ready(page)
    await openServer(page, "hk-edge")
    const panel = inspector(page)
    await expect(panel.getByText("WSL Ubuntu-24.04 里的 Claude Code 还用不了这台服务器")).toBeVisible()
    await expect(panel.getByRole("button", { name: "配置私钥" })).toBeVisible()
    await expect(panel.getByText("这里的红线写给 Agent 看。本机执行入口按资源模式检查。Claude Code 护栏会检查可识别的直连命令。")).toBeVisible()
    await shot(page, "state-06-detail-hk-edge")
    await expect(panel.getByRole("button", { name: /条 Agent 笔记等你确认/ })).toBeVisible()
    const recent = panel.getByRole("list", { name: "最近的操作记录" })
    await expect(recent).toBeVisible()
    await recent.scrollIntoViewIfNeeded()
    await shot(page, "state-07-detail-activity")

    await back(page)
    await openServer(page, "sg-db")
    await expect(page.getByText(/有警告：1 条/)).toBeVisible()
    // 一切正常时不罗列环境矩阵
    await expect(inspector(page).getByText(/未列入/)).toHaveCount(0)
    await shot(page, "state-08-detail-sg-db")

    await back(page)
    await openServer(page, "dev-box")
    await expect(inspector(page).getByText(/只用密码认证，Agent 无法输入密码/)).toBeVisible()
    await shot(page, "state-09-detail-dev-box")
    expect(errors).toEqual([])
  })

  test("编译受阻：控制头的摘要，点击打开预览并定位到出问题文件与修复入口", async ({ page }) => {
    await ready(page, "?mock=degraded")
    await openServer(page, "hk-edge")
    const blocked = inspector(page).getByRole("button", { name: /编译受阻/ })
    await expect(blocked).toBeVisible()
    await shot(page, "state-10-compile-blocked")
    await blocked.click()
    const dialog = page.getByRole("dialog", { name: "预览 Skill" })
    await expect(dialog).toBeVisible()
    // P10d：直接定位到出问题的 hk-edge.md，顶部带直达修复按钮和次要「查看位置」
    const tree = dialog.getByRole("navigation", { name: "文件" })
    await expect(tree.getByRole("button", { name: /^hk-edge\.md/ })).toHaveAttribute("aria-current", "page")
    await expect(dialog.getByRole("button", { name: "去编辑资料" })).toBeVisible()
    await shot(page, "state-11-preview-lint")
    // 切到 SKILL.md 时不跨文件霸屏
    await tree.getByRole("button", { name: /^SKILL\.md/ }).click()
    await expect(tree.getByRole("button", { name: /^SKILL\.md/ })).toHaveAttribute("aria-current", "page")
    await expect(dialog.locator("#preview-lint-heading")).toHaveCount(0)
    // 点左下角错误计数跳回 hk-edge.md，再点「查看位置」切源码高亮行
    await dialog.getByRole("complementary").getByRole("button", { name: /^\d+ 错误/ }).click()
    await expect(tree.getByRole("button", { name: /^hk-edge\.md/ })).toHaveAttribute("aria-current", "page")
    await dialog.getByRole("button", { name: "查看位置" }).first().click()
    await expect(dialog.locator('[data-slot="code-block-line"][aria-current="true"]')).toBeVisible()
  })

  test("资料以查看为主：更多菜单打开草稿，统一保存后更新同一详情；连接另开弹窗，取消不保存", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await ready(page)
    await openServer(page, "dev-box")
    const panel = inspector(page)
    await expect(panel.getByRole("textbox")).toHaveCount(0)
    const profile = await editResource(page, "编辑资料")
    await profile.getByRole("textbox", { name: /^名称/ }).fill("开发机（改）")
    // 输入和失焦只改草稿，不修改背景详情，也不出现旧的即时保存提示。
    await profile.getByRole("textbox", { name: /^名称/ }).press("Tab")
    await expect(detailTitle(page)).toHaveText("开发机")
    await expect(toastText(page, "已保存")).toHaveCount(0)
    await shot(page, "state-12-profile-draft")
    await profile.getByRole("button", { name: "保存修改", exact: true }).click()
    await expect(profile).toHaveCount(0)
    await expect(toastText(page, "已保存")).toBeVisible()
    await expect(detailTitle(page)).toHaveText("开发机（改）")
    await expect(page.locator('[data-handle="dev-box"]')).toBeVisible()
    // 连接与普通资料分开；无改动取消直接关闭。
    const dialog = await editResource(page, "编辑连接")
    await expect(dialog.getByLabel("地址")).toBeVisible()
    await shot(page, "state-13-edit-connection")
    await dialog.getByRole("button", { name: "取消", exact: true }).click()
    await expect(dialog).toHaveCount(0)
    await back(page)
    await expect(row(page, "dev-box")).toHaveAccessibleName(/开发机（改）/)
    expect(errors).toEqual([])
  })
})

test.describe("资源行右侧的档位与 Agent（PRD 6.4）", () => {
  test("档位菜单：任意资源切到自动运维在菜单底部轻确认，保持中性样式，提示条可撤销；切回确认变更不确认", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await ready(page)
    await page.getByRole("button", { name: /^香港边缘节点 的档位：确认变更$/ }).click()
    const menu = page.getByRole("menu")
    await menu.getByRole("menuitemradio", { name: /^自动运维/ }).click()
    await expect(menu.getByRole("alert")).toHaveText(/为 香港边缘节点 启用自动运维/)
    await expect(menu.getByRole("alert")).not.toContainText("生产环境")
    await shot(page, "mode-01-confirm")
    await menu.getByRole("button", { name: "切换" }).click()
    const switched = page.getByRole("button", { name: /^香港边缘节点 的档位：自动运维$/ })
    await expect(switched).toBeVisible()
    await expect(switched).not.toHaveClass(/text-warning/)
    await expect(page.locator("#detail-title")).toHaveCount(0)
    await shot(page, "mode-02-neutral")
    // 提示条「撤销」回到确认变更
    await page.locator("[data-slot=toast]").getByRole("button", { name: "撤销" }).click()
    await expect(page.getByRole("button", { name: /^香港边缘节点 的档位：确认变更$/ })).toBeVisible()
    // 任意资源切回确认变更不用确认；再次切回自动运维同样需要轻确认
    await page.getByRole("button", { name: /^开发机 的档位：自动运维$/ }).click()
    await page.getByRole("menu").getByRole("menuitemradio", { name: /^确认变更/ }).click()
    await expect(page.getByRole("button", { name: /^开发机 的档位：确认变更$/ })).toBeVisible()
    await page.getByRole("button", { name: /^开发机 的档位：确认变更$/ }).click()
    const devMenu = page.getByRole("menu")
    await devMenu.getByRole("menuitemradio", { name: /^自动运维/ }).click()
    await expect(devMenu.getByRole("alert")).toHaveText(/为 开发机 启用自动运维/)
    await devMenu.getByRole("button", { name: "取消" }).click()
    await page.keyboard.press("Escape")
    expect(errors).toEqual([])
  })

  test("Agent 开关：点亮保存选择，不打开详情；未列入不能冒报同步，未验证不能点亮新目标", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await ready(page)
    const list = page.locator("#server-list")
    const universal = list.getByRole("button", { name: "将 香港边缘节点 分发给 通用目录" })
    await expect(list.getByRole("button", { name: "将 香港边缘节点 分发给 Claude Code" })).toHaveAttribute("aria-pressed", "true")
    await expect(universal).toHaveAttribute("aria-pressed", "false")
    await universal.click()
    await expect(universal).toHaveAttribute("aria-pressed", "true")
    const feedback = toastText(page, "香港边缘节点 的选择已保存，但还没有同步成功")
    await expect(feedback).toBeVisible()
    await expect(feedback).toContainText("通用目录（WSL）：WSL Ubuntu-24.04 中没有配置私钥")
    await expect(toastText(page, "已把 香港边缘节点 分发给 通用目录")).toHaveCount(0)
    await expect(page.locator("#detail-title")).toHaveCount(0)

    // dev-box 只用密码：没点亮的按钮不可用
    await expect(list.getByRole("button", { name: "将 开发机 分发给 Claude Code" })).toBeDisabled()

    // 通用目录只在 WSL 启用；hk-edge 在 WSL 没有私钥，问题行标题列出两个 Agent
    await openServer(page, "hk-edge")
    await expect(inspector(page).getByText(/^WSL Ubuntu-24.04 里的 .*通用.* 还用不了这台服务器$/)).toBeVisible()
    await shot(page, "breaker-03-agent")
    expect(errors).toEqual([])
  })
})

test.describe("添加 SSH 服务器：连接并启用（PRD 6.5、F-106、F-108）", () => {
  test("已信任地址：一步测试、保存选择和后台探测；未送达的目录如实提示", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await ready(page)
    const form = await fillNew(page, "Edge Copy", "203.0.113.10")
    // 名称和地址不生成别名；这条连接路由回归显式在高级里设置 edge-copy。
    await expect(form.getByRole("textbox", { name: /^SSH 别名/ })).toHaveCount(0)
    await form.getByRole("button", { name: /^高级/ }).click()
    await expect(form.getByRole("textbox", { name: /^SSH 别名/ })).toHaveValue("cloudlink-1")
    await setSshAlias(form, "edge-copy")
    await expect(sshForm(page).getByText("添加后先是确认变更，并同步给全部 Agent")).toBeVisible()
    // 表单里不选 Agent、不选档位
    await expect(sshForm(page).getByText(/授权给|默认档位/)).toHaveCount(0)
    await shot(page, "ssh-01-form")
    await connectEnable(page).click()
    // WSL 还没有加入 SSH 配置：在过程里就地问一次（F-107 AC1），不叠对话框
    const include = includeAsk(page)
    await expect(sshForm(page).locator("[data-step=include]")).toHaveAttribute("data-state", "attention")
    await expect(page.getByRole("alertdialog")).toHaveCount(0)
    // 这一屏只有卡片里的「加入」一个主按钮
    await expect(connectEnable(page)).toHaveCount(0)
    await expect(include).not.toContainText("Include")
    await include.getByRole("button", { name: "了解详情" }).click()
    await expect(include).toContainText("Include ~/.ssh/")
    await shot(page, "ssh-01b-include")
    await include.getByRole("button", { name: "暂不加入" }).click()
    const feedback = toastText(page, "Edge Copy 已添加，1 个目录已同步，其余尚未完成")
    await expect(feedback).toBeVisible()
    await expect(feedback).toContainText("Cursor（Windows）：目录里已有同名 Skill，请到 Agent 页备份并接管")
    await expect(feedback).toContainText("SSH 配置在 WSL Ubuntu-24.04 里还没生效")
    // 完成后关闭弹窗回到列表，新服务器直接出现在列表里
    await expect(sshForm(page)).toHaveCount(0)
    await expect(page.locator("#server-list").getByRole("button", { name: "将 Edge Copy 分发给 Claude Code" })).toHaveAttribute("aria-pressed", "true")
    expect(errors).toEqual([])
  })

  test("只在 WSL 里可用、又选了「暂不加入」：先不同步，资源行写「Agent 还连不上」，点「加入 SSH 配置」后同步", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await ready(page)
    const form = await fillNew(page, "Wsl Only", "203.0.113.10")
    await setSshAlias(form, "wsl-only")
    const winEnv = form.getByRole("checkbox", { name: /^Windows/ })
    await winEnv.scrollIntoViewIfNeeded()
    await winEnv.uncheck()
    await connectEnable(page).click()
    await includeAsk(page).getByRole("button", { name: "暂不加入" }).click()
    await expect(toastText(page, "Wsl Only 已添加。加入 SSH 配置后才会同步给 Agent")).toBeVisible()
    await expect(sshForm(page)).toHaveCount(0)
    await expect(row(page, "wsl-only")).toHaveAccessibleName(/Agent 还连不上/)
    const list = page.locator("#server-list")
    const claude = list.getByRole("button", { name: "将 Wsl Only 分发给 Claude Code" })
    await expect(claude).toHaveAttribute("aria-pressed", "false")
    await shot(page, "ssh-08-unreachable-row")
    await list.getByRole("button", { name: "加入 SSH 配置" }).click()
    const feedback = toastText(page, "已加入 SSH 配置，Wsl Only有 2 个目录已同步，其余尚未完成")
    await expect(feedback).toBeVisible()
    await expect(feedback).toContainText("Claude Code（Windows）：没有勾选在 Windows 里可用")
    await expect(feedback).toContainText("Cursor（Windows）：目录里已有同名 Skill，请到 Agent 页备份并接管")
    await expect(row(page, "wsl-only")).toHaveAccessibleName(/已连接/)
    await expect(claude).toHaveAttribute("aria-pressed", "true")
    expect(errors).toEqual([])
  })

  test("等着决定要不要加入 SSH 配置时按 Esc：先问要不要放弃，草稿不会直接丢", async ({ page }) => {
    await ready(page)
    await fillNew(page, "Esc Box", "203.0.113.10", "root", "ssh-agent", "esc-box")
    await connectEnable(page).click()
    await expect(includeAsk(page)).toBeVisible()
    await page.keyboard.press("Escape")
    const leave = page.getByRole("alertdialog", { name: "放弃未保存的修改？" })
    await leave.getByRole("button", { name: "继续编辑" }).click()
    await expect(includeAsk(page)).toBeVisible()
    await includeAsk(page).getByRole("button", { name: "加入", exact: true }).click()
    await expect(row(page, "esc-box")).toBeVisible()
  })

  // 2026-11-11 CI 偶发失败：卡片插进 DOM 与防误关登记之间有一帧空隙，这一帧里按 Esc 会直接关掉弹窗、丢掉草稿。
  // 这里在卡片出现的那一个微任务里直接派发 Esc（不等 useEffect 跑完），与机器快慢无关地卡住这个时序。
  test("加入 SSH 配置的卡片刚出现的那一帧按 Esc：仍然先问要不要放弃", async ({ page }) => {
    await ready(page)
    await fillNew(page, "Race Box", "203.0.113.10", "root", "ssh-agent", "race-box")
    const race = page.evaluate(
      () =>
        new Promise<void>((resolve) => {
          const fire = () => {
            if (!document.querySelector("[data-testid=connect-include]")) return false
            document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
            resolve()
            return true
          }
          const observer = new MutationObserver(() => {
            if (fire()) observer.disconnect()
          })
          observer.observe(document.documentElement, { childList: true, subtree: true })
          fire()
        })
    )
    await connectEnable(page).click()
    await race
    const leave = page.getByRole("alertdialog", { name: "放弃未保存的修改？" })
    await expect(leave).toBeVisible()
    await leave.getByRole("button", { name: "继续编辑" }).click()
    await expect(includeAsk(page)).toBeVisible()
    await includeAsk(page).getByRole("button", { name: "暂不加入" }).click()
    await expect(row(page, "race-box")).toBeVisible()
  })

  for (const [name, host, user, text, file] of [
    ["超时", "timeout.example.com", "root", /超时（10 秒）/, "ssh-02-timeout"],
    ["拒绝连接", "refused.example.com", "root", /SSH 端口拒绝连接/, "ssh-03-refused"],
    ["认证失败", "203.0.113.10", "bad", /拒绝了密钥认证/, "ssh-04-auth-failed"],
  ] as const) {
    test(`${name}：原地给出分类原因，可以「仅保存（暂不启用）」`, async ({ page }) => {
      await ready(page)
      await fillNew(page, `Box ${file}`, host, user, "ssh-agent", `box-${file}`)
      await connectEnable(page).click()
      await expect(page.getByText(text)).toBeVisible({ timeout: 5000 })
      const saveOnly = sshForm(page).getByRole("button", { name: "仅保存（暂不启用）" })
      await expect(saveOnly).toBeVisible()
      await shot(page, file)
      if (name !== "超时") return
      await saveOnly.click()
      await includeAsk(page).getByRole("button", { name: "暂不加入" }).click()
      await expect(sshForm(page)).toHaveCount(0)
      await expect(row(page, "box-ssh-02-timeout")).toHaveAccessibleName(/^Box ssh-02-timeout，.*未验证/)
    })
  }

  test("首次连接核对指纹；密码自动改用密钥登录并保留原密码供脱敏查看", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await ready(page)
    const form = await fillNew(page, "Tokyo Relay", "198.51.100.20", "root", "密码", "tokyo-relay")
    await expect(form.getByText("自动配免密密钥，原密码留在系统凭据库供查看。")).toBeVisible()
    await form.getByLabel(/^密码/).fill("secret-pass")
    await connectEnable(page).click()
    // 指纹在连接过程的「核对主机指纹」一步里就地核对，不再叠一层对话框
    const steps = sshForm(page).getByRole("list", { name: "连接 Tokyo Relay" })
    await expect(steps.locator("[data-step=hostKey]")).toHaveAttribute("data-state", "attention")
    const fingerprint = sshForm(page).getByTestId("connect-fingerprint")
    await expect(fingerprint).toContainText("SHA256:")
    await expect(page.getByRole("alertdialog", { name: "首次连接，请核对主机指纹" })).toHaveCount(0)
    await shot(page, "ssh-05-host-key")
    await expect(fingerprint.getByRole("button", { name: "返回修改" })).toBeVisible()
    await fingerprint.getByRole("button", { name: "指纹一致，继续" }).click()
    await includeAsk(page).getByRole("button", { name: "加入", exact: true }).click()
    await expect(steps.locator("[data-step=convert]")).toHaveAttribute("data-state", "running")
    await expect(steps.locator("[data-step=include]")).toHaveAttribute("data-state", "done")
    await expect(sshForm(page).getByRole("button", { name: "正在添加…" })).toBeDisabled()
    await shot(page, "ssh-06-converting")
    const feedback = toastText(page, "Tokyo Relay 已添加，3 个目录已同步，其余尚未完成")
    await expect(feedback).toBeVisible({ timeout: 10_000 })
    await expect(feedback).toContainText("Cursor（Windows）：目录里已有同名 Skill，请到 Agent 页备份并接管")
    // 新行短暂用中性色高亮
    await expect(page.locator("#server-list [data-fresh]").first()).toBeVisible()
    await expect(row(page, "tokyo-relay")).toHaveAccessibleName(/已连接/)
    await openServer(page, "tokyo-relay")
    const edit = await editResource(page, "编辑连接")
    await expect(edit.getByRole("radio", { name: "私钥文件" }).or(edit.getByRole("button", { name: "私钥文件", exact: true }))).toHaveAttribute("aria-pressed", "true")
    await shot(page, "ssh-07-enabled")
    expect(errors).toEqual([])
  })
})

test.describe("云平台 CLI（PRD 6.5 分支 B、F-104）", () => {
  test("Oracle 向导：只检测已启用 Agent 的环境；一键安装并登录自己等结果；勾选范围后保存并启用", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await ready(page)
    await page.keyboard.press("Control+n")
    const picker = page.getByRole("region", { name: "添加资源" })
    // 分组：服务器、云平台、代码托管；选项块上一行状态
    for (const g of ["服务器", "云平台", "代码托管"]) await expect(picker.getByRole("heading", { level: 3, name: g })).toBeVisible()
    await expect(picker.getByRole("button", { name: /Cloudflare/ })).toContainText("已登录 · cf")
    await expect(picker.getByRole("button", { name: /GitHub/ })).toContainText("仓库，以及它们部署到哪里")
    await expect(picker.getByRole("button", { name: /从 ~\/\.ssh\/config 导入/ })).toContainText("发现 2 台")
    await shot(page, "cli-01-picker")
    await picker.getByRole("button", { name: /Oracle Cloud/ }).click()
    const wizard = page.getByRole("region", { name: "添加 Oracle Cloud" })
    const envs = wizard.getByRole("list", { name: "各运行环境的 CLI 状态" })
    const windows = envs.getByRole("listitem").filter({ hasText: "Windows" })
    await expect(windows).toContainText("未安装")
    await expect(envs.getByRole("listitem").filter({ hasText: "WSL Ubuntu-24.04" })).toContainText("tenancy-demo")
    // 命令默认收起：查看后才出现安装指引；默认 winget，可以换成 pip，并注明要先装 Python
    await windows.getByRole("button", { name: "查看命令" }).click()
    const guide = windows.getByRole("group", { name: "安装指引" })
    await expect(guide).toContainText("winget install --exact --id Oracle.OCI-CLI")
    await guide.getByRole("radio", { name: "pip" }).or(guide.getByRole("button", { name: "pip" })).click()
    await expect(guide).toContainText("pip install oci-cli")
    await expect(guide).toContainText("需要先装好 Python 3")
    await shot(page, "cli-02-install-guide")
    await expect(wizard.getByRole("checkbox", { name: "提供 oci-web-1 给 Agent" })).toBeChecked()
    await shot(page, "cli-02-oracle")

    await windows.getByRole("button", { name: "安装并登录" }).click()
    await expect(windows.getByText(/等待安装完成…|等待登录…/)).toBeVisible()
    // 不切回窗口、不按回车：后端自己轮询到就绪
    await expect(windows).toContainText("已就绪")

    await wizard.getByRole("button", { name: "保存并启用" }).click()
    const feedback = toastText(page, "Oracle Cloud 已添加，3 个目录已同步，其余尚未完成")
    await expect(feedback).toBeVisible()
    await expect(feedback).toContainText("Cursor（Windows）：目录里已有同名 Skill，请到 Agent 页备份并接管")
    await expect(toastText(page, "已接入 Oracle Cloud")).toHaveCount(0)
    await expect(wizard).toHaveCount(0)
    await expect(row(page, "oracle")).toHaveAccessibleName(/已登录/)
    await shot(page, "cli-03-oracle-enabled")
    expect(errors).toEqual([])
  })

  test("同一家接入第二个账号：已接入的账号标「已添加」，新资源的标识是 cloudflare-2", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await ready(page)
    await page.keyboard.press("Control+n")
    await page.getByRole("region", { name: "添加资源" }).getByRole("button", { name: /Cloudflare/ }).click()
    const wizard = page.getByRole("region", { name: "添加 Cloudflare" })
    const accounts = wizard.getByRole("radiogroup", { name: "接入哪个账号" })
    await expect(accounts.getByRole("radio", { name: "me@example.com" })).toBeDisabled()
    await expect(accounts).toContainText("已添加")
    await expect(accounts.getByRole("radio", { name: "acme-corp" })).toBeChecked()
    await shot(page, "cli-04-second-account")
    await wizard.getByRole("button", { name: "保存并启用" }).click()
    const feedback = toastText(page, "Cloudflare · acme-corp 已添加，3 个目录已同步，其余尚未完成")
    await expect(feedback).toBeVisible()
    await expect(feedback).toContainText("Cursor（Windows）：目录里已有同名 Skill，请到 Agent 页备份并接管")
    await expect(row(page, "cloudflare-2")).toBeVisible()
    expect(errors).toEqual([])
  })

  test("安装失败在环境行内说明原因，按钮回到可重试", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await ready(page, "?mock=cli-setup-failed")
    await page.keyboard.press("Control+n")
    await page.getByRole("region", { name: "添加资源" }).getByRole("button", { name: /Oracle Cloud/ }).click()
    const wizard = page.getByRole("region", { name: "添加 Oracle Cloud" })
    const windows = wizard.getByRole("list", { name: "各运行环境的 CLI 状态" }).getByRole("listitem").filter({ hasText: "Windows" })
    await windows.getByRole("button", { name: "安装并登录" }).click()
    await expect(windows.getByText("没有装上，原因在终端里。可以重试，或换一种安装方式。")).toBeVisible()
    await expect(windows.getByRole("button", { name: "安装并登录" })).toBeVisible()
    await shot(page, "cli-07-setup-failed")
    expect(errors).toEqual([])
  })

  test("资源列表拉取失败时，自动跟随仍可直接保存并启用", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await ready(page, "?mock=cli-scope-failed")
    await page.keyboard.press("Control+n")
    await page.getByRole("region", { name: "添加资源" }).getByRole("button", { name: /Oracle Cloud/ }).click()
    const wizard = page.getByRole("region", { name: "添加 Oracle Cloud" })
    await expect(wizard.getByText(/资源列表未能读取，但自动跟随不受影响/)).toBeVisible()
    await expect(wizard.getByRole("button", { name: "保存并启用" })).toBeEnabled()
    await wizard.getByRole("button", { name: "保存并启用" }).click()
    await expect(wizard).toHaveCount(0)
    await expect(row(page, "oracle")).toBeVisible()
    expect(errors).toEqual([])
  })

test("Vercel：WSL 未登录，提示条「去登录」后自动变为已就绪；管理范围弹窗切换与保存", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await ready(page)
    await openServer(page, "vercel", "Vercel")
    const panel = inspector(page)
    await expect(panel.getByText("vercel 还没有登录")).toBeVisible()
    // 状态行只写整体：Windows 已就绪，WSL 的问题只在问题行里说；「重新检测」只在标题行
    const status = panel.locator("div[aria-live=polite]").first()
    await expect(status).toContainText("已就绪")
    await expect(status).not.toContainText("未登录")
    await expect(panel.getByRole("button", { name: "重新检测", exact: true })).toHaveCount(1)
    await shot(page, "cli-04-vercel")
    await panel.getByRole("button", { name: "去登录" }).click()
    // cf／vercel／gh 在后台登录并由 CLI 打开浏览器，进度自己推进；不需要切回窗口
    await expect(panel.getByText(/还没有登录/)).toHaveCount(0)

    await panel.getByRole("button", { name: "管理范围", exact: true }).click()
    const scope = page.getByRole("dialog", { name: "管理范围", exact: true })
    const playground = scope.getByRole("checkbox", { name: "提供 playground 给 Agent" })
    await playground.click()
    await expect(playground).toBeChecked()
    await shot(page, "cli-05-scope-dialog")
    await scope.getByRole("button", { name: "保存范围", exact: true }).click()
    await expect(scope).toHaveCount(0)
    await expect(panel.getByRole("button", { name: "切换账号" }).first()).toBeVisible()
    await shot(page, "cli-05-vercel-ready")
    await back(page)
    await expect(row(page, "vercel")).toHaveAccessibleName(/已登录/)
    expect(errors).toEqual([])
  })

  test("Cloudflare：域名自动关联香港边缘节点", async ({ page }) => {
    await ready(page)
    await openServer(page, "cloudflare", "Cloudflare")
    await expect(inspector(page).getByText("已关联服务器 香港边缘节点")).toBeVisible()
    await inspector(page).getByRole("button", { name: "管理范围", exact: true }).click()
    await expect(page.getByRole("dialog", { name: "管理范围", exact: true }).getByText("已关联服务器 香港边缘节点")).toBeVisible()
    await shot(page, "cli-06-cloudflare")
  })
})

test.describe("探测：3 种结果（PRD 6.4 探测流程）", () => {
  test("已更新并有待确认项；合并所选；撤销本次更新", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await ready(page)
    await openServer(page, "hk-edge")
    await inspector(page).getByTestId("fold-probed").click()
    await inspector(page).getByRole("button", { name: "重新探测", exact: true }).click()
    const sheet = page.getByRole("dialog", { name: /探测/ })
    await expect(sheet.getByText(/已更新 \d+ 处/)).toBeVisible({ timeout: 10_000 })
    await expect(sheet.getByText(/待确认 1 处/)).toBeVisible()
    await shot(page, "probe-01-updated-held")

    await sheet.getByRole("checkbox").first().check()
    await sheet.getByRole("button", { name: /合并所选 1 项/ }).click()
    await expect(sheet.getByText(/已合并 1 处待确认项/)).toBeVisible()

    await sheet.getByRole("button", { name: "撤销本次更新" }).click()
    await expect(sheet.getByText("已撤销本次更新")).toBeVisible()
    await expect(sheet.getByText(/重新编译/)).toHaveCount(0)
    await shot(page, "probe-02-undone")
    expect(errors).toEqual([])
  })

  test("失败：主机密钥未信任，给出分类文案和测试连接入口", async ({ page }) => {
    await ready(page)
    await openServer(page, "sg-db")
    await inspector(page).getByTestId("fold-probed").click()
    await inspector(page).getByRole("button", { name: "重新探测", exact: true }).click()
    const sheet = page.getByRole("dialog", { name: /探测/ })
    await expect(sheet.getByText(/还不认识 sg-db 的主机密钥/)).toBeVisible({ timeout: 10_000 })
    await expect(sheet.getByRole("button", { name: "测试连接" })).toBeVisible()
    await shot(page, "probe-03-failed")
  })
})

test.describe("纯键盘流程", () => {
  for (const choice of ["加入", "暂不加入"] as const) {
    test(`Ctrl+N 添加 SSH 服务器、填写、Ctrl+S 连接并启用，键盘选「${choice}」`, async ({ page }) => {
      await ready(page)
      await page.keyboard.press("Control+n")
      await page.getByRole("dialog").getByRole("button", { name: /^SSH 服务器/ }).focus()
      await page.keyboard.press("Enter")
      await expect(sshForm(page).getByLabel("地址")).toBeFocused()
      await page.keyboard.type("203.0.113.10")
      // 端口、用户保持默认；登录方式先选中的是密码，改用 ssh-agent
      const agent = page.getByRole("radio", { name: "ssh-agent" }).or(page.getByRole("button", { name: "ssh-agent" }))
      await agent.focus()
      await page.keyboard.press("Space")
      await expect(agent).toHaveAttribute("aria-pressed", "true")
      await sshForm(page).getByLabel(/^名称/).focus()
      await page.keyboard.type("Keyboard Box")
      await page.keyboard.press("Control+s")
      const include = includeAsk(page)
      await expect(include).toBeVisible()
      // 焦点落在卡片里的主按钮「加入」上；Shift+Tab 到「暂不加入」
      await expect(include.getByRole("button", { name: "加入", exact: true })).toBeFocused()
      if (choice === "暂不加入") {
        await page.keyboard.press("Shift+Tab")
        await expect(include.getByRole("button", { name: "暂不加入" })).toBeFocused()
      }
      await page.keyboard.press("Enter")
      const dirs = choice === "加入" ? 3 : 1
      const feedback = toastText(page, `Keyboard Box 已添加，${dirs} 个目录已同步，其余尚未完成`)
      await expect(feedback).toBeVisible()
      await expect(feedback).toContainText("Cursor（Windows）：目录里已有同名 Skill，请到 Agent 页备份并接管")
      // 纯键盘流程使用稳定缺省别名，不再根据显示名称生成 keyboard-box。
      await expect(row(page, "cloudlink-1")).toHaveAccessibleName(/Keyboard Box/)
      await expect(page.locator("#server-list").getByRole("button", { name: "将 Keyboard Box 分发给 Claude Code" })).toHaveAttribute("aria-pressed", "true")
    })
  }

  test("方向键在资源行之间移动，Enter 进入详情；方向键在 Agent 按钮间移动，Space 切换", async ({ page }) => {
    await ready(page)
    // 组内按名称自然排序：开发机 → 香港边缘节点 → 新加坡数据库 → Cloudflare
    await row(page, "dev-box").focus()
    await page.keyboard.press("ArrowDown")
    await expect(row(page, "hk-edge")).toBeFocused()
    await page.keyboard.press("ArrowDown")
    await expect(row(page, "sg-db")).toBeFocused()
    await page.keyboard.press("ArrowDown")
    await expect(row(page, "cloudflare")).toBeFocused()
    await page.keyboard.press("Home")
    await expect(row(page, "dev-box")).toBeFocused()
    await page.keyboard.press("ArrowDown")
    await expect(row(page, "hk-edge")).toBeFocused()
    await page.keyboard.press("Enter")
    await expect(detailTitle(page)).toHaveText("香港边缘节点")
    await page.keyboard.press("Escape")

    const list = page.locator("#server-list")
    const claude = list.getByRole("button", { name: "将 香港边缘节点 分发给 Claude Code" })
    const universal = list.getByRole("button", { name: "将 香港边缘节点 分发给 通用目录" })
    await claude.focus()
    await page.keyboard.press("ArrowRight")
    await expect(universal).toBeFocused()
    await page.keyboard.press("ArrowLeft")
    await expect(claude).toBeFocused()
    await page.keyboard.press("Space")
    await expect(claude).toHaveAttribute("aria-pressed", "false")
    await expect(toastText(page, "香港边缘节点 已停止分发给 Claude Code")).toBeVisible()
    await page.keyboard.press("Space")
    await expect(claude).toHaveAttribute("aria-pressed", "true")
  })

  test("服务查看表在 760 宽窗口里不横向滚动：五个数据列，角色和关键标注完整，没有行内编辑控件", async ({ page }) => {
    await page.setViewportSize({ width: 760, height: 520 })
    await ready(page)
    await openServer(page, "hk-edge")
    // 服务表收在「服务与目录」折叠行里；修改记录统一在资料弹窗进行。
    await inspector(page).getByTestId("fold-probed").click()
    const table = inspector(page).getByRole("table")
    await expect(table.getByRole("columnheader")).toHaveText(["名称", "镜像", "端口", "角色", "关键"])
    await expect(table.getByRole("textbox")).toHaveCount(0)
    await expect(table.getByRole("switch")).toHaveCount(0)
    await expect(table.getByRole("button")).toHaveCount(0)
    const fit = await table.evaluate((t) => {
      const box = t.parentElement!.getBoundingClientRect()
      const cells = [...t.querySelectorAll("td")]
      return {
        noScroll: t.parentElement!.scrollWidth <= t.parentElement!.clientWidth,
        inside: cells.every((cell) => { const b = cell.getBoundingClientRect(); return b.left >= box.left && b.right <= box.right + 0.5 }),
        noClipping: cells.every((cell) => cell.scrollWidth <= cell.clientWidth),
      }
    })
    expect(fit).toEqual({ noScroll: true, inside: true, noClipping: true })
    const openresty = table.getByRole("row").filter({ hasText: "openresty" })
    await expect(openresty).toContainText("Docker")
    await expect(openresty.getByRole("cell").nth(3)).toHaveText("主网关与 SSL 终结")
    await expect(openresty.locator('[aria-label="关键"]')).toBeVisible()
  })

  test("命令面板切换当前资源的档位", async ({ page }) => {
    await ready(page)
    await openServer(page, "dev-box")
    await page.keyboard.press("Control+k")
    await page.keyboard.type("切换为「确认变更」")
    await page.keyboard.press("Enter")
    await expect(toastText(page, "开发机 已切换为「确认变更」")).toBeVisible()
    await back(page)
    await expect(page.getByRole("button", { name: /^开发机 的档位：确认变更$/ })).toBeVisible()
  })
})
