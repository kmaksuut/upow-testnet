# U-PoW: A Post-Quantum Memory-Hard Proof-of-Work Ledger

**Technical Specification and Testnet Architecture — Edition 1.0.9 (`UPOW-TESTNET-2`)**

*Author: U-PoW Protocol Maintainers — Draft for Closed-Pilot Testnet Review (January 2027)*

> **Notice.** This paper specifies the experimental `UPOW-TESTNET-2` network. Testnet tokens carry zero monetary value. No mainnet release is authorized under this edition; the formal mainnet readiness verdict remains **No-go** pending independent security audit, formal proof compilation, multi-region fault-injection soak testing, and 60–90 days of continuous testnet observation.

---

## Abstract

U-PoW is an isolated, post-quantum Layer-1 ledger combining SHA3-384 cryptographic commitments, FIPS 204 ML-DSA-44 authorization signatures, and **Argon2d** (`128 MiB` scratchpad per worker) memory-hard proof-of-work with deterministic `DAA-03-6H` difficulty retargeting and a smooth six-year annual emission reduction schedule (`smooth-6y-annual`) converging to a perpetual 100 UPOW tail reward. Edition 1.0.7 consolidates the `UPOW-TESTNET-2` specification, documents full-block conservation accounting and V2 authorization evidence decoding, details the hardened multi-send and address-free protocol burn wallet planner, fixes observed concurrency and telemetry defects in the gateway and explorer, and records the independent live health assessment and defensive review register.

---

## 1. Design Objectives and System Architecture

U-PoW targets four engineering properties for an auditable, self-contained Layer-1 testnet:

1. **Post-quantum transaction authorization.** Every standard spend is authenticated using FIPS 204 ML-DSA-44 public keys and signatures bound via domain-separated SHA3-384 digests (`TAG_AUTH_MSG = 0x08`).
2. **Deterministic domain isolation.** All wire frames, transaction identifiers (`TAG_TX_ID = 0x01`), witness identifiers (`TAG_WITNESS_ID = 0x02`), Merkle trees (`TAG_MERKLE_NODE = 0x03`, `TAG_MERKLE_ROOT = 0x04`), block identifiers (`TAG_BLOCK_ID = 0x05`), and owner commitments (`TAG_OWNER = 0x06`) use explicit single-byte tags under `chain_id = SHA3-256("UPOW-TESTNET-2:GENESIS:2026-12-29:DAA03-6H-SMOOTH6Y")`.
3. **Predictable monetary issuance and perpetual security budget.** Zero premine, smooth annual step reductions across six years, and an uncapped 100 UPOW tail subsidy beginning at height 1,577,881.
4. **Honest client ergonomics and operational observability.** Unified wallet planning, explicit local simulation prior to signing, address-free protocol burns, durable idempotent transaction journaling, and canonical network metrics separating rolling observed work-per-second from target spacing.

5. **Post-quantum outer transport & release governance (`PQ01`–`PQ06`).** Outer P2P and Stratum v2 transport uses TLS 1.3 with hybrid key exchange (`SecP384r1MLKEM1024`), `TLS13_AES_256_GCM_SHA384`, and mutual RFC 7250 `ML-DSA-87` raw public keys (no early data, no session resumption, ALPN bound to `(version, service, chain_id, genesis_id)`). Release manifests require detached `ML-DSA-87` signatures alongside internal `SFX V4` (Ed25519 + ML-DSA-65). Consensus and wallet transaction signatures remain FIPS 204 `ML-DSA-44` (`docs/PQ06-TRANSACTION-SIGNATURE-BOUNDARY.md`).

---

## 2. Consensus Identity and Wire Framing

`UPOW-TESTNET-2` uses magic bytes `UPT2`, wire protocol version `1`, default P2P port `14102`, default local API port `14202`, data directory `upow-testnet-2`, and Bech32m address HRP `ut2` (89-character `ut21...` encoding a 48-byte owner commitment plus 2-byte scheme header).

