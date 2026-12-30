//! Admin CRUD for reusable rate-limit & quota policies (`limit_policies`),
//! group/default bindings, built-in template initialization, and 7-day dry-run
//! simulation.

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, Response, StatusCode};
use serde::Deserialize;
use serde_json::json;

use crate::config::{EffectiveLimit, LimitPolicy, LimitPolicyMode, default_limit_policy_templates};

use super::super::AppState;
use super::super::auth::enforce_global_auth;
use super::super::config_store::commit_config;
use super::super::errors::error_response;

fn json_ok(status: StatusCode, value: serde_json::Value) -> Response<Body> {
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Body::from(value.to_string()))
        .unwrap()
}

fn deserialize_opt_opt_i32<'de, D>(deserializer: D) -> Result<Option<Option<i32>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let val = serde_json::Value::deserialize(deserializer)?;
    match val {
        serde_json::Value::Null => Ok(Some(None)),
        serde_json::Value::Number(n) => n
            .as_i64()
            .and_then(|v| i32::try_from(v).ok())
            .map(|v| Some(Some(v)))
            .ok_or_else(|| serde::de::Error::custom("expected i32 integer")),
        other => Err(serde::de::Error::custom(format!(
            "expected integer or null, got {other:?}"
        ))),
    }
}

fn deserialize_opt_opt_u64<'de, D>(deserializer: D) -> Result<Option<Option<u64>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let val = serde_json::Value::deserialize(deserializer)?;
    match val {
        serde_json::Value::Null => Ok(Some(None)),
        serde_json::Value::Number(n) => n
            .as_u64()
            .map(|v| Some(Some(v)))
            .ok_or_else(|| serde::de::Error::custom("expected non-negative integer")),
        other => Err(serde::de::Error::custom(format!(
            "expected non-negative integer or null, got {other:?}"
        ))),
    }
}

fn deserialize_opt_opt_string<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let val = serde_json::Value::deserialize(deserializer)?;
    match val {
        serde_json::Value::Null => Ok(Some(None)),
        serde_json::Value::String(s) => Ok(Some(Some(s))),
        other => Err(serde::de::Error::custom(format!(
            "expected string or null, got {other:?}"
        ))),
    }
}

/// `GET /admin/limit-policies`
pub(crate) async fn handle_admin_list_limit_policies(
    State(state): State<Arc<AppState>>,
    req: Request<Body>,
) -> Response<Body> {
    let (parts, _body) = req.into_parts();
    if let Err(resp) = enforce_global_auth(&state, &parts.headers) {
        return resp;
    }

    let config = state.config.read().unwrap().clone();
    let now = chrono::Local::now();
    let day_start = now.format("%Y-%m-%d 00:00:00").to_string();
    let month_start = now.format("%Y-%m-01 00:00:00").to_string();
    let db = state.database.clone();
    let usage = match tokio::task::spawn_blocking(move || {
        db.get_all_teams_period_usage(&day_start, &month_start)
    })
    .await
    {
        Ok(Ok(u)) => u,
        Ok(Err(err)) => {
            tracing::warn!("Failed to load period usage for limit policies: {err}");
            HashMap::new()
        }
        Err(join_err) => {
            tracing::warn!("Period usage task failed: {join_err}");
            HashMap::new()
        }
    };

    json_ok(
        StatusCode::OK,
        json!({
            "policies": config.limit_policies,
            "group_bindings": config.group_limit_policies,
            "default_policy": config.default_limit_policy,
            "templates": default_limit_policy_templates(),
            "usage": usage,
        }),
    )
}

#[derive(Deserialize)]
struct CreateLimitPolicyRequest {
    name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    mode: LimitPolicyMode,
    #[serde(default)]
    rpm: Option<i32>,
    #[serde(default)]
    tpm: Option<i32>,
    #[serde(default)]
    rpd: Option<u64>,
    #[serde(default)]
    tpd: Option<u64>,
    #[serde(default)]
    rpmo: Option<u64>,
    #[serde(default)]
    tpmo: Option<u64>,
}

