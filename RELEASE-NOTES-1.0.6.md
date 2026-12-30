# U-PoW `1.0.6` · Testnet Pre-Release (`UPOW-TESTNET-2`)

> **Channel:** Pre-Release (`isPrerelease: true`) · **Network:** `UPOW-TESTNET-2` (zero chain reset / zero consensus hard fork)

## Upgrade Notice (Desktop `1.0.5` → `1.0.6`)
Desktop `1.0.5` omitted `allow-check-prerelease-update` (and 3 companion permissions) from its Tauri ACL capability file (`capabilities/default.json`), causing `Command check_prerelease_update not allowed by ACL`.
Please install **`upow-desktop-1.0.6-x64-setup.exe`** (or extract **`upow-desktop-1.0.6-windows-x64-portable.zip`**) **once** manually. From `1.0.6` onward, **Settings → Check for Updates** is ACL-permitted and guarded by an automated unit test.

## Highlights

### Pre-Release Auto-Updater Fixes
- **Desktop Tauri ACL Fix:** Added `allow-check-prerelease-update`, `allow-download-and-install-prerelease-update`, `allow-read-cached-balance-history`, and `allow-fetch-explorer-tx-status` to `apps/desktop/src-tauri/capabilities/default.json`.
- **Automated ACL Test Guard:** Added `all_build_rs_commands_allowed_in_default_capability` in `apps/desktop/src-tauri/src/main.rs` so no registered command can ever ship missing an ACL permission again.
- **Silent Windows Downloads:** Added `CREATE_NO_WINDOW` to `curl.exe` calls inside the desktop updater.
- **Android Updater Redirect Hardening:** Explicit HTTPS-only redirect handling (up to 6 hops) in `AppUpdater.kt` for cross-host GitHub Release asset downloads (`versionCode = 10007`).

### Mempool v2 (No Hard Fork)
- **Bounded Unconfirmed Chaining:** Up to `25` ancestors / `25` descendants (`MAX_PACKAGE_BYTES = 1 MiB`) so wallets can send sequential transfers without waiting for a block confirmation.
- **Strict Fee-Bump Only RBF:** Conflicting replacements require zero active children, preserved inputs and burn, non-decreasing non-sender recipient outputs, and at least a `+20%` fee bump with strictly higher fee rate.
- **Topological Block Template Packing & Reorg Safety:** Parent-before-child Kahn ordering in both solo and multi-output mining templates, topological mempool snapshots, and clean `created_height` shift eviction on unmined parents.
- **Mempool-Aware Spendable UTXOs:** Added `GET /v1/owners/{owner}/utxos?include_mempool=true` (default `false` so confirmed balances stay authoritative), wired into Desktop wallet and CLI transfer planning.

### Desktop Redesign, Lifecycle & Packaging
- **Full-Width Responsive UI:** Wallet, unified `Send` / `Multi-Send`, Contacts (`BookUser`), Settings, Policies, Miner, and Explorer scale cleanly from `1024px` to wide monitors.
- **MetaMask-Style Wallet:** Removed wallet tabs from the TitleBar and removed the separate `Receive` tab; added clickable `Account 1 ▾` switcher with inline Copy and QR modal.
- **Click-Only Decrypted TitleBar:** `"U-PoW"` morphs to `"Universal Proof of Work"` strictly on click (never on hover) and stays expanded until clicked again.
- **Overview & Archive Storage:** Moved Network Status beneath Mining Calculator inside Overview and added Archive Node DB size breakdown (DB / WAL / Spool / blocks / headers / UTXOs / pruned).
- **Etherscan-Style Explorer:** `From → To` output amounts, clickable TxID and `ut21...` account views, populated Transactions/Addresses tabs, and unused-address lookup polish (`Inspect Unused Address (0 UPOW)`).
- **Clean `upow-cli` Shutdown on Exit:** Win32 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` + `MANAGED_PIDS` registry + `RunEvent::ExitRequested` / `Exit` / `WindowEvent::Destroyed` shutdown and serialized `bootstrap_guard` ensure zero orphan `upow-cli` processes remain after closing U-PoW Desktop.
- **Windows Portable ZIP:** Replaced the bare standalone desktop `.exe` (which lacked a co-located `upow-cli.exe`) with **`upow-desktop-1.0.6-windows-x64-portable.zip`** containing both `upow-desktop.exe` and `upow-cli.exe`.

## Canonical Assets
- `upow-android-1.0.6-arm64-v8a.apk` (`versionCode = 10007`)
- `upow-cli-1.0.6-windows-x64.exe` (static CRT)
- `upow-desktop-1.0.6-windows-x64-portable.zip` (`upow-desktop.exe` + `upow-cli.exe`)
- `upow-desktop-1.0.6-x64-setup.exe` (V4 Hybrid Ed25519 + FIPS 204 ML-DSA-65 signed)
- `upow-solo-1.0.6-windows-x64.exe` (static CRT)
- `upow-whitepaper-1.0.6.pdf`
- `SHA256SUMS.txt`
