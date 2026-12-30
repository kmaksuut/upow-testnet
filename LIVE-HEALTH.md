> **Historical Snapshot (2026-12-29).** This records pre-`1.0.5-dev` live observations. For the 2026-12-30 reproduction (height 751, stale contact age `4,310 s` on local PC vs `94 s` on gateway) and the `upow-health-v1` remediation, see the external `engineering-report.md` and `status-matrix.md` deliverables.

# U-PoW Live Health Assessment (`UPOW-TESTNET-2`, Read-Only)

- **Sampling window:** `2026-12-29T14:33:55Z` to `2026-12-29T14:45:55Z` (4 read-only snapshots: T+0m, T+2m, T+6m, T+12m).
- **Live mutation count:** **0** (zero wallet opens, zero work leases, zero candidate submissions, zero transfers, zero burns, zero VPS config edits).
- **Source artifact:** `scratch/live-samples-1.0.3.jsonl` (captured from public `https://193.35.154.178` running **1.0.2** and local read-only desktop node `127.0.0.1:14202` running **1.0.2**).

## 1. Snapshot Summary

| Sample | UTC | VPS Height | Local Height | VPS Peers | Local Peers | VPS Latency (`/api/pilot-status`) | Minted (UPOW) | Burned (UPOW) | Circulating (UPOW) | VPS `estimated_hps` | Local `estimated_hps` | VPS `work_per_second` |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| T+0m | `14:33:55Z` | 380 | 380 | 2 | 1 | 76.0 ms | 380,000 | 100 | 379,900 | 95.07 (`n=352`) | 21.33 (`n=75`) | `null` |
| T+2m | `14:35:55Z` | 383 | 383 | 2 | 1 | 24.3 ms | 383,000 | 100 | 382,900 | 95.14 (`n=347`) | 20.87 (`n=73`) | `null` |
| T+6m | `14:39:55Z` | 390 | 390 | 2 | 1 | 40.3 ms | 390,000 | 100 | 389,900 | 96.20 (`n=340`) | 20.44 (`n=67`) | `null` |
| T+12m | `14:45:55Z` | 402 | 402 | 1 | 1 | 31.0 ms | 402,000 | 100 | 401,900 | 96.42 (`n=319`) | 19.93 (`n=64`) | `null` |

## 2. Graded Health Findings

| Check | Grade | Evidence |
|---|---|---|
| Chain identity & consensus isolation | **Normal** | Both VPS and local report `UPOW-TESTNET-2`, `chain_id=5c6927e9...a0cf`, `genesis_id=286b2e37...25a6`, `ready=true`, `stalled=false`. |
| Tip progression & sync parity | **Normal** | VPS and local matched at every sample: `380 -> 383 -> 390 -> 402` (+22 blocks in 12 minutes), zero divergence. |
| Conservation arithmetic | **Normal** | Every sample satisfies `minted = height * 1,000 UPOW`, `burned = 100 UPOW`, `circulating = minted - burned` (at `10^8` atomic units/UPOW: `38,000,000,000,000 - 10,000,000,000 = 37,990,000,000,000` at height `380`, etc.). |
| Storage health & archive integrity | **Normal** | `storage_health=healthy`, `pruned_below_height=0`, `prune_error_count=0`, `validation_origin=genesis_replay`. |
| Block spacing vs target (120 s) | **Attention** | Rolling `actual_avg_block_secs` remained **27.4–29.0 s** (and 32.7 s across the 12-minute sample), faster than target `120 s` because `DAA-03-6H` (21,600 s half-life) is responding to hash-rate influx. Expected early in testnet launch; requires 60–90 day soak verification. |
| Peer count diversity | **Attention** | VPS `peer_count` dropped from `2` to `1` at T+12m while local stayed at `1`. Network observability currently relies on **one archive source (`node-1`)**. |
| Dashboard telemetry defect **`N1`** | **Problem** (fixed in `release/1.0.3`) | Live **1.0.2** `/api/dashboard` returned `work_per_second: null` alongside `network_hashrate.estimated_hps: 95.07..96.42`. Fixed locally in `release/1.0.3` `apps/explorer/server.py` (not yet deployed). |
| Rolling local vs VPS hashrate variance | **Normal** (documented scope) | Local node showed `19.93–21.33 H/s` (`sample_count=64–75`) vs VPS `95.07–96.42 H/s` (`sample_count=319–352`) because the local node synced recently and observes fewer arrival timestamps in its rolling 2h wall-clock window. |
| Multi-region failover & load soak | **Unverified** | Only one public VPS/archive node exists; failover under load was tested locally via synthetic gateway tests, not across live multi-region nodes. |

## 3. Post-Upgrade Live Verification (`1.0.3`, In-Place Zero Reset)

- **Upgrade timestamp:** `2026-12-29` (UTC ~15:28) — **zero chain reset** (`chain-testnet2` preserved intact).
- **Verified pre-upgrade rollback backup:** `/var/backups/upow-testnet-2-pre-1.0.3-20261229.tar.gz` (`8.2M`, `0600`, `PRAGMA integrity_check=ok`, `sha256=3401e1820aaca30cacc361eaa27da1289fef7894b51e529e737155e6ead2326f`, `PRE_HEIGHT=453`, `PRE_VERSION=1.0.2`).
- **Post-upgrade node status:** `node_version=1.0.3`, `height=458` (`>= 453`), `ready=true`, `archive_enabled=true`, `pruned_below_height=0`, `storage_health=healthy`, `peer_count=2`. All 5 systemd/nginx services `active`.
- **Live HTTPS verification (`https://193.35.154.178`):** **19/19 PASS** — `/`, `/explorer`, `/status`, `/whitepaper`, `/guide`, `/whitepaper.pdf` (`14,948 B`, `%PDF-1.4`), `/mine/` (COOP+COEP), `/mine/create.js`, `/mine/keys.js`, `/mine/miner.wasm`, `/mine/keys.wasm`, `/api/pilot-status`, `/api/supply`, `/api/status`, `/api/charts`, `/api/network/hashrate`, `/api/browser-work/status`, and cross-origin `POST /api/browser-work/lease` -> `403`.
- **Defect `N1` live resolution confirmed:** `/api/dashboard` now returns `version=1.0.3`, `work_per_second=93.0025`, `estimated_hps=93.0025` (exact parity; no longer `null`).
- **Live UI render (Chrome Playwright, read-only):** Displays `BLOCK HEIGHT: 458 (v1.0.3 · Live)`, `ESTIMATED RATE (2H): 92.82 H/s`, `RELATIVE DIFFICULTY: 245.0058`, `NEXT REWARD REDUCTION: 262,523 blocks`, `TOTAL MINTED: 458,000 UPOW`, `Total burned: 100`, `Circulating supply: 457,900 UPOW`.
