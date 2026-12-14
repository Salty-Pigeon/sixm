# Builds a local GameRoo test release, publishing nothing: the mod (with its
# NUI host), the launcher, and a folder to run them from, dist/gameroo-test.
# build-gameroo.bat, beside this repo's README, runs it with -Install.
#
#   tools/gameroo_test_release.ps1             build and stage
#   tools/gameroo_test_release.ps1 -Install    also put sixm.dll where the
#                                              GameRoo launcher looks for it
#   ... -Server <folder>                       copy the GameRoo resources
#                                              (gameroo, gameroo_life) into
#                                              this server resources folder
#                                              instead (remembered after that);
#                                              by default they go to
#                                              target/release/resources
#   ... -SkipBuild                             stage what is built already
#   ... -NoServer                              skip the remembered server copy
#
# -Install is for testing before there is a signed GitHub release: it records
# the DLL as installed, so the launcher, finding no release to update from,
# keeps it ("Update unavailable ... keeping verified SixM build") and starts
# the game. It touches only %LOCALAPPDATA%\larp\mods-gameroo.
[CmdletBinding()]
param(
    [switch]$Install,
    [switch]$SkipBuild,
    [string]$Server,
    [switch]$NoServer,
    # Where the GameRoo resources come from: by default the gta-gamemode-base
    # checkout beside this one.
    [string]$Resources
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
$target = if ($env:CARGO_TARGET_DIR) { [IO.Path]::GetFullPath($env:CARGO_TARGET_DIR) } else { Join-Path $root 'target' }
$started = Get-Date

function Write-Step([string]$text) { Write-Host "==> $text" -ForegroundColor Cyan }
function Stop-Build([string]$text) {
    Write-Host ''
    Write-Host $text -ForegroundColor Red
    exit 1
}

# Tools a fresh shell may not have on PATH: cargo from rustup, and Python
# (build_nui.ps1 needs it) from the per-user installer.
function Add-ToolPath([string]$command, [string[]]$candidates) {
    if (Get-Command $command -ErrorAction SilentlyContinue) { return }
    foreach ($dir in $candidates) {
        if ($dir -and (Test-Path -LiteralPath (Join-Path $dir "$command.exe"))) {
            $env:PATH = "$dir;$env:PATH"
            return
        }
    }
}
Add-ToolPath 'cargo' @((Join-Path $env:USERPROFILE '.cargo\bin'))
$pythons = @(Get-ChildItem -Path (Join-Path $env:LOCALAPPDATA 'Programs\Python') -Directory -ErrorAction SilentlyContinue |
    Sort-Object Name -Descending | ForEach-Object { $_.FullName })
Add-ToolPath 'python' $pythons
if (!$SkipBuild) {
    if (!(Get-Command cargo -ErrorAction SilentlyContinue)) { Stop-Build 'cargo was not found: install Rust from https://rustup.rs and run this again.' }
    if (!(Get-Command python -ErrorAction SilentlyContinue)) { Stop-Build 'Python was not found: install Python 3 from https://www.python.org and run this again.' }
}

# A launcher can't be replaced while it is open.
function Assert-LauncherClosed([string]$folder) {
    $folder = [IO.Path]::GetFullPath($folder).TrimEnd('\') + '\'
    $open = Get-Process -Name 'sixm-launcher', 'GameRoo Launcher' -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -and $_.Path.StartsWith($folder, [StringComparison]::OrdinalIgnoreCase) }
    if ($open) { Stop-Build "The GameRoo Launcher is open from $folder - close it, then run this again (add -SkipBuild to skip rebuilding)." }
}
$out = [IO.Path]::GetFullPath((Join-Path $root 'dist/gameroo-test'))
if (!$SkipBuild) { Assert-LauncherClosed (Join-Path $target 'release') }

# The release number the DLL reports (mods/sixm/src/update.rs).
$update = Get-Content -LiteralPath (Join-Path $root 'mods/sixm/src/update.rs') -Raw
$build = [int]([regex]::Match($update, 'pub const BUILD: u32 = (\d+);').Groups[1].Value)
$fork = [int]([regex]::Match($update, 'pub const FORK_RELEASE: u32 = (\d+);').Groups[1].Value)
if (!$build -or !$fork) { throw 'Could not read BUILD and FORK_RELEASE from update.rs.' }
$release = $build * 100 + $fork

if (!$SkipBuild) {
    Write-Step 'Building the NUI host'
    & (Join-Path $PSScriptRoot 'build_nui.ps1')
    Write-Step 'Building the mod and the launcher'
    & (Join-Path $PSScriptRoot 'build_launcher.ps1')
}
$dll = Join-Path $target 'release/sixm.dll'
$exe = Join-Path $target 'release/sixm-launcher.exe'
foreach ($f in @($dll, $exe)) {
    if (!(Test-Path -LiteralPath $f -PathType Leaf)) { Stop-Build "Missing $f; build first (run without -SkipBuild)." }
}

Write-Step 'Staging dist/gameroo-test'
Assert-LauncherClosed $out
try {
    if (Test-Path -LiteralPath $out) { Remove-Item -LiteralPath $out -Recurse -Force }
} catch {
    Stop-Build "Could not clear $out ($($_.Exception.Message)). Close anything running from it and try again."
}
$null = New-Item -ItemType Directory -Path $out
$launcher = Join-Path $root 'apps/sixm-launcher'
Copy-Item -LiteralPath $exe -Destination (Join-Path $out 'GameRoo Launcher.exe')
Copy-Item -LiteralPath (Join-Path $launcher 'README.txt') -Destination $out
Copy-Item -LiteralPath (Join-Path $root 'LICENSE') -Destination (Join-Path $out 'LICENSE.txt')
Copy-Item -LiteralPath $dll -Destination $out
$sha = (Get-FileHash -LiteralPath $dll -Algorithm SHA256).Hash.ToLowerInvariant()
Write-Output "Staged $out (sixm.dll release $release, sha256 $sha)"

if ($Install) {
    Write-Step 'Installing sixm.dll for the GameRoo launcher'
    $mods = Join-Path $env:LOCALAPPDATA 'larp/mods-gameroo'
    $null = New-Item -ItemType Directory -Force -Path $mods
    try {
        Copy-Item -LiteralPath $dll -Destination (Join-Path $mods 'sixm.dll') -Force
    } catch {
        Stop-Build 'sixm.dll is in use: close the game (and VODKA), then run this again. The staged build is ready meanwhile.'
    }
    $state = '{"build":' + $release + ',"sha256":"' + $sha + '"}'
    [IO.File]::WriteAllText((Join-Path $mods '.sixm-launcher-state.json'), $state, (New-Object Text.UTF8Encoding $false))
    Write-Output "Installed into $mods."
}

# The GameRoo resources, into a server, when asked once (remembered after).
$remember = Join-Path $root 'dist/.gameroo-server.txt'
if ($Server) {
    if (!(Test-Path -LiteralPath $Server -PathType Container)) { Stop-Build "No folder ${Server}: give the server's resources folder." }
    $Server = (Resolve-Path -LiteralPath $Server).Path
    [IO.File]::WriteAllText($remember, $Server, (New-Object Text.UTF8Encoding $false))
} elseif (!$NoServer -and (Test-Path -LiteralPath $remember)) {
    $Server = (Get-Content -LiteralPath $remember -Raw).Trim()
} elseif (!$NoServer) {
    # The server built beside the client runs from target/release.
    $Server = Join-Path $target 'release/resources'
    $null = New-Item -ItemType Directory -Force -Path $Server
}
if ($Server -and !$NoServer) {
    if (!$Resources) { $Resources = Join-Path $root '../gta-gamemode-base/resources' }
    if (!(Test-Path -LiteralPath (Join-Path $Resources 'gameroo'))) {
        Stop-Build "No GameRoo resources at ${Resources}: pass -Resources <gta-gamemode-base\resources>."
    }
    Write-Step "Copying the GameRoo resources to $Server"
    foreach ($name in @('gameroo', 'gameroo_life')) {
        $from = Join-Path $Resources $name
        if (!(Test-Path -LiteralPath $from)) { continue }
        # Copy over, never mirror: files the server keeps there survive.
        $null = & robocopy $from (Join-Path $Server $name) /E /NFL /NDL /NJH /NJS /NP
        if ($LASTEXITCODE -ge 8) { Stop-Build "Copying $name failed (robocopy $LASTEXITCODE)." }
        Write-Output "Copied $name."
    }
    $global:LASTEXITCODE = 0
    Write-Output 'Restart the resources on the server (or the server) to load them.'
}

$took = [int]((Get-Date) - $started).TotalSeconds
Write-Host ''
Write-Host "Done in $took s. Run the launcher: $out\GameRoo Launcher.exe" -ForegroundColor Green
