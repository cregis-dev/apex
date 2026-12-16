import { useState } from 'react'
import { Navigate } from 'react-router'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import Topbar from '../components/Topbar.tsx'
import Icon from '../components/Icon.tsx'
import { useToast } from '../components/Toast.tsx'
import { api, authApi, errorMessage } from '../lib/api.ts'
import { useSession } from '../lib/session.ts'
import type { AdminRole } from '../lib/types.ts'
import { ceremonyError } from './LoginPage.tsx'

const MAX_PASSKEYS = 3

function when(ts: number | null | undefined): string {
  if (!ts) return '—'
  return new Date(ts * 1000).toLocaleString()
}

function RoleBadge({ role }: { role: AdminRole }) {
  return <span className={`badge ${role === 'owner' ? 'badge-brand' : 'badge-info'}`}>{role}</span>
}

function Row({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div style={{
      display: 'flex', alignItems: 'center', justifyContent: 'space-between',
      padding: '12px 20px', borderBottom: '1px solid var(--divider)',
    }}>
      <span style={{ fontSize: 13, color: 'var(--ink-2)' }}>{label}</span>
      <span style={{ fontSize: 13 }}>{children}</span>
    </div>
  )
}

export default function ProfilePage() {
  const { status, refresh } = useSession()
  const me = status.me
  const qc = useQueryClient()
  const { push } = useToast()
  const [passkeyBusy, setPasskeyBusy] = useState(false)

  const passkeys = useQuery({
    queryKey: ['passkeys'],
    queryFn: api.myPasskeys,
    enabled: !!me,
  })

  const syncPasskeys = () => {
    void qc.invalidateQueries({ queryKey: ['passkeys'] })
    void qc.invalidateQueries({ queryKey: ['admins'] })
    void refresh()
  }

  const deletePasskeyMutation = useMutation({
    mutationFn: api.deletePasskey,
    onSuccess: () => { push('Passkey removed', 'ok'); syncPasskeys() },
    onError: (err) => push(errorMessage(err)),
  })

  async function addPasskey() {
    setPasskeyBusy(true)
    try {
      await authApi.addPasskey()
      push('Passkey added', 'ok')
      syncPasskeys()
    } catch (err) {
      push(ceremonyError(err))
    } finally {
      setPasskeyBusy(false)
    }
  }

  if (!me) {
    return <Navigate to="/overview" replace />
  }

  const rows = passkeys.data?.data ?? []
  const count = passkeys.data ? rows.length : me.passkey_count
  const atLimit = count >= MAX_PASSKEYS

  return (
    <>
      <Topbar breadcrumbs={[{ label: 'Account' }, { label: 'Profile' }]} />
      <div className="page-pad" style={{ maxWidth: 880 }}>
        <div className="page-head">
          <h1 className="page-title">Profile</h1>
          <p className="page-sub">Your administrator account and registered passkeys.</p>
        </div>

        <div className="card" style={{ marginBottom: 16 }}>
          <div style={{ padding: '14px 20px', borderBottom: '1px solid var(--border)', fontWeight: 600, fontSize: 14 }}>
            Account
          </div>
          <Row label="Email">
            <span style={{ fontWeight: 500 }}>{me.email}</span>
          </Row>
          <Row label="Role">
            <RoleBadge role={me.role} />
          </Row>
          <div style={{
            display: 'flex', alignItems: 'center', justifyContent: 'space-between',
            padding: '12px 20px',
          }}>
            <span style={{ fontSize: 13, color: 'var(--ink-2)' }}>Passkeys</span>
            <span style={{ fontSize: 13, fontFamily: 'var(--font-mono)', color: 'var(--muted)' }}>
              {count} / {MAX_PASSKEYS}
            </span>
          </div>
        </div>

        <div className="card">
          <div style={{
            padding: '14px 20px', borderBottom: '1px solid var(--border)',
            display: 'flex', alignItems: 'center', gap: 12,
          }}>
            <div style={{ flex: 1 }}>
              <div style={{ fontWeight: 600, fontSize: 14 }}>My passkeys</div>
              <div style={{ fontSize: 12, color: 'var(--muted)', marginTop: 2 }}>
                Up to {MAX_PASSKEYS} passkeys per account. Add one on another device so you are not locked out if you lose one.
              </div>
            </div>
            <button
              type="button"
              className="btn btn-sm"
              onClick={addPasskey}
              disabled={passkeyBusy || atLimit}
              title={atLimit ? `Maximum of ${MAX_PASSKEYS} passkeys reached` : undefined}
            >
              {passkeyBusy ? <span className="spinner" /> : <><Icon name="key" size={13} /> Add passkey</>}
            </button>
          </div>

          {passkeys.isLoading ? (
            <div style={{ padding: 32, display: 'flex', justifyContent: 'center' }}><span className="spinner" /></div>
          ) : (
            <table className="table">
              <thead>
                <tr>
                  <th>Name</th>
                  <th>Added</th>
                  <th>Last used</th>
                  <th style={{ textAlign: 'right', width: 120 }}>Actions</th>
                </tr>
              </thead>
              <tbody>
                {rows.map((pk) => (
                  <tr key={pk.id} className="row-hover">
                    <td>{pk.label || <span style={{ color: 'var(--muted)' }}>Passkey</span>}</td>
                    <td style={{ color: 'var(--muted)' }}>{when(pk.created_at)}</td>
                    <td style={{ color: 'var(--muted)' }}>{when(pk.last_used_at)}</td>
                    <td style={{ textAlign: 'right' }}>
                      <button
                        type="button"
                        className="btn btn-sm btn-ghost"
                        style={{ color: rows.length <= 1 ? undefined : 'var(--err)' }}
                        disabled={rows.length <= 1 || deletePasskeyMutation.isPending}
                        title={rows.length <= 1 ? 'You must keep at least one passkey' : undefined}
                        onClick={() => deletePasskeyMutation.mutate(pk.id)}
                      >
                        Remove
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </div>
      </div>
    </>
  )
}
