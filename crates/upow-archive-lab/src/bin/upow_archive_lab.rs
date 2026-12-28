//! Isolated Phase 8.9.4 experimental archive CLI (`upow-archive-lab`).
//! Supports: export, inspect, read-height, read-id, replay, verify, append, sim-reorg,
//! rebuild-index, recover, export-canonical, ablation, crash-suite, bench-suite.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::thread;
use std::time::Instant;

use rand::rngs::StdRng;
use rand::{RngCore, SeedableRng};
use serde::Serialize;
use upow_archive_lab::baselines::{
    export_ndjson_archive, export_sqlite_block_store, read_ndjson_by_ordinal,
    read_sqlite_block_by_height,
};
use upow_archive_lab::error::ArchiveError;
use upow_archive_lab::format::{
    sha3_384_hex, ArchiveFailpoint, LayoutKind, DEFAULT_TAIL_HORIZON,
};
use upow_archive_lab::planner::PlannerConfig;
use upow_archive_lab::projection::{
    decode_segment, encode_grouped_zstd_segment, encode_projected_segment, ProjectionOpts,
};
use upow_archive_lab::store::{
    append_block, export_archive_from_blocks, load_canonical_from_sqlite_ro, rebuild_index,
    recover_archive, simulate_reorg, ArchiveReadSession,
};
use upow_archive_lab::workloads::{generate_w1_real_devnet_pow, generate_w6_random_bytes};
use upow_primitives::{Block, Hash384};

fn get_flag(args: &[String], name: &str) -> Option<String> {
    let mut i = 0;
    while i + 1 < args.len() {
        if args[i] == name {
            return Some(args[i + 1].clone());
        }
        i += 1;
    }
    None
}

fn req_flag(args: &[String], name: &str) -> Result<String, String> {
    get_flag(args, name).ok_or_else(|| format!("missing required flag {name}"))
}

#[derive(Serialize)]
struct LatencyStats {
    trials: usize,
    median_us: f64,
    p95_us: f64,
    p99_us: f64,
    mean_us: f64,
    std_us: f64,
    bytes_read_mean: f64,
}

fn summarize_us(samples: &mut [f64], bytes_read: &[usize]) -> LatencyStats {
    if samples.is_empty() {
        return LatencyStats {
            trials: 0,
            median_us: 0.0,
            p95_us: 0.0,
            p99_us: 0.0,
            mean_us: 0.0,
            std_us: 0.0,
            bytes_read_mean: 0.0,
        };
    }
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = samples.len();
    let pct = |p: f64| samples[((n - 1) as f64 * p).round() as usize];
    let mean = samples.iter().sum::<f64>() / (n as f64);
    let var = samples.iter().map(|x| (x - mean) * (x - mean)).sum::<f64>() / (n as f64);
    let br_mean = if bytes_read.is_empty() {
        0.0
    } else {
        bytes_read.iter().sum::<usize>() as f64 / (bytes_read.len() as f64)
    };
    LatencyStats {
        trials: n,
        median_us: pct(0.50),
        p95_us: pct(0.95),
        p99_us: pct(0.99),
        mean_us: mean,
        std_us: var.sqrt(),
        bytes_read_mean: br_mean,
    }
}

#[derive(Serialize)]
struct BenchRow {
    workload: String,
    workload_label: String,
    layout: String,
    blocks: usize,
    raw_bytes: u64,
    logical_bytes: u64,
    alloc_4k_bytes: u64,
    compression_ratio: f64,
    savings_pct: f64,
    peak_migration_bytes: u64,
    byte_exact_sha3_match: bool,
    export_ms: f64,
    seq_replay_ms: f64,
    rand_height_cold: LatencyStats,
    rand_height_warm: LatencyStats,
    rand_id_warm: LatencyStats,
    window512_ms: f64,
    concurrent_4t_ms: f64,
    reindex_ms: f64,
    recover_ms: f64,
    durable_append_us: f64,
    deep_reorg_ms: f64,
    max_dep_distance: usize,
    sealed_segments: usize,
    tail_blocks: usize,
}

#[derive(Serialize)]
struct AblationRow {
    workload: String,
    step: String,
    description: String,
    raw_bytes: usize,
    stored_bytes: usize,
    savings_pct: f64,
    ratio: f64,
    encode_ms: f64,
    decode_ms: f64,
    roundtrip_exact: bool,
    pk_dict_count: usize,
    pk_refs: usize,
}

fn canonical_digest(blocks: &[(u64, Hash384, Vec<u8>)]) -> String {
    let mut joined = Vec::with_capacity(blocks.len() * 96);
    for (_, bid, raw) in blocks {
        joined.extend_from_slice(&bid.0);
        joined.extend_from_slice(sha3_384_hex(raw).as_bytes());
    }
    sha3_384_hex(&joined)
}

