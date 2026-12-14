//! Resource zips: a resource folder's contents, packed by `gameroo-hub
//! publish` and unpacked by the launcher. Both ends keep the same rules:
//!
//! - paths are relative, `/`-separated, and each part is `[A-Za-z0-9._-]+`,
//!   never `.` or `..` (nor a part Windows would read as something else: a
//!   trailing `.`, or a device name such as `con`);
//! - no symlinks, no top-level `data` (the player's maps, never shipped or
//!   overwritten), no two paths that are the same on Windows;
//! - at most [`MAX_ENTRIES`] entries, [`MAX_FILE`] a file, [`MAX_TOTAL`] in all.

use std::collections::BTreeSet;
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipArchive, ZipWriter};

use crate::Error;

pub const MAX_ENTRIES: usize = 4096;
pub const MAX_FILE: u64 = 16 << 20;
pub const MAX_TOTAL: u64 = 64 << 20;
/// The folder at the top that is never shipped.
pub const DATA: &str = "data";

fn zip_error(why: impl Into<String>) -> Error {
    Error::Zip(why.into())
}

/// Whether one part of a path is allowed.
fn is_part(s: &str) -> bool {
    if s.is_empty() || s == "." || s == ".." || s.ends_with('.') {
        return false;
    }
    if !s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) {
        return false;
    }
    let stem = s.split('.').next().unwrap_or("").to_ascii_lowercase();
    let device = matches!(stem.as_str(), "con" | "prn" | "aux" | "nul" | "conin$" | "conout$")
        || (stem.len() == 4 && (stem.starts_with("com") || stem.starts_with("lpt")) && stem.as_bytes()[3].is_ascii_digit());
    !device
}

/// The parts of `path` (`a/b/c`), if every one is allowed and the first is not `data`.
fn parts(path: &str) -> Result<Vec<&str>, Error> {
    let parts: Vec<&str> = path.split('/').collect();
    if path.len() > 1024 || !parts.iter().all(|p| is_part(p)) {
        return Err(zip_error(format!("`{}` is not an allowed path", path.escape_debug())));
    }
    if parts[0].eq_ignore_ascii_case(DATA) {
        return Err(zip_error("a top-level data/ is never shipped"));
    }
    Ok(parts)
}

/// Every path once, ignoring case, and no file where another path needs a folder.
fn check_unique(files: &[String], dirs: &[String]) -> Result<(), Error> {
    let mut seen = BTreeSet::new();
    for p in files.iter().chain(dirs) {
        if !seen.insert(p.to_ascii_lowercase()) && files.contains(p) {
            return Err(zip_error(format!("`{p}` is in the zip twice")));
        }
    }
    let files_lower: BTreeSet<String> = files.iter().map(|f| f.to_ascii_lowercase()).collect();
    for p in files.iter().chain(dirs) {
        let lower = p.to_ascii_lowercase();
        let mut at = 0;
        while let Some(i) = lower[at..].find('/') {
            at += i;
            if files_lower.contains(&lower[..at]) {
                return Err(zip_error(format!("`{}` is a file and a folder", &p[..at])));
            }
            at += 1;
        }
    }
    Ok(())
}

