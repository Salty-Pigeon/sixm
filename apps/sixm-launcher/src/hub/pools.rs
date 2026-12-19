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

/// A spawn a mode needs: its team, what the mode calls it, whether only
/// that exact team counts (`special`: an any-team spawn doesn't stand in),
/// and whether the mode can do without it.
pub(crate) struct Point {
    pub team: u32,
    pub label: &'static str,
    pub special: bool,
    pub required: bool,
}

const fn need(team: u32, label: &'static str) -> Point {
    Point { team, label, special: false, required: true }
}

/// A gamemode a map can be published for, and what a map needs for it: as
/// gameroo's modes say (their `map = { area, points }`); keep in step.
pub(crate) struct Mode {
    pub id: &'static str,
    pub name: &'static str,
    /// Needs a play area (3 or more corners).
    pub area: bool,
    /// Plays on any map with a spawn, whatever its team (gameroo's `any_map`).
    pub any_spawn: bool,
    pub points: &'static [Point],
}

pub(crate) const MODES: &[Mode] = &[
    Mode { id: "tdm", name: "Team Deathmatch", area: false, any_spawn: false, points: &[need(1, "Red spawn"), need(2, "Blue spawn")] },
    Mode { id: "gg", name: "Gun Game", area: false, any_spawn: false, points: &[need(1, "Player spawn")] },
    Mode { id: "mvb", name: "Trucks vs Bikes", area: false, any_spawn: false, points: &[need(1, "Truck spawn"), need(2, "Bike spawn")] },
    Mode { id: "hp", name: "Hot Potato", area: false, any_spawn: false, points: &[need(1, "Driver spawn")] },
    Mode {
        id: "icm",
        name: "Ice Cream Man",
        area: false,
        any_spawn: false,
        points: &[
            need(1, "Van spawn"),
            need(2, "Kid spawn"),
            Point { team: 3, label: "Finish line", special: true, required: false },
            Point { team: 4, label: "Checkpoint", special: true, required: false },
        ],
    },
    Mode { id: "ttt", name: "TTT", area: false, any_spawn: false, points: &[need(1, "Player spawn")] },
    Mode { id: "br", name: "Battle Royale", area: false, any_spawn: false, points: &[] },
    Mode { id: "ph", name: "Prop Hunt", area: false, any_spawn: true, points: &[] },
];

/// A mode's name, or its id if it isn't one of [`MODES`].
pub(crate) fn mode_name(id: &str) -> &str {
    MODES.iter().find(|m| m.id == id).map_or(id, |m| m.name)
}

/// What a Forge map still needs for a mode, as gameroo checks it: empty
/// when it is ready. An unknown mode needs nothing.
pub(crate) fn missing(map: &Value, mode: &str) -> Vec<String> {
    let Some(mode) = MODES.iter().find(|m| m.id == mode) else { return Vec::new() };
    let markers = map.get("markers").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    let of = |kind: &'static str| markers.iter().filter(move |m| m.get("type").and_then(Value::as_str) == Some(kind));
    if mode.id == "br" {
        // GameRoo generates starts around a BR centre. Older maps can still
        // use a player spawn with the default circle. Ignore malformed points
        // just as the server's Forge importer does.
        let placed = |m: &Value| (0..3).all(|i| m["p"][i].as_f64().is_some_and(|v| v.abs() < 1e6));
        let start = |m: &Value| {
            placed(m) && (m.get("team").is_none() || matches!(m["team"].as_u64(), Some(0 | 1)))
        };
        if of("br_centre").any(placed) || of("spawn").any(start) {
            return Vec::new();
        }
        return vec!["a BR centre or a player spawn (team 1 or any team)".to_owned()];
    }
    let spawns = |team: u64| of("spawn").filter(|m| m.get("team").and_then(Value::as_u64).unwrap_or(0) == team).count();
    let any = spawns(0);
    let mut out = Vec::new();
    if mode.any_spawn && of("spawn").count() == 0 {
        out.push("a player spawn (any team)".to_owned());
    }
    if mode.area && of("corner").count() < 3 {
        out.push("a play area (3 or more corners)".to_owned());
    }
    for p in mode.points {
        let n = spawns(u64::from(p.team)) + if p.special { 0 } else { any };
        if n == 0 && p.required {
            let any_ok = if p.special { "" } else { ", or an any-team spawn" };
            out.push(format!("a {} (a team {} spawn{any_ok})", p.label.to_lowercase(), p.team));
        }
    }
    out
}