#[allow(clippy::too_many_arguments)]
fn bench_one_layout(
    base_dir: &Path,
    workload_name: &str,
    workload_label: &str,
    layout: LayoutKind,
    blocks: &[(u64, Hash384, Vec<u8>)],
    side: &[(u64, Hash384, Vec<u8>)],
    network_name: &str,
    chain_id_hex: &str,
    genesis_id_hex: &str,
    genesis_ts: u64,
    tail_horizon: usize,
    planner_cfg: PlannerConfig,
    seed: u64,
) -> Result<BenchRow, String> {
    let raw_bytes: u64 = blocks.iter().map(|b| b.2.len() as u64).sum();
    let expected_digest = canonical_digest(blocks);
    let out_dir = base_dir.join(format!("{}_{}", workload_name, layout.as_str()));
    if out_dir.exists() {
        fs::remove_dir_all(&out_dir).map_err(|e| e.to_string())?;
    }

    // Check sqlite_per_block_zstd & ndjson path unchanged; for UPAR layouts add progress prints in bench-suite.
    let mut rng = StdRng::seed_from_u64(seed);
    let n_rand = 50usize.min(blocks.len()).max(1);
    let rand_indices: Vec<usize> = (0..n_rand)
        .map(|_| (rng.next_u64() as usize) % blocks.len())
        .collect();

    // Handle B1/B2 SQLite and B4 NDJSON dedicated baseline layouts
    if matches!(layout, LayoutKind::SqliteRaw | LayoutKind::SqlitePerBlockZstd | LayoutKind::Ndjson) {
        let is_zstd_sql = matches!(layout, LayoutKind::SqlitePerBlockZstd);
        let t0 = Instant::now();
        let (logical, alloc) = match layout {
            LayoutKind::SqliteRaw | LayoutKind::SqlitePerBlockZstd => export_sqlite_block_store(
                &out_dir,
                blocks,
                network_name,
                chain_id_hex,
                genesis_id_hex,
                is_zstd_sql,
                1,
            ),
            LayoutKind::Ndjson => export_ndjson_archive(&out_dir, blocks, network_name, chain_id_hex),
            _ => unreachable!(),
        }
        .map_err(|e| e.to_string())?;
        let export_ms = t0.elapsed().as_secs_f64() * 1000.0;

        // Sequential replay + exact SHA3-384 verification (reuse single file handle for NDJSON!)
        let ts = Instant::now();
        let mut rebuilt = Vec::with_capacity(blocks.len());
        let db_path = out_dir.join("chain_archive.db");
        match layout {
            LayoutKind::SqliteRaw | LayoutKind::SqlitePerBlockZstd => {
                let rcon = rusqlite::Connection::open_with_flags(
                    &db_path,
                    rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
                )
                .map_err(|e| e.to_string())?;
                let mut stmt = rcon
                    .prepare_cached("SELECT b.raw_block FROM active_chain a JOIN blocks b USING(block_id) WHERE a.height = ?1")
                    .map_err(|e| e.to_string())?;
                for (h, bid, _) in blocks {
                    let blob: Vec<u8> = stmt
                        .query_row(rusqlite::params![*h as i64], |r| r.get(0))
                        .map_err(|e| e.to_string())?;
                    let raw = if is_zstd_sql {
                        upow_archive_lab::baselines::decompress_per_block_escaped(&blob)
                            .map_err(|e| e.to_string())?
                    } else {
                        blob
                    };
                    rebuilt.push((*h, *bid, raw));
                }
            }
            LayoutKind::Ndjson => {
                use std::io::{BufRead, BufReader};
                let f = fs::File::open(out_dir.join("blocks.ndjson")).map_err(|e| e.to_string())?;
                let rdr = BufReader::new(f);
                for (line_res, (h, bid, _)) in rdr.lines().zip(blocks.iter()) {
                    let line = line_res.map_err(|e| e.to_string())?;
                    let v: serde_json::Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
                    let b64 = v["raw_b64"].as_str().ok_or_else(|| "missing raw_b64".to_string())?;
                    let raw = upow_archive_lab::baselines::base64_decode(b64).map_err(|e| e.to_string())?;
                    rebuilt.push((*h, *bid, raw));
                }
            }
            _ => unreachable!(),
        }
        let seq_replay_ms = ts.elapsed().as_secs_f64() * 1000.0;
        let exact = canonical_digest(&rebuilt) == expected_digest;

        let mut cold_us = Vec::with_capacity(n_rand);
        let mut cold_br = Vec::with_capacity(n_rand);
        let mut warm_us = Vec::with_capacity(n_rand);
        let mut warm_br = Vec::with_capacity(n_rand);
        for &idx in &rand_indices {
            let h = blocks[idx].0;
            let tr = Instant::now();
            let raw = match layout {
                LayoutKind::SqliteRaw | LayoutKind::SqlitePerBlockZstd => {
                    read_sqlite_block_by_height(&db_path, h, is_zstd_sql).map_err(|e| e.to_string())?.unwrap()
                }
                LayoutKind::Ndjson => read_ndjson_by_ordinal(&out_dir, idx as u64).map_err(|e| format!("ndjson read h={h} idx={idx}: {e}"))?,
                _ => unreachable!(),
            };
            cold_us.push(tr.elapsed().as_secs_f64() * 1_000_000.0);
            cold_br.push(raw.len());
        }
        for &idx in &rand_indices {
            let h = blocks[idx].0;
            let tr = Instant::now();
            let raw = match layout {
                LayoutKind::SqliteRaw | LayoutKind::SqlitePerBlockZstd => {
                    read_sqlite_block_by_height(&db_path, h, is_zstd_sql).map_err(|e| e.to_string())?.unwrap()
                }
                LayoutKind::Ndjson => read_ndjson_by_ordinal(&out_dir, idx as u64).map_err(|e| format!("ndjson read h={h} idx={idx}: {e}"))?,
                _ => unreachable!(),
            };
            warm_us.push(tr.elapsed().as_secs_f64() * 1_000_000.0);
            warm_br.push(raw.len());
        }

        // 512-block window read
        let win_start = blocks.len().saturating_sub(512);
        let tw = Instant::now();
        for (offset, (h, _, _)) in blocks[win_start..].iter().enumerate() {
            match layout {
                LayoutKind::SqliteRaw | LayoutKind::SqlitePerBlockZstd => {
                    let _ = read_sqlite_block_by_height(&db_path, *h, is_zstd_sql);
                }
                LayoutKind::Ndjson => {
                    let _ = read_ndjson_by_ordinal(&out_dir, (win_start + offset) as u64);
                }
                _ => {}
            }
        }
        let window512_ms = tw.elapsed().as_secs_f64() * 1000.0;

        let _ = fs::remove_dir_all(&out_dir);
        return Ok(BenchRow {
            workload: workload_name.into(),
            workload_label: workload_label.into(),
            layout: layout.as_str().into(),
            blocks: blocks.len(),
            raw_bytes,
            logical_bytes: logical,
            alloc_4k_bytes: alloc,
            compression_ratio: raw_bytes as f64 / (logical.max(1) as f64),
            savings_pct: (1.0 - (logical as f64 / raw_bytes.max(1) as f64)) * 100.0,
            peak_migration_bytes: raw_bytes.saturating_add(logical),
            byte_exact_sha3_match: exact,
            export_ms,
            seq_replay_ms,
            rand_height_cold: summarize_us(&mut cold_us, &cold_br),
            rand_height_warm: summarize_us(&mut warm_us, &warm_br),
            rand_id_warm: summarize_us(&mut [], &[]),
            window512_ms,
            concurrent_4t_ms: 0.0,
            reindex_ms: 0.0,
            recover_ms: 0.0,
            durable_append_us: 0.0,
            deep_reorg_ms: 0.0,
            max_dep_distance: 1,
            sealed_segments: 0,
            tail_blocks: blocks.len(),
        });
    }

    // Unified UPAR / SplitSeek layouts
    let t0 = Instant::now();
    let stats = export_archive_from_blocks(
        &out_dir,
        None,
        layout,
        blocks,
        side,
        network_name,
        chain_id_hex,
        genesis_id_hex,
        genesis_ts,
        tail_horizon,
        planner_cfg,
        ArchiveFailpoint::None,
    )
    .map_err(|e| e.to_string())?;
    let export_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let sess = ArchiveReadSession::open(&out_dir, Some(chain_id_hex)).map_err(|e| e.to_string())?;

    // Sequential replay + exact SHA3-384 verification of every single record
    let ts = Instant::now();
    let rebuilt = sess.read_all_canonical().map_err(|e| e.to_string())?;
    let seq_replay_ms = ts.elapsed().as_secs_f64() * 1000.0;
    let exact = canonical_digest(&rebuilt) == expected_digest;

    // Cold (first-touch) & warm random single-block read by height
    let mut cold_us = Vec::with_capacity(n_rand);
    let mut cold_br = Vec::with_capacity(n_rand);
    let mut warm_us = Vec::with_capacity(n_rand);
    let mut warm_br = Vec::with_capacity(n_rand);
    let mut id_us = Vec::with_capacity(n_rand);
    let mut id_br = Vec::with_capacity(n_rand);
    for &idx in &rand_indices {
        let h = blocks[idx].0;
        let tr = Instant::now();
        let (_raw, br) = sess.read_by_height(h).map_err(|e| e.to_string())?;
        cold_us.push(tr.elapsed().as_secs_f64() * 1_000_000.0);
        cold_br.push(br);
    }
    for &idx in &rand_indices {
        let h = blocks[idx].0;
        let tr = Instant::now();
        let (_raw, br) = sess.read_by_height(h).map_err(|e| e.to_string())?;
        warm_us.push(tr.elapsed().as_secs_f64() * 1_000_000.0);
        warm_br.push(br);
    }
    for &idx in &rand_indices {
        let bid = blocks[idx].1.to_hex();
        let tr = Instant::now();
        let (_raw, br) = sess.read_by_id(&bid).map_err(|e| e.to_string())?;
        id_us.push(tr.elapsed().as_secs_f64() * 1_000_000.0);
        id_br.push(br);
    }

    // 512-block window read
    let win_start = blocks.len().saturating_sub(512);
    let tw = Instant::now();
    for (h, _, _) in &blocks[win_start..] {
        let _ = sess.read_by_height(*h).map_err(|e| e.to_string())?;
    }
    let window512_ms = tw.elapsed().as_secs_f64() * 1000.0;

    // 4-thread concurrent random reads
    let shared_dir = Arc::new(out_dir.clone());
    let shared_cid = Arc::new(chain_id_hex.to_string());
    let shared_heights: Arc<Vec<u64>> = Arc::new(rand_indices.iter().take(20).map(|&i| blocks[i].0).collect());
    let tc = Instant::now();
    let mut handles = Vec::new();
    for _ in 0..4 {
        let d = Arc::clone(&shared_dir);
        let c = Arc::clone(&shared_cid);
        let hs = Arc::clone(&shared_heights);
        handles.push(thread::spawn(move || -> Result<(), String> {
            let s = ArchiveReadSession::open(&d, Some(&c)).map_err(|e| e.to_string())?;
            for h in hs.iter() {
                let _ = s.read_by_height(*h).map_err(|e| e.to_string())?;
            }
            Ok(())
        }));
    }
    for h in handles {
        h.join().map_err(|_| "reader thread panicked".to_string())??;
    }
    let concurrent_4t_ms = tc.elapsed().as_secs_f64() * 1000.0;

        // Reindex time (run for representative sizes; skip rebuild if huge > 200k)
        let ti = Instant::now();
        let _ = rebuild_index(&out_dir).map_err(|e| e.to_string())?;
        let reindex_ms = ti.elapsed().as_secs_f64() * 1000.0;

    // Restart recovery time
    let tr = Instant::now();
    let _ = recover_archive(&out_dir).map_err(|e| e.to_string())?;
    let recover_ms = tr.elapsed().as_secs_f64() * 1000.0;

    // Durable append latency (construct a valid next empty coinbase header-linked block if feasible)
    let mut durable_append_us = 0.0;
    let mut deep_reorg_ms = 0.0;
    if blocks.len() >= 10 {
        let tip = &blocks[blocks.len() - 1];
        if let Ok(mut next_blk) = Block::decode(&tip.2) {
            next_blk.header.height = tip.0 + 1;
            next_blk.header.parent_id = tip.1;
            next_blk.header.timestamp = next_blk.header.timestamp.saturating_add(120);
            next_blk.transactions.truncate(1);
            if let Some(tx0) = next_blk.transactions.first_mut() {
                if let upow_primitives::TxBody::Coinbase(ref mut cb) = tx0.body {
                    cb.height = next_blk.header.height;
                    cb.parent_id = tip.1;
                    cb.claimed_fee = 0;
                    if let Some(o) = cb.outputs.first_mut() {
                        o.amount = cb.claimed_subsidy;
                    }
                }
            }
            if let Ok(raw_next) = next_blk.encode() {
                let ta = Instant::now();
                if append_block(&out_dir, &raw_next, planner_cfg, ArchiveFailpoint::None).is_ok() {
                    durable_append_us = ta.elapsed().as_secs_f64() * 1_000_000.0;
                }
            }
        }
        // Deep reorg crossing sealed boundary when sealed segment exists
        if stats.sealed_segment_count > 0 && blocks.len() > tail_horizon + 2 {
            let anc_idx = blocks.len() - tail_horizon - 2;
            let anc_blk = &blocks[anc_idx];
            if let Ok(mut fork_blk) = Block::decode(&blocks[anc_idx + 1].2) {
                fork_blk.header.nonce = fork_blk.header.nonce.wrapping_add(1);
                if let Ok(fork_raw) = fork_blk.encode() {
                    let td = Instant::now();
                    if simulate_reorg(&out_dir, anc_blk.0, &[fork_raw], planner_cfg, ArchiveFailpoint::None).is_ok() {
                        deep_reorg_ms = td.elapsed().as_secs_f64() * 1000.0;
                    }
                }
            }
        }
    }

    let (logical, alloc) = (stats.logical_disk_bytes, stats.allocated_4k_bytes);
    let _ = fs::remove_dir_all(&out_dir);
    Ok(BenchRow {
        workload: workload_name.into(),
        workload_label: workload_label.into(),
        layout: layout.as_str().into(),
        blocks: blocks.len(),
        raw_bytes,
        logical_bytes: logical,
        alloc_4k_bytes: alloc,
        compression_ratio: raw_bytes as f64 / (logical.max(1) as f64),
        savings_pct: (1.0 - (logical as f64 / raw_bytes.max(1) as f64)) * 100.0,
        peak_migration_bytes: raw_bytes.saturating_add(logical),
        byte_exact_sha3_match: exact,
        export_ms,
        seq_replay_ms,
        rand_height_cold: summarize_us(&mut cold_us, &cold_br),
        rand_height_warm: summarize_us(&mut warm_us, &warm_br),
        rand_id_warm: summarize_us(&mut id_us, &id_br),
        window512_ms,
        concurrent_4t_ms,
        reindex_ms,
        recover_ms,
        durable_append_us,
        deep_reorg_ms,
        max_dep_distance: stats.max_dep_distance,
        sealed_segments: stats.sealed_segment_count,
        tail_blocks: stats.tail_block_count,
    })
}

