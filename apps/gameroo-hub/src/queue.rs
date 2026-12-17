//! The queue for a full official server. A player waits in the launcher;
//! the game server asks who to let in and holds a slot for that SixM key.
//!
//! - The launcher joins with the player's SixM key, proven by a signature
//!   (`gameroo_channel::account::queue_message`). The account is the one the
//!   key is linked to, as on a game server; a key linked to none is a guest.
//! - Order: the highest tier first, guests after every account, and first
//!   come first served within a tier. The tier is the one the account had
//!   when it joined the queue.
//! - A game server says how many slots are free and who is playing
//!   (`POST /v1/game/queue`). The hub answers with the keys to hold a slot
//!   for, each for [`HOLD`] seconds from when it was let in, and how many
//!   still wait.
//! - A launcher that stops asking for [`POLL_GONE`] seconds loses its place.
//!   A player let in who doesn't join in time leaves the queue; [`STRIKES`]
//!   of those in a row and the key waits [`COOLDOWN`] seconds.
//!
//! The queue is kept in memory and written to `data_dir/queue.json` when it
//! changed (at each tidy, and when the hub stops), so a restart keeps it.

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::{ConnectInfo, Path as UrlPath, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::Response;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use gameroo_channel::account::queue_message;
use gameroo_channel::is_hex64;

use crate::accounts::{self, Fail, now};
use crate::serve::{Class, Hub, error, reply};

/// The most players waiting for one server.
pub const MAX_QUEUE: usize = 200;
/// A waiting player whose launcher hasn't asked for this long is gone.
pub const POLL_GONE: u64 = 45;
/// How long a player let in has to join.
pub const HOLD: u64 = 180;
/// This many no-shows in a row, and the key waits [`COOLDOWN`].
pub const STRIKES: u32 = 2;
pub const COOLDOWN: u64 = 300;
/// A no-show is forgotten after this long.
const STRIKE_KEPT: u64 = 3600;
/// A join's signed time may be this far from the hub's clock.
pub const SIGN_SLACK: u64 = 300;
/// What a server said is shown for this long after it last asked.
pub const SERVER_FRESH: u64 = 20;
/// The wait is guessed from the players let in during this long.
const RATE_WINDOW: u64 = 900;
/// The most bodies: a join, and a server's list of who is playing.
pub const MAX_JOIN_BODY: usize = 1024;
pub const MAX_SERVER_BODY: usize = 96 * 1024;
const MAX_PLAYERS: usize = 1100;
/// The header a launcher names its place with.
pub const TICKET: &str = "x-gameroo-ticket";

/// A guest's rank: below every account's tier.
pub const GUEST: i64 = -1;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct Entry {
    key: String,
    /// The account the key was linked to (none: a guest).
    account: Option<String>,
    /// The tier, or [`GUEST`].
    rank: i64,
    server: String,
    joined: u64,
    /// Breaks ties between players who joined in the same second.
    seq: u64,
    /// The SHA-256 of the ticket (hex): the ticket itself is not kept.
    ticket: String,
    /// When the launcher last asked.
    seen: u64,
    /// Let in: a slot is held until then.
    ready_until: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
struct Strike {
    count: u32,
    at: u64,
    /// The key may not queue until then.
    until: u64,
}

#[derive(Default)]
struct Server {
    /// When players were last let in, newest last.
    admits: VecDeque<u64>,
    /// What it last said, and when.
    free: u32,
    asked: u64,
}

/// A player's place, as the launcher is told.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Place {
    /// `waiting`, or `ready`: a slot is held, join now.
    pub state: &'static str,
    pub server: String,
    /// 1 is next. 0 once ready.
    pub position: usize,
    /// How many wait for this server.
    pub of: usize,
    pub tier: u32,
    pub guest: bool,
    /// A guess at the wait in seconds, once enough players were let in to tell.
    pub eta: Option<u64>,
    /// Ready: the seconds left to join.
    pub left: Option<u64>,
}

#[derive(Debug, PartialEq)]
pub enum Refused {
    /// Too many no-shows: the seconds to wait.
    Cooldown(u64),
    Full,
}

/// A queue's numbers for the server list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Counts {
    pub queued: usize,
    /// Free slots, if the server said so lately.
    pub free: Option<u32>,
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    entries: Vec<Entry>,
    strikes: HashMap<String, Strike>,
    seq: u64,
}

