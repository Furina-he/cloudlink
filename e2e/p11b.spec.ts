import { expect, test, type Page } from "@playwright/test"
import { fileURLToPath } from "node:url"

import { back, collectConsoleErrors, openServer, toastText } from "./helpers"

const P11_SHOTS = fileURLToPath(new URL("../test-results/p11", import.meta.url))
const p11Shot = (page: Page, name: string) =>
  page.screenshot({ path: `${P11_SHOTS}/${name}.png`, animations: "disabled" })
const pageTitle = (page: Page) => page.locator("main h2#detail-title")

test.describe("P11b 项目与工作区登记", () => {
  test("自动识别完成时保留正在填写的项目名称", async ({ page }) => {
    await page.goto("/?mock=website")
    await page.getByRole("banner").getByRole("button", { name: "添加", exact: true }).click()
    await page.getByRole("button", { name: /^项目/ }).click()
    await page.evaluate(async () => {
      const modulePath = "/src/stores/projects.ts"
      const { useProjectStore } = await import(modulePath)
      const discover = useProjectStore.getState().discover
      useProjectStore.setState({ discover: async (input: unknown) => {
        await new Promise((resolve) => window.addEventListener("finish-scan", resolve, { once: true }))
        return discover(input)
      } })
    })
    await page.getByRole("button", { name: "选择目录…" }).click()
    await expect(page.getByText("识别中…", { exact: true })).toBeVisible()
    await page.getByLabel("项目名称").fill("扫描期间输入的项目名")
    await page.evaluate(() => window.dispatchEvent(new Event("finish-scan")))
    await expect(page.locator("#project-form-candidates")).toBeVisible()
    await expect(page.getByLabel("项目名称")).toHaveValue("扫描期间输入的项目名")
    await p11Shot(page, "p11b-discovery-edit")
  })

  test("空状态可直接添加云平台或项目；仅有项目时仍保留顶栏 + 并可继续添加资源", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await page.goto("/?mock=empty")
    await expect(page.getByRole("heading", { name: "添加第一项资源或项目" })).toBeVisible()
    await expect(page.getByRole("banner").getByRole("button", { name: "添加", exact: true })).toHaveCount(0)

    // 主按钮打开类型选择器，可直接进入云平台向导
    await page.getByRole("button", { name: "添加资源", exact: true }).click()
    const picker = page.getByRole("dialog", { name: "添加资源" })
    await expect(picker).toBeVisible()
    await picker.getByRole("button", { name: /^Cloudflare/ }).click()
    await expect(page.getByRole("heading", { name: "添加 Cloudflare" })).toBeVisible()

    // 返回选择器并直接创建无工作区项目
    await page.getByRole("button", { name: "返回选择类型" }).click()
    await picker.getByRole("button", { name: /^项目/ }).click()
    await expect(page.getByRole("heading", { name: "添加项目" })).toBeVisible()
    await expect(page.getByText("还没有可关联的服务器或云平台")).toBeVisible()
    await page.getByLabel("项目名称").fill("首个纯项目")
    await page.getByLabel(/^说明/).fill("空状态直接创建的项目")
    await page.getByRole("button", { name: "保存项目" }).click()

    // 保存后进入项目详情，返回列表后看到项目组且顶栏 + 已出现
    await expect(page.getByRole("dialog", { name: "添加项目" })).toHaveCount(0)
    await expect(pageTitle(page)).toHaveText("首个纯项目")
    await expect(page.getByText("已关闭", { exact: true })).toBeVisible()
    await back(page)
    await expect(page.locator("#group-projects")).toBeVisible()
    await expect(page.getByRole("button", { name: /项目 首个纯项目/ })).toBeVisible()
    await expect(page.getByText("还没有服务器")).toBeVisible()
    await expect(page.getByText("还没有接入云平台")).toBeVisible()
    await expect(page.getByRole("banner").getByRole("button", { name: "添加", exact: true })).toBeVisible()
    expect(errors).toEqual([])
  })

  test("官网夹具：区分源码、cloudlink-web Worker、域名与安装包来源，不改动资源授权，路径不进 Skill", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await page.goto("/?mock=website")
    await expect(page.locator('[data-grid-cell][data-handle="cloudflare"]')).toBeVisible()

    // 打开 + → 项目，使用 website 目录触发按需识别
    await page.getByRole("banner").getByRole("button", { name: "添加", exact: true }).click()
    await page.getByRole("button", { name: /^项目/ }).click()
    await expect(page.getByRole("heading", { name: "添加项目" })).toBeVisible()

    await page.getByRole("button", { name: "选择目录…" }).click()
    const candSection = page.locator('section[aria-labelledby="project-form-candidates"]')
    await expect(candSection).toBeVisible()

    // 自动填建议名称，4 项候选准确区分且不包含未授权的 staging-web
    await expect(page.getByLabel("项目名称")).toHaveValue("cloudlink-website")
    await expect(candSection).toContainText("Furina-he/cloudlink (website/)")
    await expect(candSection).toContainText("源码仓库")
    await expect(candSection).toContainText("cloudlink-web")
    await expect(candSection).toContainText("部署目标")
    await expect(candSection).toContainText("cloudlink.blessc.com")
    await expect(candSection).toContainText("域名")
    await expect(candSection).toContainText("安装包来源")
    await expect(candSection).not.toContainText("staging-web")

    // 改名、调整一条候选备注、确认源码/部署/域名、忽略安装包来源
    await page.getByLabel("项目名称").fill("CloudLink 官网")
    await candSection.getByRole("button", { name: "调整" }).first().click()
    await candSection.getByLabel("备注").fill("官网静态页与 Worker 源码")
    await candSection.getByRole("button", { name: "保存", exact: true }).click()

    const candRows = candSection.locator("> div > div")
    await candRows.filter({ hasText: "Furina-he/cloudlink (website/)" }).getByRole("button", { name: "确认关联" }).click()
    await candRows.filter({ hasText: "cloudlink-web" }).getByRole("button", { name: "确认关联" }).click()
    await candRows.filter({ hasText: "cloudlink.blessc.com" }).getByRole("button", { name: "确认关联" }).click()
    await candRows.filter({ hasText: "安装包来源" }).getByRole("button", { name: "忽略" }).click()

    await page.getByRole("button", { name: "保存项目" }).click()
    await expect(page.getByRole("dialog", { name: "添加项目" })).toHaveCount(0)
    await expect(pageTitle(page)).toHaveText("CloudLink 官网")
    await expect(page.getByText("工作区路径与源码不会写入本机 Skill")).toBeVisible()
    await expect(page.getByText("远程访问").first()).toBeVisible()
    await expect(page.getByText("已关闭", { exact: true })).toBeVisible()

    // 点关联项跳到 Cloudflare 详情：能看到「所属项目」，且 Cloudflare 原有档位（确认变更）不变
    await page.getByRole("button", { name: "cloudlink-web" }).click()
    await expect(pageTitle(page)).toHaveText("Cloudflare")
    await expect(page.getByRole("heading", { name: /^所属项目/ })).toBeVisible()
    await expect(page.getByRole("button", { name: /CloudLink 官网/ })).toBeVisible()
    await expect(page.getByRole("button", { name: "确认变更" })).toHaveAttribute("aria-pressed", "true")

    // 打开 Skill 预览：包含已确认项目关联，绝不包含本机工作区路径
    await back(page)
    await page.keyboard.press("Control+\\")
    const preview = page.getByRole("dialog", { name: "预览 Skill" })
    await expect(preview).toBeVisible()
    await preview.getByRole("button", { name: "源码" }).click()
    await expect(preview).toContainText("## Projects")
    await expect(preview).toContainText("cloudlink-web")
    await expect(preview).toContainText("cloudlink.blessc.com")
    await expect(preview).not.toContainText("D:\\desk\\Desktop\\cloudlink\\website")
    expect(errors).toEqual([])
  })

  test("多项目共享服务器、同名项目、多工作区路径变化核实、解除关联与删除项目", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await page.goto("/?mock=projects")
    await expect(page.locator("#group-projects")).toBeVisible()
    await expect(page.getByRole("button", { name: /项目 CloudLink 官网/ })).toBeVisible()
    await expect(page.getByRole("button", { name: /项目 主站 API/ })).toBeVisible()

    // 导航「资源」角标只统计资源数（6），不把项目重复计入
    await expect(page.getByRole("navigation", { name: "主导航" }).getByRole("button", { name: /^资源/ })).toContainText("6")

    // 确认「主站 API」里来自现有 DNS 关系的候选
    await page.getByRole("button", { name: /项目 主站 API/ }).click()
    await expect(pageTitle(page)).toHaveText("主站 API")
    const candGroup = page.locator('section[aria-labelledby="project-candidates"]')
    await expect(candGroup).toContainText("example.com")
    await candGroup.getByRole("button", { name: "确认关联" }).click()
    await expect(toastText(page, "已确认关联")).toBeVisible()
    await expect(candGroup).toHaveCount(0)

    // 返回列表，新建同名「主站 API」项目，登记 2 个目录（含 1 个已移动路径）并共享「香港边缘节点」
    await back(page)
    await page.getByRole("banner").getByRole("button", { name: "添加", exact: true }).click()
    await page.getByRole("button", { name: /^项目/ }).click()
    await page.getByLabel("项目名称").fill("主站 API")
    await page.getByLabel(/^说明/).fill("同名并行环境")

    const wsInput = page.getByPlaceholder("输入或选择本机项目目录")
    await wsInput.fill("D:\\work\\api-core")
    await page.getByRole("button", { name: "登记并识别" }).click()
    await wsInput.fill("D:\\work\\api-worker-moved")
    await page.getByRole("button", { name: "登记并识别" }).click()
    await expect(page.getByText("目录实际位置已变化，请重新核实")).toBeVisible()

    // 手动关联同一台「香港边缘节点」
    await page.getByRole("combobox", { name: "选择资源" }).click()
    await page.getByRole("option", { name: "香港边缘节点" }).click()
    await page.getByRole("button", { name: "添加关联" }).click()
    await page.getByRole("button", { name: "保存项目" }).click()
    await expect(page.getByRole("dialog", { name: "添加项目" })).toHaveCount(0)

    await expect(pageTitle(page)).toHaveText("主站 API")
    await expect(page.getByText("目录实际位置已变化，请重新核实")).toBeVisible()

    // 解除关联后重新核实
    await page.getByRole("button", { name: "重新核实" }).first().click()
    await expect(toastText(page, /核实/)).toBeVisible()

    // 返回列表：两个同名「主站 API」共存；「香港边缘节点」的所属项目同时列出两者
    await back(page)
    await expect(page.getByRole("button", { name: /项目 主站 API/ })).toHaveCount(2)
    await openServer(page, "hk-edge", "香港边缘节点")
    const backlinks = page.locator('section[aria-labelledby="detail-projects"]')
    await expect(backlinks.getByRole("button", { name: /主站 API/ })).toHaveCount(2)

    // 从服务器跳回第二个「主站 API」，解除一个关联再删除该项目：原有「主站 API」与服务器都不受影响
    await backlinks.getByRole("button", { name: /主站 API/ }).last().click()
    await expect(pageTitle(page)).toHaveText("主站 API")
    await page.getByRole("button", { name: "解除关联" }).first().click()
    await page.getByRole("alertdialog").getByRole("button", { name: "解除关联" }).click()
    await expect(toastText(page, "已解除关联")).toBeVisible()

    await page.locator("[data-detail-more]").click()
    await page.getByRole("menuitem", { name: "删除项目" }).click()
    await page.getByRole("alertdialog").getByRole("button", { name: "删除项目" }).click()
    await expect(toastText(page, "已删除项目 主站 API")).toBeVisible()

    // 另一个「主站 API」与「香港边缘节点」完好无损
    await expect(page.getByRole("button", { name: /项目 主站 API/ })).toHaveCount(1)
    await expect(page.locator('[data-grid-cell][data-handle="hk-edge"]')).toBeVisible()
    expect(errors).toEqual([])
  })
})

