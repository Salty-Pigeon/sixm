//! `props.*`: objects and vehicles a resource places in this game only
//! (GameRoo's Forge maps; the contract is the gamemode repo's
//! `docs/FORGE.md`). Nothing here is networked: every client spawns a map
//! itself. Each prop belongs to the resource that made it, has an id of that
//! resource's, and goes when the resource stops ([`release`]).
//!
//! Making one is asynchronous, as for sixm's own spawns (`crate::tick`): the
//! model is asked for, the create native is called, and the entity it makes
//! is found a frame or so later by place and model (the nearest of that
//! model that is not the player's, not anyone else's in sixm and not what was
//! there before). It is then put exactly in place, turned, frozen, and given
//! its collision and alpha.
//!
//! Only props near the camera exist ([`DEFAULT_RADIUS`], `props.stream`):
//! farther ones are deleted and come back when the camera nears them again,
//! nearest first, a few a tick ([`IN_FLIGHT`]), so a big map doesn't hitch.
//!
//! Vehicles use `CREATE_VEHICLE` ([`world::request_vehicle`], checked live).
//! Objects use `CREATE_OBJECT` (0xb5d931480f975ee7), whose hash is a guess by
//! order and whose arguments are from IDA only: NOT VERIFIED. It is tried
//! defensively ([`object_args`]); a model that never shows is not tried again
//! this session, and `props.probe` (`mod sixm prop <hex>`) reports what
//! happens for one model, step by step, to check it in the game.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use larp_mod_api::{Args, Guid, Mod, Result4, Vector3, game, natives as n, script::camera};

use crate::world;

/// Most props a resource may have.
pub const MAX_PER_RESOURCE: usize = 2000;
/// The spawn radius around the camera by default, and its bounds (m).
pub const DEFAULT_RADIUS: f32 = 400.0;
pub const MIN_RADIUS: f32 = 50.0;
pub const MAX_RADIUS: f32 = 1500.0;
/// A prop is deleted only this far past the radius, so one at its edge is
/// not made and deleted over and over.
const HYSTERESIS: f32 = 1.15;
/// Most creations under way at once, and most started in a tick.
const IN_FLIGHT: usize = 6;
const STARTS_PER_TICK: usize = 2;
/// How long a model may take to load, and a made entity to be found.
const MODEL_WAIT: Duration = Duration::from_secs(15);
const FIND_WAIT: Duration = Duration::from_secs(5);
/// How far from its spot a made entity may be (the title may drop it).
const FIND_RADIUS: f32 = 4.0;
/// How often a ready prop's entity is checked to be still there, and how
/// many are checked in a tick.
const CHECK_EVERY: Duration = Duration::from_secs(2);
const CHECKS_PER_TICK: usize = 8;
/// How long a deleted entity is not taken for a new one (the game removes
/// it over several frames, and meanwhile it can be found).
const DEAD_FOR: Duration = Duration::from_secs(10);
/// Most different models remembered as not to be made.
const MAX_BAD: usize = 512;
/// How long a probe's entity is left to be seen.
const PROBE_SHOWN: Duration = Duration::from_secs(20);
/// Places and rotations must be finite and below this.
const LIMIT: f64 = 100_000.0;

/// What a prop is made as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Object,
    Vehicle,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Object => "object",
            Kind::Vehicle => "vehicle",
        }
    }
}

/// A prop as asked for: rotations in degrees (x pitch, y roll, z heading).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spec {
    pub model: u64,
    /// `None`: a vehicle if `IS_THIS_MODEL_A_*` says so, else an object.
    pub kind: Option<Kind>,
    pub pos: [f32; 3],
    pub rot: [f32; 3],
    pub alpha: u8,
    pub collision: bool,
    pub frozen: bool,
    /// Which of the model's colour variants an object is; `None`: as made.
    pub tint: Option<u8>,
}

/// The fields of a Lua spec, unchecked.
#[derive(Clone, Debug, Default)]
pub struct Fields {
    pub model: Option<String>,
    pub kind: Option<String>,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub z: Option<f64>,
    pub rx: Option<f64>,
    pub ry: Option<f64>,
    pub rz: Option<f64>,
    pub alpha: Option<f64>,
    pub collision: Option<bool>,
    pub frozen: Option<bool>,
    pub tint: Option<f64>,
}

/// A model as 1 to 16 hex digits (an optional `0x`), not zero.
pub fn parse_model(text: &str) -> Result<u64, String> {
    let hex = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")).unwrap_or(text);
    if hex.is_empty() || hex.len() > 16 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("`{text}` is not a model (16 hex digits)"));
    }
    match u64::from_str_radix(hex, 16) {
        Ok(0) | Err(_) => Err(format!("`{text}` is not a model (16 hex digits)")),
        Ok(v) => Ok(v),
    }
}

fn number(name: &str, v: Option<f64>) -> Result<Option<f32>, String> {
    match v {
        Some(v) if !v.is_finite() || v.abs() >= LIMIT => Err(format!("{name} is not a number below 100000")),
        Some(v) => Ok(Some(v as f32)),
        None => Ok(None),
    }
}

/// Most colour variants asked for: more than any model seen has.
pub const TINT_MAX: u8 = 31;

fn tint(v: Option<f64>) -> Result<Option<u8>, String> {
    match v {
        Some(v) if !v.is_finite() => Err("tint is not a number".into()),
        Some(v) => Ok(Some(v.round().clamp(0.0, f64::from(TINT_MAX)) as u8)),
        None => Ok(None),
    }
}

fn alpha(v: Option<f64>) -> Result<Option<u8>, String> {
    match v {
        Some(v) if !v.is_finite() => Err("alpha is not a number".into()),
        Some(v) => Ok(Some(v.round().clamp(0.0, 255.0) as u8)),
        None => Ok(None),
    }
}

impl Spec {
    /// A whole spec: a model and a place are needed, the rest has defaults.
    pub fn from_fields(f: &Fields) -> Result<Spec, String> {
        let model = parse_model(f.model.as_deref().ok_or("give a model (16 hex digits)")?)?;
        let kind = match f.kind.as_deref() {
            None => None,
            Some("object") => Some(Kind::Object),
            Some("vehicle") => Some(Kind::Vehicle),
            Some(other) => return Err(format!("kind `{other}` is not \"object\" or \"vehicle\"")),
        };
        let need = |name: &str, v: Option<f64>| number(name, v)?.ok_or_else(|| format!("give {name}"));
        Ok(Spec {
            model,
            kind,
            pos: [need("x", f.x)?, need("y", f.y)?, need("z", f.z)?],
            rot: [number("rx", f.rx)?.unwrap_or(0.0), number("ry", f.ry)?.unwrap_or(0.0), number("rz", f.rz)?.unwrap_or(0.0)],
            alpha: alpha(f.alpha)?.unwrap_or(255),
            collision: f.collision.unwrap_or(true),
            frozen: f.frozen.unwrap_or(true),
            tint: tint(f.tint)?,
        })
    }

    /// This spec with `f`'s changes (model and kind stay); what changed.
    pub fn changed(&self, f: &Fields) -> Result<(Spec, Change), String> {
        let mut s = *self;
        let pos = [number("x", f.x)?, number("y", f.y)?, number("z", f.z)?];
        let rot = [number("rx", f.rx)?, number("ry", f.ry)?, number("rz", f.rz)?];
        for i in 0..3 {
            s.pos[i] = pos[i].unwrap_or(s.pos[i]);
            s.rot[i] = rot[i].unwrap_or(s.rot[i]);
        }
        s.alpha = alpha(f.alpha)?.unwrap_or(s.alpha);
        s.collision = f.collision.unwrap_or(s.collision);
        s.frozen = f.frozen.unwrap_or(s.frozen);
        s.tint = tint(f.tint)?.or(s.tint);
        let change = Change {
            pos: s.pos != self.pos,
            rot: s.rot != self.rot,
            alpha: s.alpha != self.alpha,
            collision: s.collision != self.collision,
            frozen: s.frozen != self.frozen,
            tint: s.tint != self.tint,
        };
        Ok((s, change))
    }

    fn at(&self) -> Vector3 {
        Vector3::new(self.pos[0], self.pos[1], self.pos[2])
    }
}

/// Which of a spec's parts an update changed.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Change {
    pub pos: bool,
    pub rot: bool,
    pub alpha: bool,
    pub collision: bool,
    pub frozen: bool,
    pub tint: bool,
}

/// The create natives an object is tried with, in order: `CREATE_OBJECT`,
/// then `CREATE_OBJECT_NO_OFFSET`. Both guessed (see the module).
const PATHS: [(u64, &str); 2] = [(n::CREATE_OBJECT, "CREATE_OBJECT"), (n::CREATE_OBJECT_NO_OFFSET, "CREATE_OBJECT_NO_OFFSET")];

/// Where a prop is in its life.
#[derive(Clone, Debug, PartialEq)]
enum Phase {
    /// In range, waiting for its turn.
    Waiting,
    /// Its model asked for; `path` is the object create path to try, `tries`
    /// how many were tried.
    Loading { since: Instant, path: usize, tries: usize },
    /// Created; looking for the entity.
    Asked { since: Instant, at: Vector3, before: Option<Guid>, path: usize, tries: usize },
    Ready(Guid),
    /// Out of range: no entity.
    Streamed,
    Failed(String),
}

impl Phase {
    fn state(&self) -> &'static str {
        match self {
            Phase::Waiting | Phase::Loading { .. } | Phase::Asked { .. } => "pending",
            Phase::Ready(_) => "ready",
            Phase::Streamed => "streamed",
            Phase::Failed(_) => "failed",
        }
    }
    fn in_flight(&self) -> bool {
        matches!(self, Phase::Loading { .. } | Phase::Asked { .. })
    }
}

struct Prop {
    spec: Spec,
    kind: Option<Kind>,
    phase: Phase,
    checked: Instant,
}

struct Owner {
    next: u32,
    radius: f32,
    props: BTreeMap<u32, Prop>,
}

impl Default for Owner {
    fn default() -> Self {
        Owner { next: 1, radius: DEFAULT_RADIUS, props: BTreeMap::new() }
    }
}

