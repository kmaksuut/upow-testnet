//! Pure FIPS 204 `ML-DSA-44` wrapper (empty context, raw 1312 B pk / 2420 B sig).

use fips204::ml_dsa_44;
use fips204::traits::{SerDes, Signer, Verifier};
use thiserror::Error;
use upow_primitives::{MLDSA44_PUBLIC_KEY_LEN, MLDSA44_SIGNATURE_LEN};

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

#[cfg(test)]
mod tests {
    use super::*;

    fn extract_json_str(block: &str, key: &str) -> String {
        let needle = format!("\"{key}\": \"");
        let start = block.find(&needle).unwrap() + needle.len();
        let end = start + block[start..].find('"').unwrap();
        block[start..end].to_string()
    }

    #[test]
    fn mldsa44_pure_sign_verify_and_mutations() {
        let kp1 = MlDsa44KeyPair::generate().unwrap();
        let kp2 = MlDsa44KeyPair::generate().unwrap();
        let msg = b"upow-phase8-mldsa44-pure-message-test-48-bytes!!";
        let sig = kp1.sign_pure(msg).unwrap();
        assert_eq!(kp1.pk.0.len(), 1312);
        assert_eq!(sig.0.len(), 2420);
        assert!(kp1.pk.verify_pure(msg, &sig));
        assert!(!kp1.pk.verify_pure(b"tampered", &sig));
        assert!(!kp2.pk.verify_pure(msg, &sig));
        assert!(!kp1.pk.verify_pure_with_ctx(msg, &sig, b"non-empty"));
        let mut bad_sig = sig;
        bad_sig.0[0] ^= 0x01;
        assert!(!kp1.pk.verify_pure(msg, &bad_sig));
    }

    #[test]
    fn openssl_generated_mldsa44_verifies_in_rust() {
        let json = include_str!("../../../vectors/cross_lib_mldsa44_vectors.json");
        let sec_start = json.find("\"openssl_to_rust\"").unwrap();
        let sec = &json[sec_start..];
        let pk_hex = extract_json_str(sec, "pk_hex");
        let msg_hex = extract_json_str(sec, "msg_hex");
        let sig_hex = extract_json_str(sec, "sig_hex");

        let pk_bytes: [u8; MLDSA44_PUBLIC_KEY_LEN] =
            hex::decode(pk_hex).unwrap().try_into().unwrap();
        let msg = hex::decode(msg_hex).unwrap();
        let sig_bytes: [u8; MLDSA44_SIGNATURE_LEN] =
            hex::decode(sig_hex).unwrap().try_into().unwrap();

        let pk = MlDsa44PublicKey::from_raw(pk_bytes).unwrap();
        let sig = MlDsa44Signature(sig_bytes);
        assert!(pk.verify_pure(&msg, &sig));
        let mut bad_msg = msg.clone();
        bad_msg[0] ^= 0x01;
        assert!(!pk.verify_pure(&bad_msg, &sig));
        let mut bad_sig = sig.clone();
        bad_sig.0[10] ^= 0x01;
        assert!(!pk.verify_pure(&msg, &bad_sig));
        assert!(!pk.verify_pure_with_ctx(&msg, &sig, b"ctx"));
    }

    #[test]
    #[allow(deprecated)]
    fn fips204_acvp_mldsa44_subset_verify() {
        let json = include_str!("../../../vectors/fips204_acvp_mldsa44_subset.json");
        let mut checked = 0usize;
        for chunk in json.split("\"tcId\":").skip(1) {
            let passed = chunk.contains("\"testPassed\": true");
            let pk_hex = extract_json_str(chunk, "pk");
            let msg_hex = extract_json_str(chunk, "message");
            let sig_hex = extract_json_str(chunk, "signature");
            let pk_bytes: [u8; MLDSA44_PUBLIC_KEY_LEN] =
                hex::decode(pk_hex).unwrap().try_into().unwrap();
            let msg = hex::decode(msg_hex).unwrap();
            let sig_bytes: [u8; MLDSA44_SIGNATURE_LEN] =
                hex::decode(sig_hex).unwrap().try_into().unwrap();
            let pk = ml_dsa_44::PublicKey::try_from_bytes(pk_bytes).unwrap();
            let got = pk.verify_internal(&msg, &sig_bytes);
            assert_eq!(got, passed, "ACVP case mismatch");
            checked += 1;
        }
        assert_eq!(checked, 8);
    }

    #[test]
    #[ignore = "helper to emit Rust-generated ML-DSA-44 raw vector for OpenSSL interop"]
    fn emit_rust_mldsa44_vector() {
        let kp = MlDsa44KeyPair::generate().unwrap();
        let msg = b"upow-phase8.3-cross-lib-rust-to-openssl-mldsa44-pure-msg";
        let sig = kp.sign_pure(msg).unwrap();
        println!(
            "{{\"pk_hex\":\"{}\",\"msg_hex\":\"{}\",\"sig_hex\":\"{}\"}}",
            hex::encode(kp.pk.0),
            hex::encode(msg),
            hex::encode(sig.0)
        );
    }
}
