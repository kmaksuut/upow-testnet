> **Historical Record (1.0.3 / 1.0.4).** This document predates the `1.0.5-dev` remediation branch. For current verified status, open risks, and clean-build evidence, see the external `status-matrix.md` and `engineering-report.md` deliverables. Mainnet verdict remains **No-go**.

# U-PoW 1.0.3 Independent Release Readiness Verdict

- **Evaluated branch:** `main` / `release/1.0.3` (`UPOW-TESTNET-2` upgraded in place on `193.35.154.178` with zero chain reset; backup `/var/backups/upow-testnet-2-pre-1.0.3-20261229.tar.gz`)
- **Base commit (`main`):** `eb7d394066fcbb32cb01f45d706f3a4ac7d5c17d` (`v1.0.2` tag: `dab1be5c4bbd509e8d61b80f5f3491ad523a1df6`)
- **Network:** `UPOW-TESTNET-2` (`UPT2`, wire v1, `chain_id=5c6927e9dd08ceea857ea9dd0367b79456eee8d650de72bcfb74e016ea0fa0cf`, HRP `ut2`)
- **Testnet Pre-Release Verdict Options:** `Ready` / `Conditional` / `Blocked`
- **Independent Mainnet Decision Options:** `No-go` / `Eligible for separate review`

---

## 1. Per-Component Assessment (Section 14 Baseline & 1.0.3 Status)

| Component | 1.0.3 Testnet Pre-Release Verdict | Mainnet Baseline Assessment | Evidence & What Must Be Shown Before Upgrading |
|---|---|---|---|
| **Blockchain core** (`upow-primitives`, `upow-consensus`, `upow-node`, `upow-storage`, `upow-pow`, `upow-crypto`) | **Ready** (testnet pre-release) | **Mainnet blocked** | `cargo test --locked --workspace` `17/17 PASS`, `DAA-03-6H` & `smooth-6y-annual` bit-exact vectors pass, `evidence_tests` & `relative_difficulty` pass, `CLIPPY_EXIT=0`. Needs independent genesis replay across >=3 operators, external audit, and Lean 4 `.olean` proof build. |
| **P2P network** (`upow-net`, peer bootstrapping) | **Conditional** | **Unverified across operators** | Bootstrap peer fix from `eb7d3940` retained; live VPS/local sync matched at `h=380..402` (`1–2` peers). Needs independent operators, common-height comparison across regions, reconnect/partition drills. |
| **Desktop** (`apps/desktop`, Tauri 2 + React 19) | **Conditional** (unsigned Windows artifact) | **Mainnet blocked** | React 19 `tsc --noEmit` & `vite build` pass (`274.32 kB`); legacy Svelte removed; `upow-desktop` Tauri test `1/1 PASS` (11 new commands + `updater_policy`). Unsigned executables; clean Windows 10/11 VM install/upgrade/scaling & EV signing pending. |
| **Android** (`apps/android`, Rust/JNI + Gradle flavors) | **Conditional** (both APKs built & signed; physical ARM64 pending) | **Mainnet blocked** | `upow-android` Rust tests `3/3 PASS`; `versionName=1.0.3`, `versionCode=10003`, both `directTestnet` (`upow-android-1.0.3-arm64-v8a.apk`) & `playStore` (`upow-android-1.0.3-play-arm64-v8a.apk`) built via cached Gradle 8.11.1 & signed with continuity cert `9fe9cba0...2a72` (`1,882,022 B` each). Physical ARM64 handset & Android 13/14+ notification/foreground-service tests pending. |
| **Website** (`packages/ui`, `packages/network-model`, `apps/explorer/ui`) | **Ready** (live verified!) | **Mainnet blocked** | `packages/network-model` `6/6 PASS`; `apps/explorer/ui` `tsc` + `vite build` pass; Chrome **and** Microsoft Edge Playwright smoke (`360–1440 px`, `0` console/page errors); deployed live to `https://193.35.154.178` (`19/19 PASS`). |
| **Explorer** (`apps/explorer/server.py`) | **Ready** (live verified!) | **Mainnet blocked** | Live defect **`N1`** fixed and verified live on `https://193.35.154.178/api/dashboard` (`work_per_second=93.0025`, `estimated_hps=93.0025`); u128 supply, full-block totals, V2 badges, `Retry-After`, `/api/supply`, `/api/status`, `/api/charts`, `/whitepaper.pdf`. |
| **Web miner** (`apps/web-miner`, `apps/web-wallet`) | **Conditional** (Chrome/Edge + fault suite verified; Firefox/WebKit pending) | **Mainnet blocked** | `miner.wasm` & `keys.wasm` built `--locked`; `test_worker_faults_103.mjs` `3/3 PASS` (`429 Retry-After`, `503`, `409`, `BigInt` u64, `0` auto-rePOST, `stop` teardown). Firefox/WebKit long soak pending. |
| **Wallet** (`upow-wallet`, `upow-cli`, `upow-solo`) | **Ready** (Win static CRT + Linux musl static-pie) | **Mainnet blocked** | `upow-wallet` `7/7 PASS`; MultiSend, output-free Burn, `TxJournal`, `AddressBook`, CSV safety, CLI v2. Static Windows EXEs (`0` `VCRUNTIME140.dll`) + Linux `x86_64-unknown-linux-musl` `static-pie` tarballs verified. |
| **U-PoW Payment Channels** (`channel.rs`, `RevocableDelay`) | **Conditional** (experimental only) | **Experimental** | `bilateral_channel_single_party_pay_revoke_watchtower_and_replay_guard ... ok`; inaccurate BOLT #3 comment removed. Explicitly NOT Bitcoin Lightning compatible; real funding remains discouraged until full exit/recovery/dispute soak passes. |
| **Whitepaper** (`docs/whitepaper/`) | **Ready** | **Draft for Testnet Review** | Version-controlled `whitepaper-1.0.3.md` + reproducible monochrome generator `build_whitepaper.py` -> `upow-whitepaper-1.0.3.pdf` (`14,948 B`, A4, black-on-white Times-Roman serif, vector diagrams). Emission (`1000,700,500,350,240,160 -> 100`) and `DAA-03-6H` verified exact. |
| **OVERALL `1.0.3` Testnet Pre-Release** | **Conditional** (live on `193.35.154.178`, published `v1.0.3` prerelease) | — | All workspace/gateway/worker/Chrome/Edge tests, live HTTPS `19/19`, static Windows CRT, Linux musl static-pie, signed Android `directTestnet`+`playStore` APKs, and `0`-CVE audit pass. Held at **Conditional** purely due to unsigned Windows EXEs, missing physical ARM64 handset & clean Windows 11 VM test, single archive source, Firefox/WebKit long soak, and Lean 4 `.olean`. |

