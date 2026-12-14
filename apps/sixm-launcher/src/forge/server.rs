//! The local Forge server (docs/FORGE.md, part 3): a `sixm-server.exe` the
//! launcher starts on 127.0.0.1 with the `forge` resource, and stops again.
//! Only the process started here is ever stopped.
//!
//! Its workspace, `%LOCALAPPDATA%\GameRooLauncher\forge`:
//!   server.toml          written once if missing
//!   sixm-server.key      the server's identity (the server makes it)
//!   server.log           what the server says (the previous run's: server.prev.log)
//!   resources/forge/     the resource's code, synced from its source; data/ is the maps

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::net::UdpSocket;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::{Duration, Instant};

pub(crate) const DEFAULT_PORT: u16 = 30125;
pub(crate) const EXE: &str = "sixm-server.exe";
pub(crate) const RESOURCE: &str = "forge";
/// What the server prints once it serves: `<time> sixm-server on <addr> (UDP/QUIC); ...`.
const READY: &str = "sixm-server on ";
/// How long a start may take before it is given up.
const START_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the resource has to save, once asked to stop, before the server is ended.
const STOP_GRACE: Duration = Duration::from_secs(3);

/// The minimal settings. Every key is one `Config` in sixm-server's
/// config.rs knows (it refuses unknown ones); the command line's flags win.
const SERVER_TOML: &str = r#"# GameRoo Forge: a server on this PC only, for editing maps.
# The launcher wrote this once; its command line wins over what is here.
who = "home"
open_port = false
max_players = 8
time = "12:00"
minute_ms = 0
weather = "clear"
ambient = false

[list]
name = "GameRoo Forge"
"#;

pub(crate) fn workspace(local: &Path) -> PathBuf {
    local.join(crate::SETTINGS_FOLDER).join("forge")
}
pub(crate) fn resource_dir(ws: &Path) -> PathBuf {
    ws.join("resources").join(RESOURCE)
}
pub(crate) fn data_dir(ws: &Path) -> PathBuf {
    resource_dir(ws).join("data")
}

/// Where `sixm-server.exe` may be, in order: beside the launcher, one
/// folder up, then (for a development build) `target\release` in the
/// launcher's ancestors.
pub(crate) fn server_candidates(launcher: &Path) -> Vec<PathBuf> {
    let Some(dir) = launcher.parent() else { return Vec::new() };
    let mut list = vec![dir.join(EXE)];
    if let Some(up) = dir.parent() {
        list.push(up.join(EXE));
    }
    list.extend(dir.ancestors().map(|a| a.join("target").join("release").join(EXE)));
    list.dedup();
    list
}

/// The server to start: the one chosen in Settings (Developer), else the
/// one downloaded from the hub or shipped as the seed (`content`, the
/// content store's folder), else the first found.
pub(crate) fn find_server(chosen: Option<&Path>, launcher: &Path, content: &Path) -> Option<PathBuf> {
    match chosen {
        Some(p) => crate::is_exe(p).then(|| p.to_owned()),
        None => crate::hub::content::server_exe(content, launcher)
            .filter(|p| crate::is_exe(p))
            .or_else(|| server_candidates(launcher).into_iter().find(|p| crate::is_exe(p))),
    }
}

fn is_resource(p: &Path) -> bool {
    p.is_absolute() && p.join("resource.toml").is_file()
}

/// The `forge` resource's source: chosen in Settings (Developer), else the
/// one downloaded from the hub or shipped as the seed, else `forge\` beside
/// the launcher, else `GAMEROO_FORGE_RESOURCE`.
pub(crate) fn find_resource(chosen: Option<&Path>, launcher: &Path, content: &Path) -> Option<PathBuf> {
    if let Some(p) = chosen {
        return is_resource(p).then(|| p.to_owned());
    }
    crate::hub::content::forge_resource(content, launcher)
        .filter(|p| is_resource(p))
        .or_else(|| launcher.parent().map(|d| d.join(RESOURCE)).filter(|p| is_resource(p)))
        .or_else(|| crate::env_path("GAMEROO_FORGE_RESOURCE").filter(|p| is_resource(p)))
}

