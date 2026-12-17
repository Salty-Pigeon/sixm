//! Orders for the official game servers, given by a super admin on the
//! admin page: restart the server (with its countdown, at once, or not after
//! all) or restart its GameRoo resource.
//!
//! The hub never reaches out to a server. An order waits here, in memory,
//! until the server next asks after its queue (`POST /v1/game/queue`, every
//! few seconds, signed with the server's key): the answer carries it, once.
//! One the server didn't fetch within [`KEEP`] seconds is dropped, so a
//! server that was away doesn't restart long after somebody asked.
//!
//! The words are a short fixed list ([`WORDS`]): a server acts on those and
//! on nothing else, whatever the hub sends (`apps/sixm-server/src/queue.rs`).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::{ConnectInfo, Path as UrlPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::serve::{Class, Hub, error, reply};

/// What may be ordered: restart with the server's countdown, restart at
/// once, call a restart off, restart the GameRoo resource.
pub const WORDS: [&str; 4] = ["restart", "restart_now", "restart_cancel", "restart_gameroo"];
/// What may be ordered of a server's keeper (`crate::keeper`), the helper on
/// its machine: start the server, stop it, put the previous GameRoo back.
pub const KEEPER_WORDS: [&str; 3] = ["start", "stop", "rollback_gameroo"];
/// Seconds a keeper counts as there after it last asked.
pub const KEEPER_FRESH: u64 = 30;
/// Seconds an order waits for its server.
pub const KEEP: u64 = 30;
/// The most orders waiting for one server.
const MOST: usize = 4;

/// The orders waiting, by server key.
#[derive(Default)]
pub struct Orders(Mutex<HashMap<String, Vec<(&'static str, u64)>>>);

impl Orders {
    /// Keeps `word` for `server`. False for a word that isn't one. The same
    /// word again is one order, and the oldest gives way past [`MOST`].
    pub fn put(&self, server: &str, word: &str, at: u64) -> bool {
        let Some(word) = WORDS.iter().chain(&KEEPER_WORDS).copied().find(|w| *w == word) else { return false };
        let mut all = self.0.lock().unwrap();
        let list = all.entry(server.to_owned()).or_default();
        list.retain(|(w, t)| *w != word && at.saturating_sub(*t) <= KEEP);
        if list.len() >= MOST {
            list.remove(0);
        }
        list.push((word, at));
        true
    }

    /// The orders `server` is owed now, oldest first: each is given once.
    pub fn take(&self, server: &str, at: u64) -> Vec<&'static str> {
        let Some(list) = self.0.lock().unwrap().remove(server) else { return Vec::new() };
        list.into_iter().filter(|(_, t)| at.saturating_sub(*t) <= KEEP).map(|(w, _)| w).collect()
    }
}

/// Seconds what a server said of itself is kept after it last said it.
const ABOUT_KEEP: u64 = 120;
/// The most resources kept of one server.
const MOST_RESOURCES: usize = 48;

/// A short plain word from a server: a version, a name or a commit.
fn word(v: &Value) -> Option<String> {
    let s = v.as_str()?;
    (!s.is_empty() && s.len() <= 40 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b))).then(|| s.to_owned())
}

/// What each server last said of itself with its queue question (`about`):
/// its build, its commit, whether it takes orders, and its running
/// resources' versions. For the admin page; a server that says nothing (an
/// older one) has no entry.
#[derive(Default)]
pub struct Abouts(Mutex<HashMap<String, (Value, u64)>>);

impl Abouts {
    /// Keeps what `server` said, cut down to the fields and sizes known here.
    pub fn put(&self, server: &str, said: &Value, at: u64) {
        let mut about = Map::new();
        if let Some(n) = said.get("build").and_then(Value::as_u64) {
            about.insert("build".into(), json!(n));
        }
        if let Some(c) = said.get("commit").and_then(word) {
            about.insert("commit".into(), json!(c));
        }
        about.insert("orders".into(), json!(said.get("orders") == Some(&Value::Bool(true))));
        let resources: Map<String, Value> = said
            .get("resources")
            .and_then(Value::as_object)
            .map(|r| r.iter().filter_map(|(k, v)| Some((word(&json!(k))?, json!(word(v)?)))).take(MOST_RESOURCES).collect())
            .unwrap_or_default();
        about.insert("resources".into(), Value::Object(resources));
        self.0.lock().unwrap().insert(server.to_owned(), (Value::Object(about), at));
    }

