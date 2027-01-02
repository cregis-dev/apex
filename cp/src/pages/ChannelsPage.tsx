import { useEffect, useMemo, useRef, useState } from 'react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import Topbar from '../components/Topbar.tsx'
import './ChannelsPage.css'
import ProviderMark from '../components/ProviderMark.tsx'
import Icon from '../components/Icon.tsx'
import Empty from '../components/Empty.tsx'
import Modal from '../components/Modal.tsx'
import { useToast } from '../components/Toast.tsx'
import { api, errorMessage } from '../lib/api.ts'
import type {
  AdminChannel,
  ChannelModelsRequest,
  ChannelTestRequest,
  ChannelTestResult,
  CreateChannelRequest,
  PricingRule,
  ProviderTemplate,
  ProviderType,
  UpdateChannelRequest,
} from '../lib/types.ts'

const PROVIDER_TYPES: ProviderType[] = [
  'openai', 'anthropic', 'gemini', 'custom_dual',
  'deepseek', 'moonshot', 'minimax', 'ollama',
  'jina', 'openrouter', 'zai',
]

const PROTOCOL_LABEL: Record<ChannelTestResult['protocol'], string> = {
  openai: 'Base URL',
  anthropic: 'Anthropic URL',
  responses: 'Responses URL',
}

function templateKey(tpl: ProviderTemplate): string {
  return tpl.id || tpl.provider_type
}

function templateLabel(tpl: ProviderTemplate): string {
  return tpl.label || tpl.provider_type
}

function isVersionSegment(segment: string): boolean {
  return /^v\d+(\.\d+)?([-_]?(alpha|beta|rc)\d*)?$/i.test(segment || '')
}

function trimTrailingSlashes(url: string): string {
  return url.trim().replace(/\/+$/, '')
}

const NATIVE_ANTHROPIC_PROVIDERS: ProviderType[] = [
  'anthropic', 'custom_dual', 'deepseek', 'moonshot',
  'minimax', 'ollama', 'openrouter', 'zai',
]

function channelSupportsNativeAnthropic(providerType: ProviderType): boolean {
  return NATIVE_ANTHROPIC_PROVIDERS.includes(providerType)
}

function channelSupportsResponses(
  providerType: ProviderType,
  responsesBaseUrl: string,
): boolean {
  if (responsesBaseUrl.trim()) return true
  return providerType !== 'anthropic' && providerType !== 'gemini' && providerType !== 'jina'
}

/**
 * Mirrors backend `build_url_for_route` / adapter path mapping so the live
 * preview matches what Apex actually forwards upstream.
 */
function resolvePreviewUrl(
  baseUrl: string,
  path: string,
  providerType: ProviderType,
  kind: 'chat' | 'responses' | 'anthropic',
): string {
  let trimmed = trimTrailingSlashes(baseUrl)
  if (!trimmed) return '—'
  if (kind === 'anthropic' && !['anthropic', 'custom_dual', 'openrouter', 'ollama', 'zai'].includes(providerType)) {
    if (trimmed.endsWith('/v1')) trimmed = `${trimmed.slice(0, -3)}/anthropic`
    else if (!trimmed.endsWith('/anthropic')) trimmed = `${trimmed}/anthropic`
  }
  if ((kind === 'chat' || kind === 'responses') && ['deepseek', 'moonshot', 'minimax'].includes(providerType)) {
    if (trimmed.endsWith('/anthropic')) trimmed = `${trimmed.slice(0, -10)}/v1`
  }
  const cleanPath = path.replace(/^\/+/, '')
  const lastSeg = trimmed.split('/').pop() || ''
  if (providerType === 'deepseek' && kind === 'responses' && !isVersionSegment(lastSeg)) {
    return `${trimmed}/responses`
  }
  if (providerType === 'gemini' && kind === 'chat') {
    const stripped = cleanPath.startsWith('v1/') ? cleanPath.slice(3) : cleanPath
    return trimmed.includes('/openai') ? `${trimmed}/${stripped}` : `${trimmed}/openai/${stripped}`
  }
  if (kind === 'anthropic') {
    if (trimmed.endsWith('/v1') && cleanPath.startsWith('v1/')) {
      return `${trimmed}/${cleanPath.slice(3)}`
    }
    if (trimmed.endsWith('/v1beta') && cleanPath.startsWith('v1beta/')) {
      return `${trimmed}/${cleanPath.slice(7)}`
    }
    return `${trimmed}/${cleanPath}`
  }
  if (isVersionSegment(lastSeg) && cleanPath.startsWith('v1/')) {
    return `${trimmed}/${cleanPath.slice(3)}`
  }
  return `${trimmed}/${cleanPath}`
}

function normalizePastedEndpointUrl(raw: string): {
  baseUrl: string
  responsesOverride?: string
  notice?: { kind: 'ok' | 'warn'; text: string }
} {
  const trimmed = trimTrailingSlashes(raw)
  if (!trimmed) return { baseUrl: trimmed }

  // Special case: Z.AI Coding Plan `/paas/v4` does not serve Responses API.
  if (/api\.z\.ai\/api\/(coding\/)?paas\/v4\/(v1\/)?responses$/i.test(trimmed)) {
    const base = trimmed.replace(/\/(v1\/)?responses$/i, '')
    return {
      baseUrl: base,
      responsesOverride: 'https://api.z.ai/api/v1',
      notice: {
        kind: 'warn',
        text: 'Detected Z.AI /paas/v4 Responses URL: kept Base URL as /paas/v4 and set Responses base URL to https://api.z.ai/api/v1.',
      },
    }
  }

  const suffixes: [string, string][] = [
    ['/v1/chat/completions', '/v1'],
    ['/chat/completions', ''],
    ['/v1/responses/input_tokens', '/v1'],
    ['/responses/input_tokens', ''],
    ['/v1/responses', '/v1'],
    ['/responses', ''],
    ['/v1/messages', '/v1'],
    ['/messages', ''],
  ]
  const lower = trimmed.toLowerCase()
  for (const [suf, keep] of suffixes) {
    if (lower.endsWith(suf)) {
      const prefix = trimmed.slice(0, trimmed.length - suf.length)
      const lastSeg = prefix.split('/').pop() || ''
      const cleaned = trimTrailingSlashes(isVersionSegment(lastSeg) ? prefix : `${prefix}${keep}`)
      return {
        baseUrl: cleaned,
        notice: {
          kind: 'ok',
          text: `Stripped endpoint suffix "${suf}" — normalized Base URL to ${cleaned}.`,
        },
      }
    }
  }
  return { baseUrl: trimmed }
}

function findMatchingPresetKey(
  templates: ProviderTemplate[],
  providerType: ProviderType,
  baseUrl: string,
  responsesUrl: string,
  anthropicUrl: string,
): string {
  const b = trimTrailingSlashes(baseUrl)
  const r = trimTrailingSlashes(responsesUrl)
  const a = trimTrailingSlashes(anthropicUrl)
  const exact = templates.find(
    (t) =>
      t.provider_type === providerType &&
      trimTrailingSlashes(t.base_url) === b &&
      trimTrailingSlashes(t.responses_base_url ?? '') === r &&
      trimTrailingSlashes(t.anthropic_base_url ?? '') === a,
  )
  if (exact) return templateKey(exact)
  const byTypeAndBase = templates.find(
    (t) => t.provider_type === providerType && trimTrailingSlashes(t.base_url) === b,
  )
  if (byTypeAndBase) return templateKey(byTypeAndBase)
  return `custom:${providerType}`
}

const OUTCOME_DOT: Record<ChannelTestResult['outcome'], string> = {
  ok: 'dot-ok',
  warn: 'dot-warn',
  error: 'dot-err',
  skipped: 'dot-muted',
}

function isGlobPattern(model: string): boolean {
  return /[*?[\]]/.test(model)
}

function originOf(url: string): string | null {
  try {
    return new URL(url.trim()).origin
  } catch {
    return null
  }
}

let rowUidSeq = 0
function nextRowUid(): string {
  rowUidSeq += 1
  return `m-${rowUidSeq}`
}

type ModelVerificationStatus = 'fetched' | 'tested' | 'saved' | 'unverified' | 'failed'

/**
 * One unified row merging `channel.models` and `channel.model_map`:
 * - `id`: exposed model ID requested by clients & returned by `/models`
 * - `upstream`: optional upstream model ID (empty means passthrough = `id`)
 */
interface ChannelModelRow {
  uid: string
  id: string
  upstream: string
  status: ModelVerificationStatus
  verifiedSig?: string
  latencyMs?: number
  lastError?: string
}

interface ChannelFormState {
  name: string
  preset_key: string
  provider_type: ProviderType
  base_url: string
  anthropic_base_url: string
  responses_base_url: string
  api_key: string
  keep_existing_key: boolean
  pricing: string
  rows: ChannelModelRow[]
}

function emptyForm(): ChannelFormState {
  return {
    name: '',
    preset_key: 'openai',
    provider_type: 'openai',
    base_url: '',
    anthropic_base_url: '',
    responses_base_url: '',
    api_key: '',
    keep_existing_key: false,
    pricing: '',
    rows: [],
  }
}

function channelToForm(ch: AdminChannel, templates: ProviderTemplate[]): ChannelFormState {
  const modelMap = ch.model_map ?? {}
  const mapEntries = Object.entries(modelMap)
  const mapByKey = new Map<string, string>(mapEntries)
  const seen = new Set<string>()
  const rows: ChannelModelRow[] = []

  for (const rawId of ch.models ?? []) {
    const id = rawId.trim()
    if (!id || seen.has(id)) continue
    seen.add(id)
    const mapped = mapByKey.get(id)?.trim() ?? ''
    rows.push({
      uid: nextRowUid(),
      id,
      upstream: mapped && mapped !== id ? mapped : '',
      status: 'saved',
    })
  }
  for (const [rawId, rawUpstream] of mapEntries) {
    const id = rawId.trim()
    if (!id || seen.has(id)) continue
    seen.add(id)
    const upstream = rawUpstream.trim()
    rows.push({
      uid: nextRowUid(),
      id,
      upstream: upstream && upstream !== id ? upstream : '',
      status: 'saved',
    })
  }

  const responsesUrl = ch.responses_base_url ?? ''
  const anthropicUrl = ch.anthropic_base_url ?? ''
  return {
    name: ch.name,
    preset_key: findMatchingPresetKey(
      templates,
      ch.provider_type,
      ch.base_url,
      responsesUrl,
      anthropicUrl,
    ),
    provider_type: ch.provider_type,
    base_url: ch.base_url,
    anthropic_base_url: anthropicUrl,
    responses_base_url: responsesUrl,
    api_key: '',
    keep_existing_key: true,
    pricing: ch.pricing ?? '',
    rows,
  }
}

