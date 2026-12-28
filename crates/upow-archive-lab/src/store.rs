//! Unified experimental archive store (`UPOW-ARCH-v1`) implementing:
//! export, inspect, read_by_height, read_by_id, verify, replay_consensus,
//! append_block, simulate_reorg (shallow & deep across sealed boundaries),
//! rebuild_index, recover (crash/orphan cleanup), export_canonical,
//! and fault injection across all 11 crash/fault boundaries.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use upow_consensus::{ChainManifest, RefChainState};
use upow_crypto::block_id;
use upow_pow::ConsensusPowScratch;
use upow_primitives::{Block, Hash384};

use crate::error::ArchiveError;
use crate::format::{
    dir_disk_bytes, ensure_safe_output_path, sha3_384_hex, ArchiveFailpoint, IndexFileV1,
    IndexLocation, LayoutKind, ManifestV1, SealedSegmentMeta, SideBranchEntryMeta, TailEntryMeta,
    ARCHIVE_FORMAT_VERSION, INDEX_FILE_PREFIX, MANIFEST_FILE_NAME,
    MODE_RAW, MODE_SPLIT_SEEK, SEGMENTS_DIR_NAME, TAIL_DIR_NAME,
};
use crate::planner::{plan_adaptive_dp, plan_streaming_heuristic, PlannerConfig};
use crate::projection::{
    decode_segment, decode_single_block_from_segment, encode_grouped_zstd_segment,
    encode_projected_segment, ProjectionOpts,
};
use crate::split_seek::{
    decode_split_seek_segment, encode_split_seek_segment, read_single_block_split_seek,
    SPLIT_RESTART_INTERVAL,
};

#[derive(Clone, Debug)]
pub struct ExportStats {
    pub layout: LayoutKind,
    pub block_count: usize,
    pub side_branch_count: usize,
    pub sealed_segment_count: usize,
    pub tail_block_count: usize,
    pub raw_bytes: u64,
    pub logical_disk_bytes: u64,
    pub allocated_4k_bytes: u64,
    pub max_dep_distance: usize,
    pub generation: u64,
}

#[derive(Clone, Debug)]
pub struct InspectSummary {
    pub format_version: u32,
    pub layout: LayoutKind,
    pub generation: u64,
    pub index_generation: u64,
    pub network_name: String,
    pub chain_id_hex: String,
    pub active_height: u64,
    pub active_tip_id_hex: String,
    pub block_count: u64,
    pub sealed_segments: usize,
    pub tail_entries: usize,
    pub side_branches: usize,
    pub logical_disk_bytes: u64,
    pub allocated_4k_bytes: u64,
}

#[derive(Clone, Debug)]
pub struct RecoveryReport {
    pub active_generation: u64,
    pub index_generation: u64,
    pub orphan_files_removed: usize,
    pub recovered_from_temp_or_corrupt: bool,
}

pub struct ArchiveReadSession {
    pub dir: PathBuf,
    pub manifest: ManifestV1,
    pub index: IndexFileV1,
    pub by_height: HashMap<u64, IndexLocation>,
    pub by_id: HashMap<String, IndexLocation>,
}

fn write_file_durable(path: &Path, data: &[u8], failpoint: ArchiveFailpoint, is_disk_full: bool) -> Result<(), ArchiveError> {
    if is_disk_full {
        return Err(ArchiveError::DiskFull("simulated ENOSPC before write".into()));
    }
    if matches!(failpoint, ArchiveFailpoint::ReadOnlyMedia) {
        return Err(ArchiveError::ReadOnlyMedia("simulated EROFS".into()));
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut f = File::create(path)?;
    f.write_all(data)?;
    f.sync_all()?;
    Ok(())
}

fn write_no_sync(path: &Path, data: &[u8]) -> Result<(), ArchiveError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, data)?;
    Ok(())
}

fn commit_manifest_atomic(
    dir: &Path,
    manifest: &ManifestV1,
    failpoint: ArchiveFailpoint,
) -> Result<(), ArchiveError> {
    match failpoint {
        ArchiveFailpoint::ReadOnlyMedia => {
            return Err(ArchiveError::ReadOnlyMedia("simulated EROFS on manifest".into()));
        }
        ArchiveFailpoint::DiskFullSimulated => {
            return Err(ArchiveError::DiskFull("simulated ENOSPC on manifest".into()));
        }
        ArchiveFailpoint::MidManifestWrite => {
            let tmp = dir.join(format!("{MANIFEST_FILE_NAME}.tmp.gen{}", manifest.generation));
            let partial = serde_json::to_vec(manifest)?;
            let half = partial.len() / 2;
            let mut f = File::create(&tmp)?;
            f.write_all(&partial[..half])?;
            f.sync_all()?;
            return Err(ArchiveError::FailpointTriggered("MidManifestWrite".into()));
        }
        _ => {}
    }
    let tmp = dir.join(format!("{MANIFEST_FILE_NAME}.tmp.gen{}", manifest.generation));
    let bytes = serde_json::to_vec_pretty(manifest)?;
    let mut f = File::create(&tmp)?;
    f.write_all(&bytes)?;
    f.sync_all()?;
    let target = dir.join(MANIFEST_FILE_NAME);
    fs::rename(&tmp, &target)?;
    // Also persist generation snapshot manifest so crash recovery can inspect history if needed
    let gen_snap = dir.join(format!("manifest_gen_{}.json", manifest.generation));
    let mut sf = File::create(&gen_snap)?;
    sf.write_all(&bytes)?;
    sf.sync_all()?;
    if matches!(failpoint, ArchiveFailpoint::AfterManifestSwitchBeforeCleanup) {
        return Err(ArchiveError::FailpointTriggered(
            "AfterManifestSwitchBeforeCleanup".into(),
        ));
    }
    Ok(())
}

