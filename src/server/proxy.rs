//! Protocol entry points. Each one resolves the route kind and hands off to
//! the shared request pipeline; `/v1/models` is the exception, answering
//! deterministically from config rather than proxying upstream.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, Response, StatusCode};
use serde_json::json;

use std::collections::{BTreeSet, HashMap, HashSet};

use glob::{MatchOptions, Pattern};

use crate::config::{Channel, Config, Router, RouterRule, TargetChannel, Team};
use crate::middleware::auth::TeamContext;
use crate::middleware::compliance::OriginalModelName;
use crate::providers::RouteKind;

use super::AppState;
use super::errors::{error_response, gemini_native_error_response};
use super::gemini_route::validate_gemini_native_route;
use super::pipeline::{
    process_gemini_native_direct_pass, process_openai_responses_item, process_request,
};

pub(super) async fn handle_openai(
    State(state): State<Arc<AppState>>,
    req: Request<Body>,
) -> Response<Body> {
    process_request(state, req, RouteKind::Openai, None, None).await
}

pub(super) async fn handle_openai_responses(
    State(state): State<Arc<AppState>>,
    req: Request<Body>,
) -> Response<Body> {
    process_request(state, req, RouteKind::OpenaiResponses, None, None).await
}

pub(super) async fn handle_openai_responses_item(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(response_id): axum::extract::Path<String>,
    req: Request<Body>,
) -> Response<Body> {
    process_openai_responses_item(state, req, response_id).await
}

pub(super) async fn handle_anthropic(
    State(state): State<Arc<AppState>>,
    req: Request<Body>,
) -> Response<Body> {
    process_request(state, req, RouteKind::Anthropic, None, None).await
}

pub(super) async fn handle_gemini_native(
    State(state): State<Arc<AppState>>,
    req: Request<Body>,
) -> Response<Body> {
    // Validate against the raw URI path (`req.uri().path()`) rather than a
    // percent-decoded `Path<String>` extractor so `compliance_middleware` and
    // `pipeline.rs` inspect and forward the exact same path representation (no
    // percent-encoding parser differential bypass).
    let raw_subpath = req
        .uri()
        .path()
        .strip_prefix("/gemini/")
        .unwrap_or_default();
    let route = match validate_gemini_native_route(req.method(), raw_subpath) {
        Some(route) => route,
        None => {
            return gemini_native_error_response(
                StatusCode::NOT_FOUND,
                "Gemini native endpoint is not allowlisted",
                "NOT_FOUND",
            );
        }
    };

    let (mut parts, body) = req.into_parts();
    let routing_model = route.routing_model;
    parts
        .extensions
        .insert(OriginalModelName(routing_model.clone()));
    let req = Request::from_parts(parts, body);
    if route.direct_pass {
        return process_gemini_native_direct_pass(state, req, routing_model).await;
    }
    process_request(state, req, RouteKind::GeminiNative, None, None).await
}

/// `GET /v1/models` (and `/models`). Returns the deterministic list of concrete
/// model ids authorized for the calling *team* across its allowed routers and
/// channels, in OpenAI's list-models format. Admin / global keys are
/// intentionally rejected here — this endpoint exists to bootstrap end-user
/// clients, not to power admin tooling.
pub(super) async fn handle_models(
    State(state): State<Arc<AppState>>,
    req: Request<Body>,
) -> Response<Body> {
    let team_id = match req.extensions().get::<TeamContext>() {
        Some(ctx) => ctx.team_id.clone(),
        None => {
            return error_response(
                StatusCode::UNAUTHORIZED,
                "Team API Key required: /v1/models only resolves models for a specific team",
            );
        }
    };

    let config = state.config.read().unwrap().clone();
    let Some(team) = config.teams.iter().find(|t| t.id == team_id) else {
        return error_response(StatusCode::UNAUTHORIZED, "Team not found");
    };

    let entries = resolve_authorized_models(&config, team);

    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "object": "list",
                "data": entries,
            })
            .to_string(),
        ))
        .unwrap()
}

/// `GET /v1/models/*model_id` (and `/models/*model_id`). Returns the single
/// model object if authorized for the calling team, or 404 otherwise.
pub(super) async fn handle_model_get(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(model_id): axum::extract::Path<String>,
    req: Request<Body>,
) -> Response<Body> {
    let team_id = match req.extensions().get::<TeamContext>() {
        Some(ctx) => ctx.team_id.clone(),
        None => {
            return error_response(
                StatusCode::UNAUTHORIZED,
                "Team API Key required: /v1/models only resolves models for a specific team",
            );
        }
    };

    let config = state.config.read().unwrap().clone();
    let Some(team) = config.teams.iter().find(|t| t.id == team_id) else {
        return error_response(StatusCode::UNAUTHORIZED, "Team not found");
    };

    let entries = resolve_authorized_models(&config, team);
    let found = entries
        .iter()
        .find(|entry| entry["id"].as_str() == Some(model_id.as_str()))
        .or_else(|| {
            entries.iter().find(|entry| {
                entry["id"]
                    .as_str()
                    .is_some_and(|id| id.eq_ignore_ascii_case(&model_id))
            })
        });

    match found {
        Some(entry) => Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "application/json")
            .body(Body::from(entry.to_string()))
            .unwrap(),
        None => error_response(StatusCode::NOT_FOUND, "Model not found"),
    }
}

