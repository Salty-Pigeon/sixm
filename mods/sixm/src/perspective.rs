//! VODKA and larp sample F7 through the runner's GetAsyncKeyState import.
//! The runner saves first_person before applying it. Read that choice
//! instead of inferring it from a scripted camera.
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct View {
    lock: Option<(String, bool)>,
    restore: Option<bool>,
    press: Option<Instant>,
    check: Option<Instant>,
    attempts: u8,
}

static VIEW: LazyLock<Mutex<View>> = LazyLock::new(Default::default);

fn setting(text: &str) -> Option<bool> {
    text.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        if key.trim() != "first_person" {
            return None;
        }
        match value.trim() {
            "on" => Some(true),
            "off" | "default" => Some(false),
            _ => None,
        }
    })
}

fn current() -> Option<bool> {
    let data = std::env::var_os("LARP_DATA_DIR")
        .filter(|p| !p.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| Some(crate::crash::logs()?.parent()?.join("data")))?;
    setting(&std::fs::read_to_string(data.join("7952987A/settings.ini")).ok()?)
}

impl View {
    fn key(&self, now: Instant) -> Option<bool> {
        if let Some(start) = self.press {
            let elapsed = now.duration_since(start);
            // A release on both sides of one rising edge.
            if elapsed < Duration::from_millis(300) {
                return Some((50..200).contains(&elapsed.as_millis()));
            }
        }
        self.lock.as_ref().map(|_| false)
    }

    fn release(&mut self, owner: &str) {
        if self.lock.as_ref().is_some_and(|(name, _)| name == owner) {
            self.lock = None;
            self.attempts = 0;
            if self.press.is_none() {
                self.check = None;
            }
        }
    }

    fn update(&mut self, now: Instant, read: impl FnOnce() -> Option<bool>) {
        if self.check.is_some_and(|deadline| now < deadline) {
            return;
        }
        self.press = None;
        let Some(want) = self.lock.as_ref().map(|(_, first)| *first).or(self.restore) else {
            return;
        };
        self.check = Some(now + Duration::from_secs(1));
        let actual = read();
        if actual == Some(want) {
            self.attempts = 0;
            if self.lock.is_none() {
                self.restore = None;
                self.check = None;
            }
        } else if self.attempts >= 2 {
            // A missing or unwritable profile must never cause endless toggles.
            *self = Self::default();
        } else {
            self.attempts += 1;
            self.press = actual.map(|_| now);
        }
    }
}

pub fn runner_key() -> Option<bool> {
    VIEW.lock()
        .unwrap_or_else(|e| e.into_inner())
        .key(Instant::now())
}

pub fn tick() {
    let mut view = VIEW.lock().unwrap_or_else(|e| e.into_inner());
    if view.lock.is_some() || view.restore.is_some() {
        view.update(Instant::now(), current);
    }
}

pub fn release(owner: &str) {
    VIEW.lock()
        .unwrap_or_else(|e| e.into_inner())
        .release(owner);
}

pub fn request(owner: &str, mode: Option<&str>) -> bool {
    let Some(mode) = mode else {
        release(owner);
        return true;
    };
    if !crate::game_input::reads_runner_keys() || std::env::var_os("LARP_FIRST_PERSON").is_some() {
        return false;
    }
    let mut view = VIEW.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    if mode == "toggle" {
        if view.lock.is_some() || view.restore.is_some() || view.check.is_some_and(|t| t > now) {
            return false;
        }
        view.press = Some(now);
        view.check = Some(now + Duration::from_millis(350));
        return true;
    }
    if !matches!(mode, "first" | "third")
        || view.lock.as_ref().is_some_and(|(name, _)| name != owner)
    {
        return false;
    }
    if view.restore.is_none() {
        let Some(first) = current() else { return false };
        view.restore = Some(first);
    }
    view.lock = Some((owner.to_owned(), mode == "first"));
    view.attempts = 0;
    if view.press.is_none() {
        view.check = None;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_edge_and_the_original_choice_returns() {
        let mut v = View {
            lock: Some(("ph".into(), false)),
            restore: Some(true),
            ..View::default()
        };
        let t = Instant::now();
        v.update(t, || Some(true));
        assert_eq!(v.key(t), Some(false));
        assert_eq!(v.key(t + Duration::from_millis(100)), Some(true));
        assert_eq!(v.key(t + Duration::from_millis(400)), Some(false));
        v.release("other");
        assert!(v.lock.is_some());
        v.release("ph");
        v.update(t + Duration::from_secs(1), || Some(false));
        assert_eq!(v.key(t + Duration::from_millis(1100)), Some(true));
        v.update(t + Duration::from_secs(2), || Some(true));
        assert_eq!(v.key(t + Duration::from_secs(2)), None);
        assert_eq!(v.restore, None);
    }

    #[test]
    fn matching_view_blocks_manual_switches_without_toggling() {
        let mut v = View {
            lock: Some(("mode".into(), true)),
            restore: Some(true),
            ..View::default()
        };
        let t = Instant::now();
        v.update(t, || Some(true));
        assert_eq!(v.key(t + Duration::from_millis(100)), Some(false));
        v.release("mode");
        v.update(t, || Some(true));
        assert_eq!(v.key(t + Duration::from_millis(100)), None);
        assert!(v.restore.is_none());
    }

    #[test]
    fn reads_the_saved_choice_only() {
        assert_eq!(
            setting("; first_person = off\nfirst_person_fov = 90\nfirst_person = on"),
            Some(true)
        );
        assert_eq!(setting("first_person = default"), Some(false));
        assert_eq!(setting("first_person = off"), Some(false));
        assert_eq!(setting("first_person_fov = 90"), None);
    }
}
