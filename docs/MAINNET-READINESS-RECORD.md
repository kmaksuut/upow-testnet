# Mainnet Readiness Record — `UPOW-TESTNET-2` Remediation `1.0.8` (`R12`, `K05`, `K06`)

**Verdict: MAINNET IS NO-GO.**  
**Active Network:** `UPOW-TESTNET-2` (Testnet only; zero monetary value).  
**No mainnet profile, chain ID, genesis block, magic bytes, or HRP has been created or activated.**

## 1. Explicit Non-Activation Guarantee (`K05`)

- Consensus parameters remain locked to `UPOW-TESTNET-2`:
  - Chain ID: `5c6927e9dd08ceea857ea9dd0367b79456eee8d650de72bcfb74e016ea0fa0cf`
  - Genesis ID: `286b2e37a3a30637cec2e9faea2aff3d3cd098f02231151bf038a7c21eac0e67e792d6755f1b431c00329d690b8725a6`
  - Magic: `UPT2`
  - Bech32m HRP: `ut2` (`ut21...`)
  - Reward schedule: `smooth-6y-annual` (`[1000, 700, 500, 350, 240, 160] -> 100` perpetual tail at height `1,577,881`, uncapped)
- No mainnet launch date, allocation, premine, or release tag is authorized.

## 2. Hard Prerequisites Before Any Future Mainnet Go/No-Go Review

| Gate | Requirement | Current Status | Remaining Owner |
| --- | --- | --- | --- |
| **K05-1 Independent Security Audit** | External third-party audit of consensus, Argon2d PoW, ML-DSA-44 authorization, PQ TLS 1.3 transport (`SecP384r1MLKEM1024` + mutual `ML-DSA-87`), wallet key handling, and release updater | **BLOCKED / NOT RUN** (not commissioned) | Project maintainers / external auditors |
| **K05-2 Formal Proof Clean Build** | Reproducible offline `lake build UPOW` and `AxiomsAudit.lean` check on pinned Lean `v4.32.0` + Mathlib | **BLOCKED** (local host has Lean `4.37.1` / offline Mathlib cache check recorded in Step E) | Protocol / formal verification engineer |
| **K05-3 Continuous Testnet Soak** | 60–90 days continuous multi-operator `UPOW-TESTNET-2` operation with independent archive observers and zero unexplained liveness stalls | **BLOCKED** (`LIVE01` Dec 31, 2026 43,472 s block gap root cause remains OPEN) | Network operators |
| **K05-4 Physical Device & Clean VM Matrix** | Clean Windows 11 VM (no dev tools), physical ARM64 Android handsets (mining consent, foreground service, thermal/battery stops, self-update), multi-OS CLI/solo verification | **BLOCKED** (local host only) | QA / release engineering |
| **K05-5 Production Signing & Custody** | Hardware/HSM-backed `ML-DSA-87` manifest key, `SFX V4` Ed25519 + `ML-DSA-65` keys, Windows Authenticode/EV certificate, Google Play release keystore, key rotation drill | **BLOCKED** (no production credentials used or generated locally) | Release maintainers / security lead |
| **K05-6 Live Edge & PQ TLS Verification** | Public VPS deployment of unified Caddy/NGINX proxy configs, independent health observer node, TLS 1.3 hybrid KEM verification on live edge endpoints | **BLOCKED** (no VPS/external changes allowed) | Infrastructure operator |
| **K05-7 Full Snapshot Replay (`K06`)** | Read-only replay verification of live testnet SQLite archive snapshot with `UPOW_REQUIRE_SNAPSHOT_DB=1` | See `docs/EVIDENCE-REPORT-1.0.8.md` | Release engineering |

## 3. Operational Recovery & Rollback Posture (`K06`)

- **Backup integrity (`O20`)**: `create_local_backup_v2` writes `backup.db` and `backup.manifest.json` inside a staging directory and publishes `backup.complete.json` **last**. Incomplete/interrupted backups are preserved untouched and flagged `IncompletePreserved`.
- **Restore trust boundary**: `restore_local_backup_v2` defaults to `RestoreTrustPolicy::QuarantineOnly`; promoting a restored DB requires explicit admin-pinned `SHA3-384` digest (`ExplicitLocalTrust`).
- **Node identity migration (`PQ02`)**: Existing 64-byte legacy Noise identity files are detected and preserved intact; new v2 `ML-DSA-87` identities persist separately at `peer-identity-v2.json`.
- **Rollback**: Operators rolling back to an earlier `1.0.x` binary must keep a verified backup and note that `1.0.7`/`1.0.8` outer PQ TLS 1.3 transport is NOT wire-compatible with legacy Noise XX peers (requires coordinated upgrade/cutover window). Consensus chain data remains 100% compatible across `1.0.2`–`1.0.8`.
- **Current Evidence Record (`R12`)**: Detailed revision-keyed evidence for `1.0.8` (public CI vs local execution vs blocked physical-device/custody gates) is maintained in `docs/EVIDENCE-REPORT-1.0.8.md`. Historical release notes are preserved in Git history and GitHub Releases (`https://github.com/kmaksuut/upow-testnet/releases`).

## Closed 1.0.9 work

The [current evidence report](EVIDENCE-REPORT-1.0.9.md) separates source tests from deployment, archive replay and signing. MAINNET IS NO-GO. No opening, reset, chain identity change or signature activation is authorized by this revision.
