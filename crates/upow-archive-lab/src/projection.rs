//! Candidate E1: Reversible wire-projected stream segment codec (`UPAR` v1).
//!
//! Decomposes validated canonical `Block` records into local typed streams:
//! - Local byte-equality-verified dictionaries: `dict_owners` (48 B), `dict_pks` (1,312 B),
//!   `dict_txids` (48 B), `dict_targets` (32 B).
//! - `headers_meta`: delta-coded timestamps, target dict refs, nonces, and derivation flags
//!   for `version`, `chain_id`, `height`, `parent_id` (plus optional `tx_root`/`witness_root`
//!   elision controlled by `ProjectionOpts`).
//! - `tx_bodies`: varint counts/amounts/fees/burns + owner/txid dict refs, preserving exact
//!   order, framing lengths, and endianness.
//! - `witness_refs`: per-tx auth group counts + PK dict IDs (inline literal fallback).
//! - `opaque_sigs`: contiguous 2,420-byte ML-DSA-44 signature stream with per-block seek
//!   entries (direct raw seekable OR Zstd-1 compressed for controlled ablation).
//!
//! Whole-segment raw escape (`MODE_RAW`) fires automatically whenever projected bytes >= raw bytes.

use std::collections::HashMap;

use upow_crypto::{block_id, tx_id, tx_merkle_root, witness_id, witness_merkle_root};
use upow_primitives::{
    AuthGroupWitness, Block, BlockHeader, CoinbaseBody, Hash256, Hash384, NormalTxBody, OutPoint,
    Target256, Transaction, TxBody, TxInput, TxOutput, TxWitness, HEADER_ENCODED_LEN,
    MAX_BLOCK_BYTES, MLDSA44_PUBLIC_KEY_LEN, MLDSA44_SIGNATURE_LEN, PROTOCOL_VERSION,
};

use crate::error::ArchiveError;
use crate::format::{
    checked_add_usize, checked_mul_usize, read_bytes, read_frame, read_u32_le, read_u64_le,
    read_u8, read_uvarint, read_zigzag_varint, sha3_384_hex, write_frame, write_uvarint,
    write_zigzag_varint, MAX_DICT_ENTRIES, MAX_SEGMENT_RAW_BYTES, MODE_GROUPED_ZSTD,
    MODE_PROJECTED_DIRECT_SIG, MODE_PROJECTED_ZSTD_SIG, MODE_RAW, SEG_FORMAT_VERSION,
    SEG_MAGIC_V1,
};

const SIG_LEN: usize = MLDSA44_SIGNATURE_LEN; // 2420
const PK_LEN: usize = MLDSA44_PUBLIC_KEY_LEN; // 1312

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProjectionOpts {
    pub elide_header_chain_and_version: bool,
    pub elide_cb_duplicates: bool,
    pub elide_merkle_roots: bool,
    pub use_dicts: bool,
    pub dedup_pks: bool,
    pub compress_meta_zstd: bool,
    pub compress_sigs_zstd: bool,
    pub allow_raw_escape: bool,
    pub zstd_level: i32,
}

impl ProjectionOpts {
    pub fn direct_sig_default() -> Self {
        Self {
            elide_header_chain_and_version: true,
            elide_cb_duplicates: true,
            elide_merkle_roots: false, // Keep roots inline by default for cheap header checks & fast decode
            use_dicts: true,
            dedup_pks: true,
            compress_meta_zstd: true,
            compress_sigs_zstd: false,
            allow_raw_escape: true,
            zstd_level: 1,
        }
    }

    pub fn zstd_sig_default() -> Self {
        Self {
            compress_sigs_zstd: true,
            ..Self::direct_sig_default()
        }
    }

    pub fn mode_byte(&self) -> u8 {
        if self.compress_sigs_zstd {
            MODE_PROJECTED_ZSTD_SIG
        } else {
            MODE_PROJECTED_DIRECT_SIG
        }
    }
}

#[derive(Clone, Debug)]
pub struct EncodedSegment {
    pub mode: u8,
    pub bytes: Vec<u8>,
    pub raw_bytes: usize,
    pub block_count: usize,
    pub sha3_384_hex: String,
    pub breakdown: ProjectionBreakdown,
}

#[derive(Clone, Debug, Default)]
pub struct ProjectionBreakdown {
    pub dict_owners_bytes: usize,
    pub dict_pks_bytes: usize,
    pub dict_txids_bytes: usize,
    pub dict_targets_bytes: usize,
    pub headers_meta_bytes: usize,
    pub tx_bodies_bytes: usize,
    pub witness_refs_bytes: usize,
    pub opaque_sigs_bytes: usize,
    pub seek_dir_bytes: usize,
    pub compressed_meta_bytes: usize,
    pub compressed_sigs_bytes: usize,
    pub dict_pk_count: usize,
    pub dict_pk_refs: usize,
    pub dict_owner_count: usize,
    pub dict_txid_count: usize,
    pub sig_count: usize,
}

struct ByteDict<const N: usize> {
    entries: Vec<[u8; N]>,
    map: HashMap<[u8; N], u32>,
}

impl<const N: usize> ByteDict<N> {
    fn new() -> Self {
        Self {
            entries: Vec::new(),
            map: HashMap::new(),
        }
    }

    /// Equality-verified dictionary interning (never assumes hash collision freedom).
    fn intern(&mut self, val: &[u8; N]) -> Result<u32, ArchiveError> {
        if let Some(&idx) = self.map.get(val) {
            // Explicit byte equality verification before deduplicating.
            if self.entries[idx as usize] == *val {
                return Ok(idx);
            }
        }
        if self.entries.len() >= MAX_DICT_ENTRIES {
            return Err(ArchiveError::DecompressionLimitExceeded {
                max: MAX_DICT_ENTRIES,
                got: self.entries.len() + 1,
            });
        }
        let idx = u32::try_from(self.entries.len())
            .map_err(|_| ArchiveError::ArithmeticOverflow("dict_idx"))?;
        self.entries.push(*val);
        self.map.insert(*val, idx);
        Ok(idx)
    }

    fn encode_flat(&self) -> Result<Vec<u8>, ArchiveError> {
        let mut out = Vec::with_capacity(4 + self.entries.len() * N);
        let cnt = u32::try_from(self.entries.len())
            .map_err(|_| ArchiveError::ArithmeticOverflow("dict_cnt"))?;
        out.extend_from_slice(&cnt.to_le_bytes());
        for e in &self.entries {
            out.extend_from_slice(e);
        }
        Ok(out)
    }
}

