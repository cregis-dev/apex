import { useEffect, useRef, useState } from 'react'
import { NavLink, useLocation } from 'react-router'
import { useQuery } from '@tanstack/react-query'
import Icon, { type IconName } from './Icon.tsx'
import { api } from '../lib/api.ts'
import { useSession } from '../lib/session.ts'
import { useShell } from '../lib/shell.tsx'
import { useTheme } from '../lib/theme.tsx'

interface NavItem {
  id: string
  label: string
  icon: IconName
  live?: boolean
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
      { id: 'teams', label: 'Users', icon: 'users' },
      { id: 'limits', label: 'Policies & Limits', icon: 'gauge' },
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
  const { collapsed, mobileOpen, setMobileOpen } = useShell()
  const { theme, toggleTheme } = useTheme()
  const { status, signOut: endSession } = useSession()
  const me = status.me
  const initials = me ? me.email.slice(0, 2).toUpperCase() : 'AP'

  const { data: info } = useQuery({
    queryKey: ['cpInfo'],
    queryFn: api.cpInfo,
    staleTime: 60_000,
  })

  useEffect(() => {
    setMobileOpen(false)
  }, [location.pathname, setMobileOpen])

  useEffect(() => {
    if (!mobileOpen) return
    function onKeyDown(e: KeyboardEvent) {
      if (e.key === 'Escape') setMobileOpen(false)
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [mobileOpen, setMobileOpen])

  useEffect(() => {
    if (!menuOpen) return
    function handler(e: MouseEvent) {
      if (!accountRef.current?.contains(e.target as Node)) setMenuOpen(false)
    }
    window.addEventListener('mousedown', handler)
    return () => window.removeEventListener('mousedown', handler)
  }, [menuOpen])

  function signOut() {
    setMenuOpen(false)
    void endSession()
  }

  return (
    <>
      <div
        className={`sb-mobile-backdrop${mobileOpen ? ' is-open' : ''}`}
        onClick={() => setMobileOpen(false)}
      />
      <nav
        className={`app-sidebar${collapsed ? ' is-collapsed' : ''}${mobileOpen ? ' is-mobile-open' : ''}`}
        aria-label="Primary navigation"
      >
        {/* Brand */}
        <div
          className="sb-brand"
          style={{
            display: 'flex', alignItems: 'center', gap: 10,
            padding: '10px 16px', height: 52, flexShrink: 0,
            borderBottom: '1px solid var(--border)',
          }}
        >
          <div style={{
            width: 30, height: 30, borderRadius: 8,
            background: 'var(--brand)', display: 'flex', flexShrink: 0,
            alignItems: 'center', justifyContent: 'center',
          }}>
            <Icon name="logo" size={16} style={{ color: 'var(--brand-fg)' }} />
          </div>
          <div className="sb-hide" style={{ minWidth: 0 }}>
            <div style={{ fontWeight: 700, fontSize: 14, letterSpacing: '-0.01em', lineHeight: 1.2 }}>Apex</div>
            <div style={{ fontSize: 10, letterSpacing: '0.08em', textTransform: 'uppercase', color: 'var(--muted)', fontWeight: 500 }}>Control Plane</div>
          </div>
        </div>

        {/* Nav sections */}
        <div style={{ flex: 1, padding: '8px', overflowY: 'auto' }}>
          {NAV.map((section) => {
            const items = section.items.filter(
              (item) => !item.requiresProfiling || info?.profiling_enabled
            )
            if (items.length === 0) return null
            return (
              <div key={section.section} style={{ marginBottom: 8 }}>
                <div
                  className="sb-section-label"
                  style={{
                    fontSize: 10.5, fontWeight: 500, textTransform: 'uppercase',
                    letterSpacing: '0.06em', color: 'var(--muted)',
                    padding: '10px 8px 4px',
                  }}
                >
                  <span className="sb-hide">{section.section}</span>
                  {collapsed && <span style={{ display: 'none' }} aria-hidden>·</span>}
                </div>
                {items.map((item) => {
                  const active = location.pathname === `/${item.id}`
                  return (
                    <NavLink
                      key={item.id}
                      to={`/${item.id}`}
                      title={collapsed ? item.label : undefined}
                      className={`sb-item${active ? ' is-active' : ''}`}
                    >
                      <Icon
                        name={item.icon}
                        size={15}
                        style={{ color: active ? 'var(--brand)' : 'var(--muted)', flexShrink: 0 }}
                      />
                      <span className="sb-hide" style={{ flex: 1, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                        {item.label}
                      </span>
                      {item.live && (
                        <span
                          className="sb-hide"
                          style={{
                            width: 6, height: 6, borderRadius: '50%',
                            background: 'var(--err)', flexShrink: 0,
                            animation: 'blink-rec 1.4s ease-in-out infinite',
                          }}
                        />
                      )}
                    </NavLink>
                  )
                })}
              </div>
            )
          })}
        </div>

        {/* Gateway Health Bar */}
        {info && (
          <div style={{ padding: '8px 8px 0', borderTop: '1px solid var(--border)' }}>
            <div
              className="sb-status"
              title={`Gateway v${info.version} · ${info.channels} channels · ${info.routers} routers · ${info.hot_reload ? 'Hot reload active' : 'Hot reload off'}`}
              style={{
                display: 'flex', alignItems: 'center', gap: 8,
                padding: '7px 10px', borderRadius: 'var(--r-sm)',
                background: 'var(--surface-2)', border: '1px solid var(--border)',
                fontSize: 11, color: 'var(--muted)',
              }}
            >
              <span className={`dot ${info.hot_reload ? 'dot-ok' : 'dot-muted'}`} />
              <span className="sb-hide mono ellipsis">
                v{info.version} · {info.channels} ch · {info.routers} rt
              </span>
            </div>
          </div>
        )}

        {/* Account menu */}
        <div
          ref={accountRef}
          style={{
            position: 'relative',
            padding: 8,
            borderTop: info ? undefined : '1px solid var(--border)',
          }}
        >
          {menuOpen && (
            <div
              className="card"
              style={{
                position: 'absolute', left: 8, bottom: 'calc(100% + 2px)',
                width: 216, boxShadow: 'var(--shadow-md)',
                padding: 6, zIndex: 40,
              }}
            >
              {info && (
                <div style={{
                  padding: '6px 10px 8px', borderBottom: '1px solid var(--divider)',
                  marginBottom: 4, fontSize: 11, color: 'var(--muted)',
                }}>
                  {info.channels} channels · {info.routers} routers · {info.teams} users
                </div>
              )}
              {me && (
                <button
                  type="button"
                  onClick={() => { setMenuOpen(false); window.location.hash = '#/profile' }}
                  className="sb-item"
                  style={{ width: '100%', padding: '7px 10px', justifyContent: 'flex-start' }}
                >
                  <Icon name="key" size={13} style={{ color: 'var(--muted)' }} />
                  Profile
                </button>
              )}
              <button
                type="button"
                onClick={() => { setMenuOpen(false); window.location.hash = '#/settings' }}
                className="sb-item"
                style={{ width: '100%', padding: '7px 10px', justifyContent: 'flex-start' }}
              >
                <Icon name="settings" size={13} style={{ color: 'var(--muted)' }} />
                Settings
              </button>
              <button
                type="button"
                onClick={() => { toggleTheme(); setMenuOpen(false) }}
                className="sb-item"
                style={{ width: '100%', padding: '7px 10px', justifyContent: 'flex-start' }}
              >
                <Icon name={theme === 'light' ? 'moon' : 'sun'} size={13} style={{ color: 'var(--muted)' }} />
                Switch to {theme === 'light' ? 'Dark' : 'Light'}
              </button>
              {me && (
                <button
                  type="button"
                  onClick={signOut}
                  className="sb-item"
                  style={{ width: '100%', padding: '7px 10px', justifyContent: 'flex-start', color: 'var(--err)' }}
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
            className="sb-account"
            style={{
              display: 'flex', alignItems: 'center', gap: 9, width: '100%',
              padding: '6px 8px', borderRadius: 'var(--r-sm)',
              border: menuOpen ? '1px solid var(--border)' : '1px solid transparent',
              background: menuOpen ? 'var(--surface)' : 'transparent',
              boxShadow: menuOpen ? 'var(--shadow-xs)' : 'none',
              textAlign: 'left',
            }}
          >
            <div style={{
              width: 28, height: 28, borderRadius: 7, flexShrink: 0,
              background: 'var(--brand-soft)', color: 'var(--brand-ink)',
              display: 'flex', alignItems: 'center', justifyContent: 'center',
              fontSize: 11, fontWeight: 700,
            }}>
              {initials}
            </div>
            <div className="sb-hide" style={{ minWidth: 0, flex: 1 }}>
              <div style={{ fontSize: 12.5, fontWeight: 500 }} className="ellipsis">
                {me ? me.email : 'Apex Admin'}
              </div>
              <div style={{ fontSize: 11, color: 'var(--muted)' }} className="ellipsis">
                {me ? `${me.role} · Passkey` : 'Key / Open mode'}
              </div>
            </div>
          </button>
        </div>
      </nav>
    </>
  )
}
