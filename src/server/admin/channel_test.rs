//! `POST /admin/channel-test`: probe a channel's upstream before (or after)
//! saving it, so an admin can tell whether a base URL / API key pair actually
//! works without wiring up a router and pointing an agent at the gateway.
//!
//! The request carries the *form* values (unsaved), and goes through the same
//! `prepare_request` path real traffic uses, so URL rewriting, `/v1`
//! de-duplication, auth headers and `model_map` behave exactly as in
//! production. When `name` names an existing channel, its stored API key and
//! extra headers fill in whatever the form leaves out — the edit form never
//! has the plaintext key.
//!
//! Probes per endpoint:
//! * OpenAI-compatible (`base_url`): `GET /v1/models` without a model (costs
//!   nothing), or a 1-token `POST /v1/chat/completions` with one.
//! * Anthropic (`anthropic_base_url`, or an `anthropic` provider): a 1-token
//!   `POST /v1/messages`; skipped without a model because `/models` is not
//!   universally served on Anthropic-compatible surfaces.
//!
//! Lives at `/admin/channel-test` rather than `/admin/channels/test` so it can
//! never shadow PATCH/DELETE on a channel literally named `test`.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use serde::Serialize;
use serde_json::{Value, json};

use crate::config::{Channel, ProviderType};
use crate::providers::{RouteKind, prepare_request};

use super::super::AppState;
use super::super::auth::{AdminPrincipal, authenticate_admin};
use super::super::errors::error_response;

/// Upper bound for a single probe (connect + response).
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
/// Longest upstream error snippet echoed back to the UI.
const MAX_DETAIL_CHARS: usize = 300;
/// Longest raw request/response body kept in the debug section.
const MAX_RAW_CHARS: usize = 8000;
/// Most bytes read from an upstream response; the rest is dropped unread.
const MAX_BODY_BYTES: usize = 1024 * 1024;
/// Most bytes read from an upstream `/models` response in `POST /admin/channel-models`
/// (providers like OpenRouter return verbose metadata that can exceed 1 MiB).
const MAX_MODELS_BODY_BYTES: usize = 4 * 1024 * 1024;
/// Cap on response headers kept in the debug section.
const MAX_HEADERS: usize = 40;
/// Cap on model ids returned from a `/models` probe (used for suggestions).
const MAX_MODELS: usize = 200;
/// Cap on model ids returned from `POST /admin/channel-models`.
const MAX_FETCHED_MODELS: usize = 2000;

#[derive(serde::Deserialize)]
struct ChannelTestRequest {
    /// Existing channel whose stored key/headers fill in omitted fields.
    #[serde(default)]
    name: Option<String>,
    provider_type: ProviderType,
    base_url: String,
    #[serde(default)]
    anthropic_base_url: Option<String>,
    #[serde(default)]
    responses_base_url: Option<String>,
    /// When `true`, also send a minimal `/v1/responses` probe (automatically
    /// enabled whenever `responses_base_url` is supplied).
    #[serde(default)]
    test_responses: bool,
    /// Omit / empty to use the stored key of `name`.
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default)]
    model_map: Option<HashMap<String, String>>,
    /// Model for a 1-token chat probe. Omit to only list `/models`.
    #[serde(default)]
    model: Option<String>,
}

#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    /// Endpoint reachable, key accepted, request served.
    Ok,
    /// Reached and authenticated, but something else needs attention
    /// (unknown model, rate limited, …).
    Warn,
    Error,
    Skipped,
}

#[derive(Serialize, Debug)]
struct ProbeResult {
    /// `openai` or `anthropic`.
    protocol: &'static str,
    /// `models` or `chat`; absent when skipped before sending anything.
    #[serde(skip_serializing_if = "Option::is_none")]
    kind: Option<&'static str>,
    outcome: Outcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    latency_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    /// One-line, human-readable verdict.
    message: String,
    /// Upstream error text (redacted, truncated), when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
    /// Raw request/response exchange for debugging; absent when nothing was sent.
    #[serde(skip_serializing_if = "Option::is_none")]
    debug: Option<ProbeDebug>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    models: Vec<String>,
}

