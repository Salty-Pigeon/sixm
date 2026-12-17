//! What this fork adds for gamemodes, on the client: a resource can read and
//! set the local player's health, kill them, make them invincible or freeze
//! them, let them fly through walls (noclip), and see or leave the vehicle
//! they are in. A server's resource asks
//! for these with `net.emit`; the client script that receives it calls them.
//!
//! Everything here acts on the local player only, as `teleport.to` does:
//! what others see follows through FasterMP's own sync (a death is a death).
//! The one exception is hiding: a resource can make the local player's ped,
//! or this game's copy of another player, invisible here (`ped.visible`,
//! `ped.player_visible`), so a gamemode can draw something else in its place.
//! That is local to this game too: nothing about it is sent.
//!
//! Freezing and invincibility are holds, kept per resource: the player is
//! frozen while any resource holds it, and a resource's holds end when it
//! stops (or the server changes). They are put on again if the ped changes
//! (a respawn, a skin), and freezing waits while a teleport runs.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use larp_mod_api::{Args, Guid, Mod, Vector3, game, natives as n};

use crate::world;

/// The fork's name, for a server's scripts to tell our client from another
/// FasterMP's (`FORK` in every client VM).
pub const FORK: &str = "gameroo";

/// How often holds are put on again.
const REAPPLY: Duration = Duration::from_millis(250);

/// Noclip speed, in metres a second; Shift goes `FAST` times quicker.
const FLY_SPEED: f32 = 12.0;
const FAST: f32 = 4.0;

// Virtual keys for noclip.
const VK_W: u32 = 0x57;
const VK_A: u32 = 0x41;
const VK_S: u32 = 0x53;
const VK_D: u32 = 0x44;
const VK_Q: u32 = 0x51;
const VK_E: u32 = 0x45;
const VK_SPACE: u32 = 0x20;
const VK_SHIFT: u32 = 0x10;
const VK_CONTROL: u32 = 0x11;

struct Holds {
    frozen: BTreeSet<String>,
    invincible: BTreeSet<String>,
    noclip: BTreeSet<String>,
    /// The ped they were last put on, and when.
    ped: Option<Guid>,
    at: Option<Instant>,
    /// When noclip last moved the player.
    flown: Option<Instant>,
    /// `world.lights`: each resource's glows, drawn every tick.
    lights: BTreeMap<String, Vec<Light>>,
    /// `ped.noclip(true, opts)`: each flying resource's way of flying.
    fly: BTreeMap<String, Flight>,
    /// `ped.fly(...)`: the last steer a resource gave, and when.
    steer: Option<([f32; 3], f32, Instant)>,
    /// `ped.fly_velocity(...)`: the last velocity a resource gave, and when.
    drift: Option<([f32; 3], Instant)>,
    /// `ped.visible` and `ped.player_visible`: who each resource hides.
    hidden: BTreeMap<String, BTreeSet<Who>>,
    /// The peds made invisible, to show again.
    unseen: BTreeMap<Who, Guid>,
    /// When the hidden peds were last made invisible again.
    hidden_at: Option<Instant>,
    /// `ped.player_nameplate`: whose name each resource hides, ped still shown.
    nameless: BTreeMap<String, BTreeSet<u32>>,
}

/// Whose ped a resource hides: the local player's, or this game's copy of
/// another player.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Who {
    Me,
    Player(u32),
}

/// Most players a resource may hide at once.
pub const MAX_HIDDEN: usize = 128;

/// How a resource flies: by noclip's own keys, or steered (`ped.fly`), and
/// how fast.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Flight {
    pub keys: bool,
    pub speed: f32,
}

impl Default for Flight {
    fn default() -> Self {
        Flight { keys: true, speed: FLY_SPEED }
    }
}

/// A steer is the resource's for this long; then the flight stops.
const STEER_FOR: std::time::Duration = std::time::Duration::from_millis(150);

/// A glow in the world: place, colour, range and intensity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Light {
    pub at: [f32; 3],
    pub rgb: [u8; 3],
    pub range: f32,
    pub intensity: f32,
}

/// Most glows a resource may keep, and how far from the camera one is drawn.
pub const MAX_LIGHTS: usize = 64;
const LIGHT_DISTANCE: f32 = 250.0;
/// Most places `world.project` takes in one call.
pub const MAX_PROJECT: usize = 256;

static HOLDS: Mutex<Holds> = Mutex::new(Holds {
    frozen: BTreeSet::new(),
    invincible: BTreeSet::new(),
    noclip: BTreeSet::new(),
    ped: None,
    at: None,
    flown: None,
    lights: BTreeMap::new(),
    fly: BTreeMap::new(),
    steer: None,
    drift: None,
    hidden: BTreeMap::new(),
    unseen: BTreeMap::new(),
    hidden_at: None,
    nameless: BTreeMap::new(),
});

fn holds() -> std::sync::MutexGuard<'static, Holds> {
    HOLDS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn me(m: &Mod) -> Result<Guid, String> {
    game::player_ped(m).ok_or_else(|| "no player ped".to_owned())
}

fn freeze(m: &Mod, ped: Guid, on: bool) {
    // A teleport freezes and lets go of the ped itself: not under it.
    if !crate::tp::pending() {
        m.call(n::FREEZE_ENTITY_POSITION, &Args::new().guid(ped).bool(on));
    }
}

fn invincible(m: &Mod, ped: Guid, on: bool) {
    m.call(n::SET_ENTITY_INVINCIBLE, &Args::new().guid(ped).bool(on));
}

