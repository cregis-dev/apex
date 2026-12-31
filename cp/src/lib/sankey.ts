import type { TopologyNode, TopologyLink } from './types.ts'

export const KIND_ORDER = ['team', 'router', 'channel', 'model'] as const
export type TopologyKind = (typeof KIND_ORDER)[number]
export const COLUMN_HEADERS = ['USERS', 'ROUTERS', 'CHANNELS', 'MODELS'] as const
export const KIND_PLURAL: Record<TopologyKind, string> = {
  team: 'users',
  router: 'routers',
  channel: 'channels',
  model: 'models',
}

export function depthOf(kind: string): number {
  const i = KIND_ORDER.indexOf(kind as TopologyKind)
  return i < 0 ? 0 : i
}

export interface SankeyMember {
  name: string
  requests: number
  total_tokens: number
  weight: number
  share: number
}

export interface SankeyNodeLayout {
  index: number
  name: string
  displayName: string
  kind: TopologyKind
  depth: number
  isOthers: boolean
  members: SankeyMember[]
  value: number
  requests: number
  total_tokens: number
  share: number
  x: number
  y: number
  h: number
}

export interface SankeyLinkLayout {
  index: number
  source: number
  target: number
  value: number
  total_tokens: number
  weight: number
  x0: number
  x1: number
  sy0: number
  sy1: number
  ty0: number
  ty1: number
  path: string
  involvesOthers: boolean
}

export interface SankeyColumnInfo {
  kind: TopologyKind
  header: string
  x: number
  totalCount: number
  foldedCount: number
  canFold: boolean
}

export interface SankeyLayout {
  width: number
  height: number
  nodeWidth: number
  headerY: number
  nodes: SankeyNodeLayout[]
  links: SankeyLinkLayout[]
  columns: SankeyColumnInfo[]
  maxLayerTotal: number
  hasFoldableColumns: boolean
  totalFoldedCount: number
}

const MAX_VISIBLE_SLOTS = 8
const MIN_KEEP = 4
const MIN_SHARE_TO_KEEP = 0.015
const MIN_FOLD_WHEN_UNDER_CAP = 3
const MAX_LABEL_UNITS = 22
const MAX_MIDDLE_LABEL_UNITS = 18

const WIDTH = 960
const NODE_W = 12
const PAD = { top: 34, right: 18, bottom: 16, left: 18 }
const HEADER_Y = 16

function safeNum(v: number): number {
  return Number.isFinite(v) && v > 0 ? v : 0
}

function charDisplayWidth(ch: string): number {
  const cp = ch.codePointAt(0) ?? 0
  if (
    (cp >= 0x1100 && cp <= 0x115f) ||
    (cp >= 0x2e80 && cp <= 0xa4cf) ||
    (cp >= 0xac00 && cp <= 0xd7a3) ||
    (cp >= 0xf900 && cp <= 0xfaff) ||
    (cp >= 0xfe10 && cp <= 0xfe6f) ||
    (cp >= 0xff00 && cp <= 0xff60) ||
    (cp >= 0xffe0 && cp <= 0xffe6) ||
    cp >= 0x1f300
  ) {
    return 2
  }
  return 1
}

function truncateLabel(s: string, maxUnits = MAX_LABEL_UNITS): string {
  const chars = Array.from(s)
  let total = 0
  for (const ch of chars) total += charDisplayWidth(ch)
  if (total <= maxUnits) return s

  let used = 0
  let out = ''
  const budget = Math.max(1, maxUnits - 1)
  for (const ch of chars) {
    const w = charDisplayWidth(ch)
    if (used + w > budget) break
    out += ch
    used += w
  }
  return `${out}…`
}

