import { useMemo, useState } from 'react'
import { Link } from 'react-router'
import { useQuery } from '@tanstack/react-query'
import Topbar from '../components/Topbar.tsx'
import Empty from '../components/Empty.tsx'
import PageHeader from '../components/PageHeader.tsx'
import { TableSkeleton } from '../components/Skeleton.tsx'
import MiniBars from '../components/MiniBars.tsx'
import StatusPill from '../components/StatusPill.tsx'
import ProviderMark from '../components/ProviderMark.tsx'
import Icon from '../components/Icon.tsx'
import { api, errorMessage } from '../lib/api.ts'
import type { ProviderType, TargetChannel } from '../lib/types.ts'
import './ModelsPage.css'

interface ModelChannelRef {
  name: string
  providerType: ProviderType
  upstream: string | null
}

interface ModelRouterRef {
  name: string
  strategy: string
}

interface ModelRow {
  id: string
  channels: ModelChannelRef[]
  routers: ModelRouterRef[]
}

interface AggregatedUsage {
  requests: number
  total_tokens: number
  percentage: number
}

type ModelStatus = 'active' | 'idle' | 'unrouted'

type CharClassItem =
  | { kind: 'char'; ch: string }
  | { kind: 'range'; from: string; to: string }

type GlobToken =
  | { kind: 'lit'; ch: string }
  | { kind: 'any_char' }
  | { kind: 'any_seq' }
  | { kind: 'class'; negated: boolean; items: CharClassItem[] }

function isGlobPattern(value: string): boolean {
  return /[*?[\]]/.test(value)
}

function parseGlobTokens(pattern: string): GlobToken[] | null {
  const chars = Array.from(pattern.toLowerCase())
  const tokens: GlobToken[] = []
  let i = 0

  while (i < chars.length) {
    const ch = chars[i]
    if (ch === '*') {
      let end = i + 1
      while (end < chars.length && chars[end] === '*') end += 1
      const count = end - i
      if (count >= 2) {
        const leftOk = i === 0 || chars[i - 1] === '/'
        const rightOk = end === chars.length || chars[end] === '/'
        if (count !== 2 || !leftOk || !rightOk) return null
      }
      if (tokens.length === 0 || tokens[tokens.length - 1].kind !== 'any_seq') {
        tokens.push({ kind: 'any_seq' })
      }
      i = end
    } else if (ch === '?') {
      tokens.push({ kind: 'any_char' })
      i += 1
    } else if (ch === '[') {
      let pos = i + 1
      let negated = false
      if (pos < chars.length && chars[pos] === '!') {
        negated = true
        pos += 1
      }
      const items: CharClassItem[] = []
      if (pos < chars.length && chars[pos] === ']') {
        items.push({ kind: 'char', ch: ']' })
        pos += 1
      }
      while (pos < chars.length && chars[pos] !== ']') {
        const cur = chars[pos]
        if (pos + 2 < chars.length && chars[pos + 1] === '-' && chars[pos + 2] !== ']') {
          items.push({ kind: 'range', from: cur, to: chars[pos + 2] })
          pos += 3
        } else {
          items.push({ kind: 'char', ch: cur })
          pos += 1
        }
      }
      if (pos >= chars.length || items.length === 0) return null
      tokens.push({ kind: 'class', negated, items })
      i = pos + 1
    } else {
      tokens.push({ kind: 'lit', ch })
      i += 1
    }
  }

  return tokens
}

function tokenMatchesChar(token: GlobToken, target: string): boolean {
  switch (token.kind) {
    case 'lit':
      return token.ch === target
    case 'any_char':
      return true
    case 'any_seq':
      return true
    case 'class': {
      let hit = false
      for (const item of token.items) {
        if (item.kind === 'char' ? item.ch === target : item.from <= target && target <= item.to) {
          hit = true
          break
        }
      }
      return token.negated ? !hit : hit
    }
  }
}

/**
 * Deterministic, ReDoS-safe glob matcher mirroring Rust `glob::Pattern` (0.3.3)
 * with `case_sensitive: false, require_literal_separator: false`.
 */
