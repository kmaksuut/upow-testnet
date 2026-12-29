//! Constant-memory streaming `SHA3-384` state fingerprint (`UPOW-STATE-FP-v2`).
//!
//! Fallible API: NEVER panics on malformed/unsorted/duplicate input.

use sha3::{Digest, Sha3_384};
use upow_primitives::{Hash384, OutPoint, MTP_WINDOW};

use crate::difficulty::DaaClockState;
use crate::transition::{ChainManifest, ConsensusError, TipInfo, UtxoRecord};

const FP_DOMAIN: &[u8] = b"UPOW-STATE-FP-v2";
const FP_VERSION: u16 = 2;

pub struct StateFingerprintHasher {
    hasher: Sha3_384,
    remaining_utxos: u64,
    prev_db_key: Option<[u8; upow_primitives::OUTPOINT_ENCODED_LEN]>,
}

impl StateFingerprintHasher {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        manifest: &ChainManifest,
        tip: &TipInfo,
        total_minted: u128,
        total_burned: u128,
        daa_clock: DaaClockState,
        recent_timestamps: &[u64],
        utxo_count: u64,
    ) -> Result<Self, ConsensusError> {
        if recent_timestamps.is_empty() || recent_timestamps.len() > MTP_WINDOW {
            return Err(ConsensusError::InvalidFingerprintInput(
                "invalid_mtp_window_len",
            ));
        }
        let mut h = Sha3_384::new();
        h.update(FP_DOMAIN);
        h.update(FP_VERSION.to_le_bytes());

        h.update(manifest.chain_id.0);
        h.update(manifest.genesis_id.0);
        h.update(manifest.genesis_timestamp.to_le_bytes());
        h.update(manifest.pow_limit.0);
        h.update(manifest.base_target.0);
        h.update([u8::from(manifest.uses_daa03)]);

        h.update(tip.block_id.0);
        h.update(tip.height.to_le_bytes());
        h.update(tip.timestamp.to_le_bytes());
        h.update(tip.work.to_be_bytes_64());

        h.update(total_minted.to_le_bytes());
        h.update(total_burned.to_le_bytes());
        h.update(daa_clock.elapsed_secs.to_le_bytes());
        h.update(daa_clock.mtp_secs.to_le_bytes());

        let mtp_len = u8::try_from(recent_timestamps.len())
            .map_err(|_| ConsensusError::InvalidFingerprintInput("mtp_len_overflow"))?;
        h.update([mtp_len]);
        for ts in recent_timestamps {
            h.update(ts.to_le_bytes());
        }

        h.update(utxo_count.to_le_bytes());

        Ok(Self {
            hasher: h,
            remaining_utxos: utxo_count,
            prev_db_key: None,
        })
    }

    /// Feeds one live UTXO in strictly ascending `(txid, output_index)` order.
    pub fn push_utxo(&mut self, op: &OutPoint, rec: &UtxoRecord) -> Result<(), ConsensusError> {
        let key = op.to_db_key();
        if let Some(prev) = self.prev_db_key {
            if key <= prev {
                return Err(ConsensusError::InvalidFingerprintInput(
                    "outpoint_not_strictly_ascending",
                ));
            }
        }
        if self.remaining_utxos == 0 {
            return Err(ConsensusError::InvalidFingerprintInput("too_many_utxos"));
        }
        self.prev_db_key = Some(key);
        self.remaining_utxos -= 1;

        self.hasher.update(op.to_bytes());
        self.hasher.update(rec.amount.to_le_bytes());
        self.hasher.update(rec.owner.0);
        self.hasher.update(rec.created_height.to_le_bytes());
        self.hasher.update([u8::from(rec.is_coinbase)]);
        Ok(())
    }

    pub fn finalize(self) -> Result<Hash384, ConsensusError> {
        if self.remaining_utxos != 0 {
            return Err(ConsensusError::InvalidFingerprintInput("missing_utxos"));
        }
        let out = self.hasher.finalize();
        let mut b = [0u8; 48];
        b.copy_from_slice(&out);
        Ok(Hash384(b))
    }
}