/// `POST /admin/limit-policies`
pub(crate) async fn handle_admin_create_limit_policy(
    State(state): State<Arc<AppState>>,
    req: Request<Body>,
) -> Response<Body> {
    let (parts, body) = req.into_parts();
    if let Err(resp) = enforce_global_auth(&state, &parts.headers) {
        return resp;
    }

    let bytes = match axum::body::to_bytes(body, 64 * 1024).await {
        Ok(b) => b,
        Err(_) => return error_response(StatusCode::BAD_REQUEST, "Failed to read body"),
    };
    let payload: CreateLimitPolicyRequest = match serde_json::from_slice(&bytes) {
        Ok(p) => p,
        Err(err) => {
            return error_response(StatusCode::BAD_REQUEST, &format!("Invalid JSON: {err}"));
        }
    };

    if payload.rpm.is_some_and(|v| v < 0) {
        return error_response(StatusCode::BAD_REQUEST, "rpm must be >= 0");
    }
    if payload.tpm.is_some_and(|v| v < 0) {
        return error_response(StatusCode::BAD_REQUEST, "tpm must be >= 0");
    }

    let policy = LimitPolicy {
        name: payload.name.trim().to_string(),
        description: payload.description.and_then(|s| {
            let trimmed = s.trim().to_string();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            }
        }),
        mode: payload.mode,
        rpm: payload.rpm.filter(|&v| v > 0),
        tpm: payload.tpm.filter(|&v| v > 0),
        rpd: payload.rpd.filter(|&v| v > 0),
        tpd: payload.tpd.filter(|&v| v > 0),
        rpmo: payload.rpmo.filter(|&v| v > 0),
        tpmo: payload.tpmo.filter(|&v| v > 0),
    };
    if let Err(msg) = policy.validate() {
        return error_response(StatusCode::BAD_REQUEST, &msg);
    }

    if let Err(resp) = commit_config(&state, |cfg| {
        if cfg.limit_policies.iter().any(|p| p.name == policy.name) {
            return Err(error_response(
                StatusCode::CONFLICT,
                "A limit policy with this name already exists",
            ));
        }
        cfg.limit_policies.push(policy.clone());
        Ok(())
    }) {
        return resp;
    }

    json_ok(StatusCode::CREATED, serde_json::to_value(&policy).unwrap())
}

#[derive(Deserialize, Default)]
struct UpdateLimitPolicyRequest {
    #[serde(default, deserialize_with = "deserialize_opt_opt_string")]
    description: Option<Option<String>>,
    #[serde(default)]
    mode: Option<LimitPolicyMode>,
    #[serde(default, deserialize_with = "deserialize_opt_opt_i32")]
    rpm: Option<Option<i32>>,
    #[serde(default, deserialize_with = "deserialize_opt_opt_i32")]
    tpm: Option<Option<i32>>,
    #[serde(default, deserialize_with = "deserialize_opt_opt_u64")]
    rpd: Option<Option<u64>>,
    #[serde(default, deserialize_with = "deserialize_opt_opt_u64")]
    tpd: Option<Option<u64>>,
    #[serde(default, deserialize_with = "deserialize_opt_opt_u64")]
    rpmo: Option<Option<u64>>,
    #[serde(default, deserialize_with = "deserialize_opt_opt_u64")]
    tpmo: Option<Option<u64>>,
}

