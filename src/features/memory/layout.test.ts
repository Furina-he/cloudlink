import { describe, expect, it } from "vitest"

import type { MemoryGraphEdge, MemoryGraphNode } from "@/bindings"
import {
  buildClusterView,
  computeFitTransform,
  findDirectionalNode,
  findNearestVisibleNode,
  layoutGraph,
  zoomAroundPoint,
} from "./layout"

function mkNode(
  kind: MemoryGraphNode["kind"],
  id: string,
  title: string,
  extra: Partial<MemoryGraphNode> = {}
): MemoryGraphNode {
  return {
    key: `${kind}:${id}`,
    kind,
    id,
    title,
    recent: false,
    linkCount: 0,
    ...extra,
  }
}

function mkEdge(
  id: string,
  fromKey: string,
  toKey: string,
  verification: MemoryGraphEdge["verification"] = "verified"
): MemoryGraphEdge {
  const [fromKind, fromId] = fromKey.split(":") as [MemoryGraphEdge["fromKind"], string]
  const [toKind, toId] = toKey.split(":") as [MemoryGraphEdge["toKind"], string]
  return {
    id,
    fromKey,
    toKey,
    fromKind,
    fromId,
    toKind,
    toId,
    relation: "relates-to",
    source: "agent",
    verification,
    removable: true,
  }
}

describe("memory graph layout", () => {
  it("produces deterministic non-overlapping coordinates and preserves positions incrementally", () => {
    const nodes = [
      mkNode("project", "p1", "官网", { projectId: "p1" }),
      mkNode("asset", "a1", "Cloudflare", { projectId: "p1" }),
      mkNode("memory", "m1", "下载直链规则", { projectId: "p1" }),
      mkNode("memory", "m_orphan", "独立巡检清单"),
    ]
    const edges = [
      mkEdge("e1", "project:p1", "asset:a1"),
      mkEdge("e2", "memory:m1", "project:p1"),
    ]

    const first = layoutGraph(nodes, edges)
    const second = layoutGraph(nodes, edges)
    expect(first.nodes.map((n) => [n.key, n.x, n.y])).toEqual(
      second.nodes.map((n) => [n.key, n.x, n.y])
    )

    // Incremental update: adding m2 keeps all previous node positions strictly unchanged
    const extended = layoutGraph(
      [...nodes, mkNode("memory", "m2", "边缘缓存推断", { projectId: "p1" })],
      [...edges, mkEdge("e3", "memory:m2", "project:p1", "unverified")],
      first.positions
    )
    for (const prev of first.nodes) {
      const next = extended.nodes.find((n) => n.key === prev.key)!
      expect({ x: next.x, y: next.y }).toEqual({ x: prev.x, y: prev.y })
    }
    const added = extended.nodes.find((n) => n.key === "memory:m2")!
    expect(Number.isFinite(added.x) && Number.isFinite(added.y)).toBe(true)
  })

  it("clusters project members when zoomed out and preserves unassigned nodes and cross-project edges", () => {
    const nodes = [
      mkNode("project", "p1", "官网", { projectId: "p1" }),
      mkNode("project", "p2", "API", { projectId: "p2" }),
      mkNode("asset", "a1", "Cloudflare", { projectId: "p1" }),
      mkNode("memory", "m1", "下载规则", { projectId: "p1", recent: true }),
      mkNode("asset", "a2", "香港节点", { projectId: "p2" }),
      mkNode("memory", "m_free", "全局约定"),
    ]
    const edges = [
      mkEdge("e1", "project:p1", "asset:a1"),
      mkEdge("e2", "memory:m1", "project:p1"),
      mkEdge("e3", "project:p2", "asset:a2"),
      mkEdge("e4", "memory:m1", "asset:a2"),
      mkEdge("e5", "memory:m_free", "memory:m1"),
    ]
    const laid = layoutGraph(nodes, edges)
    const clustered = buildClusterView(laid.nodes, edges, (a, m) => `${a} 项资源 · ${m} 篇知识`)
    expect(clustered.hasClusters).toBe(true)
    const c1 = clustered.nodes.find((n) => n.key === "project:p1")
    const c2 = clustered.nodes.find((n) => n.key === "project:p2")
    const free = clustered.nodes.find((n) => n.key === "memory:m_free")
    expect(c1?.kind).toBe("cluster")
    expect(c1?.count).toBe(3)
    expect(c1?.subtitle).toBe("1 项资源 · 1 篇知识")
    expect(c2?.kind).toBe("cluster")
    expect(c2?.count).toBe(2)
    expect(free?.kind).toBe("memory")
    expect(clustered.edges.length).toBe(2)
  })

  it("fits nodes cleanly within viewport and zooms smoothly around pivot", () => {
    const pts = [
      { x: -200, y: -120 },
      { x: 240, y: 180 },
    ]
    const fit = computeFitTransform(pts, 1000, 600)
    expect(fit.scale).toBeGreaterThanOrEqual(0.74)
    expect(fit.scale).toBeLessThanOrEqual(1.06)

    const zoomed = zoomAroundPoint(fit, fit.scale * 1.2, 320, 240)
    expect(zoomed.scale).toBeGreaterThan(fit.scale)
    const worldBeforeX = (320 - fit.tx) / fit.scale
    const worldAfterX = (320 - zoomed.tx) / zoomed.scale
    expect(Math.abs(worldBeforeX - worldAfterX)).toBeLessThan(2)
  })

  it("navigates spatially by arrow keys and recovers nearest neighbor on node removal", () => {
    const nodes = [
      { key: "project:p1", x: 0, y: 0 },
      { key: "asset:a1", x: 180, y: 10 },
      { key: "memory:m1", x: -160, y: 0 },
    ]
    expect(findDirectionalNode("project:p1", "ArrowRight", nodes)).toBe("asset:a1")
    expect(findDirectionalNode("project:p1", "ArrowLeft", nodes)).toBe("memory:m1")

    const positions = new Map(nodes.map((n) => [n.key, { x: n.x, y: n.y }]))
    const edges = [mkEdge("e1", "memory:m1", "project:p1")]
    const remaining = [
      mkNode("project", "p1", "官网"),
      mkNode("asset", "a1", "Cloudflare"),
    ]
    expect(findNearestVisibleNode("memory:m1", positions, edges, remaining)).toBe("project:p1")
  })
})
