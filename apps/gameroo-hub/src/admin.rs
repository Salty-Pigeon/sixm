//! The super admins' page (`/admin`): the game servers that are online, with
//! a restart for each (`crate::orders`), and every account, its game progress,
//! disabling or enabling one, its role, and giving or taking credits. The page signs in with the account routes
//! (`/v1/auth/login`) and asks `/v1/staff/...` with that session; only an
//! account made a super admin (`gameroo-hub user promote <who>`) is answered.
//!
//! Super admins are also admins on every official server: the hub says so
//! when a game server looks a player up (`crate::game::lookup`).

use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{ConnectInfo, Path as UrlPath, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::accounts::{Fail, Role, User, now};
use crate::auth::{accounts, blocking, signed_in};
use crate::serve::{Class, Hub, error, reply};

/// The signed-in super admin; 401 or 403 otherwise.
pub(crate) async fn super_admin(hub: &Arc<Hub>, headers: &HeaderMap) -> Result<User, Response> {
    let (u, _) = signed_in(hub, headers).await?;
    if !u.super_admin {
        return Err(error(StatusCode::FORBIDDEN, "This account isn't a super admin."));
    }
    Ok(u)
}

/// `n` as a number from a profile, if it is one.
fn number(v: &Value, k: &str) -> Value {
    v.get(k).filter(|x| x.is_number()).cloned().unwrap_or(Value::Null)
}

/// `GET /v1/staff/users`: every account, newest last.
pub async fn users(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap) -> Response {
    if let Err(r) = accounts(&hub).and_then(|_| hub.admit(peer, &headers, Class::Read)) {
        return r;
    }
    if let Err(r) = super_admin(&hub, &headers).await {
        return r;
    }
    let all = blocking(&hub, |a| {
        a.db(|db| {
            let mut out = Vec::new();
            for u in db.list()? {
                let keys = db.keys(u.id)?;
                let profile = db.profile(u.id)?;
                let level = profile.as_ref().map_or(1, |p| crate::accounts::level_of(&p.data));
                let progress = profile.as_ref().map_or(Value::Null, |p| {
                    let v: Value = serde_json::from_str(&p.data).unwrap_or_default();
                    json!({
                        "level": number(&v, "level"),
                        "xp": number(&v, "xp"),
                        "credits": number(&v, "credits"),
                        "games": number(&v, "games"),
                        "wins": number(&v, "wins"),
                        "updated": p.updated,
                    })
                });
                out.push(json!({
                    "id": u.id,
                    "display_name": u.display_name,
                    "email": u.email,
                    "created": u.created,
                    "last_seen": db.last_seen(u.id)?,
                    "disabled": u.disabled,
                    "super_admin": u.super_admin,
                    "role": u.role,
                    "tier": crate::accounts::tier(level, u.extra_tiers()),
                    "tier_bonus": u.tier_bonus,
                    "supporter_tiers": u.supporter_tiers,
                    "keys": keys.len(),
                    "progress": progress,
                }));
            }
            Ok(out)
        })
    })
    .await;
    match all {
        Ok(list) => {
            let mut r = reply(StatusCode::OK, json!({ "now": now(), "users": list }));
            r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            r
        }
        Err(r) => r,
    }
}

#[derive(Deserialize)]
struct SetDisabled {
    disabled: bool,
}

/// `POST /v1/staff/users/<id>/disabled {disabled}`: disables (ending its
/// sessions) or enables an account. Not one's own, nor another super admin's.
pub async fn set_disabled(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, UrlPath(id): UrlPath<i64>, body: Bytes) -> Response {
    if let Err(r) = accounts(&hub).and_then(|_| hub.admit(peer, &headers, Class::Auth)) {
        return r;
    }
    let me = match super_admin(&hub, &headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Ok(want) = serde_json::from_slice::<SetDisabled>(&body) else { return error(StatusCode::BAD_REQUEST, "the body is {\"disabled\": true|false}") };
    let done = blocking(&hub, move |a| {
        a.db(|db| {
            let u = db.user(id)?.ok_or_else(|| Fail::new(404, None, "no such account"))?;
            if u.id == me.id || u.super_admin {
                return Err(Fail::new(403, None, "A super admin's account can't be disabled here."));
            }
            db.set_disabled(u.id, want.disabled, now())?;
            println!("account {}: {} by super admin {}", u.id, if want.disabled { "disabled" } else { "enabled" }, me.id);
            Ok(())
        })
    })
    .await;
    match done {
        Ok(()) => reply(StatusCode::OK, json!({ "ok": true })),
        Err(r) => r,
    }
}

#[derive(Deserialize)]
struct SetRole {
    role: String,
}

/// `POST /v1/staff/users/<id>/role {role}`: player, mapper, admin or
/// super_admin. Not one's own (so the last super admin can't lock everyone out).
pub async fn set_role(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, UrlPath(id): UrlPath<i64>, body: Bytes) -> Response {
    if let Err(r) = accounts(&hub).and_then(|_| hub.admit(peer, &headers, Class::Auth)) {
        return r;
    }
    let me = match super_admin(&hub, &headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Some(role) = serde_json::from_slice::<SetRole>(&body).ok().and_then(|b| Role::parse(&b.role)) else {
        return error(StatusCode::BAD_REQUEST, "the body is {\"role\": \"player\"|\"mapper\"|\"admin\"|\"super_admin\"}");
    };
    let done = blocking(&hub, move |a| {
        a.db(|db| {
            let u = db.user(id)?.ok_or_else(|| Fail::new(404, None, "no such account"))?;
            if u.id == me.id {
                return Err(Fail::new(403, None, "You can't change your own role here."));
            }
            db.set_role(u.id, role, now())?;
            println!("account {}: role {} (was {}) by super admin {}", u.id, role.name(), u.role.name(), me.id);
            Ok(())
        })
    })
    .await;
    match done {
        Ok(()) => reply(StatusCode::OK, json!({ "ok": true })),
        Err(r) => r,
    }
}

#[derive(Deserialize)]
struct AddCredits {
    add: i64,
}

/// `POST /v1/staff/users/<id>/credits {add}`: gives (or, negative, takes)
/// credits. The account's progress gets a new version, so a game server
/// with the player online loads it again instead of writing over it.
pub async fn add_credits(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, UrlPath(id): UrlPath<i64>, body: Bytes) -> Response {
    if let Err(r) = accounts(&hub).and_then(|_| hub.admit(peer, &headers, Class::Auth)) {
        return r;
    }
    let me = match super_admin(&hub, &headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Ok(want) = serde_json::from_slice::<AddCredits>(&body) else { return error(StatusCode::BAD_REQUEST, "the body is {\"add\": n}") };
    if want.add == 0 || want.add.abs() > 10_000_000 {
        return error(StatusCode::BAD_REQUEST, "give or take between 1 and 10,000,000 credits");
    }
    let done = blocking(&hub, move |a| {
        a.db(|db| {
            let u = db.user(id)?.ok_or_else(|| Fail::new(404, None, "no such account"))?;
            let credits = db.add_credits(u.id, want.add, now())?;
            println!("account {}: {:+} credits (now {credits}) by super admin {}", u.id, want.add, me.id);
            Ok(credits)
        })
    })
    .await;
    match done {
        Ok(credits) => reply(StatusCode::OK, json!({ "ok": true, "credits": credits })),
        Err(r) => r,
    }
}

#[derive(Deserialize)]
struct SetTierBonus {
    bonus: u32,
}

/// `POST /v1/staff/users/<id>/tier-bonus {bonus}`: the tiers given to an
/// account on top of the ones its level earns (0 takes them back).
pub async fn set_tier_bonus(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, UrlPath(id): UrlPath<i64>, body: Bytes) -> Response {
    if let Err(r) = accounts(&hub).and_then(|_| hub.admit(peer, &headers, Class::Auth)) {
        return r;
    }
    let me = match super_admin(&hub, &headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Ok(want) = serde_json::from_slice::<SetTierBonus>(&body) else { return error(StatusCode::BAD_REQUEST, "the body is {\"bonus\": n}") };
    let done = blocking(&hub, move |a| {
        a.db(|db| {
            let u = db.user(id)?.ok_or_else(|| Fail::new(404, None, "no such account"))?;
            db.set_tier_bonus(u.id, want.bonus, now())?;
            println!("account {}: tier bonus {} (was {}) by super admin {}", u.id, want.bonus, u.tier_bonus, me.id);
            Ok(crate::accounts::tier(db.level(u.id)?, want.bonus + u.supporter_tiers))
        })
    })
    .await;
    match done {
        Ok(tier) => reply(StatusCode::OK, json!({ "ok": true, "tier": tier, "tier_bonus": want.bonus })),
        Err(r) => r,
    }
}

/// `GET /admin` and `GET /admin.js`: the page, script kept out of the HTML so
/// the page's policy allows no inline script.
pub async fn page() -> Response {
    secured(axum::response::Html(PAGE).into_response())
}

pub async fn script() -> Response {
    let mut r = secured(SCRIPT.into_response());
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/javascript; charset=utf-8"));
    r
}

fn secured(mut r: Response) -> Response {
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; connect-src 'self'; img-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert("x-robots-tag", HeaderValue::from_static("noindex"));
    r
}

const PAGE: &str = r#"<!DOCTYPE html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<meta name="robots" content="noindex"><title>GameRoo admin</title>
<style>
*{box-sizing:border-box;border-radius:0}
body{margin:0;background:#0b0b0c;color:#e8e8e8;font-family:Bahnschrift,'DIN Alternate','Arial Narrow',sans-serif;font-stretch:condensed}
main{max-width:1180px;margin:0 auto;padding:36px 20px}
h1{margin:0;font-size:40px;letter-spacing:1px;text-transform:uppercase;color:#f5c518}
header{display:flex;justify-content:space-between;align-items:center;gap:16px;margin-bottom:24px}
p,.muted{color:#a8a8a8}
form{display:grid;gap:10px;max-width:360px}
label{font-size:13px;text-transform:uppercase;letter-spacing:1px;color:#a8a8a8}
input{width:100%;padding:10px 12px;background:#151517;border:1px solid #333;color:#e8e8e8;font:inherit;font-size:16px}
input:focus{outline:none;border-color:#f5c518}
button{padding:10px 18px;background:#f5c518;color:#0b0b0c;border:0;font:inherit;font-weight:700;font-size:15px;text-transform:uppercase;letter-spacing:1px;cursor:pointer}
button:hover{background:#ffd84d}
button.ghost{background:transparent;color:#e8e8e8;border:1px solid #444}
button.ghost:hover{border-color:#f5c518}
button:disabled{opacity:.5;cursor:default}
.bad{color:#ff6b6b}
.bar{display:flex;gap:12px;align-items:center;margin-bottom:12px;flex-wrap:wrap}
.bar input{max-width:320px}
table{width:100%;border-collapse:collapse;font-size:15px}
th{text-align:left;font-size:12px;text-transform:uppercase;letter-spacing:1px;color:#a8a8a8;border-bottom:2px solid #f5c518;padding:8px}
td{padding:8px;border-bottom:1px solid #222;vertical-align:top}
tr.off td{color:#6c6c6c}
.tag{display:inline-block;font-size:11px;padding:1px 6px;margin-left:6px;background:#f5c518;color:#0b0b0c;text-transform:uppercase;letter-spacing:1px}
.tag.off{background:#444;color:#ccc}
.num{text-align:right;font-variant-numeric:tabular-nums}
select{padding:5px 8px;background:#151517;border:1px solid #333;color:#e8e8e8;font:inherit;font-size:14px}
select:focus{outline:none;border-color:#f5c518}
button.small{padding:3px 8px;font-size:12px;margin-left:6px}
.legend{font-size:13px;margin:0 0 14px}
h2{margin:36px 0 10px;font-size:24px;letter-spacing:1px;text-transform:uppercase;color:#f5c518}
h2.first{margin-top:8px}
td.acts{white-space:nowrap;text-align:right}
td.acts button{margin-left:6px}
.modes label{display:inline-flex;gap:4px;align-items:center;margin-right:10px;text-transform:none;letter-spacing:0;font-size:14px;color:#e8e8e8;white-space:nowrap}
.modes input{width:auto}
.score{font-weight:700}
.up{color:#7bd88f}.down{color:#ff6b6b}
.desc{color:#a8a8a8;font-size:13px;margin-top:2px;white-space:pre-wrap}
</style></head><body><main>
<header><h1>GameRoo admin</h1><div id="who" class="muted"></div></header>
<section id="signin" hidden>
<p>Sign in with a super admin's GameRoo account.</p>
<form id="form"><div><label for="login">Email or display name</label><input id="login" autocomplete="username" required></div>
<div><label for="password">Password</label><input id="password" type="password" autocomplete="current-password" required></div>
<button id="go" type="submit">Sign in</button><div id="err" class="bad"></div></form>
</section>
<section id="list" hidden>
<div class="bar"><input id="filter" placeholder="Filter by name or email"><span id="count" class="muted"></span><button id="refresh" class="ghost" type="button">Refresh</button><button id="out" class="ghost" type="button">Sign out</button></div>
<div id="lerr" class="bad"></div>
<h2 class="first">Servers</h2>
<p class="legend muted">The game servers. <b>Restart</b> tells the players, counts 30 seconds down and starts the server again; their games reconnect by themselves. <b>Stop</b> turns a server off until <b>Start</b>. <b>Roll back</b> puts the GameRoo gamemode before this one back and restarts; the servers of the launcher's list go back together. <b>Version</b> is what the server says of itself: its SixM build and its GameRoo gamemode. Stop, Start and Roll back need the helper on the server's machine; an order is done within a few seconds.</p>
<div id="serr" class="bad"></div><div id="sok" class="muted"></div>
<table><thead><tr><th>Server</th><th>Address</th><th>Version</th><th class="num">Players</th><th class="num">Queue</th><th>Who is on</th><th></th></tr></thead><tbody id="srows"></tbody></table>
<p id="snone" class="muted" hidden>No server is online.</p>
<h2>Accounts</h2>
<p class="legend muted">Roles: <b>Player</b>. <b>Map maker</b> publishes maps from Forge. <b>Admin</b> also an admin on every official server. <b>Super admin</b> also this page. Credits given here reach a player in a game when their server next saves.</p>
<table><thead><tr><th>#</th><th>Name</th><th>Email</th><th>Role</th><th class="num">Level</th><th class="num">Tier</th><th class="num">Credits</th><th class="num">Games</th><th class="num">Wins</th><th class="num">PCs</th><th>Joined</th><th>Last seen</th><th></th></tr></thead><tbody id="rows"></tbody></table>
<h2>Community maps</h2>
<p class="legend muted">Maps players submitted from the launcher's Forge tab, best voted first. Players open them in Forge and vote there. Tick the gamemodes and press Publish to put one in those pools on the official servers (it shows on the launcher's Published list, where map makers can edit it).</p>
<div id="cerr" class="bad"></div>
<table><thead><tr><th>Map</th><th>By</th><th class="num">Score</th><th>Gamemodes</th><th>Submitted</th><th></th></tr></thead><tbody id="crows"></tbody></table>
<p id="cnone" class="muted" hidden>No community maps yet.</p>
</section>
<script src="/admin.js"></script>
</main></body></html>
"#;

const SCRIPT: &str = r#""use strict";
const $ = (id) => document.getElementById(id);
const KEY = "gameroo-admin-token";
let users = [];
let myId = null;
const MODES = [["tdm", "Team Deathmatch"], ["gg", "Gun Game"], ["mvb", "Trucks vs Bikes"], ["hp", "Hot Potato"], ["icm", "Ice Cream Man"], ["ttt", "TTT"], ["br", "Battle Royale"], ["ph", "Prop Hunt"]];
let community = [];
let published = {};
const ROLES = [["player", "Player"], ["mapper", "Map maker"], ["admin", "Admin"], ["super_admin", "Super admin"]];

function token() { return sessionStorage.getItem(KEY) || ""; }

async function api(method, path, body) {
  const headers = { "Accept": "application/json" };
  if (token()) headers["Authorization"] = "Bearer " + token();
  if (body !== undefined) headers["Content-Type"] = "application/json";
  const r = await fetch(path, { method, headers, body: body === undefined ? undefined : JSON.stringify(body), cache: "no-store" });
  let data = {};
  try { data = await r.json(); } catch (_) {}
  if (!r.ok) { const e = new Error(data.error || ("HTTP " + r.status)); e.status = r.status; throw e; }
  return data;
}

function show(signedIn) {
  $("signin").hidden = signedIn;
  $("list").hidden = !signedIn;
}

function when(t) {
  if (!t) return "never";
  const d = new Date(t * 1000);
  return d.toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric" });
}

function cell(tr, text, cls) {
  const td = document.createElement("td");
  td.textContent = text === null || text === undefined ? "-" : String(text);
  if (cls) td.className = cls;
  tr.appendChild(td);
  return td;
}

function tag(td, text, off) {
  const s = document.createElement("span");
  s.className = off ? "tag off" : "tag";
  s.textContent = text;
  td.appendChild(s);
}

function draw() {
  const f = $("filter").value.trim().toLowerCase();
  const rows = $("rows");
  rows.replaceChildren();
  const shown = users.filter((u) => !f || u.display_name.toLowerCase().includes(f) || u.email.toLowerCase().includes(f) || (u.role || "").includes(f));
  for (const u of shown) {
    const tr = document.createElement("tr");
    if (u.disabled) tr.className = "off";
    const p = u.progress || {};
    cell(tr, u.id);
    const name = cell(tr, u.display_name);
    if (u.disabled) tag(name, "disabled", true);
    cell(tr, u.email);
    const roleTd = cell(tr, "");
    if (u.id === myId) {
      roleTd.textContent = (ROLES.find((r) => r[0] === u.role) || ROLES[0])[1] + " (you)";
    } else {
      const sel = document.createElement("select");
      for (const [v, label] of ROLES) {
        const o = document.createElement("option");
        o.value = v; o.textContent = label;
        if (v === (u.role || "player")) o.selected = true;
        sel.appendChild(o);
      }
      sel.addEventListener("change", async () => {
        if (sel.value === "super_admin" && !confirm("Make " + u.display_name + " a super admin? They can change roles and credits here.")) { sel.value = u.role || "player"; return; }
        sel.disabled = true;
        try { await api("POST", "/v1/staff/users/" + u.id + "/role", { role: sel.value }); await load(); }
        catch (e) { $("lerr").textContent = e.message; sel.value = u.role || "player"; sel.disabled = false; }
      });
      roleTd.appendChild(sel);
    }
    cell(tr, p.level, "num");
    const tierTd = cell(tr, u.tier + (u.tier_bonus ? " (+" + u.tier_bonus + ")" : "") + (u.supporter_tiers ? " ($" + u.supporter_tiers + ")" : ""), "num");
    const bonus = document.createElement("button");
    bonus.type = "button";
    bonus.className = "ghost small";
    bonus.textContent = "±";
    bonus.title = "Tiers given on top of the ones the level earns (+n). Bought tiers show as ($n)";
    bonus.addEventListener("click", async () => {
      const text = prompt("Bonus tiers for " + u.display_name + " (0 takes them back):", String(u.tier_bonus || 0));
      if (text === null) return;
      const n = Number(text.trim());
      if (!Number.isInteger(n) || n < 0) { $("lerr").textContent = "Give a whole number of bonus tiers, 0 or more."; return; }
      bonus.disabled = true;
      try { await api("POST", "/v1/staff/users/" + u.id + "/tier-bonus", { bonus: n }); await load(); }
      catch (e) { $("lerr").textContent = e.message; bonus.disabled = false; }
    });
    tierTd.appendChild(bonus);
    const credTd = cell(tr, p.credits, "num");
    const give = document.createElement("button");
    give.type = "button";
    give.className = "ghost small";
    give.textContent = "±";
    give.title = "Give or take credits";
    give.addEventListener("click", async () => {
      const text = prompt("Credits to give " + u.display_name + " (a minus takes them away):", "100");
      if (text === null) return;
      const n = Number(text.trim().replace(/,/g, ""));
      if (!Number.isInteger(n) || n === 0) { $("lerr").textContent = "Give a whole number of credits, like 500 or -200."; return; }
      give.disabled = true;
      try { await api("POST", "/v1/staff/users/" + u.id + "/credits", { add: n }); await load(); }
      catch (e) { $("lerr").textContent = e.message; give.disabled = false; }
    });
    credTd.appendChild(give);
    cell(tr, p.games, "num");
    cell(tr, p.wins, "num");
    cell(tr, u.keys, "num");
    cell(tr, when(u.created));
    cell(tr, when(u.last_seen));
    const td = cell(tr, "");
    if (!u.super_admin) {
      const b = document.createElement("button");
      b.type = "button";
      b.className = "ghost";
      b.textContent = u.disabled ? "Enable" : "Disable";
      b.addEventListener("click", async () => {
        if (!u.disabled && !confirm("Disable " + u.display_name + "? They are signed out everywhere and can't sign in.")) return;
        b.disabled = true;
        try { await api("POST", "/v1/staff/users/" + u.id + "/disabled", { disabled: !u.disabled }); await load(); }
        catch (e) { $("lerr").textContent = e.message; b.disabled = false; }
      });
      td.appendChild(b);
    }
    rows.appendChild(tr);
  }
  $("count").textContent = shown.length + " of " + users.length + " account(s)";
}

function drawCommunity() {
  const rows = $("crows");
  rows.replaceChildren();
  $("cnone").hidden = community.length > 0;
  for (const m of community) {
    const tr = document.createElement("tr");
    const name = cell(tr, m.name);
    const pools = published[m.id];
    if (pools) tag(name, "published", false);
    const sub = document.createElement("div");
    sub.className = "desc";
    sub.textContent = (m.description ? m.description + "\n" : "") + m.id;
    name.appendChild(sub);
    cell(tr, m.by);
    const sc = cell(tr, "", "num");
    const total = document.createElement("span");
    total.className = "score";
    total.textContent = (m.up - m.down > 0 ? "+" : "") + (m.up - m.down);
    const ud = document.createElement("div");
    ud.className = "desc";
    ud.innerHTML = '<span class="up"></span> / <span class="down"></span>';
    ud.children[0].textContent = "▲ " + m.up;
    ud.children[1].textContent = "▼ " + m.down;
    sc.append(total, ud);
    const mt = cell(tr, "");
    mt.className = "modes";
    const want = new Set(pools || m.modes || []);
    const boxes = [];
    for (const [id, label] of MODES) {
      const l = document.createElement("label");
      const c = document.createElement("input");
      c.type = "checkbox"; c.value = id; c.checked = want.has(id);
      l.title = (m.modes || []).includes(id) ? "Suggested by " + m.by : "";
      l.append(c, document.createTextNode(label + ((m.modes || []).includes(id) ? " *" : "")));
      mt.appendChild(l);
      boxes.push(c);
    }
    cell(tr, when(m.submitted) + (m.updated > m.submitted ? " (updated " + when(m.updated) + ")" : ""));
    const act = cell(tr, "");
    const pub = document.createElement("button");
    pub.type = "button";
    pub.textContent = pools ? "Update" : "Publish";
    pub.title = "Put the map in the ticked gamemodes' pools";
    pub.addEventListener("click", async () => {
      const modes = boxes.filter((b) => b.checked).map((b) => b.value);
      if (!modes.length) { $("cerr").textContent = "Tick at least one gamemode for " + m.name + "."; return; }
      if (!confirm("Publish " + m.name + " into " + modes.length + " gamemode pool(s)? The official servers play it from their next map pull.")) return;
      pub.disabled = true;
      $("cerr").textContent = "";
      try {
        const rec = await api("GET", "/v1/community/" + encodeURIComponent(m.id));
        await api("PUT", "/v1/maps/" + encodeURIComponent(m.id), { modes, map: rec.map });
        await loadCommunity();
      } catch (e) { $("cerr").textContent = m.name + ": " + e.message; pub.disabled = false; }
    });
    const rm = document.createElement("button");
    rm.type = "button";
    rm.className = "ghost small";
    rm.textContent = "Remove";
    rm.title = "Take it off the community list (a published copy stays published)";
    rm.addEventListener("click", async () => {
      if (!confirm("Remove " + m.name + " by " + m.by + " from the community list? Its votes go too.")) return;
      rm.disabled = true;
      try { await api("DELETE", "/v1/community/" + encodeURIComponent(m.id)); await loadCommunity(); }
      catch (e) { $("cerr").textContent = e.message; rm.disabled = false; }
    });
    act.append(pub, rm);
    rows.appendChild(tr);
  }
}

// What a server said of itself, in a few words.
function versionOf(a, k) {
  const parts = [];
  if (a && a.build) parts.push("SixM " + a.build + (a.commit && a.commit !== "unknown" ? " (" + String(a.commit).slice(0, 7) + ")" : ""));
  const roo = (a && a.resources && a.resources.gameroo) || (k && k.gameroo && k.gameroo.current);
  if (roo) parts.push("GameRoo " + roo);
  if (a && !a.orders) parts.push("orders off");
  if (!a && !k) return "old server: update it";
  return parts.join(" · ") || "unknown";
}

// One button of a server's row: asks first, then sends the order.
function orderButton(act, s, word, label, cls, ask, done) {
  const b = document.createElement("button");
  b.type = "button";
  if (cls) b.className = cls;
  b.textContent = label;
  b.addEventListener("click", async () => {
    if (ask && !confirm(ask)) return;
    b.disabled = true;
    $("serr").textContent = ""; $("sok").textContent = "";
    try {
      await api("POST", "/v1/staff/servers/" + encodeURIComponent(s.key) + "/order", { order: word });
      $("sok").textContent = s.name + ": " + done;
      setTimeout(loadServers, 6000);
    } catch (e) { $("serr").textContent = s.name + ": " + e.message; }
    finally { b.disabled = false; }
  });
  act.appendChild(b);
  return b;
}

// The rows: every server online, and every one a helper answers for (so a
// stopped server is still here, to start).
function drawServers(list, about, keepers) {
  const rows = $("srows");
  rows.replaceChildren();
  const all = list.map((s) => ({ ...s, key: String(s.key).toLowerCase(), online: true }));
  for (const key of Object.keys(keepers || {})) {
    if (!all.some((s) => s.key === key)) all.push({ key, name: keepers[key].title || keepers[key].name || key.slice(0, 8), online: false });
  }
  all.sort((x, y) => String(x.name).localeCompare(String(y.name)));
  $("snone").hidden = all.length > 0;
  const nameOf = (key) => { const s = all.find((x) => x.key === key); return s ? s.name : key.slice(0, 8); };
  for (const s of all) {
    const tr = document.createElement("tr");
    const a = about ? about[s.key] : null;
    const k = keepers ? keepers[s.key] : null;
    const running = k ? k.running : s.online;
    const name = cell(tr, s.name);
    if (!running) tag(name, "stopped", true);
    else if (!s.online) tag(name, "starting", true);
    cell(tr, s.join || s.address || "");
    const v = cell(tr, about ? versionOf(a, k) : "");
    if (a && a.resources) v.title = Object.keys(a.resources).sort().map((n) => n + " " + a.resources[n]).join("\n");
    const players = Array.isArray(s.players) ? s.players : [];
    cell(tr, s.online ? players.length + (s.max_players ? " / " + s.max_players : "") : "", "num");
    cell(tr, s.online ? s.queued || 0 : "", "num");
    cell(tr, s.online ? players.join(", ") || "nobody" : "");
    const act = cell(tr, "", "acts");
    const back = k && k.gameroo && k.gameroo.previous;
    if (back) {
      const others = (k.with || []).map(nameOf);
      const who = [s.name].concat(others).join(" and ");
      orderButton(act, s, "rollback_gameroo", "Roll back to " + back, "ghost small",
        "Put GameRoo " + back + " back on " + who + "? " + (others.length ? "They go back together. Each" : "It") + " restarts at once: everyone on is disconnected for a moment. Players' progress is kept.",
        "GameRoo " + back + " is going back on " + who + ". It takes a few seconds.");
    }
    if (running) {
      const b = orderButton(act, s, "restart", "Restart", "", "Restart " + s.name + "? Its players are told, it counts 30 seconds down, and their games reconnect by themselves.", "restart ordered. The server has it within a few seconds.");
      if (!s.online || (about && !(a && a.orders))) { b.disabled = true; b.title = "This server takes no orders from the hub."; }
    }
    if (k && running) orderButton(act, s, "stop", "Stop", "ghost", "Stop " + s.name + "? Everyone on it is disconnected, and it stays off until it is started here.", "stop ordered. It is off within a few seconds.");
    if (k && !running) orderButton(act, s, "start", "Start", "", null, "start ordered. It is on the list within half a minute.");
    rows.appendChild(tr);
  }
}

async function loadServers() {
  if (!token() || $("list").hidden) return;
  try {
    const [live, said] = await Promise.all([api("GET", "/v1/servers"), api("GET", "/v1/staff/servers").catch(() => null)]);
    drawServers(live.servers || [], said ? said.servers || {} : null, said ? said.keepers || {} : null);
  }
  catch (e) { $("serr").textContent = e.message; }
}
setInterval(loadServers, 10000);

async function loadCommunity() {
  $("cerr").textContent = "";
  try {
    const data = await api("GET", "/v1/community");
    community = data.maps || [];
    published = data.published || {};
    drawCommunity();
  } catch (e) { $("cerr").textContent = e.message; }
}

async function load() {
  $("lerr").textContent = "";
  try {
    const me = await api("GET", "/v1/me");
    if (!me.super_admin) { await signOut(); $("err").textContent = "This account isn't a super admin."; return; }
    myId = me.id;
    $("who").textContent = "Signed in as " + me.display_name;
    const data = await api("GET", "/v1/staff/users");
    users = data.users || [];
    show(true);
    draw();
    loadServers();
    loadCommunity();
  } catch (e) {
    if (e.status === 401 || e.status === 403) { await signOut(); $("err").textContent = e.status === 403 ? e.message : ""; }
    else { $("lerr").textContent = e.message; }
  }
}

async function signOut() {
  if (token()) { try { await api("POST", "/v1/auth/logout"); } catch (_) {} }
  sessionStorage.removeItem(KEY);
  users = [];
  $("rows").replaceChildren();
  $("srows").replaceChildren();
  $("crows").replaceChildren();
  $("who").textContent = "";
  show(false);
}

$("form").addEventListener("submit", async (ev) => {
  ev.preventDefault();
  $("err").textContent = "";
  $("go").disabled = true;
  try {
    const r = await api("POST", "/v1/auth/login", { login: $("login").value, password: $("password").value, label: "Hub admin page" });
    sessionStorage.setItem(KEY, r.token);
    $("password").value = "";
    await load();
  } catch (e) { $("err").textContent = e.message; }
  finally { $("go").disabled = false; }
});
$("filter").addEventListener("input", draw);
$("refresh").addEventListener("click", load);
$("out").addEventListener("click", signOut);

if (token()) load(); else show(false);
"#;
