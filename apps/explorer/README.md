# U-PoW website and read-only explorer

The landing page at `/` explains the protocol. The mining calculator at `/#algorithm` runs local arithmetic on hypothetical rates. It never mines or asks for a wallet key. The era slider uses integer atomic units. The latest height and source refresh every 15 seconds.

The separate [browser miner](../web-miner/README.md) is mounted at `/mine/` by the private reverse proxy. The explorer server on its own does not supply work. A mining session requires explicit permission on the dedicated page. The optional wallet generator delivers an encrypted local file and imposes a three-per-profile rolling 24-hour UI limit.

## Start privately

From the repository root run

```bash
python -m pip install -r apps/explorer/requirements.txt
python -u apps/explorer/server.py --pilot-db PATH_TO_ARCHIVE --port 48800
```

Open `http://127.0.0.1:48800/`. The Windows default archive is `%LOCALAPPDATA%\upow-pilot-881\chain\chain.db`. The local API defaults to `127.0.0.1:42881`. Supply `--desktop-db` only when you also need a separate desktop observer. For private HTTPS use [Tailscale Serve](https://tailscale.com/docs/how-to/set-up-https-certificates) with the loopback origin and review existing mappings before changing them.

## Explore

- `/explorer` shows blocks, estimated work rate and supply. Search by height, block ID, transaction ID or address. Use `/explorer?q=106` for a direct link.
- `/addresses` ranks addresses seen on the active chain, including previously funded addresses with zero balance. A newly generated address with no chain activity is invisible.
- `/mempool` lists transactions observed by the selected live node. Pending transactions have zero confirmations. Peer mempools can differ. The bounded event history can be incomplete.
- `/whitepaper.pdf` and `/legal` provide protocol and privacy information.

The server opens SQLite read-only and indexes the active branch in memory. A reorganization can remove previously confirmed records. An archive may remain readable while the node is offline. Check the source before interpreting peer or mempool data. A missing body cannot be recovered from a header alone.

Network hash rate is estimated from cumulative work over elapsed block time. A miner's own rate measures local attempts. Gross issuance less burns includes immature rewards. Amounts travel as integer uni. Never send a private key, recovery phrase, node token or work grant to this site.

Run `python -B scripts/test-explorer-phase891.py --source-db PATH_TO_ARCHIVE` against a test archive to exercise history, filters, WebSocket origin checks and server-sent events.
