//! Installing the launcher. The download is the launcher alone: started from
//! wherever it was saved, it copies itself to
//! `%LOCALAPPDATA%\GameRooLauncher\app\GameRoo Launcher.exe`, adds a Start
//! menu shortcut and carries on from there; the hub then delivers the rest
//! (`hub::content`). A launcher already there is started instead, unless
//! this one is newer.
//!
//! A launcher stays where it is (portable) when a `content\` folder sits
//! beside it (the ZIP that used to be the download), when it has no hub, or
//! when it is a development build. Nothing here is needed to run: if
//! installing fails, the launcher runs from where it is and says why.
//!
//! To remove it: delete the `GameRooLauncher` folder and the shortcut.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::hub::selfupdate;

const FOLDER: &str = "app";
const EXE: &str = "GameRoo Launcher.exe";
/// Beside the installed launcher: the release that last started from there.
const RELEASE: &str = "release.txt";
const SHORTCUT: &str = "GameRoo Launcher.lnk";
/// Set for the installed launcher's first start: where it was installed from.
const FROM: &str = "GAMEROO_INSTALLED_FROM";

/// Why installing failed, for the window.
static FAILED: OnceLock<String> = OnceLock::new();

/// Where the installed launcher lives.
pub(crate) fn home(local: &Path) -> PathBuf {
    local.join(crate::SETTINGS_FOLDER).join(FOLDER).join(EXE)
}

fn same(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a.as_os_str().eq_ignore_ascii_case(b.as_os_str()),
    }
}

/// A launcher that stays where it is: the ZIP's (its `content\` beside it),
/// or one in cargo's `target\release`.
fn portable(exe: &Path) -> bool {
    let Some(dir) = exe.parent() else { return true };
    let named = |p: Option<&Path>, names: &[&str]| {
        p.and_then(Path::file_name).is_some_and(|n| names.iter().any(|x| n.eq_ignore_ascii_case(x)))
    };
    dir.join("content").is_dir() || (named(Some(dir), &["release", "debug"]) && named(dir.parent(), &["target"]))
}

fn recorded(dest: &Path) -> Option<u32> {
    fs::read_to_string(dest.with_file_name(RELEASE)).ok()?.trim().parse().ok()
}

fn record(dest: &Path, release: u32) {
    if recorded(dest) != Some(release) {
        let _ = crate::atomic(&dest.with_file_name(RELEASE), release.to_string().as_bytes());
    }
}

#[derive(Debug, PartialEq)]
pub(crate) enum Plan {
    /// Run from here.
    Stay,
    /// The installed launcher is as new as this one: start it.
    Start(PathBuf),
    /// Copy this one in, then start it.
    Install(PathBuf),
}

/// What the launcher `exe` (of `release`) does when started.
pub(crate) fn plan(exe: &Path, local: &Path, release: u32) -> Plan {
    let dest = home(local);
    if same(exe, &dest) || portable(exe) {
        Plan::Stay
    } else if dest.is_file() && recorded(&dest).is_some_and(|r| r >= release) {
        Plan::Start(dest)
    } else {
        // None there, an older one, or one that never started.
        Plan::Install(dest)
    }
}

/// Copies `exe` to `dest`. One there already (it may be running) is moved
/// aside as an update's is, and deleted at the next start.
pub(crate) fn install(exe: &Path, dest: &Path, release: u32) -> Result<(), String> {
    let dir = dest.parent().ok_or("no folder to install to")?;
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let bytes = fs::read(exe).map_err(|e| format!("{}: {e}", exe.display()))?;
    if !bytes.starts_with(b"MZ") {
        return Err(format!("{} is not a Windows program", exe.display()));
    }
    if dest.exists() {
        selfupdate::stage(dest, &bytes)?;
        selfupdate::swap(dest)?;
    } else {
        crate::atomic(dest, &bytes).map_err(|e| format!("{}: {e}", dest.display()))?;
    }
    record(dest, release);
    Ok(())
}

fn start(dest: &Path, from: Option<&Path>) -> Result<(), String> {
    let mut c = std::process::Command::new(dest);
    c.current_dir(dest.parent().unwrap_or(Path::new(".")));
    if let Some(from) = from {
        c.env(FROM, from);
    }
    c.spawn().map(|_| ()).map_err(|e| format!("{}: {e}", dest.display()))
}

/// The Start menu's programs folder.
fn start_menu() -> Option<PathBuf> {
    Some(crate::env_path("APPDATA")?.join("Microsoft").join("Windows").join("Start Menu").join("Programs"))
}

