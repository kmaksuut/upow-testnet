//! Bech32m v1 network-aware address encoding for 48-byte `Owner` commitments (Phase 8.4D / D2).
//!
//! Length check (standard BIP-350 `<= 90` chars):
//! - HRP: `udv` (devnet), `utn` (testnet), `upw` (mainnet) — 3 ASCII chars.
//! - Payload: 1 B version (`0x01`) + 48 B `Owner` = 49 bytes = 392 bits = 79 base32 chars.
//! - Total length = 3 (HRP) + 1 (`1`) + 79 (payload) + 6 (Bech32m checksum) = **89 chars <= 90**!

use bech32::primitives::decode::CheckedHrpstring;
use bech32::{Bech32m, Hrp};
use thiserror::Error;
use upow_primitives::Hash384;

pub const ADDRESS_VERSION_V1: u8 = 1;
pub const MAX_BECH32M_ADDR_LEN: usize = 90;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddressNetwork {
    Devnet,
    Testnet,
    Mainnet,
}

impl AddressNetwork {
    pub const fn active() -> Self {
        if upow_primitives::PUBLIC_TESTNET { Self::Testnet } else { Self::Devnet }
    }
    pub fn hrp_str(self) -> &'static str {
        match self {
            AddressNetwork::Devnet => "udv",
            AddressNetwork::Testnet => "utn",
            AddressNetwork::Mainnet => "upw",
        }
    }

    pub fn parse_name(s: &str) -> Result<Self, AddressError> {
        match s {
            "devnet" | "udv" | "UPOW-DEVNET-0.8-A" => Ok(AddressNetwork::Devnet),
            "testnet" | "utn" | "UPOW-TESTNET-1" => Ok(AddressNetwork::Testnet),
            "mainnet" | "upw" => Ok(AddressNetwork::Mainnet),
            _ => Err(AddressError::WrongNetwork),
        }
    }
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum AddressError {
    #[error("address length out of range")]
    InvalidLength,
    #[error("invalid bech32m encoding or checksum")]
    InvalidEncoding,
    #[error("mixed-case address forbidden")]
    MixedCase,
    #[error("unsupported address version: {0}")]
    UnsupportedVersion(u8),
    #[error("wrong network prefix")]
    WrongNetwork,
    #[error("owner payload must be exactly 48 bytes")]
    InvalidPayloadLength,
}

/// Encodes a 48-byte `Owner` commitment as a lowercase Bech32m v1 address (`89 chars <= 90`).
pub fn encode_owner_address(
    network: AddressNetwork,
    owner: &Hash384,
) -> Result<String, AddressError> {
    let hrp = Hrp::parse(network.hrp_str()).map_err(|_| AddressError::InvalidEncoding)?;
    let mut payload = [0u8; 49];
    payload[0] = ADDRESS_VERSION_V1;
    payload[1..49].copy_from_slice(&owner.0);
    let encoded =
        bech32::encode::<Bech32m>(hrp, &payload).map_err(|_| AddressError::InvalidEncoding)?;
    if encoded.len() > MAX_BECH32M_ADDR_LEN {
        return Err(AddressError::InvalidLength);
    }
    Ok(encoded)
}

/// Strictly decodes and validates a Bech32m v1 address against `expected_network`.
pub fn decode_owner_address(
    expected_network: AddressNetwork,
    addr: &str,
) -> Result<Hash384, AddressError> {
    if addr.is_empty() || addr.len() > MAX_BECH32M_ADDR_LEN {
        return Err(AddressError::InvalidLength);
    }
    let has_upper = addr.bytes().any(|b| b.is_ascii_uppercase());
    let has_lower = addr.bytes().any(|b| b.is_ascii_lowercase());
    if has_upper && has_lower {
        return Err(AddressError::MixedCase);
    }
    let parsed =
        CheckedHrpstring::new::<Bech32m>(addr).map_err(|_| AddressError::InvalidEncoding)?;
    let hrp = parsed.hrp();
    if hrp.as_str() != expected_network.hrp_str() {
        return Err(AddressError::WrongNetwork);
    }
    let bytes: Vec<u8> = parsed.byte_iter().collect();
    if bytes.len() != 49 {
        return Err(AddressError::InvalidPayloadLength);
    }
    if bytes[0] != ADDRESS_VERSION_V1 {
        return Err(AddressError::UnsupportedVersion(bytes[0]));
    }
    let canonical =
        bech32::encode::<Bech32m>(hrp, &bytes).map_err(|_| AddressError::InvalidEncoding)?;
    if !canonical.eq_ignore_ascii_case(addr) {
        return Err(AddressError::InvalidEncoding);
    }
    let mut out = [0u8; 48];
    out.copy_from_slice(&bytes[1..49]);
    Ok(Hash384(out))
}
