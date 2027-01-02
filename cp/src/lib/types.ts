// ---------------------------------------------------------------------------
// Matches Rust structs in src/server.rs and src/config.rs exactly.
// ---------------------------------------------------------------------------

// --- /api/dashboard/analytics ---

export interface OverviewDelta {
  total_requests: number
  total_tokens: number
  avg_latency_ms: number
  success_rate: number
}

export interface Overview {
  total_requests: number
  total_tokens: number
  input_tokens: number
  output_tokens: number
  cache_read_tokens?: number
  cache_write_tokens?: number
  cache_hit_rate?: number
  avg_latency_ms: number
  ttft_p50_ms?: number | null
  total_latency_p50_ms?: number | null
  decode_tps?: number | null
  success_rate: number
  delta: OverviewDelta
}

export interface TrendPoint {
  bucket: string
  label: string
  requests: number
  error_count?: number
  input_tokens: number
  output_tokens: number
  cache_read_tokens?: number
  cache_write_tokens?: number
  total_tokens: number
  error_rate: number
  avg_latency_ms: number
  ttft_p50_ms?: number | null
  decode_tps?: number | null
  success_rate: number
}

export interface TrendSection {
  unit: string
  points: TrendPoint[]
}

export interface ShareItem {
  name: string
  requests: number
  total_tokens: number
  percentage: number
}

export interface ModelRouterSection {
  model_share: ShareItem[]
  router_summary: ShareItem[]
  channel_summary: ShareItem[]
}

export interface TopologyNode {
  name: string
  kind: string
}

export interface TopologyLink {
  source: number
  target: number
  value: number
  total_tokens: number
}

export interface FlowSummary {
  team_id: string
  router: string
  channel: string
  model: string
  requests: number
  total_tokens: number
}

export interface TopologySection {
  nodes: TopologyNode[]
  links: TopologyLink[]
  flows: FlowSummary[]
  render_mode: string
}

export interface TeamLeaderboardItem {
  team_id: string
  total_requests: number
  total_tokens: number
}

export interface TeamModelUsageItem {
  team_id: string
  model: string
  total_requests: number
  total_tokens: number
}

export interface TeamUsageSection {
  leaderboard: TeamLeaderboardItem[]
  model_usage: TeamModelUsageItem[]
}

export interface ChannelLatencyItem {
  channel: string
  total_requests: number
  avg_latency_ms: number
  p95_latency_ms: number
}

export interface SystemReliabilitySection {
  error_rate_trend: TrendPoint[]
  channel_latency: ChannelLatencyItem[]
}

export interface FilterOptions {
  groups?: string[]
  teams: string[]
  models: string[]
  routers: string[]
  channels: string[]
  clients: string[]
}

export interface PerformanceItem {
  channel: string
  model: string
  upstream_model?: string | null
  requests: number
  errors: number
  error_rate: number
  input_tokens: number
  output_tokens: number
  cache_read_tokens: number
  cache_write_tokens: number
  cache_hit_rate: number
  latency_p50_ms: number
  latency_p95_ms: number
  ttft_p50_ms?: number | null
  ttft_p95_ms?: number | null
  total_p50_ms?: number | null
  total_p95_ms?: number | null
  decode_tps?: number | null
  stream_output_tokens: number
  stream_decode_ms: number
  cost?: number | null
  sample_record_id: number
}

export interface ErrorCodeCount {
  status_code: number
  count: number
}

export interface ErrorCauseItem {
  status_code: number
  channel: string
  model: string
  reason: string
  count: number
  sample_record_id: number
}

export interface ErrorBreakdownSection {
  total_errors: number
  by_status_code: ErrorCodeCount[]
  top_causes: ErrorCauseItem[]
}

// --- cost section (present only when `pricing` is configured on the backend) ---

export interface CostMemberItem {
  /** User identity (wire `team_id`). */
  id: string
  /** The user's team (wire `group`), if any. */
  group: string | null
  actual_cost: number
  reference_cost: number
}

export interface CostModelItem {
  name: string
  actual_cost: number
  reference_cost: number
}

export interface SubscriptionItem {
  /** Name of the subscription pricing rule. */
  name: string
  monthly_fee: number
  accrued_fee: number
  /** Tokens (in+out+cache) used on this rule this window. */
  tokens_used: number
  /** Included quota prorated to this window (0 when no quota set). */
  quota_tokens: number
  /** tokens_used / quota_tokens (0 when no quota). >1 = over quota. */
  utilization: number
  idle_fee: number
}

