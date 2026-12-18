# GameRoo: a fork of FasterMP

GameRoo is built on **[FasterMP](https://github.com/traidy2222/FasterMP)** (formerly SixM), the
multiplayer mod by traidy2222 and its contributors. Nearly everything here is
their work: the netcode, the client mod, the server and its scripting. This
fork adds a few script functions for GameRoo's gamemodes, a launcher, and a
hub that lists GameRoo's servers and delivers updates. It is a modified
version of SixM, under the same licence (GPL-3.0-or-later). SixM's own
credits and third-party notices are in the [README](README.md#licence) and
[docs/dev/attribution.md](docs/dev/attribution.md).

To play, see the top of the [README](README.md). It installs **beside** other
SixM installs and never replaces them.

## How it stays apart from another SixM

| | Upstream SixM | This fork |
|---|---|---|
| Mod file | `%LOCALAPPDATA%\larp\mods\sixm.dll` | `%LOCALAPPDATA%\larp\mods-gameroo\sixm.dll` |
| Launcher settings | `%LOCALAPPDATA%\SixMLauncher` | `%LOCALAPPDATA%\GameRooLauncher` |
| Updates from | traidy2222/FasterMP releases, upstream key | Salty-Pigeon/sixm releases, our key |

The file keeps the name `sixm.dll`: the bundled host (`sixm_host.dll`, pinned
upstream) loads a client of that name only. The launcher passes our folder to
the game for each launch, so starting the game any other way runs the other
install as before. The mod's own data (`mods-data\sixm`: identity, key
bindings, last server) is shared between the two.

## What it adds for scripts

Client scripts: `ped.health()`, `ped.max_health()`, `ped.set_health(n)`,
`ped.kill()`, `ped.freeze(on)`, `ped.vehicle()`,
`ped.leave_vehicle()`, and the globals `FORK` (`"gameroo"`) and `FORK_BUILD`.
They act on the local player only; see `mods/sixm/src/gamemode.rs`. Freezing is
held per resource and ends when it stops. (Being kept from harm is upstream's
`ped.set`, and the camera its `camera.get`.)

`ped.visible(on)` and `ped.player_visible(id, on)` hide a ped in this game
only: the local player's, or this game's copy of another player (who then has
no name over their head and no map marker here either). The ped keeps its
collision, so it is still hit. GameRoo's Prop Hunt hides the props' bodies
with it and draws an object (`props.create`) in their place.

`ped.player_nameplate(id, on)` hides only another player's name over their
head in this game; their ped and map marker stay. For a disguise: every
client's script calls it. Held per resource, like the others.

Not yet: seating a player in a vehicle (needs `ride.rs`'s seat protection),
removing weapons and ammunition, blips and markers, a server-side death event.

## Played through the launcher

This build joins GameRoo's servers only, and only when the GameRoo launcher
starts it:

- Started any other way, it joins nothing: it says to use the launcher and
  closes the game.
- F8 opens SixM's settings (keys, voice, name). There is no server browser,
  and the F9 console can't connect elsewhere.
- A name is asked for before the first join.

To play on other SixM servers, use upstream SixM: the two installs don't
touch each other.

## Launcher

`GameRoo Launcher.exe` opens on the last tab you used. Play lists official
servers, Forge manages maps, Addons browses the marketplace, and Settings
configures the game and updates. Supporter appears when available. Without
a hub, Addons and Supporter are hidden. Ctrl+1 through Ctrl+5 select visible
tabs in order. The Activity log runs along the bottom.

### Command line

With options the exe is a command-line launcher and writes to the console it
was started from: `& '.\GameRoo Launcher.exe' --help`. Being a window program,
PowerShell doesn't wait for it, so scripts use `Start-Process -Wait`.

- `--check`: print the runner, game, mods, save data and shader cache paths;
  change nothing.
- `--install-only`, `--setup` (paste the runner and game paths),
  `--open-mods`, `--profile FILE`, `--mods-dir FOLDER`, `--set-vodka-mods`.
- `--join SERVER`: join once the game is up.

### Play while the game is running

Nothing is installed while the game runs (it holds the files). Play on a
server card then asks the running game to join that server. If SixM isn't
installed, or isn't the build the hub offers, the launcher says to close the
game to update instead.

### Runners, Neo, VODKA and extra mods

- The host bridge (`sixm_host.dll`) is embedded in the exe, verified, and
  installed where the runner looks for mods. No runner executable is patched.
  Its startup log is `larp\logs\sixm-host.log` in the game's local folder.
- **Neo** uses its own data and cache and a separate SixM profile. New Neo
  profiles open SixM with Home (Neo uses F7 for its camera). Don't point Neo
  at the regular LARP shader cache: the formats differ.
- **VODKA** passes the player's settings to the game itself, so the launcher
  doesn't start the game directly. With your consent it points VODKA's extra
  mods folder at GameRoo's (keeping a backup of the setting) and opens
  VODKA's launcher: press Play there.
- **Extra LARP mods** (trusted, compatible DLLs) go beside `sixm.dll` in
  `%LOCALAPPDATA%\larp\mods-gameroo`: SETTINGS, Open mods folder.

### Updates and the server list

The launcher gets the server list and every update from the GameRoo hub. It
accepts a release only if it is signed with GameRoo's release key, whose
public half is built in, and never accepts an older release than one it has
seen. A server is listed as live only if its own key signed the listing. How
this works, for anyone running their own hub, is in
[GAMEROO-HUB.md](GAMEROO-HUB.md).

### Building it

`tools/build_launcher.ps1`, in an MSVC developer shell, fetches and
hash-checks the pinned host bridge and builds the launcher.
`apps/sixm-launcher/host-source.json` links the host's exact source commit;
no host binaries are stored in Git. Without a hub address (the `GAMEROO_HUB`
environment variable at build time) the launcher has a server box instead of
a list.

## Version numbers

- `BUILD` (in `crates/larp-net/src/lib.rs` and `mods/sixm/src/update.rs`) is
  the **upstream** build we are based on. Clients send it when joining, and a
  server can refuse older ones, so never raise it past upstream's.
- `FORK_RELEASE` (in `mods/sixm/src/update.rs`) counts our releases on that
  base. Raise it for every release; set it back to 1 after merging a newer
  upstream (and raising `BUILD` to match).
- Self-updates compare `RELEASE = BUILD * 100 + FORK_RELEASE`, so build 188
  release 1 is `18801`. That number goes in `update.json`.

## Licence and credit

GPL-3.0-or-later, as SixM. The source of every build given to players is
published here. SixM is by traidy2222 and its contributors
(https://github.com/traidy2222/FasterMP); GameRoo's changes are listed in this
file and in the git history. GameRoo is independent, and is not affiliated
with Rockstar Games, Take-Two Interactive or FiveM.
