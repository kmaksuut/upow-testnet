//! Standalone single-scratch (`1 x 128 MiB`) remote-work PoW evaluator shared by Android and the CLI.
//!
//! Safety guarantees:
//! - NEVER opens `chain.db` or spawns an embedded validator (`RunningNode`).
//! - Validates `chain_id_hex == UPOW-DEVNET-0.8-A` and `expires_at_unix > now` before hashing.
//! - Checks `REMOTE_MINER_CANCEL` between every single nonce so Stop / screen-lock / thermal /
//!   battery events halt immediately and release the 128 MiB Argon2d scratch buffer.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::{evaluate_consensus_header_pow, ConsensusPowScratch};
use serde::Deserialize;
use upow_consensus::ChainManifest;
use upow_crypto::block_id;
use upow_primitives::{BlockHeader, Target256};

static REMOTE_SCRATCH: OnceLock<Mutex<Option<ConsensusPowScratch>>> = OnceLock::new();
static REMOTE_MINER_CANCEL: AtomicBool = AtomicBool::new(false);

fn scratch_slot() -> &'static Mutex<Option<ConsensusPowScratch>> {
    REMOTE_SCRATCH.get_or_init(|| Mutex::new(None))
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Deserialize)]
struct RemoteJobInput {
    chain_id_hex: String,
    header_hex: String,
    expected_target_hex: String,
    #[serde(default)]
    share_target_hex: Option<String>,
    nonce_start: u64,
    nonce_count: u64,
    expires_at_unix: u64,
    #[serde(default)]
    cursor_nonce: Option<u64>,
}

