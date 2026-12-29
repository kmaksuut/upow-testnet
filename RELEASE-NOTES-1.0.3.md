# U-PoW 1.0.3 Release Notes (`UPOW-TESTNET-2` Pre-Release)

> **Testnet Pre-Release (`v1.0.3`, `prerelease=true`).** All consensus constants for `UPOW-TESTNET-2` remain 100% unchanged from `1.0.2`. **Upgrading from `1.0.2` is an in-place upgrade — NO chain reset is required.** Testnet tokens carry zero monetary value; Mainnet readiness remains **No-go**.

## Highlights

- **Shared Wallet Planner v2 (`upow-wallet`):** Unified `PlanIntent::{Send, MultiSend, Burn}`, locale-safe EN/TR decimal parsing, exact framed v1 ceiling fee convergence, 128-input fallback to larger UTXOs, manual Coin Control, `compute_max_plan`, zero-broadcast `simulate_plan`, output-free protocol `Burn`, and formula-safe CSV export (`include_notes = false` default).
- **Durable Transaction Journal & Contacts:** Added `TxJournal` (keyed by `(chain_id, account_id, txid, vout)`, idempotent `approval_key`, safe draft abandonment, explicit unconfirmed-change blocker) and network-scoped Bech32m `AddressBook`.
- **Full-Block Accounting & V2 Decoder:** `upow-primitives` adds `Target256::relative_difficulty()` and `decode_tx_evidence`; `upow-node` exposes authoritative full-block totals (`subsidy_atomic`, `total_fees_atomic`, `total_miner_payout_atomic`, `total_burned_atomic`, `burn_op_count`, `net_supply_change_atomic`, `utilization_pct`, `canonical`); Desktop and Explorer never sum only page 1.
- **Gateway & Explorer Fixes:**
  - Fixed real TOCTOU lease-slot race in `scripts/pilot-gateway.py` (reserves placeholder slot under `state_lock` before IPC).
  - Preserved `Retry-After` headers across `scripts/gateway_router.py`.
  - Fixed live defect **`N1`** in `apps/explorer/server.py` (`work_per_second` parity with `estimated_hps`), decoded 16-byte big-endian `u128` supply counters, added `/api/supply`, `/api/status`, `/api/charts`, `/whitepaper.pdf`, and served the new React 19 Explorer SPA while retaining all legacy routes.
- **Web Miner & Shared React 19 UI:** Added `packages/network-model` (EN+TR i18n, canonical metrics, emission/DAA schedule), `packages/ui` (Light/Dark graphite+copper), new `apps/explorer/ui` SPA, and resilient `apps/web-miner/worker.js` (`BigInt` nonces, `Retry-After` backoff, `409` tip change, zero auto-rePOST) with `--locked` `miner.wasm` & `keys.wasm`.
- **Desktop Node Studio (React 19 + Tauri 2):** Migrated UI off Svelte to React 19 + `packages/ui`, added 11 new 1.0.3 Tauri commands, and enforced local `updater_policy.rs` manifest checks.
- **CLI v2 Subcommands:** Added `wallet prepare-multi-send`, `wallet prepare-burn`, and `wallet simulate`; fixed stale `"UPOW-TESTNET-1"` error text.
- **Android Flavors & Version Bump:** Bumped to `1.0.3` (`versionCode = 10003`), added `directTestnet` (`upow-android-1.0.3-arm64-v8a.apk`, `MINING_ENABLED = true`) and `playStore` (`upow-android-1.0.3-play-arm64-v8a.apk`, `MINING_ENABLED = false`) product flavors, signed with the existing `1.0.2` continuity certificate (`9fe9cba0...2a72`).
- **Linux Standalone Static-Pie Builds:** `upow-cli-1.0.3-linux-x86_64.tar.gz` and `upow-solo-1.0.3-linux-x86_64.tar.gz` (`x86_64-unknown-linux-musl`).
- **Monochrome Whitepaper & Governance Docs:** Added `docs/whitepaper/upow-whitepaper-1.0.3.pdf` (pure black-on-white serif PDF via `docs/whitepaper/build_whitepaper.py`), `LIVE-HEALTH.md`, `DEFENSIVE-CHECKS.md`, and `RELEASE-READINESS.md`.

## Upgrade / Compatibility Notes

- **Consensus compatible** with `1.0.2` (`UPT2`, `chain_id=5c6927e9...a0cf`, ports `14102`/`14202`, HRP `ut2`).
- Existing `1.0.2` `UnsignedTransferPlan` JSON plans remain backwards-compatible.
- Mainnet readiness remains **No-go** (see `RELEASE-READINESS.md`).
