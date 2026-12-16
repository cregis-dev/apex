//! Control-plane administrators: users, passkey credentials, invites and
//! sessions.
//!
//! Lives in `apex.db` alongside usage data rather than in `config.json`: this
//! is runtime identity state, and `config.json` is hot-reloaded, hand-edited
//! and often version-controlled. Secrets (invite and session tokens) are only
//! ever stored as blake3 hashes; the plaintext exists in the link or cookie.
//!
//! Every invariant that matters for safety ("only bootstrap when empty",
//! "only one owner exists", "an invite is single-use", "1..=3 passkeys per
//! user") is checked inside an `IMMEDIATE` write transaction so concurrent
//! requests (or concurrent `apex admin` CLI invocations) wait on `busy_timeout`
//! rather than racing past a check or failing with `SQLITE_BUSY_SNAPSHOT`.

use rand::RngCore;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use super::Database;

pub(super) const ADMIN_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS admin_users (
    id            TEXT PRIMARY KEY,
    email         TEXT NOT NULL UNIQUE COLLATE NOCASE,
    role          TEXT NOT NULL CHECK (role IN ('owner','admin')),
    created_at    INTEGER NOT NULL,
    created_by    TEXT NOT NULL,
    last_login_at INTEGER
);
CREATE TABLE IF NOT EXISTS admin_credentials (
    id            TEXT PRIMARY KEY,
    user_id       TEXT NOT NULL,
    passkey_json  TEXT NOT NULL,
    label         TEXT,
    created_at    INTEGER NOT NULL,
    last_used_at  INTEGER
);
CREATE INDEX IF NOT EXISTS idx_admin_credentials_user ON admin_credentials(user_id);
CREATE TABLE IF NOT EXISTS admin_invites (
    id            TEXT PRIMARY KEY,
    token_hash    TEXT NOT NULL UNIQUE,
    email         TEXT NOT NULL COLLATE NOCASE,
    role          TEXT NOT NULL CHECK (role IN ('owner','admin')),
    created_by    TEXT NOT NULL,
    created_at    INTEGER NOT NULL,
    expires_at    INTEGER NOT NULL,
    used_at       INTEGER,
    revoked_at    INTEGER
);
CREATE TABLE IF NOT EXISTS admin_sessions (
    token_hash    TEXT PRIMARY KEY,
    user_id       TEXT NOT NULL,
    created_at    INTEGER NOT NULL,
    expires_at    INTEGER NOT NULL,
    last_seen_at  INTEGER NOT NULL,
    user_agent    TEXT
);
CREATE INDEX IF NOT EXISTS idx_admin_sessions_user ON admin_sessions(user_id);
CREATE TABLE IF NOT EXISTS admin_meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
";

pub const MAX_PASSKEYS_PER_USER: u64 = 3;
/// Cap sliding extensions at 7× TTL from initial login so a session cannot be
/// kept alive forever without re-authenticating.
const MAX_SESSION_LIFETIME_MULTIPLIER: i64 = 7;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AdminRole {
    Owner,
    Admin,
}

impl AdminRole {
    pub fn as_str(self) -> &'static str {
        match self {
            AdminRole::Owner => "owner",
            AdminRole::Admin => "admin",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "owner" => Some(AdminRole::Owner),
            "admin" => Some(AdminRole::Admin),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AdminUser {
    pub id: String,
    pub email: String,
    pub role: AdminRole,
    pub created_at: i64,
    pub created_by: String,
    pub last_login_at: Option<i64>,
    pub passkey_count: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct AdminCredential {
    pub id: String,
    pub user_id: String,
    #[serde(skip)]
    pub passkey_json: String,
    pub label: Option<String>,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AdminInvite {
    pub id: String,
    pub email: String,
    pub role: AdminRole,
    pub created_by: String,
    pub created_at: i64,
    pub expires_at: i64,
}

/// A credential about to be persisted: `id` is the WebAuthn credential id
/// (hex), `passkey_json` the serialized `webauthn_rs::prelude::Passkey`.
#[derive(Debug, Clone)]
pub struct NewCredential {
    pub id: String,
    pub passkey_json: String,
    pub label: Option<String>,
}

#[derive(Debug)]
pub enum AdminStoreError {
    /// An administrator with this email already exists.
    EmailTaken,
    /// Invite token unknown, expired, used or revoked.
    InviteInvalid,
    /// Bootstrap attempted while administrators already exist.
    AlreadyInitialized,
    /// An owner already exists; invited users can only be admins.
    OwnerExists,
    /// The owner cannot be removed over the admin API.
    CannotRemoveOwner,
    /// The operation would leave a user without any passkey.
    LastCredential,
    /// The user already has `MAX_PASSKEYS_PER_USER` passkeys.
    MaxCredentialsReached,
    /// This credential is already registered (to anyone).
    CredentialExists,
    /// Authenticator signature counter regressed (possible cloned passkey).
    ClonedCredential,
    NotFound,
    Db(anyhow::Error),
}

impl std::fmt::Display for AdminStoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmailTaken => write!(f, "an administrator with this email already exists"),
            Self::InviteInvalid => write!(f, "invite link is invalid, expired or already used"),
            Self::AlreadyInitialized => write!(f, "administrators already exist"),
            Self::OwnerExists => write!(
                f,
                "the owner already exists; invited administrators must have the admin role"
            ),
            Self::CannotRemoveOwner => write!(f, "cannot remove the owner"),
            Self::LastCredential => write!(f, "cannot remove the last passkey"),
            Self::MaxCredentialsReached => write!(
                f,
                "each administrator can register at most {MAX_PASSKEYS_PER_USER} passkeys"
            ),
            Self::CredentialExists => write!(f, "this passkey is already registered"),
            Self::ClonedCredential => {
                write!(
                    f,
                    "passkey counter anomaly detected; authentication rejected"
                )
            }
            Self::NotFound => write!(f, "not found"),
            Self::Db(e) => write!(f, "database error: {e}"),
        }
    }
}

impl std::error::Error for AdminStoreError {}

impl From<rusqlite::Error> for AdminStoreError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Db(e.into())
    }
}

