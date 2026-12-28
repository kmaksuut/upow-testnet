//! Safe local benchmarks for Phase 8.4A/D (`A-01`, `A-10`).
//!
//! Safety guarantees:
//! - NEVER deletes or modifies any existing file in a user-provided `--data-dir`!
//! - Creates a unique, owned `tempfile::Builder` subdirectory inside `--data-dir` (or OS temp).
//! - Marks benchmark DBs with `DbRole::BenchmarkSynthetic` so `open_devnet()` hard-rejects them.
//! - `--keep-bench-artifacts` keeps ONLY the newly created benchmark subdirectory.

use std::path::Path;
use std::time::Instant;

use rusqlite::{params, Connection, TransactionBehavior};
use upow_consensus::ledger::{build_block_template_from_view, build_signed_tx};
use upow_consensus::{devnet_genesis_block, ChainReadView, UtxoRecord};
use upow_crypto::MlDsa44KeyPair;
use upow_pow::{evaluate_consensus_header_pow, ConsensusPowScratch};
use upow_primitives::{
    Hash384, OutPoint, Target256, TxOutput, MAX_AUTH_GROUPS_PER_BLOCK, MAX_BLOCK_BYTES,
    MAX_NORMAL_TX_PER_BLOCK,
};
use upow_storage::{SqliteChainStore, StorageProfile};

fn pct_ms(samples: &mut [f64], p: f64) -> f64 {
    samples.sort_by(|a, b| a.total_cmp(b));
    let idx = ((samples.len() - 1) as f64 * p).round() as usize;
    samples[idx.min(samples.len() - 1)]
}

fn create_isolated_bench_dir(
    mode: &str,
    parent_opt: Option<&Path>,
    keep: bool,
) -> Result<tempfile::TempDir, String> {
    let prefix = format!("upow-bench-{mode}-");
    let mut b = tempfile::Builder::new();
    b.prefix(&prefix);
    let dir = match parent_opt {
        Some(parent) => {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            b.tempdir_in(parent).map_err(|e| e.to_string())?
        }
        None => b.tempdir().map_err(|e| e.to_string())?,
    };
    if keep {
        println!("BENCH_ARTIFACTS_DIR={}", dir.path().display());
    }
    Ok(dir)
}

pub fn run_bench(
    mode: &str,
    parent_dir: Option<&Path>,
    profile: StorageProfile,
    keep_artifacts: bool,
) -> Result<(), String> {
    match mode {
        "pow-pqc" => bench_pow_pqc(),
        "utxo-1m" => bench_utxo_1m(parent_dir, profile, keep_artifacts),
        "utxo-10m" => bench_utxo_10m(parent_dir, profile, keep_artifacts),
        "max-block" => bench_max_block(parent_dir, profile, keep_artifacts),
        "wal-reader" => bench_wal_reader(parent_dir, profile, keep_artifacts),
        "net-tps" => {
            let out = parent_dir
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| std::path::PathBuf::from("target/reports/phase-8-7/bench"));
            crate::tps_bench::run_net_tps_bench(&out, false)
        }
        "net-tps-120s" => {
            let out = parent_dir
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| std::path::PathBuf::from("target/reports/phase-8-7/bench"));
            crate::tps_bench::run_net_tps_bench(&out, true)
        }
        other => Err(format!(
            "unknown bench mode '{other}' (expected pow-pqc|utxo-1m|utxo-10m|max-block|wal-reader|net-tps|net-tps-120s)"
        )),
    }
}