| Parameter | Value |
|---|---|
| Network Name | `UPOW-TESTNET-2` |
| Chain ID | `5c6927e9dd08ceea857ea9dd0367b79456eee8d650de72bcfb74e016ea0fa0cf` |
| Genesis ID | `286b2e37a3a30637cec2e9faea2aff3d3cd098f02231151bf038a7c21eac0e67e792d6755f1b431c00329d690b8725a6` |
| Genesis Timestamp | `1798502400` (UTC) |
| Target Block Spacing | `120 s` |
| Base Unit | `1 UPOW = 100,000,000 uni` (`10^8` atomic units) |
| Minimum Fee Policy | `ceil(framed_bytes / 4096)` atomic units (`num=1, den=4096`) |
| Max Items per Tx | `128` inputs / `128` outputs |

The retired `UPOW-TESTNET-1` identity (`7a49eb71...`) is retained solely for mutual rejection during handshakes.

---

## 3. Cryptography and Transaction Model

Owner commitments are computed as:

`owner_id = SHA3-384(TAG_OWNER || u16_le(scheme) || canonical_payload)`

The base spending scheme (`OWNER_SCHEME_MLDSA44 = 1`) commits to an ML-DSA-44 public key. Version 2 transactions (`TX_VERSION_V2 = 2`) additionally support:

- **Timelock (`scheme = 2`):** Absolute (`CLTV`, `LOCK_MODE_ABSOLUTE_HEIGHT = 0`) and relative (`CSV`, `LOCK_MODE_RELATIVE_HEIGHT = 1`) block-height locks.
- **Multisig (`scheme = 3`):** Threshold `k`-of-`n` authorization up to `MAX_MULTISIG_SIGNERS = 16`.
- **Hash Time-Locked Contracts (`scheme = 4`):** Conditional hashlocks supporting SHA-256 (`1`) and SHA3-256 (`2`).
- **Revocable Delay (`scheme = 5`):** Experimental asymmetric delay path. **Note:** U-PoW does *not* claim full Lightning BOLT #3 channel compliance; off-chain penalty revocation, watchtowers, and gossip routing remain experimental future work.

### 3.1 Conservation and Address-Free Protocol Burn

For every block `B` at height `h > 0`, exact atomic conservation requires:

`sum(inputs) = sum(outputs) + fee(tx) + burn(tx)`

`total_miner_payout(B) = subsidy(h) + sum(fee(tx))`

`net_supply_change(B) = subsidy(h) - sum(burn(tx))`

Edition 1.0.7 enforces address-free protocol burns via `PlanIntent::Burn` in the shared wallet planner: a pure burn transaction contains zero recipient outputs (optional change back to sender only) and commits destroyed units directly to the transaction `burn_amount` field.

---

## 4. Memory-Hard Proof of Work and `DAA-03-6H`

PoW evaluation uses Argon2d (`128 MiB` scratchpad per worker) with domain-separated preimage (`TAG_POW_PREIMAGE = 0x65`), salt (`TAG_POW_SALT = 0x66`), and finalization (`TAG_POW_FINAL = 0x67`) tags. A candidate block header is valid if its finalized 256-bit digest satisfies `digest <= target_256`.

Difficulty adjustment follows `DAA-03-6H`:

- **Target spacing:** `T = 120 s`
- **Half-life:** `21,600 s` (6 hours)
- **Max MTP step:** `10,800 s` (3 hours), **11-sample upper median**
- **Branch-local clock:** Persisted and undoable `DaaClockState` excluding genesis idle time
- **Launch base target:** `0044444444444444444444444444444444444444444444444444444444444443`
- **Easiest bound (`POW_LIMIT`):** `2^252 - 1` (independent of base target)

Relative difficulty is reported strictly from `Target256` ratios without conflating target spacing with wall-clock arrivals.

---

## 5. Emission Schedule (`smooth-6y-annual`)

Pre-tail issuance totals **775,791,000 UPOW** across six annual epochs (262,980 blocks per nominal year at 120 s spacing). Beginning at block `1,577,881`, a perpetual **100 UPOW** tail reward applies indefinitely (uncapped total supply, zero premine).

| Epoch | Height Range | Nominal Subsidy (UPOW) | Annual Issuance (UPOW) |
|---|---|---|---|
| Year 1 | `1 – 262,980` | `1,000` | `262,980,000` |
| Year 2 | `262,981 – 525,960` | `700` | `184,086,000` |
| Year 3 | `525,961 – 788,940` | `500` | `131,490,000` |
| Year 4 | `788,941 – 1,051,920` | `350` | `92,043,000` |
| Year 5 | `1,051,921 – 1,314,900` | `240` | `63,115,200` |
| Year 6 | `1,314,901 – 1,577,880` | `160` | `42,076,800` |
| Tail | `1,577,881+` | `100` | `26,298,000 / yr` |

