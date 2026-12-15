# GameRoo fork of SixM

This fork adds script functions for the GameRoo gamemodes, and ships its own
launcher and update channel. It installs **beside** other SixM installs and
never replaces them.

## How it stays apart from another SixM

| | Upstream SixM | This fork |
|---|---|---|
| Mod file | `%LOCALAPPDATA%\larp\mods\sixm.dll` | `%LOCALAPPDATA%\larp\mods-gameroo\sixm.dll` |
| Launcher settings | `%LOCALAPPDATA%\SixMLauncher` | `%LOCALAPPDATA%\GameRooLauncher` |
| Updates from | traidy2222/sixm releases, upstream key | Salty-Pigeon/sixm releases, our key |

The file keeps the name `sixm.dll`: the bundled host (`sixm_host.dll`, pinned
upstream) loads a client of that name only. The launcher passes our folder to
the game for each launch, so starting the game any other way runs the other
install as before. The mod's own data (`mods-data\sixm`: identity, key
bindings, last server) is shared between the two.

## What it adds for scripts

Client scripts: `ped.health()`, `ped.max_health()`, `ped.set_health(n)`,
`ped.kill()`, `ped.freeze(on)`, `ped.invincible(on)`, `ped.vehicle()`,
`ped.leave_vehicle()`, and the globals `FORK` (`"gameroo"`) and `FORK_BUILD`.
They act on the local player only; see `mods/sixm/src/gamemode.rs`. Freezing
and invincibility are held per resource and end when it stops.

`ped.visible(on)` and `ped.player_visible(id, on)` hide a ped in this game
only: the local player's, or this game's copy of another player (who then has
no name over their head and no map marker here either). The ped keeps its
collision, so it is still hit. GameRoo's Prop Hunt hides the props' bodies
with it and draws an object (`props.create`) in their place. Not yet checked
in the game: see the mode's notes in `gta-gamemode-base`.

Not yet: seating a player in a vehicle (needs `ride.rs`'s seat protection),
removing weapons and ammunition, blips and markers, a server-side death event.

## Played only through the launcher

`mods/sixm/src/launcher_only.rs` (`LOCKED`) makes this build GameRoo's only:

- The launcher starts the game only to join a server. Each launch leaves
  `gameroo-launch.txt` (the time) in `mods-data\sixm`. A game the DLL finds
  without a fresh ticket (15 minutes) joins nothing. The player is told to
  use the launcher, and the game closes. A reload in a running game is let
  through.
- F8 opens SixM's settings (keys, voice, name). The server browser never shows.
  The F9 console can't `connect`, change the list `site`, open the `menu`, or
  `join` other than as the launcher does (address and fingerprint).
- A name is asked for before the first join, since there is no list to come
  back to.
- F3 is the server's `peds` resource. Its `menu` visibility row is set to
  `admin` by the gameroo resource (`server/shop.luau`), so only admins open it.

## Launcher

Double-clicked, `GameRoo Launcher.exe` opens a window (`apps/sixm-launcher/src/gui.rs`,
eframe): PLAY (the official servers, or a server box without a hub), FORGE
(the map library and the local Forge server), SETTINGS (the hub and updates,
runner, game, mods folder, Check setup, Developer), the account panel, and an
Activity log at the bottom. Enter does the current tab's main action (on PLAY:
the server played last); Ctrl+1/2/3 switch tabs. The window opens at
1180 x 760 (at least 960 x 640; a saved size smaller than that is ignored).

Cargo builds `sixm-launcher.exe`; players get it as `GameRoo Launcher.exe`:
the player ZIP (`apps/sixm-launcher/package.ps1`) holds it under that name,
with a short `README.txt`, `LICENSE` and the `content\` seed, and the hub
lists it as `GameRoo-Launcher.exe` (hub file names have no spaces). A
launcher updates itself in place under whatever name it has.

### Command line

With options the exe is the command-line launcher and writes to the console it
was started from: `& '.\GameRoo Launcher.exe' --help`. Being a window program,
PowerShell doesn't wait for it, so scripts use `Start-Process -Wait`.

- `--check`: print the runner, game, mods, save data and shader cache paths;
  change nothing.
- `--install-only`, `--setup` (paste the runner and game paths),
  `--open-mods`, `--profile FILE`, `--mods-dir FOLDER` (this launch's mods
  folder; pass the same to `--open-mods`), `--set-vodka-mods`.
- `--join SERVER`: join once the game is up, through the mod's "join the last
  server at start" (turned off by `no-autojoin.txt`).
- `--verify-host-package`, `--has-hub`: for packaging.

### Play while the game is running

Nothing is installed while the game runs (it holds the files). Play on a
server card then asks the running game to join it: a line
`<id> mod sixm join <host:port> <fingerprint>` is appended to the game's
control file (`LARP_CONTROL`, else `larp\control.txt` in the game's local
folder: the profile's `local_app_data`, Neo's own `Local`, or `LOCALAPPDATA`;
for VODKA always `LOCALAPPDATA`), as `sixm-server`'s `sixm://` links do. The
address and fingerprint are checked strictly first. If SixM isn't installed,
or isn't the build the hub offers, the launcher says to close the game to
update instead. Start without joining just says the game is already running.