fn bench_pow_pqc() -> Result<(), String> {
    let gen = devnet_genesis_block();
    let mut scratch = ConsensusPowScratch::try_new_devnet().map_err(|e| e.to_string())?;
    let mut hdr = gen.header;
    hdr.height = 1;
    hdr.timestamp += 120;

    let t_cold = Instant::now();
    let _ = evaluate_consensus_header_pow(
        &hdr,
        &Target256::POW_LIMIT,
        &Target256::POW_LIMIT,
        &mut scratch,
    )
    .map_err(|e| e.to_string())?;
    let cold_ms = t_cold.elapsed().as_secs_f64() * 1000.0;

    let mut warm_ms = Vec::with_capacity(30);
    for i in 1..=30u64 {
        hdr.nonce = i;
        let t0 = Instant::now();
        let _ = evaluate_consensus_header_pow(
            &hdr,
            &Target256::POW_LIMIT,
            &Target256::POW_LIMIT,
            &mut scratch,
        )
        .map_err(|e| e.to_string())?;
        warm_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    let warm_mean = warm_ms.iter().sum::<f64>() / warm_ms.len() as f64;
    println!(
        "BENCH_POW argon2d_128mib cold_ms={cold_ms:.2} warm_n=30 mean_ms={warm_mean:.2} p50_ms={:.2} p95_ms={:.2} p99_ms={:.2}",
        pct_ms(&mut warm_ms, 0.50),
        pct_ms(&mut warm_ms, 0.95),
        pct_ms(&mut warm_ms, 0.99)
    );

    let msg = b"upow-phase8.4-mldsa44-benchmark-message-48-bytes";
    let mut kg_ms = Vec::with_capacity(50);
    let mut sg_ms = Vec::with_capacity(50);
    let mut vf_ms = Vec::with_capacity(50);
    for _ in 0..50 {
        let t0 = Instant::now();
        let kp = MlDsa44KeyPair::generate().map_err(|e| e.to_string())?;
        kg_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        let t1 = Instant::now();
        let sig = kp.sign_pure(msg).map_err(|e| e.to_string())?;
        sg_ms.push(t1.elapsed().as_secs_f64() * 1000.0);
        let t2 = Instant::now();
        let ok = kp.pk.verify_pure(msg, &sig);
        vf_ms.push(t2.elapsed().as_secs_f64() * 1000.0);
        if !ok {
            return Err("ML-DSA-44 verify failed".into());
        }
    }
    println!(
        "BENCH_PQC mldsa44_n=50 keygen_p50_ms={:.3} keygen_p95_ms={:.3} sign_p50_ms={:.3} sign_p95_ms={:.3} verify_p50_ms={:.3} verify_p95_ms={:.3}",
        pct_ms(&mut kg_ms, 0.50),
        pct_ms(&mut kg_ms, 0.95),
        pct_ms(&mut sg_ms, 0.50),
        pct_ms(&mut sg_ms, 0.95),
        pct_ms(&mut vf_ms, 0.50),
        pct_ms(&mut vf_ms, 0.95),
    );
    Ok(())
}

fn bench_utxo_1m(
    parent_dir: Option<&Path>,
    profile: StorageProfile,
    keep: bool,
) -> Result<(), String> {
    let dir = create_isolated_bench_dir("utxo1m", parent_dir, keep)?;
    let db_path = dir.path().join("chain.db");
    let mut store =
        SqliteChainStore::open_benchmark_synthetic(&db_path, profile).map_err(|e| e.to_string())?;

    const TOTAL: u64 = 1_000_000;
    const BATCH: u64 = 100_000;
    let t_seed = Instant::now();
    {
        let mut conn = Connection::open(&db_path).map_err(|e| e.to_string())?;
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL;")
            .map_err(|e| e.to_string())?;
        let mut i = 0u64;
        while i < TOTAL {
            let end = (i + BATCH).min(TOTAL);
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| e.to_string())?;
            {
                let mut stmt = tx
                    .prepare_cached(
                        "INSERT INTO utxo (outpoint, amount, owner, created_height, is_coinbase)
                         VALUES (?1, ?2, ?3, ?4, 0)",
                    )
                    .map_err(|e| e.to_string())?;
                let mut op_b = [0u8; 52];
                let mut own = [0u8; 48];
                for j in i..end {
                    let tx_num = j / 4;
                    let vout = (j % 4) as u32;
                    op_b[..8].copy_from_slice(&tx_num.to_le_bytes());
                    op_b[48..52].copy_from_slice(&vout.to_be_bytes());
                    own[..8].copy_from_slice(&(j % 10_000).to_le_bytes());
                    stmt.execute(params![op_b.as_slice(), 1000i64, own.as_slice(), 1i64])
                        .map_err(|e| e.to_string())?;
                }
            }
            tx.commit().map_err(|e| e.to_string())?;
            i = end;
        }
    }
    let _ = store.checkpoint_wal().map_err(|e| e.to_string())?;
    let seed_s = t_seed.elapsed().as_secs_f64();
    let st_no_idx = store.storage_stats().map_err(|e| e.to_string())?;

    let mut read_us = Vec::with_capacity(1_000);
    let mut state: u64 = 0x1234_5678_9abc_def0;
    let mut hits = 0u64;
    for _ in 0..1_000 {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        let j = state % TOTAL;
        let mut txid = [0u8; 48];
        txid[..8].copy_from_slice(&(j / 4).to_le_bytes());
        let op = OutPoint {
            txid: Hash384(txid),
            output_index: (j % 4) as u32,
        };
        let t0 = Instant::now();
        if store
            .get_utxo_point(&op)
            .map_err(|e| e.to_string())?
            .is_some()
        {
            hits += 1;
        }
        read_us.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
    }

    let mut commit_ms = Vec::with_capacity(50);
    {
        let mut conn = Connection::open(&db_path).map_err(|e| e.to_string())?;
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL;")
            .map_err(|e| e.to_string())?;
        for k in 0..50u64 {
            let mut op_b = [0u8; 52];
            op_b[47] = 0xff;
            op_b[..8].copy_from_slice(&k.to_le_bytes());
            let own = [0x42u8; 48];
            let t0 = Instant::now();
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| e.to_string())?;
            tx.execute(
                "INSERT INTO utxo (outpoint, amount, owner, created_height, is_coinbase)
                 VALUES (?1, 500, ?2, 2, 0)",
                params![op_b.as_slice(), own.as_slice()],
            )
            .map_err(|e| e.to_string())?;
            tx.commit().map_err(|e| e.to_string())?;
            commit_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
    }

    let t_fp = Instant::now();
    let fp = store
        .compute_state_fingerprint()
        .map_err(|e| e.to_string())?;
    let fp_s = t_fp.elapsed().as_secs_f64();

    let t_idx = Instant::now();
    let idx_rows = store.rebuild_owner_index().map_err(|e| e.to_string())?;
    let _ = store.checkpoint_wal().map_err(|e| e.to_string())?;
    let idx_s = t_idx.elapsed().as_secs_f64();
    let st_with_idx = store.storage_stats().map_err(|e| e.to_string())?;

    println!(
        "BENCH_UTXO_1M role=benchmark_synthetic profile={} seeded={} seed_s={seed_s:.2} db_bytes_no_idx={} wal_bytes_no_idx={} read_hits={hits} read_p50_us={:.1} read_p95_us={:.1} read_p99_us={:.1} commit_p50_ms={:.2} commit_p95_ms={:.2} commit_p99_ms={:.2} fp_s={fp_s:.2} fp_prefix={} idx_rows={idx_rows} idx_rebuild_s={idx_s:.2} db_bytes_with_idx={}",
        profile.name(),
        TOTAL,
        st_no_idx.db_file_bytes,
        st_no_idx.wal_file_bytes,
        pct_ms(&mut read_us, 0.50),
        pct_ms(&mut read_us, 0.95),
        pct_ms(&mut read_us, 0.99),
        pct_ms(&mut commit_ms, 0.50),
        pct_ms(&mut commit_ms, 0.95),
        pct_ms(&mut commit_ms, 0.99),
        &fp.to_hex()[..16],
        st_with_idx.db_file_bytes
    );

    drop(store);
    if keep {
        let _ = dir.keep();
    }
    Ok(())
}

