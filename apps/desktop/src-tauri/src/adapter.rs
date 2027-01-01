//! Hardened Rust desktop adapter for `UPOW-TESTNET-2`.
//!
//! Security boundaries:
//! - HTTP client connects ONLY to numeric loopback `SocketAddr` (rejects DNS names, public IPs,
//!   proxies, and redirects).
//! - Validates `chain_id == UPOW-TESTNET-1` and `genesis_id` against canonical pilot manifest.
//! - Bearer API token & IPC auth token stay strictly in Rust memory — NEVER returned to WebView.
//! - Full multi-page UTXO snapshot fetching with `state_version` + `tip_id` pinning, `409` retry
//!   (up to 3×), and explicit `501 index_disabled` error.
//! - Signed packet verification checks network, chain_id, canonical decode, ML-DSA-44 signature,
//!   recipient, amount, fee, and burn in Rust before submission. Zero auto-retry on ambiguous timeout.

use std::io::{Read, Write};
use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use upow_consensus::ChainManifest;
use upow_crypto::{
    auth_message, owner_commitment, tx_id, witness_id, InputRecord, MlDsa44PublicKey,
    MlDsa44Signature,
};
use upow_ipc::{
    connect as ipc_connect, read_frame as ipc_read_frame, read_token_file,
    validate_endpoint, write_frame as ipc_write_frame, IpcEnvelope, MinerCtrlRequest,
    MinerCtrlResponse, MiningMode, CHANNEL_MINER_CTRL, DEFAULT_IPC_TIMEOUT,
};
use upow_primitives::{
    ByteReader, Hash256, Hash384, OutPoint, Transaction, TxBody, ACTIVE_CHAIN_ID_BYTES,
};
use upow_wallet::{
    compute_balance, decode_owner_address, parse_upow_atomic, prepare_transfer_plan,
    AddressNetwork, SignedTransferPacket, UnsignedTransferPlan,
};

pub const MAX_SIGNED_PACKET_BYTES: u64 = 512 * 1024;
pub const MAX_TOKEN_FILE_BYTES: u64 = 512;

/// Reads a bounded regular file after rejecting empty paths, `..` traversal, and non-regular files.
pub fn read_regular_file_capped(path_str: &str, max_bytes: u64) -> Result<String, String> {
    let trimmed = path_str.trim();
    if trimmed.is_empty() {
        return Err("file path must not be empty".into());
    }
    let path = Path::new(trimmed);
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("parent directory traversal ('..') is forbidden".into());
    }
    let meta = std::fs::symlink_metadata(path).map_err(|e| format!("cannot stat file: {e}"))?;
    if !meta.file_type().is_file() {
        return Err("path must refer to a regular file".into());
    }
    if meta.len() > max_bytes {
        return Err(format!(
            "file exceeds maximum allowed size ({} > {max_bytes} bytes)",
            meta.len()
        ));
    }
    let file = std::fs::File::open(path).map_err(|e| format!("cannot open file: {e}"))?;
    let mut buf = Vec::with_capacity(meta.len().min(max_bytes) as usize);
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|e| format!("failed to read file: {e}"))?;
    if (buf.len() as u64) > max_bytes {
        return Err(format!("file exceeds maximum allowed size (>{max_bytes} bytes)"));
    }
    String::from_utf8(buf).map_err(|_| "file must be valid UTF-8".to_string())
}

