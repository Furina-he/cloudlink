import { beforeEach, describe, expect, it, vi } from "vitest"

const fake = vi.hoisted(() => ({
  listen: vi.fn(),
  connection: vi.fn(),
  setup: vi.fn(),
  guard: vi.fn(),
  memory: vi.fn(),
  tasks: vi.fn(),
  remote: vi.fn(),
  hub: vi.fn(),
  executors: vi.fn(),
  projects: vi.fn(),
  monitor: vi.fn(),
  monitorProgress: vi.fn(),
  monitorAlert: vi.fn(),
  endpoints: vi.fn(),
  locateHealthEvent: vi.fn(),
  update: vi.fn(),
}))

vi.mock("@tauri-apps/api/event", () => ({ listen: fake.listen }))
vi.mock("@/stores/activity", () => ({
  useActivityStore: { getState: () => ({ _onNew: vi.fn() }) },
}))
vi.mock("@/stores/connection", () => ({
  useConnectionStore: { getState: () => ({ _onTested: fake.connection }) },
}))
vi.mock("@/stores/deliveries", () => ({
  useDeliveryStore: { getState: () => ({ _onChanged: vi.fn() }) },
}))
vi.mock("@/stores/guard", () => ({
  useGuardStore: { getState: () => ({ _onChanged: fake.guard }) },
}))
vi.mock("@/stores/cli", () => ({
  useCliStore: { getState: () => ({ _onSetupChanged: fake.setup }) },
}))
vi.mock("@/stores/notes", () => ({
  useNotesStore: { getState: () => ({ _onNew: vi.fn() }) },
}))
vi.mock("@/stores/memory", () => ({
  useMemoryStore: { getState: () => ({ refresh: fake.memory }) },
}))
vi.mock("@/stores/tasks", () => ({
  useTaskStore: { getState: () => ({ refresh: fake.tasks }) },
}))
vi.mock("@/stores/remote", () => ({
  useRemoteStore: { getState: () => ({ refresh: fake.remote }) },
}))
vi.mock("@/stores/hub", () => ({
  useHubStore: { getState: () => ({ refresh: fake.hub }) },
}))
vi.mock("@/stores/delegation", () => ({
  useDelegationStore: { getState: () => ({ refresh: fake.executors }) },
}))
vi.mock("@/stores/projects", () => ({
  useProjectStore: { getState: () => ({ refresh: fake.projects }) },
}))
vi.mock("@/stores/monitor", () => ({
  useMonitorStore: {
    getState: () => ({
      _onChanged: fake.monitor,
      _onProgress: fake.monitorProgress,
      _onAlerts: fake.monitorAlert,
      loadEndpoints: fake.endpoints,
    }),
  },
}))
vi.mock("@/stores/ui", () => ({
  useUIStore: {
    getState: () => ({ openHealthEvent: fake.locateHealthEvent }),
  },
}))
vi.mock("@/stores/operations", () => ({
  useOperationStore: { getState: () => ({ _onNew: vi.fn() }) },
}))
vi.mock("@/stores/probe", () => ({
  useProbeStore: {
    getState: () => ({ _onProgress: vi.fn(), _onFinished: vi.fn() }),
  },
}))
vi.mock("@/stores/skills", () => ({
  useSkillStore: { getState: () => ({ _onCompiled: vi.fn() }) },
}))
vi.mock("@/stores/update", () => ({
  useUpdateStore: { getState: () => ({ _onChanged: fake.update }) },
}))

import { subscribeBackendEvents } from "./events"

function deferred<T>() {
  let resolve!: (value: T) => void
  const promise = new Promise<T>((yes) => {
    resolve = yes
  })
  return { promise, resolve }
}

beforeEach(() => {
  vi.resetAllMocks()
})

