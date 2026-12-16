//! The runners on this PC, for the window to list: `larp.exe` and
//! `vodka.exe` (the two this launcher starts) in the places players keep
//! them. Looked for by name only; nothing is opened, run or changed.
//!
//! Where it looks, in this order (the first place a program turns up names it):
//! - the runner chosen before;
//! - VODKA: the one its launcher uses, and its usual folder;
//! - AmericasLauncher's runners;
//! - beside the game, and beside this launcher;
//! - the Desktop, Downloads and Documents folders, two folders deep;
//! - local app data, and on every drive: the top, `Games` (two deep) and
//!   `Program Files`.

use std::path::{Path, PathBuf};

use serde_json::Value;

const NAMES: [&str; 2] = ["larp.exe", "vodka.exe"];
/// The most folders read in one folder: a huge one isn't walked to its end.
const FOLDERS: usize = 150;

/// A runner found on this PC.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Found {
    pub exe: PathBuf,
    /// Where it turned up, in a word or two.
    pub from: String,
}
impl Found {
    pub fn kind(&self) -> &'static str {
        if crate::vodka::is_vodka(&self.exe) { "VODKA" } else { "LARP" }
    }
}

/// Where to look.
#[derive(Clone, Default)]
pub(crate) struct Places {
    pub chosen: Option<PathBuf>,
    /// VODKA's `launcher-config.json`.
    pub vodka_config: Option<PathBuf>,
    /// `%LOCALAPPDATA%`.
    pub local: PathBuf,
    /// AmericasLauncher's folder.
    pub americas: PathBuf,
    /// The player's folder (`%USERPROFILE%`).
    pub home: Option<PathBuf>,
    pub launcher: Option<PathBuf>,
    pub game: Option<PathBuf>,
    /// The drives' tops (`C:\`).
    pub drives: Vec<PathBuf>,
}

impl Places {
    /// This PC's, with the runner and game set in the window.
    pub fn here(local: &Path, chosen: Option<PathBuf>, game: Option<PathBuf>) -> Self {
        Self {
            chosen,
            vodka_config: crate::vodka::config_file(),
            local: local.to_owned(),
            americas: local.join("AmericasLauncher"),
            home: crate::env_path("USERPROFILE"),
            launcher: std::env::current_exe().ok(),
            game,
            drives: ('C'..='Z').map(|d| PathBuf::from(format!("{d}:\\"))).filter(|d| d.is_dir()).collect(),
        }
    }
}

fn is_runner(p: &Path) -> bool {
    crate::is_exe(p) && p.file_name().is_some_and(|n| NAMES.iter().any(|x| n.eq_ignore_ascii_case(x)))
}

fn push(out: &mut Vec<Found>, exe: PathBuf, from: &str) {
    let key = |p: &Path| p.to_string_lossy().to_ascii_lowercase().replace('/', "\\");
    if !out.iter().any(|f| key(&f.exe) == key(&exe)) {
        out.push(Found { exe, from: from.to_owned() });
    }
}

/// The runners in `dir`, its `bin\` (larp's layout) and `target\release` (one built here).
fn inside(dir: &Path, from: &str, out: &mut Vec<Found>) {
    for sub in [dir.to_owned(), dir.join("bin"), dir.join("target").join("release")] {
        for name in NAMES {
            let p = sub.join(name);
            if is_runner(&p) {
                push(out, p, from);
            }
        }
    }
}

/// The runners in `dir` and in the folders up to `depth` below it.
fn near(dir: &Path, depth: u32, from: &str, out: &mut Vec<Found>) {
    inside(dir, from, out);
    if depth == 0 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten().take(FOLDERS) {
        let name = e.file_name();
        let name = name.to_string_lossy();
        // Not links (a folder is walked once), nor hidden and system folders.
        if e.file_type().is_ok_and(|t| t.is_dir()) && !name.starts_with(['.', '$']) {
            near(&e.path(), depth - 1, from, out);
        }
    }
}

