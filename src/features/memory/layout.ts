// P14 / P16e 记忆图谱纯函数布局与力导向引擎：确定性初始坐标、增量保留、项目/资源聚合、力导向迭代、屏幕标签避让与时间回放排序（无外部图库依赖）
import type { MemoryGraphEdge, MemoryGraphNode, MemoryNodeKind } from "@/bindings"

export const CLUSTER_SCALE_THRESHOLD = 0.72
export const MIN_ZOOM = 0.24
export const MAX_ZOOM = 2.6

export interface Point {
  x: number
  y: number
}

export interface MemoryLayoutOptions {
  length: number
  repel: number
  labels: 0 | 1 | 2
}

export const DEFAULT_LAYOUT_OPTIONS: MemoryLayoutOptions = {
  length: 1,
  repel: 1,
  labels: 1,
}

export interface PositionedNode extends MemoryGraphNode {
  x: number
  y: number
}

export interface SimNode {
  key: string
  kind: MemoryNodeKind
  x: number
  y: number
  ax: number
  ay: number
  vx: number
  vy: number
  mass: number
}

export interface ClusterNode {
  key: string
  kind: "cluster" | MemoryNodeKind
  clusterKind?: "project" | "asset"
  id: string
  title: string
  subtitle?: string
  count?: number
  assetType?: string
  provider?: string
  assetId?: string
  projectId?: string
  memoryKind?: MemoryGraphNode["memoryKind"]
  memoryStatus?: MemoryGraphNode["memoryStatus"]
  createdAt?: string
  updatedAt?: string
  recent: boolean
  x: number
  y: number
}

export interface ClusterEdge {
  id: string
  fromKey: string
  toKey: string
  label?: string
  source?: MemoryGraphEdge["source"]
  verification: MemoryGraphEdge["verification"]
}

export interface ClusterView {
  nodes: ClusterNode[]
  edges: ClusterEdge[]
  nodeMap: Map<string, ClusterNode>
  memberToCluster: Map<string, string>
  hasClusters: boolean
}

export interface FitTransform {
  tx: number
  ty: number
  scale: number
}

export interface LabelPlacement {
  visible: boolean
  offsetX: number
  offsetY: number
}

export interface EdgeCaption {
  id: string
  x: number
  y: number
  text: string
}

function hashSeed(input: string): number {
  let h = 2166136261
  for (let i = 0; i < input.length; i++) {
    h ^= input.charCodeAt(i)
    h = Math.imul(h, 16777619)
  }
  return (h >>> 0) / 4294967295
}

export function nodeRadius(kind: ClusterNode["kind"]): number {
  if (kind === "cluster") return 28
  if (kind === "project") return 23
  if (kind === "asset") return 18
  return 10
}

/**
 * 为可见图谱计算确定性、无重叠的 2D 坐标。
 * 增量刷新时保留 `prevPositions` 里已有节点的坐标，只为新节点分配平滑初始位并局部排斥去重。
 */
