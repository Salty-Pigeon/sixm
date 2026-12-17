//! The account routes of GAMEROO-HUB.md: register, sign in and out, the
//! account itself, and linking a player's SixM key to it.
//!
//! Store work and password hashing run on blocking threads; at most a few
//! hashes at once, so a burst of sign-ins can't use up the memory.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{ConnectInfo, Path as UrlPath, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Value, json};

use gameroo_channel::account::link_message;
use gameroo_channel::is_hex64;

use crate::accounts::{self, Db, Fail, User, clean_label, hash_password, needs_rehash, now, token_hash, verify_password};
use crate::serve::{Class, Hub, error, limit_ip, reply};

/// The biggest account request body.
pub const MAX_BODY: usize = 4 * 1024;
/// How long a key-link challenge may be answered.
pub const CHALLENGE_SECS: u64 = 300;
/// Sign-in failures for one account (or name) before it has to wait.
const FREE_FAILURES: u32 = 5;
/// The longest that wait gets.
const MAX_WAIT: u64 = 15 * 60;
/// Failures are forgotten this long after the last one.
const FORGET_FAILURES: u64 = 3600;
/// Wrong passwords from one address (any accounts) before it has to wait:
/// more than one person's worth, as a household or a cafe shares an address.
const FREE_FAILURES_IP: u32 = 30;
/// The most logins and addresses failures are kept for.
const MOST_FAILURES: usize = 100_000;
/// Password hashes worked out at once.
const HASHING_AT_ONCE: usize = 4;
/// Requests that may wait for a hash, and for how long: past that the hub
/// says it is busy, and a flood of sign-ins holds no more than this.
const HASHING_QUEUE: usize = 32;
const HASHING_WAIT: Duration = Duration::from_secs(10);

const WRONG_LOGIN: &str = "Wrong email/name or password.";

/// Sign-in failures for one login, or one address.
struct Failures {
    count: u32,
    last: u64,
    until: u64,
}

/// Who has to wait, and whose password is being checked this moment.
#[derive(Default)]
struct Throttle {
    failures: HashMap<String, Failures>,
    /// One check at a time for a login: requests sent together would all
    /// get past a wait that only starts when the first of them fails.
    trying: HashSet<String>,
}

/// A password check under way: `begin` gives it, and dropping it lets the
/// next one for that login start.
pub(crate) struct Trying {
    hub: Arc<Hub>,
    key: String,
    ip: Option<String>,
}

impl Trying {
    fn failed(&self, a: &Accounts, at: u64) {
        a.failed(&self.key, at, FREE_FAILURES);
        if let Some(ip) = &self.ip {
            a.failed(ip, at, FREE_FAILURES_IP);
        }
    }

    /// A right password clears the login's failures; the address keeps
    /// its own, or one good account would let it guess at the others.
    fn succeeded(&self, a: &Accounts) {
        a.throttle.lock().unwrap().failures.remove(&self.key);
    }
}

impl Drop for Trying {
    fn drop(&mut self) {
        if let Some(a) = &self.hub.accounts {
            a.throttle.lock().unwrap_or_else(|e| e.into_inner()).trying.remove(&self.key);
        }
    }
}

pub struct Accounts {
    db: Mutex<Db>,
    /// What a password is checked against when there is no such account,
    /// so that takes as long as a wrong password.
    dummy: String,
    hashing: tokio::sync::Semaphore,
    hashing_queue: AtomicUsize,
    /// Each account's open key-link challenge, and when it runs out.
    challenges: Mutex<HashMap<i64, (String, u64)>>,
    throttle: Mutex<Throttle>,
    registration_open: bool,
    /// What a supporter payment costs and gives (`crate::supporter`), for
    /// `/v1/me`; None while the hub takes none.
    pub(crate) offer: Option<Value>,
    /// The keys of the servers only staff are shown (the hub's
    /// `extra_server_keys`: a beta server), for an admin's `/v1/me`.
    pub(crate) staff_servers: Vec<String>,
}

