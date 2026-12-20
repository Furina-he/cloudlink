import { describe, expect, it } from "vitest"

import type { MemoryGraphEdge, MemoryGraphNode } from "@/bindings"
import {
  buildClusterView,
  buildSimNodes,
  computeFitTransform,
  findDirectionalNode,
  findNearestVisibleNode,
  layoutGraph,
  placeScreenLabels,
  runForceSettle,
  sortMemoriesByFirstRecorded,
  stepForceLayout,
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

  it("clusters unprojected asset memories by resource while keeping isolated assets standalone", () => {
    const nodes = [
      mkNode("asset", "hk", "香港边缘节点", { assetId: "hk" }),
      mkNode("asset", "gh", "GitHub", { assetId: "gh" }),
      mkNode("memory", "m1", "回源超时排查", { assetId: "hk", createdAt: "2026-12-03T09:00:00Z" }),
      mkNode("memory", "m2", "代理规则", { assetId: "hk", createdAt: "2026-12-04T09:00:00Z" }),
      mkNode("memory", "m_global", "独立全局记忆"),
    ]
    const edges = [
      { ...mkEdge("scope:1", "memory:m1", "asset:hk"), source: "memory-scope" as const },
      { ...mkEdge("scope:2", "memory:m2", "asset:hk"), source: "memory-scope" as const },
    ]
    const laid = layoutGraph(nodes, edges)
    const clustered = buildClusterView(
      laid.nodes,
      edges,
      (a, m) => `${a} 项资源 · ${m} 篇知识`,
      (m) => `${m} 篇知识`
    )
    expect(clustered.hasClusters).toBe(true)
    const hkCluster = clustered.nodes.find((n) => n.key === "asset:hk")
    expect(hkCluster?.kind).toBe("cluster")
    expect(hkCluster?.clusterKind).toBe("asset")
    expect(hkCluster?.count).toBe(2)
    expect(hkCluster?.subtitle).toBe("2 篇知识")
    expect(clustered.memberToCluster.get("memory:m1")).toBe("asset:hk")
    // Zero-memory resource and standalone memory remain individual nodes
    expect(clustered.nodes.find((n) => n.key === "asset:gh")?.kind).toBe("asset")
    expect(clustered.nodes.find((n) => n.key === "memory:m_global")?.kind).toBe("memory")
  })

  it("pulls connected neighbors via force simulation and converges cleanly", () => {
    const nodes = [
      mkNode("asset", "hk", "香港边缘节点", { assetId: "hk" }),
      mkNode("memory", "m1", "代理规则", { assetId: "hk" }),
    ]
    const edges = [mkEdge("e1", "memory:m1", "asset:hk")]
    const laid = layoutGraph(nodes, edges)
    const sim = buildSimNodes(laid.nodes, edges)
    const hk = sim.find((s) => s.key === "asset:hk")!
    const m1 = sim.find((s) => s.key === "memory:m1")!
    const beforeX = m1.x
    // Drag asset far to the right and pin it while stepping forces
    hk.x += 260
    for (let i = 0; i < 40; i++) {
      stepForceLayout(sim, edges, { length: 1, repel: 1 }, "asset:hk")
    }
    expect(m1.x).toBeGreaterThan(beforeX + 40)
    // Releasing settles smoothly
    const finalSpeed = runForceSettle(sim, edges, { length: 1, repel: 1 }, 200)
    expect(finalSpeed).toBeLessThan(0.1)
  })

  it("sorts memories strictly by first-recorded createdAt even after older pages are revised", () => {
    const nodes = [
      mkNode("asset", "hk", "香港边缘节点"),
      mkNode("memory", "m_oldest", "最早记录", {
        createdAt: "2026-12-01T08:00:00Z",
        updatedAt: "2026-12-20T18:00:00Z", // revised later!
      }),
      mkNode("memory", "m_middle", "中间记录", {
        createdAt: "2026-12-05T08:00:00Z",
        updatedAt: "2026-12-05T08:00:00Z",
      }),
      mkNode("memory", "m_newest", "最新记录", {
        createdAt: "2026-12-10T08:00:00Z",
        updatedAt: "2026-12-10T08:00:00Z",
      }),
    ]
    const ordered = sortMemoriesByFirstRecorded(nodes)
    expect(ordered.map((n) => n.id)).toEqual(["m_oldest", "m_middle", "m_newest"])
  })

  it("applies label density controls and collision avoidance in screen space", () => {
    const screen = [
      { key: "asset:hk", kind: "asset" as const, title: "香港边缘节点", px: 400, py: 300, rank: 3 },
      { key: "memory:m1", kind: "memory" as const, title: "代理规则", px: 460, py: 300, rank: 1, ownerKey: "hk" },
      { key: "memory:m2", kind: "memory" as const, title: "证书续期", px: 465, py: 302, rank: 1, ownerKey: "hk" },
    ]
    const few = placeScreenLabels(screen, [], 1000, 680, 1, 1, 0, null, false)
    expect(few.labels.get("asset:hk")?.visible).toBe(true)
    expect(few.labels.get("memory:m1")?.visible).toBe(false)
    expect(few.labels.get("memory:m2")?.visible).toBe(false)

    const many = placeScreenLabels(screen, [], 1000, 680, 1, 1, 2, null, false)
    expect(many.labels.get("asset:hk")?.visible).toBe(true)
    expect(many.labels.get("memory:m1")?.visible).toBe(true)
  })

  it("Review #08: length parameter visibly expands node and cluster spread", () => {
    const nodes = [
      mkNode("asset", "a1", "香港节点", { assetId: "a1" }),
      mkNode("asset", "a2", "新加坡节点", { assetId: "a2" }),
      mkNode("memory", "m1", "代理规则", { assetId: "a1" }),
      mkNode("memory", "m2", "数据库备份", { assetId: "a2" }),
    ]
    const edges = [
      mkEdge("e1", "memory:m1", "asset:a1"),
      mkEdge("e2", "memory:m2", "asset:a2"),
      mkEdge("e3", "asset:a1", "asset:a2"),
    ]
    const normal = layoutGraph(nodes, edges, undefined, undefined, { length: 1.0, repel: 1.0 })
    const expanded = layoutGraph(nodes, edges, undefined, undefined, { length: 1.45, repel: 1.0 })
    const span = (laid: typeof normal) => {
      const xs = laid.nodes.map((n) => n.x)
      const ys = laid.nodes.map((n) => n.y)
      return Math.hypot(Math.max(...xs) - Math.min(...xs), Math.max(...ys) - Math.min(...ys))
    }
    expect(span(expanded)).toBeGreaterThan(span(normal) * 1.15)
  })

  it("Review #09: handles 1000 memories within main-thread budget with finite coordinates", () => {
    const nodes: MemoryGraphNode[] = []
    const edges: MemoryGraphEdge[] = []
    for (let a = 0; a < 5; a++) {
      nodes.push(mkNode("asset", `a${a}`, `节点 ${a}`, { assetId: `a${a}` }))
    }
    for (let i = 0; i < 1000; i++) {
      const assetId = `a${i % 5}`
      nodes.push(mkNode("memory", `m${i}`, `知识条目 ${i}`, { assetId }))
      edges.push(mkEdge(`e${i}`, `memory:m${i}`, `asset:${assetId}`))
    }
    const t0 = performance.now()
    const laid = layoutGraph(nodes, edges)
    const elapsed = performance.now() - t0
    expect(laid.nodes).toHaveLength(1005)
    expect(laid.nodes.every((n) => Number.isFinite(n.x) && Number.isFinite(n.y))).toBe(true)
    expect(elapsed).toBeLessThan(500)
  })
})
