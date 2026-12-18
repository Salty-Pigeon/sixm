//! The addons marketplace over HTTP (GAMEROO-HUB.md, Addons). The store and
//! its rules are `crate::market`; this is the routes, the files, and Stripe.
//!
//!   GET  /addons, /addons.js          the site (also `/` on the `[addons]` host)
//!   GET  /v1/market/config            fee, categories, display rates
//!   GET  /v1/market/{what}?id=…       addons, addon, creator, requests, request,
//!                                     me, job, dispute, staff
//!   POST /v1/stripe/connect           Stripe's events from creators' accounts
//!   POST /v1/crypto/oxapay            OxaPay's callbacks (`crate::crypto`)
//!   POST /v1/market/{action}          a change (`Db::mk_act`), or payouts.connect,
//!                                     payouts.refresh, staff.tick
//!                                     upload.begin, upload.state, file.ticket,
//!                                     staff.rescan
//!   PUT  /v1/market/upload/{kind}     cover, shot (a picture)
//!   PUT  /v1/market/chunk/{upload}    the next piece of a zip (`upload.begin`)
//!   GET  /v1/market/file/{kind}/{id}  addon, version, delivery: for who may have it
//!   GET  /v1/market/dl/{sha}/{name}   a free, live addon's file: public and cacheable
//!   GET  /v1/market/img/{sha}         a cover or screenshot
//!
//! Money: the buyer pays the hub's own Stripe account through Checkout (the
//! same account and webhook as `crate::supporter`). When a payment is
//! released, the creator's part goes to their connected Stripe account as a
//! transfer, and the rest stays as the fee. Every Stripe call that moves
//! money carries an idempotency key made from the row's id, so a retry
//! never pays or refunds twice.
//!
//! Files: a zip comes in pieces straight onto the disk, so it can be any
//! size. Every version waits for staff, who see what VirusTotal makes of it.
//! The disk always keeps `reserve_gib` free: an upload that would cut into
//! that first takes the files of versions still waiting (their scans stay),
//! and is refused if that isn't enough. Approved files are never removed.

mod discord;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, Path as UrlPath, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{Html, IntoResponse, Response};
use serde_json::{Value, json};

use crate::accounts::{Fail, User, now};
use crate::auth::{Accounts, blocking, signed_in};
use crate::config::{Addons, Supporter};
use crate::market::{CATEGORIES, Checkout, Found, Note, Rules, SCAN_SECS, staff};
use crate::serve::{Class, Hub, error, read_body, reply, write_atomic};

/// The biggest cover or screenshot.
pub const MAX_IMAGE: usize = 2 << 20;
/// The biggest piece of a zip: small enough for any proxy in front.
pub const CHUNK: usize = 16 << 20;
/// VirusTotal takes files up to this, and up to `VT_PLAIN` without asking where to.
const VT_MAX: u64 = 650 << 20;
const VT_PLAIN: u64 = 32 << 20;
/// How long a download link works.
const TICKET_SECS: u64 = 60;
/// How long a cache in front may keep a free addon's file. Also how long a
/// file staff took down can still be had from that cache.
const PUBLIC_CACHE: &str = "public, max-age=14400";
const KIND_ADDON: &str = "gameroo-addon";
const KIND_JOB: &str = "gameroo-job";

pub struct Market {
    dir: PathBuf,
    /// Held while a finished upload gets its place and its row, and while
    /// files nothing names are removed: so neither sees the other half done.
    files: Mutex<()>,
    /// Download links handed out: who for, which file, until when.
    tickets: Mutex<HashMap<String, (i64, String, i64, u64)>>,
}

impl Market {
    pub fn open(data_dir: &Path) -> Result<Market, String> {
        let dir = data_dir.join("market");
        for sub in ["zip", "img", "part"] {
            let d = dir.join(sub);
            std::fs::create_dir_all(&d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        Ok(Market { dir, files: Mutex::new(()), tickets: Mutex::new(HashMap::new()) })
    }

    /// Where a file is kept: `sub` is `zip` or `img`, `sha` 64 hex digits.
    fn path(&self, sub: &str, sha: &str) -> PathBuf {
        self.dir.join(sub).join(sha)
    }

    /// Where an upload's pieces gather.
    fn part(&self, upload: i64) -> PathBuf {
        self.dir.join("part").join(upload.to_string())
    }
}

/// Bytes free on the disk `path` is on. None where that can't be told.
#[cfg(unix)]
fn free_bytes(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut st = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `c` is a NUL-terminated path and `st` is room for one statvfs,
    // which the call fills in when it returns 0.
    let st = unsafe {
        if libc::statvfs(c.as_ptr(), st.as_mut_ptr()) != 0 {
            return None;
        }
        st.assume_init()
    };
    Some((st.f_bavail as u64).saturating_mul(st.f_frsize as u64))
}

#[cfg(not(unix))]
fn free_bytes(_: &Path) -> Option<u64> {
    None
}

fn market(hub: &Hub) -> Result<(&Market, &Addons), Response> {
    match (&hub.market, &hub.config.addons) {
        (Some(m), Some(a)) => Ok((m, a)),
        _ => Err(error(StatusCode::NOT_FOUND, "this hub has no addons marketplace")),
    }
}

pub(crate) fn rules(hub: &Hub) -> Rules {
    let a = hub.config.addons.as_ref();
    Rules {
        fee_percent: a.map_or(0, |a| a.fee_percent as i64),
        paid: a.is_some_and(|a| a.paid) && hub.config.supporter.is_some(),
        direct: a.is_some_and(|a| a.stripe_connect_secret.is_some()),
        crypto: a.is_some_and(|a| a.oxapay_merchant_key.is_some()),
        crypto_payout: a.map_or(2000, |a| a.crypto_payout_usd as i64 * 100),
        max_bytes: a.map_or(0, |a| a.max_file_mib << 20),
        free: hub.market.as_ref().and_then(|m| free_bytes(&m.dir)),
        reserve_bytes: a.map_or(0, |a| a.reserve_gib << 30),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex(ring::digest::digest(&ring::digest::SHA256, bytes).as_ref())
}

/// The address's `?a=b&c=d`, decoded.
fn query(uri: &Uri) -> HashMap<String, String> {
    fn decode(s: &str) -> String {
        let b = s.as_bytes();
        let mut out = Vec::with_capacity(b.len());
        let mut i = 0;
        while i < b.len() {
            match b[i] {
                b'+' => out.push(b' '),
                b'%' => match s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    Some(v) => {
                        out.push(v);
                        i += 2;
                    }
                    None => out.push(b'%'),
                },
                c => out.push(c),
            }
            i += 1;
        }
        String::from_utf8_lossy(&out).into_owned()
    }
    uri.query().unwrap_or_default().split('&').filter_map(|p| p.split_once('=')).map(|(k, v)| (decode(k), decode(v))).collect()
}

/// What kind of picture `bytes` is, by how it starts.
fn image_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        Some("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// A file name people may be handed: `[A-Za-z0-9._-]`, ending `.zip`.
fn zip_name(name: &str) -> Option<String> {
    let clean: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '-' }).collect();
    let clean = clean.trim_matches(|c| c == '.' || c == '-').to_owned();
    (clean.len() >= 5 && clean.len() <= 64 && clean.to_ascii_lowercase().ends_with(".zip")).then_some(clean)
}

// ---- Stripe ----

/// One call to Stripe's API: its answer. `form` given: a POST. The key is a
/// secret, so errors say only what Stripe answered.
fn stripe(s: &Supporter, path: &str, form: Option<&[(&str, String)]>, idempotency: Option<&str>) -> Result<Value, String> {
    stripe_on(s, None, path, form, idempotency)
}

/// The same, on a creator's own Stripe account when `account` is given.
fn stripe_on(s: &Supporter, account: Option<&str>, path: &str, form: Option<&[(&str, String)]>, idempotency: Option<&str>) -> Result<Value, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(25))).http_status_as_error(false).build().into();
    let url = format!("{}{path}", s.stripe_api);
    let auth = format!("Bearer {}", s.stripe_secret_key);
    let res = match form {
        Some(fields) => {
            let body = fields.iter().map(|(k, v)| format!("{}={}", crate::supporter::form_escape(k), crate::supporter::form_escape(v))).collect::<Vec<_>>().join("&");
            let mut req = agent.post(&url).header("Authorization", &auth).header("Content-Type", "application/x-www-form-urlencoded");
            if let Some(key) = idempotency {
                req = req.header("Idempotency-Key", key);
            }
            if let Some(account) = account {
                req = req.header("Stripe-Account", account);
            }
            req.send(body.as_bytes())
        }
        None => {
            let mut req = agent.get(&url).header("Authorization", &auth);
            if let Some(account) = account {
                req = req.header("Stripe-Account", account);
            }
            req.call()
        }
    };
    let mut res = match res {
        Ok(r) => r,
        Err(ureq::Error::Timeout(_)) => return Err("Stripe timed out".into()),
        Err(_) => return Err("Stripe could not be reached".into()),
    };
    let status = res.status();
    let bytes = res.body_mut().with_config().limit(1 << 20).read_to_vec().unwrap_or_default();
    let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    if !status.is_success() {
        return Err(format!("Stripe answered {status}: {}", v["error"]["message"].as_str().unwrap_or_default()));
    }
    Ok(v)
}

