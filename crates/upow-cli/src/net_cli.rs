//! Online node, API client, and encrypted wallet CLI commands.
//!
//! Security rules:
//! - Wallet passphrases are read from `--passphrase-file` or stdin — NEVER accepted via CLI argv.
//! - API client connects strictly to loopback addresses.
//! - `node run` binds loopback P2P/API by default and rejects non-loopback API bind.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::Duration;

use upow_api::{start_api_server, ApiConfig};
use upow_crypto::{
    agility::PolicyFloorState,
    auth_message,
    mldsa87::{MlDsa87KeyPair, MlDsa87PublicKey},
    release_manifest::{
        commit_release_floor_with_digest, reject_duplicate_json_keys, sha384_bytes_hex, sign_manifest_bytes,
        verify_artifact_file, verify_release_manifest, ReleaseVerifyRequest,
        MAX_RELEASE_MANIFEST_BYTES,
    },
    tx_id, witness_id, InputRecord, MlDsa44PublicKey, MlDsa44Signature,
};
use upow_ipc::{
    connect as ipc_connect, read_frame as ipc_read_frame, read_token_file,
    write_frame as ipc_write_frame, IpcEnvelope, MinerCtrlRequest, MinerCtrlResponse, MiningMode,
    CHANNEL_MINER_CTRL, DEFAULT_IPC_TIMEOUT,
};
use upow_miner::{MinerConfig, RunningMiner};
use upow_node::{start_miner_ipc_server, NodeConfig, NodeIdentity, RunningNode};
use upow_primitives::{
    ByteReader, Hash256, Hash384, OutPoint, Transaction, TxBody, ACTIVE_CHAIN_ID_BYTES,
    DEFAULT_P2P_PORT, MAX_TX_ITEMS,
};
use upow_storage::StorageProfile;
use upow_wallet::{
    backup_keystore_noclobber, compute_balance, format_upow_atomic, parse_upow_atomic,
    prepare_plan_v2, prepare_transfer_plan,
    receipt::{classify_submit_response, SubmitOutcome},
    restore_keystore_noclobber, sign_transfer_plan, simulate_plan_with_context, AddressNetwork,
    PlanIntent, SignedTransferPacket, SimulationContext, UnsignedTransferPlan, WalletKeystore,
};

const MAX_SUBMIT_FILE_BYTES: u64 = 512 * 1024;
const MAX_SUBMIT_RESP_BYTES: u64 = 256 * 1024;
const MAX_STATUS_RESP_BYTES: u64 = 1024 * 1024;

fn get_flag(args: &[String], name: &str) -> Option<String> {
    let mut i = 0;
    while i + 1 < args.len() {
        if args[i] == name {
            return Some(args[i + 1].clone());
        }
        i += 1;
    }
    None
}

fn get_all_flags(args: &[String], name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < args.len() {
        if args[i] == name {
            out.push(args[i + 1].clone());
            i += 2;
        } else {
            i += 1;
        }
    }
    out
}

fn has_flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

fn require_flag(args: &[String], name: &str) -> Result<String, String> {
    get_flag(args, name).ok_or_else(|| format!("missing required flag {name}"))
}

fn parse_addr(s: &str) -> Result<SocketAddr, String> {
    // Support both `127.0.0.1:4101` and libp2p-style `/ip4/127.0.0.1/tcp/4101`
    if let Some(rest) = s.strip_prefix("/ip4/") {
        let mut parts = rest.split('/');
        let ip = parts.next().ok_or("invalid multiaddr")?;
        let proto = parts.next().ok_or("invalid multiaddr")?;
        let port = parts.next().ok_or("invalid multiaddr")?;
        if proto != "tcp" {
            return Err("only tcp multiaddrs supported".into());
        }
        return format!("{ip}:{port}")
            .parse()
            .map_err(|e: std::net::AddrParseError| e.to_string());
    }
    s.parse()
        .map_err(|e: std::net::AddrParseError| format!("invalid socket address '{s}': {e}"))
}

fn read_passphrase(args: &[String]) -> Result<Vec<u8>, String> {
    if has_flag(args, "--passphrase") {
        return Err(
            "passing --passphrase on CLI argv is forbidden; use --passphrase-file or stdin".into(),
        );
    }
    let raw = if let Some(p) = get_flag(args, "--passphrase-file") {
        std::fs::read_to_string(&p).map_err(|e| format!("failed to read passphrase file: {e}"))?
    } else {
        eprint!("Passphrase: ");
        let _ = io::stderr().flush();
        let mut line = String::new();
        io::stdin()
            .read_line(&mut line)
            .map_err(|e| format!("stdin read failed: {e}"))?;
        line
    };
    let trimmed = raw.trim_end_matches(['\r', '\n']);
    if trimmed.is_empty() {
        return Err("passphrase cannot be empty".into());
    }
    Ok(trimmed.as_bytes().to_vec())
}

fn http_request_loopback_full(
    addr: SocketAddr,
    method: &str,
    path: &str,
    bearer: Option<&str>,
    content_type: Option<&str>,
    body: &[u8],
    max_resp_bytes: u64,
) -> Result<(u16, Option<String>, String), String> {
    if !addr.ip().is_loopback() {
        return Err("API client only connects to loopback addresses".into());
    }
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
        .map_err(|e| format!("connect {addr} failed: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));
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
    stream
        .write_all(req.as_bytes())
        .map_err(|e| e.to_string())?;
    stream.write_all(body).map_err(|e| e.to_string())?;
    let mut resp = Vec::new();
    stream
        .take(max_resp_bytes.saturating_add(1))
        .read_to_end(&mut resp)
        .map_err(|e| e.to_string())?;
    if (resp.len() as u64) > max_resp_bytes {
        return Err(format!("HTTP response exceeded limit ({max_resp_bytes} bytes)"));
    }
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
    let mut retry_after: Option<String> = None;
    for line in lines {
        if let Some((name, val)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("retry-after") {
                retry_after = Some(val.trim().to_string());
            }
        }
    }
    Ok((code, retry_after, body_s))
}

fn http_request_loopback(
    addr: SocketAddr,
    method: &str,
    path: &str,
    bearer: Option<&str>,
    content_type: Option<&str>,
    body: &[u8],
) -> Result<(u16, String), String> {
    let (code, _ra, body_s) = http_request_loopback_full(
        addr,
        method,
        path,
        bearer,
        content_type,
        body,
        16 * 1024 * 1024,
    )?;
    Ok((code, body_s))
}

fn read_file_bounded_bytes(path: &Path, max_bytes: u64) -> Result<Vec<u8>, String> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| format!("cannot stat '{}': {e}", path.display()))?;
    if !meta.file_type().is_file() {
        return Err(format!("path '{}' is not a regular file", path.display()));
    }
    if meta.len() > max_bytes {
        return Err(format!(
            "file '{}' exceeds max size ({} > {max_bytes} bytes)",
            path.display(),
            meta.len()
        ));
    }
    let f = std::fs::File::open(path)
        .map_err(|e| format!("cannot open '{}': {e}", path.display()))?;
    let mut buf = Vec::with_capacity(meta.len().min(max_bytes) as usize);
    f.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|e| format!("failed reading '{}': {e}", path.display()))?;
    if (buf.len() as u64) > max_bytes {
        return Err(format!(
            "file '{}' exceeds max size (>{max_bytes} bytes)",
            path.display()
        ));
    }
    Ok(buf)
}

fn decode_key_material(path: &Path, expected_raw_len: usize, label: &str) -> Result<Vec<u8>, String> {
    let raw = read_file_bounded_bytes(path, (expected_raw_len as u64) * 3 + 256)?;
    if raw.len() == expected_raw_len {
        return Ok(raw);
    }
    let text = std::str::from_utf8(&raw)
        .map_err(|_| format!("{label} must be {expected_raw_len} raw bytes or hex-encoded text"))?;
    let decoded = hex::decode(text.trim())
        .map_err(|_| format!("{label} hex decode failed"))?;
    if decoded.len() != expected_raw_len {
        return Err(format!(
            "{label} length mismatch: expected {expected_raw_len} bytes, got {}",
            decoded.len()
        ));
    }
    Ok(decoded)
}