export interface CostSection {
  currency: string
  actual_cost: number
  reference_cost: number
  /** Percent change in actual_cost vs the previous window. */
  delta_actual_cost: number
  /** 1 - actual/reference (how much cheaper than list PAYG). */
  effective_discount: number
  /** Estimated savings from prompt cache hits under PAYG rules. */
  cache_saved_estimate?: number
  /** Window duration in seconds (used for 30d run-rate projection). */
  window_secs?: number
  by_member: CostMemberItem[]
  by_model: CostModelItem[]
  subscriptions: SubscriptionItem[]
}

// --- behavior section (present only when `profiling.enabled` on the backend) ---

/** One tripped detection signal, with evidence and a suggested action. */
export interface BehaviorFlag {
  /** repeat_rate | rate_spike | error_storm | output_zero | spend_spike | off_hours */
  signal: string
  /** warning | critical */
  severity: string
  /** The metric value that tripped the flag. */
  value: number
  /** The configured threshold it exceeded. */
  threshold: number
  /** Human-readable evidence (counts, z-scores) — never prompt content. */
  detail: string
  /** observe | rate_limit | disable — advisory; the operator confirms. */
  suggested_action: string
}

/** A member's raw window metrics — the numbers the flags read. */
export interface BehaviorProfile {
  requests: number
  repeat_rate: number
  error_ratio: number
  output_zero_ratio: number
  night_ratio: number
  /** Request-rate z-score vs the member's baseline (omitted when too sparse). */
  rate_z?: number
  /** Reference-cost z-score vs baseline (omitted without pricing/baseline). */
  spend_z?: number
  /** Window reference cost (omitted when pricing is not configured). */
  reference_cost?: number
}

export interface BehaviorMember {
  /** User identity (wire `team_id`). */
  id: string
  /** The user's team (wire `group`), if any. */
  group: string | null
  /** Highest severity across this member's flags. */
  severity: string
  /** Escalated suggested action across this member's flags. */
  suggested_action: string
  profile: BehaviorProfile
  flags: BehaviorFlag[]
}

export interface BehaviorSection {
  window_secs: number
  /** Members with enough samples this window to be judged. */
  evaluated: number
  /** Of those, how many tripped at least one flag. */
  flagged: number
  /** Flagged members only, most severe first. */
  members: BehaviorMember[]
}

export interface RecordCursor {
  id: number
  timestamp: string
}

export interface AnalyticsResponse {
  generated_at: string
  range: string
  filter_options: FilterOptions
  overview: Overview
  trend: TrendSection
  topology: TopologySection
  team_usage: TeamUsageSection
  system_reliability: SystemReliabilitySection
  model_router: ModelRouterSection
  /** Per-client (tool) usage breakdown; records without a detected client bucket as "Unknown". */
  client_usage: ShareItem[]
  /** Per-(channel, model) performance & latency metrics. */
  performance?: PerformanceItem[]
  /** Aggregated error status codes and normalized causes. */
  errors?: ErrorBreakdownSection
  /** Cost breakdown — omitted entirely when the backend has no `pricing` configured. */
  cost?: CostSection
  /** Behavior/abuse detection — omitted entirely when `profiling` is not enabled. */
  behavior?: BehaviorSection
  records_meta: { total: number; latest_cursor: RecordCursor | null }
}

// --- /api/dashboard/records ---

export interface UsageRecord {
  id: number
  timestamp: string
  request_id: string | null
  /**
   * Naming note: `team_id` is the identity of one API key = one *user* in the UI.
   * The real *team* is the owning `AdminTeam.group`, resolved client-side. The
   * wire field name stays `team_id`; only the display labels say "User"/"Team".
   */
  team_id: string
  router: string
  matched_rule: string | null
  final_channel: string
  channel: string
  model: string
  input_tokens: number
  output_tokens: number
  latency_ms: number | null
  fallback_triggered: boolean
  status: string
  status_code: number | null
  error_message: string | null
  provider_trace_id: string | null
  provider_error_body: string | null
  /** Normalized calling tool/client (e.g. "Claude Code", "Codex"), null if undetected. */
  client: string | null
  /** Raw User-Agent (truncated) for drill-down. */
  user_agent: string | null
  /**
   * One-way fingerprint of the conversation's stable prefix — the same key
   * session affinity routes on. Requests sharing it are turns of one
   * conversation. Null when the body carried no conversation array.
   */
  session_key: string | null
  cache_read_tokens?: number
  cache_write_tokens?: number
  is_stream?: boolean
  ttft_ms?: number | null
  total_latency_ms?: number | null
  upstream_model?: string | null
  protocol?: string | null
  endpoint?: string | null
  attempt_count?: number
}

