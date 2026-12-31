use crate::middleware::auth::TeamContext;
use crate::server::AppState;
use axum::{
    body::Body,
    extract::{Request, State},
    http::{Method, StatusCode, header::CONTENT_LENGTH},
    middleware::Next,
    response::Response,
};
use serde_json::json;
use std::sync::Arc;

#[derive(Clone, Copy, Debug)]
pub struct EstimatedTokens(pub u32);

#[derive(Clone, Copy, Debug)]
pub struct EffectiveTpmLimit(pub Option<u32>);

fn estimate_request_tokens(req: &Request) -> u32 {
    if matches!(
        *req.method(),
        Method::GET | Method::HEAD | Method::OPTIONS | Method::DELETE
    ) {
        return 0;
    }
    match req
        .headers()
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
    {
        Some(len) => (len / 4).clamp(1, u32::MAX as u64) as u32,
        // Chunked / unknown length: charge a minimum of 1 token so an already
        // in-debt TPM bucket blocks the request; actual usage is settled later.
        None => 1,
    }
}

// Err carries a ready-to-return Response, as elsewhere in the axum layers
// (see the module-level allow in src/server.rs); boxing it would buy nothing.
#[allow(clippy::result_large_err)]
pub async fn team_policy(
    State(state): State<Arc<AppState>>,
    mut req: Request,
    next: Next,
) -> Result<Response, Response> {
    if matches!(*req.method(), Method::GET | Method::HEAD) {
        let path = req.uri().path();
        if path == "/v1/models"
            || path == "/models"
            || path.starts_with("/v1/models/")
            || path.starts_with("/models/")
        {
            return Ok(next.run(req).await);
        }
    }

    let team_ctx = req.extensions().get::<TeamContext>().cloned();
    let is_inference = !matches!(
        *req.method(),
        Method::GET | Method::HEAD | Method::OPTIONS | Method::DELETE
    );
    let estimated_tokens = estimate_request_tokens(&req);

    if let Some(ctx) = team_ctx {
        let effective = {
            let config = state.config.read().unwrap();
            config
                .teams
                .iter()
                .find(|t| t.id == ctx.team_id)
                .map(|team| config.resolve_effective_limit(team))
        };

        if let Some(eff) = effective {
            if eff.has_any_limit() {
                match state.team_rate_limiter.check_effective(
                    &ctx.team_id,
                    &eff,
                    estimated_tokens,
                    is_inference,
                    Some(&state.database),
                ) {
                    Ok(outcome) => {
                        if let Some(warn_rej) = outcome.warn {
                            tracing::warn!(
                                team_id = %ctx.team_id,
                                policy = ?eff.policy_name,
                                dimension = warn_rej.dimension,
                                limit = warn_rej.limit,
                                current = warn_rej.current,
                                "Limit policy exceeded (warn mode — allowing request)"
                            );
                        }
                        let reservation = crate::middleware::ratelimit::QuotaReservation::new(
                            state.team_rate_limiter.clone(),
                            ctx.team_id.clone(),
                            eff.tpm,
                            estimated_tokens,
                            is_inference,
                            outcome.day_key,
                            outcome.month_key,
                        );
                        req.extensions_mut().insert(reservation);
                    }
                    Err(rej) => {
                        tracing::warn!(
                            team_id = %ctx.team_id,
                            policy = ?eff.policy_name,
                            dimension = rej.dimension,
                            limit = rej.limit,
                            current = rej.current,
                            retry_after_secs = rej.retry_after_secs,
                            "Rate Limit Exceeded"
                        );
                        let body = json!({
                            "error": format!("Rate limit exceeded ({})", rej.dimension),
                            "code": "rate_limit_exceeded",
                            "dimension": rej.dimension,
                            "policy": eff.policy_name.as_deref().unwrap_or(eff.source),
                            "limit": rej.limit,
                            "current": rej.current,
                            "retry_after_seconds": rej.retry_after_secs,
                        });
                        return Err(Response::builder()
                            .status(StatusCode::TOO_MANY_REQUESTS)
                            .header("content-type", "application/json")
                            .header("retry-after", rej.retry_after_secs.to_string())
                            .body(Body::from(body.to_string()))
                            .unwrap());
                    }
                }
            }

            req.extensions_mut()
                .insert(EstimatedTokens(estimated_tokens));
            req.extensions_mut().insert(EffectiveTpmLimit(eff.tpm));
        }
    }

    Ok(next.run(req).await)
}
