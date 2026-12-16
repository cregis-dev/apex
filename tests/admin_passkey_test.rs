//! End-to-end passkey administrator flow over the real HTTP router, using a
//! software authenticator in place of a browser:
//! bootstrap with the admin key → owner invites an admin → admin redeems →
//! role enforcement → logout / login → removal kills the session.

mod common;
use common::*;

use apex::server::{build_app, build_state};
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use serde_json::{Value, json};
use tower::ServiceExt;
use webauthn_authenticator_rs::WebauthnAuthenticator;
use webauthn_authenticator_rs::softpasskey::SoftPasskey;
use webauthn_rs::prelude::{CreationChallengeResponse, RequestChallengeResponse, Url};

const ORIGIN: &str = "http://localhost:12356";
const ADMIN_KEY: &str = "sk-admin-test";

struct Resp {
    status: StatusCode,
    cookie: Option<String>,
    body: Value,
}

async fn call(
    app: &Router,
    method: &str,
    uri: &str,
    auth: &[(&str, &str)],
    body: Option<Value>,
) -> Resp {
    let mut req = Request::builder().method(method).uri(uri);
    for (k, v) in auth {
        req = req.header(*k, *v);
    }
    if body.is_some() {
        req = req.header(header::CONTENT_TYPE, "application/json");
    }
    let req = req
        .body(body.map_or_else(Body::empty, |b| Body::from(b.to_string())))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let cookie = resp
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .map(str::to_string);
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Resp {
        status,
        cookie,
        body,
    }
}

async fn register(
    app: &Router,
    authn: &mut SoftPasskey,
    start_uri: &str,
    finish_uri: &str,
    auth: &[(&str, &str)],
    start_body: Option<Value>,
) -> Resp {
    let start = call(app, "POST", start_uri, auth, start_body).await;
    assert_eq!(start.status, StatusCode::OK, "{start_uri}: {}", start.body);
    let options: CreationChallengeResponse =
        serde_json::from_value(start.body["options"].clone()).unwrap();
    let credential = authn
        .do_registration(Url::parse(ORIGIN).unwrap(), options)
        .expect("soft authenticator registration");
    call(
        app,
        "POST",
        finish_uri,
        auth,
        Some(json!({ "ceremony_id": start.body["ceremony_id"], "credential": credential })),
    )
    .await
}