/// `ped.health()`: the local player's health, nil without a ped.
pub fn health(m: &Mod) -> Option<i32> {
    game::player_ped(m).and_then(|ped| world::health(m, ped))
}

/// `ped.max_health()`.
pub fn max_health(m: &Mod) -> Option<i32> {
    game::player_ped(m).and_then(|ped| world::max_health(m, ped))
}

/// `ped.set_health(n)`: from 0 (dead) to the ped's most.
pub fn set_health(m: &Mod, value: i32) -> Result<(), String> {
    let ped = me(m)?;
    let most = world::max_health(m, ped).filter(|h| *h > 0).unwrap_or(i32::MAX);
    world::set_health(m, ped, value.clamp(0, most)).ok_or_else(|| "the game refused".to_owned())
}

/// `ped.kill()`: as a death from any other cause; FasterMP tells the server and
/// brings the player back as after any death. Invincibility is let go first:
/// this fork's own hold, and the protection a `ped.set` or the `god` resource
/// asked for ([`crate::god`]), which is set again for the next character.
pub fn kill(m: &Mod) -> Result<(), String> {
    let ped = me(m)?;
    if !holds().invincible.is_empty() || crate::god::on() {
        invincible(m, ped, false);
    }
    world::set_health(m, ped, 0).ok_or_else(|| "the game refused".to_owned())
}

/// Takes or gives back `owner`'s holds; the ped changes only when the first
/// hold starts or the last one ends.
fn hold(m: &Mod, owner: &str, frozen: Option<bool>, inv: Option<bool>) -> Result<(), String> {
    let ped = me(m)?;
    let mut h = holds();
    if let Some(on) = frozen {
        let was = !h.frozen.is_empty();
        if on { h.frozen.insert(owner.to_owned()); } else { h.frozen.remove(owner); }
        if was != !h.frozen.is_empty() { freeze(m, ped, !was); }
    }
    if let Some(on) = inv {
        let was = !h.invincible.is_empty();
        if on { h.invincible.insert(owner.to_owned()); } else { h.invincible.remove(owner); }
        if was != !h.invincible.is_empty() { invincible(m, ped, !was); }
    }
    Ok(())
}

/// `ped.freeze(on)`.
pub fn set_frozen(m: &Mod, owner: &str, on: bool) -> Result<(), String> {
    hold(m, owner, Some(on), None)
}

/// `ped.invincible(on)`.
pub fn set_invincible(m: &Mod, owner: &str, on: bool) -> Result<(), String> {
    hold(m, owner, None, Some(on))
}

/// `ped.noclip(on)`: flies the player through walls with the camera. W A S D
/// move, Space or E go up, Ctrl or Q go down, Shift goes faster. The player
/// cannot be hurt while flying. A hold, kept per resource like freezing.
///
/// `flight`: with `keys` false noclip reads no keys and the resource steers
/// it (`ped.fly`), so its own keys (Q, E, Ctrl, a pad) stay its own.
pub fn set_noclip(m: &Mod, owner: &str, on: bool, flight: Option<Flight>) -> Result<(), String> {
    let ped = me(m)?;
    let landed = {
        let mut h = holds();
        let was = !h.noclip.is_empty();
        if on {
            h.noclip.insert(owner.to_owned());
            let mut f = flight.unwrap_or_default();
            f.speed = if f.speed.is_finite() { f.speed.clamp(1.0, 200.0) } else { FLY_SPEED };
            h.fly.insert(owner.to_owned(), f);
        } else {
            h.noclip.remove(owner);
            h.fly.remove(owner);
        }
        h.flown = None;
        h.steer = None;
        h.drift = None;
        was && h.noclip.is_empty()
    };
    if landed {
        land(m, ped);
    }
    Ok(())
}

/// Whether any resource has the player in noclip.
pub fn noclipping() -> bool {
    !holds().noclip.is_empty()
}

/// A script's teleport while in noclip: the player is already frozen,
/// unhurt and without collision, flying by setting their position, so the
/// jump is one more such step, however far or high. (FasterMP's own teleport is
/// for a player on foot: it refuses a frozen player, or one more than 2 m
/// above the ground.) Not from a vehicle.
pub fn jump_to(m: &Mod, to: Vector3) -> Result<(), String> {
    if !finite(&[to.x, to.y, to.z]) {
        return Err("not a place".into());
    }
    let ped = me(m)?;
    if world::vehicle_of(m, ped).is_some() {
        return Err("get out of the vehicle first".into());
    }
    let heading = m.call(n::GET_FINAL_RENDERED_CAM_ROT, &Args::new().int(2)).map_or(0.0, |r| r.vector().z.to_degrees());
    world::set_coords_heading_no_offset(m, ped, to, heading).ok_or("the game didn't move the player")?;
    holds().flown = None;
    m.log(&format!("tp: noclip jump to {to}"));
    Ok(())
}

/// `ped.fly(forward, right, up, fast)`: this tick's steer for a steered
/// noclip (each -1..1, `fast` a speed multiplier 0.1..10). Kept for
/// [`STEER_FOR`], so a resource steers every tick.
pub fn set_steer(forward: f32, right: f32, up: f32, fast: f32) -> Result<(), String> {
    if ![forward, right, up, fast].iter().all(|v| v.is_finite()) {
        return Err("not a number".into());
    }
    let c = |v: f32| v.clamp(-1.0, 1.0);
    holds().steer = Some(([c(forward), c(right), c(up)], fast.clamp(0.1, 10.0), Instant::now()));
    Ok(())
}

/// Fastest a resource may move a steered noclip, each way (m/s).
pub const DRIFT_MAX: f32 = 200.0;

