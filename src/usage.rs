use crate::database::{Database, ResponseRouteRecord, UsageTelemetry};
use crate::metrics::MetricsState;
use crate::middleware::ratelimit::{QuotaReservation, TeamRateLimiter};
use crate::providers::RouteKind;
use crate::responses_state::ResponseRouteStore;
use anyhow::Result;
use axum::body::{Body, Bytes};
use axum::http::StatusCode;
use axum::response::Response;
use futures::Stream;
use serde_json::Value;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Instant;

/// Captures the upstream `response.id` from a `/v1/responses` stream or JSON
/// body and records the originating channel for stateful follow-up calls.
#[derive(Clone)]
pub struct ResponseRouteHook {
    pub store: Arc<ResponseRouteStore>,
    pub team_id: String,
    pub router: String,
    pub channel: String,
    pub model: String,
    pub session_key: Option<String>,
}

/// Optional per-request timing/attempt context captured on the gateway hot path.
#[derive(Clone, Default)]
pub struct TelemetryContext {
    pub request_start: Option<Instant>,
    pub upstream_model: Option<String>,
    pub attempt_count: u32,
    pub response_route_hook: Option<ResponseRouteHook>,
    /// Skip token/cache usage extraction (for read/cancel sub-resource calls
    /// that echo an already-billed `usage` snapshot).
    pub skip_token_usage: bool,
}

pub struct UsageLogger {
    db: Arc<Database>,
}

