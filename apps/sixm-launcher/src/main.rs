// Double-clicked, it opens a window (`gui`); given options, it is the
// command-line launcher, writing to the console it was started from.
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]
use larp_net::update::{FROM, Manifest, fetch, sha256_hex};

/// Says something: on the console, and in the window's log while one is open.
macro_rules! say {
    ($($arg:tt)*) => { $crate::emit(format!($($arg)*)) };
}
mod forge;
mod gui;
mod hub;
mod portable_host;
mod vodka;

/// The launcher's own release: a plain counter, raised for every launcher
/// that goes out on the hub. A channel offering a higher one replaces it.
pub const LAUNCHER_RELEASE: u32 = 1;

/// Where `say!` also goes: the window's log, while a task runs from it.
static SINK: std::sync::Mutex<Option<std::sync::mpsc::Sender<String>>> = std::sync::Mutex::new(None);
fn emit(text: String) {
    println!("{text}");
    if let Some(tx) = SINK.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        let _ = tx.send(text);
    }
}
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    env,
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    io::{self, IsTerminal, Read, Write},
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

/// The fork's release key (public half); must match `KEY` in mods/sixm/src/update.rs.
const RELEASE_KEY: &str = "68cedb2e4e3e7bea4e1b7e61ba2d13d7d50d207f1d19bd55116c379d59ff6163";
/// The launcher's name in what it says, and its settings folder in LOCALAPPDATA.
const BRAND: &str = "GameRoo Launcher";
const SETTINGS_FOLDER: &str = "GameRooLauncher";
/// The mods folder, in `LOCALAPPDATA\larp`, apart from plain larp's `mods`,
/// so this fork's `sixm.dll` sits beside no other SixM. The file keeps its
/// name: the bundled host loads a client called `sixm.dll` and nothing else.
const MODS_FOLDER: &str = "mods-gameroo";
const JSON_LIMIT: u64 = 1024 * 1024;
const DLL_LIMIT: u64 = 64 * 1024 * 1024;

#[derive(Clone, Default, Deserialize, Serialize)]
struct Profile {
    larp: Option<PathBuf>,
    game: Option<PathBuf>,
    local_app_data: Option<PathBuf>,
    mods: Option<PathBuf>,
    data: Option<PathBuf>,
    cache: Option<PathBuf>,
    shader_replace: Option<PathBuf>,
    skip_pipeline_replay: Option<bool>,
    /// A server (`ip[:port]` or invite code) to join once the game is up.
    server: Option<String>,
    /// False: keep `server` but don't join it (the window's tick box).
    join_server: Option<bool>,
    /// The player allowed pointing VODKA's extra mods folder at ours.
    vodka_mods: Option<bool>,
    /// Servers joined from the window, newest first.
    recent_servers: Option<Vec<String>>,
    /// The window's size when it was last closed (points).
    window: Option<[f32; 2]>,
    /// The window's tab when it was last closed: "play", "forge" or "settings".
    tab: Option<String>,
    /// The `sixm-server.exe` Forge runs on, over the one found.
    forge_server: Option<PathBuf>,
    /// The `forge` resource's folder, over the one found.
    forge_resource: Option<PathBuf>,
    /// Developer: a hub other than the one built in.
    hub: Option<String>,
    /// Developer: the hub's channel (`stable` when unset).
    channel: Option<String>,
    /// Developer: the server box, to join any address (with a hub).
    direct_connect: Option<bool>,
    /// The key of the official server last played.
    last_hub_server: Option<String>,
}
fn path(p: Option<PathBuf>) -> Option<PathBuf> {
    p.filter(|p| p.is_absolute())
}
fn env_path(key: &str) -> Option<PathBuf> {
    path(env::var_os(key).map(PathBuf::from))
}

