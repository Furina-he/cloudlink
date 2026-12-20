import "./memory-graph.css"

import { useCallback, useEffect, useRef } from "react"

import type { MemoryGraphEdge } from "@/bindings"
import { toast } from "@/components/ui/toast"
import { ProjectDetail } from "@/features/projects/ProjectDetail"
import { CliDetail } from "@/features/servers/CliDetail"
import { ServerDetail } from "@/features/servers/ServerDetail"
import { copy } from "@/lib/copy"
import { useAssetStore } from "@/stores/assets"
import { useMemoryStore } from "@/stores/memory"
import { useProjectStore } from "@/stores/projects"
import { useUIStore } from "@/stores/ui"
import { findNearestVisibleNode } from "./layout"
import { MemoryDetailView } from "./MemoryDetailView"
import { MemoryGraphCanvas } from "./MemoryGraphCanvas"

/** P14 记忆视图（PRD §6.7.1）：默认全画布关系图；点击节点后进入独立单列详情，返回时还原视野与焦点 */
export function MemoryView({ focusTitle }: { focusTitle: boolean }) {
  const memoryNode = useUIStore((s) => s.memoryNode)
  const graph = useMemoryStore((s) => s.graph)
  const memoryStatus = useMemoryStore((s) => s.status)
  const entries = useMemoryStore((s) => s.entries)
  const projectsStatus = useProjectStore((s) => s.status)
  const project = useProjectStore((s) =>
    memoryNode?.kind === "project" ? s.byId[memoryNode.id] : undefined
  )
  const assetsStatus = useAssetStore((s) => s.status)
  const asset = useAssetStore((s) =>
    memoryNode?.kind === "asset" ? s.byId[memoryNode.id] : undefined
  )
  const entryExists = useMemoryStore((s) =>
    memoryNode?.kind === "memory"
      ? s.entries.some((e) => e.id === memoryNode.id && e.status !== "archived")
      : false
  )

  const lastEdgesRef = useRef<MemoryGraphEdge[]>([])

  useEffect(() => {
    if (graph?.edges) lastEdgesRef.current = graph.edges
  }, [graph])

  const recoverRemovedNode = useCallback(
    (removedKey: string, notify: boolean) => {
      const ui = useUIStore.getState()
      if (ui.memoryAssetReturn) {
        if (notify) {
          toast.add({ title: copy.memory.graph.nodeRemovedToResourceToast })
        }
        ui.backFromMemory()
        return
      }
      const memState = useMemoryStore.getState()
      const visible = (memState.graph?.nodes ?? []).filter((n) => n.key !== removedKey)
      const nearest = findNearestVisibleNode(
        removedKey,
        memState.stablePositions,
        lastEdgesRef.current,
        visible
      )
      if (notify) {
        toast.add({ title: copy.memory.graph.nodeRemovedToast })
      }
      ui.backToMemoryGraph(nearest)
    },
    []
  )

  // 阅读详情时若对象被外部事件删除或撤权，平滑回到图谱并定位最近可见节点或搜索框
  useEffect(() => {
    if (!memoryNode) return
    const key = `${memoryNode.kind}:${memoryNode.id}`
    if (memoryNode.kind === "memory" && memoryStatus === "ready" && !entryExists) {
      recoverRemovedNode(key, true)
    } else if (memoryNode.kind === "project" && projectsStatus === "ready" && !project) {
      recoverRemovedNode(key, true)
    } else if (memoryNode.kind === "asset" && assetsStatus === "ready" && !asset) {
      recoverRemovedNode(key, true)
    }
  }, [memoryNode, memoryStatus, entryExists, projectsStatus, project, assetsStatus, asset, entries, recoverRemovedNode])

  const handleDetailMissing = useCallback(() => {
    if (!memoryNode) return
    recoverRemovedNode(`${memoryNode.kind}:${memoryNode.id}`, false)
  }, [memoryNode, recoverRemovedNode])

  if (memoryNode?.kind === "memory") {
    return <MemoryDetailView entryId={memoryNode.id} onMissing={handleDetailMissing} />
  }
  if (memoryNode?.kind === "project" && project) {
    return <ProjectDetail project={project} />
  }
  if (memoryNode?.kind === "asset" && asset) {
    return asset.type === "cli" ? <CliDetail asset={asset} /> : <ServerDetail asset={asset} />
  }

  return <MemoryGraphCanvas focusTitle={focusTitle} />
}