/// `ped.fly_velocity(x, y, z)`: this tick's velocity for a steered noclip,
/// in the world's own directions (m/s), whatever the camera does. Kept for
/// [`STEER_FOR`] like a steer, and used in place of one while it is fresh.
pub fn set_drift(x: f32, y: f32, z: f32) -> Result<(), String> {
    if ![x, y, z].iter().all(|v| v.is_finite()) {
        return Err("not a number".into());
    }
    let c = |v: f32| v.clamp(-DRIFT_MAX, DRIFT_MAX);
    holds().drift = Some(([c(x), c(y), c(z)], Instant::now()));
    Ok(())
}

/// Ends noclip: collision back, and the freeze and invincibility it put on
/// let go unless a resource holds them.
fn land(m: &Mod, ped: Guid) {
    m.call(n::SET_ENTITY_COLLISION, &Args::new().guid(ped).bool(true).bool(true));
    let (frozen, inv) = {
        let h = holds();
        (!h.frozen.is_empty(), !h.invincible.is_empty())
    };
    if !frozen { freeze(m, ped, false); }
    if !inv { invincible(m, ped, false); }
}

/// The way to fly, for camera `pitch` and `heading` (radians, heading 0 is
/// north and turns to the west) and the keys: `forward`, `right` and `up`,
/// each -1, 0 or 1. Not normalized.
fn fly_direction(pitch: f32, heading: f32, forward: f32, right: f32, up: f32) -> [f32; 3] {
    let (sh, ch) = heading.sin_cos();
    let (sp, cp) = pitch.sin_cos();
    let ahead = [-sh * cp, ch * cp, sp];
    let side = [ch, sh, 0.0];
    [
        ahead[0] * forward + side[0] * right,
        ahead[1] * forward + side[1] * right,
        ahead[2] * forward + up,
    ]
}

fn axis(m: &Mod, plus: &[u32], minus: &[u32]) -> f32 {
    let down = |keys: &[u32]| keys.iter().any(|k| m.key_down(*k));
    f32::from(u8::from(down(plus))) - f32::from(u8::from(down(minus)))
}

/// One step of noclip: every tick, so the flight is smooth.
fn fly(m: &Mod, ped: Guid, typing: bool) {
    if crate::tp::pending() || world::vehicle_of(m, ped).is_some() {
        return;
    }
    let now = Instant::now();
    let dt = {
        let mut h = holds();
        let dt = h.flown.map_or(0.0, |at| now.duration_since(at).as_secs_f32().min(0.1));
        h.flown = Some(now);
        dt
    };
    m.call(n::SET_ENTITY_COLLISION, &Args::new().guid(ped).bool(false).bool(false));
    m.call(n::FREEZE_ENTITY_POSITION, &Args::new().guid(ped).bool(true));
    invincible(m, ped, true);
    let Some(rot) = m.call(n::GET_FINAL_RENDERED_CAM_ROT, &Args::new().int(2)).map(|r| r.vector()) else { return };
    let Some(at) = game::coords(m, ped) else { return };
    // Steered when any flying resource steers; the slowest speed asked wins.
    let (steered, speed, steer) = {
        let h = holds();
        let steered = h.fly.values().any(|f| !f.keys);
        let speed = h.fly.values().map(|f| f.speed).fold(f32::INFINITY, f32::min);
        (steered, if speed.is_finite() { speed } else { FLY_SPEED }, h.steer)
    };
    // A fresh velocity is the whole of a steered flight: no camera in it.
    let drift = holds().drift.filter(|(_, at)| steered && now.duration_since(*at) < STEER_FOR);
    if let Some((v, _)) = drift {
        let to = Vector3::new(at.x + v[0] * dt, at.y + v[1] * dt, at.z + v[2] * dt);
        world::set_coords_heading_no_offset(m, ped, to, rot.z.to_degrees());
        return;
    }
    let (fwd, right, up, fast) = if steered {
        match steer {
            Some((v, mult, at)) if now.duration_since(at) < STEER_FOR => (v[0], v[1], v[2], mult),
            _ => (0.0, 0.0, 0.0, 1.0),
        }
    } else if !typing && crate::controller::foreground() {
        let fast = if m.key_down(VK_SHIFT) { FAST } else { 1.0 };
        (axis(m, &[VK_W], &[VK_S]), axis(m, &[VK_D], &[VK_A]), axis(m, &[VK_SPACE, VK_E], &[VK_CONTROL, VK_Q]), fast)
    } else {
        (0.0, 0.0, 0.0, 1.0)
    };
    let d = fly_direction(rot.x, rot.z, fwd, right, up);
    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    // Not normalised below 1: a half-pushed stick flies at half speed.
    let step = if len > 0.0 { speed * fast * dt / len.max(1.0) } else { 0.0 };
    let to = Vector3::new(at.x + d[0] * step, at.y + d[1] * step, at.z + d[2] * step);
    // Face where the camera looks, so the player is seen flying that way.
    world::set_coords_heading_no_offset(m, ped, to, rot.z.to_degrees());
}

/// `ped.visible(on)` and `ped.player_visible(id, on)`: hides or shows a ped in
/// this game only. A hold, kept per resource: the ped shows again when no
/// resource hides it, and a resource's hiding ends when it stops. The ped
/// keeps its collision, so it is still hit, pushed and run over.
pub fn set_hidden(owner: &str, who: Who, hidden: bool) -> Result<(), String> {
    let mut h = holds();
    if hidden {
        let set = h.hidden.entry(owner.to_owned()).or_default();
        if set.len() >= MAX_HIDDEN && !set.contains(&who) {
            return Err(format!("at most {MAX_HIDDEN} hidden players a resource"));
        }
        set.insert(who);
    } else if let Some(set) = h.hidden.get_mut(owner) {
        set.remove(&who);
        if set.is_empty() {
            h.hidden.remove(owner);
        }
    }
    h.hidden_at = None; // applied on the next tick, not the next quarter second
    Ok(())
}

