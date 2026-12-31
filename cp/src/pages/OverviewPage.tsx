import { Fragment, useCallback, useMemo, useRef, useState } from 'react'
import { useQuery } from '@tanstack/react-query'
import { useSearchParams } from 'react-router'
import Topbar from '../components/Topbar.tsx'
import Sparkline from '../components/Sparkline.tsx'
import Empty from '../components/Empty.tsx'
import Icon, { type IconName } from '../components/Icon.tsx'
import RequestDetailDrawer from '../components/RequestDetailDrawer.tsx'
import PageHeader from '../components/PageHeader.tsx'
import SegmentedControl from '../components/SegmentedControl.tsx'
import { PageSkeleton } from '../components/Skeleton.tsx'
import FiltersBar, { DEFAULT_FILTERS, RangePicker, filterValuesToParams, type FilterValues } from '../components/FiltersBar.tsx'
import { api } from '../lib/api.ts'
import {
  buildSankeyLayout,
  KIND_ORDER,
  KIND_PLURAL,
  type SankeyLayout,
  type TopologyKind,
} from '../lib/sankey.ts'
import type {
  TrendPoint, TopologyNode, TopologyLink, FlowSummary,
  CostSection as CostSectionData, CostMemberItem, SubscriptionItem,
  PerformanceItem, ErrorBreakdownSection, UsageRecord, TimeRange,
} from '../lib/types.ts'

