import { expect, test, type Page } from "@playwright/test"
import type { CliAsset, GithubSnapshotStatus } from "../src/bindings"
import {
  back,
  collectConsoleErrors,
  detailTitle,
  openServer,
  ready,
  row,
  shot,
} from "./helpers"

// P8c behavior tests use only synthetic Mock metadata, not user CLI accounts or credentials.
async function assets(page: Page) {
  return page.evaluate(async () => {
    const url = performance
      .getEntriesByType("resource")
      .map((entry) => entry.name)
      .find((name) => new URL(name).pathname === "/src/lib/ipc.ts")!
    const { ipc } = (await import(
      /* @vite-ignore */ url
    )) as typeof import("../src/lib/ipc")
    return ipc.listAssets()
  })
}
async function github(page: Page) {
  return (await assets(page)).find(
    (asset) => asset.id === "ast_github"
  ) as CliAsset
}
async function verifiedGithub(page: Page) {
  await expect
    .poll(async () => (await github(page)).github?.migrationPending)
    .toBe(false)
  await expect(
    page.getByText("登录有效", { exact: true })
  ).toBeVisible()
}
async function fixture(
  page: Page,
  patch: {
    status?: GithubSnapshotStatus
    reasonId?: string
    extra?: boolean
    renamed?: boolean
    transferred?: boolean
  }
) {
  await page.evaluate(async (update) => {
    const url = performance
      .getEntriesByType("resource")
      .map((entry) => entry.name)
      .find(
        (name) => new URL(name).pathname === "/src/mocks/fixtures-github.ts"
      )!
    const module = (await import(
      /* @vite-ignore */ url
    )) as typeof import("../src/mocks/fixtures-github")
    Object.assign(module.githubFixture, update)
  }, patch)
}
async function openScope(page: Page) {
  await page.getByRole("button", { name: "管理范围", exact: true }).click()
  const dialog = page.getByRole("dialog", { name: "管理范围", exact: true })
  await expect(
    dialog.getByRole("checkbox", {
      name: "提供 octo-dev/shop-web 给 Agent",
      exact: true,
    })
  ).toBeVisible()
  return dialog
}

const scopeCheckbox = (page: Page, name: string) =>
  page
    .getByRole("dialog", { name: "管理范围", exact: true })
    .getByRole("checkbox", { name: `提供 ${name} 给 Agent`, exact: true })