fn read(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let mut bs = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut bs)?;
    if bs.len() as u64 > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file exceeds size limit",
        ));
    }
    Ok(bs)
}
fn json<T: serde::de::DeserializeOwned>(p: &Path) -> Result<T, String> {
    let text = read(p, JSON_LIMIT).map_err(|e| format!("{}: {e}", p.display()))?;
    serde_json::from_slice(text.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&text))
        .map_err(|e| format!("{}: {e}", p.display()))
}
fn atomic(dest: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(
        dest.parent()
            .ok_or_else(|| io::Error::other("missing destination folder"))?,
    )?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(dest).map_err(|e| e.error)?;
    Ok(())
}
fn is_exe(p: &Path) -> bool {
    p.is_absolute() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("exe")) && p.is_file()
}
fn is_larp(p: &Path) -> bool {
    is_exe(p)
        && p.file_name()
            .is_some_and(|x| x.eq_ignore_ascii_case("larp.exe"))
}
fn safe_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}
fn str_field<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}
fn text_path(v: &Value, key: &str) -> Option<PathBuf> {
    path(str_field(v, key).map(PathBuf::from))
}
fn resolve_game(v: &Value) -> Option<PathBuf> {
    let folder = text_path(v, "GameFolder");
    let req = str_field(v, "GameExe").map(PathBuf::from);
    let absolute = match (req, &folder) {
        (Some(p), _) if p.is_absolute() => Some(p),
        (Some(p), Some(root)) if p.components().count() == 1 => Some(root.join(p)),
        _ => None,
    };
    absolute.filter(|p| is_exe(p)).or_else(|| {
        folder
            .map(|p| p.join("game_scarlett_master.exe"))
            .filter(|p| is_exe(p))
    })
}
struct Americas {
    dir: PathBuf,
    config: Value,
    options: Value,
}
impl Americas {
    fn load(dir: PathBuf) -> Self {
        let config = json(&dir.join("config.json")).unwrap_or_default();
        let options = json(&dir.join("launch-options.json")).unwrap_or_default();
        Self {
            dir,
            config,
            options,
        }
    }
    fn runner_in(&self, id: &str) -> Option<PathBuf> {
        let sources = text_path(&self.config, "CustomRunnersDir")
            .unwrap_or_else(|| self.dir.clone())
            .join("sources");
        let dir = sources.join(id);
        ["target/release/larp.exe", "larp.exe", "bin/larp.exe"]
            .iter()
            .map(|part| dir.join(part))
            .find(|p| is_larp(p))
    }
    fn installed_larp(&self) -> Result<Option<(PathBuf, String)>, String> {
        let ids = ["SelectedRunnerId", "OneClickRunnerId"];
        for key in ids {
            if let Some(id) = str_field(&self.config, key).filter(|s| safe_id(s))
                && let Some(exe) = self.runner_in(id)
            {
                return Ok(Some((exe, id.to_owned())));
            }
        }
        let mut known = vec!["larp", "larpcity", "custom", "custom2", "custom3"];
        if let Some(v) = self.config["InstalledVersions"].as_object() {
            known.extend(v.keys().map(String::as_str).filter(|s| safe_id(s)));
        }
        known.sort_unstable();
        known.dedup();
        let mut matches = known
            .into_iter()
            .filter_map(|id| self.runner_in(id).map(|p| (p, id.to_owned())));
        let found = matches.next();
        if matches.next().is_some() {
            return Err(
                "Several LARP runners found; run launcher.bat --setup to choose one.".into(),
            );
        }
        Ok(found)
    }
    fn env(&self, id: &str) -> BTreeMap<String, String> {
        const ALLOWED: &[&str] = &[
            "LARP_MODS",
            "LARP_MODS_DIR",
            "LARP_DATA_DIR",
            "LARP_CACHE_DIR",
            "LARP_SHADER_REPLACE",
            "LARP_FSR_PATH",
            "LARP_RESOLUTION",
            "LARP_FRAME_RATE",
            "LARP_UPSCALER",
            "LARP_UPSCALER_SCALE",
            "LARP_SHARPENING",
            "LARP_REFLEX",
            "LARP_FRAME_GENERATION",
            "LARP_FRAME_GENERATOR",
            "LARP_PIPELINES_LISTED",
        ];
        self.options["runners"]
            .as_object()
            .and_then(|v| v.iter().find(|(key, _)| key.eq_ignore_ascii_case(id)))
            .and_then(|(_, runner)| runner["env"].as_object())
            .map(|v| {
                v.iter()
                    .filter_map(|(k, v)| {
                        let key = k.to_ascii_uppercase();
                        if !ALLOWED.contains(&key.as_str()) {
                            return None;
                        }
                        let val = v.as_str()?.trim().to_owned();
                        if val.is_empty() || val.contains('\0') {
                            return None;
                        }
                        Some((key, val))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}
struct Plan {
    larp: PathBuf,
    game: PathBuf,
    local: PathBuf,
    mods: PathBuf,
    data: PathBuf,
    cache: PathBuf,
    options: BTreeMap<String, String>,
    runner: Option<(String, String)>,
}
fn neo_root(runner: &Path) -> Option<PathBuf> {
    let root = runner.parent()?.parent()?;
    root.join("README-NEO.txt")
        .is_file()
        .then(|| root.to_owned())
}

fn plan(p: Profile, a: &Americas, local: &Path, adjacent: &Path) -> Result<Plan, String> {
    let detected = a.installed_larp();
    let explicit = path(p.larp).or_else(|| env_path("LARP_EXE"));
    if let Some(p) = explicit.as_ref().filter(|p| !is_larp(p)) {
        return Err(format!("Not a compatible larp.exe path: {}", p.display()));
    }
    let runner = if explicit.is_some() {
        detected.ok().flatten()
    } else {
        detected?
    };
    let active_id = match (&explicit, &runner) {
        (Some(x), Some((found, id))) if x == found => Some(id.as_str()),
        (None, Some((_, id))) => Some(id.as_str()),
        _ => None,
    };
    let mut options = active_id.map(|id| a.env(id)).unwrap_or_default();
    if let Some(shaders) = path(p.shader_replace) {
        options.insert(
            "LARP_SHADER_REPLACE".into(),
            shaders.to_string_lossy().into_owned(),
        );
    }
    if p.skip_pipeline_replay == Some(true) {
        options.insert("LARP_PIPELINES_LISTED".into(), "0".into());
    }
    let opt_path = |k: &str| path(options.get(k).map(PathBuf::from));
    let larp = explicit
        .or_else(|| runner.as_ref().map(|(p, _)| p.clone()))
        .or_else(|| Some(adjacent.join("larp.exe")).filter(|p| is_larp(p)))
        .ok_or("No compatible LARP runner found. Select your larp.exe.")?;
    let game = path(p.game)
        .or_else(|| env_path("LARP_GAME_DIR").map(|p| p.join("game_scarlett_master.exe")))
        .or_else(|| resolve_game(&a.config))
        .or_else(|| {
            larp.parent()
                .map(|p| p.join("game_scarlett_master.exe"))
                .filter(|p| is_exe(p))
        })
        .ok_or("No game executable found. Select your existing game EXE.")?;
    if !is_exe(&game) || is_larp(&game) {
        return Err(format!("Invalid game executable: {}", game.display()));
    }
    let neo = neo_root(&larp);
    let local = path(p.local_app_data).unwrap_or_else(|| {
        neo.as_ref()
            .map_or_else(|| local.to_owned(), |root| root.join("Local"))
    });
    let d = local.join("larp");
    // Our own folder, never another SixM's: `LARP_MODS` and the runner's
    // options name the folder another launcher (or plain larp) uses, and our
    // `sixm.dll` there would replace theirs. Only an explicit choice moves it.
    let mods = path(p.mods).unwrap_or_else(|| d.join(MODS_FOLDER));
    let data = path(p.data)
        .or_else(|| env_path("LARP_DATA_DIR"))
        .or_else(|| opt_path("LARP_DATA_DIR"))
        .unwrap_or_else(|| {
            neo.as_ref()
                .map_or_else(|| d.join("data"), |root| root.join("data"))
        });
    let cache = path(p.cache)
        .or_else(|| env_path("LARP_CACHE_DIR"))
        .or_else(|| opt_path("LARP_CACHE_DIR"))
        .or_else(|| {
            neo.is_none()
                .then(|| text_path(&a.config, "CustomCacheDir"))
                .flatten()
                .filter(|dir| dir.join("pipelines/created-pipelines.bin").is_file())
        })
        .unwrap_or_else(|| {
            neo.as_ref()
                .map_or_else(|| d.join("cache"), |root| root.join("cache"))
        });
    let version = active_id.map(|id| {
        (
            id.to_owned(),
            str_field(&a.config["InstalledVersions"], id)
                .unwrap_or("not reported")
                .to_owned(),
        )
    });
    Ok(Plan {
        larp,
        game,
        local,
        mods,
        data,
        cache,
        options,
        runner: version,
    })
}

fn prepare_port_profile(selected: &Plan) -> Result<(), String> {
    if neo_root(&selected.larp).is_some() {
        let keys = selected.local.join("larp/mods-data/sixm/keys.txt");
        fs::create_dir_all(keys.parent().unwrap()).map_err(|e| e.to_string())?;
        match OpenOptions::new().write(true).create_new(true).open(&keys) {
            Ok(mut file) => file
                .write_all(b"menu=HOME\nconsole=F8\n")
                .map_err(|e| e.to_string())?,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("Cannot prepare the Neo menu binding: {e}")),
        }
        say!("Neo: Home opens SixM for new profiles; existing key bindings are preserved.");
    }
    Ok(())
}
/// What the mod accepts after `connect`: one word, no control characters.
fn valid_server(s: &str) -> bool {
    !s.is_empty() && s.len() <= 255 && s.chars().all(|c| c.is_ascii_graphic())
}
/// A certificate fingerprint: 64 hex digits.
fn valid_pin(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}
/// Has the mod join `server` once the world is up: it rejoins the server in
/// `last-server.txt` at start (joined online, see `net::rejoin`). With a
/// `pin` (an official server's fingerprint) the note is `server pin` and the
/// game checks the certificate; without, a note for the same server is kept,
/// since it may carry the server's pinned key.
fn queue_join(data: &Path, server: &str, pin: Option<&str>) -> Result<(), String> {
    if !valid_server(server) {
        return Err(format!("Not a server address: {server:?}"));
    }
    if let Some(pin) = pin.filter(|p| !valid_pin(p)) {
        return Err(format!("Not a certificate fingerprint: {pin:?}"));
    }
    fs::create_dir_all(data).map_err(|e| format!("{}: {e}", data.display()))?;
    let last = data.join("last-server.txt");
    let note = match pin {
        Some(pin) => format!("{server} {}", pin.to_ascii_lowercase()),
        None => server.to_owned(),
    };
    let old = fs::read_to_string(&last).ok();
    let keep = match pin {
        Some(_) => old.as_deref().map(str::trim) == Some(note.as_str()),
        None => old.is_some_and(|n| n.split_whitespace().next() == Some(server)),
    };
    if !keep {
        atomic(&last, note.as_bytes()).map_err(|e| format!("Could not set the server to join: {e}"))?;
    }
    atomic(&data.join("last-server-mode.txt"), b"free")
        .map_err(|e| format!("Could not set the server to join: {e}"))?;
    if data.join("no-autojoin.txt").exists() {
        say!("Joining at start is turned off in SixM (F9: mod sixm autojoin on); join {server} from the server list.");
    } else {
        say!("Will join {server} once the game is up.");
    }
    Ok(())
}
fn parse_input(label: &str) -> Result<PathBuf, String> {
    print!("{label}: ");
    io::stdout().flush().map_err(|e| e.to_string())?;
    let mut line = String::new();
    io::stdin()
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    let p = PathBuf::from(line.trim().trim_matches('"'));
    if !p.is_absolute() {
        return Err("An absolute file path is required.".into());
    }
    Ok(p)
}
fn save_profile(p: &Profile, file: &Path) -> Result<(), String> {
    fs::create_dir_all(file.parent().unwrap()).map_err(|e| e.to_string())?;
    atomic(
        file,
        &serde_json::to_vec_pretty(p).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}
/// Installs or updates `sixm.dll` in `mods`: from the hub's channel when it
/// names one (`hub`), else from the latest GitHub release.
fn update(
    mods: &Path,
    game_is_running: impl Fn() -> Result<bool, String>,
    hub: Option<&hub::ClientOffer>,
) -> Result<(), String> {
    #[cfg(windows)]
    use std::os::windows::fs::OpenOptionsExt;
    fs::create_dir_all(mods).map_err(|e| format!("{}: {e}", mods.display()))?;
    let mut open = OpenOptions::new();
    open.read(true).write(true).create(true).truncate(false);
    #[cfg(windows)]
    open.share_mode(0);
    let _lock = open
        .open(mods.join(".sixm-launcher.lock"))
        .map_err(|e| format!("Could not lock the mods folder: {e}"))?;
    let target = mods.join("sixm.dll");
    let state = mods.join(".sixm-launcher-state.json");
    let old = match read(&target, DLL_LIMIT) {
        Ok(b) => Some(b),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("Cannot read existing SixM DLL: {e}")),
    };
    let old_hash = old.as_deref().map(sha256_hex);
    let known = json::<Manifest>(&state)
        .ok()
        .filter(|m| old_hash.as_ref() == Some(&m.sha256));
    let have = known.as_ref().map_or(0, |m| m.build);
    let offer = match hub {
        // The signed channel says which build: install it unless it is the
        // one there (a lower release too, if the channel went back).
        Some(o) if old_hash.as_deref() == Some(o.client.file.sha256.as_str()) => {
            if have == o.client.release {
                say!("SixM build {have} is up to date (GameRoo hub).");
                return Ok(());
            }
            old.clone().map(|dll| (o.client.release, dll))
        }
        Some(o) => {
            say!("Downloading SixM build {} from the GameRoo hub...", o.client.release);
            let mut told = 0;
            let got = hub::fetch::download(&o.hub, &o.client.file, &mut |done, total| {
                let pct = (done * 100).checked_div(total).unwrap_or(100);
                if pct >= told + 25 {
                    told = pct - pct % 25;
                    say!("sixm.dll: {told}%");
                }
            });
            match got {
                Ok(dll) => Some((o.client.release, dll)),
                Err(e) if have > 0 => {
                    say!("Update unavailable ({e}); keeping verified SixM build {have}.");
                    return Ok(());
                }
                Err(e) => return Err(format!("Could not verify the SixM download: {e}. No DLL was changed.")),
            }
        }
        None => {
            say!("Checking the signed SixM release...");
            match fetch(FROM, RELEASE_KEY, have) {
                Ok(r) => r,
                Err(e) if have > 0 => {
                    say!("Update unavailable ({e}); keeping verified SixM build {have}.");
                    return Ok(());
                }
                Err(e) => {
                    return Err(format!(
                        "Could not verify the SixM download: {e}. No DLL was changed."
                    ));
                }
            }
        }
    };
    let Some((build, dll)) = offer else {
        if have == 0 {
            return Err("No verified installation found.".into());
        }
        say!("SixM build {have} is up to date.");
        return Ok(());
    };
    if !dll.starts_with(b"MZ") {
        return Err("The signed download is not a Windows DLL.".into());
    }
    let sha256 = sha256_hex(&dll);
    if old_hash.as_ref() != Some(&sha256) {
        if game_is_running()? {
            return Err("LARP started during the download. Close it and rerun the launcher; the DLL was not changed.".into());
        }
        if let Some(bytes) = old {
            atomic(&mods.join("sixm.dll.before-launcher.bak"), &bytes)
                .map_err(|e| format!("Could not back up SixM: {e}"))?;
        }
        atomic(&target, &dll)
            .map_err(|e| format!("Could not install SixM (is LARP closed?): {e}"))?;
    }
    let s = serde_json::to_vec(&Manifest { build, sha256 }).map_err(|e| e.to_string())?;
    atomic(&state, &s)
        .map_err(|e| format!("SixM installed, but version record could not be written: {e}"))?;
    say!("SixM build {build} verified and ready.");
    Ok(())
}
/// The game runs under any of these runners.
const RUNNERS: &[&str] = &["larp.exe", "vodka.exe"];
fn game_running() -> Result<bool, String> {
    running(RUNNERS)
}
#[cfg(windows)]
fn running(names: &[&str]) -> Result<bool, String> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, INVALID_HANDLE_VALUE},
        System::Diagnostics::ToolHelp::*,
    };
    unsafe {
        let s = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if s == INVALID_HANDLE_VALUE {
            return Err("Could not check for a running game process.".into());
        }
        let mut p = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut okay = Process32FirstW(s, &mut p);
        if okay == 0 {
            CloseHandle(s);
            return Err("Could not read the Windows process list.".into());
        }
        let mut running = false;
        while okay != 0 {
            let n = p
                .szExeFile
                .iter()
                .position(|x| *x == 0)
                .unwrap_or(p.szExeFile.len());
            let exe = String::from_utf16_lossy(&p.szExeFile[..n]);
            if names.iter().any(|name| exe.eq_ignore_ascii_case(name)) {
                running = true;
                break;
            }
            okay = Process32NextW(s, &mut p);
        }
        CloseHandle(s);
        Ok(running)
    }
}
#[cfg(not(windows))]
fn running(_: &[&str]) -> Result<bool, String> {
    Err("This launcher requires Windows.".into())
}

#[cfg(windows)]
fn open_mods_folder(folder: &Path) -> Result<(), String> {
    fs::create_dir_all(folder)
        .map_err(|e| format!("Could not create mods folder {}: {e}", folder.display()))?;
    let windows = env_path("SystemRoot").ok_or("Windows SystemRoot is unavailable.")?;
    Command::new(windows.join("explorer.exe"))
        .arg(folder)
        .spawn()
        .map_err(|e| format!("Could not open mods folder {}: {e}", folder.display()))?;
    Ok(())
}

#[cfg(not(windows))]
fn open_mods_folder(_: &Path) -> Result<(), String> {
    Err("Opening the mods folder requires Windows.".into())
}

/// What a launch is asked to do: from the command line or the window.
#[derive(Clone, Default)]
pub(crate) struct Opts {
    pub check: bool,
    pub install_only: bool,
    pub open_mods: bool,
    /// Ask for the runner and game on the console (`--setup`, or when they
    /// can't be found and the console can answer).
    pub setup: bool,
    pub interactive: bool,
    /// A server to join this time, over the saved one.
    pub join: Option<String>,
    /// The certificate `join` must have (an official server's).
    pub pin: Option<String>,
    /// Join `join` or nothing: not the saved server (the hub's PLAY tab).
    pub only_join: bool,
    /// May point VODKA's extra mods folder at ours (`--set-vodka-mods`).
    pub set_vodka_mods: bool,
    pub mods_override: Option<PathBuf>,
    pub americas: Option<PathBuf>,
}

pub(crate) fn local_app_data() -> Result<PathBuf, String> {
    env_path("LOCALAPPDATA").ok_or_else(|| "Windows LOCALAPPDATA is unavailable.".into())
}
pub(crate) fn settings_file(local: &Path) -> PathBuf {
    local.join(SETTINGS_FOLDER).join("settings.json")
}
pub(crate) fn load_settings(file: &Path) -> Result<Profile, String> {
    if file.exists() { json(file) } else { Ok(Profile::default()) }
}

/// The SixM build the launcher installed in the usual mods folder, if any
/// (what the window's status shows; a Neo profile keeps its own).
pub(crate) fn installed_build(p: &Profile, local: &Path) -> Option<u32> {
    let mods = path(p.mods.clone()).unwrap_or_else(|| local.join("larp").join(MODS_FOLDER));
    json::<Manifest>(&mods.join(".sixm-launcher-state.json")).ok().map(|m| m.build)
}

/// The server to join: this launch's, else the saved one if joining is on.
fn server_to_join(p: &Profile, o: &Opts) -> Option<String> {
    o.join.clone().or_else(|| {
        (p.join_server != Some(false) && !o.only_join)
            .then(|| p.server.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned))
            .flatten()
    })
}

