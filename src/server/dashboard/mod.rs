//! The control plane's dashboard API: two read-only endpoints that query usage
//! records and aggregate them into the sections the CP renders.
//!
//! The wire types live here rather than in a sibling module so the submodules
//! that build them can construct them directly — a private field is visible to
//! descendants of the defining module, not to its siblings.

mod behavior;
mod cost;
mod sections;

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{Response, StatusCode};
use chrono::{Duration as ChronoDuration, Local, NaiveDateTime};

use crate::database::{UsageRecord as DashboardUsageRecord, UsageRecordPage, UsageRecordQuery};

use super::AppState;

use behavior::{BEHAVIOR_BASELINE_DAYS, build_behavior_section};
use cost::{build_cost_section_with_prev_cost, previous_actual_cost_from_totals};
use sections::*;

#[derive(Debug, Clone)]
enum DashboardBucket {
    FiveMinutes,
    Hour,
    Day,
}

#[derive(Debug, Clone)]
struct DashboardWindow {
    range: String,
    bucket: DashboardBucket,
    current_start: NaiveDateTime,
    current_end: NaiveDateTime,
    previous_start: NaiveDateTime,
    previous_end: NaiveDateTime,
}

#[derive(Debug, Clone, serde::Serialize)]
struct DashboardRecordCursor {
    id: i64,
    timestamp: String,
}

