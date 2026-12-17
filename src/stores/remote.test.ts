import { describe, expect, it } from "vitest"

import type { RemoteAssetGrant, RemoteClient, RemoteProjectGrant } from "@/bindings"
import {
  isAssetGrantExpanding,
  isClientGrantsExpanding,
  selectAssetRemoteSummary,
} from "./remote"

function makeClient(overrides: Partial<RemoteClient> = {}): RemoteClient {
  return {
    id: "rc_1",
    name: "Claude 手机端",
    preset: "claude",
    authMethod: "oauth-pkce",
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
})
