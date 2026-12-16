//! The game servers' routes: which account a player's SixM key is linked to,
//! and each account's game progress (its profile), so progress follows the
//! player from one official server to another.
//!
//! Only official servers may ask: each request is signed with the server's
//! key (`larp_net::game_api`), and the key must be one the hub takes
//! heartbeats from (a live channel's `servers`, or `extra_server_keys`).
//! The time must be within 5 minutes, and a nonce is taken once.
//!
//! Writes are checked against the version the server last saw: a server
//! holding an older version gets 409 and the profile as it is now.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::body::Bytes;
use axum::extract::{ConnectInfo, Path as UrlPath, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Value, json};

use gameroo_channel::is_hex64;
use larp_net::game_api::{self, CLOCK_SLACK};

use crate::accounts::{Fail, MAX_PROFILE, Written, now};
use crate::serve::{Class, Hub, error, reply};

/// The biggest body: a whole profile, with room for its wrapping.
pub const MAX_BODY: usize = MAX_PROFILE + 16 * 1024;
/// The most keys one lookup may name.
pub const MAX_LOOKUP: usize = 64;
/// Requests a minute one server key may make, and how many at once.
const PER_MIN: f64 = 1800.0;
const BURST: f64 = 600.0;
/// The most nonces kept (a server can't make the hub hold more).
const MAX_NONCES: usize = 200_000;

struct Bucket {
    tokens: f64,
    at: Instant,
}

/// What the game routes keep: nonces seen, and each server key's bucket.
#[derive(Default)]
pub struct Game {
    /// (key, nonce) -> the request's time.
    nonces: Mutex<HashMap<(String, String), u64>>,
    buckets: Mutex<HashMap<String, Bucket>>,
}

impl Game {
    /// Forgets nonces whose requests would be refused for their time anyway.
    pub fn tidy(&self, at: u64) {
        self.nonces.lock().unwrap().retain(|_, t| t.abs_diff(at) <= CLOCK_SLACK + 60);
        let now = Instant::now();
        self.buckets.lock().unwrap().retain(|_, b| now.duration_since(b.at).as_secs_f64() < BURST * 60.0 / PER_MIN);
    }

    fn take(&self, key: &str) -> Result<(), Response> {
        let mut all = self.buckets.lock().unwrap();
        let now = Instant::now();
        let b = all.entry(key.to_owned()).or_insert(Bucket { tokens: BURST, at: now });
        b.tokens = (b.tokens + now.duration_since(b.at).as_secs_f64() * PER_MIN / 60.0).min(BURST);
        b.at = now;
        if b.tokens >= 1.0 {
            b.tokens -= 1.0;
            return Ok(());
        }
        let mut r = error(StatusCode::TOO_MANY_REQUESTS, "too many requests from this server");
        r.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(1));
        Err(r)
    }
}

fn header_of<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
    headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or("").trim()
}

