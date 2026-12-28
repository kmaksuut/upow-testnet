param(
    [Parameter(Mandatory = $true)]
    [ValidateSet("Setup", "Start", "Status", "Stop", "Rollback")]
    [string]$Action,
    [string]$DataDir = (Join-Path $env:LOCALAPPDATA "upow-pilot-881"),
    [string]$ReplicaDir = (Join-Path $env:LOCALAPPDATA "upow-pilot-881-replica"),
    [string]$BindIp = "127.0.0.1",
    [int]$P2pPort = 41881,
    [int]$ApiPort = 42881,
    [int]$GatewayPort = 8443,
    [string[]]$AllowedCidrs = @("127.0.0.1/32"),
    [string]$VpnMode = "lan_only",
    [string]$PilotName = "upow-closed-pilot-881",
    [string]$OwnerLabel = "pilot-owner-pc",
    [string]$CliPath = "target/release/upow-cli.exe",
    [switch]$EnableGatewaySubmit,
    [switch]$DeletePilotDataOnRollback,
    [switch]$ResetChain
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$Cli = if ([System.IO.Path]::IsPathRooted($CliPath)) { $CliPath } else { Join-Path $RepoRoot $CliPath }
$FullData = [System.IO.Path]::GetFullPath($DataDir)
$FullReplica = [System.IO.Path]::GetFullPath($ReplicaDir)

# HARD SAFETY GUARD: NEVER touch the user's existing default desktop devnet dir!
$UserDevnetDir = [System.IO.Path]::GetFullPath((Join-Path $env:LOCALAPPDATA "upow-devnet")).TrimEnd("\")
if ($FullData.TrimEnd("\").Equals($UserDevnetDir, [System.StringComparison]::OrdinalIgnoreCase)) {
    throw "REFUSING to use user's existing default upow-devnet directory ($UserDevnetDir)! Specify a separate -DataDir."
}

$ChainDir = Join-Path $FullData "chain"
$TokDir = Join-Path $FullData "tokens"
$TlsDir = Join-Path $FullData "tls"
$LogsDir = Join-Path $FullData "logs"
$EvidenceDir = Join-Path $FullData "evidence"
$RuntimePath = Join-Path $FullData "pilot-runtime.json"
$StopMarkerPath = Join-Path $FullData "collector-stop.flag"
$ProfilePath = Join-Path $FullData "pilot-profile.json"
$FwRulePrefix = "UPOW-Pilot-881"

function Test-IsAdmin {
    return ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
        [Security.Principal.WindowsBuiltInRole]::Administrator
    )
}

function Find-OpenSsl {
    $c = Get-Command openssl -ErrorAction SilentlyContinue
    if ($c) { return $c.Source }
    $gitSsl = "C:\Program Files\Git\usr\bin\openssl.exe"
    if (Test-Path $gitSsl -PathType Leaf) { return $gitSsl }
    return $null
}

function Write-Utf8NoBom([string]$Path, [string]$Text) {
    [System.IO.File]::WriteAllText($Path, $Text, [System.Text.UTF8Encoding]::new($false))
}

function Ensure-TokenFile([string]$Path) {
    if (-not (Test-Path $Path -PathType Leaf)) {
        $bytes = New-Object byte[] 24
        $rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
        $rng.GetBytes($bytes)
        $rng.Dispose()
        $hex = -join ($bytes | ForEach-Object { $_.ToString("x2") })
        [System.IO.File]::WriteAllText($Path, $hex, [System.Text.UTF8Encoding]::new($false))
    }
}

function Test-PidAlive([Nullable[int]]$ProcId, [string]$Role) {
    if ($null -eq $ProcId -or $ProcId -le 0) { return $false }
    try {
        $p = Get-Process -Id $ProcId -ErrorAction Stop
        # Stale runtime PIDs can belong to unrelated programs after a reboot.
        $proc = Get-CimInstance Win32_Process -Filter "ProcessId=$ProcId" -ErrorAction Stop
        if ($p.HasExited -or -not $proc.CommandLine) { return $false }
        $cmd = $proc.CommandLine
        $dataMatch = $cmd.IndexOf($FullData + '\', [StringComparison]::OrdinalIgnoreCase) -ge 0
        if (-not $dataMatch) { return $false }
        switch ($Role) {
            'node' { return ($p.ProcessName -like 'upow-cli*' -and $cmd.Contains(' node run ')) }
            'miner' { return ($p.ProcessName -like 'upow-cli*' -and $cmd.Contains(' miner run ')) }
            'gateway' { return ($p.ProcessName -like 'python*' -and $cmd.Contains('pilot-gateway.py')) }
            'collector' { return ($p.ProcessName -like 'python*' -and $cmd.Contains('pilot-collector.py')) }
            default { return $false }
        }
    } catch {
        return $false
    }
}

function Wait-HttpOk([string]$Url, [int]$Tries = 40) {
    for ($i = 0; $i -lt $Tries; $i++) {
        try {
            $r = Invoke-WebRequest -UseBasicParsing -Uri $Url -TimeoutSec 2
            if ($r.StatusCode -eq 200) { return $true }
        } catch {}
        Start-Sleep -Milliseconds 250
    }
    return $false
}

function Compute-ProfileDigest([string]$Path) {
    $py = @'
import hashlib, json, sys
p = json.load(open(sys.argv[1], encoding="utf-8-sig"))
p.pop("profile_sha3_384", None)
canon = json.dumps(p, sort_keys=True, separators=(",", ":")).encode("utf-8")
print(hashlib.sha3_384(canon).hexdigest())
'@
    return ($py | python - $Path).Trim()
}

function Ensure-FirewallRules {
    if (-not (Test-IsAdmin)) {
        $cidrs = ($AllowedCidrs -join ",")
        Write-Host "FIREWALL_STATUS=NEEDS_ADMIN"
        Write-Host ("  Run elevated: New-NetFirewallRule -DisplayName '{0}-P2P' -Direction Inbound -Action Allow -Protocol TCP -LocalPort {1} -LocalAddress {2} -RemoteAddress {3}" -f $FwRulePrefix, $P2pPort, $BindIp, $cidrs)
        Write-Host ("  Run elevated: New-NetFirewallRule -DisplayName '{0}-Gateway' -Direction Inbound -Action Allow -Protocol TCP -LocalPort {1} -LocalAddress {2} -RemoteAddress {3}" -f $FwRulePrefix, $GatewayPort, $BindIp, $cidrs)
        return "NEEDS_ADMIN"
    }
    foreach ($spec in @(
        @{ Name = "$FwRulePrefix-P2P"; Port = $P2pPort },
        @{ Name = "$FwRulePrefix-Gateway"; Port = $GatewayPort }
    )) {
        $existing = Get-NetFirewallRule -DisplayName $spec.Name -ErrorAction SilentlyContinue
        if ($existing) {
            Set-NetFirewallRule -DisplayName $spec.Name -Enabled True -Action Allow | Out-Null
        } else {
            New-NetFirewallRule -DisplayName $spec.Name -Direction Inbound -Action Allow -Protocol TCP `
                -LocalPort $spec.Port -LocalAddress $BindIp -RemoteAddress $AllowedCidrs | Out-Null
        }
    }
    return "CONFIGURED"
}

function Remove-FirewallRules {
    if (-not (Test-IsAdmin)) {
        Write-Host "FIREWALL_CLEANUP=NEEDS_ADMIN (skipping; run elevated to delete $FwRulePrefix-* rules)"
        return
    }
    foreach ($name in @("$FwRulePrefix-P2P", "$FwRulePrefix-Gateway")) {
        $r = Get-NetFirewallRule -DisplayName $name -ErrorAction SilentlyContinue
        if ($r) { Remove-NetFirewallRule -DisplayName $name | Out-Null }
    }
    Write-Host "FIREWALL_CLEANUP=REMOVED"
}

function Load-Runtime {
    if (Test-Path $RuntimePath -PathType Leaf) {
        try { return Get-Content $RuntimePath -Raw | ConvertFrom-Json } catch { return $null }
    }
    return $null
}

function Stop-AllPilotProcesses {
    $rt = Load-Runtime
    if ($null -eq $rt) {
        Write-Host "PILOT_STOP_OK nothing_running=true"
        return
    }
    if (Test-PidAlive $rt.collector_pid 'collector') {
        try {
            New-Item -ItemType File -Force -Path $StopMarkerPath | Out-Null
            for ($i = 0; $i -lt 16; $i++) {
                if (-not (Test-PidAlive $rt.collector_pid 'collector')) { break }
                Start-Sleep -Milliseconds 250
            }
        } catch {}
    }
    foreach ($entry in @(
        @{ Name = "collector"; Pid = $rt.collector_pid },
        @{ Name = "gateway"; Pid = $rt.gateway_pid },
        @{ Name = "miner"; Pid = $rt.miner_pid },
        @{ Name = "node"; Pid = $rt.node_pid }
    )) {
        if (Test-PidAlive $entry.Pid $entry.Name) {
            Stop-Process -Id $entry.Pid -Force -ErrorAction SilentlyContinue
            Start-Sleep -Milliseconds 150
        }
    }
    Remove-Item -Force $StopMarkerPath -ErrorAction SilentlyContinue
    Remove-Item -Force $RuntimePath -ErrorAction SilentlyContinue
    Write-Host "PILOT_STOP_OK data_dir=$FullData"
}

switch ($Action) {
    "Setup" {
        if (-not (Test-Path $Cli -PathType Leaf)) {
            throw "Missing upow-cli binary at $Cli"
        }
        New-Item -ItemType Directory -Force -Path $ChainDir, $TokDir, $TlsDir, $LogsDir, $EvidenceDir, $FullReplica | Out-Null
        if ($ResetChain -and (Test-Path (Join-Path $ChainDir "chain.db"))) {
            $bakName = "chain-backup-" + (Get-Date).ToUniversalTime().ToString("yyyyMMdd-HHmmss")
            $bakDir = Join-Path $FullData $bakName
            Move-Item -Path $ChainDir -Destination $bakDir
            New-Item -ItemType Directory -Force -Path $ChainDir | Out-Null
            Write-Host "PILOT_CHAIN_BACKUP=$bakDir"
        }
        if (-not (Test-Path (Join-Path $ChainDir "chain.db"))) {
            & $Cli init --data-dir $ChainDir --profile low1g --owner-index | Out-Null
            if ($LASTEXITCODE -ne 0) { throw "upow-cli init failed" }
        }
        Ensure-TokenFile (Join-Path $TokDir "api.token")
        Ensure-TokenFile (Join-Path $TokDir "node-ipc.token")
        Ensure-TokenFile (Join-Path $TokDir "miner-ctrl.token")
        Ensure-TokenFile (Join-Path $TokDir "gateway-read.token")
        if ($EnableGatewaySubmit) {
            Ensure-TokenFile (Join-Path $TokDir "gateway-submit.token")
        }

        $certPath = Join-Path $TlsDir "gateway.crt.pem"
        $keyPath = Join-Path $TlsDir "gateway.key.pem"
        $tlsReady = (Test-Path $certPath) -and (Test-Path $keyPath)
        if (-not $tlsReady) {
            $ossl = Find-OpenSsl
            if ($ossl) {
                $san = "IP:$BindIp,IP:127.0.0.1"
                $prevEap = $ErrorActionPreference
                $ErrorActionPreference = "Continue"
                try {
                    & $ossl req -x509 -newkey rsa:2048 -nodes -days 30 `
                        -keyout $keyPath -out $certPath -subj "/CN=upow-pilot-881" `
                        -addext "subjectAltName=$san" 2>&1 | Out-Null
                    $osslEc = $LASTEXITCODE
                } finally {
                    $ErrorActionPreference = $prevEap
                }
                $tlsReady = ($osslEc -eq 0) -and (Test-Path $certPath) -and (Test-Path $keyPath)
            }
        }

        $genesisVec = Get-Content (Join-Path $RepoRoot "vectors\appendix_b_genesis_vector.json") -Raw | ConvertFrom-Json
        $profileVersion = 1
        if (Test-Path $ProfilePath) {
            try {
                $oldProf = Get-Content $ProfilePath -Raw | ConvertFrom-Json
                if ($oldProf.profile_version) { $profileVersion = [int]$oldProf.profile_version }
            } catch {}
        }
        $gwScheme = if ($tlsReady) { "https" } else { "http" }
        $profileObj = [ordered]@{
            schema_version          = "upow-pilot-profile-v1"
            pilot_name              = $PilotName
            profile_version         = $profileVersion
            network_profile         = "UPOW-DEVNET-0.8-A"
            expected_chain_id_hex   = [string]$genesisVec.chain_id
            expected_genesis_id_hex = [string]$genesisVec.id
            archive_peers           = @("${BindIp}:${P2pPort}")
            gateway_https_url       = "${gwScheme}://${BindIp}:${GatewayPort}"
            vpn_mode                = $VpnMode
            owner_label             = $OwnerLabel
            issued_at_utc           = (Get-Date).ToUniversalTime().ToString("o")
        }
        Write-Utf8NoBom $ProfilePath ($profileObj | ConvertTo-Json -Depth 4)
        $digest = Compute-ProfileDigest $ProfilePath
        $profileObj["profile_sha3_384"] = $digest
        Write-Utf8NoBom $ProfilePath ($profileObj | ConvertTo-Json -Depth 4)

        $fwState = Ensure-FirewallRules
        Write-Host ("PILOT_SETUP_OK data_dir={0} bind={1}:{2} api=127.0.0.1:{3} gateway={4}://{1}:{5} tls={6} firewall={7} profile_sha3={8}" -f $FullData, $BindIp, $P2pPort, $ApiPort, $gwScheme, $GatewayPort, $tlsReady, $fwState, $digest.Substring(0, 16))
    }

    "Start" {
        if (-not (Test-Path (Join-Path $ChainDir "chain.db"))) {
            throw "Pilot data dir not initialized. Run with -Action Setup first."
        }
        $rt = Load-Runtime
        $hasher = [System.Security.Cryptography.SHA256]::Create()
        $tagBytes = $hasher.ComputeHash([System.Text.Encoding]::UTF8.GetBytes($FullData))
        $hasher.Dispose()
        $tag = (-join ($tagBytes | ForEach-Object { $_.ToString("x2") })).Substring(0, 10)
        $nodeIpc = "\\.\pipe\upow-devnet-pilot-node-$tag"
        $ctrlIpc = "\\.\pipe\upow-devnet-pilot-ctrl-$tag"
        $apiAddr = "127.0.0.1:$ApiPort"

        $nodePid = if ($rt -and (Test-PidAlive $rt.node_pid 'node')) { [int]$rt.node_pid } else { 0 }
        if ($nodePid -eq 0) {
            $np = Start-Process -FilePath $Cli -ArgumentList @(
                "node", "run",
                "--data-dir", $ChainDir,
                "--profile", "low1g",
                "--listen", "${BindIp}:${P2pPort}",
                "--api", $apiAddr,
                "--archive",
                "--bearer-token-file", (Join-Path $TokDir "api.token"),
                "--miner-ipc", $nodeIpc,
                "--miner-ipc-token-file", (Join-Path $TokDir "node-ipc.token")
            ) -RedirectStandardOutput (Join-Path $LogsDir "node.out.log") `
              -RedirectStandardError (Join-Path $LogsDir "node.err.log") `
              -PassThru -WindowStyle Hidden
            $nodePid = $np.Id
            if (-not (Wait-HttpOk "http://$apiAddr/readyz" 60)) {
                throw "Pilot archive node failed to become ready at http://$apiAddr/readyz"
            }
        }

        $minerPid = if ($rt -and (Test-PidAlive $rt.miner_pid 'miner')) { [int]$rt.miner_pid } else { 0 }
        if ($minerPid -eq 0) {
            # Strictly starts in IDLE mode — NEVER auto-mines!
            $mp = Start-Process -FilePath $Cli -ArgumentList @(
                "miner", "run",
                "--node-ipc", $nodeIpc,
                "--node-ipc-token-file", (Join-Path $TokDir "node-ipc.token"),
                "--control-ipc", $ctrlIpc,
                "--control-ipc-token-file", (Join-Path $TokDir "miner-ctrl.token"),
                "--mode", "single-scratch",
                "--cpu-duty", "100"
            ) -RedirectStandardOutput (Join-Path $LogsDir "miner.out.log") `
              -RedirectStandardError (Join-Path $LogsDir "miner.err.log") `
              -PassThru -WindowStyle Hidden
            $minerPid = $mp.Id
        }

        $gwPid = if ($rt -and (Test-PidAlive $rt.gateway_pid 'gateway')) { [int]$rt.gateway_pid } else { 0 }
        if ($gwPid -eq 0) {
            $gwArgs = @(
                (Join-Path $RepoRoot "scripts\pilot-gateway.py"),
                "--listen", "${BindIp}:${GatewayPort}",
                "--node-api", "http://$apiAddr",
                "--node-token-file", (Join-Path $TokDir "api.token"),
                "--gateway-read-token-file", (Join-Path $TokDir "gateway-read.token"),
                "--node-id", $OwnerLabel,
                "--role", "archive"
            )
            $subTok = Join-Path $TokDir "gateway-submit.token"
            if ($EnableGatewaySubmit -and (Test-Path $subTok)) {
                $gwArgs += @("--gateway-submit-token-file", $subTok)
            }
            $certPath = Join-Path $TlsDir "gateway.crt.pem"
            $keyPath = Join-Path $TlsDir "gateway.key.pem"
            if ((Test-Path $certPath) -and (Test-Path $keyPath)) {
                $gwArgs += @("--tls-cert", $certPath, "--tls-key", $keyPath)
            }
            $gp = Start-Process -FilePath "python" -ArgumentList $gwArgs `
                -RedirectStandardOutput (Join-Path $LogsDir "gateway.out.log") `
                -RedirectStandardError (Join-Path $LogsDir "gateway.err.log") `
                -PassThru -WindowStyle Hidden
            $gwPid = $gp.Id
        }

        $collPid = if ($rt -and (Test-PidAlive $rt.collector_pid 'collector')) { [int]$rt.collector_pid } else { 0 }
        if ($collPid -eq 0) {
            Remove-Item -Force $StopMarkerPath -ErrorAction SilentlyContinue
            $head = (git -C $RepoRoot rev-parse --short HEAD 2>$null)
            if (-not $head) { $head = "unknown" }
            $profSha = if (Test-Path $ProfilePath) { (Get-Content $ProfilePath -Raw | ConvertFrom-Json).profile_sha3_384 } else { "unknown" }
            $cp = Start-Process -FilePath "python" -ArgumentList @(
                (Join-Path $RepoRoot "scripts\pilot-collector.py"),
                "--out-dir", $EvidenceDir,
                "--replica-dir", $FullReplica,
                "--run-id", $PilotName,
                "--git-commit", $head.Trim(),
                "--manifest-sha256", $profSha,
                "--node-id", $OwnerLabel,
                "--role", "archive",
                "--api-url", "http://$apiAddr",
                "--node-pid", "$nodePid",
                "--planned-stop-marker", $StopMarkerPath,
                "--interval-s", "30",
                "--duration-s", "86400",
                "--replicate-every-s", "300"
            ) -RedirectStandardOutput (Join-Path $LogsDir "collector.out.log") `
              -RedirectStandardError (Join-Path $LogsDir "collector.err.log") `
              -PassThru -WindowStyle Hidden
            $collPid = $cp.Id
        }

        $startedUtc = if ($rt -and $rt.started_utc) { [string]$rt.started_utc } else { (Get-Date).ToUniversalTime().ToString("o") }
        $startedLocal = if ($rt -and $rt.started_local) { [string]$rt.started_local } else { (Get-Date).ToString("o") }

        $newRt = [ordered]@{
            pilot_name    = $PilotName
            data_dir      = $FullData
            replica_dir   = $FullReplica
            bind_ip       = $BindIp
            p2p_addr      = "${BindIp}:${P2pPort}"
            api_addr      = $apiAddr
            gateway_addr  = "${BindIp}:${GatewayPort}"
            node_ipc      = $nodeIpc
            ctrl_ipc      = $ctrlIpc
            node_pid      = $nodePid
            miner_pid     = $minerPid
            gateway_pid   = $gwPid
            collector_pid = $collPid
            started_utc   = $startedUtc
            started_local = $startedLocal
            updated_utc   = (Get-Date).ToUniversalTime().ToString("o")
        }
        Write-Utf8NoBom $RuntimePath ($newRt | ConvertTo-Json -Depth 4)
        Write-Host ("PILOT_START_OK node_pid={0} miner_pid={1} gateway_pid={2} collector_pid={3} p2p={4}:{5} api={6}" -f $nodePid, $minerPid, $gwPid, $collPid, $BindIp, $P2pPort, $apiAddr)
    }

    "Status" {
        $rt = Load-Runtime
        $nodeAlive = if ($rt) { Test-PidAlive $rt.node_pid 'node' } else { $false }
        $minerAlive = if ($rt) { Test-PidAlive $rt.miner_pid 'miner' } else { $false }
        $gwAlive = if ($rt) { Test-PidAlive $rt.gateway_pid 'gateway' } else { $false }
        $collAlive = if ($rt) { Test-PidAlive $rt.collector_pid 'collector' } else { $false }
        $height = "UNAVAILABLE"; $tip = "UNAVAILABLE"; $peers = "UNAVAILABLE"; $minerState = "UNAVAILABLE"
        if ($nodeAlive) {
            try {
                $st = (Invoke-WebRequest -UseBasicParsing -Uri "http://$($rt.api_addr)/v1/status" -TimeoutSec 3).Content | ConvertFrom-Json
                $height = $st.active_tip.height
                $tip = $st.active_tip.id.Substring(0, 16)
                $peers = $st.peer_count
            } catch {}
        }
        if ($minerAlive -and (Test-Path (Join-Path $TokDir "miner-ctrl.token"))) {
            try {
                $ms = (& $Cli miner status --control-ipc $rt.ctrl_ipc --control-ipc-token-file (Join-Path $TokDir "miner-ctrl.token")) | ConvertFrom-Json
                $minerState = $ms.state
            } catch {}
        }
        $profSha = if (Test-Path $ProfilePath) { (Get-Content $ProfilePath -Raw | ConvertFrom-Json).profile_sha3_384 } else { "MISSING" }
        $fwP2p = if (Get-NetFirewallRule -DisplayName "$FwRulePrefix-P2P" -ErrorAction SilentlyContinue) { "PRESENT" } else { "MISSING_OR_NO_ADMIN" }
        $statusMsg = ("PILOT_STATUS node={0}(pid={1}) miner={2}(pid={3},state={4}) gateway={5}(pid={6}) collector={7}(pid={8}) height={9} tip={10} peers={11} fw_p2p={12} profile_sha3={13}" -f $nodeAlive, $(if($rt){$rt.node_pid}else{0}), $minerAlive, $(if($rt){$rt.miner_pid}else{0}), $minerState, $gwAlive, $(if($rt){$rt.gateway_pid}else{0}), $collAlive, $(if($rt){$rt.collector_pid}else{0}), $height, $tip, $peers, $fwP2p, $(if($profSha.Length -ge 16){$profSha.Substring(0,16)}else{$profSha}))
        Write-Output $statusMsg
    }

    "Stop" {
        Stop-AllPilotProcesses
    }

    "Rollback" {
        Stop-AllPilotProcesses
        Remove-FirewallRules
        if ($DeletePilotDataOnRollback) {
            if (Test-Path $FullData) {
                Remove-Item -Recurse -Force $FullData
            }
            if (Test-Path $FullReplica) {
                Remove-Item -Recurse -Force $FullReplica
            }
            Write-Host "PILOT_ROLLBACK_OK deleted_pilot_data=true default_upow_devnet_untouched=true"
        } else {
            Write-Host "PILOT_ROLLBACK_OK deleted_pilot_data=false default_upow_devnet_untouched=true"
        }
    }
}
