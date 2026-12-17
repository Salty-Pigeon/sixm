//! The addons marketplace's store and rules (`crate::addons` is its HTTP
//! side). Everything is in the accounts database, in tables named `mk_*`:
//!
//! - **Addons**: a listing with versions (zip files). A version is public
//!   only once staff approved it. Free addons are "got" by a signed-in
//!   account; paid ones are bought through Stripe Checkout.
//! - **Requests**: someone asks for an addon and names a budget; creators
//!   apply with a price; the asker accepts one, which makes a **job**.
//! - **Money**: a payment is held by the hub's Stripe account. An addon's
//!   is released to its creator after [`REFUND_DAYS`]; a job's when the
//!   client releases it, or [`RELEASE_DAYS`] after delivery. The hub keeps
//!   `fee_percent` of what is released.
//! - **Disputes**: a buyer (inside the refund window) or a client (before
//!   release) opens one. The other side has [`ANSWER_DAYS`] to offer a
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

pub const CATEGORIES: &[&str] = &["gamemode", "map", "vehicle", "weapon", "script", "ui", "tool", "other"];
const DAY: u64 = 24 * 3600;
/// How long a buyer may ask for an addon's refund, and its payment is held.
pub const REFUND_DAYS: u64 = 7;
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
pub const MAX_ADDON_PRICE: i64 = 50_000;
pub const MAX_JOB_PRICE: i64 = 500_000;
pub const MAX_ADDONS: i64 = 20;
pub const MAX_VERSIONS: i64 = 50;
pub const MAX_SHOTS: usize = 5;
pub const MAX_OPEN_REQUESTS: i64 = 10;
pub const MAX_MESSAGES: i64 = 200;

/// What the hub's config says of money.
#[derive(Clone, Copy, Debug)]
pub struct Rules {
    pub fee_percent: i64,
    /// Whether anything may cost money.
    pub paid: bool,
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

