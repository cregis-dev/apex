/**
 * Control-plane authentication helpers.
 *
 * Administrators sign in with a passkey; the gateway then sets an HttpOnly
 * session cookie that the browser sends automatically, so the SPA never holds
 * a long-lived secret.
 */

const LEGACY_KEY = 'apex_cp_token'

// Earlier versions persisted the admin key in web storage. Drop it.
try {
  localStorage.removeItem(LEGACY_KEY)
  sessionStorage.removeItem(LEGACY_KEY)
} catch {
  // Storage can be unavailable (privacy modes); nothing to clean then.
}

const LAST_EMAIL = 'apex_cp_last_email'

export function rememberEmail(email: string) {
  try { localStorage.setItem(LAST_EMAIL, email) } catch { /* ignore */ }
}

export function lastEmail(): string {
  try { return localStorage.getItem(LAST_EMAIL) ?? '' } catch { return '' }
}
