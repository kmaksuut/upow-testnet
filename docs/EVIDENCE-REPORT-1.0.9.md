# U-PoW 1.0.9 engineering evidence

2027-01-02 · UPOW-TESTNET-2 · [Draft PR 1](https://github.com/kmaksuut/upow-testnet/pull/1)

## Decision ledger

| Scope | Decision | What would change the decision |
| --- | --- | --- |
| Closed local tests | PASS for isolated development | Continue with disposable state and explicit starts. No external worker intake |
| Private operator service | HOLD | Approve an endpoint, double-check the fallback address, recover a consistent backup and reconcile actual coinbases before connection |
| 1.0.9 prerelease | HOLD | Review one source revision, resolve release blockers, align all versions, reproduce assets, sign and verify client upgrades |
| 1.1.0 open testnet | HOLD | Separate owner decision after closed-pilot issues are resolved. Require independent operators and a monitored seven-day test with a rollback plan |
| Mainnet | NO-GO | Separate parameters, policy, external security audit, evidence of recovery and a new decision |

See the [successor checklist](RELEASE-VERIFICATION-AND-MIGRATION.md) for controlled staging, recovery and monitoring. No release, tag, public mining, automatic start, new chain, reset, new spending scheme, VPS change or mainnet activation. Two PCs and two phones with intermittent mining are the expected pilot environment. An idle interval alone cannot diagnose a stall. Correlate independently observed tips, jobs, connected workers, process uptime and work before attributing a gap.

## Source and installed versions

Local HEAD remained b60013adb3f89f6bd9f196a0d21a9480d5dbcf72 with pre-existing modifications. GitHub main started at 32bb05fe9e12cac65f37406bd41cff2598656338. The initial candidate d3bbd1898b261c0c40bed1ac6cb38a5262ace58d was compared to the local file tree with canonical LF text and untouched binary blobs. Its tree was 366a68e6f2ba6404f9ce77d13fb24d26d07f16c3. The [first implementation revision](https://github.com/kmaksuut/upow-testnet/commit/73fb95835adc67348a832886f01af43f2884455d) has tree aa2ca1ee1c95bef97aea25163eced1e905a9a724. The [reward and build revision](https://github.com/kmaksuut/upow-testnet/commit/6c7e93351ab6d764750c4488545b634231320cac) fixes shared reward attribution and documents reproducibility. All six jobs in [run 53268206923](https://github.com/kmaksuut/upow-testnet/actions/runs/53268206923) passed on that revision. The verified PR #1 checkpoint [e180f698786cfe3d3c69e1b544700023be36492e](https://github.com/kmaksuut/upow-testnet/commit/e180f698786cfe3d3c69e1b544700023be36492e) (tree `8994b06c156e7e62a98b189228f7537ecd7d8b1a`) passed all six jobs in [run 53269228021](https://github.com/kmaksuut/upow-testnet/actions/runs/53269228021) (android-validation, desktop-windows, wasm-artifacts, formal-lean, rust-workspace-and-pq, web-gateway-and-tls). This follow-up updates the six web/UI/test files (dashboard timeout, shape validation, late-reply sequence guard, stable mobile loading cards, separated Markdown code copy toolbar with retry and underlined doc links, and expanded acceptance checks) plus this evidence report with post-fix Lighthouse 13.9.1 cold/warm runs and the verified height-751 historical SQLite replay. Review [the complete diff](https://github.com/kmaksuut/upow-testnet/pull/1/files). Verify the new Actions run on the pushed head SHA independently. Results of [run 53192463228](https://github.com/kmaksuut/upow-testnet/actions/runs/53192463228) cover the first implementation revision only. All six jobs passed.

| Surface | Tested or installed | Published or deployed |
| --- | --- | --- |
| Node, API, CLI, web and desktop | Source metadata aligned to 1.0.9 (Android `versionCode = 10010`). Pool wire v3, state payload v2, directory v1, lab v1 | Existing v1.0.8 tag retained. No 1.0.9 tag or promotion |
| Windows | Host tests, app typecheck and disposable installer fixtures | No clean VM install, signed executable or update delivery |
| Android | 1.0.8 versionCode 10009, two unsigned ARM64 packages | No handset install, verified signer lineage or store submission |
| Explorer | Production frontend build, synthetic local server, local Python tests | Remote assets and proxy headers unknown |
| VPS and chain | No authenticated deployment access or supplied consistent archive | Installed revision, live service state, peers, tip, payouts, storage and uptime unverified |

Use `git diff --stat d3bbd1898b261c0c40bed1ac6cb38a5262ace58d...HEAD` in a clean checkout of the candidate. Local verification used a clean source export and separate build directories, then compared Git trees. Old prompts, private notes, runtime keys, node data and generated native binaries are excluded. Tracked WASM files are release inputs under review. The [candidate inventory](sbom/dependency-inventory-1.0.9.json) records six Cargo locks, six npm packages, 48 vendored files and Gradle inputs. Its source_commit refers to the local base. Compare the checkout hashes, then regenerate from the reviewed tagged source and produce artifact-specific SBOMs before signing.

## Findings and remaining work

PASS applies only to the named scope. PARTIAL indicates working local changes with missing verification or functionality. BLOCKED requires unavailable inputs. No combined score.

| ID | Result | Change and evidence | Remaining work and owner |
| --- | --- | --- | --- |
| B01 | PASS | Local tree compared to the PR base, private files excluded, MIT and historical links checked. CI changes cover both JNI variants, real CLI, sharechain and fresh WASM | Release engineering must review the eventual signed revision |
| B02 | PARTIAL | R01-R23 mapped below. Clean builds found path leakage and a miner WASM byte mismatch. Relative dependency paths and path remapping restored local reproducibility | Release engineering to repeat on pinned builders, complete external gates and issue final SBOMs |
| M01 | PARTIAL | Solo and Pool on Desktop, Mini on direct Android, Store packaging verified. No external pool advertised | Client team to confirm the fallback review, cold starts, pin display and device behavior on physical hardware |
| M02 | PARTIAL | CLI startup, pin preservation, wrong policy, public admin, missing opt-in, missing state and required fallback tested. See [POOL-PILOT.md](POOL-PILOT.md) | Operator to test true peer loss, authenticated stats, rotation, storage failures and restoration |
| M03 | PARTIAL | Replaced double allocation and unfunded carry with exact direct outputs. Checked owner capacity and attribution, 900/100, remainder, first fallback, maturity display, reorg and one-atom fee | Accounting team to replay actual candidate-to-output histories, interrupted writes, lost replies and old metadata |
| M04 | PARTIAL | Worker profiles, work-weighted rates, partial oldest share, bounded window and seeded sensitivity model | Mining team to measure real energy, thermal limits, stale work, latency and profile tuning |
| M05 | PARTIAL | Three distinct local stores and pinned peers independently validate a [shadow sharechain](SHARECHAIN-LAB.md) across partition, restart and reanchor | Protocol team to prove full L1 templates, data availability, durable payouts, long histories and independent operators |
| M06 | PARTIAL | Shared Rust client, JNI/Tauri, pinned terms review, explicit one-use consent, cancellation during handshake, unacknowledged counters, correlation and profile selection. Removed old solo JNI. Native and JVM tests below | Client team to test physical thermal, battery, low RAM, accessibility, restart and offline recovery |
| P01 | PARTIAL | Pools list and details, separate badges, policy, aggregate counts and history. 11-route headless acceptance (all 23 journeys PASS, 0 px transfer heading shift, 84.1 KiB gzip Home JS) and 90-run post-fix Lighthouse 13.9.1 cold/warm matrix (Mobile `/explorer` CLS 0.1137 -> 0.0000; `/guide` & `/whitepaper` Accessibility 100) | Web team to verify assistive technology, authenticated personal views, and pre-existing `HalvingScheduleChart` SVG button `label-content-name-mismatch` on `/explorer/supply`. No verified live operator history |
| P02 | PARTIAL | Server-side expiry, unique identities, dual official review and independent commercial labels. Test directory suite | Moderators must provision a real mailbox, verify identities and maintain separately authenticated approvals and appeals |
| P03 | PARTIAL | Same-origin GET routes, OpenAPI, time limits, per-pool history, bounded sessions. No remote URL ingestion | Operators must authenticate collectors and supply private miner identity and long-term reconciled history |
| T01 | PARTIAL | Receipt classification, explicit zero-confirmation cautions, Android lifecycle mapping, output position and maturity. Historical balances can change across reorgs | Wallet team to reconcile replacement, eviction, restoration and observer disagreement end to end |
| T02 | PARTIAL | Preserved tier selection and insufficient-change rejection. Stratum coalesces admission notices. Depth 25 accepted and 26 rejected, replacement and 72-hour expiry tested | Network team to measure p95 under load, recipient visibility and each client template path |
| T03 | PARTIAL | Bilateral channel, revocation, watchtower and replay guard test passed. No automatic redirect of pending L1 payments | Channel team to verify real funding, both exits, disputes, offline recovery and unsupported recipients |
| S01 | PARTIAL | PQ transport and release verifier tested, transaction consensus unchanged. Six cached scans | Security owner to inspect production identities, live edge, key custody, refreshed advisories and independent audit |
| S02 | PARTIAL | Explicit transport, policy and checkpoint versions. Mismatch and incomplete restore rejected | Protocol team to rehearse mixed versions and old backup recovery. No activation selected |
| S03 | PARTIAL | Synthetic scale checks, local failover, client packaging, and strict historical prefix replay (2026-12-30 backup, height 751, 37.01 s release mode, exact height-740 & height-751 fingerprints) completed. Current-tip backup, live VPS health, physical devices, and monitored 168-hour run remain open | Operations to obtain a current consistent snapshot, compare independent tips, verify deployed services and perform the monitored run |

## Executed tests

Counts overlap. The host used Windows, rustc 1.100.1, Node 26.13.0, Python 3.14.7, JDK 21, Gradle 8.11.1 and NDK 27.1.12297006. Existing tool and dependency caches were used.

| Command or suite | Result and output |
| --- | --- |
| `cargo test --workspace --offline --locked --no-fail-fast -- --skip three_node_failover_and_rejoin_preserves_consensus --skip replay_live_snapshot_read_only_if_configured` | 78 passed, zero failures, two filtered. The optional strict job returns early unless explicitly enabled |
| `cargo test --release --offline --locked -p upow-node --test three_node_failover --test sharechain_lab` | One failover and one lab test passed. Initial failover 292.76 s, repeat 121.60 s. Local PoW time varies. Repeat on the final revision before release |
| `cargo test --offline --locked -p upow-node --test p2pool_and_stratum_suite --test sharechain_lab` | An earlier clean export passed 7 + 1. The extended pool suite passed 9 including explicit approval, wrong fallback, cancellation and stale review. Workspace also includes both suites |
| `cargo build --offline --locked -p upow-cli` then `python scripts/test_pool_cli.py` | 1 process-level test, two starts using the same temporary identity and rejection of incomplete or incompatible recovery. The Explorer read the actual operator export, differentiated idle workers from missing rate, and expired stale samples. |
| `cargo test --offline --locked --manifest-path <dir>/Cargo.toml` | apps/desktop/src-tauri 17, apps/desktop/installer/src-tauri 2, apps/android/rust default 6 and with `--features direct-mining` 7 |
| `npm --prefix apps/desktop run check` and `npm --prefix apps/desktop test` | Typecheck passed, 6 tests. `node scripts/test_desktop_qr.mjs` decoded 3/3 using JDK 21 and ZXing |
| `npm --prefix packages/network-model test` | 14 passed across two files |
| `npm --prefix apps/explorer/ui run typecheck`, `tsc -p packages/ui --noEmit`, `node scripts/test_safe_markdown.mjs`, `npm --prefix apps/explorer/ui run build` | Passed. Output apps/explorer/dist (Home initial JS 84.1 KiB gzip, zero lazy miner/wallet chunks on `/`) |
| `npm --prefix apps/desktop run check`, `npm --prefix apps/desktop test`, `npm --prefix apps/desktop run build`, `cargo test --offline --locked --manifest-path apps/desktop/src-tauri/Cargo.toml` | Typecheck passed, 6 Node tests, Vite build passed, 17 Desktop Rust tests passed |
| `python scripts/verify_web_ui_acceptance.py --out-dir <local-output>` | `ok: true`, 18 screenshots, 11 unique SSR headings, 84.1 KiB gzip runtime/disk Home JS, 320-1440 px, 58 px 320 px header, 0 overflow/console/HTTP/page errors. All 23 journeys passed: `overview_transfer_shift_px: 0.0`, loading placeholders (18), unavailable/stale/offline recovery, late out-of-order reply ignored, short chain (2 blocks), real empty snapshot, missing optional transactions, `/guide` & `/whitepaper` clipboard denial/retry, underlined doc links, narrow 320 px code-block wrap/select/focus. Cold mean 101.7 ms, warm mean 56.9 ms. Synthetic fixture only (height 14, 15 headers) |
| Lighthouse 13.9.1 / Chrome 159.0.8154.113 (`agentic-browsing-config.js`, loopback `--gateway-port 0`, synthetic DB height 14) | 72 cold + 18 warm post-fix runs (compared against 68 cold pre-fix at `e180f698`). All 45 desktop runs scored `100/100/100/100/100`. Mobile `/explorer` improved from `96/100/100/100/97` (`CLS 0.1137`) to `99/100/100/100/100` (`CLS 0.0000`). `/guide` Accessibility improved from `96` to `100` on desktop and mobile (`link-in-text-block` and `label-content-name-mismatch` resolved). `/whitepaper` scored `100/100/100/100/100` desktop, `99/100/100/100/100` mobile, `CLS 0.0000`. COOP `same-origin` and COEP `require-corp` preserved on `/mine/`. See matrix below |
| `python scripts/<name>.py` | test_gateway_102 OK, test_gateway_103 9, test_pool_directory 10, test_repo_hygiene 5, test_health_regression_p0 4, test_proxy_and_status_contracts 6, test_live_monitoring 6, test_tls_pq04 5, verify_daa_and_emission matched specification |
| `node scripts/test_safe_markdown.mjs` and `scripts/test_release_pipeline.ps1` | Safe rendering passed. 8/8 disposable release checks. No production signing |
| `python scripts/build_web_wasm.py --offline --fresh` | Initial miner bytes differed across checkout directories. The revised script stages LF Rust sources and unmodified app locks with crate paths relative to each isolated Cargo root. Two clean exports, a fresh --require-match run and an independent --check-rebuild yielded matching wallet and miner bytes on this Windows toolchain. The verifier also instantiated the miner, checked buffer bounds and rejected three malformed proof fixtures |
| `node apps/web-miner/worker.test.mjs`, `node apps/web-wallet/keys.test.mjs`, `node scripts/verify_wasm_outputs.mjs --wallet-wasm <fresh-wallet> --miner-wasm <fresh-miner>` | Worker harness 10/10, wallet entropy adapter 4/4. The selected clean build matches checked-in assets. A strict negative test rejected differing bytes. Repeat with --require-match on the release builder. Cross-platform byte identity remains unverified |
| `cargo audit --no-fetch -f <lock>` | All six exited 0. Offline database freshness uncertain and index cache lock warnings. Online dependency checks outstanding |
| `UPOW_REQUIRE_SNAPSHOT_DB=1 UPOW_SNAPSHOT_DB=<disposable-copy> cargo test --release --offline --locked -p upow-storage --test snapshot_replay_bench replay_live_snapshot_strict_job -- --nocapture` | **PASS (historical prefix only).** Verified 2026-12-30 `UPOW-TESTNET-2` archive (`2,756,608 B`, `wal_size=0`, `integrity_check=ok`, `quick_check=ok`, `pruned_below_height=0`, `validation_origin=genesis_replay`). Original and copy SHA-256 unchanged pre/post: `d9b957f898b0c8153ec491ed309c68997d862d89a0448d0f038ca5ce6a9d822d`. Replayed 751 blocks in `37.01 s` (`20.29 blocks/s`, release mode; unoptimized debug exceeded 600 s so canceled and rerun in release). Tip height `751`, tip ID `532a527d10109d4abbc155478d97c22c20a9c39994077bdff5ab5aaf6cff0a664c743f579be5957c2e45314c04683c96`, cumulative work `0x0000...23516a` (`2,314,602`), UTXOs `194`, issued `75,100,000,000,000 uni`, burned `11,199,999,999 uni`, circulating `75,088,800,000,001 uni`. Height-740 ID `b795bed6ae50391961c658595066302230859d1714fc829b547c86e3fe9038972b4f8593907fee127e6ecede85c64f7f` and fingerprint `f35279ff2777a4f038584c3e982b81491726fd7b76e80ca37c104a544013f4c3486023b4de6befca821f68abf42ff04a` matched. Height-751 fingerprint `4f5cc9ad733860b7fd52ecfc7b31bc49183806664907e36478157046c7666256f582ef06ee98ed2d24c2d591f0083a19`. Active node `chain.db` untouched. Current-tip authorized backup, independent tip comparison and payout reconciliation remain open |
| `cargo test --offline --locked -p upow-storage --test snapshot_replay_bench` (env unset) | 3 passed (strict job no-ops without `UPOW_REQUIRE_SNAPSHOT_DB=1`; synthetic fixture passed) |
| Lean v4.32.0 | Local mathlib checkout incomplete. GitHub formal-lean passed on `e180f698` (run `53269228021`) including UPOW and AxiomsAudit. No claim of a proof for this new pool code |

### Lighthouse 13.9.1 post-fix matrix (synthetic fixture, height 14)

Categories reported as `Performance / Accessibility / Best Practices / SEO / Agentic Browsing` (medians; min = max on every route/preset group). Desktop: `1350x940`, scale `1`, `40 ms` RTT, `10240 kbps`, CPU `1x`. Mobile: `412x823`, scale `1.75`, `150 ms` RTT, CPU `4x`. Cold runs use fresh disposable profiles; warm runs immediately reuse the final cold profile with `--disable-storage-reset`.

| Route | Preset | Cold (n) | Cold scores | Cold CLS (med / max) | Cold LCP / TBT (med) | Warm (n) | Warm scores | Warm CLS | Warm LCP / TBT | Pre-fix cold note (`e180f698`) |
| --- | --- | ---: | --- | --- | --- | ---: | --- | --- | --- | --- |
| `/` | desktop | 5 | `100/100/100/100/100` | `0.0005 / 0.0005` | `405 ms / 0 ms` | 1 | `100/100/100/100/100` | `0.0005` | `405 ms / 0 ms` | `100/100/100/100/100` (`CLS 0.0004`) |
| `/` | mobile | 5 | `100/100/100/100/100` | `0.0000 / 0.0000` | `1655 ms / 0 ms` | 1 | `100/100/100/100/100` | `0.0000` | `1656 ms / 13 ms` | `100/100/100/100/100` (`CLS 0.0000`) |
| `/explorer` | desktop | 5 | `100/100/100/100/100` | `0.0000 / 0.0000` | `447 ms / 0 ms` | 1 | `100/100/100/100/100` | `0.0000` | `447 ms / 0 ms` | `100/100/100/100/100` (`CLS 0.0018`) |
| `/explorer` | mobile | 5 | `99/100/100/100/100` | `0.0000 / 0.0000` | `1958 ms / 0 ms` | 1 | `99/100/100/100/100` | `0.0000` | `1958 ms / 0 ms` | `96/100/100/100/97` (`CLS 0.1137`) |
| `/explorer/transactions` | desktop | 5 | `100/100/100/100/100` | `0.0001 / 0.0001` | `489 ms / 0 ms` | 1 | `100/100/100/100/100` | `0.0001` | `487 ms / 0 ms` | `100/100/100/100/100` (`CLS 0.0001`) |
| `/explorer/transactions` | mobile | 5 | `99/100/100/100/100` | `0.0000 / 0.0000` | `2109 ms / 0 ms` | 1 | `99/100/100/100/100` | `0.0000` | `1960 ms / 0 ms` | `99/100/100/100/100` (`CLS 0.0022`) |
| `/explorer/supply` | desktop | 5 | `100/100/100/100/100` | `0.0001 / 0.0001` | `489 ms / 0 ms` | 1 | `100/100/100/100/100` | `0.0001` | `487 ms / 0 ms` | `100/100/100/100/100` (`CLS 0.0001`) |
| `/explorer/supply` | mobile | 5 | `99/100/100/100/100` | `0.0008 / 0.0008` | `2110 ms / 0 ms` | 1 | `99/100/100/100/100` | `0.0008` | `2109 ms / 0 ms` | `99/100/100/100/100` (`CLS 0.0008`) |
| `/guide` | desktop | 5 | `100/100/100/100/100` | `0.0000 / 0.0000` | `487 ms / 0 ms` | 1 | `100/100/100/100/100` | `0.0000` | `488 ms / 0 ms` | `100/96/100/100/100` (`CLS 0.0000`) |
| `/guide` | mobile | 5 | `99/100/100/100/100` | `0.0000 / 0.0000` | `1958 ms / 6 ms` | 1 | `99/100/100/100/100` | `0.0000` | `1957 ms / 0 ms` | `99/96/100/100/100` (`CLS 0.0000`) |
| `/mine/` | desktop | 5 | `100/100/100/100/100` | `0.0029 / 0.0029` | `446 ms / 0 ms` | 1 | `100/100/100/100/100` | `0.0029` | `448 ms / 0 ms` | `100/100/100/100/100` (`CLS 0.0029`) |
| `/mine/` | mobile | 5 | `100/100/100/100/100` | `0.0195 / 0.0195` | `1805 ms / 0 ms` | 1 | `100/100/100/100/100` | `0.0195` | `1805 ms / 0 ms` | `100/100/100/100/100` (`CLS 0.0195`) |
| `/pools` | desktop | 2 | `100/100/100/100/100` | `0.0000 / 0.0000` | `489 ms / 0 ms` | 1 | `100/100/100/100/100` | `0.0000` | `488 ms / 0 ms` | `100/100/100/100/100` (`CLS 0.0000`) |
| `/pools` | mobile | 2 | `99/100/100/100/100` | `0.0000 / 0.0000` | `1957 ms / 0 ms` | 1 | `99/100/100/100/100` | `0.0000` | `1959 ms / 0 ms` | `99/100/100/100/100` (`CLS 0.0000`) |
| `/pools/upow` | desktop | 2 | `100/100/100/100/100` | `0.0000 / 0.0000` | `487 ms / 0 ms` | 1 | `100/100/100/100/100` | `0.0000` | `488 ms / 0 ms` | `100/100/100/100/100` (`CLS 0.0000`) |
| `/pools/upow` | mobile | 2 | `99/100/100/100/100` | `0.0000 / 0.0000` | `1957 ms / 0 ms` | 1 | `99/100/100/100/100` | `0.0000` | `1957 ms / 0 ms` | `99/100/100/100/100` (`CLS 0.0000`) |
| `/whitepaper` | desktop | 2 | `100/100/100/100/100` | `0.0000 / 0.0000` | `487 ms / 0 ms` | 1 | `100/100/100/100/100` | `0.0000` | `486 ms / 0 ms` | Not in 68-run pre-fix batch |
| `/whitepaper` | mobile | 2 | `99/100/100/100/100` | `0.0000 / 0.0000` | `1957 ms / 0 ms` | 1 | `99/100/100/100/100` | `0.0000` | `1958 ms / 23 ms` | Not in 68-run pre-fix batch |

Remaining non-passing binary Lighthouse audit notes (zero score impact on affected categories): `/explorer/supply` flags pre-existing `label-content-name-mismatch` on interactive `<g role="button">` bars inside `packages/ui/src/HalvingScheduleChart.tsx` (Accessibility remains `100`); `/mine/` flags `bf-cache` due to required `COOP: same-origin` / `COEP: require-corp` isolation headers.

## Android and web assets

Build ARM64 twice using `cargo build --offline --locked --manifest-path apps/android/rust/Cargo.toml --target aarch64-linux-android --release --no-default-features`, adding `--features direct-mining` only for directTestnet and using 16 KiB page linker settings. Stage each library under its own flavor. In apps/android run Gradle offline for `:app:testDirectTestnetDebugUnitTest :app:testPlayStoreDebugUnitTest :app:assembleDirectTestnetRelease :app:assemblePlayStoreRelease :app:lintDirectTestnetDebug :app:lintPlayStoreDebug`. The local build used direct Gradle invocation. The updated packaging wrapper also needs release-environment verification.

Each JVM suite reported 21 tests with zero failures, errors or skips. Both debug lint tasks and unsigned release assemblies succeeded. Inspect apps/android/app/build/outputs/apk/{flavor}/release. Both passed `zipalign -c -P 16 4`. The direct APK contains nativePoolControl, nativeVerifyReleaseManifest, the miner service and install flow. Play excludes those symbols, DEX markers and install permissions. Neither package contains nativeEvalRemoteWorkSlice.

| Local asset | Bytes | SHA-256 |
| --- | ---: | --- |
| app-directTestnet-release-unsigned.apk | 6077126 | 0f39ed05383ca689cd808cab23421d864f3b9e080b1c6759e11f404c6c4abc29 |
| app-playStore-release-unsigned.apk | 2850310 | 77c0767c0b01908871092b9c961389d52a4845e2678ff6e8b05e3a5ef6cd5227 |
| apps/web-wallet/keys.wasm | 323629 | fe55e19e324fe8e548c658e467d3587e4d0deb78456f8d721017823ef729b537 |
| apps/web-miner/miner.wasm | 78178 | 5f18674741baac0a06e0d527e954ead77e00950d34d02ee3f93eb1147e478686 |

## R01-R23 recheck

Read the [previous evidence](EVIDENCE-REPORT-1.0.8.md) for historical checks. The following observations apply to this work only. Test names below refer to the commands in the preceding table.

| ID | Representative path | Local evidence and residual gate |
| --- | --- | --- |
| R01 | crates/upow-crypto/src/release_manifest.rs | Workspace origin and SemVer tests. Repeat with real release |
| R02 | crates/upow-crypto/src/agility.rs | Rotation and inventory tests. Real rollback floors unverified |
| R03 | scripts/release-preflight.ps1 | 8 disposable cases. Production promotion disabled |
| R04 | crates/upow-cli/tests/release_verify_r04.rs | Offline CLI fixture passed. Recheck actual signed bytes |
| R05 | apps/desktop/src-tauri/src/updater_policy.rs | Desktop and installer tests. Windows VM handoff pending |
| R06 | apps/android/app/src/main/java/local/upow/testnet1/data/AppUpdater.kt | JVM checks and binary inspection. Real APK signature lineage blocked |
| R07 | apps/desktop/src/App.tsx | Typecheck. Interactive installer journeys not run |
| R08 | apps/android/app/build.gradle.kts | Direct and Play JNI, DEX and permission separation checked |
| R09 | crates/upow-wallet/src/journal.rs | Rust receipts, desktop retry and Android recovery. Congested live path pending |
| R10 | scripts/build_web_wasm.py | See reproducibility and offline audit findings above |
| R11 | crates/upow-storage/tests/snapshot_replay_bench.rs | Local failover passed. Strict historical height-751 prefix replay passed (`37.01 s`, release mode); current-tip authorized archive and payout reconciliation still open |
| R12 | docs/MAINNET-READINESS-RECORD.md | Record updated. No new chain |
| R13 | packages/ui/src/PaginationBar.tsx | Gateway ranking and bounded page fixtures. Real long histories pending |
| R14 | apps/explorer/ui/src/main.tsx | 84.1 KiB gzip Home JS; 90-run post-fix Lighthouse 13.9.1 cold/warm matrix passed (Mobile `/explorer` CLS `0.0000`; all desktop `100` across all 5 categories; `/guide` Accessibility `100`) |
| R15 | apps/explorer/seo.py | OpenAPI, ARD and discovery tests. No claims on search visibility |
| R16 | packages/network-model/src/schedule.ts | 14 network-model tests and local Mine route |
| R17 | scripts/gateway_router.py | Proxy tests passed. Deployed headers and both edges unverified |
| R18 | packages/ui/src/SafeMarkdown.tsx | Safe Markdown XSS test, underlined doc links, separated copy toolbar with denial/retry, 320 px narrow wrap/focus, and `/guide` + `/whitepaper` Accessibility `100`. Assistive-tech manual review outstanding |
| R19 | apps/desktop/src/lib/qr.ts | 3 decoded QR fixtures and account-label tests |
| R20 | crates/upow-storage/src/store.rs | Prune horizon test passed. Live DB, WAL, spool and capacity reconciliation blocked |
| R21 | README.md and GUIDE.md | Five hygiene checks. Removed duplicates remain absent. Published releases unchanged |
| R22 | apps/android/app/src/test/java/local/upow/testnet1/MinerSettingsAndNavTest.kt | JVM navigation checks. Handset and TalkBack not run |
| R23 | apps/android/app/src/main/java/local/upow/testnet1/miner/MinerController.kt | JVM and host tests. Sustained battery, screen-off and thermal measurements not run |

## Accounting, load and transaction interpretation

A client formerly checked the syntax of the pool fallback without showing the actual destination before starting. Native clients now pause after the pinned handshake. The address requires a one-use approval before worker allocation. A CLI operator separately supplies the expected fallback. Stop also cancels handshakes that have received no response. The operator can still misrepresent jobs. Real canonical payout inspection remains required.

The old Explorer ranking attributed the entire reward to output zero. The revised ranking sums per recipient and counts the same block once per recipient. The legacy blocks_mined field aliases reward_blocks. It does not measure physical miners. The singleton miner field is empty on shared payouts. The node now avoids writing a false unique miner for new multi-output metadata. Recheck old indexed metadata against full bodies before relying on old pruned records. No destructive reindex was attempted.

The signed pool_template_exact_fee_burn_and_coinbase_spend_boundary fixture in crates/upow-mempool/tests/mempool_v2_suite.rs builds a template before and after accepting a signed transfer, then applies an independent explicit burn. It checks the new transaction root, two actual output amounts, exact fees, rejected under-allocation, the 257-output refusal and a signed spend of a template reward at H+99, H+100 and H+101. A synthetic view rollback restores immaturity and removing the outpoint invalidates the spend. This is local consensus validation using a test view. It cannot replace historical PoW and UTXO replay.

The gateway fixture verifies 122 UPOW sent, 878.99999996 UPOW returned, 0.00000001 UPOW fee, a combined 1000.00000001 UPOW coinbase, repeated recipients, output indexes and H+99/100/101 candidate eligibility followed by rollback. It tests **presentation**, not replay of an actual spend. A share may leave the window without a payment. Check canonical block ID, coinbase txid and output number before recording a reward. After reorg invalidate orphaned inclusions. Eligibility requires candidate height at least H+100 and an actual unspent output. A pending receipt or a fast channel update never supplies chain confirmations.

Run `python scripts/simulate_pool_window.py` for 20 combinations, 20 seeds each starting at 109. Values are mean, approximate 95% half-width (1.96 standard errors), and sample count. Gap samples omit runs without two payments. Inputs include 4, 20, 256, 257 and 1,000 proposed owners, 0.5-1,000 H/s, 100x jumps, churn, idle time, random 2% loss and one gateway outage. Each synthetic block clock is independent of share arrivals. The model assumes instant difficulty adaptation, no forks and exact reward conservation. It cannot estimate real earnings or hardware throughput.

Under 1,000 proposed workers at 1,000 H/s, 744 owners were refused. A single operator therefore did **not** process the whole offered 1 MH/s. At 45-second spacing, 34,560 expected attempts allowed one output per modeled block, leaving 214.4 +/- 2.75 accepted owners without an output during the simulated session. At 120,000,000 attempts the same offered load averaged 237.61 +/- 4.12 outputs with zero such owners in this sample. This motivated the larger configurable pilot default. It remains bounded by 2,160 records and 256 owners. Recalibrate using verified jobs before enrollment. Splitting production windows or modifying live policy requires accounting review. A synthetic result does not validate sustained load, denial of service resilience or payout timing.

## Compatibility and operational risks

| Layer | Boundary | Recovery or change |
| --- | --- | --- |
| L1 | UPT2, ut21, 120-second mean, smooth-6y-annual and ML-DSA-44 transaction validity preserved | Keep all history. No reset or spending-rule activation |
| Transport | TLS 1.3 SecP384r1MLKEM1024, mutual ML-DSA-87 identity, AES-256-GCM/SHA-384. Workspace rustls 0.23.49 and aws-lc-rs 1.19.0 | Verify chain, genesis, service and version. Rotate via separately verified pins. Recheck deployed revocation, downgrade and early-data settings |
| Pool | Protocol 3 required. No implicit legacy, Solo or third-party fallback | Stop old clients, reconcile receipts, upgrade operator and workers together. Re-pin explicitly |
| Accounting | v2 inside p2pool-state-v1.json. Only compatible validated v1 state with no outstanding credit can migrate | Keep sealed pre-upgrade backups. Reject wrong policy or identity. No downgrade after new writes without reconciliation |
| Lab | Sharechain v1 loopback service and separate local checkpoints | Reject wrong epoch, anchor or unknown versions. No L1 activation |
| API and clients | upow-pools-v1 additive aggregate fields. Direct and Play are separate builds | Directory changes cannot authorize payments. Keep private worker identities and application records out of HTTP |
| Update trust | Detached ML-DSA-87 verification where implemented, Android platform APK signing, Windows platform verifier and public Web PKI remain distinct | Verify production key custody, floor, manifest digest, installer and APK lineage separately. No unsigned delivery |

The [NSA CNSA 2.0 FAQ](https://www.nsa.gov/Portals/75/documents/CNSA%20Suite%20documents%2009-2026/CSI_CNSA_2.0_FAQ_.pdf), [FIPS 203](https://csrc.nist.gov/pubs/fips/203/final) and [FIPS 204](https://csrc.nist.gov/pubs/fips/204/final) inform this engineering review. CNSA addresses US National Security Systems. No U-PoW certification or requirement to reinterpret historical ML-DSA-44 signatures follows. The hybrid transport, SHA3-384 commitments, fips204 0.5.2 transaction implementation and platform trust paths must be reviewed by purpose. See [the signature boundary](PQ06-TRANSACTION-SIGNATURE-BOUNDARY.md).

Future spend schemes must have a separately reviewed version and resource budgets for public keys, signatures, validation and block size. Define opt-in address migration, treatment of dormant accounts, activation height, old-node rejection, historic replay and rollback across activation before any deployment. Expanding accepted L1 validity can split older nodes and requires a coordinated consensus decision. Peer, operator, display and storage upgrades cannot authorize unknown spending rules. No administrator override.

### Required before any external activation

1. **Critical, accounting and operations.** Reconcile actual template recipients with independent archive outputs. Exercise full disk, writer stalls, concurrent workers, lost replies, checkpoint rollback, chain replacement and interrupted upgrades. Stop intake on loss, duplication or unexplained recipients.
2. **Critical, release owner.** Rotate disclosed access credentials outside chat. Verify a restricted deployment identity and host fingerprint. Review one source revision, sign with existing custody, validate the signed inventory and test installation and rollback floors. No secret may enter logs or the repository.
3. **High, node and client teams.** Verify sustained mixed hardware, peak RSS, verification queue latency, disconnections, stale work, unknown status after submission and reorg. Measure send, admission, independent observation, recipient visibility, template and canonical inclusion separately. The 3-second pending target is unmeasured. Keep the 120-second mean.
4. **High, infrastructure.** Obtain an authorized SQLite Backup API snapshot, replay it strictly and compare independent tips and state. Inventory the VPS read-only, verify offline restore, stage a versioned build, test behind closed ingress, then canary before an atomic switch. Monitor assets, network, payouts, storage and clients. Revert binaries and compatible configuration on failure without rolling back the ledger or security floors.
5. **Medium, UX and governance.** Run signed-device journeys, clean Windows, NVDA and TalkBack, Lighthouse cold/warm batches and visual comparisons. Provision authenticated moderation, appeals and collector custody. Capture operator consent and per-user authentication before private history. Keep L2 opt-in disabled pending safe exits.
6. Require independent security review and a separate opening decision. Checks can expose defects. A passing suite cannot establish absence of defects.
