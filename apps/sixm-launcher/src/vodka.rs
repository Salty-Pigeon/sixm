//! VODKA: a LARP-based runner with a launcher of its own. That launcher keeps
//! the player's settings (saves and shader cache folders, graphics, controls)
//! and passes them to `vodka.exe` itself, so we don't start the game here.
//! GameRoo's FasterMP (host and client) goes in our own folder; VODKA's "extra
//! mods folder" (`paths.modsDir`, searched before its own `mods`) points
//! there; and VODKA's launcher is opened for the player to press Play.
//! VODKA's own `mods` folder is never touched.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

use super::{
    Launched, MODS_FOLDER, Opts, Profile, atomic, env_path, game_running, hub, is_exe, json, open_mods_folder,
    path, play_while_running, portable_host, queue_join, running, update,
};

pub(crate) const LAUNCHER: &str = "vodka-launcher.exe";

pub(crate) fn is_vodka(p: &Path) -> bool {
    is_exe(p) && p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("vodka.exe"))
}

/// VODKA's launcher settings: `%APPDATA%\app.skuza.vodka\launcher-config.json`.
pub(crate) fn config_file() -> Option<PathBuf> {
    env_path("APPDATA").map(|a| a.join("app.skuza.vodka").join("launcher-config.json"))
}

/// The `vodka.exe` to use: the runner chosen, if it is VODKA; with none
/// chosen, the one VODKA's launcher uses, else the default install.
pub(crate) fn runner(p: &Profile, local: &Path) -> Option<PathBuf> {
    match path(p.larp.clone()) {
        Some(chosen) => is_vodka(&chosen).then_some(chosen),
        None => detect(local),
    }
}

pub(crate) fn detect(local: &Path) -> Option<PathBuf> {
    config_file()
        .and_then(|f| json::<Value>(&f).ok())
        .and_then(|v| v["paths"]["larpExe"].as_str().map(PathBuf::from))
        .filter(|p| is_vodka(p))
        .or_else(|| Some(local.join("VODKA").join("vodka.exe")).filter(|p| is_vodka(p)))
}

fn same_folder(a: &str, b: &Path) -> bool {
    let a = Path::new(a.trim());
    if let (Ok(x), Ok(y)) = (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        return x == y;
    }
    let tidy = |s: &str| s.trim_end_matches(['\\', '/']).replace('/', "\\").to_lowercase();
    !a.as_os_str().is_empty() && tidy(&a.to_string_lossy()) == tidy(&b.to_string_lossy())
}

/// `text` with its one `"modsDir": "…"` value set to `folder`, and every
/// other byte as it was (key order, spacing): VODKA's file stays VODKA's.
fn with_mods_dir(text: &str, folder: &str) -> Result<String, String> {
    const KEY: &str = "\"modsDir\"";
    let odd = || "VODKA's settings are not as expected; set the extra mods folder in VODKA's launcher instead.".to_owned();
    let mut found = text.match_indices(KEY);
    let (at, _) = found.next().ok_or_else(odd)?;
    if found.next().is_some() {
        return Err(odd());
    }
    let after_key = at + KEY.len();
    let rest = &text[after_key..];
    let colon = rest.find(|c: char| !c.is_whitespace()).filter(|&i| rest[i..].starts_with(':')).ok_or_else(odd)?;
    let rest = &rest[colon + 1..];
    let quote = rest.find(|c: char| !c.is_whitespace()).filter(|&i| rest[i..].starts_with('"')).ok_or_else(odd)?;
    let start = after_key + colon + 1 + quote;
    let mut escaped = false;
    let mut end = None;
    for (i, c) in text[start + 1..].char_indices() {
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == '"' {
            end = Some(start + 1 + i + 1);
            break;
        }
    }
    let end = end.ok_or_else(odd)?;
    let value = serde_json::to_string(folder).map_err(|e| e.to_string())?;
    let out = format!("{}{}{}", &text[..start], value, &text[end..]);
    // As VODKA will read it back.
    let check: Value = serde_json::from_str(&out).map_err(|_| odd())?;
    if check["paths"]["modsDir"].as_str() != Some(folder) {
        return Err(odd());
    }
    Ok(out)
}

