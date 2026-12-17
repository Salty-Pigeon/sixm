//! A GameRoo account, if the player wants one: sign in or create one on the
//! hub, and the player's FasterMP key linked to it. Optional: Play never waits
//! for it, and nothing here stops the game.
//!
//! The session token is kept only in `account.bin`, encrypted for this
//! Windows user (DPAPI); never in settings.json, never in the log. It is
//! only ever sent to the hub that gave it out.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use gameroo_channel::account::{check_display_name, check_email, check_password, link_message};
use larp_net::Identity;

use super::fetch::url;
use crate::{BRAND, SETTINGS_FOLDER};

/// The longest answer read from the account routes (the published-map
/// list is the biggest).
const ANSWER_LIMIT: u64 = 1024 * 1024;

/// A FasterMP key linked to the account.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct LinkedKey {
    pub key: String,
    #[serde(default)]
    pub linked: u64,
}

/// The account, as `GET /v1/me` has it.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct Me {
    pub id: i64,
    pub display_name: String,
    pub email: String,
    #[serde(default)]
    pub created: u64,
    #[serde(default)]
    pub linked_keys: Vec<LinkedKey>,
    #[serde(default)]
    pub super_admin: bool,
    /// May publish maps into the official servers' pools: a map maker, an
    /// admin or a super admin (an older hub says only `super_admin`).
    #[serde(default)]
    pub publishes_maps: bool,
    /// The account's level and tier (GAMEROO-HUB.md, Tiers); an older hub
    /// says neither.
    #[serde(default)]
    pub level: Option<u64>,
    #[serde(default)]
    pub tier: Option<u32>,
    #[serde(default)]
    pub tier_bonus: u32,
    /// The level that earns the next tier, while levels still earn one.
    #[serde(default)]
    pub next_tier_level: Option<u64>,
    /// Tiers bought as a supporter (counted in `tier`).
    #[serde(default)]
    pub supporter_tiers: u32,
    /// What a supporter payment costs and gives, when the hub takes them.
    #[serde(default)]
    pub supporter: Option<Offer>,
    /// The keys of servers outside the channel that the hub shows this
    /// account: an admin's, for a beta server. An older hub says none.
    #[serde(default)]
    pub staff_servers: Vec<String>,
}

/// One supporter payment: its price (in the currency's smallest unit) and
/// what it gives.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct Offer {
    pub price_cents: u64,
    pub currency: String,
    #[serde(default = "one")]
    pub tiers: u32,
    #[serde(default)]
    pub credits: u64,
    #[serde(default = "one")]
    pub max_quantity: u32,
}

fn one() -> u32 {
    1
}

impl Offer {
    /// What `quantity` of them cost: "$10 USD", "7.50 EUR".
    pub fn price(&self, quantity: u32) -> String {
        let cents = self.price_cents * quantity as u64;
        let amount = if cents % 100 == 0 { format!("{}", cents / 100) } else { format!("{}.{:02}", cents / 100, cents % 100) };
        let sign = if matches!(self.currency.as_str(), "usd" | "aud" | "cad" | "nzd") { "$" } else { "" };
        format!("{sign}{amount} {}", self.currency.to_uppercase())
    }
}

impl Me {
    /// The tier in words: "Tier 3 · level 34 · next tier at level 40".
    pub fn tier_text(&self) -> Option<String> {
        let (tier, level) = (self.tier?, self.level?);
        let next = self.next_tier_level.map(|l| format!(" · next tier at level {l}")).unwrap_or_default();
        Some(format!("Tier {tier} · level {level}{next}"))
    }
}

/// What went wrong: the hub's status (0: no answer), the field it was
/// about, and what to show.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ApiError {
    pub status: u16,
    pub field: Option<String>,
    pub message: String,
}

impl ApiError {
    fn offline(e: impl std::fmt::Display) -> ApiError {
        ApiError { status: 0, field: None, message: format!("The hub can't be reached: {e}") }
    }
    /// The session is over: sign in again.
    pub fn signed_out(&self) -> bool {
        self.status == 401
    }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(20))).http_status_as_error(false).build().into()
}

