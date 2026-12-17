//! The hub for the window: checks run on threads and their results come
//! back as messages, like the window's other tasks. One check (the
//! manifest, then content and the launcher's own update) and one server
//! list request and one round of pings at a time.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use super::channel::{self, Accepted};
use super::format::LiveServer;
use super::{LauncherUpdate, content, live, update_content, update_launcher};
use crate::RELEASE_KEY;

/// How often the server list is asked for while the PLAY tab shows.
pub(crate) const LIVE_EVERY: Duration = Duration::from_secs(20);
/// How often the servers are pinged while the PLAY tab shows.
pub(crate) const PING_EVERY: Duration = Duration::from_secs(25);

pub(crate) enum Msg {
    Manifest(Box<Result<Accepted, String>>),
    Live(Result<Vec<LiveServer>, String>),
    /// A server's ping (join address, ms; `None`: no answer).
    Ping(String, Option<u32>),
    /// The round of pings is over.
    Pinged,
    /// What, bytes done, bytes in all.
    Progress(String, u64, u64),
    Note(bool, String),
    Launcher(LauncherUpdate),
    /// The check is over (content may have changed).
    Done,
}

pub(crate) struct Hub {
    pub url: String,
    pub channel: String,
    local: PathBuf,
    exe: PathBuf,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    pub checking: bool,
    /// The hub has been asked once (reachable or not).
    answered: bool,
    live_busy: bool,
    live_asked: Option<Instant>,
    ping_busy: bool,
    ping_asked: Option<Instant>,
    /// The manifest in use, if any has checked out.
    pub accepted: Option<Accepted>,
    /// Why there is none (the hub unreachable and nothing saved).
    pub error: Option<String>,
    /// The live listings: `None` before the first answer; `Err` when the hub
    /// couldn't be reached last time.
    pub live: Option<Result<Vec<LiveServer>, String>>,
    /// The last ping to each server, by join address (`None`: no answer).
    pub pings: HashMap<String, Option<u32>>,
    /// The keys of the servers the hub shows only its admins: the signed-in
    /// account's, set by the window.
    pub staff: Vec<String>,
    pub progress: Option<(String, u64, u64)>,
    pub launcher: LauncherUpdate,
}

impl Hub {
    pub fn new(url: String, channel: String, local: PathBuf, exe: PathBuf) -> Self {
        let (tx, rx) = mpsc::channel();
        let accepted = channel::cached(&channel::dir(&local, &channel), RELEASE_KEY, &channel).ok();
        Self {
            url,
            channel,
            local,
            exe,
            tx,
            rx,
            checking: false,
            answered: false,
            live_busy: false,
            live_asked: None,
            ping_busy: false,
            ping_asked: None,
            accepted,
            error: None,
            live: None,
            pings: HashMap::new(),
            staff: Vec::new(),
            progress: None,
            launcher: LauncherUpdate::Current,
        }
    }

    pub fn content_root(&self) -> PathBuf {
        content::root(&self.local)
    }

    /// Checks the channel, then brings content and the launcher up to date.
    pub fn check(&mut self) {
        if self.checking {
            return;
        }
        self.checking = true;
        let (tx, hub, ch, local, exe) = (self.tx.clone(), self.url.clone(), self.channel.clone(), self.local.clone(), self.exe.clone());
        std::thread::spawn(move || {
            let got = channel::refresh(&hub, &channel::dir(&local, &ch), RELEASE_KEY, &ch);
            let m = got.as_ref().ok().map(|a| a.manifest.clone());
            let _ = tx.send(Msg::Manifest(Box::new(got)));
            if let Some(m) = m {
                let mut progress = |what: &str, done, total| {
                    let _ = tx.send(Msg::Progress(what.to_owned(), done, total));
                };
                let mut note = |text| {
                    let _ = tx.send(Msg::Note(true, text));
                };
                if let Err(e) = update_content(&hub, &content::root(&local), &m, &mut note, &mut progress) {
                    let _ = tx.send(Msg::Note(false, format!("Content update failed: {e}")));
                }
                match update_launcher(&hub, &exe, &m, &mut progress) {
                    Ok(u) => {
                        let _ = tx.send(Msg::Launcher(u));
                    }
                    Err(e) => {
                        let _ = tx.send(Msg::Note(false, format!("Launcher update failed: {e}")));
                    }
                }
            }
            let _ = tx.send(Msg::Done);
        });
    }

