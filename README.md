# GameRoo

GameRoo is a set of round-based multiplayer gamemodes played on GameRoo's own servers: Team Deathmatch, Gun Game, Trucks vs Bikes, Hot Potato, Ice Cream Man, TTT, Battle Royale and Prop Hunt. You install one launcher, pick a server and play.

This repository holds everything the launcher installs on your PC, and the service behind it. GameRoo is a fork of [FasterMP](https://github.com/traidy2222/FasterMP) (formerly SixM), the multiplayer mod by traidy2222 and its contributors, and most of the code here is theirs. See [Built on FasterMP](#built-on-fastermp).

## Play

You need a Windows PC, the game, and a working Larp runner (Larp, Neo or VODKA). None of these is part of GameRoo or of this repository.

1. Download the launcher from **https://hub.gameroo.com.au** and run it. It installs itself (find it in the Start menu afterwards), installs the mod and keeps both up to date.
2. On the PLAY tab, press **Play** on a server. The launcher starts the game and joins.
3. If the server is full, Play reads **Join queue**. Wait in the launcher: it starts the game when your slot is held.

The launcher isn't signed by a Windows publisher yet, so Windows may say it doesn't know the app, and your browser may hold the download back. The download page shows the file's SHA-256. To check the file you got, run `Get-FileHash GameRoo-Launcher.exe` in PowerShell and compare.

GameRoo installs beside any other FasterMP install and never replaces it. To remove it, delete the `GameRooLauncher` folder in `%LOCALAPPDATA%` and the Start menu shortcut.

In the game: **T** opens chat, **F8** opens the settings (keys, voice, your name) and **F11** changes how far your voice carries. More in [playing](docs/players/playing.md), [commands](docs/players/commands.md), [troubleshooting](docs/players/troubleshooting.md) and [what is sent about you](docs/players/privacy.md). Those guides are FasterMP's, so where they describe installing by hand or a server browser, the launcher does that for you.

## What you get

- **A launcher that does the setup.** It finds your runner, installs and updates the mod, lists the official servers with their players and your ping, and joins the one you pick.
- **Queues.** A full server has a queue. You keep your place if the launcher restarts.
- **Accounts, if you want one.** An account gives you a display name on every server and keeps your level, credits and items on any PC. You can play without one as a guest.
- **Forge, a map editor.** Build a map in the launcher's FORGE tab, submit it for the community to try and vote on, and the good ones go into the gamemodes' map pools.
- **Voice.** Proximity voice with a range you choose, team voice in team modes, and a separate chat for eliminated players.
- **Signed updates.** The launcher accepts a release only if GameRoo's release key signed it, and never an older one than it has seen. A server is listed as live only if its own key signed the listing.

## What is in this repository

| Part | Where | What it is |
|---|---|---|
| Launcher | `apps/sixm-launcher` | The GameRoo window: servers, queue, account, Forge, settings and updates |
| Hub | `apps/gameroo-hub` | The web service the launcher talks to: server list, updates, accounts, queues and maps |
| Channel format | `crates/gameroo-channel` | The signed release manifest and the rules the launcher and hub share |
| Mod | `mods/sixm` | FasterMP's client mod, with GameRoo's additions for its gamemodes |
| Server | `apps/sixm-server` | FasterMP's game server, with accounts and queues from the hub |

- [GAMEROO.md](GAMEROO.md): how the fork differs from FasterMP, the launcher's command line, and version numbers.
- [GAMEROO-HUB.md](GAMEROO-HUB.md): the hub's API, the release manifest, accounts, queues and maps, and how to run a hub of your own.
- [Architecture](docs/dev/architecture.md), [building](docs/dev/building.md) and [code map](docs/dev/code-map.md): FasterMP's developer guides, which apply to the mod and the server here.
- [All guides on one page](docs/README.md).

The GameRoo build joins GameRoo's servers only. To host your own server, write your own gamemode or play elsewhere, use [FasterMP](https://github.com/traidy2222/FasterMP): its [hosting guide](apps/sixm-server/HOSTING.md) and [modding guide](docs/modding/README.md) are in this tree too.

## Built on FasterMP

FasterMP is the multiplayer mod that makes all of this possible: the netcode, the client mod, the server and its Luau scripting are the work of traidy2222 and the FasterMP contributors. GameRoo adds the launcher, the hub, and some script functions and voice features for its gamemodes, and merges FasterMP's new work in as it is released. If you want multiplayer on your own terms, go to [FasterMP](https://github.com/traidy2222/FasterMP).

## Licence

GameRoo is [GPL-3.0-or-later](LICENSE), as FasterMP is. The source of every build given to players is published here. Some of FasterMP is ported from [GotTwoApples](https://github.com/TideOPL/GotTwoApples) by TideOPL. Empty-world HUD layouts also draw on [KeepMyHUD](https://github.com/neocromicon/KeepMyHUD) by neocromicon (MIT). All [third-party notices](docs/dev/attribution.md) and [credits](docs/CREDITS.md).

GameRoo is independent and is not affiliated with Rockstar Games, Take-Two Interactive or FiveM.