/// The runners found, each once, the likeliest first.
pub(crate) fn find(p: &Places) -> Vec<Found> {
    let mut out = Vec::new();
    if let Some(chosen) = p.chosen.as_ref().filter(|c| is_runner(c)) {
        push(&mut out, chosen.clone(), "chosen before");
    }
    let settings = |file: &Path| crate::json::<Value>(file).unwrap_or_default();
    if let Some(file) = &p.vodka_config
        && let Some(exe) = crate::path(settings(file)["paths"]["larpExe"].as_str().map(PathBuf::from)).filter(|e| is_runner(e))
    {
        push(&mut out, exe, "VODKA's launcher");
    }
    inside(&p.local.join("VODKA"), "VODKA's folder", &mut out);
    let americas = settings(&p.americas.join("config.json"));
    let runners = crate::text_path(&americas, "CustomRunnersDir").unwrap_or_else(|| p.americas.clone());
    near(&runners.join("sources"), 1, "AmericasLauncher", &mut out);
    for game in [p.game.as_deref().and_then(Path::parent).map(Path::to_owned), crate::text_path(&americas, "GameFolder")].into_iter().flatten() {
        inside(&game, "beside the game", &mut out);
    }
    if let Some(dir) = p.launcher.as_deref().and_then(Path::parent) {
        inside(dir, "beside the launcher", &mut out);
    }
    if let Some(home) = &p.home {
        for name in ["Desktop", "Downloads", "Documents"] {
            near(&home.join(name), 2, name, &mut out);
            // OneDrive's copy of the folder, when it keeps it.
            near(&home.join("OneDrive").join(name), 2, name, &mut out);
        }
    }
    near(&p.local, 1, "local app data", &mut out);
    near(&p.local.join("Programs"), 1, "local app data", &mut out);
    for drive in &p.drives {
        let label = format!("drive {}", drive.display().to_string().trim_end_matches('\\'));
        near(&drive.join("Games"), 2, &label, &mut out);
        near(drive, 1, &label, &mut out);
        for programs in ["Program Files", "Program Files (x86)"] {
            near(&drive.join(programs), 1, programs, &mut out);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn exe(p: PathBuf) -> PathBuf {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, []).unwrap();
        p
    }

    #[test]
    fn finds_runners_in_the_usual_places_each_once() {
        let t = tempfile::tempdir().unwrap();
        let (local, home, drive) = (t.path().join("Local"), t.path().join("Home"), t.path().join("D"));
        let vodka = exe(local.join("VODKA/vodka.exe"));
        let config = t.path().join("Roaming/app.skuza.vodka/launcher-config.json");
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        fs::write(&config, serde_json::json!({"paths": {"larpExe": vodka}}).to_string()).unwrap();
        let custom = t.path().join("Runner Root");
        let americas = local.join("AmericasLauncher");
        fs::create_dir_all(&americas).unwrap();
        fs::write(americas.join("config.json"), serde_json::json!({"CustomRunnersDir": custom, "GameFolder": drive.join("Game")}).to_string()).unwrap();
        let built = exe(custom.join("sources/custom2/target/release/larp.exe"));
        let city = exe(custom.join("sources/larpcity/bin/larp.exe"));
        let by_game = exe(drive.join("Game/larp.exe"));
        let desktop = exe(home.join("Desktop/Runners/LarpCity/bin/larp.exe"));
        let onedrive = exe(home.join("OneDrive/Documents/VODKA/vodka.exe"));
        let games = exe(drive.join("Games/GTA/Neo/bin/larp.exe"));
        let top = exe(drive.join("larp/larp.exe"));
        let program = exe(drive.join("Program Files/Larp/larp.exe"));
        // Not runners: another program, a folder with a runner's name, and ones too deep to look for.
        exe(home.join("Desktop/Runners/LarpCity/bin/other.exe"));
        fs::create_dir_all(home.join("Downloads/larp.exe")).unwrap();
        exe(home.join("Desktop/a/b/c/larp.exe"));
        exe(drive.join("x/y/larp.exe"));
        exe(home.join("Desktop/.hidden/larp.exe"));
        let places = Places {
            chosen: Some(desktop.clone()),
            vodka_config: Some(config),
            local,
            americas,
            home: Some(home),
            launcher: Some(drive.join("Game/GameRoo Launcher.exe")),
            game: Some(drive.join("Game/game.exe")),
            drives: vec![drive.clone()],
        };
        let on_drive = format!("drive {}", drive.display());
        let got: Vec<(PathBuf, String)> = find(&places).into_iter().map(|f| (f.exe, f.from)).collect();
        let want: Vec<(PathBuf, String)> = [
            (desktop, "chosen before"),
            (vodka, "VODKA's launcher"),
            (city, "AmericasLauncher"),
            (built, "AmericasLauncher"),
            (by_game, "beside the game"),
            (onedrive, "Documents"),
            (games, on_drive.as_str()),
            (top, on_drive.as_str()),
            (program, "Program Files"),
        ]
        .into_iter()
        .map(|(p, f)| (p, f.to_owned()))
        .collect();
        let sorted = |mut v: Vec<(PathBuf, String)>| {
            v.sort();
            v
        };
        // Folders are read in no set order, so the two AmericasLauncher ones may swap.
        assert_eq!(sorted(got.clone()), sorted(want.clone()));
        assert_eq!(got[..2], want[..2], "the chosen one, then VODKA's, come first");
        assert_eq!(find(&places)[1].kind(), "VODKA");
        assert_eq!(find(&places)[0].kind(), "LARP");
    }

    #[test]
    fn nothing_found_is_an_empty_list() {
        let t = tempfile::tempdir().unwrap();
        let places = Places { local: t.path().join("Local"), americas: t.path().join("none"), home: Some(t.path().join("Home")), ..Default::default() };
        assert!(find(&places).is_empty());
        // A chosen file that isn't a runner (or is gone) isn't listed.
        let other = exe(t.path().join("tool.exe"));
        assert!(find(&Places { chosen: Some(other), ..places }).is_empty());
    }
}