fn decode_flat_dict<const N: usize>(buf: &[u8]) -> Result<Vec<[u8; N]>, ArchiveError> {
    let mut pos = 0usize;
    let cnt = usize::try_from(read_u32_le(buf, &mut pos)?)
        .map_err(|_| ArchiveError::ArithmeticOverflow("dict_cnt"))?;
    if cnt > MAX_DICT_ENTRIES {
        return Err(ArchiveError::DecompressionLimitExceeded {
            max: MAX_DICT_ENTRIES,
            got: cnt,
        });
    }
    let need = checked_mul_usize(cnt, N, "dict_bytes")?;
    let expected = checked_add_usize(4, need, "dict_total")?;
    if buf.len() != expected {
        return Err(ArchiveError::TruncatedFrame {
            needed: expected,
            available: buf.len(),
        });
    }
    let mut out = Vec::with_capacity(cnt.min(4096));
    for _ in 0..cnt {
        let s = read_bytes(buf, &mut pos, N)?;
        let mut arr = [0u8; N];
        arr.copy_from_slice(s);
        out.push(arr);
    }
    Ok(out)
}

fn encode_raw_upar_segment(raw_blocks: &[Vec<u8>]) -> Result<EncodedSegment, ArchiveError> {
    let total_raw: usize = raw_blocks.iter().map(|b| b.len()).sum();
    let cnt = u32::try_from(raw_blocks.len())
        .map_err(|_| ArchiveError::ArithmeticOverflow("seg_blk_cnt"))?;
    // Header: magic(4) + ver(1) + mode(1) + count(4) + total_raw(4) = 14 B
    // Seek table: count * (u32 offset + u32 len) = 8 B/block
    let mut out = Vec::with_capacity(14 + raw_blocks.len() * 8 + total_raw);
    out.extend_from_slice(SEG_MAGIC_V1);
    out.push(SEG_FORMAT_VERSION);
    out.push(MODE_RAW);
    out.extend_from_slice(&cnt.to_le_bytes());
    out.extend_from_slice(
        &u32::try_from(total_raw)
            .map_err(|_| ArchiveError::ArithmeticOverflow("raw_total"))?
            .to_le_bytes(),
    );
    let mut off = 0u32;
    for b in raw_blocks {
        let l = u32::try_from(b.len()).map_err(|_| ArchiveError::ArithmeticOverflow("blk_len"))?;
        out.extend_from_slice(&off.to_le_bytes());
        out.extend_from_slice(&l.to_le_bytes());
        off = off
            .checked_add(l)
            .ok_or(ArchiveError::ArithmeticOverflow("blk_off"))?;
    }
    for b in raw_blocks {
        out.extend_from_slice(b);
    }
    let sha = sha3_384_hex(&out);
    Ok(EncodedSegment {
        mode: MODE_RAW,
        bytes: out,
        raw_bytes: total_raw,
        block_count: raw_blocks.len(),
        sha3_384_hex: sha,
        breakdown: ProjectionBreakdown {
            seek_dir_bytes: raw_blocks.len() * 8,
            ..Default::default()
        },
    })
}

pub fn encode_grouped_zstd_segment(raw_blocks: &[Vec<u8>], level: i32) -> Result<EncodedSegment, ArchiveError> {
    let total_raw: usize = raw_blocks.iter().map(|b| b.len()).sum();
    if total_raw > MAX_SEGMENT_RAW_BYTES {
        return Err(ArchiveError::DecompressionLimitExceeded {
            max: MAX_SEGMENT_RAW_BYTES,
            got: total_raw,
        });
    }
    let mut concat = Vec::with_capacity(total_raw);
    let mut lengths = Vec::with_capacity(raw_blocks.len() * 4);
    for b in raw_blocks {
        let l = u32::try_from(b.len()).map_err(|_| ArchiveError::ArithmeticOverflow("blk_len"))?;
        lengths.extend_from_slice(&l.to_le_bytes());
        concat.extend_from_slice(b);
    }
    let comp = zstd::bulk::compress(&concat, level).map_err(|e| ArchiveError::Zstd(e.to_string()))?;
    // If compression expands, fall back cleanly to MODE_RAW
    let raw_seg = encode_raw_upar_segment(raw_blocks)?;
    let cnt = u32::try_from(raw_blocks.len())
        .map_err(|_| ArchiveError::ArithmeticOverflow("seg_blk_cnt"))?;
    let mut out = Vec::with_capacity(14 + lengths.len() + 4 + comp.len());
    out.extend_from_slice(SEG_MAGIC_V1);
    out.push(SEG_FORMAT_VERSION);
    out.push(MODE_GROUPED_ZSTD);
    out.extend_from_slice(&cnt.to_le_bytes());
    out.extend_from_slice(
        &u32::try_from(total_raw)
            .map_err(|_| ArchiveError::ArithmeticOverflow("raw_total"))?
            .to_le_bytes(),
    );
    out.extend_from_slice(&lengths);
    write_frame(&mut out, &comp)?;
    if out.len() >= raw_seg.bytes.len() {
        return Ok(raw_seg);
    }
    let sha = sha3_384_hex(&out);
    Ok(EncodedSegment {
        mode: MODE_GROUPED_ZSTD,
        bytes: out,
        raw_bytes: total_raw,
        block_count: raw_blocks.len(),
        sha3_384_hex: sha,
        breakdown: ProjectionBreakdown {
            seek_dir_bytes: lengths.len(),
            compressed_meta_bytes: comp.len(),
            ..Default::default()
        },
    })
}