test.describe("P8c GitHub 归属与范围", () => {
  for (const status of ["partial", "offline", "denied"] as const) {
    test(`${status}范围异常不冒称未登录，只有一个重新核对入口且不扩围`, async ({ page }) => {
      await ready(page)
      await openServer(page, "github")
      await verifiedGithub(page)
      const before = await github(page)
      await fixture(page, { status })
      await page.getByRole("button", { name: "重新核对", exact: true }).click()
      await expect.poll(async () => (await github(page)).github?.envStates.windows?.status).toBe(status)
      await expect(page.getByText("登录有效", { exact: true })).toBeVisible()
      await expect(page.getByRole("button", { name: "重新核对", exact: true })).toHaveCount(1)
      await expect(page.getByRole("button", { name: "去登录", exact: true })).toHaveCount(0)
      // P16c：登录有效且仅缺范围核对时，未选目标可点击以触发就地范围重查，但不自动勾选
      const unselectedTarget = page.getByRole("button", { name: "将 GitHub 分发给 通用目录", exact: true })
      await expect(unselectedTarget).toBeEnabled()
      await unselectedTarget.click()
      await expect(unselectedTarget).toHaveAttribute("aria-pressed", "false")
      const after = await github(page)
      expect(after.cli.envStates.windows?.authenticated).toBe(true)
      expect(after.agent.agents).toEqual(before.agent.agents)
      expect(after.github?.mode).toBe("manual")
      expect(after.cli.scope.filter((repo) => repo.selected).map((repo) => repo.id)).toEqual(before.cli.scope.filter((repo) => repo.selected).map((repo) => repo.id))
    })
  }

  test("P16c：范围核对超时保留已有送达且区分离线，点击未选目标就地核对后回焦由用户再次点选，共用目录展示精确计数与预览未送达提示", async ({ page }) => {
    const errors = collectConsoleErrors(page)
    await ready(page)
    await openServer(page, "github")
    await verifiedGithub(page)

    // 先验证完整状态下已送达目录包含 GitHub 资源（精确计数 > 0）
    const deliveredBefore = await page.evaluate(async () => {
      const { ipc } = await import("/src/lib/ipc.ts")
      const dlvs = await ipc.listDeliveries()
      return dlvs.filter((d) => d.status === "ok" && d.assetIds?.includes("ast_github")).map((d) => d.targetId)
    })
    expect(deliveredBefore.length).toBeGreaterThanOrEqual(1)
    const permSection = page.locator('section[aria-labelledby="detail-permission"]')
    await expect(permSection).toContainText(`已选 1 个目标 · 已送达 ${deliveredBefore.length} 个目录`)

    // 1. Review #03：触发范围核对超时（partial + scope-timeout），保留登录有效、历史范围 AND 已有送达记录不得撤回！
    await fixture(page, { status: "partial", reasonId: "scope-timeout" })
    await page.getByRole("button", { name: "重新核对", exact: true }).click()
    await expect(page.getByText(/仓库范围核对超时/)).toBeVisible()
    await expect(page.getByText("登录有效", { exact: true })).toBeVisible()
    const deliveredAfterTimeout = await page.evaluate(async () => {
      const { ipc } = await import("/src/lib/ipc.ts")
      const dlvs = await ipc.listDeliveries()
      return dlvs.filter((d) => d.status === "ok" && d.assetIds?.includes("ast_github")).map((d) => d.targetId)
    })
    expect(deliveredAfterTimeout).toEqual(deliveredBefore)
    await expect(permSection).toContainText(`已选 1 个目标 · 已送达 ${deliveredBefore.length} 个目录`)

    // 2. 切回列表页也看到「范围核对超时」而非「未登录」
    await back(page)
    const ghRow = row(page, "github").locator("..")
    await expect(ghRow).toContainText("范围核对超时")
    await openServer(page, "github")

    // 3. 恢复正常后点击未选目标：先就地核对并把焦点放回原目标，不自动选中；再次点击才真正选中
    await fixture(page, { status: "complete", reasonId: undefined })
    const universalBtn = page.getByRole("button", { name: "将 GitHub 分发给 通用目录", exact: true })
    await universalBtn.click()
    await expect(page.getByText(/已核对仓库范围，请再次点击选择/)).toBeVisible()
    await expect(universalBtn).toHaveAttribute("aria-pressed", "false")
    await expect(universalBtn).toBeFocused()

    // 4. 再次点击选择「通用目录」，精确校验已选 2 个目标且已送达目录数量增加
    await universalBtn.click()
    await expect(universalBtn).toHaveAttribute("aria-pressed", "true")
    const deliveredAfterAdd = await page.evaluate(async () => {
      const { ipc } = await import("/src/lib/ipc.ts")
      const dlvs = await ipc.listDeliveries()
      return new Set(dlvs.filter((d) => d.status === "ok" && d.assetIds?.includes("ast_github")).map((d) => d.unitId)).size
    })
    expect(deliveredAfterAdd).toBeGreaterThan(deliveredBefore.length)
    await expect(permSection).toContainText(`已选 2 个目标 · 已送达 ${deliveredAfterAdd} 个目录`)

    // 5. Review #06：?mock=shared 下共用目录未实际送达 Cloudflare，打开 Skill 预览切到通用目录 Windows 提示未送达而非「当前已发布的内容」
    await ready(page, "?mock=shared")
    await openServer(page, "cloudflare")
    await expect(page.getByRole("button", { name: /共用目录尚未收到/ })).toBeVisible()
    await page.keyboard.press("Control+\\")
    const preview = page.getByRole("dialog", { name: "预览 Skill" })
    await expect(preview).toBeVisible()
    await preview.getByRole("combobox", { name: "Agent 与运行环境" }).click()
    await page.getByRole("option", { name: /通用（Windows）/ }).click()
    await expect(preview).toContainText(/尚未写入.*共用目录/)
    await expect(preview).not.toContainText("当前已发布的内容")
    await page.keyboard.press("Escape")

    expect(errors).toEqual([])
  })

  test("旧手选核实owner后仍manual，四列表区分登录身份且不扩第三个仓库", async ({
    page,
  }) => {
    const errors = collectConsoleErrors(page)
    await ready(page)
    await openServer(page, "github", "GitHub")
    await verifiedGithub(page)
    await expect(
      page.getByText("手动选择 · 已选 2 个", { exact: true })
    ).toBeVisible()
    const table = page.getByRole("table", { name: "已提供的 GitHub 仓库" })
    await expect(table.getByRole("columnheader")).toHaveText([
      "仓库名称",
      "默认分支",
      "可见性",
      "部署目标",
    ])
    await expect(
      table.getByText("octo-dev/shop-web", { exact: true })
    ).toBeVisible()
    await expect(
      table.getByText("octo-dev/notes", { exact: true })
    ).toHaveCount(0)
    const resource = await github(page)
    expect(resource.github).toMatchObject({
      mode: "manual",
      migrationPending: false,
      owner: { login: "octo-dev" },
    })
    expect(
      resource.cli.scope.filter((repo) => repo.selected).map((repo) => repo.id)
    ).toEqual(["repo:R_shop", "repo:R_api"])
    expect(errors).toEqual([])
  })

  test("模式来回保留手选，取消只改草稿；同底栏防丢与Ctrl+S不误提交", async ({
    page,
  }) => {
    await ready(page)
    await openServer(page, "github")
    await verifiedGithub(page)
    await expect(
      page.getByText("手动选择 · 已选 2 个", { exact: true })
    ).toBeVisible()
    const dialog = await openScope(page)
    await scopeCheckbox(page, "octo-dev/api").uncheck()
    await dialog.getByRole("button", { name: "自动跟随", exact: true }).click()
    await expect(
      dialog.getByText(/未来有权访问的仓库（含私有）也会自动加入/)
    ).toBeVisible()
    await dialog.getByRole("button", { name: "手动选择", exact: true }).click()
    await expect(scopeCheckbox(page, "octo-dev/api")).not.toBeChecked()
    expect(
      (await github(page)).cli.scope.find((repo) => repo.id === "repo:R_api")
        ?.selected
    ).toBe(true)
    await page.keyboard.press("Escape")
    await expect(dialog.getByRole("button", { name: "继续编辑" })).toBeFocused()
    await expect(page.getByRole("dialog")).toHaveCount(1)
    await expect(page.getByRole("alertdialog")).toHaveCount(0)
    await page.keyboard.press("Control+s")
    expect(
      (await github(page)).cli.scope.find((repo) => repo.id === "repo:R_api")
        ?.selected
    ).toBe(true)
    await dialog.getByRole("button", { name: "放弃修改" }).click()
    await expect(dialog).toHaveCount(0)
    await expect(
      page.getByRole("button", { name: "管理范围", exact: true })
    ).toBeFocused()
  })

  test("自动排除以stable ID跟随改名，新仓库自动加入且转出owner不保留", async ({
    page,
  }) => {
    await ready(page)
    await openServer(page, "github")
    await verifiedGithub(page)
    await expect(
      page.getByText("手动选择 · 已选 2 个", { exact: true })
    ).toBeVisible()
    const dialog = await openScope(page)
    await dialog.getByRole("button", { name: "自动跟随", exact: true }).click()
    await scopeCheckbox(page, "octo-dev/api").uncheck()
    await dialog.getByRole("button", { name: "保存范围", exact: true }).click()
    await expect(dialog).toHaveCount(0)
    await fixture(page, { extra: true, renamed: true, transferred: true })
    await page.getByRole("button", { name: "重新核对", exact: true }).click()
    await expect(
      page.getByRole("table").getByText("octo-dev/future-api", { exact: true })
    ).toBeVisible()
    const resource = await github(page)
    expect(resource.github?.excludedRepoIds).toContain("repo:R_api")
    expect(
      resource.cli.scope.find((repo) => repo.id === "repo:R_api")
    ).toMatchObject({ name: "octo-dev/api-renamed", selected: false })
    expect(resource.cli.scope.some((repo) => repo.id === "repo:R_notes")).toBe(
      false
    )
  })

  test("不完整快照能收窄，不能转自动扩大未来范围", async ({ page }) => {
    await ready(page)
    await openServer(page, "github")
    await verifiedGithub(page)
    await expect(
      page.getByText("手动选择 · 已选 2 个", { exact: true })
    ).toBeVisible()
    const dialog = await openScope(page)
    await fixture(page, { status: "partial" })
    await dialog.getByRole("button", { name: "刷新仓库", exact: true }).click()
    await expect(
      dialog.getByText(
        "仓库没有完整核对，保留上次范围；现在只能收窄，不能新增。"
      )
    ).toBeVisible()
    await expect(scopeCheckbox(page, "octo-dev/notes")).toBeDisabled()
    await scopeCheckbox(page, "octo-dev/api").uncheck()
    await dialog.getByRole("button", { name: "自动跟随", exact: true }).click()
    await expect(
      dialog.getByRole("button", { name: "保存范围", exact: true })
    ).toBeDisabled()
    await dialog.getByRole("button", { name: "手动选择", exact: true }).click()
    await expect(
      dialog.getByRole("button", { name: "保存范围", exact: true })
    ).toBeEnabled()
    await dialog.getByRole("button", { name: "保存范围", exact: true }).click()
    await expect(dialog).toHaveCount(0)
    expect(
      (await github(page)).cli.scope
        .filter((repo) => repo.selected)
        .map((repo) => repo.id)
    ).toEqual(["repo:R_shop"])
  })

  for (const status of ["offline", "denied"] as const)
    test(`${status}保留上次快照，恢复完整核对后才允许扩围`, async ({
      page,
    }) => {
      await ready(page)
      await openServer(page, "github")
      await verifiedGithub(page)
      await expect(
        page.getByText("手动选择 · 已选 2 个", { exact: true })
      ).toBeVisible()
      const dialog = await openScope(page)
      await fixture(page, { status })
      await dialog
        .getByRole("button", { name: "刷新仓库", exact: true })
        .click()
      await expect(dialog.getByRole("alert")).toContainText(
        status === "offline"
          ? "暂时无法连接 GitHub，保留上次范围"
          : "当前登录身份无法完整访问此归属"
      )
      expect(
        (await github(page)).cli.scope.filter((repo) => repo.selected)
      ).toHaveLength(2)
      await dialog
        .getByRole("button", { name: "自动跟随", exact: true })
        .click()
      await expect(
        dialog.getByRole("button", { name: "保存范围", exact: true })
      ).toBeDisabled()
      await fixture(page, { status: "complete" })
      await dialog
        .getByRole("button", { name: "刷新仓库", exact: true })
        .click()
      await expect(
        dialog.getByRole("button", { name: "保存范围", exact: true })
      ).toBeEnabled()
      await page.keyboard.press("Escape")
      await dialog.getByRole("button", { name: "放弃修改" }).click()
    })

  test("保存失败保留完整草稿，搜索无匹配和未提供仓库不是同一种空状态", async ({
    page,
  }) => {
    await ready(page)
    await openServer(page, "github")
    await verifiedGithub(page)
    await expect(
      page.getByText("手动选择 · 已选 2 个", { exact: true })
    ).toBeVisible()
    const dialog = await openScope(page)
    await scopeCheckbox(page, "octo-dev/api").uncheck()
    await page.evaluate(async () => {
      const url = performance
        .getEntriesByType("resource")
        .map((entry) => entry.name)
        .find((name) => new URL(name).pathname === "/src/lib/ipc.ts")!
      const { ipc } = (await import(
        /* @vite-ignore */ url
      )) as typeof import("../src/lib/ipc")
      const save = ipc.saveGithubScope
      ipc.saveGithubScope = async () => {
        ipc.saveGithubScope = save
        throw { id: "cli-scope-failed" }
      }
    })
    await dialog.getByRole("button", { name: "保存范围", exact: true }).click()
    await expect(
      dialog.getByRole("alert").filter({ hasText: "保存失败" })
    ).toBeVisible()
    await expect(scopeCheckbox(page, "octo-dev/api")).not.toBeChecked()
    await dialog
      .getByRole("textbox", { name: "搜索仓库" })
      .fill("does-not-exist")
    await expect(
      dialog.getByText("没有匹配的仓库。", { exact: true })
    ).toBeVisible()
    await dialog.getByRole("button", { name: "清除搜索" }).click()
    await expect(scopeCheckbox(page, "octo-dev/notes")).not.toBeChecked()
    await dialog.getByRole("button", { name: "保存范围", exact: true }).click()
    await expect(dialog).toHaveCount(0)
  })

  test("组织共用登录身份；默认auto，多个GitHub才显示归属副行", async ({
    page,
  }) => {
    const errors = collectConsoleErrors(page)
    await ready(page)
    await page.keyboard.press("Control+n")
    await page.getByRole("button", { name: /^GitHub/ }).click()
    const form = page.getByRole("region", { name: "添加 GitHub", exact: true })
    await expect(form.getByRole("radio", { name: /^octo-dev/ })).toBeDisabled()
    await expect(form.getByRole("radio", { name: /^octo-labs/ })).toBeChecked()
    await expect(
      form.getByRole("button", { name: "自动跟随", exact: true })
    ).toHaveAttribute("aria-pressed", "true")
    await expect(form.getByText(/包括私有仓库/)).toBeVisible()
    await expect(form.getByRole("button", { name: "保存并启用" })).toBeEnabled()
    await form.getByRole("button", { name: "保存并启用" }).click()
    await expect(row(page, "github-2")).toBeVisible()
    await expect(
      row(page, "github-2")
        .locator("..")
        .getByText("octo-labs", { exact: true })
    ).toBeVisible()
    await expect(
      row(page, "github").locator("..").getByText("octo-dev", { exact: true })
    ).toBeVisible()
    await openServer(page, "github-2", "GitHub")
    await expect(page.getByText("登录有效", { exact: true })).toBeVisible()
    await expect(page.locator('[data-handle="github-2"]').locator("..").getByText("octo-dev", { exact: true })).toBeVisible()
    await expect(page.getByText("octo-labs", { exact: true })).toBeVisible()
    await expect(page.getByRole("button", { name: "重新核对", exact: true })).toHaveCount(1)
    await expect(page.getByRole("button", { name: "刷新仓库", exact: true })).toHaveCount(0)
    const resource = (await assets(page)).find(
      (asset) => asset.type === "cli" && asset.handle === "github-2"
    ) as CliAsset
    expect(resource.github).toMatchObject({
      mode: "auto",
      owner: { login: "octo-labs", kind: "organization" },
    })
    expect(resource.agent.mode).toBe("confirm-changes")
    expect(resource.cli.scope.every((repo) => repo.selected)).toBe(true)
    if (process.env.P8_GITHUB_SHOTS === "1") {
      await page.evaluate(() =>
        (document.activeElement as HTMLElement | null)?.blur()
      )
      await shot(page, "p8c-github-owner-identity-separated")
    }
    expect(errors).toEqual([])
  })
})

