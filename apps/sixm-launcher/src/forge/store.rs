//! The Forge map library on disk: `<ws>/resources/forge/data` (docs/FORGE.md,
//! part 2). The resource's `MapStore` owns these files while the Forge server
//! runs; the launcher reads them at any time and changes them only while the
//! server is stopped. The exceptions, safe at any time, are `launch.json`
//! and new files in `inbox/`. The window enforces that; this module only
//! does the work, each write whole or not at all (`crate::atomic`).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

pub(crate) const MAP_FORMAT: &str = "gameroo-forge-map";
pub(crate) const INDEX_FORMAT: &str = "gameroo-forge-index";
/// The largest file `data.*` keeps.
pub(crate) const FILE_LIMIT: u64 = 8 * 1024 * 1024;
/// The longest name a map may have.
pub(crate) const NAME_LIMIT: usize = 48;

/// A map in the library, as the Forge tab shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Summary {
    pub id: String,
    pub name: String,
    pub author: String,
    pub created: u64,
    pub updated: u64,
    pub revision: u64,
    pub objects: u64,
    pub markers: u64,
    /// The saved file's size, bytes.
    pub size: u64,
    /// Newer unsaved work is waiting in `autosave/`.
    pub autosave: bool,
    pub backups: usize,
}

/// One file in `backups/<id>/`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Backup {
    pub ms: u64,
    pub path: PathBuf,
    pub objects: u64,
    pub revision: u64,
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// A path part `data.*` accepts: `[A-Za-z0-9._-]{1,64}`, not `.` or `..`.
/// Ids from files are checked with it before they name a file.
pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 59 // room for ".json"
        && !id.starts_with('.')
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// A map's name, tidied, or why it can't be one. `others` are the names
/// already in the library (case doesn't make a name different).
pub(crate) fn check_name<'a>(name: &str, others: impl IntoIterator<Item = &'a str>) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Give the map a name.".into());
    }
    if name.chars().count() > NAME_LIMIT {
        return Err(format!("Keep the name to {NAME_LIMIT} characters."));
    }
    if name.chars().any(char::is_control) {
        return Err("The name can't contain control characters.".into());
    }
    if others.into_iter().any(|o| o.trim().eq_ignore_ascii_case(name)) {
        return Err(format!("There is already a map called \"{name}\"."));
    }
    Ok(name.to_owned())
}

/// A new map id, as the resource makes them: `m-<ms in base 36>-<4 hex>`.
pub(crate) fn new_id(now: u64) -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(now);
    let mut n = now;
    let mut base36 = Vec::new();
    loop {
        base36.push(b"0123456789abcdefghijklmnopqrstuvwxyz"[(n % 36) as usize]);
        n /= 36;
        if n == 0 {
            break;
        }
    }
    base36.reverse();
    format!("m-{}-{:04x}", String::from_utf8_lossy(&base36), h.finish() & 0xffff)
}

/// "just now", "5 min ago", "2 h ago", "3 days ago".
pub(crate) fn ago(now: u64, then: u64) -> String {
    if then == 0 {
        return "never".into();
    }
    let s = now.saturating_sub(then) / 1000;
    match s {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", s / 60),
        3600..=86_399 => format!("{} h ago", s / 3600),
        86_400..=172_799 => "yesterday".into(),
        _ => format!("{} days ago", s / 86_400),
    }
}

/// The folders of the library, under a resource's `data/`.
#[derive(Clone, Debug)]
pub(crate) struct Store {
    pub data: PathBuf,
}

fn read_json(p: &Path) -> Result<Value, String> {
    let bytes = crate::read(p, FILE_LIMIT).map_err(|e| format!("{}: {e}", p.display()))?;
    serde_json::from_slice(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes))
        .map_err(|e| format!("{}: {e}", p.display()))
}

fn write_json(p: &Path, v: &Value) -> Result<(), String> {
    let dir = p.parent().ok_or("missing folder")?;
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let bytes = serde_json::to_vec_pretty(v).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > FILE_LIMIT {
        return Err("The map is larger than Forge's 8 MiB limit.".into());
    }
    crate::atomic(p, &bytes).map_err(|e| format!("{}: {e}", p.display()))
}

