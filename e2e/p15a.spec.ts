import { expect, test } from "@playwright/test"

import { collectConsoleErrors, openServer, ready, row, shot } from "./helpers"

test.describe("P15a 持续监测探针安装与生命周期", () => {
  test("新建服务器默认关闭持续监测且零安装；详情支持按需快照、安装核实、停止、保留历史卸载与明确清理", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await ready(page)

    // 1. 新建 SSH 服务器表单：持续监测开关默认关闭
    await page.keyboard.press("Control+n")
    await page.getByRole("button", { name: /^SSH 服务器/ }).click()
    const form = page.getByRole("region", { name: /^(添加 SSH 服务器|连接 )/ })
    await expect(form.getByLabel("地址")).toBeFocused()
    const monitorSwitch = form.getByRole("switch", { name: "添加后开启持续监测" })
    await expect(monitorSwitch).toBeVisible()
    await expect(monitorSwitch).not.toBeChecked()
    await shot(page, "p15a-new-server-default-off")

    // 不打开开关直接完成新增，服务器正常接入且探针保持未开启（零安装）
    await form.getByLabel("地址").fill("203.0.113.88")
    await form.getByLabel("用户").fill("ubuntu")
    await form.getByLabel(/^名称/).fill("东京测试节点")
    await form.getByRole("radio", { name: "ssh-agent", exact: true }).or(form.getByRole("button", { name: "ssh-agent", exact: true })).click()
    await form.getByRole("button", { name: /^(连接并启用|重新连接)/ }).click()
    // 首次连接确认指纹并处理 SSH 配置询问
    const trustBtn = form.getByRole("button", { name: /指纹一致/ })
    await trustBtn.waitFor({ state: "visible", timeout: 5000 }).then(() => trustBtn.click()).catch(() => undefined)
    const skipIncludeBtn = form.getByRole("button", { name: /暂不加入/ })
    await skipIncludeBtn.waitFor({ state: "visible", timeout: 3000 }).then(() => skipIncludeBtn.click()).catch(() => undefined)
    const addedRow = page.locator('[data-grid-cell][aria-label^="东京测试节点"]')
    await expect(addedRow).toBeVisible({ timeout: 10000 })
    await addedRow.click({ position: { x: 6, y: 6 } })
    await expect(page.getByTestId("monitor-status-label")).toContainText("未开启")

    // 2. 回到已有已验证服务器（hk-edge）：按需 SSH 快照 → 安装探针 → 运行中 → 停止 → 卸载保留历史 → 明确清除历史
    await page.locator("main").getByRole("button", { name: "资源", exact: true }).click()
    await openServer(page, "hk-edge", "香港边缘节点")
    await expect(page.getByTestId("monitor-status-label")).toContainText("未开启")

    // 未安装时仍支持 SSH 按需读取当前快照
    await page.getByTestId("monitor-header-action").click()
    await expect(page.getByTestId("monitor-sample-value")).toBeVisible()
    await expect(page.getByText("来自 SSH 按需快照")).toBeVisible()

    // 安装探针并核实回读后显示运行中
    await page.getByTestId("monitor-install-btn").click()
    await expect(page.getByTestId("monitor-status-label")).toContainText("运行中")
    await expect(page.getByTestId("monitor-scope-value")).toContainText("系统服务")
    await expect(page.getByTestId("monitor-version-value")).toContainText("0.9.0")
    await expect(page.getByText("来自探针本地库")).toBeVisible()
    // 关闭提示条后再截图，确保右侧运行参数完整可见
    await page.locator("[data-slot=toast] button").evaluateAll((els) => els.forEach((el) => (el as HTMLElement).click()))
    await page.locator("#detail-monitor").scrollIntoViewIfNeeded()
    await shot(page, "p15a-detail-running-light")

    // 切深色主题检查视觉一致性
    await page.evaluate(() => document.documentElement.classList.add("dark"))
    await shot(page, "p15a-detail-running-dark")
    await page.evaluate(() => document.documentElement.classList.remove("dark"))

    // 显式停止
    await page.getByTestId("monitor-stop-btn").click()
    await expect(page.getByTestId("monitor-status-label")).toContainText("已停止")

    // 卸载探针（默认保留历史）
    await page.getByTestId("monitor-uninstall-btn").click()
    await page.getByTestId("monitor-confirm-uninstall").click()
    await expect(page.getByTestId("monitor-status-label")).toContainText("未开启")
    await expect(page.getByTestId("monitor-purge-history-btn")).toBeVisible()
    await page.locator("[data-slot=toast] button").evaluateAll((els) => els.forEach((el) => (el as HTMLElement).click()))
    await page.locator("#detail-monitor").scrollIntoViewIfNeeded()
    await shot(page, "p15a-detail-history-preserved")

    // 明确清除历史数据
    await page.getByTestId("monitor-purge-history-btn").click()
    await page.getByTestId("monitor-confirm-purge").click()
    await expect(page.getByTestId("monitor-purge-history-btn")).toHaveCount(0)

    expect(errors).toEqual([])
  })

  test("新建服务器主动开启持续监测时安装失败不阻塞服务器接入", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await ready(page, "?monitorScenario=install-fail")
    await page.keyboard.press("Control+n")
    await page.getByRole("button", { name: /^SSH 服务器/ }).click()
    const form = page.getByRole("region", { name: /^(添加 SSH 服务器|连接 )/ })
    await expect(form.getByLabel("地址")).toBeFocused()
    await form.getByLabel("地址").fill("203.0.113.99")
    await form.getByLabel("用户").fill("ubuntu")
    await form.getByLabel(/^名称/).fill("新加坡备机")
    await form.getByRole("radio", { name: "ssh-agent", exact: true }).or(form.getByRole("button", { name: "ssh-agent", exact: true })).click()
    const sw = form.getByRole("switch", { name: "添加后开启持续监测" })
    await sw.click()
    await expect(sw).toBeChecked()
    await form.getByRole("button", { name: /^(连接并启用|重新连接)/ }).click()
    const trustBtn = form.getByRole("button", { name: /指纹一致/ })
    await trustBtn.waitFor({ state: "visible", timeout: 5000 }).then(() => trustBtn.click()).catch(() => undefined)
    const skipIncludeBtn = form.getByRole("button", { name: /暂不加入/ })
    await skipIncludeBtn.waitFor({ state: "visible", timeout: 3000 }).then(() => skipIncludeBtn.click()).catch(() => undefined)
    // 即使探针安装失败，服务器仍然正常接入列表，且详情保留重试与按需快照
    const addedRow = page.locator('[data-grid-cell][aria-label^="新加坡备机"]')
    await expect(addedRow).toBeVisible({ timeout: 10000 })
    await addedRow.click({ position: { x: 6, y: 6 } })
    await expect(page.getByTestId("monitor-status-label")).toContainText("安装失败")
    await expect(page.getByTestId("monitor-retry-btn")).toBeVisible()
    await expect(page.getByTestId("monitor-header-action")).toContainText("按需读取当前快照")
    expect(errors).toEqual([])
  })

  test("权限不足时支持改用用户级服务并标注持久运行状态；状态无法核实时标记待核实", async ({ page }) => {
    const errors = collectConsoleErrors(page)

    // 权限不足场景 -> 提示并可一键改用用户级服务
    await ready(page, "?monitorScenario=permission-denied")
    await openServer(page, "hk-edge", "香港边缘节点")
    await page.getByTestId("monitor-install-btn").click()
    await expect(page.getByTestId("monitor-status-label")).toContainText("安装失败")
    await expect(page.getByTestId("monitor-error-row")).toContainText("无密码 sudo")
    await expect(page.getByTestId("monitor-install-user-btn")).toBeVisible()
    await page.locator("[data-slot=toast] button").evaluateAll((els) => els.forEach((el) => (el as HTMLElement).click()))
    await page.locator("#detail-monitor").scrollIntoViewIfNeeded()
    await shot(page, "p15a-detail-permission-denied")

    await page.getByTestId("monitor-install-user-btn").click()
    await expect(page.getByTestId("monitor-status-label")).toContainText("运行中")
    await expect(page.getByTestId("monitor-scope-value")).toContainText("用户级服务")

    // 无法核实场景 -> 标记状态待核实
    await ready(page, "?monitorScenario=unverified")
    await openServer(page, "hk-edge", "香港边缘节点")
    await page.getByTestId("monitor-install-btn").click()
    await expect(page.getByTestId("monitor-status-label")).toContainText("运行中")
    await page.getByTestId("monitor-header-action").click()
    await expect(page.getByTestId("monitor-status-label")).toContainText("状态待核实")
    await expect(page.getByTestId("monitor-retry-btn")).toBeVisible()
    await expect(row(page, "hk-edge")).toHaveCount(0)

    expect(errors).toEqual([])
  })
})
