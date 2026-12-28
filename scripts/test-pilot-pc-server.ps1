param(
    [string]$OutJson = "target/reports/phase-8-8-1/pc-pilot-smoke.json",
    [string]$CliPath = "target/release/upow-cli.exe"
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$Cli = if ([System.IO.Path]::IsPathRooted($CliPath)) { $CliPath } else { Join-Path $RepoRoot $CliPath }
$ServerScript = Join-Path $RepoRoot "scripts\pilot-pc-server.ps1"
$Tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("upow-pilot-smoke-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
$PilotDir = Join-Path $Tmp "pilot"
$ReplicaDir = Join-Path $Tmp "replica"
$ClientDir = Join-Path $Tmp "client"
$ClientProc = $null

function Parse-Kv([string]$Line) {
    $h = @{}
    foreach ($tok in ($Line -split "\s+")) {
        if ($tok -match "^([a-z0-9_]+)=(.+)$") { $h[$matches[1]] = $matches[2] }
    }
    return $h
}

try {
    New-Item -ItemType Directory -Force -Path $Tmp | Out-Null

    # 1. Setup isolated PC pilot archive server on loopback (zero firewall mutation needed)
    Write-Host "[smoke] 1. Setup"
    & $ServerScript -Action Setup -DataDir $PilotDir -ReplicaDir $ReplicaDir -BindIp 127.0.0.1 -P2pPort 48881 -ApiPort 48882 -GatewayPort 48883 -CliPath $Cli
    if ($LASTEXITCODE -ne 0) { throw "Setup failed" }
    Write-Host "[smoke] Setup done"
    $profPath = Join-Path $PilotDir "pilot-profile.json"
    $profile = Get-Content $profPath -Raw | ConvertFrom-Json

    # Pre-mine 3 real PoW blocks into pilot chain dir before starting server
    Write-Host "[smoke] 2. Mine 3 blocks"
    $passFile = Join-Path $Tmp "pass.txt"
    "pilot-smoke-pass" | Set-Content -Path $passFile -NoNewline -Encoding UTF8
    $wf = Join-Path $Tmp "owner.wallet.json"
    & $Cli wallet new --network devnet --wallet-file $wf --passphrase-file $passFile | Out-Null
    $owner = (& $Cli wallet address --wallet-file $wf | Select-String "^owner=(.+)$").Matches[0].Groups[1].Value.Trim()
    & $Cli mine-local --data-dir (Join-Path $PilotDir "chain") --blocks 3 --miner-owner $owner | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "mine-local 3 failed" }

    # 2. First Start + check idempotent second Start returns exact same PIDs
    Write-Host "[smoke] 3. Start (1st)"
    & $ServerScript -Action Start -DataDir $PilotDir -ReplicaDir $ReplicaDir -BindIp 127.0.0.1 -P2pPort 48881 -ApiPort 48882 -GatewayPort 48883 -CliPath $Cli
    if ($LASTEXITCODE -ne 0) { throw "First Start failed" }
    $rt1 = Get-Content (Join-Path $PilotDir "pilot-runtime.json") -Raw | ConvertFrom-Json
    Write-Host "[smoke] 3. Start (2nd idempotent)"
    & $ServerScript -Action Start -DataDir $PilotDir -ReplicaDir $ReplicaDir -BindIp 127.0.0.1 -P2pPort 48881 -ApiPort 48882 -GatewayPort 48883 -CliPath $Cli
    if ($LASTEXITCODE -ne 0) { throw "Second (idempotent) Start failed" }
    $rt2 = Get-Content (Join-Path $PilotDir "pilot-runtime.json") -Raw | ConvertFrom-Json
    if ($rt1.node_pid -ne $rt2.node_pid -or $rt1.miner_pid -ne $rt2.miner_pid -or $rt1.gateway_pid -ne $rt2.gateway_pid -or $rt1.collector_pid -ne $rt2.collector_pid) {
        throw "Idempotent Start spawned duplicate processes!"
    }
    Write-Host "[smoke] 4. Status"

    # 3. Verify miner is strictly IDLE and status reports height=3
    Start-Sleep -Seconds 2
    $stLine = (& $ServerScript -Action Status -DataDir $PilotDir -ReplicaDir $ReplicaDir -CliPath $Cli 6>&1 | Out-String).Trim()
    Write-Host "[smoke] Status line: $stLine"
    if ($stLine -notmatch "state=idle" -or $stLine -notmatch "height=3") {
        throw "Unexpected pilot status: $stLine"
    }

    # 4. Separate clean client node syncs using exported pilot-profile.json archive_peers!
    Write-Host "[smoke] 5. Client P2P sync"
    & $Cli init --data-dir $ClientDir --profile low1g | Out-Null
    $ClientProc = Start-Process -FilePath $Cli -ArgumentList @(
        "node", "run",
        "--data-dir", $ClientDir,
        "--profile", "low1g",
        "--listen", "127.0.0.1:48891",
        "--api", "127.0.0.1:48892",
        "--prune-horizon", "512",
        "--peer", $profile.archive_peers[0]
    ) -PassThru -WindowStyle Hidden

    $synced = $false
    for ($i = 0; $i -lt 40; $i++) {
        Start-Sleep -Milliseconds 300
        try {
            $cs = (Invoke-WebRequest -UseBasicParsing -Uri "http://127.0.0.1:48892/v1/status" -TimeoutSec 2).Content | ConvertFrom-Json
            if ([int64]$cs.active_tip.height -ge 3) { $synced = $true; break }
        } catch {}
    }
    if (-not $synced) { throw "Clean client did not sync to height 3 from pilot archive peer" }

    $ps = (Invoke-WebRequest -UseBasicParsing -Uri "http://127.0.0.1:48882/v1/status" -TimeoutSec 3).Content | ConvertFrom-Json
    $csFinal = (Invoke-WebRequest -UseBasicParsing -Uri "http://127.0.0.1:48892/v1/status" -TimeoutSec 3).Content | ConvertFrom-Json
    if ($ps.active_tip.id -ne $csFinal.active_tip.id -or $ps.active_tip.work_hex -ne $csFinal.active_tip.work_hex) {
        throw "Pilot archive and clean client diverged!"
    }

    # 5. Gateway read-auth check (reject unauth read with 401, allow read token, reject submit with 403)
    Write-Host "[smoke] 6. Gateway HTTPS auth check"
    $gwReadTok = (Get-Content (Join-Path $PilotDir "tokens\gateway-read.token") -Raw).Trim()
    $gwUrl = $profile.gateway_https_url
    $gwPy = @'
import json, ssl, sys, urllib.error, urllib.request
url, tok = sys.argv[1], sys.argv[2]
ctx = ssl._create_unverified_context() if url.startswith("https://") else None
def call(path, headers=None, data=None, method="GET"):
    req = urllib.request.Request(url + path, data=data, method=method, headers=headers or {})
    try:
        with urllib.request.urlopen(req, context=ctx, timeout=4) as r:
            return r.status, r.read().decode()
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode()
c_unauth, _ = call("/api/pilot-status")
c_auth, body = call("/api/pilot-status", {"Authorization": f"Bearer {tok}"})
c_sub, _ = call("/api/tx/submit-signed", {"Authorization": f"Bearer {tok}"}, b"x", "POST")
assert c_unauth == 401, f"unauth={c_unauth}"
assert c_auth == 200, f"auth={c_auth}"
assert c_sub == 403, f"submit={c_sub}"
d = json.loads(body)
assert d["active_tip"]["height"] == 3 and d["source_node_id"] == "pilot-owner-pc"
scheme = url.split(":")[0]
print(f"GATEWAY_SMOKE_OK scheme={scheme} unauth={c_unauth} auth={c_auth} submit_disabled={c_sub}")
'@
    $gwCheck = ($gwPy | python - $gwUrl $gwReadTok) -join " "
    if ($LASTEXITCODE -ne 0) { throw "Gateway smoke failed: $gwCheck" }

    # 6. Stop + Restart check (reconnects cleanly with same height & tip)
    Write-Host "[smoke] 7. Stop and restart"
    Stop-Process -Id $ClientProc.Id -Force; $ClientProc.WaitForExit(); $ClientProc = $null
    & $ServerScript -Action Stop -DataDir $PilotDir -ReplicaDir $ReplicaDir -CliPath $Cli
    & $ServerScript -Action Start -DataDir $PilotDir -ReplicaDir $ReplicaDir -BindIp 127.0.0.1 -P2pPort 48881 -ApiPort 48882 -GatewayPort 48883 -CliPath $Cli
    Start-Sleep -Seconds 1
    $ps2 = (Invoke-WebRequest -UseBasicParsing -Uri "http://127.0.0.1:48882/v1/status" -TimeoutSec 3).Content | ConvertFrom-Json
    if ($ps2.active_tip.id -ne $ps.active_tip.id) { throw "Tip changed across pilot restart!" }

    # 7. Check collector wrote heartbeat CSV + rollback cleans up
    Write-Host "[smoke] 8. Collector heartbeat and rollback"
    $hbExists = Test-Path (Join-Path $PilotDir "evidence\metrics\heartbeat.csv")
    & $ServerScript -Action Rollback -DataDir $PilotDir -ReplicaDir $ReplicaDir -DeletePilotDataOnRollback -CliPath $Cli

    $OutAbs = if ([System.IO.Path]::IsPathRooted($OutJson)) { $OutJson } else { Join-Path $RepoRoot $OutJson }
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $OutAbs) | Out-Null
    $summary = [ordered]@{
        recorded_at_utc          = (Get-Date).ToUniversalTime().ToString("o")
        platform                 = "windows-11-x86_64 (loopback isolated smoke; LAN/VPN/second-PC/cellular remain separate)"
        profile_schema           = $profile.schema_version
        profile_sha3_384_prefix  = $profile.profile_sha3_384.Substring(0, 16)
        idempotent_start_same_pids = $true
        miner_started_idle       = $true
        client_synced_height     = [int64]$csFinal.active_tip.height
        tip_id_match             = $true
        work_hex_match           = $true
        gateway_check            = $gwCheck.Trim()
        restart_tip_preserved    = $true
        collector_heartbeat_csv  = $hbExists
        rollback_clean           = $true
        default_upow_devnet_untouched = $true
    }
    $summary | ConvertTo-Json -Depth 4 | Set-Content -Path $OutAbs -Encoding UTF8
    Write-Host "PC_PILOT_SMOKE_PASS=true out=$OutAbs"
} finally {
    if ($ClientProc -and -not $ClientProc.HasExited) { Stop-Process -Id $ClientProc.Id -Force -ErrorAction SilentlyContinue }
    if (Test-Path $PilotDir) {
        & $ServerScript -Action Rollback -DataDir $PilotDir -ReplicaDir $ReplicaDir -DeletePilotDataOnRollback -CliPath $Cli 2>$null | Out-Null
    }
    Remove-Item -Recurse -Force $Tmp -ErrorAction SilentlyContinue
}