impl Accounts {
    pub fn open(data_dir: &std::path::Path, registration_open: bool) -> Result<Accounts, String> {
        let db = Db::open(&accounts::db_path(data_dir))?;
        let dummy = hash_password(&accounts::base64url(&accounts::random::<18>()?))?;
        Ok(Accounts {
            db: Mutex::new(db),
            dummy,
            hashing: tokio::sync::Semaphore::new(HASHING_AT_ONCE),
            hashing_queue: AtomicUsize::new(0),
            challenges: Mutex::new(HashMap::new()),
            throttle: Mutex::new(Throttle::default()),
            registration_open,
            offer: None,
            staff_servers: Vec::new(),
        })
    }

    pub(crate) fn db<T>(&self, f: impl FnOnce(&Db) -> Result<T, Fail>) -> Result<T, Fail> {
        f(&self.db.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// The store, for the game servers' routes (`crate::game`).
    pub(crate) fn with_db<T>(&self, f: impl FnOnce(&Db) -> Result<T, Fail>) -> Result<T, Fail> {
        self.db(f)
    }

    /// Starts a password check for `key` (a login, or an account changing
    /// its password), from `ip` when that counts too. Says to wait when the
    /// key or the address has failed too often, or when a check for the key
    /// is under way. The wait and the start are one step under the lock.
    fn begin(&self, hub: &Arc<Hub>, key: String, ip: Option<IpAddr>, at: u64) -> Result<Trying, Response> {
        let ip = ip.map(|ip| format!("ip:{}", limit_ip(ip)));
        let mut t = self.throttle.lock().unwrap();
        let waits = |k: &str| t.failures.get(k).map(|f| f.until.saturating_sub(at)).filter(|&w| w > 0);
        if let Some(w) = waits(&key).or_else(|| ip.as_deref().and_then(waits)) {
            return Err(wait(w));
        }
        if !t.trying.insert(key.clone()) {
            return Err(wait(1));
        }
        Ok(Trying { hub: hub.clone(), key, ip })
    }

    /// One more failure for `key`: after `free` of them, a wait that doubles.
    fn failed(&self, key: &str, at: u64, free: u32) {
        let mut t = self.throttle.lock().unwrap();
        if !t.failures.contains_key(key) && t.failures.len() >= MOST_FAILURES {
            // Full: what isn't holding anyone back goes first.
            t.failures.retain(|_, f| f.until > at);
            if t.failures.len() >= MOST_FAILURES {
                return;
            }
        }
        let f = t.failures.entry(key.to_owned()).or_insert(Failures { count: 0, last: at, until: 0 });
        f.count += 1;
        f.last = at;
        if f.count >= free {
            f.until = at + (1u64 << (f.count - free).min(10)).min(MAX_WAIT);
        }
    }

    /// A turn at hashing a password. Few wait for one, and not for long:
    /// the rest are told the hub is busy and hold nothing.
    async fn hashing_turn(&self) -> Result<tokio::sync::SemaphorePermit<'_>, Response> {
        struct Queued<'a>(&'a AtomicUsize);
        impl Drop for Queued<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::Relaxed);
            }
        }
        let busy = || {
            let mut r = error(StatusCode::SERVICE_UNAVAILABLE, "The hub is busy: try again in a moment.");
            r.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(5u64));
            r
        };
        let queued = Queued(&self.hashing_queue);
        if self.hashing_queue.fetch_add(1, Ordering::Relaxed) >= HASHING_QUEUE {
            return Err(busy());
        }
        let turn = tokio::time::timeout(HASHING_WAIT, self.hashing.acquire()).await;
        drop(queued);
        match turn {
            Ok(Ok(permit)) => Ok(permit),
            _ => Err(busy()),
        }
    }

    /// Forgets old failures and challenges; drops run-out sessions.
    pub fn tidy(&self, at: u64) {
        self.throttle.lock().unwrap().failures.retain(|_, f| at.saturating_sub(f.last) < FORGET_FAILURES || f.until > at);
        self.challenges.lock().unwrap().retain(|_, (_, until)| *until > at);
    }

    pub fn tidy_store(&self, at: u64) {
        let _ = self.db(|db| db.tidy(at));
    }
}

