//! Live listings: what an official server says about itself in its
//! heartbeats (`larp_net::list`), as a hub passes them on with the signed
//! payload, so a launcher can check them itself.
//!
//! The rules for what a listing may say are `apps/sixm-list`'s (`listingOf`):
//! the hub and the launcher both use [`listing_of`].

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Channel, Error};

/// How long a server stays listed after its last heartbeat (s).
pub const KEEP_FOR: u64 = 120;
/// Heartbeats closer together than this are refused (s).
pub const BEAT_AT_MOST_EVERY: u64 = 10;
/// How far a heartbeat's clock may be from the hub's (s).
pub const CLOCK_SLACK: u64 = 300;

/// A listing, cleaned up: the same fields as `larp_net::list::Listing`, and
/// where to join.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Live {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub address: Option<String>,
    pub port: u16,
    #[serde(default)]
    pub players: Vec<String>,
    pub max_players: u32,
    pub fingerprint: String,
    pub version: u32,
    /// `host:port` or `[v6]:port`.
    pub join: String,
}

/// One entry of a hub's `GET /v1/servers` (`{"servers": [...]}`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct LiveEntry {
    #[serde(flatten)]
    pub live: Live,
    /// The server's key (hex).
    pub key: String,
    /// Unix seconds of its last heartbeat, by the hub's clock.
    pub seen: u64,
    /// The heartbeat's payload as the server signed it, and its signature.
    pub payload: String,
    pub sig: String,
    /// How many wait in the hub's queue for it: the hub's word, not signed.
    #[serde(default)]
    pub queued: u32,
    /// Its free slots by its own last count, if it gave the hub one lately.
    #[serde(default)]
    pub free: Option<u32>,
}

/// `GET /v1/servers`'s body.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LiveList {
    pub servers: Vec<LiveEntry>,
}

/// A live listing that checked out.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveServer {
    pub key: String,
    /// The heartbeat's time (unix seconds, the server's clock).
    pub time: u64,
    /// What the server signed. `join` is from its own `address` when it
    /// gave one; otherwise the hub saw where the heartbeat came from, which
    /// is not signed (the signed `fingerprint` still pins the server).
    pub live: Live,
    /// The hub's queue for it ([`LiveEntry::queued`], [`LiveEntry::free`]):
    /// the hub's word, good for showing and for choosing to queue, no more.
    pub queued: u32,
    pub free: Option<u32>,
}

fn text(v: Option<&Value>, most: usize) -> String {
    let Some(s) = v.and_then(Value::as_str) else { return String::new() };
    let clean: String = s.chars().filter(|c| !matches!(*c as u32, 0..=0x1f | 0x7f)).collect();
    clean.trim().chars().take(most).collect()
}

fn int(v: Option<&Value>, lo: u64, hi: u64) -> Option<u64> {
    v.and_then(Value::as_u64).filter(|n| (lo..=hi).contains(n))
}

fn is_host(s: &str) -> bool {
    (1..=253).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b".-:".contains(&b))
}

/// The listing a heartbeat's payload describes, or why not. `from` is the
/// address the heartbeat came from, for a server that gives none.
pub fn listing_of(p: &Value, from: Option<&str>) -> Result<Live, String> {
    let name = text(p.get("name"), 48);
    if name.is_empty() {
        return Err("no name".into());
    }
    let port = int(p.get("port"), 1, 65535).ok_or("a port 1-65535")? as u16;
    let max_players = int(p.get("max_players"), 1, 1024).ok_or("max_players 1-1024")? as u32;
    let version = int(p.get("version"), 1, 1_000_000).ok_or("a protocol version")? as u32;
    let fingerprint = p
        .get("fingerprint")
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase)
        .filter(|f| crate::is_hex64(f))
        .ok_or("a certificate fingerprint (64 hex digits)")?;
    let address = match p.get("address") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(Value::String(s)) if is_host(s) => Some(s.clone()),
        Some(_) => return Err("an address that is a host name or an ip".into()),
    };
    let host = address.as_deref().or(from.filter(|f| !f.is_empty())).ok_or("no address, and none seen")?;
    let list = |key: &str| p.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let tags = list("tags").iter().map(|t| text(Some(t), 20).to_lowercase()).filter(|t| !t.is_empty()).take(8).collect();
    let players = list("players").iter().map(|n| text(Some(n), 32)).filter(|n| !n.is_empty()).take(256).collect();
    let join = if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") };
    Ok(Live { name, description: text(p.get("description"), 300), tags, address, port, players, max_players, fingerprint, version, join })
}

/// The host part of `join` (`host:port` or `[v6]:port`).
fn host_of(join: &str) -> Option<&str> {
    let (host, _) = join.rsplit_once(':')?;
    Some(host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host))
}

/// `entry`, if its payload is signed by its key, that key is one of
/// `manifest`'s servers, and the payload is a good listing. What it says is
/// read from the signed payload, not from the hub's copy.
pub fn verify_live(entry: &LiveEntry, manifest: &Channel) -> Result<LiveServer, Error> {
    if manifest.server_by_key(&entry.key.to_ascii_lowercase()).is_none() {
        return Err(Error::Live("not one of the channel's servers".to_owned()));
    }
    verify_signed(entry)
}