/// `PATCH /admin/limit-policies/:name`
pub(crate) async fn handle_admin_update_limit_policy(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(name): axum::extract::Path<String>,
    req: Request<Body>,
) -> Response<Body> {
    let (parts, body) = req.into_parts();
    if let Err(resp) = enforce_global_auth(&state, &parts.headers) {
        return resp;
    }

    let bytes = match axum::body::to_bytes(body, 64 * 1024).await {
        Ok(b) => b,
        Err(_) => return error_response(StatusCode::BAD_REQUEST, "Failed to read body"),
    };
    let payload: UpdateLimitPolicyRequest = match serde_json::from_slice(&bytes) {
        Ok(p) => p,
        Err(err) => {
            return error_response(StatusCode::BAD_REQUEST, &format!("Invalid JSON: {err}"));
        }
    };

    let updated = match commit_config(&state, |cfg| {
        let Some(policy) = cfg.limit_policies.iter_mut().find(|p| p.name == name) else {
            return Err(error_response(
                StatusCode::NOT_FOUND,
                "Limit policy not found",
            ));
        };
        if let Some(desc) = payload.description {
            policy.description = desc.and_then(|s| {
                let t = s.trim().to_string();
                if t.is_empty() { None } else { Some(t) }
            });
        }
        if let Some(mode) = payload.mode {
            policy.mode = mode;
        }
        if let Some(v) = payload.rpm {
            if v.is_some_and(|n| n < 0) {
                return Err(error_response(StatusCode::BAD_REQUEST, "rpm must be >= 0"));
            }
            policy.rpm = v.filter(|&n| n > 0);
        }
        if let Some(v) = payload.tpm {
            if v.is_some_and(|n| n < 0) {
                return Err(error_response(StatusCode::BAD_REQUEST, "tpm must be >= 0"));
            }
            policy.tpm = v.filter(|&n| n > 0);
        }
        if let Some(v) = payload.rpd {
            policy.rpd = v.filter(|&n| n > 0);
        }
        if let Some(v) = payload.tpd {
            policy.tpd = v.filter(|&n| n > 0);
        }
        if let Some(v) = payload.rpmo {
            policy.rpmo = v.filter(|&n| n > 0);
        }
        if let Some(v) = payload.tpmo {
            policy.tpmo = v.filter(|&n| n > 0);
        }
        if let Err(msg) = policy.validate() {
            return Err(error_response(StatusCode::BAD_REQUEST, &msg));
        }
        Ok(policy.clone())
    }) {
        Ok(p) => p,
        Err(resp) => return resp,
    };

    json_ok(StatusCode::OK, serde_json::to_value(&updated).unwrap())
}

/// `DELETE /admin/limit-policies/:name`
pub(crate) async fn handle_admin_delete_limit_policy(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(name): axum::extract::Path<String>,
    req: Request<Body>,
) -> Response<Body> {
    let (parts, _body) = req.into_parts();
    if let Err(resp) = enforce_global_auth(&state, &parts.headers) {
        return resp;
    }

    if let Err(resp) = commit_config(&state, |cfg| {
        if !cfg.limit_policies.iter().any(|p| p.name == name) {
            return Err(error_response(
                StatusCode::NOT_FOUND,
                "Limit policy not found",
            ));
        }

        let mut refs: Vec<String> = Vec::new();
        if cfg.default_limit_policy.as_deref() == Some(name.as_str()) {
            refs.push("default policy".to_string());
        }
        let groups: Vec<String> = cfg
            .group_limit_policies
            .iter()
            .filter(|(_, p)| p.as_str() == name.as_str())
            .map(|(g, _)| g.clone())
            .collect();
        if !groups.is_empty() {
            refs.push(format!("teams [{}]", groups.join(", ")));
        }
        let users: Vec<String> = cfg
            .teams
            .iter()
            .filter(|t| t.policy.limit_policy.as_deref() == Some(name.as_str()))
            .map(|t| t.id.clone())
            .collect();
        if !users.is_empty() {
            refs.push(format!("{} user(s)", users.len()));
        }

        if !refs.is_empty() {
            return Err(error_response(
                StatusCode::CONFLICT,
                &format!(
                    "Cannot delete policy '{name}': still bound to {}",
                    refs.join("; ")
                ),
            ));
        }

        cfg.limit_policies.retain(|p| p.name != name);
        Ok(())
    }) {
        return resp;
    }

    json_ok(StatusCode::OK, json!({ "deleted": name }))
}

#[derive(Deserialize, Default)]
struct TeamBindingsPatch {
    team_ids: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_opt_opt_string")]
    limit_policy: Option<Option<String>>,
}

#[derive(Deserialize, Default)]
struct UpdateBindingsRequest {
    #[serde(default, deserialize_with = "deserialize_opt_opt_string")]
    default_policy: Option<Option<String>>,
    #[serde(default)]
    group_bindings: Option<HashMap<String, Option<String>>>,
    #[serde(default)]
    team_bindings: Option<TeamBindingsPatch>,
}

