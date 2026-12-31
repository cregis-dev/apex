use crate::server::AppState;
use axum::{
    body::Body,
    extract::{Request, State},
    http::{HeaderMap, StatusCode},
    middleware::Next,
    response::Response,
};
use std::sync::Arc;

#[derive(Clone)]
pub struct TeamContext {
    pub team_id: String,
}

pub async fn team_auth(
    State(state): State<Arc<AppState>>,
    mut req: Request,
    next: Next,
) -> Response {
    let headers = req.headers().clone();
    let (mut api_key_opt, mut source_opt) = extract_api_key_with_source(&headers);

    // If not found in headers, try query parameter (common for SSE)
    if api_key_opt.is_none()
        && let Some(query) = req.uri().query()
    {
        for pair in query.split('&') {
            if let Some((key, value)) = pair.split_once('=')
                && (key == "api_key" || key == "auth_token")
            {
                api_key_opt = Some(value.to_string());
                source_opt = Some("Query Parameter (auth_token)".to_string());
                break;
            }
        }
    }

    let team_id = if let Some(api_key) = api_key_opt {
        let config = state.config.read().unwrap();
        // 1. Check Teams
        if let Some(team) = config
            .teams
            .iter()
            .find(|t| crate::utils::constant_time_eq(&t.api_key, &api_key))
        {
            // Paused team: reject before any upstream work happens.
            if team.is_paused() {
                tracing::warn!("Auth Failed: Team '{}' is paused (enabled=false)", team.id);
                return Response::builder()
                    .status(StatusCode::FORBIDDEN)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"error": "Team is paused. Contact your administrator."}"#,
                    ))
                    .unwrap();
            }
            Some(team.id.clone())
        } else {
            // 2. Invalid Key -> Reject (Global keys are NOT allowed for model requests)
            let source = source_opt.unwrap_or_else(|| "unknown".to_string());
            tracing::warn!(
                "Auth Failed: Invalid Team API Key '{}' provided in {}",
                crate::utils::mask_secret(&api_key),
                source
            );
            return Response::builder()
                .status(StatusCode::UNAUTHORIZED)
                .header("content-type", "application/json")
                .body(Body::from(r#"{"error": "Invalid Team API Key"}"#))
                .unwrap();
        }
    } else {
        None
    };

    if let Some(id) = team_id {
        // Inject Team Context into Request Extensions
        req.extensions_mut().insert(TeamContext {
            team_id: id.clone(),
        });

        // Record in tracing span
        tracing::Span::current().record("team_id", &id);
        tracing::info!("Team Resolved: {}", id);
    }

    next.run(req).await
}

pub async fn global_auth(State(state): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    // Admin key may also arrive as a query parameter (common for SSE/Metrics).
    let mut query_key = None;
    if let Some(query) = req.uri().query() {
        for pair in query.split('&') {
            if let Some((key, value)) = pair.split_once('=')
                && (key == "api_key" || key == "token" || key == "auth_token")
            {
                query_key = Some(value.to_string());
                break;
            }
        }
    }

    // Accepts a control-plane passkey session, an admin key, or — only while
    // no admin key and no administrator/invite ever existed — anonymous access.
    match crate::server::authenticate_admin_with(&state, req.headers(), query_key) {
        Ok((_, refreshed_cookie)) => {
            let mut resp = next.run(req).await;
            if let Some(cookie) = refreshed_cookie
                && !resp.headers().contains_key(axum::http::header::SET_COOKIE)
            {
                resp.headers_mut()
                    .insert(axum::http::header::SET_COOKIE, cookie);
            }
            resp
        }
        Err(resp) if resp.status() == StatusCode::UNAUTHORIZED => Response::builder()
            .status(StatusCode::UNAUTHORIZED)
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"error": "Unauthorized: Global Access Required"}"#,
            ))
            .unwrap(),
        Err(resp) => resp,
    }
}

fn extract_api_key_with_source(headers: &HeaderMap) -> (Option<String>, Option<String>) {
    // Try Authorization: Bearer <token>
    if let Some(auth_val) = headers.get("authorization").and_then(|v| v.to_str().ok()) {
        if let Some(stripped) = auth_val.strip_prefix("Bearer ") {
            return (
                Some(stripped.to_string()),
                Some("Authorization (Bearer)".to_string()),
            );
        }
        return (
            Some(auth_val.to_string()),
            Some("Authorization".to_string()),
        );
    }

    // Try x-api-key (Anthropic style)
    if let Some(key_val) = headers.get("x-api-key").and_then(|v| v.to_str().ok()) {
        return (Some(key_val.to_string()), Some("x-api-key".to_string()));
    }

    (None, None)
}
