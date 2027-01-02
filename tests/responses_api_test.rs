mod common;
use common::*;

use apex::config::{
    Channel, MatchSpec, ProviderType, Router as GatewayRouter, RouterRule, TargetChannel, Team,
    TeamPolicy,
};
use apex::server::{build_app, build_state};
use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::routing::{get, post};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

#[derive(Clone, Debug)]
struct RecordedCall {
    tag: String,
    method: String,
    path: String,
    body: Option<Value>,
}

async fn spawn_mock_responses_upstream(
    tag: &'static str,
    response_id: &'static str,
    log: Arc<Mutex<Vec<RecordedCall>>>,
) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let log_post = log.clone();
    let log_get = log.clone();
    let log_del = log.clone();
    let log_cancel = log.clone();
    let log_cancel_route = log.clone();
    let log_items = log.clone();
    let log_tokens = log.clone();
    let log_chat = log.clone();

    let app = Router::new()
        .route(
            "/v1/chat/completions",
            post(move |uri: Uri, bytes: Bytes| {
                let log = log_chat.clone();
                async move {
                    log.lock().unwrap().push(RecordedCall {
                        tag: tag.to_string(),
                        method: "POST".to_string(),
                        path: uri.path().to_string(),
                        body: serde_json::from_slice(&bytes).ok(),
                    });
                    (
                        StatusCode::OK,
                        [("content-type", "application/json")],
                        json!({"id":"chat_1","choices":[{"message":{"role":"assistant","content":"ok"}}],"usage":{"prompt_tokens":5,"completion_tokens":2}}).to_string(),
                    )
                }
            }),
        )
        .route(
            "/api/coding/paas/v4/chat/completions",
            post(move |uri: Uri, bytes: Bytes| {
                let log = log.clone();
                async move {
                    log.lock().unwrap().push(RecordedCall {
                        tag: tag.to_string(),
                        method: "POST".to_string(),
                        path: uri.path().to_string(),
                        body: serde_json::from_slice(&bytes).ok(),
                    });
                    (
                        StatusCode::OK,
                        [("content-type", "application/json")],
                        json!({"id":"chat_zai","choices":[]}).to_string(),
                    )
                }
            }),
        )
        .route(
            "/api/v1/responses",
            post(move |uri: Uri, bytes: Bytes| {
                let log = log_post.clone();
                async move {
                    let parsed: Option<Value> = serde_json::from_slice(&bytes).ok();
                    let is_stream = parsed
                        .as_ref()
                        .and_then(|v| v.get("stream"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    log.lock().unwrap().push(RecordedCall {
                        tag: tag.to_string(),
                        method: "POST".to_string(),
                        path: uri.path().to_string(),
                        body: parsed.clone(),
                    });

                    // Mimic OpenAI rejecting `stream_options` on /v1/responses!
                    if parsed
                        .as_ref()
                        .is_some_and(|v| v.get("stream_options").is_some())
                    {
                        return (
                            StatusCode::BAD_REQUEST,
                            [("content-type", "application/json")],
                            json!({"error":{"message":"Unknown parameter: 'stream_options'.","type":"invalid_request_error"}}).to_string(),
                        );
                    }

                    if is_stream {
                        let sse = format!(
                            "event: response.created\ndata: {{\"type\":\"response.created\",\"response\":{{\"id\":\"{response_id}\",\"object\":\"response\"}}}}\n\n\
                             event: response.output_text.delta\ndata: {{\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}}\n\n\
                             event: response.completed\ndata: {{\"type\":\"response.completed\",\"response\":{{\"id\":\"{response_id}\",\"object\":\"response\",\"usage\":{{\"input_tokens\":120,\"input_tokens_details\":{{\"cached_tokens\":80}},\"output_tokens\":18}}}}}}\n\n"
                        );
                        (
                            StatusCode::OK,
                            [("content-type", "text/event-stream")],
                            sse,
                        )
                    } else {
                        (
                            StatusCode::OK,
                            [("content-type", "application/json")],
                            json!({
                                "id": response_id,
                                "object": "response",
                                "output": [{"type": "message", "content": [{"type": "output_text", "text": "hello"}]}],
                                "usage": {
                                    "input_tokens": 50,
                                    "input_tokens_details": { "cached_tokens": 20 },
                                    "output_tokens": 10
                                }
                            })
                            .to_string(),
                        )
                    }
                }
            }),
        )
        .route(
            "/v1/responses",
            post(move |uri: Uri, bytes: Bytes| {
                let log = log_get.clone();
                async move {
                    let parsed: Option<Value> = serde_json::from_slice(&bytes).ok();
                    let is_stream = parsed
                        .as_ref()
                        .and_then(|v| v.get("stream"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    log.lock().unwrap().push(RecordedCall {
                        tag: tag.to_string(),
                        method: "POST".to_string(),
                        path: uri.path().to_string(),
                        body: parsed.clone(),
                    });
                    if parsed
                        .as_ref()
                        .is_some_and(|v| v.get("stream_options").is_some())
                    {
                        return (
                            StatusCode::BAD_REQUEST,
                            [("content-type", "application/json")],
                            json!({"error":{"message":"Unknown parameter: 'stream_options'.","type":"invalid_request_error"}}).to_string(),
                        );
                    }
                    if is_stream {
                        let sse = format!(
                            "event: response.created\ndata: {{\"type\":\"response.created\",\"response\":{{\"id\":\"{response_id}\",\"object\":\"response\"}}}}\n\n\
                             event: response.output_text.delta\ndata: {{\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}}\n\n\
                             event: response.completed\ndata: {{\"type\":\"response.completed\",\"response\":{{\"id\":\"{response_id}\",\"object\":\"response\",\"usage\":{{\"input_tokens\":120,\"input_tokens_details\":{{\"cached_tokens\":80}},\"output_tokens\":18}}}}}}\n\n"
                        );
                        (
                            StatusCode::OK,
                            [("content-type", "text/event-stream")],
                            sse,
                        )
                    } else {
                        (
                            StatusCode::OK,
                            [("content-type", "application/json")],
                            json!({
                                "id": response_id,
                                "object": "response",
                                "output": [{"type": "message", "content": [{"type": "output_text", "text": "hello"}]}],
                                "usage": {
                                    "input_tokens": 50,
                                    "input_tokens_details": { "cached_tokens": 20 },
                                    "output_tokens": 10
                                }
                            })
                            .to_string(),
                        )
                    }
                }
            }),
        )
        .route(
            "/v1/responses/input_tokens",
            post(move |uri: Uri, bytes: Bytes| {
                let log = log_tokens.clone();
                async move {
                    log.lock().unwrap().push(RecordedCall {
                        tag: tag.to_string(),
                        method: "POST".to_string(),
                        path: uri.path().to_string(),
                        body: serde_json::from_slice(&bytes).ok(),
                    });
                    (
                        StatusCode::OK,
                        [("content-type", "application/json")],
                        json!({"object": "response.input_tokens", "input_tokens": 7}).to_string(),
                    )
                }
            }),
        )
        .route(
            "/v1/responses/:id",
            get(move |uri: Uri, _headers: HeaderMap| {
                let log = log_del.clone();
                async move {
                    log.lock().unwrap().push(RecordedCall {
                        tag: tag.to_string(),
                        method: "GET".to_string(),
                        path: uri.path().to_string(),
                        body: None,
                    });
                    (
                        StatusCode::OK,
                        [("content-type", "application/json")],
                        json!({
                            "id": response_id,
                            "object": "response",
                            "status": "completed",
                            "usage": {
                                "input_tokens": 120,
                                "input_tokens_details": { "cached_tokens": 80 },
                                "output_tokens": 18
                            }
                        })
                        .to_string(),
                    )
                }
            })
            .delete(move |uri: Uri| {
                let log = log_cancel.clone();
                async move {
                    log.lock().unwrap().push(RecordedCall {
                        tag: tag.to_string(),
                        method: "DELETE".to_string(),
                        path: uri.path().to_string(),
                        body: None,
                    });
                    (
                        StatusCode::OK,
                        [("content-type", "application/json")],
                        json!({"id": response_id, "deleted": true}).to_string(),
                    )
                }
            }),
        )
        .route(
            "/v1/responses/:id/cancel",
            post(move |uri: Uri| {
                let log = log_cancel_route.clone();
                async move {
                    log.lock().unwrap().push(RecordedCall {
                        tag: tag.to_string(),
                        method: "POST".to_string(),
                        path: uri.path().to_string(),
                        body: None,
                    });
                    (
                        StatusCode::OK,
                        [("content-type", "application/json")],
                        json!({
                            "id": response_id,
                            "status": "cancelled",
                            "usage": {
                                "input_tokens": 120,
                                "input_tokens_details": { "cached_tokens": 80 },
                                "output_tokens": 18
                            }
                        })
                        .to_string(),
                    )
                }
            }),
        )
        .route(
            "/v1/responses/:id/input_items",
            get(move |uri: Uri| {
                let log = log_items.clone();
                async move {
                    log.lock().unwrap().push(RecordedCall {
                        tag: tag.to_string(),
                        method: "GET".to_string(),
                        path: uri.path().to_string(),
                        body: None,
                    });
                    (
                        StatusCode::OK,
                        [("content-type", "application/json")],
                        json!({"object": "list", "data": []}).to_string(),
                    )
                }
            }),
        );

    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    addr
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_api_streaming_usage_stateful_lifecycle_and_tenant_isolation() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let up_a = spawn_mock_responses_upstream("ch-a", "resp_a_1", calls.clone()).await;
    let up_b = spawn_mock_responses_upstream("ch-b", "resp_b_1", calls.clone()).await;

    let dir = tempfile::tempdir().unwrap();
    let mut config = base_config();
    config.data_dir = dir.path().to_string_lossy().to_string();

    Arc::make_mut(&mut config.teams).extend([
        Team {
            id: "team-a".to_string(),
            api_key: "sk-team-a".to_string(),
            policy: TeamPolicy {
                allowed_routers: vec!["r-main".to_string()],
                allowed_models: None,
                limit_policy: None,
                rate_limit: None,
            },
            group: None,
            enabled: None,
        },
        Team {
            id: "team-b".to_string(),
            api_key: "sk-team-b".to_string(),
            policy: TeamPolicy {
                allowed_routers: vec!["r-main".to_string()],
                allowed_models: None,
                limit_policy: None,
                rate_limit: None,
            },
            group: None,
            enabled: None,
        },
    ]);

    Arc::make_mut(&mut config.channels).extend([
        Channel {
            name: "ch-a".to_string(),
            provider_type: ProviderType::Openai,
            base_url: format!("http://{up_a}/v1"),
            api_key: "sk-up-a".to_string(),
            anthropic_base_url: None,
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: Some(vec!["gpt-5".to_string()]),
            timeouts: None,
            pricing: None,
        },
        Channel {
            name: "ch-b".to_string(),
            provider_type: ProviderType::Openai,
            base_url: format!("http://{up_b}/v1"),
            api_key: "sk-up-b".to_string(),
            anthropic_base_url: None,
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: Some(vec!["gpt-5".to_string()]),
            timeouts: None,
            pricing: None,
        },
    ]);

    // Put `ch-b` FIRST in priority order so any `previous_response_id` targeting
    // `resp_a_1` MUST be explicitly re-pinned back to `ch-a` (or vice versa).
    Arc::make_mut(&mut config.routers).push(GatewayRouter {
        name: "r-main".to_string(),
        channels: vec![],
        strategy: "priority".to_string(),
        metadata: None,
        fallback_channels: vec![],
        rules: vec![RouterRule {
            session_affinity: false,
            match_spec: MatchSpec {
                models: vec!["gpt-5".to_string()],
            },
            channels: vec![
                TargetChannel {
                    name: "ch-a".to_string(),
                    weight: 1,
                },
                TargetChannel {
                    name: "ch-b".to_string(),
                    weight: 1,
                },
            ],
            strategy: "priority".to_string(),
        }],
    });

    let state = build_state(config).unwrap();
    let app = build_app(state.clone());

    // 1. Streaming POST /v1/responses must NOT send `stream_options`, must capture
    //    `response_id`, and must record `response.completed` usage + cached_tokens.
    let req = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/responses")
        .header("Authorization", "Bearer sk-team-a")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"model": "gpt-5", "input": "hello", "stream": true}).to_string(),
        ))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let sse_bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
        .await
        .unwrap();
    let sse_text = String::from_utf8_lossy(&sse_bytes);
    assert!(sse_text.contains("response.completed"));
    let first_call_body = calls.lock().unwrap()[0].body.clone().unwrap();
    assert!(first_call_body.get("stream_options").is_none());

    // Verify usage recorded in SQLite (input = 120 - 80 = 40, cache_read = 80, output = 18).
    let (records, _) = state
        .database
        .get_usage_records(Some("team-a"), None, None, None, None, None, None, 10, 0)
        .unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].protocol.as_deref(), Some("openai_responses"));
    assert_eq!(records[0].endpoint.as_deref(), Some("POST /v1/responses"));
    assert!(records[0].is_stream);
    assert_eq!(records[0].input_tokens, 40);
    assert_eq!(records[0].cache_read_tokens, 80);
    assert_eq!(records[0].output_tokens, 18);
    assert!(records[0].ttft_ms.is_some());

    // 2. Flip priority so `ch-b` is first — follow-ups for `resp_a_1` MUST still hit `ch-a`.
    {
        let mut cfg = state.config.write().unwrap();
        Arc::make_mut(&mut cfg.routers)[0].rules[0].channels = vec![
            TargetChannel {
                name: "ch-b".to_string(),
                weight: 1,
            },
            TargetChannel {
                name: "ch-a".to_string(),
                weight: 1,
            },
        ];
    }

    let followup = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/responses")
        .header("Authorization", "Bearer sk-team-a")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"model": "gpt-5", "previous_response_id": "resp_a_1", "input": "next"})
                .to_string(),
        ))
        .unwrap();
    let resp = app.clone().oneshot(followup).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let _ = axum::body::to_bytes(resp.into_body(), 64 * 1024)
        .await
        .unwrap();
    assert_eq!(calls.lock().unwrap().last().unwrap().tag, "ch-a");

    // 3. Sub-endpoints route directly to `ch-a`.
    for (method, uri) in [
        ("GET", "/v1/responses/resp_a_1"),
        ("POST", "/v1/responses/resp_a_1/cancel"),
        ("GET", "/v1/responses/resp_a_1/input_items"),
    ] {
        let req = axum::http::Request::builder()
            .method(method)
            .uri(uri)
            .header("Authorization", "Bearer sk-team-a")
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "{method} {uri}");
        let last = calls.lock().unwrap().last().unwrap().clone();
        assert_eq!(last.tag, "ch-a");
        assert_eq!(last.method, method);
        assert_eq!(last.path, uri);
    }

    // Verify GET /v1/responses/:id and POST .../cancel did NOT double-bill usage
    // even though the upstream echoed the original `usage` snapshot.
    let (after_sub, _) = state
        .database
        .get_usage_records(Some("team-a"), None, None, None, None, None, None, 20, 0)
        .unwrap();
    for rec in &after_sub {
        if matches!(
            rec.endpoint.as_deref(),
            Some("GET /v1/responses/resp_a_1" | "POST /v1/responses/resp_a_1/cancel")
        ) {
            assert_eq!(
                rec.input_tokens,
                0,
                "must not re-bill {}",
                rec.endpoint.as_deref().unwrap_or("")
            );
            assert_eq!(
                rec.output_tokens,
                0,
                "must not re-bill {}",
                rec.endpoint.as_deref().unwrap_or("")
            );
            assert_eq!(
                rec.cache_read_tokens,
                0,
                "must not re-bill {}",
                rec.endpoint.as_deref().unwrap_or("")
            );
        }
    }

    // 4. Tenant isolation: team-b gets 404 for team-a's response_id.
    let cross_tenant = axum::http::Request::builder()
        .method("GET")
        .uri("/v1/responses/resp_a_1")
        .header("Authorization", "Bearer sk-team-b")
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        app.clone().oneshot(cross_tenant).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );

    // 5. Static `/v1/responses/input_tokens` route is NOT shadowed by `:response_id`.
    let input_tokens = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/responses/input_tokens")
        .header("Authorization", "Bearer sk-team-a")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"model": "gpt-5", "input": "count me"}).to_string(),
        ))
        .unwrap();
    let resp = app.clone().oneshot(input_tokens).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        calls.lock().unwrap().last().unwrap().path,
        "/v1/responses/input_tokens"
    );

    // 6. DELETE forwards to `ch-a` and evicts the cached route.
    let del = axum::http::Request::builder()
        .method("DELETE")
        .uri("/v1/responses/resp_a_1")
        .header("Authorization", "Bearer sk-team-a")
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        app.clone().oneshot(del).await.unwrap().status(),
        StatusCode::OK
    );
    let after_del = axum::http::Request::builder()
        .method("GET")
        .uri("/v1/responses/resp_a_1")
        .header("Authorization", "Bearer sk-team-a")
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        app.clone().oneshot(after_del).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_base_url_override_and_anthropic_rejection() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let up = spawn_mock_responses_upstream("zai", "resp_zai_1", calls.clone()).await;

    let dir = tempfile::tempdir().unwrap();
    let mut config = base_config();
    config.data_dir = dir.path().to_string_lossy().to_string();
    Arc::make_mut(&mut config.teams).push(Team {
        id: "t1".to_string(),
        api_key: "sk-t1".to_string(),
        policy: TeamPolicy {
            allowed_routers: vec!["r1".to_string()],
            allowed_models: None,
            limit_policy: None,
            rate_limit: None,
        },
        group: None,
        enabled: None,
    });
    Arc::make_mut(&mut config.channels).extend([
        Channel {
            name: "zai".to_string(),
            provider_type: ProviderType::Zai,
            base_url: format!("http://{up}/api/coding/paas/v4"),
            api_key: "sk-zai".to_string(),
            anthropic_base_url: None,
            responses_base_url: Some(format!("http://{up}/api/v1")),
            headers: None,
            model_map: None,
            models: Some(vec!["glm-5.4".to_string()]),
            timeouts: None,
            pricing: None,
        },
        Channel {
            name: "anth".to_string(),
            provider_type: ProviderType::Anthropic,
            base_url: format!("http://{up}/v1"),
            api_key: "sk-anth".to_string(),
            anthropic_base_url: None,
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: Some(vec!["claude-4".to_string()]),
            timeouts: None,
            pricing: None,
        },
    ]);
    Arc::make_mut(&mut config.routers).push(GatewayRouter {
        name: "r1".to_string(),
        channels: vec![],
        strategy: "priority".to_string(),
        metadata: None,
        fallback_channels: vec![],
        rules: vec![
            RouterRule {
                session_affinity: false,
                match_spec: MatchSpec {
                    models: vec!["glm-*".to_string()],
                },
                channels: vec![TargetChannel {
                    name: "zai".to_string(),
                    weight: 1,
                }],
                strategy: "priority".to_string(),
            },
            RouterRule {
                session_affinity: false,
                match_spec: MatchSpec {
                    models: vec!["claude-*".to_string()],
                },
                channels: vec![TargetChannel {
                    name: "anth".to_string(),
                    weight: 1,
                }],
                strategy: "priority".to_string(),
            },
        ],
    });

    let state = build_state(config).unwrap();
    let app = build_app(state);

    // Chat hits /api/coding/paas/v4/chat/completions
    let chat = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("Authorization", "Bearer sk-t1")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"model": "glm-5.4", "messages": [{"role":"user","content":"hi"}]}).to_string(),
        ))
        .unwrap();
    assert_eq!(
        app.clone().oneshot(chat).await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(
        calls.lock().unwrap().last().unwrap().path,
        "/api/coding/paas/v4/chat/completions"
    );

    // Responses hits /api/v1/responses
    let responses = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/responses")
        .header("Authorization", "Bearer sk-t1")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"model": "glm-5.4", "input": "hi"}).to_string(),
        ))
        .unwrap();
    assert_eq!(
        app.clone().oneshot(responses).await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(
        calls.lock().unwrap().last().unwrap().path,
        "/api/v1/responses"
    );

    // Anthropic without responses_base_url is rejected with 400 (no upstream call).
    let before = calls.lock().unwrap().len();
    let rejected = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/responses")
        .header("Authorization", "Bearer sk-t1")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"model": "claude-4", "input": "hi"}).to_string(),
        ))
        .unwrap();
    assert_eq!(
        app.clone().oneshot(rejected).await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(calls.lock().unwrap().len(), before);
}
