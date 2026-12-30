use crate::config::{EffectiveLimit, LimitPolicyMode};
use crate::database::Database;
use chrono::{Datelike, NaiveDate, Timelike};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuotaRejection {
    pub dimension: &'static str, // "rpm" | "tpm" | "rpd" | "tpd" | "rpmo" | "tpmo"
    pub limit: u64,
    pub current: u64,
    pub retry_after_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuotaCheckOutcome {
    pub warn: Option<QuotaRejection>,
    pub day_key: String,
    pub month_key: String,
}

/// Single-shot reservation guard attached to an incoming request after
/// `team_policy` deducts RPM/TPM/daily/monthly quota. If the request exits
/// early (compliance block, invalid body, disallowed model, exhausted retries),
/// `Drop` refunds the reservation exactly once against the original day/month
/// keys captured at check time.
pub struct QuotaReservation {
    limiter: Arc<TeamRateLimiter>,
    team_id: String,
    tpm_limit: Option<u32>,
    estimated_tokens: u32,
    is_inference: bool,
    day_key: String,
    month_key: String,
    settled: AtomicBool,
}

impl QuotaReservation {
    pub fn new(
        limiter: Arc<TeamRateLimiter>,
        team_id: String,
        tpm_limit: Option<u32>,
        estimated_tokens: u32,
        is_inference: bool,
        day_key: String,
        month_key: String,
    ) -> Arc<Self> {
        Arc::new(Self {
            limiter,
            team_id,
            tpm_limit,
            estimated_tokens,
            is_inference,
            day_key,
            month_key,
            settled: AtomicBool::new(false),
        })
    }

    pub fn reconcile(&self, actual_tokens: u64) {
        if !self.settled.swap(true, Ordering::AcqRel) {
            self.limiter.reconcile_usage_for_keys(
                &self.team_id,
                self.tpm_limit,
                self.estimated_tokens,
                actual_tokens,
                self.is_inference,
                &self.day_key,
                &self.month_key,
            );
        }
    }

    pub fn refund(&self) {
        if !self.settled.swap(true, Ordering::AcqRel) {
            self.limiter.refund_failed_request_for_keys(
                &self.team_id,
                self.tpm_limit,
                self.estimated_tokens,
                self.is_inference,
                &self.day_key,
                &self.month_key,
            );
        }
    }
}

impl Drop for QuotaReservation {
    fn drop(&mut self) {
        self.refund();
    }
}

struct TokenBucket {
    tokens: f64,
    last_refill: Instant,
    capacity: f64,
    refill_rate: f64, // tokens per second
}

impl TokenBucket {
    fn new(capacity: f64, refill_rate: f64) -> Self {
        Self {
            tokens: capacity,
            last_refill: Instant::now(),
            capacity,
            refill_rate,
        }
    }

    fn refill(&mut self) {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last_refill).as_secs_f64();
        self.tokens = (self.tokens + elapsed * self.refill_rate).min(self.capacity);
        self.last_refill = now;
    }

    fn adjust(&mut self, delta: f64) {
        self.refill();
        self.tokens = (self.tokens - delta).clamp(-self.capacity, self.capacity);
    }

    fn retry_after(&self, needed: f64) -> u64 {
        if self.refill_rate <= 0.0 || self.tokens >= needed {
            return 1;
        }
        ((needed - self.tokens) / self.refill_rate).ceil().max(1.0) as u64
    }
}

#[derive(Default)]
struct QuotaCounter {
    day_key: String,
    day_requests: u64,
    day_tokens: u64,
    month_key: String,
    month_requests: u64,
    month_tokens: u64,
}

fn seconds_until_next_day(now: chrono::DateTime<chrono::Local>) -> u64 {
    let elapsed = now.num_seconds_from_midnight() as i64;
    (86_400 - elapsed).max(1) as u64
}

fn seconds_until_next_month(now: chrono::DateTime<chrono::Local>) -> u64 {
    let (year, month) = if now.month() == 12 {
        (now.year() + 1, 1)
    } else {
        (now.year(), now.month() + 1)
    };
    let Some(first) = NaiveDate::from_ymd_opt(year, month, 1).and_then(|d| d.and_hms_opt(0, 0, 0))
    else {
        return seconds_until_next_day(now);
    };
    let diff = first.signed_duration_since(now.naive_local()).num_seconds();
    diff.max(1) as u64
}

