<#
.SYNOPSIS
    Deploys LinkDesk release binaries to a peer Windows PC over WinRM using interactive credentials,
    creates a Desktop shortcut, and starts linkdesk-daemon.
.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\scripts\deploy-peer.ps1 -PeerIp 192.168.137.2
#>
param(
    [Parameter(Mandatory = $false)]
    [string]$PeerIp = "192.168.137.2",
    [Parameter(Mandatory = $false)]
    [string]$RemoteDir = "C:\LinkDesk"
)

$ErrorActionPreference = "Stop"
$relDir = Join-Path $PSScriptRoot "..\apps\desktop\src-tauri\target\release"
$iconSrc = Join-Path $PSScriptRoot "..\apps\desktop\src-tauri\icons\icon.ico"
$files = @("linkdesk-desktop.exe", "linkdesk-daemon.exe")
foreach ($f in $files) {
    $p = Join-Path $relDir $f
    if (-not (Test-Path $p)) { throw "Missing release binary: $p" }
}

$cred = Get-Credential -Message "Enter Windows Administrator credentials for $PeerIp"
$session = New-PSSession -ComputerName $PeerIp -Credential $cred -Authentication Negotiate
try {
    Invoke-Command -Session $session -ScriptBlock {
        param($dir)
        New-Item -ItemType Directory -Force -Path $dir | Out-Null
        Stop-Process -Name "linkdesk-desktop", "linkdesk-daemon" -Force -ErrorAction SilentlyContinue
        Start-Sleep -Milliseconds 300
    } -ArgumentList $RemoteDir

    foreach ($f in $files) {
        Copy-Item -Path (Join-Path $relDir $f) -Destination (Join-Path $RemoteDir $f) -ToSession $session -Force
        Write-Host "Copied $f -> $PeerIp`:$RemoteDir\$f"
    }
    if (Test-Path $iconSrc) {
        Copy-Item -Path $iconSrc -Destination (Join-Path $RemoteDir "icon.ico") -ToSession $session -Force
    }

    Invoke-Command -Session $session -ScriptBlock {
        param($dir)
        $desktop = [Environment]::GetFolderPath("Desktop")
        $lnk = Join-Path $desktop "LinkDesk.lnk"
        $ws = New-Object -ComObject WScript.Shell
        $sc = $ws.CreateShortcut($lnk)
        $sc.TargetPath = Join-Path $dir "linkdesk-desktop.exe"
        $sc.WorkingDirectory = $dir
        $ico = Join-Path $dir "icon.ico"
        if (Test-Path $ico) { $sc.IconLocation = "$ico,0" }
        $sc.Description = "LinkDesk"
        $sc.Save()

        Start-Process -FilePath (Join-Path $dir "linkdesk-daemon.exe") -WindowStyle Hidden
        Write-Host "Deployed to $env:COMPUTERNAME ($dir), Desktop shortcut created at $lnk, daemon started."
    } -ArgumentList $RemoteDir
} finally {
    Remove-PSSession -Session $session
}
