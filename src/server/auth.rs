//! Gateway-level authentication for the admin and control-plane surfaces.
//!
//! Guards `/admin/*`, `/api/cp/*`, `/api/*` and `/metrics`. Per-team API keys
//! are a separate concern, handled in `middleware::auth`.
//!
//! Three kinds of caller are recognised (see [`AdminPrincipal`]):
//! - a machine holding a `global.auth_keys` admin key (CLI, scripts, e2e);
//! - a control-plane administrator with a passkey session cookie (used only
//!   when no explicit API-key header/query parameter is presented);
//! - nobody at all, but only while no admin key is configured *and* no
//!   administrator or invite has ever existed — the historical "open" mode,
//!   kept so existing unauthenticated deployments keep working until they
//!   bootstrap.

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Response, StatusCode};

use crate::database::{AdminRole, AdminUser};

use super::AppState;
use super::admin_auth::{
    SESSION_COOKIE, has_explicit_key_header, read_cookies, session_cookie, session_ttl_secs,
};
use super::errors::error_response;

#[derive(Debug, Clone)]
pub(crate) enum AdminPrincipal {
    Session(AdminUser),
    ApiKey,
    Open,
}

/// Resolve the caller of an admin/control-plane request.
pub(crate) fn authenticate_admin(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<AdminPrincipal, Response<Body>> {
    authenticate_admin_with(state, headers, None).map(|(p, _)| p)
}

/// As [`authenticate_admin`], additionally accepting an admin key passed out of
/// band (the `?api_key=` query parameter some metrics scrapers use) and
/// returning a refreshed `Set-Cookie` header whenever a session slides past its
/// half-life.
pub(crate) fn authenticate_admin_with(
    state: &AppState,
    headers: &HeaderMap,
    extra_key: Option<String>,
) -> Result<(AdminPrincipal, Option<HeaderValue>), Response<Body>> {
    let config = state.config.read().unwrap().clone();
    let auth_keys = &config.global.auth_keys;
    let ttl = session_ttl_secs(&config);
    let explicit_key = has_explicit_key_header(headers) || extra_key.is_some();

    if explicit_key {
        if !auth_keys.is_empty() {
            let candidates = [
                read_auth_token(headers, "authorization"),
                read_auth_token(headers, "x-api-key"),
                extra_key,
            ];
            if candidates
                .into_iter()
                .flatten()
                .any(|token| auth_keys.iter().any(|k| constant_time_eq(k, &token)))
            {
                return Ok((AdminPrincipal::ApiKey, None));
            }
        } else if matches!(state.database.admin_ever_initialized(), Ok(false)) {
            return Ok((AdminPrincipal::Open, None));
        }
        tracing::warn!("Auth Failed: invalid admin key.");
        return Err(error_response(StatusCode::UNAUTHORIZED, "unauthorized"));
    }

    let cookies = read_cookies(headers, SESSION_COOKIE);
    if !cookies.is_empty() {
        match state.database.resolve_admin_sessions(&cookies, ttl) {
            Ok(Some((user, slid))) => {
                let refreshed =
                    slid.map(|s| session_cookie(&s.token, s.max_age_secs, &config, headers));
                return Ok((AdminPrincipal::Session(user), refreshed));
            }
            Ok(None) => {}
            Err(e) => {
                tracing::error!("Auth Failed: session lookup error: {e}");
                return Err(error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal error",
                ));
            }
        }
    }

    if auth_keys.is_empty() {
        match state.database.admin_ever_initialized() {
            Ok(false) => return Ok((AdminPrincipal::Open, None)),
            Ok(true) => {}
            Err(e) => {
                tracing::error!("Auth Failed: admin state lookup error: {e}");
                return Err(error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal error",
                ));
            }
        }
    }

    tracing::warn!("Auth Failed: no valid session cookie or admin key.");
    Err(error_response(StatusCode::UNAUTHORIZED, "unauthorized"))
}

