//! The GameRoo hub (GAMEROO-HUB.md): the official server list, signed
//! channel manifests and the files they name, and optional player accounts.
//! [`serve`] is the web service, [`client`] the release PC's `publish` and
//! `show`, [`accounts`] the account store (also for the admin's `user`
//! commands) and [`auth`] its routes.

pub mod accounts;
pub mod addons;
pub mod addons_page;
pub mod admin;
pub mod auth;
pub mod client;
pub mod community;
pub mod config;
pub mod crypto;
pub mod game;
pub mod maps;
pub mod market;
pub mod keeper;
pub mod mail;
pub mod orders;
pub mod page;
pub mod queue;
pub mod serve;
pub mod supporter;

pub use config::Config;
