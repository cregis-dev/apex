use chrono::{Duration as ChronoDuration, Local, NaiveDateTime, Timelike};
use std::collections::{BTreeMap, HashMap};

use crate::config::Channel;
use crate::database::{UsageAggregate, UsageRecord as DashboardUsageRecord, UsageRecordQuery};

use super::cost::reference_cost_of;
use super::*;

pub(super) fn dashboard_window(range: Option<&str>) -> DashboardWindow {
    let now = Local::now().naive_local();
    let (range_key, bucket, duration) = match range.unwrap_or("24h") {
        "1h" => ("1h", DashboardBucket::FiveMinutes, ChronoDuration::hours(1)),
        "7d" => ("7d", DashboardBucket::Day, ChronoDuration::days(7)),
        "30d" => ("30d", DashboardBucket::Day, ChronoDuration::days(30)),
        _ => ("24h", DashboardBucket::Hour, ChronoDuration::hours(24)),
    };
    let current_start = now - duration;
    let previous_end = current_start - ChronoDuration::seconds(1);
    let previous_start = previous_end - duration + ChronoDuration::seconds(1);

    DashboardWindow {
        range: range_key.to_string(),
        bucket,
        current_start,
        current_end: now,
        previous_start,
        previous_end,
    }
}

pub(super) fn format_dashboard_timestamp(value: NaiveDateTime) -> String {
    value.format("%Y-%m-%d %H:%M:%S").to_string()
}

pub(super) fn parse_dashboard_timestamp(value: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S"))
        .ok()
}

pub(super) fn normalize_query_filter(
    params: &HashMap<String, String>,
    key: &str,
) -> Option<String> {
    params
        .get(key)
        .map(|value| value.trim())
        .filter(|value| !value.is_empty() && *value != "all")
        .map(str::to_string)
}

pub(super) fn build_dashboard_usage_query(
    params: &HashMap<String, String>,
    start: NaiveDateTime,
    end: NaiveDateTime,
) -> UsageRecordQuery {
    UsageRecordQuery {
        team_id: normalize_query_filter(params, "team_id"),
        team_ids: None,
        router: normalize_query_filter(params, "router"),
        channel: normalize_query_filter(params, "channel"),
        model: normalize_query_filter(params, "model"),
        status: normalize_query_filter(params, "status"),
        client: normalize_query_filter(params, "client"),
        session_key: normalize_query_filter(params, "session_key"),
        start_time: Some(format_dashboard_timestamp(start)),
        end_time: Some(format_dashboard_timestamp(end)),
    }
}

pub(super) fn usage_record_total_tokens(record: &DashboardUsageRecord) -> i64 {
    record.input_tokens.max(0)
        + record.output_tokens.max(0)
        + record.cache_read_tokens.max(0)
        + record.cache_write_tokens.max(0)
}

pub(super) fn record_decode_sample(record: &DashboardUsageRecord) -> Option<(i64, f64)> {
    if !record.is_stream || record.output_tokens < 2 {
        return None;
    }
    let ttft = record.ttft_ms.filter(|v| v.is_finite())?;
    let total = record.total_latency_ms.filter(|v| v.is_finite())?;
    let decode_ms = total - ttft;
    if decode_ms < 20.0 {
        return None;
    }
    Some((record.output_tokens, decode_ms))
}

pub(super) fn cache_hit_rate(input_tokens: i64, cache_read_tokens: i64) -> f64 {
    let inp = input_tokens.max(0);
    let cr = cache_read_tokens.max(0);
    let denom = inp + cr;
    if denom > 0 {
        (cr as f64 / denom as f64) * 100.0
    } else {
        0.0
    }
}

pub(super) fn usage_record_is_error(record: &DashboardUsageRecord) -> bool {
    matches!(record.status.as_str(), "error" | "fallback_error")
}

pub(super) fn percent_change(current: f64, previous: f64) -> f64 {
    if previous.abs() < f64::EPSILON {
        return if current.abs() < f64::EPSILON {
            0.0
        } else {
            100.0
        };
    }

    ((current - previous) / previous) * 100.0
}

pub(super) fn percentile(values: &mut [f64], percentile: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }

    values.sort_by(f64::total_cmp);
    let rank = ((values.len() - 1) as f64 * percentile.clamp(0.0, 1.0)).floor() as usize;
    values.get(rank).copied().unwrap_or(0.0)
}

