import type {
  AnalyticsResponse, AnalyticsParams,
  RecordsResponse, RecordsParams,
  AdminListResponse, AdminChannel, AdminRouter, AdminTeam,
  ChannelApiKeyEntry, TeamApiKeyEntry, ProviderTemplate,
  CreateTeamRequest, UpdateTeamRequest,
  CreateChannelRequest, UpdateChannelRequest, ChannelTestRequest, ChannelTestResult,
  ChannelModelsRequest, ChannelModelsResponse,
  CreateRouterRequest, UpdateRouterRequest,
  LimitPolicy, LimitPoliciesResponse, LimitBindingsUpdate,
  LimitSimulationRequest, LimitSimulationResult,
  CpInfo, PricingConfig, LogEntry,
  AuthStatus, AdminMe, AdminUserRow, AdminInviteRow, CreatedInvite, PasskeyRow,
  CeremonyStart, AdminRole,
} from './types.ts'
import { createPasskey, getPasskey } from './webauthn.ts'

class ApiError extends Error {
  constructor(public status: number, message: string) {
    super(message)
    this.name = 'ApiError'
  }
}

/** Extract a human-readable message from a gateway error body. */
export function errorMessage(err: unknown): string {
  if (err instanceof ApiError) {
    try {
      const body = JSON.parse(err.message)
      const msg = body?.error?.message ?? body?.error
      return typeof msg === 'string' && msg.length > 0
        ? msg
        : err.message || `HTTP ${err.status}`
    } catch {
      return err.message || `HTTP ${err.status}`
    }
  }
  return err instanceof Error ? err.message : String(err)
}

/** Fired when a signed-in session stops being accepted (expired / removed). */
export const UNAUTHORIZED_EVENT = 'apex:unauthorized'

async function req<T>(
  method: string,
  path: string,
  body?: unknown,
  extraHeaders?: Record<string, string>,
): Promise<T> {
  const res = await fetch(path, {
    method,
    credentials: 'same-origin',
    headers: {
      ...extraHeaders,
      ...(body ? { 'Content-Type': 'application/json' } : {}),
    },
    body: body ? JSON.stringify(body) : undefined,
  })

  if (!res.ok) {
    const text = await res.text().catch(() => res.statusText)
    const isSessionEndpoint = !path.startsWith('/api/cp/auth/') || path.startsWith('/api/cp/auth/passkeys')
    if (res.status === 401 && isSessionEndpoint) {
      window.dispatchEvent(new Event(UNAUTHORIZED_EVENT))
    }
    throw new ApiError(res.status, text)
  }

  return res.json() as Promise<T>
}

function qs(params: Record<string, string | number | undefined | null>): string {
  const p = new URLSearchParams()
  for (const [k, v] of Object.entries(params)) {
    if (v !== undefined && v !== '') p.set(k, String(v))
  }
  const s = p.toString()
  return s ? `?${s}` : ''
}

