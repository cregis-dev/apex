use crate::config::{Channel, ProviderType};
use crate::converters::{
    convert_anthropic_to_openai, convert_openai_response_to_anthropic,
    convert_openai_stream_to_anthropic,
};
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::Response;
use futures::TryStreamExt;
use futures::future::FutureExt;
use futures::stream;
use std::collections::HashMap;
use std::io;
use std::time::Duration;
use tokio_stream::StreamExt;
use url::Url;

/// Represents the kind of route or protocol expected by the client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteKind {
    /// Client expects OpenAI Chat Completions / Embeddings / Completions format
    Openai,
    /// Client expects OpenAI Responses API format (`/v1/responses*`)
    OpenaiResponses,
    /// Client expects Anthropic format
    Anthropic,
    /// Client expects Gemini native REST payloads and responses
    GeminiNative,
}

/// Whether `channel` can forward OpenAI Responses API traffic on the same
/// protocol. An explicit `responses_base_url` always opts the channel in;
/// otherwise pure non-OpenAI adapters (`anthropic`, `gemini`, `jina`) are
/// rejected instead of silently translating or hitting a wrong upstream path.
pub fn channel_supports_responses(channel: &Channel) -> bool {
    if channel
        .responses_base_url
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
    {
        return true;
    }
    !matches!(
        channel.provider_type,
        ProviderType::Anthropic | ProviderType::Gemini | ProviderType::Jina
    )
}

/// Timeouts guarding the upstream response body.
///
/// Streaming and buffered responses fail in different ways, so they need
/// different guards. A streaming (SSE) response emits chunks continuously, so a
/// long gap between chunks means the connection is dead — `idle` catches that
/// quickly. A buffered response is the opposite: providers answer `200 OK` with
/// headers *before* generating anything, then emit the whole body at once when
/// generation finishes. Its body is legitimately idle for as long as the model
/// takes to think, so an idle guard kills healthy requests; it gets `total`, a
/// wall-clock budget for the entire body, instead.
#[derive(Clone, Copy, Debug)]
pub struct ResponseTimeouts {
    /// Max gap between two chunks of a streaming response.
    pub idle: Duration,
    /// Max wall-clock time to receive a complete buffered response body.
    pub total: Duration,
}

/// Represents a request prepared for sending to the upstream provider.
pub struct PreparedRequest {
    pub url: Url,
    pub body: Bytes,
    pub headers: HeaderMap,
}

/// Trait for auditing access to providers.
pub trait AccessAudit: Send + Sync {
    /// Records an access attempt.
    fn audit(&self, provider: &ProviderType, route: RouteKind, success: bool);
}

/// A no-op implementation of AccessAudit.
pub struct NoOpAccessAudit;

impl AccessAudit for NoOpAccessAudit {
    fn audit(&self, _provider: &ProviderType, _route: RouteKind, _success: bool) {}
}

/// Trait for rate limiting.
pub trait RateLimiter: Send + Sync {
    /// Returns true if the request is allowed, false otherwise.
    fn check(&self, provider: &ProviderType) -> bool;
}

/// A no-op implementation of RateLimiter that allows all requests.
pub struct NoOpRateLimiter;

impl RateLimiter for NoOpRateLimiter {
    fn check(&self, _provider: &ProviderType) -> bool {
        true
    }
}

/// A trait for adapting different AI providers to a common interface.
///
/// Implementations of this trait handle:
/// - URL mapping
/// - Query parameter mapping
/// - Body transformation (e.g., remapping model names)
/// - Authentication headers
/// - Response handling (including format conversion)
pub trait ProviderAdapter: Send + Sync {
    /// Maps the request path based on the route kind and provider conventions.
    fn map_path(&self, route: RouteKind, base_url: &str, path: &str) -> String;

    /// Maps query parameters. Returns None if parameters should be stripped.
    fn map_query(&self, _route: RouteKind, query: Option<&str>) -> Option<String> {
        query.map(|s| s.to_string())
    }

    /// Transforms the request body.
    /// This is where model remapping or format conversion (Anthropic -> OpenAI) happens.
    fn transform_body(
        &self,
        route: RouteKind,
        body: &Bytes,
        model_map: &Option<HashMap<String, String>>,
    ) -> Bytes;

    /// Applies authentication headers (e.g., Bearer token, x-api-key).
    fn apply_auth_headers(
        &self,
        route: RouteKind,
        headers: &mut HeaderMap,
        api_key: &str,
        base_url: &str,
    );

    /// Handles the upstream response.
    /// This allows adapters to inspect headers, status codes, and convert body formats.
    fn handle_response(
        &self,
        _route: RouteKind,
        resp: reqwest::Response,
        timeouts: ResponseTimeouts,
    ) -> Response<Body> {
        convert_response(resp, timeouts)
    }
}

/// Registry for all available provider adapters.
pub struct ProviderRegistry {
    adapters: HashMap<ProviderType, Box<dyn ProviderAdapter>>,
    gemini_native: Box<dyn ProviderAdapter>,
    fallback: Box<dyn ProviderAdapter>,
}

impl Default for ProviderRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ProviderRegistry {
    pub fn new() -> Self {
        let mut adapters: HashMap<ProviderType, Box<dyn ProviderAdapter>> = HashMap::new();
        adapters.insert(ProviderType::Openai, Box::new(OpenAiAdapter));
        adapters.insert(ProviderType::Anthropic, Box::new(AnthropicAdapter));
        adapters.insert(ProviderType::Gemini, Box::new(GeminiAdapter));
        adapters.insert(ProviderType::CustomDual, Box::new(CustomDualAdapter));

        // Providers that support both protocols
        adapters.insert(
            ProviderType::Deepseek,
            Box::new(DualProtocolAdapter::for_deepseek()),
        );
        adapters.insert(ProviderType::Moonshot, Box::new(DualProtocolAdapter::new()));
        adapters.insert(ProviderType::Minimax, Box::new(DualProtocolAdapter::new()));
        adapters.insert(ProviderType::Ollama, Box::new(OllamaAdapter));
        adapters.insert(ProviderType::Jina, Box::new(DefaultAdapter));
        adapters.insert(ProviderType::Openrouter, Box::new(OpenRouterAdapter));
        adapters.insert(ProviderType::Zai, Box::new(CustomDualAdapter));

        Self {
            adapters,
            gemini_native: Box::new(GeminiNativeAdapter),
            fallback: Box::new(DefaultAdapter),
        }
    }

    #[allow(dead_code)]
    pub fn adapter(&self, channel: &Channel) -> &dyn ProviderAdapter {
        self.adapter_for(channel, RouteKind::Openai)
    }

    pub fn adapter_for(&self, channel: &Channel, route: RouteKind) -> &dyn ProviderAdapter {
        if channel.provider_type == ProviderType::Gemini && matches!(route, RouteKind::GeminiNative)
        {
            return self.gemini_native.as_ref();
        }

        self.adapters
            .get(&channel.provider_type)
            .map(|item| item.as_ref())
            .unwrap_or(self.fallback.as_ref())
    }
}

/// Prepares a request for the specific provider.
#[allow(clippy::too_many_arguments)]
pub fn prepare_request(
    registry: &ProviderRegistry,
    channel: &Channel,
    route: RouteKind,
    base_url: &str,
    path: &str,
    query: Option<&str>,
    headers: &HeaderMap,
    body: &Bytes,
) -> anyhow::Result<PreparedRequest> {
    if matches!(route, RouteKind::GeminiNative) {
        return prepare_gemini_native_request(channel, base_url, path, query, headers, body);
    }

    let base_url = match route {
        RouteKind::Anthropic => channel.anthropic_base_url.as_deref().unwrap_or(base_url),
        RouteKind::OpenaiResponses => channel.responses_base_url.as_deref().unwrap_or(base_url),
        RouteKind::Openai | RouteKind::GeminiNative => base_url,
    };
    let adapter = registry.adapter_for(channel, route);
    let normalized_path = path.trim_start_matches('/').to_string();
    let mapped_path = adapter.map_path(route, base_url, &normalized_path);
    let mapped_query = adapter.map_query(route, query);
    let url = build_url_for_route(route, base_url, &mapped_path, mapped_query.as_deref())?;
    let body = adapter.transform_body(route, body, &channel.model_map);
    let mut headers = build_headers(headers, channel);
    adapter.apply_auth_headers(route, &mut headers, &channel.api_key, base_url);
    Ok(PreparedRequest { url, body, headers })
}

pub fn prepare_gemini_native_request(
    channel: &Channel,
    base_url: &str,
    path: &str,
    query: Option<&str>,
    headers: &HeaderMap,
    body: &Bytes,
) -> anyhow::Result<PreparedRequest> {
    let native_base = gemini_native_base_url(base_url);
    let normalized_path = path
        .trim_start_matches('/')
        .strip_prefix("gemini/")
        .unwrap_or_else(|| path.trim_start_matches('/'));
    let mapped_path = map_gemini_native_model_path(normalized_path, &channel.model_map);
    let target_base = gemini_native_target_base(&native_base, &mapped_path);
    let url = build_url_for_route(RouteKind::GeminiNative, &target_base, &mapped_path, query)?;
    let mut headers = build_headers(headers, channel);
    apply_bearer_auth(&mut headers, &channel.api_key, "x-goog-api-key");

    Ok(PreparedRequest {
        url,
        body: body.clone(),
        headers,
    })
}

// --- Helper Functions ---

pub fn should_forward_response_header(name: &HeaderName) -> bool {
    let lower = name.as_str().to_ascii_lowercase();
    !matches!(
        lower.as_str(),
        "transfer-encoding" | "content-length" | "set-cookie"
    )
}

pub fn error_response(status: StatusCode, message: &str) -> Response<Body> {
    Response::builder()
        .status(status)
        .header("content-type", "text/plain")
        .body(Body::from(message.to_string()))
        .unwrap()
}

fn is_event_stream(resp: &reqwest::Response) -> bool {
    resp.headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .map(|v| v.contains("text/event-stream"))
        .unwrap_or(false)
}

/// Guards a streaming body with a per-chunk idle timeout.
///
/// The timer resets on every chunk, so this bounds how long the stream may stall,
/// not how long it may run.
fn with_idle_timeout<S, E>(
    body: S,
    idle: Duration,
) -> impl stream::Stream<Item = Result<Bytes, io::Error>>
where
    S: stream::Stream<Item = Result<Bytes, E>>,
    E: std::error::Error + Send + Sync + 'static,
{
    body.timeout(idle).map(|item| match item {
        Ok(Ok(bytes)) => Ok(bytes),
        Ok(Err(err)) => Err(io::Error::other(err)),
        Err(_) => Err(io::Error::new(io::ErrorKind::TimedOut, "response timeout")),
    })
}

