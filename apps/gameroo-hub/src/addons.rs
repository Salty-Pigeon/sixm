//! The addons marketplace over HTTP (GAMEROO-HUB.md, Addons). The store and
//! its rules are `crate::market`; this is the routes, the files, and Stripe.
//!
//!   GET  /addons, /addons.js          the site (also `/` on the `[addons]` host)
//!   GET  /v1/market/config            fee, categories, display rates
//!   GET  /v1/market/{what}?id=…       addons, addon, creator, requests, request,
//!                                     me, job, dispute, staff
//!   POST /v1/market/{action}          a change (`Db::mk_act`), or payouts.connect,
//!                                     payouts.refresh, staff.tick
//!   PUT  /v1/market/upload/{kind}     cover, shot, version (a zip), delivery (a zip)
//!   GET  /v1/market/file/{kind}/{id}  addon, version, delivery: for who may have it
//!   GET  /v1/market/img/{sha}         a cover or screenshot
//!
//! Money: the buyer pays the hub's own Stripe account through Checkout (the
//! same account and webhook as `crate::supporter`). When a payment is
//! released, the creator's part goes to their connected Stripe account as a
//! transfer, and the rest stays as the fee. Every Stripe call that moves
//! money carries an idempotency key made from the row's id, so a retry
//! never pays or refunds twice.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, Path as UrlPath, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{Html, IntoResponse, Response};
use serde_json::{Value, json};

use crate::accounts::{Fail, User, now};
use crate::auth::{Accounts, blocking, signed_in};
use crate::config::{Addons, Supporter};
use crate::market::{CATEGORIES, Checkout, Note, Rules, staff};
use crate::serve::{Class, Hub, error, read_body, reply, write_atomic};

/// The biggest cover or screenshot.
pub const MAX_IMAGE: usize = 2 << 20;
const KIND_ADDON: &str = "gameroo-addon";
const KIND_JOB: &str = "gameroo-job";

pub struct Market {
    dir: PathBuf,
}

impl Market {
    pub fn open(data_dir: &Path) -> Result<Market, String> {
        let dir = data_dir.join("market");
        for sub in ["zip", "img"] {
            let d = dir.join(sub);
            std::fs::create_dir_all(&d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        Ok(Market { dir })
    }

    /// Where a file is kept: `sub` is `zip` or `img`, `sha` 64 hex digits.
    fn path(&self, sub: &str, sha: &str) -> PathBuf {
        self.dir.join(sub).join(sha)
    }
}

fn market(hub: &Hub) -> Result<(&Market, &Addons), Response> {
    match (&hub.market, &hub.config.addons) {
        (Some(m), Some(a)) => Ok((m, a)),
        _ => Err(error(StatusCode::NOT_FOUND, "this hub has no addons marketplace")),
    }
}

fn rules(hub: &Hub) -> Rules {
    let a = hub.config.addons.as_ref();
    Rules { fee_percent: a.map_or(0, |a| a.fee_percent as i64), paid: a.is_some_and(|a| a.paid) && hub.config.supporter.is_some() }
}

fn sha256_hex(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes).as_ref().iter().map(|b| format!("{b:02x}")).collect()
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
            req.send(body.as_bytes())
        }
        None => agent.get(&url).header("Authorization", &auth).call(),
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
    let fields = [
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
        ("payment_intent_data[transfer_group]", format!("mk-{}-{}", c.kind, c.id)),
    ];
    let v = stripe(s, "/v1/checkout/sessions", Some(&fields), None).map_err(|e| gateway("checkout", e))?;
    match v["url"].as_str() {
        Some(url) if url.starts_with("https://") && url.len() <= 4096 => Ok(url.to_owned()),
        _ => Err(gateway("checkout", "no page given".into())),
    }
}

