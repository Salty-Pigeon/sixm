//! The GameRoo hub (GAMEROO-HUB.md): the official server list and updates
//! (the launcher, `sixm.dll`, `sixm-server.exe`, the `forge` resource), all
//! named in one channel manifest signed with the release key; and the
//! player's optional account there (ccount).
//!
//! The hub's address is fixed into the build (`GAMEROO_HUB`); it is never in
//! the source. A build without one, and no developer override, works as
//! before: GitHub updates and a server box.

pub(crate) mod account;
pub(crate) mod channel;
pub(crate) mod community;
pub(crate) mod content;
pub(crate) mod fetch;
pub(crate) mod format;
pub(crate) mod live;
pub(crate) mod pools;
pub(crate) mod queue;
pub(crate) mod selfupdate;
pub(crate) mod worker;

use std::path::Path;

use crate::{LAUNCHER_RELEASE, Profile, RELEASE_KEY};
use content::Kind;
use format::{Manifest, Release, valid_channel};

/// The hub this build was made for, if any.
pub(crate) const BAKED: Option<&str> = option_env!("GAMEROO_HUB");
pub(crate) const DEFAULT_CHANNEL: &str = "stable";

/// A hub address: http(s), one word.
pub(crate) fn valid_url(s: &str) -> bool {
    (s.starts_with("https://") || s.starts_with("http://"))
        && s.len() <= 200
        && s.chars().all(|c| c.is_ascii_graphic())
}

/// The hub to use: the developer override, else the one built in.
pub(crate) fn url(p: &Profile) -> Option<String> {
    p.hub
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(BAKED.map(str::trim))
        .filter(|s| valid_url(s))
        .map(|s| s.trim_end_matches('/').to_owned())
}

pub(crate) fn channel(p: &Profile) -> String {
    p.channel
        .as_deref()
        .map(str::trim)
        .filter(|c| valid_channel(c))
        .unwrap_or(DEFAULT_CHANNEL)
        .to_owned()
}

/// `sixm.dll` as the channel offers it.
pub(crate) struct ClientOffer {
    pub hub: String,
    pub client: Release,
}

/// What the hub's channel says `sixm.dll` should be, if there is a hub and
/// its manifest (fresh, else saved) names one. Otherwise GitHub, as before.
pub(crate) fn client_offer(p: &Profile, local: &Path) -> Option<ClientOffer> {
    let hub = url(p)?;
    let ch = channel(p);
    match channel::refresh(&hub, &channel::dir(local, &ch), RELEASE_KEY, &ch) {
        Ok(a) => {
            if let Some(why) = &a.stale {
                say!("The hub's channel could not be checked ({why}); using the one saved {}.", channel::age(channel::now(), a.checked));
            }
            let client = a.manifest.client?;
            Some(ClientOffer { hub, client })
        }
        Err(e) => {
            say!("The hub could not be reached ({e}); FasterMP updates come from GitHub this time.");
            None
        }
    }
}

/// The parts of content that are kept up to date: their kind, and the
/// manifest's entry for it.
fn wanted(m: &Manifest) -> Vec<(Kind, String, format::FileRef)> {
    let mut out = Vec::new();
    if let Some(r) = m.resources.get(crate::forge::server::RESOURCE) {
        out.push((Kind::Forge, r.version.clone(), r.file.clone()));
    }
    if let Some(s) = &m.server {
        out.push((Kind::Server, s.release.to_string(), s.file.clone()));
    }
    out
}

/// Downloads the content `m` names that isn't live yet. Says what it did
/// through `note`; downloads report through `progress`.
pub(crate) fn update_content(
    hub: &str,
    root: &Path,
    m: &Manifest,
    note: &mut dyn FnMut(String),
    progress: &mut dyn FnMut(&str, u64, u64),
) -> Result<(), String> {
    for (kind, version, file) in wanted(m) {
        if content::current(root, kind).is_some_and(|(c, _)| c.sha256 == file.sha256) {
            continue;
        }
        let what = match kind {
            Kind::Forge => "the forge resource",
            Kind::Server => "the Forge server",
        };
        note(format!("Downloading {what} ({version}, {} KiB)…", file.size.div_ceil(1024)));
        let bytes = fetch::download(hub, &file, &mut |d, t| progress(what, d, t))?;
        content::install(root, kind, &file.sha256, &version, |dir| match kind {
            Kind::Forge => format::unpack_resource(&bytes, dir),
            Kind::Server => {
                if !bytes.starts_with(b"MZ") {
                    return Err("the server download is not a Windows program".into());
                }
                crate::atomic(&dir.join(crate::forge::server::EXE), &bytes).map_err(|e| e.to_string())
            }
        })?;
        note(format!("Installed {what} {version}."));
    }
    Ok(())
}

/// What became of the launcher's own update.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum LauncherUpdate {
    /// Nothing newer.
    Current,
    /// Downloaded and checked beside the launcher: release.
    Ready(u32),
    /// Newer (release) but this folder can't be written.
    ReadOnly(u32),
}