fn supporter(hub: &Hub) -> Result<&Supporter, Fail> {
    hub.config.supporter.as_ref().ok_or_else(|| Fail::new(409, None, "Payments aren't open yet."))
}

fn gateway(what: &str, e: String) -> Fail {
    eprintln!("market: {what}: {e}");
    Fail::new(502, None, "The payment service can't be reached right now: try again in a minute.")
}

/// The Stripe page where `me` pays for `c`.
fn checkout(hub: &Hub, me: &User, c: &Checkout) -> Result<String, Fail> {
    let (s, a) = (supporter(hub)?, hub.config.addons.as_ref().ok_or_else(|| Fail::new(404, None, "no marketplace"))?);
    let (kind, back, what) = if c.kind == "job" { (KIND_JOB, format!("{}/#/job/{}", a.public_url, c.id), "Job") } else { (KIND_ADDON, format!("{}/#/addon/{}", a.public_url, c.id), "Addon") };
    let mut fields = vec![
        ("mode", "payment".to_owned()),
        ("success_url", format!("{back}/paid")),
        ("cancel_url", back),
        ("client_reference_id", me.id.to_string()),
        ("line_items[0][quantity]", "1".into()),
        ("line_items[0][price_data][currency]", "usd".into()),
        ("line_items[0][price_data][unit_amount]", c.amount.to_string()),
        ("line_items[0][price_data][product_data][name]", format!("{what}: {}", c.title)),
        ("metadata[kind]", kind.into()),
        ("metadata[user]", me.id.to_string()),
        ("metadata[ref]", c.id.to_string()),
        ("metadata[amount]", c.amount.to_string()),
        ("payment_intent_data[metadata][kind]", kind.into()),
    ];
    // On the creator's account the hub's part is Stripe's application fee;
    // on the hub's, the creator's part is transferred later.
    match &c.account {
        Some(_) if c.fee > 0 => fields.push(("payment_intent_data[application_fee_amount]", c.fee.to_string())),
        Some(_) => {}
        None => fields.push(("payment_intent_data[transfer_group]", format!("mk-{}-{}", c.kind, c.id))),
    }
    let v = stripe_on(s, c.account.as_deref(), "/v1/checkout/sessions", Some(&fields), None).map_err(|e| gateway("checkout", e))?;
    match v["url"].as_str() {
        Some(url) if url.starts_with("https://") && url.len() <= 4096 => Ok(url.to_owned()),
        _ => Err(gateway("checkout", "no page given".into())),
    }
}

