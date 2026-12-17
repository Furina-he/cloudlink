import { describe, expect, it } from "vitest"

import type { Executor, GlobalExecutionConfig } from "@/bindings"
import { selectEffectiveExecutionPref, selectReadyExecutors } from "./delegation"

function makeExecutor(overrides: Partial<Executor> = {}): Executor {
  return {
    id: "exec_1",
    deviceId: "local",
    deviceLabel: "本机",
    envId: "windows",
    agent: "codex",
    label: "Codex · Windows",
    enabled: true,
    online: true,
    available: true,
    remote: false,
    experimental: false,
    capabilities: {
      canStart: true,
      canQuery: true,
      canCancel: true,
      canResume: true,
      enforcesScope: true,
      returnsDiff: true,
      supportsSummaryOnly: true,
    },
    ...overrides,
  }
}

describe("delegation store selectors", () => {
  it("resolves inherited vs overridden project execution preferences", () => {
    const global: GlobalExecutionConfig = {
      defaultPreference: "prefer-direct",
      defaultDeviceId: "local",
      defaultExecutorId: "exec_1",
      allowRemoteDelegation: true,
      revision: 1,
    }
    const inherited = selectEffectiveExecutionPref(global, {})
    expect(inherited).toEqual({
      mode: "prefer-direct",
      modeInherited: true,
      deviceId: "local",
      deviceInherited: true,
      executorId: "exec_1",
      executorInherited: true,
    })

    // Project can explicitly override with ask-as-needed
    const explicitAsk = selectEffectiveExecutionPref(global, {
      mode: "ask-as-needed",
      defaultExecutorId: "exec_2",
    })
    expect(explicitAsk.mode).toBe("ask-as-needed")
    expect(explicitAsk.modeInherited).toBe(false)
    expect(explicitAsk.executorId).toBe("exec_2")
    expect(explicitAsk.executorInherited).toBe(false)
    expect(explicitAsk.deviceInherited).toBe(true)
  })

  it("filters ready executors by online, available, enabled, and core capabilities", () => {
    const ready = makeExecutor({ id: "ready" })
    const disabled = makeExecutor({ id: "disabled", enabled: false })
    const offline = makeExecutor({ id: "offline", online: false })
    const noScope = makeExecutor({
      id: "no-scope",
      capabilities: { ...ready.capabilities, enforcesScope: false },
    })
    expect(selectReadyExecutors([ready, disabled, offline, noScope]).map((e) => e.id)).toEqual([
      "ready",
    ])
  })
})