export function layoutGraph(
  nodes: MemoryGraphNode[],
  edges: MemoryGraphEdge[],
  prevPositions?: ReadonlyMap<string, Point>,
  localCenterKey?: string | null,
  options: Pick<MemoryLayoutOptions, "length" | "repel"> = DEFAULT_LAYOUT_OPTIONS
): { nodes: PositionedNode[]; positions: Map<string, Point> } {
  const pos = new Map<string, Point>()
  if (nodes.length === 0) return { nodes: [], positions: pos }

  const byKey = new Map(nodes.map((n) => [n.key, n]))
  const neighbors = new Map<string, string[]>()
  for (const e of edges) {
    if (!byKey.has(e.fromKey) || !byKey.has(e.toKey)) continue
    const a = neighbors.get(e.fromKey) ?? []
    a.push(e.toKey)
    neighbors.set(e.fromKey, a)
    const b = neighbors.get(e.toKey) ?? []
    b.push(e.fromKey)
    neighbors.set(e.toKey, b)
  }

  // 局部聚焦模式：中心节点居原点，1-hop 均匀内环，2-hop 沿父节点外环舒展分布
  if (localCenterKey && byKey.has(localCenterKey)) {
    pos.set(localCenterKey, { x: 0, y: 0 })
    const hop1Set = new Set(neighbors.get(localCenterKey) ?? [])
    hop1Set.delete(localCenterKey)
    const hop1 = nodes
      .filter((n) => hop1Set.has(n.key))
      .sort((a, b) => kindOrder(a.kind) - kindOrder(b.kind) || a.title.localeCompare(b.title, "zh-CN") || a.key.localeCompare(b.key))
    const hop2 = nodes
      .filter((n) => n.key !== localCenterKey && !hop1Set.has(n.key))
      .sort((a, b) => kindOrder(a.kind) - kindOrder(b.kind) || a.title.localeCompare(b.title, "zh-CN") || a.key.localeCompare(b.key))

    const total1 = hop1.length
    const radius1 = total1 <= 4 ? 195 : total1 <= 8 ? 225 : 255
    const angleByKey = new Map<string, number>()
    hop1.forEach((n, idx) => {
      const angle = (idx / Math.max(1, total1)) * Math.PI * 2 - Math.PI / 2
      angleByKey.set(n.key, angle)
      pos.set(n.key, {
        x: Math.round(Math.cos(angle) * radius1),
        y: Math.round(Math.sin(angle) * radius1 * 0.84),
      })
    })

    if (hop2.length > 0) {
      const childrenByParent = new Map<string, MemoryGraphNode[]>()
      const detached: MemoryGraphNode[] = []
      for (const n of hop2) {
        const parent = (neighbors.get(n.key) ?? []).find((k) => hop1Set.has(k))
        if (parent) {
          const list = childrenByParent.get(parent) ?? []
          list.push(n)
          childrenByParent.set(parent, list)
        } else {
          detached.push(n)
        }
      }
      for (const [parentKey, list] of childrenByParent) {
        const parentPos = pos.get(parentKey) ?? { x: 0, y: 0 }
        const baseAngle = angleByKey.get(parentKey) ?? 0
        const spread = Math.min(Math.PI * 0.85, Math.max(0.55, (list.length - 1) * 0.34))
        list.forEach((child, idx) => {
          const offset = list.length === 1 ? 0 : -spread / 2 + (idx / (list.length - 1)) * spread
          const a = baseAngle + offset
          const r = 135 + Math.floor(idx / 6) * 48
          pos.set(child.key, {
            x: Math.round(parentPos.x + Math.cos(a) * r),
            y: Math.round(parentPos.y + Math.sin(a) * r * 0.86),
          })
        })
      }
      detached.forEach((n, idx) => {
        const a = (idx / Math.max(1, detached.length)) * Math.PI * 2
        pos.set(n.key, {
          x: Math.round(Math.cos(a) * (radius1 + 150)),
          y: Math.round(Math.sin(a) * (radius1 + 150) * 0.84),
        })
      })
    }

    if (options.length !== 1 || options.repel !== 1 || hop2.length > 0) {
      const initial = finalizeLayout(nodes, pos)
      const sim = buildSimNodes(initial.nodes, edges)
      runForceSettle(sim, edges, options, hop2.length > 0 ? 110 : 80, localCenterKey)
      const settled = new Map<string, Point>(sim.map((s) => [s.key, { x: s.x, y: s.y }]))
      return finalizeLayout(nodes, settled)
    }
    return finalizeLayout(nodes, pos)
  }

  const fixedKeys = new Set<string>()
  const projects = nodes
    .filter((n) => n.kind === "project")
    .sort((a, b) => a.title.localeCompare(b.title, "zh-CN") || a.id.localeCompare(b.id))
  const assets = nodes
    .filter((n) => n.kind === "asset")
    .sort((a, b) => a.title.localeCompare(b.title, "zh-CN") || a.id.localeCompare(b.id))
  const memories = nodes
    .filter((n) => n.kind === "memory")
    .sort((a, b) => a.title.localeCompare(b.title, "zh-CN") || a.id.localeCompare(b.id))

  // 1. 先复用已有坐标（增量稳定性）
  if (prevPositions && prevPositions.size > 0) {
    for (const n of nodes) {
      const saved = prevPositions.get(n.key)
      if (saved) {
        pos.set(n.key, { x: saved.x, y: saved.y })
        fixedKeys.add(n.key)
      }
    }
  }

  // 2. 项目中心位（初始锚点随连线长度缩放，确保聚合态与大规模图调参均有直观反馈）
  const lenScale = Math.max(0.65, Math.min(1.6, options.length))
  const prjCols = Math.max(1, Math.min(3, Math.ceil(Math.sqrt(projects.length))))
  const prjSpanX = Math.round((projects.length >= 3 ? 310 : 320) * lenScale)
  const prjSpanY = Math.round(265 * lenScale)
  projects.forEach((p, idx) => {
    if (pos.has(p.key)) return
    const col = idx % prjCols
    const row = Math.floor(idx / prjCols)
    const rowCount = Math.min(prjCols, projects.length - row * prjCols)
    const x = (col - (rowCount - 1) / 2) * prjSpanX
    const y = row * prjSpanY - 24
    pos.set(p.key, { x, y })
  })

  // 3. 归属某个项目的资产绕项目下方弧线分布；无项目资产按星座展开
  const assetsByProject = new Map<string, MemoryGraphNode[]>()
  const looseAssets: MemoryGraphNode[] = []
  for (const a of assets) {
    if (pos.has(a.key)) continue
    const owner = a.projectId && byKey.has(`project:${a.projectId}`) ? a.projectId : null
    if (owner) {
      const list = assetsByProject.get(owner) ?? []
      list.push(a)
      assetsByProject.set(owner, list)
    } else {
      looseAssets.push(a)
    }
  }
  for (const [pid, list] of assetsByProject) {
    const center = pos.get(`project:${pid}`) ?? { x: 0, y: 0 }
    const count = list.length
    list.forEach((a, idx) => {
      const spread = Math.min(Math.PI * 1.1, Math.max(0.68, (count - 1) * 0.62))
      const angle = count === 1 ? Math.PI * 0.52 : Math.PI * 0.5 - spread / 2 + (idx / (count - 1)) * spread
      const r = (count > 4 ? 155 : 132) * lenScale
      pos.set(a.key, {
        x: center.x + Math.cos(angle) * r,
        y: center.y + Math.sin(angle) * r * 0.84,
      })
    })
  }
  const hasOnlyAssets = projects.length === 0 && looseAssets.length > 0
  const looseY = projects.length > 0 ? 142 : 0
  if (hasOnlyAssets && looseAssets.length >= 3) {
    // 无项目时按均衡环形分布资源中心，给各资源的记忆簇留足呼吸空间
    const rx = Math.round(Math.max(230, 175 + looseAssets.length * 22) * lenScale)
    const ry = Math.round(Math.max(165, 130 + looseAssets.length * 14) * lenScale)
    looseAssets.forEach((a, idx) => {
      const angle = (idx / looseAssets.length) * Math.PI * 2 - Math.PI * 0.65
      pos.set(a.key, {
        x: Math.round(Math.cos(angle) * rx),
        y: Math.round(Math.sin(angle) * ry),
      })
    })
  } else {
    looseAssets.forEach((a, idx) => {
      const cols = Math.min(4, looseAssets.length)
      const col = idx % cols
      const row = Math.floor(idx / cols)
      const rowCount = Math.min(cols, looseAssets.length - row * cols)
      pos.set(a.key, {
        x: (col - (rowCount - 1) / 2) * Math.round(185 * lenScale),
        y: looseY + row * Math.round(120 * lenScale),
      })
    })
  }

  // 4. 知识节点：若有邻接锚点则取邻接质心外推，孤立知识整齐排在下方独立区
  const orphanMemories: MemoryGraphNode[] = []
  const placedPerAnchor = new Map<string, number>()
  for (const m of memories) {
    if (pos.has(m.key)) continue
    const adj = (neighbors.get(m.key) ?? []).filter((k) => pos.has(k))
    const projectAnchorKey = m.projectId && pos.has(`project:${m.projectId}`) ? `project:${m.projectId}` : null
    const assetAnchorKey = m.assetId && pos.has(`asset:${m.assetId}`) ? `asset:${m.assetId}` : null
    if (adj.length === 0 && !projectAnchorKey && !assetAnchorKey) {
      orphanMemories.push(m)
      continue
    }
    const anchorKeys =
      adj.length > 0 ? adj : assetAnchorKey ? [assetAnchorKey] : [projectAnchorKey!]
    let cx = 0
    let cy = 0
    for (const ak of anchorKeys) {
      const p = pos.get(ak)!
      cx += p.x
      cy += p.y
    }
    cx /= anchorKeys.length
    cy /= anchorKeys.length
    const groupKey = assetAnchorKey ?? projectAnchorKey ?? anchorKeys[0]
    const seq = placedPerAnchor.get(groupKey) ?? 0
    placedPerAnchor.set(groupKey, seq + 1)
    const angle = seq * 2.399963 + hashSeed(m.key) * 0.8 - Math.PI * 0.6
    const ring = ((hasOnlyAssets ? 94 : 118) + Math.sqrt(seq) * (hasOnlyAssets ? 22 : 28)) * lenScale
    pos.set(m.key, {
      x: cx + Math.cos(angle) * ring,
      y: cy + Math.sin(angle) * ring * 0.84,
    })
  }

  if (orphanMemories.length > 0) {
    let maxY = 110
    for (const p of pos.values()) maxY = Math.max(maxY, p.y)
    const baseY = pos.size > 0 ? maxY + 118 : 0
    const cols = Math.min(4, orphanMemories.length)
    orphanMemories.forEach((m, idx) => {
      const col = idx % cols
      const row = Math.floor(idx / cols)
      const rowCount = Math.min(cols, orphanMemories.length - row * cols)
      pos.set(m.key, {
        x: (col - (rowCount - 1) / 2) * 168,
        y: baseY + row * 98,
      })
    })
  }

  // 5. 若全部为新布局（无固定历史节点），使用确定性力导向收敛；增量更新时只局部排斥新增节点以保持已有位置不变
  if (fixedKeys.size === 0) {
    const initial = finalizeLayout(nodes, pos)
    const sim = buildSimNodes(initial.nodes, edges)
    const n = sim.length
    const maxIter = n <= 80 ? 150 : n <= 200 ? 60 : n <= 500 ? 30 : 16
    const budgetMs = n > 120 ? 45 : undefined
    runForceSettle(sim, edges, options, maxIter, localCenterKey, budgetMs)
    const settled = new Map<string, Point>(sim.map((s) => [s.key, { x: s.x, y: s.y }]))
    return finalizeLayout(nodes, settled)
  }

  const mutableKeys = nodes.map((n) => n.key).filter((k) => !fixedKeys.has(k))
  const allKeys = nodes.map((n) => n.key)
  const iterations = allKeys.length > 250 ? 10 : 28
  const minSepX = 128
  const minSepY = 82
  const useGrid = allKeys.length > 64
  const cellSize = Math.max(minSepX, minSepY)

  for (let step = 0; step < iterations; step++) {
    const cool = 1 - step / (iterations + 4)
    const disp = new Map<string, Point>()
    for (const k of mutableKeys) disp.set(k, { x: 0, y: 0 })

    const pushPair = (ka: string, kb: string) => {
      const aFixed = fixedKeys.has(ka)
      const bFixed = fixedKeys.has(kb)
      if (aFixed && bFixed) return
      const pa = pos.get(ka)!
      const pb = pos.get(kb)!
      let dx = pb.x - pa.x
      let dy = pb.y - pa.y
      if (Math.abs(dx) < 0.01 && Math.abs(dy) < 0.01) {
        const jitter = (hashSeed(`${ka}:${kb}`) - 0.5) * 8
        dx = jitter || 4
        dy = 4
      }
      const nx = dx / minSepX
      const ny = dy / minSepY
      const nd = Math.hypot(nx, ny)
      if (nd < 1.0) {
        const push = (1.0 - nd) * 26 * cool
        const ux = (nx / Math.max(0.05, nd)) * minSepX * 0.015 * push
        const uy = (ny / Math.max(0.05, nd)) * minSepY * 0.015 * push
        if (!aFixed) {
          const da = disp.get(ka)!
          da.x -= ux
          da.y -= uy
        }
        if (!bFixed) {
          const db = disp.get(kb)!
          db.x += ux
          db.y += uy
        }
      }
    }

    if (useGrid) {
      const buckets = new Map<number, number[]>()
      for (let i = 0; i < allKeys.length; i++) {
        const p = pos.get(allKeys[i])!
        const cx = Math.floor(p.x / cellSize)
        const cy = Math.floor(p.y / cellSize)
        const bk = (cx + 50000) * 100001 + (cy + 50000)
        const list = buckets.get(bk)
        if (list) list.push(i)
        else buckets.set(bk, [i])
      }
      for (let i = 0; i < allKeys.length; i++) {
        const p = pos.get(allKeys[i])!
        const cx = Math.floor(p.x / cellSize)
        const cy = Math.floor(p.y / cellSize)
        for (let ox = -1; ox <= 1; ox++) {
          for (let oy = -1; oy <= 1; oy++) {
            const list = buckets.get((cx + ox + 50000) * 100001 + (cy + oy + 50000))
            if (!list) continue
            for (const j of list) {
              if (j > i) pushPair(allKeys[i], allKeys[j])
            }
          }
        }
      }
    } else {
      for (let i = 0; i < allKeys.length; i++) {
        for (let j = i + 1; j < allKeys.length; j++) {
          pushPair(allKeys[i], allKeys[j])
        }
      }
    }

    for (const e of edges) {
      const pa = pos.get(e.fromKey)
      const pb = pos.get(e.toKey)
      if (!pa || !pb) continue
      const aFixed = fixedKeys.has(e.fromKey)
      const bFixed = fixedKeys.has(e.toKey)
      if (aFixed && bFixed) continue
      const dx = pb.x - pa.x
      const dy = pb.y - pa.y
      const dist = Math.hypot(dx, dy)
      const target = 165 * options.length
      if (dist > target) {
        const pull = Math.min(18, (dist - target) * 0.055) * cool
        const fx = (dx / dist) * pull
        const fy = (dy / dist) * pull
        if (!aFixed) {
          const da = disp.get(e.fromKey)!
          da.x += fx
          da.y += fy
        }
        if (!bFixed) {
          const db = disp.get(e.toKey)!
          db.x -= fx
          db.y -= fy
        }
      }
    }

    for (const k of mutableKeys) {
      const p = pos.get(k)!
      const d = disp.get(k)!
      p.x += Math.max(-28, Math.min(28, d.x))
      p.y += Math.max(-28, Math.min(28, d.y))
    }
  }

  return finalizeLayout(nodes, pos)
}