/// A checkout Stripe says was paid (from `crate::supporter::webhook`, or
/// from [`connect_webhook`] with the creator's `account` it was paid on):
/// taken in if it is the marketplace's.
pub(crate) fn paid(hub: &Hub, session: &Value, account: Option<&str>) -> Result<(), Fail> {
    let text = |k: &str| session[k].as_str().unwrap_or_default();
    let meta = |k: &str| session["metadata"][k].as_str().unwrap_or_default();
    let kind = match meta("kind") {
        KIND_ADDON => "addon",
        KIND_JOB => "job",
        _ => return Ok(()),
    };
    if text("payment_status") != "paid" || hub.market.is_none() {
        return Ok(());
    }
    let (checkout, payment) = (text("id"), text("payment_intent"));
    let total = session["amount_total"].as_i64().unwrap_or(0);
    let (Ok(user), Ok(id), Ok(amount)) = (meta("user").parse::<i64>(), meta("ref").parse::<i64>(), meta("amount").parse::<i64>()) else {
        eprintln!("market: checkout {checkout} paid, but its metadata can't be read: refund it by hand");
        return Ok(());
    };
    if checkout.is_empty() || payment.is_empty() || text("currency") != "usd" || amount <= 0 || total < amount {
        eprintln!("market: checkout {checkout} paid {total} {}, which isn't the price ({amount} usd): refund it by hand", text("currency"));
        return Ok(());
    }
    let a = hub.accounts.as_ref().ok_or_else(|| Fail::new(404, None, "accounts are off on this hub"))?;
    let rules = rules(hub);
    match a.db(|db| db.mk_tx(|| db.mk_paid(kind, id, user, amount, checkout, payment, account, &rules, now()))) {
        Ok(notes) => {
            if !notes.is_empty() {
                println!("market: account {user} paid {amount} usd for {kind} {id} (checkout {checkout}{})", if account.is_some() { ", on the creator's Stripe account" } else { "" });
            }
            let sold = !notes.is_empty();
            send(hub, a, notes);
            // An addon's sale is paid out at once. If Stripe fails here, `tick` tries again.
            if sold && kind == "addon" {
                for (kind, id, percent) in a.db(|db| db.mk_due(now())).unwrap_or_default() {
                    if let Err(e) = settle(hub, a, kind, id, percent) {
                        eprintln!("market: {kind} {id} isn't settled yet: {e}");
                    }
                }
            }
            Ok(())
        }
        Err(e) if e.status == 404 => {
            eprintln!("market: checkout {checkout} paid for {kind} {id}, which is gone: refund it by hand");
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// A payment charged back, or refunded from Stripe's own pages (`account`:
/// on that creator's account). Whether it was one of the marketplace's.
pub(crate) fn taken_back(hub: &Hub, payment: &str, account: Option<&str>, chargeback: bool) -> Result<bool, Fail> {
    if hub.market.is_none() {
        return Ok(false);
    }
    let a = hub.accounts.as_ref().ok_or_else(|| Fail::new(404, None, "accounts are off on this hub"))?;
    let what = a.db(|db| db.mk_tx(|| db.mk_taken_back(payment, account, chargeback, now())))?;
    if let Some(what) = &what {
        println!("market: {what}");
    }
    Ok(what.is_some())
}

/// What Stripe says an account can do: be paid by the hub, and take payments.
fn can(account: &Value) -> (bool, bool) {
    let active = |k: &str| account["capabilities"][k].as_str() == Some("active");
    (active("transfers") && account["payouts_enabled"].as_bool() == Some(true), active("card_payments") && account["charges_enabled"].as_bool() == Some(true))
}

/// Stripe's events from the creators' own accounts: an addon paid for
/// there, refunded there or charged back, and what an account can do.
pub async fn connect_webhook(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, body: Bytes) -> Response {
    if let Err(r) = hub.admit(peer, &headers, Class::Webhook) {
        return r;
    }
    let Some(secret) = hub.config.addons.as_ref().and_then(|a| a.stripe_connect_secret.clone()) else { return error(StatusCode::NOT_FOUND, "not found") };
    let signature = headers.get("stripe-signature").and_then(|v| v.to_str().ok()).unwrap_or_default();
    if !crate::supporter::signed(&secret, signature, &body, now()) {
        return error(StatusCode::BAD_REQUEST, "the signature is wrong");
    }
    let Ok(event) = serde_json::from_slice::<Value>(&body) else { return error(StatusCode::BAD_REQUEST, "the event isn't JSON") };
    let hub2 = hub.clone();
    let done = blocking(&hub, move |a| {
        let object = &event["data"]["object"];
        let Some(account) = event["account"].as_str().filter(|a| a.starts_with("acct_")) else { return Ok(()) };
        let payment = object["payment_intent"].as_str().unwrap_or_default();
        match event["type"].as_str().unwrap_or_default() {
            "checkout.session.completed" | "checkout.session.async_payment_succeeded" => paid(&hub2, object, Some(account)),
            "charge.refunded" if object["refunded"].as_bool() == Some(true) => {
                // The buyer has all of it back, so the hub gives its fee back to the creator.
                if taken_back(&hub2, payment, Some(account), false)?
                    && let (Some(fee), Some(s)) = (object["application_fee"].as_str(), &hub2.config.supporter)
                    && let Err(e) = stripe(s, &format!("/v1/application_fees/{}/refunds", crate::supporter::form_escape(fee)), Some(&[]), Some(&format!("mk-fee-{fee}")))
                {
                    eprintln!("market: the fee {fee} of a refunded payment wasn't given back: {e}");
                }
                Ok(())
            }
            "charge.dispute.created" => taken_back(&hub2, payment, Some(account), true).map(drop),
            "account.updated" => {
                let (ready, sells) = can(object);
                if a.db(|db| db.mk_account_status(account, ready, sells, now()))? {
                    println!("market: Stripe account {account}: paid by the hub {ready}, takes payments {sells}");
                }
                Ok(())
            }
            _ => Ok(()),
        }
    })
    .await;
    match done {
        Ok(()) => reply(StatusCode::OK, json!({ "ok": true })),
        Err(r) => r,
    }
}

/// Settles a payment with `percent` of it refunded: Stripe refunds and pays
/// out, then the store says so. An error leaves it `settling`, to be tried
/// again by [`tick`].
fn settle(hub: &Hub, a: &Accounts, kind: &'static str, id: i64, percent: i64) -> Result<(), String> {
    let Some(plan) = a.db(|db| db.mk_settle_begin(kind, id, percent, now())).map_err(|e| e.message)? else { return Ok(()) };
    let mut transfer = None;
    if plan.refund > 0 || plan.pay > 0 {
        let s = hub.config.supporter.as_ref().ok_or("no [supporter] table: Stripe isn't set up")?;
        if plan.payment.is_empty() {
            return Err("it has no payment".into());
        }
        if plan.refund > 0 {
            let fields = [("payment_intent", plan.payment.clone()), ("amount", plan.refund.to_string()), ("metadata[market]", format!("{kind}-{id}"))];
            stripe(s, "/v1/refunds", Some(&fields), Some(&format!("mk-{kind}-{id}-refund")))?;
        }
        if plan.pay > 0 {
            let dest = plan.dest.clone().ok_or("the creator's payouts aren't set up")?;
            let intent = stripe(s, &format!("/v1/payment_intents/{}", crate::supporter::form_escape(&plan.payment)), None, None)?;
            let charge = intent["latest_charge"].as_str().ok_or("the payment has no charge")?.to_owned();
            let fields = [
                ("amount", plan.pay.to_string()),
                ("currency", "usd".to_owned()),
                ("destination", dest),
                ("source_transaction", charge),
                ("transfer_group", format!("mk-{kind}-{id}")),
                ("metadata[market]", format!("{kind}-{id}")),
            ];
            let done = stripe(s, "/v1/transfers", Some(&fields), Some(&format!("mk-{kind}-{id}-pay")))?;
            transfer = done["id"].as_str().map(str::to_owned);
        }
    }
    let notes = a.db(|db| db.mk_tx(|| db.mk_settle_end(kind, id, transfer.as_deref(), now()))).map_err(|e| e.message)?;
    println!("market: {kind} {id} settled: {} refunded, {} paid out", plan.refund, plan.pay);
    send(hub, a, notes);
    Ok(())
}

/// What time brings: disputes and offers nobody answered, jobs never paid
/// for, and payments due to be released. Run every few minutes.
pub fn tick(hub: &Hub) {
    let (Some(a), Some(_)) = (&hub.accounts, &hub.market) else { return };
    match a.db(|db| db.mk_tx(|| db.mk_timeouts(now()))) {
        Ok(done) => send(hub, a, done.notes),
        Err(e) => eprintln!("market: {e}"),
    }
    for (kind, id, percent) in a.db(|db| db.mk_due(now())).unwrap_or_default() {
        if let Err(e) = settle(hub, a, kind, id, percent) {
            eprintln!("market: {kind} {id} isn't settled yet: {e}");
        }
    }
    crate::crypto::payouts(hub, a);
    tidy(hub, a);
    scan(hub, a);
}

// ---- files ----

/// Removes the zips nothing names any more (versions rejected, replaced or
/// that made room), and what is left of uploads that never finished.
fn tidy(hub: &Hub, a: &Accounts) {
    let Some(m) = &hub.market else { return };
    for id in a.db(|db| db.mk_uploads_stale(now())).unwrap_or_default() {
        let _ = std::fs::remove_file(m.part(id));
    }
    sweep(m, a);
    let old = std::time::SystemTime::now() - Duration::from_secs(2 * crate::market::UPLOAD_SECS);
    for e in std::fs::read_dir(m.dir.join("part")).into_iter().flatten().flatten() {
        if e.metadata().and_then(|d| d.modified()).is_ok_and(|t| t < old) {
            let _ = std::fs::remove_file(e.path());
        }
    }
    m.tickets.lock().unwrap().retain(|_, t| t.3 > now());
}

/// Removes every zip no version or job names.
fn sweep(m: &Market, a: &Accounts) {
    let _held = m.files.lock().unwrap();
    let Ok(used) = a.db(|db| db.mk_used()) else { return };
    for e in std::fs::read_dir(m.dir.join("zip")).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !used.contains(&name) && std::fs::remove_file(e.path()).is_ok() {
            println!("market: removed the file {name}: nothing names it any more");
        }
    }
}

/// `upload.begin`: a zip is about to be sent in pieces. `{kind, id, name,
/// size}` and what goes with it (`version` and `notes`, or `note`).
fn begin(hub: &Hub, a: &Accounts, me: &User, v: &Value) -> Result<Value, Fail> {
    let m = hub.market.as_ref().ok_or_else(|| Fail::new(404, None, "no marketplace"))?;
    let text = |k: &str| v[k].as_str().unwrap_or_default();
    let (kind, id, size) = (text("kind"), v["id"].as_i64().unwrap_or(0), v["size"].as_u64().unwrap_or(0));
    if !matches!(kind, "version" | "delivery") {
        return Err(Fail::new(404, None, "no such upload"));
    }
    let name = zip_name(text("name")).ok_or_else(|| Fail::new(400, Some("file"), "Upload a .zip file."))?;
    let meta = json!({ "version": text("version"), "notes": text("notes"), "note": text("note") });
    let mut rules = rules(hub);
    // Whether they may at all, before anything makes way for it.
    a.db(|db| db.mk_admit(me, &Rules { free: None, ..rules }, kind, id, size))?;
    let notes = a.db(|db| db.mk_tx(|| db.mk_make_room(size, &rules)))?;
    if !notes.is_empty() {
        sweep(m, a);
        rules.free = free_bytes(&m.dir);
        send(hub, a, notes);
    }
    let (upload, old) = a.db(|db| db.mk_tx(|| db.mk_upload_begin(me, &rules, kind, id, &name, size, &meta, now())))?;
    for o in old {
        let _ = std::fs::remove_file(m.part(o));
    }
    let _ = std::fs::remove_file(m.part(upload));
    Ok(json!({ "upload": upload, "chunk": CHUNK }))
}

/// The next piece of upload `id`, which starts at byte `at` of the file.
/// The last piece finishes it.
fn piece(hub: &Hub, a: &Accounts, me: &User, id: i64, at: u64, bytes: &[u8]) -> Result<Value, Fail> {
    let m = hub.market.as_ref().ok_or_else(|| Fail::new(404, None, "no marketplace"))?;
    let part = m.part(id);
    let lost = |e: std::io::Error| {
        eprintln!("market: could not keep a piece of upload {id}: {e}");
        Fail::new(500, None, "The file could not be kept: try again later.")
    };
    // One piece at a time: the store is held while it is written.
    let (up, got) = a.db(|db| {
        let up = db.mk_upload(me, id)?;
        let (size, got) = (up["size"].as_u64().unwrap_or(0), up["received"].as_u64().unwrap_or(0));
        if at != got || got + bytes.len() as u64 > size {
            return Err(Fail::new(416, None, "That piece doesn't follow the last one."));
        }
        if at == 0 && !bytes.starts_with(b"PK") {
            db.mk_upload_end(id)?;
            return Err(Fail::new(400, Some("file"), "That isn't a zip file."));
        }
        if !bytes.is_empty() {
            let mut f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&part).map_err(lost)?;
            // What a piece that failed half way left is written over.
            f.set_len(got).and_then(|()| f.seek(SeekFrom::Start(got))).and_then(|_| f.write_all(bytes)).map_err(lost)?;
            db.mk_upload_add(id, bytes.len() as u64)?;
        }
        Ok((up, got + bytes.len() as u64))
    })?;
    let size = up["size"].as_u64().unwrap_or(0);
    if got < size {
        return Ok(json!({ "received": got }));
    }
    let done = finish(hub, a, m, me, &up, &part);
    if done.is_err() {
        let _ = a.db(|db| db.mk_upload_end(id));
        let _ = std::fs::remove_file(&part);
    }
    done
}

/// The sha256 of the file at `path`, when it is `size` bytes of zip.
fn zip_sha(path: &Path, size: u64) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    let (mut buf, mut len) = (vec![0u8; 1 << 20], 0u64);
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        if len == 0 && !buf[..n].starts_with(b"PK") {
            return None;
        }
        ctx.update(&buf[..n]);
        len += n as u64;
    }
    (len == size && len >= 22).then(|| hex(ctx.finish().as_ref()))
}

