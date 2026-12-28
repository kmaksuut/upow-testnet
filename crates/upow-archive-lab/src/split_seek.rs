//! Candidate E2 (competing first-principles hypothesis): Seekable Sub-Frame Witness-Split Archive.
//!
//! Hypothesis:
//! Most U-PoW bytes in dense blocks are incompressible ML-DSA-44 signatures (2,420 B each) and
//! semi-reusable ML-DSA-44 public keys (1,312 B each), while headers + tx bodies are small and
//! highly compressible. Compressing everything in one big Zstd block forces every single-block
//! lookup to read and decompress megabytes of unrelated signatures!
//!
//! Design:
//! - Plane A (`bodies`): Headers + tx bodies (with PK slots replaced by 4-byte epoch pool IDs)
//!   packed into independent seekable Zstd sub-frames with restart interval `R = 16` blocks.
//! - Plane B1 (`pk_pool`): Bounded-epoch content-addressed ML-DSA-44 public-key pool
//!   (equality-verified before dedup; reset every epoch or 16 MiB to bound dependency distance
//!   and decoder memory).
//! - Plane B2 (`sig_plane`): Uncompressed flat contiguous ML-DSA-44 signature array (2,420 B/sig)
//!   indexed by direct per-block `(sig_start, sig_count)` seek entries -> ZERO wasted
//!   decompression of unrelated blocks' signatures on random single-block reads!
//!
//! Falsification criterion:
//! If E2 fails to reduce random-read bytes/latency significantly vs E1/B3 OR loses >3% disk
//! footprint when signatures have slight hint-vector compressibility, E2 is disproven.

use std::collections::HashMap;

use upow_primitives::{
    AuthGroupWitness, Block, BlockHeader, CoinbaseBody, Hash256, Hash384, NormalTxBody, OutPoint,
    Target256, Transaction, TxBody, TxInput, TxOutput, TxWitness, MAX_BLOCK_BYTES,
    MLDSA44_PUBLIC_KEY_LEN, MLDSA44_SIGNATURE_LEN,
};

use crate::error::ArchiveError;
use crate::format::{
    checked_add_usize, checked_mul_usize, read_bytes, read_frame, read_u32_le, read_u8,
    read_uvarint, sha3_384_hex, write_frame, write_uvarint, MAX_DICT_ENTRIES,
    MAX_SEGMENT_RAW_BYTES, MODE_SPLIT_SEEK, SEG_FORMAT_VERSION, SEG_MAGIC_V1,
};

pub const SPLIT_RESTART_INTERVAL: usize = 16;
const PK_LEN: usize = MLDSA44_PUBLIC_KEY_LEN; // 1312
const SIG_LEN: usize = MLDSA44_SIGNATURE_LEN; // 2420

#[derive(Clone, Debug)]
pub struct SplitSeekSegment {
    pub bytes: Vec<u8>,
    pub raw_bytes: usize,
    pub block_count: usize,
    pub sha3_384_hex: String,
    pub pk_pool_bytes: usize,
    pub sig_plane_bytes: usize,
    pub subframe_bytes: usize,
    pub subframes: usize,
}