/// `entry`, if its payload is signed by its key and is a good listing. This
/// says nothing of whose key it is: the caller decides which keys it trusts
/// (the manifest's servers, or the ones a hub names to its staff).
pub fn verify_signed(entry: &LiveEntry) -> Result<LiveServer, Error> {
    let fail = |why: &str| Error::Live(why.to_owned());
    let key = entry.key.to_ascii_lowercase();
    if entry.payload.len() > 64 * 1024 || !larp_net::identity::verify(&key, entry.payload.as_bytes(), &entry.sig) {
        return Err(fail("not signed by its key"));
    }
    let p: Value = serde_json::from_str(&entry.payload).map_err(|_| fail("the payload is not JSON"))?;
    if p.get("key").and_then(Value::as_str).map(str::to_ascii_lowercase).as_deref() != Some(key.as_str()) {
        return Err(fail("the payload names another key"));
    }
    if p.get("gone") == Some(&Value::Bool(true)) {
        return Err(fail("the server said it is going"));
    }
    let time = p.get("time").and_then(Value::as_u64).ok_or_else(|| fail("no time"))?;
    let from = host_of(&entry.live.join).filter(|h| is_host(h));
    let live = listing_of(&p, from).map_err(Error::Live)?;
    Ok(LiveServer { key, time, live, queued: entry.queued.min(100_000), free: entry.free })
}

#[cfg(test)]
mod tests {
    use super::*;
    use larp_net::Identity;
    use larp_net::list::{Listing, beat_body};

    fn listing() -> Listing {
        Listing { name: "  GameRoo EU\u{1}  ".into(), tags: vec!["RP".into(), "".into()], port: 30120, max_players: 32, fingerprint: "C".repeat(64), version: 6, ..Listing::default() }
    }

    fn entry_of(id: &Identity, l: &Listing, hub_join: &str) -> LiveEntry {
        let beat: Value = serde_json::from_str(&beat_body(id, l, 100).unwrap()).unwrap();
        let payload = beat["payload"].as_str().unwrap().to_owned();
        let p: Value = serde_json::from_str(&payload).unwrap();
        LiveEntry { live: listing_of(&p, host_of(hub_join)).unwrap(), key: id.public_hex(), seen: 100, payload, sig: beat["sig"].as_str().unwrap().into(), queued: 0, free: None }
    }

    fn manifest_with(key: &str) -> Channel {
        let mut c = Channel::new("stable", 1, 1);
        c.servers.push(crate::Server { key: key.into(), name: "x".into(), region: None, join: "a.example.com:1".into(), fingerprint: "c".repeat(64) });
        c
    }

    #[test]
    fn a_listing_is_cleaned_like_the_list_site() {
        let p = serde_json::to_value(listing()).unwrap();
        let l = listing_of(&p, Some("203.0.113.5")).unwrap();
        assert_eq!(l.name, "GameRoo EU");
        assert_eq!(l.tags, vec!["rp"]);
        assert_eq!(l.fingerprint, "c".repeat(64));
        assert_eq!(l.join, "203.0.113.5:30120");
        assert_eq!(listing_of(&p, Some("2001:db8::1")).unwrap().join, "[2001:db8::1]:30120");
        assert!(listing_of(&p, None).is_err());
        let mut q = p.clone();
        q["address"] = "play.example.com".into();
        assert_eq!(listing_of(&q, None).unwrap().join, "play.example.com:30120");
        q["address"] = "bad host/".into();
        assert!(listing_of(&q, None).is_err());
        let mut q = p.clone();
        q["port"] = 0.into();
        assert!(listing_of(&q, Some("a")).is_err());
        let mut q = p;
        q["fingerprint"] = "ab".into();
        assert!(listing_of(&q, Some("a")).is_err());
    }

    #[test]
    fn a_live_entry_counts_only_when_signed_by_a_listed_key() {
        let id = Identity::generate().unwrap();
        let entry = entry_of(&id, &listing(), "203.0.113.5:30120");
        let ok = verify_live(&entry, &manifest_with(&id.public_hex())).unwrap();
        assert_eq!((ok.time, ok.live.name.as_str()), (100, "GameRoo EU"));
        let other = Identity::generate().unwrap();
        assert!(verify_live(&entry, &manifest_with(&other.public_hex())).is_err(), "not in the manifest");
        let mut forged = entry.clone();
        forged.payload = forged.payload.replace("GameRoo", "Evil");
        assert!(verify_live(&forged, &manifest_with(&id.public_hex())).is_err(), "changed payload");
        let mut moved = entry_of(&other, &listing(), "203.0.113.5:30120");
        moved.key = id.public_hex();
        assert!(verify_live(&moved, &manifest_with(&id.public_hex())).is_err(), "someone else's signature");
        // The hub's copy is not what is believed.
        let mut lied = entry;
        lied.live.name = "Evil".into();
        assert_eq!(verify_live(&lied, &manifest_with(&id.public_hex())).unwrap().live.name, "GameRoo EU");
    }
}