/// The other players some resource hides here: they get no name over their
/// head and no marker on the map.
pub fn hidden_players() -> BTreeSet<u32> {
    holds()
        .hidden
        .values()
        .flatten()
        .filter_map(|w| match w {
            Who::Player(id) => Some(*id),
            Who::Me => None,
        })
        .collect()
}

/// `ped.player_nameplate(id, on)`: hides or shows another player's name over
/// their head in this game only; their ped and map marker stay (a disguise).
/// A hold per resource, like `set_hidden`, ended when the resource stops.
pub fn set_nameless(owner: &str, id: u32, hidden: bool) -> Result<(), String> {
    let mut h = holds();
    if hidden {
        let set = h.nameless.entry(owner.to_owned()).or_default();
        if set.len() >= MAX_HIDDEN && !set.contains(&id) {
            return Err(format!("at most {MAX_HIDDEN} hidden nameplates a resource"));
        }
        set.insert(id);
    } else if let Some(set) = h.nameless.get_mut(owner) {
        set.remove(&id);
        if set.is_empty() {
            h.nameless.remove(owner);
        }
    }
    Ok(())
}

/// The other players whose name some resource hides here.
pub fn nameless_players() -> BTreeSet<u32> {
    holds().nameless.values().flatten().copied().collect()
}

/// What to do about hidden peds: `want` is everyone hidden and the ped each
/// has now (None: none here), `unseen` the peds made invisible so far. Gives
/// the peds to make invisible (a new ped at once, the rest when `again`) and
/// the ones to show (no longer hidden). A ped that was replaced is left
/// alone: it is going, or its owner (a skin) shows it itself.
fn hide_plan(want: &BTreeMap<Who, Option<Guid>>, unseen: &BTreeMap<Who, Guid>, again: bool) -> (Vec<(Who, Guid)>, Vec<Guid>) {
    let hide = want
        .iter()
        .filter_map(|(w, g)| g.map(|g| (*w, g)))
        .filter(|(w, g)| again || unseen.get(w) != Some(g))
        .collect();
    let show = unseen.iter().filter(|(w, _)| !want.contains_key(w)).map(|(_, g)| *g).collect();
    (hide, show)
}

fn show(m: &Mod, ped: Guid, on: bool) {
    m.call(n::SET_ENTITY_VISIBLE, &Args::new().guid(ped).bool(on).bool(false));
}

/// Once a tick: a hidden player's new ped (a respawn, a skin, a copy that
/// just came into view) is made invisible at once, and all of them again now
/// and then, since the game or FasterMP may have shown one.
fn hide_tick(m: &Mod) {
    let (wanted, unseen, again) = {
        let mut h = holds();
        if h.hidden.is_empty() && h.unseen.is_empty() {
            return;
        }
        let now = Instant::now();
        let again = h.hidden_at.is_none_or(|at| now.duration_since(at) >= REAPPLY);
        if again {
            h.hidden_at = Some(now);
        }
        let wanted: BTreeSet<Who> = h.hidden.values().flatten().copied().collect();
        (wanted, h.unseen.clone(), again)
    };
    // The peds are looked up with HOLDS let go: puppets has its own lock.
    let want: BTreeMap<Who, Option<Guid>> = wanted
        .into_iter()
        .map(|w| {
            let ped = match w {
                Who::Me => game::player_ped(m),
                Who::Player(id) => crate::puppets::ped_of(id),
            };
            (w, ped)
        })
        .collect();
    let (hide, back) = hide_plan(&want, &unseen, again);
    for (_, ped) in &hide {
        show(m, *ped, false);
    }
    for ped in back {
        if world::exists(m, ped) {
            show(m, ped, true);
        }
    }
    let mut h = holds();
    h.unseen = want.into_iter().filter_map(|(w, g)| g.map(|g| (w, g))).collect();
}

/// A stopped resource's holds end.
pub fn release(m: &Mod, owner: &str) {
    let (unfreeze, vulnerable, landed) = {
        let mut h = holds();
        // Its hidden peds are shown again by the next tick.
        if h.hidden.remove(owner).is_some() {
            h.hidden_at = None;
        }
        h.nameless.remove(owner);
        let f = h.frozen.remove(owner) && h.frozen.is_empty();
        let i = h.invincible.remove(owner) && h.invincible.is_empty();
        let l = h.noclip.remove(owner) && h.noclip.is_empty();
        h.lights.remove(owner);
        if h.fly.remove(owner).is_some_and(|f| !f.keys) {
            h.steer = None;
            h.drift = None;
        }
        (f, i, l)
    };
    if let Some(ped) = game::player_ped(m) {
        if landed { land(m, ped); }
        if unfreeze { freeze(m, ped, false); }
        if vulnerable { invincible(m, ped, false); }
    }
}

