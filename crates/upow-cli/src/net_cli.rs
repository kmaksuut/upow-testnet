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
use upow_ipc::{
    connect as ipc_connect, read_frame as ipc_read_frame, read_token_file,
    write_frame as ipc_write_frame, IpcEnvelope, MinerCtrlRequest, MinerCtrlResponse, MiningMode,
    CHANNEL_MINER_CTRL, DEFAULT_IPC_TIMEOUT,
};
use upow_miner::{MinerConfig, RunningMiner};
use upow_node::{start_miner_ipc_server, NodeConfig, RunningNode};
use upow_primitives::{Hash256, Hash384, OutPoint, ACTIVE_CHAIN_ID_BYTES};
use upow_storage::StorageProfile;
use upow_wallet::{
    backup_keystore_noclobber, compute_balance, format_upow_atomic, parse_upow_atomic,
    prepare_plan_v2, prepare_transfer_plan, restore_keystore_noclobber, sign_transfer_plan,
    simulate_plan, AddressNetwork, PlanIntent, UnsignedTransferPlan, WalletKeystore,
};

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

fn http_request_loopback(
    addr: SocketAddr,
    method: &str,
    path: &str,
    bearer: Option<&str>,
    content_type: Option<&str>,
    body: &[u8],
) -> Result<(u16, String), String> {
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
        .take(16 * 1024 * 1024)
        .read_to_end(&mut resp)
        .map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&resp).to_string();
    let code: u16 = text
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    let body_s = text
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_string())
        .unwrap_or_default();
    Ok((code, body_s))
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

pub fn run_wallet_cmd(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err("expected wallet subcommand: new|address|balance|prepare-transfer|sign|submit|backup|restore".into());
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
            Ok(())
        }
        "address" => {
            let wpath = PathBuf::from(require_flag(sub, "--wallet-file")?);
            let raw = std::fs::read_to_string(&wpath).map_err(|e| e.to_string())?;
            let v: serde_json::Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            println!("address={}", v["address"].as_str().unwrap_or(""));
            println!("owner={}", v["owner_hex"].as_str().unwrap_or(""));
            Ok(())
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
            Ok(())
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
            Ok(())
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
            Ok(())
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
            Ok(())
        }
        "simulate" => {
            let wpath = PathBuf::from(require_flag(sub, "--wallet-file")?);
            let api_addr = parse_addr(&require_flag(sub, "--api")?)?;
            let plan_path = PathBuf::from(require_flag(sub, "--plan")?);
            let raw = std::fs::read_to_string(&wpath).map_err(|e| e.to_string())?;
            let v: serde_json::Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            let owner_hex = v["owner_hex"].as_str().ok_or("missing owner_hex")?;
            let owner = Hash384::from_hex(owner_hex).map_err(|e| e.to_string())?;
            let plan_bytes = std::fs::read(&plan_path).map_err(|e| e.to_string())?;
            let plan: UnsignedTransferPlan =
                serde_json::from_slice(&plan_bytes).map_err(|e| e.to_string())?;
            let snap = fetch_all_owner_utxos(api_addr, owner_hex, owner, true)?;
            let report = simulate_plan(&plan, &snap.utxos, 1, 4096);
            println!("{}", serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?);
            Ok(())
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
            Ok(())
        }
        "submit" => {
            let signed_path = PathBuf::from(require_flag(sub, "--signed")?);
            let api_addr = parse_addr(&require_flag(sub, "--api")?)?;
            let bearer = get_flag(sub, "--bearer-token-file")
                .map(|p| {
                    std::fs::read_to_string(p)
                        .map(|s| s.trim().to_string())
                        .map_err(|e| e.to_string())
                })
                .transpose()?;
            verify_api_network(api_addr)?;
            let raw_json = std::fs::read_to_string(&signed_path).map_err(|e| e.to_string())?;
            let v: serde_json::Value =
                serde_json::from_str(&raw_json).map_err(|e| e.to_string())?;
            let tx_bytes = hex::decode(v["raw_tx_hex"].as_str().ok_or("missing raw_tx_hex")?)
                .map_err(|e| e.to_string())?;
            let (code, body) = http_request_loopback(
                api_addr,
                "POST",
                "/v1/tx/submit",
                bearer.as_deref(),
                Some("application/octet-stream"),
                &tx_bytes,
            )?;
            if code != 200 {
                return Err(format!("HTTP {code}: {body}"));
            }
            println!("{body}");
            Ok(())
        }
        "backup" => {
            let src = PathBuf::from(require_flag(sub, "--wallet-file")?);
            let dst = PathBuf::from(require_flag(sub, "--out")?);
            backup_keystore_noclobber(&src, &dst).map_err(|e| e.to_string())?;
            println!("WALLET_BACKUP_OK out={}", dst.display());
            Ok(())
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
            Ok(())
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
            Ok(())
        }
        other => Err(format!("unknown wallet subcommand '{other}'")),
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
        .unwrap_or_else(|| "127.0.0.1:4101".parse().unwrap());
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
    let min_payout_atomic: u64 = get_flag(sub, "--min-payout-atomic")
        .map(|s| s.parse::<u64>().map_err(|e| e.to_string()))
        .transpose()?
        .unwrap_or(5_000_000);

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
        scfg.p2pool.min_payout_atomic = min_payout_atomic;
        let stratum = upow_node::start_stratum_server(node.handle.clone(), scfg).await?;
        let st = node.handle.status().await.map_err(|e| e.to_string())?;
        println!(
            "POOL_READY stratum={} p2p={} height={} profile={}",
            stratum.bind_addr(),
            node.handle.p2p_listen_addr(),
            st.active_tip.height,
            profile.name()
        );
        let _ = tokio::signal::ctrl_c().await;
        stratum.shutdown().await;
        if let Some(api) = api_server {
            api.abort();
        }
        node.handle.shutdown().await;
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
            let payout_addr = require_flag(sub, "--payout-address")?;
            let payout_owner =
                upow_wallet::decode_owner_address(AddressNetwork::active(), &payout_addr)
                    .map_err(|e| format!("invalid payout address: {e}"))?;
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
                let stats = upow_node::run_stratum_miner(
                    server,
                    payout_owner,
                    worker,
                    threads,
                    duty,
                    stop,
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
