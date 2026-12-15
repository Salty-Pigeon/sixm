//! The release PC's side: `gameroo-hub publish` and `gameroo-hub show`.
//! Blocking requests; the release key never leaves this PC, only signatures.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gameroo_channel::{Channel, FileRef, Package, Release, Resource, Server, is_file_name, is_hex64, sign, verify_channel};
use larp_net::Identity;

/// The largest manifest or signature read.
const MOST_TEXT: u64 = gameroo_channel::MAX_MANIFEST_BYTES as u64;

/// What `publish` changes.
#[derive(Default)]
pub struct Changes {
    pub launcher: Option<(PathBuf, u32)>,
    pub package: Option<PathBuf>,
    pub client: Option<(PathBuf, u32)>,
    pub server: Option<(PathBuf, u32)>,
    /// A resource's name, folder, and version (by default from its hash).
    pub resources: Vec<(String, PathBuf, Option<String>)>,
    pub add_servers: Vec<Server>,
    pub remove_servers: Vec<String>,
    pub notes: Option<String>,
}

pub struct Publish {
    pub hub: String,
    /// The admin token; not needed for a dry run.
    pub token: Option<String>,
    pub key: Identity,
    pub channel: String,
    /// Start from an empty manifest, not the live one.
    pub new: bool,
    pub dry_run: bool,
    pub changes: Changes,
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_global(Some(Duration::from_secs(900)))
        .http_status_as_error(false)
        .build()
        .into()
}

fn base(hub: &str) -> &str {
    hub.trim_end_matches('/')
}

/// The release key in `path` (PKCS#8, as `larp_net::Identity` keeps it).
/// Never made here: a missing key is an error.
pub fn load_key(path: &Path) -> Result<Identity, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("--key {}: {e}", path.display()))?;
    Identity::from_pkcs8(&bytes).map_err(|e| format!("--key {}: {e}", path.display()))
}

/// A server for `--add-server key=...,name=...,join=...,fingerprint=...[,region=...]`.
pub fn parse_server(spec: &str) -> Result<Server, String> {
    let mut s = Server::default();
    for part in spec.split(',') {
        let (k, v) = part.split_once('=').ok_or_else(|| format!("--add-server: `{part}` is not key=value"))?;
        let v = v.trim().to_owned();
        match k.trim() {
            "key" => s.key = v.to_ascii_lowercase(),
            "name" => s.name = v,
            "join" => s.join = v,
            "fingerprint" => s.fingerprint = v.to_ascii_lowercase(),
            "region" => s.region = Some(v).filter(|r| !r.is_empty()),
            other => return Err(format!("--add-server: no field `{other}` (key, name, join, fingerprint, region)")),
        }
    }
    s.validate().map_err(|e| format!("--add-server {spec}: {e}"))?;
    Ok(s)
}

/// The live manifest of `channel`, verified with `release_key`, or `None` when the hub has none.
pub fn fetch(hub: &str, channel: &str, release_key: &str) -> Result<Option<(Channel, Vec<u8>)>, String> {
    let agent = agent();
    let get = |file: &str| -> Result<Option<Vec<u8>>, String> {
        let url = format!("{}/v1/channel/{channel}/{file}", base(hub));
        let mut r = agent.get(&url).header("Cache-Control", "no-cache").call().map_err(|e| format!("{url}: {e}"))?;
        match r.status().as_u16() {
            200 => Ok(Some(r.body_mut().with_config().limit(MOST_TEXT).read_to_vec().map_err(|e| format!("{url}: {e}"))?)),
            404 => Ok(None),
            s => Err(format!("{url}: HTTP {s}")),
        }
    };
    let Some(bytes) = get("manifest.json")? else { return Ok(None) };
    let sig = get("manifest.sig")?.ok_or("the hub has a manifest but no manifest.sig")?;
    let sig = String::from_utf8(sig).map_err(|_| "manifest.sig is not text")?;
    let m = verify_channel(&bytes, &sig, release_key, channel, 0).map_err(|e| format!("the live manifest: {e}"))?;
    Ok(Some((m, bytes)))
}

