import { useEffect, useMemo, useRef, useState } from 'react'
import { useNavigate } from 'react-router'
import { useQuery } from '@tanstack/react-query'
import Icon, { type IconName } from './Icon.tsx'
import { api } from '../lib/api.ts'
import { useShell } from '../lib/shell.tsx'
import { useTheme } from '../lib/theme.tsx'

interface CmdItem {
  id: string
  group: 'Pages' | 'Channels' | 'Routers' | 'Users' | 'Policies' | 'Actions'
  label: string
  hint?: string
  icon: IconName
  run: () => void
}

const ROUTES: { path: string; label: string; group: string; icon: IconName; requiresProfiling?: boolean }[] = [
  { path: '/overview', label: 'Overview', group: 'Operate', icon: 'home' },
  { path: '/live', label: 'Live Tail', group: 'Operate', icon: 'activity' },
  { path: '/records', label: 'Records', group: 'Operate', icon: 'list' },
  { path: '/logs', label: 'Logs', group: 'Operate', icon: 'zap' },
  { path: '/channels', label: 'Channels', group: 'Configure', icon: 'plug' },
  { path: '/models', label: 'Models', group: 'Configure', icon: 'cube' },
  { path: '/routers', label: 'Routers', group: 'Configure', icon: 'route' },
  { path: '/pricing', label: 'Pricing', group: 'Configure', icon: 'book' },
  { path: '/teams', label: 'Users', group: 'Access', icon: 'users' },
  { path: '/limits', label: 'Policies & Limits', group: 'Access', icon: 'gauge' },
  { path: '/governance', label: 'Governance', group: 'Access', icon: 'shield', requiresProfiling: true },
  { path: '/admins', label: 'Administrators', group: 'Platform', icon: 'users' },
  { path: '/profile', label: 'Profile', group: 'Account', icon: 'key' },
  { path: '/settings', label: 'Settings', group: 'Platform', icon: 'settings' },
]