/// Once a tick: flies a noclipping player, puts the holds on a new ped, and
/// again now and then (the game or FasterMP may have let go of them). `typing`:
/// a text box has the keys, so noclip does not move.
pub fn tick(m: &Mod, typing: bool) {
    hide_tick(m);
    let (frozen, inv, noclip, glowing) = {
        let h = holds();
        (!h.frozen.is_empty(), !h.invincible.is_empty(), !h.noclip.is_empty(), !h.lights.is_empty())
    };
    if glowing {
        draw_lights(m);
    }
    if noclip {
        if let Some(ped) = game::player_ped(m) {
            fly(m, ped, typing);
        }
    }
    if !frozen && !inv {
        return;
    }
    let Some(ped) = game::player_ped(m) else { return };
    let now = Instant::now();
    {
        let mut h = holds();
        let fresh = h.ped != Some(ped);
        if !fresh && h.at.is_some_and(|at| now.duration_since(at) < REAPPLY) {
            return;
        }
        h.ped = Some(ped);
        h.at = Some(now);
    }
    if frozen { freeze(m, ped, true); }
    if inv { invincible(m, ped, true); }
}

fn finite(v: &[f32]) -> bool {
    v.iter().all(|c| c.is_finite() && c.abs() < 100_000.0)
}

/// `world.lights(list)`: replaces `owner`'s glows (an empty list ends them).
pub fn set_lights(owner: &str, mut list: Vec<Light>) {
    list.retain(|l| finite(&l.at) && l.range.is_finite() && l.intensity.is_finite());
    list.truncate(MAX_LIGHTS);
    for l in &mut list {
        l.range = l.range.clamp(0.5, 50.0);
        l.intensity = l.intensity.clamp(0.0, 50.0);
    }
    let mut h = holds();
    if list.is_empty() {
        h.lights.remove(owner);
    } else {
        h.lights.insert(owner.to_owned(), list);
    }
}

/// The glows near the camera, every tick (a light lasts one frame).
fn draw_lights(m: &Mod) {
    let Some(cam) = m.call(n::GET_FINAL_RENDERED_CAM_COORD, &Args::new()).map(|r| r.vector()) else { return };
    let lights: Vec<Light> = holds().lights.values().flatten().copied().collect();
    let far = LIGHT_DISTANCE * LIGHT_DISTANCE;
    for l in lights {
        let d = [l.at[0] - cam.x, l.at[1] - cam.y, l.at[2] - cam.z];
        if d[0] * d[0] + d[1] * d[1] + d[2] * d[2] > far {
            continue;
        }
        m.call(
            n::DRAW_LIGHT_WITH_RANGE,
            &Args::new()
                .vector(Vector3::new(l.at[0], l.at[1], l.at[2]))
                .int(l.rgb[0].into())
                .int(l.rgb[1].into())
                .int(l.rgb[2].into())
                .float(l.range)
                .float(l.intensity),
        );
    }
}

/// `world.camera()`: where the camera is and where it looks: x, y, z, then
/// heading (degrees, 0 is north, turning to the west) and pitch (degrees).
pub fn camera(m: &Mod) -> Option<[f32; 5]> {
    let at = m.call(n::GET_FINAL_RENDERED_CAM_COORD, &Args::new()).map(|r| r.vector())?;
    let rot = m.call(n::GET_FINAL_RENDERED_CAM_ROT, &Args::new().int(2)).map(|r| r.vector())?;
    let v = [at.x, at.y, at.z, rot.z, rot.x];
    finite(&v).then_some(v)
}

/// `world.project(list)`: world places (x, y, z, x, y, z, ...) as places on
/// the screen, 0 to 1 from the top left (x, y, x, y, ...); -1, -1 for one
/// behind the camera or off the screen.
pub fn project(m: &Mod, flat: &[f32]) -> Vec<f32> {
    let mut out = Vec::with_capacity(flat.len() / 3 * 2);
    for p in flat.chunks_exact(3).take(MAX_PROJECT) {
        let (mut x, mut y) = (f32::NAN, f32::NAN);
        let seen = finite(p)
            && m.call(
                n::GET_SCREEN_COORD_FROM_WORLD_COORD,
                &Args::new().vector(Vector3::new(p[0], p[1], p[2])).ptr(&mut x).ptr(&mut y),
            )
            .is_some_and(|r| r.bool());
        if seen && x.is_finite() && y.is_finite() && (-0.5..=1.5).contains(&x) && (-0.5..=1.5).contains(&y) {
            out.extend([x, y]);
        } else {
            out.extend([-1.0, -1.0]);
        }
    }
    out
}

/// `ped.vehicle()`: the server's object id of the vehicle the player is in,
/// `false` for one that is not a server object, nil on foot.
pub fn vehicle(m: &Mod) -> Option<Option<u32>> {
    let ped = game::player_ped(m)?;
    let car = world::vehicle_of(m, ped)?;
    Some(crate::objects::object_id_for_vehicle(car))
}

/// `ped.leave_vehicle()`: out at once, beside it. False when on foot.
pub fn leave_vehicle(m: &Mod) -> Result<bool, String> {
    let ped = me(m)?;
    if crate::tp::pending() {
        return Err("a teleport is under way".into());
    }
    if world::vehicle_of(m, ped).is_none() {
        return Ok(false);
    }
    let at = game::coords(m, ped).ok_or("no position")?;
    game::teleport(m, ped, Vector3::new(at.x + 2.5, at.y, at.z + 0.5)).ok_or("the game refused")?;
    crate::ride::left_local_vehicle();
    Ok(true)
}