pub(crate) fn fail(f: Fail) -> Response {
    let status = StatusCode::from_u16(f.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut body = json!({ "error": f.message });
    if let Some(field) = f.field {
        body["field"] = field.into();
    }
    reply(status, body)
}

fn wait(seconds: u64) -> Response {
    let mut r = error(StatusCode::TOO_MANY_REQUESTS, format!("Too many tries: wait {seconds} s and try again."));
    r.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(seconds.max(1)));
    r
}

/// The account part of the hub, or 404 when it is off.
pub(crate) fn accounts(hub: &Hub) -> Result<&Accounts, Response> {
    hub.accounts.as_ref().ok_or_else(|| error(StatusCode::NOT_FOUND, "accounts are off on this hub"))
}

/// Runs `f` on a blocking thread, with the accounts.
pub(crate) async fn blocking<T: Send + 'static>(hub: &Arc<Hub>, f: impl FnOnce(&Accounts) -> Result<T, Fail> + Send + 'static) -> Result<T, Response> {
    let hub = hub.clone();
    let done = tokio::task::spawn_blocking(move || match &hub.accounts {
        Some(a) => f(a),
        None => Err(Fail::new(404, None, "accounts are off on this hub")),
    })
    .await;
    match done {
        Ok(r) => r.map_err(fail),
        Err(_) => Err(error(StatusCode::INTERNAL_SERVER_ERROR, "the request failed")),
    }
}

fn parse<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, Response> {
    serde_json::from_slice(body).map_err(|e| error(StatusCode::BAD_REQUEST, format!("the body: {e}")))
}

fn bearer(headers: &HeaderMap) -> Option<[u8; 32]> {
    let t = headers.get(header::AUTHORIZATION)?.to_str().ok()?.strip_prefix("Bearer ")?.trim();
    (!t.is_empty() && t.len() <= 128).then(|| token_hash(t))
}

/// The signed-in account, and its session's token hash; 401 otherwise.
pub(crate) async fn signed_in(hub: &Arc<Hub>, headers: &HeaderMap) -> Result<(User, [u8; 32]), Response> {
    let Some(t) = bearer(headers) else { return Err(error(StatusCode::UNAUTHORIZED, "sign in first")) };
    match blocking(hub, move |a| a.db(|db| db.session_user(&t, now()))).await? {
        Some(u) => Ok((u, t)),
        None => Err(error(StatusCode::UNAUTHORIZED, "the session has ended: sign in again")),
    }
}

/// The account as its owner sees it.
fn me(a: &Accounts, u: &User) -> Result<Value, Fail> {
    let (keys, level) = a.db(|db| Ok((db.keys(u.id)?, db.level(u.id)?)))?;
    // Only an admin is told of the servers outside the channel.
    let staff_servers: &[String] = if u.server_admin() { &a.staff_servers } else { &[] };
    Ok(json!({
        "id": u.id,
        "display_name": u.display_name,
        "email": u.email,
        "created": u.created,
        "super_admin": u.super_admin,
        "role": u.role,
        "publishes_maps": u.publishes_maps(),
        "level": level,
        "tier": accounts::tier(level, u.extra_tiers()),
        "tier_bonus": u.tier_bonus,
        "supporter_tiers": u.supporter_tiers,
        "supporter": a.offer,
        "next_tier_level": accounts::next_tier_level(level),
        "linked_keys": keys,
        "staff_servers": staff_servers,
    }))
}

/// A new session for `u`: its token (given out only here) and the account.
fn session(a: &Accounts, u: &User, label: Option<&str>) -> Result<Value, Fail> {
    let (token, hash) = accounts::new_token().map_err(|e| Fail::new(500, None, e))?;
    a.db(|db| db.new_session(u.id, &hash, &clean_label(label), now()))?;
    Ok(json!({ "token": token, "user": me(a, u)? }))
}

