import { expect, test, type Page } from "@playwright/test"
import { fileURLToPath } from "node:url"

import { collectConsoleErrors, openServer, ready, toastText } from "./helpers"

test.use({ viewport: { width: 1000, height: 680 } })

const P14_SHOTS = fileURLToPath(new URL("../test-results/p14/app", import.meta.url))
const p14Shot = (page: Page, name: string) =>
  page.screenshot({ path: `${P14_SHOTS}/${name}.png`, animations: "disabled" })

test.describe("P14d MCP 专属地址直连（免 OAuth 默认流程）", () => {
  test("开启自动生成空范围默认专属地址、复制交付明文且界面与日志脱敏、独立地址隔离、重置/撤销与 Quick 域名变化提醒", async ({
    page,
    context,
  }) => {
    await context.grantPermissions(["clipboard-read", "clipboard-write"])
    const errors = collectConsoleErrors(page)
    await ready(page)

    // 进入 Agent 页并开启远程接入：默认生成一条空范围的专属地址
    await page.keyboard.press("Control+2")
    const remoteSec = page.getByRole("region", { name: "远程接入" })
    await expect(remoteSec).toBeVisible()
    await remoteSec.getByRole("switch", { name: "开启远程接入（MCP）" }).click()
    await expect(toastText(page, /已开启远程接入/)).toBeVisible()

    await expect(remoteSec.getByText("1 条专属地址", { exact: true })).toBeVisible()
    await expect(remoteSec.getByText("默认专属地址", { exact: true })).toBeVisible()
    await expect(remoteSec.getByText(/尚未开放资源或项目/)).toBeVisible()
    await expect(
      remoteSec.getByText(/https:\/\/quiet-steel-demo\.trycloudflare\.com\/mcp\/clm_[a-zA-Z0-9_-]+••••••••/)
    ).toBeVisible()

    // 诚实安全提示默认可见，包含持有即访问、重置提醒与反向代理访问日志提醒
    await expect(remoteSec.getByText(/拿到地址的人可使用已开放的资源/)).toBeVisible()
    await expect(remoteSec.getByText(/代理访问日志可能记录完整路径/)).toBeVisible()

    // 点击「复制地址」交付完整明文到剪贴板，但 DOM 中绝不渲染明文密钥
    await remoteSec.getByRole("button", { name: "复制地址" }).first().click()
    await expect(toastText(page, /已复制「默认专属地址」的完整 MCP 专属地址/)).toBeVisible()
    const copiedUrl = await page.evaluate(() => navigator.clipboard.readText())
    expect(copiedUrl).toMatch(/^https:\/\/quiet-steel-demo\.trycloudflare\.com\/mcp\/clm_[a-zA-Z0-9_-]{8,}$/)
    const secret1 = copiedUrl.split("/mcp/")[1]
    expect(secret1.length).toBeGreaterThanOrEqual(12)
    expect(await page.evaluate((s) => document.body.innerText.includes(s), secret1)).toBe(false)

    // 活动日志中也不得泄露完整明文密钥
    await page.keyboard.press("Control+4")
    await page.getByRole("button", { name: /活动日志/ }).click()
    await expect(page.getByText(/创建了 MCP 专属地址「默认专属地址」/)).toBeVisible()
    expect(await page.evaluate((s) => document.body.innerText.includes(s), secret1)).toBe(false)
    await page.keyboard.press("Escape")

    // 回到 Agent 页为默认专属地址配置开放范围（首次开放必须显式确认）
    await page.keyboard.press("Control+2")
    await remoteSec.getByRole("button", { name: "开放范围" }).first().click()
    const grantsDlg = page.getByRole("dialog", { name: /管理「默认专属地址」的远程授权/ })
    await expect(grantsDlg).toBeVisible()
    const assetGroup = grantsDlg.getByRole("region", { name: /服务器与云平台资源/ })
    await assetGroup.getByText("查看信息与记忆", { exact: true }).first().click()
    await assetGroup.getByText("只读查询", { exact: true }).first().click()
    const saveGrants = grantsDlg.getByRole("button", { name: "保存授权" })
    await expect(saveGrants).toBeDisabled()
    await grantsDlg.getByText(/我已核对本次新增或扩大的远程授权范围/).click()
    await expect(saveGrants).toBeEnabled()
    await saveGrants.click()
    await expect(toastText(page, /已更新「默认专属地址」的远程授权/)).toBeVisible()
    await expect(remoteSec.getByText(/1 项资源 · 0 个项目/)).toBeVisible()

    // 新建独立地址：初始开放范围为空，与默认专属地址完全隔离
    await remoteSec.getByRole("button", { name: "新建独立地址" }).click()
    const newDlg = page.getByRole("dialog", { name: "新建独立 MCP 专属地址" })
    await expect(newDlg).toBeVisible()
    await newDlg.getByLabel("地址名称").fill("只读排查地址")
    await newDlg.getByRole("button", { name: "创建专属地址" }).click()
    await expect(toastText(page, /已创建独立专属地址「只读排查地址」/)).toBeVisible()
    await expect(remoteSec.getByText("2 条专属地址", { exact: true })).toBeVisible()
    await expect(remoteSec.getByText("只读排查地址", { exact: true })).toBeVisible()
    await expect(remoteSec.getByText(/尚未开放资源或项目/)).toBeVisible()

    // 资源详情入口同步展示「远程 MCP」行，弹窗将专属地址分组在最上方
    await page.keyboard.press("Control+1")
    await openServer(page, "hk-edge")
    const permSec = page.getByRole("region", { name: "Agent 权限" })
    await expect(permSec.getByText("远程 MCP", { exact: true })).toBeVisible()
    await expect(permSec.getByText(/已向 默认专属地址 开放远程访问/)).toBeVisible()
    await permSec.getByRole("button", { name: "开放范围" }).click()
    const assetRemoteDlg = page.getByRole("dialog", { name: /远程 MCP 授权/ })
    await expect(assetRemoteDlg.getByRole("region", { name: /MCP 专属地址/ })).toBeVisible()
    await expect(assetRemoteDlg.getByText(/默认专属地址 · 专属地址/)).toBeVisible()
    await expect(assetRemoteDlg.getByText(/只读排查地址 · 专属地址/)).toBeVisible()
    await assetRemoteDlg.getByRole("button", { name: "关闭", exact: true }).last().click()

    // 回到 Agent 页：重置默认专属地址（明确提示所有应用都需更新，密钥替换但保留开放范围）
    await page.keyboard.press("Control+2")
    await remoteSec.getByRole("button", { name: "默认专属地址 的更多操作" }).click()
    await page.getByRole("menuitem", { name: "重置地址" }).click()
    const resetConfirm = page.getByRole("alertdialog")
    await expect(resetConfirm.getByText(/所有使用该地址的应用都需更新/)).toBeVisible()
    await resetConfirm.getByRole("button", { name: "立即重置" }).click()
    await expect(toastText(page, /已重置「默认专属地址」的地址密钥/)).toBeVisible()
    await expect(remoteSec.getByText(/1 项资源 · 0 个项目/)).toBeVisible()

    await remoteSec.getByRole("button", { name: "复制地址" }).first().click()
    await expect
      .poll(async () => (await page.evaluate(() => navigator.clipboard.readText())).split("/mcp/")[1])
      .not.toBe(secret1)
    const copiedUrl2 = await page.evaluate(() => navigator.clipboard.readText())
    const secret2 = copiedUrl2.split("/mcp/")[1]
    expect(secret2).toMatch(/^clm_[a-zA-Z0-9_-]{8,}$/)
    expect(await page.evaluate((s) => document.body.innerText.includes(s), secret2)).toBe(false)

    // 撤销独立专属地址
    await remoteSec.getByRole("button", { name: "只读排查地址 的更多操作" }).click()
    await page.getByRole("menuitem", { name: "撤销" }).click()
    const revokeConfirm = page.getByRole("alertdialog")
    await expect(revokeConfirm.getByText(/撤销专属地址「只读排查地址」/)).toBeVisible()
    await revokeConfirm.getByRole("button", { name: "撤销" }).click()
    await expect(toastText(page, /已撤销「只读排查地址」/)).toBeVisible()
    await expect(remoteSec.getByText("1 条专属地址", { exact: true })).toBeVisible()

    // 停止隧道后绝不提供 http://127.0.0.1，复制按钮禁用；重启 Quick 隧道后域名变化出现琥珀色提醒，重新复制后清除
    await remoteSec.getByRole("button", { name: "停止隧道" }).click()
    await expect(remoteSec.getByRole("button", { name: "复制地址" }).first()).toBeDisabled()
    await expect(remoteSec.getByText(/启动服务后生成 HTTPS 地址/)).toBeVisible()

    await remoteSec.getByRole("button", { name: "启动隧道" }).click()
    await expect(remoteSec.getByText("临时域名已变化，请重新复制专属地址", { exact: true })).toBeVisible()
    await expect(remoteSec.getByText(/quiet-steel-2\.trycloudflare\.com\/mcp\/clm_/)).toBeVisible()
    await remoteSec.getByRole("button", { name: "复制地址" }).first().click()
    await expect
      .poll(() => page.evaluate(() => navigator.clipboard.readText()))
      .toMatch(/^https:\/\/quiet-steel-2\.trycloudflare\.com\/mcp\/clm_/)
    await expect(remoteSec.getByText("临时域名已变化，请重新复制专属地址")).toHaveCount(0)

    expect(errors).toEqual([])
  })

  test("兼容折叠隔离、项目入口撤回、Hub 模式专属地址与离线重置待同步及多主题多布局截图", async ({
    page,
  }) => {
    const errors = collectConsoleErrors(page)

    // 1. P14d 本机隧道场景：默认折叠兼容区，绝不泄露 mock 明文密钥
    await ready(page, "?mock=p14d")
    await page.keyboard.press("Control+2")
    const remoteSec = page.getByRole("region", { name: "远程接入" })
    await expect(
      remoteSec.getByText("https://quiet-steel-demo.trycloudflare.com/mcp/clm_7k2p••••••••", { exact: true })
    ).toBeVisible()
    await expect(remoteSec.getByText(/自报 Claude（仅作参考）/)).toBeVisible()
    expect(
      await page.evaluate(() =>
        document.body.innerText.includes("clm_7k2pMockDirectSecretForP14dDoNotLeak0001")
      )
    ).toBe(false)
    // 旧版客户端默认收在折叠区内
    await expect(remoteSec.getByText("Claude 手机端", { exact: true })).toBeHidden()
    await remoteSec.getByText("开启远程接入（MCP）", { exact: true }).evaluate((el) =>
      el.scrollIntoView({ block: "start" })
    )
    await p14Shot(page, "p14d-tunnel-light-top-1000")

    // 展开兼容设置确认旧版客户端仍独立保留
    await remoteSec.getByRole("button", { name: /兼容设置（旧版 OAuth \/ Bearer 连接）/ }).click()
    await expect(remoteSec.getByText("Claude 手机端", { exact: true })).toBeVisible()
    await expect(remoteSec.getByText("Orca 工作台", { exact: true })).toBeVisible()

    // 项目详情入口：显示已开放的 MCP 地址并支持直接撤回该项目
    await page.keyboard.press("Control+1")
    await page.getByRole("button", { name: /CloudLink 官网/ }).click()
    const prjRemote = page.getByRole("region", { name: "远程访问" })
    await expect(prjRemote.getByText("已开放的 MCP 地址", { exact: true })).toBeVisible()
    await expect(prjRemote.getByText(/默认专属地址 \(clm_7k2p••••\)/)).toBeVisible()
    await prjRemote.getByRole("button", { name: "撤回此项目" }).first().click()
    await expect(toastText(page, /已从「默认专属地址」撤回项目「CloudLink 官网」/)).toBeVisible()

    // 2. Quick 临时域名变化场景截图
    await ready(page, "?mock=p14d-changed")
    await page.keyboard.press("Control+2")
    const changedSec = page.getByRole("region", { name: "远程接入" })
    await expect(changedSec.getByText("临时域名已变化，请重新复制专属地址", { exact: true })).toBeVisible()
    await changedSec.getByText("运行方式", { exact: true }).evaluate((el) => el.scrollIntoView({ block: "start" }))
    await p14Shot(page, "p14d-changed-light-top-1000")

    // 3. 自托管 Hub 场景：展示 Hub 专属地址 + 断开后重置诚实标记待同步
    await ready(page, "?mock=p13")
    await page.keyboard.press("Control+2")
    const hubRemoteSec = page.getByRole("region", { name: "远程接入" })
    await expect(
      hubRemoteSec.getByText("https://hub.example.test/mcp/clm_7k2p••••••••", { exact: true })
    ).toBeVisible()
    await hubRemoteSec.getByText("MCP 专属地址", { exact: true }).evaluate((el) =>
      el.scrollIntoView({ block: "center" })
    )
    await p14Shot(page, "p14d-hub-light-top-1000")

    await hubRemoteSec.getByRole("button", { name: "断开" }).click()
    await expect(toastText(page, /已断开自托管 Hub 连接/)).toBeVisible()
    await hubRemoteSec.getByRole("button", { name: "默认专属地址 的更多操作" }).click()
    await page.getByRole("menuitem", { name: "重置地址" }).click()
    await page.getByRole("alertdialog").getByRole("button", { name: "立即重置" }).click()
    await expect(toastText(page, /等待自托管 Hub 确认新地址/)).toBeVisible()
    await expect(hubRemoteSec.getByText(/地址待同步/).first()).toBeVisible()

    // 4. 深色主题 + 侧栏导航（1000x680 与 760x520 无横向溢出）
    await ready(page, "?mock=p14d")
    await page.keyboard.press("Control+4")
    await page.getByRole("button", { name: "深色", exact: true }).click()
    await page.getByRole("button", { name: "侧栏", exact: true }).click()
    await page.keyboard.press("Control+2")
    const darkSec = page.getByRole("region", { name: "远程接入" })
    await expect(darkSec.getByText("MCP 专属地址", { exact: true })).toBeVisible()
    await darkSec.getByText("开启远程接入（MCP）", { exact: true }).evaluate((el) =>
      el.scrollIntoView({ block: "start" })
    )
    await p14Shot(page, "p14d-tunnel-dark-side-1000")

    await page.setViewportSize({ width: 760, height: 520 })
    await darkSec.getByText("MCP 专属地址", { exact: true }).evaluate((el) =>
      el.scrollIntoView({ block: "start" })
    )
    await p14Shot(page, "p14d-tunnel-dark-side-760")

    const overflow = await page.evaluate(
      () => document.documentElement.scrollWidth > document.documentElement.clientWidth
    )
    expect(overflow).toBe(false)
    expect(errors).toEqual([])
  })
})

test("Hub 关联冲突展示双方依据并保留两版", async ({ page }) => {
  await ready(page, "?mock=p13")
  await page.evaluate(async () => {
    const { db } = await import("/src/mocks/state.ts")
    const { useHubStore } = await import("/src/stores/hub.ts")
    Object.assign(db.hubConflicts[0], {
      entityKind: "memory-link",
      title: "安装包来源",
      localSummary: "mem_release → ast_github · depends-on · Verified · 已核实安装包名称",
      remoteSummary: "mem_release → ast_github · depends-on · Unverified · 直链返回 404",
    })
    await useHubStore.getState().refresh()
  })
  await page.keyboard.press("Control+2")
  await expect(page.getByText(/并发同步冲突 · 知识关联/)).toBeVisible()
  const evidence = page.getByText(/已核实安装包名称/)
  await expect(evidence).toContainText("直链返回 404")
  await evidence.scrollIntoViewIfNeeded()
  await p14Shot(page, "p14b-link-conflict-1000")
  await page.getByRole("button", { name: "保留两版" }).click()
  await expect(evidence).toHaveCount(0)
})
