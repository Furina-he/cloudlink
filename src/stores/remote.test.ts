import { describe, expect, it } from "vitest"

import type { RemoteAssetGrant, RemoteClient, RemoteProjectGrant } from "@/bindings"
import {
  formatMaskedDirectUrl,
  isAssetGrantExpanding,
  isClientGrantsExpanding,
  selectAssetRemoteSummary,
  selectProjectRemoteClients,
} from "./remote"

function makeClient(overrides: Partial<RemoteClient> = {}): RemoteClient {
  return {
    id: "rc_1",
    name: "Claude 手机端",
    preset: "claude",
    authMethod: "oauth-pkce",
    isDefault: false,
    revoked: false,
    capabilities: {
      verified: true,
      supportsElicitation: true,
      supportsCards: true,
      supportsStreaming: true,
      supportsNotifications: false,
    },
    assetGrants: [],
    projectGrants: [],
    revision: 1,
    createdAt: "2026-12-17T00:00:00Z",
    updatedAt: "2026-12-17T00:00:00Z",
    ...overrides,
  }
}

const READ_ONLY_GRANT: RemoteAssetGrant = {
  assetId: "ast_hk",
  allowRead: true,
  allowQuery: true,
  allowChange: false,
  allowDangerous: false,
  includeFutureScope: false,
  returnScope: "summary-only",
}

describe("remote store selectors", () => {
  it("excludes revoked clients and summarizes active asset grants", () => {
    const active = makeClient({
      id: "rc_active",
      name: "Claude",
      assetGrants: [{ ...READ_ONLY_GRANT, allowChange: true }],
    })
    const revoked = makeClient({
      id: "rc_revoked",
      name: "Orca",
      revoked: true,
      assetGrants: [{ ...READ_ONLY_GRANT, allowDangerous: true }],
    })
    const summary = selectAssetRemoteSummary([active, revoked], "ast_hk")
    expect(summary.clients.map((c) => c.id)).toEqual(["rc_active"])
    expect(summary.anyChange).toBe(true)
    expect(summary.anyDangerous).toBe(false)
  })

  it("flags first grant, privilege escalation, and return-scope widening as expansion", () => {
    expect(isAssetGrantExpanding(undefined, READ_ONLY_GRANT)).toBe(true)
    expect(isAssetGrantExpanding(READ_ONLY_GRANT, READ_ONLY_GRANT)).toBe(false)
    expect(isAssetGrantExpanding(READ_ONLY_GRANT, undefined)).toBe(false)
    expect(
      isAssetGrantExpanding(READ_ONLY_GRANT, { ...READ_ONLY_GRANT, allowChange: true })
    ).toBe(true)
    expect(
      isAssetGrantExpanding(READ_ONLY_GRANT, { ...READ_ONLY_GRANT, returnScope: "full" })
    ).toBe(true)
    expect(
      isAssetGrantExpanding(READ_ONLY_GRANT, { ...READ_ONLY_GRANT, includeFutureScope: true })
    ).toBe(true)
  })

  it("flags removing delegateOnly on a project grant as scope expansion", () => {
    const projectGrant: RemoteProjectGrant = {
      projectId: "prj_1",
      allowMetadata: true,
      allowMemory: true,
      allowHandoff: true,
      allowWsRead: false,
      allowWsEdit: false,
      allowWsExec: false,
      allowDelegate: true,
      delegateOnly: true,
      returnScope: "summary-only",
    }
    const client = makeClient({ projectGrants: [projectGrant] })
    expect(isClientGrantsExpanding(client, [], [projectGrant])).toBe(false)
    expect(
      isClientGrantsExpanding(client, [], [{ ...projectGrant, delegateOnly: false }])
    ).toBe(true)
    expect(
      isClientGrantsExpanding(client, [], [{ ...projectGrant, returnScope: "full" }])
    ).toBe(true)
  })

  it("formats masked direct URLs strictly for HTTPS origins and selects active project clients", () => {
    expect(formatMaskedDirectUrl("http://127.0.0.1:47921", "clm_7k2p")).toBeUndefined()
    expect(formatMaskedDirectUrl(undefined, "clm_7k2p")).toBeUndefined()
    expect(formatMaskedDirectUrl("https://quiet-steel-demo.trycloudflare.com/", "clm_7k2p")).toBe(
      "https://quiet-steel-demo.trycloudflare.com/mcp/clm_7k2p••••••••"
    )
    expect(formatMaskedDirectUrl("https://hub.example.test", undefined)).toBe(
      "https://hub.example.test/mcp/clm_••••" + "••••••••"
    )

    const grant: RemoteProjectGrant = {
      projectId: "prj_web",
      allowMetadata: true,
      allowMemory: true,
      allowHandoff: false,
      allowWsRead: false,
      allowWsEdit: false,
      allowWsExec: false,
      allowDelegate: false,
      delegateOnly: false,
      returnScope: "full",
    }
    const direct = makeClient({
      id: "rc_direct",
      name: "默认专属地址",
      authMethod: "direct-url",
      isDefault: true,
      tokenPrefix: "clm_7k2p",
      projectGrants: [grant],
    })
    const revokedDirect = makeClient({
      id: "rc_revoked",
      name: "旧专属地址",
      authMethod: "direct-url",
      revoked: true,
      projectGrants: [grant],
    })
    expect(selectProjectRemoteClients([direct, revokedDirect], "prj_web").map((c) => c.id)).toEqual([
      "rc_direct",
    ])
  })
})
