# Serve in this terminal. This does not modify the VPN or start hashing.
param(
    [string]$DataDir = (Join-Path $env:LOCALAPPDATA 'upow-pilot-881'),
    [switch]$CheckOnly
)
$ErrorActionPreference = 'Stop'
$Root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$runtime = Get-Content (Join-Path $DataDir 'pilot-runtime.json') -Raw | ConvertFrom-Json
if ($runtime.api_addr -ne '127.0.0.1:42881') { throw 'Expected the private pilot API on loopback port 42881.' }
$status = Invoke-RestMethod -Uri 'http://127.0.0.1:42881/v1/status' -TimeoutSec 5
if ($status.chain_id -ne '39198361bc1c67fd855770c79238f4b867bc7096378643bf82ac2935b55f21fe') { throw 'Unexpected chain.' }
$dns = (tailscale status --json | ConvertFrom-Json).Self.DNSName.TrimEnd('.')
if ($dns -notmatch '^[a-z0-9.-]+\.ts\.net$') { throw 'A signed-in Tailscale device is required.' }
$origin = "https://$dns"
if (-not (Test-Path (Join-Path $Root 'apps/web-miner/target/wasm32-unknown-unknown/release/upow_web_miner.wasm'))) {
    throw 'Build the web miner first. See apps/web-miner/README.md'
}
if ($CheckOnly) {
    foreach ($path in @('/mine/', '/mine/worker.js', '/mine/miner.wasm', '/mine/keys.js', '/mine/create.js', '/mine/keys.wasm')) {
        $res = Invoke-WebRequest -UseBasicParsing -Uri "$origin$path" -TimeoutSec 8
        if ($res.StatusCode -ne 200 -or ($path.EndsWith('.wasm') -and $res.Headers['Content-Type'] -notmatch 'application/wasm')) { throw "Missing $path" }
    }
    $height = $status.active_tip.height
    $block = Invoke-RestMethod -Uri "$origin/api/search?q=$height" -TimeoutSec 10
    if ($block.block_id -ne $status.active_tip.id) { throw "Explorer and node disagree at height $height" }
    if ($status.peer_count -lt 1) { Write-Warning "No connected P2P peer. Independent propagation remains unverified." }
    Write-Host "Private devnet height $($status.active_tip.height), peers $($status.peer_count), web miner assets reachable"
    return
}
Write-Host "Serving on loopback port 48809. Open $origin/mine/ after checking the private mapping."
python -B (Join-Path $PSScriptRoot 'web-miner.py') --data $DataDir --origin $origin
if ($LASTEXITCODE) { throw 'The work relay could not run. Check port 48809 and the node runtime.' }
