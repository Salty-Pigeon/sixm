GAMEROO LAUNCHER (SIXM FORK) | FIRST-TIME INSTALL
=================================================

This is the GameRoo build of SixM: SixM with the extras the GameRoo game
modes need. It installs beside any other SixM you have and never replaces
it: its copy lives in %LOCALAPPDATA%\larp\mods-gameroo, and only games
started from this launcher use it. Your other SixM launcher keeps working.

Double-click sixm-launcher.exe to open the GameRoo window. PLAY: the
official GameRoo servers; press Play on one to install or update SixM,
start the game and join it. SETTINGS: the GameRoo hub and Check for
updates, your runner (VODKA is found by itself), the game, the mods
folder and Check setup. Enter does the current tab's main action (on
PLAY: the server you played last) and Ctrl+1/2/3 switch tabs. What the
launcher does is in the Activity drawer at the bottom. launcher.bat with
options is the command-line version (launcher.bat --help).

SERVERS AND UPDATES (THE GAMEROO HUB)
-------------------------------------
The launcher asks the GameRoo hub for the official server list and for
updates: the launcher itself, SixM (sixm.dll), the Forge server and the
forge resource. Everything it installs is signed with GameRoo's release
key and checked before use; a list or file that doesn't check out is
refused. Each server card shows Online, Offline, or Unknown when the hub
can't be reached; the game checks the server's certificate when it joins.
Without the hub the launcher uses what it saved last time (SETTINGS shows
how old), and the content\ folder from the ZIP. When a new launcher is
out it downloads beside sixm-launcher.exe and a banner says "Update ready
· Restart". If the folder can't be written to (Program Files, a read-only
share), get the new ZIP from the hub's download page instead. Downloads
are kept in %LOCALAPPDATA%\GameRooLauncher\content; the server list in
%LOCALAPPDATA%\GameRooLauncher\channel. A launcher built without a hub
updates SixM from GitHub releases and has a box to type a server.

FORGE (MAP EDITOR)
------------------
The FORGE tab is GameRoo's map library: New map, Open in Forge, Duplicate,
Rename, Delete (to the trash, with Undo), Backups and Import/Export of
.json maps. Open in Forge starts a small server on this PC only
(127.0.0.1, port 30125 or the next free one), then starts the game and
joins it; if the game is already running, press F8 in game and join the
address the launcher shows. Closing the launcher (or Stop) saves and
stops that server. Maps live in
%LOCALAPPDATA%\GameRooLauncher\forge\resources\forge\data; while the
server runs, the launcher leaves those files to it. Forge uses the
sixm-server.exe and forge resource downloaded from the hub, else the ones
in the ZIP's content folder; updates replace the resource's code and
never your maps. Testers can choose others under SETTINGS, Developer.
The server's log is %LOCALAPPDATA%\GameRooLauncher\forge\server.log.

VODKA: VODKA's own launcher keeps your graphics settings, saves and shader
cache, so GameRoo doesn't start the game itself. Play installs GameRoo's
SixM into its own folder, sets VODKA's "extra mods folder" to it (once,
when you tick the box; VODKA's settings are backed up beside them as
launcher-config.json.before-gameroo.bak), and opens VODKA's launcher:
press Play there. VODKA's own mods folder is left alone. To stop using
GameRoo in VODKA, clear the extra mods folder under Mods in VODKA.

SixM is a mod, not the game. Before you start, make sure your compatible
LARP runner can launch your own local game files. The SixM launcher includes
the host bridge, installs both required DLLs automatically, and does not
install LARP or download the game. No separate host download is needed.

1. Download GameRoo-Launcher.zip (the GameRoo hub's download button, or
   Assets on GitHub Releases). Do not download "Source code (zip)" or the
   server ZIP to play.
2. In Downloads, right-click the ZIP and choose Extract All. Open the
   extracted folder. Keep launcher.bat and sixm-launcher.exe together.
3. Close the game and LARP if either is open. Double-click launcher.bat
   from the extracted folder. Leave the command window open while it
   downloads, verifies and installs SixM.
