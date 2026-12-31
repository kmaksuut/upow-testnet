//! FIPS 204 ML-DSA-87 wrapper for post-quantum peer authentication (PQ01/PQ02),
//! release manifest signing/verification (PQ03), and crypto-agility authorization (PQ05).
//!
//! Deliberately separate from consensus/wallet ML-DSA-44 (`mldsa.rs`).
//! Key IDs (`sha3_256(b"UPOW-KEY-ID-v1" || pk)`) are distinct from algorithm/profile IDs.

use crate::sha3_256;
use fips204::ml_dsa_87;
use fips204::traits::{KeyGen, SerDes, Signer, Verifier};
use thiserror::Error;
use upow_primitives::Hash256;
use zeroize::Zeroizing;

pub const MLDSA87_PUBLIC_KEY_LEN: usize = ml_dsa_87::PK_LEN; // 2592
pub const MLDSA87_SECRET_KEY_LEN: usize = ml_dsa_87::SK_LEN; // 4896
pub const MLDSA87_SIGNATURE_LEN: usize = ml_dsa_87::SIG_LEN; // 4627

const KEY_ID_DOMAIN: &[u8] = b"UPOW-KEY-ID-v1";

#[derive(Debug, Error)]
pub enum MlDsa87Error {
    #[error("ML-DSA-87 key generation failed")]
    KeyGenFailed,
    #[error("ML-DSA-87 signing failed")]
    SignFailed,
    #[error("invalid ML-DSA-87 public key length: expected {MLDSA87_PUBLIC_KEY_LEN}, got {0}")]
    InvalidPublicKeyLength(usize),
    #[error("invalid ML-DSA-87 secret key length: expected {MLDSA87_SECRET_KEY_LEN}, got {0}")]
    InvalidSecretKeyLength(usize),
    #[error("invalid ML-DSA-87 signature length: expected {MLDSA87_SIGNATURE_LEN}, got {0}")]
    InvalidSignatureLength(usize),
    #[error("invalid ML-DSA-87 public key encoding")]
    InvalidPublicKeyEncoding,
    #[error("invalid ML-DSA-87 secret key encoding")]
    InvalidSecretKeyEncoding,
    #[error("ML-DSA-87 context exceeds 255 bytes")]
    ContextTooLong,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MlDsa87PublicKey(pub Vec<u8>);

impl MlDsa87PublicKey {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, MlDsa87Error> {
        if bytes.len() != MLDSA87_PUBLIC_KEY_LEN {
            return Err(MlDsa87Error::InvalidPublicKeyLength(bytes.len()));
        }
        let mut arr = [0u8; MLDSA87_PUBLIC_KEY_LEN];
        arr.copy_from_slice(bytes);
        ml_dsa_87::PublicKey::try_from_bytes(arr)
            .map_err(|_| MlDsa87Error::InvalidPublicKeyEncoding)?;
        Ok(Self(bytes.to_vec()))
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Stable, domain-separated 32-byte key identifier distinct from algorithm/profile IDs.
    pub fn key_id(&self) -> Hash256 {
        let mut buf = Vec::with_capacity(KEY_ID_DOMAIN.len() + self.0.len());
        buf.extend_from_slice(KEY_ID_DOMAIN);
        buf.extend_from_slice(&self.0);
        sha3_256(&buf)
    }

    pub fn key_id_hex(&self) -> String {
        self.key_id().to_hex()
    }