/// Any authenticated caller may proceed. Kept under its historical name so the
/// many config CRUD handlers only had to swap `&config` for `&state`.
pub(super) fn enforce_global_auth(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<(), Response<Body>> {
    authenticate_admin(state, headers).map(|_| ())
}

/// The caller must be a logged-in administrator (any role). Admin keys and
/// open mode are refused: managing people is a human, identified action.
pub(super) fn require_admin_session(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<AdminUser, Response<Body>> {
    match authenticate_admin(state, headers)? {
        AdminPrincipal::Session(user) => Ok(user),
        _ => Err(error_response(
            StatusCode::FORBIDDEN,
            "this action requires signing in to the control plane with a passkey",
        )),
    }
}

/// The caller must be the logged-in owner.
pub(super) fn require_owner_session(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<AdminUser, Response<Body>> {
    let user = require_admin_session(state, headers)?;
    if user.role != AdminRole::Owner {
        return Err(error_response(
            StatusCode::FORBIDDEN,
            "only the owner can manage administrators",
        ));
    }
    Ok(user)
}

/// Whether `headers` carry a configured admin key (ignoring sessions).
pub(super) fn has_valid_admin_key(state: &AppState, headers: &HeaderMap) -> bool {
    let config = state.config.read().unwrap();
    !config.global.auth_keys.is_empty() && enforce_global_key(&config, headers).is_ok()
}

/// Key-only check used by the model proxy for requests without a team key:
/// pass if no admin key is configured, else require one. Deliberately ignores
/// control-plane sessions — a browser cookie must never authorize model calls.
pub(super) fn enforce_global_key(
    config: &crate::config::Config,
    headers: &HeaderMap,
) -> Result<(), Response<Body>> {
    let keys = &config.global.auth_keys;
    if keys.is_empty() {
        return Ok(());
    }
    let ok = [
        read_auth_token(headers, "authorization"),
        read_auth_token(headers, "x-api-key"),
    ]
    .into_iter()
    .flatten()
    .any(|token| keys.iter().any(|k| constant_time_eq(k, &token)));
    if ok {
        Ok(())
    } else {
        tracing::warn!("Auth Failed: No valid token found in Authorization or x-api-key headers.");
        Err(error_response(StatusCode::UNAUTHORIZED, "unauthorized"))
    }
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn read_auth_token(headers: &HeaderMap, key: &str) -> Option<String> {
    if let Some(val) = headers.get(key)
        && let Ok(s) = val.to_str()
    {
        if key == "authorization" && s.starts_with("Bearer ") {
            return Some(s[7..].to_string());
        }
        return Some(s.to_string());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::NewCredential;
    use std::sync::Arc;

    #[test]
    fn test_read_auth_token() {
        let mut headers = HeaderMap::new();
        headers.insert("x-api-key", "secret".parse().unwrap());
        assert_eq!(
            read_auth_token(&headers, "x-api-key"),
            Some("secret".to_string())
        );

        let mut headers = HeaderMap::new();
        headers.insert("authorization", "Bearer token".parse().unwrap());
        assert_eq!(
            read_auth_token(&headers, "authorization"),
            Some("token".to_string())
        );
    }

    #[test]
    fn constant_time_eq_works() {
        assert!(constant_time_eq("abc", "abc"));
        assert!(!constant_time_eq("abc", "abd"));
        assert!(!constant_time_eq("abc", "abcd"));
    }

    fn state_with(keys: &[&str]) -> (tempfile::TempDir, Arc<AppState>) {
        let dir = tempfile::tempdir().unwrap();
        let mut config = super::super::test_fixtures::create_test_config();
        config.global.auth_keys = keys.iter().map(|k| k.to_string()).collect();
        config.data_dir = dir.path().to_string_lossy().to_string();
        let state = super::super::build_state(config).unwrap();
        (dir, state)
    }

    fn add_owner(state: &AppState) -> String {
        let user = state
            .database
            .bootstrap_owner(
                "u1",
                "o@example.com",
                &NewCredential {
                    id: "c1".into(),
                    passkey_json: "{}".into(),
                    label: None,
                },
            )
            .unwrap();
        state
            .database
            .create_admin_session(&user.id, 3600, None)
            .unwrap()
    }

    fn h(pairs: &[(&'static str, String)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (k, v) in pairs {
            headers.insert(*k, v.parse().unwrap());
        }
        headers
    }

    fn status(r: Result<AdminPrincipal, Response<Body>>) -> Result<&'static str, StatusCode> {
        r.map(|p| match p {
            AdminPrincipal::Session(_) => "session",
            AdminPrincipal::ApiKey => "key",
            AdminPrincipal::Open => "open",
        })
        .map_err(|resp| resp.status())
    }

    #[test]
    fn open_only_before_any_admin_or_invite_ever_existed() {
        let (_d, state) = state_with(&[]);
        assert_eq!(
            status(authenticate_admin(&state, &HeaderMap::new())),
            Ok("open")
        );
        let token = add_owner(&state);
        assert_eq!(
            status(authenticate_admin(&state, &HeaderMap::new())),
            Err(StatusCode::UNAUTHORIZED)
        );
        let cookie = h(&[("cookie", format!("apex_cp_session={token}"))]);
        assert_eq!(status(authenticate_admin(&state, &cookie)), Ok("session"));

        // Removing the owner for CLI recovery must NOT fall back to open mode.
        state.database.delete_admin_user_force("u1").unwrap();
        assert_eq!(
            status(authenticate_admin(&state, &HeaderMap::new())),
            Err(StatusCode::UNAUTHORIZED)
        );
    }

    #[test]
    fn explicit_key_header_never_falls_back_to_session_cookie() {
        let (_d, state) = state_with(&["k1"]);
        let none = HeaderMap::new();
        assert_eq!(
            status(authenticate_admin(&state, &none)),
            Err(StatusCode::UNAUTHORIZED)
        );
        let key = h(&[("authorization", "Bearer k1".into())]);
        assert_eq!(status(authenticate_admin(&state, &key)), Ok("key"));
        let wrong = h(&[("x-api-key", "nope".into())]);
        assert_eq!(
            status(authenticate_admin(&state, &wrong)),
            Err(StatusCode::UNAUTHORIZED)
        );
        assert_eq!(
            status(authenticate_admin_with(&state, &none, Some("k1".into())).map(|(p, _)| p)),
            Ok("key")
        );

        let token = add_owner(&state);
        assert_eq!(status(authenticate_admin(&state, &key)), Ok("key"));
        let cookie = h(&[("cookie", format!("apex_cp_session={token}"))]);
        assert_eq!(status(authenticate_admin(&state, &cookie)), Ok("session"));

        // Both valid cookie AND invalid Authorization header → rejected (no cookie fallback).
        let mixed_invalid = h(&[
            ("cookie", format!("apex_cp_session={token}")),
            ("authorization", "Bearer bogus".into()),
        ]);
        assert_eq!(
            status(authenticate_admin(&state, &mixed_invalid)),
            Err(StatusCode::UNAUTHORIZED)
        );

        // Both valid cookie AND valid Authorization header → treated as ApiKey, NOT Session.
        let mixed_valid = h(&[
            ("cookie", format!("apex_cp_session={token}")),
            ("authorization", "Bearer k1".into()),
        ]);
        assert_eq!(status(authenticate_admin(&state, &mixed_valid)), Ok("key"));
        assert_eq!(
            require_owner_session(&state, &mixed_valid)
                .unwrap_err()
                .status(),
            StatusCode::FORBIDDEN
        );

        let stale = h(&[("cookie", "apex_cp_session=deadbeef".into())]);
        assert_eq!(
            status(authenticate_admin(&state, &stale)),
            Err(StatusCode::UNAUTHORIZED)
        );
    }

    #[test]
    fn admin_management_requires_session() {
        let (_d, state) = state_with(&["k1"]);
        let key = h(&[("authorization", "Bearer k1".into())]);
        assert_eq!(
            require_owner_session(&state, &key).unwrap_err().status(),
            StatusCode::FORBIDDEN
        );
        let token = add_owner(&state);
        let cookie = h(&[("cookie", format!("apex_cp_session={token}"))]);
        assert!(require_owner_session(&state, &cookie).is_ok());
        assert!(has_valid_admin_key(&state, &key));
        assert!(!has_valid_admin_key(&state, &cookie));
    }
}