/// The weapons the title is known to hand the local player (8 hex digits,
/// as in the `weapons` resource's list): only these may be asked for.
pub const WEAPONS: &[&str] = &[
    "13a8dc79", "362c337e", "29e48687", "0208ac5f", "027df103",
    "ed6e6008", "6b992eee", "d39bacd9", "517ab3f0", "25eae03c",
    "c24e18bf", "82ace2d4", "eba4bbde", "9b1c613c", "ccca787d",
    // The rest of gameroo's GR.WEAPONS (weapon spawns): the game's weapon specs
    // (WEAPONSPEC_*_DEFAULT), not every one tried in game yet.
    "63701876", "9fcad864", "5875b5dc", "a0f6d6a7", "29eb8ae0",
    "a96d4140", "63900e61", "40c2bfb8", "796a1f2a", "b0942fb7",
    "241c85a2", "9b877501", "817f229b", "78f78bad", "3b209582",
    "42a2194a", "5ea6e528", "f238661c", "a4c51aae", "8a47693c",
    "62315124", "2e40179c", "6ee185ac", "3a7f4de1", "5dd5e66d",
    "298d4e30", "1cdd313e", "d20c3144", "b371b958", "e685e32f",
    "5694b416", "77080f3e", "acbf3e81", "2f824957", "3db03763",
    "f6f083a9", "d1882243", "f2fb85f4", "1fef3cbd", "7115d13a",
    "9a605b86", "e9578d10", "25dcbacc",
];

/// A weapon asked for and not yet in hand is asked for again only after this.
const REGIVE: Duration = Duration::from_secs(3);

/// The last weapon asked for: a give arrives some frames later, so polling
/// `ped.equip` must not stack copies.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Given {
    ped: Guid,
    item: u64,
    at: Instant,
    /// Asked for with ammo.
    ammo: bool,
    /// It came: in hand since.
    arrived: bool,
}
static GIVEN: Mutex<Option<Given>> = Mutex::new(None);

/// Whether to give `item` now, and with ammo (when `ammo` is wanted), after
/// `last`. Not while a give is on its way (for [`REGIVE`]). A give with ammo
/// that never came (a weapon that takes none) is tried again without, and
/// the other way round. A weapon had before and lost since (a death) is a
/// new give.
fn next_give(last: Option<Given>, ped: Guid, item: u64, ammo: bool, now: Instant) -> Option<bool> {
    match last {
        Some(g) if g.ped == ped && g.item == item && !g.arrived => {
            (now.duration_since(g.at) >= REGIVE).then_some(ammo && !g.ammo)
        }
        _ => Some(ammo),
    }
}

/// `ped.weapon()`: the weapon in the player's hand, as 8 hex digits
/// (unarmed is `5595784f`), nil without a ped.
pub fn weapon(m: &Mod) -> Option<String> {
    let ped = game::player_ped(m)?;
    Some(format!("{:08x}", world::weapon(m, ped) & 0xffff_ffff))
}

/// `ped.weapon_model()`: the model of the weapon object in the player's hand,
/// as 16 hex digits (what `props.create` takes), nil when there is none
/// (unarmed, or the title made no object for it).
pub fn weapon_model(m: &Mod) -> Option<String> {
    let ped = game::player_ped(m)?;
    let object = world::weapon_object(m, ped)?;
    let model = world::model_of(m, object).filter(|&v| v != 0)?;
    Some(format!("{model:016x}"))
}

/// `ped.unequip(key)`: takes a weapon from [`WEAPONS`] away from the player.
/// True when they no longer have it (checked after), false when it stayed;
/// then how it went, in words.
pub fn unequip(m: &Mod, key: &str) -> Result<(bool, String), String> {
    let key = key.trim_start_matches("0x").to_ascii_lowercase();
    if !WEAPONS.contains(&key.as_str()) {
        return Err(format!("not a known weapon: {key}"));
    }
    let item = u64::from_str_radix(&key, 16).map_err(|e| e.to_string())?;
    let ped = me(m)?;
    let (gone, how) = world::unequip_weapon(m, ped, item);
    m.log(&format!("unequip {key}: {} ({how})", if gone { "gone" } else { "still held" }));
    if gone {
        // Asked for again later, it is given again at once.
        let mut given = GIVEN.lock().unwrap_or_else(PoisonError::into_inner);
        if matches!(*given, Some(g) if g.ped == ped && g.item == item) {
            *given = None;
        }
    }
    Ok((gone, how))
}

/// `ped.equip(key, ammo)`: puts a weapon from [`WEAPONS`] in the player's
/// hand, asking for it first if they don't have it (then with `ammo` rounds,
/// if given). True once it is in hand; call again (a timer is fine) until
/// then. False while dead, in a vehicle or teleporting. A weapon not on the
/// list is an error.
pub fn equip(m: &Mod, key: &str, ammo: Option<u32>) -> Result<bool, String> {
    let key = key.trim_start_matches("0x").to_ascii_lowercase();
    if !WEAPONS.contains(&key.as_str()) {
        return Err(format!("not a known weapon: {key}"));
    }
    let item = u64::from_str_radix(&key, 16).map_err(|e| e.to_string())?;
    let ped = me(m)?;
    if crate::tp::pending() || crate::story::active(m) || crate::combat::dead() || world::is_dead(m, ped)
        || !world::health(m, ped).is_some_and(|hp| hp > 0)
        || game::in_any_vehicle(m, ped) != Some(false)
    {
        return Ok(false);
    }
    let in_hand = |m: &Mod| world::weapon(m, ped) & 0xffff_ffff == item;
    let arrived = || {
        if let Some(g) = GIVEN.lock().unwrap_or_else(PoisonError::into_inner).as_mut().filter(|g| g.ped == ped && g.item == item) {
            g.arrived = true;
        }
    };
    if in_hand(m) {
        arrived();
        return Ok(true);
    }
    let ammo = ammo.filter(|a| *a > 0);
    let now = Instant::now();
    let give = {
        let mut given = GIVEN.lock().unwrap_or_else(PoisonError::into_inner);
        let give = next_give(*given, ped, item, ammo.is_some(), now);
        if let Some(with_ammo) = give {
            *given = Some(Given { ped, item, at: now, ammo: with_ammo, arrived: false });
        }
        give
    };
    if let Some(with_ammo) = give.filter(|_| !world::has_weapon(m, ped, item)) {
        m.log(&format!("equip {key}: giving it{}", if with_ammo { format!(" with {} rounds", ammo.unwrap_or(0)) } else { String::new() }));
    }
    let ok = world::equip_with(m, ped, item, give.is_some(), give.and_then(|w| if w { ammo } else { None })) && in_hand(m);
    if ok {
        arrived();
    }
    Ok(ok)
}