---

## 2. Independent Mainnet Decision

> **MAINNET VERDICT: `No-go`**

> [!WARNING]
> **Tag Collision Notice (`feature/1.0.3-optimized`):** Remote tag `v1.0.3` already exists on `origin` at `59ac3f1`. Local UI/UX/updater work on branch `feature/1.0.3-optimized` has **NOT** pushed, tagged, or replaced `v1.0.3`. When the owner authorizes publishing these changes, cut a new tag (e.g. `v1.0.4` / `desktop-v1.0.4` or a pre-release `1.0.3-rc.1`) rather than overwriting `v1.0.3`. See `UI-ACCEPTANCE.md` for all 25 ledger IDs.

No mainnet launch is authorized under `1.0.3`. Upgrading from `No-go` to `Eligible for separate review` requires:
1. Independent third-party cryptographic & consensus security audit.
2. Full Lean 4 `lake build` verification in CI with cached `.olean` dependencies and zero `sorry` axioms.
3. Multi-operator infrastructure with **>= 3 independent archive nodes** converging identically from genesis.
4. Completion of the **60–90 day continuous testnet observation plan** below.
5. Production EV Authenticode / updater signing keys, Play Store release signing (without on-device mining), physical ARM64 Android matrix, and clean Windows 10/11 VM install/upgrade/rollback verification.

---

## 3. Verified Command Summary (Local `release/1.0.3`)