function globMatches(pattern: string, value: string): boolean {
  if (pattern.toLowerCase() === value.toLowerCase()) return true
  if (!isGlobPattern(pattern)) return false
  const tokens = parseGlobTokens(pattern)
  if (!tokens) return false

  const chars = Array.from(value.toLowerCase())
  let ti = 0
  let vi = 0
  let starTi = -1
  let starVi = 0

  while (vi < chars.length) {
    if (ti < tokens.length && tokens[ti].kind === 'any_seq') {
      starTi = ti
      starVi = vi
      ti += 1
    } else if (ti < tokens.length && tokenMatchesChar(tokens[ti], chars[vi])) {
      ti += 1
      vi += 1
    } else if (starTi !== -1) {
      ti = starTi + 1
      starVi += 1
      vi = starVi
    } else {
      return false
    }
  }

  while (ti < tokens.length && tokens[ti].kind === 'any_seq') ti += 1
  return ti === tokens.length
}

/** Mirrors backend `order_channels` / `proxy.rs` `active_rule_channels`. */
function activeRuleChannels(channels: TargetChannel[], strategy: string): TargetChannel[] {
  if (strategy === 'priority' || strategy === 'random') {
    return channels
  }
  const positive = channels.filter((c) => c.weight > 0)
  return positive.length > 0 ? positive : channels
}

function getModelStatus(row: ModelRow, requests: number): ModelStatus {
  if (row.routers.length === 0) return 'unrouted'
  return requests > 0 ? 'active' : 'idle'
}