function computeKeepCount(sortedWeights: number[], colTotal: number): number {
  const count = sortedWeights.length
  if (count <= MIN_KEEP + 1) return count
  if (colTotal <= 0) {
    return count <= MAX_VISIBLE_SLOTS ? count : MAX_VISIBLE_SLOTS - 1
  }
  let k = MIN_KEEP
  const cap = Math.min(count, MAX_VISIBLE_SLOTS - 1)
  while (k < cap && sortedWeights[k] / colTotal >= MIN_SHARE_TO_KEEP) {
    k++
  }
  const folded = count - k
  if (count > MAX_VISIBLE_SLOTS) return k
  return folded >= MIN_FOLD_WHEN_UNDER_CAP ? k : count
}

function solveColumnScale(values: number[], availH: number, minH: number, gap: number): number {
  if (values.length === 0) return Infinity
  let budget = availH - gap * Math.max(0, values.length - 1)
  if (budget <= values.length * minH) return 0

  const asc = [...values].sort((a, b) => a - b)
  let remSum = asc.reduce((s, v) => s + v, 0)
  if (remSum <= 0) return Infinity

  let s = budget / remSum
  for (const v of asc) {
    if (v * s < minH) {
      budget -= minH
      remSum -= v
      if (remSum <= 0 || budget <= 0) return 0
      s = budget / remSum
    } else {
      break
    }
  }
  return s
}

function allocateIntervals(
  nodeY: number,
  nodeH: number,
  linkIndices: number[],
  weightOfLink: (idx: number) => number,
  scale: number,
): Map<number, [number, number]> {
  const out = new Map<number, [number, number]>()
  if (linkIndices.length === 0) return out

  const rawW = linkIndices.map((idx) => Math.max(1.5, weightOfLink(idx) * scale))
  const sumRaw = rawW.reduce((s, w) => s + w, 0)

  if (sumRaw <= nodeH) {
    let cy = nodeY + (nodeH - sumRaw) / 2
    for (let k = 0; k < linkIndices.length; k++) {
      const w = rawW[k]
      out.set(linkIndices[k], [cy, cy + w])
      cy += w
    }
  } else {
    const ratio = nodeH / sumRaw
    let cy = nodeY
    for (let k = 0; k < linkIndices.length; k++) {
      const slotH = rawW[k] * ratio
      const mid = cy + slotH / 2
      const half = Math.min(nodeH / 2, Math.max(0.6, slotH / 2))
      const a0 = Math.max(nodeY, Math.min(nodeY + nodeH - 2 * half, mid - half))
      const a1 = a0 + 2 * half
      out.set(linkIndices[k], [a0, a1])
      cy += slotH
    }
  }

  return out
}

