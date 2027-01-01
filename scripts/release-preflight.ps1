# Authoritative Release Preflight Check for U-PoW (R01, R03)
# Verifies normalized version alignment across Cargo, Tauri, TCI, Installer, and Gradle.
# Optionally enforces strictly increasing SemVer and Android versionCode against previous release.
# Also checks clean-tree state and unoccupied staging directory when requested.
param(
    [string]$ExpectedVersion = "",
    [string]$PreviousVersion = "",
    [int]$PreviousVersionCode = 0,
    [string]$StagingDir = "",
    [string]$ApkManifestPath = "",
    [switch]$RequireCleanTree,
    [switch]$SkipAndroid
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path

function Parse-SemVer {
    param([string]$Raw)
    $s = $Raw.Trim()
    if ($s -match '^(desktop-v|android-v|v)') {
        throw "Tag prefix not permitted in SemVer version: '$Raw'"
    }
    $main = $s
    if ($s -match '^([^+]+)\+([0-9A-Za-z.-]+)$') {
        $main = $matches[1]
    } elseif ($s.Contains('+')) {
        throw "Invalid build metadata in version '$Raw'"
    }
    $core = $main
    $preParts = @()
    if ($main -match '^([^-]+)-(.+)$') {
        $core = $matches[1]
        $preStr = $matches[2]
        if ([string]::IsNullOrEmpty($preStr)) { throw "Empty prerelease in '$Raw'" }
        $preParts = $preStr.Split('.')
        foreach ($p in $preParts) {
            if ([string]::IsNullOrEmpty($p) -or $p -notmatch '^[0-9A-Za-z-]+$') {
                throw "Invalid prerelease identifier '$p' in '$Raw'"
            }
            if ($p -match '^[0-9]+$' -and $p.Length -gt 1 -and $p.StartsWith('0')) {
                throw "Leading zero in numeric prerelease identifier '$p' in '$Raw'"
            }
        }
    } elseif ($main.Contains('-')) {
        throw "Empty prerelease suffix in '$Raw'"
    }
    $nums = $core.Split('.')
    if ($nums.Count -ne 3) { throw "Version '$Raw' must be MAJOR.MINOR.PATCH" }
    foreach ($n in $nums) {
        if ($n -notmatch '^(0|[1-9][0-9]*)$') { throw "Non-canonical core integer '$n' in '$Raw'" }
    }
    return [pscustomobject]@{
        Major = [long]$nums[0]
        Minor = [long]$nums[1]
        Patch = [long]$nums[2]
        Pre   = $preParts
        Raw   = $s
    }
}

function Compare-SemVer {
    param([string]$A, [string]$B)
    $sa = Parse-SemVer $A
    $sb = Parse-SemVer $B
    if ($sa.Major -ne $sb.Major) { return [Math]::Sign($sa.Major - $sb.Major) }
    if ($sa.Minor -ne $sb.Minor) { return [Math]::Sign($sa.Minor - $sb.Minor) }
    if ($sa.Patch -ne $sb.Patch) { return [Math]::Sign($sa.Patch - $sb.Patch) }
    $pa = $sa.Pre.Count -gt 0
    $pb = $sb.Pre.Count -gt 0
    if (-not $pa -and -not $pb) { return 0 }
    if (-not $pa -and $pb) { return 1 }
    if ($pa -and -not $pb) { return -1 }
    $minLen = [Math]::Min($sa.Pre.Count, $sb.Pre.Count)
    for ($i = 0; $i -lt $minLen; $i++) {
        $ia = $sa.Pre[$i]
        $ib = $sb.Pre[$i]
        $na = $ia -match '^[0-9]+$'
        $nb = $ib -match '^[0-9]+$'
        if ($na -and $nb) {
            $d = [Math]::Sign([long]$ia - [long]$ib)
            if ($d -ne 0) { return $d }
        } elseif ($na -and -not $nb) {
            return -1
        } elseif (-not $na -and $nb) {
            return 1
        } else {
            $c = [string]::CompareOrdinal($ia, $ib)
            if ($c -ne 0) { return [Math]::Sign($c) }
        }
    }
    return [Math]::Sign($sa.Pre.Count - $sb.Pre.Count)
}

# 1. Resolve authoritative workspace version
$cargoToml = Get-Content -LiteralPath (Join-Path $RepoRoot "Cargo.toml") -Raw
if ($cargoToml -notmatch '(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"') {
    throw "PREFLIGHT_FAIL: Cannot read workspace.package.version from Cargo.toml"
}
$wsVersion = $matches[1].Trim()
$null = Parse-SemVer $wsVersion

if ($ExpectedVersion) {
    $null = Parse-SemVer $ExpectedVersion
    if ($ExpectedVersion.Trim() -ne $wsVersion) {
        throw "PREFLIGHT_FAIL: Requested version '$ExpectedVersion' != Cargo.toml workspace version '$wsVersion'"
    }
}

# 2. Check all component version declarations match exactly
$checks = @()
$desktopCargo = Get-Content -LiteralPath (Join-Path $RepoRoot "apps\desktop\src-tauri\Cargo.toml") -Raw
$dcVer = if ($desktopCargo -match '(?ms)^\[package\].*?^version\s*=\s*"([^"]+)"') { $matches[1].Trim() } else { "MISSING" }
$checks += [pscustomobject]@{ Component = "apps/desktop/src-tauri/Cargo.toml"; Version = $dcVer }

$tauriConf = Get-Content -LiteralPath (Join-Path $RepoRoot "apps\desktop\src-tauri\tauri.conf.json") -Raw | ConvertFrom-Json
$checks += [pscustomobject]@{ Component = "apps/desktop/src-tauri/tauri.conf.json"; Version = [string]$tauriConf.version }

$tciConf = Get-Content -LiteralPath (Join-Path $RepoRoot "apps\desktop\tci.config.json") -Raw | ConvertFrom-Json
$checks += [pscustomobject]@{ Component = "apps/desktop/tci.config.json"; Version = [string]$tciConf.version }

$instConf = Get-Content -LiteralPath (Join-Path $RepoRoot "apps\desktop\installer\src\installer.config.json") -Raw | ConvertFrom-Json
$checks += [pscustomobject]@{ Component = "apps/desktop/installer/src/installer.config.json"; Version = [string]$instConf.appVersion }

$androidVersionCode = 0
if (-not $SkipAndroid) {
    $gradle = Get-Content -LiteralPath (Join-Path $RepoRoot "apps\android\app\build.gradle.kts") -Raw
    $grVer = if ($gradle -match 'versionName\s*=\s*"([^"]+)"') { $matches[1].Trim() } else { "MISSING" }
    $androidVersionCode = if ($gradle -match 'versionCode\s*=\s*(\d+)') { [int]$matches[1] } else { 0 }
    if ($androidVersionCode -le 0) {
        throw "PREFLIGHT_FAIL: Invalid or missing Android versionCode in build.gradle.kts"
    }
    $checks += [pscustomobject]@{ Component = "apps/android/app/build.gradle.kts"; Version = $grVer }
    if ($ApkManifestPath) {
        if (-not (Test-Path -LiteralPath $ApkManifestPath)) {
            throw "PREFLIGHT_FAIL: ApkManifestPath not found: $ApkManifestPath"
        }
        $apkMf = Get-Content -LiteralPath $ApkManifestPath -Raw | ConvertFrom-Json
        $checks += [pscustomobject]@{ Component = "apk-manifest.version_name"; Version = [string]$apkMf.version_name }
        if ([int]$apkMf.version_code -ne $androidVersionCode) {
            throw "PREFLIGHT_FAIL: APK manifest version_code ($($apkMf.version_code)) != Gradle versionCode ($androidVersionCode)"
        }
    }
}

$mismatches = @($checks | Where-Object { $_.Version -ne $wsVersion })
if ($mismatches.Count -gt 0) {
    $detail = ($mismatches | ForEach-Object { "$($_.Component)=$($_.Version)" }) -join "; "
    throw "PREFLIGHT_FAIL: Version disagreement against Cargo.toml ($wsVersion): $detail"
}

# 3. Monotonic successor check when previous version/code is supplied
if ($PreviousVersion) {
    $cmp = Compare-SemVer $wsVersion $PreviousVersion
    if ($cmp -le 0) {
        throw "PREFLIGHT_FAIL: Successor version '$wsVersion' must be strictly higher than previous '$PreviousVersion'"
    }
}
if ($PreviousVersionCode -gt 0 -and -not $SkipAndroid) {
    if ($androidVersionCode -le $PreviousVersionCode) {
        throw "PREFLIGHT_FAIL: Android versionCode $androidVersionCode must exceed previous $PreviousVersionCode"
    }
}

# 4. Occupied staging dir check
if ($StagingDir -and (Test-Path -LiteralPath $StagingDir)) {
    $existing = @(Get-ChildItem -LiteralPath $StagingDir -Force)
    if ($existing.Count -gt 0) {
        throw "PREFLIGHT_FAIL: Staging directory is not empty ($($existing.Count) item(s)): $StagingDir"
    }
}

# 5. Git clean-tree check
$gitCommit = (git -C $RepoRoot rev-parse HEAD).Trim()
$gitDirty = [bool]((git -C $RepoRoot status --porcelain))
if ($RequireCleanTree -and $gitDirty) {
    throw "PREFLIGHT_FAIL: Working tree is dirty at commit $gitCommit"
}

$result = [ordered]@{
    ok                   = $true
    version              = $wsVersion
    android_version_code = if ($SkipAndroid) { $null } else { $androidVersionCode }
    git_commit           = $gitCommit
    git_dirty            = $gitDirty
    checked_components   = $checks
}
Write-Output ($result | ConvertTo-Json -Depth 5)