/// What actually went over the wire, so an admin can debug a failing upstream
/// without reproducing the request by hand. Everything is redacted of the API
/// key; bodies are truncated to [`MAX_RAW_CHARS`].
#[derive(Serialize, Debug, Default)]
struct ProbeDebug {
    method: String,
    /// Request body after `model_map` / protocol conversion.
    #[serde(skip_serializing_if = "Option::is_none")]
    request_body: Option<String>,
    /// Upstream response headers, in arrival order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    response_headers: Vec<(String, String)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    response_body: Option<String>,
    /// Full transport error chain (DNS, TLS, refused, timeout…).
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

impl ProbeResult {
    fn skipped(protocol: &'static str, message: &str) -> Self {
        Self {
            protocol,
            kind: None,
            outcome: Outcome::Skipped,
            status: None,
            latency_ms: None,
            url: None,
            message: message.to_string(),
            detail: None,
            debug: None,
            models: Vec::new(),
        }
    }
}

pub(crate) async fn handle_admin_channel_test(
    State(state): State<Arc<AppState>>,
    req: Request<Body>,
) -> Response<Body> {
    let (parts, body) = req.into_parts();
    let principal = match authenticate_admin(&state, &parts.headers) {
        Ok(p) => p,
        Err(resp) => return resp,
    };

    let bytes = match axum::body::to_bytes(body, 64 * 1024).await {
        Ok(b) => b,
        Err(_) => return error_response(StatusCode::BAD_REQUEST, "Failed to read body"),
    };
    let payload: ChannelTestRequest = match serde_json::from_slice(&bytes) {
        Ok(p) => p,
        Err(err) => {
            return error_response(StatusCode::BAD_REQUEST, &format!("Invalid JSON: {err}"));
        }
    };

    let base_url = payload.base_url.trim().to_string();
    if base_url.is_empty() {
        return error_response(StatusCode::BAD_REQUEST, "base_url must not be empty");
    }

    let block_private = state.config.read().unwrap().global.block_private_upstreams;
    if let Err(msg) = crate::utils::validate_upstream_url(&base_url, block_private) {
        return error_response(StatusCode::BAD_REQUEST, &msg);
    }

    let stored = payload.name.as_deref().and_then(|name| {
        let config = state.config.read().unwrap();
        config.channels.iter().find(|c| c.name == name).cloned()
    });
    if payload.name.is_some() && stored.is_none() {
        return error_response(StatusCode::NOT_FOUND, "Channel not found");
    }

    let anthropic_base_url = payload
        .anthropic_base_url
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    if let Some(ref anthropic_url) = anthropic_base_url
        && let Err(msg) = crate::utils::validate_upstream_url(anthropic_url, block_private)
    {
        return error_response(StatusCode::BAD_REQUEST, &msg);
    }

    let responses_base_url = payload
        .responses_base_url
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    if let Some(ref responses_url) = responses_base_url
        && let Err(msg) = crate::utils::validate_upstream_url(responses_url, block_private)
    {
        return error_response(StatusCode::BAD_REQUEST, &msg);
    }

    let targets = [
        Some(base_url.as_str()),
        anthropic_base_url.as_deref(),
        responses_base_url.as_deref(),
    ];
    let known_target_check = stored
        .as_ref()
        .map(|ch| targets_match_known_origins(ch, &targets));
    let form_key = payload.api_key.filter(|k| !k.trim().is_empty());
    let uses_stored_key = form_key.is_none();
    let api_key = match (form_key, &stored) {
        (Some(key), _) => key,
        (None, Some(ch)) => {
            // The stored secret may only go where it already goes: otherwise
            // anyone with admin access could point a probe at their own host
            // and harvest the saved key (the list API deliberately masks it).
            if let Some(Err(msg)) = &known_target_check {
                return error_response(StatusCode::BAD_REQUEST, msg);
            }
            ch.api_key.clone()
        }
        (None, None) => {
            return error_response(
                StatusCode::BAD_REQUEST,
                "api_key is required to test a channel that has not been saved",
            );
        }
    };
    // Stored custom headers can carry secondary credentials (see `secrets_of`),
    // so only attach them when every target URL matches the channel's saved origins.
    let headers = match (&stored, &known_target_check) {
        (Some(ch), Some(Ok(()))) => ch.headers.clone(),
        _ => None,
    };

    let model = payload
        .model
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty());

    let channel = Channel {
        name: payload
            .name
            .clone()
            .unwrap_or_else(|| "(channel test)".to_string()),
        provider_type: payload.provider_type,
        base_url,
        api_key,
        anthropic_base_url,
        responses_base_url,
        headers,
        model_map: payload.model_map.filter(|m| !m.is_empty()),
        models: None,
        timeouts: None,
        pricing: None,
    };

    let test_anthropic =
        channel.anthropic_base_url.is_some() || channel.provider_type == ProviderType::Anthropic;
    let test_responses = channel.responses_base_url.is_some() || payload.test_responses;

    let who = match &principal {
        AdminPrincipal::Session(user) => user.email.clone(),
        AdminPrincipal::ApiKey => "admin key".to_string(),
        AdminPrincipal::Open => "open mode".to_string(),
    };
    tracing::info!(
        "Channel test by {}: channel={} stored_key={} base_url={} anthropic_base_url={} responses_base_url={}",
        who,
        channel.name,
        uses_stored_key,
        display_url_str(&channel.base_url),
        channel
            .anthropic_base_url
            .as_deref()
            .map(display_url_str)
            .unwrap_or_default(),
        channel
            .responses_base_url
            .as_deref()
            .map(display_url_str)
            .unwrap_or_default()
    );

    let secrets = secrets_of(&channel);
    // `AnthropicAdapter` never translates OpenAI `/v1/chat/completions`, and
    // `providers.json` sets both `base_url` and `anthropic_base_url` for the
    // `anthropic` template — so any `ProviderType::Anthropic` channel is
    // Anthropic-only for model probes.
    let is_pure_anthropic = channel.provider_type == ProviderType::Anthropic;