function endpointSignature(form: Pick<
  ChannelFormState,
  'provider_type' | 'base_url' | 'anthropic_base_url' | 'responses_base_url' | 'keep_existing_key' | 'api_key'
>): string {
  return JSON.stringify([
    form.provider_type,
    form.base_url.trim(),
    form.anthropic_base_url.trim(),
    form.responses_base_url.trim(),
    form.keep_existing_key,
    form.api_key,
  ])
}

function rowTestSignature(
  form: Pick<
    ChannelFormState,
    'provider_type' | 'base_url' | 'anthropic_base_url' | 'responses_base_url' | 'keep_existing_key' | 'api_key'
  >,
  id: string,
  upstream: string,
): string {
  const effectiveUpstream = upstream.trim() || id.trim()
  return JSON.stringify([endpointSignature(form), effectiveUpstream])
}

function pairKey(id: string, upstream: string): string {
  const trimmedId = id.trim()
  const trimmedUp = upstream.trim()
  return JSON.stringify([trimmedId, trimmedUp && trimmedUp !== trimmedId ? trimmedUp : ''])
}

/**
 * Convert unified rows back into API fields.
 * Built with `Object.fromEntries` so a `__proto__` model key is preserved as
 * an own property instead of hitting `Object.prototype`'s accessor.
 */
function rowsToPayload(rows: ChannelModelRow[]): {
  models: string[]
  model_map: Record<string, string>
} {
  const seen = new Set<string>()
  const models: string[] = []
  const mapEntries: [string, string][] = []
  for (const row of rows) {
    const id = row.id.trim()
    if (!id || seen.has(id)) continue
    seen.add(id)
    models.push(id)
    const upstream = row.upstream.trim()
    if (upstream && upstream !== id) {
      mapEntries.push([id, upstream])
    }
  }
  return {
    models,
    model_map: Object.fromEntries(mapEntries),
  }
}

function sameModelMap(a: Record<string, string>, b: Record<string, string>): boolean {
  const ka = Object.keys(a)
  const kb = Object.keys(b)
  return (
    ka.length === kb.length &&
    ka.every((k) => Object.prototype.hasOwnProperty.call(b, k) && b[k] === a[k])
  )
}

function sameStringList(a: string[], b: string[]): boolean {
  return a.length === b.length && a.every((v, i) => v === b[i])
}

function duplicateExposedIds(rows: ChannelModelRow[]): string[] {
  const seen = new Set<string>()
  const dupes = new Set<string>()
  for (const row of rows) {
    const id = row.id.trim()
    if (!id) continue
    if (seen.has(id)) dupes.add(id)
    seen.add(id)
  }
  return [...dupes]
}

function probePassed(results: ChannelTestResult[]): boolean {
  return (
    results.length > 0 &&
    results.every((r) => r.outcome === 'ok' || r.outcome === 'skipped') &&
    results.some((r) => r.outcome === 'ok')
  )
}

function probeLatency(results: ChannelTestResult[]): number | undefined {
  const ok = results.find((r) => r.outcome === 'ok' && r.latency_ms !== undefined)
  return ok?.latency_ms
}

function probeFailureSummary(results: ChannelTestResult[]): string {
  const bad = results.find((r) => r.outcome === 'error' || r.outcome === 'warn')
  if (!bad) return 'Probe did not confirm the model.'
  return bad.detail ? `${bad.message} (${bad.detail})` : bad.message
}

function EndpointLine({ label, url }: { label: string; url: string }) {
  return (
    <div className="channel-endpoint" title={`${label}: ${url}`}>
      <span className="channel-endpoint-label">{label}</span>
      <span className="channel-endpoint-url">{url}</span>
    </div>
  )
}

function debugReport(r: ChannelTestResult): string {
  const d = r.debug
  const lines = [
    `${PROTOCOL_LABEL[r.protocol]} · ${r.outcome.toUpperCase()}`,
    `${d?.method ?? ''} ${r.url ?? ''}`.trim(),
    r.status ? `HTTP ${r.status}${r.latency_ms !== undefined ? ` · ${r.latency_ms} ms` : ''}` : '',
    r.message,
    d?.error ? `\nError:\n${d.error}` : '',
    d?.request_body ? `\nRequest body:\n${d.request_body}` : '',
    d?.response_headers?.length
      ? `\nResponse headers:\n${d.response_headers.map(([k, v]) => `${k}: ${v}`).join('\n')}`
      : '',
    d?.response_body ? `\nResponse body:\n${d.response_body}` : '',
  ]
  return lines.filter(Boolean).join('\n')
}

function ProbeDebugView({ result }: { result: ChannelTestResult }) {
  const { push } = useToast()
  const d = result.debug!
  const failed = result.outcome === 'error' || result.outcome === 'warn'
  const headers = d.response_headers ?? []

  const copy = () => {
    if (!navigator.clipboard?.writeText) {
      push('Clipboard unavailable here (needs HTTPS) — select the text instead')
      return
    }
    navigator.clipboard.writeText(debugReport(result)).then(
      () => push('Debug info copied', 'ok'),
      () => push('Could not copy to clipboard'),
    )
  }

  return (
    <div className="channel-test-debug">
      {failed && d.error && (
        <div>
          <div className="channel-test-debug-label">Error</div>
          <pre className="channel-test-pre is-err">{d.error}</pre>
        </div>
      )}
      {failed && d.response_body && (
        <div>
          <div className="channel-test-debug-label">Response body</div>
          <pre className="channel-test-pre is-err">{d.response_body}</pre>
        </div>
      )}
      <details>
        <summary>{failed ? 'Request & response headers' : 'Show raw exchange'}</summary>
        <div className="channel-test-debug-inner">
          <div>
            <div className="channel-test-debug-label">Request</div>
            <pre className="channel-test-pre">{`${d.method} ${result.url ?? ''}`}{d.request_body ? `\n\n${d.request_body}` : ''}</pre>
          </div>
          {headers.length > 0 && (
            <div>
              <div className="channel-test-debug-label">Response headers</div>
              <pre className="channel-test-pre">{headers.map(([k, v]) => `${k}: ${v}`).join('\n')}</pre>
            </div>
          )}
          {!failed && d.response_body && (
            <div>
              <div className="channel-test-debug-label">Response body</div>
              <pre className="channel-test-pre">{d.response_body}</pre>
            </div>
          )}
        </div>
      </details>
      <button type="button" className="channel-test-copy" onClick={copy}>
        <Icon name="copy" size={11} /> Copy debug info
      </button>
    </div>
  )
}

interface LastProbeState {
  label: string
  passed: boolean
  results?: ChannelTestResult[]
  error?: string
}

function StatusBadge({ row }: { row: ChannelModelRow }) {
  switch (row.status) {
    case 'fetched':
      return <span className="channel-pill is-info" title="Confirmed in upstream /models">From upstream</span>
    case 'tested':
      return (
        <span className="channel-pill is-ok" title={row.latencyMs !== undefined ? `Passed live probe (${row.latencyMs} ms)` : 'Passed live probe'}>
          <Icon name="check" size={10} />
          {row.latencyMs !== undefined ? `Verified · ${row.latencyMs}ms` : 'Verified'}
        </span>
      )
    case 'saved':
      return <span className="channel-pill is-muted" title="Already saved on this channel">Saved</span>
    case 'failed':
      return (
        <span className="channel-pill is-err" title={row.lastError || 'Live probe failed'}>
          <Icon name="alert" size={10} /> Failed
        </span>
      )
    case 'unverified':
      return (
        <span className="channel-pill is-warn" title="Run test to verify before saving">
          Needs test
        </span>
      )
  }
}

interface ChannelEditorProps {
  open: boolean
  mode: 'create' | 'edit'
  initial: ChannelFormState
  templates: ProviderTemplate[]
  rules: PricingRule[]
  busy: boolean
  error?: string
  onCancel: () => void
  onSubmit: (form: ChannelFormState) => void
}

