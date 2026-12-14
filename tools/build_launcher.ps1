# Build a launcher with its pinned, complete host embedded. Run in an MSVC shell.
[CmdletBinding()]
param([string]$HostDll = '', [switch]$Offline)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
$target = if ($env:CARGO_TARGET_DIR) { [IO.Path]::GetFullPath($env:CARGO_TARGET_DIR) } else { Join-Path $root 'target' }
$expected = (Get-Content -LiteralPath (Join-Path $root 'apps/sixm-launcher/host.sha256') -Raw).Trim()
if (!$HostDll) {
    $HostDll = Join-Path $target 'portable-host/sixm_host.dll'
    $validCache = (Test-Path -LiteralPath $HostDll) -and ((Get-FileHash -LiteralPath $HostDll -Algorithm SHA256).Hash.ToLowerInvariant() -eq $expected)
    if (!$validCache) {
        if ($Offline) { throw 'Pinned host missing. Pass -HostDll or populate the verified host cache before an offline build.' }
        $source = Get-Content -LiteralPath (Join-Path $root 'apps/sixm-launcher/host-source.json') -Raw | ConvertFrom-Json
        $null = New-Item -ItemType Directory -Force -Path (Split-Path -Parent $HostDll)
        Invoke-WebRequest -Uri $source.asset_url -OutFile $HostDll
    }
}
$HostDll = (Resolve-Path -LiteralPath $HostDll).Path
if ((Get-FileHash -LiteralPath $HostDll -Algorithm SHA256).Hash.ToLowerInvariant() -ne $expected) { throw 'Host SHA256 mismatch; refusing to embed it.' }
$prior = $env:SIXM_HOST_DLL
# The GameRoo hub's address is built in, never kept in the source: GAMEROO_HUB,
# else the release PC's %USERPROFILE%\.gameroo-release\hub.txt (only that file
# is read there). Without either the launcher has no hub (GitHub updates).
$priorHub = $env:GAMEROO_HUB
$hubFile = Join-Path $env:USERPROFILE '.gameroo-release\hub.txt'
if (!$env:GAMEROO_HUB -and (Test-Path -LiteralPath $hubFile -PathType Leaf)) {
    $env:GAMEROO_HUB = ([string](Get-Content -LiteralPath $hubFile -TotalCount 1)).Trim()
}
if ($env:GAMEROO_HUB) { Write-Host 'Building with the GameRoo hub built in.' }
else { Write-Warning 'No GAMEROO_HUB and no hub.txt: this launcher has no hub (GitHub updates and a server box).' }
Push-Location $root
try {
    $env:SIXM_HOST_DLL = $HostDll
    $args_ = @('build','--locked','--release','-p','sixm-launcher')
    if ($Offline) { $args_ += '--offline' }
    & cargo @args_
    if ($LASTEXITCODE) { throw "Launcher build failed ($LASTEXITCODE)" }
    $exe = Join-Path $target 'release/sixm-launcher.exe'
    # Rust remapping does not cover native TLS/crypto __FILE__ diagnostics.
    & python (Join-Path $root 'tools/scrub_build_paths.py') $exe
    if ($LASTEXITCODE) { throw 'Could not remove native diagnostic build paths.' }
    # A window program: PowerShell would not wait for it or see its exit code.
    $verify = Start-Process -FilePath $exe -ArgumentList '--verify-host-package' -Wait -PassThru -NoNewWindow
    if ($verify.ExitCode) { throw 'Built launcher did not verify its embedded host.' }
} finally {
    if ($null -ne $prior) { $env:SIXM_HOST_DLL = $prior } else { Remove-Item Env:SIXM_HOST_DLL -ErrorAction SilentlyContinue }
    if ($null -ne $priorHub) { $env:GAMEROO_HUB = $priorHub } else { Remove-Item Env:GAMEROO_HUB -ErrorAction SilentlyContinue }
    Pop-Location
}