pub fn encode_projected_segment(
    raw_blocks: &[Vec<u8>],
    opts: ProjectionOpts,
) -> Result<EncodedSegment, ArchiveError> {
    let total_raw: usize = raw_blocks.iter().map(|b| b.len()).sum();
    if total_raw > MAX_SEGMENT_RAW_BYTES {
        return Err(ArchiveError::DecompressionLimitExceeded {
            max: MAX_SEGMENT_RAW_BYTES,
            got: total_raw,
        });
    }
    if raw_blocks.is_empty() {
        return encode_raw_upar_segment(raw_blocks);
    }

    let mut dict_owners = ByteDict::<48>::new();
    let mut dict_pks = ByteDict::<PK_LEN>::new();
    let mut dict_txids = ByteDict::<48>::new();
    let mut dict_targets = ByteDict::<32>::new();

    let mut headers_meta = Vec::with_capacity(raw_blocks.len() * 128);
    let mut tx_bodies = Vec::with_capacity(total_raw / 4);
    let mut witness_refs = Vec::with_capacity(raw_blocks.len() * 16);
    let mut opaque_sigs = Vec::new();
    // Per-block seek table inside opaque_sigs: (sig_start_idx: u32, sig_count: u32)
    let mut sig_seek_dir = Vec::with_capacity(raw_blocks.len() * 8);

    let mut first_chain_id: Option<[u8; 32]> = None;
    let mut prev_height: Option<u64> = None;
    let mut prev_ts: Option<u64> = None;
    let mut prev_block_id: Option<[u8; 48]> = None;
    let mut pk_refs_total = 0usize;
    let mut sig_total = 0u32;

    for raw in raw_blocks {
        let blk = Block::decode(raw)?;
        let hdr = &blk.header;
        let hdr_enc = hdr.encode();
        let cur_bid = block_id(&hdr_enc).0;

        let mut flags = 0u8;
        let chain_ok = match first_chain_id {
            None => {
                first_chain_id = Some(hdr.chain_id.0);
                false
            }
            Some(c) => c == hdr.chain_id.0,
        };
        let ver_elided = opts.elide_header_chain_and_version && hdr.version == PROTOCOL_VERSION;
        let chain_elided = opts.elide_header_chain_and_version && chain_ok;
        let height_elided = opts.elide_header_chain_and_version
            && prev_height.map(|p| p.checked_add(1) == Some(hdr.height)).unwrap_or(false);
        let parent_elided = opts.elide_header_chain_and_version
            && prev_block_id.map(|p| p == hdr.parent_id.0).unwrap_or(false);
        let ts_delta = prev_ts.is_some();
        let roots_elided = opts.elide_merkle_roots;

        if ver_elided {
            flags |= 1 << 0;
        }
        if chain_elided {
            flags |= 1 << 1;
        }
        if height_elided {
            flags |= 1 << 2;
        }
        if parent_elided {
            flags |= 1 << 3;
        }
        if ts_delta {
            flags |= 1 << 4;
        }
        if roots_elided {
            flags |= 1 << 5;
        }
        if opts.use_dicts {
            flags |= 1 << 6;
        }
        headers_meta.push(flags);

        if !ver_elided {
            headers_meta.extend_from_slice(&hdr.version.to_le_bytes());
        }
        if !chain_elided {
            headers_meta.extend_from_slice(&hdr.chain_id.0);
        }
        if !height_elided {
            write_uvarint(&mut headers_meta, hdr.height);
        }
        if ts_delta {
            let d = i128::from(hdr.timestamp) - i128::from(prev_ts.unwrap());
            write_zigzag_varint(&mut headers_meta, d);
        } else {
            headers_meta.extend_from_slice(&hdr.timestamp.to_le_bytes());
        }
        if !parent_elided {
            headers_meta.extend_from_slice(&hdr.parent_id.0);
        }
        if !roots_elided {
            headers_meta.extend_from_slice(&hdr.tx_root.0);
            headers_meta.extend_from_slice(&hdr.witness_root.0);
        }
        if opts.use_dicts {
            let tidx = dict_targets.intern(&hdr.target.0)?;
            write_uvarint(&mut headers_meta, u64::from(tidx));
        } else {
            headers_meta.extend_from_slice(&hdr.target.0);
        }
        headers_meta.extend_from_slice(&hdr.nonce.to_le_bytes());

        // Encode transactions
        let blk_sig_start = sig_total;
        write_uvarint(&mut tx_bodies, blk.transactions.len() as u64);
        for tx in &blk.transactions {
            match &tx.body {
                TxBody::Coinbase(cb) => {
                    if cb.version == upow_primitives::TX_VERSION_V2 || cb.outputs.len() > 1 {
                        return Err(ArchiveError::UnsupportedVersion(u32::from(cb.version)));
                    }
                    tx_bodies.push(1u8); // coinbase
                    let mut cflags = 0u8;
                    let c_ver = opts.elide_cb_duplicates && cb.version == hdr.version;
                    let c_chain = opts.elide_cb_duplicates && cb.chain_id == hdr.chain_id;
                    let c_h = opts.elide_cb_duplicates && cb.height == hdr.height;
                    let c_p = opts.elide_cb_duplicates && cb.parent_id == hdr.parent_id;
                    let c_en0 = opts.elide_cb_duplicates && cb.extra_nonce == 0;
                    let c_fee0 = opts.elide_cb_duplicates && cb.claimed_fee == 0;
                    let cb_out = cb.outputs.first();
                    let c_has_out = cb_out.is_some();
                    if c_ver { cflags |= 1 << 0; }
                    if c_chain { cflags |= 1 << 1; }
                    if c_h { cflags |= 1 << 2; }
                    if c_p { cflags |= 1 << 3; }
                    if c_en0 { cflags |= 1 << 4; }
                    if c_fee0 { cflags |= 1 << 5; }
                    if c_has_out { cflags |= 1 << 6; }
                    tx_bodies.push(cflags);
                    if !c_ver { tx_bodies.extend_from_slice(&cb.version.to_le_bytes()); }
                    if !c_chain { tx_bodies.extend_from_slice(&cb.chain_id.0); }
                    if !c_h { write_uvarint(&mut tx_bodies, cb.height); }
                    if !c_p { tx_bodies.extend_from_slice(&cb.parent_id.0); }
                    if !c_en0 { write_uvarint(&mut tx_bodies, cb.extra_nonce); }
                    write_uvarint(&mut tx_bodies, cb.claimed_subsidy);
                    if !c_fee0 { write_uvarint(&mut tx_bodies, cb.claimed_fee); }
                    if let Some(o) = cb_out {
                        let out_matches_sub =
                            opts.elide_cb_duplicates && o.amount == cb.claimed_subsidy.saturating_add(cb.claimed_fee);
                        if out_matches_sub {
                            tx_bodies.push(1);
                        } else {
                            tx_bodies.push(0);
                            write_uvarint(&mut tx_bodies, o.amount);
                        }
                        if opts.use_dicts {
                            let oidx = dict_owners.intern(&o.owner.0)?;
                            write_uvarint(&mut tx_bodies, u64::from(oidx));
                        } else {
                            tx_bodies.extend_from_slice(&o.owner.0);
                        }
                    }
                }
                TxBody::Normal(nb) => {
                    tx_bodies.push(0u8); // normal tx
                    let mut nflags = 0u8;
                    let n_ver = opts.elide_header_chain_and_version && nb.version == hdr.version;
                    let n_chain = opts.elide_header_chain_and_version && nb.chain_id == hdr.chain_id;
                    let n_burn0 = nb.burn == 0;
                    if n_ver { nflags |= 1 << 0; }
                    if n_chain { nflags |= 1 << 1; }
                    if n_burn0 { nflags |= 1 << 2; }
                    tx_bodies.push(nflags);
                    if !n_ver { tx_bodies.extend_from_slice(&nb.version.to_le_bytes()); }
                    if !n_chain { tx_bodies.extend_from_slice(&nb.chain_id.0); }
                    write_uvarint(&mut tx_bodies, nb.inputs.len() as u64);
                    for inp in &nb.inputs {
                        if opts.use_dicts {
                            let tidx = dict_txids.intern(&inp.outpoint.txid.0)?;
                            write_uvarint(&mut tx_bodies, u64::from(tidx));
                        } else {
                            tx_bodies.extend_from_slice(&inp.outpoint.txid.0);
                        }
                        write_uvarint(&mut tx_bodies, u64::from(inp.outpoint.output_index));
                        write_uvarint(&mut tx_bodies, u64::from(inp.auth_group_index));
                    }
                    write_uvarint(&mut tx_bodies, nb.outputs.len() as u64);
                    for out in &nb.outputs {
                        write_uvarint(&mut tx_bodies, out.amount);
                        if opts.use_dicts {
                            let oidx = dict_owners.intern(&out.owner.0)?;
                            write_uvarint(&mut tx_bodies, u64::from(oidx));
                        } else {
                            tx_bodies.extend_from_slice(&out.owner.0);
                        }
                    }
                    write_uvarint(&mut tx_bodies, nb.fee);
                    if !n_burn0 {
                        write_uvarint(&mut tx_bodies, nb.burn);
                    }
                    // Witness refs + contiguous opaque signatures (v1 only; v2 falls back cleanly)
                    if nb.version != PROTOCOL_VERSION || !tx.witness.extended.is_empty() {
                        return Err(ArchiveError::UnsupportedVersion(u32::from(nb.version)));
                    }
                    write_uvarint(&mut witness_refs, tx.witness.groups.len() as u64);
                    for g in &tx.witness.groups {
                        pk_refs_total += 1;
                        if opts.dedup_pks {
                            let pidx = dict_pks.intern(&g.public_key)?;
                            write_uvarint(&mut witness_refs, u64::from(pidx));
                        } else {
                            witness_refs.extend_from_slice(&g.public_key);
                        }
                        opaque_sigs.extend_from_slice(&g.signature);
                        sig_total = sig_total
                            .checked_add(1)
                            .ok_or(ArchiveError::ArithmeticOverflow("sig_total"))?;
                    }
                }
            }
        }
        let blk_sig_cnt = sig_total - blk_sig_start;
        sig_seek_dir.extend_from_slice(&blk_sig_start.to_le_bytes());
        sig_seek_dir.extend_from_slice(&blk_sig_cnt.to_le_bytes());

        prev_height = Some(hdr.height);
        prev_ts = Some(hdr.timestamp);
        prev_block_id = Some(cur_bid);
    }

    let d_own = dict_owners.encode_flat()?;
    let d_pk = dict_pks.encode_flat()?;
    let d_tx = dict_txids.encode_flat()?;
    let d_tgt = dict_targets.encode_flat()?;

    // Assemble metadata bundle (all dictionaries + headers_meta + tx_bodies + witness_refs + sig_seek_dir)
    let mut meta_bundle = Vec::new();
    meta_bundle.push(u8::from(opts.use_dicts));
    meta_bundle.push(u8::from(opts.dedup_pks));
    meta_bundle.push(u8::from(opts.elide_merkle_roots));
    write_frame(&mut meta_bundle, &d_own)?;
    write_frame(&mut meta_bundle, &d_pk)?;
    write_frame(&mut meta_bundle, &d_tx)?;
    write_frame(&mut meta_bundle, &d_tgt)?;
    write_frame(&mut meta_bundle, &headers_meta)?;
    write_frame(&mut meta_bundle, &tx_bodies)?;
    write_frame(&mut meta_bundle, &witness_refs)?;
    write_frame(&mut meta_bundle, &sig_seek_dir)?;

    let (meta_stored, meta_is_zstd) = if opts.compress_meta_zstd {
        let c = zstd::bulk::compress(&meta_bundle, opts.zstd_level)
            .map_err(|e| ArchiveError::Zstd(e.to_string()))?;
        if c.len() < meta_bundle.len() {
            (c, true)
        } else {
            (meta_bundle.clone(), false)
        }
    } else {
        (meta_bundle.clone(), false)
    };

    let (sig_stored, sig_is_zstd) = if opts.compress_sigs_zstd && !opaque_sigs.is_empty() {
        let c = zstd::bulk::compress(&opaque_sigs, opts.zstd_level)
            .map_err(|e| ArchiveError::Zstd(e.to_string()))?;
        if c.len() < opaque_sigs.len() {
            (c, true)
        } else {
            (opaque_sigs.clone(), false)
        }
    } else {
        (opaque_sigs.clone(), false)
    };

    let cnt = u32::try_from(raw_blocks.len())
        .map_err(|_| ArchiveError::ArithmeticOverflow("seg_blk_cnt"))?;
    let mut out = Vec::with_capacity(20 + meta_stored.len() + sig_stored.len());
    out.extend_from_slice(SEG_MAGIC_V1);
    out.push(SEG_FORMAT_VERSION);
    out.push(opts.mode_byte());
    out.extend_from_slice(&cnt.to_le_bytes());
    out.extend_from_slice(
        &u32::try_from(total_raw)
            .map_err(|_| ArchiveError::ArithmeticOverflow("raw_total"))?
            .to_le_bytes(),
    );
    let mut stream_flags = 0u8;
    if meta_is_zstd { stream_flags |= 1 << 0; }
    if sig_is_zstd { stream_flags |= 1 << 1; }
    out.push(stream_flags);
    out.extend_from_slice(
        &u32::try_from(meta_bundle.len())
            .map_err(|_| ArchiveError::ArithmeticOverflow("meta_raw_len"))?
            .to_le_bytes(),
    );
    out.extend_from_slice(
        &u32::try_from(opaque_sigs.len())
            .map_err(|_| ArchiveError::ArithmeticOverflow("sig_raw_len"))?
            .to_le_bytes(),
    );
    write_frame(&mut out, &meta_stored)?;
    write_frame(&mut out, &sig_stored)?;

    let bd = ProjectionBreakdown {
        dict_owners_bytes: d_own.len(),
        dict_pks_bytes: d_pk.len(),
        dict_txids_bytes: d_tx.len(),
        dict_targets_bytes: d_tgt.len(),
        headers_meta_bytes: headers_meta.len(),
        tx_bodies_bytes: tx_bodies.len(),
        witness_refs_bytes: witness_refs.len(),
        opaque_sigs_bytes: opaque_sigs.len(),
        seek_dir_bytes: sig_seek_dir.len(),
        compressed_meta_bytes: meta_stored.len(),
        compressed_sigs_bytes: sig_stored.len(),
        dict_pk_count: dict_pks.entries.len(),
        dict_pk_refs: pk_refs_total,
        dict_owner_count: dict_owners.entries.len(),
        dict_txid_count: dict_txids.entries.len(),
        sig_count: sig_total as usize,
    };

    if opts.allow_raw_escape {
        let raw_seg = encode_raw_upar_segment(raw_blocks)?;
        if out.len() >= raw_seg.bytes.len() {
            return Ok(raw_seg);
        }
    }

    let sha = sha3_384_hex(&out);
    Ok(EncodedSegment {
        mode: opts.mode_byte(),
        bytes: out,
        raw_bytes: total_raw,
        block_count: raw_blocks.len(),
        sha3_384_hex: sha,
        breakdown: bd,
    })
}

