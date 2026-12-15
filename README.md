# GameRoo (a SixM fork)

This repository is **GameRoo's fork of [SixM](https://github.com/traidy2222/sixm)**: SixM's multiplayer mod and server, plus the GameRoo launcher (`apps/sixm-launcher`) and hub (`apps/gameroo-hub`). GameRoo runs round-based gamemodes on its own servers: Team Deathmatch, Gun Game, Trucks vs Bikes, Hot Potato, Ice Cream Man, TTT, Battle Royale and Prop Hunt.

**Play GameRoo:**

1. Have Larp working first. GameRoo needs it, and it isn't part of this repository or the download.
2. Download the launcher from **https://hub.gameroo.com.au**, unzip it anywhere and run it. It installs the mod, keeps it up to date and lists the official servers.
3. The launcher isn't signed yet, so Windows may say it doesn't know the app: choose "More info", then "Run anyway". The download page shows the file's SHA-256, to check what you got: in PowerShell, `Get-FileHash GameRoo-Launcher.zip`.

Everything the launcher installs is built from this repository, under GPL-3.0-or-later (see [LICENSE](LICENSE)). How the fork differs from SixM is in [GAMEROO.md](GAMEROO.md); the hub and the release channel are in [GAMEROO-HUB.md](GAMEROO-HUB.md). The rest of this page is SixM's own README, which still applies to the mod and the server.

---

# SixM

Multiplayer for **Larp**, as a mod. Join a server, see each other, drive, fight and talk together. Each server's game is made of **resources**: Luau scripts the server sends its players. So anyone can host a server and make their own game mode.

**Community:** join us on Fluxer at **https://fluxer.gg/5G405E0X** for help, bug reports, servers to play on and news of new builds.

SixM needs Larp to run, and Larp isn't part of this repository. SixM is independent and not affiliated with Rockstar Games, Take-Two Interactive or FiveM.

## Download and play

**Players: download [sixm-mod-p11.zip](https://github.com/traidy2222/sixm/releases/latest/download/sixm-mod-p11.zip).** It holds both DLLs you need.

1. Close the game.
2. Copy **both** `sixm.dll` and `sixm_host.dll` from the ZIP straight into your Larp runner's mods folder (typically `bin/mods`). Keep only one copy of each.
3. Start Larp with mods enabled, press **F8** in the game and choose a server.

`p11` is the network protocol: a game and a server must have the same one. After that SixM updates itself. New here? Read [getting started](docs/players/getting-started.md). Something doesn't work? See [troubleshooting](docs/players/troubleshooting.md).

## What next?

| I want to | Start here |
|---|---|
| play | [Getting started](docs/players/getting-started.md), [playing together](docs/players/playing.md), [all commands](docs/players/commands.md), [what is sent about you](docs/players/privacy.md) |
| host a server | [Hosting guide](apps/sixm-server/HOSTING.md), with `sixm-server-p11.zip` from [Releases](https://github.com/traidy2222/sixm/releases/latest) |
| make mods | [Your first resource](docs/modding/README.md), [script reference](docs/modding/reference.md), [recipes](docs/modding/recipes.md), [porting a FiveM script](docs/modding/fivem.md) |
| work on SixM | [Contributing](CONTRIBUTING.md), [architecture](docs/dev/architecture.md), [building](docs/dev/building.md), [code map](docs/dev/code-map.md) |

**[All guides on one page](docs/README.md)**

## Licence

SixM is [GPL-3.0-or-later](LICENSE). Some of it is ported from [GotTwoApples](https://github.com/TideOPL/GotTwoApples) by TideOPL. All [third-party notices](docs/dev/attribution.md).
