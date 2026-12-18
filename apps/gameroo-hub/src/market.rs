//! The addons marketplace's store and rules (`crate::addons` is its HTTP
//! side). Everything is in the accounts database, in tables named `mk_*`:
//!
//! - **Addons**: a listing with versions (zip files). A version is public
//!   only once staff approved it. Free addons are "got" by a signed-in
//!   account; paid ones are bought through Stripe Checkout.
//! - **Requests**: someone asks for an addon and names a budget; creators
//!   apply with a price; the asker accepts one, which makes a **job**.
//! - **Money**: an addon is paid for on its creator's own Stripe account
//!   ([`Rules::direct`]), and the hub takes `fee_percent` as Stripe's
//!   application fee: the creator is the seller, and refunds are theirs. A
//!   staff member's addon, and every job, is paid to the hub's Stripe
//!   account. A job's payment is held until the client releases it, or
//!   [`RELEASE_DAYS`] after delivery, and the hub keeps `fee_percent`.
//! - **Disputes**: a client (before release) opens one. The other side has [`ANSWER_DAYS`] to offer a
//!   refund (0-100%); silence refunds everything. The opener accepts the
//!   offer or asks staff, whose decision is final.
//!
//! Nothing here talks to Stripe: a change that moves money says so in what
//! it returns ([`Done::settle`], [`Done::checkout`]), and `crate::addons`
//! does it. A row is `settling` from the decision until Stripe has done its
//! part, so a failed call is tried again and never done twice.

use std::collections::HashMap;

use rusqlite::types::ValueRef;
use rusqlite::{Params, params};
use serde_json::{Map, Value, json};

use crate::accounts::{Db, Fail, Role, User};

pub const SCHEMA: &str = "
CREATE TABLE mk_creators (user_id INTEGER PRIMARY KEY, stripe_account TEXT, ready INTEGER NOT NULL DEFAULT 0, bio TEXT NOT NULL DEFAULT '', updated INTEGER NOT NULL);
CREATE TABLE mk_addons (id INTEGER PRIMARY KEY AUTOINCREMENT, user_id INTEGER NOT NULL, title TEXT NOT NULL, summary TEXT NOT NULL, description TEXT NOT NULL, category TEXT NOT NULL,
    price INTEGER NOT NULL DEFAULT 0, state TEXT NOT NULL DEFAULT 'draft', note TEXT NOT NULL DEFAULT '', cover TEXT, shots TEXT NOT NULL DEFAULT '[]', version_id INTEGER,
    got INTEGER NOT NULL DEFAULT 0, created INTEGER NOT NULL, updated INTEGER NOT NULL);
CREATE INDEX mk_addons_user ON mk_addons(user_id);
CREATE TABLE mk_versions (id INTEGER PRIMARY KEY AUTOINCREMENT, addon_id INTEGER NOT NULL, version TEXT NOT NULL, notes TEXT NOT NULL DEFAULT '', sha256 TEXT NOT NULL, size INTEGER NOT NULL,
    name TEXT NOT NULL, state TEXT NOT NULL DEFAULT 'pending', note TEXT NOT NULL DEFAULT '', created INTEGER NOT NULL);
CREATE INDEX mk_versions_addon ON mk_versions(addon_id);
CREATE TABLE mk_purchases (id INTEGER PRIMARY KEY AUTOINCREMENT, addon_id INTEGER NOT NULL, user_id INTEGER NOT NULL, seller_id INTEGER NOT NULL, amount INTEGER NOT NULL, fee_percent INTEGER NOT NULL,
    checkout TEXT UNIQUE, payment TEXT, state TEXT NOT NULL, settle INTEGER, refunded INTEGER NOT NULL DEFAULT 0, transfer TEXT, created INTEGER NOT NULL, release_at INTEGER NOT NULL, updated INTEGER NOT NULL);
CREATE INDEX mk_purchases_addon ON mk_purchases(addon_id, user_id);
CREATE INDEX mk_purchases_user ON mk_purchases(user_id);
CREATE INDEX mk_purchases_payment ON mk_purchases(payment);
CREATE TABLE mk_reviews (addon_id INTEGER NOT NULL, user_id INTEGER NOT NULL, rating INTEGER NOT NULL, body TEXT NOT NULL, reply TEXT, created INTEGER NOT NULL, updated INTEGER NOT NULL, PRIMARY KEY (addon_id, user_id));
CREATE TABLE mk_requests (id INTEGER PRIMARY KEY AUTOINCREMENT, user_id INTEGER NOT NULL, title TEXT NOT NULL, body TEXT NOT NULL, category TEXT NOT NULL, budget INTEGER NOT NULL DEFAULT 0,
    state TEXT NOT NULL DEFAULT 'open', created INTEGER NOT NULL, updated INTEGER NOT NULL);
CREATE TABLE mk_applications (id INTEGER PRIMARY KEY AUTOINCREMENT, request_id INTEGER NOT NULL, user_id INTEGER NOT NULL, price INTEGER NOT NULL, days INTEGER NOT NULL, message TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'sent', created INTEGER NOT NULL, UNIQUE (request_id, user_id));
CREATE TABLE mk_jobs (id INTEGER PRIMARY KEY AUTOINCREMENT, request_id INTEGER NOT NULL, application_id INTEGER NOT NULL, client_id INTEGER NOT NULL, creator_id INTEGER NOT NULL, amount INTEGER NOT NULL,
    fee_percent INTEGER NOT NULL, checkout TEXT, payment TEXT, state TEXT NOT NULL, settle INTEGER, refunded INTEGER NOT NULL DEFAULT 0, transfer TEXT, note TEXT NOT NULL DEFAULT '', sha256 TEXT, name TEXT, size INTEGER,
    rating INTEGER, review TEXT, created INTEGER NOT NULL, paid_at INTEGER, delivered_at INTEGER, release_at INTEGER, updated INTEGER NOT NULL);
CREATE INDEX mk_jobs_client ON mk_jobs(client_id);
CREATE INDEX mk_jobs_creator ON mk_jobs(creator_id);
CREATE INDEX mk_jobs_payment ON mk_jobs(payment);
CREATE TABLE mk_disputes (id INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL, ref_id INTEGER NOT NULL, opener_id INTEGER NOT NULL, other_id INTEGER NOT NULL, reason TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'open', offer INTEGER, refund_percent INTEGER, outcome TEXT NOT NULL DEFAULT '', deadline INTEGER NOT NULL, created INTEGER NOT NULL, closed INTEGER);
CREATE INDEX mk_disputes_ref ON mk_disputes(kind, ref_id);
CREATE TABLE mk_messages (id INTEGER PRIMARY KEY AUTOINCREMENT, dispute_id INTEGER NOT NULL, user_id INTEGER NOT NULL, body TEXT NOT NULL, created INTEGER NOT NULL);
CREATE INDEX mk_messages_dispute ON mk_messages(dispute_id);
CREATE TABLE mk_reports (id INTEGER PRIMARY KEY AUTOINCREMENT, addon_id INTEGER NOT NULL, user_id INTEGER NOT NULL, reason TEXT NOT NULL, state TEXT NOT NULL DEFAULT 'open', created INTEGER NOT NULL);
";

/// Addon payments are no longer held: the ones still waiting are due now.
pub const SCHEMA_INSTANT: &str = "UPDATE mk_purchases SET release_at = created WHERE state = 'paid';";

/// Addons are paid for on the creator's own Stripe account. The accounts
/// made before this can't take payments, so creators set up again.
pub const SCHEMA_DIRECT: &str = "
ALTER TABLE mk_creators ADD COLUMN sells INTEGER NOT NULL DEFAULT 0;
ALTER TABLE mk_purchases ADD COLUMN account TEXT;
UPDATE mk_creators SET stripe_account = NULL, ready = 0;
";

/// Crypto: addons paid for through OxaPay, and what the hub owes and sent
/// each creator in USDT.
pub const SCHEMA_CRYPTO: &str = "
ALTER TABLE mk_creators ADD COLUMN wallet TEXT;
ALTER TABLE mk_creators ADD COLUMN wallet_network TEXT;
ALTER TABLE mk_purchases ADD COLUMN method TEXT NOT NULL DEFAULT 'card';
CREATE TABLE mk_crypto_orders (id INTEGER PRIMARY KEY AUTOINCREMENT, addon_id INTEGER NOT NULL, user_id INTEGER NOT NULL, amount INTEGER NOT NULL, track_id TEXT UNIQUE, state TEXT NOT NULL, created INTEGER NOT NULL, updated INTEGER NOT NULL);
CREATE TABLE mk_crypto_payouts (id INTEGER PRIMARY KEY AUTOINCREMENT, user_id INTEGER NOT NULL, amount INTEGER NOT NULL, fee INTEGER NOT NULL DEFAULT 0, address TEXT NOT NULL, network TEXT NOT NULL,
    track_id TEXT, state TEXT NOT NULL, note TEXT NOT NULL DEFAULT '', created INTEGER NOT NULL, updated INTEGER NOT NULL);
CREATE INDEX mk_crypto_payouts_user ON mk_crypto_payouts(user_id);
";

/// The networks a creator may be paid USDT on: OxaPay's name, and ours.
pub const NETWORKS: &[(&str, &str)] = &[
    ("Tron", "USDT on Tron (TRC-20)"),
    ("BSC", "USDT on BNB Smart Chain (BEP-20)"),
    ("Polygon", "USDT on Polygon"),
    ("Solana", "USDT on Solana"),
    ("The Open Network", "USDT on TON"),
    ("Ethereum", "USDT on Ethereum (ERC-20)"),
];

/// Whether `address` looks like an address on `network`. A typing slip
/// sends money nobody can get back, so this is strict.
pub fn wallet_ok(network: &str, address: &str) -> bool {
    let base58 = |s: &str| s.chars().all(|c| c.is_ascii_alphanumeric() && !matches!(c, '0' | 'O' | 'I' | 'l'));
    let len = address.len();
    match network {
        "Tron" => len == 34 && address.starts_with('T') && base58(address),
        "BSC" | "Polygon" | "Ethereum" => len == 42 && address.starts_with("0x") && address[2..].chars().all(|c| c.is_ascii_hexdigit()),
        "Solana" => (32..=44).contains(&len) && base58(address),
        "The Open Network" => {
            (len == 48 && address.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '+' | '/')))
                || address.strip_prefix("0:").or_else(|| address.strip_prefix("-1:")).is_some_and(|h| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit()))
        }
        _ => false,
    }
}

/// What a crypto payout came to.
/// Our name of a payout network.
pub fn network_name(network: &str) -> &str {
    NETWORKS.iter().find(|n| n.0 == network).map_or(network, |n| n.1)
}

pub enum Sent {
    /// OxaPay took it: its track id.
    Taken(String),
    /// OxaPay refused it: nothing was sent, and it is owed again.
    Refused(String),
    /// No answer: whether it was sent must be checked by staff.
    Unknown(String),
}

pub const SCHEMA_UPLOADS: &str = "
CREATE TABLE mk_scans (sha256 TEXT PRIMARY KEY, state TEXT NOT NULL, malicious INTEGER NOT NULL DEFAULT 0, suspicious INTEGER NOT NULL DEFAULT 0, harmless INTEGER NOT NULL DEFAULT 0, undetected INTEGER NOT NULL DEFAULT 0,
    sent INTEGER, checked INTEGER NOT NULL);
CREATE TABLE mk_uploads (id INTEGER PRIMARY KEY AUTOINCREMENT, user_id INTEGER NOT NULL, kind TEXT NOT NULL, ref_id INTEGER NOT NULL, name TEXT NOT NULL, size INTEGER NOT NULL, received INTEGER NOT NULL DEFAULT 0,
    meta TEXT NOT NULL DEFAULT '{}', created INTEGER NOT NULL);
";

pub const CATEGORIES: &[&str] = &["gamemode", "map", "vehicle", "weapon", "script", "ui", "tool", "other"];
const DAY: u64 = 24 * 3600;
/// How long after a delivery a job's payment is released by itself.
pub const RELEASE_DAYS: u64 = 5;
/// How long the other side has to answer a dispute before it is refunded in full.
pub const ANSWER_DAYS: u64 = 3;
/// How long an offer waits for its answer before it is taken.
pub const OFFER_DAYS: u64 = 5;
/// How long an accepted application waits for its payment.
pub const UNPAID_SECS: u64 = DAY;
/// Prices, in US cents.
pub const MIN_PRICE: i64 = 100;
pub const MAX_ADDON_PRICE: i64 = 100_000;
pub const MAX_JOB_PRICE: i64 = 500_000;
pub const MAX_ADDONS: i64 = 20;
pub const MAX_VERSIONS: i64 = 50;
pub const MAX_SHOTS: usize = 5;
pub const MAX_OPEN_REQUESTS: i64 = 10;
pub const MAX_MESSAGES: i64 = 200;
/// The most uploads one account may have under way.
pub const MAX_OPEN_UPLOADS: i64 = 3;
/// How long an upload may take before what came of it is thrown away.
pub const UPLOAD_SECS: u64 = DAY;
/// How long a scan may take before it is called failed.
pub const SCAN_SECS: u64 = 3 * 3600;

/// What the hub's config says of money.
#[derive(Clone, Copy, Debug)]
pub struct Rules {
    pub fee_percent: i64,
    /// Whether anything may cost money.
    pub paid: bool,
    /// Whether a creator's addons are paid for on their own Stripe account.
    pub direct: bool,
    /// Whether addons may be paid for in crypto.
    pub crypto: bool,
    /// Cents owed to a creator in crypto before it is sent.
    pub crypto_payout: i64,
    /// The biggest file a creator may upload, in bytes (staff: any size).
    pub max_bytes: u64,
    /// Bytes free on the disk the files are kept on, when that can be told.
    pub free: Option<u64>,
    /// Bytes of that disk always left free: unapproved files make way for it.
    pub reserve_bytes: u64,
}

impl Rules {
    /// Rules with room for anything: for tests.
    pub fn open(fee_percent: i64, paid: bool) -> Rules {
        Rules { fee_percent, paid, direct: false, crypto: false, crypto_payout: 2000, max_bytes: 1 << 40, free: None, reserve_bytes: 0 }
    }
}

/// What a virus scan found of a file (`mk_scans`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Found {
    pub malicious: i64,
    pub suspicious: i64,
    pub harmless: i64,
    pub undetected: i64,
}

fn mb(bytes: u64) -> String {
    if bytes >= 1 << 30 { format!("{:.1} GB", bytes as f64 / (1u64 << 30) as f64) } else { format!("{} MB", bytes.div_ceil(1 << 20)) }
}

/// A version's name: letters, digits, dots and dashes, at most 20.
fn check_version(version: &str) -> Result<(), Fail> {
    if version.is_empty() || version.len() > 20 || !version.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+')) {
        return Err(Fail::new(400, Some("version"), "A version like 1.0.0: letters, digits, dots and dashes, at most 20."));
    }
    Ok(())
}

/// An email owed to an account.
#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub to: i64,
    pub subject: String,
    pub text: String,
}

/// A Stripe checkout to open: for an addon (`id` its id) or a job.
#[derive(Debug, Clone, PartialEq)]
pub struct Checkout {
    pub kind: &'static str,
    pub id: i64,
    pub amount: i64,
    pub title: String,
    /// The creator's Stripe account, when the payment is made on it.
    pub account: Option<String>,
    /// Cents of it the hub takes as its fee, then.
    pub fee: i64,
    /// Paid in crypto: the order's id (`mk_crypto_orders`).
    pub order: Option<i64>,
}

/// What a change did, and what is still to do outside the store.
#[derive(Debug, Default)]
pub struct Done {
    pub reply: Value,
    pub notes: Vec<Note>,
    /// Money to settle: (`purchase` or `job`, its id, the percent refunded).
    pub settle: Option<(&'static str, i64, i64)>,
    pub checkout: Option<Checkout>,
}

/// Stripe's part of a settlement.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub kind: &'static str,
    pub id: i64,
    pub payment: String,
    /// Cents back to the payer.
    pub refund: i64,
    /// Cents to the creator, the fee taken off.
    pub pay: i64,
    /// The creator's Stripe account, if it can be paid.
    pub dest: Option<String>,
}

/// `amount` cents with `percent` of it refunded: (refund, fee, creator's part).
pub fn split(amount: i64, percent: i64, fee_percent: i64) -> (i64, i64, i64) {
    let refund = amount * percent.clamp(0, 100) / 100;
    let rest = amount - refund;
    let fee = rest * fee_percent.clamp(0, 100) / 100;
    (refund, fee, rest - fee)
}

pub fn staff(u: &User) -> bool {
    u.role >= Role::Admin
}

fn no(status: u16, why: &str) -> Fail {
    Fail::new(status, None, why)
}

fn n(v: &Value, k: &str) -> i64 {
    v[k].as_i64().unwrap_or(0)
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}

fn usd(cents: i64) -> String {
    format!("${}.{:02} USD", cents / 100, cents % 100)
}

/// A text field of the request: trimmed, printable, `min` to `max` characters.
fn text(v: &Value, k: &'static str, min: usize, max: usize) -> Result<String, Fail> {
    let t: String = v[k].as_str().unwrap_or_default().chars().filter(|c| *c == '\n' || !c.is_control()).collect();
    let t = t.trim().to_owned();
    let len = t.chars().count();
    if len < min {
        return Err(Fail::new(400, Some(k), if min == 1 { "This can't be empty.".to_owned() } else { format!("Write at least {min} characters.") }));
    }
    if len > max {
        return Err(Fail::new(400, Some(k), format!("At most {max} characters ({len} now).")));
    }
    Ok(t)
}

