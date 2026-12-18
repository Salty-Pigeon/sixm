//! Player accounts: kept in SQLite at `data_dir/accounts.db`, used by the
//! web service (`auth`) and by the admin's `gameroo-hub user ...` alike.
//!
//! What is kept: a display name, an email (never sent anywhere, never
//! shown to anyone else), an argon2id hash of the password, sessions (only
//! the SHA-256 of each token), and the SixM keys linked to the account.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};
use ring::rand::{SecureRandom, SystemRandom};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use gameroo_channel::account::{check_display_name, check_email, check_password, display_key};

/// A session lasts this long after it was last used.
pub const SESSION_DAYS: u64 = 90;
pub const SESSION_SECS: u64 = SESSION_DAYS * 24 * 3600;
/// A session's last use is written at most this often (fewer writes).
const TOUCH_EVERY: u64 = 3600;
/// The most SixM keys one account holds.
pub const MAX_KEYS: usize = 8;
/// How long a password reset link works.
pub const RESET_SECS: u64 = 3600;
/// An account is sent one reset link in this long,
const RESET_GAP: u64 = 120;
/// and at most this many a day.
const RESETS_A_DAY: i64 = 5;
const DAY: u64 = 24 * 3600;
/// The longest session label (`"GameRoo Launcher"` and such).
pub const MAX_LABEL: usize = 64;

/// The argon2id cost: OWASP's 19 MiB, 2 passes, one lane.
const M_COST: u32 = 19 * 1024;
const T_COST: u32 = 2;
const P_COST: u32 = 1;

/// The schema, one step per version. Applied in order, each once.
const MIGRATIONS: &[&str] = &[
    // 1: users, their sessions, their SixM keys.
    "CREATE TABLE users (
        id INTEGER PRIMARY KEY,
        display_name TEXT NOT NULL,
        display_key TEXT NOT NULL UNIQUE,
        email TEXT NOT NULL UNIQUE,
        password_hash TEXT NOT NULL,
        created INTEGER NOT NULL,
        updated INTEGER NOT NULL,
        disabled INTEGER NOT NULL DEFAULT 0
    );
    CREATE TABLE sessions (
        token_sha256 BLOB PRIMARY KEY,
        user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        created INTEGER NOT NULL,
        last_used INTEGER NOT NULL,
        expires INTEGER NOT NULL,
        label TEXT NOT NULL DEFAULT ''
    );
    CREATE INDEX sessions_user ON sessions(user_id);
    CREATE TABLE player_keys (
        key TEXT NOT NULL UNIQUE,
        user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        linked INTEGER NOT NULL
    );
    CREATE INDEX player_keys_user ON player_keys(user_id);",
    // 2: each account's game progress, kept for the game servers.
    "CREATE TABLE profiles (
        user_id INTEGER PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
        data TEXT NOT NULL,
        version INTEGER NOT NULL,
        updated INTEGER NOT NULL,
        updated_by TEXT NOT NULL DEFAULT ''
    );",
    // 3: super admins: admins on every official server, and of the hub's admin page.
    "ALTER TABLE users ADD COLUMN super_admin INTEGER NOT NULL DEFAULT 0;",
    // 4: roles below super admin: '' (a player), 'mapper' (publishes maps),
    // 'admin' (also an admin on every official server). A super admin is
    // still `super_admin` (so `user promote` and older hubs agree).
    "ALTER TABLE users ADD COLUMN role TEXT NOT NULL DEFAULT '';",
    // 5: community maps: players' submissions (the map itself is a file,
    // `crate::community`) and everyone's up or down vote on each.
    "CREATE TABLE community_maps (
        id TEXT PRIMARY KEY,
        user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        name TEXT NOT NULL,
        description TEXT NOT NULL DEFAULT '',
        modes TEXT NOT NULL DEFAULT '[]',
        submitted INTEGER NOT NULL,
        updated INTEGER NOT NULL,
        sha256 TEXT NOT NULL,
        size INTEGER NOT NULL
    );
    CREATE INDEX community_maps_user ON community_maps(user_id);
    CREATE TABLE community_votes (
        map_id TEXT NOT NULL REFERENCES community_maps(id) ON DELETE CASCADE,
        user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        vote INTEGER NOT NULL,
        at INTEGER NOT NULL,
        PRIMARY KEY (map_id, user_id)
    );",
    // 6: tiers staff give an account on top of the ones its level earns.
    "ALTER TABLE users ADD COLUMN tier_bonus INTEGER NOT NULL DEFAULT 0;",
    // 7: supporters: the tiers an account bought, and each payment (kept
    // when its account is deleted: no foreign key).
    "ALTER TABLE users ADD COLUMN supporter_tiers INTEGER NOT NULL DEFAULT 0;
    CREATE TABLE purchases (
        id INTEGER PRIMARY KEY,
        checkout TEXT NOT NULL UNIQUE,
        payment TEXT NOT NULL DEFAULT '',
        user_id INTEGER NOT NULL,
        tiers INTEGER NOT NULL,
        credits INTEGER NOT NULL,
        amount INTEGER NOT NULL,
        currency TEXT NOT NULL,
        state TEXT NOT NULL DEFAULT 'paid',
        created INTEGER NOT NULL,
        updated INTEGER NOT NULL
    );
    CREATE INDEX purchases_payment ON purchases(payment);
    CREATE INDEX purchases_user ON purchases(user_id);",
    // 8: password reset links sent by email: the hash of each link's token.
    "CREATE TABLE password_resets (
        token_sha256 BLOB PRIMARY KEY,
        user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        created INTEGER NOT NULL,
        expires INTEGER NOT NULL
    );
    CREATE INDEX password_resets_user ON password_resets(user_id);",
    // 9: the addons marketplace (`crate::market`).
    crate::market::SCHEMA,
    // 10: the marketplace's chunked uploads, virus scans, and held files that run out.
    crate::market::SCHEMA_UPLOADS,
    // 11: addon payments are paid out at once, the waiting ones too.
    crate::market::SCHEMA_INSTANT,
    // 12: addons are paid for on the creator's own Stripe account.
    crate::market::SCHEMA_DIRECT,
    // 13: addons paid for in crypto, and creators' crypto payouts.
    crate::market::SCHEMA_CRYPTO,
    // 14: a verified Discord identity can belong to one seller only.
    "CREATE TABLE mk_discord (user_id INTEGER PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
        discord_id TEXT NOT NULL, code TEXT NOT NULL, expires INTEGER NOT NULL,
        checked INTEGER NOT NULL DEFAULT 0, verified INTEGER NOT NULL DEFAULT 0);
     CREATE UNIQUE INDEX mk_discord_verified ON mk_discord(discord_id) WHERE verified > 0;",
];

/// A tier is earned every this many levels.
pub const LEVELS_PER_TIER: u64 = 10;
/// The most tiers levels earn (level 100 and up).
pub const TIER_CAP: u32 = 10;
/// The most tiers staff may give an account on top.
pub const MAX_TIER_BONUS: u32 = 20;
/// The most bought tiers counted for an account (a bound, not a price list).
pub const MAX_SUPPORTER_TIERS: u32 = 100_000;

/// The tiers `level` earns: one every [`LEVELS_PER_TIER`] levels, up to [`TIER_CAP`].
pub fn level_tier(level: u64) -> u32 {
    (level / LEVELS_PER_TIER).min(TIER_CAP as u64) as u32
}

/// An account's tier: what its level earns, and `extra` on top (what staff
/// gave and what it bought: [`User::extra_tiers`]).
pub fn tier(level: u64, extra: u32) -> u32 {
    level_tier(level) + extra.min(MAX_TIER_BONUS + MAX_SUPPORTER_TIERS)
}

