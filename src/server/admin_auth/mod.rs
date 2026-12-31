//! Passkey (WebAuthn) authentication for control-plane administrators.
//!
//! - `mod.rs`: shared state (in-flight ceremonies + burst rate limit), the
//!   session cookie, the WebAuthn instance built from config, and the CSRF +
//!   sliding-cookie middleware.
//! - `handlers.rs`: the public `/api/cp/auth/*` endpoints (status, bootstrap,
//!   invite redemption, login/logout, self-service passkeys).
//!
//! Who may do what is decided in `super::auth::authenticate_admin`; the admin
//! management CRUD lives in `super::admin::admins`.

mod handlers;

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, Response, StatusCode, header};
use axum::middleware::Next;
use serde::de::DeserializeOwned;
use serde_json::Value;
use webauthn_rs::prelude::{
    PasskeyAuthentication, PasskeyRegistration, Url, Webauthn, WebauthnBuilder,
};

use crate::config::Config;
use crate::database::{AdminStoreError, validate_admin_email};

use super::AppState;
use super::errors::error_response;

pub(super) use handlers::{
    handle_auth_add_passkey_finish, handle_auth_add_passkey_start, handle_auth_bootstrap_finish,
    handle_auth_bootstrap_start, handle_auth_delete_passkey, handle_auth_invite_finish,
    handle_auth_invite_peek, handle_auth_invite_start, handle_auth_list_passkeys,
    handle_auth_login_finish, handle_auth_login_start, handle_auth_logout, handle_auth_status,
};

pub(crate) const SESSION_COOKIE: &str = "apex_cp_session";
/// Maximum ceremony-start attempts per client bucket per minute.
const MAX_CEREMONY_STARTS_PER_MINUTE: u32 = 60;

/// Registration ceremonies (`bootstrap`, `invite`, `add_passkey`), isolated from
/// unauthenticated login traffic so a flood of `/login/start` calls cannot
/// evict an administrator's in-flight registration.
#[derive(Clone)]
pub(crate) enum RegistrationCeremony {
    Bootstrap {
        email: String,
        user_id: String,
        reg: PasskeyRegistration,
    },
    Invite {
        token: String,
        user_id: String,
        reg: PasskeyRegistration,
    },
    AddPasskey {
        user_id: String,
        reg: PasskeyRegistration,
    },
}

#[derive(Clone)]
pub(crate) struct LoginCeremony {
    pub(crate) user_id: String,
    pub(crate) auth: PasskeyAuthentication,
}

/// Process-local admin-auth state. Ceremonies are short-lived (5 minutes) and
/// single-use; a gateway restart simply makes in-flight ones fail.
pub(crate) struct AdminAuthState {
    registrations: moka::sync::Cache<String, RegistrationCeremony>,
    logins: moka::sync::Cache<String, LoginCeremony>,
    rate_buckets: moka::sync::Cache<String, u32>,
}

impl Default for AdminAuthState {
    fn default() -> Self {
        Self {
            registrations: moka::sync::Cache::builder()
                .max_capacity(1_000)
                .time_to_live(Duration::from_secs(300))
                .build(),
            logins: moka::sync::Cache::builder()
                .max_capacity(10_000)
                .time_to_live(Duration::from_secs(300))
                .build(),
            rate_buckets: moka::sync::Cache::builder()
                .max_capacity(10_000)
                .time_to_live(Duration::from_secs(60))
                .build(),
        }
    }
}

impl AdminAuthState {
    pub(crate) fn put_registration(&self, ceremony: RegistrationCeremony) -> String {
        let id = crate::database::to_hex(uuid::Uuid::new_v4().as_bytes());
        self.registrations.insert(id.clone(), ceremony);
        id
    }

    pub(crate) fn take_registration(&self, id: &str) -> Option<RegistrationCeremony> {
        self.registrations.remove(id)
    }

    pub(crate) fn put_login(&self, ceremony: LoginCeremony) -> String {
        let id = crate::database::to_hex(uuid::Uuid::new_v4().as_bytes());
        self.logins.insert(id.clone(), ceremony);
        id
    }

    pub(crate) fn take_login(&self, id: &str) -> Option<LoginCeremony> {
        self.logins.remove(id)
    }

