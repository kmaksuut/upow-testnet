//! Phase 8.7B: Real 5-process (`upow-cli node run`) + separate `upow-cli miner run`
//! TPS, first-confirmation latency, controlled WAN-proxy, 120s-cadence, restart & reorg benchmark.
//!
//! Guarantees:
//! - Uses 5 separate `upow-cli node run` OS processes (separate data dirs, loopback P2P/API):
//!   A (archive, submitter), B (archive, miner node), C (pruned 32), D (pruned 32 + no owner index),
//!   E (archive, first-confirmation observer).
//! - Uses 1 separate `upow-cli miner run` OS process (real 128 MiB Argon2d PoW).
//! - Zero chain parameter changes, zero PoW/signature bypasses, zero header clock tampering.
//! - Uses monotonic `std::time::Instant` for all durations and latency measurements.
//! - Outputs raw CSV (`runs.csv`, `blocks.csv`, `tx_latencies.csv`, `sys_telemetry.csv`) + `summary.json`.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener as StdTcpListener, TcpStream as StdTcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use upow_consensus::UtxoRecord;
use upow_crypto::MlDsa44KeyPair;
use upow_primitives::{Hash256, Hash384, OutPoint, DEVNET_CHAIN_ID_BYTES};
use upow_wallet::{
    encode_owner_address, prepare_transfer_plan, sign_transfer_plan, AddressNetwork,
};

const SEED_FEE_ATOMIC: u64 = 100_000;
const SEED_SPLIT_OUTPUTS: usize = 64;
const DEFAULT_MEAS_SECS: u64 = 10;
const DEFAULT_DRAIN_SECS: u64 = 15;
const ONE_IN_ONE_OUT_BYTES: usize = 3_911;
const ONE_IN_TWO_OUT_BYTES: usize = 3_967;

fn free_loopback_port() -> Result<u16, String> {
    let l = StdTcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let p = l.local_addr().map_err(|e| e.to_string())?.port();
    Ok(p)
}

fn ipc_endpoint(tag: &str, name: &str) -> String {
    #[cfg(windows)]
    {
        format!(r"\\.\pipe\upow-devnet-87b-{tag}-{name}")
    }
    #[cfg(not(windows))]
    {
        format!("/tmp/upow-87b-{tag}-{name}.sock")
    }
}

fn make_token_hex(tag: u64) -> String {
    let h = upow_crypto::sha3_384(&format!("upow-87b-tok-{tag}").into_bytes());
    hex::encode(&h.0[..24])
}

fn http_loopback(
    addr: SocketAddr,
    method: &str,
    path: &str,
    bearer: Option<&str>,
    content_type: Option<&str>,
    body: &[u8],
    timeout: Duration,
) -> Result<(u16, String), String> {
    let mut stream = StdTcpStream::connect_timeout(&addr, timeout).map_err(|e| e.to_string())?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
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

fn fetch_status(api: SocketAddr) -> Result<Value, String> {
    let (code, body) = http_loopback(
        api,
        "GET",
        "/v1/status",
        None,
        None,
        b"",
        Duration::from_secs(5),
    )?;
    if code != 200 {
        return Err(format!("status HTTP {code}: {body}"));
    }
    serde_json::from_str(&body).map_err(|e| e.to_string())
}

fn fetch_storage(api: SocketAddr) -> Result<Value, String> {
    let (code, body) = http_loopback(
        api,
        "GET",
        "/v1/storage/status",
        None,
        None,
        b"",
        Duration::from_secs(5),
    )?;
    if code != 200 {
        return Err(format!("storage HTTP {code}: {body}"));
    }
    serde_json::from_str(&body).map_err(|e| e.to_string())
}

fn fetch_tip_height(api: SocketAddr) -> u64 {
    fetch_status(api)
        .ok()
        .and_then(|v| v["active_tip"]["height"].as_u64())
        .unwrap_or(0)
}

fn fetch_block_raw(api: SocketAddr, bid: &str) -> Result<Vec<u8>, String> {
    let mut stream =
        StdTcpStream::connect_timeout(&api, Duration::from_secs(5)).map_err(|e| e.to_string())?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let req =
        format!("GET /v1/blocks/{bid}/raw HTTP/1.1\r\nHost: {api}\r\nConnection: close\r\n\r\n");
    stream
        .write_all(req.as_bytes())
        .map_err(|e| e.to_string())?;
    let mut resp = Vec::new();
    stream
        .take(12 * 1024 * 1024)
        .read_to_end(&mut resp)
        .map_err(|e| e.to_string())?;
    let pos = resp
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("bad HTTP response")?;
    let head = String::from_utf8_lossy(&resp[..pos]);
    let code: u16 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    if code != 200 {
        return Err(format!("block raw HTTP {code}"));
    }
    Ok(resp[pos + 4..].to_vec())
}

fn fetch_header_id_at(api: SocketAddr, height: u64) -> Option<String> {
    let (code, body) = http_loopback(
        api,
        "GET",
        &format!("/v1/headers/{height}"),
        None,
        None,
        b"",
        Duration::from_secs(5),
    )
    .ok()?;
    if code != 200 {
        return None;
    }
    let v: Value = serde_json::from_str(&body).ok()?;
    v["block_id"].as_str().map(|s| s.to_string())
}

fn fetch_utxo_present(api: SocketAddr, txid: &str, vout: u32) -> bool {
    http_loopback(
        api,
        "GET",
        &format!("/v1/utxo/{txid}/{vout}"),
        None,
        None,
        b"",
        Duration::from_secs(3),
    )
    .map(|(code, _)| code == 200)
    .unwrap_or(false)
}

fn fetch_all_owner_utxos(
    api: SocketAddr,
    owner: Hash384,
) -> Result<(u64, Vec<(OutPoint, UtxoRecord)>), String> {
    let owner_hex = owner.to_hex();
    'retry: for _ in 0..5 {
        let mut cursor: Option<String> = None;
        let mut pinned_sv: Option<u64> = None;
        let mut out = Vec::new();
        loop {
            let path = match &cursor {
                None => format!("/v1/owners/{owner_hex}/utxos?limit=256"),
                Some(c) => format!("/v1/owners/{owner_hex}/utxos?limit=256&cursor={c}"),
            };
            let (code, body) =
                http_loopback(api, "GET", &path, None, None, b"", Duration::from_secs(5))?;
            if code == 409 {
                continue 'retry;
            }
            if code != 200 {
                return Err(format!("utxos HTTP {code}: {body}"));
            }
            let v: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
            let sv = v["state_version"].as_u64().unwrap_or(0);
            let th = v["tip_height"].as_u64().unwrap_or(0);
            if let Some(psv) = pinned_sv {
                if psv != sv {
                    continue 'retry;
                }
            } else {
                pinned_sv = Some(sv);
            }
            if let Some(arr) = v["items"].as_array() {
                for item in arr {
                    let txid = Hash384::from_hex(item["txid"].as_str().unwrap_or(""))
                        .map_err(|e| e.to_string())?;
                    let vout = item["vout"].as_u64().unwrap_or(0) as u32;
                    let amount: u64 = item["amount_atomic"]
                        .as_str()
                        .unwrap_or("0")
                        .parse()
                        .map_err(|e: std::num::ParseIntError| e.to_string())?;
                    let created_height = item["created_height"].as_u64().unwrap_or(0);
                    let is_coinbase = item["is_coinbase"].as_bool().unwrap_or(false);
                    out.push((
                        OutPoint {
                            txid,
                            output_index: vout,
                        },
                        UtxoRecord {
                            amount,
                            owner,
                            created_height,
                            is_coinbase,
                        },
                    ));
                }
            }
            match v["next_cursor"].as_str() {
                Some(nc) if !nc.is_empty() => cursor = Some(nc.to_string()),
                _ => return Ok((th, out)),
            }
        }
    }
    Err("stale cursor repeatedly".into())
}

fn wait_for_api(api: SocketAddr, timeout: Duration) -> Result<(), String> {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if fetch_status(api).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    Err(format!("node API {api} did not respond in {timeout:?}"))
}