pub(super) fn build_overview(
    current_records: &[DashboardUsageRecord],
    previous: &UsageAggregate,
) -> DashboardOverview {
    let total_requests = current_records.len() as i64;
    let input_tokens: i64 = current_records
        .iter()
        .map(|record| record.input_tokens.max(0))
        .sum();
    let output_tokens: i64 = current_records
        .iter()
        .map(|record| record.output_tokens.max(0))
        .sum();
    let cache_read_tokens: i64 = current_records
        .iter()
        .map(|record| record.cache_read_tokens.max(0))
        .sum();
    let cache_write_tokens: i64 = current_records
        .iter()
        .map(|record| record.cache_write_tokens.max(0))
        .sum();
    let total_tokens = input_tokens + output_tokens + cache_read_tokens + cache_write_tokens;
    let current_errors = current_records
        .iter()
        .filter(|record| usage_record_is_error(record))
        .count();
    let success_rate = if total_requests > 0 {
        ((total_requests - current_errors as i64) as f64 / total_requests as f64) * 100.0
    } else {
        0.0
    };
    let avg_latency_ms = {
        let latencies = current_records
            .iter()
            .filter_map(|record| record.latency_ms)
            .filter(|latency| latency.is_finite())
            .collect::<Vec<_>>();
        if latencies.is_empty() {
            0.0
        } else {
            latencies.iter().sum::<f64>() / latencies.len() as f64
        }
    };
    let mut ttft_vals: Vec<f64> = current_records
        .iter()
        .filter_map(|r| r.ttft_ms)
        .filter(|v| v.is_finite())
        .collect();
    let ttft_p50_ms = if ttft_vals.is_empty() {
        None
    } else {
        Some(percentile(&mut ttft_vals, 0.50))
    };
    let mut total_lat_vals: Vec<f64> = current_records
        .iter()
        .filter_map(|r| r.total_latency_ms)
        .filter(|v| v.is_finite())
        .collect();
    let total_latency_p50_ms = if total_lat_vals.is_empty() {
        None
    } else {
        Some(percentile(&mut total_lat_vals, 0.50))
    };
    let (stream_out, stream_decode_ms) = current_records
        .iter()
        .filter_map(record_decode_sample)
        .fold((0i64, 0.0f64), |(o, d), (ro, rd)| (o + ro, d + rd));
    let decode_tps = if stream_decode_ms > 0.0 {
        Some(stream_out as f64 / (stream_decode_ms / 1000.0))
    } else {
        None
    };

    let previous_requests = previous.requests as f64;
    let previous_tokens = previous.total_tokens as f64;
    let previous_latency = previous.avg_latency_ms;
    let previous_errors = previous.error_count as f64;
    let previous_success_rate = if previous_requests > 0.0 {
        ((previous_requests - previous_errors) / previous_requests) * 100.0
    } else {
        0.0
    };

    DashboardOverview {
        total_requests,
        total_tokens,
        input_tokens,
        output_tokens,
        cache_read_tokens,
        cache_write_tokens,
        cache_hit_rate: cache_hit_rate(input_tokens, cache_read_tokens),
        avg_latency_ms,
        ttft_p50_ms,
        total_latency_p50_ms,
        decode_tps,
        success_rate,
        delta: DashboardOverviewDelta {
            total_requests: percent_change(total_requests as f64, previous_requests),
            total_tokens: percent_change(total_tokens as f64, previous_tokens),
            avg_latency_ms: percent_change(avg_latency_ms, previous_latency),
            success_rate: percent_change(success_rate, previous_success_rate),
        },
    }
}

pub(super) fn bucket_key(bucket: &DashboardBucket, timestamp: NaiveDateTime) -> String {
    match bucket {
        DashboardBucket::FiveMinutes => {
            let minute = (timestamp.minute() / 5) * 5;
            format!(
                "{} {:02}:{:02}:00",
                timestamp.format("%Y-%m-%d"),
                timestamp.hour(),
                minute
            )
        }
        DashboardBucket::Hour => timestamp.format("%Y-%m-%d %H:00:00").to_string(),
        DashboardBucket::Day => timestamp.format("%Y-%m-%d").to_string(),
    }
}

pub(super) fn bucket_label(bucket: &DashboardBucket, timestamp: NaiveDateTime) -> String {
    match bucket {
        DashboardBucket::FiveMinutes => {
            let minute = (timestamp.minute() / 5) * 5;
            format!("{:02}:{:02}", timestamp.hour(), minute)
        }
        DashboardBucket::Hour => timestamp.format("%H:%M").to_string(),
        DashboardBucket::Day => timestamp.format("%m-%d").to_string(),
    }
}

pub(super) fn iter_bucket_points(window: &DashboardWindow) -> Vec<(String, String)> {
    let mut current = window.current_start;
    let step = match window.bucket {
        DashboardBucket::FiveMinutes => ChronoDuration::minutes(5),
        DashboardBucket::Hour => ChronoDuration::hours(1),
        DashboardBucket::Day => ChronoDuration::days(1),
    };
    let mut items = Vec::new();
    let mut seen = std::collections::HashSet::new();

    while current <= window.current_end {
        let key = bucket_key(&window.bucket, current);
        if seen.insert(key.clone()) {
            items.push((key, bucket_label(&window.bucket, current)));
        }
        current += step;
    }

    items
}