/// Guards a buffered body with a single wall-clock deadline for the whole body.
///
/// Unlike a per-chunk timeout this deadline does not reset as bytes arrive, so a
/// body that is slow to *start* — the normal case, since providers send headers
/// before the model has generated anything — gets the same budget as one that is
/// slow to finish.
fn with_total_deadline<S, E>(
    body: S,
    total: Duration,
) -> impl stream::Stream<Item = Result<Bytes, io::Error>>
where
    S: stream::Stream<Item = Result<Bytes, E>> + Send + 'static,
    E: std::error::Error + Send + Sync + 'static,
{
    let deadline = tokio::time::Instant::now() + total;
    stream::unfold(Some(Box::pin(body)), move |state| async move {
        let mut inner = state?;
        match tokio::time::timeout_at(deadline, inner.next()).await {
            Err(_) => Some((
                Err(io::Error::new(io::ErrorKind::TimedOut, "response timeout")),
                None,
            )),
            Ok(None) => None,
            Ok(Some(Ok(bytes))) => Some((Ok(bytes), Some(inner))),
            Ok(Some(Err(err))) => Some((Err(io::Error::other(err)), None)),
        }
    })
}

/// Wraps an upstream body in the guard that matches how it is delivered.
fn guarded_body(resp: reqwest::Response, timeouts: ResponseTimeouts) -> Body {
    if is_event_stream(&resp) {
        Body::from_stream(with_idle_timeout(resp.bytes_stream(), timeouts.idle))
    } else {
        Body::from_stream(with_total_deadline(resp.bytes_stream(), timeouts.total))
    }
}

pub fn convert_response(resp: reqwest::Response, timeouts: ResponseTimeouts) -> Response<Body> {
    let status = resp.status();
    let mut builder = Response::builder().status(status);
    for (name, value) in resp.headers().iter() {
        if should_forward_response_header(name) {
            builder = builder.header(name, value);
        }
    }
    builder
        .body(guarded_body(resp, timeouts))
        .unwrap_or_else(|_| error_response(StatusCode::BAD_GATEWAY, "invalid response"))
}

fn build_headers(headers: &HeaderMap, channel: &Channel) -> HeaderMap {
    let mut result = HeaderMap::new();
    for (name, value) in headers.iter() {
        // Strip hop-by-hop/gateway headers to avoid leaking control headers upstream.
        if should_forward_header(name) {
            result.insert(name.clone(), value.clone());
        }
    }
    if let Some(extra_headers) = &channel.headers {
        for (key, value) in extra_headers {
            if let Ok(header_name) = HeaderName::from_bytes(key.as_bytes())
                && let Ok(header_value) = HeaderValue::from_str(value)
            {
                result.insert(header_name, header_value);
            }
        }
    }
    result
}

fn should_forward_header(name: &HeaderName) -> bool {
    let lower = name.as_str().to_ascii_lowercase();
    !matches!(
        lower.as_str(),
        "host"
            | "content-length"
            | "x-api-key"
            | "authorization"
            | "accept-encoding"
            | "cookie"
            | "proxy-authorization"
            | "x-goog-api-key"
            | "connection"
            | "keep-alive"
            | "proxy-connection"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
            | "forwarded"
            | "x-real-ip"
            | "cf-connecting-ip"
            | "cf-ray"
            | "cf-visitor"
            | "cf-ipcountry"
            | "cdn-loop"
    ) && !lower.starts_with("anthropic-")
        && !lower.starts_with("x-stainless-")
        && !lower.starts_with("x-forwarded-")
}

pub fn gemini_native_base_url(base_url: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    trimmed
        .strip_suffix("/openai")
        .unwrap_or(trimmed)
        .to_string()
}

fn gemini_native_target_base(native_base: &str, mapped_path: &str) -> String {
    let base = native_base.trim_end_matches('/');
    if mapped_path.starts_with("upload/v1beta/")
        && let Some(root) = base.strip_suffix("/v1beta")
    {
        return root.to_string();
    }

    base.to_string()
}

fn map_gemini_native_model_path(path: &str, model_map: &Option<HashMap<String, String>>) -> String {
    let Some(model_map) = model_map else {
        return path.to_string();
    };

    let Some(rest) = path.strip_prefix("v1beta/models/") else {
        return path.to_string();
    };
    let Some(model_end) = rest.find(':').or_else(|| rest.find('/')) else {
        let mapped = model_map.get(rest).map(String::as_str).unwrap_or(rest);
        return format!("v1beta/models/{mapped}");
    };

    let model = &rest[..model_end];
    let suffix = &rest[model_end..];
    let mapped = model_map.get(model).map(String::as_str).unwrap_or(model);
    format!("v1beta/models/{mapped}{suffix}")
}

fn is_api_version_segment(segment: &str) -> bool {
    let Some(rest) = segment
        .strip_prefix('v')
        .or_else(|| segment.strip_prefix('V'))
    else {
        return false;
    };
    let digit_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digit_len == 0 {
        return false;
    }
    let tail = &rest[digit_len..];
    if tail.is_empty() {
        return true;
    }
    if let Some(minor) = tail.strip_prefix('.') {
        return !minor.is_empty() && minor.bytes().all(|b| b.is_ascii_digit());
    }
    let tail_lower = tail
        .strip_prefix(['-', '_'])
        .unwrap_or(tail)
        .to_ascii_lowercase();
    for tag in ["alpha", "beta", "rc"] {
        if let Some(num) = tail_lower.strip_prefix(tag) {
            return num.bytes().all(|b| b.is_ascii_digit());
        }
    }
    false
}

fn base_url_has_version_suffix(url: &Url) -> bool {
    let trimmed_path = url.path().trim_end_matches('/');
    let last_segment = trimmed_path.rsplit('/').next().unwrap_or("");
    is_api_version_segment(last_segment)
}

#[cfg(test)]
fn build_url(base: &str, path: &str, query: Option<&str>) -> anyhow::Result<Url> {
    build_url_for_route(RouteKind::Openai, base, path, query)
}

fn build_url_for_route(
    route: RouteKind,
    base: &str,
    path: &str,
    query: Option<&str>,
) -> anyhow::Result<Url> {
    let mut url = Url::parse(base)?;
    let has_version_suffix = base_url_has_version_suffix(&url);
    let base_trimmed_path = url.path().trim_end_matches('/').to_string();
    url.set_path(&format!("{base_trimmed_path}/"));

    let path = if path.contains("://") {
        path
    } else {
        path.trim_start_matches('/')
    };

    // For OpenAI / Responses protocols, if base_url already ends with any API version segment
    // (e.g. /v1, /v2, /plan/v3/, /api/paas/v4, /v1beta), do not append another /v1.
    // For other protocols, deduplicate exact /v1 or /v1beta prefixes.
    let path =
        if matches!(route, RouteKind::Openai | RouteKind::OpenaiResponses) && has_version_suffix {
            path.strip_prefix("v1/").unwrap_or(path)
        } else if base_trimmed_path.ends_with("/v1") && path.starts_with("v1/") {
            &path[3..]
        } else if base_trimmed_path.ends_with("/v1beta") && path.starts_with("v1beta/") {
            &path[7..]
        } else {
            path
        };
    let path = if path.contains("://") {
        path
    } else {
        path.trim_start_matches('/')
    };

    if !path.is_empty() {
        url = url.join(path)?;
    }
    if let Some(query) = query {
        url.set_query(Some(query));
    }
    Ok(url)
}

fn apply_model_map(body: &Bytes, model_map: &Option<HashMap<String, String>>) -> Bytes {
    // Best-effort model remapping; keep original payload on any parse/lookup failure.
    let Some(model_map) = model_map else {
        return body.clone();
    };
    let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(body) else {
        return body.clone();
    };
    let Some(model) = value.get("model").and_then(|m| m.as_str()) else {
        return body.clone();
    };
    let Some(mapped) = model_map.get(model) else {
        return body.clone();
    };
    if let Some(obj) = value.as_object_mut() {
        obj.insert(
            "model".to_string(),
            serde_json::Value::String(mapped.clone()),
        );
        if let Ok(serialized) = serde_json::to_vec(&value) {
            return Bytes::from(serialized);
        }
    }
    body.clone()
}

fn apply_bearer_auth(headers: &mut HeaderMap, api_key: &str, header_name: &str) {
    if api_key.is_empty() {
        return;
    }
    let value = if header_name == "authorization" {
        format!("Bearer {}", api_key)
    } else {
        api_key.to_string()
    };
    if let Ok(name) = HeaderName::from_bytes(header_name.as_bytes())
        && let Ok(value) = HeaderValue::from_str(&value)
    {
        headers.insert(name, value);
    }
}

fn openai_compatible_path(route: RouteKind, path: &str) -> String {
    if matches!(route, RouteKind::Anthropic) {
        "chat/completions".to_string()
    } else {
        path.to_string()
    }
}

fn openai_compatible_body(
    route: RouteKind,
    body: &Bytes,
    model_map: &Option<HashMap<String, String>>,
) -> Bytes {
    if matches!(route, RouteKind::OpenaiResponses) {
        // OpenAI Responses API rejects `stream_options.include_usage` (HTTP 400);
        // usage is delivered natively in `response.completed`.
        return apply_model_map(body, model_map);
    }
    let mapped = if matches!(route, RouteKind::Anthropic) {
        let body = convert_anthropic_to_openai(body);
        apply_model_map(&body, model_map)
    } else {
        apply_model_map(body, model_map)
    };
    // The mapped body is always OpenAI Chat format here (native, or converted
    // from Anthropic). OpenAI-compatible upstreams only emit a terminal `usage`
    // chunk on streamed responses when the request opts in via
    // `stream_options.include_usage`, so inject it or usage accounting reads 0.
    ensure_openai_stream_usage(&mapped)
}