    pub fn verify_with_ctx(&self, message: &[u8], sig: &MlDsa87Signature, ctx: &[u8]) -> bool {
        if ctx.len() > 255 || self.0.len() != MLDSA87_PUBLIC_KEY_LEN || sig.0.len() != MLDSA87_SIGNATURE_LEN {
            return false;
        }
        let mut pk_arr = [0u8; MLDSA87_PUBLIC_KEY_LEN];
        pk_arr.copy_from_slice(&self.0);
        let Ok(pk) = ml_dsa_87::PublicKey::try_from_bytes(pk_arr) else {
            return false;
        };
        let mut sig_arr = [0u8; MLDSA87_SIGNATURE_LEN];
        sig_arr.copy_from_slice(&sig.0);
        pk.verify(message, &sig_arr, ctx)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MlDsa87Signature(pub Vec<u8>);

impl MlDsa87Signature {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, MlDsa87Error> {
        if bytes.len() != MLDSA87_SIGNATURE_LEN {
            return Err(MlDsa87Error::InvalidSignatureLength(bytes.len()));
        }
        Ok(Self(bytes.to_vec()))
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

pub struct MlDsa87KeyPair {
    pub pk: MlDsa87PublicKey,
    sk_bytes: Zeroizing<Vec<u8>>,
}

impl MlDsa87KeyPair {
    pub fn generate() -> Result<Self, MlDsa87Error> {
        let (pk, sk) = ml_dsa_87::KG::try_keygen().map_err(|_| MlDsa87Error::KeyGenFailed)?;
        Ok(Self {
            pk: MlDsa87PublicKey(pk.into_bytes().to_vec()),
            sk_bytes: Zeroizing::new(sk.into_bytes().to_vec()),
        })
    }

    pub fn from_raw_parts(pk_bytes: &[u8], sk_bytes: &[u8]) -> Result<Self, MlDsa87Error> {
        let pk = MlDsa87PublicKey::from_bytes(pk_bytes)?;
        if sk_bytes.len() != MLDSA87_SECRET_KEY_LEN {
            return Err(MlDsa87Error::InvalidSecretKeyLength(sk_bytes.len()));
        }
        let mut sk_arr = [0u8; MLDSA87_SECRET_KEY_LEN];
        sk_arr.copy_from_slice(sk_bytes);
        let sk = ml_dsa_87::PrivateKey::try_from_bytes(sk_arr)
            .map_err(|_| MlDsa87Error::InvalidSecretKeyEncoding)?;
        let msg = b"UPOW-MLDSA87-PAIR-CHECK-v1";
        let sig_arr = sk.try_sign(msg, b"upow-keycheck").map_err(|_| MlDsa87Error::SignFailed)?;
        let sig = MlDsa87Signature(sig_arr.to_vec());
        if !pk.verify_with_ctx(msg, &sig, b"upow-keycheck") {
            return Err(MlDsa87Error::InvalidSecretKeyEncoding);
        }
        Ok(Self {
            pk,
            sk_bytes: Zeroizing::new(sk_bytes.to_vec()),
        })
    }

    pub fn export_secret_bytes(&self) -> Zeroizing<Vec<u8>> {
        self.sk_bytes.clone()
    }

    pub fn sign_with_ctx(&self, message: &[u8], ctx: &[u8]) -> Result<MlDsa87Signature, MlDsa87Error> {
        if ctx.len() > 255 {
            return Err(MlDsa87Error::ContextTooLong);
        }
        let mut sk_arr = [0u8; MLDSA87_SECRET_KEY_LEN];
        sk_arr.copy_from_slice(&self.sk_bytes);
        let sk = ml_dsa_87::PrivateKey::try_from_bytes(sk_arr)
            .map_err(|_| MlDsa87Error::InvalidSecretKeyEncoding)?;
        let sig = sk.try_sign(message, ctx).map_err(|_| MlDsa87Error::SignFailed)?;
        Ok(MlDsa87Signature(sig.to_vec()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mldsa87_sign_verify_context_and_tamper() {
        let kp = MlDsa87KeyPair::generate().unwrap();
        assert_eq!(kp.pk.as_bytes().len(), 2592);
        let sig = kp.sign_with_ctx(b"manifest-bytes", b"UPOW-RELEASE-MANIFEST-v1").unwrap();
        assert_eq!(sig.as_bytes().len(), 4627);
        assert!(kp.pk.verify_with_ctx(b"manifest-bytes", &sig, b"UPOW-RELEASE-MANIFEST-v1"));
        assert!(!kp.pk.verify_with_ctx(b"manifest-bytes", &sig, b"OTHER-CONTEXT"));
        let mut bad = sig.0.clone();
        bad[10] ^= 0x55;
        assert!(!kp.pk.verify_with_ctx(b"manifest-bytes", &MlDsa87Signature(bad), b"UPOW-RELEASE-MANIFEST-v1"));
        let restored = MlDsa87KeyPair::from_raw_parts(kp.pk.as_bytes(), &kp.export_secret_bytes()).unwrap();
        assert_eq!(restored.pk.key_id(), kp.pk.key_id());
    }
}