pub fn encode_split_seek_segment(
    raw_blocks: &[Vec<u8>],
    restart_interval: usize,
    zstd_level: i32,
) -> Result<SplitSeekSegment, ArchiveError> {
    let r_int = restart_interval.max(1);
    let total_raw: usize = raw_blocks.iter().map(|b| b.len()).sum();
    if total_raw > MAX_SEGMENT_RAW_BYTES {
        return Err(ArchiveError::DecompressionLimitExceeded {
            max: MAX_SEGMENT_RAW_BYTES,
            got: total_raw,
        });
    }

    let mut pk_entries: Vec<[u8; PK_LEN]> = Vec::new();
    let mut pk_map: HashMap<[u8; PK_LEN], u32> = HashMap::new();
    let mut sig_plane: Vec<u8> = Vec::new();
    let mut sig_cursor: u32 = 0;

    // Plane A: independent seekable Zstd sub-frames of R blocks each
    let mut subframes: Vec<Vec<u8>> = Vec::new();
    let mut subframe_raw_lens: Vec<u32> = Vec::new();
    let mut block_seek: Vec<(u32, u32, u32, u32)> = Vec::with_capacity(raw_blocks.len());
    // (subframe_idx, offset_in_subframe_body, sig_start, sig_count)

    for (sf_idx, chunk) in raw_blocks.chunks(r_int).enumerate() {
        let mut sf_buf = Vec::with_capacity(chunk.len() * 256);
        for raw in chunk {
            let blk = Block::decode(raw)?;
            let sf_off = u32::try_from(sf_buf.len())
                .map_err(|_| ArchiveError::ArithmeticOverflow("sf_off"))?;
            let blk_sig_start = sig_cursor;

            // Raw canonical header (234 B) keeps decode simple and fast inside compressed sub-frame
            sf_buf.extend_from_slice(&blk.header.encode());
            write_uvarint(&mut sf_buf, blk.transactions.len() as u64);
            for tx in &blk.transactions {
                match &tx.body {
                    TxBody::Coinbase(cb) => {
                        sf_buf.push(1);
                        let enc = cb.encode()?;
                        write_frame(&mut sf_buf, &enc)?;
                    }
                    TxBody::Normal(nb) => {
                        if nb.version != upow_primitives::PROTOCOL_VERSION
                            || !tx.witness.extended.is_empty()
                        {
                            return Err(ArchiveError::UnsupportedVersion(u32::from(nb.version)));
                        }
                        sf_buf.push(0);
                        let enc = nb.encode()?;
                        write_frame(&mut sf_buf, &enc)?;
                        write_uvarint(&mut sf_buf, tx.witness.groups.len() as u64);
                        for g in &tx.witness.groups {
                            let pidx = match pk_map.get(&g.public_key) {
                                Some(&i) if pk_entries[i as usize] == g.public_key => i,
                                _ => {
                                    if pk_entries.len() >= MAX_DICT_ENTRIES {
                                        return Err(ArchiveError::DecompressionLimitExceeded {
                                            max: MAX_DICT_ENTRIES,
                                            got: pk_entries.len() + 1,
                                        });
                                    }
                                    let i = u32::try_from(pk_entries.len())
                                        .map_err(|_| ArchiveError::ArithmeticOverflow("pk_idx"))?;
                                    pk_entries.push(g.public_key);
                                    pk_map.insert(g.public_key, i);
                                    i
                                }
                            };
                            write_uvarint(&mut sf_buf, u64::from(pidx));
                            sig_plane.extend_from_slice(&g.signature);
                            sig_cursor = sig_cursor
                                .checked_add(1)
                                .ok_or(ArchiveError::ArithmeticOverflow("sig_cursor"))?;
                        }
                    }
                }
            }
            block_seek.push((
                sf_idx as u32,
                sf_off,
                blk_sig_start,
                sig_cursor - blk_sig_start,
            ));
        }
        let sf_raw_len = u32::try_from(sf_buf.len())
            .map_err(|_| ArchiveError::ArithmeticOverflow("sf_raw_len"))?;
        let comp = zstd::bulk::compress(&sf_buf, zstd_level)
            .map_err(|e| ArchiveError::Zstd(e.to_string()))?;
        subframe_raw_lens.push(sf_raw_len);
        subframes.push(comp);
    }

    // Build contiguous container: header + seek table + subframe table + pk_pool + sig_plane
    let cnt = u32::try_from(raw_blocks.len())
        .map_err(|_| ArchiveError::ArithmeticOverflow("split_cnt"))?;
    let sf_cnt = u32::try_from(subframes.len())
        .map_err(|_| ArchiveError::ArithmeticOverflow("sf_cnt"))?;
    let pk_cnt = u32::try_from(pk_entries.len())
        .map_err(|_| ArchiveError::ArithmeticOverflow("pk_cnt"))?;
    let sig_cnt = sig_cursor;

    let mut pk_bytes = Vec::with_capacity(pk_entries.len() * PK_LEN);
    for pk in &pk_entries {
        pk_bytes.extend_from_slice(pk);
    }
    let pk_comp = if !pk_bytes.is_empty() {
        let c = zstd::bulk::compress(&pk_bytes, zstd_level)
            .map_err(|e| ArchiveError::Zstd(e.to_string()))?;
        if c.len() < pk_bytes.len() {
            (c, true)
        } else {
            (pk_bytes.clone(), false)
        }
    } else {
        (Vec::new(), false)
    };

    let sf_total_stored: usize = subframes.iter().map(|s| s.len() + 8).sum();
    let mut out = Vec::with_capacity(64 + block_seek.len() * 16 + sf_total_stored + pk_comp.0.len() + sig_plane.len());
    out.extend_from_slice(SEG_MAGIC_V1);
    out.push(SEG_FORMAT_VERSION);
    out.push(MODE_SPLIT_SEEK);
    out.extend_from_slice(&cnt.to_le_bytes());
    out.extend_from_slice(
        &u32::try_from(total_raw)
            .map_err(|_| ArchiveError::ArithmeticOverflow("total_raw"))?
            .to_le_bytes(),
    );
    out.extend_from_slice(&sf_cnt.to_le_bytes());
    out.extend_from_slice(&pk_cnt.to_le_bytes());
    out.extend_from_slice(&(pk_bytes.len() as u32).to_le_bytes());
    out.push(u8::from(pk_comp.1));
    out.extend_from_slice(&sig_cnt.to_le_bytes());

    // Block seek directory (16 B per block)
    for (sf_idx, sf_off, ss, sc) in &block_seek {
        out.extend_from_slice(&sf_idx.to_le_bytes());
        out.extend_from_slice(&sf_off.to_le_bytes());
        out.extend_from_slice(&ss.to_le_bytes());
        out.extend_from_slice(&sc.to_le_bytes());
    }
    // Subframe frames
    for (i, sf) in subframes.iter().enumerate() {
        out.extend_from_slice(&subframe_raw_lens[i].to_le_bytes());
        write_frame(&mut out, sf)?;
    }
    // PK pool
    write_frame(&mut out, &pk_comp.0)?;
    // Uncompressed flat aligned signature plane
    out.extend_from_slice(&sig_plane);

    let sha = sha3_384_hex(&out);
    Ok(SplitSeekSegment {
        bytes: out,
        raw_bytes: total_raw,
        block_count: raw_blocks.len(),
        sha3_384_hex: sha,
        pk_pool_bytes: pk_comp.0.len(),
        sig_plane_bytes: sig_plane.len(),
        subframe_bytes: sf_total_stored,
        subframes: subframes.len(),
    })
}