#[derive(Deserialize)]
struct Register {
    display_name: String,
    email: String,
    password: String,
    label: Option<String>,
}

pub async fn register(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, body: Bytes) -> Response {
    let a = match accounts(&hub) {
        Ok(a) => a,
        Err(r) => return r,
    };
    if let Err(r) = hub.admit(peer, &headers, Class::Register) {
        return r;
    }
    if !a.registration_open {
        return error(StatusCode::FORBIDDEN, "New accounts can't be made on this hub right now.");
    }
    let r: Register = match parse(&body) {
        Ok(r) => r,
        Err(r) => return r,
    };
    // Checked before the costly hash; the store checks the name and email again.
    let checked = gameroo_channel::account::check_display_name(&r.display_name)
        .map_err(|e| Fail::new(400, Some("display_name"), e))
        .and_then(|name| gameroo_channel::account::check_email(&r.email).map(|email| (name, email)).map_err(|e| Fail::new(400, Some("email"), e)))
        .and_then(|(name, email)| accounts::check_new_password(&r.password, &email, &name));
    if let Err(f) = checked {
        return fail(f);
    }
    let _hashing = match a.hashing_turn().await {
        Ok(p) => p,
        Err(r) => return r,
    };
    let made = blocking(&hub, move |a| {
        let hash = hash_password(&r.password).map_err(|e| Fail::new(500, None, e))?;
        let u = a.db(|db| db.create_user(&r.display_name, &r.email, &hash, now()))?;
        println!("account {}: made", u.id);
        session(a, &u, r.label.as_deref())
    })
    .await;
    match made {
        Ok(v) => reply(StatusCode::CREATED, v),
        Err(r) => r,
    }
}

#[derive(Deserialize)]
struct Login {
    login: String,
    password: String,
    label: Option<String>,
}

pub async fn login(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, body: Bytes) -> Response {
    let a = match accounts(&hub) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let ip = match hub.admit(peer, &headers, Class::Auth) {
        Ok(ip) => ip,
        Err(r) => return r,
    };
    let r: Login = match parse(&body) {
        Ok(r) => r,
        Err(r) => return r,
    };
    let login = r.login.trim().to_lowercase();
    if login.is_empty() || login.len() > 254 || r.password.len() > 1024 {
        return error(StatusCode::UNAUTHORIZED, WRONG_LOGIN);
    }
    // "login:" keeps a login apart from the other keys, whatever is typed.
    let trying = match a.begin(&hub, format!("login:{login}"), Some(ip), now()) {
        Ok(t) => t,
        Err(r) => return r,
    };
    let _hashing = match a.hashing_turn().await {
        Ok(p) => p,
        Err(r) => return r,
    };
    let done = blocking(&hub, move |a| {
        let found = a.db(|db| db.find(&login))?;
        // No such account: the dummy hash is checked all the same.
        let hash = found.as_ref().map_or(a.dummy.as_str(), |(_, h)| h.as_str());
        let good = verify_password(hash, &r.password);
        let Some((u, hash)) = found.filter(|_| good) else {
            trying.failed(a, now());
            return Err(Fail::new(401, None, WRONG_LOGIN));
        };
        trying.succeeded(a);
        if u.disabled {
            return Err(Fail::new(403, None, "This account is disabled."));
        }
        if needs_rehash(&hash)
            && let Ok(new) = hash_password(&r.password)
        {
            a.db(|db| db.set_password_hash(u.id, &new, now()))?;
        }
        session(a, &u, r.label.as_deref())
    })
    .await;
    match done {
        Ok(v) => reply(StatusCode::OK, v),
        Err(r) => r,
    }
}