/// Every server's queue.
#[derive(Default)]
pub struct Queues {
    entries: Vec<Entry>,
    strikes: HashMap<String, Strike>,
    servers: HashMap<String, Server>,
    seq: u64,
    dirty: bool,
}

fn order(e: &Entry) -> (std::cmp::Reverse<i64>, u64, u64) {
    (std::cmp::Reverse(e.rank), e.joined, e.seq)
}

impl Queues {
    /// The queues in `text` (as [`Queues::saved`] wrote them). Each launcher
    /// gets [`POLL_GONE`] from `at` to ask again.
    pub fn load(text: &str, at: u64) -> Queues {
        let saved: Saved = serde_json::from_str(text).unwrap_or_default();
        let mut q = Queues { entries: saved.entries, strikes: saved.strikes, seq: saved.seq, ..Queues::default() };
        q.entries.retain(|e| is_hex64(&e.key) && is_hex64(&e.server) && is_hex64(&e.ticket));
        for e in &mut q.entries {
            e.seen = at;
        }
        q
    }

    /// The queues as text, if they changed since the last time.
    pub fn saved(&mut self) -> Option<String> {
        if !std::mem::take(&mut self.dirty) {
            return None;
        }
        let saved = Saved { entries: self.entries.clone(), strikes: self.strikes.clone(), seq: self.seq };
        serde_json::to_string(&saved).ok()
    }

    /// Those waiting for `server`, next first.
    fn waiting(&self, server: &str) -> Vec<&Entry> {
        let mut all: Vec<&Entry> = self.entries.iter().filter(|e| e.server == server && e.ready_until.is_none()).collect();
        all.sort_by_key(|e| order(e));
        all
    }

    /// Drops launchers that went quiet and players who didn't join in time.
    pub fn expire(&mut self, at: u64) {
        let before = self.entries.len();
        let mut late = Vec::new();
        self.entries.retain(|e| match e.ready_until {
            Some(until) if until <= at => {
                late.push(e.key.clone());
                false
            }
            Some(_) => true,
            None => at.saturating_sub(e.seen) <= POLL_GONE,
        });
        for key in late {
            let s = self.strikes.entry(key).or_default();
            s.count += 1;
            s.at = at;
            if s.count >= STRIKES {
                s.count = 0;
                s.until = at + COOLDOWN;
            }
        }
        self.strikes.retain(|_, s| s.until > at || at.saturating_sub(s.at) <= STRIKE_KEPT);
        self.dirty |= self.entries.len() != before;
    }

    fn place(&self, e: &Entry, at: u64) -> Place {
        let waiting = self.waiting(&e.server);
        let position = waiting.iter().position(|w| w.key == e.key).map_or(0, |i| i + 1);
        let eta = (position > 0).then(|| self.eta(&e.server, position, at)).flatten();
        Place {
            state: if e.ready_until.is_some() { "ready" } else { "waiting" },
            server: e.server.clone(),
            position,
            of: waiting.len(),
            tier: e.rank.max(0) as u32,
            guest: e.rank == GUEST,
            eta,
            left: e.ready_until.map(|u| u.saturating_sub(at)),
        }
    }

    /// A guess at the wait of whoever is at `position`: as long as that many
    /// players took to be let in lately.
    fn eta(&self, server: &str, position: usize, at: u64) -> Option<u64> {
        let s = self.servers.get(server)?;
        let lately: Vec<u64> = s.admits.iter().copied().filter(|t| at.saturating_sub(*t) <= RATE_WINDOW).collect();
        if lately.len() < 2 {
            return None;
        }
        let span = at.saturating_sub(lately[0]).max(60);
        Some(position as u64 * span / lately.len() as u64)
    }

