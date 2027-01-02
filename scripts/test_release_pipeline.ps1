# Non-publishing test suite for U-PoW release preflight, staging & inventory verification (R03).
# Uses disposable test-only ML-DSA-87 keys in a temporary directory; never touches real keys or releases.
$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$CliExe = Join-Path $RepoRoot "target\debug\upow-cli.exe"
if (-not (Test-Path -LiteralPath $CliExe)) {
    throw "Build target\debug\upow-cli.exe first (cargo build --offline --locked -p upow-cli)"
}

$Tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("upow-rel-test-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $Tmp | Out-Null
try {
    # 1. Valid preflight against current repo
    $okOut = (& (Join-Path $PSScriptRoot "release-preflight.ps1") -ExpectedVersion "1.0.9") -join "`n"
    if ($LASTEXITCODE -ne 0) { throw "Expected valid preflight, got: $okOut" }
    $okObj = $okOut | ConvertFrom-Json
    if (-not $okObj.ok -or $okObj.version -ne "1.0.9") { throw "Unexpected preflight JSON: $okOut" }
    Write-Host "[PASS] 1. Preflight matches current repo (v1.0.9, code $($okObj.android_version_code))"

    # 2. Version disagreement rejected
    $failed = $false
    try { & (Join-Path $PSScriptRoot "release-preflight.ps1") -ExpectedVersion "1.0.10" | Out-Null } catch { $failed = $true }
    if (-not $failed) { throw "Expected version disagreement to fail" }
    Write-Host "[PASS] 2. Version disagreement rejected"

    # 3. Non-increasing successor version rejected
    $failed = $false
    try { & (Join-Path $PSScriptRoot "release-preflight.ps1") -PreviousVersion "1.0.9" | Out-Null } catch { $failed = $true }
    if (-not $failed) { throw "Expected same-version successor to fail" }
    Write-Host "[PASS] 3. Non-increasing successor SemVer rejected"

    # 4. Non-increasing Android versionCode rejected
    $failed = $false
    try { & (Join-Path $PSScriptRoot "release-preflight.ps1") -PreviousVersionCode 10010 | Out-Null } catch { $failed = $true }
    if (-not $failed) { throw "Expected non-increasing Android versionCode to fail" }
    Write-Host "[PASS] 4. Non-increasing Android versionCode rejected"

    # 5. Occupied staging dir rejected
    $occupied = Join-Path $Tmp "occupied"
    New-Item -ItemType Directory -Force -Path $occupied | Out-Null
    Set-Content -Path (Join-Path $occupied "leftover.txt") -Value "x"
    $failed = $false
    try { & (Join-Path $PSScriptRoot "release-preflight.ps1") -StagingDir $occupied | Out-Null } catch { $failed = $true }
    if (-not $failed) { throw "Expected occupied staging directory to fail" }
    Write-Host "[PASS] 5. Occupied staging directory rejected"

    # 6. Test-only ML-DSA-87 keygen + partial inventory sign & verify + leftover rejection
    $pk = Join-Path $Tmp "test.pk.hex"
    $sk = Join-Path $Tmp "test.sk.hex"
    $kgJson = (& $CliExe release keygen --out-pk $pk --out-sk $sk) -join "`n"
    if ($LASTEXITCODE -ne 0) { throw "keygen failed: $kgJson" }
    $keyId = ($kgJson | ConvertFrom-Json).key_id_hex

    $stage = Join-Path $Tmp "stage-partial"
    New-Item -ItemType Directory -Force -Path $stage | Out-Null
    $art = Join-Path $stage "upow-cli-1.0.9-windows-x64.exe"
    [System.IO.File]::WriteAllText($art, "synthetic-cli-payload")
    $now = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
    $invObj = [ordered]@{
        schema_version   = 1
        version          = "1.0.9"
        network          = "UPOW-TESTNET-2"
        channel          = "beta"
        release_sequence = 200
        source_commit    = "b60013adb3f89f6bd9f196a0d21a9480d5dbcf72"
        key_id           = $keyId
        issued_at_unix   = $now - 60
        expires_at_unix  = $now + 3600
        entries          = @(
            [ordered]@{
                filename   = "upow-cli-1.0.9-windows-x64.exe"
                role       = "cli"
                size_bytes = (Get-Item -LiteralPath $art).Length
                platform   = "windows-x86_64"
                sha384     = (Get-FileHash -LiteralPath $art -Algorithm SHA384).Hash.ToLowerInvariant()
                sha256     = (Get-FileHash -LiteralPath $art -Algorithm SHA256).Hash.ToLowerInvariant()
            }
        )
    }
    $invPath = Join-Path $stage "release-inventory-v1.json"
    $invSig = "$invPath.sig"
    [System.IO.File]::WriteAllText($invPath, ($invObj | ConvertTo-Json -Depth 5), (New-Object System.Text.UTF8Encoding($false)))
    & $CliExe release sign-inventory --inventory $invPath --pk-file $pk --sk-file $sk --out-sig $invSig | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "sign-inventory failed" }
    & $CliExe release verify-inventory --inventory $invPath --sig $invSig --root-pk-file $pk --network "UPOW-TESTNET-2" --channel "beta" --dir $stage | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "verify-inventory failed" }
    Write-Host "[PASS] 6. Declared partial inventory signed & verified"

    # Leftover file causes verification failure (zero promotion)
    [System.IO.File]::WriteAllText((Join-Path $stage "unexpected.bin"), "junk")
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    & $CliExe release verify-inventory --inventory $invPath --sig $invSig --root-pk-file $pk --network "UPOW-TESTNET-2" --channel "beta" --dir $stage *> $null
    $leftoverExit = $LASTEXITCODE
    $ErrorActionPreference = $prevEap
    if ($leftoverExit -eq 0) { throw "Expected leftover file to fail inventory verification" }
    Write-Host "[PASS] 7. Leftover file rejected by inventory verifier"

    # Missing signing keys fail closed in publish-release.ps1
    $failed = $false
    $emptyOut = Join-Path $Tmp "promoted-empty"
    try {
        & (Join-Path $PSScriptRoot "publish-release.ps1") -BuildScope CliOnly -ReleasePkPath (Join-Path $Tmp "missing.pk") -ReleaseSkPath (Join-Path $Tmp "missing.sk") -OutDir $emptyOut | Out-Null
    } catch { $failed = $true }
    if (-not $failed -or (Test-Path -LiteralPath $emptyOut)) { throw "Expected missing-key failure with zero promotion" }
    Write-Host "[PASS] 8. Missing signing keys fail closed with zero promotion"

    Write-Host "RELEASE_PIPELINE_TESTS_OK (8/8 passed)"
} finally {
    if (Test-Path -LiteralPath $Tmp) { Remove-Item -LiteralPath $Tmp -Recurse -Force }
}