function ChannelEditor({
  open, mode, initial, templates, rules, busy, error, onCancel, onSubmit,
}: ChannelEditorProps) {
  const [form, setForm] = useState<ChannelFormState>(initial)
  const [syncedInitial, setSyncedInitial] = useState<ChannelFormState | null>(open ? initial : null)
  const [fetching, setFetching] = useState(false)
  const [fetchedModels, setFetchedModels] = useState<string[] | null>(null)
  const [fetchNotice, setFetchNotice] = useState<{ kind: 'err' | 'info'; text: string; detail?: string } | null>(null)
  const [pickerOpen, setPickerOpen] = useState(false)
  const [search, setSearch] = useState('')
  const [addId, setAddId] = useState('')
  const [addUpstream, setAddUpstream] = useState('')
  const [addError, setAddError] = useState<string | undefined>()
  const [testingKey, setTestingKey] = useState<string | null>(null)
  const [batchTesting, setBatchTesting] = useState(false)
  const [lastProbe, setLastProbe] = useState<LastProbeState | null>(null)
  const [advUrlsOpen, setAdvUrlsOpen] = useState(false)
  const [pasteNotice, setPasteNotice] = useState<{ kind: 'ok' | 'warn'; text: string } | null>(null)
  const [probeResponses, setProbeResponses] = useState(false)
  const fetchSeq = useRef(0)
  const probeSeq = useRef(0)
  const prevEndpointSigRef = useRef<string>(endpointSignature(initial))

  const initialEndpointSig = useMemo(() => endpointSignature(initial), [initial])
  const initialSavedKeys = useMemo(() => {
    const keys = new Set<string>()
    for (const r of initial.rows) {
      keys.add(pairKey(r.id, r.upstream))
    }
    return keys
  }, [initial])

  // Reset form and transient fetch/test state whenever modal opens with new initial values.
  useEffect(() => {
    if (open) {
      fetchSeq.current += 1
      probeSeq.current += 1
      prevEndpointSigRef.current = endpointSignature(initial)
      setSyncedInitial(initial)
      setForm(initial)
      setFetching(false)
      setFetchedModels(null)
      setFetchNotice(null)
      setPickerOpen(false)
      setSearch('')
      setAddId('')
      setAddUpstream('')
      setAddError(undefined)
      setTestingKey(null)
      setBatchTesting(false)
      setLastProbe(null)
      setAdvUrlsOpen(Boolean(initial.responses_base_url.trim() || initial.anthropic_base_url.trim()))
      setPasteNotice(null)
      setProbeResponses(Boolean(initial.responses_base_url.trim()))
    } else {
      fetchSeq.current += 1
      probeSeq.current += 1
      setSyncedInitial(null)
    }
  }, [open, initial])

  const fetchedSet = useMemo(() => new Set(fetchedModels ?? []), [fetchedModels])
  const currentTemplate = templates.find((t) => templateKey(t) === form.preset_key)
    ?? templates.find((t) => t.provider_type === form.provider_type)
  const currentEndpointSig = endpointSignature(form)

  const groupedTemplates = useMemo(() => {
    const groups = new Map<string, ProviderTemplate[]>()
    for (const tpl of templates) {
      const g = tpl.group || 'Other'
      const arr = groups.get(g) ?? []
      arr.push(tpl)
      groups.set(g, arr)
    }
    return [...groups.entries()]
  }, [templates])

  function evaluateStatus(
    row: ChannelModelRow,
    targetForm: ChannelFormState,
    availableFetched: Set<string>,
  ): ModelVerificationStatus {
    const id = row.id.trim()
    const upstream = row.upstream.trim()
    const effectiveUpstream = upstream || id
    if (effectiveUpstream && availableFetched.has(effectiveUpstream)) return 'fetched'
    if (
      mode === 'edit' &&
      endpointSignature(targetForm) === initialEndpointSig &&
      initialSavedKeys.has(pairKey(id, upstream))
    ) {
      return 'saved'
    }
    if (row.verifiedSig && id && row.verifiedSig === rowTestSignature(targetForm, id, upstream)) {
      return 'tested'
    }
    return 'unverified'
  }

  // Invalidate fetched list, in-flight probes, and affected row statuses whenever
  // connection settings change. Running in an effect avoids stale closures and
  // keeps state updaters pure under React StrictMode.
  useEffect(() => {
    if (!open || syncedInitial !== initial) return
    if (currentEndpointSig === prevEndpointSigRef.current) return
    prevEndpointSigRef.current = currentEndpointSig
    fetchSeq.current += 1
    probeSeq.current += 1
    setFetching(false)
    setFetchedModels(null)
    setPickerOpen(false)
    setFetchNotice(null)
    setLastProbe(null)
    setAddError(undefined)
    setTestingKey(null)
    setBatchTesting(false)
    const emptyFetched = new Set<string>()
    setForm((prev) => ({
      ...prev,
      rows: prev.rows.map((r) => {
        const nextStatus = evaluateStatus(r, prev, emptyFetched)
        return nextStatus === r.status
          ? r
          : { ...r, status: nextStatus, lastError: nextStatus === 'failed' ? r.lastError : undefined }
      }),
    }))
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, syncedInitial, initial, currentEndpointSig])

  function handlePresetChange(value: string) {
    setPasteNotice(null)
    if (value.startsWith('custom:')) {
      const pt = value.slice('custom:'.length) as ProviderType
      setForm((f) => ({ ...f, preset_key: value, provider_type: pt }))
      return
    }
    const tpl = templates.find((t) => templateKey(t) === value)
    if (!tpl) return
    const nextResponses = tpl.responses_base_url ?? ''
    const nextAnthropic = tpl.anthropic_base_url ?? ''
    setForm((f) => {
      if (mode === 'create') {
        return {
          ...f,
          preset_key: value,
          provider_type: tpl.provider_type,
          base_url: tpl.base_url,
          responses_base_url: nextResponses,
          anthropic_base_url: nextAnthropic,
        }
      }
      return {
        ...f,
        preset_key: value,
        provider_type: tpl.provider_type,
        base_url: f.base_url.trim() ? f.base_url : tpl.base_url,
        responses_base_url: f.responses_base_url.trim() ? f.responses_base_url : nextResponses,
        anthropic_base_url: f.anthropic_base_url.trim() ? f.anthropic_base_url : nextAnthropic,
      }
    })
    if (mode === 'create') {
      setAdvUrlsOpen(Boolean(nextResponses || nextAnthropic))
      setProbeResponses(Boolean(nextResponses))
    } else if (nextResponses || nextAnthropic) {
      setAdvUrlsOpen(true)
    }
  }

  function applyDefaults() {
    if (!currentTemplate) return
    setPasteNotice(null)
    const nextResponses = currentTemplate.responses_base_url ?? ''
    const nextAnthropic = currentTemplate.anthropic_base_url ?? ''
    setForm((f) => ({
      ...f,
      base_url: currentTemplate.base_url,
      responses_base_url: nextResponses,
      anthropic_base_url: nextAnthropic,
    }))
    if (nextResponses || nextAnthropic) setAdvUrlsOpen(true)
  }

  function handleBaseUrlNormalize(raw: string) {
    const res = normalizePastedEndpointUrl(raw)
    if (!res.notice) return
    setForm((f) => ({
      ...f,
      base_url: res.baseUrl,
      responses_base_url: res.responsesOverride ? res.responsesOverride : f.responses_base_url,
    }))
    if (res.responsesOverride) {
      setAdvUrlsOpen(true)
      setProbeResponses(true)
    }
    setPasteNotice(res.notice)
  }

  const idInvalid = mode === 'create' && !form.name.trim()
  const baseInvalid = !form.base_url.trim()
  const keyInvalid = mode === 'create'
    ? !form.api_key.trim()
    : !form.keep_existing_key && !form.api_key.trim()

  const savedOrigins = [initial.base_url, initial.anthropic_base_url, initial.responses_base_url]
    .map(originOf)
    .filter(Boolean)
  const storedKeyToNewHost = mode === 'edit' && form.keep_existing_key
    && [form.base_url, form.anthropic_base_url, form.responses_base_url]
      .filter((u) => u.trim())
      .map(originOf)
      .some((o) => o !== null && !savedOrigins.includes(o))
  const storedKeyToNewBaseHost = mode === 'edit' && form.keep_existing_key
    && (() => {
      const o = originOf(form.base_url)
      return o !== null && !savedOrigins.includes(o)
    })()

  const testBlockedReason = baseInvalid
    ? 'Enter a base URL first'
    : keyInvalid
      ? 'Enter an API key first'
      : storedKeyToNewHost
        ? 'Host changed — tick “Replace the current key” and enter the key to test'
        : undefined

  const fetchBlockedReason = baseInvalid
    ? 'Enter a base URL first'
    : keyInvalid
      ? 'Enter an API key first'
      : storedKeyToNewBaseHost
        ? 'Base URL host changed — tick “Replace the current key” and enter the key to fetch'
        : undefined

  async function probeModel(exposedId: string, upstream: string): Promise<ChannelTestResult[]> {
    const id = exposedId.trim()
    const up = upstream.trim()
    const canProbeResponses = channelSupportsResponses(form.provider_type, form.responses_base_url)
    const body: ChannelTestRequest = {
      provider_type: form.provider_type,
      base_url: form.base_url.trim(),
      anthropic_base_url: form.anthropic_base_url.trim() || null,
      responses_base_url: form.responses_base_url.trim() || null,
      test_responses: canProbeResponses && (probeResponses || Boolean(form.responses_base_url.trim())),
      model_map: up && up !== id ? Object.fromEntries([[id, up]]) : null,
      model: id,
    }
    if (mode === 'edit') body.name = initial.name
    if (mode === 'create' || !form.keep_existing_key) body.api_key = form.api_key
    const res = await api.testChannel(body)
    return res.results
  }

  async function fetchFromUpstream() {
    const body: ChannelModelsRequest = {
      provider_type: form.provider_type,
      base_url: form.base_url.trim(),
    }
    if (mode === 'edit') body.name = initial.name
    if (mode === 'create' || !form.keep_existing_key) body.api_key = form.api_key

    const seq = ++fetchSeq.current
    setFetching(true)
    setFetchNotice(null)
    try {
      const res = await api.fetchChannelModels(body)
      if (seq !== fetchSeq.current) return
      if (!res.ok) {
        setFetchedModels(null)
        setPickerOpen(false)
        setFetchNotice({
          kind: 'err',
          text: res.message || 'Could not fetch /models from this base URL. Add model IDs manually using Test & Add below.',
          detail: res.detail,
        })
      } else if (res.models.length === 0) {
        setFetchedModels([])
        setPickerOpen(false)
        setFetchNotice({
          kind: 'info',
          text: 'The /models endpoint answered, but returned no models. Add model IDs manually using Test & Add below.',
        })
      } else {
        const fetched = new Set(res.models)
        setFetchedModels(res.models)
        setPickerOpen(true)
        setSearch('')
        // Re-evaluate existing rows so models confirmed by upstream /models
        // immediately transition out of `unverified` / `failed`.
        setForm((prev) => ({
          ...prev,
          rows: prev.rows.map((r) => {
            const nextStatus = evaluateStatus(r, prev, fetched)
            return {
              ...r,
              status: nextStatus,
              verifiedSig: nextStatus === 'fetched'
                ? rowTestSignature(prev, r.id, r.upstream)
                : r.verifiedSig,
              lastError: nextStatus === 'failed' ? r.lastError : undefined,
            }
          }),
        }))
      }
    } catch (err) {
      if (seq !== fetchSeq.current) return
      setFetchedModels(null)
      setPickerOpen(false)
      setFetchNotice({ kind: 'err', text: errorMessage(err) })
    } finally {
      if (seq === fetchSeq.current) setFetching(false)
    }
  }

  function isUpstreamChecked(model: string): boolean {
    return form.rows.some((r) => (r.upstream.trim() || r.id.trim()) === model)
  }

  function toggleFetchedModel(model: string) {
    setForm((f) => {
      const hasMatch = f.rows.some((r) => (r.upstream.trim() || r.id.trim()) === model)
      if (hasMatch) {
        return { ...f, rows: f.rows.filter((r) => (r.upstream.trim() || r.id.trim()) !== model) }
      }
      const idTaken = f.rows.some((r) => r.id.trim() === model)
      if (idTaken) {
        return f
      }
      return {
        ...f,
        rows: [
          ...f.rows,
          {
            uid: nextRowUid(),
            id: model,
            upstream: '',
            status: 'fetched',
            verifiedSig: rowTestSignature(f, model, ''),
          },
        ],
      }
    })
  }

  const filteredFetched = useMemo(() => {
    const q = search.trim().toLowerCase()
    return (fetchedModels ?? []).filter((m) => !q || m.toLowerCase().includes(q))
  }, [fetchedModels, search])

  function selectAllFiltered() {
    setForm((f) => {
      const presentUpstreams = new Set(f.rows.map((r) => r.upstream.trim() || r.id.trim()))
      const presentIds = new Set(f.rows.map((r) => r.id.trim()))
      const additions: ChannelModelRow[] = []
      for (const m of filteredFetched) {
        if (!presentUpstreams.has(m) && !presentIds.has(m)) {
          presentUpstreams.add(m)
          presentIds.add(m)
          additions.push({
            uid: nextRowUid(),
            id: m,
            upstream: '',
            status: 'fetched',
            verifiedSig: rowTestSignature(f, m, ''),
          })
        }
      }
      return additions.length ? { ...f, rows: [...f.rows, ...additions] } : f
    })
  }

  function deselectAllFiltered() {
    const removeSet = new Set(filteredFetched)
    setForm((f) => ({
      ...f,
      rows: f.rows.filter((r) => !removeSet.has(r.upstream.trim() || r.id.trim())),
    }))
  }

  async function handleTestAndAdd() {
    setAddError(undefined)
    const id = addId.trim()
    const rawUpstream = addUpstream.trim()
    const upstream = rawUpstream === id ? '' : rawUpstream

    if (!id) {
      setAddError('Enter a model ID first.')
      return
    }
    if (isGlobPattern(id)) {
      setAddError('Model ID must be a concrete name, not a glob pattern (*, ?, [, ]).')
      return
    }
    if (form.rows.some((r) => r.id.trim() === id)) {
      setAddError(`"${id}" is already in the list.`)
      return
    }

    const effectiveUpstream = upstream || id
    const label = upstream ? `${id} → ${upstream}` : id

    // Skip chat probe when the upstream ID was already returned by `/models`.
    if (fetchedSet.has(effectiveUpstream)) {
      setForm((f) => ({
        ...f,
        rows: [
          ...f.rows,
          {
            uid: nextRowUid(),
            id,
            upstream,
            status: 'fetched',
            verifiedSig: rowTestSignature(f, id, upstream),
          },
        ],
      }))
      setAddId('')
      setAddUpstream('')
      setLastProbe(null)
      return
    }

    if (testBlockedReason) {
      setAddError(testBlockedReason)
      return
    }

    setTestingKey('add')
    const seq = probeSeq.current
    const sigAtStart = rowTestSignature(form, id, upstream)
    try {
      const results = await probeModel(id, upstream)
      if (seq !== probeSeq.current) return
      if (probePassed(results)) {
        const latencyMs = probeLatency(results)
        setForm((f) => {
          if (f.rows.some((r) => r.id.trim() === id)) return f
          return {
            ...f,
            rows: [
              ...f.rows,
              {
                uid: nextRowUid(),
                id,
                upstream,
                status: endpointSignature(f) === endpointSignature(form) ? 'tested' : 'unverified',
                verifiedSig: sigAtStart,
                latencyMs,
              },
            ],
          }
        })
        setAddId('')
        setAddUpstream('')
        setLastProbe({ label, passed: true, results })
      } else {
        setLastProbe({ label, passed: false, results })
        setAddError(probeFailureSummary(results))
      }
    } catch (err) {
      if (seq !== probeSeq.current) return
      const msg = errorMessage(err)
      setLastProbe({ label, passed: false, error: msg })
      setAddError(msg)
    } finally {
      if (seq === probeSeq.current) setTestingKey(null)
    }
  }

  async function handleTestRow(row: ChannelModelRow, expectedSeq?: number): Promise<boolean> {
    const id = row.id.trim()
    const upstream = row.upstream.trim()
    if (!id || isGlobPattern(id)) return false
    const label = upstream && upstream !== id ? `${id} → ${upstream}` : id
    const seq = expectedSeq ?? probeSeq.current
    const sigAtStart = rowTestSignature(form, id, upstream)

    setTestingKey(row.uid)
    try {
      const results = await probeModel(id, upstream)
      if (seq !== probeSeq.current) return false
      const passed = probePassed(results)
      const latencyMs = probeLatency(results)
      const failure = passed ? undefined : probeFailureSummary(results)
      setLastProbe({ label, passed, results })
      setForm((f) => ({
        ...f,
        rows: f.rows.map((r) => {
          if (r.uid !== row.uid) return r
          if (rowTestSignature(f, r.id, r.upstream) !== sigAtStart) return r
          return passed
            ? { ...r, status: 'tested', verifiedSig: sigAtStart, latencyMs, lastError: undefined }
            : { ...r, status: 'failed', verifiedSig: undefined, latencyMs: undefined, lastError: failure }
        }),
      }))
      return passed
    } catch (err) {
      if (seq !== probeSeq.current) return false
      const msg = errorMessage(err)
      setLastProbe({ label, passed: false, error: msg })
      setForm((f) => ({
        ...f,
        rows: f.rows.map((r) =>
          r.uid === row.uid && rowTestSignature(f, r.id, r.upstream) === sigAtStart
            ? { ...r, status: 'failed', verifiedSig: undefined, lastError: msg }
            : r,
        ),
      }))
      return false
    } finally {
      if (seq === probeSeq.current) setTestingKey(null)
    }
  }

  async function handleTestUnverified() {
    if (testBlockedReason) return
    const targets = form.rows.filter(
      (r) =>
        (r.status === 'unverified' || r.status === 'failed') &&
        r.id.trim() &&
        !isGlobPattern(r.id.trim()),
    )
    if (targets.length === 0) return
    const seq = probeSeq.current
    setBatchTesting(true)
    try {
      for (const row of targets) {
        if (seq !== probeSeq.current) break
        await handleTestRow(row, seq)
      }
    } finally {
      if (seq === probeSeq.current) setBatchTesting(false)
    }
  }

  function updateRowId(uid: string, nextId: string) {
    setForm((f) => ({
      ...f,
      rows: f.rows.map((r) => {
        if (r.uid !== uid) return r
        // Smart alias: editing the exposed ID of an unmapped fetched model
        // automatically preserves the upstream ID so verification stays valid.
        const prevId = r.id.trim()
        const autoUpstream = !r.upstream.trim() && prevId && fetchedSet.has(prevId) && nextId.trim() !== prevId
          ? prevId
          : r.upstream
        const updated: ChannelModelRow = { ...r, id: nextId, upstream: autoUpstream }
        const status = evaluateStatus(updated, f, fetchedSet)
        return {
          ...updated,
          status,
          lastError: status === 'failed' ? r.lastError : undefined,
        }
      }),
    }))
  }

  function updateRowUpstream(uid: string, nextUpstream: string) {
    setForm((f) => ({
      ...f,
      rows: f.rows.map((r) => {
        if (r.uid !== uid) return r
        const updated: ChannelModelRow = { ...r, upstream: nextUpstream }
        const status = evaluateStatus(updated, f, fetchedSet)
        return {
          ...updated,
          status,
          lastError: status === 'failed' ? r.lastError : undefined,
        }
      }),
    }))
  }

  function removeRow(uid: string) {
    setForm((f) => ({ ...f, rows: f.rows.filter((r) => r.uid !== uid) }))
  }

  const duplicateIds = useMemo(() => duplicateExposedIds(form.rows), [form.rows])
  const hasEmptyId = form.rows.some((r) => !r.id.trim())
  const hasGlobId = form.rows.some((r) => r.id.trim() && isGlobPattern(r.id.trim()))
  const unverifiedRows = form.rows.filter((r) => r.status === 'unverified' || r.status === 'failed')
  const testableUnverifiedRows = unverifiedRows.filter(
    (r) => r.id.trim() && !isGlobPattern(r.id.trim()),
  )
  const mappedCount = form.rows.filter((r) => {
    const id = r.id.trim()
    const up = r.upstream.trim()
    return id && up && up !== id
  }).length
  const testingAny = testingKey !== null || batchTesting

  const blockingMessage: { kind: 'warn' | 'err'; text: string } | null = (() => {
    if (idInvalid) return { kind: 'warn', text: 'Enter a channel name.' }
    if (baseInvalid) return { kind: 'warn', text: 'Enter a base URL.' }
    if (keyInvalid) return { kind: 'warn', text: 'Enter an API key.' }
    if (form.rows.length === 0) return { kind: 'warn', text: 'Add at least one model ID.' }
    if (hasEmptyId) return { kind: 'err', text: 'Every model row must have an exposed model ID.' }
    if (hasGlobId) return { kind: 'err', text: 'Model IDs must be concrete names (no *, ?, [, ]).' }
    if (duplicateIds.length > 0) {
      return { kind: 'err', text: `Duplicate model ID: ${duplicateIds.join(', ')}.` }
    }
    if (unverifiedRows.length > 0) {
      return {
        kind: 'warn',
        text: `${unverifiedRows.length} model${unverifiedRows.length === 1 ? '' : 's'} need${unverifiedRows.length === 1 ? 's' : ''} to pass test before saving.`,
      }
    }
    return null
  })()

  const canSubmit = !busy && !testingAny && blockingMessage === null

  return (
    <Modal
      open={open}
      onClose={busy || testingAny ? () => {} : onCancel}
      title={mode === 'create' ? 'Create channel' : `Edit channel · ${initial.name}`}
      width={840}
      footer={
        <div className="channel-modal-footer">
          <div className={`channel-modal-footer-status${blockingMessage ? ` is-${blockingMessage.kind}` : ''}`}>
            {blockingMessage
              ? blockingMessage.text
              : `${form.rows.length} model${form.rows.length === 1 ? '' : 's'} ready${mappedCount > 0 ? ` · ${mappedCount} mapped` : ''}`}
          </div>
          <div className="channel-modal-footer-btns">
            <button type="button" className="btn btn-sm" onClick={onCancel} disabled={busy}>
              Cancel
            </button>
            <button
              type="button"
              className="btn btn-primary btn-sm"
              disabled={!canSubmit}
              onClick={() => onSubmit(form)}
            >
              {busy ? <span className="spinner" style={{ width: 12, height: 12 }} /> : null}
              {mode === 'create' ? 'Create channel' : 'Save changes'}
            </button>
          </div>
        </div>
      }
    >
      <div className="channel-editor">
        {error && <div className="channel-editor-error">{error}</div>}

        {/* Section 1: Connection & Billing */}
        <section className="channel-section" aria-label="Connection and billing">
          <div className="channel-section-head">
            <span className="channel-section-title">Connection &amp; Billing</span>
            <span className="channel-section-sub">Upstream provider credentials, endpoints, and pricing rule.</span>
          </div>

          <div className="channel-form-grid">
            <div>
              <div className="channel-field-label-row">
                <span className="channel-field-label">Channel name</span>
              </div>
              <input
                className="input"
                value={form.name}
                onChange={(e) => setForm((f) => ({ ...f, name: e.target.value }))}
                placeholder="e.g. openai-prod"
                disabled={mode === 'edit'}
                style={{ width: '100%' }}
              />
              {mode === 'edit' && (
                <div className="channel-field-hint">Cannot be changed after creation.</div>
              )}
            </div>

            <div>
              <div className="channel-field-label-row">
                <span className="channel-field-label">Provider preset</span>
                <span className="channel-preset-adapter" title="Underlying adapter">
                  {form.provider_type}
                </span>
              </div>
              <select
                className="select"
                value={form.preset_key}
                onChange={(e) => handlePresetChange(e.target.value)}
                style={{ width: '100%' }}
              >
                {groupedTemplates.map(([group, items]) => (
                  <optgroup key={group} label={group}>
                    {items.map((tpl) => {
                      const key = templateKey(tpl)
                      return (
                        <option key={key} value={key}>
                          {templateLabel(tpl)}
                        </option>
                      )
                    })}
                  </optgroup>
                ))}
                <optgroup label="Raw adapter">
                  {PROVIDER_TYPES.map((p) => (
                    <option key={`custom:${p}`} value={`custom:${p}`}>
                      Custom ({p})
                    </option>
                  ))}
                </optgroup>
              </select>
              <div className="channel-field-hint">
                {currentTemplate?.note || 'Auto-fills default endpoints when selected.'}
              </div>
            </div>

            <div className="channel-span-2">
              <div className="channel-field-label-row">
                <span className="channel-field-label">Base URL</span>
                {currentTemplate && (
                  form.base_url !== currentTemplate.base_url ||
                  form.responses_base_url !== (currentTemplate.responses_base_url ?? '') ||
                  form.anthropic_base_url !== (currentTemplate.anthropic_base_url ?? '')
                ) && (
                  <button type="button" className="channel-inline-link" onClick={applyDefaults}>
                    Reset defaults
                  </button>
                )}
              </div>
              <input
                className="input"
                value={form.base_url}
                onChange={(e) => {
                  setForm((f) => ({ ...f, base_url: e.target.value }))
                  if (pasteNotice) setPasteNotice(null)
                }}
                onBlur={(e) => handleBaseUrlNormalize(e.target.value)}
                onPaste={(e) => {
                  const pasted = e.clipboardData.getData('text')
                  if (pasted && normalizePastedEndpointUrl(pasted).notice) {
                    e.preventDefault()
                    handleBaseUrlNormalize(pasted)
                  }
                }}
                placeholder={currentTemplate?.base_url || 'https://api.example.com/v1'}
                style={{ width: '100%', fontFamily: 'var(--font-mono)' }}
              />
              {pasteNotice && (
                <div className={`channel-paste-notice is-${pasteNotice.kind}`}>
                  <span>{pasteNotice.text}</span>
                  <button
                    type="button"
                    className="channel-inline-link"
                    onClick={() => setPasteNotice(null)}
                    aria-label="Dismiss notice"
                  >
                    Dismiss
                  </button>
                </div>
              )}

              {/* Live resolved endpoint preview */}
              {form.base_url.trim() && (() => {
                const hasRespOverride = Boolean(form.responses_base_url.trim())
                const respOk = channelSupportsResponses(form.provider_type, form.responses_base_url)
                const chatOk = form.provider_type !== 'anthropic'
                const hasAnthOverride = Boolean(form.anthropic_base_url.trim())
                const anthNative = channelSupportsNativeAnthropic(form.provider_type)
                const chatResolved = chatOk
                  ? resolvePreviewUrl(form.base_url, 'v1/chat/completions', form.provider_type, 'chat')
                  : ''
                const respResolved = respOk
                  ? resolvePreviewUrl(
                    hasRespOverride ? form.responses_base_url : form.base_url,
                    'v1/responses',
                    form.provider_type,
                    'responses',
                  )
                  : ''
                const anthResolved = anthNative
                  ? resolvePreviewUrl(
                    hasAnthOverride ? form.anthropic_base_url : form.base_url,
                    'v1/messages',
                    form.provider_type,
                    'anthropic',
                  )
                  : ''
                return (
                  <div className="channel-url-preview" aria-label="Resolved upstream URLs">
                    <div className="channel-url-preview-row">
                      <span className="channel-url-preview-label">Chat</span>
                      <span className={`channel-pill ${chatOk ? 'is-ok' : 'is-muted'}`}>
                        {chatOk ? 'Passthrough' : 'Unsupported'}
                      </span>
                      <span className="channel-url-preview-url" title={chatResolved || undefined}>
                        {chatOk ? `POST ${chatResolved}` : 'Anthropic adapter does not serve /v1/chat/completions'}
                      </span>
                    </div>
                    <div className="channel-url-preview-row">
                      <span className="channel-url-preview-label">Responses</span>
                      <span className={`channel-pill ${respOk ? (hasRespOverride ? 'is-info' : 'is-ok') : 'is-err'}`}>
                        {respOk ? (hasRespOverride ? 'Separate URL' : 'Reuses Base') : 'Rejected'}
                      </span>
                      <span className="channel-url-preview-url" title={respResolved || undefined}>
                        {respOk
                          ? `POST ${respResolved}`
                          : 'Set Responses base URL below to opt in (same-protocol only)'}
                      </span>
                    </div>
                    <div className="channel-url-preview-row">
                      <span className="channel-url-preview-label">Anthropic</span>
                      <span className={`channel-pill ${anthNative ? 'is-ok' : 'is-warn'}`}>
                        {anthNative ? 'Native' : 'Bridged to Chat'}
                      </span>
                      <span className="channel-url-preview-url" title={anthResolved || chatResolved || undefined}>
                        {anthNative ? `POST ${anthResolved}` : `Translated → POST ${chatResolved}`}
                      </span>
                    </div>
                  </div>
                )
              })()}

              {/* Collapsible protocol-specific overrides */}
              <div className="channel-adv-urls">
                <button
                  type="button"
                  className="channel-adv-urls-toggle"
                  aria-expanded={advUrlsOpen}
                  onClick={() => setAdvUrlsOpen((v) => !v)}
                >
                  <span className="channel-adv-urls-title">
                    <span aria-hidden>{advUrlsOpen ? '▾' : '▸'}</span>
                    Protocol-specific URLs (optional)
                  </span>
                  <span className="channel-adv-urls-badges">
                    {form.responses_base_url.trim() ? (
                      <span className="channel-pill is-info">Responses override</span>
                    ) : channelSupportsResponses(form.provider_type, '') ? (
                      <span className="channel-pill is-muted">Responses: Base URL</span>
                    ) : null}
                    {form.anthropic_base_url.trim() && (
                      <span className="channel-pill is-ok">Anthropic override</span>
                    )}
                  </span>
                </button>
                {advUrlsOpen && (
                  <div className="channel-adv-urls-body">
                    <div>
                      <div className="channel-field-label-row">
                        <span className="channel-field-label">Responses base URL</span>
                      </div>
                      <input
                        className="input"
                        value={form.responses_base_url}
                        onChange={(e) => setForm((f) => ({ ...f, responses_base_url: e.target.value }))}
                        placeholder={currentTemplate?.responses_base_url || 'Leave blank to reuse Base URL'}
                        style={{ width: '100%', fontFamily: 'var(--font-mono)' }}
                      />
                      <div className="channel-field-hint">
                        Only set if <code className="mono">/v1/responses</code> uses a different URL (e.g. Z.AI <code className="mono">https://api.z.ai/api/v1</code>).
                      </div>
                    </div>
                    <div>
                      <div className="channel-field-label-row">
                        <span className="channel-field-label">Anthropic base URL</span>
                      </div>
                      <input
                        className="input"
                        value={form.anthropic_base_url}
                        onChange={(e) => setForm((f) => ({ ...f, anthropic_base_url: e.target.value }))}
                        placeholder={currentTemplate?.anthropic_base_url || 'https://api.example.com/anthropic'}
                        style={{ width: '100%', fontFamily: 'var(--font-mono)' }}
                      />
                      <div className="channel-field-hint">
                        Set if <code className="mono">/v1/messages</code> runs on a separate URL.
                      </div>
                    </div>
                  </div>
                )}
              </div>
            </div>

            <div>
              <div className="channel-field-label-row">
                <span className="channel-field-label">{mode === 'edit' ? 'API key' : 'API key (upstream secret)'}</span>
                {mode === 'edit' && (
                  <label className="channel-key-rotate">
                    <input
                      type="checkbox"
                      checked={!form.keep_existing_key}
                      onChange={(e) =>
                        setForm((f) => ({
                          ...f,
                          keep_existing_key: !e.target.checked,
                          api_key: '',
                        }))
                      }
                    />
                    Replace key
                  </label>
                )}
              </div>
              {mode === 'edit' && form.keep_existing_key ? (
                <div className="channel-key-keep-box">
                  <span>••••••••••••••••</span>
                  <span style={{ fontFamily: 'var(--font-sans)', fontSize: 11 }}>Stored key</span>
                </div>
              ) : (
                <input
                  className="input"
                  type="password"
                  value={form.api_key}
                  onChange={(e) => setForm((f) => ({ ...f, api_key: e.target.value }))}
                  placeholder="sk-…"
                  style={{ width: '100%', fontFamily: 'var(--font-mono)' }}
                />
              )}
              {storedKeyToNewHost && (
                <div className="channel-field-warn">
                  Host changed — tick “Replace key” and enter the key to test or fetch.
                </div>
              )}
            </div>

            <div>
              <div className="channel-field-label-row">
                <span className="channel-field-label">Pricing rule</span>
              </div>
              <select
                className="select"
                value={form.pricing}
                onChange={(e) => setForm((f) => ({ ...f, pricing: e.target.value }))}
                style={{ width: '100%' }}
              >
                <option value="">None (untracked)</option>
                {rules.map((r) => (
                  <option key={r.name} value={r.name}>
                    {r.name} · {r.type === 'subscription' ? `subscription $${r.monthly_fee ?? 0}/mo` : 'pay-as-you-go'}
                  </option>
                ))}
              </select>
              {form.pricing && !rules.some((r) => r.name === form.pricing) && (
                <div className="channel-field-warn">
                  Rule "{form.pricing}" no longer exists — pick another on the Pricing page.
                </div>
              )}
            </div>
          </div>
        </section>

        {/* Section 2: Unified Models & Mapping */}
        <section className="channel-section" aria-label="Models and mapping">
          <div className="channel-section-head">
            <div>
              <div className="channel-section-title-group">
                <span className="channel-section-title">Models &amp; Mapping</span>
                {form.rows.length === 0 ? (
                  <span className="channel-pill is-warn">Required</span>
                ) : (
                  <span className={`channel-pill ${unverifiedRows.length > 0 ? 'is-warn' : 'is-ok'}`}>
                    {form.rows.length} model{form.rows.length === 1 ? '' : 's'}
                    {mappedCount > 0 ? ` · ${mappedCount} mapped` : ''}
                  </span>
                )}
              </div>
              <div className="channel-section-sub" style={{ marginTop: 2 }}>
                Every channel must declare concrete model IDs. Fetch from upstream or verify manually via Test &amp; Add. Optionally rewrite the exposed model ID to a different upstream model.
              </div>
            </div>
            <div className="channel-section-actions">
              {(() => {
                const respSupported = channelSupportsResponses(form.provider_type, form.responses_base_url)
                const hasOverride = Boolean(form.responses_base_url.trim())
                return (
                  <label
                    className="channel-probe-toggle"
                    title={
                      !respSupported
                        ? 'This provider does not support OpenAI Responses API without a Responses base URL override'
                        : 'Also send a minimal POST /v1/responses probe when testing a model (automatically enabled when Responses base URL is set)'
                    }
                  >
                    <input
                      type="checkbox"
                      checked={respSupported && (probeResponses || hasOverride)}
                      disabled={!respSupported || hasOverride}
                      onChange={(e) => setProbeResponses(e.target.checked)}
                    />
                    <span>Probe Responses</span>
                  </label>
                )
              })()}
              {testableUnverifiedRows.length > 0 && (
                <button
                  type="button"
                  className="btn btn-sm"
                  disabled={testingAny || !!testBlockedReason}
                  title={testBlockedReason}
                  onClick={() => void handleTestUnverified()}
                >
                  {batchTesting
                    ? <span className="spinner" style={{ width: 12, height: 12 }} />
                    : <Icon name="zap" size={12} />}
                  {batchTesting ? 'Testing…' : `Test unverified (${testableUnverifiedRows.length})`}
                </button>
              )}
              <button
                type="button"
                className="btn btn-sm"
                disabled={fetching || !!fetchBlockedReason}
                title={fetchBlockedReason || 'Fetch available models from upstream /models'}
                onClick={() => void fetchFromUpstream()}
              >
                {fetching
                  ? <span className="spinner" style={{ width: 12, height: 12 }} />
                  : <Icon name="download" size={12} />}
                {fetching ? 'Fetching…' : 'Fetch /models'}
              </button>
            </div>
          </div>

          {fetchNotice && (
            <div className={`channel-models-notice is-${fetchNotice.kind}`}>
              <div>{fetchNotice.text}</div>
              {fetchNotice.detail && (
                <div style={{ marginTop: 4, fontFamily: 'var(--font-mono)', fontSize: 11, opacity: 0.9 }}>
                  {fetchNotice.detail}
                </div>
              )}
            </div>
          )}

          {fetchedModels && fetchedModels.length > 0 && !pickerOpen && (
            <div className="channel-models-picker-meta">
              <span>Fetched {fetchedModels.length} models from upstream.</span>
              <button type="button" className="channel-inline-link" onClick={() => setPickerOpen(true)}>
                Show picker
              </button>
            </div>
          )}

          {pickerOpen && fetchedModels && fetchedModels.length > 0 && (
            <div className="channel-models-picker">
              <div className="channel-models-picker-head">
                <input
                  className="input btn-sm"
                  value={search}
                  onChange={(e) => setSearch(e.target.value)}
                  placeholder={`Filter ${fetchedModels.length} fetched models…`}
                  aria-label="Filter fetched models"
                  style={{ flex: 1, minWidth: 180, height: 30, fontSize: 12 }}
                />
                <button
                  type="button"
                  className="channel-inline-link"
                  onClick={() => setPickerOpen(false)}
                >
                  Hide
                </button>
              </div>
              <div className="channel-models-picker-meta">
                <span>Showing {filteredFetched.length} of {fetchedModels.length}</span>
                <span className="channel-models-picker-actions">
                  <button
                    type="button"
                    className="channel-inline-link"
                    onClick={selectAllFiltered}
                    disabled={filteredFetched.length === 0}
                  >
                    Select all
                  </button>
                  <button
                    type="button"
                    className="channel-inline-link"
                    onClick={deselectAllFiltered}
                    disabled={filteredFetched.length === 0}
                  >
                    Deselect all
                  </button>
                </span>
              </div>
              <div className="channel-models-list" role="group" aria-label="Available upstream models">
                {filteredFetched.length === 0 ? (
                  <div style={{ gridColumn: '1 / -1', padding: '12px 8px', fontSize: 12, color: 'var(--muted)', textAlign: 'center' }}>
                    No fetched models match “{search}”.
                  </div>
                ) : (
                  filteredFetched.map((m) => (
                    <label key={m} className="channel-models-option" title={m}>
                      <input
                        type="checkbox"
                        checked={isUpstreamChecked(m)}
                        onChange={() => toggleFetchedModel(m)}
                      />
                      <span>{m}</span>
                    </label>
                  ))
                )}
              </div>
            </div>
          )}

          {/* Manual add + live probe bar */}
          <div style={{ display: 'grid', gap: 6 }}>
            <div className="channel-add-bar">
              <input
                className="input btn-sm"
                value={addId}
                onChange={(e) => { setAddId(e.target.value); setAddError(undefined) }}
                onKeyDown={(e) => {
                  if (e.key === 'Enter') {
                    e.preventDefault()
                    if (!testingAny) void handleTestAndAdd()
                  }
                }}
                placeholder="Model ID (exposed), e.g. claude-sonnet-4"
                aria-label="Model ID to add"
                style={{ width: '100%', height: 32, fontFamily: 'var(--font-mono)', fontSize: 12 }}
              />
              <span className="channel-add-arrow" aria-hidden>→</span>
              <input
                className="input btn-sm"
                value={addUpstream}
                onChange={(e) => { setAddUpstream(e.target.value); setAddError(undefined) }}
                onKeyDown={(e) => {
                  if (e.key === 'Enter') {
                    e.preventDefault()
                    if (!testingAny) void handleTestAndAdd()
                  }
                }}
                placeholder="Upstream model (optional), e.g. MiniMax-M2"
                aria-label="Upstream model ID"
                list="channel-fetched-models"
                style={{ width: '100%', height: 32, fontFamily: 'var(--font-mono)', fontSize: 12 }}
              />
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => void handleTestAndAdd()}
                disabled={testingAny || !addId.trim()}
                title={testBlockedReason || 'Verify with a 1-token test request (skipped if already in fetched /models) and add'}
                style={{ height: 32, flexShrink: 0 }}
              >
                {testingKey === 'add'
                  ? <span className="spinner" style={{ width: 12, height: 12 }} />
                  : <Icon name="zap" size={12} />}
                {testingKey === 'add' ? 'Testing…' : 'Test & Add'}
              </button>
            </div>
            <datalist id="channel-fetched-models">
              {(fetchedModels ?? []).map((m) => <option key={m} value={m} />)}
            </datalist>
            {addError && (
              <div style={{ fontSize: 11, color: 'var(--err)' }}>{addError}</div>
            )}
          </div>

          {/* Last probe result banner (collapsible debug exchange) */}
          {lastProbe && (
            <div className="channel-test-results" aria-live="polite">
              {lastProbe.error && (
                <div className="channel-test-row">
                  <div className="channel-test-head">
                    <span className="dot dot-err" />
                    <strong style={{ fontFamily: 'var(--font-mono)' }}>{lastProbe.label}</strong>
                  </div>
                  <div className="channel-test-detail">{lastProbe.error}</div>
                </div>
              )}
              {lastProbe.results?.map((r) => (
                <div key={r.protocol} className="channel-test-row">
                  <div className="channel-test-head">
                    <span className={`dot ${OUTCOME_DOT[r.outcome]}`} />
                    <strong>
                      {r.protocol === 'anthropic' && form.provider_type === 'anthropic' && !form.anthropic_base_url.trim()
                        ? 'Base URL'
                        : PROTOCOL_LABEL[r.protocol]}
                    </strong>
                    <span style={{ fontFamily: 'var(--font-mono)', fontSize: 11, color: 'var(--ink-2)' }}>
                      {lastProbe.label}
                    </span>
                    <span className="channel-test-meta">
                      {[
                        r.kind === 'models'
                          ? 'GET /models'
                          : r.kind === 'responses'
                            ? 'minimal /responses'
                            : r.kind === 'chat'
                              ? '1-token chat'
                              : null,
                        r.status ? `HTTP ${r.status}` : null,
                        r.latency_ms !== undefined ? `${r.latency_ms} ms` : null,
                      ].filter(Boolean).join(' · ')}
                    </span>
                  </div>
                  <div className="channel-test-message">{r.message}</div>
                  {r.detail && !r.debug?.error && <div className="channel-test-detail">{r.detail}</div>}
                  {r.url && <div className="channel-test-url" title={r.url}>{r.url}</div>}
                  {r.debug && <ProbeDebugView result={r} />}
                </div>
              ))}
            </div>
          )}

          {/* Unified Models & Mapping table */}
          {form.rows.length === 0 ? (
            <div className="channel-models-empty">
              No models configured yet. Click <strong>Fetch /models</strong> to pick from the upstream list, or enter a model ID above and click <strong>Test &amp; Add</strong>.
            </div>
          ) : (
            <div className="channel-models-table-wrap">
              <div className="channel-models-table-head">
                <span>Model ID (exposed)</span>
                <span />
                <span>Upstream model (optional)</span>
                <span>Status</span>
                <span style={{ textAlign: 'right' }}>Actions</span>
              </div>
              <div className="channel-models-table-body">
                {form.rows.map((row) => {
                  const trimmedId = row.id.trim()
                  const isDupe = !!trimmedId && duplicateIds.includes(trimmedId)
                  const isGlob = !!trimmedId && isGlobPattern(trimmedId)
                  const rowInvalid = !trimmedId || isDupe || isGlob
                  const isTesting = testingKey === row.uid
                  return (
                    <div
                      key={row.uid}
                      className={`channel-model-row${rowInvalid || row.status === 'failed' ? ' is-err' : ''}`}
                    >
                      <input
                        className="input btn-sm"
                        value={row.id}
                        onChange={(e) => updateRowId(row.uid, e.target.value)}
                        placeholder="exposed-model-id"
                        aria-label="Exposed model ID"
                        style={{
                          width: '100%',
                          height: 30,
                          fontFamily: 'var(--font-mono)',
                          fontSize: 12,
                          borderColor: rowInvalid ? 'var(--err)' : undefined,
                        }}
                      />
                      <span className="channel-model-row-arrow" aria-hidden>→</span>
                      <input
                        className="input btn-sm"
                        value={row.upstream}
                        onChange={(e) => updateRowUpstream(row.uid, e.target.value)}
                        placeholder="Same as model ID"
                        aria-label="Upstream model ID"
                        list="channel-fetched-models"
                        style={{
                          width: '100%',
                          height: 30,
                          fontFamily: 'var(--font-mono)',
                          fontSize: 12,
                        }}
                      />
                      <div>
                        <StatusBadge row={row} />
                      </div>
                      <div className="channel-model-row-actions">
                        <button
                          type="button"
                          className="btn btn-ghost btn-sm"
                          title={testBlockedReason || 'Test this model'}
                          aria-label={`Test ${trimmedId || 'model'}`}
                          disabled={testingAny || rowInvalid || !!testBlockedReason}
                          onClick={() => void handleTestRow(row)}
                        >
                          {isTesting
                            ? <span className="spinner" style={{ width: 11, height: 11 }} />
                            : <Icon name="zap" size={12} />}
                        </button>
                        <button
                          type="button"
                          className="btn btn-ghost btn-sm"
                          title="Remove model"
                          aria-label={`Remove ${trimmedId || 'model'}`}
                          disabled={testingAny}
                          onClick={() => removeRow(row.uid)}
                          style={{ color: 'var(--err)' }}
                        >
                          <Icon name="trash" size={12} />
                        </button>
                      </div>
                    </div>
                  )
                })}
              </div>
            </div>
          )}

          {form.rows.length > 0 && (
            <div className="channel-models-footer-note">
              <span>
                Exposed IDs are what clients request and what <code>/v1/models</code> returns. Leave upstream blank to pass through unchanged.
              </span>
              <button
                type="button"
                className="channel-inline-link"
                disabled={testingAny}
                onClick={() => setForm((f) => ({ ...f, rows: [] }))}
              >
                Clear all
              </button>
            </div>
          )}
        </section>
      </div>
    </Modal>
  )
}

