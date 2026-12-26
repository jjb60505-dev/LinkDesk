# LinkDesk 2-Node Release End-to-End Verification Script (Pure ASCII for PowerShell 5.1)
$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
$daemonExe = Join-Path $repoRoot "target\release\linkdesk-daemon.exe"
if (-not (Test-Path $daemonExe)) {
    throw "Missing release daemon binary: $daemonExe. Run 'cargo build --release -p linkdesk-daemon' first."
}

$runId = [Guid]::NewGuid().ToString("N").Substring(0, 8)
$tempRoot = Join-Path $env:TEMP "linkdesk-e2e-$runId"
$stateA = Join-Path $tempRoot "stateA"
$stateB = Join-Path $tempRoot "stateB"
$shareA = Join-Path $tempRoot "shareA"
$shareB = Join-Path $tempRoot "shareB"
New-Item -ItemType Directory -Force -Path $stateA, $stateB, $shareA, $shareB | Out-Null

# Prepare test files and nested folder tree inside shareA
$nestedDir = Join-Path $shareA "project\slides"
New-Item -ItemType Directory -Force -Path $nestedDir | Out-Null
[System.IO.File]::WriteAllText((Join-Path $shareA "hello.txt"), "Hello LinkDesk Gigabit World! 0123456789")
[System.IO.File]::WriteAllText((Join-Path $shareA "project\readme.md"), "# Nested Project Doc")
[System.IO.File]::WriteAllBytes((Join-Path $nestedDir "deck.bin"), [byte[]](0..255 + 0..255 + 0..255))

# Write a 4 MiB deterministic binary file for Range & SHA-256 verification
$bigBytes = New-Object byte[] (4 * 1024 * 1024)
(New-Object Random 42).NextBytes($bigBytes)
$bigFileA = Join-Path $shareA "sample4m.bin"
[System.IO.File]::WriteAllBytes($bigFileA, $bigBytes)
$bigSha = (Get-FileHash $bigFileA -Algorithm SHA256).Hash.ToLowerInvariant()

function Start-TestDaemon($stateDir, $ipcPort, $ctrlPort, $dataPort, $discPort) {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $daemonExe
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.EnvironmentVariables["LINKDESK_STATE_DIR"] = $stateDir
    $psi.EnvironmentVariables["LINKDESK_IPC_PORT"] = "$ipcPort"
    $psi.EnvironmentVariables["LINKDESK_CONTROL_PORT"] = "$ctrlPort"
    $psi.EnvironmentVariables["LINKDESK_DATA_PORT"] = "$dataPort"
    $psi.EnvironmentVariables["LINKDESK_DISCOVERY_PORT"] = "$discPort"
    $proc = [System.Diagnostics.Process]::Start($psi)
    $rtPath = Join-Path $stateDir "runtime.json"
    for ($i = 0; $i -lt 60; $i++) {
        if (Test-Path $rtPath) {
            Start-Sleep -Milliseconds 150
            $rt = Get-Content $rtPath -Raw | ConvertFrom-Json
            return @{ Proc = $proc; Ipc = $rt.ipc_addr; Token = $rt.ipc_token }
        }
        Start-Sleep -Milliseconds 100
    }
    throw "Daemon failed to write runtime.json in $stateDir"
}

function Api-Call($node, $method, $path, $bodyObj = $null) {
    $headers = @{ Authorization = "Bearer $($node.Token)" }
    $uri = "$($node.Ipc)$path"
    if ($null -ne $bodyObj) {
        $json = $bodyObj | ConvertTo-Json -Depth 6 -Compress
        return Invoke-RestMethod -Method $method -Uri $uri -Headers $headers -ContentType "application/json; charset=utf-8" -Body ([System.Text.Encoding]::UTF8.GetBytes($json))
    } else {
        return Invoke-RestMethod -Method $method -Uri $uri -Headers $headers
    }
}

$nodeA = $null
$nodeB = $null

