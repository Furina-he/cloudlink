// P14 记忆图谱纯函数布局引擎：稳定确定性坐标、增量保留位置、缩放聚合与视口适配（无外部图库依赖）
import type { MemoryGraphEdge, MemoryGraphNode, MemoryNodeKind } from "@/bindings"

export const CLUSTER_SCALE_THRESHOLD = 0.72
export const MIN_ZOOM = 0.42
export const MAX_ZOOM = 2.0

export interface Point {
  x: number
  y: number
}

export interface PositionedNode extends MemoryGraphNode {
  x: number
  y: number
}

export interface ClusterNode {
  key: string
  kind: "cluster" | MemoryNodeKind
  id: string
  title: string
  subtitle?: string
  count?: number
  assetType?: string
  provider?: string
  memoryKind?: MemoryGraphNode["memoryKind"]
  memoryStatus?: MemoryGraphNode["memoryStatus"]
  recent: boolean
  x: number
  y: number
}

export interface ClusterEdge {
  id: string
  fromKey: string
  toKey: string
  label?: string
  verification: MemoryGraphEdge["verification"]
}

export interface ClusterView {
  nodes: ClusterNode[]
  edges: ClusterEdge[]
  nodeMap: Map<string, ClusterNode>
  hasClusters: boolean
}

export interface FitTransform {
  tx: number
  ty: number
  scale: number
}

function hashSeed(input: string): number {
  let h = 2166136261
  for (let i = 0; i < input.length; i++) {
    h ^= input.charCodeAt(i)
    h = Math.imul(h, 16777619)
  }
  return (h >>> 0) / 4294967295
}

/**
 * 为可见图谱计算确定性、无重叠的 2D 坐标。
 * 增量刷新时保留 `prevPositions` 里已有节点的坐标，只为新节点分配平滑初始位并局部排斥去重。
 */