pub struct TeamRateLimiter {
    // Map<TeamID, Map<Type, Bucket>>
    // Type: "rpm", "tpm"
    buckets: Mutex<HashMap<String, HashMap<String, TokenBucket>>>,
    // Map<TeamID, QuotaCounter> for day/month request & token quotas.
    quotas: Mutex<HashMap<String, QuotaCounter>>,
}

impl Default for TeamRateLimiter {
    fn default() -> Self {
        Self::new()
    }
}

impl TeamRateLimiter {
    pub fn new() -> Self {
        Self {
            buckets: Mutex::new(HashMap::new()),
            quotas: Mutex::new(HashMap::new()),
        }
    }

    #[cfg(test)]
    pub fn check(
        &self,
        team_id: &str,
        rpm_limit: Option<u32>,
        tpm_limit: Option<u32>,
        estimated_tokens: u32,
    ) -> bool {
        let eff = EffectiveLimit {
            source: "custom",
            policy_name: None,
            mode: LimitPolicyMode::Enforce,
            rpm: rpm_limit.filter(|&v| v > 0),
            tpm: tpm_limit.filter(|&v| v > 0),
            rpd: None,
            tpd: None,
            rpmo: None,
            tpmo: None,
        };
        self.check_effective(team_id, &eff, estimated_tokens, estimated_tokens > 0, None)
            .is_ok()
    }