fn ensure_openai_stream_usage(body: &Bytes) -> Bytes {
    let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(body) else {
        return body.clone();
    };
    let Some(object) = value.as_object_mut() else {
        return body.clone();
    };
    if !object
        .get("stream")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
    {
        return body.clone();
    }

    let stream_options = object
        .entry("stream_options".to_string())
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    let Some(options_object) = stream_options.as_object_mut() else {
        return body.clone();
    };
    options_object
        .entry("include_usage".to_string())
        .or_insert(serde_json::Value::Bool(true));

    serde_json::to_vec(&value)
        .map(Bytes::from)
        .unwrap_or_else(|_| body.clone())
}

/// Inject `stream_options.include_usage` for pass-through adapters that forward
/// the request body untouched, but only on the OpenAI protocol route. Anthropic
/// (and Gemini-native) bodies must be left alone since `stream_options` is not
/// part of their schema and could be rejected by the upstream.
fn ensure_openai_stream_usage_for_openai_route(route: RouteKind, body: &Bytes) -> Bytes {
    if matches!(route, RouteKind::Openai) {
        ensure_openai_stream_usage(body)
    } else {
        body.clone()
    }
}

fn handle_openai_compatible_response(
    route: RouteKind,
    resp: reqwest::Response,
    timeouts: ResponseTimeouts,
) -> Response<Body> {
    if matches!(route, RouteKind::Anthropic) {
        if is_event_stream(&resp) {
            let stream = with_idle_timeout(resp.bytes_stream(), timeouts.idle);
            let converted_stream = convert_openai_stream_to_anthropic(stream);

            return Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/event-stream")
                .header("cache-control", "no-cache")
                .header("connection", "keep-alive")
                .body(Body::from_stream(converted_stream))
                .unwrap();
        }

        let status = resp.status();
        let mut builder = Response::builder().status(status);
        for (name, value) in resp.headers().iter() {
            if should_forward_response_header(name) {
                builder = builder.header(name, value);
            }
        }

        let stream = with_total_deadline(resp.bytes_stream(), timeouts.total);

        let future = stream
            .try_fold(Vec::new(), |mut acc, bytes| async move {
                acc.extend_from_slice(&bytes);
                Ok(acc)
            })
            .map(|result| {
                result.map(|bytes| convert_openai_response_to_anthropic(Bytes::from(bytes)))
            });

        builder
            .body(Body::from_stream(stream::once(future)))
            .unwrap_or_else(|_| error_response(StatusCode::BAD_GATEWAY, "invalid response"))
    } else {
        convert_response(resp, timeouts)
    }
}

// --- Adapters ---

/// Default adapter for OpenAI-compatible providers (Deepseek, Moonshot, etc.).
struct DefaultAdapter;

impl ProviderAdapter for DefaultAdapter {
    fn map_path(&self, route: RouteKind, _base_url: &str, path: &str) -> String {
        openai_compatible_path(route, path)
    }

    fn transform_body(
        &self,
        route: RouteKind,
        body: &Bytes,
        model_map: &Option<HashMap<String, String>>,
    ) -> Bytes {
        openai_compatible_body(route, body, model_map)
    }

    fn apply_auth_headers(
        &self,
        _route: RouteKind,
        headers: &mut HeaderMap,
        api_key: &str,
        _base_url: &str,
    ) {
        apply_bearer_auth(headers, api_key, "authorization");
    }

    fn handle_response(
        &self,
        route: RouteKind,
        resp: reqwest::Response,
        timeouts: ResponseTimeouts,
    ) -> Response<Body> {
        handle_openai_compatible_response(route, resp, timeouts)
    }
}

/// Adapter for OpenAI.
struct OpenAiAdapter;

impl ProviderAdapter for OpenAiAdapter {
    fn map_path(&self, route: RouteKind, _base_url: &str, path: &str) -> String {
        openai_compatible_path(route, path)
    }

    fn transform_body(
        &self,
        route: RouteKind,
        body: &Bytes,
        model_map: &Option<HashMap<String, String>>,
    ) -> Bytes {
        openai_compatible_body(route, body, model_map)
    }

    fn apply_auth_headers(
        &self,
        _route: RouteKind,
        headers: &mut HeaderMap,
        api_key: &str,
        _base_url: &str,
    ) {
        apply_bearer_auth(headers, api_key, "authorization");
    }

    fn handle_response(
        &self,
        route: RouteKind,
        resp: reqwest::Response,
        timeouts: ResponseTimeouts,
    ) -> Response<Body> {
        handle_openai_compatible_response(route, resp, timeouts)
    }
}

/// Adapter for custom upstreams that natively support both OpenAI and Anthropic protocols.
///
/// This is intended for aggregator or proxy platforms where callers provide the
/// OpenAI and Anthropic base URLs explicitly in channel config.
struct CustomDualAdapter;

impl ProviderAdapter for CustomDualAdapter {
    fn map_path(&self, _route: RouteKind, _base_url: &str, path: &str) -> String {
        path.to_string()
    }

    fn transform_body(
        &self,
        route: RouteKind,
        body: &Bytes,
        model_map: &Option<HashMap<String, String>>,
    ) -> Bytes {
        let mapped = apply_model_map(body, model_map);
        ensure_openai_stream_usage_for_openai_route(route, &mapped)
    }

    fn apply_auth_headers(
        &self,
        route: RouteKind,
        headers: &mut HeaderMap,
        api_key: &str,
        _base_url: &str,
    ) {
        match route {
            RouteKind::Anthropic => {
                apply_bearer_auth(headers, api_key, "x-api-key");
                if !headers.contains_key("anthropic-version")
                    && let Ok(name) = HeaderName::from_bytes(b"anthropic-version")
                    && let Ok(value) = HeaderValue::from_str("2023-06-01")
                {
                    headers.insert(name, value);
                }
            }
            RouteKind::Openai | RouteKind::OpenaiResponses | RouteKind::GeminiNative => {
                apply_bearer_auth(headers, api_key, "authorization")
            }
        }
    }
}

/// Adapter for Anthropic.
struct AnthropicAdapter;

impl ProviderAdapter for AnthropicAdapter {
    fn map_path(&self, _route: RouteKind, _base_url: &str, path: &str) -> String {
        path.to_string()
    }

    fn transform_body(
        &self,
        _route: RouteKind,
        body: &Bytes,
        model_map: &Option<HashMap<String, String>>,
    ) -> Bytes {
        apply_model_map(body, model_map)
    }

    fn apply_auth_headers(
        &self,
        route: RouteKind,
        headers: &mut HeaderMap,
        api_key: &str,
        _base_url: &str,
    ) {
        if matches!(route, RouteKind::OpenaiResponses) {
            apply_bearer_auth(headers, api_key, "authorization");
            return;
        }
        apply_bearer_auth(headers, api_key, "x-api-key");
        if !headers.contains_key("anthropic-version")
            && let Ok(name) = HeaderName::from_bytes(b"anthropic-version")
            && let Ok(value) = HeaderValue::from_str("2023-06-01")
        {
            headers.insert(name, value);
        }
    }
}

/// Adapter for Google Gemini.
struct GeminiAdapter;

impl ProviderAdapter for GeminiAdapter {
    fn map_path(&self, route: RouteKind, base_url: &str, path: &str) -> String {
        if matches!(route, RouteKind::OpenaiResponses) {
            return path.to_string();
        }
        let normalized = match route {
            RouteKind::Anthropic => "chat/completions".to_string(),
            _ => {
                if let Some(stripped) = path.strip_prefix("v1/") {
                    stripped.to_string()
                } else {
                    path.to_string()
                }
            }
        };

        if base_url.contains("/openai") || normalized.starts_with("openai/") {
            normalized
        } else {
            format!("openai/{}", normalized.trim_start_matches('/'))
        }
    }

    fn map_query(&self, route: RouteKind, query: Option<&str>) -> Option<String> {
        if matches!(route, RouteKind::Anthropic) {
            // Strip `beta=true` or similar query params that Gemini doesn't understand
            None
        } else {
            query.map(|s| s.to_string())
        }
    }

    fn transform_body(
        &self,
        route: RouteKind,
        body: &Bytes,
        model_map: &Option<HashMap<String, String>>,
    ) -> Bytes {
        if matches!(route, RouteKind::OpenaiResponses) {
            return apply_model_map(body, model_map);
        }
        let mapped = if matches!(route, RouteKind::Anthropic) {
            let body = convert_anthropic_to_openai(body);
            apply_model_map(&body, model_map)
        } else {
            apply_model_map(body, model_map)
        };

        ensure_openai_stream_usage(&mapped)
    }

    fn apply_auth_headers(
        &self,
        _route: RouteKind,
        headers: &mut HeaderMap,
        api_key: &str,
        _base_url: &str,
    ) {
        // Gemini adapter always targets the OpenAI compatibility surface.
        apply_bearer_auth(headers, api_key, "authorization");
    }

    fn handle_response(
        &self,
        route: RouteKind,
        resp: reqwest::Response,
        timeouts: ResponseTimeouts,
    ) -> Response<Body> {
        handle_openai_compatible_response(route, resp, timeouts)
    }
}

/// Adapter for Gemini native REST pass-through routes.
struct GeminiNativeAdapter;

impl ProviderAdapter for GeminiNativeAdapter {
    fn map_path(&self, _route: RouteKind, _base_url: &str, path: &str) -> String {
        path.trim_start_matches('/')
            .strip_prefix("gemini/")
            .unwrap_or_else(|| path.trim_start_matches('/'))
            .to_string()
    }

    fn transform_body(
        &self,
        _route: RouteKind,
        body: &Bytes,
        _model_map: &Option<HashMap<String, String>>,
    ) -> Bytes {
        body.clone()
    }

    fn apply_auth_headers(
        &self,
        _route: RouteKind,
        headers: &mut HeaderMap,
        api_key: &str,
        _base_url: &str,
    ) {
        apply_bearer_auth(headers, api_key, "x-goog-api-key");
    }
}

/// Adapter for OpenRouter.
///
/// OpenRouter supports both OpenAI-compatible routes and Anthropic-compatible
/// Messages routes. Unlike `DefaultAdapter`, Anthropic requests must remain in
/// native Anthropic format instead of being rewritten into chat completions.
struct OpenRouterAdapter;

impl ProviderAdapter for OpenRouterAdapter {
    fn map_path(&self, _route: RouteKind, _base_url: &str, path: &str) -> String {
        path.to_string()
    }

    fn transform_body(
        &self,
        route: RouteKind,
        body: &Bytes,
        model_map: &Option<HashMap<String, String>>,
    ) -> Bytes {
        let mapped = apply_model_map(body, model_map);
        ensure_openai_stream_usage_for_openai_route(route, &mapped)
    }

