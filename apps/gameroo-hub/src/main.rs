//! `gameroo-hub`: `serve` the hub, make an admin `token`, `publish` a
//! release from the release PC, or `show` what is live. See README.md.

use std::path::PathBuf;

use clap::{Parser, Subcommand};

use gameroo_hub::client::{Changes, Publish, load_key, new_token, parse_server, publish, show};
use gameroo_hub::{Config, serve};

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