/// Phase 8.5D synthetic `10M UTXO` benchmark (`DbRole::BenchmarkSynthetic`).
/// Measures seed time, DB/WAL/SHM/page/freelist sizes, `open_devnet()` hard rejection,
/// **cold** (fresh read-only connection) and **warm** point lookups, and constant-memory
/// streaming `UPOW-STATE-FP-v1`.
fn bench_utxo_10m(
    parent_dir: Option<&Path>,
    profile: StorageProfile,
    keep: bool,
) -> Result<(), String> {
    let dir = create_isolated_bench_dir("utxo10m", parent_dir, keep)?;
    let db_path = dir.path().join("chain.db");
    let store =
        SqliteChainStore::open_benchmark_synthetic(&db_path, profile).map_err(|e| e.to_string())?;

    const TOTAL: u64 = 10_000_000;
    const BATCH: u64 = 500_000;
    let t_seed = Instant::now();
    {
        let mut conn = Connection::open(&db_path).map_err(|e| e.to_string())?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL; PRAGMA cache_size = -16384;",
        )
        .map_err(|e| e.to_string())?;
        let mut i = 0u64;
        while i < TOTAL {
            let end = (i + BATCH).min(TOTAL);
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| e.to_string())?;
            {
                let mut stmt = tx
                    .prepare_cached(
                        "INSERT INTO utxo (outpoint, amount, owner, created_height, is_coinbase)
                         VALUES (?1, ?2, ?3, ?4, 0)",
                    )
                    .map_err(|e| e.to_string())?;
                let mut op_b = [0u8; 52];
                let mut own = [0u8; 48];
                for j in i..end {
                    let tx_num = j / 4;
                    let vout = (j % 4) as u32;
                    op_b[..8].copy_from_slice(&tx_num.to_le_bytes());
                    op_b[48..52].copy_from_slice(&vout.to_be_bytes());
                    own[..8].copy_from_slice(&(j % 100_000).to_le_bytes());
                    stmt.execute(params![op_b.as_slice(), 1000i64, own.as_slice(), 1i64])
                        .map_err(|e| e.to_string())?;
                }
            }
            tx.commit().map_err(|e| e.to_string())?;
            i = end;
        }
    }
    let _ = store.checkpoint_wal().map_err(|e| e.to_string())?;
    let seed_s = t_seed.elapsed().as_secs_f64();
    let st_no_idx = store.storage_stats().map_err(|e| e.to_string())?;

    // Verify consensus open_devnet() strictly rejects BenchmarkSynthetic DBs!
    drop(store);
    let devnet_rejected = match SqliteChainStore::open_devnet(&db_path, profile, false) {
        Err(e) => {
            let msg = e.to_string();
            msg.to_lowercase().contains("benchmark") || msg.contains("BenchmarkSynthetic")
        }
        Ok(_) => false,
    };
    if !devnet_rejected {
        return Err("open_devnet() MUST reject DbRole::BenchmarkSynthetic!".into());
    }

    // Cold random point lookups on a fresh read-only connection (n=500)
    let mut cold_us = Vec::with_capacity(500);
    let mut cold_hits = 0u64;
    let mut state: u64 = 0xfeed_face_cafe_babe;
    {
        let ro = Connection::open_with_flags(
            &db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|e| e.to_string())?;
        ro.execute_batch("PRAGMA cache_size = -1024;")
            .map_err(|e| e.to_string())?;
        let mut stmt = ro
            .prepare_cached("SELECT amount FROM utxo WHERE outpoint = ?1")
            .map_err(|e| e.to_string())?;
        let mut op_b = [0u8; 52];
        for _ in 0..500 {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            let j = state % TOTAL;
            op_b[..8].copy_from_slice(&(j / 4).to_le_bytes());
            op_b[48..52].copy_from_slice(&((j % 4) as u32).to_be_bytes());
            let t0 = Instant::now();
            let got: Option<i64> = stmt.query_row(params![op_b.as_slice()], |r| r.get(0)).ok();
            if got.is_some() {
                cold_hits += 1;
            }
            cold_us.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
        }
    }

    // Warm random point lookups via SqliteChainStore (n=1000)
    let mut store =
        SqliteChainStore::open_benchmark_synthetic(&db_path, profile).map_err(|e| e.to_string())?;
    let mut warm_us = Vec::with_capacity(1_000);
    let mut warm_hits = 0u64;
    for _ in 0..1_000 {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        let j = state % TOTAL;
        let mut txid = [0u8; 48];
        txid[..8].copy_from_slice(&(j / 4).to_le_bytes());
        let op = OutPoint {
            txid: Hash384(txid),
            output_index: (j % 4) as u32,
        };
        let t0 = Instant::now();
        if store
            .get_utxo_point(&op)
            .map_err(|e| e.to_string())?
            .is_some()
        {
            warm_hits += 1;
        }
        warm_us.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
    }

    let t_fp = Instant::now();
    let fp = store
        .compute_state_fingerprint()
        .map_err(|e| e.to_string())?;
    let fp_s = t_fp.elapsed().as_secs_f64();

    // Owner index rebuild on 10M rows (measures derived index cost directly)
    let t_idx = Instant::now();
    let idx_rows = store.rebuild_owner_index().map_err(|e| e.to_string())?;
    let _ = store.checkpoint_wal().map_err(|e| e.to_string())?;
    let idx_s = t_idx.elapsed().as_secs_f64();
    let st_with_idx = store.storage_stats().map_err(|e| e.to_string())?;

    println!(
        "BENCH_UTXO_10M role=benchmark_synthetic open_devnet_rejected={devnet_rejected} profile={} seeded={TOTAL} seed_s={seed_s:.2} db_bytes_no_idx={} wal_bytes_no_idx={} shm_bytes_no_idx={} page_size={} pages_no_idx={} free_pages_no_idx={} cold_hits={cold_hits} cold_p50_us={:.1} cold_p95_us={:.1} cold_p99_us={:.1} warm_hits={warm_hits} warm_p50_us={:.1} warm_p95_us={:.1} warm_p99_us={:.1} fp_s={fp_s:.2} fp_prefix={} idx_rows={idx_rows} idx_rebuild_s={idx_s:.2} db_bytes_with_idx={} wal_bytes_with_idx={} pages_with_idx={} free_pages_with_idx={}",
        profile.name(),
        st_no_idx.db_file_bytes,
        st_no_idx.wal_file_bytes,
        st_no_idx.shm_file_bytes,
        st_no_idx.page_size,
        st_no_idx.page_count,
        st_no_idx.freelist_count,
        pct_ms(&mut cold_us, 0.50),
        pct_ms(&mut cold_us, 0.95),
        pct_ms(&mut cold_us, 0.99),
        pct_ms(&mut warm_us, 0.50),
        pct_ms(&mut warm_us, 0.95),
        pct_ms(&mut warm_us, 0.99),
        &fp.to_hex()[..16],
        st_with_idx.db_file_bytes,
        st_with_idx.wal_file_bytes,
        st_with_idx.page_count,
        st_with_idx.freelist_count,
    );

    drop(store);
    if keep {
        let _ = dir.keep();
    }
    Ok(())
}