/// Run when the window is asked for. True: the installed launcher was
/// started, and this one ends.
pub(crate) fn run() -> bool {
    if cfg!(debug_assertions) || crate::hub::BAKED.is_none() {
        return false;
    }
    let (Ok(exe), Ok(local)) = (std::env::current_exe(), crate::local_app_data()) else { return false };
    match plan(&exe, &local, crate::LAUNCHER_RELEASE) {
        Plan::Stay => {
            let dest = home(&local);
            if same(&exe, &dest) {
                record(&dest, crate::LAUNCHER_RELEASE);
            }
            false
        }
        Plan::Start(dest) => start(&dest, None).is_ok(),
        Plan::Install(dest) => {
            let done = install(&exe, &dest, crate::LAUNCHER_RELEASE).and_then(|()| {
                // The shortcut is a help, not a need.
                if let Some(menu) = start_menu() {
                    let _ = shortcut(&menu.join(SHORTCUT), &dest);
                }
                start(&dest, Some(&exe))
            });
            if let Err(e) = &done {
                let _ = FAILED.set(format!("GameRoo Launcher could not install itself ({e}); it runs from this folder instead."));
            }
            done.is_ok()
        }
    }
}

/// What the window says about installing, once: (good?, text).
pub(crate) fn said() -> Option<(bool, String)> {
    if let Some(e) = FAILED.get() {
        return Some((false, e.clone()));
    }
    let from = std::env::var_os(FROM).filter(|f| !f.is_empty())?;
    Some((
        true,
        format!(
            "GameRoo Launcher is installed: start it from the Start menu from now on. The download ({}) can be deleted.",
            Path::new(&from).display()
        ),
    ))
}

/// Makes the shortcut `link` to `target`, through the shell (`IShellLinkW`).
#[cfg(windows)]
pub(crate) fn shortcut(link: &Path, target: &Path) -> Result<(), String> {
    let (link, target) = (link.to_owned(), target.to_owned());
    // A thread of its own: COM is set up and taken down here alone.
    std::thread::spawn(move || com::shortcut(&link, &target)).join().map_err(|_| "the shortcut could not be made".to_owned())?
}
#[cfg(not(windows))]
pub(crate) fn shortcut(_: &Path, _: &Path) -> Result<(), String> {
    Err("Shortcuts require Windows.".into())
}

#[cfg(windows)]
mod com {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr::null_mut;

    use windows_sys::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
    use windows_sys::core::GUID;

    const CLSID_SHELL_LINK: GUID = GUID::from_u128(0x00021401_0000_0000_c000_000000000046);
    const IID_SHELL_LINK_W: GUID = GUID::from_u128(0x000214f9_0000_0000_c000_000000000046);
    const IID_PERSIST_FILE: GUID = GUID::from_u128(0x0000010b_0000_0000_c000_000000000046);

    // Places in the interfaces' method tables (IUnknown's three come first).
    const QUERY_INTERFACE: usize = 0;
    const RELEASE: usize = 2;
    const LINK_SET_DESCRIPTION: usize = 7;
    const LINK_SET_WORKING_DIRECTORY: usize = 9;
    const LINK_SET_PATH: usize = 20;
    const FILE_SAVE: usize = 6;

    type Query = unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32;
    type Release = unsafe extern "system" fn(*mut c_void) -> u32;
    type SetText = unsafe extern "system" fn(*mut c_void, *const u16) -> i32;
    type Save = unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32;

    /// The method at `index` of the COM object `this`.
    unsafe fn method<F: Copy>(this: *mut c_void, index: usize) -> F {
        unsafe {
            let table = *(this as *const *const *const c_void);
            std::mem::transmute_copy(&*table.add(index))
        }
    }

    fn wide(p: &Path) -> Vec<u16> {
        p.as_os_str().encode_wide().chain([0]).collect()
    }

    fn ok(what: &str, hr: i32) -> Result<(), String> {
        if hr < 0 { Err(format!("{what} failed ({hr:#010x})")) } else { Ok(()) }
    }