fn backup(config: &Path) -> PathBuf {
    config.with_extension("json.before-gameroo.bak")
}

/// Points VODKA's extra mods folder at `folder`, keeping the file as it was
/// first found beside it.
fn point_at(config: &Path, folder: &Path) -> Result<(), String> {
    let raw = std::fs::read_to_string(config).map_err(|e| format!("{}: {e}", config.display()))?;
    let (bom, body) = match raw.strip_prefix('\u{feff}') {
        Some(body) => ("\u{feff}", body),
        None => ("", raw.as_str()),
    };
    let folder = folder.to_str().ok_or("GameRoo's mods folder name is not valid text")?;
    let out = with_mods_dir(body, folder)?;
    let kept = backup(config);
    if !kept.exists() {
        atomic(&kept, raw.as_bytes()).map_err(|e| format!("Could not back up VODKA's settings: {e}"))?;
    }
    atomic(config, format!("{bom}{out}").as_bytes())
        .map_err(|e| format!("Could not change VODKA's settings: {e}"))
}

/// Installs or updates GameRoo's FasterMP for VODKA and opens VODKA's launcher.
pub(crate) fn launch(
    vodka: &Path,
    p: &Profile,
    o: &Opts,
    local: &Path,
    join: Option<(&str, Option<&str>)>,
) -> Result<Launched, String> {
    let mods = path(p.mods.clone()).unwrap_or_else(|| local.join("larp").join(MODS_FOLDER));
    let config = config_file().ok_or("Windows APPDATA is unavailable.")?;
    let launcher = vodka.with_file_name(LAUNCHER);
    say!("Runner: VODKA ({})", vodka.display());
    say!("Mods: {}", mods.display());
    if o.open_mods {
        return open_mods_folder(&mods).map(|()| Launched::Done);
    }
    let settings: Option<Value> = if config.exists() { Some(json(&config)?) } else { None };
    let pointed = settings
        .as_ref()
        .and_then(|v| v["paths"]["modsDir"].as_str())
        .is_some_and(|d| same_folder(d, &mods));
    say!("VODKA's extra mods folder: {}", if pointed { "GameRoo's" } else { "not GameRoo's yet" });
    if settings.as_ref().is_some_and(|v| v["launch"]["disableNativeMods"] == Value::Bool(true)) {
        say!("Warning: native mods are turned off in VODKA. Turn them on under Mods in VODKA's launcher, or FasterMP won't load.");
    }
    if o.check {
        return Ok(Launched::Done);
    }
    if !is_exe(&launcher) {
        return Err(format!("VODKA's launcher is missing: {}", launcher.display()));
    }
    let offer = hub::client_offer(p, local);
    if game_running()? {
        // VODKA's game runs with the player's own LOCALAPPDATA, where FasterMP's data is.
        let join = join.filter(|_| !o.install_only);
        return play_while_running(&mods, local, offer.as_ref().map(|o| o.client.file.sha256.as_str()), join);
    }
    portable_host::verify()?;
    update(&mods, game_running, offer.as_ref())?;
    portable_host::install_at(&mods.join("sixm_host.dll"), game_running)?;
    let open = running(&[LAUNCHER])?;
    if !pointed {
        if !(o.set_vodka_mods || p.vodka_mods_off != Some(true)) {
            return Err(format!(
                "VODKA has to load GameRoo's FasterMP from {0}. Tick \"Let GameRoo set VODKA's extra mods folder\", \
                 or in VODKA's launcher open Mods and set the extra folder to {0}.",
                mods.display()
            ));
        }
        if open {
            return Err("Close VODKA's launcher so its extra mods folder can be set, then press Play again.".into());
        }
        if settings.is_none() {
            return Err(format!(
                "VODKA's settings were not found ({}). Open VODKA's launcher once, close it, then press Play again.",
                config.display()
            ));
        }
        point_at(&config, &mods)?;
        say!(
            "VODKA's extra mods folder now points at GameRoo's (its settings as they were: {}).",
            backup(&config).display()
        );
    }
    if o.install_only {
        return Ok(Launched::Done);
    }
    if let Some((server, pin)) = join {
        queue_join(&local.join("larp/mods-data/sixm"), server, pin)?;
    }
    if open {
        say!("VODKA's launcher is already open: press Start there.");
        return Ok(Launched::Done);
    }
    // Straight away: VODKA's launcher plays with the player's own settings,
    // as its "Play VODKA" desktop shortcut does, without waiting for Start.
    let skip = p.vodka_show_launcher != Some(true);
    let mut run = Command::new(&launcher);
    if skip {
        run.arg("--play");
    }
    run.current_dir(vodka.parent().ok_or("Missing VODKA folder")?)
        .spawn()
        .map_err(|e| format!("Could not open VODKA's launcher: {e}"))?;
    if skip {
        say!("Starting the game through VODKA.");
    } else {
        say!("Opened VODKA's launcher: press Start there to start the game.");
    }
    Ok(Launched::Done)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = "{\n  \"paths\": {\n    \"gameDir\": \"C:\\\\Games\\\\gta\",\n    \"modsDir\": \"\"\n  },\n  \"launch\": {\n    \"skipIntro\": true\n  }\n}\n";

    #[test]
    fn only_mods_dir_changes() {
        let out = with_mods_dir(CONFIG, r"C:\Users\x\AppData\Local\larp\mods-gameroo").unwrap();
        assert_eq!(
            out,
            CONFIG.replace("\"modsDir\": \"\"", "\"modsDir\": \"C:\\\\Users\\\\x\\\\AppData\\\\Local\\\\larp\\\\mods-gameroo\"")
        );
        // Again, over a value with escapes in it.
        let again = with_mods_dir(&out, r"D:\other").unwrap();
        assert!(again.contains(r#""modsDir": "D:\\other""#));
        assert!(again.contains(r#""gameDir": "C:\\Games\\gta""#));
    }

    #[test]
    fn refuses_what_it_does_not_understand() {
        assert!(with_mods_dir("{}", "x").is_err());
        assert!(with_mods_dir(r#"{"paths":{"modsDir":""},"modsDir":""}"#, "x").is_err());
        assert!(with_mods_dir(r#"{"paths":{"modsDir":null}}"#, "x").is_err());
        // A modsDir that is not paths.modsDir.
        assert!(with_mods_dir(r#"{"other":{"modsDir":""}}"#, "x").is_err());
    }

    #[test]
    fn point_at_keeps_a_backup_and_the_bom() {
        let t = tempfile::tempdir().unwrap();
        let config = t.path().join("launcher-config.json");
        std::fs::write(&config, format!("\u{feff}{CONFIG}")).unwrap();
        point_at(&config, Path::new(r"C:\mods")).unwrap();
        let now = std::fs::read_to_string(&config).unwrap();
        assert!(now.starts_with('\u{feff}') && now.contains(r#""modsDir": "C:\\mods""#));
        assert_eq!(std::fs::read_to_string(backup(&config)).unwrap(), format!("\u{feff}{CONFIG}"));
        // The backup is of the first file found, not overwritten later.
        point_at(&config, Path::new(r"C:\other")).unwrap();
        assert_eq!(std::fs::read_to_string(backup(&config)).unwrap(), format!("\u{feff}{CONFIG}"));
    }

    #[test]
    fn folders_compare_without_case_or_trailing_slash() {
        assert!(same_folder(r"C:\Nowhere\Mods-GameRoo\", Path::new(r"c:\nowhere\mods-gameroo")));
        assert!(!same_folder("", Path::new(r"c:\nowhere\mods-gameroo")));
        assert!(!same_folder(r"C:\nowhere\mods", Path::new(r"c:\nowhere\mods-gameroo")));
    }

    #[test]
    fn a_chosen_larp_is_not_vodka() {
        let t = tempfile::tempdir().unwrap();
        let larp = t.path().join("larp.exe");
        let vodka = t.path().join("vodka.exe");
        std::fs::write(&larp, []).unwrap();
        std::fs::write(&vodka, []).unwrap();
        let chosen = |p: &Path| Profile { larp: Some(p.to_owned()), ..Default::default() };
        assert_eq!(runner(&chosen(&larp), t.path()), None);
        assert_eq!(runner(&chosen(&vodka), t.path()), Some(vodka));
    }
}