/// An upload is all here: it becomes a version or a delivery.
fn finish(hub: &Hub, a: &Accounts, m: &Market, me: &User, up: &Value, part: &Path) -> Result<Value, Fail> {
    let text = |k: &str| up[k].as_str().unwrap_or_default();
    let (id, to, size) = (up["id"].as_i64().unwrap_or(0), up["ref_id"].as_i64().unwrap_or(0), up["size"].as_u64().unwrap_or(0));
    let meta: Value = serde_json::from_str(text("meta")).unwrap_or(Value::Null);
    let said = |k: &str| meta[k].as_str().unwrap_or_default();
    let sha = zip_sha(part, size).ok_or_else(|| Fail::new(400, Some("file"), "That isn't a zip file."))?;
    let _held = m.files.lock().unwrap();
    let path = m.path("zip", &sha);
    let kept = if path.exists() { std::fs::remove_file(part) } else { std::fs::rename(part, &path) };
    if let Err(e) = kept {
        eprintln!("market: could not keep upload {id}: {e}");
        return Err(Fail::new(500, None, "The file could not be kept: try again later."));
    }
    let at = now();
    if text("kind") == "version" {
        let ver = a.db(|db| db.mk_tx(|| db.mk_upload_end(id).and_then(|()| db.mk_new_version(me, to, said("version"), said("notes"), &sha, size, text("name"), at))))?;
        println!("market: account {} uploaded version {ver} of addon {to} ({size} bytes)", me.id);
        Ok(json!({ "done": true, "received": size, "version": ver }))
    } else {
        let notes = a.db(|db| db.mk_tx(|| db.mk_upload_end(id).and_then(|()| db.mk_deliver(me, to, &sha, size, text("name"), said("note"), at))))?;
        send(hub, a, notes);
        Ok(json!({ "done": true, "received": size }))
    }
}

