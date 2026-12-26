// 全宽资源详情的公共部分：资料以查看为主，权限仍独立即时控制（P8 D6）。
import { ChevronLeftIcon, ChevronRightIcon, InfoIcon } from "lucide-react"
import { useEffect, useMemo, useState, type ReactNode, type RefObject } from "react"
import type { Asset, Operation } from "@/bindings"
import { FoldRow, ListGroup, ListNote, PrefRow } from "@/components/app/SettingsList"
import { Button } from "@/components/ui/button"
import { Item } from "@/components/ui/item"
import { ScrollArea } from "@/components/ui/scroll-area"
import { Trace } from "@/components/ui/trace"
import { useAgentOptions } from "@/features/agents/agentKeys"
import { copy } from "@/lib/copy"
import { assetDeliverySummary } from "@/lib/deliveryFeedback"
import { cn } from "@/lib/utils"
import { useAssetStore } from "@/stores/assets"
import { useDeliveryStore } from "@/stores/deliveries"
import { useNotesStore } from "@/stores/notes"
import { useOperationStore } from "@/stores/operations"
import { selectAssetRemoteSummary, useRemoteStore } from "@/stores/remote"
import { useTargetStore } from "@/stores/targets"
import { useSkillStore } from "@/stores/skills"
import { useUIStore } from "@/stores/ui"
import { AgentPicker } from "./AgentPicker"
import { ModeToggle } from "./ModeSwitch"
import { RemoteAssetGrantDialog } from "./RemoteAssetGrantDialog"
import { OperationLine } from "./sections/OperationsSection"

const NO_OPS: Operation[] = []

export function DetailGroup({ title, action, children }: { title: string; action?: ReactNode; children: ReactNode }) {
  return <section className="flex flex-col gap-2"><div className="flex min-h-7 items-center gap-2"><h3 className="text-[13px] font-semibold">{title}</h3>{action && <span className="ml-auto">{action}</span>}</div>{children}</section>
}

export function DetailPage({ children, onBlurCapture }: { children: ReactNode; onBlurCapture?: (e: React.FocusEvent) => void }) {
  const side = useUIStore((s) => s.navPosition === "side")
  return (
    <section aria-labelledby="detail-title" className="flex h-full min-h-0 flex-col">
      <ScrollArea className="min-h-0 flex-1">
        <div
          className={cn("mx-auto flex w-full max-w-190 flex-col gap-5 px-5 pb-10", side ? "pt-5" : "pt-3")}
          onBlurCapture={onBlurCapture}
        >
          {children}
        </div>
      </ScrollArea>
    </section>
  )
}

export function BackLink() {
  const side = useUIStore((s) => s.navPosition === "side")
  const fromMemory = useUIStore((s) => s.view === "memory" && s.memoryNode !== null)
  const assetReturn = useUIStore((s) => s.memoryAssetReturn)
  const returnAssetName = useAssetStore((s) => (assetReturn ? s.byId[assetReturn.assetId]?.name : undefined))
  // 侧栏模式单层页头已提供可点击面包屑，不再在正文上方重复渲染返回按钮
  if (side) return null
  return (
    <Button
      variant="ghost"
      size="sm"
      className="-ml-2 w-fit text-muted-foreground"
      onClick={() =>
        fromMemory
          ? useUIStore.getState().backFromMemory()
          : useUIStore.getState().closeInspector()
      }
    >
      <ChevronLeftIcon data-icon="inline-start" />
      {fromMemory
        ? assetReturn && returnAssetName
          ? copy.memory.graph.backToResource(returnAssetName)
          : copy.memory.graph.backToGraph
        : copy.detail.back}
    </Button>
  )
}

export function DetailTitle({ mark, name, nameControl, handle, titleRef, actions, status }: {
  mark: ReactNode; name: string; nameControl?: ReactNode; handle: string; titleRef: RefObject<HTMLHeadingElement | null>; actions: ReactNode; status: ReactNode
}) {
  useEffect(() => {
    // P16d：从知识页返回资源详情时由折叠与焦点恢复接管，不抢占焦点到标题
    if (useUIStore.getState().assetRestorePending) return
    titleRef.current?.focus({ preventScroll: true })
  }, [titleRef])
  return (
    <header className="flex flex-col gap-1.5">
      <BackLink />
      <div className="flex min-w-0 items-center gap-3" data-handle={handle}>
        <div className="flex size-10 shrink-0 items-center justify-center rounded-[10px] border border-line bg-card text-fg-2">{mark}</div>
        <div className="flex min-w-0 flex-1 items-baseline gap-2">
          <h2 id="detail-title" ref={titleRef} tabIndex={-1} className="min-w-0 text-lg font-semibold outline-none">{nameControl ?? name}</h2>
        </div>
        <div className="ml-auto flex shrink-0 items-center gap-1.5">{actions}</div>
      </div>
      <div className="flex min-h-5 flex-wrap items-center gap-x-2 gap-y-1 pl-13 text-xs text-muted-foreground" aria-live="polite">{status}</div>
    </header>
  )
}