/// `PUT /admin/limit-policies/bindings`
pub(crate) async fn handle_admin_update_limit_bindings(
    State(state): State<Arc<AppState>>,
    req: Request<Body>,
) -> Response<Body> {
    let (parts, body) = req.into_parts();
    if let Err(resp) = enforce_global_auth(&state, &parts.headers) {
        return resp;
    }

    let bytes = match axum::body::to_bytes(body, 64 * 1024).await {
        Ok(b) => b,
        Err(_) => return error_response(StatusCode::BAD_REQUEST, "Failed to read body"),
    };
    let payload: UpdateBindingsRequest = match serde_json::from_slice(&bytes) {
        Ok(p) => p,
        Err(err) => {
            return error_response(StatusCode::BAD_REQUEST, &format!("Invalid JSON: {err}"));
        }
    };

    let result = match commit_config(&state, |cfg| {
        let policy_names: std::collections::HashSet<String> =
            cfg.limit_policies.iter().map(|p| p.name.clone()).collect();
        let ensure_exists = |name: &str| -> Result<(), Response<Body>> {
            if !policy_names.contains(name) {
                return Err(error_response(
                    StatusCode::BAD_REQUEST,
                    &format!("Unknown limit policy '{name}'"),
                ));
            }
            Ok(())
        };

        if let Some(default_policy) = payload.default_policy {
            let cleaned = default_policy.and_then(|s| {
                let t = s.trim().to_string();
                if t.is_empty() { None } else { Some(t) }
            });
            if let Some(ref name) = cleaned {
                ensure_exists(name)?;
            }
            cfg.default_limit_policy = cleaned;
        }

        if let Some(group_bindings) = payload.group_bindings {
            for (group, policy_opt) in group_bindings {
                let g = group.trim().to_string();
                if g.is_empty() {
                    continue;
                }
                match policy_opt.and_then(|s| {
                    let t = s.trim().to_string();
                    if t.is_empty() { None } else { Some(t) }
                }) {
                    Some(name) => {
                        ensure_exists(&name)?;
                        cfg.group_limit_policies.insert(g, name);
                    }
                    None => {
                        cfg.group_limit_policies.remove(&g);
                    }
                }
            }
        }

        if let Some(team_bindings) = payload.team_bindings {
            let Some(limit_policy_opt) = team_bindings.limit_policy else {
                return Err(error_response(
                    StatusCode::BAD_REQUEST,
                    "team_bindings.limit_policy is required (pass null to clear)",
                ));
            };
            let cleaned = limit_policy_opt.and_then(|s| {
                let t = s.trim().to_string();
                if t.is_empty() { None } else { Some(t) }
            });
            if let Some(ref name) = cleaned {
                ensure_exists(name)?;
            }
            let teams = Arc::make_mut(&mut cfg.teams);
            for team in teams.iter_mut() {
                if team_bindings.team_ids.iter().any(|id| id == &team.id) {
                    team.policy.limit_policy = cleaned.clone();
                }
            }
        }

        Ok(json!({
            "default_policy": cfg.default_limit_policy,
            "group_bindings": cfg.group_limit_policies,
        }))
    }) {
        Ok(v) => v,
        Err(resp) => return resp,
    };

    json_ok(StatusCode::OK, result)
}

/// `POST /admin/limit-policies/init-templates`
pub(crate) async fn handle_admin_init_limit_templates(
    State(state): State<Arc<AppState>>,
    req: Request<Body>,
) -> Response<Body> {
    let (parts, _body) = req.into_parts();
    if let Err(resp) = enforce_global_auth(&state, &parts.headers) {
        return resp;
    }

    let result = match commit_config(&state, |cfg| {
        let mut added = Vec::new();
        for template in default_limit_policy_templates() {
            if !cfg.limit_policies.iter().any(|p| p.name == template.name) {
                added.push(template.name.clone());
                cfg.limit_policies.push(template);
            }
        }
        Ok(json!({
            "added": added,
            "policies": cfg.limit_policies,
        }))
    }) {
        Ok(v) => v,
        Err(resp) => return resp,
    };

    json_ok(StatusCode::OK, result)
}

#[derive(Deserialize, Default)]
struct SimulateLimitRequest {
    #[serde(default)]
    rpm: Option<u32>,
    #[serde(default)]
    tpm: Option<u32>,
    #[serde(default)]
    rpd: Option<u64>,
    #[serde(default)]
    tpd: Option<u64>,
    #[serde(default)]
    rpmo: Option<u64>,
    #[serde(default)]
    tpmo: Option<u64>,
    #[serde(default)]
    group: Option<String>,
    #[serde(default)]
    team_ids: Option<Vec<String>>,
    #[serde(default)]
    days: Option<u32>,
}

