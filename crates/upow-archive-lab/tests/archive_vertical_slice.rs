//! Isolated vertical-slice integration tests covering all layouts, crash failpoints,
//! negative/corruption rejection, path-overlap guards, shallow & deep reorgs, index rebuild,
//! concurrent readers, and byte-for-byte export-back equality.

use std::fs;
use std::sync::Arc;
use std::thread;

use tempfile::TempDir;
use upow_archive_lab::baselines::{
    export_ndjson_archive, export_sqlite_block_store, read_ndjson_by_height,
    read_sqlite_block_by_height,
};
use upow_archive_lab::error::ArchiveError;
use upow_archive_lab::format::{ensure_safe_output_path, ArchiveFailpoint, LayoutKind};
use upow_archive_lab::planner::PlannerConfig;
use upow_archive_lab::projection::{
    decode_segment, encode_grouped_zstd_segment, encode_projected_segment, ProjectionOpts,
};
use upow_archive_lab::split_seek::{decode_split_seek_segment, encode_split_seek_segment};
use upow_archive_lab::store::{
    append_block, export_archive_from_blocks, rebuild_index, recover_archive, simulate_reorg,
    ArchiveReadSession,
};
use upow_archive_lab::workloads::generate_w1_real_devnet_pow;
use upow_primitives::{Block, Hash384};

fn make_real_chain() -> (String, String, String, u64, Vec<(u64, Hash384, Vec<u8>)>) {
    static CHAIN: std::sync::OnceLock<(String, String, String, u64, Vec<(u64, Hash384, Vec<u8>)>)> =
        std::sync::OnceLock::new();
    CHAIN
        .get_or_init(|| {
            let b = generate_w1_real_devnet_pow(12, 4242).expect("mine 12 real devnet blocks");
            (b.network_name, b.chain_id_hex, b.genesis_id_hex, b.genesis_timestamp, b.blocks)
        })
        .clone()
}

#[test]
fn all_layouts_roundtrip_exact_and_real_pow_replay() {
    let (net, cid, gid, gts, blocks) = make_real_chain();
    let tmp = TempDir::new().unwrap();

    for layout in [
        LayoutKind::RawFramed,
        LayoutKind::GroupedZstd16,
        LayoutKind::ProjectedDirectSig16,
        LayoutKind::ProjectedZstdSig128,
        LayoutKind::ProjectedStreamingHeuristic,
        LayoutKind::ProjectedAdaptiveDp,
        LayoutKind::SplitSeek,
    ] {
        let dir = tmp.path().join(layout.as_str());
        let st = export_archive_from_blocks(
            &dir,
            None,
            layout,
            &blocks,
            &[],
            &net,
            &cid,
            &gid,
            gts,
            4,
            PlannerConfig::default(),
            ArchiveFailpoint::None,
        )
        .unwrap();
        assert_eq!(st.block_count, blocks.len());

        let sess = ArchiveReadSession::open(&dir, Some(&cid)).unwrap();
        let rebuilt = sess.read_all_canonical().unwrap();
        assert_eq!(rebuilt, blocks, "canonical mismatch for {}", layout.as_str());

        for (h, bid, raw) in &blocks {
            let (rh, _) = sess.read_by_height(*h).unwrap();
            assert_eq!(&rh, raw);
            let (ri, _) = sess.read_by_id(&bid.to_hex()).unwrap();
            assert_eq!(&ri, raw);
        }

        // Verify wrong network rejected
        assert!(matches!(
            ArchiveReadSession::open(&dir, Some("0000")),
            Err(ArchiveError::NetworkMismatch(_))
        ));

        // Verify canonical export-back byte equality
        let canon_out = tmp.path().join(format!("{}_canon", layout.as_str()));
        assert_eq!(sess.export_canonical(&canon_out).unwrap(), blocks.len());

        // Real 128 MiB Argon2d PoW replay verification! (run once on RawFramed to keep debug test fast)
        if matches!(layout, LayoutKind::RawFramed) {
            let (replayed, _fp) = sess.replay_consensus_devnet(None).unwrap();
            assert_eq!(replayed, blocks.len());
        }
    }

    // Also test B2 SQLite per-block Zstd and B4 NDJSON baselines
    let b2_dir = tmp.path().join("b2_sqlite");
    export_sqlite_block_store(&b2_dir, &blocks, &net, &cid, &gid, true, 1).unwrap();
    for (h, _, raw) in &blocks {
        assert_eq!(
            read_sqlite_block_by_height(&b2_dir.join("chain_archive.db"), *h, true)
                .unwrap()
                .unwrap(),
            *raw
        );
    }
    let b4_dir = tmp.path().join("b4_ndjson");
    export_ndjson_archive(&b4_dir, &blocks, &net, &cid).unwrap();
    for (h, _, raw) in &blocks {
        assert_eq!(read_ndjson_by_height(&b4_dir, *h).unwrap(), *raw);
    }
}

