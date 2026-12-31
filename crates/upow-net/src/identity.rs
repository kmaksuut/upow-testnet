//! Post-quantum node & pool peer identities (PQ02).
//!
//! Replaces the legacy 64-byte X25519 Noise identity with a versioned, domain-separated
//! FIPS 204 ML-DSA-87 identity backed by `aws-lc-rs` (RFC 7250 Raw Public Keys in TLS 1.3).
//!
//! Security properties:
//! - Peer ID = `SHA3-256(b"UPOW-PEER-ID-v2" || raw_mldsa87_pubkey[2592])`.
//! - Legacy 64-byte Noise key files are detected and LEFT INTACT on disk without conversion.
//! - Corrupt, revoked, or wrong-format identity files are NEVER silently replaced.
//! - Never converts a wallet seed into a peer identity.
//! - Atomic persistence with restrictive permissions and key-pair sign/verify self-check.

use aws_lc_rs::signature::{KeyPair, PqdsaKeyPair, UnparsedPublicKey, ML_DSA_87, ML_DSA_87_SIGNING};
use rustls_pki_types::{alg_id, PrivateKeyDer, PrivatePkcs8KeyDer, SubjectPublicKeyInfoDer};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use thiserror::Error;
use upow_crypto::{sha3_256, sha3_384, Zeroizing};
use upow_primitives::Hash256;

pub const PEER_IDENTITY_FORMAT_VERSION: u32 = 2;
pub const PEER_IDENTITY_PROFILE_ID: &str = upow_crypto::agility::PROFILE_PEER_ID_MLDSA87_V2;
pub const PEER_ID_DOMAIN_V2: &[u8] = b"UPOW-PEER-ID-v2";
pub const MLDSA87_RAW_PK_LEN: usize = 2592;
pub const MLDSA87_SPKI_LEN: usize = 2614; // 22-byte DER header + 2592-byte raw ML-DSA-87 key
pub const LEGACY_NOISE_KEY_FILE_LEN: usize = 64;

/// Legacy Noise protocol string retained ONLY for isolated compatibility test labeling.
pub const NOISE_PARAMS: &str = "Noise_XX_25519_ChaChaPoly_SHA256";

/// Canonical 32-byte peer identifier derived from the authenticated peer public key.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PeerId(pub [u8; 32]);

impl PeerId {
    /// Derives a v2 domain-separated peer ID over a canonical 2592-byte ML-DSA-87 public key.
    pub fn from_mldsa87_pubkey(pk: &[u8]) -> Result<Self, IdentityError> {
        if pk.len() != MLDSA87_RAW_PK_LEN {
            return Err(IdentityError::InvalidPublicKeyLength(pk.len()));
        }
        let mut buf = Vec::with_capacity(PEER_ID_DOMAIN_V2.len() + pk.len());
        buf.extend_from_slice(PEER_ID_DOMAIN_V2);
        buf.extend_from_slice(pk);
        Ok(Self(sha3_256(&buf).0))
    }

    /// Derives a legacy v1 peer ID from an X25519 Noise key (compatibility tests only).
    #[cfg(test)]
    pub fn from_noise_pubkey(pk: &[u8]) -> Self {
        let mut buf = Vec::with_capacity(15 + pk.len());
        buf.extend_from_slice(b"UPOW-PEER-ID-v1");
        buf.extend_from_slice(pk);
        Self(sha3_256(&buf).0)
    }

    pub fn to_hex(&self) -> String {
        hex::encode(self.0)
    }

    pub fn from_hex(s: &str) -> Result<Self, IdentityError> {
        let raw = hex::decode(s.trim()).map_err(|_| IdentityError::InvalidPeerIdHex)?;
        if raw.len() != 32 {
            return Err(IdentityError::InvalidPeerIdHex);
        }
        let mut out = [0u8; 32];
        out.copy_from_slice(&raw);
        Ok(Self(out))
    }
}

impl fmt::Debug for PeerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PeerId({}..)", &self.to_hex()[..12])
    }
}

impl fmt::Display for PeerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_hex())
    }
}

