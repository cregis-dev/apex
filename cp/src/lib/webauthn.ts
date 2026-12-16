/**
 * Browser side of the passkey ceremonies.
 *
 * The gateway (webauthn-rs) sends options with binary fields as base64url
 * strings and expects the credential back in the same JSON shape that
 * `PublicKeyCredential.toJSON()` produces. Conversion is done by hand so it
 * works in browsers that predate `parseCreationOptionsFromJSON` / `toJSON`.
 */

/* eslint-disable @typescript-eslint/no-explicit-any */

function b64urlToBuf(value: string): ArrayBuffer {
  const b64 = value.replace(/-/g, '+').replace(/_/g, '/')
  const padded = b64 + '='.repeat((4 - (b64.length % 4)) % 4)
  const bin = atob(padded)
  const bytes = new Uint8Array(bin.length)
  for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i)
  return bytes.buffer
}

function bufToB64url(buf: ArrayBuffer | null | undefined): string | null {
  if (!buf) return null
  const bytes = new Uint8Array(buf)
  let bin = ''
  for (let i = 0; i < bytes.length; i++) bin += String.fromCharCode(bytes[i])
  return btoa(bin).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '')
}

/** Why passkeys can't be used here, or null if they can. */
export function webauthnUnavailableReason(): string | null {
  if (!window.isSecureContext) {
    return 'Passkeys need a secure context: open the control plane over HTTPS or via http://localhost.'
  }
  if (!window.PublicKeyCredential || !navigator.credentials) {
    return 'This browser does not support passkeys.'
  }
  return null
}

/** Turn a DOMException from the authenticator into something readable. */
export function describeWebauthnError(err: unknown): string {
  if (err instanceof DOMException) {
    switch (err.name) {
      case 'NotAllowedError':
        return 'The passkey prompt was cancelled or timed out.'
      case 'InvalidStateError':
        return 'This authenticator is already registered for this account.'
      case 'SecurityError':
        return 'The browser refused the request: this origin does not match the gateway\'s passkey configuration (admin_auth.rp_id / rp_origins).'
      case 'NotSupportedError':
        return 'No compatible authenticator is available.'
    }
    return err.message || err.name
  }
  return err instanceof Error ? err.message : String(err)
}

export async function createPasskey(options: { publicKey: any }): Promise<unknown> {
  const pk = options.publicKey
  const publicKey: PublicKeyCredentialCreationOptions = {
    ...pk,
    challenge: b64urlToBuf(pk.challenge),
    user: { ...pk.user, id: b64urlToBuf(pk.user.id) },
    excludeCredentials: (pk.excludeCredentials ?? []).map((c: any) => ({
      ...c,
      id: b64urlToBuf(c.id),
    })),
  }
  const cred = (await navigator.credentials.create({ publicKey })) as PublicKeyCredential | null
  if (!cred) throw new Error('No credential was created.')
  const response = cred.response as AuthenticatorAttestationResponse
  // CTAP2.1 hardware keys return numeric `credProtect` (1..3) in client
  // extension outputs, whereas webauthn-rs expects string enum variants and
  // does not trust unsigned client outputs anyway.
  const extensions = { ...(cred.getClientExtensionResults?.() ?? {}) } as Record<string, unknown>
  if (typeof extensions.credProtect === 'number') {
    delete extensions.credProtect
  }
  return {
    id: cred.id,
    rawId: bufToB64url(cred.rawId),
    type: cred.type,
    response: {
      attestationObject: bufToB64url(response.attestationObject),
      clientDataJSON: bufToB64url(response.clientDataJSON),
      transports: typeof response.getTransports === 'function' ? response.getTransports() : undefined,
    },
    extensions,
  }
}

export async function getPasskey(options: { publicKey: any }): Promise<unknown> {
  const pk = options.publicKey
  const publicKey: PublicKeyCredentialRequestOptions = {
    ...pk,
    challenge: b64urlToBuf(pk.challenge),
    allowCredentials: (pk.allowCredentials ?? []).map((c: any) => ({
      ...c,
      id: b64urlToBuf(c.id),
    })),
  }
  const cred = (await navigator.credentials.get({ publicKey })) as PublicKeyCredential | null
  if (!cred) throw new Error('No credential was returned.')
  const response = cred.response as AuthenticatorAssertionResponse
  return {
    id: cred.id,
    rawId: bufToB64url(cred.rawId),
    type: cred.type,
    response: {
      authenticatorData: bufToB64url(response.authenticatorData),
      clientDataJSON: bufToB64url(response.clientDataJSON),
      signature: bufToB64url(response.signature),
      userHandle: bufToB64url(response.userHandle),
    },
    extensions: cred.getClientExtensionResults?.() ?? {},
  }
}
