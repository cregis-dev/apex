import { useState, useCallback, useMemo } from 'react'
import { useQuery } from '@tanstack/react-query'
import { useSearchParams } from 'react-router'
import Topbar from '../components/Topbar.tsx'
import Icon from '../components/Icon.tsx'
import Empty from '../components/Empty.tsx'
import PageHeader from '../components/PageHeader.tsx'
import { TableSkeleton } from '../components/Skeleton.tsx'
import RequestDetailDrawer from '../components/RequestDetailDrawer.tsx'
import FiltersBar, {
  DEFAULT_FILTERS,
  RangePicker,
  filterValuesToParams,
  type FilterValues,
} from '../components/FiltersBar.tsx'
import { api } from '../lib/api.ts'
import type { UsageRecord, RecordsParams, TimeRange } from '../lib/types.ts'

const PAGE_SIZE = 50
const EXPORT_PAGE_SIZE = 200
const EXPORT_HARD_CAP = 50_000

const STATUS_COLOR: Record<string, string> = {
  success: 'var(--ok)',
  error: 'var(--err)',
  fallback_error: 'var(--err)',
  fallback_success: 'var(--warn)',
}

function statusColor(s: string): string {
  return STATUS_COLOR[s] ?? 'var(--muted)'
}

function fmtMs(ms: number | null): string {
  if (ms == null) return '—'
  return ms >= 1000 ? `${(ms / 1000).toFixed(2)}s` : `${Math.round(ms)}ms`
}

