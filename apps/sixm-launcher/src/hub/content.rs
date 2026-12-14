//! Downloaded content: the `forge` resource and `sixm-server.exe`, under
//! `%LOCALAPPDATA%\GameRooLauncher\content\<kind>\`:
//!   <sha256>\       one version, complete (made in a staging folder, then renamed)
//!   current.json    which version is live
//! The version before stays until a newer one is live; older ones go.
//! Before anything is downloaded, the `content\` folder shipped beside the
//! launcher (the seed) is used.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::forge::server::{EXE, RESOURCE};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Kind {
    /// The `forge` resource, unpacked.
    Forge,
    /// `sixm-server.exe`.
    Server,
}
impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Forge => RESOURCE,
            Kind::Server => "server",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub(crate) struct Current {
    pub sha256: String,
    /// The resource's version, or the server's release.
    pub version: String,
}

pub(crate) fn root(local: &Path) -> PathBuf {
    local.join(crate::SETTINGS_FOLDER).join("content")
}

/// The seed shipped beside the launcher.
pub(crate) fn seed(launcher: &Path) -> Option<PathBuf> {
    launcher.parent().map(|d| d.join("content"))
}

/// The live version of `kind`, and its folder, if it is there.
pub(crate) fn current(root: &Path, kind: Kind) -> Option<(Current, PathBuf)> {
    let dir = root.join(kind.name());
    let c: Current = crate::json(&dir.join("current.json")).ok()?;
    if !super::format::valid_sha256(&c.sha256) {
        return None;
    }
    let at = dir.join(&c.sha256);
    at.is_dir().then_some((c, at))
}

/// Makes `sha256` the live version of `kind`; `fill` writes its files into
/// an empty folder first (only when it isn't there yet). Gives whether
/// anything changed.
pub(crate) fn install(
    root: &Path,
    kind: Kind,
    sha256: &str,
    version: &str,
    fill: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<bool, String> {
    if !super::format::valid_sha256(sha256) {
        return Err(format!("{}: not a sha256", kind.name()));
    }
    let before = current(root, kind);
    if before.as_ref().is_some_and(|(c, _)| c.sha256 == sha256) {
        return Ok(false);
    }
    let dir = root.join(kind.name());
    let err = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    fs::create_dir_all(&dir).map_err(|e| err(&dir, e))?;
    let at = dir.join(sha256);
    if !at.is_dir() {
        let staging = tempfile::Builder::new().prefix(".staging-").tempdir_in(&dir).map_err(|e| err(&dir, e))?;
        fill(staging.path())?;
        fs::rename(staging.path(), &at).map_err(|e| err(&at, e))?;
        // Renamed away: nothing left for the guard to remove.
        let _ = staging.keep();
    }
    let c = Current { sha256: sha256.to_owned(), version: version.to_owned() };
    let bytes = serde_json::to_vec(&c).map_err(|e| e.to_string())?;
    crate::atomic(&dir.join("current.json"), &bytes).map_err(|e| err(&dir, e))?;
    let keep: Vec<String> = [Some(sha256.to_owned()), before.map(|(c, _)| c.sha256)].into_iter().flatten().collect();
    prune(&dir, &keep);
    Ok(true)
}

/// Removes every version but `keep` (and leftover staging folders). One in
/// use (a running server) stays, to go next time.
fn prune(dir: &Path, keep: &[String]) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let version = super::format::valid_sha256(&name) && !keep.contains(&name);
        if (version || name.starts_with(".staging-")) && e.file_type().is_ok_and(|t| t.is_dir()) {
            let _ = fs::remove_dir_all(e.path());
        }
    }
}

fn is_resource(p: &Path) -> bool {
    p.join("resource.toml").is_file()
}

/// The `forge` resource: downloaded, else the seed's.
pub(crate) fn forge_resource(root: &Path, launcher: &Path) -> Option<PathBuf> {
    current(root, Kind::Forge)
        .map(|(_, d)| d)
        .filter(|d| is_resource(d))
        .or_else(|| seed(launcher).map(|s| s.join(RESOURCE)).filter(|d| is_resource(d)))
}

/// `sixm-server.exe`: downloaded, else the seed's.
pub(crate) fn server_exe(root: &Path, launcher: &Path) -> Option<PathBuf> {
    current(root, Kind::Server)
        .map(|(_, d)| d.join(EXE))
        .filter(|p| p.is_file())
        .or_else(|| seed(launcher).map(|s| s.join("server").join(EXE)).filter(|p| p.is_file()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha(n: u8) -> String {
        format!("{n:02x}").repeat(32)
    }

    fn server(bytes: &'static [u8]) -> impl FnOnce(&Path) -> Result<(), String> {
        move |d: &Path| fs::write(d.join(EXE), bytes).map_err(|e| e.to_string())
    }

    #[test]
    fn keeps_the_live_and_previous_versions_only() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("content");
        assert!(current(&root, Kind::Server).is_none());
        assert!(install(&root, Kind::Server, &sha(1), "1", server(b"one")).unwrap());
        assert!(!install(&root, Kind::Server, &sha(1), "1", |_| panic!("already live")).unwrap());
        assert!(install(&root, Kind::Server, &sha(2), "2", server(b"two")).unwrap());
        let (c, dir) = current(&root, Kind::Server).unwrap();
        assert_eq!((c.version.as_str(), fs::read(dir.join(EXE)).unwrap()), ("2", b"two".to_vec()));
        assert!(root.join("server").join(sha(1)).is_dir(), "the previous one stays");
        install(&root, Kind::Server, &sha(3), "3", server(b"three")).unwrap();
        assert!(!root.join("server").join(sha(1)).exists(), "older ones go");
        assert!(root.join("server").join(sha(2)).is_dir());
        // A failed fill leaves the live version and no staging folder.
        assert!(install(&root, Kind::Server, &sha(4), "4", |_| Err("broken".into())).is_err());
        assert_eq!(current(&root, Kind::Server).unwrap().0.sha256, sha(3));
        let left: Vec<_> = fs::read_dir(root.join("server")).unwrap().flatten().map(|e| e.file_name()).collect();
        assert!(left.iter().all(|n| !n.to_string_lossy().starts_with(".staging")), "{left:?}");
        assert!(install(&root, Kind::Server, "../../x", "5", server(b"x")).is_err());
    }

    #[test]
    fn the_seed_is_used_until_something_is_downloaded() {
        let t = tempfile::tempdir().unwrap();
        let launcher = t.path().join("app/sixm-launcher.exe");
        let root = t.path().join("local/content");
        assert_eq!(forge_resource(&root, &launcher), None);
        assert_eq!(server_exe(&root, &launcher), None);
        let seed = t.path().join("app/content");
        fs::create_dir_all(seed.join("forge")).unwrap();
        fs::write(seed.join("forge/resource.toml"), "").unwrap();
        fs::create_dir_all(seed.join("server")).unwrap();
        fs::write(seed.join("server").join(EXE), "seed").unwrap();
        assert_eq!(forge_resource(&root, &launcher), Some(seed.join("forge")));
        assert_eq!(server_exe(&root, &launcher), Some(seed.join("server").join(EXE)));
        install(&root, Kind::Server, &sha(9), "18801", server(b"new")).unwrap();
        install(&root, Kind::Forge, &sha(8), "2026.12.14-1", |d| fs::write(d.join("resource.toml"), "").map_err(|e| e.to_string()))
            .unwrap();
        assert_eq!(server_exe(&root, &launcher), Some(root.join("server").join(sha(9)).join(EXE)));
        assert_eq!(forge_resource(&root, &launcher), Some(root.join("forge").join(sha(8))));
    }
}
