import type { CSSProperties } from 'react'
import Icon, { type IconName } from './Icon.tsx'

interface SectionCardProps {
  id?: string
  title: React.ReactNode
  subtitle?: React.ReactNode
  icon?: IconName
  actions?: React.ReactNode
  padded?: boolean
  style?: CSSProperties
  children: React.ReactNode
}

export default function SectionCard({
  id,
  title,
  subtitle,
  icon,
  actions,
  padded = false,
  style,
  children,
}: SectionCardProps) {
  return (
    <div id={id} className="card" style={{ overflow: 'hidden', ...style }}>
      <div className="card-head">
        <div style={{ display: 'flex', alignItems: 'center', gap: 8, minWidth: 0, flex: 1 }}>
          {icon && <Icon name={icon} size={14} style={{ color: 'var(--muted)', flexShrink: 0 }} />}
          <div style={{ minWidth: 0 }}>
            <div style={{ fontWeight: 600, fontSize: 14 }}>{title}</div>
            {subtitle && (
              <div style={{ fontSize: 12, color: 'var(--muted)', marginTop: 2 }}>{subtitle}</div>
            )}
          </div>
        </div>
        {actions && <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexShrink: 0 }}>{actions}</div>}
      </div>
      {padded ? <div style={{ padding: '16px 18px' }}>{children}</div> : children}
    </div>
  )
}