export default function ModelsPage() {
  const [search, setSearch] = useState('')
  const [channelFilter, setChannelFilter] = useState('')
  const [routerFilter, setRouterFilter] = useState('')
  const [statusFilter, setStatusFilter] = useState<'' | ModelStatus>('')

  const {
    data: channelsData,
    isLoading: channelsLoading,
    error: channelsError,
    refetch: refetchChannels,
  } = useQuery({
    queryKey: ['channels'],
    queryFn: api.channels,
    // Keep parsed response verbatim so `__proto__` keys in `model_map` are preserved.
    structuralSharing: false,
  })

  const {
    data: routersData,
    isLoading: routersLoading,
    error: routersError,
    refetch: refetchRouters,
  } = useQuery({
    queryKey: ['routers'],
    queryFn: api.routers,
  })

  const {
    data: analyticsData,
    refetch: refetchAnalytics,
  } = useQuery({
    queryKey: ['analytics', '24h'],
    queryFn: () => api.analytics({ range: '24h' }),
  })

  const isLoading = channelsLoading || routersLoading
  const error = channelsError || routersError

  const usageByLower = useMemo(() => {
    const map = new Map<string, AggregatedUsage>()
    for (const item of analyticsData?.model_router.model_share ?? []) {
      const key = item.name.toLowerCase()
      const existing = map.get(key)
      if (existing) {
        existing.requests += item.requests
        existing.total_tokens += item.total_tokens
        existing.percentage += item.percentage
      } else {
        map.set(key, {
          requests: item.requests,
          total_tokens: item.total_tokens,
          percentage: item.percentage,
        })
      }
    }
    return map
  }, [analyticsData])

  const baseCatalog = useMemo(() => {
    const channels = channelsData?.data ?? []
    const routers = routersData?.data ?? []
    // Keyed case-insensitively so `GPT-4o` and `gpt-4o` merge into one canonical
    // row instead of double-counting analytics and traffic percentages.
    const rowMap = new Map<string, ModelRow>()
    const channelByName = new Map(channels.map((ch) => [ch.name, ch]))
    const hasExplicitModels = new Set<string>()
    const trimmedMaps = new Map<string, Map<string, string>>()

    for (const ch of channels) {
      const mapByKey = new Map<string, string>()
      for (const [rawId, rawUp] of Object.entries(ch.model_map ?? {})) {
        const trimmedId = rawId.trim()
        if (trimmedId && !mapByKey.has(trimmedId)) {
          mapByKey.set(trimmedId, rawUp.trim())
        }
      }
      trimmedMaps.set(ch.name, mapByKey)
    }

    const upsertChannelModel = (
      modelId: string,
      chName: string,
      providerType: ProviderType,
      upstream: string | null,
    ) => {
      const trimmed = modelId.trim()
      if (!trimmed || isGlobPattern(trimmed)) return
      const key = trimmed.toLowerCase()
      let row = rowMap.get(key)
      if (!row) {
        row = { id: trimmed, channels: [], routers: [] }
        rowMap.set(key, row)
      }
      if (!row.channels.some((c) => c.name === chName)) {
        row.channels.push({ name: chName, providerType, upstream })
      }
    }

    // 1. Collect concrete models and mappings declared on each channel.
    for (const ch of channels) {
      const mapByKey = trimmedMaps.get(ch.name)!
      const seenOnChannel = new Set<string>()

      for (const rawModel of ch.models ?? []) {
        const id = rawModel.trim()
        if (!id || isGlobPattern(id)) continue
        hasExplicitModels.add(ch.name)
        if (seenOnChannel.has(id.toLowerCase())) continue
        seenOnChannel.add(id.toLowerCase())
        const rawUp = mapByKey.get(id) ?? ''
        const upstream = rawUp && rawUp !== id ? rawUp : null
        upsertChannelModel(id, ch.name, ch.provider_type, upstream)
      }

      for (const [id, rawUp] of mapByKey.entries()) {
        if (!id || isGlobPattern(id) || seenOnChannel.has(id.toLowerCase())) continue
        seenOnChannel.add(id.toLowerCase())
        const upstream = rawUp && rawUp !== id ? rawUp : null
        upsertChannelModel(id, ch.name, ch.provider_type, upstream)
      }
    }

    // 2. Legacy channel fallback: if a channel has no explicit `models` list,
    //    surface literal non-glob model IDs from the first matching rule in each router.
    for (const router of routers) {
      router.rules.forEach((rule, ruleIdx) => {
        const active = activeRuleChannels(rule.channels, rule.strategy)
        const literalModels = rule.match.models
          .map((m) => m.trim())
          .filter((m) => m && !isGlobPattern(m))
        if (literalModels.length === 0) return

        for (const modelId of literalModels) {
          const firstIdx = router.rules.findIndex((r) =>
            r.match.models.some((pattern) => globMatches(pattern, modelId)),
          )
          if (firstIdx !== ruleIdx) continue
          for (const target of active) {
            const ch = channelByName.get(target.name)
            if (!ch || hasExplicitModels.has(ch.name)) continue
            const mapByKey = trimmedMaps.get(ch.name)!
            const rawUp = mapByKey.get(modelId) ?? ''
            const upstream = rawUp && rawUp !== modelId ? rawUp : null
            upsertChannelModel(modelId, ch.name, ch.provider_type, upstream)
          }
        }
      })
    }

    // 3. Resolve matching routers for each concrete model using first-match semantics.
    for (const row of rowMap.values()) {
      const modelChannelNames = new Set(row.channels.map((c) => c.name))
      for (const router of routers) {
        let matchedTargets: TargetChannel[] | null = null
        let strategy = router.strategy ?? 'round_robin'

        if (router.rules.length > 0) {
          const rule = router.rules.find((r) =>
            r.match.models.some((pattern) => globMatches(pattern, row.id)),
          )
          if (rule) {
            strategy = rule.strategy
            matchedTargets = activeRuleChannels(rule.channels, rule.strategy)
          }
        } else if ((router.channels ?? []).length > 0) {
          matchedTargets = activeRuleChannels(router.channels ?? [], strategy)
        }

        if (
          matchedTargets &&
          matchedTargets.some((t) => modelChannelNames.has(t.name)) &&
          !row.routers.some((r) => r.name === router.name)
        ) {
          row.routers.push({ name: router.name, strategy })
        }
      }
      row.channels.sort((a, b) => a.name.localeCompare(b.name))
      row.routers.sort((a, b) => a.name.localeCompare(b.name))
    }

    const rows = [...rowMap.values()]
    const chNames = [...new Set(rows.flatMap((r) => r.channels.map((c) => c.name)))].sort((a, b) =>
      a.localeCompare(b),
    )
    const rNames = [...new Set(rows.flatMap((r) => r.routers.map((rt) => rt.name)))].sort((a, b) =>
      a.localeCompare(b),
    )
    const lowerSet = new Set(rows.map((r) => r.id.toLowerCase()))

    return {
      rows,
      channelNames: chNames,
      routerNames: rNames,
      configuredLower: lowerSet,
    }
  }, [channelsData, routersData])

  const modelRows = useMemo(() => {
    return [...baseCatalog.rows].sort((a, b) => {
      const reqA = usageByLower.get(a.id.toLowerCase())?.requests ?? 0
      const reqB = usageByLower.get(b.id.toLowerCase())?.requests ?? 0
      if (reqA !== reqB) return reqB - reqA
      const routedA = a.routers.length > 0 ? 1 : 0
      const routedB = b.routers.length > 0 ? 1 : 0
      if (routedA !== routedB) return routedB - routedA
      return a.id.localeCompare(b.id)
    })
  }, [baseCatalog.rows, usageByLower])

  const { channelNames, routerNames, configuredLower } = baseCatalog

  const activeCount = modelRows.filter(
    (r) => getModelStatus(r, usageByLower.get(r.id.toLowerCase())?.requests ?? 0) === 'active',
  ).length
  const unroutedCount = modelRows.filter((r) => r.routers.length === 0).length

  // Guard against stale filter values after refetch removes a channel/router/unrouted option.
  const effectiveChannelFilter = channelNames.includes(channelFilter) ? channelFilter : ''
  const effectiveRouterFilter =
    (routerFilter === 'unrouted' && unroutedCount > 0) ||
    (routerFilter.startsWith('router:') && routerNames.includes(routerFilter.slice(7)))
      ? routerFilter
      : ''

  const filteredRows = useMemo(() => {
    const q = search.trim().toLowerCase()
    return modelRows.filter((row) => {
      if (effectiveChannelFilter && !row.channels.some((c) => c.name === effectiveChannelFilter)) {
        return false
      }
      if (effectiveRouterFilter === 'unrouted') {
        if (row.routers.length > 0) return false
      } else if (effectiveRouterFilter.startsWith('router:')) {
        const targetRouter = effectiveRouterFilter.slice(7)
        if (!row.routers.some((rt) => rt.name === targetRouter)) return false
      }
      const reqs = usageByLower.get(row.id.toLowerCase())?.requests ?? 0
      if (statusFilter && getModelStatus(row, reqs) !== statusFilter) return false
      if (q) {
        const hit =
          row.id.toLowerCase().includes(q) ||
          row.channels.some(
            (c) =>
              c.name.toLowerCase().includes(q) ||
              (c.upstream?.toLowerCase().includes(q) ?? false),
          ) ||
          row.routers.some((rt) => rt.name.toLowerCase().includes(q))
        if (!hit) return false
      }
      return true
    })
  }, [modelRows, search, effectiveChannelFilter, effectiveRouterFilter, statusFilter, usageByLower])

  const hasFilters = Boolean(
    search.trim() || effectiveChannelFilter || effectiveRouterFilter || statusFilter,
  )

  const modelShare = analyticsData?.model_router.model_share ?? []
  const unconfiguredTraffic = modelShare.filter((m) => !configuredLower.has(m.name.toLowerCase()))
  const maxReq = Math.max(...modelShare.map((m) => m.requests), 1)

  const sparkData = (id: string) => {
    const pts = analyticsData?.trend.points ?? []
    const share = usageByLower.get(id.toLowerCase())?.percentage ?? 0
    return pts.map((p) => (p.requests * share) / 100)
  }

  const handleRefresh = () => {
    void refetchChannels()
    void refetchRouters()
    void refetchAnalytics()
  }

  return (
    <>
      <Topbar
        breadcrumbs={[{ label: 'Configure' }, { label: 'Models' }]}
        actions={
          <button type="button" className="btn btn-sm" onClick={handleRefresh}>
            <Icon name="refresh" size={13} /> Refresh
          </button>
        }
      />
      <div className="page-pad models-page">
        <PageHeader
          title="Models"
          subtitle="Concrete models configured on channels, their upstream mappings, routing, and 24h usage."
          actions={
            !isLoading && !error && modelRows.length > 0 ? (
              <div className="models-summary" aria-label="Models summary">
                <span><strong>{modelRows.length}</strong> models</span>
                <span><strong>{activeCount}</strong> active</span>
                <span><strong>{channelNames.length}</strong> channels</span>
                {unroutedCount > 0 && (
                  <span className="models-summary-warn">
                    <strong>{unroutedCount}</strong> unrouted
                  </span>
                )}
              </div>
            ) : undefined
          }
        />

        {isLoading && <TableSkeleton rows={6} />}

        {error && (
          <div
            role="alert"
            style={{
              padding: '12px 16px',
              background: 'var(--err-soft)',
              color: 'var(--err)',
              borderRadius: 'var(--r-md)',
              fontSize: 13,
            }}
          >
            Failed to load model data. {errorMessage(error)}
          </div>
        )}

        {!isLoading && !error && modelRows.length === 0 && (
          <Empty
            icon="cube"
            title="No models configured"
            sub="Configure concrete model IDs on your channels to see them listed here."
            action={
              <Link className="btn btn-primary btn-sm" to="/channels">
                <Icon name="plug" size={13} /> Go to Channels
              </Link>
            }
          />
        )}

        {!isLoading && !error && modelRows.length > 0 && (
          <>
            <div className="models-filters">
              <div className="models-search">
                <span className="models-search-icon" aria-hidden>
                  <Icon name="search" size={13} />
                </span>
                <input
                  className="input"
                  value={search}
                  onChange={(e) => setSearch(e.target.value)}
                  placeholder="Filter by model, upstream, channel, or router…"
                  aria-label="Filter models"
                />
              </div>
              <select
                className="select"
                value={effectiveChannelFilter}
                onChange={(e) => setChannelFilter(e.target.value)}
                aria-label="Filter by channel"
              >
                <option value="">All channels</option>
                {channelNames.map((name) => (
                  <option key={name} value={name}>{name}</option>
                ))}
              </select>
              <select
                className="select"
                value={effectiveRouterFilter}
                onChange={(e) => setRouterFilter(e.target.value)}
                aria-label="Filter by router"
              >
                <option value="">All routers</option>
                {routerNames.map((name) => (
                  <option key={name} value={`router:${name}`}>{name}</option>
                ))}
                {unroutedCount > 0 && <option value="unrouted">Unrouted</option>}
              </select>
              <select
                className="select"
                value={statusFilter}
                onChange={(e) => setStatusFilter(e.target.value as '' | ModelStatus)}
                aria-label="Filter by status"
              >
                <option value="">All statuses</option>
                <option value="active">Active</option>
                <option value="idle">Idle</option>
                <option value="unrouted">Unrouted</option>
              </select>
              {hasFilters && (
                <>
                  <button
                    type="button"
                    className="btn btn-ghost btn-sm"
                    onClick={() => {
                      setSearch('')
                      setChannelFilter('')
                      setRouterFilter('')
                      setStatusFilter('')
                    }}
                  >
                    Clear
                  </button>
                  <span className="models-filter-count">
                    {filteredRows.length} of {modelRows.length}
                  </span>
                </>
              )}
            </div>

            <div className="card" style={{ overflow: 'hidden' }}>
              {filteredRows.length === 0 ? (
                <div className="models-empty-filter">
                  No models match the current filters.
                </div>
              ) : (
                <div className="models-table-scroll" role="region" aria-label="Models" tabIndex={0}>
                  <table className="table models-table">
                    <colgroup>
                      <col className="models-col-model" />
                      <col className="models-col-channels" />
                      <col className="models-col-routers" />
                      <col className="models-col-req" />
                      <col className="models-col-trend" />
                      <col className="models-col-status" />
                    </colgroup>
                    <thead>
                      <tr>
                        <th scope="col">Model</th>
                        <th scope="col">Channels</th>
                        <th scope="col">Routers</th>
                        <th scope="col" style={{ textAlign: 'right' }}>Req (24h)</th>
                        <th scope="col">Trend</th>
                        <th scope="col">Status</th>
                      </tr>
                    </thead>
                    <tbody>
                      {filteredRows.map((row) => {
                        const usage = usageByLower.get(row.id.toLowerCase())
                        const reqs = usage?.requests ?? 0
                        const pct = usage?.percentage ?? 0
                        const tokens = usage?.total_tokens ?? 0
                        const sd = sparkData(row.id)
                        const status = getModelStatus(row, reqs)

                        const mappedChannels = row.channels.filter((c) => c.upstream)
                        const uniqueUpstreams = [...new Set(mappedChannels.map((c) => c.upstream!))]
                        const mappingTooltip = mappedChannels
                          .map((c) => `${c.name}: ${row.id} → ${c.upstream}`)
                          .join('\n')

                        const visibleChannels = row.channels.slice(0, 3)
                        const hiddenChannels = row.channels.length - visibleChannels.length
                        const allChannelsTitle = row.channels
                          .map((c) => (c.upstream ? `${c.name} (${c.providerType}) → ${c.upstream}` : `${c.name} (${c.providerType})`))
                          .join('\n')

                        const visibleRouters = row.routers.slice(0, 3)
                        const hiddenRouters = row.routers.length - visibleRouters.length
                        const allRoutersTitle = row.routers
                          .map((rt) => `${rt.name} · ${rt.strategy.replace(/_/g, '-')}`)
                          .join('\n')

                        return (
                          <tr key={row.id} className="row-hover">
                            <td>
                              <div className="model-cell-primary" title={row.id}>
                                {row.id}
                              </div>
                              {uniqueUpstreams.length > 0 && (
                                <div className="model-cell-mapping" title={mappingTooltip}>
                                  {uniqueUpstreams.length === 1
                                    ? `→ ${uniqueUpstreams[0]}`
                                    : `→ ${uniqueUpstreams[0]} (+${uniqueUpstreams.length - 1})`}
                                </div>
                              )}
                            </td>
                            <td>
                              <div className="models-badge-list" title={allChannelsTitle}>
                                {visibleChannels.map((ch) => (
                                  <span key={ch.name} className="models-channel-badge">
                                    <ProviderMark kind={ch.providerType} size={14} />
                                    <span className="models-channel-badge-name">{ch.name}</span>
                                  </span>
                                ))}
                                {hiddenChannels > 0 && (
                                  <span className="models-overflow-badge">+{hiddenChannels}</span>
                                )}
                              </div>
                            </td>
                            <td>
                              {row.routers.length === 0 ? (
                                <span
                                  className="models-unrouted-badge"
                                  title="No router rule currently routes this model to its configured channels"
                                >
                                  <Icon name="alert" size={11} /> Unrouted
                                </span>
                              ) : (
                                <div className="models-badge-list" title={allRoutersTitle}>
                                  {visibleRouters.map((rt) => (
                                    <span
                                      key={rt.name}
                                      className="models-router-badge"
                                      title={`${rt.name} · ${rt.strategy.replace(/_/g, '-')}`}
                                    >
                                      {rt.name}
                                    </span>
                                  ))}
                                  {hiddenRouters > 0 && (
                                    <span className="models-overflow-badge">+{hiddenRouters}</span>
                                  )}
                                </div>
                              )}
                            </td>
                            <td style={{ textAlign: 'right', fontFamily: 'var(--font-mono)', fontSize: 12 }}>
                              {reqs > 0 ? (
                                <span title={`${pct.toFixed(1)}% of traffic · ${tokens.toLocaleString()} tokens`}>
                                  {reqs.toLocaleString()}
                                </span>
                              ) : (
                                <span className="muted">—</span>
                              )}
                            </td>
                            <td>
                              {sd.some((v) => v > 0)
                                ? <MiniBars values={sd} width={84} height={22} />
                                : <span className="muted" style={{ fontSize: 12 }}>—</span>}
                            </td>
                            <td>
                              <StatusPill
                                status={status === 'active' ? 'ok' : status === 'unrouted' ? 'warn' : 'info'}
                                label={status === 'active' ? 'Active' : status === 'unrouted' ? 'Unrouted' : 'Idle'}
                              />
                            </td>
                          </tr>
                        )
                      })}
                    </tbody>
                  </table>
                </div>
              )}
            </div>
          </>
        )}

        {!isLoading && !error && unconfiguredTraffic.length > 0 && (
          <div style={{ marginTop: 16 }}>
            <div className="section-title">Models seen in traffic (not configured on any channel)</div>
            <div className="card" style={{ padding: '12px 20px' }}>
              <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
                {unconfiguredTraffic.map((m) => (
                  <div key={m.name} style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
                    <span className="badge mono" style={{ fontSize: 11 }}>{m.name}</span>
                    <div style={{ width: 40, height: 3, background: 'var(--surface-2)', borderRadius: 2, overflow: 'hidden' }}>
                      <div style={{ width: `${(m.requests / maxReq) * 100}%`, height: '100%', background: 'var(--muted-2)', borderRadius: 2 }} />
                    </div>
                    <span style={{ fontSize: 11, color: 'var(--muted)' }}>{m.requests.toLocaleString()}</span>
                  </div>
                ))}
              </div>
            </div>
          </div>
        )}
      </div>
    </>
  )
}
