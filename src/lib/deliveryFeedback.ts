// 选择、列入、编译与物理副本不是同一个状态。仅当前成功副本能算已同步（P8a）。
import type { Asset, CompileStatus, Delivery, EnvId, Inclusion, Target } from "@/bindings"
import { copy } from "@/lib/copy"

export interface DeliverySnapshot {
  inclusions: Inclusion[]
  deliveries: Delivery[]
  statuses: CompileStatus[]
}
export interface DeliveryProblem {
  target: Target
  id: string
  params?: Record<string, string | number>
}

export interface SharedDeliveryReason {
  key: string
  envId: EnvId
  sharedNames: string
  missingNames: string
}

const targetLabel = (t: Target) => (t.agent === "custom" ? t.label : copy.agent[t.agent])

/** P16c：按资源分别统计已选目标数、实际送达物理目录数、待送达的已选目标与共用目录缺选原因 */
export function assetDeliverySummary(
  asset: Pick<Asset, "id" | "agent">,
  inclusions: Inclusion[],
  deliveries: Delivery[],
  targets: Target[],
  statuses: CompileStatus[] = []
): {
  selectedCount: number
  deliveredDirCount: number
  undeliveredKeys: Map<string, string>
  sharedReasons: SharedDeliveryReason[]
} {
  const enabledTargets = targets.filter((t) => t.enabled)
  const enabledKeys = new Set(enabledTargets.map((t) => t.agentKey))
  const selectedKeys = [...new Set(asset.agent.agents.filter((k) => enabledKeys.has(k)))]
  const deliveredDirCount = countDeliveredForAsset(asset.id, inclusions, deliveries, enabledTargets, statuses)

  const undeliveredKeys = new Map<string, string>()
  const sharedReasonsMap = new Map<string, SharedDeliveryReason>()

  for (const agentKey of selectedKeys) {
    const keyTargets = enabledTargets.filter((t) => t.agentKey === agentKey)
    let anyDelivered = false
    const missingForKey = new Set<string>()
    for (const target of keyTargets) {
      const inc = inclusions.find((i) => i.assetId === asset.id && i.envId === target.envId && i.agentKey === target.agentKey)
      const blocked = statuses.some((s) => s.envId === target.envId && s.agentKey === target.agentKey && s.blocked)
      const d = deliveries.find((item) => item.targetId === target.id)
      const ok = Boolean(inc?.included && !blocked && d?.status === "ok" && (!d.assetIds || d.assetIds.includes(asset.id)))
      if (ok) {
        anyDelivered = true
        continue
      }
      if (d?.sharedAgentKeys && d.sharedAgentKeys.length > 1 && (!d.assetIds || !d.assetIds.includes(asset.id))) {
        const peerTargets = enabledTargets.filter(
          (item) => item.envId === target.envId && d.sharedAgentKeys!.includes(item.agentKey)
        )
        const missingPeers = peerTargets.filter((item) => !asset.agent.agents.includes(item.agentKey))
        if (missingPeers.length > 0) {
          const sharedNames = [...new Set(peerTargets.map(targetLabel))].join("、")
          const missingNames = [...new Set(missingPeers.map(targetLabel))].join("、")
          missingPeers.forEach((p) => missingForKey.add(targetLabel(p)))
          const unitKey = `${d.envId}|${d.unitId ?? d.targetId}`
          if (!sharedReasonsMap.has(unitKey)) {
            sharedReasonsMap.set(unitKey, {
              key: unitKey,
              envId: d.envId,
              sharedNames,
              missingNames,
            })
          }
        }
      }
    }
    if (!anyDelivered) {
      undeliveredKeys.set(agentKey, [...missingForKey].join("、"))
    }
  }

  return {
    selectedCount: selectedKeys.length,
    deliveredDirCount,
    undeliveredKeys,
    sharedReasons: [...sharedReasonsMap.values()],
  }
}

export function countDeliveredForAsset(assetId: string, inclusions: Inclusion[], deliveries: Delivery[], targets: Target[], statuses: CompileStatus[] = []): number {
  const units = new Set<string>()
  for (const target of targets.filter((t) => t.enabled)) {
    const included = inclusions.some((i) => i.assetId === assetId && i.envId === target.envId && i.agentKey === target.agentKey && i.included)
    const blocked = statuses.some((s) => s.envId === target.envId && s.agentKey === target.agentKey && s.blocked)
    const d = deliveries.find((d) => d.targetId === target.id)
    if (included && !blocked && d?.status === "ok" && (!d.assetIds || d.assetIds.includes(assetId))) units.add(d.unitId ?? `${d.envId}|${d.targetId}`)
  }
  return units.size
}

