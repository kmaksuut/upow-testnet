# U-PoW `1.0.7` · Testnet Pre-Release (`UPOW-TESTNET-2`)

> **Channel:** Pre-Release (`isPrerelease: true`) · **Network:** `UPOW-TESTNET-2` (zero chain reset / zero consensus hard fork)

## First End-to-End Auto-Update (`1.0.6` → `1.0.7`)
- **Windows Desktop `1.0.6`:** Open **Settings → Check for Updates** — downloads `upow-desktop-1.0.7-x64-setup.exe`, verifies SHA-256 against `SHA256SUMS.txt`, and launches the upgrade automatically (no ACL error!).
- **Android `1.0.6`:** Open **Settings → Check for Updates** — downloads `upow-android-1.0.7-arm64-v8a.apk` (`versionCode = 10008`, same signing certificate), verifies SHA-256, and opens the installer.

## Highlights

### Mempool v2.5 (Mainnet-Optimal, Zero Hard Fork)
- **CPFP / Ancestor-Package Mining:** Block templates (`build_mining_template_with_report` and `build_mining_template_with_payouts`) now rank unconfirmed packages by `(ancestor fees + own fee) / (ancestor bytes + own bytes)` using checked `u128` cross-products and emit winning packages strictly parent-before-child.
- **72-Hour Production TTL:** Raised mempool TTL (`DEFAULT_MEMPOOL_TTL_SECS`) from 1 hour to 72 hours so valid transactions survive prolonged congestion while bounded by `max_bytes` / `max_tx_count` and fee-rate eviction.
- **Outlier-Resistant Dynamic Fee Tiers:** Added `GET /v1/mempool/fee-tiers?bytes=<n>` and CLI `upow-cli wallet fee-tiers --api <addr> [--bytes <n>]`. Quiet networks stay at the exact consensus minimum (`1 uni / 4096 B`); congested pools use next-block cutoff and 25th-percentile rank quantiles (immune to single-tx outlier fees).

### Desktop Wallet: Fee Priority & Speed Up (+25% Strict RBF)
- **Live Fee Priority Selector:** The `Send` tab displays real-time mempool occupancy and lets users pick **Economy**, **Normal**, or **Priority**.
- **One-Click `Speed Up +25%`:** Pending outgoing transactions in the Activity feed expose a **`Speed Up +25%`** button backed by Strict Fee-Bump Only RBF — preserving every non-sender recipient output, input, and burn amount while bumping the fee from change (or a spare mature UTXO when change is zero).

### Live Network Parity
- Live `UPOW-TESTNET-2` archive validator, explorer, and gateway (`193.35.154.178`) are updated in lockstep to `1.0.7`.

## Canonical Assets
- `upow-android-1.0.7-arm64-v8a.apk` (`versionCode = 10008`)
- `upow-cli-1.0.7-windows-x64.exe` (static CRT)
- `upow-desktop-1.0.7-windows-x64-portable.zip` (`upow-desktop.exe` + `upow-cli.exe`)
- `upow-desktop-1.0.7-x64-setup.exe` (V4 Hybrid Ed25519 + FIPS 204 ML-DSA-65 signed)
- `upow-solo-1.0.7-windows-x64.exe` (static CRT)
- `upow-whitepaper-1.0.7.pdf`
- `SHA256SUMS.txt`
