// P16d 统一资源详情「资料与记忆」分组：默认折叠资源资料与去重共享记忆，返回时恢复折叠、滚动与焦点（PRD §6.4、F-316）
import { ChevronRightIcon, PencilIcon, PlusIcon } from "lucide-react"
import { useEffect, useMemo, useRef, useState } from "react"

import type { Asset, MemoryEntry } from "@/bindings"
import { CommandChip } from "@/components/app/CommandChip"
import { FoldRow, ListGroup, PrefRow } from "@/components/app/SettingsList"
import { Button } from "@/components/ui/button"
import { NotesRow, SummaryRow } from "@/features/servers/DetailParts"
import { copy } from "@/lib/copy"
import { cn } from "@/lib/utils"
import { useMemoryStore } from "@/stores/memory"
import { useUIStore } from "@/stores/ui"
import { MemoryEditorDialog } from "./MemoryEditorDialog"

function isPendingMemory(entry: MemoryEntry): boolean {
  return entry.status === "possibly-stale" || entry.status === "conflicted" || entry.kind === "inferred"
}

function singleLineProfileSummary(asset: Asset): string {
  const firstLine = asset.summary
    .split(/\r?\n/)
    .map((line) => line.trim())
    .find(Boolean)
  if (firstLine) return firstLine
  if (asset.notes.trim()) return copy.detail.groups.profileHasNotes
  return copy.detail.groups.profileEmpty
}

