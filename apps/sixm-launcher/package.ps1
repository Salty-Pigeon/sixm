# Makes the launcher players download, dist\GameRoo-Launcher.exe: the
# launcher alone, which installs itself and gets the rest from the hub. Build
# with tools/build_launcher.ps1 first (with GAMEROO_HUB for a release).
#
# -Zip: the portable ZIP instead, dist\GameRoo-Launcher.zip, which runs from
# where it is unpacked. It holds GameRoo Launcher.exe (the built sixm-launcher.exe), README.txt, LICENSE and a content\ seed,
# used until the hub delivers newer: content\forge\ (the forge resource,
# without data\ or store.json) and content\server\sixm-server.exe (the
# release build). Either is left out, with a warning, when it isn't there.
#
# -ForgeResource: the forge resource's folder (default GAMEROO_FORGE_RESOURCE,
#   else ..\gta-gamemode-base\resources\forge beside this repository).
# -AllowNoHub: package a launcher built without a hub (GitHub updates and a
#   server box only); refused otherwise.
[CmdletBinding()]
param(
    [string]$ForgeResource = $env:GAMEROO_FORGE_RESOURCE,
    [switch]$AllowNoHub,
    [switch]$Zip
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$target = if ($env:CARGO_TARGET_DIR) { [IO.Path]::GetFullPath($env:CARGO_TARGET_DIR) } else { Join-Path $root 'target' }
$exe = Join-Path $target 'release/sixm-launcher.exe'
if (!(Test-Path -LiteralPath $exe -PathType Leaf)) { throw 'Build sixm-launcher in release mode first.' }
# A window program: PowerShell would not wait for it or see its exit code.
$verify = Start-Process -FilePath $exe -ArgumentList '--verify-host-package' -Wait -PassThru -NoNewWindow
if ($verify.ExitCode) { throw 'The launcher does not contain the verified portable host; rebuild with tools/build_launcher.ps1.' }
$hub = Start-Process -FilePath $exe -ArgumentList '--has-hub' -Wait -PassThru -NoNewWindow
if ($hub.ExitCode) {
    if (!$AllowNoHub) { throw 'This launcher was built without GAMEROO_HUB: rebuild with tools/build_launcher.ps1 (it reads the hub address), or pass -AllowNoHub.' }
    Write-Warning 'Packaging a launcher without a hub: it updates from GitHub and has a server box.'
}
$server = Join-Path $target 'release/sixm-server.exe'
if (!$ForgeResource) { $ForgeResource = Join-Path $root '../gta-gamemode-base/resources/forge' }
$dist = Join-Path $root 'dist'
[void][IO.Directory]::CreateDirectory($dist)
if (!$Zip) {
    # The hub's file names have no spaces; the launcher installs under its own name.
    $single = Join-Path $dist 'GameRoo-Launcher.exe'
    if (Test-Path -LiteralPath $single) { throw 'dist\GameRoo-Launcher.exe already exists; move it aside before packaging.' }
    Copy-Item -LiteralPath $exe -Destination $single
    Write-Output $single
    return
}
$zip = Join-Path $dist 'GameRoo-Launcher.zip'
if (Test-Path -LiteralPath $zip) { throw 'Launcher ZIP already exists; move it aside before packaging.' }
# Both: Windows PowerShell 5.1 has ZipArchiveMode only in the first.
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem
$archive = [IO.Compression.ZipFile]::Open($zip, [IO.Compression.ZipArchiveMode]::Create)
try {
    # The launcher, a few lines for players, and the licence (GPL-3.0 needs it
    # given with the program). The command line is the exe itself, with options.
    # Cargo builds sixm-launcher.exe; players get it by the name they see.
    [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive, $exe, 'GameRoo Launcher.exe', [IO.Compression.CompressionLevel]::Optimal)
    $files = @((Join-Path $PSScriptRoot 'README.txt'), (Join-Path $root 'LICENSE'))
    foreach ($file in $files) {
        [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive, $file, (Split-Path $file -Leaf), [IO.Compression.CompressionLevel]::Optimal)
    }
    if (Test-Path -LiteralPath $server -PathType Leaf) {
        [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive, $server, 'content/server/sixm-server.exe', [IO.Compression.CompressionLevel]::Optimal)
    } else {
        Write-Warning 'No release sixm-server.exe: the ZIP has no Forge server seed (build sixm-server in release mode to include it).'
    }
    if (Test-Path -LiteralPath (Join-Path $ForgeResource 'resource.toml') -PathType Leaf) {
        $forge = (Resolve-Path -LiteralPath $ForgeResource).Path.TrimEnd('\', '/')
        foreach ($f in Get-ChildItem -LiteralPath $forge -Recurse -File) {
            $rel = $f.FullName.Substring($forge.Length + 1)
            # The maps and the resource's own store are the player's: never shipped.
            if ($rel -match '^(data[\\/]|store\.json$)') { continue }
            $entry = 'content/forge/' + ($rel -replace '\\', '/')
            [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive, $f.FullName, $entry, [IO.Compression.CompressionLevel]::Optimal)
        }
    } else {
        Write-Warning "No forge resource at $ForgeResource (a folder with resource.toml; -ForgeResource or GAMEROO_FORGE_RESOURCE): the ZIP has no forge seed."
    }
} finally { $archive.Dispose() }
Write-Output $zip
