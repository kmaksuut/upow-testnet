# Release Verification, Inventory Compatibility & Client Migration Guide

**Active Network:** `UPOW-TESTNET-2` · **Current Branch Version:** `1.0.9` · **Mainnet:** NO-GO

This maintained document defines offline verification, the signed release inventory format (`ReleaseInventoryV1`), and the upgrade migration path for existing client cohorts without weakening signature or rollback enforcement.

---

## 1. Historical Baseline & Authenticated Inventory Scope (R01, R02)

The published `v1.0.8` prerelease (GitHub release ID `505505722`) contains 11 downloadable files:
- Signed by `release-manifest-beta-windows-x86_64.json` + `.sig`: `upow-desktop-1.0.8-x64-setup.exe` (role: `installer`)
- Signed by `release-manifest.json` + `.sig`: `upow-android-1.0.8-arm64-v8a.apk` (role: `apk`)
- Covered by `SHA256SUMS.txt` only (NOT included in the two historical v1 platform manifests):
  - `upow-cli-1.0.8-windows-x64.exe`
  - `upow-desktop-1.0.8-windows-x64-portable.zip`
  - `upow-solo-1.0.8-windows-x64.exe`
  - `upow-whitepaper-1.0.8.pdf`

Both historical platform manifests declare beta channel, sequence `1798732833`, and key ID `dd786d5f0449f8d6deef1659825ddc3dccd1f0da1d807a73fad7015fb221261c`. These historical files are preserved untouched; retroactive signed entries are never claimed for them.

### Going Forward: `release-inventory-v1.json` + `.sig`

| Artifact / Client | Compatibility | Notes |
| --- | --- | --- |
| v1 Desktop updater | Compatible (unchanged) | Continues consuming `release-manifest-<channel>-windows-x86_64.json` + `.sig` (`installer` role only). |
| v1 Android Direct updater | Compatible (unchanged) | Continues consuming `release-manifest.json` + `.sig` (or channel-qualified manifest, `apk` role only). |
| Successor offline verifier (`upow-cli release verify-inventory`) | Full coverage | Verifies exact case-sensitive filename, role (`installer`, `portable_zip`, `cli`, `solo`, `apk`, `document`, `checksums`, `platform_manifest`, `platform_signature`), byte size, FIPS 180-4 SHA-384, and SHA-256 without circular self-hashing. Rejects missing entries, duplicates, and unexpected leftover files. |
| Standalone CLI & portable ZIP | Verified independently | Verify via `release-inventory-v1.json` using a previously authenticated verifier and an independently approved `approved-release-root.hex` — never treat a newly downloaded CLI as its own sole root of trust. |

---

## 2. Digest & Key-ID Terminology (R04)

| Purpose | Algorithm | Identifier |
| --- | --- | --- |
| Release manifest / inventory artifact digest | FIPS 180-4 **SHA-384** (SHA-2) | `"digest_algorithm": "sha-384"` |
| Informational checksum file (`SHA256SUMS.txt`) | FIPS 180-4 SHA-256 | Lowercase 64-hex |
| Release manifest / inventory signature | FIPS 204 **ML-DSA-87** | Context `UPOW-RELEASE-MANIFEST-v1` / `UPOW-RELEASE-INVENTORY-v1` |
| Release signing `key_id` | **SHA3-256** | `sha3_256("UPOW-KEY-ID-v1" \|\| raw_mldsa87_pk)` |
| Consensus / backup / P2Pool commitments | **SHA3-384** | Protocol-domain separated |
| Windows installer SFX V4 hybrid signature | Ed25519 + FIPS 204 ML-DSA-65 | Checked independently via `tci cert verify` |

---

## 3. Client Migration Matrix to a Verified Successor Build (R01)

Successor builds **must** pass `scripts/release-preflight.ps1` with a strictly higher SemVer version and strictly increasing Android `versionCode`. Clients never accept an arbitrary new key or perform an automatic same-version reinstall.

