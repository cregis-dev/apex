import { useEffect, useMemo, useRef, useState } from 'react'
import Icon from './Icon.tsx'
import SegmentedControl from './SegmentedControl.tsx'
import type { TimeRange, FilterOptions } from '../lib/types.ts'

const RANGE_OPTIONS: { label: string; value: TimeRange }[] = [
  { label: '1h', value: '1h' },
  { label: '24h', value: '24h' },
  { label: '7d', value: '7d' },
  { label: '30d', value: '30d' },
]

const STATUS_OPTIONS: { label: string; value: string }[] = [
  { label: 'Success', value: 'success' },
  { label: 'Error', value: 'error' },
  { label: 'Fallback success', value: 'fallback_success' },
  { label: 'Fallback error', value: 'fallback_error' },
]

export interface FilterValues {
  range: TimeRange
  group: string
  team_id: string
  router: string
  channel: string
  model: string
  client: string
  status: string
}

export const DEFAULT_FILTERS: FilterValues = {
  range: '24h',
  group: '',
  team_id: '',
  router: '',
  channel: '',
  model: '',
  client: '',
  status: '',
}

export interface FiltersBarProps {
  values: FilterValues
  options: FilterOptions | undefined
  onChange: (next: FilterValues) => void
  showStatus?: boolean
  showRange?: boolean
}

export function RangePicker({
  value,
  onChange,
}: {
  value: TimeRange
  onChange: (r: TimeRange) => void
}) {
  return (
    <SegmentedControl
      ariaLabel="Time range"
      value={value}
      onChange={onChange}
      options={RANGE_OPTIONS}
    />
  )
}

interface NormalizedOption {
  label: string
  value: string
}

interface DimensionSpec {
  key: Exclude<keyof FilterValues, 'range'>
  label: string
  options: NormalizedOption[]
}

function normalizeOptions(options: string[] | NormalizedOption[]): NormalizedOption[] {
  return options.map((o) => (typeof o === 'string' ? { label: o, value: o } : o))
}

function OptionList({
  label,
  value,
  options,
  onSelect,
  query,
  onQueryChange,
  onBack,
}: {
  label: string
  value: string
  options: NormalizedOption[]
  onSelect: (v: string) => void
  query: string
  onQueryChange: (q: string) => void
  onBack?: () => void
}) {
  const showSearch = options.length > 6
  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase()
    if (!q) return options
    return options.filter((o) => o.label.toLowerCase().includes(q) || o.value.toLowerCase().includes(q))
  }, [options, query])

  return (
    <>
      {onBack && (
        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            gap: 6,
            padding: '6px 8px',
            borderBottom: '1px solid var(--divider)',
            fontSize: 12,
          }}
        >
          <button
            type="button"
            onClick={onBack}
            style={{
              display: 'inline-flex',
              alignItems: 'center',
              gap: 3,
              color: 'var(--muted)',
              fontSize: 12,
              cursor: 'pointer',
            }}
          >
            <Icon name="chevron-left" size={13} />
            Back
          </button>
          <span style={{ color: 'var(--border-strong)' }}>·</span>
          <span style={{ fontWeight: 600, color: 'var(--ink)' }}>{label}</span>
        </div>
      )}
      {showSearch && (
        <input
          type="text"
          className="filter-popover-search"
          placeholder={`Search ${label.toLowerCase()}…`}
          value={query}
          onChange={(e) => onQueryChange(e.target.value)}
          autoFocus
        />
      )}
      <div className="filter-popover-list">
        <button
          type="button"
          className={`filter-popover-item${value === '' ? ' active' : ''}`}
          onClick={() => onSelect('')}
        >
          <span className="ellipsis">All {label.toLowerCase()}s</span>
          {value === '' && <Icon name="check" size={13} />}
        </button>
        {filtered.map((o) => {
          const active = o.value === value
          return (
            <button
              key={o.value}
              type="button"
              className={`filter-popover-item${active ? ' active' : ''}`}
              onClick={() => onSelect(o.value)}
              title={o.label}
            >
              <span className="ellipsis">{o.label}</span>
              {active && <Icon name="check" size={13} />}
            </button>
          )
        })}
        {filtered.length === 0 && (
          <div style={{ padding: '10px 8px', fontSize: 12, color: 'var(--muted)', textAlign: 'center' }}>
            No matches
          </div>
        )}
      </div>
    </>
  )
}