/// What the sync leaves alone: the maps (`data/`) and the resource's own
/// `store.json`, at the top of the resource.
fn kept(rel: &Path) -> bool {
    let mut parts = rel.components();
    let first = parts.next().map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase());
    match first.as_deref() {
        Some("data") => true,
        Some("store.json") => parts.next().is_none(),
        _ => false,
    }
}

/// The files under `root`, relative, without following links.
fn files(root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        let Ok(rd) = fs::read_dir(root.join(&rel)) else { continue };
        for e in rd {
            let e = e?;
            let t = e.file_type()?;
            let r = rel.join(e.file_name());
            if t.is_dir() {
                if r.components().count() < 16 {
                    stack.push(r);
                }
            } else if t.is_file() {
                out.push(r);
            }
        }
    }
    Ok(out)
}

/// Makes `dest` hold `src`'s code: copies what changed, removes code files
/// `src` no longer has. `data/` and `store.json` are never touched, in
/// either. Returns how many files were copied and removed.
pub(crate) fn sync_resource(src: &Path, dest: &Path) -> Result<(usize, usize), String> {
    let err = |p: &Path, e: io::Error| format!("{}: {e}", p.display());
    let wanted: Vec<PathBuf> = files(src).map_err(|e| err(src, e))?.into_iter().filter(|r| !kept(r)).collect();
    fs::create_dir_all(dest).map_err(|e| err(dest, e))?;
    let mut copied = 0;
    for rel in &wanted {
        let (from, to) = (src.join(rel), dest.join(rel));
        let bytes = fs::read(&from).map_err(|e| err(&from, e))?;
        if fs::read(&to).ok().as_deref() == Some(&bytes[..]) {
            continue;
        }
        fs::create_dir_all(to.parent().unwrap()).map_err(|e| err(&to, e))?;
        crate::atomic(&to, &bytes).map_err(|e| err(&to, e))?;
        copied += 1;
    }
    let mut removed = 0;
    for rel in files(dest).map_err(|e| err(dest, e))? {
        if !kept(&rel) && !wanted.contains(&rel) {
            let p = dest.join(&rel);
            fs::remove_file(&p).map_err(|e| err(&p, e))?;
            removed += 1;
            // Folders left empty go too.
            let mut dir = rel.parent();
            while let Some(d) = dir.filter(|d| !d.as_os_str().is_empty() && !kept(d)) {
                if fs::remove_dir(dest.join(d)).is_err() {
                    break;
                }
                dir = d.parent();
            }
        }
    }
    Ok((copied, removed))
}

/// Writes `server.toml` if there is none (a changed one is the player's).
pub(crate) fn ensure_config(ws: &Path) -> Result<PathBuf, String> {
    let file = ws.join("server.toml");
    if !file.exists() {
        fs::create_dir_all(ws).map_err(|e| format!("{}: {e}", ws.display()))?;
        crate::atomic(&file, SERVER_TOML.as_bytes()).map_err(|e| format!("{}: {e}", file.display()))?;
    }
    Ok(file)
}

/// A UDP port free on 127.0.0.1, from `from` on. The server listens on UDP
/// only (QUIC), so no TCP test; it would also move on by itself (up to 9
/// ports), and its serving line says where. Only loopback is tried, so the
/// test can't bring up a firewall prompt.
pub(crate) fn free_port(from: u16) -> u16 {
    (from..from.saturating_add(50)).find(|&p| UdpSocket::bind(("127.0.0.1", p)).is_ok()).unwrap_or(from)
}