4. If asked for the runner, paste the full path to larp.exe and press
   Enter. If asked for the game, paste the full path to
   game_scarlett_master.exe and press Enter. Pick the actual files, not
   folders or shortcuts. In File Explorer, right-click the file and
   select Copy as path if you're not sure what to paste.
5. Once in the game, press F8 to open the SixM server browser. Pick
   Free Roam or Story Mode and choose Join. If asked, enter a character
   name and follow the on-screen setup.
   On Neo, new profiles use Home because Neo already uses F7 for its camera.
   Existing custom bindings are preserved.

NEXT TIME
---------
Use the same launcher.bat to play. It checks for the latest signed SixM
build before starting. You don't need to download a new ZIP every time.
Your existing saves and shader cache are left alone.
Neo defaults to its own installation's data/cache and an isolated SixM
profile. Explicit custom profile paths remain in effect. Do not point Neo
at the regular Larp shader cache: their cache formats differ.

The host is embedded in sixm-launcher.exe and verified before installation.
The launcher installs it where the runner's native DLL loader scans, repairs
an earlier duplicate that would hide it, and backs up changed files. The
SixM client remains in the Mods folder printed by the launcher. No runner
executable is patched. Runners that already supply SixM's complete API can
initialize the client themselves.

ADDING EXTRA LARP MODS
---------------------
Double-click Open Mods Folder.bat (or run launcher.bat --open-mods).
Copy trusted, compatible LARP mod DLLs directly into the folder that opens,
next to sixm.dll. Don't put ZIPs or nested mod folders there. Then run
launcher.bat again with the game closed. It enables that folder for LARP.
If you use a custom profile, pass the same --profile to both commands.
To use your own folder for a launch, pass --mods-dir "C:\path\to\mods"
to both commands. This doesn't move your existing mods or change saves.

IF IT DOESN'T WORK
------------------
- "Extract the full ZIP": use Extract All first; don't run it from the ZIP.
- "Close LARP": close the game and runner before trying again.
- Wrong game or runner: open the extracted folder in File Explorer,
  type cmd in the address bar, press Enter, then run launcher.bat --setup.
- No F8 menu: confirm the game started from launcher.bat and check the
  command window for a path, download or installation error.
- The printed startup log (sixm-host.log) reports missing clients,
  unsupported title builds and initialization failures. A port must have
  native DLL loading or the complete SixM mod API. Ports with a different
  title-image/TLS loader require additional integration. Startup loading has
  been checked on stock Larp 1.3.0 and Neo Test 5; in-game menu behavior on
  these stock ports remains unverified. The original API-enabled SixM runner
  continues to use its existing client initialization path.
- To check the selected paths without installing or playing, run
  launcher.bat --check from that same command window.

MANUAL MOD ZIP (IF YOU ALREADY KNOW YOUR MODS FOLDER)
----------------------------------------------------
The current manual package contains BOTH sixm_host.dll and sixm.dll.
With the game closed, back up old copies and copy both DLLs directly into
the runner's scanned mods folder, typically the mods folder beside larp.exe.
Keep one active host copy; an older copy in an earlier scanned folder can
hide the new one. Restart with mods enabled. API-enabled custom runners
must use that same folder as LARP_MODS. If unsure, use the launcher above.

BUILDING THE LAUNCHER
---------------------
Run tools/build_launcher.ps1 in an MSVC developer shell. It fetches and
hash-checks the pinned host, or accepts -HostDll for an existing verified
build (-Offline avoids downloads). Release builds require an embedded host;
the packaging script verifies it. The hub's address is built in from the
GAMEROO_HUB environment variable (build_launcher.ps1 reads it from the
release PC's .gameroo-release\hub.txt); it is never in the source.
apps/sixm-launcher/package.ps1 makes GameRoo-Launcher.zip and refuses a
launcher without a hub unless given -AllowNoHub. apps/sixm-launcher/host-source.json links
the exact host source commit. No host binaries are stored in Git.

GameRoo releases: https://github.com/Salty-Pigeon/sixm/releases
Upstream SixM: https://github.com/traidy2222/sixm (GPL-3.0; this fork's
source is published at the GameRoo link above).
