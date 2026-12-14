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

Not yet: seating a player in a vehicle (needs `ride.rs`'s seat protection),
removing weapons and ammunition, blips and markers, a server-side death event.

## Launcher

Double-clicked, `sixm-launcher.exe` opens a window (`apps/sixm-launcher/src/gui.rs`,
eframe): runner, game, server to join, Play, Check, Open mods folder, and a
log of what it did. With options it is the command-line launcher
(`launcher.bat --help`); being a window program, PowerShell doesn't wait for
it, so scripts use `Start-Process -Wait` or `launcher.bat`.

Joining: `--join SERVER`, or the window's server box, joins once the game is
up, through the mod's "join the last server at start" (turned off by
`no-autojoin.txt`).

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