/// `file.ticket`: a link that downloads a file for a minute, so the browser
/// saves it itself however big it is.
fn ticket(hub: &Hub, a: &Accounts, me: &User, v: &Value) -> Result<Value, Fail> {
    let m = hub.market.as_ref().ok_or_else(|| Fail::new(404, None, "no marketplace"))?;
    let (kind, id) = (v["kind"].as_str().unwrap_or_default().to_owned(), v["id"].as_i64().unwrap_or(0));
    let (sha, _) = a.db(|db| db.mk_file(me, &kind, id))?;
    if !m.path("zip", &sha).exists() {
        return Err(Fail::new(404, None, "No such file."));
    }
    // A free addon's file is the same for everyone: its public address, which a cache in front can serve.
    if kind == "addon"
        && let Some(name) = a.db(|db| db.mk_public_file(&sha))?
    {
        return Ok(json!({ "url": format!("/v1/market/dl/{sha}/{name}") }));
    }
    let t = hex(&crate::accounts::random::<24>().map_err(|_| Fail::new(500, None, "Try again later."))?);
    let mut all = m.tickets.lock().unwrap();
    all.retain(|_, t| t.3 > now());
    all.insert(t.clone(), (me.id, kind, id, now() + TICKET_SECS));
    Ok(json!({ "ticket": t }))
}

// ---- virus scans ----

/// One answer from VirusTotal's API. The key is a secret, so errors say
/// only what was answered.
fn vt_read(res: Result<axum::http::Response<ureq::Body>, ureq::Error>) -> Result<(u16, Value), String> {
    let mut res = match res {
        Ok(r) => r,
        Err(ureq::Error::Timeout(_)) => return Err("VirusTotal timed out".into()),
        Err(_) => return Err("VirusTotal could not be reached".into()),
    };
    let bytes = res.body_mut().with_config().limit(4 << 20).read_to_vec().unwrap_or_default();
    Ok((res.status().as_u16(), serde_json::from_slice(&bytes).unwrap_or(Value::Null)))
}

fn vt_agent(secs: u64) -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(secs))).http_status_as_error(false).build().into()
}

/// What VirusTotal knows of the file `sha`. None: nothing yet.
fn vt_look(site: &Addons, key: &str, sha: &str) -> Result<Option<Found>, String> {
    let (status, v) = vt_read(vt_agent(25).get(format!("{}/files/{sha}", site.virustotal_api)).header("x-apikey", key).call())?;
    match status {
        200 => {
            let n = |k: &str| v["data"]["attributes"]["last_analysis_stats"][k].as_i64().unwrap_or(0);
            let found = Found { malicious: n("malicious"), suspicious: n("suspicious"), harmless: n("harmless"), undetected: n("undetected") };
            // A file it was just handed is known before any scanner has answered.
            Ok((found.malicious + found.suspicious + found.harmless + found.undetected > 0).then_some(found))
        }
        404 => Ok(None),
        s => Err(format!("VirusTotal answered {s}")),
    }
}

/// Hands VirusTotal the file at `path` to scan.
fn vt_send(site: &Addons, key: &str, path: &Path, sha: &str, size: u64) -> Result<(), String> {
    let url = if size <= VT_PLAIN {
        format!("{}/files", site.virustotal_api)
    } else {
        // Big files go to an address it gives out for the one upload.
        let (status, v) = vt_read(vt_agent(25).get(format!("{}/files/upload_url", site.virustotal_api)).header("x-apikey", key).call())?;
        match v["data"].as_str() {
            Some(u) if status == 200 && (u.starts_with("https://") || u.starts_with(&site.virustotal_api)) => u.to_owned(),
            _ => return Err(format!("VirusTotal answered {status} when asked where to send a big file")),
        }
    };
    let file = std::fs::File::open(path).map_err(|e| format!("the file can't be read: {e}"))?;
    // The file goes under its sha256, not the name its creator gave it.
    let mark = format!("gameroo-{}", &sha[..32]);
    let head = format!("--{mark}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{sha}.zip\"\r\nContent-Type: application/zip\r\n\r\n");
    let tail = format!("\r\n--{mark}--\r\n");
    let len = head.len() as u64 + size + tail.len() as u64;
    let body = std::io::Cursor::new(head.into_bytes()).chain(file.take(size)).chain(std::io::Cursor::new(tail.into_bytes()));
    // Time for a slow line: a megabyte every four seconds at worst.
    let res = vt_agent(120 + size / (256 << 10))
        .post(&url)
        .header("x-apikey", key)
        .header("Content-Type", format!("multipart/form-data; boundary={mark}"))
        .header("Content-Length", len.to_string())
        .send(ureq::SendBody::from_owned_reader(body));
    match vt_read(res)? {
        (200, _) => Ok(()),
        (s, _) => Err(format!("VirusTotal answered {s} to the file")),
    }
}

/// Asks VirusTotal about the versions waiting for staff: a file it knows
/// gets its result, one it doesn't is sent to it and asked about again
/// later. A few at a time: its free API answers four requests a minute.
fn scan(hub: &Hub, a: &Accounts) {
    let (Some(m), Some(site)) = (&hub.market, &hub.config.addons) else { return };
    let Some(key) = &site.virustotal_key else { return };
    for (sha, size, sent) in a.db(|db| db.mk_scan_todo(2)).unwrap_or_default() {
        let at = now();
        let set = |state: &str, found: Found, sent: Option<u64>| {
            if let Err(e) = a.db(|db| db.mk_scan_set(&sha, state, found, sent, at)) {
                eprintln!("market: scan: {e}");
            }
        };
        match vt_look(site, key, &sha) {
            Ok(Some(found)) => {
                println!("market: the scan of {sha} is in: {} of {} call it bad", found.malicious + found.suspicious, found.malicious + found.suspicious + found.harmless + found.undetected);
                set("done", found, None);
            }
            Ok(None) => match sent {
                Some(t) if at > t + SCAN_SECS => set("failed", Found::default(), None),
                Some(_) => {}
                None if size > VT_MAX => set("toobig", Found::default(), None),
                None => match vt_send(site, key, &m.path("zip", &sha), &sha, size) {
                    Ok(()) => set("sent", Found::default(), Some(at)),
                    Err(e) => eprintln!("market: the file {sha} wasn't sent to be scanned: {e}"),
                },
            },
            Err(e) => {
                // Out of requests, most likely: the next round asks again.
                eprintln!("market: scan: {e}");
                break;
            }
        }
    }
}

