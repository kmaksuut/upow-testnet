# PQ04 HTTPS & TLS Inventory (U-PoW 1.0.7)

> **Scope:** Complete inventory of TLS termination and client boundaries in `upow-testnet` (`UPOW-TESTNET-2`), post-quantum (PQ) hybrid key-exchange posture vs classical fallback, and remaining edge deployment gaps.

## Boundary Matrix

| Boundary | Component / File | Role | Min / Preferred TLS | Key Exchange Posture | Auth / Pinning / Notes |
| --- | --- | --- | --- | --- | --- |
| Public Edge (Caddy) | `scripts/Caddyfile.testnet` | TLS terminator -> loopback `:48800` / `:48808` | TLS 1.2 min / TLS 1.3 preferred (`protocols tls1.2 tls1.3`) | Depends on deployed Caddy / Go stdlib build (`X25519MLKEM768` available in modern Go 1.24+, classical `X25519`/`P-384` fallback) | Routes `/api/status` -> Explorer (`:48800`), `/api/v1/gateway-status` & `/api/pilot-status` -> Gateway (`:48808`). Adds HSTS, `nosniff`, `X-Frame-Options: DENY`, `Referrer-Policy: no-referrer`. |
| Public Edge (NGINX) | `scripts/public-edge.conf.example` | TLS terminator -> loopback `:48800` / `:48808` | TLS 1.2 min / TLS 1.3 preferred (`ssl_protocols TLSv1.3 TLSv1.2`) | Configured `ssl_ecdh_curve X25519MLKEM768:X25519:secp384r1` (hybrid PQ when OpenSSL 3.5+; classical fallback on older OpenSSL) | Same route parity as Caddy. `ssl_prefer_server_ciphers on`, `ssl_session_tickets off`, modern ECDHE/AEAD ciphers, HSTS, `nosniff`, `DENY`. |
| Gateway Server | `scripts/upow-gateway.py` | Optional direct TLS server (loopback behind edge by default) | TLS 1.2 min / TLS 1.3 preferred (`build_tls_server_context()`) | Python OpenSSL backend (classical unless linked against OpenSSL 3.5+ with ML-KEM groups) | `OP_NO_COMPRESSION`, `OP_CIPHER_SERVER_PREFERENCE`, modern ECDHE/AEAD cipher list. Rejects non-loopback listener binding in production router mode. |
| Gateway Router | `scripts/gateway_router.py` | Loopback HTTP aggregator (`127.0.0.1:48808`) | Plaintext **loopback only** | N/A (loopback IPC hop behind edge TLS terminator) | Never exposed externally. Allows `/api/v1/gateway-status`, `/api/pilot-status`, `/api/status`. Does not auto-replay POST requests. |
| Explorer Server | `apps/explorer/server.py` | Loopback HTTP server (`127.0.0.1:48800`) | Plaintext **loopback only** | N/A (loopback hop behind edge TLS terminator) | Serves Explorer UI, `/api/status` (Explorer schema), `/guide`, `/mine/` (COOP/COEP), `/api/browser-work/*` with same-origin checks. |
| Solo Miner Client | `crates/upow-solo/src/remote.rs` | HTTPS client -> `/api/work/*` | `--proto =https`, `--tlsv1.2` (negotiates TLS 1.3 when server supports it) | Depends on system `curl` TLS backend (Schannel on Windows / OpenSSL on Linux) | Refuses `http://` URLs; never passes `--insecure` / `-k` or TLS 1.0/1.1. Unit-tested in `curl_args_enforce_https_and_tls12_minimum`. |
| Android App | `apps/android/.../GatewayClient.kt`, `AppUpdater.kt` | HTTPS client -> Gateway & GitHub Releases | Android platform `HttpsURLConnection` (TLS 1.2/1.3 on API 26+) | Platform Conscrypt / BoringSSL (classical fallback on older Android versions; no app-level PQ TLS stack yet) | `usesCleartextTraffic="false"` in `AndroidManifest.xml`; strict host allowlist in `GatewayClient`; `instanceFollowRedirects = false` on gateway API; HTTPS-only redirects on updater; ML-DSA-87 manifest verification (PQ03) protects update authenticity independently of TLS. |
| Desktop App | `apps/desktop/src-tauri/**` | Native Rust HTTP client (outside Subagent 2 ownership) | Platform / Rust TLS client (not modified in this lane) | Verify separately in Desktop lane | Uses Rust `upow-wallet::receipt` and `upow-crypto::release_manifest` (ML-DSA-87) for receipt & update authenticity. |
| CLI (`upow-cli`) | `crates/upow-cli/**` | Native Rust / curl client (outside Subagent 2 ownership) | Verify separately in CLI/Core lane | Verify separately in CLI/Core lane | Out of scope for this inventory edit; no plaintext downgrade permitted. |
| Node P2P Transport | `crates/upow-crypto/src/agility.rs` | Node-to-node mutual-auth transport | TLS 1.3 only (`transport-tls13-secp384r1mlkem1024-mldsa87-v2`) | Hybrid PQ `SecP384r1MLKEM1024` (RFC 10024) + mutual RFC 7250 ML-DSA-87 via `rustls` + `aws-lc-rs` | **Strongest PQ boundary in the repo.** Classical Noise XX X25519 profile is marked `Disabled` (`security_floor_ok: false`). |

## PQ Key-Exchange vs Classical Fallback Summary

- **Native Hybrid PQ Active:** Node-to-node P2P transport specifies `SecP384r1MLKEM1024` + ML-DSA-87 over TLS 1.3 (`rustls` + `aws-lc-rs`).
- **Edge Hybrid PQ Ready (Runtime-Dependent):** NGINX example enables `X25519MLKEM768:X25519:secp384r1`; Caddy relies on the Go runtime's TLS 1.3 hybrid curve support. Both degrade gracefully to classical `X25519`/`secp384r1` if the host OpenSSL/Go build lacks ML-KEM support.
- **Classical Fallback Only (Current):** Android `HttpsURLConnection` (API 26–35) and older Windows/Linux system `curl` builds used by `upow-solo` rely on OS TLS libraries. Authenticity of wallet transactions (ML-DSA-44) and release artifacts (ML-DSA-87) does **not** depend on TLS PQ key exchange.

## Remaining Edge Deployment Gaps

1. **Live VPS OpenSSL/Caddy Verification:** Confirm the deployed edge proxy runs OpenSSL 3.5+ (NGINX) or Go 1.24+ (Caddy) and negotiates `X25519MLKEM768` in a real `openssl s_client` / TLS probe against the public testnet host. (No live VPS changes were made here.)
2. **HSTS & Certificate Automation Check:** Ensure Let's Encrypt / ACME renewal and HSTS header propagation work cleanly on the deployed domain (note: IP-literal testnet URLs cannot use standard domain-scoped HSTS/SNI in the same way as DNS hostnames).
3. **Android TLS 1.3 & Conscrypt Baseline:** API 26–28 devices may lack TLS 1.3 unless Play Services / Conscrypt provides it; TLS 1.2 remains enforced as minimum with cleartext disabled (`usesCleartextTraffic="false"`).
4. **Loopback Hop Hardening:** Confirm firewall rules block external access to `:48800`, `:48808`, and node `:14202` so all traffic traverses the TLS terminator.
5. **CLI / Desktop TLS Audit Sync:** Reconcile exact cipher/version settings in `crates/upow-cli` and `apps/desktop/src-tauri` once their remediation lane finishes.

## Automated Regression Check

Run:

```powershell
python scripts/test_tls_pq04.py
python scripts/test_proxy_and_status_contracts.py
```