/// `POST /admin/limit-policies/simulate`
pub(crate) async fn handle_admin_simulate_limit_policy(
    State(state): State<Arc<AppState>>,
    req: Request<Body>,
) -> Response<Body> {
    let (parts, body) = req.into_parts();
    if let Err(resp) = enforce_global_auth(&state, &parts.headers) {
        return resp;
    }

    let bytes = match axum::body::to_bytes(body, 64 * 1024).await {
        Ok(b) => b,
        Err(_) => return error_response(StatusCode::BAD_REQUEST, "Failed to read body"),
    };
    let payload: SimulateLimitRequest = match serde_json::from_slice(&bytes) {
        Ok(p) => p,
        Err(err) => {
            return error_response(StatusCode::BAD_REQUEST, &format!("Invalid JSON: {err}"));
        }
    };

    let team_filter: Option<Vec<String>> = if let Some(group) = payload
        .group
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let cfg = state.config.read().unwrap();
        Some(
            cfg.teams
                .iter()
                .filter(|t| t.group.as_deref().map(str::trim) == Some(group))
                .map(|t| t.id.clone())
                .collect(),
        )
    } else {
        payload.team_ids.filter(|v| !v.is_empty())
    };

    let limits = EffectiveLimit {
        source: "simulation",
        policy_name: None,
        mode: LimitPolicyMode::Enforce,
        rpm: payload.rpm.filter(|&v| v > 0),
        tpm: payload.tpm.filter(|&v| v > 0),
        rpd: payload.rpd.filter(|&v| v > 0),
        tpd: payload.tpd.filter(|&v| v > 0),
        rpmo: payload.rpmo.filter(|&v| v > 0),
        tpmo: payload.tpmo.filter(|&v| v > 0),
    };

    let days = payload.days.unwrap_or(7);
    if team_filter.as_deref().is_some_and(|v| v.is_empty()) {
        let empty = crate::database::LimitSimulationResult {
            window_days: days.clamp(1, 90),
            ..Default::default()
        };
        return json_ok(StatusCode::OK, serde_json::to_value(&empty).unwrap());
    }

    let db = state.database.clone();
    match tokio::task::spawn_blocking(move || {
        db.simulate_limit_policy(&limits, team_filter.as_deref(), days)
    })
    .await
    {
        Ok(Ok(sim)) => json_ok(StatusCode::OK, serde_json::to_value(&sim).unwrap()),
        Ok(Err(err)) => {
            tracing::error!("Limit policy simulation failed: {err}");
            error_response(StatusCode::INTERNAL_SERVER_ERROR, "Simulation failed")
        }
        Err(join_err) => {
            tracing::error!("Limit policy simulation task failed: {join_err}");
            error_response(StatusCode::INTERNAL_SERVER_ERROR, "Simulation failed")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::test_fixtures::{create_test_config, state_with_config};

    fn auth_req(method: &str, uri: &str, body: serde_json::Value) -> Request<Body> {
        Request::builder()
            .method(method)
            .uri(uri)
            .header("Authorization", "Bearer admin-key")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    #[tokio::test]
    async fn limit_policy_crud_init_bindings_and_delete_guard() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.json");
        let mut cfg = create_test_config();
        cfg.hot_reload.config_path = path.to_string_lossy().to_string();
        cfg.global.auth_keys = vec!["admin-key".to_string()];
        Arc::make_mut(&mut cfg.teams).push(crate::config::Team {
            id: "alice".to_string(),
            api_key: "sk-alice".to_string(),
            group: Some("dev".to_string()),
            enabled: Some(true),
            policy: crate::config::TeamPolicy {
                allowed_routers: vec![],
                allowed_models: None,
                limit_policy: None,
                rate_limit: None,
            },
        });
        crate::config::save_config(&path, &cfg).unwrap();
        let (state, _db_dir) = state_with_config(cfg);

        // 1. init-templates adds 5 built-in policies and is idempotent.
        let resp = handle_admin_init_limit_templates(
            State(state.clone()),
            auth_req("POST", "/admin/limit-policies/init-templates", json!({})),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let v: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(resp.into_body(), 65536).await.unwrap())
                .unwrap();
        assert_eq!(v["added"].as_array().unwrap().len(), 5);

        let resp2 = handle_admin_init_limit_templates(
            State(state.clone()),
            auth_req("POST", "/admin/limit-policies/init-templates", json!({})),
        )
        .await;
        let v2: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(resp2.into_body(), 65536)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(v2["added"].as_array().unwrap().len(), 0);

        // 2. Duplicate create -> 409 CONFLICT.
        let dup = handle_admin_create_limit_policy(
            State(state.clone()),
            auth_req("POST", "/admin/limit-policies", json!({"name": "standard"})),
        )
        .await;
        assert_eq!(dup.status(), StatusCode::CONFLICT);

        // 3. Create custom policy + update.
        let created = handle_admin_create_limit_policy(
            State(state.clone()),
            auth_req(
                "POST",
                "/admin/limit-policies",
                json!({"name": "trial", "mode": "warn", "rpm": 5, "rpd": 50}),
            ),
        )
        .await;
        assert_eq!(created.status(), StatusCode::CREATED);

        let patched = handle_admin_update_limit_policy(
            State(state.clone()),
            axum::extract::Path("trial".to_string()),
            auth_req(
                "PATCH",
                "/admin/limit-policies/trial",
                json!({"mode": "enforce", "rpm": null, "tpd": 500000}),
            ),
        )
        .await;
        assert_eq!(patched.status(), StatusCode::OK);
        let pv: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(patched.into_body(), 65536)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(pv["mode"], "enforce");
        assert!(pv["rpm"].is_null());
        assert_eq!(pv["tpd"], 500000);

        // 4. Bind to group -> delete rejected with 409.
        let bound = handle_admin_update_limit_bindings(
            State(state.clone()),
            auth_req(
                "PUT",
                "/admin/limit-policies/bindings",
                json!({"group_bindings": {"dev": "trial"}, "default_policy": "light"}),
            ),
        )
        .await;
        assert_eq!(bound.status(), StatusCode::OK);

        let del_blocked = handle_admin_delete_limit_policy(
            State(state.clone()),
            axum::extract::Path("trial".to_string()),
            auth_req("DELETE", "/admin/limit-policies/trial", json!({})),
        )
        .await;
        assert_eq!(del_blocked.status(), StatusCode::CONFLICT);

        // 5. Unbind -> delete succeeds.
        let unbound = handle_admin_update_limit_bindings(
            State(state.clone()),
            auth_req(
                "PUT",
                "/admin/limit-policies/bindings",
                json!({"group_bindings": {"dev": null}}),
            ),
        )
        .await;
        assert_eq!(unbound.status(), StatusCode::OK);

        let del_ok = handle_admin_delete_limit_policy(
            State(state.clone()),
            axum::extract::Path("trial".to_string()),
            auth_req("DELETE", "/admin/limit-policies/trial", json!({})),
        )
        .await;
        assert_eq!(del_ok.status(), StatusCode::OK);

        // 6. Negative rpm rejected with 400.
        let neg = handle_admin_create_limit_policy(
            State(state.clone()),
            auth_req(
                "POST",
                "/admin/limit-policies",
                json!({"name": "bad-neg", "rpm": -5}),
            ),
        )
        .await;
        assert_eq!(neg.status(), StatusCode::BAD_REQUEST);

        // 7. Reserved policy name rejected with 400.
        let reserved = handle_admin_create_limit_policy(
            State(state.clone()),
            auth_req("POST", "/admin/limit-policies", json!({"name": "bindings"})),
        )
        .await;
        assert_eq!(reserved.status(), StatusCode::BAD_REQUEST);

        // 8. Omitted team_bindings.limit_policy rejected with 400 (does not wipe policies).
        let omitted = handle_admin_update_limit_bindings(
            State(state.clone()),
            auth_req(
                "PUT",
                "/admin/limit-policies/bindings",
                json!({"team_bindings": {"team_ids": ["alice"]}}),
            ),
        )
        .await;
        assert_eq!(omitted.status(), StatusCode::BAD_REQUEST);
    }
}
