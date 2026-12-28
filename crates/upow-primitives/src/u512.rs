//! Pure, allocation-free, little-endian-limb unsigned 512-bit integer (`U512`).
//! Used for exact cumulative chainwork and ASERT intermediate arithmetic.

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct U512(pub [u64; 8]); // limbs[0] = least significant

impl U512 {
    pub const ZERO: Self = Self([0; 8]);
    pub const ONE: Self = Self([1, 0, 0, 0, 0, 0, 0, 0]);

    pub fn from_u64(v: u64) -> Self {
        Self([v, 0, 0, 0, 0, 0, 0, 0])
    }

    pub fn from_be_bytes_32(bytes: &[u8; 32]) -> Self {
        let mut limbs = [0u64; 8];
        for (i, limb) in limbs.iter_mut().enumerate().take(4) {
            let start = 24 - i * 8;
            let mut buf = [0u8; 8];
            buf.copy_from_slice(&bytes[start..start + 8]);
            *limb = u64::from_be_bytes(buf);
        }
        Self(limbs)
    }

    pub fn to_be_bytes_32_checked(&self) -> Option<[u8; 32]> {
        if self.0[4] != 0 || self.0[5] != 0 || self.0[6] != 0 || self.0[7] != 0 {
            return None;
        }
        let mut out = [0u8; 32];
        for (i, limb) in self.0.iter().enumerate().take(4) {
            let start = 24 - i * 8;
            out[start..start + 8].copy_from_slice(&limb.to_be_bytes());
        }
        Some(out)
    }

    pub fn to_be_bytes_64(&self) -> [u8; 64] {
        let mut out = [0u8; 64];
        for (i, limb) in self.0.iter().enumerate() {
            let start = 56 - i * 8;
            out[start..start + 8].copy_from_slice(&limb.to_be_bytes());
        }
        out
    }

    pub fn from_be_bytes_64(bytes: &[u8; 64]) -> Self {
        let mut limbs = [0u64; 8];
        for (i, limb) in limbs.iter_mut().enumerate() {
            let start = 56 - i * 8;
            let mut buf = [0u8; 8];
            buf.copy_from_slice(&bytes[start..start + 8]);
            *limb = u64::from_be_bytes(buf);
        }
        Self(limbs)
    }

    pub fn is_zero(&self) -> bool {
        self.0.iter().all(|&l| l == 0)
    }

    pub fn one_shl(bit: usize) -> Self {
        assert!(bit < 512);
        let mut limbs = [0u64; 8];
        limbs[bit / 64] = 1u64 << (bit % 64);
        Self(limbs)
    }

    pub fn checked_add(self, rhs: Self) -> Option<Self> {
        let mut out = [0u64; 8];
        let mut carry = 0u128;
        for i in 0..8 {
            let sum = (self.0[i] as u128) + (rhs.0[i] as u128) + carry;
            out[i] = sum as u64;
            carry = sum >> 64;
        }
        if carry != 0 {
            None
        } else {
            Some(Self(out))
        }
    }

    pub fn wrapping_sub(self, rhs: Self) -> Self {
        let mut out = [0u64; 8];
        let mut borrow = 0i128;
        for i in 0..8 {
            let diff = (self.0[i] as i128) - (rhs.0[i] as i128) - borrow;
            if diff < 0 {
                out[i] = (diff + (1i128 << 64)) as u64;
                borrow = 1;
            } else {
                out[i] = diff as u64;
                borrow = 0;
            }
        }
        Self(out)
    }

    pub fn checked_mul_u64(self, rhs: u64) -> Option<Self> {
        let mut out = [0u64; 8];
        let mut carry = 0u128;
        for i in 0..8 {
            let prod = (self.0[i] as u128) * (rhs as u128) + carry;
            out[i] = prod as u64;
            carry = prod >> 64;
        }
        if carry != 0 {
            None
        } else {
            Some(Self(out))
        }
    }

    pub fn shr_bits(self, shift: usize) -> Self {
        if shift >= 512 {
            return Self::ZERO;
        }
        let word_shift = shift / 64;
        let bit_shift = shift % 64;
        let mut out = [0u64; 8];
        for (i, slot) in out.iter_mut().enumerate().take(8 - word_shift) {
            let lo = self.0[i + word_shift] >> bit_shift;
            let hi = if bit_shift > 0 && i + word_shift + 1 < 8 {
                self.0[i + word_shift + 1] << (64 - bit_shift)
            } else {
                0
            };
            *slot = lo | hi;
        }
        Self(out)
    }