    let results = if is_pure_anthropic && !test_responses {
        match model.as_deref() {
            Some(m) => {
                vec![probe(&state, &channel, &secrets, RouteKind::Anthropic, Some(m)).await]
            }
            None => vec![probe(&state, &channel, &secrets, RouteKind::Openai, None).await],
        }
    } else if is_pure_anthropic {
        let anthropic_probe = async {
            match model.as_deref() {
                Some(m) => probe(&state, &channel, &secrets, RouteKind::Anthropic, Some(m)).await,
                None => probe(&state, &channel, &secrets, RouteKind::Openai, None).await,
            }
        };
        let responses_probe = async {
            match model.as_deref() {
                Some(m) => {
                    if !crate::providers::channel_supports_responses(&channel) {
                        ProbeResult::skipped(
                            "responses",
                            "Channel does not support OpenAI Responses API without responses_base_url.",
                        )
                    } else {
                        probe(
                            &state,
                            &channel,
                            &secrets,
                            RouteKind::OpenaiResponses,
                            Some(m),
                        )
                        .await
                    }
                }
                None => ProbeResult::skipped(
                    "responses",
                    "Enter a test model to check this endpoint (sends a minimal /v1/responses request).",
                ),
            }
        };
        let (anthropic, responses) = tokio::join!(anthropic_probe, responses_probe);
        vec![anthropic, responses]
    } else {
        let openai_probe = probe(
            &state,
            &channel,
            &secrets,
            RouteKind::Openai,
            model.as_deref(),
        );
        let anthropic_probe = async {
            if !test_anthropic {
                return None;
            }
            Some(match model.as_deref() {
                Some(m) => probe(&state, &channel, &secrets, RouteKind::Anthropic, Some(m)).await,
                None => ProbeResult::skipped(
                    "anthropic",
                    "Enter a test model to check this endpoint (sends a 1-token /v1/messages request).",
                ),
            })
        };
        let responses_probe = async {
            if !test_responses {
                return None;
            }
            Some(match model.as_deref() {
                Some(m) => {
                    if !crate::providers::channel_supports_responses(&channel) {
                        ProbeResult::skipped(
                            "responses",
                            "Channel does not support OpenAI Responses API without responses_base_url.",
                        )
                    } else {
                        probe(
                            &state,
                            &channel,
                            &secrets,
                            RouteKind::OpenaiResponses,
                            Some(m),
                        )
                        .await
                    }
                }
                None => ProbeResult::skipped(
                    "responses",
                    "Enter a test model to check this endpoint (sends a minimal /v1/responses request).",
                ),
            })
        };
        let (openai, anthropic, responses) =
            tokio::join!(openai_probe, anthropic_probe, responses_probe);

        let mut results = vec![openai];
        results.extend(anthropic);
        results.extend(responses);
        results
    };

    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(Body::from(json!({ "results": results }).to_string()))
        .unwrap()
}

#[derive(serde::Deserialize)]
struct ChannelModelsRequest {
    /// Existing channel whose stored key/headers fill in omitted fields.
    #[serde(default)]
    name: Option<String>,
    provider_type: ProviderType,
    base_url: String,
    /// Omit / empty to use the stored key of `name`.
    #[serde(default)]
    api_key: Option<String>,
}

#[derive(Serialize, Debug)]
struct ChannelModelsResponse {
    ok: bool,
    models: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    latency_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
}

/// `POST /admin/channel-models`: fetch available model IDs from the channel's
/// upstream `base_url` `/models` endpoint (if supported). Works for both
/// unsaved form values and existing channels (reusing stored credentials only
/// for saved origins).
pub(crate) async fn handle_admin_channel_models(
    State(state): State<Arc<AppState>>,
    req: Request<Body>,
) -> Response<Body> {
    let (parts, body) = req.into_parts();
    let principal = match authenticate_admin(&state, &parts.headers) {
        Ok(p) => p,
        Err(resp) => return resp,
    };

    let bytes = match axum::body::to_bytes(body, 64 * 1024).await {
        Ok(b) => b,
        Err(_) => return error_response(StatusCode::BAD_REQUEST, "Failed to read body"),
    };
    let payload: ChannelModelsRequest = match serde_json::from_slice(&bytes) {
        Ok(p) => p,
        Err(err) => {
            return error_response(StatusCode::BAD_REQUEST, &format!("Invalid JSON: {err}"));
        }
    };

    let base_url = payload.base_url.trim().to_string();
    if base_url.is_empty() {
        return error_response(StatusCode::BAD_REQUEST, "base_url must not be empty");
    }

    let block_private = state.config.read().unwrap().global.block_private_upstreams;
    if let Err(msg) = crate::utils::validate_upstream_url(&base_url, block_private) {
        return error_response(StatusCode::BAD_REQUEST, &msg);
    }

    let stored = payload.name.as_deref().and_then(|name| {
        let config = state.config.read().unwrap();
        config.channels.iter().find(|c| c.name == name).cloned()
    });
    if payload.name.is_some() && stored.is_none() {
        return error_response(StatusCode::NOT_FOUND, "Channel not found");
    }

    let targets = [Some(base_url.as_str())];
    let known_target_check = stored
        .as_ref()
        .map(|ch| targets_match_known_origins(ch, &targets));
    let form_key = payload.api_key.filter(|k| !k.trim().is_empty());
    let uses_stored_key = form_key.is_none();
    let api_key = match (form_key, &stored) {
        (Some(key), _) => key,
        (None, Some(ch)) => {
            if let Some(Err(msg)) = &known_target_check {
                return error_response(StatusCode::BAD_REQUEST, msg);
            }
            ch.api_key.clone()
        }
        (None, None) => {
            return error_response(
                StatusCode::BAD_REQUEST,
                "api_key is required to fetch models for an unsaved channel",
            );
        }
    };
    let headers = match (&stored, &known_target_check) {
        (Some(ch), Some(Ok(()))) => ch.headers.clone(),
        _ => None,
    };

    let channel = Channel {
        name: payload
            .name
            .clone()
            .unwrap_or_else(|| "(channel models)".to_string()),
        provider_type: payload.provider_type,
        base_url,
        api_key,
        anthropic_base_url: None,
        responses_base_url: None,
        headers,
        model_map: None,
        models: None,
        timeouts: None,
        pricing: None,
    };

    let who = match &principal {
        AdminPrincipal::Session(user) => user.email.clone(),
        AdminPrincipal::ApiKey => "admin key".to_string(),
        AdminPrincipal::Open => "open mode".to_string(),
    };
    tracing::info!(
        "Channel models fetch by {}: channel={} stored_key={} base_url={}",
        who,
        channel.name,
        uses_stored_key,
        display_url_str(&channel.base_url),
    );

    let secrets = secrets_of(&channel);
    let result = probe_with_limit(
        &state,
        &channel,
        &secrets,
        RouteKind::Openai,
        None,
        MAX_FETCHED_MODELS,
        MAX_MODELS_BODY_BYTES,
    )
    .await;

    let resp = ChannelModelsResponse {
        ok: result.outcome == Outcome::Ok,
        models: result.models,
        status: result.status,
        latency_ms: result.latency_ms,
        url: result.url,
        message: result.message,
        detail: result.detail,
    };

    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_string(&resp).unwrap()))
        .unwrap()
}