pub fn run_node_cmd(args: &[String], profile: StorageProfile) -> Result<(), String> {
    if args.is_empty() {
        return Err("expected `node run` or `node status`".into());
    }
    match args[0].as_str() {
        "status" => {
            let api_addr = parse_addr(&require_flag(&args[1..], "--api")?)?;
            let (code, body) =
                http_request_loopback(api_addr, "GET", "/v1/status", None, None, b"")?;
            if code != 200 {
                return Err(format!("HTTP {code}: {body}"));
            }
            println!("{body}");
            Ok(())
        }
        "identity" => {
            if args.len() < 2 {
                return Err("expected `node identity show` or `node identity rotate`".into());
            }
            let sub = &args[2..];
            let id_path = match get_flag(sub, "--file") {
                Some(f) => PathBuf::from(f),
                None => PathBuf::from(require_flag(sub, "--data-dir")?).join("peer-identity-v2.json"),
            };
            match args[1].as_str() {
                "show" => {
                    let id = NodeIdentity::load_from_file(&id_path).map_err(|e| e.to_string())?;
                    let out = serde_json::json!({
                        "file": id_path.display().to_string(),
                        "format_version": 2,
                        "profile_id": upow_crypto::agility::PROFILE_PEER_ID_MLDSA87_V2,
                        "peer_id_hex": id.peer_id().to_hex(),
                        "key_id_hex": id.key_id().to_hex(),
                        "created_unix": id.created_unix(),
                        "revoked": id.is_revoked(),
                    });
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
                    );
                    Ok(())
                }
                "rotate" => {
                    let backup_dir = match get_flag(sub, "--backup-dir") {
                        Some(b) => PathBuf::from(b),
                        None => id_path
                            .parent()
                            .filter(|p| !p.as_os_str().is_empty())
                            .unwrap_or_else(|| Path::new("."))
                            .join("identity-backups"),
                    };
                    let (old, next) =
                        NodeIdentity::rotate(&id_path, &backup_dir).map_err(|e| e.to_string())?;
                    let out = serde_json::json!({
                        "file": id_path.display().to_string(),
                        "backup_dir": backup_dir.display().to_string(),
                        "profile_id": upow_crypto::agility::PROFILE_PEER_ID_MLDSA87_V2,
                        "previous_peer_id_hex": old.peer_id().to_hex(),
                        "previous_key_id_hex": old.key_id().to_hex(),
                        "peer_id_hex": next.peer_id().to_hex(),
                        "key_id_hex": next.key_id().to_hex(),
                        "created_unix": next.created_unix(),
                    });
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
                    );
                    Ok(())
                }
                other => Err(format!("unknown node identity subcommand '{other}'")),
            }
        }
        "add-peer" => {
            let sub = &args[1..];
            let api = parse_addr(&require_flag(sub, "--api")?)?;
            let address = parse_addr(&require_flag(sub, "--peer")?)?;
            let token = read_token_file(Path::new(&require_flag(sub, "--bearer-token-file")?))
                .map_err(|e| e.to_string())?;
            let body = serde_json::to_vec(&serde_json::json!({"address": address}))
                .map_err(|e| e.to_string())?;
            let (code, result) = http_request_loopback(
                api,
                "POST",
                "/v1/peers/connect",
                Some(&token),
                Some("application/json"),
                &body,
            )?;
            if code != 200 {
                return Err(format!("HTTP {code}: {result}"));
            }
            println!("{result}");
            Ok(())
        }
        "run" => {
            let sub = &args[1..];
            let data_dir = PathBuf::from(require_flag(sub, "--data-dir")?);
            let listen_str = get_flag(sub, "--listen").unwrap_or_else(|| {
        if upow_primitives::PUBLIC_TESTNET {
            format!("127.0.0.1:{}", upow_primitives::DEFAULT_P2P_PORT)
        } else {
            "127.0.0.1:4101".into()
        }
    });
            let listen_addr = parse_addr(&listen_str)?;
            let api_addr = get_flag(sub, "--api").map(|s| parse_addr(&s)).transpose()?;
            let has_archive = has_flag(sub, "--archive");
            let prune_horizon = get_flag(sub, "--prune-horizon")
                .map(|s| s.parse::<u64>().map_err(|e| e.to_string()))
                .transpose()?;
            if has_archive && prune_horizon.is_some() {
                return Err(
                    "--archive and --prune-horizon are mutually exclusive; choose one storage mode"
                        .into(),
                );
            }
            if let Some(keep) = prune_horizon {
                if keep < 512 {
                    return Err(format!("--prune-horizon must be >= 512 (requested {keep})"));
                }
            }
            let archive_enabled = has_archive || prune_horizon.is_none();
            let owner_index_enabled = !has_flag(sub, "--no-owner-index");
            let initial_peers: Result<Vec<SocketAddr>, String> = get_all_flags(sub, "--peer")
                .into_iter()
                .map(|s| parse_addr(&s))
                .collect();
            let initial_peers = initial_peers?;
            let bearer_token = get_flag(sub, "--bearer-token-file")
                .map(|p| {
                    std::fs::read_to_string(p)
                        .map(|s| s.trim().to_string())
                        .map_err(|e| e.to_string())
                })
                .transpose()?;
            let allow_loopback_submit = has_flag(sub, "--allow-loopback-submit");
            if upow_primitives::PUBLIC_TESTNET {
                if allow_loopback_submit || has_flag(sub, "--clock-unix") {
                    return Err("testnet requires authenticated submissions and the system clock".into());
                }
                if bearer_token.as_ref().is_some_and(|t| t.len() < 32 || !t.bytes().all(|b|b.is_ascii_graphic())) {
                    return Err("use a random bearer token of at least 32 printable ASCII characters".into());
                }
                if api_addr.is_some_and(|addr| !addr.ip().is_loopback()) {
                    return Err("testnet API requires a loopback address".into());
                }
            }
            let clock_override_unix = get_flag(sub, "--clock-unix")
                .map(|s| s.parse::<u64>().map_err(|e| e.to_string()))
                .transpose()?
                .map(|t| Arc::new(AtomicU64::new(t)));
            let miner_ipc_ep = get_flag(sub, "--miner-ipc");
            let miner_ipc_tok = get_flag(sub, "--miner-ipc-token-file")
                .map(|p| read_token_file(Path::new(&p)).map_err(|e| e.to_string()))
                .transpose()?;

            let mut cfg = NodeConfig::for_profile(data_dir, listen_addr, profile);
            cfg.archive_enabled = archive_enabled;
            cfg.prune_horizon = prune_horizon;
            cfg.owner_index_enabled = owner_index_enabled;
            cfg.initial_peers = initial_peers;
            cfg.clock_override_unix = clock_override_unix;

            let worker_threads = match profile {
                StorageProfile::Desktop => 4,
                StorageProfile::LowMem1GiB | StorageProfile::Balanced2GiB => 2,
            };
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .worker_threads(worker_threads)
                .build()
                .map_err(|e| e.to_string())?;
            rt.block_on(async move {
                let node = RunningNode::start(cfg).await.map_err(|e| e.to_string())?;
                crate::discovery::start(node.handle.clone());
                println!("network={}",upow_primitives::NETWORK_NAME);
                println!(
                    "NODE_READY p2p={} peer_id={} archive={} owner_index={} profile={}",
                    node.handle.p2p_listen_addr(),
                    hex::encode(node.handle.peer_id().0),
                    node.handle.archive_enabled(),
                    owner_index_enabled,
                    profile.name()
                );
                let api_srv = if let Some(addr) = api_addr {
                    let mut acfg = ApiConfig::loopback_pilot(addr);
                    acfg.bearer_token = bearer_token;
                    acfg.allow_loopback_submit = allow_loopback_submit;
                    let srv = start_api_server(node.handle.clone(), acfg)
                        .await
                        .map_err(|e| e.to_string())?;
                    println!("API_READY http://{}", srv.local_addr);
                    Some(srv)
                } else {
                    None
                };
                let miner_ipc_srv = match (miner_ipc_ep, miner_ipc_tok) {
                    (Some(ep), Some(tok)) => {
                        let srv = start_miner_ipc_server(node.handle.clone(), ep, tok)?;
                        println!("MINER_IPC_READY endpoint={}", srv.endpoint);
                        Some(srv)
                    }
                    (Some(_), None) | (None, Some(_)) => {
                        return Err(
                            "--miner-ipc and --miner-ipc-token-file must be provided together"
                                .into(),
                        );
                    }
                    (None, None) => None,
                };
                let _ = tokio::signal::ctrl_c().await;
                if let Some(m) = miner_ipc_srv {
                    m.abort();
                }
                if let Some(s) = api_srv {
                    s.abort();
                }
                node.handle.shutdown().await;
                Ok(())
            })
        }
        other => Err(format!("unknown node subcommand '{other}'")),
    }
}

struct OwnerUtxoSnapshot {
    tip_id: Hash384,
    tip_height: u64,
    state_version: u64,
    utxos: Vec<(OutPoint, upow_consensus::UtxoRecord)>,
}

/// Fetches ALL owner UTXO pages pinned to a single `(tip_id, state_version)`.
/// Retries cleanly up to 3 times on `409 stale_cursor`; surfaces `501 index_disabled`.
fn fetch_all_owner_utxos(
    api_addr: SocketAddr,
    owner_hex: &str,
    owner: Hash384,
    include_mempool: bool,
) -> Result<OwnerUtxoSnapshot, String> {
    verify_api_network(api_addr)?;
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
            let (code, body) = http_request_loopback(api_addr, "GET", &path, None, None, b"")?;
            if code == 409 {
                continue 'retry;
            }
            if code == 501 {
                return Err(
                    "index_disabled: owner index is disabled on this node (HTTP 501)".into(),
                );
            }
            if code != 200 {
                return Err(format!("HTTP {code}: {body}"));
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
                _ => {
                    return Ok(OwnerUtxoSnapshot {
                        tip_id,
                        tip_height: tip_h,
                        state_version: sv,
                        utxos: out,
                    });
                }
            }
        }
    }
    Err("UTXO snapshot changed repeatedly (HTTP 409 stale_cursor after 3 retries)".into())
}

fn fetch_live_fee_policy(api_addr: SocketAddr) -> (u64, u64, String) {
    let default_policy = (1u64, upow_primitives::FEE_QUANTUM_BYTES as u64);
    match http_request_loopback_full(
        api_addr,
        "GET",
        "/v1/mempool/status",
        None,
        None,
        b"",
        MAX_STATUS_RESP_BYTES,
    ) {
        Ok((200, _, body)) => {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) {
                let num = v["min_fee_per_byte_num"].as_u64().unwrap_or(0);
                let den = v["min_fee_per_byte_den"].as_u64().unwrap_or(1).max(1);
                if num > 0 {
                    return (num, den, "node_mempool_policy".into());
                }
            }
            (default_policy.0, default_policy.1, "protocol_minimum".into())
        }
        _ => (default_policy.0, default_policy.1, "protocol_minimum".into()),
    }
}