/// One request to the account routes: its JSON answer, or why not.
pub(crate) fn ask(hub: &str, method: &str, path: &str, token: Option<&str>, body: Option<Value>) -> Result<Value, ApiError> {
    let a = agent();
    let to = url(hub, path);
    let auth = token.map(|t| format!("Bearer {t}"));
    let res = if method == "POST" || method == "PUT" {
        let mut req = if method == "PUT" { a.put(&to) } else { a.post(&to) }.header("Content-Type", "application/json");
        if let Some(h) = &auth {
            req = req.header("Authorization", h);
        }
        req.send(body.unwrap_or_else(|| json!({})).to_string().as_bytes())
    } else if method == "DELETE" {
        let mut req = a.delete(&to);
        if let Some(h) = &auth {
            req = req.header("Authorization", h);
        }
        req.call()
    } else {
        let mut req = a.get(&to).header("Cache-Control", "no-cache");
        if let Some(h) = &auth {
            req = req.header("Authorization", h);
        }
        req.call()
    };
    let mut res = res.map_err(ApiError::offline)?;
    let status = res.status().as_u16();
    let bytes = res.body_mut().with_config().limit(ANSWER_LIMIT).read_to_vec().map_err(ApiError::offline)?;
    let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    if (200..300).contains(&status) {
        return Ok(v);
    }
    let message = match v.get("error").and_then(Value::as_str) {
        Some(m) if !m.is_empty() => {
            let mut m = m.to_owned();
            if let Some(first) = m.get(..1) {
                m.replace_range(..1, &first.to_uppercase());
            }
            m
        }
        _ if status == 404 => "This hub has no accounts.".into(),
        _ => format!("The hub answered HTTP {status}."),
    };
    Err(ApiError { status, field: v.get("field").and_then(Value::as_str).map(str::to_owned), message })
}

pub(crate) fn read<T: serde::de::DeserializeOwned>(v: Value) -> Result<T, ApiError> {
    serde_json::from_value(v).map_err(|e| ApiError { status: 0, field: None, message: format!("The hub's answer: {e}") })
}

/// A session: the token and the account.
fn session(v: Value) -> Result<(String, Me), ApiError> {
    let token = v.get("token").and_then(Value::as_str).unwrap_or_default().to_owned();
    if token.is_empty() || token.len() > 128 {
        return Err(ApiError { status: 0, field: None, message: "The hub gave no session.".into() });
    }
    Ok((token, read(v.get("user").cloned().unwrap_or_default())?))
}

pub(crate) fn register(hub: &str, name: &str, email: &str, password: &str) -> Result<(String, Me), ApiError> {
    let body = json!({ "display_name": name, "email": email, "password": password, "label": BRAND });
    session(ask(hub, "POST", "v1/auth/register", None, Some(body))?)
}

pub(crate) fn login(hub: &str, login: &str, password: &str) -> Result<(String, Me), ApiError> {
    let body = json!({ "login": login, "password": password, "label": BRAND });
    session(ask(hub, "POST", "v1/auth/login", None, Some(body))?)
}

pub(crate) fn logout(hub: &str, token: &str) -> Result<(), ApiError> {
    ask(hub, "POST", "v1/auth/logout", Some(token), None).map(drop)
}

pub(crate) fn me(hub: &str, token: &str) -> Result<Me, ApiError> {
    read(ask(hub, "GET", "v1/me", Some(token), None)?)
}

/// The payment page (Stripe's) where the account pays for `quantity`
/// supporter payments. Only ever an `https://` address.
pub(crate) fn checkout(hub: &str, token: &str, quantity: u32) -> Result<String, ApiError> {
    let v = ask(hub, "POST", "v1/me/supporter/checkout", Some(token), Some(json!({ "quantity": quantity })))?;
    match v.get("url").and_then(Value::as_str) {
        Some(url) if url.starts_with("https://") => Ok(url.to_owned()),
        _ => Err(ApiError { status: 0, field: None, message: "The hub gave no payment page.".into() }),
    }
}

pub(crate) fn rename(hub: &str, token: &str, name: &str) -> Result<Me, ApiError> {
    read(ask(hub, "POST", "v1/me/display-name", Some(token), Some(json!({ "display_name": name })))?)
}