/// The level at which the next tier comes, if levels earn any more.
pub fn next_tier_level(level: u64) -> Option<u64> {
    let have = level_tier(level);
    (have < TIER_CAP).then(|| (have as u64 + 1) * LEVELS_PER_TIER)
}

/// The level a profile's JSON says (1 if none: a new player's).
pub fn level_of(data: &str) -> u64 {
    let v: serde_json::Value = serde_json::from_str(data).unwrap_or_default();
    let n = v.get("level").and_then(|l| l.as_u64().or_else(|| l.as_f64().filter(|f| *f >= 1.0 && *f < 1e15).map(|f| f as u64)));
    n.unwrap_or(1).max(1)
}

/// A community map as listed: who submitted it, and its votes.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CommunityMap {
    pub id: String,
    pub name: String,
    /// The submitter's account and display name.
    pub by_id: i64,
    pub by: String,
    pub description: String,
    /// The gamemodes the submitter suggests it for.
    pub modes: Vec<String>,
    pub submitted: u64,
    pub updated: u64,
    pub sha256: String,
    pub size: u64,
    pub up: u64,
    pub down: u64,
    /// The asking account's vote: 1, -1, or 0 (none, or not signed in).
    pub mine: i64,
}

/// What an account may do, least to most. Each role can do what the ones
/// before it can.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Player,
    /// Publishes maps from Forge into the official servers' pools.
    Mapper,
    /// Also an admin on every official server.
    Admin,
    /// Also the hub's admin page: accounts, roles and credits.
    SuperAdmin,
}

impl Role {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "player" => Some(Self::Player),
            "mapper" => Some(Self::Mapper),
            "admin" => Some(Self::Admin),
            "super_admin" => Some(Self::SuperAdmin),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Player => "player",
            Self::Mapper => "mapper",
            Self::Admin => "admin",
            Self::SuperAdmin => "super_admin",
        }
    }

    fn of(super_admin: bool, role: &str) -> Self {
        if super_admin {
            Self::SuperAdmin
        } else {
            match role {
                "admin" => Self::Admin,
                "mapper" => Self::Mapper,
                _ => Self::Player,
            }
        }
    }
}

/// The most a profile's JSON may take.
pub const MAX_PROFILE: usize = 64 * 1024;

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Where the accounts are kept.
pub fn db_path(data_dir: &Path) -> PathBuf {
    data_dir.join("accounts.db")
}

/// Why something was refused: an HTTP status, the field it was about (for
/// the launcher to show it there), and what to tell the player.
#[derive(Debug, Clone, PartialEq)]
pub struct Fail {
    pub status: u16,
    pub field: Option<&'static str>,
    pub message: String,
}

impl Fail {
    pub fn new(status: u16, field: Option<&'static str>, message: impl Into<String>) -> Fail {
        Fail { status, field, message: message.into() }
    }
    fn bad(field: &'static str, message: String) -> Fail {
        Fail::new(400, Some(field), message)
    }
    pub(crate) fn db(e: rusqlite::Error) -> Fail {
        eprintln!("accounts.db: {e}");
        Fail::new(500, None, "the account store failed; try again later")
    }
}

impl std::fmt::Display for Fail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// An account, as its owner (and the admin) sees it.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct User {
    pub id: i64,
    pub display_name: String,
    pub email: String,
    pub created: u64,
    pub updated: u64,
    pub disabled: bool,
    /// An admin on every official server, and of the hub's admin page.
    pub super_admin: bool,
    pub role: Role,
    /// Tiers staff gave on top of the ones its level earns.
    pub tier_bonus: u32,
    /// Tiers it bought as a supporter.
    pub supporter_tiers: u32,
}

impl User {
    /// The tiers on top of the ones its level earns: staff's and bought.
    pub fn extra_tiers(&self) -> u32 {
        self.tier_bonus + self.supporter_tiers
    }

    /// May publish maps into the official servers' pools.
    pub fn publishes_maps(&self) -> bool {
        self.role >= Role::Mapper
    }

    /// An admin on every official server.
    pub fn server_admin(&self) -> bool {
        self.role >= Role::Admin
    }
}

/// A SixM key linked to an account.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct LinkedKey {
    pub key: String,
    pub linked: u64,
}

/// An account's game progress: JSON text (an object), and its version,
/// which goes up by one with each write.
#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    pub data: String,
    pub version: u64,
    pub updated: u64,
    /// The game server's key that wrote it last (`admin` for `user reset-profile`).
    pub updated_by: String,
}

/// A profile write: done (the new version), or refused because the
/// version given isn't the one kept (the profile as it is).
#[derive(Debug, Clone, PartialEq)]
pub enum Written {
    Done(u64),
    Stale(Profile),
}

/// What a game server learns about a SixM key: the account and its name.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Linked {
    pub account: String,
    pub display_name: String,
    /// An admin or super admin: an admin on the server asking.
    pub admin: bool,
    /// Tiers on top of the ones its level earns: staff's and bought, added.
    pub tier_bonus: u32,
}

/// A supporter payment taken back: whose, and what went with it.
#[derive(Debug, Clone, PartialEq)]
pub struct Refunded {
    pub user: i64,
    pub tiers: u32,
    pub credits: i64,
}

/// A session, for the admin's `user show`.
#[derive(Debug, Clone, Serialize)]
pub struct Session {
    pub created: u64,
    pub last_used: u64,
    pub expires: u64,
    pub label: String,
}

const USER_COLUMNS: &str = "id, display_name, email, created, updated, disabled, super_admin, role, tier_bonus, supporter_tiers";

fn user_row(r: &rusqlite::Row) -> rusqlite::Result<User> {
    Ok(User {
        id: r.get(0)?,
        display_name: r.get(1)?,
        email: r.get(2)?,
        created: r.get::<_, i64>(3)?.max(0) as u64,
        updated: r.get::<_, i64>(4)?.max(0) as u64,
        disabled: r.get::<_, i64>(5)? != 0,
        super_admin: r.get::<_, i64>(6)? != 0,
        role: Role::of(r.get::<_, i64>(6)? != 0, &r.get::<_, String>(7)?),
        tier_bonus: bonus(r.get(8)?),
        supporter_tiers: bought(r.get(9)?),
    })
}

/// Stored bought tiers, within what is counted.
fn bought(n: i64) -> u32 {
    n.clamp(0, MAX_SUPPORTER_TIERS as i64) as u32
}

/// A stored tier bonus, within what staff may give.
fn bonus(n: i64) -> u32 {
    n.clamp(0, MAX_TIER_BONUS as i64) as u32
}

/// A UNIQUE constraint broken: which one.
fn taken(e: &rusqlite::Error) -> Option<Fail> {
    let text = e.to_string();
    if !text.contains("UNIQUE") {
        return None;
    }
    if text.contains("users.display_key") {
        Some(Fail::new(409, Some("display_name"), "That display name is taken."))
    } else if text.contains("users.email") {
        Some(Fail::new(409, Some("email"), "There is already an account with that email."))
    } else {
        None
    }
}

/// A session label: printable, short.
pub fn clean_label(label: Option<&str>) -> String {
    label.unwrap_or_default().chars().filter(|c| !c.is_control()).take(MAX_LABEL).collect::<String>().trim().to_owned()
}

pub struct Db {
    pub(crate) conn: Connection,
}

