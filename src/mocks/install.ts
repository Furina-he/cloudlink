// Mock 后端（PRD 7.8）：在普通浏览器里模拟全部 IPC 命令与后端事件
import { mockIPC } from "@tauri-apps/api/mocks"

import { agentHandlers } from "./handlers-agents"
import { cliHandlers } from "./handlers-cli"
import { delegationHandlers } from "./handlers-delegation"
import { githubHandlers } from "./handlers-github"
import { hubHandlers } from "./handlers-hub"
import { executionHandlers } from "./handlers-execution"
import { connectionHandlers } from "./handlers-connection"
import { memoryHandlers } from "./handlers-memory"
import { miscHandlers } from "./handlers-misc"
import { monitorHandlers } from "./handlers-monitor"
import { probeHandlers } from "./handlers-probe"
import { projectHandlers } from "./handlers-projects"
import { remoteHandlers } from "./handlers-remote"
import { serverHandlers } from "./handlers-servers"
import { taskHandlers } from "./handlers-tasks"
import { updateHandlers } from "./handlers-update"
import { db, fail, LATENCY, recompile, scenario, sleep } from "./state"

let failListAssets = scenario === "fail" ? 2 : 0

type Args = Record<string, unknown>

const handlers: Record<string, (args: Args) => unknown> = {
  detect_environments: () => db.environments,
  list_ssh_hosts: () => db.sshHosts,
  list_assets: () => {
    if (failListAssets > 0) {
      failListAssets--
      fail("internal", { message: "database is locked" })
    }
    return db.assets
  },
  ...serverHandlers,
  ...cliHandlers,
  ...githubHandlers,
  ...executionHandlers,
  ...connectionHandlers,
  ...probeHandlers,
  ...projectHandlers,
  ...memoryHandlers,
  ...taskHandlers,
  ...remoteHandlers,
  ...hubHandlers,
  ...monitorHandlers,
  ...delegationHandlers,
  ...agentHandlers,
  ...miscHandlers,
  ...updateHandlers,
}

export function installMocks() {
  // 启动时算一次列入和编译状态，不发事件（前端还没订阅）
  recompile({ silent: true })
  mockIPC(
    async (cmd, payload) => {
      const handler = handlers[cmd]
      if (!handler) {
        console.warn(`[mock] 未实现的命令：${cmd}`)
        return null
      }
      await sleep(LATENCY)
      // 返回副本，避免界面层意外改到 Mock 数据库
      return structuredClone(await handler((payload ?? {}) as Args))
    },
    { shouldMockEvents: true }
  )
  // @tauri-apps/api 2.12.4 sends eventId, while its mock unlisten still reads id.
  // Keep StrictMode cleanup faithful to the native event plugin until upstream aligns them.
  const internals = (
    window as unknown as {
      __TAURI_INTERNALS__: {
        invoke: typeof import("@tauri-apps/api/core").invoke
      }
    }
  ).__TAURI_INTERNALS__
  const mockInvoke = internals.invoke
  internals.invoke = (command, payload, options) =>
    mockInvoke(
      command,
      command === "plugin:event|unlisten" && payload && "eventId" in payload
        ? { ...payload, id: payload.eventId }
        : payload,
      options
    )
}