pub(crate) fn change_password(hub: &str, token: &str, current: &str, new: &str) -> Result<(), ApiError> {
    ask(hub, "POST", "v1/me/password", Some(token), Some(json!({ "current": current, "new": new }))).map(drop)
}

/// Links `id`'s key to the account: a fresh challenge from the hub, signed
/// with the key, sent back.
pub(crate) fn link_key(hub: &str, token: &str, user: i64, id: &Identity) -> Result<Me, ApiError> {
    let c = ask(hub, "GET", "v1/me/key-challenge", Some(token), None)?;
    let challenge = c.get("challenge").and_then(Value::as_str).unwrap_or_default();
    let sig = id.sign_hex(&link_message(user, challenge));
    let body = json!({ "key": id.public_hex(), "challenge": challenge, "sig": sig });
    read(ask(hub, "POST", "v1/me/keys", Some(token), Some(body))?)
}

/// Unlinks `key` from the account: this PC then plays as a guest.
pub(crate) fn unlink_key(hub: &str, token: &str, key: &str) -> Result<(), ApiError> {
    ask(hub, "DELETE", &format!("v1/me/keys/{key}"), Some(token), None).map(drop)
}

// ---- the forms' checks, as the hub makes them ----

/// What is wrong with a new account's fields, by field (empty fields aren't
/// complained about until they are typed in).
pub(crate) fn register_problems(name: &str, email: &str, password: &str, confirm: &str) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    if let Some(e) = Some(name).filter(|s| !s.trim().is_empty()).and_then(|s| check_display_name(s).err()) {
        out.push(("display_name", e));
    }
    if let Some(e) = Some(email).filter(|s| !s.trim().is_empty()).and_then(|s| check_email(s).err()) {
        out.push(("email", e));
    }
    if let Some(e) = new_password_problem(password, email, name) {
        out.push(("password", e));
    }
    if !confirm.is_empty() && confirm != password {
        out.push(("confirm", "The passwords don't match.".into()));
    }
    out
}

pub(crate) fn new_password_problem(password: &str, email: &str, name: &str) -> Option<String> {
    (!password.is_empty()).then(|| check_password(password, email, name).err()).flatten()
}

/// Whether a new account's fields are all there and fine.
pub(crate) fn register_ready(name: &str, email: &str, password: &str, confirm: &str) -> bool {
    ![name.trim(), email.trim(), password, confirm].iter().any(|s| s.is_empty()) && register_problems(name, email, password, confirm).is_empty()
}

// ---- the token, kept encrypted ----

/// What is kept between starts: the hub, the session's token and the name
/// to show before the hub has answered.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub(crate) struct Saved {
    pub hub: String,
    pub token: String,
    pub name: String,
}

pub(crate) fn token_file(local: &Path) -> PathBuf {
    local.join(SETTINGS_FOLDER).join("account.bin")
}

/// The player's FasterMP key file, as the mod keeps it (`identity.key` in its
/// data folder). Only ever read here.
pub(crate) fn identity_file(local: &Path) -> PathBuf {
    local.join("larp").join("mods-data").join("sixm").join("identity.key")
}

pub(crate) fn save(file: &Path, s: &Saved) -> Result<(), String> {
    let plain = serde_json::to_vec(s).map_err(|e| e.to_string())?;
    let sealed = dpapi::protect(&plain)?;
    std::fs::create_dir_all(file.parent().ok_or("no folder")?).map_err(|e| e.to_string())?;
    crate::atomic(file, &sealed).map_err(|e| format!("{}: {e}", file.display()))
}

/// The saved session, if there is one this Windows user can open.
pub(crate) fn load(file: &Path) -> Option<Saved> {
    let sealed = crate::read(file, 64 * 1024).ok()?;
    serde_json::from_slice(&dpapi::unprotect(&sealed).ok()?).ok()
}

pub(crate) fn forget(file: &Path) {
    let _ = std::fs::remove_file(file);
}

