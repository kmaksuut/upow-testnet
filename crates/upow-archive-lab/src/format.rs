//! Wire/file/directory format constants, checked arithmetic, manifests, indexes,
//! and path-overlap safety guards (`UPOW-ARCH-v1`).

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha3::{Digest, Sha3_384};
use upow_primitives::{Hash384, MAX_BLOCK_BYTES};

use crate::error::ArchiveError;

pub const ARCHIVE_FORMAT_VERSION: u32 = 1;
pub const MANIFEST_FILE_NAME: &str = "manifest.json";
pub const INDEX_FILE_PREFIX: &str = "index_gen_";
pub const SEGMENTS_DIR_NAME: &str = "segments";
pub const TAIL_DIR_NAME: &str = "tail";

pub const SEG_MAGIC_V1: &[u8; 4] = b"UPAR";
pub const SEG_FORMAT_VERSION: u8 = 1;

pub const MODE_RAW: u8 = 0x00;
pub const MODE_GROUPED_ZSTD: u8 = 0x01;
pub const MODE_PROJECTED_DIRECT_SIG: u8 = 0x02;
pub const MODE_PROJECTED_ZSTD_SIG: u8 = 0x03;
pub const MODE_SPLIT_SEEK: u8 = 0x04;
pub const MODE_NDJSON: u8 = 0x05;

pub const MAX_DECODER_MEM_BYTES: usize = 32 * 1024 * 1024; // 32 MiB hard cap
pub const MAX_QUERY_READ_BYTES: usize = 16 * 1024 * 1024; // 16 MiB hard cap (2 * MAX_BLOCK_BYTES)
pub const MAX_SEGMENT_RAW_BYTES: usize = 32 * 1024 * 1024; // 32 MiB hard cap per segment decode
pub const MAX_DICT_ENTRIES: usize = 250_000;
pub const DEFAULT_TAIL_HORIZON: usize = 512;
pub const DEFAULT_MAX_DEP_DISTANCE: usize = 128;
pub const ALIGNMENT_BYTES: u64 = 4096;

pub const MAX_BLOCK_BYTES_SAFE: usize = MAX_BLOCK_BYTES;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayoutKind {
    RawFramed,
    Ndjson,
    SqliteRaw,
    SqlitePerBlockZstd,
    GroupedZstd16,
    GroupedZstd64,
    GroupedZstd128,
    GroupedZstd512,
    ProjectedDirectSig16,
    ProjectedDirectSig64,
    ProjectedDirectSig128,
    ProjectedDirectSig512,
    ProjectedZstdSig128,
    ProjectedStreamingHeuristic,
    ProjectedAdaptiveDp,
    SplitSeek,
}