fn build_index_from_manifest(dir: &Path, manifest: &ManifestV1) -> Result<IndexFileV1, ArchiveError> {
    let mut entries = Vec::with_capacity(manifest.block_count as usize);
    for (seg_idx, sm) in manifest.sealed_segments.iter().enumerate() {
        let seg_path = dir.join(SEGMENTS_DIR_NAME).join(&sm.file_name);
        let seg_bytes = fs::read(&seg_path)?;
        let blocks = if sm.mode == MODE_SPLIT_SEEK {
            decode_split_seek_segment(&seg_bytes)?
        } else {
            decode_segment(&seg_bytes)?
        };
        if blocks.len() != sm.block_count {
            return Err(ArchiveError::Corruption("segment block count mismatch".into()));
        }
        for (local_idx, raw) in blocks.iter().enumerate() {
            let blk = Block::decode(raw)?;
            let bid = block_id(&blk.header.encode()).to_hex();
            let (byte_offset, byte_len) = if sm.mode == MODE_RAW {
                let dir_start = 14 + local_idx * 8;
                let off = u32::from_le_bytes(seg_bytes[dir_start..dir_start + 4].try_into().unwrap()) as u64;
                let len = u32::from_le_bytes(seg_bytes[dir_start + 4..dir_start + 8].try_into().unwrap()) as u64;
                (14 + (sm.block_count as u64) * 8 + off, len)
            } else {
                (0, sm.stored_bytes)
            };
            entries.push(IndexLocation {
                height: sm.start_height + local_idx as u64,
                block_id_hex: bid,
                is_tail: false,
                seg_idx,
                local_idx,
                byte_offset,
                byte_len,
            });
        }
    }
    for (t_idx, te) in manifest.tail_entries.iter().enumerate() {
        entries.push(IndexLocation {
            height: te.height,
            block_id_hex: te.block_id_hex.clone(),
            is_tail: true,
            seg_idx: t_idx,
            local_idx: 0,
            byte_offset: 0,
            byte_len: te.raw_bytes,
        });
    }
    let mut idx = IndexFileV1 {
        format_version: ARCHIVE_FORMAT_VERSION,
        generation: manifest.generation,
        network_name: manifest.network_name.clone(),
        chain_id_hex: manifest.chain_id_hex.clone(),
        entries,
        index_sha3_384_hex: String::new(),
    };
    idx.finalize_digest()?;
    Ok(idx)
}

fn encode_segments_for_layout(
    layout: LayoutKind,
    sealed_raw: &[Vec<u8>],
    generation: u64,
    start_height: u64,
    planner_cfg: PlannerConfig,
) -> Result<Vec<(SealedSegmentMeta, Vec<u8>)>, ArchiveError> {
    if sealed_raw.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    match layout {
        LayoutKind::RawFramed => {
            let chunk_size = 128usize;
            for (ci, chunk) in sealed_raw.chunks(chunk_size).enumerate() {
                let seg = encode_projected_segment(
                    chunk,
                    ProjectionOpts {
                        elide_header_chain_and_version: false,
                        elide_cb_duplicates: false,
                        elide_merkle_roots: false,
                        use_dicts: false,
                        dedup_pks: false,
                        compress_meta_zstd: false,
                        compress_sigs_zstd: false,
                        allow_raw_escape: true,
                        zstd_level: 1,
                    },
                )?;
                let h = start_height + (ci * chunk_size) as u64;
                let fname = format!("seg_{ci:06}_g{generation}.upar");
                out.push((
                    SealedSegmentMeta {
                        seg_id: ci as u64,
                        generation,
                        file_name: fname,
                        mode: seg.mode,
                        start_height: h,
                        block_count: seg.block_count,
                        raw_bytes: seg.raw_bytes as u64,
                        stored_bytes: seg.bytes.len() as u64,
                        max_dep_distance: 1,
                        sha3_384_hex: seg.sha3_384_hex,
                        aux_files: Vec::new(),
                    },
                    seg.bytes,
                ));
            }
        }
        LayoutKind::GroupedZstd16
        | LayoutKind::GroupedZstd64
        | LayoutKind::GroupedZstd128
        | LayoutKind::GroupedZstd512 => {
            let cap = match layout {
                LayoutKind::GroupedZstd16 => 16,
                LayoutKind::GroupedZstd64 => 64,
                LayoutKind::GroupedZstd128 => 128,
                LayoutKind::GroupedZstd512 => 512,
                _ => 128,
            };
            let mut h_cur = start_height;
            let mut seg_id = 0u64;
            let mut i = 0usize;
            while i < sealed_raw.len() {
                let mut end = i;
                let mut acc = 0usize;
                while end < sealed_raw.len() && (end - i) < cap {
                    if end > i && acc + sealed_raw[end].len() > 16 * 1024 * 1024 {
                        break;
                    }
                    acc += sealed_raw[end].len();
                    end += 1;
                }
                let seg = encode_grouped_zstd_segment(&sealed_raw[i..end], 1)?;
                let fname = format!("seg_{seg_id:06}_g{generation}.upar");
                let dep = if seg.mode == MODE_RAW { 1 } else { seg.block_count };
                out.push((
                    SealedSegmentMeta {
                        seg_id,
                        generation,
                        file_name: fname,
                        mode: seg.mode,
                        start_height: h_cur,
                        block_count: seg.block_count,
                        raw_bytes: seg.raw_bytes as u64,
                        stored_bytes: seg.bytes.len() as u64,
                        max_dep_distance: dep,
                        sha3_384_hex: seg.sha3_384_hex,
                        aux_files: Vec::new(),
                    },
                    seg.bytes,
                ));
                h_cur += seg.block_count as u64;
                seg_id += 1;
                i = end;
            }
        }
        LayoutKind::ProjectedDirectSig16
        | LayoutKind::ProjectedDirectSig64
        | LayoutKind::ProjectedDirectSig128
        | LayoutKind::ProjectedDirectSig512
        | LayoutKind::ProjectedZstdSig128 => {
            let (cap, opts) = match layout {
                LayoutKind::ProjectedDirectSig16 => (16, ProjectionOpts::direct_sig_default()),
                LayoutKind::ProjectedDirectSig64 => (64, ProjectionOpts::direct_sig_default()),
                LayoutKind::ProjectedDirectSig128 => (128, ProjectionOpts::direct_sig_default()),
                LayoutKind::ProjectedDirectSig512 => (512, ProjectionOpts::direct_sig_default()),
                LayoutKind::ProjectedZstdSig128 => (128, ProjectionOpts::zstd_sig_default()),
                _ => (128, ProjectionOpts::direct_sig_default()),
            };
            let mut h_cur = start_height;
            let mut seg_id = 0u64;
            let mut i = 0usize;
            while i < sealed_raw.len() {
                let mut end = i;
                let mut acc = 0usize;
                while end < sealed_raw.len() && (end - i) < cap {
                    if end > i && acc + sealed_raw[end].len() > 16 * 1024 * 1024 {
                        break;
                    }
                    acc += sealed_raw[end].len();
                    end += 1;
                }
                let seg = encode_projected_segment(&sealed_raw[i..end], opts)?;
                let fname = format!("seg_{seg_id:06}_g{generation}.upar");
                let dep = if seg.mode == MODE_RAW { 1 } else { seg.block_count };
                out.push((
                    SealedSegmentMeta {
                        seg_id,
                        generation,
                        file_name: fname,
                        mode: seg.mode,
                        start_height: h_cur,
                        block_count: seg.block_count,
                        raw_bytes: seg.raw_bytes as u64,
                        stored_bytes: seg.bytes.len() as u64,
                        max_dep_distance: dep,
                        sha3_384_hex: seg.sha3_384_hex,
                        aux_files: Vec::new(),
                    },
                    seg.bytes,
                ));
                h_cur += seg.block_count as u64;
                seg_id += 1;
                i = end;
            }
        }
        LayoutKind::ProjectedStreamingHeuristic => {
            let planned = plan_streaming_heuristic(sealed_raw, planner_cfg)?;
            for (seg_id, (plan, seg)) in planned.plans.into_iter().zip(planned.encoded.into_iter()).enumerate() {
                let fname = format!("seg_{seg_id:06}_g{generation}.upar");
                let dep = if seg.mode == MODE_RAW { 1 } else { seg.block_count };
                out.push((
                    SealedSegmentMeta {
                        seg_id: seg_id as u64,
                        generation,
                        file_name: fname,
                        mode: seg.mode,
                        start_height: start_height + plan.start_idx as u64,
                        block_count: seg.block_count,
                        raw_bytes: seg.raw_bytes as u64,
                        stored_bytes: seg.bytes.len() as u64,
                        max_dep_distance: dep,
                        sha3_384_hex: seg.sha3_384_hex,
                        aux_files: Vec::new(),
                    },
                    seg.bytes,
                ));
            }
        }
        LayoutKind::ProjectedAdaptiveDp => {
            let planned = plan_adaptive_dp(sealed_raw, planner_cfg)?;
            for (seg_id, (plan, seg)) in planned.plans.into_iter().zip(planned.encoded.into_iter()).enumerate() {
                let fname = format!("seg_{seg_id:06}_g{generation}.upar");
                let dep = if seg.mode == MODE_RAW { 1 } else { seg.block_count };
                out.push((
                    SealedSegmentMeta {
                        seg_id: seg_id as u64,
                        generation,
                        file_name: fname,
                        mode: seg.mode,
                        start_height: start_height + plan.start_idx as u64,
                        block_count: seg.block_count,
                        raw_bytes: seg.raw_bytes as u64,
                        stored_bytes: seg.bytes.len() as u64,
                        max_dep_distance: dep,
                        sha3_384_hex: seg.sha3_384_hex,
                        aux_files: Vec::new(),
                    },
                    seg.bytes,
                ));
            }
        }
        LayoutKind::SplitSeek => {
            let cap = 128usize;
            let mut h_cur = start_height;
            let mut seg_id = 0u64;
            let mut i = 0usize;
            while i < sealed_raw.len() {
                let mut end = i;
                let mut acc = 0usize;
                while end < sealed_raw.len() && (end - i) < cap {
                    if end > i && acc + sealed_raw[end].len() > 16 * 1024 * 1024 {
                        break;
                    }
                    acc += sealed_raw[end].len();
                    end += 1;
                }
                let seg = encode_split_seek_segment(&sealed_raw[i..end], SPLIT_RESTART_INTERVAL, 1)?;
                let fname = format!("seg_{seg_id:06}_g{generation}.upar");
                out.push((
                    SealedSegmentMeta {
                        seg_id,
                        generation,
                        file_name: fname,
                        mode: MODE_SPLIT_SEEK,
                        start_height: h_cur,
                        block_count: seg.block_count,
                        raw_bytes: seg.raw_bytes as u64,
                        stored_bytes: seg.bytes.len() as u64,
                        max_dep_distance: seg.block_count.min(SPLIT_RESTART_INTERVAL),
                        sha3_384_hex: seg.sha3_384_hex,
                        aux_files: Vec::new(),
                    },
                    seg.bytes,
                ));
                h_cur += seg.block_count as u64;
                seg_id += 1;
                i = end;
            }
        }
        other => {
            return Err(ArchiveError::InvalidArg(format!(
                "layout {:?} handled via dedicated baselines module",
                other
            )))
        }
    }
    Ok(out)
}

