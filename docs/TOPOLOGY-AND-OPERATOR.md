# U-PoW Testnet Topology and Independent Operator Guide

## Network Topology (UPOW-TESTNET-2)

```mermaid
flowchart LR
    subgraph Public["Public Read / Work / Signed Tx Surface (TLS)"]
        WEB["Browser / Explorer / Web Miner"]
        MOB["Android Wallet & Solo Miner"]
        SOLO["upow-solo CLI"]
    end

    subgraph Edge["Gateway Tier (Reverse Proxy + Router)"]
        TLS["TLS Proxy (Caddy)"]
        RTR["Health-Aware Router (127.0.0.1:48808)"]
        GW1["Gateway #1 (upow-gateway)"]
        GW2["Gateway #2 (Independent Host)"]
    end

    subgraph Nodes["Validator Tier (PQ TLS 1.3 · SecP384r1MLKEM1024 + mutual ML-DSA-87)"]
        N1["Validator Node #1 (Archive)"]
        N2["Validator Node #2 (Archive)"]
        N3["Validator Node #3 (Pruned)"]
    end

    subgraph Local["Local Operator / Desktop IPC (Loopback Only)"]
        DESK["U-PoW Desktop"]
        IPC["Authenticated IPC (node-miner-v1)"]
        API["Loopback HTTP API (127.0.0.1:14202)"]
    end

    WEB -->|"HTTPS GET + same-origin /api/browser-work/*"| TLS
    MOB -->|"HTTPS GET /api/status, /api/wallet/* & POST /api/tx/submit-signed, /api/work/*"| TLS
    SOLO -->|"HTTPS POST /api/work/* (sticky issuer)"| TLS
    TLS --> RTR
    RTR -->|"Health-ranked GET / never auto-replay POST"| GW1
    RTR -.->|"Independent provider failover"| GW2
    GW1 -->|"Loopback API + IPC"| N1
    GW2 -->|"Loopback API + IPC"| N2
    N1 <-->|"P2P TCP (PQ TLS 1.3, UPT2 magic)"| N2
    N2 <-->|"P2P TCP (PQ TLS 1.3, UPT2 magic)"| N3
    N1 <-->|"P2P TCP (PQ TLS 1.3, UPT2 magic)"| N3
    DESK -->|"Loopback Bearer"| API
    API --> N1
    IPC --> N1
```

## Surface Separation Table

| Surface | Transport | Auth | Exposure | Notes |
|---|---|---|---|---|
| Validator P2P | TCP (`UPT2` magic, PQ TLS 1.3 `SecP384r1MLKEM1024` + `TLS13_AES_256_GCM_SHA384`) | Mutual RFC 7250 `ML-DSA-87` RPK (`peer-identity-v2.json`) | Public or overlay | ALPN binds version, service, chain ID, genesis ID; zero early data/resumption. |
| Read-only HTTPS | TLS 1.3 preferred / 1.2 min (`/api/status` on Explorer `:48800`, `/api/v1/gateway-status` & `/api/wallet/*` on Gateway `:48808`) | Public edge or read token | Public via reverse proxy | Exposes distinct Explorer vs Gateway `upow-status-v2` schemas; never exposes keys or admin APIs. |
| Signed tx submission | HTTPS `POST /api/tx/submit-signed` | Public edge rate-limit or submit token | Public via reverse proxy | Client signs locally with ML-DSA-44; never auto-replayed on timeout. |
| Remote mining work | HTTPS `POST /api/work/lease`, `/api/work/submit` | Optional scoped expiring work token | Public via reverse proxy | Opaque handle bound to issuer, parent, height, target, payout, expiry, nonce interval. |
| Local node IPC | Named pipe / Unix socket (`node-miner-v1`) | Per-user CSPRNG token file | Loopback / OS-user only | Preferred automatically when a healthy local node exists. |
| Private administration | Loopback HTTP (`127.0.0.1:14202`) | CSPRNG Bearer token file | Strictly loopback | Prune, manual peer connect, raw submission. Never bind publicly. |

## Standing Up Independent Providers

1. Provision at least **two** independent hosts (ideally **three** validators so two continue with quorum during maintenance) in separate fault domains.
2. Initialize each node with `UPOW-TESTNET-2` defaults:
   - Keep **at least two** archive nodes (`--archive`) so pruned peers can recover across deep reorgs.
   - Bind `--api 127.0.0.1:<port>` and `--miner-ipc` strictly to loopback/local sockets.
   - Rotate scoped tokens outside the repository with restrictive OS file permissions.
3. Verify each gateway independently exposes `GET /api/status` returning `"health.schema": "upow-health-v1"`, matching `chain_id` and `genesis_id`, and distinct `source_node_id` values.
4. Note: Running two services on the same physical machine shares power, disk, and network failure domains and counts as **one** source.
5. An actual sustained multi-host Internet failover rehearsal remains pending until distinct WAN hosts are provisioned.