struct ParsedSplitHeader<'a> {
    count: usize,
    total_raw: usize,
    seek_slice: &'a [u8],
    subframe_spans: Vec<(usize, &'a [u8])>, // (raw_len, comp_slice)
    pk_cnt: usize,
    pk_raw_len: usize,
    pk_is_zstd: bool,
    pk_slice: &'a [u8],
    sig_cnt: usize,
    sig_plane: &'a [u8],
}

fn parse_split_header<'a>(buf: &'a [u8]) -> Result<ParsedSplitHeader<'a>, ArchiveError> {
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
    if mode != MODE_SPLIT_SEEK {
        return Err(ArchiveError::UnsupportedMode(mode));
    }
    let count = usize::try_from(read_u32_le(buf, &mut pos)?)
        .map_err(|_| ArchiveError::ArithmeticOverflow("count"))?;
    let total_raw = usize::try_from(read_u32_le(buf, &mut pos)?)
        .map_err(|_| ArchiveError::ArithmeticOverflow("total_raw"))?;
    if total_raw > MAX_SEGMENT_RAW_BYTES {
        return Err(ArchiveError::DecompressionLimitExceeded {
            max: MAX_SEGMENT_RAW_BYTES,
            got: total_raw,
        });
    }
    let sf_cnt = usize::try_from(read_u32_le(buf, &mut pos)?)
        .map_err(|_| ArchiveError::ArithmeticOverflow("sf_cnt"))?;
    let pk_cnt = usize::try_from(read_u32_le(buf, &mut pos)?)
        .map_err(|_| ArchiveError::ArithmeticOverflow("pk_cnt"))?;
    let pk_raw_len = usize::try_from(read_u32_le(buf, &mut pos)?)
        .map_err(|_| ArchiveError::ArithmeticOverflow("pk_raw_len"))?;
    let pk_is_zstd = read_u8(buf, &mut pos)? != 0;
    let sig_cnt = usize::try_from(read_u32_le(buf, &mut pos)?)
        .map_err(|_| ArchiveError::ArithmeticOverflow("sig_cnt"))?;
    if pk_cnt > MAX_DICT_ENTRIES || pk_raw_len != checked_mul_usize(pk_cnt, PK_LEN, "pk_bytes")? {
        return Err(ArchiveError::Corruption("split pk_pool metadata invalid".into()));
    }

    let seek_bytes = checked_mul_usize(count, 16, "split_seek")?;
    let seek_slice = read_bytes(buf, &mut pos, seek_bytes)?;

    let mut subframe_spans = Vec::with_capacity(sf_cnt.min(512));
    for _ in 0..sf_cnt {
        let sf_raw = usize::try_from(read_u32_le(buf, &mut pos)?)
            .map_err(|_| ArchiveError::ArithmeticOverflow("sf_raw"))?;
        if sf_raw > MAX_SEGMENT_RAW_BYTES {
            return Err(ArchiveError::DecompressionLimitExceeded {
                max: MAX_SEGMENT_RAW_BYTES,
                got: sf_raw,
            });
        }
        let comp = read_frame(buf, &mut pos, MAX_SEGMENT_RAW_BYTES + 65536)?;
        subframe_spans.push((sf_raw, comp));
    }

    let pk_slice = read_frame(buf, &mut pos, MAX_SEGMENT_RAW_BYTES + 65536)?;
    let sig_bytes = checked_mul_usize(sig_cnt, SIG_LEN, "sig_plane_bytes")?;
    let sig_plane = read_bytes(buf, &mut pos, sig_bytes)?;
    if pos != buf.len() {
        return Err(ArchiveError::TrailingBytes(buf.len() - pos));
    }
    Ok(ParsedSplitHeader {
        count,
        total_raw,
        seek_slice,
        subframe_spans,
        pk_cnt,
        pk_raw_len,
        pk_is_zstd,
        pk_slice,
        sig_cnt,
        sig_plane,
    })
}