pub(super) fn build_trend_section(
    current_records: &[DashboardUsageRecord],
    window: &DashboardWindow,
) -> DashboardTrendSection {
    let mut buckets = BTreeMap::new();
    for (key, label) in iter_bucket_points(window) {
        buckets.insert(
            key,
            TrendAccumulator {
                label,
                ..TrendAccumulator::default()
            },
        );
    }

    for record in current_records {
        let Some(timestamp) = parse_dashboard_timestamp(&record.timestamp) else {
            continue;
        };
        let key = bucket_key(&window.bucket, timestamp);
        let entry = buckets.entry(key).or_insert_with(|| TrendAccumulator {
            label: bucket_label(&window.bucket, timestamp),
            ..TrendAccumulator::default()
        });
        entry.requests += 1;
        entry.input_tokens += record.input_tokens.max(0);
        entry.output_tokens += record.output_tokens.max(0);
        entry.cache_read_tokens += record.cache_read_tokens.max(0);
        entry.cache_write_tokens += record.cache_write_tokens.max(0);
        if usage_record_is_error(record) {
            entry.error_count += 1;
        }
        if let Some(latency) = record.latency_ms.filter(|latency| latency.is_finite()) {
            entry.latency_sum += latency;
            entry.latency_count += 1;
        }
        if let Some(ttft) = record.ttft_ms.filter(|v| v.is_finite()) {
            entry.ttft_values.push(ttft);
        }
        if let Some((out_tok, dec_ms)) = record_decode_sample(record) {
            entry.stream_output_tokens += out_tok;
            entry.stream_decode_ms += dec_ms;
        }
    }

    let points = buckets
        .into_iter()
        .map(|(bucket, mut item)| {
            let total_tokens = item.input_tokens
                + item.output_tokens
                + item.cache_read_tokens
                + item.cache_write_tokens;
            let error_rate = if item.requests > 0 {
                (item.error_count as f64 / item.requests as f64) * 100.0
            } else {
                0.0
            };
            let avg_latency_ms = if item.latency_count > 0 {
                item.latency_sum / item.latency_count as f64
            } else {
                0.0
            };
            let ttft_p50_ms = if item.ttft_values.is_empty() {
                None
            } else {
                Some(percentile(&mut item.ttft_values, 0.50))
            };
            let decode_tps = if item.stream_decode_ms > 0.0 {
                Some(item.stream_output_tokens as f64 / (item.stream_decode_ms / 1000.0))
            } else {
                None
            };

            DashboardTrendPoint {
                bucket,
                label: item.label,
                requests: item.requests,
                error_count: item.error_count,
                input_tokens: item.input_tokens,
                output_tokens: item.output_tokens,
                cache_read_tokens: item.cache_read_tokens,
                cache_write_tokens: item.cache_write_tokens,
                total_tokens,
                error_rate,
                avg_latency_ms,
                ttft_p50_ms,
                decode_tps,
                success_rate: if item.requests > 0 {
                    100.0 - error_rate
                } else {
                    0.0
                },
            }
        })
        .collect();

    DashboardTrendSection {
        unit: match window.bucket {
            DashboardBucket::FiveMinutes => "5m".to_string(),
            DashboardBucket::Hour => "hour".to_string(),
            DashboardBucket::Day => "day".to_string(),
        },
        points,
    }
}

pub(super) fn build_team_usage_section(
    records: &[DashboardUsageRecord],
) -> DashboardTeamUsageSection {
    let mut team_totals: HashMap<String, (i64, i64)> = HashMap::new();
    let mut team_model: HashMap<(String, String), (i64, i64)> = HashMap::new();

    for record in records {
        let total_tokens = usage_record_total_tokens(record);
        let team_entry = team_totals.entry(record.team_id.clone()).or_insert((0, 0));
        team_entry.0 += 1;
        team_entry.1 += total_tokens;

        let model_entry = team_model
            .entry((record.team_id.clone(), record.model.clone()))
            .or_insert((0, 0));
        model_entry.0 += 1;
        model_entry.1 += total_tokens;
    }

    let mut leaderboard = team_totals
        .into_iter()
        .map(
            |(team_id, (total_requests, total_tokens))| DashboardTeamLeaderboardItem {
                team_id,
                total_requests,
                total_tokens,
            },
        )
        .collect::<Vec<_>>();
    leaderboard.sort_by(|left, right| {
        right
            .total_tokens
            .cmp(&left.total_tokens)
            .then_with(|| right.total_requests.cmp(&left.total_requests))
    });
    leaderboard.truncate(10);

    let mut model_usage = team_model
        .into_iter()
        .map(
            |((team_id, model), (total_requests, total_tokens))| DashboardTeamModelUsageItem {
                team_id,
                model,
                total_requests,
                total_tokens,
            },
        )
        .collect::<Vec<_>>();
    model_usage.sort_by(|left, right| {
        left.team_id
            .cmp(&right.team_id)
            .then_with(|| right.total_tokens.cmp(&left.total_tokens))
    });

    DashboardTeamUsageSection {
        leaderboard,
        model_usage,
    }
}

pub(super) fn build_system_reliability_section(
    records: &[DashboardUsageRecord],
    trend: &DashboardTrendSection,
) -> DashboardSystemReliabilitySection {
    let mut channel_latency: HashMap<String, Vec<f64>> = HashMap::new();

    for record in records {
        if let Some(latency) = record.latency_ms.filter(|latency| latency.is_finite()) {
            channel_latency
                .entry(record.final_channel.clone())
                .or_default()
                .push(latency);
        }
    }

    let mut channel_items = channel_latency
        .into_iter()
        .map(|(channel, mut latencies)| {
            let total_requests = latencies.len() as i64;
            let avg_latency_ms = if latencies.is_empty() {
                0.0
            } else {
                latencies.iter().sum::<f64>() / latencies.len() as f64
            };
            let p95_latency_ms = percentile(&mut latencies, 0.95);
            DashboardChannelLatencyItem {
                channel,
                total_requests,
                avg_latency_ms,
                p95_latency_ms,
            }
        })
        .collect::<Vec<_>>();
    channel_items.sort_by(|left, right| {
        right
            .avg_latency_ms
            .total_cmp(&left.avg_latency_ms)
            .then_with(|| left.channel.cmp(&right.channel))
    });

    DashboardSystemReliabilitySection {
        error_rate_trend: trend.points.clone(),
        channel_latency: channel_items,
    }
}