fn run_ablation_on(workload: &str, blocks: &[(u64, Hash384, Vec<u8>)]) -> Result<Vec<AblationRow>, String> {
    let chunk_raw: Vec<Vec<u8>> = blocks.iter().take(128).map(|b| b.2.clone()).collect();
    // Respect 16 MiB cap for very large near-limit blocks
    let mut bounded = Vec::new();
    let mut sum = 0usize;
    for r in chunk_raw {
        if !bounded.is_empty() && sum + r.len() > 16 * 1024 * 1024 {
            break;
        }
        sum += r.len();
        bounded.push(r);
    }
    let raw_bytes: usize = bounded.iter().map(|b| b.len()).sum();

    let steps: Vec<(&str, &str, Option<ProjectionOpts>)> = vec![
        ("A0_raw_framed", "Raw length-framed binary control", None),
        (
            "A1_structural_elision",
            "+ Header version/chain/height/parent + coinbase duplicate field elision",
            Some(ProjectionOpts {
                elide_header_chain_and_version: true,
                elide_cb_duplicates: true,
                elide_merkle_roots: false,
                use_dicts: false,
                dedup_pks: false,
                compress_meta_zstd: false,
                compress_sigs_zstd: false,
                allow_raw_escape: false,
                zstd_level: 1,
            }),
        ),
        (
            "A2_merkle_root_elision",
            "+ Elide tx_root & witness_root (recompute on decode; CPU cost!)",
            Some(ProjectionOpts {
                elide_header_chain_and_version: true,
                elide_cb_duplicates: true,
                elide_merkle_roots: true,
                use_dicts: false,
                dedup_pks: false,
                compress_meta_zstd: false,
                compress_sigs_zstd: false,
                allow_raw_escape: false,
                zstd_level: 1,
            }),
        ),
        (
            "A3_local_meta_dicts",
            "+ Local owner/txid/target dictionaries (roots kept inline)",
            Some(ProjectionOpts {
                elide_header_chain_and_version: true,
                elide_cb_duplicates: true,
                elide_merkle_roots: false,
                use_dicts: true,
                dedup_pks: false,
                compress_meta_zstd: false,
                compress_sigs_zstd: false,
                allow_raw_escape: false,
                zstd_level: 1,
            }),
        ),
        (
            "A4_pk_dedup",
            "+ Equality-verified ML-DSA-44 public-key deduplication",
            Some(ProjectionOpts {
                elide_header_chain_and_version: true,
                elide_cb_duplicates: true,
                elide_merkle_roots: false,
                use_dicts: true,
                dedup_pks: true,
                compress_meta_zstd: false,
                compress_sigs_zstd: false,
                allow_raw_escape: false,
                zstd_level: 1,
            }),
        ),
        (
            "A5_zstd_meta_direct_sig",
            "+ Zstd-1 on metadata/body streams; direct raw opaque signatures",
            Some(ProjectionOpts {
                elide_header_chain_and_version: true,
                elide_cb_duplicates: true,
                elide_merkle_roots: false,
                use_dicts: true,
                dedup_pks: true,
                compress_meta_zstd: true,
                compress_sigs_zstd: false,
                allow_raw_escape: false,
                zstd_level: 1,
            }),
        ),
        (
            "A6_zstd_meta_and_sig",
            "+ Zstd-1 on opaque signatures too (tests ML-DSA-44 hint-vector tail)",
            Some(ProjectionOpts {
                elide_header_chain_and_version: true,
                elide_cb_duplicates: true,
                elide_merkle_roots: false,
                use_dicts: true,
                dedup_pks: true,
                compress_meta_zstd: true,
                compress_sigs_zstd: true,
                allow_raw_escape: false,
                zstd_level: 1,
            }),
        ),
        (
            "A7_grouped_zstd_ref",
            "Reference: flat grouped Zstd-1 on concatenated raw blocks",
            None,
        ),
    ];

    let mut rows = Vec::new();
    for (step, desc, opts_opt) in steps {
        let te = Instant::now();
        let (stored_bytes, enc_bytes, pk_cnt, pk_refs) = match (step, opts_opt) {
            ("A0_raw_framed", _) => {
                let s = encode_projected_segment(
                    &bounded,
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
                )
                .map_err(|e| e.to_string())?;
                (s.bytes.len(), s.bytes, 0, 0)
            }
            ("A7_grouped_zstd_ref", _) => {
                let s = encode_grouped_zstd_segment(&bounded, 1).map_err(|e| e.to_string())?;
                (s.bytes.len(), s.bytes, 0, 0)
            }
            (_, Some(opts)) => {
                let s = encode_projected_segment(&bounded, opts).map_err(|e| e.to_string())?;
                (s.bytes.len(), s.bytes, s.breakdown.dict_pk_count, s.breakdown.dict_pk_refs)
            }
            _ => unreachable!(),
        };
        let encode_ms = te.elapsed().as_secs_f64() * 1000.0;
        let td = Instant::now();
        let decoded = decode_segment(&enc_bytes).map_err(|e| e.to_string())?;
        let decode_ms = td.elapsed().as_secs_f64() * 1000.0;
        let ok = decoded == bounded;
        rows.push(AblationRow {
            workload: workload.into(),
            step: step.into(),
            description: desc.into(),
            raw_bytes,
            stored_bytes,
            savings_pct: (1.0 - (stored_bytes as f64 / raw_bytes.max(1) as f64)) * 100.0,
            ratio: raw_bytes as f64 / stored_bytes.max(1) as f64,
            encode_ms,
            decode_ms,
            roundtrip_exact: ok,
            pk_dict_count: pk_cnt,
            pk_refs,
        });
    }
    Ok(rows)
}