/** 根据已定位节点与边构造力导向模拟状态 */
export function buildSimNodes(
  nodes: ReadonlyArray<PositionedNode>,
  edges: ReadonlyArray<{ fromKey: string; toKey: string }>,
  anchors?: ReadonlyMap<string, Point>
): SimNode[] {
  const degree = new Map<string, number>()
  for (const e of edges) {
    degree.set(e.fromKey, (degree.get(e.fromKey) ?? 0) + 1)
    degree.set(e.toKey, (degree.get(e.toKey) ?? 0) + 1)
  }
  return nodes.map((n) => {
    const anchor = anchors?.get(n.key) ?? { x: n.x, y: n.y }
    return {
      key: n.key,
      kind: n.kind,
      x: n.x,
      y: n.y,
      ax: anchor.x,
      ay: anchor.y,
      vx: 0,
      vy: 0,
      mass: 1 + (degree.get(n.key) ?? 0) * 0.12,
    }
  })
}

function stepForceWithEdges(
  nodes: SimNode[],
  edgePairs: ReadonlyArray<[number, number]>,
  options: Pick<MemoryLayoutOptions, "length" | "repel">,
  fixedKey?: string | null
): number {
  const lenScale = Math.max(0.4, Math.min(2.2, options.length))
  const repelScale = Math.max(0.2, Math.min(3, options.repel))

  for (let e = 0; e < edgePairs.length; e++) {
    const a = nodes[edgePairs[e][0]]
    const b = nodes[edgePairs[e][1]]
    const dx = b.x - a.x
    const dy = b.y - a.y
    const dist = Math.max(1, Math.hypot(dx, dy))
    const baseLen = a.kind === "memory" || b.kind === "memory" ? 96 : 196
    const force = (0.034 * (dist - baseLen * lenScale)) / dist
    a.vx += dx * force
    a.vy += dy * force
    b.vx -= dx * force
    b.vy -= dy * force
  }

  const repelPair = (a: SimNode, b: SimNode, cutoffSq: number) => {
    let dx = a.x - b.x
    let dy = a.y - b.y
    if (Math.abs(dx) < 0.01 && Math.abs(dy) < 0.01) {
      dx = 0.01
      dy = 0.01
    }
    const distSq = dx * dx + dy * dy
    if (cutoffSq > 0 && distSq > cutoffSq) return
    const dist = Math.max(1, Math.sqrt(distSq))
    const minGap = (a.kind === "memory" ? 26 : 52) + (b.kind === "memory" ? 26 : 52)
    const push =
      Math.min(12, (6400 * repelScale) / (dist * dist)) +
      0.15 * Math.max(0, minGap - dist)
    const fx = (dx / dist) * push
    const fy = (dy / dist) * push
    a.vx += fx
    a.vy += fy
    b.vx -= fx
    b.vy -= fy
  }

  if (nodes.length > 64) {
    // 空间网格近邻排斥：避免大规模记忆图谱 O(n^2) 阻塞主线程
    const cutoff = Math.max(260, 280 * Math.sqrt(repelScale))
    const cutoffSq = cutoff * cutoff
    const buckets = new Map<number, number[]>()
    for (let i = 0; i < nodes.length; i++) {
      const n = nodes[i]
      const cx = Math.floor(n.x / cutoff)
      const cy = Math.floor(n.y / cutoff)
      const bk = (cx + 50000) * 100001 + (cy + 50000)
      const list = buckets.get(bk)
      if (list) list.push(i)
      else buckets.set(bk, [i])
    }
    for (let i = 0; i < nodes.length; i++) {
      const a = nodes[i]
      const cx = Math.floor(a.x / cutoff)
      const cy = Math.floor(a.y / cutoff)
      for (let ox = -1; ox <= 1; ox++) {
        for (let oy = -1; oy <= 1; oy++) {
          const list = buckets.get((cx + ox + 50000) * 100001 + (cy + oy + 50000))
          if (!list) continue
          for (let k = 0; k < list.length; k++) {
            const j = list[k]
            if (j > i) repelPair(a, nodes[j], cutoffSq)
          }
        }
      }
    }
  } else {
    for (let i = 0; i < nodes.length; i++) {
      const a = nodes[i]
      for (let j = i + 1; j < nodes.length; j++) {
        repelPair(a, nodes[j], 0)
      }
    }
  }

  let speed = 0
  for (let i = 0; i < nodes.length; i++) {
    const n = nodes[i]
    if (n.key === fixedKey) {
      n.vx = 0
      n.vy = 0
      continue
    }
    const bias = n.kind === "memory" ? 0.004 : 0.018
    const damping = 0.78 / Math.sqrt(Math.max(1, n.mass))
    n.vx = (n.vx + bias * (n.ax - n.x)) * damping
    n.vy = (n.vy + bias * (n.ay - n.y)) * damping
    n.x += n.vx
    n.y += n.vy
    speed = Math.max(speed, Math.abs(n.vx), Math.abs(n.vy))
  }
  return speed
}

