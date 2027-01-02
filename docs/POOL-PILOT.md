# Private pool pilot

This is a single-operator test service on UPOW-TESTNET-2 with a local rolling share ledger. Anyone with a node can operate an independent instance. Mini and Standard are client profiles for the same operator. The [separate sharechain experiment](SHARECHAIN-LAB.md) cannot send blocks or control rewards. No third-party operator has been enrolled. The official listing reserves a name without advertising a working endpoint.

## Operator

Build the candidate with `cargo build --locked --release -p upow-cli`. Use a new, access-controlled directory, a test payout address and a separately provisioned testnet peer. Replace all placeholders. The example connects to a peer on the same machine. Bind the pool to a specific private address for other authorized pilot devices and restrict access to the pilot group. Keep node administration local.

```sh
upow-cli pool run --closed-pilot --data-dir ./pilot-pool --stratum-listen 127.0.0.1:3333 --listen 127.0.0.1:14112 --peer 127.0.0.1:14102 --payout-address <testnet-address> --target-share-secs 30 --window-work 120000000 --min-payout-atomic 0
```

Confirm the correct genesis, synchronized tip and peer state independently before accepting workers. Record the `POOL_ID` through an authenticated channel. Stop the process before taking a consistent backup of the entire directory. Restore `pool-identity-v2.json` and `p2pool-state-v1.json` from the same checkpoint and verify the previously approved ID. Never share the identity file or serve this directory over HTTP. Stop intake if persistence fails. A listener or fresh metric alone cannot establish payment readiness.

## Miner

```sh
upow-cli miner pool --closed-pilot --server 127.0.0.1:3333 --pool-id <64-hex-id> --pool-fallback <operator-testnet-address> --payout-address <testnet-address> --worker-profile standard --worker pc-01 --threads 1 --cpu-duty 25
```

Verify the operator key and empty-window payout address separately. The CLI requires both before dialing and refuses a mismatched subscription, even if the key is correct. The fallback is the operator's address supplied to pool run. Your payout address belongs to your own wallet. After the first accepted share, later jobs use the current contribution window.

Desktop and Direct Android first connect to the pinned operator. The review shows the full testnet address reported for the first empty-window reward. Check it against an independent operator statement and approve only if you agree. The request expires in 60 seconds. Stop cancels the connection or review. The review identifier is local, single-use and scoped to this connection. No worker scratch memory is allocated before approval. An optional reconnection on charging still needs fresh approval. A connected session may therefore be idle. Unacknowledged shares are awaiting a correlated response and must not be counted as accepted.

A pin and a matching declaration do not prove that every job pays as advertised. A pool receives your payout address and can observe connection metadata. It never needs a wallet passphrase. Use a private network for all pilot traffic. A pool can misrepresent work or payouts. Check actual confirmed rewards independently.

- Desktop offers Solo and Pool in Miner. Stop one before starting the other. The pool client uses one 128 MiB scratch area per worker. Begin with a single thread. Start is always explicit.
- Direct Android offers Pool only. Build with the reviewed Gradle properties `-PupowPoolAddress=<private-ip:port> -PupowPoolPin=<64-lowercase-hex>` to provision Official. Missing values leave Official unavailable. Custom targets require a private address and separate pin. Neither mode falls back to solo. The Play Store build disables device mining.
- The share target interval is distinct from the chain's 120-second target. Accepted shares measure work in a rolling window. A share is neither a confirmed transfer nor a payable balance. A winning template pays its existing recipients directly. Initial templates may pay only the fallback owner while the window is empty. A newly accepted share can affect future templates. Positive payout thresholds and deferred custodial credits are disabled. The earliest spend height for a coinbase at H is H + 100 subject to canonical-chain validation. Blocks can be orphaned.
- Independent payout reconciliation, recovery after crashes, long partitions, duplicate credit protection across operators and the distributed sharechain still require evidence before opening. Do not describe this build as a guaranteed income source.

## Explorer

Set `UPOW_POOL_DIRECTORY` to a moderator-owned JSON file. Omit it to show the unprovisioned official listing only. For a provisioned directory replace placeholders with separately reviewed IDs. The example is illustrative and must not be deployed as supplied.

