//! The queue for a full official server (GAMEROO-HUB.md, Queues): the
//! launcher takes a place with the player's FasterMP key, asks after it every
//! few seconds, and starts the game when the hub says a slot is held.
//!
//! Requests run on threads and their answers come back as messages, like the
//! window's other tasks. A place nobody asks about for 45 s is dropped by the
//! hub, so one request that fails is only tried again.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gameroo_channel::account::queue_message;
use larp_net::Identity;
use serde::Deserialize;
use serde_json::{Value, json};

use super::fetch::url;
use super::live::Card;

/// How often the place is asked after.
pub(crate) const ASK_EVERY: Duration = Duration::from_secs(3);
/// Requests that failed in a row before the place counts as lost (the hub
/// drops it after 45 s without a word).
const GIVE_UP_AFTER: u32 = 12;
const TICKET: &str = "x-gameroo-ticket";
const ANSWER_LIMIT: u64 = 64 * 1024;

/// A place in a queue, as the hub tells it.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct Place {
    /// `waiting`, or `ready`: a slot is held, join now.
    pub state: String,
    /// 1 is next.
    #[serde(default)]
    pub position: usize,
    /// How many wait.
    #[serde(default)]
    pub of: usize,
    #[serde(default)]
    pub tier: u32,
    #[serde(default)]
    pub guest: bool,
    /// A guess at the wait, in seconds.
    #[serde(default)]
    pub eta: Option<u64>,
    /// Ready: the seconds left to join.
    #[serde(default)]
    pub left: Option<u64>,
}

impl Place {
    pub fn ready(&self) -> bool {
        self.state == "ready"
    }
}

/// Whether Play on `c` goes by the queue: players wait already, or the
/// server has no free slot (by its own count when the hub has one, else by
/// the listing).
pub(crate) fn needed(c: &Card) -> bool {
    let full = match (c.free, c.players) {
        (Some(free), _) => free == 0,
        (None, Some((n, most))) => n >= most as usize,
        (None, None) => false,
    };
    c.queued > 0 || full
}

/// A wait as the player reads it: "about 4 min", "under a minute".
pub(crate) fn wait_text(eta: Option<u64>) -> Option<String> {
    let s = eta?;
    Some(match s {
        0..=59 => "under a minute".to_owned(),
        60..=5399 => format!("about {} min", (s + 30) / 60),
        _ => format!("about {} h", (s + 1800) / 3600),
    })
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(10))).http_status_as_error(false).build().into()
}