    /// Lightweight per-source burst guard for `/api/cp/auth/*/start`.
    /// Uses the rightmost non-empty `X-Forwarded-For` entry (the address appended
    /// by the immediate reverse proxy) so clients cannot bypass the limit by
    /// prepending spoofed IPs.
    pub(crate) fn check_rate_limit(&self, headers: &HeaderMap) -> Result<(), Response<Body>> {
        let bucket = headers
            .get_all("x-forwarded-for")
            .iter()
            .rev()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.rsplit(','))
            .map(str::trim)
            .find(|v| !v.is_empty())
            .or_else(|| {
                headers
                    .get("x-real-ip")
                    .and_then(|v| v.to_str().ok())
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
            })
            .unwrap_or("local")
            .to_string();
        let next = self
            .rate_buckets
            .get(&bucket)
            .unwrap_or(0)
            .saturating_add(1);
        self.rate_buckets.insert(bucket, next);
        if next > MAX_CEREMONY_STARTS_PER_MINUTE {
            return Err(error_response(
                StatusCode::TOO_MANY_REQUESTS,
                "too many authentication attempts; please wait a minute",
            ));
        }
        Ok(())
    }
}

pub(crate) fn build_webauthn(config: &Config) -> Result<Webauthn, String> {
    let admin_auth = &config.global.admin_auth;
    let rp_id = admin_auth.effective_rp_id();
    let origins = admin_auth.effective_origins(&config.global.listen);
    let parsed: Vec<Url> = origins
        .iter()
        .map(|o| Url::parse(o).map_err(|e| format!("invalid origin {o:?}: {e}")))
        .collect::<Result<_, _>>()?;
    let first = parsed.first().ok_or("no admin_auth origins configured")?;
    let mut builder = WebauthnBuilder::new(&rp_id, first)
        .map_err(|e| format!("invalid admin_auth rp_id/origin: {e}"))?
        .rp_name(&admin_auth.rp_name);
    for extra in parsed.iter().skip(1) {
        builder = builder.append_allowed_origin(extra);
    }
    builder
        .build()
        .map_err(|e| format!("failed to build WebAuthn: {e}"))
}

pub(crate) fn session_ttl_secs(config: &Config) -> i64 {
    i64::try_from(config.global.admin_auth.session_ttl_hours)
        .unwrap_or(12)
        .saturating_mul(3600)
}

pub(crate) fn invite_ttl_secs(config: &Config) -> i64 {
    i64::try_from(config.global.admin_auth.invite_ttl_hours)
        .unwrap_or(24)
        .saturating_mul(3600)
}

/// Extract all non-empty values for cookie `name`. Decodes each `;`-delimited
/// pair independently so non-UTF-8 bytes in an unrelated cookie cannot drop the
/// entire `Cookie` header, and returns every candidate so a stale or empty
/// parent-path cookie cannot shadow a valid session cookie.
pub(crate) fn read_cookies(headers: &HeaderMap, name: &str) -> Vec<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .flat_map(|v| v.as_bytes().split(|&b| b == b';'))
        .filter_map(|raw| std::str::from_utf8(raw).ok())
        .filter_map(|pair| pair.trim().split_once('='))
        .filter(|(k, _)| k.trim() == name)
        .map(|(_, v)| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .collect()
}

pub(crate) fn request_origin(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .filter(|v| *v != "null")
        .map(|v| {
            Url::parse(v.trim())
                .map(|u| u.origin().ascii_serialization())
                .unwrap_or_else(|_| v.trim().trim_end_matches('/').to_string())
        })
}

pub(crate) fn origin_allowed(config: &Config, origin: &str) -> bool {
    config
        .global
        .admin_auth
        .effective_origins(&config.global.listen)
        .iter()
        .any(|o| o == origin)
}

/// Require an `Origin` header that matches `admin_auth.rp_origins` (with an
/// actionable configuration hint when it does not).
pub(crate) fn check_ceremony_origin(
    config: &Config,
    headers: &HeaderMap,
) -> Result<(), Response<Body>> {
    match request_origin(headers) {
        Some(origin) if origin_allowed(config, &origin) => Ok(()),
        Some(origin) => {
            let allowed = config
                .global
                .admin_auth
                .effective_origins(&config.global.listen)
                .join(", ");
            Err(error_response(
                StatusCode::BAD_REQUEST,
                &format!(
                    "passkeys are not enabled for origin {origin}; allowed: {allowed}. \
                     Set global.admin_auth.rp_id and rp_origins in config.json"
                ),
            ))
        }
        None => Err(error_response(
            StatusCode::FORBIDDEN,
            "missing or invalid Origin header",
        )),
    }
}

fn wants_secure_cookie(config: &Config, headers: &HeaderMap) -> bool {
    let forwarded_https = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("https"));
    let all_origins_https = {
        let origins = config
            .global
            .admin_auth
            .effective_origins(&config.global.listen);
        !origins.is_empty() && origins.iter().all(|o| o.starts_with("https://"))
    };
    request_origin(headers).is_some_and(|o| o.starts_with("https://"))
        || forwarded_https
        || all_origins_https
}

