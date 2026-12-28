#![forbid(unsafe_code)]

//! U-PoW consensus Proof-of-Work (`UPOW-DEVNET-0.8-A`, Section 4.7).
//!
//! Security boundaries (Phase 8.3A):
//! - Fixed private `ConsensusPowProfile::UPOW_DEVNET_08_A` (128 MiB Argon2d v0x13, t=1, p=1, out=32).
//! - Fallible allocation (`try_new_devnet`); NEVER silently reduces memory below 128 MiB.
//! - Opaque `VerifiedHeaderToken` can ONLY be produced by `upow-pow` after full 128 MiB MHF
//!   and target/chain/version checks succeed.
//! - No runtime bypass flags or test-fast profiles exist in production API.

use argon2::{Algorithm, Argon2, Block, Params, Version};
use thiserror::Error;
use upow_crypto::{block_id, sha3_256};
use upow_primitives::{
    BlockHeader, ByteWriter, Hash256, Hash384, Target256, DEVNET_CHAIN_ID_BYTES, POW_ARGON2_LANES,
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
    /// Frozen `UPOW-DEVNET-0.8-A` consensus profile (128 MiB Argon2d, t=1, p=1, v0x13, out=32).
    pub const UPOW_DEVNET_08_A: Self = Self {
        chain_id: DEVNET_CHAIN_ID_BYTES,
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

    /// Fails closed unless every single parameter matches the frozen devnet consensus manifest.
    pub fn check_params(
        memory_kib: u32,
        passes: u32,
        lanes: u32,
        output_len: usize,
        chain_id: Hash256,
    ) -> Result<Self, PowError> {
        let p = Self::UPOW_DEVNET_08_A;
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
    pub fn try_new_devnet() -> Result<Self, PowError> {
        let profile = ConsensusPowProfile::UPOW_DEVNET_08_A;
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
        Self::try_new_devnet()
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
    if profile != ConsensusPowProfile::UPOW_DEVNET_08_A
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

/// Strictly verifies a block header against the frozen `UPOW-DEVNET-0.8-A` 128 MiB PoW profile.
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Test-only helper for Appendix B negative fixture (NEVER produces `VerifiedHeaderToken`).
    fn eval_non_consensus_params_for_test(
        header: &BlockHeader,
        memory_kib: u32,
        passes: u32,
        lanes: u32,
    ) -> Hash256 {
        let params = Params::new(memory_kib, passes, lanes, Some(32)).unwrap();
        let a2 = Argon2::new(Algorithm::Argon2d, Version::V0x13, params);
        let hb = header.encode();
        let pre = pow_preimage(&hb);
        let salt = pow_salt(&header.chain_id, &header.parent_id);
        let mut blocks = vec![Block::default(); memory_kib as usize];
        let mut mhf = [0u8; 32];
        a2.hash_password_into_with_memory(&pre, &salt.0, &mut mhf, &mut blocks)
            .unwrap();
        pow_final_digest(&hb, &mhf)
    }

    #[test]
    fn reject_non_consensus_profiles() {
        let cid = Hash256(DEVNET_CHAIN_ID_BYTES);
        assert!(matches!(
            ConsensusPowScratch::try_new_checked(64, 1, 1, 32, cid),
            Err(PowError::InvalidConsensusProfile("memory_kib"))
        ));
        assert!(matches!(
            ConsensusPowScratch::try_new_checked(8192, 1, 1, 32, cid),
            Err(PowError::InvalidConsensusProfile("memory_kib"))
        ));
        assert!(matches!(
            ConsensusPowScratch::try_new_checked(POW_ARGON2_MEMORY_KIB, 2, 1, 32, cid),
            Err(PowError::InvalidConsensusProfile("passes"))
        ));
        assert!(matches!(
            ConsensusPowScratch::try_new_checked(POW_ARGON2_MEMORY_KIB, 1, 2, 32, cid),
            Err(PowError::InvalidConsensusProfile("lanes"))
        ));
        assert!(matches!(
            ConsensusPowScratch::try_new_checked(POW_ARGON2_MEMORY_KIB, 1, 1, 64, cid),
            Err(PowError::InvalidConsensusProfile("output_len"))
        ));
        assert!(matches!(
            ConsensusPowScratch::try_new_checked(
                POW_ARGON2_MEMORY_KIB,
                1,
                1,
                32,
                Hash256([0x42; 32])
            ),
            Err(PowError::WrongChainId)
        ));
    }

    #[test]
    fn rfc9106_argon2d_and_argon2id_kats() {
        let pwd = [0x01u8; 32];
        let salt = [0x02u8; 16];
        let sec = [0x03u8; 8];
        let ad = [0x04u8; 12];
        let params = argon2::ParamsBuilder::new()
            .m_cost(32)
            .t_cost(3)
            .p_cost(4)
            .output_len(32)
            .data(argon2::AssociatedData::new(&ad).unwrap())
            .build()
            .unwrap();

        let mut mem = vec![Block::default(); 32];
        let mut out_d = [0u8; 32];
        let a2d = Argon2::new_with_secret(&sec, Algorithm::Argon2d, Version::V0x13, params.clone())
            .unwrap();
        a2d.hash_password_into_with_memory(&pwd, &salt, &mut out_d, &mut mem)
            .unwrap();
        assert_eq!(
            hex::encode(out_d),
            "512b391b6f1162975371d30919734294f868e3be3984f3c1a13a4db9fabe4acb"
        );

        let mut out_id = [0u8; 32];
        let a2id =
            Argon2::new_with_secret(&sec, Algorithm::Argon2id, Version::V0x13, params).unwrap();
        a2id.hash_password_into_with_memory(&pwd, &salt, &mut out_id, &mut mem)
            .unwrap();
        assert_eq!(
            hex::encode(out_id),
            "0d640df58d78766c08c037a34a8b53c9d01ef0452d75b65eb52520e96b01e659"
        );
    }

    #[test]
    fn appendix_a_full_128mib_and_synthetic_64kib_regression() {
        let header_hex = "010039198361bc1c67fd855770c79238f4b867bc7096378643bf82ac2935b55f21fe01000000000000007878e768000000001111111111111111111111111111111111111111111111111111111111111111111111111111111111111111111111112222222222222222222222222222222222222222222222222222222222222222222222222222222222222222222222223333333333333333333333333333333333333333333333333333333333333333333333333333333333333333333333330fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff0807060504030201";
        let header = BlockHeader::decode(&hex::decode(header_hex).unwrap()).unwrap();
        let mut scratch = ConsensusPowScratch::try_new_devnet().unwrap();
        let eval = evaluate_consensus_header_pow(
            &header,
            &Target256::POW_LIMIT,
            &Target256::POW_LIMIT,
            &mut scratch,
        )
        .unwrap();

        assert_eq!(
            hex::encode(&eval.preimage),
            "65ea000000010039198361bc1c67fd855770c79238f4b867bc7096378643bf82ac2935b55f21fe01000000000000007878e768000000001111111111111111111111111111111111111111111111111111111111111111111111111111111111111111111111112222222222222222222222222222222222222222222222222222222222222222222222222222222222222222222222223333333333333333333333333333333333333333333333333333333333333333333333333333333333333333333333330fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff0807060504030201"
        );
        assert_eq!(
            eval.salt.to_hex(),
            "2cc79a74402dda73d2279bd201204c94b08d347aa6cc66058528db4a6eaaca60"
        );
        assert_eq!(
            eval.mhf_output.to_hex(),
            "1b9cb3ffe181dd08bc4d4d9f91b69700603bbf58b854395deec220d558aea133"
        );
        assert_eq!(
            eval.digest.to_hex(),
            "635e743f3813689575d704eee0d1f7fd1bd604536964789498c7e0f58a0399a9"
        );
        assert_eq!(
            eval.block_id.to_hex(),
            "f6702d1d1944b71b0fab3551e5921752f3338dcd1d47bd91fde442858eea0d74056197e2310cb65e54faee7042f51f0a"
        );
        assert!(!eval.accepted);
        assert!(eval.verified_token.is_none());

        // Appendix B synthetic nonce-9 header: 64 KiB accepts, 128 MiB consensus verifier MUST reject!
        let syn_hex = "010039198361bc1c67fd855770c79238f4b867bc7096378643bf82ac2935b55f21fe01000000000000007878e768000000001111111111111111111111111111111111111111111111111111111111111111111111111111111111111111111111112222222222222222222222222222222222222222222222222222222222222222222222222222222222222222222222223333333333333333333333333333333333333333333333333333333333333333333333333333333333333333333333330fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff0900000000000000";
        let syn_hdr = BlockHeader::decode(&hex::decode(syn_hex).unwrap()).unwrap();
        let fast_d = eval_non_consensus_params_for_test(&syn_hdr, 64, 1, 1);
        assert_eq!(
            fast_d.to_hex(),
            "07666e05eebfde1bc99e3b46b72f9844758ca5a2e561d336ff853a9a81359c13"
        );
        assert!(Target256::POW_LIMIT.accepts_digest(&fast_d));

        let full_eval = evaluate_consensus_header_pow(
            &syn_hdr,
            &Target256::POW_LIMIT,
            &Target256::POW_LIMIT,
            &mut scratch,
        )
        .unwrap();
        assert_eq!(
            full_eval.digest.to_hex(),
            "d239f47e65bad8bbcc7788b19f51c08dd18bd1b0c6455a9a4121d74c0c861321"
        );
        assert!(!full_eval.accepted);
        assert!(matches!(
            verify_consensus_header_pow(
                &syn_hdr,
                &Target256::POW_LIMIT,
                &Target256::POW_LIMIT,
                &Hash256(DEVNET_CHAIN_ID_BYTES),
                &mut scratch,
            ),
            Err(PowError::PowThresholdNotMet)
        ));

        // Reusable scratch determinism check
        let mut h2 = header;
        h2.nonce = 999;
        let eval2 = evaluate_consensus_header_pow(
            &h2,
            &Target256::POW_LIMIT,
            &Target256::POW_LIMIT,
            &mut scratch,
        )
        .unwrap();
        assert_ne!(eval2.mhf_output, eval.mhf_output);
        let eval_again = evaluate_consensus_header_pow(
            &header,
            &Target256::POW_LIMIT,
            &Target256::POW_LIMIT,
            &mut scratch,
        )
        .unwrap();
        assert_eq!(eval_again.mhf_output, eval.mhf_output);
        assert_eq!(eval_again.digest, eval.digest);
    }
}
