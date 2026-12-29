# U-PoW UI & Experience Acceptance Ledger (`feature/1.0.3-optimized`)

> **Scope:** Strictly local verification on branch `feature/1.0.3-optimized` inside `C:\Users\kasim\Desktop\U-PoW-Review\upow-testnet` (base `e32ac62`). Zero remote pushes, zero VPS deployment, zero live wallet opens, zero funds transferred or burned. Published tag `v1.0.3` (`59ac3f1`) was **NOT** modified (tag collision flagged in `RELEASE-READINESS.md`).
>
> **Status legend:** `Passed` / `Failed` / `Blocked` / `Not run`

## Summary of 25 Acceptance-Ledger IDs

| ID | Area | Requirement | Verification Command / Method | Status | Notes & Evidence |
|---|---|---|---|---|---|
| **WEB-01** | Web | Plain-English `Halving` / `Halving Schedule` wording (replace public `"Emission"`, explain 1,000 → 700 UPOW = 30% reduction) | `packages/network-model` Vitest; Playwright `web_home_1440.png` | **Passed** | `HalvingScheduleChart` displays `"Block rewards decrease in steps. The first change is from 1,000 to 700 UPOW, a 30% reduction."`, stepped 7-era bars, live `"You are here"` marker, progress bar. |
| **WEB-02** | Web | 3-tab snapshot-pinned `/addresses` (`balances`, `blocks`, `transfers`), window, sort/dir, pagination, exclusions, tie-break | `python scripts/test_gateway_103.py` (5/5); Playwright `web_addresses_1440.png` | **Passed** | Fixed `parse_qs(max_num_fields=12)` in `apps/explorer/server.py` (caught during screenshot review). Verified multi-input single-sender dedup, self-move/pure-burn exclusion, deterministic tie-break. |
| **WEB-03** | Web | Contained `/mine/` form at 320px and 200% zoom (zero horizontal overflow) | Playwright `320×568`..`1440×900` + DPR-2 `320/640/720` on legacy & SPA `/mine/`; `web_mine_320.png` | **Passed** | Legacy `/mine/` `#address` right edge `296.0px` at `320px`; SPA `/mine/` `#web-miner-addr` right edge `291.0px`; `0px` overflow at `320/640/720` DPR 2. |
| **WEB-04** | Web | Rendered Markdown `/guide` with TOC, heading anchors, code copy, filter, zero raw HTML | `GET /api/docs/guide`; Playwright `web_guide_1440.png` | **Passed** | `SafeMarkdown` renders GFM tables, fenced code blocks, anchor links; `extractToc` strips inline backticks for clean TOC text. |
| **WEB-05** | Web | Semantic dark HTML `/whitepaper` + Download PDF (`/whitepaper.pdf` `%PDF-1.4`) | `GET /api/docs/whitepaper`, `GET /whitepaper.pdf`; Playwright `web_whitepaper_1440.png` | **Passed** | Full readable dark HTML via `SafeMarkdown` + sticky TOC + `Download PDF` (`Content-Disposition: inline`). Missing asset 404 check passed. |
| **WEB-06** | Web | English-only & Dark-only UI (remove EN/TR & Light/Dark toggles, ignore obsolete localStorage keys) | Playwright init script (`upow_theme="light"`, `upow_locale="tr"`) on Web & Desktop | **Passed** | Forced `data-theme="dark"` and `lang="en"`; zero `EN / TR`, `Light`, or `Dark` toggle buttons rendered. |
| **HOME-01** | Home / Desk | Interactive Mining Calculator (`H/s|kH/s|MH/s`, slider, uptime, included vs additional, exact era-boundary split, `Use My Hashrate`, zero miner trigger) | `packages/network-model` Vitest; Playwright `web_home_1440.png`, `desktop_overview_1160.png` | **Passed** | Height `262,620` 24h boundary = `612,000 UPOW`; stale/unavailable suppression verified; `Use My Hashrate` reads telemetry only. |
| **HOME-02** | Home / Desk | Interactive Recent Block Sizes chart (axes, hover/focus/click inspector, Table View toggle) | Playwright Table View toggle + screenshots | **Passed** | Switches cleanly between Chart and Table views; clicking a bar opens the block in Explorer. |
| **HOME-03** | Home / Desk | Pure numeric `Block Height` tile without `v1.0.3` or `Live` badge inside height card | Playwright assertions on Web & Desktop Overview tiles | **Passed** | Verified neither `1.0.3` nor `LIVE` appears inside the `Block Height` metric tile. |
| **DESK-01** | Desktop | Hover/focus overlay icon-rail sidebar (`56px → 216px`), zero collapse button, **0px** main content shift, collapses on navigation | Playwright `DESK-01` hover check + click-blur fix | **Passed** | Expanded width `216px`, `main_shift=0.0px`. Fixed sticky `:focus-within` overlay intercepting Explorer clicks by blurring rail button on click. |
| **DESK-02** | Desktop | Animated title `U-PoW Desktop` → `Universal Proof Of Work Desktop` on hover/focus | Playwright `DESK-02` | **Passed** | Expanded cleanly on hover to `Universal Proof Of Work Desktop`. |
| **DESK-03** | Desktop | `Settings → Interface → Enable animations` toggle (honors OS reduced-motion, sets `data-animations="off"`) | Playwright `DESK-03` | **Passed** | Toggle sets `document.documentElement.dataset.animations = "off"` and persists in `localStorage`. |
| **DESK-04** | Desktop | `minWidth: 960, minHeight: 600` + work-area geometry clamping (`clamp_window_to_work_area`) | `cargo test --locked` (`apps/desktop/src-tauri`); Playwright `960×600..1440×900` (`desktop_overview_960x600.png`) | **Passed** | Unit test confirms clamping to small & secondary monitors; zero overflow at `960×600`. |
| **DESK-05** | Desktop | Draggable & keyboard-reorderable horizontal Wallet Tabs + isolated SQLite balance history (`1D..All` line chart) | `history_store` Rust unit test; Playwright `DESK-05` (`Alt+ArrowLeft`), `desktop_wallet_1160.png` | **Passed** | `Alt+ArrowLeft` reordered `['Primary Auto', 'Mining Rewards'] → ['Mining Rewards', 'Primary Auto']`. Section 4.8 fixture (`100+25-10.01=114.99`) verified in Rust & UI. |
| **DESK-06** | Desktop | Styled dark scrollbars across workspace and tables | `packages/ui/src/theme.css` visual review | **Passed** | Thin dark scrollbar track/thumb rules applied consistently. |
| **DESK-07** | Desktop | Calm flat dark hierarchy (hairlines/spacing instead of nested bordered cards) | Visual review of `desktop_overview_1160.png`, `desktop_wallet_1160.png`, `desktop_explorer_1160.png` | **Passed** | Clean `#0e1013` / `#14171c` / `#1b1f26` hierarchy verified visually. |
| **DESK-08** | Desktop | Accessible `Tooltip` (hover/focus, Escape closes, viewport-clamped) & zero tooltips on sidebar/titlebar | Playwright `DESK-08` | **Passed** | Opens `[role="tooltip"]` on hover, closes on `Escape`; `0` `title` attrs on sidebar/titlebar buttons. |
| **DESK-09** | Desktop | Selective `user-select` (`none` on chrome/nav/buttons, `text` on addresses/hashes/amounts/metrics) | Playwright `DESK-09` | **Passed** | Verified `button.userSelect === "none"` and `.upow-metric-value.userSelect === "text"`. |
| **DESK-10** | Desktop | Structured readable Explorer (Blocks/Transactions/Addresses/Mempool, active filter chips, Clear Filters, zero raw JSON dumps) | Playwright `desktop_explorer_1160.png` | **Passed** | Block `#480` renders metric cards, badges, linked table rows, and explicit `Export JSON` button only. |
| **DESK-11** | Desktop | Non-shifting `ToastHost` overlay (`2500ms` auto-dismiss, pause on hover/focus, dedup; remove inline `"Miner start: running"` banner) | Playwright `DESK-11` + `desktop_explorer_1160.png` | **Passed** | Zero `.desk-main` Y-shift on toast display; auto-dismissed cleanly after ~2.5s. |
| **DESK-12** | Desktop | Native `get_account_signing_capability` fixes unexpected passphrase prompt on DPAPI auto-unlocked wallets while keeping protected wallets locked | `wallet_manager` Rust unit test; Playwright `DESK-12` (both accounts) | **Passed** | Passwordless DPAPI account renders zero passphrase input; password-protected account requires passphrase and rejects `None`/wrong passphrase. |
| **DESK-13** | Desktop | Structured readable Mempool view (empty state + pending rows, zero raw JSON) | Playwright `DESK-13` | **Passed** | Pending tx renders cleanly with `Pending` badge, size, fee, burn. |
| **DESK-14** | Desktop | Single persistent bottom footer with interactive Mining status popover; no 2h rate tile or standalone Current Subsidy tile on Overview | Playwright `DESK-14` + `desktop_overview_1160.png` | **Passed** | Single footer displays `UPOW-TESTNET-2 · Synced · Peers: 4 · v1.0.3` + `● Mining · Running` popover. |
| **LIVE-01** | Live / Metrics | 12-interval near-live network hashrate + single bounded SSE stream (10s visible / 30s hidden fallback) | `packages/network-model` Vitest; `test_gateway_103.py`; `apps/explorer/ui/src/App.tsx` | **Passed** (local) / **Not run** (live soak) | Exact 12-interval math verified in TS & Python. Live VPS intentionally untouched per strict local-only constraint. |
| **AND-01** | Android | Dark-only palette, `48dp` min touch targets, `200%` font wrapping, rotation state preservation (`directTestnet` + `playStore` builds) | `apps/android/rust` `cargo test --locked` (3/3); Gradle offline `assembleDirectTestnetRelease assemblePlayStoreRelease` | **Passed** (native Kotlin build) / **Blocked** (Compose offline cache) / **Not run** (physical ARM64 handset) | Both unsigned APKs built cleanly offline (`BUILD SUCCESSFUL`). Jetpack Compose/Material 3 artifacts are not pre-cached in local Gradle cache; physical device testing remains pending. |

