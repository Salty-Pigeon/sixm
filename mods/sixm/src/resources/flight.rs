//! Experimental local flight requests. No teleport, equipment or persistent
//! effect is held by the script. A successful dispatch still needs a state read.

use std::sync::{LazyLock, Mutex};
use std::time::Instant;

use larp_mod_api::{
    Guid, Mod, game, natives as n,
    script::{entity, ped, task},
};
use sixm_script::Vm;

use crate::ragdoll::{Facts, Gate};

struct Flight {
    airborne: bool,
    falling: bool,
    freefall: bool,
    state: i32,
    height: Option<f32>,
}

fn read(m: &Mod, me: Guid) -> Option<Flight> {
    // A resource can check for both requests before moving anyone into the air.
    if !m.native_exists(n::TASK_SKY_DIVE) || !m.native_exists(n::FORCE_PED_TO_OPEN_PARACHUTE) {
        return None;
    }
    Some(Flight {
        airborne: entity::is_entity_in_air(m, me)?,
        falling: ped::is_ped_falling(m, me)?,
        freefall: ped::is_ped_in_parachute_free_fall(m, me)?,
        state: ped::get_ped_parachute_state(m, me)?,
        height: crate::tp::altitude(m, me),
    })
}

fn request(m: &Mod, open: bool) -> Result<(), &'static str> {
    // Share the fall checks and rate across resources, but never delay
    // opening a chute because the dive was just requested.
    static DIVE: LazyLock<Mutex<Gate>> = LazyLock::new(Default::default);
    static OPEN: LazyLock<Mutex<Gate>> = LazyLock::new(Default::default);
    let gate = if open { &OPEN } else { &DIVE };
    let now = Instant::now();
    let me = game::player_ped(m).ok_or("no player")?;
    let facts = Facts {
        free: crate::story::free(m),
        dead: crate::combat::dead() || ped::is_ped_dead_or_dying(m, me, 1).ok_or("no native")?,
        held: crate::combat::held(),
        in_car: game::in_any_vehicle(m, me).ok_or("no native")?,
        moving: crate::tp::pending(),
        down: ped::is_ped_ragdoll(m, me).ok_or("no native")?,
        racing: crate::race::current_lock().is_some(),
        faded_in: crate::world::screen_faded_in(m),
    };
    let lock = || {
        gate.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    lock().check(&facts, now)?;
    let flight = read(m, me).ok_or("no native")?;
    if !flight.airborne {
        return Err("on ground");
    }
    if open {
        if !flight.freefall {
            return Err("not in freefall");
        }
        ped::force_ped_to_open_parachute(m, me)
    } else {
        if flight.freefall {
            return Err("already in freefall");
        }
        // The DB lists the second slot as Any. Leave it zero and never
        // forward a resource-provided value. Not checked in the game.
        task::task_sky_dive(m, me, 0)
    }
    .ok_or("no native")?;
    lock().took(now);
    Ok(())
}

pub(super) fn register(vm: &Vm, m: &Mod) -> Result<(), String> {
    for key in ["skydive", "open_parachute"] {
        let open = key == "open_parachute";
        let m = m.clone();
        vm.function("ped", key, move |_, ()| {
            let result = request(&m, open);
            Ok((result.is_ok(), result.err()))
        })?;
    }
    let m = m.clone();
    vm.function("ped", "flight", move |lua, ()| {
        let Some(f) = game::player_ped(&m).and_then(|me| read(&m, me)) else {
            return Ok(None);
        };
        let t = lua.create_table()?;
        t.set("airborne", f.airborne)?;
        t.set("falling", f.falling)?;
        t.set("freefall", f.freefall)?;
        t.set("state", f.state)?;
        t.set("height", f.height)?;
        Ok(Some(t))
    })
}