function summarizeChannelModels(ch: AdminChannel): {
  entries: { id: string; label: string; title: string; mapped: boolean }[]
  total: number
  mappedCount: number
} {
  const mapEntries = Object.entries(ch.model_map ?? {})
  const mapByKey = new Map<string, string>(mapEntries)
  const seen = new Set<string>()
  const entries: { id: string; label: string; title: string; mapped: boolean }[] = []
  let mappedCount = 0

  for (const raw of ch.models ?? []) {
    const id = raw.trim()
    if (!id || seen.has(id)) continue
    seen.add(id)
    const up = mapByKey.get(id)?.trim() ?? ''
    if (up && up !== id) {
      mappedCount += 1
      entries.push({ id, label: `${id} → ${up}`, title: `${id} → ${up}`, mapped: true })
    } else {
      entries.push({ id, label: id, title: id, mapped: false })
    }
  }
  for (const [rawId, rawUp] of mapEntries) {
    const id = rawId.trim()
    if (!id || seen.has(id)) continue
    seen.add(id)
    const up = rawUp.trim()
    if (up && up !== id) {
      mappedCount += 1
      entries.push({ id, label: `${id} → ${up}`, title: `${id} → ${up}`, mapped: true })
    } else {
      entries.push({ id, label: id, title: id, mapped: false })
    }
  }

  return { entries, total: entries.length, mappedCount }
}