const MATRIX = [
  { nav: "top", scheme: "light", width: 1000, height: 680 },
  { nav: "top", scheme: "dark", width: 1000, height: 680 },
  { nav: "side", scheme: "light", width: 1000, height: 680 },
  { nav: "side", scheme: "dark", width: 760, height: 520 },
] as const

test.describe("P11b 视觉验收截图", () => {
  for (const { nav, scheme, width, height } of MATRIX) {
    test(`截图：${nav}-${scheme}-${width}x${height}`, async ({ page }) => {
      const errors = collectConsoleErrors(page)
      await page.emulateMedia({ colorScheme: scheme })
      await page.addInitScript((n) => localStorage.setItem("cloudlink-nav-position", n), nav)
      await page.setViewportSize({ width, height })

      const tag = `${nav}-${scheme}-${width}`

      // 1. 列表页（含项目分组）
      await page.goto("/?mock=projects")
      await expect(page.getByRole("button", { name: /项目 CloudLink 官网/ })).toBeVisible()
      const overflowList = await page.evaluate(() => document.documentElement.scrollWidth > document.documentElement.clientWidth)
      expect(overflowList).toBe(false)
      await p11Shot(page, `p11b-list-${tag}`)

      // 2. 项目详情页
      await page.getByRole("button", { name: /项目 CloudLink 官网/ }).click()
      await expect(pageTitle(page)).toHaveText("CloudLink 官网")
      const overflowDetail = await page.evaluate(() => document.documentElement.scrollWidth > document.documentElement.clientWidth)
      expect(overflowDetail).toBe(false)
      await p11Shot(page, `p11b-detail-${tag}`)

      // 3. 资源详情反向所属项目 + 新建项目弹窗（1000 浅色/深色）
      if (width === 1000 && nav === "top") {
        await page.getByRole("button", { name: "cloudlink-web" }).click()
        await expect(pageTitle(page)).toHaveText("Cloudflare")
        await expect(page.getByRole("heading", { name: /^所属项目/ })).toBeVisible()
        await p11Shot(page, `p11b-asset-backlink-${tag}`)

        await page.goto("/?mock=empty")
        await expect(page.getByRole("heading", { name: "添加第一项资源或项目" })).toBeVisible()
        await p11Shot(page, `p11b-empty-${tag}`)

        await page.goto("/?mock=website")
        await expect(page.locator('[data-grid-cell][data-handle="cloudflare"]')).toBeVisible()
        await page.getByRole("banner").getByRole("button", { name: "添加", exact: true }).click()
        await page.getByRole("button", { name: /^项目/ }).click()
        await page.getByRole("button", { name: "选择目录…" }).click()
        await expect(page.getByText("cloudlink-web", { exact: true })).toBeVisible()
        await p11Shot(page, `p11b-new-dialog-${tag}`)
      }

      expect(errors).toEqual([])
    })
  }
})