/// Export a canonical block sequence into an isolated `UPOW-ARCH-v1` archive directory.
#[allow(clippy::too_many_arguments)]
pub fn export_archive_from_blocks(
    out_dir: &Path,
    source_path_for_guard: Option<&Path>,
    layout: LayoutKind,
    blocks: &[(u64, Hash384, Vec<u8>)],
    side_branches: &[(u64, Hash384, Vec<u8>)],
    network_name: &str,
    chain_id_hex: &str,
    genesis_id_hex: &str,
    genesis_timestamp: u64,
    tail_horizon: usize,
    planner_cfg: PlannerConfig,
    failpoint: ArchiveFailpoint,
) -> Result<ExportStats, ArchiveError> {
    ensure_safe_output_path(out_dir, source_path_for_guard)?;
    if matches!(failpoint, ArchiveFailpoint::ReadOnlyMedia) {
        return Err(ArchiveError::ReadOnlyMedia("simulated EROFS".into()));
    }
    if matches!(failpoint, ArchiveFailpoint::DiskFullSimulated) {
        return Err(ArchiveError::DiskFull("simulated ENOSPC".into()));
    }

    fs::create_dir_all(out_dir.join(SEGMENTS_DIR_NAME))?;
    fs::create_dir_all(out_dir.join(TAIL_DIR_NAME))?;

    let generation = 1u64;
    let total = blocks.len();
    let sealed_len = total.saturating_sub(tail_horizon);
    let sealed_raw: Vec<Vec<u8>> = blocks[..sealed_len].iter().map(|b| b.2.clone()).collect();
    let tail_slice = &blocks[sealed_len..];

    let start_height = blocks.first().map(|b| b.0).unwrap_or(0);
    let segs = encode_segments_for_layout(layout, &sealed_raw, generation, start_height, planner_cfg)?;

    let mut sealed_metas = Vec::with_capacity(segs.len());
    let mut max_dep = 1usize;
    for (idx, (meta, bytes)) in segs.into_iter().enumerate() {
        let p = out_dir.join(SEGMENTS_DIR_NAME).join(&meta.file_name);
        if matches!(failpoint, ArchiveFailpoint::MidSegmentWrite) && idx == 0 {
            let half = bytes.len() / 2;
            write_file_durable(&p, &bytes[..half], ArchiveFailpoint::None, false)?;
            return Err(ArchiveError::FailpointTriggered("MidSegmentWrite".into()));
        }
        let mut to_write = bytes;
        if matches!(failpoint, ArchiveFailpoint::CorruptPostWriteChecksum) && idx == 0 && !to_write.is_empty() {
            to_write[0] ^= 0xff;
        }
        write_file_durable(&p, &to_write, failpoint, false)?;
        max_dep = max_dep.max(meta.max_dep_distance);
        sealed_metas.push(meta);
    }

    let mut tail_metas = Vec::with_capacity(tail_slice.len());
    for (h, bid, raw) in tail_slice {
        let fname = format!("tail_{h:08}_{}.blk", &bid.to_hex()[..16]);
        let p = out_dir.join(TAIL_DIR_NAME).join(&fname);
        write_no_sync(&p, raw)?;
        tail_metas.push(TailEntryMeta {
            height: *h,
            block_id_hex: bid.to_hex(),
            file_name: fname,
            raw_bytes: raw.len() as u64,
            sha3_384_hex: sha3_384_hex(raw),
        });
    }

    let mut side_metas = Vec::with_capacity(side_branches.len());
    if !side_branches.is_empty() {
        fs::create_dir_all(out_dir.join("side"))?;
    }
    for (h, bid, raw) in side_branches {
        let fname = format!("side_{h:08}_{}.blk", &bid.to_hex()[..16]);
        let p = out_dir.join("side").join(&fname);
        write_no_sync(&p, raw)?;
        side_metas.push(SideBranchEntryMeta {
            height: *h,
            block_id_hex: bid.to_hex(),
            file_name: fname,
            raw_bytes: raw.len() as u64,
            sha3_384_hex: sha3_384_hex(raw),
        });
    }

    if matches!(failpoint, ArchiveFailpoint::AfterSegmentBeforeIndex) {
        return Err(ArchiveError::FailpointTriggered("AfterSegmentBeforeIndex".into()));
    }

    let active_height = blocks.last().map(|b| b.0).unwrap_or(0);
    let active_tip_id_hex = blocks.last().map(|b| b.1.to_hex()).unwrap_or_default();
    let index_file = format!("{INDEX_FILE_PREFIX}{generation}.json");
    let mut manifest = ManifestV1 {
        format_version: ARCHIVE_FORMAT_VERSION,
        layout,
        generation,
        index_generation: generation,
        index_file: index_file.clone(),
        network_name: network_name.to_string(),
        chain_id_hex: chain_id_hex.to_string(),
        genesis_id_hex: genesis_id_hex.to_string(),
        genesis_timestamp,
        active_height,
        active_tip_id_hex,
        block_count: total as u64,
        tail_horizon,
        sealed_segments: sealed_metas,
        tail_entries: tail_metas,
        side_branches: side_metas,
        manifest_sha3_384_hex: String::new(),
    };
    manifest.finalize_digest()?;

    if matches!(failpoint, ArchiveFailpoint::MidIndexWrite) {
        let idx_path = out_dir.join(&index_file);
        write_file_durable(&idx_path, b"{\"partial\":", ArchiveFailpoint::None, false)?;
        return Err(ArchiveError::FailpointTriggered("MidIndexWrite".into()));
    }
    if matches!(failpoint, ArchiveFailpoint::InterruptedMigration) {
        return Err(ArchiveError::FailpointTriggered("InterruptedMigration".into()));
    }

    let index = build_index_from_manifest(out_dir, &manifest)?;
    write_file_durable(
        &out_dir.join(&index_file),
        &serde_json::to_vec(&index)?,
        failpoint,
        false,
    )?;

    if matches!(failpoint, ArchiveFailpoint::AfterIndexBeforeManifest) {
        return Err(ArchiveError::FailpointTriggered("AfterIndexBeforeManifest".into()));
    }

    commit_manifest_atomic(out_dir, &manifest, failpoint)?;

    let raw_bytes: u64 = blocks.iter().map(|b| b.2.len() as u64).sum();
    let (logical, alloc) = dir_disk_bytes(out_dir);
    Ok(ExportStats {
        layout,
        block_count: total,
        side_branch_count: side_branches.len(),
        sealed_segment_count: manifest.sealed_segments.len(),
        tail_block_count: manifest.tail_entries.len(),
        raw_bytes,
        logical_disk_bytes: logical,
        allocated_4k_bytes: alloc,
        max_dep_distance: max_dep,
        generation,
    })
}

