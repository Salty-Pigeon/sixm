//! Test players a resource may start on this machine (`testbots.add` and the
//! rest, [`crate::resources`]): each is this program run again as `bot
//! 127.0.0.1:<port> --name <name> --gameroo`, a headless client that joins
//! like anyone else. For trying a gamemode alone.
//!
//! Off unless the host says how many there may be (`test_bots` in
//! server.toml): a bot takes a player's slot, and everyone sees it. A bot
//! leaves when it is removed, and by itself when the server stops.

use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};

/// The most `test_bots` can allow.
pub const MOST: usize = 32;

struct State {
    max: usize,
    port: u16,
    bots: Vec<(String, Child)>,
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();

fn state() -> Option<std::sync::MutexGuard<'static, State>> {
    STATE.get().map(|s| s.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Said once, before the resources start: how many bots there may be, and
/// where the server listens (`bind`).
pub fn configure(max: usize, bind: &str) {
    let port = bind.parse::<std::net::SocketAddr>().map_or(30120, |a| a.port());
    let _ = STATE.set(Mutex::new(State { max: max.min(MOST), port, bots: Vec::new() }));
}

/// A name a bot may have: 1 to 16 letters, digits, `-` and `_`, not starting
/// with a `-`. It goes into a command line and a file name.
pub fn valid_name(name: &str) -> bool {
    (1..=16).contains(&name.len())
        && !name.starts_with('-')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Why a bot called `name` can't be started now, with `running` of them
/// already and `max` allowed.
fn refusal(name: &str, running: &[&str], max: usize) -> Option<String> {
    if max == 0 {
        Some("test bots are off: set test_bots in server.toml".into())
    } else if !valid_name(name) {
        Some("a bot's name is 1 to 16 letters, digits, - or _".into())
    } else if running.contains(&name) {
        Some(format!("{name} is here already"))
    } else if running.len() >= max {
        Some(format!("{max} test bots at most (test_bots in server.toml)"))
    } else {
        None
    }
}

/// Forgets the bots whose program has ended (kicked, or it failed to join).
fn reap(s: &mut State) {
    s.bots.retain_mut(|(_, child)| matches!(child.try_wait(), Ok(None)));
}

pub fn max() -> usize {
    state().map_or(0, |s| s.max)
}

pub fn list() -> Vec<String> {
    let Some(mut s) = state() else { return Vec::new() };
    reap(&mut s);
    s.bots.iter().map(|(name, _)| name.clone()).collect()
}

pub fn add(name: &str) -> Result<(), String> {
    let Some(mut s) = state() else { return Err("test bots are off: set test_bots in server.toml".into()) };
    reap(&mut s);
    let running: Vec<&str> = s.bots.iter().map(|(n, _)| n.as_str()).collect();
    if let Some(why) = refusal(name, &running, s.max) {
        return Err(why);
    }
    // Each keeps its key, so it is the same player every time.
    std::fs::create_dir_all("test-bots").map_err(|e| format!("test-bots: {e}"))?;
    let program = std::env::current_exe().map_err(|e| e.to_string())?;
    let child = Command::new(program)
        .args(["bot", &format!("127.0.0.1:{}", s.port), "--name", name, "--gameroo", "--ping", "0"])
        .args(["--key", &format!("test-bots/{name}.key")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("the bot didn't start: {e}"))?;
    s.bots.push((name.to_owned(), child));
    Ok(())
}

pub fn remove(name: &str) -> bool {
    let Some(mut s) = state() else { return false };
    let Some(i) = s.bots.iter().position(|(n, _)| n == name) else { return false };
    let (_, mut child) = s.bots.remove(i);
    let _ = child.kill();
    let _ = child.wait();
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_plain_and_short() {
        for ok in ["bot1", "a", "Bot_2-x", "0123456789abcdef"] {
            assert!(valid_name(ok), "{ok}");
        }
        for bad in ["", "0123456789abcdefg", "bot 1", "bot/1", "..", "bot\"", "--key", "b\u{e9}"] {
            assert!(!valid_name(bad), "{bad}");
        }
    }

    #[test]
    fn a_bot_is_refused_with_the_reason() {
        assert!(refusal("bot1", &[], 0).unwrap().contains("off"));
        assert!(refusal("bot 1", &[], 4).unwrap().contains("name"));
        assert!(refusal("bot1", &["bot1"], 4).unwrap().contains("already"));
        assert!(refusal("bot3", &["bot1", "bot2"], 2).unwrap().contains("at most"));
        assert_eq!(refusal("bot3", &["bot1", "bot2"], 3), None);
    }

    #[test]
    fn nothing_is_here_until_the_host_says_so() {
        // (the server's start sets it; a test binary never does)
        assert_eq!((max(), list().len()), (0, 0));
        assert!(add("bot1").is_err());
        assert!(!remove("bot1"));
    }
}