```json
{
  "official_pin": "<official-64-hex>",
  "official_review": {
    "state": "reviewed",
    "approved_by": ["reviewer-one", "reviewer-two"],
    "evidence": "private-record-id",
    "expires_at": 0
  },
  "pools": [
    {
      "slug": "lab",
      "name": "Example lab",
      "pin": "<different-64-hex>",
      "trust": "unverified",
      "method": "Direct PPLNS",
      "minimum_atomic": "0",
      "profiles": ["Mini", "Standard"],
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

## Enrollment and migration

1. Confirm the chain, genesis, current tip and peer readiness through two operators. The CLI uses a numeric private IPv4 or loopback listener. Use numeric loopback IPv4 for the smoke test. Do not rely on DNS, public IPv6, a web URL or interoperability with other Stratum implementations. The example ports are separate. Never forward the optional loopback admin API.
2. Start behind a closed firewall with no worker intake. Record the fallback address and verify its owner bytes, network, identifier, endpoint, stale policy, profile, budget and fees with every miner before admission. A first winning job in an empty window pays **only the operator-supplied fallback**. A later template reflects newly accepted work. There is no positive threshold, deferred balance or guaranteed payout. A stale or duplicate proof earns no new credit. Fee is 0% on the pilot implementation.
3. Require version 3 on both ends. Mini starts easy and targets 45 seconds. Standard targets 15 to 30 seconds, default 30. Switch with explicit stop and start. Desktop builds can use VITE_UPOW_POOL_ADDRESS and VITE_UPOW_POOL_PIN. A directory badge cannot supply either value. Do not enable an endpoint without independent pin confirmation.
4. An operator can run without a directory listing. Check pool-public.json every 15 seconds, validate the chain and compare the first canonical coinbase with the frozen template. Quarantine if payout, height or identity differs. A new transaction can trigger a same-tip work refresh without instantly invalidating all existing work. A new chain tip invalidates old jobs.
5. Drain by blocking new worker connections, stopping miners, waiting for receipts and stopping the CLI with Ctrl+C. Take an offline copy of the entire directory, including the identity, state, node DB and journals. Keep a protected digest and last sequence separately. Restore into isolation, check pin and sequence, compare beneficiaries and tip, then reconnect privately. Never initialize over missing state. A checksum cannot detect rollback of the entire directory.
6. The state file retains its original filename with a v2 payload. Legacy data must pass network, identity, policy and work validation with no outstanding carried credit. Keep the original snapshot. Never downgrade a v2 ledger or replace newer accepted work with an old snapshot. If writes occurred after the backup, reconcile before restarting. Rehearse lost acknowledgments and interrupted restores independently. For key rotation freeze intake and reconcile the old pool before opening a separate identity. Revoke the old listing and require explicit client re-pinning. No silent rollover.

## Payout window and limits

The operator sets a work budget in expected attempts before startup. The candidate defaults to 120,000,000, or 2,160 records, whichever fills first. The oldest share may be partially weighted. Changing policy on restart is rejected. The 256 distinct owner limit includes retained beneficiaries and active reservations. At capacity a new owner must wait or choose another independent operator. Do not distribute a single identifier across coordinators.

Amounts use integer atomic units (100,000,000 per UPOW). The block budget reserves coinbase space before transaction selection. Divide subsidy plus actual selected fees once, paying whole units then the largest fractional remainders, breaking ties in ascending owner order. A burn is excluded. Reconcile against canonical transaction and output positions before showing any balance. A reward at height H can be used in a valid candidate at H + 100. A reorg may invalidate it.

## Moderator workflow

Email opens an application. Keep domain and endpoint proof, payout and operator checks, test results, conflicts, incident contact, reviewers, appeal and decision history in access-controlled storage. A grant needs a reviewed record with a private evidence reference and future Unix expiry. The example deliberately expires at zero. Omit both official fields until two distinct reviewers authorize the official identity. A third-party verified row uses its own review object and at least one reviewer. Expired third-party verification loses its badge. Official approval failure closes the directory. Set the review state to pending, suspended or revoked to suppress an entry. An unavailable mailbox disables applications.

Validate the proposed JSON in an isolated instance, compare public output and test both routes. Require independent review of the actual file change. Reviewer names in JSON cannot authenticate the reviewers. Replace the moderator file atomically with a restricted owner and retain its prior approved version privately. Roll back only if the prior record is still approved, current and unrevoked. Remove old samples on rotation, quarantine disputed identities and handle appeals through a different reviewer. Commercial badges have no protocol authority.

The explorer samples on request. It keeps at most 240 recent observations per source for up to one hour in the displayed series, with 128 in-memory keys. Restarts and idle periods leave gaps. A repeated timestamp cannot extend freshness. The browser shows the last twelve available records. Sources are operator statements. They do not authorize transfers or establish block ownership.
