//! Local build fingerprinting and verified peer-to-peer hot self-update helper.
//!
//! Enables one-click binary version alignment between paired LinkDesk PCs directly over
//! the existing mutual/pinned TLS 1.3 data channel with SHA-256 verification, PE header
//! validation, and safe Windows rename-on-lock binary replacement.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result};
use linkdesk_proto::sha256_hex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

/// Maximum accepted binary size for a single LinkDesk executable during peer hot-update (128 MiB).
pub const MAX_UPDATE_BINARY_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalBuildInfo {
    pub app_version: String,
    pub build_fingerprint: String,
    pub daemon_path: String,
    pub daemon_sha256: String,
    pub daemon_size: u64,
    pub desktop_path: Option<String>,
    pub desktop_sha256: Option<String>,
    pub desktop_size: Option<u64>,
    pub can_push_update: bool,
    pub pid: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalBuildView {
    #[serde(flatten)]
    pub build: LocalBuildInfo,
    pub allow_peer_updates: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerUpdatePushResult {
    pub peer_id: Uuid,
    pub peer_name: String,
    pub app_version: String,
    pub build_fingerprint: String,
    pub bytes_transferred: u64,
    pub daemon_sha256: String,
    pub desktop_sha256: String,
    pub staging_only: bool,
    pub message: String,
}

pub fn compute_build_fingerprint(daemon_sha256: &str, desktop_sha256: Option<&str>) -> String {
    let combined = format!(
        "daemon:{daemon_sha256}|desktop:{}",
        desktop_sha256.unwrap_or("none")
    );
    let full = sha256_hex(combined.as_bytes());
    full.chars().take(12).collect()
}

pub fn validate_executable_header(first_bytes: &[u8]) -> bool {
    #[cfg(windows)]
    {
        first_bytes.len() >= 2 && first_bytes[0] == b'M' && first_bytes[1] == b'Z'
    }
    #[cfg(not(windows))]
    {
        !first_bytes.is_empty()
    }
}

fn hash_file(path: &Path) -> Result<(String, u64)> {
    let mut file = File::open(path)
        .with_context(|| format!("failed to open binary {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut total: u64 = 0;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    Ok((hex::encode(hasher.finalize()), total))
}

fn find_sibling_desktop_binary(daemon_exe: &Path) -> Option<PathBuf> {
    let dir = daemon_exe.parent()?;
    let candidates = [
        dir.join("linkdesk-desktop.exe"),
        dir.join("linkdesk-desktop"),
        dir.join("../../apps/desktop/src-tauri/target/release/linkdesk-desktop.exe"),
        dir.join("../../apps/desktop/src-tauri/target/debug/linkdesk-desktop.exe"),
    ];
    candidates.into_iter().find(|p| p.is_file())
}

/// Inspects the running `linkdesk-daemon` and sibling `linkdesk-desktop` binaries to compute
/// a deterministic build fingerprint used for dual-PC version alignment and hot updates.
pub fn inspect_local_build() -> LocalBuildInfo {
    let app_version = env!("CARGO_PKG_VERSION").to_string();
    let pid = std::process::id();
    let daemon_path = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("linkdesk-daemon.exe"));
    let (daemon_sha256, daemon_size) = hash_file(&daemon_path).unwrap_or_else(|_| (String::new(), 0));
    let desktop_found = find_sibling_desktop_binary(&daemon_path);
    let (desktop_path, desktop_sha256, desktop_size) = match desktop_found {
        Some(p) => match hash_file(&p) {
            Ok((sha, sz)) => (Some(p.to_string_lossy().into_owned()), Some(sha), Some(sz)),
            Err(_) => (None, None, None),
        },
        None => (None, None, None),
    };
    let build_fingerprint = compute_build_fingerprint(&daemon_sha256, desktop_sha256.as_deref());
    let can_push_update = !daemon_sha256.is_empty()
        && daemon_size > 0
        && desktop_path.is_some()
        && desktop_sha256.as_ref().map(|s| !s.is_empty()).unwrap_or(false)
        && desktop_size.unwrap_or(0) > 0;

    LocalBuildInfo {
        app_version,
        build_fingerprint,
        daemon_path: daemon_path.to_string_lossy().into_owned(),
        daemon_sha256,
        daemon_size,
        desktop_path,
        desktop_sha256,
        desktop_size,
        can_push_update,
        pid,
    }
}

fn ps_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Renders a pure-ASCII Windows PowerShell 5.1 self-update script that safely swaps the
/// staged LinkDesk binaries into `target_dir` (renaming locked `.exe` files if held open by
/// an MCP `--mcp-stdio` child) and relaunches the daemon (plus desktop UI if it was open).
pub fn render_apply_update_script(
    state_dir: &Path,
    staging_dir: &Path,
    target_dir: &Path,
    daemon_pid: u32,
) -> String {
    let state_q = ps_single_quote(&state_dir.to_string_lossy());
    let staging_q = ps_single_quote(&staging_dir.to_string_lossy());
    let target_q = ps_single_quote(&target_dir.to_string_lossy());

    format!(
        r#"$ErrorActionPreference = 'Continue'
$StateDir = {state_q}
$StagingDir = {staging_q}
$TargetDir = {target_q}
$DaemonPid = {daemon_pid}
$LogPath = Join-Path $StateDir 'last-update.log'

function Write-Log([string]$Msg) {{
    $ts = (Get-Date).ToString('yyyy-MM-dd HH:mm:ss')
    Add-Content -Path $LogPath -Value "[$ts] $Msg" -Encoding UTF8 -ErrorAction SilentlyContinue
}}

Write-Log "Starting peer hot self-update into $TargetDir (old daemon PID=$DaemonPid)"
Start-Sleep -Milliseconds 650

# Check if linkdesk-desktop was running so we can relaunch it cleanly after binary swap.
$desktopRunning = $false
$desktopProcs = @(Get-Process -Name 'linkdesk-desktop' -ErrorAction SilentlyContinue)
if ($desktopProcs.Count -gt 0) {{
    $desktopRunning = $true
    Write-Log "Found $($desktopProcs.Count) running linkdesk-desktop process(es); stopping gracefully."
}}

# Ask desktop wake listener to quit cleanly if present.
$uiFile = Join-Path $StateDir 'desktop_ui.json'
if (Test-Path $uiFile) {{
    try {{
        $uiInfo = Get-Content -Path $uiFile -Raw | ConvertFrom-Json
        if ($uiInfo.wake_port) {{
            $client = New-Object System.Net.Sockets.TcpClient
            $client.Connect('127.0.0.1', [int]$uiInfo.wake_port)
            $sw = New-Object System.IO.StreamWriter($client.GetStream())
            $sw.WriteLine('QUIT')
            $sw.Flush()
            $client.Close()
            Start-Sleep -Milliseconds 350
        }}
    }} catch {{}}
}}

Get-Process -Name 'linkdesk-desktop' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue

# Stop all non-MCP linkdesk-daemon processes (do not disturb --mcp-stdio bridges).
try {{
    $daemons = Get-CimInstance Win32_Process -Filter "Name='linkdesk-daemon.exe'" -ErrorAction SilentlyContinue
    foreach ($p in $daemons) {{
        $cl = [string]$p.CommandLine
        if ($cl -notmatch '--mcp-stdio') {{
            Stop-Process -Id ([int]$p.ProcessId) -Force -ErrorAction SilentlyContinue
        }}
    }}
}} catch {{
    try {{ Stop-Process -Id $DaemonPid -Force -ErrorAction SilentlyContinue }} catch {{}}
}}
Start-Sleep -Milliseconds 500

# Clean up stale .old backup binaries from prior hot updates.
Get-ChildItem -Path $TargetDir -Filter 'linkdesk-*.exe.old.*' -ErrorAction SilentlyContinue | ForEach-Object {{
    Remove-Item -Path $_.FullName -Force -ErrorAction SilentlyContinue
}}

function Swap-Binary([string]$FileName) {{
    $src = Join-Path $StagingDir $FileName
    $dst = Join-Path $TargetDir $FileName
    if (-not (Test-Path $src)) {{
        Write-Log "Missing staged file: $src"
        return $false
    }}
    for ($i = 0; $i -lt 15; $i++) {{
        try {{
            Copy-Item -Path $src -Destination $dst -Force -ErrorAction Stop
            Write-Log "Installed $FileName directly."
            return $true
        }} catch {{
            # On Windows a running exe (e.g. MCP stdio bridge) cannot be overwritten,
            # but it CAN be renamed out of the way so the new binary takes its path.
            if (Test-Path $dst) {{
                $bak = "$dst.old.$([DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds())"
                try {{
                    Move-Item -Path $dst -Destination $bak -Force -ErrorAction Stop
                    Copy-Item -Path $src -Destination $dst -Force -ErrorAction Stop
                    Write-Log "Installed $FileName via rename-on-lock ($bak)."
                    return $true
                }} catch {{
                    Start-Sleep -Milliseconds 250
                }}
            }} else {{
                Start-Sleep -Milliseconds 250
            }}
        }}
    }}
    Write-Log "ERROR: Failed to replace $dst after retries."
    return $false
}}

$okDaemon = Swap-Binary 'linkdesk-daemon.exe'
$okDesktop = Swap-Binary 'linkdesk-desktop.exe'

$daemonExe = Join-Path $TargetDir 'linkdesk-daemon.exe'
$desktopExe = Join-Path $TargetDir 'linkdesk-desktop.exe'
$lockFile = Join-Path $StateDir 'updating.lock'
Remove-Item -Path $lockFile -Force -ErrorAction SilentlyContinue

if ($okDaemon -and (Test-Path $daemonExe)) {{
    Write-Log "Launching updated linkdesk-daemon.exe"
    Start-Process -FilePath $daemonExe -WorkingDirectory $TargetDir -WindowStyle Hidden
    Start-Sleep -Milliseconds 900
}}

if ($okDesktop -and $desktopRunning -and (Test-Path $desktopExe)) {{
    Write-Log "Relaunching updated linkdesk-desktop.exe"
    Start-Process -FilePath $desktopExe -WorkingDirectory $TargetDir
}}

# Clean up current and any stale staging directories.
$stagingRoot = Split-Path -Path $StagingDir -Parent
if ($stagingRoot -and (Test-Path $stagingRoot)) {{
    Get-ChildItem -Path $stagingRoot -Directory -ErrorAction SilentlyContinue | ForEach-Object {{
        if ($_.FullName -ne $StagingDir) {{
            Remove-Item -Path $_.FullName -Recurse -Force -ErrorAction SilentlyContinue
        }}
    }}
}}
Remove-Item -Path $StagingDir -Recurse -Force -ErrorAction SilentlyContinue
Write-Log "Hot self-update complete (daemon=$okDaemon, desktop=$okDesktop)."
"#
    )
}

/// Writes `apply-update.ps1` inside `staging_dir` and spawns it completely detached so the
/// current daemon can send its TLS `UpdateAccepted` confirmation and exit cleanly.
pub fn spawn_detached_self_updater(
    state_dir: &Path,
    staging_dir: &Path,
) -> Result<PathBuf> {
    let current_exe = std::env::current_exe().context("failed to locate running daemon binary")?;
    let target_dir = current_exe
        .parent()
        .context("running daemon binary has no parent directory")?;
    let daemon_pid = std::process::id();

    #[cfg(windows)]
    {
        // Mark update-in-progress so linkdesk-desktop's ensure_daemon_running() does not race
        // and respawn the old daemon binary before apply-update.ps1 finishes swapping files.
        let lock_path = state_dir.join("updating.lock");
        let _ = std::fs::write(&lock_path, format!("pid={daemon_pid}\n"));

        let script = render_apply_update_script(state_dir, staging_dir, target_dir, daemon_pid);
        let script_path = staging_dir.join("apply-update.ps1");
        // Prepend UTF-8 BOM so Windows PowerShell 5.1 parses non-ASCII paths (e.g. Chinese folders) accurately.
        let mut content = Vec::with_capacity(3 + script.len());
        content.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
        content.extend_from_slice(script.as_bytes());
        std::fs::write(&script_path, &content)
            .with_context(|| format!("failed to write {}", script_path.display()))?;

        // IMPORTANT: Never combine DETACHED_PROCESS with CREATE_NO_WINDOW on Windows PowerShell 5.1;
        // powershell.exe silently exits 0 before running `-File` when DETACHED_PROCESS is set.
        // CREATE_NO_WINDOW (0x08000000) | CREATE_NEW_PROCESS_GROUP (0x00000200) stays hidden and executes reliably.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

        Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-InputFormat",
                "None",
                "-ExecutionPolicy",
                "Bypass",
                "-WindowStyle",
                "Hidden",
                "-File",
                &script_path.to_string_lossy(),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
            .spawn()
            .context("failed to spawn detached Windows self-updater")?;

        Ok(script_path)
    }
    #[cfg(not(windows))]
    {
        let _ = (state_dir, staging_dir, target_dir, daemon_pid);
        anyhow::bail!("in-app hot self-update is currently supported on Windows only")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_fingerprint_is_deterministic_12_hex_chars() {
        let fp1 = compute_build_fingerprint("aaaa", Some("bbbb"));
        let fp2 = compute_build_fingerprint("aaaa", Some("bbbb"));
        let fp3 = compute_build_fingerprint("aaaa", Some("cccc"));
        assert_eq!(fp1, fp2);
        assert_ne!(fp1, fp3);
        assert_eq!(fp1.len(), 12);
        assert!(fp1.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn executable_header_check_accepts_pe_and_rejects_text() {
        assert!(validate_executable_header(b"MZ\x90\x00"));
        #[cfg(windows)]
        {
            assert!(!validate_executable_header(b"hello world"));
            assert!(!validate_executable_header(b"M"));
        }
    }

    #[test]
    fn apply_update_script_is_pure_ascii_and_escapes_quotes() {
        let script = render_apply_update_script(
            Path::new(r"C:\Users\Admin\AppData\Roaming\LinkDesk"),
            Path::new(r"C:\Users\Admin\AppData\Roaming\LinkDesk\staging-update\test"),
            Path::new(r"C:\LinkDesk's Folder"),
            4321,
        );
        assert!(
            script.is_ascii(),
            "PowerShell 5.1 self-update script must stay pure ASCII"
        );
        assert!(script.contains("'C:\\LinkDesk''s Folder'"));
        assert!(script.contains("$DaemonPid = 4321"));
        assert!(script.contains("Move-Item -Path $dst -Destination $bak"));
        assert!(script.contains("updating.lock"));
    }

    #[cfg(windows)]
    #[test]
    fn hidden_powershell_spawn_flags_execute_script_reliably() {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

        let dir = std::env::temp_dir().join(format!("linkdesk-ps-test-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("check.ps1");
        let marker = dir.join("ran.txt");
        let body = format!(
            "Set-Content -Path {} -Value 'EXECUTED_OK' -Encoding UTF8",
            ps_single_quote(&marker.to_string_lossy())
        );
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(body.as_bytes());
        std::fs::write(&script, &bytes).unwrap();

        let mut child = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-InputFormat",
                "None",
                "-ExecutionPolicy",
                "Bypass",
                "-WindowStyle",
                "Hidden",
                "-File",
                &script.to_string_lossy(),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
            .spawn()
            .unwrap();
        let status = child.wait().unwrap();
        assert!(status.success());
        let text = std::fs::read_to_string(&marker).expect("powershell script did not execute");
        assert!(text.contains("EXECUTED_OK"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
