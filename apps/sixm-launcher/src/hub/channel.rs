//! The channel manifest: fetched, checked against the release key, never
//! older than the newest one taken (its `seq`), and kept for when the hub
//! can't be reached. Under `%LOCALAPPDATA%\GameRooLauncher\channel\<name>\`:
//!   manifest.json, manifest.sig   the newest manifest taken, exact bytes
//!   state.json                    {"seq": N, "checked": unix seconds}

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::fetch::{self, TEXT_LIMIT};
use super::format::{Manifest, verify_manifest};

const SIG_LIMIT: u64 = 4096;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq)]
struct State {
    /// The highest `seq` taken: a lower one is refused.
    seq: u64,
    /// When the hub last gave a manifest that checked out.
    checked: u64,
}

/// A manifest that checked out.
#[derive(Clone, Debug)]
pub(crate) struct Accepted {
    pub manifest: Manifest,
    /// Unix seconds when the hub last gave one (0: never).
    pub checked: u64,
    /// From the cache: the hub couldn't be reached, or offered worse. Why.
    pub stale: Option<String>,
}

pub(crate) fn dir(local: &Path, channel: &str) -> PathBuf {
    local.join(crate::SETTINGS_FOLDER).join("channel").join(channel)
}

pub(crate) fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn state(dir: &Path) -> State {
    crate::json(&dir.join("state.json")).unwrap_or_default()
}

fn save_state(dir: &Path, s: State) -> Result<(), String> {
    let bytes = serde_json::to_vec(&s).map_err(|e| e.to_string())?;
    crate::atomic(&dir.join("state.json"), &bytes).map_err(|e| format!("{}: {e}", dir.display()))
}

/// The cached manifest, checked again.
pub(crate) fn cached(dir: &Path, key: &str, channel: &str) -> Result<Accepted, String> {
    let bytes = crate::read(&dir.join("manifest.json"), TEXT_LIMIT).map_err(|e| format!("no saved manifest ({e})"))?;
    let sig = crate::read(&dir.join("manifest.sig"), SIG_LIMIT).map_err(|e| format!("no saved signature ({e})"))?;
    let s = state(dir);
    let manifest = verify_manifest(&bytes, &String::from_utf8_lossy(&sig), key, channel, s.seq)?;
    Ok(Accepted { manifest, checked: s.checked, stale: None })
}

/// Takes `bytes` (signed by `sig`) as the channel's manifest if it checks
/// out and is not older than one taken before; keeps it.
pub(crate) fn accept(dir: &Path, bytes: &[u8], sig: &str, key: &str, channel: &str, at: u64) -> Result<Manifest, String> {
    let mut s = state(dir);
    // Never one older than the newest taken (a hub rolled back).
    let manifest = verify_manifest(bytes, sig, key, channel, s.seq)?;
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let same = crate::read(&dir.join("manifest.json"), TEXT_LIMIT).is_ok_and(|b| b == bytes);
    if !same {
        // The signature first: a manifest without its own is never read.
        crate::atomic(&dir.join("manifest.sig"), sig.trim().as_bytes()).map_err(|e| e.to_string())?;
        crate::atomic(&dir.join("manifest.json"), bytes).map_err(|e| e.to_string())?;
    }
    s.seq = manifest.seq;
    s.checked = at;
    save_state(dir, s)?;
    Ok(manifest)
}

/// The channel's manifest: from the hub if it can be reached and checks
/// out, else the saved one (marked stale, with why).
pub(crate) fn refresh(hub: &str, dir: &Path, key: &str, channel: &str) -> Result<Accepted, String> {
    let fresh = (|| {
        let base = format!("v1/channel/{channel}");
        let bytes = fetch::get(hub, &format!("{base}/manifest.json"), TEXT_LIMIT)?;
        let sig = fetch::get(hub, &format!("{base}/manifest.sig"), SIG_LIMIT)?;
        let sig = String::from_utf8(sig).map_err(|_| "manifest.sig is not text".to_owned())?;
        accept(dir, &bytes, &sig, key, channel, now())
    })();
    match fresh {
        Ok(manifest) => Ok(Accepted { manifest, checked: now(), stale: None }),
        Err(why) => match cached(dir, key, channel) {
            Ok(a) => Ok(Accepted { stale: Some(why), ..a }),
            Err(_) => Err(why),
        },
    }
}