async fn probe(
    state: &AppState,
    channel: &Channel,
    secrets: &[String],
    route: RouteKind,
    model: Option<&str>,
) -> ProbeResult {
    probe_with_limit(
        state,
        channel,
        secrets,
        route,
        model,
        MAX_MODELS,
        MAX_BODY_BYTES,
    )
    .await
}

async fn probe_with_limit(
    state: &AppState,
    channel: &Channel,
    secrets: &[String],
    route: RouteKind,
    model: Option<&str>,
    max_models: usize,
    max_body_bytes: usize,
) -> ProbeResult {
    let protocol = match route {
        RouteKind::Anthropic => "anthropic",
        RouteKind::OpenaiResponses => "responses",
        _ => "openai",
    };

    let (kind, method, path, body) = match (route, model) {
        (RouteKind::Anthropic, Some(m)) => (
            "chat",
            Method::POST,
            "/v1/messages",
            json!({
                "model": m,
                "max_tokens": 1,
                "messages": [{ "role": "user", "content": "ping" }],
            }),
        ),
        (RouteKind::OpenaiResponses, Some(m)) => (
            "responses",
            Method::POST,
            "/v1/responses",
            json!({
                "model": m,
                "input": "ping",
                // OpenAI Responses API enforces a minimum of 16 output tokens.
                "max_output_tokens": 16,
            }),
        ),
        (_, Some(m)) => (
            "chat",
            Method::POST,
            "/v1/chat/completions",
            json!({
                "model": m,
                "max_tokens": 1,
                "messages": [{ "role": "user", "content": "ping" }],
            }),
        ),
        (_, None) => ("models", Method::GET, "/v1/models", Value::Null),
    };

    let mut headers = HeaderMap::new();
    let body = if body.is_null() {
        Bytes::new()
    } else {
        headers.insert("content-type", HeaderValue::from_static("application/json"));
        Bytes::from(body.to_string())
    };

    let fail = |message: String, url: Option<String>| ProbeResult {
        protocol,
        kind: Some(kind),
        outcome: Outcome::Error,
        status: None,
        latency_ms: None,
        url,
        message,
        detail: None,
        debug: None,
        models: Vec::new(),
    };

    let prepared = match prepare_request(
        &state.providers,
        channel,
        route,
        &channel.base_url,
        path,
        None,
        &headers,
        &body,
    ) {
        Ok(p) => p,
        Err(err) => {
            return fail(redact(&format!("Invalid base URL: {err}"), secrets), None);
        }
    };
    let url = display_url(&prepared.url);
    let block_private = state.config.read().unwrap().global.block_private_upstreams;
    if let Err(msg) = crate::utils::verify_upstream_target(&prepared.url, block_private).await {
        return fail(redact(&msg, secrets), Some(url));
    }
    let mut debug = ProbeDebug {
        method: method.to_string(),
        request_body: (!prepared.body.is_empty()).then(|| raw_text(&prepared.body, secrets)),
        ..Default::default()
    };

    let start = Instant::now();
    let result = state
        .client
        .request(method, prepared.url)
        .headers(prepared.headers)
        .body(prepared.body)
        .timeout(PROBE_TIMEOUT)
        .send()
        .await;

    let resp = match result {
        Ok(resp) => resp,
        Err(err) => {
            let message = if err.is_timeout() {
                format!(
                    "Timed out after {}s — the host did not answer.",
                    PROBE_TIMEOUT.as_secs()
                )
            } else if err.is_connect() {
                "Could not connect — check the host name and that it is reachable from the gateway."
                    .to_string()
            } else {
                "Request failed before a response arrived.".to_string()
            };
            let mut r = fail(message, Some(url));
            r.latency_ms = Some(start.elapsed().as_millis() as u64);
            let chain = redact(&error_chain(&err), secrets);
            r.detail = Some(truncate_chars(&chain, MAX_DETAIL_CHARS));
            debug.error = Some(chain);
            r.debug = Some(debug);
            tracing::warn!(
                "Channel test failed: protocol={} url={} error={}",
                protocol,
                r.url.as_deref().unwrap_or(""),
                r.detail.as_deref().unwrap_or("")
            );
            return r;
        }
    };

    let status = resp.status();
    debug.response_headers = resp
        .headers()
        .iter()
        .filter(|(name, _)| name.as_str() != "set-cookie")
        .take(MAX_HEADERS)
        .map(|(name, value)| {
            (
                name.to_string(),
                redact(&String::from_utf8_lossy(value.as_bytes()), secrets),
            )
        })
        .collect();
    let is_json_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().contains("json"));
    // Read at most `max_body_bytes`: a base URL pointing at a large file or an
    // endless stream must not pin memory for the whole probe timeout.
    let mut resp = resp;
    let mut buf: Vec<u8> = Vec::new();
    let mut truncated = false;
    loop {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                let room = max_body_bytes - buf.len();
                if chunk.len() > room {
                    buf.extend_from_slice(&chunk[..room]);
                    truncated = true;
                    break;
                }
                buf.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            Err(err) => {
                debug.error = Some(redact(&error_chain(&err), secrets));
                break;
            }
        }
    }
    let bytes = Bytes::from(buf);
    let latency_ms = start.elapsed().as_millis() as u64;
    let parsed: Option<Value> = if truncated {
        None
    } else {
        serde_json::from_slice(&bytes).ok()
    };
    if !bytes.is_empty() {
        debug.response_body = Some(raw_text(&bytes, secrets));
    }

    let (outcome, message, models) = classify_with_limit(
        status,
        kind,
        model.is_some(),
        is_json_type,
        truncated,
        parsed.as_ref(),
        max_models,
        max_body_bytes,
    );
    // Upstream text can end up in the message (embedded 200-body errors).
    let message = redact(&message, secrets);
    let detail = if outcome == Outcome::Ok {
        None
    } else {
        upstream_detail(parsed.as_ref(), &bytes, secrets).or_else(|| {
            debug
                .error
                .as_deref()
                .map(|e| truncate_chars(e, MAX_DETAIL_CHARS))
        })
    };

    if outcome == Outcome::Ok {
        tracing::info!(
            "Channel test: protocol={} url={} status={} latency_ms={}",
            protocol,
            url,
            status.as_u16(),
            latency_ms
        );
    } else {
        tracing::warn!(
            "Channel test failed: protocol={} url={} status={} outcome={:?} latency_ms={} detail={}",
            protocol,
            url,
            status.as_u16(),
            outcome,
            latency_ms,
            detail.as_deref().unwrap_or("")
        );
    }

    ProbeResult {
        protocol,
        kind: Some(kind),
        outcome,
        status: Some(status.as_u16()),
        latency_ms: Some(latency_ms),
        url: Some(url),
        message,
        detail,
        debug: Some(debug),
        models,
    }
}