    /// Puts `key` in `server`'s queue, or gives it back the place it has.
    /// Queueing for another server gives up the place in the first.
    pub fn join(&mut self, server: &str, key: &str, account: Option<&str>, rank: i64, ticket: &str, at: u64) -> Result<Place, Refused> {
        self.expire(at);
        if let Some(s) = self.strikes.get(key).filter(|s| s.until > at) {
            return Err(Refused::Cooldown(s.until - at));
        }
        let mine = |e: &Entry| e.key == key || (account.is_some() && e.account.as_deref() == account);
        self.dirty = true;
        // The place it has here is kept: the launcher was restarted, or the
        // player is at another PC of theirs. Any other place of theirs goes.
        let here = self.entries.iter().filter(|e| mine(e) && e.server == server).min_by_key(|e| (e.ready_until.is_none(), order(e))).cloned();
        self.entries.retain(|e| !mine(e));
        if let Some(mut e) = here {
            e.key = key.to_owned();
            e.account = account.map(str::to_owned);
            e.ticket = ticket.to_owned();
            e.seen = at;
            self.entries.push(e.clone());
            return Ok(self.place(&e, at));
        }
        if self.entries.iter().filter(|e| e.server == server).count() >= MAX_QUEUE {
            return Err(Refused::Full);
        }
        self.seq += 1;
        let e = Entry {
            key: key.to_owned(),
            account: account.map(str::to_owned),
            rank,
            server: server.to_owned(),
            joined: at,
            seq: self.seq,
            ticket: ticket.to_owned(),
            seen: at,
            ready_until: None,
        };
        self.entries.push(e.clone());
        Ok(self.place(&e, at))
    }

    /// The place `ticket` names, if it still has one. Asking keeps it.
    pub fn place_of(&mut self, ticket: &str, at: u64) -> Option<Place> {
        self.expire(at);
        let e = self.entries.iter_mut().find(|e| e.ticket == ticket)?;
        e.seen = at;
        let e = e.clone();
        Some(self.place(&e, at))
    }

    /// Gives up the place `ticket` names. Whether there was one.
    pub fn leave(&mut self, ticket: &str) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| e.ticket != ticket);
        self.dirty |= self.entries.len() != before;
        self.entries.len() != before
    }

    /// A game server asks: `free` slots nobody holds, and `players` in it.
    /// The keys it holds a slot for with the seconds each has left, and how
    /// many still wait.
    pub fn serve(&mut self, server: &str, free: u32, players: &HashSet<String>, at: u64) -> (Vec<(String, u64)>, usize) {
        self.expire(at);
        // Whoever is in needs no place; one who was let in showed up.
        let before = self.entries.len();
        let mut came = Vec::new();
        self.entries.retain(|e| {
            let here = e.server == server && players.contains(&e.key);
            if here && e.ready_until.is_some() {
                came.push(e.key.clone());
            }
            !here
        });
        for key in came {
            self.strikes.remove(&key);
        }
        // A slot already held for someone is not free for the next.
        let held = self.entries.iter().filter(|e| e.server == server && e.ready_until.is_some()).count();
        let room = (free as usize).saturating_sub(held);
        let next: Vec<u64> = self.waiting(server).iter().take(room).map(|e| e.seq).collect();
        let state = self.servers.entry(server.to_owned()).or_default();
        state.free = free;
        state.asked = at;
        for e in self.entries.iter_mut().filter(|e| next.contains(&e.seq)) {
            e.ready_until = Some(at + HOLD);
            state.admits.push_back(at);
        }
        while state.admits.len() > 64 || state.admits.front().is_some_and(|t| at.saturating_sub(*t) > RATE_WINDOW) {
            state.admits.pop_front();
        }
        self.dirty |= !next.is_empty() || self.entries.len() != before;
        let ready = self.entries.iter().filter(|e| e.server == server).filter_map(|e| Some((e.key.clone(), e.ready_until?.saturating_sub(at)))).collect();
        (ready, self.waiting(server).len())
    }

    /// `server`'s numbers for the server list.
    pub fn counts(&self, server: &str, at: u64) -> Counts {
        let queued = self.entries.iter().filter(|e| e.server == server && e.ready_until.is_none() && at.saturating_sub(e.seen) <= POLL_GONE).count();
        let free = self.servers.get(server).filter(|s| at.saturating_sub(s.asked) <= SERVER_FRESH).map(|s| s.free);
        Counts { queued, free }
    }
}

/// The hub's queues and where they are kept.
pub struct Queue {
    queues: Mutex<Queues>,
    path: PathBuf,
}

impl Queue {
    pub fn open(data_dir: &Path) -> Queue {
        let path = data_dir.join("queue.json");
        let queues = std::fs::read_to_string(&path).map(|t| Queues::load(&t, now())).unwrap_or_default();
        Queue { queues: Mutex::new(queues), path }
    }

