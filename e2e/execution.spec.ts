import { expect, test, type Page } from "@playwright/test"
import { collectConsoleErrors, ready, shot } from "./helpers"

async function activity(page: Page, state: string) {
  await ready(page, `?execution=${state}`)
  await page.keyboard.press("Control+3")
  await expect(page.getByRole("heading", { name: "操作记录" })).toBeVisible()
  await expect(page.getByRole("button", { name: "允许一次" })).toHaveCount(0)
  await expect(page.locator("[id^=execution-req_]")).toHaveCount(0)
  return page.getByRole("listitem").filter({ hasText: "docker compose down -v" }).first()
}

for (const [state, label] of [
  ["waiting", "旧请求已失效，未执行"],
  ["approved", "旧许可已失效，未执行"],
  ["dispatching", "旧请求，结果未知"],
  ["running", "旧请求，结果未知"],
  ["unknown", "结果未知，请勿重复执行"],
  ["succeeded", "执行成功"],
  ["failed", "执行失败"],
  ["denied", "已拦截 · 入口不符"],
]) {
  test(`P11a 操作记录保留来源与结果 ${state}`, async ({ page }) => {
    const row = await activity(page, state)
    await expect(row).toContainText(label)
    await expect(row).toContainText("Codex（自报） · CloudLink 执行入口")
    await expect(page.getByRole("heading", { name: "共享记忆" })).toBeVisible()
    await expect(page.getByRole("list", { name: "待核对的旧笔记" })).toBeVisible()
  })
}

for (const nav of ["top", "side"]) {
  for (const scheme of ["light", "dark"] as const) {
    for (const [width, height] of [[1000, 680], [760, 520]]) {
      test(`P11a 暂停说明与键盘 ${nav} ${scheme} ${width}`, async ({ page }) => {
        const errors = collectConsoleErrors(page)
        await page.addInitScript((pos) => localStorage.setItem("cloudlink-nav-position", pos), nav)
        await page.emulateMedia({ colorScheme: scheme })
        await page.setViewportSize({ width, height })
        const row = await activity(page, "paused")
        await expect(row).toContainText("已暂停 · 未核实许可")
        await row.getByRole("button", { name: "复制命令" }).focus()
        await page.keyboard.press("Tab")
        await expect(row.locator('[tabindex="0"]').filter({ hasText: "已暂停" })).toBeFocused()
        await expect(page.locator("[data-slot=tooltip-content]")).toContainText("无法核实这次操作的单次许可")
        await page.keyboard.press("Escape")
        await expect(page.locator("[data-slot=tooltip-content]")).toHaveCount(0)
        await expect.poll(() => row.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true)
        if (process.env.CLOUDLINK_P11_SHOTS) await shot(page, `activity-${nav}-${scheme}-${width}`)
        expect(errors).toEqual([])
      })
    }
  }
}
