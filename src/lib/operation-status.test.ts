import { describe, expect, it } from "vitest"

import type { Operation } from "@/bindings"
import { copy } from "./copy"
import { operationRiskReason, operationStatus } from "./operation-status"

const operation = (fields: Partial<Operation> = {}): Operation => ({ id: "op", assetId: "asset", envId: "windows", at: "2026-11-15T00:00:00Z", sessionId: "", command: "uptime", cwd: "D:/fixture", decision: "allowed", ...fields })

describe("许可和执行结果分开", () => {
  it("旧hook放行不是执行成功", () => {
    expect(operationStatus(operation())).toEqual({ text: copy.feed.allowed, tone: "off" })
    expect(operationStatus(operation({ source: "hook", executionState: "succeeded", exitCode: 0 }))).toEqual({ text: copy.feed.allowed, tone: "off" })
  })
  it("旧审批已失效，已派发的旧请求结果未知", () => {
    for (const state of ["waiting", "approved"] as const) expect(operationStatus(operation({ source: "runner", checked: true, executionState: state })).tone).toBe("off")
    for (const state of ["dispatching", "running"] as const) expect(operationStatus(operation({ source: "runner", checked: true, executionState: state })).tone).toBe("warn")
  })
  it("只有已受检且实际退出0的runner结果显示成功", () => {
    expect(operationStatus(operation({ source: "runner", checked: true, executionState: "succeeded", exitCode: 0 })).tone).toBe("ok")
    expect(operationStatus(operation({ source: "runner", checked: true, executionState: "succeeded" })).tone).toBe("warn")
    expect(operationStatus(operation({ source: "runner", executionState: "succeeded", exitCode: 0 })).tone).not.toBe("ok")
  })
  it("启动失败、非零和未知分开", () => {
    expect(operationStatus(operation({ source: "runner", checked: true, executionState: "failed" })).text).toBe(copy.execution.startFailed)
    expect(operationStatus(operation({ source: "runner", checked: true, executionState: "failed", exitCode: 2 })).text).toBe(copy.execution.state.failed)
    expect(operationStatus(operation({ source: "runner", checked: true, executionState: "unknown" })).text).toBe(copy.execution.state.unknown)
  })
  it("未受检不冒称护栏检查或成功", () => {
    expect(operationStatus(operation({ source: "runner", checked: false, executionState: "succeeded", exitCode: 0 }))).toEqual({ text: copy.execution.unchecked, tone: "warn" })
  })
  it("P16f 本机放行的高危或凭据记录保留执行成功并单独标出风险原因", () => {
    const allowedCred = operation({
      source: "runner",
      checked: true,
      decision: "allowed",
      executionState: "succeeded",
      exitCode: 0,
      reasonId: "credential-read",
    })
    expect(operationStatus(allowedCred)).toEqual({ text: copy.execution.state.succeeded, tone: "ok" })
    expect(operationRiskReason(allowedCred)).toBe("credential-read")
    expect(operationRiskReason(operation({ decision: "denied", reasonId: "credential-read" }))).toBeNull()
    expect(operationRiskReason(operation({ decision: "allowed" }))).toBeNull()
  })

  it("Review #04 & #05：Hook 请求确认单独呈现为已请求确认，执行失败仍保留独立 riskReasonId", () => {
    const hookAsk = operation({
      source: "hook",
      checked: true,
      decision: "asked",
      reasonId: "credential-read",
      riskReasonId: "credential-read",
    })
    expect(operationStatus(hookAsk)).toEqual({
      text: copy.feed.asked,
      tone: "warn",
    })
    expect(operationRiskReason(hookAsk)).toBe("credential-read")

    const failedRisk = operation({
      source: "runner",
      checked: true,
      decision: "allowed",
      executionState: "failed",
      reasonId: "execution-unavailable",
      riskReasonId: "credential-read",
    })
    expect(operationStatus(failedRisk).text).toBe(copy.execution.startFailed)
    expect(operationRiskReason(failedRisk)).toBe("credential-read")
  })
})
