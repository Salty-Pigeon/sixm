//! The channel manifest, live listings and resource zips, as the shared
//! `gameroo-channel` crate reads them: one implementation for the hub and
//! the launcher. Here only the launcher's names for them.

use std::path::Path;

pub(crate) use gameroo_channel::live::LiveList;
pub(crate) use gameroo_channel::{
    Channel as Manifest, FileRef, LiveEntry, LiveServer, Release, is_channel_name as valid_channel,
    is_hex64 as valid_sha256,
};

/// The manifest in `bytes`, if the release key signed exactly those bytes,
/// it is a good v1 manifest for `channel`, and its seq is at least `min_seq`.
pub(crate) fn verify_manifest(bytes: &[u8], sig: &str, key: &str, channel: &str, min_seq: u64) -> Result<Manifest, String> {
    gameroo_channel::verify_channel(bytes, sig, key, channel, min_seq).map_err(|e| e.to_string())
}

/// The listings whose payload their key signed, and whose key the manifest lists.
#[cfg(test)]
pub(crate) fn verify_live(entries: &[LiveEntry], m: &Manifest) -> Vec<LiveServer> {
    entries.iter().filter_map(|e| gameroo_channel::verify_live(e, m).ok()).collect()
}

/// The listings whose payload their key signed, whoever's key that is: a
/// card is made only for a key the manifest lists, or one the hub named to
/// this signed-in admin (`live::cards`).
pub(crate) fn verify_signed(entries: &[LiveEntry]) -> Vec<LiveServer> {
    entries.iter().filter_map(|e| gameroo_channel::verify_signed(e).ok()).collect()
}

/// Whether `bytes` are `file`, as signed (size, then sha256).
pub(crate) fn check_file(file: &FileRef, bytes: &[u8]) -> Result<(), String> {
    file.check_bytes(bytes).map_err(|e| e.to_string())
}

/// Unpacks a resource zip into `dest` (never with a `data/`).
pub(crate) fn unpack_resource(bytes: &[u8], dest: &Path) -> Result<(), String> {
    gameroo_channel::resource::unpack(bytes, dest).map_err(|e| e.to_string())
}