---

## 6. Wallet Planning, Journaling, and Security Invariants

Edition 1.0.7 centralizes transaction construction inside `upow-wallet` (`crates/upow-wallet/src/transfer.rs`, `journal.rs`, `contacts.rs`):

- **Locale-safe decimal parsing** (`AmountLocale::En` and `AmountLocale::Tr`) rejecting ambiguous mixed separators.
- **Exact ceiling fee convergence** using `framed_v1_tx_len(num_inputs, num_outputs)` and `effective_min_fee`.
- **Input-cap fallback** when greedy smallest-first selection hits the 128-input limit while larger mature UTXOs can satisfy the target.
- **Zero-broadcast simulation** (`simulate_plan`) verifying maturity, exact fees, change, and protocol limits before any secret key material is decrypted.
- **Durable transaction journal (`TxJournal`)** keyed by `(chain_id, account_id, txid, vout)` with idempotent `approval_key`, safe draft abandonment, and explicit unconfirmed-change blocking messages.
- **Safe CSV export** neutralizing spreadsheet formula-injection prefixes (`=`, `+`, `-`, `@`, tab, CR) and omitting private notes by default.

---

## 7. Remote Mining Gateway, Web Worker, and Explorer Telemetry

Public browser and mobile mining routes through `upow-gateway.py` behind `gateway_router.py`. Edition 1.0.7 hardens concurrency, readiness gating, and telemetry parity:

1. **TOCTOU lease-slot race & listener backlog (`O11`).** Concurrent `/work` requests previously allowed 21 leases against a configured cap of 20 and dropped bursts on Windows under default `request_queue_size = 5`. Edition 1.0.7 atomically reserves placeholder slots under `state_lock` prior to IPC acquisition and sets `request_queue_size = 128`.
2. **Telemetry parity & distinct status schemas (`N1`, `O07`).** Edition 1.0.7 normalizes canonical `work_per_second`, propagates `Retry-After` headers across `gateway_router.py`, serves distinct gateway status on `/api/v1/gateway-status` (with `/api/pilot-status` alias) separate from Explorer `/api/status`, gates `POST /api/tx/submit-signed` on live `tx_ready && !stale` (`503` + `Retry-After: 5`), preserves 128-bit supply counters, and uses authoritative full-block accounting on every block detail view.

The browser Web Miner worker (`apps/web-miner/worker.js`) executes Rust-compiled `miner.wasm` and `keys.wasm` using lossless `BigInt` nonces, `Retry-After` backoff (`1, 2, 4, 8, 16, 30 s` + jitter), tip-change `409` cancellation, generation-gated `freeze`/`stop` teardown, and zero automatic re-POST on uncertain submission states.

---

## 8. Limitations, Threat Model, and Formal Verification Status

Key open risks limiting readiness to **testnet-only** include:

- **Formal proofs (`Lean 4`):** Full `lake build` verification requires cached `.olean` artifacts not bundled offline; core arithmetic and DAA vectors are independently checked by Python and Node reference suites.
- **Single archive data source:** Live public testnet status currently relies on one archive node (`node-1`), creating a single point of observability failure.
- **Unsigned distribution binaries:** Windows NSIS/portable executables and Android test APKs lack EV code-signing certificates and Play Store release keys.
- **Physical hardware coverage:** Validation on physical ARM64 Android devices and a clean Windows 11 VM without developer toolchains remains pending.
- **Experimental layer-2 primitives:** `RevocableDelay` and HTLC descriptors require adversarial testing prior to any payment-channel claim.

---

## 9. Reproducible Build

This specification is generated deterministically from `docs/whitepaper/whitepaper-1.0.7.md` via:

```text
python docs/whitepaper/build_whitepaper.py
```

Output: `docs/whitepaper/upow-whitepaper-1.0.9.pdf` (A4, pure monochrome black ink on white paper, Times-Roman serif, embedded vector diagrams, selectable text).

---

## 10. References

