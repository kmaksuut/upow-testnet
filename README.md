# U-PoW 1.0.0

Universal Proof of Work is a CPU-mined blockchain for the UPOW-TESTNET-1 network. The release number identifies the software. Test units have no monetary value. The network has no designated administrator who can reverse a confirmed spend or halt independent peers.

## Repository map

| Directory | Purpose |
| --- | --- |
| apps/desktop | Windows desktop interface in Svelte and TypeScript with a Tauri 2 Rust backend |
| apps/android | Android wallet and foreground CPU worker, Kotlin interface and native Rust bridge |
| apps/explorer | Website, read-only block explorer, address history, mempool and live updates |
| apps/web-wallet and apps/web-miner | Browser-local encrypted keys and opt-in WebAssembly solo mining |
| apps/brand | Shared borderless U-PoW mark |
| crates/upow-cli | Node, wallet and mining commands plus the standalone upow-solo worker |
| crates/upow-primitives, upow-consensus, upow-crypto and upow-pow | Canonical encoding, ledger transitions, signatures, block work and difficulty |
| crates/upow-node, upow-net, upow-mempool and upow-storage | Peer synchronization, transaction admission, chain state and persistence |
| crates/upow-api and upow-ipc | Local HTTP API and private node-to-miner communication |
| crates/upow-wallet and upow-miner | Wallet operations, transaction signing and CPU mining |
| formal/UPOW/Ledger | Lean definitions and proofs for selected accounting, header, work, undo, output, fee and contract properties |
| scripts | Android packaging, website routing and authenticated gateways |

## Build and operate

Install stable Rust and native build tools. Use a new data directory for each validator. Keep the node database and secrets outside the checkout.

    cargo build --release --locked -p upow-cli
    target/release/upow-cli network
    target/release/upow-cli init --data-dir /var/lib/upow/chain --owner-index
    target/release/upow-cli node run --archive --data-dir /var/lib/upow/chain --listen 0.0.0.0:14101 --api 127.0.0.1:14201

For Ubuntu, create an unprivileged upow user and group. Create the data directory owned by upow and run initialization once as that user. Install the binary at /opt/upow/bin/upow-cli and the scripts/upow-archive.service unit under /etc/systemd/system. Optionally set UPOW_TESTNET_SEEDS in /etc/upow/archive.env. Run systemctl daemon-reload and systemctl enable --now upow-archive. Inspect journalctl -u upow-archive before publishing the peer address.

Verify the identity before syncing. The address prefix is utn1, wire magic is UPT1 and the fee floor is one uni per started 4,096 bytes. One UPOW is 100,000,000 uni.

    chain_id   7a49eb71fab842291c5837d8f100022afeaf95c2b26644cfa00dd6d36f6f8076
    genesis_id d48d1a5e73d671009dd206c7237cc355582e2ef2b159530dce37073689d82e01a8808540b3a8f9af0400cb01872ca2d6

Set UPOW_TESTNET_SEEDS to comma-separated DNS hostnames or append --peer IP:14101 for each known archive. The CLI periodically resolves seed A records. Independently operated nodes should also connect directly to one another. A single seed or gateway is a failure point. Do not announce bootstrap addresses until they are verified.

The archive command runs a validator only. It never starts mining. An archive retains block bodies and needs disk monitoring. The alternative --prune-horizon 512 validates from genesis but discards older bodies. Keep multiple independent archives online. Only miners create new blocks. When all miners stop, transactions can wait in the mempool.

Keep TCP 14201 private and publish only peer TCP 14101 on an archive host. Check /healthz, /readyz, /v1/status and /v1/chain/tip locally. Compare validated tip IDs, cumulative work and state fingerprints across hosts. Keep read, work, submission, node and IPC credentials separate. Do not expose the raw node API through an HTTP reverse proxy.

## Clients

For Windows, copy the built CLI to apps/desktop/src-tauri/binaries/upow-cli-x86_64-pc-windows-msvc.exe, then run npm ci and npm run package:windows in apps/desktop. Keep the executable and matching CLI together. WebView2 is required.

Android builds require JDK 21, SDK 36, NDK 27.1.12297006 and Gradle 8.11.1. Set the Gradle gatewayHost property to the approved HTTPS hostname before packaging. The default gateway.invalid deliberately cannot connect. Use a separate signing directory and an operator-supplied network profile. Back up encrypted wallets before upgrading. The gateway supplies chain data and never needs wallet keys.

For the website, install apps/explorer/requirements.txt and run python apps/explorer/server.py --pilot-db PATH_TO_ARCHIVE_DB. The explorer checks the genesis ID. Build apps/web-wallet and apps/web-miner separately with cargo build --locked --release --target wasm32-unknown-unknown. Serve only behind HTTPS. Configure scripts/Caddyfile.testnet with UPOW_HOST, UPOW_WEB_USER and UPOW_WEB_HASH. The site uses loopback 48800, the authenticated browser worker uses 48809 and the gateway router uses 48808. Run scripts/gateway_router.py --ports 48807 48817 only with trusted replicas connected over private tunnels. Writes are never replayed automatically. A lost work lease requires a new job. A second web edge and independent work provider are required for full service redundancy.

To mine on a separate authorized machine, use upow-solo --gateway https://HOST --payout-address ADDRESS --work-token-file FILE --cpu-duty 50. This requires a trusted work provider and system curl. Pool commands are excluded from the public L1 runtime. Never place wallet keys or a mining process on an archive-only host.

## Development history

| Phase | Design outcome |
| --- | --- |
| 1–7 | Ledger model, deterministic encoding, ownership, proof of work and the mathematical foundations of transaction validation |
| 8.0–8.4 | Rust implementation, persistent chain state, block validation, undo, local IPC, synchronization and peer recovery |
| 8.5 | Desktop wallet, node lifecycle and CPU miner controls |
| 8.6–8.7 | Dependency policy, network resilience, transfer measurement and differential checks against selected Lean models |
| 8.8–8.8.1 | Archive versus pruning, storage comparisons, mobile participation and private gateway experiments |
| 8.9–8.9.2 | Account isolation, reorganization-aware history, explorer events, portable recovery and wallet-only mobile operation |
| 8.9.3–8.9.4 | Separate solo work provider, resource controls and storage research. SQLite remains the primary store |
| 1.0.0 | Single public testnet identity, fee floor, continuing issuance, DNS discovery, gateway failover and standalone solo worker |

The block interval targets 120 seconds. Block size is limited to 8 MiB. Each Argon2d worker needs a 128 MiB workspace in addition to system overhead. ML-DSA-44 signatures authorize spends. The block subsidy starts at 1,000 UPOW and steps down to a continuing 100 UPOW from height 2,103,841. Channel and atomic-swap models remain experimental.

Use lake build under formal with the pinned Lean toolchain and Mathlib. The formal models cover selected properties. They do not establish correctness of the full Rust implementation, client software or a deployed network.

Licensed under Apache-2.0 OR MIT. Keep incident reports, credentials and machine-specific artifacts private.