/// Windows' Data Protection API: sealed for the current Windows user.
#[cfg(windows)]
mod dpapi {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData};

    /// Mixed in, so other programs' DPAPI blobs aren't taken for ours.
    const ENTROPY: &[u8] = b"GameRoo Launcher account v1";

    fn blob(b: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB { cbData: b.len() as u32, pbData: b.as_ptr() as *mut u8 }
    }

    /// The bytes Windows gave back, copied, and Windows' copy freed.
    fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        if out.pbData.is_null() {
            return Vec::new();
        }
        // SAFETY: Windows filled `out` with cbData bytes at pbData.
        let v = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec();
        // SAFETY: the buffer was allocated by Windows with LocalAlloc.
        unsafe { LocalFree(out.pbData as _) };
        v
    }

    pub(super) fn protect(plain: &[u8]) -> Result<Vec<u8>, String> {
        let (input, entropy) = (blob(plain), blob(ENTROPY));
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        // SAFETY: the blobs point at live buffers; out is written by Windows.
        let ok = unsafe { CryptProtectData(&input, std::ptr::null(), &entropy, std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out) };
        if ok == 0 {
            return Err(format!("Windows could not encrypt the session: {}", std::io::Error::last_os_error()));
        }
        Ok(take(out))
    }

    pub(super) fn unprotect(sealed: &[u8]) -> Result<Vec<u8>, String> {
        let (input, entropy) = (blob(sealed), blob(ENTROPY));
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        // SAFETY: as in protect.
        let ok = unsafe {
            CryptUnprotectData(&input, std::ptr::null_mut(), &entropy, std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        };
        if ok == 0 {
            return Err(format!("Windows could not open the saved session: {}", std::io::Error::last_os_error()));
        }
        Ok(take(out))
    }
}

#[cfg(not(windows))]
mod dpapi {
    pub(super) fn protect(_: &[u8]) -> Result<Vec<u8>, String> {
        Err("Keeping a session needs Windows.".into())
    }
    pub(super) fn unprotect(_: &[u8]) -> Result<Vec<u8>, String> {
        Err("Keeping a session needs Windows.".into())
    }
}

// ---- for the window: requests on threads, results as messages ----

/// What is being done.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Op {
    Check,
    SignIn,
    Register,
    SignOut,
    Rename,
    Password,
    /// Asking for a supporter payment page.
    Support,
}

/// The FasterMP key's link to the account.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum KeyLink {
    /// Not looked at yet.
    Unknown,
    /// No key on this PC yet (the mod makes one the first time it goes online).
    NoKey,
    Linking,
    Linked,
    Failed(String),
}

/// Who is signed in.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Who {
    SignedOut,
    /// A saved session, not confirmed by the hub yet (or it can't be reached).
    Saved(String),
    SignedIn(Me),
}

enum Msg {
    /// An op's end: what to say, or why it failed.
    Done(Op, Result<Option<(String, Me)>, ApiError>),
    Me(Result<Me, ApiError>),
    Key(KeyLink, Option<Me>),
    /// A supporter payment page's address.
    Checkout(Result<String, ApiError>),
}

/// A finished op, for the window: the op, and a note or the error.
pub(crate) struct Outcome {
    pub op: Op,
    pub result: Result<String, ApiError>,
}

pub(crate) struct Account {
    pub hub: String,
    file: PathBuf,
    key_file: PathBuf,
    token: Option<String>,
    pub who: Who,
    pub key: KeyLink,
    pub busy: Option<Op>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

impl Account {
    /// The account for `hub`: the saved session if it was given by this
    /// hub, checked in the background.
    pub fn new(hub: String, file: PathBuf, key_file: PathBuf) -> Account {
        let (tx, rx) = mpsc::channel();
        let saved = load(&file).filter(|s| s.hub == hub);
        let mut a = Account {
            hub,
            file,
            key_file,
            token: saved.as_ref().map(|s| s.token.clone()),
            who: saved.map_or(Who::SignedOut, |s| Who::Saved(s.name)),
            key: KeyLink::Unknown,
            busy: None,
            tx,
            rx,
        };
        a.check();
        a
    }

    /// The session's token, for the hub's other signed-in routes.
    pub fn token(&self) -> Option<String> {
        self.token.clone()
    }

    /// Signed in as a super admin (confirmed by the hub).
    pub fn super_admin(&self) -> bool {
        matches!(&self.who, Who::SignedIn(me) if me.super_admin)
    }

