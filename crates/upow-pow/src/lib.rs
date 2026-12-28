#![forbid(unsafe_code)]

//! U-PoW consensus Proof-of-Work (`UPOW-TESTNET-1`, Section 4.7).
//!
//! Security boundaries (Phase 8.3A):
//! - Fixed private `ConsensusPowProfile::UPOW_PILOT_08_A` (128 MiB Argon2d v0x13, t=1, p=1, out=32).
//! - Fallible allocation (`try_new_pilot`); NEVER silently reduces memory below 128 MiB.
//! - Opaque `VerifiedHeaderToken` can ONLY be produced by `upow-pow` after full 128 MiB MHF
//!   and target/chain/version checks succeed.
//! - No runtime bypass flags or test-fast profiles exist in production API.

use argon2::{Algorithm, Argon2, Block, Params, Version};
use thiserror::Error;
use upow_crypto::{block_id, sha3_256};
use upow_primitives::{
    BlockHeader, ByteWriter, Hash256, Hash384, Target256, ACTIVE_CHAIN_ID_BYTES, POW_ARGON2_LANES,
    POW_ARGON2_MEMORY_KIB, POW_ARGON2_OUTPUT_LEN, POW_ARGON2_PASSES, PROTOCOL_VERSION,
    TAG_POW_FINAL, TAG_POW_PREIMAGE, TAG_POW_SALT,
};

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum PowError {
    #[error("argon2 error: {0}")]
    Argon2(String),
    #[error("target is invalid (zero, above pow limit, or mismatched)")]
    InvalidTarget,
    #[error("unsupported header version: {0}")]
    InvalidHeaderVersion(u16),
    #[error("wrong chain id for consensus PoW profile")]
    WrongChainId,
    #[error("invalid consensus PoW profile parameter: {0}")]
    InvalidConsensusProfile(&'static str),
    #[error("failed to allocate {requested_kib} KiB PoW scratchpad")]
    AllocationFailed { requested_kib: usize },
    #[error("PoW digest exceeds expected target")]
    PowThresholdNotMet,
}

/// Opaque, immutable consensus PoW profile. Fields are private to prevent downgrades.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsensusPowProfile {
    chain_id: [u8; 32],
    memory_kib: u32,
    passes: u32,
    lanes: u32,
    output_len: usize,
    version: u32,
}

impl ConsensusPowProfile {
    /// Frozen `UPOW-TESTNET-1` consensus profile (128 MiB Argon2d, t=1, p=1, v0x13, out=32).
    pub const UPOW_PILOT_08_A: Self = Self {
        chain_id: ACTIVE_CHAIN_ID_BYTES,
        memory_kib: POW_ARGON2_MEMORY_KIB,
        passes: POW_ARGON2_PASSES,
        lanes: POW_ARGON2_LANES,
        output_len: POW_ARGON2_OUTPUT_LEN,
        version: 0x13,
    };

    pub fn chain_id(&self) -> Hash256 {
        Hash256(self.chain_id)
    }

    pub fn memory_kib(&self) -> u32 {
        self.memory_kib
    }

    pub fn passes(&self) -> u32 {
        self.passes
    }

    pub fn lanes(&self) -> u32 {
        self.lanes
    }

    pub fn output_len(&self) -> usize {
        self.output_len
    }

    pub fn argon2_version(&self) -> u32 {
        self.version
    }

    /// Fails closed unless every single parameter matches the frozen pilot consensus manifest.
    pub fn check_params(
        memory_kib: u32,
        passes: u32,
        lanes: u32,
        output_len: usize,
        chain_id: Hash256,
    ) -> Result<Self, PowError> {
        let p = Self::UPOW_PILOT_08_A;
        if chain_id.0 != p.chain_id {
            return Err(PowError::WrongChainId);
        }
        if memory_kib != p.memory_kib {
            return Err(PowError::InvalidConsensusProfile("memory_kib"));
        }
        if passes != p.passes {
            return Err(PowError::InvalidConsensusProfile("passes"));
        }
        if lanes != p.lanes {
            return Err(PowError::InvalidConsensusProfile("lanes"));
        }
        if output_len != p.output_len {
            return Err(PowError::InvalidConsensusProfile("output_len"));
        }
        Ok(p)
    }
}

/// Reusable 128 MiB consensus scratchpad (fallible allocation, fixed private profile).
pub struct ConsensusPowScratch {
    blocks: Vec<Block>,
    profile: ConsensusPowProfile,
}

impl ConsensusPowScratch {
    /// Allocates exactly `128 MiB` (131,072 Argon2 1 KiB blocks). Fails closed on OOM.
    pub fn try_new_pilot() -> Result<Self, PowError> {
        let profile = ConsensusPowProfile::UPOW_PILOT_08_A;
        let block_count = profile.memory_kib as usize;
        let mut blocks = Vec::new();
        blocks
            .try_reserve_exact(block_count)
            .map_err(|_| PowError::AllocationFailed {
                requested_kib: block_count,
            })?;
        blocks.resize(block_count, Block::default());
        Ok(Self { blocks, profile })
    }

    /// Validated constructor rejecting any non-consensus profile parameter.
    pub fn try_new_checked(
        memory_kib: u32,
        passes: u32,
        lanes: u32,
        output_len: usize,
        chain_id: Hash256,
    ) -> Result<Self, PowError> {
        let _ = ConsensusPowProfile::check_params(memory_kib, passes, lanes, output_len, chain_id)?;
        Self::try_new_pilot()
    }

    pub fn profile(&self) -> ConsensusPowProfile {
        self.profile
    }

    pub fn memory_kib(&self) -> u32 {
        self.profile.memory_kib
    }
}