/// A creation whose prop went before its entity came: deleted when found.
struct Orphan {
    kind: Kind,
    model: u64,
    at: Vector3,
    before: Option<Guid>,
    since: Instant,
}

/// What a probe (`props.probe`) is doing.
enum Step {
    Loading { since: Instant },
    Asked { path: usize, since: Instant, before: Option<Guid> },
    Shown { entity: Guid, kind: Kind, until: Instant },
    Done,
}

struct Probe {
    kind: Kind,
    at: Vector3,
    lines: Vec<String>,
    step: Step,
    /// The finished report was handed out: the next call starts again.
    told: bool,
}

#[derive(Default)]
struct Props {
    owners: BTreeMap<String, Owner>,
    orphans: Vec<Orphan>,
    /// Models not to be made again this session, and why.
    bad: HashMap<u64, String>,
    /// Each model's kind, once asked.
    kinds: HashMap<u64, Kind>,
    /// Why objects can't be made at all this session (larp refused the
    /// create native: it blocks one that faulted).
    objects_refused: Option<String>,
    /// The object create path that last made one.
    object_path: usize,
    dead: Vec<(Guid, Instant)>,
    probes: BTreeMap<u64, Probe>,
}

static PROPS: Mutex<Option<Props>> = Mutex::new(None);
/// Every prop's entity, and whose prop it is: kept apart from [`PROPS`] so
/// [`is_prop`] (asked by other parts of sixm, and by [`found`] through
/// `crate::is_ours`) never waits on it.
static GUIDS: Mutex<Option<HashMap<Guid, (String, u32)>>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Props) -> R) -> R {
    let mut g: MutexGuard<'_, Option<Props>> = PROPS.lock().unwrap_or_else(PoisonError::into_inner);
    f(g.get_or_insert_with(Props::default))
}

fn guids<R>(f: impl FnOnce(&mut HashMap<Guid, (String, u32)>) -> R) -> R {
    let mut g = GUIDS.lock().unwrap_or_else(PoisonError::into_inner);
    f(g.get_or_insert_with(HashMap::new))
}

/// Whether `g` is a resource's prop.
pub fn is_prop(g: Guid) -> bool {
    g.is_some() && guids(|m| m.contains_key(&g))
}

/// Whose prop `g` is, and its id.
fn prop_of(g: Guid) -> Option<(String, u32)> {
    guids(|m| m.get(&g).cloned())
}

// ---- the game

/// Where the camera is, else the player.
fn camera(m: &Mod) -> Option<Vector3> {
    let finite = |v: Vector3| v.x.is_finite() && v.y.is_finite() && v.z.is_finite() && v.x.abs() < 100_000.0 && v.y.abs() < 100_000.0;
    m.call(n::GET_FINAL_RENDERED_CAM_COORD, &Args::new()).map(|r| r.vector()).filter(|v| finite(*v))
        .or_else(|| game::player_ped(m).and_then(|p| game::coords(m, p)))
}

/// Whether `model` is a vehicle (`IS_THIS_MODEL_A_CAR`, `_HELI`, `_PLANE`,
/// `_BOAT`, `_JETSKI`, all checked live). Bikes are not told apart by these:
/// give `kind = "vehicle"` for them.
fn detect(m: &Mod, model: u64) -> Kind {
    let vehicle = [n::IS_THIS_MODEL_A_CAR, n::IS_THIS_MODEL_A_HELI, n::IS_THIS_MODEL_A_PLANE, n::IS_THIS_MODEL_A_BOAT, n::IS_THIS_MODEL_A_JETSKI]
        .iter()
        .any(|native| m.call(*native, &Args::new().u64(model)).is_some_and(|r| r.bool()));
    if vehicle { Kind::Vehicle } else { Kind::Object }
}

/// `CREATE_OBJECT(model, pos, network, mission, dynamic, p5, p6, p7, p8, box)`
/// or `CREATE_OBJECT_NO_OFFSET(model, pos, network, mission, dynamic, p5,
/// p6, p7, box)`. The slots are the title's own (natives/catalog.tsv: `q v i
/// i ? i i i q i`, 11 slots, and `q v i i ? i i q i`, 10; a position is two
/// slots, as for `CREATE_PED`), with the box type the new entity's id is
/// written into last, as `CREATE_PED`'s and `CREATE_VEHICLE`'s
/// ([`world::ID_BOX`]). Until 2026-12-15 both were a slot short, so the box
/// type was read from past the arguments and the call faulted (larp then
/// blocks the native). What the middle flags mean is still a guess: not
/// networked, a mission entity (ours to delete), not dynamic.
pub(crate) fn object_args(model: u64, at: Vector3, path: usize) -> Args {
    let args = Args::new().u64(model).vector(at).bool(false).bool(true).bool(false);
    if path == 0 {
        args.bool(false).int(0).int(0).u64(0).u64(world::ID_BOX)
    } else {
        args.int(0).int(0).u64(0).u64(world::ID_BOX)
    }
}

#[cfg(test)]
mod object_args_tests {
    use super::*;

    #[test]
    fn the_slots_are_the_titles_with_the_id_box_last() {
        let at = Vector3::new(1.0, 2.0, 3.0);
        let a = object_args(0xabc, at, 0);
        let b = object_args(0xabc, at, 1);
        assert_eq!(a.slots().len(), 11, "CREATE_OBJECT reads q v i i ? i i i q i");
        assert_eq!(b.slots().len(), 10, "CREATE_OBJECT_NO_OFFSET reads q v i i ? i i q i");
        assert_eq!(*a.slots().last().unwrap(), world::ID_BOX);
        assert_eq!(*b.slots().last().unwrap(), world::ID_BOX);
        assert_eq!(a.slots()[0], 0xabc);
    }
}

/// The entity a create native gave back, if it gave one: this build's create
/// natives give a promise box instead (see [`world::request_ped`]). Taken
/// only if it has the run's entity tag (the low half, the player's has it
/// too), exists, and is of `model`.
fn direct(m: &Mod, r: &Result4, model: u64) -> Option<Guid> {
    let g = Guid { low: r.0[0], high: r.0[1] };
    let tag = game::player_ped(m)?.low;
    (g.is_some() && g.high != 0 && g.low == tag && world::exists(m, g) && world::model_of(m, g) == Some(model)).then_some(g)
}

/// `GET_CLOSEST_OBJECT_OF_TYPE(pos, radius, model, false, false, false)`:
/// the nearest object of `model`. `None`: the call did not run. Not
/// live-tested.
fn closest_object(m: &Mod, at: Vector3, radius: f32, model: u64) -> Option<Option<Guid>> {
    let r = m.call(n::GET_CLOSEST_OBJECT_OF_TYPE, &Args::new().vector(at).float(radius).u64(model).bool(false).bool(false).bool(false))?;
    let g = r.guid();
    Some((g.is_some() && g.high != 0).then_some(g))
}

fn closest(m: &Mod, kind: Kind, at: Vector3, model: u64) -> Option<Guid> {
    match kind {
        Kind::Vehicle => world::closest_vehicle(m, at, FIND_RADIUS, model),
        Kind::Object => closest_object(m, at, FIND_RADIUS, model).flatten(),
    }
}

/// The entity a creation made, once there: the nearest of its model to its
/// spot that is not the player's, not anyone's in sixm (props included), not
/// one being deleted and not what was there before.
fn found(m: &Mod, kind: Kind, model: u64, at: Vector3, before: Option<Guid>, dead: &[(Guid, Instant)]) -> Option<Guid> {
    let g = closest(m, kind, at, model)?;
    let taken = Some(g) == before
        || Some(g) == game::player_ped(m)
        || dead.iter().any(|(d, _)| *d == g)
        || crate::is_ours(g)
        || crate::puppets::is_puppet(g)
        || crate::objects::is_object(g)
        || crate::npcs::is_shared(g);
    (!taken && world::exists(m, g) && world::model_of(m, g) == Some(model)).then_some(g)
}

/// Whether `SET_ENTITY_COORDS_NO_OFFSET` (not live-tested) moves a prop
/// exactly: 0 not known yet, 1 yes, 2 no (`SET_ENTITY_COORDS` instead).
static NO_OFFSET: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Puts `g` at `to`: without the ground offset where that is seen to work.
fn place(m: &Mod, g: Guid, to: Vector3) {
    use std::sync::atomic::Ordering::Relaxed;
    let known = NO_OFFSET.load(Relaxed);
    if known != 2 && world::set_coords_no_offset(m, g, to).is_some() {
        if known == 1 {
            return;
        }
        let there = game::coords(m, g).is_some_and(|c| c.distance(to) < 0.25);
        NO_OFFSET.store(if there { 1 } else { 2 }, Relaxed);
        if there {
            return;
        }
    }
    world::set_coords(m, g, to);
}

fn set_frozen(m: &Mod, g: Guid, on: bool) {
    m.call(n::FREEZE_ENTITY_POSITION, &Args::new().guid(g).bool(on));
}

fn set_collision(m: &Mod, g: Guid, on: bool) {
    m.call(n::SET_ENTITY_COLLISION, &Args::new().guid(g).bool(on).bool(true));
}

/// `SET_OBJECT_TINT_INDEX(object, index)`, as the database has it: not
/// checked in the game.
fn set_tint(m: &Mod, g: Guid, tint: Option<u8>) {
    if let Some(t) = tint {
        m.call(n::SET_OBJECT_TINT_INDEX, &Args::new().guid(g).int(t.into()));
    }
}

fn set_alpha(m: &Mod, g: Guid, alpha: u8) {
    if alpha == 255 {
        m.call(n::RESET_ENTITY_ALPHA, &Args::new().guid(g));
    } else {
        m.call(n::SET_ENTITY_ALPHA, &Args::new().guid(g).int(alpha.into()).bool(false));
    }
}

fn rotation(spec: &Spec) -> Vector3 {
    Vector3::new(spec.rot[0], spec.rot[1], spec.rot[2])
}

