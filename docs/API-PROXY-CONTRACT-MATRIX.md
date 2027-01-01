# U-PoW 1.0.8 API & Reverse-Proxy Contract Matrix (`R17`)

**Scope:** Defensive source-reconciled matrix covering `scripts/public-edge.conf.example` (NGINX example), `scripts/Caddyfile.testnet` (Caddy example), `scripts/upow-gateway.py` (Gateway), `apps/explorer/server.py` (Explorer), `scripts/gateway_router.py` (Router), and `crates/upow-api/src/lib.rs` (Node loopback API).

> **Note:** NGINX and Caddy files are **alternative** edge examples, not a chained proxy deployment. Live VPS overrides, installed OpenSSL/NGINX build versions, and trusted forwarding topology remain **unverified** (no traffic sent to live hosts).

## 1. Route Contract Matrix

| Route / Path | Audience / Upstream | Allowed Methods | Auth / Forwarding Boundary | Body / Query Limit | Rate / Burst / Concurrency | Timeout | Pagination | Cacheability | Refusal Codes |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `/` · `/explorer*` · `/guide` · `/whitepaper` | Public web -> Explorer `:48800` | `GET`, `HEAD` | Public; strips `Authorization`, `X-Upow-User`, `Tailscale-User-Login`; sets `X-Upow-Client` | Query validated; SPA fallback never overrides `/api/*` or `/.well-known/*` | Unbounded at Explorer; edge default unless overridden | Proxy default | URL-validated (`page`, `size`, `filter`) | HTML `no-cache`; hashed `/assets/*` `immutable` | `404`, `405` |
| `/mine/` | Public web -> Explorer `:48800` | `GET`, `HEAD` | Same-origin COOP/COEP/CORP + all security headers re-declared | Static WASM/JS | Edge default | Proxy default | N/A | Hashed assets immutable; `miner.wasm` typed `application/wasm` | `404`, `405` |
| `/api/events` | Public web -> Explorer `:48800` | `GET`, `HEAD` | Public SSE stream (`HEAD` returns headers without blocking) | None | `X-Accel-Buffering: no`, `proxy_buffering off`, Caddy `flush_interval -1` | NGINX `3600s` | Streaming | `no-store` | `405` |
| `/api/status` | Public -> Explorer `:48800` | `GET`, `HEAD` | Public canonical Explorer status schema (`O07`) | None | NGINX `10r/s` IP (burst 12), `25r/s` server (burst 20) | Proxy default | N/A | Short / `no-store` | `405`, `429`, `503` |
| `/api/blocks`, `/api/transactions`, `/api/mempool`, `/api/addresses` | Public -> Explorer `:48800` | `GET`, `HEAD` | Public read-only chain queries | Bounded `offset`/`limit` | Edge default | Proxy default | `paged=1` (`1..=100`, default `25`); rankings max `100` | Short (`max-age=5`) | `400`, `404`, `429`, `503` |
| `/.well-known/ard.json`, `/.well-known/ai-catalog.json` | Public agents -> Explorer `:48800` | `GET`, `HEAD` | Public read-only ARD v0.91 (identical bytes) | None | NGINX `10r/s` IP (burst 12), `25r/s` server (burst 20) | Proxy default | N/A | `public, max-age=300` | `405`, `429` |
| `/api/browser-work/(lease|submit|status)` | Browser -> Explorer `:48800` | `POST` (`lease`/`submit`), `GET` (`status`) | Strict `Origin == Host` + `Sec-Fetch-Site` check; loopback-only `X-Upow-Client` trust | Body `8 KiB` max; empty POST `400`; `>8192 B` `413` | NGINX `4r/s` IP (burst 6), `12r/s` server (burst 10); Gateway 512 global leases, 16/client | `12s` upstream | N/A | `no-store` | `400`, `403`, `405`, `413`, `429`, `503` |
| `/api/work/(lease|submit)` | Native CLI/Android/Desktop -> Gateway `:48808` | `POST` | Public opt-in solo mining (optional work bearer token) | Body `8 KiB` max; rejects `Transfer-Encoding` & dup `Content-Length` | NGINX `4r/s` IP (burst 6), `12r/s` server (burst 10); Gateway 512 global / 16 per-client leases + per-client limiter | `12s` upstream | N/A | `no-store` | `400`, `401`, `405`, `413`, `429`, `503`, `504` |
| `/api/tx/submit-signed` | Native clients -> Gateway `:48808` | `POST` | Public signed tx relay gated by `tx_ready && !stale` | Body `512 KiB` (`524,288 B`) max | NGINX `10r/m` IP (burst 3), `3r/s` server (burst 4); Gateway `30/min` per client + `64` concurrent | `12s` upstream; router NEVER auto-replays POST | N/A | `no-store` | `400`, `401`, `405`, `413`, `429`, `502`, `503`, `504` |
| `/api/wallet/<96hex>/(summary|utxos|activity)` | Native clients -> Gateway `:48808` | `GET`, `HEAD` | Public owner-hex reads; validated 96-hex | `activity`: `direction`, `offset`, `limit` (`1..=100`); `utxos`: max `256` | NGINX `10r/s` IP (burst 12), `25r/s` server (burst 20) | `12s` upstream | Bounded continuation (`next_offset`) | `no-store` | `400`, `404`, `405`, `429`, `503`, `504` |
| `/api/v1/gateway-status`, `/api/pilot-status` | Monitoring -> Gateway `:48808` | `GET`, `HEAD` | Public readiness & freshness schema v2 | None | NGINX `10r/s` IP (burst 12), `25r/s` server (burst 20) | `12s` upstream | N/A | `no-store` | `405`, `429`, `503` |
| `/v1/admin/*`, prune, peer add, local wallet RPC | Loopback Node API `:14202` ONLY | Localhost | Numeric loopback + bearer token; NEVER proxied publicly | Internal | Local only | Local | Per endpoint | `no-store` | `401`, `403`, `404` |