export function layoutGraph(
  nodes: MemoryGraphNode[],
  edges: MemoryGraphEdge[],
  prevPositions?: ReadonlyMap<string, Point>,
  localCenterKey?: string | null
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

  // 局部聚焦模式：中心节点居原点，1-hop 邻接节点按类型均匀环绕（不重叠）
  if (localCenterKey && byKey.has(localCenterKey)) {
    pos.set(localCenterKey, { x: 0, y: 0 })
    const ring = nodes
      .filter((n) => n.key !== localCenterKey)
      .sort((a, b) => kindOrder(a.kind) - kindOrder(b.kind) || a.title.localeCompare(b.title, "zh-CN") || a.key.localeCompare(b.key))
    const total = ring.length
    const radius = total <= 4 ? 195 : total <= 8 ? 225 : 260
    ring.forEach((n, idx) => {
      const angle = (idx / Math.max(1, total)) * Math.PI * 2 - Math.PI / 2
      pos.set(n.key, {
        x: Math.round(Math.cos(angle) * radius),
        y: Math.round(Math.sin(angle) * radius * 0.84),
      })
    })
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

  // 2. 项目中心位：水平/网格舒展分布，兼顾 1000×680 与 760×520 侧栏视口不裁切标签
  const prjCols = Math.max(1, Math.min(3, Math.ceil(Math.sqrt(projects.length))))
  const prjSpanX = projects.length >= 3 ? 310 : 320
  const prjSpanY = 265
  projects.forEach((p, idx) => {
    if (pos.has(p.key)) return
    const col = idx % prjCols
    const row = Math.floor(idx / prjCols)
    const rowCount = Math.min(prjCols, projects.length - row * prjCols)
    const x = (col - (rowCount - 1) / 2) * prjSpanX
    const y = row * prjSpanY - 24
    pos.set(p.key, { x, y })
  })

  // 3. 归属某个项目的资产绕项目下方弧线分布；无项目资产成排分布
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
      const r = count > 4 ? 155 : 132
      pos.set(a.key, {
        x: center.x + Math.cos(angle) * r,
        y: center.y + Math.sin(angle) * r * 0.84,
      })
    })
  }
  const looseY = projects.length > 0 ? 142 : 0
  looseAssets.forEach((a, idx) => {
    const cols = Math.min(4, looseAssets.length)
    const col = idx % cols
    const row = Math.floor(idx / cols)
    const rowCount = Math.min(cols, looseAssets.length - row * cols)
    pos.set(a.key, {
      x: (col - (rowCount - 1) / 2) * 155,
      y: looseY + row * 110,
    })
  })

  // 4. 知识节点：若有邻接锚点则取邻接质心外推，孤立知识整齐排在下方独立区
  const orphanMemories: MemoryGraphNode[] = []
  const placedPerAnchor = new Map<string, number>()
  for (const m of memories) {
    if (pos.has(m.key)) continue
    const adj = (neighbors.get(m.key) ?? []).filter((k) => pos.has(k))
    const projectAnchorKey = m.projectId && pos.has(`project:${m.projectId}`) ? `project:${m.projectId}` : null
    if (adj.length === 0 && !projectAnchorKey) {
      orphanMemories.push(m)
      continue
    }
    const anchorKeys = adj.length > 0 ? adj : [projectAnchorKey!]
    let cx = 0
    let cy = 0
    for (const ak of anchorKeys) {
      const p = pos.get(ak)!
      cx += p.x
      cy += p.y
    }
    cx /= anchorKeys.length
    cy /= anchorKeys.length
    const groupKey = projectAnchorKey ?? anchorKeys[0]
    const seq = placedPerAnchor.get(groupKey) ?? 0
    placedPerAnchor.set(groupKey, seq + 1)
    const angle = ((seq * 2.399963) + hashSeed(m.key) * 0.8) - Math.PI * 0.6
    const ring = 122 + Math.floor(seq / 6) * 58
    pos.set(m.key, {
      x: cx + Math.cos(angle) * ring,
      y: cy + Math.sin(angle) * ring * 0.82,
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

  // 5. 有限次确定性排斥与弱边拉近，确保无重叠、标签可读且立即收敛静止
  const mutableKeys = nodes.map((n) => n.key).filter((k) => !fixedKeys.has(k))
  const allKeys = nodes.map((n) => n.key)
  const iterations = fixedKeys.size > 0 ? 28 : 55
  const minSepX = 136
  const minSepY = 86

  for (let step = 0; step < iterations; step++) {
    const cool = 1 - step / (iterations + 4)
    const disp = new Map<string, Point>()
    for (const k of mutableKeys) disp.set(k, { x: 0, y: 0 })

    // 节点间椭圆排斥（横向给标签更多呼吸空间）
    for (let i = 0; i < allKeys.length; i++) {
      for (let j = i + 1; j < allKeys.length; j++) {
        const ka = allKeys[i]
        const kb = allKeys[j]
        const aFixed = fixedKeys.has(ka)
        const bFixed = fixedKeys.has(kb)
        if (aFixed && bFixed) continue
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
    }

    // 温和边拉力，使关联节点保持视觉聚拢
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
      const target = 185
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
 * 缩小时按项目聚合：每个拥有至少 1 个归属成员的项目收敛成「项目簇」，
 * 跨项目边与未归属节点照常保留。
 */
export function buildClusterView(
  nodes: PositionedNode[],
  edges: MemoryGraphEdge[],
  formatSubtitle: (assets: number, memories: number) => string
): ClusterView {
  const projects = nodes.filter((n) => n.kind === "project")
  const assigned = new Set<string>()
  const clusterNodes: ClusterNode[] = []
  const clusterMap = new Map<string, ClusterNode>()
  let hasClusters = false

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
      id: p.id,
      title: p.title,
      subtitle: formatSubtitle(assetCount, memCount),
      count: members.length + 1,
      recent: members.some((m) => m.recent),
      x: p.x,
      y: p.y,
    }
    clusterNodes.push(cn)
    clusterMap.set(p.key, cn)
    for (const m of members) clusterMap.set(m.key, cn)
  }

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
      memoryKind: n.memoryKind,
      memoryStatus: n.memoryStatus,
      recent: n.recent,
      x: n.x,
      y: n.y,
    }
    clusterNodes.push(cn)
    clusterMap.set(n.key, cn)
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
      verification: e.verification,
    })
  }

  return {
    nodes: clusterNodes,
    edges: clusterEdges,
    nodeMap: new Map(clusterNodes.map((n) => [n.key, n])),
    hasClusters,
  }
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
  const padX = compact ? 36 : 84
  const padTop = compact ? 58 : 74
  const padBottom = compact ? 66 : 82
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
  const spanW = Math.max(200, maxX - minX + 190)
  const spanH = Math.max(150, maxY - minY + 115)
  const availW = Math.max(180, stageW - padX * 2)
  const availH = Math.max(140, stageH - padTop - padBottom)
  const rawScale = Math.min(availW / spanW, availH / spanH)
  const minAutoScale = compact ? 0.62 : 0.74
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

/** 截断过长的画布边标签，避免 SVG 文字超出圆角背景框 */
export function formatEdgeCanvasLabel(text: string): string {
  const clean = text.trim()
  if ([...clean].length <= 14) return clean
  return `${[...clean].slice(0, 13).join("")}…`
}

/** 估算 SVG 边标签胶囊宽度 */
export function measureEdgeLabelWidth(text: string): number {
  let units = 0
  for (const ch of text) units += ch.charCodeAt(0) > 127 ? 1.85 : 1
  return Math.min(196, Math.max(48, Math.round(units * 6.5 + 20)))
}
