//! Exact Rust mirror of the Lean 4 `UPOW.Storage.ContainerCodec` wire format (`UPSG` v1)
//! used strictly for bidirectional differential testing against `lean-storage-fixtures.json`.

use crate::error::ArchiveError;
use crate::format::{read_bytes, read_frame, read_u32_le, read_u8, write_frame};

pub const UPSG_MAGIC: &[u8; 4] = b"UPSG";
pub const UPSG_VERSION: u8 = 1;
pub const UPSG_MODE_RAW: u8 = 0;
pub const UPSG_MODE_PROJECTED: u8 = 1;
pub const UPSG_TOK_LITERAL: u8 = 0;
pub const UPSG_TOK_DICT_REF: u8 = 1;
pub const UPSG_HEADER_LEN: usize = 10;
pub const UPSG_FRAME_OVERHEAD: usize = 4;
pub const UPSG_MAX_RECORD_BYTES: usize = 16 * 1024 * 1024;
pub const UPSG_MAX_RECORDS: usize = 100_000;

pub fn encode_raw_segment(records: &[Vec<u8>]) -> Result<Vec<u8>, ArchiveError> {
    let cnt = u32::try_from(records.len())
        .map_err(|_| ArchiveError::ArithmeticOverflow("upsg_record_count"))?;
    let mut out = Vec::with_capacity(UPSG_HEADER_LEN + records.len() * UPSG_FRAME_OVERHEAD);
    out.extend_from_slice(UPSG_MAGIC);
    out.push(UPSG_VERSION);
    out.push(UPSG_MODE_RAW);
    out.extend_from_slice(&cnt.to_le_bytes());
    for r in records {
        write_frame(&mut out, r)?;
    }
    Ok(out)
}

pub fn encode_projected_segment(records: &[Vec<u8>]) -> Result<Vec<u8>, ArchiveError> {
    let mut dict: Vec<Vec<u8>> = Vec::new();
    let mut streams: Vec<Vec<u32>> = Vec::with_capacity(records.len());
    for r in records {
        if r.is_empty() {
            streams.push(Vec::new());
        } else {
            let idx = match dict.iter().position(|d| d.as_slice() == r.as_slice()) {
                Some(i) => i,
                None => {
                    let i = dict.len();
                    dict.push(r.clone());
                    i
                }
            };
            streams.push(vec![u32::try_from(idx)
                .map_err(|_| ArchiveError::ArithmeticOverflow("upsg_dict_idx"))?]);
        }
    }
    let cnt = u32::try_from(records.len())
        .map_err(|_| ArchiveError::ArithmeticOverflow("upsg_record_count"))?;
    let dcnt = u32::try_from(dict.len())
        .map_err(|_| ArchiveError::ArithmeticOverflow("upsg_dict_count"))?;

    let mut out = Vec::new();
    out.extend_from_slice(UPSG_MAGIC);
    out.push(UPSG_VERSION);
    out.push(UPSG_MODE_PROJECTED);
    out.extend_from_slice(&cnt.to_le_bytes());
    out.extend_from_slice(&dcnt.to_le_bytes());
    for d in &dict {
        write_frame(&mut out, d)?;
    }
    for s in &streams {
        let sc = u32::try_from(s.len())
            .map_err(|_| ArchiveError::ArithmeticOverflow("upsg_stream_count"))?;
        out.extend_from_slice(&sc.to_le_bytes());
        for idx in s {
            out.push(UPSG_TOK_DICT_REF);
            out.extend_from_slice(&idx.to_le_bytes());
        }
    }
    Ok(out)
}

pub fn encode_segment(records: &[Vec<u8>]) -> Result<Vec<u8>, ArchiveError> {
    let raw = encode_raw_segment(records)?;
    let proj = encode_projected_segment(records)?;
    if proj.len() < raw.len() {
        Ok(proj)
    } else {
        Ok(raw)
    }
}

