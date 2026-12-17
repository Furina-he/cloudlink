import { describe, expect, it } from "vitest"

import type { Asset, Project } from "@/bindings"
import { assets } from "@/mocks/fixtures"
import {
  linkTargetLabel,
  matchesProjectQuery,
  projectToInput,
  selectFilteredProjects,
  selectProjectIssues,
  selectProjectSummary,
  selectProjectsForAsset,
} from "./projects"

const assetsById: Record<string, Asset> = Object.fromEntries(assets.map((a) => [a.id, a]))

function makeProject(overrides: Partial<Project> = {}): Project {
  const ts = "2026-12-17T00:00:00Z"
  return {
    id: "prj_1",
    name: "CloudLink 官网",
    summary: "官网与下载入口",
    revision: 1,
    workspaces: [
      {
        id: "ws_1",
        deviceId: "local",
        deviceLabel: "本机",
        envId: "windows",
        path: "D:\\desk\\Desktop\\cloudlink\\website",
        label: "website/",
        canonicalFingerprint: "fp_1",
        mode: "confirm-changes",
        remoteAccess: {
          enabled: false,
          readFiles: false,
          editFiles: false,
          runCommands: false,
          delegateOnly: false,
          summaryOnly: false,
        },
        status: "ok",
        checkedAt: ts,
        createdAt: ts,
        updatedAt: ts,
      },
    ],
    links: [
      {
        id: "lnk_1",
        assetId: "ast_cloudflare",
        scopeItemId: "worker_gateway",
        scopeItemName: "cloudlink-web",
        scopeItemKind: "worker",
        role: "deployment",
        source: "workspace-metadata",
        evidence: { id: "workspace-cloudflare-worker", params: { file: "cloudflare.config.ts", name: "cloudlink-web" } },
        status: "confirmed",
        verification: "valid",
        createdAt: ts,
        updatedAt: ts,
      },
      {
        id: "lnk_2",
        assetId: "ast_cloudflare",
        scopeItemId: "zone_example",
        scopeItemName: "blessc.com",
        scopeItemKind: "zone",
        domain: "cloudlink.blessc.com",
        role: "domain",
        source: "workspace-metadata",
        evidence: {
          id: "workspace-cloudflare-domain",
          params: { file: "cloudflare.config.ts", domain: "cloudlink.blessc.com", zone: "blessc.com" },
        },
        status: "confirmed",
        verification: "valid",
        createdAt: ts,
        updatedAt: ts,
      },
      {
        id: "lnk_3",
        assetId: "ast_hk_edge",
        role: "runtime",
        source: "manual",
        evidence: { id: "manual" },
        status: "candidate",
        verification: "valid",
        createdAt: ts,
        updatedAt: ts,
      },
    ],
    remoteAccess: {
      enabled: false,
      allowMetadata: false,
      allowWsRead: false,
      allowWsEdit: false,
      allowWsExec: false,
      allowDelegate: false,
      delegateOnly: false,
      summaryOnly: false,
    },
    executionPref: {},
    createdAt: ts,
    updatedAt: ts,
    ...overrides,
  }
}

describe("project selectors", () => {
  it("prioritizes domain/deployment in summary and falls back to workspaces", () => {
    const p = makeProject()
    expect(selectProjectSummary(p, assetsById)).toBe("cloudlink-web · cloudlink.blessc.com")

    const wsOnly = makeProject({ links: [] })
    expect(selectProjectSummary(wsOnly, assetsById)).toBe("website/")

    const empty = makeProject({ links: [], workspaces: [] })
    expect(selectProjectSummary(empty, assetsById)).toBe("")
  })

  it("allows same-name projects with deterministic ID tie-break and filters by domain/path/asset", () => {
    const a = makeProject({ id: "prj_b", name: "同名项目", summary: "第二份" })
    const b = makeProject({ id: "prj_a", name: "同名项目", summary: "第一份" })
    const state = { byId: { [a.id]: a, [b.id]: b }, ids: [a.id, b.id] }
    const sorted = selectFilteredProjects(state, assetsById, "")
    expect(sorted.map((x) => x.id)).toEqual(["prj_a", "prj_b"])

    expect(matchesProjectQuery(a, assetsById, "cloudlink.blessc.com")).toBe(true)
    expect(matchesProjectQuery(a, assetsById, "website")).toBe(true)
    expect(matchesProjectQuery(a, assetsById, "hk-edge")).toBe(true)
    expect(matchesProjectQuery(a, assetsById, "不存在的关键字")).toBe(false)
  })

  it("reports pending candidates, broken confirmed links, and workspace issues separately", () => {
    const base = makeProject()
    expect(selectProjectIssues(base)).toEqual({
      pendingCandidates: 1,
      brokenLinks: 0,
      brokenWorkspaces: 0,
    })

    const broken = makeProject({
      workspaces: [{ ...base.workspaces[0], status: "path-changed" }],
      links: [
        { ...base.links[0], verification: "scope-item-excluded" },
        { ...base.links[2], status: "ignored", verification: "asset-missing" },
      ],
    })
    expect(selectProjectIssues(broken)).toEqual({
      pendingCandidates: 0,
      brokenLinks: 1,
      brokenWorkspaces: 1,
    })
  })

  it("maps confirmed projects back onto shared assets without counting candidate or ignored links", () => {
    const p1 = makeProject({
      id: "prj_1",
      name: "项目甲",
      links: [
        { ...makeProject().links[0], assetId: "ast_hk_edge", scopeItemId: undefined, scopeItemName: undefined, role: "runtime", status: "confirmed" },
      ],
    })
    const p2 = makeProject({
      id: "prj_2",
      name: "项目乙",
      links: [
        { ...makeProject().links[0], assetId: "ast_hk_edge", scopeItemId: undefined, scopeItemName: undefined, role: "dependency", status: "confirmed" },
        { ...makeProject().links[2], assetId: "ast_hk_edge", role: "runtime", status: "candidate" },
      ],
    })
    const state = { byId: { [p1.id]: p1, [p2.id]: p2 }, ids: [p1.id, p2.id] }
    const backlinks = selectProjectsForAsset(state, "ast_hk_edge")
    expect(backlinks.map((b) => [b.project.id, b.roles])).toEqual([
      ["prj_1", ["runtime"]],
      ["prj_2", ["dependency"]],
    ])
  })

  it("formats subpath targets and preserves revision in projectToInput", () => {
    const p = makeProject({ revision: 4 })
    const input = projectToInput(p)
    expect(input.id).toBe("prj_1")
    expect(input.expectedRevision).toBe(4)
    expect(input.workspaces).toHaveLength(1)
    expect(input.links).toHaveLength(3)
    expect(
      linkTargetLabel(
        {
          ...p.links[0],
          scopeItemName: "Furina-he/cloudlink",
          subpath: "website/",
          domain: undefined,
        },
        assetsById
      )
    ).toBe("Furina-he/cloudlink (website/)")
  })
})
