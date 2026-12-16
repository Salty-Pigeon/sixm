# Builds a GameRoo release and publishes it to the hub (GAMEROO-HUB.md).
#
#   tools/gameroo_publish.ps1                      build everything, publish to stable
#   ... -Channel beta                              another channel
#   ... -Notes "Forge: snapping fixes"             what players see in Settings
#   ... -Only client,forge                         publish just these parts
#                                                  (launcher, client, server, forge)
#   ... -Package dist\GameRoo-Launcher.exe         the file new players download
#   ... -SkipBuild                                 publish what is built already
#   ... -DryRun                                    print the manifest, publish nothing
#   ... -New                                       the channel's first release
#
# What it uses, from %USERPROFILE%\.gameroo-release (never from this repo):
#   release.key     the release key; it is only given to gameroo-hub, which
#                   signs here and sends only the signature
#   hub.txt         the hub's address, such as https://hub.example.com
#   hub-token.txt   the admin token (`gameroo-hub token`)
# The forge resource comes from the gta-gamemode-base checkout beside this one.
[CmdletBinding()]
param(
    [string]$Channel = 'stable',
    [string]$Notes,
    [switch]$DryRun,
    [switch]$SkipBuild,
    [switch]$New,
    [ValidateSet('launcher', 'client', 'server', 'forge')]
    [string[]]$Only = @('launcher', 'client', 'server', 'forge'),
    [string]$Package,
    # The forge resource folder, if not the usual one.
    [string]$Forge
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
$target = if ($env:CARGO_TARGET_DIR) { [IO.Path]::GetFullPath($env:CARGO_TARGET_DIR) } else { Join-Path $root 'target' }
$release = Join-Path $env:USERPROFILE '.gameroo-release'

function Write-Step([string]$text) { Write-Host "==> $text" -ForegroundColor Cyan }
function Stop-Publish([string]$text) {
    Write-Host ''
    Write-Host $text -ForegroundColor Red
    exit 1
}

if ($Channel -notmatch '^[a-z0-9-]{1,32}$') { Stop-Publish "-Channel ${Channel}: [a-z0-9-], at most 32." }
$want = @{}
foreach ($part in $Only) { $want[$part] = $true }

# The release PC's files: checked, never read here (but the hub's address).
$key = Join-Path $release 'release.key'
$hubFile = Join-Path $release 'hub.txt'
$tokenFile = Join-Path $release 'hub-token.txt'
if (!(Test-Path -LiteralPath $key -PathType Leaf)) { Stop-Publish "No release key at $key." }
if (!(Test-Path -LiteralPath $hubFile -PathType Leaf)) { Stop-Publish "No ${hubFile}: put the hub's address in it (https://...)." }
if (!$DryRun -and !(Test-Path -LiteralPath $tokenFile -PathType Leaf)) { Stop-Publish "No ${tokenFile}: put the admin token from ``gameroo-hub token`` in it." }
$hub = (Get-Content -LiteralPath $hubFile -Raw).Trim()
if ($hub -notmatch '^https?://[^\s]+$') { Stop-Publish "$hubFile does not hold an address (https://...)." }

# Release numbers: the DLL's (and the server's) from mods/sixm/src/update.rs,
# the launcher's from its LAUNCHER_RELEASE.
$update = Get-Content -LiteralPath (Join-Path $root 'mods/sixm/src/update.rs') -Raw
$build = [int]([regex]::Match($update, 'pub const BUILD: u32 = (\d+);').Groups[1].Value)
$fork = [int]([regex]::Match($update, 'pub const FORK_RELEASE: u32 = (\d+);').Groups[1].Value)
if (!$build -or !$fork) { Stop-Publish 'Could not read BUILD and FORK_RELEASE from mods/sixm/src/update.rs.' }
$clientRelease = $build * 100 + $fork
if ($want.launcher) {
    $launcherSource = Get-Content -LiteralPath (Join-Path $root 'apps/sixm-launcher/src/main.rs') -Raw
    $m = [regex]::Match($launcherSource, 'pub const LAUNCHER_RELEASE: u32 = (\d+);')
    if (!$m.Success) { Stop-Publish 'apps/sixm-launcher/src/main.rs has no `pub const LAUNCHER_RELEASE: u32 = N;`: add it, or leave the launcher out (-Only client,server,forge).' }
    $launcherRelease = [int]$m.Groups[1].Value
}

if ($want.forge) {
    if (!$Forge) { $Forge = Join-Path $root '../gta-gamemode-base/resources/forge' }
    if (!(Test-Path -LiteralPath $Forge -PathType Container)) { Stop-Publish "No forge resource at ${Forge}: pass -Forge <folder>." }
    $Forge = (Resolve-Path -LiteralPath $Forge).Path
}
if ($Package) {
    if (!(Test-Path -LiteralPath $Package -PathType Leaf)) { Stop-Publish "No package at $Package." }
    $Package = (Resolve-Path -LiteralPath $Package).Path
}

if (!$SkipBuild) {
    if (!(Get-Command cargo -ErrorAction SilentlyContinue)) {
        $cargoBin = Join-Path $env:USERPROFILE '.cargo\bin'
        if (Test-Path -LiteralPath (Join-Path $cargoBin 'cargo.exe')) { $env:PATH = "$cargoBin;$env:PATH" }
        else { Stop-Publish 'cargo was not found: install Rust from https://rustup.rs and run this again.' }
    }
    # Released binaries name no one's home folder.
    $priorFlags = $env:RUSTFLAGS
    if (!$env:RUSTFLAGS) { $env:RUSTFLAGS = "--remap-path-prefix=$($env:USERPROFILE)=~" }
    try {
        # The launcher's build fetches and hash-checks the pinned host; the
        # mod's release build embeds that same file (SIXM_HOST_DLL).
        if ($want.launcher -or $want.client) {
            Write-Step 'Building the launcher'
            & (Join-Path $PSScriptRoot 'build_launcher.ps1')
        }
        if ($want.client -or $want.server) {
            Write-Step 'Building the NUI host, the mod and the server'
            $priorHostDll = $env:SIXM_HOST_DLL
            $env:SIXM_HOST_DLL = (Resolve-Path -LiteralPath (Join-Path $target 'portable-host/sixm_host.dll')).Path
            try { & (Join-Path $PSScriptRoot 'build_nui.ps1') }
            finally { if ($null -ne $priorHostDll) { $env:SIXM_HOST_DLL = $priorHostDll } else { Remove-Item Env:SIXM_HOST_DLL -ErrorAction SilentlyContinue } }
        }
        Write-Step 'Building sixm-server and gameroo-hub'
        Push-Location $root
        try {
            & cargo build --locked --release -p sixm-server -p gameroo-hub
            if ($LASTEXITCODE) { Stop-Publish "cargo build failed ($LASTEXITCODE)." }
        } finally { Pop-Location }
        # Bundled C code (aws-lc, Luau) keeps its source paths, which name the
        # builder's home folder; Rust's remap doesn't reach them. The launcher's
        # build scrubs its own exe.
        foreach ($bin in @('sixm.dll', 'sixm-server.exe')) {
            $file = Join-Path $target "release/$bin"
            if (!(Test-Path -LiteralPath $file -PathType Leaf)) { continue }
            & python (Join-Path $root 'tools/scrub_build_paths.py') $file
            if ($LASTEXITCODE) { Stop-Publish "Could not scrub build paths from $bin." }
        }
    } finally {
        if ($null -ne $priorFlags) { $env:RUSTFLAGS = $priorFlags } else { Remove-Item Env:RUSTFLAGS -ErrorAction SilentlyContinue }
    }
}

$tool = Join-Path $target 'release/gameroo-hub.exe'
$parts = @{
    launcher = Join-Path $target 'release/sixm-launcher.exe'
    client = Join-Path $target 'release/sixm.dll'
    server = Join-Path $target 'release/sixm-server.exe'
}
if (!(Test-Path -LiteralPath $tool -PathType Leaf)) { Stop-Publish "Missing $tool; build first (run without -SkipBuild)." }
foreach ($part in $parts.Keys) {
    if ($want[$part] -and !(Test-Path -LiteralPath $parts[$part] -PathType Leaf)) { Stop-Publish "Missing $($parts[$part]); build first (run without -SkipBuild)." }
}
# The hub names the launcher by the name players see (no spaces in hub file
# names); a launcher updates itself under its own name, whatever this is.
if ($want.launcher) {
    $named = Join-Path $target 'release/GameRoo-Launcher.exe'
    Copy-Item -LiteralPath $parts.launcher -Destination $named -Force
    $parts.launcher = $named
}

$hubArgs = @('publish', '--hub', $hub, '--key', $key, '--channel', $Channel)
if (Test-Path -LiteralPath $tokenFile -PathType Leaf) { $hubArgs += @('--token-file', $tokenFile) }
if ($New) { $hubArgs += '--new' }
if ($DryRun) { $hubArgs += '--dry-run' }
if ($want.launcher) { $hubArgs += @('--launcher', $parts.launcher, '--launcher-release', "$launcherRelease") }
if ($want.client) { $hubArgs += @('--client', $parts.client, '--client-release', "$clientRelease") }
if ($want.server) { $hubArgs += @('--server', $parts.server, '--server-release', "$clientRelease") }
if ($want.forge) { $hubArgs += @('--resource', "forge=$Forge", '--resource-version', (Get-Date -Format 'yyyy.MM.dd-HHmm')) }
if ($Package) { $hubArgs += @('--package', $Package) }
if ($PSBoundParameters.ContainsKey('Notes')) { $hubArgs += @('--notes', $Notes) }

$what = ($Only -join ', ')
Write-Step ("{0} {1} to channel {2} (client release {3})" -f $(if ($DryRun) { 'Dry run of' } else { 'Publishing' }), $what, $Channel, $clientRelease)
& $tool @hubArgs
if ($LASTEXITCODE) { Stop-Publish "gameroo-hub publish failed ($LASTEXITCODE)." }
Write-Host ''
Write-Host $(if ($DryRun) { 'Dry run done: nothing was published.' } else { "Published to $Channel." }) -ForegroundColor Green
