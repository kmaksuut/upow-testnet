//! Pure FIPS 204 `ML-DSA-44` wrapper (empty context, raw 1312 B pk / 2420 B sig).

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};

use fips204::ml_dsa_44;
use fips204::traits::{SerDes, Signer, Verifier};
use thiserror::Error;
use upow_primitives::{MLDSA44_PUBLIC_KEY_LEN, MLDSA44_SIGNATURE_LEN};

const SIG_CACHE_CAPACITY: usize = 16_384;

/// Context-independent ML-DSA-44 verification cache keyed strictly by
/// `(SHA3-256(domain_tag || pk || sig || msg))` using SHA3-384 collision-resistant digest
/// with full domain/version/chain/witness binding supplied by caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SigCacheKey([u8; 48]);

impl SigCacheKey {
    pub fn compute(domain_ctx: &[u8], pk_bytes: &[u8], message: &[u8], sig_bytes: &[u8]) -> Self {
        use sha3::{Digest, Sha3_384};
        let mut h = Sha3_384::new();
        h.update(b"UPOW-SIGCACHE-v1");
        h.update((domain_ctx.len() as u64).to_le_bytes());
        h.update(domain_ctx);
        h.update((pk_bytes.len() as u64).to_le_bytes());
        h.update(pk_bytes);
        h.update((message.len() as u64).to_le_bytes());
        h.update(message);
        h.update((sig_bytes.len() as u64).to_le_bytes());
        h.update(sig_bytes);
        let out = h.finalize();
        let mut b = [0u8; 48];
        b.copy_from_slice(&out);
        Self(b)
    }
}

struct BoundedSigCache {
    entries: HashMap<SigCacheKey, ()>,
    order: VecDeque<SigCacheKey>,
    capacity: usize,
}

impl BoundedSigCache {
    fn new(capacity: usize) -> Self {
        Self {
            entries: HashMap::with_capacity(capacity.min(4096)),
            order: VecDeque::with_capacity(capacity.min(4096)),
            capacity,
        }
    }

    fn contains(&self, key: &SigCacheKey) -> bool {
        self.entries.contains_key(key)
    }

    fn insert_valid(&mut self, key: SigCacheKey) {
        if self.entries.contains_key(&key) {
            return;
        }
        while self.order.len() >= self.capacity {
            if let Some(old) = self.order.pop_front() {
                self.entries.remove(&old);
            }
        }
        self.entries.insert(key, ());
        self.order.push_back(key);
    }
}

fn global_sig_cache() -> &'static Mutex<BoundedSigCache> {
    static CACHE: OnceLock<Mutex<BoundedSigCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(BoundedSigCache::new(SIG_CACHE_CAPACITY)))
}

