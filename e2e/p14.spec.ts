import { expect, test, type Page } from "@playwright/test"
import { fileURLToPath } from "node:url"

import { collectConsoleErrors, openServer, ready, toastText } from "./helpers"

test.use({ viewport: { width: 1000, height: 680 } })

const P14_SHOTS = fileURLToPath(new URL("../test-results/p14/app", import.meta.url))
const p14Shot = async (page: Page, name: string) => {
  await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur())
  await page.screenshot({ path: `${P14_SHOTS}/${name}.png`, animations: "disabled" })
}

async function openMemoryNav(page: Page) {
  await page.getByRole("navigation", { name: "主导航" }).getByRole("button", { name: "记忆", exact: true }).click()
}

test.describe("P14c 全画布记忆图谱与独立知识详情", () => {
  test("全画布首屏、单搜索框约束、平移、缩放、适配全图与孤立节点（浅色顶栏 1000×680）", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await ready(page, "?mock=p14")
    await openMemoryNav(page)

    const stage = page.locator('[data-mg-stage="true"]')
    await expect(stage).toBeVisible()
    // 记忆图谱下顶栏隐藏全局资源搜索，整屏仅保留画布右上一个搜索框
    await expect(page.getByRole("banner").getByRole("button", { name: "搜索资源" })).toHaveCount(0)
    await expect(stage.locator('[data-mg-search="true"]')).toBeVisible()

    // 项目、资源、知识及孤立节点全部可见
    await expect(stage.locator('[data-mg-node="project:prj_website"]')).toBeVisible()
    await expect(stage.locator('[data-mg-node="asset:ast_cloudflare"]')).toBeVisible()
    await expect(stage.locator('[data-mg-node="memory:mem_prj_release"]')).toBeVisible()
    await expect(stage.locator('[data-mg-node="memory:mem_orphan_note"]')).toBeVisible()
    await p14Shot(page, "p14c-graph-light-top-1000")

    // Ctrl+F 与 `/` 聚焦画布搜索框，键盘可检索并清除无匹配
    await page.keyboard.press("Control+f")
    const search = stage.locator('[data-mg-search="true"]')
    await expect(search).toBeFocused()
    await search.fill("不存在的关键字")
    await expect(stage.getByText("没有匹配的节点")).toBeVisible()
    await stage.getByRole("button", { name: "清除搜索" }).last().click()
    await expect(search).toHaveValue("")

    // 平移与缩放按钮
    const viewport = stage.locator('[data-mg-viewport="true"]')
    const beforeTx = Number(await viewport.getAttribute("data-tx"))
    const beforeScale = Number(await viewport.getAttribute("data-scale"))
    await stage.getByRole("button", { name: "放大" }).click()
    const afterZoomIn = Number(await viewport.getAttribute("data-scale"))
    expect(afterZoomIn).toBeGreaterThan(beforeScale)

    // 拖动空白区域平移
    const box = (await stage.boundingBox())!
    await page.mouse.move(box.x + box.width * 0.5, box.y + 42)
    await page.mouse.down()
    await page.mouse.move(box.x + box.width * 0.5 + 80, box.y + 82)
    await page.mouse.up()
    const afterPanTx = Number(await viewport.getAttribute("data-tx"))
    expect(afterPanTx).not.toBe(beforeTx)

    // 适配全图
    await stage.getByRole("button", { name: "适配全图" }).click()
    const fittedScale = Number(await viewport.getAttribute("data-scale"))
    expect(fittedScale).toBeGreaterThanOrEqual(0.74)
    expect(errors).toEqual([])
  })

  test("单击或回车进入独立知识详情、连续多跳关联访问后返回，完整还原原视野、搜索与焦点", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await ready(page, "?mock=p14")
    await openMemoryNav(page)

    const stage = page.locator('[data-mg-stage="true"]')
    await expect(stage.locator('[data-mg-node="memory:mem_prj_release"]')).toBeVisible()

    // 先调整缩放、平移并输入搜索关键词
    await stage.getByRole("button", { name: "放大" }).click()
    const search = stage.locator('[data-mg-search="true"]')
    await search.fill("安装包直链")
    await expect(stage.locator('[data-mg-pick="memory:mem_prj_release"]')).toBeVisible()

    const viewport = stage.locator('[data-mg-viewport="true"]')
    const savedTx = await viewport.getAttribute("data-tx")
    const savedTy = await viewport.getAttribute("data-ty")
    const savedScale = await viewport.getAttribute("data-scale")

    // 通过键盘回车从搜索结果进入知识详情
    await page.keyboard.press("Enter")
    await expect(page.locator("h2#detail-title")).toHaveText("安装包直链依赖 GitHub Release 命名")
    await expect(page.locator('[data-memory-traverse="project:prj_website"]')).toBeVisible()
    await expect(page.getByRole("heading", { name: "修订历史" })).toBeVisible()
    await p14Shot(page, "p14c-knowledge-detail-light-top-1000")

    // 移除一条显式知识关联，确认不破坏项目绑定
    const ghLinkRow = page.locator('[data-memory-link-row="asset:ast_github"]').first()
    await ghLinkRow.getByRole("button", { name: "移除关联" }).click()
    await expect(toastText(page, "已移除知识关联")).toBeVisible()

    // 连续多跳：知识详情 → 关联项目详情 → 关联资源详情
    await page.locator('[data-memory-traverse="project:prj_website"]').click()
    await expect(page.locator("h2#detail-title")).toHaveText("CloudLink 官网")
    // 项目绑定中的 GitHub 链接仍然完整保留
    await expect(page.getByText("Furina-he/cloudlink", { exact: false }).first()).toBeVisible()
    await page.getByRole("button", { name: /cloudlink-web/ }).click()
    await expect(page.locator("h2#detail-title")).toHaveText("Cloudflare")

    // 按 Esc 返回图谱：一次性回到图谱并完整还原平移、缩放、搜索条件和焦点
    await page.keyboard.press("Escape")
    await expect(stage).toBeVisible()
    await expect(viewport).toHaveAttribute("data-tx", savedTx!)
    await expect(viewport).toHaveAttribute("data-ty", savedTy!)
    await expect(viewport).toHaveAttribute("data-scale", savedScale!)
    await expect(stage.locator('[data-mg-search="true"]')).toHaveValue("安装包直链")
    await expect(stage.locator('[data-mg-node="memory:mem_prj_release"]')).toBeFocused()
    expect(errors).toEqual([])
  })

  test("从项目详情与资源详情进入局部图谱，再回到全图；并验证动态页记忆更新直达详情", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await ready(page, "?mock=p14")

    // 从项目详情进入局部图谱
    await page.getByRole("button", { name: /CloudLink 官网/ }).click()
    await expect(page.locator("h2#detail-title")).toHaveText("CloudLink 官网")
    await page.locator("section:has(#project-memory)").getByRole("button", { name: "局部图谱" }).click()
    const stage = page.locator('[data-mg-stage="true"]')
    await expect(stage.getByText("局部：CloudLink 官网")).toBeVisible()
    await expect(stage.locator('[data-mg-node="project:prj_website"]')).toBeVisible()
    // 孤立节点不在项目局部 1-hop 子图内
    await expect(stage.locator('[data-mg-node="memory:mem_orphan_note"]')).toHaveCount(0)
    const transform = () => stage.locator("[data-mg-viewport]").evaluate((el) =>
      ["data-scale", "data-tx", "data-ty"].map((key) => el.getAttribute(key))
    )
    const local = await transform()
    await stage.getByRole("button", { name: "适配全图" }).click()
    expect(await transform()).toEqual(local)
    await p14Shot(page, "p14c-local-graph-light-top-1000")

    // 回到全图
    await stage.getByRole("button", { name: "回到全图" }).click()
    await expect(stage.locator('[data-mg-node="memory:mem_orphan_note"]')).toBeVisible()

    const full = await transform()
    expect(full).not.toEqual(local)
    await stage.getByRole("button", { name: "适配全图" }).click()
    expect(await transform()).toEqual(full)

    // 从资源详情进入局部图谱
    await page.keyboard.press("Control+1")
    await page.locator("main").getByRole("button", { name: "资源", exact: true }).click()
    await openServer(page, "hk-edge")
    await page.getByTestId("asset-local-graph-btn").click()
    await expect(stage.getByText("局部：香港边缘节点")).toBeVisible()
    await expect(stage.locator('[data-mg-node="asset:ast_hk_edge"]')).toBeVisible()

    // 从动态页「记忆更新」直接点击直达知识详情
    await page.keyboard.press("Control+3")
    await expect(page.getByRole("heading", { name: "记忆更新" })).toBeVisible()
    await p14Shot(page, "p14c-activity-updates-light-top-1000")
    await page.locator('[data-activity-memory="mem_worker_cache"]').click()
    await expect(page.locator("h2#detail-title")).toHaveText("Worker 边缘缓存 302 约 5 分钟")
    // 标为已核实
    await page.getByRole("button", { name: "标为已核实" }).click()
    await expect(toastText(page, "已标为已核实")).toBeVisible()
    expect(errors).toEqual([])
  })

  test("密集图缩放聚合与点击聚合簇展开", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await ready(page, "?mock=memory-dense")
    await openMemoryNav(page)

    const stage = page.locator('[data-mg-stage="true"]')
    await expect(stage).toBeVisible()
    await expect(stage.locator('[data-mg-node="project:prj_website"]')).toBeVisible()
    // 连续缩小触发按项目聚合（scale < 0.72，落在约 60% 的清晰聚类比例）
    const zoomOut = stage.getByRole("button", { name: "缩小" })
    for (let i = 0; i < 2; i++) {
      await zoomOut.click()
    }
    await expect(stage).toHaveAttribute("data-clustered", "true")
    const clusterNode = stage.locator('[data-mg-node="project:prj_website"][data-kind="cluster"]')
    await expect(clusterNode).toBeVisible()
    await p14Shot(page, "p14c-dense-cluster-light-top-1000")

    // 点击聚合簇放大展开
    await clusterNode.click()
    await expect(stage).toHaveAttribute("data-clustered", "false")
    await expect(stage.locator('[data-mg-node="project:prj_website"][data-kind="project"]')).toBeVisible()
    expect(errors).toEqual([])
  })

  test("空图谱状态、同名消歧与阅读中节点被删除恢复", async ({ page }) => {
    const errors = collectConsoleErrors(page)

    // 1. 空图谱
    await page.goto("/?mock=memory-empty")
    await expect(page.getByRole("heading", { name: "添加第一项资源或项目" })).toBeVisible()
    await openMemoryNav(page)
    await expect(page.getByRole("heading", { name: "记忆图谱还是空的" })).toBeVisible()
    await p14Shot(page, "p14c-empty-light-top-1000")

    // 2. 同名消歧
    await ready(page, "?mock=memory-dup")
    await openMemoryNav(page)
    const stage = page.locator('[data-mg-stage="true"]')
    const search = stage.locator('[data-mg-search="true"]')
    await search.fill("安装包直链依赖")
    const options = stage.getByRole("option")
    await expect(options).toHaveCount(2)
    // 两条同名知识通过不同项目名 + 短 ID 清晰区分
    await expect(options.nth(0)).toContainText("CloudLink 官网")
    await expect(options.nth(1)).toContainText("主站 API")

    // 3. 阅读中节点被外部删除时平滑恢复回图谱并聚焦最近可见节点
    await options.nth(0).click()
    await expect(page.locator("h2#detail-title")).toHaveText("安装包直链依赖 GitHub Release 命名")
    await page.evaluate(async () => {
      const mod = await import("/src/stores/memory.ts")
      await mod.useMemoryStore.getState().remove("mem_prj_release")
    })
    await expect(stage).toBeVisible()
    await expect(toastText(page, "正在查看的对象已移除或超出当前授权范围，已回到图谱")).toBeVisible()
    // 焦点平滑落在最近可见节点或搜索框，不崩溃
    await expect(stage.locator("[data-mg-node]:focus, [data-mg-search]:focus")).toHaveCount(1)
    expect(errors).toEqual([])
  })

  test("深色侧栏窄窗 760×520、减少动态效果与更新提醒在记忆页可见", async ({ browser }) => {
    const context = await browser.newContext({
      reducedMotion: "reduce",
      colorScheme: "dark",
      viewport: { width: 760, height: 520 },
    })
    const page = await context.newPage()
    const errors = collectConsoleErrors(page)
    await page.addInitScript(() => localStorage.setItem("cloudlink-nav-position", "side"))
    await ready(page, "?mock=p14&update=available")
    await openMemoryNav(page)

    // 更新提醒在记忆页顶栏保持可见
    await expect(page.getByRole("banner").getByRole("button", { name: "有新版本 0.2.0，查看并更新" })).toBeVisible()

    const stage = page.locator('[data-mg-stage="true"]')
    await expect(stage).toBeVisible()
    // 减少动态效果时边与节点不播放过渡
    const edgeTransition = await stage.locator(".mg-edge").first().evaluate((el) => getComputedStyle(el).transitionDuration)
    expect(edgeTransition).toBe("0s")
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth > document.documentElement.clientWidth)
    expect(overflow).toBe(false)
    await p14Shot(page, "p14c-graph-dark-side-760")

    // 进入知识详情确认深色窄窗无水平溢出
    await stage.locator('[data-mg-node="memory:mem_prj_release"]').click()
    await expect(page.locator("h2#detail-title")).toHaveText("安装包直链依赖 GitHub Release 命名")
    await expect(page.locator('[data-memory-traverse="project:prj_website"]')).toBeVisible()
    const detailOverflow = await page.evaluate(() => document.documentElement.scrollWidth > document.documentElement.clientWidth)
    expect(detailOverflow).toBe(false)
    await p14Shot(page, "p14c-detail-dark-side-760")

    expect(errors.filter((e) => !e.includes("reduced-motion-disabled"))).toEqual([])
    await context.close()
  })
})

