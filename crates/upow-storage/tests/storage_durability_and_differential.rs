//! Phase 8.3B/C durability, crash-recovery, pruning, snapshot, and 10,000-transition
//! differential test suite (`RefChainState` <-> `SqliteChainStore` <-> independent naive oracle).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use upow_consensus::ledger::{build_block_template_from_view, build_signed_tx};
use upow_consensus::{sim_harness, ChainReadView, ConsensusError, RefChainState, UtxoRecord};
use upow_crypto::{tx_id, MlDsa44KeyPair};
use upow_primitives::{OutPoint, TxBody, TxOutput, COINBASE_MATURITY, INITIAL_SUBSIDY};
use upow_storage::{
    inspect_diagnostic_dump_v1, restore_local_backup_v2, FailMode, Failpoint, FailpointHook,
    RestoreTrustPolicy, SnapshotImportLimits, SqliteChainStore, StorageError, StorageProfile,
    MIN_PRUNE_HORIZON,
};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let p = std::env::temp_dir().join(format!(
        "upow_storage_test_{}_{}_{}",
        label,
        std::process::id(),
        n
    ));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn sim_genesis_block() -> upow_primitives::Block {
    let m = sim_harness::sim_manifest();
    upow_primitives::Block {
        header: upow_primitives::BlockHeader {
            version: upow_primitives::PROTOCOL_VERSION,
            chain_id: m.chain_id,
            height: 0,
            timestamp: m.genesis_timestamp,
            parent_id: upow_primitives::Hash384::ZERO,
            tx_root: upow_crypto::tx_merkle_root(&[]),
            witness_root: upow_crypto::witness_merkle_root(&[]),
            target: m.pow_limit,
            nonce: 0,
        },
        transactions: Vec::new(),
    }
}

fn open_sim_store(dir: &std::path::Path, owner_idx: bool) -> SqliteChainStore {
    SqliteChainStore::open_with_manifest(
        &dir.join("chain.db"),
        sim_harness::sim_manifest(),
        sim_genesis_block(),
        StorageProfile::LowMem1GiB,
        owner_idx,
    )
    .unwrap()
}

