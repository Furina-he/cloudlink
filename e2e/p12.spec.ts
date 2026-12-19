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

    // 进入 Agent 页：远程接入默认关闭，任务执行委派入口在 P14a 暂缓隐藏
    await page.keyboard.press("Control+2")
    await expect(page.locator("#agents-remote")).toBeVisible()
    const enableRemote = page.getByRole("switch", { name: "开启远程接入（MCP）" })
    await expect(enableRemote).toHaveAttribute("aria-checked", "false")
    await expect(page.locator("#agents-execution")).toHaveCount(0)
    await expect(page.getByRole("switch", { name: "允许远程委派任务" })).toHaveCount(0)
    await p12Shot(page, "p12-agents-default-off-light-top-1000")

    // 开启远程接入
    await enableRemote.click()
    await expect(toastText(page, /已开启远程接入/)).toBeVisible()
    await expect(page.getByText(/quiet-steel-demo\.trycloudflare\.com\/mcp/)).toBeVisible()

    // 首次切换 Named Tunnel：先展开草稿表单而不提前报错，填写域名与 Token 后一次提交生效，再切回 Quick
    await page.getByRole("combobox", { name: "隧道模式" }).click()
    await page.getByRole("option", { name: /固定域名/ }).click()
    await page.getByPlaceholder("例如 mcp.example.com").fill("mcp.demo.test")
    await page.getByPlaceholder("粘贴来自 Zero Trust 的 Tunnel Token").fill("eyJ0ZXN0IjoidG9rZW4ifQ==")
    const port = page.getByLabel("本机固定端口")
    await port.fill("65536")
    await expect(page.getByRole("button", { name: "保存隧道配置" })).toBeDisabled()
    await port.fill("48152")
    await page.getByRole("button", { name: "保存隧道配置" }).click()
    await expect(toastText(page, /已保存 Named Tunnel 配置/)).toBeVisible()
    await page.getByRole("button", { name: "停止隧道" }).click()
    await page.getByRole("button", { name: "启动隧道" }).click()
    await expect(page.getByText("http://127.0.0.1:48152", { exact: true })).toHaveCount(2)
    await expect(page.getByText(/https:\/\/mcp\.demo\.test\/mcp/)).toBeVisible()
    await page.getByRole("combobox", { name: "隧道模式" }).click()
    await page.getByRole("option", { name: /临时地址/ }).click()
    await expect(page.getByText(/trycloudflare\.com\/mcp/)).toBeVisible()

    // 新建远程客户端（位于高级连接选项折叠区；Orca -> Bearer 令牌一次展示）
    await page.getByRole("button", { name: /高级连接选项/ }).click()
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
    const legacyGroup = grantDlg.getByRole("region", { name: /旧版客户端连接/ })
    const saveBtn = legacyGroup.getByRole("button", { name: "确认并保存" })
    await expect(saveBtn).toBeDisabled()
    await legacyGroup.getByText("查看信息与记忆", { exact: true }).click()
    await legacyGroup.getByText("只读查询", { exact: true }).click()
    await expect(saveBtn).toBeDisabled()
    await legacyGroup.getByText(/我已核对本次新增或扩大的远程授权范围/).click()
    await expect(saveBtn).toBeEnabled()
    await p12Shot(page, "p12-resource-remote-grant-dialog")
    await saveBtn.click()
    await expect(toastText(page, /已更新「Orca 手机端」对/)).toBeVisible()
    await grantDlg.getByRole("button", { name: "关闭", exact: true }).last().click()
    await expect(remoteBtn).toHaveAttribute("aria-pressed", "true")

    // 返回 Agent 页验证全局吊销并轮换全部令牌（位于高级连接选项折叠区）
    await page.keyboard.press("Control+2")
    await page.getByRole("button", { name: /高级连接选项/ }).click()
    await page.getByRole("button", { name: "吊销并轮换全部令牌" }).click()
    const rotateConfirm = page.getByRole("alertdialog")
    await rotateConfirm.getByRole("button", { name: "立即吊销并轮换" }).click()
    await expect(toastText(page, /已吊销/)).toBeVisible()
    expect(errors).toEqual([])
  })

  test("P12b + P14a：Agent 远程接入（隐藏委派入口）、旧项目仅委派限制保持生效与手动解除、既有任务详情与交接保留", async ({
    page,
  }) => {
    const errors = collectConsoleErrors(page)
    await ready(page, "?mock=p12")

    // 资源列表：可见独立远程 MCP 按钮（亮起状态）
    await expect(page.locator('[data-remote-asset="ast_hk_edge"]')).toHaveAttribute("aria-pressed", "true")
    await p12Shot(page, "p12-servers-light-top-1000")

    // Agent 页：展开高级连接选项查看旧版已连接客户端，隐藏任务执行委派区块
    await page.keyboard.press("Control+2")
    await page.getByRole("button", { name: /高级连接选项/ }).click()
    await expect(page.getByText("Claude 手机端", { exact: true })).toBeVisible()
    await expect(page.getByText("Orca 工作台", { exact: true })).toBeVisible()
    // 已完成真实握手的客户端试连应报告握手与通道正常
    await page.getByRole("button", { name: "试连" }).first().click()
    await expect(toastText(page, /Claude 手机端 已完成握手且通道正常/)).toBeVisible()
    await expect(page.locator("#agents-execution")).toHaveCount(0)
    await page.locator("#agents-remote").scrollIntoViewIfNeeded()
    await p12Shot(page, "p12-agents-remote-light-top-1000")

    // 客户端管理授权弹窗不再展示「允许委派」，未曾开启仅委派的项目也不展示「仅允许委派」
    await page.getByRole("button", { name: "管理授权" }).first().click()
    const clientGrantsDlg = page.getByRole("dialog", { name: /管理「Claude 手机端」的远程授权/ })
    await expect(clientGrantsDlg).toBeVisible()
    await expect(clientGrantsDlg.getByText("允许委派", { exact: true })).toHaveCount(0)
    await expect(clientGrantsDlg.getByText("仅允许委派", { exact: true })).toHaveCount(0)
    await clientGrantsDlg.getByRole("button", { name: "取消" }).click()

    // 打开普通项目详情：无执行偏好区块，无委派/仅委派开关，直接访问与仅摘要保留
    await page.keyboard.press("Control+1")
    await page.getByRole("button", { name: /CloudLink 官网/ }).click()
    await expect(page.locator("#project-execution")).toHaveCount(0)
    await expect(page.locator("#project-remote")).toBeVisible()
    await expect(page.getByRole("switch", { name: "允许远程委派此项目任务" })).toHaveCount(0)
    await expect(page.getByRole("switch", { name: "仅允许委派" })).toHaveCount(0)
    await expect(page.getByRole("switch", { name: "允许远程直接读取源码" })).toBeEnabled()
    await page.locator("#project-remote").scrollIntoViewIfNeeded()
    await p12Shot(page, "p12-project-detail-light-top-1000")

    // 打开旧版已开启「仅允许委派」的项目：直接读写仍被禁用，直到用户显式解除限制且不会自动打开直接读写
    await page.locator("main").getByRole("button", { name: "资源" }).click()
    await page.getByRole("button", { name: /主站 API/ }).click()
    await expect(page.locator("#project-remote")).toBeVisible()
    await expect(page.getByText("此项目保留着旧版「仅允许委派」限制", { exact: true })).toBeVisible()
    await expect(page.getByRole("switch", { name: "允许远程直接读取源码" })).toBeDisabled()
    await expect(page.getByRole("switch", { name: "允许远程直接编辑源码" })).toBeDisabled()
    await expect(page.getByRole("switch", { name: "允许远程运行构建与测试" })).toBeDisabled()
    await page.getByRole("button", { name: "解除仅委派限制" }).click()
    await expect(toastText(page, /已解除仅委派限制/)).toBeVisible()
    await expect(page.getByRole("switch", { name: "允许远程直接读取源码" })).toBeEnabled()
    await expect(page.getByRole("switch", { name: "允许远程直接读取源码" })).toHaveAttribute("aria-checked", "false")

    // 进入动态页与任务详情：既有任务记录、脱敏 Diff、交接与取消入口保留，不再提供「委派 / 切换执行者」
    await page.keyboard.press("Control+3")
    await expect(page.getByText("远程 MCP", { exact: false }).first()).toBeVisible()
    await page.getByRole("button", { name: /排查官网 Windows 安装包下载失败/ }).click()
    await expect(page.locator("#task-diffs")).toBeVisible()
    await expect(page.getByText("worker/index.js", { exact: true })).toBeVisible()
    await expect(page.getByText(/已应用到工作区/)).toBeVisible()
    await expect(page.getByRole("button", { name: "委派 / 切换执行者" })).toHaveCount(0)
    await expect(page.getByRole("button", { name: "继续 / 交接" })).toBeVisible()
    await page.locator("#task-diffs").scrollIntoViewIfNeeded()
    await p12Shot(page, "p12-task-detail-light-top-1000")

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
