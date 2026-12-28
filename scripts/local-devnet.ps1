param(
    [switch]$KeepArtifacts,
    [int]$Blocks = 105
)

$ErrorActionPreference = "Stop"
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$Cli = Join-Path $RepoRoot "target\release\upow-cli.exe"
if (-not (Test-Path $Cli)) {
    Write-Host "Building upow-cli (release --locked)..."
    Push-Location $RepoRoot
    cargo build --release --bin upow-cli --locked
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    Pop-Location
}

function Get-FreeLoopbackPort {
    $listener = New-Object System.Net.Sockets.TcpListener([System.Net.IPAddress]::Loopback, 0)
    $listener.Start()
    $port = ($listener.LocalEndpoint).Port
    $listener.Stop()
    return $port
}

$RunId = [System.Guid]::NewGuid().ToString("N").Substring(0, 8)
$TempRoot = Join-Path ([System.IO.Path]::GetTempPath()) "upow-devnet-$RunId"
New-Item -ItemType Directory -Path $TempRoot | Out-Null
$DirA = Join-Path $TempRoot "node-a"
$DirB = Join-Path $TempRoot "node-b"
$DirC = Join-Path $TempRoot "node-c"
$WalletDir = Join-Path $TempRoot "wallets"
$LogDir = Join-Path $TempRoot "logs"
New-Item -ItemType Directory -Path $DirA, $DirB, $DirC, $WalletDir, $LogDir | Out-Null

$P2PA = Get-FreeLoopbackPort; $ApiA = Get-FreeLoopbackPort
$P2PB = Get-FreeLoopbackPort; $ApiB = Get-FreeLoopbackPort
$P2PC = Get-FreeLoopbackPort; $ApiC = Get-FreeLoopbackPort
$ClockUnix = 1760000000 + ($Blocks * 120) + 3600