fn category(v: &Value) -> Result<String, Fail> {
    let c = s(v, "category");
    if CATEGORIES.contains(&c) { Ok(c.to_owned()) } else { Err(Fail::new(400, Some("category"), "Choose a category.")) }
}

fn price(v: &Value, k: &'static str, most: i64, rules: &Rules) -> Result<i64, Fail> {
    let p = v[k].as_i64().unwrap_or(0);
    if p == 0 {
        return Ok(0);
    }
    if !rules.paid {
        return Err(Fail::new(400, Some(k), "Payments aren't open yet: make it free (0)."));
    }
    if !(MIN_PRICE..=most).contains(&p) {
        return Err(Fail::new(400, Some(k), format!("Free, or from {} to {}.", usd(MIN_PRICE), usd(most))));
    }
    Ok(p)
}

fn like(q: &str) -> String {
    let q: String = q.trim().chars().take(60).collect();
    if q.is_empty() {
        return String::new();
    }
    let mut out = String::from("%");
    for c in q.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

fn obj(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let st: &rusqlite::Statement<'_> = r.as_ref();
    let mut m = Map::new();
    for i in 0..st.column_count() {
        let v = match r.get_ref(i)? {
            ValueRef::Null | ValueRef::Blob(_) => Value::Null,
            ValueRef::Integer(n) => n.into(),
            ValueRef::Real(f) => json!(f),
            ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned().into(),
        };
        m.insert(st.column_name(i)?.to_owned(), v);
    }
    Ok(Value::Object(m))
}

const ADDON_LIST: &str = "SELECT a.id, a.title, a.summary, a.category, a.price, a.cover, a.got, a.state, a.updated, a.user_id AS creator, COALESCE(u.display_name, '(deleted)') AS by,
    (SELECT COUNT(*) FROM mk_reviews r WHERE r.addon_id = a.id) AS reviews,
    (SELECT COALESCE(AVG(r.rating), 0) FROM mk_reviews r WHERE r.addon_id = a.id) AS rating
    FROM mk_addons a LEFT JOIN users u ON u.id = a.user_id";

const JOB: &str = "SELECT j.id, j.request_id, j.client_id, j.creator_id, j.amount, j.fee_percent, j.state, j.refunded, j.note, j.name, j.size, j.rating, j.review, j.created, j.paid_at, j.delivered_at, j.release_at, j.updated,
    q.title, COALESCE(c.display_name, '(deleted)') AS client, COALESCE(k.display_name, '(deleted)') AS creator,
    (SELECT d.id FROM mk_disputes d WHERE d.kind = 'job' AND d.ref_id = j.id AND d.state != 'closed') AS dispute
    FROM mk_jobs j LEFT JOIN mk_requests q ON q.id = j.request_id LEFT JOIN users c ON c.id = j.client_id LEFT JOIN users k ON k.id = j.creator_id";

const DISPUTE: &str = "SELECT d.id, d.kind, d.ref_id, d.opener_id, d.other_id, d.reason, d.state, d.offer, d.refund_percent, d.outcome, d.deadline, d.created, d.closed,
    COALESCE(o.display_name, '(deleted)') AS opener, COALESCE(p.display_name, '(deleted)') AS other,
    CASE d.kind WHEN 'job' THEN (SELECT q.title FROM mk_jobs j JOIN mk_requests q ON q.id = j.request_id WHERE j.id = d.ref_id) ELSE (SELECT a.title FROM mk_purchases b JOIN mk_addons a ON a.id = b.addon_id WHERE b.id = d.ref_id) END AS title,
    CASE d.kind WHEN 'job' THEN (SELECT j.amount FROM mk_jobs j WHERE j.id = d.ref_id) ELSE (SELECT b.amount FROM mk_purchases b WHERE b.id = d.ref_id) END AS amount
    FROM mk_disputes d LEFT JOIN users o ON o.id = d.opener_id LEFT JOIN users p ON p.id = d.other_id";

impl Db {
    pub(crate) fn mk_all<P: Params>(&self, sql: &str, p: P) -> Result<Vec<Value>, Fail> {
        let mut st = self.conn.prepare(sql).map_err(Fail::db)?;
        let rows = st.query_map(p, obj).map_err(Fail::db)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Fail::db)
    }

    pub(crate) fn mk_one<P: Params>(&self, sql: &str, p: P) -> Result<Option<Value>, Fail> {
        Ok(self.mk_all(sql, p)?.into_iter().next())
    }

    pub(crate) fn mk_run<P: Params>(&self, sql: &str, p: P) -> Result<usize, Fail> {
        self.conn.execute(sql, p).map_err(Fail::db)
    }

    fn mk_int<P: Params>(&self, sql: &str, p: P) -> Result<i64, Fail> {
        self.conn.query_row(sql, p, |r| r.get::<_, Option<i64>>(0)).map(|v| v.unwrap_or(0)).map_err(Fail::db)
    }

    fn mk_id(&self) -> i64 {
        self.conn.last_insert_rowid()
    }

    /// `f`'s changes, all or none.
    pub fn mk_tx<T>(&self, f: impl FnOnce() -> Result<T, Fail>) -> Result<T, Fail> {
        let tx = self.conn.unchecked_transaction().map_err(Fail::db)?;
        let out = f()?;
        tx.commit().map_err(Fail::db)?;
        Ok(out)
    }

    /// Whether `user` may download `addon`: a payment that stands, or a free one got.
    fn mk_owns(&self, user: i64, addon: i64) -> Result<bool, Fail> {
        Ok(self.mk_int("SELECT COUNT(*) FROM mk_purchases WHERE user_id = ?1 AND addon_id = ?2 AND state IN ('paid', 'released', 'split', 'settling')", [user, addon])? > 0)
    }

    fn require_discord(&self, seller: i64) -> Result<(), Fail> {
        if self.mk_int("SELECT COUNT(*) FROM mk_discord WHERE user_id = ?1 AND verified > 0", [seller])? == 0 {
            return Err(no(409, "The seller must verify Discord under Account > Discord first."));
        }
        Ok(())
    }

    /// The creator's row: `{stripe_account, ready, bio}`.
    pub fn mk_creator(&self, user: i64) -> Result<Value, Fail> {
        Ok(self.mk_one("SELECT stripe_account, ready, sells, bio, wallet, wallet_network FROM mk_creators WHERE user_id = ?1", [user])?
            .unwrap_or_else(|| json!({ "stripe_account": null, "ready": 0, "sells": 0, "bio": "", "wallet": null, "wallet_network": null })))
    }

    fn mk_creator_row(&self, user: i64, at: u64) -> Result<(), Fail> {
        self.mk_run("INSERT OR IGNORE INTO mk_creators (user_id, updated) VALUES (?1, ?2)", params![user, at as i64]).map(drop)
    }

    pub fn mk_set_account(&self, user: i64, account: &str, at: u64) -> Result<(), Fail> {
        self.mk_creator_row(user, at)?;
        self.mk_run("UPDATE mk_creators SET stripe_account = ?2, ready = 0, sells = 0, updated = ?3 WHERE user_id = ?1", params![user, account, at as i64]).map(drop)
    }

    pub fn mk_set_ready(&self, user: i64, ready: bool, at: u64) -> Result<(), Fail> {
        self.mk_run("UPDATE mk_creators SET ready = ?2, updated = ?3 WHERE user_id = ?1", params![user, ready as i64, at as i64]).map(drop)
    }

    pub fn mk_set_sells(&self, user: i64, sells: bool, at: u64) -> Result<(), Fail> {
        self.mk_run("UPDATE mk_creators SET sells = ?2, updated = ?3 WHERE user_id = ?1", params![user, sells as i64, at as i64]).map(drop)
    }

    /// Stripe's word on one of the creators' accounts: whether it can be
    /// paid (`ready`) and can take payments (`sells`).
    pub fn mk_account_status(&self, account: &str, ready: bool, sells: bool, at: u64) -> Result<bool, Fail> {
        Ok(self.mk_run("UPDATE mk_creators SET ready = ?2, sells = ?3, updated = ?4 WHERE stripe_account = ?1 AND (ready != ?2 OR sells != ?3)", params![account, ready as i64, sells as i64, at as i64])? > 0)
    }

    /// Whether `user` may charge for addons.
    fn mk_can_sell(&self, user: i64, rules: &Rules) -> Result<bool, Fail> {
        let c = self.mk_creator(user)?;
        Ok(n(&c, if rules.direct { "sells" } else { "ready" }) > 0 || (rules.crypto && !s(&c, "wallet").is_empty()))
    }

    /// Cents the hub owes `user` for addons paid in crypto, less what was
    /// sent (or may have been).
    pub fn mk_crypto_owed(&self, user: i64) -> Result<i64, Fail> {
        Ok(self.mk_int("SELECT SUM(amount * (100 - fee_percent) / 100) FROM mk_purchases WHERE seller_id = ?1 AND method = 'crypto' AND state = 'released'", [user])?
            - self.mk_int("SELECT SUM(amount) FROM mk_crypto_payouts WHERE user_id = ?1 AND state NOT IN ('failed', 'refused')", [user])?)
    }

    /// Creators owed at least `least` cents, with an address to send it to
    /// and nothing in flight: (user, cents, address, network). One whose
    /// payout to this address was refused in the last day waits.
    pub fn mk_crypto_due(&self, least: i64, at: u64) -> Result<Vec<(i64, i64, String, String)>, Fail> {
        let mut due = Vec::new();
        let rows = self.mk_all(
            "SELECT c.user_id, c.wallet, c.wallet_network FROM mk_creators c WHERE c.wallet IS NOT NULL AND c.wallet != ''
             AND NOT EXISTS (SELECT 1 FROM mk_crypto_payouts p WHERE p.user_id = c.user_id AND (p.state IN ('sending', 'unknown') OR (p.state = 'refused' AND p.address = c.wallet AND p.updated > ?1)))",
            [at as i64 - 86_400],
        )?;
        for c in rows {
            let owed = self.mk_crypto_owed(n(&c, "user_id"))?;
            if owed >= least {
                due.push((n(&c, "user_id"), owed, s(&c, "wallet").to_owned(), s(&c, "wallet_network").to_owned()));
            }
        }
        Ok(due)
    }

    /// A payout is about to be asked for: its row, `sending` until OxaPay
    /// answers. None when one is already in flight for `user`, or `amount`
    /// is more than they are owed.
    pub fn mk_payout_begin(&self, user: i64, amount: i64, fee: i64, address: &str, network: &str, at: u64) -> Result<Option<i64>, Fail> {
        self.mk_tx(|| {
            if self.mk_int("SELECT COUNT(*) FROM mk_crypto_payouts WHERE user_id = ?1 AND state IN ('sending', 'unknown')", [user])? > 0 || self.mk_crypto_owed(user)? < amount {
                return Ok(None);
            }
            self.mk_run(
                "INSERT INTO mk_crypto_payouts (user_id, amount, fee, address, network, state, created, updated) VALUES (?1, ?2, ?3, ?4, ?5, 'sending', ?6, ?6)",
                params![user, amount, fee, address, network, at as i64],
            )?;
            Ok(Some(self.conn.last_insert_rowid()))
        })
    }

    /// What OxaPay said of payout `id`.
    pub fn mk_payout_end(&self, id: i64, sent: &Sent, at: u64) -> Result<Vec<Note>, Fail> {
        let Some(p) = self.mk_one("SELECT user_id, amount, fee, network FROM mk_crypto_payouts WHERE id = ?1 AND state = 'sending'", [id])? else { return Ok(Vec::new()) };
        let (state, track, note) = match sent {
            Sent::Taken(t) => ("sent", Some(t.as_str()), ""),
            Sent::Refused(why) => ("refused", None, why.as_str()),
            Sent::Unknown(why) => ("unknown", None, why.as_str()),
        };
        self.mk_run("UPDATE mk_crypto_payouts SET state = ?2, track_id = ?3, note = ?4, updated = ?5 WHERE id = ?1", params![id, state, track, note, at as i64])?;
        Ok(match sent {
            Sent::Taken(_) => vec![Note {
                to: n(&p, "user_id"),
                subject: "Crypto payout sent".into(),
                text: format!("{} in USDT is on its way to your address ({}), with the {} network fee taken off.", usd(n(&p, "amount") - n(&p, "fee")), network_name(s(&p, "network")), usd(n(&p, "fee"))),
            }],
            _ => Vec::new(),
        })
    }

    /// OxaPay's later word on a payout it took. Whether it changed anything.
    pub fn mk_payout_status(&self, track: &str, status: &str, at: u64) -> Result<bool, Fail> {
        let state = match status {
            "confirmed" => "confirmed",
            "failed" | "canceled" | "cancelled" | "rejected" => "failed",
            _ => return Ok(false),
        };
        Ok(self.mk_run("UPDATE mk_crypto_payouts SET state = ?2, updated = ?3 WHERE track_id = ?1 AND state = 'sent'", params![track, state, at as i64])? > 0)
    }

    /// An addon is about to be paid for in crypto: its order.
    pub fn mk_crypto_tracked(&self, order: i64, track: &str, at: u64) -> Result<(), Fail> {
        self.mk_run("UPDATE mk_crypto_orders SET track_id = ?2, updated = ?3 WHERE id = ?1 AND track_id IS NULL", params![order, track, at as i64]).map(drop)
    }

    /// OxaPay says crypto order `order` (`track`) was paid, `cents` of US
    /// dollars when it says so: the addon is the buyer's. Once per order.
    pub fn mk_crypto_paid(&self, order: i64, track: &str, cents: Option<i64>, rules: &Rules, at: u64) -> Result<Vec<Note>, Fail> {
        let now = at as i64;
        let Some(o) = self.mk_one("SELECT addon_id, user_id, amount FROM mk_crypto_orders WHERE id = ?1 AND track_id = ?2 AND state = 'new'", params![order, track])? else { return Ok(Vec::new()) };
        let amount = n(&o, "amount");
        if cents.is_some_and(|c| c < amount) {
            eprintln!("market: crypto order {order} ({track}) was paid {cents:?} cents, not {amount}: refund it in OxaPay");
            return Ok(Vec::new());
        }
        self.mk_run("UPDATE mk_crypto_orders SET state = 'paid', updated = ?2 WHERE id = ?1", params![order, now])?;
        let (id, user) = (n(&o, "addon_id"), n(&o, "user_id"));
        let a = self.mk_addon(id)?;
        let seller = n(&a, "user_id");
        let fee = self.mk_fee(seller, rules)?;
        let payment = format!("oxapay-{track}");
        self.mk_run(
            "INSERT OR IGNORE INTO mk_purchases (addon_id, user_id, seller_id, amount, fee_percent, checkout, payment, state, created, release_at, updated, method) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, 'released', ?7, ?7, ?7, 'crypto')",
            params![id, user, seller, amount, fee, payment, now],
        )?;
        self.mk_run("UPDATE mk_addons SET got = got + 1 WHERE id = ?1", [id])?;
        let title = s(&a, "title").to_owned();
        let part = if fee >= 100 {
            "It is a staff listing, so the payment stays with the hub.".to_owned()
        } else {
            let wallet = !s(&self.mk_creator(seller)?, "wallet").is_empty();
            format!("Your part, {}, is sent in USDT to your crypto address once {} is owed to you.{}", usd(split(amount, 0, fee).2), usd(rules.crypto_payout), if wallet { "" } else { " Add an address under Account, Payouts." })
        };
        Ok(vec![
            Note { to: user, subject: format!("Your receipt: \"{title}\""), text: format!("You bought \"{title}\" for {} in crypto. Download it from its page or from Account, Purchases.\n\nReference: {track}", usd(amount)) },
            Note { to: seller, subject: format!("Sold: \"{title}\""), text: format!("Someone bought \"{title}\" for {}, paid in crypto. {part}", usd(amount)) },
        ])
    }

    /// OxaPay refunded a crypto payment: the buyer no longer has the addon.
    pub fn mk_crypto_refunded(&self, track: &str, at: u64) -> Result<bool, Fail> {
        Ok(self.mk_run("UPDATE mk_purchases SET state = 'refunded', refunded = amount, updated = ?2 WHERE payment = ?1 AND method = 'crypto' AND state = 'released'", params![format!("oxapay-{track}"), at as i64])? > 0)
    }

    /// What the hub keeps of a payment to `seller`. A staff member's addons
    /// and jobs are the hub's own: all of it stays in the hub's Stripe
    /// account, with no fee to take and nothing to pay out.
    fn mk_fee(&self, seller: i64, rules: &Rules) -> Result<i64, Fail> {
        Ok(if self.user(seller)?.is_some_and(|u| staff(&u)) { 100 } else { rules.fee_percent })
    }

    fn mk_ready(&self, user: i64) -> Result<bool, Fail> {
        Ok(self.mk_int("SELECT COALESCE(MAX(ready), 0) FROM mk_creators WHERE user_id = ?1", [user])? > 0)
    }

    fn mk_addon(&self, id: i64) -> Result<Value, Fail> {
        self.mk_one("SELECT id, user_id, title, price, state, version_id, shots, cover FROM mk_addons WHERE id = ?1", [id])?.ok_or_else(|| no(404, "No such addon."))
    }

    fn mk_own_addon(&self, me: &User, id: i64) -> Result<Value, Fail> {
        let a = self.mk_addon(id)?;
        if n(&a, "user_id") != me.id {
            return Err(no(403, "That addon isn't yours."));
        }
        if s(&a, "state") == "removed" {
            return Err(no(403, "Staff removed this addon."));
        }
        Ok(a)
    }

    fn mk_job(&self, id: i64) -> Result<Value, Fail> {
        self.mk_one(&format!("{JOB} WHERE j.id = ?1"), [id])?.ok_or_else(|| no(404, "No such job."))
    }

    fn mk_dispute(&self, id: i64) -> Result<Value, Fail> {
        self.mk_one(&format!("{DISPUTE} WHERE d.id = ?1"), [id])?.ok_or_else(|| no(404, "No such dispute."))
    }

    /// Closes dispute `d` with `percent` refunded: what to settle.
    fn mk_close(&self, d: &Value, percent: i64, outcome: &str, at: u64) -> Result<(&'static str, i64, i64), Fail> {
        let changed = self.mk_run("UPDATE mk_disputes SET state = 'closed', refund_percent = ?2, outcome = ?3, closed = ?4 WHERE id = ?1 AND state != 'closed'", params![n(d, "id"), percent, outcome, at as i64])?;
        if changed == 0 {
            return Err(no(409, "This dispute is closed already."));
        }
        Ok((if s(d, "kind") == "job" { "job" } else { "purchase" }, n(d, "ref_id"), percent))
    }

    fn mk_dispute_notes(&self, d: &Value, subject: &str, body: &str) -> Vec<Note> {
        let text = format!("{body}\n\nDispute #{} about \"{}\".", n(d, "id"), s(d, "title"));
        [n(d, "opener_id"), n(d, "other_id")].into_iter().map(|to| Note { to, subject: subject.to_owned(), text: text.clone() }).collect()
    }

    // ---- reading ----

    /// What `GET /v1/market/{what}` answers.
    pub fn mk_read(&self, me: Option<&User>, what: &str, q: &HashMap<String, String>) -> Result<Value, Fail> {
        let get = |k: &str| q.get(k).map(String::as_str).unwrap_or_default();
        let id = get("id").parse::<i64>().unwrap_or(0);
        let uid = me.map_or(0, |u| u.id);
        let is_staff = me.is_some_and(staff);
        match what {
            "addons" => {
                let order = match get("sort") {
                    "top" => "rating DESC, reviews DESC, a.id DESC",
                    "popular" => "a.got DESC, a.id DESC",
                    _ => "a.id DESC",
                };
                let cost = match get("price") {
                    "free" => 1,
                    "paid" => 2,
                    _ => 0,
                };
                let sql = format!(
                    "{ADDON_LIST} WHERE a.state = 'live' AND (?1 = '' OR a.title LIKE ?1 ESCAPE '\\' OR a.summary LIKE ?1 ESCAPE '\\') AND (?2 = '' OR a.category = ?2)
                     AND (?3 = 0 OR (?3 = 1 AND a.price = 0) OR (?3 = 2 AND a.price > 0)) ORDER BY {order} LIMIT 200"
                );
                Ok(json!({ "addons": self.mk_all(&sql, params![like(get("q")), get("category"), cost])? }))
            }
            "addon" => {
                let mut a = self
                    .mk_one(&format!("SELECT a.description, a.note, a.shots, a.version_id, a.created, l.* FROM ({ADDON_LIST}) l JOIN mk_addons a ON a.id = l.id WHERE l.id = ?1"), [id])?
                    .ok_or_else(|| no(404, "No such addon."))?;
                let owner = uid != 0 && uid == n(&a, "creator");
                // Someone who has it still sees a page that was hidden or removed.
                let bought = uid != 0 && self.mk_int("SELECT COUNT(*) FROM mk_purchases WHERE user_id = ?1 AND addon_id = ?2 AND state IN ('paid', 'released', 'split', 'settling')", [uid, id])? > 0;
                if s(&a, "state") != "live" && !owner && !is_staff && !(bought && matches!(s(&a, "state"), "hidden" | "removed")) {
                    return Err(no(404, "No such addon."));
                }
                a["shots"] = serde_json::from_str(s(&a, "shots")).unwrap_or_else(|_| json!([]));
                let versions = self.mk_all(
                    "SELECT id, version, notes, size, name, state, note, created FROM mk_versions WHERE addon_id = ?1 AND state != 'removed' AND (?2 = 1 OR state = 'live') ORDER BY id DESC",
                    params![id, (owner || is_staff) as i64],
                )?;
                let reviews = self.mk_all(
                    "SELECT r.user_id AS user, COALESCE(u.display_name, '(deleted)') AS by, r.rating, r.body, r.reply, r.created, r.updated FROM mk_reviews r LEFT JOIN users u ON u.id = r.user_id WHERE r.addon_id = ?1 ORDER BY r.updated DESC LIMIT 200",
                    [id],
                )?;
                // How the creator can be paid: the site offers what fits.
                let c = self.mk_creator(n(&a, "creator"))?;
                let seller_staff = self.user(n(&a, "creator"))?.is_some_and(|u| staff(&u));
                a["pay"] = json!({ "staff": seller_staff, "ready": n(&c, "ready") > 0, "sells": n(&c, "sells") > 0 });
                let mut mine = json!({ "owner": owner, "staff": is_staff, "owned": false });
                if uid != 0 {
                    mine["owned"] = self.mk_owns(uid, id)?.into();
                    if let Some(p) = self.mk_one("SELECT id, state, amount, refunded, created, release_at FROM mk_purchases WHERE user_id = ?1 AND addon_id = ?2 ORDER BY id DESC LIMIT 1", [uid, id])? {
                        mine["dispute"] = self.mk_int("SELECT COALESCE(MAX(id), 0) FROM mk_disputes WHERE kind = 'purchase' AND ref_id = ?1", [n(&p, "id")])?.into();
                        mine["purchase"] = p;
                    }
                }
                Ok(json!({ "addon": a, "versions": versions, "reviews": reviews, "mine": mine }))
            }
            "creator" => {
                let name = self.user(id)?.map(|u| u.display_name).ok_or_else(|| no(404, "No such creator."))?;
                let addons = self.mk_all(&format!("{ADDON_LIST} WHERE a.state = 'live' AND a.user_id = ?1 ORDER BY a.id DESC"), [id])?;
                let jobs = self.mk_all(
                    "SELECT j.rating, j.review, j.updated, q.title, COALESCE(c.display_name, '(deleted)') AS by FROM mk_jobs j LEFT JOIN mk_requests q ON q.id = j.request_id LEFT JOIN users c ON c.id = j.client_id
                     WHERE j.creator_id = ?1 AND j.rating IS NOT NULL ORDER BY j.updated DESC LIMIT 100",
                    [id],
                )?;
                let done = self.mk_int("SELECT COUNT(*) FROM mk_jobs WHERE creator_id = ?1 AND state IN ('released', 'split')", [id])?;
                Ok(json!({ "id": id, "name": name, "bio": s(&self.mk_creator(id)?, "bio"), "addons": addons, "job_reviews": jobs, "jobs_done": done }))
            }
            "requests" => {
                let all = get("state") == "all";
                let rows = self.mk_all(
                    "SELECT q.id, q.title, q.category, q.budget, q.state, q.created, q.user_id AS asker, COALESCE(u.display_name, '(deleted)') AS by, substr(q.body, 1, 240) AS body,
                     (SELECT COUNT(*) FROM mk_applications p WHERE p.request_id = q.id AND p.state != 'withdrawn') AS applications
                     FROM mk_requests q LEFT JOIN users u ON u.id = q.user_id WHERE (?1 = 1 OR q.state = 'open') AND (?2 = '' OR q.category = ?2) ORDER BY q.id DESC LIMIT 200",
                    params![all as i64, get("category")],
                )?;
                Ok(json!({ "requests": rows }))
            }
            "request" => {
                let r = self
                    .mk_one(
                        "SELECT q.id, q.title, q.body, q.category, q.budget, q.state, q.created, q.user_id AS asker, COALESCE(u.display_name, '(deleted)') AS by FROM mk_requests q LEFT JOIN users u ON u.id = q.user_id WHERE q.id = ?1",
                        [id],
                    )?
                    .ok_or_else(|| no(404, "No such request."))?;
                let sees_all = (uid != 0 && uid == n(&r, "asker")) || is_staff;
                let applications = self.mk_all(
                    "SELECT p.id, p.user_id AS creator, COALESCE(u.display_name, '(deleted)') AS by, p.price, p.days, p.message, p.state, p.created,
                     (SELECT COUNT(*) FROM mk_jobs j WHERE j.creator_id = p.user_id AND j.state IN ('released', 'split')) AS jobs_done
                     FROM mk_applications p LEFT JOIN users u ON u.id = p.user_id WHERE p.request_id = ?1 AND (?2 = 1 OR p.user_id = ?3) AND p.state != 'withdrawn' ORDER BY p.id",
                    params![id, sees_all as i64, uid],
                )?;
                let count = self.mk_int("SELECT COUNT(*) FROM mk_applications WHERE request_id = ?1 AND state != 'withdrawn'", [id])?;
                let job = self.mk_int("SELECT COALESCE(MAX(id), 0) FROM mk_jobs WHERE request_id = ?1 AND state != 'cancelled' AND (?2 = 1 OR client_id = ?3 OR creator_id = ?3)", params![id, is_staff as i64, uid])?;
                Ok(json!({ "request": r, "applications": applications, "count": count, "job": job, "mine": { "asker": uid != 0 && uid == n(&r, "asker"), "staff": is_staff } }))
            }
            "me" => {
                let me = me.ok_or_else(|| no(401, "sign in first"))?;
                let c = self.mk_creator(uid)?;
                let pending = self.mk_int("SELECT SUM((amount - refunded) * (100 - fee_percent) / 100) FROM mk_purchases WHERE seller_id = ?1 AND state IN ('paid', 'settling')", [uid])?
                    + self.mk_int("SELECT SUM((amount - refunded) * (100 - fee_percent) / 100) FROM mk_jobs WHERE creator_id = ?1 AND state IN ('working', 'delivered', 'settling')", [uid])?;
                let paid_out = self.mk_int("SELECT SUM((amount - refunded) * (100 - fee_percent) / 100) FROM mk_purchases WHERE seller_id = ?1 AND state IN ('released', 'split') AND method = 'card'", [uid])?
                    + self.mk_int("SELECT SUM((amount - refunded) * (100 - fee_percent) / 100) FROM mk_jobs WHERE creator_id = ?1 AND state IN ('released', 'split')", [uid])?;
                Ok(json!({
                    "id": uid,
                    "name": me.display_name,
                    "staff": is_staff,
                    "discord": self.mk_one("SELECT discord_id, code, expires, verified FROM mk_discord WHERE user_id = ?1", [uid])?,
                    "creator": { "account": !c["stripe_account"].is_null(), "ready": n(&c, "ready") > 0, "sells": n(&c, "sells") > 0, "bio": s(&c, "bio"), "wallet": c["wallet"], "wallet_network": c["wallet_network"],
                        "crypto_owed": self.mk_crypto_owed(uid)?, "crypto_sent": self.mk_int("SELECT SUM(amount) FROM mk_crypto_payouts WHERE user_id = ?1 AND state IN ('sent', 'confirmed')", [uid])?, "pending": pending, "paid_out": paid_out },
                    "addons": self.mk_all(&format!("SELECT l.*, (SELECT COUNT(*) FROM mk_versions v WHERE v.addon_id = l.id AND v.state = 'pending') AS pending FROM ({ADDON_LIST}) l WHERE l.creator = ?1 ORDER BY l.id DESC"), [uid])?,
                    "purchases": self.mk_all(
                        "SELECT b.id, b.addon_id, b.amount, b.refunded, b.state, b.created, b.release_at, a.title FROM mk_purchases b LEFT JOIN mk_addons a ON a.id = b.addon_id WHERE b.user_id = ?1 ORDER BY b.id DESC LIMIT 500",
                        [uid],
                    )?,
                    "sales": self.mk_all(
                        "SELECT b.id, b.addon_id, b.amount, b.refunded, b.fee_percent, b.state, b.method, b.created, b.release_at, a.title FROM mk_purchases b LEFT JOIN mk_addons a ON a.id = b.addon_id WHERE b.seller_id = ?1 AND b.amount > 0 ORDER BY b.id DESC LIMIT 500",
                        [uid],
                    )?,
                    "crypto_payouts": self.mk_all("SELECT id, amount, fee, network, state, created FROM mk_crypto_payouts WHERE user_id = ?1 ORDER BY id DESC LIMIT 100", [uid])?,
                    "requests": self.mk_all("SELECT id, title, budget, state, created FROM mk_requests WHERE user_id = ?1 ORDER BY id DESC LIMIT 200", [uid])?,
                    "applications": self.mk_all(
                        "SELECT p.id, p.request_id, p.price, p.days, p.state, p.created, q.title FROM mk_applications p LEFT JOIN mk_requests q ON q.id = p.request_id WHERE p.user_id = ?1 ORDER BY p.id DESC LIMIT 200",
                        [uid],
                    )?,
                    "jobs": self.mk_all(&format!("{JOB} WHERE j.client_id = ?1 OR j.creator_id = ?1 ORDER BY j.id DESC LIMIT 200"), [uid])?,
                    "disputes": self.mk_all(&format!("{DISPUTE} WHERE d.opener_id = ?1 OR d.other_id = ?1 ORDER BY d.id DESC LIMIT 200"), [uid])?,
                }))
            }
            "job" => {
                let j = self.mk_job(id)?;
                if uid == 0 || (uid != n(&j, "client_id") && uid != n(&j, "creator_id") && !is_staff) {
                    return Err(no(404, "No such job."));
                }
                let last = self.mk_int("SELECT COALESCE(MAX(id), 0) FROM mk_disputes WHERE kind = 'job' AND ref_id = ?1", [id])?;
                Ok(json!({ "job": j, "last_dispute": last, "mine": { "client": uid == n(&j, "client_id"), "creator": uid == n(&j, "creator_id"), "staff": is_staff } }))
            }
            "dispute" => {
                let d = self.mk_dispute(id)?;
                if uid == 0 || (uid != n(&d, "opener_id") && uid != n(&d, "other_id") && !is_staff) {
                    return Err(no(404, "No such dispute."));
                }
                let messages = self.mk_all(
                    "SELECT m.id, m.user_id AS user, COALESCE(u.display_name, '(deleted)') AS by, m.body, m.created FROM mk_messages m LEFT JOIN users u ON u.id = m.user_id WHERE m.dispute_id = ?1 ORDER BY m.id",
                    [id],
                )?;
                Ok(json!({ "dispute": d, "messages": messages, "mine": { "opener": uid == n(&d, "opener_id"), "other": uid == n(&d, "other_id"), "staff": is_staff } }))
            }
            "staff" => {
                if !is_staff {
                    return Err(no(403, "Staff only."));
                }
                Ok(json!({
                    "versions": self.mk_all(
                        "SELECT v.id, v.addon_id, v.version, v.notes, v.size, v.name, v.created, v.sha256, a.title, a.price, COALESCE(u.display_name, '(deleted)') AS by,
                         EXISTS(SELECT 1 FROM mk_discord d WHERE d.user_id = a.user_id AND d.verified > 0) AS verified, s.state AS scan, s.malicious, s.suspicious, s.harmless, s.undetected, s.checked
                         FROM mk_versions v JOIN mk_addons a ON a.id = v.addon_id LEFT JOIN users u ON u.id = a.user_id LEFT JOIN mk_scans s ON s.sha256 = v.sha256
                         WHERE v.state = 'pending' AND a.state != 'removed' ORDER BY v.id",
                        [],
                    )?,
                    "usage": { "pending": self.mk_int("SELECT SUM(size) FROM mk_versions WHERE state = 'pending'", [])?, "kept": self.mk_int("SELECT SUM(size) FROM mk_versions WHERE state = 'live'", [])? + self.mk_int("SELECT SUM(size) FROM mk_jobs WHERE sha256 IS NOT NULL", [])? },
                    "reports": self.mk_all(
                        "SELECT r.id, r.addon_id, r.reason, r.created, a.title, COALESCE(u.display_name, '(deleted)') AS by FROM mk_reports r LEFT JOIN mk_addons a ON a.id = r.addon_id LEFT JOIN users u ON u.id = r.user_id WHERE r.state = 'open' ORDER BY r.id",
                        [],
                    )?,
                    "disputes": self.mk_all(&format!("{DISPUTE} WHERE d.state != 'closed' ORDER BY (d.state = 'review') DESC, d.id"), [])?,
                    "payouts": self.mk_all(
                        "SELECT p.id, p.user_id, p.amount, p.address, p.network, p.state, p.note, p.updated, COALESCE(u.display_name, '(deleted)') AS by FROM mk_crypto_payouts p LEFT JOIN users u ON u.id = p.user_id
                         WHERE p.state IN ('sending', 'unknown') OR (p.state IN ('failed', 'refused') AND p.updated > ?1) ORDER BY p.id",
                        [crate::accounts::now() as i64 - 7 * 86_400],
                    )?,
                    "stuck": self.mk_all(
                        "SELECT 'purchase' AS kind, id, amount, state, updated FROM mk_purchases WHERE state IN ('settling', 'chargeback') UNION ALL SELECT 'job', id, amount, state, updated FROM mk_jobs WHERE state IN ('settling', 'chargeback') ORDER BY updated",
                        [],
                    )?,
                }))
            }
            _ => Err(no(404, "no such list")),
        }
    }

    // ---- changing ----

    /// What `POST /v1/market/{action}` does, as `me`. Run it inside [`Db::mk_tx`].
    pub fn mk_act(&self, me: &User, rules: &Rules, action: &str, v: &Value, at: u64) -> Result<Done, Fail> {
        let now = at as i64;
        let id = n(v, "id");
        let ok = |reply: Value| Ok(Done { reply, ..Done::default() });
        match action {
            "addon.save" => {
                let (title, summary, description) = (text(v, "title", 3, 80)?, text(v, "summary", 10, 160)?, text(v, "description", 0, 8000)?);
                let (cat, cost) = (category(v)?, price(v, "price", MAX_ADDON_PRICE, rules)?);
                if cost > 0 && !staff(me) && !self.mk_can_sell(me.id, rules)? {
                    return Err(Fail::new(400, Some("price"), "Set up payouts first (Account, Payouts), then you can charge for addons."));
                }
                if id == 0 {
                    if self.mk_int("SELECT COUNT(*) FROM mk_addons WHERE user_id = ?1 AND state != 'removed'", [me.id])? >= MAX_ADDONS && !staff(me) {
                        return Err(no(409, "You have 20 addons listed: that is the most for now."));
                    }
                    self.mk_run(
                        "INSERT INTO mk_addons (user_id, title, summary, description, category, price, created, updated) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
                        params![me.id, title, summary, description, cat, cost, now],
                    )?;
                    return ok(json!({ "ok": true, "id": self.mk_id() }));
                }
                self.mk_own_addon(me, id)?;
                self.mk_run("UPDATE mk_addons SET title = ?2, summary = ?3, description = ?4, category = ?5, price = ?6, updated = ?7 WHERE id = ?1", params![id, title, summary, description, cat, cost, now])?;
                ok(json!({ "ok": true, "id": id }))
            }
            "addon.state" => {
                let a = self.mk_own_addon(me, id)?;
                if a["version_id"].is_null() {
                    return Err(no(409, "This addon has no approved version yet."));
                }
                let state = if v["hidden"].as_bool() == Some(true) { "hidden" } else { self.require_discord(me.id)?; "live" };
                self.mk_run("UPDATE mk_addons SET state = ?2, updated = ?3 WHERE id = ?1", params![id, state, now])?;
                ok(json!({ "ok": true, "state": state }))
            }
            "addon.version.remove" => {
                let addon = self.mk_own_addon(me, id)?;
                let version = n(v, "version_id");
                if addon["version_id"].is_null() || version == n(&addon, "version_id") {
                    return Err(no(409, "Keep the current version until a newer one is approved."));
                }
                // Keep a record for staff. The normal file sweep preserves shared ZIPs.
                if self.mk_run(
                    "UPDATE mk_versions SET state = 'removed' WHERE id = ?1 AND addon_id = ?2 AND state = 'live'",
                    params![version, id],
                )? != 1 {
                    return Err(no(409, "Only an older approved version of this addon can be removed."));
                }
                ok(json!({ "ok": true }))
            }
            "addon.shot.remove" => {
                let a = self.mk_own_addon(me, id)?;
                let mut shots: Vec<String> = serde_json::from_str(s(&a, "shots")).unwrap_or_default();
                shots.retain(|x| x != s(v, "sha"));
                self.mk_run("UPDATE mk_addons SET shots = ?2, updated = ?3 WHERE id = ?1", params![id, json!(shots).to_string(), now])?;
                ok(json!({ "ok": true }))
            }
            "addon.get" => {
                let a = self.mk_addon(id)?;
                if s(&a, "state") != "live" {
                    return Err(no(404, "No such addon."));
                }
                if n(&a, "user_id") == me.id || self.mk_owns(me.id, id)? {
                    return ok(json!({ "ok": true, "owned": true }));
                }
                let cost = n(&a, "price");
                if cost > 0 {
                    if !rules.paid {
                        return Err(no(409, "Payments aren't open yet."));
                    }
                    let seller = n(&a, "user_id");
                    let percent = self.mk_fee(seller, rules)?;
                    let (mut account, mut fee) = (None, 0);
                    if rules.direct && percent < 100 {
                        let c = self.mk_creator(seller)?;
                        if n(&c, "sells") == 0 || s(&c, "stripe_account").is_empty() {
                            return Err(no(409, "This creator can't take payments right now."));
                        }
                        account = Some(s(&c, "stripe_account").to_owned());
                        fee = split(cost, 0, percent).1;
                    }
                    return Ok(Done { checkout: Some(Checkout { kind: "addon", id, amount: cost, title: s(&a, "title").to_owned(), account, fee, order: None }), ..Done::default() });
                }
                self.mk_run(
                    "INSERT INTO mk_purchases (addon_id, user_id, seller_id, amount, fee_percent, state, created, release_at, updated) VALUES (?1, ?2, ?3, 0, 0, 'released', ?4, ?4, ?4)",
                    params![id, me.id, n(&a, "user_id"), now],
                )?;
                self.mk_run("UPDATE mk_addons SET got = got + 1 WHERE id = ?1", [id])?;
                ok(json!({ "ok": true, "owned": true }))
            }
            "addon.review" => {
                let a = self.mk_addon(id)?;
                if n(&a, "user_id") == me.id {
                    return Err(no(403, "You can't review your own addon."));
                }
                if !self.mk_owns(me.id, id)? {
                    return Err(no(403, "Only people who have this addon can review it."));
                }
                let rating = n(v, "rating");
                if !(1..=5).contains(&rating) {
                    return Err(Fail::new(400, Some("rating"), "Choose 1 to 5 stars."));
                }
                let body = text(v, "body", 0, 2000)?;
                self.mk_run(
                    "INSERT INTO mk_reviews (addon_id, user_id, rating, body, created, updated) VALUES (?1, ?2, ?3, ?4, ?5, ?5) ON CONFLICT (addon_id, user_id) DO UPDATE SET rating = ?3, body = ?4, updated = ?5",
                    params![id, me.id, rating, body, now],
                )?;
                ok(json!({ "ok": true }))
            }
            "addon.reply" => {
                self.mk_own_addon(me, id)?;
                let body = text(v, "body", 1, 1000)?;
                if self.mk_run("UPDATE mk_reviews SET reply = ?3 WHERE addon_id = ?1 AND user_id = ?2", params![id, n(v, "user"), body])? == 0 {
                    return Err(no(404, "No such review."));
                }
                ok(json!({ "ok": true }))
            }
            "addon.report" => {
                self.mk_addon(id)?;
                let reason = text(v, "reason", 10, 1000)?;
                if self.mk_int("SELECT COUNT(*) FROM mk_reports WHERE addon_id = ?1 AND user_id = ?2 AND state = 'open'", [id, me.id])? > 0 {
                    return Err(no(409, "You reported this addon already: staff will look at it."));
                }
                self.mk_run("INSERT INTO mk_reports (addon_id, user_id, reason, created) VALUES (?1, ?2, ?3, ?4)", params![id, me.id, reason, now])?;
                ok(json!({ "ok": true }))
            }
            "addon.refund" => {
                let reason = text(v, "reason", 10, 2000)?;
                let p = self
                    .mk_one("SELECT b.id, b.seller_id, b.amount, a.title FROM mk_purchases b JOIN mk_addons a ON a.id = b.addon_id WHERE b.addon_id = ?1 AND b.user_id = ?2 AND b.state = 'paid' AND b.amount > 0 ORDER BY b.id DESC LIMIT 1", [id, me.id])?
                    .ok_or_else(|| no(409, "There is no held payment of yours for this addon."))?;
                if self.mk_int("SELECT COUNT(*) FROM mk_disputes WHERE kind = 'purchase' AND ref_id = ?1", [n(&p, "id")])? > 0 {
                    return Err(no(409, "A refund was already asked for this payment."));
                }
                self.mk_run(
                    "INSERT INTO mk_disputes (kind, ref_id, opener_id, other_id, reason, deadline, created) VALUES ('purchase', ?1, ?2, ?3, ?4, ?5, ?6)",
                    params![n(&p, "id"), me.id, n(&p, "seller_id"), reason, (at + ANSWER_DAYS * DAY) as i64, now],
                )?;
                let did = self.mk_id();
                let note = Note {
                    to: n(&p, "seller_id"),
                    subject: format!("Refund asked for \"{}\"", s(&p, "title")),
                    text: format!("{} asked for a refund of {} for \"{}\".\n\nThey wrote:\n{reason}\n\nAnswer within {ANSWER_DAYS} days (Account, Disputes), or it is refunded in full.", me.display_name, usd(n(&p, "amount")), s(&p, "title")),
                };
                Ok(Done { reply: json!({ "ok": true, "dispute": did }), notes: vec![note], ..Done::default() })
            }
            "wallet.save" => {
                // Empty: no crypto payouts. Payouts already owed wait for a new address.
                let (network, address) = (v["network"].as_str().unwrap_or_default(), v["address"].as_str().unwrap_or_default().trim());
                if !address.is_empty() && (!NETWORKS.iter().any(|n| n.0 == network) || !wallet_ok(network, address)) {
                    return Err(Fail::new(400, Some("address"), "That isn't an address on the network you picked. Copy it again from your wallet."));
                }
                self.mk_creator_row(me.id, at)?;
                let (address, network) = if address.is_empty() { (None, None) } else { (Some(address), Some(network)) };
                self.mk_run("UPDATE mk_creators SET wallet = ?2, wallet_network = ?3, updated = ?4 WHERE user_id = ?1", params![me.id, address, network, now])?;
                let text = match address {
                    Some(a) => format!("Your crypto payouts now go to {a} ({}). If you didn't change this, change your password and contact support now.", network_name(network.unwrap_or_default())),
                    None => "Your crypto payout address was removed. If you didn't do this, change your password and contact support now.".to_owned(),
                };
                Ok(Done { reply: json!({ "ok": true }), notes: vec![Note { to: me.id, subject: "Crypto payout address changed".into(), text }], ..Done::default() })
            }
            "addon.crypto" => {
                let a = self.mk_addon(id)?;
                if s(&a, "state") != "live" {
                    return Err(no(404, "No such addon."));
                }
                if n(&a, "user_id") == me.id || self.mk_owns(me.id, id)? {
                    return ok(json!({ "ok": true, "owned": true }));
                }
                let cost = n(&a, "price");
                if cost <= 0 || !rules.paid || !rules.crypto {
                    return Err(no(409, "Crypto payments aren't open."));
                }
                self.mk_run("INSERT INTO mk_crypto_orders (addon_id, user_id, amount, state, created, updated) VALUES (?1, ?2, ?3, 'new', ?4, ?4)", params![id, me.id, cost, now])?;
                let order = self.conn.last_insert_rowid();
                Ok(Done { checkout: Some(Checkout { kind: "addon", id, amount: cost, title: s(&a, "title").to_owned(), account: None, fee: 0, order: Some(order) }), ..Done::default() })
            }
            "bio.save" => {
                let bio = text(v, "bio", 0, 600)?;
                self.mk_creator_row(me.id, at)?;
                self.mk_run("UPDATE mk_creators SET bio = ?2, updated = ?3 WHERE user_id = ?1", params![me.id, bio, now])?;
                ok(json!({ "ok": true }))
            }
            "request.save" => {
                let (title, body, cat) = (text(v, "title", 5, 100)?, text(v, "body", 20, 6000)?, category(v)?);
                let budget = price(v, "budget", MAX_JOB_PRICE, rules)?;
                if self.mk_int("SELECT COUNT(*) FROM mk_requests WHERE user_id = ?1 AND state = 'open'", [me.id])? >= MAX_OPEN_REQUESTS {
                    return Err(no(409, "You have 10 open requests: close one first."));
                }
                self.mk_run("INSERT INTO mk_requests (user_id, title, body, category, budget, created, updated) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)", params![me.id, title, body, cat, budget, now])?;
                ok(json!({ "ok": true, "id": self.mk_id() }))
            }
            "request.close" => {
                if self.mk_run("UPDATE mk_requests SET state = 'closed', updated = ?3 WHERE id = ?1 AND (user_id = ?2 OR ?4 = 1) AND state = 'open'", params![id, me.id, now, staff(me) as i64])? == 0 {
                    return Err(no(409, "Only your own open request can be closed."));
                }
                ok(json!({ "ok": true }))
            }
            "apply" => {
                let r = self.mk_one("SELECT id, user_id, title, state FROM mk_requests WHERE id = ?1", [n(v, "request")])?.ok_or_else(|| no(404, "No such request."))?;
                if s(&r, "state") != "open" {
                    return Err(no(409, "This request isn't open any more."));
                }
                if n(&r, "user_id") == me.id {
                    return Err(no(403, "This is your own request."));
                }
                let cost = price(v, "price", MAX_JOB_PRICE, rules)?;
                if cost > 0 && !staff(me) && !self.mk_ready(me.id)? {
                    return Err(Fail::new(400, Some("price"), "Set up payouts first (Account, Payouts), then you can apply for paid work."));
                }
                self.require_discord(me.id)?;
                let days = n(v, "days");
                if !(1..=180).contains(&days) {
                    return Err(Fail::new(400, Some("days"), "How many days you need: 1 to 180."));
                }
                let message = text(v, "message", 20, 3000)?;
                self.mk_run(
                    "INSERT INTO mk_applications (request_id, user_id, price, days, message, created) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT (request_id, user_id) DO UPDATE SET price = ?3, days = ?4, message = ?5, state = 'sent', created = ?6 WHERE state IN ('sent', 'withdrawn')",
                    params![n(&r, "id"), me.id, cost, days, message, now],
                )?;
                let note = Note {
                    to: n(&r, "user_id"),
                    subject: format!("{} applied to \"{}\"", me.display_name, s(&r, "title")),
                    text: format!("{} applied to your request \"{}\": {} in {days} day{}.\n\nOpen the request to read it and accept an application.", me.display_name, s(&r, "title"), if cost == 0 { "free".to_owned() } else { usd(cost) }, if days == 1 { "" } else { "s" }),
                };
                Ok(Done { reply: json!({ "ok": true }), notes: vec![note], ..Done::default() })
            }
            "application.withdraw" => {
                if self.mk_run("UPDATE mk_applications SET state = 'withdrawn' WHERE id = ?1 AND user_id = ?2 AND state = 'sent'", [id, me.id])? == 0 {
                    return Err(no(409, "Only an application still waiting can be withdrawn."));
                }
                ok(json!({ "ok": true }))
            }
            "application.accept" => {
                let p = self
                    .mk_one("SELECT p.id, p.request_id, p.user_id, p.price, p.state, q.user_id AS asker, q.state AS request_state, q.title FROM mk_applications p JOIN mk_requests q ON q.id = p.request_id WHERE p.id = ?1", [id])?
                    .ok_or_else(|| no(404, "No such application."))?;
                if n(&p, "asker") != me.id {
                    return Err(no(403, "That request isn't yours."));
                }
                if s(&p, "request_state") != "open" || s(&p, "state") != "sent" {
                    return Err(no(409, "This application can't be accepted any more."));
                }
                let cost = n(&p, "price");
                if cost > 0 && !rules.paid {
                    return Err(no(409, "Payments aren't open yet."));
                }
                self.mk_run("UPDATE mk_applications SET state = 'accepted' WHERE id = ?1", [id])?;
                self.mk_run("UPDATE mk_requests SET state = 'assigned', updated = ?2 WHERE id = ?1", [n(&p, "request_id"), now])?;
                let state = if cost > 0 { "unpaid" } else { "working" };
                self.mk_run(
                    "INSERT INTO mk_jobs (request_id, application_id, client_id, creator_id, amount, fee_percent, state, created, paid_at, updated) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?8)",
                    params![n(&p, "request_id"), id, me.id, n(&p, "user_id"), cost, self.mk_fee(n(&p, "user_id"), rules)?, state, now, (cost == 0).then_some(now)],
                )?;
                let job = self.mk_id();
                let mut done = Done { reply: json!({ "ok": true, "job": job }), ..Done::default() };
                if cost > 0 {
                    done.checkout = Some(Checkout { kind: "job", id: job, amount: cost, title: s(&p, "title").to_owned(), account: None, fee: 0, order: None });
                } else {
                    self.mk_run("UPDATE mk_applications SET state = 'declined' WHERE request_id = ?1 AND state = 'sent'", [n(&p, "request_id")])?;
                    done.notes.push(Note { to: n(&p, "user_id"), subject: format!("You got the job: \"{}\"", s(&p, "title")), text: format!("{} accepted your application for \"{}\". You can start: deliver it from the job's page (Account, Jobs).", me.display_name, s(&p, "title")) });
                }
                Ok(done)
            }
            "job.pay" => {
                let j = self.mk_job(id)?;
                if n(&j, "client_id") != me.id || s(&j, "state") != "unpaid" {
                    return Err(no(409, "This job isn't waiting for your payment."));
                }
                Ok(Done { checkout: Some(Checkout { kind: "job", id, amount: n(&j, "amount"), title: s(&j, "title").to_owned(), account: None, fee: 0, order: None }), ..Done::default() })
            }
            "job.cancel" => {
                let j = self.mk_job(id)?;
                if n(&j, "client_id") != me.id || s(&j, "state") != "unpaid" {
                    return Err(no(409, "Only a job you haven't paid for yet can be cancelled."));
                }
                self.mk_cancel_unpaid(id, n(&j, "request_id"), at)?;
                ok(json!({ "ok": true }))
            }
            "job.release" => {
                let j = self.mk_job(id)?;
                if n(&j, "client_id") != me.id {
                    return Err(no(403, "Only the client releases the payment."));
                }
                if s(&j, "state") != "delivered" {
                    return Err(no(409, "The payment is released once the work is delivered."));
                }
                if !j["dispute"].is_null() {
                    return Err(no(409, "There is an open dispute on this job: settle it first."));
                }
                Ok(Done { reply: json!({ "ok": true }), settle: Some(("job", id, 0)), ..Done::default() })
            }
            "job.review" => {
                let j = self.mk_job(id)?;
                if n(&j, "client_id") != me.id || !matches!(s(&j, "state"), "released" | "split") {
                    return Err(no(409, "The client reviews a job once it is paid out."));
                }
                let rating = n(v, "rating");
                if !(1..=5).contains(&rating) {
                    return Err(Fail::new(400, Some("rating"), "Choose 1 to 5 stars."));
                }
                let body = text(v, "body", 0, 2000)?;
                self.mk_run("UPDATE mk_jobs SET rating = ?2, review = ?3 WHERE id = ?1", params![id, rating, body])?;
                ok(json!({ "ok": true }))
            }
            "job.dispute" => {
                let j = self.mk_job(id)?;
                if n(&j, "client_id") != me.id {
                    return Err(no(403, "Only the client can dispute a job."));
                }
                if !matches!(s(&j, "state"), "working" | "delivered") || n(&j, "amount") == 0 {
                    return Err(no(409, "Only a paid job that isn't paid out yet can be disputed."));
                }
                if !j["dispute"].is_null() {
                    return Err(no(409, "There is an open dispute on this job already."));
                }
                let reason = text(v, "reason", 10, 2000)?;
                self.mk_run(
                    "INSERT INTO mk_disputes (kind, ref_id, opener_id, other_id, reason, deadline, created) VALUES ('job', ?1, ?2, ?3, ?4, ?5, ?6)",
                    params![id, me.id, n(&j, "creator_id"), reason, (at + ANSWER_DAYS * DAY) as i64, now],
                )?;
                let did = self.mk_id();
                let note = Note {
                    to: n(&j, "creator_id"),
                    subject: format!("Dispute on \"{}\"", s(&j, "title")),
                    text: format!("{} opened a dispute on the job \"{}\" ({}).\n\nThey wrote:\n{reason}\n\nAnswer within {ANSWER_DAYS} days (Account, Disputes), or it is refunded in full.", me.display_name, s(&j, "title"), usd(n(&j, "amount"))),
                };
                Ok(Done { reply: json!({ "ok": true, "dispute": did }), notes: vec![note], ..Done::default() })
            }
            "dispute.message" => {
                let d = self.mk_dispute(id)?;
                let party = me.id == n(&d, "opener_id") || me.id == n(&d, "other_id");
                if !party && !staff(me) {
                    return Err(no(404, "No such dispute."));
                }
                if s(&d, "state") == "closed" {
                    return Err(no(409, "This dispute is closed."));
                }
                if self.mk_int("SELECT COUNT(*) FROM mk_messages WHERE dispute_id = ?1", [id])? >= MAX_MESSAGES {
                    return Err(no(409, "This dispute has too many messages: ask staff to decide."));
                }
                let body = text(v, "body", 1, 3000)?;
                self.mk_run("INSERT INTO mk_messages (dispute_id, user_id, body, created) VALUES (?1, ?2, ?3, ?4)", params![id, me.id, body, now])?;
                ok(json!({ "ok": true }))
            }
            "dispute.offer" => {
                let d = self.mk_dispute(id)?;
                if me.id != n(&d, "other_id") {
                    return Err(no(403, "Only the creator makes the offer."));
                }
                if !matches!(s(&d, "state"), "open" | "offer") {
                    return Err(no(409, "This dispute takes no offers any more."));
                }
                let percent = v["refund_percent"].as_i64().filter(|p| (0..=100).contains(p)).ok_or_else(|| Fail::new(400, Some("refund_percent"), "How much to refund: 0 to 100 percent."))?;
                if percent == 100 {
                    let settle = self.mk_close(&d, 100, "The creator refunded it in full.", at)?;
                    return Ok(Done { reply: json!({ "ok": true, "closed": true }), notes: self.mk_dispute_notes(&d, "Dispute closed: refunded in full", "The creator agreed to a full refund."), settle: Some(settle), ..Done::default() });
                }
                self.mk_run("UPDATE mk_disputes SET state = 'offer', offer = ?2, deadline = ?3 WHERE id = ?1", params![id, percent, (at + OFFER_DAYS * DAY) as i64])?;
                let note = Note {
                    to: n(&d, "opener_id"),
                    subject: format!("An offer on your dispute about \"{}\"", s(&d, "title")),
                    text: format!("The creator offers to refund {percent}% ({}).\n\nAccept it, or ask staff to decide, within {OFFER_DAYS} days (Account, Disputes). After that the offer is taken as accepted.", usd(n(&d, "amount") * percent / 100)),
                };
                Ok(Done { reply: json!({ "ok": true }), notes: vec![note], ..Done::default() })
            }
            "dispute.accept" => {
                let d = self.mk_dispute(id)?;
                if me.id != n(&d, "opener_id") || s(&d, "state") != "offer" {
                    return Err(no(409, "There is no offer of yours to accept here."));
                }
                let percent = n(&d, "offer");
                let settle = self.mk_close(&d, percent, "Both sides agreed.", at)?;
                Ok(Done { reply: json!({ "ok": true }), notes: self.mk_dispute_notes(&d, "Dispute closed: offer accepted", &format!("The offer was accepted: {percent}% is refunded.")), settle: Some(settle), ..Done::default() })
            }
            "dispute.escalate" => {
                let d = self.mk_dispute(id)?;
                if me.id != n(&d, "opener_id") || s(&d, "state") != "offer" {
                    return Err(no(409, "Staff are asked once the creator has made an offer you don't accept."));
                }
                self.mk_run("UPDATE mk_disputes SET state = 'review', deadline = ?2 WHERE id = ?1", [id, (at + 7 * DAY) as i64])?;
                Ok(Done { reply: json!({ "ok": true }), notes: self.mk_dispute_notes(&d, "Dispute sent to staff", "Staff will read both sides and decide. Their decision is final."), ..Done::default() })
            }
            "dispute.withdraw" => {
                let d = self.mk_dispute(id)?;
                if me.id != n(&d, "opener_id") || s(&d, "state") == "closed" {
                    return Err(no(409, "Only your own open dispute can be withdrawn."));
                }
                self.mk_run("UPDATE mk_disputes SET state = 'closed', outcome = 'Withdrawn.', closed = ?2 WHERE id = ?1", [id, now])?;
                if s(&d, "kind") == "job" {
                    // The release clock starts over.
                    self.mk_run("UPDATE mk_jobs SET release_at = ?2 WHERE id = ?1 AND state = 'delivered'", [n(&d, "ref_id"), (at + RELEASE_DAYS * DAY) as i64])?;
                }
                Ok(Done { reply: json!({ "ok": true }), notes: self.mk_dispute_notes(&d, "Dispute withdrawn", "The dispute was withdrawn: nothing is refunded."), ..Done::default() })
            }
            _ if !staff(me) => Err(no(404, "no such action")),
            "staff.version" => {
                let ver = self
                    .mk_one("SELECT v.id, v.addon_id, v.version, v.state, a.user_id, a.title, a.state AS addon_state FROM mk_versions v JOIN mk_addons a ON a.id = v.addon_id WHERE v.id = ?1", [id])?
                    .ok_or_else(|| no(404, "No such version."))?;
                if s(&ver, "state") != "pending" {
                    return Err(no(409, "This version was decided already."));
                }
                let approve = v["approve"].as_bool() == Some(true);
                let note = text(v, "note", if approve { 0 } else { 5 }, 1000)?;
                let (subject, body);
                if approve {
                    self.require_discord(n(&ver, "user_id"))?;
                    self.mk_run("UPDATE mk_versions SET state = 'live', note = ?2 WHERE id = ?1", params![id, note])?;
                    self.mk_run("UPDATE mk_addons SET version_id = ?2, state = CASE state WHEN 'draft' THEN 'live' ELSE state END, updated = ?3 WHERE id = ?1", [n(&ver, "addon_id"), id, now])?;
                    subject = format!("\"{}\" {} is approved", s(&ver, "title"), s(&ver, "version"));
                    body = format!("Version {} of \"{}\" was approved and is live.", s(&ver, "version"), s(&ver, "title"));
                } else {
                    self.mk_run("UPDATE mk_versions SET state = 'rejected', note = ?2 WHERE id = ?1", params![id, note])?;
                    subject = format!("\"{}\" {} was not approved", s(&ver, "title"), s(&ver, "version"));
                    body = format!("Version {} of \"{}\" was not approved.\n\nStaff wrote:\n{note}\n\nFix it and upload a new version.", s(&ver, "version"), s(&ver, "title"));
                }
                Ok(Done { reply: json!({ "ok": true }), notes: vec![Note { to: n(&ver, "user_id"), subject, text: body }], ..Done::default() })
            }
            "staff.addon" => {
                let a = self.mk_addon(id)?;
                let removed = v["removed"].as_bool() == Some(true);
                let note = text(v, "note", if removed { 5 } else { 0 }, 1000)?;
                let state = if removed {
                    "removed"
                } else if a["version_id"].is_null() {
                    "draft"
                } else {
                    self.require_discord(n(&a, "user_id"))?;
                    "live"
                };
                self.mk_run("UPDATE mk_addons SET state = ?2, note = ?3, updated = ?4 WHERE id = ?1", params![id, state, note, now])?;
                let mut done = Done { reply: json!({ "ok": true, "state": state }), ..Done::default() };
                if removed {
                    done.notes.push(Note { to: n(&a, "user_id"), subject: format!("\"{}\" was removed", s(&a, "title")), text: format!("Staff removed your addon \"{}\".\n\nThey wrote:\n{note}", s(&a, "title")) });
                }
                Ok(done)
            }
            "staff.payout" => {
                // Staff checked OxaPay for a payout whose answer never came.
                let state = match v["outcome"].as_str() {
                    Some("sent") => "sent",
                    Some("failed") => "failed",
                    _ => return Err(Fail::new(400, Some("outcome"), "sent or failed")),
                };
                if self.mk_run("UPDATE mk_crypto_payouts SET state = ?2, note = note || ' (staff: ' || ?2 || ')', updated = ?3 WHERE id = ?1 AND state IN ('sending', 'unknown')", params![id, state, now])? == 0 {
                    return Err(no(409, "That payout isn't waiting on a check."));
                }
                ok(json!({ "ok": true }))
            }
            "staff.report" => {
                self.mk_run("UPDATE mk_reports SET state = 'closed' WHERE id = ?1", [id])?;
                ok(json!({ "ok": true }))
            }
            "staff.decide" => {
                let d = self.mk_dispute(id)?;
                let percent = v["refund_percent"].as_i64().filter(|p| (0..=100).contains(p)).ok_or_else(|| Fail::new(400, Some("refund_percent"), "How much to refund: 0 to 100 percent."))?;
                let note = text(v, "note", 5, 1000)?;
                let settle = self.mk_close(&d, percent, &format!("Staff decided: {note}"), at)?;
                println!("market: dispute {id} decided by account {}: {percent}% refunded", me.id);
                Ok(Done { reply: json!({ "ok": true }), notes: self.mk_dispute_notes(&d, "Dispute decided by staff", &format!("Staff decided: {percent}% is refunded. This is final.\n\nThey wrote:\n{note}")), settle: Some(settle), ..Done::default() })
            }
            _ => Err(no(404, "no such action")),
        }
    }

    /// An accepted application that was never paid for: the request is open again.
    fn mk_cancel_unpaid(&self, job: i64, request: i64, at: u64) -> Result<(), Fail> {
        self.mk_run("UPDATE mk_jobs SET state = 'cancelled', updated = ?2 WHERE id = ?1 AND state = 'unpaid'", [job, at as i64])?;
        self.mk_run("UPDATE mk_applications SET state = 'sent' WHERE id = (SELECT application_id FROM mk_jobs WHERE id = ?1) AND state = 'accepted'", [job])?;
        self.mk_run("UPDATE mk_requests SET state = 'open', updated = ?2 WHERE id = ?1 AND state = 'assigned'", [request, at as i64]).map(drop)
    }

    // ---- files ----

    /// A new version of `addon`, waiting for staff: its id.
    #[allow(clippy::too_many_arguments)]
    pub fn mk_new_version(&self, me: &User, addon: i64, version: &str, notes: &str, sha: &str, size: u64, name: &str, at: u64) -> Result<i64, Fail> {
        let a = self.mk_own_addon(me, addon)?;
        self.mk_version_free(addon, version)?;
        let notes: String = notes.chars().filter(|c| *c == '\n' || !c.is_control()).take(2000).collect();
        // One waits at a time: a newer upload replaces it.
        self.mk_run("UPDATE mk_versions SET state = 'rejected', note = 'Replaced by a newer upload.' WHERE addon_id = ?1 AND state = 'pending'", [addon])?;
        self.mk_run(
            "INSERT INTO mk_versions (addon_id, version, notes, sha256, size, name, created) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![addon, version, notes.trim(), sha, size as i64, name, at as i64],
        )?;
        let _ = a;
        Ok(self.mk_id())
    }

    /// An image for `addon`: its cover, or one more screenshot.
    pub fn mk_image(&self, me: &User, addon: i64, sha: &str, cover: bool, at: u64) -> Result<(), Fail> {
        let a = self.mk_own_addon(me, addon)?;
        if cover {
            return self.mk_run("UPDATE mk_addons SET cover = ?2, updated = ?3 WHERE id = ?1", params![addon, sha, at as i64]).map(drop);
        }
        let mut shots: Vec<String> = serde_json::from_str(s(&a, "shots")).unwrap_or_default();
        if shots.iter().any(|x| x == sha) {
            return Ok(());
        }
        if shots.len() >= MAX_SHOTS {
            return Err(no(409, "An addon shows at most 5 screenshots: remove one first."));
        }
        shots.push(sha.to_owned());
        self.mk_run("UPDATE mk_addons SET shots = ?2, updated = ?3 WHERE id = ?1", params![addon, json!(shots).to_string(), at as i64]).map(drop)
    }

    /// The creator hands over a job's work.
    #[allow(clippy::too_many_arguments)]
    pub fn mk_deliver(&self, me: &User, job: i64, sha: &str, size: u64, name: &str, note: &str, at: u64) -> Result<Vec<Note>, Fail> {
        let j = self.mk_job(job)?;
        if n(&j, "creator_id") != me.id {
            return Err(no(403, "Only the job's creator delivers it."));
        }
        if !matches!(s(&j, "state"), "working" | "delivered") {
            return Err(no(409, "This job takes no delivery now."));
        }
        let note: String = note.chars().filter(|c| *c == '\n' || !c.is_control()).take(3000).collect();
        self.mk_run(
            "UPDATE mk_jobs SET state = 'delivered', sha256 = ?2, size = ?3, name = ?4, note = ?5, delivered_at = ?6, release_at = ?7, updated = ?6 WHERE id = ?1",
            params![job, sha, size as i64, name, note.trim(), at as i64, (at + RELEASE_DAYS * DAY) as i64],
        )?;
        Ok(vec![Note {
            to: n(&j, "client_id"),
            subject: format!("Delivered: \"{}\"", s(&j, "title")),
            text: format!("{} delivered the job \"{}\". Download it from the job's page (Account, Jobs) and release the payment if it is right.\n\nIf you do nothing, the payment is released in {RELEASE_DAYS} days. If something is wrong, open a dispute before then.", s(&j, "creator"), s(&j, "title")),
        }])
    }

    /// The file `me` may download: (sha256, name). `kind`: `addon` (its live
    /// version), `version` (one version) or `delivery` (a job's).
    pub fn mk_file(&self, me: &User, kind: &str, id: i64) -> Result<(String, String), Fail> {
        let gone = || no(404, "No such file.");
        match kind {
            "addon" | "version" => {
                let ver = if kind == "addon" {
                    self.mk_one("SELECT v.addon_id, v.sha256, v.name, v.state, a.user_id, a.state AS addon_state FROM mk_addons a JOIN mk_versions v ON v.id = a.version_id WHERE a.id = ?1", [id])?
                } else {
                    self.mk_one("SELECT v.addon_id, v.sha256, v.name, v.state, a.user_id, a.state AS addon_state FROM mk_versions v JOIN mk_addons a ON a.id = v.addon_id WHERE v.id = ?1", [id])?
                }
                .ok_or_else(gone)?;
                if s(&ver, "state") == "removed" {
                    return Err(gone());
                }
                let insider = n(&ver, "user_id") == me.id || staff(me);
                let buyer = s(&ver, "state") == "live" && s(&ver, "addon_state") != "removed" && self.mk_owns(me.id, n(&ver, "addon_id"))?;
                if !insider && !buyer {
                    return Err(no(403, "Get this addon first."));
                }
                Ok((s(&ver, "sha256").to_owned(), s(&ver, "name").to_owned()))
            }
            "delivery" => {
                let j = self.mk_one("SELECT client_id, creator_id, sha256, name FROM mk_jobs WHERE id = ?1 AND sha256 IS NOT NULL", [id])?.ok_or_else(gone)?;
                if me.id != n(&j, "client_id") && me.id != n(&j, "creator_id") && !staff(me) {
                    return Err(gone());
                }
                Ok((s(&j, "sha256").to_owned(), s(&j, "name").to_owned()))
            }
            _ => Err(gone()),
        }
    }

    /// Whether `addon` can take a version named `version`.
    fn mk_version_free(&self, addon: i64, version: &str) -> Result<(), Fail> {
        check_version(version)?;
        if self.mk_int("SELECT COUNT(*) FROM mk_versions WHERE addon_id = ?1 AND version = ?2 AND state IN ('pending', 'live')", params![addon, version])? > 0 {
            return Err(Fail::new(409, Some("version"), "This addon has that version already: raise the number."));
        }
        if self.mk_int("SELECT COUNT(*) FROM mk_versions WHERE addon_id = ?1 AND state != 'removed'", [addon])? >= MAX_VERSIONS {
            return Err(no(409, "This addon has too many versions."));
        }
        Ok(())
    }

    /// Whether `me` may send a file of `size` bytes as a `version` of addon
    /// `id` or the `delivery` of job `id`. There must be room for it with
    /// the reserve left free ([`Db::mk_evict`] makes room first).
    pub fn mk_admit(&self, me: &User, rules: &Rules, kind: &str, id: i64, size: u64) -> Result<(), Fail> {
        if kind == "version" {
            self.mk_own_addon(me, id)?;
        } else {
            let j = self.mk_job(id)?;
            if n(&j, "creator_id") != me.id {
                return Err(no(403, "Only the job's creator delivers it."));
            }
            if !matches!(s(&j, "state"), "working" | "delivered") {
                return Err(no(409, "This job takes no delivery now."));
            }
        }
        if size == 0 {
            return Err(no(400, "The file is empty."));
        }
        if !staff(me) && size > rules.max_bytes {
            return Err(no(413, &format!("Files are at most {}.", mb(rules.max_bytes))));
        }
        if rules.free.is_some_and(|free| free < self.mk_room_needed(size, rules)) {
            eprintln!("market: an upload of {size} bytes was refused: the disk is too full");
            return Err(no(507, "The marketplace's storage is full for now. Try again later."));
        }
        Ok(())
    }

    /// The free bytes an upload of `size` needs: itself, what the uploads
    /// under way have still to send, and the reserve.
    pub fn mk_room_needed(&self, size: u64, rules: &Rules) -> u64 {
        let coming = self.mk_int("SELECT SUM(size - received) FROM mk_uploads", []).unwrap_or(0).max(0) as u64;
        size + coming + rules.reserve_bytes
    }

    /// Makes room for an upload of `size` bytes when the disk is too full
    /// for it, if what waits for staff is enough to. Who to tell.
    pub fn mk_make_room(&self, size: u64, rules: &Rules) -> Result<Vec<Note>, Fail> {
        let Some(free) = rules.free else { return Ok(Vec::new()) };
        let short = self.mk_room_needed(size, rules).saturating_sub(free);
        if short == 0 || (self.mk_int("SELECT SUM(size) FROM mk_versions WHERE state = 'pending'", [])?.max(0) as u64) < short {
            return Ok(Vec::new());
        }
        self.mk_evict(short)
    }

    /// Makes room on a full disk: versions still waiting for staff lose
    /// their files, the biggest first, until `bytes` are freed (or none are
    /// left). Their scans stay on record, and the same file can be sent
    /// again. Approved files are never touched. Who to tell.
    pub fn mk_evict(&self, bytes: u64) -> Result<Vec<Note>, Fail> {
        let rows = self.mk_all("SELECT v.id, v.version, v.size, a.user_id, a.title FROM mk_versions v JOIN mk_addons a ON a.id = v.addon_id WHERE v.state = 'pending' ORDER BY v.size DESC, v.id", [])?;
        let (mut freed, mut notes) = (0u64, Vec::new());
        for r in rows {
            if freed >= bytes {
                break;
            }
            freed += n(&r, "size") as u64;
            self.mk_run("UPDATE mk_versions SET state = 'expired', note = 'Removed to make room before staff got to it. Upload it again.' WHERE id = ?1", [n(&r, "id")])?;
            println!("market: version {} ({} bytes) lost its file to make room", n(&r, "id"), n(&r, "size"));
            notes.push(Note {
                to: n(&r, "user_id"),
                subject: format!("\"{}\" {} needs uploading again", s(&r, "title"), s(&r, "version")),
                text: format!("The marketplace ran low on space before staff got to version {} of \"{}\", so its file was removed. Its virus scan stays on record.\n\nUpload the same file again and it goes back in the queue.", s(&r, "version"), s(&r, "title")),
            });
        }
        Ok(notes)
    }

    /// Starts an upload sent in pieces: its id, and the uploads it replaces
    /// (their part files are to be deleted). `meta`: what is kept for the end
    /// (`version` and `notes`, or `note`).
    #[allow(clippy::too_many_arguments)]
    pub fn mk_upload_begin(&self, me: &User, rules: &Rules, kind: &str, id: i64, name: &str, size: u64, meta: &Value, at: u64) -> Result<(i64, Vec<i64>), Fail> {
        if !matches!(kind, "version" | "delivery") {
            return Err(no(404, "no such upload"));
        }
        let old: Vec<i64> = self.mk_all("SELECT id FROM mk_uploads WHERE user_id = ?1 AND kind = ?2 AND ref_id = ?3", params![me.id, kind, id])?.iter().map(|r| n(r, "id")).collect();
        self.mk_run("DELETE FROM mk_uploads WHERE user_id = ?1 AND kind = ?2 AND ref_id = ?3", params![me.id, kind, id])?;
        self.mk_admit(me, rules, kind, id, size)?;
        if kind == "version" {
            self.mk_version_free(id, s(meta, "version"))?;
        }
        if self.mk_int("SELECT COUNT(*) FROM mk_uploads WHERE user_id = ?1", [me.id])? >= MAX_OPEN_UPLOADS {
            return Err(no(409, "You have 3 uploads under way: let one finish first."));
        }
        self.mk_run(
            "INSERT INTO mk_uploads (user_id, kind, ref_id, name, size, meta, created) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![me.id, kind, id, name, size as i64, meta.to_string(), at as i64],
        )?;
        Ok((self.mk_id(), old))
    }

    /// `me`'s upload `id`: `{id, kind, ref_id, name, size, received, meta}`.
    pub fn mk_upload(&self, me: &User, id: i64) -> Result<Value, Fail> {
        self.mk_one("SELECT id, kind, ref_id, name, size, received, meta FROM mk_uploads WHERE id = ?1 AND user_id = ?2", [id, me.id])?.ok_or_else(|| no(404, "No such upload: start it again."))
    }

    /// `len` more bytes of upload `id` are on disk.
    pub fn mk_upload_add(&self, id: i64, len: u64) -> Result<(), Fail> {
        self.mk_run("UPDATE mk_uploads SET received = received + ?2 WHERE id = ?1", params![id, len as i64]).map(drop)
    }

    pub fn mk_upload_end(&self, id: i64) -> Result<(), Fail> {
        self.mk_run("DELETE FROM mk_uploads WHERE id = ?1", [id]).map(drop)
    }

    /// Uploads that never finished: forgotten, and their ids (for their part files).
    pub fn mk_uploads_stale(&self, at: u64) -> Result<Vec<i64>, Fail> {
        let old = at.saturating_sub(UPLOAD_SECS) as i64;
        let ids = self.mk_all("SELECT id FROM mk_uploads WHERE created <= ?1", [old])?.iter().map(|r| n(r, "id")).collect();
        self.mk_run("DELETE FROM mk_uploads WHERE created <= ?1", [old])?;
        Ok(ids)
    }

    /// The name of the file `sha`, when it is the current version of a free
    /// addon that is live: such a file is anyone's to have, so it can be
    /// served from a public address that a cache in front may keep.
    pub fn mk_public_file(&self, sha: &str) -> Result<Option<String>, Fail> {
        let row = self.mk_one(
            "SELECT v.name FROM mk_addons a JOIN mk_versions v ON v.id = a.version_id WHERE v.sha256 = ?1 AND v.state = 'live' AND a.state = 'live' AND a.price = 0 LIMIT 1",
            [sha],
        )?;
        Ok(row.map(|r| s(&r, "name").to_owned()))
    }

    /// The sha256 of every file the marketplace still needs.
    pub fn mk_used(&self) -> Result<std::collections::HashSet<String>, Fail> {
        let rows = self.mk_all("SELECT sha256 FROM mk_versions WHERE state IN ('pending', 'live') UNION SELECT sha256 FROM mk_jobs WHERE sha256 IS NOT NULL", [])?;
        Ok(rows.iter().map(|r| s(r, "sha256").to_owned()).collect())
    }

    // ---- virus scans ----

    /// Files to ask the scanner about, at most `most`: `(sha256, size, sent)`.
    /// `sent`: when the file was handed over, if it was; None: never asked.
    pub fn mk_scan_todo(&self, most: usize) -> Result<Vec<(String, u64, Option<u64>)>, Fail> {
        let rows = self.mk_all(
            "SELECT v.sha256, MAX(v.size) AS size, s.sent FROM mk_versions v LEFT JOIN mk_scans s ON s.sha256 = v.sha256
             WHERE (v.state = 'pending' AND s.sha256 IS NULL) OR s.state = 'sent' GROUP BY v.sha256 ORDER BY MIN(v.id) LIMIT ?1",
            [most as i64],
        )?;
        Ok(rows.iter().map(|r| (s(r, "sha256").to_owned(), n(r, "size") as u64, r["sent"].as_u64())).collect())
    }

    /// What is known of a file's scan: `state` is `sent` (handed over, no
    /// answer yet), `done`, `toobig` or `failed`.
    pub fn mk_scan_set(&self, sha: &str, state: &str, found: Found, sent: Option<u64>, at: u64) -> Result<(), Fail> {
        self.mk_run(
            "INSERT INTO mk_scans (sha256, state, malicious, suspicious, harmless, undetected, sent, checked) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (sha256) DO UPDATE SET state = ?2, malicious = ?3, suspicious = ?4, harmless = ?5, undetected = ?6, sent = COALESCE(?7, sent), checked = ?8",
            params![sha, state, found.malicious, found.suspicious, found.harmless, found.undetected, sent.map(|t| t as i64), at as i64],
        )
        .map(drop)
    }

    /// Forgets a file's scan, so it is asked about again.
    pub fn mk_scan_forget(&self, version: i64) -> Result<(), Fail> {
        self.mk_run("DELETE FROM mk_scans WHERE sha256 = (SELECT sha256 FROM mk_versions WHERE id = ?1)", [version]).map(drop)
    }

    // ---- money ----

    /// A checkout that Stripe says was paid, once per `checkout`. `account`
    /// is the creator's Stripe account, when it was paid there.
    #[allow(clippy::too_many_arguments)]
    pub fn mk_paid(&self, kind: &str, id: i64, user: i64, amount: i64, checkout: &str, payment: &str, account: Option<&str>, rules: &Rules, at: u64) -> Result<Vec<Note>, Fail> {
        let now = at as i64;
        if kind == "job" {
            if account.is_some() {
                eprintln!("market: job {id} was paid on a creator's account ({checkout}): jobs aren't, so it is left alone");
                return Ok(Vec::new());
            }
            let j = self.mk_job(id)?;
            if n(&j, "amount") != amount || n(&j, "client_id") != user {
                eprintln!("market: job {id} was paid {amount} by account {user} ({checkout}), which isn't its price or its client: refund it by hand");
                return Ok(Vec::new());
            }
            if self.mk_run("UPDATE mk_jobs SET state = 'working', checkout = ?2, payment = ?3, paid_at = ?4, updated = ?4 WHERE id = ?1 AND state = 'unpaid'", params![id, checkout, payment, now])? == 0 {
                if s(&j, "state") == "cancelled" {
                    eprintln!("market: job {id} was paid ({checkout}) after it was cancelled: refund it by hand");
                }
                return Ok(Vec::new());
            }
            self.mk_run("UPDATE mk_applications SET state = 'declined' WHERE request_id = ?1 AND state = 'sent'", [n(&j, "request_id")])?;
            return Ok(vec![
                Note { to: n(&j, "creator_id"), subject: format!("You got the job: \"{}\"", s(&j, "title")), text: format!("{} accepted your application for \"{}\" and paid {}. It is held until the work is delivered and released.\n\nDeliver it from the job's page (Account, Jobs).", s(&j, "client"), s(&j, "title"), usd(amount)) },
                Note { to: n(&j, "client_id"), subject: format!("Payment received: \"{}\"", s(&j, "title")), text: format!("You paid {} for the job \"{}\". It is held until {} delivers and you release it.\n\nReference: {payment}", usd(amount), s(&j, "title"), s(&j, "creator")) },
            ]);
        }
        let a = self.mk_addon(id)?;
        let fee = self.mk_fee(n(&a, "user_id"), rules)?;
        // Anyone with a Stripe account under the hub's can make a checkout
        // there that names any addon: only its own creator's account counts.
        if let Some(account) = account
            && (fee >= 100 || s(&self.mk_creator(n(&a, "user_id"))?, "stripe_account") != account)
        {
            eprintln!("market: checkout {checkout} for addon {id} was paid on {account}, which isn't its creator's account: nothing is given for it");
            return Ok(Vec::new());
        }
        // Paid on the creator's account, it is theirs already: nothing to settle.
        let state = if account.is_some() { "released" } else { "paid" };
        let fresh = self.mk_run(
            "INSERT OR IGNORE INTO mk_purchases (addon_id, user_id, seller_id, amount, fee_percent, checkout, payment, state, created, release_at, updated, account) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, ?9, ?10)",
            params![id, user, n(&a, "user_id"), amount, fee, checkout, payment, state, now, account],
        )?;
        if fresh == 0 {
            return Ok(Vec::new());
        }
        self.mk_run("UPDATE mk_addons SET got = got + 1 WHERE id = ?1", [id])?;
        Ok(vec![
            Note { to: user, subject: format!("Your receipt: \"{}\"", s(&a, "title")), text: format!("You bought \"{}\" for {}. Download it from its page or from Account, Purchases.\n\nReference: {payment}", s(&a, "title"), usd(amount)) },
            Note { to: n(&a, "user_id"), subject: format!("Sold: \"{}\"", s(&a, "title")), text: format!("Someone bought \"{}\" for {}. {}", s(&a, "title"), usd(amount), if fee >= 100 { "It is a staff listing, so the payment stays in the hub's Stripe account.".to_owned() } else if account.is_some() { format!("It was paid to your Stripe account, with the {} fee taken off.", usd(split(amount, 0, fee).1)) } else { "Your part is on its way to your Stripe account.".to_owned() }) },
        ])
    }

    /// Starts (or takes up again) settling a payment with `percent` of it
    /// refunded: what Stripe is to do. None when there is nothing to settle.
    pub fn mk_settle_begin(&self, kind: &'static str, id: i64, percent: i64, at: u64) -> Result<Option<Plan>, Fail> {
        let (table, open, seller) = if kind == "job" { ("mk_jobs", "('working', 'delivered')", "creator_id") } else { ("mk_purchases", "('paid')", "seller_id") };
        self.mk_run(&format!("UPDATE {table} SET state = 'settling', settle = ?2, updated = ?3 WHERE id = ?1 AND state IN {open}"), [id, percent.clamp(0, 100), at as i64])?;
        let Some(row) = self.mk_one(&format!("SELECT amount, fee_percent, COALESCE(payment, '') AS payment, settle, {seller} AS seller FROM {table} WHERE id = ?1 AND state = 'settling'"), [id])? else { return Ok(None) };
        let (refund, _, pay) = split(n(&row, "amount"), n(&row, "settle"), n(&row, "fee_percent"));
        let c = self.mk_creator(n(&row, "seller"))?;
        let dest = (n(&c, "ready") > 0).then(|| s(&c, "stripe_account").to_owned()).filter(|a| !a.is_empty());
        Ok(Some(Plan { kind, id, payment: s(&row, "payment").to_owned(), refund, pay, dest }))
    }

    /// Stripe did its part: the payment is settled.
    pub fn mk_settle_end(&self, kind: &str, id: i64, transfer: Option<&str>, at: u64) -> Result<Vec<Note>, Fail> {
        let (table, seller, payer) = if kind == "job" { ("mk_jobs", "creator_id", "client_id") } else { ("mk_purchases", "seller_id", "user_id") };
        let Some(row) = self.mk_one(&format!("SELECT amount, fee_percent, settle, {seller} AS seller, {payer} AS payer FROM {table} WHERE id = ?1 AND state = 'settling'"), [id])? else { return Ok(Vec::new()) };
        let percent = n(&row, "settle");
        let (refund, fee, pay) = split(n(&row, "amount"), percent, n(&row, "fee_percent"));
        let state = match percent {
            100.. => "refunded",
            ..=0 => "released",
            _ => "split",
        };
        self.mk_run(&format!("UPDATE {table} SET state = ?2, refunded = ?3, transfer = ?4, updated = ?5 WHERE id = ?1"), params![id, state, refund, transfer, at as i64])?;
        let title = if kind == "job" {
            self.mk_run("UPDATE mk_requests SET state = 'done', updated = ?2 WHERE id = (SELECT request_id FROM mk_jobs WHERE id = ?1)", [id, at as i64])?;
            self.mk_job(id).map(|j| s(&j, "title").to_owned()).unwrap_or_default()
        } else {
            self.mk_one("SELECT a.title FROM mk_purchases b JOIN mk_addons a ON a.id = b.addon_id WHERE b.id = ?1", [id])?.map(|a| s(&a, "title").to_owned()).unwrap_or_default()
        };
        let mut notes = Vec::new();
        if pay > 0 {
            notes.push(Note { to: n(&row, "seller"), subject: format!("Paid out: \"{title}\""), text: format!("{} for \"{title}\" is on its way to your Stripe account ({} fee taken off).", usd(pay), usd(fee)) });
        }
        if refund > 0 {
            notes.push(Note { to: n(&row, "payer"), subject: format!("Refunded: \"{title}\""), text: format!("{} for \"{title}\" was refunded to the card you paid with. Banks take a few days to show it.", usd(refund)) });
        }
        Ok(notes)
    }

    /// What is due at `at`: payments to settle, as (kind, id, percent).
    pub fn mk_due(&self, at: u64) -> Result<Vec<(&'static str, i64, i64)>, Fail> {
        let mut due = Vec::new();
        for (kind, sql) in [
            ("purchase", "SELECT b.id, COALESCE(b.settle, 0) AS percent FROM mk_purchases b WHERE b.state = 'settling' OR (b.state = 'paid' AND b.release_at <= ?1 AND NOT EXISTS (SELECT 1 FROM mk_disputes d WHERE d.kind = 'purchase' AND d.ref_id = b.id AND d.state != 'closed'))"),
            ("job", "SELECT j.id, COALESCE(j.settle, 0) AS percent FROM mk_jobs j WHERE j.state = 'settling' OR (j.state = 'delivered' AND j.release_at <= ?1 AND NOT EXISTS (SELECT 1 FROM mk_disputes d WHERE d.kind = 'job' AND d.ref_id = j.id AND d.state != 'closed'))"),
        ] {
            for row in self.mk_all(sql, [at as i64])? {
                due.push((kind, n(&row, "id"), n(&row, "percent")));
            }
        }
        Ok(due)
    }

    /// What ran out of time by `at`: disputes nobody answered (refunded in
    /// full), offers nobody answered (taken), and jobs never paid for.
    pub fn mk_timeouts(&self, at: u64) -> Result<Done, Fail> {
        let mut done = Done::default();
        let mut settles = Vec::new();
        for d in self.mk_all(&format!("{DISPUTE} WHERE d.state IN ('open', 'offer') AND d.deadline <= ?1"), [at as i64])? {
            let (percent, outcome, body) = if s(&d, "state") == "open" {
                (100, "The creator didn't answer in time.", "The creator didn't answer in time: it is refunded in full.".to_owned())
            } else {
                (n(&d, "offer"), "The offer wasn't answered in time, and stands.", format!("The offer wasn't answered in time, and stands: {}% is refunded.", n(&d, "offer")))
            };
            settles.push(self.mk_close(&d, percent, outcome, at)?);
            done.notes.extend(self.mk_dispute_notes(&d, "Dispute closed", &body));
        }
        for j in self.mk_all("SELECT id, request_id FROM mk_jobs WHERE state = 'unpaid' AND created <= ?1", [at.saturating_sub(UNPAID_SECS) as i64])? {
            self.mk_cancel_unpaid(n(&j, "id"), n(&j, "request_id"), at)?;
        }
        done.reply = json!(settles.iter().map(|(k, i, p)| json!([k, i, p])).collect::<Vec<_>>());
        // More than one may be due: the caller reads them back from `mk_due`
        // (a closed dispute's payment is settled through `mk_settle_begin`).
        for (kind, id, percent) in settles {
            self.mk_settle_begin(kind, id, percent, at)?;
        }
        Ok(done)
    }

    /// A payment Stripe says was charged back or refunded outside the
    /// marketplace: what it was, for the log. Nothing more is paid out for it.
    pub fn mk_taken_back(&self, payment: &str, account: Option<&str>, chargeback: bool, at: u64) -> Result<Option<String>, Fail> {
        if payment.is_empty() {
            return Ok(None);
        }
        let state = if chargeback { "chargeback" } else { "refunded" };
        if let Some(account) = account {
            // On the creator's account: theirs to refund, whenever they like.
            let Some(row) = self.mk_one("SELECT id FROM mk_purchases WHERE payment = ?1 AND account = ?2 AND state = 'released'", params![payment, account])? else { return Ok(None) };
            let id = n(&row, "id");
            self.mk_run("UPDATE mk_purchases SET state = ?2, refunded = amount, updated = ?3 WHERE id = ?1", params![id, state, at as i64])?;
            return Ok(Some(format!("purchase {id} is now {state}")));
        }
        for (kind, table, open) in [("purchase", "mk_purchases", "('paid')"), ("job", "mk_jobs", "('working', 'delivered')")] {
            let Some(row) = self.mk_one(&format!("SELECT id, amount, state FROM {table} WHERE payment = ?1{}", if kind == "purchase" { " AND account IS NULL" } else { "" }), [payment])? else { continue };
            let id = n(&row, "id");
            let changed = self.mk_run(&format!("UPDATE {table} SET state = ?2, refunded = amount, updated = ?3 WHERE id = ?1 AND state IN {open}"), params![id, state, at as i64])?;
            if changed > 0 {
                self.mk_run("UPDATE mk_disputes SET state = 'closed', outcome = 'The payment was taken back at the bank.', refund_percent = 100, closed = ?3 WHERE kind = ?1 AND ref_id = ?2 AND state != 'closed'", params![kind, id, at as i64])?;
                return Ok(Some(format!("{kind} {id} is now {state}")));
            }
            // Ours (a settlement's refund), or too late: paid out already.
            return Ok(chargeback.then(|| format!("{kind} {id} was charged back while {}: staff must look at it", s(&row, "state"))));
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULES: Rules = Rules { fee_percent: 10, paid: true, direct: false, crypto: false, crypto_payout: 2000, max_bytes: 1 << 40, free: None, reserve_bytes: 0 };

    fn db(name: &str) -> (Db, Vec<User>) {
        let dir = std::env::temp_dir().join(format!("gameroo-market-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir.join("accounts.db")).unwrap();
        let users = ["Maker", "Buyer", "Warden"].iter().map(|n| db.create_user(n, &format!("{}@example.com", n.to_lowercase()), "x", 1).unwrap()).collect::<Vec<_>>();
        db.set_role(users[2].id, Role::Admin, 1).unwrap();
        let staffer = db.user(users[2].id).unwrap().unwrap();
        db.mk_set_account(users[0].id, "acct_seller", 1).unwrap();
        db.mk_set_ready(users[0].id, true, 1).unwrap();
        db.mk_run("INSERT INTO mk_discord VALUES (?1, '10001', '', 0, 0, 1)", [users[0].id]).unwrap();
        (db, vec![users[0].clone(), users[1].clone(), staffer])
    }

    fn act(db: &Db, me: &User, action: &str, v: Value, at: u64) -> Result<Done, Fail> {
        db.mk_tx(|| db.mk_act(me, &RULES, action, &v, at))
    }

    /// A live addon of the seller's at `price`: its id.
    fn addon(db: &Db, u: &[User], price: i64) -> i64 {
        let id = n(&act(db, &u[0], "addon.save", json!({ "title": "Drift pack", "summary": "Ten tuned drift cars.", "description": "", "category": "vehicle", "price": price }), 10).unwrap().reply, "id");
        let ver = db.mk_new_version(&u[0], id, "1.0.0", "First", &"a".repeat(64), 100, "drift.zip", 11).unwrap();
        assert!(db.mk_file(&u[1], "addon", id).is_err(), "nothing to download before approval");
        act(db, &u[2], "staff.version", json!({ "id": ver, "approve": true }), 12).unwrap();
        id
    }

    #[test]
    fn only_the_owner_can_remove_an_older_approved_version() {
        let (db, u) = db("remove-version");
        let id = addon(&db, &u, 0);
        let old = n(&db.mk_addon(id).unwrap(), "version_id");
        let remove = |user: usize, addon: i64, version: i64| {
            act(&db, &u[user], "addon.version.remove", json!({"id":addon, "version_id":version}), 20)
        };
        act(&db, &u[1], "addon.get", json!({"id":id}), 13).unwrap();
        let new = db.mk_new_version(&u[0], id, "2", "", &"b".repeat(64), 200, "new.zip", 14).unwrap();
        assert!(remove(0, id, old).is_err());
        assert!(remove(0, id, new).is_err());
        act(&db, &u[2], "staff.version", json!({"id":new, "approve":true}), 15).unwrap();
        assert!(remove(0, id, new).is_err());
        assert_eq!(remove(1, id, old).unwrap_err().status, 403);
        assert!(remove(2, id, old).is_err());
        let other = addon(&db, &u, 0);
        assert!(remove(0, other, old).is_err());
        assert!(db.mk_file(&u[1], "version", old).is_ok());
        remove(0, id, old).unwrap();
        assert!(remove(0, id, old).is_err());
        let q = HashMap::from([("id".to_owned(), id.to_string())]);
        for user in &u {
            assert_eq!(db.mk_file(user, "version", old).unwrap_err().status, 404);
            let page = db.mk_read(Some(user), "addon", &q).unwrap();
            assert_eq!(page["versions"].as_array().unwrap().len(), 1);
            assert_eq!(page["versions"][0]["id"], new);
        }
        assert_eq!(db.mk_file(&u[1], "addon", id).unwrap().1, "new.zip");
        assert!(db.mk_used().unwrap().contains(&"a".repeat(64)), "another listing uses the old ZIP");
    }

    #[test]
    fn money_is_split_without_losing_a_cent() {
        assert_eq!(split(1000, 0, 10), (0, 100, 900));
        assert_eq!(split(1000, 100, 10), (1000, 0, 0));
        assert_eq!(split(999, 50, 10), (499, 50, 450));
        for (amount, percent, fee) in [(1, 33, 10), (12345, 67, 15), (500, 1, 0)] {
            let (refund, kept, pay) = split(amount, percent, fee);
            assert_eq!(refund + kept + pay, amount);
        }
    }

    #[test]
    fn a_free_addon_is_listed_got_and_reviewed() {
        let (db, u) = db("free");
        let q = HashMap::new();
        let id = n(&act(&db, &u[0], "addon.save", json!({ "title": "Drift pack", "summary": "Ten tuned drift cars.", "description": "", "category": "vehicle", "price": 0 }), 10).unwrap().reply, "id");
        assert_eq!(db.mk_read(None, "addons", &q).unwrap()["addons"].as_array().unwrap().len(), 0, "a draft isn't listed");
        let ver = db.mk_new_version(&u[0], id, "1.0.0", "", &"a".repeat(64), 100, "drift.zip", 11).unwrap();
        assert_eq!(act(&db, &u[1], "staff.version", json!({ "id": ver, "approve": true }), 12).unwrap_err().status, 404, "not staff");
        act(&db, &u[2], "staff.version", json!({ "id": ver, "approve": true }), 12).unwrap();
        assert_eq!(db.mk_read(None, "addons", &q).unwrap()["addons"][0]["title"], "Drift pack");
        assert_eq!(act(&db, &u[1], "addon.review", json!({ "id": id, "rating": 5, "body": "" }), 13).unwrap_err().status, 403, "review only what you have");
        assert_eq!(db.mk_file(&u[1], "addon", id).unwrap_err().status, 403);
        act(&db, &u[1], "addon.get", json!({ "id": id }), 13).unwrap();
        assert_eq!(db.mk_file(&u[1], "addon", id).unwrap().1, "drift.zip");
        act(&db, &u[1], "addon.review", json!({ "id": id, "rating": 4, "body": "Good" }), 14).unwrap();
        act(&db, &u[1], "addon.review", json!({ "id": id, "rating": 5, "body": "Great" }), 15).unwrap();
        act(&db, &u[0], "addon.reply", json!({ "id": id, "user": u[1].id, "body": "Thanks" }), 16).unwrap();
        let mut one = HashMap::new();
        one.insert("id".to_owned(), id.to_string());
        let page = db.mk_read(Some(&u[1]), "addon", &one).unwrap();
        assert_eq!(page["reviews"].as_array().unwrap().len(), 1, "one review each");
        assert_eq!((page["reviews"][0]["rating"].as_i64(), page["reviews"][0]["reply"].as_str()), (Some(5), Some("Thanks")));
        assert_eq!(page["mine"]["owned"], true);
        // Staff take it down: buyers can't download it any more.
        act(&db, &u[2], "staff.addon", json!({ "id": id, "removed": true, "note": "Malware" }), 17).unwrap();
        assert!(db.mk_file(&u[1], "addon", id).is_err());
        // They still see its page. Nobody else does.
        assert_eq!(db.mk_read(Some(&u[1]), "addon", &one).unwrap()["addon"]["state"], "removed");
        assert!(db.mk_read(None, "addon", &one).is_err());
    }

    #[test]
    fn a_paid_addon_is_paid_out_at_once() {
        let (db, u) = db("paid");
        assert_eq!(act(&db, &u[1], "addon.save", json!({ "title": "Mine", "summary": "No payouts set up.", "description": "", "category": "tool", "price": 500 }), 1).unwrap_err().field, Some("price"));
        let id = addon(&db, &u, 1000);
        let c = act(&db, &u[1], "addon.get", json!({ "id": id }), 20).unwrap().checkout.unwrap();
        assert_eq!((c.kind, c.id, c.amount), ("addon", id, 1000));
        assert_eq!(db.mk_paid("addon", id, u[1].id, 1000, "cs_1", "pi_1", None, &RULES, 100).unwrap().len(), 2);
        assert!(db.mk_paid("addon", id, u[1].id, 1000, "cs_1", "pi_1", None, &RULES, 101).unwrap().is_empty(), "told twice, taken once");
        assert!(db.mk_file(&u[1], "addon", id).is_ok());
        assert!(db.mk_due(99).unwrap().is_empty());
        let due = db.mk_due(100).unwrap();
        assert_eq!(due.len(), 1);
        let plan = db.mk_settle_begin(due[0].0, due[0].1, due[0].2, 200).unwrap().unwrap();
        assert_eq!((plan.refund, plan.pay, plan.dest.as_deref(), plan.payment.as_str()), (0, 900, Some("acct_seller"), "pi_1"));
        // Stripe failed: it is due again, with the same plan.
        assert_eq!(db.mk_due(201).unwrap(), due);
        assert_eq!(db.mk_settle_begin(due[0].0, due[0].1, 55, 202).unwrap().unwrap(), plan, "the percent was decided once");
        assert_eq!(db.mk_settle_end("purchase", due[0].1, Some("tr_1"), 203).unwrap().len(), 1);
        assert!(db.mk_due(u64::MAX / 4).unwrap().is_empty());
        assert!(db.mk_settle_begin("purchase", due[0].1, 100, 204).unwrap().is_none(), "paid out: nothing to refund");
        assert!(db.mk_file(&u[1], "addon", id).is_ok());
        assert_eq!(db.mk_read(Some(&u[0]), "me", &HashMap::new()).unwrap()["creator"]["paid_out"], 900);
    }

    #[test]
    fn a_refund_goes_through_a_dispute() {
        let (db, u) = db("refund");
        let id = addon(&db, &u, 1000);
        db.mk_paid("addon", id, u[1].id, 1000, "cs_1", "pi_1", None, &RULES, 100).unwrap();
        let did = n(&act(&db, &u[1], "addon.refund", json!({ "id": id, "reason": "It does not load at all." }), 200).unwrap().reply, "dispute");
        assert!(act(&db, &u[1], "addon.refund", json!({ "id": id, "reason": "It does not load at all." }), 201).is_err(), "once per payment");
        assert!(db.mk_due(100 + 30 * DAY).unwrap().is_empty(), "nothing is paid out during a dispute");
        assert!(act(&db, &u[1], "dispute.offer", json!({ "id": did, "refund_percent": 50 }), 202).is_err(), "the creator offers");
        act(&db, &u[0], "dispute.offer", json!({ "id": did, "refund_percent": 50 }), 203).unwrap();
        act(&db, &u[1], "dispute.message", json!({ "id": did, "body": "Not enough." }), 204).unwrap();
        act(&db, &u[1], "dispute.escalate", json!({ "id": did }), 205).unwrap();
        assert!(db.mk_timeouts(205 + 60 * DAY).unwrap().notes.is_empty(), "staff's turn has no timeout");
        assert_eq!(act(&db, &u[1], "staff.decide", json!({ "id": did, "refund_percent": 100, "note": "Broken." }), 206).unwrap_err().status, 404);
        let done = act(&db, &u[2], "staff.decide", json!({ "id": did, "refund_percent": 75, "note": "Mostly broken." }), 206).unwrap();
        let (kind, pid, percent) = done.settle.unwrap();
        let plan = db.mk_settle_begin(kind, pid, percent, 207).unwrap().unwrap();
        assert_eq!((plan.refund, plan.pay), (750, 225));
        assert_eq!(db.mk_settle_end(kind, pid, Some("tr_1"), 208).unwrap().len(), 2);
        assert!(db.mk_file(&u[1], "addon", id).is_ok(), "a part refund keeps the addon");
        assert!(act(&db, &u[2], "staff.decide", json!({ "id": did, "refund_percent": 0, "note": "Again." }), 209).is_err(), "final");
    }

    #[test]
    fn silence_refunds_in_full_and_an_unanswered_offer_stands() {
        let (db, u) = db("silence");
        let id = addon(&db, &u, 1000);
        db.mk_paid("addon", id, u[1].id, 1000, "cs_1", "pi_1", None, &RULES, 100).unwrap();
        act(&db, &u[1], "addon.refund", json!({ "id": id, "reason": "It does not load at all." }), 200).unwrap();
        assert!(db.mk_timeouts(200 + ANSWER_DAYS * DAY - 1).unwrap().notes.is_empty());
        assert_eq!(db.mk_timeouts(200 + ANSWER_DAYS * DAY).unwrap().notes.len(), 2);
        let due = db.mk_due(200 + ANSWER_DAYS * DAY).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].2, 100);
        let plan = db.mk_settle_begin(due[0].0, due[0].1, due[0].2, 300).unwrap().unwrap();
        assert_eq!((plan.refund, plan.pay), (1000, 0));
        db.mk_settle_end("purchase", due[0].1, None, 301).unwrap();
        assert_eq!(db.mk_file(&u[1], "addon", id).unwrap_err().status, 403, "refunded in full: the addon goes back");
    }

    #[test]
    fn a_request_becomes_a_job_that_is_delivered_and_released() {
        let (db, u) = db("job");
        let (seller, buyer) = (&u[0], &u[1]);
        let rid = n(&act(&db, buyer, "request.save", json!({ "title": "A taxi job", "body": "Drive passengers around the city for fares.", "category": "script", "budget": 5000 }), 10).unwrap().reply, "id");
        assert!(act(&db, buyer, "apply", json!({ "request": rid, "price": 4000, "days": 7, "message": "I have built two of these before." }), 11).is_err(), "not your own");
        act(&db, seller, "apply", json!({ "request": rid, "price": 4000, "days": 7, "message": "I have built two of these before." }), 12).unwrap();
        let mut q = HashMap::new();
        q.insert("id".to_owned(), rid.to_string());
        assert_eq!(db.mk_read(None, "request", &q).unwrap()["applications"].as_array().unwrap().len(), 0, "applications are the asker's to read");
        let app = n(&db.mk_read(Some(buyer), "request", &q).unwrap()["applications"][0], "id");
        assert_eq!(act(&db, seller, "application.accept", json!({ "id": app }), 13).unwrap_err().status, 403);
        let done = act(&db, buyer, "application.accept", json!({ "id": app }), 13).unwrap();
        let job = n(&done.reply, "job");
        assert_eq!(done.checkout.unwrap().amount, 4000);
        // Never paid: the request opens again, and can be accepted again.
        db.mk_timeouts(13 + UNPAID_SECS).unwrap();
        assert_eq!(db.mk_read(None, "request", &q).unwrap()["request"]["state"], "open");
        let job2 = n(&act(&db, buyer, "application.accept", json!({ "id": app }), 20 + UNPAID_SECS).unwrap().reply, "job");
        assert_ne!(job, job2);
        let t = 30 + UNPAID_SECS;
        assert_eq!(db.mk_paid("job", job2, buyer.id, 4000, "cs_j", "pi_j", None, &RULES, t).unwrap().len(), 2);
        assert!(act(&db, buyer, "job.release", json!({ "id": job2 }), t).is_err(), "nothing delivered yet");
        assert!(db.mk_deliver(buyer, job2, &"b".repeat(64), 10, "taxi.zip", "", t).is_err());
        db.mk_deliver(seller, job2, &"b".repeat(64), 10, "taxi.zip", "Here it is.", t + 5).unwrap();
        assert_eq!(db.mk_file(buyer, "delivery", job2).unwrap().1, "taxi.zip");
        assert!(db.mk_file(&u[2], "delivery", job2).is_ok(), "staff can read a delivery");
        // A dispute stops the clock; withdrawn, it starts over.
        let did = n(&act(&db, buyer, "job.dispute", json!({ "id": job2, "reason": "It crashes on start." }), t + 6).unwrap().reply, "dispute");
        assert!(db.mk_due(t + 90 * DAY).unwrap().is_empty());
        act(&db, buyer, "dispute.withdraw", json!({ "id": did }), t + 7).unwrap();
        assert!(db.mk_due(t + 7 + RELEASE_DAYS * DAY - 1).unwrap().is_empty());
        assert_eq!(db.mk_due(t + 7 + RELEASE_DAYS * DAY).unwrap(), vec![("job", job2, 0)]);
        let (kind, id, percent) = act(&db, buyer, "job.release", json!({ "id": job2 }), t + 8).unwrap().settle.unwrap();
        let plan = db.mk_settle_begin(kind, id, percent, t + 8).unwrap().unwrap();
        assert_eq!((plan.refund, plan.pay, plan.payment.as_str()), (0, 3600, "pi_j"));
        db.mk_settle_end(kind, id, Some("tr_j"), t + 9).unwrap();
        assert_eq!(db.mk_read(None, "request", &q).unwrap()["request"]["state"], "done");
        act(&db, buyer, "job.review", json!({ "id": job2, "rating": 5, "body": "Fast." }), t + 10).unwrap();
        let mut c = HashMap::new();
        c.insert("id".to_owned(), seller.id.to_string());
        let page = db.mk_read(None, "creator", &c).unwrap();
        assert_eq!((page["jobs_done"].as_i64(), page["job_reviews"][0]["rating"].as_i64()), (Some(1), Some(5)));
        assert!(db.mk_read(Some(&u[2]), "staff", &HashMap::new()).unwrap()["stuck"].as_array().unwrap().is_empty());
    }

    #[test]
    fn a_chargeback_stops_the_payout() {
        let (db, u) = db("chargeback");
        let id = addon(&db, &u, 1000);
        db.mk_paid("addon", id, u[1].id, 1000, "cs_1", "pi_1", None, &RULES, 100).unwrap();
        assert!(db.mk_taken_back("pi_other", None, true, 150).unwrap().is_none());
        assert!(db.mk_taken_back("pi_1", None, true, 150).unwrap().unwrap().contains("chargeback"));
        assert!(db.mk_due(u64::MAX / 4).unwrap().is_empty());
        assert!(db.mk_file(&u[1], "addon", id).is_err());
    }

    #[test]
    fn addon_prices_stop_at_one_thousand_us_dollars() {
        let (db, u) = db("addon-limit");
        let mut draft = json!({ "title": "Game pack", "summary": "Eight game modes.", "category": "gamemode", "price": 100_000 });
        let saved = act(&db, &u[0], "addon.save", draft.clone(), 1).unwrap();
        draft["id"] = saved.reply["id"].clone();
        draft["price"] = json!(100_001);
        assert_eq!(act(&db, &u[0], "addon.save", draft, 2).unwrap_err().field, Some("price"));
    }

    #[test]
    fn nothing_costs_money_while_payments_are_off() {
        let (db, u) = db("off");
        let off = Rules::open(10, false);
        let v = json!({ "title": "Drift pack", "summary": "Ten tuned drift cars.", "description": "", "category": "vehicle", "price": 500 });
        assert_eq!(db.mk_tx(|| db.mk_act(&u[0], &off, "addon.save", &v, 1)).unwrap_err().field, Some("price"));
        let v = json!({ "title": "A taxi job", "body": "Drive passengers around the city for fares.", "category": "script", "budget": 500 });
        assert_eq!(db.mk_tx(|| db.mk_act(&u[1], &off, "request.save", &v, 1)).unwrap_err().field, Some("budget"));
    }
}

#[cfg(test)]
mod upload_tests {
    use super::*;

    #[test]
    fn a_full_disk_refuses_uploads_and_unapproved_files_make_room() {
        let dir = std::env::temp_dir().join(format!("gameroo-market-test-room-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir.join("accounts.db")).unwrap();
        let maker = db.create_user("Maker", "maker@example.com", "x", 1).unwrap();
        let boss = db.create_user("Warden", "warden@example.com", "x", 1).unwrap();
        db.set_role(boss.id, Role::Admin, 1).unwrap();
        let boss = db.user(boss.id).unwrap().unwrap();
        let rules = Rules { fee_percent: 10, paid: false, direct: false, crypto: false, crypto_payout: 2000, max_bytes: 1000, free: Some(10_000), reserve_bytes: 5_000 };
        db.mk_run("INSERT INTO mk_discord VALUES (?1, '10003', '', 0, 0, 1)", [boss.id]).unwrap();
        let save = |who: &User, title: &str| n(&db.mk_tx(|| db.mk_act(who, &rules, "addon.save", &json!({ "title": title, "summary": "Ten tuned drift cars.", "description": "", "category": "vehicle", "price": 0 }), 1)).unwrap().reply, "id");
        let (one, two, three) = (save(&maker, "One pack"), save(&maker, "Two pack"), save(&boss, "Staff pack"));
        // A creator's file has a size limit; staff's has none.
        assert_eq!(db.mk_admit(&maker, &rules, "version", one, 1001).unwrap_err().status, 413);
        assert!(db.mk_admit(&boss, &rules, "version", three, 4000).is_ok());
        assert_eq!(db.mk_admit(&maker, &rules, "version", three, 10).unwrap_err().status, 403, "not theirs");
        // Nobody's fits when it would eat into the reserve: 10,000 free, 5,000 kept free.
        assert_eq!(db.mk_admit(&boss, &rules, "version", three, 5001).unwrap_err().status, 507);
        // An upload under way counts for what it has still to send.
        let (up, old) = db.mk_upload_begin(&maker, &rules, "version", one, "one.zip", 900, &json!({ "version": "1.0" }), 5).unwrap();
        assert!(old.is_empty());
        assert_eq!(db.mk_room_needed(100, &rules), 100 + 900 + 5000);
        db.mk_upload_add(up, 400).unwrap();
        assert_eq!((db.mk_room_needed(100, &rules), n(&db.mk_upload(&maker, up).unwrap(), "received")), (100 + 500 + 5000, 400));
        assert!(db.mk_upload(&boss, up).is_err(), "an upload is its sender's");
        assert_eq!(db.mk_tx(|| db.mk_upload_begin(&maker, &rules, "version", two, "two.zip", 900, &json!({ "version": "bad version!" }), 6)).unwrap_err().field, Some("version"));
        // Starting again replaces the one under way.
        let (again, old) = db.mk_upload_begin(&maker, &rules, "version", one, "one.zip", 10, &json!({ "version": "1.0" }), 6).unwrap();
        assert_eq!(old, vec![up]);
        assert!(db.mk_uploads_stale(6 + UPLOAD_SECS - 1).unwrap().is_empty());
        assert_eq!(db.mk_uploads_stale(6 + UPLOAD_SECS).unwrap(), vec![again]);
        // Three versions: two waiting, one approved. Making room takes the biggest waiting one first, never the approved.
        let small = db.mk_new_version(&maker, one, "1.0", "", &"a".repeat(64), 300, "one.zip", 10).unwrap();
        let big = db.mk_new_version(&maker, two, "1.0", "", &"b".repeat(64), 900, "two.zip", 10).unwrap();
        let live = db.mk_new_version(&boss, three, "1.0", "", &"c".repeat(64), 4000, "three.zip", 10).unwrap();
        db.mk_tx(|| db.mk_act(&boss, &rules, "staff.version", &json!({ "id": live, "approve": true }), 11)).unwrap();
        assert_eq!(db.mk_used().unwrap().len(), 3);
        assert_eq!(db.mk_evict(500).unwrap().len(), 1);
        let state = |id: i64| db.mk_one("SELECT state FROM mk_versions WHERE id = ?1", [id]).unwrap().unwrap()["state"].as_str().unwrap().to_owned();
        assert_eq!((state(small).as_str(), state(big).as_str(), state(live).as_str()), ("pending", "expired", "live"));
        assert!(!db.mk_used().unwrap().contains(&"b".repeat(64)));
        assert_eq!(db.mk_evict(u64::MAX).unwrap().len(), 1, "all that wait, and nothing else");
        assert_eq!((state(small).as_str(), state(live).as_str()), ("expired", "live"));
        // The same file can come back under the same version number.
        assert!(db.mk_new_version(&maker, two, "1.0", "", &"b".repeat(64), 900, "two.zip", 20).is_ok());
    }

    #[test]
    fn scans_are_kept_by_file_and_asked_for_once() {
        let dir = std::env::temp_dir().join(format!("gameroo-market-test-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir.join("accounts.db")).unwrap();
        let maker = db.create_user("Maker", "maker@example.com", "x", 1).unwrap();
        let rules = Rules::open(10, false);
        let id = n(&db.mk_tx(|| db.mk_act(&maker, &rules, "addon.save", &json!({ "title": "One pack", "summary": "Ten tuned drift cars.", "description": "", "category": "vehicle", "price": 0 }), 1)).unwrap().reply, "id");
        let sha = "a".repeat(64);
        let ver = db.mk_new_version(&maker, id, "1.0", "", &sha, 300, "one.zip", 10).unwrap();
        assert_eq!(db.mk_scan_todo(5).unwrap(), vec![(sha.clone(), 300, None)]);
        db.mk_scan_set(&sha, "sent", Found::default(), Some(50), 50).unwrap();
        assert_eq!(db.mk_scan_todo(5).unwrap(), vec![(sha.clone(), 300, Some(50))]);
        db.mk_scan_set(&sha, "done", Found { malicious: 2, suspicious: 1, harmless: 0, undetected: 60 }, None, 90).unwrap();
        assert!(db.mk_scan_todo(5).unwrap().is_empty());
        // The file is removed and sent again: its scan is still there.
        db.mk_evict(u64::MAX).unwrap();
        db.mk_new_version(&maker, id, "1.0", "", &sha, 300, "one.zip", 100).unwrap();
        assert!(db.mk_scan_todo(5).unwrap().is_empty());
        db.mk_scan_forget(ver).unwrap();
        assert_eq!(db.mk_scan_todo(5).unwrap().len(), 1);
    }
}

#[cfg(test)]
mod staff_tests {
    use super::*;

    #[test]
    fn a_staff_listing_needs_no_payouts_and_its_payment_stays_with_the_hub() {
        let dir = std::env::temp_dir().join(format!("gameroo-market-test-house-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir.join("accounts.db")).unwrap();
        let (maker, buyer, boss) = (db.create_user("Maker", "maker@example.com", "x", 1).unwrap(), db.create_user("Buyer", "buyer@example.com", "x", 1).unwrap(), db.create_user("Warden", "warden@example.com", "x", 1).unwrap());
        db.set_role(boss.id, Role::Admin, 1).unwrap();
        let boss = db.user(boss.id).unwrap().unwrap();
        let rules = Rules { fee_percent: 20, paid: true, direct: false, crypto: false, crypto_payout: 2000, max_bytes: 1 << 40, free: None, reserve_bytes: 0 };
        let draft = json!({ "title": "House pack", "summary": "Ten tuned drift cars.", "description": "", "category": "vehicle", "price": 1000 });
        // A creator must set up payouts to charge; staff need not.
        assert_eq!(db.mk_tx(|| db.mk_act(&maker, &rules, "addon.save", &draft, 1)).unwrap_err().field, Some("price"));
        let id = n(&db.mk_tx(|| db.mk_act(&boss, &rules, "addon.save", &draft, 1)).unwrap().reply, "id");
        let ver = db.mk_new_version(&boss, id, "1.0", "", &"a".repeat(64), 100, "house.zip", 2).unwrap();
        assert_eq!(db.mk_tx(|| db.mk_act(&boss, &rules, "staff.version", &json!({ "id": ver, "approve": true }), 3)).unwrap_err().status, 409);
        db.mk_run("INSERT INTO mk_discord VALUES (?1, '10002', '', 0, 0, 1)", [boss.id]).unwrap();
        db.mk_tx(|| db.mk_act(&boss, &rules, "staff.version", &json!({ "id": ver, "approve": true }), 3)).unwrap();
        let notes = db.mk_paid("addon", id, buyer.id, 1000, "cs_1", "pi_1", None, &rules, 10).unwrap();
        assert!(notes[1].text.contains("stays in the hub's Stripe account"), "{}", notes[1].text);
        let row = db.mk_one("SELECT id, fee_percent FROM mk_purchases WHERE addon_id = ?1", [id]).unwrap().unwrap();
        assert_eq!(n(&row, "fee_percent"), 100);
        // Released: nothing is sent anywhere, and nothing waits on a payout account.
        let plan = db.mk_settle_begin("purchase", n(&row, "id"), 0, 20).unwrap().unwrap();
        assert_eq!((plan.refund, plan.pay), (0, 0));
        // A refund still gives the buyer everything back.
        assert_eq!(split(1000, 100, 100), (1000, 0, 0));
        // A creator's sale pays the configured fee.
        db.mk_set_account(maker.id, "acct_maker", 1).unwrap();
        db.mk_set_ready(maker.id, true, 1).unwrap();
        let theirs = n(&db.mk_tx(|| db.mk_act(&maker, &rules, "addon.save", &draft, 1)).unwrap().reply, "id");
        db.mk_paid("addon", theirs, buyer.id, 1000, "cs_2", "pi_2", None, &rules, 10).unwrap();
        assert_eq!(n(&db.mk_one("SELECT fee_percent FROM mk_purchases WHERE addon_id = ?1", [theirs]).unwrap().unwrap(), "fee_percent"), 20);
        assert_eq!(split(1000, 0, 20), (0, 200, 800));
    }
}