/// Validates a `SignedTransferPacket` and its canonical framed `Transaction` locally before any
/// network I/O (O16). Never prints or logs `raw_tx_hex`.
fn validate_signed_packet_local(
    pkt_json: &str,
    optional_plan: Option<&UnsignedTransferPlan>,
) -> Result<(Vec<u8>, SignedTransferPacket, String, String), String> {
    let pkt: SignedTransferPacket =
        serde_json::from_str(pkt_json).map_err(|_| "invalid signed packet JSON".to_string())?;
    let tx_bytes =
        hex::decode(pkt.raw_tx_hex.trim()).map_err(|_| "invalid raw_tx_hex encoding".to_string())?;
    if tx_bytes.is_empty() {
        return Err("signed transaction frame is empty".into());
    }
    let mut reader = ByteReader::new(&tx_bytes);
    let tx = Transaction::decode_from_reader(&mut reader)
        .map_err(|e| format!("invalid transaction encoding: {e}"))?;
    if reader.remaining() != 0 {
        return Err("trailing bytes in signed transaction frame".into());
    }
    let TxBody::Normal(ref nb) = tx.body else {
        return Err("coinbase transaction cannot be submitted".into());
    };
    if upow_primitives::PUBLIC_TESTNET && nb.chain_id != Hash256(ACTIVE_CHAIN_ID_BYTES) {
        return Err("wrong chain_id in signed transaction (expected UPOW-TESTNET-2)".into());
    }
    if nb.inputs.is_empty() || nb.inputs.len() > MAX_TX_ITEMS {
        return Err(format!(
            "transaction input count {} outside 1..={MAX_TX_ITEMS}",
            nb.inputs.len()
        ));
    }
    if nb.outputs.len() > MAX_TX_ITEMS {
        return Err(format!(
            "transaction output count {} exceeds {MAX_TX_ITEMS}",
            nb.outputs.len()
        ));
    }
    let mut seen_ops = std::collections::HashSet::new();
    for inp in &nb.inputs {
        if !seen_ops.insert((inp.outpoint.txid, inp.outpoint.output_index)) {
            return Err("duplicate input outpoint in signed transaction".into());
        }
    }
    let min_fee = upow_primitives::minimum_fee(tx_bytes.len());
    if nb.fee < min_fee {
        return Err(format!(
            "transaction fee {} uni below protocol minimum {min_fee} uni",
            nb.fee
        ));
    }
    if pkt.fee != nb.fee || pkt.burn != nb.burn {
        return Err("signed packet fee/burn metadata mismatches encoded transaction".into());
    }
    if tx.witness.groups.is_empty() {
        return Err("missing ML-DSA-44 authorization group in witness".into());
    }
    for (gi, grp) in tx.witness.groups.iter().enumerate() {
        MlDsa44PublicKey::from_raw(grp.public_key)
            .map_err(|_| format!("invalid ML-DSA-44 public key in witness group {gi}"))?;
        if grp.signature.iter().all(|&b| b == 0) {
            return Err(format!("empty ML-DSA-44 signature in witness group {gi}"));
        }
    }

    let body_b = tx.body.encode().map_err(|e| e.to_string())?;
    let wit_b = tx.witness.encode_for(false).map_err(|e| e.to_string())?;
    let tid = tx_id(&body_b).to_hex();
    let wid = witness_id(&body_b, &wit_b).to_hex();
    if !tid.eq_ignore_ascii_case(&pkt.txid_hex) {
        return Err("signed packet txid_hex does not match encoded transaction".into());
    }
    if !wid.eq_ignore_ascii_case(&pkt.witness_id_hex) {
        return Err("signed packet witness_id_hex does not match encoded transaction".into());
    }

    if let Some(plan) = optional_plan {
        if upow_primitives::PUBLIC_TESTNET
            && !plan
                .chain_id_hex
                .eq_ignore_ascii_case(&Hash256(ACTIVE_CHAIN_ID_BYTES).to_hex())
        {
            return Err("plan chain_id does not match UPOW-TESTNET-2".into());
        }
        if nb.inputs.len() != plan.inputs.len() {
            return Err("signed tx input count does not match plan".into());
        }
        if nb.fee != plan.fee || nb.burn != plan.burn {
            return Err("signed tx fee/burn does not match plan".into());
        }
        let sender_owner = Hash384::from_hex(&plan.change_owner_hex)
            .map_err(|e| format!("invalid plan change_owner_hex: {e}"))?;
        let mut input_records = Vec::with_capacity(plan.inputs.len());
        for (i, pi) in plan.inputs.iter().enumerate() {
            let exp_txid = Hash384::from_hex(&pi.txid_hex)
                .map_err(|e| format!("invalid plan input txid: {e}"))?;
            let exp_owner = Hash384::from_hex(&pi.owner_hex)
                .map_err(|e| format!("invalid plan input owner: {e}"))?;
            if exp_owner != sender_owner {
                return Err("plan input owner mismatch vs change_owner_hex".into());
            }
            if nb.inputs[i].outpoint.txid != exp_txid
                || nb.inputs[i].outpoint.output_index != pi.output_index
            {
                return Err("signed tx inputs do not match plan".into());
            }
            input_records.push(InputRecord {
                amount: pi.amount,
                owner: exp_owner,
                created_height: pi.created_height,
                is_coinbase: pi.is_coinbase,
            });
        }
        let recs = plan.effective_recipients().map_err(|e| e.to_string())?;
        let mut exp_outs = Vec::with_capacity(recs.len() + usize::from(plan.change_amount > 0));
        for r in &recs {
            let ro = Hash384::from_hex(&r.owner_hex)
                .map_err(|e| format!("invalid plan recipient owner: {e}"))?;
            exp_outs.push((ro, r.amount));
        }
        if plan.change_amount > 0 {
            exp_outs.push((sender_owner, plan.change_amount));
        }
        if nb.outputs.len() != exp_outs.len() {
            return Err("signed tx output count does not match plan".into());
        }
        for (i, (eo, ea)) in exp_outs.iter().enumerate() {
            if nb.outputs[i].owner != *eo || nb.outputs[i].amount != *ea {
                return Err("signed tx outputs do not match plan".into());
            }
        }
        for (gi, grp) in tx.witness.groups.iter().enumerate() {
            if upow_crypto::owner_commitment(&grp.public_key) != sender_owner {
                return Err("signer public key does not match plan sender".into());
            }
            let pk = MlDsa44PublicKey::from_raw(grp.public_key)
                .map_err(|_| "invalid ML-DSA-44 public key".to_string())?;
            let msg = auth_message(&body_b, &input_records, gi as u16);
            if !pk.verify_pure(&msg.0, &MlDsa44Signature(grp.signature)) {
                return Err(format!("ML-DSA-44 signature verification failed for group {gi}"));
            }
        }
    }

    Ok((tx_bytes, pkt, tid, wid))
}

#[allow(dead_code)]
pub fn run_wallet_cmd(args: &[String]) -> Result<(), String> {
    let code = run_wallet_cmd_exit(args)?;
    if code == 0 {
        Ok(())
    } else {
        Err(format!("wallet command exited with code {code}"))
    }
}

