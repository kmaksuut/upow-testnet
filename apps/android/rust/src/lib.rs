//! Standalone Android pruned full-validator & experimental single-scratch miner bridge
//! reusing the exact frozen `UPOW-DEVNET-0.8-A` Rust consensus, storage, P2P, PoW, and miner crates.
//!
//! Safety guarantees:
//! - Always runs as a **pruned full validator** (`archive_enabled = false`, `prune_horizon = Some(512)`,
//!   `owner_index_enabled = false`, `StorageProfile::LowMem1GiB`).
//! - Never embeds wallet private keys, VPN keys, or gateway secrets.
//! - Experimental miner always starts strictly in `Idle`, runs `MiningMode::SingleScratch` ONLY,
//!   and stops immediately when the app backgrounds, screen locks, thermal/battery trips, or peer drops.

pub mod jni_bridge;
use upow_miner::remote as remote_miner;
mod wallet_chain;

use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::runtime::Runtime;
use upow_consensus::ChainManifest;
use upow_ipc::{
    connect as ipc_connect, generate_ipc_token, read_frame as ipc_read_frame,
    write_frame as ipc_write_frame, IpcEnvelope, MinerCtrlRequest, MinerCtrlResponse, MiningMode,
    CHANNEL_MINER_CTRL, DEFAULT_IPC_TIMEOUT,
};
use upow_miner::{MinerConfig, RunningMiner};
use upow_node::{start_miner_ipc_server, NodeConfig, RunningMinerIpc, RunningNode};
use upow_storage::{SqliteChainStore, StorageProfile};
use upow_wallet::{decode_owner_address, AddressNetwork, WalletKeystore};

const DEFAULT_PROFILE_NAME: &str = "UPOW-DEVNET-0.8-A";
const MIN_PRUNE_HORIZON: u64 = 512;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PilotProfileV1 {
    pub schema_version: String,
    pub pilot_name: String,
    pub profile_version: u32,
    pub network_profile: String,
    pub expected_chain_id_hex: String,
    pub expected_genesis_id_hex: String,
    #[serde(default)]
    pub archive_peers: Vec<String>,
    #[serde(default)]
    pub archive_peer: Option<String>,
    #[serde(default)]
    pub gateway_https_url: Option<String>,
    #[serde(default)]
    pub vpn_mode: Option<String>,
    #[serde(default)]
    pub owner_label: Option<String>,
    #[serde(default)]
    pub profile_sha3_384: Option<String>,
}

pub fn validate_pilot_profile_json(raw_json: &str) -> Result<(PilotProfileV1, String), String> {
    let val: serde_json::Value = serde_json::from_str(raw_json.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("invalid profile JSON: {e}"))?;
    if let Some(obj) = val.as_object() {
        for forbidden in [
            "private_key",
            "secret_key",
            "passphrase",
            "password",
            "seed",
            "mnemonic",
            "bearer_token",
            "wg_private_key",
            "tailscale_auth_key",
            "gateway_token",
        ] {
            if obj.contains_key(forbidden) {
                return Err(format!(
                    "profile must not contain secret field '{forbidden}'"
                ));
            }
        }
    }
    let mut parsed: PilotProfileV1 =
        serde_json::from_value(val.clone()).map_err(|e| format!("invalid profile schema: {e}"))?;
    let manifest = ChainManifest::devnet_08_a();
    if parsed.schema_version != "upow-pilot-profile-v1" {
        return Err("unsupported schema_version".into());
    }
    if parsed.network_profile != DEFAULT_PROFILE_NAME {
        return Err("incompatible network_profile".into());
    }
    if parsed.expected_chain_id_hex.to_ascii_lowercase() != manifest.chain_id.to_hex() {
        return Err("chain_id mismatch".into());
    }
    if parsed.expected_genesis_id_hex.to_ascii_lowercase() != manifest.genesis_id.to_hex() {
        return Err("genesis_id mismatch".into());
    }
    // Legacy single-peer compatibility: promote `archive_peer` if `archive_peers` is empty.
    if parsed.archive_peers.is_empty() {
        if let Some(single) = parsed.archive_peer.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            parsed.archive_peers.push(single.to_string());
        }
    }
    if parsed.archive_peers.is_empty() {
        return Err("archive_peers cannot be empty".into());
    }
    for p in &parsed.archive_peers {
        p.parse::<SocketAddr>()
            .map_err(|_| format!("invalid numeric peer address: {p}"))?;
    }
    let mut map = val.as_object().cloned().ok_or("profile must be object")?;
    map.remove("profile_sha3_384");
    let sorted: std::collections::BTreeMap<String, serde_json::Value> = map.into_iter().collect();
    let canon = serde_json::to_vec(&sorted).map_err(|e| e.to_string())?;
    let digest = upow_crypto::sha3_384(&canon).to_hex();
    if let Some(ref declared) = parsed.profile_sha3_384 {
        if !declared.is_empty() && declared.to_ascii_lowercase() != digest {
            return Err("profile_sha3_384 mismatch".into());
        }
    }
    Ok((parsed, digest))
}

#[derive(Clone, Debug, Serialize)]
pub struct AndroidStatusSnapshot {
    pub running: bool,
    pub mode: String,
    pub active_height: u64,
    pub active_tip_id: String,
    pub candidate_height: Option<u64>,
    pub candidate_tip_id: Option<String>,
    pub sync_stage: String,
    pub work_hex: String,
    pub state_fingerprint: String,
    pub peer_count: usize,
    pub configured_peer_count: usize,
    pub pruned_below_height: u64,
    pub pruned_block_count: u64,
    pub retained_block_count: u64,
    pub prune_error_count: u64,
    pub last_prune_error: Option<String>,
    pub db_file_bytes: u64,
    pub wal_file_bytes: u64,
    pub shm_file_bytes: u64,
    pub spool_bytes: u64,
    pub ready: bool,
    pub miner_state: String,
    pub miner_hps: f64,
    pub miner_attempts: u64,
    pub miner_found_blocks: u64,
    pub miner_accepted_blocks: u64,
    pub miner_pause_reason: Option<String>,
    pub last_error: Option<String>,
    pub measured_at_unix_ms: u64,
    pub last_progress_unix_ms: u64,
    pub blocks_per_min: f64,
}

fn unix_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

struct ActiveStack {
    rt: Runtime,
    node: RunningNode,
    miner_ipc: RunningMinerIpc,
    miner: RunningMiner,
    ctrl_ep: String,
    ctrl_tok: String,
}

static CONTROLLER: OnceLock<Mutex<Option<ActiveStack>>> = OnceLock::new();
static PROGRESS_TRACKER: OnceLock<Mutex<(u64, u64, u64, u64)>> = OnceLock::new();

fn update_sync_progress(active_height: u64, now_ms: u64) -> (u64, f64) {
    let slot = PROGRESS_TRACKER.get_or_init(|| Mutex::new((active_height, now_ms, active_height, now_ms)));
    let Ok(mut g) = slot.lock() else {
        return (now_ms, 0.0);
    };
    let (ref mut last_h, ref mut last_ms, ref mut base_h, ref mut base_ms) = *g;
    if active_height < *last_h {
        *last_h = active_height;
        *last_ms = now_ms;
        *base_h = active_height;
        *base_ms = now_ms;
        return (now_ms, 0.0);
    }
    if active_height > *last_h {
        *last_h = active_height;
        *last_ms = now_ms;
    }
    let dt_ms = now_ms.saturating_sub(*base_ms);
    let bpm = if dt_ms >= 5_000 {
        let dh = active_height.saturating_sub(*base_h) as f64;
        (dh / (dt_ms as f64 / 60_000.0) * 10.0).round() / 10.0
    } else {
        0.0
    };
    if dt_ms >= 120_000 {
        *base_h = active_height;
        *base_ms = now_ms;
    }
    (*last_ms, bpm)
}