/// Read active canonical blocks + side-branch blocks strictly READ-ONLY from a SQLite archive DB.
pub fn load_canonical_from_sqlite_ro(
    db_path: &Path,
) -> Result<(Vec<(u64, Hash384, Vec<u8>)>, Vec<(u64, Hash384, Vec<u8>)>, String, String, String, u64), ArchiveError> {
    let conn = Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let (network_name, chain_id_b, gen_id_b, gen_ts): (String, Vec<u8>, Vec<u8>, i64) = conn.query_row(
        "SELECT network_name, chain_id, genesis_id, genesis_timestamp FROM meta WHERE id = 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    let mut blocks = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT a.height, a.block_id, b.raw_block
             FROM active_chain a JOIN blocks b USING(block_id)
             ORDER BY a.height ASC",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let h = r.get::<_, i64>(0)? as u64;
            let bid_b: Vec<u8> = r.get(1)?;
            let raw: Option<Vec<u8>> = r.get(2)?;
            let raw = raw.ok_or_else(|| ArchiveError::Corruption(format!("pruned block at height {h}")))?;
            let mut arr = [0u8; 48];
            arr.copy_from_slice(&bid_b);
            blocks.push((h, Hash384(arr), raw));
        }
    }
    let mut side = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT b.height, b.block_id, b.raw_block
             FROM blocks b LEFT JOIN active_chain a ON a.block_id = b.block_id
             WHERE a.block_id IS NULL AND b.raw_block IS NOT NULL
             ORDER BY b.height ASC, b.block_id ASC",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let h = r.get::<_, i64>(0)? as u64;
            let bid_b: Vec<u8> = r.get(1)?;
            let raw: Vec<u8> = r.get(2)?;
            let mut arr = [0u8; 48];
            arr.copy_from_slice(&bid_b);
            side.push((h, Hash384(arr), raw));
        }
    }
    Ok((
        blocks,
        side,
        network_name,
        hex::encode(chain_id_b),
        hex::encode(gen_id_b),
        gen_ts as u64,
    ))
}