function indexEdges(
  nodes: ReadonlyArray<SimNode>,
  edges: ReadonlyArray<{ fromKey: string; toKey: string }>
): [number, number][] {
  const indexByKey = new Map<string, number>()
  for (let i = 0; i < nodes.length; i++) indexByKey.set(nodes[i].key, i)
  const pairs: [number, number][] = []
  for (const edge of edges) {
    const a = indexByKey.get(edge.fromKey)
    const b = indexByKey.get(edge.toKey)
    if (a !== undefined && b !== undefined) pairs.push([a, b])
  }
  return pairs
}

/**
 * 执行单步力导向迭代（参考 Obsidian 弹簧 + 排斥 + 弱锚点约束 + 质量阻尼）。
 * 返回本步最大节点速度，供动画帧判断收敛停止。
 */
export function stepForceLayout(
  nodes: SimNode[],
  edges: ReadonlyArray<{ fromKey: string; toKey: string }>,
  options: Pick<MemoryLayoutOptions, "length" | "repel">,
  fixedKey?: string | null
): number {
  return stepForceWithEdges(nodes, indexEdges(nodes, edges), options, fixedKey)
}

/** 同步迭代直至收敛或达到上限（用于初始稳定布局与减少动态效果下的即时重排） */
export function runForceSettle(
  nodes: SimNode[],
  edges: ReadonlyArray<{ fromKey: string; toKey: string }>,
  options: Pick<MemoryLayoutOptions, "length" | "repel">,
  maxIterations = 150,
  fixedKey?: string | null,
  timeBudgetMs?: number
): number {
  const edgePairs = indexEdges(nodes, edges)
  const startMs = timeBudgetMs != null && typeof performance !== "undefined" ? performance.now() : 0
  let still = 0
  let lastSpeed = 0
  for (let i = 0; i < maxIterations; i++) {
    lastSpeed = stepForceWithEdges(nodes, edgePairs, options, fixedKey)
    still = lastSpeed < 0.045 ? still + 1 : 0
    if (still >= 5) break
    if (timeBudgetMs != null && i >= 6 && performance.now() - startMs >= timeBudgetMs) break
  }
  for (const n of nodes) {
    n.vx = 0
    n.vy = 0
  }
  return lastSpeed
}