export function ResourceKnowledgeMemoryGroup({
  asset,
  onEditProfile,
}: {
  asset: Asset
  onEditProfile: () => void
}) {
  const containerRef = useRef<HTMLDivElement>(null)
  const entries = useMemoryStore((s) => s.entries)
  const links = useMemoryStore((s) => s.links)
  const initialRestore = useUIStore.getState().assetRestorePending
  const matchesRestore = initialRestore?.assetId === asset.id ? initialRestore : null

  const [foldState, setFoldState] = useState<{ assetId: string; profile: boolean; memory: boolean }>({
    assetId: asset.id,
    profile: matchesRestore?.folds.profile ?? false,
    memory: matchesRestore?.folds.memory ?? false,
  })
  const [editorOpen, setEditorOpen] = useState(false)

  const profileOpen = foldState.assetId === asset.id ? foldState.profile : false
  const memoryOpen = foldState.assetId === asset.id ? foldState.memory : false

  const setProfileOpen = (open: boolean) =>
    setFoldState({ assetId: asset.id, profile: open, memory: memoryOpen })
  const setMemoryOpen = (open: boolean) =>
    setFoldState({ assetId: asset.id, profile: profileOpen, memory: open })

  // P16d：按可见知识页稳定 ID 去重（合并归属范围与显式知识关联），仅包含当前可见未归档记忆
  const items = useMemo(() => {
    const visibleById = new Map<string, MemoryEntry>()
    for (const entry of entries) {
      if (entry.status !== "archived") visibleById.set(entry.id, entry)
    }
    const collected = new Map<string, MemoryEntry>()
    for (const entry of visibleById.values()) {
      if (entry.assetId === asset.id || entry.assetIds.includes(asset.id)) {
        collected.set(entry.id, entry)
      }
    }
    for (const link of links) {
      const memId =
        link.fromKind === "asset" && link.fromId === asset.id && link.toKind === "memory"
          ? link.toId
          : link.toKind === "asset" && link.toId === asset.id && link.fromKind === "memory"
            ? link.fromId
            : null
      if (!memId) continue
      const visible = visibleById.get(memId)
      if (visible) collected.set(visible.id, visible)
    }
    return [...collected.values()].sort((a, b) => {
      const pDiff = Number(isPendingMemory(b)) - Number(isPendingMemory(a))
      if (pDiff !== 0) return pDiff
      return (b.writtenDate || b.updatedAt).localeCompare(a.writtenDate || a.updatedAt) || a.id.localeCompare(b.id)
    })
  }, [entries, links, asset.id])

  const pendingCount = useMemo(() => items.filter(isPendingMemory).length, [items])

  // P16d：从知识详情返回资源详情后恢复滚动位置与焦点（在 rAF 内消费，兼容 React StrictMode 双挂载）
  useEffect(() => {
    const check = useUIStore.getState().assetRestorePending
    if (!check || check.assetId !== asset.id) return
    const raf = requestAnimationFrame(() => {
      const pending = useUIStore.getState().consumeAssetRestore(asset.id)
      if (!pending) return
      const root = containerRef.current
      if (!root) return
      const viewport = root.closest<HTMLElement>('[data-slot="scroll-area-viewport"]')
      if (viewport) viewport.scrollTop = pending.scrollTop
      const target =
        root.querySelector<HTMLButtonElement>(
          `button[data-asset-memory-link="${CSS.escape(pending.entryId)}"]`
        ) ?? root.querySelector<HTMLButtonElement>('[data-testid="fold-resource-memory"]')
      target?.focus({ preventScroll: true })
    })
    return () => cancelAnimationFrame(raf)
  }, [asset.id])

  const openKnowledge = (entryId: string) => {
    const ui = useUIStore.getState()
    if (ui.view === "memory") {
      ui.traverseMemoryNode({ kind: "memory", id: entryId })
      return
    }
    const viewport = containerRef.current?.closest<HTMLElement>('[data-slot="scroll-area-viewport"]')
    ui.openMemoryEntry(entryId, {
      assetId: asset.id,
      entryId,
      scrollTop: viewport ? Math.round(viewport.scrollTop) : 0,
      folds: { profile: profileOpen, memory: memoryOpen },
    })
  }

  const profileSummary = singleLineProfileSummary(asset)

  return (
    <div ref={containerRef}>
      <ListGroup
        id="detail-knowledge"
        title={copy.detail.groups.knowledge}
        action={
          <>
            <Button type="button" variant="ghost" size="sm" onClick={onEditProfile}>
              <PencilIcon data-icon="inline-start" />
              {copy.detail.editProfile}
            </Button>
            <Button type="button" variant="ghost" size="sm" onClick={() => setEditorOpen(true)}>
              <PlusIcon data-icon="inline-start" />
              {copy.memory.addButton}
            </Button>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              onClick={() => useUIStore.getState().openMemoryLocalGraph({ kind: "asset", id: asset.id })}
              data-testid="asset-local-graph-btn"
            >
              {copy.memory.graph.viewLocalGraph}
              <ChevronRightIcon data-icon="inline-end" />
            </Button>
          </>
        }
      >
        <FoldRow
          label={copy.detail.groups.profileFold}
          hint={profileSummary}
          open={profileOpen}
          onOpenChange={setProfileOpen}
          triggerTestId="fold-resource-profile"
        >
          <SummaryRow summary={asset.summary} />
          {asset.type === "vps" && (
            <>
              <PrefRow label={copy.basic.servedHostnames} hint={copy.basic.servedHostnamesHint}>
                {asset.servedHostnames.length ? (
                  <ul className="flex max-w-80 flex-wrap justify-end gap-1.5">
                    {asset.servedHostnames.map((s) => (
                      <li key={s}>
                        <CommandChip>{s}</CommandChip>
                      </li>
                    ))}
                  </ul>
                ) : (
                  <span className="text-xs text-muted-foreground">{copy.common.none}</span>
                )}
              </PrefRow>
              <PrefRow label={copy.basic.tags}>
                <span className="text-xs text-fg-2">{asset.tags.join("、") || copy.common.none}</span>
              </PrefRow>
              <PrefRow label={copy.basic.provider}>
                <span className="text-xs text-fg-2">{asset.provider || copy.common.none}</span>
              </PrefRow>
              <PrefRow label={copy.basic.region}>
                <span className="text-xs text-fg-2">{asset.region || copy.common.none}</span>
              </PrefRow>
            </>
          )}
          <NotesRow notes={asset.notes} />
        </FoldRow>

        <FoldRow
          label={copy.detail.groups.memoryFold}
          hint={
            <span className="inline-flex items-center gap-1 tabular-nums" data-testid="resource-memory-summary">
              <span>{copy.detail.groups.memorySummary(items.length)}</span>
              {pendingCount > 0 && (
                <>
                  <span aria-hidden>·</span>
                  <span className="text-warning">{copy.detail.groups.memoryPendingSuffix(pendingCount)}</span>
                </>
              )}
            </span>
          }
          open={memoryOpen}
          onOpenChange={setMemoryOpen}
          triggerTestId="fold-resource-memory"
        >
          {items.length === 0 ? (
            <p className="px-3.5 py-3 text-xs text-muted-foreground">{copy.memory.emptyAsset}</p>
          ) : (
            items.map((entry) => {
              const pending = isPendingMemory(entry)
              return (
                <button
                  key={entry.id}
                  type="button"
                  data-asset-memory-link={entry.id}
                  onClick={() => openKnowledge(entry.id)}
                  className="flex min-h-10 w-full items-center gap-3 px-3.5 py-2 text-left outline-none hover:bg-card-2 focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
                >
                  <span className="min-w-0 flex-1 truncate text-[13px] font-medium text-foreground">
                    {entry.title}
                  </span>
                  <span
                    className={cn(
                      "shrink-0 text-xs tabular-nums",
                      pending ? "text-warning" : "text-muted-foreground"
                    )}
                  >
                    {pending ? copy.detail.groups.memoryPendingBadge : entry.writtenDate}
                  </span>
                  <ChevronRightIcon className="size-3.5 shrink-0 text-faint" aria-hidden />
                </button>
              )
            })
          )}
        </FoldRow>
      </ListGroup>

      {editorOpen && (
        <MemoryEditorDialog
          defaultScope="asset"
          defaultAssetId={asset.id}
          onClose={() => setEditorOpen(false)}
        />
      )}
    </div>
  )
}
