# U-PoW Android Build Script (O13 / PQ03)
# Defaults to unsigned release APK validation only (-UnsignedValidation).
# Automatic keystore generation has been removed: when -Sign is passed, the caller MUST
# supply an existing owner-controlled keystore; missing credentials fail closed.
param(
    [string]$OutDir = (Join-Path $env:TEMP "upow-1.0.9\android"),
    [ValidateSet("directTestnet", "playStore")]
    [string]$Flavor = "directTestnet",
    [switch]$Sign,
    [string]$KeystorePath,
    [string]$KeystorePassFile,
    [string]$KeyAlias = "upow-testnet",
    [string]$SdkRoot = "$env:LOCALAPPDATA\Android\Sdk",
    [string]$NdkVersion = "27.1.12297006",
    [string]$BuildToolsVersion = "35.0.0",
    [string]$JavaHome = "C:\Program Files\Java\jdk-21",
    [string]$GatewayHost,
    [string]$PilotProfilePath,
    [switch]$SkipDesktopCopy,
    [switch]$Offline
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$AndroidDir = Join-Path $RepoRoot "apps\android"
$RustDir = Join-Path $AndroidDir "rust"
$NdkBin = Join-Path $SdkRoot "ndk\$NdkVersion\toolchains\llvm\prebuilt\windows-x86_64\bin"
$ApkSigner = Join-Path $SdkRoot "build-tools\$BuildToolsVersion\apksigner.bat"
$ZipAlign = Join-Path $SdkRoot "build-tools\$BuildToolsVersion\zipalign.exe"

# Prefer repo Gradle wrapper; fall back to cached Gradle 8.11.1 only if wrapper JAR is absent.
$WrapperBat = Join-Path $AndroidDir "gradlew.bat"
$WrapperJar = Join-Path $AndroidDir "gradle\wrapper\gradle-wrapper.jar"
if ((Test-Path -LiteralPath $WrapperBat) -and (Test-Path -LiteralPath $WrapperJar)) {
    $GradleExe = $WrapperBat
} else {
    $gradleCandidates = @(Get-ChildItem "$env:USERPROFILE\.gradle\wrapper\dists\gradle-8.11.1-bin" -Filter "gradle.bat" -Recurse -ErrorAction SilentlyContinue)
    if ($gradleCandidates.Count -eq 0) { throw "Neither Gradle wrapper JAR nor cached Gradle 8.11.1 found" }
    $GradleExe = $gradleCandidates[0].FullName
    Write-Warning "Using cached Gradle 8.11.1 ($GradleExe); gradle-wrapper.jar not present."
}

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

# Fail closed if signing was requested without an existing keystore and password file.
if ($Sign) {
    if (-not $KeystorePath -or -not (Test-Path -LiteralPath $KeystorePath)) {
        throw "SIGNING_BLOCKED: -Sign requires an existing owner-controlled -KeystorePath. Automatic keystore generation is disabled."
    }
    if (-not $KeystorePassFile -or -not (Test-Path -LiteralPath $KeystorePassFile)) {
        throw "SIGNING_BLOCKED: -Sign requires an existing -KeystorePassFile."
    }
}

$FlavorCap = $Flavor.Substring(0, 1).ToUpperInvariant() + $Flavor.Substring(1)
$GradleTask = "assemble${FlavorCap}Release"
$GradleArgs = @($GradleTask, "--no-daemon")
if ($Offline) { $GradleArgs += "--offline" }
if ($GatewayHost) { $GradleArgs += "-PgatewayHost=$GatewayHost" }
if ($PilotProfilePath) {
    $PilotProfilePath = (Resolve-Path -LiteralPath $PilotProfilePath).ProviderPath
    $profile = Get-Content -LiteralPath $PilotProfilePath -Raw | ConvertFrom-Json
    $publicFields = @('schema_version', 'pilot_name', 'profile_version', 'network_profile',
        'expected_chain_id_hex', 'expected_genesis_id_hex', 'archive_peers', 'gateway_https_url',
        'vpn_mode', 'owner_label', 'issued_at_utc', 'profile_sha3_384')
    if ($profile.schema_version -ne 'upow-pilot-profile-v1' -or !$profile.profile_sha3_384 -or
        @($profile.PSObject.Properties.Name | Where-Object { $_ -cnotin $publicFields }).Count -gt 0) {
        throw 'Only the public upow-pilot-profile-v1 document may be bundled in an APK.'
    }
    $GradleArgs += "-PupowPilotProfile=$PilotProfilePath"
}

# 1. Cross-compile Rust cdylib for arm64-v8a (minSdk 26, 16 KiB ELF page alignment)
$env:JAVA_HOME = $JavaHome
$env:ANDROID_HOME = $SdkRoot
$env:ANDROID_SDK_ROOT = $SdkRoot
$env:CC_aarch64_linux_android = Join-Path $NdkBin "aarch64-linux-android26-clang.cmd"
$env:CXX_aarch64_linux_android = Join-Path $NdkBin "aarch64-linux-android26-clang++.cmd"
$env:AR_aarch64_linux_android = Join-Path $NdkBin "llvm-ar.exe"
$env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER = Join-Path $NdkBin "aarch64-linux-android26-clang.cmd"

Write-Host "=== 1/4 Building Rust libupow_android.so (aarch64-linux-android) ==="
$NativeFeatures = @("--no-default-features")
if ($Flavor -eq "directTestnet") { $NativeFeatures += @("--features", "direct-mining") }
cargo rustc @NativeFeatures --manifest-path (Join-Path $RustDir "Cargo.toml") --release --target aarch64-linux-android --locked -- `
    -C 'link-arg=-Wl,-z,max-page-size=16384' -C 'link-arg=-Wl,-z,common-page-size=16384'
if ($LASTEXITCODE -ne 0) { throw "Rust Android cross-compile failed" }

$SoSrc = Join-Path $RustDir "target\aarch64-linux-android\release\libupow_android.so"
$JniLibDir = Join-Path $AndroidDir "app\src\$Flavor\jniLibs\arm64-v8a"
New-Item -ItemType Directory -Force -Path $JniLibDir | Out-Null
Copy-Item -Force $SoSrc (Join-Path $JniLibDir "libupow_android.so")

# 2. Build unsigned release APK via Gradle
Write-Host "=== 2/4 Building Android $Flavor unsigned release APK ==="
"sdk.dir=$($SdkRoot.Replace('\','\\'))" | Set-Content -Path (Join-Path $AndroidDir "local.properties") -Encoding ASCII
Push-Location $AndroidDir
try {
    & $GradleExe @GradleArgs
    if ($LASTEXITCODE -ne 0) { throw "Gradle $GradleTask failed" }
} finally {
    Pop-Location
}
$UnsignedApk = Join-Path $AndroidDir "app\build\outputs\apk\$Flavor\release\app-$Flavor-release-unsigned.apk"
if (-not (Test-Path -LiteralPath $UnsignedApk)) { throw "Missing unsigned APK at $UnsignedApk" }

# 3. 16 KiB Zip-align (and optionally sign with explicitly provided external keystore)
$GradleText = Get-Content -LiteralPath (Join-Path $AndroidDir "app\build.gradle.kts") -Raw
$VersionName = if ($GradleText -match 'versionName\s*=\s*"([^"]+)"') { $matches[1] } else { "1.0.9" }
$VersionCode = if ($GradleText -match 'versionCode\s*=\s*(\d+)') { [int]$matches[1] } else { 10009 }
$FlavorTag = if ($Flavor -eq "playStore") { "-play" } else { "" }
$ApkStem = "upow-android-$VersionName$FlavorTag-arm64-v8a"
$AlignedApk = Join-Path $OutDir "$ApkStem-unsigned-aligned.apk"
if (Test-Path -LiteralPath $AlignedApk) { Remove-Item -Force $AlignedApk }

& $ZipAlign -P 16 -f 4 $UnsignedApk $AlignedApk
if ($LASTEXITCODE -ne 0) { throw "zipalign failed" }
& $ZipAlign -c -P 16 4 $AlignedApk
if ($LASTEXITCODE -ne 0) { throw "zipalign 16 KiB check failed" }

$CertSha256 = $null
$SigningStatus = "unsigned_validation_only"
if ($Sign) {
    Write-Host "=== 3/4 Signing APK with provided external keystore ==="
    $OutApk = Join-Path $OutDir "$ApkStem.apk"
    if (Test-Path -LiteralPath $OutApk) { Remove-Item -Force $OutApk }
    & $ApkSigner sign --ks $KeystorePath --ks-key-alias $KeyAlias --ks-pass "file:$KeystorePassFile" --out $OutApk $AlignedApk
    if ($LASTEXITCODE -ne 0) { throw "apksigner sign failed" }
    Remove-Item -Force $AlignedApk
    $CertInfo = (& $ApkSigner verify --print-certs $OutApk) -join "`n"
    if ($LASTEXITCODE -ne 0) { throw "apksigner verify failed" }
    $CertSha256 = if ($CertInfo -match "SHA-256 digest:\s*([0-9a-fA-F]+)") { $matches[1].ToLowerInvariant() } else { "unknown" }
    $SigningStatus = "externally_signed"
} else {
    Write-Host "=== 3/4 Unsigned validation mode (no keystore generated or used) ==="
    $OutApk = $AlignedApk
}

