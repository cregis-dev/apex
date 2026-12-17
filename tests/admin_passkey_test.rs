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

/// Minimal ES256 software passkey that emulates synced cloud passkeys (Apple
/// iCloud Keychain / Touch ID, Google Password Manager, 1Password):
/// `BE = 1` (backup-eligible), configurable `BS` (backed-up), `UV = 1`, `UP = 1`,
/// and `signCount = 0` permanently on registration and every assertion.
struct SyncedZeroCounterPasskey {
    cred_id: [u8; 32],
    signing_key: crypto_glue::ecdsa_p256::EcdsaP256SigningKey,
    public_x: Vec<u8>,
    public_y: Vec<u8>,
    backed_up: bool,
}

impl SyncedZeroCounterPasskey {
    fn new(backed_up: bool) -> Self {
        use crypto_glue::ecdsa_p256::{self, EcdsaP256PublicSec1Point, EcdsaP256SigningKey};
        use crypto_glue::rand::{self, Rng};

        let mut cred_id = [0u8; 32];
        rand::rng().fill_bytes(&mut cred_id);
        let key = ecdsa_p256::new_key();
        let point = EcdsaP256PublicSec1Point::from(key.public_key());
        let public_x = point.x().unwrap().to_vec();
        let public_y = point.y().unwrap().to_vec();
        let signing_key = EcdsaP256SigningKey::from(&key);
        Self {
            cred_id,
            signing_key,
            public_x,
            public_y,
            backed_up,
        }
    }

    fn b64(bytes: &[u8]) -> String {
        use base64::Engine;
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
    }

    fn sha256(bytes: &[u8]) -> [u8; 32] {
        use crypto_glue::s256::Sha256;
        use crypto_glue::traits::Digest;
        Sha256::digest(bytes).into()
    }

    fn register_json(&self, options: &Value) -> Value {
        let pk = &options["publicKey"];
        let challenge = pk["challenge"].as_str().expect("challenge");
        let rp_id = pk["rp"]["id"].as_str().expect("rp.id");

        let client_data_json = json!({
            "type": "webauthn.create",
            "challenge": challenge,
            "origin": ORIGIN,
            "crossOrigin": false,
        })
        .to_string();

        // COSE_Key (ES256 / P-256): { 1: 2, 3: -7, -1: 1, -2: x(32), -3: y(32) }
        let mut cose_key = vec![
            0xa5, // map(5)
            0x01, 0x02, // 1 (kty): 2 (EC2)
            0x03, 0x26, // 3 (alg): -7 (ES256)
            0x20, 0x01, // -1 (crv): 1 (P-256)
            0x21, 0x58, 0x20, // -2 (x): bstr(32)
        ];
        cose_key.extend_from_slice(&self.public_x);
        cose_key.extend_from_slice(&[0x22, 0x58, 0x20]); // -3 (y): bstr(32)
        cose_key.extend_from_slice(&self.public_y);

        // Flags: UP(0x01) | UV(0x04) | BE(0x08) | BS(0x10?) | AT(0x40)
        let flags: u8 = 0x01 | 0x04 | 0x08 | if self.backed_up { 0x10 } else { 0x00 } | 0x40;
        let mut auth_data = Vec::new();
        auth_data.extend_from_slice(&Self::sha256(rp_id.as_bytes()));
        auth_data.push(flags);
        auth_data.extend_from_slice(&0u32.to_be_bytes()); // signCount = 0
        auth_data.extend_from_slice(&[0u8; 16]); // AAGUID
        auth_data.extend_from_slice(&(self.cred_id.len() as u16).to_be_bytes());
        auth_data.extend_from_slice(&self.cred_id);
        auth_data.extend_from_slice(&cose_key);

        // Attestation object: { "fmt": "none", "attStmt": {}, "authData": bstr }
        assert!(auth_data.len() < 256);
        let mut attestation_object = vec![
            0xa3, // map(3)
            0x63,
            b'f',
            b'm',
            b't',
            0x64,
            b'n',
            b'o',
            b'n',
            b'e', // "fmt": "none"
            0x67,
            b'a',
            b't',
            b't',
            b'S',
            b't',
            b'm',
            b't',
            0xa0, // "attStmt": {}
            0x68,
            b'a',
            b'u',
            b't',
            b'h',
            b'D',
            b'a',
            b't',
            b'a',
            0x58,
            auth_data.len() as u8,
        ];
        attestation_object.extend_from_slice(&auth_data);

        let id = Self::b64(&self.cred_id);
        json!({
            "id": id,
            "rawId": id,
            "type": "public-key",
            "response": {
                "attestationObject": Self::b64(&attestation_object),
                "clientDataJSON": Self::b64(client_data_json.as_bytes()),
            },
            "extensions": {},
        })
    }