    /// What every server said lately, by key.
    pub fn all(&self, at: u64) -> Map<String, Value> {
        let mut all = self.0.lock().unwrap();
        all.retain(|_, (_, t)| at.saturating_sub(*t) <= ABOUT_KEEP);
        all.iter().map(|(k, (v, _))| (k.clone(), v.clone())).collect()
    }
}

/// What each server's keeper last said (`crate::keeper`): whether the server
/// runs, and the GameRoo version it has and could go back to.
#[derive(Default)]
pub struct Keepers(Mutex<HashMap<String, (Value, u64)>>);

impl Keepers {
    /// Keeps what `server`'s keeper said, cut down to the fields known here.
    pub fn put(&self, server: &str, said: &Value, at: u64) {
        let version = |k: &str| said.get("gameroo").and_then(|g| g.get(k)).and_then(word);
        let kept = json!({
            "name": said.get("name").and_then(word),
            "running": said.get("running") == Some(&Value::Bool(true)),
            "gameroo": { "current": version("current"), "previous": version("previous") },
        });
        self.0.lock().unwrap().insert(server.to_owned(), (kept, at));
    }

    /// What `server`'s keeper said, if it asked in the last [`KEEPER_FRESH`] seconds.
    pub fn of(&self, server: &str, at: u64) -> Option<Value> {
        self.0.lock().unwrap().get(server).filter(|(_, t)| at.saturating_sub(*t) <= KEEPER_FRESH).map(|(v, _)| v.clone())
    }

    /// Every keeper heard lately, by its server's key.
    pub fn all(&self, at: u64) -> Map<String, Value> {
        let mut all = self.0.lock().unwrap();
        all.retain(|_, (_, t)| at.saturating_sub(*t) <= KEEPER_FRESH);
        all.iter().map(|(k, (v, _))| (k.clone(), v.clone())).collect()
    }
}

/// `POST /v1/game/keeper {name, running, gameroo: {current, previous}}`,
/// signed with the server's key as the other game routes: `{orders}`, what a
/// super admin ordered of this server's keeper since it last asked.
pub async fn keeper(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, method: axum::http::Method, uri: axum::http::Uri, headers: HeaderMap, body: Bytes) -> Response {
    let server = match crate::game::admit(&hub, peer, &method, &uri, &headers, &body) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let Ok(said) = serde_json::from_slice::<Value>(&body) else { return error(StatusCode::BAD_REQUEST, "the body is {\"name\", \"running\", \"gameroo\": {\"current\", \"previous\"}}") };
    let at = crate::accounts::now();
    hub.keepers.put(&server, &said, at);
    reply(StatusCode::OK, json!({ "orders": hub.keeper_orders.take(&server, at) }))
}

/// `GET /v1/staff/servers`: what each server said of itself in the last two
/// minutes, and what each keeper said in the last half minute. Super admins
/// only. `{servers: {<key>: {build, commit, orders, resources: {<name>:
/// <version>}}}, keepers: {<key>: {name, title, running, gameroo: {current,
/// previous}, with: [<key>, ...]}}}`. `title` is the server's name in the
/// channel, if it is in one; `with` is the servers a rollback takes along
/// (the others of its channel).
pub async fn about(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap) -> Response {
    if let Err(r) = crate::auth::accounts(&hub).and_then(|_| hub.admit(peer, &headers, Class::Read)) {
        return r;
    }
    if let Err(r) = crate::admin::super_admin(&hub, &headers).await {
        return r;
    }
    let at = crate::accounts::now();
    let mut keepers = hub.keepers.all(at);
    for (key, k) in keepers.iter_mut() {
        let with: Vec<String> = hub.group_of(key).into_iter().filter(|other| other != key).collect();
        k["with"] = json!(with);
        k["title"] = json!(hub.channel_name(key));
    }
    reply(StatusCode::OK, json!({ "servers": hub.abouts.all(at), "keepers": keepers }))
}

/// Why `word` can't be given to the keeper of `key` and of those it takes
/// along, or the keys it goes to.
fn keeper_targets(hub: &Hub, key: &str, word: &str, at: u64) -> Result<Vec<String>, String> {
    let Some(mine) = hub.keepers.of(key, at) else { return Err("No helper answers for that server: it can only be restarted from here.".into()) };
    if word != "rollback_gameroo" {
        return Ok(vec![key.to_owned()]);
    }
    // A rollback takes the whole channel along, so its servers stay alike.
    let to = mine["gameroo"]["previous"].as_str().ok_or("No earlier GameRoo version is kept for that server yet.")?.to_owned();
    let group = hub.group_of(key);
    for other in &group {
        let theirs = hub.keepers.of(other, at).ok_or("A server that goes back with it has no helper answering: nothing was rolled back.")?;
        if theirs["gameroo"]["previous"].as_str() != Some(to.as_str()) {
            return Err(format!("The servers that go back together don't keep the same earlier version ({to} here): nothing was rolled back."));
        }
    }
    Ok(group)
}

