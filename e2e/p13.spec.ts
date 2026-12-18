import { expect, test, type Page } from "@playwright/test"
import { fileURLToPath } from "node:url"

import { collectConsoleErrors, ready, toastText } from "./helpers"

const P13_SHOTS = fileURLToPath(new URL("../test-results/p13", import.meta.url))
const p13Shot = (page: Page, name: string) =>
  page.screenshot({ path: `${P13_SHOTS}/${name}.png`, animations: "disabled" })

test.describe("P13 自托管 Hub、离机能力、云平台官方 API 与远程／Orca 执行端", () => {
  test("P13a：模式 A/B 切换、一键部署 Hub 到已验证 VPS、逐台离机 SSH 启停与离线撤销待同步", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await ready(page)

    // 进入 Agent 页，开启远程接入并切至模式 B（电脑关机后也能使用）
    await page.keyboard.press("Control+2")
    const enableRemote = page.getByRole("switch", { name: "开启远程接入（MCP）" })
    await enableRemote.click()
    await expect(toastText(page, /已开启远程接入/)).toBeVisible()

    await page.getByRole("group", { name: "运行方式" }).getByText("电脑关机后也能使用", { exact: true }).click()
    await expect(page.getByRole("button", { name: "一键部署到服务器" })).toBeVisible()
    await expect(page.getByRole("button", { name: "配对已有 Hub" })).toBeVisible()

    // 一键部署自托管 Hub 到已验证服务器
    await page.getByRole("button", { name: "一键部署到服务器" }).click()
    const deployDlg = page.getByRole("dialog", { name: "部署自托管 Hub 到已验证服务器" })
    await expect(deployDlg).toBeVisible()
    await deployDlg.getByPlaceholder("例如 hub.example.com").fill("hub.demo.test")
    await deployDlg.getByRole("button", { name: "开始部署" }).click()
    await expect(toastText(page, /已部署自托管 Hub：https:\/\/hub\.demo\.test/)).toBeVisible()
    await expect(page.getByText(/https:\/\/hub\.demo\.test\/mcp/)).toBeVisible()

    // 逐台开启离机 SSH -> 预览转为「关机后可用」，撤回后回到「需要电脑在线」
    await page.getByRole("button", { name: "启用离机 SSH" }).first().click()
    await expect(toastText(page, /已为「.+」安装 Hub 专属公钥/)).toBeVisible()
    await expect(page.getByRole("button", { name: "撤回 Hub 公钥" }).first()).toBeVisible()
    await page.getByRole("button", { name: "撤回 Hub 公钥" }).first().click()
    await expect(toastText(page, /已从「.+」撤回 Hub 专属公钥/)).toBeVisible()

    // 展开兼容设置新建旧版客户端 -> 断开 Hub -> 撤销客户端 -> 诚实标为「撤销待同步」
    await page.getByRole("button", { name: /兼容设置（旧版 OAuth \/ Bearer 连接）/ }).click()
    await page.getByRole("button", { name: "连接客户端" }).click()
    const newClient = page.getByRole("dialog", { name: "连接远程客户端" })
    await newClient.getByLabel("客户端名称").fill("手机端测试")
    await newClient.getByRole("button", { name: "生成连接凭据" }).click()
    await newClient.getByRole("button", { name: "完成" }).click()
    await expect(page.getByText("手机端测试", { exact: true })).toBeVisible()

    await page.getByRole("button", { name: "断开" }).click()
    await expect(toastText(page, /已断开自托管 Hub 连接/)).toBeVisible()

    await page.getByRole("button", { name: "撤销" }).first().click()
    await page.getByRole("alertdialog").getByRole("button", { name: "撤销" }).click()
    await expect(page.getByText("撤销待同步").first()).toBeVisible()

    expect(errors).toEqual([])
  })

  test("P13a–b + P14a：Hub 冲突处理、单行/OCI 云平台离机 API、隐藏执行端预览及用户目标交付步骤（多主题多布局截图）", async ({
    page,
  }) => {
    const errors = collectConsoleErrors(page)
    await ready(page, "?mock=p13")

    // 进入 Agent 页验证已配对 Hub 状态、并发冲突与离机能力预览
    await page.keyboard.press("Control+2")
    const remoteSec = page.getByRole("region", { name: "远程接入" })
    await expect(remoteSec.getByText(/https:\/\/hub\.example\.test\/mcp/)).toBeVisible()
    await expect(remoteSec.getByText(/并发同步冲突 · 共享记忆/)).toBeVisible()
    await expect(remoteSec.getByText(/关机后可用 \d+ 项/)).toBeVisible()
    await remoteSec.getByText("运行方式", { exact: true }).evaluate((el) => el.scrollIntoView({ block: "start" }))
    await p13Shot(page, "p13-hub-light-top-1000")

    // 解决并发冲突（保留两版）后冲突行隐身
    await remoteSec.getByRole("button", { name: "保留两版" }).click()
    await expect(toastText(page, "已保留两个版本")).toBeVisible()
    await expect(remoteSec.getByText(/并发同步冲突/)).toHaveCount(0)

    // Oracle Cloud 离机 API 弹窗：展示独立签名身份字段（非单行 Token）
    const ociRow = remoteSec
      .locator("div")
      .filter({ hasText: "Oracle Cloud" })
      .filter({ has: page.getByRole("button", { name: "配置离机 API" }) })
      .last()
    await ociRow.getByRole("button", { name: "配置离机 API" }).click()
    const cloudDlg = page.getByRole("dialog", { name: /Oracle Cloud · 离机官方 API 配置/ })
    await expect(cloudDlg).toBeVisible()
    await expect(cloudDlg.getByText("Tenancy OCID", { exact: true })).toBeVisible()
    await expect(cloudDlg.getByText("Key Fingerprint", { exact: true })).toBeVisible()
    await expect(cloudDlg.getByText("API 私钥（PEM）", { exact: true })).toBeVisible()
    await p13Shot(page, "p13-cloud-oci-dialog")
    await cloudDlg.getByRole("button", { name: "取消" }).click()

    // P14a 暂缓委派：Agent 页不显示任务执行区块，离机预览也不列出执行端
    await expect(page.locator("#agents-execution")).toHaveCount(0)
    await remoteSec.getByText("电脑关机后的可用能力预览", { exact: true }).click()
    await expect(remoteSec.getByText(/执行端/)).toHaveCount(0)

    // 任务详情：区分「代码修改」「测试与构建」与「用户目标达成」
    await page.keyboard.press("Control+3")
    await page.getByRole("button", { name: /排查官网 Windows 安装包下载失败/ }).click()
    await expect(page.getByText("用户目标达成", { exact: true })).toBeVisible()

    // 切换深色主题 + 侧栏导航 + 760x520 窄窗口验证无横向溢出
    await page.keyboard.press("Control+4")
    await page.getByRole("button", { name: "深色", exact: true }).click()
    await page.getByRole("button", { name: "侧栏", exact: true }).click()
    await page.setViewportSize({ width: 760, height: 520 })
    await page.keyboard.press("Control+2")
    const darkRemoteSec = page.getByRole("region", { name: "远程接入" })
    await expect(darkRemoteSec).toBeVisible()
    await darkRemoteSec.getByText("运行方式", { exact: true }).evaluate((el) => el.scrollIntoView({ block: "start" }))
    await p13Shot(page, "p13-hub-dark-side-760")

    const overflow = await page.evaluate(
      () => document.documentElement.scrollWidth > document.documentElement.clientWidth
    )
    expect(overflow).toBe(false)
    expect(errors).toEqual([])
  })
})
