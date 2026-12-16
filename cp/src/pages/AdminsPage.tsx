import { useState } from 'react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import Topbar from '../components/Topbar.tsx'
import Icon from '../components/Icon.tsx'
import Modal from '../components/Modal.tsx'
import Field from '../components/Field.tsx'
import { FormError } from '../components/AuthCard.tsx'
import { useToast } from '../components/Toast.tsx'
import { api, errorMessage } from '../lib/api.ts'
import { useSession } from '../lib/session.ts'
import type { AdminRole, AdminUserRow, CreatedInvite } from '../lib/types.ts'

function when(ts: number | null | undefined): string {
  if (!ts) return '—'
  return new Date(ts * 1000).toLocaleString()
}

function RoleBadge({ role }: { role: AdminRole }) {
  return <span className={`badge ${role === 'owner' ? 'badge-brand' : 'badge-info'}`}>{role}</span>
}

function Card({ title, sub, actions, children }: {
  title: string
  sub?: string
  actions?: React.ReactNode
  children: React.ReactNode
}) {
  return (
    <div className="card" style={{ marginBottom: 16 }}>
      <div style={{
        padding: '14px 20px', borderBottom: '1px solid var(--border)',
        display: 'flex', alignItems: 'center', gap: 12,
      }}>
        <div style={{ flex: 1 }}>
          <div style={{ fontWeight: 600, fontSize: 14 }}>{title}</div>
          {sub && <div style={{ fontSize: 12, color: 'var(--muted)', marginTop: 2 }}>{sub}</div>}
        </div>
        {actions}
      </div>
      {children}
    </div>
  )
}