/// The port in the server's "serving" line, if `log` has it.
pub(crate) fn ready_port(log: &str) -> Option<u16> {
    log.lines().find_map(|l| {
        let addr = l.split(READY).nth(1)?.split_whitespace().next()?;
        addr.parse::<std::net::SocketAddr>().ok().map(|a| a.port())
    })
}

/// The command line, as the server is started.
pub(crate) fn args(ws: &Path, port: u16) -> Vec<String> {
    let p = |rel: &str| ws.join(rel).display().to_string();
    vec![
        "--config".into(),
        p("server.toml"),
        "--who".into(),
        "home".into(),
        "--bind".into(),
        format!("127.0.0.1:{port}"),
        "--resources".into(),
        p("resources"),
        "--key".into(),
        p("sixm-server.key"),
        "--name".into(),
        "GameRoo Forge".into(),
        "--no-ambient".into(),
        "--no-open-port".into(),
    ]
}

/// The end of `file`, `lines` lines at most.
pub(crate) fn tail(file: &Path, lines: usize) -> String {
    let mut text = String::new();
    if let Ok(mut f) = File::open(file) {
        let len = f.metadata().map_or(0, |m| m.len());
        let _ = f.seek(SeekFrom::Start(len.saturating_sub(16 * 1024)));
        let mut bytes = Vec::new();
        let _ = f.read_to_end(&mut bytes);
        text = String::from_utf8_lossy(&bytes).into_owned();
    }
    let all: Vec<&str> = text.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum State {
    Stopped,
    Starting,
    Running(u16),
    Stopping,
    /// It ended by itself, or never came up: why, and the log's end.
    Crashed(String),
}

/// Something that happened since the last `poll`.
#[derive(Debug, PartialEq)]
pub(crate) enum Event {
    Ready(u16),
    Failed(String),
    Stopped,
}

pub(crate) struct Server {
    pub ws: PathBuf,
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    job: Option<job::Job>,
    state: State,
    since: Instant,
}

impl Server {
    pub fn new(ws: PathBuf) -> Self {
        Self { ws, child: None, stdin: None, job: None, state: State::Stopped, since: Instant::now() }
    }
    pub fn state(&self) -> &State {
        &self.state
    }
    pub fn log_file(&self) -> PathBuf {
        self.ws.join("server.log")
    }
    /// The server started here is up or on its way: the map files are its.
    pub fn owns_files(&self) -> bool {
        self.child.is_some()
    }
    /// Starts `exe` on a free port from 30125. The resource's code must be
    /// synced and `server.toml` written first.
    pub fn start(&mut self, exe: &Path) -> Result<(), String> {
        if self.child.is_some() {
            return Ok(());
        }
        let ws = self.ws.clone();
        fs::create_dir_all(&ws).map_err(|e| format!("{}: {e}", ws.display()))?;
        let log = self.log_file();
        if log.exists() {
            let _ = fs::rename(&log, ws.join("server.prev.log"));
        }
        let out = File::create(&log).map_err(|e| format!("{}: {e}", log.display()))?;
        let err = out.try_clone().map_err(|e| e.to_string())?;
        let port = free_port(DEFAULT_PORT);
        let mut cmd = Command::new(exe);
        cmd.args(args(&ws, port))
            .current_dir(&ws)
            .stdin(Stdio::piped())
            .stdout(out)
            .stderr(err);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn().map_err(|e| format!("Could not start {}: {e}", exe.display()))?;
        self.job = job::Job::holding(&child);
        self.stdin = child.stdin.take();
        self.child = Some(child);
        self.state = State::Starting;
        self.since = Instant::now();
        Ok(())
    }

    /// Asks the resource to stop (so it saves), then ends the server a few
    /// seconds later in `poll`.
    pub fn stop(&mut self) {
        if self.child.is_none() {
            self.state = State::Stopped;
            return;
        }
        if self.state != State::Stopping {
            self.ask_resource_to_stop();
            self.state = State::Stopping;
            self.since = Instant::now();
        }
    }

    fn ask_resource_to_stop(&mut self) {
        if let Some(stdin) = self.stdin.as_mut() {
            let _ = writeln!(stdin, "stop {RESOURCE}");
            let _ = stdin.flush();
        }
    }

    fn end(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.stdin = None;
        self.job = None;
    }

    /// Stops now, waiting `grace` for the resource to save (on exit).
    pub fn stop_blocking(&mut self, grace: Duration) {
        if self.child.is_none() {
            return;
        }
        if self.state != State::Stopping {
            self.ask_resource_to_stop();
            self.since = Instant::now();
        }
        let until = self.since + grace;
        while Instant::now() < until {
            if self.child.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(Some(_)))) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        self.end();
        self.state = State::Stopped;
    }

    /// Notices the server coming up, ending, or taking too long.
    pub fn poll(&mut self) -> Option<Event> {
        let child = self.child.as_mut()?;
        if let Ok(Some(status)) = child.try_wait() {
            let stopping = self.state == State::Stopping;
            self.end();
            if stopping {
                self.state = State::Stopped;
                return Some(Event::Stopped);
            }
            let why = format!("The Forge server ended ({status}).");
            self.state = State::Crashed(why.clone());
            return Some(Event::Failed(why));
        }
        match self.state {
            State::Starting => {
                let log = fs::read_to_string(self.log_file()).unwrap_or_default();
                if let Some(port) = ready_port(&log) {
                    self.state = State::Running(port);
                    return Some(Event::Ready(port));
                }
                if self.since.elapsed() > START_TIMEOUT {
                    self.end();
                    let why = "The Forge server didn't start in time.".to_owned();
                    self.state = State::Crashed(why.clone());
                    return Some(Event::Failed(why));
                }
            }
            State::Stopping if self.since.elapsed() > STOP_GRACE => {
                self.end();
                self.state = State::Stopped;
                return Some(Event::Stopped);
            }
            _ => {}
        }
        None
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop_blocking(Duration::from_millis(1500));
    }
}

