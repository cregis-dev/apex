import { useState } from 'react'
import AuthCard, { FieldLabel, FormError, Notice, SubmitButton } from '../components/AuthCard.tsx'
import { ApiError, authApi } from '../lib/api.ts'
import { rememberEmail } from '../lib/auth.ts'
import type { AuthStatus } from '../lib/types.ts'
import { webauthnUnavailableReason } from '../lib/webauthn.ts'
import { OriginWarning, ceremonyError } from './LoginPage.tsx'

interface BootstrapPageProps {
  status: AuthStatus
  onDone: () => void | Promise<void>
}

/**
 * First-time setup: no administrators exist yet. Verify the admin key from
 * `config.json`, then bind the single owner's email to a passkey.
 */
export default function BootstrapPage({ status, onDone }: BootstrapPageProps) {
  const [step, setStep] = useState<'key' | 'owner'>('key')
  const [key, setKey] = useState('')
  const [email, setEmail] = useState('')
  const [error, setError] = useState('')
  const [loading, setLoading] = useState(false)
  const unavailable = webauthnUnavailableReason()

  async function submitKey(e: React.FormEvent) {
    e.preventDefault()
    if (!key.trim() || unavailable) return
    setLoading(true)
    setError('')
    try {
      const verdict = await authApi.verifyKey(key.trim())
      if (verdict === 'ok') {
        setStep('owner')
      } else if (verdict === 'invalid') {
        setError('Invalid admin key.')
      } else {
        setError('Could not reach the gateway.')
      }
    } finally {
      setLoading(false)
    }
  }

  async function submitOwner(e: React.FormEvent) {
    e.preventDefault()
    if (!email.trim() || unavailable) return
    setLoading(true)
    setError('')
    try {
      await authApi.bootstrap(email.trim(), key.trim())
      rememberEmail(email.trim())
      setKey('')
      await onDone()
    } catch (err) {
      // Another tab or CLI finished initializing in the meantime → jump to login.
      if (err instanceof ApiError && err.status === 409) {
        setKey('')
        await onDone()
        return
      }
      setError(ceremonyError(err))
    } finally {
      setLoading(false)
    }
  }

  if (step === 'key') {
    return (
      <AuthCard
        title="Set up administrators"
        subtitle="No administrator exists yet. Enter an admin key from global.auth_keys in config.json to continue."
      >
        <OriginWarning status={status} />
        {unavailable && <Notice>{unavailable}</Notice>}
        <form onSubmit={submitKey}>
          <div style={{ marginBottom: 16 }}>
            <FieldLabel htmlFor="bootstrap-key">Admin key</FieldLabel>
            <input
              id="bootstrap-key"
              className="input"
              type="password"
              autoComplete="off"
              value={key}
              onChange={(e) => setKey(e.target.value)}
              placeholder="sk-apex-…"
              autoFocus
              style={{ width: '100%', fontFamily: 'var(--font-mono)' }}
            />
          </div>
          <FormError message={error} />
          <SubmitButton loading={loading} disabled={!key.trim() || !!unavailable}>Continue</SubmitButton>
        </form>
      </AuthCard>
    )
  }

  return (
    <AuthCard
      title="Create the owner"
      subtitle="This account becomes the owner: it can invite and remove admins. After this, the control plane only accepts passkey sign-in."
      footer={<>The admin key keeps working for the API, CLI and scripts.</>}
    >
      <OriginWarning status={status} />
      {unavailable && <Notice>{unavailable}</Notice>}
      <form onSubmit={submitOwner}>
        <div style={{ marginBottom: 16 }}>
          <FieldLabel htmlFor="bootstrap-email">Your email</FieldLabel>
          <input
            id="bootstrap-email"
            className="input"
            type="email"
            autoComplete="username"
            value={email}
            onChange={(e) => setEmail(e.target.value)}
            placeholder="you@example.com"
            autoFocus
            style={{ width: '100%' }}
          />
        </div>
        <FormError message={error} />
        <SubmitButton loading={loading} disabled={!email.trim() || !!unavailable}>
          Create passkey
        </SubmitButton>
      </form>
    </AuthCard>
  )
}