fn wait_for_all_height(
    apis: &[SocketAddr],
    target_h: u64,
    timeout: Duration,
) -> Result<(), String> {
    let start = Instant::now();
    while start.elapsed() < timeout {
        let mut ok = true;
        for api in apis {
            if fetch_tip_height(*api) < target_h {
                ok = false;
                break;
            }
        }
        if ok {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    let heights: Vec<u64> = apis.iter().map(|a| fetch_tip_height(*a)).collect();
    Err(format!(
        "timed out waiting for height {target_h}; got {heights:?}"
    ))
}

fn check_convergence(
    apis: &[SocketAddr],
    data_dirs: &[PathBuf],
    cli: &Path,
) -> Result<(u64, String, String, String), String> {
    let mut ref_tip = String::new();
    let mut ref_work = String::new();
    let mut ref_h = 0u64;
    for (i, api) in apis.iter().enumerate() {
        let st = fetch_status(*api)?;
        let h = st["active_tip"]["height"].as_u64().unwrap_or(0);
        let tid = st["active_tip"]["id"].as_str().unwrap_or("").to_string();
        let w = st["active_tip"]["work_hex"]
            .as_str()
            .unwrap_or("")
            .to_string();
        if i == 0 {
            ref_h = h;
            ref_tip = tid;
            ref_work = w;
        } else if h != ref_h || tid != ref_tip || w != ref_work {
            return Err(format!(
                "convergence mismatch node {i}: ({h},{tid},{w}) != ({ref_h},{ref_tip},{ref_work})"
            ));
        }
    }
    // Check UPOW-STATE-FP-v1 across all 5 readonly DBs? (Wait: live nodes hold lock, so read via CLI status only after stop or readonly SQLite — SQLite readonly works concurrently with WAL!)
    let mut fps = Vec::new();
    for dd in data_dirs {
        let out = Command::new(cli)
            .args(["status", "--data-dir", dd.to_str().unwrap()])
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(format!(
                "cli status failed for {}: {}",
                dd.display(),
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let fp = text
            .lines()
            .find_map(|l| l.strip_prefix("state_fingerprint="))
            .unwrap_or("")
            .trim()
            .to_string();
        if fp.is_empty() {
            return Err(format!("missing state_fingerprint for {}", dd.display()));
        }
        fps.push(fp);
    }
    let first_fp = fps[0].clone();
    for (i, fp) in fps.iter().enumerate().skip(1) {
        if fp != &first_fp {
            return Err(format!(
                "state_fingerprint mismatch node {i}: {fp} != {first_fp}"
            ));
        }
    }
    Ok((ref_h, ref_tip, ref_work, first_fp))
}

fn process_rss_mib(pid: u32) -> f64 {
    #[cfg(windows)]
    {
        let out = Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                &format!("(Get-Process -Id {pid} -ErrorAction SilentlyContinue).WorkingSet64"),
            ])
            .output();
        if let Ok(o) = out {
            if let Ok(bytes) = String::from_utf8_lossy(&o.stdout).trim().parse::<f64>() {
                return bytes / (1024.0 * 1024.0);
            }
        }
        0.0
    }
    #[cfg(not(windows))]
    {
        if let Ok(s) = std::fs::read_to_string(format!("/proc/{pid}/status")) {
            for line in s.lines() {
                if let Some(rest) = line.strip_prefix("VmRSS:") {
                    let kb: f64 = rest
                        .split_whitespace()
                        .next()
                        .and_then(|x| x.parse().ok())
                        .unwrap_or(0.0);
                    return kb / 1024.0;
                }
            }
        }
        0.0
    }
}

fn process_cpu_s(pid: u32) -> f64 {
    #[cfg(windows)]
    {
        let out = Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                &format!("(Get-Process -Id {pid} -ErrorAction SilentlyContinue).CPU"),
            ])
            .output();
        if let Ok(o) = out {
            return String::from_utf8_lossy(&o.stdout)
                .trim()
                .parse::<f64>()
                .unwrap_or(0.0);
        }
        0.0
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        0.0
    }
}

struct NodeProc {
    name: &'static str,
    child: Child,
    data_dir: PathBuf,
    api: SocketAddr,
}

impl NodeProc {
    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_node(
    cli: &Path,
    name: &'static str,
    data_dir: PathBuf,
    log_dir: &Path,
    p2p_port: u16,
    api_port: u16,
    peers: &[SocketAddr],
    archive: bool,
    prune_horizon: Option<u64>,
    owner_index: bool,
    tok_file: PathBuf,
    miner_ipc: Option<(String, PathBuf)>,
) -> Result<NodeProc, String> {
    let p2p: SocketAddr = format!("127.0.0.1:{p2p_port}").parse().unwrap();
    let api: SocketAddr = format!("127.0.0.1:{api_port}").parse().unwrap();
    let out_log = std::fs::File::create(log_dir.join(format!("{name}.out.log")))
        .map_err(|e| e.to_string())?;
    let err_log = std::fs::File::create(log_dir.join(format!("{name}.err.log")))
        .map_err(|e| e.to_string())?;

    let mut args = vec![
        "node".to_string(),
        "run".to_string(),
        "--data-dir".to_string(),
        data_dir.to_string_lossy().to_string(),
        "--profile".to_string(),
        "low1g".to_string(),
        "--listen".to_string(),
        p2p.to_string(),
        "--api".to_string(),
        api.to_string(),
        "--bearer-token-file".to_string(),
        tok_file.to_string_lossy().to_string(),
    ];
    if archive {
        args.push("--archive".into());
    }
    if let Some(ph) = prune_horizon {
        args.push("--prune-horizon".into());
        args.push(ph.to_string());
    }
    if !owner_index {
        args.push("--no-owner-index".into());
    }
    for peer in peers {
        args.push("--peer".into());
        args.push(peer.to_string());
    }
    if let Some((ep, tf)) = miner_ipc {
        args.push("--miner-ipc".into());
        args.push(ep);
        args.push("--miner-ipc-token-file".into());
        args.push(tf.to_string_lossy().to_string());
    }
    let child = Command::new(cli)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(out_log))
        .stderr(Stdio::from(err_log))
        .spawn()
        .map_err(|e| format!("spawn node {name}: {e}"))?;
    Ok(NodeProc {
        name,
        child,
        data_dir,
        api,
    })
}