export default function CommandPalette() {
  const { cmdOpen, setCmdOpen, collapsed, toggleCollapsed } = useShell()
  const { theme, toggleTheme } = useTheme()
  const navigate = useNavigate()
  const [query, setQuery] = useState('')
  const [activeIdx, setActiveIdx] = useState(0)
  const inputRef = useRef<HTMLInputElement>(null)

  const { data: info } = useQuery({ queryKey: ['cpInfo'], queryFn: api.cpInfo, staleTime: 60_000 })
  const { data: channels } = useQuery({ queryKey: ['channels'], queryFn: api.channels, enabled: cmdOpen, staleTime: 30_000 })
  const { data: routers } = useQuery({ queryKey: ['routers'], queryFn: api.routers, enabled: cmdOpen, staleTime: 30_000 })
  const { data: teams } = useQuery({ queryKey: ['teams'], queryFn: api.teams, enabled: cmdOpen, staleTime: 30_000 })
  const { data: policies } = useQuery({ queryKey: ['limitPolicies'], queryFn: api.limitPolicies, enabled: cmdOpen, staleTime: 30_000 })

  useEffect(() => {
    if (cmdOpen) {
      setQuery('')
      setActiveIdx(0)
      requestAnimationFrame(() => inputRef.current?.focus())
    }
  }, [cmdOpen])

  const items = useMemo<CmdItem[]>(() => {
    const out: CmdItem[] = []
    const go = (path: string) => () => { setCmdOpen(false); void navigate(path) }

    for (const r of ROUTES) {
      if (r.requiresProfiling && !info?.profiling_enabled) continue
      out.push({ id: `page:${r.path}`, group: 'Pages', label: r.label, hint: r.group, icon: r.icon, run: go(r.path) })
    }
    for (const ch of channels?.data ?? []) {
      out.push({ id: `ch:${ch.name}`, group: 'Channels', label: ch.name, hint: ch.provider_type, icon: 'plug', run: go(`/overview?channel=${encodeURIComponent(ch.name)}`) })
    }
    for (const rt of routers?.data ?? []) {
      out.push({ id: `rt:${rt.name}`, group: 'Routers', label: rt.name, hint: 'router', icon: 'route', run: go(`/overview?router=${encodeURIComponent(rt.name)}`) })
    }
    for (const t of teams?.data ?? []) {
      out.push({ id: `u:${t.id}`, group: 'Users', label: t.id, hint: t.group ?? 'user', icon: 'users', run: go(`/overview?team_id=${encodeURIComponent(t.id)}`) })
    }
    for (const p of policies?.policies ?? []) {
      out.push({ id: `pol:${p.name}`, group: 'Policies', label: p.name, hint: p.mode, icon: 'gauge', run: go('/limits') })
    }
    out.push(
      {
        id: 'act:theme',
        group: 'Actions',
        label: `Switch to ${theme === 'light' ? 'Dark' : 'Light'} theme`,
        hint: 'Appearance',
        icon: theme === 'light' ? 'moon' : 'sun',
        run: () => { setCmdOpen(false); toggleTheme() },
      },
      {
        id: 'act:sidebar',
        group: 'Actions',
        label: `${collapsed ? 'Expand' : 'Collapse'} sidebar rail`,
        hint: '[',
        icon: 'panel-left',
        run: () => { setCmdOpen(false); toggleCollapsed() },
      },
    )

    const q = query.trim().toLowerCase()
    if (!q) return out.slice(0, 24)
    return out.filter((i) =>
      i.label.toLowerCase().includes(q)
      || i.group.toLowerCase().includes(q)
      || (i.hint?.toLowerCase().includes(q) ?? false)
    ).slice(0, 30)
  }, [info, channels, routers, teams, policies, theme, collapsed, query, navigate, setCmdOpen, toggleTheme, toggleCollapsed])

  useEffect(() => {
    setActiveIdx((i) => Math.min(i, Math.max(0, items.length - 1)))
  }, [items.length])

  useEffect(() => {
    if (!cmdOpen) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') { e.preventDefault(); setCmdOpen(false) }
      else if (e.key === 'ArrowDown') { e.preventDefault(); setActiveIdx((i) => Math.min(items.length - 1, i + 1)) }
      else if (e.key === 'ArrowUp') { e.preventDefault(); setActiveIdx((i) => Math.max(0, i - 1)) }
      else if (e.key === 'Enter' && items[activeIdx]) { e.preventDefault(); items[activeIdx].run() }
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [cmdOpen, items, activeIdx, setCmdOpen])

  if (!cmdOpen) return null

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Command palette"
      style={{
        position: 'fixed', inset: 0, zIndex: 960,
        background: 'var(--backdrop)',
        display: 'flex', alignItems: 'flex-start', justifyContent: 'center',
        padding: '12vh 16px 16px',
      }}
      onClick={() => setCmdOpen(false)}
    >
      <div
        className="card"
        style={{
          width: 560, maxWidth: '100%', overflow: 'hidden',
          boxShadow: 'var(--shadow-lg)',
          animation: 'slide-in-row 140ms ease',
        }}
        onClick={(e) => e.stopPropagation()}
      >
        <div style={{
          display: 'flex', alignItems: 'center', gap: 10,
          padding: '12px 16px', borderBottom: '1px solid var(--border)',
        }}>
          <Icon name="search" size={15} style={{ color: 'var(--muted)', flexShrink: 0 }} />
          <input
            ref={inputRef}
            value={query}
            onChange={(e) => { setQuery(e.target.value); setActiveIdx(0) }}
            placeholder="Jump to page, filter channel / router / user, or run action…"
            style={{
              flex: 1, border: 'none', background: 'transparent',
              outline: 'none', fontSize: 14, color: 'var(--ink)',
            }}
          />
          <span className="kbd">Esc</span>
        </div>

        <div style={{ maxHeight: 340, overflowY: 'auto', padding: 8 }}>
          {items.length === 0 ? (
            <div style={{ padding: '32px 16px', textAlign: 'center', fontSize: 13, color: 'var(--muted)' }}>
              No matching pages, entities, or actions.
            </div>
          ) : (
            items.map((item, idx) => {
              const active = idx === activeIdx
              return (
                <button
                  key={item.id}
                  type="button"
                  onMouseEnter={() => setActiveIdx(idx)}
                  onClick={item.run}
                  style={{
                    width: '100%', display: 'flex', alignItems: 'center', gap: 10,
                    padding: '8px 10px', borderRadius: 'var(--r-sm)', textAlign: 'left',
                    fontSize: 13,
                    background: active ? 'var(--brand-soft)' : 'transparent',
                    color: active ? 'var(--brand-ink)' : 'var(--ink)',
                  }}
                >
                  <Icon name={item.icon} size={14} style={{ color: active ? 'var(--brand)' : 'var(--muted)', flexShrink: 0 }} />
                  <span style={{ flex: 1, fontWeight: 500 }} className="ellipsis">{item.label}</span>
                  <span style={{ fontSize: 11, color: 'var(--muted)', flexShrink: 0 }}>
                    {item.group}{item.hint ? ` · ${item.hint}` : ''}
                  </span>
                </button>
              )
            })
          )}
        </div>

        <div style={{
          display: 'flex', alignItems: 'center', justifyContent: 'space-between',
          padding: '8px 16px', fontSize: 11, color: 'var(--muted)',
          background: 'var(--surface-2)', borderTop: '1px solid var(--border)',
        }}>
          <span>↑↓ Navigate · ↵ Open · Esc Close</span>
          <span>Tip: press [ to toggle sidebar</span>
        </div>
      </div>
    </div>
  )
}