impl Db {
    /// Opens (or makes) the store at `path`, up to the newest schema.
    pub fn open(path: &Path) -> Result<Db, String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let conn = Connection::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let db = Db { conn };
        db.setup().map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(db)
    }

    fn setup(&self) -> rusqlite::Result<()> {
        let c = &self.conn;
        c.busy_timeout(std::time::Duration::from_secs(5))?;
        // WAL: readers don't wait for the writer, and the admin's CLI can
        // work while the hub runs.
        let _: String = c.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
        c.execute_batch("PRAGMA foreign_keys = ON; PRAGMA synchronous = NORMAL;")?;
        c.execute_batch("CREATE TABLE IF NOT EXISTS migrations (version INTEGER PRIMARY KEY, applied INTEGER NOT NULL);")?;
        let have: i64 = c.query_row("SELECT COALESCE(MAX(version), 0) FROM migrations", [], |r| r.get(0))?;
        for (i, sql) in MIGRATIONS.iter().enumerate() {
            let version = i as i64 + 1;
            if version <= have {
                continue;
            }
            let tx = c.unchecked_transaction()?;
            tx.execute_batch(sql)?;
            tx.execute("INSERT INTO migrations (version, applied) VALUES (?1, ?2)", params![version, now() as i64])?;
            tx.commit()?;
        }
        Ok(())
    }

    /// A new account. The name, email and password are checked here.
    pub fn create_user(&self, name: &str, email: &str, password_hash: &str, at: u64) -> Result<User, Fail> {
        let name = check_display_name(name).map_err(|e| Fail::bad("display_name", e))?;
        let email = check_email(email).map_err(|e| Fail::bad("email", e))?;
        let done = self.conn.execute(
            "INSERT INTO users (display_name, display_key, email, password_hash, created, updated) VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
            params![name, display_key(&name), email, password_hash, at as i64],
        );
        match done {
            Ok(_) => self.user(self.conn.last_insert_rowid()).and_then(|u| u.ok_or_else(|| Fail::new(500, None, "the account vanished"))),
            Err(e) => Err(taken(&e).unwrap_or_else(|| Fail::db(e))),
        }
    }

    pub fn user(&self, id: i64) -> Result<Option<User>, Fail> {
        self.conn
            .query_row(&format!("SELECT {USER_COLUMNS} FROM users WHERE id = ?1"), [id], user_row)
            .optional()
            .map_err(Fail::db)
    }

    /// The account `login` names (its email, or its display name in any
    /// case), and its password hash.
    pub fn find(&self, login: &str) -> Result<Option<(User, String)>, Fail> {
        let login = login.trim();
        let (column, value) = if login.contains('@') { ("email", login.to_lowercase()) } else { ("display_key", display_key(login)) };
        self.conn
            .query_row(&format!("SELECT {USER_COLUMNS}, password_hash FROM users WHERE {column} = ?1"), [value], |r| Ok((user_row(r)?, r.get(10)?)))
            .optional()
            .map_err(Fail::db)
    }

    // ---- community maps ----

    /// Every community map, newest first, with `viewer`'s vote on each.
    pub fn community(&self, viewer: Option<i64>) -> Result<Vec<CommunityMap>, Fail> {
        let mut st = self
            .conn
            .prepare(
                "SELECT c.id, c.name, c.user_id, u.display_name, c.description, c.modes, c.submitted, c.updated, c.sha256, c.size,
                        (SELECT COUNT(*) FROM community_votes v WHERE v.map_id = c.id AND v.vote > 0),
                        (SELECT COUNT(*) FROM community_votes v WHERE v.map_id = c.id AND v.vote < 0),
                        COALESCE((SELECT v.vote FROM community_votes v WHERE v.map_id = c.id AND v.user_id = ?1), 0)
                 FROM community_maps c JOIN users u ON u.id = c.user_id
                 ORDER BY c.submitted DESC",
            )
            .map_err(Fail::db)?;
        let rows = st
            .query_map([viewer.unwrap_or(-1)], |r| {
                Ok(CommunityMap {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    by_id: r.get(2)?,
                    by: r.get(3)?,
                    description: r.get(4)?,
                    modes: serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or_default(),
                    submitted: r.get::<_, i64>(6)?.max(0) as u64,
                    updated: r.get::<_, i64>(7)?.max(0) as u64,
                    sha256: r.get(8)?,
                    size: r.get::<_, i64>(9)?.max(0) as u64,
                    up: r.get::<_, i64>(10)?.max(0) as u64,
                    down: r.get::<_, i64>(11)?.max(0) as u64,
                    mine: r.get(12)?,
                })
            })
            .map_err(Fail::db)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Fail::db)
    }

    /// Who submitted community map `id`, if it is one.
    pub fn community_owner(&self, id: &str) -> Result<Option<i64>, Fail> {
        self.conn.query_row("SELECT user_id FROM community_maps WHERE id = ?1", [id], |r| r.get(0)).optional().map_err(Fail::db)
    }

    /// How many maps `user` has submitted.
    pub fn community_count(&self, user: i64) -> Result<u64, Fail> {
        self.conn
            .query_row("SELECT COUNT(*) FROM community_maps WHERE user_id = ?1", [user], |r| r.get::<_, i64>(0))
            .map(|n| n.max(0) as u64)
            .map_err(Fail::db)
    }

    /// Submits a map, or updates `user`'s own (its votes stay).
    #[allow(clippy::too_many_arguments)]
    pub fn community_put(&self, id: &str, user: i64, name: &str, description: &str, modes: &[String], sha256: &str, size: u64, at: u64) -> Result<(), Fail> {
        let modes = serde_json::to_string(modes).unwrap_or_else(|_| "[]".into());
        self.conn
            .execute(
                "INSERT INTO community_maps (id, user_id, name, description, modes, submitted, updated, sha256, size)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?7, ?8)
                 ON CONFLICT(id) DO UPDATE SET name = excluded.name, description = excluded.description, modes = excluded.modes,
                    updated = excluded.updated, sha256 = excluded.sha256, size = excluded.size
                 WHERE community_maps.user_id = excluded.user_id",
                params![id, user, name, description, modes, at as i64, sha256, size as i64],
            )
            .map_err(Fail::db)?;
        Ok(())
    }

    /// How many community maps there are.
    pub fn community_total(&self) -> Result<u64, Fail> {
        self.conn.query_row("SELECT COUNT(*) FROM community_maps", [], |r| r.get::<_, i64>(0)).map(|n| n.max(0) as u64).map_err(Fail::db)
    }

    /// Takes a community map (and its votes) away. Whether there was one.
    pub fn community_delete(&self, id: &str) -> Result<bool, Fail> {
        Ok(self.conn.execute("DELETE FROM community_maps WHERE id = ?1", [id]).map_err(Fail::db)? > 0)
    }

    /// `user`'s vote on a community map: 1 up, -1 down, 0 takes it back.
    pub fn community_vote(&self, id: &str, user: i64, vote: i64, at: u64) -> Result<(), Fail> {
        if vote == 0 {
            self.conn.execute("DELETE FROM community_votes WHERE map_id = ?1 AND user_id = ?2", params![id, user]).map_err(Fail::db)?;
        } else {
            self.conn
                .execute(
                    "INSERT INTO community_votes (map_id, user_id, vote, at) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(map_id, user_id) DO UPDATE SET vote = excluded.vote, at = excluded.at",
                    params![id, user, vote.signum(), at as i64],
                )
                .map_err(Fail::db)?;
        }
        Ok(())
    }

    pub fn list(&self) -> Result<Vec<User>, Fail> {
        let mut st = self.conn.prepare(&format!("SELECT {USER_COLUMNS} FROM users ORDER BY id")).map_err(Fail::db)?;
        let rows = st.query_map([], user_row).map_err(Fail::db)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Fail::db)
    }

    pub fn set_password_hash(&self, id: i64, hash: &str, at: u64) -> Result<(), Fail> {
        self.conn.execute("UPDATE users SET password_hash = ?2, updated = ?3 WHERE id = ?1", params![id, hash, at as i64]).map_err(Fail::db)?;
        Ok(())
    }

    pub fn rename(&self, id: i64, name: &str, at: u64) -> Result<User, Fail> {
        let name = check_display_name(name).map_err(|e| Fail::bad("display_name", e))?;
        let done = self.conn.execute(
            "UPDATE users SET display_name = ?2, display_key = ?3, updated = ?4 WHERE id = ?1",
            params![id, name, display_key(&name), at as i64],
        );
        if let Err(e) = done {
            return Err(taken(&e).unwrap_or_else(|| Fail::db(e)));
        }
        self.user(id)?.ok_or_else(|| Fail::new(404, None, "no such account"))
    }

    /// Disables (or enables) an account. A disabled one can't sign in, its
    /// sessions are gone, and its name isn't given out for its keys.
    pub fn set_disabled(&self, id: i64, disabled: bool, at: u64) -> Result<(), Fail> {
        self.conn.execute("UPDATE users SET disabled = ?2, updated = ?3 WHERE id = ?1", params![id, disabled as i64, at as i64]).map_err(Fail::db)?;
        if disabled {
            self.drop_sessions(id, None)?;
        }
        Ok(())
    }

    /// Makes an account a super admin, or not.
    pub fn set_super_admin(&self, id: i64, on: bool, at: u64) -> Result<(), Fail> {
        self.conn.execute("UPDATE users SET super_admin = ?2, updated = ?3 WHERE id = ?1", params![id, on as i64, at as i64]).map_err(Fail::db)?;
        Ok(())
    }

    /// Gives an account a role (a super admin's too: that flag follows it).
    pub fn set_role(&self, id: i64, role: Role, at: u64) -> Result<(), Fail> {
        let below = if role == Role::SuperAdmin { "" } else { role.name() };
        let below = if below == "player" { "" } else { below };
        self.conn
            .execute(
                "UPDATE users SET super_admin = ?2, role = ?3, updated = ?4 WHERE id = ?1",
                params![id, (role == Role::SuperAdmin) as i64, below, at as i64],
            )
            .map_err(Fail::db)?;
        Ok(())
    }

    /// Sets the tiers staff give an account on top of its level's.
    pub fn set_tier_bonus(&self, id: i64, bonus: u32, at: u64) -> Result<(), Fail> {
        if bonus > MAX_TIER_BONUS {
            return Err(Fail::new(400, Some("bonus"), format!("A tier bonus is 0 to {MAX_TIER_BONUS}.")));
        }
        self.conn.execute("UPDATE users SET tier_bonus = ?2, updated = ?3 WHERE id = ?1", params![id, bonus, at as i64]).map_err(Fail::db)?;
        Ok(())
    }

    /// `user`'s level, from its game progress (1 if it has none yet).
    pub fn level(&self, user: i64) -> Result<u64, Fail> {
        Ok(self.profile(user)?.map_or(1, |p| level_of(&p.data)))
    }

    /// Adds `delta` credits (negative takes them, never below 0) to `user`'s
    /// game progress. Its version goes up, so a game server holding the old
    /// one gets this one back (409) rather than writing over it. The new
    /// balance.
    pub fn add_credits(&self, user: i64, delta: i64, at: u64) -> Result<i64, Fail> {
        let tx = self.conn.unchecked_transaction().map_err(Fail::db)?;
        let next = self.credit(&tx, user, delta, at)?;
        tx.commit().map_err(Fail::db)?;
        Ok(next)
    }

    /// [`Db::add_credits`], inside `tx`.
    fn credit(&self, tx: &rusqlite::Transaction, user: i64, delta: i64, at: u64) -> Result<i64, Fail> {
        let kept = self.profile(user)?;
        let mut data: serde_json::Value = kept.as_ref().and_then(|p| serde_json::from_str(&p.data).ok()).unwrap_or_else(|| serde_json::json!({}));
        let Some(obj) = data.as_object_mut() else {
            return Err(Fail::new(409, None, "this account's progress isn't readable"));
        };
        let have = obj.get("credits").and_then(serde_json::Value::as_i64).unwrap_or(0);
        let next = have.saturating_add(delta).clamp(0, 1_000_000_000);
        obj.insert("credits".into(), next.into());
        let text = data.to_string();
        if text.len() > MAX_PROFILE {
            return Err(Fail::new(413, None, "this account's progress is too big to write"));
        }
        let version = kept.as_ref().map_or(0, |p| p.version) + 1;
        tx.execute(
            "INSERT INTO profiles (user_id, data, version, updated, updated_by) VALUES (?1, ?2, ?3, ?4, 'admin')
             ON CONFLICT(user_id) DO UPDATE SET data = excluded.data, version = excluded.version, updated = excluded.updated, updated_by = excluded.updated_by",
            params![user, text, version as i64, at as i64],
        )
        .map_err(Fail::db)?;
        Ok(next)
    }

    // ---- supporters ----

    /// A supporter payment that came through: `tiers` bought tiers and
    /// `credits` credits for `user`, once per `checkout` (the payment
    /// service's id for it; it tells the hub more than once). False if this
    /// one was already taken in. `payment` is what a refund will name.
    #[allow(clippy::too_many_arguments)]
    pub fn grant_purchase(&self, checkout: &str, payment: &str, user: i64, tiers: u32, credits: i64, amount: i64, currency: &str, at: u64) -> Result<bool, Fail> {
        let tx = self.conn.unchecked_transaction().map_err(Fail::db)?;
        if self.user(user)?.is_none() {
            return Err(Fail::new(404, None, "no such account"));
        }
        let fresh = tx
            .execute(
                "INSERT OR IGNORE INTO purchases (checkout, payment, user_id, tiers, credits, amount, currency, created, updated) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
                params![checkout, payment, user, tiers, credits, amount, currency, at as i64],
            )
            .map_err(Fail::db)?
            > 0;
        if !fresh {
            return Ok(false);
        }
        tx.execute("UPDATE users SET supporter_tiers = MIN(supporter_tiers + ?2, ?3), updated = ?4 WHERE id = ?1", params![user, tiers, MAX_SUPPORTER_TIERS, at as i64])
            .map_err(Fail::db)?;
        self.credit(&tx, user, credits, at)?;
        tx.commit().map_err(Fail::db)?;
        Ok(true)
    }

    /// A payment refunded or disputed: its tiers and credits are taken back
    /// (never below 0), once. None if `payment` isn't a paid purchase's.
    pub fn refund_purchase(&self, payment: &str, at: u64) -> Result<Option<Refunded>, Fail> {
        if payment.is_empty() {
            return Ok(None);
        }
        let tx = self.conn.unchecked_transaction().map_err(Fail::db)?;
        let found = tx
            .query_row("SELECT id, user_id, tiers, credits FROM purchases WHERE payment = ?1 AND state = 'paid'", [payment], |r| {
                Ok((r.get::<_, i64>(0)?, Refunded { user: r.get(1)?, tiers: bought(r.get(2)?), credits: r.get(3)? }))
            })
            .optional()
            .map_err(Fail::db)?;
        let Some((id, back)) = found else { return Ok(None) };
        tx.execute("UPDATE purchases SET state = 'refunded', updated = ?2 WHERE id = ?1", params![id, at as i64]).map_err(Fail::db)?;
        // A deleted account has nothing left to take back.
        if self.user(back.user)?.is_some() {
            tx.execute("UPDATE users SET supporter_tiers = MAX(supporter_tiers - ?2, 0), updated = ?3 WHERE id = ?1", params![back.user, back.tiers, at as i64])
                .map_err(Fail::db)?;
            self.credit(&tx, back.user, -back.credits, at)?;
        }
        tx.commit().map_err(Fail::db)?;
        Ok(Some(back))
    }

    /// What `user` has paid, all told: payments kept, and their smallest
    /// currency units by currency.
    pub fn purchases(&self, user: i64) -> Result<Vec<(String, u64, i64)>, Fail> {
        let mut st = self
            .conn
            .prepare("SELECT currency, COUNT(*), SUM(amount) FROM purchases WHERE user_id = ?1 AND state = 'paid' GROUP BY currency ORDER BY currency")
            .map_err(Fail::db)?;
        let rows = st.query_map([user], |r| Ok((r.get(0)?, r.get::<_, i64>(1)?.max(0) as u64, r.get(2)?))).map_err(Fail::db)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Fail::db)
    }

    /// When any of `user`'s sessions was last used (0: none).
    pub fn last_seen(&self, user: i64) -> Result<u64, Fail> {
        let t: i64 = self.conn.query_row("SELECT COALESCE(MAX(last_used), 0) FROM sessions WHERE user_id = ?1", [user], |r| r.get(0)).map_err(Fail::db)?;
        Ok(t.max(0) as u64)
    }

    /// Deletes an account, its sessions and its keys.
    pub fn delete(&self, id: i64) -> Result<(), Fail> {
        self.conn.execute("DELETE FROM users WHERE id = ?1", [id]).map_err(Fail::db)?;
        Ok(())
    }

    // ---- sessions ----

    pub fn new_session(&self, user: i64, token_sha256: &[u8; 32], label: &str, at: u64) -> Result<(), Fail> {
        self.conn
            .execute(
                "INSERT INTO sessions (token_sha256, user_id, created, last_used, expires, label) VALUES (?1, ?2, ?3, ?3, ?4, ?5)",
                params![&token_sha256[..], user, at as i64, (at + SESSION_SECS) as i64, label],
            )
            .map_err(Fail::db)?;
        Ok(())
    }

    /// The account a session token's hash belongs to, if the session is
    /// live and the account enabled. Using it pushes its end back.
    pub fn session_user(&self, token_sha256: &[u8; 32], at: u64) -> Result<Option<User>, Fail> {
        let found: Option<(i64, i64, i64)> = self
            .conn
            .query_row("SELECT user_id, last_used, expires FROM sessions WHERE token_sha256 = ?1", [&token_sha256[..]], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()
            .map_err(Fail::db)?;
        let Some((user, last_used, expires)) = found else { return Ok(None) };
        if (expires.max(0) as u64) <= at {
            self.drop_session(token_sha256)?;
            return Ok(None);
        }
        let Some(u) = self.user(user)?.filter(|u| !u.disabled) else { return Ok(None) };
        if at.saturating_sub(last_used.max(0) as u64) >= TOUCH_EVERY {
            self.conn
                .execute("UPDATE sessions SET last_used = ?2, expires = ?3 WHERE token_sha256 = ?1", params![&token_sha256[..], at as i64, (at + SESSION_SECS) as i64])
                .map_err(Fail::db)?;
        }
        Ok(Some(u))
    }

    pub fn drop_session(&self, token_sha256: &[u8; 32]) -> Result<(), Fail> {
        self.conn.execute("DELETE FROM sessions WHERE token_sha256 = ?1", [&token_sha256[..]]).map_err(Fail::db)?;
        Ok(())
    }

    /// Ends every session of `user`, except `keep`'s. How many ended.
    pub fn drop_sessions(&self, user: i64, keep: Option<&[u8; 32]>) -> Result<usize, Fail> {
        let keep: &[u8] = keep.map_or(&[], |k| &k[..]);
        self.conn.execute("DELETE FROM sessions WHERE user_id = ?1 AND token_sha256 != ?2", params![user, keep]).map_err(Fail::db)
    }

    pub fn sessions(&self, user: i64) -> Result<Vec<Session>, Fail> {
        let mut st = self.conn.prepare("SELECT created, last_used, expires, label FROM sessions WHERE user_id = ?1 ORDER BY last_used DESC").map_err(Fail::db)?;
        let rows = st
            .query_map([user], |r| {
                Ok(Session { created: r.get::<_, i64>(0)?.max(0) as u64, last_used: r.get::<_, i64>(1)?.max(0) as u64, expires: r.get::<_, i64>(2)?.max(0) as u64, label: r.get(3)? })
            })
            .map_err(Fail::db)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Fail::db)
    }

    /// Drops sessions that have run out, and reset links a day old (kept
    /// that long to count how many an account was sent).
    pub fn tidy(&self, at: u64) -> Result<usize, Fail> {
        self.conn.execute("DELETE FROM password_resets WHERE created <= ?1", [at.saturating_sub(DAY) as i64]).map_err(Fail::db)?;
        self.conn.execute("DELETE FROM sessions WHERE expires <= ?1", [at as i64]).map_err(Fail::db)
    }

    // ---- password reset links ----

    /// Keeps a new reset link's token hash for `user`. False, and nothing
    /// kept, when the account was sent one moments ago or too many today.
    pub fn new_reset(&self, user: i64, token_sha256: &[u8; 32], at: u64) -> Result<bool, Fail> {
        let (recent, today): (i64, i64) = self
            .conn
            .query_row(
                "SELECT COALESCE(SUM(created > ?2), 0), COUNT(*) FROM password_resets WHERE user_id = ?1 AND created > ?3",
                params![user, at.saturating_sub(RESET_GAP) as i64, at.saturating_sub(DAY) as i64],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(Fail::db)?;
        if recent > 0 || today >= RESETS_A_DAY {
            return Ok(false);
        }
        self.conn
            .execute(
                "INSERT INTO password_resets (token_sha256, user_id, created, expires) VALUES (?1, ?2, ?3, ?4)",
                params![&token_sha256[..], user, at as i64, (at + RESET_SECS) as i64],
            )
            .map_err(Fail::db)?;
        Ok(true)
    }

    /// The account a reset link's token hash is for, if the link still
    /// works and the account is enabled.
    pub fn reset_user(&self, token_sha256: &[u8; 32], at: u64) -> Result<Option<User>, Fail> {
        let user: Option<i64> = self
            .conn
            .query_row("SELECT user_id FROM password_resets WHERE token_sha256 = ?1 AND expires > ?2", params![&token_sha256[..], at as i64], |r| r.get(0))
            .optional()
            .map_err(Fail::db)?;
        match user {
            Some(id) => Ok(self.user(id)?.filter(|u| !u.disabled)),
            None => Ok(None),
        }
    }

    /// Uses a reset link: `user`'s password becomes `hash`, and every
    /// session and every other link of the account ends. False, and nothing
    /// changed, if the link no longer works: one works once.
    pub fn use_reset(&self, token_sha256: &[u8; 32], user: i64, hash: &str, at: u64) -> Result<bool, Fail> {
        let tx = self.conn.unchecked_transaction().map_err(Fail::db)?;
        let live = tx
            .execute("DELETE FROM password_resets WHERE token_sha256 = ?1 AND user_id = ?2 AND expires > ?3", params![&token_sha256[..], user, at as i64])
            .map_err(Fail::db)?
            > 0;
        if !live {
            return Ok(false);
        }
        tx.execute("UPDATE users SET password_hash = ?2, updated = ?3 WHERE id = ?1", params![user, hash, at as i64]).map_err(Fail::db)?;
        tx.execute("DELETE FROM password_resets WHERE user_id = ?1", [user]).map_err(Fail::db)?;
        tx.execute("DELETE FROM sessions WHERE user_id = ?1", [user]).map_err(Fail::db)?;
        tx.commit().map_err(Fail::db)?;
        Ok(true)
    }

    // ---- SixM keys ----

    /// Links `key` (64 hex, checked by the caller's signature check) to
    /// `user`. A key is on one account only: one linked elsewhere moves here,
    /// since whoever holds the key file just proved it.
    pub fn link_key(&self, user: i64, key: &str, at: u64) -> Result<(), Fail> {
        let mine = self.keys(user)?;
        if mine.iter().any(|k| k.key == key) {
            return Ok(());
        }
        if mine.len() >= MAX_KEYS {
            return Err(Fail::new(409, Some("key"), format!("An account holds at most {MAX_KEYS} SixM keys.")));
        }
        self.conn
            .execute(
                "INSERT INTO player_keys (key, user_id, linked) VALUES (?1, ?2, ?3) ON CONFLICT(key) DO UPDATE SET user_id = excluded.user_id, linked = excluded.linked",
                params![key, user, at as i64],
            )
            .map_err(Fail::db)?;
        Ok(())
    }

    pub fn keys(&self, user: i64) -> Result<Vec<LinkedKey>, Fail> {
        let mut st = self.conn.prepare("SELECT key, linked FROM player_keys WHERE user_id = ?1 ORDER BY linked").map_err(Fail::db)?;
        let rows = st.query_map([user], |r| Ok(LinkedKey { key: r.get(0)?, linked: r.get::<_, i64>(1)?.max(0) as u64 })).map_err(Fail::db)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Fail::db)
    }

    /// Takes `key` off `user`'s account; false if it isn't linked to it.
    pub fn unlink_key(&self, user: i64, key: &str) -> Result<bool, Fail> {
        let n = self.conn.execute("DELETE FROM player_keys WHERE key = ?1 AND user_id = ?2", params![key, user]).map_err(Fail::db)?;
        Ok(n > 0)
    }

    /// The display name of the enabled account `key` is linked to.
    pub fn player(&self, key: &str) -> Result<Option<String>, Fail> {
        Ok(self.linked(key)?.map(|l| l.display_name))
    }

    /// The enabled account `key` is linked to, for a game server.
    pub fn linked(&self, key: &str) -> Result<Option<Linked>, Fail> {
        self.conn
            .query_row(
                "SELECT u.id, u.display_name, u.super_admin, u.role, u.tier_bonus, u.supporter_tiers FROM player_keys k JOIN users u ON u.id = k.user_id WHERE k.key = ?1 AND u.disabled = 0",
                [key],
                |r| {
                    let role = Role::of(r.get::<_, i64>(2)? != 0, &r.get::<_, String>(3)?);
                    Ok(Linked { account: r.get::<_, i64>(0)?.to_string(), display_name: r.get(1)?, admin: role >= Role::Admin, tier_bonus: bonus(r.get(4)?) + bought(r.get(5)?) })
                },
            )
            .optional()
            .map_err(Fail::db)
    }

    /// The SixM keys of every enabled admin and super admin.
    pub fn staff_keys(&self) -> Result<Vec<String>, Fail> {
        let mut st = self
            .conn
            .prepare("SELECT k.key FROM player_keys k JOIN users u ON u.id = k.user_id WHERE u.disabled = 0 AND (u.super_admin != 0 OR u.role = 'admin') ORDER BY k.key")
            .map_err(Fail::db)?;
        let rows = st.query_map([], |r| r.get(0)).map_err(Fail::db)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Fail::db)
    }

    // ---- game progress ----

    /// `user`'s profile, if one was ever written.
    pub fn profile(&self, user: i64) -> Result<Option<Profile>, Fail> {
        self.conn
            .query_row("SELECT data, version, updated, updated_by FROM profiles WHERE user_id = ?1", [user], |r| {
                Ok(Profile { data: r.get(0)?, version: r.get::<_, i64>(1)?.max(0) as u64, updated: r.get::<_, i64>(2)?.max(0) as u64, updated_by: r.get(3)? })
            })
            .optional()
            .map_err(Fail::db)
    }

    /// Writes `user`'s profile if `version` is the one kept (0: none yet).
    /// `data` is JSON text, checked by the caller.
    pub fn write_profile(&self, user: i64, data: &str, version: u64, by: &str, at: u64) -> Result<Written, Fail> {
        let tx = self.conn.unchecked_transaction().map_err(Fail::db)?;
        let kept = self.profile(user)?;
        let have = kept.as_ref().map_or(0, |p| p.version);
        if have != version {
            let p = kept.unwrap_or(Profile { data: "{}".into(), version: 0, updated: 0, updated_by: String::new() });
            return Ok(Written::Stale(p));
        }
        let next = have + 1;
        tx.execute(
            "INSERT INTO profiles (user_id, data, version, updated, updated_by) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(user_id) DO UPDATE SET data = excluded.data, version = excluded.version, updated = excluded.updated, updated_by = excluded.updated_by",
            params![user, data, next as i64, at as i64, by],
        )
        .map_err(Fail::db)?;
        tx.commit().map_err(Fail::db)?;
        Ok(Written::Done(next))
    }

    /// Empties `user`'s profile. Its version still goes up, so a game server
    /// holding the old one can't write it back. False if there was none.
    pub fn reset_profile(&self, user: i64, at: u64) -> Result<bool, Fail> {
        let n = self
            .conn
            .execute("UPDATE profiles SET data = '{}', version = version + 1, updated = ?2, updated_by = 'admin' WHERE user_id = ?1", params![user, at as i64])
            .map_err(Fail::db)?;
        Ok(n > 0)
    }
}