# 4. Write APK manifest
Write-Host "=== 4/4 Writing apk-manifest.json ==="
$ApkBytes = (Get-Item -LiteralPath $OutApk).Length
$ApkSha256 = (Get-FileHash -Algorithm SHA256 -Path $OutApk).Hash.ToLowerInvariant()
$ApkSha384 = (Get-FileHash -Algorithm SHA384 -Path $OutApk).Hash.ToLowerInvariant()
Add-Type -AssemblyName System.IO.Compression.FileSystem
$profileHash = $null
$apkZip = [System.IO.Compression.ZipFile]::OpenRead($OutApk)
try {
    $nativeEntry = $apkZip.GetEntry('lib/arm64-v8a/libupow_android.so')
    if (!$nativeEntry) { throw 'APK is missing lib/arm64-v8a/libupow_android.so.' }
    $nativeStream = $nativeEntry.Open()
    try {
        $SoSha = (Get-FileHash -InputStream $nativeStream -Algorithm SHA256).Hash.ToLowerInvariant()
    } finally {
        $nativeStream.Dispose()
    }
    $nativeCheck = $nativeEntry.Open()
    $nativeBuffer = [System.IO.MemoryStream]::new()
    try {
        $nativeCheck.CopyTo($nativeBuffer)
        $symbols = [System.Text.Encoding]::ASCII.GetString($nativeBuffer.ToArray())
        foreach ($name in @("nativePoolControl", "nativeVerifyReleaseManifest")) {
            if ($symbols.Contains("Java_local_upow_testnet1_UpowNative_$name") -ne ($Flavor -eq "directTestnet")) {
                throw "Incorrect packaged native flavor for $name"
            }
        }
        if ($symbols.Contains("nativeEvalRemoteWorkSlice")) { throw "Unexpected legacy solo entry point" }
    } finally {
        $nativeCheck.Dispose()
        $nativeBuffer.Dispose()
    }
    $profileEntry = $apkZip.GetEntry('assets/pilot-profile.json')
    if ([bool]$profileEntry -ne [bool]$PilotProfilePath) { throw 'APK pilot profile state is unexpected.' }
    if ($profileEntry) {
        $profileStream = $profileEntry.Open()
        try {
            $profileHash = (Get-FileHash -InputStream $profileStream -Algorithm SHA256).Hash.ToLowerInvariant()
            if ($profileHash -ne (Get-FileHash -LiteralPath $PilotProfilePath).Hash.ToLowerInvariant()) {
                throw 'APK pilot profile differs from the requested profile.'
            }
        } finally {
            $profileStream.Dispose()
        }
    }
} finally {
    $apkZip.Dispose()
}
$Commit = (git -C $RepoRoot rev-parse HEAD).Trim()
$Dirty = [bool]((git -C $RepoRoot status --porcelain))

