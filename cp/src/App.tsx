import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { createHashRouter, RouterProvider, Navigate, Outlet } from 'react-router'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { ToastProvider } from './components/Toast.tsx'
import Sidebar from './components/Sidebar.tsx'
import CommandPalette from './components/CommandPalette.tsx'
import { ThemeProvider } from './lib/theme.tsx'
import { ShellProvider } from './lib/shell.tsx'
import LoginPage from './pages/LoginPage.tsx'
import BootstrapPage from './pages/BootstrapPage.tsx'
import InvitePage from './pages/InvitePage.tsx'
import AdminsPage from './pages/AdminsPage.tsx'
import ProfilePage from './pages/ProfilePage.tsx'
import OverviewPage from './pages/OverviewPage.tsx'
import LiveTailPage from './pages/LiveTailPage.tsx'
import RecordsPage from './pages/RecordsPage.tsx'
import LogsPage from './pages/LogsPage.tsx'
import ChannelsPage from './pages/ChannelsPage.tsx'
import RoutersPage from './pages/RoutersPage.tsx'
import ModelsPage from './pages/ModelsPage.tsx'
import PricingPage from './pages/PricingPage.tsx'
import TeamsPage from './pages/TeamsPage.tsx'
import RateLimitsPage from './pages/RateLimitsPage.tsx'
import GovernancePage from './pages/GovernancePage.tsx'
import SettingsPage from './pages/SettingsPage.tsx'
import { UNAUTHORIZED_EVENT, authApi } from './lib/api.ts'
import { SessionContext, useSession, type SessionCtx } from './lib/session.ts'
import type { AuthStatus } from './lib/types.ts'

const qc = new QueryClient({
  defaultOptions: { queries: { retry: 1, staleTime: 30_000 } },
})

/** Red banner while the gateway is reachable without any credentials. */
function OpenModeBanner() {
  const { status } = useSession()
  if (!status.open_mode) return null
  return <OpenModeBannerInner />
}

function OpenModeBannerInner() {
  const ref = useRef<HTMLDivElement>(null)

  // The banner sits above modal backdrops; publish its height so modals can
  // keep their content clear of it (see Modal's padding-top).
  useEffect(() => {
    const el = ref.current
    if (!el) return
    const root = document.documentElement
    const scroller = el.parentElement
    const update = () => {
      const bottom = Math.max(0, el.getBoundingClientRect().bottom)
      root.style.setProperty('--top-banner-height', `${bottom}px`)
    }
    update()
    const observer = new ResizeObserver(update)
    observer.observe(el)
    scroller?.addEventListener('scroll', update, { passive: true })
    return () => {
      observer.disconnect()
      scroller?.removeEventListener('scroll', update)
      root.style.removeProperty('--top-banner-height')
    }
  }, [])

  return (
    <div ref={ref} role="alert" style={{
      padding: '8px 24px', fontSize: 12.5, lineHeight: 1.5,
      background: 'var(--err-soft)', color: 'var(--err)',
      borderBottom: '1px solid var(--border)',
      // Security warning: keep it readable above modal/drawer backdrops
      // (Modal 900, Drawer 800) but below toasts (1000).
      position: 'relative', zIndex: 950,
    }}>
      <b>Unprotected:</b> no admin key and no administrator are configured, so anyone who can reach this
      gateway can change it. Run <code>apex admin invite --email you@example.com</code> on the gateway host
      to create the owner.
    </div>
  )
}

function Shell() {
  return (
    <div style={{ display: 'flex', height: '100vh', background: 'var(--bg)' }}>
      <Sidebar />
      <div style={{ flex: 1, display: 'flex', flexDirection: 'column', minWidth: 0, overflowY: 'auto' }}>
        <OpenModeBanner />
        <Outlet />
      </div>
      <CommandPalette />
    </div>
  )
}