impl ArchiveReadSession {
    pub fn open(dir: &Path, expected_chain_id_hex: Option<&str>) -> Result<Self, ArchiveError> {
        let mf_bytes = fs::read(dir.join(MANIFEST_FILE_NAME))?;
        let manifest: ManifestV1 = serde_json::from_slice(&mf_bytes)?;
        if manifest.format_version != ARCHIVE_FORMAT_VERSION {
            return Err(ArchiveError::UnsupportedVersion(manifest.format_version));
        }
        manifest.verify_digest()?;
        if let Some(exp) = expected_chain_id_hex {
            if manifest.chain_id_hex != exp {
                return Err(ArchiveError::NetworkMismatch(format!(
                    "expected chain_id {exp}, got {}",
                    manifest.chain_id_hex
                )));
            }
        }
        if manifest.index_generation != manifest.generation {
            return Err(ArchiveError::MixedGenerationIndex {
                manifest_gen: manifest.generation,
                index_gen: manifest.index_generation,
            });
        }
        let idx_bytes = fs::read(dir.join(&manifest.index_file))?;
        let index: IndexFileV1 = serde_json::from_slice(&idx_bytes)?;
        index.verify_digest()?;
        if index.generation != manifest.generation {
            return Err(ArchiveError::MixedGenerationIndex {
                manifest_gen: manifest.generation,
                index_gen: index.generation,
            });
        }
        if index.chain_id_hex != manifest.chain_id_hex {
            return Err(ArchiveError::NetworkMismatch("index chain_id mismatch".into()));
        }
        let mut by_height = HashMap::with_capacity(index.entries.len());
        let mut by_id = HashMap::with_capacity(index.entries.len());
        for loc in &index.entries {
            by_height.insert(loc.height, loc.clone());
            by_id.insert(loc.block_id_hex.clone(), loc.clone());
        }
        Ok(Self {
            dir: dir.to_path_buf(),
            manifest,
            index,
            by_height,
            by_id,
        })
    }

    pub fn inspect(&self) -> InspectSummary {
        let (logical, alloc) = dir_disk_bytes(&self.dir);
        InspectSummary {
            format_version: self.manifest.format_version,
            layout: self.manifest.layout,
            generation: self.manifest.generation,
            index_generation: self.manifest.index_generation,
            network_name: self.manifest.network_name.clone(),
            chain_id_hex: self.manifest.chain_id_hex.clone(),
            active_height: self.manifest.active_height,
            active_tip_id_hex: self.manifest.active_tip_id_hex.clone(),
            block_count: self.manifest.block_count,
            sealed_segments: self.manifest.sealed_segments.len(),
            tail_entries: self.manifest.tail_entries.len(),
            side_branches: self.manifest.side_branches.len(),
            logical_disk_bytes: logical,
            allocated_4k_bytes: alloc,
        }
    }

    /// Reads a block by location and returns `(canonical_raw_bytes, estimated_bytes_read)`.
    fn read_at_location(&self, loc: &IndexLocation) -> Result<(Vec<u8>, usize), ArchiveError> {
        if loc.is_tail {
            let te = self
                .manifest
                .tail_entries
                .get(loc.seg_idx)
                .ok_or_else(|| ArchiveError::NotFound("tail entry missing".into()))?;
            let p = self.dir.join(TAIL_DIR_NAME).join(&te.file_name);
            let raw = fs::read(&p)?;
            if sha3_384_hex(&raw) != te.sha3_384_hex {
                return Err(ArchiveError::ChecksumMismatch(format!("tail {}", te.file_name)));
            }
            let len = raw.len();
            return Ok((raw, len));
        }
        let sm = self
            .manifest
            .sealed_segments
            .get(loc.seg_idx)
            .ok_or_else(|| ArchiveError::NotFound("sealed segment missing".into()))?;
        let p = self.dir.join(SEGMENTS_DIR_NAME).join(&sm.file_name);
        let seg_bytes = fs::read(&p)?;
        if sha3_384_hex(&seg_bytes) != sm.sha3_384_hex {
            return Err(ArchiveError::ChecksumMismatch(format!("segment {}", sm.file_name)));
        }
        if sm.mode == MODE_SPLIT_SEEK {
            let (raw, read_est) = read_single_block_split_seek(&seg_bytes, loc.local_idx)?;
            return Ok((raw, read_est));
        }
        let raw = decode_single_block_from_segment(&seg_bytes, loc.local_idx)?;
        let read_est = if sm.mode == MODE_RAW {
            raw.len() + 14 + sm.block_count * 8
        } else {
            seg_bytes.len()
        };
        Ok((raw, read_est))
    }

    pub fn read_by_height(&self, height: u64) -> Result<(Vec<u8>, usize), ArchiveError> {
        let loc = self
            .by_height
            .get(&height)
            .ok_or_else(|| ArchiveError::NotFound(format!("height {height}")))?;
        self.read_at_location(loc)
    }

    pub fn read_by_id(&self, block_id_hex: &str) -> Result<(Vec<u8>, usize), ArchiveError> {
        let loc = self
            .by_id
            .get(block_id_hex)
            .ok_or_else(|| ArchiveError::NotFound(format!("block_id {block_id_hex}")))?;
        self.read_at_location(loc)
    }

    /// Reads all canonical blocks in order (decoding each sealed segment exactly once).
    pub fn read_all_canonical(&self) -> Result<Vec<(u64, Hash384, Vec<u8>)>, ArchiveError> {
        let mut out = Vec::with_capacity(self.manifest.block_count as usize);
        for sm in &self.manifest.sealed_segments {
            let p = self.dir.join(SEGMENTS_DIR_NAME).join(&sm.file_name);
            let seg_bytes = fs::read(&p)?;
            if sha3_384_hex(&seg_bytes) != sm.sha3_384_hex {
                return Err(ArchiveError::ChecksumMismatch(format!("segment {}", sm.file_name)));
            }
            let raws = if sm.mode == MODE_SPLIT_SEEK {
                decode_split_seek_segment(&seg_bytes)?
            } else {
                decode_segment(&seg_bytes)?
            };
            if raws.len() != sm.block_count {
                return Err(ArchiveError::Corruption("segment block_count mismatch".into()));
            }
            for (i, raw) in raws.into_iter().enumerate() {
                let blk = Block::decode(&raw)?;
                let bid = block_id(&blk.header.encode());
                out.push((sm.start_height + i as u64, bid, raw));
            }
        }
        for te in &self.manifest.tail_entries {
            let p = self.dir.join(TAIL_DIR_NAME).join(&te.file_name);
            let raw = fs::read(&p)?;
            if sha3_384_hex(&raw) != te.sha3_384_hex {
                return Err(ArchiveError::ChecksumMismatch(format!("tail {}", te.file_name)));
            }
            let blk = Block::decode(&raw)?;
            let bid = block_id(&blk.header.encode());
            if bid.to_hex() != te.block_id_hex {
                return Err(ArchiveError::ChecksumMismatch("tail block_id mismatch".into()));
            }
            out.push((te.height, bid, raw));
        }
        Ok(out)
    }

