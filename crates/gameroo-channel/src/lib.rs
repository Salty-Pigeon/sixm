//! The GameRoo channel manifest (`gameroo-channel` v1): what a hub serves and
//! a launcher installs, signed with the release key. See GAMEROO-HUB.md.
//!
//! - [`verify`]: a manifest's bytes and signature, checked against the
//!   release key and the lowest `seq` still taken, and every field checked.
//! - [`FileRef::check_bytes`]: a downloaded file is the one named.
//! - [`resource`]: resource zips, packed and unpacked by the same rules.
//! - [`live`]: a hub's live listings, and checking one against a manifest.
//! - [`account`]: the rules for an account's name, email and password, and
//!   the message a SixM key signs to be linked to one.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub mod account;
pub mod live;
pub mod resource;

pub use live::{Live, LiveEntry, LiveServer, verify_live, verify_signed};

/// The manifest's `format`.
pub const FORMAT: &str = "gameroo-channel";
/// The manifest's `version` this crate reads.
pub const VERSION: u32 = 1;
/// The channel a launcher asks for unless told otherwise.
pub const STABLE: &str = "stable";
/// The largest manifest read, in bytes.
pub const MAX_MANIFEST_BYTES: usize = 256 * 1024;
/// The most servers a manifest names.
pub const MAX_SERVERS: usize = 64;
/// The most resources a manifest names.
pub const MAX_RESOURCES: usize = 64;
/// The longest `notes`, in characters.
pub const MAX_NOTES: usize = 2000;
/// The largest file a manifest may name.
pub const MAX_FILE_SIZE: u64 = 1 << 30;
/// The longest server name and region, in characters.
pub const MAX_SERVER_NAME: usize = 48;
pub const MAX_REGION: usize = 32;

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum Error {
    #[error("the manifest is too big")]
    TooBig,
    #[error("the manifest is not signed with the release key")]
    BadSignature,
    #[error("the manifest: {0}")]
    Json(String),
    #[error("the manifest: {0}")]
    Invalid(String),
    #[error("the manifest's seq {seq} is older than {min}")]
    Rollback { seq: u64, min: u64 },
    #[error("the manifest is for channel `{got}`, not `{want}`")]
    WrongChannel { got: String, want: String },
    #[error("{0}")]
    File(String),
    #[error("resource zip: {0}")]
    Zip(String),
    #[error("{0}")]
    Io(String),
    #[error("live listing: {0}")]
    Live(String),
}

fn invalid(what: impl Into<String>) -> Error {
    Error::Invalid(what.into())
}

/// One file: served by the hub at `/v1/files/<sha256>`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileRef {
    /// Only for the download's name and the log: `[A-Za-z0-9._-]{1,64}`.
    pub name: String,
    /// 64 lower-case hex digits.
    pub sha256: String,
    pub size: u64,
}

/// A program with a release counter: the launcher, `sixm.dll`, `sixm-server.exe`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Release {
    pub release: u32,
    pub file: FileRef,
}

/// The zip a new player downloads.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Package {
    pub file: FileRef,
}

/// A resource folder, zipped ([`resource`]).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Resource {
    /// `[A-Za-z0-9._+-]{1,64}`, shown to the player.
    pub version: String,
    pub file: FileRef,
}

/// An official server.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Server {
    /// Its identity key (what signs its heartbeats), 64 lower-case hex digits.
    pub key: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    /// `host:port` or `[v6]:port`: used when there is no live heartbeat.
    pub join: String,
    /// Its certificate's SHA-256, 64 lower-case hex digits.
    pub fingerprint: String,
}

/// A channel manifest. Fields this version doesn't know are ignored.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Channel {
    pub format: String,
    pub version: u32,
    pub channel: String,
    pub seq: u64,
    /// Unix seconds.
    pub published: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launcher: Option<Release>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<Package>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<Release>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<Release>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub resources: BTreeMap<String, Resource>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub servers: Vec<Server>,
}

impl Channel {
    /// An empty manifest for `channel`, before any change.
    pub fn new(channel: &str, seq: u64, published: u64) -> Channel {
        Channel { format: FORMAT.into(), version: VERSION, channel: channel.into(), seq, published, ..Channel::default() }
    }

    /// Every file it names, with what it is for (`launcher`, `resource forge`, ...).
    pub fn files(&self) -> Vec<(String, &FileRef)> {
        let mut all = Vec::new();
        if let Some(r) = &self.launcher {
            all.push(("launcher".to_owned(), &r.file));
        }
        if let Some(p) = &self.package {
            all.push(("package".to_owned(), &p.file));
        }
        if let Some(r) = &self.client {
            all.push(("client".to_owned(), &r.file));
        }
        if let Some(r) = &self.server {
            all.push(("server".to_owned(), &r.file));
        }
        for (name, r) in &self.resources {
            all.push((format!("resource {name}"), &r.file));
        }
        all
    }

