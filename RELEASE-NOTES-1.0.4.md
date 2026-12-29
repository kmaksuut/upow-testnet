# U-PoW v1.0.4 Release Notes (`UPOW-TESTNET-2`)

> **Public Testnet Pre-Release:** Consensus invariants for `UPOW-TESTNET-2` (`UPT2`, wire v1, `chain_id=5c6927e9dd08ceea857ea9dd0367b79456eee8d650de72bcfb74e016ea0fa0cf`, HRP `ut2`, `DAA-03-6H`, `smooth-6y-annual`, zero premine) are **100% unchanged**. Existing `1.0.2` / `1.0.3` nodes upgrade cleanly in place with **zero chain reset**. Testnet units carry zero monetary value; Mainnet verdict remains **`No-go`**.

## Highlights

### 100/100 Lighthouse & Full Agentic / AI Discovery (Web)
- **Google Lighthouse Scores:** **100 / 100 / 100 / 100** on both **Desktop** and **Mobile** (`Performance`, `Accessibility`, `Best Practices`, `SEO`).
- **Brand & Social Assets:** Added crisp `favicon.svg`, `favicon.ico`, `apple-touch-icon.png`, `icon-192.png`, `icon-512.png`, `manifest.webmanifest`, and `1200×630` OpenGraph card `og-image.png`.
- **AI & Search Discoverability:**
  - `/robots.txt` explicitly welcoming `Googlebot`, `Bingbot`, `GPTBot`, `OAI-SearchBot`, `ChatGPT-User`, `ClaudeBot`, `Claude-Web`, `anthropic-ai`, `Google-Extended`, `PerplexityBot`, `Applebot`, `Meta-ExternalAgent`.
  - `/sitemap.xml`, `/llms.txt`, `/llms-full.txt`, `/openapi.json` (OpenAPI 3.1.0), `/.well-known/agent-card.json` (A2A), and `/.well-known/ai-plugin.json`.
  - **Markdown-for-Agents negotiation** (`Accept: text/markdown` or `?format=md` on core routes).
  - **WebMCP** tool registration (`navigator.modelContext?.registerTool`) with 5 read-only tools.
  - Per-route **SSR `<head>` & JSON-LD `@graph`** (`Organization`, `WebSite` + `SearchAction`, `SoftwareApplication`, `FAQPage`, `TechArticle`, `BreadcrumbList`) + semantic initial `#root` HTML.
  - Added `HEAD` support, Gzip compression, `immutable` hashed asset caching, security headers, and `Link` discovery headers.
  - Added `.skip-link`, `<main>` landmark, higher-contrast `--muted: #a8afba`, and Vite vendor chunk splitting.

### Unified Dark-Only English-Only Web & Desktop UI (25/25 Ledger IDs)
- **Plain-English Halving:** Replaced public `"Emission"` labels with `Halving` / `Halving Schedule` (*"Block rewards decrease in steps. The first change is from 1,000 to 700 UPOW, a 30% reduction."*).
- **Interactive Charts & Mining Calculator:** Added `MiningCalculator` (`Use My Hashrate`, exact BigInt era-boundary splitting), interactive `BlockSizeChart` (`Table View` toggle), and interactive `HalvingScheduleChart`. Pure numeric `Block Height` tile.
- **3-Tab Snapshot-Pinned Address Rankings (`/addresses`):** `Balances`, `Blocks Mined`, and `Outgoing Transfers` with timeframe windows, sorting, deterministic tie-breaking, pagination, coinbase/self-move/pure-burn exclusions, and multi-input single-sender dedup.
- **Rendered Docs:** Markdown `/guide` and `/whitepaper` with sticky TOC, anchor links, copyable code blocks, zero raw HTML, and Download PDF (`/whitepaper.pdf`).
- **320px & 200% Zoom Containment:** Verified `0px` horizontal overflow on both legacy and SPA `/mine/` across `320–1440 px` and DPR-2 zoom.
- **Desktop Redesign (`DESK-01..14`):** Hover/focus overlay icon-rail (`0px` content shift, blurs on click), animated `U-PoW Desktop` → `Universal Proof Of Work Desktop` title, draggable & keyboard-reorderable Wallet Tabs, isolated SQLite balance history (`1D..All` line chart), **`DESK-12` DPAPI auto-unlock fix** (no spurious passphrase prompt on passwordless wallets; protected wallets remain locked), single bottom footer with Mining status popover, `2500ms` non-shifting `ToastHost`, `Enable animations` toggle, `960×600` work-area clamping, and readable Explorer/Mempool (zero raw JSON dumps).
- **Independent Desktop Updates (Section 10.1):** `Stable` / `Beta` / `Nightly` channels, `desktop-v*` SemVer policy, `Update Now / Install on Exit / Remind Me Later / Skip This Version`, and `.github/workflows/desktop-release.yml`.
- **Android (`AND-01`):** Dark-only palette, `48dp` minimum touch targets, `200%` font wrapping, and rotation tab persistence in both `directTestnet` and `playStore` flavors.

## Verification
- **Lighthouse Desktop:** `100 / 100 / 100 / 100`
- **Lighthouse Mobile:** `100 / 100 / 100 / 100`
- **Appendix 56-check reference suite:** `56/56 PASS`
- **Repo tests:** `cargo test --locked --workspace`, `apps/desktop/src-tauri`, `apps/android/rust`, `packages/network-model` (`10/10`), `scripts/test_gateway_103.py`, `scripts/test_gateway_102.py`, `scripts/verify_daa_and_emission.py`, and Playwright visual/E2E suite all pass.