    fn with<T>(&self, f: impl FnOnce(&mut Queues) -> T) -> T {
        f(&mut self.queues.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn counts(&self, server: &str) -> Counts {
        self.with(|q| q.counts(server, now()))
    }

    /// Drops what ran out, and writes the queues if they changed.
    pub fn tidy(&self) {
        let text = self.with(|q| {
            q.expire(now());
            q.saved()
        });
        if let Some(text) = text
            && let Err(e) = crate::serve::write_atomic(&self.path, text.as_bytes())
        {
            eprintln!("{}: {e}", self.path.display());
        }
    }
}

fn ticket_of(headers: &HeaderMap) -> Option<String> {
    let t = headers.get(TICKET)?.to_str().ok()?.trim();
    (!t.is_empty() && t.len() <= 128).then(|| gameroo_channel::sha256_hex(t.as_bytes()))
}

fn place_json(p: &Place) -> Value {
    serde_json::to_value(p).unwrap_or_default()
}

#[derive(Deserialize)]
struct Join {
    key: String,
    time: u64,
    sig: String,
}

/// `POST /v1/queue/<server> {key, time, sig}`: a place in `server`'s queue
/// for the SixM key, which signed `queue_message(server, key, time)`.
/// `{ticket, ...place}`; the ticket names the place from then on.
pub async fn join(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, UrlPath(server): UrlPath<String>, body: Bytes) -> Response {
    if let Err(r) = crate::auth::accounts(&hub).and_then(|_| hub.admit(peer, &headers, Class::Auth)) {
        return r;
    }
    let server = server.to_ascii_lowercase();
    if !is_hex64(&server) || !hub.is_server(&server) {
        return error(StatusCode::NOT_FOUND, "no such server");
    }
    if !hub.is_listed(&server) {
        return error(StatusCode::CONFLICT, "That server is offline.");
    }
    let Ok(want) = serde_json::from_slice::<Join>(&body) else { return error(StatusCode::BAD_REQUEST, "the body is {\"key\", \"time\", \"sig\"}") };
    let key = want.key.trim().to_ascii_lowercase();
    if !is_hex64(&key) {
        return error(StatusCode::BAD_REQUEST, "key is a SixM key (64 hex digits)");
    }
    let at = now();
    if want.time.abs_diff(at) > SIGN_SLACK {
        return error(StatusCode::BAD_REQUEST, "the time is off (check this PC's clock)");
    }
    if !larp_net::identity::verify(&key, &queue_message(&server, &key, want.time), want.sig.trim()) {
        return error(StatusCode::UNAUTHORIZED, "not signed by the SixM key");
    }
    // Who the key is, as a game server would be told.
    let looked = {
        let key = key.clone();
        crate::auth::blocking(&hub, move |a| {
            a.db(|db| {
                let Some(l) = db.linked(&key)? else { return Ok(None) };
                let id: i64 = l.account.parse().map_err(|_| Fail::new(500, None, "the account store failed; try again later"))?;
                Ok(Some((l.account, accounts::tier(db.level(id)?, l.tier_bonus))))
            })
        })
        .await
    };
    let who = match looked {
        Ok(w) => w,
        Err(r) => return r,
    };
    let Ok((ticket, _)) = accounts::new_token() else { return error(StatusCode::INTERNAL_SERVER_ERROR, "the request failed") };
    let hash = gameroo_channel::sha256_hex(ticket.as_bytes());
    let (account, rank) = match &who {
        Some((account, tier)) => (Some(account.as_str()), *tier as i64),
        None => (None, GUEST),
    };
    match hub.queue.with(|q| q.join(&server, &key, account, rank, &hash, at)) {
        Ok(place) => {
            let mut v = place_json(&place);
            v["ticket"] = ticket.into();
            reply(StatusCode::OK, v)
        }
        Err(Refused::Full) => error(StatusCode::CONFLICT, "The queue is full for now. Try again in a few minutes."),
        Err(Refused::Cooldown(wait)) => {
            let mut r = error(StatusCode::TOO_MANY_REQUESTS, format!("You missed your spot twice. You can queue again in {} min.", wait.div_ceil(60)));
            r.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(wait));
            r
        }
    }
}

/// `GET /v1/queue/place` with the ticket in `x-gameroo-ticket`: the place,
/// or 404 once it is gone (joined, gave up, or ran out). Asking keeps it.
pub async fn place(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap) -> Response {
    if let Err(r) = hub.admit(peer, &headers, Class::Queue) {
        return r;
    }
    let Some(ticket) = ticket_of(&headers) else { return error(StatusCode::BAD_REQUEST, "the ticket goes in x-gameroo-ticket") };
    match hub.queue.with(|q| q.place_of(&ticket, now())) {
        Some(p) => reply(StatusCode::OK, place_json(&p)),
        None => error(StatusCode::NOT_FOUND, "no place in a queue"),
    }
}

/// `DELETE /v1/queue/place`: gives the place up.
pub async fn leave(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap) -> Response {
    if let Err(r) = hub.admit(peer, &headers, Class::Queue) {
        return r;
    }
    let Some(ticket) = ticket_of(&headers) else { return error(StatusCode::BAD_REQUEST, "the ticket goes in x-gameroo-ticket") };
    let left = hub.queue.with(|q| q.leave(&ticket));
    reply(StatusCode::OK, json!({ "ok": true, "left": left }))
}

#[derive(Deserialize)]
struct Asked {
    free: u32,
    #[serde(default)]
    players: Vec<String>,
    /// What the server says of itself (`crate::orders::Abouts`); an older
    /// server says nothing.
    #[serde(default)]
    about: Option<Value>,
}

/// `POST /v1/game/queue {free, players: [key, ...], about}`, signed as the other
/// game routes: `{admit: [{key, left}], queued, hold, staff, orders}`. `admit`
/// is every key the server should hold a slot for, with the seconds each has
/// left; `staff`, the keys of the hub's admins; `orders`, what a super admin
/// ordered of the server since it last asked.
pub async fn serve(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
    let server = match crate::game::admit(&hub, peer, &method, &uri, &headers, &body) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let Ok(asked) = serde_json::from_slice::<Asked>(&body) else { return error(StatusCode::BAD_REQUEST, "the body is {\"free\": n, \"players\": [\"<64 hex>\", ...]}") };
    if asked.players.len() > MAX_PLAYERS {
        return error(StatusCode::BAD_REQUEST, format!("at most {MAX_PLAYERS} players"));
    }
    let players: HashSet<String> = asked.players.iter().map(|k| k.trim().to_ascii_lowercase()).filter(|k| is_hex64(k)).collect();
    let (ready, queued) = hub.queue.with(|q| q.serve(&server, asked.free.min(MAX_PLAYERS as u32), &players, now()));
    let admit: Vec<Value> = ready.into_iter().map(|(key, left)| json!({ "key": key, "left": left })).collect();
    let staff = match crate::auth::blocking(&hub, |a| a.db(|db| db.staff_keys())).await {
        Ok(s) => s,
        Err(r) => return r,
    };
    if let Some(about) = &asked.about {
        hub.abouts.put(&server, about, now());
    }
    // What a super admin ordered of this server since it last asked (`crate::orders`).
    let orders = hub.orders.take(&server, now());
    reply(StatusCode::OK, json!({ "admit": admit, "queued": queued, "hold": HOLD, "staff": staff, "orders": orders }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const T: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn key(n: u32) -> String {
        format!("{n:064x}")
    }
    fn ticket(n: u32) -> String {
        format!("{:064x}", 0x7000_0000u32 + n)
    }
    /// Player `n` joins `server`'s queue: an account at `rank`, or a guest.
    fn join(q: &mut Queues, server: &str, n: u32, rank: i64, at: u64) -> Result<Place, Refused> {
        let account = (rank != GUEST).then(|| n.to_string());
        q.join(server, &key(n), account.as_deref(), rank, &ticket(n), at)
    }
    fn none() -> HashSet<String> {
        HashSet::new()
    }
    fn keys(ready: &[(String, u64)]) -> Vec<String> {
        let mut k: Vec<String> = ready.iter().map(|r| r.0.clone()).collect();
        k.sort();
        k
    }

    #[test]
    fn the_highest_tier_goes_first_then_who_came_first_and_guests_last() {
        let mut q = Queues::default();
        // A guest, tier 0, tier 2, tier 0 again, tier 5, in that order.
        for (n, rank) in [(1, GUEST), (2, 0), (3, 2), (4, 0), (5, 5)] {
            join(&mut q, S, n, rank, 100).unwrap();
        }
        let position = |q: &mut Queues, n: u32| q.place_of(&ticket(n), 100).unwrap().position;
        assert_eq!([5, 3, 2, 4, 1].map(|n| position(&mut q, n)), [1, 2, 3, 4, 5]);
        let p = q.place_of(&ticket(1), 100).unwrap();
        assert_eq!((p.state, p.of, p.guest, p.tier, p.eta, p.left), ("waiting", 5, true, 0, None, None));
        assert_eq!(q.place_of(&ticket(3), 100).unwrap().tier, 2);
        // No free slot: nobody is let in.
        assert_eq!(q.serve(S, 0, &none(), 101), (vec![], 5));
        // Two free: the two highest, each with the whole hold.
        let (ready, waiting) = q.serve(S, 2, &none(), 102);
        assert_eq!((keys(&ready), waiting), (vec![key(3), key(5)], 3));
        assert!(ready.iter().all(|r| r.1 == HOLD));
        let p = q.place_of(&ticket(5), 110).unwrap();
        assert_eq!((p.state, p.position, p.left), ("ready", 0, Some(HOLD - 8)));
        assert_eq!(position(&mut q, 2), 1, "the rest move up");
        // The same two slots are still held: asking again lets nobody else in.
        let (ready, waiting) = q.serve(S, 2, &none(), 112);
        assert_eq!((keys(&ready), waiting, ready[0].1), (vec![key(3), key(5)], 3, HOLD - 10));
        // One of them joined; a third slot came free.
        let playing: HashSet<String> = [key(5)].into();
        let (ready, waiting) = q.serve(S, 2, &playing, 113);
        assert_eq!((keys(&ready), waiting), (vec![key(2), key(3)], 2));
        assert_eq!(q.place_of(&ticket(5), 113), None, "in: no place any more");
        assert_eq!(q.counts(S, 113), Counts { queued: 2, free: Some(2) });
        assert_eq!(q.counts(S, 113 + SERVER_FRESH + 1).free, None, "what a quiet server said is not shown");
        assert_eq!(q.counts(T, 113), Counts { queued: 0, free: None });
    }

    #[test]
    fn a_quiet_launcher_loses_its_place_and_a_no_show_waits() {
        let mut q = Queues::default();
        join(&mut q, S, 1, 0, 0).unwrap();
        join(&mut q, S, 2, 0, 0).unwrap();
        // 2 keeps asking, 1 doesn't.
        assert!(q.place_of(&ticket(2), POLL_GONE).is_some());
        assert_eq!(q.place_of(&ticket(1), POLL_GONE + 1), None);
        assert_eq!(q.place_of(&ticket(2), POLL_GONE + 1).unwrap().of, 1);
        // Let in, 2 never joins: out, with one strike. A ready place needs no asking.
        let t = POLL_GONE + 2;
        assert_eq!(keys(&q.serve(S, 1, &none(), t).0), vec![key(2)]);
        assert!(q.place_of(&ticket(2), t + HOLD - 1).is_some());
        assert_eq!(q.serve(S, 1, &none(), t + HOLD), (vec![], 0));
        // Once more, and the key waits.
        let t = t + HOLD + 1;
        join(&mut q, S, 2, 0, t).unwrap();
        q.serve(S, 1, &none(), t);
        q.expire(t + HOLD);
        assert_eq!(join(&mut q, S, 2, 0, t + HOLD + 1), Err(Refused::Cooldown(COOLDOWN - 1)));
        assert!(join(&mut q, S, 2, 0, t + HOLD + COOLDOWN).is_ok());
        // Showing up clears a strike: one no-show after it is only the first again.
        let mut q = Queues::default();
        for round in 0..3u64 {
            let t = round * 1000;
            join(&mut q, S, 7, 0, t).unwrap();
            q.serve(S, 1, &none(), t);
            if round == 1 {
                q.serve(S, 0, &[key(7)].into(), t + 5);
            } else {
                q.expire(t + HOLD);
            }
        }
        assert!(join(&mut q, S, 7, 0, 5000).is_ok(), "a no-show, a join, a no-show: not two in a row");
    }

    #[test]
    fn one_place_a_player_kept_across_a_restart_of_the_launcher() {
        let mut q = Queues::default();
        join(&mut q, S, 1, 3, 10).unwrap();
        join(&mut q, S, 2, 3, 11).unwrap();
        // Joining again keeps the place and changes the ticket.
        let again = q.join(S, &key(1), Some("1"), 3, &ticket(91), 20).unwrap();
        assert_eq!((again.position, again.of), (1, 2));
        assert_eq!(q.place_of(&ticket(1), 20), None, "the old ticket is gone");
        assert!(q.place_of(&ticket(91), 20).is_some());
        // The same account from another PC (another key): still one place, the same one.
        let other = q.join(S, &key(50), Some("1"), 3, &ticket(92), 21).unwrap();
        assert_eq!((other.position, other.of), (1, 2));
        assert_eq!(keys(&q.serve(S, 1, &none(), 22).0), vec![key(50)]);
        // Queueing for another server gives up the place here.
        let moved = join(&mut q, T, 2, 3, 23).unwrap();
        assert_eq!((moved.server.as_str(), moved.position), (T, 1));
        assert_eq!(q.counts(S, 23).queued, 0);
        // Leaving.
        assert!(q.leave(&ticket(2)));
        assert!(!q.leave(&ticket(2)));
        assert_eq!(q.counts(T, 23).queued, 0);
    }

    #[test]
    fn the_queue_has_a_limit_and_playing_there_ends_the_wait() {
        let mut q = Queues::default();
        for n in 0..MAX_QUEUE as u32 {
            join(&mut q, S, n, 0, 5).unwrap();
        }
        assert_eq!(join(&mut q, S, 9999, 9, 5), Err(Refused::Full));
        assert!(join(&mut q, T, 9999, 9, 5).is_ok(), "another server's queue has room");
        // Someone waiting who got in another way (their held slot) is taken off.
        let (ready, waiting) = q.serve(S, 0, &[key(0), key(1)].into(), 6);
        assert_eq!((ready.len(), waiting), (0, MAX_QUEUE - 2));
        // Playing on one server doesn't end the wait for another.
        q.serve(S, 0, &[key(9999)].into(), 6);
        assert!(q.place_of(&ticket(9999), 6).is_some());
    }

    #[test]
    fn the_wait_is_guessed_from_how_fast_players_got_in() {
        let mut q = Queues::default();
        for n in 0..10 {
            join(&mut q, S, n, 0, 0).unwrap();
        }
        let ask = |q: &mut Queues, at: u64| {
            for n in 0..10 {
                q.place_of(&ticket(n), at);
            }
        };
        q.serve(S, 1, &[].into(), 0);
        assert_eq!(q.place_of(&ticket(5), 1).unwrap().eta, None, "one let in says nothing yet");
        ask(&mut q, 40);
        ask(&mut q, 80);
        ask(&mut q, 120);
        // The first joined; another slot at 120 s: two in two minutes.
        q.serve(S, 1, &[key(0)].into(), 120);
        let p = q.place_of(&ticket(5), 120).unwrap();
        assert_eq!((p.position, p.eta), (4, Some(4 * 60)));
    }

    #[test]
    fn saved_and_loaded() {
        let mut q = Queues::default();
        assert_eq!(q.saved(), None, "nothing changed");
        join(&mut q, S, 1, 4, 10).unwrap();
        join(&mut q, S, 2, GUEST, 11).unwrap();
        q.serve(S, 1, &none(), 12);
        let text = q.saved().unwrap();
        assert_eq!(q.saved(), None);
        // Read back much later: each launcher has a while to ask again.
        let mut back = Queues::load(&text, 5000);
        assert_eq!(back.place_of(&ticket(2), 5000 + POLL_GONE).unwrap().position, 1);
        assert_eq!(back.place_of(&ticket(1), 5000), None, "its hold ran out meanwhile");
        let next = join(&mut back, S, 3, GUEST, 5001).unwrap();
        assert_eq!(next.position, 2, "the count goes on from where it was");
        assert_eq!(Queues::load("not json", 1).counts(S, 1).queued, 0);
    }
}