/// Evaluates up to `max_nonces` of a leased remote job on a single reusable 128 MiB scratchpad.
pub fn eval_remote_job_slice(
    job_json: &str,
    max_nonces: u64,
    cpu_duty_pct: u8,
) -> Result<String, String> {
    REMOTE_MINER_CANCEL.store(false, Ordering::SeqCst);
    let job: RemoteJobInput =
        serde_json::from_str(job_json).map_err(|e| format!("invalid remote job JSON: {e}"))?;
    let manifest = ChainManifest::devnet_08_a();
    if job.chain_id_hex.to_ascii_lowercase() != manifest.chain_id.to_hex() {
        return Err("remote job chain_id mismatch".into());
    }
    if unix_now_secs() >= job.expires_at_unix {
        return Ok(serde_json::json!({
            "ok": true,
            "attempts": 0,
            "found": false,
            "expired": true,
            "stopped": false,
            "elapsed_ms": 0,
        })
        .to_string());
    }

    let hdr_bytes = hex::decode(&job.header_hex).map_err(|_| "invalid header_hex")?;
    let mut hdr = BlockHeader::decode(&hdr_bytes).map_err(|e| format!("header decode: {e}"))?;
    let tgt_bytes =
        hex::decode(&job.expected_target_hex).map_err(|_| "invalid expected_target_hex")?;
    let tgt_arr: [u8; 32] = tgt_bytes
        .try_into()
        .map_err(|_| "expected_target_hex must be 32 bytes")?;
    let target = Target256(tgt_arr);
    let share_target = match &job.share_target_hex {
        Some(s) => {
            let b = hex::decode(s).map_err(|_| "invalid share_target_hex")?;
            let arr: [u8; 32] = b
                .try_into()
                .map_err(|_| "share_target_hex must be 32 bytes")?;
            let st = Target256(arr);
            if !st.is_valid_within(&manifest.pow_limit) || st.0 < target.0 {
                return Err("share_target must be within pow_limit and >= network target".into());
            }
            Some(st)
        }
        None => None,
    };

    if hdr.chain_id != manifest.chain_id
        || hdr.target != target
        || !(1..=1024).contains(&job.nonce_count)
    {
        return Err("header chain, target or nonce count mismatch".into());
    }
    let end_nonce = job
        .nonce_start
        .checked_add(job.nonce_count)
        .ok_or("nonce overflow")?;
    let mut nonce = job
        .cursor_nonce
        .unwrap_or(job.nonce_start)
        .max(job.nonce_start);
    let limit = max_nonces.clamp(1, 32);
    let duty = cpu_duty_pct.clamp(10, 85);

    let mut guard = scratch_slot()
        .lock()
        .map_err(|_| "remote miner scratch lock poisoned")?;
    if guard.is_none() {
        *guard = Some(
            ConsensusPowScratch::try_new_devnet()
                .map_err(|e| format!("128 MiB scratch alloc failed: {e}"))?,
        );
    }
    let sc = guard.as_mut().unwrap();

    let started = Instant::now();
    let mut attempts = 0u64;
    while attempts < limit && nonce < end_nonce {
        if REMOTE_MINER_CANCEL.load(Ordering::SeqCst) {
            return Ok(serde_json::json!({
                "ok": true,
                "attempts": attempts,
                "found": false,
                "next_nonce": nonce,
                "expired": false,
                "stopped": true,
                "elapsed_ms": started.elapsed().as_millis() as u64,
            })
            .to_string());
        }
        if unix_now_secs() >= job.expires_at_unix {
            return Ok(serde_json::json!({
                "ok": true,
                "attempts": attempts,
                "found": false,
                "next_nonce": nonce,
                "expired": true,
                "stopped": false,
                "elapsed_ms": started.elapsed().as_millis() as u64,
            })
            .to_string());
        }
        let n_start = Instant::now();
        hdr.nonce = nonce;
        let ev = evaluate_consensus_header_pow(&hdr, &target, &manifest.pow_limit, sc)
            .map_err(|e| format!("pow eval error: {e}"))?;
        attempts += 1;
        let is_block = ev.accepted;
        let is_share = share_target
            .as_ref()
            .is_some_and(|st| st.accepts_digest(&ev.digest));
        if is_block || is_share {
            let bid = block_id(&hdr.encode()).to_hex();
            return Ok(serde_json::json!({
                "ok": true,
                "attempts": attempts,
                "found": is_block,
                "share_found": is_share,
                "is_block": is_block,
                "nonce": nonce,
                "block_id_hex": bid,
                "digest_hex": ev.digest.to_hex(),
                "next_nonce": nonce.saturating_add(1),
                "expired": false,
                "stopped": false,
                "elapsed_ms": started.elapsed().as_millis() as u64,
            })
            .to_string());
        }
        nonce = nonce.saturating_add(1);
        if duty < 100 {
            let work_ms = n_start.elapsed().as_millis() as u64;
            let sleep_ms = work_ms.saturating_mul(u64::from(100 - duty)) / u64::from(duty);
            if sleep_ms > 0 {
                std::thread::sleep(Duration::from_millis(sleep_ms.min(500)));
            }
        }
    }

    Ok(serde_json::json!({
        "ok": true,
        "attempts": attempts,
        "found": false,
        "next_nonce": nonce,
        "exhausted": nonce >= end_nonce,
        "expired": false,
        "stopped": false,
        "elapsed_ms": started.elapsed().as_millis() as u64,
    })
    .to_string())
}