/// Per-client (tool) usage breakdown. Records without a detected client are
/// bucketed under "Unknown" (e.g. failed requests, tools that send no UA).
pub(super) fn build_client_usage_section(
    records: &[DashboardUsageRecord],
) -> Vec<DashboardShareItem> {
    let total_requests = records.len() as f64;
    let mut map: HashMap<String, (i64, i64)> = HashMap::new();
    for record in records {
        let total_tokens = usage_record_total_tokens(record);
        let key = record
            .client
            .clone()
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| "Unknown".to_string());
        map.entry(key)
            .and_modify(|entry| {
                entry.0 += 1;
                entry.1 += total_tokens;
            })
            .or_insert((1, total_tokens));
    }

    let mut items = map
        .into_iter()
        .map(|(name, (requests, total_tokens))| DashboardShareItem {
            name,
            requests,
            total_tokens,
            percentage: if total_requests > 0.0 {
                (requests as f64 / total_requests) * 100.0
            } else {
                0.0
            },
        })
        .collect::<Vec<_>>();
    items.sort_by_key(|item| std::cmp::Reverse(item.requests));
    items
}

pub(super) fn build_model_router_section(
    records: &[DashboardUsageRecord],
) -> DashboardModelRouterSection {
    let total_requests = records.len() as f64;
    let mut model_map: HashMap<String, (i64, i64)> = HashMap::new();
    let mut router_map: HashMap<String, (i64, i64)> = HashMap::new();
    let mut channel_map: HashMap<String, (i64, i64)> = HashMap::new();

    for record in records {
        let total_tokens = usage_record_total_tokens(record);
        model_map
            .entry(record.model.clone())
            .and_modify(|entry| {
                entry.0 += 1;
                entry.1 += total_tokens;
            })
            .or_insert((1, total_tokens));
        router_map
            .entry(record.router.clone())
            .and_modify(|entry| {
                entry.0 += 1;
                entry.1 += total_tokens;
            })
            .or_insert((1, total_tokens));
        channel_map
            .entry(record.final_channel.clone())
            .and_modify(|entry| {
                entry.0 += 1;
                entry.1 += total_tokens;
            })
            .or_insert((1, total_tokens));
    }

    let to_items = |map: HashMap<String, (i64, i64)>| {
        let mut items = map
            .into_iter()
            .map(|(name, (requests, total_tokens))| DashboardShareItem {
                name,
                requests,
                total_tokens,
                percentage: if total_requests > 0.0 {
                    (requests as f64 / total_requests) * 100.0
                } else {
                    0.0
                },
            })
            .collect::<Vec<_>>();
        items.sort_by_key(|item| std::cmp::Reverse(item.requests));
        items
    };

    DashboardModelRouterSection {
        model_share: to_items(model_map),
        router_summary: to_items(router_map),
        channel_summary: to_items(channel_map),
    }
}

pub(super) fn build_topology_section(records: &[DashboardUsageRecord]) -> DashboardTopologySection {
    let mut flow_map: HashMap<(String, String, String, String), (i64, i64)> = HashMap::new();
    for record in records {
        let key = (
            record.team_id.clone(),
            record.router.clone(),
            record.final_channel.clone(),
            record.model.clone(),
        );
        let total_tokens = usage_record_total_tokens(record);
        flow_map
            .entry(key)
            .and_modify(|entry| {
                entry.0 += 1;
                entry.1 += total_tokens;
            })
            .or_insert((1, total_tokens));
    }

    let mut flows = flow_map
        .into_iter()
        .map(
            |((team_id, router, channel, model), (requests, total_tokens))| DashboardFlowSummary {
                team_id,
                router,
                channel,
                model,
                requests,
                total_tokens,
            },
        )
        .collect::<Vec<_>>();
    flows.sort_by_key(|flow| std::cmp::Reverse(flow.requests));

    let mut nodes = Vec::new();
    let mut node_index: HashMap<(String, String), usize> = HashMap::new();
    let mut ensure_node = |name: &str, kind: &str| -> usize {
        let key = (kind.to_string(), name.to_string());
        if let Some(index) = node_index.get(&key) {
            return *index;
        }

        let index = nodes.len();
        nodes.push(DashboardTopologyNode {
            name: name.to_string(),
            kind: kind.to_string(),
        });
        node_index.insert(key, index);
        index
    };

    let mut link_values: HashMap<(usize, usize), (i64, i64)> = HashMap::new();
    for flow in &flows {
        let team_idx = ensure_node(&flow.team_id, "team");
        let router_idx = ensure_node(&flow.router, "router");
        let channel_idx = ensure_node(&flow.channel, "channel");
        let model_idx = ensure_node(&flow.model, "model");

        for pair in [
            (team_idx, router_idx),
            (router_idx, channel_idx),
            (channel_idx, model_idx),
        ] {
            link_values
                .entry(pair)
                .and_modify(|value| {
                    value.0 += flow.requests;
                    value.1 += flow.total_tokens;
                })
                .or_insert((flow.requests, flow.total_tokens));
        }
    }

    let links = link_values
        .into_iter()
        .map(
            |((source, target), (value, total_tokens))| DashboardTopologyLink {
                source,
                target,
                value,
                total_tokens,
            },
        )
        .collect::<Vec<_>>();

    DashboardTopologySection {
        nodes,
        links,
        flows,
        render_mode: "sankey".to_string(),
    }
}

pub(super) fn latest_cursor(records: &[DashboardUsageRecord]) -> Option<DashboardRecordCursor> {
    records.first().map(|record| DashboardRecordCursor {
        id: record.id,
        timestamp: record.timestamp.clone(),
    })
}

