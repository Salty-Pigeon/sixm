//! Community maps: Forge maps players submit from the launcher, for everyone
//! to look at (in Forge) and vote up or down. A super admin publishes the
//! good ones into gamemodes' pools from the admin page (`crate::maps`).
//!
//! The list and the votes are in the accounts database; each map is
//! `data_dir/community/<id>.json` (`{ id, name, by, description, modes,
//! updated, map }`). Reading is public; submitting and voting need an
//! account.
//!
//!   GET    /v1/community             the list (with your votes, signed in)
//!   GET    /v1/community/{id}        one map
//!   PUT    /v1/community/{id}        submit or update your own {map, description, modes}
//!   DELETE /v1/community/{id}        withdraw yours (a super admin: any)
//!   POST   /v1/community/{id}/vote   {vote: 1 | -1 | 0}, not on your own

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, Path as UrlPath, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::accounts::{Fail, now};
use crate::auth::{accounts, blocking, signed_in};
use crate::maps::{MAX_BODY, MAX_MAP, check_map, valid_id, valid_mode};
use crate::serve::{Class, Hub, error, read_body, reply, write_atomic};

/// The most maps one account may have submitted at a time (a super admin: any).
pub const MAX_PER_PLAYER: u64 = 10;
/// The most community maps kept in all.
pub const MAX_COMMUNITY: usize = 1000;
pub const MAX_DESCRIPTION: usize = 300;

pub struct Community {
    dir: PathBuf,
    lock: tokio::sync::Mutex<()>,
}

impl Community {
    pub fn open(data_dir: &Path) -> Result<Community, String> {
        let dir = data_dir.join("community");
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        Ok(Community { dir, lock: tokio::sync::Mutex::new(()) })
    }

    fn file(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    pub fn read(&self, id: &str) -> Option<Vec<u8>> {
        valid_id(id).then(|| std::fs::read(self.file(id)).ok()).flatten()
    }

    fn write(&self, id: &str, bytes: &[u8]) -> std::io::Result<()> {
        write_atomic(&self.file(id), bytes)
    }

    fn remove(&self, id: &str) {
        let _ = std::fs::remove_file(self.file(id));
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// A description: one line or a few, printable, at most [`MAX_DESCRIPTION`] characters.
pub fn clean_description(s: &str) -> String {
    let s: String = s.chars().map(|c| if c == '\n' { '\n' } else if c.is_control() { ' ' } else { c }).collect();
    s.trim().chars().take(MAX_DESCRIPTION).collect()
}

/// Suggested gamemodes: may be none; deduplicated; valid ids only.
pub fn clean_suggested(modes: &[String]) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for m in modes {
        let m = m.trim().to_ascii_lowercase();
        if !valid_mode(&m) {
            return Err(format!("\"{m}\" isn't a gamemode id"));
        }
        if !out.contains(&m) {
            out.push(m);
        }
    }
    if out.len() > crate::maps::MAX_MODES {
        return Err("too many gamemodes".into());
    }
    Ok(out)
}

/// What the webhook is sent for a new map: a Discord message with one embed.
/// Nothing in it can ping anyone.
pub fn announcement(name: &str, by: &str, description: &str, modes: &[String]) -> Value {
    let mut fields = vec![json!({ "name": "By", "value": by, "inline": true })];
    if !modes.is_empty() {
        fields.push(json!({ "name": "Suggested for", "value": modes.join(", "), "inline": true }));
    }
    let mut embed = json!({
        "title": format!("New community map: {name}"),
        "color": 0x00f1_c40f,
        "fields": fields,
        "footer": { "text": "Try it and vote in the launcher's Forge tab, under Community." },
    });
    if !description.is_empty() {
        embed["description"] = json!(description);
    }
    json!({ "allowed_mentions": { "parse": [] }, "embeds": [embed] })
}

/// Sends `body` to the webhook. The address is a secret, so errors leave it out.
fn announce(url: &str, body: &str) -> Result<(), String> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(std::time::Duration::from_secs(10))).http_status_as_error(false).build().into();
    match agent.post(url).header("Content-Type", "application/json").send(body.as_bytes()) {
        Ok(r) if r.status().is_success() => Ok(()),
        Ok(r) => Err(format!("answered {}", r.status())),
        Err(ureq::Error::Timeout(_)) => Err("timed out".into()),
        Err(_) => Err("could not be reached".into()),
    }
}