$TokenFile = Join-Path $TempRoot "api-token.txt"
$PassFile = Join-Path $TempRoot "wallet-pass.txt"
$RandBytes = New-Object byte[] 24
[System.Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($RandBytes)
$ApiToken = [System.BitConverter]::ToString($RandBytes).Replace("-", "").ToLowerInvariant()
[System.IO.File]::WriteAllText($TokenFile, $ApiToken)
[System.IO.File]::WriteAllText($PassFile, "devnet-ephemeral-passphrase-$RunId")

$OwnedProcs = @()
try {
    Write-Host "=== U-PoW Local Multi-Process Devnet (run=$RunId, blocks=$Blocks) ==="
    Write-Host "TempRoot=$TempRoot"

    # Create encrypted Alice & Bob wallets (passphrase strictly via --passphrase-file)
    $AliceW = Join-Path $WalletDir "alice.wallet.json"
    $BobW = Join-Path $WalletDir "bob.wallet.json"
    & $Cli wallet new --network devnet --wallet-file $AliceW --passphrase-file $PassFile | Write-Host
    if ($LASTEXITCODE -ne 0) { throw "wallet new alice failed" }
    & $Cli wallet new --network devnet --wallet-file $BobW --passphrase-file $PassFile | Write-Host
    if ($LASTEXITCODE -ne 0) { throw "wallet new bob failed" }

    $AliceOwner = ((& $Cli wallet address --wallet-file $AliceW) | Where-Object { $_ -like "owner=*" }).Substring(6)
    $BobAddr = ((& $Cli wallet address --wallet-file $BobW) | Where-Object { $_ -like "address=*" }).Substring(8)

    # Init Node A (archive + owner index) and mine real 128 MiB blocks
    & $Cli init --data-dir $DirA --profile low1g --owner-index | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "init A failed" }
    $MineSw = [System.Diagnostics.Stopwatch]::StartNew()
    & $Cli mine-local --data-dir $DirA --blocks $Blocks --miner-owner $AliceOwner | Out-Null
    $MineSw.Stop()
    if ($LASTEXITCODE -ne 0) { throw "mine-local failed" }
    Write-Host ("Mined {0} real 128 MiB blocks on Node A in {1:N2}s" -f $Blocks, $MineSw.Elapsed.TotalSeconds)

    # Init B (pruned, owner index ON) and C (pruned, owner index OFF)
    & $Cli init --data-dir $DirB --profile low1g --owner-index | Out-Null
    & $Cli init --data-dir $DirC --profile low1g | Out-Null

    function Start-Node($Name, $ArgsList) {
        $OutLog = Join-Path $LogDir "$Name.out.log"
        $ErrLog = Join-Path $LogDir "$Name.err.log"
        $p = Start-Process -FilePath $Cli -ArgumentList $ArgsList -RedirectStandardOutput $OutLog -RedirectStandardError $ErrLog -PassThru -WindowStyle Hidden
        $script:OwnedProcs += $p
        return $p
    }

    $ProcA = Start-Node "a" @("node","run","--data-dir",$DirA,"--listen","127.0.0.1:$P2PA","--api","127.0.0.1:$ApiA","--archive","--clock-unix","$ClockUnix")
    Start-Sleep -Milliseconds 600
    $ProcB = Start-Node "b" @("node","run","--data-dir",$DirB,"--listen","127.0.0.1:$P2PB","--api","127.0.0.1:$ApiB","--prune-horizon","512","--peer","127.0.0.1:$P2PA","--bearer-token-file",$TokenFile,"--clock-unix","$ClockUnix")
    $ProcC = Start-Node "c" @("node","run","--data-dir",$DirC,"--listen","127.0.0.1:$P2PC","--api","127.0.0.1:$ApiC","--prune-horizon","512","--no-owner-index","--peer","127.0.0.1:$P2PB","--clock-unix","$ClockUnix")

    Write-Host ("Started PIDs: A={0} (p2p={1},api={2}) B={3} (p2p={4},api={5}) C={6} (p2p={7},api={8})" -f $ProcA.Id,$P2PA,$ApiA,$ProcB.Id,$P2PB,$ApiB,$ProcC.Id,$P2PC,$ApiC)

    # Wait for B & C to complete real P2P Noise_XX IBD to $Blocks
    $SyncSw = [System.Diagnostics.Stopwatch]::StartNew()
    $Deadline = (Get-Date).AddSeconds(240)
    while ($true) {
        try {
            $sB = Invoke-RestMethod -Uri "http://127.0.0.1:$ApiB/v1/status" -TimeoutSec 3
            $sC = Invoke-RestMethod -Uri "http://127.0.0.1:$ApiC/v1/status" -TimeoutSec 3
            if ($sB.active_tip.height -ge $Blocks -and $sC.active_tip.height -ge $Blocks) { break }
        } catch {}
        if ((Get-Date) -gt $Deadline) { throw "Timed out waiting for B & C IBD to height $Blocks" }
        Start-Sleep -Milliseconds 300
    }
    $SyncSw.Stop()

    $tA = Invoke-RestMethod -Uri "http://127.0.0.1:$ApiA/v1/chain/tip"
    $tB = Invoke-RestMethod -Uri "http://127.0.0.1:$ApiB/v1/chain/tip"
    $tC = Invoke-RestMethod -Uri "http://127.0.0.1:$ApiC/v1/chain/tip"
    if ($tA.active_tip.id -ne $tB.active_tip.id -or $tA.active_tip.id -ne $tC.active_tip.id) {
        throw "Tip mismatch across A/B/C!"
    }
    Write-Host ("IBD_CONVERGED height={0} tip={1} minted={2} elapsed={3:N2}s" -f $tA.active_tip.height, $tA.active_tip.id.Substring(0,16), $tA.total_minted_atomic, $SyncSw.Elapsed.TotalSeconds)

    # Wallet balance + prepare + offline sign + authenticated submit to B
    & $Cli wallet balance --wallet-file $AliceW --api "127.0.0.1:$ApiB" | Write-Host
    $PlanFile = Join-Path $WalletDir "tx.plan.json"
    $SignedFile = Join-Path $WalletDir "tx.signed.json"
    & $Cli wallet prepare-transfer --wallet-file $AliceW --api "127.0.0.1:$ApiB" --to $BobAddr --amount 6 --fee 0.005 --burn 0.0025 --out-plan $PlanFile | Write-Host
    if ($LASTEXITCODE -ne 0) { throw "prepare-transfer failed" }
    & $Cli wallet sign --wallet-file $AliceW --plan $PlanFile --out-signed $SignedFile --passphrase-file $PassFile | Write-Host
    if ($LASTEXITCODE -ne 0) { throw "wallet sign failed" }
    $SubmitOut = & $Cli wallet submit --signed $SignedFile --api "127.0.0.1:$ApiB" --bearer-token-file $TokenFile
    if ($LASTEXITCODE -ne 0) { throw "wallet submit failed" }
    Write-Host "SUBMIT_OK=$SubmitOut"

    # Wait for mempool propagation to A and C
    $MpDeadline = (Get-Date).AddSeconds(15)
    while ($true) {
        $mA = Invoke-RestMethod -Uri "http://127.0.0.1:$ApiA/v1/mempool/status"
        $mC = Invoke-RestMethod -Uri "http://127.0.0.1:$ApiC/v1/mempool/status"
        if ($mA.tx_count -ge 1 -and $mC.tx_count -ge 1) { break }
        if ((Get-Date) -gt $MpDeadline) { throw "Mempool tx failed to propagate to A/C" }
        Start-Sleep -Milliseconds 150
    }
    Write-Host ("MEMPOOL_PROPAGATED A={0} B=1 C={1}" -f $mA.tx_count, $mC.tx_count)

    # Stop ONLY Node B child PID, restart B, verify clean durable recovery at $Blocks
    Stop-Process -Id $ProcB.Id -Force
    $ProcB.WaitForExit()
    Start-Sleep -Milliseconds 300
    $ProcB2 = Start-Node "b2" @("node","run","--data-dir",$DirB,"--listen","127.0.0.1:$P2PB","--api","127.0.0.1:$ApiB","--prune-horizon","512","--peer","127.0.0.1:$P2PA","--bearer-token-file",$TokenFile,"--clock-unix","$ClockUnix")
    $RDeadline = (Get-Date).AddSeconds(20)
    while ($true) {
        try {
            $tB2 = Invoke-RestMethod -Uri "http://127.0.0.1:$ApiB/v1/chain/tip" -TimeoutSec 2
            if ($tB2.active_tip.id -eq $tA.active_tip.id) { break }
        } catch {}
        if ((Get-Date) -gt $RDeadline) { throw "Node B restart failed to recover tip" }
        Start-Sleep -Milliseconds 200
    }
    Write-Host ("RESTART_RECOVERY_OK pid={0} height={1} tip={2}" -f $ProcB2.Id, $tB2.active_tip.height, $tB2.active_tip.id.Substring(0,16))

    # Print final JSON status summary
    Write-Host ("STATUS_A=" + (Invoke-RestMethod -Uri "http://127.0.0.1:$ApiA/v1/status" | ConvertTo-Json -Compress))
    Write-Host ("STATUS_B=" + (Invoke-RestMethod -Uri "http://127.0.0.1:$ApiB/v1/status" | ConvertTo-Json -Compress))
    Write-Host ("STATUS_C=" + (Invoke-RestMethod -Uri "http://127.0.0.1:$ApiC/v1/status" | ConvertTo-Json -Compress))
    Write-Host "LOCAL_DEVNET_PASS=true"
} finally {
    foreach ($p in $OwnedProcs) {
        if ($p -and -not $p.HasExited) {
            Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
        }
    }
    Start-Sleep -Milliseconds 250
    if (-not $KeepArtifacts -and (Test-Path $TempRoot)) {
        Remove-Item -Path $TempRoot -Recurse -Force -ErrorAction SilentlyContinue
    } elseif ($KeepArtifacts) {
        Write-Host "Kept artifacts at $TempRoot"
    }
}
