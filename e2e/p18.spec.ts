import { mkdirSync } from "node:fs"
import { fileURLToPath } from "node:url"
import { expect, test, type Page } from "@playwright/test"

import { back, collectConsoleErrors, editResource, inspector, openServer, ready, row, setSshAlias, toastText } from "./helpers"

const P18_SHOTS = fileURLToPath(new URL("../../test-results/p18", import.meta.url))
mkdirSync(P18_SHOTS, { recursive: true })

async function p18Shot(page: Page, name: string) {
  await page.mouse.move(0, 0)
  await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur())
  await page.screenshot({ path: `${P18_SHOTS}/${name}.png`, animations: "disabled" })
}

async function setTheme(page: Page, dark: boolean) {
  await page.evaluate((isDark) => {
    document.documentElement.classList.toggle("dark", isDark)
  }, dark)
}

async function stubClipboard(page: Page) {
  await page.evaluate(() => {
    const state = { text: "", writes: [] as string[] }
    ;(window as unknown as { __p18Clip: typeof state }).__p18Clip = state
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: {
        writeText: async (text: string) => {
          state.text = text
          state.writes.push(text)
        },
        readText: async () => state.text,
      },
    })
  })
}

test.describe("P18 服务器连接凭据保留、密钥直达与编辑连接界面精修", () => {
  test("新建密码服务器自动转密钥后保留原密码，详情连接信息默认折叠、全环境私钥直达与脱敏查阅/静默复制", async ({
    page,
  }) => {
    const errors = collectConsoleErrors(page)
    await page.setViewportSize({ width: 1000, height: 680 })
    await ready(page)
    await stubClipboard(page)

    // 1. 新建密码服务器：精简短句提示，连接并启用后自动转免密密钥且保留原密码
    await page.keyboard.press("Control+n")
    await page.getByRole("button", { name: /^SSH 服务器/ }).click()
    const form = page.getByRole("region", { name: /^(添加 SSH 服务器|连接 )/ })
    await expect(form.getByText("自动配免密密钥，原密码留在系统凭据库供查看。")).toBeVisible()
    await form.getByLabel("地址").fill("198.51.100.38")
    await form.getByLabel("用户").fill("root")
    await form.getByLabel(/^名称/).fill("新加坡应用机")
    await setSshAlias(form, "sg-app")
    await form.getByLabel(/^密码/).fill("Sg#2026!VaultPass")
    await form.getByRole("button", { name: /^(连接并启用|重新连接)/ }).click()
    await form.getByRole("button", { name: "指纹一致，继续" }).click()
    await form.getByRole("button", { name: "加入", exact: true }).click()
    await expect(row(page, "sg-app")).toBeVisible({ timeout: 10_000 })

    // 2. 进入详情：「连接信息」默认收在「服务器」分组卡内，摘要只显示 SSH 别名，不裸露 IP
    await openServer(page, "sg-app", "新加坡应用机")
    const panel = inspector(page)
    const serverCard = panel.locator("section").filter({ has: page.locator("#detail-server") })
    const connFold = serverCard.getByTestId("fold-connection")
    await expect(connFold).toHaveAttribute("aria-expanded", "false")
    await expect(connFold).toContainText("sg-app")
    await expect(connFold).not.toContainText("198.51.100.38")
    await expect(serverCard.getByTestId("secret-password-row")).toHaveCount(0)

    // 3. 展开「连接信息」：显示来源标注、Windows 与 WSL 私钥路径、脱敏密码行与底部操作行
    await connFold.click()
    await expect(connFold).toHaveAttribute("aria-expanded", "true")
    await expect(serverCard.getByTestId("connection-auth-label")).toHaveText("私钥 · CloudLink 生成")
    await expect(serverCard.getByTestId("connection-key-path-windows")).toContainText("C:\\Users\\me\\.ssh\\cloudlink_sg-app")
    await expect(serverCard.getByTestId("connection-key-path-wsl:Ubuntu-24.04")).toContainText("/home/me/.ssh/cloudlink_sg-app")
    await expect(serverCard.getByTestId("reveal-key-path-windows")).toBeVisible()
    await expect(serverCard.getByTestId("reveal-key-path-wsl:Ubuntu-24.04")).toBeVisible()

    // 复制独立 SSH 命令
    await serverCard.getByTestId("connection-copy-ssh-btn").click()
    await expect(toastText(page, "已复制 SSH 命令")).toBeVisible()
    expect(await page.evaluate(() => (window as unknown as { __p18Clip: { text: string } }).__p18Clip.text)).toBe(
      'ssh -i "C:\\Users\\me\\.ssh\\cloudlink_sg-app" root@198.51.100.38'
    )

    // 4. 脱敏密码行：默认 ••••••••，不泄露明文；静默复制不印明文且不展开明文
    const pwValue = serverCard.getByTestId("secret-password-value")
    await expect(pwValue).toHaveText("••••••••")
    await serverCard.getByTestId("secret-password-copy").click()
    const copiedToast = toastText(page, "已复制密码")
    await expect(copiedToast).toBeVisible()
    await expect(copiedToast).not.toContainText("Sg#2026!VaultPass")
    await expect(pwValue).toHaveText("••••••••")
    expect(await page.evaluate(() => (window as unknown as { __p18Clip: { text: string } }).__p18Clip.text)).toBe(
      "Sg#2026!VaultPass"
    )

    // 5. 直点眼睛临时显露、可手动隐藏；再次显露后收起折叠行即刻清空；切页返回默认收起且掩码
    const toggleBtn = serverCard.getByTestId("secret-password-toggle")
    await toggleBtn.click()
    await expect(pwValue).toHaveText("Sg#2026!VaultPass")
    await toggleBtn.click()
    await expect(pwValue).toHaveText("••••••••")

    await toggleBtn.click()
    await expect(pwValue).toHaveText("Sg#2026!VaultPass")
    // 收起再展开：收起时立即清空明文
    await connFold.click()
    await expect(connFold).toHaveAttribute("aria-expanded", "false")
    await connFold.click()
    await expect(serverCard.getByTestId("secret-password-value")).toHaveText("••••••••")

    // 离页再返回：恢复默认折叠且未泄漏明文
    await serverCard.getByTestId("secret-password-toggle").click()
    await expect(serverCard.getByTestId("secret-password-value")).toHaveText("Sg#2026!VaultPass")
    await back(page)
    await openServer(page, "sg-app", "新加坡应用机")
    await expect(inspector(page).getByTestId("fold-connection")).toHaveAttribute("aria-expanded", "false")

    expect(errors).toEqual([])
  })

  test("脱敏密码 15 秒自动隐藏且剪贴板 30 秒自动尝试清空", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await page.clock.install()
    await ready(page, "?mock=p18")
    await stubClipboard(page)

    await openServer(page, "hk-edge", "香港边缘节点")
    const panel = inspector(page)
    await panel.getByTestId("fold-connection").click()
    await expect(panel.getByTestId("secret-password-value")).toHaveText("••••••••")

    // 眼睛按需显露 -> 14 秒仍可见 -> 15 秒自动隐藏
    await panel.getByTestId("secret-password-toggle").click()
    await expect(panel.getByTestId("secret-password-value")).toHaveText("Hk#2026!DemoPass")
    await page.clock.runFor(14_000)
    await expect(panel.getByTestId("secret-password-value")).toHaveText("Hk#2026!DemoPass")
    await page.clock.runFor(1_500)
    await expect(panel.getByTestId("secret-password-value")).toHaveText("••••••••")

    // 静默复制 -> 30 秒后自动清空剪贴板
    await panel.getByTestId("secret-password-copy").click()
    await expect(toastText(page, "已复制密码")).toBeVisible()
    expect(await page.evaluate(() => (window as unknown as { __p18Clip: { text: string } }).__p18Clip.text)).toBe(
      "Hk#2026!DemoPass"
    )
    await page.clock.runFor(30_500)
    expect(await page.evaluate(() => (window as unknown as { __p18Clip: { text: string } }).__p18Clip.text)).toBe("")

    expect(errors).toEqual([])
  })

  test("编辑连接弹窗：无多余技术别名、原地测试条、安静密码提示、私钥态清除保留密码与右对齐导出开关", async ({
    page,
  }) => {
    const errors = collectConsoleErrors(page)
    await page.setViewportSize({ width: 1000, height: 680 })
    await ready(page, "?mock=p18")

    // 1. 私钥态（含保留原密码）打开编辑连接
    await openServer(page, "hk-edge", "香港边缘节点")
    const panel = inspector(page)
    await panel.getByTestId("fold-connection").click()
    await panel.getByTestId("connection-edit-btn").click()
    const dialog = page.getByRole("dialog", { name: "编辑连接", exact: true })
    await expect(dialog).toBeVisible()

    // 头部副行只显示资源名称，不挂出 hk-edge 技术别名
    const headerSub = dialog.locator("#editor-resource")
    await expect(headerSub).toHaveText("香港边缘节点")
    await expect(headerSub).not.toContainText("hk-edge")

    // 底栏干净：左短提示 + 右取消/保存连接，没有「测试连接」按钮
    const footer = dialog.locator("[data-editor-footer]")
    await expect(footer).toContainText("修改后需重新测试")
    await expect(footer.getByRole("button", { name: "测试连接" })).toHaveCount(0)
    await expect(footer.getByRole("button", { name: "取消", exact: true })).toBeVisible()
    await expect(footer.getByRole("button", { name: "保存连接", exact: true })).toBeDisabled()

    // 原地测试条位于表单主体，可触发测试连接并就地展示结果
    const testBar = dialog.getByTestId("connection-test-bar")
    await expect(testBar).toBeVisible()
    await expect(testBar).toContainText("保存前可先测试当前连接")
    await testBar.getByRole("button", { name: "测试连接", exact: true }).click()
    await expect(testBar).toContainText("已连接", { timeout: 5_000 })

    // 展开「高级」：导出开关为右对齐标准 PrefRow（开关位于标签右侧）
    await dialog.getByRole("button", { name: /^高级/ }).click()
    for (const label of ["导出连接地址", "导出监听端口", "导出镜像版本"]) {
      const sw = dialog.getByRole("switch", { name: label })
      const lbl = dialog.locator("label", { hasText: label }).first()
      await expect(sw).toBeVisible()
      const [swBox, lblBox] = await Promise.all([sw.boundingBox(), lbl.boundingBox()])
      expect(swBox).not.toBeNull()
      expect(lblBox).not.toBeNull()
      expect(swBox!.x).toBeGreaterThan(lblBox!.x + lblBox!.width)
    }

    // 私钥态下按需显示「保留的原密码」一行，点清除后即刻移除且不使详情再显示密码行
    const retainedRow = dialog.getByTestId("retained-password-row")
    await expect(retainedRow).toBeVisible()
    await expect(retainedRow).toContainText("保留的原密码")
    await expect(retainedRow).toContainText("••••••••")
    await dialog.getByTestId("clear-retained-password-btn").click()
    await expect(toastText(page, "已清除保存的密码")).toBeVisible()
    await expect(retainedRow).toHaveCount(0)

    await dialog.getByRole("button", { name: "取消", exact: true }).click()
    await expect(dialog).toHaveCount(0)
    await expect(panel.getByTestId("secret-password-row")).toHaveCount(0)

    // 2. 密码态（dev-box）：密码提示使用安静 card-2 ListNote，不出现厚重 Alert
    await back(page)
    await openServer(page, "dev-box", "开发机")
    const pwDialog = await editResource(page, "编辑连接")
    await expect(pwDialog.locator("#editor-resource")).toHaveText("开发机")
    await expect(pwDialog.locator("#editor-resource")).not.toContainText("dev-box")
    await expect(pwDialog.getByText("仅密码认证时 Agent 无法直接连接，测试通过后可一键转免密密钥。")).toBeVisible()
    await expect(pwDialog.locator('[data-slot="alert"]')).toHaveCount(0)
    await pwDialog.getByRole("button", { name: "取消", exact: true }).click()

    expect(errors).toEqual([])
  })

  test("P18 视觉截图矩阵（1000×680 与 760×520、浅/深色、顶栏/侧栏：详情连接信息与编辑连接弹窗）", async ({ page }) => {
    const errors = collectConsoleErrors(page)

    const matrix: { width: number; height: number; nav: "top" | "side"; dark: boolean; tag: string }[] = [
      { width: 1000, height: 680, nav: "top", dark: false, tag: "1000-top-light" },
      { width: 1000, height: 680, nav: "top", dark: true, tag: "1000-top-dark" },
      { width: 1000, height: 680, nav: "side", dark: false, tag: "1000-side-light" },
      { width: 1000, height: 680, nav: "side", dark: true, tag: "1000-side-dark" },
      { width: 760, height: 520, nav: "top", dark: false, tag: "760-top-light" },
      { width: 760, height: 520, nav: "side", dark: true, tag: "760-side-dark" },
    ]

    for (const cfg of matrix) {
      await page.setViewportSize({ width: cfg.width, height: cfg.height })
      await page.addInitScript((nav) => {
        localStorage.setItem("cloudlink-nav-position", nav)
      }, cfg.nav)
      await ready(page, "?mock=p18")
      await setTheme(page, cfg.dark)

      await openServer(page, "hk-edge", "香港边缘节点")
      const panel = inspector(page)
      const connFold = panel.getByTestId("fold-connection")
      await connFold.click()
      await expect(panel.getByTestId("secret-password-value")).toHaveText("••••••••")
      await page.waitForTimeout(350)
      await panel.getByTestId("connection-edit-btn").scrollIntoViewIfNeeded()
      await p18Shot(page, `detail-connection-${cfg.tag}`)

      if (cfg.tag === "1000-top-light") {
        await panel.getByTestId("secret-password-toggle").click()
        await expect(panel.getByTestId("secret-password-value")).toHaveText("Hk#2026!DemoPass")
        await p18Shot(page, "detail-connection-revealed-1000-top-light")
        await panel.getByTestId("secret-password-toggle").click()
      }

      await panel.getByTestId("connection-edit-btn").click()
      const dialog = page.getByRole("dialog", { name: "编辑连接", exact: true })
      await expect(dialog).toBeVisible()
      await p18Shot(page, `edit-connection-key-${cfg.tag}`)

      const scrollDialog = async (toBottom: boolean) => {
        await dialog.locator('[data-slot="scroll-area-viewport"]').evaluate((el, bottom) => {
          el.scrollTop = bottom ? el.scrollHeight : 0
        }, toBottom)
      }

      if (cfg.tag === "1000-top-light" || cfg.tag === "1000-side-dark") {
        await dialog.getByRole("button", { name: /^高级/ }).click()
        await expect(dialog.getByRole("switch", { name: "导出镜像版本" })).toBeVisible()
        await page.waitForTimeout(350)
        await scrollDialog(true)
        await p18Shot(page, `edit-connection-advanced-${cfg.tag}`)
        await dialog.getByRole("button", { name: /^高级/ }).click()
        await page.waitForTimeout(300)
        await scrollDialog(false)
      }

      if (cfg.tag === "1000-top-light" || cfg.tag === "760-side-dark") {
        await dialog.getByRole("button", { name: "密码", exact: true }).click()
        await expect(dialog.getByText("仅密码认证时 Agent 无法直接连接，测试通过后可一键转免密密钥。")).toBeVisible()
        await scrollDialog(false)
        await p18Shot(page, `edit-connection-password-${cfg.tag}`)
        await dialog.getByRole("button", { name: "取消", exact: true }).click()
        await dialog.getByRole("button", { name: "放弃修改", exact: true }).click()
      } else {
        await dialog.getByRole("button", { name: "取消", exact: true }).click()
      }
      await expect(dialog).toHaveCount(0)
    }

    expect(errors).toEqual([])
  })
})
