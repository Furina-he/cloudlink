import { beforeEach, describe, expect, it, vi } from "vitest"

import type { HubOverview } from "@/bindings"
import { ipc } from "@/lib/ipc"
import { useHubStore } from "./hub"

function sampleOverview(overrides: Partial<HubOverview> = {}): HubOverview {
  return {
    config: {
      enabled: true,
      hubId: "hub_1",
      hubUrl: "https://hub.example.test",
      deployMode: "systemd-binary",
      tlsMode: "acme",
      pairingConfigured: true,
      hubSshPublicKey: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAITest cloudlink-hub-hub_1",
      hubSshFingerprint: "SHA256:testfp",
      lastSyncSeq: 2,
      revision: 1,
    },
    status: {
      connectionState: "connected",
      syncState: "synced",
      desktopOnlineOnHub: true,
      hubReachable: true,
      pendingRevocations: 0,
      pendingSyncItems: 0,
      unresolvedConflicts: 0,
      reconnectAttempt: 0,
      checkedAt: "2026-12-18T00:00:00Z",
    },
    offlineServers: [],
    offlineClouds: [],
    previews: [
      {
        kind: "vps",
        id: "ast_hk",
        name: "香港边缘节点",
        status: "available-offline",
        reasonId: "hub-ssh-ready",
      },
      {
        kind: "workspace",
        id: "ws_1",
        name: "website/",
        status: "requires-desktop",
        reasonId: "desktop-workspace-only",
      },
    ],
    conflicts: [],
    ...overrides,
  }
}

describe("useHubStore", () => {
  beforeEach(() => {
    vi.restoreAllMocks()
    useHubStore.setState({ overview: null, status: "idle", error: null, busy: false })
  })

  it("loads hub overview and updates state on sync and conflict resolution", async () => {
    const initial = sampleOverview({
      conflicts: [
        {
          id: "conf_1",
          entityKind: "memory",
          entityId: "mem_1",
          title: "Deploy note",
          localRevision: 2,
          remoteRevision: 2,
          localSummary: "local",
          remoteSummary: "remote",
          localUpdatedAt: "2026-12-18T00:00:00Z",
          remoteUpdatedAt: "2026-12-18T00:01:00Z",
          detectedAt: "2026-12-18T00:02:00Z",
          resolved: false,
        },
      ],
    })
    const resolved = sampleOverview({ conflicts: [] })
    vi.spyOn(ipc, "getHubOverview").mockResolvedValue(initial)
    vi.spyOn(ipc, "resolveHubConflict").mockResolvedValue(resolved)

    await useHubStore.getState().load()
    expect(useHubStore.getState().status).toBe("ready")
    expect(useHubStore.getState().overview?.conflicts).toHaveLength(1)

    await useHubStore.getState().resolveConflict({ conflictId: "conf_1", resolution: "keep-both" })
    expect(useHubStore.getState().overview?.conflicts).toHaveLength(0)
    expect(useHubStore.getState().busy).toBe(false)
  })

  it("surfaces IPC error when pairing fails without corrupting state", async () => {
    vi.spyOn(ipc, "pairExistingHub").mockRejectedValue({ id: "hub-auth-failed" })

    await expect(
      useHubStore.getState().pairExisting({
        hubUrl: "https://hub.example.test",
        pairingSecret: "bad-secret-0123456789",
      })
    ).rejects.toEqual({ id: "hub-auth-failed" })
    expect(useHubStore.getState().busy).toBe(false)
  })
})