pub type AdminResult<T> = Result<T, AdminStoreError>;

/// Shared email sanity check used by both the HTTP API and the `apex admin` CLI
/// so the CLI can never invite an address that the login endpoint rejects.
pub fn validate_admin_email(raw: &str) -> Option<String> {
    let email = raw.trim().to_lowercase();
    let valid = email.len() <= 254
        && !email.chars().any(|c| c.is_whitespace() || c.is_control())
        && email.split_once('@').is_some_and(|(local, domain)| {
            !local.is_empty()
                && domain.contains('.')
                && !domain.starts_with('.')
                && !domain.ends_with('.')
        });
    valid.then_some(email)
}

/// 32 random bytes from the OS RNG, hex-encoded (64 chars).
fn generate_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    to_hex(&bytes)
}

pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hash_token(token: &str) -> String {
    blake3::hash(token.as_bytes()).to_hex().to_string()
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn normalize_email(email: &str) -> String {
    email.trim().to_lowercase()
}

fn lock_err<E: std::fmt::Display>(e: E) -> AdminStoreError {
    AdminStoreError::Db(anyhow::anyhow!("{e}"))
}

fn immediate_tx(conn: &mut Connection) -> rusqlite::Result<Transaction<'_>> {
    conn.transaction_with_behavior(TransactionBehavior::Immediate)
}

const USER_COLUMNS: &str = "u.id, u.email, u.role, u.created_at, u.created_by, u.last_login_at,
     (SELECT COUNT(*) FROM admin_credentials c WHERE c.user_id = u.id)";

fn row_to_user(row: &rusqlite::Row<'_>) -> rusqlite::Result<AdminUser> {
    let role: String = row.get(2)?;
    Ok(AdminUser {
        id: row.get(0)?,
        email: row.get(1)?,
        role: AdminRole::parse(&role).unwrap_or(AdminRole::Admin),
        created_at: row.get(3)?,
        created_by: row.get(4)?,
        last_login_at: row.get(5)?,
        passkey_count: row.get::<_, i64>(6)? as u64,
    })
}

fn row_to_invite(row: &rusqlite::Row<'_>) -> rusqlite::Result<AdminInvite> {
    let role: String = row.get(2)?;
    Ok(AdminInvite {
        id: row.get(0)?,
        email: row.get(1)?,
        role: AdminRole::parse(&role).unwrap_or(AdminRole::Admin),
        created_by: row.get(3)?,
        created_at: row.get(4)?,
        expires_at: row.get(5)?,
    })
}

fn query_user(
    conn: &Connection,
    where_sql: &str,
    arg: &str,
) -> rusqlite::Result<Option<AdminUser>> {
    conn.query_row(
        &format!("SELECT {USER_COLUMNS} FROM admin_users u WHERE {where_sql}"),
        params![arg],
        row_to_user,
    )
    .optional()
}

fn count_users(conn: &Connection) -> rusqlite::Result<u64> {
    conn.query_row("SELECT COUNT(*) FROM admin_users", [], |r| {
        r.get::<_, i64>(0)
    })
    .map(|n| n as u64)
}

fn count_owners(conn: &Connection) -> rusqlite::Result<u64> {
    conn.query_row(
        "SELECT COUNT(*) FROM admin_users WHERE role = 'owner'",
        [],
        |r| r.get::<_, i64>(0),
    )
    .map(|n| n as u64)
}

fn revoke_pending_invites_for_email(
    conn: &Connection,
    email: &str,
    ts: i64,
) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE admin_invites SET revoked_at = ?2
         WHERE email = ?1 AND used_at IS NULL AND revoked_at IS NULL",
        params![email, ts],
    )?;
    Ok(())
}

