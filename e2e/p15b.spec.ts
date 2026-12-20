import { expect, test } from "@playwright/test"

import { collectConsoleErrors, openServer, ready, shot } from "./helpers"

test.describe("P15b 运行采集、保留期调整、空间预算裁切与夜间异常同步", () => {
  test("支持增量同步、夜间异常与采样缺口摘要、保留期 7–90 天调整及切回缓存首屏", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await ready(page, "?monitorScenario=nocturnal-incident")

    await openServer(page, "hk-edge", "香港边缘节点")
    await page.getByTestId("monitor-install-btn").click()
    await page.getByTestId("monitor-dialog-confirm-btn").click()
    await expect(page.getByTestId("monitor-status-label")).toContainText("运行中")

    // 增量同步历史，验证实际可回溯范围与夜间异常/采样缺口摘要
    await page.getByTestId("monitor-sync-btn").click()
    await expect(page.getByTestId("monitor-coverage-value")).toContainText("已同步于")
    await expect(page.getByTestId("monitor-events-summary-value")).toContainText("3 条异常事件")
    await expect(page.getByTestId("monitor-events-summary-value")).toContainText("1 段采样缺口")

    // 调整保留期 30 天 -> 60 天
    await page.getByTestId("monitor-retention-select").click()
    await page.getByTestId("monitor-retention-opt-60").click()
    await expect(page.getByTestId("monitor-storage-value")).toContainText("保留 60 天")

    await page.locator("[data-slot=toast] button").evaluateAll((els) => els.forEach((el) => (el as HTMLElement).click()))
    await page.locator("#detail-monitor").scrollIntoViewIfNeeded()
    await shot(page, "p15b-nocturnal-synced-light")

    // 深色主题视觉核验
    await page.evaluate(() => document.documentElement.classList.add("dark"))
    await shot(page, "p15b-nocturnal-synced-dark")
    await page.evaluate(() => document.documentElement.classList.remove("dark"))

    // 离开详情再切回，直接从本地缓存秒显上次同步范围与异常摘要
    await page.locator("main").getByRole("button", { name: "资源", exact: true }).click()
    await openServer(page, "hk-edge", "香港边缘节点")
    await expect(page.getByTestId("monitor-events-summary-value")).toContainText("3 条异常事件")
    await expect(page.getByTestId("monitor-storage-value")).toContainText("保留 60 天")

    expect(errors).toEqual([])
  })

  test("空间预算触顶裁切时明确展示裁切提示并支持缩短保留期", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await ready(page, "?monitorScenario=budget-trimmed")

    await openServer(page, "hk-edge", "香港边缘节点")
    await page.getByTestId("monitor-install-btn").click()
    await page.getByTestId("monitor-dialog-confirm-btn").click()
    await expect(page.getByTestId("monitor-status-label")).toContainText("运行中")
    await expect(page.getByTestId("monitor-budget-trimmed-row")).toBeVisible()
    await expect(page.getByTestId("monitor-budget-trimmed-row")).toContainText("128 MiB 空间预算上限")

    await page.locator("[data-slot=toast] button").evaluateAll((els) => els.forEach((el) => (el as HTMLElement).click()))
    await page.getByTestId("monitor-budget-trimmed-row").scrollIntoViewIfNeeded()
    await shot(page, "p15b-budget-trimmed-light")

    // 缩短保留期到 7 天后解除预算裁切提示
    await page.getByTestId("monitor-retention-select").click()
    await page.getByTestId("monitor-retention-opt-7").click()
    await expect(page.getByTestId("monitor-storage-value")).toContainText("保留 7 天")
    await expect(page.getByTestId("monitor-budget-trimmed-row")).toHaveCount(0)

    expect(errors).toEqual([])
  })
})