/// Only valid context-independent signatures are ever inserted into the bounded cache.
/// A cache miss or lock failure always falls through to full FIPS-204 verification.
pub fn verify_mldsa44_cached(
    domain_ctx: &[u8],
    pk: &MlDsa44PublicKey,
    message: &[u8],
    sig: &MlDsa44Signature,
) -> bool {
    let key = SigCacheKey::compute(domain_ctx, &pk.0, message, &sig.0);
    if let Ok(cache) = global_sig_cache().lock() {
        if cache.contains(&key) {
            return true;
        }
    }
    if !pk.verify_pure(message, sig) {
        return false;
    }
    if let Ok(mut cache) = global_sig_cache().lock() {
        cache.insert_valid(key);
    }
    true
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum CryptoError {
    #[error("ML-DSA-44 key generation failed")]
    KeyGenFailed,
    #[error("ML-DSA-44 signing failed")]
    SignFailed,
    #[error("invalid ML-DSA-44 public key bytes")]
    InvalidPublicKey,
    #[error("invalid ML-DSA-44 signature bytes")]
    InvalidSignature,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MlDsa44PublicKey(pub [u8; MLDSA44_PUBLIC_KEY_LEN]);

impl MlDsa44PublicKey {
    pub fn from_raw(bytes: [u8; MLDSA44_PUBLIC_KEY_LEN]) -> Result<Self, CryptoError> {
        // Validate canonical deserialization per FIPS 204
        ml_dsa_44::PublicKey::try_from_bytes(bytes).map_err(|_| CryptoError::InvalidPublicKey)?;
        Ok(Self(bytes))
    }

    pub fn verify_pure(&self, message: &[u8], sig: &MlDsa44Signature) -> bool {
        let Ok(pk) = ml_dsa_44::PublicKey::try_from_bytes(self.0) else {
            return false;
        };
        pk.verify(message, &sig.0, &[])
    }

    pub fn verify_pure_with_ctx(&self, message: &[u8], sig: &MlDsa44Signature, ctx: &[u8]) -> bool {
        let Ok(pk) = ml_dsa_44::PublicKey::try_from_bytes(self.0) else {
            return false;
        };
        pk.verify(message, &sig.0, ctx)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MlDsa44Signature(pub [u8; MLDSA44_SIGNATURE_LEN]);

pub struct MlDsa44KeyPair {
    pub pk: MlDsa44PublicKey,
    sk_bytes: zeroize::Zeroizing<[u8; ml_dsa_44::SK_LEN]>,
}

impl MlDsa44KeyPair {
    pub const SECRET_KEY_LEN: usize = ml_dsa_44::SK_LEN;

    pub fn generate() -> Result<Self, CryptoError> {
        let (pk, sk) = ml_dsa_44::try_keygen().map_err(|_| CryptoError::KeyGenFailed)?;
        Ok(Self {
            pk: MlDsa44PublicKey(pk.into_bytes()),
            sk_bytes: zeroize::Zeroizing::new(sk.into_bytes()),
        })
    }

    /// Exports the raw secret key wrapped in `Zeroizing` for encrypted local keystore storage.
    pub fn export_secret_bytes(&self) -> zeroize::Zeroizing<[u8; Self::SECRET_KEY_LEN]> {
        zeroize::Zeroizing::new(*self.sk_bytes)
    }

    /// Reconstructs a keypair from raw `(pk, sk)` bytes and verifies they form a valid signing pair.
    pub fn from_raw_parts(
        pk_bytes: [u8; MLDSA44_PUBLIC_KEY_LEN],
        sk_bytes: [u8; Self::SECRET_KEY_LEN],
    ) -> Result<Self, CryptoError> {
        let pk = MlDsa44PublicKey::from_raw(pk_bytes)?;
        let sk_z = zeroize::Zeroizing::new(sk_bytes);
        let sk = ml_dsa_44::PrivateKey::try_from_bytes(*sk_z)
            .map_err(|_| CryptoError::InvalidSignature)?;
        // Verify public/private key correspondence via a self-check signature.
        const CHECK_TAG: &[u8] = b"UPOW-KEYPAIR-CHECK-v1";
        let sig = sk
            .try_sign(CHECK_TAG, &[])
            .map_err(|_| CryptoError::SignFailed)?;
        if !pk.verify_pure(CHECK_TAG, &MlDsa44Signature(sig)) {
            return Err(CryptoError::InvalidPublicKey);
        }
        Ok(Self { pk, sk_bytes: sk_z })
    }

    pub fn sign_pure(&self, message: &[u8]) -> Result<MlDsa44Signature, CryptoError> {
        let sk = ml_dsa_44::PrivateKey::try_from_bytes(*self.sk_bytes)
            .map_err(|_| CryptoError::SignFailed)?;
        let sig = sk
            .try_sign(message, &[])
            .map_err(|_| CryptoError::SignFailed)?;
        Ok(MlDsa44Signature(sig))
    }

    pub fn owner(&self) -> upow_primitives::Hash384 {
        crate::owner_commitment(&self.pk.0)
    }
}
