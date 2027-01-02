# Changelog

All notable changes to Apex Gateway will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Planned
- Rule-based routing with content filtering
- PII masking engine for data compliance

## [0.18.0] - 2027-01-02

Adds first-class, same-protocol OpenAI Responses API forwarding (including
stateful sub-resource endpoints) and simplifies Channel upstream configuration
with grouped vendor presets, live resolved endpoint previews, and smart URL
normalization.

### Added
- **Same-protocol OpenAI Responses API & stateful sub-endpoints.** Introduced
  `RouteKind::OpenaiResponses` and `channel_supports_responses` (#89) with
  `POST /v1/responses`, `POST /v1/responses/input_tokens`, and stateful
  sub-resource routes (`GET/DELETE /v1/responses/:response_id`,
  `POST /v1/responses/:response_id/cancel`,
  `GET /v1/responses/:response_id/input_items`) plus non-`/v1` compatibility
  aliases. Added a tenant-isolated memory + SQLite `response_routes` store
  (`src/responses_state.rs`, default 7-day sliding TTL) to pin
  `previous_response_id` follow-ups and sub-resource calls to the originating
  channel, re-check team router/model policy against live config, and evict
  cached routes on successful `DELETE`. Non-Responses native channels
  (`anthropic`, `gemini`, `jina`) without `responses_base_url` are rejected
  with HTTP `400` rather than silently translated.
- **Per-channel `responses_base_url` & grouped vendor presets.** Added optional
  `Channel.responses_base_url` across config, `/admin/channels` CRUD,
  `/admin/channel-test` (using `max_output_tokens: 16` and reusing
  `known_origins` / SSRF checks), and CLI (`--responses-base-url` /
  `--clear-responses-base-url`) (#89). Extended `providers.json` with grouped
  presets (`Global`, `China Cloud`, `Local & Custom`), including `xai`,
  Alibaba Bailian (Intl/CN), Volcengine Ark, Tencent Cloud TokenHub,
  self-hosted vLLM, and `zai` (`https://api.z.ai/api/v1`), while preserving
  canonical first-match template order for CLI compatibility.
- **Operations rollout guide & API/config docs.** Added
  `docs/current/guides/responses-api-rollout.md` and updated
  `docs/index.md`, `docs/current/reference/config-reference.md`, and
  `docs/current/reference/api-contracts.md` (#89).

### Changed
- **Simplified Control Plane Channel upstream editor.** Replaced the flat
  provider dropdown with a grouped `<select>` preset picker displaying the
  underlying `provider_type` (#89). Consolidated URL inputs around a single
  primary `Base URL` with paste/blur suffix normalization (including Z.AI
  `/paas/v4/responses` auto-correction), a live resolved endpoint preview
  (`Chat`, `Responses`, `Anthropic`), a collapsible
  `Protocol-specific URLs (optional)` section, a `Probe Responses` toggle
  (disabled when unsupported), and `Responses` badges/endpoint lines on the
  Channels table.

### Fixed
- **Responses streaming HTTP 400, usage/cache accounting, and double-billing.**
  Stopped injecting `stream_options.include_usage` on Responses requests across
  all adapters (#89). Updated `usage.rs` to log `protocol = "openai_responses"`,
  capture `response_id` on `response.created` / non-streaming responses, parse
  nested `response.usage` on `response.completed` / `incomplete` / `failed`,
  peel `input_tokens_details.cached_tokens` out of `input_tokens` into
  `cache_read_tokens` without changing Anthropic semantics, recognize reasoning
  delta events for TTFT, and emit Responses SSE `event: error` on stream
  failure. Added `TelemetryContext.skip_token_usage` so `GET /v1/responses/:id`
  and `POST .../cancel` do not double-bill echoed `usage` snapshots. Updated
  `request_hash` and `session_key` for `instructions`, `input`,
  `previous_response_id`, and `conversation`, and tightened
  `validate_response_id` to reject `.`, `..`, and non-`[A-Za-z0-9._:-]`
  characters.
- **Pure-Anthropic channel probe guard.** Skipped Responses probing on
  `ProviderType::Anthropic` channels without `responses_base_url` in
  `POST /admin/channel-test` (#89).

## [0.17.1] - 2027-01-01

Refactors the Control Plane **Models** page to list concrete models configured
on channels instead of router glob patterns.

### Changed
- **Concrete channel-first Models catalog.** Reworked `cp/src/pages/ModelsPage.tsx`
  and added `cp/src/pages/ModelsPage.css` (#87) to aggregate concrete model IDs
  from each channel's `models` and `model_map` keys (merging case-insensitively
  to avoid double-counting analytics), with a first-match-aware fallback for
  legacy channels without explicit `models`.
- **Router lookup, filters, and responsive table layout.** Added a deterministic,
  ReDoS-safe glob matcher mirroring Rust `glob::Pattern` (0.3.3) and
  `activeRuleChannels` parity with `order_channels` / `proxy.rs` (#87). Unified
  `Unrouted` status across the header summary, table, and filters; added search
  plus Channel, Router (`router:*` / `unrouted`), and Status filters with
  stale-value protection; switched `Trend` / `Status` column sizing to avoid
  clipping and added `:focus-visible` styling on the table scroll container.

## [0.17.0] - 2027-01-01

Requires concrete channel models, stabilizes `/models` with deterministic
config-driven resolution and single-model lookup, unifies the Channel Models &
Mapping editor, and merges long-tail nodes in the Traffic Topology Sankey view.

### Added
- **Single-model lookup & deterministic `/models` API.** Replaced
  usage-history and random-LB resolution with pure, config-driven
  `resolve_authorized_models` backed by a precomputed `ChannelModelIndex` (#84).
  Added `GET /v1/models/*model_id` and `GET /models/*model_id` (supporting slash
  IDs such as `openai/gpt-4o`), and exempted `GET`/`HEAD` requests on `/models`,
  `/v1/models`, `/models/*`, and `/v1/models/*` from team rate limiting.
- **Long-tail merging & interactive expansion in Traffic Topology Sankey.**
  Extracted pure layout and grouping logic into `cp/src/lib/sankey.ts` (#85).
  Each column caps at 8 visible slots (keeping at least the top 4 and folding
  tail nodes below 1.5% share into a single `+{N} others` node) with
  re-aggregated ribbons for both `By Requests` and `By Tokens`, hover member
  breakdown tooltips, per-column expand/`fold` controls, and a `Top` / `All`
  toggle.

### Changed
- **Mandatory channel models & unified Models & Mapping editor.**
  `POST /admin/channels` and `PATCH /admin/channels/:name` now require at least
  one concrete (non-glob) model ID, while legacy on-disk `config.json` files
  without `models` remain loadable at startup (#84). `normalize_model_map`
  validates keys/values and drops no-op identity mappings, pure-Anthropic
  channel probes hit only `POST /v1/messages`, and CLI `channel add/update`
  supports `--model`. The Control Plane Channel editor adds a 2-column
  **Connection & Billing** layout, a unified **Models & Mapping** table, a
  searchable `Fetch /models` picker, and a `Test & Add` probe flow with inline
  failure diagnostics, plus a `Models` column on the Channels table.

### Fixed
- **Sankey layout overflow, ribbon protrusion, and state hygiene.** Replaced
  the clamped 400px SVG height with piecewise-linear `solveColumnScale` and
  dynamic height so columns clear headers and never clip at the bottom (#85).
  Clamped filled ribbons (`allocateIntervals`) flush inside source and target
  node bars, added CJK/emoji-safe width-aware label truncation and keyboard
  accessibility (`role="button"`, `Enter`/`Space`), aligned percentage
  formatting (`fmtShare`), and reset expanded columns on filter/range changes.

## [0.16.0] - 2026-12-31

Adds reusable rate-limit & daily/monthly quota policies, streaming telemetry
analytics, a redesigned dual-theme Control Plane UI, and security hardening.

### Added
- **Reusable rate-limit & quota policies (`limit_policies`).** Added
  `/admin/limit-policies` CRUD, default/group/user bindings, built-in starter
  templates (`init-templates`), and a 7-day dry-run simulator (#82). Supports
  daily (`RPD`/`TPD`) and monthly (`RPMo`/`TPMo`) quotas with `Warn` (shadow)
  and `Enforce` modes, plus `user override > user policy > group policy >
  default policy` precedence.
- **Streaming telemetry & analytics.** Added SQLite telemetry columns
  (`is_stream`, `ttft_ms`, `total_latency_ms`, `upstream_model`, `protocol`,
  `endpoint`, `attempt_count`) with idempotent migrations (#82). Captures real
  TTFT across OpenAI Chat Completions, OpenAI Responses API, Anthropic, and
  Gemini streams, end-to-end latency, decode TPS, and cache-inclusive tokens.
- **Enhanced Dashboard & Request Detail Drawer.** Added full-width switchable
  **Performance Matrix** (`By Channel` | `By Model`), **Error Breakdown**,
  interactive **Trend Explorer** (`5m` buckets for `1h`), `GET /api/dashboard/records/:id`,
  and a unified `<RequestDetailDrawer />` across Overview, Live Tail, and
  Records (#82).

### Changed
- **Control Plane UI redesign.** Introduced Warm Light and Warm Charcoal Dark
  dual themes with anti-FOUC bootstrap, collapsible/responsive sidebar with
  mobile drawer clearance and `Escape` dismiss, `⌘K` Command Palette, compact
  single-line `FilterBar` with `+ Filter` popover and `RangePicker`
  (`1h`/`24h`/`7d`/`30d`), URL-as-single-source-of-truth filter sync, and
  harmonized styling across all 13 Control Plane pages and Auth screens (#82).
- **Safe quota accounting.** Introduced a single-shot `Drop`-guarded
  `QuotaReservation` that locks reservation `(day_key, month_key)` to prevent
  double-refunds across retry/fallback, leaks on early rejections, and
  midnight/month rollover misattribution (#82).
- **Validation & performance.** Enforced `load_config` policy reference checks,
  reserved policy name guards, strict negative/integer validation on backend
  and frontend forms, `ConfirmDialog` for policy deletion, and
  `tokio::task::spawn_blocking` on heavy policy list/simulation queries (#82).

### Security
- Hardened inbound/outbound header sanitization, unified constant-time API key
  comparisons, redacted URI query-string secrets in `Request Received` pipeline
  logs, enforced atomic `0600` config saves, neutralized CSV formula injection
  in `RecordsPage` export, and replaced raw internal dashboard `500` error
  bodies with generic JSON errors (#82).

## [0.15.0] - 2026-12-24

Adds one-click user API key rotation and channel-level supported model
configuration with upstream `/models` discovery.

### Added
- **User (Team) API key reset.** Added `POST /admin/teams/:team_id/api_key/reset`
  to rotate a user's API key atomically (auto-generating a cryptographically
  random `sk-apex-…` key via `OsRng` or accepting an explicit replacement key
  with uniqueness validation), returning the new key once with
  `Cache-Control: no-store` (#80). The Control Plane Users page gains a
  **Reset API key** action with a confirmation prompt and one-time reveal modal.
- **Channel supported models & upstream `/models` discovery.** Channels now
  support an optional, backward-compatible `models` list in `config.json` and
  `/admin/channels` CRUD, plus a new `POST /admin/channel-models` endpoint that
  fetches available models from `base_url`'s `/models` endpoint (supporting
  OpenAI `data[].id`, Ollama/Gemini `models[].name`, and bare arrays, up to
  4 MiB / 2,000 models) (#80).
  - The Control Plane Channel editor adds a **Supported models** section with
    **Fetch /models**, a searchable multi-select picker, manual/batch entry,
    and removable model chips, while displaying model counts on the Channels
    table.
  - `GET /v1/models` now includes configured `channel.models` for channels
    referenced by the team's allowed routers (filtered by team `allowed_models`
    and router rules).

### Security
- Hardened `POST /admin/channel-test` and `POST /admin/channel-models` with
  fail-closed `known_origins` verification so stored custom `headers` (which
  may hold secondary credentials) are never forwarded to an arbitrary host even
  when a custom `api_key` is supplied (#80).

## [0.14.1] - 2026-12-21

Hardens upstream SSRF defenses, response-header timeouts, and config persistence,
and fixes upstream URL joining for OpenAI-compatible endpoints using non-`v1`
version paths.

### Added
- Optional `global.block_private_upstreams` setting (defaults to `false` so local
  Ollama and LAN vLLM upstreams continue working out of the box) to reject
  loopback, RFC 1918 private, CGNAT, and `.localhost` / `.local` upstream targets
  when enabled (#77).

### Fixed
- **Versioned OpenAI `base_url` path joining.** OpenAI-compatible channels whose
  `base_url` already ends with an API version segment such as `/plan/v3/`,
  `/api/v3`, `/v2`, `/api/coding/paas/v4`, or `/v1beta` no longer get an extra
  `/v1` appended on live proxy requests or `POST /admin/channel-test` probes
  (#78). Base URLs without a version suffix and Anthropic / Gemini native routes
  keep their existing path behavior.
- **Upstream response-header (TTFB) timeout.** Outbound upstream requests now
  enforce a header deadline (`max(request_ms, response_ms)`) so connections that
  accept TCP and stall before sending HTTP headers fail over to fallback
  channels instead of hanging indefinitely (#77).
- **Immediate router cache invalidation.** Admin configuration mutations via
  `commit_config` immediately invalidate `RouterSelector`'s rule cache instead of
  waiting for hot-reload watcher debounce or cache expiry (#77).
- **Atomic config persistence & cached PII matchers.** `save_config` now writes a
  sibling temporary file (`0600` permissions for new files on Unix, preserving
  existing file permissions on updates), flushes to disk, and atomically renames
  into place; PII compliance regexes are pre-compiled and cached in `AppState`
  across requests (#77).

### Security
- **Upstream SSRF hardening.** Channel creation/updates and
  `POST /admin/channel-test` probes (including pre-connect DNS resolution checks)
  unconditionally block cloud instance-metadata, link-local, unspecified, and
  non-`http(s)` targets (`169.254.0.0/16`, `100.100.100.200`, `fe80::/10`,
  `fd00:ec2::254`, `0.0.0.0/8`, `metadata.google.internal`), and disable
  automatic HTTP redirect following on the shared upstream client to prevent
  redirect-based SSRF and cross-origin `Authorization` header leakage (#77).
- **Auth log secret redaction & Gemini native compliance.** Invalid team API keys
  are masked before being logged or streamed over `/api/cp/logs/stream`, and
  `compliance_middleware` now covers `/gemini/*` native inference routes with
  Gemini-shaped error responses while leaving streaming `direct_pass` upload
  bodies unbuffered (#77).

## [0.14.0] - 2026-12-17

Channels can now be tested straight from the control plane before saving, and
synced passkeys (`signCount = 0`) sign in cleanly.

### Added
- **Channel connection test in the control plane.** The Create / Edit Channel
  modal gains a pre-save connection test backed by `POST /admin/channel-test`
  (#74). Probes run through the production `prepare_request` pipeline so base
  URL path joining, dual-protocol rewriting, authentication headers, and
  `model_map` behave identically to live traffic.
  - Supports zero-token `GET /models` model-discovery probes (populating model
    suggestions in the form) as well as 1-token chat probes across both the
    OpenAI-compatible `base_url` and optional `anthropic_base_url`.
  - Surfaces redacted wire-level debug details (request payload, response
    status & headers, response body capped at 1 MiB, and transport error chain)
    when diagnosing upstream misconfigurations.

### Fixed
- **Passkey sign-in with synced passkeys.** Signing in with synced passkeys that
  permanently report a WebAuthn signature counter of `0` (Apple iCloud Keychain /
  Touch ID, Google Password Manager, 1Password) no longer fails with
  `"passkey counter anomaly detected; authentication rejected"` (#75).
  Counter-regression checks remain enforced for hardware / counter-backed
  authenticators (`signCount > 0`).
- Keep the open-mode warning banner readable above modal backdrops without
  overlapping modal headers on short viewports (#74).

### Security
- `POST /admin/channel-test` redacts API keys and custom header secrets from
  returned debug output and enforces same-origin matching before reusing a
  stored channel's API key on an unsaved URL (#74).

## [0.13.0] - 2026-12-16

The control plane gains real administrator accounts: email + passkey, with
owner and admin roles, replacing the shared admin key as the way people sign in.

### Added
- **Passkey sign-in for the control plane.** Administrators are identified by
  email and authenticate with a WebAuthn passkey (Touch ID, Windows Hello, a
  phone, a security key…). Signing in sets an `HttpOnly; SameSite=Strict`
  session cookie; the SPA no longer stores any secret in web storage, and the
  admin key previously kept in `localStorage` is wiped on first load.
- **First-time setup.** While no administrator exists, the control plane asks
  for an admin key from `global.auth_keys`, then binds the first **owner** to a
  passkey in the same browser. Deployments without an admin key bootstrap with
  `apex admin invite --email you@example.com` instead.
- **Invites & roles.** The initial administrator is the single **owner**. The
  owner invites teammates as **admins** from *Platform → Administrators* via a
  single-use link (default 24 h); admins can use the control plane normally
  except they cannot invite or remove administrators. Pending invites can be
  revoked.
- **Profile & self-service passkeys.** Every administrator manages their own
  passkeys from the account menu (*Profile* / `#/profile`): up to 3
  passkeys per account, keeping at least 1.
- **`apex admin invite | list | remove`** — local, offline management that
  writes `apex.db` directly. `invite` binds the owner when none exists yet and
  an admin otherwise; `remove` plus `invite` is the recovery path when the
  owner has lost their passkey.
- `global.admin_auth` config block: `rp_id`, `rp_name`, `rp_origins`,
  `session_ttl_hours` (12), `invite_ttl_hours` (24). Defaults work on
  `http://localhost:<port>`; any other deployment needs HTTPS plus `rp_id` /
  `rp_origins` (see the deployment guide).
- New SQLite tables `admin_users`, `admin_credentials`, `admin_invites`,
  `admin_sessions`, `admin_meta`, created automatically on startup.

### Changed
- `/admin/*`, `/api/*` and `/metrics` now accept either a passkey session or an
  admin key. The admin key keeps working for the CLI, scripts and monitoring,
  but it **cannot** manage administrators (`/admin/admins/*` returns 403).
- With no admin key configured, those endpoints stay open only until the first
  administrator exists; after that, sign-in is required.
- Model proxy routes (`/v1/*`) are unchanged: they never accept the
  control-plane session cookie.
- `GET /api/cp/info` reports `admin_count` and the effective `admin_auth`
  settings; `auth_required` also counts passkey administrators.

### Security
- Session and invite tokens are 256-bit random values stored only as blake3
  hashes. Cookie-authenticated writes must carry an `Origin` listed in
  `rp_origins` (CSRF defence in depth on top of `SameSite=Strict`).
- Admin-key comparison is now constant-time.

### Dependencies
- `webauthn-rs` 0.6 (pure-Rust crypto; no OpenSSL). `webauthn-authenticator-rs`
  as a dev-dependency for end-to-end ceremony tests.

## [0.12.2] - 2026-10-16

### Changed
- Simplify the Channels page: group provider and protocol details beneath readable
  channel names, align endpoints in a five-column table, and move counts into the
  page header. Narrow windows can scroll the table with keyboard focus support.

## [0.12.1] - 2026-09-16

A service-status fix, and a large internal restructuring of `src/server.rs`
that changes no behaviour.

### Fixed
- `apex service status` reported an installed-but-stopped service as a hard
  error, on both platforms. `launchctl print` fails on an unloaded label with a
  bare `Could not find service ... in domain for user gui: <uid>`, and
  `systemctl status` exits 3 for an inactive unit — either one read as a broken
  install. The two states are now distinguished on macOS and Linux alike: a
  missing plist or unit file still tells you to run `service install`, while an
  installed-but-idle service reports as such and prints the definition path plus
  the `service start` command. A service manager that cannot be run at all is
  still an error, so a broken environment is not reported as "stopped".

### Changed
- `src/server.rs` (7282 lines) is split into `src/server/` — twenty focused
  modules covering the route table, the request pipeline, admin CRUD, the
  control-plane endpoints and the dashboard aggregation. Usage attribution
  gains a type, collapsing the fourteen- and fifteen-argument logging calls
  that the success and failure paths each carried.

  No behaviour changes: each slice was verified as a pure move by extracting
  every function body and diffing them, and no file outside `src/server/`
  changed in any of them. Noted here only because anyone diffing v0.12.0 against
  this tag will see several thousand lines move and deserves to know it was a
  no-op.

## [0.12.0] - 2026-09-15

Channels gain a `model_map` editor in the control plane. The field already
existed in `config.json` and was honoured at request time; it just had no UI
and could not be read back over the admin API.

### Added
- **Model mapping in the channel editor.** The channel form now edits a
  channel's `model_map` — the per-channel rewrite of a requested model name to
  the upstream model, previously reachable only by hand-editing `config.json`.
  Mappings are edited as `requested model → upstream model` rows; duplicate
  source models and half-filled rows block the save instead of silently
  dropping a mapping. Removing every row clears the map. The channel list shows
  an `N mapped` badge whose tooltip lists the mappings.

### Fixed
- `GET /admin/channels` and the channel create/update responses now include
  `model_map`. The write paths already accepted it, but the read paths dropped
  it, so any client reading a channel back could not see its mapping.
- A model named `__proto__` no longer disappears from a channel's mapping. The
  gateway stores the key verbatim, but the control plane rebuilt the map by
  object assignment, which hits `Object.prototype`'s inherited accessor instead
  of creating an own property. The row vanished on save, and because the
  rebuilt map then compared as "changed to empty", the channel's *entire*
  mapping was cleared — on a save that never touched the model map. The same
  key was also dropped by the list query's structural sharing on every refetch
  after the first.

## [0.11.2] - 2026-09-08

Patch release fixing display defects in the control plane's Channels table.

### Fixed
- Long pricing-rule names wrapped out of their billing badge instead of
  truncating: `.badge` is a fixed-height `inline-flex`, so `text-overflow` on the
  badge itself never applied to its text and the second line rendered outside the
  pill. Badge labels now truncate inside the pill, and `.badge` no longer wraps.
- Channel names were cut off far earlier than the column needed
  (`qwen_tp_intl_plan_80` rendered as `qwen_tp_i…`). The Channel column is wider,
  the name carries a `title` with the full value, and the table now scrolls
  horizontally below 940px instead of squeezing every column.
- The `ANTHROPIC` endpoint label ran into its URL — the label column was 60px
  against 63px of text — and is now wide enough for both labels.
- `custom_dual`, `openrouter`, `zai` and `jina` channels showed a grey `?` avatar
  because they had no provider mark. They now have their own marks, and unknown
  providers fall back to initials with a name-derived hue instead of `?`.

## [0.11.1] - 2026-08-17

Patch release fixing spurious 502s on slow non-streaming completions. Observed
against DeepSeek, but the cause is generic to any upstream that answers
`200 OK` before it starts generating.

### Fixed
- Non-streaming responses were guarded by a per-chunk *idle* timeout, which they
  can never satisfy. Providers send response headers before the model generates
  anything and then deliver the whole body at once when generation finishes, so
  the body is legitimately idle for the entire generation — measured at ~100s on
  DeepSeek for an 8k-token completion, against a 30s `response_ms`. Every
  completion slower than `response_ms` failed with
  `failed to read upstream response body: response timeout`, was retried into a
  second full (billed) generation, and returned 502 after roughly twice the
  timeout. Buffered bodies now get a whole-body deadline instead of an idle one.
- Upstream body timeouts are no longer retried. An identical retry re-runs a
  generation that the upstream has already produced and billed for, only to hit
  the same deadline — it doubled the cost and the client's wait before an
  unchanged 502. Transient transport errors are still retried.

### Changed
- `timeouts.request_ms` now does something. It was parsed, reported by the
  config API and documented, but never applied to any request; it is now the
  total response-body budget for non-streaming responses, while `response_ms`
  keeps its documented meaning as the inter-chunk idle timeout for streaming
  responses. The two cannot share one value: streaming wants a short idle guard
  to detect dead connections, buffered responses want a long total budget to
  accommodate slow models.

  The effective non-streaming budget is `max(request_ms, response_ms)`. Because
  `response_ms` previously guarded buffered bodies too, deployments that raised
  it to accommodate a slow model keep working on upgrade instead of newly timing
  out at a shorter `request_ms`. No config change is required; to tighten
  streaming dead-connection detection again, lower `response_ms` and set
  `request_ms` to the long budget.

## [0.11.0] - 2026-08-03

The control plane gains a live log view — the web equivalent of `apex logs`,
but sourced in-process so it works however the gateway was started. Usage rows
now record the conversation fingerprint, and Live Tail surfaces the request,
client, route and session behind each row.

### Added
- **Live log view in the control plane.** A new **Logs** page streams the
  gateway's own logs in real time — the web equivalent of `apex logs`. Logs are
  captured by a `tracing` layer into an in-process ring buffer (recent backlog)
  plus a broadcast channel (live push), and served over SSE at
  `GET /api/cp/logs/stream`. Unlike `apex logs`, which tails `apex.log.*` and so
  only works under `gateway start -d`, this works however the gateway was
  started — including the systemd/launchd service, which writes no such file.
  Supports level filtering, text search, pause/resume (buffered, no dropped
  lines), and a resume cursor so a reconnect neither gaps nor duplicates.
- **`session_key` recorded on every usage row.** The conversation fingerprint
  that session affinity already routed on (blake3 over the stable prefix:
  top-level `system` + first message) is now persisted for *all* requests, not
  just those matching a rule with `session_affinity`. This makes multi-turn
  conversations groupable after the fact. One-way hash — no prompt text is
  stored, same as `req_hash`. New nullable `usage_records.session_key` column
  (added by migration; historical rows stay NULL), indexed on
  `(team_id, session_key)`.

### Changed
- **Live Tail shows more per row.** Added Req ID (click to copy), Client
  (e.g. "Claude Code" — already recorded but never displayed), Router with its
  matched rule, and a color-coded Session chip so turns of one conversation are
  groupable at a glance. Channel now flags `↳ failover` when the request failed
  over off its primary. The request-detail drawer gained the same fields plus
  the raw User-Agent.

## [0.10.0] - 2026-08-02

Router rules gain in-rule failover and optional session affinity (sticky
routing) for prompt-cache alignment, plus a reworked control-plane router
editor for per-rule channel ordering and weights.

### Added
- **Session affinity (sticky routing)** for router rules. A new optional
  `session_affinity` flag pins a multi-turn conversation to a single channel so
  the upstream's prompt cache stays warm across turns. The session is identified
  by a conversation-stable prefix (top-level `system` + the first message), and
  the channel is chosen by a weighted consistent hash — weight still spreads
  distinct sessions across channels. Only meaningful for `random` / `round_robin`
  (`priority` is already deterministic). Exposed as a per-rule toggle in the
  control-plane router editor.
- Per-rule channel weight and ordering are now editable in the control-plane
  router editor: `priority` channels can be reordered (top = primary), and
  `round_robin` channels take a weight input.

### Changed
- Router rules now **fail over within the rule**: the matched rule's channels
  form an ordered candidate list (primary first, then the rest by strategy), and
  the gateway walks them before falling back to the router's `fallback_channels`.
  Previously only a single primary was tried per rule, so `priority` never used
  its lower-ranked channels and every strategy jumped straight to
  `fallback_channels` on failure.

### Fixed
- Config reference listed a non-existent `weighted` strategy; the valid
  strategies are `round_robin`, `random`, and `priority`.

## [0.9.2] - 2026-07-24

Patch release fixing token accounting for Anthropic-protocol streaming through
OpenAI-compatible / dual-protocol channels (e.g. Claude Code → Qwen/DashScope).

### Fixed
- Streaming usage was recorded as 0 tokens when an upstream framed SSE lines as
  `data:{...}` without the optional space after the colon (DashScope's Anthropic
  endpoint does this). The usage tracker and the OpenAI→Anthropic stream
  converter only matched `data: ` (with a space), so every event was skipped.
  Both now accept `data:` with or without the leading space, per the SSE spec.
- Anthropic streaming token counts are now taken as the max across
  `message_start` / `message_delta` snapshots instead of summed. Upstreams that
  repeat `input_tokens` in both frames (DashScope) no longer double-count, and a
  latent output over-count on standard Anthropic streams is fixed.

## [0.9.1] - 2026-07-23

Patch release fixing token accounting for OpenAI-compatible channels.

### Fixed
- Streaming responses on OpenAI-compatible channels (e.g. Qwen/DashScope,
  OpenRouter, Ollama, custom-dual/Z.ai on their OpenAI route) recorded 0 tokens
  in usage records / Live Tail. The gateway never injected
  `stream_options.include_usage=true` on outgoing streaming requests — only the
  Gemini adapter did — so upstreams omitted the terminal `usage` chunk and the
  usage tracker read zero. Injection now covers every OpenAI-format outgoing
  request, gated by protocol so Anthropic passthrough bodies are left untouched.
  This also removes a fabricated zero-usage delta on the Anthropic→OpenAI
  streaming conversion path.

## [0.9.0] - 2026-07-23

Behavior profiling and abuse/waste detection for the control plane: identify
loops, idle spinning, retry storms, zero-output calls, spend/rate spikes, and
off-hours automation, then review flagged users on a new Governance page and act
(rate-limit or disable) after manual confirmation. Opt-in via a new `profiling`
config section; entirely inert when unconfigured.

### Added
- Request fingerprinting (`usage_records.req_hash`): a one-way blake3 hash of the
  request's semantic payload — hash only, never prompt text — powering same-user
  repeat detection. Gated by `profiling.hash_requests`.
- Hourly rollup pre-aggregation table (`usage_rollup`) with a background job
  (one-time backfill, trailing-window refresh, independent retention) as the
  substrate for per-member behavior baselines.
- New optional `profiling` config section (enable switch, rollup settings, and
  detection thresholds) with validation.
- Read-time, stateless detection in the analytics API: a `behavior` section that
  flags members on six signals — repeat rate, rate spike, error storm, zero
  output, spend spike, off-hours — via rule thresholds plus rolling z-score
  baselines, with advisory suggested actions.
- Control-plane **Governance** page: flagged-user list with evidence and
  one-click disposition (set rate limit / disable) after manual confirmation;
  hidden entirely when profiling is not enabled (via `/api/cp/info`).
- Design doc: `docs/design/behavior-profiling.md`.

### Fixed
- Control plane: removed a duplicated filter bar on the Overview page.

## [0.8.0] - 2026-07-22

Cost tracking and per-channel billing for the control plane, plus a fix for the
misleading Team/Group terminology.

### Added
- **Cost tracking**: prompt-cache tokens are now recorded per request and priced
  separately from full-price input. Cache usage is read from each provider's usage
  payload — Anthropic (`cache_read/creation_input_tokens`), OpenAI
  (`prompt_tokens_details.cached_tokens`), DeepSeek (`prompt_cache_hit_tokens`) and
  Gemini (`cachedContentTokenCount`). New `cache_read_tokens` / `cache_write_tokens`
  columns are added via an idempotent migration.
- **Pricing rules** (`pricing` config): named rules selected per channel
  (`channel.pricing`). A pay-as-you-go rule is a rate card — per-model rows,
  first match wins — so one channel can price models differently (e.g. DeepSeek
  V4-Flash vs V4-Pro). A subscription rule is a fixed monthly fee with an optional
  quota; the fee is allocated to users by token share and utilization is tracked
  against the quota.
- **Control plane**: a new **Pricing** page (read-only rule table + modal editor)
  and a pricing-rule selector in the **Channels** editor. `GET`/`PUT /admin/pricing`
  apply live via `commit_config` — no restart. The dashboard gains a **Cost**
  section (spend, per-user / per-model cost, subscriptions); filtered views only
  count subscriptions with traffic in scope.

### Changed
- **Terminology**: the control plane now calls each API key a **User** and its
  optional group a **Team** (previously "Team" / "Group"), matching how deployments
  actually use them. Display only — wire field names, API routes, and config keys
  are unchanged.

## [0.7.1] - 2026-06-08

Control plane polish: correct the router detail view for multi-rule routers and add a brand favicon.

### Fixed
- **Control plane — Routers**: the router detail panel collapsed every rule into a
  single global strategy plus a flattened channel list, so a channel reused across
  rules appeared multiple times (e.g. "Gemini, Gemini") and each rule's own strategy
  was hidden. The detail view is now rule-centric — each rule shows its own match
  models, strategy, and channels.

### Added
- The control plane now ships a brand favicon, served at `/cp/favicon.svg`, so the
  dashboard tab no longer falls back to the browser default icon.

## [0.7.0] - 2026-06-08

Bound the usage/metrics SQLite database and stop dashboard queries from blocking request-path logging.

### Added
- **Data retention**: new top-level `retention { days, interval_hours }` config
  (defaults: 90 days / 24h; `days: 0` disables). A background task prunes
  `usage_records` and the `metrics_*` tables and reclaims freed pages so the
  SQLite database stays bounded over time.
- SQLite now opens with `journal_mode=WAL`, `synchronous=NORMAL`, `busy_timeout`,
  and `auto_vacuum=INCREMENTAL`, removing the per-request fsync on the logging
  path. Added timestamp indexes on `metrics_errors`, `metrics_fallbacks`, and
  `metrics_latency`.

### Changed
- Dashboard analytics/records endpoints now paginate and aggregate in SQL instead
  of loading entire time windows into memory, and read through a dedicated
  read-only connection so a slow dashboard query no longer blocks request-path
  logging.

## [0.6.0] - 2026-06-07

Retire the legacy Next.js dashboard; the Control Plane at `/cp` is now the sole web UI.

### Removed
- **Legacy Next.js dashboard** (`/dashboard`): the old web UI under `web/` has been
  retired in favor of the Control Plane at `/cp`. Removed the `web/` frontend source,
  its Playwright tests, the `scripts/dashboard/` smoke scripts, the `frontend-tests`
  CI workflow, and the dashboard build step from the release workflow. The shared
  `/api/dashboard/analytics` and `/api/dashboard/records` endpoints are unchanged —
  the Control Plane consumes them.

### Changed
- The `/dashboard` routes and the `/_next/static/*` asset route are gone; the root
  page (`/`) no longer serves the dashboard `index.html` and now links to `/cp`.
- `install.sh` and the source build instructions use `cd cp && pnpm build` instead of
  the old web build, and point operators at `/cp`.

## [0.5.1] - 2026-06-07

Control-plane observability and management additions on top of the 0.5.0 dashboard.

### Added
- **Client (tool) attribution**: every request is tagged with the calling tool —
  Claude Code, Codex, Gemini CLI, official SDKs, scripts, etc. — classified from
  request headers. New `usage_records.client` / `user_agent` columns, a "Clients"
  breakdown on the dashboard, and a Client column + filter on the Records page.
- **Dashboard rankings**: Top Teams / Models / Channels, with a Requests/Tokens toggle.
- **Inline rate-limit editor** on the Rate Limits and Teams pages, with usage-based
  suggestions derived from each team's busiest-hour traffic.
- **Per-team API key reveal**: `GET /admin/teams/{id}/api_key` returns the full key
  (admin-authenticated); the dashboard's copy action now copies the real key instead
  of the masked form.

### Changed
- Account menu moved from the top bar to the sidebar footer.
- Rate Limits page redesigned with summary stats and sorted, searchable team lists.

## [0.5.0] - 2026-06-06

### Added
- Control-plane admin CRUD for channels, routers, and teams.
- Team-scoped `/v1/models` listing.
- Full dashboard overhaul (analytics, topology, records, rate limits).

## [0.4.4] - 2026-06-04

Patch release that closes the residual placeholder-credential hole from 0.4.3.

### Security

- `apex gateway run` (and the launchd / systemd services that wrap it) now refuses to bind if `global.auth_keys` or any `teams[].api_key` still contains one of the known placeholder strings shipped by `install-release.sh`, `install.sh`, `config.example.json`, or the historical v0.4.2 default config. Previously those strings (`replace-with-admin-key`, `sk-your-secret-key-here`, `sk-team-demo-key`, etc.) were accepted verbatim by the auth middleware, so a user who ignored the install-time warning would have a guessable preset key live on `0.0.0.0:12356`. The gateway now exits 1 with a multi-line message that lists every violation and points at `apex config path`. Hot-reload picks up the same check and refuses to swap in a config that re-introduces a placeholder.
- `apex config validate` runs the same check, so users can catch this before ever starting the service.

### Changed

- `apex config validate` exit code is now 1 when placeholder credentials are present (was 0 if JSON parsed).

### Notes for upgraders

If you installed v0.4.2 and never edited `~/.apex/config.json` (or `/opt/apex/config.json`), your default `auth_keys = ["sk-your-secret-key-here"]` and demo team key `sk-team-demo-key` will now block the service from starting. Edit the file (`apex config path` to find it), replace both with real secrets, then `apex service restart`. Same applies if you ran `install-release.sh` on 0.4.3 and left the `replace-with-admin-key` placeholder in.

## [0.4.3] - 2026-06-04

Patch release that stops `install-release.sh` from shipping a misleading default config.

### Security

- `install-release.sh` no longer copies `config.example.json` verbatim as the runtime `config.json`. The previous default contained a live-looking admin auth key (`sk-your-secret-key-here`) and a live-looking team API key (`sk-team-demo-key`) that the auth middleware would accept as real, so a fresh install — especially the no-sudo macOS `--service` flow added in 0.4.2 — would come up with two preset credentials exposed on `0.0.0.0:12356`.

### Changed

- `install-release.sh` now generates a clean placeholder `config.json` inline (mirroring `install.sh`): `auth_keys: ["replace-with-admin-key"]`, empty `teams` / `channels` / `routers`, absolute `data_dir` / `logging.dir` / `hot_reload.config_path` rooted at the install dir. Auth fails closed until the user sets a real key.
- The install script prints the exact fields that must be edited before starting and points users at `config.example.json` (still bundled) for field-structure reference only.
- `config.example.json` itself now uses obvious placeholders (`REPLACE-WITH-YOUR-ADMIN-KEY`, `REPLACE-WITH-YOUR-TEAM-API-KEY`, `/absolute/path/to/apex/...`) so anyone copying snippets out of it won't end up with live demo secrets.

### Removed

- Dropped the stale `model_map` example (`claude-3-5-sonnet` → `claude-sonnet-4-20250514`) from `config.example.json`; the alias was 13 months old by ship date.

## [0.4.2] - 2026-05-21

Patch release that makes `apex service` actually work on macOS.

### Changed

- Default `--install-dir` is now platform-aware: `/opt/apex` on Linux (unchanged), `~/.apex` on macOS. Override with `--install-dir` or `APEX_INSTALL_DIR`.
- `install-release.sh` `TARGET_DIR` default follows the same rule; the script honors `SUDO_USER` so `sudo` on macOS still resolves to the calling user's home.
- `service install` on macOS now unloads any previously bootstrapped plist after writing a new one, so the next `service start` picks up the new ExecStart / env / paths instead of running the stale in-memory copy.
- `service stop` on macOS is now idempotent — it no longer errors when the service is already unloaded.

### Fixed

- macOS launchd user agent used to start as the calling user but try to write logs into the root-owned `/opt/apex/logs/`, which made the service crash-loop under `KeepAlive`. Defaulting the install dir to the user's home removes the permission mismatch.
- `launchd_service_is_loaded` no longer leaks `launchctl print` output to the terminal during probing.

### Docs

- `README.md`, `README_zh-CN.md`, `docs/current/guides/deployment.md`, and `docs/current/guides/operations.md` now document separate Linux / macOS install paths and stop telling macOS users to `sudo`.

## [0.2.0] - 2026-03-28

Minor release focused on `z.ai` provider support and E2E runtime hygiene.

### Added

- Added `zai` as a first-class provider option in shared config, CLI scaffolding, and generated provider templates
- Added native dual-protocol support for `z.ai`, with OpenAI requests routed to `https://api.z.ai/api/coding/paas/v4` and Anthropic requests routed to `https://api.z.ai/api/anthropic`

### Changed

- Real E2E config generation now fills in provider-specific default `anthropic_base_url` values, including `z.ai`
- E2E smoke assertions now accept non-empty streaming content from real providers instead of requiring arbitrarily long responses

### Fixed

- Test runtime artifacts such as generated config, logs, router outputs, and SQLite data now stay under `.run/e2e/` instead of polluting `tests/`
- `z.ai` Anthropic requests no longer rely on OpenAI-compat bridging and now use the provider's native messages endpoint
- Real smoke and local E2E flows now align with the current `apex gateway start --config ...` CLI contract

## [0.1.2] - 2026-03-26

Patch release focused on installer behavior and explicit runtime configuration.

### Changed

- `install-release.sh` now installs only the Apex binary by default
- `install-release.sh` writes the packaged example config only when `--config-path` is explicitly provided
- `install-release.sh` no longer creates `data/` or `logs/` directories during install
- `apex gateway start` now requires an explicit `--config` or `-c` argument

### Fixed

- Updated local E2E and dashboard smoke scripts to use the explicit `gateway start --config ...` invocation

## [0.1.1] - 2026-03-26

Patch release focused on packaging and compatibility fixes.

### Fixed

- Linux x86_64 release packaging now builds with `x86_64-unknown-linux-musl`
- Prebuilt Linux packages no longer require newer glibc versions from GitHub runner images

### Changed

- Added a maintainer release runbook in `RELEASE.md`
- Upgraded GitHub Actions workflow dependencies to newer runtime-compatible versions

## [0.1.0] - 2026-03-10

Initial release of Apex Gateway.

### Added

#### Core Gateway
- Multi-LLM provider support (OpenAI, Anthropic, Gemini, DeepSeek, Moonshot, Minimax, Ollama)
- OpenAI protocol compatibility (`/v1/chat/completions`, `/v1/completions`, `/v1/models`)
- OpenAI Responses API support (`/v1/responses`)
- Anthropic protocol compatibility (`/v1/messages`, `/v1/messages/{id}`)
- Channel-based upstream configuration
- Router-based request routing with model pattern matching
- Load balancing strategies: round-robin, random, weighted

#### Advanced Routing
- Fallback routing with automatic retry on upstream failures
- Retry logic with configurable backoff (max attempts, delay, retry-on-status)
- Streaming response support for both OpenAI and Anthropic protocols
- Request/response logging with latency tracking

#### Authentication & Authorization
- Global API Key authentication
- Team-based multi-tenancy with isolated API Keys
- Policy enforcement (allowed routers, allowed models)
- Rate limiting per team (RPM - Requests Per Minute, TPM - Tokens Per Minute)

#### Observability
- SQLite database for Usage records persistence
- Usage API (`/api/usage`) with team filtering and date range
- Metrics collection: requests, errors, fallbacks, latency
- Metrics API (`/api/metrics`, `/api/metrics/trends`, `/api/metrics/rankings`)
- Prometheus metrics export (`/metrics`)
- Request latency histogram tracking

#### MCP Server
- MCP Protocol implementation with JSON-RPC 2.0
- SSE (Server-Sent Events) transport (`/mcp/sse`)
- Message endpoint for MCP requests (`/mcp/messages`)
- Session lifecycle management with in-memory storage
- Resource listing with API Key masking for security
- Support for tools/list, prompts/list, resources/list methods

#### Web Dashboard
- Next.js 16 App Router architecture
- Dashboard UI with metrics cards (Total Requests, Total Tokens, Avg Latency, Error Rate)
- Team leaderboard expanded to top 10 teams by token consumption
- Usage trends visualization with Recharts Area charts
- Error trends tracking
- Model usage rankings (Token Usage by Model)
- Channel fallback rankings
- Responsive design with shadcn/ui components
- Static export to `target/web` for serving by backend

#### Developer Experience
- Hot reload configuration watching (file system watcher)
- Graceful shutdown with tokio signal handling
- CLI subcommands (`gateway start`)
- Structured logging with tracing subscriber
- JSON log format option
- Request timeout configuration
- Multi-platform GitHub Release packaging for Linux and macOS
- Prebuilt package installation via `install-release.sh`

#### MCP Resources
- Configuration resource (`config://config.json`) with read-only access
- Resource schema definition with name, description, mimeType, uri

### Changed

#### Architecture
- Refactored server initialization for better modularity
- Moved global config to `Arc<AppState>` pattern for shared state
- Unified middleware chain: Auth → RateLimit → Policy → Metrics → Logger
- Separated MCP server into dedicated module

#### Configuration
- Simplified global auth config to `auth_keys` array
- Moved web assets path to `web_dir` config option
- Configured hot reload as optional feature

### Fixed

- CORS preflight handling for MCP SSE connections
- Stream timeout handling for long-running requests
- Database connection cleanup on shutdown
- Memory leak in MCP session storage (implemented TTL cleanup)

### Removed

- Legacy command handlers (`apex mcp start`) - MCP is now config-based
- Hardcoded API Key prefixes - now configurable per team
- Deprecated metrics collection endpoints

### Technical Details

#### Dependencies Added
- `moka` - In-memory caching for MCP sessions
- `notify` - File system watching for hot reload
- `tokio-stream` - Stream utilities
- `recharts` - Dashboard charts (web)
- `@radix-ui/*` - UI primitives (web)

#### Database Schema
```sql
-- Usage tracking
CREATE TABLE usage_records (...);

-- Metrics collection
CREATE TABLE metrics_requests (...);
CREATE TABLE metrics_errors (...);
CREATE TABLE metrics_fallbacks (...);
CREATE TABLE metrics_latency (...);
```

#### Commit Highlights
- `4ceb3f4` - OpenAI Responses API support
- `eb89066` - OpenAI Responses API implementation
- `250d9f7` - Multi-platform build workflow
- `184d0c4` - Cargo fmt fixes
- `9ed4230` - Simplified global auth config
- Additional commits for MCP server, hot reload, PII masking, team governance

---

## Version History

| Version | Date | Description |
|---------|------|-------------|
| 0.1.0 | 2026-03-10 | Initial release with Core Gateway, MCP Server, Web Dashboard |

---

*For detailed implementation artifacts, see [_bmad-output/implementation/](_bmad-output/implementation/)*
