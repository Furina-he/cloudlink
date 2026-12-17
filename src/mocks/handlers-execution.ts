import type { ExecutionState, Operation } from "@/bindings"
import { db, now, scenario } from "./state"

// Existing requests are display-only audit history after upgrading from v0.6.
const fixtureStates = new Set<ExecutionState>(["paused", "denied", "waiting", "approved", "dispatching", "running", "expired", "unknown", "succeeded", "failed"])
const requestedState = new URLSearchParams(window.location.search).get("execution") as ExecutionState | null
if (scenario === "approval" || requestedState && fixtureStates.has(requestedState)) {
  const state = requestedState ?? "waiting"
  for (let index = 0; index < 3; index++) {
    const requestId = `req_mock_${index}`
    const blocked = ["paused", "denied", "expired"].includes(state)
    const operation: Operation = {
      id: `exec_${requestId}`, requestId, epoch: db.runtime.epoch,
      assetId: "ast_sg_db", envId: "windows", source: "runner", checked: true,
      at: now(), executionState: state, decision: blocked ? "denied" : "allowed",
      reasonId: state === "paused" ? "execution-consent-unverified" : state === "denied" ? "execution-entry-mismatch" : undefined,
      caller: index === 0 ? { agent: "codex", provenance: "self-reported" } : index === 1 ? { agent: "claude-code", provenance: "self-reported" } : undefined,
      sessionId: index === 0 ? "codex-mock-thread" : "",
      command: ["docker compose down -v", "kubectl apply -f /opt/apps/api/deployment.yaml", "sh -c 'cd /opt/apps/api && ./deploy.sh --production'"][index],
      cwd: "D:/fixture/workspace",
      ...(state === "succeeded" ? { exitCode: 0, durationMs: 812 } : state === "failed" ? { exitCode: 1, durationMs: 812 } : {}),
    }
    db.operations.unshift(operation)
  }
}

export const executionHandlers = {
  get_runtime_status: () => ({ ...db.runtime, checkedAt: now() }),
}