impl LayoutKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            LayoutKind::RawFramed => "raw_framed",
            LayoutKind::Ndjson => "ndjson",
            LayoutKind::SqliteRaw => "sqlite_raw",
            LayoutKind::SqlitePerBlockZstd => "sqlite_per_block_zstd",
            LayoutKind::GroupedZstd16 => "grouped_zstd_16",
            LayoutKind::GroupedZstd64 => "grouped_zstd_64",
            LayoutKind::GroupedZstd128 => "grouped_zstd_128",
            LayoutKind::GroupedZstd512 => "grouped_zstd_512",
            LayoutKind::ProjectedDirectSig16 => "projected_direct_sig_16",
            LayoutKind::ProjectedDirectSig64 => "projected_direct_sig_64",
            LayoutKind::ProjectedDirectSig128 => "projected_direct_sig_128",
            LayoutKind::ProjectedDirectSig512 => "projected_direct_sig_512",
            LayoutKind::ProjectedZstdSig128 => "projected_zstd_sig_128",
            LayoutKind::ProjectedStreamingHeuristic => "projected_streaming_heuristic",
            LayoutKind::ProjectedAdaptiveDp => "projected_adaptive_dp",
            LayoutKind::SplitSeek => "split_seek",
        }
    }

    pub fn parse(s: &str) -> Result<Self, ArchiveError> {
        match s {
            "raw_framed" => Ok(LayoutKind::RawFramed),
            "ndjson" => Ok(LayoutKind::Ndjson),
            "sqlite_raw" => Ok(LayoutKind::SqliteRaw),
            "sqlite_per_block_zstd" => Ok(LayoutKind::SqlitePerBlockZstd),
            "grouped_zstd_16" => Ok(LayoutKind::GroupedZstd16),
            "grouped_zstd_64" => Ok(LayoutKind::GroupedZstd64),
            "grouped_zstd_128" => Ok(LayoutKind::GroupedZstd128),
            "grouped_zstd_512" => Ok(LayoutKind::GroupedZstd512),
            "projected_direct_sig_16" => Ok(LayoutKind::ProjectedDirectSig16),
            "projected_direct_sig_64" => Ok(LayoutKind::ProjectedDirectSig64),
            "projected_direct_sig_128" => Ok(LayoutKind::ProjectedDirectSig128),
            "projected_direct_sig_512" => Ok(LayoutKind::ProjectedDirectSig512),
            "projected_zstd_sig_128" => Ok(LayoutKind::ProjectedZstdSig128),
            "projected_streaming_heuristic" => Ok(LayoutKind::ProjectedStreamingHeuristic),
            "projected_adaptive_dp" => Ok(LayoutKind::ProjectedAdaptiveDp),
            "split_seek" => Ok(LayoutKind::SplitSeek),
            other => Err(ArchiveError::InvalidArg(format!("unknown layout: {other}"))),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SealedSegmentMeta {
    pub seg_id: u64,
    pub generation: u64,
    pub file_name: String,
    pub mode: u8,
    pub start_height: u64,
    pub block_count: usize,
    pub raw_bytes: u64,
    pub stored_bytes: u64,
    pub max_dep_distance: usize,
    pub sha3_384_hex: String,
    pub aux_files: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TailEntryMeta {
    pub height: u64,
    pub block_id_hex: String,
    pub file_name: String,
    pub raw_bytes: u64,
    pub sha3_384_hex: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SideBranchEntryMeta {
    pub height: u64,
    pub block_id_hex: String,
    pub file_name: String,
    pub raw_bytes: u64,
    pub sha3_384_hex: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ManifestV1 {
    pub format_version: u32,
    pub layout: LayoutKind,
    pub generation: u64,
    pub index_generation: u64,
    pub index_file: String,
    pub network_name: String,
    pub chain_id_hex: String,
    pub genesis_id_hex: String,
    pub genesis_timestamp: u64,
    pub active_height: u64,
    pub active_tip_id_hex: String,
    pub block_count: u64,
    pub tail_horizon: usize,
    pub sealed_segments: Vec<SealedSegmentMeta>,
    pub tail_entries: Vec<TailEntryMeta>,
    pub side_branches: Vec<SideBranchEntryMeta>,
    pub manifest_sha3_384_hex: String,
}

impl ManifestV1 {
    pub fn compute_digest(&self) -> Result<Hash384, ArchiveError> {
        let mut copy = self.clone();
        copy.manifest_sha3_384_hex = String::new();
        let bytes = serde_json::to_vec(&copy)?;
        let mut h = Sha3_384::new();
        h.update(b"UPOW-ARCH-MANIFEST-v1");
        h.update(&bytes);
        let out = h.finalize();
        let mut arr = [0u8; 48];
        arr.copy_from_slice(&out);
        Ok(Hash384(arr))
    }

    pub fn finalize_digest(&mut self) -> Result<(), ArchiveError> {
        self.manifest_sha3_384_hex = self.compute_digest()?.to_hex();
        Ok(())
    }

    pub fn verify_digest(&self) -> Result<(), ArchiveError> {
        let got = self.compute_digest()?.to_hex();
        if got != self.manifest_sha3_384_hex {
            return Err(ArchiveError::ChecksumMismatch(format!(
                "manifest digest mismatch (expected {}, got {got})",
                self.manifest_sha3_384_hex
            )));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct IndexLocation {
    pub height: u64,
    pub block_id_hex: String,
    pub is_tail: bool,
    pub seg_idx: usize,
    pub local_idx: usize,
    pub byte_offset: u64,
    pub byte_len: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct IndexFileV1 {
    pub format_version: u32,
    pub generation: u64,
    pub network_name: String,
    pub chain_id_hex: String,
    pub entries: Vec<IndexLocation>,
    pub index_sha3_384_hex: String,
}

impl IndexFileV1 {
    pub fn compute_digest(&self) -> Result<Hash384, ArchiveError> {
        let mut copy = self.clone();
        copy.index_sha3_384_hex = String::new();
        let bytes = serde_json::to_vec(&copy)?;
        let mut h = Sha3_384::new();
        h.update(b"UPOW-ARCH-INDEX-v1");
        h.update(&bytes);
        let out = h.finalize();
        let mut arr = [0u8; 48];
        arr.copy_from_slice(&out);
        Ok(Hash384(arr))
    }

    pub fn finalize_digest(&mut self) -> Result<(), ArchiveError> {
        self.index_sha3_384_hex = self.compute_digest()?.to_hex();
        Ok(())
    }

    pub fn verify_digest(&self) -> Result<(), ArchiveError> {
        let got = self.compute_digest()?.to_hex();
        if got != self.index_sha3_384_hex {
            return Err(ArchiveError::ChecksumMismatch("index digest mismatch".into()));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchiveFailpoint {
    None,
    MidSegmentWrite,
    AfterSegmentBeforeIndex,
    MidIndexWrite,
    AfterIndexBeforeManifest,
    MidManifestWrite,
    AfterManifestSwitchBeforeCleanup,
    DiskFullSimulated,
    ReadOnlyMedia,
    InterruptedMigration,
    CorruptPostWriteChecksum,
}

pub fn sha3_384_hex(data: &[u8]) -> String {
    let mut h = Sha3_384::new();
    h.update(data);
    hex::encode(h.finalize())
}

pub fn checked_add_usize(a: usize, b: usize, field: &'static str) -> Result<usize, ArchiveError> {
    a.checked_add(b).ok_or(ArchiveError::ArithmeticOverflow(field))
}

pub fn checked_mul_usize(a: usize, b: usize, field: &'static str) -> Result<usize, ArchiveError> {
    a.checked_mul(b).ok_or(ArchiveError::ArithmeticOverflow(field))
}

pub fn checked_add_u64(a: u64, b: u64, field: &'static str) -> Result<u64, ArchiveError> {
    a.checked_add(b).ok_or(ArchiveError::ArithmeticOverflow(field))
}

pub fn align_up(n: u64, align: u64) -> u64 {
    if n == 0 || align == 0 {
        return 0;
    }
    n.div_ceil(align).saturating_mul(align)
}

pub fn write_uvarint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let mut b = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
        }
        out.push(b);
        if v == 0 {
            break;
        }
    }
}

pub fn read_uvarint(buf: &[u8], pos: &mut usize) -> Result<u64, ArchiveError> {
    let mut result = 0u64;
    let mut shift = 0u32;
    for _ in 0..10 {
        if *pos >= buf.len() {
            return Err(ArchiveError::TruncatedFrame {
                needed: 1,
                available: 0,
            });
        }
        let b = buf[*pos];
        *pos += 1;
        if shift == 63 && b > 1 {
            return Err(ArchiveError::ArithmeticOverflow("varint"));
        }
        result |= u64::from(b & 0x7f) << shift;
        if (b & 0x80) == 0 {
            return Ok(result);
        }
        shift += 7;
    }
    Err(ArchiveError::ArithmeticOverflow("varint_len"))
}

pub fn write_zigzag_varint(out: &mut Vec<u8>, v: i128) {
    let zz = ((v << 1) ^ (v >> 127)) as u64;
    write_uvarint(out, zz);
}

pub fn read_zigzag_varint(buf: &[u8], pos: &mut usize) -> Result<i128, ArchiveError> {
    let zz = read_uvarint(buf, pos)?;
    let val = (zz >> 1) as i128 ^ -((zz & 1) as i128);
    Ok(val)
}

pub fn read_bytes<'a>(buf: &'a [u8], pos: &mut usize, n: usize) -> Result<&'a [u8], ArchiveError> {
    let end = checked_add_usize(*pos, n, "read_bytes")?;
    if end > buf.len() {
        return Err(ArchiveError::TruncatedFrame {
            needed: n,
            available: buf.len().saturating_sub(*pos),
        });
    }
    let slice = &buf[*pos..end];
    *pos = end;
    Ok(slice)
}

pub fn read_u32_le(buf: &[u8], pos: &mut usize) -> Result<u32, ArchiveError> {
    let s = read_bytes(buf, pos, 4)?;
    Ok(u32::from_le_bytes(s.try_into().unwrap()))
}

pub fn read_u64_le(buf: &[u8], pos: &mut usize) -> Result<u64, ArchiveError> {
    let s = read_bytes(buf, pos, 8)?;
    Ok(u64::from_le_bytes(s.try_into().unwrap()))
}

pub fn read_u16_le(buf: &[u8], pos: &mut usize) -> Result<u16, ArchiveError> {
    let s = read_bytes(buf, pos, 2)?;
    Ok(u16::from_le_bytes(s.try_into().unwrap()))
}

pub fn read_u8(buf: &[u8], pos: &mut usize) -> Result<u8, ArchiveError> {
    Ok(read_bytes(buf, pos, 1)?[0])
}

pub fn read_frame<'a>(buf: &'a [u8], pos: &mut usize, max_len: usize) -> Result<&'a [u8], ArchiveError> {
    let len = usize::try_from(read_u32_le(buf, pos)?)
        .map_err(|_| ArchiveError::ArithmeticOverflow("frame_len"))?;
    if len > max_len {
        return Err(ArchiveError::DecompressionLimitExceeded {
            max: max_len,
            got: len,
        });
    }
    read_bytes(buf, pos, len)
}

pub fn write_frame(out: &mut Vec<u8>, data: &[u8]) -> Result<(), ArchiveError> {
    let len = u32::try_from(data.len()).map_err(|_| ArchiveError::ArithmeticOverflow("frame_u32"))?;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(data);
    Ok(())
}

/// Normalize a path lexically without requiring it to exist yet.
fn normalize_lexical(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut out = PathBuf::new();
    for c in abs.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

fn canonical_best_effort(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| {
        if let Some(parent) = path.parent() {
            if let Ok(cp) = std::fs::canonicalize(parent) {
                if let Some(name) = path.file_name() {
                    return cp.join(name);
                }
            }
        }
        normalize_lexical(path)
    })
}

fn paths_overlap(a: &Path, b: &Path) -> bool {
    let strip = |p: &Path| {
        let s = p.to_string_lossy().to_ascii_lowercase().replace('/', "\\");
        let s = s.strip_prefix(r"\\?\").unwrap_or(&s).to_string();
        s.trim_end_matches('\\').to_string()
    };
    let sa = strip(a);
    let sb = strip(b);
    sa == sb || sa.starts_with(&format!("{sb}\\")) || sb.starts_with(&format!("{sa}\\"))
}

/// Refuses output paths overlapping a source path OR live `%LOCALAPPDATA%\upow-*` node directories.
pub fn ensure_safe_output_path(out_dir: &Path, source_opt: Option<&Path>) -> Result<(), ArchiveError> {
    let out_c = canonical_best_effort(out_dir);
    if let Some(src) = source_opt {
        let src_c = canonical_best_effort(src);
        let overlap_dir = if src_c.is_file() {
            paths_overlap(&out_c, src_c.parent().unwrap_or(&src_c))
        } else {
            false
        };
        if paths_overlap(&out_c, &src_c) || overlap_dir {
            return Err(ArchiveError::OverlappingPaths(format!(
                "output {} overlaps source {}",
                out_c.display(),
                src_c.display()
            )));
        }
    }
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        for protected in ["upow-pilot-881", "upow-devnet"] {
            let p = PathBuf::from(&local_app).join(protected);
            if paths_overlap(&out_c, &p) {
                return Err(ArchiveError::OverlappingPaths(format!(
                    "output {} overlaps protected live directory {}",
                    out_c.display(),
                    p.display()
                )));
            }
        }
    }
    Ok(())
}

/// Recursive directory size breakdown: (logical_bytes, ntfs_4k_cluster_allocated_bytes).
pub fn dir_disk_bytes(dir: &Path) -> (u64, u64) {
    let mut logical = 0u64;
    let mut alloc = 0u64;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (0, 0);
    };
    for e in entries.flatten() {
        let p = e.path();
        if let Ok(m) = e.metadata() {
            if m.is_dir() {
                let (l, a) = dir_disk_bytes(&p);
                logical = logical.saturating_add(l);
                alloc = alloc.saturating_add(a);
            } else if m.is_file() {
                let sz = m.len();
                logical = logical.saturating_add(sz);
                alloc = alloc.saturating_add(align_up(sz, ALIGNMENT_BYTES));
            }
        }
    }
    (logical, alloc)
}
