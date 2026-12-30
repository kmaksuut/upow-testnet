# U-PoW 1.0.5 · Testnet Pre-Release (`UPOW-TESTNET-2`)

**100% consensus-compatible with `1.0.2`–`1.0.4` — no chain reset is required.**

> **Testnet pre-release only.** Testnet tokens have no monetary value. Mainnet is not launched.

## What's New in 1.0.5

- **Health & P2P Liveness (`upow-health-v1`)**: Matched P2P `Ping`/`Pong` challenges, `GetHeaders` `req_id` tracking, post-validation peer contact updates, canonical `GET /api/status` (with `/api/pilot-status` compatibility alias), health-aware router GET failover, real `/api/tx/{txid}` staleness reporting, and Android stale-snapshot read-only balance caching.
- **Pre-Release Auto-Updater (Desktop & Android)**:
  - **Desktop (Windows)**: Manual **Check for Updates** in Settings queries published GitHub pre-releases (`prerelease == true && !draft`), verifies exact FIPS 180-4 SHA-256 against `SHA256SUMS.txt`, stops any managed node gracefully, launches the verified installer automatically, and refuses to install while mining is active.
  - **Android**: Manual **Check for updates** in Settings checks published GitHub pre-releases, verifies SHA-256 against `SHA256SUMS.txt`, prompts for unknown-app-source permission if needed, and launches the Android installer via `FileProvider`.
- **Desktop Wallet Redesign & Instant Chart**:
  - Redesigned Wallet view with a MetaMask-inspired dark portfolio hero card, copyable address chip, circular quick-action bar, and directional Activity feed.
  - Upgraded `BalanceLineChart` with smooth curve, horizontal gridlines, vertical crosshair scrubbing, and floating tooltip displaying balance, net change, inflow, mining reward, outflow, fee, burn, and tx count.
  - Fixed chart load lag via instant local SQLite reads (`read_cached_balance_history`) plus background incremental syncing (no RPC roundtrip on range switches).
- **Web & Android Miner Close/Background Lifecycle**:
  - **Web Miner (`apps/web-miner/worker.js`, `miner.js`, Explorer `/mine/`)**: Added worker-driven parent `ping`/`pong` heartbeat watchdog and `beforeunload` / `unload` / `freeze` / `pagehide` termination hooks so closing or freezing Chrome deterministically aborts hashing and closes the worker while background tab switching remains responsive (`10/10` worker tests).
  - **Android Miner**: Added `android:stopWithTask="true"` and synchronous native stop cleanup on `onTaskRemoved()`, `onDestroy()`, and finishing `MainActivity` (`isFinishing && !isChangingConfigurations`).
- **Independent Payout Proofs & Failover**: Strict coinbase/Merkle/subsidy/100%-owner verification across `upow-miner`, `upow-solo`, Android, and `miner.wasm` (`verify_job_payout`, 76,191 B), lossless string nonces, `upow-solo` provider circuit-breaker ranking, and 2/3-node loopback failover tests.
- **Mempool, PoW Cache & Formal Verification**: Exact canonical coinbase-framed packing with `TemplateCapacityReport`, 2,048-entry context-keyed PoW verification cache, full 751-block real Argon2d replay verification (`77.22 s`), single-source `docs/economics-spec.json`, `vitest ^5.1.2` security fix (`0` npm/Cargo audit findings), and clean machine-checked Lean 4 `v4.32.0` `formal/UPOW` build (`3,005` jobs, `0` `sorry`/`admit`/custom axioms).

## Verification Summary

- `cargo test --release --locked --workspace` (exit `0`)
- `apps/desktop/src-tauri` `cargo test --locked` (exit `0`)
- `apps/android/rust` `cargo test --locked` (exit `0`)
- Android Gradle `:app:testDebugUnitTest :app:lintDebug` (exit `0`)
- `node --test apps/web-miner/worker.test.mjs` (`10/10` PASS)
- `python scripts/verify_daa_and_emission.py`, `test_health_regression_p0.py`, `test_gateway_102.py`, `test_gateway_103.py` (exit `0`)
- `lake build UPOW` & `AxiomsAudit.lean` on isolated Lean `v4.32.0` (exit `0`)

## Downloads & Integrity

Verify downloaded assets against `SHA256SUMS.txt` attached to this release.