/** One captured gateway log line, streamed from `/api/cp/logs/stream`. */
export interface LogEntry {
  /** Monotonic per-process sequence number; used to resume after a reconnect. */
  seq: number
  timestamp: string
  level: 'TRACE' | 'DEBUG' | 'INFO' | 'WARN' | 'ERROR'
  target: string
  message: string
  /** Present on lines emitted inside a request span; matches `UsageRecord.request_id`. */
  request_id?: string
  team_id?: string
}

export interface RecordsResponse {
  data: UsageRecord[]
  total: number
  limit: number
  offset: number
  latest_cursor: RecordCursor | null
  new_records: number
}

// --- /admin/channels ---

export type ProviderType =
  | 'openai' | 'anthropic' | 'gemini' | 'custom_dual'
  | 'deepseek' | 'moonshot' | 'minimax' | 'ollama'
  | 'jina' | 'openrouter' | 'zai'

export interface AdminChannel {
  name: string
  provider_type: ProviderType
  base_url: string
  anthropic_base_url: string | null
  responses_base_url: string | null
  /** Requested model name -> upstream model name. Exact match; null when unset. */
  model_map: Record<string, string> | null
  /** Explicit list of models supported by this channel, or null when unset. */
  models: string[] | null
  /** Name of the pricing rule this channel bills under, or null (untracked). */
  pricing: string | null
}

export interface CreateChannelRequest {
  name: string
  provider_type: ProviderType
  base_url: string
  api_key: string
  anthropic_base_url?: string | null
  responses_base_url?: string | null
  headers?: Record<string, string> | null
  model_map?: Record<string, string> | null
  /** At least one concrete model ID is required. */
  models: string[]
  /** Pricing rule name, or null/omitted for untracked. */
  pricing?: string | null
}

/** Body of `POST /admin/channel-models` — fetch models from upstream `/models`. */
export interface ChannelModelsRequest {
  /** Existing channel whose stored key/headers fill in omitted fields. */
  name?: string
  provider_type: ProviderType
  base_url: string
  /** Omit to use the stored key of `name`. */
  api_key?: string
}

export interface ChannelModelsResponse {
  ok: boolean
  models: string[]
  status?: number
  latency_ms?: number
  url?: string
  message: string
  detail?: string
}

/** Body of `POST /admin/channel-test` — unsaved form values. */
export interface ChannelTestRequest {
  /** Existing channel whose stored key/headers fill in omitted fields. */
  name?: string
  provider_type: ProviderType
  base_url: string
  anthropic_base_url?: string | null
  responses_base_url?: string | null
  /** When true, also sends a minimal /v1/responses probe. */
  test_responses?: boolean
  /** Omit to use the stored key of `name`. */
  api_key?: string
  model_map?: Record<string, string> | null
  /** Model for a 1-token chat probe; omit to only list /models. */
  model?: string
}

export type ChannelTestOutcome = 'ok' | 'warn' | 'error' | 'skipped'

export interface ChannelTestResult {
  protocol: 'openai' | 'anthropic' | 'responses'
  kind?: 'models' | 'chat' | 'responses'
  outcome: ChannelTestOutcome
  status?: number
  latency_ms?: number
  url?: string
  message: string
  detail?: string
  /** What went over the wire (key redacted, bodies truncated). */
  debug?: {
    method: string
    request_body?: string
    response_headers?: [string, string][]
    response_body?: string
    error?: string
  }
  models?: string[]
}

export interface UpdateChannelRequest {
  provider_type?: ProviderType
  base_url?: string
  /** Omit to keep current. Empty string is rejected. */
  api_key?: string
  anthropic_base_url?: string | null
  responses_base_url?: string | null
  headers?: Record<string, string> | null
  model_map?: Record<string, string> | null
  /** Omit to keep current (must already be non-empty); when supplied, must contain at least one concrete model ID. */
  models?: string[]
  /** Omit to keep current; empty string clears it (untracked); a name sets it. */
  pricing?: string | null
}