function FilterPill({
  label,
  value,
  options,
  isOpen,
  onToggle,
  onSelect,
}: {
  label: string
  value: string
  options: NormalizedOption[]
  isOpen: boolean
  onToggle: () => void
  onSelect: (v: string) => void
}) {
  const [query, setQuery] = useState('')
  useEffect(() => {
    if (!isOpen) setQuery('')
  }, [isOpen])

  const active = value !== ''
  const displayValue = useMemo(() => {
    if (!active) return ''
    return options.find((o) => o.value === value)?.label ?? value
  }, [active, options, value])

  return (
    <div className="filter-pill-wrap">
      <div
        role="button"
        tabIndex={0}
        className={`filter-pill${active ? ' filter-pill-active' : ''}`}
        onClick={onToggle}
        onKeyDown={(e) => {
          if (e.key === 'Enter' || e.key === ' ') {
            e.preventDefault()
            onToggle()
          }
        }}
        aria-expanded={isOpen}
        aria-haspopup="listbox"
      >
        <span className="filter-pill-label">{active ? `${label}:` : label}</span>
        {active ? (
          <>
            <span className="filter-pill-val" title={displayValue}>{displayValue}</span>
            <button
              type="button"
              className="filter-pill-x"
              aria-label={`Clear ${label} filter`}
              onClick={(e) => {
                e.stopPropagation()
                onSelect('')
              }}
            >
              <Icon name="x" size={12} />
            </button>
          </>
        ) : (
          <Icon name="chevron-down" size={12} style={{ color: 'var(--muted)', marginLeft: -1 }} />
        )}
      </div>

      {isOpen && (
        <div className="filter-popover" role="listbox" aria-label={`${label} options`}>
          <OptionList
            label={label}
            value={value}
            options={options}
            query={query}
            onQueryChange={setQuery}
            onSelect={onSelect}
          />
        </div>
      )}
    </div>
  )
}

function MoreFiltersButton({
  dimensions,
  values,
  isOpen,
  onToggle,
  onSelect,
}: {
  dimensions: DimensionSpec[]
  values: FilterValues
  isOpen: boolean
  onToggle: () => void
  onSelect: (key: Exclude<keyof FilterValues, 'range'>, value: string) => void
}) {
  const [stepKey, setStepKey] = useState<Exclude<keyof FilterValues, 'range'> | null>(null)
  const [query, setQuery] = useState('')

  useEffect(() => {
    if (!isOpen) {
      setStepKey(null)
      setQuery('')
    }
  }, [isOpen])

  const activeDim = stepKey ? dimensions.find((d) => d.key === stepKey) ?? null : null

  return (
    <div className="filter-pill-wrap">
      <button
        type="button"
        className="filter-pill"
        onClick={onToggle}
        aria-expanded={isOpen}
        aria-haspopup="menu"
        style={{ borderStyle: 'dashed' }}
      >
        <Icon name="plus" size={12} style={{ color: 'var(--muted)' }} />
        <span className="filter-pill-label">Filter</span>
      </button>

      {isOpen && (
        <div className="filter-popover" role="menu" aria-label="More filters">
          {!activeDim ? (
            <div className="filter-popover-list">
              {dimensions.map((d) => {
                const cur = values[d.key]
                return (
                  <button
                    key={d.key}
                    type="button"
                    className={`filter-popover-item${cur ? ' active' : ''}`}
                    onClick={() => { setStepKey(d.key); setQuery('') }}
                  >
                    <span>{d.label}</span>
                    <span style={{ display: 'inline-flex', alignItems: 'center', gap: 4, fontSize: 11.5, color: cur ? 'var(--brand-ink)' : 'var(--muted)', maxWidth: 120 }}>
                      <span className="ellipsis">{cur || d.options.length}</span>
                      <Icon name="chevron-right" size={12} />
                    </span>
                  </button>
                )
              })}
            </div>
          ) : (
            <OptionList
              label={activeDim.label}
              value={values[activeDim.key]}
              options={activeDim.options}
              query={query}
              onQueryChange={setQuery}
              onBack={() => { setStepKey(null); setQuery('') }}
              onSelect={(v) => onSelect(activeDim.key, v)}
            />
          )}
        </div>
      )}
    </div>
  )
}

