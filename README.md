# U-PoW · Universal Proof of Work

U-PoW is an experimental UTXO ledger for transfers and CPU mining. It uses Argon2d with a 128 MiB working area per worker and ML-DSA-44 spending signatures.

**Closed testnet · Mainnet NO-GO.** Test units have no monetary value. The network identifier remains UPOW-TESTNET-2. Current closed-pilot pre-release baseline is 1.0.9. The first open testnet is planned for 1.1.0 after operator approval and readiness checks. A reachable explorer does not imply public enrollment.

## Start here

The [1.0.9 evidence report](docs/EVIDENCE-REPORT-1.0.9.md) tracks release blockers. The [sharechain lab](docs/SHARECHAIN-LAB.md) has no payout authority. Mini and Standard select share timing on a single operator.

See the [private pool pilot](docs/POOL-PILOT.md) for provisioning, limits and explorer setup.

- Read the [operator and integration guide](GUIDE.md) and [topology notes](docs/TOPOLOGY-AND-OPERATOR.md).
- Check the [testnet releases](https://github.com/kmaksuut/upow-testnet/releases) and [verify downloads](SECURITY.md) before running them.
- Inspect consensus under `crates/upow-consensus`, the node under `crates/upow-node`, the clients under `apps` and the shared UI under `packages`.
- Review the [economics specification](docs/economics-spec.json), [release readiness](RELEASE-READINESS.md) and [mainnet decision](docs/MAINNET-READINESS-RECORD.md).

## Authoritative `UPOW-TESTNET-2` Identity

| Parameter | Value |
| --- | --- |
| Source baseline | 1.0.9 |
| Mainnet status | **NO-GO** (see [`docs/MAINNET-READINESS-RECORD.md`](docs/MAINNET-READINESS-RECORD.md)) |
| Network name | `UPOW-TESTNET-2` |
| Chain ID (SHA3-256) | `5c6927e9dd08ceea857ea9dd0367b79456eee8d650de72bcfb74e016ea0fa0cf` |
| Genesis ID | `286b2e37a3a30637cec2e9faea2aff3d3cd098f02231151bf038a7c21eac0e67e792d6755f1b431c00329d690b8725a6` |
| Genesis timestamp | `1798502400` (`2026-12-29T00:00:00Z`) |
| P2P magic / ports | `UPT2` / P2P `14102` / Loopback API `14202` |
| Address prefix (Bech32m) | `ut21...` (`utn1...` from `UPOW-TESTNET-1` is explicitly retired) |
| Default data directory | `upow-testnet-2` |
| Difficulty controller | `DAA-03-6H` (120s target, 21,600s half-life, 10,800s max MTP step, branch-local clock) |
| Emission schedule | `smooth-6y-annual` (`ERA = 262,980`, `[1000, 700, 500, 350, 240, 160] -> 100` at height `1,577,881`, uncapped duration, zero premine) |

## Mining and payments

Opt-in mining requires local resources. A working gateway alone does not establish pool membership. Pool profiles and distributed share accounting are under development. Verify the operator identity, fee policy, current service status and payment history before connecting. Never enter a private key into a miner.

A submitted transfer can remain pending until a miner includes it. Priority affects the fee quote and does not guarantee a particular block. A reward output created at height H is eligible for spending in a candidate at H+100 if it remains canonical. Block times vary with mining activity.

## Development

Use an isolated data directory. Inspect the build network before operating a node.

```sh
cargo run --locked -p upow-cli -- network
cargo test --locked -p upow-node --test p2pool_and_stratum_suite
npm --prefix apps/explorer/ui run typecheck
npm --prefix apps/desktop run check
```

Install frontend dependencies from the respective lockfiles first. The repository includes individual Lean models under `formal/UPOW`. Review the actual build and axiom evidence separately from Rust tests. Source checks, signed builds and live deployments have separate verification records.

## License

First-party U-PoW source in this revision is distributed under the [MIT License](LICENSE-MIT). Third-party components retain their own notices and licenses. Historical releases keep the license supplied with each release.
