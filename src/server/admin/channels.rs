//! Admin CRUD for channels (upstream provider connections).

use std::sync::Arc;

use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, Response, StatusCode};
use serde_json::json;

use crate::config::Config;

use super::super::AppState;
use super::super::auth::enforce_global_auth;
use super::super::config_store::commit_config;
use super::super::errors::error_response;

pub(crate) async fn handle_admin_channels(
    State(state): State<Arc<AppState>>,
    req: Request<Body>,
) -> Response<Body> {
    let (parts, _body) = req.into_parts();
    let headers = &parts.headers;

    let config = state.config.read().unwrap().clone();
    if let Err(resp) = enforce_global_auth(&state, headers) {
        return resp;
    }

    let data = config
        .channels
        .iter()
        .map(|channel| {
            // NOTE: api_key is intentionally NOT included in the list
            // response. Fetch it explicitly via GET /admin/channels/api_keys.
            json!({
                "name": channel.name,
                "provider_type": channel.provider_type,
                "base_url": channel.base_url,
                "anthropic_base_url": channel.anthropic_base_url,
                "responses_base_url": channel.responses_base_url,
                "model_map": channel.model_map,
                "models": channel.models,
                "pricing": channel.pricing
            })
        })
        .collect::<Vec<_>>();

    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "object": "list",
                "data": data
            })
            .to_string(),
        ))
        .unwrap()
}

// -------- Channels CRUD --------
//
// Channels write paths share the same shape as Teams: the in-memory `Config`
// is mutated under the write-lock, then `persist_config` writes the new JSON
// to disk so the change survives restart. Hot-reload picks it up too.
//
// Safety invariants:
//   * name uniqueness on create
//   * before delete, refuse if any router rule (or legacy fallback) still
//     references the channel — silent removal would break routing at runtime.

#[derive(serde::Deserialize)]
struct CreateChannelRequest {
    name: String,
    provider_type: crate::config::ProviderType,
    base_url: String,
    api_key: String,
    #[serde(default)]
    anthropic_base_url: Option<String>,
    #[serde(default)]
    responses_base_url: Option<String>,
    #[serde(default)]
    headers: Option<std::collections::HashMap<String, String>>,
    #[serde(default)]
    model_map: Option<std::collections::HashMap<String, String>>,
    #[serde(default)]
    models: Option<Vec<String>>,
    /// Name of the pricing rule this channel bills under. Omit / `null` ⇒ untracked.
    #[serde(default)]
    pricing: Option<String>,
}

#[derive(serde::Deserialize, Default)]
struct UpdateChannelRequest {
    #[serde(default)]
    provider_type: Option<crate::config::ProviderType>,
    #[serde(default)]
    base_url: Option<String>,
    /// Bearer token / upstream secret. `None` leaves it unchanged.
    /// (No way to *clear* the key via PATCH — empty key would break the
    /// channel at runtime. Delete + recreate instead.)
    #[serde(default)]
    api_key: Option<String>,
    /// `Some(None)` clears the anthropic URL; `Some(Some(_))` sets it.
    #[serde(default, deserialize_with = "deserialize_optional_optional_string")]
    anthropic_base_url: Option<Option<String>>,
    /// `Some(None)` clears the Responses API URL; `Some(Some(_))` sets it.
    #[serde(default, deserialize_with = "deserialize_optional_optional_string")]
    responses_base_url: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_optional_optional_str_map")]
    headers: Option<Option<std::collections::HashMap<String, String>>>,
    #[serde(default, deserialize_with = "deserialize_optional_optional_str_map")]
    model_map: Option<Option<std::collections::HashMap<String, String>>>,
    /// When supplied, must contain at least one concrete model ID (`null` / `[]` are rejected).
    #[serde(default, deserialize_with = "deserialize_optional_optional_str_vec")]
    models: Option<Option<Vec<String>>>,
    /// `None` leaves the pricing rule unchanged; `Some("")` clears it (untracked);
    /// `Some(name)` sets it. The name must be an existing pricing rule.
    #[serde(default)]
    pricing: Option<String>,
}

fn deserialize_optional_optional_string<'de, D>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::Deserialize;
    let value: serde_json::Value = serde_json::Value::deserialize(deserializer)?;
    match value {
        serde_json::Value::Null => Ok(Some(None)),
        serde_json::Value::String(s) => Ok(Some(Some(s))),
        other => Err(serde::de::Error::custom(format!(
            "expected string or null, got {other:?}"
        ))),
    }
}