    /// Check RPM/TPM token buckets and daily/monthly quotas atomically.
    ///
    /// Returns:
    /// - `Ok(QuotaCheckOutcome { warn: None, .. })`: within limits (reservations committed)
    /// - `Ok(QuotaCheckOutcome { warn: Some(rej), .. })`: exceeded in `Warn` mode (reservations still committed so counters stay accurate)
    /// - `Err(rej)`: exceeded in `Enforce` mode (no reservation committed)
    pub fn check_effective(
        &self,
        team_id: &str,
        limits: &EffectiveLimit,
        estimated_tokens: u32,
        is_inference: bool,
        db: Option<&Database>,
    ) -> Result<QuotaCheckOutcome, QuotaRejection> {
        let est = estimated_tokens as u64;
        let has_quota_limit = is_inference
            && (limits.rpd.is_some()
                || limits.tpd.is_some()
                || limits.rpmo.is_some()
                || limits.tpmo.is_some());

        // Seed day/month counters outside the mutex if missing or rolled over.
        let now = chrono::Local::now();
        let day_key = now.format("%Y-%m-%d").to_string();
        let month_key = now.format("%Y-%m").to_string();
        if has_quota_limit {
            let (need_day, need_month) = {
                let quotas = self.quotas.lock().unwrap();
                match quotas.get(team_id) {
                    Some(c) => (c.day_key != day_key, c.month_key != month_key),
                    None => (true, true),
                }
            };
            let day_seed = if need_day {
                let day_start = format!("{day_key} 00:00:00");
                match db {
                    Some(d) => match d.get_team_period_usage(team_id, &day_start) {
                        Ok(usage) => usage,
                        Err(err) => {
                            tracing::warn!(
                                team_id = %team_id,
                                period = "day",
                                error = %err,
                                "Failed to seed daily quota usage from database; starting from 0"
                            );
                            (0, 0)
                        }
                    },
                    None => (0, 0),
                }
            } else {
                (0, 0)
            };
            let month_seed = if need_month {
                let month_start = format!("{month_key}-01 00:00:00");
                match db {
                    Some(d) => match d.get_team_period_usage(team_id, &month_start) {
                        Ok(usage) => usage,
                        Err(err) => {
                            tracing::warn!(
                                team_id = %team_id,
                                period = "month",
                                error = %err,
                                "Failed to seed monthly quota usage from database; starting from 0"
                            );
                            (0, 0)
                        }
                    },
                    None => (0, 0),
                }
            } else {
                (0, 0)
            };
            if need_day || need_month {
                let mut quotas = self.quotas.lock().unwrap();
                let entry = quotas.entry(team_id.to_string()).or_default();
                if entry.day_key != day_key {
                    entry.day_key = day_key.clone();
                    entry.day_requests = day_seed.0;
                    entry.day_tokens = day_seed.1;
                }
                if entry.month_key != month_key {
                    entry.month_key = month_key.clone();
                    entry.month_requests = month_seed.0;
                    entry.month_tokens = month_seed.1;
                }
            }
        }

        let mut buckets = self.buckets.lock().unwrap();
        let mut quotas = self.quotas.lock().unwrap();
        let team_buckets = buckets.entry(team_id.to_string()).or_default();
        let mut violation: Option<QuotaRejection> = None;

        // 1. Check RPM without mutating yet.
        let check_rpm = limits.rpm.filter(|&r| r > 0);
        if let Some(rpm) = check_rpm {
            let bucket = team_buckets
                .entry("rpm".to_string())
                .or_insert_with(|| TokenBucket::new(rpm as f64, rpm as f64 / 60.0));
            if (bucket.capacity - rpm as f64).abs() > 0.1 {
                *bucket = TokenBucket::new(rpm as f64, rpm as f64 / 60.0);
            }
            bucket.refill();
            if bucket.tokens < 1.0 && violation.is_none() {
                violation = Some(QuotaRejection {
                    dimension: "rpm",
                    limit: rpm as u64,
                    current: rpm as u64,
                    retry_after_secs: bucket.retry_after(1.0),
                });
            }
        }

        // 2. Check TPM (estimated) without mutating yet.
        let check_tpm = if is_inference && estimated_tokens > 0 {
            limits.tpm.filter(|&t| t > 0)
        } else {
            None
        };
        if let Some(tpm) = check_tpm {
            let bucket = team_buckets
                .entry("tpm".to_string())
                .or_insert_with(|| TokenBucket::new(tpm as f64, tpm as f64 / 60.0));
            if (bucket.capacity - tpm as f64).abs() > 0.1 {
                *bucket = TokenBucket::new(tpm as f64, tpm as f64 / 60.0);
            }
            bucket.refill();
            if bucket.tokens < estimated_tokens as f64 && violation.is_none() {
                let current = (bucket.capacity - bucket.tokens).max(0.0).ceil() as u64;
                violation = Some(QuotaRejection {
                    dimension: "tpm",
                    limit: tpm as u64,
                    current,
                    retry_after_secs: bucket.retry_after(estimated_tokens as f64),
                });
            }
        }

        // 3. Check Daily / Monthly quotas (only for inference requests).
        if has_quota_limit
            && let Some(counter) = quotas.get(team_id)
        {
            if violation.is_none()
                && let Some(rpd) = limits.rpd
                && counter.day_requests.saturating_add(1) > rpd
            {
                violation = Some(QuotaRejection {
                    dimension: "rpd",
                    limit: rpd,
                    current: counter.day_requests,
                    retry_after_secs: seconds_until_next_day(now),
                });
            }
            if violation.is_none()
                && let Some(tpd) = limits.tpd
                && counter.day_tokens.saturating_add(est) > tpd
            {
                violation = Some(QuotaRejection {
                    dimension: "tpd",
                    limit: tpd,
                    current: counter.day_tokens,
                    retry_after_secs: seconds_until_next_day(now),
                });
            }
            if violation.is_none()
                && let Some(rpmo) = limits.rpmo
                && counter.month_requests.saturating_add(1) > rpmo
            {
                violation = Some(QuotaRejection {
                    dimension: "rpmo",
                    limit: rpmo,
                    current: counter.month_requests,
                    retry_after_secs: seconds_until_next_month(now),
                });
            }
            if violation.is_none()
                && let Some(tpmo) = limits.tpmo
                && counter.month_tokens.saturating_add(est) > tpmo
            {
                violation = Some(QuotaRejection {
                    dimension: "tpmo",
                    limit: tpmo,
                    current: counter.month_tokens,
                    retry_after_secs: seconds_until_next_month(now),
                });
            }
        }

        // Enforce mode rejects without committing any reservation.
        if let Some(rej) = violation.clone()
            && limits.mode == LimitPolicyMode::Enforce
        {
            return Err(rej);
        }

        // Commit deductions atomically (in Enforce pass OR Warn shadow mode).
        if check_rpm.is_some()
            && let Some(bucket) = team_buckets.get_mut("rpm")
        {
            bucket.tokens -= 1.0;
        }
        if check_tpm.is_some()
            && let Some(bucket) = team_buckets.get_mut("tpm")
        {
            bucket.tokens -= estimated_tokens as f64;
        }
        if has_quota_limit {
            let counter = quotas.entry(team_id.to_string()).or_default();
            if counter.day_key == day_key {
                counter.day_requests = counter.day_requests.saturating_add(1);
                counter.day_tokens = counter.day_tokens.saturating_add(est);
            }
            if counter.month_key == month_key {
                counter.month_requests = counter.month_requests.saturating_add(1);
                counter.month_tokens = counter.month_tokens.saturating_add(est);
            }
        }

        Ok(QuotaCheckOutcome {
            warn: violation,
            day_key,
            month_key,
        })
    }