// ---- passwords ----

fn argon() -> Argon2<'static> {
    // The constants are valid argon2 parameters.
    let params = Params::new(M_COST, T_COST, P_COST, None).unwrap_or_default();
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
}

/// `password`'s argon2id hash, as a PHC string.
pub fn hash_password(password: &str) -> Result<String, String> {
    let mut salt = [0u8; 16];
    SystemRandom::new().fill(&mut salt).map_err(|_| "no randomness".to_owned())?;
    let salt = SaltString::encode_b64(&salt).map_err(|e| e.to_string())?;
    argon().hash_password(password.as_bytes(), &salt).map(|h| h.to_string()).map_err(|e| e.to_string())
}

/// Whether `password` is the one `hash` was made from.
pub fn verify_password(hash: &str, password: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|h| argon().verify_password(password.as_bytes(), &h).is_ok())
}

/// Whether `hash` was made with other settings than today's (then it is
/// made again at the next sign-in).
pub fn needs_rehash(hash: &str) -> bool {
    let Ok(h) = PasswordHash::new(hash) else { return true };
    let costs = Params::try_from(&h).ok().map(|p| (p.m_cost(), p.t_cost(), p.p_cost()));
    h.algorithm != Algorithm::Argon2id.ident() || h.version != Some(Version::V0x13 as u32) || costs != Some((M_COST, T_COST, P_COST))
}

