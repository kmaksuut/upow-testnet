//! Trusted HTTPS solo work client shared by `upow-solo` and `upow-cli miner remote`.
//!
//! Guarantees:
//! - Only the optional work token goes over HTTPS; NEVER wallet private keys or signing secrets.
//! - Supports comma-separated HTTPS gateway failover endpoints with explicit chain/genesis pinning.
//! - Lossless K08 decimal string nonces (`nonce_start_str`, `nonce_count_str`, `nonce_str`).
//! - Verifies K12 coinbase payout & Merkle inclusion proof BEFORE spending CPU hashing.
//! - Respects HTTP 429 `Retry-After` backoff and never silently replays POST submissions.
//! - Reports attempts, elapsed-time H/s, accepted, stale, and rejected counters separately.

use serde_json::{json, Value};
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use upow_consensus::ChainManifest;
use upow_miner::remote::{
    current_remote_session_gen, eval_remote_job_slice_with_gen, parse_lossless_u64,
};
use upow_wallet::{decode_owner_address, AddressNetwork};

struct HttpReply {
    status: u16,
    retry_after_secs: u64,
    body: String,
}

fn post(base: &str, path: &str, token: &str, body: Value) -> Result<HttpReply, String> {
    #[cfg(windows)]
    let binary =
        std::path::PathBuf::from(std::env::var_os("SystemRoot").ok_or("missing SystemRoot")?)
            .join("System32/curl.exe");
    #[cfg(not(windows))]
    let binary = std::path::PathBuf::from("/usr/bin/curl");
    let mut child = Command::new(binary)
        .args([
            "-q",
            "--globoff",
            "--proto",
            "=https",
            "--silent",
            "--include",
            "--max-time",
            "15",
            "--max-filesize",
            "131072",
            "--header",
            "@-",
            "--header",
            "Content-Type: application/json",
            "--data-raw",
            &body.to_string(),
            "--url",
            &format!("{base}/api/work/{path}"),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| "system curl required for HTTPS work requests".to_string())?;
    let sent = {
        let mut input = child.stdin.take().ok_or("curl pipe")?;
        if token.is_empty() {
            Ok(())
        } else {
            writeln!(input, "Authorization: Bearer {token}")
        }
    };
    let mut bytes = Vec::new();
    child
        .stdout
        .take()
        .ok_or("curl stdout")?
        .take(131076)
        .read_to_end(&mut bytes)
        .map_err(|_| "gateway read error".to_string())?;
    if bytes.len() > 131072 {
        let _ = child.kill();
    }
    let exit = child.wait().map_err(|_| "curl wait error".to_string())?;
    if sent.is_err() || !exit.success() || bytes.is_empty() || bytes.len() > 131072 {
        return Err("HTTPS request failed or oversized response".into());
    }
    let text = String::from_utf8_lossy(&bytes);
    let mut sections = text.split("\r\n\r\n");
    let mut hdr_block = "";
    let mut body_parts: Vec<&str> = Vec::new();
    while let Some(part) = sections.next() {
        if part.starts_with("HTTP/") {
            hdr_block = part;
            body_parts.clear();
        } else {
            body_parts.push(part);
        }
    }
    let status = hdr_block
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .ok_or("invalid HTTP response from gateway")?;
    let mut retry_after_secs = 2u64;
    for line in hdr_block.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("retry-after") {
                if let Ok(n) = v.trim().parse::<u64>() {
                    retry_after_secs = n.clamp(1, 120);
                }
            }
        }
    }
    Ok(HttpReply {
        status,
        retry_after_secs,
        body: body_parts.join("\r\n\r\n"),
    })
}

fn validate_gateway_url(raw: &str) -> Result<String, String> {
    let base = raw.trim().trim_end_matches('/');
    let host = base
        .strip_prefix("https://")
        .ok_or_else(|| format!("HTTPS required for gateway '{base}'"))?;
    if host.is_empty()
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-:".contains(&b))
    {
        return Err(format!("invalid HTTPS gateway host '{base}'"));
    }
    Ok(base.to_string())
}