#[derive(Clone, Debug)]
pub struct ConnectionConfig {
    pub api_addr: SocketAddr,
    pub bearer_token: Option<String>,
    pub miner_ctrl_endpoint: Option<String>,
    pub miner_ctrl_token: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TipSummaryDto {
    pub id: String,
    pub height: String,
    pub timestamp: String,
    pub work_hex: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NodeStatusDto {
    pub network: String,
    pub chain_id: String,
    pub genesis_id: String,
    pub protocol_version: u16,
    pub node_version: String,
    pub resource_profile: String,
    pub active_tip: TipSummaryDto,
    pub candidate_header_tip: Option<TipSummaryDto>,
    pub validation_origin: String,
    pub ready: bool,
    pub syncing: bool,
    pub archive_enabled: bool,
    pub pruned_below_height: String,
    pub owner_index_enabled: bool,
    pub peer_count: usize,
    pub configured_peer_count: usize,
    pub mempool_tx_count: usize,
    pub orphan_count: usize,
    pub deferred_future_count: usize,
    pub spool_used_bytes: String,
    pub spool_max_bytes: String,
    pub state_version: String,
    pub storage_revision: String,
    pub poisoned: bool,
    pub last_error: Option<String>,
    pub fetched_at_unix: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StorageStatusDto {
    pub db_role: String,
    pub validation_origin: String,
    pub active_height: String,
    pub state_version: String,
    pub storage_revision: String,
    pub utxo_count: String,
    pub header_count: String,
    pub block_count: String,
    pub pruned_block_count: String,
    pub undo_count: String,
    pub pruned_below_height: String,
    pub owner_index_enabled: bool,
    pub db_file_bytes: String,
    pub wal_file_bytes: String,
    pub shm_file_bytes: String,
    pub spool_bytes: String,
    pub sqlite_files_bytes: Option<String>,
    pub total_storage_bytes: Option<String>,
    pub spool_bytes_measured: Option<String>,
    pub effective_retention_mode: Option<String>,
    pub archive_storage_bytes: Option<String>,
    pub pruned_storage_bytes: Option<String>,
    pub measured_at_unix: Option<String>,
    pub page_size: String,
    pub page_count: String,
    pub freelist_count: String,
    pub allocated_bytes: String,
    pub reusable_bytes: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HeaderDto {
    pub block_id: String,
    pub parent_id: String,
    pub height: String,
    pub timestamp: String,
    pub target_hex: String,
    pub work_hex: String,
    pub cum_work_hex: String,
    pub status: String,
    pub state_version: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BlockMetaDto {
    pub block_id: String,
    pub parent_id: String,
    pub height: String,
    pub timestamp: String,
    pub tx_count: usize,
    pub raw_bytes: usize,
    pub state_version: String,
    pub status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MinerTelemetryDto {
    pub state: String,
    pub pause_reason: Option<String>,
    pub mode: String,
    pub payout_address: Option<String>,
    pub scratch_count_total: u32,
    pub scratch_count_miner: u32,
    pub worker_threads: u32,
    pub attempts_total: String,
    pub hashes_per_sec: f64,
    pub job_id: Option<String>,
    pub job_age_ms: String,
    pub found_blocks: String,
    pub accepted_blocks: String,
    pub rejected_candidates: String,
    pub stale_jobs: String,
    pub pow_queue_depth: usize,
    pub verify_wait_p95_ms: String,
    pub cpu_duty_pct: u8,
    pub memory_pressure: String,
    pub thermal_status: String,
    pub power_source: String,
    pub node_connected: bool,
    pub active_height: String,
    pub last_error: Option<String>,
    pub updated_at_unix: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WalletBalanceDto {
    pub address: String,
    pub owner_hex: String,
    pub tip_id: String,
    pub tip_height: String,
    pub state_version: String,
    pub total_confirmed_atomic: String,
    pub mature_spendable_atomic: String,
    pub immature_coinbase_atomic: String,
    pub utxo_count: usize,
    pub complete_snapshot: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TransferPreviewDto {
    pub plan_json: String,
    pub recipient_address: String,
    pub send_amount_atomic: String,
    pub fee_atomic: String,
    pub burn_atomic: String,
    pub change_amount_atomic: String,
    pub input_count: number_usize,
    pub state_version: String,
    pub tip_id: String,
}
#[allow(non_camel_case_types)]
type number_usize = usize;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignedSubmitResultDto {
    pub status: String, // "mempool_accepted" | "rate_limited" | "ambiguous_timeout" | "rejected"
    pub txid: Option<String>,
    pub witness_id: Option<String>,
    #[serde(default)]
    pub http_status: Option<u16>,
    #[serde(default)]
    pub retry_after_secs: Option<u64>,
    pub message: String,
}

fn unix_now_str() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .to_string()
}

/// Strictly parses a numeric loopback `SocketAddr` (rejects hostnames, public IPs, schemes/paths).
pub fn parse_numeric_loopback_addr(s: &str) -> Result<SocketAddr, String> {
    let addr: SocketAddr = s
        .trim()
        .parse()
        .map_err(|_| "API address must be a numeric loopback IP:PORT (e.g. 127.0.0.1:4201)".to_string())?;
    if !addr.ip().is_loopback() {
        return Err("only loopback API endpoints (127.0.0.1 / [::1]) are permitted".into());
    }
    Ok(addr)
}

pub fn load_connection_config(
    api_addr_s: &str,
    bearer_token_file: Option<String>,
    miner_ctrl_endpoint: Option<String>,
    miner_ctrl_token_file: Option<String>,
) -> Result<ConnectionConfig, String> {
    let api_addr = parse_numeric_loopback_addr(api_addr_s)?;
    let bearer_token = match bearer_token_file {
        Some(p) if !p.trim().is_empty() => {
            let s = read_regular_file_capped(&p, MAX_TOKEN_FILE_BYTES)
                .map_err(|_| "failed to read bearer token file".to_string())?;
            let t = s.trim().to_string();
            if t.is_empty() {
                None
            } else {
                Some(t)
            }
        }
        _ => None,
    };
    let ep = miner_ctrl_endpoint.filter(|s| !s.trim().is_empty());
    if let Some(ref e) = ep {
        validate_endpoint(e).map_err(|err| err.to_string())?;
    }
    let miner_ctrl_token = match miner_ctrl_token_file {
        Some(p) if !p.trim().is_empty() => {
            Some(read_token_file(Path::new(p.trim())).map_err(|e| e.to_string())?)
        }
        _ => None,
    };
    Ok(ConnectionConfig {
        api_addr,
        bearer_token,
        miner_ctrl_endpoint: ep,
        miner_ctrl_token,
    })
}

pub async fn http_loopback_get(
    addr: SocketAddr,
    path: &str,
    timeout: Duration,
) -> Result<(u16, String), String> {
    http_loopback_raw(addr, "GET", path, None, None, b"", timeout).await
}

pub async fn add_peer(cfg: &ConnectionConfig, peer: &str) -> Result<(), String> {
    let address: SocketAddr = peer.trim().parse().map_err(|_| "Enter a valid IP:port.")?;
    let token = cfg.bearer_token.as_deref().ok_or("A local node token is required to add peers.")?;
    let body = serde_json::to_vec(&serde_json::json!({"address": address})).map_err(|e| e.to_string())?;
    let (code, payload) = http_loopback_raw(
        cfg.api_addr, "POST", "/v1/peers/connect", Some(token), Some("application/json"), &body,
        Duration::from_secs(16),
    ).await?;
    match code {
        200 => Ok(()),
        404 => Err("The running CLI does not support manual peer connections.".into()),
        _ => {
            let body: serde_json::Value = serde_json::from_str(&payload).unwrap_or_default();
            Err(body["message"].as_str().unwrap_or("Peer connection failed.").to_owned())
        }
    }
}

pub async fn http_loopback_raw_with_headers(
    addr: SocketAddr,
    method: &str,
    path: &str,
    bearer: Option<&str>,
    content_type: Option<&str>,
    body: &[u8],
    timeout: Duration,
) -> Result<(u16, Option<String>, String), String> {
    if !addr.ip().is_loopback() {
        return Err("non-loopback address rejected".into());
    }
    let mut stream = tokio::time::timeout(timeout, TcpStream::connect(addr))
        .await
        .map_err(|_| "timeout".to_string())?
        .map_err(|e| format!("disconnected: {e}"))?;
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\n");
    if let Some(tok) = bearer {
        req.push_str(&format!("Authorization: Bearer {tok}\r\n"));
    }
    if let Some(ct) = content_type {
        req.push_str(&format!("Content-Type: {ct}\r\n"));
    }
    req.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    ));
    tokio::time::timeout(timeout, async {
        stream.write_all(req.as_bytes()).await?;
        stream.write_all(body).await?;
        let mut resp = Vec::new();
        stream.take(4 * 1024 * 1024).read_to_end(&mut resp).await?;
        Ok::<Vec<u8>, std::io::Error>(resp)
    })
    .await
    .map_err(|_| "timeout".to_string())?
    .map_err(|e| format!("disconnected: {e}"))
    .and_then(|resp| {
        let text = String::from_utf8_lossy(&resp).to_string();
        let (head, body_s) = match text.split_once("\r\n\r\n") {
            Some((h, b)) => (h, b.to_string()),
            None => (text.as_str(), String::new()),
        };
        let mut lines = head.lines();
        let code: u16 = lines
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|c| c.parse().ok())
            .unwrap_or(0);
        if (300..400).contains(&code) {
            return Err("redirect_rejected".into());
        }
        let mut retry_after = None;
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                if k.trim().eq_ignore_ascii_case("retry-after") {
                    retry_after = Some(v.trim().to_string());
                }
            }
        }
        Ok((code, retry_after, body_s))
    })
}

pub async fn http_loopback_raw(
    addr: SocketAddr,
    method: &str,
    path: &str,
    bearer: Option<&str>,
    content_type: Option<&str>,
    body: &[u8],
    timeout: Duration,
) -> Result<(u16, String), String> {
    let (code, _ra, body_s) =
        http_loopback_raw_with_headers(addr, method, path, bearer, content_type, body, timeout)
            .await?;
    Ok((code, body_s))
}

fn format_http_error(code: u16, body: &str) -> String {
    match code {
        401 => "HTTP 401 unauthorized (missing or invalid API bearer token)".into(),
        403 => "HTTP 403 forbidden".into(),
        404 => "HTTP 404 not_found".into(),
        409 => "HTTP 409 stale_cursor (state version changed)".into(),
        410 => "HTTP 410 pruned (local block body removed)".into(),
        429 => "HTTP 429 backpressure (node busy, backing off)".into(),
        501 => "HTTP 501 index_disabled (owner index disabled, balance unavailable)".into(),
        503 => "HTTP 503 not_ready (node quarantined or unavailable)".into(),
        _ => {
            // Never echo secrets or huge payloads
            let snippet: String = body.chars().take(160).collect();
            format!("HTTP {code}: {snippet}")
        }
    }
}

pub async fn fetch_node_status(cfg: &ConnectionConfig) -> Result<NodeStatusDto, String> {
    let manifest = ChainManifest::active_network();
    let (code, body) = http_loopback_raw(
        cfg.api_addr,
        "GET",
        "/v1/status",
        None,
        None,
        b"",
        Duration::from_secs(5),
    )
    .await?;
    if code != 200 {
        return Err(format_http_error(code, &body));
    }
    let v: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    let chain_id = v["chain_id"].as_str().unwrap_or("").to_string();
    let genesis_id = v["genesis_id"].as_str().unwrap_or("").to_string();
    if chain_id != manifest.chain_id.to_hex() || genesis_id != manifest.genesis_id.to_hex() {
        return Err("network_mismatch: node ChainID/GenesisID does not match UPOW-TESTNET-2".into());
    }
    let active_h = v["active_tip"]["height"].as_u64().unwrap_or(0);
    let cand_tip = v["candidate_header_tip"].as_object().map(|c| TipSummaryDto {
        id: c.get("id").and_then(|x| x.as_str()).unwrap_or("").into(),
        height: c.get("height").and_then(|x| x.as_u64()).unwrap_or(0).to_string(),
        timestamp: c.get("timestamp").and_then(|x| x.as_u64()).unwrap_or(0).to_string(),
        work_hex: c.get("work_hex").and_then(|x| x.as_str()).unwrap_or("").into(),
    });
    let syncing = cand_tip
        .as_ref()
        .and_then(|c| c.height.parse::<u64>().ok())
        .map(|ch| ch > active_h)
        .unwrap_or(false);

    let mempool_tx_count = match http_loopback_raw(
        cfg.api_addr,
        "GET",
        "/v1/mempool/status",
        None,
        None,
        b"",
        Duration::from_secs(3),
    )
    .await
    {
        Ok((200, mb)) => serde_json::from_str::<serde_json::Value>(&mb)
            .ok()
            .and_then(|m| m["tx_count"].as_u64())
            .unwrap_or(0) as usize,
        _ => 0,
    };

    Ok(NodeStatusDto {
        network: v["network"].as_str().unwrap_or("").into(),
        chain_id,
        genesis_id,
        protocol_version: v["protocol_version"].as_u64().unwrap_or(0) as u16,
        node_version: v["node_version"].as_str().unwrap_or("").into(),
        resource_profile: v["resource_profile"].as_str().unwrap_or("").into(),
        active_tip: TipSummaryDto {
            id: v["active_tip"]["id"].as_str().unwrap_or("").into(),
            height: active_h.to_string(),
            timestamp: v["active_tip"]["timestamp"].as_u64().unwrap_or(0).to_string(),
            work_hex: v["active_tip"]["work_hex"].as_str().unwrap_or("").into(),
        },
        candidate_header_tip: cand_tip,
        validation_origin: v["validation_origin"].as_str().unwrap_or("").into(),
        ready: v["ready"].as_bool().unwrap_or(false),
        syncing,
        archive_enabled: v["archive_enabled"].as_bool().unwrap_or(false),
        pruned_below_height: v["pruned_below_height"].as_u64().unwrap_or(0).to_string(),
        owner_index_enabled: v["owner_index_enabled"].as_bool().unwrap_or(false),
        peer_count: v["peer_count"].as_u64().unwrap_or(0) as usize,
        configured_peer_count: v["configured_peer_count"].as_u64().unwrap_or(0) as usize,
        mempool_tx_count,
        orphan_count: v["orphan_count"].as_u64().unwrap_or(0) as usize,
        deferred_future_count: v["deferred_future_count"].as_u64().unwrap_or(0) as usize,
        spool_used_bytes: v["spool_used_bytes"].as_u64().unwrap_or(0).to_string(),
        spool_max_bytes: v["spool_max_bytes"].as_u64().unwrap_or(0).to_string(),
        state_version: v["state_version"].as_u64().unwrap_or(0).to_string(),
        storage_revision: v["storage_revision"].as_u64().unwrap_or(0).to_string(),
        poisoned: v["poisoned"].as_bool().unwrap_or(false),
        last_error: v["last_error"].as_str().map(|s| s.to_string()),
        fetched_at_unix: unix_now_str(),
    })
}

pub async fn fetch_storage_status(cfg: &ConnectionConfig) -> Result<StorageStatusDto, String> {
    let (code, body) = http_loopback_raw(
        cfg.api_addr,
        "GET",
        "/v1/storage/status",
        None,
        None,
        b"",
        Duration::from_secs(5),
    )
    .await?;
    if code != 200 {
        return Err(format_http_error(code, &body));
    }
    let v: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    Ok(StorageStatusDto {
        db_role: v["db_role"].as_str().unwrap_or("").into(),
        validation_origin: v["validation_origin"].as_str().unwrap_or("").into(),
        active_height: v["active_height"].as_u64().unwrap_or(0).to_string(),
        state_version: v["state_version"].as_u64().unwrap_or(0).to_string(),
        storage_revision: v["storage_revision"].as_u64().unwrap_or(0).to_string(),
        utxo_count: v["utxo_count"].as_u64().unwrap_or(0).to_string(),
        header_count: v["header_count"].as_u64().unwrap_or(0).to_string(),
        block_count: v["block_count"].as_u64().unwrap_or(0).to_string(),
        pruned_block_count: v["pruned_block_count"].as_u64().unwrap_or(0).to_string(),
        undo_count: v["undo_count"].as_u64().unwrap_or(0).to_string(),
        pruned_below_height: v["pruned_below_height"].as_u64().unwrap_or(0).to_string(),
        owner_index_enabled: v["owner_index_enabled"].as_bool().unwrap_or(false),
        db_file_bytes: v["db_file_bytes"].as_u64().unwrap_or(0).to_string(),
        wal_file_bytes: v["wal_file_bytes"].as_u64().unwrap_or(0).to_string(),
        shm_file_bytes: v["shm_file_bytes"].as_u64().unwrap_or(0).to_string(),
        spool_bytes: v["spool_bytes"].as_u64().unwrap_or(0).to_string(),
        sqlite_files_bytes: v["sqlite_files_bytes"].as_u64().map(|x| x.to_string()),
        total_storage_bytes: v["total_storage_bytes"].as_u64().map(|x| x.to_string()),
        spool_bytes_measured: v["spool_bytes_measured"].as_u64().map(|x| x.to_string()),
        effective_retention_mode: v["effective_retention_mode"].as_str().map(|s| s.to_string()),
        archive_storage_bytes: v["archive_storage_bytes"].as_u64().map(|x| x.to_string()),
        pruned_storage_bytes: v["pruned_storage_bytes"].as_u64().map(|x| x.to_string()),
        measured_at_unix: v["measured_at_unix"].as_u64().map(|x| x.to_string()),
        page_size: v["page_size"].as_u64().unwrap_or(0).to_string(),
        page_count: v["page_count"].as_u64().unwrap_or(0).to_string(),
        freelist_count: v["freelist_count"].as_u64().unwrap_or(0).to_string(),
        allocated_bytes: v["allocated_bytes"].as_u64().unwrap_or(0).to_string(),
        reusable_bytes: v["reusable_bytes"].as_u64().unwrap_or(0).to_string(),
    })
}

pub async fn fetch_header(cfg: &ConnectionConfig, height_or_id: &str) -> Result<HeaderDto, String> {
    let q = height_or_id.trim();
    if q.is_empty() || !q.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err("invalid header height or block_id".into());
    }
    let (code, body) = http_loopback_raw(
        cfg.api_addr,
        "GET",
        &format!("/v1/headers/{q}"),
        None,
        None,
        b"",
        Duration::from_secs(5),
    )
    .await?;
    if code != 200 {
        return Err(format_http_error(code, &body));
    }
    let v: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    Ok(HeaderDto {
        block_id: v["block_id"].as_str().unwrap_or("").into(),
        parent_id: v["parent_id"].as_str().unwrap_or("").into(),
        height: v["height"].as_u64().unwrap_or(0).to_string(),
        timestamp: v["timestamp"].as_u64().unwrap_or(0).to_string(),
        target_hex: v["target_hex"].as_str().unwrap_or("").into(),
        work_hex: v["work_hex"].as_str().unwrap_or("").into(),
        cum_work_hex: v["cum_work_hex"].as_str().unwrap_or("").into(),
        status: v["status"].as_str().unwrap_or("").into(),
        state_version: v["state_version"].as_u64().unwrap_or(0).to_string(),
    })
}

pub async fn fetch_block_meta(cfg: &ConnectionConfig, block_id: &str) -> Result<BlockMetaDto, String> {
    let q = block_id.trim();
    if q.len() != 96 || !q.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("block_id must be 96 hex chars".into());
    }
    let (code, body) = http_loopback_raw(
        cfg.api_addr,
        "GET",
        &format!("/v1/blocks/{q}"),
        None,
        None,
        b"",
        Duration::from_secs(5),
    )
    .await?;
    if code != 200 {
        return Err(format_http_error(code, &body));
    }
    let v: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    Ok(BlockMetaDto {
        block_id: v["block_id"].as_str().unwrap_or("").into(),
        parent_id: v["parent_id"].as_str().unwrap_or("").into(),
        height: v["height"].as_u64().unwrap_or(0).to_string(),
        timestamp: v["timestamp"].as_u64().unwrap_or(0).to_string(),
        tx_count: v["tx_count"].as_u64().unwrap_or(0) as usize,
        raw_bytes: v["raw_bytes"].as_u64().unwrap_or(0) as usize,
        state_version: v["state_version"].as_u64().unwrap_or(0).to_string(),
        status: v["status"].as_str().unwrap_or("").into(),
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecentBlockSummaryDto {
    pub height: u64,
    pub block_id: String,
    pub parent_id: String,
    pub timestamp: u64,
    pub tx_count: usize,
    pub raw_bytes: usize,
    pub miner_address: Option<String>,
    pub miner_owner_hex: Option<String>,
    pub reward_atomic: String,
    pub total_fees_atomic: String,
    pub total_burn_atomic: String,
    pub target_hex: String,
    pub work_hex: String,
    pub status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecentBlocksPageDto {
    pub tip_height: u64,
    pub tip_id: String,
    pub pruned_below_height: u64,
    pub items: Vec<RecentBlockSummaryDto>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BlockDetailOutputDto {
    pub address: String,
    pub amount_atomic: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BlockDetailTxItemDto {
    pub txid: String,
    pub is_coinbase: bool,
    pub fee_atomic: String,
    pub burn_atomic: String,
    pub input_count: Option<usize>,
    pub output_count: usize,
    pub total_output_atomic: String,
    #[serde(default)]
    pub transferred_atomic: Option<String>,
    pub sender_addresses: Vec<String>,
    pub recipient_addresses: Vec<String>,
    #[serde(default)]
    pub outputs: Vec<BlockDetailOutputDto>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BlockDetailDto {
    pub height: u64,
    pub block_id: String,
    pub parent_id: String,
    pub timestamp: u64,
    pub raw_bytes: usize,
    pub pruned: bool,
    pub target_hex: String,
    pub work_hex: String,
    pub tx_count: usize,
    pub total_fees_atomic: Option<String>,
    pub total_burn_atomic: Option<String>,
    pub transactions: Vec<BlockDetailTxItemDto>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MempoolTxSummaryDto {
    pub txid: String,
    pub raw_bytes: usize,
    pub fee_atomic: String,
    pub burn_atomic: String,
    pub fee_per_byte: f64,
    pub input_count: usize,
    pub output_count: usize,
    pub received_unix_ms: u64,
    pub confirmations: u64,
    pub state: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MempoolTxsPageDto {
    pub total: usize,
    pub offset: usize,
    pub limit: usize,
    pub items: Vec<MempoolTxSummaryDto>,
}

fn owner_hex_to_pilot_addr(h: &str) -> Option<String> {
    let owner = Hash384::from_hex(h).ok()?;
    upow_wallet::encode_owner_address(AddressNetwork::active(), &owner).ok()
}

pub async fn fetch_chain_blocks(
    cfg: &ConnectionConfig,
    from_height: Option<u64>,
    limit: usize,
) -> Result<RecentBlocksPageDto, String> {
    let lim = limit.clamp(1, 50);
    let path = match from_height {
        Some(h) => format!("/v1/blocks/recent?before={h}&limit={lim}"),
        None => format!("/v1/blocks/recent?limit={lim}"),
    };
    let (code, body) = http_loopback_raw(cfg.api_addr, "GET", &path, None, None, b"", Duration::from_secs(6)).await?;
    if code != 200 {
        return Err(format_http_error(code, &body));
    }
    let v: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    let items = v["blocks"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .map(|it| {
                    let mhex = it["miner_owner_hex"].as_str().map(|s| s.to_string());
                    let maddr = mhex.as_deref().and_then(owner_hex_to_pilot_addr);
                    let pruned = it["pruned"].as_bool().unwrap_or(false);
                    RecentBlockSummaryDto {
                        height: it["height"].as_u64().unwrap_or(0),
                        block_id: it["block_id"].as_str().unwrap_or("").into(),
                        parent_id: it["parent_id"].as_str().unwrap_or("").into(),
                        timestamp: it["timestamp"].as_u64().unwrap_or(0),
                        tx_count: it["tx_count"].as_u64().unwrap_or(0) as usize,
                        raw_bytes: it["raw_bytes"].as_u64().unwrap_or(0) as usize,
                        miner_address: maddr,
                        miner_owner_hex: mhex,
                        reward_atomic: it["reward_atomic"].as_str().unwrap_or("0").into(),
                        total_fees_atomic: it["total_fees_atomic"].as_str().unwrap_or("0").into(),
                        total_burn_atomic: it["total_burn_atomic"].as_str().unwrap_or("0").into(),
                        target_hex: it["target_hex"].as_str().unwrap_or("").into(),
                        work_hex: it["cum_work_hex"].as_str().unwrap_or("").into(),
                        status: if pruned { "pruned".into() } else { "retained".into() },
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(RecentBlocksPageDto {
        tip_height: v["tip_height"].as_u64().unwrap_or(0),
        tip_id: v["tip_id"].as_str().unwrap_or("").into(),
        pruned_below_height: v["pruned_below_height"].as_u64().unwrap_or(0),
        items,
    })
}

pub async fn fetch_chain_block_detail(
    cfg: &ConnectionConfig,
    block_id: &str,
) -> Result<BlockDetailDto, String> {
    let q = block_id.trim();
    if q.len() != 96 || !q.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("block_id must be 96 hex chars".into());
    }
    let (code, body) = http_loopback_raw(
        cfg.api_addr,
        "GET",
        &format!("/v1/blocks/{q}/detail?offset=0&limit=50"),
        None,
        None,
        b"",
        Duration::from_secs(6),
    )
    .await?;
    if code != 200 {
        return Err(format_http_error(code, &body));
    }
    let v: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    let mut page_fees = 0u128;
    let mut page_burn = 0u128;
    let transactions = v["transactions"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .map(|tx| {
                    let sender_addresses: Vec<String> = tx["sender_owners_hex"]
                        .as_array()
                        .map(|a| a.iter().filter_map(|x| x.as_str().and_then(owner_hex_to_pilot_addr)).collect())
                        .unwrap_or_default();
                    let outputs: Vec<BlockDetailOutputDto> = tx["outputs"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|pair| {
                                    let addr = pair.get(0).and_then(|x| x.as_str()).and_then(owner_hex_to_pilot_addr)?;
                                    let amt = pair
                                        .get(1)
                                        .and_then(|x| x.as_str().map(str::to_string).or_else(|| x.as_u64().map(|n| n.to_string())))
                                        .unwrap_or_else(|| "0".into());
                                    Some(BlockDetailOutputDto {
                                        address: addr,
                                        amount_atomic: amt,
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let recipient_addresses: Vec<String> = outputs.iter().map(|o| o.address.clone()).collect();
                    let out_count = tx["outputs"].as_array().map(|a| a.len()).unwrap_or(0);
                    let is_coinbase =
                        tx["kind"].as_str() == Some("coinbase") || tx["kind"].as_str() == Some("reward");
                    // CLIENT01: never fabricate input_count from unique sender_owners_hex.len().
                    let in_count: Option<usize> = tx["input_count"]
                        .as_u64()
                        .map(|n| n as usize)
                        .or_else(|| tx["inputs"].as_array().map(|a| a.len()))
                        .or_else(|| is_coinbase.then_some(0));
                    let sum_outputs: u128 = outputs
                        .iter()
                        .fold(0u128, |acc, o| acc.saturating_add(o.amount_atomic.parse::<u128>().unwrap_or(0)));
                    let transferred_atomic = tx["transferred_atomic"].as_str().map(str::to_string);
                    let fee_s = tx["fee_atomic"].as_str().unwrap_or("0").to_string();
                    let burn_s = tx["burn_atomic"].as_str().unwrap_or("0").to_string();
                    page_fees = page_fees.saturating_add(fee_s.parse::<u128>().unwrap_or(0));
                    page_burn = page_burn.saturating_add(burn_s.parse::<u128>().unwrap_or(0));
                    BlockDetailTxItemDto {
                        txid: tx["txid"].as_str().unwrap_or("").into(),
                        is_coinbase,
                        fee_atomic: fee_s,
                        burn_atomic: burn_s,
                        input_count: in_count,
                        output_count: out_count,
                        total_output_atomic: if outputs.is_empty() {
                            transferred_atomic.clone().unwrap_or_else(|| "0".into())
                        } else {
                            sum_outputs.to_string()
                        },
                        transferred_atomic,
                        sender_addresses,
                        recipient_addresses,
                        outputs,
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    // CLIENT01: never return literal "unavailable" string; return Option<String> so formatAtomic is never fed non-digits.
    let total_fees_atomic: Option<String> = v["total_fees_atomic"]
        .as_str()
        .map(str::to_string)
        .or_else(|| v["next_offset"].is_null().then(|| page_fees.to_string()));
    let total_burn_atomic: Option<String> = v["total_burned_atomic"]
        .as_str()
        .map(str::to_string)
        .or_else(|| v["next_offset"].is_null().then(|| page_burn.to_string()));
    Ok(BlockDetailDto {
        height: v["height"].as_u64().unwrap_or(0),
        block_id: v["block_id"].as_str().unwrap_or("").into(),
        parent_id: v["parent_id"].as_str().unwrap_or("").into(),
        timestamp: v["timestamp"].as_u64().unwrap_or(0),
        raw_bytes: v["raw_bytes"].as_u64().unwrap_or(0) as usize,
        pruned: v["pruned"].as_bool().unwrap_or(false),
        target_hex: v["target_hex"].as_str().unwrap_or("").into(),
        work_hex: v["cum_work_hex"].as_str().unwrap_or("").into(),
        tx_count: v["tx_count"].as_u64().unwrap_or(0) as usize,
        total_fees_atomic,
        total_burn_atomic,
        transactions,
    })
}

pub async fn fetch_tx_status_detail(
    cfg: &ConnectionConfig,
    txid: &str,
) -> Result<serde_json::Value, String> {
    let q = txid.trim();
    if q.len() != 96 || !q.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("txid must be 96 hex chars".into());
    }
    let (code, body) = http_loopback_get(
        cfg.api_addr,
        &format!("/v1/tx/{q}/status?since_height=0"),
        Duration::from_secs(6),
    )
    .await?;
    if code != 200 {
        return Err(format_http_error(code, &body));
    }
    serde_json::from_str(&body).map_err(|e| e.to_string())
}

pub async fn fetch_mempool_txs(
    cfg: &ConnectionConfig,
    offset: usize,
    limit: usize,
) -> Result<MempoolTxsPageDto, String> {
    let lim = limit.clamp(1, 50);
    let (code, body) = http_loopback_raw(
        cfg.api_addr,
        "GET",
        &format!("/v1/mempool/txs?offset={offset}&limit={lim}"),
        None,
        None,
        b"",
        Duration::from_secs(5),
    )
    .await?;
    if code != 200 {
        return Err(format_http_error(code, &body));
    }
    let v: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    let items = v["items"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .map(|t| {
                    let raw_bytes = t["raw_bytes"].as_u64().unwrap_or(0) as usize;
                    let fee_atomic = t["fee_atomic"].as_str().unwrap_or("0").to_string();
                    let fee_per_byte = fee_atomic.parse::<f64>().unwrap_or(0.0) / (raw_bytes.max(1) as f64);
                    MempoolTxSummaryDto {
                        txid: t["txid"].as_str().unwrap_or("").into(),
                        raw_bytes,
                        fee_atomic,
                        burn_atomic: t["burn_atomic"].as_str().unwrap_or("0").into(),
                        fee_per_byte,
                        input_count: t["input_count"].as_u64().unwrap_or(0) as usize,
                        output_count: t["output_count"].as_u64().unwrap_or(0) as usize,
                        received_unix_ms: t["admitted_unix_ms"].as_u64().unwrap_or(0),
                        confirmations: 0,
                        state: "mempool_pending".into(),
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(MempoolTxsPageDto {
        total: v["tx_count"].as_u64().unwrap_or(0) as usize,
        offset,
        limit: lim,
        items,
    })
}

pub async fn trigger_node_prune(cfg: &ConnectionConfig, keep_blocks: u64) -> Result<serde_json::Value, String> {
    if keep_blocks < 512 {
        return Err("retain at least 512 blocks".into());
    }
    let tok = cfg
        .bearer_token
        .as_deref()
        .ok_or("a local node token is required for pruning")?;
    let body = serde_json::to_vec(&serde_json::json!({ "keep_blocks": keep_blocks }))
        .map_err(|e| e.to_string())?;
    let (code, resp) = http_loopback_raw(
        cfg.api_addr,
        "POST",
        "/v1/storage/prune",
        Some(tok),
        Some("application/json"),
        &body,
        Duration::from_secs(15),
    )
    .await?;
    if code != 200 {
        return Err(format_http_error(code, &resp));
    }
    serde_json::from_str(&resp).map_err(|e| e.to_string())
}

pub async fn fetch_all_owner_utxos(
    api_addr: SocketAddr,
    owner: Hash384,
) -> Result<(Hash384, u64, u64, Vec<(OutPoint, upow_consensus::UtxoRecord)>), String> {
    fetch_all_owner_utxos_with_mempool(api_addr, owner, false).await
}

pub async fn fetch_spendable_owner_utxos(
    api_addr: SocketAddr,
    owner: Hash384,
) -> Result<(Hash384, u64, u64, Vec<(OutPoint, upow_consensus::UtxoRecord)>), String> {
    fetch_all_owner_utxos_with_mempool(api_addr, owner, true).await
}

pub async fn fetch_all_owner_utxos_with_mempool(
    api_addr: SocketAddr,
    owner: Hash384,
    include_mempool: bool,
) -> Result<(Hash384, u64, u64, Vec<(OutPoint, upow_consensus::UtxoRecord)>), String> {
    let owner_hex = owner.to_hex();
    let mp_qs = if include_mempool { "&include_mempool=true" } else { "" };
    'retry: for _attempt in 0..3 {
        let mut cursor: Option<String> = None;
        let mut pinned_tip: Option<Hash384> = None;
        let mut pinned_sv: Option<u64> = None;
        let mut out = Vec::new();
        loop {
            let path = match &cursor {
                None => format!("/v1/owners/{owner_hex}/utxos?limit=256{mp_qs}"),
                Some(c) => format!("/v1/owners/{owner_hex}/utxos?limit=256&cursor={c}{mp_qs}"),
            };
            let (code, body) =
                http_loopback_raw(api_addr, "GET", &path, None, None, b"", Duration::from_secs(5))
                    .await?;
            if code == 409 {
                continue 'retry;
            }
            if code != 200 {
                return Err(format_http_error(code, &body));
            }
            let pv: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
            let tip_h = pv["tip_height"].as_u64().unwrap_or(0);
            let sv = pv["state_version"].as_u64().unwrap_or(0);
            let tip_id = Hash384::from_hex(pv["tip_id"].as_str().unwrap_or(&"0".repeat(96)))
                .map_err(|e| e.to_string())?;
            if let (Some(pt), Some(psv)) = (pinned_tip, pinned_sv) {
                if pt != tip_id || psv != sv {
                    continue 'retry;
                }
            } else {
                pinned_tip = Some(tip_id);
                pinned_sv = Some(sv);
            }
            if let Some(arr) = pv["items"].as_array() {
                for item in arr {
                    let txid = Hash384::from_hex(item["txid"].as_str().unwrap_or(""))
                        .map_err(|e| e.to_string())?;
                    let vout = item["vout"].as_u64().unwrap_or(0) as u32;
                    let amount: u64 = item["amount_atomic"]
                        .as_str()
                        .unwrap_or("0")
                        .parse()
                        .map_err(|e: std::num::ParseIntError| e.to_string())?;
                    let ch = item["created_height"].as_u64().unwrap_or(0);
                    let cb = item["is_coinbase"].as_bool().unwrap_or(false);
                    out.push((
                        OutPoint {
                            txid,
                            output_index: vout,
                        },
                        upow_consensus::UtxoRecord {
                            amount,
                            owner,
                            created_height: ch,
                            is_coinbase: cb,
                        },
                    ));
                }
            }
            match pv["next_cursor"].as_str() {
                Some(nc) if !nc.is_empty() => cursor = Some(nc.to_string()),
                _ => return Ok((tip_id, tip_h, sv, out)),
            }
        }
    }
    Err("HTTP 409 stale_cursor: state changed repeatedly during pagination".into())
}

pub async fn fetch_wallet_balance(
    cfg: &ConnectionConfig,
    address: &str,
) -> Result<WalletBalanceDto, String> {
    let owner = decode_owner_address(AddressNetwork::active(), address.trim())
        .map_err(|e| e.to_string())?;
    let (tip_id, tip_h, sv, utxos) = fetch_all_owner_utxos(cfg.api_addr, owner).await?;
    let bal = compute_balance(tip_id, tip_h, &utxos);
    Ok(WalletBalanceDto {
        address: address.trim().to_string(),
        owner_hex: owner.to_hex(),
        tip_id: tip_id.to_hex(),
        tip_height: tip_h.to_string(),
        state_version: sv.to_string(),
        total_confirmed_atomic: bal.total_confirmed_atomic.to_string(),
        mature_spendable_atomic: bal.mature_spendable_atomic.to_string(),
        immature_coinbase_atomic: bal.immature_coinbase_atomic.to_string(),
        utxo_count: bal.utxo_count,
        complete_snapshot: true,
    })
}

pub async fn fetch_wallet_activity(
    cfg: &ConnectionConfig,
    address: &str,
    direction: &str,
    offset: u32,
) -> Result<serde_json::Value, String> {
    fetch_wallet_activity_with_explorer(
        cfg,
        SocketAddr::from(([127, 0, 0, 1], 48800)),
        address,
        direction,
        offset,
    )
    .await
}

pub async fn fetch_wallet_activity_with_explorer(
    cfg: &ConnectionConfig,
    explorer_addr: SocketAddr,
    address: &str,
    direction: &str,
    offset: u32,
) -> Result<serde_json::Value, String> {
    let address = address.trim();
    let owner = decode_owner_address(AddressNetwork::active(), address).map_err(|e| e.to_string())?;
    if !address.bytes().all(|b| b.is_ascii_alphanumeric())
        || !matches!(direction, "all" | "incoming" | "outgoing" | "reward")
    {
        return Err("Invalid history query.".into());
    }
    match http_loopback_get(
        explorer_addr,
        &format!("/api/search?q={address}&offset={offset}&direction={direction}"),
        Duration::from_secs(5),
    )
    .await
    {
        Ok((200, body)) => {
            let mut activity: serde_json::Value =
                serde_json::from_str(&body).map_err(|e| e.to_string())?;
            let height = activity["tip_height"]
                .as_u64()
                .ok_or("Refresh archive history.")?;
            let id = activity["tip_id"]
                .as_str()
                .ok_or("Archive tip missing.")?;
            let node_header = fetch_header(cfg, &height.to_string()).await?;
            if node_header.block_id != id {
                return Err(
                    "Local Explorer and connected node report different chains.".into(),
                );
            }
            if let Some(obj) = activity.as_object_mut() {
                obj.insert(
                    "source".into(),
                    serde_json::Value::String("local_explorer_archive".into()),
                );
                obj.insert("verified_with_node".into(), serde_json::Value::Bool(true));
            }
            return Ok(activity);
        }
        Ok((code, body)) => {
            return Err(format_http_error(code, &body));
        }
        Err(_) => {
            // Explorer offline: fall back to connected node's verified owner activity endpoint.
        }
    }

    let owner_hex = owner.to_hex();
    let (code, body) = http_loopback_get(
        cfg.api_addr,
        &format!("/v1/owners/{owner_hex}/activity?direction={direction}&offset={offset}&limit=50"),
        Duration::from_secs(8),
    )
    .await
    .map_err(|_| {
        "Local Explorer offline and node history unavailable. Balance and transfer preparation still use the connected node.".to_string()
    })?;
    if code == 404 {
        return Err(
            "Local Explorer offline. The current node lacks this history endpoint. Balance and transfer preparation remain available.".into(),
        );
    }
    if code != 200 {
        return Err(format_http_error(code, &body));
    }
    let mut activity: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    if let Some(obj) = activity.as_object_mut() {
        obj.entry("source".to_string())
            .or_insert_with(|| serde_json::Value::String("node_verified".into()));
        obj.insert("verified_with_node".into(), serde_json::Value::Bool(true));
    }
    Ok(activity)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FeeTierEstimateDto {
    pub framed_bytes: usize,
    pub min_consensus_uni: u64,
    pub economy_uni: u64,
    pub normal_uni: u64,
    pub priority_uni: u64,
    pub occupancy_pct: u8,
    pub note: String,
}

/// O02: exact framed-size quoting helper using `framed_v1_tx_len` & `effective_min_fee`.
pub fn quote_exact_tx_bytes(num_inputs: usize, num_outputs: usize, has_change: bool) -> usize {
    upow_wallet::framed_v1_tx_len(num_inputs.max(1), num_outputs + usize::from(has_change))
}

pub async fn fetch_mempool_fee_tiers(
    api_addr: SocketAddr,
    framed_bytes: usize,
) -> FeeTierEstimateDto {
    let min_possible = upow_wallet::framed_v1_tx_len(1, 1);
    let clamped = framed_bytes.max(min_possible).min(upow_primitives::MAX_TX_FRAME_BYTES);
    if let Ok((200, body)) = http_loopback_get(
        api_addr,
        &format!("/v1/mempool/fee-tiers?bytes={clamped}"),
        Duration::from_secs(3),
    )
    .await
    {
        if let Ok(dto) = serde_json::from_str::<FeeTierEstimateDto>(&body) {
            return dto;
        }
    }
    let (num, den) = fetch_mempool_fee_policy(api_addr).await;
    let min_f = upow_wallet::effective_min_fee(clamped, num, den);
    FeeTierEstimateDto {
        framed_bytes: clamped,
        min_consensus_uni: min_f,
        economy_uni: min_f,
        normal_uni: min_f,
        priority_uni: min_f,
        occupancy_pct: 0,
        note: "Fallback estimate from connected node fee policy.".into(),
    }
}

pub async fn fetch_mempool_fee_policy(api_addr: SocketAddr) -> (u64, u64) {
    let default_policy = (1u64, upow_primitives::FEE_QUANTUM_BYTES as u64);
    let Ok((200, body)) =
        http_loopback_get(api_addr, "/v1/mempool/status", Duration::from_secs(3)).await
    else {
        return default_policy;
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) else {
        return default_policy;
    };
    let num = v["min_fee_per_byte_num"].as_u64().unwrap_or(0);
    let den = v["min_fee_per_byte_den"].as_u64().unwrap_or(1).max(1);
    if num > 0 {
        (num, den)
    } else {
        default_policy
    }
}

pub async fn prepare_unsigned_plan(
    cfg: &ConnectionConfig,
    sender_address: &str,
    recipient_address: &str,
    amount_s: &str,
    fee_s: &str,
    burn_s: &str,
    out_plan_path: Option<String>,
) -> Result<TransferPreviewDto, String> {
    let sender = decode_owner_address(AddressNetwork::active(), sender_address.trim())
        .map_err(|e| e.to_string())?;
    let amount = parse_upow_atomic(amount_s).map_err(|e| e.to_string())?;
    let burn = parse_upow_atomic(burn_s).map_err(|e| e.to_string())?;
    let (tip_id, tip_h, sv, utxos) = fetch_spendable_owner_utxos(cfg.api_addr, sender).await?;
    let fee_trimmed = fee_s.trim();
    let plan = if burn == 0 && (fee_trimmed.is_empty() || fee_trimmed.eq_ignore_ascii_case("auto")) {
        let (policy_num, policy_den) = fetch_mempool_fee_policy(cfg.api_addr).await;
        upow_wallet::prepare_plan_v2(
            AddressNetwork::active(),
            Hash256(ACTIVE_CHAIN_ID_BYTES),
            tip_h,
            &utxos,
            sender,
            upow_wallet::PlanIntent::Send,
            &[(recipient_address.trim().to_string(), amount)],
            0,
            None,
            policy_num,
            policy_den,
        )
        .map_err(|e| e.to_string())?
    } else {
        let fee = parse_upow_atomic(fee_s).map_err(|e| e.to_string())?;
        prepare_transfer_plan(
            AddressNetwork::active(),
            Hash256(ACTIVE_CHAIN_ID_BYTES),
            tip_h,
            &utxos,
            sender,
            recipient_address.trim(),
            amount,
            fee,
            burn,
        )
        .map_err(|e| e.to_string())?
    };
    let json = serde_json::to_string_pretty(&plan).map_err(|e| e.to_string())?;
    if let Some(p) = out_plan_path.filter(|s| !s.trim().is_empty()) {
        let dest = PathBuf::from(p.trim());
        if dest.exists() {
            return Err("destination plan file already exists (no-clobber)".into());
        }
        let parent = dest.parent().filter(|x| !x.as_os_str().is_empty()).unwrap_or(Path::new("."));
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let mut tmp = tempfile::Builder::new()
            .prefix("upow-plan-")
            .suffix(".tmp")
            .tempfile_in(parent)
            .map_err(|e| e.to_string())?;
        tmp.as_file_mut().write_all(json.as_bytes()).map_err(|e| e.to_string())?;
        tmp.as_file_mut().sync_all().map_err(|e| e.to_string())?;
        tmp.persist_noclobber(&dest).map_err(|e| e.error.to_string())?;
    }
    Ok(TransferPreviewDto {
        plan_json: json,
        recipient_address: plan.recipient_address,
        send_amount_atomic: plan.send_amount.to_string(),
        fee_atomic: plan.fee.to_string(),
        burn_atomic: plan.burn.to_string(),
        change_amount_atomic: plan.change_amount.to_string(),
        input_count: plan.inputs.len(),
        state_version: sv.to_string(),
        tip_id: tip_id.to_hex(),
    })
}

/// Cryptographically binds a signed transfer packet to the EXACT unsigned transfer plan
/// shown to the user: network, chain_id, sender, every input, every output (recipient + change),
/// fee, burn, ML-DSA-44 signature, txid, and witness_id.
pub fn verify_signed_packet_against_plan(
    raw_json: &str,
    plan: &UnsignedTransferPlan,
) -> Result<(Vec<u8>, String, String), String> {
    if plan.network != "ut2" && plan.network != "testnet" {
        return Err("plan network is not testnet".into());
    }
    let expected_chain = Hash256(ACTIVE_CHAIN_ID_BYTES);
    if plan.chain_id_hex != expected_chain.to_hex() {
        return Err("plan chain_id does not match UPOW-TESTNET-2".into());
    }
    let recs = plan.effective_recipients().map_err(|e| e.to_string())?;
    let mut expected_outputs: Vec<(Hash384, u64)> = Vec::with_capacity(recs.len() + 1);
    for r in &recs {
        let ro = decode_owner_address(AddressNetwork::active(), &r.address)
            .map_err(|e| format!("invalid plan recipient address: {e}"))?;
        let rh = Hash384::from_hex(&r.owner_hex)
            .map_err(|e| format!("invalid plan recipient_owner_hex: {e}"))?;
        if ro != rh {
            return Err("plan recipient address does not match recipient_owner_hex".into());
        }
        expected_outputs.push((ro, r.amount));
    }
    let sender_owner = Hash384::from_hex(&plan.change_owner_hex)
        .map_err(|e| format!("invalid plan change_owner_hex: {e}"))?;

    let pkt: SignedTransferPacket =
        serde_json::from_str(raw_json).map_err(|_| "invalid signed packet JSON".to_string())?;
    let tx_bytes = hex::decode(&pkt.raw_tx_hex).map_err(|_| "invalid raw_tx_hex".to_string())?;
    let mut reader = ByteReader::new(&tx_bytes);
    let tx = Transaction::decode_from_reader(&mut reader).map_err(|e| e.to_string())?;
    if reader.remaining() != 0 {
        return Err("trailing bytes in signed transaction".into());
    }
    let TxBody::Normal(ref nb) = tx.body else {
        return Err("coinbase transaction cannot be submitted".into());
    };
    if nb.chain_id != expected_chain {
        return Err("wrong chain_id in signed transaction".into());
    }
    if nb.fee != plan.fee {
        return Err("signed tx fee does not match prepared plan".into());
    }
    if nb.burn != plan.burn {
        return Err("signed tx burn does not match prepared plan".into());
    }
    if pkt.fee != plan.fee || pkt.burn != plan.burn {
        return Err("signed packet fee/burn metadata does not match prepared plan".into());
    }

    // Exact inputs binding (same count, exact OutPoints, same sender owner)
    if nb.inputs.len() != plan.inputs.len() || plan.inputs.is_empty() {
        return Err("signed tx input count does not match prepared plan".into());
    }
    let mut input_records = Vec::with_capacity(plan.inputs.len());
    for (i, pi) in plan.inputs.iter().enumerate() {
        let exp_txid =
            Hash384::from_hex(&pi.txid_hex).map_err(|e| format!("bad plan input txid: {e}"))?;
        let exp_owner =
            Hash384::from_hex(&pi.owner_hex).map_err(|e| format!("bad plan input owner: {e}"))?;
        if exp_owner != sender_owner {
            return Err("plan input owner does not match sender owner".into());
        }
        if nb.inputs[i].outpoint.txid != exp_txid
            || nb.inputs[i].outpoint.output_index != pi.output_index
        {
            return Err("signed tx inputs do not match prepared plan".into());
        }
        input_records.push(InputRecord {
            amount: pi.amount,
            owner: exp_owner,
            created_height: pi.created_height,
            is_coinbase: pi.is_coinbase,
        });
    }

    // Exact outputs binding (all recipients + optional change; 0 outputs for full Burn!)
    if plan.change_amount > 0 {
        expected_outputs.push((sender_owner, plan.change_amount));
    }
    if nb.outputs.len() != expected_outputs.len() {
        return Err("signed tx output count does not match prepared plan".into());
    }
    for (i, (exp_owner, exp_amt)) in expected_outputs.iter().enumerate() {
        if nb.outputs[i].owner != *exp_owner || nb.outputs[i].amount != *exp_amt {
            return Err("signed tx outputs do not match prepared plan".into());
        }
    }

    // Exact sender authorization group & Pure ML-DSA-44 signature verification
    let body_b = tx.body.encode().map_err(|e| e.to_string())?;
    let wit_b = tx.witness.encode_for(false).map_err(|e| e.to_string())?;
    if tx.witness.groups.len() != 1 {
        return Err("expected exactly 1 authorization group matching plan sender".into());
    }
    let grp = &tx.witness.groups[0];
    if owner_commitment(&grp.public_key) != sender_owner {
        return Err("signed tx signer public key does not match plan sender".into());
    }
    let pk = MlDsa44PublicKey::from_raw(grp.public_key)
        .map_err(|_| "invalid ML-DSA-44 public key in witness".to_string())?;
    let msg = auth_message(&body_b, &input_records, 0);
    if !pk.verify_pure(&msg.0, &MlDsa44Signature(grp.signature)) {
        return Err("ML-DSA-44 signature verification failed against plan inputs".into());
    }

    let tid = tx_id(&body_b).to_hex();
    let wid = witness_id(&body_b, &wit_b).to_hex();
    if tid != pkt.txid_hex || wid != pkt.witness_id_hex {
        return Err("signed packet txid/witness_id mismatch".into());
    }
    Ok((tx_bytes, tid, wid))
}

pub async fn submit_verified_tx_bytes(
    cfg: &ConnectionConfig,
    tx_bytes: Vec<u8>,
    tid: String,
    wid: String,
) -> Result<SignedSubmitResultDto, String> {
    match http_loopback_raw_with_headers(
        cfg.api_addr,
        "POST",
        "/v1/tx/submit",
        cfg.bearer_token.as_deref(),
        Some("application/octet-stream"),
        &tx_bytes,
        Duration::from_secs(10),
    )
    .await
    {
        Ok((code, retry_after, body)) => {
            if code == 0 {
                return Ok(SignedSubmitResultDto {
                    status: "ambiguous_timeout".into(),
                    txid: Some(tid),
                    witness_id: Some(wid),
                    http_status: None,
                    retry_after_secs: None,
                    message: "Empty or malformed HTTP status from node; outcome pending reconciliation.".into(),
                });
            }
            let outcome = upow_wallet::receipt::classify_submit_response(
                code,
                retry_after.as_deref(),
                &body,
                &tid,
                &wid,
                false,
            );
            Ok(match outcome {
                upow_wallet::receipt::SubmitOutcome::Accepted(r) => SignedSubmitResultDto {
                    status: "mempool_accepted".into(),
                    txid: Some(r.txid),
                    witness_id: Some(r.witness_id),
                    http_status: Some(code),
                    retry_after_secs: None,
                    message: format!(
                        "Accepted by mempool (verified receipt: {} B, fee {} uni, tip #{})",
                        r.raw_bytes, r.fee, r.tip_height
                    ),
                },
                upow_wallet::receipt::SubmitOutcome::AlreadyKnown {
                    txid,
                    witness_id,
                    message,
                } => SignedSubmitResultDto {
                    status: "mempool_accepted".into(),
                    txid: Some(txid),
                    witness_id: Some(witness_id),
                    http_status: Some(code),
                    retry_after_secs: None,
                    message: format!("Already known by mempool: {message}"),
                },
                upow_wallet::receipt::SubmitOutcome::RateLimited {
                    retry_after_secs,
                    message,
                } => SignedSubmitResultDto {
                    status: "rate_limited".into(),
                    txid: Some(tid),
                    witness_id: Some(wid),
                    http_status: Some(429),
                    retry_after_secs,
                    message: format!(
                        "Rate limited (HTTP 429). Reservation preserved; do not auto-retry. {message}"
                    ),
                },
                upow_wallet::receipt::SubmitOutcome::Uncertain {
                    reason,
                    txid,
                    witness_id,
                    http_status,
                } => SignedSubmitResultDto {
                    status: "ambiguous_timeout".into(),
                    txid: Some(txid),
                    witness_id: Some(witness_id),
                    http_status,
                    retry_after_secs: None,
                    message: format!(
                        "Submission outcome uncertain (reservation preserved, no auto-retry): {reason}"
                    ),
                },
                upow_wallet::receipt::SubmitOutcome::ExplicitRejected {
                    http_status,
                    code: err_code,
                    message,
                } => SignedSubmitResultDto {
                    status: "rejected".into(),
                    txid: Some(tid),
                    witness_id: Some(wid),
                    http_status: Some(http_status),
                    retry_after_secs: None,
                    message: format!("Rejected (HTTP {http_status} {err_code}): {message}"),
                },
            })
        }
        Err(e) if e.contains("timeout") || e.contains("disconnected") => {
            Ok(SignedSubmitResultDto {
                status: "ambiguous_timeout".into(),
                txid: Some(tid),
                witness_id: Some(wid),
                http_status: None,
                retry_after_secs: None,
                message: format!(
                    "Submission transport uncertain ({e}). Reservation preserved; no automatic retry."
                ),
            })
        }
        Err(e) => Err(e),
    }
}

/// Verifies a signed packet strictly in Rust against the full prepared plan before submitting to
/// loopback API. Refuses submission if no plan is bound. Never auto-retries on ambiguous timeout!
pub async fn verify_and_submit_signed_tx(
    cfg: &ConnectionConfig,
    signed_file_path: &str,
    plan: &UnsignedTransferPlan,
) -> Result<SignedSubmitResultDto, String> {
    let raw_json = read_regular_file_capped(signed_file_path, MAX_SIGNED_PACKET_BYTES)
        .map_err(|e| format!("failed to read signed packet: {e}"))?;
    let (tx_bytes, tid, wid) = verify_signed_packet_against_plan(&raw_json, plan)?;
    submit_verified_tx_bytes(cfg, tx_bytes, tid, wid).await
}

fn map_telemetry(t: upow_ipc::MinerTelemetry) -> MinerTelemetryDto {
    MinerTelemetryDto {
        state: serde_json::to_value(t.state)
            .ok()
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .unwrap_or_default(),
        pause_reason: t.pause_reason,
        mode: serde_json::to_value(t.mode)
            .ok()
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .unwrap_or_default(),
        payout_address: t.payout_address,
        scratch_count_total: t.scratch_count_total,
        scratch_count_miner: t.scratch_count_miner,
        worker_threads: t.worker_threads,
        attempts_total: t.attempts_total.to_string(),
        hashes_per_sec: t.hashes_per_sec,
        job_id: t.job_id,
        job_age_ms: t.job_age_ms.to_string(),
        found_blocks: t.found_blocks.to_string(),
        accepted_blocks: t.accepted_blocks.to_string(),
        rejected_candidates: t.rejected_candidates.to_string(),
        stale_jobs: t.stale_jobs.to_string(),
        pow_queue_depth: t.pow_queue_depth,
        verify_wait_p95_ms: t.verify_wait_p95_ms.to_string(),
        cpu_duty_pct: t.cpu_duty_pct,
        memory_pressure: t.memory_pressure,
        thermal_status: t.thermal_status,
        power_source: t.power_source,
        node_connected: t.node_connected,
        active_height: t.active_height.to_string(),
        last_error: t.last_error,
        updated_at_unix: t.updated_at_unix.to_string(),
    }
}

async fn miner_ipc_call(
    cfg: &ConnectionConfig,
    req: MinerCtrlRequest,
) -> Result<MinerTelemetryDto, String> {
    let ep = cfg
        .miner_ctrl_endpoint
        .as_deref()
        .ok_or("miner control IPC endpoint not configured")?;
    let tok = cfg
        .miner_ctrl_token
        .as_deref()
        .ok_or("miner control IPC token file not configured")?;
    let mut stream = ipc_connect(ep).await.map_err(|e| e.to_string())?;
    ipc_write_frame(
        &mut stream,
        &IpcEnvelope::new(
            1,
            MinerCtrlRequest::Hello {
                channel: CHANNEL_MINER_CTRL.into(),
                auth_token: tok.to_string(),
                client_name: "upow-desktop".into(),
            },
        ),
        DEFAULT_IPC_TIMEOUT,
    )
    .await
    .map_err(|e| e.to_string())?;
    let ack: IpcEnvelope<MinerCtrlResponse> = ipc_read_frame(&mut stream, DEFAULT_IPC_TIMEOUT)
        .await
        .map_err(|e| e.to_string())?;
    if !matches!(ack.payload, MinerCtrlResponse::HelloAck { .. }) {
        return Err("miner IPC authentication failed".into());
    }
    ipc_write_frame(&mut stream, &IpcEnvelope::new(2, req), DEFAULT_IPC_TIMEOUT)
        .await
        .map_err(|e| e.to_string())?;
    let resp: IpcEnvelope<MinerCtrlResponse> = ipc_read_frame(&mut stream, DEFAULT_IPC_TIMEOUT)
        .await
        .map_err(|e| e.to_string())?;
    match resp.payload {
        MinerCtrlResponse::Status(t) | MinerCtrlResponse::Ack(t) => Ok(map_telemetry(t)),
        MinerCtrlResponse::Error(e) => Err(format!("{:?}: {}", e.code, e.message)),
        _ => Err("unexpected miner IPC response".into()),
    }
}

pub async fn fetch_miner_status(cfg: &ConnectionConfig) -> Result<MinerTelemetryDto, String> {
    miner_ipc_call(cfg, MinerCtrlRequest::GetStatus).await
}

pub async fn control_miner(
    cfg: &ConnectionConfig,
    action: &str,
    payout_address: Option<String>,
    mode: Option<String>,
    cpu_duty_pct: Option<u8>,
    threads: Option<u16>,
) -> Result<MinerTelemetryDto, String> {
    let parsed_mode = match mode.as_deref() {
        Some("multi_scratch") | Some("multi-scratch") | Some("multi") => {
            Some(MiningMode::MultiScratch)
        }
        Some("two_scratch") | Some("two-scratch") => Some(MiningMode::TwoScratch),
        Some("single_scratch") | Some("single-scratch") => Some(MiningMode::SingleScratch),
        _ => None,
    };
    let req = match action {
        "start" => MinerCtrlRequest::StartSession {
            payout_address: payout_address.ok_or("payout address required")?,
            mode: parsed_mode,
            cpu_duty_pct,
            threads,
        },
        "pause" => MinerCtrlRequest::PauseSession {
            reason: Some("user_paused".into()),
        },
        "resume" => MinerCtrlRequest::ResumeSession,
        "stop" => MinerCtrlRequest::StopSession,
        other => return Err(format!("unknown action '{other}'")),
    };
    miner_ipc_call(cfg, req).await
}