    fn authenticate_json(&self, options: &Value) -> Value {
        use crypto_glue::ecdsa_p256::EcdsaP256Signature;
        use crypto_glue::traits::Signer;

        let pk = &options["publicKey"];
        let challenge = pk["challenge"].as_str().expect("challenge");
        let rp_id = pk["rpId"].as_str().expect("rpId");

        let client_data_json = json!({
            "type": "webauthn.get",
            "challenge": challenge,
            "origin": ORIGIN,
            "crossOrigin": false,
        })
        .to_string();
        let client_data_hash = Self::sha256(client_data_json.as_bytes());

        // Flags: UP(0x01) | UV(0x04) | BE(0x08) | BS(0x10?)
        let flags: u8 = 0x01 | 0x04 | 0x08 | if self.backed_up { 0x10 } else { 0x00 };
        let mut auth_data = Vec::with_capacity(37);
        auth_data.extend_from_slice(&Self::sha256(rp_id.as_bytes()));
        auth_data.push(flags);
        auth_data.extend_from_slice(&0u32.to_be_bytes()); // signCount = 0 ALWAYS

        let mut signed = auth_data.clone();
        signed.extend_from_slice(&client_data_hash);
        let sig: EcdsaP256Signature = self.signing_key.sign(&signed);

        let id = Self::b64(&self.cred_id);
        json!({
            "id": id,
            "rawId": id,
            "type": "public-key",
            "response": {
                "authenticatorData": Self::b64(&auth_data),
                "clientDataJSON": Self::b64(client_data_json.as_bytes()),
                "signature": Self::b64(sig.to_der().as_bytes()),
            },
            "extensions": {},
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn synced_zero_counter_passkey_allows_repeated_logins() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = base_config();
    config.global.auth_keys = vec![ADMIN_KEY.to_string()];
    config.data_dir = dir.path().to_string_lossy().to_string();
    let app = build_app(build_state(config).unwrap());

    let key = format!("Bearer {ADMIN_KEY}");
    let key_hdr = [("authorization", key.as_str()), ("origin", ORIGIN)];
    let origin = [("origin", ORIGIN)];

    // Register initial owner with a synced passkey (BE=1, BS=0 initially, signCount=0).
    let mut synced = SyncedZeroCounterPasskey::new(false);
    let boot_start = call(
        &app,
        "POST",
        "/api/cp/auth/bootstrap/start",
        &key_hdr,
        Some(json!({ "email": "owner@example.com" })),
    )
    .await;
    assert_eq!(boot_start.status, StatusCode::OK, "{}", boot_start.body);
    let reg_cred = synced.register_json(&boot_start.body["options"]);
    let boot_finish = call(
        &app,
        "POST",
        "/api/cp/auth/bootstrap/finish",
        &key_hdr,
        Some(json!({
            "ceremony_id": boot_start.body["ceremony_id"],
            "credential": reg_cred,
            "label": "iCloud Keychain",
        })),
    )
    .await;
    assert_eq!(boot_finish.status, StatusCode::OK, "{}", boot_finish.body);

    // Consecutive sign-ins with signCount = 0 (unchanged flags, then BS 0 -> 1, then unchanged BS=1)
    // must all succeed instead of tripping false-positive ClonedCredential.
    for (attempt, backed_up) in [(1, false), (2, false), (3, true), (4, true)] {
        synced.backed_up = backed_up;
        let start = call(
            &app,
            "POST",
            "/api/cp/auth/login/start",
            &origin,
            Some(json!({ "email": "owner@example.com" })),
        )
        .await;
        assert_eq!(
            start.status,
            StatusCode::OK,
            "attempt {attempt}: {}",
            start.body
        );
        let assertion = synced.authenticate_json(&start.body["options"]);
        let finish = call(
            &app,
            "POST",
            "/api/cp/auth/login/finish",
            &origin,
            Some(json!({
                "ceremony_id": start.body["ceremony_id"],
                "credential": assertion,
            })),
        )
        .await;
        assert_eq!(
            finish.status,
            StatusCode::OK,
            "synced passkey login attempt {attempt} failed: {}",
            finish.body
        );
        let cookie = finish.cookie.expect("session cookie on synced login");
        let authed = [("cookie", cookie.as_str()), ("origin", ORIGIN)];
        assert_eq!(
            call(&app, "GET", "/admin/teams", &authed, None)
                .await
                .status,
            StatusCode::OK
        );
        let passkeys = call(&app, "GET", "/api/cp/auth/passkeys", &authed, None).await;
        assert_eq!(passkeys.status, StatusCode::OK);
        assert!(
            passkeys.body["data"][0]["last_used_at"].is_number(),
            "last_used_at should be stamped even when passkey_json does not change"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hardware_passkey_counter_regression_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = base_config();
    config.global.auth_keys = vec![ADMIN_KEY.to_string()];
    config.data_dir = dir.path().to_string_lossy().to_string();
    let app = build_app(build_state(config).unwrap());

    let key = format!("Bearer {ADMIN_KEY}");
    let key_hdr = [("authorization", key.as_str()), ("origin", ORIGIN)];
    let origin = [("origin", ORIGIN)];

    let mut hw_key = SoftPasskey::new(true);
    let boot = register(
        &app,
        &mut hw_key,
        "/api/cp/auth/bootstrap/start",
        "/api/cp/auth/bootstrap/finish",
        &key_hdr,
        Some(json!({ "email": "owner@example.com" })),
    )
    .await;
    assert_eq!(boot.status, StatusCode::OK, "{}", boot.body);

    // First sign-in advances stored counter from 0 -> 1.
    let first = login(&app, &mut hw_key, "owner@example.com").await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.body);

    // Start two concurrent login ceremonies while stored counter is 1.
    let c_old = call(
        &app,
        "POST",
        "/api/cp/auth/login/start",
        &origin,
        Some(json!({ "email": "owner@example.com" })),
    )
    .await;
    let c_new = call(
        &app,
        "POST",
        "/api/cp/auth/login/start",
        &origin,
        Some(json!({ "email": "owner@example.com" })),
    )
    .await;
    assert_eq!(c_old.status, StatusCode::OK);
    assert_eq!(c_new.status, StatusCode::OK);

    // Sign c_old at counter = 2, then c_new at counter = 3.
    let opts_old: RequestChallengeResponse =
        serde_json::from_value(c_old.body["options"].clone()).unwrap();
    let cred_counter_2 = hw_key
        .do_authentication(Url::parse(ORIGIN).unwrap(), opts_old)
        .unwrap();

    let opts_new: RequestChallengeResponse =
        serde_json::from_value(c_new.body["options"].clone()).unwrap();
    let cred_counter_3 = hw_key
        .do_authentication(Url::parse(ORIGIN).unwrap(), opts_new)
        .unwrap();

    // Finish c_new FIRST so the live SQLite credential row advances to counter = 3.
    let finish_new = call(
        &app,
        "POST",
        "/api/cp/auth/login/finish",
        &origin,
        Some(json!({
            "ceremony_id": c_new.body["ceremony_id"],
            "credential": cred_counter_3,
        })),
    )
    .await;
    assert_eq!(finish_new.status, StatusCode::OK, "{}", finish_new.body);

    // Now finishing c_old (counter = 2 against ceremony snapshot 1, but live DB is 3)
    // must be rejected as a counter anomaly with 401 and no session cookie.
    let finish_old = call(
        &app,
        "POST",
        "/api/cp/auth/login/finish",
        &origin,
        Some(json!({
            "ceremony_id": c_old.body["ceremony_id"],
            "credential": cred_counter_2,
        })),
    )
    .await;
    assert_eq!(
        finish_old.status,
        StatusCode::UNAUTHORIZED,
        "{}",
        finish_old.body
    );
    assert!(finish_old.cookie.is_none());
    assert!(
        finish_old.body["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("counter anomaly"),
        "unexpected error body: {}",
        finish_old.body
    );
}