pub fn run_wallet_cmd_exit(args: &[String]) -> Result<u8, String> {
    if args.is_empty() {
        return Err("expected wallet subcommand: new|address|balance|prepare-transfer|prepare-multi-send|prepare-burn|simulate|sign|submit|backup|restore".into());
    }
    let sub = &args[1..];
    match args[0].as_str() {
        "new" => {
            let net = AddressNetwork::parse_name(
                &get_flag(sub, "--network").unwrap_or_else(|| AddressNetwork::active().hrp_str().into()),
            )
            .map_err(|e| e.to_string())?;
            let wpath = PathBuf::from(require_flag(sub, "--wallet-file")?);
            if upow_primitives::PUBLIC_TESTNET && net != AddressNetwork::active() {
                return Err(format!(
                    "testnet wallets require {} addresses",
                    AddressNetwork::active().hrp_str()
                ));
            }
            let pass = read_passphrase(sub)?;
            let ks = WalletKeystore::generate(net).map_err(|e| e.to_string())?;
            ks.save_encrypted_noclobber(&wpath, &pass)
                .map_err(|e| e.to_string())?;
            println!(
                "WALLET_CREATED file={} address={} owner={}",
                wpath.display(),
                ks.address,
                ks.owner.to_hex()
            );
            Ok(0)
        }
        "address" => {
            let wpath = PathBuf::from(require_flag(sub, "--wallet-file")?);
            let raw = std::fs::read_to_string(&wpath).map_err(|e| e.to_string())?;
            let v: serde_json::Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            println!("address={}", v["address"].as_str().unwrap_or(""));
            println!("owner={}", v["owner_hex"].as_str().unwrap_or(""));
            Ok(0)
        }
        "balance" => {
            let wpath = PathBuf::from(require_flag(sub, "--wallet-file")?);
            let api_addr = parse_addr(&require_flag(sub, "--api")?)?;
            let raw = std::fs::read_to_string(&wpath).map_err(|e| e.to_string())?;
            let v: serde_json::Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            if upow_primitives::PUBLIC_TESTNET
                && v["network"].as_str() != Some(AddressNetwork::active().hrp_str())
            {
                return Err("wrong wallet network".into());
            }
            let owner_hex = v["owner_hex"].as_str().ok_or("missing owner_hex")?;
            let owner = Hash384::from_hex(owner_hex).map_err(|e| e.to_string())?;
            let snap = fetch_all_owner_utxos(api_addr, owner_hex, owner, false)?;
            let bal = compute_balance(snap.tip_id, snap.tip_height, &snap.utxos);
            println!(
                "tip_height={} state_version={} total={} mature={} immature={} utxo_count={}",
                bal.tip_height,
                snap.state_version,
                format_upow_atomic(bal.total_confirmed_atomic),
                format_upow_atomic(bal.mature_spendable_atomic),
                format_upow_atomic(bal.immature_coinbase_atomic),
                bal.utxo_count
            );
            Ok(0)
        }
        "prepare-transfer" => {
            let wpath = PathBuf::from(require_flag(sub, "--wallet-file")?);
            let api_addr = parse_addr(&require_flag(sub, "--api")?)?;
            let to_addr = require_flag(sub, "--to")?;
            let amount =
                parse_upow_atomic(&require_flag(sub, "--amount")?).map_err(|e| e.to_string())?;
            let explicit_fee = get_flag(sub, "--fee")
                .map(|s| parse_upow_atomic(&s).map_err(|e| e.to_string()))
                .transpose()?;
            let burn = parse_upow_atomic(&get_flag(sub, "--burn").unwrap_or_else(|| "0".into()))
                .map_err(|e| e.to_string())?;
            let out_plan = PathBuf::from(require_flag(sub, "--out-plan")?);
            let raw = std::fs::read_to_string(&wpath).map_err(|e| e.to_string())?;
            let v: serde_json::Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            let net = AddressNetwork::parse_name(v["network"].as_str().unwrap_or("pilot"))
                .map_err(|e| e.to_string())?;
            if upow_primitives::PUBLIC_TESTNET
                && v["network"].as_str() != Some(AddressNetwork::active().hrp_str())
            {
                return Err("wrong wallet network".into());
            }
            let owner_hex = v["owner_hex"].as_str().ok_or("missing owner_hex")?;
            let owner = Hash384::from_hex(owner_hex).map_err(|e| e.to_string())?;
            let snap = fetch_all_owner_utxos(api_addr, owner_hex, owner, true)?;
            let plan = if let Some(fee) = explicit_fee {
                prepare_transfer_plan(
                    net,
                    Hash256(ACTIVE_CHAIN_ID_BYTES),
                    snap.tip_height,
                    &snap.utxos,
                    owner,
                    &to_addr,
                    amount,
                    fee,
                    burn,
                )
                .map_err(|e| e.to_string())?
            } else {
                let mut fee = upow_primitives::minimum_fee(
                    8 + 59 + 54 + 56 * 2 + 2 + upow_primitives::MLDSA44_PUBLIC_KEY_LEN + upow_primitives::MLDSA44_SIGNATURE_LEN,
                );
                let mut chosen_plan = None;
                for _ in 0..8 {
                    match prepare_transfer_plan(
                        net,
                        Hash256(ACTIVE_CHAIN_ID_BYTES),
                        snap.tip_height,
                        &snap.utxos,
                        owner,
                        &to_addr,
                        amount,
                        fee,
                        burn,
                    ) {
                        Ok(p) => {
                            chosen_plan = Some(p);
                            break;
                        }
                        Err(upow_wallet::TransferError::FeeTooLow(min_fee)) => {
                            fee = min_fee;
                        }
                        Err(e) => return Err(e.to_string()),
                    }
                }
                chosen_plan.ok_or("failed to converge on minimum fee for selected inputs")?
            };
            let json = serde_json::to_vec_pretty(&plan).map_err(|e| e.to_string())?;
            write_noclobber(&out_plan, &json)?;
            println!(
                "PLAN_SAVED file={} send={} fee={} burn={} change={} inputs={}",
                out_plan.display(),
                format_upow_atomic(plan.send_amount),
                format_upow_atomic(plan.fee),
                format_upow_atomic(plan.burn),
                format_upow_atomic(plan.change_amount),
                plan.inputs.len()
            );
            Ok(0)
        }
        "prepare-multi-send" => {
            let wpath = PathBuf::from(require_flag(sub, "--wallet-file")?);
            let api_addr = parse_addr(&require_flag(sub, "--api")?)?;
            let out_plan = PathBuf::from(require_flag(sub, "--out-plan")?);
            let to_specs = get_all_flags(sub, "--recipient");
            if to_specs.is_empty() {
                return Err("expected at least one --recipient <ut21addr>:<amount>".into());
            }
            let mut recipients: Vec<(String, u64)> = Vec::with_capacity(to_specs.len());
            for spec in to_specs {
                let (addr, amt_s) = spec
                    .split_once(':')
                    .ok_or_else(|| format!("invalid --recipient '{spec}', expected <addr>:<amount>"))?;
                let amt = parse_upow_atomic(amt_s.trim()).map_err(|e| e.to_string())?;
                recipients.push((addr.trim().to_string(), amt));
            }
            let raw = std::fs::read_to_string(&wpath).map_err(|e| e.to_string())?;
            let v: serde_json::Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            let net = AddressNetwork::parse_name(v["network"].as_str().unwrap_or("pilot"))
                .map_err(|e| e.to_string())?;
            if upow_primitives::PUBLIC_TESTNET
                && v["network"].as_str() != Some(AddressNetwork::active().hrp_str())
            {
                return Err("wrong wallet network".into());
            }
            let owner_hex = v["owner_hex"].as_str().ok_or("missing owner_hex")?;
            let owner = Hash384::from_hex(owner_hex).map_err(|e| e.to_string())?;
            let snap = fetch_all_owner_utxos(api_addr, owner_hex, owner, true)?;
            let plan = prepare_plan_v2(
                net,
                Hash256(ACTIVE_CHAIN_ID_BYTES),
                snap.tip_height,
                &snap.utxos,
                owner,
                PlanIntent::MultiSend,
                &recipients,
                0,
                None,
                1,
                4096,
            )
            .map_err(|e| e.to_string())?;
            let json = serde_json::to_vec_pretty(&plan).map_err(|e| e.to_string())?;
            write_noclobber(&out_plan, &json)?;
            println!(
                "MULTI_PLAN_SAVED file={} recipients={} send={} fee={} change={} inputs={}",
                out_plan.display(),
                recipients.len(),
                format_upow_atomic(plan.send_amount),
                format_upow_atomic(plan.fee),
                format_upow_atomic(plan.change_amount),
                plan.inputs.len()
            );
            Ok(0)
        }
        "prepare-burn" => {
            let wpath = PathBuf::from(require_flag(sub, "--wallet-file")?);
            let api_addr = parse_addr(&require_flag(sub, "--api")?)?;
            let burn_amount =
                parse_upow_atomic(&require_flag(sub, "--amount")?).map_err(|e| e.to_string())?;
            let out_plan = PathBuf::from(require_flag(sub, "--out-plan")?);
            let raw = std::fs::read_to_string(&wpath).map_err(|e| e.to_string())?;
            let v: serde_json::Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            let net = AddressNetwork::parse_name(v["network"].as_str().unwrap_or("pilot"))
                .map_err(|e| e.to_string())?;
            if upow_primitives::PUBLIC_TESTNET
                && v["network"].as_str() != Some(AddressNetwork::active().hrp_str())
            {
                return Err("wrong wallet network".into());
            }
            let owner_hex = v["owner_hex"].as_str().ok_or("missing owner_hex")?;
            let owner = Hash384::from_hex(owner_hex).map_err(|e| e.to_string())?;
            let snap = fetch_all_owner_utxos(api_addr, owner_hex, owner, true)?;
            let plan = prepare_plan_v2(
                net,
                Hash256(ACTIVE_CHAIN_ID_BYTES),
                snap.tip_height,
                &snap.utxos,
                owner,
                PlanIntent::Burn,
                &[],
                burn_amount,
                None,
                1,
                4096,
            )
            .map_err(|e| e.to_string())?;
            let json = serde_json::to_vec_pretty(&plan).map_err(|e| e.to_string())?;
            write_noclobber(&out_plan, &json)?;
            println!(
                "BURN_PLAN_SAVED file={} burn={} fee={} change={} inputs={}",
                out_plan.display(),
                format_upow_atomic(plan.burn),
                format_upow_atomic(plan.fee),
                format_upow_atomic(plan.change_amount),
                plan.inputs.len()
            );
            Ok(0)
        }
        "simulate" => {
            let plan_path = PathBuf::from(require_flag(sub, "--plan")?);
            let offline = has_flag(sub, "--offline");
            let plan_bytes = read_file_bounded_bytes(&plan_path, MAX_SUBMIT_FILE_BYTES)?;
            let plan: UnsignedTransferPlan =
                serde_json::from_slice(&plan_bytes).map_err(|e| e.to_string())?;

            let (report, policy_num, policy_den, fee_source) = if offline {
                let mut utxos = Vec::with_capacity(plan.inputs.len());
                for pi in &plan.inputs {
                    let txid = Hash384::from_hex(&pi.txid_hex).map_err(|e| e.to_string())?;
                    let owner = Hash384::from_hex(&pi.owner_hex).map_err(|e| e.to_string())?;
                    utxos.push((
                        OutPoint {
                            txid,
                            output_index: pi.output_index,
                        },
                        upow_consensus::UtxoRecord {
                            amount: pi.amount,
                            owner,
                            created_height: pi.created_height,
                            is_coinbase: pi.is_coinbase,
                        },
                    ));
                }
                let ctx = SimulationContext::offline(&plan);
                let rep = simulate_plan_with_context(
                    &plan,
                    &utxos,
                    1,
                    upow_primitives::FEE_QUANTUM_BYTES as u64,
                    &ctx,
                );
                (
                    rep,
                    1u64,
                    upow_primitives::FEE_QUANTUM_BYTES as u64,
                    "offline_protocol_minimum".to_string(),
                )
            } else {
                let wpath = PathBuf::from(require_flag(sub, "--wallet-file")?);
                let api_addr = parse_addr(&require_flag(sub, "--api")?)?;
                let raw = std::fs::read_to_string(&wpath).map_err(|e| e.to_string())?;
                let v: serde_json::Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
                let owner_hex = v["owner_hex"].as_str().ok_or("missing owner_hex")?;
                let owner = Hash384::from_hex(owner_hex).map_err(|e| e.to_string())?;
                let snap = fetch_all_owner_utxos(api_addr, owner_hex, owner, true)?;
                let (p_num, p_den, p_src) = fetch_live_fee_policy(api_addr);
                let ctx = SimulationContext {
                    expected_network: Some(AddressNetwork::active().hrp_str().to_string()),
                    expected_chain_id_hex: Some(Hash256(ACTIVE_CHAIN_ID_BYTES).to_hex()),
                    tip_id_hex: Some(snap.tip_id.to_hex()),
                    tip_height: Some(snap.tip_height),
                    state_version: Some(snap.state_version),
                    live_evidence: true,
                    reserved_outpoints: Vec::new(),
                };
                let rep = simulate_plan_with_context(&plan, &snap.utxos, p_num, p_den, &ctx);
                (rep, p_num, p_den, p_src)
            };

            let mut obj = serde_json::to_value(&report).map_err(|e| e.to_string())?;
            if let Some(map) = obj.as_object_mut() {
                map.insert("fee_policy_num".into(), serde_json::json!(policy_num));
                map.insert("fee_policy_den".into(), serde_json::json!(policy_den));
                map.insert("fee_policy_source".into(), serde_json::json!(fee_source));
            }
            println!(
                "{}",
                serde_json::to_string_pretty(&obj).map_err(|e| e.to_string())?
            );
            Ok(0)
        }
        "sign" => {
            let wpath = PathBuf::from(require_flag(sub, "--wallet-file")?);
            let plan_path = PathBuf::from(require_flag(sub, "--plan")?);
            let out_path = PathBuf::from(require_flag(sub, "--out-signed")?);
            let pass = read_passphrase(sub)?;
            let ks = WalletKeystore::load_encrypted(&wpath, &pass).map_err(|e| e.to_string())?;
            if upow_primitives::PUBLIC_TESTNET && ks.network != AddressNetwork::active() {
                return Err("wrong wallet network".into());
            }
            let plan_bytes = std::fs::read(&plan_path).map_err(|e| e.to_string())?;
            let plan: UnsignedTransferPlan =
                serde_json::from_slice(&plan_bytes).map_err(|e| e.to_string())?;
            let signed = sign_transfer_plan(ks.keypair(), &plan).map_err(|e| e.to_string())?;
            let json = serde_json::to_vec_pretty(&signed).map_err(|e| e.to_string())?;
            write_noclobber(&out_path, &json)?;
            println!(
                "TX_SIGNED txid={} witness_id={} file={}",
                signed.txid_hex,
                signed.witness_id_hex,
                out_path.display()
            );
            Ok(0)
        }
        "submit" => {
            let signed_path = PathBuf::from(require_flag(sub, "--signed")?);
            let api_addr = parse_addr(&require_flag(sub, "--api")?)?;
            let is_gateway = has_flag(sub, "--gateway");
            let bearer = get_flag(sub, "--bearer-token-file")
                .map(|p| {
                    std::fs::read_to_string(p)
                        .map(|s| s.trim().to_string())
                        .map_err(|e| e.to_string())
                })
                .transpose()?;
            let plan_opt = match get_flag(sub, "--plan") {
                Some(pp) => {
                    let pbytes = read_file_bounded_bytes(Path::new(&pp), MAX_SUBMIT_FILE_BYTES)?;
                    Some(
                        serde_json::from_slice::<UnsignedTransferPlan>(&pbytes)
                            .map_err(|e| format!("invalid --plan JSON: {e}"))?,
                    )
                }
                None => None,
            };

            // O16: decode and verify locally BEFORE any network I/O. Never log raw_tx_hex!
            let raw_bytes = read_file_bounded_bytes(&signed_path, MAX_SUBMIT_FILE_BYTES)?;
            let raw_json = std::str::from_utf8(&raw_bytes)
                .map_err(|_| "signed packet file is not valid UTF-8".to_string())?;
            let (tx_bytes, pkt, tid, wid) = match validate_signed_packet_local(raw_json, plan_opt.as_ref()) {
                Ok(v) => v,
                Err(reason) => {
                    let outcome = SubmitOutcome::ExplicitRejected {
                        http_status: 0,
                        code: "local_preflight_rejected".into(),
                        message: reason,
                    };
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&outcome).map_err(|e| e.to_string())?
                    );
                    return Ok(outcome.cli_exit_code() as u8);
                }
            };

            if !is_gateway {
                if let Err(reason) = verify_api_network(api_addr) {
                    let outcome = SubmitOutcome::Uncertain {
                        reason: format!("node status verification failed before submit: {reason}"),
                        txid: tid,
                        witness_id: wid,
                        http_status: None,
                    };
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&outcome).map_err(|e| e.to_string())?
                    );
                    return Ok(outcome.cli_exit_code() as u8);
                }
            }

            let gw_body;
            let (path, content_type, payload_bytes) = if is_gateway {
                gw_body = serde_json::to_vec(&serde_json::json!({
                    "raw_tx_hex": pkt.raw_tx_hex,
                    "txid_hex": tid,
                    "witness_id_hex": wid,
                }))
                .map_err(|e| e.to_string())?;
                (
                    "/api/tx/submit-signed",
                    "application/json",
                    gw_body.as_slice(),
                )
            } else {
                (
                    "/v1/tx/submit",
                    "application/octet-stream",
                    tx_bytes.as_slice(),
                )
            };

            let outcome = match http_request_loopback_full(
                api_addr,
                "POST",
                path,
                bearer.as_deref(),
                Some(content_type),
                payload_bytes,
                MAX_SUBMIT_RESP_BYTES,
            ) {
                Ok((code, retry_after, body)) => {
                    if code == 0 {
                        SubmitOutcome::Uncertain {
                            reason: "empty or invalid HTTP status line from server".into(),
                            txid: tid,
                            witness_id: wid,
                            http_status: None,
                        }
                    } else {
                        classify_submit_response(
                            code,
                            retry_after.as_deref(),
                            &body,
                            &tid,
                            &wid,
                            is_gateway,
                        )
                    }
                }
                Err(e) => SubmitOutcome::Uncertain {
                    reason: format!("transport error during submit (no auto-retry): {e}"),
                    txid: tid,
                    witness_id: wid,
                    http_status: None,
                },
            };

            println!(
                "{}",
                serde_json::to_string_pretty(&outcome).map_err(|e| e.to_string())?
            );
            Ok(outcome.cli_exit_code() as u8)
        }
        "backup" => {
            let src = PathBuf::from(require_flag(sub, "--wallet-file")?);
            let dst = PathBuf::from(require_flag(sub, "--out")?);
            backup_keystore_noclobber(&src, &dst).map_err(|e| e.to_string())?;
            println!("WALLET_BACKUP_OK out={}", dst.display());
            Ok(0)
        }
        "restore" => {
            let src = PathBuf::from(require_flag(sub, "--in")?);
            let dst = PathBuf::from(require_flag(sub, "--wallet-file")?);
            let pass = read_passphrase(sub)?;
            let ks = restore_keystore_noclobber(&src, &dst, &pass).map_err(|e| e.to_string())?;
            println!(
                "WALLET_RESTORE_OK file={} address={}",
                dst.display(),
                ks.address
            );
            Ok(0)
        }
        "fee-tiers" => {
            let api_addr = parse_addr(&require_flag(sub, "--api")?)?;
            let bytes: usize = get_flag(sub, "--bytes")
                .map(|s| s.parse::<usize>().map_err(|_| "invalid --bytes".to_string()))
                .transpose()?
                .unwrap_or(4096);
            verify_api_network(api_addr)?;
            let path = format!("/v1/mempool/fee-tiers?bytes={bytes}");
            let (code, body) = http_request_loopback(api_addr, "GET", &path, None, None, b"")?;
            if code != 200 {
                return Err(format!("HTTP {code}: {body}"));
            }
            println!("{body}");
            Ok(0)
        }
        other => Err(format!("unknown wallet subcommand '{other}'")),
    }
}

