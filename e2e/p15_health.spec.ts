import { expect, test } from "@playwright/test"

import { collectConsoleErrors, openServer, ready, shot } from "./helpers"

test.describe("P15c–P15g 运行状况总览、Windows 通知、服务只读详情、网站检查与云实例去重", () => {
  test("6 项导航保持资源默认首页，运行状况总览支持浅深主题、顶栏/侧栏、紧凑窗口、OCI 双真态去重与本机/外部网站检查", async ({
    page,
  }) => {
    const errors = collectConsoleErrors(page)
    await page.setViewportSize({ width: 1000, height: 680 })
    await ready(page, "?monitorScenario=health-showcase")

    // 1. 默认首页仍是「资源」，顶栏导航完整包含 6 项且「运行状况」置于「资源」之后（且不占用信号青提示点）
    const navLabels = await page
      .locator("nav[aria-label='主导航'] button, header nav button")
      .allInnerTexts()
    const cleanLabels = navLabels.map((t) => t.replace(/\s+/g, "").trim()).filter(Boolean)
    expect(cleanLabels).toHaveLength(6)
    expect(cleanLabels[0]).toContain("资源")
    expect(cleanLabels[1]).toBe("运行状况")
    expect(cleanLabels[2]).toBe("Agent")
    expect(cleanLabels[3]).toBe("记忆")
    expect(cleanLabels[4]).toContain("动态")
    expect(cleanLabels[5]).toBe("设置")

    // 进入「运行状况」
    await page.locator("nav button", { hasText: "运行状况" }).first().click()
    await expect(page.getByTestId("health-overview")).toBeVisible()

    // 2. 离线回补告警条与定位入口可见
    await expect(page.getByTestId("health-alerts-bar")).toBeVisible()
    await expect(page.getByTestId("health-alert-locate-alt_mock_backfill_1")).toBeVisible()

    // 3. 服务器卡片：hk-edge 运行中 + OCI RUNNING，sg-db 同时展示 SSH 失联与 OCI RUNNING 双真态（单卡去重）
    const hkCard = page.getByTestId("health-server-card-ast_hk_edge")
    const sgCard = page.getByTestId("health-server-card-ast_sg_db")
    await expect(hkCard).toBeVisible()
    await expect(sgCard).toBeVisible()
    await expect(page.getByTestId("health-oci-strip-ast_hk_edge")).toContainText("hk-edge-arm")
    await expect(page.getByTestId("health-oci-strip-ast_sg_db")).toContainText("sg-db-primary")
    await expect(page.getByTestId("health-oci-strip-ast_sg_db")).toContainText("RUNNING")
    await expect(sgCard).toContainText("SSH")
    await expect(hkCard).toContainText("峰值 96.2%")
    await expect(hkCard).toContainText("1 段采集缺口")
    const range = page.getByTestId("health-range-group")
    await range.getByRole("button", { name: "1 小时", exact: true }).click()
    await expect(hkCard).not.toContainText("采集缺口")
    await expect(hkCard).not.toContainText("96.2%")
    await range.getByRole("button", { name: "24 小时", exact: true }).click()
    await expect(hkCard).toContainText("1 段采集缺口")

    // 4. 网站与接口检查：分别呈现本机与外部结果，支持手动检查与新增目标
    await expect(page.getByTestId("health-endpoint-ep_mock_site")).toBeVisible()
    await expect(page.getByTestId("health-endpoint-ep_mock_api")).toBeVisible()
    await page.getByTestId("health-check-endpoint-ep_mock_site").click()
    await page.locator("[data-slot=toast] button").evaluateAll((els) => els.forEach((el) => (el as HTMLElement).click()))

    // 新增网站检查目标
    await page.getByTestId("health-add-endpoint-btn").click()
    await page.locator("#ep-name").fill("状态页检查")
    await page.locator("#ep-url").fill("https://status.example.com/ping")
    const locations = page.getByRole("dialog").getByRole("checkbox", { name: /外部服务器/ })
    await locations.nth(0).click()
    await locations.nth(1).click()
    await page.getByTestId("health-save-endpoint-btn").click()
    const added = page.locator("[data-testid^=health-endpoint-]", { hasText: "状态页检查" })
    await expect(added).toBeVisible()
    await expect(page.getByText(/外部检查（.+）：尚未检查/)).toHaveCount(2)
    await expect(page.locator("section[aria-labelledby='health-endpoints']")).toContainText("状态页检查")
    await page.locator("[data-slot=toast] button").evaluateAll((els) => els.forEach((el) => (el as HTMLElement).click()))

    // 视觉验收截图：1000×680 顶栏浅色 & 深色（滚回首屏顶部的服务器卡片与曲线）
    await page.locator("main > div").first().evaluate((el) => {
      el.scrollTop = 0
    })
    await shot(page, "p15-health-overview-light")

    await page.evaluate(() => document.documentElement.classList.add("dark"))
    await shot(page, "p15-health-overview-dark")
    await page.evaluate(() => document.documentElement.classList.remove("dark"))

    // 滚动到关注服务与网站检查区域截图
    await page.locator("section[aria-labelledby='health-endpoints']").scrollIntoViewIfNeeded()
    await shot(page, "p15-health-endpoints-light")

    // 切换侧栏导航（设置 -> 外观 -> 侧栏）后复核运行状况
    await page.locator("nav button", { hasText: "设置" }).first().click()
    await page.getByRole("button", { name: "侧栏", exact: true }).click()
    await page.locator("nav button", { hasText: "运行状况" }).first().click()
    await expect(page.getByTestId("health-overview")).toBeVisible()
    await shot(page, "p15-health-overview-sidebar-light")

    // 切回顶栏并核验 760×520 紧凑窗口无横向溢出
    await page.locator("nav button", { hasText: "设置" }).first().click()
    await page.getByRole("button", { name: "顶栏", exact: true }).click()
    await page.locator("nav button", { hasText: "运行状况" }).first().click()
    await page.setViewportSize({ width: 760, height: 520 })
    await expect(page.getByTestId("health-overview")).toBeVisible()
    const overflowX = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)
    expect(overflowX).toBeLessThanOrEqual(2)
    await shot(page, "p15-health-overview-compact-light")

    expect(errors).toEqual([])
  })

  test("告警定位进入详情、SVG 曲线键盘读数、事件关联动态/Wiki、服务只读关注独立于关键服务与脱敏日志、Esc 返回恢复状态", async ({
    page,
  }) => {
    const errors = collectConsoleErrors(page)
    await page.setViewportSize({ width: 1000, height: 680 })
    await ready(page, "?monitorScenario=health-showcase")

    await page.locator("nav button", { hasText: "运行状况" }).first().click()
    await expect(page.getByTestId("health-overview")).toBeVisible()

    // 切换时间窗到 7 天，随后点击回补告警的「定位事件」
    await page.getByTestId("health-range-group").getByRole("button", { name: "7 天" }).click()
    await page.getByTestId("health-alert-locate-alt_mock_backfill_1").click()

    // 1. 只定位进入详情并高亮对应事件（不触发任何修改操作）
    await expect(page.getByTestId("health-detail-view")).toBeVisible()
    await expect(page.getByTestId("health-located-event-badge")).toBeVisible()
    await expect(page.getByTestId("health-linked-charts")).toBeVisible()

    // 2. 原生 SVG 曲线键盘逐点读数（ArrowLeft / ArrowRight / Home / End）
    const scrub = page.getByTestId("health-chart-scrub-region")
    const readout = page.getByTestId("health-chart-readout")
    await scrub.focus()
    const beforeReadout = await readout.innerText()
    await page.keyboard.press("Home")
    const homeReadout = await readout.innerText()
    await page.keyboard.press("End")
    const endReadout = await readout.innerText()
    expect(homeReadout).not.toEqual(endReadout)
    expect(beforeReadout.length).toBeGreaterThan(10)

    // 3. P15g 事件关联同窗口动态操作数与共享 Wiki 知识入口
    await expect(page.getByTestId("health-event-related-context")).toBeVisible()

    // 4. P15d 服务只读详情：无启停控制按钮、关注独立于关键服务、按需脱敏日志弹窗
    const serviceSection = page.locator("section[aria-labelledby='health-detail-services']")
    await expect(serviceSection).toBeVisible()
    await expect(serviceSection.getByRole("button", { name: /^(启动|停止|重启)$/ })).toHaveCount(0)

    // 切换 old-worker 的关注状态不影响 openresty 的「关键服务」标记
    const openrestyRow = page.getByTestId("health-service-row-openresty")
    await expect(openrestyRow).toContainText("关键服务")
    const watchBtn = page.getByTestId("health-watch-toggle-openresty")
    await watchBtn.click()
    await expect(openrestyRow).toContainText("关键服务")
    await watchBtn.click()

    // 脱敏日志弹窗
    await page.getByTestId("health-service-logs-btn-openresty").click()
    await expect(page.getByTestId("health-service-logs-output")).toBeVisible()
    await expect(page.getByTestId("health-service-logs-output")).toContainText("[REDACTED]")
    await page.keyboard.press("Escape")
    await expect(page.getByTestId("health-service-logs-output")).toHaveCount(0)

    // 详情视觉截图：顶部（关联状态 + 原生 SVG 联动历史曲线）浅色/深色 + 底部（事件时间线 + 只读服务详情）
    await page.locator("[data-slot=toast] button").evaluateAll((els) => els.forEach((el) => (el as HTMLElement).click()))
    await page.getByTestId("health-back-btn").scrollIntoViewIfNeeded()
    await shot(page, "p15-health-detail-light")

    await page.evaluate(() => document.documentElement.classList.add("dark"))
    await shot(page, "p15-health-detail-dark")
    await page.evaluate(() => document.documentElement.classList.remove("dark"))

    await serviceSection.scrollIntoViewIfNeeded()
    await shot(page, "p15-health-detail-services-light")

    // 5. P15g 解除 OCI 去重关联后立即恢复独立卡片
    await page.getByTestId("health-unlink-cloud-btn").click()
    await expect(page.getByTestId("health-link-cloud-btn")).toBeVisible()

    // 6. Esc 返回总览并保留先前选择的「7 天」时间范围
    await page.keyboard.press("Escape")
    await expect(page.getByTestId("health-overview")).toBeVisible()
    await expect(
      page.getByTestId("health-range-group").getByRole("button", { name: "7 天" })
    ).toHaveAttribute("aria-pressed", "true")

    expect(errors).toEqual([])
  })

  test("1 小时视图可定位 4 小时前的告警，已读后返回原时间范围", async ({ page }) => {
    await ready(page, "?monitorScenario=health-showcase")
    await page.locator("nav button", { hasText: "运行状况" }).first().click()
    const hour = page.getByTestId("health-range-group").getByRole("button", { name: "1 小时" })
    await hour.click()
    const alert = page.getByTestId("health-alert-locate-alt_mock_backfill_1")
    await alert.click()
    await expect(page.getByTestId("health-timeline-event-evt:mem:ast_hk_edge:1")).toBeFocused()
    await expect(page.getByTestId("health-located-event-badge")).toBeVisible()
    await expect(page.getByTestId("health-event-open-operations")).toContainText("（1）")
    await shot(page, "p15-health-located-event")
    await page.keyboard.press("Escape")
    await expect(hour).toHaveAttribute("aria-pressed", "true")
    await expect(alert).toHaveCount(0)
  })

  test("事件跳转动态仅展示该服务器前后半小时的记录，可清除筛选", async ({ page }) => {
    await ready(page, "?monitorScenario=health-showcase")
    await page.locator("nav button", { hasText: "运行状况" }).first().click()
    await page.getByTestId("health-alert-locate-alt_mock_backfill_1").click()
    await page.getByTestId("health-event-open-operations").click()
    const log = page.locator("section[aria-labelledby=feed-log]")
    await expect(log.getByLabel("按资源筛选")).toContainText("香港边缘节点")
    await expect(log).toContainText("systemctl status nginx")
    await expect(log).not.toContainText("VACUUM ANALYZE")
    await shot(page, "p15-health-operation-window")
    await log.getByRole("button", { name: "清除筛选" }).click()
    await expect(log.getByTestId("feed-event-window")).toHaveCount(0)
    await expect(log).toContainText("VACUUM ANALYZE")
  })

  test("未开启持续监测时，键盘读取快照留在总览，单次读数不生成历史曲线", async ({ page }) => {
    await ready(page)
    await page.locator("nav button", { hasText: "运行状况" }).first().click()
    const card = page.getByTestId("health-server-card-ast_hk_edge")
    await card.getByRole("button", { name: /读取快照/ }).press("Enter")
    await expect(card).toContainText("SSH 按需快照")
    await expect(card.getByRole("img", { name: /CPU 使用率趋势/ })).toHaveCount(0)
    await expect(page.getByTestId("health-detail-view")).toHaveCount(0)
    await card.press("Enter")
    await expect(page.getByTestId("health-detail-sync-btn")).toHaveCount(0)
    await page.getByTestId("health-detail-snapshot-btn").click()
    await expect(page.getByTestId("health-detail-view")).toContainText("SSH 按需快照")
    await expect(page.getByTestId("health-detail-view")).not.toContainText("增量同步」从服务器拉取")
    await expect(page.getByTestId("health-chart-scrub-region")).toHaveCount(0)
    await expect(page.getByTestId("health-docker-events-switch")).toBeDisabled()
    await expect(page.getByTestId("health-detail-snapshot-btn")).toBeEnabled()
    await shot(page, "p15-health-detail-snapshot")
  })

  test("OCI 关联按已选范围显示实例真实状态、区域、规格和检测时间", async ({ page }) => {
    await ready(page, "?monitorScenario=health-showcase")
    await page.locator("nav button", { hasText: "运行状况" }).first().click()
    await page.getByTestId("health-server-card-ast_sg_db").press("Enter")
    await page.getByTestId("health-unlink-cloud-btn").click()
    await page.getByTestId("health-link-cloud-btn").click()
    const dialog = page.getByRole("dialog")
    await expect(dialog).not.toContainText("sg-private")
    const stopped = dialog.getByRole("button", { name: /sg-backup/ })
    await expect(stopped).toContainText("STOPPED")
    await expect(stopped).toContainText("ap-singapore-1")
    await expect(stopped).not.toContainText("203.0.113.56")
    await stopped.click()
    await shot(page, "p15-health-oci-dialog")
    await dialog.getByRole("button", { name: "确认关联" }).click()
    const link = page.locator("section[aria-labelledby=health-detail-cloud-link]")
    await expect(link).toContainText("STOPPED")
    await expect(link).toContainText("VM.Standard.E2.1.Micro")
    await expect(link).toContainText("上次检测于")
    await expect(link).not.toContainText("运行中")
    await shot(page, "p15-health-oci-stopped")
  })

  test("Windows 系统通知被禁用时优雅降级提示并保留应用内事件定位，卡片支持键盘进入", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await page.setViewportSize({ width: 1000, height: 680 })
    await ready(page, "?monitorScenario=os-notify-disabled")

    await page.locator("nav button", { hasText: "运行状况" }).first().click()
    await expect(page.getByTestId("health-os-notify-disabled-banner")).toBeVisible()
    await expect(page.getByTestId("health-alerts-bar")).toBeVisible()

    // 键盘 Enter 进入服务器卡片详情
    const hkCard = page.getByTestId("health-server-card-ast_hk_edge")
    await hkCard.focus()
    await page.keyboard.press("Enter")
    await expect(page.getByTestId("health-detail-view")).toBeVisible()

    expect(errors).toEqual([])
  })

  test("P16b：运行状况卡片与详情直接安装、同步超时核实恢复、身份不匹配拦截、上传失败留痕重试", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await page.setViewportSize({ width: 1000, height: 680 })

    // 1. 运行状况卡片直接开启持续监测 + 关闭弹窗后后台继续完成
    await ready(page, "?monitorScenario=install-slow")
    await page.locator("nav button", { hasText: "运行状况" }).first().click()
    const hkCard = page.getByTestId("health-server-card-ast_hk_edge")
    await hkCard.getByTestId("health-card-install-ast_hk_edge").click()
    await expect(page.getByTestId("monitor-install-dialog")).toBeVisible()
    await page.getByTestId("monitor-dialog-confirm-btn").click()
    await expect(page.getByTestId("monitor-install-steps")).toBeVisible()
    await page.getByTestId("monitor-dialog-background-btn").click()
    await expect(page.getByTestId("monitor-install-dialog")).toHaveCount(0)
    // 等待后台安装完成并刷新为运行中
    await expect(hkCard).toContainText("运行中", { timeout: 10000 })

    // 2. 上传阶段失败一次后留痕并支持重试成功
    await ready(page, "?monitorScenario=transfer-fail-once")
    await page.locator("nav button", { hasText: "运行状况" }).first().click()
    await page.getByTestId("health-card-install-ast_hk_edge").click()
    await page.getByTestId("monitor-dialog-confirm-btn").click()
    await expect(page.getByTestId("monitor-dialog-error")).toContainText("上传探针")
    await page.getByTestId("monitor-dialog-confirm-btn").click()
    await expect(page.getByTestId("monitor-install-dialog")).toHaveCount(0)
    await expect(page.getByTestId("health-server-card-ast_hk_edge")).toContainText("运行中")

    // 3. 同步超时：显示同步延迟并支持立即核实恢复
    await ready(page, "?monitorScenario=sync-timeout")
    await page.locator("nav button", { hasText: "运行状况" }).first().click()
    const syncCard = page.getByTestId("health-server-card-ast_hk_edge")
    await expect(syncCard).toContainText("同步延迟")
    await page.getByTestId("health-card-verify-ast_hk_edge").click()
    await expect(syncCard).toContainText("运行中", { timeout: 10000 })

    // 4. 服务器身份不匹配：禁止增量同步，仅提供核对连接
    await ready(page, "?monitorScenario=identity-mismatch")
    await page.locator("nav button", { hasText: "运行状况" }).first().click()
    const idCard = page.getByTestId("health-server-card-ast_hk_edge")
    await expect(idCard).toContainText("主机身份变化")
    await expect(page.getByTestId("health-card-reverify-ast_hk_edge")).toBeVisible()
    await idCard.press("Enter")
    await expect(page.getByTestId("health-detail-sync-btn")).toHaveCount(0)
    await expect(page.getByTestId("health-detail-reverify-btn")).toBeVisible()

    // 5. 切换结果未确认（unverified-switch）：优先核实而非直接判定失败
    await ready(page, "?monitorScenario=unverified-switch")
    await page.locator("nav button", { hasText: "运行状况" }).first().click()
    const uvCard = page.getByTestId("health-server-card-ast_hk_edge")
    await expect(uvCard).toContainText("状态待核实")
    await page.getByTestId("health-card-verify-ast_hk_edge").click()
    await expect(uvCard).toContainText("运行中", { timeout: 10000 })

    expect(errors).toEqual([])
  })

  test("Review #01 / #02 / #11：60天与14天保留期不截断、设置期间状态变化不转安装、待核实无重试安装、760×520弹窗不裁切", async ({
    page,
  }) => {
    const errors = collectConsoleErrors(page)
    await page.setViewportSize({ width: 1000, height: 680 })
    await ready(page, "?monitorScenario=health-showcase")

    // 1. Review #01：在资源详情将香港边缘节点设为 60 天保留期 -> 在运行状况打开监测设置 -> 保持 60 天且未修改时不触发写入
    await openServer(page, "hk-edge", "香港边缘节点")
    await page.getByTestId("monitor-retention-select").click()
    await page.getByTestId("monitor-retention-opt-60").click()
    await expect(page.getByTestId("monitor-retention-select")).toContainText("60 天")

    await page.locator("nav button", { hasText: "运行状况" }).first().click()
    await page.getByTestId("health-card-settings-ast_hk_edge").click()
    const settingsDialog = page.getByTestId("monitor-install-dialog")
    await expect(settingsDialog).toBeVisible()
    for (const d of [7, 14, 30, 60, 90]) {
      await expect(settingsDialog.getByTestId(`monitor-dialog-days-${d}`)).toBeVisible()
    }
    await expect(settingsDialog.getByTestId("monitor-dialog-days-60")).toHaveAttribute("aria-pressed", "true")

    // 监控 updateServerMonitorPolicy 调用次数：未改配置点击保存应直接跳过写入
    await page.evaluate(async () => {
      const { ipc } = await import("/src/lib/ipc.ts")
      const w = window as unknown as { __policyCalls?: number }
      w.__policyCalls = 0
      const orig = ipc.updateServerMonitorPolicy.bind(ipc)
      ipc.updateServerMonitorPolicy = async (...args) => {
        w.__policyCalls = (w.__policyCalls ?? 0) + 1
        return orig(...args)
      }
    })
    await settingsDialog.getByTestId("monitor-dialog-confirm-btn").click()
    await expect(settingsDialog).toHaveCount(0)
    const policyCalls = await page.evaluate(
      () => (window as unknown as { __policyCalls?: number }).__policyCalls ?? -1
    )
    expect(policyCalls).toBe(0)

    // 回到资源详情（原详情仍保持打开）核实仍为 60 天，再验证 14 天同样保持原样
    await page.locator("nav button", { hasText: "资源" }).first().click()
    await expect(page.getByTestId("monitor-retention-select")).toContainText("60 天")
    await page.getByTestId("monitor-retention-select").click()
    await page.getByTestId("monitor-retention-opt-14").click()
    await expect(page.getByTestId("monitor-retention-select")).toContainText("14 天")
    await page.locator("nav button", { hasText: "运行状况" }).first().click()
    await page.getByTestId("health-card-settings-ast_hk_edge").click()
    await expect(page.getByTestId("monitor-dialog-days-14")).toHaveAttribute("aria-pressed", "true")

    // 2. Review #02：打开监测设置弹窗期间后台状态变成 unverified，不得退化为「安装并开启」，只能触发 verify
    await page.evaluate(async () => {
      const { useMonitorStore } = await import("/src/stores/monitor.ts")
      const { ipc } = await import("/src/lib/ipc.ts")
      const w = window as unknown as { __installCalls?: number; __verifyCalls?: number }
      w.__installCalls = 0
      w.__verifyCalls = 0
      const origInstall = ipc.installServerMonitor.bind(ipc)
      const origVerify = ipc.verifyServerMonitor.bind(ipc)
      ipc.installServerMonitor = async (...args) => {
        w.__installCalls = (w.__installCalls ?? 0) + 1
        return origInstall(...args)
      }
      ipc.verifyServerMonitor = async (...args) => {
        w.__verifyCalls = (w.__verifyCalls ?? 0) + 1
        return origVerify(...args)
      }
      const cur = useMonitorStore.getState().byAssetId["ast_hk_edge"]
      useMonitorStore.setState((s) => ({
        byAssetId: {
          ...s.byAssetId,
          ast_hk_edge: {
            ...cur,
            state: "unverified",
            lastError: { code: "ssh-timeout", at: new Date().toISOString(), rolledBack: false },
          },
        },
      }))
    })
    await expect(page.getByTestId("monitor-dialog-state-changed")).toBeVisible()
    const confirmBtn = page.getByTestId("monitor-dialog-confirm-btn")
    await expect(confirmBtn).toContainText("立即核实")
    await expect(confirmBtn).not.toContainText("安装")
    await confirmBtn.click()
    await expect(page.getByTestId("monitor-dialog-state-changed")).toHaveCount(0)
    await expect(confirmBtn).toContainText("保存设置")
    const callCounts = await page.evaluate(() => {
      const w = window as unknown as { __installCalls?: number; __verifyCalls?: number }
      return { install: w.__installCalls ?? 0, verify: w.__verifyCalls ?? 0 }
    })
    expect(callCounts).toEqual({ install: 0, verify: 1 })
    await page.getByTestId("monitor-dialog-cancel-btn").click()
    await expect(page.getByTestId("monitor-install-dialog")).toHaveCount(0)

    // 3. Review #02：sync-timeout 与 unverified-switch 在资源详情里绝不提供「重试安装」按钮
    for (const scen of ["sync-timeout", "unverified-switch"]) {
      await ready(page, `?monitorScenario=${scen}`)
      await openServer(page, "hk-edge", "香港边缘节点")
      await expect(page.getByTestId("monitor-verify-btn")).toBeVisible()
      await expect(page.getByTestId("monitor-retry-btn")).toHaveCount(0)
    }

    // 4. Review #11：最小窗口 760×520 下探针安装失败弹窗完整留在可视区域且内容区可滚动
    await page.setViewportSize({ width: 760, height: 520 })
    await ready(page, "?monitorScenario=transfer-fail-once")
    await page.locator("nav button", { hasText: "运行状况" }).first().click()
    await page.getByTestId("health-card-install-ast_hk_edge").click()
    await page.getByTestId("monitor-dialog-confirm-btn").click()
    await expect(page.getByTestId("monitor-dialog-error")).toContainText("上传探针")

    const failDialog = page.getByTestId("monitor-install-dialog")
    const dialogBox = (await failDialog.boundingBox())!
    const confirmBox = (await failDialog.getByTestId("monitor-dialog-confirm-btn").boundingBox())!
    expect(dialogBox.y).toBeGreaterThanOrEqual(0)
    expect(dialogBox.y + dialogBox.height).toBeLessThanOrEqual(520)
    expect(confirmBox.y + confirmBox.height).toBeLessThanOrEqual(520)
    const bodyScrollable = await failDialog
      .getByTestId("monitor-dialog-body")
      .evaluate((el) => getComputedStyle(el).overflowY === "auto" || getComputedStyle(el).overflowY === "scroll")
    expect(bodyScrollable).toBe(true)
    await page.screenshot({
      path: "test-results/p16/p16b-install-fail-min-760x520.png",
      animations: "disabled",
    })

    expect(errors).toEqual([])
  })
})
