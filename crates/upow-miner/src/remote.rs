//! Standalone single-scratch (`1 x 128 MiB`) remote-work PoW evaluator shared by Android, CLI,
//! and `upow-solo`.
//!
//! Safety guarantees:
//! - NEVER opens `chain.db` or spawns an embedded validator (`RunningNode`).
//! - Lossless K08 unsigned `u64` nonce parsing (accepts canonical decimal strings or JSON integers,
//!   uses `u128` exclusive bounds so ranges ending at `u64::MAX` succeed, and emits canonical
//!   unsigned decimal strings).
//! - K12 coinbase payout & Merkle inclusion verification before hashing when proof fields are present.
//! - Monotonic session-generation cancellation so a Stop signal between slices is never lost.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::{evaluate_consensus_header_pow, ConsensusPowScratch};
use serde::Deserialize;
use serde_json::Value;
use upow_consensus::ChainManifest;
use upow_crypto::{block_id, tx_id, verify_tx_merkle_coinbase_branch};
use upow_primitives::{BlockHeader, Hash256, Hash384, Target256, Transaction, TxBody};

pub const MAX_REMOTE_SLOTS: usize = 16;

static REMOTE_SCRATCH_SLOTS: OnceLock<Vec<Mutex<Option<ConsensusPowScratch>>>> = OnceLock::new();
static REMOTE_CANCEL_GEN: AtomicU64 = AtomicU64::new(0);

fn scratch_slots() -> &'static Vec<Mutex<Option<ConsensusPowScratch>>> {
    REMOTE_SCRATCH_SLOTS.get_or_init(|| (0..MAX_REMOTE_SLOTS).map(|_| Mutex::new(None)).collect())
}

fn scratch_slot(worker_slot: usize) -> &'static Mutex<Option<ConsensusPowScratch>> {
    let idx = worker_slot.min(MAX_REMOTE_SLOTS - 1);
    &scratch_slots()[idx]
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Strictly parses a lossless unsigned 64-bit nonce from either a canonical decimal string
/// or a non-negative integer JSON value.
pub fn parse_lossless_u64(val: &Value, field: &str) -> Result<u64, String> {
    match val {
        Value::String(s) => {
            if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
                return Err(format!("invalid {field}: expected unsigned decimal string"));
            }
            if s.len() > 1 && s.starts_with('0') {
                return Err(format!("invalid {field}: non-canonical leading zero"));
            }
            s.parse::<u64>()
                .map_err(|_| format!("invalid {field}: out of u64 range"))
        }
        Value::Number(n) => n
            .as_u64()
            .ok_or_else(|| format!("invalid {field}: expected unsigned 64-bit integer")),
        _ => Err(format!("invalid {field}: expected string or integer")),
    }
}

/// Verified coinbase payout summary returned by `verify_coinbase_payout_commitment`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoinbasePayoutCheck {
    pub coinbase_txid: Hash384,
    pub payout_amount_atomic: u64,
    pub total_coinbase_atomic: u64,
    pub height: u64,
}

