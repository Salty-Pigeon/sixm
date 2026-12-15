//! The account routes of GAMEROO-HUB.md: register, sign in and out, the
//! account itself, and linking a player's SixM key to it.
//!
//! Store work and password hashing run on blocking threads; at most a few
//! hashes at once, so a burst of sign-ins can't use up the memory.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::{ConnectInfo, Path as UrlPath, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Value, json};

use gameroo_channel::account::link_message;
use gameroo_channel::is_hex64;

use crate::accounts::{self, Db, Fail, User, clean_label, hash_password, needs_rehash, now, token_hash, verify_password};
use crate::serve::{Class, Hub, error, reply};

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
/// Password hashes worked out at once.
const HASHING_AT_ONCE: usize = 4;

const WRONG_LOGIN: &str = "Wrong email/name or password.";

/// Sign-in failures for one login.
struct Failures {
    count: u32,
    last: u64,
    until: u64,
}

pub struct Accounts {
    db: Mutex<Db>,
    /// What a password is checked against when there is no such account,
    /// so that takes as long as a wrong password.
    dummy: String,
    hashing: tokio::sync::Semaphore,
    /// Each account's open key-link challenge, and when it runs out.
    challenges: Mutex<HashMap<i64, (String, u64)>>,
    failures: Mutex<HashMap<String, Failures>>,
    registration_open: bool,
}

impl Accounts {
    pub fn open(data_dir: &std::path::Path, registration_open: bool) -> Result<Accounts, String> {
        let db = Db::open(&accounts::db_path(data_dir))?;
        let dummy = hash_password(&accounts::base64url(&accounts::random::<18>()?))?;
        Ok(Accounts {
            db: Mutex::new(db),
            dummy,
            hashing: tokio::sync::Semaphore::new(HASHING_AT_ONCE),
            challenges: Mutex::new(HashMap::new()),
            failures: Mutex::new(HashMap::new()),
            registration_open,
        })
    }

    pub(crate) fn db<T>(&self, f: impl FnOnce(&Db) -> Result<T, Fail>) -> Result<T, Fail> {
        f(&self.db.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// The store, for the game servers' routes (`crate::game`).
    pub(crate) fn with_db<T>(&self, f: impl FnOnce(&Db) -> Result<T, Fail>) -> Result<T, Fail> {
        self.db(f)
    }

    /// How long `login` must wait before trying again, if at all.
    fn waiting(&self, login: &str, at: u64) -> Option<u64> {
        let f = self.failures.lock().unwrap();
        f.get(login).map(|f| f.until.saturating_sub(at)).filter(|&w| w > 0)
    }

    /// One more failure for `login`: after a few, a wait that doubles.
    fn failed(&self, login: &str, at: u64) {
        let mut all = self.failures.lock().unwrap();
        let f = all.entry(login.to_owned()).or_insert(Failures { count: 0, last: at, until: 0 });
        f.count += 1;
        f.last = at;
        if f.count >= FREE_FAILURES {
            f.until = at + (1u64 << (f.count - FREE_FAILURES).min(10)).min(MAX_WAIT);
        }
    }

    fn succeeded(&self, login: &str) {
        self.failures.lock().unwrap().remove(login);
    }

    /// Forgets old failures and challenges; drops run-out sessions.
    pub fn tidy(&self, at: u64) {
        self.failures.lock().unwrap().retain(|_, f| at.saturating_sub(f.last) < FORGET_FAILURES || f.until > at);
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
    let keys = a.db(|db| db.keys(u.id))?;
    Ok(json!({
        "id": u.id,
        "display_name": u.display_name,
        "email": u.email,
        "created": u.created,
        "super_admin": u.super_admin,
        "role": u.role,
        "publishes_maps": u.publishes_maps(),
        "linked_keys": keys,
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
    let _hashing = a.hashing.acquire().await;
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
    if let Err(r) = hub.admit(peer, &headers, Class::Auth) {
        return r;
    }
    let r: Login = match parse(&body) {
        Ok(r) => r,
        Err(r) => return r,
    };
    let login = r.login.trim().to_lowercase();
    if login.is_empty() || login.len() > 254 || r.password.len() > 1024 {
        return error(StatusCode::UNAUTHORIZED, WRONG_LOGIN);
    }
    if let Some(w) = a.waiting(&login, now()) {
        return wait(w);
    }
    let _hashing = a.hashing.acquire().await;
    let done = blocking(&hub, move |a| {
        let found = a.db(|db| db.find(&login))?;
        // No such account: the dummy hash is checked all the same.
        let hash = found.as_ref().map_or(a.dummy.as_str(), |(_, h)| h.as_str());
        let good = verify_password(hash, &r.password);
        let Some((u, hash)) = found.filter(|_| good) else {
            a.failed(&login, now());
            return Err(Fail::new(401, None, WRONG_LOGIN));
        };
        a.succeeded(&login);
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
    let throttle = format!("#{}", u.id);
    if let Some(w) = a.waiting(&throttle, now()) {
        return wait(w);
    }
    if let Err(f) = accounts::check_new_password(&r.new, &u.email, &u.display_name) {
        return fail(Fail { field: Some("new"), ..f });
    }
    let _hashing = a.hashing.acquire().await;
    let done = blocking(&hub, move |a| {
        let (_, hash) = a.db(|db| db.find(&u.email))?.ok_or_else(|| Fail::new(401, None, "the session has ended: sign in again"))?;
        if !verify_password(&hash, &r.current) {
            a.failed(&throttle, now());
            // 403, not 401: the session is fine, the password isn't.
            return Err(Fail::new(403, Some("current"), "That isn't your current password."));
        }
        a.succeeded(&throttle);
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