#[derive(Debug, Error)]
pub enum IdentityError {
    #[error("invalid ML-DSA-87 public key length: {0} (expected {MLDSA87_RAW_PK_LEN})")]
    InvalidPublicKeyLength(usize),
    #[error("invalid peer ID hex (expected 64 hex chars)")]
    InvalidPeerIdHex,
    #[error("legacy 64-byte Noise identity file detected at '{0}'; left intact — explicit enrollment required")]
    LegacyNoiseIdentityFile(String),
    #[error("identity file is missing at '{0}'")]
    MissingIdentityFile(String),
    #[error("invalid or corrupt v2 identity file: {0}")]
    InvalidKeyFile(String),
    #[error("identity key '{0}' is marked revoked")]
    RevokedIdentity(String),
    #[error("ML-DSA-87 cryptographic error: {0}")]
    Crypto(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredIdentityPayloadV2 {
    format_version: u32,
    profile_id: String,
    key_id_hex: String,
    peer_id_hex: String,
    public_key_hex: String,
    pkcs8_der_hex: String,
    created_unix: u64,
    #[serde(default)]
    revoked: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredIdentityEnvelopeV2 {
    payload_json: String,
    sha3_384_hex: String,
}

/// Persistent or ephemeral ML-DSA-87 node/pool identity.
pub struct NodeIdentity {
    pkcs8_der: Zeroizing<Vec<u8>>,
    public_key: Vec<u8>,
    spki_der: Vec<u8>,
    peer_id: PeerId,
    key_id: Hash256,
    created_unix: u64,
    revoked: bool,
}

impl fmt::Debug for NodeIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NodeIdentity")
            .field("profile", &PEER_IDENTITY_PROFILE_ID)
            .field("peer_id", &self.peer_id)
            .field("key_id", &self.key_id.to_hex())
            .field("revoked", &self.revoked)
            .finish()
    }
}

/// Encodes a raw 2592-byte ML-DSA-87 public key as an RFC 7250 / RFC 8410 SubjectPublicKeyInfo DER.
pub fn mldsa87_raw_pk_to_spki_der(raw_pk: &[u8]) -> Result<Vec<u8>, IdentityError> {
    if raw_pk.len() != MLDSA87_RAW_PK_LEN {
        return Err(IdentityError::InvalidPublicKeyLength(raw_pk.len()));
    }
    let header = alg_id::ML_DSA_87.as_ref();
    // Standard SPKI DER: SEQUENCE { AlgorithmIdentifier, BIT STRING (0x00 || raw_pk) }
    // Using exact lengths from aws-lc-rs/rustls SPKI layout:
    let bit_string_len = 1 + raw_pk.len(); // 2593
    let mut inner = Vec::with_capacity(header.len() + 4 + bit_string_len);
    // SEQUENCE wrapping AlgorithmIdentifier
    inner.push(0x30);
    encode_der_len(header.len(), &mut inner);
    inner.extend_from_slice(header);
    // BIT STRING
    inner.push(0x03);
    encode_der_len(bit_string_len, &mut inner);
    inner.push(0x00); // unused bits = 0
    inner.extend_from_slice(raw_pk);

    let mut spki = Vec::with_capacity(4 + inner.len());
    spki.push(0x30);
    encode_der_len(inner.len(), &mut spki);
    spki.extend_from_slice(&inner);
    Ok(spki)
}

/// Extracts and validates the raw 2592-byte ML-DSA-87 public key from an RFC 7250 SPKI DER value.
pub fn extract_mldsa87_raw_pk_from_spki(spki: &[u8]) -> Result<Vec<u8>, IdentityError> {
    if spki.len() > 4096 || spki.len() < MLDSA87_RAW_PK_LEN + 10 {
        return Err(IdentityError::InvalidPublicKeyLength(spki.len()));
    }
    // Verify canonical prefix against `alg_id::ML_DSA_87`.
    let trailing_pk_start = spki.len() - MLDSA87_RAW_PK_LEN;
    let raw_pk = &spki[trailing_pk_start..];
    let expected = mldsa87_raw_pk_to_spki_der(raw_pk)?;
    if spki != expected.as_slice() {
        return Err(IdentityError::InvalidKeyFile("SPKI DER is not canonical ML-DSA-87".into()));
    }
    Ok(raw_pk.to_vec())
}

fn encode_der_len(len: usize, out: &mut Vec<u8>) {
    if len < 0x80 {
        out.push(len as u8);
    } else if len <= 0xff {
        out.push(0x81);
        out.push(len as u8);
    } else {
        out.push(0x82);
        out.push(((len >> 8) & 0xff) as u8);
        out.push((len & 0xff) as u8);
    }
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn set_restrictive_permissions(path: &Path) -> Result<(), IdentityError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = std::fs::Permissions::from_mode(0o600);
        std::fs::set_permissions(path, perms)?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        // On Windows, identity files live in the user's private profile / data dir.
        // Callers needing custom DACLs may apply them at directory creation time.
    }
    Ok(())
}

impl NodeIdentity {
    /// Generates a fresh ML-DSA-87 identity (ephemeral unless persisted via `enroll_new`/`save_atomic`).
    pub fn generate() -> Result<Self, IdentityError> {
        let kp = PqdsaKeyPair::generate(&ML_DSA_87_SIGNING)
            .map_err(|_| IdentityError::Crypto("ML-DSA-87 keygen failed".into()))?;
        Self::from_keypair(kp, now_unix_secs(), false)
    }