/// A Windows job that ends the server with the launcher, even if the
/// launcher itself is ended: only the process put in it.
#[cfg(windows)]
mod job {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
    };

    pub(crate) struct Job(HANDLE);

    impl Job {
        pub fn holding(child: &std::process::Child) -> Option<Self> {
            unsafe {
                let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if h.is_null() {
                    return None;
                }
                let job = Job(h);
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok = SetInformationJobObject(
                    h,
                    JobObjectExtendedLimitInformation,
                    (&raw const info).cast(),
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if ok == 0 || AssignProcessToJobObject(h, child.as_raw_handle() as HANDLE) == 0 {
                    return None;
                }
                Some(job)
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

#[cfg(not(windows))]
mod job {
    pub(crate) struct Job;
    impl Job {
        pub fn holding(_: &std::process::Child) -> Option<Self> {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_serving_line_gives_the_port() {
        let log = "12:00:01 settings from server.toml\n12:00:02 sixm-server on 127.0.0.1:30126 (UDP/QUIC); certificate sha256 ab\n";
        assert_eq!(ready_port(log), Some(30126));
        assert_eq!(ready_port("12:00:01 UDP port 30125 is in use on this PC: using 30126 instead"), None);
        assert_eq!(ready_port(""), None);
    }

    #[test]
    fn sync_copies_code_and_never_touches_data() {
        let t = tempfile::tempdir().unwrap();
        let (src, dest) = (t.path().join("src"), t.path().join("ws/resources/forge"));
        for (f, text) in [
            ("resource.toml", "name"),
            ("server/store.luau", "store"),
            ("ui/index.html", "ui"),
            ("data/maps/should-not-copy.json", "{}"),
            ("store.json", "{}"),
        ] {
            fs::create_dir_all(src.join(f).parent().unwrap()).unwrap();
            fs::write(src.join(f), text).unwrap();
        }
        for (f, text) in [("data/maps/m-a.json", "mine"), ("store.json", "kept"), ("old/gone.luau", "stale"), ("ui/index.html", "old")] {
            fs::create_dir_all(dest.join(f).parent().unwrap()).unwrap();
            fs::write(dest.join(f), text).unwrap();
        }
        assert_eq!(sync_resource(&src, &dest).unwrap(), (3, 1));
        assert_eq!(fs::read_to_string(dest.join("ui/index.html")).unwrap(), "ui");
        assert_eq!(fs::read_to_string(dest.join("server/store.luau")).unwrap(), "store");
        assert_eq!(fs::read_to_string(dest.join("data/maps/m-a.json")).unwrap(), "mine");
        assert!(!dest.join("data/maps/should-not-copy.json").exists());
        assert_eq!(fs::read_to_string(dest.join("store.json")).unwrap(), "kept");
        assert!(!dest.join("old").exists(), "stale code and its empty folder go");
        // Again: nothing to do.
        assert_eq!(sync_resource(&src, &dest).unwrap(), (0, 0));
    }

    #[test]
    fn config_is_written_once_with_known_keys_only() {
        let t = tempfile::tempdir().unwrap();
        let file = ensure_config(t.path()).unwrap();
        // The keys sixm-server's `Config` accepts (it denies unknown ones).
        const KNOWN: &[&str] = &[
            "who", "open_port", "introduce", "bind", "max_players", "min_build", "old_builds", "time", "minute_ms",
            "weather", "ambient", "first_join", "welcome", "name_filter", "resources", "key",
        ];
        const LIST: &[&str] = &["enabled", "site", "name", "description", "tags", "public", "story"];
        let mut table = "";
        for line in fs::read_to_string(&file).unwrap().lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') {
                table = line;
                assert_eq!(table, "[list]");
                continue;
            }
            let key = line.split('=').next().unwrap().trim();
            assert!(if table.is_empty() { KNOWN } else { LIST }.contains(&key), "{key}");
        }
        fs::write(&file, "who = \"home\"\n").unwrap();
        ensure_config(t.path()).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "who = \"home\"\n");
    }

    #[test]
    fn finds_the_server_beside_above_or_in_a_cargo_target() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let launcher = root.join("repo/target/debug/sixm-launcher.exe");
        let content = root.join("local/content");
        fs::create_dir_all(launcher.parent().unwrap()).unwrap();
        assert_eq!(find_server(None, &launcher, &content), None);
        let dev = root.join("repo/target/release").join(EXE);
        fs::create_dir_all(dev.parent().unwrap()).unwrap();
        fs::write(&dev, []).unwrap();
        assert_eq!(find_server(None, &launcher, &content), Some(dev.clone()));
        let up = root.join("repo/target").join(EXE);
        fs::write(&up, []).unwrap();
        assert_eq!(find_server(None, &launcher, &content), Some(up));
        let beside = launcher.with_file_name(EXE);
        fs::write(&beside, []).unwrap();
        assert_eq!(find_server(None, &launcher, &content), Some(beside));
        // The seed beside the launcher, then a download, come first.
        let seed = launcher.with_file_name("content").join("server").join(EXE);
        fs::create_dir_all(seed.parent().unwrap()).unwrap();
        fs::write(&seed, []).unwrap();
        assert_eq!(find_server(None, &launcher, &content), Some(seed));
        let sha = "c".repeat(64);
        crate::hub::content::install(&content, crate::hub::content::Kind::Server, &sha, "18801", |d| {
            fs::write(d.join(EXE), b"MZ").map_err(|e| e.to_string())
        })
        .unwrap();
        assert_eq!(find_server(None, &launcher, &content), Some(content.join("server").join(&sha).join(EXE)));
        // A choice wins, if it is a program.
        assert_eq!(find_server(Some(&dev), &launcher, &content), Some(dev));
        assert_eq!(find_server(Some(&root.join("nothing.exe")), &launcher, &content), None);
    }

    #[test]
    fn finds_the_resource_beside_the_launcher_or_chosen() {
        let t = tempfile::tempdir().unwrap();
        let launcher = t.path().join("sixm-launcher.exe");
        let content = t.path().join("local/content");
        let chosen = t.path().join("elsewhere");
        fs::create_dir_all(&chosen).unwrap();
        assert_eq!(find_resource(Some(&chosen), &launcher, &content), None, "no resource.toml");
        fs::write(chosen.join("resource.toml"), "").unwrap();
        assert_eq!(find_resource(Some(&chosen), &launcher, &content), Some(chosen.clone()));
        let beside = t.path().join(RESOURCE);
        fs::create_dir_all(&beside).unwrap();
        fs::write(beside.join("resource.toml"), "").unwrap();
        assert_eq!(find_resource(None, &launcher, &content), Some(beside));
        let seed = t.path().join("content").join(RESOURCE);
        fs::create_dir_all(&seed).unwrap();
        fs::write(seed.join("resource.toml"), "").unwrap();
        assert_eq!(find_resource(None, &launcher, &content), Some(seed));
        // The developer's choice still wins over the seed.
        assert_eq!(find_resource(Some(&chosen), &launcher, &content), Some(chosen));
    }

    /// A new `forge` from the hub (a resource zip, unpacked into the content
    /// store) replaces the workspace's code, and the player's maps stay.
    #[test]
    fn a_downloaded_resource_replaces_the_code_and_keeps_the_maps() {
        use crate::hub::content::{Kind, install};
        let t = tempfile::tempdir().unwrap();
        let (src, content, launcher) = (t.path().join("publish/forge"), t.path().join("content"), t.path().join("app/sixm-launcher.exe"));
        for (f, text) in [("resource.toml", "name = \"forge\""), ("server/main.luau", "v2"), ("data/maps/theirs.json", "{}")] {
            fs::create_dir_all(src.join(f).parent().unwrap()).unwrap();
            fs::write(src.join(f), text).unwrap();
        }
        let zip = gameroo_channel::resource::pack(&src).unwrap();
        let sha = gameroo_channel::sha256_hex(&zip);
        install(&content, Kind::Forge, &sha, "2", |d| crate::hub::format::unpack_resource(&zip, d)).unwrap();
        let from = find_resource(None, &launcher, &content).unwrap();
        assert!(!from.join("data").exists(), "a resource zip never has data/");
        let ws = t.path().join("ws");
        let dest = resource_dir(&ws);
        for (f, text) in [("server/main.luau", "v1"), ("server/old.luau", "gone"), ("data/maps/mine.json", "my map"), ("store.json", "mine")] {
            fs::create_dir_all(dest.join(f).parent().unwrap()).unwrap();
            fs::write(dest.join(f), text).unwrap();
        }
        sync_resource(&from, &dest).unwrap();
        assert_eq!(fs::read_to_string(dest.join("server/main.luau")).unwrap(), "v2");
        assert!(!dest.join("server/old.luau").exists());
        assert_eq!(fs::read_to_string(data_dir(&ws).join("maps/mine.json")).unwrap(), "my map");
        assert_eq!(fs::read_to_string(dest.join("store.json")).unwrap(), "mine");
        assert!(!dest.join("data/maps/theirs.json").exists());
    }

    #[test]
    fn the_command_line_names_the_workspace() {
        let ws = Path::new(r"C:\ws");
        let a = args(ws, 30125).join(" ");
        assert!(a.contains("--bind 127.0.0.1:30125"));
        assert!(a.contains(r"--resources C:\ws\resources"));
        assert!(a.contains(r"--config C:\ws\server.toml"));
        assert!(a.contains("--who home") && a.contains("--no-ambient"));
        assert!(free_port(DEFAULT_PORT) >= DEFAULT_PORT);
    }
}
