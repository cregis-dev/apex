import Icon from './Icon.tsx'

interface AuthCardProps {
  title: string
  subtitle?: React.ReactNode
  children: React.ReactNode
  footer?: React.ReactNode
}

/** Centered brand + card layout shared by the sign-in / setup / invite screens. */
export default function AuthCard({ title, subtitle, children, footer }: AuthCardProps) {
  return (
    <div style={{
      minHeight: '100vh', display: 'flex',
      alignItems: 'center', justifyContent: 'center',
      background: 'var(--bg)', padding: 16,
    }}>
      <div style={{ width: 380, maxWidth: '100%' }}>
        <div style={{ display: 'flex', alignItems: 'center', gap: 10, marginBottom: 32, justifyContent: 'center' }}>
          <div style={{
            width: 36, height: 36, borderRadius: 10,
            background: 'var(--brand)',
            display: 'flex', alignItems: 'center', justifyContent: 'center',
          }}>
            <Icon name="logo" size={18} style={{ color: '#fff' }} />
          </div>
          <div>
            <div style={{ fontWeight: 700, fontSize: 16, letterSpacing: '-0.01em' }}>Apex</div>
            <div style={{ fontSize: 11, letterSpacing: '0.08em', textTransform: 'uppercase', color: 'var(--muted)', fontWeight: 500 }}>Control Plane</div>
          </div>
        </div>

        <div className="card" style={{ padding: 24 }}>
          <h2 style={{ margin: '0 0 4px', fontSize: 16, fontWeight: 600 }}>{title}</h2>
          {subtitle && (
            <div style={{ margin: '0 0 20px', fontSize: 13, color: 'var(--muted)', lineHeight: 1.5 }}>
              {subtitle}
            </div>
          )}
          {children}
        </div>

        {footer && (
          <div style={{ textAlign: 'center', marginTop: 16, fontSize: 12, color: 'var(--muted)', lineHeight: 1.5 }}>
            {footer}
          </div>
        )}
      </div>
    </div>
  )
}

export function FormError({ message }: { message: string }) {
  if (!message) return null
  return (
    <div role="alert" style={{
      padding: '8px 12px', borderRadius: 'var(--r-sm)',
      background: 'var(--err-soft)', color: 'var(--err)',
      fontSize: 13, marginBottom: 14, lineHeight: 1.45,
    }}>
      {message}
    </div>
  )
}

export function Notice({ children }: { children: React.ReactNode }) {
  return (
    <div style={{
      padding: '8px 12px', borderRadius: 'var(--r-sm)',
      background: 'var(--warn-soft)', color: 'oklch(0.42 0.1 70)',
      fontSize: 12.5, marginBottom: 14, lineHeight: 1.45,
    }}>
      {children}
    </div>
  )
}

export function FieldLabel({ htmlFor, children }: { htmlFor: string; children: React.ReactNode }) {
  return (
    <label htmlFor={htmlFor} style={{ display: 'block', fontSize: 12, fontWeight: 500, color: 'var(--ink-2)', marginBottom: 6 }}>
      {children}
    </label>
  )
}

export function SubmitButton({ loading, disabled, children }: { loading: boolean; disabled?: boolean; children: React.ReactNode }) {
  return (
    <button
      type="submit"
      className="btn btn-primary"
      disabled={loading || disabled}
      style={{ width: '100%', justifyContent: 'center', height: 36 }}
    >
      {loading ? <span className="spinner" /> : children}
    </button>
  )
}