/// Emails what happened to who it concerns, when the hub sends email.
pub(crate) fn send(hub: &Hub, a: &Accounts, notes: Vec<Note>) {
    let (Some(mail), Some(site)) = (&hub.config.email, &hub.config.addons) else { return };
    for note in notes {
        let Ok(Some(u)) = a.db(|db| db.user(note.to)) else { continue };
        if u.disabled {
            continue;
        }
        let text = format!("Hi {},\n\n{}\n\n{}\n", u.display_name, note.text, site.public_url);
        crate::mail::send_later(mail, crate::mail::Message { to: u.email, subject: format!("{} Addons: {}", hub.config.name, note.subject), text, what: format!("a marketplace note to account {}", note.to) });
    }
}

/// `payouts.connect`: the Stripe page where the creator sets up (or
/// finishes setting up) the account they are paid to.
fn connect(hub: &Hub, a: &Accounts, me: &User) -> Result<Value, Fail> {
    let (s, site) = (supporter(hub)?, hub.config.addons.as_ref().ok_or_else(|| Fail::new(404, None, "no marketplace"))?);
    if !site.paid {
        return Err(Fail::new(409, None, "Payments aren't open yet."));
    }
    let mut account = a.db(|db| db.mk_creator(me.id))?["stripe_account"].as_str().unwrap_or_default().to_owned();
    if account.is_empty() {
        // An account of the creator's own, with Stripe's full dashboard: they
        // are the seller, refunds and chargebacks are theirs, and Stripe
        // asks them for what it needs. No country or capabilities are named,
        // so they choose their country and Stripe asks for what fits it.
        let fields = [
            ("controller[stripe_dashboard][type]", "full".to_owned()),
            ("controller[fees][payer]", "account".into()),
            ("controller[losses][payments]", "stripe".into()),
            ("controller[requirement_collection]", "stripe".into()),
            ("metadata[user]", me.id.to_string()),
        ];
        let made = stripe(s, "/v1/accounts", Some(&fields), None).map_err(|e| gateway("connect", e))?;
        account = made["id"].as_str().filter(|i| i.starts_with("acct_")).ok_or_else(|| gateway("connect", "no account given".into()))?.to_owned();
        a.db(|db| db.mk_set_account(me.id, &account, now()))?;
        println!("market: account {} started setting up payouts", me.id);
    }
    let back = format!("{}/#/account/payouts", site.public_url);
    let fields = [("account", account), ("refresh_url", back.clone()), ("return_url", back), ("type", "account_onboarding".to_owned())];
    let link = stripe(s, "/v1/account_links", Some(&fields), None).map_err(|e| gateway("connect", e))?;
    match link["url"].as_str() {
        Some(url) if url.starts_with("https://") => Ok(json!({ "url": url })),
        _ => Err(gateway("connect", "no page given".into())),
    }
}

/// `payouts.refresh`: asks Stripe whether the creator can be paid yet.
fn refresh(hub: &Hub, a: &Accounts, me: &User) -> Result<Value, Fail> {
    let account = a.db(|db| db.mk_creator(me.id))?["stripe_account"].as_str().unwrap_or_default().to_owned();
    if account.is_empty() {
        return Ok(json!({ "account": false, "ready": false, "sells": false }));
    }
    let (s, path) = (supporter(hub)?, format!("/v1/accounts/{}", crate::supporter::form_escape(&account)));
    let got = stripe(s, &path, None, None).map_err(|e| gateway("payouts", e))?;
    let (ready, sells) = can(&got);
    let submitted = got["details_submitted"].as_bool() == Some(true);
    // Jobs are paid to the creator by the hub, which the account must allow.
    if submitted && got["capabilities"]["transfers"].is_null()
        && let Err(e) = stripe(s, &path, Some(&[("capabilities[transfers][requested]", "true".to_owned())]), None)
    {
        eprintln!("market: account {}'s Stripe account wasn't asked to take transfers: {e}", me.id);
    }
    a.db(|db| db.mk_set_ready(me.id, ready, now()).and_then(|()| db.mk_set_sells(me.id, sells, now())))?;
    Ok(json!({ "account": true, "ready": ready, "sells": sells, "details_submitted": submitted }))
}

// ---- routes ----

/// Whether the request came to the `[addons]` address: then `/` is the site.
pub(crate) fn is_host(hub: &Hub, headers: &HeaderMap) -> bool {
    let Some(a) = &hub.config.addons else { return false };
    let want = a.public_url.trim_start_matches("https://").trim_start_matches("http://");
    headers.get(header::HOST).and_then(|v| v.to_str().ok()).is_some_and(|h| h.eq_ignore_ascii_case(want))
}

/// The site: one page, drawn by its script.
pub(crate) fn shell(hub: &Hub) -> Response {
    let hub_url = hub.config.email.as_ref().map(|e| e.public_url.clone()).or_else(|| hub.config.supporter.as_ref().map(|s| s.public_url.clone())).unwrap_or_default();
    crate::page::secured(Html(crate::addons_page::html(&hub.config.name, &hub_url)).into_response(), &[])
}

/// `GET /addons`.
pub async fn page(
    State(hub): State<Arc<Hub>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(r) = hub.admit(peer, &headers, Class::Read) {
        return r;
    }
    // Keep launcher visits in the same browser session as visits from the homepage.
    let launcher = uri.query() == Some("from=launcher");
    match market(&hub) {
        Ok((_, site)) if launcher => {
            return axum::response::Redirect::to(&format!("{}/", site.public_url)).into_response();
        }
        Err(_) if launcher => return axum::response::Redirect::to("/").into_response(),
        Err(r) => return r,
        Ok(_) => {}
    }
    shell(&hub)
}

/// `GET /addons.js`.
pub async fn script() -> Response {
    let mut r = crate::page::secured(crate::addons_page::JS.into_response(), &[]);
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/javascript; charset=utf-8"));
    r
}

/// `GET /addons-font/{name}`: the site's two typefaces (see `assets/fonts/NOTICE.md`).
pub async fn font(UrlPath(name): UrlPath<String>) -> Response {
    let bytes: &'static [u8] = match name.as_str() {
        "sora.woff2" => include_bytes!("../assets/fonts/sora-latin.woff2"),
        "manrope.woff2" => include_bytes!("../assets/fonts/manrope-latin.woff2"),
        _ => return error(StatusCode::NOT_FOUND, "no such font"),
    };
    let mut r = bytes.into_response();
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("font/woff2"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=2592000"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    r
}