fn bench_max_block(
    parent_dir: Option<&Path>,
    profile: StorageProfile,
    keep: bool,
) -> Result<(), String> {
    let dir = create_isolated_bench_dir("maxblk", parent_dir, keep)?;
    let db_path = dir.path().join("chain.db");
    let mut store =
        SqliteChainStore::open_benchmark_synthetic(&db_path, profile).map_err(|e| e.to_string())?;
    let kp = MlDsa44KeyPair::generate().map_err(|e| e.to_string())?;
    let owner = kp.owner();

    const N_TX: usize = 2_000;
    const {
        assert!(N_TX <= MAX_NORMAL_TX_PER_BLOCK && N_TX <= MAX_AUTH_GROUPS_PER_BLOCK);
    }
    let mut ops = Vec::with_capacity(N_TX);
    {
        let conn = Connection::open(&db_path).map_err(|e| e.to_string())?;
        let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
        for i in 0..N_TX {
            let mut txid = [0u8; 48];
            txid[..8].copy_from_slice(&(i as u64).to_le_bytes());
            let op = OutPoint {
                txid: Hash384(txid),
                output_index: 0,
            };
            tx.execute(
                "INSERT INTO utxo (outpoint, amount, owner, created_height, is_coinbase)
                 VALUES (?1, 100000, ?2, 0, 0)",
                params![op.to_db_key().as_slice(), owner.0.as_slice()],
            )
            .map_err(|e| e.to_string())?;
            ops.push(op);
        }
        tx.commit().map_err(|e| e.to_string())?;
    }

    let t_build = Instant::now();
    let mut normal_txs = Vec::with_capacity(N_TX);
    for op in &ops {
        let rec = UtxoRecord {
            amount: 100_000,
            owner,
            created_height: 0,
            is_coinbase: false,
        };
        normal_txs.push(build_signed_tx(
            store.manifest().chain_id,
            vec![(*op, &kp, &rec)],
            vec![TxOutput {
                amount: 99_000,
                owner,
            }],
            500,
            500,
        ));
    }
    let ts = store.tip().timestamp + 120;
    let mut blk = build_block_template_from_view(
        &store,
        &store.load_recent_timestamps().map_err(|e| e.to_string())?,
        normal_txs,
        owner,
        0,
        ts,
    );
    let raw_bytes = blk.encode().map_err(|e| e.to_string())?;
    assert!(raw_bytes.len() <= MAX_BLOCK_BYTES);
    let build_s = t_build.elapsed().as_secs_f64();

    let mut scratch = ConsensusPowScratch::try_new_devnet().map_err(|e| e.to_string())?;
    let exp_target = store.expected_next_target();
    let t_mine = Instant::now();
    let mut tries = 0u64;
    for nonce in 0..100_000u64 {
        blk.header.nonce = nonce;
        tries += 1;
        let eval = evaluate_consensus_header_pow(
            &blk.header,
            &exp_target,
            &store.manifest().pow_limit,
            &mut scratch,
        )
        .map_err(|e| e.to_string())?;
        if eval.accepted {
            break;
        }
    }
    let mine_s = t_mine.elapsed().as_secs_f64();

    let t_apply = Instant::now();
    store
        .apply_block(&blk, &mut scratch)
        .map_err(|e| e.to_string())?;
    let apply_s = t_apply.elapsed().as_secs_f64();
    let st = store.storage_stats().map_err(|e| e.to_string())?;

    println!(
        "BENCH_MAX_BLOCK role=benchmark_synthetic normal_txs={N_TX} auth_groups={N_TX} block_bytes={} block_mib={:.2} max_block_bytes={MAX_BLOCK_BYTES} fill_pct={:.2} build_s={build_s:.2} mine_tries={tries} mine_s={mine_s:.2} full_apply_s={apply_s:.2} db_bytes={} wal_bytes={}",
        raw_bytes.len(),
        raw_bytes.len() as f64 / (1024.0 * 1024.0),
        (raw_bytes.len() as f64 / MAX_BLOCK_BYTES as f64) * 100.0,
        st.db_file_bytes,
        st.wal_file_bytes
    );

    drop(store);
    if keep {
        let _ = dir.keep();
    }
    Ok(())
}

