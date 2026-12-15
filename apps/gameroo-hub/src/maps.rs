//! Published Forge maps: what the official servers play. A super admin
//! publishes a map from the launcher's Forge tab into one or more gamemodes'
//! map pools (`PUT /v1/maps/{id}`); each game server's `gameroo-hub
//! maps-pull` fetches the list and the maps into its gameroo resource, which
//! plays them.
//!
//! Kept under `data_dir/maps/`: `<id>.json` per map (the record as served)
//! and `index.json`, the list. Maps aren't secret: reading is public.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{ConnectInfo, Path as UrlPath, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::accounts::now;
use crate::auth::signed_in;
use crate::serve::{Class, Hub, error, read_body, reply, write_atomic};

/// The biggest map, as JSON.
pub const MAX_MAP: usize = 4 << 20;
/// The biggest publish body: a map and its pools.
pub const MAX_BODY: usize = MAX_MAP + 64 * 1024;
/// The most maps kept, and pools one map may be in.
pub const MAX_MAPS: usize = 500;
pub const MAX_MODES: usize = 16;

/// One published map, as `index.json` lists it.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Entry {
    pub id: String,
    pub name: String,
    /// The gamemodes whose map pools it is in.
    pub modes: Vec<String>,
    /// Who published it (display name), and when (Unix seconds).
    pub by: String,
    pub updated: u64,
    /// SHA-256 (hex) and size of `<id>.json`.
    pub sha256: String,
    pub size: u64,
}

pub struct Maps {
    dir: PathBuf,
    lock: tokio::sync::Mutex<()>,
}