test("阅读第二篇知识时自动刷新外部修订", async ({ page }) => {
  await ready(page, "?mock=p14")
  await openMemoryNav(page)
  await page.locator('[data-mg-node="memory:mem_prj_release"]').click()
  await expect(page.locator("#detail-title")).toContainText("安装包直链")
  await page.keyboard.press("Escape")
  await page.locator('[data-mg-node="memory:mem_worker_cache"]').click()
  await expect(page.locator("#detail-title")).toContainText("Worker 边缘缓存")
  await page.evaluate(async () => {
    const { useMemoryStore } = await import("/src/stores/memory.ts")
    const { ipc } = await import("/src/lib/ipc.ts")
    const store = useMemoryStore.getState()
    const { entry } = await store.loadDetail("mem_worker_cache")
    await ipc.saveMemoryEntry({ ...entry, title: "Worker 缓存已重新核实", expectedRevision: entry.revision })
    await store.refresh()
  })
  await expect(page.locator("#detail-title")).toHaveText("Worker 缓存已重新核实")
})

test("乱序返回的局部图与刷新均不能覆盖最后选择", async ({ page }) => {
  await ready(page, "?mock=p14")
  const result = await page.evaluate(async () => {
    const { useMemoryStore } = await import("/src/stores/memory.ts")
    const { ipc } = await import("/src/lib/ipc.ts")
    const { loadGraph, refresh } = useMemoryStore.getState()
    const original = ipc.getMemoryGraph
    const first = { kind: "project", id: "prj_website" }
    await loadGraph(first)
    let release!: () => void
    const gate = new Promise<void>((resolve) => { release = resolve })
    ipc.getMemoryGraph = async (kind: string, id: string) => {
      const snapshot = await original(kind, id)
      if (id === first.id) await gate
      return snapshot
    }
    const old = [refresh(), loadGraph(first)]
    await loadGraph({ kind: "asset", id: "ast_hk_edge" })
    release()
    await Promise.all(old)
    const { graphFocus, layoutNodes } = useMemoryStore.getState()
    return { focus: graphFocus?.id, hasAsset: layoutNodes.some((n: { id: string }) => n.id === "ast_hk_edge") }
  })
  expect(result).toEqual({ focus: "ast_hk_edge", hasAsset: true })
})