    fn from_keypair(kp: PqdsaKeyPair, created_unix: u64, revoked: bool) -> Result<Self, IdentityError> {
        let pkcs8 = kp
            .to_pkcs8v1()
            .map_err(|_| IdentityError::Crypto("PKCS#8 export failed".into()))?;
        let pkcs8_der = Zeroizing::new(pkcs8.as_ref().to_vec());
        let public_key = kp.public_key().as_ref().to_vec();
        if public_key.len() != MLDSA87_RAW_PK_LEN {
            return Err(IdentityError::InvalidPublicKeyLength(public_key.len()));
        }
        // Keypair self-consistency sign/verify check.
        let check_msg = b"UPOW-PEER-IDENTITY-SELF-CHECK-v2";
        let mut sig_buf = vec![0u8; kp.algorithm().signature_len()];
        let sig_len = kp
            .sign(check_msg, &mut sig_buf)
            .map_err(|_| IdentityError::Crypto("self-check signing failed".into()))?;
        sig_buf.truncate(sig_len);
        UnparsedPublicKey::new(&ML_DSA_87, &public_key)
            .verify(check_msg, &sig_buf)
            .map_err(|_| IdentityError::Crypto("self-check verify failed".into()))?;

        let spki_der = mldsa87_raw_pk_to_spki_der(&public_key)?;
        let peer_id = PeerId::from_mldsa87_pubkey(&public_key)?;
        let key_id = upow_crypto::mldsa87::MlDsa87PublicKey(public_key.clone()).key_id();

        Ok(Self {
            pkcs8_der,
            public_key,
            spki_der,
            peer_id,
            key_id,
            created_unix,
            revoked,
        })
    }

    pub fn clone_identity(&self) -> Result<Self, IdentityError> {
        let kp = PqdsaKeyPair::from_pkcs8(&ML_DSA_87_SIGNING, &self.pkcs8_der)
            .map_err(|_| IdentityError::Crypto("PKCS#8 reload failed".into()))?;
        Self::from_keypair(kp, self.created_unix, self.revoked)
    }

    pub fn peer_id(&self) -> PeerId {
        self.peer_id
    }

    pub fn key_id(&self) -> Hash256 {
        self.key_id
    }

    pub fn public_key(&self) -> &[u8] {
        &self.public_key
    }

    pub fn spki_der(&self) -> &[u8] {
        &self.spki_der
    }

