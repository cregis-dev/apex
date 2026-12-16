//! Public `/api/cp/auth/*` endpoints: status probe, first-owner bootstrap,
//! invite redemption, passkey login/logout and self-service passkeys.
//!
//! Every ceremony is a `start` (server issues a challenge and remembers its
//! state under a random `ceremony_id`) followed by a `finish` (browser returns
//! the signed credential; server verifies it against the remembered state).

use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Response, StatusCode, header};
use serde::Deserialize;
use serde_json::json;
use webauthn_rs::prelude::{Passkey, PublicKeyCredential, RegisterPublicKeyCredential, Uuid};

use crate::database::{AdminStoreError, AdminUser, MAX_PASSKEYS_PER_USER, NewCredential, to_hex};

use super::super::AppState;
use super::super::auth::{
    AdminPrincipal, authenticate_admin, has_valid_admin_key, require_admin_session,
};
use super::super::errors::error_response;
use super::{
    LoginCeremony, RegistrationCeremony, SESSION_COOKIE, build_webauthn, check_ceremony_origin,
    clear_session_cookie, json_response, normalize_email, parse_json, read_cookies, session_cookie,
    session_ttl_secs, store_error_response,
};

#[derive(Deserialize)]
struct EmailBody {
    email: String,
}

#[derive(Deserialize)]
struct RegisterFinish {
    ceremony_id: String,
    credential: RegisterPublicKeyCredential,
    #[serde(default)]
    label: Option<String>,
}

#[derive(Deserialize)]
struct LoginFinish {
    ceremony_id: String,
    credential: PublicKeyCredential,
}

fn me_json(user: &AdminUser) -> serde_json::Value {
    json!({
        "id": user.id,
        "email": user.email,
        "role": user.role,
        "passkey_count": user.passkey_count,
    })
}

fn user_agent(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
}

fn webauthn_for(state: &AppState) -> Result<webauthn_rs::prelude::Webauthn, Response<Body>> {
    let config = state.config.read().unwrap();
    build_webauthn(&config).map_err(|e| {
        tracing::error!("admin_auth misconfigured: {e}");
        error_response(StatusCode::INTERNAL_SERVER_ERROR, &e)
    })
}

fn signed_in_response(
    state: &AppState,
    headers: &HeaderMap,
    user: &AdminUser,
    token: &str,
) -> Response<Body> {
    let config = state.config.read().unwrap();
    let ttl = session_ttl_secs(&config);
    let mut resp = json_response(StatusCode::OK, json!({ "me": me_json(user) }));
    resp.headers_mut().insert(
        header::SET_COOKIE,
        session_cookie(token, ttl, &config, headers),
    );
    resp
}

/// Sign the user in after registration: create a session and set the cookie.
fn login_after_registration(
    state: &AppState,
    headers: &HeaderMap,
    user: &AdminUser,
) -> Response<Body> {
    let ttl = session_ttl_secs(&state.config.read().unwrap());
    let token = match state
        .database
        .create_admin_session(&user.id, ttl, user_agent(headers))
    {
        Ok(t) => t,
        Err(e) => return store_error_response(e),
    };
    signed_in_response(state, headers, user, &token)
}

fn new_credential(
    passkey: &Passkey,
    label: Option<String>,
) -> Result<NewCredential, Response<Body>> {
    let passkey_json = serde_json::to_string(passkey).map_err(|e| {
        error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("serialize passkey: {e}"),
        )
    })?;
    Ok(NewCredential {
        id: to_hex(passkey.cred_id().as_ref()),
        passkey_json,
        label: label
            .map(|l| l.trim().chars().take(64).collect::<String>())
            .filter(|l| !l.is_empty()),
    })
}

fn ceremony_failed(e: impl std::fmt::Display) -> Response<Body> {
    tracing::warn!("Passkey ceremony failed: {e}");
    error_response(
        StatusCode::BAD_REQUEST,
        "passkey verification failed; please try again",
    )
}