/// Installs or updates SixM and starts the game (or, with VODKA, its launcher).
pub(crate) fn launch(mut p: Profile, settings: &Path, o: &Opts) -> Result<(), String> {
    let local = local_app_data()?;
    let join = server_to_join(&p, o);
    let join = join.as_deref().map(|s| (s, o.join.as_ref().and(o.pin.as_deref())));
    let saved_mods = p.mods.clone();
    if let Some(folder) = o.mods_override.clone() {
        p.mods = Some(folder);
    }
    if let Some(runner) = vodka::runner(&p, &local) {
        return vodka::launch(&runner, &p, o, &local, join);
    }
    let a = Americas::load(o.americas.clone().unwrap_or_else(|| local.join("AmericasLauncher")));
    let exe = env::current_exe().map_err(|e| e.to_string())?;
    let adjacent = exe.parent().ok_or("Missing launcher folder")?;
    let chosen = plan(p.clone(), &a, &local, adjacent);
    let selected = if o.setup || (chosen.is_err() && !o.check && o.interactive) {
        if let Err(e) = chosen.as_ref() {
            say!("{e}");
        }
        say!("Paste the full paths. Only the launcher's preferences will be saved.");
        p.larp = Some(parse_input("Runner (larp.exe or vodka.exe)")?);
        if let Some(runner) = vodka::runner(&p, &local) {
            p.mods = saved_mods;
            save_profile(&p, settings)?;
            return vodka::launch(&runner, &p, o, &local, join);
        }
        p.game = Some(parse_input("Game executable")?);
        let selected = plan(p.clone(), &a, &local, adjacent)?;
        // A per-launch override must not replace the saved mods preference.
        p.mods = saved_mods;
        save_profile(&p, settings)?;
        selected
    } else {
        chosen?
    };
    if let Some((id, rev)) = &selected.runner {
        say!("Americas runner: {id} ({rev})");
    }
    say!(
        "Runner: {}\nGame: {}\nMods: {}\nSave data: {}\nShader cache: {}",
        selected.larp.display(),
        selected.game.display(),
        selected.mods.display(),
        selected.data.display(),
        selected.cache.display()
    );
    say!("Host: {}", portable_host::target(&selected.larp)?.display());
    if o.open_mods {
        return open_mods_folder(&selected.mods);
    }
    if o.check {
        return Ok(());
    }
    if game_running()? {
        return Err("Close the game before installing or launching SixM. No files were changed.".into());
    }
    portable_host::verify()?;
    update(&selected.mods, game_running, hub::client_offer(&p, &local).as_ref())?;
    portable_host::install(&selected.larp, game_running)?;
    prepare_port_profile(&selected)?;
    if o.install_only {
        return Ok(());
    }
    if let Some((server, pin)) = join {
        queue_join(&selected.local.join("larp/mods-data/sixm"), server, pin)?;
    }
    let folder = selected.game.parent().ok_or("Missing game folder")?;
    let work = selected.larp.parent().ok_or("Missing runner folder")?;
    let opts = selected
        .options
        .iter()
        .filter(|(k, _)| {
            !matches!(
                k.as_str(),
                "LARP_CACHE_DIR" | "LARP_MODS" | "LARP_MODS_DIR" | "LARP_DATA_DIR"
            )
        })
        .filter(|(k, _)| env::var_os(k).is_none());
    let mut child = Command::new(&selected.larp);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let logs = selected.local.join("larp/logs");
        fs::create_dir_all(&logs).map_err(|e| format!("Could not prepare the game log: {e}"))?;
        let mut log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(logs.join("sixm-launcher.log"))
            .map_err(|e| format!("Could not open the game log: {e}"))?;
        writeln!(
            log,
            "\n[{BRAND}] Startup mod folder: {}",
            selected.mods.display()
        )
        .map_err(|e| format!("Could not write the game log: {e}"))?;
        child
            .creation_flags(0x08000000)
            .stdin(std::process::Stdio::null())
            .stdout(log.try_clone().map_err(|e| e.to_string())?)
            .stderr(log);
    }
    child
        .current_dir(work)
        .arg(OsStr::new("run"))
        .arg(&selected.game)
        .arg("--execute")
        .envs(opts)
        .env("LOCALAPPDATA", &selected.local)
        .env("LARP_GAME_DIR", folder)
        .env("LARP_GAME_EXE", &selected.game)
        .env("LARP_NO_MODS", "0")
        .env("SIXM_CLIENT_DLL", selected.mods.join("sixm.dll"))
        .env(
            "SIXM_HOST_LOG",
            selected.local.join("larp/logs/sixm-host.log"),
        )
        .env("LARP_MODS", &selected.mods)
        .env("LARP_MODS_DIR", &selected.mods)
        .env("LARP_DATA_DIR", &selected.data)
        .env("LARP_CACHE_DIR", &selected.cache)
        .spawn()
        .map_err(|e| format!("Could not launch the runner: {e}"))?;
    say!(
        "Runner started with the bundled SixM host. Startup errors: {}",
        selected.local.join("larp/logs/sixm-host.log").display()
    );
    Ok(())
}

