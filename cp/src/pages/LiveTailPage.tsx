import { useEffect, useRef, useState, useCallback, useMemo } from 'react'
import { useQuery } from '@tanstack/react-query'
import Topbar from '../components/Topbar.tsx'
import Icon from '../components/Icon.tsx'
import PageHeader from '../components/PageHeader.tsx'
import RequestDetailDrawer from '../components/RequestDetailDrawer.tsx'
import { api } from '../lib/api.ts'
import { useTheme } from '../lib/theme.tsx'
import type { UsageRecord } from '../lib/types.ts'

const MAX_ROWS = 200
const POLL_MS = 2000

const STATUS_COLOR: Record<string, string> = {
  success: 'var(--ok)',
  error: 'var(--err)',
  fallback_error: 'var(--err)',
  fallback_success: 'var(--warn)',
}
function statusColor(s: string) { return STATUS_COLOR[s] ?? 'var(--muted)' }
function fmtMs(ms: number | null) { return ms == null ? '—' : ms >= 1000 ? `${(ms / 1000).toFixed(2)}s` : `${Math.round(ms)}ms` }
function fmt(n: number) {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`
  return String(n)
}
function fmtTs(ts: string) {
  try { const d = new Date(ts.replace(' ', 'T')); return `${String(d.getHours()).padStart(2,'0')}:${String(d.getMinutes()).padStart(2,'0')}:${String(d.getSeconds()).padStart(2,'0')}.${String(d.getMilliseconds()).padStart(3,'0')}` }
  catch { return ts }
}

/**
 * Stable hue for a session key, so turns of the same conversation share a color
 * and interleaved conversations are groupable at a glance. Hue only — chroma and
 * lightness stay fixed so every chip sits at the same weight as the token palette.
 */
function sessionHue(key: string) {
  let h = 0
  for (let i = 0; i < key.length; i++) h = (h * 31 + key.charCodeAt(i)) % 360
  return h
}

function SessionChip({ sessionKey }: { sessionKey: string | null }) {
  const { theme } = useTheme()
  if (!sessionKey) return <span style={{ color: 'var(--muted-2)' }}>—</span>
  const hue = sessionHue(sessionKey)
  const isDark = theme === 'dark'
  return (
    <span
      title={`Session ${sessionKey}`}
      style={{
        fontFamily: 'var(--font-mono)', fontSize: 11,
        padding: '1px 6px', borderRadius: 999,
        color: isDark ? `oklch(0.78 0.11 ${hue})` : `oklch(0.45 0.11 ${hue})`,
        background: isDark ? `oklch(0.26 0.045 ${hue})` : `oklch(0.95 0.035 ${hue})`,
      }}
    >
      {sessionKey.slice(0, 6)}
    </span>
  )
}

/** Request id cell: truncated, click to copy without opening the row drawer. */
function RequestIdCell({ id }: { id: string | null }) {
  const [copied, setCopied] = useState(false)
  if (!id) return <span style={{ color: 'var(--muted-2)' }}>—</span>
  return (
    <span
      title={`${id} — click to copy`}
      onClick={(e) => {
        e.stopPropagation()
        void navigator.clipboard.writeText(id).then(() => {
          setCopied(true)
          setTimeout(() => setCopied(false), 1200)
        })
      }}
      style={{
        fontFamily: 'var(--font-mono)', fontSize: 11,
        color: copied ? 'var(--ok)' : 'var(--muted)',
        cursor: 'pointer',
      }}
    >
      {copied ? 'copied' : id.slice(0, 8)}
    </span>
  )
}

export default function LiveTailPage() {
  const [rows, setRows] = useState<UsageRecord[]>([])
  const [running, setRunning] = useState(true)
  const [selected, setSelected] = useState<UsageRecord | null>(null)
  const [newCount, setNewCount] = useState(0)
  const [teamFilter, setTeamFilter] = useState('')
  const [modelFilter, setModelFilter] = useState('')
  const [statusFilter, setStatusFilter] = useState('')
  const [sessionFilter, setSessionFilter] = useState('')
  const shownIds = useRef(new Set<number>())
  const latestId = useRef<number | null>(null)
  const reqSeqRef = useRef(0)

  const { data: analytics } = useQuery({
    queryKey: ['analytics-filter-options', '1h'],
    queryFn: () => api.analytics({ range: '1h' }),
    staleTime: 60_000,
  })

  // Teams carry an optional group label; records only store team_id, so resolve
  // the group client-side to show it alongside the team. Only teams with a
  // non-empty group are mapped, so rows for ungrouped teams render no group.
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

  const fetchRecords = useCallback(async (initial = false) => {
    const seq = ++reqSeqRef.current
    try {
      const filterParams: Record<string, string | number> = {}
      if (teamFilter) filterParams.team_id = teamFilter
      if (modelFilter) filterParams.model = modelFilter
      if (statusFilter) filterParams.status = statusFilter
      if (sessionFilter) filterParams.session_key = sessionFilter

      const params = initial
        ? { range: '1h' as const, limit: 30, ...filterParams }
        : { range: '1h' as const, limit: 50, ...filterParams, ...(latestId.current != null ? { since_id: latestId.current } : {}) }

      const res = await api.records(params)
      if (seq !== reqSeqRef.current) return

      const fresh = res.data.filter((r) => !shownIds.current.has(r.id))
      if (!fresh.length) return

      fresh.forEach((r) => shownIds.current.add(r.id))
      if (fresh[0]) latestId.current = fresh[0].id

      if (initial) {
        setRows(fresh)
      } else {
        setNewCount((n) => n + fresh.length)
        setRows((prev) => {
          const combined = [...fresh, ...prev]
          return combined.slice(0, MAX_ROWS)
        })
      }
    } catch {
      // silently ignore poll errors
    }
  }, [teamFilter, modelFilter, statusFilter, sessionFilter])

  // Initial load & reset rows when filters change
  useEffect(() => {
    reqSeqRef.current += 1
    shownIds.current = new Set()
    latestId.current = null
    setRows([])
    setNewCount(0)
    void fetchRecords(true)
  }, [fetchRecords])

  // polling interval
  useEffect(() => {
    if (!running) return
    const id = setInterval(() => { void fetchRecords(false) }, POLL_MS)
    return () => clearInterval(id)
  }, [running, fetchRecords])

  const livePill = running
    ? <span style={{ display: 'inline-flex', alignItems: 'center', gap: 5, padding: '2px 8px', borderRadius: 999, background: 'var(--err-soft)', fontSize: 12, fontWeight: 500 }}>
        <span style={{ width: 6, height: 6, borderRadius: '50%', background: 'var(--err)', animation: 'blink-rec 1.4s ease-in-out infinite' }} />
        LIVE
      </span>
    : <span className="badge">PAUSED</span>

  const opts = analytics?.filter_options
  const actions = (
    <div style={{ display: 'flex', gap: 8, alignItems: 'center', flexWrap: 'wrap' }}>
      <select
        className="select btn-sm"
        value={teamFilter}
        onChange={(e) => setTeamFilter(e.target.value)}
        style={{ height: 28, fontSize: 12 }}
        title="Filter by user"
      >
        <option value="">All users</option>
        {(opts?.teams ?? []).map((t) => <option key={t} value={t}>{t}</option>)}
      </select>
      <select
        className="select btn-sm"
        value={modelFilter}
        onChange={(e) => setModelFilter(e.target.value)}
        style={{ height: 28, fontSize: 12 }}
        title="Filter by model"
      >
        <option value="">All models</option>
        {(opts?.models ?? []).map((m) => <option key={m} value={m}>{m}</option>)}
      </select>
      <select
        className="select btn-sm"
        value={statusFilter}
        onChange={(e) => setStatusFilter(e.target.value)}
        style={{ height: 28, fontSize: 12 }}
        title="Filter by status"
      >
        <option value="">All statuses</option>
        <option value="success">Success</option>
        <option value="error">Error</option>
        <option value="fallback_success">Fallback success</option>
        <option value="fallback_error">Fallback error</option>
      </select>
      {sessionFilter && (
        <button
          type="button"
          className="badge badge-brand"
          style={{ height: 24, cursor: 'pointer', fontFamily: 'var(--font-mono)' }}
          onClick={() => setSessionFilter('')}
          title={`Clear session filter (${sessionFilter})`}
        >
          session: {sessionFilter.slice(0, 6)}… ×
        </button>
      )}
      {newCount > 0 && !running && (
        <span style={{ fontSize: 12, color: 'var(--brand)' }}>{newCount} new</span>
      )}
      <button
        className="btn btn-sm"
        onClick={() => { setRunning((r) => !r); setNewCount(0) }}
      >
        <Icon name={running ? 'pause' : 'play'} size={13} />
        {running ? 'Pause' : 'Resume'}
      </button>
    </div>
  )

  return (
    <>
      <Topbar
        breadcrumbs={[{ label: 'Operate' }, { label: 'Live Tail' }]}
        actions={actions}
      />
      <div className="page-pad">
        <PageHeader
          title={<>Live Tail {livePill}</>}
          subtitle="Streaming requests in real time. Click any row to inspect."
        />

        <div className="card" style={{ maxHeight: 'calc(100vh - 220px)', overflowY: 'auto', overflowX: 'auto' }}>
          {rows.length === 0 ? (
            <div style={{ display: 'flex', flexDirection: 'column', alignItems: 'center', justifyContent: 'center', padding: 64, color: 'var(--muted)' }}>
              <span className="spinner" style={{ width: 20, height: 20, marginBottom: 16 }} />
              <div style={{ fontWeight: 500, color: 'var(--ink-2)' }}>Waiting for requests…</div>
              <div style={{ fontSize: 13, marginTop: 4 }}>Requests will appear here as they arrive.</div>
            </div>
          ) : (
            <table className="table" style={{ tableLayout: 'fixed' }}>
              <thead style={{ position: 'sticky', top: 0, zIndex: 1 }}>
                <tr>
                  <th style={{ width: 96 }}>Time</th>
                  <th style={{ width: 78 }}>Req ID</th>
                  <th style={{ width: 68 }}>Status</th>
                  <th>Model</th>
                  <th>Channel</th>
                  <th>Router</th>
                  <th style={{ width: 104 }}>Client</th>
                  <th>User</th>
                  <th style={{ width: 74 }}>Session</th>
                  <th style={{ width: 92, textAlign: 'right' }}>TTFT / Tot</th>
                  <th style={{ width: 72, textAlign: 'right' }}>Tokens</th>
                </tr>
              </thead>
              <tbody>
                {rows.map((r, i) => (
                  <tr
                    key={r.id}
                    className="row-hover"
                    onClick={() => setSelected(r)}
                    style={{
                      cursor: 'pointer',
                      background: selected?.id === r.id ? 'var(--brand-soft)' : undefined,
                      animation: i < 5 ? 'slide-in-row 220ms ease' : undefined,
                    }}
                  >
                    <td style={{ fontFamily: 'var(--font-mono)', fontSize: 11, color: 'var(--muted)' }}>
                      {fmtTs(r.timestamp)}
                    </td>
                    <td><RequestIdCell id={r.request_id} /></td>
                    <td>
                      <span style={{ fontFamily: 'var(--font-mono)', fontSize: 12, color: statusColor(r.status) }}>
                        {r.status_code ?? r.status}
                      </span>
                    </td>
                    <td style={{ fontFamily: 'var(--font-mono)', fontSize: 12, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                      {r.model}
                    </td>
                    <td style={{ fontSize: 12, color: 'var(--muted)', overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                      {r.channel}
                      {r.fallback_triggered && (
                        <div title="Request failed over from the primary channel" style={{ fontSize: 11, color: 'var(--warn)' }}>
                          ↳ failover
                        </div>
                      )}
                    </td>
                    <td style={{ fontSize: 12, color: 'var(--muted)', overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                      {r.router}
                      {r.matched_rule && (
                        <div title={`Matched rule: ${r.matched_rule}`} style={{ fontSize: 11, color: 'var(--muted-2)', fontFamily: 'var(--font-mono)', overflow: 'hidden', textOverflow: 'ellipsis' }}>
                          {r.matched_rule}
                        </div>
                      )}
                    </td>
                    <td style={{ fontSize: 12, color: r.client ? 'var(--ink-2)' : 'var(--muted-2)', overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                      {r.client ?? '—'}
                    </td>
                    <td style={{ fontSize: 13, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                      {r.team_id}
                      {groupByTeam.get(r.team_id) && (
                        <div style={{ fontSize: 11, color: 'var(--muted)', overflow: 'hidden', textOverflow: 'ellipsis' }}>
                          {groupByTeam.get(r.team_id)}
                        </div>
                      )}
                    </td>
                    <td><SessionChip sessionKey={r.session_key} /></td>
                    <td style={{ textAlign: 'right', fontFamily: 'var(--font-mono)', fontSize: 11.5, whiteSpace: 'nowrap', color: (r.total_latency_ms ?? r.latency_ms ?? 0) > 1000 ? 'var(--warn)' : undefined }}>
                      {r.ttft_ms != null ? `${fmtMs(r.ttft_ms)}/${fmtMs(r.total_latency_ms ?? r.latency_ms)}` : fmtMs(r.latency_ms)}
                    </td>
                    <td style={{ textAlign: 'right', fontFamily: 'var(--font-mono)', fontSize: 12 }}>
                      {fmt(r.input_tokens + r.output_tokens + (r.cache_read_tokens ?? 0) + (r.cache_write_tokens ?? 0))}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </div>
      </div>

      <RequestDetailDrawer
        record={selected}
        group={selected ? groupByTeam.get(selected.team_id) : undefined}
        onClose={() => setSelected(null)}
        onFilterSession={(sk) => setSessionFilter(sk)}
      />
    </>
  )
}