/// Cryptographically verifies that a leased block header commits to a coinbase transaction
/// paying 100% of `claimed_subsidy + claimed_fee` to `expected_payout_owner` on
/// `expected_chain_id` via the canonical Merkle tree (K12), with exact consensus subsidy.
pub fn verify_coinbase_payout_commitment(
    header: &BlockHeader,
    coinbase_tx_hex: &str,
    branch_hex: &[String],
    tx_count: u32,
    expected_chain_id: &Hash256,
    expected_payout_owner: &Hash384,
) -> Result<CoinbasePayoutCheck, String> {
    if tx_count == 0 {
        return Err("tx_count must be >= 1 for coinbase Merkle verification".into());
    }
    let raw = hex::decode(coinbase_tx_hex).map_err(|_| "invalid coinbase_tx_hex")?;
    let mut reader = upow_primitives::ByteReader::new(&raw);
    let tx = Transaction::decode_from_reader(&mut reader)
        .map_err(|e| format!("coinbase decode failed: {e}"))?;
    if reader.remaining() != 0 {
        return Err("coinbase tx has trailing bytes".into());
    }
    let TxBody::Coinbase(cb) = &tx.body else {
        return Err("coinbase commitment is not a coinbase transaction".into());
    };
    if cb.chain_id != *expected_chain_id
        || cb.height != header.height
        || cb.parent_id != header.parent_id
    {
        return Err("coinbase header metadata mismatch".into());
    }
    let expected_sub = upow_consensus::block_subsidy(header.height);
    if cb.claimed_subsidy != expected_sub {
        return Err(format!(
            "coinbase subsidy mismatch at height {}: got {}, expected {}",
            header.height, cb.claimed_subsidy, expected_sub
        ));
    }
    let wit_bytes = tx
        .witness
        .encode_for_body(&tx.body)
        .map_err(|e| format!("coinbase witness encode failed: {e}"))?;
    if !wit_bytes.is_empty() {
        return Err("coinbase witness must be empty".into());
    }
    let body_bytes = tx
        .body
        .encode()
        .map_err(|e| format!("coinbase body encode failed: {e}"))?;
    let cb_txid = tx_id(&body_bytes);
    let mut branch = Vec::with_capacity(branch_hex.len());
    for h in branch_hex {
        branch.push(Hash384::from_hex(h).map_err(|_| "invalid coinbase merkle branch hex")?);
    }
    if !verify_tx_merkle_coinbase_branch(&cb_txid, tx_count, &branch, &header.tx_root) {
        return Err("coinbase Merkle inclusion proof failed against header tx_root".into());
    }
    let total_coinbase_atomic: u64 = cb
        .claimed_subsidy
        .checked_add(cb.claimed_fee)
        .ok_or("coinbase total overflow")?;
    let outputs_sum: u64 = cb
        .outputs
        .iter()
        .try_fold(0u64, |acc, o| acc.checked_add(o.amount))
        .ok_or("coinbase outputs sum overflow")?;
    if outputs_sum != total_coinbase_atomic {
        return Err(format!(
            "coinbase outputs sum ({outputs_sum}) != claimed subsidy+fee ({total_coinbase_atomic})"
        ));
    }
    if cb
        .outputs
        .iter()
        .any(|o| o.amount > 0 && o.owner != *expected_payout_owner)
    {
        return Err("coinbase contains unauthorized payout output to another owner".into());
    }
    let payout_amount_atomic: u64 = cb
        .outputs
        .iter()
        .filter(|o| o.owner == *expected_payout_owner)
        .try_fold(0u64, |acc, o| acc.checked_add(o.amount))
        .ok_or("coinbase payout sum overflow")?;
    if total_coinbase_atomic > 0 && payout_amount_atomic != total_coinbase_atomic {
        return Err("coinbase does not pay 100% of reward to the requested payout address".into());
    }
    Ok(CoinbasePayoutCheck {
        coinbase_txid: cb_txid,
        payout_amount_atomic,
        total_coinbase_atomic,
        height: cb.height,
    })
}

#[derive(Deserialize)]
struct RemoteJobInput {
    chain_id_hex: String,
    header_hex: String,
    expected_target_hex: String,
    #[serde(default)]
    share_target_hex: Option<String>,
    nonce_start: Value,
    nonce_count: Value,
    expires_at_unix: u64,
    #[serde(default)]
    cursor_nonce: Option<Value>,
    #[serde(default)]
    coinbase_tx_hex: Option<String>,
    #[serde(default)]
    coinbase_merkle_branch: Option<Vec<String>>,
    #[serde(default)]
    tx_count: Option<u32>,
    #[serde(default)]
    expected_payout_owner_hex: Option<String>,
}

/// Evaluates up to `max_nonces` of a leased remote job (convenience wrapper).
pub fn eval_remote_job_slice(
    job_json: &str,
    max_nonces: u64,
    cpu_duty_pct: u8,
) -> Result<String, String> {
    let gen = REMOTE_CANCEL_GEN.load(Ordering::SeqCst);
    eval_remote_job_slice_with_gen(job_json, max_nonces, cpu_duty_pct, gen)
}

/// Evaluates up to `max_nonces` bound to a caller-captured cancellation generation `session_gen`
/// using slot 0. Never clears a cancellation signal emitted by `stop_remote_miner()`.
pub fn eval_remote_job_slice_with_gen(
    job_json: &str,
    max_nonces: u64,
    cpu_duty_pct: u8,
    session_gen: u64,
) -> Result<String, String> {
    eval_remote_job_slice_with_gen_slot(job_json, max_nonces, cpu_duty_pct, session_gen, 0)
}

