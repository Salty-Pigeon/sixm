//! A game server's requests to a GameRoo hub (`apps/gameroo-hub`, its
//! `/v1/game/...` routes): signed with the server's key, the same key that
//! signs its heartbeats, so the hub knows which official server asks.
//!
//! Each request carries four headers:
//! - [`KEY`]: the server's public key (hex);
//! - [`TIME`]: unix seconds (the hub takes [`CLOCK_SLACK`] either way);
//! - [`NONCE`]: 16 random bytes, hex, never used twice;
//! - [`SIG`]: the key's signature of [`message`]: the purpose, the key, the
//!   time, the nonce, the method, the path and the body's SHA-256, a line each.
//!
//! The purpose line keeps the signature from being taken for anything else
//! the key signs (a heartbeat is JSON, so starts with `{`).

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ring::rand::{SecureRandom, SystemRandom};

use crate::tls::hex;
use crate::{Error, Identity};

pub const KEY: &str = "x-gameroo-key";
pub const TIME: &str = "x-gameroo-time";
pub const NONCE: &str = "x-gameroo-nonce";
pub const SIG: &str = "x-gameroo-sig";
/// What the signed message starts with.
pub const DOMAIN: &str = "gameroo-game-request";
/// How far a request's time may be from the hub's clock, in seconds.
pub const CLOCK_SLACK: u64 = 300;

/// The SHA-256 of `bytes`, hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(ring::digest::digest(&ring::digest::SHA256, bytes).as_ref())
}

/// What is signed for one request. `path` is the URL's path, without the
/// hub's address or a query (`/v1/game/lookup`).
pub fn message(key: &str, time: u64, nonce: &str, method: &str, path: &str, body: &[u8]) -> Vec<u8> {
    format!("{DOMAIN}\n{key}\n{time}\n{nonce}\n{}\n{path}\n{}", method.to_ascii_uppercase(), sha256_hex(body)).into_bytes()
}

/// A new nonce: 16 random bytes, hex.
pub fn nonce() -> Result<String, Error> {
    let mut b = [0u8; 16];
    SystemRandom::new().fill(&mut b).map_err(|_| Error::Key("no randomness".into()))?;
    Ok(hex(&b))
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// The four headers for a request, signed by `identity` at `time`.
pub fn headers(identity: &Identity, time: u64, nonce: &str, method: &str, path: &str, body: &[u8]) -> [(&'static str, String); 4] {
    let key = identity.public_hex();
    let sig = identity.sign_hex(&message(&key, time, nonce, method, path, body));
    [(KEY, key), (TIME, time.to_string()), (NONCE, nonce.to_owned()), (SIG, sig)]
}

/// A hub's answer: its status and body.
#[derive(Debug)]
pub struct Answer {
    pub status: u16,
    pub body: String,
}

/// Sends a signed request to the hub at `hub` (its address, such as
/// `https://hub.example.com`) and returns its answer, whatever the status.
/// Blocks for the request (at most `timeout`). An error is only a request
/// that got no answer.
pub fn call(hub: &str, identity: &Identity, method: &str, path: &str, body: Option<&[u8]>, timeout: Duration) -> Result<Answer, Error> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(timeout)).http_status_as_error(false).build().into();
    let url = format!("{}{path}", hub.trim_end_matches('/'));
    let bytes = body.unwrap_or_default();
    let signed = headers(identity, now(), &nonce()?, method, path, bytes);
    let failed = |e: ureq::Error| Error::Io(format!("the hub: {e}"));
    let mut r = match method {
        "GET" | "DELETE" => {
            let mut req = if method == "GET" { agent.get(&url) } else { agent.delete(&url) };
            for (k, v) in &signed {
                req = req.header(*k, v);
            }
            req.call().map_err(failed)?
        }
        _ => {
            let mut req = if method == "PUT" { agent.put(&url) } else { agent.post(&url) };
            for (k, v) in &signed {
                req = req.header(*k, v);
            }
            req.header("Content-Type", "application/json").send(bytes).map_err(failed)?
        }
    };
    let status = r.status().as_u16();
    let body = r.body_mut().with_config().limit(1 << 20).read_to_string().map_err(|e| Error::Io(format!("the hub: {e}")))?;
    Ok(Answer { status, body })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_signed_whole() {
        let id = Identity::generate().unwrap();
        let n = nonce().unwrap();
        assert_eq!(n.len(), 32);
        assert_ne!(n, nonce().unwrap());
        let [(_, key), (_, time), (_, nonce), (_, sig)] = headers(&id, 1000, &n, "put", "/v1/game/profile/7", b"{}");
        assert_eq!((key.as_str(), time.as_str(), nonce.as_str()), (id.public_hex().as_str(), "1000", n.as_str()));
        let signed = message(&key, 1000, &n, "PUT", "/v1/game/profile/7", b"{}");
        assert!(String::from_utf8(signed.clone()).unwrap().starts_with("gameroo-game-request\n"));
        assert!(crate::identity::verify(&key, &signed, &sig));
        // Any part changed: not this signature.
        for other in [
            message(&key, 1001, &n, "PUT", "/v1/game/profile/7", b"{}"),
            message(&key, 1000, &n, "GET", "/v1/game/profile/7", b"{}"),
            message(&key, 1000, &n, "PUT", "/v1/game/profile/8", b"{}"),
            message(&key, 1000, &n, "PUT", "/v1/game/profile/7", b"{ }"),
            message(&key, 1000, "00", "PUT", "/v1/game/profile/7", b"{}"),
        ] {
            assert!(!crate::identity::verify(&key, &other, &sig));
        }
    }
}