| Installed Client Cohort | In-App Upgrade Path | Manual Upgrade & Recovery Path |
| --- | --- | --- |
| Builds with **no embedded root** (e.g., `v1.0.8` tag APK) | **Fail-closed (blocked by design).** Client refuses self-install rather than accepting unauthenticated updates. | Back up wallet recovery codes (`UPOW-REC-v1`) + keystore files. Download successor package from official GitHub Releases, verify ML-DSA-87 signature + SHA-384 + (Windows) `tci cert verify` offline against approved root, then install manually over the existing package ID. |
| Builds with **prior approved root `dd786d5f…`** (HEAD `b60013ad`) | Eligible for in-app update to any strictly newer successor signed by `dd786d5f…` (or a key explicitly authorized via `PolicyFloorState` rotation signed by `dd786d5f…`). | If a signature fails or key rotation occurs without overlap, verify offline and upgrade manually after backing up wallet data. |
| Clients **already up to date** | Reports up-to-date; no download or reinstall prompt is offered. | Re-verify current installation offline if desired without calling `--commit-floor`. |
| **Google Play Store** Android build (`local.upow.testnet1.play`) | Store-managed only (`ALLOW_SELF_UPDATE = false`, `MINING_ENABLED = false`). | Wait for Play Store update rollout; never sideload a Direct APK over a Play package ID (distinct package IDs). |

---

## 4. Failed-Install Recovery Plan (Data & Floor Preservation)

1. **Preserve wallet data:** Desktop keystores and chain DB under `%LOCALAPPDATA%\upow-testnet-2` and Android files under app-private storage are never removed by updater failures.
2. **Never lower a trusted floor:** If an installer/APK launch fails, is canceled, or fails post-handoff verification, the anti-rollback floor (`update_policy_floor.json` / `upow_update_policy_floor_v1`) remains at its prior value. Clear any pending handoff record only after inspecting actual installed version.
3. **Retry idempotently:** Re-run Verify → Install using the same verified staged artifact if the OS installer was canceled or blocked, or re-download from the official release page and re-verify offline.
4. **Restore if corrupted:** Restore from an encrypted `UPOW-REC-v1` backup or `backup-v2` archive (verified via pinned `SHA3-384` under `RestoreTrustPolicy::ExplicitLocalTrust`).

## Closed-pilot successor checklist

The current 1.0.9 work is tracked in [EVIDENCE-REPORT-1.0.9.md](EVIDENCE-REPORT-1.0.9.md). The package versions still identify the development baseline. Only a reviewed, signed successor can be offered through the updater.

1. Create two clean builds from the same source revision with the same pinned toolchain. Run the web builder once normally and again with --offline --check-rebuild to compare independent targets. On the designated release builder, use --fresh --require-match to compare with tracked modules. Stop on any mismatch. Regenerate the dependency inventory and per-artifact SBOMs. Verify the final package digests and signatures independently.
2. Rehearse both installer handoff and a clean Windows installation. For each Android distribution inspect the final signed APK, confirm signer lineage and versionCode, and check that only Direct contains the native pool control, foreground mining service and installer. Test application restart, interruption and wallet recovery with segregated test accounts.
3. Drain all miners and check the operator recovery bundle using [POOL-PILOT.md](POOL-PILOT.md). Upgrade the pilot transport as a group. Verify the pinned identity, fallback address and first reward outputs before admission. Version 3 requires explicit renegotiation. No protocol change authorizes changing the underlying chain.
4. Record the service unit, binary and asset digests, data paths, active tip and cumulative work from two observers. Keep an encrypted consistent backup outside the deployment path. Rehearse a restore on an isolated node and run strict replay against that backup. Compare state fingerprints before continuing. Keep private records out of Git.
5. With verified host identity and scoped deployment access, stage a separate release directory on the intended host. Check it through loopback before moving the service pointer. Keep ingress closed while verifying node, proxy limits, authenticated links, website routes, read-only statistics and signed asset availability. Canary on an explicitly enrolled test worker. Roll back compatible binaries and configuration on discrepancies, keeping state and anti-rollback floors intact.
6. Record a separate opening decision for 1.1.0. Only after an explicit go-live, begin 168 continuous hours of monitoring. Capture every tip change, template epoch, admission and payout event with UTC timestamps. Sample availability, workload, RSS, storage growth, rejects, propagation and recovery at least once per minute. Retain aggregate statistics, with private raw details limited to authorized operators. Distinguish idle work from peer failure. Investigate divergence, lost credit, automatic mining or a signer mismatch immediately. Suspend the affected service, repair and restart the relevant stability run after a critical failure.
7. Reconcile both observers at the end. Document all exceptions and request independent audit. Neither the timer nor a successful testnet release triggers a mainnet launch.