/// Makes a found entity the prop `spec` asks for.
fn settle(m: &Mod, g: Guid, spec: &Spec, kind: Kind) {
    m.call(n::SET_ENTITY_AS_MISSION_ENTITY, &Args::new().guid(g).bool(true).bool(true));
    place(m, g, spec.at());
    world::set_rotation(m, g, rotation(spec));
    set_frozen(m, g, spec.frozen);
    set_collision(m, g, spec.collision);
    set_alpha(m, g, spec.alpha);
    if kind == Kind::Object {
        set_tint(m, g, spec.tint);
    }
    m.call(n::SET_ENTITY_INVINCIBLE, &Args::new().guid(g).bool(true));
    if kind == Kind::Vehicle {
        // A frozen prop: whole, engine off, nobody gets in.
        world::keep_whole(m, g);
        world::set_engine(m, g, false);
        m.call(n::SET_VEHICLE_DOORS_LOCKED, &Args::new().guid(g).int(2));
    }
}

/// Applies `change` to a prop's entity.
fn apply(m: &Mod, g: Guid, spec: &Spec, change: Change) {
    if change.pos {
        place(m, g, spec.at());
    }
    if change.rot || change.pos {
        world::set_rotation(m, g, rotation(spec));
    }
    if change.frozen {
        set_frozen(m, g, spec.frozen);
    }
    if change.collision {
        set_collision(m, g, spec.collision);
    }
    if change.tint {
        set_tint(m, g, spec.tint);
    }
    if change.alpha {
        set_alpha(m, g, spec.alpha);
    }
}

/// Deletes a prop's entity; one the game would not take is hidden and left
/// to the game to clean up.
fn delete(m: &Mod, g: Guid, kind: Kind, dead: &mut Vec<(Guid, Instant)>) {
    guids(|map| map.remove(&g));
    // The player isn't left hanging on something deleted.
    let carried = CARRY.lock().unwrap_or_else(PoisonError::into_inner).as_ref().is_some_and(|c| c.prop == g);
    if carried {
        uncarry(m, None);
    }
    let gone = match kind {
        Kind::Vehicle => world::try_delete(m, g, true) == Some(true),
        // The game clears the id even when it refuses: asked is all we know.
        Kind::Object => {
            world::delete_object(m, g);
            true
        }
    };
    if !gone {
        m.call(n::SET_ENTITY_VISIBLE, &Args::new().guid(g).bool(false));
        set_collision(m, g, false);
        world::release(m, g);
    }
    dead.retain(|(_, at)| at.elapsed() < DEAD_FOR);
    dead.push((g, Instant::now()));
}

fn remember_bad(bad: &mut HashMap<u64, String>, model: u64, why: &str) {
    if bad.len() < MAX_BAD {
        bad.insert(model, why.to_owned());
    }
}

// ---- each tick

/// Which props to start: the nearest `room` of those waiting.
fn nearest(mut waiting: Vec<(f32, String, u32)>, room: usize) -> Vec<(String, u32)> {
    waiting.sort_by(|a, b| a.0.total_cmp(&b.0));
    waiting.into_iter().take(room).map(|(_, o, id)| (o, id)).collect()
}

/// Once a tick: streams props in and out around the camera, moves creations
/// on, and runs probes.
pub fn tick(m: &Mod) {
    let idle = with(|p| p.owners.values().all(|o| o.props.is_empty()) && p.orphans.is_empty() && p.probes.is_empty());
    if idle {
        return;
    }
    let Some(cam) = camera(m) else { return };
    // Nothing is made while the screen is faded out (see `crate::tick`).
    let may_create = world::screen_faded_in(m);
    let now = Instant::now();
    with(|p| {
        let Props { owners, orphans, bad, kinds, objects_refused, object_path, dead, probes } = p;
        let mut doomed: Vec<(Guid, Kind)> = Vec::new();
        let mut waiting = Vec::new();
        let mut in_flight = 0;
        let mut checks = 0;
        for (name, o) in owners.iter_mut() {
            let (near, far) = (o.radius, o.radius * HYSTERESIS);
            for (id, prop) in o.props.iter_mut() {
                let d = prop.spec.at().distance(cam);
                match prop.phase {
                    Phase::Ready(g) if d > far => {
                        doomed.push((g, prop.kind.unwrap_or(Kind::Object)));
                        prop.phase = Phase::Streamed;
                    }
                    Phase::Ready(g) => {
                        if checks < CHECKS_PER_TICK && prop.checked.elapsed() >= CHECK_EVERY {
                            checks += 1;
                            prop.checked = now;
                            if world::existence(m, g) == Some(false) {
                                guids(|map| map.remove(&g));
                                prop.phase = Phase::Waiting;
                            }
                        }
                    }
                    Phase::Streamed if d <= near => prop.phase = Phase::Waiting,
                    Phase::Waiting if d > near => prop.phase = Phase::Streamed,
                    _ => {}
                }
                if prop.phase == Phase::Waiting {
                    waiting.push((d, name.clone(), *id));
                }
                if prop.phase.in_flight() {
                    in_flight += 1;
                }
            }
        }
        for (g, kind) in doomed {
            delete(m, g, kind, dead);
        }
        // Creations under way move on.
        for (name, o) in owners.iter_mut() {
            for (id, prop) in o.props.iter_mut().filter(|(_, p)| p.phase.in_flight()) {
                advance(m, name, *id, prop, bad, objects_refused, object_path, dead, orphans, in_flight);
            }
        }
        // New ones, nearest first.
        let room = IN_FLIGHT.saturating_sub(in_flight).min(STARTS_PER_TICK);
        if may_create && room > 0 {
            for (name, id) in nearest(waiting, room) {
                if let Some(prop) = owners.get_mut(&name).and_then(|o| o.props.get_mut(&id)) {
                    start(m, prop, bad, kinds, objects_refused.as_deref(), *object_path);
                    if prop.phase.in_flight() {
                        // A model already in comes this tick.
                        advance(m, &name, id, prop, bad, objects_refused, object_path, dead, orphans, in_flight);
                    }
                }
            }
        }
        // What was made for props since gone.
        orphans.retain(|o| match found(m, o.kind, o.model, o.at, o.before, dead) {
            Some(g) => {
                delete(m, g, o.kind, dead);
                false
            }
            None => o.since.elapsed() < FIND_WAIT,
        });
        for (model, probe) in probes.iter_mut() {
            probe_step(m, *model, probe, dead);
        }
    });
}

/// A waiting prop's model is asked for (or it fails at once).
fn start(m: &Mod, prop: &mut Prop, bad: &mut HashMap<u64, String>, kinds: &mut HashMap<u64, Kind>, refused: Option<&str>, path: usize) {
    let model = prop.spec.model;
    if let Some(why) = bad.get(&model) {
        prop.phase = Phase::Failed(why.clone());
        return;
    }
    let kind = *prop.kind.get_or_insert_with(|| *kinds.entry(model).or_insert_with(|| detect(m, model)));
    if kind == Kind::Object && let Some(why) = refused {
        prop.phase = Phase::Failed(why.to_owned());
        return;
    }
    if world::model_validity(m, model) == Some(false) {
        let why = "the model is not valid in this game";
        remember_bad(bad, model, why);
        prop.phase = Phase::Failed(why.into());
        return;
    }
    world::load_model(m, model);
    prop.phase = Phase::Loading { since: Instant::now(), path, tries: 0 };
}

/// One step of a creation under way.
#[allow(clippy::too_many_arguments)]
fn advance(
    m: &Mod,
    owner: &str,
    id: u32,
    prop: &mut Prop,
    bad: &mut HashMap<u64, String>,
    refused: &mut Option<String>,
    object_path: &mut usize,
    dead: &[(Guid, Instant)],
    orphans: &mut Vec<Orphan>,
    in_flight: usize,
) {
    let model = prop.spec.model;
    let kind = prop.kind.unwrap_or(Kind::Object);
    match prop.phase.clone() {
        Phase::Loading { since, path, tries } => {
            if !world::load_model(m, model) {
                if since.elapsed() >= MODEL_WAIT {
                    let why = format!("the model did not load in {} s", MODEL_WAIT.as_secs());
                    remember_bad(bad, model, &why);
                    prop.phase = Phase::Failed(why);
                }
                return;
            }
            let at = prop.spec.at();
            let before = closest(m, kind, at, model);
            match kind {
                Kind::Vehicle => {
                    if world::request_vehicle(m, model, at, prop.spec.rot[2], "props", in_flight) {
                        prop.phase = Phase::Asked { since: Instant::now(), at, before, path, tries };
                    } else {
                        prop.phase = Phase::Failed("CREATE_VEHICLE was not called (refused by the host)".into());
                    }
                }
                Kind::Object => {
                    let (native, name) = PATHS[path % PATHS.len()];
                    match m.call(native, &object_args(model, at, path)) {
                        None => {
                            let why = format!("{name} was refused by the host (larp blocks a native that faulted)");
                            m.log(&format!("props: {why}"));
                            *refused = Some(why.clone());
                            prop.phase = Phase::Failed(why);
                        }
                        Some(r) => match direct(m, &r, model) {
                            Some(g) => ready(m, owner, id, prop, g, kind),
                            None => prop.phase = Phase::Asked { since: Instant::now(), at, before, path, tries },
                        },
                    }
                }
            }
        }
        Phase::Asked { since, at, before, path, tries } => {
            if let Some(g) = found(m, kind, model, at, before, dead) {
                if kind == Kind::Object {
                    *object_path = path;
                }
                ready(m, owner, id, prop, g, kind);
                return;
            }
            if since.elapsed() < FIND_WAIT {
                return;
            }
            // It may still come: deleted if it does.
            orphans.push(Orphan { kind, model, at, before, since: Instant::now() });
            if kind == Kind::Object && tries + 1 < PATHS.len() {
                prop.phase = Phase::Loading { since: Instant::now(), path: (path + 1) % PATHS.len(), tries: tries + 1 };
                return;
            }
            let why = format!("nothing appeared within {} s of asking", FIND_WAIT.as_secs());
            if kind == Kind::Object {
                m.log(&format!("props: model {model:016x}: {why}; not tried again this session"));
                remember_bad(bad, model, &why);
            }
            prop.phase = Phase::Failed(why);
        }
        _ => {}
    }
}

fn ready(m: &Mod, owner: &str, id: u32, prop: &mut Prop, g: Guid, kind: Kind) {
    guids(|map| map.insert(g, (owner.to_owned(), id)));
    settle(m, g, &prop.spec, kind);
    prop.phase = Phase::Ready(g);
    prop.checked = Instant::now();
}