    fn apply_auth_headers(
        &self,
        route: RouteKind,
        headers: &mut HeaderMap,
        api_key: &str,
        _base_url: &str,
    ) {
        apply_bearer_auth(headers, api_key, "authorization");
        if matches!(route, RouteKind::Anthropic)
            && !headers.contains_key("anthropic-version")
            && let Ok(name) = HeaderName::from_bytes(b"anthropic-version")
            && let Ok(value) = HeaderValue::from_str("2023-06-01")
        {
            headers.insert(name, value);
        }
    }
}

/// Adapter for Ollama.
///
/// Ollama natively supports both OpenAI-compatible and Anthropic-compatible
/// endpoints on the same base URL, so requests should stay in the original
/// protocol without path or payload conversion.
struct OllamaAdapter;

impl ProviderAdapter for OllamaAdapter {
    fn map_path(&self, _route: RouteKind, _base_url: &str, path: &str) -> String {
        path.to_string()
    }

    fn transform_body(
        &self,
        route: RouteKind,
        body: &Bytes,
        model_map: &Option<HashMap<String, String>>,
    ) -> Bytes {
        let mapped = apply_model_map(body, model_map);
        ensure_openai_stream_usage_for_openai_route(route, &mapped)
    }

    fn apply_auth_headers(
        &self,
        route: RouteKind,
        headers: &mut HeaderMap,
        api_key: &str,
        _base_url: &str,
    ) {
        match route {
            RouteKind::Anthropic => {
                apply_bearer_auth(headers, api_key, "x-api-key");
                if !headers.contains_key("anthropic-version")
                    && let Ok(name) = HeaderName::from_bytes(b"anthropic-version")
                    && let Ok(value) = HeaderValue::from_str("2023-06-01")
                {
                    headers.insert(name, value);
                }
            }
            RouteKind::Openai | RouteKind::OpenaiResponses | RouteKind::GeminiNative => {
                apply_bearer_auth(headers, api_key, "authorization")
            }
        }
    }
}

/// Adapter that supports both OpenAI and Anthropic protocols natively.
///
/// It routes requests to the appropriate endpoint based on the request protocol,
/// rewriting the base URL if necessary (e.g. switching between /v1 and /anthropic).
struct DualProtocolAdapter {
    openai: OpenAiAdapter,
    anthropic: AnthropicAdapter,
    /// DeepSeek's native Responses endpoint is `/responses` (without `/v1`)
    /// when `base_url` carries no API version suffix (e.g. `https://api.deepseek.com`).
    strip_v1_for_responses: bool,
}

impl DualProtocolAdapter {
    fn new() -> Self {
        Self {
            openai: OpenAiAdapter,
            anthropic: AnthropicAdapter,
            strip_v1_for_responses: false,
        }
    }

    fn for_deepseek() -> Self {
        Self {
            openai: OpenAiAdapter,
            anthropic: AnthropicAdapter,
            strip_v1_for_responses: true,
        }
    }

    fn resolve_target_url(&self, route: RouteKind, base_url: &str) -> String {
        let base = base_url.trim_end_matches('/');
        match route {
            RouteKind::Anthropic => {
                if let Some(prefix) = base.strip_suffix("/v1") {
                    format!("{}/anthropic", prefix)
                } else if !base.ends_with("/anthropic") {
                    format!("{}/anthropic", base)
                } else {
                    base.to_string()
                }
            }
            RouteKind::Openai | RouteKind::OpenaiResponses | RouteKind::GeminiNative => {
                if let Some(prefix) = base.strip_suffix("/anthropic") {
                    format!("{}/v1", prefix)
                } else {
                    base.to_string()
                }
            }
        }
    }
}

impl ProviderAdapter for DualProtocolAdapter {
    fn map_path(&self, route: RouteKind, base_url: &str, path: &str) -> String {
        let target_base = self.resolve_target_url(route, base_url);

        let mut suffix = match route {
            RouteKind::Anthropic => self.anthropic.map_path(route, &target_base, path),
            RouteKind::Openai | RouteKind::OpenaiResponses | RouteKind::GeminiNative => {
                self.openai.map_path(route, &target_base, path)
            }
        };

        if matches!(route, RouteKind::OpenaiResponses)
            && self.strip_v1_for_responses
            && !Url::parse(&target_base)
                .ok()
                .is_some_and(|u| base_url_has_version_suffix(&u))
            && let Some(stripped) = suffix.strip_prefix("v1/")
        {
            suffix = stripped.to_string();
        }

        // If we modified the base URL, we must return an absolute URL to override the original base
        if target_base != base_url.trim_end_matches('/') {
            // Ensure target_base ends with / if needed for joining?
            // Actually, Url::parse(target_base).join(suffix) is safer.
            if let Ok(_base) = Url::parse(&target_base) {
                // We need to ensure the base has a trailing slash if it's a directory,
                // but resolve_target_url strips it.
                // If target_base is "https://api.foo.com/anthropic", we want to join "v1/messages" -> "https://api.foo.com/anthropic/v1/messages"
                // So we should append / to base if not present.
                let base_with_slash = if target_base.ends_with('/') {
                    target_base
                } else {
                    format!("{}/", target_base)
                };

                if let Ok(base_url) = Url::parse(&base_with_slash) {
                    // Strip leading slash from suffix to ensure it's treated as relative
                    let relative_suffix = suffix.trim_start_matches('/');

                    // Deduplicate 'v1' if base ends with it and suffix starts with it
                    let suffix_clean = if base_with_slash.ends_with("/v1/")
                        && relative_suffix.starts_with("v1/")
                    {
                        &relative_suffix[3..]
                    } else {
                        relative_suffix
                    };

                    if let Ok(joined) = base_url.join(suffix_clean) {
                        return joined.to_string();
                    }
                }
            }
        }

        suffix
    }

    fn transform_body(
        &self,
        route: RouteKind,
        body: &Bytes,
        model_map: &Option<HashMap<String, String>>,
    ) -> Bytes {
        // Use native adapter for the route
        match route {
            RouteKind::Anthropic => self.anthropic.transform_body(route, body, model_map),
            RouteKind::Openai | RouteKind::OpenaiResponses | RouteKind::GeminiNative => {
                self.openai.transform_body(route, body, model_map)
            }
        }
    }

    fn apply_auth_headers(
        &self,
        route: RouteKind,
        headers: &mut HeaderMap,
        api_key: &str,
        base_url: &str,
    ) {
        match route {
            RouteKind::Anthropic => self
                .anthropic
                .apply_auth_headers(route, headers, api_key, base_url),
            RouteKind::Openai | RouteKind::OpenaiResponses | RouteKind::GeminiNative => self
                .openai
                .apply_auth_headers(route, headers, api_key, base_url),
        }
    }

