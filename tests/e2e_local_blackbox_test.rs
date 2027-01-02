mod harness;

use apex::config::{Channel, ProviderType, TargetChannel, save_config};
use axum::http::StatusCode;
use harness::config_builder::write_config;
use harness::env::E2eEnv;
use harness::gateway_process::{GatewayProcess, pick_listen_addr};
use harness::mock_provider::MockProvider;
use reqwest::Client;
use serde_json::json;
use std::time::Duration;
use tempfile::tempdir;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_blackbox_openai_chat_and_models_work() {
    let upstream = MockProvider::spawn("mock-openai").await.unwrap();
    let listen = pick_listen_addr().unwrap();
    let dir = tempdir().unwrap();
    let config_path = dir.path().join("generated.e2e.config.json");

    let env: E2eEnv = format!(
        r#"
APEX_E2E_LISTEN={listen}
APEX_E2E_TEAM_ID=blackbox-team
APEX_E2E_TEAM_KEY=sk-blackbox-team
APEX_E2E_ADMIN_KEY=sk-blackbox-admin
APEX_E2E_ROUTER_NAME=blackbox-router
APEX_E2E_TEST_MODEL=apex-test-chat

APEX_UPSTREAM_1_ENABLED=true
APEX_UPSTREAM_1_NAME=mock_openai
APEX_UPSTREAM_1_TYPE=openai
APEX_UPSTREAM_1_BASE_URL={}
APEX_UPSTREAM_1_MODEL=mock-openai-model
"#,
        upstream.base_url()
    )
    .parse()
    .unwrap();

    write_config(&env, &config_path).unwrap();

    let mut gateway = GatewayProcess::spawn(&config_path, &listen).unwrap();
    gateway.wait_until_ready(Duration::from_secs(10)).unwrap();

    let client = Client::new();

    let chat = client
        .post(format!("{}/v1/chat/completions", gateway.base_url()))
        .header("Authorization", "Bearer sk-blackbox-team")
        .header("Content-Type", "application/json")
        .json(&json!({
            "model": "apex-test-chat",
            "messages": [{"role": "user", "content": "hello"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(chat.status(), 200, "gateway logs:\n{}", gateway.read_logs());
    let chat_body: serde_json::Value = chat.json().await.unwrap();
    assert_eq!(
        chat_body["choices"][0]["message"]["content"],
        "response from mock-openai"
    );

    let models = client
        .get(format!("{}/v1/models", gateway.base_url()))
        .header("Authorization", "Bearer sk-blackbox-team")
        .send()
        .await
        .unwrap();
    assert_eq!(
        models.status(),
        200,
        "gateway logs:\n{}",
        gateway.read_logs()
    );
    let models_body: serde_json::Value = models.json().await.unwrap();
    assert_eq!(models_body["object"], "list");

    let metrics = client
        .get(format!("{}/metrics", gateway.base_url()))
        .header("Authorization", "Bearer sk-blackbox-admin")
        .send()
        .await
        .unwrap();
    assert_eq!(
        metrics.status(),
        200,
        "gateway logs:\n{}",
        gateway.read_logs()
    );
    let metrics_body = metrics.text().await.unwrap();
    assert!(metrics_body.contains("apex_requests_total"));
    assert!(metrics_body.contains("blackbox-router"));

    let usage = client
        .get(format!("{}/api/usage?limit=5", gateway.base_url()))
        .header("Authorization", "Bearer sk-blackbox-admin")
        .send()
        .await
        .unwrap();
    assert_eq!(
        usage.status(),
        200,
        "gateway logs:\n{}",
        gateway.read_logs()
    );
    let usage_body: serde_json::Value = usage.json().await.unwrap();
    assert_eq!(usage_body["total"], 1);
    assert_eq!(usage_body["data"][0]["team_id"], "blackbox-team");
    assert_eq!(usage_body["data"][0]["router"], "blackbox-router");
    assert_eq!(usage_body["data"][0]["channel"], "mock_openai");
    assert_eq!(usage_body["data"][0]["model"], "apex-test-chat");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_blackbox_gateway_run_uses_apex_config_env() {
    let upstream = MockProvider::spawn("mock-run-env").await.unwrap();
    let listen = pick_listen_addr().unwrap();
    let dir = tempdir().unwrap();
    let config_path = dir.path().join("generated.e2e.config.json");

    let env: E2eEnv = format!(
        r#"
APEX_E2E_LISTEN={listen}
APEX_E2E_TEAM_ID=run-env-team
APEX_E2E_TEAM_KEY=sk-run-env-team
APEX_E2E_ADMIN_KEY=sk-run-env-admin
APEX_E2E_ROUTER_NAME=run-env-router
APEX_E2E_TEST_MODEL=apex-test-chat

APEX_UPSTREAM_1_ENABLED=true
APEX_UPSTREAM_1_NAME=mock_run_env
APEX_UPSTREAM_1_TYPE=openai
APEX_UPSTREAM_1_BASE_URL={}
APEX_UPSTREAM_1_MODEL=mock-run-env-model
"#,
        upstream.base_url()
    )
    .parse()
    .unwrap();

    write_config(&env, &config_path).unwrap();

    let mut gateway = GatewayProcess::spawn_run_with_env_config(&config_path, &listen).unwrap();
    gateway.wait_until_ready(Duration::from_secs(10)).unwrap();

    let response = Client::new()
        .post(format!("{}/v1/chat/completions", gateway.base_url()))
        .header("Authorization", "Bearer sk-run-env-team")
        .header("Content-Type", "application/json")
        .json(&json!({
            "model": "apex-test-chat",
            "messages": [{"role": "user", "content": "hello"}]
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(
        response.status(),
        200,
        "gateway logs:\n{}",
        gateway.read_logs()
    );
    let body: serde_json::Value = response.json().await.unwrap();
    assert_eq!(
        body["choices"][0]["message"]["content"],
        "response from mock-run-env"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_blackbox_anthropic_messages_and_stream_work() {
    let upstream = MockProvider::spawn("mock-anthropic").await.unwrap();
    let listen = pick_listen_addr().unwrap();
    let dir = tempdir().unwrap();
    let config_path = dir.path().join("generated.e2e.config.json");

    let env: E2eEnv = format!(
        r#"
APEX_E2E_LISTEN={listen}
APEX_E2E_TEAM_ID=anthropic-team
APEX_E2E_TEAM_KEY=sk-anthropic-team
APEX_E2E_ADMIN_KEY=sk-anthropic-admin
APEX_E2E_ROUTER_NAME=anthropic-router
APEX_E2E_TEST_MODEL=apex-test-chat

APEX_UPSTREAM_1_ENABLED=true
APEX_UPSTREAM_1_NAME=mock_anthropic
APEX_UPSTREAM_1_TYPE=anthropic
APEX_UPSTREAM_1_BASE_URL={}
APEX_UPSTREAM_1_ANTHROPIC_BASE_URL={}
APEX_UPSTREAM_1_API_KEY=sk-upstream
APEX_UPSTREAM_1_MODEL=claude-test-model
APEX_UPSTREAM_1_HEADERS_JSON={{"anthropic-version":"2023-06-01"}}
"#,
        upstream.base_url(),
        upstream.base_url()
    )
    .parse()
    .unwrap();

    write_config(&env, &config_path).unwrap();

    let mut gateway = GatewayProcess::spawn(&config_path, &listen).unwrap();
    gateway.wait_until_ready(Duration::from_secs(10)).unwrap();

    let client = Client::new();

    let message = client
        .post(format!("{}/v1/messages", gateway.base_url()))
        .header("x-api-key", "sk-anthropic-team")
        .header("anthropic-version", "2023-06-01")
        .header("Content-Type", "application/json")
        .json(&json!({
            "model": "apex-test-chat",
            "max_tokens": 64,
            "messages": [{"role": "user", "content": "hello"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        message.status(),
        200,
        "gateway logs:\n{}",
        gateway.read_logs()
    );
    let message_body: serde_json::Value = message.json().await.unwrap();
    assert_eq!(message_body["type"], "message");
    assert_eq!(
        message_body["content"][0]["text"],
        "response from mock-anthropic"
    );

    let stream = client
        .post(format!("{}/v1/messages", gateway.base_url()))
        .header("x-api-key", "sk-anthropic-team")
        .header("anthropic-version", "2023-06-01")
        .header("Content-Type", "application/json")
        .json(&json!({
            "model": "apex-test-chat",
            "max_tokens": 64,
            "stream": true,
            "messages": [{"role": "user", "content": "stream please"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        stream.status(),
        200,
        "gateway logs:\n{}",
        gateway.read_logs()
    );
    let stream_body = stream.text().await.unwrap();
    assert!(stream_body.contains("event: message_start"));
    assert!(stream_body.contains("stream from mock-anthropic"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_blackbox_openai_embeddings_work() {
    let upstream = MockProvider::spawn("mock-openai-embeddings").await.unwrap();
    let listen = pick_listen_addr().unwrap();
    let dir = tempdir().unwrap();
    let config_path = dir.path().join("generated.embeddings.e2e.config.json");

    let env: E2eEnv = format!(
        r#"
APEX_E2E_LISTEN={listen}
APEX_E2E_TEAM_ID=embeddings-team
APEX_E2E_TEAM_KEY=sk-embeddings-team
APEX_E2E_ADMIN_KEY=sk-embeddings-admin
APEX_E2E_ROUTER_NAME=embeddings-router
APEX_E2E_TEST_MODEL=apex-test-embedding

APEX_UPSTREAM_1_ENABLED=true
APEX_UPSTREAM_1_NAME=mock_openai_embeddings
APEX_UPSTREAM_1_TYPE=openai
APEX_UPSTREAM_1_BASE_URL={}
APEX_UPSTREAM_1_MODEL=text-embedding-3-small
"#,
        upstream.base_url()
    )
    .parse()
    .unwrap();

    write_config(&env, &config_path).unwrap();

    let mut gateway = GatewayProcess::spawn(&config_path, &listen).unwrap();
    gateway.wait_until_ready(Duration::from_secs(10)).unwrap();

    let client = Client::new();
    let embeddings = client
        .post(format!("{}/v1/embeddings", gateway.base_url()))
        .header("Authorization", "Bearer sk-embeddings-team")
        .header("Content-Type", "application/json")
        .json(&json!({
            "model": "apex-test-embedding",
            "input": ["hello", "world"]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        embeddings.status(),
        200,
        "gateway logs:\n{}",
        gateway.read_logs()
    );

    let embeddings_body: serde_json::Value = embeddings.json().await.unwrap();
    assert_eq!(embeddings_body["object"], "list");
    assert_eq!(embeddings_body["model"], "text-embedding-3-small");
    assert_eq!(embeddings_body["data"].as_array().unwrap().len(), 2);
    assert_eq!(embeddings_body["data"][0]["object"], "embedding");
    assert_eq!(embeddings_body["usage"]["prompt_tokens"], 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_blackbox_claude_code_to_gemini_work() {
    let upstream = MockProvider::spawn("mock-gemini-openai").await.unwrap();
    let listen = pick_listen_addr().unwrap();
    let dir = tempdir().unwrap();
    let config_path = dir.path().join("generated.gemini.e2e.config.json");

    let env: E2eEnv = format!(
        r#"
APEX_E2E_LISTEN={listen}
APEX_E2E_TEAM_ID=gemini-team
APEX_E2E_TEAM_KEY=sk-gemini-team
APEX_E2E_ADMIN_KEY=sk-gemini-admin
APEX_E2E_ROUTER_NAME=gemini-router
APEX_E2E_TEST_MODEL=gemini-3.1-pro-preview

APEX_UPSTREAM_1_ENABLED=true
APEX_UPSTREAM_1_NAME=mock_gemini
APEX_UPSTREAM_1_TYPE=gemini
APEX_UPSTREAM_1_BASE_URL={}
APEX_UPSTREAM_1_API_KEY=sk-gemini-upstream
APEX_UPSTREAM_1_MODEL=gemini-3.1-pro-preview
"#,
        upstream.base_url(),
    )
    .parse()
    .unwrap();

    write_config(&env, &config_path).unwrap();

    let mut gateway = GatewayProcess::spawn(&config_path, &listen).unwrap();
    gateway.wait_until_ready(Duration::from_secs(10)).unwrap();

    let client = Client::new();

    let message = client
        .post(format!("{}/v1/messages?beta=true", gateway.base_url()))
        .header("x-api-key", "sk-gemini-team")
        .header("anthropic-version", "2023-06-01")
        .header("Content-Type", "application/json")
        .json(&json!({
            "model": "gemini-3.1-pro-preview",
            "system": [
                {"type": "text", "text": "You are Claude Code."}
            ],
            "max_tokens": 128,
            "tools": [{
                "name": "run_command",
                "description": "Execute a shell command",
                "input_schema": {
                    "type": "object",
                    "properties": {
                        "cmd": {"type": "string"}
                    },
                    "required": ["cmd"]
                }
            }],
            "tool_choice": {
                "type": "tool",
                "name": "run_command",
                "disable_parallel_tool_use": true
            },
            "messages": [
                {
                    "role": "assistant",
                    "content": [
                        {"type": "text", "text": "I'll inspect the repo."},
                        {
                            "type": "tool_use",
                            "id": "toolu_123",
                            "name": "run_command",
                            "input": {"cmd": "pwd"}
                        }
                    ]
                },
                {
                    "role": "user",
                    "content": [
                        {
                            "type": "tool_result",
                            "tool_use_id": "toolu_123",
                            "content": [{"type": "text", "text": "/workspace/apex"}]
                        },
                        {"type": "text", "text": "Continue"}
                    ]
                }
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        message.status(),
        400,
        "gateway logs:\n{}",
        gateway.read_logs()
    );
    let message_body: serde_json::Value = message.json().await.unwrap();
    assert_eq!(message_body["type"], "error");
    assert_eq!(message_body["error"]["type"], "invalid_request_error");
    assert!(
        message_body["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("thought_signature")
    );

    let message_with_signature = client
        .post(format!("{}/v1/messages?beta=true", gateway.base_url()))
        .header("x-api-key", "sk-gemini-team")
        .header("anthropic-version", "2023-06-01")
        .header("Content-Type", "application/json")
        .json(&json!({
            "model": "gemini-3.1-pro-preview",
            "system": [
                {"type": "text", "text": "You are Claude Code."}
            ],
            "max_tokens": 128,
            "tools": [{
                "name": "run_command",
                "description": "Execute a shell command",
                "input_schema": {
                    "type": "object",
                    "properties": {
                        "cmd": {"type": "string"}
                    },
                    "required": ["cmd"]
                }
            }],
            "tool_choice": {
                "type": "tool",
                "name": "run_command",
                "disable_parallel_tool_use": true
            },
            "messages": [
                {
                    "role": "assistant",
                    "content": [
                        {"type": "text", "text": "I'll inspect the repo."},
                        {
                            "type": "tool_use",
                            "id": "toolu_123",
                            "name": "run_command",
                            "input": {"cmd": "pwd"},
                            "extra_content": {
                                "google": {
                                    "thought_signature": "sig_123"
                                }
                            }
                        }
                    ]
                },
                {
                    "role": "user",
                    "content": [
                        {
                            "type": "tool_result",
                            "tool_use_id": "toolu_123",
                            "content": [{"type": "text", "text": "/workspace/apex"}]
                        },
                        {"type": "text", "text": "Continue"}
                    ]
                }
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        message_with_signature.status(),
        200,
        "gateway logs:\n{}",
        gateway.read_logs()
    );
    let message_with_signature_body: serde_json::Value =
        message_with_signature.json().await.unwrap();
    assert_eq!(message_with_signature_body["type"], "message");
    assert_eq!(
        message_with_signature_body["content"][0]["text"],
        "response from mock-gemini-openai"
    );

    let stream = client
        .post(format!("{}/v1/messages?beta=true", gateway.base_url()))
        .header("x-api-key", "sk-gemini-team")
        .header("anthropic-version", "2023-06-01")
        .header("Content-Type", "application/json")
        .json(&json!({
            "model": "gemini-3.1-pro-preview",
            "max_tokens": 64,
            "stream": true,
            "messages": [{"role": "user", "content": "stream please"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        stream.status(),
        200,
        "gateway logs:\n{}",
        gateway.read_logs()
    );
    let stream_body = stream.text().await.unwrap();
    assert!(stream_body.contains("event: message_start"));
    assert!(stream_body.contains("stream from mock-gemini-openai"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_blackbox_fallback_to_secondary_channel_works() {
    let bad_upstream =
        MockProvider::spawn_failing_chat("mock-bad", StatusCode::INTERNAL_SERVER_ERROR)
            .await
            .unwrap();
    let good_upstream = MockProvider::spawn("mock-good").await.unwrap();
    let listen = pick_listen_addr().unwrap();
    let dir = tempdir().unwrap();
    let config_path = dir.path().join("generated.e2e.config.json");

    let env: E2eEnv = format!(
        r#"
APEX_E2E_LISTEN={listen}
APEX_E2E_TEAM_ID=fallback-team
APEX_E2E_TEAM_KEY=sk-fallback-team
APEX_E2E_ROUTER_NAME=fallback-router
APEX_E2E_TEST_MODEL=apex-test-chat

APEX_UPSTREAM_1_ENABLED=true
APEX_UPSTREAM_1_NAME=bad_primary
APEX_UPSTREAM_1_TYPE=openai
APEX_UPSTREAM_1_BASE_URL={}
APEX_UPSTREAM_1_MODEL=bad-model

APEX_UPSTREAM_2_ENABLED=true
APEX_UPSTREAM_2_NAME=good_fallback
APEX_UPSTREAM_2_TYPE=openai
APEX_UPSTREAM_2_BASE_URL={}
APEX_UPSTREAM_2_MODEL=good-model
"#,
        bad_upstream.base_url(),
        good_upstream.base_url(),
    )
    .parse()
    .unwrap();

    let mut config = harness::config_builder::build_config(&env, &config_path);
    std::sync::Arc::make_mut(&mut config.routers)[0].fallback_channels =
        vec!["good_fallback".to_string()];
    save_config(&config_path, &config).unwrap();

    let mut gateway = GatewayProcess::spawn(&config_path, &listen).unwrap();
    gateway.wait_until_ready(Duration::from_secs(10)).unwrap();

    let client = Client::new();
    let chat = client
        .post(format!("{}/v1/chat/completions", gateway.base_url()))
        .header("Authorization", "Bearer sk-fallback-team")
        .header("Content-Type", "application/json")
        .json(&json!({
            "model": "apex-test-chat",
            "messages": [{"role": "user", "content": "hello"}]
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(chat.status(), 200, "gateway logs:\n{}", gateway.read_logs());
    let chat_body: serde_json::Value = chat.json().await.unwrap();
    assert_eq!(
        chat_body["choices"][0]["message"]["content"],
        "response from mock-good"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_blackbox_body_read_error_falls_back_to_secondary_channel() {
    let bad_upstream = MockProvider::spawn_body_error_chat().await.unwrap();
    let good_upstream = MockProvider::spawn("mock-good-body-fallback")
        .await
        .unwrap();
    let listen = pick_listen_addr().unwrap();
    let dir = tempdir().unwrap();
    let config_path = dir.path().join("generated.e2e.config.json");

    let env: E2eEnv = format!(
        r#"
APEX_E2E_LISTEN={listen}
APEX_E2E_TEAM_ID=body-fallback-team
APEX_E2E_TEAM_KEY=sk-body-fallback-team
APEX_E2E_ROUTER_NAME=body-fallback-router
APEX_E2E_TEST_MODEL=apex-test-chat

APEX_UPSTREAM_1_ENABLED=true
APEX_UPSTREAM_1_NAME=bad_primary
APEX_UPSTREAM_1_TYPE=openai
APEX_UPSTREAM_1_BASE_URL={}
APEX_UPSTREAM_1_MODEL=bad-model

APEX_UPSTREAM_2_ENABLED=true
APEX_UPSTREAM_2_NAME=good_fallback
APEX_UPSTREAM_2_TYPE=openai
APEX_UPSTREAM_2_BASE_URL={}
APEX_UPSTREAM_2_MODEL=good-model
"#,
        bad_upstream.base_url(),
        good_upstream.base_url(),
    )
    .parse()
    .unwrap();

    let mut config = harness::config_builder::build_config(&env, &config_path);
    std::sync::Arc::make_mut(&mut config.routers)[0].fallback_channels =
        vec!["good_fallback".to_string()];
    save_config(&config_path, &config).unwrap();

    let mut gateway = GatewayProcess::spawn(&config_path, &listen).unwrap();
    gateway.wait_until_ready(Duration::from_secs(10)).unwrap();

    let chat = Client::new()
        .post(format!("{}/v1/chat/completions", gateway.base_url()))
        .header("Authorization", "Bearer sk-body-fallback-team")
        .header("Content-Type", "application/json")
        .json(&json!({
            "model": "apex-test-chat",
            "messages": [{"role": "user", "content": "hello"}]
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(chat.status(), 200, "gateway logs:\n{}", gateway.read_logs());
    let chat_body: serde_json::Value = chat.json().await.unwrap();
    assert_eq!(
        chat_body["choices"][0]["message"]["content"],
        "response from mock-good-body-fallback"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_blackbox_hot_reload_switches_channel() {
    let first_upstream = MockProvider::spawn("mock-before").await.unwrap();
    let second_upstream = MockProvider::spawn("mock-after").await.unwrap();
    let listen = pick_listen_addr().unwrap();
    let dir = tempdir().unwrap();
    let config_path = dir.path().join("generated.e2e.config.json");

    let env: E2eEnv = format!(
        r#"
APEX_E2E_LISTEN={listen}
APEX_E2E_TEAM_ID=reload-team
APEX_E2E_TEAM_KEY=sk-reload-team
APEX_E2E_ROUTER_NAME=reload-router
APEX_E2E_TEST_MODEL=apex-test-chat

APEX_UPSTREAM_1_ENABLED=true
APEX_UPSTREAM_1_NAME=reload_primary
APEX_UPSTREAM_1_TYPE=openai
APEX_UPSTREAM_1_BASE_URL={}
APEX_UPSTREAM_1_MODEL=reload-primary-model
"#,
        first_upstream.base_url(),
    )
    .parse()
    .unwrap();

    let mut config = harness::config_builder::build_config(&env, &config_path);
    config.hot_reload.watch = true;
    save_config(&config_path, &config).unwrap();

    let mut gateway = GatewayProcess::spawn(&config_path, &listen).unwrap();
    gateway.wait_until_ready(Duration::from_secs(10)).unwrap();

    let client = Client::new();
    let first_response = client
        .post(format!("{}/v1/chat/completions", gateway.base_url()))
        .header("Authorization", "Bearer sk-reload-team")
        .header("Content-Type", "application/json")
        .json(&json!({
            "model": "apex-test-chat",
            "messages": [{"role": "user", "content": "hello"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        first_response.status(),
        200,
        "gateway logs:\n{}",
        gateway.read_logs()
    );
    let first_body: serde_json::Value = first_response.json().await.unwrap();
    assert_eq!(
        first_body["choices"][0]["message"]["content"],
        "response from mock-before"
    );

    std::sync::Arc::make_mut(&mut config.channels).push(Channel {
        name: "reload_secondary".to_string(),
        provider_type: ProviderType::Openai,
        base_url: second_upstream.base_url(),
        api_key: String::new(),
        anthropic_base_url: None,
        responses_base_url: None,
        headers: None,
        model_map: Some(std::collections::HashMap::from([(
            "apex-test-chat".to_string(),
            "reload-secondary-model".to_string(),
        )])),
        models: None,
        timeouts: None,
        pricing: None,
    });
    std::sync::Arc::make_mut(&mut config.routers)[0].rules[0].channels = vec![TargetChannel {
        name: "reload_secondary".to_string(),
        weight: 1,
    }];
    save_config(&config_path, &config).unwrap();

    let mut reloaded_body = None;
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let response = client
            .post(format!("{}/v1/chat/completions", gateway.base_url()))
            .header("Authorization", "Bearer sk-reload-team")
            .header("Content-Type", "application/json")
            .json(&json!({
                "model": "apex-test-chat",
                "messages": [{"role": "user", "content": "hello again"}]
            }))
            .send()
            .await
            .unwrap();

        if response.status() != 200 {
            continue;
        }

        let body: serde_json::Value = response.json().await.unwrap();
        if body["choices"][0]["message"]["content"] == "response from mock-after" {
            reloaded_body = Some(body);
            break;
        }
    }

    let reloaded_body = reloaded_body.unwrap_or_else(|| {
        panic!(
            "hot reload did not switch channel in time. gateway logs:\n{}",
            gateway.read_logs()
        )
    });
    assert_eq!(
        reloaded_body["choices"][0]["message"]["content"],
        "response from mock-after"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_blackbox_gemini_native_pass_through_routes_work() {
    let upstream = MockProvider::spawn("mock-gemini-native").await.unwrap();
    let listen = pick_listen_addr().unwrap();
    let dir = tempdir().unwrap();
    let config_path = dir.path().join("generated.gemini-native.e2e.config.json");

    let env: E2eEnv = format!(
        r#"
APEX_E2E_LISTEN={listen}
APEX_E2E_TEAM_ID=gemini-native-team
APEX_E2E_TEAM_KEY=sk-gemini-native-team
APEX_E2E_ADMIN_KEY=sk-gemini-native-admin
APEX_E2E_ROUTER_NAME=gemini-native-router
APEX_E2E_TEST_MODEL=gemini-test

APEX_UPSTREAM_1_ENABLED=true
APEX_UPSTREAM_1_NAME=mock_gemini_native
APEX_UPSTREAM_1_TYPE=gemini
APEX_UPSTREAM_1_BASE_URL={}/v1beta/openai
APEX_UPSTREAM_1_API_KEY=sk-gemini-native-upstream
APEX_UPSTREAM_1_MODEL=gemini-test
"#,
        upstream.base_url()
    )
    .parse()
    .unwrap();

    let mut config = harness::config_builder::build_config(&env, &config_path);
    std::sync::Arc::make_mut(&mut config.teams)[0]
        .policy
        .allowed_models = Some(vec!["gemini-*".to_string(), "gemini-native".to_string()]);
    save_config(&config_path, &config).unwrap();

    let mut gateway = GatewayProcess::spawn(&config_path, &listen).unwrap();
    gateway.wait_until_ready(Duration::from_secs(10)).unwrap();

    let client = Client::new();
    let generation = client
        .post(format!(
            "{}/gemini/v1beta/models/gemini-test:generateContent",
            gateway.base_url()
        ))
        .header("Authorization", "Bearer sk-gemini-native-team")
        .header("Content-Type", "application/json")
        .header("x-goog-fieldmask", "candidates,usageMetadata")
        .json(&json!({
            "contents": [{"role": "user", "parts": [{"text": "hello"}]}],
            "tools": [
                {"google_search": {}},
                {"url_context": {}},
                {"code_execution": {}},
                {"googleMaps": {}}
            ],
            "toolConfig": {"functionCallingConfig": {"mode": "AUTO"}}
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        generation.status(),
        200,
        "gateway logs:\n{}",
        gateway.read_logs()
    );
    let generation_body: serde_json::Value = generation.json().await.unwrap();
    assert_eq!(
        generation_body["auth"]["xGoogApiKey"],
        "sk-gemini-native-upstream"
    );
    assert_eq!(
        generation_body["auth"]["authorization"],
        serde_json::Value::Null
    );
    assert_eq!(generation_body["auth"]["xApiKey"], serde_json::Value::Null);
    assert_eq!(
        generation_body["auth"]["customGoogHeader"],
        "candidates,usageMetadata"
    );
    assert_eq!(
        generation_body["request"]["tools"][0]["google_search"],
        json!({})
    );
    assert_eq!(
        generation_body["candidates"][0]["groundingMetadata"]["searchEntryPoint"]["renderedContent"],
        "mock-rendered"
    );
    assert_eq!(generation_body["usageMetadata"]["promptTokenCount"], 11);

    let interaction = client
        .post(format!("{}/gemini/v1beta/interactions", gateway.base_url()))
        .header("Authorization", "Bearer sk-gemini-native-team")
        .header("Content-Type", "application/json")
        .json(&json!({
            "input": "Research Apex gateway Gemini native pass-through.",
            "agent": "deep-research-pro-preview-12-2025",
            "background": true,
            "tools": [{"type": "file_search", "file_search_store_names": ["fileSearchStores/store-1"]}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        interaction.status(),
        200,
        "gateway logs:\n{}",
        gateway.read_logs()
    );
    let interaction_body: serde_json::Value = interaction.json().await.unwrap();
    assert_eq!(
        interaction_body["auth"]["xGoogApiKey"],
        "sk-gemini-native-upstream"
    );
    assert_eq!(
        interaction_body["auth"]["authorization"],
        serde_json::Value::Null
    );
    assert_eq!(
        interaction_body["request"]["agent"],
        "deep-research-pro-preview-12-2025"
    );
    assert_eq!(
        interaction_body["request"]["tools"][0]["type"],
        "file_search"
    );

    let interaction_id = interaction_body["id"]
        .as_str()
        .unwrap()
        .trim_start_matches("interactions/");
    let interaction_get = client
        .get(format!(
            "{}/gemini/v1beta/interactions/{}",
            gateway.base_url(),
            interaction_id
        ))
        .header("Authorization", "Bearer sk-gemini-native-team")
        .send()
        .await
        .unwrap();
    assert_eq!(
        interaction_get.status(),
        200,
        "gateway logs:\n{}",
        gateway.read_logs()
    );
    let interaction_get_body: serde_json::Value = interaction_get.json().await.unwrap();
    assert_eq!(interaction_get_body["status"], "completed");

    let upload = client
        .post(format!(
            "{}/gemini/upload/v1beta/fileSearchStores/store-1:uploadToFileSearchStore?uploadType=media",
            gateway.base_url()
        ))
        .header("Authorization", "Bearer sk-gemini-native-team")
        .header("Content-Type", "application/octet-stream")
        .header("x-goog-upload-protocol", "raw")
        .body("file-search-body")
        .send()
        .await
        .unwrap();
    assert_eq!(
        upload.status(),
        200,
        "gateway logs:\n{}",
        gateway.read_logs()
    );
    let upload_body: serde_json::Value = upload.json().await.unwrap();
    assert_eq!(
        upload_body["auth"]["xGoogApiKey"],
        "sk-gemini-native-upstream"
    );
    assert_eq!(upload_body["uploadProtocol"], "raw");
    assert_eq!(upload_body["body"], "file-search-body");

    let rejected = client
        .post(format!(
            "{}/gemini/v1beta/cachedContents",
            gateway.base_url()
        ))
        .header("Authorization", "Bearer sk-gemini-native-team")
        .header("Content-Type", "application/json")
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(rejected.status(), 404);
    let rejected_body: serde_json::Value = rejected.json().await.unwrap();
    assert_eq!(rejected_body["error"]["status"], "NOT_FOUND");
}