1. NIST FIPS 204, *Module-Lattice-Based Digital Signature Standard (ML-DSA)*, August 2024.
2. NIST FIPS 202, *SHA-3 Standard: Permutation-Based Hash and Extendable-Output Functions*, August 2015.
3. Biryukov, A., Dinu, D., & Khovratovich, D., *Argon2: New Generation of Memory-Hard Functions for Password Hashing and Other Applications*, EuroS&P 2016.
4. Wuille, P., *Bech32m Format for v1+ Witness Addresses* (BIP 350), December 2020.
5. U-PoW Core Repository (`UPOW-TESTNET-2`), baseline commit `ba78fe3f62bebe7f01018b5cc5f2c2392437eb76` (`v1.0.7`).

---

## Appendix A. Change History

| Edition | Date | Summary |
|---|---|---|
| `1.0.0` / `1.0.1` | 2026-12 | Initial `UPOW-TESTNET-1` pilot (retired). |
| `1.0.2` | 2026-12-29 | Launched `UPOW-TESTNET-2` (`UPT2`, `ut21...`, `DAA-03-6H`, `smooth-6y-annual`); added bootstrap peer fix (`eb7d3940`). |
| `1.0.5` | 2026-12-29 | Pre-release hardening: shared wallet planner v2, MultiSend, address-free Burn, `TxJournal`, TOCTOU lease fix, `N1` telemetry fix, React 19 UI packages, monochrome whitepaper PDF, independent readiness & defensive register. |


| `1.0.6` | 2026-12-30 | Mempool v2 (25-depth unconfirmed chaining, Strict Fee-Bump RBF, topological template packing, mempool-aware UTXO API), responsive Desktop Wallet/Settings/Policies/Miner/Explorer redesign, Win32 Job Object `upow-cli` exit cleanup, Tauri ACL updater fix + test guard, Android redirect-hardened updater, portable zip packaging. |

| `1.0.7` | 2026-12-31 | Mempool v2.5 (CPFP, 72h TTL, dynamic fee tiers), PQ TLS 1.3 outer transport draft. |
| `1.0.8` | 2026-12-31 | Full `UPOW-TESTNET-2` hardening pre-release: PQ TLS 1.3 (`SecP384r1MLKEM1024` + mutual `ML-DSA-87`), detached `ML-DSA-87` manifests, wallet/CLI/Desktop/Android safety (`K01`–`K08`, `O01`–`O20`), Explorer route-split & status separation (`WEB01`–`WEB10`, `LIVE01`–`LIVE02`), `CLIENT01`–`CLIENT02` accessibility fixes. Zero chain reset. |
| `1.0.9` | 2027-01-02 | Closed-pilot pre-release: opt-in single-operator pool wire v3 with explicit fallback approval, shadow sharechain lab, Explorer `/pools` directory & moderation workflow, strict direct PPLNS integer accounting, Explorer overview CLS & Markdown accessibility fixes (Lighthouse 13.9.1 desktop 100/100/100/100/100, mobile `/explorer` CLS 0.0000), and verified height-751 historical SQLite replay. Consensus unchanged; Mainnet remains NO-GO. |

## Appendix B. Version 1.0.7 Release Notes

Edition 1.0.7 upgrades the network's outer P2P and Stratum v2 transport to PQ TLS 1.3 (`SecP384r1MLKEM1024` + mutual `ML-DSA-87` RPK), introduces detached `ML-DSA-87` release manifest verification, hardens wallet/CLI/Desktop/Android safety invariants (`K01`–`K08`, `O01`–`O20`), updates P2Pool to durable atomic `p2pool-state-v1.json` persistence, and separates Explorer `/api/status` from gateway `/api/v1/gateway-status`. Consensus rules, `DAA-03-6H`, `smooth-6y-annual` reward schedule, and `ML-DSA-44` transaction authorization remain 100% unchanged for `UPOW-TESTNET-2`. **Mainnet verdict remains NO-GO.**

Historical notes from 1.0.5–1.0.6:
- **1.0.6**: Mempool v2 (25-depth chaining, Strict Fee-Bump RBF, topological packing), Win32 Job Object exit cleanup, Tauri ACL fix, portable zip packaging.
- **1.0.5**: Dark-only English-only Web/Desktop UI, interactive Mining Calculator & charts, DPAPI auto-unlock fix, AI/Agentic discovery endpoints, Android `48dp` / rotation improvements. (Note: user-facing terminology updated in 1.0.7 from "Halving" to accurate "Reward Schedule" / "annual reward reductions" for `smooth-6y-annual`.)