$manifest = [ordered]@{
    schema_version           = "upow-android-apk-manifest-v2"
    generated_at_utc         = (Get-Date).ToUniversalTime().ToString("o")
    network_profile          = "UPOW-TESTNET-2"
    flavor                   = $Flavor
    mining_enabled           = ($Flavor -eq "directTestnet")
    self_update_enabled      = ($Flavor -eq "directTestnet")
    signing_status           = $SigningStatus
    git_commit               = $Commit
    git_dirty                = $Dirty
    app_id                   = if ($Flavor -eq "playStore") { "local.upow.testnet1.play" } else { "local.upow.testnet1" }
    version_name             = $VersionName
    version_code             = $VersionCode
    abi                      = "arm64-v8a"
    min_sdk                  = 26
    target_sdk               = 35
    compile_sdk              = 36
    ndk_version              = $NdkVersion
    zipalign_16kb_verified   = $true
    apk_file                 = (Split-Path -Leaf $OutApk)
    apk_bytes                = $ApkBytes
    apk_sha256               = $ApkSha256
    apk_sha384               = $ApkSha384
    native_lib_sha256        = $SoSha
    bundled_profile_sha256   = $profileHash
    signing_cert_sha256      = $CertSha256
}
$MfPath = Join-Path $OutDir "apk-manifest-$Flavor.json"
$manifest | ConvertTo-Json -Depth 4 | Set-Content -Path $MfPath -Encoding UTF8
Write-Host ("ANDROID_APK_PASS={0} flavor={1} status={2} bytes={3} sha256={4}" -f $OutApk, $Flavor, $SigningStatus, $ApkBytes, $ApkSha256.Substring(0, 16))
