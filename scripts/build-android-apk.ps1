param(
    [string]$OutDir = (Join-Path $env:TEMP "upow-1.0.0\android"),
    [string]$KeystoreDir = (Join-Path $env:LOCALAPPDATA "upow-testnet-signing"),
    [string]$SdkRoot = "$env:LOCALAPPDATA\Android\Sdk",
    [string]$NdkVersion = "27.1.12297006",
    [string]$BuildToolsVersion = "35.0.0",
    [string]$JavaHome = "C:\Program Files\Java\jdk-21",
    [string]$GatewayHost,
    [string]$PilotProfilePath,
    [ValidateSet("directTestnet", "playStore")]
    [string]$Flavor = "directTestnet",
    [switch]$SkipDesktopCopy
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$AndroidDir = Join-Path $RepoRoot "apps\android"
$RustDir = Join-Path $AndroidDir "rust"
$NdkBin = Join-Path $SdkRoot "ndk\$NdkVersion\toolchains\llvm\prebuilt\windows-x86_64\bin"
$ApkSigner = Join-Path $SdkRoot "build-tools\$BuildToolsVersion\apksigner.bat"
$ZipAlign = Join-Path $SdkRoot "build-tools\$BuildToolsVersion\zipalign.exe"
$KeyTool = Join-Path $JavaHome "bin\keytool.exe"

$gradleCandidates = @(Get-ChildItem "$env:USERPROFILE\.gradle\wrapper\dists\gradle-8.11.1-bin" -Filter "gradle.bat" -Recurse -ErrorAction SilentlyContinue)
if ($gradleCandidates.Count -eq 0) { throw "Cached Gradle 8.11.1 not found under ~/.gradle/wrapper/dists" }
$GradleBat = $gradleCandidates[0].FullName

New-Item -ItemType Directory -Force -Path $OutDir, $KeystoreDir | Out-Null
$GradleTask = if ($Flavor -eq "playStore") { "assemblePlayStoreRelease" } else { "assembleDirectTestnetRelease" }
$GradleArgs = @($GradleTask, '--no-daemon')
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

# 1. Cross-compile Rust cdylib for arm64-v8a (minSdk 26)
$env:JAVA_HOME = $JavaHome
$env:ANDROID_HOME = $SdkRoot
$env:ANDROID_SDK_ROOT = $SdkRoot
$env:CC_aarch64_linux_android = Join-Path $NdkBin "aarch64-linux-android26-clang.cmd"
$env:CXX_aarch64_linux_android = Join-Path $NdkBin "aarch64-linux-android26-clang++.cmd"
$env:AR_aarch64_linux_android = Join-Path $NdkBin "llvm-ar.exe"
$env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER = Join-Path $NdkBin "aarch64-linux-android26-clang.cmd"

Write-Host "=== 1/4 Building Rust libupow_android.so (aarch64-linux-android) ==="
cargo rustc --manifest-path (Join-Path $RustDir "Cargo.toml") --release --target aarch64-linux-android --locked -- `
    -C 'link-arg=-Wl,-z,max-page-size=16384' -C 'link-arg=-Wl,-z,common-page-size=16384'
if ($LASTEXITCODE -ne 0) { throw "Rust Android cross-compile failed" }

$SoSrc = Join-Path $RustDir "target\aarch64-linux-android\release\libupow_android.so"
$JniLibDir = Join-Path $AndroidDir "app\src\main\jniLibs\arm64-v8a"
New-Item -ItemType Directory -Force -Path $JniLibDir | Out-Null
Copy-Item -Force $SoSrc (Join-Path $JniLibDir "libupow_android.so")

# 2. Build unsigned release APK via cached Gradle 8.11.1
Write-Host "=== 2/4 Building Android release APK via Gradle 8.11.1 ==="
"sdk.dir=$($SdkRoot.Replace('\','\\'))" | Set-Content -Path (Join-Path $AndroidDir "local.properties") -Encoding ASCII
Push-Location $AndroidDir
try {
    & $GradleBat @GradleArgs
    if ($LASTEXITCODE -ne 0) { throw "Gradle $GradleTask failed" }
} finally {
    Pop-Location
}
$UnsignedApk = Join-Path $AndroidDir "app\build\outputs\apk\$Flavor\release\app-$Flavor-release-unsigned.apk"
if (-not (Test-Path $UnsignedApk)) { throw "Missing unsigned APK at $UnsignedApk" }

# 3. Align & sign with owner-controlled repo-external testnet keystore
Write-Host "=== 3/4 Aligning & signing APK (external keystore) ==="
$KsPath = Join-Path $KeystoreDir "upow-testnet.jks"
$PassPath = Join-Path $KeystoreDir "upow-testnet.pass"
if (-not (Test-Path $KsPath)) {
    $rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
    $b = New-Object byte[] 24; $rng.GetBytes($b); $rng.Dispose()
    $pass = -join ($b | ForEach-Object { $_.ToString("x2") })
    [System.IO.File]::WriteAllText($PassPath, $pass, [System.Text.UTF8Encoding]::new($false))
    & $KeyTool -genkeypair -v -keystore $KsPath -storetype JKS -alias upow-testnet `
        -keyalg RSA -keysize 2048 -validity 3650 -storepass:file $PassPath -keypass:file $PassPath `
        -dname "CN=U-PoW Testnet, O=UPOW" | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "keytool failed" }
}
$GradleText = Get-Content -LiteralPath (Join-Path $AndroidDir "app\build.gradle.kts") -Raw
$VersionName = if ($GradleText -match 'versionName\s*=\s*"([^"]+)"') { $matches[1] } else { "1.0.0" }
$VersionCode = if ($GradleText -match 'versionCode\s*=\s*(\d+)') { [int]$matches[1] } else { 10000 }
$ApkStem = if ($Flavor -eq "playStore") { "upow-android-$VersionName-play-arm64-v8a" } else { "upow-android-$VersionName-arm64-v8a" }
$AlignedApk = Join-Path $OutDir "$ApkStem-aligned.apk"
$SignedApk = Join-Path $OutDir "$ApkStem.apk"
if (Test-Path $AlignedApk) { Remove-Item -Force $AlignedApk }
if (Test-Path $SignedApk) { Remove-Item -Force $SignedApk }

& $ZipAlign -P 16 -f 4 $UnsignedApk $AlignedApk
if ($LASTEXITCODE -ne 0) { throw "zipalign failed" }
& $ApkSigner sign --ks $KsPath --ks-key-alias upow-testnet --ks-pass "file:$PassPath" --out $SignedApk $AlignedApk
if ($LASTEXITCODE -ne 0) { throw "apksigner sign failed" }
Remove-Item -Force $AlignedApk

$CertInfo = (& $ApkSigner verify --print-certs $SignedApk) -join "`n"
if ($LASTEXITCODE -ne 0) { throw "apksigner verify failed" }
$CertSha256 = if ($CertInfo -match "SHA-256 digest:\s*([0-9a-fA-F]+)") { $matches[1].ToLowerInvariant() } else { "unknown" }

# 4. Write APK manifest
Write-Host "=== 4/4 Writing apk-manifest.json ==="
$ApkBytes = (Get-Item $SignedApk).Length
$ApkSha = (Get-FileHash -Algorithm SHA256 -Path $SignedApk).Hash.ToLowerInvariant()
Add-Type -AssemblyName System.IO.Compression.FileSystem
$profileHash = $null
$apkZip = [System.IO.Compression.ZipFile]::OpenRead($SignedApk)
try {
    $nativeEntry = $apkZip.GetEntry('lib/arm64-v8a/libupow_android.so')
    if (!$nativeEntry) { throw 'Signed APK is missing the Android Rust library.' }
    $nativeStream = $nativeEntry.Open()
    try {
        $SoSha = (Get-FileHash -InputStream $nativeStream -Algorithm SHA256).Hash.ToLowerInvariant()
    } finally {
        $nativeStream.Dispose()
    }
    $profileEntry = $apkZip.GetEntry('assets/pilot-profile.json')
    if ([bool]$profileEntry -ne [bool]$PilotProfilePath) { throw 'APK pilot profile state is unexpected.' }
    if ($profileEntry) {
        $profileStream = $profileEntry.Open()
        try {
            $profileHash = (Get-FileHash -InputStream $profileStream -Algorithm SHA256).Hash.ToLowerInvariant()
            if ($profileHash -ne (Get-FileHash -LiteralPath $PilotProfilePath).Hash) {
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

$manifest = [ordered]@{
    schema_version           = "upow-android-apk-manifest-v1"
    generated_at_utc         = (Get-Date).ToUniversalTime().ToString("o")
    network_profile          = "UPOW-TESTNET-2"
    flavor                   = $Flavor
    mining_enabled           = ($Flavor -eq "directTestnet")
    signing_status           = "testnet_signature"
    git_commit               = $Commit
    git_dirty                = $true
    app_id                   = "local.upow.testnet1"
    version_name             = $VersionName
    version_code             = $VersionCode
    abi                      = "arm64-v8a"
    min_sdk                  = 26
    target_sdk               = 35
    compile_sdk              = 36
    ndk_version              = $NdkVersion
    apk_file                 = (Split-Path -Leaf $SignedApk)
    apk_bytes                = $ApkBytes
    apk_sha256               = $ApkSha
    native_lib_sha256        = $SoSha
    bundled_profile_sha256   = $profileHash
    signing_cert_sha256      = $CertSha256
    keystore_location        = "repo-external (%LOCALAPPDATA%\upow-testnet-signing\upow-testnet.jks)"
    install_command          = "adb install -r $(Split-Path -Leaf $SignedApk)"
}
$MfPath = Join-Path $OutDir "apk-manifest.json"
$manifest | ConvertTo-Json -Depth 4 | Set-Content -Path $MfPath -Encoding UTF8
Write-Host ("ANDROID_APK_PASS={0} bytes={1} sha256={2} cert={3}" -f $SignedApk, $ApkBytes, $ApkSha.Substring(0, 16), $CertSha256.Substring(0, 16))
if (-not $SkipDesktopCopy) {
    $DesktopDir = [Environment]::GetFolderPath("Desktop")
    if ($DesktopDir -and (Test-Path -LiteralPath $DesktopDir)) {
        $ResolvedOut = (Resolve-Path -LiteralPath $OutDir).ProviderPath.TrimEnd('\', '/')
        $ResolvedDesktop = (Resolve-Path -LiteralPath $DesktopDir).ProviderPath.TrimEnd('\', '/')
        if ($ResolvedOut -ine $ResolvedDesktop) {
            $DesktopApk = Join-Path $DesktopDir (Split-Path -Leaf $SignedApk)
            Copy-Item -LiteralPath $SignedApk -Destination $DesktopApk -Force
            Write-Host ("DESKTOP_APK_COPY={0}" -f $DesktopApk)
        }
    }
}
