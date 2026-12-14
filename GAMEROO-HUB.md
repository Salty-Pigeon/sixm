# GameRoo hub

One small web service that the GameRoo launcher talks to. It does three things:

1. **Server list.** It shows only the official servers, with live status.
2. **Updates.** It delivers the launcher, `sixm.dll`, `sixm-server.exe`, and content such as the `forge` resource.
3. Later, it will host shared maps. That is the reason for a real service and not static files.

It lives in `apps/gameroo-hub`, a single binary. `crates/gameroo-channel` holds the format both sides share.

## Trust: the release key signs everything that matters

The hub is online, so it can be broken into. The release key is not: it is
`%USERPROFILE%\.gameroo-release\release.key`, the same key that signs `update.json` today.

Everything a launcher installs, and the list of official servers, is in one **channel manifest**
signed with that key. The launcher checks it against `RELEASE_KEY` and refuses anything else.

A hub that has been taken over can only:
- withhold updates;
- hold back the latest manifest, which shows as stale;
- hide a server.

It cannot:
- push code;
- add a server;
- send players to an impostor. The game checks the certificate fingerprint on connect, and the signed manifest supplies that fingerprint.

Rollback protection:
- Every manifest has a `seq`.
- The launcher remembers the highest one it has accepted and never takes a lower one.
- The hub does the same when a new manifest is published.

## Channel manifest: `gameroo-channel` v1

`manifest.json`, which is UTF-8 JSON and signed as exact bytes. `manifest.sig` holds the Ed25519 signature of those bytes, in hex, made with `larp_net::Identity`, exactly like `update.sig`.

```json
{
  "format": "gameroo-channel",
  "version": 1,
  "channel": "stable",
  "seq": 7,
  "published": 1765700000,
  "notes": "Forge: snapping fixes",
  "launcher": { "release": 3, "file": { "name": "sixm-launcher.exe", "sha256": "…", "size": 123 } },
  "package":  { "file": { "name": "GameRoo-Launcher.zip", "sha256": "…", "size": 123 } },
  "client":   { "release": 18801, "file": { "name": "sixm.dll", "sha256": "…", "size": 123 } },
  "server":   { "release": 18801, "file": { "name": "sixm-server.exe", "sha256": "…", "size": 123 } },
  "resources": {
    "forge": { "version": "2026.12.14-1", "file": { "name": "forge.zip", "sha256": "…", "size": 123 } }
  },
  "servers": [
    { "key": "<64 hex>", "name": "GameRoo EU", "region": "EU", "join": "play.example.net:30120",
      "fingerprint": "<64 hex>" }
  ]
}
```

### Fields

- Every part is optional, except `format`, `version`, `channel`, `seq` and `published`.
- Unknown fields are ignored, so v1 launchers keep working when fields are added.
- `channel`: `[a-z0-9-]{1,32}`. The launcher asks for `stable`. A tester can switch to another channel in the Developer settings.
- `launcher.release` is a plain counter, `LAUNCHER_RELEASE` in the launcher. The launcher replaces itself when the counter is higher.
- `client.release` is the existing `RELEASE` number (`BUILD * 100 + FORK_RELEASE`). It is written to the same `.sixm-launcher-state.json` the GitHub path writes.
- `package` is the zip a new player downloads from the hub's front page.
- `resources.<name>`:
  - `<name>` is `[a-z0-9_]{1,32}`;
  - the file is a zip of the resource folder's contents.
- `servers` is the official list:
  - `key` is the server's identity key, which is what signs its heartbeats;
  - `join` and `fingerprint` are the fallback address and certificate, used when there is no live heartbeat;
  - `region` is optional;
  - at most 64 servers.

### Limits

`gameroo-channel` refuses a manifest that breaks any of these:
- the manifest is at most 256 KiB;
- keys, hashes and fingerprints are 64 lower-case hex digits;
- `notes` is at most 2000 characters, with no control characters except new lines;
- a server's `name` is 1 to 48 characters and its `region` 1 to 32, both trimmed, with no control characters;
- `join` is `host:port` or `[v6]:port`, and the port is 1 to 65535;
- a server key appears only once;
- there are at most 64 resources, and a resource's `version` is `[A-Za-z0-9._+-]{1,64}`;
- a file's `size` is at most 1 GiB.

### Files

- A file is served at `GET /v1/files/<sha256>`, content-addressed and immutable.
- `name` is only for the download's filename and the launcher's log. Allowed characters are `[A-Za-z0-9._-]`, up to 64.

### Resource zips

- Paths are relative and use `/`.
- Each path segment matches `[A-Za-z0-9._-]+`, and no segment is `.` or `..`.
- No absolute paths or drive letters, and no symlinks.
- The zip never contains a top-level `data/`. That folder holds the player's maps and is never shipped or overwritten.
- Limits: at most 4096 entries, 64 MiB unpacked and 16 MiB per file.
- Both the packer and the unpacker enforce these rules.