pub fn run(base_list: &str, address: &str, file: &str, duty: &str, once: bool) -> Result<(), String> {
    let gateways: Vec<String> = base_list
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(validate_gateway_url)
        .collect::<Result<Vec<_>, _>>()?;
    if gateways.is_empty() {
        return Err("at least one HTTPS gateway URL is required".into());
    }
    let payout_owner =
        decode_owner_address(AddressNetwork::active(), address).map_err(|e| e.to_string())?;
    let duty = duty.parse::<u8>().map_err(|_| "expected --cpu-duty 10..85")?;
    if !(10..=85).contains(&duty) {
        return Err("expected --cpu-duty 10..85".into());
    }
    let raw_tok = if file.is_empty() {
        String::new()
    } else {
        std::fs::read_to_string(file).map_err(|_| "cannot read work token file")?
    };
    let token = raw_tok.trim();
    if !file.is_empty()
        && (!(16..=512).contains(&token.len()) || !token.bytes().all(|b| b.is_ascii_graphic()))
    {
        return Err("expected plain ASCII work token (16..512 bytes)".into());
    }

    let manifest = ChainManifest::active_network();
    let session_gen = current_remote_session_gen();
    let mut gw_idx = 0usize;
    let mut total_attempts: u64 = 0;
    let mut accepted: u64 = 0;
    let mut stale: u64 = 0;
    let mut rejected: u64 = 0;
    let session_start = Instant::now();

    println!(
        "SOLO v{} network={} payout={} gateways={} duty={}%",
        env!("CARGO_PKG_VERSION"),
        manifest.network_name,
        address,
        gateways.len(),
        duty
    );

    loop {
        let base = &gateways[gw_idx % gateways.len()];
        let lease_reply = match post(
            base,
            "lease",
            token,
            json!({
                "payout_address": address,
                "nonce_span": 64,
                "lease_secs": 30,
                "client_version": env!("CARGO_PKG_VERSION"),
            }),
        ) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("lease error ({base}): {e}");
                if once {
                    return Err(e);
                }
                gw_idx = gw_idx.wrapping_add(1);
                std::thread::sleep(Duration::from_secs(2));
                continue;
            }
        };

        if lease_reply.status == 429 || lease_reply.status == 503 {
            let reason = serde_json::from_str::<Value>(&lease_reply.body)
                .ok()
                .and_then(|v| {
                    v["reason"]
                        .as_str()
                        .or_else(|| v["error"].as_str())
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| format!("http_{}", lease_reply.status));
            let wait_s = lease_reply.retry_after_secs.max(1);
            eprintln!("provider busy (HTTP {}, reason={reason}), backing off {wait_s}s", lease_reply.status);
            if once {
                return Err(format!("work provider HTTP {} ({reason})", lease_reply.status));
            }
            gw_idx = gw_idx.wrapping_add(1);
            std::thread::sleep(Duration::from_secs(wait_s));
            continue;
        }
        if lease_reply.status == 409 {
            eprintln!("tip changed ({base}), requesting fresh work");
            if once {
                return Err("work tip changed (409)".into());
            }
            std::thread::sleep(Duration::from_millis(400));
            continue;
        }
        if lease_reply.status != 200 {
            let msg = format!("work provider HTTP {}", lease_reply.status);
            eprintln!("lease rejected ({base}): {msg}");
            if once {
                return Err(msg);
            }
            gw_idx = gw_idx.wrapping_add(1);
            std::thread::sleep(Duration::from_secs(3));
            continue;
        }

        let mut job: Value = serde_json::from_str(&lease_reply.body)
            .map_err(|_| "invalid JSON in work lease response")?;
        let id = job["job_id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("missing job_id")?
            .to_owned();
        if let Some(cid) = job["chain_id_hex"].as_str() {
            if cid.to_ascii_lowercase() != manifest.chain_id.to_hex() {
                return Err("gateway chain_id mismatch (refusing to mine wrong network)".into());
            }
        }
        if job["genesis_id_hex"].as_str().map(|s| s.to_ascii_lowercase()).as_deref()
            != Some(manifest.genesis_id.to_hex().as_str())
            || job["payout_address"] != address
        {
            return Err("inconsistent lease network or payout binding".into());
        }
        let hdr_bytes = hex::decode(job["header_hex"].as_str().ok_or("missing header_hex")?)
            .map_err(|_| "invalid header_hex")?;
        let hdr = upow_primitives::BlockHeader::decode(&hdr_bytes).map_err(|_| "invalid header")?;
        if job["height"] != hdr.height || job["parent_id_hex"] != hdr.parent_id.to_hex() {
            return Err("lease header metadata mismatch".into());
        }

        // K08: prefer canonical decimal string fields, fall back to lossless integer fields.
        let ns_val = job
            .get("nonce_start_str")
            .cloned()
            .or_else(|| job.get("nonce_start").cloned())
            .ok_or("missing nonce_start")?;
        let nc_val = job
            .get("nonce_count_str")
            .cloned()
            .or_else(|| job.get("nonce_count").cloned())
            .ok_or("missing nonce_count")?;
        let nonce_start = parse_lossless_u64(&ns_val, "nonce_start")?;
        let nonce_count = parse_lossless_u64(&nc_val, "nonce_count")?;
        if nonce_count == 0 || nonce_count > 1024 {
            return Err("invalid lease nonce_count".into());
        }
        job["nonce_start"] = json!(nonce_start.to_string());
        job["nonce_count"] = json!(nonce_count.to_string());
        job["cursor_nonce"] = json!(nonce_start.to_string());
        // Bind expected payout owner so K12 coinbase Merkle proof validates strictly when provided.
        job["expected_payout_owner_hex"] = json!(payout_owner.to_hex());

        loop {
            let result_str = eval_remote_job_slice_with_gen(&job.to_string(), 4, duty, session_gen)?;
            let result: Value =
                serde_json::from_str(&result_str).map_err(|_| "invalid worker response")?;
            let att = result["attempts"].as_u64().unwrap_or(0);
            total_attempts = total_attempts.saturating_add(att);
            let elapsed_s = session_start.elapsed().as_secs_f64().max(0.001);
            let hps = (total_attempts as f64) / elapsed_s;
            let cb_ok = result["coinbase_verified"].as_bool().unwrap_or(false);
            println!(
                "height={} attempts={} total={} rate={:.2}H/s elapsed_ms={} coinbase_proof={} accepted={} stale={} rejected={}",
                hdr.height,
                att,
                total_attempts,
                hps,
                result["elapsed_ms"],
                if cb_ok { "verified" } else { "legacy_trusted" },
                accepted,
                stale,
                rejected
            );
            if result["found"] == true {
                let nonce_str = result["nonce_str"]
                    .as_str()
                    .map(str::to_owned)
                    .or_else(|| result["nonce"].as_u64().map(|n| n.to_string()))
                    .ok_or("missing winning nonce")?;
                // Never auto-replay POST submit to avoid duplicate/ambiguous outcomes.
                match post(
                    base,
                    "submit",
                    token,
                    json!({
                        "job_id": id,
                        "nonce_str": nonce_str,
                        "nonce": nonce_str,
                    }),
                ) {
                    Ok(sub) if sub.status == 200 => {
                        let body: Value = serde_json::from_str(&sub.body).unwrap_or_default();
                        match body["status"].as_str() {
                            Some("committed" | "already_committed") => {
                                accepted = accepted.saturating_add(1);
                                println!(
                                    "ACCEPTED block_id={} status={}",
                                    result["block_id_hex"],
                                    body["status"]
                                );
                            }
                            Some("stale" | "expired") => {
                                stale = stale.saturating_add(1);
                                println!("STALE block_id={}", result["block_id_hex"]);
                            }
                            _ => {
                                rejected = rejected.saturating_add(1);
                                println!(
                                    "REJECTED block_id={} detail={}",
                                    result["block_id_hex"], sub.body
                                );
                            }
                        }
                    }
                    Ok(sub) => {
                        rejected = rejected.saturating_add(1);
                        eprintln!("SUBMIT HTTP {}: {}", sub.status, sub.body);
                    }
                    Err(e) => {
                        eprintln!("SUBMIT outcome uncertain (not retried): {e}");
                    }
                }
                break;
            }
            if result["expired"] == true || result["stopped"] == true || result["exhausted"] == true
            {
                break;
            }
            if let Some(next_str) = result["next_nonce_str"].as_str() {
                job["cursor_nonce"] = json!(next_str);
            } else {
                job["cursor_nonce"] = result["next_nonce"].clone();
            }
        }
        if once {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(350));
    }
}
