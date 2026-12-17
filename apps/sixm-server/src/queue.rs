//! The queue of a server listed on a GameRoo hub: when the server is full,
//! players wait in their launcher, and the hub says who is next.
//!
//! One thread asks the hub every [`EVERY`] (`POST /v1/game/queue`, signed
//! with the server's key as the accounts' requests are): it sends the free
//! slots and who is in, and gets the keys to hold a slot for, how many still
//! wait, and which keys are staff. The server does the rest
//! (`larp_net::server::Handle::set_queue`): it holds those slots, and lets
//! nobody else take a slot a waiting player is owed.
//!
//! A hub that doesn't answer for [`GIVE_UP`] is a queue nobody runs: what it
//! last said is forgotten, and the server lets players in as they come.
//!
//! The same answer carries what the hub's super admins ordered of this
//! server on its admin page (`orders`): a restart, or a restart of the
//! GameRoo resource. Each is one of a few fixed words ([`order_line`]), done
//! as if typed in the server's window; any other word is left alone.
//! `[list] orders = false` in server.toml takes none.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use larp_net::Identity;
use larp_net::game_api::call;
use larp_net::server::Handle;
use serde_json::{Value as Json, json};
use sixm_script::Vm;

/// How often the hub is asked.
pub const EVERY: Duration = Duration::from_secs(3);
/// And how often once it said it runs no queue (an older hub).
const EVERY_WITHOUT: Duration = Duration::from_secs(60);
/// How long one request may take.
const TIMEOUT: Duration = Duration::from_secs(5);
/// With no answer for this long, the queue's last word is forgotten.
pub const GIVE_UP: Duration = Duration::from_secs(20);
/// The longest a slot is held on the hub's word.
const MAX_HOLD: u64 = 600;

/// What the hub said.
#[derive(Debug, PartialEq)]
pub struct Said {
    /// The keys to hold a slot for, and for how long.
    pub admit: Vec<(String, Duration)>,
    /// How many still wait.
    pub waiting: usize,
    /// The keys that are staff, if it said.
    pub staff: Option<HashSet<String>>,
    /// What its super admins ordered, as lines for the server's console.
    pub orders: Vec<&'static str>,
}

/// The most orders taken from one answer.
const MAX_ORDERS: usize = 4;

/// The console line an order's word stands for: `None` for any other word,
/// so the hub can have this server do these things and nothing else.
pub fn order_line(word: &str) -> Option<&'static str> {
    Some(match word {
        "restart" => "restart",
        "restart_now" => "restart now",
        "restart_cancel" => "restart cancel",
        "restart_gameroo" => "restart gameroo",
        _ => return None,
    })
}

fn key(v: &Json) -> Option<String> {
    let k = v.as_str()?.to_ascii_lowercase();
    (k.len() == 64 && k.bytes().all(|b| b.is_ascii_hexdigit())).then_some(k)
}

/// The hub's answer, read: `None` if it isn't one.
pub fn read(body: &str) -> Option<Said> {
    let v: Json = serde_json::from_str(body).ok()?;
    let admit = v.get("admit")?.as_array()?.iter().filter_map(|a| Some((key(a.get("key")?)?, Duration::from_secs(a.get("left")?.as_u64()?.min(MAX_HOLD))))).collect();
    let waiting = v.get("queued")?.as_u64()?.min(100_000) as usize;
    let staff = v.get("staff").and_then(Json::as_array).map(|s| s.iter().filter_map(key).collect());
    let orders = v.get("orders").and_then(Json::as_array).map(|o| o.iter().filter_map(|w| order_line(w.as_str()?)).take(MAX_ORDERS).collect()).unwrap_or_default();
    Some(Said { admit, waiting, staff, orders })
}

/// The running queue: dropped, its thread stops and the server forgets it.
pub struct Queue {
    stop: Arc<AtomicBool>,
}