/// A checkout Stripe says was paid (from `crate::supporter::webhook`):
/// taken in if it is the marketplace's.
pub(crate) fn paid(hub: &Hub, session: &Value) -> Result<(), Fail> {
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
    match a.db(|db| db.mk_tx(|| db.mk_paid(kind, id, user, amount, checkout, payment, &rules, now()))) {
        Ok(notes) => {
            if !notes.is_empty() {
                println!("market: account {user} paid {amount} usd for {kind} {id} (checkout {checkout})");
            }
            send(hub, a, notes);
            Ok(())
        }
        Err(e) if e.status == 404 => {
            eprintln!("market: checkout {checkout} paid for {kind} {id}, which is gone: refund it by hand");
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// A payment charged back, or refunded from Stripe's own pages.
pub(crate) fn taken_back(hub: &Hub, payment: &str, chargeback: bool) -> Result<(), Fail> {
    if hub.market.is_none() {
        return Ok(());
    }
    let a = hub.accounts.as_ref().ok_or_else(|| Fail::new(404, None, "accounts are off on this hub"))?;
    if let Some(what) = a.db(|db| db.mk_tx(|| db.mk_taken_back(payment, chargeback, now())))? {
        println!("market: {what}");
    }
    Ok(())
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
}

/// Emails what happened to who it concerns, when the hub sends email.
fn send(hub: &Hub, a: &Accounts, notes: Vec<Note>) {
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
        let fields = [("type", "express".to_owned()), ("capabilities[transfers][requested]", "true".into()), ("metadata[user]", me.id.to_string())];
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
        return Ok(json!({ "account": false, "ready": false }));
    }
    let got = stripe(supporter(hub)?, &format!("/v1/accounts/{}", crate::supporter::form_escape(&account)), None, None).map_err(|e| gateway("payouts", e))?;
    let ready = got["capabilities"]["transfers"].as_str() == Some("active") && got["payouts_enabled"].as_bool() == Some(true);
    a.db(|db| db.mk_set_ready(me.id, ready, now()))?;
    Ok(json!({ "account": true, "ready": ready, "details_submitted": got["details_submitted"].as_bool() == Some(true) }))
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
pub async fn page(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap) -> Response {
    if let Err(r) = hub.admit(peer, &headers, Class::Read).and_then(|_| market(&hub).map(drop)) {
        return r;
    }
    shell(&hub)
}

/// `GET /addons.js`.
pub async fn script() -> Response {
    let mut r = crate::page::secured(crate::addons_page::JS.into_response(), &[]);
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/javascript; charset=utf-8"));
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
                "registration_open": hub.config.registration_open, "refund_days": crate::market::REFUND_DAYS, "release_days": crate::market::RELEASE_DAYS, "answer_days": crate::market::ANSWER_DAYS,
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
    match blocking(&hub, move |a| a.db(|db| db.mk_read(viewer.as_ref(), &what, &q))).await {
        Ok(v) => reply(StatusCode::OK, v),
        Err(r) => r,
    }
}

fn run(hub: &Hub, a: &Accounts, me: &User, action: &str, v: &Value) -> Result<Value, Fail> {
    match action {
        "payouts.connect" => return connect(hub, a, me),
        "payouts.refresh" => return refresh(hub, a, me),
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
        out["url"] = checkout(hub, me, c)?.into();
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
    if let Err(r) = hub.admit(peer, &headers, Class::Auth).and_then(|_| market(&hub).map(drop)) {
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

/// `PUT /v1/market/upload/{kind}?id=…`: the body is the file. `cover` and
/// `shot` (a PNG, JPEG or WebP for addon `id`), `version` (a zip for addon
/// `id`, with `version`, `name` and `notes`), `delivery` (a zip for job
/// `id`, with `name` and `note`).
pub async fn upload(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, UrlPath(kind): UrlPath<String>, uri: Uri, body: Body) -> Response {
    if let Err(r) = hub.admit(peer, &headers, Class::Upload) {
        return r;
    }
    let site = match market(&hub) {
        Ok((_, a)) => a.clone(),
        Err(r) => return r,
    };
    let (me, _) = match signed_in(&hub, &headers).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    let image = matches!(kind.as_str(), "cover" | "shot");
    if !image && !matches!(kind.as_str(), "version" | "delivery") {
        return error(StatusCode::NOT_FOUND, "no such upload");
    }
    let most = if image { MAX_IMAGE } else { (site.max_file_mib as usize) << 20 };
    let too_big = || error(StatusCode::PAYLOAD_TOO_LARGE, if image { "Pictures are at most 2 MB.".to_owned() } else { format!("Files are at most {} MB.", site.max_file_mib) });
    if headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<usize>().ok()).is_some_and(|n| n > most) {
        return too_big();
    }
    let q = query(&uri);
    let id = q.get("id").and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
    let name = if image {
        String::new()
    } else {
        match zip_name(q.get("name").map(String::as_str).unwrap_or_default()) {
            Some(n) => n,
            None => return error(StatusCode::BAD_REQUEST, "Upload a .zip file."),
        }
    };
    let bytes = match read_body(body, most).await {
        Ok(b) => b,
        Err(r) if r.status() == StatusCode::PAYLOAD_TOO_LARGE => return too_big(),
        Err(r) => return r,
    };
    if image && image_type(&bytes).is_none() {
        return error(StatusCode::BAD_REQUEST, "Pictures are PNG, JPEG or WebP files.");
    }
    if !image && !(bytes.len() >= 22 && bytes.starts_with(b"PK")) {
        return error(StatusCode::BAD_REQUEST, "That isn't a zip file.");
    }
    let hub2 = hub.clone();
    let done = blocking(&hub, move |a| {
        let m = hub2.market.as_ref().ok_or_else(|| Fail::new(404, None, "no marketplace"))?;
        let sha = sha256_hex(&bytes);
        let path = m.path(if image { "img" } else { "zip" }, &sha);
        if !path.exists() {
            write_atomic(&path, &bytes).map_err(|e| {
                eprintln!("market: could not keep an upload: {e}");
                Fail::new(500, None, "The file could not be kept: try again later.")
            })?;
        }
        let (size, at) = (bytes.len() as u64, now());
        let text = |k: &str| q.get(k).map(String::as_str).unwrap_or_default();
        match kind.as_str() {
            "cover" | "shot" => a.db(|db| db.mk_tx(|| db.mk_image(&me, id, &sha, kind == "cover", at))).map(|()| json!({ "ok": true, "sha": sha })),
            "version" => {
                let ver = a.db(|db| db.mk_tx(|| db.mk_new_version(&me, id, text("version"), text("notes"), &sha, size, &name, at)))?;
                println!("market: account {} uploaded version {ver} of addon {id}", me.id);
                Ok(json!({ "ok": true, "version": ver }))
            }
            _ => {
                let notes = a.db(|db| db.mk_tx(|| db.mk_deliver(&me, id, &sha, size, &name, text("note"), at)))?;
                send(&hub2, a, notes);
                Ok(json!({ "ok": true }))
            }
        }
    })
    .await;
    match done {
        Ok(v) => reply(StatusCode::OK, v),
        Err(r) => r,
    }
}

/// `GET /v1/market/file/{kind}/{id}`: an addon's live version, one version,
/// or a job's delivery, for an account that may have it.
pub async fn download(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, UrlPath((kind, id)): UrlPath<(String, i64)>) -> Response {
    if let Err(r) = hub.admit(peer, &headers, Class::Read) {
        return r;
    }
    let dir = match market(&hub) {
        Ok((m, _)) => m.dir.clone(),
        Err(r) => return r,
    };
    let (me, _) = match signed_in(&hub, &headers).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    let (sha, name) = match blocking(&hub, move |a| a.db(|db| db.mk_file(&me, &kind, id))).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    let Ok(f) = tokio::fs::File::open(dir.join("zip").join(&sha)).await else { return error(StatusCode::NOT_FOUND, "no such file") };
    let Ok(meta) = f.metadata().await else { return error(StatusCode::NOT_FOUND, "no such file") };
    let mut r = Body::from_stream(tokio_util::io::ReaderStream::new(f)).into_response();
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/zip"));
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(meta.len()));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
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
