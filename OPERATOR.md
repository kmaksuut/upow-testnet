# UPOW-TESTNET-1 · L1 operator guide

This is an isolated release candidate for validators, wallets and solo miners. The default build stays on the private pilot. No public seed addresses or launch time are assigned here. Test units have no monetary value. Never send real assets, use production keys or import a pilot database.

See the [deployment guide](DEPLOYMENT.md) for host sizing, firewall rules, service configuration and the API reference.

## Check the executable

Build from the repository root. Keep the output directory separate, including when building the pilot later.

```sh
cargo build --locked --release -p upow-cli --features public-testnet --target-dir target/public-testnet
target/public-testnet/release/upow-cli network
```

Append `.exe` on Windows. The examples below use `upow-cli` for that specific executable. Verify all four identifiers before creating a wallet or accepting peers.

| Field | Expected value |
| --- | --- |
| Name | `UPOW-TESTNET-1` |
| Chain ID | `7a49eb71fab842291c5837d8f100022afeaf95c2b26644cfa00dd6d36f6f8076` |
| Genesis ID | `d48d1a5e73d671009dd206c7237cc355582e2ef2b159530dce37073689d82e01a8808540b3a8f9af0400cb01872ca2d6` |
| Address prefix | `utn1` |
| Wire magic | `UPT1` |
| P2P default | `127.0.0.1:14101` |
| Genesis timestamp | 1798416000, 2026-12-28 00:00 UTC |

The genesis timestamp is a fixed ASERT anchor. A long delay before launch can bias early block intervals. Rehearse current-time boot with realistic hash power before releasing binaries. Any change to genesis requires fresh identifiers, vectors and clean databases. Do not carry rehearsal blocks or balances into a public launch.

## Wallet and node

1. Create a new private directory for each node. Store wallet backups and API tokens outside the repository and web roots.
2. Create an encrypted wallet with `upow-cli wallet new --wallet-file testnet-wallet.json`. Use private stdin or a protected passphrase file. Console stdin may echo. Never supply a passphrase as a command argument. Record the full address and verify recovery separately.
3. Create a token file with at least 32 random bytes encoded as hex using an OS cryptographic random generator. Restrict access to your account. Omit the bearer flag for a read-only submission policy.
4. Start a validator using the following example. Supply one or more independently operated bootstrap endpoints with `--peer IP:PORT`. Without them the example stays isolated.

```sh
upow-cli node run --data-dir testnet-node --listen 127.0.0.1:14101 --api 127.0.0.1:14201 --prune-horizon 512 --bearer-token-file api.token
upow-cli node status --api 127.0.0.1:14201
upow-cli wallet balance --wallet-file testnet-wallet.json --api 127.0.0.1:14201
```

Run status and wallet commands in a separate terminal. For a seed, replace the pruning flag with `--archive`. Only a reviewed seed host should bind its P2P listener to a reachable interface. Keep the HTTP API, miner IPC and credentials private. Do not port-forward the API. Check peer count, confirmed tip ID, genesis and independent agreement before accepting a balance. A lone validator produces no blocks.

## Solo mining with the local validator

The following PowerShell example uses a fresh directory and a loopback API. Replace the placeholder peer with a reachable, independently verified testnet archive. Omit the peer flag only for a deliberate isolated rehearsal. The current Windows IPC transport requires the historical upow-devnet prefix. Use unique testnet suffixes and three different secrets. The pipe label does not select the network.

Generate three independent credentials once in a private directory using PowerShell 7. Never reuse these files across installations.

```powershell
foreach ($name in 'api.token','node.token','control.token') {
    $token = [Convert]::ToHexString([Security.Cryptography.RandomNumberGenerator]::GetBytes(32))
    $stream = [IO.File]::Open([IO.Path]::GetFullPath($name), 'CreateNew', 'Write', 'None')
    try { $stream.Write([Text.Encoding]::ASCII.GetBytes($token)) } finally { $stream.Dispose() }
}
```

Run the following commands in three separate terminals in that directory, using the same executable. Replace ADDRESS with your own full utn1 address. Use a second, distinct --peer endpoint when possible.

```powershell
upow-cli node run --data-dir testnet-node --listen 127.0.0.1:14101 --api 127.0.0.1:14201 --prune-horizon 512 --bearer-token-file api.token --miner-ipc \\.\pipe\upow-devnet-t1-node --miner-ipc-token-file node.token --peer IP:PORT
```

```powershell
upow-cli miner run --node-ipc \\.\pipe\upow-devnet-t1-node --node-ipc-token-file node.token --control-ipc \\.\pipe\upow-devnet-t1-control --control-ipc-token-file control.token
```