/// The server key that signed this request, if it may ask: signed by its key,
/// an allowed key, on time, not seen before, and within its rate.
fn server(hub: &Hub, method: &Method, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Result<String, Response> {
    let key = header_of(headers, game_api::KEY).to_ascii_lowercase();
    let nonce = header_of(headers, game_api::NONCE);
    let sig = header_of(headers, game_api::SIG);
    let time = header_of(headers, game_api::TIME).parse::<u64>().ok();
    let (true, Some(time), true, 128) = (is_hex64(&key), time, (16..=64).contains(&nonce.len()) && nonce.bytes().all(|b| b.is_ascii_hexdigit()), sig.len())
    else {
        return Err(error(StatusCode::UNAUTHORIZED, "a game server's request is signed (larp_net::game_api)"));
    };
    let signed = game_api::message(&key, time, nonce, method.as_str(), uri.path(), body);
    if !larp_net::identity::verify(&key, &signed, sig) {
        return Err(error(StatusCode::UNAUTHORIZED, "not signed by its key"));
    }
    if !hub.is_server(&key) {
        return Err(error(StatusCode::FORBIDDEN, "this server's key is not on the hub's list"));
    }
    let now = now();
    if time.abs_diff(now) > CLOCK_SLACK {
        return Err(error(StatusCode::BAD_REQUEST, "the time is off (check the server's clock)"));
    }
    {
        let mut seen = hub.game.nonces.lock().unwrap();
        if seen.len() >= MAX_NONCES {
            return Err(error(StatusCode::SERVICE_UNAVAILABLE, "busy: try again"));
        }
        if seen.insert((key.clone(), nonce.to_ascii_lowercase()), time).is_some() {
            return Err(error(StatusCode::UNAUTHORIZED, "this request was seen before"));
        }
    }
    hub.game.take(&key)?;
    Ok(key)
}

/// The common start of a game route: the address's bucket, accounts on, the signature.
pub(crate) fn admit(hub: &Hub, peer: SocketAddr, method: &Method, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Result<String, Response> {
    hub.admit(peer, headers, Class::Game)?;
    if hub.accounts.is_none() {
        return Err(error(StatusCode::NOT_FOUND, "accounts are off on this hub"));
    }
    server(hub, method, uri, headers, body)
}

fn fail(f: Fail) -> Response {
    let status = StatusCode::from_u16(f.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    error(status, f.message)
}

/// Runs `f` on a blocking thread with the account store.
async fn blocking<T: Send + 'static>(hub: &Arc<Hub>, f: impl FnOnce(&crate::accounts::Db) -> Result<T, Fail> + Send + 'static) -> Result<T, Response> {
    let hub = hub.clone();
    let done = tokio::task::spawn_blocking(move || match &hub.accounts {
        Some(a) => a.with_db(f),
        None => Err(Fail::new(404, None, "accounts are off on this hub")),
    })
    .await;
    match done {
        Ok(r) => r.map_err(fail),
        Err(_) => Err(error(StatusCode::INTERNAL_SERVER_ERROR, "the request failed")),
    }
}

#[derive(Deserialize)]
struct Lookup {
    keys: Vec<String>,
}

/// `POST /v1/game/lookup {keys: [...]}`: for each SixM key, the enabled
/// account it is linked to (`{account, display_name}`), or null.
pub async fn lookup(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
    if let Err(r) = admit(&hub, peer, &method, &uri, &headers, &body) {
        return r;
    }
    let Ok(asked) = serde_json::from_slice::<Lookup>(&body) else { return error(StatusCode::BAD_REQUEST, "the body is {\"keys\": [\"<64 hex>\", ...]}") };
    if asked.keys.len() > MAX_LOOKUP {
        return error(StatusCode::BAD_REQUEST, format!("at most {MAX_LOOKUP} keys at once"));
    }
    let keys: Vec<String> = asked.keys.iter().map(|k| k.trim().to_ascii_lowercase()).collect();
    if let Some(bad) = keys.iter().find(|k| !is_hex64(k)) {
        return error(StatusCode::BAD_REQUEST, format!("`{bad}` is not a SixM key (64 hex digits)"));
    }
    let found = blocking(&hub, move |db| {
        let mut out = serde_json::Map::new();
        for k in keys {
            let v = db.linked(&k)?.map_or(Value::Null, |l| json!(l));
            out.insert(k, v);
        }
        Ok(out)
    })
    .await;
    match found {
        Ok(players) => reply(StatusCode::OK, json!({ "players": players })),
        Err(r) => r,
    }
}

/// An account named in a path: a positive whole number.
fn account_id(s: &str) -> Option<i64> {
    (!s.is_empty() && s.len() <= 18 && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse::<i64>().ok()).flatten().filter(|&n| n > 0)
}

/// The account, if it is there and enabled.
fn enabled(db: &crate::accounts::Db, id: i64) -> Result<(), Fail> {
    match db.user(id)? {
        Some(u) if !u.disabled => Ok(()),
        _ => Err(Fail::new(404, None, "no such account")),
    }
}

/// The profile's JSON text as a value (an object; `{}` if it can't be read).
fn data_of(text: &str) -> Value {
    serde_json::from_str::<Value>(text).ok().filter(Value::is_object).unwrap_or_else(|| json!({}))
}

/// `GET /v1/game/profile/<account>`: `{data, version}`; `{}` and 0 if
/// nothing was written yet.
pub async fn get_profile(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, method: Method, uri: Uri, headers: HeaderMap, UrlPath(account): UrlPath<String>) -> Response {
    if let Err(r) = admit(&hub, peer, &method, &uri, &headers, b"") {
        return r;
    }
    let Some(id) = account_id(&account) else { return error(StatusCode::NOT_FOUND, "no such account") };
    let found = blocking(&hub, move |db| {
        enabled(db, id)?;
        db.profile(id)
    })
    .await;
    match found {
        Ok(Some(p)) => reply(StatusCode::OK, json!({ "data": data_of(&p.data), "version": p.version })),
        Ok(None) => reply(StatusCode::OK, json!({ "data": {}, "version": 0 })),
        Err(r) => r,
    }
}

#[derive(Deserialize)]
struct Put {
    data: Value,
    version: u64,
}

/// `PUT /v1/game/profile/<account> {data, version}`: writes the profile if
/// `version` is the one kept (`{version}`: the new one), else 409 with the
/// profile as it is (`{error, data, version}`).
pub async fn put_profile(
    State(hub): State<Arc<Hub>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    UrlPath(account): UrlPath<String>,
    body: Bytes,
) -> Response {
    let by = match admit(&hub, peer, &method, &uri, &headers, &body) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let Some(id) = account_id(&account) else { return error(StatusCode::NOT_FOUND, "no such account") };
    let Ok(put) = serde_json::from_slice::<Put>(&body) else { return error(StatusCode::BAD_REQUEST, "the body is {\"data\": {...}, \"version\": n}") };
    if !put.data.is_object() {
        return error(StatusCode::BAD_REQUEST, "data is a JSON object");
    }
    let text = put.data.to_string();
    if text.len() > MAX_PROFILE {
        return error(StatusCode::PAYLOAD_TOO_LARGE, format!("a profile is at most {} KiB", MAX_PROFILE / 1024));
    }
    let written = blocking(&hub, move |db| {
        enabled(db, id)?;
        db.write_profile(id, &text, put.version, &by, now())
    })
    .await;
    match written {
        Ok(Written::Done(version)) => reply(StatusCode::OK, json!({ "version": version })),
        Ok(Written::Stale(p)) => {
            reply(StatusCode::CONFLICT, json!({ "error": "the profile has changed since: load it again", "data": data_of(&p.data), "version": p.version }))
        }
        Err(r) => r,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_ids_are_plain_numbers() {
        assert_eq!(account_id("17"), Some(17));
        for bad in ["", "0", "-1", "1e3", "abc", "9999999999999999999", " 1"] {
            assert_eq!(account_id(bad), None, "{bad:?}");
        }
    }
}
