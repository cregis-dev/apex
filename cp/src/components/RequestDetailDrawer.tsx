import { useState } from 'react'
import { useNavigate } from 'react-router'
import Drawer from './Drawer.tsx'
import Icon from './Icon.tsx'
import type { UsageRecord } from '../lib/types.ts'

interface RequestDetailDrawerProps {
  record: UsageRecord | null
  group?: string
  onClose: () => void
  onFilterSession?: (sessionKey: string) => void
}

const STATUS_COLOR: Record<string, string> = {
  success: 'var(--ok)',
  fallback: 'var(--warn)',
  fallback_success: 'var(--warn)',
  error: 'var(--err)',
  fallback_error: 'var(--err)',
}

function fmt(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`
  return String(Math.round(n))
}

function fmtMs(ms: number | null | undefined): string {
  if (ms == null || !Number.isFinite(ms)) return '—'
  return ms >= 1000 ? `${(ms / 1000).toFixed(2)}s` : `${Math.round(ms)}ms`
}

function computeDecodeMetrics(rec: UsageRecord): { tps: number | null; tpotMs: number | null } {
  if (!rec.is_stream || rec.output_tokens < 2 || rec.ttft_ms == null || rec.total_latency_ms == null) {
    return { tps: null, tpotMs: null }
  }
  const decodeMs = rec.total_latency_ms - rec.ttft_ms
  if (decodeMs < 20) return { tps: null, tpotMs: null }
  return {
    tps: rec.output_tokens / (decodeMs / 1000),
    tpotMs: decodeMs / (rec.output_tokens - 1),
  }
}

function formatErrorBody(raw: string): string {
  try {
    return JSON.stringify(JSON.parse(raw), null, 2)
  } catch {
    return raw
  }
}

function CopyButton({ value, label = 'Copy' }: { value: string; label?: string }) {
  const [copied, setCopied] = useState(false)
  return (
    <button
      type="button"
      className="btn btn-sm"
      style={{ height: 22, padding: '0 7px', fontSize: 11, color: copied ? 'var(--ok)' : 'var(--muted)' }}
      onClick={() => {
        void navigator.clipboard.writeText(value).then(() => {
          setCopied(true)
          setTimeout(() => setCopied(false), 1200)
        })
      }}
    >
      {copied ? 'Copied' : label}
    </button>
  )
}

export default function RequestDetailDrawer({
  record,
  group,
  onClose,
  onFilterSession,
}: RequestDetailDrawerProps) {
  const navigate = useNavigate()
  const [diagCopied, setDiagCopied] = useState(false)

  if (!record) return null

  const cacheRead = record.cache_read_tokens ?? 0
  const cacheWrite = record.cache_write_tokens ?? 0
  const totalTokens = Math.max(0, record.input_tokens) + Math.max(0, record.output_tokens) + cacheRead + cacheWrite
  const cacheDenom = Math.max(0, record.input_tokens) + cacheRead
  const cacheHit = cacheDenom > 0 ? (cacheRead / cacheDenom) * 100 : 0
  const { tps, tpotMs } = computeDecodeMetrics(record)
  const statusClr = STATUS_COLOR[record.status] ?? 'var(--muted)'
  const finalChannel = record.final_channel || record.channel
  const protocolBadge = [record.protocol, record.is_stream ? 'stream' : record.protocol ? 'sync' : null]
    .filter(Boolean)
    .join(' · ')

  const headerMs = Math.max(0, record.latency_ms ?? 0)
  const totalMs = record.total_latency_ms ?? record.latency_ms ?? null
  const prefillMs = record.ttft_ms != null ? Math.max(0, record.ttft_ms - headerMs) : 0
  const decodeMs = record.ttft_ms != null && totalMs != null
    ? Math.max(0, totalMs - record.ttft_ms)
    : Math.max(0, (totalMs ?? 0) - headerMs)
  const barSum = Math.max(1, headerMs + prefillMs + decodeMs)

  const diagPayload = JSON.stringify({
    id: record.id,
    timestamp: record.timestamp,
    request_id: record.request_id,
    provider_trace_id: record.provider_trace_id,
    protocol: record.protocol ?? null,
    endpoint: record.endpoint ?? null,
    is_stream: record.is_stream ?? false,
    team_id: record.team_id,
    group: group ?? null,
    router: record.router,
    matched_rule: record.matched_rule,
    channel: finalChannel,
    model: record.model,
    upstream_model: record.upstream_model ?? null,
    attempt_count: record.attempt_count ?? 1,
    fallback_triggered: record.fallback_triggered,
    status: record.status,
    status_code: record.status_code,
    latency_ms: record.latency_ms,
    ttft_ms: record.ttft_ms ?? null,
    total_latency_ms: record.total_latency_ms ?? null,
    decode_tps: tps != null ? Number(tps.toFixed(1)) : null,
    tokens: {
      input: record.input_tokens,
      output: record.output_tokens,
      cache_read: cacheRead,
      cache_write: cacheWrite,
    },
    error_message: record.error_message,
    provider_error_body: record.provider_error_body
      ? (() => {
          try { return JSON.parse(record.provider_error_body) } catch { return record.provider_error_body }
        })()
      : null,
  }, null, 2)

  const metaRows: [string, string, string | null][] = [
    ['Endpoint', record.endpoint ?? '—', record.endpoint ?? null],
    [
      'Model',
      record.upstream_model && record.upstream_model !== record.model
        ? `${record.model} → ${record.upstream_model}`
        : record.model,
      record.upstream_model ?? record.model,
    ],
    [
      'Router / Rule',
      record.matched_rule ? `${record.router} (${record.matched_rule})` : record.router,
      record.router,
    ],
    [
      'Attempts',
      `${record.attempt_count ?? 1}${record.fallback_triggered ? ' (failover triggered)' : ''}`,
      null,
    ],
    ['User / Team', group ? `${record.team_id} · ${group}` : record.team_id, record.team_id],
    [
      'Client / UA',
      record.client && record.user_agent
        ? `${record.client} (${record.user_agent})`
        : record.client ?? record.user_agent ?? '—',
      record.user_agent ?? null,
    ],
    ['request_id', record.request_id ?? '—', record.request_id],
    ['provider_trace_id', record.provider_trace_id ?? '—', record.provider_trace_id],
    ['session_key', record.session_key ?? '—', record.session_key],
  ]

  const handleSessionFilter = () => {
    if (!record.session_key) return
    if (onFilterSession) {
      onFilterSession(record.session_key)
      onClose()
    } else {
      onClose()
      void navigate(`/records?session_key=${encodeURIComponent(record.session_key)}`)
    }
  }

  return (
    <Drawer
      open
      title="Request Detail"
      sub={`#${record.id} · ${record.timestamp}${protocolBadge ? ` · ${protocolBadge}` : ''}`}
      onClose={onClose}
      width={520}
    >
      {/* 6 KPI tiles */}
      <div style={{ display: 'grid', gridTemplateColumns: 'repeat(3, minmax(0, 1fr))', gap: 10, marginBottom: 16 }}>
        <div className="card" style={{ padding: '10px 12px' }}>
          <div style={{ fontSize: 11, color: 'var(--muted)', marginBottom: 3 }}>Status</div>
          <div style={{ fontWeight: 600, fontSize: 14, color: statusClr, fontFamily: 'var(--font-mono)' }}>
            {record.status_code ?? record.status}
          </div>
          <div style={{ fontSize: 11, color: 'var(--muted)' }}>{record.status}</div>
        </div>
        <div className="card" style={{ padding: '10px 12px' }}>
          <div style={{ fontSize: 11, color: 'var(--muted)', marginBottom: 3 }}>
            {record.ttft_ms != null ? 'TTFT / Total' : 'Header Latency'}
          </div>
          <div style={{ fontWeight: 600, fontSize: 14, fontFamily: 'var(--font-mono)' }}>
            {record.ttft_ms != null ? `${fmtMs(record.ttft_ms)} / ${fmtMs(totalMs)}` : fmtMs(record.latency_ms)}
          </div>
          {record.ttft_ms == null && totalMs != null && record.latency_ms != null && totalMs !== record.latency_ms && (
            <div style={{ fontSize: 11, color: 'var(--muted)', fontFamily: 'var(--font-mono)' }}>Total {fmtMs(totalMs)}</div>
          )}
        </div>
        <div className="card" style={{ padding: '10px 12px' }}>
          <div style={{ fontSize: 11, color: 'var(--muted)', marginBottom: 3 }}>Decode TPS</div>
          <div style={{ fontWeight: 600, fontSize: 14, fontFamily: 'var(--font-mono)' }}>
            {tps != null ? `${tps.toFixed(1)} t/s` : '—'}
          </div>
          {tpotMs != null && (
            <div style={{ fontSize: 11, color: 'var(--muted)', fontFamily: 'var(--font-mono)' }}>TPOT {tpotMs.toFixed(1)}ms</div>
          )}
        </div>
        <div className="card" style={{ padding: '10px 12px' }}>
          <div style={{ fontSize: 11, color: 'var(--muted)', marginBottom: 3 }}>Total Tokens</div>
          <div style={{ fontWeight: 600, fontSize: 14, fontFamily: 'var(--font-mono)' }}>{fmt(totalTokens)}</div>
          <div style={{ fontSize: 11, color: cacheHit >= 50 ? 'var(--ok)' : 'var(--muted)', fontFamily: 'var(--font-mono)' }}>
            {cacheHit.toFixed(1)}% cache
          </div>
        </div>
        <div className="card" style={{ padding: '10px 12px', minWidth: 0 }}>
          <div style={{ fontSize: 11, color: 'var(--muted)', marginBottom: 3 }}>Channel</div>
          <div style={{ fontWeight: 600, fontSize: 13 }} className="ellipsis" title={finalChannel}>{finalChannel}</div>
          <div style={{ fontSize: 11, color: 'var(--muted)', fontFamily: 'var(--font-mono)' }} className="ellipsis">
            {record.upstream_model ?? record.model}
          </div>
        </div>
        <div className="card" style={{ padding: '10px 12px', minWidth: 0 }}>
          <div style={{ fontSize: 11, color: 'var(--muted)', marginBottom: 3 }}>Route</div>
          <div style={{ fontWeight: 600, fontSize: 13 }} className="ellipsis" title={record.router}>{record.router}</div>
          <div style={{ fontSize: 11, color: record.fallback_triggered ? 'var(--warn)' : 'var(--muted)' }}>
            {record.attempt_count ?? 1} attempt{(record.attempt_count ?? 1) > 1 ? 's' : ''}
            {record.fallback_triggered ? ' · failover' : ''}
          </div>
        </div>
      </div>

      {/* Timing breakdown bar */}
      {totalMs != null && totalMs > 0 && (
        <div style={{ background: 'var(--surface-2)', border: '1px solid var(--border)', borderRadius: 'var(--r-md)', padding: '12px 14px', marginBottom: 14 }}>
          <div style={{ display: 'flex', justifyContent: 'space-between', fontSize: 12, marginBottom: 8 }}>
            <span style={{ fontWeight: 500, color: 'var(--ink-2)' }}>Timing Breakdown</span>
            <span style={{ fontFamily: 'var(--font-mono)', color: 'var(--muted)' }}>Total {fmtMs(totalMs)}</span>
          </div>
          <div style={{ height: 10, borderRadius: 999, overflow: 'hidden', display: 'flex', background: 'var(--surface)', border: '1px solid var(--border)', marginBottom: 8 }}>
            <div style={{ width: `${(headerMs / barSum) * 100}%`, background: 'var(--muted-2)' }} title={`Header: ${fmtMs(headerMs)}`} />
            {prefillMs > 0 && (
              <div style={{ width: `${(prefillMs / barSum) * 100}%`, background: 'var(--info)' }} title={`Prefill: ${fmtMs(prefillMs)}`} />
            )}
            {decodeMs > 0 && (
              <div style={{ width: `${(decodeMs / barSum) * 100}%`, background: 'var(--brand)' }} title={`Decode: ${fmtMs(decodeMs)}`} />
            )}
          </div>
          <div style={{ display: 'flex', flexWrap: 'wrap', gap: 14, fontSize: 11, fontFamily: 'var(--font-mono)', color: 'var(--muted)' }}>
            <span style={{ display: 'inline-flex', alignItems: 'center', gap: 5 }}>
              <span style={{ width: 8, height: 8, borderRadius: 2, background: 'var(--muted-2)', display: 'inline-block' }} />
              Header {fmtMs(headerMs)}
            </span>
            {record.ttft_ms != null && (
              <span style={{ display: 'inline-flex', alignItems: 'center', gap: 5 }}>
                <span style={{ width: 8, height: 8, borderRadius: 2, background: 'var(--info)', display: 'inline-block' }} />
                Prefill {fmtMs(prefillMs)}
              </span>
            )}
            {decodeMs > 0 && (
              <span style={{ display: 'inline-flex', alignItems: 'center', gap: 5 }}>
                <span style={{ width: 8, height: 8, borderRadius: 2, background: 'var(--brand)', display: 'inline-block' }} />
                {record.is_stream ? 'Decode' : 'Body'} {fmtMs(decodeMs)}
              </span>
            )}
          </div>
        </div>
      )}

      {/* Token & Cache Breakdown */}
      <div style={{ background: 'var(--surface-2)', border: '1px solid var(--border)', borderRadius: 'var(--r-md)', padding: '12px 14px', marginBottom: 14 }}>
        <div style={{ fontSize: 12, fontWeight: 500, color: 'var(--ink-2)', marginBottom: 8 }}>Token &amp; Cache Breakdown</div>
        <div style={{ display: 'grid', gridTemplateColumns: 'repeat(4, minmax(0, 1fr))', gap: 8, fontFamily: 'var(--font-mono)', fontSize: 12 }}>
          <div><div style={{ fontSize: 11, color: 'var(--muted)' }}>Input</div><div style={{ fontWeight: 600 }}>{record.input_tokens.toLocaleString()}</div></div>
          <div><div style={{ fontSize: 11, color: 'var(--muted)' }}>Output</div><div style={{ fontWeight: 600 }}>{record.output_tokens.toLocaleString()}</div></div>
          <div><div style={{ fontSize: 11, color: 'var(--muted)' }}>Cache Read</div><div style={{ fontWeight: 600, color: cacheRead > 0 ? 'var(--ok)' : undefined }}>{cacheRead.toLocaleString()}</div></div>
          <div><div style={{ fontSize: 11, color: 'var(--muted)' }}>Cache Write</div><div style={{ fontWeight: 600 }}>{cacheWrite.toLocaleString()}</div></div>
        </div>
      </div>

      {/* Upstream Error Diagnostics */}
      {(record.error_message || record.provider_error_body) && (
        <div style={{ background: 'var(--err-soft)', border: '1px solid var(--err)', borderRadius: 'var(--r-md)', padding: '12px 14px', marginBottom: 14 }}>
          <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8, marginBottom: 8 }}>
            <span style={{ fontSize: 12, fontWeight: 600, color: 'var(--err)' }}>
              Upstream Error Diagnostics · {record.status_code ?? record.status}
            </span>
            {record.provider_error_body && (
              <CopyButton value={formatErrorBody(record.provider_error_body)} label="Copy JSON" />
            )}
          </div>
          {record.error_message && (
            <div style={{ fontSize: 12, color: 'var(--err)', marginBottom: record.provider_error_body ? 8 : 0, fontWeight: 500 }}>
              {record.error_message}
            </div>
          )}
          {record.provider_error_body && (
            <pre style={{
              background: 'var(--surface)', border: '1px solid var(--border)',
              borderRadius: 'var(--r-sm)', padding: '10px 12px',
              fontSize: 11, fontFamily: 'var(--font-mono)',
              whiteSpace: 'pre-wrap', wordBreak: 'break-all', margin: 0,
              maxHeight: 220, overflowY: 'auto',
            }}>
              {formatErrorBody(record.provider_error_body)}
            </pre>
          )}
        </div>
      )}

      {/* Structured metadata */}
      <div className="card" style={{ marginBottom: 16, overflow: 'hidden' }}>
        {metaRows.map(([label, display, copyVal], idx) => (
          <div
            key={label}
            style={{
              display: 'flex', alignItems: 'flex-start', justifyContent: 'space-between', gap: 10,
              padding: '8px 12px', fontSize: 12,
              borderBottom: idx < metaRows.length - 1 ? '1px solid var(--divider)' : undefined,
            }}
          >
            <span style={{ color: 'var(--muted)', width: 112, flexShrink: 0 }}>{label}</span>
            {label === 'session_key' && record.session_key ? (
              <button
                type="button"
                onClick={handleSessionFilter}
                style={{
                  fontFamily: 'var(--font-mono)', fontSize: 11.5, color: 'var(--brand-ink)',
                  wordBreak: 'break-all', textAlign: 'right', flex: 1, textDecoration: 'underline',
                }}
              >
                {display}
              </button>
            ) : (
              <span style={{ fontFamily: 'var(--font-mono)', fontSize: 11.5, wordBreak: 'break-all', textAlign: 'right', flex: 1 }}>
                {display}
              </span>
            )}
            {copyVal && <CopyButton value={copyVal} />}
          </div>
        ))}
      </div>

      {/* Action Footer */}
      <div style={{ display: 'flex', flexWrap: 'wrap', gap: 8 }}>
        <button
          type="button"
          className="btn btn-primary btn-sm"
          onClick={() => {
            void navigator.clipboard.writeText(diagPayload).then(() => {
              setDiagCopied(true)
              setTimeout(() => setDiagCopied(false), 1400)
            })
          }}
        >
          <Icon name={diagCopied ? 'check' : 'copy'} size={13} />
          {diagCopied ? 'Diagnostics Copied' : 'Copy Diagnostics'}
        </button>
        {record.session_key && (
          <button type="button" className="btn btn-sm" onClick={handleSessionFilter}>
            <Icon name="filter" size={13} /> Filter Session
          </button>
        )}
        {record.request_id && (
          <button
            type="button"
            className="btn btn-sm"
            onClick={() => {
              onClose()
              void navigate(`/logs?q=${encodeURIComponent(record.request_id ?? '')}`)
            }}
          >
            <Icon name="list" size={13} /> View Logs
          </button>
        )}
      </div>
    </Drawer>
  )
}
