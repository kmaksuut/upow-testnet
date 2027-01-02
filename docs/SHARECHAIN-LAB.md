# U-PoW sharechain lab v1

**Isolated experiment on loopback.** A peer can compute a reward preview without the original coordinator. The Stratum pilot operates its own single-coordinator ledger. The lab cannot submit blocks, move funds or control L1 rewards.

## Data and trust

Each operator supplies a trusted chain anchor, pool ID, local identity and independently authenticated peer pins. The fixture injects endpoints and keys into the library. Each participant retains its own checkpoint. A peer rebuilds every shadow header locally. Neither the directory nor the remote peer chooses the payout vector.

| Field | Format |
| --- | --- |
| Transport | Existing mutual PQ TLS transport with Sharechain service, protocol 1, chain ID, genesis and expected peer ID |
| Frame | JSON object containing version 1, domain (96 lowercase hex digits) and records (array), at most 192 KiB and 256 shares |
| Record | parent and owner as canonical 48-byte hex, timestamp and nonce as unsigned 64-bit JSON integers. Preserve all 64 bits |
| Anchor | 48-byte pool ID, policy epoch, chain tip, height, median time, locally selected target |
| Checkpoint | 48 raw bytes of SHA3-384 over the JSON payload followed by that payload. Verify digest, domain, every proof and all parents before publication |

Concatenate byte strings without separators. Encode commitment integers as unsigned little-endian u64. The initial parent is the domain. For the domain calculate SHA3-384 of ASCII UPOW-SHARECHAIN-LAB-V1 followed by active chain ID, genesis, pool, tip, target, epoch, height, median time and lab work limit 34560. The CLI work budget belongs to the separate operator pilot.

1. Require a known parent or the domain, nonzero owner, monotonic time above the anchor median and at most 60 seconds of future skew.
2. Walk backward from the parent using verified target work and cut the oldest contribution at the work limit. Split the next subsidy by the integer largest-remainder rule in [POOL-PILOT.md](POOL-PILOT.md). With no previous work the first shadow header names its proposer. This model excludes transaction fees.
3. The transaction root is SHA3-384 of ASCII UPOW-SHARE-OUTPUTS-V1 followed by each sorted output owner and amount. The witness root is SHA3-384 of domain, parent and owner. The version-1 header references the local L1 tip at height plus one. Include chain ID, timestamp, target and nonce. Use the existing canonical header encoding and PoW evaluator. The roots describe a shadow proposal only.
4. Reject proofs outside the local target. Use the existing header ID. Ignore duplicate IDs. Prefer greatest cumulative verified work, breaking ties by smaller ID. Resolve out-of-order parents inside the bounded batch. Reject unresolved ancestry atomically.
5. Exchange checkpoints over pinned loopback connections. A local checksum cannot establish freshness. Pruning retains the winning branch. A changed anchor clears the prior domain. Retain protected pre-reorg checkpoints for investigation.

## Reproduction vector

Run `cargo test --release --locked -p upow-node --test sharechain_lab`. Use active genesis at height zero, genesis timestamp as median, pool byte 07 repeated 48 times, epoch 1 and POW_LIMIT. Timestamp is genesis time plus one. Owners 01 and 02 repeated 48 times propose siblings at nonces 4 and 42. Owner byte 03 repeated 48 times extends the winning sibling at nonce 73.

Expected final tip is `d2556b2d92aafcec1ac422c8a28386173af04d4711059df04f3c2ed543c0e641625560d515ac32bebc5c17f403bb5891`.

The executable fixture compares checkpoints and payout previews after the initial participant leaves, then exercises pruning, a changed anchor and interrupted storage. It uses three identities and distinct stores in one Rust implementation.

## Blockers for a paying protocol

Actual transaction bodies, fee availability, independent template validation against canonical UTXOs, candidate publication and rollback across changing tips need cross-implementation tests. The 256-record cap can stop progress. Pruning losing branches alone cannot provide indefinite synchronization. Keep the lab isolated pending independent operators, authenticated data availability, settlement reconciliation and reorg recovery.
