mod common;
use common::*;

use apex::config::{
    Channel, MatchSpec, ProviderType, Router as GatewayRouter, RouterRule, TargetChannel, Team,
    TeamPolicy, TeamRateLimit,
};
use apex::server::{build_app, build_state};
use axum::body::Body;
use axum::http::StatusCode;
use serde_json::json;
use tower::ServiceExt;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_openai_route_success() {
    let upstream = spawn_upstream_ok().await;
    ensure_upstream_ok(upstream, "/v1/chat/completions").await;
    let mut config = base_config();
    // Add team for strict auth
    std::sync::Arc::make_mut(&mut config.teams).push(Team {
        id: "test-team".to_string(),
        api_key: "vk_test".to_string(),
        policy: TeamPolicy {
            allowed_routers: vec!["r1".to_string()],
            allowed_models: None,
            limit_policy: None,
            rate_limit: None,
        },
        group: None,
        enabled: None,
    });
    std::sync::Arc::make_mut(&mut config.channels).push(Channel {
        name: "primary".to_string(),
        provider_type: ProviderType::Openai,
        base_url: base_url(upstream),
        api_key: "".to_string(),
        anthropic_base_url: None,
        responses_base_url: None,
        headers: None,
        model_map: None,
        models: None,
        timeouts: None,
        pricing: None,
    });
    std::sync::Arc::make_mut(&mut config.routers).push(GatewayRouter {
        name: "r1".to_string(),
        channels: vec![TargetChannel {
            name: "primary".to_string(),
            weight: 1,
        }],
        strategy: "round_robin".to_string(),
        metadata: None,
        fallback_channels: vec![],
        rules: vec![RouterRule {
            session_affinity: false,
            match_spec: MatchSpec {
                models: vec!["*".to_string()],
            },
            channels: vec![TargetChannel {
                name: "primary".to_string(),
                weight: 1,
            }],
            strategy: "priority".to_string(),
        }],
    });

    let state = build_state(config).unwrap();
    let app = build_app(state);
    let req = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("content-type", "application/json")
        .header("Authorization", "Bearer vk_test")
        .body(Body::from(json!({"model":"gpt-4"}).to_string()))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let (status, body) = response_text(resp).await;
    assert_eq!(status, StatusCode::OK, "{}", body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_openai_embeddings_route_forwards_path_and_body() {
    let (upstream, captures) = spawn_upstream_capture(
        StatusCode::OK,
        r#"{"object":"list","data":[{"object":"embedding","index":0,"embedding":[0.1,0.2,0.3]}],"model":"text-embedding-3-small","usage":{"prompt_tokens":4,"total_tokens":4}}"#,
    )
    .await;
    ensure_upstream_ok(upstream, "/v1/embeddings").await;

    let mut config = base_config();
    std::sync::Arc::make_mut(&mut config.teams).push(Team {
        id: "test-team".to_string(),
        api_key: "vk_test".to_string(),
        policy: TeamPolicy {
            allowed_routers: vec!["r1".to_string()],
            allowed_models: None,
            limit_policy: None,
            rate_limit: None,
        },
        group: None,
        enabled: None,
    });
    std::sync::Arc::make_mut(&mut config.channels).push(Channel {
        name: "primary".to_string(),
        provider_type: ProviderType::Openai,
        base_url: base_url(upstream),
        api_key: "".to_string(),
        anthropic_base_url: None,
        responses_base_url: None,
        headers: None,
        model_map: None,
        models: None,
        timeouts: None,
        pricing: None,
    });
    std::sync::Arc::make_mut(&mut config.routers).push(GatewayRouter {
        name: "r1".to_string(),
        channels: vec![TargetChannel {
            name: "primary".to_string(),
            weight: 1,
        }],
        strategy: "round_robin".to_string(),
        metadata: None,
        fallback_channels: vec![],
        rules: vec![RouterRule {
            session_affinity: false,
            match_spec: MatchSpec {
                models: vec!["*".to_string()],
            },
            channels: vec![TargetChannel {
                name: "primary".to_string(),
                weight: 1,
            }],
            strategy: "priority".to_string(),
        }],
    });

    let state = build_state(config).unwrap();
    let app = build_app(state);
    let req = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/embeddings")
        .header("content-type", "application/json")
        .header("Authorization", "Bearer vk_test")
        .body(Body::from(
            json!({
                "model":"text-embedding-3-small",
                "input":"hello embeddings"
            })
            .to_string(),
        ))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let (status, body) = response_text(resp).await;
    assert_eq!(status, StatusCode::OK, "{}", body);

    let body_value: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body_value["object"], "list");
    assert_eq!(body_value["data"][0]["object"], "embedding");

    let captured = captures.lock().unwrap();
    let captured_post = captured
        .iter()
        .find(|request| request.method == "POST")
        .expect("expected captured POST request");
    assert_eq!(captured_post.path, "/v1/embeddings");
    let captured_body: serde_json::Value = serde_json::from_str(&captured_post.body).unwrap();
    assert_eq!(captured_body["model"], "text-embedding-3-small");
    assert_eq!(captured_body["input"], "hello embeddings");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_global_auth_required() {
    let upstream = spawn_upstream_ok().await;
    let mut config = base_config();
    config.global.auth_keys = vec!["key1".to_string()];
    std::sync::Arc::make_mut(&mut config.routers).push(GatewayRouter {
        name: "r1".to_string(),
        channels: vec![TargetChannel {
            name: "primary".to_string(),
            weight: 1,
        }],
        strategy: "round_robin".to_string(),
        metadata: None,
        fallback_channels: vec![],
        rules: vec![RouterRule {
            session_affinity: false,
            match_spec: MatchSpec {
                models: vec!["*".to_string()],
            },
            channels: vec![TargetChannel {
                name: "primary".to_string(),
                weight: 1,
            }],
            strategy: "priority".to_string(),
        }],
    });
    std::sync::Arc::make_mut(&mut config.channels).push(Channel {
        name: "primary".to_string(),
        provider_type: ProviderType::Openai,
        base_url: base_url(upstream),
        api_key: "".to_string(),
        anthropic_base_url: None,
        responses_base_url: None,
        headers: None,
        model_map: None,
        models: None,
        timeouts: None,
        pricing: None,
    });

    let state = build_state(config).unwrap();
    let app = build_app(state);
    let req = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("content-type", "application/json")
        .header("Authorization", "Bearer vk_test")
        .body(Body::from(json!({"model":"gpt-4"}).to_string()))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_fallback_on_failure() {
    let upstream_bad = spawn_upstream_status(StatusCode::INTERNAL_SERVER_ERROR, "error").await;
    let upstream_good = spawn_upstream_ok().await;

    let mut config = base_config();
    // Add team for strict auth
    std::sync::Arc::make_mut(&mut config.teams).push(Team {
        id: "test-team".to_string(),
        api_key: "sk-test".to_string(),
        policy: TeamPolicy {
            allowed_routers: vec!["r1".to_string()],
            allowed_models: None,
            limit_policy: None,
            rate_limit: None,
        },
        group: None,
        enabled: None,
    });
    std::sync::Arc::make_mut(&mut config.channels).push(Channel {
        name: "bad".to_string(),
        provider_type: ProviderType::Openai,
        base_url: base_url(upstream_bad),
        api_key: "".to_string(),
        anthropic_base_url: None,
        responses_base_url: None,
        headers: None,
        model_map: None,
        models: None,
        timeouts: None,
        pricing: None,
    });
    std::sync::Arc::make_mut(&mut config.channels).push(Channel {
        name: "good".to_string(),
        provider_type: ProviderType::Openai,
        base_url: base_url(upstream_good),
        api_key: "".to_string(),
        anthropic_base_url: None,
        responses_base_url: None,
        headers: None,
        model_map: None,
        models: None,
        timeouts: None,
        pricing: None,
    });
    std::sync::Arc::make_mut(&mut config.routers).push(GatewayRouter {
        name: "r1".to_string(),
        channels: vec![TargetChannel {
            name: "bad".to_string(),
            weight: 1,
        }],
        strategy: "round_robin".to_string(),
        metadata: None,
        fallback_channels: vec!["good".to_string()],
        rules: vec![RouterRule {
            session_affinity: false,
            match_spec: MatchSpec {
                models: vec!["*".to_string()],
            },
            channels: vec![TargetChannel {
                name: "bad".to_string(),
                weight: 1,
            }],
            strategy: "priority".to_string(),
        }],
    });

    let state = build_state(config).unwrap();
    let app = build_app(state);
    let req = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("content-type", "application/json")
        .header("Authorization", "Bearer sk-test")
        .body(Body::from(json!({"model":"gpt-4"}).to_string()))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn admin_list_requires_global_auth() {
    let mut config = base_config();
    config.global.auth_keys = vec!["admin-key".to_string()];

    let state = build_state(config).unwrap();
    let app = build_app(state);
    let req = axum::http::Request::builder()
        .method("GET")
        .uri("/admin/teams")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn admin_list_masks_keys() {
    let mut config = base_config();
    config.global.auth_keys = vec!["admin-key".to_string()];
    std::sync::Arc::make_mut(&mut config.teams).push(Team {
        id: "team-a".to_string(),
        api_key: "sk-ant-abcdef123456".to_string(),
        policy: TeamPolicy {
            allowed_routers: vec!["r1".to_string()],
            allowed_models: None,
            limit_policy: None,
            rate_limit: Some(TeamRateLimit {
                rpm: Some(10),
                tpm: None,
                ..Default::default()
            }),
        },
        group: None,
        enabled: None,
    });
    std::sync::Arc::make_mut(&mut config.teams).push(Team {
        id: "team-b".to_string(),
        api_key: "short".to_string(),
        policy: TeamPolicy {
            allowed_routers: vec!["r1".to_string()],
            allowed_models: None,
            limit_policy: None,
            rate_limit: None,
        },
        group: None,
        enabled: None,
    });
    std::sync::Arc::make_mut(&mut config.channels).push(Channel {
        name: "primary".to_string(),
        provider_type: ProviderType::Openai,
        base_url: "http://localhost:8080".to_string(),
        api_key: "sk-channel-abcdef".to_string(),
        anthropic_base_url: None,
        responses_base_url: None,
        headers: None,
        model_map: None,
        models: None,
        timeouts: None,
        pricing: None,
    });

    let state = build_state(config).unwrap();
    let app = build_app(state);

    let get = |uri: &'static str| {
        axum::http::Request::builder()
            .method("GET")
            .uri(uri)
            .header("Authorization", "Bearer admin-key")
            .body(Body::empty())
            .unwrap()
    };

    // List endpoints must stay secret-free: no api_key field at all.
    let resp = app.clone().oneshot(get("/admin/teams")).await.unwrap();
    let (status, body) = response_text(resp).await;
    assert_eq!(status, StatusCode::OK, "{}", body);
    let value: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(value["data"][0].get("api_key").is_none() || value["data"][0]["api_key"].is_null());

    // Masked keys come from the dedicated reveal endpoint.
    let resp = app
        .clone()
        .oneshot(get("/admin/teams/api_keys"))
        .await
        .unwrap();
    let (status, body) = response_text(resp).await;
    assert_eq!(status, StatusCode::OK, "{}", body);
    let value: serde_json::Value = serde_json::from_str(&body).unwrap();
    let api_key = value["data"][0]["api_key"].as_str().unwrap();
    assert!(api_key.starts_with("sk-"));
    assert!(api_key.ends_with("3456"));
    assert_ne!(api_key, "sk-ant-abcdef123456");
    // Short secrets are fully starred, never returned in (near-)plaintext.
    let api_key = value["data"][1]["api_key"].as_str().unwrap();
    assert_eq!(api_key, "*****");

    // Channels: list is secret-free, masked key via the reveal endpoint.
    let resp = app.clone().oneshot(get("/admin/channels")).await.unwrap();
    let (status, body) = response_text(resp).await;
    assert_eq!(status, StatusCode::OK, "{}", body);
    let value: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(value["data"][0].get("api_key").is_none() || value["data"][0]["api_key"].is_null());

    let resp = app.oneshot(get("/admin/channels/api_keys")).await.unwrap();
    let (status, body) = response_text(resp).await;
    assert_eq!(status, StatusCode::OK, "{}", body);
    let value: serde_json::Value = serde_json::from_str(&body).unwrap();
    let api_key = value["data"][0]["api_key"].as_str().unwrap();
    assert!(api_key.starts_with("sk-"));
    assert!(api_key.ends_with("cdef"));
    assert_ne!(api_key, "sk-channel-abcdef");
}

/// `model_map` must survive the full control-plane round trip: the create/update
/// handlers already accepted it, but the read endpoints used to drop it, so the
/// UI reopened an edit form with the mapping silently missing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn admin_channel_model_map_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("config.json");

    let mut config = base_config();
    config.global.auth_keys = vec!["admin-key".to_string()];
    config.hot_reload.config_path = cfg_path.to_string_lossy().to_string();

    let state = build_state(config).unwrap();
    let app = build_app(state);

    let send = |method: &'static str, uri: &'static str, body: Option<serde_json::Value>| {
        let app = app.clone();
        async move {
            let builder = axum::http::Request::builder()
                .method(method)
                .uri(uri)
                .header("Authorization", "Bearer admin-key")
                .header("content-type", "application/json");
            let req = match body {
                Some(v) => builder.body(Body::from(v.to_string())).unwrap(),
                None => builder.body(Body::empty()).unwrap(),
            };
            let resp = app.oneshot(req).await.unwrap();
            let (status, text) = response_text(resp).await;
            let value: serde_json::Value = serde_json::from_str(&text).unwrap_or(json!(null));
            (status, value)
        }
    };

    // Create without models is rejected.
    let (status, bad) = send(
        "POST",
        "/admin/channels",
        Some(json!({
            "name": "mm",
            "provider_type": "minimax",
            "base_url": "https://api.minimax.io/v1",
            "api_key": "sk-mm",
            "model_map": { "claude-sonnet-4": "MiniMax-M2" },
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");

    // Create with a mapping and models — the create response echoes it back.
    let (status, created) = send(
        "POST",
        "/admin/channels",
        Some(json!({
            "name": "mm",
            "provider_type": "minimax",
            "base_url": "https://api.minimax.io/v1",
            "api_key": "sk-mm",
            "models": ["claude-sonnet-4"],
            "model_map": { "claude-sonnet-4": "MiniMax-M2" },
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["model_map"]["claude-sonnet-4"], "MiniMax-M2");

    // The list endpoint is what the edit form reads back.
    let (status, listed) = send("GET", "/admin/channels", None).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(
        listed["data"][0]["model_map"]["claude-sonnet-4"],
        "MiniMax-M2"
    );

    // An object replaces the whole map rather than merging into it.
    let (status, updated) = send(
        "PATCH",
        "/admin/channels/mm",
        Some(json!({ "model_map": { "gpt-4": "MiniMax-Text-01" } })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["model_map"]["gpt-4"], "MiniMax-Text-01");
    assert!(updated["model_map"].get("claude-sonnet-4").is_none());

    // Explicit null clears it; omitting the field would have left it alone.
    let (status, cleared) = send(
        "PATCH",
        "/admin/channels/mm",
        Some(json!({ "model_map": null })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert!(cleared["model_map"].is_null());

    let (status, listed) = send("GET", "/admin/channels", None).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert!(listed["data"][0]["model_map"].is_null());

    // And the mapping round-tripped through the on-disk config, not just memory.
    let persisted: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
    assert_eq!(persisted["channels"][0]["name"], "mm");

    // A model named `__proto__` is nonsense as a model, but it is a legal JSON
    // key and the gateway stores it verbatim — so the control plane has to
    // carry it too. On the JS side it is the one key that object *assignment*
    // silently swallows (it hits Object.prototype's accessor), which is how a
    // client can drop the mapping without ever touching it. Pin the server
    // half here so the wire format stays honest.
    let (status, updated) = send(
        "PATCH",
        "/admin/channels/mm",
        Some(json!({ "model_map": { "__proto__": "MiniMax-M2", "plain": "MiniMax-Text-01" } })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["model_map"]["__proto__"], "MiniMax-M2");
    assert_eq!(updated["model_map"]["plain"], "MiniMax-Text-01");

    let (status, listed) = send("GET", "/admin/channels", None).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["data"][0]["model_map"]["__proto__"], "MiniMax-M2");

    let persisted: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
    assert_eq!(
        persisted["channels"][0]["model_map"]["__proto__"],
        "MiniMax-M2"
    );
}

/// The retry ladder had no test where a retry actually *succeeds*: every mock
/// returned a fixed status, so only "retries exhausted, fall back" was covered.
/// This pins the other branch — a transient 503 that clears on attempt 3 must
/// be served from the same channel, without falling back and without surfacing
/// the failure to the client.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_retry_succeeds_after_transient_upstream_failures() {
    // base_config allows 3 attempts and retries on 503.
    let (upstream, hits) = spawn_upstream_flaky(2, StatusCode::SERVICE_UNAVAILABLE).await;

    let mut config = base_config();
    std::sync::Arc::make_mut(&mut config.teams).push(Team {
        id: "test-team".to_string(),
        api_key: "sk-test".to_string(),
        policy: TeamPolicy {
            allowed_routers: vec!["r1".to_string()],
            allowed_models: None,
            limit_policy: None,
            rate_limit: None,
        },
        group: None,
        enabled: None,
    });
    std::sync::Arc::make_mut(&mut config.channels).push(Channel {
        name: "flaky".to_string(),
        provider_type: ProviderType::Openai,
        base_url: base_url(upstream),
        api_key: "".to_string(),
        anthropic_base_url: None,
        responses_base_url: None,
        headers: None,
        model_map: None,
        models: None,
        timeouts: None,
        pricing: None,
    });
    // No fallback_channels: a pass here can only come from the retry path.
    std::sync::Arc::make_mut(&mut config.routers).push(GatewayRouter {
        name: "r1".to_string(),
        channels: vec![],
        strategy: "priority".to_string(),
        metadata: None,
        fallback_channels: vec![],
        rules: vec![RouterRule {
            session_affinity: false,
            match_spec: MatchSpec {
                models: vec!["*".to_string()],
            },
            channels: vec![TargetChannel {
                name: "flaky".to_string(),
                weight: 1,
            }],
            strategy: "priority".to_string(),
        }],
    });

    let state = build_state(config).unwrap();
    let app = build_app(state);
    let req = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("content-type", "application/json")
        .header("Authorization", "Bearer sk-test")
        .body(Body::from(json!({"model":"gpt-4"}).to_string()))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();

    let (status, body) = response_text(resp).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("recovered"),
        "client must see the successful attempt's body, got: {body}"
    );
    assert_eq!(
        hits.load(std::sync::atomic::Ordering::SeqCst),
        3,
        "expected two failed attempts then a success on the same channel"
    );
}

/// Upstream stub for the channel connection test: records method, path, the
/// auth headers and body of every request, and replies with `status`/`body`.
async fn spawn_probe_upstream(
    status: StatusCode,
    body: &'static str,
) -> (
    std::net::SocketAddr,
    std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_for_app = seen.clone();
    let app = axum::Router::new().fallback(move |req: axum::http::Request<Body>| {
        let seen = seen_for_app.clone();
        async move {
            let (parts, body_stream) = req.into_parts();
            let bytes = axum::body::to_bytes(body_stream, usize::MAX).await.unwrap();
            let header = |name: &str| {
                parts
                    .headers
                    .get(name)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string)
            };
            seen.lock().unwrap().push(json!({
                "method": parts.method.to_string(),
                "path": parts.uri.path(),
                "authorization": header("authorization"),
                "x_api_key": header("x-api-key"),
                "body": String::from_utf8_lossy(&bytes),
            }));
            (status, [("content-type", "application/json")], body)
        }
    });
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (addr, seen)
}

async fn post_channel_test(
    app: axum::Router,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let req = axum::http::Request::builder()
        .method("POST")
        .uri("/admin/channel-test")
        .header("Authorization", "Bearer admin-key")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    let (status, text) = response_text(resp).await;
    (status, serde_json::from_str(&text).unwrap_or(json!(text)))
}

fn admin_config() -> apex::config::Config {
    let mut config = base_config();
    config.global.auth_keys = vec!["admin-key".to_string()];
    config
}

/// Without a model the test lists `/models` with the unsaved form key — it
/// must not need the channel to exist, and the key must never be echoed back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn channel_test_lists_models_for_unsaved_channel() {
    let (upstream, seen) = spawn_probe_upstream(
        StatusCode::OK,
        r#"{"object":"list","data":[{"id":"gpt-4o"},{"id":"gpt-4o-mini"}]}"#,
    )
    .await;
    let app = build_app(build_state(admin_config()).unwrap());

    let (status, body) = post_channel_test(
        app,
        json!({
            "provider_type": "openai",
            "base_url": format!("{}/v1", base_url(upstream)),
            "api_key": "sk-form-key",
        }),
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    let results = body["results"].as_array().unwrap();
    assert_eq!(results.len(), 1, "no anthropic URL ⇒ only the OpenAI probe");
    assert_eq!(results[0]["outcome"], "ok", "{body}");
    assert_eq!(results[0]["kind"], "models");
    assert_eq!(results[0]["models"], json!(["gpt-4o", "gpt-4o-mini"]));
    assert!(!body.to_string().contains("sk-form-key"));

    let seen = seen.lock().unwrap();
    assert_eq!(seen[0]["method"], "GET");
    assert_eq!(
        seen[0]["path"], "/v1/models",
        "base /v1 must be de-duplicated"
    );
    assert_eq!(seen[0]["authorization"], "Bearer sk-form-key");
}

/// Editing a saved channel: the form has no plaintext key, so the stored one
/// is used. With a model, both endpoints get a 1-token chat request, with the
/// form's model_map applied just like real traffic.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn channel_test_uses_stored_key_and_probes_both_protocols() {
    let (upstream, seen) = spawn_probe_upstream(StatusCode::OK, r#"{"id":"x"}"#).await;
    let mut config = admin_config();
    std::sync::Arc::make_mut(&mut config.channels).push(Channel {
        name: "dual".to_string(),
        provider_type: ProviderType::CustomDual,
        base_url: format!("{}/v1", base_url(upstream)),
        api_key: "sk-stored".to_string(),
        anthropic_base_url: None,
        responses_base_url: None,
        headers: None,
        model_map: None,
        models: None,
        timeouts: None,
        pricing: None,
    });
    let app = build_app(build_state(config).unwrap());

    let (status, body) = post_channel_test(
        app,
        json!({
            "name": "dual",
            "provider_type": "custom_dual",
            "base_url": format!("{}/v1", base_url(upstream)),
            "anthropic_base_url": format!("{}/anthropic", base_url(upstream)),
            "model_map": { "alias": "real-model" },
            "model": "alias",
        }),
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    let results = body["results"].as_array().unwrap();
    assert_eq!(results.len(), 2, "{body}");
    assert!(results.iter().all(|r| r["outcome"] == "ok"), "{body}");

    let seen = seen.lock().unwrap();
    let openai = seen
        .iter()
        .find(|r| r["path"] == "/v1/chat/completions")
        .unwrap();
    assert_eq!(openai["authorization"], "Bearer sk-stored");
    assert!(openai["body"].as_str().unwrap().contains("real-model"));
    let anthropic = seen
        .iter()
        .find(|r| r["path"] == "/anthropic/v1/messages")
        .unwrap();
    assert_eq!(anthropic["x_api_key"], "sk-stored");
    assert!(
        anthropic["body"]
            .as_str()
            .unwrap()
            .contains("\"max_tokens\":1")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn channel_test_reports_rejected_key_and_unreachable_host() {
    let (upstream, _) = spawn_probe_upstream(
        StatusCode::UNAUTHORIZED,
        r#"{"error":{"message":"invalid key sk-bad-key"}}"#,
    )
    .await;
    let app = build_app(build_state(admin_config()).unwrap());

    let (_, body) = post_channel_test(
        app.clone(),
        json!({
            "provider_type": "openai",
            "base_url": base_url(upstream),
            "api_key": "sk-bad-key",
        }),
    )
    .await;
    let result = &body["results"][0];
    assert_eq!(result["outcome"], "error", "{body}");
    assert_eq!(result["status"], 401);
    assert!(result["message"].as_str().unwrap().contains("API key"));
    assert_eq!(result["detail"], "invalid key ***", "key must be redacted");
    let raw = result["debug"]["response_body"].as_str().unwrap();
    assert!(raw.contains("invalid key ***"), "{raw}");
    assert_eq!(result["debug"]["method"], "GET");
    assert!(!body.to_string().contains("sk-bad-key"), "{body}");

    // Bind then drop a listener so the port is (almost certainly) closed.
    let closed = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap()
    };
    let (_, body) = post_channel_test(
        app.clone(),
        json!({
            "provider_type": "openai",
            "base_url": base_url(closed),
            "api_key": "sk-x",
        }),
    )
    .await;
    let result = &body["results"][0];
    assert_eq!(result["outcome"], "error", "{body}");
    assert!(result.get("status").is_none(), "{body}");
    assert!(result["debug"]["error"].as_str().is_some(), "{body}");

    // An unsaved channel needs a key; a missing saved channel is a 404.
    let (status, _) = post_channel_test(
        app.clone(),
        json!({ "provider_type": "openai", "base_url": "http://x.invalid" }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = post_channel_test(
        app,
        json!({ "name": "nope", "provider_type": "openai", "base_url": "http://x.invalid" }),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// A saved key must not be sendable to an arbitrary host: probing a new host
/// requires re-entering the key, otherwise an admin could harvest it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn channel_test_refuses_stored_key_for_a_new_host() {
    let (upstream, seen) = spawn_probe_upstream(StatusCode::OK, r#"{"data":[]}"#).await;
    let mut config = admin_config();
    std::sync::Arc::make_mut(&mut config.channels).push(Channel {
        name: "saved".to_string(),
        provider_type: ProviderType::Openai,
        base_url: "https://api.openai.com/v1".to_string(),
        api_key: "sk-stored-secret".to_string(),
        anthropic_base_url: None,
        responses_base_url: None,
        headers: None,
        model_map: None,
        models: None,
        timeouts: None,
        pricing: None,
    });
    let app = build_app(build_state(config).unwrap());

    let (status, body) = post_channel_test(
        app.clone(),
        json!({
            "name": "saved",
            "provider_type": "openai",
            "base_url": format!("{}/v1", base_url(upstream)),
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.to_string().contains("enter the API key"), "{body}");
    assert!(
        seen.lock().unwrap().is_empty(),
        "nothing may be sent upstream"
    );

    // Supplying the key explicitly is fine.
    let (status, body) = post_channel_test(
        app,
        json!({
            "name": "saved",
            "provider_type": "openai",
            "base_url": format!("{}/v1", base_url(upstream)),
            "api_key": "sk-typed",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(seen.lock().unwrap()[0]["authorization"], "Bearer sk-typed");
}

/// Errors embedded in a 200 body end up in `message`; they must be redacted
/// too. Also covers the route requiring admin auth.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn channel_test_redacts_embedded_errors_and_requires_auth() {
    let (upstream, _) = spawn_probe_upstream(
        StatusCode::OK,
        r#"{"base_resp":{"status_code":1004,"status_msg":"login fail: sk-leaky-key-123"}}"#,
    )
    .await;
    let app = build_app(build_state(admin_config()).unwrap());

    let (_, body) = post_channel_test(
        app.clone(),
        json!({
            "provider_type": "minimax",
            "base_url": format!("{}/v1", base_url(upstream)),
            "api_key": "sk-leaky-key-123",
            "model": "MiniMax-M2",
        }),
    )
    .await;
    assert_eq!(body["results"][0]["outcome"], "error", "{body}");
    assert!(
        body["results"][0]["message"]
            .as_str()
            .unwrap()
            .contains("login fail: ***"),
        "{body}"
    );
    assert!(!body.to_string().contains("sk-leaky-key-123"), "{body}");

    let req = axum::http::Request::builder()
        .method("POST")
        .uri("/admin/channel-test")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"provider_type": "openai", "base_url": "http://x.invalid", "api_key": "k"})
                .to_string(),
        ))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

/// The Gemini adapter targets the OpenAI-compat surface under `openai/`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn channel_test_follows_gemini_openai_compat_path() {
    let (upstream, seen) =
        spawn_probe_upstream(StatusCode::OK, r#"{"data":[{"id":"gemini-2.5-pro"}]}"#).await;
    let app = build_app(build_state(admin_config()).unwrap());

    let (_, body) = post_channel_test(
        app,
        json!({
            "provider_type": "gemini",
            "base_url": format!("{}/v1beta", base_url(upstream)),
            "api_key": "g-key",
        }),
    )
    .await;
    assert_eq!(body["results"][0]["outcome"], "ok", "{body}");
    assert_eq!(seen.lock().unwrap()[0]["path"], "/v1beta/openai/models");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn channel_test_and_channel_create_block_cloud_metadata_ssrf() {
    let app = build_app(build_state(admin_config()).unwrap());

    // 1. /admin/channel-test rejects AWS/GCP/Alibaba metadata endpoints
    let (status, body) = post_channel_test(
        app.clone(),
        json!({
            "provider_type": "openai",
            "base_url": "http://169.254.169.254/latest/meta-data/",
            "api_key": "sk-test",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // 2. POST /admin/channels also rejects metadata URLs
    let req = axum::http::Request::builder()
        .method("POST")
        .uri("/admin/channels")
        .header("content-type", "application/json")
        .header("Authorization", "Bearer admin-key")
        .body(Body::from(
            json!({
                "name": "evil-imds",
                "provider_type": "openai",
                "base_url": "http://metadata.google.internal/computeMetadata/v1",
                "api_key": "sk-test",
                "models": ["gpt-4o"]
            })
            .to_string(),
        ))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn channel_test_pure_anthropic_probes_messages_only() {
    let (upstream, seen) = spawn_probe_upstream(StatusCode::OK, r#"{"id":"msg_1"}"#).await;
    let app = build_app(build_state(admin_config()).unwrap());

    // Without anthropic_base_url: only probes /v1/messages.
    let (status, body) = post_channel_test(
        app.clone(),
        json!({
            "provider_type": "anthropic",
            "base_url": base_url(upstream),
            "api_key": "sk-ant-test",
            "model": "claude-sonnet-4",
        }),
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    let results = body["results"].as_array().unwrap();
    assert_eq!(results.len(), 1, "{body}");
    assert_eq!(results[0]["protocol"], "anthropic");
    assert_eq!(results[0]["outcome"], "ok", "{body}");

    // With anthropic_base_url matching the built-in `anthropic` template in
    // providers.json: must STILL only probe /v1/messages (never /v1/chat/completions).
    let (status, body) = post_channel_test(
        app,
        json!({
            "provider_type": "anthropic",
            "base_url": format!("{}/v1", base_url(upstream)),
            "anthropic_base_url": format!("{}/v1", base_url(upstream)),
            "api_key": "sk-ant-test",
            "model": "claude-sonnet-4",
        }),
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    let results = body["results"].as_array().unwrap();
    assert_eq!(results.len(), 1, "{body}");
    assert_eq!(results[0]["protocol"], "anthropic");
    assert_eq!(results[0]["outcome"], "ok", "{body}");

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert!(seen.iter().all(|r| r["path"] == "/v1/messages"), "{seen:?}");
    assert!(
        seen.iter().all(|r| r["x_api_key"] == "sk-ant-test"),
        "{seen:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn models_endpoints_are_deterministic_and_exempt_from_rate_limit() {
    let mut config = base_config();
    std::sync::Arc::make_mut(&mut config.channels).push(Channel {
        name: "c1".to_string(),
        provider_type: ProviderType::Openai,
        base_url: "https://api.example.com/v1".to_string(),
        api_key: "sk-c1".to_string(),
        anthropic_base_url: None,
        responses_base_url: None,
        headers: None,
        model_map: Some(std::collections::HashMap::from([(
            "claude-sonnet-4".to_string(),
            "MiniMax-M2".to_string(),
        )])),
        models: Some(vec![
            "openai/gpt-4o".to_string(),
            "claude-sonnet-4".to_string(),
        ]),
        timeouts: None,
        pricing: None,
    });
    std::sync::Arc::make_mut(&mut config.routers).push(apex::config::Router {
        name: "r1".to_string(),
        rules: vec![RouterRule {
            session_affinity: false,
            match_spec: MatchSpec {
                models: vec!["*".to_string()],
            },
            channels: vec![TargetChannel {
                name: "c1".to_string(),
                weight: 1,
            }],
            strategy: "priority".to_string(),
        }],
        channels: vec![],
        strategy: "priority".to_string(),
        metadata: None,
        fallback_channels: vec![],
    });
    std::sync::Arc::make_mut(&mut config.teams).push(Team {
        id: "rl-team".to_string(),
        api_key: "sk-rl-team".to_string(),
        policy: TeamPolicy {
            allowed_routers: vec!["r1".to_string()],
            allowed_models: None,
            limit_policy: None,
            rate_limit: Some(apex::config::TeamRateLimit {
                rpm: Some(1),
                ..Default::default()
            }),
        },
        group: None,
        enabled: None,
    });
    let state = build_state(config).unwrap();
    let app = build_app(state);

    // Exhaust the team's 1 RPM limit via a normal request.
    let exhaust = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("content-type", "application/json")
        .header("Authorization", "Bearer sk-rl-team")
        .body(Body::from(
            json!({ "model": "openai/gpt-4o", "messages": [] }).to_string(),
        ))
        .unwrap();
    let _ = app.clone().oneshot(exhaust).await.unwrap();

    // Even with RPM exhausted, GET /models, GET /v1/models, and GET /v1/models/*id return 200.
    for path in [
        "/models",
        "/v1/models",
        "/models/openai/gpt-4o",
        "/v1/models/openai/gpt-4o",
    ] {
        let req = axum::http::Request::builder()
            .method("GET")
            .uri(path)
            .header("Authorization", "Bearer sk-rl-team")
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let (status, text) = response_text(resp).await;
        assert_eq!(status, StatusCode::OK, "path={path} body={text}");
        let body: serde_json::Value = serde_json::from_str(&text).unwrap();
        if path.ends_with("/models") {
            let ids: Vec<&str> = body["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|m| m["id"].as_str().unwrap())
                .collect();
            assert_eq!(ids, vec!["claude-sonnet-4", "openai/gpt-4o"]);
        } else {
            assert_eq!(body["id"], "openai/gpt-4o");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn upstream_header_timeout_triggers_fallback_when_primary_hangs() {
    // Primary accepts TCP connections and reads request bytes, then stalls forever
    // before sending any HTTP response headers.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stalled_addr = listener.local_addr().unwrap();
    let stalled_task = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut buf).await;
                tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            });
        }
    });

    let healthy_upstream = spawn_upstream_ok().await;

    let mut config = base_config();
    config.global.timeouts.request_ms = 80;
    config.global.timeouts.response_ms = 80;
    config.global.retries.max_attempts = 3;

    std::sync::Arc::make_mut(&mut config.teams).push(Team {
        id: "t1".to_string(),
        api_key: "sk-team-1".to_string(),
        policy: TeamPolicy {
            allowed_routers: vec!["r1".to_string()],
            allowed_models: None,
            limit_policy: None,
            rate_limit: None,
        },
        group: None,
        enabled: None,
    });
    std::sync::Arc::make_mut(&mut config.channels).push(Channel {
        name: "stalled".to_string(),
        provider_type: ProviderType::Openai,
        base_url: base_url(stalled_addr),
        api_key: "sk-1".to_string(),
        anthropic_base_url: None,
        responses_base_url: None,
        headers: None,
        model_map: None,
        models: None,
        timeouts: None,
        pricing: None,
    });
    std::sync::Arc::make_mut(&mut config.channels).push(Channel {
        name: "healthy".to_string(),
        provider_type: ProviderType::Openai,
        base_url: base_url(healthy_upstream),
        api_key: "sk-2".to_string(),
        anthropic_base_url: None,
        responses_base_url: None,
        headers: None,
        model_map: None,
        models: None,
        timeouts: None,
        pricing: None,
    });
    std::sync::Arc::make_mut(&mut config.routers).push(GatewayRouter {
        name: "r1".to_string(),
        channels: vec![],
        strategy: "priority".to_string(),
        metadata: None,
        fallback_channels: vec!["healthy".to_string()],
        rules: vec![RouterRule {
            session_affinity: false,
            match_spec: MatchSpec {
                models: vec!["*".to_string()],
            },
            channels: vec![TargetChannel {
                name: "stalled".to_string(),
                weight: 1,
            }],
            strategy: "priority".to_string(),
        }],
    });

    let app = build_app(build_state(config).unwrap());
    let req = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("content-type", "application/json")
        .header("Authorization", "Bearer sk-team-1")
        .body(Body::from(json!({"model": "gpt-4"}).to_string()))
        .unwrap();

    let resp = tokio::time::timeout(std::time::Duration::from_secs(3), app.oneshot(req))
        .await
        .expect("header timeout must prevent infinite hang and fail over")
        .unwrap();
    stalled_task.abort();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn channel_test_does_not_append_v1_when_base_url_ends_with_version_suffix() {
    let (upstream, seen) = spawn_probe_upstream(
        StatusCode::OK,
        r#"{"id":"chatcmpl-1","choices":[],"data":[{"id":"deepseek-v3"}]}"#,
    )
    .await;
    let app = build_app(build_state(admin_config()).unwrap());

    // 1. Without model: GET /models probe
    let (status, body) = post_channel_test(
        app.clone(),
        json!({
            "provider_type": "openai",
            "base_url": format!("{}/plan/v3/", base_url(upstream)),
            "api_key": "sk-v3-key",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["results"][0]["outcome"], "ok", "{body}");

    // 2. With model: POST /chat/completions probe
    let (status, body) = post_channel_test(
        app,
        json!({
            "provider_type": "openai",
            "base_url": format!("{}/plan/v3/", base_url(upstream)),
            "api_key": "sk-v3-key",
            "model": "deepseek-v3",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["results"][0]["outcome"], "ok", "{body}");

    {
        let guard = seen.lock().unwrap();
        assert_eq!(guard[0]["path"], "/plan/v3/models");
        assert_eq!(guard[1]["path"], "/plan/v3/chat/completions");
    }

    // 3. Data-plane POST /v1/chat/completions proxy request against /plan/v3/ channel
    let mut proxy_cfg = base_config();
    std::sync::Arc::make_mut(&mut proxy_cfg.teams).push(Team {
        id: "t-v3".to_string(),
        api_key: "sk-team-v3".to_string(),
        policy: TeamPolicy {
            allowed_routers: vec!["r-v3".to_string()],
            allowed_models: None,
            limit_policy: None,
            rate_limit: None,
        },
        group: None,
        enabled: None,
    });
    std::sync::Arc::make_mut(&mut proxy_cfg.channels).push(Channel {
        name: "ch-v3".to_string(),
        provider_type: ProviderType::Openai,
        base_url: format!("{}/plan/v3/", base_url(upstream)),
        api_key: "sk-v3-key".to_string(),
        anthropic_base_url: None,
        responses_base_url: None,
        headers: None,
        model_map: None,
        models: None,
        timeouts: None,
        pricing: None,
    });
    std::sync::Arc::make_mut(&mut proxy_cfg.routers).push(GatewayRouter {
        name: "r-v3".to_string(),
        channels: vec![],
        strategy: "priority".to_string(),
        metadata: None,
        fallback_channels: vec![],
        rules: vec![RouterRule {
            session_affinity: false,
            match_spec: MatchSpec {
                models: vec!["*".to_string()],
            },
            channels: vec![TargetChannel {
                name: "ch-v3".to_string(),
                weight: 1,
            }],
            strategy: "priority".to_string(),
        }],
    });
    let proxy_app = build_app(build_state(proxy_cfg).unwrap());
    let req = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("content-type", "application/json")
        .header("Authorization", "Bearer sk-team-v3")
        .body(Body::from(
            json!({"model": "deepseek-v3", "messages": [{"role": "user", "content": "hi"}]})
                .to_string(),
        ))
        .unwrap();
    let resp = proxy_app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(seen.lock().unwrap()[2]["path"], "/plan/v3/chat/completions");
}
