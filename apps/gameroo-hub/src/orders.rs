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
use serde_json::json;

use crate::serve::{Class, Hub, error, reply};

/// What may be ordered: restart with the server's countdown, restart at
/// once, call a restart off, restart the GameRoo resource.
pub const WORDS: [&str; 4] = ["restart", "restart_now", "restart_cancel", "restart_gameroo"];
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
        let Some(word) = WORDS.iter().copied().find(|w| *w == word) else { return false };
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

#[derive(Deserialize)]
struct Order {
    order: String,
}

/// `POST /v1/staff/servers/<key>/order {order}`: a super admin's order for a
/// server that is online now. The server has it within a few seconds.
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
    let Some(name) = hub.listed_name(&key) else { return error(StatusCode::CONFLICT, "That server isn't online.") };
    if !hub.orders.put(&key, &want.order, crate::accounts::now()) {
        return error(StatusCode::BAD_REQUEST, format!("the order is one of {}", WORDS.join(", ")));
    }
    println!("server {name} ({}): {} ordered by super admin {}", &key[..key.len().min(8)], want.order, me.id);
    reply(StatusCode::OK, json!({ "ok": true }))
}

#[cfg(test)]
mod tests {
    use super::*;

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