fn bench_wal_reader(
    parent_dir: Option<&Path>,
    profile: StorageProfile,
    keep: bool,
) -> Result<(), String> {
    let dir = create_isolated_bench_dir("walreader", parent_dir, keep)?;
    let db_path = dir.path().join("chain.db");
    let store =
        SqliteChainStore::open_benchmark_synthetic(&db_path, profile).map_err(|e| e.to_string())?;
    let reader = Connection::open(&db_path).map_err(|e| e.to_string())?;
    reader
        .execute_batch("BEGIN DEFERRED;")
        .map_err(|e| e.to_string())?;
    let _: i64 = reader
        .query_row("SELECT active_height FROM meta WHERE id = 1", [], |r| {
            r.get(0)
        })
        .map_err(|e| e.to_string())?;

    let writer = Connection::open(&db_path).map_err(|e| e.to_string())?;
    writer
        .execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL;")
        .map_err(|e| e.to_string())?;
    for i in 0..100u64 {
        let mut op_b = [0u8; 52];
        op_b[..8].copy_from_slice(&i.to_le_bytes());
        writer
            .execute(
                "INSERT INTO utxo (outpoint, amount, owner, created_height, is_coinbase) VALUES (?1, 100, ?2, 1, 0)",
                params![op_b.as_slice(), [0x01u8; 48].as_slice()],
            )
            .map_err(|e| e.to_string())?;
    }
    let st_held = store.storage_stats().map_err(|e| e.to_string())?;
    let ck_busy = store.checkpoint_wal().map_err(|e| e.to_string())?;
    reader.execute_batch("COMMIT;").map_err(|e| e.to_string())?;
    drop(reader);
    drop(writer);

    let ck_done = store.checkpoint_wal().map_err(|e| e.to_string())?;
    let st_after = store.storage_stats().map_err(|e| e.to_string())?;
    println!(
        "BENCH_WAL_READER writes=100 wal_held_bytes={} ck_held_busy={} wal_after_ckpt_bytes={} ck_done_busy={} db_bytes={} pages={} free_pages={}",
        st_held.wal_file_bytes,
        ck_busy.busy,
        st_after.wal_file_bytes,
        ck_done.busy,
        st_after.db_file_bytes,
        st_after.page_count,
        st_after.freelist_count
    );

    drop(store);
    if keep {
        let _ = dir.keep();
    }
    Ok(())
}
