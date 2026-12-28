//! Network constants for the pilot and isolated public L1 testnet.

pub const PUBLIC_TESTNET: bool = cfg!(feature = "public-testnet");
pub const NETWORK_NAME: &str = if PUBLIC_TESTNET {
    "UPOW-TESTNET-1"
} else {
    "UPOW-DEVNET-0.8-A"
};
pub const FEE_QUANTUM_BYTES: usize = 4096;
pub const fn minimum_fee(framed_bytes: usize) -> u64 {
    if PUBLIC_TESTNET {
        framed_bytes.div_ceil(FEE_QUANTUM_BYTES) as u64
    } else {
        0
    }
}
pub const PROTOCOL_VERSION: u16 = 1;

pub const TX_KIND_NORMAL: u8 = 0x00;
pub const TX_KIND_COINBASE: u8 = 0x01;

/// Exact SHA3-256(ASCII("UPOW-DEVNET-0.8-A")).
pub const PILOT_CHAIN_ID_BYTES: [u8; 32] = [
    0x39, 0x19, 0x83, 0x61, 0xbc, 0x1c, 0x67, 0xfd, 0x85, 0x57, 0x70, 0xc7, 0x92, 0x38, 0xf4, 0xb8,
    0x67, 0xbc, 0x70, 0x96, 0x37, 0x86, 0x43, 0xbf, 0x82, 0xac, 0x29, 0x35, 0xb5, 0x5f, 0x21, 0xfe,
];

pub const TESTNET_CHAIN_ID_BYTES: [u8; 32] = [
    0x7a, 0x49, 0xeb, 0x71, 0xfa, 0xb8, 0x42, 0x29, 0x1c, 0x58, 0x37, 0xd8, 0xf1, 0x0, 0x2, 0x2a,
    0xfe, 0xaf, 0x95, 0xc2, 0xb2, 0x66, 0x44, 0xcf, 0xa0, 0xd, 0xd6, 0xd3, 0x6f, 0x6f, 0x80, 0x76,
];
// Historical internal symbol. All consumers must use the same compiled chain identity.
pub const DEVNET_CHAIN_ID_BYTES: [u8; 32] = if PUBLIC_TESTNET {
    TESTNET_CHAIN_ID_BYTES
} else {
    PILOT_CHAIN_ID_BYTES
};

/// Domain-separation single-byte tags (Section 4).
pub const TAG_TX_ID: u8 = 0x01;
pub const TAG_WITNESS_ID: u8 = 0x02;
pub const TAG_MERKLE_NODE: u8 = 0x03;
pub const TAG_MERKLE_ROOT: u8 = 0x04;
pub const TAG_BLOCK_ID: u8 = 0x05;
pub const TAG_OWNER: u8 = 0x06;
pub const TAG_AUTH_MSG: u8 = 0x08;

pub const TAG_POW_PREIMAGE: u8 = 0x65;
pub const TAG_POW_SALT: u8 = 0x66;
pub const TAG_POW_FINAL: u8 = 0x67;

pub const MERKLE_KIND_TX: u8 = 0x01;
pub const MERKLE_KIND_WITNESS: u8 = 0x02;

pub const OWNER_SCHEME_MLDSA44: u16 = 1;
pub const OWNER_SCHEME_TIMELOCK: u16 = 2;
pub const OWNER_SCHEME_MULTISIG: u16 = 3;
pub const OWNER_SCHEME_HTLC: u16 = 4;
pub const OWNER_SCHEME_REVOCABLE_DELAY: u16 = 5;

/// Version 2 normal transaction and coinbase (enables Timelock, k-of-n Multisig, HTLC,
/// RevocableDelay, and multi-output coinbase for P2Pool payouts).
/// Block headers and legacy v1 normal transactions/coinbase remain strictly `PROTOCOL_VERSION = 1`.
pub const TX_VERSION_V2: u16 = 2;

