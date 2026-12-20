import { describe, expect, it } from "vitest"
import type { CompileStatus, Delivery, Inclusion, Target } from "@/bindings"
import { assetDeliverySummary, countDeliveredForAsset, deliveryOutcome, sharedDeliveryUndeliveredNote, sharingKeys, targetSyncOutcome } from "./deliveryFeedback"

const target = (id: string, agentKey = id): Target => ({ id, envId: "windows", agent: "custom", agentKey, label: id, path: `C:\\test\\${id}`, enabled: true, detected: true })
const inclusion = (t: Target, included = true): Inclusion => ({ assetId: "asset", envId: t.envId, agentKey: t.agentKey, included })
const delivery = (t: Target, status: Delivery["status"] = "ok", unitId = t.id): Delivery => ({ id: `d-${t.id}`, targetId: t.id, envId: t.envId, path: `${t.path}\\cloudlink-servers`, status, unitId, checkedAt: "2026-11-13T00:00:00Z" })
const blocked = (t: Target): CompileStatus => ({ envId: t.envId, agentKey: t.agentKey, blocked: true, compiledAt: null, errors: 1, warnings: 0, lint: [] })

describe("P8 真实送达反馈", () => {
  it("仅选择或列入不算已同步，失败副本不算，受阻旧副本也不算", () => {
    const t = target("one"), inc = [inclusion(t)]
    expect(countDeliveredForAsset("asset", inc, [], [t])).toBe(0)
    expect(countDeliveredForAsset("asset", inc, [delivery(t, "conflict")], [t])).toBe(0)
    expect(countDeliveredForAsset("asset", inc, [delivery(t)], [t], [blocked(t)])).toBe(0)
    expect(countDeliveredForAsset("asset", inc, [delivery(t)], [t])).toBe(1)
    expect(countDeliveredForAsset("asset", inc, [delivery(t)], [{ ...t, enabled: false }])).toBe(0)
  })

  it("同一物理目录只计一个，跨环境共用不另计一份", () => {
    const a = target("common"), b = target("trae"), wsl = { ...target("wsl"), envId: "wsl:Ubuntu" as const }
    const ds = [delivery(a, "ok", "unit"), delivery(b, "ok", "unit"), { ...delivery(wsl, "shared", "unit"), statusDetail: { id: "shared-windows" } }]
    expect(countDeliveredForAsset("asset", [a, b, wsl].map((t) => inclusion(t)), ds, [a, b, wsl])).toBe(1)
    const outcome = deliveryOutcome("asset", [a.agentKey, b.agentKey, wsl.agentKey], true, { inclusions: [a, b, wsl].map((t) => inclusion(t)), deliveries: ds, statuses: [] }, [a, b, wsl])
    expect(outcome.complete).toBe(false)
    expect(outcome.problems.map((p) => p.id)).toEqual(["shared-windows"])
  })

  it("共用状态说明不等于同步失败；选择不一致仍明确提示", () => {
    const a = target("a"), b = target("b")
    const d = { ...delivery(a), sharedAgentKeys: ["a", "b"], statusDetail: { id: "shared-directory" } }
    const snapshot = { inclusions: [inclusion(a)], deliveries: [d], statuses: [] }
    expect(deliveryOutcome("asset", ["a"], true, snapshot, [a]).complete).toBe(true)
    expect(sharingKeys("a", [d])).toEqual(["a", "b"])
    expect(targetSyncOutcome([a], snapshot).problems).toEqual([])
    const mismatch = { ...d, status: "missing" as const, statusDetail: { id: "shared-selection-mismatch" } }
    expect(deliveryOutcome("asset", ["a"], true, { ...snapshot, deliveries: [mismatch] }, [a, b]).problems[0].id).toBe("shared-selection-mismatch")
  })

  it("共用副本成功不代表未进入交集的资源已送达，独立目录仍照常计数", () => {
    const shared = target("shared"), independent = target("independent")
    const copy = { ...delivery(shared), assetIds: ["other-resource"], statusDetail: { id: "shared-selection-mismatch" } }
    const snapshot = { inclusions: [inclusion(shared), inclusion(independent)], deliveries: [copy, { ...delivery(independent), assetIds: ["asset"] }], statuses: [] }
    expect(countDeliveredForAsset("asset", snapshot.inclusions, snapshot.deliveries, [shared, independent])).toBe(1)
    const outcome = deliveryOutcome("asset", [shared.agentKey, independent.agentKey], true, snapshot, [shared, independent])
    expect(outcome.complete).toBe(false)
    expect(outcome.problems.map((problem) => problem.id)).toEqual(["shared-selection-mismatch"])
    const provided = { ...copy, assetIds: ["asset"] }
    expect(deliveryOutcome("asset", [shared.agentKey], true, { ...snapshot, deliveries: [provided] }, [shared]).complete).toBe(true)
    expect(deliveryOutcome("asset", [shared.agentKey], false, { ...snapshot, inclusions: [inclusion(shared, false)] }, [shared]).complete).toBe(true)
  })

  it("未列入、写入失败和部分成功分别反馈", () => {
    const a = target("a"), b = target("b"), c = target("c")
    const snapshot = { inclusions: [inclusion(a), { ...inclusion(b, false), reason: { id: "no-key-in-env" as const } }, inclusion(c)], deliveries: [delivery(a), delivery(b), { ...delivery(c, "broken"), statusDetail: { id: "path-unavailable" } }], statuses: [] }
    const outcome = deliveryOutcome("asset", ["a", "b", "c"], true, snapshot, [a, b, c])
    expect(outcome.count).toBe(1)
    expect(outcome.complete).toBe(false)
    expect(outcome.problems.map((p) => p.id)).toEqual(["no-key-in-env", "path-unavailable"])
  })

  it.each(["no-key-in-env", "include-missing", "not-written"] as const)("未列入的 %s 原因不能被实际副本的资源清单掩盖", (id) => {
    const t = target("one")
    const snapshot = { inclusions: [{ ...inclusion(t, false), reason: { id } }], deliveries: [{ ...delivery(t), assetIds: ["other-resource"] }], statuses: [] }
    for (const d of [snapshot.deliveries[0], { ...snapshot.deliveries[0], statusDetail: { id: "shared-selection-mismatch" } }]) {
      const outcome = deliveryOutcome("asset", [t.agentKey], true, { ...snapshot, deliveries: [d] }, [t])
      expect(outcome.count).toBe(0)
      expect(outcome.complete).toBe(false)
      expect(outcome.problems.map((problem) => problem.id)).toEqual([id])
    }
  })

  it("撤回只需从副本移除这项资源，共用副本仍供其他资源或成员使用", () => {
    const a = target("a")
    const snapshot = { inclusions: [inclusion(a, false)], deliveries: [delivery(a)], statuses: [] }
    expect(deliveryOutcome("asset", ["a"], false, snapshot, [a]).complete).toBe(true)
    expect(deliveryOutcome("asset", ["a"], false, { ...snapshot, inclusions: [inclusion(a)] }, [a]).problems[0].id).toBe("withdraw-failed")
    expect(deliveryOutcome("asset", ["a"], false, { ...snapshot, deliveries: [delivery(a, "broken")] }, [a]).complete).toBe(false)
  })

  it("没有已启用目标不能宣称成功；空资源启用不宣称已有副本", () => {
    const a = target("a"), empty = { inclusions: [], deliveries: [], statuses: [] }
    expect(deliveryOutcome("asset", ["a"], true, empty, []).complete).toBe(false)
    expect(targetSyncOutcome([a], empty)).toEqual({ resources: 0, problems: [] })
    expect(targetSyncOutcome([a], { ...empty, statuses: [blocked(a)] }).problems[0].id).toBe("compile-blocked")
  })

  it("P16c：共用目录选择不一致时分别统计已选目标数、已送达目录数、待送达标记与缺选成员", () => {
    const claude: Target = { id: "t-claude", envId: "windows", agent: "claude-code", agentKey: "claude-code", label: "Claude Code", path: "C:\\shared", enabled: true, detected: true }
    const universal: Target = { id: "t-uni", envId: "windows", agent: "universal", agentKey: "universal", label: "通用目录", path: "C:\\shared", enabled: true, detected: true }
    const antigravity: Target = { id: "t-agy", envId: "windows", agent: "antigravity", agentKey: "antigravity", label: "Antigravity", path: "C:\\agy", enabled: true, detected: true }
    const targets = [claude, universal, antigravity]
    const asset = { id: "asset", agent: { agents: ["universal", "antigravity"], mode: "confirm-changes" as const } }
    const inclusions = [inclusion(universal), inclusion(antigravity)]
    const deliveries: Delivery[] = [
      { ...delivery(claude, "ok", "unit-shared"), sharedAgentKeys: ["claude-code", "universal"], assetIds: ["other"], statusDetail: { id: "shared-selection-mismatch" } },
      { ...delivery(universal, "ok", "unit-shared"), sharedAgentKeys: ["claude-code", "universal"], assetIds: ["other"], statusDetail: { id: "shared-selection-mismatch" } },
      { ...delivery(antigravity, "ok", "unit-agy"), assetIds: ["asset", "other"] },
    ]
    const summary = assetDeliverySummary(asset, inclusions, deliveries, targets)
    expect(summary.selectedCount).toBe(2)
    expect(summary.deliveredDirCount).toBe(1)
    expect(summary.undeliveredKeys.has("universal")).toBe(true)
    expect(summary.undeliveredKeys.get("universal")).toContain("Claude Code")
    expect(summary.undeliveredKeys.has("antigravity")).toBe(false)
    expect(summary.sharedReasons).toHaveLength(1)
    expect(summary.sharedReasons[0].missingNames).toContain("Claude Code")
    // targetSyncOutcome 也按 assetIds 交集计数，不虚报未送达资源
    expect(targetSyncOutcome([universal], { inclusions, deliveries, statuses: [] }).resources).toBe(0)
    expect(targetSyncOutcome([antigravity], { inclusions, deliveries, statuses: [] }).resources).toBe(1)

    // Review #06: sharedDeliveryUndeliveredNote 按 targetId 查找（即便 delivery.id 为 dlv_<targetId>），并覆盖交集为空的情况
    const dlvWithBackendIds: Delivery[] = [
      { ...delivery(claude, "ok", "unit-shared"), id: "dlv_t-claude", sharedAgentKeys: ["claude-code", "universal"], assetIds: ["other"], statusDetail: { id: "shared-selection-mismatch" } },
      { ...delivery(universal, "ok", "unit-shared"), id: "dlv_t-uni", sharedAgentKeys: ["claude-code", "universal"], assetIds: ["other"], statusDetail: { id: "shared-selection-mismatch" } },
      { ...delivery(antigravity, "ok", "unit-agy"), id: "dlv_t-agy", assetIds: ["asset", "other"] },
    ]
    const undeliveredNote = sharedDeliveryUndeliveredNote(asset, "Cloudflare", "windows", "universal", "通用目录", dlvWithBackendIds, targets)
    expect(undeliveredNote).not.toBeNull()
    expect(undeliveredNote).toContain("尚未写入")
    expect(undeliveredNote).toContain("Claude Code")
    expect(sharedDeliveryUndeliveredNote(asset, "Cloudflare", "windows", "antigravity", "Antigravity", dlvWithBackendIds, targets)).toBeNull()

    // 共用目录交集完全为空（status: "missing" + shared-selection-mismatch，assetIds 省略）同样提示未送达
    const emptyIntersection: Delivery[] = [
      { ...delivery(universal, "missing", "unit-shared"), id: "dlv_t-uni", sharedAgentKeys: ["claude-code", "universal"], statusDetail: { id: "shared-selection-mismatch" } },
    ]
    expect(sharedDeliveryUndeliveredNote(asset, "Cloudflare", "windows", "universal", "通用目录", emptyIntersection, targets)).toContain("Claude Code")
  })
})