/// A stopped resource's props go.
pub fn release(m: &Mod, owner: &str) {
    uncarry(m, Some(owner));
    unview(m, Some(owner));
    with(|p| {
        let Some(o) = p.owners.remove(owner) else { return };
        for prop in o.props.into_values() {
            drop_prop(m, prop, &mut p.orphans, &mut p.dead);
        }
    });
}

/// A prop going: its entity deleted, or its creation left to be cleaned up.
fn drop_prop(m: &Mod, prop: Prop, orphans: &mut Vec<Orphan>, dead: &mut Vec<(Guid, Instant)>) {
    let kind = prop.kind.unwrap_or(Kind::Object);
    match prop.phase {
        Phase::Ready(g) => delete(m, g, kind, dead),
        Phase::Asked { at, before, .. } => orphans.push(Orphan { kind, model: prop.spec.model, at, before, since: Instant::now() }),
        _ => {}
    }
}

// ---- what scripts call

/// `props.create(spec)`: the new prop's id.
pub fn create(owner: &str, spec: Spec) -> Result<u32, String> {
    with(|p| {
        let o = p.owners.entry(owner.to_owned()).or_default();
        if o.props.len() >= MAX_PER_RESOURCE {
            return Err(format!("at most {MAX_PER_RESOURCE} props a resource"));
        }
        let id = o.next;
        o.next = o.next.checked_add(1).ok_or("out of ids")?;
        o.props.insert(id, Prop { spec, kind: spec.kind, phase: Phase::Waiting, checked: Instant::now() });
        Ok(id)
    })
}

/// `props.update(id, partial)`: applied now if made, else kept for when it is.
pub fn update(m: &Mod, owner: &str, id: u32, f: &Fields) -> Result<bool, String> {
    with(|p| {
        let Some(prop) = p.owners.get_mut(owner).and_then(|o| o.props.get_mut(&id)) else { return Ok(false) };
        let (spec, change) = prop.spec.changed(f)?;
        prop.spec = spec;
        if let Phase::Ready(g) = prop.phase {
            apply(m, g, &spec, change);
        }
        Ok(true)
    })
}

/// `props.remove(id)`.
pub fn remove(m: &Mod, owner: &str, id: u32) -> bool {
    with(|p| {
        let Some(prop) = p.owners.get_mut(owner).and_then(|o| o.props.remove(&id)) else { return false };
        drop_prop(m, prop, &mut p.orphans, &mut p.dead);
        true
    })
}

/// `props.clear()`: all of `owner`'s; its radius stays.
pub fn clear(m: &Mod, owner: &str) {
    crate::map_objects::clear_script_hides(owner);
    with(|p| {
        let Some(o) = p.owners.get_mut(owner) else { return };
        for prop in std::mem::take(&mut o.props).into_values() {
            drop_prop(m, prop, &mut p.orphans, &mut p.dead);
        }
    });
}

/// `props.state(id)`: the state and, for a failed one, why.
pub fn state(owner: &str, id: u32) -> Option<(&'static str, Option<String>)> {
    with(|p| {
        let prop = p.owners.get(owner)?.props.get(&id)?;
        let why = match &prop.phase {
            Phase::Failed(why) => Some(why.clone()),
            _ => None,
        };
        Some((prop.phase.state(), why))
    })
}

/// `props.stats()`: total, ready, pending, streamed, failed.
pub fn stats(owner: &str) -> [usize; 5] {
    with(|p| {
        let mut s = [0; 5];
        for prop in p.owners.get(owner).map(|o| o.props.values()).into_iter().flatten() {
            s[0] += 1;
            s[match prop.phase.state() {
                "ready" => 1,
                "pending" => 2,
                "streamed" => 3,
                _ => 4,
            }] += 1;
        }
        s
    })
}

/// `props.stream(metres)`: `owner`'s spawn radius, clamped.
pub fn stream(owner: &str, metres: f64) -> Result<(), String> {
    if !metres.is_finite() {
        return Err("not a number".into());
    }
    let r = (metres as f32).clamp(MIN_RADIUS, MAX_RADIUS);
    with(|p| p.owners.entry(owner.to_owned()).or_default().radius = r);
    Ok(())
}

/// What `props.aim` found.
#[derive(Clone, Debug, PartialEq)]
pub struct Aim {
    entity: Guid,
    pub at: [f32; 3],
    pub normal: [f32; 3],
    pub model: Option<u64>,
    pub id: Option<u32>,
    /// Whether what was hit is an object (not a character or a vehicle), if the game said.
    pub object: Option<bool>,
}

/// The camera's forward direction for rotation `rot` (radians, x pitch, z
/// heading; forward is (-sin z, cos z) flat).
fn forward(rot: Vector3) -> [f32; 3] {
    let (sp, cp) = rot.x.sin_cos();
    [-rot.z.sin() * cp, rot.z.cos() * cp, sp]
}

/// A point the probe gave read as three floats from `buf` at `step`: taken
/// if it lies on the probe's line (within a metre), between its ends.
fn on_line(buf: &[f32; 8], step: usize, from: [f32; 3], dir: [f32; 3], max: f32) -> Option<[f32; 3]> {
    let p = [buf[0], buf[step], buf[2 * step]];
    if !p.iter().all(|v| v.is_finite()) {
        return None;
    }
    let d = [p[0] - from[0], p[1] - from[1], p[2] - from[2]];
    let t = d[0] * dir[0] + d[1] * dir[1] + d[2] * dir[2];
    let off = [d[0] - dir[0] * t, d[1] - dir[1] * t, d[2] - dir[2] * t];
    let off = (off[0] * off[0] + off[1] * off[1] + off[2] * off[2]).sqrt();
    (t >= -0.5 && t <= max + 0.5 && off < 1.0).then_some(p)
}

/// `props.aim(max)`: what the camera looks at, within `max` m. EXPERIMENTAL:
/// `START_EXPENSIVE_SYNCHRONOUS_SHAPE_TEST_LOS_PROBE(from, to, flags,
/// ignore, options)` (the database's "Entity p1" is taken as the second
/// vector: both are two slots) and `GET_SHAPE_TEST_RESULT(handle, &hit,
/// &end, &normal, &entity, p5)`, laid out as GTA V's and not live-tested. A
/// result that doesn't make sense (a point off the line) is nil.
pub fn aim(m: &Mod, owner: &str, max: f32) -> Option<Aim> {
    let max = if max.is_finite() { max.clamp(1.0, 1000.0) } else { 100.0 };
    let cam = m.call(n::GET_FINAL_RENDERED_CAM_COORD, &Args::new())?.vector();
    let rot = m.call(n::GET_FINAL_RENDERED_CAM_ROT, &Args::new().int(2))?.vector();
    if ![cam.x, cam.y, cam.z, rot.x, rot.z].iter().all(|v| v.is_finite()) {
        return None;
    }
    let dir = forward(rot);
    let (at, normal, g) = line(m, [cam.x, cam.y, cam.z], dir, max)?;
    let (model, id, object) = if g.is_some() && g.high != 0 && world::exists(m, g) {
        let id = prop_of(g).filter(|(o, _)| o == owner).map(|(_, id)| id);
        // 3 is an object (`held.rs`): not a person, an animal or a car.
        let object = m.call(n::GET_ENTITY_TYPE, &Args::new().guid(g)).map(|r| r.int() == 3);
        (world::model_of(m, g).filter(|v| *v != 0), id, object)
    } else {
        (None, None, None)
    };
    Some(Aim { entity: g, at, normal, model, id, object })
}

const HIDE_RADIUS: f32 = 0.15;

// A model hide affects every instance of that model inside its sphere.
// Count all of them, even if only one has the usual map-part kind.
fn pick_part(parts: &[crate::map_parts::Part], model: Option<u64>, object: bool) -> Result<Option<crate::map_parts::Part>, &'static str> {
    let mut matches = parts.iter().filter(|p| match model {
        Some(key) => p.model == key,
        None => p.kind == 12,
    });
    let Some(part) = matches.next() else { return Ok(None) };
    if matches.next().is_some() || (model.is_none() && parts.iter().filter(|p| p.model == part.model).count() > 1) {
        return Err("ambiguous");
    }
    Ok((part.kind == 12 || (object && model.is_some())).then_some(*part))
}

struct WorldPart {
    model: u64,
    entity: bool,
    hit: [f32; 3],
    hide: [f32; 3],
    pos: [f32; 3],
    rot: Option<Vector3>,
}

fn world_part(m: &Mod, owner: &str, max: f32) -> Result<WorldPart, &'static str> {
    let hit = aim(m, owner, max).ok_or("miss")?;
    if hit.object == Some(false) || (hit.entity.is_some() && prop_of(hit.entity).is_some()) {
        return Err("protected");
    }
    let object = hit.object == Some(true) && hit.model.is_some();
    if object && m.call(n::IS_ENTITY_A_MISSION_ENTITY, &Args::new().guid(hit.entity)).is_none_or(|r| r.bool()) {
        return Err("protected");
    }
    let origin = object.then(|| game::coords(m, hit.entity)).flatten().map(|v| [v.x, v.y, v.z])
        .filter(|p| crate::map_parts::dist(*p, hit.at) <= 300.0);
    // The collision surface and the map geometry can disagree. Retry at
    // the sampled object's pivot, keeping the actual ray hit for picking.
    let (model, hide, pos, entity) = match resolve_part(hit.at, hit.model, origin, object, crate::map_parts::near) {
        Ok((part, hide)) => (part.model, hide, origin.or(part.pos).unwrap_or(hit.at), false),
        Err("no_part") if object => {
            let (Some(model), Some(pos)) = (hit.model, origin) else { return Err("no_part") };
            if !crate::map_objects::remember_scenery(m, hit.entity, model, pos) {
                return Err("protected");
            }
            (model, pos, pos, true)
        }
        Err(reason) => return Err(reason),
    };
    let rot = hit.model.and_then(|_| world::rotation(m, hit.entity));
    Ok(WorldPart { model, entity, hit: hit.at, hide, pos, rot })
}

