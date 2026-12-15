//! Publishing Forge maps into the official servers' gamemode map pools
//! (GAMEROO-HUB.md, "Maps"). Anyone can see what is published; a super
//! admin's session publishes (`PUT /v1/maps/{id}`) and unpublishes
//! (`DELETE`). Requests run on threads; the window polls for the results.

use std::collections::BTreeMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Instant;

use serde::Deserialize;
use serde_json::{Value, json};

use super::account::{ApiError, ask, read};

/// The gamemodes a map can be published for: gameroo's mode ids and names.
pub(crate) const MODES: &[(&str, &str)] = &[
    ("tdm", "Team Deathmatch"),
    ("gg", "Gun Game"),
    ("mvb", "Trucks vs Bikes"),
    ("hp", "Hot Potato"),
    ("icm", "Ice Cream Man"),
    ("ttt", "TTT"),
    ("br", "Battle Royale"),
];

/// A mode's name, or its id if it isn't one of [`MODES`].
pub(crate) fn mode_name(id: &str) -> &str {
    MODES.iter().find(|(m, _)| *m == id).map_or(id, |(_, n)| n)
}

/// A published map, as the hub lists it.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct Published {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub modes: Vec<String>,
    #[serde(default)]
    pub by: String,
    /// Unix seconds.
    #[serde(default)]
    pub updated: u64,
}

pub(crate) fn list(hub: &str) -> Result<Vec<Published>, ApiError> {
    let v = ask(hub, "GET", "v1/maps", None, None)?;
    read(v.get("maps").cloned().unwrap_or(Value::Array(Vec::new())))
}

pub(crate) fn publish(hub: &str, token: &str, id: &str, modes: &[String], map: Value) -> Result<Published, ApiError> {
    let v = ask(hub, "PUT", &format!("v1/maps/{id}"), Some(token), Some(json!({ "modes": modes, "map": map })))?;
    read(v.get("map").cloned().unwrap_or_default())
}

pub(crate) fn unpublish(hub: &str, token: &str, id: &str) -> Result<(), ApiError> {
    ask(hub, "DELETE", &format!("v1/maps/{id}"), Some(token), None).map(drop)
}

enum Msg {
    List(Result<Vec<Published>, ApiError>),
    /// A publish (Some: what is published now) or an unpublish (None) of a map.
    Done(String, Result<Option<Published>, ApiError>),
}

/// What a finished publish or unpublish says, for the window.
pub(crate) struct Outcome {
    pub id: String,
    pub result: Result<Option<Published>, ApiError>,
}

pub(crate) struct Pools {
    pub hub: String,
    /// The published maps, by id: None until the hub has answered.
    pub list: Option<BTreeMap<String, Published>>,
    /// Why the list couldn't be read.
    pub error: Option<String>,
    /// The map being published or unpublished.
    pub busy: Option<String>,
    asked: Option<Instant>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

impl Pools {
    pub fn new(hub: String) -> Pools {
        let (tx, rx) = mpsc::channel();
        Pools { hub, list: None, error: None, busy: None, asked: None, tx, rx }
    }

    /// Reads the list again (at most every 30 seconds).
    pub fn refresh(&mut self) {
        if self.asked.is_some_and(|t| t.elapsed().as_secs() < 30) {
            return;
        }
        self.asked = Some(Instant::now());
        let (tx, hub) = (self.tx.clone(), self.hub.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::List(list(&hub)));
        });
    }

    /// The pools `id` is in (empty: not published).
    pub fn modes(&self, id: &str) -> &[String] {
        self.list.as_ref().and_then(|l| l.get(id)).map_or(&[], |p| p.modes.as_slice())
    }

    pub fn publish(&mut self, token: String, id: String, modes: Vec<String>, map: Value) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(id.clone());
        let (tx, hub) = (self.tx.clone(), self.hub.clone());
        std::thread::spawn(move || {
            let r = publish(&hub, &token, &id, &modes, map).map(Some);
            let _ = tx.send(Msg::Done(id, r));
        });
    }

    pub fn unpublish(&mut self, token: String, id: String) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(id.clone());
        let (tx, hub) = (self.tx.clone(), self.hub.clone());
        std::thread::spawn(move || {
            let r = unpublish(&hub, &token, &id).map(|()| None);
            let _ = tx.send(Msg::Done(id, r));
        });
    }

    /// Takes in what the threads said.
    pub fn poll(&mut self) -> Vec<Outcome> {
        let mut out = Vec::new();
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::List(Ok(l)) => {
                    self.list = Some(l.into_iter().map(|p| (p.id.clone(), p)).collect());
                    self.error = None;
                }
                Msg::List(Err(e)) => self.error = Some(e.message),
                Msg::Done(id, r) => {
                    self.busy = None;
                    if let Ok(now) = &r {
                        let list = self.list.get_or_insert_with(BTreeMap::new);
                        match now {
                            Some(p) => {
                                list.insert(id.clone(), p.clone());
                            }
                            None => {
                                list.remove(&id);
                            }
                        }
                    }
                    out.push(Outcome { id, result: r });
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
    fn modes_have_names() {
        assert_eq!(mode_name("tdm"), "Team Deathmatch");
        assert_eq!(mode_name("ffa"), "ffa");
    }

    #[test]
    fn the_hubs_list_reads() {
        let v = json!([{ "id": "m-a", "name": "Docks", "modes": ["tdm", "br"], "by": "Jay", "updated": 5, "sha256": "x", "size": 3 }]);
        let l: Vec<Published> = read(v).unwrap();
        assert_eq!(l[0].modes, vec!["tdm", "br"]);
    }
}