/// Strictly bounded segment decoder returning canonical raw wire block byte vectors.
pub fn decode_segment(buf: &[u8]) -> Result<Vec<Vec<u8>>, ArchiveError> {
    if buf.len() < 14 {
        return Err(ArchiveError::TruncatedFrame {
            needed: 14,
            available: buf.len(),
        });
    }
    let mut pos = 0usize;
    let magic = read_bytes(buf, &mut pos, 4)?;
    if magic != SEG_MAGIC_V1 {
        return Err(ArchiveError::BadMagic);
    }
    let ver = read_u8(buf, &mut pos)?;
    if ver != SEG_FORMAT_VERSION {
        return Err(ArchiveError::UnsupportedVersion(u32::from(ver)));
    }
    let mode = read_u8(buf, &mut pos)?;
    let count = usize::try_from(read_u32_le(buf, &mut pos)?)
        .map_err(|_| ArchiveError::ArithmeticOverflow("seg_count"))?;
    let total_raw = usize::try_from(read_u32_le(buf, &mut pos)?)
        .map_err(|_| ArchiveError::ArithmeticOverflow("total_raw"))?;
    if total_raw > MAX_SEGMENT_RAW_BYTES {
        return Err(ArchiveError::DecompressionLimitExceeded {
            max: MAX_SEGMENT_RAW_BYTES,
            got: total_raw,
        });
    }

    match mode {
        MODE_RAW => {
            let dir_bytes = checked_mul_usize(count, 8, "raw_seek_dir")?;
            let dir_slice = read_bytes(buf, &mut pos, dir_bytes)?;
            let payload = read_bytes(buf, &mut pos, total_raw)?;
            if pos != buf.len() {
                return Err(ArchiveError::TrailingBytes(buf.len() - pos));
            }
            let mut blocks = Vec::with_capacity(count.min(512));
            let mut expected_off = 0usize;
            for i in 0..count {
                let off = u32::from_le_bytes(dir_slice[i * 8..i * 8 + 4].try_into().unwrap()) as usize;
                let len = u32::from_le_bytes(dir_slice[i * 8 + 4..i * 8 + 8].try_into().unwrap()) as usize;
                if off != expected_off || checked_add_usize(off, len, "raw_off_end")? > total_raw {
                    return Err(ArchiveError::OffsetOverlap(format!(
                        "raw segment block {i} offset={off} len={len} expected={expected_off}"
                    )));
                }
                if len > MAX_BLOCK_BYTES {
                    return Err(ArchiveError::DecompressionLimitExceeded {
                        max: MAX_BLOCK_BYTES,
                        got: len,
                    });
                }
                blocks.push(payload[off..off + len].to_vec());
                expected_off += len;
            }
            if expected_off != total_raw {
                return Err(ArchiveError::OffsetOverlap("raw segment length mismatch".into()));
            }
            Ok(blocks)
        }
        MODE_GROUPED_ZSTD => {
            let len_bytes = checked_mul_usize(count, 4, "grp_lengths")?;
            let len_slice = read_bytes(buf, &mut pos, len_bytes)?;
            let comp = read_frame(buf, &mut pos, MAX_SEGMENT_RAW_BYTES + 65536)?;
            if pos != buf.len() {
                return Err(ArchiveError::TrailingBytes(buf.len() - pos));
            }
            let decomp = zstd::bulk::decompress(comp, total_raw)
                .map_err(|e| ArchiveError::Zstd(e.to_string()))?;
            if decomp.len() != total_raw {
                return Err(ArchiveError::DecompressionLimitExceeded {
                    max: total_raw,
                    got: decomp.len(),
                });
            }
            let mut blocks = Vec::with_capacity(count.min(512));
            let mut off = 0usize;
            for i in 0..count {
                let l = u32::from_le_bytes(len_slice[i * 4..i * 4 + 4].try_into().unwrap()) as usize;
                let end = checked_add_usize(off, l, "grp_off_end")?;
                if end > decomp.len() {
                    return Err(ArchiveError::OffsetOverlap(format!(
                        "grouped block {i} end {end} > {}",
                        decomp.len()
                    )));
                }
                blocks.push(decomp[off..end].to_vec());
                off = end;
            }
            if off != total_raw {
                return Err(ArchiveError::OffsetOverlap("grouped total mismatch".into()));
            }
            Ok(blocks)
        }
        MODE_PROJECTED_DIRECT_SIG | MODE_PROJECTED_ZSTD_SIG => {
            decode_projected_inner(buf, pos, count, total_raw)
        }
        other => Err(ArchiveError::UnsupportedMode(other)),
    }
}

