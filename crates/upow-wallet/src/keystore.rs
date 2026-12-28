//! Encrypted local ML-DSA-44 keystore (Phase 8.4D / D2).
//!
//! Security properties:
//! - KDF: **Argon2id v0x13** (separate from PoW Argon2d!), default `m=32768 KiB, t=3, p=1`,
//!   hard allocation cap `<= 131_072 KiB`.
//! - AEAD: **AES-256-GCM** with OS CSPRNG 16-byte salt & 12-byte nonce.
//! - Authenticated Associated Data (AAD): exact versioned metadata (`UPOW-WALLET-v1`).
//! - ZERO plaintext fallback; generic `AuthenticationFailed` on wrong passphrase or tamper.
//! - Atomic no-clobber save (`File::sync_all()` on writable handle BEFORE `persist_noclobber`).
//! - All secret key material wrapped in `zeroize::Zeroizing` and never printed in `Debug`.

use std::io::Write;
use std::path::Path;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use argon2::{Algorithm, Argon2, Params, Version};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use upow_crypto::{MlDsa44KeyPair, MlDsa44PublicKey};
use upow_primitives::{Hash384, MLDSA44_PUBLIC_KEY_LEN};
use zeroize::Zeroizing;

use crate::address::{encode_owner_address, AddressNetwork};

pub const KEYSTORE_FORMAT_VERSION: u32 = 1;
pub const KEYSTORE_MAGIC: &str = "UPOW-WALLET-v1";
pub const RECOVERY_CODE_PREFIX: &str = "UPOW-REC-v1:";
pub const DEFAULT_ARGON2ID_M_KIB: u32 = 32_768; // 32 MiB
pub const DEFAULT_ARGON2ID_T_COST: u32 = 3;
pub const DEFAULT_ARGON2ID_P_LANES: u32 = 1;
pub const MAX_ALLOWED_ARGON2ID_M_KIB: u32 = 131_072; // Hard cap <= 128 MiB
pub const MAX_ALLOWED_ARGON2ID_T_COST: u32 = 16;
pub const MAX_ALLOWED_ARGON2ID_P_LANES: u32 = 4;