// Explicit gate shots: parent runs them with the complete P8 evidence round and checks each file with analyze_image.
for (const nav of ["top", "side"] as const)
  for (const scheme of ["light", "dark"] as const)
    for (const [width, height] of [
      [1000, 680],
      [760, 520],
    ]) {
      test(`P8c 截图 ${nav} ${scheme} ${width}`, async ({ page }) => {
        test.skip(process.env.P8_GITHUB_SHOTS !== "1", "截图只在P8证据批次重拍")
        const errors = collectConsoleErrors(page)
        await page.addInitScript(
          (position) =>
            localStorage.setItem("cloudlink-nav-position", position),
          nav
        )
        await page.emulateMedia({ colorScheme: scheme })
        await page.setViewportSize({ width, height })
        await ready(page)
        await openServer(page, "github", "GitHub")
        await verifiedGithub(page)
        await expect(
          page.getByText("手动选择 · 已选 2 个", { exact: true })
        ).toBeVisible()
        await page.evaluate(() =>
          (document.activeElement as HTMLElement | null)?.blur()
        )
        await shot(page, `p8c-github-detail-${nav}-${scheme}-${width}`)
        const table = page.getByRole("table", { name: "已提供的 GitHub 仓库" })
        await table.scrollIntoViewIfNeeded()
        await expect(table).toBeInViewport({ ratio: 1 })
        await expect(table.getByRole("columnheader")).toHaveText([
          "仓库名称",
          "默认分支",
          "可见性",
          "部署目标",
        ])
        const tableGeometry = await table.evaluate((element) => ({
          scroll: element.scrollWidth,
          client: element.clientWidth,
        }))
        expect(tableGeometry.scroll).toBeLessThanOrEqual(
          tableGeometry.client + 1
        )
        await shot(page, `p8c-github-repositories-${nav}-${scheme}-${width}`)
        const dialog = await openScope(page)
        await dialog
          .getByRole("button", { name: "自动跟随", exact: true })
          .click()
        await expect(
          dialog.getByRole("button", { name: "保存范围", exact: true })
        ).toBeInViewport({ ratio: 1 })
        const geometry = await dialog.evaluate((root) => ({
          width: root.getBoundingClientRect().width,
          scroll: root.scrollWidth,
          client: root.clientWidth,
        }))
        expect(geometry.scroll).toBeLessThanOrEqual(geometry.client + 1)
        expect(geometry.width).toBeLessThanOrEqual(
          Math.min(600, width - 32) + 1
        )
        await shot(page, `p8c-github-scope-${nav}-${scheme}-${width}`)
        await page.keyboard.press("Escape")
        await dialog.getByRole("button", { name: "放弃修改" }).click()
        await back(page)
        await expect(detailTitle(page)).toHaveCount(0)
        expect(errors).toEqual([])
      })
    }