pub async fn logout(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap) -> Response {
    if let Err(r) = accounts(&hub).and_then(|_| hub.admit(peer, &headers, Class::Auth)) {
        return r;
    }
    let Some(t) = bearer(&headers) else { return error(StatusCode::UNAUTHORIZED, "sign in first") };
    match blocking(&hub, move |a| a.db(|db| db.drop_session(&t))).await {
        Ok(()) => reply(StatusCode::OK, json!({ "ok": true })),
        Err(r) => r,
    }
}

pub async fn get_me(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap) -> Response {
    if let Err(r) = accounts(&hub).and_then(|_| hub.admit(peer, &headers, Class::Read)) {
        return r;
    }
    let u = match signed_in(&hub, &headers).await {
        Ok((u, _)) => u,
        Err(r) => return r,
    };
    match blocking(&hub, move |a| me(a, &u)).await {
        Ok(v) => reply(StatusCode::OK, v),
        Err(r) => r,
    }
}

#[derive(Deserialize)]
struct Rename {
    display_name: String,
}

pub async fn rename(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, body: Bytes) -> Response {
    if let Err(r) = accounts(&hub).and_then(|_| hub.admit(peer, &headers, Class::Auth)) {
        return r;
    }
    let (u, _) = match signed_in(&hub, &headers).await {
        Ok(s) => s,
        Err(r) => return r,
    };
    let r: Rename = match parse(&body) {
        Ok(r) => r,
        Err(r) => return r,
    };
    let done = blocking(&hub, move |a| {
        let renamed = a.db(|db| db.rename(u.id, &r.display_name, now()))?;
        me(a, &renamed)
    })
    .await;
    match done {
        Ok(v) => reply(StatusCode::OK, v),
        Err(r) => r,
    }
}

#[derive(Deserialize)]
struct NewPassword {
    current: String,
    new: String,
}

pub async fn password(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, body: Bytes) -> Response {
    let a = match accounts(&hub) {
        Ok(a) => a,
        Err(r) => return r,
    };
    if let Err(r) = hub.admit(peer, &headers, Class::Auth) {
        return r;
    }
    let (u, session) = match signed_in(&hub, &headers).await {
        Ok(s) => s,
        Err(r) => return r,
    };
    let r: NewPassword = match parse(&body) {
        Ok(r) => r,
        Err(r) => return r,
    };
    // Guessing the current password through a stolen session is throttled too.
    if let Err(f) = accounts::check_new_password(&r.new, &u.email, &u.display_name) {
        return fail(Fail { field: Some("new"), ..f });
    }
    let trying = match a.begin(&hub, format!("account:{}", u.id), None, now()) {
        Ok(t) => t,
        Err(r) => return r,
    };
    let _hashing = match a.hashing_turn().await {
        Ok(p) => p,
        Err(r) => return r,
    };
    let done = blocking(&hub, move |a| {
        let (_, hash) = a.db(|db| db.find(&u.email))?.ok_or_else(|| Fail::new(401, None, "the session has ended: sign in again"))?;
        if !verify_password(&hash, &r.current) {
            trying.failed(a, now());
            // 403, not 401: the session is fine, the password isn't.
            return Err(Fail::new(403, Some("current"), "That isn't your current password."));
        }
        trying.succeeded(a);
        let new = hash_password(&r.new).map_err(|e| Fail::new(500, None, e))?;
        a.db(|db| db.set_password_hash(u.id, &new, now()))?;
        let ended = a.db(|db| db.drop_sessions(u.id, Some(&session)))?;
        Ok(json!({ "ok": true, "sessions_ended": ended }))
    })
    .await;
    match done {
        Ok(v) => reply(StatusCode::OK, v),
        Err(r) => r,
    }
}

