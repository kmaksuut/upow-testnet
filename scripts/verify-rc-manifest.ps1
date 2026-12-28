param(
    [Parameter(Mandatory = $true)]
    [string]$ManifestPath,
    [string]$RepoRoot = "",
    [string]$ArtifactsDir = "",
    [string]$ExpectedCommit = "",
    [switch]$RequireCleanCheckout,
    [switch]$UseCleanWorktree,
    [switch]$RunNegativeTests
)

$ErrorActionPreference = "Stop"
if (-not $RepoRoot) {
    $RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
}
$FullManifest = (Resolve-Path $ManifestPath).Path
$ManifestDir = Split-Path -Parent $FullManifest
if (-not $ArtifactsDir) {
    $ArtifactsDir = $RepoRoot
}

function Verify-SingleFile([string]$BaseDir, $Entry, [string]$Label) {
    $fp = Join-Path $BaseDir ($Entry.path.Replace("/", [System.IO.Path]::DirectorySeparatorChar))
    if (-not (Test-Path $fp -PathType Leaf)) {
        throw "VERIFY_FAIL [$Label]: missing file $($Entry.path) at $fp"
    }
    $actualBytes = (Get-Item $fp).Length
    if ($actualBytes -ne [int64]$Entry.bytes) {
        throw "VERIFY_FAIL [$Label]: byte length mismatch for $($Entry.path) (expected=$($Entry.bytes) actual=$actualBytes)"
    }
    # Primary hash: PowerShell Get-FileHash
    $h1 = (Get-FileHash -Algorithm SHA256 -Path $fp).Hash.ToLowerInvariant()
    # Independent second tool confirmation: Python hashlib.sha256
    $h2 = (python -c "import hashlib,sys; print(hashlib.sha256(open(sys.argv[1],'rb').read()).hexdigest())" $fp).Trim().ToLowerInvariant()
    if ($h1 -ne $h2) {
        throw "VERIFY_FAIL [$Label]: dual-tool hash disagreement for $($Entry.path) (ps=$h1 py=$h2)"
    }
    if ($h1 -ne $Entry.sha256.ToLowerInvariant()) {
        throw "VERIFY_FAIL [$Label]: SHA-256 mismatch for $($Entry.path) (expected=$($Entry.sha256) actual=$h1)"
    }
}

function Invoke-ManifestCheck([string]$MfPath, [string]$BaseRepo, [string]$BaseArtifacts, [string]$ExpCommit, [bool]$ReqClean) {
    $m = Get-Content -Path $MfPath -Raw | ConvertFrom-Json
    $mfDir = Split-Path -Parent $MfPath
    if ($m.schema_version -ne "upow-rc-manifest-v2") {
        throw "VERIFY_FAIL: unexpected schema_version $($m.schema_version)"
    }
    if ($m.network_profile -ne "UPOW-DEVNET-0.8-A") {
        throw "VERIFY_FAIL: unexpected network_profile $($m.network_profile)"
    }
    if ([string]::IsNullOrWhiteSpace([string]$m.chain_id_hex)) {
        throw "VERIFY_FAIL: chain_id_hex is missing or empty"
    }
    if ([string]::IsNullOrWhiteSpace([string]$m.genesis_id_hex)) {
        throw "VERIFY_FAIL: genesis_id_hex is missing or empty"
    }
    if ($ExpCommit -and ($m.source.git_commit -ne $ExpCommit)) {
        throw "VERIFY_FAIL: git_commit mismatch (expected=$ExpCommit actual=$($m.source.git_commit))"
    }
    if ($ReqClean -and (-not $m.source.clean_checkout_verified -or $m.source.git_dirty_before_build -or $m.source.git_dirty_after_build)) {
        throw "VERIFY_FAIL: manifest is not from a verified clean checkout"
    }
    foreach ($a in $m.artifacts) { Verify-SingleFile $BaseArtifacts $a "artifact" }
    foreach ($l in $m.lockfiles) { Verify-SingleFile $BaseRepo $l "lockfile" }
    foreach ($v in $m.vectors) { Verify-SingleFile $BaseRepo $v "vector" }
    Verify-SingleFile $BaseRepo $m.consensus_contract "consensus_contract"
    foreach ($s in $m.sbom) { Verify-SingleFile $mfDir $s "sbom" }
    if ($m.android_apk -and $m.android_apk.manifest_path -and (Test-Path $m.android_apk.manifest_path -PathType Leaf)) {
        $amSha = (Get-FileHash -Algorithm SHA256 -Path $m.android_apk.manifest_path).Hash.ToLowerInvariant()
        if ($amSha -ne ([string]$m.android_apk.manifest_sha256).ToLowerInvariant()) {
            throw "VERIFY_FAIL [android_apk]: apk-manifest.json SHA-256 mismatch"
        }
    }
    return $m
}