#[derive(Debug, Clone, serde::Serialize)]
struct DashboardFilterOptions {
    groups: Vec<String>,
    teams: Vec<String>,
    models: Vec<String>,
    routers: Vec<String>,
    channels: Vec<String>,
    clients: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
struct DashboardOverviewDelta {
    total_requests: f64,
    total_tokens: f64,
    avg_latency_ms: f64,
    success_rate: f64,
}

#[derive(Debug, Clone, serde::Serialize)]
struct DashboardOverview {
    total_requests: i64,
    total_tokens: i64,
    input_tokens: i64,
    output_tokens: i64,
    cache_read_tokens: i64,
    cache_write_tokens: i64,
    cache_hit_rate: f64,
    avg_latency_ms: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    ttft_p50_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    total_latency_p50_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    decode_tps: Option<f64>,
    success_rate: f64,
    delta: DashboardOverviewDelta,
}

#[derive(Debug, Clone, serde::Serialize)]
struct DashboardTrendPoint {
    bucket: String,
    label: String,
    requests: i64,
    error_count: i64,
    input_tokens: i64,
    output_tokens: i64,
    cache_read_tokens: i64,
    cache_write_tokens: i64,
    total_tokens: i64,
    error_rate: f64,
    avg_latency_ms: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    ttft_p50_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    decode_tps: Option<f64>,
    success_rate: f64,
}

#[derive(Debug, Clone, serde::Serialize)]
struct DashboardTrendSection {
    unit: String,
    points: Vec<DashboardTrendPoint>,
}

#[derive(Debug, Clone, serde::Serialize)]
struct DashboardTeamLeaderboardItem {
    team_id: String,
    total_requests: i64,
    total_tokens: i64,
}

#[derive(Debug, Clone, serde::Serialize)]
struct DashboardTeamModelUsageItem {
    team_id: String,
    model: String,
    total_requests: i64,
    total_tokens: i64,
}

#[derive(Debug, Clone, serde::Serialize)]
struct DashboardTeamUsageSection {
    leaderboard: Vec<DashboardTeamLeaderboardItem>,
    model_usage: Vec<DashboardTeamModelUsageItem>,
}

#[derive(Debug, Clone, serde::Serialize)]
struct DashboardChannelLatencyItem {
    channel: String,
    total_requests: i64,
    avg_latency_ms: f64,
    p95_latency_ms: f64,
}

#[derive(Debug, Clone, serde::Serialize)]
struct DashboardSystemReliabilitySection {
    error_rate_trend: Vec<DashboardTrendPoint>,
    channel_latency: Vec<DashboardChannelLatencyItem>,
}

#[derive(Debug, Clone, serde::Serialize)]
struct DashboardPerformanceItem {
    channel: String,
    model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    upstream_model: Option<String>,
    requests: i64,
    errors: i64,
    error_rate: f64,
    input_tokens: i64,
    output_tokens: i64,
    cache_read_tokens: i64,
    cache_write_tokens: i64,
    cache_hit_rate: f64,
    latency_p50_ms: f64,
    latency_p95_ms: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    ttft_p50_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ttft_p95_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    total_p50_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    total_p95_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    decode_tps: Option<f64>,
    stream_output_tokens: i64,
    stream_decode_ms: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    cost: Option<f64>,
    sample_record_id: i64,
}

#[derive(Debug, Clone, serde::Serialize)]
struct DashboardErrorCodeCount {
    status_code: i64,
    count: i64,
}

#[derive(Debug, Clone, serde::Serialize)]
struct DashboardErrorCauseItem {
    status_code: i64,
    channel: String,
    model: String,
    reason: String,
    count: i64,
    sample_record_id: i64,
}

#[derive(Debug, Clone, serde::Serialize)]
struct DashboardErrorBreakdownSection {
    total_errors: i64,
    by_status_code: Vec<DashboardErrorCodeCount>,
    top_causes: Vec<DashboardErrorCauseItem>,
}

#[derive(Debug, Clone, serde::Serialize)]
struct DashboardShareItem {
    name: String,
    requests: i64,
    total_tokens: i64,
    percentage: f64,
}

#[derive(Debug, Clone, serde::Serialize)]
struct DashboardModelRouterSection {
    model_share: Vec<DashboardShareItem>,
    router_summary: Vec<DashboardShareItem>,
    channel_summary: Vec<DashboardShareItem>,
}

// --- Cost section (present only when `pricing` is configured) ---

#[derive(Debug, Clone, serde::Serialize)]
struct DashboardCostMemberItem {
    /// User identity (wire `team_id`).
    id: String,
    /// The user's team (wire `group`), if any.
    group: Option<String>,
    actual_cost: f64,
    reference_cost: f64,
}

#[derive(Debug, Clone, serde::Serialize)]
struct DashboardCostModelItem {
    name: String,
    actual_cost: f64,
    reference_cost: f64,
}

#[derive(Debug, Clone, serde::Serialize)]
struct DashboardSubscriptionItem {
    /// Name of the subscription pricing rule.
    name: String,
    monthly_fee: f64,
    /// Fee accrued over this window (monthly_fee prorated by window duration).
    accrued_fee: f64,
    /// Total tokens (in + out + cache) used on this rule this window.
    tokens_used: f64,
    /// Included quota prorated to this window (0 when the rule has no quota).
    quota_tokens: f64,
    /// tokens_used / quota_tokens (0 when no quota set). >1 = over quota.
    utilization: f64,
    /// Accrued fee left unallocated because the rule had no traffic (pure waste).
    idle_fee: f64,
}

#[derive(Debug, Clone, serde::Serialize)]
struct DashboardCostSection {
    currency: String,
    /// Real money out the door: PAYG reference cost + accrued subscription fees.
    actual_cost: f64,
    /// What all traffic would cost at standard PAYG list rates.
    reference_cost: f64,
    /// Percent change in actual_cost vs the previous window.
    delta_actual_cost: f64,
    /// 1 - actual/reference (how much cheaper than list PAYG). 0 if no reference.
    effective_discount: f64,
    /// Estimated savings from prompt cache hits under PAYG rules.
    cache_saved_estimate: f64,
    /// Window duration in seconds (used for 30d run-rate projection).
    window_secs: f64,
    by_member: Vec<DashboardCostMemberItem>,
    by_model: Vec<DashboardCostModelItem>,
    subscriptions: Vec<DashboardSubscriptionItem>,
}

// --- Behavior section (present only when `profiling.enabled`) ---

/// One tripped detection signal for a member, with the evidence that tripped it
/// and a suggested (never auto-applied) governance action.
#[derive(Debug, Clone, serde::Serialize)]
struct DashboardBehaviorFlag {
    /// One of: repeat_rate, rate_spike, error_storm, output_zero, spend_spike, off_hours.
    signal: String,
    /// warning | critical.
    severity: String,
    /// The metric value that tripped the flag.
    value: f64,
    /// The configured threshold it exceeded.
    threshold: f64,
    /// Human-readable evidence (counts, z-scores) — no prompt content.
    detail: String,
    /// observe | rate_limit | disable — a suggestion for the operator to confirm.
    suggested_action: String,
}

/// A member's raw behavior metrics over the window (the numbers the flags read).
#[derive(Debug, Clone, serde::Serialize)]
struct DashboardBehaviorProfile {
    requests: i64,
    repeat_rate: f64,
    error_ratio: f64,
    output_zero_ratio: f64,
    night_ratio: f64,
    /// Request-rate z-score vs the member's own rolling baseline (None if the
    /// baseline is too sparse to be meaningful).
    #[serde(skip_serializing_if = "Option::is_none")]
    rate_z: Option<f64>,
    /// Reference-cost z-score vs baseline (None without pricing or baseline).
    #[serde(skip_serializing_if = "Option::is_none")]
    spend_z: Option<f64>,
    /// Window reference cost (None when pricing is not configured).
    #[serde(skip_serializing_if = "Option::is_none")]
    reference_cost: Option<f64>,
}

/// A flagged member: their profile plus the signals that tripped, ranked by
/// severity in the section.
#[derive(Debug, Clone, serde::Serialize)]
struct DashboardBehaviorMember {
    /// User identity (wire `team_id`).
    id: String,
    /// The user's team (wire `group`), if any.
    group: Option<String>,
    /// Highest severity across this member's flags.
    severity: String,
    /// Escalated suggested action across this member's flags.
    suggested_action: String,
    profile: DashboardBehaviorProfile,
    flags: Vec<DashboardBehaviorFlag>,
}

/// Read-time abuse/waste detection over the window. Present only when profiling
/// is enabled; members with no flags are omitted.
#[derive(Debug, Clone, serde::Serialize)]
struct DashboardBehaviorSection {
    window_secs: f64,
    /// Members with enough samples this window to be judged.
    evaluated: usize,
    /// Of those, how many tripped at least one flag.
    flagged: usize,
    /// Flagged members only, most severe first.
    members: Vec<DashboardBehaviorMember>,
}

#[derive(Debug, Clone, serde::Serialize)]
struct DashboardTopologyNode {
    name: String,
    kind: String,
}

#[derive(Debug, Clone, serde::Serialize)]
struct DashboardTopologyLink {
    source: usize,
    target: usize,
    value: i64,
    total_tokens: i64,
}

#[derive(Debug, Clone, serde::Serialize)]
struct DashboardFlowSummary {
    team_id: String,
    router: String,
    channel: String,
    model: String,
    requests: i64,
    total_tokens: i64,
}

#[derive(Debug, Clone, serde::Serialize)]
struct DashboardTopologySection {
    nodes: Vec<DashboardTopologyNode>,
    links: Vec<DashboardTopologyLink>,
    flows: Vec<DashboardFlowSummary>,
    render_mode: String,
}

#[derive(Debug, Clone, serde::Serialize)]
struct DashboardRecordsMeta {
    total: usize,
    latest_cursor: Option<DashboardRecordCursor>,
}

#[derive(Debug, Clone, serde::Serialize)]
struct DashboardAnalyticsResponse {
    generated_at: String,
    range: String,
    filter_options: DashboardFilterOptions,
    overview: DashboardOverview,
    trend: DashboardTrendSection,
    topology: DashboardTopologySection,
    team_usage: DashboardTeamUsageSection,
    system_reliability: DashboardSystemReliabilitySection,
    model_router: DashboardModelRouterSection,
    client_usage: Vec<DashboardShareItem>,
    performance: Vec<DashboardPerformanceItem>,
    errors: DashboardErrorBreakdownSection,
    /// Cost breakdown. Present only when `pricing` is configured; omitted otherwise
    /// so the dashboard can hide cost views rather than show a misleading $0.
    #[serde(skip_serializing_if = "Option::is_none")]
    cost: Option<DashboardCostSection>,
    /// Behavior profiling / abuse detection. Present only when `profiling` is
    /// enabled; omitted otherwise so the dashboard hides governance views.
    #[serde(skip_serializing_if = "Option::is_none")]
    behavior: Option<DashboardBehaviorSection>,
    records_meta: DashboardRecordsMeta,
}

#[derive(Debug, Clone, serde::Serialize)]
struct DashboardRecordsResponse {
    data: Vec<DashboardUsageRecord>,
    total: usize,
    limit: usize,
    offset: usize,
    latest_cursor: Option<DashboardRecordCursor>,
    new_records: usize,
}

#[derive(Default)]
struct TrendAccumulator {
    label: String,
    requests: i64,
    input_tokens: i64,
    output_tokens: i64,
    cache_read_tokens: i64,
    cache_write_tokens: i64,
    error_count: i64,
    latency_sum: f64,
    latency_count: i64,
    ttft_values: Vec<f64>,
    stream_output_tokens: i64,
    stream_decode_ms: f64,
}

fn resolve_group_options(teams: &[crate::config::Team]) -> Vec<String> {
    let mut set = std::collections::BTreeSet::new();
    for t in teams {
        if let Some(g) = t.group.as_deref().map(str::trim).filter(|g| !g.is_empty()) {
            set.insert(g.to_string());
        }
    }
    set.into_iter().collect()
}

fn apply_group_filter(
    query: &mut UsageRecordQuery,
    params: &HashMap<String, String>,
    teams: &[crate::config::Team],
) {
    if let Some(group) = normalize_query_filter(params, "group") {
        let ids: Vec<String> = teams
            .iter()
            .filter(|t| t.group.as_deref().map(str::trim) == Some(group.as_str()))
            .map(|t| t.id.clone())
            .collect();
        query.team_ids = Some(ids);
    }
}

pub(super) async fn dashboard_analytics_api_handler(
    State(state): State<Arc<AppState>>,
    axum::extract::Query(params): axum::extract::Query<HashMap<String, String>>,
) -> Response<Body> {
    // Snapshot the config bits we need (cheap Arc clones) so we don't hold the
    // RwLock across the DB reads inside spawn_blocking.
    let (pricing_opt, profiling_opt, channels_arc, teams_arc) = {
        let config = state.config.read().unwrap();
        (
            config.pricing.clone(),
            config.profiling.clone(),
            config.channels.clone(),
            config.teams.clone(),
        )
    };
    let db = state.database.clone();

    let result =
        tokio::task::spawn_blocking(move || -> anyhow::Result<DashboardAnalyticsResponse> {
            let window = dashboard_window(params.get("range").map(String::as_str));
            let mut query =
                build_dashboard_usage_query(&params, window.current_start, window.current_end);
            let mut previous_query =
                build_dashboard_usage_query(&params, window.previous_start, window.previous_end);
            apply_group_filter(&mut query, &params, &teams_arc);
            apply_group_filter(&mut previous_query, &params, &teams_arc);

            let options_query = UsageRecordQuery {
                start_time: Some(format_dashboard_timestamp(window.current_start)),
                end_time: Some(format_dashboard_timestamp(window.current_end)),
                ..UsageRecordQuery::default()
            };

            let current_records = db.get_usage_records_for_analytics(&query)?;
            let previous = db.get_usage_aggregate(&previous_query)?;
            let options = db.get_filter_options(&options_query)?;
            let filter_options = DashboardFilterOptions {
                groups: resolve_group_options(&teams_arc),
                teams: options.teams,
                models: options.models,
                routers: options.routers,
                channels: options.channels,
                clients: options.clients,
            };

            let filtered = [
                "group",
                "team_id",
                "router",
                "channel",
                "model",
                "client",
                "status",
                "session_key",
            ]
            .iter()
            .any(|k| {
                params
                    .get(*k)
                    .map(|v| !v.trim().is_empty() && !v.eq_ignore_ascii_case("all"))
                    .unwrap_or(false)
            });
            let window_secs = (window.current_end - window.current_start).num_seconds() as f64;
            let cost = pricing_opt.as_ref().map(|pricing| {
                let prev_totals = db
                    .get_channel_model_token_totals(&previous_query)
                    .unwrap_or_default();
                let prev_actual = previous_actual_cost_from_totals(
                    &prev_totals,
                    pricing,
                    &channels_arc,
                    window_secs,
                    filtered,
                );
                build_cost_section_with_prev_cost(
                    &current_records,
                    prev_actual,
                    pricing,
                    &channels_arc,
                    &teams_arc,
                    window_secs,
                    filtered,
                )
            });
            let behavior = profiling_opt.filter(|p| p.enabled).map(|p| {
                let baseline_start =
                    window.current_start - ChronoDuration::days(BEHAVIOR_BASELINE_DAYS);
                let hour_floor = |t: NaiveDateTime| t.format("%Y-%m-%d %H:00:00").to_string();
                let baseline = db
                    .get_rollup_between(
                        &hour_floor(baseline_start),
                        &hour_floor(window.current_start),
                    )
                    .unwrap_or_default();
                build_behavior_section(
                    &current_records,
                    &baseline,
                    &p.thresholds,
                    &teams_arc,
                    pricing_opt.as_ref(),
                    &channels_arc,
                    &window,
                )
            });

            let trend = build_trend_section(&current_records, &window);
            let performance = build_performance_section(
                &current_records,
                pricing_opt.as_ref(),
                &channels_arc,
                window_secs,
                filtered,
            );
            let errors = build_error_breakdown_section(&current_records);

            Ok(DashboardAnalyticsResponse {
                generated_at: format_dashboard_timestamp(Local::now().naive_local()),
                range: window.range,
                filter_options,
                overview: build_overview(&current_records, &previous),
                topology: build_topology_section(&current_records),
                team_usage: build_team_usage_section(&current_records),
                system_reliability: build_system_reliability_section(&current_records, &trend),
                model_router: build_model_router_section(&current_records),
                client_usage: build_client_usage_section(&current_records),
                performance,
                errors,
                cost,
                behavior,
                records_meta: DashboardRecordsMeta {
                    total: current_records.len(),
                    latest_cursor: latest_cursor(&current_records),
                },
                trend,
            })
        })
        .await;

    match result {
        Ok(Ok(response)) => Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::to_string(&response).unwrap_or_default(),
            ))
            .unwrap(),
        Ok(Err(err)) => {
            tracing::error!("Dashboard analytics error: {err}");
            Response::builder()
                .status(StatusCode::INTERNAL_SERVER_ERROR)
                .header("content-type", "application/json")
                .body(Body::from(r#"{"error":"internal server error"}"#))
                .unwrap()
        }
        Err(join_err) => {
            tracing::error!("Dashboard analytics task error: {join_err}");
            Response::builder()
                .status(StatusCode::INTERNAL_SERVER_ERROR)
                .header("content-type", "application/json")
                .body(Body::from(r#"{"error":"internal server error"}"#))
                .unwrap()
        }
    }
}

pub(super) async fn dashboard_records_api_handler(
    State(state): State<Arc<AppState>>,
    axum::extract::Query(params): axum::extract::Query<HashMap<String, String>>,
) -> Response<Body> {
    let teams_arc = state.config.read().unwrap().teams.clone();
    let db = state.database.clone();

    let result = tokio::task::spawn_blocking(move || {
        let window = dashboard_window(params.get("range").map(String::as_str));
        let mut query =
            build_dashboard_usage_query(&params, window.current_start, window.current_end);
        apply_group_filter(&mut query, &params, &teams_arc);
        let limit = params
            .get("limit")
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(20)
            .min(100);
        let offset = params
            .get("offset")
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(0);
        let since_timestamp = params.get("since_timestamp").map(String::as_str);
        let since_id = params
            .get("since_id")
            .and_then(|value| value.parse::<i64>().ok());

        db.get_usage_records_page(
            &query,
            limit as i64,
            offset as i64,
            since_timestamp,
            since_id,
        )
        .map(|page| (page, limit, offset))
    })
    .await;

    match result {
        Ok(Ok((
            UsageRecordPage {
                records,
                total,
                new_records,
                latest_cursor,
            },
            limit,
            offset,
        ))) => {
            let payload = DashboardRecordsResponse {
                data: records,
                total: total as usize,
                limit,
                offset,
                latest_cursor: latest_cursor
                    .map(|(id, timestamp)| DashboardRecordCursor { id, timestamp }),
                new_records: new_records as usize,
            };

            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_string(&payload).unwrap_or_default(),
                ))
                .unwrap()
        }
        Ok(Err(err)) => {
            tracing::error!("Dashboard records error: {err}");
            Response::builder()
                .status(StatusCode::INTERNAL_SERVER_ERROR)
                .header("content-type", "application/json")
                .body(Body::from(r#"{"error":"internal server error"}"#))
                .unwrap()
        }
        Err(join_err) => {
            tracing::error!("Dashboard records task error: {join_err}");
            Response::builder()
                .status(StatusCode::INTERNAL_SERVER_ERROR)
                .header("content-type", "application/json")
                .body(Body::from(r#"{"error":"internal server error"}"#))
                .unwrap()
        }
    }
}

pub(super) async fn dashboard_record_detail_api_handler(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Response<Body> {
    let db = state.database.clone();
    let result = tokio::task::spawn_blocking(move || db.get_usage_record_by_id(id)).await;

    match result {
        Ok(Ok(Some(record))) => Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::to_string(&record).unwrap_or_default(),
            ))
            .unwrap(),
        Ok(Ok(None)) => Response::builder()
            .status(StatusCode::NOT_FOUND)
            .header("content-type", "application/json")
            .body(Body::from(r#"{"error":"record not found"}"#))
            .unwrap(),
        Ok(Err(err)) => {
            tracing::error!("Dashboard record detail error: {err}");
            Response::builder()
                .status(StatusCode::INTERNAL_SERVER_ERROR)
                .header("content-type", "application/json")
                .body(Body::from(r#"{"error":"internal server error"}"#))
                .unwrap()
        }
        Err(join_err) => {
            tracing::error!("Dashboard record detail task error: {join_err}");
            Response::builder()
                .status(StatusCode::INTERNAL_SERVER_ERROR)
                .header("content-type", "application/json")
                .body(Body::from(r#"{"error":"internal server error"}"#))
                .unwrap()
        }
    }
}
