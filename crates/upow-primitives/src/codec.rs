//! Canonical byte-level consensus codec (`UPOW-DEVNET-0.8-A`).
//! Strict bounds, shared typed/wire structural validation, pre-allocation checks,
//! no trailing bytes, no unchecked integer truncation, no `serde`/`bincode`.

use thiserror::Error;

use crate::constants::*;
use crate::types::{Hash256, Hash384, Target256};

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum CodecError {
    #[error("unexpected end of input (needed {needed}, left {left})")]
    UnexpectedEof { needed: usize, left: usize },
    #[error("trailing bytes ({0} extra)")]
    TrailingBytes(usize),
    #[error("unsupported protocol version: {0}")]
    UnsupportedVersion(u16),
    #[error("invalid transaction kind: 0x{0:02x}")]
    InvalidTxKind(u8),
    #[error("count out of range for {field}: {count} (allowed {min}..={max})")]
    CountOutOfRange {
        field: &'static str,
        count: usize,
        min: usize,
        max: usize,
    },
    #[error("block cap exceeded for {field}: {count} > {max}")]
    BlockCapExceeded {
        field: &'static str,
        count: usize,
        max: usize,
    },
    #[error("frame length exceeds limit: {len} > {max}")]
    FrameTooLarge { len: usize, max: usize },
    #[error("block byte size exceeds MAX_BLOCK_BYTES: {len} > {max}")]
    BlockTooLarge { len: usize, max: usize },
    #[error("coinbase must have empty witness, got {0}")]
    NonEmptyCoinbaseWitness(usize),
    #[error("coinbase height must be >= 1")]
    CoinbaseHeightZero,
    #[error("coinbase output_count out of range for version: got {0}")]
    InvalidCoinbaseOutputs(usize),
    #[error("invalid auth group index {index} for group_count {group_count}")]
    InvalidAuthGroupIndex { index: u16, group_count: usize },
    #[error("invalid owner scheme: {0}")]
    InvalidOwnerScheme(u16),
    #[error("invalid lock mode: {0}")]
    InvalidLockMode(u8),
    #[error("timelock height/delay must be >= 1")]
    ZeroLockHeight,
    #[error("invalid multisig parameters (k={k}, n={n}, max={MAX_MULTISIG_SIGNERS})")]
    InvalidMultisigParams { k: u8, n: u8 },
    #[error("multisig member owners must be strictly ascending and unique")]
    UnsortedMultisigMembers,
    #[error("multisig signer indices must be strictly ascending and < n")]
    InvalidMultisigSignerOrder,
    #[error("invalid HTLC hashlock algorithm: {0}")]
    InvalidHashlockAlg(u8),
    #[error("invalid contract branch tag: {0}")]
    InvalidBranchTag(u8),
    #[error("revocable delay revocation_owner and local_owner must differ")]
    IdenticalRevocableOwners,
    #[error("transaction version does not match witness format")]
    VersionWitnessMismatch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockStructuralTotals {
    pub normal_tx_count: usize,
    pub total_inputs: usize,
    pub total_outputs: usize,
    pub total_auth_groups: usize,
    pub encoded_block_bytes: usize,
}

#[derive(Default)]
pub struct ByteWriter(Vec<u8>);

impl ByteWriter {
    pub fn new() -> Self {
        Self(Vec::new())
    }

    pub fn with_capacity(cap: usize) -> Self {
        Self(Vec::with_capacity(cap))
    }

    pub fn write_u8(&mut self, v: u8) {
        self.0.push(v);
    }

    pub fn write_u16_le(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    pub fn write_u32_le(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    pub fn write_u64_le(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    pub fn write_bytes(&mut self, b: &[u8]) {
        self.0.extend_from_slice(b);
    }

    /// `frame(x) = LE32(len(x)) || x`
    pub fn write_frame(&mut self, b: &[u8]) {
        let len = u32::try_from(b.len()).expect("frame exceeds u32");
        self.write_u32_le(len);
        self.write_bytes(b);
    }

    pub fn into_vec(self) -> Vec<u8> {
        self.0
    }
}

pub struct ByteReader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> ByteReader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    pub fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }

    pub fn ensure_finished(&self) -> Result<(), CodecError> {
        let rem = self.remaining();
        if rem != 0 {
            Err(CodecError::TrailingBytes(rem))
        } else {
            Ok(())
        }
    }

    pub fn read_slice(&mut self, n: usize) -> Result<&'a [u8], CodecError> {
        let rem = self.remaining();
        if n > rem {
            return Err(CodecError::UnexpectedEof {
                needed: n,
                left: rem,
            });
        }
        let s = &self.bytes[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    pub fn read_array<const N: usize>(&mut self) -> Result<[u8; N], CodecError> {
        let s = self.read_slice(N)?;
        let mut out = [0u8; N];
        out.copy_from_slice(s);
        Ok(out)
    }

    pub fn read_u8(&mut self) -> Result<u8, CodecError> {
        Ok(self.read_array::<1>()?[0])
    }

    pub fn read_u16_le(&mut self) -> Result<u16, CodecError> {
        Ok(u16::from_le_bytes(self.read_array::<2>()?))
    }

    pub fn read_u32_le(&mut self) -> Result<u32, CodecError> {
        Ok(u32::from_le_bytes(self.read_array::<4>()?))
    }

    pub fn read_u64_le(&mut self) -> Result<u64, CodecError> {
        Ok(u64::from_le_bytes(self.read_array::<8>()?))
    }

    pub fn read_frame(&mut self, max_len: usize) -> Result<&'a [u8], CodecError> {
        let len = usize::try_from(self.read_u32_le()?).map_err(|_| CodecError::FrameTooLarge {
            len: usize::MAX,
            max: max_len,
        })?;
        if len > max_len {
            return Err(CodecError::FrameTooLarge { len, max: max_len });
        }
        self.read_slice(len)
    }
}

pub fn frame_bytes(b: &[u8]) -> Vec<u8> {
    let mut w = ByteWriter::with_capacity(4 + b.len());
    w.write_frame(b);
    w.into_vec()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OutPoint {
    pub txid: Hash384,
    pub output_index: u32,
}

impl OutPoint {
    pub fn encode(&self, w: &mut ByteWriter) {
        w.write_bytes(&self.txid.0);
        w.write_u32_le(self.output_index);
    }

    /// Canonical wire encoding: `txid[48] || LE32(output_index)`.
    pub fn to_bytes(&self) -> [u8; OUTPOINT_ENCODED_LEN] {
        let mut out = [0u8; OUTPOINT_ENCODED_LEN];
        out[..48].copy_from_slice(&self.txid.0);
        out[48..].copy_from_slice(&self.output_index.to_le_bytes());
        out
    }

    pub fn from_bytes(b: &[u8; OUTPOINT_ENCODED_LEN]) -> Self {
        let mut txid = [0u8; 48];
        txid.copy_from_slice(&b[..48]);
        let mut idx = [0u8; 4];
        idx.copy_from_slice(&b[48..]);
        Self {
            txid: Hash384(txid),
            output_index: u32::from_le_bytes(idx),
        }
    }

    /// Lexicographic SQLite BLOB primary key matching Rust `OutPoint::Ord`:
    /// `txid[48] || BE32(output_index)`.
    pub fn to_db_key(&self) -> [u8; OUTPOINT_ENCODED_LEN] {
        let mut out = [0u8; OUTPOINT_ENCODED_LEN];
        out[..48].copy_from_slice(&self.txid.0);
        out[48..].copy_from_slice(&self.output_index.to_be_bytes());
        out
    }

    pub fn from_db_key(b: &[u8; OUTPOINT_ENCODED_LEN]) -> Self {
        let mut txid = [0u8; 48];
        txid.copy_from_slice(&b[..48]);
        let mut idx = [0u8; 4];
        idx.copy_from_slice(&b[48..]);
        Self {
            txid: Hash384(txid),
            output_index: u32::from_be_bytes(idx),
        }
    }

    pub fn decode(r: &mut ByteReader<'_>) -> Result<Self, CodecError> {
        let txid = Hash384(r.read_array::<48>()?);
        let output_index = r.read_u32_le()?;
        Ok(Self { txid, output_index })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TxInput {
    pub outpoint: OutPoint,
    pub auth_group_index: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TxOutput {
    pub amount: u64,
    pub owner: Hash384,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NormalTxBody {
    pub version: u16,
    pub chain_id: Hash256,
    pub inputs: Vec<TxInput>,
    pub outputs: Vec<TxOutput>,
    pub fee: u64,
    pub burn: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoinbaseBody {
    pub version: u16,
    pub chain_id: Hash256,
    pub height: u64,
    pub parent_id: Hash384,
    pub extra_nonce: u64,
    pub claimed_subsidy: u64,
    pub claimed_fee: u64,
    pub outputs: Vec<TxOutput>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TxBody {
    Normal(NormalTxBody),
    Coinbase(CoinbaseBody),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthGroupWitness {
    pub public_key: [u8; MLDSA44_PUBLIC_KEY_LEN],
    pub signature: [u8; MLDSA44_SIGNATURE_LEN],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MultisigSigEntry {
    pub signer_index: u8,
    pub public_key: [u8; MLDSA44_PUBLIC_KEY_LEN],
    pub signature: [u8; MLDSA44_SIGNATURE_LEN],
}

/// Version 2 contract witness group supporting `SingleSig`, `Timelock` (CLTV/CSV),
/// `k-of-n Multisig`, `HTLC` (SHA-256/SHA3-256 atomic swaps), and `RevocableDelay`
/// (Lightning BOLT #3 penalty outputs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExtendedAuthGroup {
    SingleSig {
        public_key: [u8; MLDSA44_PUBLIC_KEY_LEN],
        signature: [u8; MLDSA44_SIGNATURE_LEN],
    },
    Timelock {
        lock_mode: u8,
        lock_blocks: u64,
        public_key: [u8; MLDSA44_PUBLIC_KEY_LEN],
        signature: [u8; MLDSA44_SIGNATURE_LEN],
    },
    Multisig {
        threshold: u8,
        member_owners: Vec<Hash384>,
        signatures: Vec<MultisigSigEntry>,
    },
    HtlcClaim {
        hash_alg: u8,
        lock_mode: u8,
        refund_lock_blocks: u64,
        preimage: [u8; HTLC_PREIMAGE_LEN],
        refund_owner: Hash384,
        public_key: [u8; MLDSA44_PUBLIC_KEY_LEN],
        signature: [u8; MLDSA44_SIGNATURE_LEN],
    },
    HtlcRefund {
        hash_alg: u8,
        lock_mode: u8,
        refund_lock_blocks: u64,
        hashlock: Hash256,
        recipient_owner: Hash384,
        public_key: [u8; MLDSA44_PUBLIC_KEY_LEN],
        signature: [u8; MLDSA44_SIGNATURE_LEN],
    },
    RevocableRevoke {
        csv_delay_blocks: u64,
        local_owner: Hash384,
        public_key: [u8; MLDSA44_PUBLIC_KEY_LEN],
        signature: [u8; MLDSA44_SIGNATURE_LEN],
    },
    RevocableDelayed {
        csv_delay_blocks: u64,
        revocation_owner: Hash384,
        public_key: [u8; MLDSA44_PUBLIC_KEY_LEN],
        signature: [u8; MLDSA44_SIGNATURE_LEN],
    },
}

const SINGLE_SIG_LEN: usize = MLDSA44_PUBLIC_KEY_LEN + MLDSA44_SIGNATURE_LEN;

impl ExtendedAuthGroup {
    /// Number of ML-DSA-44 signature verifications counted against `MAX_AUTH_GROUPS_PER_BLOCK`.
    pub fn signature_weight(&self) -> usize {
        match self {
            ExtendedAuthGroup::Multisig { signatures, .. } => signatures.len(),
            _ => 1,
        }
    }

    pub fn encoded_len(&self) -> Result<usize, CodecError> {
        validate_extended_auth_group(self)?;
        let len = match self {
            ExtendedAuthGroup::SingleSig { .. } => 2 + SINGLE_SIG_LEN,
            ExtendedAuthGroup::Timelock { .. } => 2 + 1 + 8 + SINGLE_SIG_LEN,
            ExtendedAuthGroup::Multisig {
                member_owners,
                signatures,
                ..
            } => {
                let members_len = member_owners.len().saturating_mul(48);
                let sigs_len = signatures.len().saturating_mul(1 + SINGLE_SIG_LEN);
                2usize
                    .saturating_add(2)
                    .saturating_add(members_len)
                    .saturating_add(1)
                    .saturating_add(sigs_len)
            }
            ExtendedAuthGroup::HtlcClaim { .. } | ExtendedAuthGroup::HtlcRefund { .. } => {
                2 + 1 + 1 + 1 + 8 + 32 + 48 + SINGLE_SIG_LEN
            }
            ExtendedAuthGroup::RevocableRevoke { .. }
            | ExtendedAuthGroup::RevocableDelayed { .. } => 2 + 1 + 8 + 48 + SINGLE_SIG_LEN,
        };
        if len > MAX_TX_FRAME_BYTES {
            return Err(CodecError::FrameTooLarge {
                len,
                max: MAX_TX_FRAME_BYTES,
            });
        }
        Ok(len)
    }

    pub fn encode(&self, w: &mut ByteWriter) -> Result<(), CodecError> {
        validate_extended_auth_group(self)?;
        match self {
            ExtendedAuthGroup::SingleSig {
                public_key,
                signature,
            } => {
                w.write_u16_le(OWNER_SCHEME_MLDSA44);
                w.write_bytes(public_key);
                w.write_bytes(signature);
            }
            ExtendedAuthGroup::Timelock {
                lock_mode,
                lock_blocks,
                public_key,
                signature,
            } => {
                w.write_u16_le(OWNER_SCHEME_TIMELOCK);
                w.write_u8(*lock_mode);
                w.write_u64_le(*lock_blocks);
                w.write_bytes(public_key);
                w.write_bytes(signature);
            }
            ExtendedAuthGroup::Multisig {
                threshold,
                member_owners,
                signatures,
            } => {
                w.write_u16_le(OWNER_SCHEME_MULTISIG);
                w.write_u8(*threshold);
                w.write_u8(member_owners.len() as u8);
                for m in member_owners {
                    w.write_bytes(&m.0);
                }
                w.write_u8(signatures.len() as u8);
                for s in signatures {
                    w.write_u8(s.signer_index);
                    w.write_bytes(&s.public_key);
                    w.write_bytes(&s.signature);
                }
            }
            ExtendedAuthGroup::HtlcClaim {
                hash_alg,
                lock_mode,
                refund_lock_blocks,
                preimage,
                refund_owner,
                public_key,
                signature,
            } => {
                w.write_u16_le(OWNER_SCHEME_HTLC);
                w.write_u8(HTLC_BRANCH_CLAIM);
                w.write_u8(*hash_alg);
                w.write_u8(*lock_mode);
                w.write_u64_le(*refund_lock_blocks);
                w.write_bytes(preimage);
                w.write_bytes(&refund_owner.0);
                w.write_bytes(public_key);
                w.write_bytes(signature);
            }
            ExtendedAuthGroup::HtlcRefund {
                hash_alg,
                lock_mode,
                refund_lock_blocks,
                hashlock,
                recipient_owner,
                public_key,
                signature,
            } => {
                w.write_u16_le(OWNER_SCHEME_HTLC);
                w.write_u8(HTLC_BRANCH_REFUND);
                w.write_u8(*hash_alg);
                w.write_u8(*lock_mode);
                w.write_u64_le(*refund_lock_blocks);
                w.write_bytes(&hashlock.0);
                w.write_bytes(&recipient_owner.0);
                w.write_bytes(public_key);
                w.write_bytes(signature);
            }
            ExtendedAuthGroup::RevocableRevoke {
                csv_delay_blocks,
                local_owner,
                public_key,
                signature,
            } => {
                w.write_u16_le(OWNER_SCHEME_REVOCABLE_DELAY);
                w.write_u8(REVOCABLE_BRANCH_REVOKE);
                w.write_u64_le(*csv_delay_blocks);
                w.write_bytes(&local_owner.0);
                w.write_bytes(public_key);
                w.write_bytes(signature);
            }
            ExtendedAuthGroup::RevocableDelayed {
                csv_delay_blocks,
                revocation_owner,
                public_key,
                signature,
            } => {
                w.write_u16_le(OWNER_SCHEME_REVOCABLE_DELAY);
                w.write_u8(REVOCABLE_BRANCH_DELAYED);
                w.write_u64_le(*csv_delay_blocks);
                w.write_bytes(&revocation_owner.0);
                w.write_bytes(public_key);
                w.write_bytes(signature);
            }
        }
        Ok(())
    }

    pub fn decode(r: &mut ByteReader<'_>) -> Result<Self, CodecError> {
        let scheme = r.read_u16_le()?;
        let g = match scheme {
            OWNER_SCHEME_MLDSA44 => ExtendedAuthGroup::SingleSig {
                public_key: r.read_array::<MLDSA44_PUBLIC_KEY_LEN>()?,
                signature: r.read_array::<MLDSA44_SIGNATURE_LEN>()?,
            },
            OWNER_SCHEME_TIMELOCK => {
                let lock_mode = r.read_u8()?;
                let lock_blocks = r.read_u64_le()?;
                ExtendedAuthGroup::Timelock {
                    lock_mode,
                    lock_blocks,
                    public_key: r.read_array::<MLDSA44_PUBLIC_KEY_LEN>()?,
                    signature: r.read_array::<MLDSA44_SIGNATURE_LEN>()?,
                }
            }
            OWNER_SCHEME_MULTISIG => {
                let threshold = r.read_u8()?;
                let n = r.read_u8()?;
                if threshold == 0 || n == 0 || threshold > n || usize::from(n) > MAX_MULTISIG_SIGNERS
                {
                    return Err(CodecError::InvalidMultisigParams { k: threshold, n });
                }
                let needed_m = usize::from(n).saturating_mul(48);
                if r.remaining() < needed_m {
                    return Err(CodecError::UnexpectedEof {
                        needed: needed_m,
                        left: r.remaining(),
                    });
                }
                let mut member_owners = Vec::with_capacity(usize::from(n));
                for _ in 0..n {
                    member_owners.push(Hash384(r.read_array::<48>()?));
                }
                let sig_cnt = r.read_u8()?;
                if sig_cnt != threshold {
                    return Err(CodecError::InvalidMultisigParams { k: threshold, n });
                }
                let needed_s = usize::from(sig_cnt).saturating_mul(1 + SINGLE_SIG_LEN);
                if r.remaining() < needed_s {
                    return Err(CodecError::UnexpectedEof {
                        needed: needed_s,
                        left: r.remaining(),
                    });
                }
                let mut signatures = Vec::with_capacity(usize::from(sig_cnt));
                for _ in 0..sig_cnt {
                    signatures.push(MultisigSigEntry {
                        signer_index: r.read_u8()?,
                        public_key: r.read_array::<MLDSA44_PUBLIC_KEY_LEN>()?,
                        signature: r.read_array::<MLDSA44_SIGNATURE_LEN>()?,
                    });
                }
                ExtendedAuthGroup::Multisig {
                    threshold,
                    member_owners,
                    signatures,
                }
            }
            OWNER_SCHEME_HTLC => {
                let branch = r.read_u8()?;
                let hash_alg = r.read_u8()?;
                let lock_mode = r.read_u8()?;
                let refund_lock_blocks = r.read_u64_le()?;
                match branch {
                    HTLC_BRANCH_CLAIM => ExtendedAuthGroup::HtlcClaim {
                        hash_alg,
                        lock_mode,
                        refund_lock_blocks,
                        preimage: r.read_array::<HTLC_PREIMAGE_LEN>()?,
                        refund_owner: Hash384(r.read_array::<48>()?),
                        public_key: r.read_array::<MLDSA44_PUBLIC_KEY_LEN>()?,
                        signature: r.read_array::<MLDSA44_SIGNATURE_LEN>()?,
                    },
                    HTLC_BRANCH_REFUND => ExtendedAuthGroup::HtlcRefund {
                        hash_alg,
                        lock_mode,
                        refund_lock_blocks,
                        hashlock: Hash256(r.read_array::<32>()?),
                        recipient_owner: Hash384(r.read_array::<48>()?),
                        public_key: r.read_array::<MLDSA44_PUBLIC_KEY_LEN>()?,
                        signature: r.read_array::<MLDSA44_SIGNATURE_LEN>()?,
                    },
                    other => return Err(CodecError::InvalidBranchTag(other)),
                }
            }
            OWNER_SCHEME_REVOCABLE_DELAY => {
                let branch = r.read_u8()?;
                let csv_delay_blocks = r.read_u64_le()?;
                match branch {
                    REVOCABLE_BRANCH_REVOKE => ExtendedAuthGroup::RevocableRevoke {
                        csv_delay_blocks,
                        local_owner: Hash384(r.read_array::<48>()?),
                        public_key: r.read_array::<MLDSA44_PUBLIC_KEY_LEN>()?,
                        signature: r.read_array::<MLDSA44_SIGNATURE_LEN>()?,
                    },
                    REVOCABLE_BRANCH_DELAYED => ExtendedAuthGroup::RevocableDelayed {
                        csv_delay_blocks,
                        revocation_owner: Hash384(r.read_array::<48>()?),
                        public_key: r.read_array::<MLDSA44_PUBLIC_KEY_LEN>()?,
                        signature: r.read_array::<MLDSA44_SIGNATURE_LEN>()?,
                    },
                    other => return Err(CodecError::InvalidBranchTag(other)),
                }
            }
            other => return Err(CodecError::InvalidOwnerScheme(other)),
        };
        validate_extended_auth_group(&g)?;
        Ok(g)
    }
}

pub fn validate_extended_auth_group(g: &ExtendedAuthGroup) -> Result<(), CodecError> {
    match g {
        ExtendedAuthGroup::SingleSig { .. } => Ok(()),
        ExtendedAuthGroup::Timelock {
            lock_mode,
            lock_blocks,
            ..
        } => {
            if *lock_mode != LOCK_MODE_ABSOLUTE_HEIGHT && *lock_mode != LOCK_MODE_RELATIVE_HEIGHT {
                return Err(CodecError::InvalidLockMode(*lock_mode));
            }
            if *lock_blocks == 0 {
                return Err(CodecError::ZeroLockHeight);
            }
            Ok(())
        }
        ExtendedAuthGroup::Multisig {
            threshold,
            member_owners,
            signatures,
        } => {
            let n = member_owners.len();
            let k = usize::from(*threshold);
            if k == 0 || n == 0 || k > n || n > MAX_MULTISIG_SIGNERS || signatures.len() != k {
                return Err(CodecError::InvalidMultisigParams {
                    k: *threshold,
                    n: n.min(u8::MAX as usize) as u8,
                });
            }
            for w in member_owners.windows(2) {
                if w[1].0 <= w[0].0 {
                    return Err(CodecError::UnsortedMultisigMembers);
                }
            }
            let mut prev_idx: Option<u8> = None;
            for s in signatures {
                if usize::from(s.signer_index) >= n {
                    return Err(CodecError::InvalidMultisigSignerOrder);
                }
                if let Some(p) = prev_idx {
                    if s.signer_index <= p {
                        return Err(CodecError::InvalidMultisigSignerOrder);
                    }
                }
                prev_idx = Some(s.signer_index);
            }
            Ok(())
        }
        ExtendedAuthGroup::HtlcClaim {
            hash_alg,
            lock_mode,
            refund_lock_blocks,
            ..
        }
        | ExtendedAuthGroup::HtlcRefund {
            hash_alg,
            lock_mode,
            refund_lock_blocks,
            ..
        } => {
            if *hash_alg != HASHLOCK_ALG_SHA256 && *hash_alg != HASHLOCK_ALG_SHA3_256 {
                return Err(CodecError::InvalidHashlockAlg(*hash_alg));
            }
            if *lock_mode != LOCK_MODE_ABSOLUTE_HEIGHT && *lock_mode != LOCK_MODE_RELATIVE_HEIGHT {
                return Err(CodecError::InvalidLockMode(*lock_mode));
            }
            if *refund_lock_blocks == 0 {
                return Err(CodecError::ZeroLockHeight);
            }
            Ok(())
        }
        ExtendedAuthGroup::RevocableRevoke {
            csv_delay_blocks, ..
        }
        | ExtendedAuthGroup::RevocableDelayed {
            csv_delay_blocks, ..
        } => {
            if *csv_delay_blocks == 0 {
                return Err(CodecError::ZeroLockHeight);
            }
            Ok(())
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TxWitness {
    pub groups: Vec<AuthGroupWitness>,
    pub extended: Vec<ExtendedAuthGroup>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transaction {
    pub body: TxBody,
    pub witness: TxWitness,
}

/// Exact **234-byte** block header (`UPOW-DEVNET-0.8-A`, Section 4.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockHeader {
    pub version: u16,
    pub chain_id: Hash256,
    pub height: u64,
    pub timestamp: u64,
    pub parent_id: Hash384,
    pub tx_root: Hash384,
    pub witness_root: Hash384,
    pub target: Target256,
    pub nonce: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub header: BlockHeader,
    pub transactions: Vec<Transaction>,
}

// ============================================================================
// Shared canonical structural validators (enforced identically by typed/encode/decode/apply)
// ============================================================================

pub fn validate_header_structure(h: &BlockHeader) -> Result<(), CodecError> {
    if h.version != PROTOCOL_VERSION {
        return Err(CodecError::UnsupportedVersion(h.version));
    }
    Ok(())
}

pub fn validate_normal_tx_body(nb: &NormalTxBody) -> Result<(), CodecError> {
    if nb.version != PROTOCOL_VERSION && nb.version != TX_VERSION_V2 {
        return Err(CodecError::UnsupportedVersion(nb.version));
    }
    if nb.inputs.is_empty() || nb.inputs.len() > MAX_TX_ITEMS {
        return Err(CodecError::CountOutOfRange {
            field: "inputs",
            count: nb.inputs.len(),
            min: 1,
            max: MAX_TX_ITEMS,
        });
    }
    if nb.outputs.len() > MAX_TX_ITEMS {
        return Err(CodecError::CountOutOfRange {
            field: "outputs",
            count: nb.outputs.len(),
            min: 0,
            max: MAX_TX_ITEMS,
        });
    }
    Ok(())
}

pub fn validate_coinbase_body(cb: &CoinbaseBody) -> Result<(), CodecError> {
    if cb.version != PROTOCOL_VERSION && cb.version != TX_VERSION_V2 {
        return Err(CodecError::UnsupportedVersion(cb.version));
    }
    if cb.height == 0 {
        return Err(CodecError::CoinbaseHeightZero);
    }
    let max_outputs = if cb.version == PROTOCOL_VERSION {
        1usize
    } else {
        MAX_COINBASE_OUTPUTS
    };
    if cb.outputs.len() > max_outputs {
        return Err(CodecError::InvalidCoinbaseOutputs(cb.outputs.len()));
    }
    Ok(())
}

pub fn validate_tx_body(body: &TxBody) -> Result<(), CodecError> {
    match body {
        TxBody::Normal(nb) => validate_normal_tx_body(nb),
        TxBody::Coinbase(cb) => validate_coinbase_body(cb),
    }
}

pub fn validate_tx_witness(wit: &TxWitness, is_coinbase: bool) -> Result<(), CodecError> {
    if is_coinbase {
        if !wit.groups.is_empty() || !wit.extended.is_empty() {
            return Err(CodecError::NonEmptyCoinbaseWitness(
                wit.groups.len().saturating_add(wit.extended.len()),
            ));
        }
        return Ok(());
    }
    if !wit.extended.is_empty() {
        return Err(CodecError::VersionWitnessMismatch);
    }
    if wit.groups.is_empty() || wit.groups.len() > MAX_TX_ITEMS {
        return Err(CodecError::CountOutOfRange {
            field: "auth_groups",
            count: wit.groups.len(),
            min: 1,
            max: MAX_TX_ITEMS,
        });
    }
    Ok(())
}

pub fn validate_tx_witness_for_body(wit: &TxWitness, body: &TxBody) -> Result<(), CodecError> {
    match body {
        TxBody::Coinbase(_) => validate_tx_witness(wit, true),
        TxBody::Normal(nb) if nb.version == PROTOCOL_VERSION => validate_tx_witness(wit, false),
        TxBody::Normal(nb) if nb.version == TX_VERSION_V2 => {
            if !wit.groups.is_empty() {
                return Err(CodecError::VersionWitnessMismatch);
            }
            if wit.extended.is_empty() || wit.extended.len() > MAX_TX_ITEMS {
                return Err(CodecError::CountOutOfRange {
                    field: "auth_groups",
                    count: wit.extended.len(),
                    min: 1,
                    max: MAX_TX_ITEMS,
                });
            }
            for g in &wit.extended {
                validate_extended_auth_group(g)?;
            }
            Ok(())
        }
        TxBody::Normal(nb) => Err(CodecError::UnsupportedVersion(nb.version)),
    }
}

pub fn normal_tx_body_encoded_len(nb: &NormalTxBody) -> Result<usize, CodecError> {
    validate_normal_tx_body(nb)?;
    let inputs_len = nb
        .inputs
        .len()
        .checked_mul(OUTPOINT_ENCODED_LEN + 2)
        .ok_or(CodecError::FrameTooLarge {
            len: usize::MAX,
            max: MAX_TX_FRAME_BYTES,
        })?;
    let outputs_len = nb
        .outputs
        .len()
        .checked_mul(8 + 48)
        .ok_or(CodecError::FrameTooLarge {
            len: usize::MAX,
            max: MAX_TX_FRAME_BYTES,
        })?;
    // version(2) + kind(1) + chain_id(32) + in_cnt(4) + inputs + out_cnt(4) + outputs + fee(8) + burn(8)
    let len = 59usize
        .checked_add(inputs_len)
        .and_then(|v| v.checked_add(outputs_len))
        .ok_or(CodecError::FrameTooLarge {
            len: usize::MAX,
            max: MAX_TX_FRAME_BYTES,
        })?;
    Ok(len)
}

pub fn coinbase_body_encoded_len(cb: &CoinbaseBody) -> Result<usize, CodecError> {
    validate_coinbase_body(cb)?;
    let outputs_len =
        cb.outputs
            .len()
            .checked_mul(8 + 48)
            .ok_or(CodecError::FrameTooLarge {
                len: usize::MAX,
                max: MAX_TX_FRAME_BYTES,
            })?;
    // version(2)+kind(1)+chain_id(32)+height(8)+parent(48)+extra(8)+sub(8)+fee(8)+out_cnt(4) = 119
    119usize
        .checked_add(outputs_len)
        .ok_or(CodecError::FrameTooLarge {
            len: usize::MAX,
            max: MAX_TX_FRAME_BYTES,
        })
}

pub fn tx_witness_encoded_len(wit: &TxWitness, is_coinbase: bool) -> Result<usize, CodecError> {
    validate_tx_witness(wit, is_coinbase)?;
    if is_coinbase {
        return Ok(0);
    }
    let per_group = MLDSA44_PUBLIC_KEY_LEN + MLDSA44_SIGNATURE_LEN;
    2usize
        .checked_add(wit.groups.len().saturating_mul(per_group))
        .ok_or(CodecError::FrameTooLarge {
            len: usize::MAX,
            max: MAX_TX_FRAME_BYTES,
        })
}

pub fn tx_witness_encoded_len_for_body(wit: &TxWitness, body: &TxBody) -> Result<usize, CodecError> {
    validate_tx_witness_for_body(wit, body)?;
    match body {
        TxBody::Coinbase(_) => Ok(0),
        TxBody::Normal(nb) if nb.version == PROTOCOL_VERSION => {
            let per_group = MLDSA44_PUBLIC_KEY_LEN + MLDSA44_SIGNATURE_LEN;
            2usize
                .checked_add(wit.groups.len().saturating_mul(per_group))
                .ok_or(CodecError::FrameTooLarge {
                    len: usize::MAX,
                    max: MAX_TX_FRAME_BYTES,
                })
        }
        TxBody::Normal(_) => {
            let mut total = 2usize;
            for g in &wit.extended {
                total = total
                    .checked_add(g.encoded_len()?)
                    .ok_or(CodecError::FrameTooLarge {
                        len: usize::MAX,
                        max: MAX_TX_FRAME_BYTES,
                    })?;
            }
            if total > MAX_TX_FRAME_BYTES {
                return Err(CodecError::FrameTooLarge {
                    len: total,
                    max: MAX_TX_FRAME_BYTES,
                });
            }
            Ok(total)
        }
    }
}

pub fn validate_transaction_structure(tx: &Transaction) -> Result<usize, CodecError> {
    let body_len = match &tx.body {
        TxBody::Normal(nb) => {
            let l = normal_tx_body_encoded_len(nb)?;
            validate_tx_witness_for_body(&tx.witness, &tx.body)?;
            let g_cnt = if nb.version == TX_VERSION_V2 {
                tx.witness.extended.len()
            } else {
                tx.witness.groups.len()
            };
            for inp in &nb.inputs {
                if usize::from(inp.auth_group_index) >= g_cnt {
                    return Err(CodecError::InvalidAuthGroupIndex {
                        index: inp.auth_group_index,
                        group_count: g_cnt,
                    });
                }
            }
            l
        }
        TxBody::Coinbase(cb) => {
            let l = coinbase_body_encoded_len(cb)?;
            validate_tx_witness_for_body(&tx.witness, &tx.body)?;
            l
        }
    };
    let wit_len = tx_witness_encoded_len_for_body(&tx.witness, &tx.body)?;
    let framed_len = 8usize
        .checked_add(body_len)
        .and_then(|v| v.checked_add(wit_len))
        .ok_or(CodecError::FrameTooLarge {
            len: usize::MAX,
            max: MAX_TX_FRAME_BYTES,
        })?;
    if framed_len > MAX_TX_FRAME_BYTES {
        return Err(CodecError::FrameTooLarge {
            len: framed_len,
            max: MAX_TX_FRAME_BYTES,
        });
    }
    Ok(framed_len)
}

pub fn validate_block_structure(block: &Block) -> Result<BlockStructuralTotals, CodecError> {
    validate_header_structure(&block.header)?;
    let tx_count = block.transactions.len();
    if tx_count > MAX_TX_PER_BLOCK {
        return Err(CodecError::CountOutOfRange {
            field: "transactions",
            count: tx_count,
            min: 0,
            max: MAX_TX_PER_BLOCK,
        });
    }
    let mut normal_tx_count = 0usize;
    let mut total_inputs = 0usize;
    let mut total_outputs = 0usize;
    let mut total_auth_groups = 0usize;
    let mut encoded_block_bytes = HEADER_ENCODED_LEN + 4;

    for tx in &block.transactions {
        let framed_len = validate_transaction_structure(tx)?;
        encoded_block_bytes =
            encoded_block_bytes
                .checked_add(framed_len)
                .ok_or(CodecError::BlockTooLarge {
                    len: usize::MAX,
                    max: MAX_BLOCK_BYTES,
                })?;
        match &tx.body {
            TxBody::Coinbase(cb) => {
                total_outputs = total_outputs.saturating_add(cb.outputs.len());
            }
            TxBody::Normal(nb) => {
                normal_tx_count = normal_tx_count.saturating_add(1);
                total_inputs = total_inputs.saturating_add(nb.inputs.len());
                total_outputs = total_outputs.saturating_add(nb.outputs.len());
                let sig_weight = if nb.version == TX_VERSION_V2 {
                    tx.witness
                        .extended
                        .iter()
                        .map(|g| g.signature_weight())
                        .sum::<usize>()
                } else {
                    tx.witness.groups.len()
                };
                total_auth_groups = total_auth_groups.saturating_add(sig_weight);
            }
        }
    }

    if normal_tx_count > MAX_NORMAL_TX_PER_BLOCK {
        return Err(CodecError::BlockCapExceeded {
            field: "normal_tx_count",
            count: normal_tx_count,
            max: MAX_NORMAL_TX_PER_BLOCK,
        });
    }
    if total_inputs > MAX_INPUTS_PER_BLOCK {
        return Err(CodecError::BlockCapExceeded {
            field: "inputs",
            count: total_inputs,
            max: MAX_INPUTS_PER_BLOCK,
        });
    }
    if total_outputs > MAX_OUTPUTS_PER_BLOCK {
        return Err(CodecError::BlockCapExceeded {
            field: "outputs",
            count: total_outputs,
            max: MAX_OUTPUTS_PER_BLOCK,
        });
    }
    if total_auth_groups > MAX_AUTH_GROUPS_PER_BLOCK {
        return Err(CodecError::BlockCapExceeded {
            field: "auth_groups",
            count: total_auth_groups,
            max: MAX_AUTH_GROUPS_PER_BLOCK,
        });
    }
    if encoded_block_bytes > MAX_BLOCK_BYTES {
        return Err(CodecError::BlockTooLarge {
            len: encoded_block_bytes,
            max: MAX_BLOCK_BYTES,
        });
    }
    Ok(BlockStructuralTotals {
        normal_tx_count,
        total_inputs,
        total_outputs,
        total_auth_groups,
        encoded_block_bytes,
    })
}

// ============================================================================
// Encoders & Decoders (all invoke shared validators above)
// ============================================================================

impl NormalTxBody {
    pub fn encode(&self) -> Result<Vec<u8>, CodecError> {
        let len = normal_tx_body_encoded_len(self)?;
        let in_cnt = u32::try_from(self.inputs.len()).map_err(|_| CodecError::CountOutOfRange {
            field: "inputs",
            count: self.inputs.len(),
            min: 1,
            max: MAX_TX_ITEMS,
        })?;
        let out_cnt =
            u32::try_from(self.outputs.len()).map_err(|_| CodecError::CountOutOfRange {
                field: "outputs",
                count: self.outputs.len(),
                min: 0,
                max: MAX_TX_ITEMS,
            })?;
        let mut w = ByteWriter::with_capacity(len);
        w.write_u16_le(self.version);
        w.write_u8(TX_KIND_NORMAL);
        w.write_bytes(&self.chain_id.0);
        w.write_u32_le(in_cnt);
        for inp in &self.inputs {
            inp.outpoint.encode(&mut w);
            w.write_u16_le(inp.auth_group_index);
        }
        w.write_u32_le(out_cnt);
        for out in &self.outputs {
            w.write_u64_le(out.amount);
            w.write_bytes(&out.owner.0);
        }
        w.write_u64_le(self.fee);
        w.write_u64_le(self.burn);
        Ok(w.into_vec())
    }
}

impl CoinbaseBody {
    pub fn encode(&self) -> Result<Vec<u8>, CodecError> {
        let len = coinbase_body_encoded_len(self)?;
        let out_cnt = u32::try_from(self.outputs.len())
            .map_err(|_| CodecError::InvalidCoinbaseOutputs(self.outputs.len()))?;
        let mut w = ByteWriter::with_capacity(len);
        w.write_u16_le(self.version);
        w.write_u8(TX_KIND_COINBASE);
        w.write_bytes(&self.chain_id.0);
        w.write_u64_le(self.height);
        w.write_bytes(&self.parent_id.0);
        w.write_u64_le(self.extra_nonce);
        w.write_u64_le(self.claimed_subsidy);
        w.write_u64_le(self.claimed_fee);
        w.write_u32_le(out_cnt);
        for o in &self.outputs {
            w.write_u64_le(o.amount);
            w.write_bytes(&o.owner.0);
        }
        Ok(w.into_vec())
    }
}

impl TxBody {
    pub fn encode(&self) -> Result<Vec<u8>, CodecError> {
        match self {
            TxBody::Normal(b) => b.encode(),
            TxBody::Coinbase(b) => b.encode(),
        }
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, CodecError> {
        let mut r = ByteReader::new(bytes);
        let version = r.read_u16_le()?;
        if version != PROTOCOL_VERSION && version != TX_VERSION_V2 {
            return Err(CodecError::UnsupportedVersion(version));
        }
        let kind = r.read_u8()?;
        let chain_id = Hash256(r.read_array::<32>()?);
        let body = match kind {
            TX_KIND_NORMAL => {
                let in_count =
                    usize::try_from(r.read_u32_le()?).map_err(|_| CodecError::CountOutOfRange {
                        field: "inputs",
                        count: usize::MAX,
                        min: 1,
                        max: MAX_TX_ITEMS,
                    })?;
                if in_count == 0 || in_count > MAX_TX_ITEMS {
                    return Err(CodecError::CountOutOfRange {
                        field: "inputs",
                        count: in_count,
                        min: 1,
                        max: MAX_TX_ITEMS,
                    });
                }
                let needed_in = in_count.saturating_mul(OUTPOINT_ENCODED_LEN + 2);
                if r.remaining() < needed_in {
                    return Err(CodecError::UnexpectedEof {
                        needed: needed_in,
                        left: r.remaining(),
                    });
                }
                let mut inputs = Vec::with_capacity(in_count);
                for _ in 0..in_count {
                    inputs.push(TxInput {
                        outpoint: OutPoint::decode(&mut r)?,
                        auth_group_index: r.read_u16_le()?,
                    });
                }
                let out_count =
                    usize::try_from(r.read_u32_le()?).map_err(|_| CodecError::CountOutOfRange {
                        field: "outputs",
                        count: usize::MAX,
                        min: 0,
                        max: MAX_TX_ITEMS,
                    })?;
                if out_count > MAX_TX_ITEMS {
                    return Err(CodecError::CountOutOfRange {
                        field: "outputs",
                        count: out_count,
                        min: 0,
                        max: MAX_TX_ITEMS,
                    });
                }
                let needed_out = out_count.saturating_mul(8 + 48);
                if r.remaining() < needed_out {
                    return Err(CodecError::UnexpectedEof {
                        needed: needed_out,
                        left: r.remaining(),
                    });
                }
                let mut outputs = Vec::with_capacity(out_count);
                for _ in 0..out_count {
                    outputs.push(TxOutput {
                        amount: r.read_u64_le()?,
                        owner: Hash384(r.read_array::<48>()?),
                    });
                }
                let fee = r.read_u64_le()?;
                let burn = r.read_u64_le()?;
                TxBody::Normal(NormalTxBody {
                    version,
                    chain_id,
                    inputs,
                    outputs,
                    fee,
                    burn,
                })
            }
            TX_KIND_COINBASE => {
                let height = r.read_u64_le()?;
                if height == 0 {
                    return Err(CodecError::CoinbaseHeightZero);
                }
                let parent_id = Hash384(r.read_array::<48>()?);
                let extra_nonce = r.read_u64_le()?;
                let claimed_subsidy = r.read_u64_le()?;
                let claimed_fee = r.read_u64_le()?;
                let out_count = usize::try_from(r.read_u32_le()?)
                    .map_err(|_| CodecError::InvalidCoinbaseOutputs(usize::MAX))?;
                let max_outputs = if version == PROTOCOL_VERSION {
                    1usize
                } else {
                    MAX_COINBASE_OUTPUTS
                };
                if out_count > max_outputs {
                    return Err(CodecError::InvalidCoinbaseOutputs(out_count));
                }
                let needed_out = out_count.saturating_mul(8 + 48);
                if r.remaining() < needed_out {
                    return Err(CodecError::UnexpectedEof {
                        needed: needed_out,
                        left: r.remaining(),
                    });
                }
                let mut outputs = Vec::with_capacity(out_count);
                for _ in 0..out_count {
                    outputs.push(TxOutput {
                        amount: r.read_u64_le()?,
                        owner: Hash384(r.read_array::<48>()?),
                    });
                }
                TxBody::Coinbase(CoinbaseBody {
                    version,
                    chain_id,
                    height,
                    parent_id,
                    extra_nonce,
                    claimed_subsidy,
                    claimed_fee,
                    outputs,
                })
            }
            other => return Err(CodecError::InvalidTxKind(other)),
        };
        r.ensure_finished()?;
        validate_tx_body(&body)?;
        Ok(body)
    }

    pub fn is_coinbase(&self) -> bool {
        matches!(self, TxBody::Coinbase(_))
    }
}

impl TxWitness {
    pub fn empty() -> Self {
        Self {
            groups: Vec::new(),
            extended: Vec::new(),
        }
    }

    pub fn v1(groups: Vec<AuthGroupWitness>) -> Self {
        Self {
            groups,
            extended: Vec::new(),
        }
    }

    pub fn v2(extended: Vec<ExtendedAuthGroup>) -> Self {
        Self {
            groups: Vec::new(),
            extended,
        }
    }

    pub fn encode_normal(&self) -> Result<Vec<u8>, CodecError> {
        let len = tx_witness_encoded_len(self, false)?;
        let count = u16::try_from(self.groups.len()).map_err(|_| CodecError::CountOutOfRange {
            field: "auth_groups",
            count: self.groups.len(),
            min: 1,
            max: MAX_TX_ITEMS,
        })?;
        let mut w = ByteWriter::with_capacity(len);
        w.write_u16_le(count);
        for g in &self.groups {
            w.write_bytes(&g.public_key);
            w.write_bytes(&g.signature);
        }
        Ok(w.into_vec())
    }

    /// Encodes witness canonically for a specific `TxBody` (supports v1, v2, and coinbase).
    pub fn encode_for_body(&self, body: &TxBody) -> Result<Vec<u8>, CodecError> {
        let len = tx_witness_encoded_len_for_body(self, body)?;
        match body {
            TxBody::Coinbase(_) => Ok(Vec::new()),
            TxBody::Normal(nb) if nb.version == PROTOCOL_VERSION => self.encode_normal(),
            TxBody::Normal(_) => {
                let count = u16::try_from(self.extended.len()).map_err(|_| {
                    CodecError::CountOutOfRange {
                        field: "auth_groups",
                        count: self.extended.len(),
                        min: 1,
                        max: MAX_TX_ITEMS,
                    }
                })?;
                let mut w = ByteWriter::with_capacity(len);
                w.write_u16_le(count);
                for g in &self.extended {
                    g.encode(&mut w)?;
                }
                Ok(w.into_vec())
            }
        }
    }

    /// Encodes witness canonically for v1 / coinbase. Rejects v2 `extended` groups explicitly.
    pub fn encode_for(&self, is_coinbase: bool) -> Result<Vec<u8>, CodecError> {
        validate_tx_witness(self, is_coinbase)?;
        if is_coinbase {
            Ok(Vec::new())
        } else {
            self.encode_normal()
        }
    }

    pub fn decode_for_body(bytes: &[u8], body: &TxBody) -> Result<Self, CodecError> {
        match body {
            TxBody::Coinbase(_) => Self::decode_for(bytes, true),
            TxBody::Normal(nb) if nb.version == PROTOCOL_VERSION => Self::decode_for(bytes, false),
            TxBody::Normal(nb) if nb.version == TX_VERSION_V2 => {
                let mut r = ByteReader::new(bytes);
                let count = usize::from(r.read_u16_le()?);
                if count == 0 || count > MAX_TX_ITEMS {
                    return Err(CodecError::CountOutOfRange {
                        field: "auth_groups",
                        count,
                        min: 1,
                        max: MAX_TX_ITEMS,
                    });
                }
                let mut extended = Vec::with_capacity(count);
                for _ in 0..count {
                    extended.push(ExtendedAuthGroup::decode(&mut r)?);
                }
                r.ensure_finished()?;
                let wit = Self::v2(extended);
                validate_tx_witness_for_body(&wit, body)?;
                Ok(wit)
            }
            TxBody::Normal(nb) => Err(CodecError::UnsupportedVersion(nb.version)),
        }
    }

    pub fn decode_for(bytes: &[u8], is_coinbase: bool) -> Result<Self, CodecError> {
        if is_coinbase {
            if !bytes.is_empty() {
                return Err(CodecError::NonEmptyCoinbaseWitness(bytes.len()));
            }
            return Ok(Self::empty());
        }
        let mut r = ByteReader::new(bytes);
        let count = usize::from(r.read_u16_le()?);
        if count == 0 || count > MAX_TX_ITEMS {
            return Err(CodecError::CountOutOfRange {
                field: "auth_groups",
                count,
                min: 1,
                max: MAX_TX_ITEMS,
            });
        }
        let per_group = MLDSA44_PUBLIC_KEY_LEN + MLDSA44_SIGNATURE_LEN;
        let needed = count.saturating_mul(per_group);
        let left = r.remaining();
        if left != needed {
            return if left < needed {
                Err(CodecError::UnexpectedEof { needed, left })
            } else {
                Err(CodecError::TrailingBytes(left - needed))
            };
        }
        let mut groups = Vec::with_capacity(count);
        for _ in 0..count {
            groups.push(AuthGroupWitness {
                public_key: r.read_array::<MLDSA44_PUBLIC_KEY_LEN>()?,
                signature: r.read_array::<MLDSA44_SIGNATURE_LEN>()?,
            });
        }
        r.ensure_finished()?;
        let wit = Self::v1(groups);
        validate_tx_witness(&wit, false)?;
        Ok(wit)
    }
}

impl Transaction {
    pub fn encode_framed(&self) -> Result<Vec<u8>, CodecError> {
        let framed_len = validate_transaction_structure(self)?;
        let b = self.body.encode()?;
        let wit = self.witness.encode_for_body(&self.body)?;
        let mut w = ByteWriter::with_capacity(framed_len);
        w.write_frame(&b);
        w.write_frame(&wit);
        let out = w.into_vec();
        debug_assert_eq!(out.len(), framed_len);
        Ok(out)
    }

    pub fn decode_from_reader(r: &mut ByteReader<'_>) -> Result<Self, CodecError> {
        let start_rem = r.remaining();
        let body_bytes = r.read_frame(MAX_TX_FRAME_BYTES)?;
        let wit_bytes = r.read_frame(MAX_TX_FRAME_BYTES)?;
        let consumed = start_rem - r.remaining();
        if consumed > MAX_TX_FRAME_BYTES {
            return Err(CodecError::FrameTooLarge {
                len: consumed,
                max: MAX_TX_FRAME_BYTES,
            });
        }
        let body = TxBody::decode(body_bytes)?;
        let witness = TxWitness::decode_for_body(wit_bytes, &body)?;
        let tx = Self { body, witness };
        validate_transaction_structure(&tx)?;
        Ok(tx)
    }
}

impl BlockHeader {
    pub fn encode(&self) -> [u8; HEADER_ENCODED_LEN] {
        let mut w = ByteWriter::with_capacity(HEADER_ENCODED_LEN);
        w.write_u16_le(self.version);
        w.write_bytes(&self.chain_id.0);
        w.write_u64_le(self.height);
        w.write_u64_le(self.timestamp);
        w.write_bytes(&self.parent_id.0);
        w.write_bytes(&self.tx_root.0);
        w.write_bytes(&self.witness_root.0);
        w.write_bytes(&self.target.0); // 32 B big-endian!
        w.write_u64_le(self.nonce);
        let vec = w.into_vec();
        debug_assert_eq!(vec.len(), HEADER_ENCODED_LEN);
        let mut out = [0u8; HEADER_ENCODED_LEN];
        out.copy_from_slice(&vec);
        out
    }

    pub fn encode_checked(&self) -> Result<[u8; HEADER_ENCODED_LEN], CodecError> {
        validate_header_structure(self)?;
        Ok(self.encode())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, CodecError> {
        let mut r = ByteReader::new(bytes);
        let version = r.read_u16_le()?;
        if version != PROTOCOL_VERSION {
            return Err(CodecError::UnsupportedVersion(version));
        }
        let chain_id = Hash256(r.read_array::<32>()?);
        let height = r.read_u64_le()?;
        let timestamp = r.read_u64_le()?;
        let parent_id = Hash384(r.read_array::<48>()?);
        let tx_root = Hash384(r.read_array::<48>()?);
        let witness_root = Hash384(r.read_array::<48>()?);
        let target = Target256(r.read_array::<32>()?);
        let nonce = r.read_u64_le()?;
        r.ensure_finished()?;
        let h = Self {
            version,
            chain_id,
            height,
            timestamp,
            parent_id,
            tx_root,
            witness_root,
            target,
            nonce,
        };
        validate_header_structure(&h)?;
        Ok(h)
    }
}

impl Block {
    pub fn encode(&self) -> Result<Vec<u8>, CodecError> {
        let totals = validate_block_structure(self)?;
        let tx_cnt =
            u32::try_from(self.transactions.len()).map_err(|_| CodecError::CountOutOfRange {
                field: "transactions",
                count: self.transactions.len(),
                min: 0,
                max: MAX_TX_PER_BLOCK,
            })?;
        let mut w = ByteWriter::with_capacity(totals.encoded_block_bytes);
        w.write_bytes(&self.header.encode_checked()?);
        w.write_u32_le(tx_cnt);
        for tx in &self.transactions {
            w.write_bytes(&tx.encode_framed()?);
        }
        let out = w.into_vec();
        debug_assert_eq!(out.len(), totals.encoded_block_bytes);
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, CodecError> {
        if bytes.len() > MAX_BLOCK_BYTES {
            return Err(CodecError::BlockTooLarge {
                len: bytes.len(),
                max: MAX_BLOCK_BYTES,
            });
        }
        let mut r = ByteReader::new(bytes);
        let hdr_bytes = r.read_slice(HEADER_ENCODED_LEN)?;
        let header = BlockHeader::decode(hdr_bytes)?;
        let tx_count =
            usize::try_from(r.read_u32_le()?).map_err(|_| CodecError::CountOutOfRange {
                field: "transactions",
                count: usize::MAX,
                min: 0,
                max: MAX_TX_PER_BLOCK,
            })?;
        if tx_count > MAX_TX_PER_BLOCK {
            return Err(CodecError::CountOutOfRange {
                field: "transactions",
                count: tx_count,
                min: 0,
                max: MAX_TX_PER_BLOCK,
            });
        }
        // Conservative lower bound per tx: 2 frame len headers (8 B) + min coinbase (119 B) or normal (>59 B)
        if r.remaining() < tx_count.saturating_mul(8) {
            return Err(CodecError::UnexpectedEof {
                needed: tx_count.saturating_mul(8),
                left: r.remaining(),
            });
        }
        let mut transactions = Vec::with_capacity(tx_count);
        for _ in 0..tx_count {
            transactions.push(Transaction::decode_from_reader(&mut r)?);
        }
        r.ensure_finished()?;
        let blk = Self {
            header,
            transactions,
        };
        validate_block_structure(&blk)?;
        Ok(blk)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_group() -> AuthGroupWitness {
        AuthGroupWitness {
            public_key: [0x11; MLDSA44_PUBLIC_KEY_LEN],
            signature: [0x22; MLDSA44_SIGNATURE_LEN],
        }
    }

    #[test]
    fn header_exact_234_bytes_and_rejects_trailing_and_trunc() {
        let h = BlockHeader {
            version: 1,
            chain_id: Hash256(DEVNET_CHAIN_ID_BYTES),
            height: 1,
            timestamp: 0x68e77878,
            parent_id: Hash384([0x11; 48]),
            tx_root: Hash384([0x22; 48]),
            witness_root: Hash384([0x33; 48]),
            target: Target256::POW_LIMIT,
            nonce: 0x0102030405060708,
        };
        let enc = h.encode_checked().unwrap();
        assert_eq!(enc.len(), HEADER_ENCODED_LEN);
        assert_eq!(BlockHeader::decode(&enc).unwrap(), h);

        let mut trailing = enc.to_vec();
        trailing.push(0xaa);
        assert!(matches!(
            BlockHeader::decode(&trailing),
            Err(CodecError::TrailingBytes(1))
        ));
        assert!(matches!(
            BlockHeader::decode(&enc[..233]),
            Err(CodecError::UnexpectedEof { .. })
        ));
        let mut bad_ver = enc;
        bad_ver[0] = 2;
        assert!(matches!(
            BlockHeader::decode(&bad_ver),
            Err(CodecError::UnsupportedVersion(2))
        ));
    }

    #[test]
    fn outpoint_db_key_matches_ord_for_all_endian_boundaries() {
        let a = OutPoint {
            txid: Hash384([0xaa; 48]),
            output_index: 1,
        };
        let b = OutPoint {
            txid: Hash384([0xaa; 48]),
            output_index: 256,
        };
        let c = OutPoint {
            txid: Hash384([0xaa; 48]),
            output_index: u32::MAX,
        };
        assert!(a < b && b < c);
        assert!(a.to_db_key() < b.to_db_key() && b.to_db_key() < c.to_db_key());
        assert_eq!(OutPoint::from_db_key(&b.to_db_key()), b);
        assert_eq!(OutPoint::from_bytes(&c.to_bytes()), c);
    }

    #[test]
    fn coinbase_and_normal_tx_typed_wire_parity_and_boundaries() {
        let cb = CoinbaseBody {
            version: 1,
            chain_id: Hash256(DEVNET_CHAIN_ID_BYTES),
            height: 1,
            parent_id: Hash384::ZERO,
            extra_nonce: 42,
            claimed_subsidy: INITIAL_SUBSIDY,
            claimed_fee: 0,
            outputs: vec![TxOutput {
                amount: INITIAL_SUBSIDY,
                owner: Hash384([0x55; 48]),
            }],
        };
        let cb_body = TxBody::Coinbase(cb);
        assert_eq!(TxBody::decode(&cb_body.encode().unwrap()).unwrap(), cb_body);

        // Nonempty coinbase witness rejected on BOTH encode_for and decode_for (T04)
        let bad_cb_wit = TxWitness::v1(vec![dummy_group()]);
        assert!(matches!(
            bad_cb_wit.encode_for(true),
            Err(CodecError::NonEmptyCoinbaseWitness(1))
        ));
        assert!(matches!(
            TxWitness::decode_for(&[0x00, 0x00], true),
            Err(CodecError::NonEmptyCoinbaseWitness(2))
        ));

        let tx = NormalTxBody {
            version: 1,
            chain_id: Hash256(DEVNET_CHAIN_ID_BYTES),
            inputs: vec![TxInput {
                outpoint: OutPoint {
                    txid: Hash384([0xaa; 48]),
                    output_index: 0,
                },
                auth_group_index: 0,
            }],
            outputs: vec![],
            fee: 100,
            burn: 50,
        };
        assert_eq!(
            TxBody::decode(&tx.encode().unwrap()).unwrap(),
            TxBody::Normal(tx.clone())
        );

        // Zero inputs rejected on BOTH typed encode and wire decode (T03)
        let mut bad_in = tx.clone();
        bad_in.inputs.clear();
        assert!(matches!(
            bad_in.encode(),
            Err(CodecError::CountOutOfRange {
                field: "inputs",
                ..
            })
        ));

        // 129 outputs rejected on typed encode (P0-03 parity!)
        let mut bad_out = tx.clone();
        bad_out.outputs = (0..129)
            .map(|_| TxOutput {
                amount: 1,
                owner: Hash384::ZERO,
            })
            .collect();
        assert!(matches!(
            bad_out.encode(),
            Err(CodecError::CountOutOfRange {
                field: "outputs",
                count: 129,
                min: 0,
                max: 128,
            })
        ));

        // 129 inputs rejected on typed encode
        let mut bad_in_129 = tx.clone();
        bad_in_129.inputs = (0..129)
            .map(|i| TxInput {
                outpoint: OutPoint {
                    txid: Hash384([0xaa; 48]),
                    output_index: i,
                },
                auth_group_index: 0,
            })
            .collect();
        assert!(matches!(
            bad_in_129.encode(),
            Err(CodecError::CountOutOfRange {
                field: "inputs",
                count: 129,
                min: 1,
                max: 128,
            })
        ));

        // 128 outputs accepted (boundary)
        let mut ok_128 = tx.clone();
        ok_128.outputs = (0..128)
            .map(|_| TxOutput {
                amount: 1,
                owner: Hash384::ZERO,
            })
            .collect();
        let framed = Transaction {
            body: TxBody::Normal(ok_128.clone()),
            witness: TxWitness::v1(vec![dummy_group()]),
        }
        .encode_framed()
        .unwrap();
        let mut r = ByteReader::new(&framed);
        let decoded = Transaction::decode_from_reader(&mut r).unwrap();
        assert_eq!(decoded.body, TxBody::Normal(ok_128));
        assert!(r.ensure_finished().is_ok());

        // 129 auth groups rejected on typed encode
        let bad_groups = TxWitness::v1((0..129).map(|_| dummy_group()).collect());
        assert!(matches!(
            bad_groups.encode_for(false),
            Err(CodecError::CountOutOfRange {
                field: "auth_groups",
                count: 129,
                min: 1,
                max: 128,
            })
        ));

        // Deterministic fuzz-seed non-panic sanity check on random/adversarial inputs
        let seeds: &[&[u8]] = &[
            &[],
            &[0x01],
            &[0x01, 0x00, 0x00],
            &[0xff; 234],
            &[0x01, 0x00, 0xff, 0xff, 0xff, 0xff],
        ];
        for s in seeds {
            let _ = BlockHeader::decode(s);
            let _ = TxBody::decode(s);
            let _ = TxWitness::decode_for(s, false);
            let _ = TxWitness::decode_for(s, true);
            let _ = Block::decode(s);
        }
    }

    #[test]
    fn coinbase_v2_multi_output_wire_parity_and_bounds() {
        let make_outs = |n: usize| -> Vec<TxOutput> {
            (0..n)
                .map(|i| TxOutput {
                    amount: (i as u64) + 1,
                    owner: Hash384([(i as u8).wrapping_add(1); 48]),
                })
                .collect()
        };
        let raw_cb = |version: u16, outs: &[TxOutput]| -> Vec<u8> {
            let mut w = ByteWriter::new();
            w.write_u16_le(version);
            w.write_u8(TX_KIND_COINBASE);
            w.write_bytes(&DEVNET_CHAIN_ID_BYTES);
            w.write_u64_le(1);
            w.write_bytes(&Hash384::ZERO.0);
            w.write_u64_le(7);
            w.write_u64_le(INITIAL_SUBSIDY);
            w.write_u64_le(0);
            w.write_u32_le(outs.len() as u32);
            for o in outs {
                w.write_u64_le(o.amount);
                w.write_bytes(&o.owner.0);
            }
            w.into_vec()
        };

        // v1 with 0 and 1 output roundtrips identically
        for n in [0usize, 1usize] {
            let cb = CoinbaseBody {
                version: PROTOCOL_VERSION,
                chain_id: Hash256(DEVNET_CHAIN_ID_BYTES),
                height: 1,
                parent_id: Hash384::ZERO,
                extra_nonce: 7,
                claimed_subsidy: INITIAL_SUBSIDY,
                claimed_fee: 0,
                outputs: make_outs(n),
            };
            let enc = cb.encode().unwrap();
            assert_eq!(enc, raw_cb(PROTOCOL_VERSION, &cb.outputs));
            assert_eq!(TxBody::decode(&enc).unwrap(), TxBody::Coinbase(cb));
        }

        // v1 with 2 outputs rejected on BOTH typed encode and wire decode
        let v1_two_outs = make_outs(2);
        let v1_bad = CoinbaseBody {
            version: PROTOCOL_VERSION,
            chain_id: Hash256(DEVNET_CHAIN_ID_BYTES),
            height: 1,
            parent_id: Hash384::ZERO,
            extra_nonce: 7,
            claimed_subsidy: INITIAL_SUBSIDY,
            claimed_fee: 0,
            outputs: v1_two_outs.clone(),
        };
        assert_eq!(
            v1_bad.encode(),
            Err(CodecError::InvalidCoinbaseOutputs(2))
        );
        assert_eq!(
            TxBody::decode(&raw_cb(PROTOCOL_VERSION, &v1_two_outs)),
            Err(CodecError::InvalidCoinbaseOutputs(2))
        );

        // v2 with 0, 1, 3, and MAX_COINBASE_OUTPUTS (256) outputs roundtrips
        for n in [0usize, 1usize, 3usize, MAX_COINBASE_OUTPUTS] {
            let cb = CoinbaseBody {
                version: TX_VERSION_V2,
                chain_id: Hash256(DEVNET_CHAIN_ID_BYTES),
                height: 1,
                parent_id: Hash384::ZERO,
                extra_nonce: 7,
                claimed_subsidy: INITIAL_SUBSIDY,
                claimed_fee: 0,
                outputs: make_outs(n),
            };
            let enc = cb.encode().unwrap();
            assert_eq!(enc, raw_cb(TX_VERSION_V2, &cb.outputs));
            assert_eq!(TxBody::decode(&enc).unwrap(), TxBody::Coinbase(cb));
        }

        // v2 with MAX_COINBASE_OUTPUTS + 1 (257) outputs rejected on BOTH encode and decode
        let v2_overflow_outs = make_outs(MAX_COINBASE_OUTPUTS + 1);
        let v2_bad = CoinbaseBody {
            version: TX_VERSION_V2,
            chain_id: Hash256(DEVNET_CHAIN_ID_BYTES),
            height: 1,
            parent_id: Hash384::ZERO,
            extra_nonce: 7,
            claimed_subsidy: INITIAL_SUBSIDY,
            claimed_fee: 0,
            outputs: v2_overflow_outs.clone(),
        };
        assert_eq!(
            v2_bad.encode(),
            Err(CodecError::InvalidCoinbaseOutputs(MAX_COINBASE_OUTPUTS + 1))
        );
        assert_eq!(
            TxBody::decode(&raw_cb(TX_VERSION_V2, &v2_overflow_outs)),
            Err(CodecError::InvalidCoinbaseOutputs(MAX_COINBASE_OUTPUTS + 1))
        );
    }

    #[test]
    fn v2_extended_auth_groups_roundtrip_and_negative_guards() {
        let mk_body = |version: u16| TxBody::Normal(NormalTxBody {
            version,
            chain_id: Hash256(DEVNET_CHAIN_ID_BYTES),
            inputs: vec![TxInput {
                outpoint: OutPoint {
                    txid: Hash384([0xab; 48]),
                    output_index: 0,
                },
                auth_group_index: 0,
            }],
            outputs: vec![TxOutput {
                amount: 1000,
                owner: Hash384([0xcd; 48]),
            }],
            fee: 10,
            burn: 0,
        });
        let b2 = mk_body(TX_VERSION_V2);
        let m1 = Hash384([0x01; 48]);
        let m2 = Hash384([0x02; 48]);
        let m3 = Hash384([0x03; 48]);
        let pk = [0x11u8; MLDSA44_PUBLIC_KEY_LEN];
        let sig = [0x22u8; MLDSA44_SIGNATURE_LEN];

        let variants = vec![
            ExtendedAuthGroup::SingleSig {
                public_key: pk,
                signature: sig,
            },
            ExtendedAuthGroup::Timelock {
                lock_mode: LOCK_MODE_ABSOLUTE_HEIGHT,
                lock_blocks: 500,
                public_key: pk,
                signature: sig,
            },
            ExtendedAuthGroup::Multisig {
                threshold: 2,
                member_owners: vec![m1, m2, m3],
                signatures: vec![
                    MultisigSigEntry {
                        signer_index: 0,
                        public_key: pk,
                        signature: sig,
                    },
                    MultisigSigEntry {
                        signer_index: 2,
                        public_key: pk,
                        signature: sig,
                    },
                ],
            },
            ExtendedAuthGroup::HtlcClaim {
                hash_alg: HASHLOCK_ALG_SHA256,
                lock_mode: LOCK_MODE_RELATIVE_HEIGHT,
                refund_lock_blocks: 20,
                preimage: [0x55; 32],
                refund_owner: m2,
                public_key: pk,
                signature: sig,
            },
            ExtendedAuthGroup::HtlcRefund {
                hash_alg: HASHLOCK_ALG_SHA3_256,
                lock_mode: LOCK_MODE_ABSOLUTE_HEIGHT,
                refund_lock_blocks: 900,
                hashlock: Hash256([0x66; 32]),
                recipient_owner: m1,
                public_key: pk,
                signature: sig,
            },
            ExtendedAuthGroup::RevocableRevoke {
                csv_delay_blocks: 144,
                local_owner: m2,
                public_key: pk,
                signature: sig,
            },
            ExtendedAuthGroup::RevocableDelayed {
                csv_delay_blocks: 144,
                revocation_owner: m1,
                public_key: pk,
                signature: sig,
            },
        ];

        for v in variants {
            let tx = Transaction {
                body: b2.clone(),
                witness: TxWitness::v2(vec![v.clone()]),
            };
            let enc = tx.encode_framed().unwrap();
            let mut r = ByteReader::new(&enc);
            let dec = Transaction::decode_from_reader(&mut r).unwrap();
            assert_eq!(dec, tx);
            assert!(r.ensure_finished().is_ok());
        }

        // Version/witness mismatch rejected
        let v1_with_ext = Transaction {
            body: mk_body(PROTOCOL_VERSION),
            witness: TxWitness::v2(vec![ExtendedAuthGroup::SingleSig {
                public_key: pk,
                signature: sig,
            }]),
        };
        assert!(matches!(
            v1_with_ext.encode_framed(),
            Err(CodecError::VersionWitnessMismatch)
        ));
        let v2_with_v1 = Transaction {
            body: b2.clone(),
            witness: TxWitness::v1(vec![dummy_group()]),
        };
        assert!(matches!(
            v2_with_v1.encode_framed(),
            Err(CodecError::VersionWitnessMismatch)
        ));

        // Negative multisig & zero lock guards
        assert!(matches!(
            validate_extended_auth_group(&ExtendedAuthGroup::Timelock {
                lock_mode: LOCK_MODE_ABSOLUTE_HEIGHT,
                lock_blocks: 0,
                public_key: pk,
                signature: sig,
            }),
            Err(CodecError::ZeroLockHeight)
        ));
        assert!(matches!(
            validate_extended_auth_group(&ExtendedAuthGroup::Multisig {
                threshold: 2,
                member_owners: vec![m2, m1],
                signatures: vec![
                    MultisigSigEntry { signer_index: 0, public_key: pk, signature: sig },
                    MultisigSigEntry { signer_index: 1, public_key: pk, signature: sig },
                ],
            }),
            Err(CodecError::UnsortedMultisigMembers)
        ));
        assert!(matches!(
            validate_extended_auth_group(&ExtendedAuthGroup::Multisig {
                threshold: 2,
                member_owners: vec![m1, m2],
                signatures: vec![
                    MultisigSigEntry { signer_index: 0, public_key: pk, signature: sig },
                    MultisigSigEntry { signer_index: 0, public_key: pk, signature: sig },
                ],
            }),
            Err(CodecError::InvalidMultisigSignerOrder)
        ));
        assert!(matches!(
            validate_extended_auth_group(&ExtendedAuthGroup::HtlcClaim {
                hash_alg: 99,
                lock_mode: 0,
                refund_lock_blocks: 10,
                preimage: [0; 32],
                refund_owner: m1,
                public_key: pk,
                signature: sig,
            }),
            Err(CodecError::InvalidHashlockAlg(99))
        ));
    }
}
