//! GameRoo accounts on a game server: which account each player is signed in
//! to, and each account's progress (its profile), kept on the hub the server
//! is listed on, so it follows the player from server to server.
//!
//! On only when the server lists itself on a hub (`--list <hub>`, or
//! `[list] site`), not on the public sixm list. Every request is signed with
//! the server's key (`larp_net::game_api`); the hub answers only servers in
//! its channel's `servers` (or `extra_server_keys`).
//!
//! Nothing here waits on the hub where the game runs: one thread of its own
//! makes the requests, and what comes back is picked up by the resources'
//! thread ([`Accounts::take`]) and handed to the scripts:
//! - a player who joins is looked up by their SixM key (the server already
//!   checked they hold it): an account, or a guest. Until then they are
//!   "pending". A hub that can't be reached is asked again, waiting longer
//!   each time (up to a minute).
//! - `load` reads an account's profile; `save` writes it behind: the newest
//!   save for an account waits at least [`SAVE_GAP`] after the last one, and
//!   one write per account is under way at a time. A player leaving, a
//!   resource stopping and the server stopping send what waits at once.
//! - each write names the version it was based on. If another server wrote
//!   since (409), the save is dropped and the scripts get the profile as it
//!   is (`account_reloaded`): the hub's copy wins.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use larp_net::Identity;
use larp_net::game_api::{Answer, call};
use mlua::{Function, IntoLuaMulti, Lua, Value};
use serde_json::{Value as Json, json};
use sixm_script::Vm;

/// The most a profile may take as JSON (the hub's limit).
pub const MAX_PROFILE: usize = 64 * 1024;
/// How deep a profile's tables may go, and how many values it may hold.
const MAX_DEPTH: usize = 32;
const MAX_NODES: usize = 20_000;
/// The least time between two writes of one account's profile.
pub const SAVE_GAP: Duration = Duration::from_secs(5);
/// The longest wait before asking the hub again.
const MAX_BACKOFF: Duration = Duration::from_secs(60);
/// How many times a load is tried before the script is told it failed.
const LOAD_TRIES: u32 = 5;
/// How long one request may take.
const TIMEOUT: Duration = Duration::from_secs(10);
/// The most keys one lookup names (the hub's limit).
const LOOKUP_AT_ONCE: usize = 64;

/// The account a player is signed in to.
#[derive(Clone, Debug, PartialEq)]
pub struct Linked {
    /// The hub's id for the account: an opaque string.
    pub account: String,
    /// Its display name.
    pub name: String,
    /// A super admin on the hub: an admin on this server too.
    pub admin: bool,
    /// The tiers the hub's staff gave the account on top of its level's.
    pub tier_bonus: u32,
}

/// What is known of a player's account.
#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    /// Not looked up yet (or the hub can't be reached).
    Pending,
    /// Not signed in: their SixM key isn't linked to an account.
    Guest,
    Account(Linked),
}

/// What the resources' thread is told.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// A player's account is known.
    Resolved { id: u32, status: Status },
    /// A load asked for by `resource`: the profile and its version, or why not.
    Loaded { req: u64, resource: String, result: Result<(Json, u64), String> },
    /// A save was refused as another server wrote first: the profile as it is.
    Reloaded { account: String, data: Json },
}

struct Player {
    key: String,
    status: Status,
    tries: u32,
    next: Instant,
}

#[derive(Default)]
struct Account {
    /// The version last read or written (a save needs it).
    version: Option<u64>,
    /// The newest save, not sent yet.
    pending: Option<Json>,
    /// A write is under way.
    sending: bool,
    /// Send what waits at once (a player left, a resource or the server stops).
    flush: bool,
    last_put: Option<Instant>,
    tries: u32,
    next: Option<Instant>,
}

struct Load {
    req: u64,
    resource: String,
    account: String,
    tries: u32,
    next: Instant,
}

#[derive(Default)]
struct State {
    players: HashMap<u32, Player>,
    accounts: HashMap<String, Account>,
    loads: VecDeque<Load>,
    out: Vec<Outcome>,
    /// The last problem said, so it isn't said again every retry.
    said: Option<String>,
}

