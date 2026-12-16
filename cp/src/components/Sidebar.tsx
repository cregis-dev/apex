import { useEffect, useRef, useState } from 'react'
import { NavLink, useLocation } from 'react-router'
import { useQuery } from '@tanstack/react-query'
import Icon, { type IconName } from './Icon.tsx'
import { api } from '../lib/api.ts'
import { useSession } from '../lib/session.ts'

interface NavItem {
  id: string
  label: string
  icon: IconName
  badge?: string
  live?: boolean
  /** Only shown when the backend reports `profiling_enabled` (see /api/cp/info). */
  requiresProfiling?: boolean
}

interface NavSection {
  section: string
  items: NavItem[]
}

const NAV: NavSection[] = [
  {
    section: 'Operate',
    items: [
      { id: 'overview', label: 'Overview', icon: 'home' },
      { id: 'live', label: 'Live Tail', icon: 'activity', live: true },
      { id: 'records', label: 'Records', icon: 'list' },
      { id: 'logs', label: 'Logs', icon: 'zap' },
    ],
  },
  {
    section: 'Configure',
    items: [
      { id: 'channels', label: 'Channels', icon: 'plug' },
      { id: 'models', label: 'Models', icon: 'cube' },
      { id: 'routers', label: 'Routers', icon: 'route' },
      { id: 'pricing', label: 'Pricing', icon: 'book' },
    ],
  },
  {
    section: 'Access',
    items: [
      // Route id stays 'teams' (wire/URL); the label reflects that each key is a user.
      { id: 'teams', label: 'Users', icon: 'users' },
      { id: 'limits', label: 'Rate Limits', icon: 'gauge' },
      { id: 'governance', label: 'Governance', icon: 'shield', requiresProfiling: true },
    ],
  },
  {
    section: 'Platform',
    items: [
      { id: 'admins', label: 'Administrators', icon: 'users' },
      { id: 'settings', label: 'Settings', icon: 'settings' },
    ],
  },
]

