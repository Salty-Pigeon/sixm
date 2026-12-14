# The GameRoo dev loop in one go: close what holds the old build, build and
# install it, copy the GameRoo resources, (re)start the local server, then
# start the game through the GameRoo launcher, joining that server.
# dev-gameroo.bat, beside this repo's README, runs it.
#
#   dev-gameroo                 everything (asks before closing the game)
#   dev-gameroo -Lua            only the resources changed: copy them, no
#                               build, the game and a running server stay up
#                               (then type `restart gameroo` in the server)
#   dev-gameroo -SkipBuild      no build: restart the server and the game
#   dev-gameroo -NoGame         build and restart the server only
#   dev-gameroo -NoServer       leave the server alone
#   dev-gameroo -Yes            close the game without asking
#
# It only closes the GameRoo launcher run from this repo, the sixm-server run
# from target\release, and (when you agree) the game.
[CmdletBinding()]
param(
    [switch]$Lua,
    [switch]$SkipBuild,
    [switch]$NoGame,
    [switch]$NoServer,
    [switch]$Yes,
    # The server to join; by default this machine, on server.toml's port.
    [string]$Join
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
$target = if ($env:CARGO_TARGET_DIR) { [IO.Path]::GetFullPath($env:CARGO_TARGET_DIR) } else { Join-Path $root 'target' }
$release = Join-Path $target 'release'
$dist = Join-Path $root 'dist\gameroo-test'
$started = Get-Date

function Write-Step([string]$text) { Write-Host "==> $text" -ForegroundColor Cyan }
function Stop-Dev([string]$text) {
    Write-Host ''
    Write-Host $text -ForegroundColor Red
    exit 1
}
function Get-From([string]$name, [string]$folder) {
    $folder = [IO.Path]::GetFullPath($folder).TrimEnd('\') + '\'
    @(Get-Process -Name $name -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -and $_.Path.StartsWith($folder, [StringComparison]::OrdinalIgnoreCase) })
}
function Close-All($procs, [string]$what) {
    if (!$procs.Count) { return }
    Write-Step "Closing $what"
    $procs | Stop-Process -Force
    $procs | ForEach-Object { try { $_.WaitForExit(10000) | Out-Null } catch {} }
}

$building = !$Lua -and !$SkipBuild
$gameToo = !$Lua -and !$NoGame

# 1. Close what would hold the old build.
Close-All (@(Get-From 'sixm-launcher' $root) + @(Get-From 'GameRoo Launcher' $root)) 'the GameRoo launcher'
if ($gameToo -or $building) {
    $game = @(Get-Process -Name 'game_scarlett_master' -ErrorAction SilentlyContinue)
    if ($game.Count) {
        $close = $Yes
        if (!$close) {
            $answer = Read-Host 'The game is running and holds sixm.dll. Close it? [Y/n]'
            $close = ($answer -eq '' -or $answer -match '^[yY]')
        }
        if (!$close) { Stop-Dev 'Left the game open. Close it, or run with -Lua to update only the resources.' }
        Close-All $game 'the game'
        Start-Sleep -Seconds 1
    }
}
# With -Lua a running server stays up: `restart gameroo` in it reloads the
# resources without dropping you from the game.
$serverUp = (Get-From 'sixm-server' $release).Count -gt 0
$keepServer = $NoServer -or ($Lua -and $serverUp)
if (!$keepServer) { Close-All (Get-From 'sixm-server' $release) 'the server' }

# 2. Build, install, copy the resources.
# (-Lua leaves out -Install: the running game keeps its DLL.)
$passed = @{ SkipBuild = [bool]($Lua -or $SkipBuild); Install = [bool](!$Lua) }
& (Join-Path $PSScriptRoot 'gameroo_test_release.ps1') @passed
if ($LASTEXITCODE) { exit $LASTEXITCODE }

# 3. The server, in a window of its own.
$port = 30120
$toml = Join-Path $release 'server.toml'
if (Test-Path -LiteralPath $toml) {
    $m = [regex]::Match((Get-Content -LiteralPath $toml -Raw), '(?m)^\s*bind\s*=\s*"[^"]*:(\d+)"')
    if ($m.Success) { $port = [int]$m.Groups[1].Value }
}
if (!$keepServer) {
    $exe = Join-Path $release 'sixm-server.exe'
    if (!(Test-Path -LiteralPath $exe)) { Stop-Dev "No server at $exe." }
    Write-Step 'Starting the server (its own window; type `restart gameroo` there to reload the resources)'
    Start-Process -FilePath $exe -WorkingDirectory $release | Out-Null
    Start-Sleep -Seconds 2
    if (!(Get-From 'sixm-server' $release).Count) { Stop-Dev 'The server closed at once: run target\release\sixm-server.exe by hand to see why.' }
}

# 4. The game, through the launcher, joining the server.
if ($gameToo) {
    if (!$Join) { $Join = "127.0.0.1:$port" }
    Write-Step "Starting the game, joining $Join (press Play in VODKA if it asks)"
    & (Join-Path $dist 'GameRoo Launcher.exe') --join $Join
    if ($LASTEXITCODE) { Stop-Dev "The launcher stopped (exit $LASTEXITCODE)." }
}

$took = [int]((Get-Date) - $started).TotalSeconds
Write-Host ''
if ($Lua -and $serverUp -and !$NoServer) {
    Write-Host "Done in $took s. Now type   restart gameroo   (and restart gameroo_life) in the server window." -ForegroundColor Green
} else {
    Write-Host "Done in $took s." -ForegroundColor Green
}