fn num(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(|x| x.as_u64().or_else(|| x.as_f64().map(|f| f.max(0.0) as u64))).unwrap_or(0)
}
fn text(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}
/// A map's list, counted; an index entry's count, as it is.
fn count(v: &Value, key: &str) -> u64 {
    match v.get(key) {
        Some(Value::Array(a)) => a.len() as u64,
        Some(_) => num(v, key),
        None => 0,
    }
}

/// A map file's summary (its `id` is the file's, whatever the file says).
pub(crate) fn summarize(id: &str, map: &Value) -> Summary {
    Summary {
        id: id.to_owned(),
        name: Some(text(map, "name")).filter(|n| !n.trim().is_empty()).unwrap_or_else(|| id.to_owned()),
        author: text(map, "author"),
        created: num(map, "created"),
        updated: num(map, "updated"),
        revision: num(map, "revision"),
        objects: count(map, "objects"),
        markers: count(map, "markers"),
        ..Default::default()
    }
}

/// An index entry, the shape docs/FORGE.md gives it.
fn summary_json(s: &Summary) -> Value {
    json!({
        "id": s.id, "name": s.name, "updated": s.updated, "created": s.created,
        "revision": s.revision, "objects": s.objects, "markers": s.markers, "author": s.author,
    })
}

/// Checks an imported map: our format, version 1, with lists of objects
/// (and markers, if any). Returns the map and its name.
pub(crate) fn validate_map(bytes: &[u8]) -> Result<(Value, String), String> {
    if bytes.len() as u64 > FILE_LIMIT {
        return Err("The file is larger than Forge's 8 MiB limit.".into());
    }
    let v: Value = serde_json::from_slice(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes))
        .map_err(|e| format!("Not a JSON file: {e}"))?;
    if v.get("format").and_then(Value::as_str) != Some(MAP_FORMAT) {
        return Err(format!("Not a Forge map (its \"format\" isn't \"{MAP_FORMAT}\")."));
    }
    match v.get("version").and_then(Value::as_u64) {
        Some(1) => {}
        Some(n) => return Err(format!("This map is format version {n}; this launcher reads version 1.")),
        None => return Err("The map has no version.".into()),
    }
    if !v.get("objects").is_some_and(Value::is_array) {
        return Err("The map has no object list.".into());
    }
    if v.get("markers").is_some_and(|m| !m.is_array()) {
        return Err("The map's markers aren't a list.".into());
    }
    let name = text(&v, "name");
    let name = if name.trim().is_empty() { "Imported map".to_owned() } else { name.trim().to_owned() };
    Ok((v, name))
}

impl Store {
    pub fn new(data: PathBuf) -> Self {
        Self { data }
    }
    fn maps(&self) -> PathBuf {
        self.data.join("maps")
    }
    pub fn map_file(&self, id: &str) -> PathBuf {
        self.maps().join(format!("{id}.json"))
    }
    fn trash_file(&self, id: &str) -> PathBuf {
        self.data.join("trash").join(format!("{id}.json"))
    }
    fn autosave_file(&self, id: &str) -> PathBuf {
        self.data.join("autosave").join(format!("{id}.json"))
    }
    fn backup_dir(&self, id: &str) -> PathBuf {
        self.data.join("backups").join(id)
    }
    fn index_file(&self) -> PathBuf {
        self.data.join("index.json")
    }