fn answer(res: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Result<(u16, Value), String> {
    let mut res = res.map_err(|e| format!("The hub can't be reached: {e}"))?;
    let status = res.status().as_u16();
    let bytes = res.body_mut().with_config().limit(ANSWER_LIMIT).read_to_vec().map_err(|e| format!("The hub can't be reached: {e}"))?;
    Ok((status, serde_json::from_slice(&bytes).unwrap_or(Value::Null)))
}

fn said(status: u16, v: &Value) -> String {
    match v.get("error").and_then(Value::as_str) {
        Some(m) if !m.is_empty() => m.to_owned(),
        _ if status == 404 => "This hub runs no queue.".to_owned(),
        _ => format!("The hub answered HTTP {status}."),
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Takes a place in `server`'s queue for `id`: the ticket and the place.
/// `Err`: the status (0: no answer) and what to show.
pub(crate) fn join(hub: &str, server: &str, id: &Identity) -> Result<(String, Place), (u16, String)> {
    let (key, time) = (id.public_hex(), now());
    let sig = id.sign_hex(&queue_message(server, &key, time));
    let body = json!({ "key": key, "time": time, "sig": sig }).to_string();
    let res = agent().post(&url(hub, &format!("v1/queue/{server}"))).header("Content-Type", "application/json").send(body.as_bytes());
    let (status, v) = answer(res).map_err(|e| (0, e))?;
    if status != 200 {
        return Err((status, said(status, &v)));
    }
    let ticket = v.get("ticket").and_then(Value::as_str).filter(|t| !t.is_empty() && t.len() <= 128).ok_or((0, "The hub gave no place.".to_owned()))?.to_owned();
    let place = serde_json::from_value(v).map_err(|e| (0, format!("The hub's answer: {e}")))?;
    Ok((ticket, place))
}

/// The place `ticket` names: `None` once it is gone.
pub(crate) fn place(hub: &str, ticket: &str) -> Result<Option<Place>, String> {
    let (status, v) = answer(agent().get(&url(hub, "v1/queue/place")).header(TICKET, ticket).header("Cache-Control", "no-cache").call())?;
    match status {
        200 => serde_json::from_value(v).map(Some).map_err(|e| format!("The hub's answer: {e}")),
        404 => Ok(None),
        _ => Err(said(status, &v)),
    }
}

/// Gives the place up (a failure is left: the hub drops a quiet place).
pub(crate) fn leave(hub: &str, ticket: &str) {
    let _ = agent().delete(&url(hub, "v1/queue/place")).header(TICKET, ticket).call();
}

enum Msg {
    Joined(Result<(String, Place), (u16, String)>),
    Place(Result<Option<Place>, String>),
}

/// What became of the wait since the last poll.
#[derive(Debug, PartialEq)]
pub(crate) enum Event {
    /// A slot is held: join now.
    Ready,
    /// No place (any more): why, to show. The wait is over.
    Ended(String),
    /// The hub runs no queue (an older one): join as before.
    NoQueue,
}

/// One wait for one server.
pub(crate) struct Waiter {
    hub: String,
    key_file: PathBuf,
    /// The server waited for.
    pub card: Card,
    pub since: Instant,
    ticket: Option<String>,
    /// The last word on the place.
    pub place: Option<Place>,
    /// When the place was last told (for counting `left` down).
    pub told: Instant,
    /// A slot is held and the game was (or is being) started.
    pub ready: bool,
    busy: bool,
    asked: Instant,
    failures: u32,
    /// The last request's trouble, while it is being tried again.
    pub trouble: Option<String>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

impl Waiter {
    /// Starts waiting for `card`'s server with the FasterMP key in `key_file`
    /// (made if this PC has none yet, as the game would at its first join).
    pub fn start(hub: String, key_file: PathBuf, card: Card) -> Waiter {
        let (tx, rx) = mpsc::channel();
        let now = Instant::now();
        let mut w = Waiter { hub, key_file, card, since: now, ticket: None, place: None, told: now, ready: false, busy: false, asked: now, failures: 0, trouble: None, tx, rx };
        w.join();
        w
    }

    fn join(&mut self) {
        self.busy = true;
        let (tx, hub, key_file, server) = (self.tx.clone(), self.hub.clone(), self.key_file.clone(), self.card.key.clone());
        std::thread::spawn(move || {
            let joined = match Identity::load_or_create(&key_file) {
                Ok(id) => join(&hub, &server, &id),
                Err(e) => Err((0, format!("This PC's FasterMP key couldn't be read: {e}"))),
            };
            let _ = tx.send(Msg::Joined(joined));
        });
    }

    /// Asks after the place when it is time.
    pub fn tick(&mut self) {
        let Some(ticket) = self.ticket.clone() else { return };
        if self.busy || self.asked.elapsed() < ASK_EVERY {
            return;
        }
        self.busy = true;
        self.asked = Instant::now();
        let (tx, hub) = (self.tx.clone(), self.hub.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Place(place(&hub, &ticket)));
        });
    }

    fn take(&mut self, p: Place) -> Option<Event> {
        self.failures = 0;
        self.trouble = None;
        self.told = Instant::now();
        let first = p.ready() && !self.ready;
        self.ready |= p.ready();
        self.place = Some(p);
        first.then_some(Event::Ready)
    }

    /// Takes in what the threads said.
    pub fn poll(&mut self) -> Option<Event> {
        let mut event = None;
        while let Ok(msg) = self.rx.try_recv() {
            self.busy = false;
            self.asked = Instant::now();
            let e = match msg {
                Msg::Joined(Ok((ticket, p))) => {
                    self.ticket = Some(ticket);
                    self.take(p)
                }
                Msg::Joined(Err((404, _))) => Some(Event::NoQueue),
                Msg::Joined(Err((_, why))) => Some(Event::Ended(why)),
                Msg::Place(Ok(Some(p))) => self.take(p),
                // Gone after a slot was held: they joined, or the hold ran out.
                Msg::Place(Ok(None)) if self.ready => Some(Event::Ended(String::new())),
                Msg::Place(Ok(None)) => Some(Event::Ended("Your place in the queue was lost. Press Play to queue again.".into())),
                Msg::Place(Err(why)) => {
                    self.failures += 1;
                    self.trouble = Some(why);
                    (self.failures >= GIVE_UP_AFTER).then(|| Event::Ended("The hub stopped answering, so your place in the queue was lost.".into()))
                }
            };
            event = event.or(e);
        }
        event
    }

    /// The seconds left to join, counted down from the hub's last word.
    pub fn left(&self) -> Option<u64> {
        self.place.as_ref()?.left.map(|l| l.saturating_sub(self.told.elapsed().as_secs()))
    }

    /// Gives a waiting place up before the launcher closes, and waits a
    /// moment for the hub to hear it. A held slot is left alone: the game may be on its way in.
    pub fn close(self) {
        if let (false, Some(ticket)) = (self.ready, self.ticket) {
            let (hub, (tx, rx)) = (self.hub, mpsc::channel());
            std::thread::spawn(move || {
                leave(&hub, &ticket);
                let _ = tx.send(());
            });
            // A hub that doesn't answer drops the quiet place itself.
            let _ = rx.recv_timeout(Duration::from_secs(2));
        }
    }

    /// Gives the place up.
    pub fn leave(self) {
        if let Some(ticket) = self.ticket {
            let hub = self.hub;
            std::thread::spawn(move || leave(&hub, &ticket));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::live::{Ping, Status};
    use super::*;

    fn card(players: Option<(usize, u32)>, queued: u32, free: Option<u32>) -> Card {
        Card { key: "a".repeat(64), name: "Alpha".into(), region: None, description: String::new(), tags: vec![], players, queued, free, status: Status::Online, join: "play.example.com:30120".into(), fingerprint: "b".repeat(64), ping: Ping::Measuring, staff: false }
    }

    #[test]
    fn play_goes_by_the_queue_only_when_the_server_is_full_or_others_wait() {
        assert!(!needed(&card(Some((3, 32)), 0, None)));
        assert!(!needed(&card(Some((31, 32)), 0, Some(1))));
        assert!(needed(&card(Some((32, 32)), 0, None)), "full by the listing");
        assert!(needed(&card(Some((30, 32)), 0, Some(0))), "the server keeps its last slots for someone");
        assert!(!needed(&card(Some((32, 32)), 0, Some(1))), "the server's own count is newer than the listing");
        assert!(needed(&card(Some((10, 32)), 2, Some(5))), "others wait: they go first");
        assert!(!needed(&card(None, 0, None)), "nothing known: join as before");
    }

    #[test]
    fn waits_read_as_minutes() {
        assert_eq!(wait_text(None), None);
        assert_eq!(wait_text(Some(20)).as_deref(), Some("under a minute"));
        assert_eq!(wait_text(Some(60)).as_deref(), Some("about 1 min"));
        assert_eq!(wait_text(Some(400)).as_deref(), Some("about 7 min"));
        assert_eq!(wait_text(Some(7200)).as_deref(), Some("about 2 h"));
    }

    /// A hub on this machine with one official server, listed.
    fn hub_with_server(dir: &std::path::Path) -> (String, Identity) {
        let server = Identity::generate().unwrap();
        let config = gameroo_hub::Config {
            bind: "127.0.0.1:0".into(),
            data_dir: dir.join("hub"),
            name: "GameRoo Test".into(),
            release_key: Identity::generate().unwrap().public_hex(),
            admin_token_sha256: gameroo_channel::sha256_hex(b"test"),
            trusted_proxy: None,
            extra_server_keys: vec![server.public_hex()],
            max_file_mib: 1,
            accounts: true,
            registration_open: true,
            source: None,
            community_webhook: None,
        supporter: None,
        email: None,
        addons: None,
        };
        let hub = format!("http://{}", gameroo_hub::serve::spawn(config).unwrap());
        let listing = larp_net::list::Listing { name: "Test".into(), port: 30120, max_players: 1, fingerprint: "b".repeat(64), version: 6, ..Default::default() };
        let beat = larp_net::list::beat_body(&server, &listing, now()).unwrap();
        let r = agent().post(&url(&hub, "api/heartbeat")).header("Content-Type", "application/json").send(beat.as_bytes()).unwrap();
        assert_eq!(r.status().as_u16(), 200);
        (hub, server)
    }

    /// The game server asks the hub, as `sixm-server` does.
    fn server_asks(hub: &str, server: &Identity, free: u32, players: &[String]) -> Value {
        let body = json!({ "free": free, "players": players }).to_string();
        let a = larp_net::game_api::call(hub, server, "POST", "/v1/game/queue", Some(body.as_bytes()), Duration::from_secs(10)).unwrap();
        assert_eq!(a.status, 200, "{}", a.body);
        serde_json::from_str(&a.body).unwrap()
    }

    #[test]
    fn a_place_is_taken_asked_after_and_given_up_at_a_hub() {
        let t = tempfile::tempdir().unwrap();
        let (hub, server) = hub_with_server(t.path());
        let key = server.public_hex();
        let (me, other) = (Identity::generate().unwrap(), Identity::generate().unwrap());
        let (ticket, p) = join(&hub, &key, &me).unwrap();
        assert_eq!((p.state.as_str(), p.position, p.of, p.guest, p.ready()), ("waiting", 1, 1, true, false));
        let (second, _) = join(&hub, &key, &other).unwrap();
        assert_eq!(place(&hub, &second).unwrap().unwrap().position, 2);
        // The list says who waits, and the server's own count once it asked.
        assert_eq!(server_asks(&hub, &server, 0, &[])["queued"], json!(2));
        // A slot frees: held for the first, who then joins.
        assert_eq!(server_asks(&hub, &server, 1, &[])["admit"][0]["key"], json!(me.public_hex()));
        let p = place(&hub, &ticket).unwrap().unwrap();
        assert!(p.ready() && p.left.is_some_and(|l| l > 170), "{p:?}");
        server_asks(&hub, &server, 0, &[me.public_hex()]);
        assert_eq!(place(&hub, &ticket).unwrap(), None, "in: the place is gone");
        // The other gives up.
        leave(&hub, &second);
        assert_eq!(place(&hub, &second).unwrap(), None);
        // What the hub refuses is said in its words; no hub, no answer.
        assert_eq!(join(&hub, &"c".repeat(64), &me).unwrap_err(), (404, "no such server".into()));
        assert_eq!(join("http://127.0.0.1:9", &key, &me).unwrap_err().0, 0);
    }

    /// The wait as the window runs it: a place, then a held slot, then in.
    #[test]
    fn a_waiter_says_when_the_slot_is_held_and_when_it_is_over() {
        let t = tempfile::tempdir().unwrap();
        let (hub, server) = hub_with_server(t.path());
        let key_file = t.path().join("identity.key");
        let mut c = card(Some((1, 1)), 0, Some(0));
        c.key = server.public_hex();
        let mut w = Waiter::start(hub.clone(), key_file.clone(), c);
        let wait = |w: &mut Waiter, what: &dyn Fn(&Waiter) -> bool| {
            let until = Instant::now() + Duration::from_secs(20);
            let mut events = Vec::new();
            while Instant::now() < until {
                w.asked = Instant::now() - ASK_EVERY;
                w.tick();
                events.extend(w.poll());
                if what(w) || !events.is_empty() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            events
        };
        assert!(wait(&mut w, &|w| w.place.is_some()).is_empty());
        assert_eq!(w.place.as_ref().map(|p| (p.position, p.ready())), Some((1, false)));
        let me = Identity::load(&key_file).unwrap().expect("the key was made, as the game would").public_hex();
        server_asks(&hub, &server, 1, &[]);
        assert_eq!(wait(&mut w, &|_| false), vec![Event::Ready]);
        assert!(w.ready && w.left().is_some_and(|l| l > 170));
        server_asks(&hub, &server, 0, &[me]);
        assert_eq!(wait(&mut w, &|_| false), vec![Event::Ended(String::new())], "joined: over, with nothing to say");
        // A server that isn't the hub's: no queue to wait in.
        let mut none = card(Some((1, 1)), 0, None);
        none.key = "c".repeat(64);
        let mut w = Waiter::start(hub, key_file, none);
        assert_eq!(wait(&mut w, &|_| false), vec![Event::NoQueue]);
    }
}