function kindOrder(k: MemoryNodeKind): number {
  return k === "project" ? 0 : k === "asset" ? 1 : 2
}

function finalizeLayout(
  nodes: MemoryGraphNode[],
  pos: Map<string, Point>
): { nodes: PositionedNode[]; positions: Map<string, Point> } {
  const rounded = new Map<string, Point>()
  const positioned: PositionedNode[] = nodes.map((n) => {
    const p = pos.get(n.key) ?? { x: 0, y: 0 }
    const pt = { x: Math.round(p.x), y: Math.round(p.y) }
    rounded.set(n.key, pt)
    return { ...n, x: pt.x, y: pt.y }
  })
  return { nodes: positioned, positions: rounded }
}

/**
 * 缩小时聚合（P14 + P16e）：
 * 1. 先按项目聚合：拥有至少 1 个归属成员的项目收敛成「项目簇」；
 * 2. 未归入项目的记忆按资源聚合：拥有至少 1 篇未归属项目知识的资源收敛成「资源簇」；
 * 3. 零记忆的孤立资源与独立知识节点照常保留，跨簇边去重保留。
 */
export function buildClusterView(
  nodes: PositionedNode[],
  edges: MemoryGraphEdge[],
  formatProjectSubtitle: (assets: number, memories: number) => string,
  formatAssetSubtitle: (memories: number) => string = (m) => `${m} 篇知识`
): ClusterView {
  const projects = nodes.filter((n) => n.kind === "project")
  const assigned = new Set<string>()
  const clusterNodes: ClusterNode[] = []
  const clusterMap = new Map<string, ClusterNode>()
  const memberToCluster = new Map<string, string>()
  let hasClusters = false

  // 1. 先按项目聚合
  for (const p of projects) {
    const members = nodes.filter((n) => n.key !== p.key && n.projectId === p.id)
    if (members.length === 0) continue
    hasClusters = true
    assigned.add(p.key)
    for (const m of members) assigned.add(m.key)
    const assetCount = members.filter((m) => m.kind === "asset").length
    const memCount = members.filter((m) => m.kind === "memory").length
    const cn: ClusterNode = {
      key: p.key,
      kind: "cluster",
      clusterKind: "project",
      id: p.id,
      title: p.title,
      subtitle: formatProjectSubtitle(assetCount, memCount),
      count: members.length + 1,
      projectId: p.id,
      recent: members.some((m) => m.recent),
      x: p.x,
      y: p.y,
    }
    clusterNodes.push(cn)
    clusterMap.set(p.key, cn)
    memberToCluster.set(p.key, cn.key)
    for (const m of members) {
      clusterMap.set(m.key, cn)
      memberToCluster.set(m.key, cn.key)
    }
  }

  // 预先索引 memory-scope 归属边，支持未设 assetId 的旧快照仍可归入对应资源
  const scopeAssetOfMemory = new Map<string, string>()
  for (const e of edges) {
    if (e.source !== "memory-scope") continue
    if (e.fromKind === "memory" && e.toKind === "asset" && !scopeAssetOfMemory.has(e.fromKey)) {
      scopeAssetOfMemory.set(e.fromKey, e.toId)
    } else if (e.toKind === "memory" && e.fromKind === "asset" && !scopeAssetOfMemory.has(e.toKey)) {
      scopeAssetOfMemory.set(e.toKey, e.fromId)
    }
  }

  // 2. 未归入项目的记忆按资源聚合
  const unassignedAssets = nodes.filter((n) => n.kind === "asset" && !assigned.has(n.key))
  for (const a of unassignedAssets) {
    const members = nodes.filter((n) => {
      if (n.kind !== "memory" || assigned.has(n.key)) return false
      const ownerAsset = n.assetId ?? scopeAssetOfMemory.get(n.key)
      return ownerAsset === a.id
    })
    if (members.length === 0) continue
    hasClusters = true
    assigned.add(a.key)
    for (const m of members) assigned.add(m.key)
    const cn: ClusterNode = {
      key: a.key,
      kind: "cluster",
      clusterKind: "asset",
      id: a.id,
      title: a.title,
      subtitle: formatAssetSubtitle(members.length),
      count: members.length,
      assetType: a.assetType,
      provider: a.provider,
      assetId: a.id,
      recent: members.some((m) => m.recent),
      x: a.x,
      y: a.y,
    }
    clusterNodes.push(cn)
    clusterMap.set(a.key, cn)
    memberToCluster.set(a.key, cn.key)
    for (const m of members) {
      clusterMap.set(m.key, cn)
      memberToCluster.set(m.key, cn.key)
    }
  }

  // 3. 保留孤立节点（无记忆的资源、全局知识等）
  for (const n of nodes) {
    if (assigned.has(n.key)) continue
    const cn: ClusterNode = {
      key: n.key,
      kind: n.kind,
      id: n.id,
      title: n.title,
      subtitle: n.subtitle,
      assetType: n.assetType,
      provider: n.provider,
      assetId: n.assetId,
      projectId: n.projectId,
      memoryKind: n.memoryKind,
      memoryStatus: n.memoryStatus,
      createdAt: n.createdAt,
      updatedAt: n.updatedAt,
      recent: n.recent,
      x: n.x,
      y: n.y,
    }
    clusterNodes.push(cn)
    clusterMap.set(n.key, cn)
    memberToCluster.set(n.key, cn.key)
  }

  const seen = new Set<string>()
  const clusterEdges: ClusterEdge[] = []
  for (const e of edges) {
    const a = clusterMap.get(e.fromKey)
    const b = clusterMap.get(e.toKey)
    if (!a || !b || a.key === b.key) continue
    const pair = a.key < b.key ? `${a.key}::${b.key}` : `${b.key}::${a.key}`
    if (seen.has(pair)) continue
    seen.add(pair)
    clusterEdges.push({
      id: `cl:${pair}`,
      fromKey: a.key,
      toKey: b.key,
      label: e.meaning,
      source: e.source,
      verification: e.verification,
    })
  }

  return {
    nodes: clusterNodes,
    edges: clusterEdges,
    nodeMap: new Map(clusterNodes.map((n) => [n.key, n])),
    memberToCluster,
    hasClusters,
  }
}