fn resolve_part(
    at: [f32; 3], model: Option<u64>, origin: Option<[f32; 3]>, object: bool,
    mut near: impl FnMut([f32; 3], f32) -> Option<Vec<crate::map_parts::Part>>,
) -> Result<(crate::map_parts::Part, [f32; 3]), &'static str> {
    for center in std::iter::once(at).chain(origin.filter(|p| object && model.is_some() && *p != at)) {
        let parts = near(center, HIDE_RADIUS).ok_or("unsupported")?;
        if let Some(part) = pick_part(&parts, model, object)? {
            return Ok((part, center));
        }
    }
    Err("no_part")
}

/// Longest `props.ray` (m).
pub const RAY_MAX: f32 = 1000.0;

/// `props.ray(x1, y1, z1, x2, y2, z2)`: the first thing on the line from
/// one place to the other, our own player left out: where, and the
/// surface's normal. EXPERIMENTAL as [`aim`] is: the same probe.
pub fn ray(m: &Mod, from: [f32; 3], to: [f32; 3]) -> Option<([f32; 3], [f32; 3])> {
    let d = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    if !len.is_finite() || !(0.01..=RAY_MAX).contains(&len) || !from.iter().all(|v| v.is_finite()) {
        return None;
    }
    let (at, normal, _) = line(m, from, [d[0] / len, d[1] / len, d[2] / len], len)?;
    Some((at, normal))
}

/// The probe both use: from `from` along `dir` (a unit vector) for `max` m.
/// Where it hit, the normal there (zeros if the game gave none) and what
/// it hit.
fn line(m: &Mod, from: [f32; 3], dir: [f32; 3], max: f32) -> Option<([f32; 3], [f32; 3], Guid)> {
    let cam = Vector3::new(from[0], from[1], from[2]);
    let to = Vector3::new(cam.x + dir[0] * max, cam.y + dir[1] * max, cam.z + dir[2] * max);
    // (with `props.view` up, the prop it is on: the camera is behind it and
    // the player in it has no collision)
    let ignore = view_ignore().or_else(|| game::player_ped(m)).unwrap_or(Guid::NONE);
    // Everything but the ground's foliage; GTA V's 7 for the options.
    let handle = m.call(n::START_EXPENSIVE_SYNCHRONOUS_SHAPE_TEST_LOS_PROBE, &Args::new().vector(cam).vector(to).int(511).guid(ignore).int(7))?.int();
    let (mut hit, mut end, mut normal, mut entity, mut spare) = ([0u64; 2], [f32::NAN; 8], [f32::NAN; 8], [0u64; 4], [0u64; 4]);
    m.call(
        n::GET_SHAPE_TEST_RESULT,
        &Args::new().int(handle).ptr(hit.as_mut_ptr()).ptr(end.as_mut_ptr()).ptr(normal.as_mut_ptr()).ptr(entity.as_mut_ptr()).ptr(spare.as_mut_ptr()),
    )?;
    if hit[0] as u8 == 0 {
        return None;
    }
    // Packed floats, or the script vector's padded ones.
    let (at, step) = on_line(&end, 1, from, dir, max).map(|p| (p, 1)).or_else(|| on_line(&end, 2, from, dir, max).map(|p| (p, 2)))?;
    let n3 = [normal[0], normal[step], normal[2 * step]];
    let len = (n3[0] * n3[0] + n3[1] * n3[1] + n3[2] * n3[2]).sqrt();
    let normal = if len.is_finite() && len > 0.1 { [n3[0] / len, n3[1] / len, n3[2] / len] } else { [0.0, 0.0, 0.0] };
    Some((at, normal, Guid { low: entity[0], high: entity[1] }))
}

/// Our player, hung on a resource's prop.
struct Carry {
    owner: String,
    prop: Guid,
    ped: Guid,
}

static CARRY: Mutex<Option<Carry>> = Mutex::new(None);

/// How far from the prop the player may be hung, each way (m).
pub const CARRY_REACH: f32 = 10.0;

/// `props.carry(id, x, y, z)`: hangs our own player on `owner`'s prop, `at`
/// from its middle, so the player goes where the prop is put with no
/// SET_ENTITY_COORDS of the player's own. (Putting a character somewhere
/// every tick is what noclip does, and the title's own jobs can be at that
/// character's contacts at that moment: see `native_guards.rs`. A prop
/// moved every tick has not shown that.) The player gets no collision
/// meanwhile. False while the prop isn't made yet. EXPERIMENTAL:
/// ATTACH_ENTITY_TO_ENTITY's slots are as `held.rs` uses them, a thing on a
/// character; a character on a thing is not checked in the game.
pub fn carry(m: &Mod, owner: &str, id: u32, at: [f32; 3]) -> Result<bool, String> {
    if !at.iter().all(|v| v.is_finite() && v.abs() <= CARRY_REACH) {
        return Err(format!("the place is within {CARRY_REACH} m of the prop"));
    }
    let made = with(|p| match p.owners.get(owner).and_then(|o| o.props.get(&id)).map(|prop| &prop.phase) {
        Some(Phase::Ready(g)) => Some(*g),
        _ => None,
    });
    let Some(prop) = made else { return Ok(false) };
    let ped = game::player_ped(m).ok_or("no player yet")?;
    if world::vehicle_of(m, ped).is_some() {
        return Err("get out of the vehicle first".into());
    }
    uncarry(m, None);
    set_collision(m, ped, false);
    let args = Args::new().guid(ped).guid(prop).int(0)
        .vector(Vector3::new(at[0], at[1], at[2])).vector(Vector3::default())
        .bool(false).bool(false).bool(false).bool(false).int(2);
    if m.call(n::ATTACH_ENTITY_TO_ENTITY, &args).is_none() {
        set_collision(m, ped, true);
        return Ok(false);
    }
    *CARRY.lock().unwrap_or_else(PoisonError::into_inner) = Some(Carry { owner: owner.to_owned(), prop, ped });
    m.log(&format!("props: the player is carried by {owner}'s prop {id}"));
    Ok(true)
}

/// `props.carry()`: lets the player down where they are, solid again.
/// `owner`: only if it is that resource's doing; `None`: whoever's.
pub fn uncarry(m: &Mod, owner: Option<&str>) -> bool {
    let was = {
        let mut c = CARRY.lock().unwrap_or_else(PoisonError::into_inner);
        if c.as_ref().is_some_and(|c| owner.is_none_or(|o| o == c.owner)) { c.take() } else { None }
    };
    let Some(was) = was else { return false };
    // (the player they are now may be another: a respawn. Both are let go.)
    let now = game::player_ped(m);
    for ped in [Some(was.ped), now.filter(|p| *p != was.ped)].into_iter().flatten() {
        if world::exists(m, ped) {
            m.call(n::DETACH_ENTITY, &Args::new().guid(ped).bool(false).bool(false));
            set_collision(m, ped, true);
        }
    }
    m.log("props: the player is let down");
    true
}

// ---- the view

/// `props.view`'s camera: the game's own direction, from our distance.
struct ViewCam {
    owner: String,
    cam: i32,
    at: [f32; 3],
    dist: f32,
    /// The prop it looks at: not in its own way.
    ignore: Option<Guid>,
    until: Instant,
}

static VIEW: Mutex<Option<ViewCam>> = Mutex::new(None);

/// How near and how far `props.view` may be (m).
pub const VIEW_MIN: f32 = 0.5;
pub const VIEW_MAX: f32 = 30.0;
/// Not asked for this long, the view is the game's again: a script that
/// stopped never keeps the camera.
const VIEW_HOLD: Duration = Duration::from_millis(400);
/// This far in front of what is behind the camera (m).
const VIEW_SKIN: f32 = 0.25;
const VIEW_FOV: f32 = 50.0;

fn view_ignore() -> Option<Guid> {
    VIEW.lock().unwrap_or_else(PoisonError::into_inner).as_ref().and_then(|v| v.ignore)
}

/// Where the camera goes: `dist` behind `at` along `forward`, or as far as
/// `clear` m of free room lets it (never past `at`).
pub(crate) fn view_place(at: [f32; 3], forward: [f32; 3], dist: f32, clear: Option<f32>) -> [f32; 3] {
    let d = match clear {
        Some(c) if c.is_finite() => (c - VIEW_SKIN).clamp(0.05, dist),
        _ => dist,
    };
    [at[0] - forward[0] * d, at[1] - forward[1] * d, at[2] - forward[2] * d]
}

/// `props.view(x, y, z, distance, id?)`: the picture is taken from
/// `distance` m behind this place, looking the way the game's own camera
/// looks (so the mouse and the stick turn it as ever), nearer when
/// something is in the way; `id`, this resource's prop there, is never in
/// the way. Asked for every tick: it ends by itself when the asking stops.
/// A script camera of the sky camera's kind ([`crate::sky_cam`]), which
/// wins, as the killer camera does. False: no camera this time.
/// EXPERIMENTAL: that the game's camera keeps turning with the mouse while
/// a script camera shows is not checked in the game.
pub fn view(m: &Mod, owner: &str, at: [f32; 3], dist: f32, id: Option<u32>) -> Result<bool, String> {
    if !at.iter().all(|v| v.is_finite() && v.abs() < LIMIT as f32) || !dist.is_finite() {
        return Err("not a place".into());
    }
    let dist = dist.clamp(VIEW_MIN, VIEW_MAX);
    if crate::sky_cam::busy() || crate::killer_cam::busy() {
        unview(m, None);
        return Ok(false);
    }
    let ignore = id.and_then(|id| {
        with(|p| match p.owners.get(owner).and_then(|o| o.props.get(&id)).map(|prop| &prop.phase) {
            Some(Phase::Ready(g)) => Some(*g),
            _ => None,
        })
    });
    let until = Instant::now() + VIEW_HOLD;
    {
        let mut v = VIEW.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(v) = v.as_mut().filter(|v| v.owner == owner) {
            (v.at, v.dist, v.ignore, v.until) = (at, dist, ignore, until);
            return Ok(true);
        }
    }
    unview(m, None);
    let cam = crate::sky_cam::with_ready(|| camera::create_camera(m, crate::script_markers::joaat("DEFAULT_SCRIPTED_CAMERA") as i32, true))
        .flatten()
        .unwrap_or(-1);
    if cam == -1 || cam == 0 {
        return Ok(false);
    }
    let fov = camera::get_gameplay_cam_fov(m).filter(|f| (30.0..=90.0).contains(f)).unwrap_or(VIEW_FOV);
    crate::sky_cam::with_ready(|| {
        let _ = camera::set_cam_fov(m, cam, fov);
        let _ = camera::set_cam_active(m, cam, true);
    });
    *VIEW.lock().unwrap_or_else(PoisonError::into_inner) = Some(ViewCam { owner: owner.to_owned(), cam, at, dist, ignore, until });
    view_tick(m);
    crate::sky_cam::with_ready(|| camera::render_script_cams(m, true, false, 0, true, false, 0));
    m.log(&format!("props: the view is {owner}'s"));
    Ok(true)
}