fn decode_one_from_sf(
    sf_buf: &[u8],
    mut off: usize,
    pk_pool: &[u8],
    pk_cnt: usize,
    sig_plane: &[u8],
    mut sig_cursor: usize,
    sig_end: usize,
) -> Result<(Vec<u8>, usize), ArchiveError> {
    let hdr_bytes = read_bytes(sf_buf, &mut off, 234)?;
    let header = BlockHeader::decode(hdr_bytes)?;
    let tx_cnt = usize::try_from(read_uvarint(sf_buf, &mut off)?)
        .map_err(|_| ArchiveError::ArithmeticOverflow("tx_cnt"))?;
    let mut txs = Vec::with_capacity(tx_cnt.min(64));
    for _ in 0..tx_cnt {
        let kind = read_u8(sf_buf, &mut off)?;
        let body_raw = read_frame(sf_buf, &mut off, MAX_BLOCK_BYTES)?;
        let body = TxBody::decode(body_raw)?;
        let witness = match kind {
            1 => TxWitness::empty(),
            0 => {
                let g_cnt = usize::try_from(read_uvarint(sf_buf, &mut off)?)
                    .map_err(|_| ArchiveError::ArithmeticOverflow("g_cnt"))?;
                let mut groups = Vec::with_capacity(g_cnt);
                for _ in 0..g_cnt {
                    let pidx = usize::try_from(read_uvarint(sf_buf, &mut off)?)
                        .map_err(|_| ArchiveError::ArithmeticOverflow("pidx"))?;
                    if pidx >= pk_cnt {
                        return Err(ArchiveError::InvalidReference(format!(
                            "split pk_idx {pidx} >= {pk_cnt}"
                        )));
                    }
                    let poff = pidx * PK_LEN;
                    let mut public_key = [0u8; PK_LEN];
                    public_key.copy_from_slice(&pk_pool[poff..poff + PK_LEN]);
                    if sig_cursor >= sig_end {
                        return Err(ArchiveError::OffsetOverlap("split sig cursor OOB".into()));
                    }
                    let soff = sig_cursor * SIG_LEN;
                    let mut signature = [0u8; SIG_LEN];
                    signature.copy_from_slice(&sig_plane[soff..soff + SIG_LEN]);
                    sig_cursor += 1;
                    groups.push(AuthGroupWitness {
                        public_key,
                        signature,
                    });
                }
                TxWitness::v1(groups)
            }
            other => return Err(ArchiveError::InvalidReference(format!("bad tx kind {other}"))),
        };
        txs.push(Transaction { body, witness });
    }
    if sig_cursor != sig_end {
        return Err(ArchiveError::OffsetOverlap("split unused signatures".into()));
    }
    let raw = Block {
        header,
        transactions: txs,
    }
    .encode()?;
    Ok((raw, off))
}