## 2. NGINX & Caddy Inheritance Fixes Applied (`R17`)

1. **`scripts/public-edge.conf.example`**:
   - Fixed bare `types {}` overriding default MIME types -> added `include mime.types;` alongside `application/wasm wasm;`.
   - Re-declared `Referrer-Policy "no-referrer" always;` inside `location /mine/` so child `add_header` directives do not silently drop server-level security headers.
   - Re-declared all five `proxy_set_header` directives (`Host`, `Tailscale-User-Login`, `X-Upow-User`, `X-Upow-Client`, `Authorization`) inside `location /` and `location = /api/events` so WebSocket/SSE headers do not silently drop header sanitization.
   - Added dedicated unbuffered `location = /api/events` (`proxy_buffering off; proxy_cache off; proxy_read_timeout 3600s;`).
   - Added `/.well-known/(ard\.json|ai-catalog\.json|agent-card\.json|ai-plugin\.json)` and `/api/wallet/<96hex>/activity`.
2. **`scripts/Caddyfile.testnet`**:
   - Added `header_up X-Upow-Client {remote_host}` and stripped `Tailscale-User-Login`, `X-Upow-User`, and `Authorization` across upstream handlers.
   - Added `request_body { max_size 8KB }` on `/api/browser-work/*` and `/api/work/*`.
   - Added `handle /api/events { reverse_proxy ... { flush_interval -1 } }` and `redir /integration-guide/ /guide 308`.

## 3. Rollback & Unverified Deployment Facts

- **Rollback**: Revert `scripts/public-edge.conf.example` and `scripts/Caddyfile.testnet` via `git checkout -- scripts/public-edge.conf.example scripts/Caddyfile.testnet`.
- **Unverified live facts**: Installed NGINX/Caddy versions, vendor OpenSSL backports, effective `nginx -T` / `caddy adapt` output (neither `nginx` nor `caddy` binaries are installed on this Windows host), real CDN/proxy IP topology, and log redaction rules on the live server.

## Closed pilot additions for the 1.0.9 candidate

Explorer handles GET /api/pools and GET /api/pools/{slug} under the existing fallback path. The node admin API is never a public pool backend. The response is bounded to 128 operators, with 128 KiB of local metadata and 96 KiB per observation. A missing slug returns 404. Invalid registry configuration returns 503. Serve uncached, preserve upstream refusal codes and verify both edge examples before activation. See [operator controls](POOL-PILOT.md).