#[test]
fn genesis_reopen_corruption_network_mismatch_and_owner_index() {
    let dir = temp_dir("basic");
    let db_path = dir.join("chain.db");
    let manifest = sim_harness::sim_manifest();

    // Open & reopen preserves exact fingerprint
    let store = open_sim_store(&dir, true);
    let fp0 = store.compute_state_fingerprint().unwrap();
    store.integrity_check().unwrap();
    drop(store);

    let store = open_sim_store(&dir, true);
    assert_eq!(store.compute_state_fingerprint().unwrap(), fp0);
    drop(store);

    // Wrong manifest (devnet on sim DB) -> NetworkMismatch! (lock released first)
    assert!(matches!(
        SqliteChainStore::open_devnet(&db_path, StorageProfile::LowMem1GiB, true),
        Err(StorageError::NetworkMismatch)
    ));
    let mut store = open_sim_store(&dir, true);

    // Apply 1 block with coinbase, check owner_balance & rebuild_owner_index
    let miner = MlDsa44KeyPair::generate().unwrap();
    let ts = store.tip().timestamp + 120;
    let blk1 = build_block_template_from_view(
        &store,
        &store.load_recent_timestamps().unwrap(),
        vec![],
        miner.owner(),
        1,
        ts,
    );
    store.apply_block_for_sim_harness_only(&blk1).unwrap();
    assert_eq!(
        store.owner_balance(&miner.owner()).unwrap(),
        (INITIAL_SUBSIDY, 1)
    );
    assert_eq!(store.rebuild_owner_index().unwrap(), 1);
    assert_eq!(
        store.owner_balance(&miner.owner()).unwrap(),
        (INITIAL_SUBSIDY, 1)
    );

    // Reject sim_harness on real devnet ChainID!
    let dev_dir = temp_dir("devnet_guard");
    let mut dev_store =
        SqliteChainStore::open_devnet(&dev_dir.join("dev.db"), StorageProfile::LowMem1GiB, false)
            .unwrap();
    let dev_blk = build_block_template_from_view(
        &dev_store,
        &dev_store.load_recent_timestamps().unwrap(),
        vec![],
        miner.owner(),
        1,
        dev_store.tip().timestamp + 120,
    );
    assert!(matches!(
        dev_store.apply_block_for_sim_harness_only(&dev_blk),
        Err(StorageError::Consensus(ConsensusError::WrongChainId))
    ));
    let _ = std::fs::remove_dir_all(&dev_dir);

    // Corrupt undo checksum directly in SQLite -> undo_tip rejects cleanly!
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        let bad_ck = [0xeeu8; 48];
        conn.execute(
            "UPDATE undo_blocks SET checksum = ?1",
            rusqlite::params![bad_ck.as_slice()],
        )
        .unwrap();
    }
    assert!(matches!(
        store.undo_tip(),
        Err(StorageError::Consensus(
            ConsensusError::UndoChecksumMismatch
        ))
    ));
    assert_eq!(store.tip().height, 1);

    // Verify sim store fingerprint matches RefChainState after identical block 1
    let mut ref_st = RefChainState::new_from_manifest(manifest);
    ref_st.apply_block_for_sim_harness_only(&blk1).unwrap();
    assert_eq!(
        store.compute_state_fingerprint().unwrap(),
        ref_st.fingerprint()
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t17_all_failpoints_error_mode_preserve_atomic_state() {
    let points = [
        Failpoint::AfterBegin,
        Failpoint::AfterSpendDelete,
        Failpoint::AfterOutputInsert,
        Failpoint::AfterCoinbaseInsert,
        Failpoint::AfterUndoWrite,
        Failpoint::AfterTipUpdate,
        Failpoint::BeforeCommit,
        Failpoint::AfterCommitBeforePublish,
        Failpoint::DuringWalCheckpoint,
    ];
    let miner = MlDsa44KeyPair::generate().unwrap();
    for fp in points {
        let dir = temp_dir(&format!("fp_{fp:?}"));
        let mut store = open_sim_store(&dir, true);
        let fp0 = store.compute_state_fingerprint().unwrap();
        let blk1 = build_block_template_from_view(
            &store,
            &store.load_recent_timestamps().unwrap(),
            vec![],
            miner.owner(),
            1,
            store.tip().timestamp + 120,
        );
        store.set_failpoint(FailpointHook::armed(fp, FailMode::Error));
        if fp == Failpoint::DuringWalCheckpoint {
            let err = store.checkpoint_wal().unwrap_err();
            assert!(matches!(err, StorageError::FailpointTriggered(p) if p == fp));
            store.set_failpoint(FailpointHook::none());
            assert_eq!(store.compute_state_fingerprint().unwrap(), fp0);
        } else {
            let err = store.apply_block_for_sim_harness_only(&blk1).unwrap_err();
            if fp == Failpoint::AfterCommitBeforePublish {
                assert!(matches!(err, StorageError::CommittedReloadRequired(_)));
                assert!(store.is_poisoned());
            } else {
                assert!(matches!(err, StorageError::FailpointTriggered(p) if p == fp));
            }
            drop(store);
            // Failpoint::AfterCommitBeforePublish now returns CommittedReloadRequired & poisons handle (A-05)
            let reopened = open_sim_store(&dir, true);
            reopened.integrity_check().unwrap();
            let after_fp = reopened.compute_state_fingerprint().unwrap();
            if fp == Failpoint::AfterCommitBeforePublish {
                assert!(matches!(err, StorageError::CommittedReloadRequired(_)));
                assert_eq!(reopened.tip().height, 1);
                assert_ne!(after_fp, fp0);
            } else {
                assert!(matches!(err, StorageError::FailpointTriggered(p) if p == fp));
                assert_eq!(reopened.tip().height, 0);
                assert_eq!(after_fp, fp0);
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn t17_real_os_child_abort_crash_recovery() {
    // Child-process entry point
    if let Ok(mode) = std::env::var("UPOW_CRASH_CHILD_MODE") {
        let dir = PathBuf::from(std::env::var("UPOW_CRASH_CHILD_DIR").unwrap());
        let mut store = open_sim_store(&dir, true);
        let miner = MlDsa44KeyPair::generate().unwrap();
        let blk1 = build_block_template_from_view(
            &store,
            &store.load_recent_timestamps().unwrap(),
            vec![],
            miner.owner(),
            7,
            store.tip().timestamp + 120,
        );
        let pt = match mode.as_str() {
            "before_commit" => Failpoint::BeforeCommit,
            "after_undo_write" => Failpoint::AfterUndoWrite,
            "after_commit" => Failpoint::AfterCommitBeforePublish,
            _ => unreachable!(),
        };
        store.set_failpoint(FailpointHook::armed(pt, FailMode::AbortProcess));
        let _ = store.apply_block_for_sim_harness_only(&blk1);
        unreachable!("abort should have terminated child process");
    }

    let exe = std::env::current_exe().unwrap();
    for (mode, expect_height) in [
        ("after_undo_write", 0u64),
        ("before_commit", 0u64),
        ("after_commit", 1u64),
    ] {
        let dir = temp_dir(&format!("crash_{mode}"));
        let store = open_sim_store(&dir, true);
        let fp0 = store.compute_state_fingerprint().unwrap();
        drop(store);

        let status = std::process::Command::new(&exe)
            .arg("--exact")
            .arg("t17_real_os_child_abort_crash_recovery")
            .env("UPOW_CRASH_CHILD_MODE", mode)
            .env("UPOW_CRASH_CHILD_DIR", &dir)
            .status()
            .unwrap();
        assert!(!status.success(), "child should have aborted for {mode}");

        let reopened = open_sim_store(&dir, true);
        reopened.integrity_check().unwrap();
        assert_eq!(reopened.tip().height, expect_height);
        if expect_height == 0 {
            assert_eq!(reopened.compute_state_fingerprint().unwrap(), fp0);
        } else {
            assert_eq!(reopened.total_minted(), INITIAL_SUBSIDY);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn t18_pruning_horizon_and_local_snapshot_bounds() {
    let dir = temp_dir("prune_snap");
    let mut store = open_sim_store(&dir, true);
    let miner = MlDsa44KeyPair::generate().unwrap();

    // Build 520 blocks on sim chain
    for h in 1..=520u64 {
        let blk = build_block_template_from_view(
            &store,
            &store.load_recent_timestamps().unwrap(),
            vec![],
            miner.owner(),
            h,
            store.tip().timestamp + 120,
        );
        store.apply_block_for_sim_harness_only(&blk).unwrap();
    }
    let fp520 = store.compute_state_fingerprint().unwrap();

    // Pruning below MIN_PRUNE_HORIZON (512) MUST be rejected!
    assert!(matches!(
        store.prune_history(MIN_PRUNE_HORIZON - 1),
        Err(StorageError::InvalidPruneHorizon { .. })
    ));

    // Prune keeping 512 recent -> heights 1..=8 pruned!
    let ps = store.prune_history(MIN_PRUNE_HORIZON).unwrap();
    assert_eq!(ps.pruned_below_height, 8);
    assert_eq!(ps.blocks_pruned, 8);
    assert_eq!(ps.undos_deleted, 8);
    assert_eq!(store.compute_state_fingerprint().unwrap(), fp520);

    // Block 1 body pruned, header still preserved!
    let b1_id = store.get_active_block_id_at(1).unwrap().unwrap();
    assert!(store.get_block_bytes(&b1_id).unwrap().is_none());
    assert!(store.get_header(&b1_id).unwrap().is_some());

    // Deep reorg below prune horizon MUST fail with UndoPruned!
    let dummy_blk = build_block_template_from_view(
        &store,
        &store.load_recent_timestamps().unwrap(),
        vec![],
        miner.owner(),
        999,
        store.tip().timestamp + 120,
    );
    assert!(matches!(
        store.reorg_for_sim_harness_only(0, &[dummy_blk]),
        Err(StorageError::UndoPruned { .. })
    ));

    // Backup v2 export & explicit-trust restore (preserves ALL canonical headers!)
    let backup_dir = dir.join("backup_v2");
    let exported = store.create_local_backup_v2(&backup_dir).unwrap();
    assert_eq!(exported.state_fingerprint_hex, fp520.to_hex());
    assert_eq!(exported.tip_height, 520);

    let restored_dir = dir.join("restored_v2");
    let pinned = upow_primitives::Hash384::from_hex(&exported.db_sha3_384_hex).unwrap();
    let restored_mf = restore_local_backup_v2(
        &restored_dir,
        &backup_dir,
        &sim_harness::sim_manifest(),
        StorageProfile::LowMem1GiB,
        RestoreTrustPolicy::ExplicitLocalTrust {
            pinned_db_sha3_384: pinned,
        },
    )
    .unwrap();
    assert_eq!(restored_mf.state_fingerprint_hex, fp520.to_hex());
    let restored = SqliteChainStore::open_with_manifest(
        &restored_dir.join("chain.db"),
        sim_harness::sim_manifest(),
        sim_genesis_block(),
        StorageProfile::LowMem1GiB,
        true,
    )
    .unwrap();
    assert_eq!(restored.compute_state_fingerprint().unwrap(), fp520);
    assert_eq!(
        restored.owner_balance(&miner.owner()).unwrap(),
        (520 * INITIAL_SUBSIDY, 520)
    );
    drop(restored);

    // Diagnostic dump v1 export & strict inspection (NO synthetic-header DB restore!)
    let snap_path = dir.join("local.upowsnap");
    let diag = store.export_diagnostic_utxo_dump(&snap_path).unwrap();
    assert_eq!(diag.state_fingerprint, fp520);
    assert_eq!(diag.utxo_count, 520);
    let insp = inspect_diagnostic_dump_v1(
        &snap_path,
        &sim_harness::sim_manifest(),
        SnapshotImportLimits::default(),
    )
    .unwrap();
    assert_eq!(insp.state_fingerprint, fp520);
    assert_eq!(insp.trust_status, "untrusted_quarantined_no_header_history");

    // Oversized / UTXO count cap rejection
    assert!(matches!(
        inspect_diagnostic_dump_v1(
            &snap_path,
            &sim_harness::sim_manifest(),
            SnapshotImportLimits {
                max_file_bytes: 100,
                max_utxo_count: 1000,
            },
        ),
        Err(StorageError::InvalidSnapshot(_))
    ));
    assert!(matches!(
        inspect_diagnostic_dump_v1(
            &snap_path,
            &sim_harness::sim_manifest(),
            SnapshotImportLimits {
                max_file_bytes: 1024 * 1024 * 10,
                max_utxo_count: 10,
            },
        ),
        Err(StorageError::InvalidSnapshot(_))
    ));

    // Wrong-chain byte (offset 20 is inside chain_id) -> NetworkMismatch!
    let bad_net_snap = dir.join("badnet.upowsnap");
    let raw = std::fs::read(&snap_path).unwrap();
    let mut raw_net = raw.clone();
    raw_net[20] ^= 0x01;
    std::fs::write(&bad_net_snap, &raw_net).unwrap();
    assert!(matches!(
        inspect_diagnostic_dump_v1(
            &bad_net_snap,
            &sim_harness::sim_manifest(),
            SnapshotImportLimits::default(),
        ),
        Err(StorageError::NetworkMismatch)
    ));

    // Corrupted payload/checksum byte -> InvalidSnapshot!
    let bad_snap = dir.join("corrupt.upowsnap");
    let mut raw_ck = raw.clone();
    let last = raw_ck.len() - 5;
    raw_ck[last] ^= 0x01;
    std::fs::write(&bad_snap, &raw_ck).unwrap();
    assert!(matches!(
        inspect_diagnostic_dump_v1(
            &bad_snap,
            &sim_harness::sim_manifest(),
            SnapshotImportLimits::default(),
        ),
        Err(StorageError::InvalidSnapshot(_))
    ));

    // Truncated file rejection
    let trunc_snap = dir.join("trunc.upowsnap");
    std::fs::write(&trunc_snap, &raw[..raw.len() - 10]).unwrap();
    assert!(matches!(
        inspect_diagnostic_dump_v1(
            &trunc_snap,
            &sim_harness::sim_manifest(),
            SnapshotImportLimits::default(),
        ),
        Err(StorageError::InvalidSnapshot(_))
    ));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn differential_10000_transitions_ref_sqlite_and_naive_oracle() {
    // Differential test comparing THREE independent state trackers across 10,000 mixed transitions:
    // 1. RefChainState (in-memory BTreeMap)
    // 2. SqliteChainStore (WAL durable SQLite on disk)
    // 3. Independent naive HashMap<OutPoint, u64> oracle (amount + minted - burned)
    let dir = temp_dir("diff_10k");
    let mut store = open_sim_store(&dir, true);
    let mut ref_st = RefChainState::new_from_manifest(sim_harness::sim_manifest());
    let mut oracle_utxos: HashMap<OutPoint, u64> = HashMap::new();
    type OracleBlockOps = Vec<(OutPoint, Option<u64>, Option<u64>)>;
    let mut oracle_history: Vec<OracleBlockOps> = Vec::new();
    let mut undo_stack = Vec::new();

    let mut rng = StdRng::seed_from_u64(0x0830_2026);
    let kp_a = MlDsa44KeyPair::generate().unwrap();
    let kp_b = MlDsa44KeyPair::generate().unwrap();
    let kp_c = MlDsa44KeyPair::generate().unwrap();
    let keys = [&kp_a, &kp_b, &kp_c];

    let mut transitions = 0usize;
    while transitions < 10_000 {
        let do_undo = !undo_stack.is_empty() && rng.gen_bool(0.22);
        if do_undo {
            let u = undo_stack.pop().unwrap();
            let o_ops = oracle_history.pop().unwrap();
            ref_st.undo_block(&u).unwrap();
            store.undo_tip().unwrap();
            for (op, prev, _after) in o_ops.into_iter().rev() {
                match prev {
                    None => {
                        oracle_utxos.remove(&op);
                    }
                    Some(v) => {
                        oracle_utxos.insert(op, v);
                    }
                }
            }
            transitions += 1;
        } else {
            let miner = keys[rng.gen_range(0..3)];
            let ts = ref_st.tip().timestamp + rng.gen_range(60..240);
            let mut txs = Vec::new();

            // Occasionally inject valid multi-tx / same-block parent->child / multi-owner transfers
            if ref_st.tip().height > COINBASE_MATURITY && rng.gen_bool(0.03) {
                let mature: Vec<(OutPoint, UtxoRecord)> = ref_st
                    .utxos_iter()
                    .filter(|(_, r)| {
                        !r.is_coinbase
                            || ref_st.tip().height + 1 >= r.created_height + COINBASE_MATURITY
                    })
                    .take(2)
                    .map(|(o, r)| (*o, r.clone()))
                    .collect();
                if let Some((op0, rec0)) = mature.first() {
                    let kp0 = keys.iter().find(|k| k.owner() == rec0.owner).unwrap();
                    let burn = rng.gen_range(0..=rec0.amount.min(1_000));
                    let fee = rng.gen_range(0..=(rec0.amount - burn).min(1_000));
                    let rem = rec0.amount - burn - fee;
                    let recv = keys[rng.gen_range(0..3)];
                    let outs = if rem > 0 {
                        vec![TxOutput {
                            amount: rem,
                            owner: recv.owner(),
                        }]
                    } else {
                        vec![]
                    };
                    let ptx = build_signed_tx(
                        ref_st.chain_id(),
                        vec![(*op0, kp0, rec0)],
                        outs,
                        fee,
                        burn,
                    );
                    let ptid = tx_id(&ptx.body.encode().unwrap());
                    txs.push(ptx);
                    // 50% chance to chain a same-block child spend!
                    if rem > 10 && rng.gen_bool(0.5) {
                        let cop = OutPoint {
                            txid: ptid,
                            output_index: 0,
                        };
                        let crec = UtxoRecord {
                            amount: rem,
                            owner: recv.owner(),
                            created_height: ref_st.tip().height + 1,
                            is_coinbase: false,
                        };
                        let ctx = build_signed_tx(
                            ref_st.chain_id(),
                            vec![(cop, recv, &crec)],
                            vec![TxOutput {
                                amount: rem - 5,
                                owner: kp_a.owner(),
                            }],
                            3,
                            2,
                        );
                        txs.push(ctx);
                    }
                }
            }

            let blk = build_block_template_from_view(
                &store,
                &store.load_recent_timestamps().unwrap(),
                txs,
                miner.owner(),
                rng.gen(),
                ts,
            );
            let u_ref = ref_st.apply_block_for_sim_harness_only(&blk).unwrap();
            let u_db = store.apply_block_for_sim_harness_only(&blk).unwrap();
            assert_eq!(u_ref.checksum(), u_db.checksum());

            // Update independent oracle
            let mut o_ops = Vec::new();
            for tx in &blk.transactions {
                let tid = tx_id(&tx.body.encode().unwrap());
                match &tx.body {
                    TxBody::Normal(nb) => {
                        for inp in &nb.inputs {
                            let prev = oracle_utxos.remove(&inp.outpoint);
                            assert!(prev.is_some());
                            o_ops.push((inp.outpoint, prev, None));
                        }
                        for (oi, out) in nb.outputs.iter().enumerate() {
                            let op = OutPoint {
                                txid: tid,
                                output_index: oi as u32,
                            };
                            assert!(oracle_utxos.insert(op, out.amount).is_none());
                            o_ops.push((op, None, Some(out.amount)));
                        }
                    }
                    TxBody::Coinbase(cb) => {
                        for (oi, out) in cb.outputs.iter().enumerate() {
                            let op = OutPoint {
                                txid: tid,
                                output_index: oi as u32,
                            };
                            assert!(oracle_utxos.insert(op, out.amount).is_none());
                            o_ops.push((op, None, Some(out.amount)));
                        }
                    }
                }
            }
            oracle_history.push(o_ops);
            undo_stack.push(u_ref);
            transitions += 1;
        }

        // Verify exact cross-backend invariants periodically + at start/end
        if transitions <= 50 || transitions.is_multiple_of(500) || transitions == 10_000 {
            let ref_fp = ref_st.fingerprint();
            let db_fp = store.compute_state_fingerprint().unwrap();
            assert_eq!(
                ref_fp, db_fp,
                "fingerprint divergence at transition {transitions}"
            );
            let oracle_sum: u64 = oracle_utxos.values().sum();
            assert_eq!(oracle_sum, ref_st.circulating());
            assert_eq!(oracle_sum, store.circulating());
            assert_eq!(oracle_utxos.len(), ref_st.utxo_count());
        }
    }
    store.integrity_check().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn disk_reorg_fork_choice_io_lock_and_wal_slow_reader() {
    let dir = temp_dir("reorg_io_wal");
    let db_path = dir.join("chain.db");
    let mut store = open_sim_store(&dir, true);
    let miner = MlDsa44KeyPair::generate().unwrap();
    let other = MlDsa44KeyPair::generate().unwrap();

    // 1. Build block 1a on active chain
    let b1a = build_block_template_from_view(
        &store,
        &store.load_recent_timestamps().unwrap(),
        vec![],
        miner.owner(),
        1,
        store.tip().timestamp + 120,
    );
    store.apply_block_for_sim_harness_only(&b1a).unwrap();
    let fp1a = store.compute_state_fingerprint().unwrap();

    // 2. Build competing branch b1b -> b2b (higher work) and shorter b1b (equal work/different id)
    let mut ref_b = RefChainState::new_from_manifest(sim_harness::sim_manifest());
    let b1b = build_block_template_from_view(
        &ref_b,
        &ref_b.recent_timestamps_slice(),
        vec![],
        other.owner(),
        2,
        ref_b.tip().timestamp + 120,
    );
    ref_b.apply_block_for_sim_harness_only(&b1b).unwrap();
    let b2b = build_block_template_from_view(
        &ref_b,
        &ref_b.recent_timestamps_slice(),
        vec![],
        other.owner(),
        3,
        ref_b.tip().timestamp + 120,
    );
    ref_b.apply_block_for_sim_harness_only(&b2b).unwrap();
    let fp2b = ref_b.fingerprint();

    // Higher-work 2-block branch MUST win atomically on disk!
    store
        .reorg_for_sim_harness_only(0, &[b1b.clone(), b2b])
        .unwrap();
    assert_eq!(store.tip().height, 2);
    assert_eq!(store.compute_state_fingerprint().unwrap(), fp2b);

    // Lower-work 1-block branch (b1a) MUST be rejected with ForkChoiceRejected; prestate intact!
    assert!(matches!(
        store.reorg_for_sim_harness_only(0, std::slice::from_ref(&b1a)),
        Err(StorageError::Consensus(ConsensusError::ForkChoiceRejected))
    ));
    assert_eq!(store.compute_state_fingerprint().unwrap(), fp2b);
    let _ = fp1a;

    // 3. T12: External write lock produces StorageError::IoOrDb (NOT ConsensusError!)
    {
        let locker = rusqlite::Connection::open(&db_path).unwrap();
        locker
            .busy_timeout(std::time::Duration::from_millis(50))
            .unwrap();
        locker.execute_batch("BEGIN EXCLUSIVE;").unwrap();
        // Verify exclusive writer lock blocks second writer handle (`A-06`)
        assert!(matches!(
            SqliteChainStore::open_with_manifest(
                &db_path,
                sim_harness::sim_manifest(),
                sim_genesis_block(),
                StorageProfile::LowMem1GiB,
                true,
            ),
            Err(StorageError::WriterLockBusy(_))
        ));
        let ro_conn = rusqlite::Connection::open_with_flags(
            &db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )
        .unwrap();
        ro_conn
            .busy_timeout(std::time::Duration::from_millis(20))
            .unwrap();
        let err = ro_conn.execute_batch("BEGIN IMMEDIATE;");
        assert!(err.is_err());
        let st_err: StorageError = err.unwrap_err().into();
        assert!(matches!(st_err, StorageError::IoOrDb(_)));
        locker.execute_batch("ROLLBACK;").unwrap();
    }

    // 4. Slow reader holds WAL snapshot while 15 blocks commit; verify growth & truncate recovery!
    let reader = rusqlite::Connection::open(&db_path).unwrap();
    reader.execute_batch("BEGIN DEFERRED;").unwrap();
    let _held: i64 = reader
        .query_row("SELECT active_height FROM meta WHERE id = 1", [], |r| {
            r.get(0)
        })
        .unwrap();
    for h in 3..=17u64 {
        let blk = build_block_template_from_view(
            &store,
            &store.load_recent_timestamps().unwrap(),
            vec![],
            miner.owner(),
            h,
            store.tip().timestamp + 120,
        );
        store.apply_block_for_sim_harness_only(&blk).unwrap();
    }
    let stats_held = store.storage_stats().unwrap();
    assert!(
        stats_held.wal_file_bytes > 0,
        "expected WAL growth under held reader"
    );
    reader.execute_batch("COMMIT;").unwrap();
    drop(reader);

    store.checkpoint_wal().unwrap();
    let stats_ckpt = store.storage_stats().unwrap();
    assert!(stats_ckpt.wal_file_bytes <= stats_held.wal_file_bytes);
    store.integrity_check().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