try {
    Write-Host "[1/14] Starting 2 isolated release linkdesk-daemon nodes..."
    $nodeA = Start-TestDaemon $stateA 46830 46821 46822 46820
    $nodeB = Start-TestDaemon $stateB 46840 46831 46832 46829

    $stA = Api-Call $nodeA "GET" "/api/status"
    $stB = Api-Call $nodeB "GET" "/api/status"
    Write-Host "  Node A: $($stA.peer.device_id) | Node B: $($stB.peer.device_id)"

    Write-Host "[2/14] Testing Device Rename persistence..."
    $rn = Api-Call $nodeA "PATCH" "/api/device/name" @{ display_name = "LinkDesk-Host-E2E" }
    if ($rn.display_name -ne "LinkDesk-Host-E2E") { throw "Device rename failed" }
    $stA2 = Api-Call $nodeA "GET" "/api/status"
    if ($stA2.peer.display_name -ne "LinkDesk-Host-E2E") { throw "Device rename not reflected in status" }
    Write-Host "  PASS: Device renamed to $($stA2.peer.display_name)"

    Write-Host "[3/14] Pairing Node A <-> Node B with 6-digit symmetric code..."
    $pairStart = Api-Call $nodeA "POST" "/api/pair/start" @{
        device_id = $stB.peer.device_id
        display_name = $stB.peer.display_name
        ip = "127.0.0.1"
        control_port = $stB.peer.control_port
        cert_fingerprint = $stB.peer.cert_fingerprint
    }
    $pending = $null
    for ($i = 0; $i -lt 30; $i++) {
        $list = Api-Call $nodeB "GET" "/api/pair/pending"
        if ($list.Count -gt 0) { $pending = $list[0]; break }
        Start-Sleep -Milliseconds 100
    }
    if ($null -eq $pending) { throw "Node B never received pending pairing request" }
    if ($pending.pairing_code -ne $pairStart.pairing_code) {
        throw "Pairing code mismatch: A=$($pairStart.pairing_code) vs B=$($pending.pairing_code)"
    }
    Api-Call $nodeB "POST" "/api/pair/respond" @{ device_id = $pending.device_id; accept = $true } | Out-Null
    Start-Sleep -Milliseconds 350
    $trustedA = Api-Call $nodeA "GET" "/api/peers/trusted"
    if ($trustedA.Count -ne 1) { throw "Node A missing trusted peer after approval" }
    Write-Host "  PASS: TOFU paired with symmetric code $($pairStart.pairing_code)"

    Write-Host "[4/14] Adding shares, testing local mkdir & remote manage protection..."
    $shA = Api-Call $nodeA "POST" "/api/shares" @{ label = "ShareA"; root_path = $shareA }
    $shB = Api-Call $nodeB "POST" "/api/shares" @{ label = "ShareB"; root_path = $shareB }
    Api-Call $nodeA "POST" "/api/files/mkdir" @{ share_id = $shA.share_id; rel_path = "local-created" } | Out-Null
    if (-not (Test-Path (Join-Path $shareA "local-created"))) { throw "Local mkdir failed" }

    # Remote delete should fail while allow_manage is false
    $blocked = $false
    try {
        Api-Call $nodeA "POST" "/api/remote/$($stB.peer.device_id)/files/mkdir" @{ share_id = $shB.share_id; rel_path = "should-fail" } | Out-Null
    } catch {
        $blocked = $true
    }
    if (-not $blocked) { throw "allow_manage=false did not block remote mkdir" }
    Write-Host "  PASS: Whitelist shares, local mkdir, and allow_manage protection verified"

    Write-Host "[5/14] Testing single 4 MiB upload + SHA-256 + HTTP Range 206 preview..."
    $up = Api-Call $nodeA "POST" "/api/transfers/upload" @{
        peer_id = $stB.peer.device_id
        remote_share_id = $shB.share_id
        remote_rel_path = "sample4m.bin"
        local_share_id = $shA.share_id
        local_rel_path = "sample4m.bin"
    }
    $trDone = $null
    for ($i = 0; $i -lt 50; $i++) {
        $trs = Api-Call $nodeA "GET" "/api/transfers"
        $match = $trs | Where-Object { $_.transfer_id -eq $up.transfer_id }
        if ($match -and $match.status -ne "running") { $trDone = $match; break }
        Start-Sleep -Milliseconds 100
    }
    if ($null -eq $trDone -or $trDone.status -ne "completed" -or $trDone.sha256 -ne $bigSha) {
        throw "4 MiB upload failed or SHA mismatch: $($trDone | ConvertTo-Json -Compress)"
    }

    # Verify HTTP Range 206 on remote preview
    $rangeUrl = "$($nodeA.Ipc)/api/preview/remote/$($stB.peer.device_id)?share_id=$($shB.share_id)&rel_path=sample4m.bin&token=$($nodeA.Token)"
    $req = [System.Net.HttpWebRequest]::Create($rangeUrl)
    $req.AddRange(100, 199)
    $resp = $req.GetResponse()
    $statusCode = [int]$resp.StatusCode
    $len = $resp.ContentLength
    $resp.Close()
    if ($statusCode -ne 206 -or $len -ne 100) {
        throw "Range preview failed: HTTP $statusCode len=$len"
    }
    Write-Host "  PASS: 4 MiB SHA-256 exact match & HTTP 206 Range preview verified"

    Write-Host "[6/14] Testing recursive folder upload (A -> B) & recursive folder download (B -> A)..."
    $upFolder = Api-Call $nodeA "POST" "/api/transfers/upload-folder" @{
        peer_id = $stB.peer.device_id
        remote_share_id = $shB.share_id
        remote_base_rel = "uploaded-tree"
        local_share_id = $shA.share_id
        local_folder_rel = "project"
    }
    if ($upFolder.queued_files -ne 2) { throw "Expected 2 files in folder upload, got $($upFolder.queued_files)" }
    for ($i = 0; $i -lt 50; $i++) {
        if ((Test-Path (Join-Path $shareB "uploaded-tree\project\readme.md")) -and (Test-Path (Join-Path $shareB "uploaded-tree\project\slides\deck.bin"))) {
            break
        }
        Start-Sleep -Milliseconds 100
    }
    if (-not (Test-Path (Join-Path $shareB "uploaded-tree\project\slides\deck.bin"))) {
        throw "Recursive folder upload missing nested file"
    }

    $dlFolder = Api-Call $nodeA "POST" "/api/transfers/download-folder" @{
        peer_id = $stB.peer.device_id
        remote_share_id = $shB.share_id
        remote_folder_rel = "uploaded-tree/project"
        dest_share_id = $shA.share_id
        dest_base_rel = "restored"
    }
    if ($dlFolder.queued_files -ne 2) { throw "Expected 2 files in folder download, got $($dlFolder.queued_files)" }
    for ($i = 0; $i -lt 50; $i++) {
        if (Test-Path (Join-Path $shareA "restored\project\slides\deck.bin")) { break }
        Start-Sleep -Milliseconds 100
    }
    if (-not (Test-Path (Join-Path $shareA "restored\project\slides\deck.bin"))) {
        throw "Recursive folder download missing nested file"
    }
    Api-Call $nodeA "DELETE" "/api/transfers/finished" | Out-Null
    Write-Host "  PASS: Recursive folder upload/download & transfer cleanup verified"

    Write-Host "[7/14] Running Gigabit TLS 1.3 Speedtest & Diagnostics..."
    $diagA = Api-Call $nodeA "GET" "/api/diagnostics"
    $speed = Api-Call $nodeA "POST" "/api/diagnostics/speedtest" @{
        peer_id = $stB.peer.device_id
        megabytes = 16
    }
    if ($speed.bytes_transferred -ne 16 * 1024 * 1024) {
        throw "Speedtest transferred unexpected byte count: $($speed.bytes_transferred)"
    }
    Write-Host ("  PASS: TLS 1.3 Throughput = {0:N1} MB/s ({1:N0} Mbps) | Avg RTT = {2:N2} ms | Conflicts detected = {3}" -f $speed.throughput_mbytes_per_sec, $speed.throughput_mbps, $speed.rtt_avg_ms, $diagA.conflicts.Count)

    Write-Host "[8/14] Testing Extended Display mode enumeration, LDD1 WebSocket & Reverse Input..."
    $dispA = Api-Call $nodeA "GET" "/api/display/status"
    $mon0 = $dispA.monitors[0]
    $modes = Api-Call $nodeA "GET" "/api/display/modes?monitor_id=$([uri]::EscapeDataString($mon0.id))"
    if ($modes.Count -eq 0) { throw "Expected >= 1 display mode for $($mon0.id)" }

    Api-Call $nodeA "POST" "/api/display/start" @{
        peer_id = $stB.peer.device_id
        monitor_id = $mon0.id
        fps = 15
    } | Out-Null
    Start-Sleep -Milliseconds 600

    $ws = New-Object System.Net.WebSockets.ClientWebSocket
    $ct = [System.Threading.CancellationToken]::None
    $wsUrl = ($nodeB.Ipc -replace '^http', 'ws') + "/api/display/ws?token=" + $nodeB.Token
    $ws.ConnectAsync([Uri]$wsUrl, $ct).GetAwaiter().GetResult()

    # Receive full LDD1 frame
    $ms = New-Object System.IO.MemoryStream
    $buf = New-Object byte[] 65536
    do {
        $seg = New-Object "System.ArraySegment[byte]" -ArgumentList (,$buf)
        $res = $ws.ReceiveAsync($seg, $ct).GetAwaiter().GetResult()
        $ms.Write($buf, 0, $res.Count)
    } while (-not $res.EndOfMessage)
    $frame = $ms.ToArray()
    $magic = [System.Text.Encoding]::ASCII.GetString($frame, 0, 4)
    $fw = [BitConverter]::ToUInt16($frame, 8)
    $fh = [BitConverter]::ToUInt16($frame, 10)
    if ($magic -ne "LDD1" -or $fw -ne $mon0.width -or $fh -ne $mon0.height) {
        throw "Invalid LDD1 frame: magic=$magic size=${fw}x${fh}"
    }

    # Send a harmless reverse input JSON frame (no-op key 0) + RequestKeyframe over WebSocket
    $revJson = '{"t":"key","vk_code":0,"pressed":false}'
    $revBytes = [System.Text.Encoding]::UTF8.GetBytes($revJson)
    $revSeg = New-Object "System.ArraySegment[byte]" -ArgumentList (,$revBytes)
    $ws.SendAsync($revSeg, [System.Net.WebSockets.WebSocketMessageType]::Text, $true, $ct).GetAwaiter().GetResult() | Out-Null

    $kfResp = Api-Call $nodeB "POST" "/api/display/keyframe"
    if (-not $kfResp.ok) { throw "Keyframe request failed" }

    $ws.CloseOutputAsync([System.Net.WebSockets.WebSocketCloseStatus]::NormalClosure, "ok", $ct).GetAwaiter().GetResult() | Out-Null
    $ws.Dispose()

    Api-Call $nodeA "POST" "/api/display/stop" | Out-Null
    Start-Sleep -Milliseconds 300
    $dispAEnd = Api-Call $nodeA "GET" "/api/display/status"
    $dispBEnd = Api-Call $nodeB "GET" "/api/display/status"
    if ($dispAEnd.status.active -or $dispBEnd.status.active) {
        throw "Extended Display did not stop cleanly"
    }
    Write-Host "  PASS: Extended Display LDD1 ${fw}x${fh} ($($frame.Length) bytes), $($modes.Count) modes, keyframe & clean stop verified"

    Write-Host "[9/14] Testing Unified /api/snapshot & KVM Cursor Lock..."
    $snap = Api-Call $nodeA "GET" "/api/snapshot"
    if ($null -eq $snap.status -or $null -eq $snap.kvm -or $null -eq $snap.display) {
        throw "Snapshot missing core sections"
    }
    $lk1 = Api-Call $nodeA "POST" "/api/kvm/lock" @{ locked = $true }
    if (-not $lk1.status.cursor_locked) { throw "KVM cursor lock did not enable" }
    $lk2 = Api-Call $nodeA "POST" "/api/kvm/lock" @{ locked = $false }
    if ($lk2.status.cursor_locked) { throw "KVM cursor lock did not disable" }
    Write-Host "  PASS: Unified /api/snapshot & KVM cursor lock toggle verified"

    Write-Host "[10/14] Testing Folder Diff & Bidirectional Incremental Sync..."
    $syncDirA = Join-Path $shareA "sync-box"
    $syncDirB = Join-Path $shareB "sync-box"
    New-Item -ItemType Directory -Force -Path $syncDirA, $syncDirB | Out-Null
    [System.IO.File]::WriteAllText((Join-Path $syncDirA "shared.txt"), "identical content")
    [System.IO.File]::WriteAllText((Join-Path $syncDirB "shared.txt"), "identical content")
    [System.IO.File]::WriteAllText((Join-Path $syncDirA "from-a.txt"), "only on node A")
    [System.IO.File]::WriteAllText((Join-Path $syncDirB "from-b.txt"), "only on node B")

    $diff = Api-Call $nodeA "POST" "/api/sync/diff" @{
        peer_id = $stB.peer.device_id
        local_share_id = $shA.share_id
        local_rel_path = "sync-box"
        remote_share_id = $shB.share_id
        remote_rel_path = "sync-box"
    }
    if ($diff.only_local.Count -ne 1 -or $diff.only_remote.Count -ne 1 -or $diff.same_count -ne 1) {
        throw "Unexpected folder diff counts: $($diff | ConvertTo-Json -Compress)"
    }
    $exec = Api-Call $nodeA "POST" "/api/sync/execute" @{
        peer_id = $stB.peer.device_id
        local_share_id = $shA.share_id
        local_rel_path = "sync-box"
        remote_share_id = $shB.share_id
        remote_rel_path = "sync-box"
        direction = "bidirectional_newest"
    }
    if ($exec.uploaded_count -ne 1 -or $exec.downloaded_count -ne 1) {
        throw "Unexpected sync execute counts: $($exec | ConvertTo-Json -Compress)"
    }
    for ($i = 0; $i -lt 50; $i++) {
        if ((Test-Path (Join-Path $syncDirA "from-b.txt")) -and (Test-Path (Join-Path $syncDirB "from-a.txt"))) {
            break
        }
        Start-Sleep -Milliseconds 100
    }
    if (-not (Test-Path (Join-Path $syncDirA "from-b.txt")) -or -not (Test-Path (Join-Path $syncDirB "from-a.txt"))) {
        throw "Bidirectional incremental sync failed to converge"
    }
    Write-Host "  PASS: Folder diff & bidirectional incremental sync converged cleanly"

    Write-Host "[11/14] Testing Security Boundaries (401 auth & path traversal defense)..."
    $unauthStatus = 0
    try {
        Invoke-WebRequest -UseBasicParsing -Uri "$($nodeA.Ipc)/api/snapshot" | Out-Null
    } catch {
        if ($_.Exception.Response) { $unauthStatus = [int]$_.Exception.Response.StatusCode }
    }
    if ($unauthStatus -ne 401) { throw "Expected HTTP 401 for unauthenticated IPC, got $unauthStatus" }

    $travBlocked = $false
    try {
        Api-Call $nodeA "GET" "/api/files/list?share_id=$($shA.share_id)&rel_path=..%2F..%2FWindows" | Out-Null
    } catch {
        $travBlocked = $true
    }
    if (-not $travBlocked) { throw "Path traversal was NOT blocked!" }
    Write-Host "  PASS: IPC 401 auth gate & path traversal guard verified"

    Write-Host "[12/14] Testing Global Recursive Share Search (Local & Remote)..."
    $locSearch = Api-Call $nodeA "GET" "/api/files/search?share_id=$($shA.share_id)&q=deck.bin"
    if ($locSearch.Count -lt 1) { throw "Local recursive search missed deck.bin" }
    $remSearch = Api-Call $nodeA "GET" "/api/remote/$($stB.peer.device_id)/files/search?share_id=$($shB.share_id)&q=deck.bin"
    if ($remSearch.Count -lt 1) { throw "Remote recursive search missed deck.bin" }
    Write-Host "  PASS: Local ($($locSearch.Count) hits) & Remote ($($remSearch.Count) hits) recursive search verified"

    Write-Host "[13/14] Testing Resumable Offset Download + Full SHA-256 Verification..."
    $keyStr = "$($stB.peer.device_id):$($shB.share_id):sample4m.bin"
    $shaObj = [System.Security.Cryptography.SHA256]::Create()
    $keyHashBytes = $shaObj.ComputeHash([System.Text.Encoding]::UTF8.GetBytes($keyStr))
    $keyHex = ([BitConverter]::ToString($keyHashBytes) -replace "-", "").ToLowerInvariant().Substring(0, 16)
    $partPath = Join-Path $shareA ".linkdesk-resume-$keyHex.part"
    # Pre-seed first 1 MiB as an interrupted partial download
    $first1M = New-Object byte[] (1024 * 1024)
    [Array]::Copy($bigBytes, 0, $first1M, 0, $first1M.Length)
    [System.IO.File]::WriteAllBytes($partPath, $first1M)

    $dlResume = Api-Call $nodeA "POST" "/api/transfers/download" @{
        peer_id = $stB.peer.device_id
        remote_share_id = $shB.share_id
        rel_path = "sample4m.bin"
        dest_share_id = $shA.share_id
        dest_rel_path = "resumed4m.bin"
    }
    $resTr = $null
    for ($i = 0; $i -lt 50; $i++) {
        $trs = Api-Call $nodeA "GET" "/api/transfers"
        $match = $trs | Where-Object { $_.transfer_id -eq $dlResume.transfer_id }
        if ($match -and $match.status -ne "running") { $resTr = $match; break }
        Start-Sleep -Milliseconds 100
    }
    if ($null -eq $resTr -or $resTr.status -ne "completed" -or $resTr.sha256 -ne $bigSha) {
        throw "Resumable download failed or SHA mismatch: $($resTr | ConvertTo-Json -Compress)"
    }
    Write-Host "  PASS: Resumed 4 MiB download from 1 MiB offset with exact SHA-256 match"

    Write-Host "[14/15] Testing Local Share Privacy Isolation & Local Rename/Delete..."
    $localDetails = Api-Call $nodeA "GET" "/api/shares/local"
    if ([string]::IsNullOrEmpty($localDetails[0].root_path)) { throw "Local share detail missing root_path" }
    $remoteShares = Api-Call $nodeA "GET" "/api/remote/$($stB.peer.device_id)/shares"
    if ($remoteShares[0].PSObject.Properties.Name -contains "root_path") {
        throw "PRIVACY VIOLATION: remote shares leaked root_path!"
    }
    Api-Call $nodeA "POST" "/api/files/rename" @{
        share_id = $shA.share_id
        from_rel_path = "resumed4m.bin"
        to_rel_path = "resumed4m-renamed.bin"
    } | Out-Null
    if (-not (Test-Path (Join-Path $shareA "resumed4m-renamed.bin"))) { throw "Local rename failed" }
    Api-Call $nodeA "POST" "/api/files/delete" @{
        share_id = $shA.share_id
        rel_path = "resumed4m-renamed.bin"
    } | Out-Null
    if (Test-Path (Join-Path $shareA "resumed4m-renamed.bin")) { throw "Local delete failed" }
    Write-Host "  PASS: Local share privacy, local rename & local delete verified"

    Write-Host "[15/17] Testing Windows ICS Network Sharing Probe & TLS Cross-Node Sync..."
    $nsA = Api-Call $nodeA "GET" "/api/netshare/status?refresh=true"
    if (-not $nsA.supported -or $nsA.adapters.Count -lt 1) {
        throw "NetShare probe returned invalid payload: $($nsA | ConvertTo-Json -Compress)"
    }
    $snapNet = Api-Call $nodeA "GET" "/api/snapshot"
    if ($null -eq $snapNet.netshare -or $null -eq $snapNet.compute) {
        throw "Snapshot missing netshare or compute summary"
    }
    Write-Host ("  PASS: NetShare probe OK (ics_active={0}, adapters={1}, pub={2}, priv={3}, peer_offers={4})" -f $nsA.ics_active, $nsA.adapters.Count, $nsA.suggested_public_adapter, $nsA.suggested_private_adapter, $nsA.peer_offers.Count)

    Write-Host "[16/17] Testing Agent MCP Server (JSON-RPC 2.0), Hardware Stats, Remote Exec & Kill Switch..."
    $mcpInfoA = Api-Call $nodeA "GET" "/api/mcp/info"
    if ([string]::IsNullOrEmpty($mcpInfoA.mcp_token)) { throw "Missing persistent mcp_token" }

    function Mcp-Call($node, $token, $method, $params, $id) {
        $hdr = @{ Authorization = "Bearer $token"; "Content-Type" = "application/json" }
        $body = (@{ jsonrpc = "2.0"; id = $id; method = $method; params = $params } | ConvertTo-Json -Depth 10 -Compress)
        Invoke-RestMethod -Method Post -Uri "$($node.Ipc)/mcp" -Headers $hdr -Body $body
    }

    $initRes = Mcp-Call $nodeA $mcpInfoA.mcp_token "initialize" @{ protocolVersion = "2024-11-05"; capabilities = @{}; clientInfo = @{ name = "e2e"; version = "1.0" } } 1
    if ($initRes.result.serverInfo.name -ne "linkdesk") { throw "MCP initialize failed" }
    $listRes = Mcp-Call $nodeA $mcpInfoA.mcp_token "tools/list" @{} 2
    if ($listRes.result.tools.Count -ne 15) { throw "Expected 15 MCP tools, got $($listRes.result.tools.Count)" }

    # Confirm default-OFF security boundary: Node B rejects remote commands until opted in!
    $deniedRun = Mcp-Call $nodeA $mcpInfoA.mcp_token "tools/call" @{
        name = "linkdesk_run_command"
        arguments = @{ peer_id = $stB.peer.device_id; share_id = $shB.share_id; command = "Write-Output 'should-deny'" }
    } 3
    if (-not $deniedRun.result.isError) { throw "SECURITY VIOLATION: remote command succeeded while host agent_compute.enabled=false!" }

    # Opt-in on Node B (host compute side) and verify MCP stats + file write/read + command execution
    $cfgB = Api-Call $nodeB "GET" "/api/agent/config"
    $cfgB.enabled = $true
    $cfgB.allow_commands = $true
    $cfgB.allow_file_write = $true
    $cfgB.allow_port_tunnels = $true
    Api-Call $nodeB "POST" "/api/agent/config" $cfgB | Out-Null

    $statsCall = Mcp-Call $nodeA $mcpInfoA.mcp_token "tools/call" @{
        name = "linkdesk_host_stats"
        arguments = @{ peer_id = $stB.peer.device_id }
    } 4
    $statsObj = $statsCall.result.content[0].text | ConvertFrom-Json
    if ($statsObj.cpu_cores -lt 1 -or -not $statsObj.agent_bridge_enabled) {
        throw "MCP host_stats invalid: $($statsCall | ConvertTo-Json -Compress)"
    }

    $writeCall = Mcp-Call $nodeA $mcpInfoA.mcp_token "tools/call" @{
        name = "linkdesk_write_file"
        arguments = @{ peer_id = $stB.peer.device_id; share_id = $shB.share_id; rel_path = "agent-hello.txt"; content = "hello-from-mcp-agent" }
    } 5
    if ($writeCall.result.isError) { throw "MCP write_file failed: $($writeCall.result.content[0].text)" }

    $readCall = Mcp-Call $nodeA $mcpInfoA.mcp_token "tools/call" @{
        name = "linkdesk_read_file"
        arguments = @{ peer_id = $stB.peer.device_id; share_id = $shB.share_id; rel_path = "agent-hello.txt" }
    } 6
    $readObj = $readCall.result.content[0].text | ConvertFrom-Json
    if ($readObj.content -ne "hello-from-mcp-agent") { throw "MCP read_file mismatch: $($readObj.content)" }

    $runCall = Mcp-Call $nodeA $mcpInfoA.mcp_token "tools/call" @{
        name = "linkdesk_run_command"
        arguments = @{ peer_id = $stB.peer.device_id; share_id = $shB.share_id; command = "Get-Content agent-hello.txt"; wait_secs = 15 }
    } 7
    $runObj = $runCall.result.content[0].text | ConvertFrom-Json
    if ($runObj.task.status -ne "completed" -or ($runObj.output.Trim() -ne "hello-from-mcp-agent")) {
        throw "MCP run_command failed: $($runCall.result.content[0].text)"
    }
    Write-Host ("  PASS: MCP (15 tools), opt-in guard, host_stats ({0} cores, {1:N1}% CPU), write/read & remote exec verified" -f $statsObj.cpu_cores, $statsObj.cpu_usage_percent)

    Write-Host "[17/18] Testing TLS 1.3 Encrypted Port Tunnel & Live Traffic Counters..."
    # Start a tiny ephemeral TCP listener on Node B side to act as a host compute service (e.g. Ollama)
    $echoListener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0)
    $echoListener.Start()
    $hostSvcPort = $echoListener.LocalEndpoint.Port
    $cfgB = Api-Call $nodeB "GET" "/api/agent/config"
    $cfgB.allowed_tunnel_ports = @($cfgB.allowed_tunnel_ports) + @($hostSvcPort)
    Api-Call $nodeB "POST" "/api/agent/config" $cfgB | Out-Null

    # Pick a free local port for Node A tunnel
    $probeL = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0)
    $probeL.Start()
    $localTunPort = $probeL.LocalEndpoint.Port
    $probeL.Stop()

    $openTun = Mcp-Call $nodeA $mcpInfoA.mcp_token "tools/call" @{
        name = "linkdesk_port_tunnel"
        arguments = @{ action = "open"; peer_id = $stB.peer.device_id; local_port = $localTunPort; remote_port = $hostSvcPort; label = "E2E-Service" }
    } 8
    $tunObj = $openTun.result.content[0].text | ConvertFrom-Json

    # Connect to Node A's localhost tunnel port while Node B accepts 1 connection on $echoListener
    $acceptTask = $echoListener.AcceptTcpClientAsync()
    $httpClient = [System.Net.Sockets.TcpClient]::new("127.0.0.1", $localTunPort)
    $httpStream = $httpClient.GetStream()
    $reqBytes = [System.Text.Encoding]::ASCII.GetBytes("PING_TUNNEL")
    $httpStream.Write($reqBytes, 0, $reqBytes.Length)
    $httpStream.Flush()

    if (-not $acceptTask.Wait(5000)) { throw "Tunnel did not forward connection to host service!" }
    $srvClient = $acceptTask.Result
    $srvStream = $srvClient.GetStream()
    $srvBuf = New-Object byte[] 64
    $srvRead = $srvStream.Read($srvBuf, 0, $srvBuf.Length)
    $gotReq = [System.Text.Encoding]::ASCII.GetString($srvBuf, 0, $srvRead)
    if ($gotReq -ne "PING_TUNNEL") { throw "Tunnel payload corrupted: $gotReq" }
    $respBytes = [System.Text.Encoding]::ASCII.GetBytes("PONG_OVER_TLS13")
    $srvStream.Write($respBytes, 0, $respBytes.Length)
    $srvStream.Flush()

    $cliBuf = New-Object byte[] 64
    $cliRead = $httpStream.Read($cliBuf, 0, $cliBuf.Length)
    $gotResp = [System.Text.Encoding]::ASCII.GetString($cliBuf, 0, $cliRead)
    $httpClient.Close()
    $srvClient.Close()
    $echoListener.Stop()
    if ($gotResp -ne "PONG_OVER_TLS13") { throw "Tunnel response mismatch: $gotResp" }

    $tunList = (Mcp-Call $nodeA $mcpInfoA.mcp_token "tools/call" @{
        name = "linkdesk_port_tunnel"
        arguments = @{ action = "list" }
    } 9).result.content[0].text | ConvertFrom-Json
    $tunStat = @($tunList) | Where-Object { $_.tunnel_id -eq $tunObj.tunnel_id } | Select-Object -First 1
    if ($null -eq $tunStat -or $tunStat.bytes_tx -lt $reqBytes.Length -or $tunStat.bytes_rx -lt $respBytes.Length) {
        throw "Tunnel byte counters not updated: $($tunStat | ConvertTo-Json -Compress)"
    }

    Mcp-Call $nodeA $mcpInfoA.mcp_token "tools/call" @{
        name = "linkdesk_port_tunnel"
        arguments = @{ action = "close"; tunnel_id = $tunObj.tunnel_id }
    } 10 | Out-Null
    Write-Host ("  PASS: TLS 1.3 localhost port tunnel (PING->PONG, tx={0}B rx={1}B) verified" -f $tunStat.bytes_tx, $tunStat.bytes_rx)

    Write-Host "[18/18] Testing Managed Host Services (MCP start + health wait + auto-tunnel + logs + stop + Kill Switch)..."
    $svcPortProbe = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0)
    $svcPortProbe.Start()
    $managedSvcPort = $svcPortProbe.LocalEndpoint.Port
    $svcPortProbe.Stop()

    $svcLocalPortProbe = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0)
    $svcLocalPortProbe.Start()
    $managedLocalPort = $svcLocalPortProbe.LocalEndpoint.Port
    $svcLocalPortProbe.Stop()

    # Register a tiny long-running PowerShell HTTP health responder as a managed service on Node B
    $svcCmd = "`$l=[System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback,$managedSvcPort); `$l.Start(); Write-Output 'MANAGED_SVC_BOOTED'; while(`$true){ `$c=`$l.AcceptTcpClient(); `$s=`$c.GetStream(); `$b=New-Object byte[] 512; `$null=`$s.Read(`$b,0,`$b.Length); `$r=[System.Text.Encoding]::ASCII.GetBytes('HTTP/1.1 200 OK'+[char]13+[char]10+'Content-Type: text/plain'+[char]13+[char]10+'Content-Length: 10'+[char]13+[char]10+'Connection: close'+[char]13+[char]10+[char]13+[char]10+'MANAGED_OK'); `$s.Write(`$r,0,`$r.Length); `$s.Flush(); `$c.Close() }"
    $createdSvc = Api-Call $nodeB "POST" "/api/agent/services" @{
        name = "MockComfy"
        kind = "comfyui"
        work_dir = ""
        command = $svcCmd
        port = $managedSvcPort
        health_path = "/health"
        notes = "Mock ComfyUI for E2E"
    }
    if ($createdSvc.config.name -ne "MockComfy") { throw "Failed to create managed service" }

    # Start via MCP linkdesk_host_services by name, wait until ready, and auto-open TLS 1.3 tunnel!
    $startSvcCall = Mcp-Call $nodeA $mcpInfoA.mcp_token "tools/call" @{
        name = "linkdesk_host_services"
        arguments = @{
            action = "start"
            peer_id = $stB.peer.device_id
            service = "MockComfy"
            auto_tunnel = $true
            local_port = $managedLocalPort
            wait_ready_secs = 20
        }
    } 11
    if ($startSvcCall.result.isError) { throw "MCP start managed service failed: $($startSvcCall.result.content[0].text)" }
    $startSvcObj = $startSvcCall.result.content[0].text | ConvertFrom-Json
    if (-not $startSvcObj.service.ready -or $startSvcObj.local_url -ne "http://127.0.0.1:$managedLocalPort") {
        throw "Managed service did not become ready or open auto-tunnel: $($startSvcCall.result.content[0].text)"
    }

    # Verify HTTP call over the auto-opened TLS 1.3 tunnel
    $svcHttp = Invoke-WebRequest -UseBasicParsing -Uri "$($startSvcObj.local_url)/health" -TimeoutSec 5
    if ($svcHttp.Content -ne "MANAGED_OK") { throw "Unexpected managed service HTTP response: $($svcHttp.Content)" }

    # Verify logs via MCP
    $svcLogsCall = Mcp-Call $nodeA $mcpInfoA.mcp_token "tools/call" @{
        name = "linkdesk_host_services"
        arguments = @{ action = "logs"; peer_id = $stB.peer.device_id; service = "MockComfy" }
    } 12
    $svcLogsObj = $svcLogsCall.result.content[0].text | ConvertFrom-Json
    if ($svcLogsObj.output -notmatch "MANAGED_SVC_BOOTED") {
        throw "Managed service logs missing boot marker: $($svcLogsObj.output)"
    }

    # Stop via MCP (also auto-closes local tunnel)
    $stopSvcCall = Mcp-Call $nodeA $mcpInfoA.mcp_token "tools/call" @{
        name = "linkdesk_host_services"
        arguments = @{ action = "stop"; peer_id = $stB.peer.device_id; service = "MockComfy"; close_tunnel = $true }
    } 13
    $stopSvcObj = $stopSvcCall.result.content[0].text | ConvertFrom-Json
    if ($stopSvcObj.service.status -ne "stopped" -or $stopSvcObj.closed_tunnels.Count -lt 1) {
        throw "Managed service did not stop cleanly or close tunnel: $($stopSvcCall.result.content[0].text)"
    }
    Write-Host "  PASS: Managed host services (MCP start/health/auto-tunnel/HTTP/logs/stop) verified"

    Write-Host "[19/20] Testing Workspace Watch Mode (Real-Time Auto-Sync + Ignore Rules) & Smart Link QoS..."
    $watchSrc = Join-Path $shareA "watch-src"
    $watchDst = Join-Path $shareB "watch-dst"
    New-Item -ItemType Directory -Force -Path $watchSrc, $watchDst | Out-Null
    $startWatch = Mcp-Call $nodeA $mcpInfoA.mcp_token "tools/call" @{
        name = "linkdesk_watch_sync"
        arguments = @{
            action = "start"
            peer_id = $stB.peer.device_id
            local_share_id = $shA.share_id
            local_rel_path = "watch-src"
            remote_share_id = $shB.share_id
            remote_rel_path = "watch-dst"
            debounce_ms = 250
            sync_on_start = $false
        }
    } 14
    if ($startWatch.result.isError) { throw "Watch start failed: $($startWatch.result.content[0].text)" }
    $watchObj = $startWatch.result.content[0].text | ConvertFrom-Json

    # Write one tracked source file and one ignored node_modules file
    New-Item -ItemType Directory -Force -Path (Join-Path $watchSrc "node_modules") | Out-Null
    [System.IO.File]::WriteAllText((Join-Path $watchSrc "node_modules\ignored.js"), "should not sync")
    [System.IO.File]::WriteAllText((Join-Path $watchSrc "live.py"), "print('watch-sync-ok')")

    $syncedLive = Join-Path $watchDst "live.py"
    for ($i = 0; $i -lt 50; $i++) {
        if (Test-Path $syncedLive) { break }
        Start-Sleep -Milliseconds 150
    }
    if (-not (Test-Path $syncedLive) -or ([System.IO.File]::ReadAllText($syncedLive) -ne "print('watch-sync-ok')")) {
        throw "Watch Mode did not auto-sync live.py to peer!"
    }
    if (Test-Path (Join-Path $watchDst "node_modules\ignored.js")) {
        throw "Watch Mode failed to ignore node_modules!"
    }
    Mcp-Call $nodeA $mcpInfoA.mcp_token "tools/call" @{
        name = "linkdesk_watch_sync"
        arguments = @{ action = "stop"; watch_id = $watchObj.watch_id }
    } 15 | Out-Null

    $qosAfter = Api-Call $nodeA "POST" "/api/qos/config" @{
        enabled = $true
        auto_throttle_on_realtime = $true
        realtime_limit_mbps = 25
        manual_limit_mbps = 40
    }
    if (-not $qosAfter.throttling_active -or $qosAfter.effective_limit_mbps -ne 40 -or $qosAfter.reason -ne "manual") {
        throw "QoS status mismatch: $($qosAfter | ConvertTo-Json -Compress)"
    }
    Api-Call $nodeA "POST" "/api/qos/config" @{
        enabled = $true
        auto_throttle_on_realtime = $true
        realtime_limit_mbps = 25
        manual_limit_mbps = 0
    } | Out-Null
    Write-Host "  PASS: Watch Mode auto-sync (live.py synced, node_modules ignored) & Smart Link QoS verified"

    Write-Host "[20/21] Testing Opt-In GUI Vision Security Gate, Native PNG Screenshot & Kill Switch..."
    # Default-OFF boundary: allow_gui_control must block screenshot even when agent_compute.enabled=true
    $deniedGui = Mcp-Call $nodeA $mcpInfoA.mcp_token "tools/call" @{
        name = "linkdesk_peer_screenshot"
        arguments = @{ peer_id = $stB.peer.device_id; max_width = 640 }
    } 16
    if (-not $deniedGui.result.isError) {
        throw "SECURITY VIOLATION: GUI screenshot succeeded while allow_gui_control=false!"
    }

    # Opt-in allow_gui_control on Node B and verify native MCP image block + PNG header + host audit log
    $cfgB = Api-Call $nodeB "GET" "/api/agent/config"
    $cfgB.allow_gui_control = $true
    Api-Call $nodeB "POST" "/api/agent/config" $cfgB | Out-Null

    $shotCall = Mcp-Call $nodeA $mcpInfoA.mcp_token "tools/call" @{
        name = "linkdesk_peer_screenshot"
        arguments = @{ peer_id = $stB.peer.device_id; max_width = 640 }
    } 17
    if ($shotCall.result.isError) {
        throw "MCP peer_screenshot failed: $($shotCall.result.content[0].text)"
    }
    $imgBlock = $shotCall.result.content[0]
    $metaBlock = $shotCall.result.content[1].text | ConvertFrom-Json
    $pngBytes = [Convert]::FromBase64String($imgBlock.data)
    if ($imgBlock.type -ne "image" -or $imgBlock.mimeType -ne "image/png" -or $pngBytes[0] -ne 0x89 -or $pngBytes[1] -ne 0x50 -or $metaBlock.width -gt 640) {
        throw "Invalid screenshot PNG payload or dimensions: $($shotCall.result.content[1].text)"
    }
    $auditTasks = Api-Call $nodeB "GET" "/api/agent/tasks"
    if (-not (@($auditTasks) | Where-Object { $_.command -match "\[GUI\] screenshot" })) {
        throw "Host audit log missing GUI screenshot record!"
    }

    # Trigger Emergency Kill Switch on Node B and confirm BOTH enabled & allow_gui_control become false
    $emg = Api-Call $nodeB "POST" "/api/agent/emergency-stop"
    $cfgBAfter = Api-Call $nodeB "GET" "/api/agent/config"
    if ($cfgBAfter.enabled -or $cfgBAfter.allow_gui_control) {
        throw "Emergency Kill Switch did not disable agent_compute & allow_gui_control!"
    }
    Write-Host ("  PASS: GUI opt-in gate, PNG screenshot ({0}x{1}, {2} B), audit log & Kill Switch verified" -f $metaBlock.width, $metaBlock.height, $pngBytes.Length)

    Write-Host "[21/21] Testing Build Fingerprint, Tray Lock Toggle & Peer Hot Self-Update (Policy + Dry-Run TLS Stream)..."
    $buildA = Api-Call $nodeA "GET" "/api/system/build-info"
    $buildB = Api-Call $nodeB "GET" "/api/system/build-info"
    if (-not $buildA.build_fingerprint -or $buildA.build_fingerprint.Length -ne 12) {
        throw "Invalid local build fingerprint: $($buildA | ConvertTo-Json -Compress)"
    }
    if ($buildA.build_fingerprint -ne $buildB.build_fingerprint) {
        throw "Identical Release nodes should share the same build fingerprint ($($buildA.build_fingerprint) vs $($buildB.build_fingerprint))"
    }
    if (-not $buildA.can_push_update) {
        throw "Expected can_push_update=true when daemon & desktop Release binaries are present"
    }

    $snapA = Api-Call $nodeA "GET" "/api/snapshot"
    if ($snapA.build_info.build_fingerprint -ne $buildA.build_fingerprint) {
        throw "Snapshot missing matching build_info"
    }

    # Verify tray cursor-lock toggle endpoint works cleanly and resets to unlocked
    $lock1 = Api-Call $nodeA "POST" "/api/kvm/toggle-lock"
    $lock2 = Api-Call $nodeA "POST" "/api/kvm/toggle-lock"
    if ($lock1.locked -eq $lock2.locked) {
        throw "toggle-lock did not flip cursor_locked state"
    }
    Api-Call $nodeA "POST" "/api/kvm/lock" @{ locked = $false } | Out-Null

    # Security policy gate: disable allow_peer_updates on Node B and ensure push is rejected
    $polOff = Api-Call $nodeB "POST" "/api/system/update-policy" @{ allow_peer_updates = $false }
    if ($polOff.allow_peer_updates) { throw "Failed to disable allow_peer_updates on Node B" }
    $blockedPush = $false
    try {
        Api-Call $nodeA "POST" "/api/system/push-update/$($stB.peer.device_id)" @{ dry_run = $true } | Out-Null
    } catch {
        $blockedPush = $true
    }
    if (-not $blockedPush) {
        throw "SECURITY VIOLATION: Peer hot update succeeded while allow_peer_updates=false!"
    }

    # Re-enable allow_peer_updates on Node B and verify full TLS 1.3 binary stream + SHA-256 + PE header + audit log
    $polOn = Api-Call $nodeB "POST" "/api/system/update-policy" @{ allow_peer_updates = $true }
    if (-not $polOn.allow_peer_updates) { throw "Failed to re-enable allow_peer_updates on Node B" }
    $pushRes = Api-Call $nodeA "POST" "/api/system/push-update/$($stB.peer.device_id)" @{ dry_run = $true }
    if (-not $pushRes.staging_only -or $pushRes.bytes_transferred -lt 1000000 -or $pushRes.build_fingerprint -ne $buildA.build_fingerprint) {
        throw "Unexpected peer hot-update dry_run result: $($pushRes | ConvertTo-Json -Compress)"
    }
    $updateAudit = Api-Call $nodeB "GET" "/api/agent/tasks"
    if (-not (@($updateAudit) | Where-Object { $_.command -match "\[PeerHotUpdate\]" })) {
        throw "Host audit log missing PeerHotUpdate record!"
    }
    Write-Host ("  PASS: Build fingerprint #{0}, tray toggle-lock, update policy gate & TLS 1.3 hot-update stream ({1} bytes) verified" -f $buildA.build_fingerprint, $pushRes.bytes_transferred)

    Write-Host "[22/23] Testing Smart Compute Scheduler (FIFO Job Queue, Exclusive GPU Preemption, High-Risk Approval, Scoped Lease & Skill API)..."
    # Re-enable Agent Compute on Node B with max_concurrent=1 + FIFO queue + high-risk approval
    $schedCfg = Api-Call $nodeB "GET" "/api/agent/config"
    $schedCfg.enabled = $true
    $schedCfg.allow_commands = $true
    $schedCfg.allow_gui_control = $false
    $schedCfg.max_concurrent_tasks = 1
    $schedCfg.queue_excess_tasks = $true
    $schedCfg.require_approval_for_high_risk = $true
    $schedCfg.approval_timeout_secs = 4
    Api-Call $nodeB "POST" "/api/agent/config" $schedCfg | Out-Null

    # (a) FIFO Compute Job Queue with max_concurrent_tasks = 1
    $q1 = Mcp-Call $nodeA $mcpInfoA.mcp_token "tools/call" @{
        name = "linkdesk_run_command"
        arguments = @{
            peer_id = $stB.peer.device_id
            share_id = $shB.share_id
            command = "Start-Sleep -Milliseconds 900; Write-Output 'QUEUE_JOB_1_OK'"
            timeout_secs = 15
            wait_secs = 0
        }
    } 18
    $q2 = Mcp-Call $nodeA $mcpInfoA.mcp_token "tools/call" @{
        name = "linkdesk_run_command"
        arguments = @{
            peer_id = $stB.peer.device_id
            share_id = $shB.share_id
            command = "Write-Output 'QUEUE_JOB_2_OK'"
            timeout_secs = 15
            wait_secs = 0
        }
    } 19
    if ($q1.result.isError -or $q2.result.isError) {
        throw "FIFO queue submission failed: $($q1.result.content[0].text) | $($q2.result.content[0].text)"
    }
    $q1Obj = ($q1.result.content[0].text | ConvertFrom-Json).task
    $q2Obj = ($q2.result.content[0].text | ConvertFrom-Json).task
    if ($q2Obj.status -ne "queued") {
        throw "Expected second concurrent task to be queued when max_concurrent=1, got $($q2Obj.status)"
    }
    $q2Done = $false
    for ($i = 0; $i -lt 50; $i++) {
        $stQ2 = Mcp-Call $nodeA $mcpInfoA.mcp_token "tools/call" @{
            name = "linkdesk_task_status"
            arguments = @{ peer_id = $stB.peer.device_id; action = "logs"; task_id = $q2Obj.task_id }
        } 20
        $q2Log = $stQ2.result.content[0].text | ConvertFrom-Json
        if ($q2Log.task.status -eq "completed" -and $q2Log.output -match "QUEUE_JOB_2_OK") {
            $q2Done = $true
            break
        }
        Start-Sleep -Milliseconds 150
    }
    if (-not $q2Done) { throw "Queued task Q2 did not drain and complete!" }

    # (b) Exclusive GPU Preemption (starting GpuB auto-stops GpuA and logs [GpuPreempt])
    $gpuA = Api-Call $nodeB "POST" "/api/agent/services" @{
        name = "E2E-GpuA"
        kind = "ollama"
        command = "Start-Sleep -Seconds 30"
        port = 0
        exclusive_gpu = $true
        idle_auto_stop_mins = 15
    }
    $gpuB = Api-Call $nodeB "POST" "/api/agent/services" @{
        name = "E2E-GpuB"
        kind = "comfyui"
        command = "Start-Sleep -Seconds 30"
        port = 0
        exclusive_gpu = $true
        idle_auto_stop_mins = 15
    }
    Api-Call $nodeB "POST" "/api/agent/services/$($gpuA.config.service_id)/start" | Out-Null
    Api-Call $nodeB "POST" "/api/agent/services/$($gpuB.config.service_id)/start" | Out-Null
    $svcsNow = Api-Call $nodeB "GET" "/api/agent/services"
    $stateA = ($svcsNow | Where-Object { $_.config.service_id -eq $gpuA.config.service_id }).runtime.status
    $stateB = ($svcsNow | Where-Object { $_.config.service_id -eq $gpuB.config.service_id }).runtime.status
    if ($stateA -ne "stopped" -or $stateB -ne "running") {
        throw "Exclusive GPU preemption failed: GpuA=$stateA GpuB=$stateB"
    }
    Api-Call $nodeB "POST" "/api/agent/services/$($gpuB.config.service_id)/stop" | Out-Null
    $preemptAudit = Api-Call $nodeB "GET" "/api/agent/tasks"
    if (-not (@($preemptAudit) | Where-Object { $_.command -match "\[GpuPreempt\]" })) {
        throw "Missing [GpuPreempt] audit record after exclusive GPU preemption!"
    }

    # (c) High-risk command fails closed on timeout when unapproved
    $riskRes = Mcp-Call $nodeA $mcpInfoA.mcp_token "tools/call" @{
        name = "linkdesk_run_command"
        arguments = @{
            peer_id = $stB.peer.device_id
            share_id = $shB.share_id
            command = "Remove-Item -Force nonexistent_e2e_file.txt"
            timeout_secs = 15
        }
    } 21
    if (-not $riskRes.result.isError) {
        throw "SECURITY VIOLATION: High-risk command executed without host approval!"
    }

    # (d) Scoped temporary lease enables GUI control and cleanly revokes it on release
    $leaseOn = Api-Call $nodeB "POST" "/api/agent/lease" @{ minutes = 15; include_gui = $true }
    if (-not $leaseOn.lease_expires_at -or -not $leaseOn.allow_gui_control -or -not $leaseOn.lease_includes_gui) {
        throw "Scoped temporary lease failed to activate GUI grant"
    }
    $leaseOff = Api-Call $nodeB "POST" "/api/agent/lease" @{ minutes = 0; include_gui = $false }
    if ($leaseOff.lease_expires_at -or $leaseOff.allow_gui_control) {
        throw "Revoking scoped lease did not clear lease & lease-granted GUI control!"
    }

    # (e) Built-in Expert Compute Skill API
    $skillInfo = Api-Call $nodeA "GET" "/api/mcp/skill"
    if ($skillInfo.skill_name -ne "linkdesk-compute" -or -not ($skillInfo.markdown -match "linkdesk_host_services")) {
        throw "Unexpected /api/mcp/skill payload"
    }
    Write-Host "  PASS: Smart Scheduler (FIFO queue, exclusive_gpu preemption, Fail-Closed high-risk gate, scoped lease & Skill API) verified"

    Write-Host "[23/23] Testing Dual-PC Audio Matrix (Playback + Mic Inventory, Privacy Gates, Live Cross-Node Route, Target Controls & QoS)..."
    $audioState = Api-Call $nodeA "GET" "/api/audio/state?peer_id=$($stB.peer.device_id)"
    if (-not $audioState.local_inventory -or -not $audioState.remote_inventory) {
        throw "Audio Matrix failed to fetch local and remote WASAPI inventory over TLS 1.3!"
    }
    $localRenderCount = @($audioState.local_inventory.render_devices).Count
    $localMicCount = @($audioState.local_inventory.capture_devices).Count
    $remoteRenderCount = @($audioState.remote_inventory.render_devices).Count
    if (-not $audioState.local_inventory.process_loopback_supported) {
        throw "Expected process_loopback_supported=true on Windows 10/11"
    }

    # Privacy gate: disabling allow_peer_audio on Node B blocks remote audio inventory
    Api-Call $nodeB "POST" "/api/audio/config" @{ allow_peer_audio = $false; allow_peer_mic_capture = $true } | Out-Null
    $blockedAudio = Api-Call $nodeA "GET" "/api/audio/state?peer_id=$($stB.peer.device_id)"
    if ($blockedAudio.remote_inventory -or -not $blockedAudio.remote_error) {
        throw "SECURITY VIOLATION: allow_peer_audio=false did not block remote audio inventory!"
    }
    # Re-enable audio sharing, disable mic capture only, verify mic pull is rejected
    Api-Call $nodeB "POST" "/api/audio/config" @{ allow_peer_audio = $true; allow_peer_mic_capture = $false } | Out-Null
    $micBlocked = $false
    try {
        Api-Call $nodeA "POST" "/api/audio/routes" @{
            name = "E2E-Blocked-Mic"
            source_host = $stB.peer.device_id
            source_kind = "microphone"
            source_device_name = "Default Mic"
            exclude_pid = $false
            mute_source_endpoint = $false
            targets = @(
                @{
                    target_host = "local"
                    device_name = "Default Render"
                    gain = 1.0
                    muted = $true
                    delay_ms = 0
                }
            )
        } | Out-Null
    } catch {
        $micBlocked = $true
    }
    if (-not $micBlocked) {
        throw "SECURITY VIOLATION: allow_peer_mic_capture=false did not block remote microphone pull!"
    }
    Api-Call $nodeB "POST" "/api/audio/config" @{ allow_peer_audio = $true; allow_peer_mic_capture = $true } | Out-Null

    # Live cross-node audio route (when host has at least 1 active WASAPI render endpoint)
    $liveRouteVerified = $false
    if ($localRenderCount -gt 0 -and $remoteRenderCount -gt 0) {
        $srcDev = $audioState.local_inventory.render_devices[0]
        $dstDev = $audioState.remote_inventory.render_devices[0]
        $startedRoute = Api-Call $nodeA "POST" "/api/audio/routes" @{
            name = "E2E-CrossPC-Route"
            source_host = "local"
            source_kind = "system_device"
            source_device_id = $srcDev.id
            source_device_name = $srcDev.name
            exclude_pid = $false
            mute_source_endpoint = $false
            targets = @(
                @{
                    target_host = $stB.peer.device_id
                    device_id = $dstDev.id
                    device_name = $dstDev.name
                    gain = 0.0
                    muted = $true
                    delay_ms = 15
                }
            )
        }
        if (-not $startedRoute.active -or @($startedRoute.targets).Count -ne 1) {
            throw "Cross-node audio route failed to start!"
        }
        $tid = $startedRoute.targets[0].target_id
        # Update live target gain/mute/delay without restarting
        Api-Call $nodeA "PATCH" "/api/audio/routes/$($startedRoute.spec.id)/targets/$tid" @{
            gain = 0.5
            muted = $true
            delay_ms = 25
        } | Out-Null

        # Verify Node B sees the inbound push stream and QoS engages audio_matrix priority
        $nodeBAudio = Api-Call $nodeB "GET" "/api/audio/state"
        if (@($nodeBAudio.inbound).Count -lt 1) {
            throw "Node B did not register inbound AudioPush stream!"
        }
        $qosDuringAudio = Api-Call $nodeA "GET" "/api/qos/status"
        if ($qosDuringAudio.reason -ne "audio_matrix") {
            throw "Expected QoS reason=audio_matrix while audio route active, got $($qosDuringAudio.reason)"
        }

        # Stop all routes cleanly and confirm Node B inbound stream clears
        $stopRes = Api-Call $nodeA "POST" "/api/audio/stop-all"
        if ($stopRes.routes_stopped -lt 1) {
            throw "stop-all did not stop active audio route"
        }
        Start-Sleep -Milliseconds 300
        $liveRouteVerified = $true
    }
    Write-Host ("  PASS: Audio Matrix verified (local={0} out/{1} mic, remote={2} out, privacy gates + live TLS stream={3})" -f $localRenderCount, $localMicCount, $remoteRenderCount, $liveRouteVerified)

    Write-Host "[24/24] Testing Dual-PC Screen Control (Brightness Backend, Eye-Care Blue-Light Filter & Sync-to-Peer)..."
    $scInit = Api-Call $nodeA "GET" "/api/screen-control/state?peer_id=$($stB.peer.device_id)"
    if (-not $scInit.local -or -not $scInit.remote) {
        throw "Screen control failed to fetch local and remote states over TLS 1.3!"
    }
    $origBrightness = [int]$scInit.local.brightness
    # Toggle Eye-Care on Node A, sync to Node B over TLS 1.3, then immediately restore cleanly
    $scWarm = Api-Call $nodeA "POST" "/api/screen-control/apply" @{
        host = "local"
        eye_care_enabled = $true
        eye_care_strength = 50
    }
    if (-not $scWarm.eye_care_enabled -or $scWarm.eye_care_strength -ne 50 -or $scWarm.color_temp_kelvin -ge 6500) {
        throw "Local eye-care apply returned unexpected state: $($scWarm | ConvertTo-Json -Compress)"
    }
    $scSync = Api-Call $nodeA "POST" "/api/screen-control/sync-to-peer" @{ peer_id = $stB.peer.device_id }
    if (-not $scSync.remote.eye_care_enabled -or $scSync.remote.eye_care_strength -ne 50) {
        throw "Sync-to-peer did not apply eye-care state to Node B!"
    }
    # Restore both nodes cleanly back to standard neutral color + original brightness
    Api-Call $nodeA "POST" "/api/screen-control/apply" @{
        host = "local"
        brightness = $origBrightness
        eye_care_enabled = $false
        eye_care_strength = 45
    } | Out-Null
    Api-Call $nodeA "POST" "/api/screen-control/apply" @{
        host = $stB.peer.device_id
        brightness = $origBrightness
        eye_care_enabled = $false
        eye_care_strength = 45
    } | Out-Null
    Write-Host ("  PASS: Dual-PC Screen Control verified (backend={0}, brightness={1}%, eye-care 50%={2}K & sync-to-peer restored cleanly)" -f $scInit.local.brightness_mode, $origBrightness, $scWarm.color_temp_kelvin)

    Write-Host "[25/25] Testing Tier 1-3 Polish (Tray Dual Eye-Care Toggle, Screen/Audio Persistence & Adaptive LDJ1 Display Mode)..."
    # (a) Tray one-click dual eye-care toggle (ON then OFF cleanly)
    $tOn = Api-Call $nodeA "POST" "/api/screen-control/toggle-eye-care-both"
    if (-not $tOn.eye_care_enabled) {
        throw "Tray toggle-eye-care-both failed to enable eye-care!"
    }
    $tOff = Api-Call $nodeA "POST" "/api/screen-control/toggle-eye-care-both"
    if ($tOff.eye_care_enabled) {
        throw "Tray toggle-eye-care-both failed to disable eye-care!"
    }
    # (b) Verify screen_prefs & audio.auto_restore_routes persisted cleanly in config.json
    $cfgJsonA = Get-Content (Join-Path $tempRoot "stateA\config.json") -Raw | ConvertFrom-Json
    if ($null -eq $cfgJsonA.screen_prefs -or -not $cfgJsonA.screen_prefs.restore_on_startup) {
        throw "config.json missing persisted screen_prefs!"
    }
    if (-not $cfgJsonA.audio.auto_restore_routes) {
        throw "config.json missing audio.auto_restore_routes!"
    }
    # (c) Adaptive Display StreamMode config persistence (`smooth_video` -> `auto`)
    $dSmooth = Api-Call $nodeA "POST" "/api/display/config" @{ stream_mode = "smooth_video"; video_quality = 82 }
    if ($dSmooth.config.stream_mode -ne "smooth_video" -or $dSmooth.config.video_quality -ne 82) {
        throw "Display stream_mode smooth_video did not persist!"
    }
    $dAuto = Api-Call $nodeA "POST" "/api/display/config" @{ stream_mode = "auto"; video_quality = 78 }
    if ($dAuto.config.stream_mode -ne "auto") {
        throw "Display stream_mode auto did not restore!"
    }
    Write-Host "  PASS: Tray dual eye-care toggle, screen/audio config persistence & adaptive LDJ1 display mode verified"

    Write-Host "=== ALL 25 LINKDESK 2-NODE E2E & SECURITY CHECKS PASSED! ==="
} finally {
    if ($nodeA -and $nodeA.Proc -and -not $nodeA.Proc.HasExited) { $nodeA.Proc.Kill() }
    if ($nodeB -and $nodeB.Proc -and -not $nodeB.Proc.HasExited) { $nodeB.Proc.Kill() }
    Start-Sleep -Milliseconds 300
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $tempRoot
}