Windows needs a few more rules, which both sides also enforce:
- No segment ends in `.`.
- No segment is a device name (`con`, `nul`, `com1` and so on).
- No two paths differ only in case.
- No path is both a file and a folder.

The unpacker also:
- takes only stored or deflated entries, and nothing encrypted;
- counts the bytes it really unpacks, not only the sizes the zip declares;
- unpacks into a folder beside the destination, then swaps that folder into place.

## Hub HTTP API

Public:

| | |
|---|---|
| `GET /` | Front page: name, download button (the `stable` package), server list |
| `GET /download` | The `stable` channel's `package` file, `Content-Disposition: attachment` |
| `GET /v1/health` | `{"ok":true}` |
| `GET /v1/channel/<name>/manifest.json` · `manifest.sig` | The live manifest; `ETag`, `Cache-Control: no-cache` |
| `GET /v1/files/<sha256>` | A file; `Cache-Control: public, max-age=31536000, immutable` |
| `GET /v1/servers` | Live listings of allowed servers, each with its signed `payload` and `sig` |
| `GET /api/servers` | The same list, upstream `sixm-list` shape (for `mod sixm site <hub>`) |
| `POST /api/heartbeat` | Upstream heartbeat protocol (`larp_net::list`), so `sixm-server --list <hub>` works unchanged |

Heartbeats follow the same rules as `apps/sixm-list`:
- signed by the key they name;
- clock within 300 s;
- an older heartbeat is refused (409), and at most one every 10 s per key (429);
- a server stays listed for 120 s after its last heartbeat;
- `gone` removes it at once. Its time is kept, so an older heartbeat can't be replayed to list the server again.

An entry in `/v1/servers` has:
- the cleaned listing fields (`name`, `description`, `tags`, `address`, `port`, `players`, `max_players`, `fingerprint`, `version`);
- `join`, `key` and `seen`;
- `payload` and `sig`, exactly as the server sent them.

`gameroo_channel::verify_live` reads the listing from the signed `payload`, not from the hub's copy. `join` is signed only when the server gave an `address`. Otherwise it is the address the hub saw, and the signed `fingerprint` still pins the server.

`/api/servers` is the same list without `payload` and `sig`.

Two differences from `sixm-list`:
- **Only allowed keys are listed.** Allowed keys are those in any live channel's `servers`, plus `extra_server_keys` in `hub.toml`. Any other key gets 403.
- **Listings are kept in memory.** They expire in 2 minutes anyway.

The address is the heartbeat's `address` if it has one. Otherwise it is the peer's address. `X-Forwarded-For` is read only from a `trusted_proxy`.

Admin requests need `Authorization: Bearer <token>`. The hub keeps only the token's SHA-256, in `hub.toml`.

| | |
|---|---|
| `PUT /v1/admin/files/<sha256>` | Upload a file. Refused if the body's hash differs. At most `max_file_mib` |
| `PUT /v1/admin/channel/<name>` | Body `{"manifest":"<exact json text>","sig":"<hex>"}` |

The hub checks a published manifest before it goes live:
- the signature, against `release_key` in `hub.toml`;
- that `format` and `version` are right and `channel` matches the URL;
- that `seq` is higher than the live one;
- that every file it names is already uploaded.

Then it swaps it in atomically and keeps the old one in `history/`.

Status codes for admin requests:

| | |
|---|---|
| 401 | No token, or the wrong one |
| 403 | The signature is wrong |
| 409 | `seq` is not higher than the live one, or a file isn't uploaded yet |
| 400 | Anything else is wrong, such as the channel not matching the URL |
| 413 | The body is too big |

A file upload answers `201` when the file is stored and `200` when the hub already has it.

Rate limits are per IP: separate token buckets for reads, heartbeats and admin requests. Request bodies are capped.

### Storage

Everything is kept under `data_dir`:
- `channels/<name>/manifest.json` and `manifest.sig`
- `channels/<name>/history/<seq>.json` and `<seq>.sig`
- `files/<sha256>`

Every published manifest, the live one included, is also written to `history/`, and history is written first. At start the hub loads the highest `seq` that verifies, from either the live files or `history/`. So a publish that is cut short between the two files is still picked up.

There is no database yet. When maps arrive, they will get SQLite under the same folder.

### Config: `hub.toml`

```toml
bind = "127.0.0.1:8080"          # behind a TLS reverse proxy (Caddy) in production
data_dir = "data"
name = "GameRoo"
release_key = "<public hex>"     # the same as RELEASE_KEY
admin_token_sha256 = "<hex>"     # `gameroo-hub token` prints a token and this
trusted_proxy = "127.0.0.1"      # whose X-Forwarded-For is believed; omit to believe none
extra_server_keys = []
max_file_mib = 128
```

