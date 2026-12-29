//! Trusted solo provider. Only the work grant goes over HTTPS, never wallet keys.
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use upow_consensus::ChainManifest;
use upow_wallet::{decode_owner_address, AddressNetwork};

fn post(base: &str, path: &str, token: &str, body: Value) -> Result<Value, String> {
    // Disable curlrc, URL globbing and redirects. Keep bearer off the command line.
    #[cfg(windows)]
    let binary =
        std::path::PathBuf::from(std::env::var_os("SystemRoot").ok_or("missing SystemRoot")?)
            .join("System32/curl.exe");
    #[cfg(not(windows))]
    let binary = "/usr/bin/curl";
    let mut child = Command::new(binary)
        .args([
            "-q",
            "--globoff",
            "--proto",
            "=https",
            "--silent",
            "--max-time",
            "15",
            "--max-filesize",
            "65536",
            "--header",
            "@-",
            "--header",
            "Content-Type: application/json",
            "--data-raw",
            &body.to_string(),
            "--write-out",
            "%{http_code}",
            "--url",
            &format!("{base}/api/work/{path}"),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| "system curl required")?;
    let sent = {
        let mut input = child.stdin.take().ok_or("curl pipe")?;
        if token.is_empty() { Ok(()) } else { writeln!(input, "Authorization: Bearer {token}") }
    };
    let mut bytes = Vec::new();
    child
        .stdout
        .take()
        .ok_or("curl stdout")?
        .take(65540)
        .read_to_end(&mut bytes)
        .map_err(|_| "gateway read")?;
    if bytes.len() > 65539 {
        let _ = child.kill();
    }
    let status = child.wait().map_err(|_| "curl wait")?;
    if sent.is_err() || !status.success() || bytes.len() < 3 || bytes.len() > 65539 {
        return Err("HTTPS request failed or oversized response".into());
    }
    let (data, code) = bytes.split_at(bytes.len() - 3);
    if code != b"200" {
        return Err(format!(
            "work provider HTTP {}",
            String::from_utf8_lossy(code)
        ));
    }
    serde_json::from_slice(data).map_err(|_| "invalid work response".into())
}
pub fn run(base: &str, address: &str, file: &str, duty: &str, once: bool) -> Result<(), String> {
    let base = base.trim_end_matches('/');
    let host = base.strip_prefix("https://").ok_or("HTTPS required")?;
    if host.is_empty()
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-:".contains(&b))
    {
        return Err("expected HTTPS host and optional port".into());
    }
    decode_owner_address(AddressNetwork::active(), address).map_err(|e| e.to_string())?;
    let duty = duty.parse::<u8>().map_err(|_| "expected 10..85")?;
    if !(10..=85).contains(&duty) {
        return Err("expected 10..85".into());
    }
    let raw = if file.is_empty() { String::new() } else {
        std::fs::read_to_string(file).map_err(|_| "cannot read work token")?
    };
    let token = raw.trim();
    if !file.is_empty() && (!(16..=512).contains(&token.len()) || !token.bytes().all(|b| b.is_ascii_graphic())) {
        return Err("expected plain work token".into());
    }
    let manifest = ChainManifest::active_network();
    println!("SOLO trusted provider {base} payout={address} duty={duty}%");
    loop {
        let mut job = post(
            base,
            "lease",
            token,
            json!({"payout_address":address,"nonce_span":64,"lease_secs":30}),
        )?;
        let id = job["job_id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("missing job ID")?
            .to_owned();
        let bytes = hex::decode(job["header_hex"].as_str().ok_or("missing header")?)
            .map_err(|_| "header hex")?;
        let hdr = upow_primitives::BlockHeader::decode(&bytes).map_err(|_| "header")?;
        if job["genesis_id_hex"] != manifest.genesis_id.to_hex()
            || job["payout_address"] != address
            || job["height"] != hdr.height
            || job["parent_id_hex"] != hdr.parent_id.to_hex()
            || job["nonce_count"].as_u64().is_none_or(|v| v > 64)
        {
            return Err("inconsistent lease".into());
        }
        job["cursor_nonce"] = job["nonce_start"].clone();
        loop {
            let result: Value = serde_json::from_str(&upow_miner::remote::eval_remote_job_slice(
                &job.to_string(),
                4,
                duty,
            )?)
            .map_err(|_| "worker response")?;
            println!(
                "height={} attempts={} elapsed_ms={}",
                hdr.height, result["attempts"], result["elapsed_ms"]
            );
            if result["found"] == true {
                let reply = post(
                    base,
                    "submit",
                    token,
                    json!({"job_id":id,"nonce":result["nonce"]}),
                )?;
                println!(
                    "candidate={} provider_committed={}",
                    result["block_id_hex"],
                    matches!(
                        reply["status"].as_str(),
                        Some("committed" | "already_committed")
                    )
                );
                break;
            }
            if result["expired"] == true || result["stopped"] == true || result["exhausted"] == true
            {
                break;
            }
            job["cursor_nonce"] = result["next_nonce"].clone();
        }
        if once {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(350));
    }
}
