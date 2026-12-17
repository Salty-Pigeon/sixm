//! `gameroo-hub keeper`: the helper that runs beside the game servers on
//! their machine, for what a server can't do for itself: start when it is
//! stopped, stop, and put the previous GameRoo gamemode back.
//!
//! The hub never reaches out to a machine. Every few seconds the keeper asks
//! the hub (`POST /v1/game/keeper`), once for each server it keeps, signed
//! with that server's own key, and says how the server is: running or not,
//! the GameRoo version it has and the one it could go back to. The answer
//! carries what a super admin ordered on the admin page (`crate::orders`).
//! The keeper acts on three words and on nothing else:
//!
//! - `start`, `stop`: the server's service (`systemctl`).
//! - `rollback_gameroo`: the gamemode's folder goes back to the version
//!   before it, keeping its `data/`, and the server starts again.
//!
//! The versions it can go back to are its own copies. Now and then it looks
//! at the gamemode's folder (all but `data/`); a content it has not seen is
//! copied into its store as the newest version. Going back takes the one
//! before the running one, and sets the one left aside so the next new
//! version follows the good one.
//!
//! It runs as root (it reads the servers' keys and runs `systemctl`), so it
//! does little: these three actions, on the servers named when it starts.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use larp_net::Identity;
use ring::digest::{Context, SHA256};
use serde_json::{Value, json};

/// How often the hub is asked, for each server.
const EVERY: Duration = Duration::from_secs(5);
/// How often the gamemode's folder is looked at for a new version.
const LOOK_EVERY: Duration = Duration::from_secs(60);
/// The versions kept of one server's gamemode.
const KEEP: usize = 6;
/// The gamemode's resource, and the folder in it that is the server's own.
const RESOURCE: &str = "gameroo";
const DATA: &str = "data";

/// One server the keeper keeps.
pub struct Kept {
    /// Its short name, such as `au1`.
    pub name: String,
    /// Its folder: `sixm-server.key` and `resources/gameroo` are in it.
    pub dir: PathBuf,
    /// Its service.
    pub unit: String,
}

/// `name=dir` from the command line.
pub fn parse_kept(spec: &str, unit_prefix: &str) -> Result<Kept, String> {
    let (name, dir) = spec.split_once('=').ok_or_else(|| format!("--server {spec}: name=folder"))?;
    let name = name.trim();
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Err(format!("--server {spec}: the name is letters, digits and -"));
    }
    Ok(Kept { name: name.to_owned(), dir: PathBuf::from(dir.trim()), unit: format!("{unit_prefix}{name}") })
}

/// What starts and stops a server: `systemctl`, or a stand-in in tests.
pub trait Service {
    fn running(&self, unit: &str) -> bool;
    fn start(&self, unit: &str) -> Result<(), String>;
    fn stop(&self, unit: &str) -> Result<(), String>;
    /// Gives `path` and all in it the owner of `like`.
    fn own_like(&self, path: &Path, like: &Path) -> Result<(), String>;
}

pub struct Systemd;

