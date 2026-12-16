import { createContext, useContext } from 'react'
import type { AuthStatus } from './types.ts'

export interface SessionCtx {
  status: AuthStatus
  /** Re-fetch /api/cp/auth/status (after sign-in, passkey changes, ...). */
  refresh: () => Promise<void>
  signOut: () => Promise<void>
}

export const SessionContext = createContext<SessionCtx | null>(null)

export function useSession(): SessionCtx {
  const ctx = useContext(SessionContext)
  if (!ctx) throw new Error('useSession outside SessionContext')
  return ctx
}
