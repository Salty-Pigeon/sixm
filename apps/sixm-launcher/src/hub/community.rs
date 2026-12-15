//! Community maps (GAMEROO-HUB.md, "Community maps"): Forge maps players
//! submit for everyone to try in Forge and vote up or down. A super admin
//! publishes the good ones into gamemodes' pools from the hub's admin page.
//! Requests run on threads; the window polls for the results.

use std::collections::BTreeMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Instant;

use serde::Deserialize;
use serde_json::{Value, json};

use super::account::{ApiError, ask, read};

/// A community map, as the hub lists it.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct Entry {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub by_id: i64,
    #[serde(default)]
    pub by: String,
    #[serde(default)]
    pub description: String,
    /// The gamemodes its maker suggests it for.
    #[serde(default)]
    pub modes: Vec<String>,
    #[serde(default)]
    pub submitted: u64,
    #[serde(default)]
    pub updated: u64,
    #[serde(default)]
    pub up: u64,
    #[serde(default)]
    pub down: u64,
    /// This account's vote: 1, -1 or 0.
    #[serde(default)]
    pub mine: i64,
}

impl Entry {
    pub fn score(&self) -> i64 {
        self.up as i64 - self.down as i64
    }
}

/// The list, best voted first; who asked (their account id, signed in);
/// and which maps are published, into which pools.
#[derive(Debug, Deserialize)]
pub(crate) struct Listing {
    #[serde(default)]
    pub maps: Vec<Entry>,
    #[serde(default)]
    pub me: Option<i64>,
    #[serde(default)]
    pub published: BTreeMap<String, Vec<String>>,
}

pub(crate) fn list(hub: &str, token: Option<&str>) -> Result<Listing, ApiError> {
    read(ask(hub, "GET", "v1/community", token, None)?)
}

pub(crate) fn submit(hub: &str, token: &str, id: &str, map: Value, description: &str, modes: &[String]) -> Result<(), ApiError> {
    ask(hub, "PUT", &format!("v1/community/{id}"), Some(token), Some(json!({ "map": map, "description": description, "modes": modes }))).map(drop)
}

pub(crate) fn withdraw(hub: &str, token: &str, id: &str) -> Result<(), ApiError> {
    ask(hub, "DELETE", &format!("v1/community/{id}"), Some(token), None).map(drop)
}

pub(crate) fn vote(hub: &str, token: &str, id: &str, vote: i64) -> Result<(), ApiError> {
    ask(hub, "POST", &format!("v1/community/{id}/vote"), Some(token), Some(json!({ "vote": vote }))).map(drop)
}

/// The map itself.
pub(crate) fn fetch(hub: &str, id: &str) -> Result<Value, String> {
    super::fetch::get(hub, &format!("v1/community/{id}"), 5 << 20)
        .and_then(|b| serde_json::from_slice::<Value>(&b).map_err(|e| e.to_string()))
        .and_then(|v| v.get("map").cloned().ok_or_else(|| "no map in the record".to_owned()))
}

/// What was asked of the hub, for the window's notes.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Op {
    Submit,
    Withdraw,
    Vote(i64),
    /// The map, read to open in Forge.
    Open,
}

enum Msg {
    List(Result<Listing, ApiError>),
    Done(String, Op, Result<Option<Value>, ApiError>),
}

/// A finished op: the map, the op, and (Open) the map read.
pub(crate) struct Outcome {
    pub id: String,
    pub op: Op,
    pub result: Result<Option<Value>, ApiError>,
}

pub(crate) struct Community {
    pub hub: String,
    /// None until the hub has answered.
    pub list: Option<Listing>,
    pub error: Option<String>,
    /// The map an op is running for.
    pub busy: Option<(String, Op)>,
    /// The session the list was read with (votes are per account).
    read_as: Option<String>,
    asked: Option<Instant>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

impl Community {
    pub fn new(hub: String) -> Community {
        let (tx, rx) = mpsc::channel();
        Community { hub, list: None, error: None, busy: None, read_as: None, asked: None, tx, rx }
    }