export function PermissionGroup({ asset, problems }: { asset: Asset; problems?: ReactNode }) {
  const { known, agents } = useAgentOptions()
  const targets = useTargetStore((state) => state.targets)
  const deliveries = useDeliveryStore((state) => state.byId)
  const inclusions = useDeliveryStore((state) => state.inclusions)
  const statuses = useSkillStore((state) => state.statusByKey)
  const remoteOverview = useRemoteStore((state) => state.overview)
  const [remoteDialogOpen, setRemoteDialogOpen] = useState(false)
  const { selectedCount, deliveredDirCount, sharedReasons } = useMemo(
    () =>
      assetDeliverySummary(
        asset,
        inclusions,
        Object.values(deliveries),
        targets,
        Object.values(statuses)
      ),
    [asset, inclusions, deliveries, targets, statuses]
  )
  const agentsHint =
    selectedCount > 0
      ? copy.detail.rows.agentsSelectedDelivered(selectedCount, deliveredDirCount)
      : copy.detail.rows.agentsSynced(0)
  const remoteEnabled = Boolean(remoteOverview?.config.enabled)
  const remoteSummary = remoteEnabled
    ? selectAssetRemoteSummary(remoteOverview?.clients ?? [], asset.id)
    : undefined
  return (
    <>
      <ListGroup id="detail-permission" title={copy.detail.groups.permission}>
        <PrefRow label={copy.detail.rows.mode} labelId="detail-mode-label" hint={copy.row.modeShort[asset.agent.mode]}><ModeToggle asset={asset} labelledBy="detail-mode-label" /></PrefRow>
        <PrefRow label={copy.detail.rows.agents} labelId="detail-agents-label" hint={agentsHint}>
          {agents.length > 0 ? <AgentPicker asset={asset} agents={agents} compact labelledBy="detail-agents-label" /> : known ? <Button variant="link" size="xs" className="h-auto p-0" onClick={() => useUIStore.getState().setView("agents")}>{copy.agentSection.goAgents}</Button> : null}
        </PrefRow>
        {remoteEnabled && remoteSummary && (
          <PrefRow
            label={copy.remote.assetDetailRowTitle}
            hint={copy.remote.assetDetailRowHint(remoteSummary.clients.map((c) => c.name))}
          >
            <Button type="button" variant="outline" size="xs" onClick={() => setRemoteDialogOpen(true)}>
              {copy.remote.assetDetailRowManage}
            </Button>
          </PrefRow>
        )}
        {sharedReasons.length > 0 && (
          <FoldRow
            label={copy.detail.rows.sharedUnavailable}
            hint={copy.detail.rows.sharedViewReason}
          >
            {sharedReasons.map((item) => (
              <ProblemRow
                key={item.key}
                title={copy.env.long(item.envId)}
                reason={copy.detail.rows.sharedPendingMissing(item.sharedNames, item.missingNames)}
              />
            ))}
          </FoldRow>
        )}
        {problems}
      </ListGroup>
      {remoteDialogOpen && <RemoteAssetGrantDialog asset={asset} onClose={() => setRemoteDialogOpen(false)} />}
    </>
  )
}

export function ProblemRow({ title, reason, action, onAction, busy }: { title: string; reason?: string; action?: string; onAction?: () => void; busy?: boolean }) {
  return <PrefRow warn label={title} hint={reason}>{action ? <Button variant="outline" size="sm" disabled={busy} onClick={onAction}>{action}</Button> : undefined}</PrefRow>
}

export function RulesGroup({ rules }: { rules: Asset["guardrails"]["rules"] }) {
  return (
    <ListGroup id="detail-rules" title={copy.detail.groups.guardrails} count={rules.length}>
      {rules.length === 0 ? <p className="px-3.5 py-3 text-xs text-muted-foreground">{copy.guardrails.empty}</p> : <ol className="divide-y divide-line-2" aria-labelledby="detail-rules">{rules.map((r, i) => <Item key={r.id} render={<li />} className="flex-nowrap items-start rounded-none text-[13px]"><span aria-hidden className="w-4 shrink-0 text-right text-xs text-muted-foreground tabular-nums">{i + 1}</span><span className="min-w-0 whitespace-pre-wrap wrap-anywhere select-text">{r.text}</span></Item>)}</ol>}
      <ListNote icon={<InfoIcon />}>{copy.detail.honest}</ListNote>
    </ListGroup>
  )
}

export function RecentActivityGroup({ assetId }: { assetId: string }) {
  const ops = useOperationStore((s) => s.recentByAsset[assetId] ?? NO_OPS)
  const pendingNotes = useNotesStore((s) => s.byAsset[assetId]?.length ?? 0)
  const openFeed = () => useUIStore.getState().setView("activity", { then: () => void useOperationStore.getState().loadFeed(assetId) })
  useEffect(() => { void useOperationStore.getState().load(assetId) }, [assetId])
  const recent = ops.slice(0, 3)
  return (
    <ListGroup id="detail-activity" title={copy.detail.groups.activity} action={<Button variant="ghost" size="sm" onClick={openFeed}>{copy.detail.viewAll}<ChevronRightIcon data-icon="inline-end" /></Button>}>
      {pendingNotes > 0 && <button type="button" onClick={openFeed} className="flex w-full items-center gap-2 px-3.5 py-2.5 text-left text-[13px] outline-none hover:bg-card-2 focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"><span aria-hidden className="size-1.5 rounded-full bg-signal" /><span className="flex-1">{copy.detail.notesPending(pendingNotes)}</span><ChevronRightIcon aria-hidden className="size-4 text-faint" /></button>}
      {recent.length > 0 ? <Trace role="list" aria-label={copy.operations.listLabel} className="px-3.5 py-2">{recent.map((op) => <OperationLine key={op.id} op={op} />)}</Trace> : <p className="px-3.5 py-3 text-xs text-muted-foreground">{copy.detail.activityEmpty}</p>}
    </ListGroup>
  )
}

export function SummaryRow({ summary }: { summary: string }) {
  return <PrefRow label={copy.basic.summary} block><p className="text-[13px] leading-relaxed whitespace-pre-wrap wrap-anywhere select-text">{summary || copy.detail.summaryEmpty}</p></PrefRow>
}
export function NotesRow({ notes }: { notes: string }) {
  return <PrefRow label={copy.detail.rows.notes} block><p className="text-[13px] leading-relaxed whitespace-pre-wrap wrap-anywhere select-text">{notes || copy.detail.notesEmpty}</p></PrefRow>
}
