import { useMemo, useRef, useState } from "react"
import { useShallow } from "zustand/react/shallow"

import type { Asset } from "@/bindings"
import { AGENT_TILE_ON, AgentMark } from "@/components/app/AgentMark"
import { toast } from "@/components/ui/toast"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip"
import type { AgentOption } from "@/features/agents/agentKeys"
import { copy } from "@/lib/copy"
import { assetDeliverySummary, sharingKeys } from "@/lib/deliveryFeedback"
import { cn } from "@/lib/utils"
import { selectCanDistribute, selectGithubScopeProblem, useAssetStore } from "@/stores/assets"
import { useDeliveryStore } from "@/stores/deliveries"
import { useGithubStore } from "@/stores/github"
import { useSkillStore } from "@/stores/skills"
import { useTargetStore } from "@/stores/targets"
import { serverActions } from "./actions"

/** 检测/目标数据决定图标；同环境共用目录与待送达提示只附在现有图标上（P8a / P16c）。 */
export function AgentPicker({
  asset,
  agents,
  compact = false,
  className,
  labelledBy,
  describedBy,
}: {
  asset: Asset
  agents: AgentOption[]
  compact?: boolean
  className?: string
  labelledBy?: string
  describedBy?: string
}) {
  const groupRef = useRef<HTMLDivElement>(null)
  const [recheckingKey, setRecheckingKey] = useState<string | null>(null)
  const name = asset.name
  const can = selectCanDistribute(asset)
  const githubScopeUnverified = !can.ok && can.reason === "github-scope-unverified"
  const pending = useAssetStore((s) => s.pendingAgents[asset.id])
  const githubLoading = useGithubStore((s) => Boolean(s.byKey[asset.id]?.loading))
  const targets = useTargetStore((s) => s.targets)
  const deliveriesById = useDeliveryStore((s) => s.byId)
  const inclusions = useDeliveryStore((s) => s.inclusions)
  const statusesByKey = useSkillStore((s) => s.statusByKey)
  const sharedByKey = useDeliveryStore(
    useShallow((s) => {
      const deliveries = Object.values(s.byId)
      return Object.fromEntries(agents.map((a) => [a.key, sharingKeys(a.key, deliveries).join(",")]))
    })
  )
  const { undeliveredKeys } = useMemo(
    () =>
      assetDeliverySummary(
        asset,
        inclusions,
        Object.values(deliveriesById),
        targets,
        Object.values(statusesByKey)
      ),
    [asset, inclusions, deliveriesById, targets, statusesByKey]
  )
  const selected = asset.agent.agents

  const recheckForTarget = async (agent: AgentOption) => {
    if (githubLoading || recheckingKey) return
    setRecheckingKey(agent.key)
    try {
      await useGithubStore.getState().load({ assetId: asset.id, force: true })
      const latest = useAssetStore.getState().byId[asset.id] ?? asset
      const nowCan = selectCanDistribute(latest)
      const ghProblem = latest.type === "cli" ? selectGithubScopeProblem(latest) : null
      if (nowCan.ok) {
        toast.add({
          title: copy.github.recheckDoneClickAgain(agent.label),
          type: "success",
        })
      } else if (ghProblem) {
        toast.add({
          title:
            ghProblem.kind === "timeout"
              ? copy.github.timeoutStatus
              : copy.github.status[ghProblem.kind],
          type: "warning",
        })
      } else {
        toast.add({ title: copy.distributeBlock[nowCan.reason], type: "warning" })
      }
    } finally {
      setRecheckingKey(null)
      requestAnimationFrame(() => {
        groupRef.current
          ?.querySelector<HTMLButtonElement>(`button[data-agent-key="${CSS.escape(agent.key)}"]`)
          ?.focus({ preventScroll: true })
      })
    }
  }

  const onChange = (next: string[]) => {
    const added = next.find((k) => !selected.includes(k))
    const removed = selected.find((k) => !next.includes(k))
    const key = added ?? removed
    if (!key) return
    const agent = agents.find((a) => a.key === key)
    if (!agent) return
    if (added && githubScopeUnverified) {
      // P16c：登录有效但缺范围核对时，点击未选目标只触发就地范围刷新，不自动勾选
      void recheckForTarget(agent)
      return
    }
    serverActions.toggleAgent(asset, agent, !!added)
  }

  return (
    <ToggleGroup
      ref={groupRef}
      multiple
      variant="outline"
      size="sm"
      spacing={1}
      value={selected}
      onValueChange={onChange}
      aria-label={labelledBy ? undefined : copy.servers.agentsLabel(name)}
      aria-labelledby={labelledBy}
      aria-describedby={describedBy}
      className={cn("flex-wrap", className)}
    >
      {agents.map((a) => {
        const on = selected.includes(a.key)
        const busy = (!!pending && a.key in pending) || recheckingKey === a.key
        const isUndelivered = on && undeliveredKeys.has(a.key)
        const missingPeers = isUndelivered ? (undeliveredKeys.get(a.key) ?? "") : ""
        const shared = (sharedByKey[a.key] ? sharedByKey[a.key].split(",") : []).flatMap((key) => {
          const option = agents.find((item) => item.key === key)
          return option ? [option.label] : []
        })
        const tip = [
          a.readers.length
            ? copy.agents.readersTooltip(a.label, a.readers.map((b) => copy.brand[b]).join("、"))
            : a.label,
          isUndelivered ? copy.deliveryFeedback.pendingDotTip(missingPeers) : "",
          shared.length > 1 ? copy.deliveryFeedback.sharedHint(shared) : "",
          !on && !can.ok
            ? githubScopeUnverified
              ? copy.github.recheckToSelectTip
              : copy.distributeBlock[can.reason]
            : "",
        ]
          .filter(Boolean)
          .join("\n")
        const tile = compact
          ? "relative size-7 border-transparent bg-transparent px-0 hover:bg-foreground/6"
          : "relative max-w-44"
        const disabled = !on && !can.ok && !githubScopeUnverified
        return (
          <Tooltip key={a.key}>
            <TooltipTrigger
              render={
                <ToggleGroupItem
                  value={a.key}
                  data-agent-key={a.key}
                  data-delivery-pending={isUndelivered || undefined}
                  disabled={disabled || (githubScopeUnverified && githubLoading && !on)}
                  aria-busy={busy || undefined}
                  aria-label={copy.servers.agentToggle(name, a.label)}
                  className={cn(
                    tile,
                    AGENT_TILE_ON[a.agent],
                    busy && "animate-pulse",
                    !compact && (on ? "text-foreground" : "text-muted-foreground")
                  )}
                />
              }
            >
              <AgentMark agent={a.agent} label={a.label} lit={on} />
              {!compact && <span className="truncate">{a.short}</span>}
              {isUndelivered && (
                <span
                  aria-hidden
                  className="pointer-events-none absolute top-0.5 right-0.5 size-1.5 rounded-full bg-warning ring-1 ring-card"
                />
              )}
            </TooltipTrigger>
            <TooltipContent className="whitespace-pre-line">{tip}</TooltipContent>
          </Tooltip>
        )
      })}
    </ToggleGroup>
  )
}
