# U-PoW `1.0.8` · Testnet Pre-Release (`UPOW-TESTNET-2`)

> **Channel:** Pre-Release (`isPrerelease: true`) · **Network:** `UPOW-TESTNET-2` · **Mainnet:** NO-GO (not launched)  
> **Consensus / Chain Reset:** **NO chain reset required.** Genesis, chain ID, magic (`UPT2`), Bech32m HRP (`ut21...`), `DAA-03-6H`, `smooth-6y-annual`, and `ML-DSA-44` transaction authorization are 100% preserved from `1.0.2`–`1.0.7`.  
> **Coordinated Transport Cutover:** Outer P2P and Stratum v2 transport upgraded to **TLS 1.3 + `SecP384r1MLKEM1024` + `TLS13_AES_256_GCM_SHA384` + mutual RFC 7250 `ML-DSA-87` RPK**. Legacy Noise XX peers are rejected cleanly; upgrade nodes and Stratum miners together. Legacy 64-byte Noise identity files are preserved intact.

## Highlights (`K01–K08`, `O01–O20`, `PQ01–PQ06`, `WEB01–WEB10`, `CLIENT01–CLIENT02`, `LIVE01–LIVE02`)

### Post-Quantum Outer Transport & Governance (`PQ01–PQ06`)
- **PQ01:** `crates/upow-net` & `upow-node` upgraded to TLS 1.3 + hybrid `SecP384r1MLKEM1024` + `TLS13_AES_256_GCM_SHA384` + mutual RFC 7250 `ML-DSA-87` RPK (no early data, no session resumption, ALPN binding `(version, service, chain_id, genesis_id)`).
- **PQ02:** Persisted `peer-identity-v2.json` (`ML-DSA-87`) with `upow-cli node identity show|rotate`; legacy Noise files preserved intact.
- **PQ03 / K04:** Detached `ML-DSA-87` release manifest sign/verify + `SHA3-384` + persistent rollback floor across `upow-crypto`, `upow-cli`, Desktop, and Android (`directTestnet` / `playStore` flavor split). Production root keys are intentionally fail-closed until embedded by the release owner.
- **PQ04–PQ06:** Hardened TLS 1.2 min / TLS 1.3 preferred proxy & solo configs (`docs/PQ04-HTTPS-TLS-INVENTORY.md`), crypto-agility rotation suite (`agility.rs`), and `ML-DSA-44` consensus boundary record (`docs/PQ06-TRANSACTION-SIGNATURE-BOUNDARY.md`).

### Wallet, CLI, Desktop & Android Safety (`K01–K03`, `K07`, `O01–O02`, `O05–O06`, `O12`, `O14–O16`, `CLIENT01–CLIENT02`)
- **K01 / O05 / O02:** Desktop opaque `draft_id` handles, decimal-string DTOs (`BigInt` precision > `2^53-1`), iterative exact framed-size fee quoting, partial MultiSend row rejection, and immutable Review & Burn modal blocked when ineligible.
- **K02:** Android `SpendReadinessGate` enforced consistently across Overview, Wallet Max/Review/Sign/Retry, JNI, and gateway `POST /api/tx/submit-signed` (HTTP `503` + `Retry-After: 5`).
- **K03 / O16:** Shared strict `AdmitReceipt` verifier (`classify_submit_response`), HTTP `429`→`RateLimited` (honoring `Retry-After`), HTTP `504`/empty/malformed/mismatched `200`→`Uncertain`, corrupt-preserving `TxJournal::load_strict`, active entries preserved past 500 resolved cap, and CLI `wallet submit [--gateway]` exit codes `0/2/3/4` with zero auto-retry.
- **K07:** Android `op_id`-linked `pending_<opId>` seals, `verifyWalletReopen` + `finalizeWalletAccount`, and surfaced `importBackup` errors.
- **O01 / O06 / O12 / O14 / O15:** Atomic RBF preview/commit (`can_speed_up`), separated privacy mask vs Rust-enforced session lock, PID+creation-time+exe-path verified stop (`ProcessOps`), exact 1-to-1 live UTXO simulation, and self-send net-vs-gross balance accounting.
- **CLIENT01 / CLIENT02:** Keyboard roving tablist/ARIA in Desktop Explorer, full recipient addresses on Android review, `"Sign & burn"`, single `Modifier.toggleable` miner consent row, inner-loop notification permission guard, and honest sensor unavailability.