struct Shared {
    hub: String,
    identity: Identity,
    state: Mutex<State>,
    wake: Condvar,
    next_req: AtomicU64,
    log: Box<dyn Fn(String) + Send + Sync>,
}

/// The accounts of a server listed on a hub. Cheap to clone.
#[derive(Clone)]
pub struct Accounts {
    shared: Arc<Shared>,
}

/// What the worker does next.
enum Job {
    Lookup(Vec<(u32, String)>),
    Load(Load),
    Save { account: String, data: Json, version: u64 },
}

fn backoff(tries: u32) -> Duration {
    Duration::from_secs(1u64 << tries.min(6)).min(MAX_BACKOFF)
}

/// Whether `s` can be an account id (the hub's are whole numbers).
pub fn valid_account(s: &str) -> bool {
    !s.is_empty() && s.len() <= 18 && s.bytes().all(|b| b.is_ascii_digit())
}

impl Accounts {
    /// Starts the accounts of a server listed on `hub`, signing with `identity`.
    pub fn start(hub: &str, identity: Identity, log: impl Fn(String) + Send + Sync + 'static) -> Accounts {
        let shared = Arc::new(Shared {
            hub: hub.trim_end_matches('/').to_owned(),
            identity,
            state: Mutex::new(State::default()),
            wake: Condvar::new(),
            next_req: AtomicU64::new(1),
            log: Box::new(log),
        });
        let worker = shared.clone();
        std::thread::Builder::new().name("sixm-accounts".into()).spawn(move || work(&worker)).expect("the accounts' thread");
        Accounts { shared }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.shared.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A player joined with `key`: looked up soon.
    pub fn joined(&self, id: u32, key: &str) {
        self.state().players.insert(id, Player { key: key.to_owned(), status: Status::Pending, tries: 0, next: Instant::now() });
        self.shared.wake.notify_all();
    }

    /// A player left: their account's last save goes now.
    pub fn left(&self, id: u32) {
        let mut s = self.state();
        if let Some(Player { status: Status::Account(l), .. }) = s.players.remove(&id)
            && let Some(a) = s.accounts.get_mut(&l.account)
        {
            a.flush = true;
            // Nothing to send: forgotten now (a save needs a load again).
            if a.pending.is_none() && !a.sending && !in_use(&s, &l.account) {
                s.accounts.remove(&l.account);
            }
        }
        self.shared.wake.notify_all();
    }

    /// What is known of player `id`'s account; `None` for no such player.
    pub fn status(&self, id: u32) -> Option<Status> {
        self.state().players.get(&id).map(|p| p.status.clone())
    }

    /// Whether player `id` is signed in to a super admin's account.
    pub fn super_admin(&self, id: u32) -> bool {
        matches!(self.state().players.get(&id), Some(Player { status: Status::Account(Linked { admin: true, .. }), .. }))
    }

    /// Asks for `account`'s profile for `resource`: the answer comes as
    /// [`Outcome::Loaded`] with the number returned.
    pub fn load(&self, resource: &str, account: &str) -> u64 {
        let req = self.shared.next_req.fetch_add(1, Ordering::Relaxed);
        let mut s = self.state();
        s.accounts.entry(account.to_owned()).or_default();
        s.loads.push_back(Load { req, resource: resource.to_owned(), account: account.to_owned(), tries: 0, next: Instant::now() });
        drop(s);
        self.shared.wake.notify_all();
        req
    }

    /// Saves `data` (an object, checked by the caller) as `account`'s
    /// profile, behind. The account must have been loaded first: a save
    /// builds on the version read.
    pub fn save(&self, account: &str, data: Json) -> Result<(), String> {
        let mut s = self.state();
        let Some(a) = s.accounts.get_mut(account).filter(|a| a.version.is_some()) else {
            return Err(format!("account {account} isn't loaded: accounts.load it first"));
        };
        a.pending = Some(data);
        drop(s);
        self.shared.wake.notify_all();
        Ok(())
    }

    /// What has come back since last asked.
    pub fn take(&self) -> Vec<Outcome> {
        std::mem::take(&mut self.state().out)
    }

    /// Sends every waiting save now, without waiting for them.
    pub fn flush_soon(&self) {
        for a in self.state().accounts.values_mut() {
            a.flush = true;
        }
        self.shared.wake.notify_all();
    }

    /// Sends every waiting save now and waits for them, at most `timeout`.
    /// False if some were not written.
    pub fn flush(&self, timeout: Duration) -> bool {
        let until = Instant::now() + timeout;
        self.flush_soon();
        let mut s = self.state();
        loop {
            if !s.accounts.values().any(|a| a.pending.is_some() || a.sending) {
                return true;
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            // Waiting saves go now, even ones that were waiting to try again.
            for a in s.accounts.values_mut() {
                a.next = None;
            }
            self.shared.wake.notify_all();
            s = self.shared.wake.wait_timeout(s, left.min(Duration::from_millis(50))).unwrap_or_else(|e| e.into_inner()).0;
        }
    }
}

impl Shared {
    fn say(&self, s: &mut State, what: String) {
        if s.said.as_deref() != Some(what.as_str()) {
            (self.log)(format!("accounts: {what}"));
            s.said = Some(what);
        }
    }

    fn request(&self, method: &str, path: &str, body: Option<&Json>) -> Result<Answer, String> {
        let bytes = body.map(Json::to_string);
        call(&self.hub, &self.identity, method, path, bytes.as_deref().map(str::as_bytes), TIMEOUT).map_err(|e| e.to_string())
    }
}

/// Whether a player here is signed in to `account`, or a load of it waits.
fn in_use(s: &State, account: &str) -> bool {
    s.players.values().any(|p| matches!(&p.status, Status::Account(l) if l.account == account)) || s.loads.iter().any(|l| l.account == account)
}

/// The next job that is due, or when one will be.
fn next_job(s: &mut State, now: Instant) -> Result<Job, Option<Instant>> {
    let mut soonest: Option<Instant> = None;
    let mut sooner = |at: Instant| soonest = Some(soonest.map_or(at, |s| s.min(at)));

    // Saves: before anything else, so a load after a save reads it.
    let loading: Vec<String> = s.loads.iter().filter(|l| l.next <= now).map(|l| l.account.clone()).collect();
    for (name, a) in &mut s.accounts {
        if a.sending || a.pending.is_none() {
            continue;
        }
        let Some(version) = a.version else { continue };
        let gap_over = a.last_put.is_none_or(|t| now.duration_since(t) >= SAVE_GAP);
        let urgent = a.flush || loading.contains(name);
        let due = a.next.is_none_or(|t| t <= now) && (gap_over || urgent);
        if due {
            a.sending = true;
            let data = a.pending.take().unwrap_or_default();
            return Ok(Job::Save { account: name.clone(), data, version });
        }
        match (a.next, a.last_put) {
            (Some(t), _) if t > now => sooner(t),
            (_, Some(t)) => sooner(t + SAVE_GAP),
            _ => {}
        }
    }

    let due: Vec<(u32, String)> = s.players.iter().filter(|(_, p)| p.status == Status::Pending && p.next <= now).map(|(id, p)| (*id, p.key.clone())).take(LOOKUP_AT_ONCE).collect();
    if !due.is_empty() {
        return Ok(Job::Lookup(due));
    }
    for p in s.players.values().filter(|p| p.status == Status::Pending) {
        sooner(p.next);
    }

    // A load waits while its account's save is on its way.
    let busy = |acc: &str, s: &State| s.accounts.get(acc).is_some_and(|a| a.sending || a.pending.is_some());
    if let Some(i) = s.loads.iter().position(|l| l.next <= now && !busy(&l.account, s)) {
        return Ok(Job::Load(s.loads.remove(i).expect("there")));
    }
    for l in &s.loads {
        sooner(l.next);
    }
    Err(soonest)
}

fn work(shared: &Shared) {
    loop {
        let job = {
            let mut s = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                match next_job(&mut s, Instant::now()) {
                    Ok(job) => break job,
                    Err(at) => {
                        let wait = at.map_or(Duration::from_secs(1), |t| t.saturating_duration_since(Instant::now())).clamp(Duration::from_millis(5), Duration::from_secs(1));
                        s = shared.wake.wait_timeout(s, wait).unwrap_or_else(|e| e.into_inner()).0;
                    }
                }
            }
        };
        match job {
            Job::Lookup(players) => lookup(shared, players),
            Job::Load(load) => load_one(shared, load),
            Job::Save { account, data, version } => save_one(shared, account, data, version),
        }
        shared.wake.notify_all();
    }
}

/// Why an answer isn't a good one, in a line.
fn refused(a: &Answer) -> String {
    let why = serde_json::from_str::<Json>(&a.body).ok().and_then(|v| v["error"].as_str().map(str::to_owned)).unwrap_or_else(|| a.body.chars().take(120).collect());
    match a.status {
        401 | 403 => format!("the hub refused this server ({}: {why}); is its key in the hub's servers?", a.status),
        _ => format!("the hub said {}: {why}", a.status),
    }
}

fn lookup(shared: &Shared, players: Vec<(u32, String)>) {
    let keys: Vec<&str> = players.iter().map(|(_, k)| k.as_str()).collect();
    let answer = shared.request("POST", "/v1/game/lookup", Some(&json!({ "keys": keys })));
    let mut s = shared.state.lock().unwrap_or_else(|e| e.into_inner());
    // A hub without accounts (or a list that is no hub): everyone is a guest.
    let found = match &answer {
        Ok(a) if a.status == 200 => serde_json::from_str::<Json>(&a.body).ok().map(|v| v["players"].clone()),
        Ok(a) if a.status == 404 => {
            shared.say(&mut s, "the hub has no accounts: players are guests".into());
            Some(json!({}))
        }
        _ => None,
    };
    let Some(found) = found else {
        let why = match &answer {
            Ok(a) => refused(a),
            Err(e) => e.clone(),
        };
        shared.say(&mut s, format!("players can't be looked up yet: {why}"));
        for (id, key) in &players {
            if let Some(p) = s.players.get_mut(id).filter(|p| p.key == *key) {
                p.tries += 1;
                p.next = Instant::now() + backoff(p.tries - 1);
            }
        }
        return;
    };
    if answer.as_ref().is_ok_and(|a| a.status == 200) {
        s.said = None;
    }
    for (id, key) in players {
        let status = match found.get(&key) {
            Some(v) if v.is_object() => match (v["account"].as_str(), v["display_name"].as_str()) {
                (Some(account), Some(name)) if valid_account(account) => Status::Account(Linked { account: account.to_owned(), name: name.to_owned(), admin: v["admin"].as_bool() == Some(true), tier_bonus: v["tier_bonus"].as_u64().map_or(0, |n| n.min(1000) as u32) }),
                _ => Status::Guest,
            },
            _ => Status::Guest,
        };
        let Some(p) = s.players.get_mut(&id).filter(|p| p.key == key && p.status == Status::Pending) else { continue };
        p.status = status.clone();
        s.out.push(Outcome::Resolved { id, status });
    }
}

fn load_one(shared: &Shared, mut load: Load) {
    let answer = shared.request("GET", &format!("/v1/game/profile/{}", load.account), None);
    let mut s = shared.state.lock().unwrap_or_else(|e| e.into_inner());
    let got = match &answer {
        Ok(a) if a.status == 200 => serde_json::from_str::<Json>(&a.body).ok().and_then(|v| Some((v.get("data").filter(|d| d.is_object())?.clone(), v["version"].as_u64()?))),
        _ => None,
    };
    if let Some((data, version)) = got {
        s.accounts.entry(load.account.clone()).or_default().version = Some(version);
        s.out.push(Outcome::Loaded { req: load.req, resource: load.resource, result: Ok((data, version)) });
        return;
    }
    let why = match &answer {
        Ok(a) if a.status == 404 => "no such account (deleted or disabled)".to_owned(),
        Ok(a) => refused(a),
        Err(e) => e.clone(),
    };
    load.tries += 1;
    let gone = answer.as_ref().is_ok_and(|a| a.status == 404);
    if gone || load.tries >= LOAD_TRIES {
        shared.say(&mut s, format!("account {}'s progress could not be loaded: {why}", load.account));
        s.out.push(Outcome::Loaded { req: load.req, resource: load.resource, result: Err(why) });
    } else {
        load.next = Instant::now() + backoff(load.tries - 1);
        s.loads.push_back(load);
    }
}

fn save_one(shared: &Shared, account: String, data: Json, version: u64) {
    let answer = shared.request("PUT", &format!("/v1/game/profile/{account}"), Some(&json!({ "data": data, "version": version })));
    let mut s = shared.state.lock().unwrap_or_else(|e| e.into_inner());
    let a = s.accounts.entry(account.clone()).or_default();
    a.sending = false;
    let status = answer.as_ref().map(|a| a.status).unwrap_or(0);
    let body = answer.as_ref().ok().and_then(|a| serde_json::from_str::<Json>(&a.body).ok()).unwrap_or_default();
    let mut said = None;
    match status {
        200 => {
            a.version = body["version"].as_u64().or(Some(version + 1));
            a.last_put = Some(Instant::now());
            a.tries = 0;
            a.next = None;
        }
        409 => {
            // Another server wrote first: its copy wins, and what waited here
            // (built on the old one) is dropped too.
            a.version = body["version"].as_u64();
            a.pending = None;
            a.tries = 0;
            a.next = None;
            let current = body.get("data").filter(|d| d.is_object()).cloned().unwrap_or_else(|| json!({}));
            said = Some(format!("account {account}'s progress was changed elsewhere: this save is dropped and it is loaded again"));
            s.out.push(Outcome::Reloaded { account: account.clone(), data: current });
        }
        400 | 404 | 413 => {
            a.tries = 0;
            a.next = None;
            said = Some(format!("account {account}'s progress was not saved: {}", answer.as_ref().map(refused).unwrap_or_default()));
        }
        _ => {
            // Not reached, or refused for now: tried again later, unless a newer save is waiting.
            if a.pending.is_none() {
                a.pending = Some(data);
            }
            a.tries += 1;
            a.next = Some(Instant::now() + backoff(a.tries - 1));
            said = Some(format!(
                "progress can't be saved yet, kept to try again: {}",
                match &answer {
                    Ok(a) => refused(a),
                    Err(e) => e.clone(),
                }
            ));
        }
    }
    let a = s.accounts.get_mut(&account).expect("there");
    if a.pending.is_none() {
        a.flush = false;
    }
    // Forgotten once no player has it and nothing waits.
    let idle = a.pending.is_none() && !a.sending;
    if idle && !in_use(&s, &account) {
        s.accounts.remove(&account);
    }
    if let Some(what) = said {
        shared.say(&mut s, what);
    } else if status == 200 {
        s.said = None;
    }
}

// ---- for scripts ----

/// A script's table as a profile: JSON whose tables are objects (keys as
/// strings) or, for 1..n keys, arrays. Finite numbers, strings and booleans
/// only; at most [`MAX_DEPTH`] deep and [`MAX_NODES`] values.
pub fn profile_json(v: &Value) -> Result<Json, String> {
    fn walk(v: &Value, depth: usize, nodes: &mut usize) -> Result<Json, String> {
        *nodes += 1;
        if *nodes > MAX_NODES {
            return Err(format!("more than {MAX_NODES} values"));
        }
        Ok(match v {
            Value::Nil => Json::Null,
            Value::Boolean(b) => Json::Bool(*b),
            Value::Integer(n) => Json::from(*n),
            Value::Number(n) if n.is_finite() => {
                if n.fract() == 0.0 && n.abs() < 9.0e15 { Json::from(*n as i64) } else { Json::from(*n) }
            }
            Value::Number(_) => return Err("a number that isn't finite".into()),
            Value::String(s) => Json::String(s.to_str().map_err(|_| "a string that isn't UTF-8".to_owned())?.to_owned()),
            Value::Table(t) => {
                if depth >= MAX_DEPTH {
                    return Err(format!("tables more than {MAX_DEPTH} deep"));
                }
                let n = t.raw_len();
                let pairs: Vec<(Value, Value)> = t.clone().pairs::<Value, Value>().collect::<mlua::Result<_>>().map_err(|e| e.to_string())?;
                if n > 0 && pairs.len() == n {
                    let mut list = Vec::with_capacity(n);
                    for i in 1..=n {
                        list.push(walk(&t.raw_get::<Value>(i).map_err(|e| e.to_string())?, depth + 1, nodes)?);
                    }
                    Json::Array(list)
                } else {
                    let mut map = serde_json::Map::new();
                    for (k, v) in pairs {
                        let key = match &k {
                            Value::String(s) => s.to_str().map_err(|_| "a key that isn't UTF-8".to_owned())?.to_owned(),
                            Value::Integer(i) => i.to_string(),
                            Value::Number(n) if n.fract() == 0.0 && n.is_finite() => (*n as i64).to_string(),
                            _ => return Err(format!("a {} key (only strings and whole numbers)", k.type_name())),
                        };
                        map.insert(key, walk(&v, depth + 1, nodes)?);
                    }
                    Json::Object(map)
                }
            }
            other => return Err(format!("a {} (only tables, strings, numbers and booleans)", other.type_name())),
        })
    }
    let Value::Table(_) = v else { return Err("a profile is a table".into()) };
    let j = walk(v, 0, &mut 0)?;
    let j = match j {
        Json::Array(a) if a.is_empty() => json!({}),
        Json::Object(_) => j,
        _ => return Err("a profile is a table with named fields, not a list".into()),
    };
    let size = j.to_string().len();
    if size > MAX_PROFILE {
        return Err(format!("{size} bytes is over the {} KiB a profile may take", MAX_PROFILE / 1024));
    }
    Ok(j)
}

/// Load callbacks waiting for their answer, by request.
pub type Waiting = std::rc::Rc<std::cell::RefCell<HashMap<u64, Function>>>;

/// The `accounts` functions of a resource's server VM.
pub fn api(vm: &Vm, accounts: Option<Accounts>, waiting: Waiting) -> Result<(), String> {
    let on = accounts.is_some();
    vm.function("accounts", "enabled", move |_, ()| Ok(on))?;
    let a = accounts.clone();
    vm.function("accounts", "of", move |lua, id: u32| {
        Ok(match a.as_ref().and_then(|a| a.status(id)) {
            None | Some(Status::Guest) => Value::Nil,
            Some(Status::Pending) => Value::String(lua.create_string("pending")?),
            Some(Status::Account(l)) => linked_table(lua, &l)?,
        })
    })?;
    let a = accounts.clone();
    let name = vm.name().to_owned();
    vm.function("accounts", "load", move |lua, (account, f): (String, Function)| {
        let Some(a) = &a else { return (false, "accounts are off on this server").into_lua_multi(lua) };
        if !valid_account(&account) {
            return Err(mlua::Error::runtime(format!("`{account}` is not an account")));
        }
        if waiting.borrow().len() >= 1024 {
            return (false, "too many loads waiting").into_lua_multi(lua);
        }
        let req = a.load(&name, &account);
        waiting.borrow_mut().insert(req, f);
        true.into_lua_multi(lua)
    })?;
    vm.function("accounts", "save", move |lua, (account, data): (String, Value)| {
        let Some(a) = &accounts else { return (false, "accounts are off on this server").into_lua_multi(lua) };
        if !valid_account(&account) {
            return Err(mlua::Error::runtime(format!("`{account}` is not an account")));
        }
        let json = profile_json(&data).map_err(|e| mlua::Error::runtime(format!("accounts.save: {e}")))?;
        match a.save(&account, json) {
            Ok(()) => true.into_lua_multi(lua),
            Err(e) => (false, e).into_lua_multi(lua),
        }
    })?;
    Ok(())
}

/// `{account = ..., name = ...}` for scripts.
pub fn linked_table(lua: &Lua, l: &Linked) -> mlua::Result<Value> {
    let t = lua.create_table()?;
    t.raw_set("account", l.account.as_str())?;
    t.raw_set("name", l.name.as_str())?;
    t.raw_set("admin", l.admin)?;
    t.raw_set("tier_bonus", l.tier_bonus)?;
    Ok(Value::Table(t))
}

/// A player's account as an event argument: `{account, name}`, or null.
pub fn linked_json(status: &Status) -> Json {
    match status {
        Status::Account(l) => json!({ "account": l.account, "name": l.name, "admin": l.admin, "tier_bonus": l.tier_bonus }),
        _ => Json::Null,
    }
}

#[cfg(test)]
mod tests;