$SourceRoot = $RepoRoot
$TempWt = $null
try {
    if ($UseCleanWorktree) {
        $mfRaw = Get-Content -Path $FullManifest -Raw | ConvertFrom-Json
        $wtCommit = [string]$mfRaw.source.git_commit
        if ([string]::IsNullOrWhiteSpace($wtCommit)) {
            throw "VERIFY_FAIL: manifest missing source.git_commit for -UseCleanWorktree"
        }
        $TempWt = Join-Path ([System.IO.Path]::GetTempPath()) ("upow-rc-ver-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
        git -c core.autocrlf=false -C $RepoRoot worktree add --detach $TempWt $wtCommit | Out-Null
        $SourceRoot = $TempWt
    }

    $verified = Invoke-ManifestCheck $FullManifest $SourceRoot $ArtifactsDir $ExpectedCommit ([bool]$RequireCleanCheckout)
    Write-Host ("RC_MANIFEST_VERIFY_PASS commit={0} clean={1} dual_hash_confirmed=true artifacts={2} vectors={3} sboms={4} chain_id={5} genesis_id={6}" -f $verified.source.git_short_commit, $verified.source.clean_checkout_verified, $verified.artifacts.Count, $verified.vectors.Count, $verified.sbom.Count, $verified.chain_id_hex.Substring(0, 8), $verified.genesis_id_hex.Substring(0, 8))

    if ($RunNegativeTests) {
        $tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("upow-rc-neg-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
        New-Item -ItemType Directory -Force -Path $tmp | Out-Null
        try {
            # Copy manifest + SBOMs + referenced files into temp mirror
            $tmpMf = Join-Path $tmp "rc-manifest.json"
            Copy-Item -Force $FullManifest $tmpMf
            foreach ($s in $verified.sbom) {
                Copy-Item -Force (Join-Path $ManifestDir $s.path) (Join-Path $tmp $s.path)
            }
            $mirrorRepo = Join-Path $tmp "repo"
            foreach ($item in @($verified.artifacts)) {
                $dst = Join-Path $mirrorRepo ($item.path.Replace("/", [System.IO.Path]::DirectorySeparatorChar))
                New-Item -ItemType Directory -Force -Path (Split-Path -Parent $dst) | Out-Null
                Copy-Item -Force (Join-Path $ArtifactsDir ($item.path.Replace("/", [System.IO.Path]::DirectorySeparatorChar))) $dst
            }
            foreach ($item in @($verified.lockfiles) + @($verified.vectors) + @($verified.consensus_contract)) {
                $dst = Join-Path $mirrorRepo ($item.path.Replace("/", [System.IO.Path]::DirectorySeparatorChar))
                New-Item -ItemType Directory -Force -Path (Split-Path -Parent $dst) | Out-Null
                Copy-Item -Force (Join-Path $SourceRoot ($item.path.Replace("/", [System.IO.Path]::DirectorySeparatorChar))) $dst
            }

            # Negative test 1: wrong commit MUST fail
            $neg1Ok = $false
            try { Invoke-ManifestCheck $tmpMf $mirrorRepo $mirrorRepo "0000000000000000000000000000000000000000" $false | Out-Null } catch { $neg1Ok = $true }
            if (-not $neg1Ok) { throw "NEGATIVE_TEST_FAIL: wrong commit was not rejected" }

            # Negative test 2: tampered artifact byte MUST fail
            $firstArt = Join-Path $mirrorRepo ($verified.artifacts[0].path.Replace("/", [System.IO.Path]::DirectorySeparatorChar))
            $origBytes = [System.IO.File]::ReadAllBytes($firstArt)
            $origBytes[0] = $origBytes[0] -bxor 0xFF
            [System.IO.File]::WriteAllBytes($firstArt, $origBytes)
            $neg2Ok = $false
            try { Invoke-ManifestCheck $tmpMf $mirrorRepo $mirrorRepo "" $false | Out-Null } catch { $neg2Ok = $true }
            if (-not $neg2Ok) { throw "NEGATIVE_TEST_FAIL: tampered artifact was not rejected" }

            # Negative test 3: missing artifact MUST fail
            Remove-Item -Force $firstArt
            $neg3Ok = $false
            try { Invoke-ManifestCheck $tmpMf $mirrorRepo $mirrorRepo "" $false | Out-Null } catch { $neg3Ok = $true }
            if (-not $neg3Ok) { throw "NEGATIVE_TEST_FAIL: missing artifact was not rejected" }

            Write-Host "RC_MANIFEST_NEGATIVE_TESTS_PASS wrong_commit=rejected tampered_artifact=rejected missing_artifact=rejected"
        } finally {
            Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
        }
    }
} finally {
    if ($TempWt -and (Test-Path $TempWt)) {
        git -C $RepoRoot worktree remove --force $TempWt 2>$null | Out-Null
    }
}