fn run(program: &str, args: &[&str]) -> Result<(), String> {
    let out = std::process::Command::new(program).args(args).output().map_err(|e| format!("{program}: {e}"))?;
    if out.status.success() { Ok(()) } else { Err(format!("{program} {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim())) }
}

impl Service for Systemd {
    fn running(&self, unit: &str) -> bool {
        run("systemctl", &["is-active", "--quiet", unit]).is_ok()
    }
    fn start(&self, unit: &str) -> Result<(), String> {
        run("systemctl", &["start", unit])
    }
    fn stop(&self, unit: &str) -> Result<(), String> {
        run("systemctl", &["stop", unit])
    }
    fn own_like(&self, path: &Path, like: &Path) -> Result<(), String> {
        let (path, like) = (path.to_string_lossy(), format!("--reference={}", like.to_string_lossy()));
        run("chown", &["-R", &like, &path])
    }
}

/// Every file under `dir`, as paths from it with `/`, sorted. `skip` is a
/// name left out at the top (the gamemode's `data`). Links are not followed.
fn files(dir: &Path, skip: Option<&str>) -> Result<Vec<String>, String> {
    fn walk(root: &Path, at: &Path, skip: Option<&str>, out: &mut Vec<String>) -> std::io::Result<()> {
        for e in std::fs::read_dir(at)? {
            let e = e?;
            let (path, kind) = (e.path(), e.file_type()?);
            if at == root && skip.is_some_and(|s| e.file_name() == s) {
                continue;
            }
            if kind.is_dir() {
                walk(root, &path, None, out)?;
            } else if kind.is_file() {
                out.push(path.strip_prefix(root).unwrap_or(&path).to_string_lossy().replace('\\', "/"));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, dir, skip, &mut out).map_err(|e| format!("{}: {e}", dir.display()))?;
    out.sort();
    Ok(out)
}

/// A hash of the gamemode in `dir`: every file's path and bytes, without
/// `data/`.
pub fn content_hash(dir: &Path) -> Result<String, String> {
    let mut h = Context::new(&SHA256);
    for f in files(dir, Some(DATA))? {
        let bytes = std::fs::read(dir.join(&f)).map_err(|e| format!("{f}: {e}"))?;
        h.update(&(f.len() as u64).to_le_bytes());
        h.update(f.as_bytes());
        h.update(&(bytes.len() as u64).to_le_bytes());
        h.update(&bytes);
    }
    Ok(h.finish().as_ref().iter().map(|b| format!("{b:02x}")).collect())
}

/// `version = "..."` of the resource in `dir`, as a short plain word.
pub fn version_of(dir: &Path) -> String {
    let text = std::fs::read_to_string(dir.join("resource.toml")).unwrap_or_default();
    let v = text.parse::<toml::Table>().ok().and_then(|t| t.get("version").and_then(|v| v.as_str().map(str::to_owned))).unwrap_or_default();
    let clean: String = v.chars().filter(|c| c.is_ascii_alphanumeric() || "._-+".contains(*c)).take(24).collect();
    if clean.is_empty() { "unknown".into() } else { clean }
}

fn copy_tree(from: &Path, to: &Path, skip: Option<&str>) -> Result<(), String> {
    for f in files(from, skip)? {
        let dest = to.join(&f);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::copy(from.join(&f), &dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    }
    std::fs::create_dir_all(to).map_err(|e| format!("{}: {e}", to.display()))
}

/// One kept version: `<seq>-<version>-<hash>` in the store.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub seq: u64,
    pub version: String,
    pub hash: String,
    pub dir: PathBuf,
}

/// The kept versions of one server's gamemode, oldest first.
pub fn entries(store: &Path) -> Vec<Entry> {
    let mut out: Vec<Entry> = std::fs::read_dir(store)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let (seq, rest) = name.split_once('-')?;
            let (version, hash) = rest.rsplit_once('-')?;
            (hash.len() == 64 && e.path().is_dir()).then_some(())?;
            Some(Entry { seq: seq.parse().ok()?, version: version.to_owned(), hash: hash.to_owned(), dir: e.path() })
        })
        .collect();
    out.sort_by_key(|e| e.seq);
    out
}

/// Looks at the gamemode in `live`: a content not kept yet is copied into
/// `store` as the newest version. Gives the running entry.
pub fn look(live: &Path, store: &Path) -> Result<Entry, String> {
    let hash = content_hash(live)?;
    let all = entries(store);
    if let Some(e) = all.iter().find(|e| e.hash == hash) {
        return Ok(e.clone());
    }
    let seq = all.last().map_or(1, |e| e.seq + 1);
    let version = version_of(live);
    let dir = store.join(format!("{seq}-{version}-{hash}"));
    let tmp = store.join(format!(".new-{seq}"));
    let _ = std::fs::remove_dir_all(&tmp);
    copy_tree(live, &tmp, Some(DATA))?;
    std::fs::rename(&tmp, &dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    // The oldest give way, never the one just before the newest.
    for old in all.iter().rev().skip(KEEP - 1) {
        let _ = std::fs::remove_dir_all(&old.dir);
    }
    Ok(Entry { seq, version, hash, dir })
}

/// The version `current` could go back to: the newest kept before it.
pub fn previous(store: &Path, current: &Entry) -> Option<Entry> {
    entries(store).into_iter().rfind(|e| e.seq < current.seq)
}

/// Puts the version before the running one back in `live` (a server's
/// `resources/gameroo`), keeping its `data/`, with the server stopped
/// meanwhile if it ran. The version left is set aside in the store
/// (`left-...`), so it is no longer one to go back to. Gives the version now
/// in place.
pub fn rollback(kept: &Kept, store: &Path, service: &dyn Service) -> Result<String, String> {
    let live = kept.dir.join("resources").join(RESOURCE);
    let current = look(&live, store)?;
    let to = previous(store, &current).ok_or("there is no earlier version kept")?;
    let fresh = live.with_file_name(format!("{RESOURCE}.back"));
    let aside = live.with_file_name(format!("{RESOURCE}.left"));
    let _ = std::fs::remove_dir_all(&fresh);
    let _ = std::fs::remove_dir_all(&aside);
    copy_tree(&to.dir, &fresh, None)?;
    if content_hash(&fresh)? != to.hash {
        let _ = std::fs::remove_dir_all(&fresh);
        return Err("the kept version did not copy whole".into());
    }
    let ran = service.running(&kept.unit);
    if ran {
        service.stop(&kept.unit)?;
    }
    let swap = (|| -> Result<(), String> {
        let io = |what: &str, e: std::io::Error| format!("{what}: {e}");
        if live.join(DATA).exists() {
            std::fs::rename(live.join(DATA), fresh.join(DATA)).map_err(|e| io("moving data", e))?;
        }
        if let Err(e) = std::fs::rename(&live, &aside) {
            // Nothing changed but where data is: put it back.
            let _ = std::fs::rename(fresh.join(DATA), live.join(DATA));
            return Err(io("setting the running version aside", e));
        }
        if let Err(e) = std::fs::rename(&fresh, &live) {
            let _ = std::fs::rename(&aside, &live);
            let _ = std::fs::rename(fresh.join(DATA), live.join(DATA));
            return Err(io("putting the earlier version in place", e));
        }
        service.own_like(&live, &kept.dir.join("resources"))
    })();
    let started = if ran { service.start(&kept.unit) } else { Ok(()) };
    swap?;
    let _ = std::fs::remove_dir_all(&aside);
    let left = store.join(format!("left-{}-{}", current.seq, current.version));
    let _ = std::fs::remove_dir_all(&left);
    let _ = std::fs::rename(&current.dir, &left);
    started?;
    Ok(to.version)
}

/// What the keeper says of one server: `{name, running, gameroo: {current,
/// previous}}`.
pub fn report(kept: &Kept, store: &Path, service: &dyn Service) -> Value {
    let live = kept.dir.join("resources").join(RESOURCE);
    let current = look(&live, store).ok();
    let earlier = current.as_ref().and_then(|c| previous(store, c));
    json!({
        "name": kept.name,
        "running": service.running(&kept.unit),
        "gameroo": { "current": current.map(|c| c.version), "previous": earlier.map(|e| e.version) },
    })
}

/// Does one order; gives the line to log.
pub fn obey(word: &str, kept: &Kept, store: &Path, service: &dyn Service) -> String {
    let done = match word {
        "start" => service.start(&kept.unit).map(|()| "started".to_owned()),
        "stop" => service.stop(&kept.unit).map(|()| "stopped".to_owned()),
        "rollback_gameroo" => rollback(kept, store, service).map(|v| format!("GameRoo is back on {v}")),
        // Whatever else a hub says is not done.
        _ => return format!("{}: `{}` is not an order, ignored", kept.name, word.chars().take(32).collect::<String>()),
    };
    match done {
        Ok(what) => format!("{}: {word} ordered by the hub: {what}", kept.name),
        Err(e) => format!("{}: {word} ordered by the hub, failed: {e}", kept.name),
    }
}

/// Runs until the process ends: asks the hub for each server in turn.
pub fn keep(hub: &str, servers: Vec<Kept>, store: &Path) -> Result<(), String> {
    let mut all = Vec::new();
    for k in servers {
        let key_file = k.dir.join("sixm-server.key");
        let key = std::fs::read(&key_file).map_err(|e| format!("{}: {e}", key_file.display()))?;
        let identity = Identity::from_pkcs8(&key).map_err(|e| format!("{}: {e}", key_file.display()))?;
        let dir = store.join(&k.name);
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        println!("keeping {} ({}, {})", k.name, k.unit, k.dir.display());
        all.push((k, identity, dir));
    }
    if all.is_empty() {
        return Err("no --server given".into());
    }
    let service = Systemd;
    // What was last said of each, and when its folder was last looked at.
    let mut said: BTreeMap<String, (Value, Instant)> = BTreeMap::new();
    let mut state: BTreeMap<String, bool> = BTreeMap::new();
    loop {
        for (k, identity, dir) in &all {
            let fresh = said.get(&k.name).is_some_and(|(_, at)| at.elapsed() < LOOK_EVERY);
            let mut about = match said.get(&k.name) {
                Some((v, _)) if fresh => v.clone(),
                _ => {
                    let v = report(k, dir, &service);
                    said.insert(k.name.clone(), (v.clone(), Instant::now()));
                    v
                }
            };
            about["running"] = json!(service.running(&k.unit));
            let answer = larp_net::game_api::call(hub, identity, "POST", "/v1/game/keeper", Some(about.to_string().as_bytes()), Duration::from_secs(10));
            let ok = matches!(&answer, Ok(a) if a.status == 200);
            if state.insert(k.name.clone(), ok) != Some(ok) {
                match &answer {
                    Ok(a) if a.status == 200 => println!("{}: the hub hears this keeper", k.name),
                    Ok(a) => println!("{}: the hub said {}: {}", k.name, a.status, a.body.chars().take(200).collect::<String>()),
                    Err(e) => println!("{}: the hub could not be reached: {e:?}", k.name),
                }
            }
            let Ok(a) = answer else { continue };
            let orders: Vec<String> = serde_json::from_str::<Value>(&a.body).ok().and_then(|v| Some(v.get("orders")?.as_array()?.iter().filter_map(|w| w.as_str().map(str::to_owned)).take(4).collect())).unwrap_or_default();
            for word in orders {
                println!("{}", obey(&word, k, dir, &service));
                // What it says next is looked at afresh.
                said.remove(&k.name);
            }
        }
        std::thread::sleep(EVERY);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// A service that only remembers what it was told.
    #[derive(Default)]
    struct Fake {
        on: Mutex<bool>,
        log: Mutex<Vec<String>>,
    }

    impl Service for Fake {
        fn running(&self, _: &str) -> bool {
            *self.on.lock().unwrap()
        }
        fn start(&self, unit: &str) -> Result<(), String> {
            *self.on.lock().unwrap() = true;
            self.log.lock().unwrap().push(format!("start {unit}"));
            Ok(())
        }
        fn stop(&self, unit: &str) -> Result<(), String> {
            *self.on.lock().unwrap() = false;
            self.log.lock().unwrap().push(format!("stop {unit}"));
            Ok(())
        }
        fn own_like(&self, _: &Path, _: &Path) -> Result<(), String> {
            self.log.lock().unwrap().push("own".into());
            Ok(())
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gameroo-keeper-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Puts a gamemode of `version` in the server's folder, as a deploy does:
    /// its files change, its `data/` stays.
    fn deploy(server: &Path, version: &str, script: &str) {
        let live = server.join("resources").join(RESOURCE);
        std::fs::create_dir_all(live.join("server")).unwrap();
        std::fs::write(live.join("resource.toml"), format!("name = \"gameroo\"\nversion = \"{version}\"\n")).unwrap();
        std::fs::write(live.join("server").join("main.luau"), script).unwrap();
    }

    #[test]
    fn a_new_version_is_kept_once_and_data_is_not_part_of_it() {
        let root = scratch("look");
        let (server, store) = (root.join("au1"), root.join("store"));
        std::fs::create_dir_all(&store).unwrap();
        deploy(&server, "0.32", "print(32)");
        let live = server.join("resources").join(RESOURCE);
        std::fs::create_dir_all(live.join(DATA)).unwrap();
        std::fs::write(live.join(DATA).join("save.json"), "{}").unwrap();
        let a = look(&live, &store).unwrap();
        assert_eq!((a.seq, a.version.as_str()), (1, "0.32"));
        assert!(!a.dir.join(DATA).exists(), "the server's own data is not kept as a version");
        assert_eq!(previous(&store, &a), None);
        // What the server saves changes nothing.
        std::fs::write(live.join(DATA).join("save.json"), "{\"level\": 2}").unwrap();
        assert_eq!(look(&live, &store).unwrap(), a);
        deploy(&server, "0.35", "print(35)");
        let b = look(&live, &store).unwrap();
        assert_eq!((b.seq, b.version.as_str(), entries(&store).len()), (2, "0.35", 2));
        assert_eq!(previous(&store, &b), Some(a));
        // Only the last few are kept.
        for n in 0..10 {
            deploy(&server, "0.40", &format!("print({n})"));
            look(&live, &store).unwrap();
        }
        let kept = entries(&store);
        assert_eq!((kept.len(), kept.last().unwrap().seq), (KEEP, 12));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn going_back_keeps_data_restarts_a_running_server_and_drops_the_version_left() {
        let root = scratch("back");
        let (server, store) = (root.join("au1"), root.join("store"));
        std::fs::create_dir_all(&store).unwrap();
        let kept = Kept { name: "au1".into(), dir: server.clone(), unit: "sixm-au1".into() };
        let live = server.join("resources").join(RESOURCE);
        let service = Fake::default();
        deploy(&server, "0.32", "print(32)");
        assert!(obey("rollback_gameroo", &kept, &store, &service).contains("failed: there is no earlier version kept"));
        assert_eq!(report(&kept, &store, &service), json!({ "name": "au1", "running": false, "gameroo": { "current": "0.32", "previous": null } }));
        deploy(&server, "0.35", "print(35)");
        std::fs::write(live.join("extra.luau"), "new in 0.35").unwrap();
        std::fs::create_dir_all(live.join(DATA).join("published")).unwrap();
        std::fs::write(live.join(DATA).join("published").join("map.json"), "a map").unwrap();
        service.start("sixm-au1").unwrap();
        assert_eq!(report(&kept, &store, &service)["gameroo"], json!({ "current": "0.35", "previous": "0.32" }));

        let said = obey("rollback_gameroo", &kept, &store, &service);
        assert!(said.ends_with("GameRoo is back on 0.32"), "{said}");
        assert_eq!(version_of(&live), "0.32");
        assert_eq!(std::fs::read_to_string(live.join("server").join("main.luau")).unwrap(), "print(32)");
        assert!(!live.join("extra.luau").exists(), "a file only the newer version had is gone");
        assert_eq!(std::fs::read_to_string(live.join(DATA).join("published").join("map.json")).unwrap(), "a map");
        assert_eq!(*service.log.lock().unwrap(), ["start sixm-au1", "stop sixm-au1", "own", "start sixm-au1"]);
        assert!(service.running("sixm-au1"));
        assert!(!live.with_file_name("gameroo.left").exists() && !live.with_file_name("gameroo.back").exists());
        // The version left is no longer one to go back to, and there is none before 0.32.
        assert_eq!(report(&kept, &store, &service)["gameroo"], json!({ "current": "0.32", "previous": null }));
        // The next new version follows the good one.
        deploy(&server, "0.36", "print(36)");
        assert_eq!(report(&kept, &store, &service)["gameroo"], json!({ "current": "0.36", "previous": "0.32" }));
        // A stopped server stays stopped; other words do nothing.
        service.stop("sixm-au1").unwrap();
        obey("rollback_gameroo", &kept, &store, &service);
        assert!(!service.running("sixm-au1") && version_of(&live) == "0.32");
        assert!(obey("rm -rf /", &kept, &store, &service).contains("not an order"));
        assert!(obey("start", &kept, &store, &service).ends_with("started") && service.running("sixm-au1"));
        assert!(obey("stop", &kept, &store, &service).ends_with("stopped") && !service.running("sixm-au1"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn servers_are_named_on_the_command_line() {
        let k = parse_kept("au1=/opt/gameroo/au1", "sixm-").unwrap();
        assert_eq!((k.name.as_str(), k.unit.as_str(), k.dir.as_path()), ("au1", "sixm-au1", Path::new("/opt/gameroo/au1")));
        assert!(parse_kept("au1", "sixm-").is_err());
        assert!(parse_kept("a b=/x", "sixm-").is_err());
        assert!(parse_kept("../x=/x", "sixm-").is_err());
    }
}