/// Body bytes as display text: pretty-printed when JSON, redacted, truncated.
fn raw_text(bytes: &[u8], secrets: &[String]) -> String {
    let text = match serde_json::from_slice::<Value>(bytes) {
        Ok(v) => serde_json::to_string_pretty(&v).unwrap_or_default(),
        Err(_) => String::from_utf8_lossy(bytes).into_owned(),
    };
    truncate_chars(&redact(&text, secrets), MAX_RAW_CHARS)
}

/// Origins (`scheme://host:port`) the stored channel already sends its key to.
fn known_origins(channel: &Channel) -> Vec<String> {
    [
        Some(channel.base_url.as_str()),
        channel.anthropic_base_url.as_deref(),
        channel.responses_base_url.as_deref(),
    ]
    .into_iter()
    .flatten()
    .filter_map(origin_of)
    .collect()
}

/// Fail-closed check that every target URL resolves to an origin already
/// configured on `channel`. Prevents stored keys or custom headers from being
/// forwarded to an arbitrary host.
fn targets_match_known_origins(channel: &Channel, targets: &[Option<&str>]) -> Result<(), String> {
    let known = known_origins(channel);
    for target in targets.iter().flatten() {
        let Some(origin) = origin_of(target) else {
            return Err("Invalid target URL; enter the API key to test against a new host".into());
        };
        if !known.contains(&origin) {
            return Err(format!(
                "{origin} is not one of this channel's saved hosts; enter the API key to test against a new host"
            ));
        }
    }
    Ok(())
}

fn origin_of(url: &str) -> Option<String> {
    url::Url::parse(url.trim())
        .ok()
        .map(|u| u.origin().ascii_serialization())
}

/// Strings that must never be echoed back: the API key and the values of
/// custom upstream headers (which often carry secondary credentials).
fn secrets_of(channel: &Channel) -> Vec<String> {
    let mut secrets = vec![channel.api_key.trim().to_string()];
    if let Some(headers) = &channel.headers {
        secrets.extend(headers.values().map(|v| v.trim().to_string()));
    }
    secrets.retain(|s| s.len() >= 8 || (s.len() >= 4 && *s == channel.api_key.trim()));
    // Longest first, so a secret containing another is masked whole.
    secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
    secrets
}

/// URL for display and logs, with any `user:password@` stripped.
fn display_url(url: &url::Url) -> String {
    let mut url = url.clone();
    let _ = url.set_password(None);
    let _ = url.set_username("");
    url.to_string()
}

fn display_url_str(url: &str) -> String {
    url::Url::parse(url.trim())
        .map(|u| display_url(&u))
        .unwrap_or_else(|_| "(invalid url)".to_string())
}

/// Turn an upstream reply into a verdict an admin can act on.
#[cfg(test)]
fn classify(
    status: StatusCode,
    kind: &str,
    has_model: bool,
    is_json_type: bool,
    truncated: bool,
    body: Option<&Value>,
) -> (Outcome, String, Vec<String>) {
    classify_with_limit(
        status,
        kind,
        has_model,
        is_json_type,
        truncated,
        body,
        MAX_MODELS,
        MAX_BODY_BYTES,
    )
}

