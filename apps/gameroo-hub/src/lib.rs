//! The GameRoo hub (GAMEROO-HUB.md): the official server list, signed
//! channel manifests and the files they name. [`serve`] is the web service,
//! [`client`] the release PC's `publish` and `show`.

pub mod client;
pub mod config;
pub mod page;
pub mod serve;

pub use config::Config;