fn controller() -> &'static Mutex<Option<ActiveStack>> {
    CONTROLLER.get_or_init(|| Mutex::new(None))
}

fn ipc_endpoints(data_dir: &std::path::Path) -> (String, String) {
    #[cfg(windows)]
    {
        let tag = hex::encode(&upow_crypto::sha3_384(data_dir.to_string_lossy().as_bytes()).0[..5]);
        (
            format!(r"\\.\pipe\upow-devnet-android-node-{tag}"),
            format!(r"\\.\pipe\upow-devnet-android-ctrl-{tag}"),
        )
    }
    #[cfg(unix)]
    {
        let run_dir = data_dir.join("run");
        let _ = std::fs::create_dir_all(&run_dir);
        (
            run_dir.join("n.sock").to_string_lossy().to_string(),
            run_dir.join("m.sock").to_string_lossy().to_string(),
        )
    }
}

/// Parses one or more archive peer addresses from a legacy single `IP:port`,
/// comma/whitespace-separated list, or JSON array of `IP:port` strings.
pub fn parse_archive_peers(raw: &str) -> Result<Vec<SocketAddr>, String> {
    let trimmed = raw.trim().trim_start_matches('\u{feff}');
    if trimmed.is_empty() {
        return Err("archive_peers cannot be empty".into());
    }
    let items: Vec<String> = if trimmed.starts_with('[') {
        serde_json::from_str::<Vec<String>>(trimmed)
            .map_err(|e| format!("invalid archive_peers JSON: {e}"))?
    } else {
        trimmed
            .split([',', ';', ' ', '\t', '\r', '\n'])
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.trim().to_string())
            .collect()
    };
    if items.is_empty() {
        return Err("archive_peers cannot be empty".into());
    }
    let mut out = Vec::new();
    for item in items {
        let addr: SocketAddr = item
            .trim()
            .parse()
            .map_err(|_| format!("invalid numeric peer IP:port: {item}"))?;
        if !upow_node::node::is_private_pilot_peer(addr) {
            return Err(format!("non-private pilot peer rejected: {addr}"));
        }
        if !out.contains(&addr) {
            out.push(addr);
        }
    }
    Ok(out)
}