/// The command line.
fn run() -> Result<(), String> {
    let mut args = env::args_os().skip(1);
    let mut o = Opts::default();
    let mut profile_arg = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--verify-host-package") => {
                portable_host::verify()?;
                say!("Bundled SixM host verified (API v4).");
                return Ok(());
            }
            // For packaging: whether this build has a hub built in.
            Some("--has-hub") => {
                return if hub::BAKED.is_some_and(|h| hub::valid_url(h.trim())) {
                    say!("Built with a GameRoo hub.");
                    Ok(())
                } else {
                    Err("Built without a GameRoo hub (GAMEROO_HUB).".into())
                };
            }
            Some("--help" | "-h" | "/?") => {
                say!(
                    "{BRAND}: run it with no options for the window.\n\
                     sixm-launcher [--check | --install-only | --setup | --open-mods] [--profile FILE] [--mods-dir FOLDER]\n\
                     \x20             [--join SERVER] [--set-vodka-mods]\n\
                     --join SERVER     join this server (ip[:port] or invite code) once the game is up\n\
                     --set-vodka-mods  let the launcher point VODKA's extra mods folder at GameRoo's"
                );
                return Ok(());
            }
            Some("--check") => o.check = true,
            Some("--install-only") => o.install_only = true,
            Some("--setup") => o.setup = true,
            Some("--open-mods") => o.open_mods = true,
            Some("--set-vodka-mods") => o.set_vodka_mods = true,
            Some("--mods-dir") => {
                let arg = args.next().ok_or("--mods-dir requires a folder")?;
                let mut folder = env::current_dir().map_err(|e| e.to_string())?;
                folder.push(arg);
                o.mods_override = Some(folder);
            }
            Some("--profile") => {
                profile_arg = Some(PathBuf::from(
                    args.next().ok_or("--profile requires a file")?,
                ))
            }
            Some("--join") => {
                let server = args.next().ok_or("--join requires a server")?;
                let server = server.to_str().ok_or("--join: not a server address")?.trim().to_owned();
                if !valid_server(&server) {
                    return Err(format!("--join: not a server address: {server:?}"));
                }
                o.join = Some(server);
            }
            Some("--americas-dir") => {
                o.americas = Some(PathBuf::from(
                    args.next().ok_or("--americas-dir requires a folder")?,
                ))
            }
            _ => return Err(format!("Unknown option: {}", arg.to_string_lossy())),
        }
    }
    if o.open_mods && (o.check || o.setup || o.install_only) {
        return Err(
            "--open-mods cannot be combined with --check, --setup or --install-only.".into(),
        );
    }
    if o.check && o.setup {
        return Err("--check and --setup cannot be combined.".into());
    }
    let local = local_app_data()?;
    let settings = settings_file(&local);
    let p = match profile_arg.as_ref() {
        Some(f) => json(f)?,
        None => load_settings(&settings)?,
    };
    o.interactive = profile_arg.is_none() && io::stdin().is_terminal();
    launch(p, &settings, &o)
}

