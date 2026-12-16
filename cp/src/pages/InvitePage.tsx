import { useEffect, useState } from 'react'
import AuthCard, { FormError, Notice, SubmitButton } from '../components/AuthCard.tsx'
import { authApi, errorMessage } from '../lib/api.ts'
import { rememberEmail } from '../lib/auth.ts'
import type { AdminRole, AuthStatus } from '../lib/types.ts'
import { webauthnUnavailableReason } from '../lib/webauthn.ts'
import { OriginWarning, ceremonyError } from './LoginPage.tsx'

interface InvitePageProps {
  token: string
  status: AuthStatus | null
  onDone: () => void | Promise<void>
}

type Invite = { email: string; role: AdminRole; expires_at: number }

/** Landing page of an invite link: bind a passkey to the invited email. */
export default function InvitePage({ token, status, onDone }: InvitePageProps) {
  const [invite, setInvite] = useState<Invite | null>(null)
  const [loadError, setLoadError] = useState('')
  const [error, setError] = useState('')
  const [loading, setLoading] = useState(false)
  const unavailable = webauthnUnavailableReason()

  useEffect(() => {
    let cancelled = false
    setInvite(null)
    setLoadError('')
    setError('')
    authApi.peekInvite(token)
      .then((inv) => { if (!cancelled) setInvite(inv) })
      .catch((err) => { if (!cancelled) setLoadError(errorMessage(err)) })
    return () => { cancelled = true }
  }, [token])

  async function accept(e: React.FormEvent) {
    e.preventDefault()
    setLoading(true)
    setError('')
    try {
      await authApi.acceptInvite(token)
      if (invite) rememberEmail(invite.email)
      await onDone()
    } catch (err) {
      setError(ceremonyError(err))
    } finally {
      setLoading(false)
    }
  }

  if (loadError) {
    return (
      <AuthCard title="Invite unavailable" subtitle="This link is invalid, has expired, or was already used. Ask the owner for a new one.">
        <FormError message={loadError} />
        <a className="btn" href="#/" style={{ width: '100%', justifyContent: 'center' }}>Go to sign in</a>
      </AuthCard>
    )
  }

  if (!invite) {
    return (
      <AuthCard title="Loading invite…">
        <div style={{ display: 'flex', justifyContent: 'center', padding: 16 }}>
          <span className="spinner" style={{ width: 20, height: 20 }} />
        </div>
      </AuthCard>
    )
  }

  const expires = new Date(invite.expires_at * 1000).toLocaleString()

  return (
    <AuthCard
      title="You're invited"
      subtitle={<>Create a passkey to join as an <b>{invite.role}</b>. The link is single-use and expires {expires}.</>}
    >
      {status && <OriginWarning status={status} />}
      {unavailable && <Notice>{unavailable}</Notice>}
      <form onSubmit={accept}>
        <div style={{
          marginBottom: 16, padding: '10px 12px', borderRadius: 'var(--r-sm)',
          background: 'var(--surface-2)', border: '1px solid var(--border)', fontSize: 13,
        }}>
          <div style={{ fontSize: 11, color: 'var(--muted)', marginBottom: 2 }}>Email</div>
          <div style={{ fontWeight: 500 }}>{invite.email}</div>
        </div>
        <FormError message={error} />
        <SubmitButton loading={loading} disabled={!!unavailable}>Create passkey</SubmitButton>
      </form>
    </AuthCard>
  )
}
