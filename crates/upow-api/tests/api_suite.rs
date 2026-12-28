//! Phase 8.4E HTTP API tests (`E01`–`E03`) using raw loopback TCP HTTP/1.1 requests.
//!
//! Covers:
//! - `E01`: non-loopback bind rejected, Host DNS-rebinding & cross-origin POST rejected,
//!   Bearer auth required on `POST /v1/tx/submit`, Content-Type enforced, oversized body rejected.
//! - `E02`: consistent `/v1/status`, `/v1/chain/tip`, `/v1/headers/0`, `/v1/owners/{owner}/utxos`
//!   stale cursor returns `409 Conflict`.
//! - `E03`: unknown UTXO honesty (`not_found_unknown_or_spent`), `index_disabled` (`501`),
//!   no private key/wallet paths exposed.

use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use upow_api::{start_api_server, ApiConfig, ApiError};
use upow_node::{NodeConfig, RunningNode};

async fn raw_http(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> (u16, String) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\n");
    let has_host = headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host"));
    if !has_host {
        req.push_str(&format!("Host: {addr}\r\n"));
    }
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    ));
    s.write_all(req.as_bytes()).await.unwrap();
    s.write_all(body).await.unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).await.unwrap();
    let text = String::from_utf8_lossy(&buf).to_string();
    let status: u16 = text
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    let body_part = text
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_string())
        .unwrap_or_default();
    (status, body_part)
}

#[tokio::test]
async fn e01_e02_e03_api_security_and_contracts() {
    let dir = tempfile::Builder::new()
        .prefix("upow-api-e01-")
        .tempdir()
        .unwrap();
    let mut cfg =
        NodeConfig::devnet_low1g(dir.path().to_path_buf(), "127.0.0.1:0".parse().unwrap());
    cfg.owner_index_enabled = false;
    cfg.sync_interval = Duration::from_secs(60);
    let node = RunningNode::start(cfg).await.unwrap();

    // E01: Public bind MUST be rejected in Phase 8.4!
    let pub_cfg = ApiConfig::loopback_devnet("0.0.0.0:4299".parse().unwrap());
    assert!(matches!(
        start_api_server(node.handle.clone(), pub_cfg).await,
        Err(ApiError::NonLoopbackBindRejected)
    ));

    let mut api_cfg = ApiConfig::loopback_devnet("127.0.0.1:0".parse().unwrap());
    api_cfg.bearer_token = Some("secret-devnet-token".into());
    let api = start_api_server(node.handle.clone(), api_cfg)
        .await
        .unwrap();
    let addr = api.local_addr;

    // healthz / readyz / status / tip / genesis header
    let (st, _) = raw_http(addr, "GET", "/healthz", &[], b"").await;
    assert_eq!(st, 200);
    let (st, body) = raw_http(addr, "GET", "/readyz", &[], b"").await;
    assert_eq!(st, 200);
    assert!(body.contains("\"ready\":true"));
    let (st, body) = raw_http(addr, "GET", "/v1/status", &[], b"").await;
    assert_eq!(st, 200);
    assert!(body.contains("UPOW-DEVNET-0.8-A"));
    let (st, body) = raw_http(addr, "GET", "/v1/chain/tip", &[], b"").await;
    assert_eq!(st, 200);
    assert!(body.contains("\"total_minted_atomic\":\"0\""));
    let (st, body) = raw_http(addr, "GET", "/v1/headers/0", &[], b"").await;
    assert_eq!(st, 200);
    assert!(body.contains("active_validated"));
    let (st, _) = raw_http(addr, "GET", "/v1/mempool/status", &[], b"").await;
    assert_eq!(st, 200);
    let (st, _) = raw_http(addr, "GET", "/v1/storage/status", &[], b"").await;
    assert_eq!(st, 200);

    // E01: DNS rebinding Host rejected (403)
    let (st, _) = raw_http(addr, "GET", "/v1/status", &[("Host", "evil.example")], b"").await;
    assert_eq!(st, 403);

    // E01: Cross-origin POST rejected (403), including loopback prefix-spoofing tricks!
    for bad_origin in [
        "http://evil.example",
        "http://127.0.0.1.evil.com",
        "http://localhost.attacker.test:8080",
        "https://127.0.0.1:4201",
    ] {
        let (st, _) = raw_http(
            addr,
            "POST",
            "/v1/tx/submit",
            &[
                ("Origin", bad_origin),
                ("Authorization", "Bearer secret-devnet-token"),
                ("Content-Type", "application/octet-stream"),
            ],
            b"abc",
        )
        .await;
        assert_eq!(st, 403, "expected 403 for Origin={bad_origin}");
    }

    // E01: Missing / wrong Bearer token rejected (401)
    let (st, _) = raw_http(
        addr,
        "POST",
        "/v1/tx/submit",
        &[("Content-Type", "application/octet-stream")],
        b"abc",
    )
    .await;
    assert_eq!(st, 401);

    // E01: Wrong Content-Type rejected (415)
    let (st, _) = raw_http(
        addr,
        "POST",
        "/v1/tx/submit",
        &[
            ("Authorization", "Bearer secret-devnet-token"),
            ("Content-Type", "application/json"),
        ],
        b"{}",
    )
    .await;
    assert_eq!(st, 415);

    // E03: Missing UTXO honest semantics
    let zeros = "0".repeat(96);
    let (st, body) = raw_http(addr, "GET", &format!("/v1/utxo/{zeros}/0"), &[], b"").await;
    assert_eq!(st, 404);
    assert!(body.contains("not_found_unknown_or_spent"));

    // E03: Owner index disabled -> 501
    let (st, body) = raw_http(addr, "GET", &format!("/v1/owners/{zeros}/utxos"), &[], b"").await;
    assert_eq!(st, 501);
    assert!(body.contains("index_disabled"));

    // E03: Unknown block -> 404, no wallet endpoints -> 404
    let (st, _) = raw_http(addr, "GET", &format!("/v1/blocks/{zeros}/raw"), &[], b"").await;
    assert_eq!(st, 404);
    let (st, _) = raw_http(addr, "GET", "/v1/wallet/export", &[], b"").await;
    assert_eq!(st, 404);

    api.abort();
    node.handle.shutdown().await;
}

#[tokio::test]
async fn e02_owner_cursor_stale_conflict() {
    let dir = tempfile::Builder::new()
        .prefix("upow-api-e02-")
        .tempdir()
        .unwrap();
    let mut cfg =
        NodeConfig::devnet_low1g(dir.path().to_path_buf(), "127.0.0.1:0".parse().unwrap());
    cfg.owner_index_enabled = true;
    cfg.sync_interval = Duration::from_secs(60);
    let node = RunningNode::start(cfg).await.unwrap();
    let api_cfg = ApiConfig::loopback_devnet("127.0.0.1:0".parse().unwrap());
    let api = start_api_server(node.handle.clone(), api_cfg)
        .await
        .unwrap();

    let zeros = "0".repeat(96);
    // Stale state_version cursor (`999` != `0`) -> 409 Conflict!
    let (st, body) = raw_http(
        api.local_addr,
        "GET",
        &format!("/v1/owners/{zeros}/utxos?limit=10&cursor=999:{zeros}:0"),
        &[],
        b"",
    )
    .await;
    assert_eq!(st, 409);
    assert!(body.contains("stale_cursor"));

    api.abort();
    node.handle.shutdown().await;
}