fn ceremony_expired() -> Response<Body> {
    error_response(
        StatusCode::BAD_REQUEST,
        "passkey request expired or was already used; please start again",
    )
}

/// `GET /api/cp/auth/status` — everything the control plane needs to decide
/// which screen to show. Never fails with 401.
pub(crate) async fn handle_auth_status(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response<Body> {
    let count = match state.database.admin_count() {
        Ok(n) => n,
        Err(e) => return store_error_response(e),
    };
    let ever_initialized = match state.database.admin_ever_initialized() {
        Ok(v) => v,
        Err(e) => return store_error_response(e),
    };
    let me = match authenticate_admin(&state, &headers) {
        Ok(AdminPrincipal::Session(user)) => Some(me_json(&user)),
        _ => None,
    };
    let config = state.config.read().unwrap();
    let key_configured = !config.global.auth_keys.is_empty();
    let admin_auth = &config.global.admin_auth;
    json_response(
        StatusCode::OK,
        json!({
            "initialized": count > 0 || (ever_initialized && !key_configured),
            "key_configured": key_configured,
            "open_mode": !key_configured && !ever_initialized,
            "rp": {
                "id": admin_auth.effective_rp_id(),
                "origins": admin_auth.effective_origins(&config.global.listen),
                "configured": admin_auth.is_configured(),
            },
            "me": me,
        }),
    )
}

/// `POST /api/cp/auth/bootstrap/start` — admin key + no administrators yet.
pub(crate) async fn handle_auth_bootstrap_start(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response<Body> {
    if let Err(resp) = state.admin_auth.check_rate_limit(&headers) {
        return resp;
    }
    if let Err(resp) = bootstrap_preconditions(&state, &headers) {
        return resp;
    }
    let email = match parse_json::<EmailBody>(&body).and_then(|b| normalize_email(&b.email)) {
        Ok(e) => e,
        Err(resp) => return resp,
    };
    let webauthn = match webauthn_for(&state) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    let user_uuid = Uuid::new_v4();
    let (options, reg) = match webauthn.start_passkey_registration(user_uuid, &email, &email, None)
    {
        Ok(v) => v,
        Err(e) => return ceremony_failed(e),
    };
    let ceremony_id = state
        .admin_auth
        .put_registration(RegistrationCeremony::Bootstrap {
            email,
            user_id: user_uuid.to_string(),
            reg,
        });
    json_response(
        StatusCode::OK,
        json!({ "ceremony_id": ceremony_id, "options": options }),
    )
}

/// `POST /api/cp/auth/bootstrap/finish` — creates the owner.
pub(crate) async fn handle_auth_bootstrap_finish(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response<Body> {
    if let Err(resp) = bootstrap_preconditions(&state, &headers) {
        return resp;
    }
    let req: RegisterFinish = match parse_json(&body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let Some(RegistrationCeremony::Bootstrap {
        email,
        user_id,
        reg,
    }) = state.admin_auth.take_registration(&req.ceremony_id)
    else {
        return ceremony_expired();
    };
    let webauthn = match webauthn_for(&state) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    let passkey = match webauthn.finish_passkey_registration(&req.credential, &reg) {
        Ok(p) => p,
        Err(e) => return ceremony_failed(e),
    };
    let cred = match new_credential(&passkey, req.label) {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let user = match state.database.bootstrap_owner(&user_id, &email, &cred) {
        Ok(u) => u,
        Err(e) => return store_error_response(e),
    };
    tracing::info!(target: "admin_audit", actor = "admin_key", action = "bootstrap_owner", subject = %user.email, "Owner bound");
    login_after_registration(&state, &headers, &user)
}

fn bootstrap_preconditions(state: &AppState, headers: &HeaderMap) -> Result<(), Response<Body>> {
    check_ceremony_origin(&state.config.read().unwrap(), headers)?;
    match state.database.admin_count() {
        Ok(0) => {}
        Ok(_) => {
            return Err(error_response(
                StatusCode::CONFLICT,
                "already initialized; sign in with a passkey",
            ));
        }
        Err(e) => return Err(store_error_response(e)),
    }
    if state.config.read().unwrap().global.auth_keys.is_empty() {
        return Err(error_response(
            StatusCode::FORBIDDEN,
            "no admin key is configured; run `apex admin invite --email <you>` on the gateway host",
        ));
    }
    if !has_valid_admin_key(state, headers) {
        return Err(error_response(
            StatusCode::UNAUTHORIZED,
            "invalid admin key",
        ));
    }
    Ok(())
}

/// `GET /api/cp/auth/invite/:token` — is this link still good, and for whom?
pub(crate) async fn handle_auth_invite_peek(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
) -> Response<Body> {
    match state.database.peek_invite(&token) {
        Ok(Some(invite)) => json_response(
            StatusCode::OK,
            json!({ "email": invite.email, "role": invite.role, "expires_at": invite.expires_at }),
        ),
        Ok(None) => store_error_response(AdminStoreError::InviteInvalid),
        Err(e) => store_error_response(e),
    }
}

/// `POST /api/cp/auth/invite/:token/start`
pub(crate) async fn handle_auth_invite_start(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
    headers: HeaderMap,
) -> Response<Body> {
    if let Err(resp) = state.admin_auth.check_rate_limit(&headers) {
        return resp;
    }
    if let Err(resp) = check_ceremony_origin(&state.config.read().unwrap(), &headers) {
        return resp;
    }
    let invite = match state.database.peek_invite(&token) {
        Ok(Some(i)) => i,
        Ok(None) => return store_error_response(AdminStoreError::InviteInvalid),
        Err(e) => return store_error_response(e),
    };
    let webauthn = match webauthn_for(&state) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    let user_uuid = Uuid::new_v4();
    let (options, reg) =
        match webauthn.start_passkey_registration(user_uuid, &invite.email, &invite.email, None) {
            Ok(v) => v,
            Err(e) => return ceremony_failed(e),
        };
    let ceremony_id = state
        .admin_auth
        .put_registration(RegistrationCeremony::Invite {
            token,
            user_id: user_uuid.to_string(),
            reg,
        });
    json_response(
        StatusCode::OK,
        json!({ "ceremony_id": ceremony_id, "options": options }),
    )
}

/// `POST /api/cp/auth/invite/:token/finish`
pub(crate) async fn handle_auth_invite_finish(
    State(state): State<Arc<AppState>>,
    Path(path_token): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response<Body> {
    if let Err(resp) = check_ceremony_origin(&state.config.read().unwrap(), &headers) {
        return resp;
    }
    let req: RegisterFinish = match parse_json(&body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let Some(RegistrationCeremony::Invite {
        token,
        user_id,
        reg,
    }) = state.admin_auth.take_registration(&req.ceremony_id)
    else {
        return ceremony_expired();
    };
    if token != path_token {
        return ceremony_expired();
    }
    let webauthn = match webauthn_for(&state) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    let passkey = match webauthn.finish_passkey_registration(&req.credential, &reg) {
        Ok(p) => p,
        Err(e) => return ceremony_failed(e),
    };
    let cred = match new_credential(&passkey, req.label) {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let user = match state.database.redeem_invite(&token, &user_id, &cred) {
        Ok(u) => u,
        Err(e) => return store_error_response(e),
    };
    tracing::info!(target: "admin_audit", actor = %user.email, action = "redeem_invite", role = user.role.as_str(), "Administrator joined");
    login_after_registration(&state, &headers, &user)
}

/// `POST /api/cp/auth/login/start` — `{email}`.
pub(crate) async fn handle_auth_login_start(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response<Body> {
    if let Err(resp) = state.admin_auth.check_rate_limit(&headers) {
        return resp;
    }
    if let Err(resp) = check_ceremony_origin(&state.config.read().unwrap(), &headers) {
        return resp;
    }
    let email = match parse_json::<EmailBody>(&body).and_then(|b| normalize_email(&b.email)) {
        Ok(e) => e,
        Err(resp) => return resp,
    };
    let no_account = || {
        tracing::warn!("Admin login attempt for unknown email or no passkeys: {email}");
        error_response(
            StatusCode::UNAUTHORIZED,
            "no administrator with a passkey is registered for this email",
        )
    };
    let user = match state.database.find_admin_by_email(&email) {
        Ok(Some(u)) => u,
        Ok(None) => return no_account(),
        Err(e) => return store_error_response(e),
    };
    let passkeys: Vec<Passkey> = match state.database.list_admin_credentials(&user.id) {
        Ok(creds) => creds
            .iter()
            .filter_map(|c| serde_json::from_str(&c.passkey_json).ok())
            .collect(),
        Err(e) => return store_error_response(e),
    };
    if passkeys.is_empty() {
        return no_account();
    }
    let webauthn = match webauthn_for(&state) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    let (options, auth) = match webauthn.start_passkey_authentication(&passkeys) {
        Ok(v) => v,
        Err(e) => return ceremony_failed(e),
    };
    let ceremony_id = state.admin_auth.put_login(LoginCeremony {
        user_id: user.id,
        auth,
    });
    json_response(
        StatusCode::OK,
        json!({ "ceremony_id": ceremony_id, "options": options }),
    )
}

/// `POST /api/cp/auth/login/finish`
pub(crate) async fn handle_auth_login_finish(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response<Body> {
    if let Err(resp) = check_ceremony_origin(&state.config.read().unwrap(), &headers) {
        return resp;
    }
    let req: LoginFinish = match parse_json(&body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let Some(LoginCeremony { user_id, auth }) = state.admin_auth.take_login(&req.ceremony_id)
    else {
        return ceremony_expired();
    };
    let webauthn = match webauthn_for(&state) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    let result = match webauthn.finish_passkey_authentication(&req.credential, &auth) {
        Ok(r) => r,
        Err(e) => return ceremony_failed(e),
    };
    let cred_id = to_hex(result.cred_id().as_ref());
    let ttl = session_ttl_secs(&state.config.read().unwrap());
    let (user, token) = match state.database.complete_admin_login(
        &user_id,
        &cred_id,
        ttl,
        user_agent(&headers),
        |stored_json| {
            let mut pk: Passkey = serde_json::from_str(stored_json)
                .map_err(|e| AdminStoreError::Db(anyhow::anyhow!("corrupt passkey row: {e}")))?;
            if matches!(pk.update_credential(&result), Some(false)) {
                return Err(AdminStoreError::ClonedCredential);
            }
            if result.needs_update() {
                let serialized = serde_json::to_string(&pk)
                    .map_err(|e| AdminStoreError::Db(anyhow::anyhow!("serialize passkey: {e}")))?;
                Ok(Some(serialized))
            } else {
                Ok(None)
            }
        },
    ) {
        Ok(v) => v,
        Err(AdminStoreError::NotFound) => {
            return ceremony_failed("credential or administrator no longer exists");
        }
        Err(e) => return store_error_response(e),
    };
    tracing::info!(target: "admin_audit", actor = %user.email, action = "login", "Administrator signed in");
    signed_in_response(&state, &headers, &user, &token)
}

/// `POST /api/cp/auth/logout`
pub(crate) async fn handle_auth_logout(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response<Body> {
    let tokens = read_cookies(&headers, SESSION_COOKIE);
    let _ = state.database.delete_admin_sessions(&tokens);
    let config = state.config.read().unwrap();
    let mut resp = json_response(StatusCode::OK, json!({ "ok": true }));
    resp.headers_mut()
        .insert(header::SET_COOKIE, clear_session_cookie(&config, &headers));
    resp
}

/// `GET /api/cp/auth/passkeys` — the caller's own passkeys.
pub(crate) async fn handle_auth_list_passkeys(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response<Body> {
    let user = match require_admin_session(&state, &headers) {
        Ok(u) => u,
        Err(resp) => return resp,
    };
    match state.database.list_admin_credentials(&user.id) {
        Ok(creds) => json_response(StatusCode::OK, json!({ "object": "list", "data": creds })),
        Err(e) => store_error_response(e),
    }
}

/// `POST /api/cp/auth/passkeys/start` — add another passkey to my account.
pub(crate) async fn handle_auth_add_passkey_start(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response<Body> {
    if let Err(resp) = state.admin_auth.check_rate_limit(&headers) {
        return resp;
    }
    let user = match require_admin_session(&state, &headers) {
        Ok(u) => u,
        Err(resp) => return resp,
    };
    if let Err(resp) = check_ceremony_origin(&state.config.read().unwrap(), &headers) {
        return resp;
    }
    let existing_rows = match state.database.list_admin_credentials(&user.id) {
        Ok(creds) => creds,
        Err(e) => return store_error_response(e),
    };
    if existing_rows.len() >= MAX_PASSKEYS_PER_USER as usize {
        return store_error_response(AdminStoreError::MaxCredentialsReached);
    }
    let existing: Vec<_> = existing_rows
        .iter()
        .filter_map(|c| serde_json::from_str::<Passkey>(&c.passkey_json).ok())
        .map(|pk| pk.cred_id().clone())
        .collect();
    let user_uuid = match Uuid::parse_str(&user.id) {
        Ok(u) => u,
        Err(_) => return error_response(StatusCode::INTERNAL_SERVER_ERROR, "invalid user id"),
    };
    let webauthn = match webauthn_for(&state) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    let (options, reg) = match webauthn.start_passkey_registration(
        user_uuid,
        &user.email,
        &user.email,
        Some(existing),
    ) {
        Ok(v) => v,
        Err(e) => return ceremony_failed(e),
    };
    let ceremony_id = state
        .admin_auth
        .put_registration(RegistrationCeremony::AddPasskey {
            user_id: user.id,
            reg,
        });
    json_response(
        StatusCode::OK,
        json!({ "ceremony_id": ceremony_id, "options": options }),
    )
}

/// `POST /api/cp/auth/passkeys/finish`
pub(crate) async fn handle_auth_add_passkey_finish(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response<Body> {
    let user = match require_admin_session(&state, &headers) {
        Ok(u) => u,
        Err(resp) => return resp,
    };
    if let Err(resp) = check_ceremony_origin(&state.config.read().unwrap(), &headers) {
        return resp;
    }
    let req: RegisterFinish = match parse_json(&body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let Some(RegistrationCeremony::AddPasskey { user_id, reg }) =
        state.admin_auth.take_registration(&req.ceremony_id)
    else {
        return ceremony_expired();
    };
    if user_id != user.id {
        return ceremony_expired();
    }
    let webauthn = match webauthn_for(&state) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    let passkey = match webauthn.finish_passkey_registration(&req.credential, &reg) {
        Ok(p) => p,
        Err(e) => return ceremony_failed(e),
    };
    let cred = match new_credential(&passkey, req.label) {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    if let Err(e) = state.database.add_admin_credential(&user.id, &cred) {
        return store_error_response(e);
    }
    tracing::info!(target: "admin_audit", actor = %user.email, action = "add_passkey", "Passkey added");
    json_response(StatusCode::OK, json!({ "id": cred.id }))
}

/// `DELETE /api/cp/auth/passkeys/:id`
pub(crate) async fn handle_auth_delete_passkey(
    State(state): State<Arc<AppState>>,
    Path(cred_id): Path<String>,
    headers: HeaderMap,
) -> Response<Body> {
    let user = match require_admin_session(&state, &headers) {
        Ok(u) => u,
        Err(resp) => return resp,
    };
    match state.database.delete_admin_credential(&user.id, &cred_id) {
        Ok(()) => {
            tracing::info!(target: "admin_audit", actor = %user.email, action = "delete_passkey", "Passkey removed");
            json_response(StatusCode::OK, json!({ "ok": true }))
        }
        Err(e) => store_error_response(e),
    }
}
