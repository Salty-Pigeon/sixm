//! Some stock props have an entity handle but no entry in the map hide query.
//! Keep the handle local. Other players and reloaded maps resolve the model
//! at its saved origin, never a handle sent by a script.
use super::{Hide, HideSpec, dist, v3};
use crate::world;
use larp_mod_api::{Args, Guid, Mod, game, natives as n, script::entity};

// Forge saves coordinates to millimetres. Allow a little float conversion error.
const TOLERANCE: f32 = 0.02;

#[derive(Clone, Copy)]
struct Target {
    g: Guid,
    model: u64,
    pos: [f32; 3],
}

impl Target {
    fn matches(self, spec: HideSpec) -> bool {
        spec.entity && self.model == spec.model && dist(self.pos, v3(spec.pos)) <= TOLERANCE
    }
}

struct Original {
    target: Target,
    frozen: bool,
    solid: bool,
}

#[derive(Default)]
pub(super) struct Objects {
    recent: Vec<Target>,
    hidden: Vec<Original>,
}

pub(super) fn eligible(m: &Mod, g: Guid, model: u64, pos: [f32; 3]) -> bool {
    let a = Args::new().guid(g);
    g.is_some()
        && g.high != 0
        && world::exists(m, g)
        && world::model_of(m, g) == Some(model)
        && m.call(n::GET_ENTITY_TYPE, &a).is_some_and(|r| r.int() == 3)
        && m.call(n::IS_ENTITY_A_MISSION_ENTITY, &a)
            .is_some_and(|r| !r.bool())
        && m.call(n::GET_ENTITY_ATTACHED_TO, &a)
            .is_some_and(|r| !r.guid().is_some())
        && !crate::props::is_prop(g)
        && !crate::objects::is_object(g)
        && game::coords(m, g).is_some_and(|v| dist(pos, v) <= TOLERANCE)
}

impl Original {
    fn read(m: &Mod, target: Target) -> Option<Self> {
        let a = Args::new().guid(target.g);
        if !m.call(n::IS_ENTITY_VISIBLE, &a)?.bool() {
            return None;
        }
        Some(Self {
            target,
            frozen: entity::is_entity_frozen(m, target.g)?,
            solid: !m.call(n::GET_ENTITY_COLLISION_DISABLED, &a)?.bool(),
        })
    }

    fn set(&self, m: &Mod, restore: bool) -> bool {
        let g = self.target.g;
        let frozen = m.call(
            n::FREEZE_ENTITY_POSITION,
            &Args::new().guid(g).bool(!restore || self.frozen),
        );
        let solid = m.call(
            n::SET_ENTITY_COLLISION,
            &Args::new().guid(g).bool(restore && self.solid).bool(false),
        );
        let visible = m.call(
            n::SET_ENTITY_VISIBLE,
            &Args::new().guid(g).bool(restore).bool(false),
        );
        frozen.is_some() && solid.is_some() && visible.is_some()
    }
}

impl Objects {
    pub(super) fn remember(&mut self, g: Guid, model: u64, pos: [f32; 3]) {
        self.recent.retain(|t| t.g != g);
        self.recent.insert(0, Target { g, model, pos });
        self.recent.truncate(64);
    }

    pub(super) fn apply(&mut self, m: &Mod, spec: HideSpec) {
        let valid = |g| eligible(m, g, spec.model, spec.pos);
        if let Some(h) = self
            .hidden
            .iter()
            .find(|h| h.target.matches(spec) && valid(h.target.g))
        {
            h.set(m, false);
            return;
        }
        let recent = self.recent.iter().find(|t| t.matches(spec) && valid(t.g));
        let g = match recent {
            Some(t) => t.g,
            None => {
                let args = Args::new()
                    .vector(v3(spec.pos))
                    .float(spec.radius)
                    .u64(spec.model)
                    .bool(false)
                    .bool(false)
                    .bool(false);
                let Some(g) = m
                    .call(n::GET_CLOSEST_OBJECT_OF_TYPE, &args)
                    .map(|r| r.guid())
                    .filter(|g| valid(*g))
                else {
                    return; // Not streamed in yet. Retry on refresh.
                };
                g
            }
        };
        let target = Target {
            g,
            model: spec.model,
            pos: spec.pos,
        };
        if let Some(original) = Original::read(m, target) {
            if original.set(m, false) {
                self.hidden.push(original);
            } else {
                original.set(m, true);
            }
        }
    }

    pub(super) fn restore_unused(&mut self, m: &Mod, hides: &[Hide]) {
        self.hidden.retain(|original| {
            let t = original.target;
            if world::existence(m, t.g) == Some(false) {
                return false;
            }
            if hides.iter().any(|h| h.made.is_some() && t.matches(h.spec)) {
                return true;
            }
            // A streamed-out handle can be reused. Never modify its successor.
            eligible(m, t.g, t.model, t.pos) && !original.set(m, true)
        });
    }
}

#[cfg(test)]
mod tests;