/// `props.view()`: the game's own camera again. `owner`: only if it is that
/// resource's doing; `None`: whoever's.
pub fn unview(m: &Mod, owner: Option<&str>) -> bool {
    let was = {
        let mut v = VIEW.lock().unwrap_or_else(PoisonError::into_inner);
        if v.as_ref().is_some_and(|v| owner.is_none_or(|o| o == v.owner)) { v.take() } else { None }
    };
    let Some(was) = was else { return false };
    // (another camera of sixm's showing keeps the picture: ours just goes)
    let theirs = crate::sky_cam::busy() || crate::killer_cam::busy();
    crate::sky_cam::with_ready(|| {
        if !theirs {
            let _ = camera::render_script_cams(m, false, false, 0, true, false, 0);
        }
        let _ = camera::destroy_cam(m, was.cam, false);
    });
    m.log("props: the view is the game's again");
    true
}

/// Every frame: the view's camera where the game's own looks from now.
pub fn view_tick(m: &Mod) {
    let (cam, at, dist, until) = match VIEW.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
        Some(v) => (v.cam, v.at, v.dist, v.until),
        None => return,
    };
    if Instant::now() > until || crate::sky_cam::busy() || crate::killer_cam::busy() {
        unview(m, None);
        return;
    }
    let Some(rot) = camera::get_gameplay_cam_rot(m, 2).filter(|r| r.x.is_finite() && r.z.is_finite()) else { return };
    let dir = forward(rot);
    let back = [-dir[0], -dir[1], -dir[2]];
    let clear = line(m, at, back, dist + VIEW_SKIN).map(|(hit, _, _)| {
        let d = [hit[0] - at[0], hit[1] - at[1], hit[2] - at[2]];
        (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
    });
    let pos = view_place(at, dir, dist, clear);
    crate::sky_cam::apply(m, cam, crate::sky_cam::Shot { pos, pitch: rot.x, heading: rot.z });
}

/// How many props one `props.shot` call looks at.
pub const MAX_SHOT: usize = 64;

/// `props.shot(ids)`: which of these props of `owner` our own player has
/// damaged (shot, struck) since each was last asked about. The game keeps
/// the mark until it is cleared, so a prop is reported once a hit, however
/// late it is asked. Only a made, solid prop can be hit. EXPERIMENTAL:
/// `HAS_ENTITY_BEEN_DAMAGED_BY_ENTITY` is seen on peds and cars; whether a
/// frozen object keeps the mark is not checked.
pub fn shot(m: &Mod, owner: &str, ids: &[u32]) -> Vec<u32> {
    let Some(me) = game::player_ped(m) else { return Vec::new() };
    let made: Vec<(u32, Guid)> = with(|p| {
        let Some(o) = p.owners.get(owner) else { return Vec::new() };
        ids.iter()
            .take(MAX_SHOT)
            .filter_map(|id| match o.props.get(id) {
                Some(Prop { phase: Phase::Ready(g), spec, .. }) if spec.collision => Some((*id, *g)),
                _ => None,
            })
            .collect()
    });
    made.into_iter()
        .filter(|(_, g)| {
            let hit = world::damaged_by(m, *g, me);
            if hit {
                world::clear_damage(m, *g);
            }
            hit
        })
        .map(|(id, _)| id)
        .collect()
}

/// `props.dimensions(hex)`: the model's box from its middle. EXPERIMENTAL
/// (`GET_MODEL_DIMENSIONS(model, &min, &max)`, as `ride` reads it).
pub fn dimensions(m: &Mod, model: u64) -> Option<[f32; 6]> {
    let (mut lo, mut hi) = ([f32::NAN; 8], [f32::NAN; 8]);
    m.call(n::GET_MODEL_DIMENSIONS, &Args::new().u64(model).ptr(lo.as_mut_ptr()).ptr(hi.as_mut_ptr()))?;
    let b = [lo[0], lo[1], lo[2], hi[0], hi[1], hi[2]];
    (b.iter().all(|v| v.is_finite() && v.abs() < 1000.0) && (0..3).all(|i| b[i] <= b[i + 3])).then_some(b)
}

/// `props.ground(x, y, z)`: the ground's height under a place. EXPERIMENTAL:
/// this build has no `GET_GROUND_Z_FOR_3D_COORD`, so
/// `GET_GROUND_Z_AND_NORMAL_FOR_3D_COORD(pos, &z, &normal)` (not live-tested).
pub fn ground(m: &Mod, at: Vector3) -> Option<f32> {
    let (mut z, mut normal) = ([f32::NAN; 4], [0f32; 8]);
    let found = m.call(n::GET_GROUND_Z_AND_NORMAL_FOR_3D_COORD, &Args::new().vector(at).ptr(z.as_mut_ptr()).ptr(normal.as_mut_ptr()))?.bool();
    (found && z[0].is_finite() && z[0].abs() < 100_000.0).then_some(z[0])
}

/// `props.water(x, y, z)`: the water's surface height at a place, or None
/// where there is none (land). EXPERIMENTAL (not live-tested):
/// `GET_WATER_HEIGHT_NO_WAVES(pos, &height)`, else `GET_WATER_HEIGHT`, the
/// same shape as the ground probe. Sea, lakes, rivers and pools alike.
pub fn water(m: &Mod, at: Vector3) -> Option<f32> {
    for native in [n::GET_WATER_HEIGHT_NO_WAVES, n::GET_WATER_HEIGHT] {
        let mut h = [f32::NAN; 4];
        let Some(r) = m.call(native, &Args::new().vector(at).ptr(h.as_mut_ptr())) else { continue };
        return (r.bool() && h[0].is_finite() && h[0].abs() < 100_000.0).then_some(h[0]);
    }
    None
}

// ---- the probe

/// `props.probe(hex)` and `mod sixm prop <hex>`: tries making `hex` in front
/// of the camera, as a prop would be, and says what each step gave. A probe
/// takes some seconds: call again for the rest of the report.
pub fn probe(m: &Mod, hex: &str) -> Result<String, String> {
    let model = parse_model(hex)?;
    let running = with(|p| {
        let probe = p.probes.get_mut(&model)?;
        if probe.told {
            return None;
        }
        if matches!(probe.step, Step::Done | Step::Shown { .. }) {
            probe.told = true;
        }
        Some(report(probe))
    });
    if let Some(r) = running {
        return Ok(r);
    }
    let cam = camera(m).ok_or("no camera")?;
    let rot = m.call(n::GET_FINAL_RENDERED_CAM_ROT, &Args::new().int(2)).map(|r| r.vector()).unwrap_or_default();
    let f = forward(Vector3::new(0.0, 0.0, if rot.z.is_finite() { rot.z } else { 0.0 }));
    let at = Vector3::new(cam.x + f[0] * 8.0, cam.y + f[1] * 8.0, cam.z - 1.0);
    let mut lines = vec![format!("probe of model {model:016x} at {at}")];
    let yes = |v: Option<bool>| v.map_or("did not run".to_owned(), |b| b.to_string());
    lines.push(format!("IS_MODEL_VALID: {}", yes(world::model_validity(m, model))));
    lines.push(format!("IS_MODEL_IN_CDIMAGE: {}", yes(m.call(n::IS_MODEL_IN_CDIMAGE, &Args::new().u64(model)).map(|r| r.bool()))));
    lines.push(format!("HAS_MODEL_LOADED: {}", yes(m.call(n::HAS_MODEL_LOADED, &Args::new().u64(model)).map(|r| r.bool()))));
    let kind = detect(m, model);
    lines.push(format!("kind: {} (IS_THIS_MODEL_A_CAR/HELI/PLANE/BOAT/JETSKI)", kind.name()));
    match dimensions(m, model) {
        Some(b) => lines.push(format!("GET_MODEL_DIMENSIONS: min {:.2} {:.2} {:.2} max {:.2} {:.2} {:.2}", b[0], b[1], b[2], b[3], b[4], b[5])),
        None => lines.push("GET_MODEL_DIMENSIONS: no answer that makes sense".into()),
    }
    with(|p| {
        if let Some(why) = p.bad.get(&model) {
            lines.push(format!("props won't make this model this session: {why}"));
        }
        if let Some(why) = &p.objects_refused {
            lines.push(format!("props won't make objects this session: {why}"));
        }
        // An entity a probe before still shows goes first.
        if let Some(Probe { step: Step::Shown { entity, kind, .. }, .. }) = p.probes.remove(&model) {
            delete(m, entity, kind, &mut p.dead);
        }
    });
    world::load_model(m, model);
    lines.push("loading the model...".into());
    let probe = Probe { kind, at, lines, step: Step::Loading { since: Instant::now() }, told: false };
    let r = report(&probe);
    with(|p| p.probes.insert(model, probe));
    Ok(r)
}

fn report(p: &Probe) -> String {
    let status = match p.step {
        Step::Done | Step::Shown { .. } => "(finished)",
        _ => "(still going: run it again in a few seconds)",
    };
    format!("{}\n{status}", p.lines.join("\n"))
}