// --- /admin/pricing ---

/** One row of a PAYG rule's rate card: a model pattern → per-token rates. */
export interface ModelPriceRow {
  /** Model glob, e.g. "*flash*" or "deepseek-v4-pro". First match wins; keep "*" last. */
  match: string
  input: number
  output: number
  cache_read?: number | null
  cache_write?: number | null
}

/** One named, independent pricing rule. A channel selects one by name. */
export interface PricingRule {
  name: string
  /** 'payg' = a rate card (per-model rows); 'subscription' = fixed monthly fee. */
  type: 'payg' | 'subscription'
  /** PAYG: per-model price rows (first match wins). */
  prices?: ModelPriceRow[]
  /** Subscription only. */
  monthly_fee?: number
  billing_day?: number
  included_quota_tokens?: number | null
}

export interface PricingConfig {
  currency: string
  /** Rates are per this many tokens (default 1_000_000). */
  unit: number
  rules: PricingRule[]
}

/** GET /admin/channels/api_keys entry. */
export interface ChannelApiKeyEntry {
  name: string
  /** Server-side masked form, e.g. "sk-…ab0c". */
  api_key: string
}

/** GET /api/cp/provider-templates entry — vendor preset & default URLs. */
export interface ProviderTemplate {
  id?: string
  label?: string
  group?: string
  provider_type: ProviderType
  base_url: string
  anthropic_base_url: string | null
  responses_base_url?: string | null
  supports_responses?: boolean
  note?: string
}

export interface AdminListResponse<T> {
  object: 'list'
  data: T[]
}

// --- /admin/routers ---

export interface TargetChannel {
  name: string
  weight: number
}

export interface MatchSpec {
  models: string[]
}

export interface RouterRule {
  match: MatchSpec
  channels: TargetChannel[]
  strategy: string
  /** Pin a conversation to one channel across turns (prompt-cache affinity). */
  session_affinity?: boolean
}

export interface AdminRouter {
  name: string
  rules: RouterRule[]
  channels?: TargetChannel[]
  strategy?: string
  fallback_channels?: string[]
}

export interface RouterRuleInput {
  models: string[]
  channels: { name: string; weight?: number }[]
  strategy?: string
  session_affinity?: boolean
}

export interface CreateRouterRequest {
  name: string
  rules: RouterRuleInput[]
  fallback_channels?: string[]
}

export interface UpdateRouterRequest {
  rules?: RouterRuleInput[]
  fallback_channels?: string[]
}

// --- /admin/teams & /admin/limit-policies ---

export type LimitPolicyMode = 'enforce' | 'warn'

export interface RateLimit {
  rpm: number | null
  tpm: number | null
  rpd?: number | null
  tpd?: number | null
  rpmo?: number | null
  tpmo?: number | null
}

export interface LimitPolicy {
  name: string
  description?: string | null
  mode: LimitPolicyMode
  rpm?: number | null
  tpm?: number | null
  rpd?: number | null
  tpd?: number | null
  rpmo?: number | null
  tpmo?: number | null
}

export interface EffectiveLimit {
  source: 'none' | 'custom' | 'user_policy' | 'group_policy' | 'default_policy' | 'custom_override'
  policy_name: string | null
  mode: LimitPolicyMode
  rpm: number | null
  tpm: number | null
  rpd: number | null
  tpd: number | null
  rpmo: number | null
  tpmo: number | null
}

export interface TeamPeriodUsage {
  day_requests: number
  day_tokens: number
  month_requests: number
  month_tokens: number
}

export interface LimitPoliciesResponse {
  policies: LimitPolicy[]
  group_bindings: Record<string, string>
  default_policy: string | null
  templates: LimitPolicy[]
  usage: Record<string, TeamPeriodUsage>
}

export interface LimitBindingsUpdate {
  default_policy?: string | null
  group_bindings?: Record<string, string | null>
  team_bindings?: {
    team_ids: string[]
    limit_policy: string | null
  }
}

export interface LimitSimulationRequest {
  rpm?: number | null
  tpm?: number | null
  rpd?: number | null
  tpd?: number | null
  rpmo?: number | null
  tpmo?: number | null
  group?: string | null
  team_ids?: string[]
  days?: number
}