/// `GET /addons-doc/{slug}`: one help or policy page, as the JSON the site's
/// script draws (`content/addons/`).
pub async fn doc(UrlPath(slug): UrlPath<String>) -> Response {
    let Some(text) = crate::addons_page::doc(&slug) else { return error(StatusCode::NOT_FOUND, "no such page") };
    let mut r = text.into_response();
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json; charset=utf-8"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    r
}

/// `GET /v1/market/{what}`.
pub async fn read(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, UrlPath(what): UrlPath<String>, uri: Uri) -> Response {
    if let Err(r) = hub.admit(peer, &headers, Class::Read) {
        return r;
    }
    let site = match market(&hub) {
        Ok((_, a)) => a,
        Err(r) => return r,
    };
    if what == "config" {
        let r = rules(&hub);
        return reply(
            StatusCode::OK,
            json!({ "name": hub.config.name, "fee_percent": r.fee_percent, "paid": r.paid, "rates": site.rates, "categories": CATEGORIES, "max_file_mib": site.max_file_mib, "email": hub.config.email.is_some(),
                "scans": site.virustotal_key.is_some(), "registration_open": hub.config.registration_open, "release_days": crate::market::RELEASE_DAYS, "answer_days": crate::market::ANSWER_DAYS, "offer_days": crate::market::OFFER_DAYS,
                "support_email": site.support_email, "legal": site.legal, "direct": site.stripe_connect_secret.is_some(),
                "crypto": site.oxapay_merchant_key.is_some() && rules(&hub).paid, "crypto_payout": site.crypto_payout_usd * 100,
                "networks": crate::market::NETWORKS.iter().map(|(k, v)| json!([k, v])).collect::<Vec<_>>(),
                "min_price": crate::market::MIN_PRICE, "max_addon_price": crate::market::MAX_ADDON_PRICE, "max_job_price": crate::market::MAX_JOB_PRICE }),
        );
    }
    let viewer = if headers.contains_key(header::AUTHORIZATION) {
        match signed_in(&hub, &headers).await {
            Ok((u, _)) => Some(u),
            // A session that ended: say so, so the site signs out.
            Err(r) => return r,
        }
    } else {
        None
    };
    let q = query(&uri);
    // Staff also see how full the disk is.
    let room = (what == "staff").then(|| (free_bytes(&hub.config.data_dir), site.reserve_gib << 30));
    match blocking(&hub, move |a| a.db(|db| db.mk_read(viewer.as_ref(), &what, &q))).await {
        Ok(mut v) => {
            if let Some((free, reserve)) = room {
                v["usage"]["free"] = free.into();
                v["usage"]["reserve"] = reserve.into();
            }
            reply(StatusCode::OK, v)
        }
        Err(r) => r,
    }
}

fn run(hub: &Hub, a: &Accounts, me: &User, action: &str, v: &Value) -> Result<Value, Fail> {
    match action {
        "discord.start" | "discord.check" => return discord::verify(a, me, action, v),
        "payouts.connect" => return connect(hub, a, me),
        "payouts.refresh" => return refresh(hub, a, me),
        "upload.begin" => return begin(hub, a, me, v),
        "upload.state" => return a.db(|db| db.mk_upload(me, v["id"].as_i64().unwrap_or(0))).map(|u| json!({ "received": u["received"], "size": u["size"] })),
        "file.ticket" => return ticket(hub, a, me, v),
        "staff.rescan" if staff(me) => {
            a.db(|db| db.mk_scan_forget(v["id"].as_i64().unwrap_or(0)))?;
            return Ok(json!({ "ok": true }));
        }
        "staff.tick" if staff(me) => {
            tick(hub);
            return Ok(json!({ "ok": true }));
        }
        _ => {}
    }
    let rules = rules(hub);
    let done = a.db(|db| db.mk_tx(|| db.mk_act(me, &rules, action, v, now())))?;
    send(hub, a, done.notes);
    let mut out = if done.reply.is_object() { done.reply } else { json!({ "ok": true }) };
    if let Some(c) = &done.checkout {
        out["url"] = if c.order.is_some() { crate::crypto::invoice(hub, a, c)? } else { checkout(hub, me, c)? }.into();
    }
    if let Some((kind, id, percent)) = done.settle
        && let Err(e) = settle(hub, a, kind, id, percent)
    {
        // Decided, and Stripe's part is tried again every few minutes.
        eprintln!("market: {kind} {id} isn't settled yet: {e}");
        out["settling"] = true.into();
    }
    Ok(out)
}

/// `POST /v1/market/{action}`.
pub async fn act(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, UrlPath(action): UrlPath<String>, body: Bytes) -> Response {
    // Each is counted with its like: a download link as a read, an upload's start as an upload.
    let class = match action.as_str() {
        "file.ticket" => Class::Read,
        "upload.begin" => Class::Upload,
        "upload.state" => Class::Chunk,
        _ => Class::Auth,
    };
    if let Err(r) = hub.admit(peer, &headers, class).and_then(|_| market(&hub).map(drop)) {
        return r;
    }
    let (me, _) = match signed_in(&hub, &headers).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    let Ok(v) = serde_json::from_slice::<Value>(if body.is_empty() { b"{}" } else { &body }) else { return error(StatusCode::BAD_REQUEST, "the body isn't JSON") };
    let hub2 = hub.clone();
    match blocking(&hub, move |a| run(&hub2, a, &me, &action, &v)).await {
        Ok(v) => reply(StatusCode::OK, v),
        Err(r) => r,
    }
}

/// `PUT /v1/market/upload/{kind}?id=…`: the body is a picture (a PNG, JPEG
/// or WebP), the `cover` or one more `shot` of addon `id`.
pub async fn upload(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, UrlPath(kind): UrlPath<String>, uri: Uri, body: Body) -> Response {
    if let Err(r) = hub.admit(peer, &headers, Class::Upload).and_then(|_| market(&hub).map(drop)) {
        return r;
    }
    let (me, _) = match signed_in(&hub, &headers).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    if !matches!(kind.as_str(), "cover" | "shot") {
        return error(StatusCode::NOT_FOUND, "no such upload");
    }
    let too_big = || error(StatusCode::PAYLOAD_TOO_LARGE, "Pictures are at most 2 MB.");
    if headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<usize>().ok()).is_some_and(|n| n > MAX_IMAGE) {
        return too_big();
    }
    let id = query(&uri).get("id").and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
    let bytes = match read_body(body, MAX_IMAGE).await {
        Ok(b) => b,
        Err(r) if r.status() == StatusCode::PAYLOAD_TOO_LARGE => return too_big(),
        Err(r) => return r,
    };
    if image_type(&bytes).is_none() {
        return error(StatusCode::BAD_REQUEST, "Pictures are PNG, JPEG or WebP files.");
    }
    let hub2 = hub.clone();
    let done = blocking(&hub, move |a| {
        let m = hub2.market.as_ref().ok_or_else(|| Fail::new(404, None, "no marketplace"))?;
        let sha = sha256_hex(&bytes);
        let path = m.path("img", &sha);
        if !path.exists() {
            write_atomic(&path, &bytes).map_err(|e| {
                eprintln!("market: could not keep an upload: {e}");
                Fail::new(500, None, "The file could not be kept: try again later.")
            })?;
        }
        a.db(|db| db.mk_tx(|| db.mk_image(&me, id, &sha, kind == "cover", now()))).map(|()| json!({ "ok": true, "sha": sha }))
    })
    .await;
    match done {
        Ok(v) => reply(StatusCode::OK, v),
        Err(r) => r,
    }
}