function fmt(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`
  return String(n)
}

function fmtTs(ts: string): string {
  try {
    return new Date(ts.replace(' ', 'T')).toLocaleString()
  } catch {
    return ts
  }
}

function csvEscape(value: string | number | null | undefined): string {
  let v = value == null ? '' : String(value)
  // Neutralize spreadsheet formula injection (Excel / Google Sheets).
  if (/^[=+\-@\t\r]/.test(v)) v = `'${v}`
  if (/[",\r\n]/.test(v)) return `"${v.replace(/"/g, '""')}"`
  return v
}

function buildCsv(rows: UsageRecord[]): string {
  const header = [
    'id', 'timestamp', 'request_id', 'team_id', 'router', 'matched_rule',
    'final_channel', 'channel', 'model', 'upstream_model', 'protocol', 'endpoint',
    'is_stream', 'attempt_count', 'input_tokens', 'output_tokens',
    'cache_read_tokens', 'cache_write_tokens', 'latency_ms', 'ttft_ms',
    'total_latency_ms', 'status', 'status_code', 'fallback_triggered',
    'error_message', 'provider_trace_id', 'provider_error_body',
    'client', 'user_agent', 'session_key',
  ]
  const out = [header.join(',')]
  for (const r of rows) {
    out.push([
      r.id, r.timestamp, r.request_id ?? '', r.team_id, r.router,
      r.matched_rule ?? '', r.final_channel, r.channel, r.model,
      r.upstream_model ?? '', r.protocol ?? '', r.endpoint ?? '',
      r.is_stream ? 'true' : 'false', r.attempt_count ?? 1,
      r.input_tokens, r.output_tokens, r.cache_read_tokens ?? 0, r.cache_write_tokens ?? 0,
      r.latency_ms ?? '', r.ttft_ms ?? '', r.total_latency_ms ?? '',
      r.status, r.status_code ?? '', r.fallback_triggered ? 'true' : 'false',
      r.error_message ?? '', r.provider_trace_id ?? '', r.provider_error_body ?? '',
      r.client ?? '', r.user_agent ?? '', r.session_key ?? '',
    ].map(csvEscape).join(','))
  }
  return out.join('\n')
}

function decodeTpsOf(r: UsageRecord): number | null {
  if (!r.is_stream || r.output_tokens < 2 || r.ttft_ms == null || r.total_latency_ms == null) return null
  const dec = r.total_latency_ms - r.ttft_ms
  return dec >= 20 ? r.output_tokens / (dec / 1000) : null
}

function filtersFromSearchParams(sp: URLSearchParams): FilterValues {
  const rawRange = sp.get('range')
  const range: TimeRange = rawRange === '1h' || rawRange === '24h' || rawRange === '7d' || rawRange === '30d' ? rawRange : DEFAULT_FILTERS.range
  return {
    range,
    group: sp.get('group') ?? '',
    team_id: sp.get('team_id') ?? '',
    router: sp.get('router') ?? '',
    channel: sp.get('channel') ?? '',
    model: sp.get('model') ?? '',
    client: sp.get('client') ?? '',
    status: sp.get('status') ?? '',
  }
}

export default function RecordsPage() {
  const [searchParams, setSearchParams] = useSearchParams()
  const filters = useMemo(() => filtersFromSearchParams(searchParams), [searchParams])
  const sessionKey = searchParams.get('session_key') ?? ''
  const [offset, setOffset] = useState(0)
  const [search, setSearch] = useState('')
  const [selected, setSelected] = useState<UsageRecord | null>(null)
  const [exporting, setExporting] = useState(false)

  const writeSearchParams = useCallback((nextFilters: FilterValues, nextSessionKey: string) => {
    const next = new URLSearchParams()
    if (nextFilters.range !== '24h') next.set('range', nextFilters.range)
    if (nextFilters.group) next.set('group', nextFilters.group)
    if (nextFilters.team_id) next.set('team_id', nextFilters.team_id)
    if (nextFilters.router) next.set('router', nextFilters.router)
    if (nextFilters.channel) next.set('channel', nextFilters.channel)
    if (nextFilters.model) next.set('model', nextFilters.model)
    if (nextFilters.client) next.set('client', nextFilters.client)
    if (nextFilters.status) next.set('status', nextFilters.status)
    if (nextSessionKey) next.set('session_key', nextSessionKey)
    setSearchParams(next, { replace: true })
  }, [setSearchParams])

  const setSessionKey = useCallback((nextSessionKey: string) => {
    writeSearchParams(filters, nextSessionKey)
  }, [filters, writeSearchParams])

  const baseParams = useMemo(
    () => ({
      ...(filterValuesToParams(filters) as RecordsParams),
      ...(sessionKey ? { session_key: sessionKey } : {}),
    }),
    [filters, sessionKey]
  )
  const queryParams: RecordsParams = { ...baseParams, limit: PAGE_SIZE, offset }

  const { data, isLoading, error, isFetching, refetch } = useQuery({
    queryKey: ['records', queryParams],
    queryFn: () => api.records(queryParams),
  })

  // Fetch filter_options from analytics so the filters bar has values to show
  const { data: analytics } = useQuery({
    queryKey: ['analytics-filter-options', filters.range],
    queryFn: () => api.analytics({ range: filters.range }),
    staleTime: 60_000,
  })

  // Each user (wire `team_id`) carries an optional team (wire `group`); records
  // only store team_id, so resolve the team client-side to show it alongside the
  // user. Only users with a non-empty team are mapped; others render no team.
  const { data: teamsData } = useQuery({
    queryKey: ['teams-groups'],
    queryFn: () => api.teams(),
    staleTime: 60_000,
  })

  const groupByTeam = useMemo(() => {
    const m = new Map<string, string>()
    for (const t of teamsData?.data ?? []) {
      const g = t.group?.trim()
      if (g) m.set(t.id, g)
    }
    return m
  }, [teamsData])

  const allRecords = data?.data ?? []
  const total = data?.total ?? 0

  const records = useMemo(() => {
    const q = search.trim().toLowerCase()
    if (!q) return allRecords
    return allRecords.filter((r) => {
      const id = r.request_id?.toLowerCase() ?? ''
      const traceId = r.provider_trace_id?.toLowerCase() ?? ''
      return id.includes(q) || traceId.includes(q) || String(r.id).includes(q)
    })
  }, [allRecords, search])

  const pages = Math.ceil(total / PAGE_SIZE)
  const page = Math.floor(offset / PAGE_SIZE)

  const updateFilters = useCallback((next: FilterValues) => {
    writeSearchParams(next, sessionKey)
    setOffset(0)
  }, [sessionKey, writeSearchParams])

  const handleRefresh = useCallback(() => {
    void refetch()
  }, [refetch])

  const handleExport = useCallback(async () => {
    setExporting(true)
    try {
      const collected: UsageRecord[] = []
      let nextOffset = 0
      // Guard total to avoid runaway exports
      const target = Math.min(total || allRecords.length, EXPORT_HARD_CAP)
      while (nextOffset < target) {
        const batch = await api.records({
          ...baseParams,
          limit: EXPORT_PAGE_SIZE,
          offset: nextOffset,
        })
        if (batch.data.length === 0) break
        collected.push(...batch.data)
        nextOffset += batch.data.length
        if (batch.data.length < EXPORT_PAGE_SIZE) break
      }
      const blob = new Blob([buildCsv(collected)], { type: 'text/csv;charset=utf-8' })
      const a = document.createElement('a')
      a.href = URL.createObjectURL(blob)
      a.download = `apex-records-${filters.range}-${new Date().toISOString().replace(/[:.]/g, '-')}.csv`
      document.body.appendChild(a)
      a.click()
      a.remove()
      URL.revokeObjectURL(a.href)
    } finally {
      setExporting(false)
    }
  }, [allRecords.length, baseParams, filters.range, total])

  const actions = (
    <div style={{ display: 'flex', gap: 8, alignItems: 'center' }}>
      <button
        className="btn btn-sm"
        onClick={handleRefresh}
        disabled={isFetching}
        title="Refresh"
      >
        {isFetching
          ? <span className="spinner" style={{ width: 12, height: 12 }} />
          : <Icon name="refresh" size={13} />}
        Refresh
      </button>
      <button
        className="btn btn-sm"
        onClick={handleExport}
        disabled={exporting || total === 0}
        title="Export filtered records to CSV"
      >
        {exporting
          ? <span className="spinner" style={{ width: 12, height: 12 }} />
          : <Icon name="download" size={13} />}
        CSV
      </button>
    </div>
  )

  return (
    <>
      <Topbar breadcrumbs={[{ label: 'Operate' }, { label: 'Records' }]} actions={actions} />
      <div className="page-pad">
        <PageHeader
          title="Records"
          subtitle="Searchable history of every request through the gateway."
          actions={
            <RangePicker
              value={filters.range}
              onChange={(range) => updateFilters({ ...filters, range })}
            />
          }
        />

        <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap', marginBottom: 12 }}>
          <div style={{ position: 'relative', width: 240, maxWidth: '100%', display: 'flex', alignItems: 'center' }}>
            <Icon name="search" size={13} style={{ position: 'absolute', left: 10, color: 'var(--muted)', pointerEvents: 'none' }} />
            <input
              className="input"
              placeholder="Search request id or trace id"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              style={{ width: '100%', height: 30, fontSize: 12.5, paddingLeft: 30 }}
            />
          </div>
          <FiltersBar
            values={filters}
            options={analytics?.filter_options}
            onChange={updateFilters}
            showStatus
            showRange={false}
          />
          {sessionKey && (
            <button
              type="button"
              className="badge badge-brand"
              style={{ height: 24, cursor: 'pointer', fontFamily: 'var(--font-mono)' }}
              onClick={() => { setSessionKey(''); setOffset(0) }}
              title={`Clear session filter (${sessionKey})`}
            >
              session: {sessionKey.slice(0, 8)}… ×
            </button>
          )}
        </div>

        {isLoading && <TableSkeleton rows={8} />}

        {error && (
          <div style={{ padding: '12px 16px', background: 'var(--err-soft)', color: 'var(--err)', borderRadius: 'var(--r-md)', fontSize: 13 }}>
            Failed to load records.
          </div>
        )}

        {!isLoading && !error && (
          <div className="card">
            {allRecords.length === 0 ? (
              <Empty icon="list" title="No records match these filters" sub="Adjust the filters above or widen the time range." />
            ) : (
              <>
                <div style={{ padding: '10px 16px', borderBottom: '1px solid var(--border)', fontSize: 12, color: 'var(--muted)', display: 'flex', justifyContent: 'space-between' }}>
                  <span>
                    {total.toLocaleString()} records · page {page + 1} of {Math.max(1, pages)}
                  </span>
                  {search.trim() && (
                    <span>showing {records.length} matching this page</span>
                  )}
                </div>
                <div style={{ overflowX: 'auto' }}>
                <table className="table">
                  <thead>
                    <tr>
                      <th>Time</th>
                      <th>Request ID</th>
                      <th>User</th>
                      <th>Client</th>
                      <th>Model</th>
                      <th>Channel</th>
                      <th>Status</th>
                      <th style={{ textAlign: 'right' }}>TTFT / Total</th>
                      <th style={{ textAlign: 'right' }}>TPS</th>
                      <th style={{ textAlign: 'right' }}>Tokens · Cache</th>
                    </tr>
                  </thead>
                  <tbody>
                    {records.map((r) => {
                      const group = groupByTeam.get(r.team_id)
                      const cr = r.cache_read_tokens ?? 0
                      const cw = r.cache_write_tokens ?? 0
                      const totalTok = r.input_tokens + r.output_tokens + cr + cw
                      const denom = r.input_tokens + cr
                      const hitPct = denom > 0 ? (cr / denom) * 100 : 0
                      const tps = decodeTpsOf(r)
                      return (
                      <tr
                        key={r.id}
                        className="row-hover"
                        onClick={() => setSelected(r)}
                        style={{ cursor: 'pointer', background: selected?.id === r.id ? 'var(--brand-soft)' : undefined }}
                      >
                        <td style={{ fontFamily: 'var(--font-mono)', fontSize: 11, color: 'var(--muted)', whiteSpace: 'nowrap' }}>
                          {fmtTs(r.timestamp)}
                        </td>
                        <td style={{ fontFamily: 'var(--font-mono)', fontSize: 11, color: 'var(--muted)', maxWidth: 112, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }} title={r.request_id ?? ''}>
                          {r.request_id ?? '—'}
                        </td>
                        <td style={{ fontSize: 13, whiteSpace: 'nowrap' }}>
                          {r.team_id}
                          {group && (
                            <div style={{ fontSize: 11, color: 'var(--muted)' }}>{group}</div>
                          )}
                        </td>
                        <td style={{ fontSize: 12, color: r.client ? 'var(--ink-2)' : 'var(--muted-2)', whiteSpace: 'nowrap', maxWidth: 150, overflow: 'hidden', textOverflow: 'ellipsis' }} title={r.client ?? ''}>
                          {r.client ?? '—'}
                        </td>
                        <td style={{ fontFamily: 'var(--font-mono)', fontSize: 12, whiteSpace: 'nowrap', maxWidth: 150, overflow: 'hidden', textOverflow: 'ellipsis' }} title={r.model}>
                          {r.model}
                        </td>
                        <td style={{ fontSize: 12, color: 'var(--muted)', whiteSpace: 'nowrap', maxWidth: 150, overflow: 'hidden', textOverflow: 'ellipsis' }} title={r.channel}>
                          {r.channel}
                        </td>
                        <td>
                          <span style={{ fontFamily: 'var(--font-mono)', fontSize: 12, color: statusColor(r.status) }}>
                            {r.status_code ?? r.status}
                          </span>
                        </td>
                        <td style={{ textAlign: 'right', fontFamily: 'var(--font-mono)', fontSize: 12, whiteSpace: 'nowrap', color: (r.total_latency_ms ?? r.latency_ms ?? 0) > 1000 ? 'var(--warn)' : undefined }}>
                          {r.ttft_ms != null ? `${fmtMs(r.ttft_ms)} / ${fmtMs(r.total_latency_ms ?? r.latency_ms)}` : fmtMs(r.latency_ms)}
                        </td>
                        <td style={{ textAlign: 'right', fontFamily: 'var(--font-mono)', fontSize: 12, whiteSpace: 'nowrap', color: 'var(--muted)' }}>
                          {tps != null ? `${tps.toFixed(1)} t/s` : '—'}
                        </td>
                        <td style={{ textAlign: 'right', fontFamily: 'var(--font-mono)', fontSize: 12, whiteSpace: 'nowrap' }}>
                          <div>{fmt(totalTok)}</div>
                          {hitPct > 0 && (
                            <div style={{ fontSize: 11, color: hitPct >= 50 ? 'var(--ok)' : 'var(--muted)' }}>{hitPct.toFixed(0)}% cache</div>
                          )}
                        </td>
                      </tr>
                      )
                    })}
                  </tbody>
                </table>
                </div>

                {pages > 1 && (
                  <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'flex-end', gap: 8, padding: '12px 16px', borderTop: '1px solid var(--border)' }}>
                    <button className="btn btn-sm" disabled={offset === 0} onClick={() => setOffset(Math.max(0, offset - PAGE_SIZE))}>
                      <Icon name="chevron-left" size={13} /> Prev
                    </button>
                    <span style={{ fontSize: 12, color: 'var(--muted)' }}>{page + 1} / {pages}</span>
                    <button className="btn btn-sm" disabled={offset + PAGE_SIZE >= total} onClick={() => setOffset(offset + PAGE_SIZE)}>
                      Next <Icon name="chevron-right" size={13} />
                    </button>
                  </div>
                )}
              </>
            )}
          </div>
        )}
      </div>

      <RequestDetailDrawer
        record={selected}
        group={selected ? groupByTeam.get(selected.team_id) : undefined}
        onClose={() => setSelected(null)}
        onFilterSession={(sk) => { setSessionKey(sk); setOffset(0) }}
      />
    </>
  )
}