/// A Forge map id: `m-` and lower-case letters, digits and `-`.
pub fn valid_id(id: &str) -> bool {
    (3..=64).contains(&id.len()) && id.starts_with("m-") && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// A gamemode's id, as gameroo names them (`tdm`, `gg`, ...).
pub fn valid_mode(m: &str) -> bool {
    (1..=16).contains(&m.len()) && m.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn sha256_hex(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// What a publish asks for: its pools, and the map.
#[derive(Deserialize)]
struct Publish {
    modes: Vec<String>,
    map: Value,
}

/// The pools, checked: deduplicated, in the order given.
pub fn clean_modes(modes: &[String]) -> Result<Vec<String>, String> {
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
    if out.is_empty() {
        return Err("choose at least one gamemode".into());
    }
    if out.len() > MAX_MODES {
        return Err(format!("at most {MAX_MODES} gamemodes"));
    }
    Ok(out)
}

/// The map, checked enough to be served: a Forge map with this id and a name.
pub fn check_map(id: &str, map: &Value) -> Result<String, String> {
    let o = map.as_object().ok_or("the map isn't a JSON object")?;
    if o.get("format").and_then(Value::as_str) != Some("gameroo-forge-map") {
        return Err("not a Forge map".into());
    }
    if o.get("id").and_then(Value::as_str) != Some(id) {
        return Err("the map's id isn't the one in the address".into());
    }
    if !o.get("objects").is_some_and(Value::is_array) || !o.get("markers").is_some_and(Value::is_array) {
        return Err("the map has no objects or markers list".into());
    }
    let name: String = o.get("name").and_then(Value::as_str).unwrap_or("").trim().chars().take(48).collect();
    Ok(if name.is_empty() { "Untitled map".into() } else { name })
}

impl Maps {
    pub fn open(data_dir: &Path) -> Result<Maps, String> {
        let dir = data_dir.join("maps");
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        Ok(Maps { dir, lock: tokio::sync::Mutex::new(()) })
    }

    fn index_file(&self) -> PathBuf {
        self.dir.join("index.json")
    }

    /// The published maps, by id.
    pub fn index(&self) -> BTreeMap<String, Entry> {
        let Ok(text) = std::fs::read(self.index_file()) else { return BTreeMap::new() };
        let list: Vec<Entry> = serde_json::from_slice(&text).unwrap_or_default();
        list.into_iter().filter(|e| valid_id(&e.id)).map(|e| (e.id.clone(), e)).collect()
    }

    fn write_index(&self, index: &BTreeMap<String, Entry>) -> std::io::Result<()> {
        let list: Vec<&Entry> = index.values().collect();
        write_atomic(&self.index_file(), &serde_json::to_vec_pretty(&list).unwrap_or_default())
    }

    /// The record served for `id`: `{ id, name, modes, by, updated, map }`.
    pub fn read(&self, id: &str) -> Option<Vec<u8>> {
        valid_id(id).then(|| std::fs::read(self.dir.join(format!("{id}.json"))).ok()).flatten()
    }

    /// Publishes (or republishes) a map into `modes`' pools.
    pub fn put(&self, id: &str, modes: &[String], map: &Value, by: &str, at: u64) -> Result<Entry, (StatusCode, String)> {
        let bad = |why: String| (StatusCode::BAD_REQUEST, why);
        if !valid_id(id) {
            return Err(bad("not a Forge map id".into()));
        }
        let modes = clean_modes(modes).map_err(bad)?;
        let name = check_map(id, map).map_err(bad)?;
        let record = json!({ "id": id, "name": name, "modes": modes, "by": by, "updated": at, "map": map });
        let bytes = serde_json::to_vec(&record).unwrap_or_default();
        if bytes.len() > MAX_MAP + 4096 {
            return Err((StatusCode::PAYLOAD_TOO_LARGE, "the map is too big".into()));
        }
        let mut index = self.index();
        if !index.contains_key(id) && index.len() >= MAX_MAPS {
            return Err((StatusCode::CONFLICT, format!("the hub keeps at most {MAX_MAPS} maps: unpublish one first")));
        }
        let fail = |e: std::io::Error| (StatusCode::INTERNAL_SERVER_ERROR, format!("could not save the map: {e}"));
        write_atomic(&self.dir.join(format!("{id}.json")), &bytes).map_err(fail)?;
        let entry = Entry { id: id.into(), name, modes, by: by.into(), updated: at, sha256: sha256_hex(&bytes), size: bytes.len() as u64 };
        index.insert(id.into(), entry.clone());
        self.write_index(&index).map_err(fail)?;
        Ok(entry)
    }

    /// Takes a map out of every pool. Whether it was published.
    pub fn delete(&self, id: &str) -> std::io::Result<bool> {
        let mut index = self.index();
        if index.remove(id).is_none() {
            return Ok(false);
        }
        self.write_index(&index)?;
        let _ = std::fs::remove_file(self.dir.join(format!("{id}.json")));
        Ok(true)
    }
}

fn maps(hub: &Hub) -> Result<&Maps, Response> {
    hub.maps.as_ref().ok_or_else(|| error(StatusCode::NOT_FOUND, "maps are off on this hub"))
}

/// `GET /v1/maps`: every published map.
pub async fn list(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap) -> Response {
    if let Err(r) = hub.admit(peer, &headers, Class::Read) {
        return r;
    }
    let m = match maps(&hub) {
        Ok(m) => m,
        Err(r) => return r,
    };
    let list: Vec<Entry> = m.index().into_values().collect();
    reply(StatusCode::OK, json!({ "maps": list }))
}

/// `GET /v1/maps/{id}`: one map, with its pools.
pub async fn get(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, UrlPath(id): UrlPath<String>) -> Response {
    if let Err(r) = hub.admit(peer, &headers, Class::Read) {
        return r;
    }
    let m = match maps(&hub) {
        Ok(m) => m,
        Err(r) => return r,
    };
    match m.read(&id) {
        Some(bytes) => {
            let mut r = (StatusCode::OK, bytes).into_response();
            r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
            r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            r
        }
        None => error(StatusCode::NOT_FOUND, "no such map"),
    }
}

/// The signed-in map maker's (or above's) display name; 401 or 403 otherwise.
async fn publisher(hub: &Arc<Hub>, peer: SocketAddr, headers: &HeaderMap) -> Result<String, Response> {
    hub.admit(peer, headers, Class::Auth)?;
    let (u, _) = signed_in(hub, headers).await?;
    if !u.publishes_maps() {
        return Err(error(StatusCode::FORBIDDEN, "Only a map maker or an admin can publish maps."));
    }
    Ok(u.display_name)
}

/// `PUT /v1/maps/{id}` `{ modes: [...], map: {...} }`: publishes a map into
/// those gamemodes' pools (a super admin's session).
pub async fn put(
    State(hub): State<Arc<Hub>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    UrlPath(id): UrlPath<String>,
    body: Body,
) -> Response {
    let by = match publisher(&hub, peer, &headers).await {
        Ok(by) => by,
        Err(r) => return r,
    };
    let m = match maps(&hub) {
        Ok(m) => m,
        Err(r) => return r,
    };
    let body = match read_body(body, MAX_BODY).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let p: Publish = match serde_json::from_slice(&body) {
        Ok(p) => p,
        Err(e) => return error(StatusCode::BAD_REQUEST, format!("the body isn't {{ modes, map }}: {e}")),
    };
    let _held = m.lock.lock().await;
    match m.put(&id, &p.modes, &p.map, &by, now()) {
        Ok(entry) => reply(StatusCode::OK, json!({ "map": entry })),
        Err((status, why)) => error(status, why),
    }
}

/// `DELETE /v1/maps/{id}`: takes a map out of every pool.
pub async fn delete(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, UrlPath(id): UrlPath<String>) -> Response {
    if let Err(r) = publisher(&hub, peer, &headers).await {
        return r;
    }
    let m = match maps(&hub) {
        Ok(m) => m,
        Err(r) => return r,
    };
    let _held = m.lock.lock().await;
    match m.delete(&id) {
        Ok(true) => reply(StatusCode::OK, json!({ "ok": true })),
        Ok(false) => error(StatusCode::NOT_FOUND, "no such map"),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, format!("could not unpublish: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gameroo-maps-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn map(id: &str) -> Value {
        json!({ "format": "gameroo-forge-map", "version": 1, "id": id, "name": "Docks", "objects": [], "markers": [] })
    }

    #[test]
    fn publish_list_read_and_unpublish() {
        let m = Maps::open(&scratch("publish")).unwrap();
        let e = m.put("m-docks-0001", &["tdm".into(), "TDM".into(), "gg".into()], &map("m-docks-0001"), "Sam", 5).unwrap();
        assert_eq!(e.modes, ["tdm", "gg"], "deduplicated, lower case");
        assert_eq!(e.name, "Docks");
        let index = m.index();
        assert_eq!(index.len(), 1);
        let rec: Value = serde_json::from_slice(&m.read("m-docks-0001").unwrap()).unwrap();
        assert_eq!(rec["modes"], json!(["tdm", "gg"]));
        assert_eq!(rec["map"]["name"], "Docks");
        assert_eq!(sha256_hex(&m.read("m-docks-0001").unwrap()), index["m-docks-0001"].sha256);
        // Republished into other pools.
        m.put("m-docks-0001", &["ttt".into()], &map("m-docks-0001"), "Sam", 6).unwrap();
        assert_eq!(m.index()["m-docks-0001"].modes, ["ttt"]);
        assert!(m.delete("m-docks-0001").unwrap());
        assert!(!m.delete("m-docks-0001").unwrap());
        assert!(m.index().is_empty() && m.read("m-docks-0001").is_none());
    }

    #[test]
    fn refuses_what_isnt_a_map_or_a_pool() {
        let m = Maps::open(&scratch("refuse")).unwrap();
        let bad = |id: &str, modes: &[&str], map: Value| {
            let modes: Vec<String> = modes.iter().map(|s| s.to_string()).collect();
            m.put(id, &modes, &map, "x", 1).is_err()
        };
        assert!(bad("m-a-1", &[], map("m-a-1")), "no pool");
        assert!(bad("m-a-1", &["t d m"], map("m-a-1")), "a bad mode id");
        assert!(bad("../x", &["tdm"], map("../x")), "a bad map id");
        assert!(bad("m-a-1", &["tdm"], map("m-b-2")), "ids differ");
        assert!(bad("m-a-1", &["tdm"], json!({ "format": "other", "id": "m-a-1" })), "not a Forge map");
        assert!(m.index().is_empty());
        assert!(m.read("../index").is_none());
    }
}