pub(super) fn build_performance_section(
    records: &[DashboardUsageRecord],
    pricing_opt: Option<&crate::config::Pricing>,
    channels: &[Channel],
    window_secs: f64,
    _filtered: bool,
) -> Vec<DashboardPerformanceItem> {
    let channel_rule: HashMap<&str, &str> = channels
        .iter()
        .filter_map(|ch| ch.pricing.as_deref().map(|r| (ch.name.as_str(), r)))
        .collect();
    let rules: HashMap<&str, &crate::config::PricingRule> = pricing_opt
        .map(|p| p.rules.iter().map(|r| (r.name.as_str(), r)).collect())
        .unwrap_or_default();
    let unit = pricing_opt.map(|p| p.unit).unwrap_or(1_000_000.0);
    let month_secs = 30.0 * 86_400.0;
    let window_fraction = window_secs.max(0.0) / month_secs;

    // Precompute subscription token totals for prorated allocation matching cost.rs
    let mut sub_tok_totals: HashMap<String, f64> = HashMap::new();
    if pricing_opt.is_some() {
        for rec in records {
            if let Some(rule) = channel_rule
                .get(rec.channel.as_str())
                .and_then(|name| rules.get(name).copied())
                && rule.is_subscription()
            {
                *sub_tok_totals.entry(rule.name.clone()).or_insert(0.0) +=
                    usage_record_total_tokens(rec) as f64;
            }
        }
    }

    struct PerfAcc {
        upstream_model: Option<String>,
        requests: i64,
        errors: i64,
        input_tokens: i64,
        output_tokens: i64,
        cache_read_tokens: i64,
        cache_write_tokens: i64,
        latencies: Vec<f64>,
        ttfts: Vec<f64>,
        totals: Vec<f64>,
        stream_output_tokens: i64,
        stream_decode_ms: f64,
        cost: f64,
        has_cost: bool,
        sample_record_id: i64,
    }

    let mut groups: HashMap<(String, String), PerfAcc> = HashMap::new();
    // `records` are ordered newest-first, so the first seen id/upstream_model is newest.
    for rec in records {
        let key = (rec.final_channel.clone(), rec.model.clone());
        let acc = groups.entry(key).or_insert_with(|| PerfAcc {
            upstream_model: None,
            requests: 0,
            errors: 0,
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            latencies: Vec::new(),
            ttfts: Vec::new(),
            totals: Vec::new(),
            stream_output_tokens: 0,
            stream_decode_ms: 0.0,
            cost: 0.0,
            has_cost: false,
            sample_record_id: rec.id,
        });
        if acc.upstream_model.is_none()
            && let Some(um) = rec.upstream_model.as_deref().filter(|s| !s.is_empty())
        {
            acc.upstream_model = Some(um.to_string());
        }
        acc.requests += 1;
        if usage_record_is_error(rec) {
            acc.errors += 1;
        }
        acc.input_tokens += rec.input_tokens.max(0);
        acc.output_tokens += rec.output_tokens.max(0);
        acc.cache_read_tokens += rec.cache_read_tokens.max(0);
        acc.cache_write_tokens += rec.cache_write_tokens.max(0);
        if let Some(v) = rec.latency_ms.filter(|v| v.is_finite()) {
            acc.latencies.push(v);
        }
        if let Some(v) = rec.ttft_ms.filter(|v| v.is_finite()) {
            acc.ttfts.push(v);
        }
        if let Some(v) = rec.total_latency_ms.filter(|v| v.is_finite()) {
            acc.totals.push(v);
        }
        if let Some((out_tok, dec_ms)) = record_decode_sample(rec) {
            acc.stream_output_tokens += out_tok;
            acc.stream_decode_ms += dec_ms;
        }
        if pricing_opt.is_some()
            && let Some(rule) = channel_rule
                .get(rec.channel.as_str())
                .and_then(|name| rules.get(name).copied())
        {
            acc.has_cost = true;
            if rule.is_subscription() {
                let total = sub_tok_totals.get(&rule.name).copied().unwrap_or(0.0);
                if total > 0.0 {
                    acc.cost += (rule.monthly_fee * window_fraction)
                        * (usage_record_total_tokens(rec) as f64 / total);
                }
            } else {
                acc.cost += reference_cost_of(rec, rule, unit);
            }
        }
    }

    let mut items: Vec<DashboardPerformanceItem> = groups
        .into_iter()
        .map(|((channel, model), mut acc)| {
            let error_rate = if acc.requests > 0 {
                (acc.errors as f64 / acc.requests as f64) * 100.0
            } else {
                0.0
            };
            let latency_p50_ms = percentile(&mut acc.latencies, 0.50);
            let latency_p95_ms = percentile(&mut acc.latencies, 0.95);
            let (ttft_p50_ms, ttft_p95_ms) = if acc.ttfts.is_empty() {
                (None, None)
            } else {
                (
                    Some(percentile(&mut acc.ttfts, 0.50)),
                    Some(percentile(&mut acc.ttfts, 0.95)),
                )
            };
            let (total_p50_ms, total_p95_ms) = if acc.totals.is_empty() {
                (None, None)
            } else {
                (
                    Some(percentile(&mut acc.totals, 0.50)),
                    Some(percentile(&mut acc.totals, 0.95)),
                )
            };
            let decode_tps = if acc.stream_decode_ms > 0.0 {
                Some(acc.stream_output_tokens as f64 / (acc.stream_decode_ms / 1000.0))
            } else {
                None
            };
            let cost = if pricing_opt.is_some() {
                Some(if acc.has_cost { acc.cost } else { 0.0 })
            } else {
                None
            };

            DashboardPerformanceItem {
                channel,
                model,
                upstream_model: acc.upstream_model,
                requests: acc.requests,
                errors: acc.errors,
                error_rate,
                input_tokens: acc.input_tokens,
                output_tokens: acc.output_tokens,
                cache_read_tokens: acc.cache_read_tokens,
                cache_write_tokens: acc.cache_write_tokens,
                cache_hit_rate: cache_hit_rate(acc.input_tokens, acc.cache_read_tokens),
                latency_p50_ms,
                latency_p95_ms,
                ttft_p50_ms,
                ttft_p95_ms,
                total_p50_ms,
                total_p95_ms,
                decode_tps,
                stream_output_tokens: acc.stream_output_tokens,
                stream_decode_ms: acc.stream_decode_ms,
                cost,
                sample_record_id: acc.sample_record_id,
            }
        })
        .collect();

    items.sort_by(|a, b| {
        b.requests
            .cmp(&a.requests)
            .then_with(|| a.channel.cmp(&b.channel))
            .then_with(|| a.model.cmp(&b.model))
    });
    items
}

