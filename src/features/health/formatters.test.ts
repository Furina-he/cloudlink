import { describe, expect, it } from "vitest"

import type { ServerMonitorStatus } from "@/bindings"
import {
  classifyMonitorState,
  isProbeUpgradeAvailable,
  probeDegradationNotes,
  probeDiagnosticReason,
} from "./formatters"

function baseMonitor(overrides: Partial<ServerMonitorStatus> = {}): ServerMonitorStatus {
  return {
    assetId: "ast_test",
    enabled: true,
    state: "running",
    serviceScope: "system",
    persistence: "guaranteed",
    installedVersion: "0.10.0",
    targetVersion: "0.11.1",
    budgetBytes: 128 * 1024 * 1024,
    retentionDays: 30,
    historyPreserved: false,
    dockerEventsEnabled: true,
    hubSyncEnabled: false,
    updatedAt: "2026-12-26T00:00:00Z",
    ...overrides,
  }
}

describe("P17a health monitor formatters", () => {
  it("detects semver probe upgrades without false positives", () => {
    expect(isProbeUpgradeAvailable("0.10.0", "0.11.1")).toBe(true)
    expect(isProbeUpgradeAvailable("0.11.1", "0.11.1")).toBe(false)
    expect(isProbeUpgradeAvailable("0.12.0", "0.11.1")).toBe(false)
    expect(isProbeUpgradeAvailable(undefined, "0.11.1")).toBe(false)
    expect(isProbeUpgradeAvailable("0.10.0", undefined)).toBe(false)
  })

  it("maps desensitized diagnostic detail codes to readable reasons", () => {
    const delayed = baseMonitor({
      state: "unverified",
      lastSyncedAt: "2026-12-26T00:00:00Z",
      lastError: {
        code: "ssh-unavailable",
        step: "sync-monitor",
        detail: "ssh-handshake-timeout",
        retryable: true,
        at: "2026-12-26T00:01:00Z",
        rolledBack: false,
      },
    })
    expect(classifyMonitorState(delayed)).toBe("sync-delayed")
    expect(probeDiagnosticReason(delayed)).toContain("15 秒")
    expect(probeDiagnosticReason(baseMonitor({ lastError: undefined }))).toBeUndefined()
  })

  it("surfaces capability degradation notes for unavailable systemd D-Bus or cgroup v2", () => {
    const degraded = baseMonitor({
      capabilities: {
        hostMetrics: "available",
        systemdDbus: "unavailable",
        dockerEvents: "available",
        cgroupV2: "unavailable",
        listeningSockets: 8,
        runningUser: "root",
        runningUid: 0,
        hasDockerSocketAccess: true,
      },
    })
    const notes = probeDegradationNotes(degraded)
    expect(notes).toHaveLength(2)
    expect(notes[0]).toContain("systemd")
    expect(notes[1]).toContain("cgroup v2")
  })
})