fn deserialize_optional_optional_str_map<'de, D>(
    deserializer: D,
) -> Result<Option<Option<std::collections::HashMap<String, String>>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::Deserialize;
    let value: serde_json::Value = serde_json::Value::deserialize(deserializer)?;
    match value {
        serde_json::Value::Null => Ok(Some(None)),
        other => {
            let parsed: std::collections::HashMap<String, String> =
                serde_json::from_value(other).map_err(serde::de::Error::custom)?;
            Ok(Some(Some(parsed)))
        }
    }
}

fn deserialize_optional_optional_str_vec<'de, D>(
    deserializer: D,
) -> Result<Option<Option<Vec<String>>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::Deserialize;
    let value: serde_json::Value = serde_json::Value::deserialize(deserializer)?;
    match value {
        serde_json::Value::Null => Ok(Some(None)),
        serde_json::Value::Array(items) => {
            let parsed = items
                .into_iter()
                .map(|item| match item {
                    serde_json::Value::String(s) => Ok(s),
                    other => Err(serde::de::Error::custom(format!(
                        "models entries must be strings, got {other:?}"
                    ))),
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Some(Some(parsed)))
        }
        other => Err(serde::de::Error::custom(format!(
            "models must be null or an array, got {other:?}"
        ))),
    }
}

fn is_glob_pattern(pattern: &str) -> bool {
    pattern.chars().any(|c| matches!(c, '*' | '?' | '[' | ']'))
}

/// Trim, drop blanks, deduplicate (preserving order), and enforce that at least
/// one concrete (non-glob) model ID is configured.
fn validate_channel_models(models: Option<Vec<String>>) -> Result<Vec<String>, Response<Body>> {
    let mut seen = std::collections::HashSet::new();
    let cleaned: Vec<String> = models
        .unwrap_or_default()
        .into_iter()
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty() && seen.insert(m.clone()))
        .collect();
    if cleaned.is_empty() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            "models must contain at least one concrete model id",
        ));
    }
    if let Some(bad) = cleaned.iter().find(|m| is_glob_pattern(m)) {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            &format!("model id '{bad}' must be a concrete model id, not a glob pattern"),
        ));
    }
    Ok(cleaned)
}

/// Trim keys/values, reject empty/glob keys and duplicate trimmed keys, and
/// drop no-op identity mappings.
fn normalize_model_map(
    map: Option<std::collections::HashMap<String, String>>,
) -> Result<Option<std::collections::HashMap<String, String>>, Response<Body>> {
    let Some(map) = map else {
        return Ok(None);
    };
    let mut cleaned = std::collections::HashMap::new();
    let mut seen_keys = std::collections::HashSet::new();
    for (k, v) in map {
        let from = k.trim().to_string();
        let to = v.trim().to_string();
        if from.is_empty() || to.is_empty() {
            return Err(error_response(
                StatusCode::BAD_REQUEST,
                "model_map keys and values must not be empty",
            ));
        }
        if is_glob_pattern(&from) {
            return Err(error_response(
                StatusCode::BAD_REQUEST,
                &format!("model_map key '{from}' must be a concrete model id, not a glob pattern"),
            ));
        }
        if !seen_keys.insert(from.clone()) {
            return Err(error_response(
                StatusCode::BAD_REQUEST,
                &format!("model_map contains duplicate key '{from}'"),
            ));
        }
        if from != to {
            cleaned.insert(from, to);
        }
    }
    if cleaned.is_empty() {
        Ok(None)
    } else {
        Ok(Some(cleaned))
    }
}

fn channel_json_response(channel: &crate::config::Channel) -> serde_json::Value {
    json!({
        "name": channel.name,
        "provider_type": channel.provider_type,
        "base_url": channel.base_url,
        "anthropic_base_url": channel.anthropic_base_url,
        "responses_base_url": channel.responses_base_url,
        "model_map": channel.model_map,
        "models": channel.models,
        "pricing": channel.pricing,
    })
}