export function buildSankeyLayout(
  nodes: TopologyNode[],
  links: TopologyLink[],
  weight: 'requests' | 'tokens',
  expandedKinds: ReadonlySet<TopologyKind>,
): SankeyLayout {
  const colX = (depth: number) =>
    PAD.left + (WIDTH - PAD.left - PAD.right - NODE_W) * (depth / (KIND_ORDER.length - 1))

  const emptyColumns: SankeyColumnInfo[] = KIND_ORDER.map((kind, depth) => ({
    kind,
    header: COLUMN_HEADERS[depth],
    x: colX(depth),
    totalCount: 0,
    foldedCount: 0,
    canFold: false,
  }))

  if (nodes.length === 0) {
    return {
      width: WIDTH,
      height: 220 + PAD.top + PAD.bottom,
      nodeWidth: NODE_W,
      headerY: HEADER_Y,
      nodes: [],
      links: [],
      columns: emptyColumns,
      maxLayerTotal: 0,
      hasFoldableColumns: false,
      totalFoldedCount: 0,
    }
  }

  const n = nodes.length
  const linkWeight = (l: TopologyLink) => safeNum(weight === 'requests' ? l.value : l.total_tokens)

  const inWeight = new Array<number>(n).fill(0)
  const outWeight = new Array<number>(n).fill(0)
  const inReq = new Array<number>(n).fill(0)
  const outReq = new Array<number>(n).fill(0)
  const inTok = new Array<number>(n).fill(0)
  const outTok = new Array<number>(n).fill(0)

  for (const l of links) {
    if (l.source < 0 || l.source >= n || l.target < 0 || l.target >= n) continue
    const req = safeNum(l.value)
    const tok = safeNum(l.total_tokens)
    const w = linkWeight(l)
    outWeight[l.source] += w
    inWeight[l.target] += w
    outReq[l.source] += req
    inReq[l.target] += req
    outTok[l.source] += tok
    inTok[l.target] += tok
  }

  const origVal = (i: number) => Math.max(inWeight[i], outWeight[i], 0)
  const origReq = (i: number) => Math.max(inReq[i], outReq[i], 0)
  const origTok = (i: number) => Math.max(inTok[i], outTok[i], 0)

  const origLayers: number[][] = [[], [], [], []]
  nodes.forEach((nd, i) => origLayers[depthOf(nd.kind)].push(i))

  interface GroupedNodeDraft {
    name: string
    displayName: string
    kind: TopologyKind
    depth: number
    isOthers: boolean
    members: SankeyMember[]
    directWeight: number
    directReq: number
    directTok: number
  }

  const groupedDrafts: GroupedNodeDraft[] = []
  const groupedLayers: number[][] = [[], [], [], []]
  const origToGrouped = new Array<number>(n)
  const columns: SankeyColumnInfo[] = []
  let hasFoldableColumns = false
  let totalFoldedCount = 0

  for (let depth = 0; depth < KIND_ORDER.length; depth++) {
    const kind = KIND_ORDER[depth]
    const layer = origLayers[depth]
    const sorted = [...layer].sort(
      (a, b) => origVal(b) - origVal(a) || nodes[a].name.localeCompare(nodes[b].name),
    )
    const sortedWeights = sorted.map(origVal)
    const colTotal = sortedWeights.reduce((s, v) => s + v, 0)
    const keepCount = computeKeepCount(sortedWeights, colTotal)
    const canFold = keepCount < sorted.length
    if (canFold) hasFoldableColumns = true

    let foldedCount = 0
    if (canFold && !expandedKinds.has(kind)) {
      const head = sorted.slice(0, keepCount)
      const tail = sorted.slice(keepCount)
      foldedCount = tail.length
      totalFoldedCount += foldedCount

      const labelMaxUnits = depth >= 2 ? MAX_MIDDLE_LABEL_UNITS : MAX_LABEL_UNITS

      for (const origIdx of head) {
        const gIdx = groupedDrafts.length
        origToGrouped[origIdx] = gIdx
        groupedLayers[depth].push(gIdx)
        const name = nodes[origIdx].name
        groupedDrafts.push({
          name,
          displayName: truncateLabel(name, labelMaxUnits),
          kind,
          depth,
          isOthers: false,
          members: [],
          directWeight: origVal(origIdx),
          directReq: origReq(origIdx),
          directTok: origTok(origIdx),
        })
      }

      const othersIdx = groupedDrafts.length
      groupedLayers[depth].push(othersIdx)
      let tailW = 0
      let tailReq = 0
      let tailTok = 0
      const members: SankeyMember[] = tail.map((origIdx) => {
        const mw = origVal(origIdx)
        const mr = origReq(origIdx)
        const mt = origTok(origIdx)
        tailW += mw
        tailReq += mr
        tailTok += mt
        origToGrouped[origIdx] = othersIdx
        return {
          name: nodes[origIdx].name,
          requests: mr,
          total_tokens: mt,
          weight: mw,
          share: colTotal > 0 ? mw / colTotal : 0,
        }
      })
      const othersLabel = `+${tail.length} others`
      groupedDrafts.push({
        name: othersLabel,
        displayName: othersLabel,
        kind,
        depth,
        isOthers: true,
        members,
        directWeight: tailW,
        directReq: tailReq,
        directTok: tailTok,
      })
    } else {
      const labelMaxUnits = depth >= 2 ? MAX_MIDDLE_LABEL_UNITS : MAX_LABEL_UNITS
      for (const origIdx of sorted) {
        const gIdx = groupedDrafts.length
        origToGrouped[origIdx] = gIdx
        groupedLayers[depth].push(gIdx)
        const name = nodes[origIdx].name
        groupedDrafts.push({
          name,
          displayName: truncateLabel(name, labelMaxUnits),
          kind,
          depth,
          isOthers: false,
          members: [],
          directWeight: origVal(origIdx),
          directReq: origReq(origIdx),
          directTok: origTok(origIdx),
        })
      }
    }

    columns.push({
      kind,
      header: COLUMN_HEADERS[depth],
      x: colX(depth),
      totalCount: sorted.length,
      foldedCount,
      canFold,
    })
  }

  // Re-aggregate links
  const aggMap = new Map<string, { source: number; target: number; value: number; total_tokens: number }>()
  for (const l of links) {
    if (l.source < 0 || l.source >= n || l.target < 0 || l.target >= n) continue
    const gs = origToGrouped[l.source]
    const gt = origToGrouped[l.target]
    if (gs === undefined || gt === undefined || gs === gt) continue
    const req = safeNum(l.value)
    const tok = safeNum(l.total_tokens)
    const key = `${gs}->${gt}`
    const existing = aggMap.get(key)
    if (existing) {
      existing.value += req
      existing.total_tokens += tok
    } else {
      aggMap.set(key, {
        source: gs,
        target: gt,
        value: req,
        total_tokens: tok,
      })
    }
  }

  const aggLinks = [...aggMap.values()]
  const gCount = groupedDrafts.length
  const gInW = new Array<number>(gCount).fill(0)
  const gOutW = new Array<number>(gCount).fill(0)
  const gInReq = new Array<number>(gCount).fill(0)
  const gOutReq = new Array<number>(gCount).fill(0)
  const gInTok = new Array<number>(gCount).fill(0)
  const gOutTok = new Array<number>(gCount).fill(0)

  for (const l of aggLinks) {
    const w = weight === 'requests' ? l.value : l.total_tokens
    gOutW[l.source] += w
    gInW[l.target] += w
    gOutReq[l.source] += l.value
    gInReq[l.target] += l.value
    gOutTok[l.source] += l.total_tokens
    gInTok[l.target] += l.total_tokens
  }

  const gValues = groupedDrafts.map((d, i) => Math.max(gInW[i], gOutW[i], d.directWeight))
  const gReqs = groupedDrafts.map((d, i) => Math.max(gInReq[i], gOutReq[i], d.directReq))
  const gToks = groupedDrafts.map((d, i) => Math.max(gInTok[i], gOutTok[i], d.directTok))
  const layerTotals = groupedLayers.map((L) => L.reduce((s, i) => s + gValues[i], 0))
  const maxLayerTotal = Math.max(...layerTotals, 0)

  // Exact non-overlapping vertical layout
  const maxCount = Math.max(...groupedLayers.map((L) => L.length), 1)
  const minNodeH = maxCount > 16 ? 8 : 10
  const gap = maxCount > 20 ? 7 : maxCount > 12 ? 10 : 14
  const targetInnerH =
    maxCount <= 8
      ? Math.max(240, Math.min(360, maxCount * 42))
      : Math.max(360, maxCount * (minNodeH + gap) + 120)

  const nonEmptyScales = groupedLayers
    .filter((L) => L.length > 0)
    .map((L) => solveColumnScale(L.map((i) => gValues[i]), targetInnerH, minNodeH, gap))
  const minScale = nonEmptyScales.length > 0 ? Math.min(...nonEmptyScales) : 0
  const scale = Number.isFinite(minScale) ? minScale : 0

  const nodeHeights = gValues.map((v) => Math.max(minNodeH, v * scale))
  const layerHeights = groupedLayers.map((L) =>
    L.length === 0 ? 0 : L.reduce((s, i) => s + nodeHeights[i], 0) + gap * Math.max(0, L.length - 1),
  )
  const innerH = Math.max(220, ...layerHeights)
  const height = innerH + PAD.top + PAD.bottom

  const nodeLayouts: SankeyNodeLayout[] = new Array<SankeyNodeLayout>(gCount)
  groupedLayers.forEach((L, depth) => {
    const layerH = layerHeights[depth]
    const colTotal = layerTotals[depth]
    let y = PAD.top + (innerH - layerH) / 2
    for (const i of L) {
      const d = groupedDrafts[i]
      const h = nodeHeights[i]
      nodeLayouts[i] = {
        index: i,
        name: d.name,
        displayName: d.displayName,
        kind: d.kind,
        depth: d.depth,
        isOthers: d.isOthers,
        members: d.members,
        value: gValues[i],
        requests: gReqs[i],
        total_tokens: gToks[i],
        share: colTotal > 0 ? gValues[i] / colTotal : 0,
        x: colX(depth),
        y,
        h,
      }
      y += h + gap
    }
  })

  // Clamped filled ribbon geometry
  const bySource = new Map<number, number[]>()
  const byTarget = new Map<number, number[]>()
  aggLinks.forEach((l, idx) => {
    const sArr = bySource.get(l.source)
    if (sArr) sArr.push(idx)
    else bySource.set(l.source, [idx])

    const tArr = byTarget.get(l.target)
    if (tArr) tArr.push(idx)
    else byTarget.set(l.target, [idx])
  })

  const linkWeightOf = (idx: number) =>
    weight === 'requests' ? aggLinks[idx].value : aggLinks[idx].total_tokens

  const sourceIntervals = new Map<number, [number, number]>()
  for (const [s, arr] of bySource) {
    arr.sort((a, b) => {
      const ta = nodeLayouts[aggLinks[a].target]
      const tb = nodeLayouts[aggLinks[b].target]
      return ta.y + ta.h / 2 - (tb.y + tb.h / 2)
    })
    const sp = nodeLayouts[s]
    const allocated = allocateIntervals(sp.y, sp.h, arr, linkWeightOf, scale)
    for (const [idx, interval] of allocated) sourceIntervals.set(idx, interval)
  }

  const targetIntervals = new Map<number, [number, number]>()
  for (const [t, arr] of byTarget) {
    arr.sort((a, b) => {
      const sa = nodeLayouts[aggLinks[a].source]
      const sb = nodeLayouts[aggLinks[b].source]
      return sa.y + sa.h / 2 - (sb.y + sb.h / 2)
    })
    const tp = nodeLayouts[t]
    const allocated = allocateIntervals(tp.y, tp.h, arr, linkWeightOf, scale)
    for (const [idx, interval] of allocated) targetIntervals.set(idx, interval)
  }

  const linkLayouts: SankeyLinkLayout[] = aggLinks.map((l, idx) => {
    const sp = nodeLayouts[l.source]
    const tp = nodeLayouts[l.target]
    const [sy0, sy1] = sourceIntervals.get(idx) ?? [sp.y, sp.y + sp.h]
    const [ty0, ty1] = targetIntervals.get(idx) ?? [tp.y, tp.y + tp.h]
    const x0 = sp.x + NODE_W
    const x1 = tp.x
    const mx = (x0 + x1) / 2
    const path = `M${x0},${sy0} C${mx},${sy0} ${mx},${ty0} ${x1},${ty0} L${x1},${ty1} C${mx},${ty1} ${mx},${sy1} ${x0},${sy1} Z`
    return {
      index: idx,
      source: l.source,
      target: l.target,
      value: l.value,
      total_tokens: l.total_tokens,
      weight: linkWeightOf(idx),
      x0,
      x1,
      sy0,
      sy1,
      ty0,
      ty1,
      path,
      involvesOthers: sp.isOthers || tp.isOthers,
    }
  })

  linkLayouts.sort((a, b) => {
    if (a.involvesOthers !== b.involvesOthers) return a.involvesOthers ? -1 : 1
    return a.source - b.source || a.target - b.target
  })
  linkLayouts.forEach((l, i) => {
    l.index = i
  })

  return {
    width: WIDTH,
    height,
    nodeWidth: NODE_W,
    headerY: HEADER_Y,
    nodes: nodeLayouts,
    links: linkLayouts,
    columns,
    maxLayerTotal,
    hasFoldableColumns,
    totalFoldedCount,
  }
}