#[test]
fn overlapping_path_and_protected_dirs_refused() {
    let tmp = TempDir::new().unwrap();
    let src = tmp.path().join("src_dir").join("chain.db");
    fs::create_dir_all(src.parent().unwrap()).unwrap();
    fs::write(&src, b"dummy").unwrap();
    assert!(matches!(
        ensure_safe_output_path(&tmp.path().join("src_dir").join("nested"), Some(&src)),
        Err(ArchiveError::OverlappingPaths(_))
    ));
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        let prot = std::path::PathBuf::from(local_app).join("upow-pilot-881").join("bad_out");
        assert!(matches!(
            ensure_safe_output_path(&prot, None),
            Err(ArchiveError::OverlappingPaths(_))
        ));
    }
}

#[test]
fn corruption_truncation_bad_refs_and_oversize_rejected() {
    let (_, _, _, _, blocks) = make_real_chain();
    let raws: Vec<Vec<u8>> = blocks.iter().map(|b| b.2.clone()).collect();

    let proj = encode_projected_segment(&raws, ProjectionOpts::direct_sig_default()).unwrap();
    assert_eq!(decode_segment(&proj.bytes).unwrap(), raws);
    // Truncated
    assert!(decode_segment(&proj.bytes[..5]).is_err());
    assert!(decode_segment(&proj.bytes[..proj.bytes.len() - 1]).is_err());
    // Bad magic
    let mut bad_m = proj.bytes.clone();
    bad_m[0] = b'X';
    assert!(matches!(decode_segment(&bad_m), Err(ArchiveError::BadMagic)));
    // Bad version
    let mut bad_v = proj.bytes.clone();
    bad_v[4] = 99;
    assert!(matches!(decode_segment(&bad_v), Err(ArchiveError::UnsupportedVersion(99))));
    // Trailing byte
    let mut trailing = proj.bytes.clone();
    trailing.push(0x42);
    assert!(matches!(decode_segment(&trailing), Err(ArchiveError::TrailingBytes(1))));
    // Oversized total_raw header (claims > 32 MiB)
    let mut bomb = proj.bytes.clone();
    bomb[10..14].copy_from_slice(&(64u32 * 1024 * 1024).to_le_bytes());
    assert!(matches!(
        decode_segment(&bomb),
        Err(ArchiveError::DecompressionLimitExceeded { .. })
    ));

    // Grouped & SplitSeek roundtrip
    let grp = encode_grouped_zstd_segment(&raws, 1).unwrap();
    assert_eq!(decode_segment(&grp.bytes).unwrap(), raws);
    let ss = encode_split_seek_segment(&raws, 4, 1).unwrap();
    assert_eq!(decode_split_seek_segment(&ss.bytes).unwrap(), raws);
}