#[derive(Deserialize)]
struct Order {
    order: String,
}

/// `POST /v1/staff/servers/<key>/order {order}`: a super admin's order. One
/// of [`WORDS`] is for a server that is online now; one of [`KEEPER_WORDS`]
/// is for its keeper, which must have asked lately. Either has it within a
/// few seconds. `rollback_gameroo` goes to every server of the channel, or
/// to none.
pub async fn order(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, UrlPath(key): UrlPath<String>, body: Bytes) -> Response {
    if let Err(r) = crate::auth::accounts(&hub).and_then(|_| hub.admit(peer, &headers, Class::Auth)) {
        return r;
    }
    let me = match crate::admin::super_admin(&hub, &headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Ok(want) = serde_json::from_slice::<Order>(&body) else { return error(StatusCode::BAD_REQUEST, format!("the body is {{\"order\": one of {}}}", WORDS.join(", "))) };
    let key = key.trim().to_ascii_lowercase();
    let at = crate::accounts::now();
    if KEEPER_WORDS.contains(&want.order.as_str()) {
        let targets = match keeper_targets(&hub, &key, &want.order, at) {
            Ok(t) => t,
            Err(why) => return error(StatusCode::CONFLICT, why),
        };
        for k in &targets {
            hub.keeper_orders.put(k, &want.order, at);
            println!("server {} ({}): {} ordered of its keeper by super admin {}", hub.channel_name(k).unwrap_or_default(), &k[..k.len().min(8)], want.order, me.id);
        }
        return reply(StatusCode::OK, json!({ "ok": true, "servers": targets.len() }));
    }
    if !WORDS.contains(&want.order.as_str()) {
        return error(StatusCode::BAD_REQUEST, format!("the order is one of {}, {}", WORDS.join(", "), KEEPER_WORDS.join(", ")));
    }
    let Some(name) = hub.listed_name(&key) else { return error(StatusCode::CONFLICT, "That server isn't online.") };
    hub.orders.put(&key, &want.order, at);
    println!("server {name} ({}): {} ordered by super admin {}", &key[..key.len().min(8)], want.order, me.id);
    reply(StatusCode::OK, json!({ "ok": true }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_server_says_of_itself_is_cut_down_and_lapses() {
        let a = Abouts::default();
        let long = "x".repeat(41);
        a.put("k", &json!({ "build": 193, "commit": "abc1234", "orders": true, "junk": [1], "resources": { "gameroo": "0.35", "chat": "1.2", "bad name": "1", "odd": "<b>", "long": long, "n": 7 } }), 100);
        a.put("old", &json!({ "commit": "<script>", "orders": "yes" }), 100);
        let all = a.all(150);
        assert_eq!(all["k"], json!({ "build": 193, "commit": "abc1234", "orders": true, "resources": { "chat": "1.2", "gameroo": "0.35" } }));
        assert_eq!(all["old"], json!({ "orders": false, "resources": {} }));
        a.put("k", &json!({ "build": 194 }), 200);
        let all = a.all(221);
        assert_eq!((all.len(), &all["k"]["build"]), (1, &json!(194)), "the silent one is forgotten");
    }

    #[test]
    fn an_order_is_given_once_to_its_own_server_and_lapses() {
        let o = Orders::default();
        assert!(o.put("a", "restart", 100));
        assert!(!o.put("a", "rm -rf", 100), "only the listed words");
        assert!(!o.put("a", "", 100));
        assert_eq!(o.take("b", 101), Vec::<&str>::new(), "another server gets nothing");
        assert_eq!(o.take("a", 101), vec!["restart"]);
        assert_eq!(o.take("a", 102), Vec::<&str>::new(), "once");
        // Not fetched in time: dropped.
        assert!(o.put("a", "restart_now", 200));
        assert_eq!(o.take("a", 200 + KEEP + 1), Vec::<&str>::new());
        // The same word twice is one order; the order asked is kept.
        for w in ["restart", "restart_gameroo", "restart"] {
            assert!(o.put("a", w, 300));
        }
        assert_eq!(o.take("a", 301), vec!["restart_gameroo", "restart"]);
        // Never more than a few wait.
        for (i, w) in WORDS.iter().cycle().take(20).enumerate() {
            o.put("a", w, 400 + i as u64 / 10);
        }
        assert!(o.take("a", 402).len() <= MOST);
    }
}