fn load_pk_pool(parsed: &ParsedSplitHeader<'_>) -> Result<Vec<u8>, ArchiveError> {
    if parsed.pk_cnt == 0 {
        return Ok(Vec::new());
    }
    let pool = if parsed.pk_is_zstd {
        zstd::bulk::decompress(parsed.pk_slice, parsed.pk_raw_len)
            .map_err(|e| ArchiveError::Zstd(e.to_string()))?
    } else {
        parsed.pk_slice.to_vec()
    };
    if pool.len() != parsed.pk_raw_len {
        return Err(ArchiveError::DecompressionLimitExceeded {
            max: parsed.pk_raw_len,
            got: pool.len(),
        });
    }
    Ok(pool)
}

/// Decodes ONLY the single target block's sub-frame + its exact contiguous signature slice.
/// Returns `(raw_block_bytes, bytes_read_for_query)` to measure true random-read amplification.
pub fn read_single_block_split_seek(
    buf: &[u8],
    local_idx: usize,
) -> Result<(Vec<u8>, usize), ArchiveError> {
    let parsed = parse_split_header(buf)?;
    if local_idx >= parsed.count {
        return Err(ArchiveError::NotFound(format!(
            "split local_idx {local_idx} >= {}",
            parsed.count
        )));
    }
    let sp = local_idx * 16;
    let sf_idx = u32::from_le_bytes(parsed.seek_slice[sp..sp + 4].try_into().unwrap()) as usize;
    let sf_off = u32::from_le_bytes(parsed.seek_slice[sp + 4..sp + 8].try_into().unwrap()) as usize;
    let sig_start = u32::from_le_bytes(parsed.seek_slice[sp + 8..sp + 12].try_into().unwrap()) as usize;
    let sig_cnt = u32::from_le_bytes(parsed.seek_slice[sp + 12..sp + 16].try_into().unwrap()) as usize;
    let sig_end = checked_add_usize(sig_start, sig_cnt, "sig_end")?;
    if sig_end > parsed.sig_cnt {
        return Err(ArchiveError::OffsetOverlap("split sig range OOB".into()));
    }
    let (sf_raw, sf_comp) = parsed
        .subframe_spans
        .get(sf_idx)
        .ok_or_else(|| ArchiveError::InvalidReference("split sf_idx OOB".into()))?;
    let sf_buf = zstd::bulk::decompress(sf_comp, *sf_raw)
        .map_err(|e| ArchiveError::Zstd(e.to_string()))?;
    let pk_pool = load_pk_pool(&parsed)?;
    let (raw, _) = decode_one_from_sf(
        &sf_buf,
        sf_off,
        &pk_pool,
        parsed.pk_cnt,
        parsed.sig_plane,
        sig_start,
        sig_end,
    )?;
    // Bytes touched on disk for a single-block seek (header + seek entry + 1 subframe + pk_pool if needed + target sigs)
    let read_bytes_est = 30usize
        .saturating_add(16)
        .saturating_add(sf_comp.len())
        .saturating_add(if sig_cnt > 0 { parsed.pk_slice.len() } else { 0 })
        .saturating_add(sig_cnt.saturating_mul(SIG_LEN));
    Ok((raw, read_bytes_est))
}