    /// Reconcile pre-reserved estimated tokens against actual reported tokens.
    /// When `actual_tokens > estimated_tokens`, the extra usage is debited and
    /// may push the bucket negative (down to `-capacity`, at most one minute of
    /// debt). When `actual_tokens < estimated_tokens`, unused tokens are refunded
    /// up to `capacity`.
    pub fn reconcile_tokens(
        &self,
        team_id: &str,
        tpm_limit: Option<u32>,
        estimated_tokens: u32,
        actual_tokens: u64,
    ) {
        let Some(tpm) = tpm_limit.filter(|&t| t > 0) else {
            return;
        };
        let mut buckets = self.buckets.lock().unwrap();
        let team_buckets = buckets.entry(team_id.to_string()).or_default();
        let bucket = team_buckets
            .entry("tpm".to_string())
            .or_insert_with(|| TokenBucket::new(tpm as f64, tpm as f64 / 60.0));
        if (bucket.capacity - tpm as f64).abs() > 0.1 {
            *bucket = TokenBucket::new(tpm as f64, tpm as f64 / 60.0);
        }
        let delta = actual_tokens as f64 - estimated_tokens as f64;
        bucket.adjust(delta);
    }

    /// Reconcile both the TPM token bucket and daily/monthly token quota counters.
    pub fn reconcile_usage(
        &self,
        team_id: &str,
        tpm_limit: Option<u32>,
        estimated_tokens: u32,
        actual_tokens: u64,
        is_inference: bool,
    ) {
        let now = chrono::Local::now();
        let day_key = now.format("%Y-%m-%d").to_string();
        let month_key = now.format("%Y-%m").to_string();
        self.reconcile_usage_for_keys(
            team_id,
            tpm_limit,
            estimated_tokens,
            actual_tokens,
            is_inference,
            &day_key,
            &month_key,
        );
    }

    /// Reconcile using the exact day/month keys captured when the reservation was made,
    /// avoiding midnight/month rollover misattribution.
    #[allow(clippy::too_many_arguments)]
    pub fn reconcile_usage_for_keys(
        &self,
        team_id: &str,
        tpm_limit: Option<u32>,
        estimated_tokens: u32,
        actual_tokens: u64,
        is_inference: bool,
        day_key: &str,
        month_key: &str,
    ) {
        self.reconcile_tokens(team_id, tpm_limit, estimated_tokens, actual_tokens);
        if !is_inference {
            return;
        }
        let est = estimated_tokens as u64;
        let mut quotas = self.quotas.lock().unwrap();
        if let Some(counter) = quotas.get_mut(team_id) {
            if counter.day_key == day_key {
                counter.day_tokens = counter
                    .day_tokens
                    .saturating_sub(est)
                    .saturating_add(actual_tokens);
            }
            if counter.month_key == month_key {
                counter.month_tokens = counter
                    .month_tokens
                    .saturating_sub(est)
                    .saturating_add(actual_tokens);
            }
        }
    }

    /// Refund pre-reserved TPM tokens and decrement day/month quota counters when
    /// a request fails before completing upstream.
    pub fn refund_failed_request(
        &self,
        team_id: &str,
        tpm_limit: Option<u32>,
        estimated_tokens: u32,
        is_inference: bool,
    ) {
        let now = chrono::Local::now();
        let day_key = now.format("%Y-%m-%d").to_string();
        let month_key = now.format("%Y-%m").to_string();
        self.refund_failed_request_for_keys(
            team_id,
            tpm_limit,
            estimated_tokens,
            is_inference,
            &day_key,
            &month_key,
        );
    }