- `node --test scratch/reference.test.mjs`: **40/40 PASS**
- `cargo test --locked --workspace`: **17/17 PASS** (`WS_TEST_EXIT=0`)
- `cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml --locked`: **1/1 PASS** (compiles all 11 new 1.0.3 Tauri commands + `updater_policy`)
- `cargo test --manifest-path apps/android/rust/Cargo.toml --locked`: **3/3 PASS**
- `cargo clippy --locked --workspace --all-targets`: **`CLIPPY_EXIT=0`** (0 errors; existing style warnings noted in `upow-consensus`, `upow-node`, `upow-miner`, `upow-solo`, `upow-cli`)
- `cargo audit --no-fetch` (all 5 Cargo lockfiles): **0 vulnerabilities** (`EXIT=0` on all 5 against 1,698 advisories)
- `dumpbin /dependents` (`upow-cli.exe`, `upow-solo.exe` with `+crt-static`): **0** `VCRUNTIME140.dll` / `MSVCP140.dll` imports
- `python scripts/verify_daa_and_emission.py`: **`VERIFY_DAA_AND_EMISSION_OK`**
- `python scripts/test_gateway_102.py`: **`TEST_GATEWAY_102_OK`** (after fixing TOCTOU lease-slot race!)
- `python scripts/test_gateway_103.py`: **`TEST_GATEWAY_103_OK`**
- `packages/network-model`: `tsc` **0 errors**, Vitest **6/6 PASS**
- `apps/explorer/ui`: `tsc` **0 errors**, `vite build` **PASS** (`262.90 kB`)
- `apps/desktop`: `tsc --noEmit` **0 errors**, `vite build` **PASS** (`274.32 kB`)
- Playwright Chrome smoke (`scratch/smoke_playwright_103.py`): **`PLAYWRIGHT_SMOKE_OK`** — 8 routes HTTP 200, SSE `/api/events` `200 text/event-stream`, `OVERFLOWS={360..1440: False}`, `TR_TOGGLED=True`, `THEME_TOGGLED=True`, **`CONSOLE_ERRORS=0`**, **`PAGE_ERRORS=0`** (after fixing `/mine/create.js` & `keys.js` fallback in `apps/explorer/server.py`)
- `docs/whitepaper/build_whitepaper.py`: **PASS** (`upow-whitepaper-1.0.3.pdf`, `14,948 B`, `%PDF-1.4`)
- `node --test scratch/test_worker_faults_103.mjs`: **3/3 PASS** (`429 Retry-After`, `503`, `409`, `BigInt` u64, `0` auto-rePOST, `stop` teardown)
- Playwright Chrome **and** Microsoft Edge smoke: **`PLAYWRIGHT_SMOKE_OK`** (`0` console/page errors, `360–1440 px` no overflow)
- Live HTTPS verification (`https://193.35.154.178`): **19/19 PASS** (`version=1.0.3`, `h=458`, `N1` fixed: `work_per_second=93.0025`, `estimated_hps=93.0025`)
- Android `scripts/build-android-apk.ps1` (cached Gradle 8.11.1): **BOTH APKs BUILT & SIGNED** (`directTestnet` & `playStore`, `1,882,022 B`, continuity cert `9fe9cba0...2a72`)
- Linux `x86_64-unknown-linux-musl` (`rustc 1.101.0`): **`static-pie linked`** `upow-cli 1.0.3` & `upow-solo 1.0.3`
- `formal/` Lean 4 `lake build`: **Blocked** (missing cached `.olean` files offline)

---

## 4. 60–90 Day Continuous Testnet Observation Plan & Milestone Roadmap

### Observation Metrics (Mandatory Before Mainnet Review)
- **Availability & tip agreement:** UTC timestamps, uptime %, common-height block ID & cumulative work across >= 3 independent archive nodes.
- **DAA convergence:** rolling median & p95 block interval toward `120 s` under step-function hash-rate spikes.
- **Storage & recovery:** SQLite growth rate, prune vs archive parity, clean restart & backup/restore drills, shallow & deep reorg drills.
- **Work provider health:** lease success rate, p50/p95 latency, `409`/`429`/`5xx`, stale/expired counts, uncertain submissions (must remain 0 auto-rePOST).
- **Client stability:** crash-free sessions, memory bounds, thermal/battery stop triggers on physical ARM64 Android.

### Follow-Up Milestone Roadmap

| Milestone | Purpose |
|---|---|
| **`1.0.3 pre-release`** | Deliver the integrated fixes, features, React clients, Android flavor split, release controls, monochrome whitepaper, and evidence prepared locally on `release/1.0.3`. |
| **`1.1.0`** | Validate and refine the new React desktop, web, and Android experience from live testnet feedback. |
| **`1.2.0`** | Reassess multisig, timelock, advanced wallet, and experimental payment-channel maturity after end-to-end use. |
| **`1.3.0`** | Review independent multi-operator infrastructure, recovery drills, signed distribution, and the 60–90 day monitoring record. |
| **`2.0.0-rc.1`** | Separate mainnet candidate evaluation with independent audit evidence and explicit authorization. |
| **`2.0.0`** | Possible future launch only after all mainnet gates pass and a separate launch decision is recorded. |