    /// The servers outside the channel the hub shows this signed-in account
    /// (an admin's): their keys, the well-formed ones.
    pub fn staff_servers(&self) -> Vec<String> {
        match &self.who {
            Who::SignedIn(me) => me.staff_servers.iter().filter(|k| super::format::valid_sha256(k)).take(super::live::MOST_STAFF).cloned().collect(),
            _ => Vec::new(),
        }
    }

    /// May publish maps (a map maker or above).
    pub fn publishes_maps(&self) -> bool {
        matches!(&self.who, Who::SignedIn(me) if me.publishes_maps || me.super_admin)
    }

    pub fn name(&self) -> Option<&str> {
        match &self.who {
            Who::SignedOut => None,
            Who::Saved(n) => Some(n),
            Who::SignedIn(me) => Some(&me.display_name),
        }
    }

    /// Asks the hub who the saved session is (and links the key if needed).
    pub fn check(&mut self) {
        let Some(token) = self.token.clone() else { return };
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(Op::Check);
        let (tx, hub) = (self.tx.clone(), self.hub.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Me(me(&hub, &token)));
        });
    }

    fn run(&mut self, op: Op, f: impl FnOnce(&str, Option<&str>) -> Result<Option<(String, Me)>, ApiError> + Send + 'static) {
        if self.busy.is_some_and(|b| b != Op::Check) {
            return;
        }
        self.busy = Some(op);
        let (tx, hub, token) = (self.tx.clone(), self.hub.clone(), self.token.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Done(op, f(&hub, token.as_deref())));
        });
    }

    pub fn sign_in(&mut self, who: String, password: String) {
        self.run(Op::SignIn, move |hub, _| login(hub, &who, &password).map(Some));
    }

    pub fn register(&mut self, name: String, email: String, password: String) {
        self.run(Op::Register, move |hub, _| register(hub, &name, &email, &password).map(Some));
    }

    /// Signs out here at once; the hub is told in the background. This PC's
    /// FasterMP key is unlinked first, so whoever plays here next is a guest on
    /// the servers, not this account.
    pub fn sign_out(&mut self) {
        let token = self.token.take();
        forget(&self.file);
        self.who = Who::SignedOut;
        self.key = KeyLink::Unknown;
        if let Some(t) = token {
            let (hub, key_file) = (self.hub.clone(), self.key_file.clone());
            std::thread::spawn(move || {
                if let Ok(Some(id)) = Identity::load(&key_file) {
                    let _ = unlink_key(&hub, &t, &id.public_hex());
                }
                let _ = logout(&hub, &t);
            });
        }
        let _ = self.tx.send(Msg::Done(Op::SignOut, Ok(None)));
    }

    pub fn rename(&mut self, name: String) {
        self.run(Op::Rename, move |hub, token| {
            let me = rename(hub, token.unwrap_or_default(), &name)?;
            Ok(Some((String::new(), me)))
        });
    }

    pub fn change_password(&mut self, current: String, new: String) {
        self.run(Op::Password, move |hub, token| change_password(hub, token.unwrap_or_default(), &current, &new).map(|()| None));
    }

    /// Asks for the page where `quantity` supporter payments are paid. Its
    /// outcome's note is the page's address.
    pub fn support(&mut self, quantity: u32) {
        let Some(token) = self.token.clone() else { return };
        if self.busy.is_some_and(|b| b != Op::Check) {
            return;
        }
        self.busy = Some(Op::Support);
        let (tx, hub) = (self.tx.clone(), self.hub.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Checkout(checkout(&hub, &token, quantity)));
        });
    }

    /// Links the FasterMP key, if there is one and it isn't linked yet.
    fn link(&mut self, me: &Me) {
        let Some(token) = self.token.clone() else { return };
        if matches!(self.key, KeyLink::Linking) {
            return;
        }
        self.key = KeyLink::Linking;
        let (tx, hub, key_file, me) = (self.tx.clone(), self.hub.clone(), self.key_file.clone(), me.clone());
        std::thread::spawn(move || {
            // Read only; a key that is missing or can't be read is passed over quietly.
            let Ok(Some(id)) = Identity::load(&key_file) else {
                let _ = tx.send(Msg::Key(KeyLink::NoKey, None));
                return;
            };
            if me.linked_keys.iter().any(|k| k.key == id.public_hex()) {
                let _ = tx.send(Msg::Key(KeyLink::Linked, None));
                return;
            }
            let msg = match link_key(&hub, &token, me.id, &id) {
                Ok(me) => Msg::Key(KeyLink::Linked, Some(me)),
                Err(e) if e.signed_out() => Msg::Me(Err(e)),
                Err(e) => Msg::Key(KeyLink::Failed(e.message), None),
            };
            let _ = tx.send(msg);
        });
    }

    /// Tries the key link again (after a failure).
    pub fn retry_link(&mut self) {
        if let Who::SignedIn(me) = self.who.clone() {
            self.link(&me);
        }
    }

    /// The session is over: forgotten.
    fn ended(&mut self) {
        self.token = None;
        forget(&self.file);
        self.who = Who::SignedOut;
        self.key = KeyLink::Unknown;
    }

    fn signed_in(&mut self, token: String, me: Me) -> Result<(), String> {
        let saved = Saved { hub: self.hub.clone(), token: token.clone(), name: me.display_name.clone() };
        let kept = save(&self.file, &saved);
        self.token = Some(token);
        self.who = Who::SignedIn(me.clone());
        self.key = KeyLink::Unknown;
        self.link(&me);
        kept
    }

    /// Takes in what the threads said.
    pub fn poll(&mut self) -> Vec<Outcome> {
        let mut out = Vec::new();
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Me(r) => {
                    if self.busy == Some(Op::Check) {
                        self.busy = None;
                    }
                    match r {
                        Ok(me) => {
                            if self.token.is_some() {
                                self.remember_name(&me);
                                self.who = Who::SignedIn(me.clone());
                                self.link(&me);
                            }
                        }
                        Err(e) if e.signed_out() && self.token.is_some() => {
                            self.ended();
                            out.push(Outcome { op: Op::Check, result: Err(ApiError { message: "Your GameRoo session ended: sign in again.".into(), ..e }) });
                        }
                        // Offline: the saved name stays.
                        Err(_) => {}
                    }
                }
                Msg::Checkout(r) => {
                    if self.busy == Some(Op::Support) {
                        self.busy = None;
                    }
                    if r.as_ref().is_err_and(|e| e.signed_out()) {
                        self.ended();
                    }
                    out.push(Outcome { op: Op::Support, result: r });
                }
                Msg::Key(k, me) => {
                    self.key = k;
                    if let Some(me) = me
                        && matches!(self.who, Who::SignedIn(_))
                    {
                        self.who = Who::SignedIn(me);
                    }
                }
                Msg::Done(op, r) => {
                    if self.busy == Some(op) {
                        self.busy = None;
                    }
                    let result = match (op, r) {
                        (Op::SignIn | Op::Register, Ok(Some((token, me)))) => {
                            let name = me.display_name.clone();
                            match self.signed_in(token, me) {
                                Ok(()) if op == Op::Register => Ok(format!("Account made: signed in as {name}.")),
                                Ok(()) => Ok(format!("Signed in as {name}.")),
                                Err(e) => Ok(format!("Signed in as {name}, but the session can't be kept for next time ({e}).")),
                            }
                        }
                        (Op::Rename, Ok(Some((_, me)))) => {
                            let said = format!("Your display name is now {}.", me.display_name);
                            self.remember_name(&me);
                            self.who = Who::SignedIn(me);
                            Ok(said)
                        }
                        (Op::Password, Ok(_)) => Ok("Password changed; your other devices are signed out.".into()),
                        (Op::SignOut, Ok(_)) => Ok("Signed out.".into()),
                        (_, Ok(_)) => Ok(String::new()),
                        (_, Err(e)) => {
                            // Not a wrong current password (403): the session itself.
                            if e.signed_out() && matches!(op, Op::Rename | Op::Password) {
                                self.ended();
                            }
                            Err(e)
                        }
                    };
                    out.push(Outcome { op, result });
                }
            }
        }
        out
    }

    /// Keeps the saved name up to date (shown before the hub answers).
    fn remember_name(&self, me: &Me) {
        if let (Some(token), Some(saved)) = (&self.token, load(&self.file))
            && saved.name != me.display_name
        {
            let _ = save(&self.file, &Saved { hub: self.hub.clone(), token: token.clone(), name: me.display_name.clone() });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn a_price_is_said_plainly() {
        let o = Offer { price_cents: 500, currency: "usd".into(), tiers: 1, credits: 5000, max_quantity: 100 };
        assert_eq!((o.price(1), o.price(3)), ("$5 USD".to_owned(), "$15 USD".to_owned()));
        assert_eq!(Offer { price_cents: 750, currency: "eur".into(), ..o }.price(1), "7.50 EUR");
    }

    #[test]
    fn the_forms_check_what_the_hub_checks() {
        assert!(register_problems("", "", "", "").is_empty(), "nothing typed, nothing said");
        let fields = |p: Vec<(&'static str, String)>| p.into_iter().map(|(f, _)| f).collect::<Vec<_>>();
        assert_eq!(fields(register_problems("ab", "nope", "short", "other")), ["display_name", "email", "password", "confirm"]);
        assert_eq!(fields(register_problems("Admin", "a@example.com", "a@example.com", "a@example.com")), ["display_name", "password"]);
        assert!(register_ready("Roo Racer", "roo@example.com", "correct horse battery", "correct horse battery"));
        assert!(!register_ready("Roo Racer", "roo@example.com", "correct horse battery", ""));
        assert!(!register_ready("Roo Racer", "", "correct horse battery", "correct horse battery"));
        assert_eq!(new_password_problem("", "", ""), None);
        assert!(new_password_problem("1234567890", "", "").is_some());
    }

    #[cfg(windows)]
    #[test]
    fn the_token_is_kept_encrypted() {
        let t = tempfile::tempdir().unwrap();
        let file = token_file(t.path());
        assert_eq!(load(&file), None);
        let s = Saved { hub: "http://127.0.0.1:8080".into(), token: "tok_ABCdef0123456789-_tok".into(), name: "Roo".into() };
        save(&file, &s).unwrap();
        let bytes = std::fs::read(&file).unwrap();
        assert!(!bytes.windows(s.token.len()).any(|w| w == s.token.as_bytes()), "the token in the clear");
        assert_eq!(load(&file), Some(s.clone()));
        // Changed bytes don't open.
        let mut bad = bytes.clone();
        let last = bad.len() - 1;
        bad[last] ^= 1;
        std::fs::write(&file, &bad).unwrap();
        assert_eq!(load(&file), None);
        assert!(dpapi::unprotect(&bytes).is_ok(), "the untouched bytes still open");
        forget(&file);
        assert!(!file.exists());
    }

    fn test_hub(dir: &Path) -> String {
        let config = gameroo_hub::Config {
            bind: "127.0.0.1:0".into(),
            data_dir: dir.join("hub"),
            name: "GameRoo Test".into(),
            release_key: Identity::generate().unwrap().public_hex(),
            admin_token_sha256: gameroo_channel::sha256_hex(b"test"),
            trusted_proxy: None,
            extra_server_keys: Vec::new(),
            max_file_mib: 1,
            accounts: true,
            registration_open: true,
            source: None,
            community_webhook: None,
        supporter: None,
        email: None,
        addons: None,
        };
        format!("http://{}", gameroo_hub::serve::spawn(config).unwrap())
    }

    #[test]
    fn the_client_speaks_to_a_hub() {
        let t = tempfile::tempdir().unwrap();
        let hub = test_hub(t.path());
        let pw = "correct horse battery";
        let (token, me) = register(&hub, "Roo Racer", "Roo@example.com", pw).unwrap();
        assert_eq!((me.display_name.as_str(), me.email.as_str()), ("Roo Racer", "roo@example.com"));
        let e = register(&hub, "roo racer", "x@example.com", pw).unwrap_err();
        assert_eq!((e.status, e.field.as_deref()), (409, Some("display_name")));
        assert!(e.message.starts_with("That display name"));
        assert_eq!(login(&hub, "roo racer", "wrong password").unwrap_err().status, 401);
        let (second, _) = login(&hub, "ROO@example.com", pw).unwrap();
        assert_eq!(me_of(&hub, &second).id, me.id);
        assert_eq!(rename(&hub, &token, "Roo Two").unwrap().display_name, "Roo Two");
        assert_eq!((me.supporter_tiers, &me.supporter), (0, &None));
        assert_eq!(checkout(&hub, &token, 1).unwrap_err().status, 404, "this hub takes no payments");
        let id = Identity::generate().unwrap();
        let linked = link_key(&hub, &token, me.id, &id).unwrap();
        assert_eq!(linked.linked_keys[0].key, id.public_hex());
        // Signing out unlinks this PC's key: its player is a guest again.
        unlink_key(&hub, &token, &id.public_hex()).unwrap();
        assert!(me_of(&hub, &token).linked_keys.is_empty());
        link_key(&hub, &token, me.id, &id).unwrap();
        let e = change_password(&hub, &token, "not it at all", "a better passphrase").unwrap_err();
        assert_eq!((e.status, e.signed_out()), (403, false));
        change_password(&hub, &token, pw, "a better passphrase").unwrap();
        assert!(super::me(&hub, &second).unwrap_err().signed_out(), "other sessions end");
        logout(&hub, &token).unwrap();
        assert!(super::me(&hub, &token).unwrap_err().signed_out());
        assert_eq!(super::me("http://127.0.0.1:9", "x").unwrap_err().status, 0, "no hub there");
    }

    fn me_of(hub: &str, token: &str) -> Me {
        me(hub, token).unwrap()
    }

    /// Polls until `done` says so (or 20 s pass).
    fn wait(a: &mut Account, mut done: impl FnMut(&Account, &[Outcome]) -> bool) -> Vec<Outcome> {
        let start = Instant::now();
        let mut all = Vec::new();
        loop {
            all.extend(a.poll());
            if done(a, &all) || start.elapsed() > Duration::from_secs(20) {
                return all;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(windows)]
    #[test]
    fn the_window_signs_in_links_the_key_and_remembers() {
        let t = tempfile::tempdir().unwrap();
        let hub = test_hub(t.path());
        let local = t.path().join("local");
        let (file, key_file) = (token_file(&local), identity_file(&local));
        // A key as the mod makes it, in this test's own folder.
        let id = Identity::load_or_create(&key_file).unwrap();
        let mut a = Account::new(hub.clone(), file.clone(), key_file.clone());
        assert_eq!(a.who, Who::SignedOut);
        a.register("Wombat".into(), "wombat@example.com".into(), "correct horse battery".into());
        let said = wait(&mut a, |a, _| a.key == KeyLink::Linked);
        assert!(said.iter().any(|o| o.op == Op::Register && o.result.as_ref().is_ok_and(|s| s.contains("Wombat"))));
        let Who::SignedIn(me) = &a.who else { panic!("{:?}", a.who) };
        assert_eq!(me.linked_keys[0].key, id.public_hex());
        assert_eq!(load(&file).unwrap().name, "Wombat");

        // The next start: the saved session, checked.
        let mut again = Account::new(hub.clone(), file.clone(), key_file.clone());
        assert_eq!(again.who, Who::Saved("Wombat".into()));
        wait(&mut again, |a, _| a.key == KeyLink::Linked);
        assert!(matches!(again.who, Who::SignedIn(_)));
        // A session for another hub is not used there.
        let other = Account::new("http://127.0.0.1:9".into(), file.clone(), key_file.clone());
        assert_eq!(other.who, Who::SignedOut);

        // Signed out on the hub's side: forgotten at the next check.
        let token = load(&file).unwrap().token;
        logout(&hub, &token).unwrap();
        let mut ended = Account::new(hub.clone(), file.clone(), key_file.clone());
        let said = wait(&mut ended, |a, _| a.who == Who::SignedOut);
        assert!(said.iter().any(|o| o.result.as_ref().is_err_and(|e| e.signed_out())));
        assert!(!file.exists());

        // Signing in with no key on this PC: nothing to link, quietly.
        std::fs::remove_file(&key_file).unwrap();
        ended.sign_in("wombat".into(), "correct horse battery".into());
        wait(&mut ended, |a, _| a.key == KeyLink::NoKey);
        assert!(matches!(ended.who, Who::SignedIn(_)));
        assert!(!key_file.exists(), "the key is never made here");
        ended.sign_out();
        let said = wait(&mut ended, |_, o| o.iter().any(|o| o.op == Op::SignOut));
        assert_eq!(said.last().unwrap().result.as_deref(), Ok("Signed out."));
        assert!(!file.exists());
    }
}