/** P16e：按首次记录时间 `createdAt` 升序排列可见记忆（修订旧页只改 updatedAt，不影响回放顺序） */
export function sortMemoriesByFirstRecorded<
  T extends Pick<MemoryGraphNode, "key" | "id" | "kind" | "createdAt" | "updatedAt">,
>(nodes: ReadonlyArray<T>): T[] {
  return nodes
    .filter((n) => n.kind === "memory")
    .slice()
    .sort((a, b) => {
      const ta = a.createdAt ?? a.updatedAt ?? ""
      const tb = b.createdAt ?? b.updatedAt ?? ""
      return ta.localeCompare(tb) || a.id.localeCompare(b.id)
    })
}

/** 估算节点标签在屏幕上的像素宽度（用于无 DOM 抖动的标签避让） */
export function estimateNodeLabelWidth(text: string, isMemory: boolean): number {
  let units = 0
  for (const ch of text) units += ch.charCodeAt(0) > 127 ? 1.85 : 1
  const charPx = isMemory ? 6.5 : 7.1
  return Math.min(168, Math.max(40, Math.round(units * charPx + 14)))
}

interface Box {
  x: number
  y: number
  w: number
  h: number
}

function boxesOverlap(a: Box, b: Box): boolean {
  return Math.abs(a.x - b.x) * 2 < a.w + b.w + 6 && Math.abs(a.y - b.y) * 2 < a.h + b.h + 4
}

