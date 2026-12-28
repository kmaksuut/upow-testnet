param(
    [Parameter(Mandatory = $true)]
    [string]$OutDir,
    [string]$AndroidManifestPath = "",
    [string]$LeanProofDir = "",
    [string]$LeanCorpusPath = "",
    [string]$LeanAxiomsPath = "",
    [switch]$AllowDirtyDevOnly,
    [switch]$UseCleanWorktree,
    [switch]$Build
)

$ErrorActionPreference = "Stop"
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$FullOutDir = [System.IO.Path]::GetFullPath($OutDir)

# Manifest and SBOM MUST be written strictly outside the source tree.
$normRepo = $RepoRoot.TrimEnd("\", "/") + [System.IO.Path]::DirectorySeparatorChar
$normOut = $FullOutDir.TrimEnd("\", "/") + [System.IO.Path]::DirectorySeparatorChar
if ($normOut.StartsWith($normRepo, [System.StringComparison]::OrdinalIgnoreCase)) {
    throw "Refusing to write RC manifest inside source tree ($FullOutDir). Pass an external -OutDir."
}

New-Item -ItemType Directory -Force -Path $FullOutDir | Out-Null

$WorkDir = $RepoRoot
$TempWt = $null
try {
    if ($UseCleanWorktree) {
        $commitForWt = (git -C $RepoRoot rev-parse HEAD).Trim()
        $TempWt = Join-Path ([System.IO.Path]::GetTempPath()) ("upow-rc-wt-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
        git -c core.autocrlf=false -C $RepoRoot worktree add --detach $TempWt $commitForWt | Out-Null
        $WorkDir = $TempWt
    }

    $commitBefore = (git -C $WorkDir rev-parse HEAD).Trim()
    $shortCommit = (git -C $WorkDir rev-parse --short HEAD).Trim()
    $statusBefore = (git -C $WorkDir status --porcelain) -join "`n"
    $dirtyBefore = [bool]($statusBefore.Trim().Length -gt 0)

    if ($dirtyBefore -and -not $AllowDirtyDevOnly) {
        throw "Source checkout is dirty before build/manifest generation. Commit changes or use -UseCleanWorktree. Dirty files:`n$statusBefore"
    }

    $buildCommands = @()
    if ($Build) {
        Push-Location $WorkDir
        try {
            $buildCommands += "cargo build --release --locked --bin upow-cli"
            cargo build --release --locked --bin upow-cli
            if ($LASTEXITCODE -ne 0) { throw "upow-cli release build failed" }

            $sidecarDir = Join-Path $WorkDir "apps\desktop\src-tauri\binaries"
            New-Item -ItemType Directory -Force -Path $sidecarDir | Out-Null
            Copy-Item -Force "target\release\upow-cli.exe" (Join-Path $sidecarDir "upow-cli-x86_64-pc-windows-msvc.exe")

            Push-Location (Join-Path $WorkDir "apps\desktop")
            try {
                $buildCommands += "npm ci --no-audit --no-fund && npx tauri build --no-bundle -- --locked"
                npm ci --no-audit --no-fund
                if ($LASTEXITCODE -ne 0) { throw "npm ci failed" }
                npx tauri build --no-bundle -- --locked
                if ($LASTEXITCODE -ne 0) { throw "tauri build failed" }
            } finally {
                Pop-Location
            }
            Copy-Item -Force "target\release\upow-cli.exe" "apps\desktop\src-tauri\target\release\upow-cli-x86_64-pc-windows-msvc.exe"
        } finally {
            Pop-Location
        }
    } else {
        $buildCommands = @(
            "cargo build --release --locked --bin upow-cli",
            "npx tauri build --no-bundle -- --locked"
        )
    }

    $commitAfter = (git -C $WorkDir rev-parse HEAD).Trim()
    $statusAfter = (git -C $WorkDir status --porcelain) -join "`n"
    $dirtyAfter = [bool]($statusAfter.Trim().Length -gt 0)

    if (($commitBefore -ne $commitAfter) -or ($dirtyAfter -and -not $AllowDirtyDevOnly)) {
        throw "Source checkout changed or became dirty during build! before=$commitBefore after=$commitAfter dirty_after=$dirtyAfter`n$statusAfter"
    }

    function Get-DigestEntry([string]$BaseDir, [string]$RelPath) {
        $fp = Join-Path $BaseDir $RelPath
        if (-not (Test-Path $fp -PathType Leaf)) {
            throw "Missing required file for RC manifest: $fp"
        }
        $h = (Get-FileHash -Algorithm SHA256 -Path $fp).Hash.ToLowerInvariant()
        $sz = (Get-Item $fp).Length
        return [ordered]@{
            path   = $RelPath.Replace("\", "/")
            bytes  = $sz
            sha256 = $h
        }
    }

    function Get-ExternalDigestEntry([string]$FullPath, [string]$Name) {
        if (-not (Test-Path $FullPath -PathType Leaf)) {
            throw "Missing generated SBOM file: $FullPath"
        }
        $h = (Get-FileHash -Algorithm SHA256 -Path $FullPath).Hash.ToLowerInvariant()
        $sz = (Get-Item $FullPath).Length
        return [ordered]@{
            path   = $Name
            bytes  = $sz
            sha256 = $h
        }
    }

    # Generate SBOM snapshots strictly into external $FullOutDir
    $rootMetaRaw = cargo metadata --manifest-path (Join-Path $WorkDir "Cargo.toml") --locked --format-version 1
    $deskMetaRaw = cargo metadata --manifest-path (Join-Path $WorkDir "apps\desktop\src-tauri\Cargo.toml") --locked --format-version 1
    $rootMeta = $rootMetaRaw | ConvertFrom-Json
    $deskMeta = $deskMetaRaw | ConvertFrom-Json

    $sbomRootPath = Join-Path $FullOutDir "sbom-root.json"
    $sbomDeskPath = Join-Path $FullOutDir "sbom-desktop.json"
    $sbomNpmPath = Join-Path $FullOutDir "sbom-npm.json"

    [ordered]@{
        schema = "upow-cargo-sbom-v1"
        lockfile = "Cargo.lock"
        package_count = $rootMeta.packages.Count
        packages = @($rootMeta.packages | Sort-Object name, version | ForEach-Object {
            [ordered]@{ name = $_.name; version = $_.version; source = $_.source; license = $_.license }
        })
    } | ConvertTo-Json -Depth 5 | Set-Content -Path $sbomRootPath -Encoding UTF8

    [ordered]@{
        schema = "upow-cargo-sbom-v1"
        lockfile = "apps/desktop/src-tauri/Cargo.lock"
        package_count = $deskMeta.packages.Count
        packages = @($deskMeta.packages | Sort-Object name, version | ForEach-Object {
            [ordered]@{ name = $_.name; version = $_.version; source = $_.source; license = $_.license }
        })
    } | ConvertTo-Json -Depth 5 | Set-Content -Path $sbomDeskPath -Encoding UTF8

    $npmLockPath = Join-Path $WorkDir "apps\desktop\package-lock.json"
    $pyNpmScript = @"
import json, sys
lock_path, out_path = sys.argv[1], sys.argv[2]
with open(lock_path, 'r', encoding='utf-8') as f:
    data = json.load(f)
pkgs = []
for name, info in sorted((data.get('packages') or {}).items()):
    if name == '':
        continue
    pkgs.append({
        'path': name,
        'version': info.get('version'),
        'license': info.get('license'),
        'integrity': info.get('integrity'),
        'dev': bool(info.get('dev', False)),
    })
out = {
    'schema': 'upow-npm-sbom-v1',
    'lockfile': 'apps/desktop/package-lock.json',
    'package_count': len(pkgs),
    'packages': pkgs,
}
with open(out_path, 'w', encoding='utf-8', newline='\n') as f:
    json.dump(out, f, indent=2)
    f.write('\n')
"@
    python -c $pyNpmScript $npmLockPath $sbomNpmPath
    if ($LASTEXITCODE -ne 0) { throw "Failed to generate npm SBOM via python" }

    $artifactBase = if ($Build) { $WorkDir } else { $RepoRoot }
    $artifactRelPaths = @(
        "target/release/upow-cli.exe",
        "apps/desktop/src-tauri/target/release/upow-desktop.exe",
        "apps/desktop/src-tauri/target/release/upow-cli-x86_64-pc-windows-msvc.exe"
    )
    if ($Build -and $UseCleanWorktree) {
        $extArtifactsDir = Join-Path $FullOutDir "artifacts"
        foreach ($rel in $artifactRelPaths) {
            $src = Join-Path $artifactBase ($rel.Replace("/", [System.IO.Path]::DirectorySeparatorChar))
            $dst = Join-Path $extArtifactsDir ($rel.Replace("/", [System.IO.Path]::DirectorySeparatorChar))
            New-Item -ItemType Directory -Force -Path (Split-Path -Parent $dst) | Out-Null
            Copy-Item -Force $src $dst
        }
        $artifactBase = $extArtifactsDir
    }
    $artifacts = @($artifactRelPaths | ForEach-Object { Get-DigestEntry $artifactBase $_ })

    $locks = @(
        Get-DigestEntry $WorkDir "Cargo.lock"
        Get-DigestEntry $WorkDir "apps/desktop/src-tauri/Cargo.lock"
        Get-DigestEntry $WorkDir "apps/desktop/package-lock.json"
    )

    $vectors = @(Get-ChildItem -Path (Join-Path $WorkDir "vectors") -Filter "*.json" | Sort-Object Name | ForEach-Object {
        Get-DigestEntry $WorkDir ("vectors/" + $_.Name)
    })

    $consensusSpec = Get-DigestEntry $WorkDir "crates/upow-consensus/src/lib.rs"
    $genesisVec = Get-Content (Join-Path $WorkDir "vectors\appendix_b_genesis_vector.json") -Raw | ConvertFrom-Json
    $chainIdHex = [string]$genesisVec.chain_id
    $genesisIdHex = [string]$genesisVec.id
    if ([string]::IsNullOrWhiteSpace($chainIdHex) -or [string]::IsNullOrWhiteSpace($genesisIdHex)) {
        throw "Genesis vector is missing required chain_id or id field"
    }

    $targetTriple = (rustc -vV | Select-String "^host:\s*(.+)$").Matches[0].Groups[1].Value.Trim()
    $cleanVerified = (-not $dirtyBefore) -and (-not $dirtyAfter) -and ($commitBefore -eq $commitAfter)

    $androidEntry = $null
    if ($AndroidManifestPath -and (Test-Path $AndroidManifestPath -PathType Leaf)) {
        $am = Get-Content -Path $AndroidManifestPath -Raw | ConvertFrom-Json
        $androidEntry = [ordered]@{
            manifest_path       = $AndroidManifestPath.Replace("\", "/")
            manifest_sha256     = (Get-FileHash -Algorithm SHA256 -Path $AndroidManifestPath).Hash.ToLowerInvariant()
            app_id              = $am.app_id
            version_name        = $am.version_name
            version_code        = $am.version_code
            abi                 = $am.abi
            apk_file            = $am.apk_file
            apk_bytes           = $am.apk_bytes
            apk_sha256          = $am.apk_sha256
            native_lib_sha256   = $am.native_lib_sha256
            signing_cert_sha256 = $am.signing_cert_sha256
            git_commit          = $am.git_commit
        }
    }

    $leanEntry = $null
    if ($LeanProofDir -and (Test-Path $LeanProofDir -PathType Container)) {
        $leanCommit = "non_git_workspace"
        if (Test-Path (Join-Path $LeanProofDir ".git")) {
            $lc = (git -C $LeanProofDir rev-parse HEAD 2>$null)
            if ($lc) { $leanCommit = $lc.Trim() }
        }
        $leanTc = Join-Path $LeanProofDir "lean-toolchain"
        $leanVersion = if (Test-Path $leanTc -PathType Leaf) { (Get-Content $leanTc -Raw).Trim() } else { "unknown" }
        $leanEntry = [ordered]@{
            proof_repo_commit = $leanCommit
            lean_toolchain    = $leanVersion
            module            = "UPOW.Devnet08"
            corpus_sha256     = if ($LeanCorpusPath -and (Test-Path $LeanCorpusPath -PathType Leaf)) { (Get-FileHash -Algorithm SHA256 -Path $LeanCorpusPath).Hash.ToLowerInvariant() } else { $null }
            axioms_sha256     = if ($LeanAxiomsPath -and (Test-Path $LeanAxiomsPath -PathType Leaf)) { (Get-FileHash -Algorithm SHA256 -Path $LeanAxiomsPath).Hash.ToLowerInvariant() } else { $null }
            epistemology_note = "Model theorems PROVEN_IN_MODEL; Rust match TESTED_AGAINST_RUST; end-to-end Rust-Lean refinement OPEN (charon/aeneas/kani not installed on Windows host)."
        }
    }

    $manifest = [ordered]@{
        schema_version   = "upow-rc-manifest-v2"
        signing_status   = "unsigned_local_devnet_rc"
        generated_at_utc = (Get-Date).ToUniversalTime().ToString("o")
        target_triple    = $targetTriple
        network_profile  = "UPOW-DEVNET-0.8-A"
        chain_id_hex     = $chainIdHex
        genesis_id_hex   = $genesisIdHex
        source           = [ordered]@{
            git_commit              = $commitAfter
            git_short_commit        = $shortCommit
            git_dirty_before_build  = $dirtyBefore
            git_dirty_after_build   = $dirtyAfter
            clean_checkout_verified = $cleanVerified
            used_detached_worktree  = [bool]$UseCleanWorktree
        }
        tools            = [ordered]@{
            rustc_stable = (rustc --version).Trim()
            rustc_msrv   = (rustc +1.89.0 --version).Trim()
            cargo        = (cargo --version).Trim()
            cargo_audit  = (cargo audit --version).Trim()
            cargo_deny   = (cargo deny --version).Trim()
            node         = (node --version).Trim()
            npm          = (npm --version).Trim()
        }
        build_commands   = $buildCommands
        artifacts        = $artifacts
        android_apk      = $androidEntry
        lean_proof       = $leanEntry
        lockfiles        = $locks
        vectors          = $vectors
        consensus_contract = $consensusSpec
        sbom             = @(
            Get-ExternalDigestEntry $sbomRootPath "sbom-root.json"
            Get-ExternalDigestEntry $sbomDeskPath "sbom-desktop.json"
            Get-ExternalDigestEntry $sbomNpmPath "sbom-npm.json"
        )
        root_package_count    = $rootMeta.packages.Count
        desktop_package_count = $deskMeta.packages.Count
        verify_instructions   = "Run scripts/verify-rc-manifest.ps1 -ManifestPath <manifest.json> -RepoRoot <repo> [-ArtifactsDir <dir>] [-RunNegativeTests]. Release signing requires owner-supplied keys."
    }

    $manifestPath = Join-Path $FullOutDir "rc-manifest.json"
    $manifest | ConvertTo-Json -Depth 8 | Set-Content -Path $manifestPath -Encoding UTF8
    Write-Host ("RC_MANIFEST_V2_WROTE={0} commit={1} clean={2} artifacts={3} vectors={4} sboms=3" -f $manifestPath, $shortCommit, $cleanVerified, $artifacts.Count, $vectors.Count)
} finally {
    if ($TempWt -and (Test-Path $TempWt)) {
        git -C $RepoRoot worktree remove --force $TempWt 2>$null | Out-Null
    }
}
