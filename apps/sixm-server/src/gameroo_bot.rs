//! `bot --gameroo`: a test player for a server that runs the GameRoo
//! resource. It does the little a game on the GameRoo client does for a round
//! to go on with it: says which client it is (`gameroo:hello`), goes where the
//! server puts it (`gameroo:spawn`) and says it has landed (`gameroo:loaded`),
//! loses health to hits and dies of them, and obeys the server's word on its
//! health (`gameroo:ped`). It comes back five seconds after dying, as a game
//! does, unless the server holds it dead.
//!
//! The server can also steer it (`gameroo:bot`, sent by the resource's
//! `GR.bot`): `goto x y z`, `hold`, `revive`, `die [killer]`, `attack <player>
//! [damage] [seconds]`, `stop`, `emit <event> [args]` and `say <text>`.
//!
//! Nothing here talks to the server: each call says what to do ([`Do`]), and
//! the bot's loop does it. That keeps the rules testable without one.

use larp_net::{EntityRef, Impact, NetObject, ObjectKind, PlayerState, flags};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// Full health, as the bot's states say it.
const FULL: i32 = 200;
/// How long a game stays dead before it comes back by itself.
const DEAD_FOR: Duration = Duration::from_secs(5);
/// The server sends a spawn this far above the place, for a game to drop
/// from; a bot has no ground to land on, so it takes it off again.
const SPAWN_LIFT: f32 = 1.0;

/// What the bot's loop should do next.
#[derive(Debug, PartialEq)]
pub(super) enum Do {
    Emit(String, Vec<Value>),
    Move([f32; 3]),
    Die(Option<u32>, u64),
    Respawn,
    Hit { target: u32, damage: i32 },
    Say(String),
}

#[derive(Clone, Copy)]
struct Attack {
    target: u32,
    damage: i32,
    every: Duration,
    last: Option<Instant>,
}

pub(super) struct Gameroo {
    build: u32,
    hp: i32,
    dead_since: Option<Instant>,
    /// The server said to stay dead until it says otherwise.
    hold: bool,
    /// The round's number, for `gameroo:loaded`.
    serial: Option<Value>,
    vehicle: Option<u32>,
    said_hello: bool,
    attack: Option<Attack>,
}

fn num(args: &[Value], i: usize) -> Option<f64> {
    args.get(i).and_then(Value::as_f64).filter(|v| v.is_finite())
}

fn id(args: &[Value], i: usize) -> Option<u32> {
    num(args, i).filter(|v| *v >= 1.0 && v.fract() == 0.0 && *v <= f64::from(u32::MAX)).map(|v| v as u32)
}

impl Gameroo {
    pub(super) fn new(build: u32) -> Self {
        Gameroo { build, hp: FULL, dead_since: None, hold: false, serial: None, vehicle: None, said_hello: false, attack: None }
    }

    pub(super) fn is_dead(&self) -> bool {
        self.dead_since.is_some()
    }

    pub(super) fn health(&self) -> i16 {
        self.hp.clamp(0, FULL) as i16
    }

