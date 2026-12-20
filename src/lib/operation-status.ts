import type { GuardReasonId, Operation } from "@/bindings"
import type { DotTone } from "@/components/app/StatusDot"
import { copy } from "./copy"

const ALLOWED_RISK_REASONS: ReadonlySet<GuardReasonId> = new Set<GuardReasonId>([
  "credential-read",
  "cli-env-export",
  "github-repo-delete",
  "github-default-force",
  "github-delete",
  "github-dangerous",
  "volume-delete",
  "data-delete",
  "cli-destroy",
  "host-reboot",
  "firewall",
  "ssh-config",
  "critical-service",
  "opaque-script",
  "file-transfer",
  "read-only",
  "cli-write",
])

/** 本机放行或请求确认且命中高危/凭据分类时返回对应风险原因，即使后续执行超时/失败也保留风险标记（P16f）。 */
export function operationRiskReason(operation: Operation): GuardReasonId | null {
  if (operation.decision === "denied") return null
  if (operation.riskReasonId && ALLOWED_RISK_REASONS.has(operation.riskReasonId)) {
    return operation.riskReasonId
  }
  if (!operation.reasonId) return null
  return ALLOWED_RISK_REASONS.has(operation.reasonId) ? operation.reasonId : null
}

/** Permission decisions and observed execution outcomes are deliberately not interchangeable. */
export function operationStatus(operation: Operation): { text: string; tone: DotTone } {
  if (operation.checked === false || operation.source === "runner" && operation.checked !== true) return { text: copy.execution.unchecked, tone: "warn" }
  if (operation.source === "runner" && operation.executionState) {
    const state = operation.executionState
    if (state === "succeeded" && operation.exitCode !== 0) return { text: copy.execution.state.unknown, tone: "warn" }
    if (state === "failed" && operation.exitCode === undefined) return { text: copy.execution.startFailed, tone: "err" }
    const tone: DotTone = state === "succeeded" ? "ok" : ["failed", "denied", "rejected"].includes(state) ? "err" : ["paused", "expired", "unknown", "running", "dispatching"].includes(state) ? "warn" : "off"
    return { text: copy.execution.state[state], tone }
  }
  if (operation.decision === "denied") return { text: copy.feed.denied, tone: "err" }
  if (operation.decision === "asked") return { text: copy.feed.asked, tone: "warn" }
  if (operation.reasonId === "unparsed") return { text: copy.feed.unparsed, tone: "warn" }
  return { text: copy.feed.allowed, tone: "off" }
}
