# Forking U-PoW and operating an independent development network

A source fork initially speaks the **same protocol on the same chain**. Changing a ticker, port or executable name alone leaves the original chain identity intact. First reproduce the upstream build in isolation. Create a separate network profile on your fork before connecting any hosts. The supplied client has a compiled development profile. There is no runtime switch that creates an independent public network.

## 1. Establish provenance

1. Check the repository license files, package metadata, third-party notices, fonts and art. Resolve missing distribution permissions before publishing. Preserve attribution and choose a distinct name.
2. On GitHub select Fork, choose your organization, create the repository and restrict access during preparation. If the fork would be public immediately, work locally first. Do not copy a live working directory, private build, signing configuration or Git history containing secrets into a new public repository.
3. Use a clean checkout. Replace each uppercase placeholder. Record the starting SHA in your release manifest.

```bash
git clone https://github.com/YOUR_ORG/YOUR_REPO.git
cd YOUR_REPO
git remote add upstream https://github.com/UPSTREAM_ORG/UPSTREAM_REPO.git
git switch -c network/first-devnet
git rev-parse HEAD
git status --short
cargo build --release --locked -p upow-cli
cargo test --locked -p upow-primitives -p upow-consensus
```

Use a supported 64-bit Linux build host with Git, Rust and Cargo, a C/C++ compiler, linker, pkg-config, CA certificates and curl. Install distribution development headers required by the locked dependencies. Keep Rust and OS versions in the build log. Use a separate host or clean build job for each desktop and mobile target. The commands below assume the CLI binary and flags still have upstream names.

## 2. Make a naming and compatibility inventory

```bash
git grep -nE 'UPOW-DEVNET|DEVNET_CHAIN_ID_BYTES|GENESIS_TIMESTAMP|devnet_genesis|devnet_08_a'
git grep -nE 'UPW1|UPI1|UPOWSNAP|UPOW-WALLET|udv|utn|upw|4101|4201|42881|48800'
git grep -nE 'U-PoW|UPOW|upow|local[.]upow' -- apps crates scripts vectors Cargo.toml
```

Audit untracked release files as well. Maintain a mapping table in your fork. Change related readers, writers, tests and release tools together.

| Area | Locations and required decisions |
| --- | --- |
| Branding | Choose project name, ticker, atomic unit, domain, logo, publisher and support channel. Update web, whitepaper, package metadata, CLI help, wallet displays and links. Preserve decimal precision unless deliberately redesigning economics. |
| Packages | Review workspace members and Cargo dependencies, Rust imports, executable paths, CI, npm manifests, lockfiles and Tauri sidecar names. Retaining internal crate names is possible. Regenerate lockfiles only for intentional dependency changes. |
| Application isolation | Give Tauri and Android unique identifiers, application labels, signing identities, update URLs, keystore aliases, data roots, IPC names, environment variables, URI schemes and installer identifiers. Never auto-import upstream wallets. |
| Network | Fix a unique versioned ASCII profile, chain ID, genesis time and ID, P2P magic and private seed list. Update handshakes, saved metadata, domain checks, mining work, explorer and gateway validation. |
| Addressing | In `crates/upow-wallet/src/address.rs` choose new three-character Bech32m prefixes for each environment. Upstream uses `udv`, `utn` and `upw`. Check length, checksum, QR rendering, network rejection, parsing and payout validation. |
| Local formats | Review `crates/upow-net/src/wire.rs`, `upow-ipc/src/protocol.rs`, `upow-storage/src/snapshot.rs` and `upow-wallet/src/keystore.rs` under `crates/`. Distinguish P2P magic from local IPC, snapshot and encrypted wallet formats. Version incompatible formats and test rejection before migration. |
| Distribution | Replace seed lists, gateway certificates, recovery instructions, pilot profiles, private domains, example screenshots, test accounts, support links and build signing keys. Generate fresh secrets on each host. |

## 3. Freeze an independent chain

Do this in the fork only. Review the actual profile checks in every crate. Blindly replacing all occurrences can invalidate fixtures and old wallet recovery.