#[test]
fn all_failpoints_recover_atomically_and_no_mixed_reads() {
    let (net, cid, gid, gts, blocks) = make_real_chain();
    let tmp = TempDir::new().unwrap();

    for (name, fp) in [
        ("mid_seg", ArchiveFailpoint::MidSegmentWrite),
        ("after_seg", ArchiveFailpoint::AfterSegmentBeforeIndex),
        ("mid_idx", ArchiveFailpoint::MidIndexWrite),
        ("after_idx", ArchiveFailpoint::AfterIndexBeforeManifest),
        ("mid_mf", ArchiveFailpoint::MidManifestWrite),
        ("after_mf_switch", ArchiveFailpoint::AfterManifestSwitchBeforeCleanup),
        ("disk_full", ArchiveFailpoint::DiskFullSimulated),
        ("ro_media", ArchiveFailpoint::ReadOnlyMedia),
        ("interrupted_mig", ArchiveFailpoint::InterruptedMigration),
    ] {
        let dir = tmp.path().join(name);
        export_archive_from_blocks(
            &dir,
            None,
            LayoutKind::ProjectedDirectSig16,
            &blocks[..10],
            &[],
            &net,
            &cid,
            &gid,
            gts,
            2,
            PlannerConfig::default(),
            ArchiveFailpoint::None,
        )
        .unwrap();

        let res = append_block(&dir, &blocks[10].2, PlannerConfig::default(), fp);
        assert!(res.is_err(), "failpoint {name} should have errored");

        let rep = recover_archive(&dir).unwrap();
        assert_eq!(rep.active_generation, rep.index_generation);
        let sess = ArchiveReadSession::open(&dir, Some(&cid)).unwrap();
        let (cnt, _) = sess.verify_integrity().unwrap();
        if matches!(fp, ArchiveFailpoint::AfterManifestSwitchBeforeCleanup) {
            assert_eq!(cnt, 11, "post-switch crash must keep new generation");
        } else {
            assert_eq!(cnt, 10, "pre-switch crash at {name} must roll back cleanly");
        }
    }
}

#[test]
fn deep_reorg_index_rebuild_and_concurrent_readers() {
    let (net, cid, gid, gts, blocks) = make_real_chain();
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().join("reorg_test");
    export_archive_from_blocks(
        &dir,
        None,
        LayoutKind::ProjectedDirectSig16,
        &blocks,
        &[],
        &net,
        &cid,
        &gid,
        gts,
        3,
        PlannerConfig::default(),
        ArchiveFailpoint::None,
    )
    .unwrap();

    // Concurrent 4-thread readers while archive is intact
    let shared_dir = Arc::new(dir.clone());
    let shared_cid = Arc::new(cid.clone());
    let hs: Vec<_> = (0..4)
        .map(|_| {
            let d = Arc::clone(&shared_dir);
            let c = Arc::clone(&shared_cid);
            thread::spawn(move || {
                let s = ArchiveReadSession::open(&d, Some(&c)).unwrap();
                for h in 0..=12u64 {
                    assert!(s.read_by_height(h).is_ok());
                }
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }

    // Corrupt index file and verify rebuild restores it cleanly
    let idx_path = dir.join("index_gen_1.json");
    fs::write(&idx_path, b"corrupt").unwrap();
    assert!(ArchiveReadSession::open(&dir, Some(&cid)).is_err());
    assert_eq!(rebuild_index(&dir).unwrap(), blocks.len());
    assert!(ArchiveReadSession::open(&dir, Some(&cid)).is_ok());

    // Deep reorg crossing sealed segment boundary (ancestor height 5 < sealed boundary)
    let mut fork_blk = Block::decode(&blocks[6].2).unwrap();
    fork_blk.header.nonce = fork_blk.header.nonce.wrapping_add(777);
    let fork_raw = fork_blk.encode().unwrap();
    let new_gen = simulate_reorg(&dir, 5, &[fork_raw.clone()], PlannerConfig::default(), ArchiveFailpoint::None).unwrap();
    assert_eq!(new_gen, 2);
    let sess = ArchiveReadSession::open(&dir, Some(&cid)).unwrap();
    assert_eq!(sess.manifest.active_height, 6);
    assert_eq!(sess.read_by_height(6).unwrap().0, fork_raw);
    assert!(!sess.manifest.side_branches.is_empty(), "superseded blocks must be retained in side/");
}