pub(crate) fn session_cookie(
    token: &str,
    max_age_secs: i64,
    config: &Config,
    headers: &HeaderMap,
) -> HeaderValue {
    let secure = if wants_secure_cookie(config, headers) {
        "; Secure"
    } else {
        ""
    };
    HeaderValue::from_str(&format!(
        "{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age_secs}{secure}"
    ))
    .expect("cookie is ASCII")
}

pub(crate) fn clear_session_cookie(config: &Config, headers: &HeaderMap) -> HeaderValue {
    let secure = if wants_secure_cookie(config, headers) {
        "; Secure"
    } else {
        ""
    };
    HeaderValue::from_str(&format!(
        "{SESSION_COOKIE}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0{secure}"
    ))
    .expect("cookie is ASCII")
}

pub(crate) fn json_response(status: StatusCode, body: Value) -> Response<Body> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(body.to_string()))
        .unwrap()
}

pub(crate) fn parse_json<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, Response<Body>> {
    serde_json::from_slice(bytes).map_err(|e| {
        error_response(
            StatusCode::BAD_REQUEST,
            &format!("invalid request body: {e}"),
        )
    })
}

pub(crate) fn store_error_response(err: AdminStoreError) -> Response<Body> {
    let status = match err {
        AdminStoreError::EmailTaken
        | AdminStoreError::AlreadyInitialized
        | AdminStoreError::OwnerExists
        | AdminStoreError::CannotRemoveOwner
        | AdminStoreError::LastCredential
        | AdminStoreError::MaxCredentialsReached
        | AdminStoreError::CredentialExists => StatusCode::CONFLICT,
        AdminStoreError::ClonedCredential => StatusCode::UNAUTHORIZED,
        AdminStoreError::InviteInvalid => StatusCode::GONE,
        AdminStoreError::NotFound => StatusCode::NOT_FOUND,
        AdminStoreError::Db(ref e) => {
            tracing::error!("admin store error: {e}");
            return error_response(StatusCode::INTERNAL_SERVER_ERROR, "internal error");
        }
    };
    error_response(status, &err.to_string())
}

pub(crate) fn normalize_email(raw: &str) -> Result<String, Response<Body>> {
    validate_admin_email(raw)
        .ok_or_else(|| error_response(StatusCode::BAD_REQUEST, "invalid email address"))
}

/// Whether the request explicitly presents an API-key header (`Authorization`
/// or `x-api-key`), in which case session cookies are ignored completely.
pub(crate) fn has_explicit_key_header(headers: &HeaderMap) -> bool {
    headers.contains_key(header::AUTHORIZATION) || headers.contains_key("x-api-key")
}