/// `ped.give_ammo(key, ammo)`: `ammo` more rounds for a weapon from
/// [`WEAPONS`] the player has (the weapon given again, with ammo: the game
/// adds it, up to what the weapon holds). "added"; "missing" when they
/// don't have it (then [`equip`] gives it, with ammo); "wait" while dead, in
/// a vehicle or teleporting. Call it once per pickup, not on a timer.
pub fn give_ammo(m: &Mod, key: &str, ammo: u32) -> Result<&'static str, String> {
    let key = key.trim_start_matches("0x").to_ascii_lowercase();
    if !WEAPONS.contains(&key.as_str()) {
        return Err(format!("not a known weapon: {key}"));
    }
    let item = u64::from_str_radix(&key, 16).map_err(|e| e.to_string())?;
    let ped = me(m)?;
    if crate::tp::pending() || crate::story::active(m) || crate::combat::dead() || world::is_dead(m, ped)
        || !world::health(m, ped).is_some_and(|hp| hp > 0)
        || game::in_any_vehicle(m, ped) != Some(false)
    {
        return Ok("wait");
    }
    if ammo == 0 || !world::has_weapon(m, ped, item) {
        return Ok("missing");
    }
    world::give_weapon_with(m, ped, item as u32, Some(ammo));
    m.log(&format!("give_ammo {key}: {ammo} rounds"));
    Ok("added")
}