    /// Structural integrity & checksum verification (NEVER marks blocks consensus-valid!).
    pub fn verify_integrity(&self) -> Result<(usize, String), ArchiveError> {
        let blocks = self.read_all_canonical()?;
        if blocks.len() as u64 != self.manifest.block_count {
            return Err(ArchiveError::Corruption("block count mismatch".into()));
        }
        let mut rolling = String::new();
        for (idx, (h, bid, raw)) in blocks.iter().enumerate() {
            let blk = Block::decode(raw)?;
            if blk.header.height != *h {
                return Err(ArchiveError::Corruption("height mismatch".into()));
            }
            if idx == 0 && bid.to_hex() != self.manifest.genesis_id_hex {
                return Err(ArchiveError::NetworkMismatch("genesis_id mismatch".into()));
            }
            rolling.push_str(&bid.to_hex());
        }
        Ok((blocks.len(), sha3_384_hex(rolling.as_bytes())))
    }

    /// Replays consensus validation using the REAL `Block::decode`, `verify_consensus_header_pow`,
    /// and `plan_block_transition` path (up to `max_blocks_with_pow` when PoW replay is requested).
    /// Returns `(validated_count, state_fingerprint_hex)`.
    pub fn replay_consensus_devnet(
        &self,
        max_blocks: Option<usize>,
    ) -> Result<(usize, String), ArchiveError> {
        let blocks = self.read_all_canonical()?;
        if blocks.is_empty() {
            return Err(ArchiveError::Corruption("empty archive".into()));
        }
        let manifest = ChainManifest::devnet_08_a();
        if self.manifest.chain_id_hex != manifest.chain_id.to_hex() {
            return Err(ArchiveError::NetworkMismatch(
                "archive is not UPOW-DEVNET-0.8-A; refusing devnet consensus replay".into(),
            ));
        }
        let mut state = RefChainState::new_devnet_genesis();
        let mut scratch = ConsensusPowScratch::try_new_devnet()?;
        let limit = max_blocks.unwrap_or(blocks.len()).min(blocks.len());
        for (i, (_h, _bid, raw)) in blocks[..limit].iter().enumerate() {
            let blk = Block::decode(raw)?;
            if i == 0 {
                if block_id(&blk.header.encode()) != manifest.genesis_id {
                    return Err(ArchiveError::NetworkMismatch("genesis mismatch".into()));
                }
                continue;
            }
            let _ = state.apply_block(&blk, &mut scratch)?;
        }
        let fp = state.fingerprint().to_hex();
        Ok((limit, fp))
    }

    pub fn export_canonical(&self, out_dir: &Path) -> Result<usize, ArchiveError> {
        ensure_safe_output_path(out_dir, Some(&self.dir))?;
        fs::create_dir_all(out_dir)?;
        let blocks = self.read_all_canonical()?;
        for (h, bid, raw) in &blocks {
            let p = out_dir.join(format!("block_{h:08}_{}.blk", &bid.to_hex()[..16]));
            write_file_durable(&p, raw, ArchiveFailpoint::None, false)?;
        }
        Ok(blocks.len())
    }
}