pub fn decode_segment(buf: &[u8]) -> Result<Vec<Vec<u8>>, ArchiveError> {
    if buf.len() < UPSG_HEADER_LEN {
        return Err(ArchiveError::TruncatedFrame {
            needed: UPSG_HEADER_LEN,
            available: buf.len(),
        });
    }
    let mut pos = 0usize;
    let magic = read_bytes(buf, &mut pos, 4)?;
    if magic != UPSG_MAGIC {
        return Err(ArchiveError::BadMagic);
    }
    let ver = read_u8(buf, &mut pos)?;
    if ver != UPSG_VERSION {
        return Err(ArchiveError::UnsupportedVersion(u32::from(ver)));
    }
    let mode = read_u8(buf, &mut pos)?;
    let count = usize::try_from(read_u32_le(buf, &mut pos)?)
        .map_err(|_| ArchiveError::ArithmeticOverflow("upsg_count"))?;
    if count > UPSG_MAX_RECORDS {
        return Err(ArchiveError::DecompressionLimitExceeded {
            max: UPSG_MAX_RECORDS,
            got: count,
        });
    }

    let records = match mode {
        UPSG_MODE_RAW => {
            let mut rs = Vec::with_capacity(count.min(1024));
            for _ in 0..count {
                rs.push(read_frame(buf, &mut pos, UPSG_MAX_RECORD_BYTES)?.to_vec());
            }
            rs
        }
        UPSG_MODE_PROJECTED => {
            let dcnt = usize::try_from(read_u32_le(buf, &mut pos)?)
                .map_err(|_| ArchiveError::ArithmeticOverflow("upsg_dict_count"))?;
            if dcnt > UPSG_MAX_RECORDS {
                return Err(ArchiveError::DecompressionLimitExceeded {
                    max: UPSG_MAX_RECORDS,
                    got: dcnt,
                });
            }
            let mut dict = Vec::with_capacity(dcnt.min(1024));
            for _ in 0..dcnt {
                dict.push(read_frame(buf, &mut pos, UPSG_MAX_RECORD_BYTES)?.to_vec());
            }
            let mut rs = Vec::with_capacity(count.min(1024));
            for _ in 0..count {
                let tcnt = usize::try_from(read_u32_le(buf, &mut pos)?)
                    .map_err(|_| ArchiveError::ArithmeticOverflow("upsg_tok_count"))?;
                let mut rec = Vec::new();
                for _ in 0..tcnt {
                    let tag = read_u8(buf, &mut pos)?;
                    match tag {
                        UPSG_TOK_LITERAL => {
                            let lit = read_frame(buf, &mut pos, UPSG_MAX_RECORD_BYTES)?;
                            rec.extend_from_slice(lit);
                        }
                        UPSG_TOK_DICT_REF => {
                            let idx = usize::try_from(read_u32_le(buf, &mut pos)?)
                                .map_err(|_| ArchiveError::ArithmeticOverflow("upsg_ref"))?;
                            let chunk = dict.get(idx).ok_or_else(|| {
                                ArchiveError::InvalidReference(format!(
                                    "dict ref {idx} >= dict len {}",
                                    dict.len()
                                ))
                            })?;
                            rec.extend_from_slice(chunk);
                        }
                        other => return Err(ArchiveError::UnsupportedMode(other)),
                    }
                }
                rs.push(rec);
            }
            rs
        }
        other => return Err(ArchiveError::UnsupportedMode(other)),
    };

    if pos != buf.len() {
        return Err(ArchiveError::TrailingBytes(buf.len() - pos));
    }
    Ok(records)
}

/// Mirror of Lean's `CrashBoundary` recovery state machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LeanDiskState {
    pub committed_gen: u64,
    pub staged_gen: u64,
    pub committed_segments_complete: bool,
    pub committed_index_gen: u64,
    pub staged_segments_complete: bool,
    pub staged_index_complete: bool,
    pub staged_index_gen: u64,
    pub manifest_switched: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LeanRecoveredState {
    pub active_gen: u64,
    pub index_gen: u64,
    pub orphans_cleaned: bool,
}

pub fn lean_recover(d: LeanDiskState) -> LeanRecoveredState {
    if d.manifest_switched
        && d.staged_segments_complete
        && d.staged_index_complete
        && d.staged_index_gen == d.staged_gen
    {
        LeanRecoveredState {
            active_gen: d.staged_gen,
            index_gen: d.staged_index_gen,
            orphans_cleaned: true,
        }
    } else {
        LeanRecoveredState {
            active_gen: d.committed_gen,
            index_gen: d.committed_index_gen,
            orphans_cleaned: true,
        }
    }
}

pub fn lean_state_at_crash(old_gen: u64, new_gen: u64, boundary: &str) -> Result<LeanDiskState, ArchiveError> {
    let base = LeanDiskState {
        committed_gen: old_gen,
        staged_gen: new_gen,
        committed_segments_complete: true,
        committed_index_gen: old_gen,
        staged_segments_complete: false,
        staged_index_complete: false,
        staged_index_gen: 0,
        manifest_switched: false,
    };
    Ok(match boundary {
        "clean" | "mid_segment_write" => base,
        "after_segment_before_index" => LeanDiskState {
            staged_segments_complete: true,
            ..base
        },
        "mid_index_write" => LeanDiskState {
            staged_segments_complete: true,
            staged_index_gen: new_gen,
            ..base
        },
        "after_index_before_manifest" | "mid_manifest_write" => LeanDiskState {
            staged_segments_complete: true,
            staged_index_complete: true,
            staged_index_gen: new_gen,
            ..base
        },
        "after_manifest_switch_before_cleanup" => LeanDiskState {
            staged_segments_complete: true,
            staged_index_complete: true,
            staged_index_gen: new_gen,
            manifest_switched: true,
            ..base
        },
        other => return Err(ArchiveError::InvalidArg(format!("unknown boundary: {other}"))),
    })
}
