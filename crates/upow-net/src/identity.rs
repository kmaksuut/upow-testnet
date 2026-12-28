//! Node transport identity (X25519 Noise static keypair, strictly separate from wallet ML-DSA keys).
//! NOTE: Noise_XX provides classical X25519/ChaCha20-Poly1305/SHA-256 transport security;
//! it is NOT post-quantum transport security (transfer signatures use Pure ML-DSA-44).

use std::fmt;
use std::path::Path;

use thiserror::Error;
use upow_crypto::sha3_256;
use zeroize::Zeroizing;

pub const NOISE_PARAMS: &str = "Noise_XX_25519_ChaChaPoly_SHA256";
const PEER_ID_DOMAIN: &[u8] = b"UPOW-PEER-ID-v1";

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PeerId(pub [u8; 32]);

impl PeerId {
    pub fn from_noise_pubkey(pk: &[u8]) -> Self {
        let mut buf = Vec::with_capacity(PEER_ID_DOMAIN.len() + pk.len());
        buf.extend_from_slice(PEER_ID_DOMAIN);
        buf.extend_from_slice(pk);
        Self(sha3_256(&buf).0)
    }

    pub fn to_hex(&self) -> String {
        hex::encode(self.0)
    }

    pub fn short(&self) -> String {
        hex::encode(&self.0[..6])
    }
}

impl fmt::Debug for PeerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PeerId({})", self.short())
    }
}

impl fmt::Display for PeerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_hex())
    }
}

#[derive(Debug, Error)]
pub enum IdentityError {
    #[error("noise key error: {0}")]
    Noise(String),
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid identity key file length")]
    InvalidKeyFile,
}

pub struct NodeIdentity {
    private_key: Zeroizing<Vec<u8>>,
    public_key: Vec<u8>,
    peer_id: PeerId,
}

impl NodeIdentity {
    pub fn generate() -> Result<Self, IdentityError> {
        let params: snow::params::NoiseParams = NOISE_PARAMS
            .parse()
            .map_err(|e: snow::Error| IdentityError::Noise(e.to_string()))?;
        let kp = snow::Builder::new(params)
            .generate_keypair()
            .map_err(|e| IdentityError::Noise(e.to_string()))?;
        let peer_id = PeerId::from_noise_pubkey(&kp.public);
        Ok(Self {
            private_key: Zeroizing::new(kp.private),
            public_key: kp.public,
            peer_id,
        })
    }

    /// Loads or creates a persistent X25519 node identity key in `path` (separate from wallets).
    pub fn load_or_create(path: &Path) -> Result<Self, IdentityError> {
        if path.exists() {
            let bytes = std::fs::read(path)?;
            if bytes.len() != 64 {
                return Err(IdentityError::InvalidKeyFile);
            }
            let priv_k = bytes[..32].to_vec();
            let pub_k = bytes[32..].to_vec();
            let peer_id = PeerId::from_noise_pubkey(&pub_k);
            return Ok(Self {
                private_key: Zeroizing::new(priv_k),
                public_key: pub_k,
                peer_id,
            });
        }
        let id = Self::generate()?;
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let mut raw = Zeroizing::new(Vec::with_capacity(64));
        raw.extend_from_slice(&id.private_key);
        raw.extend_from_slice(&id.public_key);
        std::fs::write(path, &*raw)?;
        Ok(id)
    }

    pub fn private_key(&self) -> &[u8] {
        &self.private_key
    }

    pub fn public_key(&self) -> &[u8] {
        &self.public_key
    }

    pub fn peer_id(&self) -> PeerId {
        self.peer_id
    }
}
