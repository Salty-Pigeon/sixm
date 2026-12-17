//! `gameroo-hub`: `serve` the hub, make an admin `token`, `publish` a
//! release from the release PC, `show` what is live, or look after player
//! accounts (`user`). See README.md.

use std::path::PathBuf;

use clap::{Parser, Subcommand};

use gameroo_hub::client::{Changes, Publish, load_key, new_token, parse_server, publish, pull_maps, show};
use gameroo_hub::{Config, accounts, serve};

#[derive(Parser)]
#[command(name = "gameroo-hub", about = "The GameRoo hub: server list, signed channel manifests and their files.")]
struct Args {
    #[command(subcommand)]
    command: Command,
}

// Made once, at start: its size doesn't matter.
#[allow(clippy::large_enum_variant)]
#[derive(Subcommand)]
enum Command {
    /// Run the hub.
    Serve {
        #[arg(long, default_value = "hub.toml")]
        config: PathBuf,
    },
    /// Print a new admin token, and the hash to put in hub.toml.
    Token,
    /// Change a channel's manifest, sign it here, and publish it.
    Publish {
        /// The hub's address, such as https://hub.example.com.
        #[arg(long)]
        hub: String,
        /// A file holding the admin token (not needed with --dry-run).
        #[arg(long)]
        token_file: Option<PathBuf>,
        /// The release key file.
        #[arg(long)]
        key: PathBuf,
        #[arg(long, default_value = gameroo_channel::STABLE)]
        channel: String,
        /// Start from an empty manifest, not the live one.
        #[arg(long)]
        new: bool,
        #[arg(long, requires = "launcher_release")]
        launcher: Option<PathBuf>,
        #[arg(long, requires = "launcher")]
        launcher_release: Option<u32>,
        /// The zip new players download from the front page.
        #[arg(long)]
        package: Option<PathBuf>,
        #[arg(long, requires = "client_release")]
        client: Option<PathBuf>,
        #[arg(long, requires = "client")]
        client_release: Option<u32>,
        #[arg(long, requires = "server_release")]
        server: Option<PathBuf>,
        #[arg(long, requires = "server")]
        server_release: Option<u32>,
        /// NAME=DIR: the folder's contents, packed (its top-level data/ is left out). Repeat for more.
        #[arg(long)]
        resource: Vec<String>,
        /// The version of each --resource, in the same order (by default from its hash).
        #[arg(long)]
        resource_version: Vec<String>,
        /// key=...,name=...,join=host:port,fingerprint=...[,region=...]: adds or replaces a server.
        #[arg(long)]
        add_server: Vec<String>,
        /// Removes the server with this key.
        #[arg(long)]
        remove_server: Vec<String>,
        #[arg(long)]
        notes: Option<String>,
        /// Print the manifest that would be published, and publish nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// Look after player accounts (works on data_dir/accounts.db directly).
    User {
        #[arg(long, default_value = "hub.toml")]
        config: PathBuf,
        #[command(subcommand)]
        action: UserAction,
    },
    /// Fetch the hub's published Forge maps into a folder (a game server's
    /// gameroo `data/published`), only what changed; unpublished ones go.
    MapsPull {
        #[arg(long)]
        hub: String,
        /// The folder to keep them in.
        #[arg(long)]
        to: PathBuf,
    },
    /// Run beside the game servers on their machine: start, stop and put
    /// the previous GameRoo gamemode back when the hub's admin page orders
    /// it (`keeper.rs`). Runs until stopped.
    Keeper {
        #[arg(long)]
        hub: String,
        /// A server to keep, as `name=folder`: the folder holds its
        /// `sixm-server.key` and `resources/gameroo`. Give it once for each.
        #[arg(long = "server")]
        servers: Vec<String>,
        /// The service of a server is this and its name, such as `sixm-au1`.
        #[arg(long, default_value = "sixm-")]
        unit_prefix: String,
        /// Where the kept GameRoo versions go.
        #[arg(long)]
        store: PathBuf,
    },
    /// Print the live manifest after verifying it.
    Show {
        #[arg(long)]
        hub: String,
        #[arg(long, default_value = gameroo_channel::STABLE)]
        channel: String,
        /// The release key's public half (hex), to verify with.
        #[arg(long, required_unless_present = "key")]
        release_key: Option<String>,
        /// Or the release key file, whose public half is used.
        #[arg(long)]
        key: Option<PathBuf>,
    },
}

/// `<who>` is an account's display name (any case) or its email.
#[derive(Subcommand)]
enum UserAction {
    /// Every account: id, name, email, whether disabled.
    List,
    /// One account, its sessions, its SixM keys and its game progress.
    Show { who: String },
    /// Empties its game progress (level, credits, items) on every server.
    ResetProfile { who: String },
    /// Sets a temporary password (printed once) and ends its sessions.
    ResetPassword { who: String },
    /// Stops it signing in and ends its sessions.
    Disable { who: String },
    Enable { who: String },
    /// Makes it a super admin: an admin on every official server, and of
    /// the hub's admin page (/admin).
    Promote { who: String },
    /// Takes super admin away.
    Demote { who: String },
    /// Gives it tiers on top of the ones its level earns (0 takes them back).
    TierBonus { who: String, bonus: u32 },
    /// Gives it another display name.
    Rename { who: String, new: String },
    /// Deletes it, its sessions and its SixM key links.
    Delete { who: String },
}

fn main() {
    let result = match Args::parse().command {
        Command::Serve { config } => serve_with(&config),
        Command::Token => new_token().map(|(token, hash)| {
            println!("token: {token}");
            println!("admin_token_sha256 = \"{hash}\"");
            println!("Keep the token in the release PC's token file; put the hash in hub.toml.");
        }),
        Command::Publish {
            hub, token_file, key, channel, new, launcher, launcher_release, package, client, client_release, server, server_release, resource, resource_version, add_server, remove_server, notes, dry_run,
        } => (|| {
            let token = match &token_file {
                Some(f) => Some(std::fs::read_to_string(f).map_err(|e| format!("--token-file {}: {e}", f.display()))?.trim().to_owned()),
                None if dry_run => None,
                None => return Err("--token-file is needed (or --dry-run)".to_owned()),
            };
            if resource_version.len() > resource.len() {
                return Err("more --resource-version than --resource".into());
            }
            let resources = resource
                .iter()
                .enumerate()
                .map(|(i, r)| {
                    let (name, dir) = r.split_once('=').ok_or_else(|| format!("--resource {r}: NAME=DIR"))?;
                    Ok((name.trim().to_owned(), PathBuf::from(dir), resource_version.get(i).cloned()))
                })
                .collect::<Result<Vec<_>, String>>()?;
            let changes = Changes {
                launcher: launcher.zip(launcher_release),
                package,
                client: client.zip(client_release),
                server: server.zip(server_release),
                resources,
                add_servers: add_server.iter().map(|s| parse_server(s)).collect::<Result<_, _>>()?,
                remove_servers: remove_server,
                notes,
            };
            let p = Publish { hub, token, key: load_key(&key)?, channel, new, dry_run, changes };
            publish(&p, &mut std::io::stdout()).map(|_| ())
        })(),
        Command::User { config, action } => user(&config, action),
        Command::Keeper { hub, servers, unit_prefix, store } => servers
            .iter()
            .map(|s| gameroo_hub::keeper::parse_kept(s, &unit_prefix))
            .collect::<Result<Vec<_>, _>>()
            .and_then(|kept| gameroo_hub::keeper::keep(&hub, kept, &store)),
        Command::MapsPull { hub, to } => pull_maps(&hub, &to).map(|said| println!("{said}")),
        Command::Show { hub, channel, release_key, key } => (|| {
            let release_key = match (release_key, key) {
                (Some(k), _) => k.trim().to_ascii_lowercase(),
                (None, Some(f)) => load_key(&f)?.public_hex(),
                (None, None) => return Err("--release-key or --key".to_owned()),
            };
            println!("{}", show(&hub, &channel, &release_key)?);
            Ok(())
        })(),
    };
    if let Err(e) = result {
        eprintln!("gameroo-hub: {e}");
        std::process::exit(1);
    }
}

/// `gameroo-hub user ...`: straight on the store, which the running hub
/// shares (SQLite takes turns).
fn user(config: &std::path::Path, action: UserAction) -> Result<(), String> {
    let config = Config::load(config)?;
    let db = accounts::Db::open(&accounts::db_path(&config.data_dir))?;
    let find = |who: &str| -> Result<accounts::User, String> {
        db.find(who).map_err(|e| e.to_string())?.map(|(u, _)| u).ok_or_else(|| format!("no account named or with the email `{who}`"))
    };
    let t = accounts::now();
    match action {
        UserAction::List => {
            let all = db.list().map_err(|e| e.to_string())?;
            for u in &all {
                println!(
                    "{:>6}  {:<20}  {}{}{}",
                    u.id,
                    u.display_name,
                    u.email,
                    if u.role == accounts::Role::Player { String::new() } else { format!("  ({})", u.role.name().replace('_', " ")) },
                    if u.disabled { "  (disabled)" } else { "" }
                );
            }
            println!("{} account(s)", all.len());
        }
        UserAction::Show { who } => {
            let u = find(&who)?;
            println!("id        {}", u.id);
            println!("name      {}", u.display_name);
            println!("email     {}", u.email);
            println!("created   {}", u.created);
            println!("updated   {}", u.updated);
            println!("disabled  {}", u.disabled);
            println!("role      {}", u.role.name());
            let level = db.level(u.id).map_err(|e| e.to_string())?;
            println!("tier      {} (level {level} earns {}, bonus {})", accounts::tier(level, u.extra_tiers()), accounts::level_tier(level), u.tier_bonus);
            if u.supporter_tiers > 0 {
                let paid = db.purchases(u.id).map_err(|e| e.to_string())?;
                let paid = paid.iter().map(|(currency, n, amount)| format!("{n} payments, {:.2} {}", *amount as f64 / 100.0, currency.to_uppercase())).collect::<Vec<_>>().join("; ");
                println!("supporter {} bought tiers ({paid})", u.supporter_tiers);
            }
            for s in db.sessions(u.id).map_err(|e| e.to_string())? {
                println!("session   made {}, last used {}, ends {}  {}", s.created, s.last_used, s.expires, s.label);
            }
            for k in db.keys(u.id).map_err(|e| e.to_string())? {
                println!("sixm key  {} (linked {})", k.key, k.linked);
            }
            match db.profile(u.id).map_err(|e| e.to_string())? {
                None => println!("profile   none yet"),
                Some(p) => {
                    let v: serde_json::Value = serde_json::from_str(&p.data).unwrap_or_default();
                    let field = |k: &str| v.get(k).map_or("-".to_owned(), |x| x.to_string());
                    let by = if p.updated_by.len() > 16 { format!("server {}…", &p.updated_by[..16]) } else { p.updated_by.clone() };
                    println!("profile   version {}, {} bytes, updated {} by {by}", p.version, p.data.len(), p.updated);
                    println!("progress  level {}, credits {}, games {}, wins {}", field("level"), field("credits"), field("games"), field("wins"));
                }
            }
        }
        UserAction::ResetProfile { who } => {
            let u = find(&who)?;
            if db.reset_profile(u.id, t).map_err(|e| e.to_string())? {
                println!("{}: game progress emptied. A server that has it loaded reloads it at its next save.", u.display_name);
            } else {
                println!("{}: there was no game progress to reset.", u.display_name);
            }
        }
        UserAction::ResetPassword { who } => {
            let u = find(&who)?;
            let temporary = accounts::temporary_password()?;
            db.set_password_hash(u.id, &accounts::hash_password(&temporary)?, t).map_err(|e| e.to_string())?;
            let ended = db.drop_sessions(u.id, None).map_err(|e| e.to_string())?;
            println!("{}: temporary password {temporary}", u.display_name);
            println!("{ended} session(s) ended. Give the player this password; they should change it after signing in.");
        }
        UserAction::Disable { who } => {
            let u = find(&who)?;
            db.set_disabled(u.id, true, t).map_err(|e| e.to_string())?;
            println!("{}: disabled; its sessions have ended.", u.display_name);
        }
        UserAction::Enable { who } => {
            let u = find(&who)?;
            db.set_disabled(u.id, false, t).map_err(|e| e.to_string())?;
            println!("{}: enabled.", u.display_name);
        }
        UserAction::Promote { who } => {
            let u = find(&who)?;
            db.set_super_admin(u.id, true, t).map_err(|e| e.to_string())?;
            println!("{}: super admin. Servers see it the next time the player joins.", u.display_name);
        }
        UserAction::Demote { who } => {
            let u = find(&who)?;
            db.set_super_admin(u.id, false, t).map_err(|e| e.to_string())?;
            println!("{}: no longer a super admin. Servers see it the next time the player joins.", u.display_name);
        }
        UserAction::TierBonus { who, bonus } => {
            let u = find(&who)?;
            db.set_tier_bonus(u.id, bonus, t).map_err(|e| e.to_string())?;
            let level = db.level(u.id).map_err(|e| e.to_string())?;
            println!("{}: tier bonus {bonus} (was {}); now tier {}.", u.display_name, u.tier_bonus, accounts::tier(level, bonus + u.supporter_tiers));
        }
        UserAction::Rename { who, new } => {
            let u = find(&who)?;
            let renamed = db.rename(u.id, &new, t).map_err(|e| e.to_string())?;
            println!("{} is now {}.", u.display_name, renamed.display_name);
        }
        UserAction::Delete { who } => {
            let u = find(&who)?;
            db.delete(u.id).map_err(|e| e.to_string())?;
            println!("{} ({}) deleted.", u.display_name, u.email);
        }
    }
    Ok(())
}

fn serve_with(path: &std::path::Path) -> Result<(), String> {
    let config = Config::load(path)?;
    let rt = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
    rt.block_on(async move {
        let listener = tokio::net::TcpListener::bind(&config.bind).await.map_err(|e| format!("bind {}: {e}", config.bind))?;
        let at = listener.local_addr().map_err(|e| e.to_string())?;
        println!("gameroo-hub on http://{at} (data in {})", config.data_dir.display());
        serve::run(config, listener, async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
    })
}