/// Fast single-block seek on raw segment (reads only the target block slice).
/// For grouped/projected segments, decodes the bounded segment and returns `local_idx`.
pub fn decode_single_block_from_segment(buf: &[u8], local_idx: usize) -> Result<Vec<u8>, ArchiveError> {
    if buf.len() < 14 {
        return Err(ArchiveError::TruncatedFrame {
            needed: 14,
            available: buf.len(),
        });
    }
    if &buf[0..4] != SEG_MAGIC_V1 {
        return Err(ArchiveError::BadMagic);
    }
    let ver = buf[4];
    if ver != SEG_FORMAT_VERSION {
        return Err(ArchiveError::UnsupportedVersion(u32::from(ver)));
    }
    let mode = buf[5];
    let count = u32::from_le_bytes(buf[6..10].try_into().unwrap()) as usize;
    let total_raw = u32::from_le_bytes(buf[10..14].try_into().unwrap()) as usize;
    if local_idx >= count {
        return Err(ArchiveError::NotFound(format!("local_idx {local_idx} >= {count}")));
    }
    if mode == MODE_RAW {
        let dir_start = 14usize;
        let payload_start = checked_add_usize(dir_start, checked_mul_usize(count, 8, "raw_dir")?, "raw_pay")?;
        let epos = dir_start + local_idx * 8;
        if epos + 8 > buf.len() || payload_start + total_raw != buf.len() {
            return Err(ArchiveError::TruncatedFrame {
                needed: payload_start + total_raw,
                available: buf.len(),
            });
        }
        let off = u32::from_le_bytes(buf[epos..epos + 4].try_into().unwrap()) as usize;
        let len = u32::from_le_bytes(buf[epos + 4..epos + 8].try_into().unwrap()) as usize;
        if checked_add_usize(off, len, "raw_seek_end")? > total_raw {
            return Err(ArchiveError::OffsetOverlap("raw single seek out of bounds".into()));
        }
        return Ok(buf[payload_start + off..payload_start + off + len].to_vec());
    }
    let mut blocks = decode_segment(buf)?;
    Ok(blocks.swap_remove(local_idx))
}

