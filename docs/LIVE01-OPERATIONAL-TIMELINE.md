# LIVE01 — Operational Timeline (31 December 2026)

> **Status: ROOT CAUSE OPEN — pending live node logs and operator records.**
> All host IP addresses, credentials, and private operator identifiers are redacted.
> This document records read-only public observations from `UPOW-TESTNET-2` on 31 December 2026 (Europe/Istanbul, UTC+03) and does **not** establish a root cause for the 43,472-second block interval.

## Network Context

- **Network**: `UPOW-TESTNET-2` (public experimental testnet; zero monetary value; Mainnet remains NO-GO)
- **Target Block Interval**: 120 seconds (`DAA-03-6H`)
- **Reward Schedule**: `smooth-6y-annual`
- **Public Observer Scope**: `source_count = 1`, `independent_comparison = false` (operator independence not verified)

## Observed Timeline (31 December 2026, UTC+03)

| Time (UTC+03) | Source / Scope | Height | Summary of Read-Only Observation |
| --- | --- | ---: | --- |
| 02:26:53 – 02:49:15 | Public explorer & gateway (5 samples) | 1,129 – 1,146 | 17 blocks added in 1,342 s (header span 1,485 s, avg 87.35 s). All 35 records in 1,112–1,146 had consistent parent links. Single reported payout address. |
| 03:08:04 | Header timestamp | 1,161 | Preceding block header before observed interval gap. |
| 15:12:36 | Header timestamp | 1,162 | Next canonical block referencing height 1,161. **Header interval: 43,472 seconds (~12 h 4 m 32 s).** |
| 16:14:42 | Public dashboard | 1,184 | Last 12 intervals averaged 121.25 s; longer dashboard sample averaged ~490.68 s (vs. 120 s target). |
| 16:17:40 | Public dashboard | 1,185 | Normal height progression (+1 block). |
| 16:25:00 | Public dashboard | 1,186 | Normal height progression (+1 block). |
| 16:26:11 | Header timestamp | 1,187 | Block 1,187 timestamped. |
| 16:27:11 | Public dashboard & local loopback node | 1,187 | Public and loopback nodes matched chain ID, genesis, full tip ID (prefix `267d4ed936626932`), and cumulative work. Both reported 1 connected peer. Storage sample: DB `4,530,176 B`, WAL `156,592 B`, SHM `32,768 B`, spool `0 B`, archive total `4,719,536 B`, canonical payload `885,347 B`, `448` UTXOs. |
| 16:31:47 | Public dashboard & supply | 1,188 | Circulating supply matched across dashboard and supply: `1,019,167.97332985 UPOW`. Mempool snapshot available, complete, 0 pending transactions. 64 public records in heights 1,125–1,188 had contiguous heights, 63 matching parent links, 1 reported payout address, and 2 ordinary transactions. |

## Interpretation Guardrails

1. **Header spacing alone does not prove outage, timestamp manipulation, or miner count.** A 43,472-second header gap between blocks 1,161 and 1,162 could result from zero active hashing power, miner/work-provider pause, host sleep/restart, network isolation, or clock skew.
2. **Root cause remains OPEN** until the authorized operator supplies redacted node and host evidence below.
3. **Single-source observation**: A matching local loopback tip corroborates integrity but does not prove independent multi-operator consensus agreement.

## Required Redacted Evidence to Close Investigation

| Evidence Item | Time Window (UTC+03) | Status | Notes / Redaction Rules |
| --- | --- | --- | --- |
| Node local receipt timestamps for blocks 1,161 and 1,162 | 03:00 – 15:20 | OPEN | Compare local receipt time against header time to rule out clock skew. |
| Host & service restart / deployment logs | 03:00 – 15:20 | OPEN | Redact IPs, hostnames, paths, and tokens. |
| Peer connection / disconnect events | 03:00 – 15:20 | OPEN | Redact peer IP addresses; retain count and event timestamps. |
| Work-provider & miner activity counters | 03:00 – 15:20 | OPEN | Count leases/submissions per 15 min; omit payout addresses if private. |
| System clock offset (NTP/chrony status) | 03:00 – 15:20 | OPEN | Record offset in milliseconds and sync source status. |
| SQLite / storage error or disk-full warnings | 03:00 – 15:20 | OPEN | Redact absolute filesystem paths. |
| Independent second-operator tip comparison | Ongoing | OPEN | Feed into `scripts/monitor_health.py --primary ... --secondary ...`. |

## Local Regression Verification

Use the offline health monitor and test suite (no external network calls):

```powershell
python scripts/test_live_monitoring.py
```

For future read-only operator polling with redacted output and alert deduplication:

```powershell
python scripts/monitor_health.py --primary https://<primary-origin>/api/dashboard --secondary https://<secondary-origin>/api/dashboard --state-file .monitor-state.json --json
```