/// Immediately signals cancellation and drops the reusable 128 MiB Argon2d scratch buffer.
pub fn stop_remote_miner() -> String {
    REMOTE_MINER_CANCEL.store(true, Ordering::SeqCst);
    if let Ok(mut guard) = scratch_slot().lock() {
        *guard = None;
    }
    serde_json::json!({ "ok": true, "status": "stopped", "scratch_released": true }).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_eval_finds_valid_nonce_without_local_db_and_releases_scratch() {
        let manifest = ChainManifest::devnet_08_a();
        let mut hdr = BlockHeader {
            version: 1,
            chain_id: manifest.chain_id,
            height: 1,
            timestamp: manifest.genesis_timestamp + 80_000,
            parent_id: manifest.genesis_id,
            tx_root: upow_primitives::Hash384([0x11; 48]),
            witness_root: upow_primitives::Hash384([0x22; 48]),
            target: manifest.pow_limit,
            nonce: 0,
        };
        let mut found_nonce = None;
        for batch in 0..8u64 {
            let job = serde_json::json!({
                "chain_id_hex": manifest.chain_id.to_hex(),
                "header_hex": hex::encode(hdr.encode()),
                "expected_target_hex": hex::encode(manifest.pow_limit.0),
                "nonce_start": 0,
                "nonce_count": 256,
                "cursor_nonce": batch * 16,
                "expires_at_unix": unix_now_secs() + 120,
            })
            .to_string();
            let res: serde_json::Value =
                serde_json::from_str(&eval_remote_job_slice(&job, 16, 100).unwrap()).unwrap();
            assert_eq!(res["ok"], true);
            if res["found"] == true {
                found_nonce = res["nonce"].as_u64();
                break;
            }
        }
        assert!(found_nonce.is_some(), "expected a valid nonce at PowLimit");

        // Expired job returns immediately without hashing
        hdr.nonce = 0;
        let expired_job = serde_json::json!({
            "chain_id_hex": manifest.chain_id.to_hex(),
            "header_hex": hex::encode(hdr.encode()),
            "expected_target_hex": hex::encode(manifest.pow_limit.0),
            "nonce_start": 0,
            "nonce_count": 64,
            "expires_at_unix": unix_now_secs().saturating_sub(10),
        })
        .to_string();
        let exp: serde_json::Value =
            serde_json::from_str(&eval_remote_job_slice(&expired_job, 8, 100).unwrap()).unwrap();
        assert_eq!(exp["expired"], true);
        assert_eq!(exp["attempts"], 0);

        let stopped: serde_json::Value = serde_json::from_str(&stop_remote_miner()).unwrap();
        assert_eq!(stopped["scratch_released"], true);
    }

    #[test]
    fn remote_eval_supports_share_target_and_rejects_invalid_share_target() {
        let manifest = ChainManifest::devnet_08_a();
        let mut hard_target = [0u8; 32];
        hard_target[31] = 1;
        let hdr = BlockHeader {
            version: 1,
            chain_id: manifest.chain_id,
            height: 1,
            timestamp: manifest.genesis_timestamp + 80_000,
            parent_id: manifest.genesis_id,
            tx_root: upow_primitives::Hash384([0x33; 48]),
            witness_root: upow_primitives::Hash384([0x44; 48]),
            target: Target256(hard_target),
            nonce: 0,
        };

        // Invalid zero share_target rejected
        let bad_zero = serde_json::json!({
            "chain_id_hex": manifest.chain_id.to_hex(),
            "header_hex": hex::encode(hdr.encode()),
            "expected_target_hex": hex::encode(hard_target),
            "share_target_hex": hex::encode([0u8; 32]),
            "nonce_start": 0,
            "nonce_count": 64,
            "expires_at_unix": unix_now_secs() + 120,
        })
        .to_string();
        assert!(eval_remote_job_slice(&bad_zero, 4, 100).is_err());

        // Oversized share_target above pow_limit rejected
        let bad_over = serde_json::json!({
            "chain_id_hex": manifest.chain_id.to_hex(),
            "header_hex": hex::encode(hdr.encode()),
            "expected_target_hex": hex::encode(hard_target),
            "share_target_hex": hex::encode([0xffu8; 32]),
            "nonce_start": 0,
            "nonce_count": 64,
            "expires_at_unix": unix_now_secs() + 120,
        })
        .to_string();
        assert!(eval_remote_job_slice(&bad_over, 4, 100).is_err());

        // Valid easy share_target with hard network target emits share_found=true, found=false
        let mut hit_share = false;
        for batch in 0..8u64 {
            let job = serde_json::json!({
                "chain_id_hex": manifest.chain_id.to_hex(),
                "header_hex": hex::encode(hdr.encode()),
                "expected_target_hex": hex::encode(hard_target),
                "share_target_hex": hex::encode(manifest.pow_limit.0),
                "nonce_start": 0,
                "nonce_count": 256,
                "cursor_nonce": batch * 16,
                "expires_at_unix": unix_now_secs() + 120,
            })
            .to_string();
            let res: serde_json::Value =
                serde_json::from_str(&eval_remote_job_slice(&job, 16, 100).unwrap()).unwrap();
            assert_eq!(res["ok"], true);
            if res["share_found"] == true {
                assert_eq!(res["found"], false);
                assert_eq!(res["is_block"], false);
                hit_share = true;
                break;
            }
        }
        assert!(hit_share, "expected easy share_target hit against hard network target");
        let _ = stop_remote_miner();
    }
}