    /// Reads the list again: at most every 30 seconds, unless the session
    /// changed (or `now`).
    pub fn refresh(&mut self, token: Option<String>, now: bool) {
        let same = self.read_as == token;
        if !now && same && self.asked.is_some_and(|t| t.elapsed().as_secs() < 30) {
            return;
        }
        self.asked = Some(Instant::now());
        self.read_as = token.clone();
        let (tx, hub) = (self.tx.clone(), self.hub.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::List(list(&hub, token.as_deref())));
        });
    }

    pub fn get(&self, id: &str) -> Option<&Entry> {
        self.list.as_ref().and_then(|l| l.maps.iter().find(|m| m.id == id))
    }

    /// Submitted by the account the list was read as.
    pub fn is_mine(&self, e: &Entry) -> bool {
        self.list.as_ref().and_then(|l| l.me).is_some_and(|me| me == e.by_id)
    }

    /// The pools `id` is published into (empty: none).
    pub fn published(&self, id: &str) -> &[String] {
        self.list.as_ref().and_then(|l| l.published.get(id)).map_or(&[], Vec::as_slice)
    }

    fn run(&mut self, id: String, op: Op, f: impl FnOnce(&str) -> Result<Option<Value>, ApiError> + Send + 'static) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some((id.clone(), op.clone()));
        let (tx, hub) = (self.tx.clone(), self.hub.clone());
        std::thread::spawn(move || {
            let r = f(&hub);
            let _ = tx.send(Msg::Done(id, op, r));
        });
    }

    pub fn submit(&mut self, token: String, id: String, map: Value, description: String, modes: Vec<String>) {
        let i = id.clone();
        self.run(id, Op::Submit, move |hub| submit(hub, &token, &i, map, &description, &modes).map(|()| None));
    }

    pub fn withdraw(&mut self, token: String, id: String) {
        let i = id.clone();
        self.run(id, Op::Withdraw, move |hub| withdraw(hub, &token, &i).map(|()| None));
    }

    pub fn vote(&mut self, token: String, id: String, v: i64) {
        // Shown at once; the list read after it says what the hub has.
        if let Some(e) = self.list.as_mut().and_then(|l| l.maps.iter_mut().find(|m| m.id == id)) {
            let (up, down) = (u64::from(e.mine > 0), u64::from(e.mine < 0));
            e.up = e.up - up + u64::from(v > 0);
            e.down = e.down - down + u64::from(v < 0);
            e.mine = v;
        }
        let i = id.clone();
        self.run(id, Op::Vote(v), move |hub| vote(hub, &token, &i, v).map(|()| None));
    }

    pub fn open(&mut self, id: String) {
        let i = id.clone();
        self.run(id, Op::Open, move |hub| fetch(hub, &i).map(Some).map_err(|message| ApiError { status: 0, field: None, message }));
    }

    /// Takes in what the threads said.
    pub fn poll(&mut self) -> Vec<Outcome> {
        let mut out = Vec::new();
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::List(Ok(l)) => {
                    self.list = Some(l);
                    self.error = None;
                }
                Msg::List(Err(e)) => self.error = Some(e.message),
                Msg::Done(id, op, r) => {
                    self.busy = None;
                    if op != Op::Open {
                        // What changed (or, failed, what is true): read again.
                        self.refresh(self.read_as.clone(), true);
                    }
                    out.push(Outcome { id, op, result: r });
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hubs_list_reads() {
        let v = json!({
            "maps": [{ "id": "m-a", "name": "Yard", "by_id": 3, "by": "Jay", "description": "", "modes": ["tdm"], "submitted": 1, "updated": 2,
                       "sha256": "x", "size": 3, "up": 4, "down": 1, "mine": -1 }],
            "me": 3,
            "published": { "m-a": ["tdm", "gg"] }
        });
        let l: Listing = read(v).unwrap();
        assert_eq!(l.maps[0].score(), 3);
        assert_eq!(l.me, Some(3));
        let mut c = Community::new("http://x".into());
        c.list = Some(l);
        assert!(c.is_mine(&c.get("m-a").unwrap().clone()));
        assert_eq!(c.published("m-a"), ["tdm", "gg"]);
        assert_eq!(c.published("m-b"), [] as [String; 0]);
        let l: Listing = read(json!({ "maps": [], "me": null })).unwrap();
        assert!(l.me.is_none() && l.published.is_empty());
    }

    #[test]
    fn a_vote_shows_at_once() {
        let mut c = Community::new("http://127.0.0.1:9".into());
        c.list = Some(read(json!({ "maps": [{ "id": "m-a", "up": 2, "down": 1, "mine": -1 }] })).unwrap());
        c.vote("t".into(), "m-a".into(), 1);
        let e = c.get("m-a").unwrap();
        assert_eq!((e.up, e.down, e.mine), (3, 0, 1));
    }
}