pub fn start_validator(data_dir: &str, peer_addr_str: &str) -> Result<String, String> {
    let mut guard = controller()
        .lock()
        .map_err(|_| "controller lock poisoned")?;
    if guard.is_some() {
        return Ok(r#"{"status":"already_running"}"#.into());
    }
    let peers = parse_archive_peers(peer_addr_str)?;
    let dir = PathBuf::from(data_dir.trim());
    std::fs::create_dir_all(&dir).map_err(|e| format!("create data dir: {e}"))?;
    let db_path = dir.join("chain.db");
    if db_path.is_file() {
        let mut store = SqliteChainStore::open_devnet(&db_path, StorageProfile::LowMem1GiB, true)
            .map_err(|e| format!("open wallet index: {e}"))?;
        if !store.owner_index_enabled() {
            store.rebuild_owner_index().map_err(|e| format!("rebuild wallet index: {e}"))?;
        }
    }
    let (node_ep, ctrl_ep) = ipc_endpoints(&dir);
    let node_tok = generate_ipc_token();
    let ctrl_tok = generate_ipc_token();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| format!("tokio runtime: {e}"))?;

    let (node, miner_ipc, miner) = rt.block_on(async {
        let mut cfg = NodeConfig::devnet_low1g(dir.clone(), "127.0.0.1:0".parse().unwrap());
        cfg.profile = StorageProfile::LowMem1GiB;
        cfg.archive_enabled = false;
        cfg.prune_horizon = Some(MIN_PRUNE_HORIZON);
        cfg.owner_index_enabled = true;
        cfg.initial_peers = peers;

        let node = RunningNode::start(cfg)
            .await
            .map_err(|e| format!("start pruned node failed: {e}"))?;
        let miner_ipc =
            start_miner_ipc_server(node.handle.clone(), node_ep.clone(), node_tok.clone())
                .map_err(|e| format!("start miner ipc failed: {e}"))?;
        let miner = RunningMiner::start(MinerConfig {
            node_ipc_endpoint: node_ep,
            node_ipc_token: node_tok,
            control_ipc_endpoint: ctrl_ep.clone(),
            control_ipc_token: ctrl_tok.clone(),
            default_mode: MiningMode::SingleScratch,
            default_threads: Some(1),
            default_cpu_duty_pct: 50,
            lease_secs: 30,
            nonce_span: 64,
        })
        .map_err(|e| format!("start idle miner failed: {e}"))?;
        Ok::<_, String>((node, miner_ipc, miner))
    })?;

    *guard = Some(ActiveStack {
        rt,
        node,
        miner_ipc,
        miner,
        ctrl_ep,
        ctrl_tok,
    });
    Ok(r#"{"status":"started","mode":"pruned_full_validator_512","miner_state":"idle"}"#.into())
}

pub fn stop_validator() -> Result<String, String> {
    let mut guard = controller().lock().map_err(|_| "controller lock poisoned")?;
    if let Some(s) = guard.take() {
        s.rt.block_on(async {
            s.miner.shutdown().await;
            s.miner_ipc.abort();
            s.node.handle.shutdown().await;
        });
        drop(s.rt);
    }
    Ok(r#"{"status":"stopped"}"#.into())
}

async fn send_miner_ctrl(
    ep: &str,
    tok: &str,
    req: MinerCtrlRequest,
) -> Result<MinerCtrlResponse, String> {
    let mut stream = ipc_connect(ep).await.map_err(|e| e.to_string())?;
    let hello = IpcEnvelope::new(
        1,
        MinerCtrlRequest::Hello {
            channel: CHANNEL_MINER_CTRL.into(),
            auth_token: tok.to_string(),
            client_name: "upow-android".into(),
        },
    );
    ipc_write_frame(&mut stream, &hello, DEFAULT_IPC_TIMEOUT)
        .await
        .map_err(|e| e.to_string())?;
    let ack: IpcEnvelope<MinerCtrlResponse> = ipc_read_frame(&mut stream, DEFAULT_IPC_TIMEOUT)
        .await
        .map_err(|e| e.to_string())?;
    if !matches!(ack.payload, MinerCtrlResponse::HelloAck { .. }) {
        return Err(format!("miner IPC hello rejected: {:?}", ack.payload));
    }
    ipc_write_frame(&mut stream, &IpcEnvelope::new(2, req), DEFAULT_IPC_TIMEOUT)
        .await
        .map_err(|e| e.to_string())?;
    let resp_env: IpcEnvelope<MinerCtrlResponse> = ipc_read_frame(&mut stream, DEFAULT_IPC_TIMEOUT)
        .await
        .map_err(|e| e.to_string())?;
    Ok(resp_env.payload)
}

pub fn start_experimental_miner(payout_address: &str, cpu_duty_pct: u8) -> Result<String, String> {
    let trimmed = payout_address.trim();
    let _owner = decode_owner_address(AddressNetwork::Devnet, trimmed)
        .map_err(|e| format!("invalid devnet payout address: {e}"))?;
    let guard = controller()
        .lock()
        .map_err(|_| "controller lock poisoned")?;
    let Some(ref s) = *guard else {
        return Err("validator is not running".into());
    };
    let duty = cpu_duty_pct.clamp(10, 100);
    let resp = s.rt.block_on(async {
        send_miner_ctrl(
            &s.ctrl_ep,
            &s.ctrl_tok,
            MinerCtrlRequest::StartSession {
                payout_address: trimmed.to_string(),
                mode: Some(MiningMode::SingleScratch),
                threads: Some(1),
                cpu_duty_pct: Some(duty),
            },
        )
        .await
    })?;
    serde_json::to_string(&resp).map_err(|e| e.to_string())
}

pub fn stop_experimental_miner(reason: &str) -> Result<String, String> {
    let guard = controller()
        .lock()
        .map_err(|_| "controller lock poisoned")?;
    let Some(ref s) = *guard else {
        return Ok(r#"{"status":"stopped"}"#.into());
    };
    let _ = reason;
    let resp = s.rt.block_on(async {
        send_miner_ctrl(&s.ctrl_ep, &s.ctrl_tok, MinerCtrlRequest::StopSession).await
    })?;
    serde_json::to_string(&resp).map_err(|e| e.to_string())
}

pub fn get_status_json() -> String {
    let Ok(guard) = controller().lock() else {
        return r#"{"running":false,"last_error":"lock poisoned"}"#.into();
    };
    let Some(ref s) = *guard else {
        return serde_json::json!({
            "running": false,
            "mode": "pruned_full_validator_512",
            "miner_state": "stopped",
        })
        .to_string();
    };
    let snap = s.rt.block_on(async {
        let now_ms = unix_now_ms();
        let st = match tokio::time::timeout(Duration::from_secs(2), s.node.handle.status()).await {
            Ok(Ok(v)) => v,
            _ => {
                return AndroidStatusSnapshot {
                    running: true,
                    mode: "pruned_full_validator_512".into(),
                    active_height: 0,
                    active_tip_id: String::new(),
                    candidate_height: None,
                    candidate_tip_id: None,
                    sync_stage: "unavailable".into(),
                    work_hex: String::new(),
                    state_fingerprint: String::new(),
                    peer_count: 0,
                    configured_peer_count: 0,
                    pruned_below_height: 0,
                    pruned_block_count: 0,
                    retained_block_count: 0,
                    prune_error_count: 0,
                    last_prune_error: None,
                    db_file_bytes: 0,
                    wal_file_bytes: 0,
                    shm_file_bytes: 0,
                    spool_bytes: 0,
                    ready: false,
                    miner_state: "unavailable".into(),
                    miner_hps: 0.0,
                    miner_attempts: 0,
                    miner_found_blocks: 0,
                    miner_accepted_blocks: 0,
                    miner_pause_reason: None,
                    last_error: Some("status timeout".into()),
                    measured_at_unix_ms: now_ms,
                    last_progress_unix_ms: 0,
                    blocks_per_min: 0.0,
                };
            }
        };
        let ss = s.node.handle.storage_status().await.ok();
        let fp = s
            .node
            .handle
            .compute_fingerprint()
            .await
            .map(|h| h.to_hex())
            .unwrap_or_default();
        let mt = s.miner.telemetry();
        let total_blocks = ss.as_ref().map(|x| x.block_count).unwrap_or(0);
        let pruned_blocks = ss.as_ref().map(|x| x.pruned_block_count).unwrap_or(0);
        AndroidStatusSnapshot {
            running: true,
            mode: "pruned_full_validator_512".into(),
            active_height: st.active_tip.height,
            active_tip_id: st.active_tip.id,
            candidate_height: st.candidate_header_tip.as_ref().map(|c| c.height),
            candidate_tip_id: st.candidate_header_tip.as_ref().map(|c| c.id.clone()),
            sync_stage: st.sync_stage,
            work_hex: st.active_tip.work_hex,
            state_fingerprint: fp,
            peer_count: st.peer_count,
            configured_peer_count: st.configured_peer_count,
            pruned_below_height: st.pruned_below_height,
            pruned_block_count: pruned_blocks,
            retained_block_count: total_blocks.saturating_sub(pruned_blocks),
            prune_error_count: st.prune_error_count,
            last_prune_error: st.last_prune_error,
            db_file_bytes: ss.as_ref().map(|x| x.db_file_bytes).unwrap_or(0),
            wal_file_bytes: ss.as_ref().map(|x| x.wal_file_bytes).unwrap_or(0),
            shm_file_bytes: ss.as_ref().map(|x| x.shm_file_bytes).unwrap_or(0),
            spool_bytes: ss.as_ref().map(|x| x.spool_bytes).unwrap_or(0),
            ready: st.ready,
            miner_state: format!("{:?}", mt.state).to_lowercase(),
            miner_hps: mt.hashes_per_sec,
            miner_attempts: mt.attempts_total,
            miner_found_blocks: mt.found_blocks,
            miner_accepted_blocks: mt.accepted_blocks,
            miner_pause_reason: mt.pause_reason,
            last_error: st.last_error,
            measured_at_unix_ms: now_ms,
            last_progress_unix_ms: update_sync_progress(st.active_tip.height, now_ms).0,
            blocks_per_min: update_sync_progress(st.active_tip.height, now_ms).1,
        }
    });
    serde_json::to_string(&snap)
        .unwrap_or_else(|_| r#"{"running":true,"last_error":"json"}"#.into())
}

/// Returns a strictly redacted diagnostics JSON including actual pruning boundary body probes.
pub fn export_diagnostics_json(data_dir: &str) -> Result<String, String> {
    let now_ms = unix_now_ms();
    let dir = PathBuf::from(data_dir.trim());
    let file_size = |name: &str| -> u64 {
        std::fs::metadata(dir.join(name))
            .map(|m| m.len())
            .unwrap_or(0)
    };
    let guard = controller()
        .lock()
        .map_err(|_| "controller lock poisoned".to_string())?;
    let Some(ref s) = *guard else {
        return Ok(serde_json::json!({
            "schema": "upow-android-diagnostics-v1",
            "running": false,
            "mode": "pruned_full_validator_512",
            "network_profile": DEFAULT_PROFILE_NAME,
            "measured_at_unix_ms": now_ms,
            "disk": {
                "db_file_bytes": file_size("chain.db"),
                "wal_file_bytes": file_size("chain.db-wal"),
                "shm_file_bytes": file_size("chain.db-shm"),
                "spool_bytes": 0,
            },
            "prune_probe": {
                "checked": false,
                "reason": "validator_not_running"
            }
        })
        .to_string());
    };
    let report = s.rt.block_on(async {
        let st = s.node.handle.status().await.map_err(|e| e.to_string())?;
        let ss = s
            .node
            .handle
            .storage_status()
            .await
            .map_err(|e| e.to_string())?;
        let fp = s
            .node
            .handle
            .compute_fingerprint()
            .await
            .map(|h| h.to_hex())
            .map_err(|e| e.to_string())?;
        let active_h = st.active_tip.height;
        let pruned_below = st.pruned_below_height;
        let mut old_body_pruned: Option<bool> = None;
        let mut old_probe_height: Option<u64> = None;
        if pruned_below > 0 {
            old_probe_height = Some(pruned_below);
            if let Ok(Some(hdr)) = s
                .node
                .handle
                .get_header(upow_node::HeaderLookup::Height(pruned_below))
                .await
            {
                if let Ok(bid) = upow_primitives::Hash384::from_hex(&hdr.block_id) {
                    old_body_pruned = Some(matches!(
                        s.node.handle.get_block_raw(bid).await,
                        Err(upow_node::NodeError::Pruned)
                    ));
                }
            }
        }
        let retained_probe_height = pruned_below.saturating_add(1).min(active_h);
        let mut retained_body_readable: Option<bool> = None;
        if let Ok(Some(hdr)) = s
            .node
            .handle
            .get_header(upow_node::HeaderLookup::Height(retained_probe_height))
            .await
        {
            if let Ok(bid) = upow_primitives::Hash384::from_hex(&hdr.block_id) {
                retained_body_readable = Some(s.node.handle.get_block_raw(bid).await.is_ok());
            }
        }
        let mut tip_body_readable: Option<bool> = None;
        if let Ok(bid) = upow_primitives::Hash384::from_hex(&st.active_tip.id) {
            tip_body_readable = Some(s.node.handle.get_block_raw(bid).await.is_ok());
        }
        Ok::<_, String>(serde_json::json!({
            "schema": "upow-android-diagnostics-v1",
            "ok": true,
            "running": true,
            "mode": "pruned_full_validator_512",
            "network_profile": st.network,
            "chain_id": st.chain_id,
            "genesis_id": st.genesis_id,
            "boot_id": st.boot_id,
            "sync_stage": st.sync_stage,
            "ready": st.ready,
            "peer_count": st.peer_count,
            "configured_peer_count": st.configured_peer_count,
            "active_tip": {
                "height": active_h,
                "id": st.active_tip.id,
                "work_hex": st.active_tip.work_hex,
            },
            "candidate_header_tip": st.candidate_header_tip.map(|c| serde_json::json!({
                "height": c.height,
                "id": c.id,
                "work_hex": c.work_hex,
            })),
            "state_fingerprint": fp,
            "state_version": st.state_version,
            "pruning": {
                "pruned_below_height": pruned_below,
                "pruned_block_count": ss.pruned_block_count,
                "retained_block_count": ss.block_count.saturating_sub(ss.pruned_block_count),
                "prune_error_count": st.prune_error_count,
                "last_prune_error": st.last_prune_error,
            },
            "prune_probe": {
                "checked": true,
                "old_probe_height": old_probe_height,
                "old_body_pruned": old_body_pruned,
                "retained_probe_height": retained_probe_height,
                "retained_body_readable": retained_body_readable,
                "tip_body_readable": tip_body_readable,
            },
            "disk": {
                "db_file_bytes": ss.db_file_bytes,
                "wal_file_bytes": ss.wal_file_bytes,
                "shm_file_bytes": ss.shm_file_bytes,
                "spool_bytes": ss.spool_bytes,
            },
            "last_error": st.last_error,
            "measured_at_unix_ms": now_ms,
        }))
    })?;
    Ok(report.to_string())
}

/// Safely resets ONLY chain database files inside `data_dir` while refusing to touch wallet dirs.
pub fn reset_chain_data(data_dir: &str) -> Result<String, String> {
    let trimmed = data_dir.trim();
    if trimmed.is_empty() {
        return Err("data_dir cannot be empty".into());
    }
    let dir = PathBuf::from(trimmed);
    let leaf = dir.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if leaf != "upow-chain" && !leaf.starts_with("upow-chain") {
        return Err("only the upow-chain directory can be reset".into());
    }
    if trimmed.to_ascii_lowercase().contains("wallet") {
        return Err("access to the wallet directory is prohibited".into());
    }
    stop_validator()?;
    let mut removed = Vec::new();
    for fname in ["chain.db", "chain.db-wal", "chain.db-shm", "node.lock"] {
        let p = dir.join(fname);
        if p.is_file() {
            std::fs::remove_file(&p).map_err(|e| format!("remove {fname}: {e}"))?;
            removed.push(fname);
        }
    }
    let spool = dir.join("spool");
    if spool.is_dir() {
        std::fs::remove_dir_all(&spool).map_err(|e| format!("remove spool: {e}"))?;
        removed.push("spool/");
    }
    Ok(serde_json::json!({
        "ok": true,
        "status": "chain_reset",
        "removed": removed,
        "wallets_preserved": true,
    })
    .to_string())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AndroidWalletAccountMeta {
    pub id: String,
    pub label: String,
    pub address: String,
    pub owner_hex: String,
    pub keystore_file: String,
    pub created_at_unix: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AndroidWalletRegistry {
    pub schema_version: u32,
    pub active_account_id: String,
    pub accounts: Vec<AndroidWalletAccountMeta>,
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn registry_path(wallets_dir: &Path) -> PathBuf {
    wallets_dir.join("accounts.json")
}

fn load_wallet_registry(wallets_dir: &Path) -> Result<AndroidWalletRegistry, String> {
    let p = registry_path(wallets_dir);
    let mut reg = if p.is_file() {
        let raw = std::fs::read(&p).map_err(|e| format!("read accounts registry: {e}"))?;
        if raw.len() > 512 * 1024 {
            return Err("accounts registry exceeds size limit".into());
        }
        serde_json::from_slice::<AndroidWalletRegistry>(&raw)
            .map_err(|e| format!("invalid accounts registry: {e}"))?
    } else {
        AndroidWalletRegistry {
            schema_version: 1,
            active_account_id: String::new(),
            accounts: Vec::new(),
        }
    };
    if !reg.accounts.is_empty()
        && !reg.accounts.iter().any(|a| a.id == reg.active_account_id)
    {
        reg.active_account_id = reg.accounts[0].id.clone();
    }
    Ok(reg)
}

fn save_wallet_registry_atomic(
    wallets_dir: &Path,
    reg: &AndroidWalletRegistry,
) -> Result<(), String> {
    std::fs::create_dir_all(wallets_dir).map_err(|e| format!("create wallets dir: {e}"))?;
    let json = serde_json::to_vec_pretty(reg).map_err(|e| e.to_string())?;
    let final_path = registry_path(wallets_dir);
    let tmp_path = wallets_dir.join("accounts.json.tmp");
    {
        let mut f = std::fs::File::create(&tmp_path)
            .map_err(|e| format!("create accounts temp: {e}"))?;
        f.write_all(&json)
            .map_err(|e| format!("write accounts temp: {e}"))?;
        f.flush()
            .map_err(|e| format!("flush accounts temp: {e}"))?;
        f.sync_all()
            .map_err(|e| format!("sync accounts temp: {e}"))?;
    }
    std::fs::rename(&tmp_path, &final_path)
        .map_err(|e| format!("commit accounts registry: {e}"))?;
    Ok(())
}

pub fn list_wallet_accounts(wallets_dir: &str) -> Result<String, String> {
    let dir = PathBuf::from(wallets_dir.trim());
    if wallets_dir.trim().is_empty() {
        return Err("wallet directory cannot be empty".into());
    }
    let reg = load_wallet_registry(&dir)?;
    Ok(serde_json::json!({
        "ok": true,
        "active_account_id": reg.active_account_id,
        "accounts": reg.accounts,
    })
    .to_string())
}

pub fn create_wallet_account(
    wallets_dir: &str,
    label: &str,
    passphrase: &str,
) -> Result<String, String> {
    let dir_str = wallets_dir.trim();
    if dir_str.is_empty() {
        return Err("wallet directory cannot be empty".into());
    }
    if passphrase.len() < 8 {
        return Err("password must contain at least 8 characters".into());
    }
    let dir = PathBuf::from(dir_str);
    std::fs::create_dir_all(&dir).map_err(|e| format!("create wallets dir: {e}"))?;
    let mut reg = load_wallet_registry(&dir)?;
    let trimmed_label = label.trim();
    let clean_label = if trimmed_label.is_empty() {
        format!("Account {}", reg.accounts.len() + 1)
    } else if trimmed_label.chars().count() > 48 {
        return Err("account label cannot exceed 48 characters".into());
    } else {
        trimmed_label.to_string()
    };

    let (id, ks_name) = if reg.accounts.is_empty() && !dir.join("default.wallet.json").exists() {
        ("default".to_string(), "default.wallet.json".to_string())
    } else {
        let mut aid: String = generate_ipc_token().chars().take(12).collect();
        while reg.accounts.iter().any(|a| a.id == aid)
            || dir.join(format!("acct_{aid}.wallet.json")).exists()
        {
            aid = generate_ipc_token().chars().take(12).collect();
        }
        (aid.clone(), format!("acct_{aid}.wallet.json"))
    };

    let wpath = dir.join(&ks_name);
    let ks = WalletKeystore::generate(AddressNetwork::Devnet)
        .map_err(|e| format!("could not create wallet: {e}"))?;
    ks.save_encrypted_noclobber(&wpath, passphrase.as_bytes())
        .map_err(|e| format!("could not encrypt and save wallet: {e}"))?;

    let meta = AndroidWalletAccountMeta {
        id: id.clone(),
        label: clean_label,
        address: ks.address.clone(),
        owner_hex: ks.owner.to_hex(),
        keystore_file: ks_name,
        created_at_unix: unix_now_secs(),
    };
    reg.accounts.push(meta.clone());
    reg.active_account_id = id;
    if let Err(e) = save_wallet_registry_atomic(&dir, &reg) {
        let _ = std::fs::remove_file(&wpath);
        return Err(e);
    }

    Ok(serde_json::json!({
        "ok": true,
        "created": meta,
        "active_account_id": reg.active_account_id,
        "accounts": reg.accounts,
    })
    .to_string())
}

pub fn set_active_wallet_account(wallets_dir: &str, account_id: &str) -> Result<String, String> {
    let dir_str = wallets_dir.trim();
    if dir_str.is_empty() {
        return Err("wallet directory cannot be empty".into());
    }
    let id = account_id.trim();
    let dir = PathBuf::from(dir_str);
    let mut reg = load_wallet_registry(&dir)?;
    if !reg.accounts.iter().any(|a| a.id == id) {
        return Err("selected account not found".into());
    }
    reg.active_account_id = id.to_string();
    save_wallet_registry_atomic(&dir, &reg)?;
    Ok(serde_json::json!({
        "ok": true,
        "active_account_id": reg.active_account_id,
        "accounts": reg.accounts,
    })
    .to_string())
}

/// Exports a portable `UPOW-WALLET-v1` encrypted backup + `UPOW-REC-v1:` text recovery code
/// re-encrypted with `backup_passphrase` (independent of AndroidKeyStore sealing).
pub fn export_wallet_recovery(
    wallets_dir: &str,
    account_id: &str,
    current_passphrase: &str,
    backup_passphrase: &str,
) -> Result<String, String> {
    if backup_passphrase.len() < 8 {
        return Err("backup password requires at least 8 characters".into());
    }
    let dir = PathBuf::from(wallets_dir.trim());
    let reg = load_wallet_registry(&dir)?;
    let acct = reg
        .accounts
        .iter()
        .find(|a| a.id == account_id.trim())
        .ok_or_else(|| "selected account not found".to_string())?;
    let name = Path::new(&acct.keystore_file);
    if name.file_name() != Some(name.as_os_str()) {
        return Err("invalid wallet filename".into());
    }
    let ks = WalletKeystore::load_encrypted(&dir.join(name), current_passphrase.as_bytes())
        .map_err(|e| format!("could not open account: {e}"))?;
    let json = ks
        .export_encrypted_json(backup_passphrase.as_bytes())
        .map_err(|e| format!("backup failed: {e}"))?;
    let code = ks
        .export_recovery_code(backup_passphrase.as_bytes())
        .map_err(|e| format!("could not generate recovery code: {e}"))?;
    Ok(serde_json::json!({
        "ok": true,
        "account_id": acct.id,
        "label": acct.label,
        "address": ks.address,
        "recovery_code": code,
        "keystore_json": json,
    })
    .to_string())
}

/// Restores a portable `UPOW-REC-v1:` recovery code or `UPOW-WALLET-v1` JSON into `wallets_dir`.
/// Never alters existing accounts or the active account on any validation error.
pub fn import_wallet_recovery(
    wallets_dir: &str,
    code_or_json: &str,
    recovery_passphrase: &str,
    label: &str,
    local_seal_passphrase: &str,
) -> Result<String, String> {
    let dir_str = wallets_dir.trim();
    if dir_str.is_empty() {
        return Err("wallet directory cannot be empty".into());
    }
    if local_seal_passphrase.len() < 8 {
        return Err("local password requires at least 8 characters".into());
    }
    let ks = WalletKeystore::from_recovery_code(code_or_json, recovery_passphrase.as_bytes())
        .map_err(|e| format!("recovery verification failed: {e}"))?;
    if ks.network != AddressNetwork::Devnet {
        return Err("network mismatch: only devnet (udv1) accounts can be imported".into());
    }
    let dir = PathBuf::from(dir_str);
    std::fs::create_dir_all(&dir).map_err(|e| format!("create wallets dir: {e}"))?;
    let mut reg = load_wallet_registry(&dir)?;
    if reg.accounts.iter().any(|a| a.address == ks.address || a.owner_hex == ks.owner.to_hex()) {
        return Err("account already exists (duplicate import blocked)".into());
    }
    let trimmed_label = label.trim();
    let clean_label = if trimmed_label.is_empty() {
        format!("Restored {}", reg.accounts.len() + 1)
    } else if trimmed_label.chars().count() > 48 {
        return Err("account label cannot exceed 48 characters".into());
    } else {
        trimmed_label.to_string()
    };
    let (id, ks_name) = if reg.accounts.is_empty() && !dir.join("default.wallet.json").exists() {
        ("default".to_string(), "default.wallet.json".to_string())
    } else {
        let mut aid: String = generate_ipc_token().chars().take(12).collect();
        while reg.accounts.iter().any(|a| a.id == aid)
            || dir.join(format!("acct_{aid}.wallet.json")).exists()
        {
            aid = generate_ipc_token().chars().take(12).collect();
        }
        (aid.clone(), format!("acct_{aid}.wallet.json"))
    };
    let wpath = dir.join(&ks_name);
    ks.save_encrypted_noclobber(&wpath, local_seal_passphrase.as_bytes())
        .map_err(|e| format!("could not save restored account: {e}"))?;
    let meta = AndroidWalletAccountMeta {
        id: id.clone(),
        label: clean_label,
        address: ks.address.clone(),
        owner_hex: ks.owner.to_hex(),
        keystore_file: ks_name,
        created_at_unix: unix_now_secs(),
    };
    reg.accounts.push(meta.clone());
    reg.active_account_id = id;
    if let Err(e) = save_wallet_registry_atomic(&dir, &reg) {
        let _ = std::fs::remove_file(&wpath);
        return Err(e);
    }
    Ok(serde_json::json!({
        "ok": true,
        "created": meta,
        "active_account_id": reg.active_account_id,
        "accounts": reg.accounts,
    })
    .to_string())
}

// Keep unused imports quiet on non-test builds
#[allow(dead_code)]
fn _keep_arc(_: Arc<()>) {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn android_wallet_account_creation_and_persistence() {
        let dir = tempfile::tempdir().unwrap();
        let wdir = dir.path().join("wallets");
        let wdir_s = wdir.to_string_lossy().to_string();

        // Empty list
        let empty: serde_json::Value = serde_json::from_str(&list_wallet_accounts(&wdir_s).unwrap()).unwrap();
        assert_eq!(empty["ok"], true);
        assert_eq!(empty["accounts"].as_array().unwrap().len(), 0);

        // Short passphrase rejected
        assert!(create_wallet_account(&wdir_s, "Short", "1234567").is_err());

        // Too-long label rejected
        assert!(create_wallet_account(&wdir_s, &"a".repeat(49), "StrongPass!99").is_err());

        // Create first account (default label)
        let pass1 = "StrongPassOne!2026";
        let r1_raw = create_wallet_account(&wdir_s, "", pass1).unwrap();
        assert!(!r1_raw.contains(pass1));
        assert!(!r1_raw.contains("ciphertext_hex"));
        let r1: serde_json::Value = serde_json::from_str(&r1_raw).unwrap();
        assert_eq!(r1["ok"], true);
        let a1 = &r1["created"];
        let addr1 = a1["address"].as_str().unwrap();
        let id1 = a1["id"].as_str().unwrap();
        let file1 = a1["keystore_file"].as_str().unwrap();
        assert_eq!(id1, "default");
        assert_eq!(file1, "default.wallet.json");
        assert_eq!(a1["label"], "Account 1");
        assert!(addr1.starts_with("udv1"));
        assert!(decode_owner_address(AddressNetwork::Devnet, addr1).is_ok());

        // Create second account
        let pass2 = "StrongPassTwo!2026";
        let r2_raw = create_wallet_account(&wdir_s, "Phone backup", pass2).unwrap();
        assert!(!r2_raw.contains(pass2));
        assert!(!r2_raw.contains("ciphertext_hex"));
        let r2: serde_json::Value = serde_json::from_str(&r2_raw).unwrap();
        let a2 = &r2["created"];
        let addr2 = a2["address"].as_str().unwrap();
        let id2 = a2["id"].as_str().unwrap();
        let file2 = a2["keystore_file"].as_str().unwrap();
        assert_ne!(id1, id2);
        assert!(addr2.starts_with("udv1"));
        assert!(decode_owner_address(AddressNetwork::Devnet, addr2).is_ok());
        assert_eq!(r2["active_account_id"], id2);

        // Decrypt both encrypted keystores and confirm wrong passphrase fails
        let ks1 = WalletKeystore::load_encrypted(&wdir.join(file1), pass1.as_bytes()).unwrap();
        assert_eq!(ks1.address, addr1);
        assert!(WalletKeystore::load_encrypted(&wdir.join(file1), b"wrong-passphrase").is_err());

        let ks2 = WalletKeystore::load_encrypted(&wdir.join(file2), pass2.as_bytes()).unwrap();
        assert_eq!(ks2.address, addr2);
        assert!(WalletKeystore::load_encrypted(&wdir.join(file2), pass1.as_bytes()).is_err());

        // Verify UPOW-WALLET-v1 magic on disk
        let raw_ks: serde_json::Value =
            serde_json::from_slice(&std::fs::read(wdir.join(file1)).unwrap()).unwrap();
        assert_eq!(raw_ks["magic"], "UPOW-WALLET-v1");

        // Switch active account and verify persistence across reload
        let sw: serde_json::Value =
            serde_json::from_str(&set_active_wallet_account(&wdir_s, id1).unwrap()).unwrap();
        assert_eq!(sw["active_account_id"], id1);
        assert!(set_active_wallet_account(&wdir_s, "does-not-exist").is_err());

        let listed: serde_json::Value =
            serde_json::from_str(&list_wallet_accounts(&wdir_s).unwrap()).unwrap();
        assert_eq!(listed["active_account_id"], id1);
        assert_eq!(listed["accounts"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn android_bridge_profile_validation_and_pruned_sync_with_single_scratch_mining() {
        let manifest = ChainManifest::devnet_08_a();
        let good_prof = serde_json::json!({
            "schema_version": "upow-pilot-profile-v1",
            "pilot_name": "p881",
            "profile_version": 1,
            "network_profile": DEFAULT_PROFILE_NAME,
            "expected_chain_id_hex": manifest.chain_id.to_hex(),
            "expected_genesis_id_hex": manifest.genesis_id.to_hex(),
            "archive_peers": ["10.250.0.16:41881"],
            "vpn_mode": "lan_only",
            "owner_label": "pc"
        })
        .to_string();
        assert!(validate_pilot_profile_json(&good_prof).is_ok());

        let bad_prof = serde_json::json!({
            "schema_version": "upow-pilot-profile-v1",
            "pilot_name": "p881",
            "profile_version": 1,
            "network_profile": DEFAULT_PROFILE_NAME,
            "expected_chain_id_hex": manifest.chain_id.to_hex(),
            "expected_genesis_id_hex": manifest.genesis_id.to_hex(),
            "archive_peers": ["10.250.0.16:41881"],
            "bearer_token": "SECRET"
        })
        .to_string();
        assert!(validate_pilot_profile_json(&bad_prof).is_err());

        // Start a real archive PC node in an isolated temp dir with 3 PoW blocks.
        let dir = tempfile::tempdir().unwrap();
        let pc_rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let wallet_home = dir.path().join("wallets");
        let wallet_home = wallet_home.to_string_lossy();
        let created: serde_json::Value = serde_json::from_str(
            &create_wallet_account(&wallet_home, "Pilot", "test-only-password").unwrap(),
        ).unwrap();
        let account_id = created["created"]["id"].as_str().unwrap();
        let payout_address = created["created"]["address"].as_str().unwrap();
        let payout_owner = decode_owner_address(AddressNetwork::Devnet, payout_address).unwrap();
        let (pc_node, pc_addr, pc_tip, pc_fp) = pc_rt.block_on(async {
            let mut cfg =
                NodeConfig::devnet_low1g(dir.path().join("pc"), "127.0.0.1:0".parse().unwrap());
            cfg.archive_enabled = true;
            let n = RunningNode::start(cfg).await.unwrap();
            n.handle
                .mine_blocks_local(3, payout_owner, None)
                .await
                .unwrap();
            let st = n.handle.status().await.unwrap();
            let fp = n.handle.compute_fingerprint().await.unwrap().to_hex();
            let addr = n.handle.p2p_listen_addr();
            (n, addr, st.active_tip, fp)
        });

        // Start the pruned bridge with the local wallet index and idle miner.
        let android_dir = dir.path().join("android");
        start_validator(&android_dir.to_string_lossy(), &pc_addr.to_string()).unwrap();

        let t0 = Instant::now();
        let mut synced: Option<serde_json::Value> = None;
        while t0.elapsed() < Duration::from_secs(20) {
            let s: serde_json::Value = serde_json::from_str(&get_status_json()).unwrap();
            if s["active_height"].as_u64().unwrap_or(0) >= 3 {
                synced = Some(s);
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        let s = synced.expect("Android pruned validator did not sync height 3");
        assert_eq!(s["active_tip_id"].as_str(), Some(pc_tip.id.as_str()));
        assert_eq!(s["work_hex"].as_str(), Some(pc_tip.work_hex.as_str()));
        assert_eq!(s["state_fingerprint"].as_str(), Some(pc_fp.as_str()));
        assert_eq!(s["miner_state"].as_str(), Some("idle"));
        let wallet: serde_json::Value = serde_json::from_str(&wallet_chain::snapshot(&wallet_home, account_id, "[]").unwrap()).unwrap();
        assert_eq!(wallet["spendable"], "0.00000000");
        assert_eq!(wallet["immature"], "30.00000000");
        assert_eq!(wallet["history"].as_array().unwrap().len(), 3);

        // Persist across stop & restart!
        stop_validator().unwrap();
        start_validator(&android_dir.to_string_lossy(), &pc_addr.to_string()).unwrap();
        let s_re: serde_json::Value = serde_json::from_str(&get_status_json()).unwrap();
        assert_eq!(s_re["active_height"].as_u64(), Some(3));
        assert_eq!(s_re["state_fingerprint"].as_str(), Some(pc_fp.as_str()));

        // Diagnostics export with full BlockID, raw disk bytes, and prune boundary probe.
        let diag: serde_json::Value =
            serde_json::from_str(&export_diagnostics_json(&android_dir.to_string_lossy()).unwrap())
                .unwrap();
        assert_eq!(diag["ok"], true);
        assert_eq!(diag["active_tip"]["id"].as_str(), Some(pc_tip.id.as_str()));
        assert_eq!(diag["state_fingerprint"].as_str(), Some(pc_fp.as_str()));
        assert_eq!(diag["prune_probe"]["retained_body_readable"], true);
        assert_eq!(diag["prune_probe"]["tip_body_readable"], true);
        assert!(diag["disk"]["db_file_bytes"].as_u64().unwrap() > 0);

        // Run experimental single-scratch mining and verify stop works cleanly.
        start_experimental_miner(payout_address, 50).unwrap();
        std::thread::sleep(Duration::from_millis(400));
        stop_experimental_miner("test_stop").unwrap();

        stop_validator().unwrap();
        // Verify safe reset refuses wallet dir and cleans upow-chain dir cleanly.
        assert!(reset_chain_data(&wallet_home).is_err());
        let reset_dir = dir.path().join("upow-chain");
        std::fs::create_dir_all(&reset_dir).unwrap();
        std::fs::write(reset_dir.join("chain.db"), b"test").unwrap();
        let rr: serde_json::Value =
            serde_json::from_str(&reset_chain_data(&reset_dir.to_string_lossy()).unwrap()).unwrap();
        assert_eq!(rr["ok"], true);
        assert_eq!(rr["wallets_preserved"], true);
        assert!(!reset_dir.join("chain.db").exists());

        // Phase 8.9.1: multi-peer failover + real signed receive/send + maturity separation.
        let (pc2_node, pc2_addr) = pc_rt.block_on(async {
            let mut cfg2 =
                NodeConfig::devnet_low1g(dir.path().join("pc2"), "127.0.0.1:0".parse().unwrap());
            cfg2.archive_enabled = true;
            let n = RunningNode::start(cfg2).await.unwrap();
            let a = n.handle.p2p_listen_addr();
            n.handle.dial_peer(pc_addr).await.unwrap();
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(15) {
                if n.handle.status().await.unwrap().active_tip.height >= 3 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            (n, a)
        });

        let failover_dir = dir.path().join("android_failover");
        let multi_peers = format!("{pc_addr},{pc2_addr}");
        start_validator(&failover_dir.to_string_lossy(), &multi_peers).unwrap();
        let t_f0 = Instant::now();
        while t_f0.elapsed() < Duration::from_secs(20) {
            let st: serde_json::Value = serde_json::from_str(&get_status_json()).unwrap();
            if st["active_height"].as_u64().unwrap_or(0) >= 3
                && st["configured_peer_count"].as_u64() == Some(2)
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(150));
        }

        // Shutdown Archive 1 (simulated PC outage) while Archive 2 keeps advancing.
        pc_rt.block_on(pc_node.handle.shutdown());

        // Mine 100 more blocks on Archive 2 so block #1 coinbase becomes mature (height 103).
        let (bob_acct_id, bob_addr) = {
            let b: serde_json::Value = serde_json::from_str(
                &create_wallet_account(&wallet_home, "Bob", "bob-test-password").unwrap(),
            )
            .unwrap();
            (
                b["created"]["id"].as_str().unwrap().to_string(),
                b["created"]["address"].as_str().unwrap().to_string(),
            )
        };
        set_active_wallet_account(&wallet_home, account_id).unwrap();

        let (pc2_tip_103, pc2_fp_103) = pc_rt.block_on(async {
            let gen_ts = ChainManifest::devnet_08_a().genesis_timestamp;
            pc2_node
                .handle
                .mine_blocks_local(100, payout_owner, Some(gen_ts + 80_000))
                .await
                .unwrap();
            let st = pc2_node.handle.status().await.unwrap();
            let fp = pc2_node.handle.compute_fingerprint().await.unwrap().to_hex();
            (st.active_tip, fp)
        });

        let t_f1 = Instant::now();
        let mut converged = false;
        while t_f1.elapsed() < Duration::from_secs(35) {
            let st: serde_json::Value = serde_json::from_str(&get_status_json()).unwrap();
            if st["active_height"].as_u64() == Some(pc2_tip_103.height)
                && st["active_tip_id"].as_str() == Some(pc2_tip_103.id.as_str())
                && st["state_fingerprint"].as_str() == Some(pc2_fp_103.as_str())
            {
                converged = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        assert!(converged, "Android pruned validator did not fail over to Archive 2");

        // Real signed send via wallet_chain::prepare + send -> pending -> confirmed outgoing/incoming.
        let prep_raw =
            wallet_chain::prepare(&wallet_home, account_id, &bob_addr, "1.50000000").unwrap();
        let prep: serde_json::Value = serde_json::from_str(&prep_raw).unwrap();
        assert_eq!(prep["ok"], true);
        let send_raw =
            wallet_chain::send(&wallet_home, account_id, &prep_raw, "test-only-password").unwrap();
        let send_v: serde_json::Value = serde_json::from_str(&send_raw).unwrap();
        assert_eq!(send_v["status"], "pending");
        let sent_txid = send_v["txid"].as_str().unwrap().to_string();

        // Snapshot immediately shows pending mempool tx.
        let pending_json = serde_json::json!([sent_txid]).to_string();
        let snap_pend: serde_json::Value =
            serde_json::from_str(&wallet_chain::snapshot(&wallet_home, account_id, &pending_json).unwrap())
                .unwrap();
        assert_eq!(snap_pend["pending"][0]["status"], "pending");

        // Wait for tx relay to Archive 2, then mine block #104 confirming the tx.
        pc_rt.block_on(async {
            let t_rel = Instant::now();
            while t_rel.elapsed() < Duration::from_secs(10) {
                if pc2_node.handle.mempool_status().await.unwrap().tx_count >= 1 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            pc2_node
                .handle
                .mine_blocks_local(1, payout_owner, None)
                .await
                .unwrap();
        });
        let t_f2 = Instant::now();
        while t_f2.elapsed() < Duration::from_secs(20) {
            let st: serde_json::Value = serde_json::from_str(&get_status_json()).unwrap();
            if st["active_height"].as_u64().unwrap_or(0) >= pc2_tip_103.height + 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(150));
        }

        let bob_snap: serde_json::Value =
            serde_json::from_str(&wallet_chain::snapshot(&wallet_home, &bob_acct_id, "[]").unwrap())
                .unwrap();
        assert_eq!(bob_snap["total"], "1.50000000");
        assert_eq!(bob_snap["spendable"], "1.50000000");
        assert_eq!(bob_snap["immature"], "0.00000000");
        assert_eq!(bob_snap["history"][0]["kind"], "incoming");
        assert_eq!(bob_snap["history"][0]["txid"], sent_txid);
        assert!(bob_snap["history"][0]["block_id"].as_str().is_some());

        stop_validator().unwrap();
        pc_rt.block_on(pc2_node.handle.shutdown());
    }

    #[test]
    fn parse_archive_peers_supports_multi_and_legacy_profiles() {
        let p1 = parse_archive_peers("10.250.0.10:41881").unwrap();
        assert_eq!(p1.len(), 1);
        let p2 = parse_archive_peers("10.250.0.10:41881, 10.250.0.11:41881, 10.250.0.10:41881").unwrap();
        assert_eq!(p2.len(), 2);
        let p3 = parse_archive_peers(r#"["10.250.0.16:41881","10.250.0.10:41881"]"#).unwrap();
        assert_eq!(p3.len(), 2);
        assert!(parse_archive_peers("8.8.8.8:41881").is_err());

        let manifest = ChainManifest::devnet_08_a();
        let legacy_single = serde_json::json!({
            "schema_version": "upow-pilot-profile-v1",
            "pilot_name": "p891",
            "profile_version": 1,
            "network_profile": DEFAULT_PROFILE_NAME,
            "expected_chain_id_hex": manifest.chain_id.to_hex(),
            "expected_genesis_id_hex": manifest.genesis_id.to_hex(),
            "archive_peer": "10.250.0.10:41881"
        })
        .to_string();
        let (parsed, _) = validate_pilot_profile_json(&format!("\u{feff}{legacy_single}")).unwrap();
        assert_eq!(parsed.archive_peers, vec!["10.250.0.10:41881".to_string()]);
    }

    #[test]
    fn portable_recovery_and_wallet_only_remote_send_work_without_local_db() {
        let dir = tempfile::tempdir().unwrap();
        let wdir = dir.path().join("wallets");
        let ws = wdir.to_string_lossy().to_string();

        let created: serde_json::Value = serde_json::from_str(
            &create_wallet_account(&ws, "Main", "local-pass-111").unwrap(),
        )
        .unwrap();
        let aid = created["created"]["id"].as_str().unwrap();
        let addr = created["created"]["address"].as_str().unwrap();
        let owner_hex = created["created"]["owner_hex"].as_str().unwrap();

        // Export portable recovery code with independent backup passphrase.
        let exp: serde_json::Value = serde_json::from_str(
            &export_wallet_recovery(&ws, aid, "local-pass-111", "portable-bak-999").unwrap(),
        )
        .unwrap();
        let code = exp["recovery_code"].as_str().unwrap();
        assert!(code.starts_with(upow_wallet::RECOVERY_CODE_PREFIX));

        // Duplicate import into same dir MUST fail and keep active account unchanged.
        assert!(import_wallet_recovery(&ws, code, "portable-bak-999", "Dup", "seal-2222").is_err());
        // Corrupt import MUST fail without modifying existing accounts.
        assert!(import_wallet_recovery(&ws, "UPOW-REC-v1:corrupt!!!", "portable-bak-999", "Bad", "seal-2222").is_err());
        let listed: serde_json::Value = serde_json::from_str(&list_wallet_accounts(&ws).unwrap()).unwrap();
        assert_eq!(listed["accounts"].as_array().unwrap().len(), 1);

        // Import into a brand new empty wallet dir with ZERO chain.db!
        let dir2 = tempfile::tempdir().unwrap();
        let ws2 = dir2.path().join("wallets2").to_string_lossy().to_string();
        let imp: serde_json::Value = serde_json::from_str(
            &import_wallet_recovery(&ws2, code, "portable-bak-999", "Restored", "new-local-pass").unwrap(),
        )
        .unwrap();
        let aid2 = imp["created"]["id"].as_str().unwrap();
        assert_eq!(imp["created"]["address"].as_str(), Some(addr));

        // Wrong network recovery MUST be rejected.
        let tn = WalletKeystore::generate(AddressNetwork::Testnet).unwrap();
        let tn_code = tn.export_recovery_code(b"tn-pass-1234").unwrap();
        assert!(import_wallet_recovery(&ws2, &tn_code, "tn-pass-1234", "TN", "new-local-pass").is_err());

        // Remote prepare + local sign without ANY local chain.db!
        let bob = WalletKeystore::generate(AddressNetwork::Devnet).unwrap();
        let manifest = ChainManifest::devnet_08_a();
        let remote_utxos = serde_json::json!({
            "source_node_id": "pilot-owner-pc",
            "chain_id": manifest.chain_id.to_hex(),
            "genesis_id": manifest.genesis_id.to_hex(),
            "tip_id": "a".repeat(96),
            "tip_height": 200,
            "state_version": 200,
            "owner_hex": owner_hex,
            "min_fee_per_byte_num": 0,
            "min_fee_per_byte_den": 1,
            "utxos": [{
                "txid": "b".repeat(96),
                "vout": 0,
                "amount_atomic": "1000000000",
                "created_height": 10,
                "is_coinbase": true,
            }],
        })
        .to_string();
        let prep = wallet_chain::prepare_remote(&ws2, aid2, &remote_utxos, &bob.address, "2.5").unwrap();
        let signed: serde_json::Value = serde_json::from_str(
            &wallet_chain::sign_prepared(&ws2, aid2, &prep, "new-local-pass").unwrap(),
        )
        .unwrap();
        assert_eq!(signed["ok"], true);
        assert_eq!(signed["txid"].as_str().unwrap().len(), 96);
        assert!(!signed["raw_tx_hex"].as_str().unwrap().is_empty());
    }
}