pub const MAX_MULTISIG_SIGNERS: usize = 16;
pub const LOCK_MODE_ABSOLUTE_HEIGHT: u8 = 0;
pub const LOCK_MODE_RELATIVE_HEIGHT: u8 = 1;
pub const HASHLOCK_ALG_SHA256: u8 = 1;
pub const HASHLOCK_ALG_SHA3_256: u8 = 2;
pub const HTLC_PREIMAGE_LEN: usize = 32;
pub const HTLC_BRANCH_CLAIM: u8 = 0;
pub const HTLC_BRANCH_REFUND: u8 = 1;
pub const REVOCABLE_BRANCH_REVOKE: u8 = 0;
pub const REVOCABLE_BRANCH_DELAYED: u8 = 1;

pub const MLDSA44_PUBLIC_KEY_LEN: usize = 1312;
pub const MLDSA44_SIGNATURE_LEN: usize = 2420;
pub const HEADER_ENCODED_LEN: usize = 234;
pub const OUTPOINT_ENCODED_LEN: usize = 52;

/// Block / transaction structural caps.
pub const MAX_BLOCK_BYTES: usize = 8_388_608; // 8 MiB incl. header
pub const MAX_NORMAL_TX_PER_BLOCK: usize = 2_048;
pub const MAX_TX_PER_BLOCK: usize = MAX_NORMAL_TX_PER_BLOCK + 1; // incl. coinbase
pub const MAX_OUTPUTS_PER_BLOCK: usize = 3_000; // incl. coinbase
pub const MAX_INPUTS_PER_BLOCK: usize = 4_096;
pub const MAX_AUTH_GROUPS_PER_BLOCK: usize = 2_048;
pub const MAX_TX_FRAME_BYTES: usize = 524_288; // 512 KiB
pub const MAX_TX_ITEMS: usize = 128; // inputs / outputs / auth groups per normal tx
pub const MAX_COINBASE_OUTPUTS: usize = 256; // v2 coinbase payout outputs (P2Pool)

/// Monetary policy (8 decimals).
pub const COIN: u64 = 100_000_000;
// On testnet this is the SQLite amount representation limit, not an issuance cap.
pub const MAX_AMOUNT: u64 = if PUBLIC_TESTNET {
    i64::MAX as u64
} else {
    NOMINAL_MAX_SUPPLY
};
/// Historical pilot cap only.
pub const NOMINAL_MAX_SUPPLY: u64 = 21_000_000 * COIN;
pub const INITIAL_SUBSIDY: u64 = if PUBLIC_TESTNET {
    1000 * COIN
} else {
    10 * COIN
};
pub const HALVING_INTERVAL: u64 = if PUBLIC_TESTNET { 525_960 } else { 1_050_000 };
pub const COINBASE_MATURITY: u64 = 100;

/// Timing & difficulty (ASERT).
pub const TARGET_BLOCK_SPACING_SECS: i128 = 120;
pub const ASERT_HALF_LIFE_SECS: i128 = 172_800;
pub const MTP_WINDOW: usize = 11;
pub const MAX_FUTURE_DRIFT_SECS: u64 = 7_200; // local soft-defer only
pub const GENESIS_TIMESTAMP: u64 = if PUBLIC_TESTNET {
    1798416000
} else {
    1_760_000_000
};

/// `PowLimit = 2^252 - 1` (big-endian 32 bytes; devnet easy start).
pub const POW_LIMIT_BYTES: [u8; 32] = [
    0x0f, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
];

/// Reference Argon2d PoW profile parameters (`UPOW-DEVNET-0.8-A`).
pub const POW_ARGON2_VERSION: u32 = 0x13;
pub const POW_ARGON2_MEMORY_KIB: u32 = 131_072; // 128 MiB
pub const POW_ARGON2_PASSES: u32 = 1;
pub const POW_ARGON2_LANES: u32 = 1;
pub const POW_ARGON2_OUTPUT_LEN: usize = 32;