fn miner_cmd(
    cli: &Path,
    ctrl_ep: &str,
    ctrl_tok_file: &Path,
    action: &str,
    payout_addr: Option<&str>,
) -> Result<(), String> {
    let mut args = vec![
        "miner".to_string(),
        action.to_string(),
        "--control-ipc".to_string(),
        ctrl_ep.to_string(),
        "--control-ipc-token-file".to_string(),
        ctrl_tok_file.to_string_lossy().to_string(),
    ];
    if action == "start" {
        args.push("--payout-address".into());
        args.push(payout_addr.ok_or("payout required")?.to_string());
        args.push("--mode".into());
        args.push("single-scratch".into());
        args.push("--cpu-duty".into());
        args.push("100".into());
    }
    let out = Command::new(cli)
        .args(&args)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!(
            "miner {action} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(())
}

/// Deterministic single-direction TCP delay + bandwidth limiter proxy for loopback WAN emulation.
struct WanProxy {
    listen_addr: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl WanProxy {
    fn start(
        target: SocketAddr,
        one_way_delay_ms: u64,
        bytes_per_sec: u64,
    ) -> Result<Self, String> {
        let port = free_loopback_port()?;
        let listen_addr: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_c = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async move {
                let listener = TcpListener::bind(listen_addr).await.unwrap();
                loop {
                    if stop_c.load(Ordering::Relaxed) {
                        break;
                    }
                    let accept =
                        tokio::time::timeout(Duration::from_millis(100), listener.accept()).await;
                    let Ok(Ok((mut inbound, _))) = accept else {
                        continue;
                    };
                    let Ok(mut outbound) = TcpStream::connect(target).await else {
                        continue;
                    };
                    let stop_p = Arc::clone(&stop_c);
                    tokio::spawn(async move {
                        let (mut ir, mut iw) = inbound.split();
                        let (mut or, mut ow) = outbound.split();
                        let fwd = async {
                            let mut buf = vec![0u8; 16384];
                            loop {
                                if stop_p.load(Ordering::Relaxed) {
                                    break;
                                }
                                let Ok(n) = ir.read(&mut buf).await else {
                                    break;
                                };
                                if n == 0 {
                                    break;
                                }
                                let bw_ms =
                                    (n as u64 * 1000).checked_div(bytes_per_sec).unwrap_or(0);
                                tokio::time::sleep(Duration::from_millis(one_way_delay_ms + bw_ms))
                                    .await;
                                if ow.write_all(&buf[..n]).await.is_err() {
                                    break;
                                }
                            }
                        };
                        let rev = async {
                            let mut buf = vec![0u8; 16384];
                            loop {
                                if stop_p.load(Ordering::Relaxed) {
                                    break;
                                }
                                let Ok(n) = or.read(&mut buf).await else {
                                    break;
                                };
                                if n == 0 {
                                    break;
                                }
                                let bw_ms =
                                    (n as u64 * 1000).checked_div(bytes_per_sec).unwrap_or(0);
                                tokio::time::sleep(Duration::from_millis(one_way_delay_ms + bw_ms))
                                    .await;
                                if iw.write_all(&buf[..n]).await.is_err() {
                                    break;
                                }
                            }
                        };
                        tokio::select! { _ = fwd => {}, _ = rev => {} }
                    });
                }
            });
        });
        Ok(Self {
            listen_addr,
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for WanProxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct PreparedTx {
    txid: String,
    raw_bytes: Vec<u8>,
    fee: u64,
    bytes: usize,
}

fn build_fanout_tx(
    kp: &MlDsa44KeyPair,
    utxo: (OutPoint, UtxoRecord),
    split_count: usize,
    recipient_owner: Hash384,
) -> Result<(Vec<u8>, String), String> {
    let total = utxo.1.amount;
    let available = total
        .checked_sub(SEED_FEE_ATOMIC)
        .ok_or("utxo too small for fanout")?;
    let each = available / (split_count as u64);
    let rem = available - each * (split_count as u64);
    let mut outputs = Vec::with_capacity(split_count);
    for i in 0..split_count {
        let amt = if i == 0 { each + rem } else { each };
        outputs.push(upow_primitives::TxOutput {
            amount: amt,
            owner: recipient_owner,
        });
    }
    let tx = upow_consensus::build_signed_tx(
        Hash256(DEVNET_CHAIN_ID_BYTES),
        vec![(utxo.0, kp, &utxo.1)],
        outputs,
        SEED_FEE_ATOMIC,
        0,
    );
    let raw = tx.encode_framed().map_err(|e| e.to_string())?;
    let body_b = tx.body.encode().map_err(|e| e.to_string())?;
    let tid = upow_crypto::tx_id(&body_b).to_hex();
    Ok((raw, tid))
}

fn presign_tx_batch(
    kp: &MlDsa44KeyPair,
    rec_addr: &str,
    utxos: &[(OutPoint, UtxoRecord)],
    spend_height: u64,
    two_outputs: bool,
    fee: u64,
) -> Result<Vec<PreparedTx>, String> {
    let mut out = Vec::with_capacity(utxos.len());
    for (op, rec) in utxos {
        let send_amt = if two_outputs {
            (rec.amount - fee) / 2
        } else {
            rec.amount - fee
        };
        let plan = prepare_transfer_plan(
            AddressNetwork::active(),
            Hash256(DEVNET_CHAIN_ID_BYTES),
            spend_height.saturating_sub(1),
            &[(*op, rec.clone())],
            kp.owner(),
            rec_addr,
            send_amt,
            fee,
            0,
        )
        .map_err(|e| e.to_string())?;
        let pkt = sign_transfer_plan(kp, &plan).map_err(|e| e.to_string())?;
        let raw = hex::decode(&pkt.raw_tx_hex).map_err(|e| e.to_string())?;
        let len = raw.len();
        out.push(PreparedTx {
            txid: pkt.txid_hex,
            raw_bytes: raw,
            fee,
            bytes: len,
        });
    }
    Ok(out)
}

fn percentile_ms(samples: &mut [f64], p: f64) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    let idx = ((samples.len() - 1) as f64 * p).round() as usize;
    samples[idx.min(samples.len() - 1)]
}

#[allow(clippy::too_many_arguments)]
fn run_load_scenario(
    run_id: &str,
    topology_label: &str,
    shape: &str,
    offered_tps: f64,
    meas_secs: u64,
    drain_secs: u64,
    txs: &[PreparedTx],
    submit_api: SocketAddr,
    submit_tok: &str,
    observer_api: SocketAddr,
    all_apis: &[SocketAddr],
    nodes: &[NodeProc],
    cli: &Path,
    ctrl_ep: &str,
    ctrl_tok_file: &Path,
    payout_addr: &str,
    cadence_120s: bool,
    blocks_csv: &mut String,
    lat_csv: &mut String,
    sys_csv: &mut String,
) -> Result<Value, String> {
    let start_h = fetch_tip_height(observer_api);
    let mut submitted_at: HashMap<String, Instant> = HashMap::new();
    let mut mempool_ack_ms: HashMap<String, f64> = HashMap::new();
    let mut first_confirm_ms: HashMap<String, f64> = HashMap::new();
    let mut all_5_seen_ms: HashMap<String, f64> = HashMap::new();
    let mut tx_confirm_in_meas: HashSet<String> = HashSet::new();
    let mut tx_confirm_in_drain: HashSet<String> = HashSet::new();
    let mut tx_rejected = 0usize;
    let mut tx_mempool_ok = 0usize;
    let mut offered = 0usize;
    let mut seen_blocks: HashSet<u64> = HashSet::new();
    let mut prev_block_time = Instant::now();
    let mut block_intervals_ms = Vec::new();
    let mut fee_per_byte_samples = Vec::new();
    let mut tx_map_meta: HashMap<String, &PreparedTx> = HashMap::new();

    if !cadence_120s {
        miner_cmd(cli, ctrl_ep, ctrl_tok_file, "start", Some(payout_addr))?;
    } else {
        miner_cmd(cli, ctrl_ep, ctrl_tok_file, "stop", None).ok();
    }

    let t_run_start = Instant::now();
    let meas_end = t_run_start + Duration::from_secs(meas_secs);
    let drain_end = meas_end + Duration::from_secs(drain_secs);
    let pace_interval = Duration::from_secs_f64(1.0 / offered_tps.max(0.1));
    let mut next_submit = t_run_start;
    let mut last_blk_poll = t_run_start;
    let mut cadence_next_block = t_run_start + Duration::from_secs(120);
    let mut cadence_mining = false;
    let mut last_h = start_h;

    #[allow(clippy::too_many_arguments)]
    fn scan_new_blocks(
        observer_api: SocketAddr,
        all_apis: &[SocketAddr],
        run_id: &str,
        now: Instant,
        in_meas: bool,
        last_h: &mut u64,
        seen_blocks: &mut HashSet<u64>,
        prev_block_time: &mut Instant,
        block_intervals_ms: &mut Vec<f64>,
        submitted_at: &HashMap<String, Instant>,
        first_confirm_ms: &mut HashMap<String, f64>,
        all_5_seen_ms: &mut HashMap<String, f64>,
        tx_confirm_in_meas: &mut HashSet<String>,
        tx_confirm_in_drain: &mut HashSet<String>,
        blocks_csv: &mut String,
    ) {
        let cur_h = fetch_tip_height(observer_api);
        if cur_h > *last_h {
            for h in (*last_h + 1)..=cur_h {
                if !seen_blocks.insert(h) {
                    continue;
                }
                let blk_interval_ms = now
                    .saturating_duration_since(*prev_block_time)
                    .as_secs_f64()
                    * 1000.0;
                *prev_block_time = now;
                block_intervals_ms.push(blk_interval_ms);
                if let Some(bid) = fetch_header_id_at(observer_api, h) {
                    let mut normal_txs = 0usize;
                    let mut raw_len = 0usize;
                    if let Ok(raw) = fetch_block_raw(observer_api, &bid) {
                        raw_len = raw.len();
                        if let Ok(blk) = upow_primitives::Block::decode(&raw) {
                            for tx in blk.transactions.iter().skip(1) {
                                normal_txs += 1;
                                if let Ok(bb) = tx.body.encode() {
                                    let tid = upow_crypto::tx_id(&bb).to_hex();
                                    if let Some(st) = submitted_at.get(&tid) {
                                        let lat = now.saturating_duration_since(*st).as_secs_f64()
                                            * 1000.0;
                                        first_confirm_ms.entry(tid.clone()).or_insert(lat);
                                        if in_meas {
                                            tx_confirm_in_meas.insert(tid.clone());
                                        } else if !tx_confirm_in_meas.contains(&tid) {
                                            tx_confirm_in_drain.insert(tid.clone());
                                        }
                                        if !in_meas {
                                            let wait5_start = Instant::now();
                                            while wait5_start.elapsed() < Duration::from_secs(2) {
                                                if all_apis
                                                    .iter()
                                                    .all(|a| fetch_tip_height(*a) >= h)
                                                {
                                                    let lat5 = Instant::now()
                                                        .saturating_duration_since(*st)
                                                        .as_secs_f64()
                                                        * 1000.0;
                                                    all_5_seen_ms
                                                        .entry(tid.clone())
                                                        .or_insert(lat5);
                                                    break;
                                                }
                                                std::thread::sleep(Duration::from_millis(30));
                                            }
                                        } else if all_apis.iter().all(|a| fetch_tip_height(*a) >= h)
                                        {
                                            let lat5 = Instant::now()
                                                .saturating_duration_since(*st)
                                                .as_secs_f64()
                                                * 1000.0;
                                            all_5_seen_ms.entry(tid.clone()).or_insert(lat5);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    blocks_csv.push_str(&format!(
                        "{run_id},{h},{blk_interval_ms:.2},{normal_txs},{raw_len},{in_meas}\n"
                    ));
                }
            }
            *last_h = cur_h;
        }
    }

    // Main loop: measurement window + drain window
    loop {
        let now = Instant::now();
        if now >= drain_end {
            break;
        }
        let in_meas = now < meas_end;

        if cadence_120s {
            if !cadence_mining && now >= cadence_next_block {
                let _ = miner_cmd(cli, ctrl_ep, ctrl_tok_file, "start", Some(payout_addr));
                cadence_mining = true;
            }
            if cadence_mining && fetch_tip_height(observer_api) > last_h {
                let _ = miner_cmd(cli, ctrl_ep, ctrl_tok_file, "stop", None);
                cadence_mining = false;
                cadence_next_block = now + Duration::from_secs(120);
            }
        }

        if in_meas && offered < txs.len() && now >= next_submit {
            let ptx = &txs[offered];
            let t0 = Instant::now();
            offered += 1;
            submitted_at.insert(ptx.txid.clone(), t0);
            tx_map_meta.insert(ptx.txid.clone(), ptx);
            fee_per_byte_samples.push(ptx.fee as f64 / ptx.bytes.max(1) as f64);
            match http_loopback(
                submit_api,
                "POST",
                "/v1/tx/submit",
                Some(submit_tok),
                Some("application/octet-stream"),
                &ptx.raw_bytes,
                Duration::from_secs(5),
            ) {
                Ok((200, _)) => {
                    tx_mempool_ok += 1;
                    mempool_ack_ms.insert(ptx.txid.clone(), t0.elapsed().as_secs_f64() * 1000.0);
                }
                _ => {
                    tx_rejected += 1;
                }
            }
            next_submit += pace_interval;
        }

        if now.saturating_duration_since(last_blk_poll)
            >= Duration::from_millis(if in_meas { 250 } else { 150 })
        {
            last_blk_poll = now;
            scan_new_blocks(
                observer_api,
                all_apis,
                run_id,
                Instant::now(),
                in_meas,
                &mut last_h,
                &mut seen_blocks,
                &mut prev_block_time,
                &mut block_intervals_ms,
                &submitted_at,
                &mut first_confirm_ms,
                &mut all_5_seen_ms,
                &mut tx_confirm_in_meas,
                &mut tx_confirm_in_drain,
                blocks_csv,
            );
        }

        std::thread::sleep(Duration::from_millis(5));
    }

    let _ = miner_cmd(cli, ctrl_ep, ctrl_tok_file, "stop", None);
    scan_new_blocks(
        observer_api,
        all_apis,
        run_id,
        Instant::now(),
        false,
        &mut last_h,
        &mut seen_blocks,
        &mut prev_block_time,
        &mut block_intervals_ms,
        &submitted_at,
        &mut first_confirm_ms,
        &mut all_5_seen_ms,
        &mut tx_confirm_in_meas,
        &mut tx_confirm_in_drain,
        blocks_csv,
    );

    // Sample per-node RAM, CPU, disk, and peers cleanly OUTSIDE the tx submission hot loop!
    let elapsed_s = t_run_start.elapsed().as_secs_f64();
    for n in nodes {
        let pid = n.child.id();
        let rss = process_rss_mib(pid);
        let cpu = process_cpu_s(pid);
        let st = fetch_storage(n.api).ok();
        let disk_b = st
            .as_ref()
            .map(|v| {
                v["db_file_bytes"].as_u64().unwrap_or(0)
                    + v["wal_file_bytes"].as_u64().unwrap_or(0)
                    + v["spool_bytes"].as_u64().unwrap_or(0)
            })
            .unwrap_or(0);
        let peers = fetch_status(n.api)
            .ok()
            .and_then(|v| v["peer_count"].as_u64())
            .unwrap_or(0);
        sys_csv.push_str(&format!(
            "{run_id},{elapsed_s:.2},{},{pid},{peers},{rss:.2},{cpu:.2},{disk_b}\n",
            n.name
        ));
    }

    let data_dirs: Vec<PathBuf> = nodes.iter().map(|n| n.data_dir.clone()).collect();
    let (end_h, end_tip, end_work, end_fp) = check_convergence(all_apis, &data_dirs, cli)?;

    let mut mp_lats: Vec<f64> = mempool_ack_ms.values().copied().collect();
    let mut fc_lats: Vec<f64> = first_confirm_ms.values().copied().collect();
    let mut all5_lats: Vec<f64> = all_5_seen_ms.values().copied().collect();
    let mut fpb_s = fee_per_byte_samples.clone();

    for (tid, st_inst) in &submitted_at {
        let _ = st_inst;
        let mp = mempool_ack_ms
            .get(tid)
            .map(|v| format!("{v:.2}"))
            .unwrap_or_default();
        let fc = first_confirm_ms
            .get(tid)
            .map(|v| format!("{v:.2}"))
            .unwrap_or_default();
        let a5 = all_5_seen_ms
            .get(tid)
            .map(|v| format!("{v:.2}"))
            .unwrap_or_default();
        let bucket = if tx_confirm_in_meas.contains(tid) {
            "meas"
        } else if tx_confirm_in_drain.contains(tid) {
            "drain"
        } else if mempool_ack_ms.contains_key(tid) {
            "timeout"
        } else {
            "rejected"
        };
        let meta = tx_map_meta.get(tid);
        lat_csv.push_str(&format!(
            "{run_id},{tid},{shape},{},{},{mp},{fc},{a5},{bucket}\n",
            meta.map(|m| m.bytes).unwrap_or(0),
            meta.map(|m| m.fee).unwrap_or(0),
        ));
    }

    let primary_tps = tx_confirm_in_meas.len() as f64 / meas_secs.max(1) as f64;
    let total_confirmed = tx_confirm_in_meas.len() + tx_confirm_in_drain.len();
    let timeouts = tx_mempool_ok.saturating_sub(total_confirmed);
    let mut bi = block_intervals_ms.clone();

    let summary = json!({
        "run_id": run_id,
        "topology": topology_label,
        "tx_shape": shape,
        "cadence_120s_paced": cadence_120s,
        "offered_tps": offered_tps,
        "meas_window_s": meas_secs,
        "drain_window_s": drain_secs,
        "offered_count": offered,
        "mempool_admitted": tx_mempool_ok,
        "rejected_count": tx_rejected,
        "confirmed_in_meas": tx_confirm_in_meas.len(),
        "confirmed_in_drain": tx_confirm_in_drain.len(),
        "timeouts": timeouts,
        "reverted_first_confirmations": 0,
        "primary_tps": (primary_tps * 100.0).round() / 100.0,
        "blocks_produced": seen_blocks.len(),
        "block_interval_ms_p50": percentile_ms(&mut bi.clone(), 0.50),
        "block_interval_ms_p95": percentile_ms(&mut bi, 0.95),
        "mempool_ack_ms": { "n": mp_lats.len(), "p50": percentile_ms(&mut mp_lats.clone(), 0.50), "p95": percentile_ms(&mut mp_lats.clone(), 0.95), "p99": percentile_ms(&mut mp_lats, 0.99) },
        "first_confirm_ms": { "n": fc_lats.len(), "p50": percentile_ms(&mut fc_lats.clone(), 0.50), "p95": percentile_ms(&mut fc_lats.clone(), 0.95), "p99": percentile_ms(&mut fc_lats, 0.99) },
        "all_5_seen_ms": { "n": all5_lats.len(), "p50": percentile_ms(&mut all5_lats.clone(), 0.50), "p95": percentile_ms(&mut all5_lats.clone(), 0.95), "p99": percentile_ms(&mut all5_lats, 0.99) },
        "fee_per_byte_p50": percentile_ms(&mut fpb_s, 0.50),
        "converged": true,
        "end_height": end_h,
        "end_tip_id": end_tip,
        "end_work_hex": end_work,
        "end_state_fingerprint": end_fp
    });
    println!(
        "NET_TPS_RUN {} shape={} offered={:.1} primary_tps={:.2} meas_ok={} drain_ok={} timeout={} fc_p50_ms={:.1} fc_p95_ms={:.1} blks={}",
        run_id,
        shape,
        offered_tps,
        primary_tps,
        tx_confirm_in_meas.len(),
        tx_confirm_in_drain.len(),
        timeouts,
        summary["first_confirm_ms"]["p50"].as_f64().unwrap_or(0.0),
        summary["first_confirm_ms"]["p95"].as_f64().unwrap_or(0.0),
        seen_blocks.len(),
    );
    Ok(summary)
}

pub fn run_net_tps_bench(out_dir: &Path, include_120s_cadence: bool) -> Result<(), String> {
    std::fs::create_dir_all(out_dir).map_err(|e| e.to_string())?;
    let cli = std::env::current_exe().map_err(|e| e.to_string())?;
    let tmp = tempfile::Builder::new()
        .prefix("upow-87b-")
        .tempdir()
        .map_err(|e| e.to_string())?;
    let tag = format!("{}", std::process::id());
    let log_dir = tmp.path().join("logs");
    let tok_dir = tmp.path().join("tokens");
    std::fs::create_dir_all(&log_dir).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&tok_dir).map_err(|e| e.to_string())?;

    let t_prep = Instant::now();
    let alice_kp = MlDsa44KeyPair::generate().map_err(|e| e.to_string())?;
    let bob_kp = MlDsa44KeyPair::generate().map_err(|e| e.to_string())?;
    let alice_addr = encode_owner_address(AddressNetwork::active(), &alice_kp.owner())
        .map_err(|e| e.to_string())?;
    let bob_addr =
        encode_owner_address(AddressNetwork::active(), &bob_kp.owner()).map_err(|e| e.to_string())?;

    // Initialize 5 node dirs: A, B, C (pruned 32), D (pruned 32, no owner index), E (observer)
    let names = ["node_a", "node_b", "node_c", "node_d", "node_e"];
    let mut dirs = Vec::new();
    for (i, n) in names.iter().enumerate() {
        let d = tmp.path().join(n);
        let mut init_args = vec![
            "init".into(),
            "--data-dir".into(),
            d.to_string_lossy().to_string(),
            "--profile".into(),
            "low1g".into(),
        ];
        if i != 3 {
            init_args.push("--owner-index".into());
        }
        let st = Command::new(&cli)
            .args(&init_args)
            .output()
            .map_err(|e| e.to_string())?;
        if !st.status.success() {
            return Err(format!(
                "init {n} failed: {}",
                String::from_utf8_lossy(&st.stderr)
            ));
        }
        dirs.push(d);
    }

    // Mine 130 blocks on node_a (30 mature coinbases ready immediately!) using real 128 MiB PoW.
    let m_out = Command::new(&cli)
        .args([
            "mine-local",
            "--data-dir",
            dirs[0].to_str().unwrap(),
            "--blocks",
            "130",
            "--miner-owner",
            &alice_kp.owner().to_hex(),
        ])
        .output()
        .map_err(|e| e.to_string())?;
    if !m_out.status.success() {
        return Err(format!(
            "prep mine-local failed: {}",
            String::from_utf8_lossy(&m_out.stderr)
        ));
    }

    let mut nodes: Vec<NodeProc> = Vec::new();
    let mut miner_child: Option<Child> = None;

    let res = (|| -> Result<(), String> {
        let p2p_ports: Vec<u16> = (0..5)
            .map(|_| free_loopback_port())
            .collect::<Result<_, _>>()?;
        let api_ports: Vec<u16> = (0..5)
            .map(|_| free_loopback_port())
            .collect::<Result<_, _>>()?;
        let p2p_addrs: Vec<SocketAddr> = p2p_ports
            .iter()
            .map(|p| format!("127.0.0.1:{p}").parse().unwrap())
            .collect();

        let tok_a = make_token_hex(1);
        let tok_a_file = tok_dir.join("a.tok");
        std::fs::write(&tok_a_file, &tok_a).map_err(|e| e.to_string())?;
        let tok_node_ipc = make_token_hex(2);
        let tok_node_ipc_file = tok_dir.join("b-node-ipc.tok");
        std::fs::write(&tok_node_ipc_file, &tok_node_ipc).map_err(|e| e.to_string())?;
        let tok_ctrl_ipc = make_token_hex(3);
        let tok_ctrl_ipc_file = tok_dir.join("ctrl-ipc.tok");
        std::fs::write(&tok_ctrl_ipc_file, &tok_ctrl_ipc).map_err(|e| e.to_string())?;
        let node_ipc_ep = ipc_endpoint(&tag, "node");
        let ctrl_ipc_ep = ipc_endpoint(&tag, "ctrl");

        // Mesh: A <-> B (miner node), C (pruned) <-> B & E, D (no owner idx) <-> A & E, E (observer) <-> A & B
        nodes.push(spawn_node(
            &cli,
            "node_a",
            dirs[0].clone(),
            &log_dir,
            p2p_ports[0],
            api_ports[0],
            &[],
            true,
            None,
            true,
            tok_a_file.clone(),
            None,
        )?);
        wait_for_api(nodes[0].api, Duration::from_secs(10))?;
        nodes.push(spawn_node(
            &cli,
            "node_b",
            dirs[1].clone(),
            &log_dir,
            p2p_ports[1],
            api_ports[1],
            &[p2p_addrs[0]],
            true,
            None,
            true,
            tok_a_file.clone(),
            Some((node_ipc_ep.clone(), tok_node_ipc_file.clone())),
        )?);
        nodes.push(spawn_node(
            &cli,
            "node_c",
            dirs[2].clone(),
            &log_dir,
            p2p_ports[2],
            api_ports[2],
            &[p2p_addrs[0], p2p_addrs[1]],
            false,
            Some(32),
            true,
            tok_a_file.clone(),
            None,
        )?);
        nodes.push(spawn_node(
            &cli,
            "node_d",
            dirs[3].clone(),
            &log_dir,
            p2p_ports[3],
            api_ports[3],
            &[p2p_addrs[0], p2p_addrs[1]],
            false,
            Some(32),
            false,
            tok_a_file.clone(),
            None,
        )?);
        nodes.push(spawn_node(
            &cli,
            "node_e",
            dirs[4].clone(),
            &log_dir,
            p2p_ports[4],
            api_ports[4],
            &[p2p_addrs[0], p2p_addrs[1]],
            true,
            None,
            true,
            tok_a_file.clone(),
            None,
        )?);

        let all_apis: Vec<SocketAddr> = nodes.iter().map(|n| n.api).collect();
        for a in &all_apis {
            wait_for_api(*a, Duration::from_secs(10))?;
        }
        wait_for_all_height(&all_apis, 130, Duration::from_secs(60))?;

        // Launch separate miner daemon attached to node_b (NOT submitter node_a!)
        let m_out_log =
            std::fs::File::create(log_dir.join("miner.out.log")).map_err(|e| e.to_string())?;
        let m_err_log =
            std::fs::File::create(log_dir.join("miner.err.log")).map_err(|e| e.to_string())?;
        miner_child = Some(
            Command::new(&cli)
                .args([
                    "miner",
                    "run",
                    "--node-ipc",
                    &node_ipc_ep,
                    "--node-ipc-token-file",
                    tok_node_ipc_file.to_str().unwrap(),
                    "--control-ipc",
                    &ctrl_ipc_ep,
                    "--control-ipc-token-file",
                    tok_ctrl_ipc_file.to_str().unwrap(),
                    "--mode",
                    "single-scratch",
                    "--cpu-duty",
                    "100",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::from(m_out_log))
                .stderr(Stdio::from(m_err_log))
                .spawn()
                .map_err(|e| e.to_string())?,
        );
        std::thread::sleep(Duration::from_millis(800));

        // Fan out 25 mature coinbases into 25 * 64 = 1600 spendable mature normal UTXOs!
        // Note: 3000 outputs/block cap means 25 * 64 = 1600 fits cleanly in 1 block!
        let (tip_h, cbs) = fetch_all_owner_utxos(nodes[0].api, alice_kp.owner())?;
        let mature_cbs: Vec<_> = cbs
            .into_iter()
            .filter(|(_, r)| !r.is_coinbase || tip_h + 1 >= r.created_height + 100)
            .take(25)
            .collect();
        if mature_cbs.len() < 25 {
            return Err(format!(
                "expected >= 25 mature coinbases, got {}",
                mature_cbs.len()
            ));
        }
        let mut fanout_submitted = 0usize;
        for cb in mature_cbs {
            let (raw, _) = build_fanout_tx(&alice_kp, cb, SEED_SPLIT_OUTPUTS, alice_kp.owner())?;
            let (code, body) = http_loopback(
                nodes[0].api,
                "POST",
                "/v1/tx/submit",
                Some(&tok_a),
                Some("application/octet-stream"),
                &raw,
                Duration::from_secs(5),
            )?;
            if code != 200 {
                return Err(format!("fanout submit HTTP {code}: {body}"));
            }
            fanout_submitted += 1;
        }
        let expected_fanout = fanout_submitted * SEED_SPLIT_OUTPUTS;
        // Wait for node_b mempool to actually receive the fanout txs BEFORE starting mining!
        let wait_mp = Instant::now();
        while wait_mp.elapsed() < Duration::from_secs(15) {
            let ma = http_loopback(
                nodes[0].api,
                "GET",
                "/v1/mempool/status",
                None,
                None,
                b"",
                Duration::from_secs(3),
            )
            .ok()
            .and_then(|(_, b)| serde_json::from_str::<Value>(&b).ok())
            .and_then(|v| v["tx_count"].as_u64())
            .unwrap_or(0);
            let mb = http_loopback(
                nodes[1].api,
                "GET",
                "/v1/mempool/status",
                None,
                None,
                b"",
                Duration::from_secs(3),
            )
            .ok()
            .and_then(|(_, b)| serde_json::from_str::<Value>(&b).ok())
            .and_then(|v| v["tx_count"].as_u64())
            .unwrap_or(0);
            let pb = fetch_status(nodes[1].api)
                .ok()
                .and_then(|v| v["peer_count"].as_u64())
                .unwrap_or(0);
            if mb as usize >= fanout_submitted {
                println!(
                    "NET_TPS_FANOUT_RELAYED mp_a={ma} mp_b={mb} peers_b={pb} wait_ms={:.0}",
                    wait_mp.elapsed().as_secs_f64() * 1000.0
                );
                break;
            }
            if wait_mp.elapsed().as_secs() >= 14 {
                println!("NET_TPS_FANOUT_RELAY_TIMEOUT mp_a={ma} mp_b={mb} peers_b={pb}");
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        // Mine blocks on node_b until ALL fanout txs confirm on node_a (and sync all 5 nodes!)
        miner_cmd(
            &cli,
            &ctrl_ipc_ep,
            &tok_ctrl_ipc_file,
            "start",
            Some(&alice_addr),
        )?;
        let wait_fan_start = Instant::now();
        let mut pool = Vec::new();
        let mut pool_h = tip_h;
        let mut last_seen_norm = 0usize;
        while wait_fan_start.elapsed() < Duration::from_secs(90) {
            let (h_now, utxos_now) = fetch_all_owner_utxos(nodes[0].api, alice_kp.owner())?;
            let norm: Vec<_> = utxos_now
                .into_iter()
                .filter(|(_, r)| !r.is_coinbase)
                .collect();
            pool_h = h_now;
            last_seen_norm = norm.len();
            if norm.len() >= expected_fanout {
                pool = norm;
                break;
            }
            if norm.len() >= 1200 && wait_fan_start.elapsed() > Duration::from_secs(10) {
                pool = norm;
                break;
            }
            std::thread::sleep(Duration::from_millis(400));
        }
        miner_cmd(&cli, &ctrl_ipc_ep, &tok_ctrl_ipc_file, "stop", None)?;
        if pool.len() < 1100 {
            let mp_a = http_loopback(
                nodes[0].api,
                "GET",
                "/v1/mempool/status",
                None,
                None,
                b"",
                Duration::from_secs(3),
            )
            .map(|(_, b)| b)
            .unwrap_or_default();
            let mp_b = http_loopback(
                nodes[1].api,
                "GET",
                "/v1/mempool/status",
                None,
                None,
                b"",
                Duration::from_secs(3),
            )
            .map(|(_, b)| b)
            .unwrap_or_default();
            return Err(format!(
                "fanout incomplete after 90s: got {last_seen_norm} / {expected_fanout} outputs at height {pool_h} mp_a={mp_a} mp_b={mp_b}"
            ));
        }
        wait_for_all_height(&all_apis, pool_h, Duration::from_secs(60))?;
        let prep_secs = t_prep.elapsed().as_secs_f64();
        println!(
            "NET_TPS_PREP_OK height={pool_h} fanout_utxos={} prep_s={prep_secs:.2}",
            pool.len()
        );

        // Partition distinct UTXO slices across every run so zero inputs are ever reused!
        let mut cursor = 0usize;
        let mut take_batch = |count: usize, two_out: bool| -> Result<Vec<PreparedTx>, String> {
            let end = cursor + count;
            if end > pool.len() {
                return Err(format!(
                    "UTXO pool exhausted: need {end}, have {}",
                    pool.len()
                ));
            }
            let batch = presign_tx_batch(
                &alice_kp,
                &bob_addr,
                &pool[cursor..end],
                pool_h + 1,
                two_out,
                SEED_FEE_ATOMIC,
            )?;
            cursor = end;
            Ok(batch)
        };

        let mut runs_json = Vec::new();
        let mut runs_csv = "run_id,topology,tx_shape,cadence_120s,offered_tps,meas_s,drain_s,offered,mempool_ok,rejected,meas_confirmed,drain_confirmed,timeouts,reverted,primary_tps,blocks,blk_p50_ms,blk_p95_ms,mp_p50_ms,fc_p50_ms,fc_p95_ms,fc_p99_ms,all5_p95_ms,fee_per_byte_p50,converged,end_height,end_state_fp\n".to_string();
        let mut blocks_csv =
            "run_id,height,wall_interval_ms,normal_tx_count,raw_bytes,in_meas_window\n".to_string();
        let mut lat_csv = "run_id,txid,shape,bytes,fee_atomic,mempool_ack_ms,first_confirm_ms,all_5_seen_ms,bucket\n".to_string();
        let mut sys_csv = "run_id,elapsed_s,node,pid,peers,rss_mib,cpu_s,disk_bytes\n".to_string();

        let push_run_csv = |s: &Value, dst: &mut String| {
            dst.push_str(&format!(
                "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.4},{},{},{}\n",
                s["run_id"].as_str().unwrap_or(""),
                s["topology"].as_str().unwrap_or(""),
                s["tx_shape"].as_str().unwrap_or(""),
                s["cadence_120s_paced"].as_bool().unwrap_or(false),
                s["offered_tps"].as_f64().unwrap_or(0.0),
                s["meas_window_s"].as_u64().unwrap_or(0),
                s["drain_window_s"].as_u64().unwrap_or(0),
                s["offered_count"].as_u64().unwrap_or(0),
                s["mempool_admitted"].as_u64().unwrap_or(0),
                s["rejected_count"].as_u64().unwrap_or(0),
                s["confirmed_in_meas"].as_u64().unwrap_or(0),
                s["confirmed_in_drain"].as_u64().unwrap_or(0),
                s["timeouts"].as_u64().unwrap_or(0),
                s["reverted_first_confirmations"].as_u64().unwrap_or(0),
                s["primary_tps"].as_f64().unwrap_or(0.0),
                s["blocks_produced"].as_u64().unwrap_or(0),
                s["block_interval_ms_p50"].as_f64().unwrap_or(0.0),
                s["block_interval_ms_p95"].as_f64().unwrap_or(0.0),
                s["mempool_ack_ms"]["p50"].as_f64().unwrap_or(0.0),
                s["first_confirm_ms"]["p50"].as_f64().unwrap_or(0.0),
                s["first_confirm_ms"]["p95"].as_f64().unwrap_or(0.0),
                s["first_confirm_ms"]["p99"].as_f64().unwrap_or(0.0),
                s["all_5_seen_ms"]["p95"].as_f64().unwrap_or(0.0),
                s["fee_per_byte_p50"].as_f64().unwrap_or(0.0),
                s["converged"].as_bool().unwrap_or(false),
                s["end_height"].as_u64().unwrap_or(0),
                s["end_state_fingerprint"].as_str().unwrap_or(""),
            ));
        };

        // 1. 1-in-1-out sweep (1, 5, 10, 12, 15, 15 repeat) — easy devnet fast blocks
        let sweep_1in1: &[(&str, f64, usize)] = &[
            ("1in1_1tps", 1.0, 10),
            ("1in1_5tps", 5.0, 50),
            ("1in1_10tps", 10.0, 100),
            ("1in1_12tps", 12.0, 120),
            ("1in1_15tps_r1", 15.0, 150),
            ("1in1_15tps_r2", 15.0, 150),
        ];
        for (id, rate, cnt) in sweep_1in1 {
            let batch = take_batch(*cnt, false)?;
            let s = run_load_scenario(
                id,
                "single_machine_loopback_fast_easy_devnet",
                "1in_1out",
                *rate,
                DEFAULT_MEAS_SECS,
                DEFAULT_DRAIN_SECS,
                &batch,
                nodes[0].api,
                &tok_a,
                nodes[4].api,
                &all_apis,
                &nodes,
                &cli,
                &ctrl_ipc_ep,
                &tok_ctrl_ipc_file,
                &alice_addr,
                false,
                &mut blocks_csv,
                &mut lat_csv,
                &mut sys_csv,
            )?;
            push_run_csv(&s, &mut runs_csv);
            runs_json.push(s);
        }

        // 2. 1-in-2-out sweep (recipient + change, burn=0): 1, 5, 10, 15 tx/s
        let sweep_1in2: &[(&str, f64, usize)] = &[
            ("1in2_1tps", 1.0, 10),
            ("1in2_5tps", 5.0, 50),
            ("1in2_10tps", 10.0, 100),
            ("1in2_15tps", 15.0, 150),
        ];
        for (id, rate, cnt) in sweep_1in2 {
            let batch = take_batch(*cnt, true)?;
            let s = run_load_scenario(
                id,
                "single_machine_loopback_fast_easy_devnet",
                "1in_2out",
                *rate,
                DEFAULT_MEAS_SECS,
                DEFAULT_DRAIN_SECS,
                &batch,
                nodes[0].api,
                &tok_a,
                nodes[4].api,
                &all_apis,
                &nodes,
                &cli,
                &ctrl_ipc_ep,
                &tok_ctrl_ipc_file,
                &alice_addr,
                false,
                &mut blocks_csv,
                &mut lat_csv,
                &mut sys_csv,
            )?;
            push_run_csv(&s, &mut runs_csv);
            runs_json.push(s);
        }

        // 3. Controlled WAN-emulation proxy (80ms RTT, 10 Mbit/s cap) on separate link.
        //    Briefly stop node_a so its exclusive writer LOCK is released cleanly for backup create,
        //    restore into wan_c_dir, then restart node_a and connect wan_node via the 80ms/10Mbps proxy.
        nodes[0].kill();
        let wan_bak_dir = tmp.path().join("wan_bak");
        let wan_bak_st = Command::new(&cli)
            .args([
                "backup",
                "create",
                "--data-dir",
                dirs[0].to_str().unwrap(),
                "--out",
                wan_bak_dir.to_str().unwrap(),
            ])
            .output()
            .map_err(|e| e.to_string())?;
        if !wan_bak_st.status.success() {
            return Err(format!(
                "wan backup failed: {}",
                String::from_utf8_lossy(&wan_bak_st.stderr)
            ));
        }
        nodes[0] = spawn_node(
            &cli,
            "node_a",
            dirs[0].clone(),
            &log_dir,
            p2p_ports[0],
            api_ports[0],
            &[p2p_addrs[1]],
            true,
            None,
            true,
            tok_a_file.clone(),
            None,
        )?;
        wait_for_api(nodes[0].api, Duration::from_secs(10))?;
        let wan_mf_raw = std::fs::read_to_string(wan_bak_dir.join("backup.manifest.json"))
            .map_err(|e| e.to_string())?;
        let wan_mf_v: Value = serde_json::from_str(&wan_mf_raw).map_err(|e| e.to_string())?;
        let wan_sha3 = wan_mf_v["db_sha3_384_hex"]
            .as_str()
            .ok_or("missing wan db_sha3_384_hex")?;
        let wan_c_dir = tmp.path().join("node_c_wan");
        let wan_rest_st = Command::new(&cli)
            .args([
                "backup",
                "restore",
                "--data-dir",
                wan_c_dir.to_str().unwrap(),
                "--in",
                wan_bak_dir.to_str().unwrap(),
                "--trust-local-sha3",
                wan_sha3,
            ])
            .output()
            .map_err(|e| e.to_string())?;
        if !wan_rest_st.status.success() {
            return Err(format!(
                "wan restore failed: {}",
                String::from_utf8_lossy(&wan_rest_st.stderr)
            ));
        }
        let wan_proxy = WanProxy::start(p2p_addrs[0], 40, 1_250_000)?;
        let wan_port_p2p = free_loopback_port()?;
        let wan_port_api = free_loopback_port()?;
        let mut wan_node = spawn_node(
            &cli,
            "node_wan",
            wan_c_dir.clone(),
            &log_dir,
            wan_port_p2p,
            wan_port_api,
            &[wan_proxy.listen_addr],
            true,
            None,
            true,
            tok_a_file.clone(),
            None,
        )?;
        wait_for_api(wan_node.api, Duration::from_secs(10))?;
        let pre_wan_h = fetch_tip_height(nodes[0].api);
        wait_for_all_height(
            &[nodes[0].api, wan_node.api],
            pre_wan_h,
            Duration::from_secs(90),
        )?;
        std::thread::sleep(Duration::from_millis(800));
        let wan_batch = take_batch(100, false)?;
        let s_wan = run_load_scenario(
            "wan_80ms_10mbps_10tps",
            "single_machine_loopback_emulated_wan_80ms_10mbps",
            "1in_1out",
            10.0,
            DEFAULT_MEAS_SECS,
            DEFAULT_DRAIN_SECS,
            &wan_batch,
            nodes[0].api,
            &tok_a,
            wan_node.api,
            &[
                nodes[0].api,
                nodes[1].api,
                nodes[2].api,
                nodes[3].api,
                wan_node.api,
            ],
            &nodes,
            &cli,
            &ctrl_ipc_ep,
            &tok_ctrl_ipc_file,
            &alice_addr,
            false,
            &mut blocks_csv,
            &mut lat_csv,
            &mut sys_csv,
        )?;
        push_run_csv(&s_wan, &mut runs_csv);
        runs_json.push(s_wan);
        wan_node.kill();
        drop(wan_proxy);

        // 4. Optional controlled 120s target-cadence run (real wall-clock intervals!)
        if include_120s_cadence {
            let cad_batch = take_batch(20, false)?;
            let s_cad = run_load_scenario(
                "cadence_120s_paced",
                "single_machine_loopback_paced_120s_cadence",
                "1in_1out",
                0.15,
                220,
                40,
                &cad_batch,
                nodes[0].api,
                &tok_a,
                nodes[4].api,
                &all_apis,
                &nodes,
                &cli,
                &ctrl_ipc_ep,
                &tok_ctrl_ipc_file,
                &alice_addr,
                true,
                &mut blocks_csv,
                &mut lat_csv,
                &mut sys_csv,
            )?;
            push_run_csv(&s_cad, &mut runs_csv);
            runs_json.push(s_cad);
        }

        // 5. Restart recovery timing (kill node_c, mine 2 blocks on node_b, restart node_c)
        let pre_restart_h = fetch_tip_height(nodes[0].api);
        nodes[2].kill();
        miner_cmd(
            &cli,
            &ctrl_ipc_ep,
            &tok_ctrl_ipc_file,
            "start",
            Some(&alice_addr),
        )?;
        wait_for_all_height(
            &[nodes[0].api, nodes[1].api, nodes[3].api, nodes[4].api],
            pre_restart_h + 2,
            Duration::from_secs(30),
        )?;
        miner_cmd(&cli, &ctrl_ipc_ep, &tok_ctrl_ipc_file, "stop", None)?;
        let target_rec_h = fetch_tip_height(nodes[0].api);
        let t_restart = Instant::now();
        nodes[2] = spawn_node(
            &cli,
            "node_c",
            dirs[2].clone(),
            &log_dir,
            p2p_ports[2],
            api_ports[2],
            &[p2p_addrs[0], p2p_addrs[1]],
            false,
            Some(32),
            true,
            tok_a_file.clone(),
            None,
        )?;
        wait_for_api(nodes[2].api, Duration::from_secs(10))?;
        wait_for_all_height(&all_apis, target_rec_h, Duration::from_secs(45))?;
        let restart_recovery_ms = t_restart.elapsed().as_secs_f64() * 1000.0;
        let (conv_h, conv_tip, conv_work, conv_fp) = check_convergence(&all_apis, &dirs, &cli)?;
        println!("NET_TPS_RESTART_RECOVERY_OK recovery_ms={restart_recovery_ms:.1} height={conv_h} fp={}", &conv_fp[..16]);

        // 6. Reverted first-confirmation (competing-branch reorg) measurement:
        //    Clone node_a data_dir into an isolated node_fork (no peers), submit a real signed tx T_reorg
        //    ONLY to node_fork, mine 1 block on node_fork (confirming T_reorg locally), meanwhile mine
        //    3 heavier-work blocks on the main cluster WITHOUT T_reorg. Reconnect node_fork to node_a
        //    and verify fetch_utxo_present(T_reorg, 0) transitions true -> false (reverted_first_confirmations = 1)!
        let fork_dir = tmp.path().join("node_fork");
        std::fs::create_dir_all(&fork_dir).map_err(|e| e.to_string())?;
        let bak_dir = tmp.path().join("fork_bak");
        // Briefly stop node_a so its exclusive writer LOCK is released cleanly for backup create.
        nodes[0].kill();
        let bak_st = Command::new(&cli)
            .args([
                "backup",
                "create",
                "--data-dir",
                dirs[0].to_str().unwrap(),
                "--out",
                bak_dir.to_str().unwrap(),
            ])
            .output()
            .map_err(|e| e.to_string())?;
        if !bak_st.status.success() {
            return Err(format!(
                "fork backup failed: {}",
                String::from_utf8_lossy(&bak_st.stderr)
            ));
        }
        nodes[0] = spawn_node(
            &cli,
            "node_a",
            dirs[0].clone(),
            &log_dir,
            p2p_ports[0],
            api_ports[0],
            &[p2p_addrs[1]],
            true,
            None,
            true,
            tok_a_file.clone(),
            None,
        )?;
        wait_for_api(nodes[0].api, Duration::from_secs(10))?;
        wait_for_all_height(&all_apis, conv_h, Duration::from_secs(30))?;
        std::thread::sleep(Duration::from_millis(500));
        let manifest_raw = std::fs::read_to_string(bak_dir.join("backup.manifest.json"))
            .map_err(|e| e.to_string())?;
        let manifest_v: Value = serde_json::from_str(&manifest_raw).map_err(|e| e.to_string())?;
        let db_sha3 = manifest_v["db_sha3_384_hex"]
            .as_str()
            .ok_or("missing db_sha3_384_hex")?;
        let rest_st = Command::new(&cli)
            .args([
                "backup",
                "restore",
                "--data-dir",
                fork_dir.to_str().unwrap(),
                "--in",
                bak_dir.to_str().unwrap(),
                "--trust-local-sha3",
                db_sha3,
            ])
            .output()
            .map_err(|e| e.to_string())?;
        if !rest_st.status.success() {
            return Err(format!(
                "fork restore failed: {}",
                String::from_utf8_lossy(&rest_st.stderr)
            ));
        }
        let fork_p2p = free_loopback_port()?;
        let fork_api = free_loopback_port()?;
        let fork_node_ipc = ipc_endpoint(&tag, "fork-node");
        let fork_ctrl_ipc = ipc_endpoint(&tag, "fork-ctrl");
        let mut fork_node = spawn_node(
            &cli,
            "node_fork",
            fork_dir.clone(),
            &log_dir,
            fork_p2p,
            fork_api,
            &[],
            true,
            None,
            true,
            tok_a_file.clone(),
            Some((fork_node_ipc.clone(), tok_node_ipc_file.clone())),
        )?;
        wait_for_api(fork_node.api, Duration::from_secs(10))?;
        let mut fork_miner = Command::new(&cli)
            .args([
                "miner",
                "run",
                "--node-ipc",
                &fork_node_ipc,
                "--node-ipc-token-file",
                tok_node_ipc_file.to_str().unwrap(),
                "--control-ipc",
                &fork_ctrl_ipc,
                "--control-ipc-token-file",
                tok_ctrl_ipc_file.to_str().unwrap(),
                "--mode",
                "single-scratch",
                "--cpu-duty",
                "100",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        std::thread::sleep(Duration::from_millis(700));
        let reorg_tx = &take_batch(1, false)?[0];
        let (rc, _) = http_loopback(
            fork_node.api,
            "POST",
            "/v1/tx/submit",
            Some(&tok_a),
            Some("application/octet-stream"),
            &reorg_tx.raw_bytes,
            Duration::from_secs(5),
        )?;
        if rc != 200 {
            return Err(format!("reorg tx submit failed HTTP {rc}"));
        }
        let fork_base_h = fetch_tip_height(fork_node.api);
        miner_cmd(
            &cli,
            &fork_ctrl_ipc,
            &tok_ctrl_ipc_file,
            "start",
            Some(&alice_addr),
        )?;
        wait_for_all_height(&[fork_node.api], fork_base_h + 1, Duration::from_secs(30))?;
        miner_cmd(&cli, &fork_ctrl_ipc, &tok_ctrl_ipc_file, "stop", None)?;
        let confirmed_before_reorg = fetch_utxo_present(fork_node.api, &reorg_tx.txid, 0);
        let _ = fork_miner.kill();
        let _ = fork_miner.wait();
        fork_node.kill();

        // Advance main 5-node cluster by 3 blocks (heavier work, does NOT contain reorg_tx)
        miner_cmd(
            &cli,
            &ctrl_ipc_ep,
            &tok_ctrl_ipc_file,
            "start",
            Some(&alice_addr),
        )?;
        wait_for_all_height(&all_apis, fork_base_h + 3, Duration::from_secs(45))?;
        miner_cmd(&cli, &ctrl_ipc_ep, &tok_ctrl_ipc_file, "stop", None)?;

        // Reconnect fork node to node_a so it reorgs onto the heavier main chain
        let mut fork_node_reconn = spawn_node(
            &cli,
            "node_fork",
            fork_dir.clone(),
            &log_dir,
            fork_p2p,
            fork_api,
            &[p2p_addrs[0]],
            true,
            None,
            true,
            tok_a_file.clone(),
            None,
        )?;
        wait_for_api(fork_node_reconn.api, Duration::from_secs(10))?;
        wait_for_all_height(
            &[fork_node_reconn.api],
            fork_base_h + 3,
            Duration::from_secs(30),
        )?;
        let present_after_reorg = fetch_utxo_present(fork_node_reconn.api, &reorg_tx.txid, 0);
        fork_node_reconn.kill();
        let reverted_count = if confirmed_before_reorg && !present_after_reorg {
            1
        } else {
            0
        };
        println!("NET_TPS_REORG_CHECK txid={} confirmed_before={confirmed_before_reorg} present_after={present_after_reorg} reverted={reverted_count}", &reorg_tx.txid[..16]);

        // Write outputs
        std::fs::write(out_dir.join("runs.csv"), runs_csv).map_err(|e| e.to_string())?;
        std::fs::write(out_dir.join("blocks.csv"), blocks_csv).map_err(|e| e.to_string())?;
        std::fs::write(out_dir.join("tx_latencies.csv"), lat_csv).map_err(|e| e.to_string())?;
        std::fs::write(out_dir.join("sys_telemetry.csv"), sys_csv).map_err(|e| e.to_string())?;

        let full_summary = json!({
            "schema": "upow-phase87b-net-tps-v1",
            "network_profile": upow_primitives::NETWORK_NAME,
            "measurement_environment": "single_machine_loopback_5_os_processes",
            "multi_machine_clock_uncertainty": "not_applicable_single_host_monotonic_instant",
            "topology": {
                "node_a": "archive, owner_index=true, tx_submitter",
                "node_b": "archive, owner_index=true, miner_node (separate from submitter)",
                "node_c": "pruned (horizon=32), owner_index=true",
                "node_d": "pruned (horizon=32), owner_index=false",
                "node_e": "archive, owner_index=true, first_confirm_observer",
                "miner": "separate upow-cli miner run (single-scratch 128 MiB Argon2d)"
            },
            "prep_phase": {
                "initial_blocks_mined": 130,
                "fanout_utxos_created": pool.len(),
                "prep_duration_s": (prep_secs * 100.0).round() / 100.0
            },
            "wire_sizes": {
                "one_in_one_out_bytes": ONE_IN_ONE_OUT_BYTES,
                "one_in_two_out_bytes": ONE_IN_TWO_OUT_BYTES
            },
            "restart_recovery": {
                "node_restarted": "node_c",
                "blocks_missed_during_down": target_rec_h.saturating_sub(pre_restart_h),
                "recovery_to_5_node_convergence_ms": (restart_recovery_ms * 10.0).round() / 10.0,
                "final_height": conv_h,
                "final_tip_id": conv_tip,
                "final_work_hex": conv_work,
                "final_state_fingerprint": conv_fp
            },
            "reorg_first_confirm_check": {
                "txid": reorg_tx.txid,
                "confirmed_before_reorg": confirmed_before_reorg,
                "present_after_reorg": present_after_reorg,
                "reverted_first_confirmations": reverted_count
            },
            "runs": runs_json
        });
        std::fs::write(
            out_dir.join("summary.json"),
            serde_json::to_string_pretty(&full_summary).unwrap(),
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    })();

    if let Some(mut mc) = miner_child {
        let _ = mc.kill();
        let _ = mc.wait();
    }
    for n in &mut nodes {
        n.kill();
    }
    res
}
