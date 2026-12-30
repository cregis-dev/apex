import { useEffect, useMemo, useState } from 'react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import Topbar from '../components/Topbar.tsx'
import Empty from '../components/Empty.tsx'
import Icon from '../components/Icon.tsx'
import Modal from '../components/Modal.tsx'
import ConfirmDialog from '../components/ConfirmDialog.tsx'
import PageHeader from '../components/PageHeader.tsx'
import SegmentedControl from '../components/SegmentedControl.tsx'
import { TableSkeleton } from '../components/Skeleton.tsx'
import RateLimitEditor from '../components/RateLimitEditor.tsx'
import { useToast } from '../components/Toast.tsx'
import { api, errorMessage } from '../lib/api.ts'
import type {
  AdminTeam,
  EffectiveLimit,
  LimitPolicy,
  LimitPolicyMode,
  LimitSimulationResult,
  RateLimit,
} from '../lib/types.ts'

const WARN_INK = 'var(--warn-ink)'

type TabKey = 'policies' | 'bindings' | 'quotas'

function fmt(n: number | null | undefined): string {
  if (n == null) return '—'
  if (n >= 1_000_000_000) return `${(n / 1_000_000_000).toFixed(1)}B`
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`
  return String(n)
}

const RESERVED_POLICY_NAMES = new Set(['bindings', 'init-templates', 'simulate'])
const I32_MAX = 2_147_483_647

function parseStrictNonNegInt(
  s: string,
  max?: number,
): { ok: true; value: number | null } | { ok: false } {
  const t = s.trim()
  if (!t) return { ok: true, value: null }
  if (!/^\d+$/.test(t)) return { ok: false }
  const n = Number(t)
  if (!Number.isSafeInteger(n) || n < 0) return { ok: false }
  if (max != null && n > max) return { ok: false }
  return { ok: true, value: n }
}

function QuotaBar({ used, limit }: { used: number; limit: number | null | undefined }) {
  if (!limit || limit <= 0) {
    return <span style={{ fontFamily: 'var(--font-mono)', fontSize: 12, color: 'var(--muted)' }}>{fmt(used)}</span>
  }
  const pct = Math.min(100, (used / limit) * 100)
  const color = pct > 90 ? 'var(--err)' : pct > 70 ? 'var(--warn)' : 'var(--brand)'
  return (
    <div style={{ minWidth: 110 }}>
      <div style={{ display: 'flex', justifyContent: 'space-between', fontSize: 11, fontFamily: 'var(--font-mono)', marginBottom: 3 }}>
        <span style={{ color: 'var(--ink-2)' }}>{fmt(used)}</span>
        <span style={{ color: 'var(--muted)' }}>/ {fmt(limit)}</span>
      </div>
      <div style={{ height: 4, background: 'var(--surface-2)', borderRadius: 2, overflow: 'hidden' }}>
        <div style={{ width: `${pct}%`, height: '100%', background: color, borderRadius: 2 }} />
      </div>
    </div>
  )
}

function Stat({ label, value, sub, accent }: { label: string; value: string; sub?: string; accent?: string }) {
  return (
    <div className="card" style={{ padding: '16px 18px' }}>
      <div style={{ fontSize: 12, color: 'var(--muted)', marginBottom: 8 }}>{label}</div>
      <div style={{ fontSize: 24, fontWeight: 600, letterSpacing: '-0.02em', color: accent ?? 'var(--ink)' }}>{value}</div>
      {sub && <div style={{ fontSize: 12, color: 'var(--muted)', marginTop: 4 }}>{sub}</div>}
    </div>
  )
}

function ModeBadge({ mode }: { mode: LimitPolicyMode }) {
  const isWarn = mode === 'warn'
  return (
    <span
      className="badge"
      style={{
        background: isWarn ? 'var(--warn-soft)' : 'var(--ok-soft)',
        color: isWarn ? WARN_INK : 'var(--ok)',
        borderColor: 'transparent',
        fontSize: 11,
      }}
    >
      {isWarn ? 'warn' : 'enforce'}
    </span>
  )
}

const SOURCE_LABEL: Record<EffectiveLimit['source'], string> = {
  none: 'none',
  custom: 'custom',
  user_policy: 'user',
  group_policy: 'team',
  default_policy: 'default',
  custom_override: 'override',
}

// ---------- Policy Editor Modal with 7-day dry-run simulator ----------

interface PolicyFormState {
  name: string
  description: string
  mode: LimitPolicyMode
  rpm: string
  tpm: string
  rpd: string
  tpd: string
  rpmo: string
  tpmo: string
}

function policyToForm(p?: LimitPolicy | null): PolicyFormState {
  return {
    name: p?.name ?? '',
    description: p?.description ?? '',
    mode: p?.mode ?? 'enforce',
    rpm: p?.rpm != null ? String(p.rpm) : '',
    tpm: p?.tpm != null ? String(p.tpm) : '',
    rpd: p?.rpd != null ? String(p.rpd) : '',
    tpd: p?.tpd != null ? String(p.tpd) : '',
    rpmo: p?.rpmo != null ? String(p.rpmo) : '',
    tpmo: p?.tpmo != null ? String(p.tpmo) : '',
  }
}

function PolicyEditorModal({
  open,
  mode,
  initial,
  templates,
  groups,
  busy,
  error,
  onCancel,
  onSubmit,
}: {
  open: boolean
  mode: 'create' | 'edit'
  initial: LimitPolicy | null
  templates: LimitPolicy[]
  groups: string[]
  busy: boolean
  error?: string
  onCancel: () => void
  onSubmit: (policy: LimitPolicy) => void
}) {
  const [form, setForm] = useState<PolicyFormState>(policyToForm(initial))
  const [simGroup, setSimGroup] = useState('')
  const [simResult, setSimResult] = useState<LimitSimulationResult | null>(null)
  const [simBusy, setSimBusy] = useState(false)
  const [simError, setSimError] = useState<string | undefined>()

  useEffect(() => {
    if (open) {
      setForm(policyToForm(initial))
      setSimGroup('')
      setSimResult(null)
      setSimError(undefined)
    }
  }, [open, initial])

  const parsedLimits = {
    rpm: parseStrictNonNegInt(form.rpm, I32_MAX),
    tpm: parseStrictNonNegInt(form.tpm, I32_MAX),
    rpd: parseStrictNonNegInt(form.rpd),
    tpd: parseStrictNonNegInt(form.tpd),
    rpmo: parseStrictNonNegInt(form.rpmo),
    tpmo: parseStrictNonNegInt(form.tpmo),
  }
  const anyLimitInvalid = Object.values(parsedLimits).some((r) => !r.ok)

  const buildNumbers = () => ({
    rpm: parsedLimits.rpm.ok ? parsedLimits.rpm.value : null,
    tpm: parsedLimits.tpm.ok ? parsedLimits.tpm.value : null,
    rpd: parsedLimits.rpd.ok ? parsedLimits.rpd.value : null,
    tpd: parsedLimits.tpd.ok ? parsedLimits.tpd.value : null,
    rpmo: parsedLimits.rpmo.ok ? parsedLimits.rpmo.value : null,
    tpmo: parsedLimits.tpmo.ok ? parsedLimits.tpmo.value : null,
  })

  async function runSimulation() {
    if (anyLimitInvalid) return
    setSimBusy(true)
    setSimError(undefined)
    try {
      const nums = buildNumbers()
      const res = await api.simulateLimitPolicy({
        ...nums,
        group: simGroup || undefined,
        days: 7,
      })
      setSimResult(res)
    } catch (err) {
      setSimError(errorMessage(err))
    } finally {
      setSimBusy(false)
    }
  }

  function applyTemplate(t: LimitPolicy) {
    setForm((f) => ({
      ...f,
      name: mode === 'create' && !f.name.trim() ? t.name : f.name,
      description: t.description ?? f.description,
      mode: t.mode,
      rpm: t.rpm != null ? String(t.rpm) : '',
      tpm: t.tpm != null ? String(t.tpm) : '',
      rpd: t.rpd != null ? String(t.rpd) : '',
      tpd: t.tpd != null ? String(t.tpd) : '',
      rpmo: t.rpmo != null ? String(t.rpmo) : '',
      tpmo: t.tpmo != null ? String(t.tpmo) : '',
    }))
    setSimResult(null)
  }

  const trimmedName = form.name.trim()
  const nameInvalidReason = mode === 'create'
    ? !trimmedName
      ? 'Name is required'
      : trimmedName.length > 64
        ? 'Name must be at most 64 characters'
        : trimmedName.includes('/')
          ? "Name must not contain '/'"
          : RESERVED_POLICY_NAMES.has(trimmedName)
            ? `Name "${trimmedName}" is reserved`
            : ''
    : ''
  const nameInvalid = mode === 'create' && nameInvalidReason !== ''

  return (
    <Modal
      open={open}
      onClose={busy ? () => {} : onCancel}
      title={mode === 'create' ? 'New limit policy' : `Edit policy · ${initial?.name ?? ''}`}
      width={640}
      footer={
        <>
          <button className="btn btn-sm" onClick={onCancel} disabled={busy}>Cancel</button>
          <button
            className="btn btn-primary btn-sm"
            disabled={busy || nameInvalid || anyLimitInvalid}
            onClick={() => onSubmit({
              name: trimmedName,
              description: form.description.trim() || null,
              mode: form.mode,
              ...buildNumbers(),
            })}
          >
            {busy ? <span className="spinner" style={{ width: 12, height: 12 }} /> : null}
            {mode === 'create' ? 'Create policy' : 'Save changes'}
          </button>
        </>
      }
    >
      {error && (
        <div style={{ padding: '8px 12px', marginBottom: 14, borderRadius: 'var(--r-sm)', background: 'var(--err-soft)', color: 'var(--err)', fontSize: 13 }}>
          {error}
        </div>
      )}

      {templates.length > 0 && (
        <div style={{ marginBottom: 14 }}>
          <div style={{ fontSize: 11, color: 'var(--muted)', marginBottom: 6 }}>Pre-fill from template</div>
          <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap' }}>
            {templates.map((t) => (
              <button key={t.name} type="button" className="btn btn-sm" onClick={() => applyTemplate(t)}>
                {t.name}
              </button>
            ))}
          </div>
        </div>
      )}

      <div style={{ display: 'grid', gridTemplateColumns: '1fr 140px', gap: 12, marginBottom: 12 }}>
        <div>
          <div style={{ fontSize: 12, fontWeight: 500, color: 'var(--ink-2)', marginBottom: 5 }}>Policy name</div>
          <input
            className="input"
            value={form.name}
            onChange={(e) => setForm((f) => ({ ...f, name: e.target.value }))}
            disabled={mode === 'edit'}
            placeholder="e.g. standard"
            style={{ width: '100%', borderColor: mode === 'create' && form.name && nameInvalid ? 'var(--err)' : undefined }}
          />
          {mode === 'create' && form.name && nameInvalid && (
            <div style={{ fontSize: 11.5, color: 'var(--err)', marginTop: 4 }}>{nameInvalidReason}</div>
          )}
        </div>
        <div>
          <div style={{ fontSize: 12, fontWeight: 500, color: 'var(--ink-2)', marginBottom: 5 }}>Mode</div>
          <select
            className="select"
            value={form.mode}
            onChange={(e) => setForm((f) => ({ ...f, mode: e.target.value as LimitPolicyMode }))}
            style={{ width: '100%' }}
          >
            <option value="enforce">Enforce (429)</option>
            <option value="warn">Warn (log only)</option>
          </select>
        </div>
      </div>

      <div style={{ marginBottom: 14 }}>
        <div style={{ fontSize: 12, fontWeight: 500, color: 'var(--ink-2)', marginBottom: 5 }}>Description</div>
        <input
          className="input"
          value={form.description}
          onChange={(e) => setForm((f) => ({ ...f, description: e.target.value }))}
          placeholder="Optional note about who should use this policy"
          style={{ width: '100%' }}
        />
      </div>

      <div style={{ display: 'grid', gap: 10, marginBottom: 16 }}>
        <div style={{ display: 'grid', gridTemplateColumns: '90px 1fr 1fr', gap: 10, alignItems: 'center' }}>
          <span style={{ fontSize: 12, fontWeight: 500, color: 'var(--muted)' }}>Per-Minute</span>
          <input className="input" value={form.rpm} onChange={(e) => setForm((f) => ({ ...f, rpm: e.target.value }))} placeholder="RPM (unlimited)" inputMode="numeric" style={{ borderColor: !parsedLimits.rpm.ok ? 'var(--err)' : undefined }} />
          <input className="input" value={form.tpm} onChange={(e) => setForm((f) => ({ ...f, tpm: e.target.value }))} placeholder="TPM (unlimited)" inputMode="numeric" style={{ borderColor: !parsedLimits.tpm.ok ? 'var(--err)' : undefined }} />
        </div>
        <div style={{ display: 'grid', gridTemplateColumns: '90px 1fr 1fr', gap: 10, alignItems: 'center' }}>
          <span style={{ fontSize: 12, fontWeight: 500, color: 'var(--muted)' }}>Daily</span>
          <input className="input" value={form.rpd} onChange={(e) => setForm((f) => ({ ...f, rpd: e.target.value }))} placeholder="RPD (unlimited)" inputMode="numeric" style={{ borderColor: !parsedLimits.rpd.ok ? 'var(--err)' : undefined }} />
          <input className="input" value={form.tpd} onChange={(e) => setForm((f) => ({ ...f, tpd: e.target.value }))} placeholder="TPD (unlimited)" inputMode="numeric" style={{ borderColor: !parsedLimits.tpd.ok ? 'var(--err)' : undefined }} />
        </div>
        <div style={{ display: 'grid', gridTemplateColumns: '90px 1fr 1fr', gap: 10, alignItems: 'center' }}>
          <span style={{ fontSize: 12, fontWeight: 500, color: 'var(--muted)' }}>Monthly</span>
          <input className="input" value={form.rpmo} onChange={(e) => setForm((f) => ({ ...f, rpmo: e.target.value }))} placeholder="RPMo (unlimited)" inputMode="numeric" style={{ borderColor: !parsedLimits.rpmo.ok ? 'var(--err)' : undefined }} />
          <input className="input" value={form.tpmo} onChange={(e) => setForm((f) => ({ ...f, tpmo: e.target.value }))} placeholder="TPMo (unlimited)" inputMode="numeric" style={{ borderColor: !parsedLimits.tpmo.ok ? 'var(--err)' : undefined }} />
        </div>
        {anyLimitInvalid && (
          <div style={{ fontSize: 11.5, color: 'var(--err)' }}>
            Limits must be non-negative whole numbers (RPM/TPM max 2,147,483,647). Leave blank for unlimited.
          </div>
        )}
      </div>

      {/* 7-day dry-run simulator */}
      <div style={{
        padding: '12px',
        background: 'var(--surface-2)',
        border: '1px solid var(--border)',
        borderRadius: 'var(--r-md)',
      }}>
        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8, marginBottom: simResult || simError ? 10 : 0 }}>
          <div style={{ fontSize: 12, fontWeight: 500, color: 'var(--ink-2)' }}>
            7-day dry-run simulation
          </div>
          <div style={{ display: 'flex', gap: 8, alignItems: 'center' }}>
            <select
              className="select btn-sm"
              value={simGroup}
              onChange={(e) => setSimGroup(e.target.value)}
              style={{ height: 28, fontSize: 12 }}
            >
              <option value="">All users</option>
              {groups.map((g) => <option key={g} value={g}>Team: {g}</option>)}
            </select>
            <button type="button" className="btn btn-sm" disabled={simBusy || anyLimitInvalid} onClick={() => void runSimulation()}>
              {simBusy ? <span className="spinner" style={{ width: 12, height: 12 }} /> : <Icon name="activity" size={12} />}
              Simulate (7d)
            </button>
          </div>
        </div>
        {simError && <div style={{ fontSize: 12, color: 'var(--err)' }}>{simError}</div>}
        {simResult && (
          <div style={{ fontSize: 12 }}>
            <div style={{ display: 'flex', gap: 14, flexWrap: 'wrap', marginBottom: simResult.affected_users.length > 0 ? 8 : 0, color: 'var(--ink-2)' }}>
              <span>Affected: <strong>{simResult.affected_users_count}</strong> / {simResult.evaluated_users}</span>
              <span>RPM hits: <strong className="mono">{simResult.rpm_hit_minutes}m</strong></span>
              <span>TPM hits: <strong className="mono">{simResult.tpm_hit_minutes}m</strong></span>
              <span>RPD hits: <strong className="mono">{simResult.rpd_hit_days}d</strong></span>
              <span>TPD hits: <strong className="mono">{simResult.tpd_hit_days}d</strong></span>
            </div>
            {simResult.affected_users.length > 0 && (
              <div style={{ maxHeight: 140, overflowY: 'auto', borderTop: '1px solid var(--border)', paddingTop: 6 }}>
                {simResult.affected_users.slice(0, 10).map((u) => (
                  <div key={u.team_id} style={{ display: 'flex', justifyContent: 'space-between', padding: '3px 0', fontFamily: 'var(--font-mono)', fontSize: 11 }}>
                    <span>{u.team_id}</span>
                    <span style={{ color: WARN_INK }}>
                      [{u.exceeded_dimensions.join(', ')}] · peak {u.peak_rpm}rpm / {fmt(u.peak_tpm)}tpm / {u.peak_rpd}rpd / {fmt(u.peak_tpd)}tpd
                    </span>
                  </div>
                ))}
              </div>
            )}
          </div>
        )}
      </div>
    </Modal>
  )
}

// ---------- Main Page ----------

export default function RateLimitsPage() {
  const qc = useQueryClient()
  const { push } = useToast()
  const [tab, setTab] = useState<TabKey>('policies')
  const [query, setQuery] = useState('')
  const [policyFilter, setPolicyFilter] = useState('')

  const [policyModalOpen, setPolicyModalOpen] = useState(false)
  const [policyModalMode, setPolicyModalMode] = useState<'create' | 'edit'>('create')
  const [editingPolicy, setEditingPolicy] = useState<LimitPolicy | null>(null)
  const [policyError, setPolicyError] = useState<string | undefined>()

  const [editorTeam, setEditorTeam] = useState<AdminTeam | null>(null)
  const [editorError, setEditorError] = useState<string | undefined>()
  const [confirmDeletePolicy, setConfirmDeletePolicy] = useState<LimitPolicy | null>(null)

  const { data: teamsData, isLoading: teamsLoading, error: teamsError, refetch: refetchTeams } = useQuery({
    queryKey: ['teams'],
    queryFn: api.teams,
  })
  const { data: policiesData, isLoading: policiesLoading, refetch: refetchPolicies } = useQuery({
    queryKey: ['limitPolicies'],
    queryFn: api.limitPolicies,
  })

  const invalidate = () => {
    void qc.invalidateQueries({ queryKey: ['teams'] })
    void qc.invalidateQueries({ queryKey: ['limitPolicies'] })
  }

  const initTemplatesMutation = useMutation({
    mutationFn: api.initLimitPolicyTemplates,
    onSuccess: (res) => {
      invalidate()
      push(
        res.added.length > 0
          ? `Added ${res.added.length} recommended policies`
          : 'All recommended policies already exist',
        'ok',
      )
    },
    onError: (err) => push(errorMessage(err), 'err'),
  })

  const createPolicyMutation = useMutation({
    mutationFn: api.createLimitPolicy,
    onSuccess: (p) => {
      invalidate()
      setPolicyModalOpen(false)
      push(`Policy "${p.name}" created`, 'ok')
    },
    onError: (err) => setPolicyError(errorMessage(err)),
  })

  const updatePolicyMutation = useMutation({
    mutationFn: ({ name, body }: { name: string; body: Partial<Omit<LimitPolicy, 'name'>> }) =>
      api.updateLimitPolicy(name, body),
    onSuccess: (p) => {
      invalidate()
      setPolicyModalOpen(false)
      push(`Policy "${p.name}" updated`, 'ok')
    },
    onError: (err) => setPolicyError(errorMessage(err)),
  })

  const deletePolicyMutation = useMutation({
    mutationFn: api.deleteLimitPolicy,
    onSuccess: (res) => {
      invalidate()
      setConfirmDeletePolicy(null)
      push(`Policy "${res.deleted}" deleted`, 'ok')
    },
    onError: (err) => {
      setConfirmDeletePolicy(null)
      push(errorMessage(err), 'err')
    },
  })

  const bindingsMutation = useMutation({
    mutationFn: api.updateLimitBindings,
    onSuccess: () => {
      invalidate()
      push('Policy bindings updated', 'ok')
    },
    onError: (err) => push(errorMessage(err), 'err'),
  })

  const saveTeamMutation = useMutation({
    mutationFn: ({ id, limit_policy, rate_limit }: { id: string; limit_policy: string | null; rate_limit: RateLimit | null }) =>
      api.updateTeam(id, { limit_policy, rate_limit }),
    onSuccess: (updated) => {
      invalidate()
      push(`Limits saved for "${updated.id}"`, 'ok')
      setEditorTeam(null)
    },
    onError: (err) => setEditorError(errorMessage(err)),
  })

  const teams = teamsData?.data ?? []
  const policies = policiesData?.policies ?? []
  const templates = policiesData?.templates ?? []
  const groupBindings = policiesData?.group_bindings ?? {}
  const defaultPolicy = policiesData?.default_policy ?? null
  const usageMap = policiesData?.usage ?? {}

  const groups = useMemo(() => {
    const map = new Map<string, number>()
    for (const t of teams) {
      const g = t.group?.trim()
      if (!g) continue
      map.set(g, (map.get(g) ?? 0) + 1)
    }
    return Array.from(map.entries()).sort((a, b) => a[0].localeCompare(b[0]))
  }, [teams])

  const groupNames = useMemo(() => groups.map(([g]) => g), [groups])

  const hasAnyLimit = (eff?: EffectiveLimit) =>
    !!eff && (eff.rpm != null || eff.tpm != null || eff.rpd != null || eff.tpd != null || eff.rpmo != null || eff.tpmo != null)

  const protectedCount = teams.filter((t) => hasAnyLimit(t.effective_limit)).length
  const activeUnprotected = teams.filter(
    (t) => !hasAnyLimit(t.effective_limit) && (usageMap[t.id]?.day_requests ?? 0) > 0,
  ).length
  const todayReqs = Object.values(usageMap).reduce((s, u) => s + u.day_requests, 0)
  const todayToks = Object.values(usageMap).reduce((s, u) => s + u.day_tokens, 0)
  const coverage = teams.length ? Math.round((protectedCount / teams.length) * 100) : 0

  const filteredTeams = useMemo(() => {
    const q = query.trim().toLowerCase()
    return teams
      .filter((t) => {
        if (q && !t.id.toLowerCase().includes(q) && !(t.group ?? '').toLowerCase().includes(q)) {
          return false
        }
        if (policyFilter === '__none__') return !hasAnyLimit(t.effective_limit)
        if (policyFilter && t.effective_limit?.policy_name !== policyFilter) return false
        return true
      })
      .sort((a, b) => (usageMap[b.id]?.day_requests ?? 0) - (usageMap[a.id]?.day_requests ?? 0))
  }, [teams, query, policyFilter, usageMap])

  const isLoading = teamsLoading || policiesLoading

  function bindingCountsFor(policyName: string): { users: number; groups: number } {
    const users = teams.filter((t) => t.policy.limit_policy === policyName).length
    const g = Object.values(groupBindings).filter((p) => p === policyName).length
    return { users, groups: g }
  }

  return (
    <>
      <Topbar
        breadcrumbs={[{ label: 'Access' }, { label: 'Policies & Limits' }]}
        actions={
          <div style={{ display: 'flex', gap: 8 }}>
            <button
              className="btn btn-sm"
              onClick={() => { void refetchTeams(); void refetchPolicies() }}
              title="Refresh"
            >
              <Icon name="refresh" size={13} /> Refresh
            </button>
            <button
              className="btn btn-sm"
              disabled={initTemplatesMutation.isPending}
              onClick={() => initTemplatesMutation.mutate()}
            >
              <Icon name="zap" size={13} /> Init Recommended
            </button>
            <button
              className="btn btn-primary btn-sm"
              onClick={() => {
                setPolicyError(undefined)
                setEditingPolicy(null)
                setPolicyModalMode('create')
                setPolicyModalOpen(true)
              }}
            >
              <Icon name="plus" size={13} /> New Policy
            </button>
          </div>
        }
      />
      <div className="page-pad">
        <PageHeader
          title="Policies & Limits"
          subtitle="Reusable rate-limit and daily/monthly quota policies. Inheritance: user override > user policy > team policy > global default."
        />

        {/* Summary KPI row */}
        <div className="dash-grid-4" style={{ marginBottom: 20 }}>
          <Stat
            label="Policies"
            value={String(policies.length)}
            sub={defaultPolicy ? `default: ${defaultPolicy}` : 'no global default'}
          />
          <Stat
            label="Protected users"
            value={`${protectedCount} / ${teams.length}`}
            sub={`${coverage}% coverage`}
          />
          <Stat
            label="Unprotected active"
            value={String(activeUnprotected)}
            sub="active today with no limit"
            accent={activeUnprotected > 0 ? WARN_INK : undefined}
          />
          <Stat
            label="Today's usage"
            value={todayReqs.toLocaleString()}
            sub={`${fmt(todayToks)} tokens`}
          />
        </div>

        {/* Tabs */}
        <div style={{ marginBottom: 16 }}>
          <SegmentedControl
            ariaLabel="Policies and limits view"
            value={tab}
            onChange={setTab}
            options={[
              { value: 'policies', label: `Policies (${policies.length})` },
              { value: 'bindings', label: 'Team & Default Bindings' },
              { value: 'quotas', label: `User Quotas (${teams.length})` },
            ]}
          />
        </div>

        {isLoading && <TableSkeleton rows={6} />}

        {teamsError && (
          <div style={{ padding: '12px 16px', background: 'var(--err-soft)', color: 'var(--err)', borderRadius: 'var(--r-md)', fontSize: 13 }}>
            Failed to load policies &amp; limits.
          </div>
        )}

        {/* Tab 1: Policies */}
        {!isLoading && !teamsError && tab === 'policies' && (
          policies.length === 0 ? (
            <Empty
              icon="gauge"
              title="No limit policies configured"
              sub='Click "Init Recommended" to add 5 traffic-calibrated templates (light, standard, heavy, service-cloud, service-inhouse), or create a custom policy.'
            />
          ) : (
            <div className="card" style={{ overflow: 'hidden' }}>
              <div className="table-wrap">
              <table className="table">
                <thead>
                  <tr>
                    <th>Policy</th>
                    <th>Mode</th>
                    <th style={{ textAlign: 'right' }}>RPM / TPM</th>
                    <th style={{ textAlign: 'right' }}>Daily (RPD / TPD)</th>
                    <th style={{ textAlign: 'right' }}>Monthly (RPMo / TPMo)</th>
                    <th style={{ textAlign: 'right' }}>Bindings</th>
                    <th style={{ width: 92, textAlign: 'right' }}>Actions</th>
                  </tr>
                </thead>
                <tbody>
                  {policies.map((p) => {
                    const counts = bindingCountsFor(p.name)
                    const isDefault = defaultPolicy === p.name
                    return (
                      <tr key={p.name} className="row-hover">
                        <td>
                          <div style={{ fontWeight: 500, display: 'flex', alignItems: 'center', gap: 6 }}>
                            {p.name}
                            {isDefault && <span className="badge" style={{ fontSize: 10 }}>default</span>}
                          </div>
                          {p.description && (
                            <div style={{ fontSize: 11, color: 'var(--muted)', marginTop: 2 }}>{p.description}</div>
                          )}
                        </td>
                        <td><ModeBadge mode={p.mode} /></td>
                        <td style={{ textAlign: 'right', fontFamily: 'var(--font-mono)', fontSize: 12 }}>
                          {fmt(p.rpm)} / {fmt(p.tpm)}
                        </td>
                        <td style={{ textAlign: 'right', fontFamily: 'var(--font-mono)', fontSize: 12 }}>
                          {fmt(p.rpd)} / {fmt(p.tpd)}
                        </td>
                        <td style={{ textAlign: 'right', fontFamily: 'var(--font-mono)', fontSize: 12 }}>
                          {fmt(p.rpmo)} / {fmt(p.tpmo)}
                        </td>
                        <td style={{ textAlign: 'right', fontSize: 12, color: 'var(--muted)' }}>
                          {counts.users}u · {counts.groups}t
                        </td>
                        <td style={{ textAlign: 'right' }}>
                          <div style={{ display: 'inline-flex', gap: 4 }}>
                            <button
                              className="btn btn-ghost btn-sm"
                              title="Edit policy"
                              onClick={() => {
                                setPolicyError(undefined)
                                setEditingPolicy(p)
                                setPolicyModalMode('edit')
                                setPolicyModalOpen(true)
                              }}
                              style={{ padding: '0 8px' }}
                            >
                              <Icon name="edit" size={13} />
                            </button>
                            <button
                              className="btn btn-ghost btn-sm"
                              title="Delete policy"
                              disabled={deletePolicyMutation.isPending}
                              onClick={() => setConfirmDeletePolicy(p)}
                              style={{ padding: '0 8px', color: 'var(--err)' }}
                            >
                              <Icon name="trash" size={13} />
                            </button>
                          </div>
                        </td>
                      </tr>
                    )
                  })}
                </tbody>
              </table>
              </div>
            </div>
          )
        )}

        {/* Tab 2: Team & Default Bindings */}
        {!isLoading && !teamsError && tab === 'bindings' && (
          <div style={{ display: 'grid', gap: 16 }}>
            <div className="card" style={{ padding: '16px 20px', display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 16, flexWrap: 'wrap' }}>
              <div>
                <div style={{ fontWeight: 500, fontSize: 14 }}>Global default policy</div>
                <div style={{ fontSize: 12, color: 'var(--muted)', marginTop: 2 }}>
                  Applies automatically to any user without an explicit user or team policy binding.
                </div>
              </div>
              <select
                className="select"
                value={defaultPolicy ?? ''}
                disabled={bindingsMutation.isPending}
                onChange={(e) => bindingsMutation.mutate({ default_policy: e.target.value || null })}
                style={{ minWidth: 220 }}
              >
                <option value="">None (unlimited fallback)</option>
                {policies.map((p) => (
                  <option key={p.name} value={p.name}>{p.name} ({p.mode})</option>
                ))}
              </select>
            </div>

            <div className="card">
              <div style={{ padding: '12px 16px', borderBottom: '1px solid var(--border)', fontWeight: 500, fontSize: 13 }}>
                Team (group) default policies
              </div>
              {groups.length === 0 ? (
                <Empty icon="users" title="No teams found" sub="Assign teams to users on the Users page first." />
              ) : (
                <table className="table">
                  <thead>
                    <tr>
                      <th>Team</th>
                      <th style={{ textAlign: 'right' }}>Users</th>
                      <th style={{ width: 260 }}>Assigned policy</th>
                    </tr>
                  </thead>
                  <tbody>
                    {groups.map(([group, count]) => (
                      <tr key={group} className="row-hover">
                        <td style={{ fontWeight: 500 }}>{group}</td>
                        <td style={{ textAlign: 'right', fontFamily: 'var(--font-mono)', fontSize: 12 }}>{count}</td>
                        <td>
                          <select
                            className="select btn-sm"
                            value={groupBindings[group] ?? ''}
                            disabled={bindingsMutation.isPending}
                            onChange={(e) =>
                              bindingsMutation.mutate({
                                group_bindings: { [group]: e.target.value || null },
                              })
                            }
                            style={{ width: '100%' }}
                          >
                            <option value="">
                              {defaultPolicy ? `Inherit default (${defaultPolicy})` : 'None'}
                            </option>
                            {policies.map((p) => (
                              <option key={p.name} value={p.name}>{p.name} ({p.mode})</option>
                            ))}
                          </select>
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}
            </div>
          </div>
        )}

        {/* Tab 3: User Quotas */}
        {!isLoading && !teamsError && tab === 'quotas' && (
          <>
            <div style={{ display: 'flex', gap: 10, justifyContent: 'flex-end', marginBottom: 12, flexWrap: 'wrap' }}>
              <select
                className="select btn-sm"
                value={policyFilter}
                onChange={(e) => setPolicyFilter(e.target.value)}
                style={{ height: 30, fontSize: 12 }}
              >
                <option value="">All policies</option>
                <option value="__none__">Unprotected only</option>
                {policies.map((p) => <option key={p.name} value={p.name}>{p.name}</option>)}
              </select>
              <input
                className="input"
                placeholder="Filter users or teams…"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                style={{ width: 240, height: 30, fontSize: 12 }}
              />
            </div>

            <div className="card" style={{ overflow: 'hidden' }}>
              <div className="table-wrap">
              <table className="table">
                <thead>
                  <tr>
                    <th>User</th>
                    <th>Effective policy</th>
                    <th style={{ textAlign: 'right' }}>RPM / TPM</th>
                    <th>Today req</th>
                    <th>Today tokens</th>
                    <th>Month tokens</th>
                    <th style={{ width: 52 }} />
                  </tr>
                </thead>
                <tbody>
                  {filteredTeams.map((team) => {
                    const eff = team.effective_limit
                    const u = usageMap[team.id]
                    return (
                      <tr key={team.id} className="row-hover">
                        <td>
                          <div style={{ fontWeight: 500 }}>{team.id}</div>
                          {team.group && <div style={{ fontSize: 11, color: 'var(--muted)' }}>{team.group}</div>}
                        </td>
                        <td>
                          {hasAnyLimit(eff) ? (
                            <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
                              <span className="badge" style={{ fontSize: 11 }}>
                                {eff?.policy_name ?? 'custom'}
                              </span>
                              <span style={{ fontSize: 11, color: 'var(--muted)' }}>
                                {SOURCE_LABEL[eff!.source]}
                              </span>
                              {eff?.mode === 'warn' && <ModeBadge mode="warn" />}
                            </div>
                          ) : (
                            <span style={{ fontSize: 12, color: (u?.day_requests ?? 0) > 0 ? WARN_INK : 'var(--muted)' }}>
                              unlimited
                            </span>
                          )}
                        </td>
                        <td style={{ textAlign: 'right', fontFamily: 'var(--font-mono)', fontSize: 12 }}>
                          {fmt(eff?.rpm)} / {fmt(eff?.tpm)}
                        </td>
                        <td><QuotaBar used={u?.day_requests ?? 0} limit={eff?.rpd} /></td>
                        <td><QuotaBar used={u?.day_tokens ?? 0} limit={eff?.tpd} /></td>
                        <td><QuotaBar used={u?.month_tokens ?? 0} limit={eff?.tpmo} /></td>
                        <td style={{ textAlign: 'right' }}>
                          <button
                            className="btn btn-ghost btn-sm"
                            title="Edit user policy & overrides"
                            onClick={() => { setEditorError(undefined); setEditorTeam(team) }}
                            style={{ padding: '0 8px' }}
                          >
                            <Icon name="edit" size={13} />
                          </button>
                        </td>
                      </tr>
                    )
                  })}
                </tbody>
              </table>
              </div>
            </div>
          </>
        )}
      </div>

      <PolicyEditorModal
        open={policyModalOpen}
        mode={policyModalMode}
        initial={editingPolicy}
        templates={templates}
        groups={groupNames}
        busy={createPolicyMutation.isPending || updatePolicyMutation.isPending}
        error={policyError}
        onCancel={() => setPolicyModalOpen(false)}
        onSubmit={(p) => {
          setPolicyError(undefined)
          if (policyModalMode === 'create') {
            createPolicyMutation.mutate(p)
          } else {
            const { name, ...body } = p
            updatePolicyMutation.mutate({ name, body })
          }
        }}
      />

      {editorTeam && (
        <RateLimitEditor
          key={editorTeam.id}
          team={editorTeam}
          policies={policies}
          defaultPolicy={defaultPolicy}
          groupBindings={groupBindings}
          periodUsage={usageMap[editorTeam.id]}
          busy={saveTeamMutation.isPending}
          error={editorError}
          onCancel={() => setEditorTeam(null)}
          onSubmit={(payload) => {
            setEditorError(undefined)
            saveTeamMutation.mutate({ id: editorTeam.id, ...payload })
          }}
        />
      )}

      <ConfirmDialog
        open={confirmDeletePolicy != null}
        title={`Delete policy "${confirmDeletePolicy?.name ?? ''}"?`}
        description="This removes the policy permanently. Policies currently bound to users, teams, or the global default cannot be deleted until unbound."
        confirmLabel="Delete policy"
        danger
        busy={deletePolicyMutation.isPending}
        onCancel={() => setConfirmDeletePolicy(null)}
        onConfirm={() => {
          if (confirmDeletePolicy) {
            deletePolicyMutation.mutate(confirmDeletePolicy.name)
          }
        }}
      />
    </>
  )
}
