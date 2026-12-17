import { expect, test, type Page } from "@playwright/test"
import { fileURLToPath } from "node:url"

import { collectConsoleErrors, ready, toastText } from "./helpers"

const P12_SHOTS = fileURLToPath(new URL("../test-results/p12", import.meta.url))
const p12Shot = (page: Page, name: string) =>
  page.screenshot({ path: `${P12_SHOTS}/${name}.png`, animations: "disabled" })

test.describe("P12 远程接入、直接执行与任务委派", () => {
  test("P12a：默认关闭远程入口、无资源行远程按钮；开启后支持连接客户端、试连、确认扩大授权、撤销与全局轮换", async ({
    page,
  }) => {
    const errors = collectConsoleErrors(page)
    await ready(page)

    // 默认关闭时，资源行不显示独立远程 MCP 按钮
    await expect(page.locator("[data-remote-asset]")).toHaveCount(0)

    // 进入 Agent 页：远程接入默认关闭，任务执行默认按需选择、远程委派关闭
    await page.keyboard.press("Control+2")
    await expect(page.locator("#agents-remote")).toBeVisible()
    const enableRemote = page.getByRole("switch", { name: "开启远程接入（本机隧道）" })
    await expect(enableRemote).toHaveAttribute("aria-checked", "false")
    await expect(page.getByRole("switch", { name: "允许远程委派任务" })).toHaveAttribute("aria-checked", "false")
    await p12Shot(page, "p12-agents-default-off-light-top-1000")

    // 开启远程接入
    await enableRemote.click()
    await expect(toastText(page, /已开启远程接入/)).toBeVisible()
    await expect(page.getByText(/quiet-steel-demo\.trycloudflare\.com\/mcp/)).toBeVisible()

    // 首次切换 Named Tunnel：先展开草稿表单而不提前报错，填写域名与 Token 后一次提交生效，再切回 Quick
    await page.getByRole("combobox", { name: "隧道模式" }).click()
    await page.getByRole("option", { name: /Named 固定域名/ }).click()
    await page.getByPlaceholder("例如 mcp.example.com").fill("mcp.demo.test")
    await page.getByPlaceholder("粘贴来自 Zero Trust 的 Tunnel Token").fill("eyJ0ZXN0IjoidG9rZW4ifQ==")
    await page.getByRole("button", { name: "保存隧道配置" }).click()
    await expect(toastText(page, /已保存 Named Tunnel 配置/)).toBeVisible()
    await expect(page.getByText(/https:\/\/mcp\.demo\.test\/mcp/)).toBeVisible()
    await page.getByRole("combobox", { name: "隧道模式" }).click()
    await page.getByRole("option", { name: /Quick 临时地址/ }).click()
    await expect(page.getByText(/quiet-steel-demo\.trycloudflare\.com\/mcp/)).toBeVisible()

    // 新建远程客户端（Orca -> Bearer 令牌一次展示）
    await page.getByRole("button", { name: "连接客户端" }).click()
    const createDlg = page.getByRole("dialog", { name: "连接远程客户端" })
    await createDlg.getByLabel("客户端名称").fill("Orca 手机端")
    await createDlg.getByRole("button", { name: "生成连接凭据" }).click()
    await expect(createDlg.getByText("一次性凭据（关闭后不再显示）")).toBeVisible()
    await createDlg.getByRole("button", { name: "完成" }).click()
    await expect(page.getByText("Orca 手机端", { exact: true })).toBeVisible()

    // 试连未握手的新客户端：诚实报告等待远端首次 MCP 握手，而非假称试连成功
    await page.getByRole("button", { name: "试连" }).first().click()
    await expect(toastText(page, /等待「Orca 手机端」在远端首次发起 MCP 握手/)).toBeVisible()

    // 回到资源页：出现独立 28px 远程 MCP 按钮（位于本机 Agent 图标组之外）
    await page.keyboard.press("Control+1")
    const remoteBtn = page.locator('[data-remote-asset="ast_hk_edge"]')
    await expect(remoteBtn).toBeVisible()
    await expect(remoteBtn).toHaveAttribute("aria-pressed", "false")

    // 打开资源行远程 MCP 授权弹窗：首次开放必须勾选风险确认后才能保存
    await remoteBtn.click()
    const grantDlg = page.getByRole("dialog", { name: /远程 MCP 授权/ })
    await expect(grantDlg).toBeVisible()
    const saveBtn = grantDlg.getByRole("button", { name: "确认并保存" })
    await expect(saveBtn).toBeDisabled()
    await grantDlg.getByText("查看信息与记忆", { exact: true }).click()
    await grantDlg.getByText("只读查询", { exact: true }).click()
    await expect(saveBtn).toBeDisabled()
    await grantDlg.getByText(/我已核对本次新增或扩大的远程授权范围/).click()
    await expect(saveBtn).toBeEnabled()
    await p12Shot(page, "p12-resource-remote-grant-dialog")
    await saveBtn.click()
    await expect(toastText(page, /已更新「Orca 手机端」对/)).toBeVisible()
    await grantDlg.getByRole("button", { name: "关闭", exact: true }).last().click()
    await expect(remoteBtn).toHaveAttribute("aria-pressed", "true")

    // 返回 Agent 页验证全局吊销并轮换全部令牌
    await page.keyboard.press("Control+2")
    await page.getByRole("button", { name: "吊销并轮换全部令牌" }).click()
    const rotateConfirm = page.getByRole("alertdialog")
    await rotateConfirm.getByRole("button", { name: "立即吊销并轮换" }).click()
    await expect(toastText(page, /已吊销/)).toBeVisible()
    expect(errors).toEqual([])
  })

  test("P12b–c：Agent 远程与执行端、项目执行偏好与仅委派约束、任务 Diff 与双向切换执行者（多主题多布局截图）", async ({
    page,
  }) => {
    const errors = collectConsoleErrors(page)
    await ready(page, "?mock=p12")

    // 资源列表：可见独立远程 MCP 按钮（亮起状态）
    await expect(page.locator('[data-remote-asset="ast_hk_edge"]')).toHaveAttribute("aria-pressed", "true")
    await p12Shot(page, "p12-servers-light-top-1000")

    // Agent 页：展示远程接入已连接客户端 + 任务执行偏好 + 已验证/不可用执行端
    await page.keyboard.press("Control+2")
    await expect(page.getByText("Claude 手机端", { exact: true })).toBeVisible()
    await expect(page.getByText("Orca 工作台", { exact: true })).toBeVisible()
    // 已完成真实握手的客户端试连应报告握手与通道正常
    await page.getByRole("button", { name: "试连" }).first().click()
    await expect(toastText(page, /Claude 手机端 已完成握手且通道正常/)).toBeVisible()
    await expect(page.locator("#agents-execution")).toBeVisible()
    await expect(page.getByRole("switch", { name: "启用执行端 Codex · Windows" })).toHaveAttribute("aria-checked", "true")
    await expect(page.getByText("Codex · WSL Ubuntu-24.04", { exact: true })).toBeVisible()
    await expect(page.getByRole("switch", { name: "启用执行端 Codex · WSL Ubuntu-24.04" })).toBeDisabled()
    await page.locator("#agents-remote").scrollIntoViewIfNeeded()
    await p12Shot(page, "p12-agents-remote-light-top-1000")
    await page.locator("#agents-execution").scrollIntoViewIfNeeded()
    await p12Shot(page, "p12-agents-exec-light-top-1000")

    // 切换全局默认执行方式
    await page.getByRole("group", { name: "默认执行方式" }).getByText("优先直接执行", { exact: true }).click()
    await expect(toastText(page, "已更新任务执行偏好")).toBeVisible()

    // 打开项目详情：验证项目执行偏好覆盖 / 恢复继承，以及项目远程访问仅委派与仅摘要
    await page.keyboard.press("Control+1")
    await page.getByRole("button", { name: /CloudLink 官网/ }).click()
    await expect(page.locator("#project-execution")).toBeVisible()
    await expect(page.locator("#project-remote")).toBeVisible()
    await page.locator("#project-remote").scrollIntoViewIfNeeded()
    await p12Shot(page, "p12-project-detail-light-top-1000")

    // 开启「仅允许委派」后，直接读写源码与运行构建测试开关被自动关闭并禁用
    const delegateOnlySwitch = page.getByRole("switch", { name: "仅允许委派" })
    await delegateOnlySwitch.click()
    await expect(toastText(page, "已更新项目远程访问设置")).toBeVisible()
    await expect(page.getByRole("switch", { name: "允许远程直接读取源码" })).toBeDisabled()
    await expect(page.getByRole("switch", { name: "允许远程直接编辑源码" })).toBeDisabled()
    await expect(page.getByRole("switch", { name: "允许远程运行构建与测试" })).toBeDisabled()

    // 关闭「仅允许委派」以便后续验证任务双向切换，并验证「恢复继承」
    await delegateOnlySwitch.click()
    await page.getByRole("button", { name: "恢复继承" }).click()
    await expect(toastText(page, "已恢复跟随全局执行偏好")).toBeVisible()
    await expect(page.getByText(/当前生效：跟随全局/)).toBeVisible()

    // 进入动态页与任务详情：验证脱敏 Diff、PatchApplyState、委派/切换执行者弹窗
    await page.keyboard.press("Control+3")
    await expect(page.getByText("远程 MCP", { exact: false }).first()).toBeVisible()
    await page.getByRole("button", { name: /排查官网 Windows 安装包下载失败/ }).click()
    await expect(page.locator("#task-diffs")).toBeVisible()
    await expect(page.getByText("worker/index.js", { exact: true })).toBeVisible()
    await expect(page.getByText(/已应用到工作区/)).toBeVisible()
    await page.locator("#task-diffs").scrollIntoViewIfNeeded()
    await p12Shot(page, "p12-task-detail-light-top-1000")

    // 委派 / 切换执行者（委派 -> 直接执行，保持同一 taskId）
    await page.getByRole("button", { name: "委派 / 切换执行者" }).click()
    const switchDlg = page.getByRole("dialog", { name: "委派或切换执行方式" })
    await expect(switchDlg).toBeVisible()
    await switchDlg.getByLabel("切换原因（可选）").fill("改为由当前发起端直接复核线上 302 跳转")
    await switchDlg.getByRole("button", { name: "确认切换" }).click()
    await expect(toastText(page, "已切换任务执行方式并记录交接快照")).toBeVisible()
    await expect(page.getByText("直接执行", { exact: true })).toBeVisible()

    // 切换深色主题 + 侧栏导航 + 760x520 窄窗口验证布局无溢出与视觉一致性
    await page.keyboard.press("Control+4")
    await page.getByRole("button", { name: "深色", exact: true }).click()
    await page.getByRole("button", { name: "侧栏", exact: true }).click()
    await page.setViewportSize({ width: 760, height: 520 })
    await page.keyboard.press("Control+2")
    await expect(page.locator("#agents-remote")).toBeVisible()
    await page.locator("#agents-remote").scrollIntoViewIfNeeded()
    await p12Shot(page, "p12-agents-dark-side-760")

    // 确认无横向滚动溢出
    const overflow = await page.evaluate(
      () => document.documentElement.scrollWidth > document.documentElement.clientWidth
    )
    expect(overflow).toBe(false)
    expect(errors).toEqual([])
  })
})