    pub fn checked_shl_bits(self, shift: usize) -> Option<Self> {
        if self.is_zero() {
            return Some(Self::ZERO);
        }
        if shift >= 512 {
            return None;
        }
        let top = self.bit_len();
        if top + shift > 512 {
            return None;
        }
        let word_shift = shift / 64;
        let bit_shift = shift % 64;
        let mut out = [0u64; 8];
        for i in word_shift..8 {
            let hi = self.0[i - word_shift] << bit_shift;
            let lo = if bit_shift > 0 && i > word_shift {
                self.0[i - word_shift - 1] >> (64 - bit_shift)
            } else {
                0
            };
            out[i] = hi | lo;
        }
        Some(Self(out))
    }

    pub fn bit_len(&self) -> usize {
        for i in (0..8).rev() {
            if self.0[i] != 0 {
                return i * 64 + (64 - self.0[i].leading_zeros() as usize);
            }
        }
        0
    }

    fn get_bit(&self, bit: usize) -> bool {
        ((self.0[bit / 64] >> (bit % 64)) & 1) == 1
    }

    fn set_bit(&mut self, bit: usize) {
        self.0[bit / 64] |= 1u64 << (bit % 64);
    }

    /// Exact unsigned integer floor division `self / denom` (panics if `denom == 0`).
    pub fn div_exact_floor(self, denom: Self) -> Self {
        assert!(!denom.is_zero(), "division by zero in U512");
        if self < denom {
            return Self::ZERO;
        }
        let mut q = Self::ZERO;
        let mut r = Self::ZERO;
        for bit in (0..self.bit_len()).rev() {
            r = r.checked_shl_bits(1).expect("remainder fits in U512");
            if self.get_bit(bit) {
                r.0[0] |= 1;
            }
            if r >= denom {
                r = r.wrapping_sub(denom);
                q.set_bit(bit);
            }
        }
        q
    }
}

impl Ord for U512 {
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        for i in (0..8).rev() {
            match self.0[i].cmp(&other.0[i]) {
                core::cmp::Ordering::Equal => continue,
                ord => return ord,
            }
        }
        core::cmp::Ordering::Equal
    }
}

impl PartialOrd for U512 {
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn u512_div_and_work_exact() {
        let one = U512::one_shl(256).div_exact_floor(U512::one_shl(256));
        assert_eq!(one, U512::ONE);
        let q = U512::from_u64(100).div_exact_floor(U512::from_u64(7));
        assert_eq!(q, U512::from_u64(14));
        let max_t = crate::Target256::POW_LIMIT;
        // 2^256 / 2^252 == 16
        assert_eq!(max_t.block_work(), Some(U512::from_u64(16)));
        assert_eq!(crate::Target256::ZERO.block_work(), None);
    }

    #[test]
    fn u512_roundtrip_64() {
        let v = U512([1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(U512::from_be_bytes_64(&v.to_be_bytes_64()), v);
    }

    #[test]
    fn u512_bit_boundaries_and_overflow_checks() {
        for bit in [0usize, 63, 64, 127, 128, 255, 256, 510, 511] {
            let v = U512::one_shl(bit);
            assert_eq!(v.bit_len(), bit + 1);
            assert_eq!(v.shr_bits(bit), U512::ONE);
            assert_eq!(U512::ONE.checked_shl_bits(bit), Some(v));
        }
        assert_eq!(U512::ONE.checked_shl_bits(512), None);
        assert_eq!(U512::one_shl(511).checked_shl_bits(1), None);
        assert_eq!(U512::one_shl(511).shr_bits(512), U512::ZERO);
        assert_eq!(U512::ZERO.checked_shl_bits(9999), Some(U512::ZERO));

        // 2^256 doesn't fit in 32 bytes; 2^256 - 1 does.
        assert_eq!(U512::one_shl(256).to_be_bytes_32_checked(), None);
        let max256 = U512::one_shl(256).wrapping_sub(U512::ONE);
        assert_eq!(max256.to_be_bytes_32_checked(), Some([0xff; 32]));

        // Max U512 overflow checks
        let max512 = U512([u64::MAX; 8]);
        assert_eq!(max512.checked_add(U512::ONE), None);
        assert_eq!(max512.checked_mul_u64(2), None);
        assert_eq!(max512.checked_mul_u64(1), Some(max512));
        assert_eq!(max512.div_exact_floor(max512), U512::ONE);

        // Minimum target (1) work == floor(2^256 / 2) == 2^255
        let mut min_t = [0u8; 32];
        min_t[31] = 1;
        assert_eq!(
            crate::Target256(min_t).block_work(),
            Some(U512::one_shl(255))
        );
    }
}