/// A channel's `pricing` must name an existing rule (empty string clears it).
/// Validates against the candidate config so it runs inside `commit_config`.
fn validate_channel_pricing(cfg: &Config, name: Option<&str>) -> Result<(), Response<Body>> {
    if let Some(rule_name) = name
        && !rule_name.is_empty()
    {
        let exists = cfg
            .pricing
            .as_ref()
            .is_some_and(|p| p.rule(rule_name).is_some());
        if !exists {
            return Err(error_response(
                StatusCode::BAD_REQUEST,
                &format!("pricing rule '{rule_name}' does not exist"),
            ));
        }
    }
    Ok(())
}

/// Collect router names + rule indices that reference the given channel.
/// Used by delete handlers to produce a helpful 409 instead of silently
/// leaving the gateway pointing at a deleted channel.
fn collect_channel_references(config: &Config, channel_name: &str) -> Vec<String> {
    let mut refs = Vec::new();
    for router in config.routers.iter() {
        for (idx, rule) in router.rules.iter().enumerate() {
            if rule.channels.iter().any(|c| c.name == channel_name) {
                refs.push(format!("router '{}' rule #{}", router.name, idx + 1));
            }
        }
        if router.channels.iter().any(|c| c.name == channel_name) {
            refs.push(format!("router '{}' legacy channels", router.name));
        }
        if router.fallback_channels.iter().any(|c| c == channel_name) {
            refs.push(format!("router '{}' fallback", router.name));
        }
    }
    refs
}

pub(crate) async fn handle_admin_create_channel(
    State(state): State<Arc<AppState>>,
    req: Request<Body>,
) -> Response<Body> {
    let (parts, body) = req.into_parts();
    if let Err(resp) = enforce_global_auth(&state, &parts.headers) {
        return resp;
    }

    let bytes = match axum::body::to_bytes(body, 512 * 1024).await {
        Ok(b) => b,
        Err(_) => return error_response(StatusCode::BAD_REQUEST, "Failed to read body"),
    };
    let payload: CreateChannelRequest = match serde_json::from_slice(&bytes) {
        Ok(p) => p,
        Err(err) => {
            return error_response(StatusCode::BAD_REQUEST, &format!("Invalid JSON: {err}"));
        }
    };

    let name = payload.name.trim().to_string();
    if name.is_empty() {
        return error_response(StatusCode::BAD_REQUEST, "name must not be empty");
    }
    if payload.base_url.trim().is_empty() {
        return error_response(StatusCode::BAD_REQUEST, "base_url must not be empty");
    }
    if payload.api_key.trim().is_empty() {
        return error_response(StatusCode::BAD_REQUEST, "api_key must not be empty");
    }

    let model_map = match normalize_model_map(payload.model_map) {
        Ok(m) => m,
        Err(resp) => return resp,
    };
    let models = match validate_channel_models(payload.models) {
        Ok(m) => m,
        Err(resp) => return resp,
    };

    let new_channel = crate::config::Channel {
        name: name.clone(),
        provider_type: payload.provider_type,
        base_url: payload.base_url.trim().to_string(),
        api_key: payload.api_key,
        anthropic_base_url: payload
            .anthropic_base_url
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty()),
        responses_base_url: payload
            .responses_base_url
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty()),
        headers: payload.headers,
        model_map,
        models: Some(models),
        timeouts: None,
        pricing: payload.pricing.filter(|v| !v.is_empty()),
    };

    if let Err(resp) = commit_config(&state, |cfg| {
        if cfg.channels.iter().any(|c| c.name == name) {
            return Err(error_response(
                StatusCode::CONFLICT,
                "A channel with this name already exists",
            ));
        }
        let block_private = cfg.global.block_private_upstreams;
        if let Err(msg) = crate::utils::validate_upstream_url(&new_channel.base_url, block_private)
        {
            return Err(error_response(StatusCode::BAD_REQUEST, &msg));
        }
        if let Some(ref anthropic_url) = new_channel.anthropic_base_url
            && let Err(msg) = crate::utils::validate_upstream_url(anthropic_url, block_private)
        {
            return Err(error_response(StatusCode::BAD_REQUEST, &msg));
        }
        if let Some(ref responses_url) = new_channel.responses_base_url
            && let Err(msg) = crate::utils::validate_upstream_url(responses_url, block_private)
        {
            return Err(error_response(StatusCode::BAD_REQUEST, &msg));
        }
        validate_channel_pricing(cfg, new_channel.pricing.as_deref())?;
        Arc::make_mut(&mut cfg.channels).push(new_channel.clone());
        Ok(())
    }) {
        return resp;
    }

    Response::builder()
        .status(StatusCode::CREATED)
        .header("content-type", "application/json")
        .body(Body::from(channel_json_response(&new_channel).to_string()))
        .unwrap()
}

