use super::super::Hide;
use super::*;
use larp_mod_api::{Api, CommandFn, RawPad, RawRow, ScriptStartFn, TickFn, VERSION};
use std::{
    cell::RefCell,
    ffi::{c_char, c_void},
    time::Instant,
};

const G: Guid = Guid {
    low: 101,
    high: 202,
};
const POS: [f32; 3] = [1., 2., 3.];
const SPEC: HideSpec = HideSpec {
    model: 77,
    pos: POS,
    radius: 0.15,
    entity: true,
};

#[derive(Default)]
struct Game {
    mission: bool,
    attached: bool,
    vehicle: bool,
    shifted: bool,
    hidden: bool,
    frozen: bool,
    collision_off: bool,
    lookups: usize,
    writes: usize,
}

thread_local! { static STATE: RefCell<Game> = RefCell::new(Game::default()); }

extern "C" fn invoke(hash: u64, args: *const u64, count: u32, out: *mut u64) -> bool {
    // SAFETY: the host provides count input words and four return words.
    let args = unsafe { std::slice::from_raw_parts(args, count as usize) };
    let mut result = [0u64; 4];
    let ok = STATE.with_borrow_mut(|s| {
        result[0] = match hash {
            n::DOES_ENTITY_EXIST => 1,
            n::GET_ENTITY_MODEL => SPEC.model,
            n::GET_ENTITY_TYPE => {
                if s.vehicle {
                    2
                } else {
                    3
                }
            }
            n::GET_ENTITY_ATTACHED_TO => u64::from(s.attached),
            n::IS_ENTITY_A_MISSION_ENTITY => u64::from(s.mission),
            n::GET_ENTITY_COORDS => {
                result[1] = u64::from(POS[2].to_bits());
                let x = if s.shifted { 1.5 } else { POS[0] };
                u64::from(x.to_bits()) | u64::from(POS[1].to_bits()) << 32
            }
            n::GET_CLOSEST_OBJECT_OF_TYPE => {
                s.lookups += 1;
                result[1] = G.high;
                G.low
            }
            n::IS_ENTITY_VISIBLE => u64::from(!s.hidden),
            n::GET_ENTITY_COLLISION_DISABLED => u64::from(s.collision_off),
            n::entity::_IS_ENTITY_FROZEN => u64::from(s.frozen),
            n::SET_ENTITY_VISIBLE | n::SET_ENTITY_COLLISION | n::FREEZE_ENTITY_POSITION => {
                if args.len() < 3 || args[..2] != [G.low, G.high] {
                    return false;
                }
                s.writes += 1;
                match hash {
                    n::SET_ENTITY_VISIBLE => s.hidden = args[2] == 0,
                    n::SET_ENTITY_COLLISION => s.collision_off = args[2] == 0,
                    _ => s.frozen = args[2] != 0,
                }
                0
            }
            _ => return false,
        };
        true
    });
    // SAFETY: the host provides four output words.
    unsafe { out.copy_from_nonoverlapping(result.as_ptr(), 4) };
    ok
}

macro_rules! unused {
    ($name:ident($($arg:ident: $ty:ty),*) -> $result:ty) => {
        extern "C" fn $name($($arg: $ty),*) -> $result { unreachable!("unexpected host callback") }
    };
}
unused!(log(_module: *const c_char, _text: *const c_char) -> ());
unused!(register(_tick: TickFn, _user: *mut c_void) -> ());
unused!(key(_key: u32) -> bool);
unused!(native(_hash: u64) -> bool);
unused!(ticks() -> u64);
unused!(command(_name: *const c_char, _command: CommandFn, _user: *mut c_void) -> ());
unused!(reply(_text: *const c_char) -> ());
unused!(panel(_surface: u32, _columns: u16, _rows: *const RawRow, _count: u32) -> bool);
unused!(hide(_surface: u32) -> ());
unused!(notify(_text: *const c_char, _ms: u32) -> ());
unused!(toggle(_on: bool) -> ());
unused!(pad(_out: *mut RawPad) -> bool);
unused!(data() -> *const c_char);
unused!(seconds() -> f64);
unused!(script(_filter: ScriptStartFn, _user: *mut c_void) -> ());
unused!(typed(_out: *mut u32, _max: u32) -> u32);
static API: Api = Api {
    size: std::mem::size_of::<Api>() as u32,
    version: VERSION,
    log,
    on_tick: register,
    invoke,
    key_pressed: key,
    key_down: key,
    native_exists: native,
    tick_count: ticks,
    on_command: command,
    reply,
    show_panel: panel,
    hide_panel: hide,
    notify,
    capture_input: toggle,
    pad,
    pad_pressed: key,
    data_dir: data,
    on_unload: register,
    seconds,
    on_script_start: script,
    bare_content: toggle,
    want_text: toggle,
    typed,
};

#[test]
fn exact_hit_preview_and_saved_hide_share_one_original() {
    let m = Mod::new(&API, "scenery").unwrap();
    STATE.replace(Game::default());
    let mut objects = Objects::default();
    objects.remember(G, SPEC.model, POS);
    objects.apply(&m, SPEC);
    objects.apply(&m, SPEC);
    let saved = Hide {
        key: Some(1),
        owner: "forge".into(),
        generation: 1,
        spec: SPEC,
        made: Some(Instant::now()),
    };
    objects.restore_unused(&m, &[saved]);
    STATE.with_borrow(|s| {
        assert!(s.hidden && s.collision_off && s.frozen);
        assert_eq!(s.lookups, 0);
    });
    objects.restore_unused(&m, &[]);
    STATE.with_borrow(|s| assert!(!s.hidden && !s.collision_off && !s.frozen));
}

#[test]
fn reloaded_object_keeps_its_original_flags_and_skips_protected_targets() {
    let m = Mod::new(&API, "scenery").unwrap();
    let mut objects = Objects::default();
    for game in [
        Game {
            mission: true,
            ..Default::default()
        },
        Game {
            attached: true,
            ..Default::default()
        },
        Game {
            shifted: true,
            ..Default::default()
        },
        Game {
            vehicle: true,
            ..Default::default()
        },
    ] {
        STATE.replace(game);
        objects.apply(&m, SPEC);
        STATE.with_borrow(|s| assert_eq!(s.writes, 0));
    }
    STATE.replace(Game {
        collision_off: true,
        frozen: true,
        ..Default::default()
    });
    objects.apply(&m, SPEC);
    STATE.with_borrow(|s| assert!(s.hidden && s.lookups == 1));
    objects.restore_unused(&m, &[]);
    STATE.with_borrow(|s| assert!(!s.hidden && s.frozen && s.collision_off));
}
