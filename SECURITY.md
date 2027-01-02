# Security Policy & Open-Source Release Verification

U-PoW first-party code is released under the [MIT License](LICENSE-MIT). The current UPOW-TESTNET-2 deployment is a closed pilot. Mainnet remains NO-GO.

## Trust boundaries

Verify the chain and genesis before connecting. ML-DSA-44 transaction authorization, ML-DSA-87 release authentication and the TLS transport profiles serve separate purposes. The project does not claim NSA certification. Preserve the pinned publisher identity, update floor and offline signing custody through upgrades. Stop if a signature, origin or digest check fails.

Pool directory badges describe reviewed identity or a disclosed commercial relationship. They cannot guarantee payment. Verify the operator key independently. Never submit a recovery phrase, signing key, bearer token or private worker logs in a support request. Report deployment credential exposure immediately, revoke affected credentials, and review access records.

## Reporting a Vulnerability

Please report security vulnerabilities privately through GitHub Security Advisories at:
https://github.com/kmaksuut/upow-testnet/security/advisories/new

Do **not** disclose consensus bugs, key-handling issues, or exploitable vulnerabilities in public issues before a fix is released.

## Verifying Official Downloads

Require both of the following before installing any release from https://github.com/kmaksuut/upow-testnet/releases. Treat missing verification material as a failed check.

1. **`SHA256SUMS.txt`** — SHA-256 digests for every release payload (informational convenience check; NOT sufficient alone without a detached `ML-DSA-87` signature).

2. **Detached Post-Quantum Release Manifest (`ML-DSA-87`, FIPS 204)** — Platform update manifests (`release-manifest-beta-windows-x86_64.json` for Desktop and `release-manifest.json` for Android) use detached `ML-DSA-87` signatures with context `UPOW-RELEASE-MANIFEST-v1`, **FIPS 180-4 `SHA-384`** artifact digests (`"digest_algorithm": "sha-384"`), optional SHA-256 cross-check digests, and persistent anti-rollback floors. Release **key IDs** are derived via `SHA3-256("UPOW-KEY-ID-v1" || pubkey)`, while consensus/protocol hashing uses `SHA3-384`.

   Assume a previously authenticated `upow-cli`, an independently approved `approved-release-root.hex` public key file, and the exact locally staged assets. Verifying a manifest, verifying a payload (`--artifact`), and persisting a rollback floor (`--floor-file` + `--commit-floor`) are distinct actions. Read-only checks without `--commit-floor` do **not** write any persistent state; passing `--commit-floor` without `--floor-file` is rejected.

   ```sh
   upow-cli release verify-manifest \
     --manifest release-manifest-beta-windows-x86_64.json \
     --sig release-manifest-beta-windows-x86_64.json.sig \
     --root-pk-file approved-release-root.hex \
     --network UPOW-TESTNET-2 --channel beta --platform windows-x86_64 \
     --origin https://github.com/kmaksuut/upow-testnet \
     --artifact upow-desktop-1.0.9-x64-setup.exe

   upow-cli release verify-manifest \
     --manifest release-manifest.json --sig release-manifest.json.sig \
     --root-pk-file approved-release-root.hex \
     --network UPOW-TESTNET-2 --channel beta --platform android-arm64 \
     --origin https://github.com/kmaksuut/upow-testnet \
     --artifact upow-android-1.0.9-arm64-v8a.apk
   ```

   For new releases, `release-inventory-v1.json` + `.sig` (context `UPOW-RELEASE-INVENTORY-v1`) enumerates all distributable payloads, checksums, documents (such as the whitepaper PDF), and platform manifests/signatures without circular self-hashing. Verify a directory with:

   ```sh
   upow-cli release verify-inventory \
     --inventory release-inventory-v1.json --sig release-inventory-v1.json.sig \
     --root-pk-file approved-release-root.hex \
     --network UPOW-TESTNET-2 --channel beta \
     --dir ./staged-release
   ```

   Pass `--current-version <ver> --floor-file <path> --commit-floor` only when intentionally recording an accepted release as the local anti-rollback floor. See [docs/RELEASE-VERIFICATION-AND-MIGRATION.md](docs/RELEASE-VERIFICATION-AND-MIGRATION.md) for the client migration and inventory compatibility matrix.