fn community(hub: &Hub) -> Result<&Community, Response> {
    hub.community.as_ref().ok_or_else(|| error(StatusCode::NOT_FOUND, "community maps are off on this hub"))
}

/// `GET /v1/community`: every community map, with the signed-in account's
/// votes (`me`: its id, or null).
pub async fn list(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap) -> Response {
    if let Err(r) = accounts(&hub).and_then(|_| hub.admit(peer, &headers, Class::Read)) {
        return r;
    }
    let viewer = if headers.contains_key(header::AUTHORIZATION) { signed_in(&hub, &headers).await.ok().map(|(u, _)| u.id) } else { None };
    match blocking(&hub, move |a| a.db(|db| db.community(viewer))).await {
        Ok(mut list) => {
            // Best first: score, then the most votes, then the newest.
            list.sort_by(|a, b| {
                let score = |m: &crate::accounts::CommunityMap| m.up as i64 - m.down as i64;
                score(b).cmp(&score(a)).then((b.up + b.down).cmp(&(a.up + a.down))).then(b.submitted.cmp(&a.submitted))
            });
            // Which are already in gamemodes' pools, and which.
            let published: serde_json::Map<String, Value> = hub
                .maps
                .as_ref()
                .map(|m| m.index().into_iter().map(|(id, e)| (id, json!(e.modes))).collect())
                .unwrap_or_default();
            let mut r = reply(StatusCode::OK, json!({ "maps": list, "me": viewer, "published": published }));
            r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            r
        }
        Err(r) => r,
    }
}

/// `GET /v1/community/{id}`: the map, as submitted.
pub async fn get(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, UrlPath(id): UrlPath<String>) -> Response {
    if let Err(r) = hub.admit(peer, &headers, Class::Read) {
        return r;
    }
    let c = match community(&hub) {
        Ok(c) => c,
        Err(r) => return r,
    };
    match c.read(&id) {
        Some(bytes) => {
            let mut r = (StatusCode::OK, bytes).into_response();
            r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
            r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            r
        }
        None => error(StatusCode::NOT_FOUND, "no such community map"),
    }
}

#[derive(Deserialize)]
struct Submit {
    map: Value,
    #[serde(default)]
    description: String,
    #[serde(default)]
    modes: Vec<String>,
}

/// `PUT /v1/community/{id}`: submits a map, or updates the account's own.
pub async fn put(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, UrlPath(id): UrlPath<String>, body: Body) -> Response {
    if let Err(r) = accounts(&hub).and_then(|_| hub.admit(peer, &headers, Class::Auth)) {
        return r;
    }
    let (u, _) = match signed_in(&hub, &headers).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    let c = match community(&hub) {
        Ok(c) => c,
        Err(r) => return r,
    };
    if !valid_id(&id) {
        return error(StatusCode::BAD_REQUEST, "not a Forge map id");
    }
    let body = match read_body(body, MAX_BODY).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let s: Submit = match serde_json::from_slice(&body) {
        Ok(s) => s,
        Err(e) => return error(StatusCode::BAD_REQUEST, format!("the body isn't {{ map, description, modes }}: {e}")),
    };
    let name = match check_map(&id, &s.map) {
        Ok(n) => n,
        Err(why) => return error(StatusCode::BAD_REQUEST, why),
    };
    let modes = match clean_suggested(&s.modes) {
        Ok(m) => m,
        Err(why) => return error(StatusCode::BAD_REQUEST, why),
    };
    let description = clean_description(&s.description);
    let at = now();
    let record = json!({ "id": id, "name": name, "by": u.display_name, "description": description, "modes": modes, "updated": at, "map": s.map });
    let bytes = serde_json::to_vec(&record).unwrap_or_default();
    if bytes.len() > MAX_MAP + 4096 {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "the map is too big");
    }
    let _held = c.lock.lock().await;
    let (uid, super_admin) = (u.id, u.super_admin);
    let checked = {
        let id = id.clone();
        blocking(&hub, move |a| {
            a.db(|db| {
                let mut fresh = false;
                match db.community_owner(&id)? {
                    Some(owner) if owner != uid => return Err(Fail::new(403, None, "Someone else submitted this map: make your own copy (Duplicate) to submit it.")),
                    Some(_) => {}
                    None => {
                        fresh = true;
                        if !super_admin && db.community_count(uid)? >= MAX_PER_PLAYER {
                            return Err(Fail::new(409, None, "You have 10 maps in the community list: withdraw one first."));
                        }
                        if db.community_total()? >= MAX_COMMUNITY as u64 {
                            return Err(Fail::new(409, None, "The community list is full for now."));
                        }
                    }
                }
                Ok(fresh)
            })
        })
        .await
    };
    let fresh = match checked {
        Ok(fresh) => fresh,
        Err(r) => return r,
    };
    if let Err(e) = c.write(&id, &bytes) {
        return error(StatusCode::INTERNAL_SERVER_ERROR, format!("could not save the map: {e}"));
    }
    let (sha, size) = (sha256_hex(&bytes), bytes.len() as u64);
    let saved = {
        let (id, name, description, modes) = (id.clone(), name.clone(), description.clone(), modes.clone());
        blocking(&hub, move |a| a.db(|db| db.community_put(&id, uid, &name, &description, &modes, &sha, size, at))).await
    };
    match saved {
        Ok(()) => {
            println!("community map {id} (\"{name}\") submitted by account {uid}");
            // Only a new map is announced: an update would say it twice.
            if let (true, Some(url)) = (fresh, hub.config.community_webhook.clone()) {
                let body = announcement(&name, &u.display_name, &description, &modes).to_string();
                tokio::task::spawn_blocking(move || {
                    if let Err(e) = announce(&url, &body) {
                        eprintln!("community webhook: {e}");
                    }
                });
            }
            reply(StatusCode::OK, json!({ "ok": true, "id": id, "name": name }))
        }
        Err(r) => r,
    }
}