    /// The official server with this key.
    pub fn server_by_key(&self, key: &str) -> Option<&Server> {
        self.servers.iter().find(|s| s.key.eq_ignore_ascii_case(key))
    }

    /// The bytes that are signed and published (pretty JSON).
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = serde_json::to_vec_pretty(self).expect("a manifest is always JSON");
        bytes.push(b'\n');
        bytes
    }

    /// Every rule in GAMEROO-HUB.md, but not the signature or `seq` order.
    pub fn validate(&self) -> Result<(), Error> {
        if self.format != FORMAT {
            return Err(invalid(format!("format `{}` is not `{FORMAT}`", self.format)));
        }
        if self.version != VERSION {
            return Err(invalid(format!("version {} is not {VERSION}", self.version)));
        }
        if !is_channel_name(&self.channel) {
            return Err(invalid("the channel name is not [a-z0-9-]{1,32}"));
        }
        if self.notes.chars().count() > MAX_NOTES || self.notes.chars().any(|c| c.is_control() && c != '\n') {
            return Err(invalid(format!("notes: at most {MAX_NOTES} characters, no control characters but new lines")));
        }
        for (what, f) in self.files() {
            f.validate().map_err(|e| invalid(format!("{what}: {e}")))?;
        }
        if self.resources.len() > MAX_RESOURCES {
            return Err(invalid(format!("at most {MAX_RESOURCES} resources")));
        }
        for (name, r) in &self.resources {
            if !is_resource_name(name) {
                return Err(invalid(format!("resource name `{name}` is not [a-z0-9_]{{1,32}}")));
            }
            if !is_version(&r.version) {
                return Err(invalid(format!("resource {name}: version is not [A-Za-z0-9._+-]{{1,64}}")));
            }
        }
        if self.servers.len() > MAX_SERVERS {
            return Err(invalid(format!("at most {MAX_SERVERS} servers")));
        }
        for (i, s) in self.servers.iter().enumerate() {
            s.validate().map_err(|e| invalid(format!("server {}: {e}", i + 1)))?;
            if self.servers[..i].iter().any(|o| o.key == s.key) {
                return Err(invalid(format!("server {}: its key is listed twice", i + 1)));
            }
        }
        Ok(())
    }
}

impl FileRef {
    pub fn validate(&self) -> Result<(), String> {
        if !is_file_name(&self.name) {
            return Err("the file name is not [A-Za-z0-9._-]{1,64}".into());
        }
        if !is_hex64(&self.sha256) {
            return Err("sha256 is not 64 lower-case hex digits".into());
        }
        if self.size > MAX_FILE_SIZE {
            return Err(format!("the file is bigger than {MAX_FILE_SIZE} bytes"));
        }
        Ok(())
    }

    /// The entry for `bytes` under `name`.
    pub fn of(name: &str, bytes: &[u8]) -> FileRef {
        FileRef { name: name.into(), sha256: sha256_hex(bytes), size: bytes.len() as u64 }
    }

    /// Whether `bytes` are this file: its size, then its sha256.
    pub fn check_bytes(&self, bytes: &[u8]) -> Result<(), Error> {
        if bytes.len() as u64 != self.size {
            return Err(Error::File(format!("{}: {} bytes, not the {} signed", self.name, bytes.len(), self.size)));
        }
        if sha256_hex(bytes) != self.sha256 {
            return Err(Error::File(format!("{}: not the file signed (sha256 differs)", self.name)));
        }
        Ok(())
    }
}

impl Server {
    pub fn validate(&self) -> Result<(), String> {
        if !is_hex64(&self.key) {
            return Err("key is not 64 lower-case hex digits".into());
        }
        if !is_hex64(&self.fingerprint) {
            return Err("fingerprint is not 64 lower-case hex digits".into());
        }
        if !is_label(&self.name, MAX_SERVER_NAME) {
            return Err(format!("name: 1-{MAX_SERVER_NAME} characters, no control characters"));
        }
        if let Some(r) = &self.region
            && !is_label(r, MAX_REGION)
        {
            return Err(format!("region: 1-{MAX_REGION} characters, no control characters"));
        }
        if !is_join(&self.join) {
            return Err("join is not host:port or [v6]:port".into());
        }
        Ok(())
    }
}