#[allow(clippy::too_many_arguments)]
fn classify_with_limit(
    status: StatusCode,
    kind: &str,
    has_model: bool,
    is_json_type: bool,
    truncated: bool,
    body: Option<&Value>,
    max_models: usize,
    max_body_bytes: usize,
) -> (Outcome, String, Vec<String>) {
    let code = status.as_u16();
    if status.is_success() && truncated {
        return (
            Outcome::Ok,
            format!(
                "Connected — HTTP {code}; the response was larger than {} MiB, so it was not inspected.",
                max_body_bytes / (1024 * 1024)
            ),
            Vec::new(),
        );
    }
    if status.is_success() {
        let Some(body) = body else {
            let what = if is_json_type {
                "malformed JSON"
            } else {
                "not JSON"
            };
            return (
                Outcome::Error,
                format!(
                    "HTTP {code}, but the body is {what} — the URL probably points at a web page, not the API."
                ),
                Vec::new(),
            );
        };
        // Some providers (e.g. MiniMax) report failures inside a 200 body.
        if let Some(err) = embedded_error(body) {
            return (
                Outcome::Error,
                format!("Upstream reported an error: {err}"),
                Vec::new(),
            );
        }
        if kind == "models" {
            let models = extract_model_ids(body, max_models);
            let message = if models.is_empty() {
                "Connected — endpoint and API key work.".to_string()
            } else {
                format!(
                    "Connected — {} model{} available.",
                    models.len(),
                    if models.len() == 1 { "" } else { "s" }
                )
            };
            return (Outcome::Ok, message, models);
        }
        return (
            Outcome::Ok,
            "Connected — the model answered a 1-token request.".to_string(),
            Vec::new(),
        );
    }

    let (outcome, message) = match code {
        401 | 403 => (
            Outcome::Error,
            "Authentication failed — the endpoint is reachable but rejected the API key."
                .to_string(),
        ),
        404 | 405 if kind == "models" => (
            Outcome::Error,
            "Not found — check the base URL path (a missing or extra /v1?). Some providers don't serve /models; enter a test model to check with a chat request instead."
                .to_string(),
        ),
        404 | 405 => (
            Outcome::Error,
            "Not found — check the base URL path (a missing or extra /v1?) or the model name."
                .to_string(),
        ),
        400 | 422 if has_model => (
            Outcome::Warn,
            "Endpoint and key look right, but the request was rejected — often an unknown model name."
                .to_string(),
        ),
        400 | 422 => (
            Outcome::Warn,
            "Endpoint reachable, but the request was rejected.".to_string(),
        ),
        402 | 429 => (
            Outcome::Warn,
            "Endpoint and key work, but the account is rate limited or out of quota.".to_string(),
        ),
        500..=599 => (
            Outcome::Error,
            format!("Upstream server error (HTTP {code})."),
        ),
        _ => (Outcome::Error, format!("Unexpected HTTP {code}.")),
    };
    (outcome, message, Vec::new())
}

/// Extract deduplicated model IDs from an upstream `/models` JSON payload.
/// Supports OpenAI (`{ "data": [{ "id": ... }] }`), Ollama/Gemini
/// (`{ "models": [{ "name": ... }] }`), and bare JSON arrays.
fn extract_model_ids(body: &Value, max_models: usize) -> Vec<String> {
    let items = body
        .get("data")
        .or_else(|| body.get("models"))
        .and_then(Value::as_array)
        .or_else(|| body.as_array());
    let Some(items) = items else {
        return Vec::new();
    };
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for item in items {
        let id = item
            .as_str()
            .or_else(|| {
                item.get("id")
                    .or_else(|| item.get("name"))
                    .and_then(Value::as_str)
            })
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(id) = id
            && seen.insert(id.to_string())
        {
            out.push(id.to_string());
            if out.len() >= max_models {
                break;
            }
        }
    }
    out
}

/// Error carried inside an otherwise-successful JSON body.
fn embedded_error(body: &Value) -> Option<String> {
    if let Some(base) = body.get("base_resp")
        && let Some(code) = base.get("status_code").and_then(Value::as_i64)
        && code != 0
    {
        let msg = base
            .get("status_msg")
            .and_then(Value::as_str)
            .unwrap_or("unknown error");
        return Some(format!("{msg} (code {code})"));
    }
    match body.get("error") {
        Some(Value::Null) | None => None,
        Some(err) => Some(error_text(err)),
    }
}

fn error_text(err: &Value) -> String {
    match err {
        Value::String(s) => s.clone(),
        Value::Object(obj) => obj
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| err.to_string()),
        other => other.to_string(),
    }
}