3. **Hybrid Post-Quantum Installer Signature (`SFX V4`: Ed25519 + FIPS 204 ML-DSA-65)** — The Windows installer is built with open-source [`tauri-custom-installer`](https://github.com/kmaksuut/tauri-custom-installer) and pins both classical Ed25519 and post-quantum ML-DSA-65 publisher keys inside the runtime stub:
   - Pinned Ed25519 Public Key: `adb48adaf29cbbefd0b9f75e574419a7efa507c79934786ef0d969d9f686729b`
   - Pinned ML-DSA-65 Public Key SHA-256: `815a1866a425d1785ceea9e80e815ff0e044d8283f4f50222c74d9fe2f3a28ac`
   ```powershell
   npx @tauri-custom-installer/cli@0.4.3 cert verify .\upow-desktop-1.0.9-x64-setup.exe
   ```
   Verify that `TCI SFX Footer: VALID`, `Ed25519 Signature: VALID`, `ML-DSA-65 Signature: VALID`, and `Runtime SHA-256: MATCH` all pass.

4. **GitHub SLSA Build Provenance Attestations** — Releases built by `.github/workflows/desktop-release.yml` include signed SLSA provenance attestations (scoped to the dedicated `attest-release` job) verifiable via the GitHub CLI:
   ```bash
   gh attestation verify upow-desktop-1.0.9-x64-setup.exe --repo kmaksuut/upow-testnet
   ```

## Transparency & Source Code

- Installer UI (`apps/desktop/installer/src/`) ships with `"obfuscate": false` so reviewers and antivirus scanners can inspect every asset directly.
- Release builds of `upow-desktop.exe` statically link the MSVC CRT (`-C target-feature=+crt-static`) and embed `apps/desktop/dist/` via `tauri/custom-protocol`.
- Local wallet keystores and chain data under `%LOCALAPPDATA%\upow-testnet-2` are strictly preserved across upgrades and uninstalls.
- Signing private keys and seeds (`apps/desktop/certs/`, `*.key.pem`, `*.seed.hex`) are strictly excluded from Git history.

## Reducing Browser & Windows SmartScreen Warnings (Maintainer Checklist)

Even cryptographically signed SFX installers can show "Unknown publisher" or download reputation warnings until a public Windows Authenticode certificate and download reputation are established:

1. **Free Open-Source Authenticode Signing — SignPath Foundation**
   - Apply at https://signpath.org/ (free for qualifying open-source projects on GitHub).
   - Once approved, configure `sign.command` or SignPath GitHub Action in `.github/workflows/desktop-release.yml` to apply an Authenticode signature after `tci build`.
   - Alternative paid options: **Certum Open Source Code Signing** or **Azure Trusted Signing**.
2. **Microsoft Defender Security Intelligence False-Positive Submission**
   - Submit each newly built release `.exe` as a clean open-source file at:
     https://www.microsoft.com/en-us/wdsi/filesubmission
3. **Google Chrome Safe Browsing / Download Protection Appeal**
   - Verify domain ownership in **Google Search Console** (https://search.google.com/search-console).
   - If Chrome flags a release download, report the incorrect warning at:
     https://safebrowsing.google.com/safebrowsing/report_error/
4. **Build Reputation via GitHub Actions**
   - Run `.github/workflows/desktop-release.yml` on release tags so every binary carries a verifiable `actions/attest-build-provenance` attestation tied directly to the public repository commit.

## Closed mining pilot

Treat a pool as a separate trust boundary. A valid pin authenticates the endpoint but cannot guarantee fair job selection or payment. Stop on pin changes, inconsistent coinbase recipients, stale observations or missing recovery files. Preserve private evidence off-repository. Do not submit identity files, wallet keys, passwords, raw worker exports or deployment credentials with a report. Use the [pilot migration procedure](docs/POOL-PILOT.md) and [release gates](docs/EVIDENCE-REPORT-1.0.9.md). Never enable delivery from an unsigned build.
