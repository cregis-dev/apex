//! `/admin/admins/*` — managing control-plane administrators.
//!
//! Unlike the rest of `/admin/*`, these endpoints refuse admin keys: listing
//! needs a passkey session, and every mutation needs an *owner* session. A
//! leaked admin key must not be able to invite itself in. The local CLI
//! (`apex admin ...`) is the out-of-band recovery path.

use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Response, StatusCode};
use serde::Deserialize;
use serde_json::json;

use crate::config::Config;
use crate::database::AdminRole;

use super::super::AppState;
use super::super::admin_auth::{
    invite_ttl_secs, json_response, normalize_email, origin_allowed, parse_json, request_origin,
    store_error_response,
};
use super::super::auth::{require_admin_session, require_owner_session};
use super::super::errors::error_response;

#[derive(Deserialize)]
struct InviteBody {
    email: String,
    #[serde(default)]
    role: Option<AdminRole>,
}

/// Build the invite link. Prefer the origin the owner is using (it is
/// necessarily one passkeys work on), else the first configured origin.
pub(crate) fn invite_link(config: &Config, headers: Option<&HeaderMap>, token: &str) -> String {
    let base = headers
        .and_then(request_origin)
        .filter(|o| origin_allowed(config, o))
        .unwrap_or_else(|| {
            config
                .global
                .admin_auth
                .effective_origins(&config.global.listen)
                .into_iter()
                .next()
                .unwrap_or_default()
        });
    format!("{base}/cp/#/invite/{token}")
}

pub(crate) async fn handle_admin_list_admins(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response<Body> {
    let me = match require_admin_session(&state, &headers) {
        Ok(u) => u,
        Err(resp) => return resp,
    };
    match state.database.list_admin_users() {
        Ok(users) => json_response(
            StatusCode::OK,
            json!({ "object": "list", "data": users, "me": me.id }),
        ),
        Err(e) => store_error_response(e),
    }
}

pub(crate) async fn handle_admin_list_invites(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response<Body> {
    if let Err(resp) = require_owner_session(&state, &headers) {
        return resp;
    }
    match state.database.list_pending_invites() {
        Ok(invites) => json_response(StatusCode::OK, json!({ "object": "list", "data": invites })),
        Err(e) => store_error_response(e),
    }
}

pub(crate) async fn handle_admin_create_invite(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response<Body> {
    let me = match require_owner_session(&state, &headers) {
        Ok(u) => u,
        Err(resp) => return resp,
    };
    let req: InviteBody = match parse_json(&body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    if matches!(req.role, Some(AdminRole::Owner)) {
        return error_response(
            StatusCode::BAD_REQUEST,
            "only the admin role can be invited",
        );
    }
    let email = match normalize_email(&req.email) {
        Ok(e) => e,
        Err(resp) => return resp,
    };
    let config = state.config.read().unwrap().clone();
    match state.database.create_admin_invite(
        &email,
        AdminRole::Admin,
        &me.id,
        invite_ttl_secs(&config),
    ) {
        Ok((invite, token)) => {
            tracing::info!(target: "admin_audit", actor = %me.email, action = "create_invite", subject = %invite.email, role = invite.role.as_str(), "Invite created");
            json_response(
                StatusCode::CREATED,
                json!({
                    "id": invite.id,
                    "email": invite.email,
                    "role": invite.role,
                    "expires_at": invite.expires_at,
                    "link": invite_link(&config, Some(&headers), &token),
                }),
            )
        }
        Err(e) => store_error_response(e),
    }
}

pub(crate) async fn handle_admin_revoke_invite(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response<Body> {
    let me = match require_owner_session(&state, &headers) {
        Ok(u) => u,
        Err(resp) => return resp,
    };
    match state.database.revoke_invite(&id) {
        Ok(()) => {
            tracing::info!(target: "admin_audit", actor = %me.email, action = "revoke_invite", subject = %id, "Invite revoked");
            json_response(StatusCode::OK, json!({ "ok": true }))
        }
        Err(e) => store_error_response(e),
    }
}

pub(crate) async fn handle_admin_delete_admin(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response<Body> {
    let me = match require_owner_session(&state, &headers) {
        Ok(u) => u,
        Err(resp) => return resp,
    };
    if me.id == id {
        return error_response(StatusCode::BAD_REQUEST, "you cannot remove yourself");
    }
    match state.database.delete_admin_user(&id) {
        Ok(user) => {
            tracing::info!(target: "admin_audit", actor = %me.email, action = "delete_admin", subject = %user.email, "Administrator removed");
            json_response(StatusCode::OK, json!({ "ok": true }))
        }
        Err(e) => store_error_response(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invite_link_prefers_allowed_request_origin() {
        let mut config = super::super::super::test_fixtures::create_test_config();
        config.global.listen = "0.0.0.0:12356".into();
        assert_eq!(
            invite_link(&config, None, "tok"),
            "http://localhost:12356/cp/#/invite/tok"
        );

        config.global.admin_auth.rp_id = Some("example.com".into());
        config.global.admin_auth.rp_origins = vec![
            "https://gw.example.com".into(),
            "https://cp.example.com".into(),
        ];
        let mut h = HeaderMap::new();
        h.insert("origin", "https://cp.example.com".parse().unwrap());
        assert_eq!(
            invite_link(&config, Some(&h), "tok"),
            "https://cp.example.com/cp/#/invite/tok"
        );
        h.insert("origin", "https://evil.test".parse().unwrap());
        assert_eq!(
            invite_link(&config, Some(&h), "tok"),
            "https://gw.example.com/cp/#/invite/tok"
        );
    }
}