export interface ScreenNodeForLabels {
  key: string
  kind: ClusterNode["kind"]
  title: string
  subtitle?: string
  px: number
  py: number
  rank: number
  ownerKey?: string
  width?: number
}

/**
 * 屏幕空间标签碰撞避让与密度控制（对齐原型 memory.js labels()）：
 * - 先为每个节点图形保留禁区；
 * - 按优先级（高亮/命中 > 邻接 > 项目/资源 > 近期/待核实记忆 > 普通记忆）依次尝试下方/上方/左右候选位；
 * - 密度 0（少）隐藏非激活记忆标签；密度 1（中）在高密缩放时按归属限流；密度 2（多）尽可能展示全部不重叠标签；
 * - 返回不与节点及标签重叠的当前激活边说明胶囊。
 */
export function placeScreenLabels(
  nodes: ReadonlyArray<ScreenNodeForLabels>,
  edges: ReadonlyArray<{
    id: string
    fromKey: string
    toKey: string
    label?: string
    source?: MemoryGraphEdge["source"]
  }>,
  stageW: number,
  stageH: number,
  scale: number,
  fitScale: number,
  density: 0 | 1 | 2,
  activeKey: string | null,
  showEdgeCaptions: boolean
): { labels: Map<string, LabelPlacement>; captions: EdgeCaption[] } {
  const labels = new Map<string, LabelPlacement>()
  const captions: EdgeCaption[] = []
  if (stageW <= 0 || stageH <= 0 || nodes.length === 0) return { labels, captions }

  const busy: Box[] = nodes.map((n) => {
    const r = nodeRadius(n.kind)
    return { x: n.px, y: n.py, w: r * 2, h: r * 2 }
  })
  const byKey = new Map(nodes.map((n) => [n.key, n]))
  const order = [...nodes].sort((a, b) => b.rank - a.rank || a.key.localeCompare(b.key))
  const sparse = nodes.length > 16 && scale < fitScale * 1.35
  const budget = sparse ? Math.max(4, Math.round(stageW / 160)) : 18
  const perOwner = new Map<string, number>()
  let shownMemory = 0

  for (const n of order) {
    const isMemory = n.kind === "memory"
    const hasSubtitle = Boolean(n.subtitle)
    const r = nodeRadius(n.kind)
    const titleWidth =
      n.width && n.width > 0 ? Math.min(168, n.width) : estimateNodeLabelWidth(n.title, isMemory)
    const subWidth = n.subtitle ? estimateNodeLabelWidth(n.subtitle, true) : 0
    const width = Math.min(168, Math.max(titleWidth, subWidth))
    const labelH = hasSubtitle ? 36 : 20
    const owner = n.ownerKey ?? "__free__"
    const crowded = sparse && (perOwner.get(owner) ?? 0) >= 2
    const hideByDensity =
      isMemory &&
      n.rank < 4 &&
      (density === 0 || (density === 1 && (crowded || shownMemory >= budget)))

    const dy = r + (n.kind === "cluster" ? (hasSubtitle ? 26 : 18) : 15)
    const dx = width / 2 + r + 6
    const offsets: [number, number][] = [
      [0, dy],
      [0, -dy],
      [dx, 0],
      [-dx, 0],
    ]
    if (!isMemory) {
      offsets.push([0, dy + 16], [0, -dy - 16], [dx, dy], [-dx, dy])
    }
    const candidates: Box[] = offsets.map(([ox, oy]) => ({
      x: n.px + ox,
      y: n.py + oy,
      w: width,
      h: labelH,
    }))
    const available = candidates.filter(
      (b) => b.x > width / 2 + 4 && b.x + width / 2 < stageW - 4 && b.y > 46 && b.y < stageH - 48
    )
    let box = available.find((c) => !busy.some((other) => boxesOverlap(c, other)))
    if (!box && (n.key === activeKey || !isMemory)) {
      box = available[0] ?? candidates[0]
    }

    if (hideByDensity || !box) {
      labels.set(n.key, { visible: false, offsetX: 0, offsetY: dy })
      continue
    }

    labels.set(n.key, {
      visible: true,
      offsetX: Math.round(box.x - n.px),
      offsetY: Math.round(box.y - n.py),
    })
    busy.push(box)
    if (isMemory) {
      shownMemory += 1
      perOwner.set(owner, (perOwner.get(owner) ?? 0) + 1)
    }
  }

  if (showEdgeCaptions && activeKey) {
    const activeNode = byKey.get(activeKey)
    for (const edge of edges) {
      if (!edge.label) continue
      if (edge.fromKey !== activeKey && edge.toKey !== activeKey) continue
      if (edge.source === "memory-scope" && activeNode?.kind !== "memory") continue
      const a = byKey.get(edge.fromKey)
      const b = byKey.get(edge.toKey)
      if (!a || !b) continue
      const rect: Box = {
        x: Math.round((a.px + b.px) / 2),
        y: Math.round((a.py + b.py) / 2),
        w: measureEdgeLabelWidth(edge.label),
        h: 20,
      }
      if (busy.some((other) => boxesOverlap(rect, other))) continue
      busy.push(rect)
      captions.push({ id: edge.id, x: rect.x, y: rect.y, text: edge.label })
    }
  }

  return { labels, captions }
}