## The `gameroo-hub` binary

- `gameroo-hub serve --config hub.toml`
- `gameroo-hub token` prints a new admin token and the hash to put in `hub.toml`.
- `gameroo-hub publish` runs on the release PC, where the key is. Options:
  - `--hub URL --token-file F --key F --channel stable`
  - `[--launcher EXE --launcher-release N] [--package ZIP]`
  - `[--client DLL --client-release N] [--server EXE --server-release N]`
  - `[--resource NAME=DIR --resource-version V]...`
  - `[--add-server key=…,name=…,join=…,fingerprint=…[,region=…]] [--remove-server KEY]`
  - `[--notes TEXT] [--dry-run] [--new]`
  - The `--resource-version`s go with the `--resource`s in order. A missing one is the first 12 hex digits of the zip's sha256.
  - `--add-server` adds the server, or replaces the one with the same key.
  - `--dry-run` uploads nothing and needs no `--token-file`.

  What it does:
  1. Fetches and verifies the live manifest. With `--new`, it starts from an empty one.
  2. Applies the changes and raises `seq`.
  3. Packs resource folders, leaving out `data/`.
  4. Uploads only the files the hub doesn't have.
  5. Signs the manifest locally and publishes it.

  The key never leaves the PC.
- `gameroo-hub show --hub URL [--channel stable] (--release-key HEX | --key F)` prints the live manifest after verifying it. It needs the release key's public half to verify with, because the hub's word for it would prove nothing.

`sixm-server` prints its key at start, on the line after the fingerprint: `server key <hex>`. That is the key `--add-server` needs. With `--list-story` it prints a second line, `server key (story mode) <hex>`.

## Launcher

The hub's address is fixed into the build:
- At build time it comes from the `GAMEROO_HUB` environment variable, which `tools/build_launcher.ps1` reads from `%USERPROFILE%\.gameroo-release\hub.txt`.
- It is never in the source. The source is public, and the hub's address is private.
- A build without it works as before: GitHub DLL updates and a server box where you type an address.

With a hub:

### Start

1. In the background, fetch and verify the manifest. Refuse a `seq` lower than the one remembered, and cache it under `%LOCALAPPDATA%\GameRooLauncher\channel\`.
2. If the hub can't be reached, use the cache and show its age.

### Play tab

- Lists the manifest's `servers`, merged with live listings.
- A live listing is used only if its `sig` verifies with its `key` and that key is in the manifest.
- Each card shows the name, region, description, tags, players out of the maximum, and the status: Online, Offline, or Unknown when the hub can't be reached.
- **Play** on a card installs or updates, then starts the game. It joins `join` with the pin `fingerprint`, which goes into `last-server.txt` as `addr fp`.
- There is no free-text server box. Direct connect is under Settings → Developer.

### Updates

`sixm.dll`:
- Comes from the manifest's `client` when there is one; otherwise from GitHub as before.
- Checked by size and sha256 against the signed manifest.

Launcher self-update:
1. Download the new launcher next to the exe as `sixm-launcher.new.exe` and verify it.
2. Show a banner: "Update ready · Restart".
3. On restart, rename the running exe to `.old`, move the new one into place, start it, and exit.
4. The next start deletes `.old`.

If the folder is read-only, the banner explains why instead of updating.

### Content

The `forge` resource and `sixm-server.exe` go into `%LOCALAPPDATA%\GameRooLauncher\content\`:
- Each version gets its own folder, `<kind>\<sha256>\`, and `current.json` points at the live one.
- When the hub can't be reached, a `content\` seed shipped beside the exe in the package is used.
- When the Forge workspace is prepared, the resource code is replaced but its `data/`, the player's maps, is kept.

### Settings

- Shows the hub status, the channel, installed versions, the manifest's age and notes, and **Check for updates**.
- Developer section, closed by default: a different hub, the channel, direct connect, and the `forge` resource and `sixm-server.exe` folders to use instead of the downloaded ones.

## Release flow

`tools/gameroo_publish.ps1` runs the whole release:
1. Builds the NUI, the mod, the server and the launcher (with `GAMEROO_HUB`).
2. Packages the zip.
3. Publishes with `gameroo-hub publish`, using the key, `hub.txt` and `hub-token.txt` from `%USERPROFILE%\.gameroo-release\`.
4. Takes the forge resource from `..\gta-gamemode-base\resources\forge`.

## Running the hub

Run it on any Linux or Windows box behind Caddy, which takes care of HTTPS. `apps/gameroo-hub/README.md` has:
- a systemd unit;
- a `Caddyfile`;
- the Windows service equivalent;
- the steps to point your game servers at it: `--list https://hub… --public host:port`.
