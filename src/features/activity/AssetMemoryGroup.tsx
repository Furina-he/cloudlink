import { ChevronRightIcon, PlusIcon } from "lucide-react"
import { useMemo, useState } from "react"

import type { MemoryEntry } from "@/bindings"
import { invocationName } from "@/components/app/InvocationAvatar"
import { ListGroup, PrefRow } from "@/components/app/SettingsList"
import { Button } from "@/components/ui/button"
import { copy } from "@/lib/copy"
import { useMemoryStore } from "@/stores/memory"
import { useUIStore } from "@/stores/ui"
import { MemoryEditorDialog } from "./MemoryEditorDialog"
import { MemoryRevisionsDialog } from "./MemoryRevisionsDialog"

/** 资源详情里的「共享记忆」卡片（P11c）：查看、编辑、追溯修订，更新免重编译 Skill */
export function AssetMemoryGroup({ assetId }: { assetId: string }) {
  const entries = useMemoryStore((s) => s.entries)
  const [editor, setEditor] = useState<{ open: boolean; entry?: MemoryEntry }>({ open: false })
  const [revisionsFor, setRevisionsFor] = useState<MemoryEntry | null>(null)

  const items = useMemo(
    () =>
      entries.filter(
        (e) => e.status !== "archived" && (e.assetId === assetId || e.assetIds.includes(assetId))
      ),
    [entries, assetId]
  )

  return (
    <>
      <ListGroup
        id="detail-shared-memory"
        title={copy.memory.assetSectionTitle}
        count={items.length}
        action={
          <>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              onClick={() => setEditor({ open: true })}
            >
              <PlusIcon data-icon="inline-start" />
              {copy.memory.addButton}
            </Button>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              onClick={() =>
                useUIStore.getState().openMemoryLocalGraph({ kind: "asset", id: assetId })
              }
            >
              {copy.memory.graph.viewLocalGraph}
              <ChevronRightIcon data-icon="inline-end" />
            </Button>
          </>
        }
      >
        {items.length === 0 ? (
          <p className="px-3.5 py-3 text-xs text-muted-foreground">{copy.memory.emptyAsset}</p>
        ) : (
          items.map((entry) => {
            const who = entry.caller ? invocationName(entry.caller) : copy.memory.source[entry.source]
            const warn = entry.status === "possibly-stale" || entry.status === "conflicted"
            const openDetail = () => {
              const ui = useUIStore.getState()
              if (ui.view === "memory") ui.traverseMemoryNode({ kind: "memory", id: entry.id })
              else ui.openMemoryEntry(entry.id)
            }
            return (
              <PrefRow
                key={entry.id}
                warn={warn}
                label={
                  <span className="flex flex-wrap items-baseline gap-x-1.5">
                    <button
                      type="button"
                      onClick={openDetail}
                      className="rounded-xs text-left outline-none hover:underline focus-visible:ring-2 focus-visible:ring-ring"
                    >
                      {entry.title}
                    </button>
                    <span className="text-xs font-normal text-muted-foreground">
                      · {copy.memory.kind[entry.kind]} · v{entry.revision}
                    </span>
                  </span>
                }
                hint={`${entry.content} · ${who} · ${entry.writtenDate}`}
              >
                <Button type="button" variant="ghost" size="xs" onClick={() => setEditor({ open: true, entry })}>
                  {copy.memory.editAction}
                </Button>
                <Button type="button" variant="ghost" size="xs" onClick={() => setRevisionsFor(entry)}>
                  {copy.memory.revisionsAction}
                </Button>
              </PrefRow>
            )
          })
        )}
      </ListGroup>

      {editor.open && (
        <MemoryEditorDialog
          entry={editor.entry}
          defaultScope="asset"
          defaultAssetId={assetId}
          onClose={() => setEditor({ open: false })}
        />
      )}
      {revisionsFor && (
        <MemoryRevisionsDialog entry={revisionsFor} onClose={() => setRevisionsFor(null)} />
      )}
    </>
  )
}