pub fn run_release_cmd(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err("expected release subcommand: keygen|sign-manifest|verify-manifest".into());
    }
    let sub = &args[1..];
    match args[0].as_str() {
        "keygen" => {
            let out_pk = PathBuf::from(require_flag(sub, "--out-pk")?);
            let out_sk = PathBuf::from(require_flag(sub, "--out-sk")?);
            if out_pk.exists() || out_sk.exists() {
                return Err("refusing to overwrite existing ML-DSA-87 key file (no-clobber)".into());
            }
            // ML-DSA-87 keygen uses large stack frames on debug Windows (1 MiB default main stack).
            let kp = std::thread::Builder::new()
                .name("mldsa87-keygen".into())
                .stack_size(8 * 1024 * 1024)
                .spawn(upow_crypto::mldsa87::MlDsa87KeyPair::generate)
                .map_err(|e| format!("spawn keygen thread: {e}"))?
                .join()
                .map_err(|_| "keygen thread panicked".to_string())?
                .map_err(|e| format!("ML-DSA-87 keygen failed: {e}"))?;
            let pk_hex = hex::encode(kp.pk.as_bytes());
            let sk_raw = kp.export_secret_bytes();
            let sk_hex = hex::encode(&*sk_raw);
            write_noclobber(&out_pk, format!("{pk_hex}\n").as_bytes())?;
            write_noclobber(&out_sk, format!("{sk_hex}\n").as_bytes())?;
            let out = serde_json::json!({
                "status": "generated",
                "key_id_hex": kp.pk.key_id_hex(),
                "pk_hex": pk_hex,
                "pk_file": out_pk.display().to_string(),
                "sk_file": out_sk.display().to_string(),
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
            );
            Ok(())
        }
        "sign-manifest" => {
            let manifest_path = PathBuf::from(require_flag(sub, "--manifest")?);
            let pk_path = PathBuf::from(require_flag(sub, "--pk-file")?);
            let sk_path = PathBuf::from(require_flag(sub, "--sk-file")?);
            let out_sig = PathBuf::from(require_flag(sub, "--out-sig")?);

            // Fail closed if keys missing; NEVER auto-keygen.
            if !pk_path.is_file() {
                return Err(format!("missing ML-DSA-87 public key file: {}", pk_path.display()));
            }
            if !sk_path.is_file() {
                return Err(format!("missing ML-DSA-87 secret key file: {}", sk_path.display()));
            }
            let pk_bytes = decode_key_material(
                &pk_path,
                upow_crypto::mldsa87::MLDSA87_PUBLIC_KEY_LEN,
                "ML-DSA-87 public key",
            )?;
            let sk_bytes = decode_key_material(
                &sk_path,
                upow_crypto::mldsa87::MLDSA87_SECRET_KEY_LEN,
                "ML-DSA-87 secret key",
            )?;
            let kp = MlDsa87KeyPair::from_raw_parts(&pk_bytes, &sk_bytes)
                .map_err(|e| format!("invalid ML-DSA-87 keypair: {e}"))?;
            let raw = read_file_bounded_bytes(&manifest_path, MAX_RELEASE_MANIFEST_BYTES as u64)?;
            reject_duplicate_json_keys(&raw).map_err(|e| e.to_string())?;
            let parsed_manifest: upow_crypto::release_manifest::ReleaseManifestV1 =
                serde_json::from_slice(&raw)
                    .map_err(|e| format!("invalid manifest JSON: {e}"))?;
            let derived_key_id = kp.pk.key_id_hex();
            if parsed_manifest.key_id != derived_key_id {
                return Err(format!(
                    "manifest key_id '{}' does not match signing public key_id '{}'",
                    parsed_manifest.key_id, derived_key_id
                ));
            }
            let sig_hex = sign_manifest_bytes(&raw, &kp).map_err(|e| e.to_string())?;
            write_noclobber(&out_sig, format!("{sig_hex}\n").as_bytes())?;
            let out = serde_json::json!({
                "status": "signed",
                "key_id_hex": derived_key_id,
                "manifest_sha384_hex": sha384_bytes_hex(&raw),
                "sig_file": out_sig.display().to_string(),
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
            );
            Ok(())
        }
        "sign-inventory" => {
            let inv_path = PathBuf::from(require_flag(sub, "--inventory")?);
            let pk_path = PathBuf::from(require_flag(sub, "--pk-file")?);
            let sk_path = PathBuf::from(require_flag(sub, "--sk-file")?);
            let out_sig = PathBuf::from(require_flag(sub, "--out-sig")?);
            if !pk_path.is_file() {
                return Err(format!("missing ML-DSA-87 public key file: {}", pk_path.display()));
            }
            if !sk_path.is_file() {
                return Err(format!("missing ML-DSA-87 secret key file: {}", sk_path.display()));
            }
            let pk_bytes = decode_key_material(
                &pk_path,
                upow_crypto::mldsa87::MLDSA87_PUBLIC_KEY_LEN,
                "ML-DSA-87 public key",
            )?;
            let sk_bytes = decode_key_material(
                &sk_path,
                upow_crypto::mldsa87::MLDSA87_SECRET_KEY_LEN,
                "ML-DSA-87 secret key",
            )?;
            let kp = MlDsa87KeyPair::from_raw_parts(&pk_bytes, &sk_bytes)
                .map_err(|e| format!("invalid ML-DSA-87 keypair: {e}"))?;
            let raw = read_file_bounded_bytes(&inv_path, MAX_RELEASE_MANIFEST_BYTES as u64)?;
            reject_duplicate_json_keys(&raw).map_err(|e| e.to_string())?;
            let parsed_inv: upow_crypto::release_manifest::ReleaseInventoryV1 =
                serde_json::from_slice(&raw)
                    .map_err(|e| format!("invalid inventory JSON: {e}"))?;
            let derived_key_id = kp.pk.key_id_hex();
            if parsed_inv.key_id != derived_key_id {
                return Err(format!(
                    "inventory key_id '{}' does not match signing public key_id '{}'",
                    parsed_inv.key_id, derived_key_id
                ));
            }
            let sig_hex = upow_crypto::release_manifest::sign_inventory_bytes(&raw, &kp)
                .map_err(|e| e.to_string())?;
            write_noclobber(&out_sig, format!("{sig_hex}\n").as_bytes())?;
            let out = serde_json::json!({
                "status": "signed",
                "key_id_hex": derived_key_id,
                "inventory_sha384_hex": sha384_bytes_hex(&raw),
                "sig_file": out_sig.display().to_string(),
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
            );
            Ok(())
        }
        "verify-inventory" => {
            let inv_path = PathBuf::from(require_flag(sub, "--inventory")?);
            let sig_path = PathBuf::from(require_flag(sub, "--sig")?);
            let root_pk_path = PathBuf::from(require_flag(sub, "--root-pk-file")?);
            let network = require_flag(sub, "--network")?;
            let channel = require_flag(sub, "--channel")?;
            let now_unix: u64 = match get_flag(sub, "--now-unix") {
                Some(s) => s.parse().map_err(|e: std::num::ParseIntError| e.to_string())?,
                None => std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_err(|e| e.to_string())?
                    .as_secs(),
            };
            let check_dir = get_flag(sub, "--dir").map(PathBuf::from);
            let pk_bytes = decode_key_material(
                &root_pk_path,
                upow_crypto::mldsa87::MLDSA87_PUBLIC_KEY_LEN,
                "ML-DSA-87 root public key",
            )?;
            let pk = MlDsa87PublicKey::from_bytes(&pk_bytes)
                .map_err(|e| format!("invalid ML-DSA-87 root public key: {e}"))?;
            let mut pinned = std::collections::BTreeMap::new();
            pinned.insert(pk.key_id_hex(), pk.as_bytes().to_vec());

            let raw = read_file_bounded_bytes(&inv_path, MAX_RELEASE_MANIFEST_BYTES as u64)?;
            let sig_bytes = read_file_bounded_bytes(&sig_path, 32 * 1024)?;
            let sig_hex = std::str::from_utf8(&sig_bytes)
                .map_err(|_| "signature file must be UTF-8 hex".to_string())?;
            let inv_name = inv_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("release-inventory-v1.json");
            let sig_name = sig_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("release-inventory-v1.json.sig");

            let verified = upow_crypto::release_manifest::verify_release_inventory(
                &raw,
                sig_hex,
                &pinned,
                &network,
                &channel,
                now_unix,
                check_dir.as_deref().map(|d| (d, inv_name, sig_name)),
            )
            .map_err(|e| e.to_string())?;

            let out = serde_json::json!({
                "verified": true,
                "signature_verified": true,
                "directory_verified": check_dir.is_some(),
                "network": verified.network,
                "channel": verified.channel,
                "version": verified.version,
                "release_sequence": verified.release_sequence,
                "source_commit": verified.source_commit,
                "key_id_hex": verified.key_id,
                "entry_count": verified.entries.len(),
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
            );
            Ok(())
        }
        "verify-manifest" => {
            let manifest_path = PathBuf::from(require_flag(sub, "--manifest")?);
            let sig_path = PathBuf::from(require_flag(sub, "--sig")?);
            let root_pk_path = PathBuf::from(require_flag(sub, "--root-pk-file")?);
            let network = require_flag(sub, "--network")?;
            let channel = require_flag(sub, "--channel")?;
            let platform = require_flag(sub, "--platform")?;
            let origin = require_flag(sub, "--origin")?;
            let current_ver = get_flag(sub, "--current-version");
            let now_unix: u64 = match get_flag(sub, "--now-unix") {
                Some(s) => s.parse().map_err(|e: std::num::ParseIntError| e.to_string())?,
                None => std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_err(|e| e.to_string())?
                    .as_secs(),
            };
            let floor_path = get_flag(sub, "--floor-file").map(PathBuf::from);
            let artifact_path = get_flag(sub, "--artifact").map(PathBuf::from);
            let commit_floor = has_flag(sub, "--commit-floor");

            if commit_floor && floor_path.is_none() {
                return Err("--commit-floor requires --floor-file <path>".into());
            }

            let pk_bytes = decode_key_material(
                &root_pk_path,
                upow_crypto::mldsa87::MLDSA87_PUBLIC_KEY_LEN,
                "ML-DSA-87 root public key",
            )?;
            let pk = MlDsa87PublicKey::from_bytes(&pk_bytes)
                .map_err(|e| format!("invalid ML-DSA-87 root public key: {e}"))?;
            let mut pinned = std::collections::BTreeMap::new();
            pinned.insert(pk.key_id_hex(), pk.as_bytes().to_vec());

            let raw = read_file_bounded_bytes(&manifest_path, MAX_RELEASE_MANIFEST_BYTES as u64)?;
            let sig_bytes = read_file_bounded_bytes(&sig_path, 32 * 1024)?;
            let sig_hex = std::str::from_utf8(&sig_bytes)
                .map_err(|_| "signature file must be UTF-8 hex".to_string())?;

            let mut floor = match floor_path.as_deref() {
                Some(fp) => PolicyFloorState::load_or_default(fp).map_err(|e| e.to_string())?,
                None => PolicyFloorState::default(),
            };
            let req = ReleaseVerifyRequest {
                expected_network: &network,
                expected_channel: &channel,
                expected_platform: &platform,
                expected_source_origin: &origin,
                now_unix,
                current_version: current_ver.as_deref(),
            };
            let verified = verify_release_manifest(&raw, sig_hex, &pinned, &mut floor, &req)
                .map_err(|e| e.to_string())?;

            let mut payload_status = serde_json::Value::String("not_requested".into());
            let mut verified_artifact_name: Option<String> = None;
            if let Some(ap) = artifact_path.as_deref() {
                let file_name = ap.file_name().and_then(|s| s.to_str()).unwrap_or("");
                let entry = verified
                    .artifacts
                    .iter()
                    .find(|a| a.name == file_name)
                    .or_else(|| {
                        if verified.artifacts.len() == 1 {
                            verified.artifacts.first()
                        } else {
                            None
                        }
                    })
                    .ok_or_else(|| {
                        format!("artifact '{file_name}' not found in verified manifest")
                    })?;
                verify_artifact_file(ap, entry).map_err(|e| e.to_string())?;
                payload_status = serde_json::Value::Bool(true);
                verified_artifact_name = Some(entry.name.clone());
            }

            let mut floor_committed = false;
            if commit_floor {
                if let Some(fp) = floor_path.as_deref() {
                    commit_release_floor_with_digest(
                        &mut floor,
                        &verified,
                        now_unix,
                        Some(sha384_bytes_hex(&raw)),
                    );
                    floor.save_atomic(fp).map_err(|e| e.to_string())?;
                    floor_committed = true;
                }
            }

            let out = serde_json::json!({
                "verified": true,
                "signature_verified": true,
                "payload_verified": payload_status,
                "floor_committed": floor_committed,
                "artifact_filename": verified_artifact_name,
                "network": verified.network,
                "channel": verified.channel,
                "platform": verified.platform,
                "version": verified.version,
                "release_sequence": verified.release_sequence,
                "key_id_hex": verified.key_id,
                "artifact_count": verified.artifacts.len(),
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
            );
            Ok(())
        }
        other => Err(format!("unknown release subcommand '{other}'")),
    }
}

fn write_noclobber(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if path.exists() {
        return Err(format!("destination already exists: {}", path.display()));
    }
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let mut tmp = tempfile::Builder::new()
        .prefix("upow-cli-")
        .suffix(".tmp")
        .tempfile_in(parent)
        .map_err(|e| e.to_string())?;
    tmp.as_file_mut()
        .write_all(bytes)
        .map_err(|e| e.to_string())?;
    tmp.as_file_mut().sync_all().map_err(|e| e.to_string())?;
    tmp.persist_noclobber(path)
        .map_err(|e| e.error.to_string())?;
    Ok(())
}

fn parse_threads(s: String) -> Result<u16, String> {
    if s == "auto" || s == "0" { return Ok(0); }
    s.parse::<u16>().ok().filter(|n| (1..=64).contains(n))
        .ok_or_else(|| "expected --threads auto or 1..64".to_owned())
}

fn parse_mining_mode(s: &str) -> Result<MiningMode, String> {
    match s {
        "single-scratch" | "single" | "low1g" => Ok(MiningMode::SingleScratch),
        "two-scratch" | "two" => Ok(MiningMode::TwoScratch),
        "multi-scratch" | "multi" | "desktop" => Ok(MiningMode::MultiScratch),
        other => Err(format!(
            "unknown mining mode '{other}' (expected single-scratch|two-scratch|multi-scratch)"
        )),
    }
}

pub fn run_pool_cmd(args: &[String], profile: StorageProfile) -> Result<(), String> {
    if args.is_empty() || args[0] != "run" {
        return Err("expected pool subcommand: run".into());
    }
    let sub = &args[1..];
    let data_dir = PathBuf::from(require_flag(sub, "--data-dir")?);
    let stratum_listen = parse_addr(&require_flag(sub, "--stratum-listen")?)?;
    let payout_addr = require_flag(sub, "--payout-address")?;
    let fallback_owner =
        upow_wallet::decode_owner_address(AddressNetwork::active(), &payout_addr)
            .map_err(|e| format!("invalid payout address: {e}"))?;
    let listen: SocketAddr = get_flag(sub, "--listen")
        .map(|s| parse_addr(&s))
        .transpose()?
        .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], DEFAULT_P2P_PORT)));
    let api_addr: Option<SocketAddr> = get_flag(sub, "--api")
        .map(|s| parse_addr(&s))
        .transpose()?;
    let peers: Vec<SocketAddr> = get_all_flags(sub, "--peer")
        .into_iter()
        .map(|s| parse_addr(&s))
        .collect::<Result<_, _>>()?;
    let target_share_secs: u64 = get_flag(sub, "--target-share-secs")
        .map(|s| s.parse::<u64>().map_err(|e| e.to_string()))
        .transpose()?
        .unwrap_or(30)
        .max(1);
    let window_work = get_flag(sub, "--window-work")
        .map(|v| v.parse::<u64>().map_err(|e| e.to_string()))
        .transpose()?
        .unwrap_or(120_000_000);
    if window_work < 16 {
        return Err("window-work must cover at least one minimum-difficulty share".into());
    }
    let min_payout_atomic: u64 = get_flag(sub, "--min-payout-atomic")
        .map(|s| s.parse::<u64>().map_err(|e| e.to_string()))
        .transpose()?
        .unwrap_or(0);
    if min_payout_atomic != 0 {
        return Err("closed pilot supports direct payouts only, use --min-payout-atomic 0".into());
    }
    if !stratum_listen.ip().is_loopback() && !matches!(stratum_listen.ip(), std::net::IpAddr::V4(ip) if ip.is_private()) {
        return Err("closed pilot requires a loopback or private IPv4 Stratum listener".into());
    }
    if api_addr.is_some_and(|addr| !addr.ip().is_loopback()) {
        return Err("node API must stay on loopback".into());
    }
    let state_path = data_dir.join("p2pool-state-v1.json");
    let id_path = data_dir.join("pool-identity-v2.json");
    let stats_path = data_dir.join("pool-public.json");
    if state_path.try_exists().map_err(|e| e.to_string())? != id_path.try_exists().map_err(|e| e.to_string())? {
        return Err("incomplete pool recovery bundle, restore identity and ledger together".into());
    }

    let worker_threads = match profile {
        StorageProfile::Desktop => 4,
        _ => 2,
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(worker_threads)
        .build()
        .map_err(|e| e.to_string())?;
    rt.block_on(async move {
        let mut node_cfg = NodeConfig::for_profile(data_dir, listen, profile);
        node_cfg.initial_peers = peers;
        let node = RunningNode::start(node_cfg).await.map_err(|e| e.to_string())?;
        let api_server = if let Some(addr) = api_addr {
            Some(
                start_api_server(node.handle.clone(), ApiConfig::loopback_pilot(addr))
                    .await
                    .map_err(|e| e.to_string())?,
            )
        } else {
            None
        };
        let mut scfg =
            upow_node::StratumServerConfig::pilot_default(stratum_listen, fallback_owner);
        scfg.target_share_time_secs = target_share_secs;
        scfg.p2pool.target_share_spacing_secs = target_share_secs.clamp(1, 10);
        scfg.p2pool.window_work = window_work;
        scfg.p2pool.min_payout_atomic = min_payout_atomic;
        scfg.identity_path = Some(id_path.clone());
        scfg.state_path = Some(state_path);
        let stratum = upow_node::start_stratum_server(node.handle.clone(), scfg).await?;
        let pool_id = upow_node::NodeIdentity::load_from_file(&id_path)
            .map_err(|e| e.to_string())?.peer_id().to_hex();
        let st = node.handle.status().await.map_err(|e| e.to_string())?;
        println!(
            "POOL_READY stratum={} p2p={} height={} profile={}",
            stratum.bind_addr(),
            node.handle.p2p_listen_addr(),
            st.active_tip.height,
            profile.name()
        );
        println!("POOL_ID {pool_id}");
        let mut ticks = tokio::time::interval(Duration::from_secs(15));
        loop {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => break,
                _ = ticks.tick() => {
                    if !stratum.is_ready() { break; }
                    let mut sample = stratum.public_sample();
                    sample["pool_id"] = serde_json::Value::String(pool_id.clone());
                    let result = (|| -> io::Result<()> {
                        let mut tmp = tempfile::NamedTempFile::new_in(stats_path.parent().unwrap())?;
                        serde_json::to_writer(&mut tmp, &sample)?;
                        tmp.flush()?;
                        tmp.persist(&stats_path).map_err(|e| e.error)?;
                        Ok(())
                    })();
                    if let Err(e) = result { eprintln!("Pool stats unavailable: {e}"); }
                }
            }
        }
        let failed = !stratum.is_ready();
        stratum.shutdown().await;
        if let Some(api) = api_server {
            api.abort();
        }
        node.handle.shutdown().await;
        if failed { return Err("pool persistence failed, check state before restart".into()); }
        Ok(())
    })
}

