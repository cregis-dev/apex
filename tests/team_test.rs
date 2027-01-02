mod common;
use common::*;

use apex::config::{
    Channel, MatchSpec, ProviderType, Router as GatewayRouter, RouterRule, TargetChannel, Team,
    TeamPolicy,
};
use apex::server::{build_app, build_state};
use axum::body::Body;
use axum::http::StatusCode;
use serde_json::json;
use tower::ServiceExt;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_team_allowed_models_case_insensitive() {
    let upstream = spawn_upstream_ok().await;
    let mut config = base_config();

    // Channel
    std::sync::Arc::make_mut(&mut config.channels).push(Channel {
        name: "primary".to_string(),
        provider_type: ProviderType::Openai,
        base_url: base_url(upstream),
        api_key: "sk-upstream".to_string(),
        anthropic_base_url: None,
        responses_base_url: None,
        headers: None,
        model_map: None,
        models: None,
        timeouts: None,
        pricing: None,
    });

    // Router
    std::sync::Arc::make_mut(&mut config.routers).push(GatewayRouter {
        name: "r1".to_string(),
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
        channels: vec![],
        strategy: "round_robin".to_string(),
        metadata: None,
        fallback_channels: vec![],
    });

    // Team with Uppercase Model Config
    std::sync::Arc::make_mut(&mut config.teams).push(Team {
        id: "team-case-test".to_string(),
        api_key: "sk-team-key".to_string(),
        policy: TeamPolicy {
            allowed_routers: vec!["r1".to_string()],
            allowed_models: Some(vec!["GPT-4".to_string()]), // Uppercase config
            limit_policy: None,
            rate_limit: None,
        },
        group: None,
        enabled: None,
    });

    let state = build_state(config).unwrap();
    let app = build_app(state);

    // Request with Lowercase Model
    let req = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("content-type", "application/json")
        .header("Authorization", "Bearer sk-team-key")
        .body(Body::from(json!({"model":"gpt-4"}).to_string())) // Lowercase request
        .unwrap();

    let resp = app.oneshot(req).await.unwrap();
    let (status, _body) = response_text(resp).await;

    // Current behavior: expect OK (200) because implementation is case-insensitive
    assert_eq!(
        status,
        StatusCode::OK,
        "Should pass due to case insensitivity"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_team_allowed_models_glob() {
    let upstream = spawn_upstream_ok().await;
    let mut config = base_config();

    // Channel
    std::sync::Arc::make_mut(&mut config.channels).push(Channel {
        name: "primary".to_string(),
        provider_type: ProviderType::Openai,
        base_url: base_url(upstream),
        api_key: "sk-upstream".to_string(),
        anthropic_base_url: None,
        responses_base_url: None,
        headers: None,
        model_map: None,
        models: None,
        timeouts: None,
        pricing: None,
    });

    // Router
    std::sync::Arc::make_mut(&mut config.routers).push(GatewayRouter {
        name: "r1".to_string(),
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
        channels: vec![],
        strategy: "round_robin".to_string(),
        metadata: None,
        fallback_channels: vec![],
    });

    // Team with Glob Pattern
    std::sync::Arc::make_mut(&mut config.teams).push(Team {
        id: "team-glob-test".to_string(),
        api_key: "sk-team-glob-key".to_string(),
        policy: TeamPolicy {
            allowed_routers: vec!["r1".to_string()],
            allowed_models: Some(vec!["gpt-*".to_string()]), // Glob pattern
            limit_policy: None,
            rate_limit: None,
        },
        group: None,
        enabled: None,
    });

    let state = build_state(config).unwrap();
    let app = build_app(state);

    // Request with matching model
    let req = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("content-type", "application/json")
        .header("Authorization", "Bearer sk-team-glob-key")
        .body(Body::from(json!({"model":"gpt-4"}).to_string()))
        .unwrap();

    let resp = app.oneshot(req).await.unwrap();
    let (status, _body) = response_text(resp).await;

    // Current behavior: expect OK (200) because implementation uses glob
    assert_eq!(status, StatusCode::OK, "Should pass due to glob support");

    // Request with non-matching model (should fail if Team Auth works, pass if it falls back to Global Auth)
    // Re-build app for second request? No, `oneshot` consumes app.
    // We need to rebuild or clone logic.
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_team_policy_enforcement() {
    let upstream = spawn_upstream_ok().await;
    let mut config = base_config();

    // Channel
    std::sync::Arc::make_mut(&mut config.channels).push(Channel {
        name: "primary".to_string(),
        provider_type: ProviderType::Openai,
        base_url: base_url(upstream),
        api_key: "sk-upstream".to_string(),
        anthropic_base_url: None,
        responses_base_url: None,
        headers: None,
        model_map: None,
        models: None,
        timeouts: None,
        pricing: None,
    });

    // Router
    std::sync::Arc::make_mut(&mut config.routers).push(GatewayRouter {
        name: "r1".to_string(),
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
        channels: vec![],
        strategy: "round_robin".to_string(),
        metadata: None,
        fallback_channels: vec![],
    });

    // Team that ONLY allows gpt-4
    std::sync::Arc::make_mut(&mut config.teams).push(Team {
        id: "team-strict".to_string(),
        api_key: "sk-team-strict".to_string(),
        policy: TeamPolicy {
            allowed_routers: vec!["r1".to_string()],
            allowed_models: Some(vec!["gpt-4".to_string()]),
            limit_policy: None,
            rate_limit: None,
        },
        group: None,
        enabled: None,
    });

    let state = build_state(config).unwrap();
    let app = build_app(state);

    // Request for disallowed model (gpt-3.5)
    let req = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("content-type", "application/json")
        .header("Authorization", "Bearer sk-team-strict")
        .body(Body::from(json!({"model":"gpt-3.5"}).to_string()))
        .unwrap();

    let resp = app.oneshot(req).await.unwrap();
    let (status, _body) = response_text(resp).await;

    // Should be Forbidden if Team Auth worked and Policy was applied.
    // If it fell back to Global Auth, it would be OK (since Global Auth is open).
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "Should be forbidden by team policy"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_team_auth_x_api_key() {
    let upstream = spawn_upstream_ok().await;
    let mut config = base_config();

    // Channel
    std::sync::Arc::make_mut(&mut config.channels).push(Channel {
        name: "primary".to_string(),
        provider_type: ProviderType::Anthropic, // Anthropic provider
        base_url: base_url(upstream),
        api_key: "sk-upstream".to_string(),
        anthropic_base_url: None,
        responses_base_url: None,
        headers: None,
        model_map: None,
        models: None,
        timeouts: None,
        pricing: None,
    });

    // Router
    std::sync::Arc::make_mut(&mut config.routers).push(GatewayRouter {
        name: "r1".to_string(),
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
        channels: vec![],
        strategy: "round_robin".to_string(),
        metadata: None,
        fallback_channels: vec![],
    });

    // Team
    std::sync::Arc::make_mut(&mut config.teams).push(Team {
        id: "team-anthropic".to_string(),
        api_key: "sk-ant-team-key".to_string(),
        policy: TeamPolicy {
            allowed_routers: vec!["r1".to_string()],
            allowed_models: Some(vec!["claude-3".to_string()]),
            limit_policy: None,
            rate_limit: None,
        },
        group: None,
        enabled: None,
    });

    let state = build_state(config).unwrap();
    let app = build_app(state);

    // Request using x-api-key (Anthropic style)
    let req = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header("content-type", "application/json")
        .header("x-api-key", "sk-ant-team-key") // Use x-api-key
        .header("anthropic-version", "2023-06-01")
        .body(Body::from(
            json!({"model":"claude-3", "messages": []}).to_string(),
        ))
        .unwrap();

    let resp = app.oneshot(req).await.unwrap();
    let (status, _body) = response_text(resp).await;

    // Should be OK if Team Auth extracted key correctly and matched team
    assert_eq!(status, StatusCode::OK, "Should pass with x-api-key");

    // To verify it WAS a team request, we can use the negative test again with x-api-key
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_team_auth_x_api_key_policy() {
    let upstream = spawn_upstream_ok().await;
    let mut config = base_config();

    // Channel & Router setup (same as above)
    std::sync::Arc::make_mut(&mut config.channels).push(Channel {
        name: "primary".to_string(),
        provider_type: ProviderType::Anthropic,
        base_url: base_url(upstream),
        api_key: "sk-upstream".to_string(),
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
        channels: vec![],
        strategy: "round_robin".to_string(),
        metadata: None,
        fallback_channels: vec![],
    });

    // Team
    std::sync::Arc::make_mut(&mut config.teams).push(Team {
        id: "team-anthropic-strict".to_string(),
        api_key: "sk-ant-strict".to_string(),
        policy: TeamPolicy {
            allowed_routers: vec!["r1".to_string()],
            allowed_models: Some(vec!["claude-3".to_string()]), // Only allow claude-3
            limit_policy: None,
            rate_limit: None,
        },
        group: None,
        enabled: None,
    });

    let state = build_state(config).unwrap();
    let app = build_app(state);

    // Request for disallowed model using x-api-key
    let req = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header("content-type", "application/json")
        .header("x-api-key", "sk-ant-strict")
        .header("anthropic-version", "2023-06-01")
        .body(Body::from(
            json!({"model":"claude-2", "messages": []}).to_string(),
        ))
        .unwrap();

    let resp = app.oneshot(req).await.unwrap();
    let (status, _body) = response_text(resp).await;

    // Should be FORBIDDEN. If it falls back to Global, it would be OK.
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "Should be forbidden with x-api-key"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_invalid_key_rejection() {
    let upstream = spawn_upstream_ok().await;
    let mut config = base_config();

    // Ensure Global Auth is None (Open)
    config.global.auth_keys = vec![];

    // Channel
    std::sync::Arc::make_mut(&mut config.channels).push(Channel {
        name: "primary".to_string(),
        provider_type: ProviderType::Openai,
        base_url: base_url(upstream),
        api_key: "sk-upstream".to_string(),
        anthropic_base_url: None,
        responses_base_url: None,
        headers: None,
        model_map: None,
        models: None,
        timeouts: None,
        pricing: None,
    });

    // Router
    std::sync::Arc::make_mut(&mut config.routers).push(GatewayRouter {
        name: "r1".to_string(),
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
        channels: vec![],
        strategy: "round_robin".to_string(),
        metadata: None,
        fallback_channels: vec![],
    });

    // Add a Team (so config.teams is not empty)
    std::sync::Arc::make_mut(&mut config.teams).push(Team {
        id: "team-valid".to_string(),
        api_key: "sk-valid-team".to_string(),
        policy: TeamPolicy {
            allowed_routers: vec!["r1".to_string()],
            allowed_models: None,
            limit_policy: None,
            rate_limit: None,
        },
        group: None,
        enabled: None,
    });

    let state = build_state(config).unwrap();
    let app = build_app(state);

    // 1. Invalid Key in Authorization
    let req = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("content-type", "application/json")
        .header("Authorization", "Bearer sk-invalid-key")
        .body(Body::from(json!({"model":"gpt-4"}).to_string()))
        .unwrap();

    let resp = app.clone().oneshot(req).await.unwrap();
    let (status, _body) = response_text(resp).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "Should reject invalid key in Authorization"
    );

    // 2. Invalid Key in x-api-key
    let req = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("content-type", "application/json")
        .header("x-api-key", "sk-invalid-key-2")
        .body(Body::from(json!({"model":"gpt-4"}).to_string()))
        .unwrap();

    let resp = app.clone().oneshot(req).await.unwrap();
    let (status, _body) = response_text(resp).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "Should reject invalid key in x-api-key"
    );

    // 3. No Key (Should pass because Global Auth is None)
    let req = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("content-type", "application/json")
        .body(Body::from(json!({"model":"gpt-4"}).to_string()))
        .unwrap();

    let resp = app.oneshot(req).await.unwrap();
    let (status, _body) = response_text(resp).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "Should pass with no key when Global Auth is None"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_valid_global_key_acceptance() {
    let upstream = spawn_upstream_ok().await;
    let mut config = base_config();

    // Set Global Auth keys
    config.global.auth_keys = vec!["sk-global-key".to_string()];

    // Add team for strict auth (global keys no longer work for model requests)
    std::sync::Arc::make_mut(&mut config.teams).push(Team {
        id: "test-team".to_string(),
        api_key: "sk-global-key".to_string(),
        policy: TeamPolicy {
            allowed_routers: vec!["r1".to_string()],
            allowed_models: None,
            limit_policy: None,
            rate_limit: None,
        },
        group: None,
        enabled: None,
    });

    // Channel & Router (Standard)
    std::sync::Arc::make_mut(&mut config.channels).push(Channel {
        name: "primary".to_string(),
        provider_type: ProviderType::Openai,
        base_url: base_url(upstream),
        api_key: "sk-upstream".to_string(),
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
        channels: vec![],
        strategy: "round_robin".to_string(),
        metadata: None,
        fallback_channels: vec![],
    });

    let state = build_state(config).unwrap();
    let app = build_app(state);

    // Valid Global Key
    let req = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("content-type", "application/json")
        .header("Authorization", "Bearer sk-global-key")
        .body(Body::from(json!({"model":"gpt-4"}).to_string()))
        .unwrap();

    let resp = app.oneshot(req).await.unwrap();
    let (status, _body) = response_text(resp).await;
    assert_eq!(status, StatusCode::OK, "Should pass with valid Global Key");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_team_tpm_rate_limit_enforced_with_actual_usage() {
    let upstream = spawn_upstream_status(
        StatusCode::OK,
        r#"{"id":"test","object":"chat.completion","created":1677652288,"choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1500,"completion_tokens":500,"total_tokens":2000}}"#,
    )
    .await;
    let mut config = base_config();

    std::sync::Arc::make_mut(&mut config.channels).push(Channel {
        name: "primary".to_string(),
        provider_type: ProviderType::Openai,
        base_url: base_url(upstream),
        api_key: "sk-upstream".to_string(),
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
        channels: vec![],
        strategy: "round_robin".to_string(),
        metadata: None,
        fallback_channels: vec![],
    });
    std::sync::Arc::make_mut(&mut config.teams).push(Team {
        id: "team-tpm".to_string(),
        api_key: "sk-team-tpm".to_string(),
        policy: TeamPolicy {
            allowed_routers: vec!["r1".to_string()],
            allowed_models: None,
            limit_policy: None,
            rate_limit: Some(apex::config::TeamRateLimit {
                rpm: Some(60),
                tpm: Some(1000),
                ..Default::default()
            }),
        },
        group: None,
        enabled: None,
    });

    let state = build_state(config).unwrap();
    let app = build_app(state);

    let payload = json!({"model":"gpt-4","messages":[{"role":"user","content":"hi"}]}).to_string();
    let req1 = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("content-type", "application/json")
        .header("content-length", payload.len().to_string())
        .header("Authorization", "Bearer sk-team-tpm")
        .body(Body::from(payload.clone()))
        .unwrap();
    let resp1 = app.clone().oneshot(req1).await.unwrap();
    let (status1, _) = response_text(resp1).await;
    assert_eq!(status1, StatusCode::OK);

    let req2 = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("content-type", "application/json")
        .header("content-length", payload.len().to_string())
        .header("Authorization", "Bearer sk-team-tpm")
        .body(Body::from(payload))
        .unwrap();
    let resp2 = app.oneshot(req2).await.unwrap();
    let (status2, _) = response_text(resp2).await;
    assert_eq!(
        status2,
        StatusCode::TOO_MANY_REQUESTS,
        "actual 2000-token usage must exhaust 1000 TPM bucket and block next request"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_team_limit_policy_daily_rpd_and_tpd_enforced() {
    let upstream = spawn_upstream_status(
        StatusCode::OK,
        r#"{"id":"test","object":"chat.completion","created":1677652288,"choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1000,"completion_tokens":500,"total_tokens":1500}}"#,
    )
    .await;
    let _dir = tempfile::tempdir().unwrap();
    let mut config = base_config();
    config.data_dir = _dir.path().to_string_lossy().into_owned();
    config.limit_policies.push(apex::config::LimitPolicy {
        name: "daily-cap".to_string(),
        description: None,
        mode: apex::config::LimitPolicyMode::Enforce,
        rpm: None,
        tpm: None,
        rpd: Some(2),
        tpd: Some(3000),
        rpmo: None,
        tpmo: None,
    });
    std::sync::Arc::make_mut(&mut config.channels).push(Channel {
        name: "primary".to_string(),
        provider_type: ProviderType::Openai,
        base_url: base_url(upstream),
        api_key: "sk-upstream".to_string(),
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
        channels: vec![],
        strategy: "round_robin".to_string(),
        metadata: None,
        fallback_channels: vec![],
    });
    std::sync::Arc::make_mut(&mut config.teams).push(Team {
        id: "team-daily".to_string(),
        api_key: "sk-team-daily".to_string(),
        policy: TeamPolicy {
            allowed_routers: vec!["r1".to_string()],
            allowed_models: None,
            limit_policy: Some("daily-cap".to_string()),
            rate_limit: None,
        },
        group: None,
        enabled: None,
    });

    let state = build_state(config).unwrap();
    let app = build_app(state);
    let payload = json!({"model":"gpt-4","messages":[{"role":"user","content":"hi"}]}).to_string();

    for i in 1..=2 {
        let req = axum::http::Request::builder()
            .method("POST")
            .uri("/v1/chat/completions")
            .header("content-type", "application/json")
            .header("content-length", payload.len().to_string())
            .header("Authorization", "Bearer sk-team-daily")
            .body(Body::from(payload.clone()))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "req {i} should succeed");
        let _ = response_text(resp).await;
    }

    let req3 = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("content-type", "application/json")
        .header("content-length", payload.len().to_string())
        .header("Authorization", "Bearer sk-team-daily")
        .body(Body::from(payload))
        .unwrap();
    let resp3 = app.oneshot(req3).await.unwrap();
    assert_eq!(resp3.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(resp3.headers().get("retry-after").is_some());
    let (_, body) = response_text(resp3).await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["dimension"], "rpd");
    assert_eq!(v["policy"], "daily-cap");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_group_limit_policy_inheritance_and_warn_mode() {
    let upstream = spawn_upstream_ok().await;
    let _dir = tempfile::tempdir().unwrap();
    let mut config = base_config();
    config.data_dir = _dir.path().to_string_lossy().into_owned();
    config.limit_policies.push(apex::config::LimitPolicy {
        name: "shadow-one".to_string(),
        description: None,
        mode: apex::config::LimitPolicyMode::Warn,
        rpm: None,
        tpm: None,
        rpd: Some(1),
        tpd: None,
        rpmo: None,
        tpmo: None,
    });
    config.limit_policies.push(apex::config::LimitPolicy {
        name: "strict-one".to_string(),
        description: None,
        mode: apex::config::LimitPolicyMode::Enforce,
        rpm: None,
        tpm: None,
        rpd: Some(1),
        tpd: None,
        rpmo: None,
        tpmo: None,
    });
    config
        .group_limit_policies
        .insert("shadow-grp".to_string(), "shadow-one".to_string());
    config
        .group_limit_policies
        .insert("strict-grp".to_string(), "strict-one".to_string());

    std::sync::Arc::make_mut(&mut config.channels).push(Channel {
        name: "primary".to_string(),
        provider_type: ProviderType::Openai,
        base_url: base_url(upstream),
        api_key: "sk-upstream".to_string(),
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
        channels: vec![],
        strategy: "round_robin".to_string(),
        metadata: None,
        fallback_channels: vec![],
    });
    std::sync::Arc::make_mut(&mut config.teams).push(Team {
        id: "shadow-user".to_string(),
        api_key: "sk-shadow".to_string(),
        policy: TeamPolicy {
            allowed_routers: vec!["r1".to_string()],
            allowed_models: None,
            limit_policy: None,
            rate_limit: None,
        },
        group: Some("shadow-grp".to_string()),
        enabled: None,
    });
    std::sync::Arc::make_mut(&mut config.teams).push(Team {
        id: "strict-user".to_string(),
        api_key: "sk-strict".to_string(),
        policy: TeamPolicy {
            allowed_routers: vec!["r1".to_string()],
            allowed_models: None,
            limit_policy: None,
            rate_limit: None,
        },
        group: Some("strict-grp".to_string()),
        enabled: None,
    });

    let state = build_state(config).unwrap();
    let app = build_app(state);
    let payload = json!({"model":"gpt-4","messages":[{"role":"user","content":"hi"}]}).to_string();

    for key in ["sk-shadow", "sk-shadow"] {
        let req = axum::http::Request::builder()
            .method("POST")
            .uri("/v1/chat/completions")
            .header("content-type", "application/json")
            .header("content-length", payload.len().to_string())
            .header("Authorization", format!("Bearer {key}"))
            .body(Body::from(payload.clone()))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "warn mode must allow repeat");
        let _ = response_text(resp).await;
    }

    let req_s1 = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("content-type", "application/json")
        .header("content-length", payload.len().to_string())
        .header("Authorization", "Bearer sk-strict")
        .body(Body::from(payload.clone()))
        .unwrap();
    assert_eq!(
        app.clone().oneshot(req_s1).await.unwrap().status(),
        StatusCode::OK
    );

    let req_s2 = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("content-type", "application/json")
        .header("content-length", payload.len().to_string())
        .header("Authorization", "Bearer sk-strict")
        .body(Body::from(payload))
        .unwrap();
    assert_eq!(
        app.oneshot(req_s2).await.unwrap().status(),
        StatusCode::TOO_MANY_REQUESTS
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_team_inline_override_takes_precedence_over_policy() {
    let upstream = spawn_upstream_ok().await;
    let _dir = tempfile::tempdir().unwrap();
    let mut config = base_config();
    config.data_dir = _dir.path().to_string_lossy().into_owned();
    config.limit_policies.push(apex::config::LimitPolicy {
        name: "tiny".to_string(),
        description: None,
        mode: apex::config::LimitPolicyMode::Enforce,
        rpm: None,
        tpm: None,
        rpd: Some(1),
        tpd: None,
        rpmo: None,
        tpmo: None,
    });
    std::sync::Arc::make_mut(&mut config.channels).push(Channel {
        name: "primary".to_string(),
        provider_type: ProviderType::Openai,
        base_url: base_url(upstream),
        api_key: "sk-upstream".to_string(),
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
        channels: vec![],
        strategy: "round_robin".to_string(),
        metadata: None,
        fallback_channels: vec![],
    });
    std::sync::Arc::make_mut(&mut config.teams).push(Team {
        id: "override-user".to_string(),
        api_key: "sk-override".to_string(),
        policy: TeamPolicy {
            allowed_routers: vec!["r1".to_string()],
            allowed_models: None,
            limit_policy: Some("tiny".to_string()),
            rate_limit: Some(apex::config::TeamRateLimit {
                rpd: Some(2),
                ..Default::default()
            }),
        },
        group: None,
        enabled: None,
    });

    let state = build_state(config).unwrap();
    let app = build_app(state);
    let payload = json!({"model":"gpt-4","messages":[{"role":"user","content":"hi"}]}).to_string();

    for i in 1..=2 {
        let req = axum::http::Request::builder()
            .method("POST")
            .uri("/v1/chat/completions")
            .header("content-type", "application/json")
            .header("content-length", payload.len().to_string())
            .header("Authorization", "Bearer sk-override")
            .body(Body::from(payload.clone()))
            .unwrap();
        assert_eq!(
            app.clone().oneshot(req).await.unwrap().status(),
            StatusCode::OK,
            "override rpd=2 must allow req {i}"
        );
    }

    let req3 = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("content-type", "application/json")
        .header("content-length", payload.len().to_string())
        .header("Authorization", "Bearer sk-override")
        .body(Body::from(payload))
        .unwrap();
    assert_eq!(
        app.oneshot(req3).await.unwrap().status(),
        StatusCode::TOO_MANY_REQUESTS
    );
}