export const api = {
  analytics: (params: AnalyticsParams = {}) =>
    req<AnalyticsResponse>('GET', `/api/dashboard/analytics${qs(params as Record<string, string | number | undefined>)}`),

  records: (params: RecordsParams = {}) =>
    req<RecordsResponse>('GET', `/api/dashboard/records${qs(params as Record<string, string | number | undefined>)}`),

  record: (id: number) =>
    req<import('./types.ts').UsageRecord>('GET', `/api/dashboard/records/${id}`),

  channels: () =>
    req<AdminListResponse<AdminChannel>>('GET', '/admin/channels'),

  channelApiKeys: () =>
    req<AdminListResponse<ChannelApiKeyEntry>>('GET', '/admin/channels/api_keys'),

  providerTemplates: () =>
    req<AdminListResponse<ProviderTemplate>>('GET', '/api/cp/provider-templates'),

  createChannel: (body: CreateChannelRequest) =>
    req<AdminChannel>('POST', '/admin/channels', body),

  updateChannel: (name: string, body: UpdateChannelRequest) =>
    req<AdminChannel>('PATCH', `/admin/channels/${encodeURIComponent(name)}`, body),

  deleteChannel: (name: string) =>
    req<{ deleted: string }>('DELETE', `/admin/channels/${encodeURIComponent(name)}`),

  testChannel: (body: ChannelTestRequest) =>
    req<{ results: ChannelTestResult[] }>('POST', '/admin/channel-test', body),

  fetchChannelModels: (body: ChannelModelsRequest) =>
    req<ChannelModelsResponse>('POST', '/admin/channel-models', body),

  routers: () =>
    req<AdminListResponse<AdminRouter>>('GET', '/admin/routers'),

  createRouter: (body: CreateRouterRequest) =>
    req<AdminRouter>('POST', '/admin/routers', body),

  updateRouter: (name: string, body: UpdateRouterRequest) =>
    req<AdminRouter>('PATCH', `/admin/routers/${encodeURIComponent(name)}`, body),

  deleteRouter: (name: string) =>
    req<{ deleted: string }>('DELETE', `/admin/routers/${encodeURIComponent(name)}`),

  teams: () =>
    req<AdminListResponse<AdminTeam>>('GET', '/admin/teams'),

  teamApiKeys: () =>
    req<AdminListResponse<TeamApiKeyEntry>>('GET', '/admin/teams/api_keys'),

  // Reveal the *unmasked* api_key for a single team (admin-only).
  revealTeamApiKey: (id: string) =>
    req<{ id: string; api_key: string }>('GET', `/admin/teams/${encodeURIComponent(id)}/api_key`),

  // Rotate / reset the api_key for a single team (admin-only).
  resetTeamApiKey: (id: string, body?: { api_key?: string }) =>
    req<AdminTeam>('POST', `/admin/teams/${encodeURIComponent(id)}/api_key/reset`, body),

  createTeam: (body: CreateTeamRequest) =>
    req<AdminTeam>('POST', '/admin/teams', body),

  updateTeam: (id: string, body: UpdateTeamRequest) =>
    req<AdminTeam>('PATCH', `/admin/teams/${encodeURIComponent(id)}`, body),

  deleteTeam: (id: string) =>
    req<{ deleted: string }>('DELETE', `/admin/teams/${encodeURIComponent(id)}`),

  // --- limit policies ---

  limitPolicies: () =>
    req<LimitPoliciesResponse>('GET', '/admin/limit-policies'),

  createLimitPolicy: (body: LimitPolicy) =>
    req<LimitPolicy>('POST', '/admin/limit-policies', body),

  updateLimitPolicy: (name: string, body: Partial<Omit<LimitPolicy, 'name'>>) =>
    req<LimitPolicy>('PATCH', `/admin/limit-policies/${encodeURIComponent(name)}`, body),

  deleteLimitPolicy: (name: string) =>
    req<{ deleted: string }>('DELETE', `/admin/limit-policies/${encodeURIComponent(name)}`),

  updateLimitBindings: (body: LimitBindingsUpdate) =>
    req<{ default_policy: string | null; group_bindings: Record<string, string> }>(
      'PUT',
      '/admin/limit-policies/bindings',
      body,
    ),

  initLimitPolicyTemplates: () =>
    req<{ added: string[]; policies: LimitPolicy[] }>('POST', '/admin/limit-policies/init-templates', {}),

  simulateLimitPolicy: (body: LimitSimulationRequest) =>
    req<LimitSimulationResult>('POST', '/admin/limit-policies/simulate', body),

  cpInfo: () =>
    req<CpInfo>('GET', '/api/cp/info'),

  pricing: () =>
    req<PricingConfig>('GET', '/admin/pricing'),

  savePricing: (body: PricingConfig) =>
    req<PricingConfig>('PUT', '/admin/pricing', body),

  // --- administrators ---

  admins: () =>
    req<AdminListResponse<AdminUserRow> & { me: string }>('GET', '/admin/admins'),

  adminInvites: () =>
    req<AdminListResponse<AdminInviteRow>>('GET', '/admin/admins/invites'),

  createAdminInvite: (email: string) =>
    req<CreatedInvite>('POST', '/admin/admins/invites', { email }),

  revokeAdminInvite: (id: string) =>
    req<{ ok: boolean }>('DELETE', `/admin/admins/invites/${encodeURIComponent(id)}`),

  deleteAdmin: (id: string) =>
    req<{ ok: boolean }>('DELETE', `/admin/admins/${encodeURIComponent(id)}`),

  myPasskeys: () =>
    req<AdminListResponse<PasskeyRow>>('GET', '/api/cp/auth/passkeys'),

  deletePasskey: (id: string) =>
    req<{ ok: boolean }>('DELETE', `/api/cp/auth/passkeys/${encodeURIComponent(id)}`),
}

type SignedIn = { me: AdminMe }

/** Run start → browser authenticator → finish for a registration ceremony. */
async function registerCeremony<T>(
  startPath: string,
  finishPath: string,
  startBody?: unknown,
  label?: string,
  extraHeaders?: Record<string, string>,
): Promise<T> {
  const start = await req<CeremonyStart>('POST', startPath, startBody, extraHeaders)
  const credential = await createPasskey(start.options)
  return req<T>('POST', finishPath, { ceremony_id: start.ceremony_id, credential, label }, extraHeaders)
}

