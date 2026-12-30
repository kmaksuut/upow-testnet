//! One isolated worker per session (U-PoW 1.0.5-dev · UPOW-TESTNET-2).
//! JS writes a canonical 234-byte header into `header_ptr()`, and writes coinbase proof
//! inputs into `proof_buf_ptr()` before calling `verify_job_payout(...)`.
//! Return codes for `attempt`:
//!   `1`  = valid PoW candidate accepted for `header.target`
//!   `0`  = evaluated cleanly, did not meet target
//!   `-1` = invalid/malformed header or target
//!   `-2` = unable to allocate 128 MiB Argon2d scratchpad
//!   `-3` = wrong chain_id (refusing to hash non-UPOW-TESTNET-2 header)
//! Return codes for `verify_job_payout`:
//!   `1`  = header + coinbase + Merkle branch + exact subsidy + 100% owner payout verified
//!   `0`  = invalid/unauthorized payout or tampered proof
use std::cell::RefCell;
use upow_crypto::{tx_id, verify_tx_merkle_coinbase_branch};
use upow_pow::{evaluate_consensus_header_pow, ConsensusPowScratch};
use upow_primitives::{
    BlockHeader, ByteReader, Hash384, Target256, Transaction, TxBody, ACTIVE_CHAIN_ID_BYTES, COIN,
    HEADER_ENCODED_LEN,
};

const PROOF_BUF_CAP: usize = 65536;
const ERA_BLOCKS: u64 = 262_980;
const ERA_REWARDS: [u64; 6] = [
    1000 * COIN,
    700 * COIN,
    500 * COIN,
    350 * COIN,
    240 * COIN,
    160 * COIN,
];
const TAIL_FLOOR: u64 = 100 * COIN;

fn expected_subsidy(height: u64) -> u64 {
    if height == 0 {
        return 0;
    }
    match (height - 1) / ERA_BLOCKS {
        i @ 0..=5 => ERA_REWARDS[i as usize],
        _ => TAIL_FLOOR,
    }
}

thread_local! {
    static HEADER: RefCell<[u8; HEADER_ENCODED_LEN]> = const { RefCell::new([0; HEADER_ENCODED_LEN]) };
    static PROOF_BUF: RefCell<[u8; PROOF_BUF_CAP]> = const { RefCell::new([0; PROOF_BUF_CAP]) };
    static SCRATCH: RefCell<Option<ConsensusPowScratch>> = const { RefCell::new(None) };
}

#[no_mangle]
pub extern "C" fn header_ptr() -> *mut u8 {
    HEADER.with(|h| h.as_ptr().cast())
}

#[no_mangle]
pub extern "C" fn proof_buf_ptr() -> *mut u8 {
    PROOF_BUF.with(|b| b.as_ptr().cast())
}

#[no_mangle]
pub extern "C" fn proof_buf_cap() -> u32 {
    PROOF_BUF_CAP as u32
}

/// Verifies canonical coinbase payout commitment against `HEADER.tx_root`.
/// Layout inside `PROOF_BUF`:
///   `[0..48]`                          = expected payout owner (48 B)
///   `[48..48+cb_len]`                  = framed canonical coinbase transaction
///   `[48+cb_len..48+cb_len+48*b_cnt]`  = coinbase Merkle sibling hashes (index 0)
#[no_mangle]
pub extern "C" fn verify_job_payout(cb_len: u32, branch_count: u32, tx_count: u32) -> i32 {
    if tx_count == 0 || cb_len == 0 || branch_count > 32 {
        return 0;
    }
    let total_needed = 48usize
        .saturating_add(cb_len as usize)
        .saturating_add((branch_count as usize).saturating_mul(48));
    if total_needed > PROOF_BUF_CAP {
        return 0;
    }
    let Ok(header) = HEADER.with(|h| BlockHeader::decode(&*h.borrow())) else {
        return 0;
    };
    if header.chain_id.0 != ACTIVE_CHAIN_ID_BYTES {
        return 0;
    }
    PROOF_BUF.with(|buf_cell| {
        let buf = buf_cell.borrow();
        let mut owner_arr = [0u8; 48];
        owner_arr.copy_from_slice(&buf[0..48]);
        let expected_owner = Hash384(owner_arr);

        let cb_start = 48usize;
        let cb_end = cb_start + cb_len as usize;
        let mut reader = ByteReader::new(&buf[cb_start..cb_end]);
        let Ok(tx) = Transaction::decode_from_reader(&mut reader) else {
            return 0;
        };
        if reader.remaining() != 0 {
            return 0;
        }
        let TxBody::Coinbase(ref cb) = tx.body else {
            return 0;
        };
        if cb.chain_id.0 != ACTIVE_CHAIN_ID_BYTES
            || cb.height != header.height
            || cb.parent_id != header.parent_id
        {
            return 0;
        }
        if cb.claimed_subsidy != expected_subsidy(header.height) {
            return 0;
        }
        let Ok(wit_bytes) = tx.witness.encode_for_body(&tx.body) else {
            return 0;
        };
        if !wit_bytes.is_empty() {
            return 0;
        }
        let Ok(body_bytes) = tx.body.encode() else {
            return 0;
        };
        let cb_txid = tx_id(&body_bytes);

        let mut branch = Vec::with_capacity(branch_count as usize);
        let mut pos = cb_end;
        for _ in 0..branch_count {
            let mut h = [0u8; 48];
            h.copy_from_slice(&buf[pos..pos + 48]);
            branch.push(Hash384(h));
            pos += 48;
        }
        if !verify_tx_merkle_coinbase_branch(&cb_txid, tx_count, &branch, &header.tx_root) {
            return 0;
        }
        let Some(total_cb) = cb.claimed_subsidy.checked_add(cb.claimed_fee) else {
            return 0;
        };
        let mut sum_out = 0u64;
        for o in &cb.outputs {
            if o.amount > 0 && o.owner != expected_owner {
                return 0;
            }
            let Some(next) = sum_out.checked_add(o.amount) else {
                return 0;
            };
            sum_out = next;
        }
        if sum_out != total_cb {
            return 0;
        }
        1
    })
}

#[no_mangle]
pub extern "C" fn attempt(nonce: u64) -> i32 {
    let Ok(mut header) = HEADER.with(|h| BlockHeader::decode(&*h.borrow())) else {
        return -1;
    };
    if header.chain_id.0 != ACTIVE_CHAIN_ID_BYTES {
        return -3;
    }
    if !header.target.is_valid_within(&Target256::POW_LIMIT) {
        return -1;
    }
    header.nonce = nonce;
    SCRATCH.with_borrow_mut(|slot| {
        if slot.is_none() {
            *slot = ConsensusPowScratch::try_new_pilot().ok();
        }
        let Some(scratch) = slot else { return -2 };
        evaluate_consensus_header_pow(&header, &header.target, &Target256::POW_LIMIT, scratch)
            .map(|r| i32::from(r.accepted))
            .unwrap_or(-1)
    })
}

#[cfg(target_arch = "wasm32")]
fn unavailable(_: &mut [u8]) -> Result<(), getrandom::Error> {
    Err(getrandom::Error::UNSUPPORTED)
}
#[cfg(target_arch = "wasm32")]
getrandom::register_custom_getrandom!(unavailable);