/// Append a new block durably to the archive's raw tail (sealing oldest tail chunk into a new
/// generation if `tail_entries.len() > tail_horizon`). Uses atomic manifest switch.
pub fn append_block(
    dir: &Path,
    raw_block: &[u8],
    planner_cfg: PlannerConfig,
    failpoint: ArchiveFailpoint,
) -> Result<u64, ArchiveError> {
    let sess = ArchiveReadSession::open(dir, None)?;
    let blk = Block::decode(raw_block)?;
    let bid = block_id(&blk.header.encode());
    let expected_h = sess.manifest.active_height.checked_add(1)
        .ok_or(ArchiveError::ArithmeticOverflow("height"))?;
    if blk.header.height != expected_h {
        return Err(ArchiveError::InvalidArg(format!(
            "append height mismatch (expected {expected_h}, got {})",
            blk.header.height
        )));
    }
    if blk.header.chain_id.to_hex() != sess.manifest.chain_id_hex {
        return Err(ArchiveError::NetworkMismatch("append block wrong chain_id".into()));
    }
    if blk.header.parent_id.to_hex() != sess.manifest.active_tip_id_hex {
        return Err(ArchiveError::InvalidArg("append parent_id mismatch".into()));
    }

    let new_gen = sess.manifest.generation + 1;
    let mut new_mf = sess.manifest.clone();
    new_mf.generation = new_gen;
    new_mf.index_generation = new_gen;
    new_mf.index_file = format!("{INDEX_FILE_PREFIX}{new_gen}.json");

    let fname = format!("tail_{expected_h:08}_{}.blk", &bid.to_hex()[..16]);
    if matches!(failpoint, ArchiveFailpoint::MidSegmentWrite) {
        let half = raw_block.len() / 2;
        write_file_durable(
            &dir.join(TAIL_DIR_NAME).join(format!("{fname}.tmp")),
            &raw_block[..half],
            ArchiveFailpoint::None,
            false,
        )?;
        return Err(ArchiveError::FailpointTriggered("MidSegmentWrite".into()));
    }
    write_file_durable(
        &dir.join(TAIL_DIR_NAME).join(&fname),
        raw_block,
        failpoint,
        false,
    )?;
    new_mf.tail_entries.push(TailEntryMeta {
        height: expected_h,
        block_id_hex: bid.to_hex(),
        file_name: fname,
        raw_bytes: raw_block.len() as u64,
        sha3_384_hex: sha3_384_hex(raw_block),
    });

    // If raw tail exceeds horizon, seal oldest `compact_batch` blocks into a new immutable segment
    if new_mf.tail_entries.len() > new_mf.tail_horizon {
        let excess = new_mf.tail_entries.len() - new_mf.tail_horizon;
        let to_seal = excess.max(16).min(new_mf.tail_entries.len());
        let drained: Vec<TailEntryMeta> = new_mf.tail_entries.drain(..to_seal).collect();
        let mut raws = Vec::with_capacity(drained.len());
        for te in &drained {
            raws.push(fs::read(dir.join(TAIL_DIR_NAME).join(&te.file_name))?);
        }
        let start_h = drained[0].height;
        let new_segs = encode_segments_for_layout(new_mf.layout, &raws, new_gen, start_h, planner_cfg)?;
        let base_id = new_mf.sealed_segments.len() as u64;
        for (k, (mut sm, bytes)) in new_segs.into_iter().enumerate() {
            sm.seg_id = base_id + k as u64;
            sm.file_name = format!("seg_{:06}_g{new_gen}.upar", sm.seg_id);
            write_file_durable(
                &dir.join(SEGMENTS_DIR_NAME).join(&sm.file_name),
                &bytes,
                failpoint,
                false,
            )?;
            new_mf.sealed_segments.push(sm);
        }
    }

    if matches!(failpoint, ArchiveFailpoint::AfterSegmentBeforeIndex) {
        return Err(ArchiveError::FailpointTriggered("AfterSegmentBeforeIndex".into()));
    }

    new_mf.active_height = expected_h;
    new_mf.active_tip_id_hex = bid.to_hex();
    new_mf.block_count += 1;
    new_mf.finalize_digest()?;

    if matches!(failpoint, ArchiveFailpoint::MidIndexWrite) {
        write_file_durable(
            &dir.join(&new_mf.index_file),
            b"{\"partial\":",
            ArchiveFailpoint::None,
            false,
        )?;
        return Err(ArchiveError::FailpointTriggered("MidIndexWrite".into()));
    }
    if matches!(failpoint, ArchiveFailpoint::InterruptedMigration) {
        return Err(ArchiveError::FailpointTriggered("InterruptedMigration".into()));
    }
    let idx = build_index_from_manifest(dir, &new_mf)?;
    write_file_durable(
        &dir.join(&new_mf.index_file),
        &serde_json::to_vec(&idx)?,
        failpoint,
        false,
    )?;
    if matches!(failpoint, ArchiveFailpoint::AfterIndexBeforeManifest) {
        return Err(ArchiveError::FailpointTriggered("AfterIndexBeforeManifest".into()));
    }
    commit_manifest_atomic(dir, &new_mf, failpoint)?;
    Ok(new_gen)
}

/// Simulate a shallow or deep reorg (including crossing sealed segment boundaries!).
/// Retains the old superseded blocks in `side/` and publishes the new canonical generation atomically.
pub fn simulate_reorg(
    dir: &Path,
    common_ancestor_height: u64,
    new_branch_raw: &[Vec<u8>],
    planner_cfg: PlannerConfig,
    failpoint: ArchiveFailpoint,
) -> Result<u64, ArchiveError> {
    let sess = ArchiveReadSession::open(dir, None)?;
    if new_branch_raw.is_empty() {
        return Err(ArchiveError::InvalidArg("empty reorg branch".into()));
    }
    let old_blocks = sess.read_all_canonical()?;
    let keep_len = usize::try_from(common_ancestor_height + 1)
        .map_err(|_| ArchiveError::ArithmeticOverflow("reorg_anc"))?;
    if keep_len > old_blocks.len() {
        return Err(ArchiveError::InvalidArg("common ancestor beyond tip".into()));
    }

    // Build new canonical sequence while preserving old branch blocks as side branches
    let mut next_blocks: Vec<(u64, Hash384, Vec<u8>)> = old_blocks[..keep_len].to_vec();
    let mut side_blocks: Vec<(u64, Hash384, Vec<u8>)> = Vec::new();
    for b in &old_blocks[keep_len..] {
        side_blocks.push(b.clone());
    }
    let mut prev_bid = next_blocks.last().unwrap().1;
    let mut cur_h = common_ancestor_height;
    for raw in new_branch_raw {
        let blk = Block::decode(raw)?;
        cur_h += 1;
        if blk.header.height != cur_h || blk.header.parent_id != prev_bid {
            return Err(ArchiveError::InvalidArg("reorg branch linkage mismatch".into()));
        }
        let bid = block_id(&blk.header.encode());
        next_blocks.push((cur_h, bid, raw.clone()));
        prev_bid = bid;
    }

    let new_gen = sess.manifest.generation + 1;
    let sealed_len = next_blocks.len().saturating_sub(sess.manifest.tail_horizon);
    let sealed_raw: Vec<Vec<u8>> = next_blocks[..sealed_len].iter().map(|b| b.2.clone()).collect();
    let segs = encode_segments_for_layout(
        sess.manifest.layout,
        &sealed_raw,
        new_gen,
        next_blocks[0].0,
        planner_cfg,
    )?;

    let mut sealed_metas = Vec::with_capacity(segs.len());
    for (sm, bytes) in segs {
        write_file_durable(
            &dir.join(SEGMENTS_DIR_NAME).join(&sm.file_name),
            &bytes,
            failpoint,
            false,
        )?;
        sealed_metas.push(sm);
    }
    let mut tail_metas = Vec::new();
    for (h, bid, raw) in &next_blocks[sealed_len..] {
        let fname = format!("tail_{h:08}_{}.blk", &bid.to_hex()[..16]);
        write_file_durable(
            &dir.join(TAIL_DIR_NAME).join(&fname),
            raw,
            failpoint,
            false,
        )?;
        tail_metas.push(TailEntryMeta {
            height: *h,
            block_id_hex: bid.to_hex(),
            file_name: fname,
            raw_bytes: raw.len() as u64,
            sha3_384_hex: sha3_384_hex(raw),
        });
    }
    let mut side_metas = sess.manifest.side_branches.clone();
    if !side_blocks.is_empty() {
        fs::create_dir_all(dir.join("side"))?;
    }
    for (h, bid, raw) in &side_blocks {
        let fname = format!("side_{h:08}_{}.blk", &bid.to_hex()[..16]);
        write_file_durable(&dir.join("side").join(&fname), raw, failpoint, false)?;
        side_metas.push(SideBranchEntryMeta {
            height: *h,
            block_id_hex: bid.to_hex(),
            file_name: fname,
            raw_bytes: raw.len() as u64,
            sha3_384_hex: sha3_384_hex(raw),
        });
    }

    let mut new_mf = sess.manifest.clone();
    new_mf.generation = new_gen;
    new_mf.index_generation = new_gen;
    new_mf.index_file = format!("{INDEX_FILE_PREFIX}{new_gen}.json");
    new_mf.active_height = next_blocks.last().unwrap().0;
    new_mf.active_tip_id_hex = next_blocks.last().unwrap().1.to_hex();
    new_mf.block_count = next_blocks.len() as u64;
    new_mf.sealed_segments = sealed_metas;
    new_mf.tail_entries = tail_metas;
    new_mf.side_branches = side_metas;
    new_mf.finalize_digest()?;

    if matches!(failpoint, ArchiveFailpoint::MidIndexWrite) {
        write_file_durable(
            &dir.join(&new_mf.index_file),
            b"{\"partial\":",
            ArchiveFailpoint::None,
            false,
        )?;
        return Err(ArchiveError::FailpointTriggered("MidIndexWrite".into()));
    }
    if matches!(failpoint, ArchiveFailpoint::InterruptedMigration) {
        return Err(ArchiveError::FailpointTriggered("InterruptedMigration".into()));
    }
    let idx = build_index_from_manifest(dir, &new_mf)?;
    write_file_durable(
        &dir.join(&new_mf.index_file),
        &serde_json::to_vec(&idx)?,
        failpoint,
        false,
    )?;
    commit_manifest_atomic(dir, &new_mf, failpoint)?;
    Ok(new_gen)
}