#[derive(Debug, Error)]
pub enum KeystoreError {
    #[error("authentication failed or keystore tampered")]
    AuthenticationFailed,
    #[error("unsupported keystore format or magic")]
    UnsupportedFormat,
    #[error("KDF parameter out of safe bounds")]
    InvalidKdfParams,
    #[error("empty passphrase rejected")]
    EmptyPassphrase,
    #[error("destination wallet file already exists (no-clobber)")]
    AlreadyExists,
    #[error("wallet crypto error: {0}")]
    Crypto(String),
    #[error("I/O error: {0}")]
    Io(String),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct KdfParams {
    pub algorithm: String,
    pub m_kib: u32,
    pub t_cost: u32,
    pub p_lanes: u32,
    pub salt_hex: String,
}

impl KdfParams {
    pub fn validate(&self) -> Result<[u8; 16], KeystoreError> {
        if self.algorithm != "argon2id-v0x13" {
            return Err(KeystoreError::UnsupportedFormat);
        }
        if self.m_kib < 8_192
            || self.m_kib > MAX_ALLOWED_ARGON2ID_M_KIB
            || self.t_cost == 0
            || self.t_cost > MAX_ALLOWED_ARGON2ID_T_COST
            || self.p_lanes == 0
            || self.p_lanes > MAX_ALLOWED_ARGON2ID_P_LANES
        {
            return Err(KeystoreError::InvalidKdfParams);
        }
        let salt_v = hex::decode(&self.salt_hex).map_err(|_| KeystoreError::InvalidKdfParams)?;
        let salt: [u8; 16] = salt_v
            .try_into()
            .map_err(|_| KeystoreError::InvalidKdfParams)?;
        Ok(salt)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EncryptedKeystoreFile {
    pub magic: String,
    pub format_version: u32,
    pub network: String,
    pub owner_hex: String,
    pub address: String,
    pub pk_hex: String,
    pub kdf: KdfParams,
    pub cipher: String,
    pub nonce_hex: String,
    pub ciphertext_hex: String,
}

impl EncryptedKeystoreFile {
    fn aad_bytes(&self) -> Vec<u8> {
        format!(
            "{}|v{}|{}|{}|{}|{}|{}|{}|{}|{}",
            self.magic,
            self.format_version,
            self.network,
            self.owner_hex,
            self.address,
            self.pk_hex,
            self.kdf.algorithm,
            self.kdf.m_kib,
            self.kdf.t_cost,
            self.kdf.p_lanes
        )
        .into_bytes()
    }
}

fn derive_key(
    passphrase: &[u8],
    kdf: &KdfParams,
    salt: &[u8; 16],
) -> Result<Zeroizing<[u8; 32]>, KeystoreError> {
    if passphrase.is_empty() {
        return Err(KeystoreError::EmptyPassphrase);
    }
    let params = Params::new(kdf.m_kib, kdf.t_cost, kdf.p_lanes, Some(32))
        .map_err(|_| KeystoreError::InvalidKdfParams)?;
    let a2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut blocks = Vec::new();
    blocks
        .try_reserve_exact(kdf.m_kib as usize)
        .map_err(|_| KeystoreError::Crypto("argon2id oom".into()))?;
    blocks.resize(kdf.m_kib as usize, argon2::Block::default());
    let mut key = Zeroizing::new([0u8; 32]);
    a2.hash_password_into_with_memory(passphrase, salt, key.as_mut(), &mut blocks)
        .map_err(|_| KeystoreError::Crypto("argon2id failed".into()))?;
    Ok(key)
}

pub struct WalletKeystore {
    pub network: AddressNetwork,
    pub owner: Hash384,
    pub address: String,
    keypair: MlDsa44KeyPair,
}

impl WalletKeystore {
    pub fn generate(network: AddressNetwork) -> Result<Self, KeystoreError> {
        let kp = MlDsa44KeyPair::generate().map_err(|e| KeystoreError::Crypto(e.to_string()))?;
        let owner = kp.owner();
        let address = encode_owner_address(network, &owner)
            .map_err(|e| KeystoreError::Crypto(e.to_string()))?;
        Ok(Self {
            network,
            owner,
            address,
            keypair: kp,
        })
    }

    pub fn keypair(&self) -> &MlDsa44KeyPair {
        &self.keypair
    }

    pub fn public_key(&self) -> &MlDsa44PublicKey {
        &self.keypair.pk
    }

    pub fn save_encrypted_noclobber(
        &self,
        path: &Path,
        passphrase: &[u8],
    ) -> Result<(), KeystoreError> {
        self.save_encrypted_with_params(
            path,
            passphrase,
            DEFAULT_ARGON2ID_M_KIB,
            DEFAULT_ARGON2ID_T_COST,
            DEFAULT_ARGON2ID_P_LANES,
        )
    }

    pub fn save_encrypted_with_params(
        &self,
        path: &Path,
        passphrase: &[u8],
        m_kib: u32,
        t_cost: u32,
        p_lanes: u32,
    ) -> Result<(), KeystoreError> {
        if path.exists() {
            return Err(KeystoreError::AlreadyExists);
        }
        let mut salt = [0u8; 16];
        let mut nonce_b = [0u8; 12];
        OsRng.fill_bytes(&mut salt);
        OsRng.fill_bytes(&mut nonce_b);

        let kdf = KdfParams {
            algorithm: "argon2id-v0x13".into(),
            m_kib,
            t_cost,
            p_lanes,
            salt_hex: hex::encode(salt),
        };
        let _ = kdf.validate()?;
        let key = derive_key(passphrase, &kdf, &salt)?;
        let sk_raw = self.keypair.export_secret_bytes();

        let mut env = EncryptedKeystoreFile {
            magic: KEYSTORE_MAGIC.into(),
            format_version: KEYSTORE_FORMAT_VERSION,
            network: self.network.hrp_str().into(),
            owner_hex: self.owner.to_hex(),
            address: self.address.clone(),
            pk_hex: hex::encode(self.keypair.pk.0),
            kdf,
            cipher: "aes-256-gcm".into(),
            nonce_hex: hex::encode(nonce_b),
            ciphertext_hex: String::new(),
        };
        let aad = env.aad_bytes();
        let cipher = Aes256Gcm::new_from_slice(key.as_ref())
            .map_err(|_| KeystoreError::Crypto("aes-gcm init".into()))?;
        let ct = cipher
            .encrypt(
                Nonce::from_slice(&nonce_b),
                Payload {
                    msg: sk_raw.as_ref(),
                    aad: &aad,
                },
            )
            .map_err(|_| KeystoreError::Crypto("encrypt failed".into()))?;
        env.ciphertext_hex = hex::encode(ct);

        let json = serde_json::to_vec_pretty(&env).map_err(|e| KeystoreError::Io(e.to_string()))?;
        let parent = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };
        std::fs::create_dir_all(parent).map_err(|e| KeystoreError::Io(e.to_string()))?;

        let mut tmp = tempfile::Builder::new()
            .prefix("upow-wallet-")
            .suffix(".tmp")
            .tempfile_in(parent)
            .map_err(|e| KeystoreError::Io(e.to_string()))?;
        tmp.as_file_mut()
            .write_all(&json)
            .map_err(|e| KeystoreError::Io(e.to_string()))?;
        tmp.as_file_mut()
            .flush()
            .map_err(|e| KeystoreError::Io(e.to_string()))?;
        tmp.as_file_mut()
            .sync_all()
            .map_err(|e| KeystoreError::Io(e.to_string()))?;
        tmp.persist_noclobber(path).map_err(|e| {
            if e.error.kind() == std::io::ErrorKind::AlreadyExists {
                KeystoreError::AlreadyExists
            } else {
                KeystoreError::Io(e.error.to_string())
            }
        })?;
        Ok(())
    }

    pub fn load_encrypted(path: &Path, passphrase: &[u8]) -> Result<Self, KeystoreError> {
        let raw = std::fs::read(path).map_err(|e| KeystoreError::Io(e.to_string()))?;
        if raw.len() > 64 * 1024 {
            return Err(KeystoreError::UnsupportedFormat);
        }
        let env: EncryptedKeystoreFile =
            serde_json::from_slice(&raw).map_err(|_| KeystoreError::UnsupportedFormat)?;
        if env.magic != KEYSTORE_MAGIC
            || env.format_version != KEYSTORE_FORMAT_VERSION
            || env.cipher != "aes-256-gcm"
        {
            return Err(KeystoreError::UnsupportedFormat);
        }
        let network = AddressNetwork::parse_name(&env.network)
            .map_err(|_| KeystoreError::UnsupportedFormat)?;
        let salt = env.kdf.validate()?;
        let key = derive_key(passphrase, &env.kdf, &salt)?;
        let nonce_v =
            hex::decode(&env.nonce_hex).map_err(|_| KeystoreError::AuthenticationFailed)?;
        let nonce_b: [u8; 12] = nonce_v
            .try_into()
            .map_err(|_| KeystoreError::AuthenticationFailed)?;
        let ct =
            hex::decode(&env.ciphertext_hex).map_err(|_| KeystoreError::AuthenticationFailed)?;
        let aad = env.aad_bytes();
        let cipher = Aes256Gcm::new_from_slice(key.as_ref())
            .map_err(|_| KeystoreError::AuthenticationFailed)?;
        let pt = Zeroizing::new(
            cipher
                .decrypt(
                    Nonce::from_slice(&nonce_b),
                    Payload {
                        msg: &ct,
                        aad: &aad,
                    },
                )
                .map_err(|_| KeystoreError::AuthenticationFailed)?,
        );
        let sk_b: [u8; MlDsa44KeyPair::SECRET_KEY_LEN] = pt
            .as_slice()
            .try_into()
            .map_err(|_| KeystoreError::AuthenticationFailed)?;
        let pk_v = hex::decode(&env.pk_hex).map_err(|_| KeystoreError::AuthenticationFailed)?;
        let pk_b: [u8; MLDSA44_PUBLIC_KEY_LEN] = pk_v
            .try_into()
            .map_err(|_| KeystoreError::AuthenticationFailed)?;
        let kp = MlDsa44KeyPair::from_raw_parts(pk_b, sk_b)
            .map_err(|_| KeystoreError::AuthenticationFailed)?;
        let owner = kp.owner();
        let addr = encode_owner_address(network, &owner)
            .map_err(|_| KeystoreError::AuthenticationFailed)?;
        if owner.to_hex() != env.owner_hex || addr != env.address {
            return Err(KeystoreError::AuthenticationFailed);
        }
        Ok(Self {
            network,
            owner,
            address: addr,
            keypair: kp,
        })
    }

    /// Exports this exact ML-DSA-44 keypair as a portable `UPOW-WALLET-v1` encrypted JSON string
    /// sealed with the caller-supplied `backup_passphrase` (independent of OS DPAPI/Keystore).
    pub fn export_encrypted_json(&self, backup_passphrase: &[u8]) -> Result<String, KeystoreError> {
        let mut salt = [0u8; 16];
        let mut nonce_b = [0u8; 12];
        OsRng.fill_bytes(&mut salt);
        OsRng.fill_bytes(&mut nonce_b);
        let kdf = KdfParams {
            algorithm: "argon2id-v0x13".into(),
            m_kib: DEFAULT_ARGON2ID_M_KIB,
            t_cost: DEFAULT_ARGON2ID_T_COST,
            p_lanes: DEFAULT_ARGON2ID_P_LANES,
            salt_hex: hex::encode(salt),
        };
        let _ = kdf.validate()?;
        let key = derive_key(backup_passphrase, &kdf, &salt)?;
        let sk_raw = self.keypair.export_secret_bytes();
        let mut env = EncryptedKeystoreFile {
            magic: KEYSTORE_MAGIC.into(),
            format_version: KEYSTORE_FORMAT_VERSION,
            network: self.network.hrp_str().into(),
            owner_hex: self.owner.to_hex(),
            address: self.address.clone(),
            pk_hex: hex::encode(self.keypair.pk.0),
            kdf,
            cipher: "aes-256-gcm".into(),
            nonce_hex: hex::encode(nonce_b),
            ciphertext_hex: String::new(),
        };
        let aad = env.aad_bytes();
        let cipher = Aes256Gcm::new_from_slice(key.as_ref())
            .map_err(|_| KeystoreError::Crypto("aes-gcm init".into()))?;
        let ct = cipher
            .encrypt(
                Nonce::from_slice(&nonce_b),
                Payload {
                    msg: sk_raw.as_ref(),
                    aad: &aad,
                },
            )
            .map_err(|_| KeystoreError::Crypto("encrypt failed".into()))?;
        env.ciphertext_hex = hex::encode(ct);
        serde_json::to_string_pretty(&env).map_err(|e| KeystoreError::Io(e.to_string()))
    }

    /// Loads and verifies a `UPOW-WALLET-v1` encrypted JSON string strictly in memory.
    pub fn from_encrypted_json(raw_json: &str, passphrase: &[u8]) -> Result<Self, KeystoreError> {
        let trimmed = raw_json.trim_start_matches('\u{feff}').trim();
        if trimmed.len() > 64 * 1024 {
            return Err(KeystoreError::UnsupportedFormat);
        }
        let env: EncryptedKeystoreFile =
            serde_json::from_str(trimmed).map_err(|_| KeystoreError::UnsupportedFormat)?;
        if env.magic != KEYSTORE_MAGIC
            || env.format_version != KEYSTORE_FORMAT_VERSION
            || env.cipher != "aes-256-gcm"
        {
            return Err(KeystoreError::UnsupportedFormat);
        }
        let network = AddressNetwork::parse_name(&env.network)
            .map_err(|_| KeystoreError::UnsupportedFormat)?;
        let salt = env.kdf.validate()?;
        let key = derive_key(passphrase, &env.kdf, &salt)?;
        let nonce_v =
            hex::decode(&env.nonce_hex).map_err(|_| KeystoreError::AuthenticationFailed)?;
        let nonce_b: [u8; 12] = nonce_v
            .try_into()
            .map_err(|_| KeystoreError::AuthenticationFailed)?;
        let ct =
            hex::decode(&env.ciphertext_hex).map_err(|_| KeystoreError::AuthenticationFailed)?;
        let aad = env.aad_bytes();
        let cipher = Aes256Gcm::new_from_slice(key.as_ref())
            .map_err(|_| KeystoreError::AuthenticationFailed)?;
        let pt = Zeroizing::new(
            cipher
                .decrypt(
                    Nonce::from_slice(&nonce_b),
                    Payload {
                        msg: &ct,
                        aad: &aad,
                    },
                )
                .map_err(|_| KeystoreError::AuthenticationFailed)?,
        );
        let sk_b: [u8; MlDsa44KeyPair::SECRET_KEY_LEN] = pt
            .as_slice()
            .try_into()
            .map_err(|_| KeystoreError::AuthenticationFailed)?;
        let pk_v = hex::decode(&env.pk_hex).map_err(|_| KeystoreError::AuthenticationFailed)?;
        let pk_b: [u8; MLDSA44_PUBLIC_KEY_LEN] = pk_v
            .try_into()
            .map_err(|_| KeystoreError::AuthenticationFailed)?;
        let kp = MlDsa44KeyPair::from_raw_parts(pk_b, sk_b)
            .map_err(|_| KeystoreError::AuthenticationFailed)?;
        let owner = kp.owner();
        let addr = encode_owner_address(network, &owner)
            .map_err(|_| KeystoreError::AuthenticationFailed)?;
        if owner.to_hex() != env.owner_hex || addr != env.address {
            return Err(KeystoreError::AuthenticationFailed);
        }
        Ok(Self {
            network,
            owner,
            address: addr,
            keypair: kp,
        })
    }

    /// Exports a versioned portable text recovery code wrapping the encrypted `UPOW-WALLET-v1` JSON.
    /// Never exposes plaintext secret keys and never fabricates BIP39 words.
    pub fn export_recovery_code(&self, backup_passphrase: &[u8]) -> Result<String, KeystoreError> {
        let json = self.export_encrypted_json(backup_passphrase)?;
        Ok(format!("{RECOVERY_CODE_PREFIX}{}", b64_encode(json.as_bytes())))
    }

    /// Imports either a `UPOW-REC-v1:<base64>` recovery code or a raw `UPOW-WALLET-v1` JSON string.
    pub fn from_recovery_code(code_or_json: &str, passphrase: &[u8]) -> Result<Self, KeystoreError> {
        let cleaned = code_or_json.trim_start_matches('\u{feff}').trim();
        if cleaned.len() > 96 * 1024 {
            return Err(KeystoreError::UnsupportedFormat);
        }
        if let Some(payload) = cleaned.strip_prefix(RECOVERY_CODE_PREFIX) {
            let compact: String = payload.chars().filter(|c| !c.is_whitespace()).collect();
            let decoded = b64_decode(&compact).map_err(|_| KeystoreError::UnsupportedFormat)?;
            let json = String::from_utf8(decoded).map_err(|_| KeystoreError::UnsupportedFormat)?;
            Self::from_encrypted_json(&json, passphrase)
        } else {
            Self::from_encrypted_json(cleaned, passphrase)
        }
    }
}

fn b64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(((data.len() + 2) / 3) * 4);
    for chunk in data.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn b64_decode(s: &str) -> Result<Vec<u8>, ()> {
    if s.is_empty() || s.len() % 4 != 0 {
        return Err(());
    }
    let val = |c: u8| -> Result<u32, ()> {
        match c {
            b'A'..=b'Z' => Ok(u32::from(c - b'A')),
            b'a'..=b'z' => Ok(u32::from(c - b'a' + 26)),
            b'0'..=b'9' => Ok(u32::from(c - b'0' + 52)),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err(()),
        }
    };
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    for chunk in bytes.chunks_exact(4) {
        let c0 = val(chunk[0])?;
        let c1 = val(chunk[1])?;
        let p2 = chunk[2] == b'=';
        let p3 = chunk[3] == b'=';
        if p2 && !p3 {
            return Err(());
        }
        let c2 = if p2 { 0 } else { val(chunk[2])? };
        let c3 = if p3 { 0 } else { val(chunk[3])? };
        let triple = (c0 << 18) | (c1 << 12) | (c2 << 6) | c3;
        out.push(((triple >> 16) & 0xff) as u8);
        if !p2 {
            out.push(((triple >> 8) & 0xff) as u8);
        }
        if !p3 {
            out.push((triple & 0xff) as u8);
        }
    }
    Ok(out)
}

/// Copies an encrypted keystore file atomically without overwriting any existing backup.
pub fn backup_keystore_noclobber(src: &Path, dst: &Path) -> Result<(), KeystoreError> {
    if dst.exists() {
        return Err(KeystoreError::AlreadyExists);
    }
    let raw = std::fs::read(src).map_err(|e| KeystoreError::Io(e.to_string()))?;
    if raw.len() > 64 * 1024 {
        return Err(KeystoreError::UnsupportedFormat);
    }
    // Validate JSON structure before backing up (never requires decrypting passphrase).
    let env: EncryptedKeystoreFile =
        serde_json::from_slice(&raw).map_err(|_| KeystoreError::UnsupportedFormat)?;
    if env.magic != KEYSTORE_MAGIC || env.format_version != KEYSTORE_FORMAT_VERSION {
        return Err(KeystoreError::UnsupportedFormat);
    }
    let parent = match dst.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    std::fs::create_dir_all(parent).map_err(|e| KeystoreError::Io(e.to_string()))?;
    let mut tmp = tempfile::Builder::new()
        .prefix("upow-wbak-")
        .suffix(".tmp")
        .tempfile_in(parent)
        .map_err(|e| KeystoreError::Io(e.to_string()))?;
    tmp.as_file_mut()
        .write_all(&raw)
        .map_err(|e| KeystoreError::Io(e.to_string()))?;
    tmp.as_file_mut()
        .sync_all()
        .map_err(|e| KeystoreError::Io(e.to_string()))?;
    tmp.persist_noclobber(dst).map_err(|e| {
        if e.error.kind() == std::io::ErrorKind::AlreadyExists {
            KeystoreError::AlreadyExists
        } else {
            KeystoreError::Io(e.error.to_string())
        }
    })?;
    Ok(())
}

/// Restores a verified encrypted keystore backup without overwriting any existing wallet file.
pub fn restore_keystore_noclobber(
    backup: &Path,
    dst: &Path,
    passphrase: &[u8],
) -> Result<WalletKeystore, KeystoreError> {
    let loaded = WalletKeystore::load_encrypted(backup, passphrase)?;
    backup_keystore_noclobber(backup, dst)?;
    Ok(loaded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_recovery_code_roundtrip_and_guards() {
        let ks = WalletKeystore::generate(AddressNetwork::Devnet).unwrap();
        let code = ks.export_recovery_code(b"backup-pass-9876").unwrap();
        assert!(code.starts_with(RECOVERY_CODE_PREFIX));

        let restored = WalletKeystore::from_recovery_code(&code, b"backup-pass-9876").unwrap();
        assert_eq!(restored.address, ks.address);
        assert_eq!(restored.owner, ks.owner);
        assert_eq!(restored.public_key().0, ks.public_key().0);

        // Wrong passphrase MUST fail.
        assert!(matches!(
            WalletKeystore::from_recovery_code(&code, b"wrong-pass"),
            Err(KeystoreError::AuthenticationFailed)
        ));

        // Tampered code MUST fail.
        let mut tampered = code.clone();
        let last = tampered.pop().unwrap();
        tampered.push(if last == 'A' { 'B' } else { 'A' });
        assert!(WalletKeystore::from_recovery_code(&tampered, b"backup-pass-9876").is_err());

        // Raw encrypted JSON also accepted by from_recovery_code.
        let json = ks.export_encrypted_json(b"json-pass-1234").unwrap();
        let r2 = WalletKeystore::from_recovery_code(&json, b"json-pass-1234").unwrap();
        assert_eq!(r2.address, ks.address);

        // Wrong network detection: testnet wallet parses as Testnet, not Devnet.
        let tn = WalletKeystore::generate(AddressNetwork::Testnet).unwrap();
        let tn_code = tn.export_recovery_code(b"tn-pass-1234").unwrap();
        let tn_loaded = WalletKeystore::from_recovery_code(&tn_code, b"tn-pass-1234").unwrap();
        assert_eq!(tn_loaded.network, AddressNetwork::Testnet);
        assert_ne!(tn_loaded.network, AddressNetwork::Devnet);
    }
}
