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

use std::collections::HashSet;
use std::sync::Arc;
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
    Some(Said { admit, waiting, staff })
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

/// Starts asking `hub` on `server`'s behalf.
pub fn start(hub: &str, identity: Identity, server: Handle, log: impl Fn(String) + Send + 'static) -> Queue {
    let stop = Arc::new(AtomicBool::new(false));
    let (hub, stopped) = (hub.trim_end_matches('/').to_owned(), stop.clone());
    std::thread::Builder::new().name("sixm-queue".into()).spawn(move || work(&hub, &identity, &server, &stopped, &log)).expect("the queue's thread");
    Queue { stop }
}

fn work(hub: &str, identity: &Identity, server: &Handle, stop: &AtomicBool, log: &dyn Fn(String)) {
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
        let body = json!({ "free": count.free, "players": count.players }).to_string();
        let mut wait = EVERY;
        match call(hub, identity, "POST", "/v1/game/queue", Some(body.as_bytes()), TIMEOUT) {
            Ok(a) if a.status == 200 => match read(&a.body) {
                Some(said) => {
                    heard = Instant::now();
                    server.set_queue(&said.admit, said.waiting, said.staff);
                    say("on", "queue: the hub runs this server's queue".into());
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
    fn the_hubs_answer_is_read_with_care() {
        let (a, b) = ("a".repeat(64), "B".repeat(64));
        let said = read(&json!({ "admit": [{ "key": a, "left": 170 }, { "key": "short", "left": 5 }, { "key": b, "left": 999_999 }], "queued": 4, "hold": 180, "staff": [b, 7] }).to_string()).unwrap();
        assert_eq!(said.admit, vec![(a.clone(), Duration::from_secs(170)), (b.to_lowercase(), Duration::from_secs(MAX_HOLD))]);
        assert_eq!((said.waiting, said.staff), (4, Some([b.to_lowercase()].into())));
        // An older hub says nothing of staff: as before.
        assert_eq!(read(r#"{"admit":[],"queued":0}"#), Some(Said { admit: vec![], waiting: 0, staff: None }));
        for bad in ["", "[]", r#"{"queued":1}"#, r#"{"admit":{},"queued":1}"#, r#"{"admit":[]}"#] {
            assert_eq!(read(bad), None, "{bad}");
        }
    }
}