async fn login(app: &Router, authn: &mut SoftPasskey, email: &str) -> Resp {
    let origin = [("origin", ORIGIN)];
    let start = call(
        app,
        "POST",
        "/api/cp/auth/login/start",
        &origin,
        Some(json!({ "email": email })),
    )
    .await;
    assert_eq!(start.status, StatusCode::OK, "{}", start.body);
    let options: RequestChallengeResponse =
        serde_json::from_value(start.body["options"].clone()).unwrap();
    let credential = authn
        .do_authentication(Url::parse(ORIGIN).unwrap(), options)
        .expect("soft authenticator assertion");
    call(
        app,
        "POST",
        "/api/cp/auth/login/finish",
        &origin,
        Some(json!({ "ceremony_id": start.body["ceremony_id"], "credential": credential })),
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn passkey_admin_lifecycle() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = base_config();
    config.global.auth_keys = vec![ADMIN_KEY.to_string()];
    config.data_dir = dir.path().to_string_lossy().to_string();
    let app = build_app(build_state(config).unwrap());

    let key = format!("Bearer {ADMIN_KEY}");
    let key_hdr = [("authorization", key.as_str()), ("origin", ORIGIN)];

    // Fresh system: not initialized, key required, admin key works for config APIs.
    let status = call(&app, "GET", "/api/cp/auth/status", &[], None).await;
    assert_eq!(status.body["initialized"], false);
    assert_eq!(status.body["key_configured"], true);
    assert_eq!(status.body["open_mode"], false);
    assert_eq!(status.body["me"], Value::Null);
    assert_eq!(
        call(&app, "GET", "/admin/teams", &[], None).await.status,
        StatusCode::UNAUTHORIZED
    );

    // Bootstrap needs the admin key.
    let no_key = call(
        &app,
        "POST",
        "/api/cp/auth/bootstrap/start",
        &[("origin", ORIGIN)],
        Some(json!({ "email": "owner@example.com" })),
    )
    .await;
    assert_eq!(no_key.status, StatusCode::UNAUTHORIZED);

    // A wrong origin gets an actionable error before any ceremony starts.
    let bad_origin = call(
        &app,
        "POST",
        "/api/cp/auth/bootstrap/start",
        &[
            ("authorization", key.as_str()),
            ("origin", "http://10.0.0.5:12356"),
        ],
        Some(json!({ "email": "owner@example.com" })),
    )
    .await;
    assert_eq!(bad_origin.status, StatusCode::BAD_REQUEST);

    let mut owner_key = SoftPasskey::new(true);
    let boot = register(
        &app,
        &mut owner_key,
        "/api/cp/auth/bootstrap/start",
        "/api/cp/auth/bootstrap/finish",
        &key_hdr,
        Some(json!({ "email": "Owner@Example.com" })),
    )
    .await;
    assert_eq!(boot.status, StatusCode::OK, "{}", boot.body);
    assert_eq!(boot.body["me"]["email"], "owner@example.com");
    assert_eq!(boot.body["me"]["role"], "owner");
    let owner_cookie = boot.cookie.expect("session cookie");
    assert!(owner_cookie.starts_with("apex_cp_session="));
    let owner = [("cookie", owner_cookie.as_str()), ("origin", ORIGIN)];

    // Bootstrap is now closed.
    let again = call(
        &app,
        "POST",
        "/api/cp/auth/bootstrap/start",
        &key_hdr,
        Some(json!({ "email": "x@example.com" })),
    )
    .await;
    assert_eq!(again.status, StatusCode::CONFLICT);

    // Session works everywhere the admin key does; key still works for config.
    let status = call(&app, "GET", "/api/cp/auth/status", &owner, None).await;
    assert_eq!(status.body["initialized"], true);
    assert_eq!(status.body["me"]["email"], "owner@example.com");
    assert_eq!(
        call(&app, "GET", "/admin/teams", &owner, None).await.status,
        StatusCode::OK
    );
    assert_eq!(
        call(&app, "GET", "/api/cp/info", &owner, None).await.status,
        StatusCode::OK
    );
    assert_eq!(
        call(&app, "GET", "/api/dashboard/records", &owner, None)
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        call(&app, "GET", "/admin/teams", &key_hdr, None)
            .await
            .status,
        StatusCode::OK
    );

    // ...but the admin key cannot manage administrators.
    assert_eq!(
        call(&app, "GET", "/admin/admins", &key_hdr, None)
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            &app,
            "POST",
            "/admin/admins/invites",
            &key_hdr,
            Some(json!({ "email": "evil@example.com", "role": "owner" }))
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );

    // CSRF: a cookie-authenticated write without an allowed Origin is refused,
    // and attaching a dummy Authorization header cannot bypass CSRF or fall back
    // to the session cookie.
    let csrf = call(
        &app,
        "POST",
        "/admin/admins/invites",
        &[("cookie", owner_cookie.as_str())],
        Some(json!({ "email": "b@example.com" })),
    )
    .await;
    assert_eq!(csrf.status, StatusCode::FORBIDDEN);
    let csrf_with_dummy_key = call(
        &app,
        "POST",
        "/admin/admins/invites",
        &[
            ("cookie", owner_cookie.as_str()),
            ("authorization", "Bearer bogus"),
        ],
        Some(json!({ "email": "b@example.com" })),
    )
    .await;
    assert_eq!(csrf_with_dummy_key.status, StatusCode::UNAUTHORIZED);

    // Login CSRF: `/api/cp/auth/*` POSTs without an allowed Origin (including `Origin: null`) are refused.
    let null_origin_login = call(
        &app,
        "POST",
        "/api/cp/auth/login/start",
        &[("origin", "null")],
        Some(json!({ "email": "owner@example.com" })),
    )
    .await;
    assert_eq!(null_origin_login.status, StatusCode::FORBIDDEN);

    // Model proxy endpoints never accept the control-plane session cookie.
    assert_eq!(
        call(
            &app,
            "POST",
            "/v1/chat/completions",
            &owner,
            Some(json!({ "model": "gpt-4o", "messages": [] }))
        )
        .await
        .status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(&app, "GET", "/v1/models", &owner, None).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(
            &app,
            "POST",
            "/gemini/v1beta/models/gemini-2.0-flash:generateContent",
            &owner,
            Some(json!({ "contents": [] }))
        )
        .await
        .status,
        StatusCode::UNAUTHORIZED
    );

    // Owner invites an admin.
    let invite = call(
        &app,
        "POST",
        "/admin/admins/invites",
        &owner,
        Some(json!({ "email": "b@example.com", "role": "admin" })),
    )
    .await;
    assert_eq!(invite.status, StatusCode::CREATED, "{}", invite.body);
    let link = invite.body["link"].as_str().unwrap().to_string();
    assert!(
        link.starts_with("http://localhost:12356/cp/#/invite/"),
        "{link}"
    );
    let token = link.rsplit('/').next().unwrap().to_string();
    let pending = call(&app, "GET", "/admin/admins/invites", &owner, None).await;
    assert_eq!(pending.body["data"].as_array().unwrap().len(), 1);

    // Duplicate invite for an existing admin email is refused.
    let dup = call(
        &app,
        "POST",
        "/admin/admins/invites",
        &owner,
        Some(json!({ "email": "owner@example.com" })),
    )
    .await;
    assert_eq!(dup.status, StatusCode::CONFLICT);

    // Invitee redeems the link.
    let peek = call(
        &app,
        "GET",
        &format!("/api/cp/auth/invite/{token}"),
        &[],
        None,
    )
    .await;
    assert_eq!(peek.status, StatusCode::OK);
    assert_eq!(peek.body["email"], "b@example.com");
    let mut b_key = SoftPasskey::new(true);
    let joined = register(
        &app,
        &mut b_key,
        &format!("/api/cp/auth/invite/{token}/start"),
        &format!("/api/cp/auth/invite/{token}/finish"),
        &[("origin", ORIGIN)],
        None,
    )
    .await;
    assert_eq!(joined.status, StatusCode::OK, "{}", joined.body);
    assert_eq!(joined.body["me"]["role"], "admin");
    let b_cookie = joined.cookie.unwrap();
    let b = [("cookie", b_cookie.as_str()), ("origin", ORIGIN)];

    // The link is single use.
    assert_eq!(
        call(
            &app,
            "GET",
            &format!("/api/cp/auth/invite/{token}"),
            &[],
            None
        )
        .await
        .status,
        StatusCode::GONE
    );

    // Admins can read the roster but not manage it.
    let roster = call(&app, "GET", "/admin/admins", &b, None).await;
    assert_eq!(roster.status, StatusCode::OK);
    assert_eq!(roster.body["data"].as_array().unwrap().len(), 2);
    assert_eq!(
        call(
            &app,
            "POST",
            "/admin/admins/invites",
            &b,
            Some(json!({ "email": "c@example.com" }))
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );

    // Logout, then sign back in with the passkey.
    let out = call(&app, "POST", "/api/cp/auth/logout", &owner, None).await;
    assert_eq!(out.status, StatusCode::OK);
    assert_eq!(
        call(&app, "GET", "/admin/teams", &owner, None).await.status,
        StatusCode::UNAUTHORIZED
    );
    let relogin = login(&app, &mut owner_key, "owner@example.com").await;
    assert_eq!(relogin.status, StatusCode::OK, "{}", relogin.body);
    let owner_cookie = relogin.cookie.unwrap();
    let owner = [("cookie", owner_cookie.as_str()), ("origin", ORIGIN)];

    // A passkey cannot sign in as someone else.
    let start = call(
        &app,
        "POST",
        "/api/cp/auth/login/start",
        &[("origin", ORIGIN)],
        Some(json!({ "email": "b@example.com" })),
    )
    .await;
    let options: RequestChallengeResponse =
        serde_json::from_value(start.body["options"].clone()).unwrap();
    assert!(
        owner_key
            .do_authentication(Url::parse(ORIGIN).unwrap(), options)
            .is_err(),
        "owner's authenticator has no credential for b"
    );

    // Unknown email.
    let unknown = call(
        &app,
        "POST",
        "/api/cp/auth/login/start",
        &[("origin", ORIGIN)],
        Some(json!({ "email": "nobody@example.com" })),
    )
    .await;
    assert_eq!(unknown.status, StatusCode::UNAUTHORIZED);

    // Subsequent invites cannot create another owner, and roles cannot be mutated.
    let owner_invite = call(
        &app,
        "POST",
        "/admin/admins/invites",
        &owner,
        Some(json!({ "email": "second-owner@example.com", "role": "owner" })),
    )
    .await;
    assert_eq!(owner_invite.status, StatusCode::BAD_REQUEST);

    // Owner removes the admin; removal kills the session.
    let admins = call(&app, "GET", "/admin/admins", &owner, None).await;
    let b_id = admins.body["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["email"] == "b@example.com")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let owner_id = admins.body["me"].as_str().unwrap().to_string();
    assert_eq!(
        call(
            &app,
            "PATCH",
            &format!("/admin/admins/{b_id}"),
            &owner,
            Some(json!({ "role": "owner" }))
        )
        .await
        .status,
        StatusCode::METHOD_NOT_ALLOWED
    );
    assert_eq!(
        call(
            &app,
            "DELETE",
            &format!("/admin/admins/{owner_id}"),
            &owner,
            None
        )
        .await
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        call(
            &app,
            "DELETE",
            &format!("/admin/admins/{b_id}"),
            &owner,
            None
        )
        .await
        .status,
        StatusCode::OK
    );
    assert_eq!(
        call(&app, "GET", "/admin/teams", &b, None).await.status,
        StatusCode::UNAUTHORIZED
    );

    // Self-service: add a 2nd and 3rd passkey (max 3), reject the 4th, then remove the 1st.
    let mut second_key = SoftPasskey::new(true);
    let added = register(
        &app,
        &mut second_key,
        "/api/cp/auth/passkeys/start",
        "/api/cp/auth/passkeys/finish",
        &owner,
        None,
    )
    .await;
    assert_eq!(added.status, StatusCode::OK, "{}", added.body);
    let mut third_key = SoftPasskey::new(true);
    let added_third = register(
        &app,
        &mut third_key,
        "/api/cp/auth/passkeys/start",
        "/api/cp/auth/passkeys/finish",
        &owner,
        None,
    )
    .await;
    assert_eq!(added_third.status, StatusCode::OK, "{}", added_third.body);
    let fourth = call(&app, "POST", "/api/cp/auth/passkeys/start", &owner, None).await;
    assert_eq!(fourth.status, StatusCode::CONFLICT, "{}", fourth.body);

    let keys = call(&app, "GET", "/api/cp/auth/passkeys", &owner, None).await;
    let keys = keys.body["data"].as_array().unwrap().clone();
    assert_eq!(keys.len(), 3);
    let first_id = keys[0]["id"].as_str().unwrap();
    assert_eq!(
        call(
            &app,
            "DELETE",
            &format!("/api/cp/auth/passkeys/{first_id}"),
            &owner,
            None
        )
        .await
        .status,
        StatusCode::OK
    );
    assert!(
        login(&app, &mut second_key, "owner@example.com")
            .await
            .status
            .is_success()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_mode_until_first_admin_then_locked() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = base_config();
    config.data_dir = dir.path().to_string_lossy().to_string();
    let state = build_state(config).unwrap();
    let app = build_app(state.clone());

    // No admin key, no admins: historical open behaviour.
    let status = call(&app, "GET", "/api/cp/auth/status", &[], None).await;
    assert_eq!(status.body["open_mode"], true);
    assert_eq!(
        call(&app, "GET", "/admin/teams", &[], None).await.status,
        StatusCode::OK
    );

    // Web bootstrap is refused without an admin key (CLI path instead).
    let boot = call(
        &app,
        "POST",
        "/api/cp/auth/bootstrap/start",
        &[("origin", ORIGIN)],
        Some(json!({ "email": "o@example.com" })),
    )
    .await;
    assert_eq!(boot.status, StatusCode::FORBIDDEN);

    // CLI-equivalent: create an owner invite directly in the store and redeem it.
    let (_, token) = state
        .database
        .create_admin_invite(
            "o@example.com",
            apex::database::AdminRole::Owner,
            "cli",
            3600,
        )
        .unwrap();
    let mut authn = SoftPasskey::new(true);
    let joined = register(
        &app,
        &mut authn,
        &format!("/api/cp/auth/invite/{token}/start"),
        &format!("/api/cp/auth/invite/{token}/finish"),
        &[("origin", ORIGIN)],
        None,
    )
    .await;
    assert_eq!(joined.status, StatusCode::OK, "{}", joined.body);
    assert_eq!(joined.body["me"]["role"], "owner");

    // Now anonymous access is gone, even with no admin key configured.
    assert_eq!(
        call(&app, "GET", "/admin/teams", &[], None).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(&app, "GET", "/metrics", &[], None).await.status,
        StatusCode::UNAUTHORIZED
    );
    let cookie = joined.cookie.unwrap();
    assert_eq!(
        call(
            &app,
            "GET",
            "/admin/teams",
            &[("cookie", cookie.as_str())],
            None
        )
        .await
        .status,
        StatusCode::OK
    );

    // Removing the owner for CLI recovery must NOT fall back into open mode.
    let owner_id = joined.body["me"]["id"].as_str().unwrap();
    state.database.delete_admin_user_force(owner_id).unwrap();
    assert_eq!(
        call(&app, "GET", "/admin/teams", &[], None).await.status,
        StatusCode::UNAUTHORIZED
    );
    let status = call(&app, "GET", "/api/cp/auth/status", &[], None).await;
    assert_eq!(status.body["open_mode"], false);
}