    fn mk_run<P: Params>(&self, sql: &str, p: P) -> Result<usize, Fail> {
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

    /// The creator's row: `{stripe_account, ready, bio}`.
    pub fn mk_creator(&self, user: i64) -> Result<Value, Fail> {
        Ok(self.mk_one("SELECT stripe_account, ready, bio FROM mk_creators WHERE user_id = ?1", [user])?.unwrap_or_else(|| json!({ "stripe_account": null, "ready": 0, "bio": "" })))
    }

    fn mk_creator_row(&self, user: i64, at: u64) -> Result<(), Fail> {
        self.mk_run("INSERT OR IGNORE INTO mk_creators (user_id, updated) VALUES (?1, ?2)", params![user, at as i64]).map(drop)
    }

    pub fn mk_set_account(&self, user: i64, account: &str, at: u64) -> Result<(), Fail> {
        self.mk_creator_row(user, at)?;
        self.mk_run("UPDATE mk_creators SET stripe_account = ?2, ready = 0, updated = ?3 WHERE user_id = ?1", params![user, account, at as i64]).map(drop)
    }

    pub fn mk_set_ready(&self, user: i64, ready: bool, at: u64) -> Result<(), Fail> {
        self.mk_run("UPDATE mk_creators SET ready = ?2, updated = ?3 WHERE user_id = ?1", params![user, ready as i64, at as i64]).map(drop)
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
                if s(&a, "state") != "live" && !owner && !is_staff {
                    return Err(no(404, "No such addon."));
                }
                a["shots"] = serde_json::from_str(s(&a, "shots")).unwrap_or_else(|_| json!([]));
                let versions = self.mk_all(
                    "SELECT id, version, notes, size, name, state, note, created FROM mk_versions WHERE addon_id = ?1 AND (?2 = 1 OR state = 'live') ORDER BY id DESC",
                    params![id, (owner || is_staff) as i64],
                )?;
                let reviews = self.mk_all(
                    "SELECT r.user_id AS user, COALESCE(u.display_name, '(deleted)') AS by, r.rating, r.body, r.reply, r.created, r.updated FROM mk_reviews r LEFT JOIN users u ON u.id = r.user_id WHERE r.addon_id = ?1 ORDER BY r.updated DESC LIMIT 200",
                    [id],
                )?;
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
                let paid_out = self.mk_int("SELECT SUM((amount - refunded) * (100 - fee_percent) / 100) FROM mk_purchases WHERE seller_id = ?1 AND state IN ('released', 'split')", [uid])?
                    + self.mk_int("SELECT SUM((amount - refunded) * (100 - fee_percent) / 100) FROM mk_jobs WHERE creator_id = ?1 AND state IN ('released', 'split')", [uid])?;
                Ok(json!({
                    "id": uid,
                    "name": me.display_name,
                    "staff": is_staff,
                    "creator": { "account": !c["stripe_account"].is_null(), "ready": n(&c, "ready") > 0, "bio": s(&c, "bio"), "pending": pending, "paid_out": paid_out },
                    "addons": self.mk_all(&format!("SELECT l.*, (SELECT COUNT(*) FROM mk_versions v WHERE v.addon_id = l.id AND v.state = 'pending') AS pending FROM ({ADDON_LIST}) l WHERE l.creator = ?1 ORDER BY l.id DESC"), [uid])?,
                    "purchases": self.mk_all(
                        "SELECT b.id, b.addon_id, b.amount, b.refunded, b.state, b.created, b.release_at, a.title FROM mk_purchases b LEFT JOIN mk_addons a ON a.id = b.addon_id WHERE b.user_id = ?1 ORDER BY b.id DESC LIMIT 500",
                        [uid],
                    )?,
                    "sales": self.mk_all(
                        "SELECT b.id, b.addon_id, b.amount, b.refunded, b.fee_percent, b.state, b.created, b.release_at, a.title FROM mk_purchases b LEFT JOIN mk_addons a ON a.id = b.addon_id WHERE b.seller_id = ?1 AND b.amount > 0 ORDER BY b.id DESC LIMIT 500",
                        [uid],
                    )?,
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
                        "SELECT v.id, v.addon_id, v.version, v.notes, v.size, v.name, v.created, a.title, a.price, COALESCE(u.display_name, '(deleted)') AS by FROM mk_versions v JOIN mk_addons a ON a.id = v.addon_id LEFT JOIN users u ON u.id = a.user_id
                         WHERE v.state = 'pending' AND a.state != 'removed' ORDER BY v.id",
                        [],
                    )?,
                    "reports": self.mk_all(
                        "SELECT r.id, r.addon_id, r.reason, r.created, a.title, COALESCE(u.display_name, '(deleted)') AS by FROM mk_reports r LEFT JOIN mk_addons a ON a.id = r.addon_id LEFT JOIN users u ON u.id = r.user_id WHERE r.state = 'open' ORDER BY r.id",
                        [],
                    )?,
                    "disputes": self.mk_all(&format!("{DISPUTE} WHERE d.state != 'closed' ORDER BY (d.state = 'review') DESC, d.id"), [])?,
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
                if cost > 0 && !self.mk_ready(me.id)? {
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
                let state = if v["hidden"].as_bool() == Some(true) { "hidden" } else { "live" };
                self.mk_run("UPDATE mk_addons SET state = ?2, updated = ?3 WHERE id = ?1", params![id, state, now])?;
                ok(json!({ "ok": true, "state": state }))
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
                    return Ok(Done { checkout: Some(Checkout { kind: "addon", id, amount: cost, title: s(&a, "title").to_owned() }), ..Done::default() });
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
                    .ok_or_else(|| no(409, "There is no payment of yours for this addon inside its refund window."))?;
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
                if cost > 0 && !self.mk_ready(me.id)? {
                    return Err(Fail::new(400, Some("price"), "Set up payouts first (Account, Payouts), then you can apply for paid work."));
                }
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
                    params![n(&p, "request_id"), id, me.id, n(&p, "user_id"), cost, rules.fee_percent, state, now, (cost == 0).then_some(now)],
                )?;
                let job = self.mk_id();
                let mut done = Done { reply: json!({ "ok": true, "job": job }), ..Done::default() };
                if cost > 0 {
                    done.checkout = Some(Checkout { kind: "job", id: job, amount: cost, title: s(&p, "title").to_owned() });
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
                Ok(Done { checkout: Some(Checkout { kind: "job", id, amount: n(&j, "amount"), title: s(&j, "title").to_owned() }), ..Done::default() })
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
                    "live"
                };
                self.mk_run("UPDATE mk_addons SET state = ?2, note = ?3, updated = ?4 WHERE id = ?1", params![id, state, note, now])?;
                let mut done = Done { reply: json!({ "ok": true, "state": state }), ..Done::default() };
                if removed {
                    done.notes.push(Note { to: n(&a, "user_id"), subject: format!("\"{}\" was removed", s(&a, "title")), text: format!("Staff removed your addon \"{}\".\n\nThey wrote:\n{note}", s(&a, "title")) });
                }
                Ok(done)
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
        if version.is_empty() || version.len() > 20 || !version.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+')) {
            return Err(Fail::new(400, Some("version"), "A version like 1.0.0: letters, digits, dots and dashes, at most 20."));
        }
        if self.mk_int("SELECT COUNT(*) FROM mk_versions WHERE addon_id = ?1 AND version = ?2 AND state != 'rejected'", params![addon, version])? > 0 {
            return Err(Fail::new(409, Some("version"), "This addon has that version already: raise the number."));
        }
        if self.mk_int("SELECT COUNT(*) FROM mk_versions WHERE addon_id = ?1", [addon])? >= MAX_VERSIONS {
            return Err(no(409, "This addon has too many versions."));
        }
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

    // ---- money ----

    /// A checkout that Stripe says was paid, once per `checkout`.
    #[allow(clippy::too_many_arguments)]
    pub fn mk_paid(&self, kind: &str, id: i64, user: i64, amount: i64, checkout: &str, payment: &str, rules: &Rules, at: u64) -> Result<Vec<Note>, Fail> {
        let now = at as i64;
        if kind == "job" {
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
        let fresh = self.mk_run(
            "INSERT OR IGNORE INTO mk_purchases (addon_id, user_id, seller_id, amount, fee_percent, checkout, payment, state, created, release_at, updated) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'paid', ?8, ?9, ?8)",
            params![id, user, n(&a, "user_id"), amount, rules.fee_percent, checkout, payment, now, (at + REFUND_DAYS * DAY) as i64],
        )?;
        if fresh == 0 {
            return Ok(Vec::new());
        }
        self.mk_run("UPDATE mk_addons SET got = got + 1 WHERE id = ?1", [id])?;
        Ok(vec![
            Note { to: user, subject: format!("Your receipt: \"{}\"", s(&a, "title")), text: format!("You bought \"{}\" for {}. Download it from its page or from Account, Purchases.\n\nYou can ask for a refund within {REFUND_DAYS} days.\n\nReference: {payment}", s(&a, "title"), usd(amount)) },
            Note { to: n(&a, "user_id"), subject: format!("Sold: \"{}\"", s(&a, "title")), text: format!("Someone bought \"{}\" for {}. Your part is paid out after the {REFUND_DAYS}-day refund window.", s(&a, "title"), usd(amount)) },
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
    pub fn mk_taken_back(&self, payment: &str, chargeback: bool, at: u64) -> Result<Option<String>, Fail> {
        if payment.is_empty() {
            return Ok(None);
        }
        let state = if chargeback { "chargeback" } else { "refunded" };
        for (kind, table, open) in [("purchase", "mk_purchases", "('paid')"), ("job", "mk_jobs", "('working', 'delivered')")] {
            let Some(row) = self.mk_one(&format!("SELECT id, amount, state FROM {table} WHERE payment = ?1"), [payment])? else { continue };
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

    const RULES: Rules = Rules { fee_percent: 10, paid: true };

    fn db(name: &str) -> (Db, Vec<User>) {
        let dir = std::env::temp_dir().join(format!("gameroo-market-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir.join("accounts.db")).unwrap();
        let users = ["Maker", "Buyer", "Warden"].iter().map(|n| db.create_user(n, &format!("{}@example.com", n.to_lowercase()), "x", 1).unwrap()).collect::<Vec<_>>();
        db.set_role(users[2].id, Role::Admin, 1).unwrap();
        let staffer = db.user(users[2].id).unwrap().unwrap();
        db.mk_set_account(users[0].id, "acct_seller", 1).unwrap();
        db.mk_set_ready(users[0].id, true, 1).unwrap();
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
        assert!(db.mk_read(Some(&u[1]), "addon", &one).is_err());
    }

    #[test]
    fn a_paid_addon_is_held_then_paid_out() {
        let (db, u) = db("paid");
        assert_eq!(act(&db, &u[1], "addon.save", json!({ "title": "Mine", "summary": "No payouts set up.", "description": "", "category": "tool", "price": 500 }), 1).unwrap_err().field, Some("price"));
        let id = addon(&db, &u, 1000);
        let c = act(&db, &u[1], "addon.get", json!({ "id": id }), 20).unwrap().checkout.unwrap();
        assert_eq!((c.kind, c.id, c.amount), ("addon", id, 1000));
        assert_eq!(db.mk_paid("addon", id, u[1].id, 1000, "cs_1", "pi_1", &RULES, 100).unwrap().len(), 2);
        assert!(db.mk_paid("addon", id, u[1].id, 1000, "cs_1", "pi_1", &RULES, 101).unwrap().is_empty(), "told twice, taken once");
        assert!(db.mk_file(&u[1], "addon", id).is_ok());
        assert!(db.mk_due(100 + REFUND_DAYS * DAY - 1).unwrap().is_empty(), "held through the refund window");
        let due = db.mk_due(100 + REFUND_DAYS * DAY).unwrap();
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
        db.mk_paid("addon", id, u[1].id, 1000, "cs_1", "pi_1", &RULES, 100).unwrap();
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
        db.mk_paid("addon", id, u[1].id, 1000, "cs_1", "pi_1", &RULES, 100).unwrap();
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
        assert_eq!(db.mk_paid("job", job2, buyer.id, 4000, "cs_j", "pi_j", &RULES, t).unwrap().len(), 2);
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
        db.mk_paid("addon", id, u[1].id, 1000, "cs_1", "pi_1", &RULES, 100).unwrap();
        assert!(db.mk_taken_back("pi_other", true, 150).unwrap().is_none());
        assert!(db.mk_taken_back("pi_1", true, 150).unwrap().unwrap().contains("chargeback"));
        assert!(db.mk_due(u64::MAX / 4).unwrap().is_empty());
        assert!(db.mk_file(&u[1], "addon", id).is_err());
    }

    #[test]
    fn nothing_costs_money_while_payments_are_off() {
        let (db, u) = db("off");
        let off = Rules { fee_percent: 10, paid: false };
        let v = json!({ "title": "Drift pack", "summary": "Ten tuned drift cars.", "description": "", "category": "vehicle", "price": 500 });
        assert_eq!(db.mk_tx(|| db.mk_act(&u[0], &off, "addon.save", &v, 1)).unwrap_err().field, Some("price"));
        let v = json!({ "title": "A taxi job", "body": "Drive passengers around the city for fares.", "category": "script", "budget": 500 });
        assert_eq!(db.mk_tx(|| db.mk_act(&u[1], &off, "request.save", &v, 1)).unwrap_err().field, Some("budget"));
    }
}