export default function Sidebar() {
  const location = useLocation()
  const [menuOpen, setMenuOpen] = useState(false)
  const accountRef = useRef<HTMLDivElement>(null)
  const { data: info } = useQuery({
    queryKey: ['cpInfo'],
    queryFn: api.cpInfo,
    staleTime: 60_000,
  })

  useEffect(() => {
    if (!menuOpen) return
    function handler(e: MouseEvent) {
      if (!accountRef.current?.contains(e.target as Node)) setMenuOpen(false)
    }
    window.addEventListener('mousedown', handler)
    return () => window.removeEventListener('mousedown', handler)
  }, [menuOpen])

  const { status, signOut: endSession } = useSession()
  const me = status.me
  const initials = me ? me.email.slice(0, 2).toUpperCase() : 'AP'

  function signOut() {
    setMenuOpen(false)
    void endSession()
  }

  return (
    <nav style={{
      width: 232, flexShrink: 0,
      background: 'var(--bg-soft)',
      borderRight: '1px solid var(--border)',
      display: 'flex', flexDirection: 'column',
      position: 'sticky', top: 0, height: '100vh',
      overflowY: 'auto',
    }}>
      {/* Brand */}
      <div style={{ padding: '18px 16px 16px', borderBottom: '1px solid var(--border)' }}>
        <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
          <div style={{
            width: 32, height: 32, borderRadius: 8,
            background: 'var(--brand)', display: 'flex',
            alignItems: 'center', justifyContent: 'center',
          }}>
            <Icon name="logo" size={16} style={{ color: '#fff' }} />
          </div>
          <div>
            <div style={{ fontWeight: 700, fontSize: 14, letterSpacing: '-0.01em', lineHeight: 1.2 }}>Apex</div>
            <div style={{ fontSize: 10, letterSpacing: '0.08em', textTransform: 'uppercase', color: 'var(--muted)', fontWeight: 500 }}>Control Plane</div>
          </div>
        </div>
      </div>

      {/* Nav sections */}
      <div style={{ flex: 1, padding: '8px 8px' }}>
        {NAV.map((section) => {
          const items = section.items.filter(
            (item) => !item.requiresProfiling || info?.profiling_enabled
          )
          if (items.length === 0) return null
          return (
          <div key={section.section} style={{ marginBottom: 8 }}>
            <div style={{
              fontSize: 10.5, fontWeight: 500, textTransform: 'uppercase',
              letterSpacing: '0.06em', color: 'var(--muted)',
              padding: '10px 8px 4px',
            }}>
              {section.section}
            </div>
            {items.map((item) => {
              const active = location.pathname === `/${item.id}`
              return (
                <NavLink
                  key={item.id}
                  to={`/${item.id}`}
                  style={{
                    display: 'flex', alignItems: 'center', gap: 9,
                    padding: '7px 10px', borderRadius: 'var(--r-sm)',
                    fontSize: 13, fontWeight: active ? 500 : 400,
                    color: active ? 'var(--ink)' : 'var(--ink-2)',
                    background: active ? 'var(--surface)' : 'transparent',
                    boxShadow: active ? 'var(--shadow-xs)' : 'none',
                    border: active ? '1px solid var(--border)' : '1px solid transparent',
                    marginBottom: 1, textDecoration: 'none',
                    transition: 'background 100ms',
                  }}
                >
                  <Icon
                    name={item.icon}
                    size={15}
                    style={{ color: active ? 'var(--brand)' : 'var(--muted)', flexShrink: 0 }}
                  />
                  <span style={{ flex: 1 }}>{item.label}</span>
                  {item.live && (
                    <span style={{
                      width: 6, height: 6, borderRadius: '50%',
                      background: 'var(--err)',
                      animation: 'blink-rec 1.4s ease-in-out infinite',
                    }} />
                  )}
                </NavLink>
              )
            })}
          </div>
          )
        })}
      </div>

      {/* Account / account menu (bottom-left) */}
      <div ref={accountRef} style={{ position: 'relative', padding: 8, borderTop: '1px solid var(--border)' }}>
        {menuOpen && (
          <div
            style={{
              position: 'absolute', left: 8, right: 8, bottom: 'calc(100% - 2px)',
              background: 'var(--surface)', border: '1px solid var(--border)',
              borderRadius: 'var(--r-md)', boxShadow: 'var(--shadow-md)',
              padding: 8, zIndex: 20, marginBottom: 6,
            }}
          >
            {info && (
              <div style={{
                padding: '8px 10px 12px', borderBottom: '1px solid var(--divider)',
                marginBottom: 6, fontSize: 11, color: 'var(--muted)',
              }}>
                {info.channels} channels · {info.routers} routers · {info.teams} users
              </div>
            )}
            {me && (
            <button
              type="button"
              onClick={() => { setMenuOpen(false); window.location.hash = '#/profile' }}
              style={{
                display: 'flex', alignItems: 'center', gap: 8, width: '100%',
                padding: '7px 10px', borderRadius: 'var(--r-sm)', border: 'none',
                background: 'transparent', color: 'var(--ink)', fontSize: 13,
                cursor: 'pointer', textAlign: 'left',
              }}
              onMouseEnter={(e) => (e.currentTarget.style.background = 'var(--surface-2)')}
              onMouseLeave={(e) => (e.currentTarget.style.background = 'transparent')}
            >
              <Icon name="key" size={13} style={{ color: 'var(--muted)' }} />
              Profile
            </button>
            )}
            <button
              type="button"
              onClick={() => { setMenuOpen(false); window.location.hash = '#/settings' }}
              style={{
                display: 'flex', alignItems: 'center', gap: 8, width: '100%',
                padding: '7px 10px', borderRadius: 'var(--r-sm)', border: 'none',
                background: 'transparent', color: 'var(--ink)', fontSize: 13,
                cursor: 'pointer', textAlign: 'left',
              }}
              onMouseEnter={(e) => (e.currentTarget.style.background = 'var(--surface-2)')}
              onMouseLeave={(e) => (e.currentTarget.style.background = 'transparent')}
            >
              <Icon name="settings" size={13} style={{ color: 'var(--muted)' }} />
              Settings
            </button>
            {me && (
            <button
              type="button"
              onClick={signOut}
              style={{
                display: 'flex', alignItems: 'center', gap: 8, width: '100%',
                padding: '7px 10px', borderRadius: 'var(--r-sm)', border: 'none',
                background: 'transparent', color: 'var(--err)', fontSize: 13,
                cursor: 'pointer', textAlign: 'left',
              }}
              onMouseEnter={(e) => (e.currentTarget.style.background = 'var(--err-soft)')}
              onMouseLeave={(e) => (e.currentTarget.style.background = 'transparent')}
            >
              <Icon name="external" size={13} />
              Sign out
            </button>
            )}
          </div>
        )}

        <button
          type="button"
          onClick={() => setMenuOpen((o) => !o)}
          aria-label="Account menu"
          aria-expanded={menuOpen}
          style={{
            display: 'flex', alignItems: 'center', gap: 9, width: '100%',
            padding: '6px 8px', borderRadius: 'var(--r-sm)',
            border: '1px solid transparent',
            background: menuOpen ? 'var(--surface)' : 'transparent',
            boxShadow: menuOpen ? 'var(--shadow-xs)' : 'none',
            cursor: 'pointer', textAlign: 'left',
          }}
          onMouseEnter={(e) => { if (!menuOpen) e.currentTarget.style.background = 'var(--surface)' }}
          onMouseLeave={(e) => { if (!menuOpen) e.currentTarget.style.background = 'transparent' }}
        >
          <div style={{ position: 'relative', flexShrink: 0 }}>
            <div style={{
              width: 28, height: 28, borderRadius: '50%',
              background: 'oklch(0.75 0.02 60)',
              display: 'flex', alignItems: 'center', justifyContent: 'center',
              color: '#fff', fontSize: 11, fontWeight: 600,
            }}>
              {initials}
            </div>
            <span
              title={info ? 'Gateway online' : 'Connecting…'}
              style={{
                position: 'absolute', right: -1, bottom: -1,
                width: 9, height: 9, borderRadius: '50%',
                background: info ? 'var(--ok)' : 'var(--muted-2)',
                border: '2px solid var(--bg-soft)',
              }}
            />
          </div>
          <div style={{ flex: 1, minWidth: 0 }}>
            <div style={{
              fontSize: 13, fontWeight: 600, color: 'var(--ink)',
              overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap',
            }}>
              {me ? me.email : 'Apex Gateway'}
            </div>
            <div style={{
              fontSize: 11, color: 'var(--muted)',
              overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap',
            }}>
              {me ? `${me.role} · ${info ? `v${info.version}` : '—'}` : info ? `v${info.version}` : '—'}
            </div>
          </div>
          <Icon name="more" size={15} style={{ color: 'var(--muted)', flexShrink: 0 }} />
        </button>
      </div>
    </nav>
  )
}