impl Drop for Queue {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// What this server says of itself with each question, for the hub's admin
/// page: `{build, commit, orders, resources: {name: version}}`. Whoever
/// knows more (the resources' versions) writes it in.
pub type About = Arc<Mutex<Json>>;

/// What is known at the start: the build, the commit, and whether the
/// hub's orders are taken.
pub fn about(orders: bool) -> About {
    Arc::new(Mutex::new(json!({ "build": larp_net::BUILD, "commit": env!("SIXM_SERVER_COMMIT"), "orders": orders, "resources": {} })))
}

/// The running resources' versions, from the console's `resources --json`.
pub fn resource_versions(said: &str) -> Option<Json> {
    let v: Json = serde_json::from_str(said).ok()?;
    let all = v.get("resources")?.as_array()?;
    Some(Json::Object(all.iter().filter(|r| r.get("running") == Some(&Json::Bool(true))).filter_map(|r| Some((r.get("name")?.as_str()?.to_owned(), r.get("version")?.clone()))).collect()))
}

/// Starts asking `hub` on `server`'s behalf. `order` gets each console line
/// the hub's super admins ordered (`None`: this server takes no orders).
pub fn start(hub: &str, identity: Identity, server: Handle, order: Option<Box<dyn Fn(&'static str) + Send>>, about: About, log: impl Fn(String) + Send + 'static) -> Queue {
    let stop = Arc::new(AtomicBool::new(false));
    let (hub, stopped) = (hub.trim_end_matches('/').to_owned(), stop.clone());
    std::thread::Builder::new().name("sixm-queue".into()).spawn(move || work(&hub, &identity, &server, &stopped, order.as_deref(), &about, &log)).expect("the queue's thread");
    Queue { stop }
}

fn work(hub: &str, identity: &Identity, server: &Handle, stop: &AtomicBool, order: Option<&(dyn Fn(&'static str) + Send)>, about: &About, log: &dyn Fn(String)) {
    let mut heard = Instant::now();
    // What was last said of the queue, so it is said once.
    let mut state = "";
    let mut say = |now: &'static str, line: String| {
        if std::mem::replace(&mut state, now) != now {
            log(line);
        }
    };
    while !stop.load(Ordering::Relaxed) {
        let count = server.slot_count();
        let body = json!({ "free": count.free, "players": count.players, "about": about.lock().unwrap().clone() }).to_string();
        let mut wait = EVERY;
        match call(hub, identity, "POST", "/v1/game/queue", Some(body.as_bytes()), TIMEOUT) {
            Ok(a) if a.status == 200 => match read(&a.body) {
                Some(said) => {
                    heard = Instant::now();
                    server.set_queue(&said.admit, said.waiting, said.staff);
                    say("on", "queue: the hub runs this server's queue".into());
                    for line in said.orders {
                        match order {
                            Some(order) => {
                                log(format!("the hub's admin page ordered: {line}"));
                                order(line);
                            }
                            None => log(format!("the hub's admin page ordered `{line}`: not done ([list] orders = false)")),
                        }
                    }
                }
                None => say("odd", "queue: the hub's answer wasn't understood".into()),
            },
            Ok(a) if a.status == 404 => {
                wait = EVERY_WITHOUT;
                say("none", "queue: the hub runs no queue".into());
            }
            Ok(a) => say("refused", format!("queue: the hub said {}: {}", a.status, a.body.chars().take(120).collect::<String>())),
            Err(e) => say("down", format!("queue: {e}")),
        }
        if heard.elapsed() > GIVE_UP {
            server.set_queue(&[], 0, None);
        }
        // In short steps, so a stop is seen soon.
        let until = Instant::now() + wait;
        while Instant::now() < until && !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    server.set_queue(&[], 0, None);
}

/// The `queue` functions of a resource's server VM.
pub fn api(vm: &Vm, server: Handle) -> Result<(), String> {
    vm.function("queue", "waiting", move |_, ()| Ok(server.queue_waiting()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_its_build_and_its_running_resources() {
        let a = about(true);
        // One lock: two in the same statement would wait on each other.
        let said = a.lock().unwrap().clone();
        assert_eq!((said["build"].as_u64(), &said["orders"]), (Some(larp_net::BUILD as u64), &json!(true)));
        let said = json!({ "sixm_status": 1, "resources": [{ "name": "gameroo", "running": true, "version": "0.35", "kib": 900 }, { "name": "old", "running": false, "version": "" }, { "name": "chat", "running": true, "version": "1.2" }] }).to_string();
        assert_eq!(resource_versions(&said), Some(json!({ "gameroo": "0.35", "chat": "1.2" })));
        assert_eq!(resource_versions("(no answer)"), None);
    }

    #[test]
    fn only_the_listed_orders_become_console_lines() {
        let said = read(&json!({ "admit": [], "queued": 0, "orders": ["restart_gameroo", "stop gameroo", "restart", 7, "admin add #1", "restart_now; who home", "restart_cancel", "restart_now", "restart"] }).to_string()).unwrap();
        assert_eq!(said.orders, vec!["restart gameroo", "restart", "restart cancel", "restart now"], "the known words, at most four");
        assert_eq!(read(r#"{"admit":[],"queued":0,"orders":"restart"}"#).unwrap().orders, Vec::<&str>::new());
        for word in ["", "Restart", "restart ", "restart 5m", "refresh", "who everyone"] {
            assert_eq!(order_line(word), None, "{word}");
        }
    }

    #[test]
    fn the_hubs_answer_is_read_with_care() {
        let (a, b) = ("a".repeat(64), "B".repeat(64));
        let said = read(&json!({ "admit": [{ "key": a, "left": 170 }, { "key": "short", "left": 5 }, { "key": b, "left": 999_999 }], "queued": 4, "hold": 180, "staff": [b, 7] }).to_string()).unwrap();
        assert_eq!(said.admit, vec![(a.clone(), Duration::from_secs(170)), (b.to_lowercase(), Duration::from_secs(MAX_HOLD))]);
        assert_eq!((said.waiting, said.staff), (4, Some([b.to_lowercase()].into())));
        assert!(said.orders.is_empty(), "a hub that orders nothing");
        // An older hub says nothing of staff: as before.
        assert_eq!(read(r#"{"admit":[],"queued":0}"#), Some(Said { admit: vec![], waiting: 0, staff: None, orders: vec![] }));
        for bad in ["", "[]", r#"{"queued":1}"#, r#"{"admit":{},"queued":1}"#, r#"{"admit":[]}"#] {
            assert_eq!(read(bad), None, "{bad}");
        }
    }
}