/// `gameroo-hub maps-pull`: makes `dir` hold the hub's published maps, one
/// `<id>.json` each (as `GET /v1/maps/{id}` serves it) and `index.json`
/// (the list), fetching only what changed and removing what was
/// unpublished. Game servers run it on a timer into their gameroo
/// resource's `data/published/`. Returns a line saying what changed.
pub fn pull_maps(hub: &str, dir: &Path) -> Result<String, String> {
    use crate::maps::{Entry, MAX_MAP, valid_id};
    let agent = agent();
    let get = |url: &str, limit: u64| -> Result<Vec<u8>, String> {
        let mut r = agent.get(url).header("Cache-Control", "no-cache").call().map_err(|e| format!("{url}: {e}"))?;
        match r.status().as_u16() {
            200 => r.body_mut().with_config().limit(limit).read_to_vec().map_err(|e| format!("{url}: {e}")),
            s => Err(format!("{url}: HTTP {s}")),
        }
    };
    #[derive(serde::Deserialize)]
    struct List {
        maps: Vec<Entry>,
    }
    let list: List = serde_json::from_slice(&get(&format!("{}/v1/maps", base(hub)), 8 << 20)?).map_err(|e| format!("the map list: {e}"))?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let (mut fetched, mut removed) = (0, 0);
    let mut keep = std::collections::HashSet::new();
    for e in list.maps.iter().filter(|e| valid_id(&e.id)) {
        let file = dir.join(format!("{}.json", e.id));
        keep.insert(format!("{}.json", e.id));
        if std::fs::read(&file).is_ok_and(|b| gameroo_channel::sha256_hex(&b) == e.sha256) {
            continue;
        }
        let bytes = get(&format!("{}/v1/maps/{}", base(hub), e.id), MAX_MAP as u64 + 8192)?;
        if gameroo_channel::sha256_hex(&bytes) != e.sha256 {
            // Republished meanwhile: the next pull gets it.
            continue;
        }
        crate::serve::write_atomic(&file, &bytes).map_err(|err| format!("{}: {err}", file.display()))?;
        fetched += 1;
    }
    for entry in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("m-") && name.ends_with(".json") && !keep.contains(&name) && std::fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    let index = serde_json::to_vec_pretty(&list.maps).map_err(|e| e.to_string())?;
    let index_file = dir.join("index.json");
    if std::fs::read(&index_file).ok().as_deref() != Some(&index[..]) {
        crate::serve::write_atomic(&index_file, &index).map_err(|e| format!("{}: {e}", index_file.display()))?;
    }
    Ok(format!("{} published maps: {fetched} fetched, {removed} removed", list.maps.len()))
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// A file's entry, its name from its path.
fn file_of(path: &Path, uploads: &mut HashMap<String, Vec<u8>>) -> Result<FileRef, String> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    if !is_file_name(name) {
        return Err(format!("{}: the file name is not [A-Za-z0-9._-]{{1,64}}", path.display()));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let f = FileRef::of(name, &bytes);
    uploads.insert(f.sha256.clone(), bytes);
    Ok(f)
}

/// `base` with `changes` made, and the bytes of every new file by sha256.
pub fn apply(mut m: Channel, changes: &Changes) -> Result<(Channel, HashMap<String, Vec<u8>>), String> {
    let mut uploads = HashMap::new();
    if let Some((path, release)) = &changes.launcher {
        m.launcher = Some(Release { release: *release, file: file_of(path, &mut uploads)? });
    }
    if let Some(path) = &changes.package {
        m.package = Some(Package { file: file_of(path, &mut uploads)? });
    }
    if let Some((path, release)) = &changes.client {
        m.client = Some(Release { release: *release, file: file_of(path, &mut uploads)? });
    }
    if let Some((path, release)) = &changes.server {
        m.server = Some(Release { release: *release, file: file_of(path, &mut uploads)? });
    }
    for (name, dir, version) in &changes.resources {
        if !gameroo_channel::is_resource_name(name) {
            return Err(format!("--resource {name}: the name is not [a-z0-9_]{{1,32}}"));
        }
        let zip = gameroo_channel::resource::pack(dir).map_err(|e| format!("--resource {name}={}: {e}", dir.display()))?;
        let file = FileRef::of(&format!("{name}.zip"), &zip);
        let version = version.clone().unwrap_or_else(|| file.sha256[..12].to_owned());
        uploads.insert(file.sha256.clone(), zip);
        m.resources.insert(name.clone(), Resource { version, file });
    }
    for key in &changes.remove_servers {
        let key = key.trim().to_ascii_lowercase();
        let before = m.servers.len();
        m.servers.retain(|s| s.key != key);
        if m.servers.len() == before {
            return Err(format!("--remove-server {key}: no such server in the manifest"));
        }
    }
    for s in &changes.add_servers {
        match m.servers.iter_mut().find(|o| o.key == s.key) {
            Some(o) => *o = s.clone(),
            None => m.servers.push(s.clone()),
        }
    }
    if let Some(notes) = &changes.notes {
        m.notes = notes.clone();
    }
    m.validate().map_err(|e| e.to_string())?;
    Ok((m, uploads))
}

/// Fetches and verifies the live manifest, makes the changes, uploads what
/// the hub lacks, signs and publishes. Says what it does on `out`.
pub fn publish(p: &Publish, out: &mut dyn Write) -> Result<Channel, String> {
    let say = |out: &mut dyn Write, line: String| {
        let _ = writeln!(out, "{line}");
    };
    let release_key = p.key.public_hex();
    let live = fetch(&p.hub, &p.channel, &release_key)?;
    let live_seq = live.as_ref().map_or(0, |(m, _)| m.seq);
    let start = match (&live, p.new) {
        (Some((m, _)), false) => m.clone(),
        (None, false) => return Err(format!("the hub has no `{}` manifest yet: pass --new to start one", p.channel)),
        (_, true) => Channel::new(&p.channel, 0, 0),
    };
    let (mut m, uploads) = apply(start, &p.changes)?;
    m.format = gameroo_channel::FORMAT.into();
    m.version = gameroo_channel::VERSION;
    m.channel = p.channel.clone();
    m.seq = live_seq + 1;
    m.published = now();
    let bytes = m.to_bytes();
    let sig = sign(&p.key, &bytes);
    verify_channel(&bytes, &sig, &release_key, &p.channel, live_seq + 1).map_err(|e| format!("the new manifest: {e}"))?;
    if p.dry_run {
        say(out, String::from_utf8_lossy(&bytes).into_owned());
        for (what, f) in m.files() {
            let new = if uploads.contains_key(&f.sha256) { " (given)" } else { "" };
            say(out, format!("{what}: {} {} bytes{new}", f.name, f.size));
        }
        say(out, format!("dry run: seq {} not published", m.seq));
        return Ok(m);
    }
    let token = p.token.as_deref().ok_or("an admin token is needed (--token-file)")?;
    let agent = agent();
    let auth = format!("Bearer {token}");
    for (what, f) in m.files() {
        let url = format!("{}/v1/files/{}", base(&p.hub), f.sha256);
        let status = agent.head(&url).call().map_err(|e| format!("{url}: {e}"))?.status().as_u16();
        if status == 200 {
            say(out, format!("{what}: the hub has {}", f.name));
            continue;
        }
        let Some(bytes) = uploads.get(&f.sha256) else {
            return Err(format!("{what}: the hub lacks {} ({}) and it was not given here", f.name, f.sha256));
        };
        let url = format!("{}/v1/admin/files/{}", base(&p.hub), f.sha256);
        let mut r = agent
            .put(&url)
            .header("Authorization", &auth)
            .header("Content-Type", "application/octet-stream")
            .send(&bytes[..])
            .map_err(|e| format!("{url}: {e}"))?;
        if !r.status().is_success() {
            let text = r.body_mut().with_config().limit(4096).read_to_string().unwrap_or_default();
            return Err(format!("uploading {what}: HTTP {} {}", r.status().as_u16(), text.trim()));
        }
        say(out, format!("{what}: uploaded {} ({} bytes)", f.name, f.size));
    }
    let url = format!("{}/v1/admin/channel/{}", base(&p.hub), p.channel);
    let body = serde_json::json!({ "manifest": String::from_utf8_lossy(&bytes), "sig": sig }).to_string();
    let mut r = agent
        .put(&url)
        .header("Authorization", &auth)
        .header("Content-Type", "application/json")
        .send(body.as_bytes())
        .map_err(|e| format!("{url}: {e}"))?;
    let text = r.body_mut().with_config().limit(4096).read_to_string().unwrap_or_default();
    if !r.status().is_success() {
        return Err(format!("publishing: HTTP {} {}", r.status().as_u16(), text.trim()));
    }
    say(out, format!("published channel {} seq {}", m.channel, m.seq));
    Ok(m)
}

/// `gameroo-hub show`: the live manifest, verified, as text.
pub fn show(hub: &str, channel: &str, release_key: &str) -> Result<String, String> {
    if !is_hex64(release_key) {
        return Err("the release key is 64 lower-case hex digits".into());
    }
    let (m, bytes) = fetch(hub, channel, release_key)?.ok_or_else(|| format!("the hub has no `{channel}` manifest"))?;
    Ok(format!("{}verified: channel {} seq {}, published {} (unix), signed by the release key", String::from_utf8_lossy(&bytes), m.channel, m.seq, m.published))
}

/// A new admin token and its SHA-256 (what goes in `hub.toml`).
pub fn new_token() -> Result<(String, String), String> {
    use ring::rand::SecureRandom;
    let mut raw = [0u8; 32];
    ring::rand::SystemRandom::new().fill(&mut raw).map_err(|_| "no randomness")?;
    let token: String = raw.iter().map(|b| format!("{b:02x}")).collect();
    let hash = gameroo_channel::sha256_hex(token.as_bytes());
    Ok((token, hash))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_server_specs() {
        let k = "A".repeat(64);
        let s = parse_server(&format!("key={k},name=GameRoo EU,join=play.example.com:30120,fingerprint={},region=EU", "b".repeat(64))).unwrap();
        assert_eq!((s.key.as_str(), s.region.as_deref()), ("a".repeat(64).as_str(), Some("EU")));
        assert!(parse_server("key=ab,name=x,join=a:1,fingerprint=ab").is_err());
        assert!(parse_server(&format!("key={k},name=x,join=a:1,fingerprint={},colour=red", "b".repeat(64))).is_err());
    }

    #[test]
    fn tokens_hash_to_what_is_checked() {
        let (t, h) = new_token().unwrap();
        assert_eq!((t.len(), h.len()), (64, 64));
        assert_eq!(gameroo_channel::sha256_hex(t.as_bytes()), h);
    }
}