/// Precomputed model lookup index for one channel, built once per
/// `resolve_authorized_models` call to avoid O(M²·C) allocations.
struct ChannelModelIndex {
    /// True only when `channel.models` contains at least one concrete non-glob
    /// entry. `model_map` alone does not disable legacy passthrough semantics.
    has_explicit_models: bool,
    /// Trimmed, non-empty, non-glob exposed model IDs (`models` plus `model_map` keys).
    exposed: Vec<String>,
    /// Lowercased lookup set matching `exposed`.
    exposed_lower: HashSet<String>,
}

impl ChannelModelIndex {
    fn build(ch: &Channel) -> Self {
        let mut seen = HashSet::new();
        let mut exposed = Vec::new();
        let mut exposed_lower = HashSet::new();
        let mut has_explicit_models = false;

        if let Some(models) = &ch.models {
            for m in models {
                let trimmed = m.trim();
                if !trimmed.is_empty() && !is_glob_pattern(trimmed) {
                    has_explicit_models = true;
                    if seen.insert(trimmed.to_string()) {
                        exposed_lower.insert(trimmed.to_ascii_lowercase());
                        exposed.push(trimmed.to_string());
                    }
                }
            }
        }
        if let Some(map) = &ch.model_map {
            let mut keys: Vec<&str> = map.keys().map(String::as_str).collect();
            keys.sort_unstable();
            for k in keys {
                let trimmed = k.trim();
                if !trimmed.is_empty()
                    && !is_glob_pattern(trimmed)
                    && seen.insert(trimmed.to_string())
                {
                    exposed_lower.insert(trimmed.to_ascii_lowercase());
                    exposed.push(trimmed.to_string());
                }
            }
        }

        Self {
            has_explicit_models,
            exposed,
            exposed_lower,
        }
    }

    fn supports(&self, model_lower: &str) -> bool {
        if !self.has_explicit_models {
            // Legacy channel without declared `models` accepts passthrough models.
            return true;
        }
        self.exposed_lower.contains(model_lower)
    }
}

/// Pure, deterministic computation of all concrete model ids authorized for
/// `team`, derived exclusively from config (router rules + channel `models` /
/// `model_map` keys + team policy). Never reads mutable usage history or
/// random load-balancer state.
fn resolve_authorized_models(config: &Config, team: &Team) -> Vec<serde_json::Value> {
    let channel_by_name: HashMap<&str, (&Channel, ChannelModelIndex)> = config
        .channels
        .iter()
        .map(|ch| (ch.name.as_str(), (ch, ChannelModelIndex::build(ch))))
        .collect();

    let mut candidates: BTreeSet<String> = BTreeSet::new();
    for router_name in &team.policy.allowed_routers {
        let Some(router) = config.routers.iter().find(|r| &r.name == router_name) else {
            continue;
        };
        if !router.rules.is_empty() {
            for rule in &router.rules {
                let active = active_rule_channels(&rule.channels, &rule.strategy);
                let mut has_legacy_channel = false;
                for target in active {
                    let Some((_, index)) = channel_by_name.get(target.name.as_str()) else {
                        continue;
                    };
                    for m in &index.exposed {
                        if rule_matches_model(rule, m) {
                            candidates.insert(m.clone());
                        }
                    }
                    if !index.has_explicit_models {
                        has_legacy_channel = true;
                    }
                }
                if has_legacy_channel {
                    for pattern in &rule.match_spec.models {
                        let trimmed = pattern.trim();
                        if !trimmed.is_empty() && !is_glob_pattern(trimmed) {
                            candidates.insert(trimmed.to_string());
                        }
                    }
                }
            }
        } else if !router.channels.is_empty() {
            for target in active_rule_channels(&router.channels, &router.strategy) {
                let Some((_, index)) = channel_by_name.get(target.name.as_str()) else {
                    continue;
                };
                for m in &index.exposed {
                    candidates.insert(m.clone());
                }
            }
        }
    }

    let mut entries: Vec<serde_json::Value> = Vec::with_capacity(candidates.len());
    for model in candidates {
        if !team.policy.is_model_allowed(&model) {
            continue;
        }

        let mut matched: Option<(&Router, Vec<&TargetChannel>, &str)> = None;
        for router_name in &team.policy.allowed_routers {
            let Some(router) = config.routers.iter().find(|r| &r.name == router_name) else {
                continue;
            };
            if let Some((targets, strategy)) = first_matching_rule(router, &model) {
                matched = Some((router, targets, strategy));
                break;
            }
        }
        let Some((router, targets, strategy)) = matched else {
            continue;
        };

        let model_lower = model.to_ascii_lowercase();
        let mut seen_channels: HashSet<&str> = HashSet::new();
        let mut supporting: Vec<(&TargetChannel, &Channel)> = Vec::new();
        for target in targets {
            let Some((ch, index)) = channel_by_name.get(target.name.as_str()) else {
                continue;
            };
            if index.supports(&model_lower) && seen_channels.insert(ch.name.as_str()) {
                supporting.push((target, *ch));
            }
        }
        if supporting.is_empty() {
            continue;
        }

        let primary = if matches!(strategy, "priority" | "random") {
            supporting[0].1
        } else {
            // Mirrors `order_channels`: `round_robin` (and unknown strategies)
            // pick by weight; deterministically select the first max-weight channel.
            let mut best = supporting[0];
            for item in supporting.iter().skip(1) {
                if item.0.weight > best.0.weight {
                    best = *item;
                }
            }
            best.1
        };

        let owned_by = format!("{:?}", primary.provider_type).to_lowercase();
        let channel_names: Vec<&str> = supporting.iter().map(|(_, c)| c.name.as_str()).collect();

        entries.push(json!({
            "id": model,
            "object": "model",
            "created": 0,
            "owned_by": owned_by,
            "apex": {
                "router": router.name,
                "channel": primary.name,
                "channels": channel_names,
            }
        }));
    }

    entries
}