/// Opaque proof token that a header passed full 128 MiB Argon2d consensus PoW verification.
/// Cannot be constructed outside `upow-pow`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedHeaderToken {
    header: BlockHeader,
    header_bytes: [u8; upow_primitives::HEADER_ENCODED_LEN],
    block_id: Hash384,
    digest: Hash256,
    expected_target: Target256,
    chain_id: Hash256,
}

impl VerifiedHeaderToken {
    pub fn header(&self) -> &BlockHeader {
        &self.header
    }

    pub fn header_bytes(&self) -> &[u8; upow_primitives::HEADER_ENCODED_LEN] {
        &self.header_bytes
    }

    pub fn block_id(&self) -> Hash384 {
        self.block_id
    }

    pub fn digest(&self) -> Hash256 {
        self.digest
    }

    pub fn expected_target(&self) -> Target256 {
        self.expected_target
    }

    pub fn chain_id(&self) -> Hash256 {
        self.chain_id
    }
}

/// `P = 0x65 || frame(header)`
pub fn pow_preimage(header_bytes: &[u8]) -> Vec<u8> {
    let mut w = ByteWriter::with_capacity(5 + header_bytes.len());
    w.write_u8(TAG_POW_PREIMAGE);
    w.write_frame(header_bytes);
    w.into_vec()
}

/// `Salt = H256(0x66 || chain_id[32] || parent_id[48])`
pub fn pow_salt(chain_id: &Hash256, parent_id: &Hash384) -> Hash256 {
    let mut buf = [0u8; 81];
    buf[0] = TAG_POW_SALT;
    buf[1..33].copy_from_slice(&chain_id.0);
    buf[33..81].copy_from_slice(&parent_id.0);
    sha3_256(&buf)
}

/// `Digest = H256(0x67 || frame(header) || MHF[32])`
pub fn pow_final_digest(header_bytes: &[u8], mhf_output: &[u8; 32]) -> Hash256 {
    let mut w = ByteWriter::with_capacity(5 + header_bytes.len() + 32);
    w.write_u8(TAG_POW_FINAL);
    w.write_frame(header_bytes);
    w.write_bytes(mhf_output);
    sha3_256(&w.into_vec())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PowEvaluation {
    pub preimage: Vec<u8>,
    pub salt: Hash256,
    pub mhf_output: Hash256,
    pub digest: Hash256,
    pub block_id: Hash384,
    pub accepted: bool,
    pub verified_token: Option<VerifiedHeaderToken>,
}

/// Evaluates the full 128 MiB U-PoW hash using a reusable `ConsensusPowScratch` buffer.
pub fn evaluate_consensus_header_pow(
    header: &BlockHeader,
    expected_target: &Target256,
    pow_limit: &Target256,
    scratch: &mut ConsensusPowScratch,
) -> Result<PowEvaluation, PowError> {
    let profile = scratch.profile;
    if profile != ConsensusPowProfile::UPOW_PILOT_08_A
        || scratch.blocks.len() != POW_ARGON2_MEMORY_KIB as usize
    {
        return Err(PowError::InvalidConsensusProfile("scratch_mismatch"));
    }
    if header.version != PROTOCOL_VERSION {
        return Err(PowError::InvalidHeaderVersion(header.version));
    }
    if header.chain_id.0 != profile.chain_id {
        return Err(PowError::WrongChainId);
    }

    let params = Params::new(
        profile.memory_kib,
        profile.passes,
        profile.lanes,
        Some(profile.output_len),
    )
    .map_err(|e| PowError::Argon2(e.to_string()))?;
    let a2 = Argon2::new(Algorithm::Argon2d, Version::V0x13, params);

    let header_bytes = header.encode();
    let preimage = pow_preimage(&header_bytes);
    let salt = pow_salt(&header.chain_id, &header.parent_id);

    let mut mhf = [0u8; 32];
    a2.hash_password_into_with_memory(&preimage, &salt.0, &mut mhf, &mut scratch.blocks)
        .map_err(|e| PowError::Argon2(e.to_string()))?;

    let digest = pow_final_digest(&header_bytes, &mhf);
    let bid = block_id(&header_bytes);
    let target_ok = expected_target.is_valid_within(pow_limit) && header.target == *expected_target;
    let accepted = target_ok && expected_target.accepts_digest(&digest);
    let verified_token = if accepted {
        Some(VerifiedHeaderToken {
            header: *header,
            header_bytes,
            block_id: bid,
            digest,
            expected_target: *expected_target,
            chain_id: header.chain_id,
        })
    } else {
        None
    };

    Ok(PowEvaluation {
        preimage,
        salt,
        mhf_output: Hash256(mhf),
        digest,
        block_id: bid,
        accepted,
        verified_token,
    })
}

/// Strictly verifies a block header against the frozen `UPOW-TESTNET-1` 128 MiB PoW profile.
pub fn verify_consensus_header_pow(
    header: &BlockHeader,
    expected_target: &Target256,
    pow_limit: &Target256,
    expected_chain_id: &Hash256,
    scratch: &mut ConsensusPowScratch,
) -> Result<VerifiedHeaderToken, PowError> {
    if expected_chain_id.0 != scratch.profile.chain_id {
        return Err(PowError::WrongChainId);
    }
    if header.version != PROTOCOL_VERSION {
        return Err(PowError::InvalidHeaderVersion(header.version));
    }
    if header.chain_id != *expected_chain_id {
        return Err(PowError::WrongChainId);
    }
    if !expected_target.is_valid_within(pow_limit) || header.target != *expected_target {
        return Err(PowError::InvalidTarget);
    }
    let eval = evaluate_consensus_header_pow(header, expected_target, pow_limit, scratch)?;
    eval.verified_token.ok_or(PowError::PowThresholdNotMet)
}
