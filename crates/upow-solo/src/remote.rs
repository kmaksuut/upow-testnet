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

fn build_curl_args(base: &str, path: &str, body: &str) -> Vec<String> {
    vec![
        "-q".into(),
        "--globoff".into(),
        "--proto".into(),
        "=https".into(),
        // Minimum TLS 1.2; curl negotiates TLS 1.3 automatically when supported (PQ04).
        "--tlsv1.2".into(),
        "--silent".into(),
        "--include".into(),
        "--max-time".into(),
        "15".into(),
        "--max-filesize".into(),
        "131072".into(),
        "--header".into(),
        "@-".into(),
        "--header".into(),
        "Content-Type: application/json".into(),
        "--data-raw".into(),
        body.to_string(),
        "--url".into(),
        format!("{base}/api/work/{path}"),
    ]
}

fn post(base: &str, path: &str, token: &str, body: Value) -> Result<HttpReply, String> {
    #[cfg(windows)]
    let binary =
        std::path::PathBuf::from(std::env::var_os("SystemRoot").ok_or("missing SystemRoot")?)
            .join("System32/curl.exe");
    #[cfg(not(windows))]
    let binary = std::path::PathBuf::from("/usr/bin/curl");
    let body_str = body.to_string();
    let args = build_curl_args(base, path, &body_str);
    let mut child = Command::new(binary)
        .args(&args)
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
    let sections = text.split("\r\n\r\n");
    let mut hdr_block = "";
    let mut body_parts: Vec<&str> = Vec::new();
    for part in sections {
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
    let mut providers: Vec<ProviderState> = gateways.into_iter().map(ProviderState::new).collect();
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
        providers.len(),
        duty
    );

    loop {
        let now_i = Instant::now();
        let chosen_idx = select_best_provider(&providers, now_i);
        let issuer_base = providers[chosen_idx].url.clone();
        let base = &issuer_base;
        let req_t0 = Instant::now();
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
            Ok(r) => {
                providers[chosen_idx].record_ok(req_t0.elapsed());
                r
            }
            Err(e) => {
                let wait = providers[chosen_idx].record_fail(Instant::now(), None);
                eprintln!("lease error ({base}): {e} (cooldown {}s)", wait.as_secs());
                if once {
                    return Err(e);
                }
                std::thread::sleep(wait.min(Duration::from_secs(5)));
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
            let wait = providers[chosen_idx].record_fail(Instant::now(), Some(lease_reply.retry_after_secs));
            eprintln!("provider busy (HTTP {}, reason={reason}), backing off {}s", lease_reply.status, wait.as_secs());
            if once {
                return Err(format!("work provider HTTP {} ({reason})", lease_reply.status));
            }
            std::thread::sleep(wait);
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
            let wait = providers[chosen_idx].record_fail(Instant::now(), None);
            let msg = format!("work provider HTTP {}", lease_reply.status);
            eprintln!("lease rejected ({base}): {msg} (cooldown {}s)", wait.as_secs());
            if once {
                return Err(msg);
            }
            std::thread::sleep(wait.min(Duration::from_secs(5)));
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
        // Bind expected payout owner so K12 coinbase Merkle proof validates strictly.
        // Sticky session: `issuer_base` is captured per leased job so submit always reaches the exact issuer!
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
            if !cb_ok {
                return Err("refusing unverified remote work (coinbase proof missing)".into());
            }
            println!(
                "height={} attempts={} total={} rate={:.2}H/s elapsed_ms={} coinbase_proof=verified accepted={} stale={} rejected={}",
                hdr.height,
                att,
                total_attempts,
                hps,
                result["elapsed_ms"],
                accepted,
                stale,
                rejected
            );
            if result["found"] == true {
                let win_val = result
                    .get("nonce_str")
                    .or_else(|| result.get("nonce"))
                    .ok_or("missing winning nonce")?;
                let nonce_str = parse_lossless_u64(win_val, "winning_nonce")?.to_string();
                // Never auto-replay POST submit to avoid duplicate/ambiguous outcomes.
                match post(
                    &issuer_base,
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

/// Per-provider health ranking, cooldown, exponential backoff, and circuit-breaker state.
struct ProviderState {
    url: String,
    ewma_latency_ms: u64,
    consecutive_fails: u32,
    cooldown_until: Option<Instant>,
    successes: u64,
}

impl ProviderState {
    fn new(url: String) -> Self {
        Self {
            url,
            ewma_latency_ms: 500,
            consecutive_fails: 0,
            cooldown_until: None,
            successes: 0,
        }
    }

    fn record_ok(&mut self, elapsed: Duration) {
        let ms = elapsed.as_millis() as u64;
        self.ewma_latency_ms = (self.ewma_latency_ms * 3 + ms) / 4;
        self.consecutive_fails = 0;
        self.cooldown_until = None;
        self.successes = self.successes.saturating_add(1);
    }

    fn record_fail(&mut self, now: Instant, retry_after_secs: Option<u64>) -> Duration {
        self.consecutive_fails = self.consecutive_fails.saturating_add(1);
        let exp = (1u64 << self.consecutive_fails.min(5)).min(30);
        let base = retry_after_secs.unwrap_or(exp).clamp(1, 60);
        // Circuit breaker: after 5 consecutive failures, cool down at least 30s.
        let cd_secs = if self.consecutive_fails >= 5 { base.max(30) } else { base };
        let wait = Duration::from_secs(cd_secs);
        self.cooldown_until = Some(now + wait);
        wait
    }
}

fn select_best_provider(providers: &[ProviderState], now: Instant) -> usize {
    let mut best_idx = 0usize;
    let mut best_key = (true, u32::MAX, u64::MAX);
    for (i, p) in providers.iter().enumerate() {
        let cooling = p.cooldown_until.is_some_and(|u| now < u);
        let key = (cooling, p.consecutive_fails, p.ewma_latency_ms);
        if key < best_key {
            best_key = key;
            best_idx = i;
        }
    }
    best_idx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_ranking_skips_cooling_and_prefers_lower_latency() {
        let now = Instant::now();
        let mut p1 = ProviderState::new("https://a.example".into());
        let mut p2 = ProviderState::new("https://b.example".into());
        p1.record_ok(Duration::from_millis(800));
        p2.record_ok(Duration::from_millis(120));
        assert_eq!(select_best_provider(&[p1, p2], now), 1);

        let mut p3 = ProviderState::new("https://a.example".into());
        let mut p4 = ProviderState::new("https://b.example".into());
        let _ = p3.record_fail(now, Some(10));
        p4.record_ok(Duration::from_millis(500));
        assert_eq!(select_best_provider(&[p3, p4], now), 1);
    }

    #[test]
    fn u64_nonce_exclusive_end_accepts_2_pow_64() {
        let end_ok = u128::from(u64::MAX - 3) + u128::from(4u64);
        assert_eq!(end_ok, u128::from(u64::MAX) + 1);
        for v in [0u64, (1u64 << 53) - 1, 1u64 << 53, (1u64 << 63) - 1, 1u64 << 63, u64::MAX] {
            assert_eq!(parse_lossless_u64(&json!(v.to_string()), "n").unwrap(), v);
        }
    }

    #[test]
    fn curl_args_enforce_https_and_tls12_minimum() {
        let args = build_curl_args("https://testnet.example.org", "lease", "{}");
        assert!(args.windows(2).any(|w| w == ["--proto", "=https"]));
        assert!(args.iter().any(|a| a == "--tlsv1.2"));
        assert!(!args.iter().any(|a| a == "--insecure" || a == "-k" || a == "--tlsv1.0" || a == "--tlsv1.1"));
    }
}