export interface SimulationUserHit {
  team_id: string
  peak_rpm: number
  peak_tpm: number
  peak_rpd: number
  peak_tpd: number
  total_requests_7d: number
  total_tokens_7d: number
  exceeded_dimensions: string[]
}

export interface LimitSimulationResult {
  window_days: number
  evaluated_users: number
  affected_users_count: number
  rpm_hit_minutes: number
  tpm_hit_minutes: number
  rpd_hit_days: number
  tpd_hit_days: number
  affected_users: SimulationUserHit[]
}

export interface TeamPolicy {
  allowed_routers: string[]
  allowed_models: string[] | null
  limit_policy?: string | null
  rate_limit: RateLimit | null
}

// Naming note: an `AdminTeam` record is one API key = one *user* in the UI
// (labelled "User" / "User ID"); its `group` is the real *team* (labelled
// "Team"). Wire field names (`id`, `group`) are unchanged — only display differs.
export interface AdminTeam {
  id: string
  /** The user's *team* (wire name kept as `group`). Empty/null render as "Default". */
  group: string | null
  /** Defaults to true. When false, all model requests from this team are rejected. */
  enabled: boolean
  policy: TeamPolicy
  effective_limit?: EffectiveLimit
  /**
   * Present on create and api_key reset responses — the *unmasked* full
   * api_key. List/update/delete responses never include the key; fetch the
   * masked form from GET /admin/teams/api_keys.
   */
  api_key?: string
  api_key_revealed?: boolean
}

/** GET /admin/teams/api_keys entry. */
export interface TeamApiKeyEntry {
  id: string
  /** Server-side masked form, e.g. "sk-…ab0c". */
  api_key: string
}

export interface CreateTeamRequest {
  id: string
  group?: string | null
  enabled?: boolean
  api_key?: string
  allowed_routers?: string[]
  allowed_models?: string[] | null
  limit_policy?: string | null
  rate_limit?: RateLimit | null
}

export interface UpdateTeamRequest {
  group?: string | null
  enabled?: boolean
  allowed_routers?: string[]
  allowed_models?: string[] | null
  limit_policy?: string | null
  rate_limit?: RateLimit | null
}

// --- /api/cp/info ---

export interface CpInfo {
  version: string
  listen: string
  auth_required: boolean
  auth_key_count: number
  admin_count?: number
  admin_auth?: {
    rp_id: string
    rp_origins: string[]
    configured: boolean
    session_ttl_hours: number
    invite_ttl_hours: number
  }
  cors_origins: string[]
  timeouts: { connect_ms: number; request_ms: number; response_ms: number }
  retries: { max_attempts: number; backoff_ms: number }
  channels: number
  routers: number
  teams: number
  metrics_enabled: boolean
  hot_reload: boolean
  /** True when `profiling.enabled` on the backend — gates the Governance nav/page. */
  profiling_enabled?: boolean
}

// --- query params ---

export type TimeRange = '1h' | '24h' | '7d' | '30d'

export interface AnalyticsParams {
  range?: TimeRange
  group?: string
  team_id?: string
  router?: string
  channel?: string
  model?: string
  client?: string
}

export interface RecordsParams extends AnalyticsParams {
  limit?: number
  offset?: number
  since_timestamp?: string
  since_id?: number
  status?: string
  session_key?: string
}

// --- control-plane administrators (passkeys) ---

export type AdminRole = 'owner' | 'admin'

export interface AdminMe {
  id: string
  email: string
  role: AdminRole
  passkey_count: number
}

export interface AuthStatus {
  initialized: boolean
  key_configured: boolean
  open_mode: boolean
  rp: { id: string; origins: string[]; configured: boolean }
  me: AdminMe | null
}

export interface AdminUserRow {
  id: string
  email: string
  role: AdminRole
  created_at: number
  created_by: string
  last_login_at: number | null
  passkey_count: number
}

export interface AdminInviteRow {
  id: string
  email: string
  role: AdminRole
  created_by: string
  created_at: number
  expires_at: number
}

export interface CreatedInvite {
  id: string
  email: string
  role: AdminRole
  expires_at: number
  link: string
}

export interface PasskeyRow {
  id: string
  label: string | null
  created_at: number
  last_used_at: number | null
}

export interface CeremonyStart {
  ceremony_id: string
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  options: { publicKey: any }
}