export const authApi = {
  status: () => req<AuthStatus>('GET', '/api/cp/auth/status'),

  /** Check an admin key during first-time setup (without sending cookies). */
  verifyKey: async (key: string): Promise<'ok' | 'invalid' | 'error'> => {
    if (!/^[\x20-\x7E]+$/.test(key)) return 'invalid'
    try {
      const res = await fetch('/api/cp/info', {
        credentials: 'omit',
        headers: { Authorization: `Bearer ${key}` },
      })
      if (res.ok) return 'ok'
      if (res.status === 401 || res.status === 403) return 'invalid'
      return 'error'
    } catch {
      return 'error'
    }
  },

  bootstrap: (email: string, adminKey: string) =>
    registerCeremony<SignedIn>(
      '/api/cp/auth/bootstrap/start',
      '/api/cp/auth/bootstrap/finish',
      { email },
      defaultLabel(),
      { Authorization: `Bearer ${adminKey}` },
    ),

  peekInvite: (token: string) =>
    req<{ email: string; role: AdminRole; expires_at: number }>('GET', `/api/cp/auth/invite/${encodeURIComponent(token)}`),

  acceptInvite: (token: string) => {
    const t = encodeURIComponent(token)
    return registerCeremony<SignedIn>(`/api/cp/auth/invite/${t}/start`, `/api/cp/auth/invite/${t}/finish`, undefined, defaultLabel())
  },

  login: async (email: string): Promise<SignedIn> => {
    const start = await req<CeremonyStart>('POST', '/api/cp/auth/login/start', { email })
    const credential = await getPasskey(start.options)
    return req<SignedIn>('POST', '/api/cp/auth/login/finish', { ceremony_id: start.ceremony_id, credential })
  },

  logout: () => req<{ ok: boolean }>('POST', '/api/cp/auth/logout'),

  addPasskey: (label?: string) =>
    registerCeremony<{ id: string }>('/api/cp/auth/passkeys/start', '/api/cp/auth/passkeys/finish', undefined, label || defaultLabel()),
}

/** A friendly default name for a new passkey, e.g. "Chrome on macOS". */
function defaultLabel(): string {
  const ua = navigator.userAgent
  const browser = /Edg\//.test(ua) ? 'Edge' : /Chrome\//.test(ua) ? 'Chrome' : /Firefox\//.test(ua) ? 'Firefox' : /Safari\//.test(ua) ? 'Safari' : 'Browser'
  const os = /iPhone|iPad/.test(ua) ? 'iOS' : /Android/.test(ua) ? 'Android' : /Mac OS X/.test(ua) ? 'macOS' : /Windows/.test(ua) ? 'Windows' : /Linux/.test(ua) ? 'Linux' : ''
  return os ? `${browser} on ${os}` : browser
}

/**
 * Subscribe to the gateway's live log stream.
 *
 * Consumes SSE over `fetch` rather than `EventSource` so the stream shares the
 * same session-cookie and 401 handling as every other API call. Replays a
 * backlog first, then streams live lines.
 *
 * Returns an unsubscribe function that aborts the in-flight request.
 */
export function streamLogs(
  params: { level?: string; after_seq?: number; limit?: number },
  handlers: {
    onEntry: (entry: LogEntry) => void
    onOpen?: () => void
    onError?: (err: unknown) => void
  },
): () => void {
  const controller = new AbortController()

  void (async () => {
    try {
      const res = await fetch(`/api/cp/logs/stream${qs(params)}`, {
        credentials: 'same-origin',
        headers: { Accept: 'text/event-stream' },
        signal: controller.signal,
      })
      if (!res.ok || !res.body) {
        if (res.status === 401) {
          window.dispatchEvent(new Event(UNAUTHORIZED_EVENT))
        }
        throw new ApiError(res.status, await res.text().catch(() => res.statusText))
      }
      handlers.onOpen?.()

      const reader = res.body.getReader()
      const decoder = new TextDecoder()
      let buffer = ''

      for (;;) {
        const { done, value } = await reader.read()
        if (done) break
        buffer += decoder.decode(value, { stream: true })

        // SSE frames are separated by a blank line; keep the trailing partial.
        const frames = buffer.split('\n\n')
        buffer = frames.pop() ?? ''
        for (const frame of frames) {
          const data = frame
            .split('\n')
            .filter((l) => l.startsWith('data:'))
            .map((l) => l.slice(5).trimStart())
            .join('\n')
          if (!data) continue // keep-alive comment frames carry no data
          try {
            handlers.onEntry(JSON.parse(data) as LogEntry)
          } catch {
            // Ignore a malformed frame rather than tearing down the stream.
          }
        }
      }
    } catch (err) {
      if (!controller.signal.aborted) handlers.onError?.(err)
    }
  })()

  return () => controller.abort()
}

export { ApiError }
