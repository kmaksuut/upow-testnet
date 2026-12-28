param(
    [int]$Runs = 3,
    [int]$SoakSeconds = 60,
    [string]$OutJson = "",
    [switch]$KeepArtifacts
)

$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Net.Http
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$Cli = Join-Path $RepoRoot "target\release\upow-cli.exe"
$DesktopExe = Join-Path $RepoRoot "apps\desktop\src-tauri\target\release\upow-desktop.exe"

if (-not (Test-Path $Cli)) { throw "Missing $Cli" }
if (-not (Test-Path $DesktopExe)) { throw "Missing $DesktopExe" }

function Get-FreeLoopbackPort {
    $l = New-Object System.Net.Sockets.TcpListener([System.Net.IPAddress]::Loopback, 0)
    $l.Start(); $p = ($l.LocalEndpoint).Port; $l.Stop(); return $p
}

function New-HexToken {
    $b = New-Object byte[] 24
    [System.Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($b)
    return [System.BitConverter]::ToString($b).Replace("-", "").ToLowerInvariant()
}

function Get-Pct([double[]]$Values, [double]$Pct) {
    if ($Values.Count -eq 0) { return 0.0 }
    $sorted = $Values | Sort-Object
    $idx = [int][Math]::Round(($sorted.Count - 1) * $Pct)
    if ($idx -lt 0) { $idx = 0 }
    if ($idx -ge $sorted.Count) { $idx = $sorted.Count - 1 }
    return [double]$sorted[$idx]
}

function Get-ProcessTreeMem([int[]]$RootPids) {
    $all = Get-CimInstance Win32_Process | Select-Object ProcessId, ParentProcessId, Name, WorkingSetSize, PrivatePageCount
    $children = @{}
    foreach ($p in $all) {
        $pp = [int]$p.ParentProcessId
        if (-not $children.ContainsKey($pp)) { $children[$pp] = New-Object System.Collections.Generic.List[object] }
        $children[$pp].Add($p)
    }
    $visited = New-Object 'System.Collections.Generic.HashSet[int]'
    $queue = New-Object 'System.Collections.Generic.Queue[int]'
    foreach ($rp in $RootPids) {
        if ($rp -gt 0 -and $visited.Add($rp)) { $queue.Enqueue($rp) }
    }
    $wsTotal = [int64]0
    $privTotal = [int64]0
    $count = 0
    while ($queue.Count -gt 0) {
        $cur = $queue.Dequeue()
        $row = $all | Where-Object { [int]$_.ProcessId -eq $cur } | Select-Object -First 1
        if ($row) {
            $wsTotal += [int64]$row.WorkingSetSize
            $privTotal += [int64]$row.PrivatePageCount
            $count += 1
        }
        if ($children.ContainsKey($cur)) {
            foreach ($ch in $children[$cur]) {
                $cid = [int]$ch.ProcessId
                if ($visited.Add($cid)) { $queue.Enqueue($cid) }
            }
        }
    }
    return [pscustomobject]@{
        Pids      = @($visited)
        ProcCount = $count
        WsBytes   = $wsTotal
        PrivBytes = $privTotal
    }
}

function Stop-ProcessTree([int]$RootPid) {
    if ($RootPid -le 0) { return }
    $mem = Get-ProcessTreeMem @($RootPid)
    foreach ($id in $mem.Pids) {
        Stop-Process -Id $id -Force -ErrorAction SilentlyContinue
    }
}

function Measure-ApiLatencies([string]$Url, [int]$Count) {
    $samples = New-Object 'System.Collections.Generic.List[double]'
    $errs = 0
    $client = New-Object System.Net.Http.HttpClient
    $client.Timeout = [TimeSpan]::FromSeconds(5)
    try {
        for ($i = 0; $i -lt $Count; $i++) {
            $sw = [System.Diagnostics.Stopwatch]::StartNew()
            try {
                $resp = $client.GetAsync($Url).GetAwaiter().GetResult()
                $null = $resp.Content.ReadAsStringAsync().GetAwaiter().GetResult()
                if (-not $resp.IsSuccessStatusCode) { $errs += 1 }
            } catch {
                $errs += 1
            }
            $sw.Stop()
            $samples.Add($sw.Elapsed.TotalMilliseconds)
        }
    } finally {
        $client.Dispose()
    }
    $arr = $samples.ToArray()
    return [pscustomobject]@{
        Count  = $Count
        Errors = $errs
        P50Ms  = [Math]::Round((Get-Pct $arr 0.50), 2)
        P95Ms  = [Math]::Round((Get-Pct $arr 0.95), 2)
        P99Ms  = [Math]::Round((Get-Pct $arr 0.99), 2)
    }
}

function Run-Scenario([string]$Name, [string]$MinerMode, [bool]$WithDesktop, [int]$RunIndex) {
    $RunId = [System.Guid]::NewGuid().ToString("N").Substring(0, 8)
    $TempRoot = Join-Path ([System.IO.Path]::GetTempPath()) "upow-85d-$Name-$RunIndex-$RunId"
    New-Item -ItemType Directory -Path $TempRoot | Out-Null
    $NodeDir = Join-Path $TempRoot "node"
    $LogDir = Join-Path $TempRoot "logs"
    New-Item -ItemType Directory -Path $NodeDir, $LogDir | Out-Null

    $P2P = Get-FreeLoopbackPort
    $Api = Get-FreeLoopbackPort
    $NodePipe = "\\.\pipe\upow-devnet-b-node-$RunId"
    $CtrlPipe = "\\.\pipe\upow-devnet-b-ctrl-$RunId"
    $NodeTokFile = Join-Path $TempRoot "node-ipc.token"
    $CtrlTokFile = Join-Path $TempRoot "ctrl-ipc.token"
    $ApiTokFile = Join-Path $TempRoot "api.token"
    $PassFile = Join-Path $TempRoot "wallet.pass"
    [System.IO.File]::WriteAllText($NodeTokFile, (New-HexToken))
    [System.IO.File]::WriteAllText($CtrlTokFile, (New-HexToken))
    [System.IO.File]::WriteAllText($ApiTokFile, (New-HexToken))
    [System.IO.File]::WriteAllText($PassFile, "bench-pass-$RunId")

    $WalletFile = Join-Path $TempRoot "payout.wallet.json"
    & $Cli wallet new --network devnet --wallet-file $WalletFile --passphrase-file $PassFile | Out-Null
    $PayoutAddr = ((& $Cli wallet address --wallet-file $WalletFile) | Where-Object { $_ -like "address=*" }).Substring(8)
    & $Cli init --data-dir $NodeDir --profile low1g --owner-index | Out-Null

    $NodeProc = $null
    $MinerProc = $null
    $UiProc = $null
    try {
        $NodeProc = Start-Process -FilePath $Cli -ArgumentList @(
            "node","run","--data-dir",$NodeDir,"--listen","127.0.0.1:$P2P","--api","127.0.0.1:$Api",
            "--archive","--bearer-token-file",$ApiTokFile,
            "--miner-ipc",$NodePipe,"--miner-ipc-token-file",$NodeTokFile,
            "--clock-unix","1760050000"
        ) -RedirectStandardOutput (Join-Path $LogDir "node.out.log") -RedirectStandardError (Join-Path $LogDir "node.err.log") -PassThru -WindowStyle Hidden

        Start-Sleep -Milliseconds 900

        $nodePeakWs = [int64]0
        $nodePeakPriv = [int64]0
        $minerPeakWs = [int64]0
        $minerPeakPriv = [int64]0
        $uiPeakWs = [int64]0
        $uiPeakPriv = [int64]0
        $uiProcCount = 0
        $combinedPeakWs = [int64]0
        $combinedPeakPriv = [int64]0
        $minerStats = $null

        if ($MinerMode -ne "") {
            $MinerProc = Start-Process -FilePath $Cli -ArgumentList @(
                "miner","run","--node-ipc",$NodePipe,"--node-ipc-token-file",$NodeTokFile,
                "--control-ipc",$CtrlPipe,"--control-ipc-token-file",$CtrlTokFile,
                "--mode",$MinerMode,"--cpu-duty","100"
            ) -RedirectStandardOutput (Join-Path $LogDir "miner.out.log") -RedirectStandardError (Join-Path $LogDir "miner.err.log") -PassThru -WindowStyle Hidden
            Start-Sleep -Milliseconds 700
            $null = & $Cli miner start --control-ipc $CtrlPipe --control-ipc-token-file $CtrlTokFile --payout-address $PayoutAddr --mode $MinerMode --cpu-duty 100
            Start-Sleep -Milliseconds 1200
        }

        if ($WithDesktop) {
            $UiProc = Start-Process -FilePath $DesktopExe -PassThru
            Start-Sleep -Seconds 3
        }

        # Sample memory while running 50 API requests
        $api = Measure-ApiLatencies "http://127.0.0.1:$Api/v1/status" 50
        for ($s = 0; $s -lt 3; $s++) {
            $nm = Get-ProcessTreeMem @($NodeProc.Id)
            if ($nm.WsBytes -gt $nodePeakWs) { $nodePeakWs = $nm.WsBytes }
            if ($nm.PrivBytes -gt $nodePeakPriv) { $nodePeakPriv = $nm.PrivBytes }
            $totWs = $nm.WsBytes
            $totPriv = $nm.PrivBytes

            if ($MinerProc) {
                $mm = Get-ProcessTreeMem @($MinerProc.Id)
                if ($mm.WsBytes -gt $minerPeakWs) { $minerPeakWs = $mm.WsBytes }
                if ($mm.PrivBytes -gt $minerPeakPriv) { $minerPeakPriv = $mm.PrivBytes }
                $totWs += $mm.WsBytes
                $totPriv += $mm.PrivBytes
            }
            if ($UiProc) {
                $um = Get-ProcessTreeMem @($UiProc.Id)
                if ($um.WsBytes -gt $uiPeakWs) { $uiPeakWs = $um.WsBytes }
                if ($um.PrivBytes -gt $uiPeakPriv) { $uiPeakPriv = $um.PrivBytes }
                if ($um.ProcCount -gt $uiProcCount) { $uiProcCount = $um.ProcCount }
                $totWs += $um.WsBytes
                $totPriv += $um.PrivBytes
            }
            if ($totWs -gt $combinedPeakWs) { $combinedPeakWs = $totWs }
            if ($totPriv -gt $combinedPeakPriv) { $combinedPeakPriv = $totPriv }
            if ($MinerProc) { Start-Sleep -Milliseconds 800 } else { Start-Sleep -Milliseconds 300 }
        }

        if ($MinerProc) {
            $stRaw = & $Cli miner status --control-ipc $CtrlPipe --control-ipc-token-file $CtrlTokFile
            $minerStats = ($stRaw | ConvertFrom-Json)
            $null = & $Cli miner stop --control-ipc $CtrlPipe --control-ipc-token-file $CtrlTokFile
            Start-Sleep -Milliseconds 300
        }

        $dbPath = Join-Path $NodeDir "chain.db"
        $walPath = Join-Path $NodeDir "chain.db-wal"
        $dbBytes = if (Test-Path $dbPath) { (Get-Item $dbPath).Length } else { 0 }
        $walBytes = if (Test-Path $walPath) { (Get-Item $walPath).Length } else { 0 }

        $result = [pscustomobject]@{
            scenario          = $Name
            run               = $RunIndex
            miner_mode        = $MinerMode
            with_desktop      = $WithDesktop
            api_p50_ms        = $api.P50Ms
            api_p95_ms        = $api.P95Ms
            api_p99_ms        = $api.P99Ms
            api_errors        = $api.Errors
            node_peak_ws_mib  = [Math]::Round($nodePeakWs / 1MB, 2)
            node_peak_priv_mib = [Math]::Round($nodePeakPriv / 1MB, 2)
            miner_peak_ws_mib = [Math]::Round($minerPeakWs / 1MB, 2)
            miner_peak_priv_mib = [Math]::Round($minerPeakPriv / 1MB, 2)
            ui_peak_ws_mib    = [Math]::Round($uiPeakWs / 1MB, 2)
            ui_peak_priv_mib  = [Math]::Round($uiPeakPriv / 1MB, 2)
            ui_proc_count     = $uiProcCount
            combined_peak_ws_mib = [Math]::Round($combinedPeakWs / 1MB, 2)
            combined_peak_priv_mib = [Math]::Round($combinedPeakPriv / 1MB, 2)
            db_bytes          = $dbBytes
            wal_bytes         = $walBytes
            miner_state       = if ($minerStats) { $minerStats.state } else { "none" }
            scratch_total     = if ($minerStats) { [int]$minerStats.scratch_count_total } else { 0 }
            scratch_miner     = if ($minerStats) { [int]$minerStats.scratch_count_miner } else { 0 }
            attempts_total    = if ($minerStats) { [uint64]$minerStats.attempts_total } else { [uint64]0 }
            accepted_blocks   = if ($minerStats) { [uint64]$minerStats.accepted_blocks } else { [uint64]0 }
            stale_candidates  = if ($minerStats) { [uint64]$minerStats.stale_jobs } else { [uint64]0 }
            hashrate_hps      = if ($minerStats) { [Math]::Round([double]$minerStats.hashes_per_sec, 2) } else { 0.0 }
            verify_wait_p95_ms = if ($minerStats) { [uint64]$minerStats.verify_wait_p95_ms } else { [uint64]0 }
        }
        Write-Host ("BENCH_RUN {0}" -f ($result | ConvertTo-Json -Compress))
        return $result
    } finally {
        if ($UiProc) { Stop-ProcessTree $UiProc.Id }
        if ($MinerProc) { Stop-ProcessTree $MinerProc.Id }
        if ($NodeProc) { Stop-ProcessTree $NodeProc.Id }
        Start-Sleep -Milliseconds 300
        if (-not $KeepArtifacts -and (Test-Path $TempRoot)) {
            Remove-Item -Path $TempRoot -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
}

function Run-KillRestartAndSoak([int]$DurationSec) {
    $RunId = [System.Guid]::NewGuid().ToString("N").Substring(0, 8)
    $TempRoot = Join-Path ([System.IO.Path]::GetTempPath()) "upow-85d-soak-$RunId"
    $DirA = Join-Path $TempRoot "a"
    $DirB = Join-Path $TempRoot "b"
    $LogDir = Join-Path $TempRoot "logs"
    New-Item -ItemType Directory -Path $DirA, $DirB, $LogDir | Out-Null

    $P2pA = Get-FreeLoopbackPort; $ApiA = Get-FreeLoopbackPort
    $P2pB = Get-FreeLoopbackPort; $ApiB = Get-FreeLoopbackPort
    $NodePipe = "\\.\pipe\upow-devnet-soak-node-$RunId"
    $CtrlPipe = "\\.\pipe\upow-devnet-soak-ctrl-$RunId"
    $NodeTok = Join-Path $TempRoot "node.tok"
    $CtrlTok = Join-Path $TempRoot "ctrl.tok"
    $ApiTokA = Join-Path $TempRoot "apia.tok"
    $ApiTokB = Join-Path $TempRoot "apib.tok"
    $PassFile = Join-Path $TempRoot "w.pass"
    [System.IO.File]::WriteAllText($NodeTok, (New-HexToken))
    [System.IO.File]::WriteAllText($CtrlTok, (New-HexToken))
    [System.IO.File]::WriteAllText($ApiTokA, (New-HexToken))
    [System.IO.File]::WriteAllText($ApiTokB, (New-HexToken))
    [System.IO.File]::WriteAllText($PassFile, "soak-$RunId")

    $WalletFile = Join-Path $TempRoot "w.json"
    & $Cli wallet new --network devnet --wallet-file $WalletFile --passphrase-file $PassFile | Out-Null
    $PayoutAddr = ((& $Cli wallet address --wallet-file $WalletFile) | Where-Object { $_ -like "address=*" }).Substring(8)
    & $Cli init --data-dir $DirA --profile low1g --owner-index | Out-Null
    & $Cli init --data-dir $DirB --profile low1g | Out-Null

    $NodeA = $null; $NodeB = $null; $Miner = $null; $Ui = $null
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    try {
        $NodeA = Start-Process -FilePath $Cli -ArgumentList @(
            "node","run","--data-dir",$DirA,"--listen","127.0.0.1:$P2pA","--api","127.0.0.1:$ApiA",
            "--archive","--bearer-token-file",$ApiTokA,
            "--miner-ipc",$NodePipe,"--miner-ipc-token-file",$NodeTok,
            "--clock-unix","1760050000"
        ) -RedirectStandardOutput (Join-Path $LogDir "a.out") -RedirectStandardError (Join-Path $LogDir "a.err") -PassThru -WindowStyle Hidden
        Start-Sleep -Milliseconds 700
        $NodeB = Start-Process -FilePath $Cli -ArgumentList @(
            "node","run","--data-dir",$DirB,"--listen","127.0.0.1:$P2pB","--api","127.0.0.1:$ApiB",
            "--peer","127.0.0.1:$P2pA","--prune-horizon","30","--bearer-token-file",$ApiTokB,
            "--clock-unix","1760050000"
        ) -RedirectStandardOutput (Join-Path $LogDir "b.out") -RedirectStandardError (Join-Path $LogDir "b.err") -PassThru -WindowStyle Hidden
        Start-Sleep -Milliseconds 700
        $Miner = Start-Process -FilePath $Cli -ArgumentList @(
            "miner","run","--node-ipc",$NodePipe,"--node-ipc-token-file",$NodeTok,
            "--control-ipc",$CtrlPipe,"--control-ipc-token-file",$CtrlTok,
            "--mode","single-scratch","--cpu-duty","100"
        ) -RedirectStandardOutput (Join-Path $LogDir "m.out") -RedirectStandardError (Join-Path $LogDir "m.err") -PassThru -WindowStyle Hidden
        Start-Sleep -Milliseconds 600
        $null = & $Cli miner start --control-ipc $CtrlPipe --control-ipc-token-file $CtrlTok --payout-address $PayoutAddr --mode single-scratch --cpu-duty 100

        # Launch & kill UI mid-flight -> verify Node A and Miner survive
        $Ui = Start-Process -FilePath $DesktopExe -PassThru
        Start-Sleep -Seconds 2
        Stop-ProcessTree $Ui.Id; $Ui = $null
        $NodeA.Refresh(); $Miner.Refresh()
        $uiKillNodeAlive = -not $NodeA.HasExited
        $uiKillMinerAlive = -not $Miner.HasExited

        # Soak loop with pause/resume cycles and API polling
        $pollErrs = 0
        $toggleCount = 0
        $half = [int][Math]::Max(10, $DurationSec / 2)
        $pausedOnce = $false
        while ($sw.Elapsed.TotalSeconds -lt $DurationSec) {
            try {
                $null = Invoke-RestMethod -Uri "http://127.0.0.1:$ApiA/v1/status" -TimeoutSec 3
                $null = Invoke-RestMethod -Uri "http://127.0.0.1:$ApiB/v1/status" -TimeoutSec 3
            } catch {
                $pollErrs += 1
            }
            if (-not $pausedOnce -and $sw.Elapsed.TotalSeconds -ge $half) {
                $null = & $Cli miner pause --control-ipc $CtrlPipe --control-ipc-token-file $CtrlTok
                Start-Sleep -Milliseconds 800
                $null = & $Cli miner resume --control-ipc $CtrlPipe --control-ipc-token-file $CtrlTok
                $pausedOnce = $true
                $toggleCount += 1
            }
            Start-Sleep -Seconds 2
        }

        # Kill miner -> verify Node A unaffected
        Stop-ProcessTree $Miner.Id; $Miner = $null
        Start-Sleep -Milliseconds 500
        $NodeA.Refresh()
        $minerKillNodeAlive = -not $NodeA.HasExited
        $readyA = (Invoke-WebRequest -Uri "http://127.0.0.1:$ApiA/readyz" -UseBasicParsing -TimeoutSec 5).StatusCode

        # Wait briefly for Peer B to catch up to Node A
        $stA = Invoke-RestMethod -Uri "http://127.0.0.1:$ApiA/v1/status" -TimeoutSec 5
        $converged = $false
        for ($w = 0; $w -lt 40; $w++) {
            $stB = Invoke-RestMethod -Uri "http://127.0.0.1:$ApiB/v1/status" -TimeoutSec 5
            if ($stB.active_tip.id -eq $stA.active_tip.id) { $converged = $true; break }
            Start-Sleep -Milliseconds 500
        }

        # Kill & restart Node A -> verify tip and fingerprint preserved
        Stop-ProcessTree $NodeA.Id; $NodeA = $null
        Start-Sleep -Milliseconds 500
        $statsBefore = (& $Cli storage-stats --data-dir $DirA)
        $fpBefore = ($statsBefore | Where-Object { $_ -like "state_fingerprint=*" }).Substring(18)
        $hBefore = [uint64](($statsBefore | Where-Object { $_ -like "active_height=*" }).Substring(14))

        $NodeA = Start-Process -FilePath $Cli -ArgumentList @(
            "node","run","--data-dir",$DirA,"--listen","127.0.0.1:$P2pA","--api","127.0.0.1:$ApiA",
            "--archive","--bearer-token-file",$ApiTokA,
            "--clock-unix","1760050000"
        ) -RedirectStandardOutput (Join-Path $LogDir "a2.out") -RedirectStandardError (Join-Path $LogDir "a2.err") -PassThru -WindowStyle Hidden
        Start-Sleep -Seconds 2
        $stA2 = Invoke-RestMethod -Uri "http://127.0.0.1:$ApiA/v1/status" -TimeoutSec 5
        $restartOk = ($stA2.active_tip.id -eq $stA.active_tip.id) -and ([uint64]$stA2.active_tip.height -eq $hBefore)
        Stop-ProcessTree $NodeA.Id; $NodeA = $null
        Start-Sleep -Milliseconds 400
        $statsAfter = (& $Cli storage-stats --data-dir $DirA)
        $fpAfter = ($statsAfter | Where-Object { $_ -like "state_fingerprint=*" }).Substring(18)
        $fpOk = ($fpAfter -eq $fpBefore)

        $soakRes = [pscustomobject]@{
            duration_s            = [Math]::Round($sw.Elapsed.TotalSeconds, 2)
            tip_height            = $hBefore
            peer_b_converged      = $converged
            ui_kill_node_alive    = $uiKillNodeAlive
            ui_kill_miner_alive   = $uiKillMinerAlive
            miner_kill_node_alive = $minerKillNodeAlive
            readyz_after_miner_kill = $readyA
            restart_tip_ok        = $restartOk
            restart_fp_ok         = $fpOk
            pause_resume_cycles   = $toggleCount
            poll_errors           = $pollErrs
            fp_prefix             = $fpAfter.Substring(0, 16)
        }
        Write-Host ("SOAK_RESULT {0}" -f ($soakRes | ConvertTo-Json -Compress))
        return $soakRes
    } finally {
        if ($Ui) { Stop-ProcessTree $Ui.Id }
        if ($Miner) { Stop-ProcessTree $Miner.Id }
        if ($NodeA) { Stop-ProcessTree $NodeA.Id }
        if ($NodeB) { Stop-ProcessTree $NodeB.Id }
        Start-Sleep -Milliseconds 300
        if (-not $KeepArtifacts -and (Test-Path $TempRoot)) {
            Remove-Item -Path $TempRoot -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
}

$allRuns = @()
for ($r = 1; $r -le $Runs; $r++) { $allRuns += Run-Scenario "node_only" "" $false $r }
for ($r = 1; $r -le $Runs; $r++) { $allRuns += Run-Scenario "node_miner_single" "single-scratch" $false $r }
for ($r = 1; $r -le $Runs; $r++) { $allRuns += Run-Scenario "node_miner_two" "two-scratch" $false $r }
for ($r = 1; $r -le $Runs; $r++) { $allRuns += Run-Scenario "node_miner_single_ui" "single-scratch" $true $r }
$soak = Run-KillRestartAndSoak $SoakSeconds

$summary = [pscustomobject]@{
    timestamp_utc = (Get-Date).ToUniversalTime().ToString("o")
    runs_per_mode = $Runs
    results       = $allRuns
    soak          = $soak
}
if ($OutJson -ne "") {
    $summary | ConvertTo-Json -Depth 6 | Set-Content -Path $OutJson -Encoding UTF8
    Write-Host "WROTE_JSON=$OutJson"
}
Write-Host "PHASE_8_5_BENCH_DONE=true"