/** 计算适配所有可见节点的变换（为四角 HUD 留出安全边距） */
export function computeFitTransform(
  nodes: ReadonlyArray<Point>,
  stageW: number,
  stageH: number,
  forceScale?: number
): FitTransform {
  if (nodes.length === 0 || stageW <= 0 || stageH <= 0) {
    return { tx: Math.round(stageW / 2), ty: Math.round(stageH / 2), scale: 1 }
  }
  const compact = stageW < 640 || stageH < 460
  const padX = compact ? 42 : 84
  const padTop = compact ? 58 : 74
  const padBottom = compact ? 66 : 84
  let minX = Infinity
  let maxX = -Infinity
  let minY = Infinity
  let maxY = -Infinity
  for (const n of nodes) {
    if (n.x < minX) minX = n.x
    if (n.x > maxX) maxX = n.x
    if (n.y < minY) minY = n.y
    if (n.y > maxY) maxY = n.y
  }
  const spanW = Math.max(200, maxX - minX + 160)
  const spanH = Math.max(150, maxY - minY + 110)
  const availW = Math.max(180, stageW - padX * 2)
  const availH = Math.max(140, stageH - padTop - padBottom)
  const rawScale = Math.min(availW / spanW, availH / spanH)
  const minAutoScale = nodes.length > 16 ? (compact ? 0.34 : 0.42) : compact ? 0.62 : 0.74
  const scale =
    forceScale !== undefined
      ? clampZoom(forceScale)
      : Math.max(minAutoScale, Math.min(1.06, Math.round(rawScale * 100) / 100))
  const cx = (minX + maxX) / 2
  const cy = (minY + maxY) / 2
  const targetCx = stageW / 2
  const targetCy = padTop + availH / 2
  return {
    scale,
    tx: Math.round(targetCx - cx * scale),
    ty: Math.round(targetCy - cy * scale),
  }
}

export function clampZoom(scale: number): number {
  return Math.max(MIN_ZOOM, Math.min(MAX_ZOOM, Math.round(scale * 100) / 100))
}

/** 围绕指定画布点缩放，保持指针下的世界坐标不跳动 */
export function zoomAroundPoint(
  current: { tx: number; ty: number; scale: number },
  nextScaleRaw: number,
  pivotX: number,
  pivotY: number
): FitTransform {
  const nextScale = clampZoom(nextScaleRaw)
  if (nextScale === current.scale) return { ...current }
  const worldX = (pivotX - current.tx) / current.scale
  const worldY = (pivotY - current.ty) / current.scale
  return {
    scale: nextScale,
    tx: Math.round(pivotX - worldX * nextScale),
    ty: Math.round(pivotY - worldY * nextScale),
  }
}

/** 方向键在画布节点间按空间距离跳转 */
export function findDirectionalNode(
  currentKey: string,
  direction: "ArrowLeft" | "ArrowRight" | "ArrowUp" | "ArrowDown",
  nodes: ReadonlyArray<{ key: string; x: number; y: number }>
): string | null {
  const current = nodes.find((n) => n.key === currentKey)
  if (!current) return nodes[0]?.key ?? null
  let bestKey: string | null = null
  let bestScore = Infinity
  for (const n of nodes) {
    if (n.key === currentKey) continue
    const dx = n.x - current.x
    const dy = n.y - current.y
    const primary =
      direction === "ArrowRight"
        ? dx
        : direction === "ArrowLeft"
          ? -dx
          : direction === "ArrowDown"
            ? dy
            : -dy
    if (primary <= 8) continue
    const ortho = direction === "ArrowLeft" || direction === "ArrowRight" ? Math.abs(dy) : Math.abs(dx)
    const score = primary + ortho * 1.8
    if (score < bestScore) {
      bestScore = score
      bestKey = n.key
    }
  }
  return bestKey
}

/** 节点被删除或撤权时，按已知邻居优先再按欧氏距离找最近可见节点 */
export function findNearestVisibleNode(
  removedKey: string,
  lastPositions: ReadonlyMap<string, Point>,
  lastEdges: ReadonlyArray<MemoryGraphEdge>,
  visibleNodes: ReadonlyArray<MemoryGraphNode>
): string | null {
  if (visibleNodes.length === 0) return null
  const visibleMap = new Map(visibleNodes.map((n) => [n.key, n]))
  const directNeighbors: string[] = []
  for (const e of lastEdges) {
    if (e.fromKey === removedKey && visibleMap.has(e.toKey)) directNeighbors.push(e.toKey)
    else if (e.toKey === removedKey && visibleMap.has(e.fromKey)) directNeighbors.push(e.fromKey)
  }
  const origin = lastPositions.get(removedKey) ?? { x: 0, y: 0 }
  const pool = directNeighbors.length > 0 ? directNeighbors : visibleNodes.map((n) => n.key)
  let best = pool[0]
  let bestDist = Infinity
  for (const key of pool) {
    const p = lastPositions.get(key)
    if (!p) continue
    const d = Math.hypot(p.x - origin.x, p.y - origin.y)
    if (d < bestDist) {
      bestDist = d
      best = key
    }
  }
  return best
}

/** 截断过长的画布边标签，避免文字超出圆角背景框 */
export function formatEdgeCanvasLabel(text: string): string {
  const clean = text.trim()
  if ([...clean].length <= 14) return clean
  return `${[...clean].slice(0, 13).join("")}…`
}

/** 估算边标签胶囊宽度 */
export function measureEdgeLabelWidth(text: string): number {
  let units = 0
  for (const ch of text) units += ch.charCodeAt(0) > 127 ? 1.85 : 1
  return Math.min(196, Math.max(48, Math.round(units * 6.5 + 20)))
}