impl UsageLogger {
    pub fn new(db: Arc<Database>) -> Self {
        Self { db }
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub fn log(
        &self,
        request_id: Option<&str>,
        team_id: &str,
        router: &str,
        matched_rule: Option<&str>,
        channel: &str,
        model: &str,
        input_tokens: u64,
        output_tokens: u64,
        latency_ms: Option<f64>,
        fallback_triggered: bool,
        client_info: &crate::utils::ClientInfo,
        cache_read_tokens: u64,
        cache_write_tokens: u64,
        req_hash: Option<&str>,
        session_key: Option<&str>,
    ) {
        self.log_with_telemetry(
            request_id,
            team_id,
            router,
            matched_rule,
            channel,
            model,
            input_tokens,
            output_tokens,
            latency_ms,
            fallback_triggered,
            client_info,
            cache_read_tokens,
            cache_write_tokens,
            req_hash,
            session_key,
            &UsageTelemetry::default(),
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn log_with_telemetry(
        &self,
        request_id: Option<&str>,
        team_id: &str,
        router: &str,
        matched_rule: Option<&str>,
        channel: &str,
        model: &str,
        input_tokens: u64,
        output_tokens: u64,
        latency_ms: Option<f64>,
        fallback_triggered: bool,
        client_info: &crate::utils::ClientInfo,
        cache_read_tokens: u64,
        cache_write_tokens: u64,
        req_hash: Option<&str>,
        session_key: Option<&str>,
        telemetry: &UsageTelemetry,
    ) {
        self.db.log_usage_with_telemetry(
            request_id,
            team_id,
            router,
            matched_rule,
            channel,
            model,
            input_tokens as i64,
            output_tokens as i64,
            latency_ms,
            fallback_triggered,
            if fallback_triggered {
                "fallback"
            } else {
                "success"
            },
            Some(200),
            None,
            None,
            None,
            client_info.client.as_deref(),
            client_info.user_agent.as_deref(),
            cache_read_tokens as i64,
            cache_write_tokens as i64,
            req_hash,
            session_key,
            telemetry,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn log_failure_with_telemetry(
        &self,
        request_id: Option<&str>,
        team_id: &str,
        router: &str,
        matched_rule: Option<&str>,
        channel: &str,
        model: &str,
        latency_ms: Option<f64>,
        fallback_triggered: bool,
        status_code: i64,
        error_message: &str,
        provider_trace_id: Option<&str>,
        provider_error_body: Option<&str>,
        client_info: &crate::utils::ClientInfo,
        session_key: Option<&str>,
        telemetry: &UsageTelemetry,
    ) {
        self.db.log_usage_with_telemetry(
            request_id,
            team_id,
            router,
            matched_rule,
            channel,
            model,
            0,
            0,
            latency_ms,
            fallback_triggered,
            if fallback_triggered {
                "fallback_error"
            } else {
                "error"
            },
            Some(status_code),
            Some(error_message),
            provider_trace_id,
            provider_error_body,
            client_info.client.as_deref(),
            client_info.user_agent.as_deref(),
            0,
            0,
            // Failure rows carry no request fingerprint yet; the retry-storm
            // signal that consumes it lands with the detection layer.
            None,
            session_key,
            telemetry,
        );
    }

    pub fn log_gateway_error(&self, route: &str, router: &str) {
        self.db.log_error(route, router);
    }
}

struct UsageTrackerState {
    request_id: Option<String>,
    team_id: String,
    router: String,
    matched_rule: Option<String>,
    channel: String,
    model: String,
    logger: Arc<UsageLogger>,
    metrics: Arc<MetricsState>,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    latency_ms: Option<f64>,
    fallback_triggered: bool,
    client_info: crate::utils::ClientInfo,
    /// One-way fingerprint of the request payload (set post-construction, like
    /// `client_info`). `None` when profiling/hash_requests is off.
    req_hash: Option<String>,
    /// Conversation fingerprint (set post-construction, like `req_hash`). `None`
    /// when the body carries no conversation array.
    session_key: Option<String>,
    accumulated_data: Vec<u8>,
    flushed: bool,
    team_rate_limiter: Option<Arc<TeamRateLimiter>>,
    quota_reservation: Option<Arc<QuotaReservation>>,
    tpm_limit: Option<u32>,
    estimated_tokens: u32,
    is_stream: bool,
    request_start: Option<Instant>,
    first_token_ms: Option<f64>,
    first_sse_event_ms: Option<f64>,
    upstream_model: Option<String>,
    protocol: Option<String>,
    endpoint: Option<String>,
    attempt_count: i64,
    route: RouteKind,
    response_route_hook: Option<ResponseRouteHook>,
    recorded_response_id: Option<String>,
    skip_token_usage: bool,
}

impl UsageTrackerState {
    #[allow(clippy::too_many_arguments)]
    fn new(
        team_id: String,
        request_id: Option<String>,
        router: String,
        matched_rule: Option<String>,
        channel: String,
        model: String,
        logger: Arc<UsageLogger>,
        metrics: Arc<MetricsState>,
        latency_ms: Option<f64>,
        fallback_triggered: bool,
    ) -> Self {
        Self {
            request_id,
            team_id,
            router,
            matched_rule,
            channel,
            model,
            logger,
            metrics,
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            latency_ms,
            fallback_triggered,
            client_info: crate::utils::ClientInfo::default(),
            req_hash: None,
            session_key: None,
            accumulated_data: Vec::new(),
            flushed: false,
            team_rate_limiter: None,
            quota_reservation: None,
            tpm_limit: None,
            estimated_tokens: 0,
            is_stream: false,
            request_start: None,
            first_token_ms: None,
            first_sse_event_ms: None,
            upstream_model: None,
            protocol: None,
            endpoint: None,
            attempt_count: 1,
            route: RouteKind::Openai,
            response_route_hook: None,
            recorded_response_id: None,
            skip_token_usage: false,
        }
    }

    fn build_telemetry(&self) -> UsageTelemetry {
        let total_latency_ms = self
            .request_start
            .map(|start| start.elapsed().as_millis() as f64)
            .or(self.latency_ms);
        let ttft_ms = if self.is_stream {
            self.first_token_ms.or(self.first_sse_event_ms)
        } else {
            None
        };
        UsageTelemetry {
            is_stream: self.is_stream,
            ttft_ms,
            total_latency_ms,
            upstream_model: self.upstream_model.clone(),
            protocol: self.protocol.clone(),
            endpoint: self.endpoint.clone(),
            attempt_count: self.attempt_count.max(1),
        }
    }

    fn process_chunk(&mut self, chunk: &[u8], is_sse: bool) {
        // Buffer at the byte level: network chunk boundaries can fall in the
        // middle of a multi-byte UTF-8 character (common with Chinese content),
        // so decoding each raw chunk as UTF-8 would fail and drop it — losing the
        // trailing `usage` SSE line and recording 0 tokens. Instead we accumulate
        // raw bytes and only decode complete lines (split on '\n', which never
        // bisects a UTF-8 code point).
        if is_sse {
            self.accumulated_data.extend_from_slice(chunk);
            let mut start = 0;
            while let Some(offset) = self.accumulated_data[start..]
                .iter()
                .position(|&b| b == b'\n')
            {
                let line = String::from_utf8_lossy(&self.accumulated_data[start..start + offset])
                    .into_owned();
                self.process_sse_line(&line);
                start += offset + 1;
            }
            if start > 0 {
                self.accumulated_data.drain(0..start);
            }
        }
        // For non-SSE, `wrap_response` reads the full body and parses it directly,
        // so nothing to accumulate here.
    }

    fn process_sse_line(&mut self, line: &str) {
        // The SSE spec strips a single optional space after `data:`. Some upstreams
        // (e.g. DashScope's Anthropic endpoint) omit it and frame lines as
        // `data:{...}` — accept both, otherwise every usage line is silently skipped
        // and we record 0 tokens.
        let Some(rest) = line.strip_prefix("data:") else {
            return;
        };
        let data = rest.strip_prefix(' ').unwrap_or(rest);
        if data.trim() == "[DONE]" {
            return;
        }
        if let Ok(json) = serde_json::from_slice::<Value>(data.as_bytes()) {
            if let Some(start) = self.request_start {
                let is_ping = json.get("type").and_then(|v| v.as_str()) == Some("ping");
                if !is_ping && self.first_sse_event_ms.is_none() {
                    self.first_sse_event_ms = Some(start.elapsed().as_millis() as f64);
                }
                if self.first_token_ms.is_none() && is_meaningful_stream_content(&json) {
                    self.first_token_ms = Some(start.elapsed().as_millis() as f64);
                }
            }
            self.extract_usage(&json);
        }
    }

    fn maybe_record_response_route(&mut self, json: &Value) {
        if self.recorded_response_id.is_some() {
            return;
        }
        let Some(hook) = self.response_route_hook.as_ref() else {
            return;
        };
        let response_id = json
            .get("response")
            .and_then(|r| r.get("id"))
            .and_then(|v| v.as_str())
            .or_else(|| {
                (json.get("object").and_then(|v| v.as_str()) == Some("response"))
                    .then(|| json.get("id").and_then(|v| v.as_str()))
                    .flatten()
            });
        let Some(id) = response_id.filter(|s| !s.is_empty()) else {
            return;
        };
        hook.store.record(ResponseRouteRecord {
            team_id: hook.team_id.clone(),
            response_id: id.to_string(),
            router: hook.router.clone(),
            channel: hook.channel.clone(),
            model: hook.model.clone(),
            session_key: hook.session_key.clone(),
        });
        self.recorded_response_id = Some(id.to_string());
    }

    fn apply_input_output_usage(&mut self, usage: &Value, is_responses: bool) {
        // OpenAI Responses API includes cached tokens inside `input_tokens`
        // (`input_tokens_details.cached_tokens`), whereas Anthropic excludes
        // `cache_read_input_tokens` from `input_tokens`.
        let responses_shape = is_responses || usage.get("input_tokens_details").is_some();
        if responses_shape {
            let cached = usage
                .get("input_tokens_details")
                .and_then(|d| d.get("cached_tokens"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            if let Some(input) = usage.get("input_tokens").and_then(|v| v.as_u64()) {
                self.input_tokens = self.input_tokens.max(input.saturating_sub(cached));
            }
            if cached > 0 {
                self.cache_read_tokens = self.cache_read_tokens.max(cached);
            }
            if let Some(output) = usage.get("output_tokens").and_then(|v| v.as_u64()) {
                self.output_tokens = self.output_tokens.max(output);
            }
            return;
        }

        // Anthropic message_start / message_delta usage.
        if let Some(input) = usage.get("input_tokens").and_then(|v| v.as_u64()) {
            self.input_tokens = self.input_tokens.max(input);
        }
        if let Some(output) = usage.get("output_tokens").and_then(|v| v.as_u64()) {
            self.output_tokens = self.output_tokens.max(output);
        }
        if let Some(cr) = usage
            .get("cache_read_input_tokens")
            .and_then(|v| v.as_u64())
        {
            self.cache_read_tokens = self.cache_read_tokens.max(cr);
        }
        if let Some(cw) = usage
            .get("cache_creation_input_tokens")
            .and_then(|v| v.as_u64())
        {
            self.cache_write_tokens = self.cache_write_tokens.max(cw);
        }
    }

    fn extract_usage(&mut self, json: &Value) {
        self.maybe_record_response_route(json);
        if self.skip_token_usage {
            return;
        }
        let is_responses = matches!(self.route, RouteKind::OpenaiResponses);

        // OpenAI / Generic / Anthropic message_delta / non-streaming Responses API
        if let Some(usage) = json.get("usage") {
            if let Some(prompt) = usage.get("prompt_tokens").and_then(|v| v.as_u64()) {
                // OpenAI-compatible providers count cached tokens *inside* prompt_tokens;
                // peel them out so input_tokens stays "full-price input" and cache is
                // billed separately. Providers report the cached count under different
                // keys: OpenAI/most → prompt_tokens_details.cached_tokens; DeepSeek →
                // prompt_cache_hit_tokens. Take whichever is present.
                let cached = usage
                    .get("prompt_tokens_details")
                    .and_then(|d| d.get("cached_tokens"))
                    .and_then(|v| v.as_u64())
                    .or_else(|| {
                        usage
                            .get("prompt_cache_hit_tokens")
                            .and_then(|v| v.as_u64())
                    })
                    .or_else(|| usage.get("cached_tokens").and_then(|v| v.as_u64()))
                    .unwrap_or(0);
                self.input_tokens = prompt.saturating_sub(cached); // OpenAI sends cumulative or final
                self.cache_read_tokens = cached;
            }
            if let Some(completion) = usage.get("completion_tokens").and_then(|v| v.as_u64()) {
                self.output_tokens = completion;
            }
            self.apply_input_output_usage(usage, is_responses);
        }

        // OpenAI Responses API streaming events (`response.completed`,
        // `response.incomplete`, `response.failed`) carry usage inside `response.usage`.
        if let Some(response_obj) = json.get("response")
            && let Some(usage) = response_obj.get("usage")
        {
            self.apply_input_output_usage(usage, true);
        }

        // Anthropic message_start (usage is inside message object). Same max
        // semantics as message_delta so a value seen in both is not double-counted.
        if let Some(message) = json.get("message")
            && let Some(usage) = message.get("usage")
        {
            self.apply_input_output_usage(usage, false);
        }

        // Gemini native generateContent / streamGenerateContent.
        if let Some(usage) = json.get("usageMetadata") {
            if let Some(input) = usage
                .get("promptTokenCount")
                .or_else(|| usage.get("prompt_token_count"))
                .and_then(|v| v.as_u64())
            {
                // Gemini's promptTokenCount includes cached content; split it out.
                let cached = usage
                    .get("cachedContentTokenCount")
                    .or_else(|| usage.get("cached_content_token_count"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                self.input_tokens = input.saturating_sub(cached);
                self.cache_read_tokens = cached;
            }
            if let Some(output) = usage
                .get("candidatesTokenCount")
                .or_else(|| usage.get("candidates_token_count"))
                .and_then(|v| v.as_u64())
            {
                self.output_tokens = output;
            }
        }
    }

    fn flush(&mut self) {
        if self.flushed {
            return;
        }
        self.flushed = true;

        if self.input_tokens > 0 || self.output_tokens > 0 {
            let model_lower = self.model.to_lowercase();
            self.metrics
                .token_total
                .with_label_values(&[&self.router, &self.channel, &model_lower, "input"])
                .inc_by(self.input_tokens);
            self.metrics
                .token_total
                .with_label_values(&[&self.router, &self.channel, &model_lower, "output"])
                .inc_by(self.output_tokens);
        }

        let actual_tokens = self.input_tokens.saturating_add(self.output_tokens);
        if let Some(reservation) = &self.quota_reservation {
            reservation.reconcile(actual_tokens);
        } else if let Some(limiter) = &self.team_rate_limiter {
            limiter.reconcile_usage(
                &self.team_id,
                self.tpm_limit,
                self.estimated_tokens,
                actual_tokens,
                true,
            );
        }

        let telemetry = self.build_telemetry();
        self.logger.log_with_telemetry(
            self.request_id.as_deref(),
            &self.team_id,
            &self.router,
            self.matched_rule.as_deref(),
            &self.channel,
            &self.model,
            self.input_tokens,
            self.output_tokens,
            self.latency_ms,
            self.fallback_triggered,
            &self.client_info,
            self.cache_read_tokens,
            self.cache_write_tokens,
            self.req_hash.as_deref(),
            self.session_key.as_deref(),
            &telemetry,
        );
    }

    fn flush_failure(&mut self, route: RouteKind, provider_error_body: &str) {
        if self.flushed {
            return;
        }
        self.flushed = true;

        if let Some(reservation) = &self.quota_reservation {
            reservation.refund();
        } else if let Some(limiter) = &self.team_rate_limiter {
            limiter.refund_failed_request(
                &self.team_id,
                self.tpm_limit,
                self.estimated_tokens,
                true,
            );
        }

        self.metrics
            .error_total
            .with_label_values(&[route_label(route), &self.router])
            .inc();
        self.logger
            .log_gateway_error(route_label(route), &self.router);
        let telemetry = self.build_telemetry();
        self.logger.log_failure_with_telemetry(
            self.request_id.as_deref(),
            &self.team_id,
            &self.router,
            self.matched_rule.as_deref(),
            &self.channel,
            &self.model,
            self.latency_ms,
            self.fallback_triggered,
            StatusCode::BAD_GATEWAY.as_u16() as i64,
            UPSTREAM_BODY_ERROR_MESSAGE,
            None,
            Some(provider_error_body),
            &self.client_info,
            self.session_key.as_deref(),
            &telemetry,
        );
    }
}

pub struct UsageStream<S> {
    inner: S,
    state: Arc<Mutex<UsageTrackerState>>,
    route: RouteKind,
    failed: bool,
}

impl<S, E> Stream for UsageStream<S>
where
    S: Stream<Item = Result<Bytes, E>> + Unpin,
    E: std::fmt::Display,
{
    type Item = Result<Bytes, io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.failed {
            return Poll::Ready(None);
        }

        let poll = Pin::new(&mut self.inner).poll_next(cx);
        match poll {
            Poll::Ready(Some(Ok(bytes))) => {
                if let Ok(mut state) = self.state.lock() {
                    state.process_chunk(&bytes, true);
                }
                Poll::Ready(Some(Ok(bytes)))
            }
            Poll::Ready(Some(Err(err))) => {
                if let Ok(mut state) = self.state.lock() {
                    state.flush_failure(self.route, &err.to_string());
                }
                self.failed = true;
                Poll::Ready(Some(Ok(stream_error_event(self.route))))
            }
            Poll::Ready(None) => {
                // Stream finished
                if let Ok(mut state) = self.state.lock() {
                    state.flush();
                }
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

impl<S> Drop for UsageStream<S> {
    fn drop(&mut self) {
        if !self.failed
            && let Ok(mut state) = self.state.lock()
        {
            // Client disconnected mid-stream before Poll::Ready(None); flush
            // accumulated tokens and settle rate-limit reservation once.
            state.flush();
        }
    }
}

pub const UPSTREAM_BODY_ERROR_MESSAGE: &str = "failed to read upstream response body";
const UPSTREAM_BODY_ERROR_HEADER: &str = "x-apex-upstream-body-error";
const UPSTREAM_BODY_ERROR_TIMEOUT: &str = "timeout";
const UPSTREAM_BODY_ERROR_TRANSPORT: &str = "transport";

pub fn is_upstream_body_error_response(response: &Response<Body>) -> bool {
    response.headers().contains_key(UPSTREAM_BODY_ERROR_HEADER)
}

/// Whether re-sending the request could plausibly succeed.
///
/// A body that timed out will time out again on an identical retry, and the
/// upstream has already generated (and billed for) the response it could not
/// deliver in time — so retrying only doubles the cost and the client's wait
/// before the same 502. Transient transport errors are still worth a retry.
pub fn is_upstream_body_error_retryable(response: &Response<Body>) -> bool {
    response
        .headers()
        .get(UPSTREAM_BODY_ERROR_HEADER)
        .and_then(|value| value.to_str().ok())
        != Some(UPSTREAM_BODY_ERROR_TIMEOUT)
}

/// Walks the error chain looking for an I/O timeout raised by the body guards.
fn is_timeout_error(err: &(dyn std::error::Error + 'static)) -> bool {
    let mut current = Some(err);
    while let Some(err) = current {
        if let Some(io_err) = err.downcast_ref::<io::Error>()
            && io_err.kind() == io::ErrorKind::TimedOut
        {
            return true;
        }
        current = err.source();
    }
    false
}

fn is_meaningful_stream_content(json: &Value) -> bool {
    // OpenAI streaming chunk
    if let Some(delta) = json
        .get("choices")
        .and_then(|v| v.as_array())
        .and_then(|arr| arr.first())
        .and_then(|choice| choice.get("delta"))
    {
        if delta
            .get("content")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.is_empty())
        {
            return true;
        }
        if delta
            .get("reasoning_content")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.is_empty())
        {
            return true;
        }
        if delta
            .get("tool_calls")
            .and_then(|v| v.as_array())
            .is_some_and(|arr| !arr.is_empty())
        {
            return true;
        }
    }

    // Anthropic & OpenAI Responses API streaming events
    if let Some(event_type) = json.get("type").and_then(|v| v.as_str()) {
        if event_type == "content_block_delta" {
            return true;
        }
        if event_type == "content_block_start"
            && json
                .get("content_block")
                .and_then(|b| b.get("type"))
                .and_then(|v| v.as_str())
                == Some("tool_use")
        {
            return true;
        }
        if matches!(
            event_type,
            "response.output_text.delta"
                | "response.audio_transcript.delta"
                | "response.function_call_arguments.delta"
                | "response.refusal.delta"
                | "response.reasoning_summary_text.delta"
                | "response.reasoning_text.delta"
                | "response.content_part.delta"
        ) && json
            .get("delta")
            .and_then(|v| v.as_str())
            .is_none_or(|s| !s.is_empty())
        {
            return true;
        }
    }

    // Gemini native streaming chunk
    json.get("candidates")
        .and_then(|v| v.as_array())
        .and_then(|arr| arr.first())
        .and_then(|cand| cand.get("content"))
        .and_then(|c| c.get("parts"))
        .and_then(|p| p.as_array())
        .is_some_and(|arr| !arr.is_empty())
}

fn route_label(route: RouteKind) -> &'static str {
    match route {
        RouteKind::Openai => "openai",
        RouteKind::OpenaiResponses => "openai_responses",
        RouteKind::Anthropic => "anthropic",
        RouteKind::GeminiNative => "gemini_native",
    }
}

fn stream_error_event(route: RouteKind) -> Bytes {
    let body = match route {
        RouteKind::Anthropic | RouteKind::OpenaiResponses => serde_json::json!({
            "type": "error",
            "error": {
                "type": "upstream_body_error",
                "message": UPSTREAM_BODY_ERROR_MESSAGE,
            }
        }),
        RouteKind::GeminiNative => serde_json::json!({
            "error": {
                "code": StatusCode::BAD_GATEWAY.as_u16(),
                "message": UPSTREAM_BODY_ERROR_MESSAGE,
                "status": "UNAVAILABLE",
            }
        }),
        RouteKind::Openai => serde_json::json!({
            "error": {
                "type": "upstream_body_error",
                "message": UPSTREAM_BODY_ERROR_MESSAGE,
            }
        }),
    };

    match route {
        RouteKind::Anthropic | RouteKind::OpenaiResponses => {
            Bytes::from(format!("event: error\ndata: {body}\n\n"))
        }
        RouteKind::Openai | RouteKind::GeminiNative => Bytes::from(format!("data: {body}\n\n")),
    }
}

fn upstream_body_error_response(route: RouteKind, timed_out: bool) -> Response<Body> {
    let body = match route {
        RouteKind::Anthropic => serde_json::json!({
            "type": "error",
            "error": {
                "type": "upstream_body_error",
                "message": UPSTREAM_BODY_ERROR_MESSAGE,
            }
        }),
        RouteKind::GeminiNative => serde_json::json!({
            "error": {
                "code": StatusCode::BAD_GATEWAY.as_u16(),
                "message": UPSTREAM_BODY_ERROR_MESSAGE,
                "status": "UNAVAILABLE",
            }
        }),
        RouteKind::Openai | RouteKind::OpenaiResponses => serde_json::json!({
            "error": {
                "type": "upstream_body_error",
                "message": UPSTREAM_BODY_ERROR_MESSAGE,
            }
        }),
    };
    Response::builder()
        .status(StatusCode::BAD_GATEWAY)
        .header("content-type", "application/json")
        .header(
            UPSTREAM_BODY_ERROR_HEADER,
            if timed_out {
                UPSTREAM_BODY_ERROR_TIMEOUT
            } else {
                UPSTREAM_BODY_ERROR_TRANSPORT
            },
        )
        .body(Body::from(body.to_string()))
        .unwrap()
}

#[allow(clippy::too_many_arguments)]
/// The per-request facts every usage row is attributed to, fixed once routing
/// has been decided.
///
/// These seven values were passed identically to all eight `log_failure` call
/// sites in this module — carrying them once keeps each failure exit to the
/// handful of arguments that actually differ.
pub struct Attribution {
    pub request_id: Option<String>,
    pub team_id: String,
    pub router_name: String,
    pub matched_rule: Option<String>,
    pub model: String,
    pub route_label: &'static str,
    pub endpoint: Option<String>,
    pub client_info: crate::utils::ClientInfo,
    pub session_key: Option<String>,
    pub req_hash: Option<String>,
    pub team_rate_limiter: Option<Arc<TeamRateLimiter>>,
    pub quota_reservation: Option<Arc<QuotaReservation>>,
    pub tpm_limit: Option<u32>,
    pub estimated_tokens: u32,
}

impl Attribution {
    /// Refund any pre-reserved TPM tokens (used when a request fails before
    /// upstream reports usage).
    pub fn refund_reserved_tokens(&self) {
        if let Some(reservation) = &self.quota_reservation {
            reservation.refund();
        } else if let Some(limiter) = &self.team_rate_limiter {
            limiter.refund_failed_request(
                &self.team_id,
                self.tpm_limit,
                self.estimated_tokens,
                true,
            );
        }
    }

    /// Record a request that failed, without deciding how to answer the client.
    #[allow(clippy::too_many_arguments)]
    pub fn log_failure(
        &self,
        logger: &UsageLogger,
        channel: &str,
        latency_ms: Option<f64>,
        fallback_triggered: bool,
        status: StatusCode,
        message: &str,
        provider_trace_id: Option<&str>,
        provider_error_body: Option<&str>,
    ) {
        let telemetry = UsageTelemetry {
            total_latency_ms: latency_ms,
            protocol: Some(self.route_label.to_string()),
            endpoint: self.endpoint.clone(),
            ..UsageTelemetry::default()
        };
        self.log_failure_with_telemetry(
            logger,
            channel,
            latency_ms,
            fallback_triggered,
            status,
            message,
            provider_trace_id,
            provider_error_body,
            &telemetry,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn log_failure_with_telemetry(
        &self,
        logger: &UsageLogger,
        channel: &str,
        latency_ms: Option<f64>,
        fallback_triggered: bool,
        status: StatusCode,
        message: &str,
        provider_trace_id: Option<&str>,
        provider_error_body: Option<&str>,
        telemetry: &UsageTelemetry,
    ) {
        // When a Drop-guarded QuotaReservation is attached, defer refunding until
        // the request actually exits so per-attempt failures during retry/fallback
        // do not double-refund or corrupt a subsequent successful attempt.
        if self.quota_reservation.is_none() {
            self.refund_reserved_tokens();
        }
        logger.log_failure_with_telemetry(
            self.request_id.as_deref(),
            &self.team_id,
            &self.router_name,
            self.matched_rule.as_deref(),
            channel,
            &self.model,
            latency_ms,
            fallback_triggered,
            status.as_u16() as i64,
            message,
            provider_trace_id,
            provider_error_body,
            &self.client_info,
            self.session_key.as_deref(),
            telemetry,
        );
    }
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub async fn wrap_response(
    response: Response<Body>,
    route: RouteKind,
    attribution: &Attribution,
    channel: String,
    logger: Arc<UsageLogger>,
    metrics: Arc<MetricsState>,
    latency_ms: Option<f64>,
    fallback_triggered: bool,
) -> Response<Body> {
    wrap_response_with_telemetry(
        response,
        route,
        attribution,
        channel,
        logger,
        metrics,
        latency_ms,
        fallback_triggered,
        TelemetryContext::default(),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn wrap_response_with_telemetry(
    response: Response<Body>,
    route: RouteKind,
    attribution: &Attribution,
    channel: String,
    logger: Arc<UsageLogger>,
    metrics: Arc<MetricsState>,
    latency_ms: Option<f64>,
    fallback_triggered: bool,
    telemetry: TelemetryContext,
) -> Response<Body> {
    let request_id = attribution.request_id.clone();
    let team_id = attribution.team_id.clone();
    let router = attribution.router_name.clone();
    let matched_rule = attribution.matched_rule.clone();
    let model = attribution.model.clone();
    let client_info = attribution.client_info.clone();
    let request_hash = attribution.req_hash.clone();
    let session_key = attribution.session_key.clone();
    let protocol = Some(route_label(route).to_string());
    let endpoint = attribution.endpoint.clone();
    let attempt_count = telemetry.attempt_count.max(1) as i64;
    let is_sse = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.contains("text/event-stream"))
        .unwrap_or(false);

    let (parts, body) = response.into_parts();

    if is_sse {
        let mut tracker = UsageTrackerState::new(
            team_id,
            request_id,
            router,
            matched_rule,
            channel,
            model,
            logger,
            metrics,
            latency_ms,
            fallback_triggered,
        );
        tracker.client_info = client_info;
        tracker.req_hash = request_hash;
        tracker.session_key = session_key;
        tracker.team_rate_limiter = attribution.team_rate_limiter.clone();
        tracker.quota_reservation = attribution.quota_reservation.clone();
        tracker.tpm_limit = attribution.tpm_limit;
        tracker.estimated_tokens = attribution.estimated_tokens;
        tracker.is_stream = true;
        tracker.request_start = telemetry.request_start;
        tracker.upstream_model = telemetry.upstream_model;
        tracker.protocol = protocol;
        tracker.endpoint = endpoint;
        tracker.attempt_count = attempt_count;
        tracker.route = route;
        tracker.response_route_hook = telemetry.response_route_hook;
        tracker.skip_token_usage = telemetry.skip_token_usage;
        let state = Arc::new(Mutex::new(tracker));
        let stream = body.into_data_stream();
        let usage_stream = UsageStream {
            inner: stream,
            state,
            route,
            failed: false,
        };
        Response::from_parts(parts, Body::from_stream(usage_stream))
    } else {
        // Non-SSE: read full body
        let bytes = match axum::body::to_bytes(body, 10 * 1024 * 1024).await {
            Ok(b) => b,
            Err(err) => {
                tracing::warn!("Failed to read upstream response body: {}", err);
                // Defer refund when a Drop-guarded QuotaReservation is present so
                // retries/fallbacks in process_request do not double-refund.
                if attribution.quota_reservation.is_none() {
                    attribution.refund_reserved_tokens();
                }
                metrics
                    .error_total
                    .with_label_values(&[route_label(route), &router])
                    .inc();
                logger.log_gateway_error(route_label(route), &router);
                let total_latency_ms = telemetry
                    .request_start
                    .map(|start| start.elapsed().as_millis() as f64)
                    .or(latency_ms);
                let fail_telemetry = UsageTelemetry {
                    is_stream: false,
                    ttft_ms: None,
                    total_latency_ms,
                    upstream_model: telemetry.upstream_model,
                    protocol,
                    endpoint,
                    attempt_count,
                };
                logger.log_failure_with_telemetry(
                    request_id.as_deref(),
                    &team_id,
                    &router,
                    matched_rule.as_deref(),
                    &channel,
                    &model,
                    latency_ms,
                    fallback_triggered,
                    StatusCode::BAD_GATEWAY.as_u16() as i64,
                    UPSTREAM_BODY_ERROR_MESSAGE,
                    None,
                    Some(&err.to_string()),
                    &client_info,
                    session_key.as_deref(),
                    &fail_telemetry,
                );
                return upstream_body_error_response(route, is_timeout_error(&err));
            }
        };

        // Process usage
        let mut state = UsageTrackerState::new(
            team_id,
            request_id,
            router,
            matched_rule,
            channel,
            model,
            logger,
            metrics,
            latency_ms,
            fallback_triggered,
        );
        state.client_info = client_info;
        state.req_hash = request_hash;
        state.session_key = session_key;
        state.team_rate_limiter = attribution.team_rate_limiter.clone();
        state.quota_reservation = attribution.quota_reservation.clone();
        state.tpm_limit = attribution.tpm_limit;
        state.estimated_tokens = attribution.estimated_tokens;
        state.is_stream = false;
        state.request_start = telemetry.request_start;
        state.upstream_model = telemetry.upstream_model;
        state.protocol = protocol;
        state.endpoint = endpoint;
        state.attempt_count = attempt_count;
        state.route = route;
        state.response_route_hook = telemetry.response_route_hook;
        state.skip_token_usage = telemetry.skip_token_usage;

        if let Ok(json) = serde_json::from_slice::<Value>(&bytes) {
            state.extract_usage(&json);
            state.flush();
        } else {
            state.flush();
        }

        Response::from_parts(parts, Body::from(bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::Database;
    use tempfile::{TempDir, tempdir};

    async fn body_error(kind: io::ErrorKind) -> axum::Error {
        let body = Body::from_stream(futures::stream::once(async move {
            Err::<Bytes, io::Error>(io::Error::new(kind, "boom"))
        }));
        axum::body::to_bytes(body, 1024)
            .await
            .expect_err("stream error should surface as a body error")
    }

    fn test_attribution() -> Attribution {
        Attribution {
            request_id: Some("req-1".to_string()),
            team_id: "team1".to_string(),
            router_name: "r1".to_string(),
            matched_rule: Some("m1-*".to_string()),
            model: "minimax-m3".to_string(),
            route_label: "openai",
            endpoint: Some("POST /v1/chat/completions".to_string()),
            client_info: crate::utils::ClientInfo::default(),
            session_key: None,
            req_hash: None,
            team_rate_limiter: None,
            quota_reservation: None,
            tpm_limit: None,
            estimated_tokens: 0,
        }
    }

    /// The retry decision hinges on spotting the guard's timeout after axum has
    /// wrapped it, so assert against a real `to_bytes` failure rather than a
    /// hand-built error.

    #[tokio::test]
    async fn body_timeout_is_detected_through_the_axum_error_chain() {
        assert!(is_timeout_error(&body_error(io::ErrorKind::TimedOut).await));
        assert!(!is_timeout_error(
            &body_error(io::ErrorKind::ConnectionReset).await
        ));
    }

    #[tokio::test]
    async fn only_timeouts_suppress_the_retry() {
        assert!(!is_upstream_body_error_retryable(
            &upstream_body_error_response(RouteKind::Anthropic, true)
        ));
        assert!(is_upstream_body_error_retryable(
            &upstream_body_error_response(RouteKind::Anthropic, false)
        ));
        // The marker header must still identify these as body errors either way.
        for timed_out in [true, false] {
            assert!(is_upstream_body_error_response(
                &upstream_body_error_response(RouteKind::Openai, timed_out)
            ));
        }
    }

    fn create_test_metrics() -> Arc<MetricsState> {
        Arc::new(MetricsState::new().unwrap())
    }

    fn create_test_logger() -> (TempDir, Arc<UsageLogger>) {
        let dir = tempdir().unwrap();
        let db = Arc::new(Database::new(Some(dir.path().to_string_lossy().to_string())).unwrap());
        (dir, Arc::new(UsageLogger::new(db)))
    }

    #[test]
    fn test_extract_usage_openai() {
        let (_dir, logger) = create_test_logger();
        let metrics = create_test_metrics();

        let mut tracker = UsageTrackerState::new(
            "team1".to_string(),
            Some("req-1".to_string()),
            "r1".to_string(),
            Some("gpt-*".to_string()),
            "c1".to_string(),
            "m1".to_string(),
            logger,
            metrics,
            Some(42.0),
            false,
        );

        let json = serde_json::json!({
            "usage": {
                "prompt_tokens": 5,
                "completion_tokens": 10
            }
        });

        tracker.extract_usage(&json);
        assert_eq!(tracker.input_tokens, 5);
        assert_eq!(tracker.output_tokens, 10);
    }

    #[test]
    fn test_extract_usage_anthropic_message_start() {
        let (_dir, logger) = create_test_logger();
        let metrics = create_test_metrics();

        let mut tracker = UsageTrackerState::new(
            "team1".to_string(),
            Some("req-1".to_string()),
            "r1".to_string(),
            Some("gpt-*".to_string()),
            "c1".to_string(),
            "m1".to_string(),
            logger,
            metrics,
            Some(42.0),
            false,
        );

        let json = serde_json::json!({
            "type": "message_start",
            "message": {
                "usage": {
                    "input_tokens": 15,
                    "output_tokens": 1
                }
            }
        });

        tracker.extract_usage(&json);
        assert_eq!(tracker.input_tokens, 15);
        assert_eq!(tracker.output_tokens, 1);
    }

    #[test]
    fn anthropic_input_tokens_not_double_counted_across_start_and_delta() {
        let mut t = tracker_for_cache_test();
        // message_start carries a preliminary input count...
        t.extract_usage(&serde_json::json!({
            "type": "message_start",
            "message": { "usage": { "input_tokens": 7, "output_tokens": 0 } }
        }));
        // ...message_delta carries the final (larger) count. Must resolve to 59,
        // not 7 + 59 = 66.
        t.extract_usage(&serde_json::json!({
            "type": "message_delta",
            "usage": { "input_tokens": 59, "output_tokens": 28 }
        }));
        assert_eq!(t.input_tokens, 59);
        assert_eq!(t.output_tokens, 28);
    }

    #[test]
    fn sse_data_lines_without_leading_space_are_parsed() {
        // DashScope's Anthropic endpoint frames SSE as `data:{...}` (no space after
        // the colon), which the parser previously skipped entirely → 0 tokens.
        let mut t = tracker_for_cache_test();
        let stream = concat!(
            "event:message_start\n",
            "data:{\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":7,\"output_tokens\":0}}}\n\n",
            "event:message_delta\n",
            "data:{\"type\":\"message_delta\",\"usage\":{\"input_tokens\":59,\"output_tokens\":28,\"cache_read_input_tokens\":0,\"cache_creation_input_tokens\":0}}\n\n",
            "data:[DONE]\n\n",
        );
        t.process_chunk(stream.as_bytes(), true);
        assert_eq!(t.input_tokens, 59);
        assert_eq!(t.output_tokens, 28);
    }

    fn tracker_for_cache_test() -> UsageTrackerState {
        let (_dir, logger) = create_test_logger();
        UsageTrackerState::new(
            "team1".to_string(),
            Some("req-1".to_string()),
            "r1".to_string(),
            None,
            "c1".to_string(),
            "m1".to_string(),
            logger,
            create_test_metrics(),
            Some(1.0),
            false,
        )
    }

    #[test]
    fn cache_openai_cached_tokens_split_out_of_prompt() {
        let mut t = tracker_for_cache_test();
        // OpenAI: cached is a subset of prompt_tokens → input must exclude it.
        t.extract_usage(&serde_json::json!({
            "usage": {
                "prompt_tokens": 100,
                "completion_tokens": 20,
                "prompt_tokens_details": { "cached_tokens": 30 }
            }
        }));
        assert_eq!(t.input_tokens, 70);
        assert_eq!(t.cache_read_tokens, 30);
        assert_eq!(t.cache_write_tokens, 0);
        assert_eq!(t.output_tokens, 20);
    }

    #[test]
    fn cache_deepseek_hit_tokens_split_out_of_prompt() {
        let mut t = tracker_for_cache_test();
        // DeepSeek reports cache hits as `prompt_cache_hit_tokens` (subset of prompt).
        t.extract_usage(&serde_json::json!({
            "usage": {
                "prompt_tokens": 100,
                "completion_tokens": 20,
                "prompt_cache_hit_tokens": 30,
                "prompt_cache_miss_tokens": 70
            }
        }));
        assert_eq!(t.input_tokens, 70);
        assert_eq!(t.cache_read_tokens, 30);
        assert_eq!(t.output_tokens, 20);
    }

    #[test]
    fn cache_anthropic_tokens_are_separate_from_input() {
        let mut t = tracker_for_cache_test();
        // Anthropic: input_tokens already excludes cache; cache is additive.
        t.extract_usage(&serde_json::json!({
            "usage": {
                "input_tokens": 40,
                "output_tokens": 5,
                "cache_read_input_tokens": 200,
                "cache_creation_input_tokens": 60
            }
        }));
        assert_eq!(t.input_tokens, 40);
        assert_eq!(t.cache_read_tokens, 200);
        assert_eq!(t.cache_write_tokens, 60);
    }

    #[test]
    fn cache_gemini_cached_content_split_out_of_prompt() {
        let mut t = tracker_for_cache_test();
        t.extract_usage(&serde_json::json!({
            "usageMetadata": {
                "promptTokenCount": 100,
                "candidatesTokenCount": 12,
                "cachedContentTokenCount": 25
            }
        }));
        assert_eq!(t.input_tokens, 75);
        assert_eq!(t.cache_read_tokens, 25);
        assert_eq!(t.output_tokens, 12);
    }

    #[test]
    fn test_flush_logs_success_even_without_usage_tokens() {
        let (dir, logger) = create_test_logger();
        let metrics = create_test_metrics();

        let mut tracker = UsageTrackerState::new(
            "team1".to_string(),
            Some("req-1".to_string()),
            "r1".to_string(),
            Some("gemini-*".to_string()),
            "gemini_primary".to_string(),
            "gemini-3.1-pro-preview".to_string(),
            logger,
            metrics,
            Some(42.0),
            false,
        );

        tracker.flush();

        let db = Database::new(Some(dir.path().to_string_lossy().to_string())).unwrap();
        let (records, total) = db
            .get_usage_records(None, None, None, None, None, None, None, 10, 0)
            .unwrap();

        assert_eq!(total, 1);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].status, "success");
        assert_eq!(records[0].channel, "gemini_primary");
        assert_eq!(records[0].model, "gemini-3.1-pro-preview");
        assert_eq!(records[0].input_tokens, 0);
        assert_eq!(records[0].output_tokens, 0);
    }

    #[tokio::test]
    async fn wrap_response_non_sse_body_error_returns_bad_gateway_body() {
        let (dir, logger) = create_test_logger();
        let metrics = create_test_metrics();
        let failing_stream = futures::stream::once(async {
            Err::<Bytes, std::io::Error>(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "response timeout",
            ))
        });
        let response = Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "application/json")
            .body(Body::from_stream(failing_stream))
            .unwrap();

        let wrapped = wrap_response(
            response,
            crate::providers::RouteKind::Openai,
            &test_attribution(),
            "minimax".to_string(),
            logger,
            metrics,
            Some(42.0),
            false,
        )
        .await;

        assert_eq!(wrapped.status(), StatusCode::BAD_GATEWAY);
        let body = axum::body::to_bytes(wrapped.into_body(), 64 * 1024)
            .await
            .unwrap();
        let body_text = String::from_utf8(body.to_vec()).unwrap();
        assert!(body_text.contains("failed to read upstream response body"));

        let db = Database::new(Some(dir.path().to_string_lossy().to_string())).unwrap();
        let (records, total) = db
            .get_usage_records(None, None, None, None, None, None, None, 10, 0)
            .unwrap();
        assert_eq!(total, 1);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].status, "error");
        assert_eq!(records[0].status_code, Some(502));
        assert_eq!(db.get_metrics_summary().unwrap().total_errors, 1);
    }

    #[tokio::test]
    async fn wrap_response_anthropic_body_error_uses_anthropic_error_shape() {
        let (_dir, logger) = create_test_logger();
        let metrics = create_test_metrics();
        let failing_stream = futures::stream::once(async {
            Err::<Bytes, std::io::Error>(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "response timeout",
            ))
        });
        let response = Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "application/json")
            .body(Body::from_stream(failing_stream))
            .unwrap();

        let wrapped = wrap_response(
            response,
            crate::providers::RouteKind::Anthropic,
            &test_attribution(),
            "minimax".to_string(),
            logger,
            metrics,
            Some(42.0),
            false,
        )
        .await;

        assert_eq!(wrapped.status(), StatusCode::BAD_GATEWAY);
        let body = axum::body::to_bytes(wrapped.into_body(), 64 * 1024)
            .await
            .unwrap();
        let body_json: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body_json["type"], "error");
        assert_eq!(body_json["error"]["type"], "upstream_body_error");
        assert_eq!(
            body_json["error"]["message"],
            "failed to read upstream response body"
        );
    }

    #[tokio::test]
    async fn wrap_response_sse_body_error_emits_error_event_and_logs_failure() {
        let (dir, logger) = create_test_logger();
        let metrics = create_test_metrics();
        let failing_stream = futures::stream::once(async {
            Err::<Bytes, std::io::Error>(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "response timeout",
            ))
        });
        let response = Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "text/event-stream")
            .body(Body::from_stream(failing_stream))
            .unwrap();

        let wrapped = wrap_response(
            response,
            crate::providers::RouteKind::Anthropic,
            &test_attribution(),
            "minimax".to_string(),
            logger,
            metrics,
            Some(42.0),
            false,
        )
        .await;

        assert_eq!(wrapped.status(), StatusCode::OK);
        let body = axum::body::to_bytes(wrapped.into_body(), 64 * 1024)
            .await
            .unwrap();
        let body_text = String::from_utf8(body.to_vec()).unwrap();
        assert!(body_text.contains("event: error"));
        assert!(body_text.contains("upstream_body_error"));

        let db = Database::new(Some(dir.path().to_string_lossy().to_string())).unwrap();
        let (records, total) = db
            .get_usage_records(None, None, None, None, None, None, None, 10, 0)
            .unwrap();
        assert_eq!(total, 1);
        assert_eq!(records[0].status, "error");
        assert_eq!(records[0].status_code, Some(502));
        assert_eq!(db.get_metrics_summary().unwrap().total_errors, 1);
    }

    #[test]
    fn test_extract_usage_anthropic_message_delta() {
        let (_dir, logger) = create_test_logger();
        let metrics = create_test_metrics();

        let mut tracker = UsageTrackerState::new(
            "team1".to_string(),
            Some("req-1".to_string()),
            "r1".to_string(),
            Some("gpt-*".to_string()),
            "c1".to_string(),
            "m1".to_string(),
            logger,
            metrics,
            Some(42.0),
            false,
        );

        let json = serde_json::json!({
            "type": "message_delta",
            "usage": {
                "output_tokens": 5
            }
        });

        tracker.extract_usage(&json);
        assert_eq!(tracker.input_tokens, 0);
        assert_eq!(tracker.output_tokens, 5);
    }

    #[test]
    fn test_extract_usage_gemini_native_usage_metadata() {
        let (_dir, logger) = create_test_logger();
        let metrics = create_test_metrics();

        let mut tracker = UsageTrackerState::new(
            "team1".to_string(),
            Some("req-1".to_string()),
            "gemini_native".to_string(),
            Some("gemini-*".to_string()),
            "c1".to_string(),
            "gemini-test".to_string(),
            logger,
            metrics,
            Some(42.0),
            false,
        );

        let json = serde_json::json!({
            "usageMetadata": {
                "promptTokenCount": 11,
                "candidatesTokenCount": 7,
                "totalTokenCount": 18
            }
        });

        tracker.extract_usage(&json);
        assert_eq!(tracker.input_tokens, 11);
        assert_eq!(tracker.output_tokens, 7);
    }

    #[test]
    fn test_extract_usage_gemini_native_snake_case_usage_metadata() {
        let (_dir, logger) = create_test_logger();
        let metrics = create_test_metrics();

        let mut tracker = UsageTrackerState::new(
            "team1".to_string(),
            Some("req-1".to_string()),
            "gemini_native".to_string(),
            Some("gemini-*".to_string()),
            "c1".to_string(),
            "gemini-test".to_string(),
            logger,
            metrics,
            Some(42.0),
            false,
        );

        let json = serde_json::json!({
            "usageMetadata": {
                "prompt_token_count": 13,
                "candidates_token_count": 8,
                "total_token_count": 21
            }
        });

        tracker.extract_usage(&json);
        assert_eq!(tracker.input_tokens, 13);
        assert_eq!(tracker.output_tokens, 8);
    }

    #[test]
    fn test_process_sse_line() {
        let (_dir, logger) = create_test_logger();
        let metrics = create_test_metrics();

        let mut tracker = UsageTrackerState::new(
            "team1".to_string(),
            Some("req-1".to_string()),
            "r1".to_string(),
            Some("gpt-*".to_string()),
            "c1".to_string(),
            "m1".to_string(),
            logger,
            metrics,
            Some(42.0),
            false,
        );

        let line = r#"data: {"usage": {"prompt_tokens": 3, "completion_tokens": 4}}"#;
        tracker.process_sse_line(line);

        assert_eq!(tracker.input_tokens, 3);
        assert_eq!(tracker.output_tokens, 4);
    }

    #[test]
    fn test_process_chunk_sse_partial() {
        let (_dir, logger) = create_test_logger();
        let metrics = create_test_metrics();

        let mut tracker = UsageTrackerState::new(
            "team1".to_string(),
            Some("req-1".to_string()),
            "r1".to_string(),
            Some("gpt-*".to_string()),
            "c1".to_string(),
            "m1".to_string(),
            logger,
            metrics,
            Some(42.0),
            false,
        );

        tracker.process_chunk(b"data: {\"usage\": {\"pro", true);
        tracker.process_chunk(b"mpt_tokens\": 2}}\n\n", true);

        assert_eq!(tracker.input_tokens, 2);
    }

    #[test]
    fn test_process_chunk_sse_multibyte_split() {
        let (_dir, logger) = create_test_logger();
        let metrics = create_test_metrics();

        let mut tracker = UsageTrackerState::new(
            "team1".to_string(),
            Some("req-1".to_string()),
            "r1".to_string(),
            Some("gpt-*".to_string()),
            "c1".to_string(),
            "m1".to_string(),
            logger,
            metrics,
            Some(42.0),
            false,
        );

        // A realistic OpenAI stream: a content delta carrying a Chinese char,
        // then the final chunk carrying usage.
        let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"好\"}}],\"usage\":null}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":54,\"completion_tokens\":26}}\n\n";
        let bytes = sse.as_bytes();
        // Split the network chunk boundary in the MIDDLE of the 3-byte '好'.
        let split = sse.find('好').unwrap() + 1;
        tracker.process_chunk(&bytes[..split], true);
        tracker.process_chunk(&bytes[split..], true);

        assert_eq!(tracker.input_tokens, 54, "input tokens lost");
        assert_eq!(tracker.output_tokens, 26, "output tokens lost");
    }

    #[test]
    fn test_usage_logging_does_not_create_usage_csv() {
        let dir = tempdir().unwrap();
        let db = Arc::new(Database::new(Some(dir.path().to_string_lossy().to_string())).unwrap());
        let logger = UsageLogger::new(db);

        logger.log(
            Some("req-1"),
            "team1",
            "router1",
            Some("gpt-*"),
            "channel1",
            "gpt-4",
            10,
            20,
            Some(12.0),
            false,
            &crate::utils::ClientInfo::default(),
            0,
            0,
            None,
            None,
        );

        assert!(
            !dir.path().join("usage.csv").exists(),
            "usage.csv should not be created anymore"
        );
        assert!(
            dir.path().join("apex.db").exists(),
            "usage should be persisted in SQLite"
        );
    }

    #[test]
    fn usage_stream_flushes_once_on_drop_after_partial_sse() {
        let (dir, logger) = create_test_logger();
        let metrics = create_test_metrics();

        let mut tracker = UsageTrackerState::new(
            "team1".to_string(),
            Some("req-drop".to_string()),
            "r1".to_string(),
            Some("gpt-*".to_string()),
            "c1".to_string(),
            "gpt-4".to_string(),
            logger,
            metrics,
            Some(12.0),
            false,
        );
        tracker.process_chunk(
            b"data: {\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5}}\n\n",
            true,
        );
        let state = Arc::new(Mutex::new(tracker));
        let empty = futures::stream::empty::<Result<Bytes, io::Error>>();
        {
            let _stream = UsageStream {
                inner: empty,
                state: state.clone(),
                route: RouteKind::Openai,
                failed: false,
            };
            // Dropped without polling to completion.
        }
        // Calling flush again must be a no-op (no duplicate row).
        state.lock().unwrap().flush();

        let db = Database::new(Some(dir.path().to_string_lossy().to_string())).unwrap();
        let (records, total) = db
            .get_usage_records(None, None, None, None, None, None, None, 10, 0)
            .unwrap();
        assert_eq!(total, 1);
        assert_eq!(records[0].input_tokens, 10);
        assert_eq!(records[0].output_tokens, 5);
    }

    #[test]
    fn sse_ttft_ignores_ping_and_role_only_chunks() {
        let (dir, logger) = create_test_logger();
        let metrics = create_test_metrics();

        let mut tracker = UsageTrackerState::new(
            "team1".to_string(),
            Some("req-ttft".to_string()),
            "r1".to_string(),
            Some("gpt-*".to_string()),
            "c1".to_string(),
            "gpt-4".to_string(),
            logger,
            metrics,
            Some(10.0),
            false,
        );
        tracker.is_stream = true;
        tracker.request_start = Some(Instant::now() - std::time::Duration::from_millis(50));
        tracker.upstream_model = Some("gpt-4-turbo".to_string());
        tracker.protocol = Some("openai".to_string());
        tracker.endpoint = Some("POST /v1/chat/completions".to_string());
        tracker.attempt_count = 2;

        // Ping and role-only OpenAI chunks should NOT lock in first_token_ms.
        tracker.process_sse_line(r#"data: {"type":"ping"}"#);
        assert!(tracker.first_sse_event_ms.is_none());
        assert!(tracker.first_token_ms.is_none());

        tracker.process_sse_line(r#"data: {"choices":[{"delta":{"role":"assistant"}}]}"#);
        assert!(tracker.first_sse_event_ms.is_some());
        assert!(tracker.first_token_ms.is_none());

        tracker.process_sse_line(r#"data: {"choices":[{"delta":{"content":"hi"}}]}"#);
        assert!(tracker.first_token_ms.is_some());
        let ttft = tracker.first_token_ms.unwrap();

        tracker.process_sse_line(
            r#"data: {"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":8}}"#,
        );
        tracker.flush();

        let db = Database::new(Some(dir.path().to_string_lossy().to_string())).unwrap();
        let (records, _) = db
            .get_usage_records(None, None, None, None, None, None, None, 10, 0)
            .unwrap();
        assert!(records[0].is_stream);
        assert!(records[0].ttft_ms.unwrap() >= ttft);
        assert!(records[0].total_latency_ms.unwrap() >= records[0].ttft_ms.unwrap());
        assert_eq!(records[0].upstream_model.as_deref(), Some("gpt-4-turbo"));
        assert_eq!(records[0].protocol.as_deref(), Some("openai"));
        assert_eq!(
            records[0].endpoint.as_deref(),
            Some("POST /v1/chat/completions")
        );
        assert_eq!(records[0].attempt_count, 2);
    }

    #[test]
    fn anthropic_ttft_captures_content_block_delta_not_message_start() {
        let (_dir, logger) = create_test_logger();
        let metrics = create_test_metrics();

        let mut tracker = UsageTrackerState::new(
            "team1".to_string(),
            Some("req-ant".to_string()),
            "r1".to_string(),
            Some("claude-*".to_string()),
            "c1".to_string(),
            "claude".to_string(),
            logger,
            metrics,
            Some(10.0),
            false,
        );
        tracker.is_stream = true;
        tracker.request_start = Some(Instant::now() - std::time::Duration::from_millis(20));

        tracker.process_sse_line(
            r#"data: {"type":"message_start","message":{"usage":{"input_tokens":5}}}"#,
        );
        assert!(tracker.first_token_ms.is_none());

        tracker.process_sse_line(r#"data: {"type":"content_block_delta","delta":{"text":"ok"}}"#);
        assert!(tracker.first_token_ms.is_some());
    }

    #[test]
    fn responses_api_extracts_streaming_usage_cached_tokens_ttft_and_route_id() {
        let (dir, logger) = create_test_logger();
        let metrics = create_test_metrics();
        let db = Arc::new(Database::new(Some(dir.path().to_string_lossy().to_string())).unwrap());
        let store = Arc::new(ResponseRouteStore::with_persistence(
            db,
            std::time::Duration::from_secs(600),
        ));

        let mut tracker = UsageTrackerState::new(
            "team-r".to_string(),
            Some("req-resp".to_string()),
            "r-resp".to_string(),
            Some("*".to_string()),
            "ch-openai".to_string(),
            "gpt-5".to_string(),
            logger,
            metrics,
            Some(15.0),
            false,
        );
        tracker.route = RouteKind::OpenaiResponses;
        tracker.is_stream = true;
        tracker.request_start = Some(Instant::now() - std::time::Duration::from_millis(20));
        tracker.response_route_hook = Some(ResponseRouteHook {
            store: store.clone(),
            team_id: "team-r".to_string(),
            router: "r-resp".to_string(),
            channel: "ch-openai".to_string(),
            model: "gpt-5".to_string(),
            session_key: Some("sess-r".to_string()),
        });

        tracker.process_sse_line(
            r#"data: {"type":"response.created","response":{"id":"resp_stream_1","object":"response"}}"#,
        );
        assert!(tracker.first_token_ms.is_none());
        let recorded = store
            .lookup("team-r", "resp_stream_1")
            .expect("response_id should be recorded on response.created");
        assert_eq!(recorded.channel, "ch-openai");

        tracker.process_sse_line(
            r#"data: {"type":"response.reasoning_summary_text.delta","delta":"thinking..."}"#,
        );
        assert!(tracker.first_token_ms.is_some());

        tracker.process_sse_line(
            r#"data: {"type":"response.completed","response":{"id":"resp_stream_1","usage":{"input_tokens":100,"input_tokens_details":{"cached_tokens":60},"output_tokens":25}}}"#,
        );
        assert_eq!(tracker.input_tokens, 40);
        assert_eq!(tracker.cache_read_tokens, 60);
        assert_eq!(tracker.output_tokens, 25);
    }

    #[test]
    fn responses_api_non_streaming_subtracts_cached_tokens_without_changing_anthropic() {
        let (_dir, logger) = create_test_logger();
        let metrics = create_test_metrics();

        let mut resp_tracker = UsageTrackerState::new(
            "t".to_string(),
            None,
            "r".to_string(),
            None,
            "c".to_string(),
            "m".to_string(),
            logger.clone(),
            metrics.clone(),
            None,
            false,
        );
        resp_tracker.route = RouteKind::OpenaiResponses;
        resp_tracker.extract_usage(&serde_json::json!({
            "id": "resp_sync_1",
            "object": "response",
            "usage": {
                "input_tokens": 200,
                "input_tokens_details": { "cached_tokens": 150 },
                "output_tokens": 30
            }
        }));
        assert_eq!(resp_tracker.input_tokens, 50);
        assert_eq!(resp_tracker.cache_read_tokens, 150);
        assert_eq!(resp_tracker.output_tokens, 30);

        // Anthropic `input_tokens` already excludes cache — must NOT subtract.
        let mut anth_tracker = UsageTrackerState::new(
            "t".to_string(),
            None,
            "r".to_string(),
            None,
            "c".to_string(),
            "m".to_string(),
            logger,
            metrics,
            None,
            false,
        );
        anth_tracker.route = RouteKind::Anthropic;
        anth_tracker.extract_usage(&serde_json::json!({
            "type": "message_delta",
            "usage": {
                "input_tokens": 200,
                "cache_read_input_tokens": 150,
                "output_tokens": 30
            }
        }));
        assert_eq!(anth_tracker.input_tokens, 200);
        assert_eq!(anth_tracker.cache_read_tokens, 150);
        assert_eq!(anth_tracker.output_tokens, 30);
    }
}
