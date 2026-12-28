param(
    [string]$OutJson = "target/reports/phase-8-8/pruning-real-525.json",
    [string]$CliPath = "target/release/upow-cli.exe",
    [string]$BlocksFixtureDir = ""
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$Cli = if ([System.IO.Path]::IsPathRooted($CliPath)) { $CliPath } else { Join-Path $RepoRoot $CliPath }
if (-not (Test-Path $Cli -PathType Leaf)) {
    throw "Missing upow-cli binary at $Cli"
}
$OutAbs = if ([System.IO.Path]::IsPathRooted($OutJson)) { $OutJson } else { Join-Path $RepoRoot $OutJson }
New-Item -ItemType Directory -Force -Path (Split-Path -Parent $OutAbs) | Out-Null

$Tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("upow-prune525-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
New-Item -ItemType Directory -Force -Path $Tmp | Out-Null
$ArchProc = $null
$PruneProc = $null

function Get-HttpJson([string]$Url) {
    $resp = Invoke-WebRequest -UseBasicParsing -Uri $Url -TimeoutSec 10
    return @{ status = [int]$resp.StatusCode; json = ($resp.Content | ConvertFrom-Json); raw = $resp.Content }
}

function Get-HttpStatusOnly([string]$Url) {
    try {
        $resp = Invoke-WebRequest -UseBasicParsing -Uri $Url -TimeoutSec 10
        return [int]$resp.StatusCode
    } catch {
        if ($_.Exception.Response) {
            return [int]$_.Exception.Response.StatusCode.value__
        }
        throw
    }
}

function Wait-ApiReady([string]$ApiAddr, [int]$MaxTries = 60) {
    for ($i = 0; $i -lt $MaxTries; $i++) {
        try {
            $r = Invoke-WebRequest -UseBasicParsing -Uri "http://$ApiAddr/readyz" -TimeoutSec 2
            if ($r.StatusCode -eq 200) { return }
        } catch {}
        Start-Sleep -Milliseconds 300
    }
    throw "API $ApiAddr did not become ready"
}

function Wait-Height([string]$ApiAddr, [int64]$Target, [int]$MaxTries = 240) {
    for ($i = 0; $i -lt $MaxTries; $i++) {
        try {
            $r = Get-HttpJson "http://$ApiAddr/v1/status"
            if ([int64]$r.json.active_tip.height -ge $Target) { return $r.json }
        } catch {}
        Start-Sleep -Milliseconds 500
    }
    throw "Node $ApiAddr did not reach height $Target"
}

function Parse-Kv([string[]]$Lines) {
    $h = @{}
    foreach ($line in $Lines) {
        if ($line -match "^([a-z0-9_]+)=(.*)$") {
            $h[$matches[1]] = $matches[2].Trim()
        }
    }
    return $h
}

function Get-DiskFreeBytes([string]$PathStr) {
    $driveName = ([System.IO.Path]::GetPathRoot((Resolve-Path $PathStr).Path)).TrimEnd("\")
    $vol = Get-CimInstance Win32_LogicalDisk -Filter "DeviceID='$driveName'"
    if ($vol -and $vol.FreeSpace -ne $null) { return [int64]$vol.FreeSpace }
    return -1
}

try {
    $passFile = Join-Path $Tmp "pass.txt"
    "prune-525-pass" | Set-Content -Path $passFile -NoNewline -Encoding UTF8
    $walletFile = Join-Path $Tmp "miner.wallet.json"
    & $Cli wallet new --network devnet --wallet-file $walletFile --passphrase-file $passFile | Out-Null
    $owner = (& $Cli wallet address --wallet-file $walletFile | Select-String "^owner=(.+)$").Matches[0].Groups[1].Value.Trim()

    $fixtureDir = if ($BlocksFixtureDir -and (Test-Path $BlocksFixtureDir)) {
        (Resolve-Path $BlocksFixtureDir).Path
    } else {
        $genDir = Join-Path $Tmp "gen"
        $blkDir = Join-Path $Tmp "blocks"
        New-Item -ItemType Directory -Force -Path $blkDir | Out-Null
        & $Cli init --data-dir $genDir --profile low1g | Out-Null
        Write-Host "Mining 525 real PoW blocks (fixture)..."
        $t0 = Get-Date
        & $Cli mine-local --data-dir $genDir --blocks 525 --miner-owner $owner --save-blocks-dir $blkDir | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "mine-local 525 failed" }
        Write-Host ("Mined 525 blocks in {0:F1}s" -f ((Get-Date) - $t0).TotalSeconds)
        $blkDir
    }

    $allBlocks = @(Get-ChildItem -Path $fixtureDir -Filter "*.blk" | Sort-Object Name)
    if ($allBlocks.Count -lt 525) {
        throw "Expected >= 525 .blk files in $fixtureDir, found $($allBlocks.Count)"
    }

    $archDir = Join-Path $Tmp "archive"
    $pruneDir = Join-Path $Tmp "pruned"
    & $Cli init --data-dir $archDir --profile low1g | Out-Null
    & $Cli init --data-dir $pruneDir --profile low1g | Out-Null

    # Stage replay in 3 batches past 512 so pruned_below_height advances multiple times!
    $stage1Dir = Join-Path $Tmp "s1"
    $stage2Dir = Join-Path $Tmp "s2"
    $stage3Dir = Join-Path $Tmp "s3"
    New-Item -ItemType Directory -Force -Path $stage1Dir, $stage2Dir, $stage3Dir | Out-Null
    $allBlocks[0..512] | ForEach-Object { Copy-Item -Force $_.FullName (Join-Path $stage1Dir $_.Name) }   # 513 blocks (h=1..513)
    $allBlocks[513..517] | ForEach-Object { Copy-Item -Force $_.FullName (Join-Path $stage2Dir $_.Name) } # +5 = 518
    $allBlocks[518..524] | ForEach-Object { Copy-Item -Force $_.FullName (Join-Path $stage3Dir $_.Name) } # +7 = 525

    $stages = @()
    foreach ($st in @(
        @{ name = "h513"; dir = $stage1Dir; expected_height = 513; expected_pruned_below = 1 },
        @{ name = "h518"; dir = $stage2Dir; expected_height = 518; expected_pruned_below = 6 },
        @{ name = "h525"; dir = $stage3Dir; expected_height = 525; expected_pruned_below = 13 }
    )) {
        & $Cli replay --data-dir $archDir --blocks-dir $st.dir | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "archive replay $($st.name) failed" }
        & $Cli replay --data-dir $pruneDir --blocks-dir $st.dir | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "pruned replay $($st.name) failed" }
        & $Cli prune --data-dir $pruneDir --keep 512 | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "prune $($st.name) failed" }

        $pStats = Parse-Kv (& $Cli status --data-dir $pruneDir)
        $aStats = Parse-Kv (& $Cli status --data-dir $archDir)
        if ([int64]$pStats.pruned_below_height -ne $st.expected_pruned_below) {
            throw "Stage $($st.name): expected pruned_below_height=$($st.expected_pruned_below), got $($pStats.pruned_below_height)"
        }
        if ($pStats.active_tip_id -ne $aStats.active_tip_id -or $pStats.state_fingerprint -ne $aStats.state_fingerprint -or $pStats.active_work_hex -ne $aStats.active_work_hex) {
            throw "Stage $($st.name): archive/pruned consensus state divergence!"
        }
        $stages += [ordered]@{
            stage = $st.name
            active_height = [int64]$pStats.active_height
            pruned_below_height = [int64]$pStats.pruned_below_height
            pruned_block_count = [int64]$pStats.pruned_block_count
            undo_count = [int64]$pStats.undo_count
            db_file_bytes = [int64]$pStats.db_file_bytes
            wal_file_bytes = [int64]$pStats.wal_file_bytes
            reusable_bytes = [int64]$pStats.reusable_bytes
            allocated_bytes = [int64]$pStats.allocated_bytes
            state_fingerprint = $pStats.state_fingerprint
            matches_archive = $true
        }
    }

    # Start both live nodes (archive vs --prune-horizon 512) and check HTTP 410 vs 200 API semantics
    $archP2p = "127.0.0.1:47101"; $archApi = "127.0.0.1:47201"
    $pruneP2p = "127.0.0.1:47102"; $pruneApi = "127.0.0.1:47202"
    $ArchProc = Start-Process -FilePath $Cli -ArgumentList @("node","run","--data-dir",$archDir,"--listen",$archP2p,"--api",$archApi,"--archive") -PassThru -WindowStyle Hidden
    $PruneProc = Start-Process -FilePath $Cli -ArgumentList @("node","run","--data-dir",$pruneDir,"--listen",$pruneP2p,"--api",$pruneApi,"--prune-horizon","512") -PassThru -WindowStyle Hidden
    Wait-ApiReady $archApi
    Wait-ApiReady $pruneApi

    $h1 = (Get-HttpJson "http://$pruneApi/v1/headers/1").json
    $h13 = (Get-HttpJson "http://$pruneApi/v1/headers/13").json
    $h14 = (Get-HttpJson "http://$pruneApi/v1/headers/14").json
    $h525 = (Get-HttpJson "http://$pruneApi/v1/headers/525").json

    $apiChecks = [ordered]@{
        pruned_h1_meta_status = Get-HttpStatusOnly "http://$pruneApi/v1/blocks/$($h1.block_id)"
        pruned_h1_raw_status  = Get-HttpStatusOnly "http://$pruneApi/v1/blocks/$($h1.block_id)/raw"
        pruned_h13_meta_status = Get-HttpStatusOnly "http://$pruneApi/v1/blocks/$($h13.block_id)"
        pruned_h13_raw_status  = Get-HttpStatusOnly "http://$pruneApi/v1/blocks/$($h13.block_id)/raw"
        retained_h14_meta_status = Get-HttpStatusOnly "http://$pruneApi/v1/blocks/$($h14.block_id)"
        retained_h14_raw_status  = Get-HttpStatusOnly "http://$pruneApi/v1/blocks/$($h14.block_id)/raw"
        retained_h525_meta_status = Get-HttpStatusOnly "http://$pruneApi/v1/blocks/$($h525.block_id)"
        archive_h1_raw_status  = Get-HttpStatusOnly "http://$archApi/v1/blocks/$($h1.block_id)/raw"
        pruned_tx_history_unavailable_status = (Get-HttpJson "http://$pruneApi/v1/tx/$('0' * 96)/status?since_height=1").json.status
    }
    if ($apiChecks.pruned_h1_meta_status -ne 410 -or $apiChecks.pruned_h1_raw_status -ne 410 -or $apiChecks.pruned_h13_raw_status -ne 410) {
        throw "Expected HTTP 410 on pruned blocks: $($apiChecks | ConvertTo-Json -Compress)"
    }
    if ($apiChecks.retained_h14_raw_status -ne 200 -or $apiChecks.retained_h525_meta_status -ne 200 -or $apiChecks.archive_h1_raw_status -ne 200) {
        throw "Expected HTTP 200 on retained/archive blocks: $($apiChecks | ConvertTo-Json -Compress)"
    }
    if ($apiChecks.pruned_tx_history_unavailable_status -ne "history_unavailable") {
        throw "Expected history_unavailable for since_height=1 on pruned node, got $($apiChecks.pruned_tx_history_unavailable_status)"
    }

    $storageBeforeRestart = (Get-HttpJson "http://$pruneApi/v1/storage/status").json
    $archStorage = (Get-HttpJson "http://$archApi/v1/storage/status").json

    # Restart pruned node and verify pruning boundary + consensus parity survive restart
    Stop-Process -Id $PruneProc.Id -Force
    $PruneProc.WaitForExit()
    Start-Sleep -Milliseconds 300
    $PruneProc = Start-Process -FilePath $Cli -ArgumentList @("node","run","--data-dir",$pruneDir,"--listen",$pruneP2p,"--api",$pruneApi,"--prune-horizon","512") -PassThru -WindowStyle Hidden
    Wait-ApiReady $pruneApi
    $storageAfterRestart = (Get-HttpJson "http://$pruneApi/v1/storage/status").json
    if ($storageAfterRestart.pruned_below_height -ne 13 -or $storageAfterRestart.active_tip_id -ne $storageBeforeRestart.active_tip_id) {
        throw "Pruned boundary or tip changed after restart!"
    }

    # Backup + restore check (default quarantine vs explicit --trust-local-sha3) on isolated dirs
    Stop-Process -Id $PruneProc.Id -Force; $PruneProc.WaitForExit(); $PruneProc = $null
    Stop-Process -Id $ArchProc.Id -Force; $ArchProc.WaitForExit(); $ArchProc = $null
    Start-Sleep -Milliseconds 300

    $bakDir = Join-Path $Tmp "bak"
    & $Cli backup create --data-dir $archDir --out $bakDir | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "backup create failed" }
    $bakMf = Get-Content (Join-Path $bakDir "backup.manifest.json") -Raw | ConvertFrom-Json
    # Compute SHA3-384 of backup.db (matches backup restore --trust-local-sha3 and manifest.db_sha3_384_hex)
    $dbSha3 = (python -c "import hashlib,sys; print(hashlib.sha3_384(open(sys.argv[1],'rb').read()).hexdigest())" (Join-Path $bakDir "backup.db")).Trim()
    if ($dbSha3 -ne $bakMf.db_sha3_384_hex) {
        throw "backup.db SHA3-384 mismatch vs backup.manifest.json!"
    }

    $quarDir = Join-Path $Tmp "restore-quar"
    & $Cli backup restore --data-dir $quarDir --in $bakDir | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "default quarantine restore failed" }
    $quarStats = Parse-Kv (& $Cli status --data-dir $quarDir)

    $trustDir = Join-Path $Tmp "restore-trust"
    & $Cli backup restore --data-dir $trustDir --in $bakDir --trust-local-sha3 $dbSha3 | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "trusted restore failed" }
    $trustStats = Parse-Kv (& $Cli status --data-dir $trustDir)
    $archFinal = Parse-Kv (& $Cli status --data-dir $archDir)
    $pruneFinal = Parse-Kv (& $Cli status --data-dir $pruneDir)

    if ($quarStats.validation_origin -ne "quarantined") {
        throw "Default backup restore did not quarantine! got=$($quarStats.validation_origin)"
    }
    if ($trustStats.validation_origin -ne "locally_trusted_backup" -or $trustStats.state_fingerprint -ne $archFinal.state_fingerprint) {
        throw "Trusted restore origin or fingerprint mismatch!"
    }

    $report = [ordered]@{
        recorded_at_utc = (Get-Date).ToUniversalTime().ToString("o")
        platform = "windows-x86_64 (Linux execution remains BLOCKED on this host)"
        profile = "UPOW-DEVNET-0.8-A"
        mode = "fixture_replay_plus_live_node_api"
        block_count = 525
        prune_horizon = 512
        stages = $stages
        api_checks = $apiChecks
        archive_final = [ordered]@{
            active_height = [int64]$archFinal.active_height
            active_tip_id = $archFinal.active_tip_id
            active_work_hex = $archFinal.active_work_hex
            total_minted = $archFinal.total_minted
            total_burned = $archFinal.total_burned
            state_fingerprint = $archFinal.state_fingerprint
            db_file_bytes = [int64]$archStorage.db_file_bytes
            wal_file_bytes = [int64]$archStorage.wal_file_bytes
            shm_file_bytes = [int64]$archStorage.shm_file_bytes
            spool_bytes = [int64]$archStorage.spool_bytes
            freelist_count = [int64]$archStorage.freelist_count
            allocated_bytes = [int64]$archStorage.allocated_bytes
            reusable_bytes = [int64]$archStorage.reusable_bytes
            block_count = [int64]$archStorage.block_count
            pruned_block_count = [int64]$archStorage.pruned_block_count
            undo_count = [int64]$archStorage.undo_count
        }
        pruned_final = [ordered]@{
            active_height = [int64]$pruneFinal.active_height
            active_tip_id = $pruneFinal.active_tip_id
            active_work_hex = $pruneFinal.active_work_hex
            total_minted = $pruneFinal.total_minted
            total_burned = $pruneFinal.total_burned
            state_fingerprint = $pruneFinal.state_fingerprint
            pruned_below_height = [int64]$storageAfterRestart.pruned_below_height
            db_file_bytes = [int64]$storageAfterRestart.db_file_bytes
            wal_file_bytes = [int64]$storageAfterRestart.wal_file_bytes
            shm_file_bytes = [int64]$storageAfterRestart.shm_file_bytes
            spool_bytes = [int64]$storageAfterRestart.spool_bytes
            freelist_count = [int64]$storageAfterRestart.freelist_count
            allocated_bytes = [int64]$storageAfterRestart.allocated_bytes
            reusable_bytes = [int64]$storageAfterRestart.reusable_bytes
            block_count = [int64]$storageAfterRestart.block_count
            pruned_block_count = [int64]$storageAfterRestart.pruned_block_count
            undo_count = [int64]$storageAfterRestart.undo_count
            prune_error_count = [int64]$storageAfterRestart.prune_error_count
            last_prune_error = $storageAfterRestart.last_prune_error
        }
        backup_restore = [ordered]@{
            db_sha3_384 = $dbSha3
            default_restore_origin = $quarStats.validation_origin
            trusted_restore_origin = $trustStats.validation_origin
            trusted_fingerprint_matches_archive = ($trustStats.state_fingerprint -eq $archFinal.state_fingerprint)
        }
        os_volume_free_bytes = Get-DiskFreeBytes $Tmp
        archive_pruned_parity = (
            ($archFinal.active_tip_id -eq $pruneFinal.active_tip_id) -and
            ($archFinal.active_work_hex -eq $pruneFinal.active_work_hex) -and
            ($archFinal.total_minted -eq $pruneFinal.total_minted) -and
            ($archFinal.total_burned -eq $pruneFinal.total_burned) -and
            ($archFinal.state_fingerprint -eq $pruneFinal.state_fingerprint)
        )
    }

    $report | ConvertTo-Json -Depth 6 | Set-Content -Path $OutAbs -Encoding UTF8
    Write-Host ("PRUNING_525_PASS=true parity={0} pruned_below={1} out={2}" -f $report.archive_pruned_parity, $report.pruned_final.pruned_below_height, $OutAbs)
} finally {
    if ($PruneProc -and -not $PruneProc.HasExited) { Stop-Process -Id $PruneProc.Id -Force -ErrorAction SilentlyContinue }
    if ($ArchProc -and -not $ArchProc.HasExited) { Stop-Process -Id $ArchProc.Id -Force -ErrorAction SilentlyContinue }
    Remove-Item -Recurse -Force $Tmp -ErrorAction SilentlyContinue
}