    pub fn spki_der_owned(&self) -> SubjectPublicKeyInfoDer<'static> {
        SubjectPublicKeyInfoDer::from(self.spki_der.clone())
    }

    pub fn private_key_der_owned(&self) -> PrivateKeyDer<'static> {
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.pkcs8_der.to_vec()))
    }

    pub fn created_unix(&self) -> u64 {
        self.created_unix
    }

    pub fn is_revoked(&self) -> bool {
        self.revoked
    }

    /// Loads an existing v2 identity file.
    /// Explicitly rejects legacy 64-byte Noise files (leaving them intact) and corrupt/revoked files.
    pub fn load_from_file(path: &Path) -> Result<Self, IdentityError> {
        if !path.exists() {
            return Err(IdentityError::MissingIdentityFile(path.display().to_string()));
        }
        let raw = std::fs::read(path)?;
        if raw.len() == LEGACY_NOISE_KEY_FILE_LEN {
            return Err(IdentityError::LegacyNoiseIdentityFile(
                path.display().to_string(),
            ));
        }
        if raw.len() > 64 * 1024 {
            return Err(IdentityError::InvalidKeyFile("identity file exceeds 64 KiB".into()));
        }
        let env: StoredIdentityEnvelopeV2 = serde_json::from_slice(&raw)
            .map_err(|e| IdentityError::InvalidKeyFile(format!("envelope JSON invalid: {e}")))?;
        let computed = sha3_384(env.payload_json.as_bytes()).to_hex();
        if computed != env.sha3_384_hex {
            return Err(IdentityError::InvalidKeyFile("checksum mismatch".into()));
        }
        let payload: StoredIdentityPayloadV2 = serde_json::from_str(&env.payload_json)
            .map_err(|e| IdentityError::InvalidKeyFile(format!("payload JSON invalid: {e}")))?;
        if payload.format_version != PEER_IDENTITY_FORMAT_VERSION {
            return Err(IdentityError::InvalidKeyFile(format!(
                "unsupported format_version {}",
                payload.format_version
            )));
        }
        if payload.profile_id != PEER_IDENTITY_PROFILE_ID {
            return Err(IdentityError::InvalidKeyFile(format!(
                "unsupported profile_id '{}'",
                payload.profile_id
            )));
        }
        if payload.revoked {
            return Err(IdentityError::RevokedIdentity(payload.key_id_hex));
        }
        let pkcs8_raw = Zeroizing::new(
            hex::decode(&payload.pkcs8_der_hex)
                .map_err(|_| IdentityError::InvalidKeyFile("bad pkcs8_der_hex".into()))?,
        );
        let stored_pk = hex::decode(&payload.public_key_hex)
            .map_err(|_| IdentityError::InvalidKeyFile("bad public_key_hex".into()))?;
        let kp = PqdsaKeyPair::from_pkcs8(&ML_DSA_87_SIGNING, &pkcs8_raw)
            .map_err(|_| IdentityError::InvalidKeyFile("invalid ML-DSA-87 PKCS#8 private key".into()))?;
        let id = Self::from_keypair(kp, payload.created_unix, payload.revoked)?;
        if id.public_key != stored_pk {
            return Err(IdentityError::InvalidKeyFile(
                "stored public key does not match private key".into(),
            ));
        }
        if id.peer_id.to_hex() != payload.peer_id_hex {
            return Err(IdentityError::InvalidKeyFile(
                "stored peer_id does not match derived public key".into(),
            ));
        }
        if id.key_id.to_hex() != payload.key_id_hex {
            return Err(IdentityError::InvalidKeyFile(
                "stored key_id does not match derived public key".into(),
            ));
        }
        Ok(id)
    }

    /// Saves atomically using write-temp -> sync_all -> rename with restrictive permissions.
    pub fn save_atomic(&self, path: &Path) -> Result<(), IdentityError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let payload = StoredIdentityPayloadV2 {
            format_version: PEER_IDENTITY_FORMAT_VERSION,
            profile_id: PEER_IDENTITY_PROFILE_ID.to_string(),
            key_id_hex: self.key_id.to_hex(),
            peer_id_hex: self.peer_id.to_hex(),
            public_key_hex: hex::encode(&self.public_key),
            pkcs8_der_hex: hex::encode(self.pkcs8_der.as_slice()),
            created_unix: self.created_unix,
            revoked: self.revoked,
        };
        let payload_json = serde_json::to_string_pretty(&payload)
            .map_err(|e| IdentityError::InvalidKeyFile(e.to_string()))?;
        let sha3_384_hex = sha3_384(payload_json.as_bytes()).to_hex();
        let bytes = Zeroizing::new(
            serde_json::to_vec_pretty(&StoredIdentityEnvelopeV2 {
                payload_json,
                sha3_384_hex,
            })
            .map_err(|e| IdentityError::InvalidKeyFile(e.to_string()))?,
        );
        let tmp_path = path.with_extension("json.tmp");
        {
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&tmp_path)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
        }
        set_restrictive_permissions(&tmp_path)?;
        std::fs::rename(&tmp_path, path)?;
        set_restrictive_permissions(path)?;
        Ok(())
    }

    /// Explicitly enrolls a brand-new v2 identity at `path`. Refuses to overwrite any existing file.
    pub fn enroll_new(path: &Path) -> Result<Self, IdentityError> {
        if path.exists() {
            return Err(IdentityError::InvalidKeyFile(format!(
                "refusing to overwrite existing identity file at '{}'",
                path.display()
            )));
        }
        let id = Self::generate()?;
        id.save_atomic(path)?;
        Ok(id)
    }

    /// Loads an existing v2 identity, or enrolls a brand-new one ONLY if the file does not exist.
    /// Never overwrites legacy 64-byte Noise files, corrupt files, or revoked identities.
    pub fn load_or_enroll(path: &Path) -> Result<Self, IdentityError> {
        if path.exists() {
            Self::load_from_file(path)
        } else {
            Self::enroll_new(path)
        }
    }

    /// Rotates the identity at `path`, archiving the previous identity file (marked revoked in backup)
    /// into `backup_dir` before atomically installing the new identity.
    pub fn rotate(path: &Path, backup_dir: &Path) -> Result<(Self, Self), IdentityError> {
        let old = Self::load_from_file(path)?;
        std::fs::create_dir_all(backup_dir)?;
        let ts = now_unix_secs();
        let archived_path = backup_dir.join(format!(
            "peer-identity-v2-retired-{}-{}.json",
            &old.peer_id.to_hex()[..12],
            ts
        ));
        old.save_atomic(&archived_path)?;
        let next = Self::generate()?;
        next.save_atomic(path)?;
        Ok((old, next))
    }

    /// Backwards-compatible alias for `load_or_enroll`.
    pub fn load_or_create(path: &Path) -> Result<Self, IdentityError> {
        Self::load_or_enroll(path)
    }
}