    // Use default handle_response which is pass-through for OpenAi/Anthropic adapters usually,
    // but we can delegate if needed. Both OpenAiAdapter and AnthropicAdapter use default.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn anthropic_stream_bridge_applies_response_timeout() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = axum::Router::new().route(
            "/stream",
            axum::routing::get(|| async {
                let stream = futures::stream::pending::<Result<Bytes, std::io::Error>>();
                let mut response = Response::new(Body::from_stream(stream));
                *response.status_mut() = StatusCode::OK;
                response.headers_mut().insert(
                    axum::http::header::CONTENT_TYPE,
                    HeaderValue::from_static("text/event-stream"),
                );
                response
            }),
        );
        let handle = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let resp = reqwest::Client::new()
            .get(format!("http://{addr}/stream"))
            .send()
            .await
            .unwrap();
        let converted = handle_openai_compatible_response(
            RouteKind::Anthropic,
            resp,
            ResponseTimeouts {
                idle: Duration::from_millis(10),
                total: Duration::from_secs(60),
            },
        );
        let mut stream = converted.into_body().into_data_stream();
        let next = tokio::time::timeout(Duration::from_millis(250), stream.next())
            .await
            .expect("stream should fail instead of hanging past response timeout");
        let item = next.expect("timed out stream should yield an error item");

        handle.abort();
        assert!(item.is_err());
    }

    /// A buffered body arrives in one piece after the model finishes generating,
    /// so it looks "idle" for the whole generation. The idle guard kills it; the
    /// total-deadline guard is what it actually needs. This pairing is the bug
    /// that surfaced as upstream 502s on slow non-streaming completions.
    #[tokio::test]
    async fn buffered_body_needs_a_total_deadline_not_an_idle_timeout() {
        fn slow_body() -> impl stream::Stream<Item = Result<Bytes, io::Error>> + Send + 'static {
            stream::once(async {
                tokio::time::sleep(Duration::from_millis(150)).await;
                Ok(Bytes::from_static(b"{\"ok\":true}"))
            })
        }

        // An idle timeout shorter than the generation kills a healthy response:
        // the body errors before its bytes ever arrive, which is what callers
        // buffering with `to_bytes` see.
        let killed = Box::pin(with_idle_timeout(slow_body(), Duration::from_millis(20)))
            .next()
            .await
            .expect("idle guard should yield an item");
        assert_eq!(killed.unwrap_err().kind(), io::ErrorKind::TimedOut);

        // The same body under a total deadline that covers it comes through intact.
        let delivered: Vec<_> = with_total_deadline(slow_body(), Duration::from_secs(5))
            .collect()
            .await;
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0].as_ref().unwrap(), "{\"ok\":true}");
    }

    #[tokio::test]
    async fn total_deadline_still_bounds_a_body_that_never_arrives() {
        let body = stream::pending::<Result<Bytes, io::Error>>();
        let items: Vec<_> = with_total_deadline(body, Duration::from_millis(50))
            .collect()
            .await;
        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].as_ref().unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
    }

    /// The deadline covers the whole body, so chunks that individually beat it
    /// still fail once their total exceeds it — that is the point of `total`.
    #[tokio::test]
    async fn total_deadline_does_not_reset_between_chunks() {
        let body = stream::unfold(0u8, |n| async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            Some((Ok::<_, io::Error>(Bytes::from_static(b"x")), n + 1))
        });
        let items: Vec<_> = with_total_deadline(body, Duration::from_millis(100))
            .collect()
            .await;
        let (ok, err): (Vec<_>, Vec<_>) = items.iter().partition(|i| i.is_ok());
        assert!(
            !ok.is_empty(),
            "some chunks should arrive before the deadline"
        );
        assert_eq!(err.len(), 1, "stream should end on a single timeout error");
        assert_eq!(err[0].as_ref().unwrap_err().kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn registry_returns_adapter() {
        let registry = ProviderRegistry::new();
        let channel = Channel {
            name: "c".to_string(),
            provider_type: ProviderType::Openai,
            base_url: "https://example.com".to_string(),
            api_key: "key".to_string(),
            anthropic_base_url: None,
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };
        let adapter = registry.adapter(&channel);
        let mapped = adapter.map_path(
            RouteKind::Openai,
            "https://example.com",
            "/v1/chat/completions",
        );
        assert_eq!(mapped, "/v1/chat/completions");
    }

    #[test]
    fn applies_model_map() {
        let mut model_map = HashMap::new();
        model_map.insert("gpt-4".to_string(), "gpt-4o".to_string());
        let body = Bytes::from(r#"{"model":"gpt-4","messages":[]}"#);
        let updated = apply_model_map(&body, &Some(model_map));
        let value: serde_json::Value = serde_json::from_slice(&updated).unwrap();
        assert_eq!(value.get("model").unwrap(), "gpt-4o");
    }

    #[test]
    fn model_map_noop_on_invalid_json() {
        let mut model_map = HashMap::new();
        model_map.insert("gpt-4".to_string(), "gpt-4o".to_string());
        let body = Bytes::from("not-json");
        let updated = apply_model_map(&body, &Some(model_map));
        assert_eq!(updated, body);
    }

    #[test]
    fn model_map_noop_on_missing_model() {
        let mut model_map = HashMap::new();
        model_map.insert("gpt-4".to_string(), "gpt-4o".to_string());
        let body = Bytes::from(r#"{"messages":[]}"#);
        let updated = apply_model_map(&body, &Some(model_map));
        assert_eq!(updated, body);
    }

    #[test]
    fn sets_openai_auth_header() {
        let registry = ProviderRegistry::new();
        let channel = Channel {
            name: "c".to_string(),
            provider_type: ProviderType::Openai,
            base_url: "https://example.com".to_string(),
            api_key: "key".to_string(),
            anthropic_base_url: None,
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };
        let headers = HeaderMap::new();
        let prepared = prepare_request(
            &registry,
            &channel,
            RouteKind::Openai,
            &channel.base_url,
            "/v1/chat/completions",
            None,
            &headers,
            &Bytes::from("{}"),
        )
        .unwrap();
        assert!(prepared.headers.get("authorization").is_some());
    }

    #[test]
    fn openai_anthropic_route_bridges_to_chat_completions() {
        let registry = ProviderRegistry::new();
        let body = Bytes::from(
            r#"{"model":"gpt-4o","system":"Be terse","max_tokens":64,"messages":[{"role":"user","content":"Hi"}],"stream":true}"#,
        );
        let channel = Channel {
            name: "c".to_string(),
            provider_type: ProviderType::Openai,
            base_url: "https://api.openai.com/v1".to_string(),
            api_key: "key".to_string(),
            anthropic_base_url: None,
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };
        let headers = HeaderMap::new();

        let prepared = prepare_request(
            &registry,
            &channel,
            RouteKind::Anthropic,
            &channel.base_url,
            "/v1/messages",
            None,
            &headers,
            &body,
        )
        .unwrap();

        assert_eq!(
            prepared.url.as_str(),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(prepared.headers.get("authorization").unwrap(), "Bearer key");
        assert!(prepared.headers.get("x-api-key").is_none());

        let value: serde_json::Value = serde_json::from_slice(&prepared.body).unwrap();
        assert_eq!(value["model"], "gpt-4o");
        assert_eq!(value["messages"][0]["role"], "system");
        assert_eq!(value["messages"][0]["content"], "Be terse");
        assert_eq!(value["messages"][1]["role"], "user");
        assert_eq!(value["max_tokens"], 64);
        assert_eq!(value["stream"], true);
    }

    #[test]
    fn custom_dual_anthropic_route_uses_native_messages_endpoint() {
        let registry = ProviderRegistry::new();
        let body = Bytes::from(
            r#"{"model":"claude-sonnet-4","messages":[{"role":"user","content":"Hi"}]}"#,
        );
        let channel = Channel {
            name: "c".to_string(),
            provider_type: ProviderType::CustomDual,
            base_url: "https://api.example.com/v1".to_string(),
            api_key: "key".to_string(),
            anthropic_base_url: Some("https://api.example.com/anthropic".to_string()),
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };
        let headers = HeaderMap::new();

        let prepared = prepare_request(
            &registry,
            &channel,
            RouteKind::Anthropic,
            &channel.base_url,
            "/v1/messages",
            None,
            &headers,
            &body,
        )
        .unwrap();

        assert_eq!(
            prepared.url.as_str(),
            "https://api.example.com/anthropic/v1/messages"
        );
        assert_eq!(prepared.body, body);
        assert_eq!(prepared.headers.get("x-api-key").unwrap(), "key");
        assert_eq!(
            prepared
                .headers
                .get("anthropic-version")
                .unwrap()
                .to_str()
                .unwrap(),
            "2023-06-01"
        );
        assert!(prepared.headers.get("authorization").is_none());
    }

    #[test]
    fn custom_dual_openai_route_uses_openai_auth_header() {
        let registry = ProviderRegistry::new();
        let channel = Channel {
            name: "c".to_string(),
            provider_type: ProviderType::CustomDual,
            base_url: "https://api.example.com/v1".to_string(),
            api_key: "key".to_string(),
            anthropic_base_url: Some("https://api.example.com/anthropic".to_string()),
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };
        let headers = HeaderMap::new();

        let prepared = prepare_request(
            &registry,
            &channel,
            RouteKind::Openai,
            &channel.base_url,
            "/v1/chat/completions",
            None,
            &headers,
            &Bytes::from("{}"),
        )
        .unwrap();

        assert_eq!(
            prepared.url.as_str(),
            "https://api.example.com/v1/chat/completions"
        );
        assert_eq!(prepared.headers.get("authorization").unwrap(), "Bearer key");
        assert!(prepared.headers.get("x-api-key").is_none());
    }

    #[test]
    fn sets_anthropic_auth_header() {
        let registry = ProviderRegistry::new();
        let channel = Channel {
            name: "c".to_string(),
            provider_type: ProviderType::Anthropic,
            base_url: "https://example.com".to_string(),
            api_key: "key".to_string(),
            anthropic_base_url: None,
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };
        let headers = HeaderMap::new();
        let prepared = prepare_request(
            &registry,
            &channel,
            RouteKind::Anthropic,
            &channel.base_url,
            "/v1/messages",
            None,
            &headers,
            &Bytes::from("{}"),
        )
        .unwrap();
        assert!(prepared.headers.get("x-api-key").is_some());
        assert_eq!(
            prepared.headers.get("anthropic-version").unwrap(),
            "2023-06-01"
        );
    }

    #[test]
    fn dual_protocol_adapter_switches_base_url() {
        let adapter = DualProtocolAdapter::new();

        // Case 1: OpenAI route with OpenAI base_url -> keeps as is
        // base: https://api.minimax.io/v1
        // route: OpenAI
        // resolve: keeps https://api.minimax.io/v1
        // map_path: returns suffix "/v1/chat/completions" (OpenAiAdapter behavior)
        let url = adapter.map_path(
            RouteKind::Openai,
            "https://api.minimax.io/v1",
            "/v1/chat/completions",
        );
        assert_eq!(url, "/v1/chat/completions");

        // Case 2: Anthropic route with OpenAI base_url -> switches to /anthropic
        // base: https://api.minimax.io/v1
        // route: Anthropic
        // resolve: https://api.minimax.io/anthropic
        // map_path: returns absolute URL
        let url = adapter.map_path(
            RouteKind::Anthropic,
            "https://api.minimax.io/v1",
            "/v1/messages",
        );
        assert_eq!(url, "https://api.minimax.io/anthropic/v1/messages");

        // Case 3: OpenAI route with Anthropic base_url -> switches to /v1
        // base: https://api.minimax.io/anthropic
        // route: OpenAI
        // resolve: https://api.minimax.io/v1
        // map_path: returns absolute URL
        let url = adapter.map_path(
            RouteKind::Openai,
            "https://api.minimax.io/anthropic",
            "/v1/chat/completions",
        );
        // Note: v1 deduplication should happen here
        assert_eq!(url, "https://api.minimax.io/v1/chat/completions");

        // Case 4: Deepseek style (no v1 in base) -> Anthropic route
        // base: https://api.deepseek.com
        // route: Anthropic
        // resolve: https://api.deepseek.com/anthropic
        // map_path: returns absolute URL
        let url = adapter.map_path(
            RouteKind::Anthropic,
            "https://api.deepseek.com",
            "/v1/messages",
        );
        assert_eq!(url, "https://api.deepseek.com/anthropic/v1/messages");

        // Case 5: Deepseek style (no v1 in base) -> OpenAI route
        // base: https://api.deepseek.com
        // route: OpenAI
        // resolve: https://api.deepseek.com (no change)
        // map_path: returns suffix
        let url = adapter.map_path(
            RouteKind::Openai,
            "https://api.deepseek.com",
            "/v1/chat/completions",
        );
        assert_eq!(url, "/v1/chat/completions");
    }

    #[test]
    fn sets_anthropic_default_version() {
        let registry = ProviderRegistry::new();
        let channel = Channel {
            name: "c".to_string(),
            provider_type: ProviderType::Anthropic,
            base_url: "https://example.com".to_string(),
            api_key: "key".to_string(),
            anthropic_base_url: None,
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };
        let headers = HeaderMap::new();
        let prepared = prepare_request(
            &registry,
            &channel,
            RouteKind::Anthropic,
            &channel.base_url,
            "/v1/messages",
            None,
            &headers,
            &Bytes::from("{}"),
        )
        .unwrap();
        assert_eq!(
            prepared
                .headers
                .get("anthropic-version")
                .unwrap()
                .to_str()
                .unwrap(),
            "2023-06-01"
        );
    }

    #[test]
    fn sets_gemini_auth_header() {
        let registry = ProviderRegistry::new();
        let channel = Channel {
            name: "c".to_string(),
            provider_type: ProviderType::Gemini,
            base_url: "https://example.com".to_string(),
            api_key: "key".to_string(),
            anthropic_base_url: None,
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };
        let headers = HeaderMap::new();
        let prepared = prepare_request(
            &registry,
            &channel,
            RouteKind::Openai,
            &channel.base_url,
            "/v1/chat/completions",
            None,
            &headers,
            &Bytes::from("{}"),
        )
        .unwrap();
        assert_eq!(prepared.headers.get("authorization").unwrap(), "Bearer key");
    }

    #[test]
    fn gemini_base_url_without_openai_prefix_targets_openai_compat_path() {
        let registry = ProviderRegistry::new();
        let channel = Channel {
            name: "c".to_string(),
            provider_type: ProviderType::Gemini,
            base_url: "https://generativelanguage.googleapis.com/v1beta".to_string(),
            api_key: "key".to_string(),
            anthropic_base_url: None,
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };
        let headers = HeaderMap::new();
        let prepared = prepare_request(
            &registry,
            &channel,
            RouteKind::Openai,
            &channel.base_url,
            "/v1/chat/completions",
            None,
            &headers,
            &Bytes::from("{}"),
        )
        .unwrap();
        assert_eq!(
            prepared.url.as_str(),
            "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"
        );
    }

    #[test]
    fn gemini_anthropic_route_targets_openai_compat_path() {
        let registry = ProviderRegistry::new();
        let channel = Channel {
            name: "c".to_string(),
            provider_type: ProviderType::Gemini,
            base_url: "https://generativelanguage.googleapis.com/v1beta".to_string(),
            api_key: "key".to_string(),
            anthropic_base_url: None,
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };
        let headers = HeaderMap::new();
        let prepared = prepare_request(
            &registry,
            &channel,
            RouteKind::Anthropic,
            &channel.base_url,
            "/v1/messages",
            Some("beta=true"),
            &headers,
            &Bytes::from("{}"),
        )
        .unwrap();
        assert_eq!(
            prepared.url.as_str(),
            "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"
        );
        assert_eq!(prepared.headers.get("authorization").unwrap(), "Bearer key");
    }

    #[test]
    fn gemini_stream_requests_enable_usage_chunks() {
        let registry = ProviderRegistry::new();
        let channel = Channel {
            name: "c".to_string(),
            provider_type: ProviderType::Gemini,
            base_url: "https://generativelanguage.googleapis.com/v1beta".to_string(),
            api_key: "key".to_string(),
            anthropic_base_url: None,
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };
        let headers = HeaderMap::new();
        let body = Bytes::from(
            r#"{"model":"gemini-3.1-pro-preview","messages":[{"role":"user","content":"hi"}],"stream":true}"#,
        );

        let prepared = prepare_request(
            &registry,
            &channel,
            RouteKind::Anthropic,
            &channel.base_url,
            "/v1/messages",
            Some("beta=true"),
            &headers,
            &body,
        )
        .unwrap();

        let value: serde_json::Value = serde_json::from_slice(&prepared.body).unwrap();
        assert_eq!(value["stream"], true);
        assert_eq!(value["stream_options"]["include_usage"], true);
    }

    #[test]
    fn openai_stream_requests_enable_usage_chunks() {
        // Regression: openai-type channels (e.g. Qwen/DashScope) recorded 0 tokens
        // on streamed responses because `include_usage` was never injected.
        let registry = ProviderRegistry::new();
        let channel = Channel {
            name: "qwen".to_string(),
            provider_type: ProviderType::Openai,
            base_url: "https://dashscope.example.com/compatible-mode/v1".to_string(),
            api_key: "key".to_string(),
            anthropic_base_url: None,
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };
        let headers = HeaderMap::new();
        let body = Bytes::from(
            r#"{"model":"qwen3.8-max-preview","messages":[{"role":"user","content":"hi"}],"stream":true}"#,
        );

        let prepared = prepare_request(
            &registry,
            &channel,
            RouteKind::Openai,
            &channel.base_url,
            "/v1/chat/completions",
            None,
            &headers,
            &body,
        )
        .unwrap();

        let value: serde_json::Value = serde_json::from_slice(&prepared.body).unwrap();
        assert_eq!(value["stream"], true);
        assert_eq!(value["stream_options"]["include_usage"], true);
    }

    #[test]
    fn openai_non_stream_requests_leave_body_untouched() {
        let registry = ProviderRegistry::new();
        let channel = Channel {
            name: "qwen".to_string(),
            provider_type: ProviderType::Openai,
            base_url: "https://dashscope.example.com/compatible-mode/v1".to_string(),
            api_key: "key".to_string(),
            anthropic_base_url: None,
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };
        let headers = HeaderMap::new();
        let body = Bytes::from(
            r#"{"model":"qwen3.8-max-preview","messages":[{"role":"user","content":"hi"}]}"#,
        );

        let prepared = prepare_request(
            &registry,
            &channel,
            RouteKind::Openai,
            &channel.base_url,
            "/v1/chat/completions",
            None,
            &headers,
            &body,
        )
        .unwrap();

        let value: serde_json::Value = serde_json::from_slice(&prepared.body).unwrap();
        // Non-streaming responses carry usage in the full body, so no injection.
        assert!(value.get("stream_options").is_none());
    }

    #[test]
    fn custom_dual_anthropic_route_does_not_inject_stream_options() {
        // Anthropic passthrough bodies must not gain OpenAI-only `stream_options`.
        let registry = ProviderRegistry::new();
        let channel = Channel {
            name: "aggregator".to_string(),
            provider_type: ProviderType::CustomDual,
            base_url: "https://agg.example.com/v1".to_string(),
            api_key: "key".to_string(),
            anthropic_base_url: Some("https://agg.example.com/anthropic".to_string()),
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };
        let headers = HeaderMap::new();
        let body = Bytes::from(
            r#"{"model":"claude-3","messages":[{"role":"user","content":"hi"}],"stream":true}"#,
        );

        let prepared = prepare_request(
            &registry,
            &channel,
            RouteKind::Anthropic,
            channel.anthropic_base_url.as_deref().unwrap(),
            "/v1/messages",
            None,
            &headers,
            &body,
        )
        .unwrap();

        let value: serde_json::Value = serde_json::from_slice(&prepared.body).unwrap();
        assert!(value.get("stream_options").is_none());
    }

    #[test]
    fn gemini_native_strips_openai_base_and_injects_google_api_key() {
        let registry = ProviderRegistry::new();
        let channel = Channel {
            name: "gemini".to_string(),
            provider_type: ProviderType::Gemini,
            base_url: "https://generativelanguage.googleapis.com/v1beta/openai/".to_string(),
            api_key: "gemini-key".to_string(),
            anthropic_base_url: None,
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };
        let headers = HeaderMap::new();
        let body = Bytes::from_static(br#"{"contents":[]}"#);

        let prepared = prepare_request(
            &registry,
            &channel,
            RouteKind::GeminiNative,
            &channel.base_url,
            "/gemini/v1beta/models/gemini-test:generateContent",
            Some("alt=sse"),
            &headers,
            &body,
        )
        .unwrap();

        assert_eq!(
            prepared.url.as_str(),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-test:generateContent?alt=sse"
        );
        assert_eq!(prepared.body, body);
        assert_eq!(
            prepared
                .headers
                .get("x-goog-api-key")
                .and_then(|value| value.to_str().ok()),
            Some("gemini-key")
        );
        assert!(!prepared.headers.contains_key("authorization"));
    }

    #[test]
    fn gemini_native_model_map_rewrites_only_path_model() {
        let registry = ProviderRegistry::new();
        let mut model_map = HashMap::new();
        model_map.insert("apex-gemini".to_string(), "gemini-test".to_string());
        let channel = Channel {
            name: "gemini".to_string(),
            provider_type: ProviderType::Gemini,
            base_url: "https://generativelanguage.googleapis.com/v1beta".to_string(),
            api_key: "gemini-key".to_string(),
            anthropic_base_url: None,
            responses_base_url: None,
            headers: None,
            model_map: Some(model_map),
            models: None,
            timeouts: None,
            pricing: None,
        };
        let headers = HeaderMap::new();
        let body = Bytes::from_static(br#"{"contents":[],"model":"leave-alone"}"#);

        let prepared = prepare_request(
            &registry,
            &channel,
            RouteKind::GeminiNative,
            &channel.base_url,
            "/gemini/v1beta/models/apex-gemini:generateContent",
            None,
            &headers,
            &body,
        )
        .unwrap();

        assert_eq!(
            prepared.url.as_str(),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-test:generateContent"
        );
        assert_eq!(prepared.body, body);
    }

    #[test]
    fn gemini_native_upload_targets_upload_root_when_base_has_v1beta() {
        let registry = ProviderRegistry::new();
        let channel = Channel {
            name: "gemini".to_string(),
            provider_type: ProviderType::Gemini,
            base_url: "https://generativelanguage.googleapis.com/v1beta/openai".to_string(),
            api_key: "gemini-key".to_string(),
            anthropic_base_url: None,
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };
        let headers = HeaderMap::new();
        let prepared = prepare_request(
            &registry,
            &channel,
            RouteKind::GeminiNative,
            &channel.base_url,
            "/gemini/upload/v1beta/fileSearchStores/store-1:uploadToFileSearchStore",
            None,
            &headers,
            &Bytes::from_static(b"upload-body"),
        )
        .unwrap();

        assert_eq!(
            prepared.url.as_str(),
            "https://generativelanguage.googleapis.com/upload/v1beta/fileSearchStores/store-1:uploadToFileSearchStore"
        );
    }

    #[test]
    fn openrouter_anthropic_route_uses_native_messages_endpoint() {
        let registry = ProviderRegistry::new();
        let body = Bytes::from(
            r#"{"model":"anthropic/claude-sonnet-4","messages":[{"role":"user","content":"Hi"}]}"#,
        );
        let channel = Channel {
            name: "c".to_string(),
            provider_type: ProviderType::Openrouter,
            base_url: "https://openrouter.ai/api/v1".to_string(),
            api_key: "key".to_string(),
            anthropic_base_url: Some("https://openrouter.ai/api".to_string()),
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };
        let headers = HeaderMap::new();

        let prepared = prepare_request(
            &registry,
            &channel,
            RouteKind::Anthropic,
            &channel.base_url,
            "/v1/messages",
            None,
            &headers,
            &body,
        )
        .unwrap();

        assert_eq!(
            prepared.url.as_str(),
            "https://openrouter.ai/api/v1/messages"
        );
        assert_eq!(prepared.body, body);
        assert_eq!(prepared.headers.get("authorization").unwrap(), "Bearer key");
        assert_eq!(
            prepared
                .headers
                .get("anthropic-version")
                .unwrap()
                .to_str()
                .unwrap(),
            "2023-06-01"
        );
    }

    #[test]
    fn openrouter_openai_route_keeps_openai_base_url() {
        let registry = ProviderRegistry::new();
        let channel = Channel {
            name: "c".to_string(),
            provider_type: ProviderType::Openrouter,
            base_url: "https://openrouter.ai/api/v1".to_string(),
            api_key: "key".to_string(),
            anthropic_base_url: Some("https://openrouter.ai/api".to_string()),
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };
        let headers = HeaderMap::new();

        let prepared = prepare_request(
            &registry,
            &channel,
            RouteKind::Openai,
            &channel.base_url,
            "/v1/chat/completions",
            None,
            &headers,
            &Bytes::from("{}"),
        )
        .unwrap();

        assert_eq!(
            prepared.url.as_str(),
            "https://openrouter.ai/api/v1/chat/completions"
        );
    }

    #[test]
    fn zai_openai_route_uses_single_base_url_and_bearer_auth() {
        let registry = ProviderRegistry::new();
        let channel = Channel {
            name: "c".to_string(),
            provider_type: ProviderType::Zai,
            base_url: "https://api.z.ai/api/coding/paas/v4".to_string(),
            api_key: "key".to_string(),
            anthropic_base_url: Some("https://api.z.ai/api/anthropic".to_string()),
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };
        let headers = HeaderMap::new();

        let prepared = prepare_request(
            &registry,
            &channel,
            RouteKind::Openai,
            &channel.base_url,
            "/v1/chat/completions",
            None,
            &headers,
            &Bytes::from("{}"),
        )
        .unwrap();

        assert_eq!(
            prepared.url.as_str(),
            "https://api.z.ai/api/coding/paas/v4/chat/completions"
        );
        assert_eq!(prepared.headers.get("authorization").unwrap(), "Bearer key");
        assert!(prepared.headers.get("x-api-key").is_none());
    }

    #[test]
    fn zai_anthropic_route_uses_native_messages_endpoint() {
        let registry = ProviderRegistry::new();
        let body = Bytes::from(
            r#"{"model":"glm-4.6","max_tokens":32,"messages":[{"role":"user","content":"Hi"}]}"#,
        );
        let channel = Channel {
            name: "c".to_string(),
            provider_type: ProviderType::Zai,
            base_url: "https://api.z.ai/api/coding/paas/v4".to_string(),
            api_key: "key".to_string(),
            anthropic_base_url: Some("https://api.z.ai/api/anthropic".to_string()),
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };
        let headers = HeaderMap::new();

        let prepared = prepare_request(
            &registry,
            &channel,
            RouteKind::Anthropic,
            &channel.base_url,
            "/v1/messages",
            None,
            &headers,
            &body,
        )
        .unwrap();

        assert_eq!(
            prepared.url.as_str(),
            "https://api.z.ai/api/anthropic/v1/messages"
        );
        assert_eq!(prepared.body, body);
        assert_eq!(prepared.headers.get("x-api-key").unwrap(), "key");
        assert_eq!(
            prepared
                .headers
                .get("anthropic-version")
                .unwrap()
                .to_str()
                .unwrap(),
            "2023-06-01"
        );
        assert!(prepared.headers.get("authorization").is_none());
    }

    #[test]
    fn ollama_anthropic_route_uses_native_messages_endpoint() {
        let registry = ProviderRegistry::new();
        let body =
            Bytes::from(r#"{"model":"llama3.2","messages":[{"role":"user","content":"Hi"}]}"#);
        let channel = Channel {
            name: "c".to_string(),
            provider_type: ProviderType::Ollama,
            base_url: "http://localhost:11434".to_string(),
            api_key: "key".to_string(),
            anthropic_base_url: Some("http://localhost:11434".to_string()),
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };
        let headers = HeaderMap::new();

        let prepared = prepare_request(
            &registry,
            &channel,
            RouteKind::Anthropic,
            &channel.base_url,
            "/v1/messages",
            None,
            &headers,
            &body,
        )
        .unwrap();

        assert_eq!(prepared.url.as_str(), "http://localhost:11434/v1/messages");
        assert_eq!(prepared.body, body);
        assert_eq!(prepared.headers.get("x-api-key").unwrap(), "key");
        assert_eq!(
            prepared
                .headers
                .get("anthropic-version")
                .unwrap()
                .to_str()
                .unwrap(),
            "2023-06-01"
        );
    }

    #[test]
    fn ollama_openai_route_keeps_native_chat_completions_endpoint() {
        let registry = ProviderRegistry::new();
        let channel = Channel {
            name: "c".to_string(),
            provider_type: ProviderType::Ollama,
            base_url: "http://localhost:11434".to_string(),
            api_key: "key".to_string(),
            anthropic_base_url: Some("http://localhost:11434".to_string()),
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };
        let headers = HeaderMap::new();

        let prepared = prepare_request(
            &registry,
            &channel,
            RouteKind::Openai,
            &channel.base_url,
            "/v1/chat/completions",
            None,
            &headers,
            &Bytes::from("{}"),
        )
        .unwrap();

        assert_eq!(
            prepared.url.as_str(),
            "http://localhost:11434/v1/chat/completions"
        );
        assert_eq!(prepared.headers.get("authorization").unwrap(), "Bearer key");
    }

    #[test]
    fn apply_bearer_auth_skips_empty() {
        let mut headers = HeaderMap::new();
        apply_bearer_auth(&mut headers, "", "authorization");
        assert!(headers.get("authorization").is_none());
    }

    #[test]
    fn build_headers_filters_gateway_headers() {
        let mut headers = HeaderMap::new();
        headers.insert("x-api-key", HeaderValue::from_static("a"));
        headers.insert("authorization", HeaderValue::from_static("b"));
        headers.insert("content-type", HeaderValue::from_static("application/json"));
        let channel = Channel {
            name: "c".to_string(),
            provider_type: ProviderType::Openai,
            base_url: "https://example.com".to_string(),
            api_key: "".to_string(),
            anthropic_base_url: None,
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };
        let merged = build_headers(&headers, &channel);
        assert!(merged.get("x-api-key").is_none());
        assert!(merged.get("authorization").is_none());
        assert!(merged.get("content-type").is_some());
    }

    #[test]
    fn build_headers_merges_channel_headers() {
        let headers = HeaderMap::new();
        let mut extra = HashMap::new();
        extra.insert("x-extra".to_string(), "1".to_string());
        let channel = Channel {
            name: "c".to_string(),
            provider_type: ProviderType::Openai,
            base_url: "https://example.com".to_string(),
            api_key: "".to_string(),
            anthropic_base_url: None,
            responses_base_url: None,
            headers: Some(extra),
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };
        let merged = build_headers(&headers, &channel);
        assert_eq!(merged.get("x-extra").unwrap(), "1");
    }

    #[test]
    fn build_url_deduplicates_v1() {
        let url = build_url("https://api.example.com/v1", "v1/chat/completions", None).unwrap();
        assert_eq!(url.as_str(), "https://api.example.com/v1/chat/completions");

        let url = build_url("https://api.example.com/v1/", "v1/chat/completions", None).unwrap();
        assert_eq!(url.as_str(), "https://api.example.com/v1/chat/completions");

        let url = build_url("https://api.example.com", "v1/chat/completions", None).unwrap();
        assert_eq!(url.as_str(), "https://api.example.com/v1/chat/completions");
    }

    #[test]
    fn openai_route_strips_v1_when_base_url_ends_with_other_version() {
        let registry = ProviderRegistry::new();
        let headers = HeaderMap::new();

        for base_url in [
            "https://tokenhub-intl.tencentcloudmaas.com/plan/v3/",
            "https://tokenhub-intl.tencentcloudmaas.com/plan/v3",
            "https://qianfan.baidubce.com/v2",
            "https://ark.cn-beijing.volces.com/api/v3/",
            "https://api.example.com/V2/",
            "https://api.example.com/api/v1beta/",
        ] {
            let channel = Channel {
                name: "c".to_string(),
                provider_type: ProviderType::Openai,
                base_url: base_url.to_string(),
                api_key: "key".to_string(),
                anthropic_base_url: None,
                responses_base_url: None,
                headers: None,
                model_map: None,
                models: None,
                timeouts: None,
                pricing: None,
            };

            let expected_base = base_url.trim_end_matches('/');
            for (in_path, expected_suffix) in [
                ("/v1/chat/completions", "chat/completions"),
                ("/v1/models", "models"),
                ("/v1/embeddings", "embeddings"),
                ("/v1/completions", "completions"),
                ("/v1/responses", "responses"),
                ("/chat/completions", "chat/completions"),
            ] {
                let prepared = prepare_request(
                    &registry,
                    &channel,
                    RouteKind::Openai,
                    &channel.base_url,
                    in_path,
                    None,
                    &headers,
                    &Bytes::from("{}"),
                )
                .unwrap();
                assert_eq!(
                    prepared.url.as_str(),
                    format!("{expected_base}/{expected_suffix}"),
                    "base_url={base_url} in_path={in_path}"
                );
            }
        }
    }

    #[test]
    fn openai_route_keeps_v1_for_non_version_base_url_segments() {
        let registry = ProviderRegistry::new();
        let headers = HeaderMap::new();

        for base_url in [
            "https://api.deepseek.com",
            "https://gateway.example.com/openai",
            "https://gateway.example.com/tenants/v8f9a2b1c",
            "https://gateway.example.com/version1",
        ] {
            let channel = Channel {
                name: "c".to_string(),
                provider_type: ProviderType::Openai,
                base_url: base_url.to_string(),
                api_key: "key".to_string(),
                anthropic_base_url: None,
                responses_base_url: None,
                headers: None,
                model_map: None,
                models: None,
                timeouts: None,
                pricing: None,
            };
            let prepared = prepare_request(
                &registry,
                &channel,
                RouteKind::Openai,
                &channel.base_url,
                "/v1/chat/completions",
                None,
                &headers,
                &Bytes::from("{}"),
            )
            .unwrap();
            assert_eq!(
                prepared.url.as_str(),
                format!("{}/v1/chat/completions", base_url.trim_end_matches('/')),
                "base_url={base_url}"
            );
        }
    }

    #[test]
    fn build_url_adds_query() {
        let url = build_url("https://example.com", "/v1/models", Some("a=b")).unwrap();
        assert_eq!(url.as_str(), "https://example.com/v1/models?a=b");

        let url = build_url(
            "https://tokenhub-intl.tencentcloudmaas.com/plan/v3/",
            "/v1/models",
            Some("a=b"),
        )
        .unwrap();
        assert_eq!(
            url.as_str(),
            "https://tokenhub-intl.tencentcloudmaas.com/plan/v3/models?a=b"
        );
    }

    #[test]
    fn api_version_segment_classifier_covers_boundaries_and_anthropic_protocol_scope() {
        for valid in [
            "v1", "v2", "v3", "v4", "v10", "V3", "v1.0", "v2.1", "v1alpha", "v1alpha1", "v1beta",
            "v1-beta2", "v2_rc1",
        ] {
            assert!(is_api_version_segment(valid), "expected valid: {valid}");
        }
        for invalid in [
            "",
            "v",
            "V",
            "v1.",
            "v1.2.3",
            "v1-beta-2",
            "v1betaX",
            "v8f9a2b1c",
            "version1",
            "openai",
            "anthropic",
        ] {
            assert!(
                !is_api_version_segment(invalid),
                "expected invalid: {invalid}"
            );
        }

        // Anthropic native protocol only deduplicates /v1, keeping /v1/messages under non-v1 prefixes.
        let url = build_url_for_route(
            RouteKind::Anthropic,
            "https://proxy.example.com/v2",
            "v1/messages",
            None,
        )
        .unwrap();
        assert_eq!(url.as_str(), "https://proxy.example.com/v2/v1/messages");
    }

    #[test]
    fn registry_respects_protocol_override() {
        let registry = ProviderRegistry::new();
        let channel = Channel {
            name: "c".to_string(),
            provider_type: ProviderType::Minimax, // Usually uses DefaultAdapter
            base_url: "https://api.minimax.io/anthropic".to_string(),
            api_key: "key".to_string(),
            anthropic_base_url: None,
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };
        let headers = HeaderMap::new();
        let prepared = prepare_request(
            &registry,
            &channel,
            RouteKind::Anthropic, // Incoming request is Anthropic
            &channel.base_url,
            "/v1/messages",
            None,
            &headers,
            &Bytes::from("{}"),
        )
        .unwrap();

        // Should use AnthropicAdapter which sets x-api-key
        assert!(prepared.headers.get("x-api-key").is_some());
        // DefaultAdapter would set Authorization
        assert!(prepared.headers.get("authorization").is_none());
        // Path should not be remapped to chat/completions
        assert!(prepared.url.as_str().contains("/v1/messages"));
    }

    #[test]
    fn build_headers_strips_sensitive_and_proxy_headers() {
        let mut inbound = HeaderMap::new();
        for (k, v) in [
            ("cookie", "apex_cp_session=secret"),
            ("proxy-authorization", "Basic abc"),
            ("x-goog-api-key", "AIzaSecret"),
            ("x-forwarded-for", "203.0.113.1"),
            ("x-forwarded-proto", "https"),
            ("x-real-ip", "203.0.113.1"),
            ("cf-connecting-ip", "203.0.113.1"),
            ("cf-ray", "abc-SGP"),
            ("cf-visitor", "{\"scheme\":\"https\"}"),
            ("cf-ipcountry", "SG"),
            ("cdn-loop", "cloudflare"),
            ("forwarded", "for=203.0.113.1"),
            ("connection", "keep-alive"),
            ("upgrade", "h2c"),
            ("content-type", "application/json"),
            ("accept", "text/event-stream"),
            ("user-agent", "my-client/1.0"),
        ] {
            inbound.insert(HeaderName::from_static(k), HeaderValue::from_static(v));
        }

        let mut extra = HashMap::new();
        extra.insert("x-custom-upstream".to_string(), "allowed".to_string());
        let channel = Channel {
            name: "c".to_string(),
            provider_type: ProviderType::Openai,
            base_url: "https://api.example.com/v1".to_string(),
            api_key: "sk-upstream".to_string(),
            anthropic_base_url: None,
            responses_base_url: None,
            headers: Some(extra),
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };

        let out = build_headers(&inbound, &channel);
        for blocked in [
            "cookie",
            "proxy-authorization",
            "x-goog-api-key",
            "x-forwarded-for",
            "x-forwarded-proto",
            "x-real-ip",
            "cf-connecting-ip",
            "cf-ray",
            "cf-visitor",
            "cf-ipcountry",
            "cdn-loop",
            "forwarded",
            "connection",
            "upgrade",
        ] {
            assert!(
                out.get(blocked).is_none(),
                "header '{blocked}' must be stripped"
            );
        }
        assert_eq!(out.get("content-type").unwrap(), "application/json");
        assert_eq!(out.get("accept").unwrap(), "text/event-stream");
        assert_eq!(out.get("user-agent").unwrap(), "my-client/1.0");
        assert_eq!(out.get("x-custom-upstream").unwrap(), "allowed");
    }

    #[test]
    fn should_forward_response_header_strips_set_cookie() {
        assert!(!should_forward_response_header(&HeaderName::from_static(
            "set-cookie"
        )));
        assert!(!should_forward_response_header(&HeaderName::from_static(
            "transfer-encoding"
        )));
        assert!(!should_forward_response_header(&HeaderName::from_static(
            "content-length"
        )));
        assert!(should_forward_response_header(&HeaderName::from_static(
            "content-type"
        )));
    }

    #[test]
    fn responses_route_never_injects_stream_options_across_adapters() {
        let registry = ProviderRegistry::new();
        let headers = HeaderMap::new();
        let stream_body = Bytes::from(r#"{"model":"gpt-5","input":"hi","stream":true}"#);

        for (pt, base_url) in [
            (ProviderType::Openai, "https://api.openai.com/v1"),
            (ProviderType::CustomDual, "https://api.example.com/v1"),
            (ProviderType::Openrouter, "https://openrouter.ai/api/v1"),
            (ProviderType::Ollama, "http://localhost:11434"),
            (ProviderType::Deepseek, "https://api.deepseek.com"),
            (ProviderType::Moonshot, "https://api.moonshot.ai/v1"),
            (ProviderType::Minimax, "https://api.minimax.io/v1"),
            (ProviderType::Zai, "https://api.z.ai/api/coding/paas/v4"),
        ] {
            let channel = Channel {
                name: "c".to_string(),
                provider_type: pt.clone(),
                base_url: base_url.to_string(),
                api_key: "sk-test".to_string(),
                anthropic_base_url: None,
                responses_base_url: None,
                headers: None,
                model_map: None,
                models: None,
                timeouts: None,
                pricing: None,
            };
            let prepared = prepare_request(
                &registry,
                &channel,
                RouteKind::OpenaiResponses,
                &channel.base_url,
                "/v1/responses",
                None,
                &headers,
                &stream_body,
            )
            .unwrap();
            let json: serde_json::Value = serde_json::from_slice(&prepared.body).unwrap();
            assert!(
                json.get("stream_options").is_none(),
                "adapter {pt:?} must NOT inject stream_options on /v1/responses"
            );
            assert!(
                prepared.headers.get("authorization").is_some(),
                "adapter {pt:?} must send Bearer Authorization on /v1/responses"
            );
        }
    }

    #[test]
    fn responses_base_url_overrides_and_deepseek_strips_v1() {
        let registry = ProviderRegistry::new();
        let headers = HeaderMap::new();
        let body = Bytes::from(r#"{"model":"glm-5.4","input":"hi"}"#);

        // Z.AI with dedicated responses_base_url
        let zai = Channel {
            name: "zai".to_string(),
            provider_type: ProviderType::Zai,
            base_url: "https://api.z.ai/api/coding/paas/v4".to_string(),
            api_key: "sk-test".to_string(),
            anthropic_base_url: Some("https://api.z.ai/api/anthropic".to_string()),
            responses_base_url: Some("https://api.z.ai/api/v1".to_string()),
            headers: None,
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };
        let prepared = prepare_request(
            &registry,
            &zai,
            RouteKind::OpenaiResponses,
            &zai.base_url,
            "/v1/responses",
            None,
            &headers,
            &body,
        )
        .unwrap();
        assert_eq!(prepared.url.as_str(), "https://api.z.ai/api/v1/responses");

        // DeepSeek without version suffix -> /responses
        let ds = Channel {
            name: "ds".to_string(),
            provider_type: ProviderType::Deepseek,
            base_url: "https://api.deepseek.com".to_string(),
            api_key: "sk-test".to_string(),
            anthropic_base_url: Some("https://api.deepseek.com/anthropic".to_string()),
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };
        let prepared_ds = prepare_request(
            &registry,
            &ds,
            RouteKind::OpenaiResponses,
            &ds.base_url,
            "/v1/responses",
            None,
            &headers,
            &body,
        )
        .unwrap();
        assert_eq!(
            prepared_ds.url.as_str(),
            "https://api.deepseek.com/responses"
        );

        // Volcengine /v3 version dedup -> /api/v3/responses
        let ark = Channel {
            name: "ark".to_string(),
            provider_type: ProviderType::Openai,
            base_url: "https://ark.cn-beijing.volces.com/api/v3".to_string(),
            api_key: "sk-test".to_string(),
            anthropic_base_url: None,
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };
        let prepared_ark = prepare_request(
            &registry,
            &ark,
            RouteKind::OpenaiResponses,
            &ark.base_url,
            "/v1/responses",
            None,
            &headers,
            &body,
        )
        .unwrap();
        assert_eq!(
            prepared_ark.url.as_str(),
            "https://ark.cn-beijing.volces.com/api/v3/responses"
        );
    }

    #[test]
    fn channel_supports_responses_checks_adapter_and_override() {
        let mut anth = Channel {
            name: "anth".to_string(),
            provider_type: ProviderType::Anthropic,
            base_url: "https://api.anthropic.com/v1".to_string(),
            api_key: "k".to_string(),
            anthropic_base_url: None,
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };
        assert!(!channel_supports_responses(&anth));
        anth.responses_base_url = Some("https://proxy.example.com/v1".to_string());
        assert!(channel_supports_responses(&anth));

        let gemini = Channel {
            name: "gem".to_string(),
            provider_type: ProviderType::Gemini,
            base_url: "https://generativelanguage.googleapis.com/v1beta".to_string(),
            api_key: "k".to_string(),
            anthropic_base_url: None,
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        };
        assert!(!channel_supports_responses(&gemini));
    }
}
