# U-PoW 1.0.4 · Testnet Pre-Release (`UPOW-TESTNET-2`)

**U-PoW** is an experimental, CPU-oriented Proof-of-Work blockchain using **Argon2d** (`128 MiB` scratchpad per worker) and **ML-DSA-44** (NIST FIPS 204 post-quantum signatures).

> **Testnet prerelease only.** Testnet tokens have no monetary value. Mainnet is not launched. Downloads: [U-PoW 1.0.4 · Testnet prerelease](https://github.com/kmaksuut/upow-testnet/releases/tag/v1.0.4) (do not use `/releases/latest`; `1.0.0` and `1.0.1` binaries are incompatible with `UPOW-TESTNET-2`). `1.0.4` is 100% consensus-compatible with `1.0.2` and `1.0.3` — **no chain reset is required** when upgrading.

## Authoritative `UPOW-TESTNET-2` Identity

| Parameter | Value |
| --- | --- |
| Release version | `1.0.4` (`v1.0.4` prerelease; in-place upgrade from `1.0.2`/`1.0.3`, no chain reset) |
| Network name | `UPOW-TESTNET-2` |
| Chain ID (SHA3-256) | `5c6927e9dd08ceea857ea9dd0367b79456eee8d650de72bcfb74e016ea0fa0cf` |
| Genesis ID | `286b2e37a3a30637cec2e9faea2aff3d3cd098f02231151bf038a7c21eac0e67e792d6755f1b431c00329d690b8725a6` |
| Genesis timestamp | `1798502400` (`2026-12-29T00:00:00Z`) |
| P2P magic / ports | `UPT2` / P2P `14102` / Loopback API `14202` |
| Address prefix (Bech32m) | `ut21...` (`utn1...` from `UPOW-TESTNET-1` is explicitly retired) |
| Default data directory | `upow-testnet-2` |
| Difficulty controller | `DAA-03-6H` (120s target, 21,600s half-life, 10,800s max MTP step, branch-local clock) |
| Emission schedule | `smooth-6y-annual` (`ERA = 262,980`, `[1000, 700, 500, 350, 240, 160] -> 100` at height `1,577,881`, uncapped duration, zero premine) |

## Quick Start (Wallet + Opt-In Solo Mining)

```sh
upow-cli wallet new --wallet-file wallet.json
upow-cli wallet address --wallet-file wallet.json
upow-solo --payout-address ut21... --cpu-duty 25
```

`upow-cli miner remote` supports the same `--gateway` / `UPOW_GATEWAY` default. No login, payment, or work token is required on public solo gateways.

## Key Changes in 1.0.4

- **100/100 Lighthouse & AI/Agentic Browsing**: Achieved **100 / 100 / 100 / 100** on both Desktop and Mobile Lighthouse (`Performance`, `Accessibility`, `Best Practices`, `SEO`). Added `/robots.txt` (allowing Googlebot, Bingbot, GPTBot, OAI-SearchBot, ChatGPT-User, ClaudeBot, PerplexityBot, Google-Extended, etc.), `/sitemap.xml`, `/llms.txt`, `/llms-full.txt`, `/openapi.json`, `/.well-known/agent-card.json`, `/.well-known/ai-plugin.json`, `Accept: text/markdown` negotiation, WebMCP `navigator.modelContext` tools, SSR `<head>` / JSON-LD `@graph`, `HEAD` support, Gzip compression, `immutable` asset caching, icons, PWA manifest, and OpenGraph card.
- **Unified Dark-Only English-Only Web & Desktop UI (`UI-ACCEPTANCE.md` 25/25)**: Plain-English `Halving` / `Halving Schedule`, interactive `MiningCalculator`, `BlockSizeChart`, `HalvingScheduleChart`, 3-tab snapshot-pinned `/addresses`, rendered Markdown `/guide` & `/whitepaper`, 320px/200%-zoom `/mine/` containment, draggable/keyboard Wallet Tabs, isolated SQLite balance history, `DESK-12` DPAPI auto-unlock fix, `desktop-v*` independent update policy (`Stable`/`Beta`/`Nightly`), and Android `48dp` / rotation improvements.

## Key Changes in 1.0.3

- **Shared wallet planner v2**: `PlanIntent::{Send, MultiSend, Burn}`, locale-safe EN/TR decimals, exact framed v1 ceiling fees, 128-input fallback, manual Coin Control, `compute_max_plan`, zero-broadcast `simulate_plan`, address-free protocol `Burn`, formula-safe CSV export (`include_notes=false`), durable `TxJournal`, and network-scoped `AddressBook`.
- **CLI v2 subcommands**: added `wallet prepare-multi-send`, `wallet prepare-burn`, and `wallet simulate`.
- **Full-block accounting & V2 decoder**: authoritative block totals on `upow-node`, Desktop, and Explorer plus `Target256::relative_difficulty()` and `decode_tx_evidence`.
- **Gateway & explorer hardening**: fixed TOCTOU lease-slot race in `pilot-gateway.py`, preserved `Retry-After` in `gateway_router.py`, fixed live defect `N1` (`work_per_second` parity), 128-bit supply counters, snapshot UTXO pagination, and React 19 UI packages (`packages/network-model`, `packages/ui`, `apps/explorer/ui`).
- **Desktop Node Studio**: migrated off Svelte to React 19 + `packages/ui`, added 11 new 1.0.3 Tauri commands, and added `updater_policy.rs`.
- **Android**: redesigned in Jetpack Compose + Material 3 as a **single unified APK** (`upow-android-1.0.4-arm64-v8a.apk`, `applicationId = local.upow.testnet1`, `versionCode = 10005`, `MINING_ENABLED = true`) with Overview, Wallet (Send, Multi-Send, Burn, Max, Receive QR, Watch-Only), Miner (consent-gated opt-in foreground service + safety stops), Activity (filters, search, grouped receipts), and Settings.
- **Documentation & governance**: monochrome whitepaper PDF (`docs/whitepaper/upow-whitepaper-1.0.3.pdf`), `RELEASE-NOTES-1.0.3.md`, `LIVE-HEALTH.md`, `DEFENSIVE-CHECKS.md`, and `RELEASE-READINESS.md`. Mainnet verdict remains **No-go**.

## Key Changes in 1.0.2

- **Chain safety & recovery**: spool body/Merkle verification (`K01`), offline `upow-cli repair-headers`, live deep-reorg staging rebuild & atomic swap (`K03`), shallow-reorg detached transaction requeue & `InvTx` reannounce (`K04`), bounded inbound semaphore & peer slot accounting (`K05`).
- **Difficulty & emission**: branch-local `DAA-03-6H` excluding genesis idle time, `smooth-6y-annual` schedule (`775,791,000 UPOW` pre-tail gross, `100 UPOW` permanent tail, `u128` aggregate counters, **Maximum supply: Uncapped**).
- **Windows standalone CLI/solo**: `upow-solo` extracted into a pure-Rust crate with zero C/SQLite dependencies; both `upow-cli.exe` and `upow-solo.exe` are built with static CRT (`+crt-static`) and verified with `dumpbin /dependents` to have zero `VCRUNTIME140.dll` imports.
- **Desktop & wallet protocols**: removed offline `Experiments` lab; added single-party `multisig.rs`, `timelock.rs`, and bilateral `channel.rs` + persistent watchtower; fixed sidebar collapse regression; added NSIS VC++ v14 x64 prerequisite hook (`https://aka.ms/vc14/vc_redist.x64.exe`).
- **Android**: `1.0.2` (`versionCode = 10002`), stripped dead embedded validator, added K13 staged Keystore commits & cross-process wallet file locking, K14 durable `TxJournalStore`, strict zero-default UTXO parsing, `BigInteger` non-overlapping balances, K08/K12 remote miner.
- **Explorer, `/guide` & `/mine/`**: same-origin browser work routes, fixed external link rewriting in `updateNav()`, updated `orbit.js` to 6-year smooth emission, rolling 2h network hashrate endpoint.

## Formal Proofs Disclosure

Selected Lean 4 models live under `formal/`. Because the build host's local `elan` toolchains were corrupted during this release run, `lake build` could not be executed cleanly and **no machine-checked Lean proof claim is made for 1.0.2**. See release evidence notes for details.

## License

Dual-licensed under Apache-2.0 OR MIT.