pub(crate) async fn handle_admin_update_channel(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(channel_name): axum::extract::Path<String>,
    req: Request<Body>,
) -> Response<Body> {
    let (parts, body) = req.into_parts();
    if let Err(resp) = enforce_global_auth(&state, &parts.headers) {
        return resp;
    }

    let bytes = match axum::body::to_bytes(body, 512 * 1024).await {
        Ok(b) => b,
        Err(_) => return error_response(StatusCode::BAD_REQUEST, "Failed to read body"),
    };
    let payload: UpdateChannelRequest = match serde_json::from_slice(&bytes) {
        Ok(p) => p,
        Err(err) => {
            return error_response(StatusCode::BAD_REQUEST, &format!("Invalid JSON: {err}"));
        }
    };

    let snapshot = match commit_config(&state, |cfg| {
        // Validate the pricing rule exists before taking the mutable channel borrow.
        validate_channel_pricing(cfg, payload.pricing.as_deref())?;
        let block_private = cfg.global.block_private_upstreams;
        let channels = Arc::make_mut(&mut cfg.channels);
        let Some(channel) = channels.iter_mut().find(|c| c.name == channel_name) else {
            return Err(error_response(StatusCode::NOT_FOUND, "Channel not found"));
        };

        if let Some(pt) = payload.provider_type {
            channel.provider_type = pt;
        }
        if let Some(base_url) = payload.base_url {
            let trimmed = base_url.trim().to_string();
            if trimmed.is_empty() {
                return Err(error_response(
                    StatusCode::BAD_REQUEST,
                    "base_url must not be empty",
                ));
            }
            if let Err(msg) = crate::utils::validate_upstream_url(&trimmed, block_private) {
                return Err(error_response(StatusCode::BAD_REQUEST, &msg));
            }
            channel.base_url = trimmed;
        }
        if let Some(api_key) = payload.api_key {
            if api_key.trim().is_empty() {
                return Err(error_response(
                    StatusCode::BAD_REQUEST,
                    "api_key must not be empty (omit field to keep current)",
                ));
            }
            channel.api_key = api_key;
        }
        if let Some(anthropic) = payload.anthropic_base_url {
            let normalized = anthropic
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty());
            if let Some(ref anthropic_url) = normalized
                && let Err(msg) = crate::utils::validate_upstream_url(anthropic_url, block_private)
            {
                return Err(error_response(StatusCode::BAD_REQUEST, &msg));
            }
            channel.anthropic_base_url = normalized;
        }
        if let Some(responses) = payload.responses_base_url {
            let normalized = responses
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty());
            if let Some(ref responses_url) = normalized
                && let Err(msg) = crate::utils::validate_upstream_url(responses_url, block_private)
            {
                return Err(error_response(StatusCode::BAD_REQUEST, &msg));
            }
            channel.responses_base_url = normalized;
        }
        if let Some(headers) = payload.headers {
            channel.headers = headers;
        }
        if let Some(model_map) = payload.model_map {
            channel.model_map = normalize_model_map(model_map)?;
        }
        if let Some(models) = payload.models {
            channel.models = Some(validate_channel_models(models)?);
        } else {
            channel.models = Some(validate_channel_models(channel.models.clone())?);
        }
        if let Some(pricing) = payload.pricing {
            channel.pricing = if pricing.is_empty() {
                None
            } else {
                Some(pricing)
            };
        }

        Ok(channel.clone())
    }) {
        Ok(snapshot) => snapshot,
        Err(resp) => return resp,
    };

    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(Body::from(channel_json_response(&snapshot).to_string()))
        .unwrap()
}

