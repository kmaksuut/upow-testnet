param(
    [ValidateSet("debug", "release")]
    [string]$Profile = "debug",
    [switch]$StaticCrt,
    [string]$TargetTriple
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path

if (-not $TargetTriple) {
    $hostLine = (rustc -vV | Select-String "^host:").Line
    if (-not $hostLine) { throw "Could not detect Rust host target triple via rustc -vV" }
    $TargetTriple = ($hostLine -replace "^host:\s*", "").Trim()
}

$ExpectedVersion = ""
$CargoToml = Get-Content -LiteralPath (Join-Path $RepoRoot "Cargo.toml") -Raw
if ($CargoToml -match '(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"') {
    $ExpectedVersion = $matches[1]
}
if (-not $ExpectedVersion) { throw "Could not read workspace.package.version from Cargo.toml" }

$CargoArgs = @("build", "--locked", "-p", "upow-cli")
if ($Profile -eq "release") { $CargoArgs += "--release" }
if ($TargetTriple) { $CargoArgs += @("--target", $TargetTriple) }

$prevRustFlags = $env:RUSTFLAGS
try {
    if ($StaticCrt) {
        $env:RUSTFLAGS = (($prevRustFlags, "-C target-feature=+crt-static") | Where-Object { $_ }) -join " "
    }
    Write-Host "Building upow-cli ($Profile, target=$TargetTriple, static_crt=$StaticCrt)..."
    cargo @CargoArgs
    if ($LASTEXITCODE -ne 0) { throw "cargo build upow-cli failed (exit $LASTEXITCODE)" }
} finally {
    $env:RUSTFLAGS = $prevRustFlags
}

$Ext = if ($TargetTriple -like "*windows*") { ".exe" } else { "" }
$SrcPath = Join-Path $RepoRoot "target\$TargetTriple\$Profile\upow-cli$Ext"
if (-not (Test-Path -LiteralPath $SrcPath)) {
    throw "Expected compiled sidecar missing at $SrcPath"
}

$DestDir = Join-Path $RepoRoot "apps\desktop\src-tauri\binaries"
New-Item -ItemType Directory -Force -Path $DestDir | Out-Null
$DestPath = Join-Path $DestDir "upow-cli-$TargetTriple$Ext"
Copy-Item -LiteralPath $SrcPath -Destination $DestPath -Force

$VerOut = (& $DestPath --version 2>&1) -join " "
if ($LASTEXITCODE -ne 0) {
    throw "Staged sidecar failed --version check (exit $LASTEXITCODE): $VerOut"
}
if ($VerOut -notmatch [regex]::Escape($ExpectedVersion)) {
    throw "Staged sidecar version mismatch: got '$VerOut', expected '$ExpectedVersion'"
}
$Hash = (Get-FileHash -LiteralPath $DestPath -Algorithm SHA256).Hash.ToLowerInvariant()
Write-Host "SIDECAR_STAGED path=$DestPath version=$ExpectedVersion sha256=$Hash"
