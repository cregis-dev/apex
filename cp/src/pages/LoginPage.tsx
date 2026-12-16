import { useState } from 'react'
import AuthCard, { FieldLabel, FormError, Notice, SubmitButton } from '../components/AuthCard.tsx'
import { authApi, errorMessage } from '../lib/api.ts'
import { lastEmail, rememberEmail } from '../lib/auth.ts'
import type { AuthStatus } from '../lib/types.ts'
import { describeWebauthnError, webauthnUnavailableReason } from '../lib/webauthn.ts'

/** Shown when the current page origin is not one passkeys are bound to. */
export function OriginWarning({ status }: { status: AuthStatus }) {
  const origin = window.location.origin
  if (status.rp.origins.includes(origin)) return null
  return (
    <Notice>
      This page is served from <code>{origin}</code>, but passkeys are configured for{' '}
      <code>{status.rp.origins.join(', ')}</code>. Open the control plane from that address, or set{' '}
      <code>global.admin_auth.rp_id</code> and <code>rp_origins</code> in <code>config.json</code>.
    </Notice>
  )
}

export function ceremonyError(err: unknown): string {
  return err instanceof DOMException ? describeWebauthnError(err) : errorMessage(err)
}

interface LoginPageProps {
  status: AuthStatus
  onLogin: () => void | Promise<void>
}

export default function LoginPage({ status, onLogin }: LoginPageProps) {
  const [email, setEmail] = useState(lastEmail)
  const [error, setError] = useState('')
  const [loading, setLoading] = useState(false)
  const unavailable = webauthnUnavailableReason()

  async function handleSubmit(e: React.FormEvent) {
    e.preventDefault()
    if (!email.trim()) return
    setLoading(true)
    setError('')
    try {
      await authApi.login(email.trim())
      rememberEmail(email.trim())
      await onLogin()
    } catch (err) {
      setError(ceremonyError(err))
    } finally {
      setLoading(false)
    }
  }

  return (
    <AuthCard
      title="Sign in"
      subtitle="Use the passkey bound to your administrator email."
      footer={<>Lost your passkey? Ask the owner to remove and re-invite you, or run <code>apex admin remove</code> / <code>apex admin invite</code> on the gateway host.</>}
    >
      <OriginWarning status={status} />
      {unavailable && <Notice>{unavailable}</Notice>}
      <form onSubmit={handleSubmit}>
        <div style={{ marginBottom: 16 }}>
          <FieldLabel htmlFor="login-email">Email</FieldLabel>
          <input
            id="login-email"
            className="input"
            type="email"
            autoComplete="username webauthn"
            value={email}
            onChange={(e) => setEmail(e.target.value)}
            placeholder="you@example.com"
            autoFocus
            style={{ width: '100%' }}
          />
        </div>
        <FormError message={error} />
        <SubmitButton loading={loading} disabled={!email.trim() || !!unavailable}>
          Sign in with passkey
        </SubmitButton>
      </form>
    </AuthCard>
  )
}