test("密集图搜索能用键盘打开第十一项", async ({ page }) => {
  await ready(page, "?mock=memory-dense")
  await openMemoryNav(page)
  const search = page.locator("[data-mg-search]")
  await search.fill("mem_")
  const options = page.getByRole("option")
  await expect(options.nth(10)).toBeAttached()
  const count = await options.count()
  await expect(page.getByText(String(count) + " 个匹配节点")).toBeVisible()
  for (let i = 0; i < 10; i++) await search.press("ArrowDown")
  const target = options.nth(10)
  await expect(target).toHaveAttribute("aria-selected", "true")
  await expect(target).toBeInViewport()
  const title = await target.locator(".truncate").first().innerText()
  await p14Shot(page, "p14c-search-dense-1000")
  await search.press("Enter")
  await expect(page.locator("#detail-title")).toHaveText(title)
})

for (const [width, height] of [[1000, 680], [760, 520]]) {
  for (const nav of ["top", "side"]) {
    for (const theme of ["light", "dark"] as const) {
      test(`图谱布局 ${width}×${height} ${nav} ${theme}`, async ({ page }) => {
        await page.setViewportSize({ width, height })
        await page.emulateMedia({ colorScheme: theme })
        await page.addInitScript((position) => localStorage.setItem("cloudlink-nav-position", position), nav)
        await ready(page, "?mock=p14")
        await openMemoryNav(page)
        const stage = page.locator("[data-mg-stage]")
        await expect(page.locator("html")).toHaveClass(new RegExp(theme))
        await expect(stage.locator('[data-mg-node="memory:mem_prj_release"]')).toBeInViewport()
        const box = (await stage.boundingBox())!
        const expectedSideWidth = width < 860 ? 184 : 208
        expect(box.width).toBe(nav === "top" ? width : width - expectedSideWidth)
        expect(box.x + box.width).toBeLessThanOrEqual(width)
        expect(box.y + box.height).toBeLessThanOrEqual(height)
        await p14Shot(page, `p14c-graph-${theme}-${nav}-${width}`)
        await stage.locator("[data-mg-search]").fill("安装包直链")
        await page.keyboard.press("Enter")
        await expect(page.locator("#detail-title")).toContainText("安装包直链")
        await page.keyboard.press("Escape")
        await expect(stage.locator("[data-mg-search]")).toHaveValue("安装包直链")
        await expect(stage.locator('[data-mg-node="memory:mem_prj_release"]')).toBeFocused()
      })
    }
  }
}