    /// Refund using the exact day/month keys captured when the reservation was made.
    pub fn refund_failed_request_for_keys(
        &self,
        team_id: &str,
        tpm_limit: Option<u32>,
        estimated_tokens: u32,
        is_inference: bool,
        day_key: &str,
        month_key: &str,
    ) {
        self.reconcile_tokens(team_id, tpm_limit, estimated_tokens, 0);
        if !is_inference {
            return;
        }
        let est = estimated_tokens as u64;
        let mut quotas = self.quotas.lock().unwrap();
        if let Some(counter) = quotas.get_mut(team_id) {
            if counter.day_key == day_key {
                counter.day_requests = counter.day_requests.saturating_sub(1);
                counter.day_tokens = counter.day_tokens.saturating_sub(est);
            }
            if counter.month_key == month_key {
                counter.month_requests = counter.month_requests.saturating_sub(1);
                counter.month_tokens = counter.month_tokens.saturating_sub(est);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tpm_rejection_does_not_consume_rpm() {
        let limiter = TeamRateLimiter::new();
        // RPM=1, TPM=100; request wants 500 tokens -> rejected without burning RPM.
        assert!(!limiter.check("t1", Some(1), Some(100), 500));
        // A smaller request must still pass because RPM was not consumed.
        assert!(limiter.check("t1", Some(1), Some(100), 50));
        // Now RPM=1 is exhausted.
        assert!(!limiter.check("t1", Some(1), Some(100), 10));
    }

    #[test]
    fn reconcile_debits_actual_overage_and_blocks_next_request() {
        let limiter = TeamRateLimiter::new();
        assert!(limiter.check("t1", Some(60), Some(2000), 100));
        // Actual usage vastly exceeds estimate -> bucket goes negative.
        limiter.reconcile_tokens("t1", Some(2000), 100, 5000);
        assert!(!limiter.check("t1", Some(60), Some(2000), 1));
    }

    #[test]
    fn reconcile_refunds_overestimated_request_clamped_to_capacity() {
        let limiter = TeamRateLimiter::new();
        assert!(limiter.check("t1", None, Some(1500), 1000));
        // Only 100 used -> refund 900 -> back to 1400.
        limiter.reconcile_tokens("t1", Some(1500), 1000, 100);
        assert!(limiter.check("t1", None, Some(1500), 1350));
        assert!(!limiter.check("t1", None, Some(1500), 100));

        // Refunding beyond capacity must clamp cleanly.
        limiter.reconcile_tokens("t1", Some(1500), 10_000, 0);
        let buckets = limiter.buckets.lock().unwrap();
        assert!(buckets["t1"]["tpm"].tokens <= 1500.0 + 1e-6);
    }

    #[test]
    fn reconcile_clamps_debt_at_negative_capacity() {
        let limiter = TeamRateLimiter::new();
        assert!(limiter.check("t1", None, Some(1000), 10));
        limiter.reconcile_tokens("t1", Some(1000), 10, 1_000_000);
        let buckets = limiter.buckets.lock().unwrap();
        assert!(buckets["t1"]["tpm"].tokens >= -1000.0 - 1e-6);
        assert!(buckets["t1"]["tpm"].tokens < 0.0);
    }

    #[test]
    fn zero_estimated_tokens_checks_rpm_only() {
        let limiter = TeamRateLimiter::new();
        assert!(limiter.check("t1", Some(1), Some(10), 0));
        assert!(!limiter.check("t1", Some(1), Some(10), 0));
    }

    #[test]
    fn daily_and_monthly_quotas_enforce_reconcile_and_refund() {
        let limiter = TeamRateLimiter::new();
        let limits = EffectiveLimit {
            source: "user_policy",
            policy_name: Some("test".into()),
            mode: LimitPolicyMode::Enforce,
            rpd: Some(2),
            tpd: Some(1000),
            ..Default::default()
        };

        assert!(
            limiter
                .check_effective("u1", &limits, 100, true, None)
                .unwrap()
                .warn
                .is_none()
        );
        limiter.reconcile_usage("u1", None, 100, 600, true);

        // Second request passes pre-check (600 + 100 <= 1000) then fails -> refund restores RPD/TPD.
        assert!(
            limiter
                .check_effective("u1", &limits, 100, true, None)
                .unwrap()
                .warn
                .is_none()
        );
        limiter.refund_failed_request("u1", None, 100, true);

        // Another request is still allowed because the failed one was refunded.
        assert!(
            limiter
                .check_effective("u1", &limits, 100, true, None)
                .unwrap()
                .warn
                .is_none()
        );
        limiter.reconcile_usage("u1", None, 100, 500, true);

        // Now day_requests=2 (hits rpd=2) and day_tokens=1100 (exceeds tpd=1000).
        let err = limiter
            .check_effective("u1", &limits, 10, true, None)
            .unwrap_err();
        assert_eq!(err.dimension, "rpd");
        assert!(err.retry_after_secs >= 1);

        // Monthly check
        let monthly = EffectiveLimit {
            source: "user_policy",
            mode: LimitPolicyMode::Enforce,
            rpmo: Some(2),
            ..Default::default()
        };
        let err = limiter
            .check_effective("u1", &monthly, 10, true, None)
            .unwrap_err();
        assert_eq!(err.dimension, "rpmo");
    }

    #[test]
    fn warn_mode_allows_request_and_returns_warning() {
        let limiter = TeamRateLimiter::new();
        let limits = EffectiveLimit {
            source: "group_policy",
            policy_name: Some("shadow".into()),
            mode: LimitPolicyMode::Warn,
            rpd: Some(1),
            ..Default::default()
        };

        assert!(
            limiter
                .check_effective("u1", &limits, 10, true, None)
                .unwrap()
                .warn
                .is_none()
        );
        let outcome = limiter
            .check_effective("u1", &limits, 10, true, None)
            .expect("warn mode must allow request");
        assert_eq!(outcome.warn.unwrap().dimension, "rpd");
    }

    #[test]
    fn quota_reservation_is_single_shot_and_auto_refunds_on_drop() {
        let limiter = Arc::new(TeamRateLimiter::new());
        let limits = EffectiveLimit {
            source: "user_policy",
            mode: LimitPolicyMode::Enforce,
            rpd: Some(1),
            tpd: Some(1000),
            ..Default::default()
        };

        // 1. Unsettled reservation auto-refunds on Drop (early rejection / compliance block).
        {
            let outcome = limiter
                .check_effective("u1", &limits, 200, true, None)
                .unwrap();
            let _guard = QuotaReservation::new(
                limiter.clone(),
                "u1".into(),
                None,
                200,
                true,
                outcome.day_key,
                outcome.month_key,
            );
            // Dropped without calling reconcile or refund.
        }
        {
            let quotas = limiter.quotas.lock().unwrap();
            assert_eq!(quotas["u1"].day_requests, 0);
            assert_eq!(quotas["u1"].day_tokens, 0);
        }

        // 2. Reconcile followed by refund and Drop settles only once.
        {
            let outcome = limiter
                .check_effective("u1", &limits, 200, true, None)
                .unwrap();
            let guard = QuotaReservation::new(
                limiter.clone(),
                "u1".into(),
                None,
                200,
                true,
                outcome.day_key,
                outcome.month_key,
            );
            guard.reconcile(500);
            guard.refund();
            guard.refund();
        }
        {
            let quotas = limiter.quotas.lock().unwrap();
            assert_eq!(quotas["u1"].day_requests, 1);
            assert_eq!(quotas["u1"].day_tokens, 500);
        }
    }

    #[test]
    fn rollover_key_mismatch_does_not_corrupt_new_day_counter() {
        let limiter = TeamRateLimiter::new();
        let limits = EffectiveLimit {
            source: "user_policy",
            mode: LimitPolicyMode::Enforce,
            rpd: Some(5),
            tpd: Some(10_000),
            ..Default::default()
        };
        let outcome = limiter
            .check_effective("u1", &limits, 100, true, None)
            .unwrap();
        limiter.reconcile_usage_for_keys(
            "u1",
            None,
            100,
            500,
            true,
            "1999-12-31",
            &outcome.month_key,
        );
        limiter.refund_failed_request_for_keys(
            "u1",
            None,
            100,
            true,
            "1999-12-31",
            &outcome.month_key,
        );
        let quotas = limiter.quotas.lock().unwrap();
        assert_eq!(quotas["u1"].day_requests, 1);
        assert_eq!(quotas["u1"].day_tokens, 100);
    }
}
