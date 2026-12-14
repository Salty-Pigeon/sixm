//! The launcher replacing itself: the new one is downloaded beside it as
//! `GameRoo Launcher.new.exe` and checked; on Restart the running one becomes
//! `GameRoo Launcher.old.exe` (Windows lets a running program be renamed, not
//! deleted), the new one takes its place, under the running one's name, and
//! is started. The next start deletes the old one.

use std::fs;
use std::path::{Path, PathBuf};

use super::format::FileRef;

pub(crate) const NEW: &str = "GameRoo Launcher.new.exe";
pub(crate) const OLD: &str = "GameRoo Launcher.old.exe";

pub(crate) fn new_file(exe: &Path) -> PathBuf {
    exe.with_file_name(NEW)
}
pub(crate) fn old_file(exe: &Path) -> PathBuf {
    exe.with_file_name(OLD)
}

/// Deletes what a restart left behind.
pub(crate) fn clean_up(exe: &Path) {
    let old = old_file(exe);
    if old != exe {
        let _ = fs::remove_file(old);
    }
}

/// Whether files can be made beside the launcher.
pub(crate) fn writable(exe: &Path) -> bool {
    exe.parent().is_some_and(|d| tempfile::tempfile_in(d).is_ok())
}

/// Whether the update `file` is already downloaded and checked.
pub(crate) fn ready(exe: &Path, file: &FileRef) -> bool {
    super::fetch::matches(&new_file(exe), file)
}

/// Puts the checked `bytes` beside the launcher as the new one.
pub(crate) fn stage(exe: &Path, bytes: &[u8]) -> Result<PathBuf, String> {
    let new = new_file(exe);
    crate::atomic(&new, bytes).map_err(|e| format!("{}: {e}", new.display()))?;
    Ok(new)
}

/// Swaps the new launcher in: `exe` → `.old`, `.new` → `exe`. Put back as it
/// was if the second step fails.
pub(crate) fn swap(exe: &Path) -> Result<(), String> {
    let (new, old) = (new_file(exe), old_file(exe));
    if !new.is_file() {
        return Err("No downloaded update to install.".into());
    }
    if old.exists() {
        fs::remove_file(&old).map_err(|e| format!("Could not remove {}: {e}", old.display()))?;
    }
    fs::rename(exe, &old).map_err(|e| format!("Could not move the launcher aside: {e}"))?;
    if let Err(e) = fs::rename(&new, exe) {
        let _ = fs::rename(&old, exe);
        return Err(format!("Could not put the new launcher in place: {e}"));
    }
    Ok(())
}

/// Swaps and starts the new launcher. The caller exits after.
pub(crate) fn restart(exe: &Path) -> Result<(), String> {
    swap(exe)?;
    std::process::Command::new(exe)
        .current_dir(exe.parent().unwrap_or(Path::new(".")))
        .spawn()
        .map_err(|e| format!("The launcher was updated but could not be started again: {e}. Start it yourself."))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swaps_in_the_new_one_and_cleans_up_after() {
        let t = tempfile::tempdir().unwrap();
        let exe = t.path().join("sixm-launcher.exe");
        fs::write(&exe, "v1").unwrap();
        assert!(swap(&exe).is_err(), "nothing downloaded");
        assert_eq!(fs::read_to_string(&exe).unwrap(), "v1");
        assert!(writable(&exe));
        let bytes = b"v2".to_vec();
        let file = FileRef { name: "sixm-launcher.exe".into(), sha256: larp_net::update::sha256_hex(&bytes), size: 2 };
        assert!(!ready(&exe, &file));
        stage(&exe, &bytes).unwrap();
        assert!(ready(&exe, &file));
        // An old one from a restart before is replaced.
        fs::write(old_file(&exe), "v0").unwrap();
        swap(&exe).unwrap();
        assert_eq!(fs::read_to_string(&exe).unwrap(), "v2");
        assert_eq!(fs::read_to_string(old_file(&exe)).unwrap(), "v1");
        assert!(!new_file(&exe).exists());
        clean_up(&exe);
        assert!(!old_file(&exe).exists());
        assert_eq!(fs::read_to_string(&exe).unwrap(), "v2");
    }

    #[test]
    fn a_tampered_download_is_not_ready() {
        let t = tempfile::tempdir().unwrap();
        let exe = t.path().join("sixm-launcher.exe");
        fs::write(&exe, "v1").unwrap();
        let file = FileRef { name: "sixm-launcher.exe".into(), sha256: larp_net::update::sha256_hex(b"v2"), size: 2 };
        stage(&exe, b"v3").unwrap();
        assert!(!ready(&exe, &file));
    }
}