export default function AdminsPage() {
  const { status } = useSession()
  const me = status.me
  const isOwner = me?.role === 'owner'
  const qc = useQueryClient()
  const { push } = useToast()

  const [inviteOpen, setInviteOpen] = useState(false)
  const [inviteEmail, setInviteEmail] = useState('')
  const [inviteError, setInviteError] = useState('')
  const [created, setCreated] = useState<CreatedInvite | null>(null)
  const [confirmRemove, setConfirmRemove] = useState<AdminUserRow | null>(null)

  const admins = useQuery({ queryKey: ['admins'], queryFn: api.admins, enabled: !!me })
  const invites = useQuery({ queryKey: ['admins', 'invites'], queryFn: api.adminInvites, enabled: isOwner })

  const invalidate = () => {
    void qc.invalidateQueries({ queryKey: ['admins'] })
  }

  const inviteMutation = useMutation({
    mutationFn: () => api.createAdminInvite(inviteEmail.trim()),
    onSuccess: (inv) => {
      setCreated(inv)
      setInviteError('')
      invalidate()
    },
    onError: (err) => setInviteError(errorMessage(err)),
  })

  const revokeMutation = useMutation({
    mutationFn: api.revokeAdminInvite,
    onSuccess: () => { push('Invite revoked', 'ok'); invalidate() },
    onError: (err) => push(errorMessage(err)),
  })

  const removeMutation = useMutation({
    mutationFn: api.deleteAdmin,
    onSuccess: () => { push('Administrator removed', 'ok'); setConfirmRemove(null); invalidate() },
    onError: (err) => push(errorMessage(err)),
  })

  function openInvite() {
    setInviteEmail('')
    setInviteError('')
    setCreated(null)
    setInviteOpen(true)
  }

  function copy(text: string) {
    if (!navigator.clipboard?.writeText) {
      push('Clipboard unavailable; copy the link manually')
      return
    }
    void navigator.clipboard
      .writeText(text)
      .then(() => push('Link copied', 'ok'))
      .catch(() => push('Could not copy link'))
  }

  if (!me) {
    return (
      <>
        <Topbar breadcrumbs={[{ label: 'Platform' }, { label: 'Administrators' }]} />
        <div className="page-pad" style={{ maxWidth: 960 }}>
          <div className="page-head">
            <h1 className="page-title">Administrators</h1>
            <p className="page-sub">
              No administrator exists yet. Run <code>apex admin invite --email you@example.com</code> on the
              gateway host to create the owner.
            </p>
          </div>
        </div>
      </>
    )
  }

  const rows = admins.data?.data ?? []

  return (
    <>
      <Topbar
        breadcrumbs={[{ label: 'Platform' }, { label: 'Administrators' }]}
        actions={isOwner && (
          <button type="button" className="btn btn-primary" onClick={openInvite}>
            <Icon name="plus" size={14} /> Invite admin
          </button>
        )}
      />
      <div className="page-pad" style={{ maxWidth: 960 }}>
        <div className="page-head">
          <h1 className="page-title">Administrators</h1>
          <p className="page-sub">
            People who can sign in to this control plane with a passkey. Only the owner can invite or remove admins.
          </p>
        </div>

        <Card title="Members" sub={`${rows.length} administrator${rows.length === 1 ? '' : 's'}`}>
          {admins.isLoading ? (
            <div style={{ padding: 32, display: 'flex', justifyContent: 'center' }}><span className="spinner" /></div>
          ) : (
            <table className="table">
              <thead>
                <tr>
                  <th>Email</th>
                  <th>Role</th>
                  <th>Passkeys</th>
                  <th>Last sign-in</th>
                  {isOwner && <th style={{ textAlign: 'right', width: 120 }}>Actions</th>}
                </tr>
              </thead>
              <tbody>
                {rows.map((u) => {
                  const self = u.id === me.id
                  const targetIsOwner = u.role === 'owner'
                  return (
                    <tr key={u.id} className="row-hover">
                      <td>
                        <span style={{ fontWeight: 500 }}>{u.email}</span>
                        {self && <span style={{ color: 'var(--muted)', fontSize: 12 }}> (you)</span>}
                      </td>
                      <td><RoleBadge role={u.role} /></td>
                      <td>{u.passkey_count}</td>
                      <td style={{ color: 'var(--muted)' }}>{when(u.last_login_at)}</td>
                      {isOwner && (
                        <td style={{ textAlign: 'right', whiteSpace: 'nowrap' }}>
                          <button
                            type="button"
                            className="btn btn-sm btn-ghost"
                            style={{ color: self || targetIsOwner ? undefined : 'var(--err)' }}
                            disabled={self || targetIsOwner}
                            title={self ? 'You cannot remove yourself' : targetIsOwner ? 'The owner cannot be removed' : undefined}
                            onClick={() => setConfirmRemove(u)}
                          >
                            Remove
                          </button>
                        </td>
                      )}
                    </tr>
                  )
                })}
              </tbody>
            </table>
          )}
        </Card>

        {isOwner && (
          <Card title="Pending invites" sub="Single-use links that have not been redeemed yet.">
            {(invites.data?.data ?? []).length === 0 ? (
              <div style={{ padding: '18px 20px', fontSize: 13, color: 'var(--muted)' }}>No pending invites.</div>
            ) : (
              <table className="table">
                <thead>
                  <tr>
                    <th>Email</th>
                    <th>Role</th>
                    <th>Expires</th>
                    <th style={{ textAlign: 'right', width: 120 }}>Actions</th>
                  </tr>
                </thead>
                <tbody>
                  {(invites.data?.data ?? []).map((inv) => (
                    <tr key={inv.id} className="row-hover">
                      <td>{inv.email}</td>
                      <td><RoleBadge role={inv.role} /></td>
                      <td style={{ color: 'var(--muted)' }}>{when(inv.expires_at)}</td>
                      <td style={{ textAlign: 'right' }}>
                        <button
                          type="button"
                          className="btn btn-sm btn-ghost"
                          style={{ color: 'var(--err)' }}
                          disabled={revokeMutation.isPending}
                          onClick={() => revokeMutation.mutate(inv.id)}
                        >
                          Revoke
                        </button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
          </Card>
        )}
      </div>

      <Modal
        open={inviteOpen}
        onClose={() => setInviteOpen(false)}
        title={created ? 'Invite link ready' : 'Invite admin'}
        footer={created ? (
          <button key="done" type="button" className="btn btn-primary" onClick={() => setInviteOpen(false)}>Done</button>
        ) : (
          <>
            <button type="button" className="btn" onClick={() => setInviteOpen(false)}>Cancel</button>
            <button
              type="submit"
              form="invite-form"
              className="btn btn-primary"
              disabled={!inviteEmail.trim() || inviteMutation.isPending}
            >
              {inviteMutation.isPending ? <span className="spinner" /> : 'Create link'}
            </button>
          </>
        )}
      >
        {created ? (
          <div>
            <p style={{ fontSize: 13, color: 'var(--ink-2)', marginTop: 0, lineHeight: 1.5 }}>
              Send this link to <b>{created.email}</b>. Opening it lets them bind a passkey and join as
              an <b>admin</b>. It works once and expires {when(created.expires_at)}.
            </p>
            <div style={{ display: 'flex', gap: 8 }}>
              <input
                className="input"
                readOnly
                value={created.link}
                onFocus={(e) => e.currentTarget.select()}
                style={{ flex: 1, fontFamily: 'var(--font-mono)', fontSize: 12 }}
              />
              <button type="button" className="btn" onClick={() => copy(created.link)}>
                <Icon name="copy" size={13} /> Copy
              </button>
            </div>
          </div>
        ) : (
          <form id="invite-form" onSubmit={(e) => { e.preventDefault(); inviteMutation.mutate() }}>
            <Field
              label="Email"
              required
              hint="Generates a single-use link to bind a passkey with the admin role."
            >
              <input
                className="input"
                type="email"
                value={inviteEmail}
                onChange={(e) => setInviteEmail(e.target.value)}
                placeholder="teammate@example.com"
                autoFocus
                style={{ width: '100%' }}
              />
            </Field>
            <FormError message={inviteError} />
          </form>
        )}
      </Modal>

      <Modal
        open={!!confirmRemove}
        onClose={() => setConfirmRemove(null)}
        title="Remove administrator"
        width={440}
        footer={
          <>
            <button type="button" className="btn" onClick={() => setConfirmRemove(null)}>Cancel</button>
            <button
              type="button"
              className="btn btn-primary"
              style={{ background: 'var(--err)', borderColor: 'var(--err)' }}
              disabled={removeMutation.isPending}
              onClick={() => confirmRemove && removeMutation.mutate(confirmRemove.id)}
            >
              Remove
            </button>
          </>
        }
      >
        <p style={{ fontSize: 13, margin: 0, lineHeight: 1.5 }}>
          Remove <b>{confirmRemove?.email}</b>? Their passkeys are deleted and any open session ends immediately.
        </p>
      </Modal>
    </>
  )
}