1. Define a unique ASCII identifier such as `EXAMPLE-DEVNET-1`. Derive the 32 chain-ID bytes with the project's convention. Cross-check the hex independently with `python3 -c 'import hashlib; print(hashlib.sha3_256(b"EXAMPLE-DEVNET-1").hexdigest())'`. Use the raw digest bytes in `crates/upow-primitives/src/constants.rs`. Do not hash a trailing newline.
2. Select one UTC Unix second near the planned launch and freeze it in the profile. All hosts must agree. A stale anchor can cause a prolonged run of very fast blocks. Never use each node's startup clock as genesis.
3. Review `crates/upow-consensus/src/genesis.rs`. Keep height zero, zero parent, no transactions, empty transaction and witness roots derived by the existing functions, the selected network ID, protocol version, PoW limit and fixed nonce. Obtain the genesis ID from the actual canonical encoder and `block_id`. Add a fixture test printing the hex of `devnet_genesis_id().0` via `hex::encode` in a test target with the hex dependency. Run it with `cargo test -p upow-consensus -- --nocapture`. Independently reproduce the framed header digest as specified in [the protocol](crates/upow-consensus/src/lib.rs).
4. Pin both IDs and the canonical header in a reviewed manifest. Record timestamp, network magic, version, reward rules, target interval, ports, build SHA and checksums. Update profiles and checks in the CLI, miner, gateway, Android bridge, desktop launcher and explorer. Recompute any profile integrity fields using the fork's own tooling.
5. Keep upstream vectors as a labeled comparison set. Add independent fork vectors, including wrong-network handshakes, addresses, blocks, spends, wallet restores and snapshots. Require rejection across networks. Re-run interop, storage reopening, reorg, pruning and differential tests. Reassess each Lean theorem's assumptions if you change rules. Do not simply replace expected hashes until tests turn green.
6. Start with **empty** per-host data directories. Never reuse upstream chain databases, cached jobs or snapshots. Synchronize clocks. Confirm genesis and profile agreement before mining.

## 4. Provision a private rehearsal

Start with two independently operated archive hosts on different failure domains and a third fresh pruned client. A reasonable initial experiment is 2–4 CPU cores, 4–8 GiB RAM and an expandable 100 GiB SSD per archive, with metered I/O and transfer alerts. These are planning estimates. At a full 8 MiB every 120 seconds the raw volume is about 6.04 GB/day, so 100 GiB would last less than 18 days even before indexes. Budget for WAL, temporary space, backups, outbound sync and peak load. Check provider terms before using CPU mining. Validators can run without mining.

Use patched hosts with private networking or an authenticated overlay, key-based administration, accurate time and a non-root service account. Restrict SSH to administrators. Allow TCP 4101 only among approved overlay peers. Bind HTTP to loopback. Keep IPC sockets, credentials, databases and backups private. Example overlay addresses are illustrative.

| Host | P2P | Role |
| --- | --- | --- |
| A | 10.77.0.11:4101 | Archive and optional local miner |
| B | 10.77.0.12:4101 | Independent archive |
| C | 10.77.0.13:4101 | Pruned verifier and recovery test |

Copy the verified release binary to `/usr/local/bin/upow-cli` on each host and compare `sha256sum` with the signed release manifest. On a fresh Linux host with systemd, run as administrator

```bash
sudo useradd --system --create-home --home-dir /var/lib/example-chain --shell /usr/sbin/nologin examplechain
sudo install -d -o examplechain -g examplechain -m 0700 /var/lib/example-chain
sudo -u examplechain /usr/local/bin/upow-cli init --data-dir /var/lib/example-chain/chain --owner-index
```

Run initialization once per new host. For a foreground rehearsal as that account use the corresponding command on each machine, never all three on one machine with the same directory.

```bash
DATA=/var/lib/example-chain/chain
# A
upow-cli node run --data-dir "$DATA" --archive --listen 10.77.0.11:4101 --api 127.0.0.1:4201
# B
upow-cli node run --data-dir "$DATA" --archive --listen 10.77.0.12:4101 --api 127.0.0.1:4201 --peer 10.77.0.11:4101
# C
upow-cli node run --data-dir "$DATA" --prune-horizon 512 --listen 10.77.0.13:4101 --api 127.0.0.1:4201 --peer 10.77.0.11:4101 --peer 10.77.0.12:4101
```

Check `upow-cli node status --api 127.0.0.1:4201` on each host. Compare tip IDs at equal heights, cumulative work and peers. Initial peers are explicit numeric addresses. Do not assume public discovery. A pruned client validates history before discarding old bodies. It cannot reconstruct an archive from its retained window.

## 5. Produce and check the first blocks

Keep the wallet on a trusted workstation. Follow [client operations](OPERATOR.md) to create and back up an encrypted wallet for your fork. Copy only its public payout address to the miner. Perform the next steps on A as the service account in its private directory. Use separate credentials for work and session control. Create them once on a fresh host.