#[derive(Serialize)]
struct CrashOutcome {
    failpoint: String,
    export_err: Option<String>,
    recovery_succeeded: bool,
    recovered_gen: u64,
    index_gen: u64,
    orphans_removed: usize,
    integrity_or_expected_reject: String,
}

fn run_crash_suite(pilot_db: &Path, work_dir: &Path) -> Result<Vec<CrashOutcome>, String> {
    let (blocks, side, net, cid, gid, gts) =
        load_canonical_from_sqlite_ro(pilot_db).map_err(|e| e.to_string())?;
    let sample = &blocks[..300.min(blocks.len())];
    let fps = [
        ("MidSegmentWrite", ArchiveFailpoint::MidSegmentWrite),
        ("AfterSegmentBeforeIndex", ArchiveFailpoint::AfterSegmentBeforeIndex),
        ("MidIndexWrite", ArchiveFailpoint::MidIndexWrite),
        ("AfterIndexBeforeManifest", ArchiveFailpoint::AfterIndexBeforeManifest),
        ("MidManifestWrite", ArchiveFailpoint::MidManifestWrite),
        ("AfterManifestSwitchBeforeCleanup", ArchiveFailpoint::AfterManifestSwitchBeforeCleanup),
        ("DiskFullSimulated", ArchiveFailpoint::DiskFullSimulated),
        ("ReadOnlyMedia", ArchiveFailpoint::ReadOnlyMedia),
        ("InterruptedMigration", ArchiveFailpoint::InterruptedMigration),
        ("CorruptPostWriteChecksum", ArchiveFailpoint::CorruptPostWriteChecksum),
    ];

    let mut outcomes = Vec::new();
    for (name, fp) in fps {
        let dir = work_dir.join(format!("crash_{name}"));
        if dir.exists() {
            let _ = fs::remove_dir_all(&dir);
        }
        // First commit a valid generation 1 archive for append/upgrade crash tests
        let _ = export_archive_from_blocks(
            &dir,
            Some(pilot_db),
            LayoutKind::ProjectedDirectSig128,
            &sample[..200],
            &side[..0],
            &net,
            &cid,
            &gid,
            gts,
            64,
            PlannerConfig::default(),
            ArchiveFailpoint::None,
        )
        .map_err(|e| e.to_string())?;

        // Attempt generation 2 upgrade with injected failpoint
        let err_msg = match fp {
            ArchiveFailpoint::CorruptPostWriteChecksum => {
                // Flip a byte in the committed segment 0 to prove corruption is detected on read!
                let sess = ArchiveReadSession::open(&dir, Some(&cid)).map_err(|e| e.to_string())?;
                let seg_p = dir.join("segments").join(&sess.manifest.sealed_segments[0].file_name);
                let mut data = fs::read(&seg_p).map_err(|e| e.to_string())?;
                let mid = data.len() / 2;
                data[mid] ^= 0xAA;
                fs::write(&seg_p, &data).map_err(|e| e.to_string())?;
                None
            }
            _ => {
                let mut raw2 = Vec::new();
                for (_, _, r) in &sample[200..260] {
                    raw2.push(r.clone());
                }
                append_block(&dir, &raw2[0], PlannerConfig::default(), fp).err().map(|e| e.to_string())
            }
        };

        let (rec_ok, r_gen, i_gen, orph, status) = if matches!(fp, ArchiveFailpoint::CorruptPostWriteChecksum) {
            let sess = ArchiveReadSession::open(&dir, Some(&cid)).map_err(|e| e.to_string())?;
            let ver = sess.verify_integrity();
            (true, sess.manifest.generation, sess.manifest.index_generation, 0, match ver {
                Err(ArchiveError::ChecksumMismatch(_)) => "REJECTED_CHECKSUM_MISMATCH".into(),
                Err(e) => format!("REJECTED_{e}"),
                Ok(_) => "UNEXPECTED_ACCEPT".into(),
            })
        } else {
            match recover_archive(&dir) {
                Ok(rep) => {
                    let s = ArchiveReadSession::open(&dir, Some(&cid)).map_err(|e| e.to_string())?;
                    let v = s.verify_integrity().map_err(|e| e.to_string())?;
                    (
                        true,
                        rep.active_generation,
                        rep.index_generation,
                        rep.orphan_files_removed,
                        format!("OK_RECOVERED_{}_BLOCKS", v.0),
                    )
                }
                Err(e) => (false, 0, 0, 0, format!("RECOVERY_ERR_{e}")),
            }
        };
        let _ = fs::remove_dir_all(&dir);
        outcomes.push(CrashOutcome {
            failpoint: name.into(),
            export_err: err_msg,
            recovery_succeeded: rec_ok,
            recovered_gen: r_gen,
            index_gen: i_gen,
            orphans_removed: orph,
            integrity_or_expected_reject: status,
        });
    }
    Ok(outcomes)
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        println!(
            "upow-archive-lab (Phase 8.9.4 experimental prototype)\n\
             Commands: export | inspect | read-height | read-id | replay | verify | append | \
             sim-reorg | rebuild-index | recover | export-canonical | bench-suite | ablation | crash-suite"
        );
        return Ok(());
    }
    let cmd = args[1].as_str();
    let rest = &args[2..];

    match cmd {
        "export" => {
            let src = PathBuf::from(req_flag(rest, "--source-db")?);
            let out = PathBuf::from(req_flag(rest, "--out")?);
            let layout = LayoutKind::parse(&req_flag(rest, "--layout")?).map_err(|e| e.to_string())?;
            let tail: usize = get_flag(rest, "--tail-horizon")
                .and_then(|s| s.parse().ok())
                .unwrap_or(DEFAULT_TAIL_HORIZON);
            let (blocks, side, net, cid, gid, gts) =
                load_canonical_from_sqlite_ro(&src).map_err(|e| e.to_string())?;
            let st = export_archive_from_blocks(
                &out,
                Some(&src),
                layout,
                &blocks,
                &side,
                &net,
                &cid,
                &gid,
                gts,
                tail,
                PlannerConfig::default(),
                ArchiveFailpoint::None,
            )
            .map_err(|e| e.to_string())?;
            println!(
                "layout={} blocks={} side={} sealed={} tail={} raw={} logical={} alloc4k={} max_dep={}",
                st.layout.as_str(),
                st.block_count,
                st.side_branch_count,
                st.sealed_segment_count,
                st.tail_block_count,
                st.raw_bytes,
                st.logical_disk_bytes,
                st.allocated_4k_bytes,
                st.max_dep_distance
            );
        }
        "inspect" => {
            let dir = PathBuf::from(req_flag(rest, "--archive")?);
            let sess = ArchiveReadSession::open(&dir, None).map_err(|e| e.to_string())?;
            let info = sess.inspect();
            println!(
                "version={} layout={} gen={} idx_gen={} net={} chain_id={} height={} tip={} blocks={} sealed={} tail={} side={} logical={} alloc4k={}",
                info.format_version,
                info.layout.as_str(),
                info.generation,
                info.index_generation,
                info.network_name,
                info.chain_id_hex,
                info.active_height,
                info.active_tip_id_hex,
                info.block_count,
                info.sealed_segments,
                info.tail_entries,
                info.side_branches,
                info.logical_disk_bytes,
                info.allocated_4k_bytes
            );
        }
        "read-height" => {
            let dir = PathBuf::from(req_flag(rest, "--archive")?);
            let h: u64 = req_flag(rest, "--height")?.parse().map_err(|_| "bad height".to_string())?;
            let sess = ArchiveReadSession::open(&dir, None).map_err(|e| e.to_string())?;
            let (raw, read_bytes) = sess.read_by_height(h).map_err(|e| e.to_string())?;
            println!("height={} len={} bytes_read={} sha3={}", h, raw.len(), read_bytes, sha3_384_hex(&raw));
        }
        "read-id" => {
            let dir = PathBuf::from(req_flag(rest, "--archive")?);
            let id = req_flag(rest, "--id")?;
            let sess = ArchiveReadSession::open(&dir, None).map_err(|e| e.to_string())?;
            let (raw, read_bytes) = sess.read_by_id(&id).map_err(|e| e.to_string())?;
            println!("id={} len={} bytes_read={} sha3={}", id, raw.len(), read_bytes, sha3_384_hex(&raw));
        }
        "verify" => {
            let dir = PathBuf::from(req_flag(rest, "--archive")?);
            let sess = ArchiveReadSession::open(&dir, None).map_err(|e| e.to_string())?;
            let (cnt, digest) = sess.verify_integrity().map_err(|e| e.to_string())?;
            println!("verified_structural_blocks={} digest={} note=checksum_does_not_imply_consensus_validity", cnt, digest);
        }
        "replay" => {
            let dir = PathBuf::from(req_flag(rest, "--archive")?);
            let max_b: Option<usize> = get_flag(rest, "--max-blocks").and_then(|s| s.parse().ok());
            let sess = ArchiveReadSession::open(&dir, None).map_err(|e| e.to_string())?;
            let t0 = Instant::now();
            let (cnt, fp) = sess.replay_consensus_devnet(max_b).map_err(|e| e.to_string())?;
            println!("replayed_with_full_128mib_pow={} elapsed_ms={:.2} state_fp={}", cnt, t0.elapsed().as_secs_f64() * 1000.0, fp);
        }
        "rebuild-index" => {
            let dir = PathBuf::from(req_flag(rest, "--archive")?);
            let cnt = rebuild_index(&dir).map_err(|e| e.to_string())?;
            println!("rebuilt_index_entries={cnt}");
        }
        "recover" => {
            let dir = PathBuf::from(req_flag(rest, "--archive")?);
            let rep = recover_archive(&dir).map_err(|e| e.to_string())?;
            println!(
                "active_gen={} index_gen={} orphans_removed={} recovered={}",
                rep.active_generation, rep.index_generation, rep.orphan_files_removed, rep.recovered_from_temp_or_corrupt
            );
        }
        "export-canonical" => {
            let dir = PathBuf::from(req_flag(rest, "--archive")?);
            let out = PathBuf::from(req_flag(rest, "--out")?);
            let sess = ArchiveReadSession::open(&dir, None).map_err(|e| e.to_string())?;
            let cnt = sess.export_canonical(&out).map_err(|e| e.to_string())?;
            println!("exported_canonical_blocks={cnt}");
        }
        "append" => {
            let dir = PathBuf::from(req_flag(rest, "--archive")?);
            let bf = PathBuf::from(req_flag(rest, "--block-file")?);
            let raw = fs::read(&bf).map_err(|e| e.to_string())?;
            let g = append_block(&dir, &raw, PlannerConfig::default(), ArchiveFailpoint::None)
                .map_err(|e| e.to_string())?;
            println!("appended_new_gen={g}");
        }
        "sim-reorg" => {
            let dir = PathBuf::from(req_flag(rest, "--archive")?);
            let anc: u64 = req_flag(rest, "--ancestor")?.parse().map_err(|_| "bad ancestor".to_string())?;
            let bf = PathBuf::from(req_flag(rest, "--branch-block")?);
            let raw = fs::read(&bf).map_err(|e| e.to_string())?;
            let g = simulate_reorg(&dir, anc, &[raw], PlannerConfig::default(), ArchiveFailpoint::None)
                .map_err(|e| e.to_string())?;
            println!("reorg_new_gen={g}");
        }
        "crash-suite" => {
            let src = PathBuf::from(req_flag(rest, "--source-db")?);
            let work = PathBuf::from(req_flag(rest, "--work-dir")?);
            fs::create_dir_all(&work).map_err(|e| e.to_string())?;
            let outcomes = run_crash_suite(&src, &work)?;
            println!("{}", serde_json::to_string_pretty(&outcomes).map_err(|e| e.to_string())?);
        }
        "bench-suite" => {
            let src = PathBuf::from(req_flag(rest, "--source-db")?);
            let work = PathBuf::from(req_flag(rest, "--work-dir")?);
            let out_json = PathBuf::from(req_flag(rest, "--out-json")?);
            let ablation_json = PathBuf::from(req_flag(rest, "--out-ablation")?);
            let pow_verify_json = get_flag(rest, "--out-pow-verify").map(PathBuf::from);
            fs::create_dir_all(&work).map_err(|e| e.to_string())?;

            let (pilot_blocks, pilot_side, p_net, p_cid, p_gid, p_gts) =
                load_canonical_from_sqlite_ro(&src).map_err(|e| e.to_string())?;

            // Split pilot into calibration (0..=15000) and held-out (15001..=20014)
            let split_idx = pilot_blocks.iter().position(|b| b.0 > 15_000).unwrap_or(pilot_blocks.len());
            let pilot_calib = &pilot_blocks[..split_idx];
            let pilot_held = &pilot_blocks[split_idx..];

            // Build W1 real devnet PoW (16 blocks, real 128 MiB Argon2d)
            let w1 = generate_w1_real_devnet_pow(16, 20261228)?;

            // Verify real 128 MiB PoW consensus replay on pilot prefix 0..=128 + W1
            if let Some(pv_path) = pow_verify_json {
                let p_dir = work.join("pow_verify_pilot128");
                let _ = export_archive_from_blocks(
                    &p_dir,
                    Some(&src),
                    LayoutKind::ProjectedDirectSig128,
                    &pilot_blocks[..129.min(pilot_blocks.len())],
                    &[],
                    &p_net,
                    &p_cid,
                    &p_gid,
                    p_gts,
                    32,
                    PlannerConfig::default(),
                    ArchiveFailpoint::None,
                )
                .map_err(|e| e.to_string())?;
                let tp = Instant::now();
                let s_p = ArchiveReadSession::open(&p_dir, Some(&p_cid)).map_err(|e| e.to_string())?;
                let (p_cnt, p_fp) = s_p.replay_consensus_devnet(Some(129)).map_err(|e| e.to_string())?;
                let p_ms = tp.elapsed().as_secs_f64() * 1000.0;
                let _ = fs::remove_dir_all(&p_dir);

                let w1_dir = work.join("pow_verify_w1");
                let _ = export_archive_from_blocks(
                    &w1_dir,
                    Some(&src),
                    LayoutKind::ProjectedDirectSig128,
                    &w1.blocks,
                    &[],
                    &w1.network_name,
                    &w1.chain_id_hex,
                    &w1.genesis_id_hex,
                    w1.genesis_timestamp,
                    8,
                    PlannerConfig::default(),
                    ArchiveFailpoint::None,
                )
                .map_err(|e| e.to_string())?;
                let tw = Instant::now();
                let s_w = ArchiveReadSession::open(&w1_dir, Some(&w1.chain_id_hex)).map_err(|e| e.to_string())?;
                let (w_cnt, w_fp) = s_w.replay_consensus_devnet(None).map_err(|e| e.to_string())?;
                let w_ms = tw.elapsed().as_secs_f64() * 1000.0;
                let _ = fs::remove_dir_all(&w1_dir);

                let pv = serde_json::json!({
                    "pilot_prefix_verified_blocks": p_cnt,
                    "pilot_prefix_elapsed_ms": p_ms,
                    "pilot_prefix_ms_per_block": p_ms / (p_cnt.max(1) as f64),
                    "pilot_prefix_extrapolated_20015_secs": (p_ms / (p_cnt.max(1) as f64)) * 20015.0 / 1000.0,
                    "pilot_prefix_state_fp": p_fp,
                    "w1_real_devnet_verified_blocks": w_cnt,
                    "w1_real_devnet_elapsed_ms": w_ms,
                    "w1_real_devnet_state_fp": w_fp,
                });
                fs::write(pv_path, serde_json::to_vec_pretty(&pv).unwrap()).map_err(|e| e.to_string())?;
            }

            let all_layouts = [
                LayoutKind::RawFramed,
                LayoutKind::Ndjson,
                LayoutKind::SqliteRaw,
                LayoutKind::SqlitePerBlockZstd,
                LayoutKind::GroupedZstd16,
                LayoutKind::GroupedZstd64,
                LayoutKind::GroupedZstd128,
                LayoutKind::GroupedZstd512,
                LayoutKind::ProjectedDirectSig16,
                LayoutKind::ProjectedDirectSig64,
                LayoutKind::ProjectedDirectSig128,
                LayoutKind::ProjectedDirectSig512,
                LayoutKind::ProjectedZstdSig128,
                LayoutKind::ProjectedStreamingHeuristic,
                LayoutKind::ProjectedAdaptiveDp,
                LayoutKind::SplitSeek,
            ];

            // Frozen planner config (tuned on calibration split, NOT modified for held-out!)
            // Note: adaptive DP runs in O(n * |L| * |M|) with full real zstd compression;
            // cap DP candidate window to 512 and run directly on bounded slices.
            let frozen_planner = PlannerConfig {
                window_blocks: 512,
                max_decoder_mem_bytes: 32 * 1024 * 1024,
                max_query_read_bytes: 16 * 1024 * 1024,
                max_dep_distance: 128,
                read_penalty_per_mille: 0,
                include_cluster_alignment: true,
                zstd_level: 1,
            };

            let mut results: Vec<BenchRow> = Vec::new();
            let mut ablations: Vec<AblationRow> = Vec::new();

            // 1. Pilot full + calibration + held-out
            eprintln!("[bench] starting PILOT_FULL_0_20014 ({} blocks)", pilot_blocks.len());
            for layout in all_layouts {
                let tl = Instant::now();
                let r = bench_one_layout(
                    &work,
                    "PILOT_FULL_0_20014",
                    "REAL_PILOT_ARCHIVE",
                    layout,
                    &pilot_blocks,
                    &pilot_side,
                    &p_net,
                    &p_cid,
                    &p_gid,
                    p_gts,
                    512,
                    frozen_planner,
                    42,
                )?;
                eprintln!("[bench] PILOT_FULL {} -> logical={} B ({:.2}x) in {:.2}s", layout.as_str(), r.logical_bytes, r.compression_ratio, tl.elapsed().as_secs_f64());
                results.push(r);
            }
            for layout in [
                LayoutKind::RawFramed,
                LayoutKind::GroupedZstd128,
                LayoutKind::ProjectedDirectSig128,
                LayoutKind::ProjectedStreamingHeuristic,
                LayoutKind::ProjectedAdaptiveDp,
                LayoutKind::SplitSeek,
            ] {
                results.push(bench_one_layout(
                    &work,
                    "PILOT_CALIB_0_15000",
                    "REAL_PILOT_CALIBRATION",
                    layout,
                    pilot_calib,
                    &[],
                    &p_net,
                    &p_cid,
                    &p_gid,
                    p_gts,
                    512,
                    frozen_planner,
                    43,
                )?);
                results.push(bench_one_layout(
                    &work,
                    "PILOT_HELDOUT_15001_20014",
                    "REAL_PILOT_HELDOUT",
                    layout,
                    pilot_held,
                    &[],
                    &p_net,
                    &p_cid,
                    &p_gid,
                    p_gts,
                    512,
                    frozen_planner,
                    44,
                )?);
            }
            eprintln!("[bench] PILOT done; running pilot ablation + DP stride=1 vs stride=16 check");
            let slice512: Vec<Vec<u8>> = pilot_blocks[..512].iter().map(|b| b.2.clone()).collect();
            let td1 = Instant::now();
            let dp_full = upow_archive_lab::planner::plan_adaptive_dp_with_mode(&slice512, frozen_planner, false)
                .map_err(|e| e.to_string())?;
            let dp_full_ms = td1.elapsed().as_secs_f64() * 1000.0;
            let td16 = Instant::now();
            let dp_grid = upow_archive_lab::planner::plan_adaptive_dp_with_mode(&slice512, frozen_planner, true)
                .map_err(|e| e.to_string())?;
            let dp_grid_ms = td16.elapsed().as_secs_f64() * 1000.0;
            let dp_full_bytes: usize = dp_full.encoded.iter().map(|e| e.bytes.len()).sum();
            let dp_grid_bytes: usize = dp_grid.encoded.iter().map(|e| e.bytes.len()).sum();
            let dp_cmp = serde_json::json!({
                "slice": "PILOT_0_511",
                "stride1_ms": dp_full_ms,
                "stride1_bytes": dp_full_bytes,
                "stride1_segments": dp_full.plans.len(),
                "stride16_ms": dp_grid_ms,
                "stride16_bytes": dp_grid_bytes,
                "stride16_segments": dp_grid.plans.len(),
            });
            eprintln!("[bench] DP stride1={} B ({:.1}ms) vs stride16={} B ({:.1}ms)", dp_full_bytes, dp_full_ms, dp_grid_bytes, dp_grid_ms);
            ablations.extend(run_ablation_on("PILOT_FULL_0_20014", &pilot_blocks)?);

            // Synthetic signed ML-DSA-44 workloads (gated behind sim-workload-gen)
            #[cfg(feature = "sim-workload-gen")]
            {
                use upow_archive_lab::workloads::{
                    generate_w2_sim_dense_repeated, generate_w3_sim_dense_independent,
                    generate_w4_sim_bursty_mixed, generate_w5_sim_near_limit,
                };
                // Flush each JSON output incrementally after pilot before generating synthetic chains
                eprintln!("[bench] generating W2/W3/W4/W5A/W5B...");
                let tw2 = Instant::now();
                let w2 = generate_w2_sim_dense_repeated(1001)?;
                eprintln!("[bench] W2 generated ({} blocks) in {:.2}s", w2.blocks.len(), tw2.elapsed().as_secs_f64());
                let tw3 = Instant::now();
                let w3 = generate_w3_sim_dense_independent(1002)?;
                eprintln!("[bench] W3 generated ({} blocks) in {:.2}s", w3.blocks.len(), tw3.elapsed().as_secs_f64());
                let tw4 = Instant::now();
                let w4 = generate_w4_sim_bursty_mixed(1003)?;
                eprintln!("[bench] W4 generated ({} blocks) in {:.2}s", w4.blocks.len(), tw4.elapsed().as_secs_f64());
                let tw5a = Instant::now();
                let w5a = generate_w5_sim_near_limit(1004, true)?;
                eprintln!("[bench] W5A generated ({} blocks) in {:.2}s", w5a.blocks.len(), tw5a.elapsed().as_secs_f64());
                let tw5b = Instant::now();
                let w5b = generate_w5_sim_near_limit(1005, false)?;
                eprintln!("[bench] W5B generated ({} blocks) in {:.2}s", w5b.blocks.len(), tw5b.elapsed().as_secs_f64());

                for bundle in [&w2, &w3, &w4] {
                    // Use streaming/grid DP safely on dense signed chains
                    for layout in [
                        LayoutKind::RawFramed,
                        LayoutKind::Ndjson,
                        LayoutKind::SqliteRaw,
                        LayoutKind::SqlitePerBlockZstd,
                        LayoutKind::GroupedZstd16,
                        LayoutKind::GroupedZstd128,
                        LayoutKind::ProjectedDirectSig16,
                        LayoutKind::ProjectedDirectSig128,
                        LayoutKind::ProjectedZstdSig128,
                        LayoutKind::ProjectedStreamingHeuristic,
                        LayoutKind::ProjectedAdaptiveDp,
                        LayoutKind::SplitSeek,
                    ] {
                        let tl = Instant::now();
                        let r = bench_one_layout(
                            &work,
                            &bundle.name,
                            &bundle.label,
                            layout,
                            &bundle.blocks,
                            &[],
                            &bundle.network_name,
                            &bundle.chain_id_hex,
                            &bundle.genesis_id_hex,
                            bundle.genesis_timestamp,
                            0,
                            frozen_planner,
                            bundle.seed,
                        )?;
                        eprintln!("[bench] {} {} -> logical={} B ({:.2}x) in {:.2}s", bundle.name, layout.as_str(), r.logical_bytes, r.compression_ratio, tl.elapsed().as_secs_f64());
                        results.push(r);
                    }
                    ablations.extend(run_ablation_on(&bundle.name, &bundle.blocks[100..])?);
                }

                // Near-8 MiB blocks (W5A repeated & W5B independent): rebase heights to 0..N-1 for clean baseline indexing
                for bundle in [&w5a, &w5b] {
                    let near_blocks = &bundle.blocks[104..];
                    eprintln!("[bench] {} near_blocks={} raw_sum={} B", bundle.name, near_blocks.len(), near_blocks.iter().map(|b| b.2.len()).sum::<usize>());
                    for layout in [
                        LayoutKind::RawFramed,
                        LayoutKind::Ndjson,
                        LayoutKind::SqliteRaw,
                        LayoutKind::SqlitePerBlockZstd,
                        LayoutKind::GroupedZstd16,
                        LayoutKind::ProjectedDirectSig16,
                        LayoutKind::ProjectedZstdSig128,
                        LayoutKind::ProjectedStreamingHeuristic,
                        LayoutKind::SplitSeek,
                    ] {
                        let tl = Instant::now();
                        let r = bench_one_layout(
                            &work,
                            &bundle.name,
                            &bundle.label,
                            layout,
                            near_blocks,
                            &[],
                            &bundle.network_name,
                            &bundle.chain_id_hex,
                            &bundle.genesis_id_hex,
                            bundle.genesis_timestamp,
                            0,
                            frozen_planner,
                            bundle.seed,
                        )?;
                        eprintln!("[bench] {} {} -> logical={} B ({:.2}x) in {:.2}s", bundle.name, layout.as_str(), r.logical_bytes, r.compression_ratio, tl.elapsed().as_secs_f64());
                        results.push(r);
                    }
                    ablations.extend(run_ablation_on(&bundle.name, near_blocks)?);
                }
            }

            // W6 incompressible CSPRNG byte control (tests raw escape expansion bound directly)
            let w6_bytes = generate_w6_random_bytes(8, 256 * 1024, 9999);
            let w6_raw_sum: usize = w6_bytes.iter().map(|b| b.len()).sum();
            let w6_zstd = zstd::bulk::compress(&w6_bytes.concat(), 1).map_err(|e| e.to_string())?;
            let w6_lean = upow_archive_lab::lean_container::encode_segment(&w6_bytes).map_err(|e| e.to_string())?;
            let w6_bound = w6_raw_sum + 10 + w6_bytes.len() * 4;
            let w6_report = serde_json::json!({
                "label": "SYNTHETIC_BYTE_ONLY_CONTROL",
                "count": w6_bytes.len(),
                "item_bytes": 256 * 1024,
                "raw_total_bytes": w6_raw_sum,
                "zstd1_bytes": w6_zstd.len(),
                "zstd1_expansion_bytes": w6_zstd.len() as i64 - w6_raw_sum as i64,
                "lean_container_escaped_bytes": w6_lean.len(),
                "lean_container_mode": if w6_lean[5] == 0 { "raw_escape" } else { "projected" },
                "proved_upper_bound_bytes": w6_bound,
                "within_bound": w6_lean.len() <= w6_bound,
            });

            // Also include real W1 devnet PoW sizes
            let w1_row = bench_one_layout(
                &work,
                &w1.name,
                &w1.label,
                LayoutKind::ProjectedDirectSig128,
                &w1.blocks,
                &[],
                &w1.network_name,
                &w1.chain_id_hex,
                &w1.genesis_id_hex,
                w1.genesis_timestamp,
                0,
                frozen_planner,
                w1.seed,
            )?;
            results.push(w1_row);

            let out_payload = serde_json::json!({
                "bench_rows": results,
                "w6_incompressible_control": w6_report,
                "dp_stride_comparison_pilot512": dp_cmp,
            });
            fs::write(&out_json, serde_json::to_vec_pretty(&out_payload).unwrap())
                .map_err(|e| e.to_string())?;
            fs::write(&ablation_json, serde_json::to_vec_pretty(&ablations).unwrap())
                .map_err(|e| e.to_string())?;
            println!("BENCH_SUITE_OK rows={} ablations={}", results.len(), ablations.len());
        }
        other => return Err(format!("unknown subcommand: {other}")),
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