/// "3 minutes", "2 days": how long ago `then` was.
pub(crate) fn age(now: u64, then: u64) -> String {
    let s = now.saturating_sub(then);
    let (n, unit) = match s {
        0..60 => return "just now".into(),
        60..3600 => (s / 60, "minute"),
        3600..86400 => (s / 3600, "hour"),
        _ => (s / 86400, "day"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::super::fetch::test_server::{routes, serve};
    use super::*;
    use larp_net::Identity;

    pub(crate) fn manifest_json(channel: &str, seq: u64, extra: &str) -> Vec<u8> {
        format!(r#"{{"format":"gameroo-channel","version":1,"channel":"{channel}","seq":{seq},"published":1000{extra}}}"#)
            .into_bytes()
    }

    #[test]
    fn takes_only_signed_and_never_older() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("channel/stable");
        let key = Identity::generate().unwrap();
        let public = key.public_hex();
        let m5 = manifest_json("stable", 5, r#","notes":"five","future_field":{"x":1}"#);
        accept(&dir, &m5, &key.sign_hex(&m5), &public, "stable", 100).unwrap();
        let a = cached(&dir, &public, "stable").unwrap();
        assert_eq!((a.manifest.seq, a.checked), (5, 100));
        assert_eq!(a.manifest.notes, "five");
        // Older: refused, the newer kept.
        let m4 = manifest_json("stable", 4, "");
        assert!(accept(&dir, &m4, &key.sign_hex(&m4), &public, "stable", 200).unwrap_err().contains("older"));
        assert_eq!(cached(&dir, &public, "stable").unwrap().manifest.seq, 5);
        // Signed by another key, or for another channel, or not v1.
        let other = Identity::generate().unwrap();
        let m6 = manifest_json("stable", 6, "");
        assert!(accept(&dir, &m6, &other.sign_hex(&m6), &public, "stable", 200).unwrap_err().contains("not signed"));
        let beta = manifest_json("beta", 6, "");
        assert!(accept(&dir, &beta, &key.sign_hex(&beta), &public, "stable", 200).unwrap_err().contains("channel"));
        // Signed, but breaking the format's rules.
        let bad = manifest_json("stable", 6, r#","servers":[{"key":"ab","name":"x","join":"a.example.com:1","fingerprint":"ab"}]"#);
        assert!(accept(&dir, &bad, &key.sign_hex(&bad), &public, "stable", 200).is_err());
        let v2 = br#"{"format":"gameroo-channel","version":2,"channel":"stable","seq":9,"published":1}"#;
        assert!(accept(&dir, v2, &key.sign_hex(v2), &public, "stable", 200).is_err());
        // The same seq again is fine; a newer one moves on.
        accept(&dir, &m5, &key.sign_hex(&m5), &public, "stable", 300).unwrap();
        accept(&dir, &m6, &key.sign_hex(&m6), &public, "stable", 400).unwrap();
        assert_eq!(cached(&dir, &public, "stable").unwrap().manifest.seq, 6);
        // A cache tampered with is not used.
        fs::write(dir.join("manifest.json"), manifest_json("stable", 7, "")).unwrap();
        assert!(cached(&dir, &public, "stable").is_err());
    }

    #[test]
    fn falls_back_to_the_cache_when_offline_or_offered_older() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("channel/stable");
        let key = Identity::generate().unwrap();
        let public = key.public_hex();
        let m3 = manifest_json("stable", 3, "");
        let r = routes(&[
            ("/v1/channel/stable/manifest.json", &m3),
            ("/v1/channel/stable/manifest.sig", key.sign_hex(&m3).as_bytes()),
        ]);
        let hub = serve(r.clone());
        let a = refresh(&hub, &dir, &public, "stable").unwrap();
        assert!(a.stale.is_none() && a.manifest.seq == 3 && a.checked > 0);
        // The hub goes back to seq 2: the saved 3 is used, marked stale.
        let m2 = manifest_json("stable", 2, "");
        r.lock().unwrap().insert("/v1/channel/stable/manifest.json".into(), (200, m2.clone()));
        r.lock().unwrap().insert("/v1/channel/stable/manifest.sig".into(), (200, key.sign_hex(&m2).into_bytes()));
        let a = refresh(&hub, &dir, &public, "stable").unwrap();
        assert_eq!(a.manifest.seq, 3);
        assert!(a.stale.unwrap().contains("older"));
        // No hub at all: the cache.
        let a = refresh("http://127.0.0.1:9", &dir, &public, "stable").unwrap();
        assert!(a.stale.is_some() && a.manifest.seq == 3);
        // No hub and no cache: an error.
        assert!(refresh("http://127.0.0.1:9", &t.path().join("none"), &public, "stable").is_err());
    }

    #[test]
    fn ages_read_plainly() {
        assert_eq!(age(100, 90), "just now");
        assert_eq!(age(1000, 880), "2 minutes ago");
        assert_eq!(age(10_000, 6_400), "1 hour ago");
        assert_eq!(age(300_000, 0), "3 days ago");
    }
}