fn probe_step(m: &Mod, model: u64, p: &mut Probe, dead: &mut Vec<(Guid, Instant)>) {
    let ms = |since: Instant| since.elapsed().as_millis();
    match p.step {
        Step::Loading { since } => {
            if world::load_model(m, model) {
                p.lines.push(format!("the model loaded after {} ms", ms(since)));
                ask_probe(m, model, p, 0);
            } else if since.elapsed() >= MODEL_WAIT {
                p.lines.push(format!("the model did not load in {} s: nothing made", MODEL_WAIT.as_secs()));
                p.step = Step::Done;
            }
        }
        Step::Asked { path, since, before } => {
            if let Some(g) = found(m, p.kind, model, p.at, before, dead) {
                let at = game::coords(m, g).map_or("?".into(), |c| c.to_string());
                p.lines.push(format!("FOUND entity {g} at {at} after {} ms: this path works", ms(since)));
                show(m, g, p);
            } else if since.elapsed() >= FIND_WAIT {
                p.lines.push(format!("nothing of the model within {FIND_RADIUS} m in {} s", FIND_WAIT.as_secs()));
                if p.kind == Kind::Object && path + 1 < PATHS.len() {
                    ask_probe(m, model, p, path + 1);
                } else {
                    p.lines.push("no create path made it".into());
                    p.step = Step::Done;
                }
            }
        }
        Step::Shown { entity, kind, until } if Instant::now() >= until => {
            delete(m, entity, kind, dead);
            p.step = Step::Done;
        }
        _ => {}
    }
    if p.lines.len() > 40 {
        p.lines.truncate(40);
    }
}

fn ask_probe(m: &Mod, model: u64, p: &mut Probe, path: usize) {
    let before = closest(m, p.kind, p.at, model);
    p.lines.push(format!("nearest of the model before: {}", before.map_or("none".into(), |g| g.to_string())));
    if p.kind == Kind::Vehicle {
        let called = world::request_vehicle(m, model, p.at, 0.0, "props_probe", 0);
        p.lines.push(format!("CREATE_VEHICLE (checked live): called {called}"));
        if !called {
            p.step = Step::Done;
            return;
        }
        p.step = Step::Asked { path, since: Instant::now(), before };
        return;
    }
    let (native, name) = PATHS[path];
    let args = object_args(model, p.at, path);
    let slots: Vec<String> = args.slots().iter().map(|s| format!("{s:x}")).collect();
    p.lines.push(format!("{name} ({native:016x}, unverified) with slots [{}]", slots.join(" ")));
    let Some(r) = m.call(native, &args) else {
        p.lines.push("  refused by the host: not called (larp blocks a native after it faulted)".into());
        if path + 1 < PATHS.len() {
            ask_probe(m, model, p, path + 1);
        } else {
            p.step = Step::Done;
        }
        return;
    };
    p.lines.push(format!("  returned {:016x} {:016x} {:016x} {:016x}", r.0[0], r.0[1], r.0[2], r.0[3]));
    if let Some(g) = direct(m, &r, model) {
        p.lines.push(format!("  the return is the entity itself: {g} (made at once)"));
        show(m, g, p);
        return;
    }
    p.lines.push(format!("  not an entity of the model: looking with GET_CLOSEST_OBJECT_OF_TYPE (unverified) for {} s", FIND_WAIT.as_secs()));
    p.step = Step::Asked { path, since: Instant::now(), before };
}

/// A probe's entity is set up as a prop would be, and left a while to see.
fn show(m: &Mod, g: Guid, p: &mut Probe) {
    let spec = Spec { model: 0, kind: Some(p.kind), pos: [p.at.x, p.at.y, p.at.z], rot: [0.0; 3], alpha: 255, collision: true, frozen: true, tint: None };
    settle(m, g, &spec, p.kind);
    let there = game::coords(m, g).map_or("?".into(), |c| c.to_string());
    p.lines.push(format!("set up as a prop (frozen, in place): now at {there}; deleted in {} s", PROBE_SHOWN.as_secs()));
    p.step = Step::Shown { entity: g, kind: p.kind, until: Instant::now() + PROBE_SHOWN };
}

// ---- Lua

fn fields(t: &mlua::Table) -> mlua::Result<Fields> {
    let num = |k: &str| t.get::<Option<f64>>(k);
    Ok(Fields {
        model: t.get("model")?,
        kind: t.get("kind")?,
        x: num("x")?,
        y: num("y")?,
        z: num("z")?,
        rx: num("rx")?,
        ry: num("ry")?,
        rz: num("rz")?,
        alpha: num("alpha")?,
        tint: num("tint")?,
        collision: t.get("collision")?,
        frozen: t.get("frozen")?,
    })
}

/// An id from a script: a whole number above zero.
fn prop_id(v: f64) -> Option<u32> {
    (v.is_finite() && v.fract() == 0.0 && v >= 1.0 && v <= f64::from(u32::MAX)).then_some(v as u32)
}

fn model_arg(hex: &str) -> mlua::Result<u64> {
    parse_model(hex).map_err(mlua::Error::runtime)
}