/// Evaluates up to `max_nonces` on a dedicated per-worker scratch slot (`0..MAX_REMOTE_SLOTS`)
/// so multi-threaded remote mining scales across CPU cores without global mutex serialization (R23).
pub fn eval_remote_job_slice_with_gen_slot(
    job_json: &str,
    max_nonces: u64,
    cpu_duty_pct: u8,
    session_gen: u64,
    worker_slot: usize,
) -> Result<String, String> {
    let job: RemoteJobInput =
        serde_json::from_str(job_json).map_err(|e| format!("invalid remote job JSON: {e}"))?;
    let manifest = ChainManifest::active_network();
    if job.chain_id_hex.to_ascii_lowercase() != manifest.chain_id.to_hex() {
        return Err("remote job chain_id mismatch".into());
    }
    if REMOTE_CANCEL_GEN.load(Ordering::SeqCst) != session_gen {
        return Ok(serde_json::json!({
            "ok": true,
            "attempts": 0,
            "found": false,
            "expired": false,
            "stopped": true,
            "elapsed_ms": 0,
        })
        .to_string());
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

    let nonce_start = parse_lossless_u64(&job.nonce_start, "nonce_start")?;
    let nonce_count = parse_lossless_u64(&job.nonce_count, "nonce_count")?;
    if hdr.chain_id != manifest.chain_id
        || hdr.target != target
        || !(1..=1024).contains(&nonce_count)
    {
        return Err("header chain, target or nonce count mismatch".into());
    }

    // Require independent coinbase payout inclusion proof BEFORE spending CPU on hashing (K12).
    // No silent fallback to legacy_trusted for public work!
    let cb_hex = job
        .coinbase_tx_hex
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or("missing coinbase_tx_hex proof (unverified public work rejected)")?;
    let owner_hex = job
        .expected_payout_owner_hex
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or("missing expected_payout_owner_hex (caller must supply locally decoded owner)")?;
    let branch = job
        .coinbase_merkle_branch
        .as_deref()
        .ok_or("missing coinbase_merkle_branch proof")?;
    let txc = job.tx_count.ok_or("missing tx_count for coinbase proof")?;
    let owner = Hash384::from_hex(owner_hex).map_err(|_| "invalid payout owner hex")?;
    let cb_check =
        verify_coinbase_payout_commitment(&hdr, cb_hex, branch, txc, &manifest.chain_id, &owner)?;
    let coinbase_verified = true;
    let _ = cb_check;

    // Exclusive end computed in u128 so intervals touching u64::MAX succeed without wrapping (K08).
    let end_exclusive = u128::from(nonce_start) + u128::from(nonce_count);
    let max_exclusive = u128::from(u64::MAX) + 1;
    if end_exclusive > max_exclusive {
        return Err("nonce range exceeds u64::MAX".into());
    }
    let cursor = match &job.cursor_nonce {
        Some(v) => parse_lossless_u64(v, "cursor_nonce")?,
        None => nonce_start,
    };
    if u128::from(cursor) < u128::from(nonce_start) || u128::from(cursor) >= end_exclusive {
        return Err("cursor_nonce outside issued lease interval".into());
    }

    let mut nonce_u128 = u128::from(cursor);
    let limit = max_nonces.clamp(1, 32);
    let duty = cpu_duty_pct.clamp(10, 100);

    let mut guard = scratch_slot(worker_slot)
        .lock()
        .map_err(|_| "remote miner scratch lock poisoned")?;
    if guard.is_none() {
        *guard = Some(
            ConsensusPowScratch::try_new_pilot()
                .map_err(|e| format!("128 MiB scratch alloc failed: {e}"))?,
        );
    }
    let sc = guard.as_mut().unwrap();

    let started = Instant::now();
    let mut attempts = 0u64;
    while attempts < limit && nonce_u128 < end_exclusive {
        if REMOTE_CANCEL_GEN.load(Ordering::SeqCst) != session_gen {
            return Ok(serde_json::json!({
                "ok": true,
                "attempts": attempts,
                "found": false,
                "next_nonce": nonce_u128.to_string(),
                "exhausted": false,
                "expired": false,
                "stopped": true,
                "coinbase_verified": coinbase_verified,
                "elapsed_ms": started.elapsed().as_millis() as u64,
            })
            .to_string());
        }
        if unix_now_secs() >= job.expires_at_unix {
            return Ok(serde_json::json!({
                "ok": true,
                "attempts": attempts,
                "found": false,
                "next_nonce": nonce_u128.to_string(),
                "exhausted": false,
                "expired": true,
                "stopped": false,
                "coinbase_verified": coinbase_verified,
                "elapsed_ms": started.elapsed().as_millis() as u64,
            })
            .to_string());
        }
        let n_start = Instant::now();
        let cur_nonce = nonce_u128 as u64;
        hdr.nonce = cur_nonce;
        let ev = evaluate_consensus_header_pow(&hdr, &target, &manifest.pow_limit, sc)
            .map_err(|e| format!("pow eval error: {e}"))?;
        attempts += 1;
        let is_block = ev.accepted;
        let is_share = share_target
            .as_ref()
            .is_some_and(|st| st.accepts_digest(&ev.digest));
        if is_block || is_share {
            let bid = block_id(&hdr.encode()).to_hex();
            let next_u128 = nonce_u128 + 1;
            return Ok(serde_json::json!({
                "ok": true,
                "attempts": attempts,
                "found": is_block,
                "share_found": is_share,
                "is_block": is_block,
                "nonce": cur_nonce.to_string(),
                "nonce_str": cur_nonce.to_string(),
                "block_id_hex": bid,
                "digest_hex": ev.digest.to_hex(),
                "next_nonce": next_u128.min(u128::from(u64::MAX)).to_string(),
                "next_nonce_str": next_u128.min(u128::from(u64::MAX)).to_string(),
                "exhausted": next_u128 >= end_exclusive,
                "expired": false,
                "stopped": false,
                "coinbase_verified": coinbase_verified,
                "fee_trust_note": "Subsidy and 100% payout owner are proven to header.tx_root; full mempool fee completeness requires a local validator.",
                "elapsed_ms": started.elapsed().as_millis() as u64,
            })
            .to_string());
        }
        nonce_u128 += 1;
        if duty < 100 && nonce_u128 < end_exclusive {
            let work_ms = n_start.elapsed().as_millis() as u64;
            let sleep_ms = work_ms.saturating_mul(u64::from(100 - duty)) / u64::from(duty);
            if sleep_ms > 0 {
                let mut rem = sleep_ms.min(500);
                while rem > 0 {
                    if REMOTE_CANCEL_GEN.load(Ordering::SeqCst) != session_gen {
                        break;
                    }
                    let chunk = rem.min(25);
                    std::thread::sleep(Duration::from_millis(chunk));
                    rem -= chunk;
                }
            }
        }
    }

    let exhausted = nonce_u128 >= end_exclusive;
    Ok(serde_json::json!({
        "ok": true,
        "attempts": attempts,
        "found": false,
        "next_nonce": nonce_u128.min(u128::from(u64::MAX)).to_string(),
        "next_nonce_str": nonce_u128.min(u128::from(u64::MAX)).to_string(),
        "exhausted": exhausted,
        "expired": false,
        "stopped": REMOTE_CANCEL_GEN.load(Ordering::SeqCst) != session_gen,
        "coinbase_verified": coinbase_verified,
        "fee_trust_note": "Subsidy and 100% payout owner are proven to header.tx_root; full mempool fee completeness requires a local validator.",
        "elapsed_ms": started.elapsed().as_millis() as u64,
    })
    .to_string())
}

/// Returns the current cancellation generation for starting a new worker session.
pub fn current_remote_session_gen() -> u64 {
    REMOTE_CANCEL_GEN.load(Ordering::SeqCst)
}

/// Advances the cancellation generation immediately (without blocking on Argon2d scratch lock),
/// then releases the reusable 128 MiB Argon2d scratch buffer once the active slice finishes.
pub fn stop_remote_miner() -> String {
    let gen = REMOTE_CANCEL_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let mut released = 0usize;
    for slot in scratch_slots() {
        if let Ok(mut guard) = slot.lock() {
            if guard.take().is_some() {
                released += 1;
            }
        }
    }
    serde_json::json!({
        "ok": true,
        "status": "stopped",
        "session_gen": gen,
        "scratch_released": true,
        "slots_released": released
    })
    .to_string()
}

/// Non-blocking signal for UI threads: cancels active slices immediately without stalling on Argon2d.
pub fn signal_stop_remote_miner() -> u64 {
    REMOTE_CANCEL_GEN.fetch_add(1, Ordering::SeqCst) + 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn lossless_u64_boundaries() {
        for v in [
            0u64,
            1,
            (1u64 << 53) - 1,
            1u64 << 53,
            (1u64 << 53) + 1,
            (i64::MAX as u64) - 1,
            i64::MAX as u64,
            1u64 << 63,
            u64::MAX - 2,
            u64::MAX - 1,
            u64::MAX,
        ] {
            let s = json!(v.to_string());
            assert_eq!(parse_lossless_u64(&s, "n").unwrap(), v);
            let n = json!(v);
            assert_eq!(parse_lossless_u64(&n, "n").unwrap(), v);
        }
        assert!(parse_lossless_u64(&json!("-1"), "n").is_err());
        assert!(parse_lossless_u64(&json!("01"), "n").is_err());
        assert!(parse_lossless_u64(&json!("18446744073709551616"), "n").is_err());
        assert!(parse_lossless_u64(&json!(1.5), "n").is_err());
    }

    #[test]
    fn coinbase_payout_verification_rejects_bad_subsidy_wrong_owner_and_bad_branch() {
        use upow_crypto::tx_merkle_root;
        use upow_primitives::{CoinbaseBody, Target256, TxOutput, TxWitness, PROTOCOL_VERSION};

        let manifest = ChainManifest::active_network();
        let miner_owner = Hash384([0x11; 48]);
        let attacker_owner = Hash384([0x22; 48]);
        let height = 10u64;
        let sub = upow_consensus::block_subsidy(height);
        let fee = 5u64;

        let make_job = |ver: u16, claimed_sub: u64, outs: Vec<TxOutput>| {
            let cb_tx = Transaction {
                body: TxBody::Coinbase(CoinbaseBody {
                    version: ver,
                    chain_id: manifest.chain_id,
                    height,
                    parent_id: manifest.genesis_id,
                    extra_nonce: 1,
                    claimed_subsidy: claimed_sub,
                    claimed_fee: fee,
                    outputs: outs,
                }),
                witness: TxWitness::empty(),
            };
            let body_bytes = cb_tx.body.encode().unwrap();
            let cb_txid = tx_id(&body_bytes);
            let tx_root = tx_merkle_root(&[cb_txid]);
            let hdr = BlockHeader {
                version: PROTOCOL_VERSION,
                chain_id: manifest.chain_id,
                height,
                timestamp: manifest.genesis_timestamp + 1200,
                parent_id: manifest.genesis_id,
                tx_root,
                witness_root: Hash384::ZERO,
                target: Target256::POW_LIMIT,
                nonce: 0,
            };
            (hdr, hex::encode(cb_tx.encode_framed().unwrap()))
        };

        // Valid 100% payout to miner_owner
        let (hdr, cb_hex) = make_job(PROTOCOL_VERSION, sub, vec![TxOutput { amount: sub + fee, owner: miner_owner }]);
        let ok = verify_coinbase_payout_commitment(&hdr, &cb_hex, &[], 1, &manifest.chain_id, &miner_owner).unwrap();
        assert_eq!(ok.payout_amount_atomic, sub + fee);

        // Wrong expected owner rejected
        assert!(verify_coinbase_payout_commitment(&hdr, &cb_hex, &[], 1, &manifest.chain_id, &attacker_owner).is_err());

        // Split with unauthorized third-party output rejected (TX_VERSION_V2 allows multi-output coinbase)
        let (hdr2, cb_hex2) = make_job(
            upow_primitives::TX_VERSION_V2,
            sub,
            vec![
                TxOutput { amount: sub, owner: miner_owner },
                TxOutput { amount: fee, owner: attacker_owner },
            ],
        );
        assert!(verify_coinbase_payout_commitment(&hdr2, &cb_hex2, &[], 1, &manifest.chain_id, &miner_owner).is_err());

        // Wrong subsidy rejected
        let (hdr3, cb_hex3) = make_job(PROTOCOL_VERSION, sub - 1, vec![TxOutput { amount: sub - 1 + fee, owner: miner_owner }]);
        assert!(verify_coinbase_payout_commitment(&hdr3, &cb_hex3, &[], 1, &manifest.chain_id, &miner_owner).is_err());

        // Tampered Merkle branch / tx_count=2 with empty branch rejected
        assert!(verify_coinbase_payout_commitment(&hdr, &cb_hex, &[], 2, &manifest.chain_id, &miner_owner).is_err());
    }

    #[test]
    fn r23_scratch_slots_are_distinct_and_clamped() {
        assert_eq!(scratch_slots().len(), MAX_REMOTE_SLOTS);
        let s0 = scratch_slot(0) as *const _;
        let s1 = scratch_slot(1) as *const _;
        let s_last = scratch_slot(MAX_REMOTE_SLOTS - 1) as *const _;
        let s_over = scratch_slot(MAX_REMOTE_SLOTS + 99) as *const _;
        assert_ne!(s0, s1);
        assert_eq!(s_last, s_over);
    }
}
