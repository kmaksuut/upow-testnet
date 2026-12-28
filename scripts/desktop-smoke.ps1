param(
    [switch]$KeepArtifacts
)

$ErrorActionPreference = "Stop"
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$Cli = Join-Path $RepoRoot "target\release\upow-cli.exe"
$DesktopExe = Join-Path $RepoRoot "apps\desktop\src-tauri\target\release\upow-desktop.exe"
$SidecarBesideDesktop = Join-Path $RepoRoot "apps\desktop\src-tauri\target\release\upow-cli.exe"
if (Test-Path -LiteralPath $SidecarBesideDesktop) { $Cli = $SidecarBesideDesktop }

if (-not (Test-Path $Cli)) { throw "Missing $Cli — run cargo build --release --bin upow-cli --locked" }
if (-not (Test-Path $DesktopExe)) { throw "Missing $DesktopExe — run npx tauri build --no-bundle -- --locked" }
if (-not (Test-Path $SidecarBesideDesktop)) {
    Copy-Item -Force $Cli $SidecarBesideDesktop
}

function Get-FreeLoopbackPort {
    $l = New-Object System.Net.Sockets.TcpListener([System.Net.IPAddress]::Loopback, 0)
    $l.Start(); $p = ($l.LocalEndpoint).Port; $l.Stop(); return $p
}

$RunId = [System.Guid]::NewGuid().ToString("N").Substring(0, 8)
$TempRoot = Join-Path ([System.IO.Path]::GetTempPath()) "upow-desk-smoke-$RunId"
$FixtureDir = Join-Path $TempRoot "fixture-peer"
$DesktopDataDir = Join-Path $TempRoot "desktop-data"
$LogDir = Join-Path $TempRoot "logs"
New-Item -ItemType Directory -Force -Path $FixtureDir, $DesktopDataDir, $LogDir | Out-Null

$FixtureP2P = Get-FreeLoopbackPort
$FixtureApi = Get-FreeLoopbackPort
$Owned = @()

