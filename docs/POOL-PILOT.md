# Private pool pilot

This is a single-operator test service on UPOW-TESTNET-2 with a local rolling share ledger. Anyone with a node can operate an independent instance. The pilot does not implement a peer-replicated sharechain or public P2Pool Mini. No third-party operator has been enrolled. The official listing reserves a name without advertising a working endpoint.

## Operator

Build the candidate with `cargo build --locked --release -p upow-cli`. Use a new, access-controlled directory, a test payout address and a separately provisioned testnet peer. Replace all placeholders. The example connects to a peer on the same machine. Bind the pool to a specific private address for other authorized pilot devices and restrict access to the pilot group. Keep node administration local.

```sh
upow-cli pool run --closed-pilot --data-dir ./pilot-pool --stratum-listen 127.0.0.1:3333 --listen 127.0.0.1:14112 --peer 127.0.0.1:14102 --payout-address <testnet-address> --target-share-secs 30 --min-payout-atomic 0
```

Confirm the correct genesis, synchronized tip and peer state independently before accepting workers. Record the `POOL_ID` through an authenticated channel. Stop the process before taking a consistent backup of the entire directory. Restore `pool-identity-v2.json` and `p2pool-state-v1.json` from the same checkpoint and verify the previously approved ID. Never share the identity file or serve this directory over HTTP. Stop intake if persistence fails. A listener or fresh metric alone cannot establish payment readiness.

## Miner

```sh
upow-cli miner pool --closed-pilot --server 127.0.0.1:3333 --pool-id <64-hex-id> --payout-address <testnet-address> --worker pc-01 --threads 1 --cpu-duty 25
```

Verify the operator key separately. A pool receives your payout address and can observe connection metadata. It never needs a wallet passphrase. Use a private network for all pilot traffic. A pool can misrepresent work or payouts. Check actual confirmed rewards independently.

- Desktop offers Solo and Pool in Miner. Stop one before starting the other. The pool client uses one 128 MiB scratch area per worker. Begin with a single thread. Start is always explicit.
- Direct Android offers Pool only. Build with the reviewed Gradle properties `-PupowPoolAddress=<private-ip:port> -PupowPoolPin=<64-lowercase-hex>` to provision Official. Missing values leave Official unavailable. Custom targets require a private address and separate pin. Neither mode falls back to solo. The Play Store build disables device mining.
- The share target interval is distinct from the chain's 120-second target. Accepted shares measure work in a rolling window. A share is neither a confirmed transfer nor a payable balance. A winning template pays its existing recipients directly. Initial templates may pay only the fallback owner while the window is empty. A newly accepted share can affect future templates. Positive payout thresholds and deferred custodial credits are disabled. The earliest spend height for a coinbase at H is H + 100 subject to canonical-chain validation. Blocks can be orphaned.
- Independent payout reconciliation, recovery after crashes, long partitions, duplicate credit protection across operators and the distributed sharechain still require evidence before opening. Do not describe this build as a guaranteed income source.

## Explorer

Set `UPOW_POOL_DIRECTORY` to a moderator-owned JSON file. Omit it to show the unprovisioned official listing only. For a provisioned directory replace placeholders with separately reviewed IDs. The example is illustrative and must not be deployed as supplied.

```json
{
  "official_pin": "<official-64-hex>",
  "pools": [
    {
      "slug": "lab",
      "name": "Example lab",
      "pin": "<different-64-hex>",
      "trust": "unverified",
      "fee_bps": 0,
      "badges": [],
      "suspended": false
    }
  ]
}
```

Set `UPOW_POOL_CONTACT` to a monitored application mailbox. Require a contact and operator-control check, independent ID verification, test payments and incident contact review before manually switching to `verified`. Record reviewer, date, evidence and the next review privately. Only the reserved listing can be official. Optional `sponsor` and `supporter` labels never grant verification. Suspend on unresolved key change or disputed ownership.

Every 15 seconds the service replaces `pool-public.json`. Provision a trusted collector to atomically copy only this file to a separate read-only explorer directory specified by `UPOW_POOL_SAMPLES` as `upow.json` or `<slug>.json`. Never give operators write access to that directory. The sample ID checks consistency. It does not authenticate a file, so independently authenticate the transfer and protect its source.

Read `GET /api/pools` and `GET /api/pools/{slug}` for the directory and detail views. The list contains aggregates. The detail route also shows ranked accepted and rejected share counts per active session without worker labels, IPs, addresses or session IDs. A small private group may still infer participation. Disclose this before onboarding and restrict access during the pilot. Missing or invalid observations are unavailable. Observations older than 60 seconds are stale. Never equate candidates with canonical blocks or connected sessions with unique individuals. No public device identities, private worker logs or balances are published.