export default function FiltersBar({
  values,
  options,
  onChange,
  showStatus = false,
  showRange = false,
}: FiltersBarProps) {
  const containerRef = useRef<HTMLDivElement>(null)
  const [openKey, setOpenKey] = useState<string | null>(null)

  useEffect(() => {
    if (!openKey) return
    const onPointerDown = (e: MouseEvent) => {
      if (containerRef.current && !containerRef.current.contains(e.target as Node)) {
        setOpenKey(null)
      }
    }
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setOpenKey(null)
    }
    document.addEventListener('mousedown', onPointerDown)
    document.addEventListener('keydown', onKeyDown)
    return () => {
      document.removeEventListener('mousedown', onPointerDown)
      document.removeEventListener('keydown', onKeyDown)
    }
  }, [openKey])

  const setOne = <K extends keyof FilterValues>(key: K, v: FilterValues[K]) => {
    onChange({ ...values, [key]: v })
    setOpenKey(null)
  }

  const primaryDims: DimensionSpec[] = [
    { key: 'channel', label: 'Channel', options: normalizeOptions(options?.channels ?? []) },
    { key: 'model', label: 'Model', options: normalizeOptions(options?.models ?? []) },
    ...((options?.groups?.length ?? 0) > 0 || values.group
      ? [{ key: 'group' as const, label: 'Team', options: normalizeOptions(options?.groups ?? []) }]
      : []),
    ...(showStatus
      ? [{ key: 'status' as const, label: 'Status', options: STATUS_OPTIONS }]
      : []),
  ]

  const secondaryDims: DimensionSpec[] = (
    [
      { key: 'team_id', label: 'User', options: normalizeOptions(options?.teams ?? []) },
      { key: 'router', label: 'Router', options: normalizeOptions(options?.routers ?? []) },
      { key: 'client', label: 'Client', options: normalizeOptions(options?.clients ?? []) },
    ] satisfies DimensionSpec[]
  ).filter((d) => d.options.length > 0 || values[d.key] !== '')

  const activeSecondaryDims = secondaryDims.filter((d) => values[d.key] !== '')

  const isFiltered = Boolean(
    values.group || values.team_id || values.router || values.channel || values.model || values.client || values.status
  )

  return (
    <div ref={containerRef} className="filter-bar">
      {showRange && (
        <RangePicker value={values.range} onChange={(r) => setOne('range', r)} />
      )}

      {primaryDims.map((d) => (
        <FilterPill
          key={d.key}
          label={d.label}
          value={values[d.key]}
          options={d.options}
          isOpen={openKey === d.key}
          onToggle={() => setOpenKey((k) => (k === d.key ? null : d.key))}
          onSelect={(v) => setOne(d.key, v)}
        />
      ))}

      {activeSecondaryDims.map((d) => (
        <FilterPill
          key={d.key}
          label={d.label}
          value={values[d.key]}
          options={d.options}
          isOpen={openKey === d.key}
          onToggle={() => setOpenKey((k) => (k === d.key ? null : d.key))}
          onSelect={(v) => setOne(d.key, v)}
        />
      ))}

      {secondaryDims.length > 0 && (
        <MoreFiltersButton
          dimensions={secondaryDims}
          values={values}
          isOpen={openKey === '__more__'}
          onToggle={() => setOpenKey((k) => (k === '__more__' ? null : '__more__'))}
          onSelect={(key, v) => setOne(key, v)}
        />
      )}

      {isFiltered && (
        <button
          type="button"
          className="btn btn-ghost btn-sm"
          style={{ height: 30, fontSize: 12, color: 'var(--muted)' }}
          onClick={() => {
            setOpenKey(null)
            onChange({ ...DEFAULT_FILTERS, range: values.range })
          }}
          title="Clear all filters"
        >
          Reset
        </button>
      )}
    </div>
  )
}

export function filterValuesToParams(v: FilterValues): Record<string, string> {
  const out: Record<string, string> = { range: v.range }
  if (v.group) out.group = v.group
  if (v.team_id) out.team_id = v.team_id
  if (v.router) out.router = v.router
  if (v.channel) out.channel = v.channel
  if (v.model) out.model = v.model
  if (v.client) out.client = v.client
  if (v.status) out.status = v.status
  return out
}
