# U-PoW

Universal Proof of Work is an experimental CPU-mined blockchain. Run your own validator on a PC, check its chain locally and mine solo. A phone can keep its keys on device and request work from a trusted private gateway without storing block history.

**Network status** — The default build is a private devnet. For isolated public testnet builds, see [client staging and gateway operations](TESTNET-CLIENTS.md). No public bootstrap service or mainnet is announced here. Test balances have no monetary value.

| Client | Network | What it does |
| --- | --- | --- |
| Rust CLI | Devnet or dedicated testnet build | Archive or pruned validation, wallet, solo mining |
| Windows desktop | Private devnet | Accounts, transfers, activity, local explorer, node settings, mining |
| Android ARM64 | Private devnet | Encrypted wallet, backup and recovery, gateway activity and foreground solo mining |
| Website | Private devnet | Read-only explorer, live events and optional browser miner |

## Start locally

Install stable Rust and the native build tools for your platform. From this repository run

```sh
cargo build --locked --release -p upow-cli
target/release/upow-cli network
target/release/upow-cli node run --data-dir target/demo-node --listen 127.0.0.1:4101 --api 127.0.0.1:4201 --prune-horizon 512
```

Use an empty disposable directory for this example. A single node without a miner will stay at genesis. In another terminal run `target/release/upow-cli node status --api 127.0.0.1:4201`. Append `.exe` on Windows. Keep real node data and wallet files outside the checkout.

For the separate `UPOW-TESTNET-1` build, follow the [operator guide](OPERATOR.md) and [deployment guide](DEPLOYMENT.md). Check the chain and genesis IDs before connecting. Never reuse database directories across networks.

## Design

- Argon2d uses 128 MiB of working memory per mining worker. A full system needs additional memory for the OS, node and database.
- Blocks target a 120-second interval with an 8 MiB limit. A target is an average, not a timer.
- ML-DSA-44 signatures authorize spending. One UPOW contains 100,000,000 uni.
- Pruned and archive nodes validate from genesis. Only archives retain every historical body. A gateway wallet relies on its provider for chain data.
- The public candidate requires at least 1 uni per started 4,096 transaction bytes. Its subsidy steps down to a continuing 100 UPOW per block. Private devnet economics are different.
- Payment-channel and atomic-swap experiments are outside the public L1 release scope.

## Repository

| Directory | Contents |
| --- | --- |
| `crates/` | Rust consensus, P2P, storage, API, CLI, mining and wallet libraries |
| `apps/` | Clients, explorer, shared brand mark and browser workers |
| `vectors/` | Interoperability fixtures and Lean differential corpora |
| `formal/legacy/` | Historical proof material with a narrower scope than the live implementation |
| `fuzz/` | Parser test targets and seed inputs |
| `scripts/` | Build, validation, private gateway, packaging and storage experiments |

## Verify and contribute

Run `cargo test --locked --workspace --release`. Real proof-of-work tests can take considerable time. For desktop checks run `npm ci --prefix apps/desktop`, `npm --prefix apps/desktop run check` and `node scripts/test-desktop-guards.mjs`. The release workflow shows how to stage the matching CLI sidecar. Android packaging uses `scripts/build-android-apk.ps1` with an external signing directory. Do not commit runtime profiles, signing keys or build products.

Read the [whitepaper](apps/explorer/whitepaper.pdf), [explorer guide](apps/explorer/README.md), [browser miner guide](apps/web-miner/README.md), [fork guide](FORKING.md) and [security policy](SECURITY.md). See [client setup](apps/README.md) for private testing.

The Rust workspace declares [Apache-2.0](LICENSE-APACHE) OR [MIT](LICENSE-MIT). Retain applicable third-party notices and verify redistribution rights before publishing a fork.