/// `DELETE /v1/community/{id}`: withdraws the account's own map (a super
/// admin's session: anyone's).
pub async fn delete(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, UrlPath(id): UrlPath<String>) -> Response {
    if let Err(r) = accounts(&hub).and_then(|_| hub.admit(peer, &headers, Class::Auth)) {
        return r;
    }
    let (u, _) = match signed_in(&hub, &headers).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    let c = match community(&hub) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let _held = c.lock.lock().await;
    let gone = {
        let id = id.clone();
        blocking(&hub, move |a| {
            a.db(|db| {
                let owner = db.community_owner(&id)?.ok_or_else(|| Fail::new(404, None, "no such community map"))?;
                if owner != u.id && !u.super_admin {
                    return Err(Fail::new(403, None, "Only who submitted it (or a super admin) can take it away."));
                }
                db.community_delete(&id)
            })
        })
        .await
    };
    match gone {
        Ok(_) => {
            c.remove(&id);
            reply(StatusCode::OK, json!({ "ok": true }))
        }
        Err(r) => r,
    }
}

#[derive(Deserialize)]
struct Vote {
    vote: i64,
}

/// `POST /v1/community/{id}/vote {vote}`: 1 up, -1 down, 0 takes it back.
pub async fn vote(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, UrlPath(id): UrlPath<String>, body: Bytes) -> Response {
    if let Err(r) = accounts(&hub).and_then(|_| hub.admit(peer, &headers, Class::Auth)) {
        return r;
    }
    let (u, _) = match signed_in(&hub, &headers).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    let Some(v) = serde_json::from_slice::<Vote>(&body).ok().map(|v| v.vote).filter(|v| (-1..=1).contains(v)) else {
        return error(StatusCode::BAD_REQUEST, "the body is {\"vote\": 1 | -1 | 0}");
    };
    let done = blocking(&hub, move |a| {
        a.db(|db| {
            let owner = db.community_owner(&id)?.ok_or_else(|| Fail::new(404, None, "no such community map"))?;
            if owner == u.id {
                return Err(Fail::new(403, None, "You can't vote on your own map."));
            }
            db.community_vote(&id, u.id, v, now())
        })
    })
    .await;
    match done {
        Ok(()) => reply(StatusCode::OK, json!({ "ok": true, "vote": v })),
        Err(r) => r,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptions_and_modes_are_cleaned() {
        assert_eq!(clean_description("  A\tmap\u{7}\n"), "A map");
        assert_eq!(clean_description(&"x".repeat(500)).chars().count(), MAX_DESCRIPTION);
        assert_eq!(clean_suggested(&[]).unwrap(), Vec::<String>::new());
        assert_eq!(clean_suggested(&["TDM".into(), "tdm".into(), "gg".into()]).unwrap(), ["tdm", "gg"]);
        assert!(clean_suggested(&["t d m".into()]).is_err());
    }
}
