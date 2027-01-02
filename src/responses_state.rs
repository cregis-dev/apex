//! Persistent + in-memory routing table for stateful OpenAI Responses API calls.
//!
//! Maps `(team_id, response_id) -> (router, channel, model, session_key)` so
//! follow-up calls carrying `previous_response_id` and sub-resource endpoints
//! (`GET/DELETE /v1/responses/:id`, `/cancel`, `/input_items`) stay pinned to
//! the originating team-authorized channel without leaking IDs across tenants.

use crate::database::{Database, ResponseRouteRecord};
use moka::sync::Cache;
use std::sync::Arc;
use std::time::Duration;

const DEFAULT_MEMORY_CAPACITY: u64 = 16_384;
const DEFAULT_MEMORY_TTL: Duration = Duration::from_secs(60 * 60);
pub const DEFAULT_DURABLE_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const MAX_RESPONSE_ID_LEN: usize = 256;

/// Reject malformed `response_id` path segments before routing or querying.
pub fn validate_response_id(id: &str) -> Result<(), &'static str> {
    if id.is_empty() {
        return Err("response_id must not be empty");
    }
    if id.len() > MAX_RESPONSE_ID_LEN {
        return Err("response_id exceeds maximum length");
    }
    if id == "." || id.contains("..") {
        return Err("response_id must not contain path traversal segments");
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b':'))
    {
        return Err("response_id contains invalid characters");
    }
    Ok(())
}

pub struct ResponseRouteStore {
    cache: Cache<(String, String), ResponseRouteRecord>,
    database: Option<Arc<Database>>,
    durable_ttl: Duration,
}

impl Default for ResponseRouteStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ResponseRouteStore {
    pub fn new() -> Self {
        Self::new_inner(None, DEFAULT_DURABLE_TTL)
    }

    pub fn with_persistence(database: Arc<Database>, durable_ttl: Duration) -> Self {
        Self::new_inner(Some(database), durable_ttl)
    }

    fn new_inner(database: Option<Arc<Database>>, durable_ttl: Duration) -> Self {
        Self {
            cache: Cache::builder()
                .max_capacity(DEFAULT_MEMORY_CAPACITY)
                .time_to_live(DEFAULT_MEMORY_TTL.min(durable_ttl))
                .build(),
            database,
            durable_ttl,
        }
    }

    pub fn record(&self, record: ResponseRouteRecord) {
        if validate_response_id(&record.response_id).is_err() {
            return;
        }
        let key = (record.team_id.clone(), record.response_id.clone());
        self.cache.insert(key, record.clone());
        if let Some(db) = &self.database
            && let Err(err) = db.upsert_response_route(&record, self.durable_ttl)
        {
            tracing::warn!(
                team_id = %record.team_id,
                response_id = %record.response_id,
                error = %err,
                "Failed to persist response route"
            );
        }
    }

    pub fn lookup(&self, team_id: &str, response_id: &str) -> Option<ResponseRouteRecord> {
        if validate_response_id(response_id).is_err() {
            return None;
        }
        let key = (team_id.to_string(), response_id.to_string());
        if let Some(hit) = self.cache.get(&key) {
            return Some(hit);
        }
        let db = self.database.as_ref()?;
        match db.get_response_route(team_id, response_id, self.durable_ttl) {
            Ok(Some(record)) => {
                self.cache.insert(key, record.clone());
                Some(record)
            }
            Ok(None) => None,
            Err(err) => {
                tracing::warn!(
                    team_id = %team_id,
                    response_id = %response_id,
                    error = %err,
                    "Failed to read persisted response route"
                );
                None
            }
        }
    }

    pub fn remove(&self, team_id: &str, response_id: &str) {
        let key = (team_id.to_string(), response_id.to_string());
        self.cache.invalidate(&key);
        if let Some(db) = &self.database
            && let Err(err) = db.delete_response_route(team_id, response_id)
        {
            tracing::warn!(
                team_id = %team_id,
                response_id = %response_id,
                error = %err,
                "Failed to delete persisted response route"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn validate_response_id_rejects_bad_inputs() {
        assert!(validate_response_id("resp_abc123").is_ok());
        assert!(validate_response_id("resp-1.2_3").is_ok());
        assert!(validate_response_id("").is_err());
        assert!(validate_response_id(".").is_err());
        assert!(validate_response_id("../secret").is_err());
        assert!(validate_response_id("a/b").is_err());
        assert!(validate_response_id("a\\b").is_err());
        assert!(validate_response_id("resp?a=1").is_err());
        assert!(validate_response_id("resp#frag").is_err());
        assert!(validate_response_id("resp%2f1").is_err());
        assert!(validate_response_id("resp 1").is_err());
        assert!(validate_response_id("resp\n1").is_err());
        assert!(validate_response_id(&"x".repeat(MAX_RESPONSE_ID_LEN + 1)).is_err());
    }

    #[test]
    fn store_persists_isolates_tenants_and_removes() {
        let dir = tempdir().unwrap();
        let db = Arc::new(Database::new(Some(dir.path().to_string_lossy().to_string())).unwrap());
        let store = ResponseRouteStore::with_persistence(db.clone(), Duration::from_secs(3600));

        store.record(ResponseRouteRecord {
            team_id: "team-a".to_string(),
            response_id: "resp_001".to_string(),
            router: "r1".to_string(),
            channel: "ch-1".to_string(),
            model: "gpt-4o".to_string(),
            session_key: Some("sess-1".to_string()),
        });

        // Different team cannot access team-a's response_id.
        assert!(store.lookup("team-b", "resp_001").is_none());

        // Fresh store (cold memory cache) reloads from SQLite.
        let cold = ResponseRouteStore::with_persistence(db.clone(), Duration::from_secs(3600));
        let found = cold
            .lookup("team-a", "resp_001")
            .expect("should load from DB");
        assert_eq!(found.channel, "ch-1");
        assert_eq!(found.router, "r1");
        assert_eq!(found.session_key.as_deref(), Some("sess-1"));

        // Removal clears both `cold`'s memory cache and SQLite.
        cold.remove("team-a", "resp_001");
        assert!(cold.lookup("team-a", "resp_001").is_none());
        // Check DB directly via a brand new store instance.
        let cold2 = ResponseRouteStore::with_persistence(db, Duration::from_secs(3600));
        assert!(cold2.lookup("team-a", "resp_001").is_none());
    }

    #[test]
    fn expired_rows_are_not_returned_and_are_cleaned() {
        let dir = tempdir().unwrap();
        let db = Arc::new(Database::new(Some(dir.path().to_string_lossy().to_string())).unwrap());
        let zero_ttl = ResponseRouteStore::with_persistence(db.clone(), Duration::from_secs(0));

        zero_ttl.record(ResponseRouteRecord {
            team_id: "team-a".to_string(),
            response_id: "resp_expired".to_string(),
            router: "r1".to_string(),
            channel: "ch-1".to_string(),
            model: "gpt-4o".to_string(),
            session_key: None,
        });

        let fresh = ResponseRouteStore::with_persistence(db.clone(), Duration::from_secs(60));
        assert!(fresh.lookup("team-a", "resp_expired").is_none());
        // `upsert_response_route` already eagerly pruned expired rows.
        assert_eq!(db.cleanup_expired_response_routes().unwrap(), 0);
    }
}