pub fn run_miner_cmd(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err(
            "expected miner subcommand: run|status|start|pause|resume|stop|remote|pool".into(),
        );
    }
    let sub = &args[1..];
    match args[0].as_str() {
        "pool" => {
            let server = parse_addr(&require_flag(sub, "--server")?)?;
            if server.port() == 0 || !(server.ip().is_loopback() ||
                matches!(server.ip(), std::net::IpAddr::V4(ip) if ip.is_private())) {
                return Err("closed pilot requires a private IPv4 or loopback pool and a port".into());
            }
            let fallback = upow_wallet::decode_owner_address(
                AddressNetwork::active(), &require_flag(sub, "--pool-fallback")?
            ).map_err(|_| "invalid operator fallback address")?;
            let payout_addr = require_flag(sub, "--payout-address")?;
            let payout_owner =
                upow_wallet::decode_owner_address(AddressNetwork::active(), &payout_addr)
                    .map_err(|e| format!("invalid payout address: {e}"))?;
            let pin = upow_node::PeerId::from_hex(&require_flag(sub, "--pool-id")?)
                .map_err(|e| format!("invalid pool identity: {e}"))?;
            let policy = upow_node::PeerAuthPolicy { expected_peer_id: Some(pin), ..Default::default() };
            let worker = get_flag(sub, "--worker").unwrap_or_else(|| "worker-1".into());
            let threads: usize = get_flag(sub, "--threads")
                .map(parse_threads)
                .transpose()?
                .map(usize::from)
                .unwrap_or_else(|| usize::from(upow_miner::default_auto_threads()));
            let duty: u8 = get_flag(sub, "--cpu-duty")
                .map(|s| s.parse::<u8>().map_err(|e| e.to_string()))
                .transpose()?
                .unwrap_or(100)
                .clamp(10, 100);
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let stop_sig = Arc::clone(&stop);
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .worker_threads(2)
                .build()
                .map_err(|e| e.to_string())?;
            rt.block_on(async move {
                tokio::spawn(async move {
                    let _ = tokio::signal::ctrl_c().await;
                    stop_sig.store(true, std::sync::atomic::Ordering::SeqCst);
                });
                println!(
                    "STRATUM_MINER_START server={server} worker={worker} threads={threads} cpu_duty_pct={duty}"
                );
                let profile = upow_node::stratum::WorkerProfile::parse(
                    &get_flag(sub, "--worker-profile").unwrap_or_else(|| "standard".into()))?;
                let stats = upow_node::stratum::run_reviewed_miner(
                    server,
                    payout_owner,
                    worker,
                    threads,
                    duty,
                    stop,
                    policy,
                    Arc::new(std::sync::Mutex::new(Default::default())),
                    profile,
                    upow_node::stratum::PoolConsent::Expected(fallback),
                )
                .await?;
                println!(
                    "STRATUM_MINER_STOP submitted={} accepted={} blocks={} jobs={}",
                    stats.shares_submitted,
                    stats.shares_accepted,
                    stats.blocks_found,
                    stats.jobs_received
                );
                Ok(())
            })
        }
        "remote" => {
            let env_gw = std::env::var("UPOW_GATEWAY").ok();
            let gw_flag = get_flag(sub, "--gateway");
            let gw = gw_flag
                .as_deref()
                .or(env_gw.as_deref().filter(|s| !s.trim().is_empty()))
                .or(option_env!("UPOW_GATEWAY"))
                .unwrap_or("https://193.35.154.178");
            crate::remote::run(
                gw,
                &require_flag(sub, "--payout-address")?,
                get_flag(sub, "--work-token-file").as_deref().unwrap_or(""),
                get_flag(sub, "--cpu-duty").as_deref().unwrap_or("50"),
                has_flag(sub, "--once"),
            )
        }
        "run" => {
            let node_ipc = require_flag(sub, "--node-ipc")?;
            let node_tok = read_token_file(Path::new(&require_flag(sub, "--node-ipc-token-file")?))
                .map_err(|e| e.to_string())?;
            let ctrl_ipc = require_flag(sub, "--control-ipc")?;
            let ctrl_tok =
                read_token_file(Path::new(&require_flag(sub, "--control-ipc-token-file")?))
                    .map_err(|e| e.to_string())?;
            let mode = match get_flag(sub, "--mode") {
                Some(m) => parse_mining_mode(&m)?,
                None => MiningMode::SingleScratch,
            };
            let duty: u8 = get_flag(sub, "--cpu-duty")
                .map(|s| s.parse::<u8>().map_err(|e| e.to_string()))
                .transpose()?
                .unwrap_or(50)
                .clamp(10, 100);
            let threads: Option<u16> = get_flag(sub, "--threads")
                .map(parse_threads)
                .transpose()?;
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .worker_threads(2)
                .build()
                .map_err(|e| e.to_string())?;
            rt.block_on(async move {
                let miner = RunningMiner::start(MinerConfig {
                    node_ipc_endpoint: node_ipc,
                    node_ipc_token: node_tok,
                    control_ipc_endpoint: ctrl_ipc,
                    control_ipc_token: ctrl_tok,
                    default_mode: mode,
                    default_cpu_duty_pct: duty,
                    default_threads: threads,
                    lease_secs: 20,
                    nonce_span: 100_000,
                })?;
                println!(
                    "MINER_READY control_ipc={} state=idle mode={:?} cpu_duty_pct={} threads={:?}",
                    miner.control_endpoint, mode, duty, threads
                );
                let _ = tokio::signal::ctrl_c().await;
                miner.shutdown().await;
                Ok(())
            })
        }
        cmd @ ("status" | "start" | "pause" | "resume" | "stop") => {
            let ctrl_ipc = require_flag(sub, "--control-ipc")?;
            let ctrl_tok =
                read_token_file(Path::new(&require_flag(sub, "--control-ipc-token-file")?))
                    .map_err(|e| e.to_string())?;
            let req = match cmd {
                "status" => MinerCtrlRequest::GetStatus,
                "start" => MinerCtrlRequest::StartSession {
                    payout_address: require_flag(sub, "--payout-address")?,
                    mode: get_flag(sub, "--mode")
                        .map(|m| parse_mining_mode(&m))
                        .transpose()?,
                    cpu_duty_pct: get_flag(sub, "--cpu-duty")
                        .map(|s| s.parse::<u8>().map(|d| d.clamp(10, 100)).map_err(|e| e.to_string()))
                        .transpose()?,
                    threads: get_flag(sub, "--threads")
                        .map(parse_threads)
                        .transpose()?,
                },
                "pause" => MinerCtrlRequest::PauseSession {
                    reason: get_flag(sub, "--reason"),
                },
                "resume" => MinerCtrlRequest::ResumeSession,
                "stop" => MinerCtrlRequest::StopSession,
                _ => unreachable!(),
            };
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())?;
            rt.block_on(async move {
                let mut stream = ipc_connect(&ctrl_ipc).await.map_err(|e| e.to_string())?;
                ipc_write_frame(
                    &mut stream,
                    &IpcEnvelope::new(
                        1,
                        MinerCtrlRequest::Hello {
                            channel: CHANNEL_MINER_CTRL.into(),
                            auth_token: ctrl_tok,
                            client_name: "upow-cli".into(),
                        },
                    ),
                    DEFAULT_IPC_TIMEOUT,
                )
                .await
                .map_err(|e| e.to_string())?;
                let _ack: IpcEnvelope<MinerCtrlResponse> =
                    ipc_read_frame(&mut stream, DEFAULT_IPC_TIMEOUT)
                        .await
                        .map_err(|e| e.to_string())?;
                ipc_write_frame(&mut stream, &IpcEnvelope::new(2, req), DEFAULT_IPC_TIMEOUT)
                    .await
                    .map_err(|e| e.to_string())?;
                let resp: IpcEnvelope<MinerCtrlResponse> =
                    ipc_read_frame(&mut stream, DEFAULT_IPC_TIMEOUT)
                        .await
                        .map_err(|e| e.to_string())?;
                println!(
                    "{}",
                    serde_json::to_string(&resp.payload).map_err(|e| e.to_string())?
                );
                if matches!(resp.payload, MinerCtrlResponse::Error(_)) {
                    return Err("miner command rejected".into());
                }
                Ok(())
            })
        }
        other => Err(format!("unknown miner subcommand '{other}'")),
    }
}

fn verify_api_network(addr: SocketAddr) -> Result<(), String> {
    if upow_primitives::PUBLIC_TESTNET {
        let (code, body) = http_request_loopback(addr, "GET", "/v1/status", None, None, b"")?;
        let status: serde_json::Value = serde_json::from_str(&body).map_err(|e|e.to_string())?;
        if code != 200 || status["chain_id"] != Hash256(ACTIVE_CHAIN_ID_BYTES).to_hex() {
            return Err("API is not on UPOW-TESTNET-2".into());
        }
    }
    Ok(())
}