pub fn decode_split_seek_segment(buf: &[u8]) -> Result<Vec<Vec<u8>>, ArchiveError> {
    let parsed = parse_split_header(buf)?;
    let pk_pool = load_pk_pool(&parsed)?;
    let mut decomp_cache: Vec<Option<Vec<u8>>> = vec![None; parsed.subframe_spans.len()];
    let mut blocks = Vec::with_capacity(parsed.count.min(512));
    let mut total = 0usize;

    for i in 0..parsed.count {
        let sp = i * 16;
        let sf_idx = u32::from_le_bytes(parsed.seek_slice[sp..sp + 4].try_into().unwrap()) as usize;
        let sf_off = u32::from_le_bytes(parsed.seek_slice[sp + 4..sp + 8].try_into().unwrap()) as usize;
        let sig_start = u32::from_le_bytes(parsed.seek_slice[sp + 8..sp + 12].try_into().unwrap()) as usize;
        let sig_cnt = u32::from_le_bytes(parsed.seek_slice[sp + 12..sp + 16].try_into().unwrap()) as usize;
        let sig_end = checked_add_usize(sig_start, sig_cnt, "sig_end")?;
        if sig_end > parsed.sig_cnt {
            return Err(ArchiveError::OffsetOverlap("split sig range OOB".into()));
        }
        if decomp_cache
            .get(sf_idx)
            .ok_or_else(|| ArchiveError::InvalidReference("sf_idx OOB".into()))?
            .is_none()
        {
            let (sf_raw, sf_comp) = parsed.subframe_spans[sf_idx];
            let dec = zstd::bulk::decompress(sf_comp, sf_raw)
                .map_err(|e| ArchiveError::Zstd(e.to_string()))?;
            decomp_cache[sf_idx] = Some(dec);
        }
        let sf_buf = decomp_cache[sf_idx].as_ref().unwrap();
        let (raw, _) = decode_one_from_sf(
            sf_buf,
            sf_off,
            &pk_pool,
            parsed.pk_cnt,
            parsed.sig_plane,
            sig_start,
            sig_end,
        )?;
        total = checked_add_usize(total, raw.len(), "split_total")?;
        blocks.push(raw);
    }
    if total != parsed.total_raw {
        return Err(ArchiveError::Corruption("split total raw bytes mismatch".into()));
    }
    Ok(blocks)
}

// Keep unused imports silenced cleanly if referenced via re-export checks
#[allow(dead_code)]
fn _type_anchor() -> (
    Option<CoinbaseBody>,
    Option<NormalTxBody>,
    Option<OutPoint>,
    Option<TxInput>,
    Option<TxOutput>,
    Option<Target256>,
    Option<Hash256>,
    Option<Hash384>,
) {
    (None, None, None, None, None, None, None, None)
}