try {
    # 1. Prepare a separate fixture peer node with 5 mined blocks (simulates configured devnet peer).
    $PassFile = Join-Path $TempRoot "fixture.pass"
    [System.IO.File]::WriteAllText($PassFile, "fixture-pass-$RunId")
    $FixtureWallet = Join-Path $TempRoot "fixture.wallet.json"
    & $Cli wallet new --network devnet --wallet-file $FixtureWallet --passphrase-file $PassFile | Out-Null
    $FixtureOwner = ((& $Cli wallet address --wallet-file $FixtureWallet) | Where-Object { $_ -like "owner=*" }).Substring(6)

    & $Cli init --data-dir $FixtureDir --profile low1g --owner-index | Out-Null
    & $Cli mine-local --data-dir $FixtureDir --blocks 5 --miner-owner $FixtureOwner | Out-Null

    $FixtureProc = Start-Process -FilePath $Cli -ArgumentList @(
        "node","run","--data-dir",$FixtureDir,"--listen","127.0.0.1:$FixtureP2P","--api","127.0.0.1:$FixtureApi","--archive"
    ) -RedirectStandardOutput (Join-Path $LogDir "fixture.out.log") -RedirectStandardError (Join-Path $LogDir "fixture.err.log") -PassThru -WindowStyle Hidden
    $Owned += $FixtureProc

    Start-Sleep -Milliseconds 1000
    $fixSt = Invoke-RestMethod -Uri "http://127.0.0.1:$FixtureApi/v1/status"
    $fixTipId = $fixSt.active_tip.id
    $fixHeight = [int]$fixSt.active_tip.height
    if ($fixHeight -lt 5) { throw "Fixture peer expected height >= 5, got $fixHeight" }
    Write-Host ("FIXTURE_READY p2p=127.0.0.1:{0} height={1} tip={2}" -f $FixtureP2P, $fixHeight, $fixTipId.Substring(0, 12))

    # 2. Launch packaged Windows x64 Tauri desktop app on a CLEAN data dir with NO manual node prep!
    $env:UPOW_DESKTOP_DATA_DIR = $DesktopDataDir
    $env:UPOW_DEVNET_PEERS = "127.0.0.1:$FixtureP2P"

    $UiProc = Start-Process -FilePath $DesktopExe -PassThru -WindowStyle Hidden
    $Owned += $UiProc

    $rtPath = Join-Path $DesktopDataDir "runtime.json"
    $walletPath = Join-Path $DesktopDataDir "wallets\default.wallet.json"
    $synced = $false
    $rt = $null
    for ($i = 0; $i -lt 60; $i++) {
        Start-Sleep -Milliseconds 500
        if ($UiProc.HasExited) { throw "Desktop executable exited prematurely (code=$($UiProc.ExitCode))" }
        if ((Test-Path $rtPath) -and (Test-Path $walletPath)) {
            $rt = Get-Content $rtPath -Raw | ConvertFrom-Json
            try {
                $st = Invoke-RestMethod -Uri ("http://" + $rt.api_addr + "/v1/status") -TimeoutSec 2
                if ([int]$st.active_tip.height -ge 5 -and $st.active_tip.id -eq $fixTipId) {
                    $synced = $true
                    break
                }
            } catch {}
        }
    }
    if (-not $synced) { throw "Desktop auto-started node did not sync to fixture height $fixHeight in time" }

    $walletMeta = Get-Content $walletPath -Raw | ConvertFrom-Json
    $addr1 = $walletMeta.address
    $nodePid1 = [int]$rt.node_pid
    $minerPid1 = [int]$rt.miner_pid
    $apiAddr1 = $rt.api_addr
    $ctrlEp1 = $rt.miner_ctrl_endpoint
    $ctrlTok1 = $rt.miner_ctrl_token_file

    # 3. Verify miner auto-started strictly IDLE (zero CPU hashing without user opt-in!)
    $mSt = (& $Cli miner status --control-ipc $ctrlEp1 --control-ipc-token-file $ctrlTok1) | ConvertFrom-Json
    if ($mSt.state -ne "idle" -or [uint64]$mSt.attempts_total -ne 0) {
        throw "Auto-started miner must be idle with 0 attempts, got state=$($mSt.state) attempts=$($mSt.attempts_total)"
    }
    Write-Host ("FIRST_LAUNCH_OK node_pid={0} miner_pid={1} miner_state={2} wallet={3} synced_height={4}" -f $nodePid1, $minerPid1, $mSt.state, $addr1, $fixHeight)

    # 4. Close desktop UI -> detached node & miner MUST stay alive!
    Stop-Process -Id $UiProc.Id -Force
    $UiProc.WaitForExit()
    Start-Sleep -Milliseconds 700
    $nProc = Get-Process -Id $nodePid1 -ErrorAction Stop
    $mProc = Get-Process -Id $minerPid1 -ErrorAction Stop
    Write-Host ("SURVIVED_UI_CLOSE node_pid={0} miner_pid={1}" -f $nProc.Id, $mProc.Id)

    # 5. Reopen desktop UI -> MUST re-attach to SAME node PID, SAME miner PID, SAME wallet address!
    $UiProc2 = Start-Process -FilePath $DesktopExe -PassThru -WindowStyle Hidden
    $Owned += $UiProc2
    Start-Sleep -Seconds 4
    if ($UiProc2.HasExited) { throw "Reopened desktop exited prematurely (code=$($UiProc2.ExitCode))" }
    $rt2 = Get-Content $rtPath -Raw | ConvertFrom-Json
    $walletMeta2 = Get-Content $walletPath -Raw | ConvertFrom-Json
    if ([int]$rt2.node_pid -ne $nodePid1 -or [int]$rt2.miner_pid -ne $minerPid1 -or $walletMeta2.address -ne $addr1) {
        throw "Reattach mismatch: pid=($($rt2.node_pid)/$nodePid1) miner=($($rt2.miner_pid)/$minerPid1) addr=($($walletMeta2.address)/$addr1)"
    }
    Write-Host ("REATTACH_OK same_node_pid={0} same_miner_pid={1} same_wallet={2} api={3}" -f $nodePid1, $minerPid1, $addr1, $apiAddr1)
    Write-Host "DESKTOP_SMOKE_PASS=true"

} finally {
    Remove-Item Env:UPOW_DESKTOP_DATA_DIR -ErrorAction SilentlyContinue
    Remove-Item Env:UPOW_DEVNET_PEERS -ErrorAction SilentlyContinue
    if (Test-Path (Join-Path $DesktopDataDir "runtime.json")) {
        try {
            $rtEnd = Get-Content (Join-Path $DesktopDataDir "runtime.json") -Raw | ConvertFrom-Json
            foreach ($child in @($rtEnd.miner_pid, $rtEnd.node_pid)) {
                if (-not $child) { continue }
                $process = Get-CimInstance Win32_Process -Filter "ProcessId = $([int]$child)"
                if ($process.ExecutablePath -eq $SidecarBesideDesktop -and $process.CommandLine.Contains($DesktopDataDir)) {
                    Stop-Process -Id $child -Force -ErrorAction SilentlyContinue
                }
            }
        } catch {}
    }
    foreach ($p in $Owned) {
        if ($p -and -not $p.HasExited) {
            Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
        }
    }
    Start-Sleep -Milliseconds 300
    if (-not $KeepArtifacts -and (Test-Path $TempRoot)) {
        $actual = (Resolve-Path -LiteralPath $TempRoot).Path
        $expected = [IO.Path]::GetFullPath((Join-Path ([IO.Path]::GetTempPath()) "upow-desk-smoke-$RunId"))
        if ($actual -eq $expected -and -not (Get-Item -LiteralPath $actual).LinkType) {
            Remove-Item -LiteralPath $actual -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
}
