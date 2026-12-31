import { Link } from 'react-router'
import Icon from './Icon.tsx'
import { useShell } from '../lib/shell.tsx'
import { useTheme } from '../lib/theme.tsx'

interface BreadcrumbItem {
  label: string
  href?: string
}

interface TopbarProps {
  breadcrumbs: BreadcrumbItem[]
  actions?: React.ReactNode
}

export default function Topbar({ breadcrumbs, actions }: TopbarProps) {
  const { toggleCollapsed, mobileOpen, setMobileOpen, setCmdOpen } = useShell()
  const { theme, toggleTheme } = useTheme()

  const handleSidebarToggle = () => {
    if (window.innerWidth <= 960) setMobileOpen(!mobileOpen)
    else toggleCollapsed()
  }

  return (
    <header style={{
      height: 52, flexShrink: 0,
      background: 'var(--surface)',
      borderBottom: '1px solid var(--border)',
      display: 'flex', alignItems: 'center', justifyContent: 'space-between',
      gap: 12, padding: '0 20px',
      position: 'sticky', top: 0, zIndex: 15,
    }}>
      {/* Left: sidebar toggle + breadcrumbs */}
      <div style={{ display: 'flex', alignItems: 'center', gap: 10, minWidth: 0, flex: 1 }}>
        <button
          type="button"
          className="btn btn-ghost btn-icon"
          onClick={handleSidebarToggle}
          title="Toggle sidebar ([)"
          aria-label="Toggle sidebar"
          style={{ flexShrink: 0 }}
        >
          <Icon name="panel-left" size={16} />
        </button>

        <nav aria-label="Breadcrumb" style={{ display: 'flex', alignItems: 'center', gap: 6, fontSize: 13, minWidth: 0 }}>
          {breadcrumbs.map((crumb, i) => {
            const isLast = i === breadcrumbs.length - 1
            return (
              <span key={i} style={{ display: 'flex', alignItems: 'center', gap: 6, minWidth: 0 }}>
                {i > 0 && <span style={{ color: 'var(--muted-2)' }}>›</span>}
                {crumb.href && !isLast ? (
                  <Link to={crumb.href} style={{ color: 'var(--muted)' }} className="ellipsis">
                    {crumb.label}
                  </Link>
                ) : (
                  <span
                    className="ellipsis"
                    style={{
                      color: isLast ? 'var(--ink)' : 'var(--muted)',
                      fontWeight: isLast ? 500 : 400,
                    }}
                  >
                    {crumb.label}
                  </span>
                )}
              </span>
            )
          })}
        </nav>
      </div>

      {/* Right: ⌘K search, theme toggle, page actions */}
      <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexShrink: 0 }}>
        {actions}
        <button
          type="button"
          className="btn btn-sm"
          onClick={() => setCmdOpen(true)}
          title="Search or jump (⌘K)"
          style={{ color: 'var(--muted)', gap: 8, height: 28 }}
        >
          <Icon name="search" size={13} />
          <span className="kbd">⌘K</span>
        </button>
        <button
          type="button"
          className="btn btn-ghost btn-icon"
          onClick={toggleTheme}
          title={`Switch to ${theme === 'light' ? 'dark' : 'light'} theme`}
          aria-label="Toggle theme"
          style={{ height: 28, width: 28 }}
        >
          <Icon name={theme === 'light' ? 'moon' : 'sun'} size={15} />
        </button>
      </div>
    </header>
  )
}
