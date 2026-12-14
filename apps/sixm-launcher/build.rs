use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=SIXM_HOST_DLL");
    // The hub's address is built in (`option_env!`): a change rebuilds.
    println!("cargo:rerun-if-env-changed=GAMEROO_HUB");
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("sixm_host.dll");
    let bytes = if let Some(path) = env::var_os("SIXM_HOST_DLL") {
        let path = PathBuf::from(path);
        println!("cargo:rerun-if-changed={}", path.display());
        let bytes = fs::read(&path).expect("read SIXM_HOST_DLL");
        assert!(
            bytes.starts_with(b"MZ") && bytes.len() < 64 * 1024 * 1024,
            "SIXM_HOST_DLL must be a Windows DLL"
        );
        bytes
    } else {
        assert!(
            env::var("PROFILE").unwrap() != "release",
            "Release launchers must embed the host: run tools/build_launcher.ps1, or set SIXM_HOST_DLL to the pinned host DLL"
        );
        // Unit tests and development builds do not require a binary checkout.
        Vec::new()
    };
    fs::write(output, bytes).expect("stage embedded SixM host");
    windows_resources();
}

/// The icon and the version info Explorer shows, as a `.res` the MSVC linker
/// takes as it is: no resource compiler and no build dependency.
fn windows_resources() {
    println!("cargo:rerun-if-changed=assets/gameroo.ico");
    println!("cargo:rerun-if-changed=src/main.rs");
    let windows = env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    if !windows || env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    let dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let ico = fs::read(dir.join("assets/gameroo.ico")).expect("read assets/gameroo.ico");
    let main = fs::read_to_string(dir.join("src/main.rs")).expect("read src/main.rs");
    let release: u16 = main
        .lines()
        .find_map(|l| l.trim().strip_prefix("pub const LAUNCHER_RELEASE: u32 = "))
        .and_then(|v| v.trim_end_matches(';').trim().parse().ok())
        .expect("LAUNCHER_RELEASE in src/main.rs");
    let res = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("gameroo.res");
    fs::write(&res, resources(&ico, release)).expect("write gameroo.res");
    println!("cargo:rustc-link-arg-bins={}", res.display());
}

const LANG: u16 = 0x0409;

fn resources(ico: &[u8], release: u16) -> Vec<u8> {
    let u16_at = |i: usize| u16::from_le_bytes([ico[i], ico[i + 1]]);
    let u32_at = |i: usize| u32::from_le_bytes(ico[i..i + 4].try_into().unwrap());
    assert!(ico.len() > 6 && u16_at(0) == 0 && u16_at(2) == 1, "gameroo.ico is not an icon");
    let count = u16_at(4);
    let mut out = Vec::new();
    // A .res starts with an empty entry.
    entry(&mut out, 0, 0, 0, 0, &[]);
    let mut group = ico[..6].to_vec();
    for n in 0..count {
        let at = 6 + 16 * n as usize;
        let (size, offset) = (u32_at(at + 8) as usize, u32_at(at + 12) as usize);
        let image = ico.get(offset..offset + size).expect("gameroo.ico entry out of range");
        entry(&mut out, 3, n + 1, 0x1010, LANG, image);
        group.extend_from_slice(&ico[at..at + 12]);
        group.extend_from_slice(&(n + 1).to_le_bytes());
    }
    entry(&mut out, 14, 1, 0x1030, LANG, &group);
    entry(&mut out, 16, 1, 0x0030, LANG, &version_info(release));
    out
}

/// One resource: a header with numeric type and name, then the data,
/// each padded to four bytes.
fn entry(out: &mut Vec<u8>, kind: u16, name: u16, flags: u16, lang: u16, data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&32u32.to_le_bytes());
    for id in [kind, name] {
        out.extend_from_slice(&0xffffu16.to_le_bytes());
        out.extend_from_slice(&id.to_le_bytes());
    }
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&lang.to_le_bytes());
    out.extend_from_slice(&[0; 8]);
    out.extend_from_slice(data);
    pad(out);
}

fn pad(out: &mut Vec<u8>) {
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

fn wide(s: &str) -> Vec<u8> {
    s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

/// A version block: length, value length, type, key, value, children.
fn block(key: &str, value: &[u8], value_len: u16, text: bool, children: &[Vec<u8>]) -> Vec<u8> {
    let mut b = vec![0, 0];
    b.extend_from_slice(&value_len.to_le_bytes());
    b.extend_from_slice(&u16::from(text).to_le_bytes());
    b.extend_from_slice(&wide(key));
    pad(&mut b);
    b.extend_from_slice(value);
    for child in children {
        pad(&mut b);
        b.extend_from_slice(child);
    }
    let len = b.len() as u16;
    b[..2].copy_from_slice(&len.to_le_bytes());
    b
}

fn version_info(release: u16) -> Vec<u8> {
    let ms = u32::from(release) << 16;
    let mut fixed = Vec::new();
    for v in [0xfeef_04bd, 0x0001_0000, ms, 0, ms, 0, 0x3f, 0, 0x0004_0004, 1, 0, 0, 0u32] {
        fixed.extend_from_slice(&v.to_le_bytes());
    }
    let version = format!("{release}.0.0.0");
    let strings: Vec<Vec<u8>> = [
        ("CompanyName", "GameRoo"),
        ("FileDescription", "GameRoo Launcher"),
        ("FileVersion", version.as_str()),
        ("InternalName", "sixm-launcher"),
        ("LegalCopyright", "GPL-3.0-or-later"),
        ("OriginalFilename", "GameRoo Launcher.exe"),
        ("ProductName", "GameRoo Launcher"),
        ("ProductVersion", version.as_str()),
    ]
    .iter()
    .map(|(k, v)| block(k, &wide(v), v.encode_utf16().count() as u16 + 1, true, &[]))
    .collect();
    let table = block("040904B0", &[], 0, true, &strings);
    let string_info = block("StringFileInfo", &[], 0, true, &[table]);
    let translation = block("Translation", &0x04b0_0409u32.to_le_bytes(), 4, false, &[]);
    let var_info = block("VarFileInfo", &[], 0, true, &[translation]);
    block("VS_VERSION_INFO", &fixed, 52, false, &[string_info, var_info])
}