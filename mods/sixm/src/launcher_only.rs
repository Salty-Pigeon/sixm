//! GameRoo is played from the GameRoo Launcher, on GameRoo's servers:
//! - the launcher leaves a ticket (`gameroo-launch.txt`, the time it started
//!   the game) beside the server to join. A game started any other way is
//!   told so and closed once its world is up, and joins nothing;
//! - F8 opens FasterMP's settings, never the server browser (`menu`);
//! - the console can't look for or join other servers (`lib.rs`); the
//!   launcher's `join <address> <fingerprint>` still works.
//!
//! A reload in a running game (an update, a mode switch) is no new start: the
//! rejoin note it leaves (`net::REJOIN_FILE`) lets it through.

use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use larp_mod_api::{Mod, game};

use crate::world;

/// On in this fork's builds.
pub const LOCKED: bool = true;
/// What the launcher leaves for the next start, and how long it is good for.
pub const TICKET_FILE: &str = "gameroo-launch.txt";
const TICKET_FOR: u64 = 15 * 60;
/// How long the player is told before the game closes.
const CLOSE_AFTER: Duration = Duration::from_secs(12);
const TOLD: &str = "GameRoo is played from the GameRoo Launcher: open it (restart it if it has an update ready) and press Play on a server. The game closes in a few seconds.";

#[derive(Clone, Copy, PartialEq, Debug)]
enum Verdict {
    /// Not checked yet (before load), or started by the launcher.
    Allowed,
    /// Started some other way: told at `Some(when)`, then closed.
    Refused(Option<Instant>),
}

static VERDICT: Mutex<Verdict> = Mutex::new(Verdict::Allowed);

fn verdict() -> std::sync::MutexGuard<'static, Verdict> {
    VERDICT.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether a ticket written at `written` (unix seconds) is good `now`.
fn fresh(written: Option<u64>, now: u64) -> bool {
    written.is_some_and(|t| t <= now + 60 && now.saturating_sub(t) <= TICKET_FOR)
}

/// At load, before the last server is joined: whether this start may go on.
/// The ticket is taken, so it lets one start through.
pub fn at_load(m: &Mod, reloaded: bool) -> bool {
    if !LOCKED {
        return true;
    }
    let path = m.data_dir().join(TICKET_FILE);
    let written = std::fs::read_to_string(&path).ok().and_then(|t| t.trim().parse::<u64>().ok());
    let _ = std::fs::remove_file(&path);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let ok = reloaded || fresh(written, now);
    if !ok {
        m.log("gameroo: not started by the GameRoo Launcher: no server is joined, and the game closes");
        *verdict() = Verdict::Refused(None);
    }
    ok
}

/// Whether this game was refused (it joins nothing).
pub fn refused() -> bool {
    LOCKED && matches!(*verdict(), Verdict::Refused(_))
}

/// Each tick: a refused game is told, once its world is up, then closed.
pub fn tick(m: &Mod) {
    let Verdict::Refused(told) = *verdict() else { return };
    match told {
        None => {
            if game::player_ped(m).is_some() && world::screen_faded_in(m) {
                crate::ui::notify(m, TOLD, CLOSE_AFTER.as_millis() as u32);
                *verdict() = Verdict::Refused(Some(Instant::now()));
            }
        }
        Some(at) if at.elapsed() >= CLOSE_AFTER => {
            m.log("gameroo: closing the game (not started by the GameRoo Launcher)");
            close_game();
        }
        Some(_) => {}
    }
}

#[cfg(windows)]
fn close_game() {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
    // SAFETY: ends this process, as the game's own close does.
    unsafe {
        TerminateProcess(GetCurrentProcess(), 0);
    }
}

#[cfg(not(windows))]
fn close_game() {
    std::process::exit(0);
}

/// Console commands that look for or join servers other than the launcher's.
pub fn console_refuses(command: &str, args: &[&str]) -> Option<&'static str> {
    if !LOCKED {
        return None;
    }
    match command {
        "connect" | "site" => Some("On GameRoo, servers are joined from the GameRoo Launcher."),
        // The launcher joins with an address and its certificate's fingerprint.
        "join" if args.len() != 2 => Some("On GameRoo, servers are joined from the GameRoo Launcher."),
        "join" if refused() => Some("Start GameRoo from the GameRoo Launcher."),
        "autojoin" if args.first() == Some(&"off") => Some("On GameRoo, the launcher's server is always joined."),
        "menu" if args.first().is_none_or(|a| *a != "close") => Some("On GameRoo there is no server browser: F8 opens FasterMP's settings."),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ticket_is_good_for_a_while() {
        let now = 1_000_000;
        assert!(fresh(Some(now), now));
        assert!(fresh(Some(now - TICKET_FOR), now));
        assert!(!fresh(Some(now - TICKET_FOR - 1), now));
        assert!(fresh(Some(now + 30), now), "a clock a little ahead");
        assert!(!fresh(Some(now + 3600), now));
        assert!(!fresh(None, now));
    }

    #[test]
    fn the_console_joins_only_as_the_launcher_does() {
        assert!(console_refuses("connect", &["1.2.3.4"]).is_some());
        assert!(console_refuses("site", &["https://example.com"]).is_some());
        assert!(console_refuses("join", &["2"]).is_some(), "a listed server's number");
        assert!(console_refuses("join", &["a.example.com:30120", "ab"]).is_none(), "address and fingerprint");
        assert!(console_refuses("menu", &[]).is_some() && console_refuses("menu", &["open"]).is_some());
        assert!(console_refuses("menu", &["close"]).is_none());
        assert!(console_refuses("autojoin", &["off"]).is_some() && console_refuses("autojoin", &[]).is_none());
        assert!(console_refuses("players", &[]).is_none());
    }
}
