# U-PoW 1.0.1 integration and fork guide

This guide targets UPOW-TESTNET-1. Test units have no monetary value. Keep keys and databases outside the checkout. No application needs your wallet password to provide mining work.

## Choose a client

| Goal | Component | Dependency |
| --- | --- | --- |
| Validate and serve historical blocks | upow-cli node run --archive | Disk space for all history and at least one reachable peer |
| Validate with bounded historical bodies | upow-cli node run --prune-horizon 512 | Initial validation from genesis, growing UTXO state |
| Manage a wallet and local node | Windows desktop | WebView2 and matching upow-cli.exe |
| Mine solo without a local database | upow-solo or upow-cli miner remote | Trusted HTTPS work provider, payout address and system curl |
| Use a phone | Android ARM64 wallet and optional CPU worker | HTTPS public provider |

Download only assets attached to the [project releases](https://github.com/kmaksuut/upow-testnet/releases). Match SHA256SUMS with Get-FileHash in PowerShell or sha256sum on Linux. Checksums detect damaged files. Verify the publisher and release source separately. Never disable OS security checks. Use a protected directory for wallet files and backups.

## Windows x64

Extract the desktop ZIP into its own directory. Keep upow-desktop.exe and upow-cli.exe together. Install Microsoft Edge WebView2 Runtime if missing. Launch the desktop program as a regular user. Back up the encrypted wallet and check the receiving address before enabling mining. For command-line use, run the following inside the extracted CLI directory.

    .\upow-cli.exe network
    .\upow-cli.exe wallet new --wallet-file "$HOME\upow-wallet.json"
    .\upow-cli.exe wallet address --wallet-file "$HOME\upow-wallet.json"

Wallet commands read a passphrase line from standard input and may echo it. Prefer --passphrase-file with a file readable only by you, supplied by a secret manager. Never put a password in command arguments. Test recovery with a copy before using an address.

## Linux x86-64

Extract the Linux archive. Run as a regular user. Install curl and ca-certificates for remote mining. Use a fresh directory for each independent validator. Set the seed list to a verified public hostname or IPv4 address. The examples use placeholders from reserved domains.

    umask 077
    mkdir -p "$HOME/.local/bin" "$HOME/.local/share/upow/chain"
    install -m 755 upow-cli upow-solo "$HOME/.local/bin/"
    export PATH="$HOME/.local/bin:$PATH"
    upow-cli network
    export UPOW_TESTNET_SEEDS=seed.example.org
    cd "$HOME/.local/share/upow"
    openssl rand -hex 32 > node.token
    upow-cli init --data-dir chain --owner-index
    upow-cli node run --archive --data-dir chain --listen 0.0.0.0:14101 --api 127.0.0.1:14201 --bearer-token-file node.token

Initialize once. On restart reuse the same directory and run only the last command. For an explicit peer add --peer IP:14101 using a numeric address. On Windows use the same flags with .\upow-cli.exe and set $env:UPOW_TESTNET_SEEDS in PowerShell. Check the chain ID and genesis against [README](README.md). A node can start at height zero with no peers. Mining is a separate opt-in process.

### Archive server

Use a supported Ubuntu LTS host with SSD storage, accurate time, backups and public TCP connectivity. Size disk by observed bytes per block, growth of indexes, WAL and recovery space. Do not assume a fixed retention period. Install as described in README. Allow inbound TCP 14101 for peers, 443 for a separate HTTPS gateway and 80 only when needed for certificates or HTTPS redirects. Restrict SSH to operators. Never expose 14201 or IPC. Keep the archive service free of wallet files and mining processes.

Monitor systemctl status upow-archive, journalctl -u upow-archive, free disk, restart count, peer count, active tip age and agreement across independent nodes. A second gateway backed by the same host cannot survive loss of that host. Run at least two independent archives, distribute multiple seed records and connect validators to one another. Verify recovery with a controlled outage before relying on redundancy.

## Wallet and signed payments

The following Linux examples use a second terminal in the same data directory and a running indexed node. Use a protected input file for the passphrase. Replace ADDRESS with a recipient on this network. Amounts use decimal UPOW. The CLI --fee flag also uses decimal UPOW. Encoded amounts and fees are integer uni. One UPOW contains 100,000,000 uni.

    upow-cli wallet new --wallet-file wallet.json --passphrase-file /secure/wallet.pass
    upow-cli wallet address --wallet-file wallet.json
    upow-cli wallet balance --wallet-file wallet.json --api 127.0.0.1:14201
    upow-cli wallet prepare-transfer --wallet-file wallet.json --to ADDRESS --amount 1 --api 127.0.0.1:14201 --out-plan plan.json
    upow-cli wallet sign --wallet-file wallet.json --passphrase-file /secure/wallet.pass --plan plan.json --out-signed signed.json
    upow-cli wallet submit --api 127.0.0.1:14201 --signed signed.json --bearer-token-file node.token

Check recipient, amount, fee and change before signing. Keep signing local. Submission means admission was requested. Check mempool and inclusion separately. After a branch change, recheck the transaction against the active tip. Never represent unavailable history as zero balance.

## CPU mining

Use your own receiving address. A provider can affect job selection and availability. Verify any reward through an independently synchronized node. Solo work pays only on accepted blocks. There is no pool balance or guaranteed payout. The worker needs system curl. Only private providers may require --work-token-file.

    upow-solo --gateway https://gateway.example.org --payout-address ADDRESS --cpu-duty 25 --once
    upow-cli miner remote --gateway https://gateway.example.org --payout-address ADDRESS --cpu-duty 25

The first command requests one cycle. The second continues until stopped or an error occurs. Use Ctrl+C to exit. Remote duty accepts 10 through 85. Each active PoW workspace needs 128 MiB plus overhead. Monitor temperatures and battery use. The gateway creates jobs and forwards solutions. It does not have to hash on the server.

## Android

Use an ARM64 device running Android 8 or newer. Verify the APK checksum and signing identity before installing. Keep the same signing key for upgrades. Create a wallet, back it up and explicitly start mining. The public Android build selects the gateway and uses your active address. Transfers still require local signatures. Stop if the phone becomes hot. The mobile wallet relies on the provider for chain data. It does not store an archive.

To build, install JDK 21, Android SDK 36, build tools 35.0.0, NDK 27.1.12297006 and Gradle 8.11.1 in the wrapper cache. Add the Rust target and use PowerShell from the repository root.

    rustup target add aarch64-linux-android
    ./scripts/build-android-apk.ps1 -GatewayHost gateway.example.org -KeystoreDir C:\Secure\Signing -SkipDesktopCopy

The hostname is pinned at build time. Use the bare hostname or certified IPv4 address without scheme or path. A build with gateway.invalid cannot connect. Keep the signing directory private and backed up. For desktop builds see README. For Linux source builds use cargo build --release --locked -p upow-cli with a native Rust toolchain and C build tools.

## Integrating the local HTTP API

The node API listens on loopback. Run an adapter on the same machine. The base URL below is local to the node. GET returns JSON except for raw block bytes. Hashes for blocks, owners and transactions have 96 hexadecimal characters. Owner means the decoded owner commitment, not the printable address.

    BASE=http://127.0.0.1:14201
    curl -fsS "$BASE/v1/status"
    curl -fsS "$BASE/v1/chain/tip"
    curl -fsS "$BASE/v1/blocks/recent?limit=10"
    curl -fsS "$BASE/v1/events?since_seq=0&limit=100"

| GET path | Use |
| --- | --- |
| /healthz and /readyz | Process and readiness probes |
| /v1/status and /v1/chain/tip | Identity, peer state and best validated chain |
| /v1/headers/{height_or_id} | Header by height or ID |
| /v1/blocks/{id} | Block metadata |
| /v1/blocks/{id}/detail and /v1/blocks/{id}/raw | Expanded block or binary body if retained |
| /v1/utxo/{txid}/{vout} | Individual unspent output |
| /v1/owners/{owner}/utxos and /v1/owners/{owner}/activity | Address data using the owner index |
| /v1/mempool/status and /v1/mempool/txs | Pending traffic observed locally |
| /v1/tx/{txid}/status | Inclusion or pending state |
| /v1/storage/status | Local storage policy and usage |
| /v1/events | Poll using since_seq and limit, up to 1024 entries |

Example in Python 3 using only the standard library

    import json
    from urllib.request import urlopen

    def get(path):
        with urlopen("http://127.0.0.1:14201" + path, timeout=5) as response:
            return json.load(response)

    state = get("/v1/status")
    if state["chain_id"] != "7a49eb71fab842291c5837d8f100022afeaf95c2b26644cfa00dd6d36f6f8076":
        raise RuntimeError("Unexpected chain")
    print(state["active_tip"]["height"], state["active_tip"]["id"], state["peer_count"])

Persist the event sequence together with boot_id. Refresh state on a restart, gap or changed tip. Rebuild paginated UTXO results from the beginning on stale_cursor. A missing transaction may be unknown to that server. Reconcile against the active chain before changing balances. Use bounded backoff on busy responses and timeouts. Deduplicate received payments by transaction ID and output index. Record the confirming block ID and reverse credits detached by a reorganization. Choose a confirmation policy based on the application's risk.

### Authenticated writes

Send Authorization with the Bearer scheme and a dedicated node token. Keep this token on the node host. POST /v1/tx/submit requires application/octet-stream containing canonical signed transaction bytes. The CLI consumes a signed JSON envelope and handles serialization. Sending that JSON directly to the binary endpoint fails. On uncertain delivery query the transaction ID before deciding whether to retry.

POST /v1/peers/connect accepts a JSON object such as {"address":"192.168.1.12:14101"} for permitted private peers. Use startup peers or DNS for public addresses. Keep POST /v1/storage/prune restricted to local administration. Pruning removes history. Do not use it on an archive.

### Public operator configuration

Client versions 1.0.1 and later can request public work without a credential. The node API and miner IPC remain private. The HTTPS edge is a trust boundary. A provider can censor or misdirect work. Verify rewards with a separate node.

To opt in, add --public-edge to the loopback gateway command below. Always overwrite X-Upow-Client using the real remote address. Drop untrusted forwarding and authorization headers. Restrict public routes to wallet reads, status, signed transaction submission and work. The sample [NGINX configuration](scripts/public-edge.conf.example) uses separate IP and global budgets for work and transfers. Adapt the loopback port, TLS files and upstream names before deployment. Never enable public mode on a shared host with untrusted local users.

Work leases expire automatically and each permits a single candidate submission from the issuing client IP. A network change requires a fresh lease. Clients behind NAT share limits. Rate limiting mitigates abuse but cannot guarantee availability. Never expose an archive administrator key, wallet seed or signing secret.

### Private gateway configuration and API grants

Use scripts/pilot-gateway.py on loopback. Start the archive with --miner-ipc /run/upow/node.sock and --miner-ipc-token-file /etc/upow/ipc.token as well as its API token. Create private directories and separate random tokens readable only by the service identity. Run the gateway with the same IPC endpoint and token.

    python3 scripts/pilot-gateway.py --listen 127.0.0.1:48807 \
      --node-api http://127.0.0.1:14201 --node-token-file /etc/upow/node.token \
      --gateway-read-token-file /etc/upow/read.token --gateway-submit-token-file /etc/upow/submit.token \
      --node-ipc /run/upow/node.sock --node-ipc-token-file /etc/upow/ipc.token \
      --miner-work-token-file /etc/upow/work.token --miner-work-ttl-secs 900

Expose only the selected gateway routes behind a trusted TLS reverse proxy. Strip spoofable identity headers and apply request size, connection and rate limits. Keep internal API and IPC tokens off client devices. Read, submit and work grants are different secrets. The file-based service uses shared grants. Introduce per-client authorization and revocation before broad enrollment.

| Method and route | Grant and payload |
| --- | --- |
| GET /api/pilot-status | Read token for provider status |
| GET /api/wallet/{owner}/summary and /api/wallet/{owner}/utxos | Read token and hexadecimal owner |
| GET /api/tx/{txid} | Read token and transaction ID |
| POST /api/tx/submit-signed | Submit token and signed binary transaction |
| POST /api/work/lease | Work token and JSON containing payout_address, nonce_span and lease_secs |
| POST /api/work/submit | Work token and solution for the issuing provider. Follow crates/upow-cli/src/remote.rs |

Work tokens in plain files expire relative to file modification time. Rotate them through a private channel. Recover from provider loss by obtaining a fresh lease. Do not replay signed writes or solutions automatically across gateways.

## Forking

### Contribute while staying on the same network

1. Use Fork on GitHub. Clone your fork, add the original repository as upstream and start a branch.
2. Keep network identity, encoding, proof parameters and economic rules intact for interoperability. Retain both license files and applicable notices.
3. Build with the lockfile and compare the network command with the original release. Use a new directory for experiments.

    git clone https://github.com/YOUR_ACCOUNT/upow-testnet.git
    cd upow-testnet
    git remote add upstream https://github.com/kmaksuut/upow-testnet.git
    git switch -c my-change
    cargo build --release --locked -p upow-cli
    target/release/upow-cli network

### Launch an independent network

Changing names alone leaves peers and transactions on the original network. Work in your own fork with no inherited bootstrap settings.

1. Select a new name, ticker, address prefix, data directories, ports, service names, package IDs and signing keys. Remove inherited seeds, gateways, URLs and update channels. Preserve license notices and use your own branding.
2. In crates/upow-primitives/src/constants.rs assign a unique 32-byte TESTNET_CHAIN_ID_BYTES, NETWORK_NAME and GENESIS_TIMESTAMP. Generate a fresh identifier once with openssl rand -hex 32 and encode those bytes in the array. Review ACTIVE_CHAIN_ID_BYTES and the selected network branch. Do not reuse another chain's identity.
3. Review crates/upow-consensus/src/genesis.rs and the active manifest. Build the CLI, record chain ID and genesis ID from network, then reproduce both in a separate clean build. Select distinct four-byte P2P_MAGIC in crates/upow-net/src/wire.rs and replace the active address prefix and parser mappings in crates/upow-wallet/src/address.rs. Verify transfer signing and replay separation.
4. Search for the old identifiers across all clients, gateway checks, browser worker, explorer and mathematical models. Update wallet network checks, Android JNI package names, desktop app identifier and IPC paths consistently. Regenerate locked dependencies after package renames. Rebuild every client and sign it with your own keys.

    git grep -n -E 'UPOW-TESTNET-1|UPT1|utn|7a49eb71|d48d1a5e|14101|14201|UPOW_TESTNET_SEEDS'

5. Start isolated validators using the archive instructions with your own ports. Test empty startup, signed payments, reward maturity, competing branches, restart and restore. Confirm old peers, old addresses and foreign signatures are rejected. Recheck formal assumptions if changing ledger rules. Do not reuse a live wallet or database.
6. Deploy on independent machines and providers. Publish DNS A records, backup peers, gateway policy, expected identifiers and checksums. Use a separate worker to create blocks. Stop one server in a controlled rehearsal and verify the others keep advancing. Publish a versioned release only after comparing tip IDs and state fingerprints across independent hosts.

Keep issuer keys, wallet backups, operational logs, provider grants, signing credentials and server configuration out of Git. Document breaking changes and provide a migration plan before inviting users.