pub(crate) async fn handle_admin_delete_channel(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(channel_name): axum::extract::Path<String>,
    req: Request<Body>,
) -> Response<Body> {
    let (parts, _body) = req.into_parts();
    if let Err(resp) = enforce_global_auth(&state, &parts.headers) {
        return resp;
    }

    // Reference check + delete + persist atomically: a concurrent router
    // create/update can't slip a new reference in between check and delete.
    if let Err(resp) = commit_config(&state, |cfg| {
        let refs = collect_channel_references(cfg, &channel_name);
        if !refs.is_empty() {
            return Err(Response::builder()
                .status(StatusCode::CONFLICT)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "error": format!(
                            "Channel '{channel_name}' is still referenced by: {}",
                            refs.join(", ")
                        ),
                        "references": refs,
                    })
                    .to_string(),
                ))
                .unwrap());
        }
        let channels = Arc::make_mut(&mut cfg.channels);
        let before = channels.len();
        channels.retain(|c| c.name != channel_name);
        if channels.len() == before {
            return Err(error_response(StatusCode::NOT_FOUND, "Channel not found"));
        }
        Ok(())
    }) {
        return resp;
    }

    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(Body::from(json!({"deleted": channel_name}).to_string()))
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::test_fixtures::{create_test_config, state_with_config};

    #[tokio::test]
    async fn create_and_update_channel_models_normalizes_and_persists() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.json");
        let mut cfg = create_test_config();
        cfg.hot_reload.config_path = path.to_string_lossy().to_string();
        cfg.global.auth_keys = vec!["admin-key".to_string()];
        crate::config::save_config(&path, &cfg).unwrap();
        let (state, _db_dir) = state_with_config(cfg);

        // Create channel with models (including whitespace, empty, and duplicates).
        let create_req = Request::builder()
            .method("POST")
            .uri("/admin/channels")
            .header("Authorization", "Bearer admin-key")
            .body(Body::from(
                json!({
                    "name": "openai-custom",
                    "provider_type": "openai",
                    "base_url": "https://api.openai.com/v1",
                    "api_key": "sk-test",
                    "models": [" gpt-4o ", "gpt-4o", "", "o3-mini"]
                })
                .to_string(),
            ))
            .unwrap();
        let resp = handle_admin_create_channel(State(state.clone()), create_req).await;
        assert_eq!(resp.status(), StatusCode::CREATED);
        let bytes = axum::body::to_bytes(resp.into_body(), 16 * 1024)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["models"], json!(["gpt-4o", "o3-mini"]));

        // Verify persisted on disk.
        let disk = crate::config::load_config(&path).unwrap();
        let ch = disk
            .channels
            .iter()
            .find(|c| c.name == "openai-custom")
            .unwrap();
        assert_eq!(
            ch.models,
            Some(vec!["gpt-4o".to_string(), "o3-mini".to_string()])
        );

        // PATCH without `models` leaves it untouched.
        let patch_unrelated = Request::builder()
            .method("PATCH")
            .uri("/admin/channels/openai-custom")
            .header("Authorization", "Bearer admin-key")
            .body(Body::from(
                json!({"base_url": "https://api.openai.com/v1"}).to_string(),
            ))
            .unwrap();
        let resp = handle_admin_update_channel(
            State(state.clone()),
            axum::extract::Path("openai-custom".to_string()),
            patch_unrelated,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 16 * 1024)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["models"], json!(["gpt-4o", "o3-mini"]));

        // PATCH with `models: null` or `models: []` is rejected.
        let patch_clear = Request::builder()
            .method("PATCH")
            .uri("/admin/channels/openai-custom")
            .header("Authorization", "Bearer admin-key")
            .body(Body::from(json!({"models": null}).to_string()))
            .unwrap();
        let resp = handle_admin_update_channel(
            State(state.clone()),
            axum::extract::Path("openai-custom".to_string()),
            patch_clear,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

        let patch_empty = Request::builder()
            .method("PATCH")
            .uri("/admin/channels/openai-custom")
            .header("Authorization", "Bearer admin-key")
            .body(Body::from(json!({"models": []}).to_string()))
            .unwrap();
        let resp = handle_admin_update_channel(
            State(state.clone()),
            axum::extract::Path("openai-custom".to_string()),
            patch_empty,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn create_channel_rejects_missing_empty_or_glob_models() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.json");
        let mut cfg = create_test_config();
        cfg.hot_reload.config_path = path.to_string_lossy().to_string();
        cfg.global.auth_keys = vec!["admin-key".to_string()];
        crate::config::save_config(&path, &cfg).unwrap();
        let (state, _db_dir) = state_with_config(cfg);

        for models_field in [
            None,
            Some(json!([])),
            Some(json!(["   ", ""])),
            Some(json!(["gpt-*"])),
            Some(json!(["claude-?"])),
        ] {
            let mut body = json!({
                "name": "bad-ch",
                "provider_type": "openai",
                "base_url": "https://api.openai.com/v1",
                "api_key": "sk-test",
            });
            if let Some(m) = models_field {
                body["models"] = m;
            }
            let req = Request::builder()
                .method("POST")
                .uri("/admin/channels")
                .header("Authorization", "Bearer admin-key")
                .body(Body::from(body.to_string()))
                .unwrap();
            let resp = handle_admin_create_channel(State(state.clone()), req).await;
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "body={body}");
        }
    }

    #[tokio::test]
    async fn update_legacy_channel_requires_models() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.json");
        let mut cfg = create_test_config();
        cfg.hot_reload.config_path = path.to_string_lossy().to_string();
        cfg.global.auth_keys = vec!["admin-key".to_string()];
        // `test-channel` in fixture has `models: None` (legacy).
        crate::config::save_config(&path, &cfg).unwrap();
        let (state, _db_dir) = state_with_config(cfg);

        // PATCH without models fails on legacy channel.
        let req = Request::builder()
            .method("PATCH")
            .uri("/admin/channels/test-channel")
            .header("Authorization", "Bearer admin-key")
            .body(Body::from(
                json!({"base_url": "https://api.openai.com/v1"}).to_string(),
            ))
            .unwrap();
        let resp = handle_admin_update_channel(
            State(state.clone()),
            axum::extract::Path("test-channel".to_string()),
            req,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

        // Providing concrete models allows saving.
        let req = Request::builder()
            .method("PATCH")
            .uri("/admin/channels/test-channel")
            .header("Authorization", "Bearer admin-key")
            .body(Body::from(json!({"models": ["gpt-4o"]}).to_string()))
            .unwrap();
        let resp = handle_admin_update_channel(
            State(state.clone()),
            axum::extract::Path("test-channel".to_string()),
            req,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn model_map_drops_identity_and_rejects_empty_entries() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.json");
        let mut cfg = create_test_config();
        cfg.hot_reload.config_path = path.to_string_lossy().to_string();
        cfg.global.auth_keys = vec!["admin-key".to_string()];
        crate::config::save_config(&path, &cfg).unwrap();
        let (state, _db_dir) = state_with_config(cfg);

        let bad_req = Request::builder()
            .method("POST")
            .uri("/admin/channels")
            .header("Authorization", "Bearer admin-key")
            .body(Body::from(
                json!({
                    "name": "bad-map",
                    "provider_type": "openai",
                    "base_url": "https://api.openai.com/v1",
                    "api_key": "sk-test",
                    "models": ["gpt-4o"],
                    "model_map": { " ": "gpt-4o" }
                })
                .to_string(),
            ))
            .unwrap();
        let resp = handle_admin_create_channel(State(state.clone()), bad_req).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

        for bad_map in [
            json!({ "gpt-*": "upstream-gpt" }),
            json!({ "a": "u1", " a ": "u2" }),
        ] {
            let req = Request::builder()
                .method("POST")
                .uri("/admin/channels")
                .header("Authorization", "Bearer admin-key")
                .body(Body::from(
                    json!({
                        "name": "bad-map-2",
                        "provider_type": "openai",
                        "base_url": "https://api.openai.com/v1",
                        "api_key": "sk-test",
                        "models": ["gpt-4o"],
                        "model_map": bad_map
                    })
                    .to_string(),
                ))
                .unwrap();
            let resp = handle_admin_create_channel(State(state.clone()), req).await;
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "map={bad_map}");
        }

        let req = Request::builder()
            .method("POST")
            .uri("/admin/channels")
            .header("Authorization", "Bearer admin-key")
            .body(Body::from(
                json!({
                    "name": "norm-map",
                    "provider_type": "openai",
                    "base_url": "https://api.openai.com/v1",
                    "api_key": "sk-test",
                    "models": ["gpt-4o", "alias"],
                    "model_map": { "gpt-4o": "gpt-4o", " alias ": " upstream-id " }
                })
                .to_string(),
            ))
            .unwrap();
        let resp = handle_admin_create_channel(State(state.clone()), req).await;
        assert_eq!(resp.status(), StatusCode::CREATED);
        let bytes = axum::body::to_bytes(resp.into_body(), 16 * 1024)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["model_map"], json!({"alias": "upstream-id"}));
    }
}