fn strip_volatile_ids(input: &str) -> String {
    let mut out = Vec::new();
    for token in input.split_whitespace() {
        let trimmed = token.trim_matches(|c: char| matches!(c, ',' | ';' | ')' | '(' | '"' | '\''));
        let looks_like_id =
            trimmed.len() >= 16 && trimmed.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
        if looks_like_id {
            out.push("<id>");
        } else {
            out.push(token);
        }
    }
    let joined = out.join(" ");
    let max_chars = 140;
    if joined.chars().count() > max_chars {
        let mut s: String = joined.chars().take(max_chars - 1).collect();
        s.push('…');
        s
    } else {
        joined
    }
}

fn normalize_error_reason(record: &DashboardUsageRecord) -> String {
    if let Some(raw_body) = record.provider_error_body.as_deref().map(str::trim)
        && !raw_body.is_empty()
    {
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(raw_body) {
            let err_obj = json.get("error");
            let code = err_obj
                .and_then(|e| e.get("code"))
                .or_else(|| json.get("code"))
                .and_then(|v| {
                    v.as_str()
                        .map(str::to_string)
                        .or_else(|| v.as_i64().map(|n| n.to_string()))
                })
                .filter(|s| !s.is_empty());
            let msg = err_obj
                .and_then(|e| e.get("message").and_then(|v| v.as_str()))
                .or_else(|| json.get("message").and_then(|v| v.as_str()))
                .or_else(|| json.get("detail").and_then(|v| v.as_str()))
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if let Some(m) = msg {
                let combined = match code {
                    Some(c) => format!("{c}: {m}"),
                    None => m.to_string(),
                };
                return strip_volatile_ids(&combined);
            }
            if let Some(c) = code {
                return strip_volatile_ids(&c);
            }
        }
        return strip_volatile_ids(raw_body);
    }

    if let Some(msg) = record
        .error_message
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return strip_volatile_ids(msg);
    }

    "Unknown error".to_string()
}