/// The checks a new password goes through.
pub fn check_new_password(password: &str, email: &str, name: &str) -> Result<(), Fail> {
    check_password(password, email, name).map_err(|e| Fail::bad("password", e))
}

// ---- tokens ----

/// `n` random bytes.
pub fn random<const N: usize>() -> Result<[u8; N], String> {
    let mut b = [0u8; N];
    SystemRandom::new().fill(&mut b).map_err(|_| "no randomness".to_owned())?;
    Ok(b)
}

/// base64url without padding.
pub fn base64url(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..=chunk.len() {
            out.push(char::from(ABC[((n >> (18 - 6 * i)) & 63) as usize]));
        }
    }
    out
}

/// A new session token (32 random bytes, base64url), and its SHA-256.
pub fn new_token() -> Result<(String, [u8; 32]), String> {
    let token = base64url(&random::<32>()?);
    let hash = token_hash(&token);
    Ok((token, hash))
}

pub fn token_hash(token: &str) -> [u8; 32] {
    let mut out = [0u8; 32];
    out.copy_from_slice(ring::digest::digest(&ring::digest::SHA256, token.as_bytes()).as_ref());
    out
}

/// A temporary password for `user reset-password`: 16 letters and digits.
pub fn temporary_password() -> Result<String, String> {
    const ABC: &[u8] = b"abcdefghijkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let bytes = random::<16>()?;
    Ok(bytes.iter().map(|b| char::from(ABC[usize::from(*b) % ABC.len()])).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db(name: &str) -> Db {
        let dir = std::env::temp_dir().join(format!("gameroo-accounts-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Db::open(&db_path(&dir)).unwrap()
    }

    #[test]
    fn base64url_matches_the_standard() {
        assert_eq!(base64url(b""), "");
        assert_eq!(base64url(b"f"), "Zg");
        assert_eq!(base64url(b"fo"), "Zm8");
        assert_eq!(base64url(b"foo"), "Zm9v");
        assert_eq!(base64url(&[0xfb, 0xff]), "-_8");
        assert_eq!(new_token().unwrap().0.len(), 43);
    }

    #[test]
    fn passwords_hash_and_check() {
        let h = hash_password("correct horse battery").unwrap();
        assert!(h.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"), "{h}");
        assert!(verify_password(&h, "correct horse battery"));
        assert!(!verify_password(&h, "correct horse batterz"));
        assert!(!needs_rehash(&h));
        let weaker = Argon2::new(Algorithm::Argon2id, Version::V0x13, Params::new(8 * 1024, 1, 1, None).unwrap());
        let old = weaker.hash_password(b"pw", &SaltString::encode_b64(&[1; 16]).unwrap()).unwrap().to_string();
        assert!(needs_rehash(&old));
        assert!(verify_password(&old, "pw"), "old settings still verify (they are in the string)");
        assert!(!verify_password("not a hash", "pw"));
    }

    #[test]
    fn the_store_keeps_names_unique_and_migrates_once() {
        let d = db("store");
        let u = d.create_user("Roo Racer", "Roo@Example.com", "h", 10).unwrap();
        assert_eq!((u.display_name.as_str(), u.email.as_str()), ("Roo Racer", "roo@example.com"));
        assert_eq!(d.create_user("roo RACER", "b@example.com", "h", 10).unwrap_err().field, Some("display_name"));
        assert_eq!(d.create_user("Other", "ROO@example.com", "h", 10).unwrap_err().status, 409);
        assert_eq!(d.find("ROO racer").unwrap().unwrap().0.id, u.id);
        assert_eq!(d.find("roo@EXAMPLE.com").unwrap().unwrap().0.id, u.id);
        assert!(d.find("nobody").unwrap().is_none());
        // Opening again runs no migration twice.
        let path = d.conn.path().unwrap().to_owned();
        drop(d);
        let again = Db::open(Path::new(&path)).unwrap();
        assert_eq!(again.list().unwrap().len(), 1);
        let versions: i64 = again.conn.query_row("SELECT COUNT(*) FROM migrations", [], |r| r.get(0)).unwrap();
        assert_eq!(versions, MIGRATIONS.len() as i64);
        let mode: String = again.conn.query_row("PRAGMA journal_mode", [], |r| r.get(0)).unwrap();
        assert_eq!(mode, "wal");
    }

    #[test]
    fn sessions_run_out_and_keys_move() {
        let d = db("sessions");
        let a = d.create_user("Alpha", "a@example.com", "h", 0).unwrap();
        let b = d.create_user("Bravo", "b@example.com", "h", 0).unwrap();
        let (_, t) = new_token().unwrap();
        d.new_session(a.id, &t, "test", 100).unwrap();
        assert_eq!(d.session_user(&t, 200).unwrap().unwrap().id, a.id);
        // Used late on: pushed back.
        assert!(d.session_user(&t, 100 + SESSION_SECS - 1).unwrap().is_some());
        assert!(d.session_user(&t, 100 + SESSION_SECS + 10).unwrap().is_some(), "slid");
        assert!(d.session_user(&t, 100 + 3 * SESSION_SECS).unwrap().is_none());
        let key = "a".repeat(64);
        d.link_key(a.id, &key, 1).unwrap();
        assert_eq!(d.player(&key).unwrap().as_deref(), Some("Alpha"));
        d.link_key(b.id, &key, 2).unwrap();
        assert_eq!(d.player(&key).unwrap().as_deref(), Some("Bravo"));
        assert!(d.keys(a.id).unwrap().is_empty());
        d.set_disabled(b.id, true, 3).unwrap();
        assert_eq!(d.player(&key).unwrap(), None);
        d.delete(b.id).unwrap();
        assert!(d.keys(b.id).unwrap().is_empty());
    }

    #[test]
    fn a_reset_link_works_once_within_the_hour_and_few_are_sent() {
        let db = db("resets");
        let u = db.create_user("Roo", "roo@example.com", "old", 1000).unwrap();
        let (a, b, c) = ([1u8; 32], [2u8; 32], [3u8; 32]);
        db.new_session(u.id, &[9u8; 32], "pc", 1000).unwrap();
        assert!(db.new_reset(u.id, &a, 1000).unwrap());
        assert!(!db.new_reset(u.id, &b, 1000 + RESET_GAP - 1).unwrap(), "one in a while");
        assert!(db.new_reset(u.id, &b, 1000 + RESET_GAP).unwrap());
        assert_eq!(db.reset_user(&a, 1000 + RESET_SECS - 1).unwrap().map(|u| u.id), Some(u.id));
        assert!(db.reset_user(&a, 1000 + RESET_SECS).unwrap().is_none(), "run out");
        assert!(db.reset_user(&c, 1001).unwrap().is_none(), "never sent");
        assert!(!db.use_reset(&a, u.id, "new", 1000 + RESET_SECS).unwrap());
        assert_eq!(db.find("roo@example.com").unwrap().unwrap().1, "old");
        // Used: the password, and every session and other link is gone.
        assert!(db.use_reset(&b, u.id, "new", 2000).unwrap());
        assert_eq!(db.find("roo@example.com").unwrap().unwrap().1, "new");
        assert!(db.sessions(u.id).unwrap().is_empty());
        assert!(!db.use_reset(&b, u.id, "newer", 2001).unwrap(), "once");
        assert!(db.reset_user(&a, 2001).unwrap().is_none());
        // Five a day, however spaced; a disabled account's link finds nobody.
        for i in 0..RESETS_A_DAY as u64 {
            assert!(db.new_reset(u.id, &[10 + i as u8; 32], 10_000 + i * RESET_GAP).unwrap(), "{i}");
        }
        assert!(!db.new_reset(u.id, &[40u8; 32], 10_000 + 10 * RESET_GAP).unwrap());
        db.set_disabled(u.id, true, 10_001).unwrap();
        assert!(db.reset_user(&[10u8; 32], 10_002).unwrap().is_none());
        db.tidy(10_000 + DAY + 10 * RESET_GAP).unwrap();
        assert!(db.new_reset(u.id, &[41u8; 32], 10_000 + DAY + 10 * RESET_GAP).unwrap(), "old links are forgotten");
    }

    #[test]
    fn a_tier_every_ten_levels_and_what_staff_give() {
        for (level, earned, next) in [(0, 0, Some(10)), (1, 0, Some(10)), (9, 0, Some(10)), (10, 1, Some(20)), (19, 1, Some(20)), (57, 5, Some(60)), (99, 9, Some(100)), (100, 10, None), (5000, 10, None)] {
            assert_eq!((level_tier(level), next_tier_level(level)), (earned, next), "level {level}");
        }
        assert_eq!(tier(25, 3), 5);
        assert_eq!(tier(400, 2), TIER_CAP + 2, "what staff give goes on top of the cap");
        assert_eq!(tier(1, 999), 999);
        for (data, level) in [(r#"{"level":23}"#, 23), (r#"{"level":23.0}"#, 23), ("{}", 1), ("not json", 1), (r#"{"level":-4}"#, 1), (r#"{"level":"9"}"#, 1), (r#"{"level":0}"#, 1)] {
            assert_eq!(level_of(data), level, "{data}");
        }
        let d = db("tiers");
        let a = d.create_user("Alpha", "a@example.com", "h", 0).unwrap();
        assert_eq!((a.tier_bonus, d.level(a.id).unwrap()), (0, 1));
        d.write_profile(a.id, r#"{"level":31}"#, 0, "k1", 1).unwrap();
        d.set_tier_bonus(a.id, 2, 5).unwrap();
        let a = d.user(a.id).unwrap().unwrap();
        assert_eq!((a.tier_bonus, a.updated, tier(d.level(a.id).unwrap(), a.tier_bonus)), (2, 5, 5));
        assert_eq!(d.find("alpha").unwrap().unwrap().1, "h", "the hash is still read from its own column");
        assert_eq!(d.set_tier_bonus(a.id, MAX_TIER_BONUS + 1, 6).unwrap_err().status, 400);
        let key = "d".repeat(64);
        d.link_key(a.id, &key, 1).unwrap();
        assert_eq!(d.linked(&key).unwrap().unwrap().tier_bonus, 2);
        // Staff keys: admins and super admins that are enabled.
        assert!(d.staff_keys().unwrap().is_empty());
        d.set_role(a.id, Role::Admin, 7).unwrap();
        assert_eq!(d.staff_keys().unwrap(), vec![key.clone()]);
        d.set_role(a.id, Role::Mapper, 7).unwrap();
        d.set_super_admin(a.id, true, 7).unwrap();
        assert_eq!(d.staff_keys().unwrap(), vec![key]);
        d.set_disabled(a.id, true, 8).unwrap();
        assert!(d.staff_keys().unwrap().is_empty());
    }

    #[test]
    fn profiles_go_up_a_version_a_write() {
        let d = db("profiles");
        let a = d.create_user("Alpha", "a@example.com", "h", 0).unwrap();
        assert_eq!(d.profile(a.id).unwrap(), None);
        assert_eq!(d.write_profile(a.id, r#"{"level":2}"#, 0, "k1", 10).unwrap(), Written::Done(1));
        assert_eq!(d.write_profile(a.id, r#"{"level":3}"#, 1, "k2", 11).unwrap(), Written::Done(2));
        // An old version: refused, with what is kept.
        let Written::Stale(p) = d.write_profile(a.id, r#"{"level":1}"#, 1, "k1", 12).unwrap() else { panic!("stale") };
        assert_eq!((p.data.as_str(), p.version, p.updated_by.as_str()), (r#"{"level":3}"#, 2, "k2"));
        assert!(matches!(d.write_profile(a.id, "{}", 0, "k1", 12).unwrap(), Written::Stale(_)));
        // A reset empties it and still goes up.
        assert!(d.reset_profile(a.id, 13).unwrap());
        let p = d.profile(a.id).unwrap().unwrap();
        assert_eq!((p.data.as_str(), p.version, p.updated_by.as_str()), ("{}", 3, "admin"));
        assert!(matches!(d.write_profile(a.id, "{}", 2, "k1", 14).unwrap(), Written::Stale(_)));
        let b = d.create_user("Bravo", "b@example.com", "h", 0).unwrap();
        assert!(!d.reset_profile(b.id, 1).unwrap(), "none to reset");
        // Deleting the account deletes its profile.
        d.delete(a.id).unwrap();
        assert_eq!(d.profile(a.id).unwrap(), None);
        // A key's link and unlink.
        let key = "c".repeat(64);
        d.link_key(b.id, &key, 1).unwrap();
        assert_eq!(d.linked(&key).unwrap(), Some(Linked { account: b.id.to_string(), display_name: "Bravo".into(), admin: false, tier_bonus: 0 }));
        d.set_super_admin(b.id, true, 2).unwrap();
        assert!(d.linked(&key).unwrap().unwrap().admin);
        assert!(d.user(b.id).unwrap().unwrap().super_admin);
        assert!(d.find("bravo").unwrap().unwrap().0.super_admin, "find reads the hash after the flag");

        // Roles: an admin is an admin on the servers, a mapper isn't.
        d.set_role(b.id, Role::Mapper, 3).unwrap();
        let u = d.user(b.id).unwrap().unwrap();
        assert_eq!((u.role, u.super_admin, u.publishes_maps(), u.server_admin()), (Role::Mapper, false, true, false));
        assert!(!d.linked(&key).unwrap().unwrap().admin);
        d.set_role(b.id, Role::Admin, 4).unwrap();
        assert!(d.linked(&key).unwrap().unwrap().admin);
        d.set_role(b.id, Role::SuperAdmin, 5).unwrap();
        assert!(d.user(b.id).unwrap().unwrap().super_admin);
        d.set_role(b.id, Role::Player, 6).unwrap();
        let u = d.user(b.id).unwrap().unwrap();
        assert_eq!((u.role, u.super_admin), (Role::Player, false));
        assert!(d.find("bravo").unwrap().is_some(), "the hash is still read after the role");

        // Credits: added to the progress, never below 0, the version up.
        assert_eq!(d.add_credits(b.id, 250, 7).unwrap(), 250);
        let before = d.profile(b.id).unwrap().unwrap().version;
        assert_eq!(d.add_credits(b.id, -1000, 8).unwrap(), 0);
        let p = d.profile(b.id).unwrap().unwrap();
        assert_eq!((p.version, p.updated_by.as_str()), (before + 1, "admin"));
        assert!(matches!(d.write_profile(b.id, "{}", before, "server", 9).unwrap(), Written::Stale(_)), "a server holding the old version can't write over it");
        assert!(!d.unlink_key(b.id + 100, &key).unwrap(), "not another account's");
        assert!(d.unlink_key(b.id, &key).unwrap());
        assert_eq!(d.linked(&key).unwrap(), None);
    }

    #[test]
    fn community_maps_take_votes() {
        let d = db("community");
        let a = d.create_user("Maker", "maker@example.com", "x", 1).unwrap();
        let b = d.create_user("Voter", "voter@example.com", "x", 1).unwrap();
        d.community_put("m-docks", a.id, "Docks", "Two teams", &["tdm".into()], "aa", 10, 5).unwrap();
        assert_eq!(d.community_owner("m-docks").unwrap(), Some(a.id));
        assert_eq!(d.community_count(a.id).unwrap(), 1);
        assert_eq!(d.community_total().unwrap(), 1);
        // Someone else can't take it over by submitting the same id.
        d.community_put("m-docks", b.id, "Mine now", "", &[], "bb", 10, 6).unwrap();
        let l = d.community(Some(b.id)).unwrap();
        assert_eq!((l[0].name.as_str(), l[0].by.as_str(), l[0].modes.clone()), ("Docks", "Maker", vec!["tdm".to_string()]));
        d.community_vote("m-docks", b.id, 1, 7).unwrap();
        d.community_vote("m-docks", b.id, -5, 8).unwrap();
        let l = d.community(Some(b.id)).unwrap();
        assert_eq!((l[0].up, l[0].down, l[0].mine), (0, 1, -1));
        assert_eq!(d.community(None).unwrap()[0].mine, 0);
        d.community_vote("m-docks", b.id, 0, 9).unwrap();
        assert_eq!(d.community(Some(b.id)).unwrap()[0].down, 0);
        d.community_vote("m-docks", b.id, 1, 9).unwrap();
        // Updating keeps the votes.
        d.community_put("m-docks", a.id, "Docks 2", "", &[], "cc", 11, 10).unwrap();
        let l = d.community(None).unwrap();
        assert_eq!((l[0].name.as_str(), l[0].up, l[0].submitted, l[0].updated), ("Docks 2", 1, 5, 10));
        assert!(d.community_delete("m-docks").unwrap());
        assert!(d.community(None).unwrap().is_empty());
    }
}