/// Rebuilds the height/BlockID lookup index from authoritative sealed segments + raw tail.
pub fn rebuild_index(dir: &Path) -> Result<usize, ArchiveError> {
    let mf_bytes = fs::read(dir.join(MANIFEST_FILE_NAME))?;
    let mut mf: ManifestV1 = serde_json::from_slice(&mf_bytes)?;
    mf.verify_digest()?;
    let idx = build_index_from_manifest(dir, &mf)?;
    let count = idx.entries.len();
    let idx_path = dir.join(&mf.index_file);
    let tmp_idx = dir.join(format!("{}.tmp", mf.index_file));
    write_file_durable(&tmp_idx, &serde_json::to_vec(&idx)?, ArchiveFailpoint::None, false)?;
    fs::rename(&tmp_idx, &idx_path)?;
    mf.index_generation = mf.generation;
    mf.finalize_digest()?;
    commit_manifest_atomic(dir, &mf, ArchiveFailpoint::None)?;
    Ok(count)
}

/// Crash recovery: verifies active manifest & matching index generation (falling back to the
/// highest intact historical manifest snapshot if needed) and removes orphaned temp/stale files.
pub fn recover_archive(dir: &Path) -> Result<RecoveryReport, ArchiveError> {
    let mut recovered_flag = false;
    let manifest = match fs::read(dir.join(MANIFEST_FILE_NAME))
        .ok()
        .and_then(|b| serde_json::from_slice::<ManifestV1>(&b).ok())
        .filter(|m| m.verify_digest().is_ok())
    {
        Some(m) => {
            let idx_ok = fs::read(dir.join(&m.index_file))
                .ok()
                .and_then(|b| serde_json::from_slice::<IndexFileV1>(&b).ok())
                .filter(|i| i.verify_digest().is_ok() && i.generation == m.generation)
                .is_some();
            if idx_ok && m.index_generation == m.generation {
                m
            } else {
                recovered_flag = true;
                find_latest_valid_manifest_snapshot(dir)?
            }
        }
        None => {
            recovered_flag = true;
            find_latest_valid_manifest_snapshot(dir)?
        }
    };

    if recovered_flag {
        commit_manifest_atomic(dir, &manifest, ArchiveFailpoint::None)?;
    }

    // Collect referenced files
    let mut live_segs: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for s in &manifest.sealed_segments {
        live_segs.insert(&s.file_name);
    }
    let mut live_tails: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for t in &manifest.tail_entries {
        live_tails.insert(&t.file_name);
    }

    let mut orphans = 0usize;
    // Clean stale top-level .tmp and non-active index_gen_*.json
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let p = e.path();
            if !p.is_file() {
                continue;
            }
            let is_tmp = name.contains(".tmp");
            let is_stale_idx = name.starts_with(INDEX_FILE_PREFIX) && name != manifest.index_file;
            if is_tmp || is_stale_idx {
                let _ = fs::remove_file(p);
                orphans += 1;
            }
        }
    }
    // Clean orphaned segment files
    if let Ok(rd) = fs::read_dir(dir.join(SEGMENTS_DIR_NAME)) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if !live_segs.contains(name.as_str()) {
                let _ = fs::remove_file(e.path());
                orphans += 1;
            }
        }
    }
    // Clean orphaned tail files
    if let Ok(rd) = fs::read_dir(dir.join(TAIL_DIR_NAME)) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if !live_tails.contains(name.as_str()) {
                let _ = fs::remove_file(e.path());
                orphans += 1;
            }
        }
    }

    Ok(RecoveryReport {
        active_generation: manifest.generation,
        index_generation: manifest.index_generation,
        orphan_files_removed: orphans,
        recovered_from_temp_or_corrupt: recovered_flag,
    })
}

fn find_latest_valid_manifest_snapshot(dir: &Path) -> Result<ManifestV1, ArchiveError> {
    let mut best: Option<ManifestV1> = None;
    for e in fs::read_dir(dir)?.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if !(name.starts_with("manifest_gen_") && name.ends_with(".json")) {
            continue;
        }
        let Ok(bytes) = fs::read(e.path()) else { continue };
        let Ok(m) = serde_json::from_slice::<ManifestV1>(&bytes) else { continue };
        if m.verify_digest().is_err() || m.index_generation != m.generation {
            continue;
        }
        let idx_ok = fs::read(dir.join(&m.index_file))
            .ok()
            .and_then(|b| serde_json::from_slice::<IndexFileV1>(&b).ok())
            .filter(|i| i.verify_digest().is_ok() && i.generation == m.generation)
            .is_some();
        if !idx_ok {
            continue;
        }
        if best.as_ref().map(|b| m.generation > b.generation).unwrap_or(true) {
            best = Some(m);
        }
    }
    best.ok_or_else(|| ArchiveError::Corruption("no intact manifest generation found during recovery".into()))
}