    pub(super) fn shortcut(link: &Path, target: &Path) -> Result<(), String> {
        let (link_w, target_w) = (wide(link), wide(target));
        let dir_w = wide(target.parent().unwrap_or(Path::new("")));
        let about_w = wide(Path::new(crate::BRAND));
        unsafe {
            ok("COM", CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32))?;
            let made = (|| {
                let mut shell: *mut c_void = null_mut();
                ok("The shell link", CoCreateInstance(&CLSID_SHELL_LINK, null_mut(), CLSCTX_INPROC_SERVER, &IID_SHELL_LINK_W, &mut shell))?;
                let set = |index, text: &[u16]| method::<SetText>(shell, index)(shell, text.as_ptr());
                let mut done = ok("The shortcut's target", set(LINK_SET_PATH, &target_w));
                let _ = set(LINK_SET_WORKING_DIRECTORY, &dir_w);
                let _ = set(LINK_SET_DESCRIPTION, &about_w);
                let mut file: *mut c_void = null_mut();
                if done.is_ok() {
                    done = ok("The shortcut's file", method::<Query>(shell, QUERY_INTERFACE)(shell, &IID_PERSIST_FILE, &mut file));
                }
                if done.is_ok() {
                    done = ok("Saving the shortcut", method::<Save>(file, FILE_SAVE)(file, link_w.as_ptr(), 1));
                }
                if !file.is_null() {
                    method::<Release>(file, RELEASE)(file);
                }
                method::<Release>(shell, RELEASE)(shell);
                done
            })();
            CoUninitialize();
            made
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exe_at(p: &Path, bytes: &[u8]) -> PathBuf {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, bytes).unwrap();
        p.to_owned()
    }

    #[test]
    fn a_download_installs_itself_and_later_ones_start_the_installed_one() {
        let t = tempfile::tempdir().unwrap();
        let local = t.path().join("Local");
        let dest = home(&local);
        let download = exe_at(&t.path().join("Downloads/GameRoo-Launcher (3).exe"), b"MZ 21");
        assert_eq!(plan(&download, &local, 21), Plan::Install(dest.clone()));
        install(&download, &dest, 21).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"MZ 21");
        assert!(download.is_file(), "the download is the player's: left alone");
        // The installed one runs where it is.
        assert_eq!(plan(&dest, &local, 21), Plan::Stay);
        // The same download again, or an older one: the installed one is started.
        assert_eq!(plan(&download, &local, 21), Plan::Start(dest.clone()));
        record(&dest, 25);
        assert_eq!(plan(&download, &local, 21), Plan::Start(dest.clone()));
        // A newer download replaces it; the one before is moved aside, as an update's is.
        let newer = exe_at(&t.path().join("Downloads/new.exe"), b"MZ 26");
        assert_eq!(plan(&newer, &local, 26), Plan::Install(dest.clone()));
        install(&newer, &dest, 26).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"MZ 26");
        assert_eq!(fs::read(selfupdate::old_file(&dest)).unwrap(), b"MZ 21");
        assert_eq!(recorded(&dest), Some(26));
        // One that never started (no record) is replaced too.
        fs::remove_file(dest.with_file_name(RELEASE)).unwrap();
        assert_eq!(plan(&download, &local, 21), Plan::Install(dest.clone()));
        // Not a program: nothing is installed over the one there.
        let junk = exe_at(&t.path().join("Downloads/junk.exe"), b"<html>");
        assert!(install(&junk, &dest, 30).is_err());
        assert_eq!(fs::read(&dest).unwrap(), b"MZ 26");
    }

    #[test]
    fn the_zip_and_development_builds_stay_where_they_are() {
        let t = tempfile::tempdir().unwrap();
        let local = t.path().join("Local");
        let zip = exe_at(&t.path().join("Games/GameRoo/GameRoo Launcher.exe"), b"MZ");
        fs::create_dir_all(zip.with_file_name("content")).unwrap();
        assert_eq!(plan(&zip, &local, 21), Plan::Stay);
        let built = exe_at(&t.path().join("sixm/target/release/sixm-launcher.exe"), b"MZ");
        assert_eq!(plan(&built, &local, 21), Plan::Stay);
        // A folder that only happens to be called release is not cargo's.
        let other = exe_at(&t.path().join("release/GameRoo-Launcher.exe"), b"MZ");
        assert_eq!(plan(&other, &local, 21), Plan::Install(home(&local)));
    }

    #[cfg(windows)]
    #[test]
    fn the_shortcut_points_at_the_launcher() {
        let t = tempfile::tempdir().unwrap();
        let target = exe_at(&t.path().join("app/GameRoo Launcher.exe"), b"MZ");
        let link = t.path().join("GameRoo Launcher.lnk");
        shortcut(&link, &target).unwrap();
        let bytes = fs::read(&link).unwrap();
        // A shell link: its header size, then its class id.
        assert_eq!(&bytes[..8], &[0x4c, 0, 0, 0, 0x01, 0x14, 0x02, 0]);
        let name: Vec<u8> = "GameRoo Launcher.exe".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert!(bytes.windows(name.len()).any(|w| w == name), "the target's name is in the link");
        assert!(shortcut(&t.path().join("no such folder/x.lnk"), &target).is_err());
    }
}