/// "Needs a red spawn (...) and a blue spawn (...)."
pub(crate) fn needs_text(missing: &[String]) -> String {
    match missing {
        [] => "Ready".to_owned(),
        [one] => format!("Needs {one}."),
        [rest @ .., last] => format!("Needs {} and {last}.", rest.join(", ")),
    }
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
    #[serde(default)]
    pub sha256: String,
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
    /// A published map's content (as of `sha256`), read to check it.
    Map(String, String, Result<Value, String>),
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
    /// Each published map's check, by id: the version checked (sha256),
    /// and per mode what it still needs (None: it couldn't be read).
    pub checks: BTreeMap<String, (String, Option<BTreeMap<String, Vec<String>>>)>,
    /// The published maps themselves, as read for the checks: what "Copy to
    /// my library" copies.
    pub maps: BTreeMap<String, Value>,
    reading: bool,
    asked: Option<Instant>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

impl Pools {
    pub fn new(hub: String) -> Pools {
        let (tx, rx) = mpsc::channel();
        Pools { hub, list: None, error: None, busy: None, checks: BTreeMap::new(), maps: BTreeMap::new(), reading: false, asked: None, tx, rx }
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

    /// Reads the published maps that changed since they were checked (one
    /// thread, one map after another).
    fn read_changed(&mut self) {
        if self.reading {
            return;
        }
        let Some(list) = &self.list else { return };
        let todo: Vec<(String, String)> = list
            .values()
            .filter(|p| self.checks.get(&p.id).is_none_or(|(sha, _)| *sha != p.sha256))
            .map(|p| (p.id.clone(), p.sha256.clone()))
            .collect();
        if todo.is_empty() {
            return;
        }
        self.reading = true;
        let (tx, hub) = (self.tx.clone(), self.hub.clone());
        std::thread::spawn(move || {
            for (id, sha) in todo {
                let got = super::fetch::get(&hub, &format!("v1/maps/{id}"), 5 << 20)
                    .and_then(|b| serde_json::from_slice::<Value>(&b).map_err(|e| e.to_string()))
                    .and_then(|v| v.get("map").cloned().ok_or_else(|| "no map in the record".to_owned()));
                if tx.send(Msg::Map(id, sha, got)).is_err() {
                    return;
                }
            }
            let _ = tx.send(Msg::Map(String::new(), String::new(), Err(String::new())));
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
                    if let Some(list) = &self.list {
                        self.checks.retain(|id, _| list.contains_key(id));
                    }
                    self.read_changed();
                }
                // The end of a reading run: anything that changed meanwhile is next.
                Msg::Map(id, _, _) if id.is_empty() => {
                    self.reading = false;
                    self.read_changed();
                }
                Msg::Map(id, sha, got) => {
                    let check = got.as_ref().ok().map(|map| MODES.iter().map(|m| (m.id.to_owned(), missing(map, m.id))).collect());
                    if let Ok(map) = got {
                        self.maps.insert(id.clone(), map);
                    }
                    self.checks.insert(id, (sha, check));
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
                                self.checks.remove(&id);
                                self.maps.remove(&id);
                            }
                        }
                        self.read_changed();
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
    fn a_map_is_checked_as_gameroo_does() {
        let corner = |x: f64| json!({ "type": "corner", "p": [x, 0, 0] });
        let spawn = |team: u32| json!({ "type": "spawn", "team": team, "p": [0, 0, 0] });
        let map = |markers: Vec<Value>| json!({ "markers": markers });
        // Corners only: no spawn for anything.
        let bare = map(vec![corner(0.0), corner(1.0), corner(2.0)]);
        assert_eq!(missing(&bare, "tdm").len(), 2);
        assert!(needs_text(&missing(&bare, "tdm")).starts_with("Needs a red spawn"));
        // An any-team spawn stands in for every team that isn't special.
        let any = map(vec![spawn(0)]);
        assert!(missing(&any, "tdm").is_empty());
        assert!(missing(&any, "icm").is_empty(), "the finish line and checkpoint are optional");
        assert!(missing(&any, "br").is_empty());
        // Prop Hunt plays any map with a spawn, whatever its team.
        assert_eq!(missing(&bare, "ph"), vec!["a player spawn (any team)"]);
        assert!(missing(&any, "ph").is_empty() && missing(&map(vec![spawn(2)]), "ph").is_empty());
        assert_eq!(mode_name("ph"), "Prop Hunt");
        let mut with_area = bare.clone();
        with_area["markers"].as_array_mut().unwrap().push(spawn(0));
        assert!(missing(&with_area, "br").is_empty());
        // Team spawns: red only isn't enough for TDM.
        assert_eq!(missing(&map(vec![spawn(1)]), "tdm").len(), 1);
        assert!(missing(&map(vec![spawn(1), spawn(2)]), "tdm").is_empty());
        assert_eq!(needs_text(&[]), "Ready");
    }

    #[test]
    fn battle_royale_accepts_a_centre_or_a_player_spawn() {
        let map = |kind: &str, team: u32, p: Value| json!({ "markers": [{ "type": kind, "team": team, "p": p }] });
        let centre = map("br_centre", 0, json!([-2250.5, 40, 25]));
        assert!(missing(&centre, "br").is_empty());
        assert!(!missing(&centre, "gg").is_empty());
        assert!(missing(&map("spawn", 1, json!([0, 0, 0])), "br").is_empty());
        for team in 2..=4 {
            assert!(!missing(&map("spawn", team, json!([0, 0, 0])), "br").is_empty());
        }
        for p in [
            json!(null),
            json!([0, 1]),
            json!([0, "one", 2]),
            json!([0, 0, -1000000]),
        ] {
            assert!(!missing(&map("br_centre", 0, p), "br").is_empty());
        }
    }

    #[test]
    fn the_hubs_list_reads() {
        let v = json!([{ "id": "m-a", "name": "Docks", "modes": ["tdm", "br"], "by": "Jay", "updated": 5, "sha256": "x", "size": 3 }]);
        let l: Vec<Published> = read(v).unwrap();
        assert_eq!(l[0].modes, vec!["tdm", "br"]);
    }
}