/// CSRF guard + sliding-session cookie refresh for `/admin/*` and `/api/cp/*`.
///
/// 1. Every state-changing request under `/api/cp/auth/*` must present an
///    allowed `Origin` (blocks `Origin: null` and Login CSRF).
/// 2. Every other state-changing request that authenticates via the session
///    cookie (no explicit API-key header) must also present an allowed `Origin`.
/// 3. When a cookie-authenticated request slides the session's server-side
///    expiry past its half-life, re-emit `Set-Cookie` so the browser's
///    `Max-Age` slides in lockstep.
pub(crate) async fn csrf_guard(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response<Body> {
    let method = req.method();
    let safe = matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS);
    let path = req.uri().path();
    let headers = req.headers();
    let cookies = if has_explicit_key_header(headers) {
        Vec::new()
    } else {
        read_cookies(headers, SESSION_COOKIE)
    };
    let is_auth_mutation = !safe && path.starts_with("/api/cp/auth/");
    let is_cookie_mutation = !safe && !cookies.is_empty();
    if is_auth_mutation {
        let config = state.config.read().unwrap();
        if let Err(resp) = check_ceremony_origin(&config, headers) {
            tracing::warn!("CSRF guard rejected {} {}", method, path);
            return resp;
        }
    } else if is_cookie_mutation {
        let config = state.config.read().unwrap();
        let ok = request_origin(headers).is_some_and(|o| origin_allowed(&config, &o));
        if !ok {
            tracing::warn!("CSRF guard rejected {} {}", method, path);
            return error_response(StatusCode::FORBIDDEN, "origin not allowed");
        }
    }

    let slid_cookie = if !cookies.is_empty() && path != "/api/cp/auth/logout" {
        let config = state.config.read().unwrap().clone();
        let ttl = session_ttl_secs(&config);
        state
            .database
            .resolve_admin_sessions(&cookies, ttl)
            .ok()
            .flatten()
            .and_then(|(_, slid)| slid)
            .map(|s| session_cookie(&s.token, s.max_age_secs, &config, headers))
    } else {
        None
    };

    let mut resp = next.run(req).await;
    if let Some(cookie) = slid_cookie
        && !resp.headers().contains_key(header::SET_COOKIE)
    {
        resp.headers_mut().insert(header::SET_COOKIE, cookie);
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.append(*k, v.parse().unwrap());
        }
        h
    }

    #[test]
    fn reads_all_non_empty_cookies_resiliently() {
        let h = headers(&[("cookie", "a=1; apex_cp_session=; apex_cp_session=abc ; b=2")]);
        assert_eq!(read_cookies(&h, SESSION_COOKIE), vec!["abc"]);
        let h = headers(&[
            ("cookie", "apex_cp_session=stale"),
            ("cookie", "apex_cp_session=fresh"),
        ]);
        assert_eq!(read_cookies(&h, SESSION_COOKIE), vec!["stale", "fresh"]);
        let h = headers(&[("cookie", "apex_cp_session=")]);
        assert!(read_cookies(&h, SESSION_COOKIE).is_empty());
        assert!(read_cookies(&HeaderMap::new(), SESSION_COOKIE).is_empty());
    }

    #[test]
    fn cookie_is_secure_over_https_or_forwarded_proto() {
        let mut config = super::super::test_fixtures::create_test_config();
        config.global.listen = "0.0.0.0:12356".into();
        let plain = session_cookie(
            "t",
            60,
            &config,
            &headers(&[("origin", "http://localhost:12356")]),
        );
        let s = plain.to_str().unwrap();
        assert!(
            s.contains("HttpOnly") && s.contains("SameSite=Strict") && s.contains("Max-Age=60")
        );
        assert!(!s.contains("Secure"));

        let tls = session_cookie(
            "t",
            60,
            &config,
            &headers(&[("x-forwarded-proto", "https, http")]),
        );
        assert!(tls.to_str().unwrap().ends_with("; Secure"));
        let cleared =
            clear_session_cookie(&config, &headers(&[("origin", "https://gw.example.com")]));
        assert!(cleared.to_str().unwrap().ends_with("; Secure"));
    }

    #[test]
    fn email_validation() {
        assert_eq!(normalize_email(" A@Example.COM ").unwrap(), "a@example.com");
        for bad in ["", "a", "a@b", "@b.com", "a b@c.com", "a@.com", "a@com."] {
            assert!(normalize_email(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn webauthn_builds_from_default_and_custom_config() {
        let mut config = super::super::test_fixtures::create_test_config();
        config.global.listen = "0.0.0.0:12356".into();
        assert!(build_webauthn(&config).is_ok());
        assert!(origin_allowed(&config, "http://localhost:12356"));
        assert!(!origin_allowed(&config, "http://evil.test"));

        config.global.admin_auth.rp_id = Some("example.com".into());
        config.global.admin_auth.rp_origins = vec!["https://GW.Example.com:443/".into()];
        assert!(
            config
                .global
                .admin_auth
                .validate(&config.global.listen)
                .is_ok()
        );
        assert!(build_webauthn(&config).is_ok());
        assert!(origin_allowed(&config, "https://gw.example.com"));

        config.global.admin_auth.rp_origins = vec!["https://gw.example.com/cp".into()];
        assert!(
            config
                .global
                .admin_auth
                .validate(&config.global.listen)
                .is_err()
        );

        config.global.admin_auth.rp_origins = vec!["https://other.test".into()];
        assert!(build_webauthn(&config).is_err());
    }

    #[test]
    fn ceremonies_are_single_use_and_isolated() {
        let state = AdminAuthState::default();
        let config = super::super::test_fixtures::create_test_config();
        let webauthn = build_webauthn(&config).unwrap();
        let (_, reg) = webauthn
            .start_passkey_registration(uuid::Uuid::new_v4(), "a@b.co", "a@b.co", None)
            .unwrap();
        let id = state.put_registration(RegistrationCeremony::AddPasskey {
            user_id: "u".into(),
            reg,
        });
        assert!(state.take_login(&id).is_none());
        assert!(state.take_registration(&id).is_some());
        assert!(state.take_registration(&id).is_none());
    }

    #[test]
    fn rate_limit_uses_rightmost_xff_to_prevent_spoofing() {
        let state = AdminAuthState::default();
        for i in 0..MAX_CEREMONY_STARTS_PER_MINUTE {
            let xff = format!("203.0.113.{}, 198.51.100.10", i % 250);
            let h = headers(&[("x-forwarded-for", &xff)]);
            assert!(
                state.check_rate_limit(&h).is_ok(),
                "attempt {i} should pass"
            );
        }
        let spoofed = headers(&[("x-forwarded-for", "192.0.2.99, 198.51.100.10")]);
        assert_eq!(
            state.check_rate_limit(&spoofed).unwrap_err().status(),
            StatusCode::TOO_MANY_REQUESTS
        );
    }
}