/// Downloads a newer launcher beside `exe`, if the channel has one.
pub(crate) fn update_launcher(
    hub: &str,
    exe: &Path,
    m: &Manifest,
    progress: &mut dyn FnMut(&str, u64, u64),
) -> Result<LauncherUpdate, String> {
    let Some(l) = m.launcher.as_ref().filter(|l| l.release > LAUNCHER_RELEASE) else {
        return Ok(LauncherUpdate::Current);
    };
    if selfupdate::ready(exe, &l.file) {
        return Ok(LauncherUpdate::Ready(l.release));
    }
    if !selfupdate::writable(exe) {
        return Ok(LauncherUpdate::ReadOnly(l.release));
    }
    let bytes = fetch::download(hub, &l.file, &mut |d, t| progress("the launcher", d, t))?;
    if !bytes.starts_with(b"MZ") {
        return Err("the launcher download is not a Windows program".into());
    }
    selfupdate::stage(exe, &bytes)?;
    Ok(LauncherUpdate::Ready(l.release))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fetch::test_server::{routes, serve};
    use format::FileRef;
    use gameroo_channel::Resource;
    use std::fs;

    #[test]
    fn content_and_the_launcher_come_from_the_channel() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("publish/forge");
        fs::create_dir_all(src.join("server")).unwrap();
        fs::write(src.join("resource.toml"), "name = \"forge\"").unwrap();
        fs::write(src.join("server/main.luau"), "-- v2").unwrap();
        let zip = gameroo_channel::resource::pack(&src).unwrap();
        let (server, launcher) = (b"MZ server".to_vec(), b"MZ launcher".to_vec());
        let mut m = Manifest::new("stable", 1, 1);
        m.resources.insert("forge".into(), Resource { version: "2026.12.14-1".into(), file: FileRef::of("forge.zip", &zip) });
        m.server = Some(Release { release: 18801, file: FileRef::of("sixm-server.exe", &server) });
        m.launcher = Some(Release { release: LAUNCHER_RELEASE + 1, file: FileRef::of("sixm-launcher.exe", &launcher) });
        let files: Vec<(String, Vec<u8>)> = m.files().into_iter().map(|(_, f)| f.sha256.clone()).zip([launcher.clone(), server.clone(), zip.clone()]).map(|(s, b)| (format!("/v1/files/{s}"), b)).collect();
        let r = routes(&files.iter().map(|(p, b)| (p.as_str(), b.as_slice())).collect::<Vec<_>>());
        let hub = serve(r.clone());
        let root = t.path().join("local/content");
        let exe = t.path().join("app/sixm-launcher.exe");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::write(&exe, "MZ running").unwrap();
        let mut said = Vec::new();
        update_content(&hub, &root, &m, &mut |s| said.push(s), &mut |_, _, _| {}).unwrap();
        let (c, dir) = content::current(&root, Kind::Forge).unwrap();
        assert_eq!(c.version, "2026.12.14-1");
        assert_eq!(fs::read_to_string(dir.join("server/main.luau")).unwrap(), "-- v2");
        assert_eq!(content::forge_resource(&root, &exe), Some(dir));
        assert_eq!(fs::read(content::server_exe(&root, &exe).unwrap()).unwrap(), server);
        assert_eq!(update_launcher(&hub, &exe, &m, &mut |_, _, _| {}).unwrap(), LauncherUpdate::Ready(LAUNCHER_RELEASE + 1));
        assert_eq!(fs::read(selfupdate::new_file(&exe)).unwrap(), launcher);
        // Again, with the hub gone quiet: nothing to download.
        r.lock().unwrap().clear();
        update_content(&hub, &root, &m, &mut |_| panic!("nothing new"), &mut |_, _, _| {}).unwrap();
        assert_eq!(update_launcher(&hub, &exe, &m, &mut |_, _, _| {}).unwrap(), LauncherUpdate::Ready(LAUNCHER_RELEASE + 1));
        // A launcher not newer than this one is left alone.
        let mut same = m.clone();
        same.launcher.as_mut().unwrap().release = LAUNCHER_RELEASE;
        assert_eq!(update_launcher(&hub, &exe, &same, &mut |_, _, _| {}).unwrap(), LauncherUpdate::Current);
        // A server swapped on the hub is refused; the live one stays.
        let evil = b"MZ evil".to_vec();
        let mut next = m.clone();
        next.server = Some(Release { release: 18802, file: FileRef::of("sixm-server.exe", b"MZ newer") });
        r.lock().unwrap().insert(format!("/v1/files/{}", next.server.as_ref().unwrap().file.sha256), (200, evil));
        assert!(update_content(&hub, &root, &next, &mut |_| {}, &mut |_, _, _| {}).is_err());
        assert_eq!(content::current(&root, Kind::Server).unwrap().0.version, "18801");
    }

    #[test]
    fn the_override_wins_and_bad_addresses_are_ignored() {
        let p = |hub: Option<&str>| Profile { hub: hub.map(str::to_owned), ..Default::default() };
        assert_eq!(url(&p(Some("https://hub.example.com/"))).as_deref(), Some("https://hub.example.com"));
        assert_eq!(url(&p(Some("http://127.0.0.1:8080"))).as_deref(), Some("http://127.0.0.1:8080"));
        assert_eq!(url(&p(Some("ftp://hub.example.com"))), None);
        assert_eq!(url(&p(Some("https://a b"))), None);
        // No override: the built-in one, which tests don't have unless built so.
        assert_eq!(url(&p(Some("  "))), BAKED.filter(|s| valid_url(s.trim())).map(|s| s.trim().trim_end_matches('/').to_owned()));
        let c = |ch: Option<&str>| channel(&Profile { channel: ch.map(str::to_owned), ..Default::default() });
        assert_eq!(c(None), "stable");
        assert_eq!(c(Some("beta-2")), "beta-2");
        assert_eq!(c(Some("../x")), "stable");
        assert_eq!(c(Some("Beta")), "stable");
    }
}
