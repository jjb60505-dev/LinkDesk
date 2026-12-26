# LinkDesk Full Release Build, Verification & Peer Packaging Script (Pure ASCII for PowerShell 5.1)
param(
    [switch]$SkipE2E,
    [switch]$WithInstaller
)

$ErrorActionPreference = "Stop"
$repoRoot = Split-Path -Parent $PSScriptRoot
$desktopDir = Join-Path $repoRoot "apps\desktop"
$tauriBinDir = Join-Path $desktopDir "src-tauri\bin"
$releaseOutDir = Join-Path $desktopDir "src-tauri\target\release"
$distShareDir = Join-Path $repoRoot "dist-share"

Write-Host "=== [1/6] Running Rust Workspace Unit Tests ==="
Set-Location $repoRoot
cargo test --workspace
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host "=== [2/6] Stopping Running LinkDesk Desktop & Main Daemon (preserving MCP stdio) ==="
Stop-Process -Name linkdesk-desktop -Force -ErrorAction SilentlyContinue
Get-CimInstance Win32_Process -Filter "Name='linkdesk-daemon.exe'" -ErrorAction SilentlyContinue | Where-Object {
    $_.CommandLine -notmatch '--mcp-stdio'
} | ForEach-Object {
    Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue
}
Start-Sleep -Milliseconds 400

Write-Host "=== [3/6] Building Release linkdesk-daemon ==="
cargo build --release -p linkdesk-daemon
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$builtDaemon = Join-Path $repoRoot "target\release\linkdesk-daemon.exe"
New-Item -ItemType Directory -Force -Path $tauriBinDir | Out-Null
Copy-Item $builtDaemon (Join-Path $tauriBinDir "linkdesk-daemon.exe") -Force

Write-Host "=== [4/6] Building Release Tauri 2 linkdesk-desktop (custom-protocol) ==="
Set-Location $desktopDir
if ($WithInstaller) {
    npx tauri build --bundles nsis
} else {
    npx tauri build --no-bundle
}
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$targetDaemon = Join-Path $releaseOutDir "linkdesk-daemon.exe"
try {
    Copy-Item $builtDaemon $targetDaemon -Force -ErrorAction Stop
} catch {
    $bak = "$targetDaemon.old.$([DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds())"
    Move-Item $targetDaemon $bak -Force
    Copy-Item $builtDaemon $targetDaemon -Force
}

if (-not $SkipE2E) {
    Write-Host "=== [5/6] Running 25-Stage 2-Node Release E2E Verification ==="
    powershell -ExecutionPolicy Bypass -File (Join-Path $repoRoot "scripts\e2e-verify.ps1")
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

Write-Host "=== [6/6] Packaging dist-share/LinkDesk-win64.zip & SHA256SUMS.txt ==="
New-Item -ItemType Directory -Force -Path $distShareDir | Out-Null
$zipPath = Join-Path $distShareDir "LinkDesk-win64.zip"
Remove-Item -Force -ErrorAction SilentlyContinue $zipPath

$desktopExe = Join-Path $releaseOutDir "linkdesk-desktop.exe"
$daemonExe = Join-Path $releaseOutDir "linkdesk-daemon.exe"
Compress-Archive -Path $desktopExe, $daemonExe -DestinationPath $zipPath -Force

$shaDesktop = (Get-FileHash $desktopExe -Algorithm SHA256).Hash.ToLowerInvariant()
$shaDaemon = (Get-FileHash $daemonExe -Algorithm SHA256).Hash.ToLowerInvariant()
$shaZip = (Get-FileHash $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()

$manifestLines = @(
    "$shaDesktop  linkdesk-desktop.exe"
    "$shaDaemon  linkdesk-daemon.exe"
    "$shaZip  LinkDesk-win64.zip"
)

if ($WithInstaller) {
    $nsisDir = Join-Path $releaseOutDir "bundle\nsis"
    $setupExe = Get-ChildItem -Path $nsisDir -Filter "*-setup.exe" -ErrorAction SilentlyContinue | Sort-Object LastWriteTime -Descending | Select-Object -First 1
    if ($setupExe) {
        $dstSetup = Join-Path $distShareDir $setupExe.Name
        Copy-Item $setupExe.FullName $dstSetup -Force
        $shaSetup = (Get-FileHash $dstSetup -Algorithm SHA256).Hash.ToLowerInvariant()
        $manifestLines += "$shaSetup  $($setupExe.Name)"
        Write-Host ("Packaged Windows NSIS Installer: {0} ({1} bytes)" -f $dstSetup, $setupExe.Length)
    }
}

$manifest = $manifestLines -join "`r`n"
[System.IO.File]::WriteAllText((Join-Path $distShareDir "SHA256SUMS.txt"), $manifest + "`r`n")

Write-Host ""
Write-Host "Build & Packaging Complete:"
Get-Item $desktopExe, $daemonExe, $zipPath | Select-Object Name, Length, LastWriteTime | Format-Table -AutoSize
Get-Content (Join-Path $distShareDir "SHA256SUMS.txt")