/// `ped.enter_vehicle(id)`: puts the player in the driver's seat (or `seat`,
/// passengers from 0) of the server object `id` (from `spawn_car` on the
/// server) at once. True once they sit in it; false while the car has not
/// arrived here yet, or the player is falling, dead or teleporting: call again.
pub fn enter_vehicle(m: &Mod, id: u32, seat: i32) -> Result<bool, String> {
    let ped = me(m)?;
    let Some(car) = crate::objects::seat_vehicle(id) else { return Ok(false) };
    if world::vehicle_of(m, ped) == Some(car) {
        return Ok(true);
    }
    if crate::tp::pending() {
        return Ok(false);
    }
    if !(-1..=15).contains(&seat) {
        return Err("a seat is -1 (driver) to 15".into());
    }
    if world::vehicle_of(m, ped).is_some() {
        leave_vehicle(m)?;
        return Ok(false);
    }
    world::put_in(m, ped, car, seat);
    Ok(world::vehicle_of(m, ped) == Some(car))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_weapons_are_eight_hex_digits() {
        for key in WEAPONS {
            assert_eq!(key.len(), 8);
            assert!(u64::from_str_radix(key, 16).is_ok());
        }
    }

    #[test]
    fn a_give_with_ammo_that_never_comes_is_tried_without() {
        let (ped, t) = (Guid::default(), Instant::now());
        let later = t + REGIVE;
        // The first give: with ammo when wanted.
        assert_eq!(next_give(None, ped, 7, true, t), Some(true));
        assert_eq!(next_give(None, ped, 7, false, t), Some(false));
        let sent = Given { ped, item: 7, at: t, ammo: true, arrived: false };
        // On its way: not again yet; then without ammo; then with again.
        assert_eq!(next_give(Some(sent), ped, 7, true, t), None);
        assert_eq!(next_give(Some(sent), ped, 7, true, later), Some(false));
        assert_eq!(next_give(Some(Given { ammo: false, ..sent }), ped, 7, true, later), Some(true));
        // Had, then lost (a death): a new give, with ammo.
        assert_eq!(next_give(Some(Given { arrived: true, ..sent }), ped, 7, true, t), Some(true));
        // Another weapon: at once.
        assert_eq!(next_give(Some(sent), ped, 8, true, t), Some(true));
    }

    #[test]
    fn holds_are_per_resource() {
        let mut h = Holds {
            frozen: BTreeSet::new(),
            invincible: BTreeSet::new(),
            noclip: BTreeSet::new(),
            ped: None,
            at: None,
            flown: None,
            lights: BTreeMap::new(),
            fly: BTreeMap::new(),
            steer: None,
            drift: None,
            hidden: BTreeMap::new(),
            unseen: BTreeMap::new(),
            hidden_at: None,
            nameless: BTreeMap::new(),
        };
        h.frozen.insert("a".into());
        h.frozen.insert("b".into());
        assert!(h.frozen.remove("a") && !h.frozen.is_empty(), "b still holds");
        assert!(!h.frozen.remove("a"), "a has nothing left to release");
        assert!(h.frozen.remove("b") && h.frozen.is_empty());
    }

    #[test]
    fn a_hidden_ped_is_hidden_at_once_and_shown_when_let_go() {
        let (a, b, c) = (Guid { low: 1, high: 1 }, Guid { low: 2, high: 1 }, Guid { low: 3, high: 1 });
        let want = |list: &[(Who, Option<Guid>)]| list.iter().copied().collect::<BTreeMap<_, _>>();
        let seen = |list: &[(Who, Guid)]| list.iter().copied().collect::<BTreeMap<_, _>>();
        // Newly hidden: at once, whether or not it is time to do them all again.
        assert_eq!(hide_plan(&want(&[(Who::Me, Some(a))]), &seen(&[]), false), (vec![(Who::Me, a)], vec![]));
        // Already invisible: only again now and then.
        let done = seen(&[(Who::Me, a), (Who::Player(7), b)]);
        let both = want(&[(Who::Me, Some(a)), (Who::Player(7), Some(b))]);
        assert_eq!(hide_plan(&both, &done, false), (vec![], vec![]));
        assert_eq!(hide_plan(&both, &done, true), (vec![(Who::Me, a), (Who::Player(7), b)], vec![]));
        // A new ped for a hidden player (a respawn): at once; the old one is left alone.
        assert_eq!(hide_plan(&want(&[(Who::Me, Some(a)), (Who::Player(7), Some(c))]), &done, false), (vec![(Who::Player(7), c)], vec![]));
        // A hidden player with no ped here: nothing to do, and nothing shown.
        assert_eq!(hide_plan(&want(&[(Who::Me, Some(a)), (Who::Player(7), None)]), &done, false), (vec![], vec![]));
        // No longer hidden: shown again.
        assert_eq!(hide_plan(&want(&[(Who::Me, Some(a))]), &done, false), (vec![], vec![b]));
    }

    #[test]
    fn hiding_is_per_resource_and_bounded() {
        set_hidden("hide-a", Who::Player(900_001), true).unwrap();
        set_hidden("hide-b", Who::Player(900_001), true).unwrap();
        set_hidden("hide-b", Who::Me, true).unwrap();
        assert!(hidden_players().contains(&900_001));
        set_hidden("hide-a", Who::Player(900_001), false).unwrap();
        assert!(hidden_players().contains(&900_001), "b still hides them");
        set_hidden("hide-b", Who::Player(900_001), false).unwrap();
        assert!(!hidden_players().contains(&900_001));
        set_hidden("hide-b", Who::Me, false).unwrap();
        assert!(!holds().hidden.contains_key("hide-b"));
        for id in 0..MAX_HIDDEN as u32 {
            set_hidden("hide-c", Who::Player(910_000 + id), true).unwrap();
        }
        assert!(set_hidden("hide-c", Who::Player(999_999), true).is_err());
        assert!(set_hidden("hide-c", Who::Player(910_000), true).is_ok(), "one already hidden is fine");
        holds().hidden.remove("hide-c");
    }

    #[test]
    fn hiding_names_is_per_resource_and_bounded() {
        set_nameless("name-a", 920_001, true).unwrap();
        set_nameless("name-b", 920_001, true).unwrap();
        assert!(nameless_players().contains(&920_001));
        assert!(!hidden_players().contains(&920_001), "the ped is not hidden");
        set_nameless("name-a", 920_001, false).unwrap();
        assert!(nameless_players().contains(&920_001), "b still hides the name");
        set_nameless("name-b", 920_001, false).unwrap();
        assert!(!nameless_players().contains(&920_001));
        assert!(!holds().nameless.contains_key("name-b"));
        for id in 0..MAX_HIDDEN as u32 {
            set_nameless("name-c", 930_000 + id, true).unwrap();
        }
        assert!(set_nameless("name-c", 999_998, true).is_err());
        assert!(set_nameless("name-c", 930_000, true).is_ok(), "one already hidden is fine");
        holds().nameless.remove("name-c");
        assert!(!nameless_players().contains(&930_000));
    }

    #[test]
    fn lights_are_per_resource_bounded_and_end_with_it() {
        let glow = |x: f32| Light { at: [x, 0.0, 0.0], rgb: [255, 0, 0], range: 500.0, intensity: -1.0 };
        set_lights("test-a", vec![glow(1.0), glow(f32::NAN)]);
        set_lights("test-b", (0..100).map(|i| glow(i as f32)).collect());
        {
            let h = holds();
            let a = &h.lights["test-a"];
            assert_eq!(a.len(), 1, "a place that is not a number is dropped");
            assert_eq!((a[0].range, a[0].intensity), (50.0, 0.0));
            assert_eq!(h.lights["test-b"].len(), MAX_LIGHTS);
        }
        set_lights("test-a", Vec::new());
        holds().lights.remove("test-b");
        assert!(!holds().lights.contains_key("test-a"));
    }

    fn near(a: [f32; 3], b: [f32; 3]) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5)
    }

    #[test]
    fn noclip_flies_where_the_camera_looks() {
        use std::f32::consts::FRAC_PI_2;
        // Heading 0 looks north (+y); its right is east (+x).
        assert!(near(fly_direction(0.0, 0.0, 1.0, 0.0, 0.0), [0.0, 1.0, 0.0]));
        assert!(near(fly_direction(0.0, 0.0, 0.0, 1.0, 0.0), [1.0, 0.0, 0.0]));
        // Heading turns west: a quarter turn looks west, its right is north.
        assert!(near(fly_direction(0.0, FRAC_PI_2, 1.0, 0.0, 0.0), [-1.0, 0.0, 0.0]));
        assert!(near(fly_direction(0.0, FRAC_PI_2, 0.0, 1.0, 0.0), [0.0, 1.0, 0.0]));
        // Looking straight up, forward climbs; up and back cancel out.
        assert!(near(fly_direction(FRAC_PI_2, 0.0, 1.0, 0.0, 0.0), [0.0, 0.0, 1.0]));
        assert!(near(fly_direction(FRAC_PI_2, 0.0, -1.0, 0.0, 1.0), [0.0, 0.0, 0.0]));
    }
}