    /// The ids of the `.json` files in `dir`.
    fn ids_in(dir: &Path) -> Vec<String> {
        let Ok(rd) = fs::read_dir(dir) else { return Vec::new() };
        let mut ids: Vec<String> = rd
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                let id = name.strip_suffix(".json")?;
                valid_id(id).then(|| id.to_owned())
            })
            .collect();
        ids.sort();
        ids
    }

    /// The summaries in `index.json`, if it is there and ours.
    fn read_index(&self) -> Option<Vec<Summary>> {
        let v = read_json(&self.index_file()).ok()?;
        if v.get("format").and_then(Value::as_str) != Some(INDEX_FORMAT) {
            return None;
        }
        let maps = v.get("maps")?.as_array()?;
        Some(
            maps.iter()
                .filter_map(|m| {
                    let id = m.get("id")?.as_str()?;
                    valid_id(id).then(|| summarize(id, m))
                })
                .collect(),
        )
    }

    /// The library: the index's summaries for the maps that are there, a
    /// summary read from the file for any the index is missing. Each with
    /// its size, autosave and backups.
    pub fn library(&self) -> Vec<Summary> {
        let ids = Self::ids_in(&self.maps());
        let index = self.read_index().unwrap_or_default();
        ids.iter()
            .filter_map(|id| {
                let mut s = match index.iter().find(|s| &s.id == id) {
                    Some(s) => s.clone(),
                    None => summarize(id, &read_json(&self.map_file(id)).ok()?),
                };
                self.decorate(&mut s);
                Some(s)
            })
            .collect()
    }

    fn decorate(&self, s: &mut Summary) {
        s.size = fs::metadata(self.map_file(&s.id)).map_or(0, |m| m.len());
        s.autosave = self.autosave_file(&s.id).is_file();
        s.backups = Self::ids_in(&self.backup_dir(&s.id)).len();
    }

    /// Writes `index.json` from the files in `maps/`.
    pub fn rebuild_index(&self) -> Result<Vec<Summary>, String> {
        let list: Vec<Summary> = Self::ids_in(&self.maps())
            .iter()
            .filter_map(|id| Some(summarize(id, &read_json(&self.map_file(id)).ok()?)))
            .collect();
        let v = json!({
            "format": INDEX_FORMAT, "version": 1,
            "maps": list.iter().map(summary_json).collect::<Vec<_>>(),
        });
        write_json(&self.index_file(), &v)?;
        Ok(list)
    }

    pub fn load(&self, id: &str) -> Result<Value, String> {
        if !valid_id(id) {
            return Err(format!("Not a map id: {id:?}"));
        }
        read_json(&self.map_file(id))
    }

    /// Keeps the saved version of `id` in `backups/<id>/<now>.json`.
    fn back_up(&self, id: &str) -> Result<(), String> {
        let from = self.map_file(id);
        if !from.is_file() {
            return Ok(());
        }
        let bytes = crate::read(&from, FILE_LIMIT).map_err(|e| e.to_string())?;
        let dir = self.backup_dir(id);
        fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let mut ms = now_ms();
        while dir.join(format!("{ms}.json")).exists() {
            ms += 1;
        }
        crate::atomic(&dir.join(format!("{ms}.json")), &bytes).map_err(|e| e.to_string())
    }

    /// A new, empty map called `name`.
    pub fn create(&self, name: &str) -> Result<String, String> {
        let names: Vec<String> = self.library().into_iter().map(|s| s.name).collect();
        let name = check_name(name, names.iter().map(String::as_str))?;
        let now = now_ms();
        let id = self.unused_id(now);
        let map = json!({
            "format": MAP_FORMAT, "version": 1,
            "id": id, "name": name, "description": "", "tags": [],
            "author": "", "created": now, "updated": now, "revision": 0,
            "camera": { "x": 0, "y": 0, "z": 0, "heading": 0 },
            "objects": [], "markers": [], "next_id": 1,
        });
        write_json(&self.map_file(&id), &map)?;
        self.rebuild_index()?;
        Ok(id)
    }

    fn unused_id(&self, now: u64) -> String {
        loop {
            let id = new_id(now);
            if !self.map_file(&id).exists() && !self.trash_file(&id).exists() {
                return id;
            }
        }
    }

    /// Renames `id`; the previous version is backed up first.
    pub fn rename(&self, id: &str, name: &str) -> Result<(), String> {
        let mut map = self.load(id)?;
        let names: Vec<String> = self.library().into_iter().filter(|s| s.id != id).map(|s| s.name).collect();
        let name = check_name(name, names.iter().map(String::as_str))?;
        self.back_up(id)?;
        map["name"] = Value::String(name);
        map["updated"] = json!(now_ms());
        write_json(&self.map_file(id), &map)?;
        self.rebuild_index()?;
        Ok(())
    }

    /// A copy of `id` called `name`, with an id of its own. Every field is
    /// kept, known or not.
    pub fn duplicate(&self, id: &str, name: &str) -> Result<String, String> {
        let mut map = self.load(id)?;
        let names: Vec<String> = self.library().into_iter().map(|s| s.name).collect();
        let name = check_name(name, names.iter().map(String::as_str))?;
        let now = now_ms();
        let new = self.unused_id(now);
        map["id"] = Value::String(new.clone());
        map["name"] = Value::String(name);
        map["created"] = json!(now);
        map["updated"] = json!(now);
        map["revision"] = json!(0);
        write_json(&self.map_file(&new), &map)?;
        self.rebuild_index()?;
        Ok(new)
    }

    /// Moves `id` to `trash/`. Its backups and autosave stay, for a restore.
    pub fn delete(&self, id: &str) -> Result<(), String> {
        if !valid_id(id) {
            return Err(format!("Not a map id: {id:?}"));
        }
        let from = self.map_file(id);
        let to = self.trash_file(id);
        fs::create_dir_all(to.parent().unwrap()).map_err(|e| e.to_string())?;
        move_file(&from, &to).map_err(|e| format!("Could not move the map to the trash: {e}"))?;
        self.rebuild_index()?;
        Ok(())
    }

    /// The maps in the trash, most recently deleted first (`updated` is
    /// when it was deleted).
    pub fn trash(&self) -> Vec<Summary> {
        let dir = self.data.join("trash");
        let mut list: Vec<Summary> = Self::ids_in(&dir)
            .iter()
            .filter_map(|id| {
                let file = self.trash_file(id);
                let mut s = summarize(id, &read_json(&file).ok()?);
                s.size = fs::metadata(&file).map_or(0, |m| m.len());
                s.updated = modified_ms(&file).unwrap_or(s.updated);
                s.backups = Self::ids_in(&self.backup_dir(id)).len();
                Some(s)
            })
            .collect();
        list.sort_by_key(|s| std::cmp::Reverse(s.updated));
        list
    }

    /// Puts `id` back from the trash.
    pub fn undelete(&self, id: &str) -> Result<(), String> {
        if !valid_id(id) {
            return Err(format!("Not a map id: {id:?}"));
        }
        let to = self.map_file(id);
        if to.exists() {
            return Err("A map with the same id is in the library already.".into());
        }
        fs::create_dir_all(self.maps()).map_err(|e| e.to_string())?;
        move_file(&self.trash_file(id), &to).map_err(|e| format!("Could not restore the map: {e}"))?;
        self.rebuild_index()?;
        Ok(())
    }

    /// Removes `id` from the trash for good, with its backups and autosave.
    pub fn purge(&self, id: &str) -> Result<(), String> {
        if !valid_id(id) {
            return Err(format!("Not a map id: {id:?}"));
        }
        fs::remove_file(self.trash_file(id)).map_err(|e| format!("Could not delete the map: {e}"))?;
        if !self.map_file(id).exists() {
            let _ = fs::remove_file(self.autosave_file(id));
            let _ = fs::remove_dir_all(self.backup_dir(id));
        }
        Ok(())
    }

    /// The backups of `id`, newest first.
    pub fn backups(&self, id: &str) -> Vec<Backup> {
        if !valid_id(id) {
            return Vec::new();
        }
        let dir = self.backup_dir(id);
        let mut list: Vec<Backup> = Self::ids_in(&dir)
            .iter()
            .filter_map(|stem| {
                let ms = stem.parse::<u64>().ok()?;
                let path = dir.join(format!("{stem}.json"));
                let v = read_json(&path).ok();
                Some(Backup {
                    ms,
                    objects: v.as_ref().map_or(0, |v| count(v, "objects")),
                    revision: v.as_ref().map_or(0, |v| num(v, "revision")),
                    path,
                })
            })
            .collect();
        list.sort_by_key(|b| std::cmp::Reverse(b.ms));
        list
    }

    /// Makes backup `ms` the saved version of `id`; the saved version is
    /// backed up first, so a restore can itself be undone.
    pub fn restore_backup(&self, id: &str, ms: u64) -> Result<(), String> {
        if !valid_id(id) {
            return Err(format!("Not a map id: {id:?}"));
        }
        let from = self.backup_dir(id).join(format!("{ms}.json"));
        let bytes = crate::read(&from, FILE_LIMIT).map_err(|e| format!("{}: {e}", from.display()))?;
        let (mut map, _) = validate_map(&bytes)?;
        self.back_up(id)?;
        // The file's id is the map's id.
        map["id"] = Value::String(id.to_owned());
        write_json(&self.map_file(id), &map)?;
        self.rebuild_index()?;
        Ok(())
    }

    /// Checks the map in `file` and puts it in `inbox/` for the resource to
    /// take in at its next start. Safe while the server runs. Returns the
    /// map's name.
    pub fn import(&self, file: &Path) -> Result<String, String> {
        let bytes = crate::read(file, FILE_LIMIT).map_err(|e| format!("{}: {e}", file.display()))?;
        let (_, name) = validate_map(&bytes)?;
        let stem = file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        self.to_inbox(&stem, &bytes)?;
        Ok(name)
    }

    /// Puts `map` (a published one, say) in `inbox/` as [`Store::import`]
    /// does a file. Its id is kept, so publishing it again updates the same
    /// pool entry (unless the library already has that id).
    pub fn import_map(&self, map: &Value) -> Result<String, String> {
        let bytes = serde_json::to_vec_pretty(map).map_err(|e| e.to_string())?;
        let (_, name) = validate_map(&bytes)?;
        self.to_inbox(&text(map, "id"), &bytes)?;
        Ok(name)
    }

    fn to_inbox(&self, stem: &str, bytes: &[u8]) -> Result<(), String> {
        let stem: String = stem.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).take(40).collect();
        let stem = if stem.is_empty() { "map".to_owned() } else { stem };
        let inbox = self.data.join("inbox");
        fs::create_dir_all(&inbox).map_err(|e| format!("{}: {e}", inbox.display()))?;
        let mut ms = now_ms();
        let mut dest = inbox.join(format!("{stem}-{ms}.json"));
        while dest.exists() {
            ms += 1;
            dest = inbox.join(format!("{stem}-{ms}.json"));
        }
        crate::atomic(&dest, bytes).map_err(|e| format!("{}: {e}", dest.display()))?;
        Ok(())
    }

    /// The maps waiting in `inbox/`.
    pub fn inbox_count(&self) -> usize {
        Self::ids_in(&self.data.join("inbox")).len()
    }

    /// A copy of map `id` at `dest`, anywhere.
    pub fn export(&self, id: &str, dest: &Path) -> Result<(), String> {
        if !valid_id(id) {
            return Err(format!("Not a map id: {id:?}"));
        }
        let bytes = crate::read(&self.map_file(id), FILE_LIMIT).map_err(|e| e.to_string())?;
        crate::atomic(dest, &bytes).map_err(|e| format!("{}: {e}", dest.display()))
    }

    /// `launch.json`: what the editor opens when the player arrives.
    /// Safe while the server runs.
    pub fn write_launch(&self, open: Option<&str>, new: Option<&str>) -> Result<(), String> {
        let v = json!({ "open": open, "new": new, "at": now_ms() });
        write_json(&self.data.join("launch.json"), &v)
    }
}

