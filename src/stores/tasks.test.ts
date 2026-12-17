import { describe, expect, it } from "vitest"

import type { Task } from "@/bindings"
import { isTaskAttention, isTaskEnded } from "./tasks"

function makeTask(overrides: Partial<Task> = {}): Task {
  return {
    id: "tsk_1",
    taskKey: "deploy-fix",
    title: "修复部署跳转",
    goal: "修复下载跳转",
    assetIds: ["ast_hk_edge"],
    status: "in-progress",
    readOnlyPhase: false,
    deviceLabel: "本机",
    revision: 1,
    verifiedResults: [],
    excludedItems: [],
    decisions: [],
    changesSummary: [],
    resultUnknown: false,
    openQuestions: [],
    userConventions: [],
    nextSteps: [],
    operationIds: [],
    delivery: {
      codeChange: { status: "not-started" },
      testBuild: { status: "not-started" },
      commitPush: { status: "not-started" },
      deploy: { status: "not-started" },
      onlineVerify: { status: "not-started" },
      userGoal: { status: "not-started" },
    },
    workspaceDiffs: [],
    runs: [],
    latestHandoffRevision: 1,
    handoffArchived: false,
    createdAt: "2026-12-17T00:00:00Z",
    updatedAt: "2026-12-17T00:00:00Z",
    ...overrides,
  }
}

describe("task store selectors", () => {
  it("distinguishes ended statuses from active ones", () => {
    expect(isTaskEnded("completed")).toBe(true)
    expect(isTaskEnded("failed")).toBe(true)
    expect(isTaskEnded("cancelled")).toBe(true)
    expect(isTaskEnded("in-progress")).toBe(false)
    expect(isTaskEnded("needs-verification")).toBe(false)
    expect(isTaskEnded("waiting-confirmation")).toBe(false)
  })

  it("flags attention for open tasks with unknown outcomes or waiting states only", () => {
    expect(isTaskAttention(makeTask({ status: "in-progress", resultUnknown: false }))).toBe(false)
    expect(isTaskAttention(makeTask({ status: "in-progress", resultUnknown: true }))).toBe(true)
    expect(isTaskAttention(makeTask({ status: "needs-verification", resultUnknown: false }))).toBe(true)
    expect(isTaskAttention(makeTask({ status: "waiting-confirmation" }))).toBe(true)
    expect(isTaskAttention(makeTask({ status: "completed", resultUnknown: true }))).toBe(false)
  })
})
