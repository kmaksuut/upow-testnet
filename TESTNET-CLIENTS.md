# Testnet client rehearsal

Use a clean checkout of the reviewed commit. This opt-in staging tool creates separate sources for a deployment. The original clients remain devnet builds. Never distribute the example endpoint or documentation IPs. Replace the example names with provisioned hosts.

## Build

    python scripts/stage-testnet.py ../testnet-build --host gateway.example.org --peer 192.0.2.1 --peer 192.0.2.2
    cd ../testnet-build
    cargo build --locked --release -p upow-cli --features public-testnet --target-dir target/public
    target/public/release/upow-cli network

Use a current Rust toolchain and fetch the web-wallet dependencies before staging if the offline cache is empty. Set UPOW_TESTNET_SEEDS to a comma-separated list of DNS names before compiling the CLI or in its runtime environment. Publish A records on independent DNS zones. Clients resolve up to four names every minute, try at most three IPv4 addresses per name on TCP 14101 and pause discovery at eight peers. Manual numeric --peer entries remain available. Do not include the seed itself in its own seed list. This is DNS discovery, not gossip or NAT traversal.

For Windows follow apps/README.md but copy target/public/release/upow-cli.exe as the Tauri sidecar. Never rebuild that binary without the public-testnet feature. Use the generated testnet-profile.json for mobile. Build from PowerShell with an external testnet signing directory.

    ./scripts/build-android-apk.ps1 -PilotProfilePath ./testnet-profile.json -KeystoreDir "$env:LOCALAPPDATA/upow-testnet-signing" -SkipDesktopCopy

The Android package is local.upow.testnet1 and only accepts the configured HTTPS hostname. A changed host requires a new build. Keep its read, submit and work grants separate.

## Web and API

Run an archive with owner indexing on each backend. Verify the chain and genesis against OPERATOR.md. Bind the node API to 127.0.0.1:14201. Use --bearer-token-file, --miner-ipc and --miner-ipc-token-file for authorized submission and work. Keep the node token and IPC secret unique per backend. Work services must run only where the provider permits them.

    python scripts/pilot-gateway.py --listen 127.0.0.1:48807 --node-api http://127.0.0.1:14201 --node-token-file NODE_TOKEN --gateway-read-token-file READ --gateway-submit-token-file SUBMIT --node-ipc IPC_ENDPOINT --node-ipc-token-file IPC_SECRET --miner-work-token-file WORK
    python scripts/gateway_router.py --ports 48807 48817
    python -m pip install -r apps/explorer/requirements.txt
    python apps/explorer/server.py --pilot-db ARCHIVE_CHAIN_DB --port 48800

Port 48817 is an authenticated private tunnel to the second host's loopback gateway. Only point the router at trusted replicas in the same authorization domain. Both must accept the same role-specific gateway grants. Never forward node administrator credentials. Readiness requires testnet identity, nonzero height, a peer and node readiness. Health is cached for four seconds. Reads can fail over on transport errors and server failures. A rejected credential is final. Writes are sent once. Check transaction status by ID after a timeout. A job issued by a failed provider may be lost. Request a fresh lease. The router does not replicate work state. The frontend and router still need a second edge for site-wide availability.

    rustup target add wasm32-unknown-unknown
    cargo build --release --locked --target wasm32-unknown-unknown --manifest-path apps/web-wallet/Cargo.toml
    cargo build --release --locked --target wasm32-unknown-unknown --manifest-path apps/web-miner/Cargo.toml
    node scripts/test-web-wallet.mjs
    python scripts/web-miner.py --data PRIVATE_RUNTIME_DIR --origin https://gateway.example.org

The private runtime directory must contain tokens/node-ipc.token and pilot-runtime.json with api_addr set to 127.0.0.1:14201 and node_ipc set to the IPC endpoint. Do not put it under a web root. The browser work service uses a local provider and a separate internal grant. Its failover is independent of the mobile API router and is not automatic.

Use scripts/Caddyfile.testnet as a template. Set UPOW_HOST, UPOW_WEB_USER and UPOW_WEB_HASH (a Caddy password hash), validate the configuration, then start HTTPS on 443. Use 80 only for redirect or certificate validation. Route the read-only site and WebSocket to 48800, authenticated work UI to 48809 and narrow API to 48808. Limit anonymous connections and request rates at the edge. Keep all backend listeners private. Test TLS, origin enforcement, account recovery, work expiry, seed loss and gateway outage before inviting users.

## Solo worker

    target/public/release/upow-solo --gateway https://gateway.example.org --payout-address YOUR_UTN1_ADDRESS --work-token-file WORK --cpu-duty 50 --once

Remove --once for continuous foreground mining. The worker needs system curl, a temporary grant and a public reward address. It never needs a wallet key. This is solo mining, without share payouts. Pool and Stratum commands remain restricted to isolated devnet experiments.