describe("后端事件订阅", () => {
  it("部分订阅失败时，等待仍在注册的监听并清理全部已成功订阅", async () => {
    const late = deferred<() => void>()
    const error = { id: "internal", params: { detail: "listener unavailable" } }
    const offs: ReturnType<typeof vi.fn>[] = []
    const lateOff = vi.fn()
    fake.listen.mockImplementation((event: string) => {
      if (event === "guard://changed") return Promise.reject(error)
      const off = event === "activity://new" ? lateOff : vi.fn()
      offs.push(off)
      return event === "activity://new" ? late.promise : Promise.resolve(off)
    })
    const result = subscribeBackendEvents().catch((failure: unknown) => failure)
    await Promise.resolve()
    expect(offs.every((off) => off.mock.calls.length === 0)).toBe(true)
    late.resolve(lateOff)
    await expect(result).resolves.toBe(error)
    for (const off of offs) expect(off).toHaveBeenCalledTimes(1)
  })

  it("失败后可重新订阅，事件仍传给 store，关闭时释放这一轮所有监听", async () => {
    const failedOffs: ReturnType<typeof vi.fn>[] = []
    fake.listen.mockImplementation((event: string) => {
      if (event === "guard://changed") return Promise.reject(new Error("registration failed"))
      const off = vi.fn(); failedOffs.push(off)
      return Promise.resolve(off)
    })
    await expect(subscribeBackendEvents()).rejects.toThrow(
      "registration failed"
    )

    const handlers = new Map<string, (event: { payload: unknown }) => void>()
    const activeOffs: ReturnType<typeof vi.fn>[] = []
    fake.listen.mockImplementation(
      (event: string, handler: (event: { payload: unknown }) => void) => {
        handlers.set(event, handler)
        const off = vi.fn()
        activeOffs.push(off)
        return Promise.resolve(off)
      }
    )
    const unsubscribe = await subscribeBackendEvents()
    const connection = { testId: "fixture", status: "ok" }
    const statuses = [{ envId: "windows", state: "active" }]
    handlers.get("connection://tested")!({ payload: connection })
    const status = { state: "available", currentVersion: "0.1.0", version: "0.2.0" }
    handlers.get("guard://changed")!({ payload: { statuses } })
    handlers.get("update://changed")!({ payload: { status } })
    const setup = { id: "setup_fixture", provider: "cloudflare", envId: "windows", state: "waiting-login" }
    handlers.get("cli-setup://changed")!({ payload: setup })
    for (const revision of [3, 2, 3]) {
      handlers.get("memory://changed")!({ payload: { entryId: "mem_1", revision } })
      handlers.get("tasks://changed")!({ payload: { taskId: "tsk_1", revision } })
      handlers.get("remote://changed")!({ payload: { revision } })
      handlers.get("hub://changed")!({ payload: { revision } })
      handlers.get("executors://changed")!({ payload: { revision } })
      handlers.get("projects://changed")!({ payload: { projectId: "prj_1", revision } })
      handlers.get("monitor://changed")!({ payload: { assetId: "ast_1", status: { assetId: "ast_1" }, revision } })
    }
    expect(fake.connection).toHaveBeenCalledExactlyOnceWith(connection)
    expect(fake.guard).toHaveBeenCalledExactlyOnceWith(statuses)
    expect(fake.update).toHaveBeenCalledExactlyOnceWith(status)
    expect(fake.setup).toHaveBeenCalledExactlyOnceWith(setup)
    // memory://changed 与 projects://changed 各触发一次图谱与共享记忆刷新
    expect(fake.memory).toHaveBeenCalledTimes(2)
    expect(fake.tasks).toHaveBeenCalledExactlyOnceWith("tsk_1")
    expect(fake.remote).toHaveBeenCalledTimes(1)
    expect(fake.hub).toHaveBeenCalledTimes(1)
    expect(fake.executors).toHaveBeenCalledTimes(1)
    expect(fake.projects).toHaveBeenCalledTimes(1)
    for (const revision of [3, 2, 3]) {
      handlers.get("monitor://alert")!({ payload: { alerts: [{ alertId: "alt_1" }], revision } })
    }
    handlers.get("monitor://locate-event")!({
      payload: { assetId: "ast_1", eventId: "ev_1", observedAtMs: 1_766_124_000_000 },
    })
    expect(fake.monitor).toHaveBeenCalledTimes(1)
    expect(fake.monitorAlert).toHaveBeenCalledExactlyOnceWith([{ alertId: "alt_1" }])
    expect(fake.locateHealthEvent).toHaveBeenCalledExactlyOnceWith("ast_1", "ev_1", 1_766_124_000_000)
    expect(handlers.has("execution://changed")).toBe(false)
    expect(handlers.has("execution://focus")).toBe(false)
    const progress = {
      assetId: "ast_1",
      stage: "transfer-binary",
      stepIndex: 2,
      totalSteps: 4,
      steps: ["inspect-remote", "verify-artifact", "transfer-binary", "activate-service"],
    }
    handlers.get("monitor://progress")!({ payload: progress })
    expect(fake.monitorProgress).toHaveBeenCalledExactlyOnceWith(progress)
    fake.endpoints.mockResolvedValue([])
    handlers.get("monitor://endpoint")!({ payload: { endpointId: "ep_1" } })
    expect(fake.endpoints).toHaveBeenCalledTimes(1)
    expect(activeOffs).toHaveLength(24)
    unsubscribe()
    for (const off of [...failedOffs, ...activeOffs])
      expect(off).toHaveBeenCalledTimes(1)
  })
})