    /// Asks for the server list now and then while `visible`.
    pub fn tick_live(&mut self, visible: bool) {
        let due = self.live_asked.is_none_or(|t| t.elapsed() >= LIVE_EVERY);
        if !visible || !due || self.live_busy {
            return;
        }
        let Some(a) = &self.accepted else { return };
        if a.manifest.servers.is_empty() && self.staff.is_empty() {
            return;
        }
        self.live_busy = true;
        self.live_asked = Some(Instant::now());
        let (tx, hub) = (self.tx.clone(), self.url.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Live(live::fetch(&hub)));
        });
    }

    /// Asks for the server list, and pings, at the next tick.
    pub fn refresh_live(&mut self) {
        self.live_asked = None;
        self.ping_asked = None;
    }

    /// The addresses the cards join at now.
    fn joins(&self) -> Vec<String> {
        let Some(a) = &self.accepted else { return Vec::new() };
        let live = match &self.live {
            Some(Ok(l)) => Some(l.as_slice()),
            _ => None,
        };
        let mut joins: Vec<String> = live::cards(&a.manifest, live, &HashMap::new(), &self.staff).into_iter().map(|c| c.join).collect();
        joins.sort();
        joins.dedup();
        joins
    }

    /// Pings the servers now and then while `visible`, and at once when one
    /// has no ping yet (a new address). Each on its own thread: the name
    /// lookups and the waits never hold the window up.
    pub fn tick_ping(&mut self, visible: bool) {
        if !visible || self.ping_busy {
            return;
        }
        let joins = self.joins();
        let due = self.ping_asked.is_none_or(|t| t.elapsed() >= PING_EVERY);
        if joins.is_empty() || !(due || joins.iter().any(|j| !self.pings.contains_key(j))) {
            return;
        }
        self.pings.retain(|j, _| joins.contains(j));
        self.ping_busy = true;
        self.ping_asked = Some(Instant::now());
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            std::thread::scope(|s| {
                for join in joins {
                    let tx = tx.clone();
                    s.spawn(move || {
                        let ms = live::measure(&join);
                        let _ = tx.send(Msg::Ping(join, ms));
                    });
                }
            });
            let _ = tx.send(Msg::Pinged);
        });
    }

    /// Takes in what the threads said; gives the log lines (good?, text)
    /// and whether a check ended.
    pub fn poll(&mut self) -> (Vec<(bool, String)>, bool) {
        let mut said = Vec::new();
        let mut ended = false;
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Manifest(r) => {
                    self.answered = true;
                    match *r {
                        Ok(a) => {
                            let first = self.accepted.as_ref().is_none_or(|old| old.manifest.seq != a.manifest.seq);
                            if let Some(why) = &a.stale {
                                said.push((false, format!("The hub's channel could not be checked ({why}); using the saved one.")));
                            } else if first {
                                said.push((true, format!("Channel {} checked: update {}.", self.channel, a.manifest.seq)));
                            }
                            self.error = None;
                            self.accepted = Some(a);
                            self.refresh_live();
                        }
                        Err(e) => {
                            said.push((false, format!("The hub could not be reached: {e}")));
                            self.error = Some(e);
                        }
                    }
                }
                Msg::Live(r) => {
                    self.live_busy = false;
                    self.live = Some(r);
                }
                Msg::Ping(join, ms) => {
                    self.pings.insert(join, ms);
                }
                Msg::Pinged => self.ping_busy = false,
                Msg::Progress(what, done, total) => {
                    self.progress = (done < total).then_some((what, done, total));
                }
                Msg::Note(good, text) => said.push((good, text)),
                Msg::Launcher(u) => self.launcher = u,
                Msg::Done => {
                    self.checking = false;
                    self.progress = None;
                    ended = true;
                }
            }
        }
        (said, ended)
    }

    /// Whether the hub answered last time it was asked.
    pub fn reachable(&self) -> Option<bool> {
        if !self.answered {
            return None;
        }
        Some(self.error.is_none() && self.accepted.as_ref().is_some_and(|a| a.stale.is_none()))
    }
}