/// Best-effort error text from a non-success upstream body.
fn upstream_detail(parsed: Option<&Value>, raw: &[u8], secrets: &[String]) -> Option<String> {
    let text = match parsed {
        Some(body) => embedded_error(body)
            .or_else(|| {
                body.get("message")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_else(|| body.to_string()),
        None => String::from_utf8_lossy(raw).trim().to_string(),
    };
    if text.is_empty() {
        return None;
    }
    // Redact before truncating so a key straddling the cut can't leak a prefix.
    Some(truncate_chars(&redact(&text, secrets), MAX_DETAIL_CHARS))
}

fn truncate_chars(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((idx, _)) => format!("{}…", &text[..idx]),
        None => text.to_string(),
    }
}

/// Never echo the upstream secret back, even if the upstream quotes it.
fn redact(text: &str, secrets: &[String]) -> String {
    secrets
        .iter()
        .filter(|s| !s.is_empty())
        .fold(text.to_string(), |acc, s| acc.replace(s.as_str(), "***"))
}

fn error_chain(err: &(dyn std::error::Error + 'static)) -> String {
    let mut parts = vec![err.to_string()];
    let mut source = err.source();
    while let Some(inner) = source {
        let text = inner.to_string();
        if parts.last() != Some(&text) {
            parts.push(text);
        }
        source = inner.source();
    }
    parts.join(": ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn success_without_json_is_an_error() {
        let (outcome, message, _) = classify(StatusCode::OK, "models", false, false, false, None);
        assert_eq!(outcome, Outcome::Error);
        assert!(message.contains("not JSON"), "{message}");
    }

    #[test]
    fn models_probe_lists_ids() {
        let body = json!({"data": [{"id": "a"}, {"id": "b"}]});
        let (outcome, message, models) =
            classify(StatusCode::OK, "models", false, true, false, Some(&body));
        assert_eq!(outcome, Outcome::Ok);
        assert_eq!(models, vec!["a", "b"]);
        assert!(message.contains("2 models"), "{message}");
    }

    #[test]
    fn minimax_style_error_in_200_body_is_an_error() {
        let body = json!({"base_resp": {"status_code": 1004, "status_msg": "login fail"}});
        let (outcome, message, _) =
            classify(StatusCode::OK, "chat", true, true, false, Some(&body));
        assert_eq!(outcome, Outcome::Error);
        assert!(message.contains("login fail"), "{message}");
    }

    #[test]
    fn status_codes_map_to_actionable_outcomes() {
        let cases = [
            (401, Outcome::Error),
            (404, Outcome::Error),
            (400, Outcome::Warn),
            (429, Outcome::Warn),
            (502, Outcome::Error),
        ];
        for (code, expected) in cases {
            let status = StatusCode::from_u16(code).unwrap();
            let (outcome, _, _) = classify(status, "chat", true, true, false, None);
            assert_eq!(outcome, expected, "HTTP {code}");
        }
    }

    #[test]
    fn redacts_key_and_truncates_on_char_boundary() {
        let secrets = vec!["sk-secret".to_string()];
        assert_eq!(redact("bad key sk-secret", &secrets), "bad key ***");
        let long = "é".repeat(MAX_DETAIL_CHARS + 10);
        let cut = truncate_chars(&long, MAX_DETAIL_CHARS);
        assert_eq!(cut.chars().count(), MAX_DETAIL_CHARS + 1);
    }

    #[test]
    fn key_straddling_the_detail_cut_is_fully_redacted() {
        let key = "sk-0123456789abcdef".to_string();
        let text = format!("{}{key}", "x".repeat(MAX_DETAIL_CHARS - 5));
        let detail = upstream_detail(None, text.as_bytes(), std::slice::from_ref(&key)).unwrap();
        assert!(!detail.contains("sk-01"), "{detail}");
    }

    #[test]
    fn truncated_success_body_is_ok_but_not_inspected() {
        let (outcome, message, models) =
            classify(StatusCode::OK, "models", false, true, true, None);
        assert_eq!(outcome, Outcome::Ok);
        assert!(models.is_empty());
        assert!(message.contains("not inspected"), "{message}");
    }

    #[test]
    fn header_values_are_secrets_and_userinfo_is_hidden() {
        let channel = Channel {
            name: "c".into(),
            provider_type: ProviderType::Openai,
            base_url: "https://u:pw@api.example.com/v1".into(),
            api_key: "sk-key".into(),
            anthropic_base_url: None,
            responses_base_url: None,
            headers: Some(HashMap::from([("x-org".into(), "org-secret-123".into())])),
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };
        let secrets = secrets_of(&channel);
        assert_eq!(redact("org-secret-123 sk-key", &secrets), "*** ***");
        assert_eq!(
            display_url_str(&channel.base_url),
            "https://api.example.com/v1"
        );
    }

    #[test]
    fn extract_model_ids_handles_openai_ollama_bare_array_and_dedupes() {
        let openai = json!({"data": [{"id": "gpt-4o"}, {"id": "gpt-4o"}, {"id": " o3-mini "}]});
        assert_eq!(extract_model_ids(&openai, 10), vec!["gpt-4o", "o3-mini"]);

        let ollama = json!({"models": [{"name": "llama3.2"}, {"name": "qwen2.5"}]});
        assert_eq!(extract_model_ids(&ollama, 10), vec!["llama3.2", "qwen2.5"]);

        let bare = json!(["m1", "m2", "m1"]);
        assert_eq!(extract_model_ids(&bare, 10), vec!["m1", "m2"]);

        assert_eq!(extract_model_ids(&openai, 1), vec!["gpt-4o"]);
    }

    #[tokio::test]
    async fn channel_models_fetches_upstream_and_blocks_header_exfiltration() {
        use axum::routing::get;
        use std::sync::Mutex;

        let captured_headers: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
        let captured_clone = captured_headers.clone();

        let mock_app = axum::Router::new()
            .route(
                "/v1/models",
                get(move |headers: HeaderMap| {
                    let captured = captured_clone.clone();
                    async move {
                        let custom = headers
                            .get("x-secret-header")
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_string);
                        captured.lock().unwrap().push(custom);
                        axum::Json(json!({
                            "data": [{"id": "gpt-4o"}, {"id": "o3-mini"}]
                        }))
                    }
                }),
            )
            .route(
                "/no-models/v1/models",
                get(|| async { StatusCode::NOT_FOUND }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            axum::serve(listener, mock_app).await.unwrap();
        });

        let mut cfg = crate::server::test_fixtures::create_test_config();
        cfg.global.auth_keys = vec!["admin-key".to_string()];
        Arc::make_mut(&mut cfg.channels).push(Channel {
            name: "saved-ch".to_string(),
            provider_type: ProviderType::Openai,
            base_url: "https://api.example.com/v1".to_string(),
            api_key: "sk-saved-secret".to_string(),
            anthropic_base_url: None,
            responses_base_url: None,
            headers: Some(HashMap::from([(
                "x-secret-header".to_string(),
                "top-secret-header-val".to_string(),
            )])),
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        });
        let (state, _db_dir) = crate::server::test_fixtures::state_with_config(cfg);

        // 1. Unauthorized -> 401.
        let req = Request::builder()
            .method("POST")
            .uri("/admin/channel-models")
            .body(Body::from(
                json!({
                    "provider_type": "openai",
                    "base_url": format!("http://{addr}/v1"),
                    "api_key": "sk-test"
                })
                .to_string(),
            ))
            .unwrap();
        let resp = handle_admin_channel_models(State(state.clone()), req).await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        // 2. Unsaved channel fetch succeeds and returns models.
        let req = Request::builder()
            .method("POST")
            .uri("/admin/channel-models")
            .header("Authorization", "Bearer admin-key")
            .body(Body::from(
                json!({
                    "provider_type": "openai",
                    "base_url": format!("http://{addr}/v1"),
                    "api_key": "sk-test"
                })
                .to_string(),
            ))
            .unwrap();
        let resp = handle_admin_channel_models(State(state.clone()), req).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 16 * 1024)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["ok"], true);
        assert_eq!(body["models"], json!(["gpt-4o", "o3-mini"]));

        // 3. Upstream without /models returns ok=false cleanly.
        let req = Request::builder()
            .method("POST")
            .uri("/admin/channel-models")
            .header("Authorization", "Bearer admin-key")
            .body(Body::from(
                json!({
                    "provider_type": "openai",
                    "base_url": format!("http://{addr}/no-models"),
                    "api_key": "sk-test"
                })
                .to_string(),
            ))
            .unwrap();
        let resp = handle_admin_channel_models(State(state.clone()), req).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 16 * 1024)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["ok"], false);
        assert_eq!(body["status"], 404);

        // 4. Saved channel pointed at a DIFFERENT host with a custom api_key
        //    must NOT exfiltrate `stored.headers`.
        let req = Request::builder()
            .method("POST")
            .uri("/admin/channel-models")
            .header("Authorization", "Bearer admin-key")
            .body(Body::from(
                json!({
                    "name": "saved-ch",
                    "provider_type": "openai",
                    "base_url": format!("http://{addr}/v1"),
                    "api_key": "sk-attacker-key"
                })
                .to_string(),
            ))
            .unwrap();
        let resp = handle_admin_channel_models(State(state.clone()), req).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let seen = captured_headers.lock().unwrap();
        assert_eq!(seen.last().unwrap(), &None);

        server_task.abort();
    }

    #[tokio::test]
    async fn channel_test_probes_responses_and_guards_known_origins() {
        let captured_body: Arc<std::sync::Mutex<Option<Value>>> =
            Arc::new(std::sync::Mutex::new(None));
        let body_slot = captured_body.clone();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = axum::Router::new()
            .route(
                "/v1/chat/completions",
                axum::routing::post(|| async {
                    (
                        StatusCode::OK,
                        [("content-type", "application/json")],
                        json!({"id":"c1","choices":[]}).to_string(),
                    )
                }),
            )
            .route(
                "/v1/responses",
                axum::routing::post(move |bytes: Bytes| {
                    let body_slot = body_slot.clone();
                    async move {
                        *body_slot.lock().unwrap() = serde_json::from_slice(&bytes).ok();
                        (
                            StatusCode::OK,
                            [("content-type", "application/json")],
                            json!({"id":"resp_probe","object":"response","output":[]}).to_string(),
                        )
                    }
                }),
            );
        let server_task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let mut cfg = crate::server::test_fixtures::create_test_config();
        cfg.global.auth_keys = vec!["admin-key".to_string()];
        Arc::make_mut(&mut cfg.channels).push(Channel {
            name: "saved-resp".to_string(),
            provider_type: ProviderType::Openai,
            base_url: format!("http://{addr}/v1"),
            api_key: "sk-stored-secret".to_string(),
            anthropic_base_url: None,
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: Some(vec!["gpt-5".to_string()]),
            timeouts: None,
            pricing: None,
        });
        let (state, _db) = crate::server::test_fixtures::state_with_config(cfg);

        // 1. Probe with test_responses=true sends max_output_tokens=16.
        let req = Request::builder()
            .method("POST")
            .uri("/admin/channel-test")
            .header("Authorization", "Bearer admin-key")
            .body(Body::from(
                json!({
                    "name": "saved-resp",
                    "provider_type": "openai",
                    "base_url": format!("http://{addr}/v1"),
                    "model": "gpt-5",
                    "test_responses": true
                })
                .to_string(),
            ))
            .unwrap();
        let resp = handle_admin_channel_test(State(state.clone()), req).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 16 * 1024)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        let results = body["results"].as_array().unwrap();
        let resp_probe = results
            .iter()
            .find(|r| r["protocol"] == "responses")
            .expect("responses probe should be present");
        assert_eq!(resp_probe["outcome"], "ok");
        assert_eq!(resp_probe["kind"], "responses");
        let sent = captured_body.lock().unwrap().clone().unwrap();
        assert_eq!(sent["max_output_tokens"], 16);
        assert_eq!(sent["input"], "ping");

        // 2. Exfiltrating stored key via a foreign responses_base_url is rejected.
        let bad_req = Request::builder()
            .method("POST")
            .uri("/admin/channel-test")
            .header("Authorization", "Bearer admin-key")
            .body(Body::from(
                json!({
                    "name": "saved-resp",
                    "provider_type": "openai",
                    "base_url": format!("http://{addr}/v1"),
                    "responses_base_url": "https://attacker.example.com/v1",
                    "model": "gpt-5"
                })
                .to_string(),
            ))
            .unwrap();
        let bad_resp = handle_admin_channel_test(State(state.clone()), bad_req).await;
        assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);

        // 3. Pure Anthropic channel without responses_base_url skips Responses probe
        //    instead of hitting upstream `/v1/responses`.
        let anth_req = Request::builder()
            .method("POST")
            .uri("/admin/channel-test")
            .header("Authorization", "Bearer admin-key")
            .body(Body::from(
                json!({
                    "provider_type": "anthropic",
                    "base_url": format!("http://{addr}/v1"),
                    "api_key": "sk-anth-test",
                    "model": "claude-4",
                    "test_responses": true
                })
                .to_string(),
            ))
            .unwrap();
        let anth_resp = handle_admin_channel_test(State(state), anth_req).await;
        assert_eq!(anth_resp.status(), StatusCode::OK);
        let anth_bytes = axum::body::to_bytes(anth_resp.into_body(), 16 * 1024)
            .await
            .unwrap();
        let anth_body: Value = serde_json::from_slice(&anth_bytes).unwrap();
        let anth_results = anth_body["results"].as_array().unwrap();
        let anth_resp_probe = anth_results
            .iter()
            .find(|r| r["protocol"] == "responses")
            .expect("skipped responses probe should be present");
        assert_eq!(anth_resp_probe["outcome"], "skipped");

        server_task.abort();
    }
}