/// The folder `dir`'s contents as a zip, leaving out a top-level `data`.
/// The same folder always gives the same bytes: paths in order, no times.
pub fn pack(dir: &Path) -> Result<Vec<u8>, Error> {
    let io = |p: &Path, e: std::io::Error| Error::Io(format!("{}: {e}", p.display()));
    if !std::fs::metadata(dir).map_err(|e| io(dir, e))?.is_dir() {
        return Err(Error::Io(format!("{} is not a folder", dir.display())));
    }
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    let mut stack = vec![(String::new(), dir.to_path_buf())];
    while let Some((prefix, folder)) = stack.pop() {
        for entry in std::fs::read_dir(&folder).map_err(|e| io(&folder, e))? {
            let entry = entry.map_err(|e| io(&folder, e))?;
            let name = entry.file_name().into_string().map_err(|n| zip_error(format!("{n:?} is not an allowed name")))?;
            if prefix.is_empty() && name.eq_ignore_ascii_case(DATA) {
                continue;
            }
            let rel = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
            parts(&rel)?;
            let kind = std::fs::symlink_metadata(entry.path()).map_err(|e| io(&entry.path(), e))?.file_type();
            if kind.is_symlink() {
                return Err(zip_error(format!("`{rel}` is a link: links are not shipped")));
            } else if kind.is_dir() {
                stack.push((rel, entry.path()));
            } else if kind.is_file() {
                files.push((rel, entry.path()));
            } else {
                return Err(zip_error(format!("`{rel}` is not a file or a folder")));
            }
            if files.len() > MAX_ENTRIES {
                return Err(zip_error(format!("more than {MAX_ENTRIES} files")));
            }
        }
    }
    files.sort();
    let names: Vec<String> = files.iter().map(|(n, _)| n.clone()).collect();
    check_unique(&names, &[])?;
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .last_modified_time(DateTime::default())
        .unix_permissions(0o644);
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let mut total = 0u64;
    for (rel, path) in &files {
        let bytes = std::fs::read(path).map_err(|e| io(path, e))?;
        let size = bytes.len() as u64;
        if size > MAX_FILE {
            return Err(zip_error(format!("`{rel}` is bigger than {MAX_FILE} bytes")));
        }
        total += size;
        if total > MAX_TOTAL {
            return Err(zip_error(format!("more than {MAX_TOTAL} bytes in all")));
        }
        zip.start_file(rel.as_str(), options).map_err(|e| zip_error(e.to_string()))?;
        zip.write_all(&bytes).map_err(|e| zip_error(e.to_string()))?;
    }
    Ok(zip.finish().map_err(|e| zip_error(e.to_string()))?.into_inner())
}

/// One entry, checked before anything is written.
struct Entry {
    index: usize,
    path: String,
    dir: bool,
}

/// Checks every entry of `zip` and says what it holds.
fn entries(zip: &mut ZipArchive<Cursor<&[u8]>>) -> Result<Vec<Entry>, Error> {
    if zip.len() > MAX_ENTRIES {
        return Err(zip_error(format!("more than {MAX_ENTRIES} entries")));
    }
    let mut all = Vec::with_capacity(zip.len());
    let mut total = 0u64;
    for index in 0..zip.len() {
        let f = zip.by_index_raw(index).map_err(|e| zip_error(e.to_string()))?;
        let name = std::str::from_utf8(f.name_raw()).map_err(|_| zip_error("a name that is not plain text"))?.to_owned();
        if f.encrypted() {
            return Err(zip_error(format!("`{name}` is encrypted")));
        }
        if !matches!(f.compression(), CompressionMethod::Stored | CompressionMethod::Deflated) {
            return Err(zip_error(format!("`{name}` is compressed in a way not taken")));
        }
        // A Unix link is a file whose mode says so.
        if f.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
            return Err(zip_error(format!("`{name}` is a link")));
        }
        let (path, dir) = match name.strip_suffix('/') {
            Some(d) => (d.to_owned(), true),
            None => (name.clone(), false),
        };
        parts(&path)?;
        if dir && f.size() != 0 {
            return Err(zip_error(format!("folder `{path}` has contents")));
        }
        if f.size() > MAX_FILE {
            return Err(zip_error(format!("`{path}` is bigger than {MAX_FILE} bytes")));
        }
        total += f.size();
        if total > MAX_TOTAL {
            return Err(zip_error(format!("more than {MAX_TOTAL} bytes in all")));
        }
        all.push(Entry { index, path, dir });
    }
    let files: Vec<String> = all.iter().filter(|e| !e.dir).map(|e| e.path.clone()).collect();
    let dirs: Vec<String> = all.iter().filter(|e| e.dir).map(|e| e.path.clone()).collect();
    check_unique(&files, &dirs)?;
    Ok(all)
}

/// Whether `bytes` is a zip that [`unpack`] would take, without writing anything.
pub fn check(bytes: &[u8]) -> Result<(), Error> {
    let mut zip = ZipArchive::new(Cursor::new(bytes)).map_err(|e| zip_error(e.to_string()))?;
    entries(&mut zip).map(|_| ())
}

/// A name beside `dest` for the work in progress.
fn beside(dest: &Path, what: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
    let name = dest.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    dest.with_file_name(format!(".{name}.{what}-{}-{nanos}", std::process::id()))
}