/// A program built for the window has no console of its own: given options,
/// write to the one it was started from.
#[cfg(windows)]
fn attach_console() {
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    unsafe {
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}
#[cfg(not(windows))]
fn attach_console() {}

fn main() -> ExitCode {
    if env::args_os().len() > 1 {
        attach_console();
        return match run() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{BRAND}: {e}");
                ExitCode::FAILURE
            }
        };
    }
    match gui::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            gui::error_box(&e);
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn picks_selected_larp_and_real_game_with_spaces() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let cache = root.join("Warm Cache");
        let source = root.join("runner root/sources/custom2/target/release");
        fs::create_dir_all(&source).unwrap();
        let larp = source.join("larp.exe");
        fs::write(&larp, []).unwrap();
        let folder = root.join("Game Content");
        fs::create_dir_all(&folder).unwrap();
        let game = folder.join("Game.exe");
        fs::write(&game, []).unwrap();
        let a = Americas {
            dir: root.into(),
            config: serde_json::json!({"SelectedRunnerId":"custom2","CustomRunnersDir":root.join("runner root"),
                "GameFolder":folder,"GameExe":"Game.exe","InstalledVersions":{"custom2":"r42"}}),
            options: serde_json::json!({"runners":{"custom2":{"env":{"LARP_CACHE_DIR":cache,"PATH":"denied",
                "LARP_MODS":root.join("their mods")}}}}),
        };
        let got = plan(Profile::default(), &a, root, root).unwrap();
        // Another SixM's mods folder is never ours.
        assert_eq!(got.mods, root.join("larp").join(MODS_FOLDER));
        assert_eq!(got.larp, larp);
        assert_eq!(got.game, game);
        assert_eq!(got.cache, cache);
        assert_eq!(got.runner.unwrap(), ("custom2".into(), "r42".into()));
        assert!(!got.options.contains_key("PATH"));
        assert!(!got.mods.exists());
        assert!(!got.data.exists());
    }
    #[test]
    fn does_not_use_another_americas_runner_or_traverse_id() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let other = root.join("sources/custom/target/release");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("victory.exe"), []).unwrap();
        let a = Americas {
            dir: root.into(),
            config: serde_json::json!({"SelectedRunnerId":"../custom","InstalledVersions":{"../custom":"x"}}),
            options: Value::Null,
        };
        assert!(a.installed_larp().unwrap().is_none());
    }
    #[test]
    fn neo_defaults_keep_cache_separate_and_preserve_existing_bindings() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let neo = root.join("LarpNeo");
        fs::create_dir_all(neo.join("bin")).unwrap();
        let larp = neo.join("bin/larp.exe");
        let game = root.join("game.exe");
        fs::write(&larp, []).unwrap();
        fs::write(&game, []).unwrap();
        fs::write(neo.join("README-NEO.txt"), "Neo").unwrap();
        let regular_cache = root.join("regular-cache");
        fs::create_dir_all(regular_cache.join("pipelines")).unwrap();
        fs::write(
            regular_cache.join("pipelines/created-pipelines.bin"),
            "keep",
        )
        .unwrap();
        let a = Americas {
            dir: root.into(),
            config: serde_json::json!({"CustomCacheDir":regular_cache}),
            options: Value::Null,
        };
        let selected = plan(
            Profile {
                larp: Some(larp),
                game: Some(game),
                ..Default::default()
            },
            &a,
            root,
            root,
        )
        .unwrap();
        assert_eq!(selected.cache, neo.join("cache"));
        assert_eq!(selected.data, neo.join("data"));
        assert_eq!(selected.local, neo.join("Local"));
        prepare_port_profile(&selected).unwrap();
        let keys = selected.local.join("larp/mods-data/sixm/keys.txt");
        assert!(fs::read_to_string(&keys).unwrap().contains("menu=HOME"));
        fs::write(&keys, "menu=F9\n").unwrap();
        prepare_port_profile(&selected).unwrap();
        assert_eq!(fs::read_to_string(keys).unwrap(), "menu=F9\n");
        assert_eq!(
            fs::read(regular_cache.join("pipelines/created-pipelines.bin")).unwrap(),
            b"keep"
        );
    }
    #[test]
    fn join_queues_the_server_and_keeps_a_pin_for_the_same_one() {
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("mods-data/sixm");
        queue_join(&data, "127.0.0.1:7777", None).unwrap();
        assert_eq!(fs::read_to_string(data.join("last-server.txt")).unwrap(), "127.0.0.1:7777");
        assert_eq!(fs::read_to_string(data.join("last-server-mode.txt")).unwrap(), "free");
        fs::write(data.join("last-server.txt"), "127.0.0.1:7777 abcd").unwrap();
        fs::write(data.join("last-server-mode.txt"), "story").unwrap();
        queue_join(&data, "127.0.0.1:7777", None).unwrap();
        assert_eq!(fs::read_to_string(data.join("last-server.txt")).unwrap(), "127.0.0.1:7777 abcd");
        assert_eq!(fs::read_to_string(data.join("last-server-mode.txt")).unwrap(), "free");
        queue_join(&data, "10.0.0.2", None).unwrap();
        assert_eq!(fs::read_to_string(data.join("last-server.txt")).unwrap(), "10.0.0.2");
        for bad in ["", "a b", "x\ny", &"x".repeat(256)] {
            assert!(queue_join(&data, bad, None).is_err(), "{bad:?}");
        }
    }
    #[test]
    fn an_official_server_is_joined_with_its_pin() {
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("mods-data/sixm");
        let pin = "AB".repeat(32);
        // A pin from the signed manifest replaces any note, even for the same address.
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("last-server.txt"), "127.0.0.1:30120 ffff").unwrap();
        queue_join(&data, "127.0.0.1:30120", Some(&pin)).unwrap();
        assert_eq!(fs::read_to_string(data.join("last-server.txt")).unwrap(), format!("127.0.0.1:30120 {}", "ab".repeat(32)));
        assert!(queue_join(&data, "127.0.0.1:30120", Some("abcd")).is_err());
        assert!(queue_join(&data, "127.0.0.1:30120", Some(&"g".repeat(64))).is_err());
        // The window's server browser never joins the server saved before.
        let p = Profile { server: Some("127.0.0.1:7777".into()), join_server: Some(true), ..Default::default() };
        assert_eq!(server_to_join(&p, &Opts::default()).as_deref(), Some("127.0.0.1:7777"));
        assert_eq!(server_to_join(&p, &Opts { only_join: true, ..Default::default() }), None);
        let card = Opts { join: Some("127.0.0.1:30120".into()), only_join: true, ..Default::default() };
        assert_eq!(server_to_join(&p, &card).as_deref(), Some("127.0.0.1:30120"));
    }
    #[test]
    fn the_hub_channel_installs_its_client_and_keeps_the_same_records() {
        use hub::fetch::test_server::{routes, serve};
        let root = tempfile::tempdir().unwrap();
        let mods = root.path().join("mods");
        fs::create_dir(&mods).unwrap();
        fs::write(mods.join("sixm.dll"), b"MZ old").unwrap();
        let dll = b"MZ the hub's build".to_vec();
        let file = gameroo_channel::FileRef::of("sixm.dll", &dll);
        let r = routes(&[(&format!("/v1/files/{}", file.sha256), &dll)]);
        let offer = hub::ClientOffer {
            hub: serve(r.clone()),
            client: gameroo_channel::Release { release: 18801, file: file.clone() },
        };
        update(&mods, || Ok(false), Some(&offer)).unwrap();
        assert_eq!(fs::read(mods.join("sixm.dll")).unwrap(), dll);
        assert_eq!(fs::read(mods.join("sixm.dll.before-launcher.bak")).unwrap(), b"MZ old");
        let marker = json::<Manifest>(&mods.join(".sixm-launcher-state.json")).unwrap();
        assert_eq!((marker.build, marker.sha256.as_str()), (18801, file.sha256.as_str()));
        // Current: nothing is downloaded or written.
        r.lock().unwrap().clear();
        update(&mods, || panic!("already current"), Some(&offer)).unwrap();
        // A swapped file is refused and the installed one kept.
        let evil = b"MZ not signed".to_vec();
        let newer = gameroo_channel::Release { release: 18802, file: gameroo_channel::FileRef::of("sixm.dll", b"MZ newer") };
        r.lock().unwrap().insert(format!("/v1/files/{}", newer.file.sha256), (200, evil));
        let offer = hub::ClientOffer { client: newer, ..offer };
        update(&mods, || Ok(false), Some(&offer)).unwrap();
        assert_eq!(fs::read(mods.join("sixm.dll")).unwrap(), dll, "kept the verified build");
        // With nothing installed, a bad download is an error.
        let empty = root.path().join("empty");
        assert!(update(&empty, || Ok(false), Some(&offer)).is_err());
        // A running game stops the install.
        r.lock().unwrap().insert(format!("/v1/files/{}", offer.client.file.sha256), (200, b"MZ newer".to_vec()));
        assert!(update(&mods, || Ok(true), Some(&offer)).unwrap_err().contains("LARP"));
        assert_eq!(fs::read(mods.join("sixm.dll")).unwrap(), dll);
    }
    #[test]
    fn older_settings_still_load_and_new_ones_round_trip() {
        let old: Profile = serde_json::from_str(r#"{"larp":null,"server":"1.2.3.4:7777","join_server":true,"vodka_mods":false}"#).unwrap();
        assert_eq!(old.server.as_deref(), Some("1.2.3.4:7777"));
        assert!(old.window.is_none() && old.tab.is_none() && old.recent_servers.is_none() && old.forge_server.is_none());
        let p = Profile {
            window: Some([800.0, 600.0]),
            tab: Some("forge".into()),
            recent_servers: Some(vec!["1.2.3.4:7777".into()]),
            ..old
        };
        let back: Profile = serde_json::from_slice(&serde_json::to_vec(&p).unwrap()).unwrap();
        assert_eq!(back.window, Some([800.0, 600.0]));
        assert_eq!(back.tab.as_deref(), Some("forge"));
        assert_eq!(back.recent_servers.unwrap(), ["1.2.3.4:7777"]);
        // A settings file from before the hub: no hub settings, as before.
        let before: Profile = serde_json::from_str(
            r#"{"larp":null,"game":null,"server":"1.2.3.4:7777","join_server":true,"vodka_mods":true,
                "recent_servers":["1.2.3.4:7777"],"window":[720.0,640.0],"tab":"settings",
                "forge_server":null,"forge_resource":null}"#,
        )
        .unwrap();
        assert!(before.hub.is_none() && before.channel.is_none() && before.direct_connect.is_none() && before.last_hub_server.is_none());
        assert_eq!(hub::channel(&before), "stable");
        let hubbed = Profile {
            hub: Some("https://hub.example.com".into()),
            channel: Some("beta".into()),
            direct_connect: Some(true),
            last_hub_server: Some("ab".repeat(32)),
            ..before
        };
        let back: Profile = serde_json::from_slice(&serde_json::to_vec(&hubbed).unwrap()).unwrap();
        assert_eq!(hub::url(&back).as_deref(), Some("https://hub.example.com"));
        assert_eq!((hub::channel(&back).as_str(), back.direct_connect), ("beta", Some(true)));
    }
    #[test]
    #[ignore = "downloads the current signed SixM release, without changing the real game"]
    fn signed_install_second_launch_is_noop_and_preserves_files() {
        let root = tempfile::tempdir().unwrap();
        let mods = root.path().join("mods");
        let data = root.path().join("data");
        let cache = root.path().join("cache");
        for dir in [&mods, &data, &cache] {
            fs::create_dir(dir).unwrap();
        }
        let save = data.join("save.bin");
        fs::write(&save, b"Existing save").unwrap();
        let shader = cache.join("pipelines.bin");
        fs::write(&shader, b"Existing shader cache").unwrap();
        let dll = mods.join("sixm.dll");
        fs::write(&dll, b"Old local copy").unwrap();
        let other = mods.join("another.dll");
        fs::write(&other, b"Separate mod").unwrap();
        update(&mods, || Ok(false), None).unwrap();
        let bytes = fs::read(&dll).unwrap();
        assert!(bytes.starts_with(b"MZ"));
        let stamp = fs::metadata(&dll).unwrap().modified().unwrap();
        let marker = json::<Manifest>(&mods.join(".sixm-launcher-state.json")).unwrap();
        assert!(marker.build >= 56);
        assert_eq!(marker.sha256, sha256_hex(&bytes));
        assert_eq!(
            fs::read(mods.join("sixm.dll.before-launcher.bak")).unwrap(),
            b"Old local copy"
        );
        update(
            &mods,
            || panic!("Already current: no install should be attempted"),
            None,
        )
        .unwrap();
        assert_eq!(fs::metadata(&dll).unwrap().modified().unwrap(), stamp);
        assert_eq!(fs::read(save).unwrap(), b"Existing save");
        assert_eq!(fs::read(shader).unwrap(), b"Existing shader cache");
        assert_eq!(fs::read(other).unwrap(), b"Separate mod");
    }
}