fn revoke_pending_owner_invites(conn: &Connection, ts: i64) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE admin_invites SET revoked_at = ?1
         WHERE role = 'owner' AND used_at IS NULL AND revoked_at IS NULL",
        params![ts],
    )?;
    Ok(())
}

fn mark_initialized(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO admin_meta (key, value) VALUES ('initialized', '1')",
        [],
    )?;
    Ok(())
}

fn insert_user_with_credential(
    tx: &Transaction<'_>,
    user_id: &str,
    email: &str,
    role: AdminRole,
    created_by: &str,
    cred: &NewCredential,
) -> AdminResult<()> {
    if query_user(tx, "u.email = ?1", email)?.is_some() {
        return Err(AdminStoreError::EmailTaken);
    }
    mark_initialized(tx)?;
    let ts = now();
    tx.execute(
        "INSERT INTO admin_users (id, email, role, created_at, created_by, last_login_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?4)",
        params![user_id, email, role.as_str(), ts, created_by],
    )?;
    insert_credential(tx, user_id, cred)?;
    revoke_pending_invites_for_email(tx, email, ts)?;
    if role == AdminRole::Owner {
        revoke_pending_owner_invites(tx, ts)?;
    }
    Ok(())
}

fn insert_credential(conn: &Connection, user_id: &str, cred: &NewCredential) -> AdminResult<()> {
    let exists: Option<String> = conn
        .query_row(
            "SELECT id FROM admin_credentials WHERE id = ?1",
            params![cred.id],
            |r| r.get(0),
        )
        .optional()?;
    if exists.is_some() {
        return Err(AdminStoreError::CredentialExists);
    }
    conn.execute(
        "INSERT INTO admin_credentials (id, user_id, passkey_json, label, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![cred.id, user_id, cred.passkey_json, cred.label, now()],
    )?;
    Ok(())
}

fn find_valid_invite(conn: &Connection, token: &str) -> rusqlite::Result<Option<AdminInvite>> {
    let invite = conn
        .query_row(
            "SELECT id, email, role, created_by, created_at, expires_at FROM admin_invites
             WHERE token_hash = ?1 AND used_at IS NULL AND revoked_at IS NULL AND expires_at > ?2",
            params![hash_token(token), now()],
            row_to_invite,
        )
        .optional()?;
    let Some(invite) = invite else {
        return Ok(None);
    };
    if query_user(conn, "u.email = ?1", &invite.email)?.is_some() {
        return Ok(None);
    }
    if invite.role == AdminRole::Owner && count_owners(conn)? > 0 {
        return Ok(None);
    }
    Ok(Some(invite))
}

fn insert_invite_tx(
    tx: &Transaction<'_>,
    email: &str,
    role: AdminRole,
    created_by: &str,
    ttl_secs: i64,
) -> AdminResult<(AdminInvite, String)> {
    if query_user(tx, "u.email = ?1", email)?.is_some() {
        return Err(AdminStoreError::EmailTaken);
    }
    if role == AdminRole::Owner && count_owners(tx)? > 0 {
        return Err(AdminStoreError::OwnerExists);
    }
    mark_initialized(tx)?;
    let ts = now();
    // Supersede any earlier unredeemed link for this email (or any earlier
    // unredeemed owner bootstrap link) so at most one link is active.
    revoke_pending_invites_for_email(tx, email, ts)?;
    if role == AdminRole::Owner {
        revoke_pending_owner_invites(tx, ts)?;
    }
    let token = generate_token();
    let invite = AdminInvite {
        id: uuid::Uuid::new_v4().to_string(),
        email: email.to_string(),
        role,
        created_by: created_by.to_string(),
        created_at: ts,
        expires_at: ts.saturating_add(ttl_secs),
    };
    tx.execute(
        "INSERT INTO admin_invites (id, token_hash, email, role, created_by, created_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            invite.id,
            hash_token(&token),
            invite.email,
            role.as_str(),
            invite.created_by,
            invite.created_at,
            invite.expires_at
        ],
    )?;
    Ok((invite, token))
}

fn insert_session_on(
    conn: &Connection,
    user_id: &str,
    ttl_secs: i64,
    user_agent: Option<&str>,
) -> rusqlite::Result<String> {
    let token = generate_token();
    let ts = now();
    // Opportunistic cleanup keeps the table from growing without a sweeper.
    conn.execute(
        "DELETE FROM admin_sessions WHERE expires_at <= ?1",
        params![ts],
    )?;
    conn.execute(
        "INSERT INTO admin_sessions (token_hash, user_id, created_at, expires_at, last_seen_at, user_agent)
         VALUES (?1, ?2, ?3, ?4, ?3, ?5)",
        params![
            hash_token(&token),
            user_id,
            ts,
            ts.saturating_add(ttl_secs),
            user_agent.map(|ua| ua.chars().take(256).collect::<String>())
        ],
    )?;
    Ok(token)
}

