use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;
use tracing::info;

mod admin;
#[allow(unused_imports)] // the bin target only uses part of this surface
pub use admin::{
    AdminCredential, AdminInvite, AdminRole, AdminStoreError, AdminUser, MAX_PASSKEYS_PER_USER,
    NewCredential, to_hex, validate_admin_email,
};

pub struct Database {
    /// Single writer connection: all INSERT/DELETE and the gemini replay
    /// read-then-touch go through here.
    conn: Mutex<Connection>,
    /// Dedicated read connection for dashboard/analytics queries. In WAL mode
    /// it reads a consistent snapshot without taking the writer's lock, so a
    /// slow dashboard query no longer stalls request-path logging.
    read_conn: Mutex<Connection>,
}

#[derive(Debug, Clone, Default)]
pub struct UsageRecordQuery {
    pub team_id: Option<String>,
    pub team_ids: Option<Vec<String>>,
    pub router: Option<String>,
    pub channel: Option<String>,
    pub model: Option<String>,
    pub status: Option<String>,
    pub client: Option<String>,
    pub session_key: Option<String>,
    pub start_time: Option<String>,
    pub end_time: Option<String>,
}

/// Optional streaming/protocol telemetry captured alongside a usage record.
#[derive(Debug, Clone)]
pub struct UsageTelemetry {
    pub is_stream: bool,
    pub ttft_ms: Option<f64>,
    pub total_latency_ms: Option<f64>,
    pub upstream_model: Option<String>,
    pub protocol: Option<String>,
    pub endpoint: Option<String>,
    pub attempt_count: i64,
}

impl Default for UsageTelemetry {
    fn default() -> Self {
        Self {
            is_stream: false,
            ttft_ms: None,
            total_latency_ms: None,
            upstream_model: None,
            protocol: None,
            endpoint: None,
            attempt_count: 1,
        }
    }
}

/// Per-(channel, model) token totals returned by
/// [`Database::get_channel_model_token_totals`].
#[derive(Debug, Clone)]
pub struct ChannelModelTokenTotals {
    pub channel: String,
    pub model: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
}

impl Database {
    pub fn new(data_dir: Option<String>) -> Result<Self> {
        let dir = if let Some(d) = data_dir {
            if d.starts_with("~")
                && let Some(home) = dirs::home_dir()
            {
                if d == "~" {
                    return Self::new_db(home);
                }
                if let Some(stripped) = d.strip_prefix("~/") {
                    return Self::new_db(home.join(stripped));
                }
            }
            PathBuf::from(d)
        } else {
            PathBuf::from("data")
        };

        Self::new_db(dir)
    }