test.describe("P16e 可调动态图谱（本机情景、资源聚合、1/2 跳、拖动随动、布局调节与时间回放）", () => {
  test("无项目本机情景资源聚合、孤立资源保留、1/2 跳局部图谱与拖动随动", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await ready(page, "?mock=local")
    await openMemoryNav(page)

    const stage = page.locator('[data-mg-stage="true"]')
    await expect(stage).toBeVisible()
    // 零项目时隐藏图例里的「项目」，保留 5 项资源与 30 条记忆
    await expect(stage.locator('[data-mg-hud="bl"]')).not.toContainText("项目")
    await expect(stage.locator('[data-mg-node="asset:ast_hk_edge"]')).toBeVisible()
    await expect(stage.locator('[data-mg-node="asset:ast_github"]')).toBeVisible()
    await expect(stage.locator('[data-mg-node^="memory:"]')).toHaveCount(30)

    // 等待入场展开自然收敛，确认 rAF 已停止
    await expect(stage).toHaveAttribute("data-motion", "")

    // 1. 缩放至聚合阈值以下：按资源聚合（香港边缘节点 15 篇知识），零记忆的 GitHub 保持独立资源节点
    const zoomOut = stage.getByRole("button", { name: "缩小" })
    for (let i = 0; i < 6; i++) {
      await zoomOut.click()
    }
    await expect(stage).toHaveAttribute("data-clustered", "true")
    const hkCluster = stage.locator('[data-mg-node="asset:ast_hk_edge"][data-kind="cluster"][data-cluster-kind="asset"]')
    await expect(hkCluster).toBeVisible()
    await expect(hkCluster).toContainText("15")
    await expect(stage.locator('[data-mg-node="asset:ast_github"][data-kind="asset"]')).toBeVisible()

    // 点击资源聚合簇放大展开
    await hkCluster.click()
    await expect(stage).toHaveAttribute("data-clustered", "false")
    await expect(stage.locator('[data-mg-node="asset:ast_hk_edge"][data-kind="asset"]')).toBeVisible()

    // 2. 拖动节点超过 4px 带动位置变化但不误打开详情；短按进入详情且 Esc 返回还原视野
    await stage.getByRole("button", { name: "适配全图" }).click()
    const dragTarget = stage.locator('[data-mg-node="asset:ast_dev_box"]')
    const boxBefore = (await dragTarget.boundingBox())!
    await page.mouse.move(boxBefore.x + boxBefore.width / 2, boxBefore.y + boxBefore.height / 2)
    await page.mouse.down()
    await page.mouse.move(boxBefore.x + boxBefore.width / 2 + 75, boxBefore.y + boxBefore.height / 2 + 40, { steps: 6 })
    await page.mouse.up()
    // 拖动不会进入详情页
    await expect(stage).toBeVisible()
    await expect(stage).toHaveAttribute("data-motion", "")
    const boxAfterDrag = (await dragTarget.boundingBox())!
    expect(Math.hypot(boxAfterDrag.x - boxBefore.x, boxAfterDrag.y - boxBefore.y)).toBeGreaterThan(20)

    // 短按同一节点进入资源详情，再按 Esc 返回图谱
    await dragTarget.click()
    await expect(page.locator("h2#detail-title")).toHaveText("开发机")
    await page.keyboard.press("Escape")
    await expect(stage).toBeVisible()
    await expect(dragTarget).toBeFocused()

    // 3. 从新加坡数据库进入局部图谱，验证 1 跳 → 2 跳扩展与回到全图
    await page.locator('[data-mg-node="asset:ast_sg_db"]').click()
    await expect(page.locator("h2#detail-title")).toHaveText("新加坡数据库")
    await page.getByTestId("asset-local-graph-btn").click()
    await expect(stage.getByText("局部：新加坡数据库")).toBeVisible()
    // 1 跳包含 sg-db、其 7 条记忆与跳板机 hk-edge，不含 cloudflare
    await expect(stage.locator('[data-mg-node="asset:ast_hk_edge"]')).toBeVisible()
    await expect(stage.locator('[data-mg-node="asset:ast_cloudflare"]')).toHaveCount(0)
    await stage.getByTestId("mg-hops-2").click()
    // 2 跳经 hk-edge 扩展到 cloudflare 与 hk-edge 的记忆
    await expect(stage.locator('[data-mg-node="asset:ast_cloudflare"]')).toBeVisible()
    await stage.getByRole("button", { name: "回到全图" }).click()
    await expect(stage.locator('[data-mg-node="asset:ast_github"]')).toBeVisible()
    expect(errors).toEqual([])
  })

  test("布局设置调节与复位、按首次记录时间回放、修订旧页不改变顺序及 Esc 恢复", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await ready(page, "?mock=local")
    await openMemoryNav(page)

    const stage = page.locator('[data-mg-stage="true"]')
    await expect(stage).toBeVisible()
    await expect(stage).toHaveAttribute("data-motion", "")

    // 1. 打开设置弹层调节标签密度（少 → 记忆标签隐藏；多 → 恢复显示）及连线长度/排斥力并恢复默认
    await stage.getByTestId("mg-settings-btn").click()
    const popover = page.getByTestId("mg-settings-popover")
    await expect(popover).toBeVisible()
    await popover.getByTestId("mg-labels-few").click()
    const hiddenCount = await stage.locator('[data-mg-node^="memory:"][data-no-label="true"]').count()
    expect(hiddenCount).toBe(30)

    await popover.getByTestId("mg-labels-many").click()
    const visibleAfterMany = await stage.locator('[data-mg-node^="memory:"][data-no-label="false"]').count()
    expect(visibleAfterMany).toBeGreaterThan(0)

    await popover.getByTestId("mg-len-long").click()
    await expect(stage).toHaveAttribute("data-motion", "")
    await popover.getByTestId("mg-repel-strong").click()
    await expect(stage).toHaveAttribute("data-motion", "")

    await popover.getByTestId("mg-reset-layout-btn").click()
    await expect(popover).toHaveCount(0)

    // 2. 校验初始回放顺序，修订最早那篇旧页后 updatedAt 变新但回放顺序保持完全一致
    const initialOrder = (await stage.getAttribute("data-replay-order")) ?? ""
    const ids = initialOrder.split(",").filter(Boolean)
    expect(ids.length).toBe(30)
    const oldestId = ids[0]

    await page.evaluate(async (id) => {
      const { useMemoryStore } = await import("/src/stores/memory.ts")
      const { ipc } = await import("/src/lib/ipc.ts")
      const detail = await useMemoryStore.getState().loadDetail(id)
      await ipc.saveMemoryEntry({
        ...detail.entry,
        content: `${detail.entry.content}（已复核修订）`,
        expectedRevision: detail.entry.revision,
      })
      await useMemoryStore.getState().refresh()
    }, oldestId)

    await expect(stage).toHaveAttribute("data-replay-order", initialOrder)

    // 3. 点击回放启动动画，按 Esc 立即停止并恢复完整可见图谱
    const replayBtn = stage.getByTestId("mg-replay-btn")
    await expect(replayBtn).toBeEnabled()
    await replayBtn.click()
    await expect(stage).toHaveAttribute("data-motion", "play")
    await page.keyboard.press("Escape")
    await expect(stage).toHaveAttribute("data-motion", "")
    await expect(stage.locator('[data-mg-node^="memory:"]')).toHaveCount(30)
    expect(errors).toEqual([])
  })

  test("减少动态效果时禁用回放且布局调节即时静止", async ({ browser }) => {
    const context = await browser.newContext({
      reducedMotion: "reduce",
      viewport: { width: 1000, height: 680 },
    })
    const page = await context.newPage()
    const errors = collectConsoleErrors(page)
    await ready(page, "?mock=local")
    await openMemoryNav(page)

    const stage = page.locator('[data-mg-stage="true"]')
    await expect(stage).toBeVisible()
    await expect(stage).toHaveAttribute("data-motion", "")
    const replayBtn = stage.getByTestId("mg-replay-btn")
    await expect(replayBtn).toBeDisabled()
    await expect(replayBtn).toHaveAttribute("aria-label", "已启用减少动态效果")

    // 减少动态效果下调整连线长度应同步收敛，不进入持续动画帧
    await stage.getByTestId("mg-settings-btn").click()
    await page.getByTestId("mg-len-short").click()
    await expect(stage).toHaveAttribute("data-motion", "")
    expect(errors.filter((e) => !e.includes("reduced-motion-disabled"))).toEqual([])
    await context.close()
  })

  test("Review #08 & #09：启动不抢算全图布局、局部图谱调节布局后进入详情返回保持坐标、聚合态调节连线长度生效", async ({
    page,
  }) => {
    const errors = collectConsoleErrors(page)
    await ready(page, "?mock=local")

    // 1. Review #09：在资源首页启动后，尚未进入记忆页时不执行图谱布局计算
    const startupLayoutCount = await page.evaluate(async () => {
      const { useMemoryStore } = await import("/src/stores/memory.ts")
      return useMemoryStore.getState().layoutNodes.length
    })
    expect(startupLayoutCount).toBe(0)

    // 2. Review #08：进入新加坡数据库 1 跳局部图谱，调节连线长度为「长」，进入详情按 Esc 返回后保持新布局坐标
    await openMemoryNav(page)
    const stage = page.locator('[data-mg-stage="true"]')
    await expect(stage).toBeVisible()
    await expect(stage).toHaveAttribute("data-motion", "")

    await stage.locator('[data-mg-node="asset:ast_sg_db"]').click()
    await expect(page.locator("h2#detail-title")).toHaveText("新加坡数据库")
    await page.getByTestId("asset-local-graph-btn").click()
    await expect(stage.getByText("局部：新加坡数据库")).toBeVisible()
    await expect(stage).toHaveAttribute("data-motion", "")

    const readPositions = () =>
      page.evaluate(async () => {
        const { useMemoryStore } = await import("/src/stores/memory.ts")
        return useMemoryStore
          .getState()
          .layoutNodes.map((n) => [n.key, Math.round(n.x), Math.round(n.y)] as const)
          .sort((a, b) => a[0].localeCompare(b[0]))
      })

    const localBefore = await readPositions()
    await stage.getByTestId("mg-settings-btn").click()
    await page.getByTestId("mg-len-long").click()
    await expect(stage).toHaveAttribute("data-motion", "")
    const localAfterLong = await readPositions()
    expect(localAfterLong).not.toEqual(localBefore)

    // 关闭图谱设置弹层后，点击局部图谱中的一条记忆进入详情，再按 Esc 返回，验证节点坐标保持「长」布局未退回默认
    await page.keyboard.press("Escape")
    await expect(page.getByTestId("mg-settings-popover")).toHaveCount(0)
    const firstMem = stage.locator('[data-mg-node^="memory:"]').first()
    await firstMem.click()
    await expect(page.locator("h2#detail-title")).toBeVisible()
    await page.keyboard.press("Escape")
    await expect(stage).toBeVisible()
    await expect(stage).toHaveAttribute("data-motion", "")
    const localAfterReturn = await readPositions()
    expect(localAfterReturn).toEqual(localAfterLong)

    // 3. Review #08：回到全图缩放到聚合态，调节连线长度，验证聚合簇节点坐标实际变化且不跳出聚合态
    await stage.getByRole("button", { name: "回到全图" }).click()
    await expect(stage).toHaveAttribute("data-motion", "")
    const zoomOut = stage.getByRole("button", { name: "缩小" })
    for (let i = 0; i < 6; i++) {
      await zoomOut.click()
    }
    await expect(stage).toHaveAttribute("data-clustered", "true")
    const clusterBefore = await readPositions()
    await stage.getByTestId("mg-settings-btn").click()
    await page.getByTestId("mg-len-short").click()
    await expect(stage).toHaveAttribute("data-motion", "")
    await expect(stage).toHaveAttribute("data-clustered", "true")
    const clusterAfterShort = await readPositions()
    expect(clusterAfterShort).not.toEqual(clusterBefore)

    expect(errors).toEqual([])
  })
})
