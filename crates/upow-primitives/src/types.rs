//! Fixed-width hashes and big-endian unsigned 256-bit PoW target.

use crate::constants::{DAA_BASE_TARGET_BYTES, POW_LIMIT_BYTES};
use crate::u512::U512;
use core::fmt;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Hash256(pub [u8; 32]);

impl Hash256 {
    pub const ZERO: Self = Self([0u8; 32]);

    pub fn from_hex(s: &str) -> Result<Self, hex::FromHexError> {
        let bytes = hex::decode(s)?;
        if bytes.len() != 32 {
            return Err(hex::FromHexError::InvalidStringLength);
        }
        let mut out = [0u8; 32];
        out.copy_from_slice(&bytes);
        Ok(Self(out))
    }

    pub fn to_hex(&self) -> String {
        hex::encode(self.0)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for Hash256 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Hash256({})", hex::encode(self.0))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Hash384(pub [u8; 48]);

impl Default for Hash384 {
    fn default() -> Self {
        Self([0u8; 48])
    }
}

impl Hash384 {
    pub const ZERO: Self = Self([0u8; 48]);

    pub fn from_hex(s: &str) -> Result<Self, hex::FromHexError> {
        let bytes = hex::decode(s)?;
        if bytes.len() != 48 {
            return Err(hex::FromHexError::InvalidStringLength);
        }
        let mut out = [0u8; 48];
        out.copy_from_slice(&bytes);
        Ok(Self(out))
    }

    pub fn to_hex(&self) -> String {
        hex::encode(self.0)
    }

    pub fn as_bytes(&self) -> &[u8; 48] {
        &self.0
    }
}

impl fmt::Debug for Hash384 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Hash384({})", hex::encode(self.0))
    }
}

/// Big-endian unsigned 256-bit target (`digest_BE <= target_BE`).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Target256(pub [u8; 32]);

impl Target256 {
    pub const ZERO: Self = Self([0u8; 32]);
    pub const POW_LIMIT: Self = Self(POW_LIMIT_BYTES);
    pub const DAA_BASE_TARGET: Self = Self(DAA_BASE_TARGET_BYTES);

    pub fn from_be_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn to_be_bytes(&self) -> [u8; 32] {
        self.0
    }

    pub fn from_hex(s: &str) -> Result<Self, hex::FromHexError> {
        let h = Hash256::from_hex(s)?;
        Ok(Self(h.0))
    }

    pub fn to_hex(&self) -> String {
        hex::encode(self.0)
    }

    pub fn is_valid_within(&self, pow_limit: &Target256) -> bool {
        *self > Self::ZERO && *self <= *pow_limit
    }

    /// Returns `true` iff `uint256_BE(digest) <= uint256_BE(self)`.
    pub fn accepts_digest(&self, digest: &Hash256) -> bool {
        digest.0 <= self.0
    }

    /// Convert big-endian 32-byte target into `U512` (zero-extended high limbs).
    pub fn to_u512(&self) -> U512 {
        U512::from_be_bytes_32(&self.0)
    }

    /// Block work: `floor(2^256 / (target + 1))` computed exactly in `U512`.
    pub fn block_work(&self) -> Option<U512> {
        if *self == Self::ZERO {
            return None;
        }
        let denom = self.to_u512().checked_add(U512::ONE)?;
        let two_256 = U512::one_shl(256);
        Some(two_256.div_exact_floor(denom))
    }

    /// Relative difficulty against `POW_LIMIT` (`floor(POW_LIMIT * 10_000 / target)`).
    /// Returns `(integer_difficulty, exact_4_decimal_string)` using full-width `U512` arithmetic.
    /// Returns `None` for zero target or values exceeding `POW_LIMIT`.
    pub fn relative_difficulty(&self) -> Option<(u128, String)> {
        if !self.is_valid_within(&Self::POW_LIMIT) {
            return None;
        }
        let num = Self::POW_LIMIT.to_u512();
        let den = self.to_u512();
        let scaled = num.checked_mul_u64(10_000)?.div_exact_floor(den);
        let scaled_bytes = scaled.to_be_bytes_64();
        let scaled_u128 = u128::from_be_bytes(scaled_bytes[48..64].try_into().ok()?);
        let whole = scaled_u128 / 10_000;
        let frac = scaled_u128 % 10_000;
        Some((whole, format!("{whole}.{frac:04}")))
    }
}

impl fmt::Debug for Target256 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Target256({})", hex::encode(self.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_difficulty_reference_and_half() {
        assert_eq!(Target256::POW_LIMIT.relative_difficulty(), Some((1, "1.0000".into())));
        let half = Target256::POW_LIMIT.to_u512().shr_bits(1).to_be_bytes_32_checked().unwrap();
        let half_d = Target256(half).relative_difficulty().unwrap();
        assert_eq!(half_d.0, 2);
        assert_eq!(Target256::ZERO.relative_difficulty(), None);
    }
}
