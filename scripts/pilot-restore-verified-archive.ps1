param(
    [Parameter(Mandatory = $true)][string]$MaintenanceDir,
    [Parameter(Mandatory = $true)][string]$ExpectedTip
)

$ErrorActionPreference = 'Stop'
if (-not ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator
)) { throw 'The running pilot is elevated. Run this script as its administrator.' }
if ($ExpectedTip -notmatch '^[0-9a-f]{96}$') { throw 'ExpectedTip must be a BlockID.' }

$pilot = (Resolve-Path -LiteralPath (Join-Path $env:LOCALAPPDATA 'upow-pilot-881')).ProviderPath
$maintenance = (Resolve-Path -LiteralPath $MaintenanceDir).ProviderPath
if (-not $maintenance.StartsWith((Join-Path $pilot 'maintenance\'), [StringComparison]::OrdinalIgnoreCase)) {
    throw 'The archive backup must be inside the pilot maintenance directory.'
}
Start-Transcript -LiteralPath (Join-Path $maintenance 'cutover.log') -Append | Out-Null
$cli = Join-Path $maintenance 'cli-build\release\upow-cli.exe'
$source = Join-Path $maintenance 'desktop\chain.db'
if (!(Test-Path -LiteralPath $cli -PathType Leaf) -or !(Test-Path -LiteralPath $source -PathType Leaf)) {
    throw 'The verified archive backup and replacement CLI are required.'
}

$script = Join-Path $PSScriptRoot 'pilot-pc-server.ps1'
$runtime = Get-Content -LiteralPath (Join-Path $pilot 'pilot-runtime.json') -Raw | ConvertFrom-Json
$listener = Get-NetTCPConnection -LocalPort 42881 -LocalAddress 127.0.0.1 -State Listen
if ($listener.OwningProcess -ne $runtime.node_pid -or $runtime.p2p_addr -ne "$($runtime.bind_ip):41881" -or
    $runtime.bind_ip -ne (tailscale ip -4)) {
    throw 'The running pilot no longer matches the verified endpoints.'
}
$old = Get-CimInstance Win32_Process -Filter "ProcessId=$($runtime.node_pid)"
if (!$old.ExecutablePath -or !(Test-Path -LiteralPath $old.ExecutablePath -PathType Leaf)) {
    throw 'The rollback CLI could not be identified.'
}
$reference = Invoke-RestMethod 'http://127.0.0.1:4201/v1/status' -TimeoutSec 4
$oldStatus = Invoke-RestMethod 'http://127.0.0.1:42881/v1/status' -TimeoutSec 4
$pool = Invoke-RestMethod 'http://127.0.0.1:42881/v1/mempool/status' -TimeoutSec 4
if ($reference.active_tip.id -ne $ExpectedTip -or $pool.tx_count -ne 0 -or
    $reference.genesis_id -ne $oldStatus.genesis_id -or $reference.chain_id -ne $oldStatus.chain_id -or
    [string]::CompareOrdinal($reference.active_tip.work_hex, $oldStatus.active_tip.work_hex) -le 0) {
    throw 'The verified replacement tip must still have greater work and the pilot mempool must be empty.'
}

$chain = (Resolve-Path -LiteralPath (Join-Path $pilot 'chain')).ProviderPath
if ((Split-Path -Parent $chain) -ne $pilot) { throw 'The existing chain is outside the pilot directory.' }
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss-fff'
$stagedName = "chain-candidate-$stamp"
$preservedName = "chain-before-$stamp"
$staged = Join-Path $pilot $stagedName
$preserved = Join-Path $pilot $preservedName
New-Item -ItemType Directory -Path $staged | Out-Null
$stagedDb = Join-Path $staged 'chain.db'
Copy-Item -LiteralPath $source -Destination $stagedDb
if ((Get-FileHash -LiteralPath $source).Hash -ne (Get-FileHash -LiteralPath $stagedDb).Hash) {
    throw 'The copied chain database does not match its verified backup.'
}
$copiedStatus = & $cli status --data-dir $staged
if ($LASTEXITCODE -ne 0 -or !($copiedStatus | Where-Object { $_ -eq "active_tip_id=$ExpectedTip" })) {
    throw 'The backup does not produce the expected active tip.'
}

$start = @{ BindIp=$runtime.bind_ip; P2pPort=41881; ApiPort=42881; GatewayPort=8443; VpnMode='tailscale_auto' }
$oldRenamed = $false
$candidateRenamed = $false
try {
    & $script -Action Stop -CliPath $old.ExecutablePath
    if (Get-Process -Id $runtime.node_pid -ErrorAction SilentlyContinue) { throw 'The old pilot node did not stop.' }
    Rename-Item -LiteralPath $chain -NewName $preservedName
    $oldRenamed = $true
    Rename-Item -LiteralPath $staged -NewName 'chain'
    $candidateRenamed = $true
    & $script -Action Start -CliPath $cli @start
    $now = Invoke-RestMethod 'http://127.0.0.1:42881/v1/status' -TimeoutSec 6
    if ($now.active_tip.id -ne $ExpectedTip -or !$now.ready) {
        throw 'Restored pilot did not return the verified tip.'
    }
    "PILOT_CUTOVER_OK height=$($now.active_tip.height) tip=$($now.active_tip.id) old_data=$preserved"
} catch {
    $failure = $_
    if ($oldRenamed) {
        $runtimePath = Join-Path $pilot 'pilot-runtime.json'
        if (Test-Path -LiteralPath $runtimePath) { & $script -Action Stop -CliPath $cli }
        if ($candidateRenamed) {
            if (Get-NetTCPConnection -LocalPort 42881 -State Listen -ErrorAction SilentlyContinue) {
                throw "A candidate process is still listening. Both data directories are preserved. $failure"
            }
            Rename-Item -LiteralPath $chain -NewName $stagedName
        }
        Rename-Item -LiteralPath $preserved -NewName 'chain'
    }
    if (!(Get-NetTCPConnection -LocalPort 42881 -State Listen -ErrorAction SilentlyContinue)) {
        & $script -Action Start -CliPath $old.ExecutablePath @start
    }
    throw $failure
}
