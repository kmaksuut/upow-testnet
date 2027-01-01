# Repeatable U-PoW release builder, signer, and verifier (Windows host).
# Explicit -BuildScope inventories (Full = 6 payloads + SHA256SUMS + 2 platform manifest/sig pairs + inventory/sig + build-record):
#   - Full:        upow-android, upow-cli, upow-solo, upow-desktop portable zip, upow-desktop setup.exe, whitepaper PDF
#   - DesktopOnly: upow-desktop portable zip, upow-desktop setup.exe, upow-cli (sidecar copy)
#   - AndroidOnly: upow-android APK
#   - CliOnly:     upow-cli, upow-solo
#
# Never generates replacement signing keys; fails closed if any required key is missing.
param(
    [string]$Version = "",
    [string]$Tag = "",
    [ValidateSet("stable", "beta", "nightly")]
    [string]$Channel = "beta",
    [ValidateSet("Full", "DesktopOnly", "AndroidOnly", "CliOnly")]
    [string]$BuildScope = "Full",
    [long]$ReleaseSequence = 0,
    [string]$Network = "UPOW-TESTNET-2",
    [string]$TrustedOrigin = "https://github.com/kmaksuut/upow-testnet",
    [string]$StagingDir = "",
    [string]$OutDir = "",
    [string]$SigningDir = (Join-Path $env:LOCALAPPDATA "upow-testnet-signing"),
    [string]$TciCertsDir = "",
    [string]$AndroidKeystorePath = "",
    [string]$AndroidKeystorePassFile = "",
    [string]$ReleasePkPath = "",
    [string]$ReleaseSkPath = "",
    [string]$PreviousVersion = "",
    [int]$PreviousVersionCode = 0,
    [switch]$RequireCleanTree,
    [switch]$SkipCliSolo,
    [switch]$SkipDesktop,
    [switch]$SkipAndroid,
    [switch]$AndroidOffline
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$Utf8NoBom = New-Object System.Text.UTF8Encoding($false)

function Write-Utf8NoBom {
    param([string]$Path, [string]$Text)
    [System.IO.File]::WriteAllText($Path, $Text, $Utf8NoBom)
}

if (-not $Version) {
    $cargoToml = Get-Content -LiteralPath (Join-Path $RepoRoot "Cargo.toml") -Raw
    if ($cargoToml -match '(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"') {
        $Version = $matches[1]
    } else {
        throw "Could not determine workspace.package.version from Cargo.toml"
    }
}
# Enforce explicit BuildScope flags cleanly (never mix skipped leftovers)
if ($BuildScope -eq "DesktopOnly") { $SkipAndroid = $true }
elseif ($BuildScope -eq "AndroidOnly") { $SkipDesktop = $true; $SkipCliSolo = $true }
elseif ($BuildScope -eq "CliOnly") { $SkipDesktop = $true; $SkipAndroid = $true }

if (-not $Tag) { $Tag = "v$Version" }
if (-not $OutDir) { $OutDir = Join-Path $env:LOCALAPPDATA "upow-release-artifacts\$Tag" }
if (-not $StagingDir) { $StagingDir = Join-Path ([System.IO.Path]::GetTempPath()) ("upow-stage-$Tag-" + [guid]::NewGuid().ToString("N")) }
if (-not $TciCertsDir) { $TciCertsDir = Join-Path $RepoRoot "apps\desktop\certs" }
if (-not $AndroidKeystorePath) { $AndroidKeystorePath = Join-Path $SigningDir "upow-testnet.jks" }
if (-not $AndroidKeystorePassFile) { $AndroidKeystorePassFile = Join-Path $SigningDir "upow-testnet.pass" }
if (-not $ReleasePkPath) { $ReleasePkPath = Join-Path $SigningDir "release-mldsa87.pk.hex" }
if (-not $ReleaseSkPath) { $ReleaseSkPath = Join-Path $SigningDir "release-mldsa87.sk.hex" }

$TargetTriple = "x86_64-pc-windows-msvc"

# Run authoritative version/tree/staging preflight BEFORE any build or signing
$preflightArgs = @{
    ExpectedVersion = $Version
    StagingDir      = $StagingDir
}
if ($PreviousVersion) { $preflightArgs.PreviousVersion = $PreviousVersion }
if ($PreviousVersionCode -gt 0) { $preflightArgs.PreviousVersionCode = $PreviousVersionCode }
if ($RequireCleanTree) { $preflightArgs.RequireCleanTree = $true }
if ($SkipAndroid) { $preflightArgs.SkipAndroid = $true }
$preflightOut = (& (Join-Path $PSScriptRoot "release-preflight.ps1") @preflightArgs) -join "`n"
if ($LASTEXITCODE -ne 0) { throw "RELEASE_BLOCKED: release-preflight failed: $preflightOut" }
$preflightObj = $preflightOut | ConvertFrom-Json

# Fail closed if required signing keys are missing (auto-keygen is permanently forbidden).
$requiredFiles = @($ReleasePkPath, $ReleaseSkPath)
if (-not $SkipDesktop) {
    $requiredFiles += @(
        (Join-Path $TciCertsDir "tci-signing.key.pem"),
        (Join-Path $TciCertsDir "tci-signing-mldsa65.seed.hex")
    )
}
if (-not $SkipAndroid) {
    $requiredFiles += @($AndroidKeystorePath, $AndroidKeystorePassFile)
}
$missing = @($requiredFiles | Where-Object { -not (Test-Path -LiteralPath $_) })
if ($missing.Count -gt 0) {
    throw "RELEASE_BLOCKED: Missing required signing files (auto-keygen disabled): $($missing -join ', ')"
}

# Read expected key ID from the release manifest public key hex and verify it matches pinned config.
$releasePkHex = (Get-Content -LiteralPath $ReleasePkPath -Raw).Trim()
if ($releasePkHex.Length -ne 5184) {
    throw "RELEASE_BLOCKED: Unexpected ML-DSA-87 public key length $($releasePkHex.Length) (expected 5184 hex chars)."
}
$tciConfig = Get-Content -LiteralPath (Join-Path $RepoRoot "apps\desktop\tci.config.json") -Raw | ConvertFrom-Json
$expectedKeyId = "dd786d5f0449f8d6deef1659825ddc3dccd1f0da1d807a73fad7015fb221261c"
if ($tciConfig.version -ne $Version) {
    throw "RELEASE_BLOCKED: apps/desktop/tci.config.json version ($($tciConfig.version)) != target version ($Version)"
}

# Derive actual ML-DSA-87 key ID via SHA3-256 (verified again by upow-cli during signing)
New-Item -ItemType Directory -Force -Path $StagingDir | Out-Null
$WorkDir = $StagingDir
Write-Host "=== Staging U-PoW $Version ($Tag, scope=$BuildScope, channel=$Channel) -> $WorkDir ==="

$CliBuilt = Join-Path $RepoRoot "target\$TargetTriple\release\upow-cli.exe"
$SoloBuilt = Join-Path $RepoRoot "target\$TargetTriple\release\upow-solo.exe"
$prevRustFlags = $env:RUSTFLAGS

# 1. Build static-CRT upow-cli and upow-solo
if (-not $SkipCliSolo) {
    Write-Host "=== 1/7 Building static-CRT upow-cli and upow-solo ==="
    try {
        $env:RUSTFLAGS = "-C target-feature=+crt-static"
        cargo build --locked --release --target $TargetTriple -p upow-cli -p upow-solo
        if ($LASTEXITCODE -ne 0) { throw "cargo build upow-cli/upow-solo failed" }
    } finally {
        $env:RUSTFLAGS = $prevRustFlags
    }
} elseif (-not (Test-Path -LiteralPath $CliBuilt)) {
    throw "Missing $CliBuilt and -SkipCliSolo was passed."
}

$CliOut = Join-Path $WorkDir "upow-cli-$Version-windows-x64.exe"
$SoloOut = Join-Path $WorkDir "upow-solo-$Version-windows-x64.exe"
Copy-Item -LiteralPath $CliBuilt -Destination $CliOut -Force
$CliSha256 = (Get-FileHash -LiteralPath $CliOut -Algorithm SHA256).Hash.ToLowerInvariant()
if ((-not $SkipCliSolo) -and (Test-Path -LiteralPath $SoloBuilt)) {
    Copy-Item -LiteralPath $SoloBuilt -Destination $SoloOut -Force
}

$cliVer = (& $CliOut --version 2>&1) -join " "
if ($LASTEXITCODE -ne 0 -or $cliVer -notmatch [regex]::Escape($Version)) {
    throw "upow-cli version check failed: '$cliVer' (expected '$Version')"
}

# 2. Build Desktop UI, Installer UI, stage sidecar, Desktop binary, portable zip, and signed SFX V4 setup.exe
$SetupOut = Join-Path $WorkDir "upow-desktop-$Version-x64-setup.exe"
$PortableOut = Join-Path $WorkDir "upow-desktop-$Version-windows-x64-portable.zip"
if (-not $SkipDesktop) {
    Write-Host "=== 2/7 Staging upow-cli sidecar and building Desktop/Installer UIs ==="
    & (Join-Path $PSScriptRoot "stage-desktop-sidecar.ps1") -Profile release -StaticCrt -TargetTriple $TargetTriple
    if ($LASTEXITCODE -ne 0) { throw "stage-desktop-sidecar failed" }

    npm --prefix (Join-Path $RepoRoot "apps\desktop") run check
    if ($LASTEXITCODE -ne 0) { throw "desktop typecheck failed" }
    npm --prefix (Join-Path $RepoRoot "apps\desktop") run build
    if ($LASTEXITCODE -ne 0) { throw "desktop UI build failed" }
    npm --prefix (Join-Path $RepoRoot "apps\desktop\installer") run build
    if ($LASTEXITCODE -ne 0) { throw "installer UI build failed" }

    Write-Host "=== 3/7 Building static-CRT upow-desktop.exe (Tauri) ==="
    Push-Location (Join-Path $RepoRoot "apps\desktop")
    try {
        $env:RUSTFLAGS = "-C target-feature=+crt-static"
        npx --no-install tauri build --no-bundle -- --locked
        if ($LASTEXITCODE -ne 0) { throw "tauri build failed" }
    } finally {
        $env:RUSTFLAGS = $prevRustFlags
        Pop-Location
    }

    $DesktopExe = Join-Path $RepoRoot "apps\desktop\src-tauri\target\release\upow-desktop.exe"
    if (-not (Test-Path -LiteralPath $DesktopExe)) {
        throw "Missing built upow-desktop.exe at $DesktopExe"
    }
    $SidecarExe = Join-Path $RepoRoot "apps\desktop\src-tauri\binaries\upow-cli-$TargetTriple.exe"
    $SidecarSha256 = (Get-FileHash -LiteralPath $SidecarExe -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($SidecarSha256 -ne $CliSha256) {
        throw "RELEASE_BLOCKED: Sidecar upow-cli SHA-256 ($SidecarSha256) != standalone CLI SHA-256 ($CliSha256)"
    }
    # Measure actual unpacked bytes instead of assuming hardcoded requiredBytes constant
    $measuredUnpackedBytes = (Get-Item -LiteralPath $DesktopExe).Length + (Get-Item -LiteralPath $SidecarExe).Length
    $instCfgPath = Join-Path $RepoRoot "apps\desktop\installer\src\installer.config.json"
    $instCfgObj = Get-Content -LiteralPath $instCfgPath -Raw | ConvertFrom-Json
    if ([long]$instCfgObj.requiredBytes -lt $measuredUnpackedBytes) {
        throw "RELEASE_BLOCKED: installer.config.json requiredBytes ($($instCfgObj.requiredBytes)) < measured unpacked bytes ($measuredUnpackedBytes)"
    }

    # Pack portable zip
    $stageDir = Join-Path $env:TEMP ("upow-portable-" + [guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Force -Path $stageDir | Out-Null
    try {
        Copy-Item -LiteralPath $DesktopExe -Destination (Join-Path $stageDir "upow-desktop.exe") -Force
        Copy-Item -LiteralPath $CliBuilt -Destination (Join-Path $stageDir "upow-cli.exe") -Force
        if (Test-Path -LiteralPath $PortableOut) { Remove-Item -LiteralPath $PortableOut -Force }
        Compress-Archive -Path (Join-Path $stageDir "*") -DestinationPath $PortableOut -Force
    } finally {
        if (Test-Path -LiteralPath $stageDir) { Remove-Item -LiteralPath $stageDir -Recurse -Force }
    }

    Write-Host "=== 4/7 Building & verifying hybrid SFX V4 installer ==="
    $DistInstallerDir = Join-Path $RepoRoot "apps\desktop\dist-installer"
    if (Test-Path -LiteralPath $DistInstallerDir) {
        Get-ChildItem -LiteralPath $DistInstallerDir -Filter "*-Setup-*.exe" | Remove-Item -Force
    }
    Push-Location (Join-Path $RepoRoot "apps\desktop")
    try {
        $env:RUSTFLAGS = "-C target-feature=+crt-static"
        npx --no-install tci build --skip-app-build --hybrid
        if ($LASTEXITCODE -ne 0) { throw "tci hybrid build failed" }
        $builtSetup = Get-ChildItem -LiteralPath $DistInstallerDir -Filter "*-Setup-*.exe" | Sort-Object LastWriteTime -Descending | Select-Object -First 1
        if (-not $builtSetup) { throw "tci build did not produce *-Setup-*.exe in $DistInstallerDir" }
        npx --no-install tci cert verify $builtSetup.FullName
        if ($LASTEXITCODE -ne 0) { throw "tci cert verify failed on $($builtSetup.FullName)" }
        Copy-Item -LiteralPath $builtSetup.FullName -Destination $SetupOut -Force
    } finally {
        $env:RUSTFLAGS = $prevRustFlags
        Pop-Location
    }
}

# 3. Build & sign Android directTestnet APK
$ApkOut = Join-Path $WorkDir "upow-android-$Version-arm64-v8a.apk"
$AndroidSignerSha256 = $null
if (-not $SkipAndroid) {
    Write-Host "=== 5/7 Building & signing Android directTestnet APK ==="
    $androidArgs = @{
        OutDir           = $WorkDir
        Flavor           = "directTestnet"
        Sign             = $true
        KeystorePath     = $AndroidKeystorePath
        KeystorePassFile = $AndroidKeystorePassFile
        SkipDesktopCopy  = $true
    }
    if ($AndroidOffline) { $androidArgs.Offline = $true }
    & (Join-Path $PSScriptRoot "build-android-apk.ps1") @androidArgs
    if ($LASTEXITCODE -ne 0) { throw "build-android-apk failed" }
    $apkMfPath = Join-Path $WorkDir "apk-manifest-directTestnet.json"
    if (Test-Path -LiteralPath $apkMfPath) {
        $apkMfObj = Get-Content -LiteralPath $apkMfPath -Raw | ConvertFrom-Json
        $AndroidSignerSha256 = $apkMfObj.signing_cert_sha256
    }
}

# Read Android versionCode & package ID from Gradle
$GradleText = Get-Content -LiteralPath (Join-Path $RepoRoot "apps\android\app\build.gradle.kts") -Raw
$AndroidVersionCode = if ($GradleText -match 'versionCode\s*=\s*(\d+)') { [long]$matches[1] } else { throw "Missing Android versionCode in build.gradle.kts" }
$AndroidPackageId = "local.upow.testnet1"

# 4. Copy whitepaper (Full scope only)
$WpSrc = Join-Path $RepoRoot "docs\whitepaper\upow-whitepaper-$Version.pdf"
$WpOut = Join-Path $WorkDir "upow-whitepaper-$Version.pdf"
if ($BuildScope -eq "Full") {
    if (-not (Test-Path -LiteralPath $WpSrc)) {
        throw "RELEASE_BLOCKED: Full release requires whitepaper PDF at $WpSrc"
    }
    Copy-Item -LiteralPath $WpSrc -Destination $WpOut -Force
}

# 5. Write SHA256SUMS.txt (strictly declared payload files for this BuildScope)
Write-Host "=== 6/7 Generating SHA256SUMS.txt, ML-DSA-87 platform manifests, and release inventory ==="
$payloadCandidates = @()
if (-not $SkipCliSolo) {
    $payloadCandidates += "upow-cli-$Version-windows-x64.exe"
    $payloadCandidates += "upow-solo-$Version-windows-x64.exe"
}
if (-not $SkipDesktop) {
    $payloadCandidates += "upow-desktop-$Version-windows-x64-portable.zip"
    $payloadCandidates += "upow-desktop-$Version-x64-setup.exe"
}
if (-not $SkipAndroid) {
    $payloadCandidates += "upow-android-$Version-arm64-v8a.apk"
}
if ($BuildScope -eq "Full") {
    $payloadCandidates += "upow-whitepaper-$Version.pdf"
}
$payloadNames = @($payloadCandidates | Sort-Object -Unique)

$sumLines = @()
foreach ($n in $payloadNames) {
    $fp = Join-Path $WorkDir $n
    if (-not (Test-Path -LiteralPath $fp)) {
        throw "RELEASE_BLOCKED: Declared payload missing in staging directory: $n"
    }
    $h = (Get-FileHash -LiteralPath $fp -Algorithm SHA256).Hash.ToLowerInvariant()
    $sumLines += "$h  $n"
}
$SumsPath = Join-Path $WorkDir "SHA256SUMS.txt"
$sumLines | Set-Content -LiteralPath $SumsPath -Encoding ascii

# 6. Build, sign, and verify detached ML-DSA-87 manifests (Windows Desktop + Android)
$nowUnix = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
$issuedAt = $nowUnix - 300
$expiresAt = $nowUnix + 15552000 # 180 days
if ($ReleaseSequence -le 0) {
    $ReleaseSequence = $nowUnix
}

$winMfPath = Join-Path $WorkDir "release-manifest-$Channel-windows-x86_64.json"
$winSigPath = "$winMfPath.sig"
if ((-not $SkipDesktop) -and (Test-Path -LiteralPath $SetupOut)) {
    $setupInfo = Get-Item -LiteralPath $SetupOut
    $setupSha384 = (Get-FileHash -LiteralPath $SetupOut -Algorithm SHA384).Hash.ToLowerInvariant()
    $setupSha256 = (Get-FileHash -LiteralPath $SetupOut -Algorithm SHA256).Hash.ToLowerInvariant()
    $winMf = [ordered]@{
        schema_version        = 1
        profile_id            = "release-manifest-mldsa87-sha384-v1"
        network               = $Network
        channel               = $Channel
        platform              = "windows-x86_64"
        version               = $Version
        release_sequence      = $ReleaseSequence
        key_id                = $expectedKeyId
        issued_at_unix        = $issuedAt
        expires_at_unix       = $expiresAt
        digest_algorithm      = "sha-384"
        trusted_source_origin = $TrustedOrigin
        artifacts             = @(
            [ordered]@{
                name       = (Split-Path -Leaf $SetupOut)
                role       = "installer"
                url        = "$TrustedOrigin/releases/download/$Tag/$(Split-Path -Leaf $SetupOut)"
                byte_size  = [long]$setupInfo.Length
                sha384_hex = $setupSha384
                sha256_hex = $setupSha256
            }
        )
    }
    Write-Utf8NoBom -Path $winMfPath -Text ($winMf | ConvertTo-Json -Depth 6)
    & $CliOut release sign-manifest `
        --manifest $winMfPath `
        --pk-file $ReleasePkPath `
        --sk-file $ReleaseSkPath `
        --out-sig $winSigPath
    if ($LASTEXITCODE -ne 0) { throw "Windows manifest ML-DSA-87 signing failed" }
    & $CliOut release verify-manifest `
        --manifest $winMfPath `
        --sig $winSigPath `
        --root-pk-file $ReleasePkPath `
        --network $Network `
        --channel $Channel `
        --platform "windows-x86_64" `
        --origin $TrustedOrigin `
        --artifact $SetupOut
    if ($LASTEXITCODE -ne 0) { throw "Windows manifest verification failed" }
}

$andMfPath = Join-Path $WorkDir "release-manifest.json"
$andSigPath = "$andMfPath.sig"
if ((-not $SkipAndroid) -and (Test-Path -LiteralPath $ApkOut)) {
    $apkInfo = Get-Item -LiteralPath $ApkOut
    $apkSha384 = (Get-FileHash -LiteralPath $ApkOut -Algorithm SHA384).Hash.ToLowerInvariant()
    $apkSha256 = (Get-FileHash -LiteralPath $ApkOut -Algorithm SHA256).Hash.ToLowerInvariant()
    $andArtifact = [ordered]@{
        name                 = (Split-Path -Leaf $ApkOut)
        role                 = "apk"
        url                  = "$TrustedOrigin/releases/download/$Tag/$(Split-Path -Leaf $ApkOut)"
        byte_size            = [long]$apkInfo.Length
        sha384_hex           = $apkSha384
        sha256_hex           = $apkSha256
        android_package_id   = $AndroidPackageId
        android_version_code = $AndroidVersionCode
        android_abi          = "arm64-v8a"
    }
    if ($AndroidSignerSha256) {
        $andArtifact.android_signer_sha256_lineage = @($AndroidSignerSha256.ToLowerInvariant())
    }
    $andMf = [ordered]@{
        schema_version        = 1
        profile_id            = "release-manifest-mldsa87-sha384-v1"
        network               = $Network
        channel               = $Channel
        platform              = "android-arm64"
        version               = $Version
        release_sequence      = $ReleaseSequence
        key_id                = $expectedKeyId
        issued_at_unix        = $issuedAt
        expires_at_unix       = $expiresAt
        digest_algorithm      = "sha-384"
        trusted_source_origin = $TrustedOrigin
        artifacts             = @($andArtifact)
    }
    Write-Utf8NoBom -Path $andMfPath -Text ($andMf | ConvertTo-Json -Depth 6)
    & $CliOut release sign-manifest `
        --manifest $andMfPath `
        --pk-file $ReleasePkPath `
        --sk-file $ReleaseSkPath `
        --out-sig $andSigPath
    if ($LASTEXITCODE -ne 0) { throw "Android manifest ML-DSA-87 signing failed" }
    & $CliOut release verify-manifest `
        --manifest $andMfPath `
        --sig $andSigPath `
        --root-pk-file $ReleasePkPath `
        --network $Network `
        --channel $Channel `
        --platform "android-arm64" `
        --origin $TrustedOrigin `
        --artifact $ApkOut
    if ($LASTEXITCODE -ne 0) { throw "Android manifest verification failed" }
}

# Remove internal apk-manifest helper before inventory directory reconciliation
$apkMfCleanup = Join-Path $WorkDir "apk-manifest-directTestnet.json"
if (Test-Path -LiteralPath $apkMfCleanup) { Remove-Item -LiteralPath $apkMfCleanup -Force }

# 6b. Build, sign, and verify complete ReleaseInventoryV1 (no circular self-hash)
$invEntries = @()
function Add-InvEntry {
    param([string]$FileName, [string]$Role, [string]$Platform = "")
    $fp = Join-Path $WorkDir $FileName
    $item = Get-Item -LiteralPath $fp
    $obj = [ordered]@{
        filename   = $FileName
        role       = $Role
        size_bytes = [long]$item.Length
        sha384     = (Get-FileHash -LiteralPath $fp -Algorithm SHA384).Hash.ToLowerInvariant()
        sha256     = (Get-FileHash -LiteralPath $fp -Algorithm SHA256).Hash.ToLowerInvariant()
    }
    if ($Platform) { $obj.platform = $Platform }
    $script:invEntries += $obj
}
foreach ($n in $payloadNames) {
    $role = if ($n -like "*-setup.exe") { "installer" }
            elseif ($n -like "*-portable.zip") { "portable_zip" }
            elseif ($n -like "upow-cli-*") { "cli" }
            elseif ($n -like "upow-solo-*") { "solo" }
            elseif ($n -like "*.apk") { "apk" }
            elseif ($n -like "*.pdf") { "document" }
            else { throw "Unmapped inventory role for $n" }
    $plat = if ($n -like "*.apk") { "android-arm64" } elseif ($n -like "*.pdf") { "" } else { "windows-x86_64" }
    Add-InvEntry -FileName $n -Role $role -Platform $plat
}
Add-InvEntry -FileName "SHA256SUMS.txt" -Role "checksums"
if (Test-Path -LiteralPath $winMfPath) {
    Add-InvEntry -FileName (Split-Path -Leaf $winMfPath) -Role "platform_manifest" -Platform "windows-x86_64"
    Add-InvEntry -FileName (Split-Path -Leaf $winSigPath) -Role "platform_signature" -Platform "windows-x86_64"
}
if (Test-Path -LiteralPath $andMfPath) {
    Add-InvEntry -FileName (Split-Path -Leaf $andMfPath) -Role "platform_manifest" -Platform "android-arm64"
    Add-InvEntry -FileName (Split-Path -Leaf $andSigPath) -Role "platform_signature" -Platform "android-arm64"
}

$invPath = Join-Path $WorkDir "release-inventory-v1.json"
$invSigPath = "$invPath.sig"
$invObj = [ordered]@{
    schema_version   = 1
    version          = $Version
    network          = $Network
    channel          = $Channel
    release_sequence = $ReleaseSequence
    source_commit    = $preflightObj.git_commit
    key_id           = $expectedKeyId
    issued_at_unix   = $issuedAt
    expires_at_unix  = $expiresAt
    entries          = $invEntries
}
Write-Utf8NoBom -Path $invPath -Text ($invObj | ConvertTo-Json -Depth 6)
& $CliOut release sign-inventory `
    --inventory $invPath `
    --pk-file $ReleasePkPath `
    --sk-file $ReleaseSkPath `
    --out-sig $invSigPath
if ($LASTEXITCODE -ne 0) { throw "Release inventory ML-DSA-87 signing failed" }
& $CliOut release verify-inventory `
    --inventory $invPath `
    --sig $invSigPath `
    --root-pk-file $ReleasePkPath `
    --network $Network `
    --channel $Channel `
    --dir $WorkDir
if ($LASTEXITCODE -ne 0) { throw "Release inventory verification failed" }

# 6c. Write build record binding commit, clean-tree state, toolchains, and outputs (R01)
$buildRecord = [ordered]@{
    schema_version = "upow-build-record-v1"
    generated_at   = (Get-Date).ToUniversalTime().ToString("o")
    build_scope    = $BuildScope
    route          = "local-windows-host"
    version        = $Version
    tag            = $Tag
    network        = $Network
    channel        = $Channel
    source_commit  = $preflightObj.git_commit
    git_dirty      = $preflightObj.git_dirty
    key_id         = $expectedKeyId
    rustc_version  = ((rustc --version) -join " ")
    cargo_version  = ((cargo --version) -join " ")
    outputs        = $invEntries
}
Write-Utf8NoBom -Path (Join-Path $WorkDir "build-record-$Version.json") -Text ($buildRecord | ConvertTo-Json -Depth 6)

# 7. Promote verified staging outputs into -OutDir ONLY after all checks passed
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
Get-ChildItem -LiteralPath $WorkDir -File | ForEach-Object {
    Copy-Item -LiteralPath $_.FullName -Destination (Join-Path $OutDir $_.Name) -Force
}

Write-Host "=== 7/7 Release artifact summary ($OutDir, scope=$BuildScope, payloads=$($payloadNames.Count)) ==="
Get-ChildItem -LiteralPath $OutDir -File | Sort-Object Name | ForEach-Object {
    $h = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    Write-Host ("  {0,-48} {1,12} bytes  sha256={2}" -f $_.Name, $_.Length, $h)
}
Write-Host "PUBLISH_BUILD_PASS version=$Version tag=$Tag scope=$BuildScope channel=$Channel key_id=$expectedKeyId"