const router = createHashRouter([
  {
    path: '/',
    element: <Shell />,
    children: [
      { index: true, element: <Navigate to="/overview" replace /> },
      { path: 'overview', element: <OverviewPage /> },
      { path: 'live', element: <LiveTailPage /> },
      { path: 'records', element: <RecordsPage /> },
      { path: 'logs', element: <LogsPage /> },
      { path: 'channels', element: <ChannelsPage /> },
      { path: 'models', element: <ModelsPage /> },
      { path: 'routers', element: <RoutersPage /> },
      { path: 'pricing', element: <PricingPage /> },
      { path: 'teams', element: <TeamsPage /> },
      // Legacy keys URL kept for any bookmarked links; redirect to Teams.
      { path: 'keys', element: <Navigate to="/teams" replace /> },
      { path: 'limits', element: <RateLimitsPage /> },
      { path: 'governance', element: <GovernancePage /> },
      { path: 'admins', element: <AdminsPage /> },
      { path: 'profile', element: <ProfilePage /> },
      { path: 'settings', element: <SettingsPage /> },
      { path: '*', element: <Navigate to="/overview" replace /> },
    ],
  },
])

/** `#/invite/<token>` links are handled before the auth gate. */
function inviteToken(): string | null {
  const m = window.location.hash.match(/^#\/invite\/([^/?#]+)$/)
  return m ? m[1] : null
}

function FullPageSpinner() {
  return (
    <div style={{
      minHeight: '100vh', display: 'flex',
      alignItems: 'center', justifyContent: 'center',
      background: 'var(--bg)',
    }}>
      <span className="spinner" style={{ width: 20, height: 20 }} />
    </div>
  )
}

export default function App() {
  const [status, setStatus] = useState<AuthStatus | null>(null)
  const [loadError, setLoadError] = useState('')
  const [invite, setInvite] = useState<string | null>(inviteToken)
  const refreshInFlight = useRef<Promise<void> | null>(null)

  const refresh = useCallback((): Promise<void> => {
    if (refreshInFlight.current) return refreshInFlight.current
    const p = (async () => {
      try {
        const next = await authApi.status()
        if (!next.me && !next.open_mode) {
          qc.clear()
        }
        setStatus(next)
        setLoadError('')
      } catch {
        setLoadError('Could not reach the gateway.')
      } finally {
        refreshInFlight.current = null
      }
    })()
    refreshInFlight.current = p
    return p
  }, [])

  const signOut = useCallback(async () => {
    await authApi.logout().catch(() => undefined)
    qc.clear()
    window.location.hash = '#/'
    await refresh()
  }, [refresh])

  useEffect(() => { void refresh() }, [refresh])

  // A session that stops working mid-use (expired, admin removed) → re-check.
  useEffect(() => {
    const onUnauthorized = () => { void refresh() }
    window.addEventListener(UNAUTHORIZED_EVENT, onUnauthorized)
    return () => window.removeEventListener(UNAUTHORIZED_EVENT, onUnauthorized)
  }, [refresh])

  useEffect(() => {
    const onHash = () => setInvite(inviteToken())
    window.addEventListener('hashchange', onHash)
    return () => window.removeEventListener('hashchange', onHash)
  }, [])

  const session = useMemo<SessionCtx | null>(
    () => (status ? { status, refresh, signOut } : null),
    [status, refresh, signOut],
  )

  const afterSignIn = useCallback(async () => {
    qc.clear()
    await refresh()
  }, [refresh])

  let content: React.ReactNode
  if (invite) {
    content = (
      <InvitePage
        key={invite}
        token={invite}
        status={status}
        onDone={async () => {
          await afterSignIn()
          setInvite(null)
          window.location.hash = '#/overview'
          await router.navigate('/overview', { replace: true })
        }}
      />
    )
  } else if (!status) {
    content = loadError
      ? <div style={{ padding: 48, textAlign: 'center', color: 'var(--muted)' }}>{loadError}</div>
      : <FullPageSpinner />
  } else if (status.me || status.open_mode) {
    content = (
      <QueryClientProvider client={qc}>
        <RouterProvider router={router} />
      </QueryClientProvider>
    )
  } else if (!status.initialized) {
    content = <BootstrapPage status={status} onDone={afterSignIn} />
  } else {
    content = <LoginPage status={status} onLogin={afterSignIn} />
  }

  return (
    <ThemeProvider>
      <ShellProvider>
        <SessionContext.Provider value={session}>
          <ToastProvider>{content}</ToastProvider>
        </SessionContext.Provider>
      </ShellProvider>
    </ThemeProvider>
  )
}