```powershell
upow-cli miner start --control-ipc \\.\pipe\upow-devnet-t1-control --control-ipc-token-file control.token --payout-address ADDRESS --mode single --cpu-duty 50
upow-cli miner status --control-ipc \\.\pipe\upow-devnet-t1-control --control-ipc-token-file control.token
```

Stop mining with `upow-cli miner stop --control-ipc \\.\pipe\upow-devnet-t1-control --control-ipc-token-file control.token`. The validator remains online. To use automatic local workers, use `--mode multi --threads auto` instead of `--mode single`. Check `miner workers` and available memory first.

## Transfer

Replace the recipient with a complete verified testnet address. Review recipient, send amount, fee, burn and change in the plan before signing. Use a new output path for each command.

```sh
upow-cli wallet prepare-transfer --wallet-file testnet-wallet.json --api 127.0.0.1:14201 --to RECIPIENT --amount 1 --fee 0.00000001 --burn 0 --out-plan plan.json
upow-cli wallet sign --wallet-file testnet-wallet.json --plan plan.json --out-signed signed.json
upow-cli wallet submit --api 127.0.0.1:14201 --signed signed.json --bearer-token-file api.token
```

The default fee is 1 uni. If the selected inputs cause the wallet to report a higher minimum, prepare a new plan with that explicit amount. The signer does not silently increase a bid. Query `GET /v1/tx/TXID/status` on the local API. Pending means no inclusion yet. Compare confirmation block IDs across independent nodes. Higher fees cannot guarantee arrival time.

## Rules and controls

- No genesis reward or reserved allocation. The subsidy is 1,000, 500, 250 and 125 UPOW for four eras of 525,960 blocks, then 100 UPOW from height 2,103,841. The permanent rate adds 26,298,000 UPOW per 365.25-day target year. Coinbase matures after 100 blocks.
- Ledger accounting uses 100,000,000 uni per UPOW. The economic schedule has no terminal era. The reference calculator uses u128. Persistent signed 64-bit counters require a versioned upgrade before reaching their representational limit. Validators fail closed on overflow.
- Every normal transaction owes `ceil(framed_bytes / 4096)` uni including witness and both length prefixes. The maximum 524,288-byte frame requires 128 uni. Coinbase is exempt. Fees go to the miner, burns are optional and cannot satisfy the fee. The block limit remains 8 MiB and the target interval 120 seconds.
- Mempool ordering uses miner fee per byte. The standard peer windows permit 64, 128 or 256 attempts per ten seconds by resource profile. The relay also tracks at most 256 peer identities per window, an aggregate 8 MiB charged byte budget with a 4 KiB minimum per attempt, and 2,048 signature units per ten seconds. These are local admission limits. They never authorize rejection of a valid block. Local authenticated submission and internal reorg replay do not consume the P2P budget. Do not expose a public relay through the local API.
- A failed capacity bid cannot partially evict existing entries. Rate limits reduce resource use, but cannot guarantee availability or stop all low-cost UTXO growth. Monitor rejected entries, relay backlog, CPU, disk and peer diversity. Rehearse sustained peak traffic before launch.
- Multisig, height locks and HTLC spending conditions are L1 primitives. Revocation witnesses for experimental channels are disabled. Opaque output commitments cannot reveal every spending policy. Never fund a channel descriptor. Cross-chain swaps, Lightning routing, watchtower operation and pool commands are outside this release. Use `payments demo` only with its synthetic keys.
- The installed pilot desktop, phone, web worker and explorer remain separate. Check their exact network identity before use. The public candidate is CLI-first.

## Verify before release

```sh
cargo test --release --locked -p upow-cli --features public-testnet --target-dir target/public-testnet --test public_l1
python scripts/test-public-l1.py target/public-testnet/release/upow-cli --transfer
```

The Python rehearsal uses temporary wallets, credentials, ports and separate data directories. It starts and stops only its own processes. Use `--pilot-cli PATH` to exercise database isolation. The longer transfer run creates mature rewards, tests unsigned planning and authenticated submission, observes propagation through five local validators and uses an opt-in solo miner. No existing pilot credentials or balances are needed.

Before releasing outside loopback, assign independent archive seeds, verify multiple WAN paths, test disconnection, restart and reorg recovery, review sustained relay load, publish verified checksums and document the incident contact. Keep the API private. On disagreement, suspend hosted submission, preserve logs and compare validated blocks before coordinating a release. No operator can halt all independently operated nodes.