/// The manifest in `manifest`, if `release_key` signed those exact bytes,
/// every field is right, and its `seq` is at least `min_seq` (the highest
/// one taken before: a launcher passes it, a hub publishing passes it + 1).
pub fn verify(manifest: &[u8], sig_hex: &str, release_key_hex: &str, min_seq: u64) -> Result<Channel, Error> {
    if manifest.len() > MAX_MANIFEST_BYTES {
        return Err(Error::TooBig);
    }
    if !larp_net::identity::verify(release_key_hex.trim(), manifest, sig_hex.trim()) {
        return Err(Error::BadSignature);
    }
    let channel: Channel = serde_json::from_slice(manifest).map_err(|e| Error::Json(e.to_string()))?;
    channel.validate()?;
    if channel.seq < min_seq {
        return Err(Error::Rollback { seq: channel.seq, min: min_seq });
    }
    Ok(channel)
}

/// As [`verify`], and the manifest is for `want` (the channel asked for).
pub fn verify_channel(manifest: &[u8], sig_hex: &str, release_key_hex: &str, want: &str, min_seq: u64) -> Result<Channel, Error> {
    let channel = verify(manifest, sig_hex, release_key_hex, min_seq)?;
    if channel.channel != want {
        return Err(Error::WrongChannel { got: channel.channel, want: want.into() });
    }
    Ok(channel)
}

/// `bytes` signed with `key` (the release key), hex: what goes in `manifest.sig`.
pub fn sign(key: &larp_net::Identity, bytes: &[u8]) -> String {
    key.sign_hex(bytes)
}

/// SHA-256, lower-case hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    larp_net::update::sha256_hex(bytes)
}