pub async fn key_challenge(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap) -> Response {
    let a = match accounts(&hub) {
        Ok(a) => a,
        Err(r) => return r,
    };
    if let Err(r) = hub.admit(peer, &headers, Class::Auth) {
        return r;
    }
    let (u, _) = match signed_in(&hub, &headers).await {
        Ok(s) => s,
        Err(r) => return r,
    };
    let challenge = match accounts::random::<24>() {
        Ok(b) => accounts::base64url(&b),
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let expires = now() + CHALLENGE_SECS;
    a.challenges.lock().unwrap().insert(u.id, (challenge.clone(), expires));
    reply(StatusCode::OK, json!({ "challenge": challenge, "expires": expires }))
}

#[derive(Deserialize)]
struct LinkKey {
    key: String,
    challenge: String,
    sig: String,
}

pub async fn link_key(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, body: Bytes) -> Response {
    let a = match accounts(&hub) {
        Ok(a) => a,
        Err(r) => return r,
    };
    if let Err(r) = hub.admit(peer, &headers, Class::Auth) {
        return r;
    }
    let (u, _) = match signed_in(&hub, &headers).await {
        Ok(s) => s,
        Err(r) => return r,
    };
    let r: LinkKey = match parse(&body) {
        Ok(r) => r,
        Err(r) => return r,
    };
    let key = r.key.trim().to_ascii_lowercase();
    if !is_hex64(&key) {
        return fail(Fail::new(400, Some("key"), "the key is not 64 hex digits"));
    }
    // A challenge is answered once, before it runs out.
    let open = a.challenges.lock().unwrap().remove(&u.id);
    let Some((challenge, _)) = open.filter(|(c, until)| *c == r.challenge && *until > now()) else {
        return fail(Fail::new(409, Some("challenge"), "the challenge is unknown or has run out: ask for a new one"));
    };
    if !larp_net::identity::verify(&key, &link_message(u.id, &challenge), r.sig.trim()) {
        return fail(Fail::new(403, Some("sig"), "the signature is not this key's"));
    }
    let done = blocking(&hub, move |a| {
        a.db(|db| db.link_key(u.id, &key, now()))?;
        println!("account {}: SixM key linked", u.id);
        me(a, &u)
    })
    .await;
    match done {
        Ok(v) => reply(StatusCode::OK, v),
        Err(r) => r,
    }
}

#[derive(Deserialize)]
struct Forgot {
    email: String,
}

/// `POST /v1/auth/forgot {email}` → `{ok}`: a reset link is sent to the
/// account with that email. The answer is the same whether or not there is
/// one, so it doesn't tell who has an account.
pub async fn forgot(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, body: Bytes) -> Response {
    if let Err(r) = accounts(&hub) {
        return r;
    }
    let Some(mail) = hub.config.email.clone() else { return error(StatusCode::NOT_FOUND, "this hub sends no email") };
    if let Err(r) = hub.admit(peer, &headers, Class::Forgot) {
        return r;
    }
    let r: Forgot = match parse(&body) {
        Ok(r) => r,
        Err(r) => return r,
    };
    let email = match gameroo_channel::account::check_email(&r.email) {
        Ok(e) => e,
        Err(e) => return fail(Fail::new(400, Some("email"), e)),
    };
    let name = hub.config.name.clone();
    let done = blocking(&hub, move |a| {
        let Some((u, _)) = a.db(|db| db.find(&email))?.filter(|(u, _)| !u.disabled) else { return Ok(()) };
        let (token, hash) = accounts::new_token().map_err(|e| Fail::new(500, None, e))?;
        // Asked again too soon, or too often today: the link already sent stands.
        if a.db(|db| db.new_reset(u.id, &hash, now()))? {
            crate::mail::send_later(&mail, crate::mail::reset(&mail, &name, &u, &token));
            println!("account {}: password reset link asked for", u.id);
        }
        Ok(())
    })
    .await;
    match done {
        Ok(()) => reply(StatusCode::OK, json!({ "ok": true })),
        Err(r) => r,
    }
}

#[derive(Deserialize)]
struct Reset {
    token: String,
    new: String,
}

const DEAD_LINK: &str = "This reset link has run out or was already used. Ask for a new one.";

/// `POST /v1/auth/reset {token, new}` → `{ok}`: the token of a reset link
/// (`forgot`) sets a new password. The link works once; every session of
/// the account ends.
pub async fn reset(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, body: Bytes) -> Response {
    let a = match accounts(&hub) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Some(mail) = hub.config.email.clone() else { return error(StatusCode::NOT_FOUND, "this hub sends no email") };
    if let Err(r) = hub.admit(peer, &headers, Class::Auth) {
        return r;
    }
    let r: Reset = match parse(&body) {
        Ok(r) => r,
        Err(r) => return r,
    };
    let token = r.token.trim();
    if token.is_empty() || token.len() > 128 {
        return fail(Fail::new(400, Some("token"), DEAD_LINK));
    }
    let link = token_hash(token);
    let u = match blocking(&hub, move |a| a.db(|db| db.reset_user(&link, now()))).await {
        Ok(Some(u)) => u,
        Ok(None) => return fail(Fail::new(400, Some("token"), DEAD_LINK)),
        Err(r) => return r,
    };
    if let Err(f) = accounts::check_new_password(&r.new, &u.email, &u.display_name) {
        return fail(Fail { field: Some("new"), ..f });
    }
    let _hashing = match a.hashing_turn().await {
        Ok(p) => p,
        Err(r) => return r,
    };
    let name = hub.config.name.clone();
    let done = blocking(&hub, move |a| {
        let hash = hash_password(&r.new).map_err(|e| Fail::new(500, None, e))?;
        if !a.db(|db| db.use_reset(&link, u.id, &hash, now()))? {
            return Err(Fail::new(400, Some("token"), DEAD_LINK));
        }
        // Whoever was locked out by wrong guesses may sign in with the new one.
        a.throttle.lock().unwrap().failures.remove(&format!("login:{}", u.email));
        println!("account {}: password reset by link", u.id);
        crate::mail::send_later(&mail, crate::mail::changed(&mail, &name, &u));
        Ok(())
    })
    .await;
    match done {
        Ok(()) => reply(StatusCode::OK, json!({ "ok": true })),
        Err(r) => r,
    }
}

/// `DELETE /v1/me/keys/<key>`: takes a SixM key off the account (the
/// launcher, signing out on a PC). No proof is needed: it is the account's own.
pub async fn unlink_key(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, UrlPath(key): UrlPath<String>) -> Response {
    if let Err(r) = accounts(&hub).and_then(|_| hub.admit(peer, &headers, Class::Auth)) {
        return r;
    }
    let (u, _) = match signed_in(&hub, &headers).await {
        Ok(s) => s,
        Err(r) => return r,
    };
    let key = key.trim().to_ascii_lowercase();
    if !is_hex64(&key) {
        return fail(Fail::new(400, Some("key"), "the key is not 64 hex digits"));
    }
    let done = blocking(&hub, move |a| {
        if !a.db(|db| db.unlink_key(u.id, &key))? {
            return Err(Fail::new(404, Some("key"), "that key isn't linked to this account"));
        }
        println!("account {}: SixM key unlinked", u.id);
        me(a, &u)
    })
    .await;
    match done {
        Ok(v) => reply(StatusCode::OK, v),
        Err(r) => r,
    }
}

/// `GET /v1/players/<key>`: the display name a SixM key is linked to, for
/// game servers. Nothing else about the account is given out.
pub async fn player(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, UrlPath(key): UrlPath<String>) -> Response {
    if let Err(r) = accounts(&hub).and_then(|_| hub.admit(peer, &headers, Class::Read)) {
        return r;
    }
    let key = key.to_ascii_lowercase();
    if !is_hex64(&key) {
        return error(StatusCode::NOT_FOUND, "no such player");
    }
    let found = blocking(&hub, move |a| a.db(|db| db.player(&key))).await;
    let mut r = match found {
        Ok(Some(name)) => reply(StatusCode::OK, json!({ "display_name": name })),
        Ok(None) => error(StatusCode::NOT_FOUND, "no such player"),
        Err(r) => return r,
    };
    r.headers_mut().insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    r
}