```bash
cd /var/lib/example-chain
umask 077
set -C
openssl rand -hex 32 > node.token
openssl rand -hex 32 > control.token
```

For the mining rehearsal start A with the additional flags `--miner-ipc /var/lib/example-chain/node.sock --miner-ipc-token-file /var/lib/example-chain/node.token` on the node command. Use one node process per data directory. After the node is ready, run the following in a separate shell as the same user.

```bash
D=/var/lib/example-chain
upow-cli miner run --node-ipc "$D/node.sock" --node-ipc-token-file "$D/node.token" \
  --control-ipc "$D/control.sock" --control-ipc-token-file "$D/control.token" \
  --mode single-scratch --cpu-duty 50
```

This starts the miner idle. In a third Bash shell as the same account run

```bash
D=/var/lib/example-chain
CTRL=(--control-ipc "$D/control.sock" --control-ipc-token-file "$D/control.token")
read -rp 'Fork payout address: ' ADDRESS
upow-cli miner start "${CTRL[@]}" --payout-address "$ADDRESS"
upow-cli miner status "${CTRL[@]}"
# End the mining session after the rehearsal
upow-cli miner stop "${CTRL[@]}"
```

Confirm a reward on A, B and C. A coinbase created at height h becomes eligible at h + 100. Send a small transfer to a second backed-up wallet, inspect pending status, mine a confirmation and check the recipient, fee and burn separately. Verify the same transaction ID on both archives. Test a miner pause, peer loss, reconnection and fresh sync from B with A offline. With zero mining, valid transactions can remain pending indefinitely.

## 6. Keep validators running

After a foreground trial and a clean shutdown, install a unit such as `/etc/systemd/system/example-chain.service` on B. Adapt listen address and peers on each host. Do not run a parallel foreground instance. This unit runs only the validator.

```ini
[Unit]
Description=Example chain private archive
Wants=network-online.target
After=network-online.target

[Service]
User=examplechain
Group=examplechain
WorkingDirectory=/var/lib/example-chain
ExecStart=/usr/local/bin/upow-cli node run --data-dir /var/lib/example-chain/chain --archive --listen 10.77.0.12:4101 --api 127.0.0.1:4201 --peer 10.77.0.11:4101
Restart=on-failure
RestartSec=10
KillSignal=SIGINT
TimeoutStopSec=120
UMask=0077
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=true
ReadWritePaths=/var/lib/example-chain

[Install]
WantedBy=multi-user.target
```

```bash
sudo systemctl daemon-reload
sudo systemctl enable --now example-chain
sudo systemctl status example-chain
sudo journalctl -u example-chain -n 100 --no-pager
upow-cli node status --api 127.0.0.1:4201
```

Wait for the overlay interface to exist. Confirm restart recovery, journal rotation and free space. For the explorer use a dedicated archive, bind HTTP privately and match the API port expected by the explorer (upstream defaults to 42881). Expose only reviewed read-only routes through a TLS reverse proxy. Keep wallet and work gateways separate. Never proxy a control interface to the Internet.

## 7. Release and recover

- Record per-host heights, block IDs, work, peer diversity, median and p95 block intervals, reorg depth, mempool age, validation queues, RSS, disk growth and backup age. Investigate persistent conflicting tips, disappearing peers, low disk headroom and sustained delays. A single explorer is one observer.
- Take consistent SQLite online backups or copy a cleanly closed database with its required files. Never copy just a live main file while WAL is active. Test restore into a separate directory, verify the tip, and rehearse catch-up from the second archive. Keep wallet recovery materials offline.
- Before tagging, run the full locked test suite, dependency review, cross-platform builds, clean installs and a private multi-host soak. Check the complete staged tree and Git history for credentials, user paths and device identifiers. Publish signed checksums, network manifest, source tag, installation instructions, known limitations and security contact. Review the repository visibility before pushing.
- Roll out a compatible release to one observer first. Compare tips and restart behavior before proceeding. Roll back binaries only with a compatible schema and consensus profile. Otherwise restore a verified compatible backup and replay. Never silently reset genesis or erase user wallets.
- A public launch requires separate work on discovery, independent bootstrap operators, untrusted-peer resource limits, provider trust, upgrade coordination and incident handling. The private example does not enable public networking. Stopping one seed or explorer cannot stop independent miners and validators.