pub(super) fn build_error_breakdown_section(
    records: &[DashboardUsageRecord],
) -> DashboardErrorBreakdownSection {
    let mut total_errors = 0i64;
    let mut by_code: HashMap<i64, i64> = HashMap::new();
    let mut by_cause: HashMap<(i64, String, String, String), (i64, i64)> = HashMap::new();

    for rec in records {
        if !usage_record_is_error(rec) {
            continue;
        }
        total_errors += 1;
        let code = rec.status_code.unwrap_or(0);
        *by_code.entry(code).or_insert(0) += 1;
        let reason = normalize_error_reason(rec);
        let key = (code, rec.final_channel.clone(), rec.model.clone(), reason);
        by_cause
            .entry(key)
            .and_modify(|(cnt, _)| *cnt += 1)
            .or_insert((1, rec.id));
    }

    let mut by_status_code: Vec<DashboardErrorCodeCount> = by_code
        .into_iter()
        .map(|(status_code, count)| DashboardErrorCodeCount { status_code, count })
        .collect();
    by_status_code.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| a.status_code.cmp(&b.status_code))
    });

    let mut top_causes: Vec<DashboardErrorCauseItem> = by_cause
        .into_iter()
        .map(
            |((status_code, channel, model, reason), (count, sample_record_id))| {
                DashboardErrorCauseItem {
                    status_code,
                    channel,
                    model,
                    reason,
                    count,
                    sample_record_id,
                }
            },
        )
        .collect();
    top_causes.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| a.status_code.cmp(&b.status_code))
    });
    top_causes.truncate(10);

    DashboardErrorBreakdownSection {
        total_errors,
        by_status_code,
        top_causes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topology_keeps_same_name_in_different_dimensions_separate() {
        let records = vec![DashboardUsageRecord {
            id: 1,
            timestamp: "2026-03-12 12:00:00".to_string(),
            request_id: Some("req-1".to_string()),
            team_id: "default".to_string(),
            router: "default".to_string(),
            matched_rule: Some("*".to_string()),
            final_channel: "openai".to_string(),
            channel: "openai".to_string(),
            model: "gpt-4o".to_string(),
            input_tokens: 10,
            output_tokens: 20,
            latency_ms: Some(100.0),
            fallback_triggered: false,
            status: "success".to_string(),
            status_code: Some(200),
            error_message: None,
            provider_trace_id: None,
            provider_error_body: None,
            client: None,
            user_agent: None,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            req_hash: None,
            session_key: None,
            is_stream: false,
            ttft_ms: None,
            total_latency_ms: None,
            upstream_model: None,
            protocol: None,
            endpoint: None,
            attempt_count: 1,
        }];

        let topology = build_topology_section(&records);
        let default_nodes = topology
            .nodes
            .iter()
            .filter(|node| node.name == "default")
            .collect::<Vec<_>>();

        assert_eq!(default_nodes.len(), 2);
        assert!(default_nodes.iter().any(|node| node.kind == "team"));
        assert!(default_nodes.iter().any(|node| node.kind == "router"));
    }

    #[test]
    fn topology_links_include_aggregated_total_tokens() {
        let records = vec![
            DashboardUsageRecord {
                id: 1,
                timestamp: "2026-03-12 12:00:00".to_string(),
                request_id: Some("req-1".to_string()),
                team_id: "team-alpha".to_string(),
                router: "default".to_string(),
                matched_rule: Some("*".to_string()),
                final_channel: "openai".to_string(),
                channel: "openai".to_string(),
                model: "gpt-4o".to_string(),
                input_tokens: 10,
                output_tokens: 20,
                latency_ms: Some(100.0),
                fallback_triggered: false,
                status: "success".to_string(),
                status_code: Some(200),
                error_message: None,
                provider_trace_id: None,
                provider_error_body: None,
                client: None,
                user_agent: None,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                req_hash: None,
                session_key: None,
                is_stream: false,
                ttft_ms: None,
                total_latency_ms: None,
                upstream_model: None,
                protocol: None,
                endpoint: None,
                attempt_count: 1,
            },
            DashboardUsageRecord {
                id: 2,
                timestamp: "2026-03-12 12:01:00".to_string(),
                request_id: Some("req-2".to_string()),
                team_id: "team-alpha".to_string(),
                router: "default".to_string(),
                matched_rule: Some("*".to_string()),
                final_channel: "openai".to_string(),
                channel: "openai".to_string(),
                model: "gpt-4o".to_string(),
                input_tokens: 15,
                output_tokens: 25,
                latency_ms: Some(120.0),
                fallback_triggered: false,
                status: "success".to_string(),
                status_code: Some(200),
                error_message: None,
                provider_trace_id: None,
                provider_error_body: None,
                client: None,
                user_agent: None,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                req_hash: None,
                session_key: None,
                is_stream: false,
                ttft_ms: None,
                total_latency_ms: None,
                upstream_model: None,
                protocol: None,
                endpoint: None,
                attempt_count: 1,
            },
        ];

        let topology = build_topology_section(&records);
        let team_link = topology
            .links
            .iter()
            .find(|link| {
                topology.nodes[link.source].name == "team-alpha"
                    && topology.nodes[link.target].name == "default"
            })
            .expect("team -> router link should exist");

        assert_eq!(team_link.value, 2);
        assert_eq!(team_link.total_tokens, 70);
    }

    #[test]
    fn team_usage_leaderboard_is_capped_at_top_ten() {
        let records = (0..12)
            .map(|index| DashboardUsageRecord {
                id: index + 1,
                timestamp: "2026-03-12 12:00:00".to_string(),
                request_id: Some(format!("req-{index}")),
                team_id: format!("team-{index:02}"),
                router: "default".to_string(),
                matched_rule: Some("*".to_string()),
                final_channel: "openai".to_string(),
                channel: "openai".to_string(),
                model: "gpt-4o".to_string(),
                input_tokens: 10,
                output_tokens: 100 - index,
                latency_ms: Some(100.0),
                fallback_triggered: false,
                status: "success".to_string(),
                status_code: Some(200),
                error_message: None,
                provider_trace_id: None,
                provider_error_body: None,
                client: None,
                user_agent: None,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                req_hash: None,
                session_key: None,
                is_stream: false,
                ttft_ms: None,
                total_latency_ms: None,
                upstream_model: None,
                protocol: None,
                endpoint: None,
                attempt_count: 1,
            })
            .collect::<Vec<_>>();

        let team_usage = build_team_usage_section(&records);

        assert_eq!(team_usage.leaderboard.len(), 10);
        assert_eq!(
            team_usage
                .leaderboard
                .first()
                .map(|item| item.team_id.as_str()),
            Some("team-00")
        );
        assert_eq!(
            team_usage
                .leaderboard
                .last()
                .map(|item| item.team_id.as_str()),
            Some("team-09")
        );
    }

    fn make_rec(id: i64, channel: &str, model: &str) -> DashboardUsageRecord {
        DashboardUsageRecord {
            id,
            timestamp: "2026-03-12 12:07:30".to_string(),
            request_id: Some(format!("req-{id}")),
            team_id: "alice".to_string(),
            router: "default".to_string(),
            matched_rule: Some("*".to_string()),
            final_channel: channel.to_string(),
            channel: channel.to_string(),
            model: model.to_string(),
            input_tokens: 100,
            output_tokens: 50,
            latency_ms: Some(100.0),
            fallback_triggered: false,
            status: "success".to_string(),
            status_code: Some(200),
            error_message: None,
            provider_trace_id: None,
            provider_error_body: None,
            client: None,
            user_agent: None,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            req_hash: None,
            session_key: None,
            is_stream: false,
            ttft_ms: None,
            total_latency_ms: None,
            upstream_model: None,
            protocol: None,
            endpoint: None,
            attempt_count: 1,
        }
    }

    #[test]
    fn five_minute_bucketing_floors_minutes_to_5m_boundaries() {
        let win = dashboard_window(Some("1h"));
        assert!(matches!(win.bucket, DashboardBucket::FiveMinutes));
        let ts = NaiveDateTime::parse_from_str("2026-03-12 14:07:45", "%Y-%m-%d %H:%M:%S").unwrap();
        assert_eq!(bucket_key(&win.bucket, ts), "2026-03-12 14:05:00");
        assert_eq!(bucket_label(&win.bucket, ts), "14:05");
        let rec = make_rec(1, "ch", "m");
        let trend = build_trend_section(
            &[rec],
            &DashboardWindow {
                range: "1h".to_string(),
                bucket: DashboardBucket::FiveMinutes,
                current_start: NaiveDateTime::parse_from_str(
                    "2026-03-12 12:00:00",
                    "%Y-%m-%d %H:%M:%S",
                )
                .unwrap(),
                current_end: NaiveDateTime::parse_from_str(
                    "2026-03-12 12:15:00",
                    "%Y-%m-%d %H:%M:%S",
                )
                .unwrap(),
                previous_start: NaiveDateTime::parse_from_str(
                    "2026-03-12 11:45:00",
                    "%Y-%m-%d %H:%M:%S",
                )
                .unwrap(),
                previous_end: NaiveDateTime::parse_from_str(
                    "2026-03-12 12:00:00",
                    "%Y-%m-%d %H:%M:%S",
                )
                .unwrap(),
            },
        );
        assert_eq!(trend.unit, "5m");
        let hit = trend.points.iter().find(|p| p.label == "12:05").unwrap();
        assert_eq!(hit.requests, 1);
    }

    #[test]
    fn overview_and_performance_include_cache_tokens_ttft_and_decode_tps() {
        let mut r1 = make_rec(2, "ch-a", "m-1");
        r1.is_stream = true;
        r1.input_tokens = 200;
        r1.output_tokens = 100;
        r1.cache_read_tokens = 800;
        r1.ttft_ms = Some(200.0);
        r1.total_latency_ms = Some(2200.0); // decode = 2.0s => 50 t/s
        r1.upstream_model = Some("m-1-upstream".to_string());

        let mut r2 = make_rec(1, "ch-a", "m-1");
        r2.is_stream = true;
        r2.input_tokens = 100;
        r2.output_tokens = 200;
        r2.cache_read_tokens = 0;
        r2.ttft_ms = Some(400.0);
        r2.total_latency_ms = Some(2400.0); // decode = 2.0s => 100 t/s

        let prev = UsageAggregate {
            requests: 1,
            total_tokens: 1000,
            error_count: 0,
            avg_latency_ms: 100.0,
        };
        let ov = build_overview(&[r1.clone(), r2.clone()], &prev);
        assert_eq!(ov.total_tokens, 1400); // 300 in + 300 out + 800 cache
        assert_eq!(ov.cache_read_tokens, 800);
        assert!((ov.cache_hit_rate - (800.0 / 1100.0) * 100.0).abs() < 1e-6);
        assert_eq!(ov.ttft_p50_ms, Some(200.0));
        assert!((ov.decode_tps.unwrap() - 75.0).abs() < 1e-6); // 300 tok / 4.0s

        let perf = build_performance_section(&[r1, r2], None, &[], 3600.0, false);
        assert_eq!(perf.len(), 1);
        assert_eq!(perf[0].upstream_model.as_deref(), Some("m-1-upstream"));
        assert_eq!(perf[0].sample_record_id, 2); // newest record first
        assert!((perf[0].decode_tps.unwrap() - 75.0).abs() < 1e-6);
        assert_eq!(perf[0].stream_output_tokens, 300);
        assert!((perf[0].stream_decode_ms - 4000.0).abs() < 1e-6);
    }

    #[test]
    fn error_breakdown_normalizes_json_upstream_errors() {
        let mut e1 = make_rec(10, "tencent-cloud", "deepseek-flash");
        e1.status = "error".to_string();
        e1.status_code = Some(403);
        e1.error_message = Some("Forbidden".to_string());
        e1.provider_error_body = Some(
            r#"{"error":{"code":"403008","message":"Quota exhausted req 01a2c5dd6bc97c3e8fa3a9ed7230b6f2"}}"#
                .to_string(),
        );

        let mut e2 = e1.clone();
        e2.id = 9;
        e2.provider_error_body = Some(
            r#"{"error":{"code":"403008","message":"Quota exhausted req ffffffff000011112222333344445555"}}"#
                .to_string(),
        );

        let ok = make_rec(8, "tencent-cloud", "deepseek-flash");
        let breakdown = build_error_breakdown_section(&[e1, e2, ok]);
        assert_eq!(breakdown.total_errors, 2);
        assert_eq!(breakdown.by_status_code.len(), 1);
        assert_eq!(breakdown.by_status_code[0].status_code, 403);
        assert_eq!(breakdown.by_status_code[0].count, 2);
        assert_eq!(breakdown.top_causes.len(), 1);
        assert_eq!(breakdown.top_causes[0].sample_record_id, 10);
        assert!(
            breakdown.top_causes[0]
                .reason
                .starts_with("403008: Quota exhausted")
        );
    }
}