/// The `props` functions of resource `owner`'s client VM.
pub fn register(vm: &sixm_script::Vm, m: &Mod, owner: &str) -> Result<(), String> {
    use mlua::{IntoLuaMulti, Value};
    let o = owner.to_owned();
    vm.function("props", "create", move |lua, spec: mlua::Table| {
        let made = Spec::from_fields(&fields(&spec)?).and_then(|s| create(&o, s));
        match made {
            Ok(id) => (id, Value::Nil).into_lua_multi(lua),
            Err(e) => (Value::Nil, e).into_lua_multi(lua),
        }
    })?;
    let (mm, o) = (m.clone(), owner.to_owned());
    vm.function("props", "update", move |_, (id, partial): (f64, mlua::Table)| {
        let Some(id) = prop_id(id) else { return Ok(false) };
        update(&mm, &o, id, &fields(&partial)?).map_err(mlua::Error::runtime)
    })?;
    let (mm, o) = (m.clone(), owner.to_owned());
    vm.function("props", "remove", move |_, id: f64| Ok(prop_id(id).is_some_and(|id| remove(&mm, &o, id))))?;
    let (mm, o) = (m.clone(), owner.to_owned());
    vm.function("props", "clear", move |_, ()| {
        clear(&mm, &o);
        Ok(())
    })?;
    let o = owner.to_owned();
    vm.function("props", "state", move |lua, id: f64| match prop_id(id).and_then(|id| state(&o, id)) {
        Some((s, why)) => (s, why).into_lua_multi(lua),
        None => Value::Nil.into_lua_multi(lua),
    })?;
    let o = owner.to_owned();
    vm.function("props", "stats", move |lua, ()| {
        let [total, ready, pending, streamed, failed] = stats(&o);
        let t = lua.create_table()?;
        t.set("total", total)?;
        t.set("ready", ready)?;
        t.set("pending", pending)?;
        t.set("streamed", streamed)?;
        t.set("failed", failed)?;
        Ok(t)
    })?;
    let o = owner.to_owned();
    vm.function("props", "stream", move |_, metres: f64| stream(&o, metres).map_err(mlua::Error::runtime))?;
    let mm = m.clone();
    vm.function("props", "model_valid", move |_, hex: String| Ok(world::model_validity(&mm, model_arg(&hex)?)))?;
    let (mm, o) = (m.clone(), owner.to_owned());
    vm.function("props", "aim", move |lua, max: Option<f64>| {
        let Some(a) = aim(&mm, &o, max.unwrap_or(100.0) as f32) else { return Ok(Value::Nil) };
        let t = lua.create_table()?;
        for (k, v) in ["x", "y", "z"].iter().zip(a.at).chain(["nx", "ny", "nz"].iter().zip(a.normal)) {
            t.set(*k, v)?;
        }
        t.set("model", a.model.map(|v| format!("{v:016x}")))?;
        t.set("id", a.id)?;
        t.set("object", a.object)?;
        Ok(Value::Table(t))
    })?;
    let (mm, o) = (m.clone(), owner.to_owned());
    vm.function("props", "world_part", move |lua, max: Option<f64>| {
        let part = match world_part(&mm, &o, max.unwrap_or(100.0) as f32) {
            Ok(p) => p,
            Err(reason) => return (Value::Nil, reason).into_lua_multi(lua),
        };
        let t = lua.create_table()?;
        t.set("model", format!("{:016x}", part.model))?;
        t.set("entity", part.entity)?;
        t.set("hit", lua.create_sequence_from(part.hit)?)?;
        t.set("hide", lua.create_sequence_from(part.hide)?)?;
        t.set("pos", lua.create_sequence_from(part.pos)?)?;
        if let Some(r) = part.rot {
            t.set("rot", lua.create_sequence_from([r.x, r.y, r.z])?)?;
        }
        t.into_lua_multi(lua)
    })?;
    let o = owner.to_owned();
    vm.function("props", "world_hide", move |_, (id, hex, pos, entity): (f64, Option<String>, Option<[f32; 3]>, Option<bool>)| {
        let Some(key) = prop_id(id) else { return Ok(false) };
        let spec = match (hex, pos) {
            (None, None) => None,
            (Some(hex), Some(pos)) if pos.iter().all(|v| v.is_finite() && v.abs() <= LIMIT as f32) => {
                Some(crate::map_objects::HideSpec { model: model_arg(&hex)?, pos, radius: HIDE_RADIUS, entity: entity.unwrap_or(false) })
            }
            _ => return Ok(false),
        };
        Ok(crate::map_objects::script_hide(&o, key, spec))
    })?;
    let (mm, o) = (m.clone(), owner.to_owned());
    vm.function("props", "carry", move |_, (id, x, y, z): (Option<f64>, Option<f64>, Option<f64>, Option<f64>)| {
        let Some(id) = id else { return Ok(uncarry(&mm, Some(&o))) };
        let Some(id) = prop_id(id) else { return Ok(false) };
        let at = [x.unwrap_or(0.0) as f32, y.unwrap_or(0.0) as f32, z.unwrap_or(0.0) as f32];
        carry(&mm, &o, id, at).map_err(mlua::Error::runtime)
    })?;
    let (mm, o) = (m.clone(), owner.to_owned());
    vm.function("props", "view", move |_, (x, y, z, dist, id): (Option<f64>, Option<f64>, Option<f64>, Option<f64>, Option<f64>)| {
        let (Some(x), Some(y), Some(z), Some(dist)) = (x, y, z, dist) else { return Ok(unview(&mm, Some(&o))) };
        view(&mm, &o, [x as f32, y as f32, z as f32], dist as f32, id.and_then(prop_id)).map_err(mlua::Error::runtime)
    })?;
    let (mm, o) = (m.clone(), owner.to_owned());
    vm.function("props", "shot", move |_, ids: Vec<f64>| {
        if ids.len() > MAX_SHOT {
            return Err(mlua::Error::runtime(format!("at most {MAX_SHOT} props a call")));
        }
        let ids: Vec<u32> = ids.into_iter().filter_map(prop_id).collect();
        Ok(shot(&mm, &o, &ids))
    })?;
    let mm = m.clone();
    vm.function("props", "ray", move |lua, (x1, y1, z1, x2, y2, z2): (f64, f64, f64, f64, f64, f64)| {
        if ![x1, y1, z1, x2, y2, z2].iter().all(|v| v.is_finite() && v.abs() < LIMIT) {
            return Err(mlua::Error::runtime("not a place"));
        }
        let Some((at, normal)) = ray(&mm, [x1 as f32, y1 as f32, z1 as f32], [x2 as f32, y2 as f32, z2 as f32]) else { return Ok(Value::Nil) };
        let t = lua.create_table()?;
        for (k, v) in ["x", "y", "z"].iter().zip(at).chain(["nx", "ny", "nz"].iter().zip(normal)) {
            t.set(*k, v)?;
        }
        Ok(Value::Table(t))
    })?;
    let mm = m.clone();
    vm.function("props", "dimensions", move |lua, hex: String| match dimensions(&mm, model_arg(&hex)?) {
        Some([a, b, c, d, e, f]) => (a, b, c, d, e, f).into_lua_multi(lua),
        None => Value::Nil.into_lua_multi(lua),
    })?;
    let mm = m.clone();
    vm.function("props", "ground", move |_, (x, y, z): (f64, f64, f64)| {
        if ![x, y, z].iter().all(|v| v.is_finite() && v.abs() < LIMIT) {
            return Err(mlua::Error::runtime("not a place"));
        }
        Ok(ground(&mm, Vector3::new(x as f32, y as f32, z as f32)))
    })?;
    let mm = m.clone();
    vm.function("props", "water", move |_, (x, y, z): (f64, f64, f64)| {
        if ![x, y, z].iter().all(|v| v.is_finite() && v.abs() < LIMIT) {
            return Err(mlua::Error::runtime("not a place"));
        }
        Ok(water(&mm, Vector3::new(x as f32, y as f32, z as f32)))
    })?;
    let mm = m.clone();
    vm.function("props", "probe", move |_, hex: String| Ok(probe(&mm, &hex).unwrap_or_else(|e| format!("error: {e}"))))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampled_objects_use_the_exact_model_and_a_verified_hide_sphere() {
        use crate::map_parts::Part;
        let at = [1., 2., 3.];
        let origin = [1., 2., 1.];
        let sample = Part { model: 42, kind: 7, pos: Some(origin) };
        let other = Part { model: 43, kind: 12, pos: None };
        let found = resolve_part(at, Some(42), Some(origin), true, |p, radius| {
            assert_eq!(radius, HIDE_RADIUS);
            Some(if p == at { vec![other] } else { vec![sample, other] })
        });
        assert_eq!(found, Ok((sample, origin)));
        assert_eq!(pick_part(&[sample], Some(42), false), Ok(None));
        assert_eq!(pick_part(&[sample], None, true), Ok(None));
        assert_eq!(pick_part(&[sample, other], None, false), Ok(Some(other)));
        assert_eq!(resolve_part(at, Some(42), Some(origin), true, |_, _| None), Err("unsupported"));
        assert_eq!(resolve_part(at, Some(42), Some(origin), true, |_, _| Some(vec![other])), Err("no_part"));
        let duplicate = Part { kind: 12, ..sample };
        assert_eq!(resolve_part(at, Some(42), Some(origin), true, |p, _| {
            assert_eq!(p, at);
            Some(vec![sample, duplicate])
        }), Err("ambiguous"));
    }

    fn spec_fields() -> Fields {
        Fields { model: Some("a71a14de62abc578".into()), x: Some(1.0), y: Some(2.0), z: Some(3.0), ..Fields::default() }
    }

    #[test]
    fn models_are_up_to_sixteen_hex_digits() {
        assert_eq!(parse_model("a71a14de62abc578"), Ok(0xa71a_14de_62ab_c578));
        assert_eq!(parse_model("0x3d45e1e69ec09232"), Ok(0x3d45_e1e6_9ec0_9232));
        assert_eq!(parse_model("ff"), Ok(0xff));
        for bad in ["", "0x", "0", "a71a14de62abc5781", "zz", " ff", "-1", "12 34"] {
            assert!(parse_model(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_spec_needs_a_model_and_a_place_and_has_defaults() {
        let s = Spec::from_fields(&spec_fields()).unwrap();
        assert_eq!(s.pos, [1.0, 2.0, 3.0]);
        assert_eq!((s.rot, s.alpha, s.collision, s.frozen, s.kind), ([0.0; 3], 255, true, true, None));
        let mut f = spec_fields();
        f.kind = Some("vehicle".into());
        f.alpha = Some(300.0);
        assert_eq!(Spec::from_fields(&f).unwrap().kind, Some(Kind::Vehicle));
        assert_eq!(Spec::from_fields(&f).unwrap().alpha, 255);
        for broken in [
            Fields { model: None, ..spec_fields() },
            Fields { z: None, ..spec_fields() },
            Fields { x: Some(f64::NAN), ..spec_fields() },
            Fields { y: Some(100_000.0), ..spec_fields() },
            Fields { rz: Some(f64::INFINITY), ..spec_fields() },
            Fields { kind: Some("ped".into()), ..spec_fields() },
            Fields { alpha: Some(f64::NAN), ..spec_fields() },
        ] {
            assert!(Spec::from_fields(&broken).is_err(), "{broken:?}");
        }
    }

    #[test]
    fn an_update_changes_only_what_it_names() {
        let s = Spec::from_fields(&spec_fields()).unwrap();
        let (t, c) = s.changed(&Fields { z: Some(9.0), rz: Some(90.0), model: Some("ff".into()), ..Fields::default() }).unwrap();
        assert_eq!((t.pos, t.rot, t.model), ([1.0, 2.0, 9.0], [0.0, 0.0, 90.0], s.model));
        assert_eq!(c, Change { pos: true, rot: true, ..Change::default() });
        let (_, none) = s.changed(&Fields { x: Some(1.0), frozen: Some(true), ..Fields::default() }).unwrap();
        assert_eq!(none, Change::default());
        assert!(s.changed(&Fields { x: Some(f64::NAN), ..Fields::default() }).is_err());
    }

    #[test]
    fn props_are_per_resource_capped_and_counted() {
        let s = Spec::from_fields(&spec_fields()).unwrap();
        let a = create("test-props-a", s).unwrap();
        let b = create("test-props-a", s).unwrap();
        assert_eq!((a, b), (1, 2));
        assert_eq!(create("test-props-b", s), Ok(1), "ids are the resource's own");
        assert_eq!(stats("test-props-a"), [2, 0, 2, 0, 0]);
        assert_eq!(state("test-props-a", 2), Some(("pending", None)));
        assert_eq!(state("test-props-b", 2), None);
        for _ in 2..MAX_PER_RESOURCE {
            create("test-props-a", s).unwrap();
        }
        assert!(create("test-props-a", s).is_err());
        stream("test-props-a", 10.0).unwrap();
        stream("test-props-b", 1e9).unwrap();
        assert!(stream("test-props-b", f64::NAN).is_err());
        with(|p| {
            assert_eq!(p.owners["test-props-a"].radius, MIN_RADIUS);
            assert_eq!(p.owners["test-props-b"].radius, MAX_RADIUS);
            p.owners.remove("test-props-a");
            p.owners.remove("test-props-b");
        });
    }

    #[test]
    fn the_nearest_waiting_start_first() {
        let w = vec![(30.0, "a".to_owned(), 1), (5.0, "b".to_owned(), 7), (10.0, "a".to_owned(), 2)];
        assert_eq!(nearest(w, 2), vec![("b".to_owned(), 7), ("a".to_owned(), 2)]);
    }

    #[test]
    fn a_probe_point_must_lie_on_the_line() {
        let dir = forward(Vector3::new(0.0, 0.0, 0.0));
        assert!((dir[1] - 1.0).abs() < 1e-6, "heading 0 looks north");
        let mut packed = [0f32; 8];
        packed[..3].copy_from_slice(&[0.2, 20.0, 0.0]);
        assert_eq!(on_line(&packed, 1, [0.0; 3], dir, 50.0), Some([0.2, 20.0, 0.0]));
        assert_eq!(on_line(&packed, 1, [0.0; 3], dir, 10.0), None, "past the end");
        let mut padded = [0f32; 8];
        padded[0] = 0.0;
        padded[2] = 20.0;
        padded[4] = 0.5;
        assert_eq!(on_line(&padded, 1, [0.0; 3], dir, 50.0), None);
        assert_eq!(on_line(&padded, 2, [0.0; 3], dir, 50.0), Some([0.0, 20.0, 0.5]));
        assert_eq!(on_line(&[f32::NAN; 8], 1, [0.0; 3], dir, 50.0), None);
    }

    #[test]
    fn the_view_is_behind_the_place_and_in_front_of_a_wall() {
        let north = [0.0, 1.0, 0.0];
        assert_eq!(view_place([1.0, 2.0, 3.0], north, 4.0, None), [1.0, -2.0, 3.0]);
        // A wall 2 m behind: the camera stops short of it.
        let p = view_place([1.0, 2.0, 3.0], north, 4.0, Some(2.0));
        assert!((p[1] - (2.0 - (2.0 - VIEW_SKIN))).abs() < 1e-5, "{p:?}");
        // Free room past the distance changes nothing; none at all still
        // leaves the camera on the near side of the place.
        assert_eq!(view_place([0.0; 3], north, 4.0, Some(9.0)), [0.0, -4.0, 0.0]);
        assert!(view_place([0.0; 3], north, 4.0, Some(0.0))[1] < 0.0);
        assert_eq!(view_place([0.0; 3], north, 4.0, Some(f32::NAN)), [0.0, -4.0, 0.0]);
    }
}
