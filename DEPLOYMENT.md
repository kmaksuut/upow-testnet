# UPOW-TESTNET-1 deployment

Read [OPERATOR.md](OPERATOR.md) before starting. This is a proposed topology. It does not allocate infrastructure or publish a network.

## Start with two independent archives

Use a dedicated unprivileged service account on each host. Start with a modern x86-64 VM, 4–8 vCPUs, 8–16 GiB RAM, SSD storage and metered usage alerts. Size disk and outbound transfer using measured traffic. Choose separate providers or failure domains, sites and operator credentials. A shared network, VM or laptop is not an independent second seed.

A possible first trial host is a [Hetzner CX43](https://www.hetzner.com/cloud/cost-optimized/) with 160 GB disk, subject to availability and provider approval. [Hetzner terms](https://www.hetzner.com/legal/cloud-server/) prohibit applications used for mining. Confirm validation-only operation with the provider before ordering. Never run mining, work leasing, pool services or mining benchmarks there. Use your own equipment for mining. A lower-cost CX33 has less disk headroom. These are trial sizes, not long-term archive guarantees.

At 8 MiB every 120 seconds, 720 full blocks consume 5.625 GiB of raw block bodies per day. A 160 GB disk holds under 27 days at that rate even before OS, indexes, live state, logs and reserves. Measure disk, write latency, traffic per peer and time to exhaustion. Add capacity before the reserve is consumed. Do not prune every archive.

## Inbound policy

Use a default-deny policy at the host and provider. Apply the policy to IPv4 and IPv6. Preserve a working management session and console recovery path before editing SSH rules.

| TCP port | Scope | Purpose |
| --- | --- | --- |
| 22 | Management VPN or fixed operator addresses | SSH with keys, no public password login |
| 14101 | Known peers first, Internet after sign-off | Testnet binary P2P, no HTTP proxy |
| 14201 | 127.0.0.1 only | Operator HTTP API, explicitly enabled |
| 443 | Separate web host if deployed | HTTPS, WebSocket upgrade and SSE |
| 80 | Optional web host | HTTP redirect or HTTP certificate challenge |
| 4101, 4201, 42881 | Closed on public hosts | Private devnet and pilot services |
| 48800, 48807, 48809, 8444 | Closed on public hosts | Private explorer, gateway, miner and overlay proxy |

Allow required outbound peer traffic, DNS, time synchronization and system updates. Do not publish private miner IPC, the database, raw node API or gateway. A peer address is a numeric IP and TCP port. Use independent DNS names for discovery documentation and resolve verified addresses when configuring the CLI.

## Validator startup

Build the testnet CLI using the guide. Validate its network identity and release digest on a trusted machine. Stage a read-only executable at `/opt/upow/upow-cli`. Linux commands below are deployment examples pending a separate host rehearsal. Use a non-root `upow` account with exclusive write access to `/var/lib/upow`. No wallet or spending keys are needed for a validator.

```sh
/opt/upow/upow-cli network
/opt/upow/upow-cli node run --data-dir /var/lib/upow/testnet-1 --archive --listen 0.0.0.0:14101 --api 127.0.0.1:14201
```

On B append `--peer A_IP:14101` to the command, replacing the placeholder. Configure A to reconnect to B on its next controlled restart. Repeat the peer flag for additional independent archives. The first node can start at genesis on its own. No blocks appear until an external miner contributes work.

For a persistent Linux service use a reviewed systemd unit such as

```ini
[Unit]
Description=U-PoW testnet archive
After=network-online.target
Wants=network-online.target

[Service]
User=upow
Group=upow
StateDirectory=upow
WorkingDirectory=/var/lib/upow
ExecStart=/opt/upow/upow-cli node run --data-dir /var/lib/upow/testnet-1 --archive --listen 0.0.0.0:14101 --api 127.0.0.1:14201
Restart=on-failure
RestartSec=10
KillSignal=SIGINT
TimeoutStopSec=120
UMask=0077
NoNewPrivileges=yes
PrivateTmp=yes
ProtectSystem=strict
ProtectHome=yes

[Install]
WantedBy=multi-user.target
```

Add verified peers to `ExecStart` as appropriate. Save as `/etc/systemd/system/upow-testnet.service`. After checking the unit and firewall, use `systemctl daemon-reload` and `systemctl enable --now upow-testnet`. Inspect `journalctl -u upow-testnet`. Limit log retention and redact credentials, IP addresses and wallet details from shared reports.

## API map

The default example does not configure a write token. Use `--bearer-token-file` only when local write access is required. Do not enable unauthenticated submission. Use separate service credentials and store tokens outside the checkout.

| Local route | Purpose |
| --- | --- |
| GET `/healthz`, `/readyz` | Process health and readiness |
| GET `/v1/status`, `/v1/chain/tip` | Peer view and active chain |
| GET `/v1/headers/{height_or_id}` | Header by height or ID |
| GET `/v1/blocks/recent`, `/v1/blocks/{id}` | Recent blocks and metadata |
| GET `/v1/blocks/{id}/detail`, `/v1/blocks/{id}/raw` | Decoded details or retained bytes |
| GET `/v1/tx/{txid}/status` | Local transaction state |
| GET `/v1/utxo/{txid}/{vout}` | Specific unspent output |
| GET `/v1/owners/{owner}/utxos`, `/v1/owners/{owner}/activity` | Owner-index queries where supported |
| GET `/v1/mempool/status`, `/v1/mempool/txs` | Local pending transactions |
| GET `/v1/storage/status`, `/v1/events` | Storage and events |
| POST `/v1/tx/submit` | Local authorized transaction relay |
| POST `/v1/peers/connect`, `/v1/storage/prune` | Administrative actions. Never expose these through a proxy |

From the server use `curl --fail http://127.0.0.1:14201/v1/status`. Compare tip ID and work between independent nodes. A working health endpoint alone does not demonstrate synchronization.

Private explorer routes are `/api/dashboard`, `/api/blocks`, `/api/search`, `/api/addresses` and `/api/mempool`. Live updates use `/api/live` (WebSocket) or `/api/events` (SSE). Default clients target devnet. Use [separate testnet builds](TESTNET-CLIENTS.md) for rehearsals. A public frontend requires explicit testnet identity and address support, a separate read-only adapter, origin checks, rate limits, request timeouts and connection budgets. Never reverse-proxy the whole node API.

## Launch gates

1. Verify signed release artifacts, reproducible network identity and two clean archive databases.
2. Rehearse distinct WAN paths, seed failure, restart, resync, reorg and recovery. Confirm the remaining peers keep exchanging blocks with a miner online.
3. Compare independent tip IDs, state fingerprints, transaction propagation and first confirmations. Record p50/p95 latency, orphan rates, block sizes, memory, disk growth and bandwidth.
4. Alert on disconnected peers, a stalled tip over multiple target intervals, repeated rejects, disk reserve, time drift and divergent tips. Investigate before opening discovery.
5. Publish verified peer addresses, release checksums, support and incident contacts only after operator approval. Keep the private pilot separate.
