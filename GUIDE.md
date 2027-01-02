# U-PoW (`UPOW-TESTNET-2`) Integration & Operator Guide

For closed mining sessions, see the [private pool operator guide](docs/POOL-PILOT.md). Direct Android uses Mini. Desktop offers Solo, Pool Standard and Pool Mini. A profile does not authenticate an operator. Select Connect and review, verify the displayed fallback beneficiary against an independently obtained operator address and approve within 60 seconds. Stop cancels the review. Every connection needs fresh approval. Never enter a wallet secret in a pool form.

A pending transaction has zero confirmations. A fee tier only influences selection when a miner builds a template. It cannot determine when a proof will be found. Reward Blocks counts the blocks paying an address. One block can pay several addresses. Open the reward transaction to check each amount and first eligible spend height.

## 1. Network Identity (`UPOW-TESTNET-2`)

- **Network**: `UPOW-TESTNET-2` (Testnet only; no real-money value; **Mainnet is NO-GO / not launched**)
- **Downloads**: [GitHub Releases · Testnet Prereleases](https://github.com/kmaksuut/upow-testnet/releases) (always use an explicit tag URL rather than `/releases/latest`; `1.0.0` and `1.0.1` are incompatible with `UPOW-TESTNET-2`)
- **Branch Version**: `1.0.9` (consensus wire protocol version remains `1`; P2P magic `UPT2`; outer transport upgraded to PQ TLS 1.3 `SecP384r1MLKEM1024` + mutual `ML-DSA-87`; consensus compatible with `1.0.2`–`1.0.7`)
- **AI & Agent Discovery**: `/llms.txt`, `/llms-full.txt`, `/openapi.json`, `/.well-known/agent-card.json`, `/.well-known/ai-plugin.json`, `/sitemap.xml`, `/robots.txt`, and `Accept: text/markdown` on core routes.
- **Chain ID**: `5c6927e9dd08ceea857ea9dd0367b79456eee8d650de72bcfb74e016ea0fa0cf`
- **Genesis ID**: `286b2e37a3a30637cec2e9faea2aff3d3cd098f02231151bf038a7c21eac0e67e792d6755f1b431c00329d690b8725a6`
- **Genesis timestamp**: `1798502400` (`2026-12-29T00:00:00Z`)
- **Address format**: Bech32m v1, HRP `ut2` (`ut21...`, 89 chars). Old `utn1...` addresses from `UPOW-TESTNET-1` are explicitly rejected with `RetiredTestnet1Address`.
- **Default ports**: P2P `14102`, loopback node API `14202`
- **Default data directory**: `upow-testnet-2`

## 2. Difficulty (`DAA-03-6H`) & Emission (`smooth-6y-annual`)

- **Target block spacing**: `120 s`
- **Half-life**: `21,600 s` (6 hours), **Max MTP step**: `10,800 s` (3 hours), **11-sample upper median**, branch-local persisted/undoable `DaaClockState` excluding genesis idle time.
- **Launch base target**: `0044444444444444444444444444444444444444444444444444444444444443` (~960 expected trials at 8 H/s × 120s).
- **Easiest bound (`POW_LIMIT`)**: `2^252 - 1` (independent of base target).

| Year | Heights | Reward / block | Annual gross | Cumulative gross |
| ---: | --- | ---: | ---: | ---: |
| 1 | 1 – 262,980 | 1,000 UPOW | 262,980,000 | 262,980,000 |
| 2 | 262,981 – 525,960 | 700 UPOW | 184,086,000 | 447,066,000 |
| 3 | 525,961 – 788,940 | 500 UPOW | 131,490,000 | 578,556,000 |
| 4 | 788,941 – 1,051,920 | 350 UPOW | 92,043,000 | 670,599,000 |
| 5 | 1,051,921 – 1,314,900 | 240 UPOW | 63,115,200 | 733,714,200 |
| 6 | 1,314,901 – 1,577,880 | 160 UPOW | 42,076,800 | 775,791,000 |
| 7+ | 1,577,881+ | 100 UPOW (tail) | 26,298,000 | Uncapped |

Aggregate `total_minted` and `total_burned` counters use `u128`. `MAX_AMOUNT = i64::MAX` applies strictly to individual outputs and single-transaction sums.

## 3. Wallet & Solo Mining Quick Start

```sh
upow-cli wallet new --wallet-file wallet.json
upow-cli wallet address --wallet-file wallet.json
upow-solo --payout-address ut21... --cpu-duty 25
```

Failover HTTPS gateways can be passed as a comma-separated list:

```sh
upow-solo --gateway https://gw1.example.org,https://gw2.example.org --payout-address ut21... --cpu-duty 50
```

The CLI examples cover solo mining. Desktop can also join private pools. Android direct builds offer pool mining with explicit consent and an optional foreground service. Play Store builds disable mining. Keep mining off archive hosts.

## 4. Public vs Loopback Endpoints

- **Standalone CLI v2 wallet & PQ release commands** (`1.0.9`): `upow-cli wallet prepare-multi-send`, `wallet prepare-burn`, `wallet simulate [--offline]`, `wallet submit [--gateway]`, `wallet fee-tiers`, `node identity show|rotate`, and `release verify-manifest|sign-manifest`.
- **Monochrome whitepaper & reports**: `docs/whitepaper/upow-whitepaper-1.0.9.pdf` (rebuilt via `python docs/whitepaper/build_whitepaper.py`), `docs/MAINNET-READINESS-RECORD.md`, `docs/PQ04-HTTPS-TLS-INVENTORY.md`, and `docs/PQ06-TRANSACTION-SIGNATURE-BOUNDARY.md`.
- **Public gateway routes** (served by `scripts/upow-gateway.py` behind TLS reverse proxy): `GET /api/v1/gateway-status` (with `/api/pilot-status` alias; Explorer serves `GET /api/status` with a distinct schema), `GET /api/network/hashrate`, `GET /api/wallet/{owner}/summary`, `GET /api/wallet/{owner}/utxos`, `GET /api/tx/{txid}`, `POST /api/tx/submit-signed` (gated on live `tx_ready && !stale`, returns `503` + `Retry-After: 5` when unready), `POST /api/work/lease`, `POST /api/work/submit`.
- **Browser work routes** (Explorer same-origin only, no wildcard CORS): `POST /api/browser-work/lease`, `POST /api/browser-work/submit`, `GET /api/browser-work/status`.
- **Loopback node API** (`127.0.0.1:14202` only — never expose directly to the internet): `/v1/status`, `/v1/network/hashrate`, `/v1/blocks/recent`, `/v1/owners/{owner}/utxos`, `/v1/owners/{owner}/activity`, `/v1/tx/{txid}/status`, `/v1/tx/submit`.

## 5. Offline Header Repair (K01)

If an older node previously marked a valid header invalid due to a corrupt body copy:

```sh
upow-cli repair-headers --data-dir /path/to/upow-testnet-2/chain
```

## 6. Windows Runtime Repair (`VCRUNTIME140.dll`)

- Standalone `upow-cli` and `upow-solo` Windows x64 binaries are statically linked (`+crt-static`) and have **zero `VCRUNTIME140.dll` imports**.
- If Windows still reports a missing runtime for a GUI component, install the official Microsoft Visual C++ v14 x64 Redistributable from:
  `https://aka.ms/vc14/vc_redist.x64.exe`
- Never download loose DLLs from third-party websites or copy files into `System32`.

## 7. Migration & Rollback from 1.0.1 (`UPOW-TESTNET-1`)

- `UPOW-TESTNET-1` and `UPOW-TESTNET-2` are **completely incompatible** networks (different chain ID, genesis ID, P2P magic, Bech32m HRP, DAA, and emission schedule).
- **Do not** overwrite `upow-testnet-1` chain data, wallets, or keystores. Keep the 1.0.1 archive read-only for historical inspection and rollback.
- Back up existing wallets before upgrading (`upow-cli wallet backup` or Desktop/Android encrypted `UPOW-REC-v1` backup). Create fresh `ut21...` wallets for `UPOW-TESTNET-2`.
- 1.0.0 and 1.0.1 release binaries cannot sync with `UPOW-TESTNET-2`.

## 8. Formal Proofs & Verification Status

Authoritative Lean 4 models live under `formal/UPOW/` (zero `sorry`, `admit`, or custom `axiom` declarations), reconciled against `docs/economics-spec.json` and `scripts/verify_daa_and_emission.py`. See the external engineering deliverables (`proof-matrix.md` and `status-matrix.md`) for clean-build verification status on the build host. Cross-language bit-exact verification between Python (`scripts/verify_daa_and_emission.py`) and Rust (`upow-consensus`) covers active DAA-03-6H and emission integer logic.