export function deliveryOutcome(assetId: string, agentKeys: string[], on: boolean, snapshot: DeliverySnapshot, targets: Target[]) {
  const intended = targets.filter((t) => t.enabled && agentKeys.includes(t.agentKey))
  const problems: DeliveryProblem[] = []
  for (const target of intended) {
    const d = snapshot.deliveries.find((d) => d.targetId === target.id)
    const inc = snapshot.inclusions.find((i) => i.assetId === assetId && i.envId === target.envId && i.agentKey === target.agentKey)
    const blocked = snapshot.statuses.some((s) => s.envId === target.envId && s.agentKey === target.agentKey && s.blocked)
    let id: string | undefined, params: DeliveryProblem["params"]
    if (on && inc?.included && d?.statusDetail?.id === "shared-selection-mismatch" && !d.assetIds?.includes(assetId)) { id = d.statusDetail.id; params = d.statusDetail.params }
    else if (on && inc?.included && d?.status === "ok" && d.assetIds && !d.assetIds.includes(assetId)) id = "shared-selection-mismatch"
    else if (d && d.status !== "ok" && !(!on && ["missing", "shared"].includes(d.status))) { id = d.statusDetail?.id ?? d.status; params = d.statusDetail?.params }
    else if (!on && inc?.included) id = "withdraw-failed"
    else if (on && blocked) id = "compile-blocked"
    else if (on && !inc?.included) { id = inc?.reason?.id ?? "not-included"; params = inc?.reason?.params }
    else if (on && !d) id = "missing"
    if (id) problems.push({ target, id, params })
  }
  const count = countDeliveredForAsset(assetId, snapshot.inclusions, snapshot.deliveries, intended, snapshot.statuses)
  return { count, problems, complete: intended.length > 0 && problems.length === 0 }
}

export function deliveryReasonText(id: string, params?: Record<string, string | number>): string {
  if (copy.deliveryFeedback.reasons[id]) return copy.deliveryFeedback.reasons[id]
  if (Object.hasOwn(copy.inclusionReason, id)) return copy.inclusionReason[id as keyof typeof copy.inclusionReason](params)
  return copy.deliveryFeedback.reasons.broken
}

export function deliveryProblemsText(problems: DeliveryProblem[]): string {
  return problems.map((p) => copy.deliveryFeedback.targetProblem(p.target.agent === "custom" ? p.target.label : copy.agent[p.target.agent], copy.env.short(p.target.envId), deliveryReasonText(p.id, p.params))).join("\n")
}

/** 启用目标也只能根据真实副本反馈；空 Skill 不冒充已同步。 */
export function targetSyncOutcome(targets: Target[], snapshot: DeliverySnapshot) {
  const problems: DeliveryProblem[] = []
  const resources = new Set<string>()
  for (const target of targets.filter((t) => t.enabled)) {
    const d = snapshot.deliveries.find((d) => d.targetId === target.id)
    const included = snapshot.inclusions.filter((i) => i.envId === target.envId && i.agentKey === target.agentKey && i.included)
    const blocked = snapshot.statuses.some((s) => s.envId === target.envId && s.agentKey === target.agentKey && s.blocked)
    const id = d?.statusDetail?.id === "shared-selection-mismatch" ? d.statusDetail.id
      : d && d.status !== "ok" && d.status !== "missing" ? d.statusDetail?.id ?? d.status
      : blocked ? "compile-blocked"
      : included.length && d?.status !== "ok" ? "missing" : undefined
    if (id) problems.push({ target, id, params: d?.statusDetail?.params })
    if (!blocked && d?.status === "ok") {
      included
        .filter((i) => !d.assetIds || d.assetIds.includes(i.assetId))
        .forEach((i) => resources.add(i.assetId))
    }
  }
  return { resources: resources.size, problems }
}

/** 同一真实目录的信息只出现在已检测目标的提示里，不新增共享目录行。 */
export function sharingKeys(agentKey: string, deliveries: Delivery[]): string[] {
  return [...new Set(deliveries.filter((d) => d.sharedAgentKeys?.includes(agentKey)).flatMap((d) => d.sharedAgentKeys ?? []))]
}

/**
 * P16c：判断资源在共用物理目录中是否因未同时勾选共用成员而未实际送达。
 * 统一按 `delivery.targetId === target.id` 查找（不能用 `deliveriesById[target.id]`），
 * 同时覆盖非空交集未包含与空交集（`status === "missing"` / `shared-selection-mismatch`）两种场景。
 */
export function sharedDeliveryUndeliveredNote(
  asset: Pick<Asset, "id" | "agent">,
  displayName: string,
  envId: EnvId,
  agentKey: string,
  targetLabelText: string,
  deliveries: Delivery[],
  targets: Target[]
): string | null {
  const enabledTargets = targets.filter((t) => t.enabled)
  const matchedTarget = enabledTargets.find((t) => t.envId === envId && t.agentKey === agentKey)
  if (!matchedTarget) return null
  const dlv = deliveries.find((d) => d.targetId === matchedTarget.id)
  if (!dlv?.sharedAgentKeys || dlv.sharedAgentKeys.length <= 1) return null
  const deliveredHere = dlv.status === "ok" && Boolean(dlv.assetIds?.includes(asset.id))
  if (deliveredHere) return null
  const missingPeers = enabledTargets
    .filter((t) => t.envId === envId && dlv.sharedAgentKeys!.includes(t.agentKey) && !asset.agent.agents.includes(t.agentKey))
    .map(targetLabel)
  if (missingPeers.length === 0) return null
  return copy.preview.sharedNotDelivered(displayName, targetLabelText, [...new Set(missingPeers)].join("、"))
}