/// Unpacks the zip `bytes` into the folder `dest`, which ends up holding just
/// its contents. Every entry is checked first; the files go into a folder
/// beside `dest`, which then takes its place, so `dest` is never half-written.
pub fn unpack(bytes: &[u8], dest: &Path) -> Result<(), Error> {
    let io = |p: &Path, e: std::io::Error| Error::Io(format!("{}: {e}", p.display()));
    let mut zip = ZipArchive::new(Cursor::new(bytes)).map_err(|e| zip_error(e.to_string()))?;
    let all = entries(&mut zip)?;
    if let Some(parent) = dest.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| io(parent, e))?;
    }
    let work = beside(dest, "unpack");
    let written = (|| -> Result<(), Error> {
        std::fs::create_dir(&work).map_err(|e| io(&work, e))?;
        let mut total = 0u64;
        for e in &all {
            let to = e.path.split('/').fold(work.clone(), |p, part| p.join(part));
            if e.dir {
                std::fs::create_dir_all(&to).map_err(|err| io(&to, err))?;
                continue;
            }
            if let Some(up) = to.parent() {
                std::fs::create_dir_all(up).map_err(|err| io(up, err))?;
            }
            let f = zip.by_index(e.index).map_err(|err| zip_error(err.to_string()))?;
            // The sizes in the zip may lie: what is read is counted too.
            let mut data = Vec::new();
            f.take(MAX_FILE + 1).read_to_end(&mut data).map_err(|err| zip_error(format!("`{}`: {err}", e.path)))?;
            total += data.len() as u64;
            if data.len() as u64 > MAX_FILE || total > MAX_TOTAL {
                return Err(zip_error(format!("`{}` unpacks bigger than it says", e.path)));
            }
            let mut out = std::fs::OpenOptions::new().write(true).create_new(true).open(&to).map_err(|err| io(&to, err))?;
            out.write_all(&data).map_err(|err| io(&to, err))?;
        }
        Ok(())
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_dir_all(&work);
        return Err(e);
    }
    // Swap the old folder out and the new one in.
    let old = beside(dest, "old");
    let had = dest.exists();
    if had && let Err(e) = std::fs::rename(dest, &old) {
        let _ = std::fs::remove_dir_all(&work);
        return Err(io(dest, e));
    }
    if let Err(e) = std::fs::rename(&work, dest) {
        if had {
            let _ = std::fs::rename(&old, dest);
        }
        let _ = std::fs::remove_dir_all(&work);
        return Err(io(dest, e));
    }
    if had {
        let _ = std::fs::remove_dir_all(&old);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gameroo-channel-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn put(dir: &Path, rel: &str, bytes: &[u8]) {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
    }

    /// A zip with exactly these entries, as an attacker would make it.
    fn raw_zip(entries: &[(&str, &[u8])], options: SimpleFileOptions) -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in entries {
            if let Some(d) = name.strip_suffix('/') {
                zip.add_directory(d, options).unwrap();
            } else {
                zip.start_file(*name, options).unwrap();
                zip.write_all(bytes).unwrap();
            }
        }
        zip.finish().unwrap().into_inner()
    }

    fn opts() -> SimpleFileOptions {
        SimpleFileOptions::default().compression_method(CompressionMethod::Stored)
    }

    #[test]
    fn packs_without_data_and_unpacks_the_same() {
        let src = folder("src");
        put(&src, "fxmanifest.lua", b"fx");
        put(&src, "client/main.lua", b"print(1)");
        put(&src, "html/ui.js", b"ui");
        put(&src, "data/maps/mine.json", b"player's");
        put(&src, "html/data/keep.txt", b"not top-level");
        let a = pack(&src).unwrap();
        assert_eq!(a, pack(&src).unwrap(), "the same bytes each time");
        check(&a).unwrap();
        let dest = folder("dest").join("forge");
        put(&dest, "stale.lua", b"old");
        unpack(&a, &dest).unwrap();
        assert_eq!(std::fs::read(dest.join("client/main.lua")).unwrap(), b"print(1)");
        assert_eq!(std::fs::read(dest.join("html/data/keep.txt")).unwrap(), b"not top-level");
        assert!(!dest.join("data").exists());
        assert!(!dest.join("stale.lua").exists(), "dest holds just the zip");
        let left: Vec<_> = std::fs::read_dir(dest.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left.len(), 1, "no work folders left: {left:?}");
    }

    #[test]
    fn pack_refuses_bad_names() {
        // (Device names and a trailing `.` can't be made on Windows: the unpack test has them.)
        for bad in ["a b.lua", "a~b", "x+y/z", "é.lua"] {
            let src = folder("bad-name");
            put(&src, bad, b"x");
            assert!(pack(&src).is_err(), "{bad}");
        }
    }

    #[test]
    fn pack_refuses_links() {
        let src = folder("link");
        put(&src, "a.lua", b"x");
        // Making a link may need rights this test doesn't have: then there is nothing to check.
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(src.join("a.lua"), src.join("b.lua")).is_ok();
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(src.join("a.lua"), src.join("b.lua")).is_ok();
        if made {
            assert!(pack(&src).is_err());
        }
    }

    #[test]
    fn adversarial_zips_are_refused_and_nothing_is_written() {
        let dest_root = folder("adversarial");
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("slip", raw_zip(&[("../evil.txt", b"x")], opts())),
            ("deep slip", raw_zip(&[("a/../../evil.txt", b"x")], opts())),
            ("absolute", raw_zip(&[("/etc/evil", b"x")], opts())),
            ("drive", raw_zip(&[("C:/evil", b"x")], opts())),
            ("backslash", raw_zip(&[("a\\..\\evil", b"x")], opts())),
            ("dot", raw_zip(&[("./a", b"x")], opts())),
            ("empty part", raw_zip(&[("a//b", b"x")], opts())),
            ("data", raw_zip(&[("data/maps.json", b"x")], opts())),
            ("Data", raw_zip(&[("Data/maps.json", b"x")], opts())),
            ("data dir", raw_zip(&[("DATA/", b"")], opts())),
            ("device", raw_zip(&[("nul", b"x")], opts())),
            ("trailing dot", raw_zip(&[("a.", b"x")], opts())),
            ("case twins", raw_zip(&[("A.lua", b"x"), ("a.lua", b"y")], opts())),
            ("file and folder", raw_zip(&[("a", b"x"), ("a/b", b"y")], opts())),
            ("too big", raw_zip(&[("big.bin", &vec![0u8; MAX_FILE as usize + 1])], SimpleFileOptions::default())),
            ("too big in all", raw_zip(&(0..5).map(|i| (["a", "b", "c", "d", "e"][i], &[0u8; 15 << 20][..])).collect::<Vec<_>>(), SimpleFileOptions::default())),
            ("link", {
                let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
                zip.add_symlink("link", "../../etc", opts()).unwrap();
                zip.finish().unwrap().into_inner()
            }),
            ("not a zip", b"PK\x03\x04 nope".to_vec()),
        ];
        for (what, bytes) in cases {
            let dest = dest_root.join("out");
            assert!(unpack(&bytes, &dest).is_err(), "{what} was taken");
            assert!(check(&bytes).is_err(), "{what} was checked fine");
            assert!(!dest.exists(), "{what} wrote something");
            assert!(!dest_root.parent().unwrap().join("evil.txt").exists());
        }
        let left = std::fs::read_dir(&dest_root).unwrap().count();
        assert_eq!(left, 0, "work folders left behind");
    }

    #[test]
    fn too_many_entries_are_refused() {
        let names: Vec<String> = (0..=MAX_ENTRIES).map(|i| format!("f{i}")).collect();
        let entries: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), &b""[..])).collect();
        assert!(check(&raw_zip(&entries, opts())).is_err());
        check(&raw_zip(&entries[..MAX_ENTRIES], opts())).unwrap();
    }

    #[test]
    fn a_zip_that_lies_about_its_size_is_refused() {
        // A stored entry whose declared size is small but whose data is the
        // real thing: the reader stops at the declared size, and the CRC
        // check fails, so nothing is written.
        let good = raw_zip(&[("a.txt", b"hello world")], opts());
        let mut bad = good.clone();
        // Change the central directory's sizes (both compressed and not) to 5.
        let cd = bad.windows(4).rposition(|w| w == b"PK\x01\x02").unwrap();
        bad[cd + 20..cd + 24].copy_from_slice(&5u32.to_le_bytes());
        bad[cd + 24..cd + 28].copy_from_slice(&5u32.to_le_bytes());
        let dest = folder("liar").join("out");
        assert!(unpack(&bad, &dest).is_err());
        assert!(!dest.exists());
    }
}