/// Returned when a session slid past its half-life so the HTTP layer can
/// refresh the browser cookie's `Max-Age`.
#[derive(Debug, Clone)]
pub struct SlidSessionCookie {
    pub token: String,
    pub max_age_secs: i64,
}

impl Database {
    pub fn admin_count(&self) -> AdminResult<u64> {
        let conn = self.read_conn.lock().map_err(lock_err)?;
        Ok(count_users(&conn)?)
    }

    /// True once any administrator or invite has ever been created. Used to
    /// close legacy unauthenticated `Open` mode permanently — even during CLI
    /// owner recovery (`apex admin remove` followed by `apex admin invite`) when
    /// `admin_count()` is temporarily zero.
    pub fn admin_ever_initialized(&self) -> AdminResult<bool> {
        let conn = self.read_conn.lock().map_err(lock_err)?;
        let active: i64 = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM admin_meta WHERE key = 'initialized')
                 OR EXISTS(SELECT 1 FROM admin_users)
                 OR EXISTS(SELECT 1 FROM admin_invites)",
            [],
            |r| r.get(0),
        )?;
        Ok(active != 0)
    }

    pub fn list_admin_users(&self) -> AdminResult<Vec<AdminUser>> {
        let conn = self.read_conn.lock().map_err(lock_err)?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {USER_COLUMNS} FROM admin_users u ORDER BY u.created_at, u.email"
        ))?;
        let rows = stmt.query_map([], row_to_user)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn find_admin_by_email(&self, email: &str) -> AdminResult<Option<AdminUser>> {
        let conn = self.read_conn.lock().map_err(lock_err)?;
        Ok(query_user(&conn, "u.email = ?1", &normalize_email(email))?)
    }

    pub fn list_admin_credentials(&self, user_id: &str) -> AdminResult<Vec<AdminCredential>> {
        let conn = self.read_conn.lock().map_err(lock_err)?;
        let mut stmt = conn.prepare(
            "SELECT id, user_id, passkey_json, label, created_at, last_used_at
             FROM admin_credentials WHERE user_id = ?1 ORDER BY created_at",
        )?;
        let rows = stmt.query_map(params![user_id], |row| {
            Ok(AdminCredential {
                id: row.get(0)?,
                user_id: row.get(1)?,
                passkey_json: row.get(2)?,
                label: row.get(3)?,
                created_at: row.get(4)?,
                last_used_at: row.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Create the very first administrator (the owner). Fails with
    /// `AlreadyInitialized` if anyone got there first.
    pub fn bootstrap_owner(
        &self,
        user_id: &str,
        email: &str,
        cred: &NewCredential,
    ) -> AdminResult<AdminUser> {
        let email = normalize_email(email);
        let mut conn = self.conn.lock().map_err(lock_err)?;
        let tx = immediate_tx(&mut conn)?;
        if count_users(&tx)? > 0 {
            return Err(AdminStoreError::AlreadyInitialized);
        }
        insert_user_with_credential(&tx, user_id, &email, AdminRole::Owner, "admin_key", cred)?;
        let user = query_user(&tx, "u.id = ?1", user_id)?.ok_or(AdminStoreError::NotFound)?;
        tx.commit()?;
        Ok(user)
    }

    /// Create an invite and return it with its plaintext token (the only time
    /// the token is available).
    pub fn create_admin_invite(
        &self,
        email: &str,
        role: AdminRole,
        created_by: &str,
        ttl_secs: i64,
    ) -> AdminResult<(AdminInvite, String)> {
        let email = normalize_email(email);
        let mut conn = self.conn.lock().map_err(lock_err)?;
        let tx = immediate_tx(&mut conn)?;
        let out = insert_invite_tx(&tx, &email, role, created_by, ttl_secs)?;
        tx.commit()?;
        Ok(out)
    }

    /// CLI helper: atomically invites the initial `owner` when no owner exists
    /// yet, and an `admin` once an owner exists.
    pub fn create_cli_admin_invite(
        &self,
        email: &str,
        ttl_secs: i64,
    ) -> AdminResult<(AdminInvite, String)> {
        let email = normalize_email(email);
        let mut conn = self.conn.lock().map_err(lock_err)?;
        let tx = immediate_tx(&mut conn)?;
        let role = if count_owners(&tx)? > 0 {
            AdminRole::Admin
        } else {
            AdminRole::Owner
        };
        let out = insert_invite_tx(&tx, &email, role, "cli", ttl_secs)?;
        tx.commit()?;
        Ok(out)
    }

    pub fn list_pending_invites(&self) -> AdminResult<Vec<AdminInvite>> {
        let conn = self.read_conn.lock().map_err(lock_err)?;
        let mut stmt = conn.prepare(
            "SELECT id, email, role, created_by, created_at, expires_at FROM admin_invites
             WHERE used_at IS NULL AND revoked_at IS NULL AND expires_at > ?1
             ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map(params![now()], row_to_invite)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn revoke_invite(&self, id: &str) -> AdminResult<()> {
        let conn = self.conn.lock().map_err(lock_err)?;
        let n = conn.execute(
            "UPDATE admin_invites SET revoked_at = ?2
             WHERE id = ?1 AND used_at IS NULL AND revoked_at IS NULL",
            params![id, now()],
        )?;
        if n == 0 {
            return Err(AdminStoreError::NotFound);
        }
        Ok(())
    }

    /// Look up a still-redeemable invite without consuming it.
    pub fn peek_invite(&self, token: &str) -> AdminResult<Option<AdminInvite>> {
        let conn = self.read_conn.lock().map_err(lock_err)?;
        Ok(find_valid_invite(&conn, token)?)
    }

    /// Consume an invite and create its administrator, atomically.
    pub fn redeem_invite(
        &self,
        token: &str,
        user_id: &str,
        cred: &NewCredential,
    ) -> AdminResult<AdminUser> {
        let mut conn = self.conn.lock().map_err(lock_err)?;
        let tx = immediate_tx(&mut conn)?;
        let invite = find_valid_invite(&tx, token)?.ok_or(AdminStoreError::InviteInvalid)?;
        insert_user_with_credential(
            &tx,
            user_id,
            &invite.email,
            invite.role,
            &invite.created_by,
            cred,
        )?;
        tx.execute(
            "UPDATE admin_invites SET used_at = ?2 WHERE id = ?1",
            params![invite.id, now()],
        )?;
        let user = query_user(&tx, "u.id = ?1", user_id)?.ok_or(AdminStoreError::NotFound)?;
        tx.commit()?;
        Ok(user)
    }

    pub fn add_admin_credential(&self, user_id: &str, cred: &NewCredential) -> AdminResult<()> {
        let mut conn = self.conn.lock().map_err(lock_err)?;
        let tx = immediate_tx(&mut conn)?;
        if query_user(&tx, "u.id = ?1", user_id)?.is_none() {
            return Err(AdminStoreError::NotFound);
        }
        let count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM admin_credentials WHERE user_id = ?1",
            params![user_id],
            |r| r.get(0),
        )?;
        if count >= MAX_PASSKEYS_PER_USER as i64 {
            return Err(AdminStoreError::MaxCredentialsReached);
        }
        insert_credential(&tx, user_id, cred)?;
        tx.commit()?;
        Ok(())
    }

    pub fn delete_admin_credential(&self, user_id: &str, cred_id: &str) -> AdminResult<()> {
        let mut conn = self.conn.lock().map_err(lock_err)?;
        let tx = immediate_tx(&mut conn)?;
        let count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM admin_credentials WHERE user_id = ?1",
            params![user_id],
            |r| r.get(0),
        )?;
        let owned: Option<String> = tx
            .query_row(
                "SELECT id FROM admin_credentials WHERE id = ?1 AND user_id = ?2",
                params![cred_id, user_id],
                |r| r.get(0),
            )
            .optional()?;
        if owned.is_none() {
            return Err(AdminStoreError::NotFound);
        }
        if count <= 1 {
            return Err(AdminStoreError::LastCredential);
        }
        tx.execute(
            "DELETE FROM admin_credentials WHERE id = ?1",
            params![cred_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Verify the current stored credential (checking counter advancement via
    /// `update_passkey`), persist any counter update, stamp `last_login_at`,
    /// and create a fresh session — all in one `IMMEDIATE` transaction.
    pub fn complete_admin_login<F>(
        &self,
        user_id: &str,
        cred_id: &str,
        ttl_secs: i64,
        user_agent: Option<&str>,
        update_passkey: F,
    ) -> AdminResult<(AdminUser, String)>
    where
        F: FnOnce(&str) -> AdminResult<Option<String>>,
    {
        let mut conn = self.conn.lock().map_err(lock_err)?;
        let tx = immediate_tx(&mut conn)?;
        let passkey_json: String = tx
            .query_row(
                "SELECT passkey_json FROM admin_credentials WHERE id = ?1 AND user_id = ?2",
                params![cred_id, user_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(AdminStoreError::NotFound)?;
        let updated_json = update_passkey(&passkey_json)?;
        let ts = now();
        let changed = match updated_json {
            Some(ref json) => tx.execute(
                "UPDATE admin_credentials SET passkey_json = ?3, last_used_at = ?4
                 WHERE id = ?1 AND user_id = ?2",
                params![cred_id, user_id, json, ts],
            )?,
            None => tx.execute(
                "UPDATE admin_credentials SET last_used_at = ?3
                 WHERE id = ?1 AND user_id = ?2",
                params![cred_id, user_id, ts],
            )?,
        };
        if changed != 1 {
            return Err(AdminStoreError::NotFound);
        }
        let user_changed = tx.execute(
            "UPDATE admin_users SET last_login_at = ?2 WHERE id = ?1",
            params![user_id, ts],
        )?;
        if user_changed != 1 {
            return Err(AdminStoreError::NotFound);
        }
        let token = insert_session_on(&tx, user_id, ttl_secs, user_agent)?;
        let user = query_user(&tx, "u.id = ?1", user_id)?.ok_or(AdminStoreError::NotFound)?;
        tx.commit()?;
        Ok((user, token))
    }

    /// Delete an administrator together with their passkeys and sessions.
    pub fn delete_admin_user(&self, user_id: &str) -> AdminResult<AdminUser> {
        self.delete_admin_user_inner(user_id, false)
    }

    /// CLI-only removal that allows removing even the owner for host-level
    /// lost-passkey recovery (followed by `apex admin invite` to bind a new owner).
    pub fn delete_admin_user_force(&self, user_id: &str) -> AdminResult<AdminUser> {
        self.delete_admin_user_inner(user_id, true)
    }

    fn delete_admin_user_inner(&self, user_id: &str, allow_owner: bool) -> AdminResult<AdminUser> {
        let mut conn = self.conn.lock().map_err(lock_err)?;
        let tx = immediate_tx(&mut conn)?;
        let user = query_user(&tx, "u.id = ?1", user_id)?.ok_or(AdminStoreError::NotFound)?;
        if !allow_owner && user.role == AdminRole::Owner {
            return Err(AdminStoreError::CannotRemoveOwner);
        }
        tx.execute(
            "DELETE FROM admin_sessions WHERE user_id = ?1",
            params![user_id],
        )?;
        tx.execute(
            "DELETE FROM admin_credentials WHERE user_id = ?1",
            params![user_id],
        )?;
        tx.execute("DELETE FROM admin_users WHERE id = ?1", params![user_id])?;
        tx.commit()?;
        Ok(user)
    }

    /// Create a session and return its plaintext token (for the cookie).
    pub fn create_admin_session(
        &self,
        user_id: &str,
        ttl_secs: i64,
        user_agent: Option<&str>,
    ) -> AdminResult<String> {
        let mut conn = self.conn.lock().map_err(lock_err)?;
        let tx = immediate_tx(&mut conn)?;
        let token = insert_session_on(&tx, user_id, ttl_secs, user_agent)?;
        tx.commit()?;
        Ok(token)
    }

    /// Resolve the first valid session token among `tokens` (browsers may send
    /// multiple cookies if a sibling subdomain or path set one).
    ///
    /// Sliding expiry: once less than half the TTL remains, `expires_at` is
    /// extended (up to `7 * ttl_secs` from `created_at`), and the second tuple
    /// element carries [`SlidSessionCookie`] so the HTTP layer can refresh the
    /// browser cookie's `Max-Age`.
    pub fn resolve_admin_sessions(
        &self,
        tokens: &[String],
        ttl_secs: i64,
    ) -> AdminResult<Option<(AdminUser, Option<SlidSessionCookie>)>> {
        let ts = now();
        for token in tokens {
            let hash = hash_token(token);
            let found = {
                let conn = self.read_conn.lock().map_err(lock_err)?;
                conn.query_row(
                    &format!(
                        "SELECT s.created_at, s.expires_at, {USER_COLUMNS} FROM admin_sessions s
                         JOIN admin_users u ON u.id = s.user_id
                         WHERE s.token_hash = ?1 AND s.expires_at > ?2"
                    ),
                    params![hash, ts],
                    |row| {
                        let created_at: i64 = row.get(0)?;
                        let expires_at: i64 = row.get(1)?;
                        let role: String = row.get(4)?;
                        Ok((
                            created_at,
                            expires_at,
                            AdminUser {
                                id: row.get(2)?,
                                email: row.get(3)?,
                                role: AdminRole::parse(&role).unwrap_or(AdminRole::Admin),
                                created_at: row.get(5)?,
                                created_by: row.get(6)?,
                                last_login_at: row.get(7)?,
                                passkey_count: row.get::<_, i64>(8)? as u64,
                            },
                        ))
                    },
                )
                .optional()?
            };
            let Some((created_at, expires_at, user)) = found else {
                continue;
            };
            let mut refreshed_cookie = None;
            if expires_at.saturating_sub(ts) < ttl_secs / 2 {
                let max_expires = created_at
                    .saturating_add(ttl_secs.saturating_mul(MAX_SESSION_LIFETIME_MULTIPLIER));
                let new_expires = ts.saturating_add(ttl_secs).min(max_expires);
                if new_expires > expires_at {
                    let conn = self.conn.lock().map_err(lock_err)?;
                    conn.execute(
                        "UPDATE admin_sessions SET expires_at = ?2, last_seen_at = ?3
                         WHERE token_hash = ?1 AND expires_at < ?2",
                        params![hash, new_expires, ts],
                    )?;
                    refreshed_cookie = Some(SlidSessionCookie {
                        token: token.clone(),
                        max_age_secs: new_expires.saturating_sub(ts),
                    });
                }
            }
            return Ok(Some((user, refreshed_cookie)));
        }
        Ok(None)
    }

    pub fn delete_admin_sessions(&self, tokens: &[String]) -> AdminResult<()> {
        if tokens.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn.lock().map_err(lock_err)?;
        let tx = immediate_tx(&mut conn)?;
        for token in tokens {
            tx.execute(
                "DELETE FROM admin_sessions WHERE token_hash = ?1",
                params![hash_token(token)],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> (tempfile::TempDir, Database) {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(Some(dir.path().to_string_lossy().to_string())).unwrap();
        (dir, db)
    }

    fn cred(id: &str) -> NewCredential {
        NewCredential {
            id: id.to_string(),
            passkey_json: "{}".to_string(),
            label: None,
        }
    }

    fn owner(db: &Database) -> AdminUser {
        db.bootstrap_owner("u-owner", "Owner@Example.com", &cred("c-owner"))
            .unwrap()
    }

    #[test]
    fn bootstrap_only_once_and_normalizes_email() {
        let (_d, db) = db();
        assert_eq!(db.admin_count().unwrap(), 0);
        assert!(!db.admin_ever_initialized().unwrap());
        let user = owner(&db);
        assert!(db.admin_ever_initialized().unwrap());
        assert_eq!(user.email, "owner@example.com");
        assert_eq!(user.role, AdminRole::Owner);
        assert_eq!(user.passkey_count, 1);
        assert!(matches!(
            db.bootstrap_owner("u2", "x@example.com", &cred("c2")),
            Err(AdminStoreError::AlreadyInitialized)
        ));
        assert!(
            db.find_admin_by_email("OWNER@example.com")
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn invite_is_single_use_and_supersedes_older_link_for_same_email() {
        let (_d, db) = db();
        owner(&db);
        let (_, stale_token) = db
            .create_admin_invite("b@example.com", AdminRole::Admin, "u-owner", 3600)
            .unwrap();
        let (invite, token) = db
            .create_admin_invite("b@example.com", AdminRole::Admin, "u-owner", 3600)
            .unwrap();
        assert!(db.peek_invite(&stale_token).unwrap().is_none());
        assert_eq!(db.peek_invite(&token).unwrap().unwrap().id, invite.id);
        assert_eq!(db.list_pending_invites().unwrap().len(), 1);

        let user = db.redeem_invite(&token, "u-b", &cred("c-b")).unwrap();
        assert_eq!(user.email, "b@example.com");
        assert_eq!(user.role, AdminRole::Admin);
        assert!(db.peek_invite(&token).unwrap().is_none());
        assert!(matches!(
            db.redeem_invite(&token, "u-b2", &cred("c-b2")),
            Err(AdminStoreError::InviteInvalid)
        ));
        assert!(db.list_pending_invites().unwrap().is_empty());
    }

    #[test]
    fn expired_and_revoked_invites_are_rejected() {
        let (_d, db) = db();
        owner(&db);
        let (_, expired) = db
            .create_admin_invite("e@example.com", AdminRole::Admin, "u-owner", -1)
            .unwrap();
        assert!(db.peek_invite(&expired).unwrap().is_none());
        assert!(matches!(
            db.redeem_invite(&expired, "u-e", &cred("c-e")),
            Err(AdminStoreError::InviteInvalid)
        ));

        let (inv, revoked) = db
            .create_admin_invite("r@example.com", AdminRole::Admin, "u-owner", 3600)
            .unwrap();
        db.revoke_invite(&inv.id).unwrap();
        assert!(db.peek_invite(&revoked).unwrap().is_none());
        assert!(matches!(
            db.revoke_invite(&inv.id),
            Err(AdminStoreError::NotFound)
        ));
        assert!(db.peek_invite("not-a-token").unwrap().is_none());
    }

    #[test]
    fn invite_for_existing_email_is_rejected() {
        let (_d, db) = db();
        owner(&db);
        assert!(matches!(
            db.create_admin_invite("owner@example.com", AdminRole::Admin, "x", 3600),
            Err(AdminStoreError::EmailTaken)
        ));
    }

    #[test]
    fn duplicate_credential_is_rejected() {
        let (_d, db) = db();
        owner(&db);
        let (_, token) = db
            .create_admin_invite("b@example.com", AdminRole::Admin, "u-owner", 3600)
            .unwrap();
        assert!(matches!(
            db.redeem_invite(&token, "u-b", &cred("c-owner")),
            Err(AdminStoreError::CredentialExists)
        ));
        // The failed redemption rolled back: the invite is still usable.
        assert!(db.peek_invite(&token).unwrap().is_some());
    }

    #[test]
    fn single_owner_is_protected_and_recovery_stays_initialized() {
        let (_d, db) = db();
        let o = owner(&db);
        assert!(matches!(
            db.delete_admin_user(&o.id),
            Err(AdminStoreError::CannotRemoveOwner)
        ));
        assert!(matches!(
            db.create_admin_invite("o2@example.com", AdminRole::Owner, &o.id, 3600),
            Err(AdminStoreError::OwnerExists)
        ));

        let (_, token) = db.create_cli_admin_invite("a@example.com", 3600).unwrap();
        let a = db.redeem_invite(&token, "u-a", &cred("c-a")).unwrap();
        assert_eq!(a.role, AdminRole::Admin);
        db.delete_admin_user(&a.id).unwrap();
        assert_eq!(db.admin_count().unwrap(), 1);
        assert!(db.list_admin_credentials(&a.id).unwrap().is_empty());

        // Host CLI recovery removes the owner; `admin_ever_initialized` stays true!
        db.delete_admin_user_force(&o.id).unwrap();
        assert_eq!(db.admin_count().unwrap(), 0);
        assert!(db.admin_ever_initialized().unwrap());

        let (_, first_cli_tok) = db
            .create_cli_admin_invite("typo@example.com", 3600)
            .unwrap();
        let (_, recovery_tok) = db
            .create_cli_admin_invite("new-owner@example.com", 3600)
            .unwrap();
        assert!(db.peek_invite(&first_cli_tok).unwrap().is_none());
        let new_o = db
            .redeem_invite(&recovery_tok, "u-new-o", &cred("c-new-o"))
            .unwrap();
        assert_eq!(new_o.role, AdminRole::Owner);
    }

    #[test]
    fn credentials_keep_between_one_and_three() {
        let (_d, db) = db();
        let o = owner(&db);
        assert!(matches!(
            db.delete_admin_credential(&o.id, "c-owner"),
            Err(AdminStoreError::LastCredential)
        ));
        db.add_admin_credential(&o.id, &cred("c-owner-2")).unwrap();
        db.add_admin_credential(&o.id, &cred("c-owner-3")).unwrap();
        assert_eq!(db.list_admin_credentials(&o.id).unwrap().len(), 3);
        assert!(matches!(
            db.add_admin_credential(&o.id, &cred("c-owner-4")),
            Err(AdminStoreError::MaxCredentialsReached)
        ));
        assert!(matches!(
            db.delete_admin_credential(&o.id, "nope"),
            Err(AdminStoreError::NotFound)
        ));
        db.delete_admin_credential(&o.id, "c-owner").unwrap();
        assert_eq!(db.list_admin_credentials(&o.id).unwrap().len(), 2);
    }

    #[test]
    fn sessions_resolve_among_multiple_cookies_and_die_with_user() {
        let (_d, db) = db();
        let o = owner(&db);
        let token = db.create_admin_session(&o.id, 3600, Some("ua")).unwrap();
        let (user, slid) = db
            .resolve_admin_sessions(&["stale".to_string(), token.clone()], 3600)
            .unwrap()
            .unwrap();
        assert_eq!(user.id, o.id);
        assert!(slid.is_none());
        assert!(
            db.resolve_admin_sessions(&["bogus".to_string()], 3600)
                .unwrap()
                .is_none()
        );

        let expired = db.create_admin_session(&o.id, -1, None).unwrap();
        assert!(
            db.resolve_admin_sessions(&[expired], 3600)
                .unwrap()
                .is_none()
        );

        db.delete_admin_sessions(std::slice::from_ref(&token))
            .unwrap();
        assert!(db.resolve_admin_sessions(&[token], 3600).unwrap().is_none());

        // Deleting a user kills their sessions.
        let (_, inv) = db
            .create_admin_invite("a2@example.com", AdminRole::Admin, &o.id, 3600)
            .unwrap();
        let a2 = db.redeem_invite(&inv, "u-a2", &cred("c-a2")).unwrap();
        let t2 = db.create_admin_session(&a2.id, 3600, None).unwrap();
        db.delete_admin_user(&a2.id).unwrap();
        assert!(db.resolve_admin_sessions(&[t2], 3600).unwrap().is_none());
    }

    #[test]
    fn session_slides_when_past_half_life_and_returns_refresh_cookie() {
        let (_d, db) = db();
        let o = owner(&db);
        // ttl 100s but resolve with ttl 1000s → remaining (100) < 500 → extend.
        let token = db.create_admin_session(&o.id, 100, None).unwrap();
        let (_, slid) = db
            .resolve_admin_sessions(std::slice::from_ref(&token), 1000)
            .unwrap()
            .unwrap();
        let slid = slid.expect("should report slid cookie");
        assert_eq!(slid.token, token);
        assert!(slid.max_age_secs > 900);
    }

    #[test]
    fn tokens_and_email_validation() {
        let a = generate_token();
        let b = generate_token();
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
        assert_ne!(hash_token(&a), a);
        assert_eq!(
            validate_admin_email(" Admin@Example.COM ").as_deref(),
            Some("admin@example.com")
        );
        assert!(validate_admin_email("admin@localhost").is_none());
    }
}