/// Mirrors `order_channels` in `router_selector.rs`:
/// - `priority` / `random` ignore weights and keep all channels in config order.
/// - `round_robin` (and fallback `_`) exclude 0-weight targets unless every
///   target in the rule has weight 0.
fn active_rule_channels<'a>(
    channels: &'a [TargetChannel],
    strategy: &str,
) -> Vec<&'a TargetChannel> {
    if matches!(strategy, "priority" | "random") {
        return channels.iter().collect();
    }
    let positive: Vec<&TargetChannel> = channels.iter().filter(|c| c.weight > 0).collect();
    if !positive.is_empty() {
        positive
    } else {
        channels.iter().collect()
    }
}

fn rule_matches_model(rule: &RouterRule, model: &str) -> bool {
    rule.match_spec.models.iter().any(|pattern_str| {
        pattern_str.eq_ignore_ascii_case(model)
            || Pattern::new(pattern_str).is_ok_and(|pattern| {
                pattern.matches_with(
                    model,
                    MatchOptions {
                        case_sensitive: false,
                        require_literal_separator: false,
                        require_literal_leading_dot: false,
                    },
                )
            })
    })
}

fn first_matching_rule<'a>(
    router: &'a Router,
    model: &str,
) -> Option<(Vec<&'a TargetChannel>, &'a str)> {
    if !router.rules.is_empty() {
        router
            .rules
            .iter()
            .find(|rule| rule_matches_model(rule, model))
            .map(|rule| {
                (
                    active_rule_channels(&rule.channels, &rule.strategy),
                    rule.strategy.as_str(),
                )
            })
    } else if !router.channels.is_empty() {
        Some((
            active_rule_channels(&router.channels, &router.strategy),
            router.strategy.as_str(),
        ))
    } else {
        None
    }
}