fn decode_projected_inner(
    buf: &[u8],
    mut pos: usize,
    count: usize,
    total_raw: usize,
) -> Result<Vec<Vec<u8>>, ArchiveError> {
    let stream_flags = read_u8(buf, &mut pos)?;
    let meta_is_zstd = (stream_flags & (1 << 0)) != 0;
    let sig_is_zstd = (stream_flags & (1 << 1)) != 0;
    let meta_raw_len = usize::try_from(read_u32_le(buf, &mut pos)?)
        .map_err(|_| ArchiveError::ArithmeticOverflow("meta_raw_len"))?;
    let sig_raw_len = usize::try_from(read_u32_le(buf, &mut pos)?)
        .map_err(|_| ArchiveError::ArithmeticOverflow("sig_raw_len"))?;
    if meta_raw_len > MAX_SEGMENT_RAW_BYTES || sig_raw_len > MAX_SEGMENT_RAW_BYTES {
        return Err(ArchiveError::DecompressionLimitExceeded {
            max: MAX_SEGMENT_RAW_BYTES,
            got: meta_raw_len.max(sig_raw_len),
        });
    }
    let meta_stored = read_frame(buf, &mut pos, MAX_SEGMENT_RAW_BYTES + 65536)?;
    let sig_stored = read_frame(buf, &mut pos, MAX_SEGMENT_RAW_BYTES + 65536)?;
    if pos != buf.len() {
        return Err(ArchiveError::TrailingBytes(buf.len() - pos));
    }

    let meta_bundle = if meta_is_zstd {
        zstd::bulk::decompress(meta_stored, meta_raw_len)
            .map_err(|e| ArchiveError::Zstd(e.to_string()))?
    } else {
        meta_stored.to_vec()
    };
    if meta_bundle.len() != meta_raw_len {
        return Err(ArchiveError::DecompressionLimitExceeded {
            max: meta_raw_len,
            got: meta_bundle.len(),
        });
    }
    let opaque_sigs = if sig_is_zstd {
        zstd::bulk::decompress(sig_stored, sig_raw_len)
            .map_err(|e| ArchiveError::Zstd(e.to_string()))?
    } else {
        sig_stored.to_vec()
    };
    if opaque_sigs.len() != sig_raw_len || opaque_sigs.len() % SIG_LEN != 0 {
        return Err(ArchiveError::Corruption("opaque signature stream length mismatch".into()));
    }

    let mut mp = 0usize;
    let use_dicts = read_u8(&meta_bundle, &mut mp)? != 0;
    let dedup_pks = read_u8(&meta_bundle, &mut mp)? != 0;
    let _elide_roots = read_u8(&meta_bundle, &mut mp)? != 0;
    let dict_owners = decode_flat_dict::<48>(read_frame(&meta_bundle, &mut mp, MAX_SEGMENT_RAW_BYTES)?)?;
    let dict_pks = decode_flat_dict::<PK_LEN>(read_frame(&meta_bundle, &mut mp, MAX_SEGMENT_RAW_BYTES)?)?;
    let dict_txids = decode_flat_dict::<48>(read_frame(&meta_bundle, &mut mp, MAX_SEGMENT_RAW_BYTES)?)?;
    let dict_targets = decode_flat_dict::<32>(read_frame(&meta_bundle, &mut mp, MAX_SEGMENT_RAW_BYTES)?)?;
    let headers_meta = read_frame(&meta_bundle, &mut mp, MAX_SEGMENT_RAW_BYTES)?;
    let tx_bodies = read_frame(&meta_bundle, &mut mp, MAX_SEGMENT_RAW_BYTES)?;
    let witness_refs = read_frame(&meta_bundle, &mut mp, MAX_SEGMENT_RAW_BYTES)?;
    let sig_seek_dir = read_frame(&meta_bundle, &mut mp, MAX_SEGMENT_RAW_BYTES)?;
    if mp != meta_bundle.len() {
        return Err(ArchiveError::TrailingBytes(meta_bundle.len() - mp));
    }
    let expected_seek = checked_mul_usize(count, 8, "sig_seek_dir")?;
    if sig_seek_dir.len() != expected_seek {
        return Err(ArchiveError::Corruption("sig_seek_dir size mismatch".into()));
    }

    let mut hp = 0usize;
    let mut bp = 0usize;
    let mut wp = 0usize;
    let mut first_chain_id: Option<[u8; 32]> = None;
    let mut prev_height: Option<u64> = None;
    let mut prev_ts: Option<u64> = None;
    let mut prev_bid: Option<[u8; 48]> = None;
    let mut total_decoded = 0usize;
    let mut blocks = Vec::with_capacity(count.min(512));

    for i in 0..count {
        let flags = read_u8(headers_meta, &mut hp)?;
        let ver_elided = (flags & (1 << 0)) != 0;
        let chain_elided = (flags & (1 << 1)) != 0;
        let height_elided = (flags & (1 << 2)) != 0;
        let parent_elided = (flags & (1 << 3)) != 0;
        let ts_delta = (flags & (1 << 4)) != 0;
        let roots_elided = (flags & (1 << 5)) != 0;
        let hdr_uses_dicts = (flags & (1 << 6)) != 0 || use_dicts;

        let version = if ver_elided {
            PROTOCOL_VERSION
        } else {
            let s = read_bytes(headers_meta, &mut hp, 2)?;
            u16::from_le_bytes(s.try_into().unwrap())
        };
        let chain_id = if chain_elided {
            Hash256(first_chain_id.ok_or_else(|| ArchiveError::InvalidReference("missing first chain_id".into()))?)
        } else {
            let mut c = [0u8; 32];
            c.copy_from_slice(read_bytes(headers_meta, &mut hp, 32)?);
            if first_chain_id.is_none() {
                first_chain_id = Some(c);
            }
            Hash256(c)
        };
        let height = if height_elided {
            prev_height
                .and_then(|h| h.checked_add(1))
                .ok_or_else(|| ArchiveError::InvalidReference("missing prev height".into()))?
        } else {
            read_uvarint(headers_meta, &mut hp)?
        };
        let timestamp = if ts_delta {
            let pt = prev_ts.ok_or_else(|| ArchiveError::InvalidReference("missing prev ts".into()))?;
            let d = read_zigzag_varint(headers_meta, &mut hp)?;
            let v = i128::from(pt)
                .checked_add(d)
                .ok_or(ArchiveError::ArithmeticOverflow("ts_delta"))?;
            u64::try_from(v).map_err(|_| ArchiveError::ArithmeticOverflow("ts_u64"))?
        } else {
            read_u64_le(headers_meta, &mut hp)?
        };
        let parent_id = if parent_elided {
            Hash384(prev_bid.ok_or_else(|| ArchiveError::InvalidReference("missing prev bid".into()))?)
        } else {
            let mut p = [0u8; 48];
            p.copy_from_slice(read_bytes(headers_meta, &mut hp, 48)?);
            Hash384(p)
        };
        let (tx_root_opt, wit_root_opt) = if roots_elided {
            (None, None)
        } else {
            let mut tr = [0u8; 48];
            let mut wr = [0u8; 48];
            tr.copy_from_slice(read_bytes(headers_meta, &mut hp, 48)?);
            wr.copy_from_slice(read_bytes(headers_meta, &mut hp, 48)?);
            (Some(Hash384(tr)), Some(Hash384(wr)))
        };
        let target = if hdr_uses_dicts {
            let tidx = usize::try_from(read_uvarint(headers_meta, &mut hp)?)
                .map_err(|_| ArchiveError::ArithmeticOverflow("tgt_idx"))?;
            let arr = dict_targets
                .get(tidx)
                .ok_or_else(|| ArchiveError::InvalidReference("target dict idx OOB".into()))?;
            Target256(*arr)
        } else {
            let mut t = [0u8; 32];
            t.copy_from_slice(read_bytes(headers_meta, &mut hp, 32)?);
            Target256(t)
        };
        let nonce = read_u64_le(headers_meta, &mut hp)?;

        let blk_sig_start =
            u32::from_le_bytes(sig_seek_dir[i * 8..i * 8 + 4].try_into().unwrap()) as usize;
        let blk_sig_cnt =
            u32::from_le_bytes(sig_seek_dir[i * 8 + 4..i * 8 + 8].try_into().unwrap()) as usize;
        let mut sig_cursor = blk_sig_start;
        let blk_sig_end = checked_add_usize(blk_sig_start, blk_sig_cnt, "blk_sig_end")?;
        if checked_mul_usize(blk_sig_end, SIG_LEN, "sig_byte_end")? > opaque_sigs.len() {
            return Err(ArchiveError::OffsetOverlap("sig seek out of bounds".into()));
        }

        let tx_cnt = usize::try_from(read_uvarint(tx_bodies, &mut bp)?)
            .map_err(|_| ArchiveError::ArithmeticOverflow("tx_cnt"))?;
        if tx_cnt > upow_primitives::MAX_TX_PER_BLOCK {
            return Err(ArchiveError::DecompressionLimitExceeded {
                max: upow_primitives::MAX_TX_PER_BLOCK,
                got: tx_cnt,
            });
        }
        let mut txs = Vec::with_capacity(tx_cnt.min(64));
        for _ in 0..tx_cnt {
            let kind = read_u8(tx_bodies, &mut bp)?;
            match kind {
                1 => {
                    let cf = read_u8(tx_bodies, &mut bp)?;
                    let c_ver = if (cf & (1 << 0)) != 0 {
                        version
                    } else {
                        u16::from_le_bytes(read_bytes(tx_bodies, &mut bp, 2)?.try_into().unwrap())
                    };
                    let c_chain = if (cf & (1 << 1)) != 0 {
                        chain_id
                    } else {
                        let mut c = [0u8; 32];
                        c.copy_from_slice(read_bytes(tx_bodies, &mut bp, 32)?);
                        Hash256(c)
                    };
                    let c_h = if (cf & (1 << 2)) != 0 {
                        height
                    } else {
                        read_uvarint(tx_bodies, &mut bp)?
                    };
                    let c_p = if (cf & (1 << 3)) != 0 {
                        parent_id
                    } else {
                        let mut p = [0u8; 48];
                        p.copy_from_slice(read_bytes(tx_bodies, &mut bp, 48)?);
                        Hash384(p)
                    };
                    let extra_nonce = if (cf & (1 << 4)) != 0 {
                        0
                    } else {
                        read_uvarint(tx_bodies, &mut bp)?
                    };
                    let claimed_subsidy = read_uvarint(tx_bodies, &mut bp)?;
                    let claimed_fee = if (cf & (1 << 5)) != 0 {
                        0
                    } else {
                        read_uvarint(tx_bodies, &mut bp)?
                    };
                    let output = if (cf & (1 << 6)) != 0 {
                        let eq_sub = read_u8(tx_bodies, &mut bp)? != 0;
                        let amount = if eq_sub {
                            claimed_subsidy.saturating_add(claimed_fee)
                        } else {
                            read_uvarint(tx_bodies, &mut bp)?
                        };
                        let owner = if use_dicts {
                            let oidx = usize::try_from(read_uvarint(tx_bodies, &mut bp)?)
                                .map_err(|_| ArchiveError::ArithmeticOverflow("owner_idx"))?;
                            Hash384(
                                *dict_owners
                                    .get(oidx)
                                    .ok_or_else(|| ArchiveError::InvalidReference("owner dict OOB".into()))?,
                            )
                        } else {
                            let mut o = [0u8; 48];
                            o.copy_from_slice(read_bytes(tx_bodies, &mut bp, 48)?);
                            Hash384(o)
                        };
                        Some(TxOutput { amount, owner })
                    } else {
                        None
                    };
                    txs.push(Transaction {
                        body: TxBody::Coinbase(CoinbaseBody {
                            version: c_ver,
                            chain_id: c_chain,
                            height: c_h,
                            parent_id: c_p,
                            extra_nonce,
                            claimed_subsidy,
                            claimed_fee,
                            outputs: output.into_iter().collect(),
                        }),
                        witness: TxWitness::empty(),
                    });
                }
                0 => {
                    let nf = read_u8(tx_bodies, &mut bp)?;
                    let n_ver = if (nf & (1 << 0)) != 0 {
                        version
                    } else {
                        u16::from_le_bytes(read_bytes(tx_bodies, &mut bp, 2)?.try_into().unwrap())
                    };
                    let n_chain = if (nf & (1 << 1)) != 0 {
                        chain_id
                    } else {
                        let mut c = [0u8; 32];
                        c.copy_from_slice(read_bytes(tx_bodies, &mut bp, 32)?);
                        Hash256(c)
                    };
                    let in_cnt = usize::try_from(read_uvarint(tx_bodies, &mut bp)?)
                        .map_err(|_| ArchiveError::ArithmeticOverflow("in_cnt"))?;
                    if in_cnt > upow_primitives::MAX_TX_ITEMS {
                        return Err(ArchiveError::DecompressionLimitExceeded {
                            max: upow_primitives::MAX_TX_ITEMS,
                            got: in_cnt,
                        });
                    }
                    let mut inputs = Vec::with_capacity(in_cnt);
                    for _ in 0..in_cnt {
                        let txid = if use_dicts {
                            let tidx = usize::try_from(read_uvarint(tx_bodies, &mut bp)?)
                                .map_err(|_| ArchiveError::ArithmeticOverflow("txid_idx"))?;
                            Hash384(
                                *dict_txids
                                    .get(tidx)
                                    .ok_or_else(|| ArchiveError::InvalidReference("txid dict OOB".into()))?,
                            )
                        } else {
                            let mut t = [0u8; 48];
                            t.copy_from_slice(read_bytes(tx_bodies, &mut bp, 48)?);
                            Hash384(t)
                        };
                        let output_index = u32::try_from(read_uvarint(tx_bodies, &mut bp)?)
                            .map_err(|_| ArchiveError::ArithmeticOverflow("vout"))?;
                        let auth_group_index = u16::try_from(read_uvarint(tx_bodies, &mut bp)?)
                            .map_err(|_| ArchiveError::ArithmeticOverflow("auth_idx"))?;
                        inputs.push(TxInput {
                            outpoint: OutPoint { txid, output_index },
                            auth_group_index,
                        });
                    }
                    let out_cnt = usize::try_from(read_uvarint(tx_bodies, &mut bp)?)
                        .map_err(|_| ArchiveError::ArithmeticOverflow("out_cnt"))?;
                    if out_cnt > upow_primitives::MAX_TX_ITEMS {
                        return Err(ArchiveError::DecompressionLimitExceeded {
                            max: upow_primitives::MAX_TX_ITEMS,
                            got: out_cnt,
                        });
                    }
                    let mut outputs = Vec::with_capacity(out_cnt);
                    for _ in 0..out_cnt {
                        let amount = read_uvarint(tx_bodies, &mut bp)?;
                        let owner = if use_dicts {
                            let oidx = usize::try_from(read_uvarint(tx_bodies, &mut bp)?)
                                .map_err(|_| ArchiveError::ArithmeticOverflow("owner_idx"))?;
                            Hash384(
                                *dict_owners
                                    .get(oidx)
                                    .ok_or_else(|| ArchiveError::InvalidReference("owner dict OOB".into()))?,
                            )
                        } else {
                            let mut o = [0u8; 48];
                            o.copy_from_slice(read_bytes(tx_bodies, &mut bp, 48)?);
                            Hash384(o)
                        };
                        outputs.push(TxOutput { amount, owner });
                    }
                    let fee = read_uvarint(tx_bodies, &mut bp)?;
                    let burn = if (nf & (1 << 2)) != 0 {
                        0
                    } else {
                        read_uvarint(tx_bodies, &mut bp)?
                    };
                    let g_cnt = usize::try_from(read_uvarint(witness_refs, &mut wp)?)
                        .map_err(|_| ArchiveError::ArithmeticOverflow("g_cnt"))?;
                    if g_cnt > upow_primitives::MAX_TX_ITEMS {
                        return Err(ArchiveError::DecompressionLimitExceeded {
                            max: upow_primitives::MAX_TX_ITEMS,
                            got: g_cnt,
                        });
                    }
                    let mut groups = Vec::with_capacity(g_cnt);
                    for _ in 0..g_cnt {
                        let public_key = if dedup_pks {
                            let pidx = usize::try_from(read_uvarint(witness_refs, &mut wp)?)
                                .map_err(|_| ArchiveError::ArithmeticOverflow("pk_idx"))?;
                            *dict_pks
                                .get(pidx)
                                .ok_or_else(|| ArchiveError::InvalidReference("pk dict OOB".into()))?
                        } else {
                            let mut pk = [0u8; PK_LEN];
                            pk.copy_from_slice(read_bytes(witness_refs, &mut wp, PK_LEN)?);
                            pk
                        };
                        if sig_cursor >= blk_sig_end {
                            return Err(ArchiveError::OffsetOverlap("sig cursor exceeded block sig count".into()));
                        }
                        let soff = sig_cursor * SIG_LEN;
                        let mut signature = [0u8; SIG_LEN];
                        signature.copy_from_slice(&opaque_sigs[soff..soff + SIG_LEN]);
                        sig_cursor += 1;
                        groups.push(AuthGroupWitness {
                            public_key,
                            signature,
                        });
                    }
                    txs.push(Transaction {
                        body: TxBody::Normal(NormalTxBody {
                            version: n_ver,
                            chain_id: n_chain,
                            inputs,
                            outputs,
                            fee,
                            burn,
                        }),
                        witness: TxWitness::v1(groups),
                    });
                }
                other => return Err(ArchiveError::InvalidReference(format!("unknown tx kind {other}"))),
            }
        }
        if sig_cursor != blk_sig_end {
            return Err(ArchiveError::OffsetOverlap("unused signatures in block seek entry".into()));
        }

        let (tx_root, witness_root) = match (tx_root_opt, wit_root_opt) {
            (Some(tr), Some(wr)) => (tr, wr),
            _ => {
                let mut tids = Vec::with_capacity(txs.len());
                let mut wids = Vec::with_capacity(txs.len());
                for tx in &txs {
                    let bb = tx.body.encode()?;
                    let wb = tx.witness.encode_for(tx.body.is_coinbase())?;
                    tids.push(tx_id(&bb));
                    wids.push(witness_id(&bb, &wb));
                }
                (tx_merkle_root(&tids), witness_merkle_root(&wids))
            }
        };

        let header = BlockHeader {
            version,
            chain_id,
            height,
            timestamp,
            parent_id,
            tx_root,
            witness_root,
            target,
            nonce,
        };
        let hdr_bytes = header.encode();
        debug_assert_eq!(hdr_bytes.len(), HEADER_ENCODED_LEN);
        let bid = block_id(&hdr_bytes).0;
        let blk = Block {
            header,
            transactions: txs,
        };
        let raw = blk.encode()?;
        total_decoded = checked_add_usize(total_decoded, raw.len(), "total_decoded")?;
        if total_decoded > total_raw {
            return Err(ArchiveError::DecompressionLimitExceeded {
                max: total_raw,
                got: total_decoded,
            });
        }
        blocks.push(raw);
        prev_height = Some(height);
        prev_ts = Some(timestamp);
        prev_bid = Some(bid);
    }

    if hp != headers_meta.len() || bp != tx_bodies.len() || wp != witness_refs.len() {
        return Err(ArchiveError::TrailingBytes(
            (headers_meta.len() - hp) + (tx_bodies.len() - bp) + (witness_refs.len() - wp),
        ));
    }
    if total_decoded != total_raw {
        return Err(ArchiveError::Corruption("decoded raw byte sum mismatch".into()));
    }
    Ok(blocks)
}