    /// The assignment and the shared object can arrive in either order.
    pub(super) fn drive<'a>(
        &self, me: u32, lookup: impl FnOnce(u32) -> Option<&'a NetObject>, state: &mut PlayerState,
    ) -> Option<PlayerState> {
        let id = self.vehicle?;
        let car = lookup(id)?;
        if car.owner != me || car.kind != ObjectKind::Vehicle || self.is_dead() {
            return None;
        }
        state.seat_parent = id;
        state.seat = -1;
        state.vehicle = car.model;
        state.flags |= flags::DRIVER | flags::IN_VEHICLE | flags::ENGINE;
        state.heading = car.heading;
        Some(PlayerState { model: car.model, seat_parent: 0, health: 1000, ..*state })
    }

    fn hello(&self) -> Do {
        Do::Emit("gameroo:hello".into(), vec![json!({ "fork": "gameroo", "build": self.build, "hide": true, "bot": true })])
    }

    fn loaded(&self) -> Option<Do> {
        self.serial.clone().map(|s| Do::Emit("gameroo:loaded".into(), vec![s]))
    }

    fn die(&mut self, killer: Option<u32>, weapon: u64, now: Instant) -> Vec<Do> {
        if self.is_dead() {
            return vec![];
        }
        self.hp = 0;
        self.vehicle = None;
        self.dead_since = Some(now);
        vec![Do::Die(killer, weapon)]
    }

    fn respawn(&mut self) -> Vec<Do> {
        if !self.is_dead() {
            return vec![];
        }
        self.dead_since = None;
        self.hold = false;
        self.hp = FULL;
        vec![Do::Respawn]
    }

    fn hurt(&mut self, amount: i32, by: Option<u32>, weapon: u64, now: Instant) -> Vec<Do> {
        if self.is_dead() || amount <= 0 {
            return vec![];
        }
        self.hp -= amount.min(self.hp);
        if self.hp == 0 { self.die(by, weapon, now) } else { vec![] }
    }

    /// Run every turn of the bot's loop, once it has an id.
    pub(super) fn tick(&mut self, now: Instant) -> Vec<Do> {
        let mut out = vec![];
        if !self.said_hello {
            self.said_hello = true;
            out.push(self.hello());
        }
        if !self.hold && self.dead_since.is_some_and(|at| now.duration_since(at) >= DEAD_FOR) {
            out.extend(self.respawn());
        }
        if !self.is_dead()
            && let Some(a) = self.attack.as_mut()
            && a.last.is_none_or(|at| now.duration_since(at) >= a.every)
        {
            a.last = Some(now);
            out.push(Do::Hit { target: a.target, damage: a.damage });
        }
        out
    }

    /// Another player's hit on us (`me`): the server has let it through.
    pub(super) fn on_impact(&mut self, me: u32, from: u32, hit: &Impact, now: Instant) -> Vec<Do> {
        if hit.target != EntityRef::Player(me) || from == me {
            return vec![];
        }
        self.hurt(hit.damage, Some(from), hit.weapon, now)
    }

    /// A script event from the server.
    pub(super) fn on_event(&mut self, name: &str, args: &[Value], now: Instant) -> Vec<Do> {
        match name {
            // The resource started again: it has forgotten who we are.
            "gameroo:reset" | "gameroo:idle" => {
                self.vehicle = None;
                self.serial = None;
                if name == "gameroo:reset" { vec![self.hello()] } else { vec![] }
            }
            "gameroo:vehicle" => {
                self.vehicle = args.first().and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok()).filter(|&id| id != 0);
                vec![]
            }
            // A round's start, or the whole picture: both carry its number.
            "gameroo:start" | "gameroo:sync" => {
                let serial = args.first().and_then(|info| info.get("serial")).filter(|s| s.is_number()).cloned();
                if serial.is_some() && serial != self.serial {
                    self.vehicle = None;
                    self.serial = serial;
                    return self.loaded().into_iter().collect();
                }
                vec![]
            }
            "gameroo:spawn" => {
                let (Some(x), Some(y), Some(z)) = (num(args, 0), num(args, 1), num(args, 2)) else { return vec![] };
                self.vehicle = None;
                // The server only places the living; one it places is alive.
                let mut out = self.respawn();
                self.hp = FULL;
                out.push(Do::Move([x as f32, y as f32, z as f32 - SPAWN_LIFT]));
                out.extend(self.loaded());
                out
            }
            "gameroo:ped" => match args.first().and_then(Value::as_str) {
                Some("kill") => self.die(None, 0, now),
                Some("hurt") => self.hurt(num(args, 1).unwrap_or(0.0) as i32, None, 0, now),
                Some("health") => match num(args, 1) {
                    Some(v) if v <= 0.0 => self.die(None, 0, now),
                    Some(v) if !self.is_dead() => {
                        self.hp = (v as i32).min(FULL);
                        vec![]
                    }
                    _ => vec![],
                },
                _ => vec![],
            },
            "gameroo:bot" => self.steer(args, now),
            _ => vec![],
        }
    }

    fn steer(&mut self, args: &[Value], now: Instant) -> Vec<Do> {
        match args.first().and_then(Value::as_str) {
            Some("goto") => match (num(args, 1), num(args, 2), num(args, 3)) {
                (Some(x), Some(y), Some(z)) => vec![Do::Move([x as f32, y as f32, z as f32])],
                _ => vec![],
            },
            Some("hold") => {
                self.hold = true;
                vec![]
            }
            Some("revive") => self.respawn(),
            Some("die") => self.die(id(args, 1), 0, now),
            Some("attack") => {
                let Some(target) = id(args, 1) else { return vec![] };
                let damage = num(args, 2).map_or(25, |d| (d as i32).clamp(1, 10_000));
                let every = num(args, 3).map_or(2.0, |s| s.clamp(0.2, 600.0));
                self.attack = Some(Attack { target, damage, every: Duration::from_secs_f64(every), last: None });
                vec![]
            }
            Some("stop") => {
                self.attack = None;
                vec![]
            }
            Some("emit") => match args.get(1).and_then(Value::as_str) {
                // Its own steering is the server's to send, not ours to ask for.
                Some(name) if !name.trim().is_empty() && name != "gameroo:bot" => {
                    let list = args.get(2).and_then(Value::as_array).cloned().unwrap_or_default();
                    vec![Do::Emit(name.to_owned(), list)]
                }
                _ => vec![],
            },
            Some("say") => match args.get(1).and_then(Value::as_str) {
                Some(text) if !text.trim().is_empty() => vec![Do::Say(text.to_owned())],
                _ => vec![],
            },
            _ => vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use larp_net::ImpactKind;

    fn bot() -> (Gameroo, Instant) {
        let mut g = Gameroo::new(19399);
        let t = Instant::now();
        assert_eq!(g.tick(t).len(), 1, "the hello");
        (g, t)
    }

    #[test]
    fn drives_only_the_assigned_owned_vehicle_until_released() {
        let (mut g, t) = bot();
        let car: NetObject = serde_json::from_value(json!({
            "id":8,"owner":2,"kind":ObjectKind::Vehicle,"model":456,"tag":0,
            "pos":[1,2,3],"heading":45
        })).unwrap();
        let mut state = PlayerState::default();
        g.on_event("gameroo:vehicle", &[json!(8), json!(false)], t);
        assert!(g.drive(2, |_| None, &mut state).is_none());
        assert!(g.drive(3, |_| Some(&car), &mut state).is_none());
        let object = g.drive(2, |id| (id == 8).then_some(&car), &mut state).unwrap();
        assert_eq!((state.vehicle, state.seat_parent, state.seat), (456, 8, -1));
        assert_ne!(state.flags & flags::DRIVER, 0);
        assert_eq!(object.seat_parent, 0);
        for (event, args) in [
            ("gameroo:vehicle", vec![json!(false)]),
            ("gameroo:start", vec![json!({"serial": 2})]),
            ("gameroo:idle", vec![]),
            ("gameroo:ped", vec![json!("kill")]),
        ] {
            g.on_event("gameroo:vehicle", &[json!(8)], t);
            g.on_event(event, &args, t);
            assert_eq!(g.vehicle, None);
        }
    }

    #[test]
    fn says_which_client_it_is_once_and_again_when_asked() {
        let mut g = Gameroo::new(19399);
        let t = Instant::now();
        let hello = Do::Emit("gameroo:hello".into(), vec![json!({ "fork": "gameroo", "build": 19399, "hide": true, "bot": true })]);
        assert_eq!(g.tick(t), vec![hello]);
        assert!(g.tick(t).is_empty());
        assert_eq!(g.on_event("gameroo:reset", &[], t).len(), 1);
    }

    #[test]
    fn goes_to_its_spawn_and_says_it_landed_with_the_rounds_number() {
        let (mut g, t) = bot();
        // No round known yet: it moves, with nothing to say.
        assert_eq!(g.on_event("gameroo:spawn", &[json!(10), json!(20), json!(31)], t), vec![Do::Move([10.0, 20.0, 30.0])]);
        let loaded = Do::Emit("gameroo:loaded".into(), vec![json!(7)]);
        assert_eq!(g.on_event("gameroo:start", &[json!({ "serial": 7 }), json!([])], t), vec![loaded]);
        assert!(g.on_event("gameroo:sync", &[json!({ "serial": 7 })], t).is_empty(), "the same round again");
        assert!(g.on_event("gameroo:sync", &[json!(false)], t).is_empty(), "no game on");
        let moved = g.on_event("gameroo:spawn", &[json!(1), json!(2), json!(3)], t);
        assert_eq!(moved, vec![Do::Move([1.0, 2.0, 2.0]), Do::Emit("gameroo:loaded".into(), vec![json!(7)])]);
        assert!(g.on_event("gameroo:spawn", &[json!("x"), json!(2), json!(3)], t).is_empty());
    }

    #[test]
    fn hits_take_health_and_the_last_one_kills_with_the_hitter_named() {
        let (mut g, t) = bot();
        let hit = |target, damage| Impact::hit(target, ImpactKind::Bullet, damage, 9, [0.0; 3]);
        assert!(g.on_impact(5, 2, &hit(6, 500), t).is_empty(), "a hit on someone else");
        assert!(g.on_impact(5, 5, &hit(5, 500), t).is_empty(), "its own");
        assert!(g.on_impact(5, 2, &hit(5, 0), t).is_empty(), "a push");
        assert!(g.on_impact(5, 2, &hit(5, 150), t).is_empty());
        assert_eq!(g.health(), 50);
        assert_eq!(g.on_impact(5, 3, &hit(5, 80), t), vec![Do::Die(Some(3), 9)]);
        assert!(g.is_dead() && g.health() == 0);
        assert!(g.on_impact(5, 2, &hit(5, 80), t).is_empty(), "the dead die once");
    }

    #[test]
    fn comes_back_after_five_seconds_unless_held() {
        let (mut g, t) = bot();
        assert_eq!(g.on_event("gameroo:ped", &[json!("kill")], t), vec![Do::Die(None, 0)]);
        assert!(g.tick(t + Duration::from_secs(4)).is_empty());
        assert_eq!(g.tick(t + Duration::from_secs(5)), vec![Do::Respawn]);
        assert_eq!(g.health(), 200);

        g.on_event("gameroo:ped", &[json!("kill")], t);
        g.on_event("gameroo:bot", &[json!("hold")], t);
        assert!(g.tick(t + Duration::from_secs(600)).is_empty(), "held: it lies there");
        assert_eq!(g.on_event("gameroo:bot", &[json!("revive")], t), vec![Do::Respawn]);
        assert!(g.on_event("gameroo:bot", &[json!("revive")], t).is_empty(), "alive already");
        // The hold ended with that life.
        g.on_event("gameroo:ped", &[json!("kill")], t);
        assert_eq!(g.tick(t + Duration::from_secs(5)), vec![Do::Respawn]);
    }

    #[test]
    fn a_spawn_brings_a_held_body_back_first() {
        let (mut g, t) = bot();
        g.on_event("gameroo:bot", &[json!("die"), json!(4)], t);
        g.on_event("gameroo:bot", &[json!("hold")], t);
        let out = g.on_event("gameroo:spawn", &[json!(0), json!(0), json!(1)], t);
        assert_eq!(out, vec![Do::Respawn, Do::Move([0.0, 0.0, 0.0])]);
    }

    #[test]
    fn the_servers_word_on_health() {
        let (mut g, t) = bot();
        assert!(g.on_event("gameroo:ped", &[json!("hurt"), json!(60)], t).is_empty());
        assert_eq!(g.health(), 140);
        g.on_event("gameroo:ped", &[json!("health"), json!(100000)], t);
        assert_eq!(g.health(), 200);
        assert!(g.on_event("gameroo:ped", &[json!("freeze"), json!(true)], t).is_empty());
        assert_eq!(g.on_event("gameroo:ped", &[json!("hurt"), json!(999)], t), vec![Do::Die(None, 0)]);
    }

    #[test]
    fn attacks_on_a_timer_while_alive_until_told_to_stop() {
        let (mut g, t) = bot();
        g.on_event("gameroo:bot", &[json!("attack"), json!(3), json!(40), json!(2)], t);
        assert_eq!(g.tick(t), vec![Do::Hit { target: 3, damage: 40 }]);
        assert!(g.tick(t + Duration::from_secs(1)).is_empty());
        assert_eq!(g.tick(t + Duration::from_secs(2)), vec![Do::Hit { target: 3, damage: 40 }]);
        g.on_event("gameroo:ped", &[json!("kill")], t + Duration::from_secs(2));
        g.on_event("gameroo:bot", &[json!("hold")], t);
        assert!(g.tick(t + Duration::from_secs(9)).is_empty(), "the dead don't swing");
        g.on_event("gameroo:bot", &[json!("revive")], t);
        g.on_event("gameroo:bot", &[json!("stop")], t);
        assert!(g.tick(t + Duration::from_secs(20)).is_empty());
        // Defaults, and a target that is no player id.
        g.on_event("gameroo:bot", &[json!("attack"), json!(8)], t);
        assert_eq!(g.tick(t + Duration::from_secs(30)), vec![Do::Hit { target: 8, damage: 25 }]);
        g.on_event("gameroo:bot", &[json!("stop")], t);
        g.on_event("gameroo:bot", &[json!("attack"), json!(-1)], t);
        assert!(g.tick(t + Duration::from_secs(60)).is_empty());
    }

    #[test]
    fn sends_what_it_is_told_to_but_never_its_own_steering() {
        let (mut g, t) = bot();
        let out = g.on_event("gameroo:bot", &[json!("emit"), json!("gameroo:ttt_buy"), json!([1])], t);
        assert_eq!(out, vec![Do::Emit("gameroo:ttt_buy".into(), vec![json!(1)])]);
        let out = g.on_event("gameroo:bot", &[json!("emit"), json!("gameroo:ttt_search")], t);
        assert_eq!(out, vec![Do::Emit("gameroo:ttt_search".into(), vec![])]);
        assert!(g.on_event("gameroo:bot", &[json!("emit"), json!("gameroo:bot"), json!(["die"])], t).is_empty());
        assert!(g.on_event("gameroo:bot", &[json!("emit"), json!(" ")], t).is_empty());
        assert_eq!(g.on_event("gameroo:bot", &[json!("say"), json!("hi")], t), vec![Do::Say("hi".into())]);
        assert_eq!(g.on_event("gameroo:bot", &[json!("goto"), json!(1), json!(2), json!(3)], t), vec![Do::Move([1.0, 2.0, 3.0])]);
        assert!(g.on_event("gameroo:bot", &[json!("dance")], t).is_empty());
        assert!(g.on_event("other:event", &[], t).is_empty());
    }
}