/// A pattern is "glob-like" if it contains any of the meta-characters glob
/// would interpret. Bare literal model ids (which is what OpenAI's list
/// endpoint must return) contain none of these.
fn is_glob_pattern(pattern: &str) -> bool {
    pattern.chars().any(|c| matches!(c, '*' | '?' | '[' | ']'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Channel, ProviderType};

    use crate::gemini_compat::GeminiAnthropicReplayCache;
    use crate::metrics::MetricsState;
    use crate::middleware::ratelimit::TeamRateLimiter;
    use crate::providers::ProviderRegistry;
    use crate::router_selector::RouterSelector;
    use crate::server::test_fixtures::*;
    use crate::usage::UsageLogger;
    use std::sync::{Mutex, RwLock};
    use tempfile::TempDir;

    #[tokio::test]
    async fn test_rate_limiter_blocks() {
        let config = create_test_config();
        let config_arc = Arc::new(RwLock::new(config));
        let audit_calls = Arc::new(Mutex::new(Vec::new()));

        let (_dir, database) = create_test_database();
        let state = Arc::new(AppState {
            config: config_arc,
            metrics: Arc::new(MetricsState::new().unwrap()),
            providers: Arc::new(ProviderRegistry::new()),
            access_audit: Arc::new(MockAccessAudit {
                calls: audit_calls.clone(),
            }),
            rate_limiter: Arc::new(MockRateLimiter { allow: false }),
            team_rate_limiter: Arc::new(TeamRateLimiter::new()),
            selector: Arc::new(RouterSelector::new()),
            gemini_replay: Arc::new(GeminiAnthropicReplayCache::new()),
            response_routes: Arc::new(crate::responses_state::ResponseRouteStore::new()),
            client: reqwest::Client::new(),
            usage_logger: Arc::new(UsageLogger::new(database.clone())),
            database,
            web_dir: "target/web".to_string(),
            admin_auth: Default::default(),
            compliance_processor: Default::default(),
        });

        let req = Request::builder()
            .method("POST")
            .uri("/v1/chat/completions")
            .header("Authorization", "Bearer test-vkey")
            .body(Body::from("{}"))
            .unwrap();

        let resp = handle_openai(State(state), req).await;

        assert_eq!(resp.status(), StatusCode::BAD_GATEWAY);
    }

    #[tokio::test]
    async fn test_access_audit_logged() {
        let config = create_test_config();
        let config_arc = Arc::new(RwLock::new(config));
        let audit_calls = Arc::new(Mutex::new(Vec::new()));

        let (_dir, database) = create_test_database();
        let state = Arc::new(AppState {
            config: config_arc,
            metrics: Arc::new(MetricsState::new().unwrap()),
            providers: Arc::new(ProviderRegistry::new()),
            access_audit: Arc::new(MockAccessAudit {
                calls: audit_calls.clone(),
            }),
            rate_limiter: Arc::new(MockRateLimiter { allow: true }),
            team_rate_limiter: Arc::new(TeamRateLimiter::new()),
            selector: Arc::new(RouterSelector::new()),
            gemini_replay: Arc::new(GeminiAnthropicReplayCache::new()),
            response_routes: Arc::new(crate::responses_state::ResponseRouteStore::new()),
            client: reqwest::Client::new(),
            usage_logger: Arc::new(UsageLogger::new(database.clone())),
            database,
            web_dir: "target/web".to_string(),
            admin_auth: Default::default(),
            compliance_processor: Default::default(),
        });

        let req = Request::builder()
            .method("POST")
            .uri("/v1/chat/completions")
            .header("Authorization", "Bearer test-vkey")
            .body(Body::from("{}"))
            .unwrap();

        let _ = handle_openai(State(state), req).await;

        let calls = audit_calls.lock().unwrap();
        assert!(!calls.is_empty());
        assert_eq!(calls[0].0, ProviderType::Openai);
        assert!(!calls[0].1); // Failed
    }

    #[tokio::test]
    async fn test_routing_logic() {
        let mut config = create_test_config();

        // Add another channel
        Arc::make_mut(&mut config.channels).push(Channel {
            name: "ch2".to_string(),
            provider_type: ProviderType::Anthropic, // Distinct provider
            base_url: "http://example.com".to_string(),
            api_key: "k2".to_string(),
            anthropic_base_url: None,
            responses_base_url: None,
            headers: None,
            model_map: None,
            models: None,
            timeouts: None,
            pricing: None,
        });

        // Update router to match "gpt-4" to "ch2"
        let router = &mut Arc::make_mut(&mut config.routers)[0];
        router.rules.insert(
            0,
            crate::config::RouterRule {
                session_affinity: false,
                match_spec: crate::config::MatchSpec {
                    models: vec!["gpt-4".to_string()],
                },
                channels: vec![crate::config::TargetChannel {
                    name: "ch2".to_string(),
                    weight: 1,
                }],
                strategy: "priority".to_string(),
            },
        );

        let audit_calls = Arc::new(Mutex::new(Vec::new()));
        let config_arc = Arc::new(RwLock::new(config));

        let (_dir, database) = create_test_database();
        let state = Arc::new(AppState {
            config: config_arc,
            metrics: Arc::new(MetricsState::new().unwrap()),
            providers: Arc::new(ProviderRegistry::new()),
            access_audit: Arc::new(MockAccessAudit {
                calls: audit_calls.clone(),
            }),
            rate_limiter: Arc::new(MockRateLimiter { allow: true }),
            team_rate_limiter: Arc::new(TeamRateLimiter::new()),
            selector: Arc::new(RouterSelector::new()),
            gemini_replay: Arc::new(GeminiAnthropicReplayCache::new()),
            response_routes: Arc::new(crate::responses_state::ResponseRouteStore::new()),
            client: reqwest::Client::new(),
            usage_logger: Arc::new(UsageLogger::new(database.clone())),
            database,
            web_dir: "target/web".to_string(),
            admin_auth: Default::default(),
            compliance_processor: Default::default(),
        });

        // Request with model "gpt-4" -> should go to ch2 (Anthropic)
        let req = Request::builder()
            .method("POST")
            .uri("/v1/chat/completions")
            .header("Authorization", "Bearer test-vkey")
            .body(Body::from(r#"{"model": "gpt-4"}"#))
            .unwrap();

        let _ = handle_openai(State(state.clone()), req).await;

        let calls = audit_calls.lock().unwrap();
        assert!(!calls.is_empty(), "should have made a call");
        // The last call should be Anthropic because that's ch2's provider type
        assert_eq!(calls.last().unwrap().0, ProviderType::Anthropic);
    }

    #[tokio::test]
    async fn test_team_flow() {
        let mut config = create_test_config();

        // Add a team
        Arc::make_mut(&mut config.teams).push(crate::config::Team {
            id: "test-team".to_string(),
            api_key: "sk-ap-test".to_string(),
            policy: crate::config::TeamPolicy {
                allowed_routers: vec!["test-router".to_string()],
                allowed_models: Some(vec!["gpt-4".to_string()]),
                limit_policy: None,
                rate_limit: None,
            },
            group: None,
            enabled: None,
        });

        let config_arc = Arc::new(RwLock::new(config));

        let (_dir, database) = create_test_database();
        let state = Arc::new(AppState {
            config: config_arc,
            metrics: Arc::new(MetricsState::new().unwrap()),
            providers: Arc::new(ProviderRegistry::new()),
            access_audit: Arc::new(MockAccessAudit {
                calls: Arc::new(Mutex::new(Vec::new())),
            }),
            rate_limiter: Arc::new(MockRateLimiter { allow: true }),
            team_rate_limiter: Arc::new(TeamRateLimiter::new()),
            selector: Arc::new(RouterSelector::new()),
            gemini_replay: Arc::new(GeminiAnthropicReplayCache::new()),
            response_routes: Arc::new(crate::responses_state::ResponseRouteStore::new()),
            client: reqwest::Client::new(),
            usage_logger: Arc::new(UsageLogger::new(database.clone())),
            database,
            web_dir: "target/web".to_string(),
            admin_auth: Default::default(),
            compliance_processor: Default::default(),
        });

        // 1. Valid Request (Correct Key, Allowed Model)
        // Note: In unit test we manually inject TeamContext because middleware is bypassed
        let req = Request::builder()
            .method("POST")
            .uri("/v1/chat/completions")
            .header("Authorization", "Bearer sk-ap-test")
            .extension(TeamContext {
                team_id: "test-team".to_string(),
            })
            .body(Body::from(r#"{"model": "gpt-4"}"#))
            .unwrap();

        let resp = handle_openai(State(state.clone()), req).await;
        // Should pass auth/policy checks and fail at upstream (BAD_GATEWAY) or "no channels"
        // Since "test-router" matches "*", it should find a channel.
        assert_eq!(resp.status(), StatusCode::BAD_GATEWAY);

        // 2. Invalid Model (Not in allowed_models)
        let req = Request::builder()
            .method("POST")
            .uri("/v1/chat/completions")
            .header("Authorization", "Bearer sk-ap-test")
            .extension(TeamContext {
                team_id: "test-team".to_string(),
            })
            .body(Body::from(r#"{"model": "gpt-3.5"}"#))
            .unwrap();

        let resp = handle_openai(State(state.clone()), req).await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    // ----- /v1/models -------------------------------------------------

    fn build_models_state(
        rules: Vec<crate::config::RouterRule>,
        allowed_models: Option<Vec<String>>,
    ) -> (Arc<AppState>, TempDir) {
        let mut config = create_test_config();

        Arc::make_mut(&mut config.routers).clear();
        Arc::make_mut(&mut config.routers).push(crate::config::Router {
            name: "test-router".to_string(),
            rules,
            channels: vec![],
            strategy: "round_robin".to_string(),
            metadata: None,
            fallback_channels: vec![],
        });

        Arc::make_mut(&mut config.teams).push(crate::config::Team {
            id: "test-team".to_string(),
            api_key: "sk-ap-test".to_string(),
            policy: crate::config::TeamPolicy {
                allowed_routers: vec!["test-router".to_string()],
                allowed_models,
                limit_policy: None,
                rate_limit: None,
            },
            group: None,
            enabled: None,
        });

        let (dir, database) = create_test_database();
        let state = Arc::new(AppState {
            config: Arc::new(RwLock::new(config)),
            metrics: Arc::new(MetricsState::new().unwrap()),
            providers: Arc::new(ProviderRegistry::new()),
            access_audit: Arc::new(MockAccessAudit {
                calls: Arc::new(Mutex::new(Vec::new())),
            }),
            rate_limiter: Arc::new(MockRateLimiter { allow: true }),
            team_rate_limiter: Arc::new(TeamRateLimiter::new()),
            selector: Arc::new(RouterSelector::new()),
            gemini_replay: Arc::new(GeminiAnthropicReplayCache::new()),
            response_routes: Arc::new(crate::responses_state::ResponseRouteStore::new()),
            client: reqwest::Client::new(),
            usage_logger: Arc::new(UsageLogger::new(database.clone())),
            database,
            web_dir: "target/web".to_string(),
            admin_auth: Default::default(),
            compliance_processor: Default::default(),
        });
        (state, dir)
    }

    async fn fetch_models(
        state: Arc<AppState>,
        team_ctx: Option<TeamContext>,
    ) -> (StatusCode, serde_json::Value) {
        let mut builder = Request::builder().method("GET").uri("/v1/models");
        if let Some(ctx) = team_ctx {
            builder = builder.extension(ctx);
        }
        let req = builder.body(Body::empty()).unwrap();
        let resp = handle_models(State(state), req).await;
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        let body: serde_json::Value =
            serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
        (status, body)
    }

    fn rule_matching(models: &[&str]) -> crate::config::RouterRule {
        crate::config::RouterRule {
            session_affinity: false,
            match_spec: crate::config::MatchSpec {
                models: models.iter().map(|s| s.to_string()).collect(),
            },
            channels: vec![crate::config::TargetChannel {
                name: "test-channel".to_string(),
                weight: 1,
            }],
            strategy: "round_robin".to_string(),
        }
    }

    fn ids_in(body: &serde_json::Value) -> Vec<String> {
        body["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].as_str().unwrap().to_string())
            .collect()
    }

    #[tokio::test]
    async fn handle_models_requires_team_context() {
        let (state, _dir) = build_models_state(vec![rule_matching(&["*"])], None);
        let (status, _) = fetch_models(state, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn handle_models_lists_literal_models_from_router_rules() {
        let (state, _dir) = build_models_state(
            vec![rule_matching(&["deepseek-v4-pro", "deepseek-v4-flash"])],
            None,
        );
        let (status, body) = fetch_models(
            state,
            Some(TeamContext {
                team_id: "test-team".to_string(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let ids = ids_in(&body);
        assert!(ids.contains(&"deepseek-v4-pro".to_string()));
        assert!(ids.contains(&"deepseek-v4-flash".to_string()));
    }

    #[tokio::test]
    async fn handle_models_skips_pure_glob_patterns() {
        let (state, _dir) = build_models_state(
            vec![rule_matching(&["*", "deepseek-*", "claude-3-haiku"])],
            None,
        );
        let (_, body) = fetch_models(
            state,
            Some(TeamContext {
                team_id: "test-team".to_string(),
            }),
        )
        .await;
        let ids = ids_in(&body);
        assert!(ids.contains(&"claude-3-haiku".to_string()));
        // glob patterns must never leak into the OpenAI list payload
        assert!(!ids.iter().any(|id| id.contains('*')));
        assert!(!ids.iter().any(|id| id.contains('?')));
    }

    #[tokio::test]
    async fn handle_models_ignores_usage_history_for_stability() {
        let (state, _dir) = build_models_state(vec![rule_matching(&["*"])], None);
        {
            let mut cfg = state.config.write().unwrap();
            Arc::make_mut(&mut cfg.channels)[0].models = Some(vec!["gpt-4o".to_string()]);
        }
        state.database.log_usage(
            Some("req-1"),
            "test-team",
            "test-router",
            Some("*"),
            "test-channel",
            "stale-history-model",
            10,
            5,
            Some(120.0),
            false,
            "success",
            Some(200),
            None,
            None,
            None,
            None,
            None,
            0,
            0,
            None,
            None,
        );

        let (status, body) = fetch_models(
            state,
            Some(TeamContext {
                team_id: "test-team".to_string(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let ids = ids_in(&body);
        assert_eq!(ids, vec!["gpt-4o".to_string()]);
    }

    #[tokio::test]
    async fn handle_models_returns_union_of_authorized_channels_deterministically() {
        let (state, _dir) = build_models_state(vec![], None);
        {
            let mut cfg = state.config.write().unwrap();
            let channels = Arc::make_mut(&mut cfg.channels);
            channels[0].models = Some(vec!["gpt-4o".to_string(), "shared-model".to_string()]);
            channels.push(Channel {
                name: "ch-b".to_string(),
                provider_type: ProviderType::Anthropic,
                base_url: "https://api.anthropic.com".to_string(),
                api_key: "k-b".to_string(),
                anthropic_base_url: None,
                responses_base_url: None,
                headers: None,
                model_map: None,
                models: Some(vec![
                    "claude-sonnet-4".to_string(),
                    "shared-model".to_string(),
                ]),
                timeouts: None,
                pricing: None,
            });
            Arc::make_mut(&mut cfg.routers)[0].rules = vec![crate::config::RouterRule {
                session_affinity: false,
                match_spec: crate::config::MatchSpec {
                    models: vec!["*".to_string()],
                },
                channels: vec![
                    crate::config::TargetChannel {
                        name: "test-channel".to_string(),
                        weight: 1,
                    },
                    crate::config::TargetChannel {
                        name: "ch-b".to_string(),
                        weight: 5,
                    },
                ],
                strategy: "round_robin".to_string(),
            }];
        }

        let ctx = TeamContext {
            team_id: "test-team".to_string(),
        };
        let (status, first) = fetch_models(state.clone(), Some(ctx.clone())).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            ids_in(&first),
            vec!["claude-sonnet-4", "gpt-4o", "shared-model"]
        );
        let shared = first["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == "shared-model")
            .unwrap();
        // Higher weight channel wins deterministically under round_robin.
        assert_eq!(shared["apex"]["channel"], "ch-b");
        assert_eq!(shared["owned_by"], "anthropic");
        assert_eq!(shared["apex"]["channels"], json!(["test-channel", "ch-b"]));

        for _ in 0..20 {
            let (s, body) = fetch_models(state.clone(), Some(ctx.clone())).await;
            assert_eq!(s, StatusCode::OK);
            assert_eq!(body, first);
        }
    }

    #[tokio::test]
    async fn handle_models_includes_model_map_aliases_without_leaking_unexposed_upstream_ids() {
        let (state, _dir) = build_models_state(vec![rule_matching(&["*"])], None);
        {
            let mut cfg = state.config.write().unwrap();
            let ch = &mut Arc::make_mut(&mut cfg.channels)[0];
            ch.models = Some(vec!["claude-sonnet-4".to_string()]);
            ch.model_map = Some(std::collections::HashMap::from([(
                "claude-sonnet-4".to_string(),
                "MiniMax-M2".to_string(),
            )]));
        }

        let (status, body) = fetch_models(
            state,
            Some(TeamContext {
                team_id: "test-team".to_string(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(ids_in(&body), vec!["claude-sonnet-4".to_string()]);
    }

    #[tokio::test]
    async fn handle_models_excludes_zero_weight_channels_when_active_channels_exist() {
        let (state, _dir) = build_models_state(vec![], None);
        {
            let mut cfg = state.config.write().unwrap();
            let channels = Arc::make_mut(&mut cfg.channels);
            channels[0].models = Some(vec!["active-model".to_string()]);
            channels.push(Channel {
                name: "ch-zero".to_string(),
                provider_type: ProviderType::Openai,
                base_url: "https://example.com/v1".to_string(),
                api_key: "k".to_string(),
                anthropic_base_url: None,
                responses_base_url: None,
                headers: None,
                model_map: None,
                models: Some(vec!["disabled-model".to_string()]),
                timeouts: None,
                pricing: None,
            });
            Arc::make_mut(&mut cfg.routers)[0].rules = vec![crate::config::RouterRule {
                session_affinity: false,
                match_spec: crate::config::MatchSpec {
                    models: vec!["*".to_string()],
                },
                channels: vec![
                    crate::config::TargetChannel {
                        name: "test-channel".to_string(),
                        weight: 2,
                    },
                    crate::config::TargetChannel {
                        name: "ch-zero".to_string(),
                        weight: 0,
                    },
                ],
                strategy: "round_robin".to_string(),
            }];
        }

        let (status, body) = fetch_models(
            state,
            Some(TeamContext {
                team_id: "test-team".to_string(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(ids_in(&body), vec!["active-model".to_string()]);
    }

    #[tokio::test]
    async fn handle_models_excludes_models_unsupported_by_matched_rule_channel() {
        let (state, _dir) = build_models_state(vec![], None);
        {
            let mut cfg = state.config.write().unwrap();
            let channels = Arc::make_mut(&mut cfg.channels);
            channels[0].models = Some(vec!["claude-3".to_string(), "gpt-4o".to_string()]);
            channels.push(Channel {
                name: "ch-b".to_string(),
                provider_type: ProviderType::Deepseek,
                base_url: "https://api.deepseek.com/v1".to_string(),
                api_key: "k".to_string(),
                anthropic_base_url: None,
                responses_base_url: None,
                headers: None,
                model_map: None,
                models: Some(vec!["deepseek-chat".to_string()]),
                timeouts: None,
                pricing: None,
            });
            Arc::make_mut(&mut cfg.routers)[0].rules = vec![
                crate::config::RouterRule {
                    session_affinity: false,
                    match_spec: crate::config::MatchSpec {
                        models: vec!["claude-*".to_string()],
                    },
                    channels: vec![crate::config::TargetChannel {
                        name: "test-channel".to_string(),
                        weight: 1,
                    }],
                    strategy: "priority".to_string(),
                },
                crate::config::RouterRule {
                    session_affinity: false,
                    match_spec: crate::config::MatchSpec {
                        models: vec!["*".to_string()],
                    },
                    channels: vec![crate::config::TargetChannel {
                        name: "ch-b".to_string(),
                        weight: 1,
                    }],
                    strategy: "priority".to_string(),
                },
            ];
        }

        let (status, body) = fetch_models(
            state,
            Some(TeamContext {
                team_id: "test-team".to_string(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(ids_in(&body), vec!["claude-3", "deepseek-chat"]);
    }

    #[tokio::test]
    async fn handle_model_get_returns_single_authorized_model_and_404_otherwise() {
        let (state, _dir) = build_models_state(vec![rule_matching(&["*"])], None);
        {
            let mut cfg = state.config.write().unwrap();
            Arc::make_mut(&mut cfg.channels)[0].models = Some(vec!["openai/gpt-4o".to_string()]);
        }

        let req = Request::builder()
            .method("GET")
            .uri("/v1/models/openai/gpt-4o")
            .extension(TeamContext {
                team_id: "test-team".to_string(),
            })
            .body(Body::empty())
            .unwrap();
        let resp = handle_model_get(
            State(state.clone()),
            axum::extract::Path("openai/gpt-4o".to_string()),
            req,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 16 * 1024)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["id"], "openai/gpt-4o");
        assert_eq!(body["apex"]["channels"], json!(["test-channel"]));

        let missing_req = Request::builder()
            .method("GET")
            .uri("/v1/models/does-not-exist")
            .extension(TeamContext {
                team_id: "test-team".to_string(),
            })
            .body(Body::empty())
            .unwrap();
        let resp = handle_model_get(
            State(state),
            axum::extract::Path("does-not-exist".to_string()),
            missing_req,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn handle_models_legacy_channel_with_model_map_preserves_literal_rules() {
        let (state, _dir) =
            build_models_state(vec![rule_matching(&["claude-sonnet-4", "gpt-4o"])], None);
        {
            let mut cfg = state.config.write().unwrap();
            let ch = &mut Arc::make_mut(&mut cfg.channels)[0];
            ch.models = None;
            ch.model_map = Some(std::collections::HashMap::from([(
                "claude-sonnet-4".to_string(),
                "MiniMax-M2".to_string(),
            )]));
        }

        let (status, body) = fetch_models(
            state,
            Some(TeamContext {
                team_id: "test-team".to_string(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(ids_in(&body), vec!["claude-sonnet-4", "gpt-4o"]);
    }

    #[tokio::test]
    async fn handle_models_priority_and_random_keep_zero_weight_channels() {
        for strategy in ["priority", "random"] {
            let (state, _dir) = build_models_state(vec![], None);
            {
                let mut cfg = state.config.write().unwrap();
                let channels = Arc::make_mut(&mut cfg.channels);
                channels[0].models = Some(vec!["zero-weight-model".to_string()]);
                channels.push(Channel {
                    name: "ch-pos".to_string(),
                    provider_type: ProviderType::Openai,
                    base_url: "https://example.com/v1".to_string(),
                    api_key: "k".to_string(),
                    anthropic_base_url: None,
                    responses_base_url: None,
                    headers: None,
                    model_map: None,
                    models: Some(vec!["pos-weight-model".to_string()]),
                    timeouts: None,
                    pricing: None,
                });
                Arc::make_mut(&mut cfg.routers)[0].rules = vec![crate::config::RouterRule {
                    session_affinity: false,
                    match_spec: crate::config::MatchSpec {
                        models: vec!["*".to_string()],
                    },
                    channels: vec![
                        crate::config::TargetChannel {
                            name: "test-channel".to_string(),
                            weight: 0,
                        },
                        crate::config::TargetChannel {
                            name: "ch-pos".to_string(),
                            weight: 3,
                        },
                    ],
                    strategy: strategy.to_string(),
                }];
            }

            let (status, body) = fetch_models(
                state,
                Some(TeamContext {
                    team_id: "test-team".to_string(),
                }),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "strategy={strategy}");
            assert_eq!(
                ids_in(&body),
                vec!["pos-weight-model", "zero-weight-model"],
                "strategy={strategy}"
            );
        }
    }

    #[tokio::test]
    async fn handle_models_respects_team_allowed_models() {
        let (state, _dir) = build_models_state(
            vec![rule_matching(&["gpt-4", "gpt-4o", "claude-3-haiku"])],
            Some(vec!["gpt-4*".to_string()]),
        );

        let (_, body) = fetch_models(
            state,
            Some(TeamContext {
                team_id: "test-team".to_string(),
            }),
        )
        .await;
        let ids = ids_in(&body);
        assert!(ids.contains(&"gpt-4".to_string()));
        assert!(ids.contains(&"gpt-4o".to_string()));
        // claude-3-haiku exists in the router rule but is filtered out by
        // the team's allowed_models glob.
        assert!(!ids.contains(&"claude-3-haiku".to_string()));
    }

    #[tokio::test]
    async fn handle_models_marks_owned_by_with_provider_type() {
        let (state, _dir) = build_models_state(vec![rule_matching(&["gpt-4"])], None);
        let (_, body) = fetch_models(
            state,
            Some(TeamContext {
                team_id: "test-team".to_string(),
            }),
        )
        .await;
        let entry = body["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == "gpt-4")
            .unwrap();
        assert_eq!(entry["owned_by"], "openai"); // test-channel's provider_type
        assert_eq!(entry["apex"]["router"], "test-router");
        assert_eq!(entry["apex"]["channel"], "test-channel");
    }

    #[tokio::test]
    async fn handle_models_includes_channel_configured_models() {
        let (state, _dir) = build_models_state(
            vec![rule_matching(&["*"])],
            Some(vec!["gpt-*".to_string(), "o3-*".to_string()]),
        );
        {
            let mut cfg = state.config.write().unwrap();
            let channels = Arc::make_mut(&mut cfg.channels);
            channels[0].models = Some(vec![
                " gpt-4o ".to_string(),
                "o3-mini".to_string(),
                "claude-3-haiku".to_string(),
                "gpt-*".to_string(),
            ]);
        }

        let (status, body) = fetch_models(
            state,
            Some(TeamContext {
                team_id: "test-team".to_string(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let ids = ids_in(&body);
        assert!(ids.contains(&"gpt-4o".to_string()));
        assert!(ids.contains(&"o3-mini".to_string()));
        // Filtered by team policy and glob check:
        assert!(!ids.contains(&"claude-3-haiku".to_string()));
        assert!(!ids.contains(&"gpt-*".to_string()));
    }
}