    fn new_db(dir: PathBuf) -> Result<Self> {
        if !dir.exists() {
            std::fs::create_dir_all(&dir)?;
        }

        let db_path = dir.join("apex.db");
        info!("Database initialized at: {:?}", db_path);

        let conn = Connection::open(&db_path)?;

        // Tune SQLite for a write-heavy, single-file workload:
        // - WAL + synchronous=NORMAL: each request-path INSERT no longer forces
        //   a full fsync (only at checkpoint), cutting write latency on the hot
        //   path, and readers no longer take a blocking shared lock against the
        //   rollback journal.
        // - busy_timeout: wait instead of failing fast on transient contention.
        // - auto_vacuum=INCREMENTAL: lets cleanup_old_records() hand freed pages
        //   back to the OS without a full-file VACUUM. Only takes effect on a
        //   fresh DB or after a one-time VACUUM on pre-existing files.
        // auto_vacuum must be set before the connection first reads/writes the
        // file (journal_mode=WAL below would otherwise lock it in at the default
        // NONE), so it goes first.
        conn.execute_batch(
            "PRAGMA auto_vacuum=INCREMENTAL;
             PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             PRAGMA busy_timeout=5000;",
        )?;

        // Create tables
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS usage_records (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                timestamp TEXT NOT NULL,
                request_id TEXT,
                team_id TEXT NOT NULL,
                router TEXT NOT NULL,
                matched_rule TEXT,
                channel TEXT NOT NULL,
                model TEXT NOT NULL,
                input_tokens INTEGER NOT NULL DEFAULT 0,
                output_tokens INTEGER NOT NULL DEFAULT 0,
                latency_ms REAL,
                fallback_triggered INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL DEFAULT 'success',
                status_code INTEGER,
                error_message TEXT,
                provider_trace_id TEXT,
                provider_error_body TEXT,
                client TEXT,
                user_agent TEXT,
                cache_read_tokens INTEGER NOT NULL DEFAULT 0,
                cache_write_tokens INTEGER NOT NULL DEFAULT 0,
                is_stream INTEGER NOT NULL DEFAULT 0,
                ttft_ms REAL,
                total_latency_ms REAL,
                upstream_model TEXT,
                protocol TEXT,
                endpoint TEXT,
                attempt_count INTEGER NOT NULL DEFAULT 1
            );

            CREATE INDEX IF NOT EXISTS idx_usage_timestamp ON usage_records(timestamp);
            CREATE INDEX IF NOT EXISTS idx_usage_team ON usage_records(team_id);
            CREATE INDEX IF NOT EXISTS idx_usage_router ON usage_records(router);
            CREATE INDEX IF NOT EXISTS idx_usage_channel ON usage_records(channel);
            CREATE INDEX IF NOT EXISTS idx_usage_model ON usage_records(model);

            CREATE TABLE IF NOT EXISTS metrics_requests (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                timestamp TEXT NOT NULL,
                route TEXT NOT NULL,
                router TEXT NOT NULL,
                count INTEGER NOT NULL DEFAULT 1
            );

            CREATE TABLE IF NOT EXISTS metrics_errors (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                timestamp TEXT NOT NULL,
                route TEXT NOT NULL,
                router TEXT NOT NULL,
                count INTEGER NOT NULL DEFAULT 1
            );

            CREATE TABLE IF NOT EXISTS metrics_fallbacks (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                timestamp TEXT NOT NULL,
                router TEXT NOT NULL,
                channel TEXT NOT NULL,
                count INTEGER NOT NULL DEFAULT 1
            );

            CREATE TABLE IF NOT EXISTS metrics_latency (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                timestamp TEXT NOT NULL,
                route TEXT NOT NULL,
                router TEXT NOT NULL,
                channel TEXT NOT NULL,
                latency_ms REAL NOT NULL
            );

            CREATE TABLE IF NOT EXISTS gemini_replay_turns (
                cache_key TEXT PRIMARY KEY,
                team_id TEXT NOT NULL,
                model TEXT NOT NULL,
                tool_use_id TEXT NOT NULL,
                assistant_content_json TEXT NOT NULL,
                prior_messages_json TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                last_accessed_at INTEGER NOT NULL,
                expires_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS response_routes (
                team_id TEXT NOT NULL,
                response_id TEXT NOT NULL,
                router TEXT NOT NULL,
                channel TEXT NOT NULL,
                model TEXT NOT NULL,
                session_key TEXT,
                created_at INTEGER NOT NULL,
                last_accessed_at INTEGER NOT NULL,
                expires_at INTEGER NOT NULL,
                PRIMARY KEY (team_id, response_id)
            );

            -- Hourly pre-aggregation of usage_records for behavior baselines
            -- (per member+model+channel). `group` is intentionally absent: it is
            -- a mutable config attribute resolved at read time, not baked into
            -- historical buckets. Pruned on its own retention (see prune_rollup),
            -- independent of raw-record retention, so baselines outlive raw rows.
            CREATE TABLE IF NOT EXISTS usage_rollup (
                bucket_start       TEXT    NOT NULL,
                team_id            TEXT    NOT NULL,
                model              TEXT    NOT NULL,
                channel            TEXT    NOT NULL,
                requests           INTEGER NOT NULL DEFAULT 0,
                error_requests     INTEGER NOT NULL DEFAULT 0,
                input_tokens       INTEGER NOT NULL DEFAULT 0,
                output_tokens      INTEGER NOT NULL DEFAULT 0,
                cache_read_tokens  INTEGER NOT NULL DEFAULT 0,
                cache_write_tokens INTEGER NOT NULL DEFAULT 0,
                zero_output_reqs   INTEGER NOT NULL DEFAULT 0,
                latency_sum_ms     REAL    NOT NULL DEFAULT 0,
                latency_count      INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (bucket_start, team_id, model, channel)
            );

            CREATE INDEX IF NOT EXISTS idx_metrics_timestamp ON metrics_requests(timestamp);
            CREATE INDEX IF NOT EXISTS idx_metrics_errors_timestamp ON metrics_errors(timestamp);
            CREATE INDEX IF NOT EXISTS idx_metrics_fallbacks_timestamp ON metrics_fallbacks(timestamp);
            CREATE INDEX IF NOT EXISTS idx_metrics_latency_timestamp ON metrics_latency(timestamp);
            CREATE INDEX IF NOT EXISTS idx_gemini_replay_expires_at ON gemini_replay_turns(expires_at);
            CREATE INDEX IF NOT EXISTS idx_response_routes_expires_at ON response_routes(expires_at);
            CREATE INDEX IF NOT EXISTS idx_rollup_team_bucket ON usage_rollup(team_id, bucket_start);
            ",
        )?;

        let _ = conn.execute("ALTER TABLE usage_records ADD COLUMN request_id TEXT", []);
        let _ = conn.execute("ALTER TABLE usage_records ADD COLUMN matched_rule TEXT", []);
        let _ = conn.execute("ALTER TABLE usage_records ADD COLUMN latency_ms REAL", []);
        let _ = conn.execute(
            "ALTER TABLE usage_records ADD COLUMN fallback_triggered INTEGER NOT NULL DEFAULT 0",
            [],
        );
        let _ = conn.execute(
            "ALTER TABLE usage_records ADD COLUMN status TEXT NOT NULL DEFAULT 'success'",
            [],
        );
        let _ = conn.execute(
            "ALTER TABLE usage_records ADD COLUMN status_code INTEGER",
            [],
        );
        let _ = conn.execute(
            "ALTER TABLE usage_records ADD COLUMN error_message TEXT",
            [],
        );
        let _ = conn.execute(
            "ALTER TABLE usage_records ADD COLUMN provider_trace_id TEXT",
            [],
        );
        let _ = conn.execute(
            "ALTER TABLE usage_records ADD COLUMN provider_error_body TEXT",
            [],
        );
        // Client/tool attribution (Claude Code, Codex, SDKs, …) from request headers.
        let _ = conn.execute("ALTER TABLE usage_records ADD COLUMN client TEXT", []);
        let _ = conn.execute("ALTER TABLE usage_records ADD COLUMN user_agent TEXT", []);
        // Prompt-cache token accounting (Anthropic cache read/creation, OpenAI cached
        // prompt tokens, Gemini cached content) — kept separate from input_tokens for
        // provider-agnostic cost math. Default 0 so historical rows price cleanly.
        let _ = conn.execute(
            "ALTER TABLE usage_records ADD COLUMN cache_read_tokens INTEGER NOT NULL DEFAULT 0",
            [],
        );
        let _ = conn.execute(
            "ALTER TABLE usage_records ADD COLUMN cache_write_tokens INTEGER NOT NULL DEFAULT 0",
            [],
        );
        // Request fingerprint (blake3 of the semantic payload; hash only, never
        // prompt text) — powers repeat-rate abuse detection. NULL on historical
        // rows and whenever profiling/hash_requests is off; detection skips NULLs.
        let _ = conn.execute("ALTER TABLE usage_records ADD COLUMN req_hash TEXT", []);
        let _ = conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_usage_client ON usage_records(client)",
            [],
        );
        // Serves repeat-rate detection's `GROUP BY team_id, req_hash`.
        let _ = conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_usage_req_hash ON usage_records(team_id, req_hash)",
            [],
        );
        // Serves per-team daily/monthly quota seeding and usage checks.
        let _ = conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_usage_team_timestamp ON usage_records(team_id, timestamp)",
            [],
        );
        // Conversation fingerprint (blake3 of the stable prefix: `system` + first
        // message) — the same key session affinity routes on, recorded for every
        // request so multi-turn conversations can be grouped after the fact. NULL
        // on historical rows and whenever the body has no conversation array.
        let _ = conn.execute("ALTER TABLE usage_records ADD COLUMN session_key TEXT", []);
        // Serves per-team session grouping / lookup by conversation.
        let _ = conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_usage_session_key ON usage_records(team_id, session_key)",
            [],
        );
        // Streaming / protocol telemetry columns (P2 analytics).
        let _ = conn.execute(
            "ALTER TABLE usage_records ADD COLUMN is_stream INTEGER NOT NULL DEFAULT 0",
            [],
        );
        let _ = conn.execute("ALTER TABLE usage_records ADD COLUMN ttft_ms REAL", []);
        let _ = conn.execute(
            "ALTER TABLE usage_records ADD COLUMN total_latency_ms REAL",
            [],
        );
        let _ = conn.execute(
            "ALTER TABLE usage_records ADD COLUMN upstream_model TEXT",
            [],
        );
        let _ = conn.execute("ALTER TABLE usage_records ADD COLUMN protocol TEXT", []);
        let _ = conn.execute("ALTER TABLE usage_records ADD COLUMN endpoint TEXT", []);
        let _ = conn.execute(
            "ALTER TABLE usage_records ADD COLUMN attempt_count INTEGER NOT NULL DEFAULT 1",
            [],
        );

        // Control-plane administrators (passkeys, invites, sessions).
        conn.execute_batch(admin::ADMIN_SCHEMA)?;

        // Separate read connection (WAL snapshot reads don't block the writer).
        // query_only guards against an accidental write slipping onto this path.
        let read_conn = Connection::open(&db_path)?;
        read_conn.execute_batch("PRAGMA busy_timeout=5000; PRAGMA query_only=ON;")?;

        Ok(Self {
            conn: Mutex::new(conn),
            read_conn: Mutex::new(read_conn),
        })
    }

    /// Prune usage history and request/error/fallback/latency metrics older than
    /// `retention_days`, then return the freed pages to the OS. A no-op when
    /// `retention_days == 0` (keep forever). Returns the number of rows deleted.
    ///
    /// Run this off the async runtime (e.g. via `spawn_blocking`) — it holds the
    /// connection mutex and can scan large tables.
    pub fn cleanup_old_records(&self, retention_days: u64) -> Result<u64> {
        if retention_days == 0 {
            return Ok(0);
        }
        let cutoff = (chrono::Local::now() - chrono::Duration::days(retention_days as i64))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();

        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{}", e))?;
        let mut deleted = 0u64;
        // Table names are hardcoded constants — no SQL-injection surface.
        for table in [
            "usage_records",
            "metrics_requests",
            "metrics_errors",
            "metrics_fallbacks",
            "metrics_latency",
        ] {
            let removed = conn.execute(
                &format!("DELETE FROM {table} WHERE timestamp < ?1"),
                params![cutoff],
            )?;
            deleted += removed as u64;
        }

        let now_ts = chrono::Utc::now().timestamp();
        let expired_routes = conn
            .execute(
                "DELETE FROM response_routes WHERE expires_at <= ?1",
                params![now_ts],
            )
            .unwrap_or(0);
        deleted += expired_routes as u64;

        // Reclaim freed pages without a full-file rewrite (needs auto_vacuum=
        // INCREMENTAL, which a one-time VACUUM activates on pre-existing DBs),
        // then truncate the WAL so it does not grow unbounded.
        let _ = conn.execute_batch("PRAGMA incremental_vacuum; PRAGMA wal_checkpoint(TRUNCATE);");

        Ok(deleted)
    }

    /// The `SELECT` that aggregates `usage_records` into hourly rollup buckets.
    /// Shared verbatim by the incremental and backfill paths so their column
    /// order stays in lock-step with the `INSERT` target. `MAX(col, 0)` is
    /// SQLite's *scalar* two-arg max (clamp negatives to 0) applied per row, then
    /// summed — matching `get_usage_aggregate`'s convention.
    const ROLLUP_SELECT: &'static str = "
        SELECT strftime('%Y-%m-%d %H:00:00', timestamp) AS bucket_start,
               team_id, model, channel,
               COUNT(*),
               SUM(CASE WHEN status IN ('error', 'fallback_error') THEN 1 ELSE 0 END),
               SUM(MAX(input_tokens, 0)),
               SUM(MAX(output_tokens, 0)),
               SUM(cache_read_tokens),
               SUM(cache_write_tokens),
               SUM(CASE WHEN status NOT IN ('error', 'fallback_error') AND output_tokens <= 0 AND input_tokens > 0 THEN 1 ELSE 0 END),
               SUM(COALESCE(latency_ms, 0)),
               SUM(CASE WHEN latency_ms IS NOT NULL THEN 1 ELSE 0 END)
        FROM usage_records";

    const ROLLUP_INSERT_PREFIX: &'static str = "INSERT OR REPLACE INTO usage_rollup \
        (bucket_start, team_id, model, channel, requests, error_requests, input_tokens, \
         output_tokens, cache_read_tokens, cache_write_tokens, zero_output_reqs, \
         latency_sum_ms, latency_count) ";

    const ROLLUP_GROUP_BY: &'static str = " GROUP BY bucket_start, team_id, model, channel";

    /// Refresh the hourly rollup for the trailing `lookback_hours` window.
    /// Idempotent: `INSERT OR REPLACE` keyed on the bucket PK re-writes each
    /// touched bucket from a full recompute (never additive double-counting), so
    /// re-running the same window — or overlapping windows — is safe. Recomputing
    /// only a small trailing window absorbs late writes cheaply.
    ///
    /// Writer-side (holds the write mutex); run via `spawn_blocking`.
    pub fn rollup_usage(&self, lookback_hours: u64) -> Result<u64> {
        // Align the cutoff to the hour so a partially-covered oldest bucket is
        // still fully recomputed (the SELECT re-scans the whole hour anyway).
        let since = (chrono::Local::now() - chrono::Duration::hours(lookback_hours.max(1) as i64))
            .format("%Y-%m-%d %H:00:00")
            .to_string();

        let sql = format!(
            "{}{} WHERE timestamp >= ?1{}",
            Self::ROLLUP_INSERT_PREFIX,
            Self::ROLLUP_SELECT,
            Self::ROLLUP_GROUP_BY
        );
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{}", e))?;
        let n = conn.execute(&sql, params![since])?;
        Ok(n as u64)
    }

    /// One-time full backfill of the rollup from all history, but only when the
    /// rollup table is empty (fresh DB or first deploy of this feature). A no-op
    /// otherwise, so it is safe to call unconditionally on startup.
    pub fn backfill_rollup_if_empty(&self) -> Result<u64> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{}", e))?;
        let existing: i64 =
            conn.query_row("SELECT COUNT(*) FROM usage_rollup", [], |row| row.get(0))?;
        if existing > 0 {
            return Ok(0);
        }
        let sql = format!(
            "{}{}{}",
            Self::ROLLUP_INSERT_PREFIX,
            Self::ROLLUP_SELECT,
            Self::ROLLUP_GROUP_BY
        );
        let n = conn.execute(&sql, [])?;
        Ok(n as u64)
    }

    /// Prune rollup buckets older than `retention_days` (by `bucket_start`).
    /// Independent of raw-record retention; `0` keeps forever. No-op otherwise.
    pub fn prune_rollup(&self, retention_days: u64) -> Result<u64> {
        if retention_days == 0 {
            return Ok(0);
        }
        let cutoff = (chrono::Local::now() - chrono::Duration::days(retention_days as i64))
            .format("%Y-%m-%d %H:00:00")
            .to_string();
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{}", e))?;
        let n = conn.execute(
            "DELETE FROM usage_rollup WHERE bucket_start < ?1",
            params![cutoff],
        )?;
        Ok(n as u64)
    }

    /// Read all rollup buckets, ordered deterministically. Read-side snapshot the
    /// detection layer builds baselines from (and tests assert against).
    // Consumed by tests now and by the (later) detection layer; not yet called
    // from the running binary.
    const ROLLUP_READ_COLUMNS: &'static str = "bucket_start, team_id, model, channel, requests, error_requests, input_tokens, \
         output_tokens, cache_read_tokens, cache_write_tokens, zero_output_reqs, \
         latency_sum_ms, latency_count";

    /// Map one `usage_rollup` row selected via [`Self::ROLLUP_READ_COLUMNS`].
    fn map_rollup_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RollupRow> {
        Ok(RollupRow {
            bucket_start: row.get(0)?,
            team_id: row.get(1)?,
            model: row.get(2)?,
            channel: row.get(3)?,
            requests: row.get(4)?,
            error_requests: row.get(5)?,
            input_tokens: row.get(6)?,
            output_tokens: row.get(7)?,
            cache_read_tokens: row.get(8)?,
            cache_write_tokens: row.get(9)?,
            zero_output_reqs: row.get(10)?,
            latency_sum_ms: row.get(11)?,
            latency_count: row.get(12)?,
        })
    }

    /// Read all rollup buckets, ordered deterministically. Full snapshot used by
    /// tests; the detection layer uses the ranged [`Self::get_rollup_between`].
    #[allow(dead_code)]
    pub fn get_rollup_rows(&self) -> Result<Vec<RollupRow>> {
        let conn = self
            .read_conn
            .lock()
            .map_err(|e| anyhow::anyhow!("{}", e))?;
        let sql = format!(
            "SELECT {} FROM usage_rollup ORDER BY bucket_start, team_id, model, channel",
            Self::ROLLUP_READ_COLUMNS
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map([], Self::map_rollup_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Read rollup buckets with `start <= bucket_start < end` (half-open, so the
    /// current window can be excluded from its own baseline). The detection
    /// layer's baseline substrate — cheap because buckets are pre-aggregated.
    pub fn get_rollup_between(&self, start: &str, end: &str) -> Result<Vec<RollupRow>> {
        let conn = self
            .read_conn
            .lock()
            .map_err(|e| anyhow::anyhow!("{}", e))?;
        let sql = format!(
            "SELECT {} FROM usage_rollup WHERE bucket_start >= ?1 AND bucket_start < ?2 \
             ORDER BY bucket_start, team_id, model, channel",
            Self::ROLLUP_READ_COLUMNS
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(params![start, end], Self::map_rollup_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub fn log_usage(
        &self,
        request_id: Option<&str>,
        team_id: &str,
        router: &str,
        matched_rule: Option<&str>,
        channel: &str,
        model: &str,
        input_tokens: i64,
        output_tokens: i64,
        latency_ms: Option<f64>,
        fallback_triggered: bool,
        status: &str,
        status_code: Option<i64>,
        error_message: Option<&str>,
        provider_trace_id: Option<&str>,
        provider_error_body: Option<&str>,
        client: Option<&str>,
        user_agent: Option<&str>,
        cache_read_tokens: i64,
        cache_write_tokens: i64,
        req_hash: Option<&str>,
        session_key: Option<&str>,
    ) {
        self.log_usage_with_telemetry(
            request_id,
            team_id,
            router,
            matched_rule,
            channel,
            model,
            input_tokens,
            output_tokens,
            latency_ms,
            fallback_triggered,
            status,
            status_code,
            error_message,
            provider_trace_id,
            provider_error_body,
            client,
            user_agent,
            cache_read_tokens,
            cache_write_tokens,
            req_hash,
            session_key,
            &UsageTelemetry::default(),
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn log_usage_with_telemetry(
        &self,
        request_id: Option<&str>,
        team_id: &str,
        router: &str,
        matched_rule: Option<&str>,
        channel: &str,
        model: &str,
        input_tokens: i64,
        output_tokens: i64,
        latency_ms: Option<f64>,
        fallback_triggered: bool,
        status: &str,
        status_code: Option<i64>,
        error_message: Option<&str>,
        provider_trace_id: Option<&str>,
        provider_error_body: Option<&str>,
        client: Option<&str>,
        user_agent: Option<&str>,
        cache_read_tokens: i64,
        cache_write_tokens: i64,
        req_hash: Option<&str>,
        session_key: Option<&str>,
        telemetry: &UsageTelemetry,
    ) {
        let timestamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let model_lower = model.to_lowercase();
        let upstream_model = telemetry.upstream_model.as_deref().map(str::to_lowercase);
        let attempt_count = telemetry.attempt_count.max(1);

        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute(
                "INSERT INTO usage_records (timestamp, request_id, team_id, router, matched_rule, channel, model, input_tokens, output_tokens, latency_ms, fallback_triggered, status, status_code, error_message, provider_trace_id, provider_error_body, client, user_agent, cache_read_tokens, cache_write_tokens, req_hash, session_key, is_stream, ttft_ms, total_latency_ms, upstream_model, protocol, endpoint, attempt_count)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29)",
                params![
                    timestamp,
                    request_id,
                    team_id,
                    router,
                    matched_rule,
                    channel,
                    model_lower,
                    input_tokens,
                    output_tokens,
                    latency_ms,
                    if fallback_triggered { 1 } else { 0 },
                    status,
                    status_code,
                    error_message,
                    provider_trace_id,
                    provider_error_body,
                    client,
                    user_agent,
                    cache_read_tokens,
                    cache_write_tokens,
                    req_hash,
                    session_key,
                    if telemetry.is_stream { 1 } else { 0 },
                    telemetry.ttft_ms,
                    telemetry.total_latency_ms,
                    upstream_model,
                    telemetry.protocol.as_deref(),
                    telemetry.endpoint.as_deref(),
                    attempt_count,
                ],
            );
        }
    }

    pub fn log_request(&self, route: &str, router: &str) {
        let timestamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();

        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute(
                "INSERT INTO metrics_requests (timestamp, route, router) VALUES (?1, ?2, ?3)",
                params![timestamp, route, router],
            );
        }
    }

    pub fn log_error(&self, route: &str, router: &str) {
        let timestamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();

        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute(
                "INSERT INTO metrics_errors (timestamp, route, router) VALUES (?1, ?2, ?3)",
                params![timestamp, route, router],
            );
        }
    }

    pub fn log_fallback(&self, router: &str, channel: &str) {
        let timestamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();

        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute(
                "INSERT INTO metrics_fallbacks (timestamp, router, channel) VALUES (?1, ?2, ?3)",
                params![timestamp, router, channel],
            );
        }
    }

    pub fn log_latency(&self, route: &str, router: &str, channel: &str, latency_ms: f64) {
        let timestamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();

        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute(
                "INSERT INTO metrics_latency (timestamp, route, router, channel, latency_ms) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![timestamp, route, router, channel, latency_ms],
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn upsert_gemini_replay_turn(
        &self,
        cache_key: &str,
        team_id: &str,
        model: &str,
        tool_use_id: &str,
        assistant_content_json: &str,
        prior_messages_json: &str,
        ttl: Duration,
    ) {
        let now = chrono::Utc::now().timestamp();
        let expires_at = now.saturating_add(ttl.as_secs().min(i64::MAX as u64) as i64);

        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute(
                "INSERT INTO gemini_replay_turns (
                    cache_key, team_id, model, tool_use_id, assistant_content_json,
                    prior_messages_json, created_at, last_accessed_at, expires_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(cache_key) DO UPDATE SET
                    team_id = excluded.team_id,
                    model = excluded.model,
                    tool_use_id = excluded.tool_use_id,
                    assistant_content_json = excluded.assistant_content_json,
                    prior_messages_json = excluded.prior_messages_json,
                    last_accessed_at = excluded.last_accessed_at,
                    expires_at = excluded.expires_at",
                params![
                    cache_key,
                    team_id,
                    model,
                    tool_use_id,
                    assistant_content_json,
                    prior_messages_json,
                    now,
                    now,
                    expires_at,
                ],
            );
            let _ = conn.execute(
                "DELETE FROM gemini_replay_turns WHERE expires_at <= ?1",
                params![now],
            );
        }
    }

    pub fn get_gemini_replay_turn(
        &self,
        cache_key: &str,
        ttl: Duration,
    ) -> Option<GeminiReplayTurnRecord> {
        let now = chrono::Utc::now().timestamp();
        let expires_at = now.saturating_add(ttl.as_secs().min(i64::MAX as u64) as i64);

        let conn = self.conn.lock().ok()?;
        let mut stmt = conn
            .prepare(
                "SELECT assistant_content_json, prior_messages_json
                 FROM gemini_replay_turns
                 WHERE cache_key = ?1 AND expires_at > ?2",
            )
            .ok()?;
        let row = stmt
            .query_row(params![cache_key, now], |row| {
                Ok(GeminiReplayTurnRecord {
                    assistant_content_json: row.get(0)?,
                    prior_messages_json: row.get(1)?,
                })
            })
            .ok()?;
        let _ = conn.execute(
            "UPDATE gemini_replay_turns SET last_accessed_at = ?2, expires_at = ?3 WHERE cache_key = ?1",
            params![cache_key, now, expires_at],
        );
        Some(row)
    }

    pub fn upsert_response_route(&self, record: &ResponseRouteRecord, ttl: Duration) -> Result<()> {
        let now = chrono::Utc::now().timestamp();
        let expires_at = now.saturating_add(ttl.as_secs().min(i64::MAX as u64) as i64);
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{}", e))?;
        conn.execute(
            "INSERT INTO response_routes (
                team_id, response_id, router, channel, model, session_key,
                created_at, last_accessed_at, expires_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(team_id, response_id) DO UPDATE SET
                router = excluded.router,
                channel = excluded.channel,
                model = excluded.model,
                session_key = excluded.session_key,
                last_accessed_at = excluded.last_accessed_at,
                expires_at = excluded.expires_at",
            params![
                record.team_id,
                record.response_id,
                record.router,
                record.channel,
                record.model,
                record.session_key,
                now,
                now,
                expires_at,
            ],
        )?;
        let _ = conn.execute(
            "DELETE FROM response_routes WHERE expires_at <= ?1",
            params![now],
        );
        Ok(())
    }

    pub fn get_response_route(
        &self,
        team_id: &str,
        response_id: &str,
        ttl: Duration,
    ) -> Result<Option<ResponseRouteRecord>> {
        let now = chrono::Utc::now().timestamp();
        let expires_at = now.saturating_add(ttl.as_secs().min(i64::MAX as u64) as i64);
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{}", e))?;
        let row = conn
            .query_row(
                "SELECT team_id, response_id, router, channel, model, session_key
                 FROM response_routes
                 WHERE team_id = ?1 AND response_id = ?2 AND expires_at > ?3",
                params![team_id, response_id, now],
                |row| {
                    Ok(ResponseRouteRecord {
                        team_id: row.get(0)?,
                        response_id: row.get(1)?,
                        router: row.get(2)?,
                        channel: row.get(3)?,
                        model: row.get(4)?,
                        session_key: row.get(5)?,
                    })
                },
            )
            .optional()?;
        if row.is_some() {
            let _ = conn.execute(
                "UPDATE response_routes
                 SET last_accessed_at = ?3, expires_at = ?4
                 WHERE team_id = ?1 AND response_id = ?2",
                params![team_id, response_id, now, expires_at],
            );
        }
        Ok(row)
    }

    pub fn delete_response_route(&self, team_id: &str, response_id: &str) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{}", e))?;
        conn.execute(
            "DELETE FROM response_routes WHERE team_id = ?1 AND response_id = ?2",
            params![team_id, response_id],
        )?;
        Ok(())
    }

    #[cfg(test)]
    pub fn cleanup_expired_response_routes(&self) -> Result<usize> {
        let now = chrono::Utc::now().timestamp();
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{}", e))?;
        let deleted = conn.execute(
            "DELETE FROM response_routes WHERE expires_at <= ?1",
            params![now],
        )?;
        Ok(deleted)
    }

    // Query methods for dashboard

    /// Column list for `usage_records` reads, kept in lock-step with
    /// [`Self::map_usage_record`]'s positional `row.get(N)` indices.
    const USAGE_RECORD_COLUMNS: &'static str = "id, timestamp, request_id, team_id, router, matched_rule, channel, model, input_tokens, output_tokens, latency_ms, fallback_triggered, status, status_code, error_message, provider_trace_id, provider_error_body, client, user_agent, cache_read_tokens, cache_write_tokens, req_hash, session_key, is_stream, ttft_ms, total_latency_ms, upstream_model, protocol, endpoint, attempt_count";

    /// Map one `usage_records` row (selected via [`Self::USAGE_RECORD_COLUMNS`])
    /// into a [`UsageRecord`]. Single source of truth for column ordering.
    fn map_usage_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<UsageRecord> {
        let channel: String = row.get(6)?;
        Ok(UsageRecord {
            id: row.get(0)?,
            timestamp: row.get(1)?,
            request_id: row.get(2)?,
            team_id: row.get(3)?,
            router: row.get(4)?,
            matched_rule: row.get(5)?,
            final_channel: channel.clone(),
            channel,
            model: row.get(7)?,
            input_tokens: row.get(8)?,
            output_tokens: row.get(9)?,
            latency_ms: row.get(10)?,
            fallback_triggered: row.get::<_, i64>(11)? > 0,
            status: row.get(12)?,
            status_code: row.get(13)?,
            error_message: row.get(14)?,
            provider_trace_id: row.get(15)?,
            provider_error_body: row.get(16)?,
            client: row.get(17)?,
            user_agent: row.get(18)?,
            cache_read_tokens: row.get(19)?,
            cache_write_tokens: row.get(20)?,
            req_hash: row.get(21)?,
            session_key: row.get(22)?,
            is_stream: row.get::<_, i64>(23).unwrap_or(0) > 0,
            ttft_ms: row.get(24)?,
            total_latency_ms: row.get(25)?,
            upstream_model: row.get(26)?,
            protocol: row.get(27)?,
            endpoint: row.get(28)?,
            attempt_count: row.get::<_, i64>(29).unwrap_or(1).max(1),
        })
    }

    pub fn get_usage_record_by_id(&self, id: i64) -> Result<Option<UsageRecord>> {
        let conn = self
            .read_conn
            .lock()
            .map_err(|e| anyhow::anyhow!("{}", e))?;
        let sql = format!(
            "SELECT {} FROM usage_records WHERE id = ?1",
            Self::USAGE_RECORD_COLUMNS
        );
        let row = conn
            .query_row(&sql, params![id], Self::map_usage_record)
            .optional()?;
        Ok(row)
    }

    pub fn get_channel_model_token_totals(
        &self,
        query: &UsageRecordQuery,
    ) -> Result<Vec<ChannelModelTokenTotals>> {
        let conn = self
            .read_conn
            .lock()
            .map_err(|e| anyhow::anyhow!("{}", e))?;
        let (where_clause, params_vec) = Self::build_usage_record_filters(query, false);
        let refs: Vec<&dyn rusqlite::ToSql> = params_vec.iter().map(|p| p.as_ref()).collect();
        let sql = format!(
            "SELECT channel, model, \
                    COALESCE(SUM(MAX(input_tokens, 0)), 0), \
                    COALESCE(SUM(MAX(output_tokens, 0)), 0), \
                    COALESCE(SUM(MAX(cache_read_tokens, 0)), 0), \
                    COALESCE(SUM(MAX(cache_write_tokens, 0)), 0) \
             FROM usage_records WHERE 1=1{where_clause} \
             GROUP BY channel, model"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(refs.as_slice(), |row| {
                Ok(ChannelModelTokenTotals {
                    channel: row.get(0)?,
                    model: row.get(1)?,
                    input_tokens: row.get(2)?,
                    output_tokens: row.get(3)?,
                    cache_read_tokens: row.get(4)?,
                    cache_write_tokens: row.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn get_usage_records(
        &self,
        team_id: Option<&str>,
        router: Option<&str>,
        channel: Option<&str>,
        model: Option<&str>,
        status: Option<&str>,
        start_date: Option<&str>,
        end_date: Option<&str>,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<UsageRecord>, i64)> {
        let conn = self
            .read_conn
            .lock()
            .map_err(|e| anyhow::anyhow!("{}", e))?;
        let query = UsageRecordQuery {
            team_id: team_id.map(str::to_owned),
            team_ids: None,
            router: router.map(str::to_owned),
            channel: channel.map(str::to_owned),
            model: model.map(str::to_owned),
            status: status.map(str::to_owned),
            client: None,
            session_key: None,
            start_time: start_date.map(str::to_owned),
            end_time: end_date.map(str::to_owned),
        };
        let (where_clause, count_params_vec) = Self::build_usage_record_filters(&query, true);

        // Get total count
        let count_sql = format!(
            "SELECT COUNT(*) FROM usage_records WHERE 1=1{}",
            where_clause
        );
        let count_params_refs: Vec<&dyn rusqlite::ToSql> =
            count_params_vec.iter().map(|p| p.as_ref()).collect();
        let total: i64 =
            conn.query_row(&count_sql, count_params_refs.as_slice(), |row| row.get(0))?;

        // Get records
        let mut sql = format!(
            "SELECT {} FROM usage_records WHERE 1=1",
            Self::USAGE_RECORD_COLUMNS
        );
        sql.push_str(&where_clause);
        sql.push_str(" ORDER BY timestamp DESC, id DESC LIMIT ? OFFSET ?");

        let mut params_vec = count_params_vec;
        params_vec.push(Box::new(limit));
        params_vec.push(Box::new(offset));
        let params_refs: Vec<&dyn rusqlite::ToSql> =
            params_vec.iter().map(|p| p.as_ref()).collect();

        let mut stmt = conn.prepare(&sql)?;
        let records = stmt
            .query_map(params_refs.as_slice(), Self::map_usage_record)?
            .filter_map(|r| r.ok())
            .collect();

        Ok((records, total))
    }

    pub fn get_usage_records_for_analytics(
        &self,
        query: &UsageRecordQuery,
    ) -> Result<Vec<UsageRecord>> {
        let conn = self
            .read_conn
            .lock()
            .map_err(|e| anyhow::anyhow!("{}", e))?;
        let (where_clause, params_vec) = Self::build_usage_record_filters(query, false);
        let mut sql = format!(
            "SELECT {} FROM usage_records WHERE 1=1",
            Self::USAGE_RECORD_COLUMNS
        );
        sql.push_str(&where_clause);

        sql.push_str(" ORDER BY timestamp DESC, id DESC");

        let params_refs: Vec<&dyn rusqlite::ToSql> =
            params_vec.iter().map(|p| p.as_ref()).collect();

        let mut stmt = conn.prepare(&sql)?;
        let records = stmt
            .query_map(params_refs.as_slice(), Self::map_usage_record)?
            .filter_map(|r| r.ok())
            .collect();

        Ok(records)
    }

    /// Bounded page of usage records for the dashboard's records view, plus the
    /// `total`, `new_records` and `latest_cursor` it needs — all computed in
    /// SQL so polling never materializes the whole window into memory. Uses the
    /// exact-timestamp filters (not date-only), matching the analytics view.
    pub fn get_usage_records_page(
        &self,
        query: &UsageRecordQuery,
        limit: i64,
        offset: i64,
        since_timestamp: Option<&str>,
        since_id: Option<i64>,
    ) -> Result<UsageRecordPage> {
        let conn = self
            .read_conn
            .lock()
            .map_err(|e| anyhow::anyhow!("{}", e))?;
        let (where_clause, params_vec) = Self::build_usage_record_filters(query, false);
        let params_refs: Vec<&dyn rusqlite::ToSql> =
            params_vec.iter().map(|p| p.as_ref()).collect();

        // Total rows in the window.
        let total: i64 = conn.query_row(
            &format!("SELECT COUNT(*) FROM usage_records WHERE 1=1{where_clause}"),
            params_refs.as_slice(),
            |row| row.get(0),
        )?;

        // Newest row in the window → the cursor clients poll against.
        let latest_cursor = conn
            .query_row(
                &format!(
                    "SELECT id, timestamp FROM usage_records WHERE 1=1{where_clause} ORDER BY timestamp DESC, id DESC LIMIT 1"
                ),
                params_refs.as_slice(),
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?;

        // Count of rows strictly newer than the client's last-seen cursor.
        let new_records = match (since_timestamp, since_id) {
            (Some(ts), Some(id)) => {
                let (_, mut p) = Self::build_usage_record_filters(query, false);
                p.push(Box::new(ts.to_string()));
                p.push(Box::new(ts.to_string()));
                p.push(Box::new(id));
                let refs: Vec<&dyn rusqlite::ToSql> = p.iter().map(|b| b.as_ref()).collect();
                conn.query_row(
                    &format!(
                        "SELECT COUNT(*) FROM usage_records WHERE 1=1{where_clause} AND (timestamp > ? OR (timestamp = ? AND id > ?))"
                    ),
                    refs.as_slice(),
                    |row| row.get(0),
                )?
            }
            _ => 0,
        };

        // The page itself.
        let (_, mut data_params) = Self::build_usage_record_filters(query, false);
        data_params.push(Box::new(limit));
        data_params.push(Box::new(offset));
        let data_refs: Vec<&dyn rusqlite::ToSql> = data_params.iter().map(|b| b.as_ref()).collect();
        let mut stmt = conn.prepare(&format!(
            "SELECT {} FROM usage_records WHERE 1=1{where_clause} ORDER BY timestamp DESC, id DESC LIMIT ? OFFSET ?",
            Self::USAGE_RECORD_COLUMNS
        ))?;
        let records = stmt
            .query_map(data_refs.as_slice(), Self::map_usage_record)?
            .filter_map(|r| r.ok())
            .collect();

        Ok(UsageRecordPage {
            records,
            total,
            new_records,
            latest_cursor,
        })
    }

    /// Single-query aggregate over a usage window — request count, total tokens,
    /// error count and average latency. Lets the overview's period-over-period
    /// deltas compare windows without loading every row of the previous window.
    pub fn get_usage_aggregate(&self, query: &UsageRecordQuery) -> Result<UsageAggregate> {
        let conn = self
            .read_conn
            .lock()
            .map_err(|e| anyhow::anyhow!("{}", e))?;
        let (where_clause, params_vec) = Self::build_usage_record_filters(query, false);
        let refs: Vec<&dyn rusqlite::ToSql> = params_vec.iter().map(|p| p.as_ref()).collect();
        let agg = conn.query_row(
            &format!(
                "SELECT \
                   COUNT(*), \
                   COALESCE(SUM(MAX(input_tokens, 0) + MAX(output_tokens, 0) + MAX(cache_read_tokens, 0) + MAX(cache_write_tokens, 0)), 0), \
                   COALESCE(SUM(CASE WHEN status IN ('error', 'fallback_error') THEN 1 ELSE 0 END), 0), \
                   COALESCE(AVG(latency_ms), 0) \
                 FROM usage_records WHERE 1=1{where_clause}"
            ),
            refs.as_slice(),
            |row| {
                Ok(UsageAggregate {
                    requests: row.get(0)?,
                    total_tokens: row.get(1)?,
                    error_count: row.get(2)?,
                    avg_latency_ms: row.get(3)?,
                })
            },
        )?;
        Ok(agg)
    }

    /// Count successful requests and input+output tokens for a single team
    /// since `since_timestamp` (`%Y-%m-%d %H:%M:%S` local time).
    pub fn get_team_period_usage(
        &self,
        team_id: &str,
        since_timestamp: &str,
    ) -> Result<(u64, u64)> {
        let conn = self
            .read_conn
            .lock()
            .map_err(|e| anyhow::anyhow!("{}", e))?;
        let (reqs, toks): (i64, i64) = conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(MAX(input_tokens, 0) + MAX(output_tokens, 0)), 0) \
             FROM usage_records \
             WHERE team_id = ?1 AND timestamp >= ?2 AND status NOT IN ('error', 'fallback_error')",
            params![team_id, since_timestamp],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok((reqs.max(0) as u64, toks.max(0) as u64))
    }

    /// Return day-to-date and month-to-date usage for every active team.
    pub fn get_all_teams_period_usage(
        &self,
        day_start: &str,
        month_start: &str,
    ) -> Result<std::collections::HashMap<String, TeamPeriodUsage>> {
        let conn = self
            .read_conn
            .lock()
            .map_err(|e| anyhow::anyhow!("{}", e))?;
        let mut out: std::collections::HashMap<String, TeamPeriodUsage> =
            std::collections::HashMap::new();

        {
            let mut stmt = conn.prepare(
                "SELECT team_id, COUNT(*), COALESCE(SUM(MAX(input_tokens, 0) + MAX(output_tokens, 0)), 0) \
                 FROM usage_records \
                 WHERE timestamp >= ?1 AND status NOT IN ('error', 'fallback_error') \
                 GROUP BY team_id",
            )?;
            let rows = stmt.query_map(params![month_start], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?.max(0) as u64,
                    row.get::<_, i64>(2)?.max(0) as u64,
                ))
            })?;
            for row in rows {
                let (team_id, reqs, toks) = row?;
                let entry = out.entry(team_id).or_default();
                entry.month_requests = reqs;
                entry.month_tokens = toks;
            }
        }

        {
            let mut stmt = conn.prepare(
                "SELECT team_id, COUNT(*), COALESCE(SUM(MAX(input_tokens, 0) + MAX(output_tokens, 0)), 0) \
                 FROM usage_records \
                 WHERE timestamp >= ?1 AND status NOT IN ('error', 'fallback_error') \
                 GROUP BY team_id",
            )?;
            let rows = stmt.query_map(params![day_start], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?.max(0) as u64,
                    row.get::<_, i64>(2)?.max(0) as u64,
                ))
            })?;
            for row in rows {
                let (team_id, reqs, toks) = row?;
                let entry = out.entry(team_id).or_default();
                entry.day_requests = reqs;
                entry.day_tokens = toks;
            }
        }

        Ok(out)
    }

    /// Dry-run a candidate limit policy against historical usage over the past
    /// `days` days (default 7, clamped to 1..=90).
    pub fn simulate_limit_policy(
        &self,
        limits: &crate::config::EffectiveLimit,
        team_filter: Option<&[String]>,
        days: u32,
    ) -> Result<LimitSimulationResult> {
        let window_days = days.clamp(1, 90);
        let since = (chrono::Local::now() - chrono::Duration::days(window_days as i64))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        let allowed_set: Option<std::collections::HashSet<&str>> =
            team_filter.map(|list| list.iter().map(String::as_str).collect());

        let conn = self
            .read_conn
            .lock()
            .map_err(|e| anyhow::anyhow!("{}", e))?;

        let mut per_user: std::collections::HashMap<String, SimulationUserHit> =
            std::collections::HashMap::new();
        let mut rpm_hit_minutes = 0u64;
        let mut tpm_hit_minutes = 0u64;
        let mut rpd_hit_days = 0u64;
        let mut tpd_hit_days = 0u64;

        // Minute buckets
        {
            let mut stmt = conn.prepare(
                "SELECT team_id, substr(timestamp, 1, 16) AS m, COUNT(*), \
                        COALESCE(SUM(MAX(input_tokens, 0) + MAX(output_tokens, 0)), 0) \
                 FROM usage_records \
                 WHERE timestamp >= ?1 AND status NOT IN ('error', 'fallback_error') \
                 GROUP BY team_id, m",
            )?;
            let rows = stmt.query_map(params![since], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(2)?.max(0) as u64,
                    row.get::<_, i64>(3)?.max(0) as u64,
                ))
            })?;
            for row in rows {
                let (team_id, rpm, tpm) = row?;
                if let Some(ref set) = allowed_set
                    && !set.contains(team_id.as_str())
                {
                    continue;
                }
                let hit = per_user
                    .entry(team_id.clone())
                    .or_insert_with(|| SimulationUserHit {
                        team_id,
                        ..SimulationUserHit::default()
                    });
                hit.peak_rpm = hit.peak_rpm.max(rpm);
                hit.peak_tpm = hit.peak_tpm.max(tpm);
                if limits.rpm.is_some_and(|l| rpm > l as u64) {
                    rpm_hit_minutes += 1;
                }
                if limits.tpm.is_some_and(|l| tpm > l as u64) {
                    tpm_hit_minutes += 1;
                }
            }
        }

        // Day buckets
        {
            let mut stmt = conn.prepare(
                "SELECT team_id, substr(timestamp, 1, 10) AS d, COUNT(*), \
                        COALESCE(SUM(MAX(input_tokens, 0) + MAX(output_tokens, 0)), 0) \
                 FROM usage_records \
                 WHERE timestamp >= ?1 AND status NOT IN ('error', 'fallback_error') \
                 GROUP BY team_id, d",
            )?;
            let rows = stmt.query_map(params![since], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(2)?.max(0) as u64,
                    row.get::<_, i64>(3)?.max(0) as u64,
                ))
            })?;
            for row in rows {
                let (team_id, rpd, tpd) = row?;
                if let Some(ref set) = allowed_set
                    && !set.contains(team_id.as_str())
                {
                    continue;
                }
                let hit = per_user
                    .entry(team_id.clone())
                    .or_insert_with(|| SimulationUserHit {
                        team_id,
                        ..SimulationUserHit::default()
                    });
                hit.peak_rpd = hit.peak_rpd.max(rpd);
                hit.peak_tpd = hit.peak_tpd.max(tpd);
                hit.total_requests_7d = hit.total_requests_7d.saturating_add(rpd);
                hit.total_tokens_7d = hit.total_tokens_7d.saturating_add(tpd);
                if limits.rpd.is_some_and(|l| rpd > l) {
                    rpd_hit_days += 1;
                }
                if limits.tpd.is_some_and(|l| tpd > l) {
                    tpd_hit_days += 1;
                }
            }
        }

        let evaluated_users = per_user.len();
        let mut affected_users: Vec<SimulationUserHit> = Vec::new();
        for mut user in per_user.into_values() {
            if limits.rpm.is_some_and(|l| user.peak_rpm > l as u64) {
                user.exceeded_dimensions.push("rpm");
            }
            if limits.tpm.is_some_and(|l| user.peak_tpm > l as u64) {
                user.exceeded_dimensions.push("tpm");
            }
            if limits.rpd.is_some_and(|l| user.peak_rpd > l) {
                user.exceeded_dimensions.push("rpd");
            }
            if limits.tpd.is_some_and(|l| user.peak_tpd > l) {
                user.exceeded_dimensions.push("tpd");
            }
            let projected_reqs = user.total_requests_7d.saturating_mul(30) / window_days as u64;
            let projected_toks = user.total_tokens_7d.saturating_mul(30) / window_days as u64;
            if limits.rpmo.is_some_and(|l| projected_reqs > l) {
                user.exceeded_dimensions.push("rpmo");
            }
            if limits.tpmo.is_some_and(|l| projected_toks > l) {
                user.exceeded_dimensions.push("tpmo");
            }
            if !user.exceeded_dimensions.is_empty() {
                affected_users.push(user);
            }
        }

        affected_users.sort_by(|a, b| {
            b.exceeded_dimensions
                .len()
                .cmp(&a.exceeded_dimensions.len())
                .then_with(|| b.total_tokens_7d.cmp(&a.total_tokens_7d))
        });
        let affected_users_count = affected_users.len();
        affected_users.truncate(50);

        Ok(LimitSimulationResult {
            window_days,
            evaluated_users,
            affected_users_count,
            rpm_hit_minutes,
            tpm_hit_minutes,
            rpd_hit_days,
            tpd_hit_days,
            affected_users,
        })
    }

    /// Distinct filter values present in a window, for the dashboard's filter
    /// dropdowns — `SELECT DISTINCT` per column instead of loading every row.
    pub fn get_filter_options(&self, query: &UsageRecordQuery) -> Result<FilterOptions> {
        let conn = self
            .read_conn
            .lock()
            .map_err(|e| anyhow::anyhow!("{}", e))?;
        let (where_clause, params_vec) = Self::build_usage_record_filters(query, false);

        // `column` is always a hardcoded constant below — no injection surface.
        let distinct = |column: &str, non_empty: bool| -> Result<Vec<String>> {
            let extra = if non_empty {
                format!(" AND {column} IS NOT NULL AND {column} != ''")
            } else {
                String::new()
            };
            let refs: Vec<&dyn rusqlite::ToSql> = params_vec.iter().map(|p| p.as_ref()).collect();
            let mut stmt = conn.prepare(&format!(
                "SELECT DISTINCT {column} FROM usage_records WHERE 1=1{where_clause}{extra} ORDER BY {column}"
            ))?;
            let rows = stmt
                .query_map(refs.as_slice(), |row| row.get::<_, String>(0))?
                .filter_map(|r| r.ok())
                .collect();
            Ok(rows)
        };

        Ok(FilterOptions {
            teams: distinct("team_id", false)?,
            models: distinct("model", false)?,
            routers: distinct("router", false)?,
            channels: distinct("channel", false)?,
            clients: distinct("client", true)?,
        })
    }

    fn build_usage_record_filters(
        query: &UsageRecordQuery,
        date_only: bool,
    ) -> (String, Vec<Box<dyn rusqlite::ToSql>>) {
        let mut where_clause = String::new();
        let mut params_vec: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();

        if let Some(team_id) = query.team_id.as_deref() {
            where_clause.push_str(" AND team_id = ?");
            params_vec.push(Box::new(team_id.to_string()));
        }
        if let Some(team_ids) = query.team_ids.as_deref() {
            if team_ids.is_empty() {
                where_clause.push_str(" AND 1=0");
            } else {
                let placeholders = vec!["?"; team_ids.len()].join(", ");
                where_clause.push_str(&format!(" AND team_id IN ({placeholders})"));
                for id in team_ids {
                    params_vec.push(Box::new(id.clone()));
                }
            }
        }
        if let Some(router) = query.router.as_deref() {
            where_clause.push_str(" AND router = ?");
            params_vec.push(Box::new(router.to_string()));
        }
        if let Some(channel) = query.channel.as_deref() {
            where_clause.push_str(" AND channel = ?");
            params_vec.push(Box::new(channel.to_string()));
        }
        if let Some(model) = query.model.as_deref() {
            where_clause.push_str(" AND model = ?");
            params_vec.push(Box::new(model.to_string()));
        }
        if let Some(client) = query.client.as_deref() {
            where_clause.push_str(" AND client = ?");
            params_vec.push(Box::new(client.to_string()));
        }
        if let Some(session_key) = query.session_key.as_deref() {
            where_clause.push_str(" AND session_key = ?");
            params_vec.push(Box::new(session_key.to_string()));
        }
        if let Some(status) = query.status.as_deref() {
            match status {
                "errors" => {
                    where_clause.push_str(" AND status IN ('error', 'fallback_error')");
                }
                "fallbacks" => {
                    where_clause.push_str(" AND fallback_triggered = 1");
                }
                _ => {
                    where_clause.push_str(" AND status = ?");
                    params_vec.push(Box::new(status.to_string()));
                }
            }
        }
        if let Some(start_time) = query.start_time.as_deref() {
            if date_only {
                where_clause.push_str(" AND date(timestamp) >= date(?)");
            } else {
                where_clause.push_str(" AND timestamp >= ?");
            }
            params_vec.push(Box::new(start_time.to_string()));
        }
        if let Some(end_time) = query.end_time.as_deref() {
            if date_only {
                where_clause.push_str(" AND date(timestamp) <= date(?)");
            } else {
                where_clause.push_str(" AND timestamp <= ?");
            }
            params_vec.push(Box::new(end_time.to_string()));
        }

        (where_clause, params_vec)
    }

    #[allow(dead_code)]
    pub fn get_usage_summary(
        &self,
        team_id: Option<&str>,
        router: Option<&str>,
        channel: Option<&str>,
    ) -> Result<UsageSummary> {
        let conn = self
            .read_conn
            .lock()
            .map_err(|e| anyhow::anyhow!("{}", e))?;

        let mut sql = String::from(
            "SELECT SUM(input_tokens), SUM(output_tokens), COUNT(*) FROM usage_records WHERE 1=1",
        );
        let mut params_vec: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();

        if let Some(team_id) = team_id {
            sql.push_str(" AND team_id = ?");
            params_vec.push(Box::new(team_id.to_string()));
        }
        if let Some(router) = router {
            sql.push_str(" AND router = ?");
            params_vec.push(Box::new(router.to_string()));
        }
        if let Some(channel) = channel {
            sql.push_str(" AND channel = ?");
            params_vec.push(Box::new(channel.to_string()));
        }

        let params_refs: Vec<&dyn rusqlite::ToSql> =
            params_vec.iter().map(|p| p.as_ref()).collect();

        let mut stmt = conn.prepare(&sql)?;
        let result = stmt.query_row(params_refs.as_slice(), |row| {
            Ok(UsageSummary {
                total_input_tokens: row.get::<_, i64>(0).unwrap_or(0),
                total_output_tokens: row.get::<_, i64>(1).unwrap_or(0),
                total_requests: row.get::<_, i64>(2).unwrap_or(0),
            })
        })?;

        Ok(result)
    }

    pub fn get_metrics_summary(&self) -> Result<MetricsSummary> {
        let conn = self
            .read_conn
            .lock()
            .map_err(|e| anyhow::anyhow!("{}", e))?;

        let total_requests: i64 = conn
            .query_row("SELECT COUNT(*) FROM metrics_requests", [], |row| {
                row.get(0)
            })
            .unwrap_or(0);

        let total_errors: i64 = conn
            .query_row("SELECT COUNT(*) FROM metrics_errors", [], |row| row.get(0))
            .unwrap_or(0);

        let total_fallbacks: i64 = conn
            .query_row("SELECT COUNT(*) FROM metrics_fallbacks", [], |row| {
                row.get(0)
            })
            .unwrap_or(0);

        let avg_latency: f64 = conn
            .query_row("SELECT AVG(latency_ms) FROM metrics_latency", [], |row| {
                row.get(0)
            })
            .unwrap_or(0.0);

        let p95_latency_ms = self.percentile_latency(&conn, 0.95).unwrap_or(0.0);

        Ok(MetricsSummary {
            total_requests,
            total_errors,
            total_fallbacks,
            avg_latency_ms: avg_latency,
            error_rate: if total_requests > 0 {
                (total_errors as f64 / total_requests as f64) * 100.0
            } else {
                0.0
            },
            p95_latency_ms,
        })
    }

    pub fn get_trends(
        &self,
        period: &str,
        start_date: Option<&str>,
        end_date: Option<&str>,
    ) -> Result<Vec<TrendData>> {
        let conn = self
            .read_conn
            .lock()
            .map_err(|e| anyhow::anyhow!("{}", e))?;

        let date_format = match period {
            "weekly" => "%Y-W%W",
            "monthly" => "%Y-%m",
            _ => "%Y-%m-%d", // daily
        };

        let mut sql = format!(
            "SELECT
                requests.date as date,
                requests.requests as requests,
                COALESCE(usage.input_tokens, 0) as input_tokens,
                COALESCE(usage.output_tokens, 0) as output_tokens,
                COALESCE(errors.total_errors, 0) as total_errors,
                COALESCE(fallbacks.total_fallbacks, 0) as total_fallbacks,
                COALESCE(latency.avg_latency_ms, 0) as avg_latency_ms
             FROM (
                SELECT strftime('{fmt}', timestamp) as date, COUNT(*) as requests
                FROM metrics_requests
                WHERE 1=1",
            fmt = date_format
        );
        let mut params_vec: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();

        if let Some(start) = start_date {
            sql.push_str(" AND timestamp >= ?");
            params_vec.push(Box::new(format!("{} 00:00:00", start)));
        }
        if let Some(end) = end_date {
            sql.push_str(" AND timestamp <= ?");
            params_vec.push(Box::new(format!("{} 23:59:59", end)));
        }

        sql.push_str(" GROUP BY date ) requests ");

        sql.push_str(&format!(
            "LEFT JOIN (
                SELECT strftime('{fmt}', timestamp) as date,
                       COALESCE(SUM(input_tokens), 0) as input_tokens,
                       COALESCE(SUM(output_tokens), 0) as output_tokens
                FROM usage_records
                WHERE 1=1",
            fmt = date_format
        ));
        if let Some(start) = start_date {
            sql.push_str(" AND timestamp >= ?");
            params_vec.push(Box::new(format!("{} 00:00:00", start)));
        }
        if let Some(end) = end_date {
            sql.push_str(" AND timestamp <= ?");
            params_vec.push(Box::new(format!("{} 23:59:59", end)));
        }
        sql.push_str(" GROUP BY date ) usage ON usage.date = requests.date ");

        sql.push_str(&format!(
            "LEFT JOIN (
                SELECT strftime('{fmt}', timestamp) as date, COUNT(*) as total_errors
                FROM metrics_errors
                WHERE 1=1",
            fmt = date_format
        ));
        if let Some(start) = start_date {
            sql.push_str(" AND timestamp >= ?");
            params_vec.push(Box::new(format!("{} 00:00:00", start)));
        }
        if let Some(end) = end_date {
            sql.push_str(" AND timestamp <= ?");
            params_vec.push(Box::new(format!("{} 23:59:59", end)));
        }
        sql.push_str(" GROUP BY date ) errors ON errors.date = requests.date ");

        sql.push_str(&format!(
            "LEFT JOIN (
                SELECT strftime('{fmt}', timestamp) as date, COUNT(*) as total_fallbacks
                FROM metrics_fallbacks
                WHERE 1=1",
            fmt = date_format
        ));
        if let Some(start) = start_date {
            sql.push_str(" AND timestamp >= ?");
            params_vec.push(Box::new(format!("{} 00:00:00", start)));
        }
        if let Some(end) = end_date {
            sql.push_str(" AND timestamp <= ?");
            params_vec.push(Box::new(format!("{} 23:59:59", end)));
        }
        sql.push_str(" GROUP BY date ) fallbacks ON fallbacks.date = requests.date ");

        sql.push_str(&format!(
            "LEFT JOIN (
                SELECT strftime('{fmt}', timestamp) as date, AVG(latency_ms) as avg_latency_ms
                FROM metrics_latency
                WHERE 1=1",
            fmt = date_format
        ));
        if let Some(start) = start_date {
            sql.push_str(" AND timestamp >= ?");
            params_vec.push(Box::new(format!("{} 00:00:00", start)));
        }
        if let Some(end) = end_date {
            sql.push_str(" AND timestamp <= ?");
            params_vec.push(Box::new(format!("{} 23:59:59", end)));
        }

        sql.push_str(
            " GROUP BY date ) latency ON latency.date = requests.date ORDER BY requests.date ASC",
        );

        let params_refs: Vec<&dyn rusqlite::ToSql> =
            params_vec.iter().map(|p| p.as_ref()).collect();

        let mut stmt = conn.prepare(&sql)?;
        let mut trends = stmt
            .query_map(params_refs.as_slice(), |row| {
                Ok(TrendData {
                    date: row.get(0)?,
                    requests: row.get(1)?,
                    input_tokens: row.get(2)?,
                    output_tokens: row.get(3)?,
                    total_errors: row.get(4)?,
                    total_fallbacks: row.get(5)?,
                    avg_latency_ms: row.get(6)?,
                    p95_latency_ms: 0.0,
                })
            })?
            .filter_map(|r| r.ok())
            .collect::<Vec<_>>();

        let mut latency_sql = format!(
            "SELECT strftime('{fmt}', timestamp) as date, latency_ms
             FROM metrics_latency
             WHERE 1=1",
            fmt = date_format
        );
        let mut latency_params_vec: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();

        if let Some(start) = start_date {
            latency_sql.push_str(" AND timestamp >= ?");
            latency_params_vec.push(Box::new(format!("{} 00:00:00", start)));
        }
        if let Some(end) = end_date {
            latency_sql.push_str(" AND timestamp <= ?");
            latency_params_vec.push(Box::new(format!("{} 23:59:59", end)));
        }

        latency_sql.push_str(" ORDER BY date ASC, latency_ms ASC");

        let latency_params_refs: Vec<&dyn rusqlite::ToSql> =
            latency_params_vec.iter().map(|p| p.as_ref()).collect();
        let mut latency_stmt = conn.prepare(&latency_sql)?;
        let latency_rows = latency_stmt.query_map(latency_params_refs.as_slice(), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, f64>(1)?))
        })?;

        let mut latency_by_date: BTreeMap<String, Vec<f64>> = BTreeMap::new();
        for row in latency_rows {
            let (date, latency_ms) = row?;
            latency_by_date.entry(date).or_default().push(latency_ms);
        }

        for trend in &mut trends {
            if let Some(latencies) = latency_by_date.get(&trend.date)
                && !latencies.is_empty()
            {
                let rank = ((latencies.len() - 1) as f64 * 0.95).floor() as usize;
                trend.p95_latency_ms = latencies[rank];
            }
        }

        Ok(trends)
    }

    pub fn get_rankings(&self, by: &str, limit: i64) -> Result<Vec<RankingItem>> {
        let conn = self
            .read_conn
            .lock()
            .map_err(|e| anyhow::anyhow!("{}", e))?;

        let column = match by {
            "model" => "model",
            "channel" => "channel",
            "router" => "router",
            _ => "team_id",
        };

        let sql = format!(
            "SELECT
                {} as name,
                COUNT(*) as requests,
                COALESCE(SUM(input_tokens), 0) as input_tokens,
                COALESCE(SUM(output_tokens), 0) as output_tokens,
                COUNT(*) * 100.0 / (SELECT COUNT(*) FROM usage_records) as percentage
             FROM usage_records
             GROUP BY {}
             ORDER BY requests DESC
             LIMIT ?",
            column, column
        );

        let mut stmt = conn.prepare(&sql)?;
        let rankings = stmt
            .query_map([limit], |row| {
                Ok(RankingItem {
                    name: row.get(0)?,
                    requests: row.get(1)?,
                    input_tokens: row.get(2)?,
                    output_tokens: row.get(3)?,
                    percentage: row.get(4)?,
                })
            })?
            .filter_map(|r| r.ok())
            .collect();

        Ok(rankings)
    }

    fn percentile_latency(&self, conn: &Connection, percentile: f64) -> Result<f64> {
        let total_rows: i64 =
            conn.query_row("SELECT COUNT(*) FROM metrics_latency", [], |row| row.get(0))?;

        if total_rows == 0 {
            return Ok(0.0);
        }

        let clamped = percentile.clamp(0.0, 1.0);
        let rank = ((total_rows - 1) as f64 * clamped).floor() as i64;
        let latency = conn.query_row(
            "SELECT latency_ms FROM metrics_latency ORDER BY latency_ms ASC LIMIT 1 OFFSET ?1",
            [rank],
            |row| row.get(0),
        )?;

        Ok(latency)
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct UsageRecord {
    pub id: i64,
    pub timestamp: String,
    pub request_id: Option<String>,
    pub team_id: String,
    pub router: String,
    pub matched_rule: Option<String>,
    pub final_channel: String,
    pub channel: String,
    pub model: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub latency_ms: Option<f64>,
    pub fallback_triggered: bool,
    pub status: String,
    pub status_code: Option<i64>,
    pub error_message: Option<String>,
    pub provider_trace_id: Option<String>,
    pub provider_error_body: Option<String>,
    pub client: Option<String>,
    pub user_agent: Option<String>,
    /// Prompt-cache tokens billed at cache rates (Anthropic cache read, OpenAI
    /// cached prompt, Gemini cached content). Kept out of `input_tokens`.
    #[serde(default)]
    pub cache_read_tokens: i64,
    /// Cache-creation/write tokens (Anthropic `cache_creation_input_tokens`).
    #[serde(default)]
    pub cache_write_tokens: i64,
    /// One-way fingerprint of the request's semantic payload (blake3, 128-bit
    /// hex). `None` when profiling/hash_requests is off or the row predates it.
    /// Used only for same-user repeat detection; never carries prompt text.
    #[serde(default)]
    pub req_hash: Option<String>,
    /// One-way fingerprint of the conversation's stable prefix (`system` + first
    /// message). Identifies a multi-turn conversation across its requests — the
    /// same key session affinity routes on, but recorded for every request.
    /// `None` when the body carries no conversation array (or predates this).
    #[serde(default)]
    pub session_key: Option<String>,
    #[serde(default)]
    pub is_stream: bool,
    #[serde(default)]
    pub ttft_ms: Option<f64>,
    #[serde(default)]
    pub total_latency_ms: Option<f64>,
    #[serde(default)]
    pub upstream_model: Option<String>,
    #[serde(default)]
    pub protocol: Option<String>,
    #[serde(default)]
    pub endpoint: Option<String>,
    pub attempt_count: i64,
}

/// One aggregated hourly rollup bucket for a `(member, model, channel)`.
/// Produced by [`Database::get_rollup_rows`]; the substrate for behavior
/// baselines. `latency_sum_ms / latency_count` recover an average without
/// storing per-request latencies.
// Fields are read by the detection layer (`build_behavior_section`) and tests.
#[derive(Debug, Clone, serde::Serialize)]
pub struct RollupRow {
    pub bucket_start: String,
    pub team_id: String,
    pub model: String,
    pub channel: String,
    pub requests: i64,
    pub error_requests: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
    pub zero_output_reqs: i64,
    pub latency_sum_ms: f64,
    pub latency_count: i64,
}

/// A bounded page of usage records plus the counts the dashboard records view
/// needs, computed in SQL by [`Database::get_usage_records_page`].
pub struct UsageRecordPage {
    pub records: Vec<UsageRecord>,
    pub total: i64,
    pub new_records: i64,
    /// `(id, timestamp)` of the newest row in the window, if any.
    pub latest_cursor: Option<(i64, String)>,
}

/// Window aggregate from [`Database::get_usage_aggregate`].
pub struct UsageAggregate {
    pub requests: i64,
    pub total_tokens: i64,
    pub error_count: i64,
    pub avg_latency_ms: f64,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct TeamPeriodUsage {
    pub day_requests: u64,
    pub day_tokens: u64,
    pub month_requests: u64,
    pub month_tokens: u64,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct SimulationUserHit {
    pub team_id: String,
    pub peak_rpm: u64,
    pub peak_tpm: u64,
    pub peak_rpd: u64,
    pub peak_tpd: u64,
    pub total_requests_7d: u64,
    pub total_tokens_7d: u64,
    pub exceeded_dimensions: Vec<&'static str>,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct LimitSimulationResult {
    pub window_days: u32,
    pub evaluated_users: usize,
    pub affected_users_count: usize,
    pub rpm_hit_minutes: u64,
    pub tpm_hit_minutes: u64,
    pub rpd_hit_days: u64,
    pub tpd_hit_days: u64,
    pub affected_users: Vec<SimulationUserHit>,
}

/// Distinct filter values from [`Database::get_filter_options`].
pub struct FilterOptions {
    pub teams: Vec<String>,
    pub models: Vec<String>,
    pub routers: Vec<String>,
    pub channels: Vec<String>,
    pub clients: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct GeminiReplayTurnRecord {
    pub assistant_content_json: String,
    pub prior_messages_json: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseRouteRecord {
    pub team_id: String,
    pub response_id: String,
    pub router: String,
    pub channel: String,
    pub model: String,
    pub session_key: Option<String>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, serde::Serialize)]
pub struct UsageSummary {
    pub total_input_tokens: i64,
    pub total_output_tokens: i64,
    pub total_requests: i64,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct MetricsSummary {
    pub total_requests: i64,
    pub total_errors: i64,
    pub total_fallbacks: i64,
    pub avg_latency_ms: f64,
    pub error_rate: f64,
    pub p95_latency_ms: f64,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct TrendData {
    pub date: String,
    pub requests: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub total_errors: i64,
    pub total_fallbacks: i64,
    pub avg_latency_ms: f64,
    pub p95_latency_ms: f64,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct RankingItem {
    pub name: String,
    pub requests: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub percentage: f64,
}

#[cfg(test)]
mod tests {
    use super::Database;
    use crate::database::UsageRecordQuery;
    use rusqlite::params;
    use tempfile::tempdir;

    /// Insert one `usage_records` row with an explicit timestamp for rollup tests.
    #[allow(clippy::too_many_arguments)]
    fn insert_rec(
        db: &Database,
        timestamp: &str,
        team: &str,
        model: &str,
        channel: &str,
        input: i64,
        output: i64,
        status: &str,
    ) {
        let conn = db.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO usage_records (timestamp, team_id, router, channel, model, input_tokens, output_tokens, latency_ms, fallback_triggered, status, cache_read_tokens, cache_write_tokens)
             VALUES (?1, ?2, 'r', ?3, ?4, ?5, ?6, 100.0, 0, ?7, 0, 0)",
            params![timestamp, team, channel, model, input, output, status],
        )
        .unwrap();
    }

    #[test]
    fn rollup_backfill_aggregates_hourly_buckets() {
        let dir = tempdir().unwrap();
        let db = Database::new(Some(dir.path().to_string_lossy().into_owned())).unwrap();

        // alice / gpt-4o / chat — hour 09: a normal success, a zero-output
        // success, and an error; hour 10: one success. Plus bob in hour 09.
        insert_rec(
            &db,
            "2026-03-10 09:15:00",
            "alice",
            "gpt-4o",
            "chat",
            100,
            50,
            "success",
        );
        insert_rec(
            &db,
            "2026-03-10 09:45:00",
            "alice",
            "gpt-4o",
            "chat",
            10,
            0,
            "success",
        );
        insert_rec(
            &db,
            "2026-03-10 09:50:00",
            "alice",
            "gpt-4o",
            "chat",
            5,
            0,
            "error",
        );
        insert_rec(
            &db,
            "2026-03-10 10:05:00",
            "alice",
            "gpt-4o",
            "chat",
            200,
            100,
            "success",
        );
        insert_rec(
            &db,
            "2026-03-10 09:20:00",
            "bob",
            "gpt-4o",
            "chat",
            1,
            1,
            "success",
        );

        let n = db.backfill_rollup_if_empty().unwrap();
        assert_eq!(n, 3, "3 distinct (member, hour) buckets");

        let rows = db.get_rollup_rows().unwrap();
        let a09 = rows
            .iter()
            .find(|r| r.team_id == "alice" && r.bucket_start == "2026-03-10 09:00:00")
            .unwrap();
        assert_eq!(a09.requests, 3);
        assert_eq!(a09.error_requests, 1);
        assert_eq!(a09.input_tokens, 115); // 100 + 10 + 5
        assert_eq!(a09.output_tokens, 50); // 50 + 0 + 0
        assert_eq!(a09.zero_output_reqs, 1); // only the zero-output *success* with input>0

        let a10 = rows
            .iter()
            .find(|r| r.team_id == "alice" && r.bucket_start == "2026-03-10 10:00:00")
            .unwrap();
        assert_eq!(a10.requests, 1);
        assert_eq!(a10.input_tokens, 200);

        assert_eq!(rows.iter().filter(|r| r.team_id == "bob").count(), 1);
    }

    #[test]
    fn rollup_refresh_is_idempotent_and_backfill_is_noop_when_populated() {
        let dir = tempdir().unwrap();
        let db = Database::new(Some(dir.path().to_string_lossy().into_owned())).unwrap();

        // Stamp rows in the current hour so they fall inside the trailing window.
        let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        insert_rec(&db, &now, "alice", "gpt-4o", "chat", 100, 50, "success");
        insert_rec(&db, &now, "alice", "gpt-4o", "chat", 100, 50, "success");

        // Refreshing the same window twice must overwrite, not accumulate.
        db.rollup_usage(3).unwrap();
        db.rollup_usage(3).unwrap();

        let total: i64 = db
            .get_rollup_rows()
            .unwrap()
            .iter()
            .filter(|r| r.team_id == "alice")
            .map(|r| r.requests)
            .sum();
        assert_eq!(total, 2, "INSERT OR REPLACE must overwrite the bucket");

        // Backfill is a no-op once the rollup already has rows.
        assert_eq!(db.backfill_rollup_if_empty().unwrap(), 0);
    }

    #[test]
    fn prune_rollup_drops_only_old_buckets() {
        let dir = tempdir().unwrap();
        let db = Database::new(Some(dir.path().to_string_lossy().into_owned())).unwrap();

        insert_rec(
            &db,
            "2020-01-01 09:00:00",
            "alice",
            "gpt-4o",
            "chat",
            1,
            1,
            "success",
        );
        let recent = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        insert_rec(&db, &recent, "alice", "gpt-4o", "chat", 1, 1, "success");
        db.backfill_rollup_if_empty().unwrap();
        assert_eq!(db.get_rollup_rows().unwrap().len(), 2);

        assert_eq!(db.prune_rollup(30).unwrap(), 1);
        let rows = db.get_rollup_rows().unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].bucket_start.as_str() > "2020-12-31");

        // retention_days == 0 keeps everything.
        assert_eq!(db.prune_rollup(0).unwrap(), 0);
    }

    #[test]
    fn usage_records_are_sorted_by_latest_timestamp_first() {
        let dir = tempdir().expect("create temp dir");
        let db = Database::new(Some(dir.path().to_string_lossy().into_owned())).expect("create db");

        {
            let conn = db.conn.lock().expect("lock db");
            conn.execute(
                "INSERT INTO usage_records (timestamp, request_id, team_id, router, channel, model, input_tokens, output_tokens, latency_ms, fallback_triggered, status)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    "2026-03-10 09:00:00",
                    "req-error",
                    "team-a",
                    "primary",
                    "chat",
                    "gpt-4o",
                    10,
                    20,
                    123.0_f64,
                    0,
                    "error"
                ],
            )
            .expect("insert older error record");

            conn.execute(
                "INSERT INTO usage_records (timestamp, request_id, team_id, router, channel, model, input_tokens, output_tokens, latency_ms, fallback_triggered, status)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    "2026-03-11 09:00:00",
                    "req-success",
                    "team-a",
                    "primary",
                    "chat",
                    "gpt-4o",
                    10,
                    20,
                    100.0_f64,
                    0,
                    "success"
                ],
            )
            .expect("insert newer success record");
        }

        let (records, total) = db
            .get_usage_records(None, None, None, None, None, None, None, 20, 0)
            .expect("query usage records");

        assert_eq!(total, 2);
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].request_id.as_deref(), Some("req-success"));
        assert_eq!(records[1].request_id.as_deref(), Some("req-error"));
    }

    #[test]
    fn session_key_round_trips_through_log_usage() {
        let dir = tempdir().expect("create temp dir");
        let db = Database::new(Some(dir.path().to_string_lossy().into_owned())).expect("create db");

        // Two turns of one conversation share a session key; a third request
        // from a different conversation has its own. Rows with no conversation
        // array (e.g. the unbuffered gemini-native path) store NULL.
        for (request_id, session_key) in [
            ("req-turn-1", Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")),
            ("req-turn-2", Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")),
            ("req-other", Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")),
            ("req-none", None),
        ] {
            db.log_usage(
                Some(request_id),
                "team-a",
                "primary",
                Some("*"),
                "chat",
                "gpt-4o",
                10,
                20,
                Some(100.0),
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
                session_key,
            );
        }

        let (records, _) = db
            .get_usage_records(None, None, None, None, None, None, None, 20, 0)
            .expect("query usage records");

        let key_of = |id: &str| {
            records
                .iter()
                .find(|r| r.request_id.as_deref() == Some(id))
                .unwrap_or_else(|| panic!("missing {id}"))
                .session_key
                .clone()
        };
        assert_eq!(key_of("req-turn-1"), key_of("req-turn-2"));
        assert_ne!(key_of("req-turn-1"), key_of("req-other"));
        assert_eq!(key_of("req-none"), None);
    }

    #[test]
    fn pragmas_enable_wal_and_incremental_autovacuum() {
        let dir = tempdir().expect("create temp dir");
        let db = Database::new(Some(dir.path().to_string_lossy().into_owned())).expect("create db");
        let conn = db.conn.lock().expect("lock db");

        let journal_mode: String = conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .expect("read journal_mode");
        assert_eq!(journal_mode.to_lowercase(), "wal");

        // auto_vacuum: 0=NONE, 1=FULL, 2=INCREMENTAL
        let auto_vacuum: i64 = conn
            .query_row("PRAGMA auto_vacuum", [], |row| row.get(0))
            .expect("read auto_vacuum");
        assert_eq!(auto_vacuum, 2);
    }

    #[test]
    fn cleanup_old_records_prunes_only_rows_past_retention() {
        let dir = tempdir().expect("create temp dir");
        let db = Database::new(Some(dir.path().to_string_lossy().into_owned())).expect("create db");

        let old_ts = (chrono::Local::now() - chrono::Duration::days(120))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        let recent_ts = (chrono::Local::now() - chrono::Duration::days(10))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();

        {
            let conn = db.conn.lock().expect("lock db");
            for ts in [&old_ts, &recent_ts] {
                conn.execute(
                    "INSERT INTO usage_records (timestamp, team_id, router, channel, model)
                     VALUES (?1, 'team-a', 'primary', 'chat', 'gpt-4o')",
                    params![ts],
                )
                .expect("insert usage record");
                conn.execute(
                    "INSERT INTO metrics_latency (timestamp, route, router, channel, latency_ms)
                     VALUES (?1, '/v1/messages', 'primary', 'chat', 100.0)",
                    params![ts],
                )
                .expect("insert latency record");
            }
        }

        // 0 disables pruning — nothing removed.
        assert_eq!(db.cleanup_old_records(0).expect("noop cleanup"), 0);

        // 90-day retention drops the 120-day-old rows (usage + latency = 2),
        // keeps the 10-day-old ones.
        let deleted = db.cleanup_old_records(90).expect("cleanup");
        assert_eq!(deleted, 2);

        let conn = db.conn.lock().expect("lock db");
        let usage_left: i64 = conn
            .query_row("SELECT COUNT(*) FROM usage_records", [], |row| row.get(0))
            .expect("count usage");
        let latency_left: i64 = conn
            .query_row("SELECT COUNT(*) FROM metrics_latency", [], |row| row.get(0))
            .expect("count latency");
        assert_eq!(usage_left, 1);
        assert_eq!(latency_left, 1);
    }

    #[test]
    fn usage_records_page_paginates_and_counts_in_sql() {
        let dir = tempdir().expect("create temp dir");
        let db = Database::new(Some(dir.path().to_string_lossy().into_owned())).expect("create db");

        {
            let conn = db.conn.lock().expect("lock db");
            // Ascending timestamps → ids 1..=5, newest is id 5.
            for i in 1..=5 {
                conn.execute(
                    "INSERT INTO usage_records (timestamp, team_id, router, channel, model, input_tokens, output_tokens)
                     VALUES (?1, 'team-a', 'primary', 'chat', 'gpt-4o', 1, 1)",
                    params![format!("2026-06-01 10:00:0{i}")],
                )
                .expect("insert usage record");
            }
        }

        let q = UsageRecordQuery::default();

        // First page: newest first, exact ordering.
        let page = db
            .get_usage_records_page(&q, 2, 0, None, None)
            .expect("page 1");
        assert_eq!(page.total, 5);
        assert_eq!(page.new_records, 0); // no cursor supplied
        assert_eq!(
            page.latest_cursor,
            Some((5, "2026-06-01 10:00:05".to_string()))
        );
        assert_eq!(
            page.records.iter().map(|r| r.id).collect::<Vec<_>>(),
            vec![5, 4]
        );

        // Second page via OFFSET.
        let page2 = db
            .get_usage_records_page(&q, 2, 2, None, None)
            .expect("page 2");
        assert_eq!(
            page2.records.iter().map(|r| r.id).collect::<Vec<_>>(),
            vec![3, 2]
        );

        // new_records: rows strictly newer than the (t2, id2) cursor → 3, 4, 5.
        let polled = db
            .get_usage_records_page(&q, 2, 0, Some("2026-06-01 10:00:02"), Some(2))
            .expect("poll");
        assert_eq!(polled.new_records, 3);

        // Caught up to the newest cursor → nothing new.
        let caught_up = db
            .get_usage_records_page(&q, 2, 0, Some("2026-06-01 10:00:05"), Some(5))
            .expect("poll caught up");
        assert_eq!(caught_up.new_records, 0);
    }

    #[test]
    fn usage_aggregate_and_filter_options_match_in_sql() {
        let dir = tempdir().expect("create temp dir");
        let db = Database::new(Some(dir.path().to_string_lossy().into_owned())).expect("create db");

        {
            let conn = db.conn.lock().expect("lock db");
            let insert = |team: &str,
                          model: &str,
                          input: i64,
                          output: i64,
                          status: &str,
                          latency: Option<f64>,
                          client: Option<&str>| {
                conn.execute(
                    "INSERT INTO usage_records (timestamp, team_id, router, channel, model, input_tokens, output_tokens, latency_ms, status, client)
                     VALUES ('2026-06-01 10:00:00', ?1, 'primary', 'chat', ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![team, model, input, output, latency, status, client],
                )
                .expect("insert usage record");
            };
            insert(
                "team-a",
                "gpt-4o",
                10,
                5,
                "success",
                Some(100.0),
                Some("claude-code"),
            );
            insert("team-b", "gpt-4o", 20, 0, "error", Some(200.0), Some(""));
            insert("team-a", "kimi", 0, 0, "fallback_error", None, None);
        }

        let agg = db
            .get_usage_aggregate(&UsageRecordQuery::default())
            .expect("aggregate");
        assert_eq!(agg.requests, 3);
        assert_eq!(agg.total_tokens, 35); // (10+5)+(20+0)+(0+0)
        assert_eq!(agg.error_count, 2); // error + fallback_error
        assert!((agg.avg_latency_ms - 150.0).abs() < f64::EPSILON); // NULL latency excluded

        let opts = db
            .get_filter_options(&UsageRecordQuery::default())
            .expect("filter options");
        assert_eq!(opts.teams, vec!["team-a", "team-b"]); // distinct, sorted
        assert_eq!(opts.models, vec!["gpt-4o", "kimi"]);
        assert_eq!(opts.channels, vec!["chat"]);
        // empty / NULL clients are excluded; only the real one remains.
        assert_eq!(opts.clients, vec!["claude-code"]);
    }

    #[test]
    fn analytics_records_use_id_as_tie_breaker_for_same_timestamp() {
        let dir = tempdir().expect("create temp dir");
        let db = Database::new(Some(dir.path().to_string_lossy().into_owned())).expect("create db");

        {
            let conn = db.conn.lock().expect("lock db");
            conn.execute(
                "INSERT INTO usage_records (timestamp, request_id, team_id, router, channel, model, input_tokens, output_tokens, latency_ms, fallback_triggered, status)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    "2026-03-11 09:00:00",
                    "req-older-id",
                    "team-a",
                    "primary",
                    "chat",
                    "gpt-4o",
                    10,
                    20,
                    100.0_f64,
                    0,
                    "success"
                ],
            )
            .expect("insert first record");

            conn.execute(
                "INSERT INTO usage_records (timestamp, request_id, team_id, router, channel, model, input_tokens, output_tokens, latency_ms, fallback_triggered, status)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    "2026-03-11 09:00:00",
                    "req-newer-id",
                    "team-a",
                    "primary",
                    "chat",
                    "gpt-4o",
                    10,
                    20,
                    100.0_f64,
                    0,
                    "success"
                ],
            )
            .expect("insert second record");
        }

        let records = db
            .get_usage_records_for_analytics(&UsageRecordQuery::default())
            .expect("query analytics records");

        assert_eq!(records.len(), 2);
        assert_eq!(records[0].request_id.as_deref(), Some("req-newer-id"));
        assert_eq!(records[1].request_id.as_deref(), Some("req-older-id"));
    }

    #[test]
    fn period_usage_and_simulation_queries_work() {
        let dir = tempdir().expect("create temp dir");
        let db = Database::new(Some(dir.path().to_string_lossy().into_owned())).expect("create db");
        let now = chrono::Local::now();
        let ts_today_1 = now.format("%Y-%m-%d 10:00:00").to_string();
        let ts_today_2 = now.format("%Y-%m-%d 10:00:30").to_string();
        let ts_today_err = now.format("%Y-%m-%d 10:01:00").to_string();
        let day_start = now.format("%Y-%m-%d 00:00:00").to_string();
        let month_start = now.format("%Y-%m-01 00:00:00").to_string();

        {
            let conn = db.conn.lock().expect("lock db");
            for (ts, team, inp, outp, status) in [
                (&ts_today_1, "alice", 1000, 200, "success"),
                (&ts_today_2, "alice", 1500, 300, "success"),
                (&ts_today_err, "alice", 9999, 9999, "error"),
                (&ts_today_1, "bob", 100, 50, "success"),
            ] {
                conn.execute(
                    "INSERT INTO usage_records (timestamp, team_id, router, channel, model, input_tokens, output_tokens, status)
                     VALUES (?1, ?2, 'r1', 'c1', 'm1', ?3, ?4, ?5)",
                    params![ts, team, inp, outp, status],
                )
                .unwrap();
            }
        }

        // Error rows are excluded from quota totals.
        let (reqs, toks) = db.get_team_period_usage("alice", &day_start).unwrap();
        assert_eq!(reqs, 2);
        assert_eq!(toks, 3000);

        let all = db
            .get_all_teams_period_usage(&day_start, &month_start)
            .unwrap();
        assert_eq!(all["alice"].day_requests, 2);
        assert_eq!(all["alice"].day_tokens, 3000);
        assert_eq!(all["alice"].month_requests, 2);
        assert_eq!(all["bob"].day_requests, 1);
        assert_eq!(all["bob"].day_tokens, 150);

        let limits = crate::config::EffectiveLimit {
            source: "custom",
            rpm: Some(1),
            tpm: Some(2000),
            rpd: Some(1),
            tpd: Some(1000),
            ..Default::default()
        };
        let sim = db.simulate_limit_policy(&limits, None, 7).unwrap();
        assert_eq!(sim.evaluated_users, 2);
        assert_eq!(sim.affected_users_count, 1);
        assert_eq!(sim.affected_users[0].team_id, "alice");
        assert_eq!(sim.rpm_hit_minutes, 1);
        assert_eq!(sim.tpm_hit_minutes, 1);
        assert_eq!(sim.rpd_hit_days, 1);
        assert_eq!(sim.tpd_hit_days, 1);

        let filtered = db
            .simulate_limit_policy(&limits, Some(&["bob".to_string()]), 7)
            .unwrap();
        assert_eq!(filtered.evaluated_users, 1);
        assert_eq!(filtered.affected_users_count, 0);
    }

    #[test]
    fn telemetry_fields_round_trip_and_group_session_filters_work() {
        let dir = tempdir().expect("create temp dir");
        let db = Database::new(Some(dir.path().to_string_lossy().into_owned())).expect("create db");

        let telemetry = super::UsageTelemetry {
            is_stream: true,
            ttft_ms: Some(245.5),
            total_latency_ms: Some(1820.0),
            upstream_model: Some("DeepSeek-V4.1-Flash".to_string()),
            protocol: Some("anthropic".to_string()),
            endpoint: Some("POST /v1/messages".to_string()),
            attempt_count: 2,
        };
        db.log_usage_with_telemetry(
            Some("req-tel-1"),
            "alice",
            "deepseek",
            Some("deepseek-*"),
            "tencent-cloud",
            "deepseek-flash",
            1000,
            250,
            Some(95.0),
            true,
            "fallback",
            Some(200),
            None,
            Some("trace-1"),
            None,
            Some("Claude Code"),
            Some("claude-cli/2.1"),
            4000,
            0,
            None,
            Some("sess-abc"),
            &telemetry,
        );
        db.log_usage(
            Some("req-tel-2"),
            "bob",
            "deepseek",
            Some("*"),
            "z.ai",
            "glm-5.4",
            100,
            50,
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
            Some("sess-xyz"),
        );

        let all = db
            .get_usage_records_for_analytics(&UsageRecordQuery::default())
            .unwrap();
        let rec_id = all
            .iter()
            .find(|r| r.request_id.as_deref() == Some("req-tel-1"))
            .unwrap()
            .id;

        let fetched = db.get_usage_record_by_id(rec_id).unwrap().unwrap();
        assert!(fetched.is_stream);
        assert_eq!(fetched.ttft_ms, Some(245.5));
        assert_eq!(fetched.total_latency_ms, Some(1820.0));
        assert_eq!(
            fetched.upstream_model.as_deref(),
            Some("deepseek-v4.1-flash")
        );
        assert_eq!(fetched.protocol.as_deref(), Some("anthropic"));
        assert_eq!(fetched.endpoint.as_deref(), Some("POST /v1/messages"));
        assert_eq!(fetched.attempt_count, 2);

        // team_ids filter
        let by_group = db
            .get_usage_records_for_analytics(&UsageRecordQuery {
                team_ids: Some(vec!["alice".to_string()]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(by_group.len(), 1);
        assert_eq!(by_group[0].team_id, "alice");

        // empty team_ids matches nothing
        let empty_group = db
            .get_usage_records_for_analytics(&UsageRecordQuery {
                team_ids: Some(vec![]),
                ..Default::default()
            })
            .unwrap();
        assert!(empty_group.is_empty());

        // session_key filter
        let by_session = db
            .get_usage_records_for_analytics(&UsageRecordQuery {
                session_key: Some("sess-abc".to_string()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(by_session.len(), 1);
        assert_eq!(by_session[0].request_id.as_deref(), Some("req-tel-1"));

        // aggregate includes cache tokens
        let agg = db
            .get_usage_aggregate(&UsageRecordQuery {
                team_id: Some("alice".to_string()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(agg.total_tokens, 5250);

        // channel/model token totals
        let totals = db
            .get_channel_model_token_totals(&UsageRecordQuery::default())
            .unwrap();
        let alice_row = totals
            .iter()
            .find(|t| t.channel == "tencent-cloud" && t.model == "deepseek-flash")
            .unwrap();
        assert_eq!(alice_row.input_tokens, 1000);
        assert_eq!(alice_row.output_tokens, 250);
        assert_eq!(alice_row.cache_read_tokens, 4000);
    }
}