### P2Pool, Stratum, Mempool & Backup (`K08`, `O03–O04`, `O17–O20`)
- **K08 / O17–O19:** Durable atomic `p2pool-state-v1.json` persisted before `ShareAck`, unified threshold-aware template payouts (`DustPayoutPolicy::HoldAndCarryForward`), immutable per-job targets, IP-only rate limiting, and `JoinSet` graceful shutdown drain.
- **O03 / O04:** `UPOWMP02` mempool snapshot with explicit monotonic `Instant` expiry (72h TTL safe across reboot/short uptime) and block-cap-aware `estimate_fee_tiers_with_payouts`.
- **O20:** Staged backup publication writing `backup.complete.json` last, preserving incomplete files for inspection, and fixing `PRAGMA foreign_key_check`.

### Explorer, Monitoring, WASM & Release Hygiene (`WEB01–WEB10`, `LIVE01–LIVE02`, `O07–O13`)
- **WEB01–WEB10:** Route-lazy React SPA (`/` initial JS **85.69 KiB gzip** <= 100 KiB budget), `320px` header reduced `215px -> 55px`, zero horizontal overflow `320..1440px`, nested `/explorer/*` routes, 9 distinct SSR `<h1>`s, stripped duplicate `<meta>` tags, `UPOW_PUBLIC_ORIGIN` canonical origin, tightened CSP, file-mtime sitemap `lastmod`, decoupled `apps/web-miner/miner.css`, and removed 6 legacy files (`docs/WEB06-LEGACY-INVENTORY.md`).
- **O07 / LIVE01–LIVE02:** Separated Explorer `/api/status` (`:48800`) from Gateway `/api/v1/gateway-status` (`:48808`), added `scripts/monitor_health.py`, and documented the redacted Dec 31, 2026 timeline (`docs/LIVE01-OPERATIONAL-TIMELINE.md`; root cause remains OPEN).
- **O09 / O11 / O13:** Rebuilt deterministic locked `miner.wasm` & `keys.wasm`, gateway `request_queue_size = 128`, reproducible Gradle `8.11.1` wrapper, and `directTestnet`/`playStore` Android flavors.

## Assets in This Pre-Release
- `upow-android-1.0.8-arm64-v8a.apk` (`directTestnet`, `versionCode = 10009`, signed with existing owner testnet keystore, pinned `ML-DSA-87` release root key)
- `upow-cli-1.0.8-windows-x64.exe` (static CRT)
- `upow-desktop-1.0.8-windows-x64-portable.zip` (`upow-desktop.exe` + `upow-cli.exe`)
- `upow-desktop-1.0.8-x64-setup.exe` (SFX V4 Hybrid `Ed25519` + FIPS 204 `ML-DSA-65` signed & armored installer, `tci cert verify` valid)
- `upow-solo-1.0.8-windows-x64.exe` (static CRT)
- `upow-whitepaper-1.0.8.pdf`
- `SHA256SUMS.txt`
- `release-manifest-beta-windows-x86_64.json` + `release-manifest-beta-windows-x86_64.json.sig` (detached `ML-DSA-87` / `SHA-384` manifest, `key_id = dd786d5f0449f8d6deef1659825ddc3dccd1f0da1d807a73fad7015fb221261c`)
- `release-manifest.json` + `release-manifest.json.sig` (Android detached `ML-DSA-87` / `SHA-384` manifest, `key_id = dd786d5f0449f8d6deef1659825ddc3dccd1f0da1d807a73fad7015fb221261c`)

> **Updater & Signing Pins:**
> - **TCI SFX V4 Hybrid Pins:** `Ed25519 = adb48adaf29cbbefd0b9f75e574419a7efa507c79934786ef0d969d9f686729b`, `ML-DSA-65 pub SHA-256 = 815a1866a425d1785ceea9e80e815ff0e044d8283f4f50222c74d9fe2f3a28ac`.
> - **Release Manifest Root Key (`ML-DSA-87`):** `key_id = dd786d5f0449f8d6deef1659825ddc3dccd1f0da1d807a73fad7015fb221261c`.
> - Full verification report: `docs/REMEDIATION-1.0.7-EVIDENCE-REPORT.md`.
