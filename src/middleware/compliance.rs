use crate::compliance::process_json_content;
use crate::providers::RouteKind;
use crate::server::{
    AppState, MAX_REQUEST_BODY_BYTES, protocol_error_response, validate_gemini_native_route,
};
use axum::{
    body::Body,
    extract::{Request, State},
    http::{Method, StatusCode, header::CONTENT_LENGTH},
    middleware::Next,
    response::Response,
};
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct OriginalModelName(pub String);

pub async fn compliance_middleware(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    if !matches!(*req.method(), Method::POST | Method::PUT | Method::PATCH) {
        return next.run(req).await;
    }

    // Determine route kind so blocked/invalid requests receive protocol-shaped
    // errors, and streaming direct-pass Gemini routes (e.g. fileSearchStores
    // uploads) are never buffered into memory here.
    let path = req.uri().path();
    let route = if let Some(gemini_subpath) = path.strip_prefix("/gemini/") {
        match validate_gemini_native_route(req.method(), gemini_subpath) {
            Some(gr) if gr.direct_pass => return next.run(req).await,
            Some(_) => RouteKind::GeminiNative,
            // Unknown Gemini route: let the handler produce the standard 404.
            None => return next.run(req).await,
        }
    } else if path == "/v1/messages" || path == "/messages" {
        RouteKind::Anthropic
    } else if path == "/v1/responses"
        || path == "/responses"
        || path.starts_with("/v1/responses/")
        || path.starts_with("/responses/")
    {
        RouteKind::OpenaiResponses
    } else {
        RouteKind::Openai
    };

    let processor = state.compliance_processor();
    let Some(processor) = processor else {
        return next.run(req).await;
    };

    let (mut parts, body) = req.into_parts();

    let bytes = match axum::body::to_bytes(body, MAX_REQUEST_BODY_BYTES).await {
        Ok(bytes) => bytes,
        Err(err) => {
            tracing::error!(
                "Request Failed: Failed to read body in compliance middleware: {}",
                err
            );
            return protocol_error_response(route, StatusCode::BAD_REQUEST, &err.to_string());
        }
    };

    let body_str = String::from_utf8_lossy(&bytes);

    if !matches!(route, RouteKind::GeminiNative)
        && let Ok(json) = serde_json::from_slice::<serde_json::Value>(&bytes)
        && let Some(model) = json.get("model").and_then(|value| value.as_str())
    {
        parts
            .extensions
            .insert(OriginalModelName(model.to_string()));
    }

    if let Some(detection) = processor.should_block(&body_str) {
        tracing::warn!(
            "Request Blocked: PII detected (rule={}, action=block)",
            detection.rule_name
        );
        return protocol_error_response(
            route,
            StatusCode::FORBIDDEN,
            &format!("Request blocked: {} detected", detection.rule_name),
        );
    }

    let (processed_body, detections) = process_json_content(&processor, &body_str);

    if !detections.is_empty() {
        tracing::info!(
            "PII Masking Applied: {} detections in request",
            detections.len()
        );
    }

    parts.headers.remove(CONTENT_LENGTH);

    let req = Request::from_parts(parts, Body::from(processed_body));
    next.run(req).await
}