export default function ChannelsPage() {
  const { push } = useToast()
  const qc = useQueryClient()
  const { data, isLoading, error, refetch } = useQuery({
    queryKey: ['channels'],
    queryFn: api.channels,
    // Keep parsed response verbatim so `__proto__` keys in `model_map` are never dropped.
    structuralSharing: false,
  })
  const { data: keysData } = useQuery({
    queryKey: ['channels', 'api_keys'],
    queryFn: api.channelApiKeys,
    staleTime: 30_000,
  })
  const { data: templatesData } = useQuery({
    queryKey: ['provider-templates'],
    queryFn: api.providerTemplates,
    staleTime: 5 * 60_000,
  })
  const { data: pricingData } = useQuery({
    queryKey: ['pricing'],
    queryFn: api.pricing,
    staleTime: 30_000,
  })

  const channels = data?.data ?? []
  const keyByName = new Map((keysData?.data ?? []).map((e) => [e.name, e.api_key]))
  const templates = templatesData?.data ?? []
  const rules = pricingData?.rules ?? []
  const ruleByName = new Map(rules.map((r) => [r.name, r]))

  const [editorOpen, setEditorOpen] = useState(false)
  const [editorMode, setEditorMode] = useState<'create' | 'edit'>('create')
  const [editorInitial, setEditorInitial] = useState<ChannelFormState>(emptyForm())
  const [editorError, setEditorError] = useState<string | undefined>()
  const [editingName, setEditingName] = useState<string | null>(null)
  const [pendingDelete, setPendingDelete] = useState<AdminChannel | null>(null)
  const [deleteError, setDeleteError] = useState<string | undefined>()

  const totalModels = channels.reduce((sum, ch) => sum + summarizeChannelModels(ch).total, 0)
  const missingModelsCount = channels.filter((ch) => summarizeChannelModels(ch).total === 0).length

  const invalidate = () => {
    void qc.invalidateQueries({ queryKey: ['channels'] })
    void qc.invalidateQueries({ queryKey: ['channels', 'api_keys'] })
  }

  const createMutation = useMutation({
    mutationFn: (body: CreateChannelRequest) => api.createChannel(body),
    onSuccess: (created) => {
      invalidate()
      setEditorOpen(false)
      push(`Channel "${created.name}" created`, 'ok')
    },
    onError: (err: unknown) => {
      setEditorError(err instanceof Error ? err.message : 'Failed to create channel')
    },
  })

  const updateMutation = useMutation({
    mutationFn: ({ name, body }: { name: string; body: UpdateChannelRequest }) =>
      api.updateChannel(name, body),
    onSuccess: (updated) => {
      invalidate()
      setEditorOpen(false)
      push(`Channel "${updated.name}" updated`, 'ok')
    },
    onError: (err: unknown) => {
      setEditorError(err instanceof Error ? err.message : 'Failed to update channel')
    },
  })

  const deleteMutation = useMutation({
    mutationFn: (name: string) => api.deleteChannel(name),
    onSuccess: (_, name) => {
      invalidate()
      setPendingDelete(null)
      setDeleteError(undefined)
      push(`Channel "${name}" deleted`, 'ok')
    },
    onError: (err: unknown) => {
      setDeleteError(err instanceof Error ? err.message : 'Failed to delete channel')
    },
  })

  const copy = (text: string, label: string) => {
    void navigator.clipboard.writeText(text).then(() => push(label, 'ok'))
  }

  function openCreate() {
    const base = emptyForm()
    const tpl = templates.find((t) => templateKey(t) === 'openai')
      ?? templates.find((t) => t.provider_type === base.provider_type)
    setEditorMode('create')
    setEditorInitial(tpl
      ? {
        ...base,
        preset_key: templateKey(tpl),
        provider_type: tpl.provider_type,
        base_url: tpl.base_url,
        anthropic_base_url: tpl.anthropic_base_url ?? '',
        responses_base_url: tpl.responses_base_url ?? '',
      }
      : base)
    setEditingName(null)
    setEditorError(undefined)
    setEditorOpen(true)
  }

  function openEdit(ch: AdminChannel) {
    setEditorMode('edit')
    setEditorInitial(channelToForm(ch, templates))
    setEditingName(ch.name)
    setEditorError(undefined)
    setEditorOpen(true)
  }

  function submitEditor(form: ChannelFormState) {
    setEditorError(undefined)
    const { models, model_map } = rowsToPayload(form.rows)
    if (editorMode === 'create') {
      createMutation.mutate({
        name: form.name.trim(),
        provider_type: form.provider_type,
        base_url: form.base_url.trim(),
        api_key: form.api_key,
        anthropic_base_url: form.anthropic_base_url.trim() || null,
        responses_base_url: form.responses_base_url.trim() || null,
        models,
        model_map: Object.keys(model_map).length ? model_map : null,
        pricing: form.pricing || null,
      })
    } else if (editingName) {
      const body: UpdateChannelRequest = {}
      const original = channels.find((c) => c.name === editingName)
      if (!original) {
        setEditorError('Channel no longer exists — refresh the list and try again.')
        return
      }
      if (form.provider_type !== original.provider_type) body.provider_type = form.provider_type
      if (form.base_url.trim() !== original.base_url) body.base_url = form.base_url.trim()
      const newAnthropic = form.anthropic_base_url.trim() || null
      if (newAnthropic !== (original.anthropic_base_url ?? null)) {
        body.anthropic_base_url = newAnthropic
      }
      const newResponses = form.responses_base_url.trim() || null
      if (newResponses !== (original.responses_base_url ?? null)) {
        body.responses_base_url = newResponses
      }
      if (!form.keep_existing_key && form.api_key) {
        body.api_key = form.api_key
      }
      if (!sameModelMap(model_map, original.model_map ?? {})) {
        body.model_map = Object.keys(model_map).length ? model_map : null
      }
      if (!sameStringList(models, original.models ?? [])) {
        body.models = models
      }
      if (form.pricing !== (original.pricing ?? '')) {
        body.pricing = form.pricing
      }
      if (Object.keys(body).length === 0) {
        setEditorOpen(false)
        push('No changes to save')
        return
      }
      updateMutation.mutate({ name: editingName, body })
    }
  }

  return (
    <>
      <Topbar
        breadcrumbs={[{ label: 'Configure' }, { label: 'Channels' }]}
        actions={
          <>
            <button className="btn btn-sm" onClick={() => void refetch()}>
              <Icon name="refresh" size={13} /> Refresh
            </button>
            <button className="btn btn-primary btn-sm" onClick={openCreate}>
              <Icon name="plus" size={13} /> New channel
            </button>
          </>
        }
      />
      <div className="page-pad channels-page">
        <div className="page-head channels-head">
          <div>
            <h1 className="page-title">Channels</h1>
            <p className="page-sub">Manage upstream provider accounts, endpoints, and exposed models.</p>
          </div>
          {!isLoading && !error && channels.length > 0 && (
            <div className="channels-summary" aria-label="Channel summary">
              <span><strong>{channels.length}</strong> channels</span>
              <span><strong>{totalModels}</strong> models</span>
              <span><strong>{channels.filter((c) => c.anthropic_base_url).length}</strong> dual protocol</span>
              {missingModelsCount > 0 && (
                <span className="channels-summary-warn">
                  <strong>{missingModelsCount}</strong> missing models
                </span>
              )}
            </div>
          )}
        </div>

        {isLoading && (
          <div style={{ display: 'flex', justifyContent: 'center', padding: 48 }}>
            <span className="spinner" style={{ width: 20, height: 20 }} />
          </div>
        )}

        {error && (
          <div style={{ padding: '12px 16px', background: 'var(--err-soft)', color: 'var(--err)', borderRadius: 'var(--r-md)', fontSize: 13 }}>
            Failed to load channels. {error instanceof Error ? error.message : ''}
          </div>
        )}

        {!isLoading && !error && (
          <div className="card" style={{ overflow: 'hidden' }}>
            {channels.length === 0 ? (
              <Empty
                icon="plug"
                title="No channels configured"
                sub="Click ‘New channel’ to connect an upstream LLM provider."
              />
            ) : (
              <div className="channels-table-scroll" role="region" aria-label="Channels" tabIndex={0}>
                <table className="table channels-table">
                  <colgroup>
                    <col className="channel-col-identity" />
                    <col className="channel-col-endpoints" />
                    <col className="channel-col-models" />
                    <col className="channel-col-billing" />
                    <col className="channel-col-key" />
                    <col className="channel-col-actions" />
                  </colgroup>
                  <thead>
                    <tr>
                      <th scope="col">Channel / Provider</th>
                      <th scope="col">Endpoints</th>
                      <th scope="col">Models</th>
                      <th scope="col">Billing</th>
                      <th scope="col">API Key</th>
                      <th scope="col" style={{ textAlign: 'right' }}>Actions</th>
                    </tr>
                  </thead>
                  <tbody>
                    {channels.map((ch) => {
                      const masked = keyByName.get(ch.name)
                      const summary = summarizeChannelModels(ch)
                      const visibleModels = summary.entries.slice(0, 3)
                      const hiddenCount = summary.total - visibleModels.length
                      const allModelsTitle = summary.entries.map((e) => e.title).join('\n')
                      return (
                        <tr key={ch.name} className="row-hover">
                          <td>
                            <div className="channel-identity">
                              <ProviderMark kind={ch.provider_type} size={32} />
                              <div className="channel-details">
                                <div className="channel-name" title={ch.name}>{ch.name}</div>
                                <div className="channel-meta">
                                  <span>{ch.provider_type}</span>
                                  {channelSupportsResponses(ch.provider_type, ch.responses_base_url ?? '') && (
                                    <span className="channel-cap-pill is-resp" title={ch.responses_base_url ? 'Dedicated Responses API endpoint' : 'Reuses base URL for /v1/responses'}>
                                      Responses
                                    </span>
                                  )}
                                  {ch.anthropic_base_url && (
                                    <span className="channel-dual" title="OpenAI-compatible and Anthropic endpoints">Dual</span>
                                  )}
                                </div>
                              </div>
                            </div>
                          </td>
                          <td>
                            {ch.base_url || ch.anthropic_base_url || ch.responses_base_url ? (
                              <div className="channel-endpoints">
                                {ch.base_url && <EndpointLine label="Base" url={ch.base_url} />}
                                {ch.responses_base_url && (
                                  <EndpointLine label="Responses" url={ch.responses_base_url} />
                                )}
                                {ch.anthropic_base_url && (
                                  <EndpointLine label="Anthropic" url={ch.anthropic_base_url} />
                                )}
                              </div>
                            ) : <span className="muted">—</span>}
                          </td>
                          <td>
                            {summary.total === 0 ? (
                              <span
                                className="channel-table-model-missing"
                                title="Legacy channel without declared model IDs. Edit to configure models."
                              >
                                <Icon name="alert" size={11} /> No models
                              </span>
                            ) : (
                              <div className="channel-table-models" title={allModelsTitle}>
                                {visibleModels.map((entry) => (
                                  <span
                                    key={entry.id}
                                    className={`channel-table-model-pill${entry.mapped ? ' is-mapped' : ''}`}
                                  >
                                    {entry.label}
                                  </span>
                                ))}
                                {hiddenCount > 0 && (
                                  <span className="channel-table-model-more">+{hiddenCount}</span>
                                )}
                              </div>
                            )}
                          </td>
                          <td>
                            {(() => {
                              if (!ch.pricing) {
                                return <span className="muted" style={{ fontSize: 12 }}>—</span>
                              }
                              const rule = ruleByName.get(ch.pricing)
                              const isSub = rule?.type === 'subscription'
                              return (
                                <span
                                  className="badge"
                                  style={{
                                    background: isSub ? 'var(--brand-soft)' : 'var(--surface-2)',
                                    color: isSub ? 'var(--brand-ink)' : 'var(--ink-2)',
                                    borderColor: 'transparent',
                                  }}
                                  title={rule
                                    ? `${ch.pricing} — ${isSub ? `subscription $${rule.monthly_fee ?? 0}/mo` : 'pay-as-you-go'}`
                                    : `${ch.pricing} — pricing rule not found`}
                                >
                                  <span className="ellipsis">{ch.pricing}</span>
                                </span>
                              )
                            })()}
                          </td>
                          <td>
                            {masked === undefined ? (
                              <span className="muted" style={{ fontSize: 12 }}>loading…</span>
                            ) : !masked ? (
                              <span className="muted">—</span>
                            ) : (
                              <div style={{ display: 'flex', alignItems: 'center', gap: 6, minWidth: 0 }}>
                                <code
                                  title={masked}
                                  style={{
                                    flex: '0 1 auto', minWidth: 0,
                                    fontFamily: 'var(--font-mono)', fontSize: 12, color: 'var(--muted)',
                                    overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap',
                                    background: 'var(--surface-2)', border: '1px solid var(--border)',
                                    borderRadius: 'var(--r-xs)', padding: '2px 8px',
                                  }}
                                >
                                  {masked}
                                </code>
                                <button
                                  className="btn btn-ghost btn-sm"
                                  style={{ padding: '0 6px', flexShrink: 0 }}
                                  onClick={() => copy(masked, 'Masked key copied')}
                                  title="Copy masked key"
                                  aria-label={`Copy masked key for ${ch.name}`}
                                >
                                  <Icon name="copy" size={12} />
                                </button>
                              </div>
                            )}
                          </td>
                          <td style={{ textAlign: 'right' }}>
                            <div style={{ display: 'inline-flex', gap: 4 }}>
                              <button
                                className="btn btn-ghost btn-sm"
                                title="Edit"
                                aria-label={`Edit ${ch.name}`}
                                onClick={() => openEdit(ch)}
                                style={{ padding: '0 8px' }}
                              >
                                <Icon name="edit" size={13} />
                              </button>
                              <button
                                className="btn btn-ghost btn-sm"
                                title="Delete"
                                aria-label={`Delete ${ch.name}`}
                                onClick={() => { setPendingDelete(ch); setDeleteError(undefined) }}
                                style={{ padding: '0 8px', color: 'var(--err)' }}
                              >
                                <Icon name="trash" size={13} />
                              </button>
                            </div>
                          </td>
                        </tr>
                      )
                    })}
                  </tbody>
                </table>
              </div>
            )}
          </div>
        )}
      </div>

      <ChannelEditor
        open={editorOpen}
        mode={editorMode}
        initial={editorInitial}
        templates={templates}
        rules={rules}
        busy={createMutation.isPending || updateMutation.isPending}
        error={editorError}
        onCancel={() => setEditorOpen(false)}
        onSubmit={submitEditor}
      />

      <Modal
        open={!!pendingDelete}
        onClose={() => { if (!deleteMutation.isPending) { setPendingDelete(null); setDeleteError(undefined) } }}
        title="Delete channel"
        width={460}
        footer={
          <>
            <button
              className="btn btn-sm"
              onClick={() => { setPendingDelete(null); setDeleteError(undefined) }}
              disabled={deleteMutation.isPending}
            >
              Cancel
            </button>
            <button
              className="btn btn-sm btn-danger"
              disabled={deleteMutation.isPending}
              onClick={() => pendingDelete && deleteMutation.mutate(pendingDelete.name)}
            >
              {deleteMutation.isPending
                ? <span className="spinner" style={{ width: 12, height: 12 }} />
                : <Icon name="trash" size={13} />}
              Delete channel
            </button>
          </>
        }
      >
        {pendingDelete && (
          <div style={{ fontSize: 13, color: 'var(--ink-2)' }}>
            <p style={{ marginTop: 0 }}>
              You're about to delete <strong>{pendingDelete.name}</strong>.
            </p>
            <p>
              The gateway will refuse the delete if any router rule (or fallback) still points at this
              channel — fix the router first, then retry.
            </p>
            {deleteError && (
              <div style={{ marginTop: 10, padding: '8px 12px', borderRadius: 'var(--r-sm)', background: 'var(--err-soft)', color: 'var(--err)', fontSize: 12 }}>
                {deleteError}
              </div>
            )}
          </div>
        )}
      </Modal>
    </>
  )
}