## Independent Test Suites

- **Appendix 56-check reference suite** (`scratch/reference_56.test.mjs`, reported separately from repo tests): **56/56 PASS** (`77.7ms`).
- **Repository tests**:
  - `cargo test --locked --workspace`: **PASS**
  - `cargo test --locked` (`apps/desktop/src-tauri`): **5/5 PASS**
  - `cargo test --locked` (`apps/android/rust`): **3/3 PASS**
  - `packages/network-model` `tsc` + Vitest: **10/10 PASS**
  - `packages/ui` `tsc --noEmit`: **PASS**
  - `scripts/test_gateway_103.py`: **5/5 PASS**
  - `scripts/test_gateway_102.py`: **PASS**
  - `scripts/verify_daa_and_emission.py`: **`VERIFY_DAA_AND_EMISSION_OK`**
  - `cargo audit --no-fetch`: **0 vulnerabilities** (`Cargo.lock` 208 crates, `apps/desktop/src-tauri/Cargo.lock` 428 crates against 1,709 advisories).

## Explicitly Not Run / Out of Local Scope

- Physical ARM64 Android handset testing (`POST_NOTIFICATIONS`, foreground service, thermal/battery stops, real `200%` font scale).
- Clean Windows 10/11 VM install/upgrade/uninstall & EV Authenticode signing verification.
- Firefox and WebKit long-duration Web Miner soak.
- Lean 4 `lake build` (missing offline `.olean` caches).
- Live VPS deployment or live network mining/transfers (strictly prohibited in this local-only run).