/// `[a-z0-9-]{1,32}`.
pub fn is_channel_name(s: &str) -> bool {
    (1..=32).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// `[a-z0-9_]{1,32}`.
pub fn is_resource_name(s: &str) -> bool {
    (1..=32).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// `[A-Za-z0-9._-]{1,64}`, and not `.` or `..`.
pub fn is_file_name(s: &str) -> bool {
    (1..=64).contains(&s.len()) && s != "." && s != ".." && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// `[A-Za-z0-9._+-]{1,64}`.
pub fn is_version(s: &str) -> bool {
    (1..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
}

/// 64 lower-case hex digits (a key, a hash, a fingerprint).
pub fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Text shown to players: trimmed, 1 to `most` characters, no control characters.
fn is_label(s: &str, most: usize) -> bool {
    let n = s.chars().count();
    (1..=most).contains(&n) && s.trim() == s && !s.chars().any(char::is_control)
}

/// `host:port` (a name or IPv4) or `[v6]:port`, the port 1-65535.
pub fn is_join(s: &str) -> bool {
    let Some((host, port)) = s.rsplit_once(':') else { return false };
    if !port.bytes().all(|b| b.is_ascii_digit()) || !matches!(port.parse::<u16>(), Ok(1..)) {
        return false;
    }
    if let Some(v6) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        return v6.parse::<std::net::Ipv6Addr>().is_ok();
    }
    (1..=253).contains(&host.len())
        && host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        && !host.starts_with(['.', '-'])
}

#[cfg(test)]
mod tests {
    use super::*;
    use larp_net::Identity;

    fn hex64(c: char) -> String {
        std::iter::repeat_n(c, 64).collect()
    }

    pub(crate) fn sample(seq: u64) -> Channel {
        let mut c = Channel::new("stable", seq, 1_765_700_000);
        c.notes = "Forge: snapping fixes".into();
        c.launcher = Some(Release { release: 3, file: FileRef::of("sixm-launcher.exe", b"launcher") });
        c.client = Some(Release { release: 18801, file: FileRef::of("sixm.dll", b"dll") });
        c.resources.insert("forge".into(), Resource { version: "2026.12.14-1".into(), file: FileRef::of("forge.zip", b"zip") });
        c.servers.push(Server { key: hex64('a'), name: "GameRoo EU".into(), region: Some("EU".into()), join: "play.example.net:30120".into(), fingerprint: hex64('b') });
        c
    }

    #[test]
    fn a_signed_manifest_verifies_and_reads_back() {
        let key = Identity::generate().unwrap();
        let bytes = sample(7).to_bytes();
        let sig = sign(&key, &bytes);
        let got = verify(&bytes, &sig, &key.public_hex(), 7).unwrap();
        assert_eq!(got, sample(7));
        assert_eq!(verify_channel(&bytes, &sig, &key.public_hex(), "stable", 0).unwrap().seq, 7);
        assert!(matches!(verify_channel(&bytes, &sig, &key.public_hex(), "beta", 0), Err(Error::WrongChannel { .. })));
    }

    #[test]
    fn tampered_wrong_key_and_rolled_back_are_refused() {
        let key = Identity::generate().unwrap();
        let bytes = sample(7).to_bytes();
        let sig = sign(&key, &bytes);
        let mut tampered = bytes.clone();
        let at = tampered.iter().position(|&b| b == b'7').unwrap();
        tampered[at] = b'9';
        assert_eq!(verify(&tampered, &sig, &key.public_hex(), 0), Err(Error::BadSignature));
        let other = Identity::generate().unwrap();
        assert_eq!(verify(&bytes, &sign(&other, &bytes), &key.public_hex(), 0), Err(Error::BadSignature));
        assert_eq!(verify(&bytes, "zz", &key.public_hex(), 0), Err(Error::BadSignature));
        assert_eq!(verify(&bytes, &sig, &key.public_hex(), 8), Err(Error::Rollback { seq: 7, min: 8 }));
        let big = vec![b' '; MAX_MANIFEST_BYTES + 1];
        assert_eq!(verify(&big, &sign(&key, &big), &key.public_hex(), 0), Err(Error::TooBig));
    }

    #[test]
    fn unknown_fields_are_ignored_and_parts_are_optional() {
        let key = Identity::generate().unwrap();
        let text = br#"{"format":"gameroo-channel","version":1,"channel":"beta-2","seq":1,"published":5,"future":{"x":1},
            "client":{"release":1,"file":{"name":"sixm.dll","sha256":"0000000000000000000000000000000000000000000000000000000000000000","size":0,"mirror":"x"}}}"#;
        let c = verify(text, &sign(&key, text), &key.public_hex(), 0).unwrap();
        assert_eq!(c.channel, "beta-2");
        assert!(c.launcher.is_none() && c.servers.is_empty());
        let missing = br#"{"format":"gameroo-channel","version":1,"channel":"stable","published":5}"#;
        assert!(matches!(verify(missing, &sign(&key, missing), &key.public_hex(), 0), Err(Error::Json(_))));
    }

    #[test]
    fn bad_fields_are_refused() {
        let bad: Vec<(&str, Box<dyn Fn(&mut Channel)>)> = vec![
            ("format", Box::new(|c| c.format = "other".into())),
            ("version", Box::new(|c| c.version = 2)),
            ("channel", Box::new(|c| c.channel = "Stable".into())),
            ("channel long", Box::new(|c| c.channel = "a".repeat(33))),
            ("notes", Box::new(|c| c.notes = "bell\u{7}".into())),
            ("file name", Box::new(|c| c.client.as_mut().unwrap().file.name = "../sixm.dll".into())),
            ("file name space", Box::new(|c| c.client.as_mut().unwrap().file.name = "a b".into())),
            ("sha", Box::new(|c| c.client.as_mut().unwrap().file.sha256 = hex64('A'))),
            ("size", Box::new(|c| c.client.as_mut().unwrap().file.size = MAX_FILE_SIZE + 1)),
            ("resource name", Box::new(|c| {
                let r = c.resources.remove("forge").unwrap();
                c.resources.insert("Forge".into(), r);
            })),
            ("resource version", Box::new(|c| c.resources.get_mut("forge").unwrap().version = "1 2".into())),
            ("server key", Box::new(|c| c.servers[0].key = "ab".into())),
            ("server fp", Box::new(|c| c.servers[0].fingerprint = hex64('g'))),
            ("server name", Box::new(|c| c.servers[0].name = String::new())),
            ("server name ctl", Box::new(|c| c.servers[0].name = "a\nb".into())),
            ("join", Box::new(|c| c.servers[0].join = "play.example.net".into())),
            ("join port", Box::new(|c| c.servers[0].join = "play.example.net:0".into())),
            ("join v6", Box::new(|c| c.servers[0].join = "::1:30120".into())),
            ("dupe", Box::new(|c| c.servers.push(c.servers[0].clone()))),
            ("too many", Box::new(|c| {
                c.servers = (0..=MAX_SERVERS).map(|i| Server { key: format!("{:064x}", i), ..c.servers[0].clone() }).collect();
            })),
        ];
        for (what, change) in bad {
            let mut c = sample(1);
            change(&mut c);
            assert!(c.validate().is_err(), "{what} was taken");
        }
        let mut c = sample(1);
        c.servers[0].join = "[::1]:30120".into();
        c.servers[0].region = None;
        c.validate().unwrap();
    }

    #[test]
    fn files_are_checked_by_size_and_hash() {
        let f = FileRef::of("a.bin", b"hello");
        f.check_bytes(b"hello").unwrap();
        assert!(f.check_bytes(b"hellO").is_err());
        assert!(f.check_bytes(b"hello!").is_err());
        assert_eq!(sample(1).files().len(), 3);
    }

    #[test]
    fn joins() {
        for ok in ["a.example.com:1", "127.0.0.1:30120", "[2001:db8::1]:65535", "localhost:5"] {
            assert!(is_join(ok), "{ok}");
        }
        for bad in ["", ":1", "a:", "a:65536", "a:+1", "[zz]:1", "a b:1", "-a:1", "a/b:1", "[::1]:"] {
            assert!(!is_join(bad), "{bad}");
        }
    }
}