fn modified_ms(p: &Path) -> Option<u64> {
    let t = fs::metadata(p).ok()?.modified().ok()?;
    Some(t.duration_since(UNIX_EPOCH).ok()?.as_millis() as u64)
}

/// A rename, replacing `to`; across volumes, a copy then a removal.
fn move_file(from: &Path, to: &Path) -> io::Result<()> {
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(e),
        Err(_) => {
            let bytes = fs::read(from)?;
            crate::atomic(to, &bytes)?;
            fs::remove_file(from)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(id: &str, name: &str, objects: usize) -> Value {
        json!({
            "format": MAP_FORMAT, "version": 1, "id": id, "name": name,
            "created": 1, "updated": 2, "revision": 3, "author": "someone",
            "objects": (0..objects).map(|i| json!({"id": i})).collect::<Vec<_>>(),
            "markers": [{"id": 99, "type": "spawn"}], "next_id": 100,
            "extra": {"kept": true},
        })
    }

    fn store() -> (tempfile::TempDir, Store) {
        let t = tempfile::tempdir().unwrap();
        let s = Store::new(t.path().join("data"));
        (t, s)
    }

    fn put(s: &Store, id: &str, name: &str, objects: usize) {
        write_json(&s.map_file(id), &map(id, name, objects)).unwrap();
    }

    #[test]
    fn library_falls_back_to_the_files_and_rebuilds_the_index() {
        let (_t, s) = store();
        assert!(s.library().is_empty());
        put(&s, "m-a", "Alpha", 2);
        put(&s, "m-b", "Bravo", 5);
        // A broken index: the files are read instead.
        fs::write(s.data.join("index.json"), "{ not json").unwrap();
        let lib = s.library();
        assert_eq!(lib.len(), 2);
        assert_eq!(lib[1].name, "Bravo");
        assert_eq!(lib[1].objects, 5);
        assert_eq!(lib[1].markers, 1);
        assert!(lib[1].size > 0);
        let rebuilt = s.rebuild_index().unwrap();
        assert_eq!(rebuilt.len(), 2);
        let index = read_json(&s.data.join("index.json")).unwrap();
        assert_eq!(index["format"], INDEX_FORMAT);
        assert_eq!(index["maps"][0]["id"], "m-a");
        assert_eq!(index["maps"][0]["revision"], 3);
        // The index is believed for what it lists; maps missing from it are read.
        put(&s, "m-c", "Charlie", 0);
        fs::create_dir_all(s.data.join("autosave")).unwrap();
        fs::write(s.data.join("autosave/m-c.json"), "{}").unwrap();
        let lib = s.library();
        assert_eq!(lib.len(), 3);
        assert!(lib[2].autosave && !lib[0].autosave);
        // An index entry whose file is gone is not shown, nor a bad id.
        fs::remove_file(s.map_file("m-b")).unwrap();
        fs::write(s.data.join("maps/..json"), "{}").unwrap();
        assert_eq!(s.library().iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["m-a", "m-c"]);
    }

    #[test]
    fn rename_keeps_unknown_fields_and_makes_a_backup() {
        let (_t, s) = store();
        put(&s, "m-a", "Alpha", 1);
        put(&s, "m-b", "Bravo", 1);
        assert!(s.rename("m-a", "bravo").is_err(), "names are unique, any case");
        assert!(s.rename("m-a", "  ").is_err());
        assert!(s.rename("m-a", &"x".repeat(NAME_LIMIT + 1)).is_err());
        s.rename("m-a", "  Arena  ").unwrap();
        let m = s.load("m-a").unwrap();
        assert_eq!(m["name"], "Arena");
        assert_eq!(m["extra"]["kept"], true);
        assert_eq!(s.backups("m-a").len(), 1);
        assert_eq!(s.library()[0].name, "Arena");
        // Renaming to its own name, another case, is fine.
        s.rename("m-a", "ARENA").unwrap();
    }

    #[test]
    fn duplicate_gets_its_own_id() {
        let (_t, s) = store();
        put(&s, "m-a", "Alpha", 4);
        let id = s.duplicate("m-a", "Alpha copy").unwrap();
        assert_ne!(id, "m-a");
        assert!(valid_id(&id) && id.starts_with("m-"));
        let m = s.load(&id).unwrap();
        assert_eq!((m["id"].as_str(), m["name"].as_str()), (Some(id.as_str()), Some("Alpha copy")));
        assert_eq!(m["objects"].as_array().unwrap().len(), 4);
        assert_eq!(m["revision"], 0);
        assert_eq!(s.library().len(), 2);
    }

    #[test]
    fn trash_and_restore() {
        let (_t, s) = store();
        put(&s, "m-a", "Alpha", 1);
        s.write_launch(Some("m-a"), None).unwrap();
        s.delete("m-a").unwrap();
        assert!(s.library().is_empty());
        let trash = s.trash();
        assert_eq!(trash.len(), 1);
        assert_eq!(trash[0].name, "Alpha");
        s.undelete("m-a").unwrap();
        assert_eq!(s.library().len(), 1);
        assert!(s.trash().is_empty());
        // Restoring over a map with the same id is refused.
        s.delete("m-a").unwrap();
        put(&s, "m-a", "Other", 0);
        assert!(s.undelete("m-a").is_err());
        fs::remove_file(s.map_file("m-a")).unwrap();
        // Permanently: with its backups.
        fs::create_dir_all(s.data.join("backups/m-a")).unwrap();
        fs::write(s.data.join("backups/m-a/5.json"), "{}").unwrap();
        s.purge("m-a").unwrap();
        assert!(s.trash().is_empty());
        assert!(!s.data.join("backups/m-a").exists());
        assert!(s.delete("../x").is_err());
    }

    #[test]
    fn backup_restore_backs_up_the_current_version() {
        let (_t, s) = store();
        put(&s, "m-a", "Alpha", 7);
        let dir = s.data.join("backups/m-a");
        fs::create_dir_all(&dir).unwrap();
        write_json(&dir.join("1000.json"), &map("m-a", "Alpha old", 2)).unwrap();
        write_json(&dir.join("2000.json"), &map("m-a", "Alpha older", 1)).unwrap();
        fs::write(dir.join("not-a-time.json"), "{}").unwrap();
        let list = s.backups("m-a");
        assert_eq!(list.iter().map(|b| b.ms).collect::<Vec<_>>(), [2000, 1000]);
        assert_eq!(list[1].objects, 2);
        s.restore_backup("m-a", 1000).unwrap();
        let m = s.load("m-a").unwrap();
        assert_eq!(m["name"], "Alpha old");
        assert_eq!(m["objects"].as_array().unwrap().len(), 2);
        // The version it replaced is a backup now.
        let list = s.backups("m-a");
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].objects, 7);
        assert_eq!(s.library()[0].objects, 2);
        assert!(s.restore_backup("m-a", 42).is_err());
    }

    #[test]
    fn import_checks_the_format_and_writes_to_the_inbox() {
        let (t, s) = store();
        let good = t.path().join("My Map!.json");
        fs::write(&good, serde_json::to_vec(&map("x", "Shared", 3)).unwrap()).unwrap();
        assert_eq!(s.import(&good).unwrap(), "Shared");
        assert_eq!(s.import(&good).unwrap(), "Shared");
        assert_eq!(s.inbox_count(), 2);
        let names: Vec<String> = fs::read_dir(s.data.join("inbox")).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        assert!(names.iter().all(|n| n.starts_with("My-Map--") && valid_id(n.strip_suffix(".json").unwrap())), "{names:?}");
        for (bad, why) in [
            (json!({"format": "other", "version": 1, "objects": []}), "Not a Forge map"),
            (json!({"format": MAP_FORMAT, "version": 2, "objects": []}), "version 2"),
            (json!({"format": MAP_FORMAT, "version": 1}), "no object list"),
            (json!({"format": MAP_FORMAT, "version": 1, "objects": [], "markers": 5}), "markers"),
        ] {
            let e = validate_map(&serde_json::to_vec(&bad).unwrap()).unwrap_err();
            assert!(e.contains(why), "{e}");
        }
        assert!(validate_map(b"nope").is_err());
        let bad = t.path().join("bad.json");
        fs::write(&bad, "[]").unwrap();
        assert!(s.import(&bad).is_err());
        assert_eq!(s.inbox_count(), 2);
    }

    #[test]
    fn a_published_map_is_copied_to_the_inbox_with_its_id() {
        let (_t, s) = store();
        let m = map("m-pub-0001", "Docks", 3);
        assert_eq!(s.import_map(&m).unwrap(), "Docks");
        let files: Vec<PathBuf> = fs::read_dir(s.data.join("inbox")).unwrap().map(|e| e.unwrap().path()).collect();
        assert_eq!(files.len(), 1);
        assert!(files[0].file_name().unwrap().to_string_lossy().starts_with("m-pub-0001-"));
        let back: Value = serde_json::from_slice(&fs::read(&files[0]).unwrap()).unwrap();
        assert_eq!(back["id"], "m-pub-0001", "the id is kept: publishing again updates the same entry");
        assert!(s.import_map(&json!({"format": "other"})).is_err());
    }

    #[test]
    fn create_launch_and_export() {
        let (t, s) = store();
        let id = s.create("First").unwrap();
        assert!(s.create("first").is_err());
        let m = s.load(&id).unwrap();
        assert!(validate_map(&serde_json::to_vec(&m).unwrap()).is_ok());
        s.write_launch(None, Some("New one")).unwrap();
        let l = read_json(&s.data.join("launch.json")).unwrap();
        assert_eq!((l["open"].clone(), l["new"].as_str()), (Value::Null, Some("New one")));
        assert!(l["at"].as_u64().unwrap() > 0);
        let out = t.path().join("out.json");
        s.export(&id, &out).unwrap();
        assert_eq!(fs::read(out).unwrap(), fs::read(s.map_file(&id)).unwrap());
    }

    #[test]
    fn times_read_as_people_say_them() {
        let h = 3_600_000;
        assert_eq!(ago(10 * h, 10 * h - 5_000), "just now");
        assert_eq!(ago(10 * h, 10 * h - 5 * 60_000), "5 min ago");
        assert_eq!(ago(10 * h, 8 * h), "2 h ago");
        assert_eq!(ago(100 * h, 70 * h), "yesterday");
        assert_eq!(ago(100 * h, 28 * h), "3 days ago");
        assert_eq!(ago(5, 0), "never");
    }
}