### Runners, Neo and extra mods

The host bridge (`sixm_host.dll`) is embedded in the exe, verified, and
installed where the runner's native DLL loader scans (an earlier duplicate
that would hide it is repaired; changed files are backed up). No runner
executable is patched; runners that already supply SixM's complete API
initialise the client themselves. The host's startup log is
`larp\logs\sixm-host.log` in the game's local folder.

Neo defaults to its own installation's data and cache and an isolated SixM
profile; new Neo profiles open SixM with Home (Neo uses F7 for its camera),
and existing bindings are kept. Explicit profile paths still apply. Don't
point Neo at the regular LARP shader cache: the formats differ.

Extra LARP mods (trusted, compatible DLLs, not ZIPs or nested folders) go
beside `sixm.dll` in `%LOCALAPPDATA%\larp\mods-gameroo` (SETTINGS → Open mods
folder, or `--open-mods`).

A manual install (no launcher) copies both `sixm_host.dll` and `sixm.dll`
into the runner's scanned mods folder, usually the `mods` folder beside
`larp.exe`, with the game closed; keep one host copy, and API-enabled runners
must use that folder as `LARP_MODS`.

### Building the launcher

`tools/build_launcher.ps1` (in an MSVC developer shell) fetches and hash-checks
the pinned host, or takes `-HostDll` for an existing verified build
(`-Offline` avoids downloads). Release builds need the embedded host, and
`package.ps1` verifies it. `apps/sixm-launcher/host-source.json` links the
exact host source commit; no host binaries are stored in Git.

The icon is `apps/sixm-launcher/assets/gameroo.ico` (made by
`assets/make_icon.ps1`, which also writes 256 px and 32 px PNGs). `build.rs`
links it into the exe with its version info (GameRoo Launcher, version
`LAUNCHER_RELEASE`.0.0.0) as a `.res` for the MSVC linker, without a resource
compiler; the window takes its 64 px image at run time.

### The GameRoo hub: server list and updates

The launcher's side of [GAMEROO-HUB.md](GAMEROO-HUB.md) is `src/hub/`; the
manifest, its checks, live listings and resource zips are the shared
`crates/gameroo-channel`.

- **The hub's address** is built in from `GAMEROO_HUB` (`option_env!`;
  `tools/build_launcher.ps1` reads `%USERPROFILE%\.gameroo-release\hub.txt`
  when it is unset). It is never in the source. Without it, and without a
  Developer override, the launcher works as before: GitHub DLL updates and a
  server box. `sixm-launcher --has-hub` tells a script which it is;
  `package.ps1` refuses a launcher without one unless `-AllowNoHub`.
- **The channel** (`stable`, or another under SETTINGS → Developer): the
  manifest is checked against `RELEASE_KEY`, a lower `seq` than the highest
  taken is refused, and it is kept in
  `%LOCALAPPDATA%\GameRooLauncher\channel\<name>\` for when the hub can't be
  reached (shown with its age).
- **The server list** (PLAY): one card per server in the manifest, with
  `/v1/servers` asked every 20 s while PLAY shows. A live listing counts only
  if its key signed it and the manifest names the key. Play joins with the
  pin: `last-server.txt` gets `join fingerprint`.
- **Updates**: `sixm.dll` from the manifest's `client` (same
  `.sixm-launcher-state.json`, backup and checks as the GitHub path); the
  `forge` resource and `sixm-server.exe` into
  `%LOCALAPPDATA%\GameRooLauncher\content\<kind>\<sha256>\` with
  `current.json` (the version before is kept until a newer one is live), the
  ZIP's `content\` folder until then. Forge's workspace takes the new code and
  keeps `data/`. The launcher itself: `LAUNCHER_RELEASE` in `main.rs`; a
  higher `launcher.release` downloads `sixm-launcher.new.exe` beside it, and
  Restart swaps it in (the old one is `sixm-launcher.old.exe` until the next
  start).

**VODKA** (`src/vodka.rs`): VODKA's launcher passes the player's settings to
`vodka.exe` as environment variables, so we don't start `vodka.exe` ourselves.
Play installs the host and client into `mods-gameroo`, points VODKA's extra
mods folder (`paths.modsDir` in `%APPDATA%\app.skuza.vodka\launcher-config.json`,
searched before VODKA's `mods`) there, with the player's consent, changing
only that value and keeping the first file as `.before-gameroo.bak`, and opens
`vodka-launcher.exe`. SixM's data stays in `%LOCALAPPDATA%\larp\mods-data` as
with any runner.

## Version numbers

- `BUILD` (in `crates/larp-net/src/lib.rs` and `mods/sixm/src/update.rs`) is
  the **upstream** build we are based on. Clients send it when joining, and a
  server can refuse older ones, so never raise it past upstream's.
- `FORK_RELEASE` (in `mods/sixm/src/update.rs`) counts our releases on that
  base. Raise it for every release; set it back to 1 after merging a newer
  upstream (and raising `BUILD` to match).
- Self-updates compare `RELEASE = BUILD * 100 + FORK_RELEASE`, so build 188
  release 1 is `18801`. That number goes in `update.json`.

## Licence

GPL-3.0, as upstream: the source of every build you give to players must be
published, here.