/// `PUT /v1/market/chunk/{upload}?at=…`: the body is the next piece of a zip
/// begun with `upload.begin`, at most [`CHUNK`] bytes, starting at byte `at`.
pub async fn chunk(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, UrlPath(id): UrlPath<i64>, uri: Uri, body: Body) -> Response {
    if let Err(r) = hub.admit(peer, &headers, Class::Chunk).and_then(|_| market(&hub).map(drop)) {
        return r;
    }
    let (me, _) = match signed_in(&hub, &headers).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    let Some(at) = query(&uri).get("at").and_then(|v| v.parse::<u64>().ok()) else { return error(StatusCode::BAD_REQUEST, "at: where the piece starts") };
    let bytes = match read_body(body, CHUNK).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let hub2 = hub.clone();
    match blocking(&hub, move |a| piece(&hub2, a, &me, id, at, &bytes)).await {
        Ok(v) => reply(StatusCode::OK, v),
        Err(r) => r,
    }
}

/// `GET /v1/market/file/{kind}/{id}`: an addon's live version, one version,
/// or a job's delivery, for an account that may have it.
pub async fn download(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, UrlPath((kind, id)): UrlPath<(String, i64)>, uri: Uri) -> Response {
    if let Err(r) = hub.admit(peer, &headers, Class::Read) {
        return r;
    }
    let dir = match market(&hub) {
        Ok((m, _)) => m.dir.clone(),
        Err(r) => return r,
    };
    // A link from `file.ticket` (`?t=`) stands in for being signed in, for that one file.
    let me = match query(&uri).get("t") {
        Some(t) => {
            let held = hub.market.as_ref().and_then(|m| m.tickets.lock().unwrap().get(t).cloned());
            let user = held.filter(|h| h.1 == kind && h.2 == id && h.3 > now()).map(|h| h.0);
            let Some(user) = user else { return error(StatusCode::FORBIDDEN, "This download link has run out: ask for it again.") };
            match blocking(&hub, move |a| a.db(|db| db.user(user))).await {
                Ok(Some(u)) if !u.disabled => u,
                Ok(_) => return error(StatusCode::FORBIDDEN, "no such account"),
                Err(r) => return r,
            }
        }
        None => match signed_in(&hub, &headers).await {
            Ok((u, _)) => u,
            Err(r) => return r,
        },
    };
    let (sha, name) = match blocking(&hub, move |a| a.db(|db| db.mk_file(&me, &kind, id))).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    send_zip(&dir.join("zip").join(&sha), &name, "no-store").await
}

/// `GET /v1/market/dl/{sha}/{name}`: the file of a free addon that is live,
/// for anyone. The address names the file by its hash, so what it serves
/// never changes and a cache in front (a CDN) may keep it for a while.
pub async fn public_file(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, UrlPath((sha, name)): UrlPath<(String, String)>) -> Response {
    if let Err(r) = hub.admit(peer, &headers, Class::Read) {
        return r;
    }
    let path = match market(&hub) {
        Ok((m, _)) if gameroo_channel::is_hex64(&sha) => m.path("zip", &sha),
        Ok(_) => return error(StatusCode::NOT_FOUND, "no such file"),
        Err(r) => return r,
    };
    match blocking(&hub, move |a| a.db(|db| db.mk_public_file(&sha))).await {
        Ok(Some(real)) if real == name => send_zip(&path, &name, PUBLIC_CACHE).await,
        Ok(_) => error(StatusCode::NOT_FOUND, "no such file"),
        Err(r) => r,
    }
}

/// The zip at `path`, as a download called `name`.
async fn send_zip(path: &Path, name: &str, cache: &'static str) -> Response {
    let Ok(f) = tokio::fs::File::open(path).await else { return error(StatusCode::NOT_FOUND, "no such file") };
    let Ok(meta) = f.metadata().await else { return error(StatusCode::NOT_FOUND, "no such file") };
    let mut r = Body::from_stream(tokio_util::io::ReaderStream::new(f)).into_response();
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/zip"));
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(meta.len()));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    // The name is [A-Za-z0-9._-] only (`zip_name`), so it needs no quoting.
    if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{name}\"")) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    r
}

/// `GET /v1/market/img/{sha}`: a cover or screenshot.
pub async fn image(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, UrlPath(sha): UrlPath<String>) -> Response {
    if let Err(r) = hub.admit(peer, &headers, Class::Read) {
        return r;
    }
    let path = match market(&hub) {
        Ok((m, _)) if gameroo_channel::is_hex64(&sha) => m.path("img", &sha),
        Ok(_) => return error(StatusCode::NOT_FOUND, "no such picture"),
        Err(r) => return r,
    };
    let Ok(bytes) = tokio::fs::read(&path).await else { return error(StatusCode::NOT_FOUND, "no such picture") };
    let Some(kind) = image_type(&bytes) else { return error(StatusCode::NOT_FOUND, "no such picture") };
    let mut r = bytes.into_response();
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=31536000, immutable"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'"));
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_names_and_pictures_are_read_carefully() {
        let q = query(&"/x?id=12&name=My%20Pack.zip&notes=a+b%2Bc&bad=%zz&end=%4".parse::<Uri>().unwrap());
        assert_eq!((q["id"].as_str(), q["name"].as_str(), q["notes"].as_str(), q["bad"].as_str(), q["end"].as_str()), ("12", "My Pack.zip", "a b+c", "%zz", "%4"));
        assert_eq!(zip_name("My Pack (v2).zip").as_deref(), Some("My-Pack--v2-.zip"));
        assert_eq!(zip_name("..\\..\\evil.ZIP").as_deref(), Some("evil.ZIP"));
        for bad in ["", ".zip", "pack.exe", "pack.zip.exe"] {
            assert!(zip_name(bad).is_none(), "{bad}");
        }
        assert_eq!(image_type(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0]), Some("image/png"));
        assert_eq!(image_type(&[0xff, 0xd8, 0xff, 0xe0]), Some("image/jpeg"));
        assert_eq!(image_type(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(image_type(b"<svg onload=alert(1)>"), None);
    }
}