function fmt(n: number): string {
  if (n >= 1_000_000_000) return `${(n / 1_000_000_000).toFixed(2)}B`
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`
  return String(Math.round(n))
}

function fmtMs(ms: number | null | undefined): string {
  if (ms == null || !Number.isFinite(ms)) return '—'
  return ms >= 1000 ? `${(ms / 1000).toFixed(2)}s` : `${Math.round(ms)}ms`
}

const CURRENCY_SYMBOL: Record<string, string> = { USD: '$', EUR: '€', GBP: '£', CNY: '¥', RMB: '¥' }

function fmtMoney(n: number, currency: string): string {
  const sym = CURRENCY_SYMBOL[currency.toUpperCase()] ?? ''
  const suffix = sym ? '' : ` ${currency}`
  const abs = Math.abs(n)
  const body =
    abs >= 1_000_000 ? `${(n / 1_000_000).toFixed(2)}M`
    : abs >= 1_000 ? `${(n / 1_000).toFixed(1)}k`
    : abs >= 1 ? n.toFixed(2)
    : n.toFixed(3)
  return `${sym}${body}${suffix}`
}

function filtersFromSearchParams(sp: URLSearchParams): FilterValues {
  const r = sp.get('range')
  const range: TimeRange = r === '1h' || r === '24h' || r === '7d' || r === '30d' ? r : DEFAULT_FILTERS.range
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

function DeltaText({ delta, invertColor = false }: { delta: number; invertColor?: boolean }) {
  if (Math.abs(delta) < 0.05) {
    return <span style={{ fontSize: 12, color: 'var(--muted)', fontFamily: 'var(--font-mono)' }}>— 0.0%</span>
  }
  const up = delta > 0
  const good = invertColor ? !up : up
  return (
    <span style={{ fontSize: 12, color: good ? 'var(--ok)' : 'var(--err)', fontFamily: 'var(--font-mono)' }}>
      {up ? '↑' : '↓'} {Math.abs(delta).toFixed(1)}%
    </span>
  )
}

interface StatCardProps {
  label: string
  value: string
  valueColor?: string
  delta: number
  invertColor?: boolean
  sub?: string
  rightFooter?: React.ReactNode
  series: number[]
  color?: string
}

function StatCard({ label, value, valueColor, delta, invertColor, sub, rightFooter, series, color = 'var(--brand)' }: StatCardProps) {
  return (
    <div className="card" style={{ padding: '16px 18px', position: 'relative', overflow: 'hidden', display: 'flex', flexDirection: 'column', gap: 6 }}>
      <div style={{ display: 'flex', alignItems: 'flex-start', justifyContent: 'space-between', gap: 8 }}>
        <div style={{ minWidth: 0 }}>
          <div style={{ fontSize: 12, color: 'var(--muted)', marginBottom: 4 }}>{label}</div>
          <div style={{ fontSize: 24, fontWeight: 600, letterSpacing: '-0.02em', color: valueColor }}>{value}</div>
        </div>
        <div style={{ opacity: 0.78, flexShrink: 0 }}>
          <Sparkline values={series} color={color} width={76} height={30} />
        </div>
      </div>
      {sub && <div style={{ fontSize: 11.5, color: 'var(--muted)', fontFamily: 'var(--font-mono)' }} className="ellipsis" title={sub}>{sub}</div>}
      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8, marginTop: 'auto' }}>
        <DeltaText delta={delta} invertColor={invertColor} />
        {rightFooter}
      </div>
    </div>
  )
}

type TrendTab = 'traffic' | 'errors' | 'speed'

function TrendChart({ points, unit }: { points: TrendPoint[]; unit: string }) {
  const [tab, setTab] = useState<TrendTab>('traffic')
  const [hoverIdx, setHoverIdx] = useState<number | null>(null)
  const [tipPos, setTipPos] = useState<{ x: number; y: number }>({ x: 0, y: 0 })

  if (!points.length) return null
  const hasTtft = points.some((p) => p.ttft_p50_ms != null)

  const W = 960, H = 228
  const PAD = { top: 18, right: 56, bottom: 30, left: 56 }
  const inner = { w: W - PAD.left - PAD.right, h: H - PAD.top - PAD.bottom }
  const n = points.length
  const slotW = inner.w / Math.max(1, n)
  const barW = Math.max(5, Math.min(28, slotW * 0.62))
  const xCenter = (i: number) => PAD.left + (i + 0.5) * slotW

  let leftMax = 1
  let rightMax = 1
  let leftFmt = fmt
  let rightFmt = fmt

  if (tab === 'traffic') {
    const rawMax = Math.max(...points.map((p) => p.requests), 0)
    leftMax = Math.max(4, Math.ceil(rawMax / 4) * 4)
    rightMax = Math.max(...points.map((p) => p.total_tokens), 1)
  } else if (tab === 'errors') {
    const rawMax = Math.max(...points.map((p) => p.error_count ?? 0), 0)
    leftMax = Math.max(4, Math.ceil(rawMax / 4) * 4)
    rightMax = 100
    rightFmt = (v) => `${Math.round(v)}%`
  } else {
    if (hasTtft) {
      leftMax = Math.max(...points.map((p) => p.ttft_p50_ms ?? 0), 100)
      rightMax = Math.max(...points.map((p) => p.decode_tps ?? 0), 10)
      leftFmt = (v) => fmtMs(v)
      rightFmt = (v) => `${Math.round(v)} t/s`
    } else {
      leftMax = Math.max(...points.map((p) => p.avg_latency_ms), 100)
      rightMax = leftMax
      leftFmt = (v) => fmtMs(v)
      rightFmt = () => ''
    }
  }

  const lineOf = (vals: (number | null | undefined)[], maxVal: number) =>
    vals
      .map((v, i) => (v == null || !Number.isFinite(v) ? null : `${xCenter(i).toFixed(1)},${(PAD.top + inner.h - (v / maxVal) * inner.h).toFixed(1)}`))
      .filter((s): s is string => s != null)
      .join(' ')

  const hoverPoint = hoverIdx != null ? points[hoverIdx] : null

  return (
    <div className="card" style={{ padding: '16px 20px', marginBottom: 16 }}>
      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', flexWrap: 'wrap', gap: 10, marginBottom: 10 }}>
        <div>
          <span style={{ fontWeight: 600, fontSize: 14 }}>Trend Explorer</span>
          <span style={{ fontSize: 12, color: 'var(--muted)', marginLeft: 8 }}>{unit} buckets · hover for details</span>
        </div>
        <SegmentedControl
          ariaLabel="Trend view"
          value={tab}
          onChange={setTab}
          options={[
            { value: 'traffic', label: 'Traffic & Tokens' },
            { value: 'errors', label: 'Errors & Success %' },
            { value: 'speed', label: hasTtft ? 'TTFT & Decode TPS' : 'Avg Latency' },
          ]}
        />
      </div>

      {/* Legend */}
      <div style={{ display: 'flex', flexWrap: 'wrap', gap: 16, fontSize: 12, color: 'var(--muted)', marginBottom: 8 }}>
        {tab === 'traffic' && (
          <>
            <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
              <span style={{ width: 10, height: 10, background: 'var(--brand)', borderRadius: 2, display: 'inline-block' }} /> Requests (left)
            </span>
            <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
              <span style={{ width: 16, height: 2, background: 'var(--chart-2)', display: 'inline-block', borderRadius: 1 }} /> All Tokens incl. Cache (right)
            </span>
          </>
        )}
        {tab === 'errors' && (
          <>
            <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
              <span style={{ width: 10, height: 10, background: 'var(--err)', borderRadius: 2, display: 'inline-block' }} /> Errors (left)
            </span>
            <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
              <span style={{ width: 16, height: 2, background: 'var(--ok)', display: 'inline-block', borderRadius: 1 }} /> Success Rate % (right)
            </span>
          </>
        )}
        {tab === 'speed' && (
          hasTtft ? (
            <>
              <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
                <span style={{ width: 16, height: 2, background: 'var(--info)', display: 'inline-block', borderRadius: 1 }} /> TTFT P50 (left)
              </span>
              <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
                <span style={{ width: 16, height: 2, background: 'var(--brand)', display: 'inline-block', borderRadius: 1 }} /> Decode TPS (right)
              </span>
            </>
          ) : (
            <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
              <span style={{ width: 16, height: 2, background: 'var(--info)', display: 'inline-block', borderRadius: 1 }} /> Avg Header Latency (left)
            </span>
          )
        )}
      </div>

      <div style={{ overflowX: 'auto' }}>
        <svg width="100%" viewBox={`0 0 ${W} ${H}`} style={{ minWidth: 560, display: 'block', userSelect: 'none' }}>
          {[0, 0.25, 0.5, 0.75, 1].map((f) => {
            const y = PAD.top + inner.h * (1 - f)
            return (
              <g key={f}>
                <line
                  x1={PAD.left} y1={y} x2={PAD.left + inner.w} y2={y}
                  stroke="var(--border)" strokeDasharray={f === 0 ? undefined : '4 4'}
                />
                <text x={PAD.left - 8} y={y + 4} textAnchor="end" fontSize={11} fill="var(--muted)" fontFamily="var(--font-mono)">
                  {leftFmt(leftMax * f)}
                </text>
                {rightFmt(rightMax * f) && (
                  <text x={PAD.left + inner.w + 8} y={y + 4} textAnchor="start" fontSize={11} fill="var(--muted)" fontFamily="var(--font-mono)">
                    {rightFmt(rightMax * f)}
                  </text>
                )}
              </g>
            )
          })}

          {tab === 'traffic' && (
            <>
              {points.map((p, i) => {
                const bh = (p.requests / leftMax) * inner.h
                return (
                  <rect key={p.bucket} x={xCenter(i) - barW / 2} y={PAD.top + inner.h - bh} width={barW} height={bh} rx={2} fill="var(--brand)" opacity={0.72} />
                )
              })}
              {n > 1 && (
                <polyline points={lineOf(points.map((p) => p.total_tokens), rightMax)} fill="none" stroke="var(--chart-2)" strokeWidth={2.2} strokeLinejoin="round" strokeLinecap="round" />
              )}
            </>
          )}

          {tab === 'errors' && (
            <>
              {points.map((p, i) => {
                const bh = ((p.error_count ?? 0) / leftMax) * inner.h
                return (
                  <rect key={p.bucket} x={xCenter(i) - barW / 2} y={PAD.top + inner.h - bh} width={barW} height={bh} rx={2} fill="var(--err)" opacity={0.72} />
                )
              })}
              {n > 1 && (
                <polyline points={lineOf(points.map((p) => p.success_rate), 100)} fill="none" stroke="var(--ok)" strokeWidth={2.2} strokeLinejoin="round" strokeLinecap="round" />
              )}
            </>
          )}

          {tab === 'speed' && (
            hasTtft ? (
              <>
                <polyline points={lineOf(points.map((p) => p.ttft_p50_ms), leftMax)} fill="none" stroke="var(--info)" strokeWidth={2.2} strokeLinejoin="round" strokeLinecap="round" />
                <polyline points={lineOf(points.map((p) => p.decode_tps), rightMax)} fill="none" stroke="var(--brand)" strokeWidth={2.2} strokeDasharray="5 3" strokeLinejoin="round" strokeLinecap="round" />
              </>
            ) : (
              <polyline points={lineOf(points.map((p) => p.avg_latency_ms), leftMax)} fill="none" stroke="var(--info)" strokeWidth={2.2} strokeLinejoin="round" strokeLinecap="round" />
            )
          )}

          {hoverIdx != null && (
            <line
              x1={xCenter(hoverIdx)} y1={PAD.top} x2={xCenter(hoverIdx)} y2={PAD.top + inner.h}
              stroke="var(--brand)" strokeWidth={1.2} strokeDasharray="3 3"
            />
          )}

          {points.map((p, i) => {
            const step = Math.max(1, Math.ceil(n / 8))
            if (i % step !== 0 && i !== n - 1) return null
            return (
              <text key={p.bucket} x={xCenter(i)} y={H - 6} textAnchor="middle" fontSize={11} fill="var(--muted)" fontFamily="var(--font-mono)">
                {p.label}
              </text>
            )
          })}

          {points.map((p, i) => (
            <rect
              key={`hit-${p.bucket}`}
              x={PAD.left + i * slotW}
              y={PAD.top}
              width={slotW}
              height={inner.h}
              fill="transparent"
              onMouseEnter={(e) => { setHoverIdx(i); setTipPos({ x: e.clientX, y: e.clientY }) }}
              onMouseMove={(e) => setTipPos({ x: e.clientX, y: e.clientY })}
              onMouseLeave={() => setHoverIdx(null)}
            />
          ))}
        </svg>
      </div>

      {hoverPoint && (
        <div
          style={{
            position: 'fixed',
            zIndex: 900,
            pointerEvents: 'none',
            left: Math.min(window.innerWidth - 230, Math.max(8, tipPos.x + 14)),
            top: Math.min(window.innerHeight - 170, Math.max(8, tipPos.y + 14)),
            background: 'var(--surface)',
            border: '1px solid var(--border-strong)',
            borderRadius: 'var(--r-md)',
            boxShadow: 'var(--shadow-md)',
            padding: '8px 12px',
            fontSize: 12,
            minWidth: 200,
          }}
        >
          <div style={{ fontWeight: 600, fontFamily: 'var(--font-mono)', borderBottom: '1px solid var(--divider)', paddingBottom: 4, marginBottom: 6 }}>
            {hoverPoint.label}
          </div>
          <div style={{ display: 'flex', flexDirection: 'column', gap: 3, fontFamily: 'var(--font-mono)', fontSize: 11.5 }}>
            <div style={{ display: 'flex', justifyContent: 'space-between', gap: 16 }}>
              <span style={{ color: 'var(--muted)' }}>Requests</span><span>{fmt(hoverPoint.requests)}</span>
            </div>
            <div style={{ display: 'flex', justifyContent: 'space-between', gap: 16 }}>
              <span style={{ color: 'var(--muted)' }}>Errors</span>
              <span style={{ color: hoverPoint.error_rate > 10 ? 'var(--err)' : undefined }}>
                {fmt(hoverPoint.error_count ?? 0)} ({hoverPoint.error_rate.toFixed(1)}%)
              </span>
            </div>
            <div style={{ display: 'flex', justifyContent: 'space-between', gap: 16 }}>
              <span style={{ color: 'var(--muted)' }}>In / Out</span>
              <span>{fmt(hoverPoint.input_tokens)} / {fmt(hoverPoint.output_tokens)}</span>
            </div>
            <div style={{ display: 'flex', justifyContent: 'space-between', gap: 16 }}>
              <span style={{ color: 'var(--muted)' }}>Cache Read</span>
              <span style={{ color: 'var(--ok)' }}>{fmt(hoverPoint.cache_read_tokens ?? 0)}</span>
            </div>
            <div style={{ display: 'flex', justifyContent: 'space-between', gap: 16 }}>
              <span style={{ color: 'var(--muted)' }}>{hoverPoint.ttft_p50_ms != null ? 'TTFT / TPS' : 'Avg Lat'}</span>
              <span>
                {hoverPoint.ttft_p50_ms != null
                  ? `${fmtMs(hoverPoint.ttft_p50_ms)} · ${hoverPoint.decode_tps != null ? `${hoverPoint.decode_tps.toFixed(1)} t/s` : '—'}`
                  : fmtMs(hoverPoint.avg_latency_ms)}
              </span>
            </div>
          </div>
        </div>
      )}
    </div>
  )
}

// ---------- Error Breakdown (Full-width table) ----------
function ErrorBreakdownCard({
  errors,
  onFilterChannel,
  onInspect,
}: {
  errors: ErrorBreakdownSection
  onFilterChannel: (channel: string) => void
  onInspect: (recordId: number) => void
}) {
  if (errors.total_errors === 0) {
    return (
      <div id="error-breakdown-card" className="card" style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', flexWrap: 'wrap', gap: 10, padding: '14px 18px' }}>
        <div style={{ display: 'flex', alignItems: 'center', gap: 10, flexWrap: 'wrap' }}>
          <span style={{ fontWeight: 600, fontSize: 14 }}>Error Breakdown</span>
          <span style={{ fontSize: 12, color: 'var(--muted)' }}>All requests succeeded in this window.</span>
        </div>
        <span className="badge badge-ok" style={{ fontFamily: 'var(--font-mono)' }}>0 errors</span>
      </div>
    )
  }

  return (
    <div id="error-breakdown-card" className="card" style={{ overflow: 'hidden' }}>
      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', flexWrap: 'wrap', gap: 10, padding: '14px 18px', borderBottom: '1px solid var(--border)' }}>
        <div>
          <div style={{ fontWeight: 600, fontSize: 14 }}>Error Breakdown</div>
          <div style={{ fontSize: 12, color: 'var(--muted)', marginTop: 2 }}>
            Grouped by HTTP status and upstream error signature · click a row to filter
          </div>
        </div>
        <div style={{ display: 'flex', alignItems: 'center', flexWrap: 'wrap', gap: 6 }}>
          {errors.by_status_code.map((c) => {
            const cls = c.status_code >= 500 ? 'badge-err' : c.status_code === 429 ? 'badge-warn' : 'badge-brand'
            return (
              <span key={c.status_code} className={`badge ${cls}`} style={{ fontFamily: 'var(--font-mono)' }}>
                HTTP {c.status_code}: {fmt(c.count)}
              </span>
            )
          })}
          <span className="badge badge-err" style={{ fontFamily: 'var(--font-mono)' }}>
            {fmt(errors.total_errors)} error{errors.total_errors === 1 ? '' : 's'}
          </span>
        </div>
      </div>

      {errors.top_causes.length > 0 && (
        <div className="table-wrap" style={{ overflowX: 'auto' }}>
          <table className="table" style={{ minWidth: 680 }}>
            <thead>
              <tr>
                <th style={{ width: 90, whiteSpace: 'nowrap' }}>Status</th>
                <th style={{ minWidth: 200, maxWidth: 280, whiteSpace: 'nowrap' }}>Channel / Model</th>
                <th style={{ minWidth: 220, whiteSpace: 'nowrap' }}>Error Signature</th>
                <th style={{ width: 140, whiteSpace: 'nowrap' }}>Share</th>
                <th style={{ width: 84, textAlign: 'right', whiteSpace: 'nowrap' }}>Count</th>
                <th style={{ width: 92, textAlign: 'right', whiteSpace: 'nowrap' }}>Detail</th>
              </tr>
            </thead>
            <tbody>
              {errors.top_causes.slice(0, 8).map((cause, idx) => {
                const statusCls = cause.status_code >= 500 ? 'badge-err' : cause.status_code === 429 ? 'badge-warn' : 'badge-brand'
                const barColor = cause.status_code >= 500 ? 'var(--err)' : cause.status_code === 429 ? 'var(--warn)' : 'var(--brand)'
                const sharePct = errors.total_errors > 0 ? (cause.count / errors.total_errors) * 100 : 0
                return (
                  <tr
                    key={`${cause.status_code}-${cause.channel}-${cause.model}-${idx}`}
                    className="row-hover"
                    style={{ cursor: 'pointer' }}
                    onClick={() => onFilterChannel(cause.channel)}
                    title={`Filter by channel ${cause.channel}`}
                  >
                    <td style={{ padding: '10px 14px' }}>
                      <span className={`badge ${statusCls}`} style={{ fontFamily: 'var(--font-mono)' }}>
                        {cause.status_code}
                      </span>
                    </td>
                    <td style={{ padding: '10px 14px', minWidth: 200, maxWidth: 280 }}>
                      <div style={{ display: 'flex', alignItems: 'center', gap: 6, fontSize: 12.5, whiteSpace: 'nowrap', overflow: 'hidden', textOverflow: 'ellipsis' }}>
                        <span style={{ fontWeight: 500, color: 'var(--ink)' }}>{cause.channel}</span>
                        <span style={{ color: 'var(--muted)', fontFamily: 'var(--font-mono)', fontSize: 11.5 }} className="ellipsis" title={cause.model}>
                          · {cause.model}
                        </span>
                      </div>
                    </td>
                    <td style={{ padding: '10px 14px', maxWidth: 360 }}>
                      <div style={{ fontSize: 12, fontFamily: 'var(--font-mono)', color: 'var(--ink-2)', whiteSpace: 'nowrap', overflow: 'hidden', textOverflow: 'ellipsis' }} title={cause.reason}>
                        {cause.reason}
                      </div>
                    </td>
                    <td style={{ padding: '10px 14px' }}>
                      <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
                        <div style={{ width: 76, minWidth: 76, flexShrink: 0, height: 6, background: 'var(--surface-2)', borderRadius: 999, overflow: 'hidden' }}>
                          <div style={{ width: `${Math.max(4, Math.min(100, sharePct))}%`, height: '100%', background: barColor, borderRadius: 999 }} />
                        </div>
                        <span style={{ fontSize: 11.5, fontFamily: 'var(--font-mono)', color: 'var(--muted)', width: 38, textAlign: 'right' }}>
                          {sharePct.toFixed(0)}%
                        </span>
                      </div>
                    </td>
                    <td style={{ padding: '10px 14px', textAlign: 'right', fontFamily: 'var(--font-mono)', fontSize: 12.5, fontWeight: 600 }}>
                      {fmt(cause.count)}
                    </td>
                    <td style={{ padding: '10px 14px', textAlign: 'right' }}>
                      <button
                        type="button"
                        className="btn btn-sm"
                        style={{ height: 24, fontSize: 11.5, color: 'var(--brand-ink)' }}
                        onClick={(e) => { e.stopPropagation(); onInspect(cause.sample_record_id) }}
                      >
                        Inspect
                      </button>
                    </td>
                  </tr>
                )
              })}
            </tbody>
          </table>
        </div>
      )}
    </div>
  )
}

// ---------- Switchable Performance Matrix (By Channel | By Model + expandable sub-rows) ----------
type MatrixGroup = 'channel' | 'model'
type MatrixSortKey = 'label' | 'requests' | 'error_rate' | 'ttft_p50' | 'total_p50' | 'decode_tps' | 'cache_hit_rate' | 'cost'

interface MatrixParentRow {
  key: string
  label: string
  children: PerformanceItem[]
  requests: number
  errors: number
  error_rate: number
  input_tokens: number
  cache_read_tokens: number
  cache_hit_rate: number
  latency_p50_ms: number
  latency_p95_ms: number
  ttft_p50_ms: number | null
  ttft_p95_ms: number | null
  total_p50_ms: number | null
  total_p95_ms: number | null
  decode_tps: number | null
  cost: number | null
  sample_record_id: number
}

function aggregateMatrixRows(items: PerformanceItem[], groupBy: MatrixGroup): MatrixParentRow[] {
  const map = new Map<string, PerformanceItem[]>()
  for (const item of items) {
    const k = groupBy === 'channel' ? item.channel : item.model
    const list = map.get(k)
    if (list) list.push(item)
    else map.set(k, [item])
  }

  return [...map.entries()].map(([key, children]) => {
    const sortedChildren = [...children].sort((a, b) => b.requests - a.requests)
    const requests = sortedChildren.reduce((s, c) => s + c.requests, 0)
    const errors = sortedChildren.reduce((s, c) => s + c.errors, 0)
    const input_tokens = sortedChildren.reduce((s, c) => s + c.input_tokens, 0)
    const cache_read_tokens = sortedChildren.reduce((s, c) => s + c.cache_read_tokens, 0)
    const denom = input_tokens + cache_read_tokens
    const reqDenom = Math.max(requests, 1)

    const ttftItems = sortedChildren.filter((c) => c.ttft_p50_ms != null)
    const ttftReqSum = ttftItems.reduce((s, c) => s + c.requests, 0)
    const totalItems = sortedChildren.filter((c) => c.total_p50_ms != null)
    const totalReqSum = totalItems.reduce((s, c) => s + c.requests, 0)

    const streamOut = sortedChildren.reduce((s, c) => s + c.stream_output_tokens, 0)
    const streamMs = sortedChildren.reduce((s, c) => s + c.stream_decode_ms, 0)

    const hasCost = sortedChildren.some((c) => c.cost != null)
    const cost = hasCost ? sortedChildren.reduce((s, c) => s + (c.cost ?? 0), 0) : null

    return {
      key,
      label: key,
      children: sortedChildren,
      requests,
      errors,
      error_rate: requests > 0 ? (errors / requests) * 100 : 0,
      input_tokens,
      cache_read_tokens,
      cache_hit_rate: denom > 0 ? (cache_read_tokens / denom) * 100 : 0,
      latency_p50_ms: sortedChildren.reduce((s, c) => s + c.latency_p50_ms * c.requests, 0) / reqDenom,
      latency_p95_ms: sortedChildren.reduce((s, c) => s + c.latency_p95_ms * c.requests, 0) / reqDenom,
      ttft_p50_ms: ttftReqSum > 0 ? ttftItems.reduce((s, c) => s + (c.ttft_p50_ms ?? 0) * c.requests, 0) / ttftReqSum : null,
      ttft_p95_ms: ttftReqSum > 0 ? ttftItems.reduce((s, c) => s + (c.ttft_p95_ms ?? 0) * c.requests, 0) / ttftReqSum : null,
      total_p50_ms: totalReqSum > 0 ? totalItems.reduce((s, c) => s + (c.total_p50_ms ?? 0) * c.requests, 0) / totalReqSum : null,
      total_p95_ms: totalReqSum > 0 ? totalItems.reduce((s, c) => s + (c.total_p95_ms ?? 0) * c.requests, 0) / totalReqSum : null,
      decode_tps: streamMs > 0 ? streamOut / (streamMs / 1000) : null,
      cost,
      sample_record_id: sortedChildren[0]?.sample_record_id ?? 0,
    }
  })
}

function PerformanceMatrixCard({
  items,
  currency,
  onFilterChannel,
  onFilterModel,
  onFilterPair,
  onInspect,
}: {
  items: PerformanceItem[]
  currency: string
  onFilterChannel: (channel: string) => void
  onFilterModel: (model: string) => void
  onFilterPair: (channel: string, model: string) => void
  onInspect: (recordId: number) => void
}) {
  const [groupBy, setGroupBy] = useState<MatrixGroup>('channel')
  const [sortKey, setSortKey] = useState<MatrixSortKey>('requests')
  const [sortDir, setSortDir] = useState<'asc' | 'desc'>('desc')
  const [expanded, setExpanded] = useState<Set<string>>(new Set())

  const hasTtft = items.some((i) => i.ttft_p50_ms != null)
  const hasCost = items.some((i) => i.cost != null)

  const rows = useMemo(() => {
    const grouped = aggregateMatrixRows(items, groupBy)
    const getNum = (r: MatrixParentRow): number => {
      switch (sortKey) {
        case 'requests': return r.requests
        case 'error_rate': return r.error_rate
        case 'ttft_p50': return hasTtft ? (r.ttft_p50_ms ?? -1) : r.latency_p50_ms
        case 'total_p50': return r.total_p50_ms ?? -1
        case 'decode_tps': return r.decode_tps ?? -1
        case 'cache_hit_rate': return r.cache_hit_rate
        case 'cost': return r.cost ?? -1
        default: return 0
      }
    }
    return [...grouped].sort((a, b) => {
      if (sortKey === 'label') {
        return sortDir === 'asc' ? a.label.localeCompare(b.label) : b.label.localeCompare(a.label)
      }
      return sortDir === 'asc' ? getNum(a) - getNum(b) : getNum(b) - getNum(a)
    })
  }, [items, groupBy, sortKey, sortDir, hasTtft])

  const toggleSort = (k: MatrixSortKey) => {
    if (sortKey === k) setSortDir((d) => (d === 'asc' ? 'desc' : 'asc'))
    else { setSortKey(k); setSortDir('desc') }
  }

  const toggleExpand = (key: string) => {
    setExpanded((prev) => {
      const next = new Set(prev)
      if (next.has(key)) next.delete(key)
      else next.add(key)
      return next
    })
  }

  const sortArrow = (k: MatrixSortKey) => (sortKey === k ? (sortDir === 'asc' ? ' ▲' : ' ▼') : '')

  return (
    <div className="card" style={{ overflow: 'hidden' }}>
      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', flexWrap: 'wrap', gap: 10, padding: '14px 18px', borderBottom: '1px solid var(--border)' }}>
        <div>
          <div style={{ fontWeight: 600, fontSize: 14 }}>Performance Matrix</div>
          <div style={{ fontSize: 12, color: 'var(--muted)', marginTop: 2 }}>
            Expand rows with multiple {groupBy === 'channel' ? 'models' : 'channels'} · click row to filter
          </div>
        </div>
        <SegmentedControl
          ariaLabel="Performance matrix grouping"
          value={groupBy}
          onChange={(k) => { setGroupBy(k); setExpanded(new Set()) }}
          options={[
            { value: 'channel', label: 'By Channel' },
            { value: 'model', label: 'By Model' },
          ]}
        />
      </div>

      <div style={{ overflowX: 'auto' }}>
        <table className="table" style={{ minWidth: 720 }}>
          <thead>
            <tr>
              <th style={{ cursor: 'pointer', whiteSpace: 'nowrap' }} onClick={() => toggleSort('label')}>
                {groupBy === 'channel' ? 'Channel' : 'Model'}{sortArrow('label')}
              </th>
              <th style={{ textAlign: 'right', cursor: 'pointer', whiteSpace: 'nowrap' }} onClick={() => toggleSort('requests')}>
                Requests{sortArrow('requests')}
              </th>
              <th style={{ textAlign: 'right', cursor: 'pointer', whiteSpace: 'nowrap' }} onClick={() => toggleSort('error_rate')}>
                Error %{sortArrow('error_rate')}
              </th>
              <th style={{ textAlign: 'right', cursor: 'pointer', whiteSpace: 'nowrap' }} onClick={() => toggleSort('ttft_p50')}>
                {hasTtft ? 'TTFT P50/P95' : 'Lat P50/P95 (hdr)'}{sortArrow('ttft_p50')}
              </th>
              <th style={{ textAlign: 'right', cursor: 'pointer', whiteSpace: 'nowrap' }} onClick={() => toggleSort('total_p50')}>
                Total P50/P95{sortArrow('total_p50')}
              </th>
              <th style={{ textAlign: 'right', cursor: 'pointer', whiteSpace: 'nowrap' }} onClick={() => toggleSort('decode_tps')}>
                Decode TPS{sortArrow('decode_tps')}
              </th>
              <th style={{ textAlign: 'right', cursor: 'pointer', whiteSpace: 'nowrap' }} onClick={() => toggleSort('cache_hit_rate')}>
                Cache Hit{sortArrow('cache_hit_rate')}
              </th>
              {hasCost && (
                <th style={{ textAlign: 'right', cursor: 'pointer', whiteSpace: 'nowrap' }} onClick={() => toggleSort('cost')}>
                  Cost{sortArrow('cost')}
                </th>
              )}
              <th style={{ textAlign: 'right', whiteSpace: 'nowrap' }}>Detail</th>
            </tr>
          </thead>
          <tbody>
            {rows.map((r) => {
              const hasChildren = r.children.length > 1
              const isOpen = expanded.has(r.key)
              const onlyChild = r.children[0]
              const subText = hasChildren
                ? `${r.children.length} ${groupBy === 'channel' ? 'models' : 'channels'}`
                : groupBy === 'channel'
                  ? onlyChild?.upstream_model && onlyChild.upstream_model !== onlyChild.model
                    ? `${onlyChild.model} → ${onlyChild.upstream_model}`
                    : onlyChild?.model
                  : onlyChild?.channel

              return (
                <Fragment key={r.key}>
                  <tr
                    className="row-hover"
                    style={{ cursor: 'pointer' }}
                    onClick={() => (groupBy === 'channel' ? onFilterChannel(r.label) : onFilterModel(r.label))}
                  >
                    <td style={{ padding: '11px 14px', minWidth: 220, maxWidth: 340 }}>
                      <div style={{ display: 'flex', alignItems: 'center', gap: 6, minWidth: 0 }}>
                        {hasChildren ? (
                          <button
                            type="button"
                            onClick={(e) => { e.stopPropagation(); toggleExpand(r.key) }}
                            style={{ width: 20, height: 20, flexShrink: 0, display: 'inline-flex', alignItems: 'center', justifyContent: 'center', color: 'var(--muted)', borderRadius: 4 }}
                            title={isOpen ? 'Collapse breakdown' : 'Expand breakdown'}
                          >
                            <Icon name={isOpen ? 'chevron-down' : 'chevron-right'} size={13} />
                          </button>
                        ) : (
                          <span style={{ width: 20, height: 20, flexShrink: 0, display: 'inline-block' }} />
                        )}
                        <div style={{ minWidth: 0, flex: 1 }}>
                          <div style={{ fontWeight: 500, fontSize: 13, whiteSpace: 'nowrap', overflow: 'hidden', textOverflow: 'ellipsis' }} title={r.label}>{r.label}</div>
                          {subText && (
                            <div style={{ fontSize: 11, fontFamily: 'var(--font-mono)', color: 'var(--muted)', whiteSpace: 'nowrap', overflow: 'hidden', textOverflow: 'ellipsis' }} title={subText}>{subText}</div>
                          )}
                        </div>
                      </div>
                    </td>
                    <td style={{ textAlign: 'right', fontFamily: 'var(--font-mono)', fontSize: 12 }}>{fmt(r.requests)}</td>
                    <td style={{ textAlign: 'right', fontFamily: 'var(--font-mono)', fontSize: 12, color: r.error_rate > 10 ? 'var(--err)' : r.error_rate > 2 ? 'var(--warn)' : 'var(--ok)', fontWeight: r.error_rate > 10 ? 600 : 400 }}>
                      {r.error_rate.toFixed(1)}%
                    </td>
                    <td style={{ textAlign: 'right', fontFamily: 'var(--font-mono)', fontSize: 12, whiteSpace: 'nowrap' }}>
                      {hasTtft && r.ttft_p50_ms != null
                        ? <>{fmtMs(r.ttft_p50_ms)} / <span style={{ color: 'var(--muted)' }}>{fmtMs(r.ttft_p95_ms)}</span></>
                        : <>{fmtMs(r.latency_p50_ms)} / <span style={{ color: 'var(--muted)' }}>{fmtMs(r.latency_p95_ms)}</span></>}
                    </td>
                    <td style={{ textAlign: 'right', fontFamily: 'var(--font-mono)', fontSize: 12, whiteSpace: 'nowrap' }}>
                      {r.total_p50_ms != null
                        ? <>{fmtMs(r.total_p50_ms)} / <span style={{ color: 'var(--muted)' }}>{fmtMs(r.total_p95_ms)}</span></>
                        : '—'}
                    </td>
                    <td style={{ textAlign: 'right', fontFamily: 'var(--font-mono)', fontSize: 12 }}>
                      {r.decode_tps != null ? `${r.decode_tps.toFixed(1)} t/s` : '—'}
                    </td>
                    <td style={{ textAlign: 'right', fontFamily: 'var(--font-mono)', fontSize: 12, color: r.cache_hit_rate >= 60 ? 'var(--ok)' : r.cache_hit_rate === 0 ? 'var(--muted)' : undefined }}>
                      {r.cache_hit_rate.toFixed(1)}%
                    </td>
                    {hasCost && (
                      <td style={{ textAlign: 'right', fontFamily: 'var(--font-mono)', fontSize: 12 }}>
                        {r.cost != null ? fmtMoney(r.cost, currency) : '—'}
                      </td>
                    )}
                    <td style={{ textAlign: 'right' }}>
                      <button
                        type="button"
                        className="btn btn-sm"
                        style={{ height: 24, fontSize: 11.5, color: 'var(--brand-ink)' }}
                        onClick={(e) => { e.stopPropagation(); onInspect(r.sample_record_id) }}
                      >
                        Inspect
                      </button>
                    </td>
                  </tr>

                  {hasChildren && isOpen && r.children.map((ch) => (
                    <tr
                      key={`${ch.channel}::${ch.model}`}
                      className="row-hover"
                      style={{ cursor: 'pointer', background: 'var(--surface-2)' }}
                      onClick={() => onFilterPair(ch.channel, ch.model)}
                    >
                      <td style={{ padding: '9px 14px 9px 44px' }}>
                        <div style={{ fontSize: 12, fontFamily: 'var(--font-mono)', color: 'var(--ink-2)' }}>
                          {groupBy === 'channel' ? ch.model : ch.channel}
                        </div>
                        {groupBy === 'channel' && ch.upstream_model && ch.upstream_model !== ch.model && (
                          <div style={{ fontSize: 11, fontFamily: 'var(--font-mono)', color: 'var(--muted)' }}>
                            → {ch.upstream_model}
                          </div>
                        )}
                      </td>
                      <td style={{ textAlign: 'right', fontFamily: 'var(--font-mono)', fontSize: 11.5 }}>{fmt(ch.requests)}</td>
                      <td style={{ textAlign: 'right', fontFamily: 'var(--font-mono)', fontSize: 11.5, color: ch.error_rate > 10 ? 'var(--err)' : ch.error_rate > 2 ? 'var(--warn)' : 'var(--ok)' }}>
                        {ch.error_rate.toFixed(1)}%
                      </td>
                      <td style={{ textAlign: 'right', fontFamily: 'var(--font-mono)', fontSize: 11.5, whiteSpace: 'nowrap' }}>
                        {hasTtft && ch.ttft_p50_ms != null
                          ? <>{fmtMs(ch.ttft_p50_ms)} / <span style={{ color: 'var(--muted)' }}>{fmtMs(ch.ttft_p95_ms)}</span></>
                          : <>{fmtMs(ch.latency_p50_ms)} / <span style={{ color: 'var(--muted)' }}>{fmtMs(ch.latency_p95_ms)}</span></>}
                      </td>
                      <td style={{ textAlign: 'right', fontFamily: 'var(--font-mono)', fontSize: 11.5, whiteSpace: 'nowrap' }}>
                        {ch.total_p50_ms != null
                          ? <>{fmtMs(ch.total_p50_ms)} / <span style={{ color: 'var(--muted)' }}>{fmtMs(ch.total_p95_ms)}</span></>
                          : '—'}
                      </td>
                      <td style={{ textAlign: 'right', fontFamily: 'var(--font-mono)', fontSize: 11.5 }}>
                        {ch.decode_tps != null ? `${ch.decode_tps.toFixed(1)} t/s` : '—'}
                      </td>
                      <td style={{ textAlign: 'right', fontFamily: 'var(--font-mono)', fontSize: 11.5 }}>
                        {ch.cache_hit_rate.toFixed(1)}%
                      </td>
                      {hasCost && (
                        <td style={{ textAlign: 'right', fontFamily: 'var(--font-mono)', fontSize: 11.5 }}>
                          {ch.cost != null ? fmtMoney(ch.cost, currency) : '—'}
                        </td>
                      )}
                      <td style={{ textAlign: 'right' }}>
                        <button
                          type="button"
                          className="btn btn-sm"
                          style={{ height: 22, fontSize: 11, color: 'var(--brand-ink)' }}
                          onClick={(e) => { e.stopPropagation(); onInspect(ch.sample_record_id) }}
                        >
                          Inspect
                        </button>
                      </td>
                    </tr>
                  ))}
                </Fragment>
              )
            })}
            {rows.length === 0 && (
              <tr>
                <td colSpan={hasCost ? 9 : 8} style={{ textAlign: 'center', padding: 28, color: 'var(--muted)', fontSize: 12 }}>
                  No performance data yet.
                </td>
              </tr>
            )}
          </tbody>
        </table>
      </div>
    </div>
  )
}

// ---------- Interactive Traffic Topology ----------
const KIND_FILL: Record<string, string> = {
  team: 'oklch(0.66 0.14 55)',
  router: 'oklch(0.62 0.14 48)',
  channel: 'oklch(0.58 0.13 42)',
  model: 'oklch(0.54 0.12 38)',
}

function fmtShare(share: number): string {
  if (!Number.isFinite(share) || share <= 0) return '0%'
  if (share < 0.001) return '<0.1%'
  if (share < 0.0995) return `${(share * 100).toFixed(1)}%`
  return `${Math.round(share * 100)}%`
}

function SankeyDiagram({
  layout,
  weight,
  onSelectNode,
  onExpandKind,
  onCollapseKind,
}: {
  layout: SankeyLayout
  weight: 'requests' | 'tokens'
  onSelectNode: (kind: string, name: string) => void
  onExpandKind: (kind: TopologyKind) => void
  onCollapseKind: (kind: TopologyKind) => void
}) {
  const [hoverNode, setHoverNode] = useState<number | null>(null)
  const [hoverLink, setHoverLink] = useState<number | null>(null)
  const [tipPos, setTipPos] = useState<{ x: number; y: number }>({ x: 0, y: 0 })
  const [prevLayout, setPrevLayout] = useState(layout)

  if (prevLayout !== layout) {
    setPrevLayout(layout)
    if (hoverNode !== null) setHoverNode(null)
    if (hoverLink !== null) setHoverLink(null)
  }

  const activeNodeIndex = hoverNode != null && hoverNode < layout.nodes.length ? hoverNode : null
  const activeLinkIndex = hoverLink != null && hoverLink < layout.links.length ? hoverLink : null
  const activeNode = activeNodeIndex != null ? layout.nodes[activeNodeIndex] : null
  const activeLink = activeLinkIndex != null ? layout.links[activeLinkIndex] : null

  const connectedNodes = new Set<number>()
  if (activeNodeIndex != null) {
    connectedNodes.add(activeNodeIndex)
    for (const l of layout.links) {
      if (l.source === activeNodeIndex || l.target === activeNodeIndex) {
        connectedNodes.add(l.source)
        connectedNodes.add(l.target)
      }
    }
  }

  const maxTotal = Math.max(layout.maxLayerTotal, 1)
  const unitLabel = weight === 'requests' ? 'req' : 'tok'

  const activateNode = (nd: SankeyLayout['nodes'][number]) => {
    setHoverNode(null)
    setHoverLink(null)
    if (nd.isOthers) {
      onExpandKind(nd.kind)
    } else {
      onSelectNode(nd.kind, nd.name)
    }
  }

  return (
    <div style={{ overflowX: 'auto' }}>
      <svg
        role="img"
        aria-label="Traffic topology Sankey diagram"
        width="100%"
        viewBox={`0 0 ${layout.width} ${layout.height}`}
        style={{ minWidth: 640, display: 'block' }}
      >
        {layout.columns.map((col, depth) => {
          const x = depth === 0 ? col.x : depth === 3 ? col.x + layout.nodeWidth : col.x + layout.nodeWidth / 2
          const textAnchor = depth === 0 ? 'start' : depth === 3 ? 'end' : 'middle'
          const isExpandedColumn = col.canFold && col.foldedCount === 0
          if (isExpandedColumn) {
            return (
              <g
                key={col.kind}
                role="button"
                tabIndex={0}
                aria-label={`Collapse ${col.header.toLowerCase()} column`}
                style={{ cursor: 'pointer' }}
                onClick={() => onCollapseKind(col.kind)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter' || e.key === ' ') {
                    e.preventDefault()
                    onCollapseKind(col.kind)
                  }
                }}
              >
                <text
                  x={x}
                  y={layout.headerY}
                  textAnchor={textAnchor}
                  fontSize={11}
                  fontWeight={600}
                  letterSpacing="0.06em"
                  fill="var(--muted)"
                >
                  {col.header}
                  <tspan fill="var(--brand-ink)" letterSpacing="0.02em">
                    {' · fold'}
                  </tspan>
                </text>
              </g>
            )
          }
          return (
            <text
              key={col.kind}
              x={x}
              y={layout.headerY}
              textAnchor={textAnchor}
              fontSize={11}
              fontWeight={600}
              letterSpacing="0.06em"
              fill="var(--muted)"
            >
              {col.header}
            </text>
          )
        })}

        {layout.links.map((l) => {
          const srcNode = layout.nodes[l.source]
          const tgtNode = layout.nodes[l.target]
          const linkKey = `${srcNode.kind}:${srcNode.isOthers ? '__others__' : srcNode.name}->${tgtNode.kind}:${tgtNode.isOthers ? '__others__' : tgtNode.name}`
          const rawOp = Math.max(0.18, Math.min(0.52, 0.16 + (l.weight / maxTotal) * 0.7))
          const baseOp = l.involvesOthers ? Math.min(0.36, rawOp * 0.85) : rawOp
          const dimmed =
            (activeNodeIndex != null && l.source !== activeNodeIndex && l.target !== activeNodeIndex) ||
            (activeLinkIndex != null && activeLinkIndex !== l.index)
          const highlighted =
            activeLinkIndex === l.index ||
            (activeNodeIndex != null && (l.source === activeNodeIndex || l.target === activeNodeIndex))
          return (
            <path
              key={linkKey}
              d={l.path}
              fill={l.involvesOthers ? 'var(--muted)' : 'var(--brand)'}
              fillOpacity={dimmed ? 0.08 : highlighted ? 0.72 : baseOp}
              stroke="transparent"
              strokeWidth={4}
              pointerEvents="all"
              style={{ transition: 'fill-opacity 140ms ease' }}
              onMouseEnter={(e) => { setHoverNode(null); setHoverLink(l.index); setTipPos({ x: e.clientX, y: e.clientY }) }}
              onMouseMove={(e) => setTipPos({ x: e.clientX, y: e.clientY })}
              onMouseLeave={() => setHoverLink(null)}
            />
          )
        })}

        {layout.nodes.map((nd) => {
          const nodeKey = `${nd.kind}:${nd.isOthers ? '__others__' : nd.name}`
          const labelLeft = nd.depth === 3
          const lx = labelLeft ? nd.x - 6 : nd.x + layout.nodeWidth + 6
          const cy = nd.y + nd.h / 2
          const dimmed = activeNodeIndex != null && !connectedNodes.has(nd.index)
          const ariaLabel = nd.isOthers
            ? `Expand ${nd.members.length} other ${KIND_PLURAL[nd.kind]}`
            : `Filter by ${nd.kind} ${nd.name}`
          return (
            <g
              key={nodeKey}
              role="button"
              tabIndex={0}
              aria-label={ariaLabel}
              style={{ cursor: 'pointer', opacity: dimmed ? 0.22 : 1, transition: 'opacity 140ms ease' }}
              onMouseEnter={(e) => { setHoverLink(null); setHoverNode(nd.index); setTipPos({ x: e.clientX, y: e.clientY }) }}
              onMouseMove={(e) => setTipPos({ x: e.clientX, y: e.clientY })}
              onMouseLeave={() => setHoverNode(null)}
              onClick={() => activateNode(nd)}
              onKeyDown={(e) => {
                if (e.key === 'Enter' || e.key === ' ') {
                  e.preventDefault()
                  activateNode(nd)
                }
              }}
            >
              <rect
                x={nd.x}
                y={nd.y}
                width={layout.nodeWidth}
                height={nd.h}
                rx={2}
                fill={nd.isOthers ? 'var(--muted-2)' : (KIND_FILL[nd.kind] ?? 'var(--brand)')}
              />
              <text
                x={lx}
                y={cy + 4}
                textAnchor={labelLeft ? 'end' : 'start'}
                fontSize={12}
                fontWeight={500}
                fill={nd.isOthers ? 'var(--muted)' : 'var(--ink)'}
                style={{ paintOrder: 'stroke', stroke: 'var(--surface)', strokeWidth: 3 }}
              >
                {nd.displayName}
                {nd.isOthers && (
                  <tspan fill="var(--muted)" fontSize={11}>
                    {` · ${fmtShare(nd.share)}`}
                  </tspan>
                )}
              </text>
            </g>
          )
        })}
      </svg>

      {(activeNode || activeLink) && (
        <div
          style={{
            position: 'fixed', zIndex: 900, pointerEvents: 'none',
            left: Math.max(8, Math.min(window.innerWidth - 260, tipPos.x + 14)),
            top: Math.max(8, Math.min(window.innerHeight - (activeNode?.isOthers ? 240 : 120), tipPos.y + 14)),
            maxWidth: 248,
            background: 'var(--surface)', border: '1px solid var(--border-strong)',
            borderRadius: 'var(--r-md)', boxShadow: 'var(--shadow-md)', padding: '7px 10px', fontSize: 12,
          }}
        >
          {activeNode && !activeNode.isOthers && (
            <>
              <div style={{ fontWeight: 600, wordBreak: 'break-word' }}>{activeNode.name}</div>
              <div style={{ fontSize: 11, fontFamily: 'var(--font-mono)', color: 'var(--muted)' }}>
                {activeNode.kind} · {fmt(activeNode.value)} {unitLabel} ({fmtShare(activeNode.share)})
              </div>
              <div style={{ fontSize: 11, color: 'var(--brand-ink)', marginTop: 2 }}>Click to cross-filter</div>
            </>
          )}
          {activeNode && activeNode.isOthers && (
            <>
              <div style={{ fontWeight: 600 }}>
                {activeNode.members.length} other {KIND_PLURAL[activeNode.kind]}
              </div>
              <div style={{ fontSize: 11, fontFamily: 'var(--font-mono)', color: 'var(--muted)' }}>
                {fmt(activeNode.value)} {unitLabel} ({fmtShare(activeNode.share)})
              </div>
              <div style={{ borderTop: '1px solid var(--border)', margin: '6px 0', paddingTop: 5, display: 'flex', flexDirection: 'column', gap: 3 }}>
                {activeNode.members.slice(0, 6).map((m) => (
                  <div key={m.name} style={{ display: 'flex', justifyContent: 'space-between', gap: 10, fontSize: 11 }}>
                    <span className="ellipsis" style={{ color: 'var(--ink-2)' }}>{m.name}</span>
                    <span style={{ fontFamily: 'var(--font-mono)', color: 'var(--muted)', flexShrink: 0 }}>
                      {fmt(m.weight)} {unitLabel}
                    </span>
                  </div>
                ))}
                {activeNode.members.length > 6 && (
                  <div style={{ fontSize: 11, color: 'var(--muted-2)' }}>
                    +{activeNode.members.length - 6} more
                  </div>
                )}
              </div>
              <div style={{ fontSize: 11, color: 'var(--brand-ink)', marginTop: 2 }}>Click to expand</div>
            </>
          )}
          {!activeNode && activeLink && (
            <>
              <div style={{ fontWeight: 500, wordBreak: 'break-word' }}>
                {layout.nodes[activeLink.source].name} → {layout.nodes[activeLink.target].name}
              </div>
              <div style={{ fontSize: 11, fontFamily: 'var(--font-mono)', color: 'var(--muted)' }}>
                {fmt(activeLink.value)} req · {fmt(activeLink.total_tokens)} tok
              </div>
            </>
          )}
        </div>
      )}
    </div>
  )
}

function CompactTopology({
  flows,
  weight,
  onSelectNode,
}: {
  flows: FlowSummary[]
  weight: 'requests' | 'tokens'
  onSelectNode: (kind: string, name: string) => void
}) {
  const metric = (f: FlowSummary) => (weight === 'requests' ? f.requests : f.total_tokens)
  const unitLabel = weight === 'requests' ? 'req' : 'tok'
  const dedupe = (pairs: [string, number][]) => {
    const m = new Map<string, number>()
    for (const [name, v] of pairs) m.set(name, (m.get(name) ?? 0) + v)
    return [...m.entries()].sort((a, b) => b[1] - a[1]).map(([name, value]) => ({ name, value }))
  }
  const cols = [
    { header: 'Users', kind: 'team', items: dedupe(flows.map((f) => [f.team_id, metric(f)])) },
    { header: 'Routers', kind: 'router', items: dedupe(flows.map((f) => [f.router, metric(f)])) },
    { header: 'Channels', kind: 'channel', items: dedupe(flows.map((f) => [f.channel, metric(f)])) },
    { header: 'Models', kind: 'model', items: dedupe(flows.map((f) => [f.model, metric(f)])) },
  ]
  const allMax = Math.max(...cols.flatMap((c) => c.items.map((i) => i.value)), 1)

  return (
    <div className="dash-grid-4" style={{ padding: '16px' }}>
      {cols.map((col) => (
        <div key={col.header}>
          <div style={{ fontSize: 11, textTransform: 'uppercase', letterSpacing: '0.06em', color: 'var(--muted)', fontWeight: 500, marginBottom: 10 }}>
            {col.header}
          </div>
          {col.items.slice(0, 6).map((item) => (
            <button
              type="button"
              key={item.name}
              onClick={() => onSelectNode(col.kind, item.name)}
              className="card"
              style={{ display: 'block', width: '100%', textAlign: 'left', padding: '10px 12px', marginBottom: 8, position: 'relative', overflow: 'hidden' }}
            >
              <div style={{ fontSize: 13, fontWeight: 500, marginBottom: 2 }} className="ellipsis">{item.name}</div>
              <div style={{ fontSize: 11, fontFamily: 'var(--font-mono)', color: 'var(--muted)' }}>{fmt(item.value)} {unitLabel}</div>
              <div style={{ position: 'absolute', bottom: 0, left: 0, height: 3, background: 'var(--brand)', width: `${(item.value / allMax) * 100}%` }} />
            </button>
          ))}
        </div>
      ))}
    </div>
  )
}

function TopologySection({
  topology,
  resetKey,
  onSelectNode,
}: {
  topology: { nodes: TopologyNode[]; links: TopologyLink[]; flows: FlowSummary[]; render_mode: string }
  resetKey?: string
  onSelectNode: (kind: string, name: string) => void
}) {
  const hasGraph = topology.nodes.length > 0 && topology.links.length > 0
  const [view, setView] = useState<'sankey' | 'compact'>(topology.render_mode === 'summary' ? 'compact' : 'sankey')
  const [weight, setWeight] = useState<'requests' | 'tokens'>('requests')
  const [expandedKinds, setExpandedKinds] = useState<Set<TopologyKind>>(() => new Set())
  const [prevResetKey, setPrevResetKey] = useState(resetKey)

  if (prevResetKey !== resetKey) {
    setPrevResetKey(resetKey)
    if (expandedKinds.size > 0) setExpandedKinds(new Set())
  }

  const sankeyLayout = useMemo(
    () => buildSankeyLayout(topology.nodes, topology.links, weight, expandedKinds),
    [topology.nodes, topology.links, weight, expandedKinds],
  )
  const anyExpanded = sankeyLayout.columns.some((c) => c.canFold && c.foldedCount === 0)
  const groupingMode: 'top' | 'all' | '' =
    sankeyLayout.totalFoldedCount === 0 ? 'all' : anyExpanded ? '' : 'top'

  if (!hasGraph && !topology.flows.length) return null

  return (
    <div className="card" style={{ marginBottom: 16 }}>
      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', flexWrap: 'wrap', gap: 10, padding: '14px 20px', borderBottom: '1px solid var(--border)' }}>
        <div>
          <span style={{ fontWeight: 600, fontSize: 14 }}>Traffic Topology</span>
          <span style={{ fontSize: 12, color: 'var(--muted)', marginLeft: 8 }}>hover to trace · click node to filter</span>
        </div>
        <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
          {view === 'sankey' && hasGraph && sankeyLayout.hasFoldableColumns && (
            <SegmentedControl<'top' | 'all' | ''>
              ariaLabel="Topology grouping"
              value={groupingMode}
              onChange={(next) => setExpandedKinds(next === 'all' ? new Set(KIND_ORDER) : new Set())}
              options={[
                { value: 'top', label: 'Top' },
                { value: 'all', label: 'All' },
              ]}
            />
          )}
          <SegmentedControl
            ariaLabel="Topology weight"
            value={weight}
            onChange={setWeight}
            options={[
              { value: 'requests', label: 'By Requests' },
              { value: 'tokens', label: 'By Tokens' },
            ]}
          />
          {hasGraph && (
            <SegmentedControl
              ariaLabel="Topology layout"
              value={view}
              onChange={setView}
              options={[
                { value: 'sankey', label: 'Sankey' },
                { value: 'compact', label: 'Compact' },
              ]}
            />
          )}
        </div>
      </div>
      {view === 'sankey' && hasGraph ? (
        <div style={{ padding: '12px 16px' }}>
          <SankeyDiagram
            layout={sankeyLayout}
            weight={weight}
            onSelectNode={onSelectNode}
            onExpandKind={(kind) => setExpandedKinds((prev) => new Set(prev).add(kind))}
            onCollapseKind={(kind) =>
              setExpandedKinds((prev) => {
                const next = new Set(prev)
                next.delete(kind)
                return next
              })
            }
          />
        </div>
      ) : (
        <CompactTopology flows={topology.flows} weight={weight} onSelectNode={onSelectNode} />
      )}
    </div>
  )
}

interface RankItem {
  name: string
  requests: number
  total_tokens: number
}

function RankCard({
  title,
  icon,
  items,
  metric,
  onSelect,
}: {
  title: string
  icon: IconName
  items: RankItem[]
  metric: 'requests' | 'tokens'
  onSelect: (name: string) => void
}) {
  const valueOf = (it: RankItem) => (metric === 'requests' ? it.requests : it.total_tokens)
  const sorted = [...items].sort((a, b) => valueOf(b) - valueOf(a)).slice(0, 8)
  const max = Math.max(...sorted.map(valueOf), 1)
  const unit = metric === 'requests' ? 'req' : 'tok'
  return (
    <div className="card">
      <div style={{ display: 'flex', alignItems: 'center', gap: 8, padding: '14px 16px', borderBottom: '1px solid var(--border)' }}>
        <Icon name={icon} size={14} style={{ color: 'var(--muted)' }} />
        <span style={{ fontWeight: 600, fontSize: 14 }}>{title}</span>
      </div>
      <div style={{ padding: '6px 0' }}>
        {sorted.map((it, i) => (
          <button
            type="button"
            key={it.name}
            onClick={() => onSelect(it.name)}
            style={{ width: '100%', display: 'flex', alignItems: 'center', gap: 10, padding: '7px 16px', textAlign: 'left' }}
            className="rl-team"
          >
            <span style={{ width: 16, fontSize: 12, fontWeight: 600, textAlign: 'right', color: i < 3 ? 'var(--brand)' : 'var(--muted-2)' }}>
              {i + 1}
            </span>
            <span style={{ flex: 1, fontSize: 13 }} className="ellipsis" title={it.name}>{it.name}</span>
            <span style={{ fontSize: 12, fontFamily: 'var(--font-mono)', color: 'var(--muted)', width: 68, textAlign: 'right' }}>
              {fmt(valueOf(it))} {unit}
            </span>
            <div style={{ width: 52, height: 4, background: 'var(--surface-2)', borderRadius: 2, overflow: 'hidden', flexShrink: 0 }}>
              <div style={{ width: `${(valueOf(it) / max) * 100}%`, height: '100%', background: 'var(--brand)', borderRadius: 2 }} />
            </div>
          </button>
        ))}
        {sorted.length === 0 && (
          <div style={{ padding: 16, textAlign: 'center', fontSize: 12, color: 'var(--muted)' }}>No data</div>
        )}
      </div>
    </div>
  )
}

function CostRankCard({
  items,
  currency,
  onSelectUser,
}: {
  items: CostMemberItem[]
  currency: string
  onSelectUser: (id: string) => void
}) {
  const sorted = [...items].sort((a, b) => b.actual_cost - a.actual_cost).slice(0, 8)
  const max = Math.max(...sorted.map((i) => i.actual_cost), 1e-9)
  return (
    <div className="card">
      <div style={{ display: 'flex', alignItems: 'center', gap: 8, padding: '14px 16px', borderBottom: '1px solid var(--border)' }}>
        <Icon name="users" size={14} style={{ color: 'var(--muted)' }} />
        <span style={{ fontWeight: 600, fontSize: 14 }}>Top Users by Cost</span>
      </div>
      <div style={{ padding: '6px 0' }}>
        {sorted.map((it, i) => (
          <button
            type="button"
            key={it.id}
            onClick={() => onSelectUser(it.id)}
            className="rl-team"
            style={{ width: '100%', display: 'flex', alignItems: 'center', gap: 10, padding: '7px 16px', textAlign: 'left' }}
          >
            <span style={{ width: 16, fontSize: 12, fontWeight: 600, textAlign: 'right', color: i < 3 ? 'var(--brand)' : 'var(--muted-2)' }}>{i + 1}</span>
            <span style={{ flex: 1, fontSize: 13 }} className="ellipsis" title={it.id}>
              {it.id}
              {it.group && <span style={{ fontSize: 11, color: 'var(--muted)' }}> · {it.group}</span>}
            </span>
            <span style={{ fontSize: 12, fontFamily: 'var(--font-mono)', color: 'var(--muted)', width: 72, textAlign: 'right' }}>
              {fmtMoney(it.actual_cost, currency)}
            </span>
            <div style={{ width: 52, height: 4, background: 'var(--surface-2)', borderRadius: 2, overflow: 'hidden', flexShrink: 0 }}>
              <div style={{ width: `${(it.actual_cost / max) * 100}%`, height: '100%', background: 'var(--brand)', borderRadius: 2 }} />
            </div>
          </button>
        ))}
        {sorted.length === 0 && <div style={{ padding: 16, textAlign: 'center', fontSize: 12, color: 'var(--muted)' }}>No cost data</div>}
      </div>
    </div>
  )
}

function SubscriptionsCard({ subs, currency }: { subs: SubscriptionItem[]; currency: string }) {
  return (
    <div className="card">
      <div style={{ display: 'flex', alignItems: 'center', gap: 8, padding: '14px 16px', borderBottom: '1px solid var(--border)' }}>
        <Icon name="gauge" size={14} style={{ color: 'var(--muted)' }} />
        <span style={{ fontWeight: 600, fontSize: 14 }}>Subscriptions</span>
        <span style={{ fontSize: 12, color: 'var(--muted)' }}>· usage vs. quota</span>
      </div>
      <div style={{ padding: '8px 0' }}>
        {subs.map((s) => {
          const hasQuota = s.quota_tokens > 0
          const over = s.utilization > 1
          const pct = hasQuota ? Math.min(100, s.utilization * 100) : 0
          const idle = s.idle_fee > 0
          return (
            <div key={s.name} style={{ padding: '10px 16px' }}>
              <div style={{ display: 'flex', alignItems: 'baseline', gap: 8, marginBottom: hasQuota ? 6 : 2 }}>
                <span style={{ flex: 1, fontSize: 13, fontWeight: 500 }} className="ellipsis">{s.name}</span>
                <span style={{ fontSize: 12, fontFamily: 'var(--font-mono)', color: over ? 'var(--warn)' : 'var(--muted)' }}>
                  {hasQuota ? `${(s.utilization * 100).toFixed(0)}% of quota` : `${fmt(s.tokens_used)} tok`}
                </span>
              </div>
              {hasQuota && (
                <div style={{ height: 6, background: 'var(--surface-2)', borderRadius: 3, overflow: 'hidden', marginBottom: 4 }}>
                  <div style={{ width: `${pct}%`, height: '100%', background: over ? 'var(--warn)' : 'var(--ok)', borderRadius: 3 }} />
                </div>
              )}
              <div style={{ fontSize: 11, color: 'var(--muted)' }}>
                {fmt(s.tokens_used)} tokens · {fmtMoney(s.accrued_fee, currency)} accrued
                {idle && <span style={{ color: 'var(--warn)' }}> · {fmtMoney(s.idle_fee, currency)} idle (no traffic)</span>}
              </div>
            </div>
          )
        })}
        {subs.length === 0 && <div style={{ padding: 16, textAlign: 'center', fontSize: 12, color: 'var(--muted)' }}>No subscription rules in use</div>}
      </div>
    </div>
  )
}

function CostBlock({
  cost,
  totalTokens,
  cacheHitRate,
  rangeLabel,
  onSelectUser,
}: {
  cost: CostSectionData
  totalTokens: number
  cacheHitRate: number
  rangeLabel: string
  onSelectUser: (id: string) => void
}) {
  const cur = cost.currency
  const windowSecs = Math.max(cost.window_secs ?? 86_400, 1)
  const runRate30d = cost.actual_cost * ((30 * 86_400) / windowSecs)
  const blendedPerM = totalTokens > 0 ? cost.actual_cost / (totalTokens / 1_000_000) : 0
  const saved = cost.cache_saved_estimate ?? 0

  return (
    <div style={{ marginBottom: 16 }}>
      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', marginBottom: 10 }}>
        <span style={{ fontWeight: 600, fontSize: 14 }}>Cost &amp; Cache Efficiency</span>
        <span style={{ fontSize: 12, color: 'var(--muted)' }}>Unified In / Out / Cache accounting</span>
      </div>
      <div className="dash-grid-4" style={{ marginBottom: 16 }}>
        <div className="card" style={{ padding: '16px 18px' }}>
          <div style={{ fontSize: 12, color: 'var(--muted)', marginBottom: 6 }}>Period Spend</div>
          <div style={{ fontSize: 24, fontWeight: 600, letterSpacing: '-0.02em', marginBottom: 6 }}>{fmtMoney(cost.actual_cost, cur)}</div>
          <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
            <DeltaText delta={cost.delta_actual_cost} invertColor />
            <span style={{ fontSize: 11, color: 'var(--muted)' }}>PAYG + Sub accrued</span>
          </div>
        </div>
        <div className="card" style={{ padding: '16px 18px' }}>
          <div style={{ fontSize: 12, color: 'var(--muted)', marginBottom: 6 }}>30d Run-Rate Forecast</div>
          <div style={{ fontSize: 24, fontWeight: 600, letterSpacing: '-0.02em', marginBottom: 6 }}>{fmtMoney(runRate30d, cur)}</div>
          <div style={{ fontSize: 11.5, color: 'var(--muted)' }}>Projected from {rangeLabel} pace</div>
        </div>
        <div className="card" style={{ padding: '16px 18px' }}>
          <div style={{ fontSize: 12, color: 'var(--muted)', marginBottom: 6 }}>Cache Hit Rate</div>
          <div style={{ fontSize: 24, fontWeight: 600, letterSpacing: '-0.02em', marginBottom: 6, color: cacheHitRate >= 50 ? 'var(--ok)' : undefined }}>
            {cacheHitRate.toFixed(1)}%
          </div>
          <div style={{ fontSize: 11.5, color: 'var(--muted)' }}>
            {saved > 0 ? `Est. saved ${fmtMoney(saved, cur)}` : 'Prompt cache ratio'}
          </div>
        </div>
        <div className="card" style={{ padding: '16px 18px' }}>
          <div style={{ fontSize: 12, color: 'var(--muted)', marginBottom: 6 }}>Blended Cost / 1M Tok</div>
          <div style={{ fontSize: 24, fontWeight: 600, letterSpacing: '-0.02em', marginBottom: 6 }}>{fmtMoney(blendedPerM, cur)}</div>
          <div style={{ fontSize: 11.5, color: 'var(--muted)' }}>All tokens incl. cache</div>
        </div>
      </div>
      <div className={cost.subscriptions.length > 0 ? 'dash-grid-2' : undefined}>
        <CostRankCard items={cost.by_member} currency={cur} onSelectUser={onSelectUser} />
        {cost.subscriptions.length > 0 && <SubscriptionsCard subs={cost.subscriptions} currency={cur} />}
      </div>
    </div>
  )
}

export default function OverviewPage() {
  const [searchParams, setSearchParams] = useSearchParams()
  const filters = useMemo(() => filtersFromSearchParams(searchParams), [searchParams])
  const [rankMetric, setRankMetric] = useState<'requests' | 'tokens'>('requests')
  const [autoRefreshSec, setAutoRefreshSec] = useState<number>(0)
  const [inspectRecord, setInspectRecord] = useState<UsageRecord | null>(null)
  const [inspectError, setInspectError] = useState<string>('')
  const updatedRef = useRef<string>('')

  const setFilters = useCallback((action: FilterValues | ((prev: FilterValues) => FilterValues)) => {
    const resolved = typeof action === 'function' ? action(filters) : action
    const next = new URLSearchParams()
    if (resolved.range !== '24h') next.set('range', resolved.range)
    if (resolved.group) next.set('group', resolved.group)
    if (resolved.team_id) next.set('team_id', resolved.team_id)
    if (resolved.router) next.set('router', resolved.router)
    if (resolved.channel) next.set('channel', resolved.channel)
    if (resolved.model) next.set('model', resolved.model)
    if (resolved.client) next.set('client', resolved.client)
    setSearchParams(next, { replace: true })
  }, [filters, setSearchParams])

  const params = filterValuesToParams(filters)
  const { data, isLoading, error, isFetching, refetch, dataUpdatedAt } = useQuery({
    queryKey: ['analytics', params],
    queryFn: () => api.analytics(params),
    refetchInterval: autoRefreshSec > 0 ? autoRefreshSec * 1000 : false,
  })

  if (dataUpdatedAt) {
    updatedRef.current = new Date(dataUpdatedAt).toTimeString().slice(0, 8)
  }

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

  const handleInspect = (recordId: number) => {
    if (!recordId) return
    setInspectError('')
    void api.record(recordId)
      .then((rec) => setInspectRecord(rec))
      .catch((err) => setInspectError(err instanceof Error ? err.message : 'Failed to load record'))
  }

  const toggleFilter = (key: keyof FilterValues, value: string) => {
    setFilters((prev) => ({
      ...prev,
      [key]: prev[key] === value ? '' : value,
    }))
  }

  const topbarActions = (
    <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
      {updatedRef.current && (
        <span style={{ fontSize: 11.5, fontFamily: 'var(--font-mono)', color: 'var(--muted)' }}>
          Updated {updatedRef.current}
        </span>
      )}
      <select
        className="select btn-sm"
        value={autoRefreshSec}
        onChange={(e) => setAutoRefreshSec(Number(e.target.value))}
        style={{ height: 28, fontSize: 12 }}
        title="Auto refresh interval"
      >
        <option value={0}>Auto: Off</option>
        <option value={15}>Auto: 15s</option>
        <option value={60}>Auto: 60s</option>
      </select>
      <button type="button" className="btn btn-sm" onClick={() => void refetch()} disabled={isFetching}>
        {isFetching ? <span className="spinner" style={{ width: 12, height: 12 }} /> : <Icon name="refresh" size={13} />}
        Refresh
      </button>
    </div>
  )

  return (
    <>
      <Topbar breadcrumbs={[{ label: 'Operate' }, { label: 'Overview' }]} actions={topbarActions} />
      <div className="page-pad">
        <PageHeader
          title="Dashboard"
          subtitle="Real-time gateway health, latency, throughput, and cost across teams, routers, and channels."
          actions={
            <RangePicker
              value={filters.range}
              onChange={(range) => setFilters((prev) => ({ ...prev, range }))}
            />
          }
        />

        <div style={{ marginBottom: 16 }}>
          <FiltersBar values={filters} options={data?.filter_options} onChange={setFilters} showRange={false} />
        </div>

        {inspectError && (
          <div style={{ padding: '10px 14px', marginBottom: 12, background: 'var(--err-soft)', color: 'var(--err)', borderRadius: 'var(--r-md)', fontSize: 12.5 }}>
            {inspectError}
          </div>
        )}

        {isLoading && <PageSkeleton />}

        {error && (
          <div style={{ padding: '12px 16px', background: 'var(--err-soft)', color: 'var(--err)', borderRadius: 'var(--r-md)', fontSize: 13 }}>
            Failed to load analytics. {error instanceof Error ? error.message : 'Unknown error'}
          </div>
        )}

        {data && (() => {
          const ov = data.overview
          const trendPts = data.trend.points
          const cacheRead = ov.cache_read_tokens ?? 0
          const cacheHitRate = ov.cache_hit_rate ?? 0
          const errorsSection = data.errors ?? { total_errors: 0, by_status_code: [], top_causes: [] }
          const perfItems = data.performance ?? []

          return (
            <>
              {/* KPI strip */}
              <div className="dash-grid-4" style={{ marginBottom: 16 }}>
                <StatCard
                  label="Total Requests"
                  value={fmt(ov.total_requests)}
                  delta={ov.delta.total_requests}
                  series={trendPts.map((p) => p.requests)}
                  rightFooter={<span style={{ fontSize: 11, color: 'var(--muted)' }}>{data.range} · {data.trend.unit}</span>}
                />
                <StatCard
                  label="Total Tokens"
                  value={fmt(ov.total_tokens)}
                  delta={ov.delta.total_tokens}
                  sub={`In ${fmt(ov.input_tokens)} · Out ${fmt(ov.output_tokens)} · Cache ${fmt(cacheRead)}`}
                  series={trendPts.map((p) => p.total_tokens)}
                  color="var(--chart-2)"
                />
                <StatCard
                  label={ov.ttft_p50_ms != null ? 'TTFT (P50)' : 'Avg Latency'}
                  value={fmtMs(ov.ttft_p50_ms != null ? ov.ttft_p50_ms : ov.avg_latency_ms)}
                  delta={ov.delta.avg_latency_ms}
                  invertColor
                  sub={ov.ttft_p50_ms != null
                    ? `${ov.decode_tps != null ? `${ov.decode_tps.toFixed(1)} t/s · ` : ''}Total ${fmtMs(ov.total_latency_p50_ms)}`
                    : 'Header latency (legacy)'}
                  series={trendPts.map((p) => p.ttft_p50_ms ?? p.avg_latency_ms)}
                  color="var(--info)"
                />
                <StatCard
                  label="Success Rate"
                  value={`${ov.success_rate.toFixed(1)}%`}
                  valueColor={ov.success_rate < 95 ? 'var(--warn)' : undefined}
                  delta={ov.delta.success_rate}
                  series={trendPts.map((p) => p.success_rate)}
                  color="var(--ok)"
                  rightFooter={errorsSection.total_errors > 0 ? (
                    <button
                      type="button"
                      style={{ fontSize: 11.5, color: 'var(--brand-ink)', textDecoration: 'underline' }}
                      onClick={() => document.getElementById('error-breakdown-card')?.scrollIntoView({ behavior: 'smooth', block: 'center' })}
                    >
                      Inspect errors →
                    </button>
                  ) : undefined}
                />
              </div>

              {/* Cost & Cache Efficiency */}
              {data.cost && (
                <CostBlock
                  cost={data.cost}
                  totalTokens={ov.total_tokens}
                  cacheHitRate={cacheHitRate}
                  rangeLabel={data.range}
                  onSelectUser={(id) => toggleFilter('team_id', id)}
                />
              )}

              {/* Interactive Trend Explorer */}
              {trendPts.length > 0 && <TrendChart points={trendPts} unit={data.trend.unit} />}

              {/* Switchable Performance Matrix (full width) */}
              <div style={{ marginBottom: 16 }}>
                <PerformanceMatrixCard
                  items={perfItems}
                  currency={data.cost?.currency ?? 'USD'}
                  onFilterChannel={(ch) => toggleFilter('channel', ch)}
                  onFilterModel={(m) => toggleFilter('model', m)}
                  onFilterPair={(ch, m) => setFilters((prev) => ({ ...prev, channel: ch, model: m }))}
                  onInspect={handleInspect}
                />
              </div>

              {/* Error Breakdown (full width) */}
              <div style={{ marginBottom: 16 }}>
                <ErrorBreakdownCard
                  errors={errorsSection}
                  onFilterChannel={(ch) => toggleFilter('channel', ch)}
                  onInspect={handleInspect}
                />
              </div>

              {/* Interactive Traffic Topology */}
              <TopologySection
                topology={data.topology}
                resetKey={searchParams.toString()}
                onSelectNode={(kind, name) => {
                  if (kind === 'team') toggleFilter('team_id', name)
                  else if (kind === 'router') toggleFilter('router', name)
                  else if (kind === 'channel') toggleFilter('channel', name)
                  else if (kind === 'model') toggleFilter('model', name)
                }}
              />

              {/* Rankings */}
              {(data.team_usage.leaderboard.length > 0 ||
                data.model_router.model_share.length > 0 ||
                data.model_router.channel_summary.length > 0) && (
                <div style={{ marginBottom: 16 }}>
                  <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', marginBottom: 12 }}>
                    <span style={{ fontWeight: 600, fontSize: 14 }}>Rankings</span>
                    <SegmentedControl
                      ariaLabel="Rankings metric"
                      value={rankMetric}
                      onChange={setRankMetric}
                      options={[
                        { value: 'requests', label: 'Requests' },
                        { value: 'tokens', label: 'Tokens' },
                      ]}
                    />
                  </div>
                  <div className="dash-grid-3">
                    <RankCard
                      title="Top Users"
                      icon="users"
                      metric={rankMetric}
                      items={data.team_usage.leaderboard.map((t) => ({
                        name: t.team_id,
                        requests: t.total_requests,
                        total_tokens: t.total_tokens,
                      }))}
                      onSelect={(name) => toggleFilter('team_id', name)}
                    />
                    <RankCard
                      title="Top Models"
                      icon="cube"
                      metric={rankMetric}
                      items={data.model_router.model_share}
                      onSelect={(name) => toggleFilter('model', name)}
                    />
                    <RankCard
                      title="Top Channels"
                      icon="plug"
                      metric={rankMetric}
                      items={data.model_router.channel_summary}
                      onSelect={(name) => toggleFilter('channel', name)}
                    />
                  </div>
                </div>
              )}

              {/* Clients breakdown */}
              {(data.client_usage ?? []).length > 0 && (
                <div className="card" style={{ marginBottom: 16 }}>
                  <div style={{ padding: '14px 20px', borderBottom: '1px solid var(--border)', display: 'flex', alignItems: 'center', gap: 8 }}>
                    <Icon name="activity" size={14} style={{ color: 'var(--muted)' }} />
                    <span style={{ fontWeight: 600, fontSize: 14 }}>Clients</span>
                    <span style={{ fontSize: 12, color: 'var(--muted)' }}>· tools calling the gateway (click to filter)</span>
                  </div>
                  <div style={{ padding: '6px 0' }}>
                    {(data.client_usage ?? []).slice(0, 8).map((c) => (
                      <button
                        type="button"
                        key={c.name}
                        onClick={() => toggleFilter('client', c.name)}
                        className="rl-team"
                        style={{ width: '100%', padding: '8px 20px', display: 'flex', alignItems: 'center', gap: 10, textAlign: 'left' }}
                      >
                        <div style={{ flex: 1, fontSize: 13 }} className="ellipsis">{c.name}</div>
                        <div style={{ fontSize: 12, fontFamily: 'var(--font-mono)', color: 'var(--muted)', width: 76, textAlign: 'right' }}>{fmt(c.requests)} req</div>
                        <div style={{ fontSize: 12, fontFamily: 'var(--font-mono)', color: 'var(--muted)', width: 44, textAlign: 'right' }}>{c.percentage.toFixed(0)}%</div>
                        <div style={{ width: 80, height: 4, background: 'var(--surface-2)', borderRadius: 2, overflow: 'hidden', flexShrink: 0 }}>
                          <div style={{ width: `${c.percentage}%`, height: '100%', background: 'var(--brand)', borderRadius: 2 }} />
                        </div>
                      </button>
                    ))}
                  </div>
                </div>
              )}

              {!trendPts.length && !data.topology.flows.length && (
                <Empty icon="activity" title="No data for this period" sub="Requests will appear here as they flow through the gateway." />
              )}
            </>
          )
        })()}
      </div>

      <RequestDetailDrawer
        record={inspectRecord}
        group={inspectRecord ? groupByTeam.get(inspectRecord.team_id) : undefined}
        onClose={() => setInspectRecord(null)}
      />
    </>
  )
}
