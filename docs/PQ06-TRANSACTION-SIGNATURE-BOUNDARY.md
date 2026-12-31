# PQ06 Design Record — Transaction Signature Boundary (`UPOW-TESTNET-2`)

> **Status**: Design record ONLY. **No consensus change, no hard fork, no wallet migration, and no new on-chain signature scheme is activated in 1.0.7.**
>
> Consensus and wallet spending paths remain strictly **FIPS 204 ML-DSA-44** (1,312-byte public key, 2,420-byte signature) verified by `verify_mldsa44_cached` in `crates/upow-consensus/src/transition.rs`.

## 1. Current Baseline Boundary (Verified at `ba78fe3`)

- `TxBody::decode` (`crates/upow-primitives/src/codec.rs`) accepts only `PROTOCOL_VERSION` (`1`) and `TX_VERSION_V2` (`2`). Little-endian `65535` (`0xFFFF`) is rejected with `CodecError::UnsupportedVersion(65535)`.
- `ExtendedAuthGroup::decode` (`crates/upow-primitives/src/codec.rs`) accepts only owner schemes `1` (`ML-DSA-44`), `2` (`Timelock`), `3` (`Multisig`), `4` (`HTLC`), and `5` (`RevocableDelay`). Little-endian `65535` is rejected with `CodecError::InvalidOwnerScheme(65535)`.
- All five schemes authenticate with **ML-DSA-44** fixed-width public keys (`1,312` bytes) and signatures (`2,420` bytes) via `verify_mldsa44_cached` with a 34-byte domain context (`tx_version_le || chain_id`).
- Executable regression tests in `crates/upow-primitives/src/codec.rs` (`pq06_boundary_tests`) enforce these rejections.

## 2. Classification of Cryptographic Changes

| Change Type | Old Validators | New Validators | Consensus Upgrade Required? |
|---|---|---|---|
| Key rotation (new ML-DSA-44 wallet key) | Accept | Accept | No |
| Compatible provider replacement (identical FIPS 204 ML-DSA-44 bytes) | Accept | Accept | No |
| Selecting an already-accepted scheme (e.g. `1..=5`) | Accept | Accept | No |
| Restricting previously valid spends (soft tightening) | Accept subset | Reject restricted | Coordinated rule tightening |
| Accepting a new signature scheme (e.g. ML-DSA-65/87 on-chain) | **Reject** (`InvalidOwnerScheme` / `UnsupportedVersion`) | Accept | **Yes — incompatible consensus upgrade** |

A version field alone never grants backward compatibility.

## 3. Option Comparison

| Dimension | A. Current `UPOW-TESTNET-2` | B. Coordinated One-Time Rule Upgrade | C. Separate Future Genesis Network |
|---|---|---|---|
| Existing UTXOs | Remain ML-DSA-44 | Remain ML-DSA-44 (never remapped/frozen) | Fresh genesis; voluntary bridge/snapshot only if approved |
| Address & witness format | `ut21...` (`OWNER_SCHEME_MLDSA44`) | Distinct new HRP/scheme tag + witness codec | Initial rule set explicitly enumerates allowed schemes |
| Historical replay | Unchanged | Pre-activation blocks follow v1/v2 ML-DSA-44 rules | Clean replay from genesis |
| Reorg across activation | N/A | Requires exact height-based rule switch and reorg rollback tests | N/A |
| Deterministic cost & block cap | `2,420 B` sigs; `MAX_BLOCK_BYTES = 8 MiB` | Larger ML-DSA-87 sigs (`4,627 B`) cut tx throughput ~1.9× unless weight/cap revised | Sized intentionally from genesis |
| Owner authorization | Already live on testnet | Requires formal protocol decision + client upgrade | Preferred for mainnet launch |

## 4. Required Design Constraints for Any Future Multi-Scheme Network

1. **Exact scheme-to-owner binding**: `owner = SHA3-384(TAG_OWNER || LE16(scheme_id) || scheme_params)`. A spend witness may NEVER substitute a different scheme for an existing owner commitment.
2. **Distinct address & witness encodings**: Every new scheme gets an unambiguous versioned address tag and strict fixed-length witness codec rejecting trailing bytes or unknown flags.
3. **No forced migration or freezing**: Old UTXOs remain spendable strictly by their original ML-DSA-44 keys. Migration to a stronger scheme is strictly voluntary by spending to a new address. No publisher override or emergency seizure key is permitted.
4. **Deterministic validation cost & block capacity**: Measure worst-case signature verification CPU and memory across `low1g`, `bal2g`, and `desktop` profiles; assign explicit weight/size budgets before setting `MAX_BLOCK_BYTES` / `MAX_AUTH_GROUPS_PER_BLOCK`.
5. **Reorg safety**: Validation rules at any activation height `H` must be a pure function of block height and immutable chain ID — never wall-clock time, peer flags, or local config.

## 5. Decisions Deferred for Owner Review

- Choice of on-chain signature parameter set(s) for a future network (e.g. retain ML-DSA-44 vs add ML-DSA-65 or ML-DSA-87).
- Whether mainnet genesis allows one fixed scheme or a small bounded set of reviewed FIPS 204/205 schemes.
- Block capacity / weight adjustment if larger signatures are introduced.
