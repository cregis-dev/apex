import { useState } from 'react'
import { useQuery } from '@tanstack/react-query'
import Modal from './Modal.tsx'
import Icon from './Icon.tsx'
import { api } from '../lib/api.ts'
import type { AdminTeam, LimitPolicy, RateLimit, TeamPeriodUsage } from '../lib/types.ts'

function fmt(n: number | null | undefined): string {
  if (n == null) return '—'
  if (n >= 1_000_000_000) return `${(n / 1_000_000_000).toFixed(1)}B`
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`
  return String(n)
}

function parseNonNegInt(value: string): number | null {
  const trimmed = value.trim()
  if (!trimmed) return null
  const n = Number(trimmed)
  if (!Number.isFinite(n) || n < 0) return null
  return Math.floor(n)
}

function niceCeil(n: number): number {
  if (n <= 0) return 0
  const pow = 10 ** Math.floor(Math.log10(n))
  const f = n / pow
  const nice = f <= 1 ? 1 : f <= 2 ? 2 : f <= 5 ? 5 : 10
  return nice * pow
}

function SuggestLink({ value, onUse }: { value: number; onUse: () => void }) {
  return (
    <button
      type="button"
      onClick={onUse}
      title="Fill with the suggested value"
      style={{
        marginTop: 4, padding: 0, fontSize: 11, color: 'var(--brand-ink)',
        display: 'inline-flex', alignItems: 'center', gap: 4,
        background: 'none', border: 'none', cursor: 'pointer',
      }}
    >
      <Icon name="zap" size={11} /> Use {value.toLocaleString()}
    </button>
  )
}

interface RateLimitEditorSubmit {
  limit_policy: string | null
  rate_limit: RateLimit | null
}

interface RateLimitEditorProps {
  team: AdminTeam
  policies?: LimitPolicy[]
  defaultPolicy?: string | null
  groupBindings?: Record<string, string>
  periodUsage?: TeamPeriodUsage
  busy: boolean
  error?: string
  onCancel: () => void
  onSubmit: (payload: RateLimitEditorSubmit) => void
}

export default function RateLimitEditor({
  team,
  policies = [],
  defaultPolicy = null,
  groupBindings = {},
  periodUsage,
  busy,
  error,
  onCancel,
  onSubmit,
}: RateLimitEditorProps) {
  const initial = team.policy.rate_limit
  const [limitPolicy, setLimitPolicy] = useState(team.policy.limit_policy ?? '')
  const [rpm, setRpm] = useState(initial?.rpm != null ? String(initial.rpm) : '')
  const [tpm, setTpm] = useState(initial?.tpm != null ? String(initial.tpm) : '')
  const [rpd, setRpd] = useState(initial?.rpd != null ? String(initial.rpd) : '')
  const [tpd, setTpd] = useState(initial?.tpd != null ? String(initial.tpd) : '')
  const [rpmo, setRpmo] = useState(initial?.rpmo != null ? String(initial.rpmo) : '')
  const [tpmo, setTpmo] = useState(initial?.tpmo != null ? String(initial.tpmo) : '')

  const { data: ref, isLoading: refLoading } = useQuery({
    queryKey: ['analytics', '24h', team.id],
    queryFn: () => api.analytics({ range: '24h', team_id: team.id }),
    staleTime: 60_000,
  })
  const points = ref?.trend.points ?? []
  const totalReq = ref?.overview.total_requests ?? 0
  const totalTok = ref?.overview.total_tokens ?? 0
  const peakReq = points.reduce((m, p) => Math.max(m, p.requests), 0)
  const peakTok = points.reduce((m, p) => Math.max(m, p.total_tokens), 0)
  const hasData = totalReq > 0
  const suggestRpm = peakReq > 0 ? niceCeil(Math.max((peakReq / 60) * 3, 10)) : null
  const suggestTpm = peakTok > 0 ? niceCeil(Math.max((peakTok / 60) * 3, 1000)) : null

  const grp = team.group?.trim() ?? ''
  const inheritedName = (grp && groupBindings[grp]) || defaultPolicy || null
  const activePolicyName = limitPolicy || inheritedName
  const activePolicy = activePolicyName ? policies.find((p) => p.name === activePolicyName) : undefined

  const fields = [rpm, tpm, rpd, tpd, rpmo, tpmo]
  const parsed = fields.map(parseNonNegInt)
  const anyInvalid = fields.some((raw, idx) => raw.trim() !== '' && parsed[idx] == null)
  const [rpmN, tpmN, rpdN, tpdN, rpmoN, tpmoN] = parsed
  const hasOverride = parsed.some((v) => v != null && v > 0)

  function handleSave() {
    onSubmit({
      limit_policy: limitPolicy.trim() || null,
      rate_limit: hasOverride
        ? {
            rpm: rpmN && rpmN > 0 ? rpmN : null,
            tpm: tpmN && tpmN > 0 ? tpmN : null,
            rpd: rpdN && rpdN > 0 ? rpdN : null,
            tpd: tpdN && tpdN > 0 ? tpdN : null,
            rpmo: rpmoN && rpmoN > 0 ? rpmoN : null,
            tpmo: tpmoN && tpmoN > 0 ? tpmoN : null,
          }
        : null,
    })
  }

  return (
    <Modal
      open
      onClose={busy ? () => {} : onCancel}
      title={`Policy & limits · ${team.id}`}
      width={540}
      footer={
        <>
          {(team.policy.limit_policy || initial) && (
            <button
              className="btn btn-sm"
              style={{ marginRight: 'auto', color: 'var(--err)' }}
              disabled={busy}
              onClick={() => onSubmit({ limit_policy: null, rate_limit: null })}
            >
              Reset to inherited
            </button>
          )}
          <button className="btn btn-sm" onClick={onCancel} disabled={busy}>Cancel</button>
          <button
            className="btn btn-primary btn-sm"
            disabled={busy || anyInvalid}
            onClick={handleSave}
          >
            {busy ? <span className="spinner" style={{ width: 12, height: 12 }} /> : null}
            Save
          </button>
        </>
      }
    >
      {error && (
        <div style={{ padding: '8px 12px', marginBottom: 14, borderRadius: 'var(--r-sm)', background: 'var(--err-soft)', color: 'var(--err)', fontSize: 13 }}>
          {error}
        </div>
      )}

      {/* Traffic & quota summary */}
      <div style={{
        marginBottom: 16, padding: '10px 12px',
        background: 'var(--surface-2)', border: '1px solid var(--border)',
        borderRadius: 'var(--r-md)', fontSize: 12,
      }}>
        <div style={{ display: 'flex', alignItems: 'center', gap: 6, color: 'var(--muted)', fontWeight: 500, marginBottom: 6 }}>
          <Icon name="activity" size={13} /> Usage snapshot
        </div>
        <div style={{ display: 'grid', gap: 4 }}>
          {periodUsage && (
            <>
              <div style={{ display: 'flex', justifyContent: 'space-between' }}>
                <span style={{ color: 'var(--muted)' }}>Today</span>
                <span className="mono" style={{ color: 'var(--ink-2)' }}>
                  {periodUsage.day_requests.toLocaleString()} req · {fmt(periodUsage.day_tokens)} tok
                </span>
              </div>
              <div style={{ display: 'flex', justifyContent: 'space-between' }}>
                <span style={{ color: 'var(--muted)' }}>This month</span>
                <span className="mono" style={{ color: 'var(--ink-2)' }}>
                  {periodUsage.month_requests.toLocaleString()} req · {fmt(periodUsage.month_tokens)} tok
                </span>
              </div>
            </>
          )}
          {refLoading ? (
            <div style={{ color: 'var(--muted)' }}>Loading last 24h peak…</div>
          ) : hasData ? (
            <div style={{ display: 'flex', justifyContent: 'space-between' }}>
              <span style={{ color: 'var(--muted)' }}>Last 24h total</span>
              <span className="mono" style={{ color: 'var(--ink-2)' }}>
                {totalReq.toLocaleString()} req · {fmt(totalTok)} tok
              </span>
            </div>
          ) : (
            <div style={{ color: 'var(--muted)' }}>No traffic recorded in the last 24h.</div>
          )}
        </div>
      </div>

      {/* Policy selector */}
      <div style={{ marginBottom: 16 }}>
        <div style={{ fontSize: 12, fontWeight: 500, color: 'var(--ink-2)', marginBottom: 6 }}>
          Bound policy
        </div>
        <select
          className="select"
          value={limitPolicy}
          onChange={(e) => setLimitPolicy(e.target.value)}
          style={{ width: '100%' }}
        >
          <option value="">
            {inheritedName ? `Inherit (${inheritedName})` : 'Inherit (none)'}
          </option>
          {policies.map((p) => (
            <option key={p.name} value={p.name}>
              {p.name} {p.mode === 'warn' ? '[warn]' : ''}{p.description ? ` — ${p.description}` : ''}
            </option>
          ))}
        </select>
        {activePolicy && (
          <div style={{ marginTop: 6, fontSize: 11, color: 'var(--muted)', fontFamily: 'var(--font-mono)' }}>
            Base ({activePolicy.mode}): RPM {fmt(activePolicy.rpm)} · TPM {fmt(activePolicy.tpm)} · RPD {fmt(activePolicy.rpd)} · TPD {fmt(activePolicy.tpd)} · RPMo {fmt(activePolicy.rpmo)} · TPMo {fmt(activePolicy.tpmo)}
          </div>
        )}
      </div>

      {/* Optional inline overrides */}
      <div style={{ fontSize: 12, fontWeight: 500, color: 'var(--ink-2)', marginBottom: 8 }}>
        Per-user overrides <span style={{ fontWeight: 400, color: 'var(--muted)' }}>(leave blank to inherit from policy)</span>
      </div>
      <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 10 }}>
        <div>
          <div style={{ fontSize: 11, color: 'var(--muted)', marginBottom: 4 }}>RPM (req / min)</div>
          <input className="input" value={rpm} onChange={(e) => setRpm(e.target.value)} placeholder={fmt(activePolicy?.rpm)} inputMode="numeric" style={{ width: '100%' }} />
          {suggestRpm != null && <SuggestLink value={suggestRpm} onUse={() => setRpm(String(suggestRpm))} />}
        </div>
        <div>
          <div style={{ fontSize: 11, color: 'var(--muted)', marginBottom: 4 }}>TPM (tokens / min)</div>
          <input className="input" value={tpm} onChange={(e) => setTpm(e.target.value)} placeholder={fmt(activePolicy?.tpm)} inputMode="numeric" style={{ width: '100%' }} />
          {suggestTpm != null && <SuggestLink value={suggestTpm} onUse={() => setTpm(String(suggestTpm))} />}
        </div>
        <div>
          <div style={{ fontSize: 11, color: 'var(--muted)', marginBottom: 4 }}>RPD (req / day)</div>
          <input className="input" value={rpd} onChange={(e) => setRpd(e.target.value)} placeholder={fmt(activePolicy?.rpd)} inputMode="numeric" style={{ width: '100%' }} />
        </div>
        <div>
          <div style={{ fontSize: 11, color: 'var(--muted)', marginBottom: 4 }}>TPD (tokens / day)</div>
          <input className="input" value={tpd} onChange={(e) => setTpd(e.target.value)} placeholder={fmt(activePolicy?.tpd)} inputMode="numeric" style={{ width: '100%' }} />
        </div>
        <div>
          <div style={{ fontSize: 11, color: 'var(--muted)', marginBottom: 4 }}>RPMo (req / month)</div>
          <input className="input" value={rpmo} onChange={(e) => setRpmo(e.target.value)} placeholder={fmt(activePolicy?.rpmo)} inputMode="numeric" style={{ width: '100%' }} />
        </div>
        <div>
          <div style={{ fontSize: 11, color: 'var(--muted)', marginBottom: 4 }}>TPMo (tokens / month)</div>
          <input className="input" value={tpmo} onChange={(e) => setTpmo(e.target.value)} placeholder={fmt(activePolicy?.tpmo)} inputMode="numeric" style={{ width: '100%' }} />
        </div>
      </div>
    </Modal>
  )
}
