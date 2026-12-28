//! Phase 8.4A Mandatory Core Closure Regression Suite (`A01`–`A09`).
//! Proves EVERY audit finding from `UPOW_PHASE_8_4_NETWORK_SYNC_MEMPOOL_AND_API_IMPLEMENTATION_PROMPT.md`
//! is closed before networking begins.

use rusqlite::{params, Connection};
use upow_consensus::ledger::build_block_template_from_view;
use upow_consensus::{sim_harness, ChainManifest, ChainReadView, StateFingerprintHasher, TipInfo};
use upow_crypto::MlDsa44KeyPair;
use upow_primitives::{
    Block, BlockHeader, Hash384, OutPoint, INITIAL_SUBSIDY, PROTOCOL_VERSION, U512,
};
use upow_storage::{
    inspect_diagnostic_dump_v1, restore_local_backup_v2, BlockSpool, DbRole, ErrorClass, FailMode,
    Failpoint, FailpointHook, RestoreTrustPolicy, SnapshotImportLimits, SqliteChainStore,
    StorageError, StorageProfile, ValidationOrigin, MIN_PRUNE_HORIZON, SCHEMA_VERSION,
};

fn sim_genesis() -> Block {
    let m = sim_harness::sim_manifest();
    Block {
        header: BlockHeader {
            version: PROTOCOL_VERSION,
            chain_id: m.chain_id,
            height: 0,
            timestamp: m.genesis_timestamp,
            parent_id: Hash384::ZERO,
            tx_root: upow_crypto::tx_merkle_root(&[]),
            witness_root: upow_crypto::witness_merkle_root(&[]),
            target: m.pow_limit,
            nonce: 0,
        },
        transactions: Vec::new(),
    }
}

#[test]
fn a01_a10_synthetic_db_rejected_and_readonly_enforced() {
    let dir = tempfile::Builder::new()
        .prefix("upow-a01-")
        .tempdir()
        .unwrap();
    let db = dir.path().join("chain.db");

    // Synthetic benchmark DB tagged BenchmarkSynthetic
    let bench =
        SqliteChainStore::open_benchmark_synthetic(&db, StorageProfile::LowMem1GiB).unwrap();
    assert_eq!(bench.db_role(), DbRole::BenchmarkSynthetic);
    assert_eq!(
        bench.validation_origin(),
        ValidationOrigin::BenchmarkSynthetic
    );
    assert!(!bench.validation_origin().may_serve_or_mine());
    // Cannot back up synthetic DB!
    assert!(matches!(
        bench.create_local_backup_v2(&dir.path().join("bak")),
        Err(StorageError::BackupInvalid(_))
    ));
    drop(bench);

    // Live devnet opener MUST reject synthetic DB!
    assert!(matches!(
        SqliteChainStore::open_devnet(&db, StorageProfile::LowMem1GiB, false),
        Err(StorageError::BenchmarkDbRejected)
    ));

    // Read-only opener succeeds without writer lock and rejects mutations
    let mut ro = SqliteChainStore::open_readonly(
        &db,
        ChainManifest::devnet_08_a(),
        StorageProfile::LowMem1GiB,
    )
    .unwrap();
    assert!(matches!(
        ro.rebuild_owner_index(),
        Err(StorageError::ReadOnlyHandle)
    ));
    assert!(matches!(
        ro.prune_history(MIN_PRUNE_HORIZON),
        Err(StorageError::ReadOnlyHandle)
    ));
}

#[test]
fn a02_a03_backup_v2_preserves_headers_and_defaults_to_quarantine() {
    let dir = tempfile::Builder::new()
        .prefix("upow-a02-")
        .tempdir()
        .unwrap();
    let src_dir = dir.path().join("src");
    let bak_dir = dir.path().join("bak");
    let q_dir = dir.path().join("quarantine");
    let t_dir = dir.path().join("trusted");

    let mut store = SqliteChainStore::open_with_manifest(
        &src_dir.join("chain.db"),
        sim_harness::sim_manifest(),
        sim_genesis(),
        StorageProfile::LowMem1GiB,
        true,
    )
    .unwrap();
    let miner = MlDsa44KeyPair::generate().unwrap();
    let mut headers = Vec::new();
    for h in 1..=25u64 {
        let blk = build_block_template_from_view(
            &store,
            &store.load_recent_timestamps().unwrap(),
            vec![],
            miner.owner(),
            h,
            store.tip().timestamp + 120,
        );
        let u = store.apply_block_for_sim_harness_only(&blk).unwrap();
        headers.push((u.applied_block_id(), blk.header));
    }
    let fp25 = store.compute_state_fingerprint().unwrap();
    let mf = store.create_local_backup_v2(&bak_dir).unwrap();
    assert_eq!(mf.format_version, 2);
    assert_eq!(mf.schema_version, SCHEMA_VERSION);
    assert_eq!(mf.tip_height, 25);
    assert_eq!(mf.state_fingerprint_hex, fp25.to_hex());

    // No-clobber: second backup to same dir fails!
    assert!(matches!(
        store.create_local_backup_v2(&bak_dir),
        Err(StorageError::BackupInvalid(_))
    ));
    drop(store);

    // Default restore WITHOUT explicit pinned digest MUST quarantine (read-only)!
    restore_local_backup_v2(
        &q_dir,
        &bak_dir,
        &sim_harness::sim_manifest(),
        StorageProfile::LowMem1GiB,
        RestoreTrustPolicy::QuarantineOnly,
    )
    .unwrap();
    let mut q_store = SqliteChainStore::open_with_manifest(
        &q_dir.join("chain.db"),
        sim_harness::sim_manifest(),
        sim_genesis(),
        StorageProfile::LowMem1GiB,
        true,
    )
    .unwrap();
    assert_eq!(q_store.validation_origin(), ValidationOrigin::Quarantined);
    assert!(!q_store.validation_origin().may_serve_or_mine());
    assert!(matches!(
        q_store.rebuild_owner_index(),
        Err(StorageError::QuarantinedDbReadOnly)
    ));
    drop(q_store);

    // Restore WITH wrong pinned digest MUST reject!
    assert!(matches!(
        restore_local_backup_v2(
            &dir.path().join("bad_pin"),
            &bak_dir,
            &sim_harness::sim_manifest(),
            StorageProfile::LowMem1GiB,
            RestoreTrustPolicy::ExplicitLocalTrust {
                pinned_db_sha3_384: Hash384([0x11; 48]),
            },
        ),
        Err(StorageError::BackupInvalid(_))
    ));

    // Restore WITH exact pinned digest preserves EVERY canonical 234 B header & supports reorg/next block!
    let pinned = Hash384::from_hex(&mf.db_sha3_384_hex).unwrap();
    restore_local_backup_v2(
        &t_dir,
        &bak_dir,
        &sim_harness::sim_manifest(),
        StorageProfile::LowMem1GiB,
        RestoreTrustPolicy::ExplicitLocalTrust {
            pinned_db_sha3_384: pinned,
        },
    )
    .unwrap();
    let mut t_store = SqliteChainStore::open_with_manifest(
        &t_dir.join("chain.db"),
        sim_harness::sim_manifest(),
        sim_genesis(),
        StorageProfile::LowMem1GiB,
        true,
    )
    .unwrap();
    assert_eq!(
        t_store.validation_origin(),
        ValidationOrigin::LocallyTrustedBackup
    );
    assert_eq!(t_store.compute_state_fingerprint().unwrap(), fp25);
    for (bid, expected_hdr) in &headers {
        assert_eq!(t_store.get_header(bid).unwrap(), Some(*expected_hdr));
    }
    // Apply valid block 26 on top of restored backup!
    let b26 = build_block_template_from_view(
        &t_store,
        &t_store.load_recent_timestamps().unwrap(),
        vec![],
        miner.owner(),
        26,
        t_store.tip().timestamp + 120,
    );
    t_store.apply_block_for_sim_harness_only(&b26).unwrap();
    assert_eq!(t_store.tip().height, 26);
}

#[test]
fn a04_fingerprint_fallible_and_v1_dump_rejects_forged_schedule() {
    let m = sim_harness::sim_manifest();
    let tip = TipInfo {
        block_id: m.genesis_id,
        height: 0,
        timestamp: m.genesis_timestamp,
        work: U512::ZERO,
    };
    // Empty MTP window returns Err instead of panicking!
    assert!(StateFingerprintHasher::new(&m, &tip, 0, 0, &[], 0).is_err());

    // Duplicate/unsorted outpoints return Err instead of panicking!
    let mut h = StateFingerprintHasher::new(&m, &tip, 0, 0, &[m.genesis_timestamp], 2).unwrap();
    let op_a = OutPoint {
        txid: Hash384([0x02; 48]),
        output_index: 0,
    };
    let op_b = OutPoint {
        txid: Hash384([0x01; 48]),
        output_index: 0,
    };
    let rec = upow_consensus::UtxoRecord {
        amount: 100,
        owner: Hash384([0xaa; 48]),
        created_height: 0,
        is_coinbase: false,
    };
    h.push_utxo(&op_a, &rec).unwrap();
    assert!(h.push_utxo(&op_b, &rec).is_err());

    // Missing UTXO count on finalize returns Err instead of panicking!
    assert!(h.finalize().is_err());

    // Oversized count / forged v1 file with u64::MAX height rejected with no panic!
    let dir = tempfile::Builder::new()
        .prefix("upow-a04-")
        .tempdir()
        .unwrap();
    let p = dir.path().join("bad.upowsnap");
    let mut buf = Vec::new();
    buf.extend_from_slice(b"UPOWSNAP");
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&1u32.to_le_bytes());
    buf.extend_from_slice(&m.chain_id.0);
    buf.extend_from_slice(&m.genesis_id.0);
    buf.extend_from_slice(&m.genesis_timestamp.to_le_bytes());
    buf.extend_from_slice(&m.pow_limit.0);
    buf.extend_from_slice(&m.genesis_id.0);
    buf.extend_from_slice(&1u64.to_le_bytes()); // claimed height=1
    buf.extend_from_slice(&m.genesis_timestamp.to_le_bytes());
    buf.extend_from_slice(&[0u8; 64]);
    buf.extend_from_slice(&(INITIAL_SUBSIDY * 999).to_le_bytes()); // impossible minted!
    buf.extend_from_slice(&0u64.to_le_bytes());
    buf.push(2);
    buf.extend_from_slice(&m.genesis_timestamp.to_le_bytes());
    buf.extend_from_slice(&m.genesis_timestamp.to_le_bytes());
    buf.extend_from_slice(&0u64.to_le_bytes());
    buf.extend_from_slice(&[0u8; 96]);
    std::fs::write(&p, &buf).unwrap();
    assert!(matches!(
        inspect_diagnostic_dump_v1(&p, &m, SnapshotImportLimits::default()),
        Err(StorageError::InvalidSnapshot(_))
    ));
}

#[test]
fn a05_a06_a12_poison_reload_os_lock_storage_rev_and_migration_failpoint() {
    let dir = tempfile::Builder::new()
        .prefix("upow-a05-")
        .tempdir()
        .unwrap();
    let db = dir.path().join("chain.db");

    // 1. OS writer lock prevents second writer handle
    let mut store = SqliteChainStore::open_with_manifest(
        &db,
        sim_harness::sim_manifest(),
        sim_genesis(),
        StorageProfile::LowMem1GiB,
        false,
    )
    .unwrap();
    assert!(matches!(
        SqliteChainStore::open_with_manifest(
            &db,
            sim_harness::sim_manifest(),
            sim_genesis(),
            StorageProfile::LowMem1GiB,
            false,
        ),
        Err(StorageError::WriterLockBusy(_))
    ));

    // 2. AfterCommitBeforePublish poisons handle until reload_authoritative_state()!
    let miner = MlDsa44KeyPair::generate().unwrap();
    let b1 = build_block_template_from_view(
        &store,
        &store.load_recent_timestamps().unwrap(),
        vec![],
        miner.owner(),
        1,
        store.tip().timestamp + 120,
    );
    store.set_failpoint(FailpointHook::armed(
        Failpoint::AfterCommitBeforePublish,
        FailMode::Error,
    ));
    let err = store.apply_block_for_sim_harness_only(&b1).unwrap_err();
    assert!(matches!(err, StorageError::CommittedReloadRequired(_)));
    assert_eq!(err.classify(), ErrorClass::CommitOutcome);
    assert!(store.is_poisoned());
    assert!(matches!(
        store.compute_state_fingerprint(),
        Err(StorageError::StorePoisonedReloadRequired)
    ));
    store.set_failpoint(FailpointHook::none());
    store.reload_authoritative_state().unwrap();
    assert!(!store.is_poisoned());
    assert_eq!(store.tip().height, 1);

    // 3. A-06: owner_index rebuild increments storage_revision; subsequent apply reads fresh DB flag!
    let rev0 = store.storage_revision();
    assert_eq!(store.rebuild_owner_index().unwrap(), 1);
    assert_eq!(store.storage_revision(), rev0 + 1);
    assert_eq!(
        store.owner_balance(&miner.owner()).unwrap(),
        (INITIAL_SUBSIDY, 1)
    );
    drop(store);

    // 4. A-12: Real v1 -> v2 schema migration failpoint test!
    let mig_dir = tempfile::Builder::new()
        .prefix("upow-a12-mig-")
        .tempdir()
        .unwrap();
    let mig_db = mig_dir.path().join("v1.db");
    let m = sim_harness::sim_manifest();
    {
        let conn = Connection::open(&mig_db).unwrap();
        let gen = sim_genesis();
        let raw_hdr = gen.header.encode();
        let raw_blk = gen.encode().unwrap();
        let zero64 = [0u8; 64];
        conn.execute_batch(
            "CREATE TABLE meta (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                schema_version INTEGER NOT NULL,
                network_name TEXT NOT NULL,
                chain_id BLOB NOT NULL,
                genesis_id BLOB NOT NULL,
                genesis_timestamp INTEGER NOT NULL,
                pow_limit BLOB NOT NULL,
                active_tip_id BLOB NOT NULL,
                active_height INTEGER NOT NULL,
                active_timestamp INTEGER NOT NULL,
                active_work BLOB NOT NULL,
                total_minted INTEGER NOT NULL,
                total_burned INTEGER NOT NULL,
                state_version INTEGER NOT NULL,
                pruned_below_height INTEGER NOT NULL,
                owner_index_enabled INTEGER NOT NULL
            );
            CREATE TABLE headers (
                block_id BLOB PRIMARY KEY,
                parent_id BLOB NOT NULL,
                height INTEGER NOT NULL,
                timestamp INTEGER NOT NULL,
                raw_hdr BLOB NOT NULL,
                target BLOB NOT NULL,
                work BLOB NOT NULL,
                status INTEGER NOT NULL
            ) WITHOUT ROWID;
            CREATE TABLE active_chain (height INTEGER PRIMARY KEY, block_id BLOB NOT NULL UNIQUE);
            CREATE TABLE blocks (block_id BLOB PRIMARY KEY, height INTEGER NOT NULL, pruned INTEGER NOT NULL, raw_block BLOB) WITHOUT ROWID;",
        ).unwrap();
        conn.execute(
            "INSERT INTO meta VALUES (1, 1, ?1, ?2, ?3, ?4, ?5, ?3, 0, ?4, ?6, 0, 0, 0, 0, 0)",
            params![
                m.network_name,
                m.chain_id.0.as_slice(),
                m.genesis_id.0.as_slice(),
                m.genesis_timestamp as i64,
                m.pow_limit.0.as_slice(),
                zero64.as_slice()
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO headers VALUES (?1, ?2, 0, ?3, ?4, ?5, ?6, 2)",
            params![
                m.genesis_id.0.as_slice(),
                Hash384::ZERO.0.as_slice(),
                m.genesis_timestamp as i64,
                raw_hdr.as_slice(),
                m.pow_limit.0.as_slice(),
                zero64.as_slice()
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO active_chain VALUES (0, ?1)",
            params![m.genesis_id.0.as_slice()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO blocks VALUES (?1, 0, 0, ?2)",
            params![m.genesis_id.0.as_slice(), raw_blk.as_slice()],
        )
        .unwrap();
    }
    // Failpoint aborts migration transaction cleanly -> schema_version stays 1!
    let mig_err = SqliteChainStore::open_with_manifest_and_role(
        &mig_db,
        m.clone(),
        sim_genesis(),
        StorageProfile::LowMem1GiB,
        false,
        DbRole::DevnetLive,
        ValidationOrigin::GenesisReplay,
        FailpointHook::armed(Failpoint::DuringMigration, FailMode::Error),
    );
    assert!(matches!(
        mig_err,
        Err(StorageError::FailpointTriggered(Failpoint::DuringMigration))
    ));
    // Reopen without failpoint migrates cleanly to v2!
    let migrated = SqliteChainStore::open_with_manifest(
        &mig_db,
        m,
        sim_genesis(),
        StorageProfile::LowMem1GiB,
        false,
    )
    .unwrap();
    assert_eq!(migrated.tip().height, 0);
    migrated.integrity_check().unwrap();
}

#[test]
fn a07_a08_a09_spool_quota_header_tamper_and_wal_busy_status() {
    let dir = tempfile::Builder::new()
        .prefix("upow-a07-")
        .tempdir()
        .unwrap();
    let db = dir.path().join("chain.db");
    let store = SqliteChainStore::open_with_manifest(
        &db,
        sim_harness::sim_manifest(),
        sim_genesis(),
        StorageProfile::LowMem1GiB,
        false,
    )
    .unwrap();

    // A-08: BlockSpool enforces byte quota!
    let spool = BlockSpool::open(&dir.path().join("spool"), 100).unwrap();
    let gen = sim_genesis();
    let raw = gen.encode().unwrap();
    assert!(matches!(
        spool.put_raw(&sim_harness::sim_manifest().genesis_id, &raw),
        Err(StorageError::SpoolQuotaExceeded { .. })
    ));

    // A-09: WAL checkpoint reports busy=1 when reader holds lock!
    let reader = Connection::open(&db).unwrap();
    reader.execute_batch("BEGIN DEFERRED;").unwrap();
    let _: i64 = reader
        .query_row("SELECT active_height FROM meta WHERE id = 1", [], |r| {
            r.get(0)
        })
        .unwrap();
    let ck_busy = store.checkpoint_wal().unwrap();
    assert_eq!(ck_busy.busy, 1);
    reader.execute_batch("COMMIT;").unwrap();
    drop(reader);
    let ck_ok = store.checkpoint_wal().unwrap();
    assert_eq!(ck_ok.busy, 0);

    // Storage stats exposes page_count, freelist_count, allocated/reusable bytes
    let st = store.storage_stats().unwrap();
    assert!(
        st.page_size > 0 && st.page_count > 0 && st.allocated_bytes == st.page_size * st.page_count
    );
    drop(store);

    // A-07: Corrupt header metadata rejected with HeaderVerificationFailed (CorruptLocalState, NOT InvalidConsensus!)
    {
        let conn = Connection::open(&db).unwrap();
        conn.execute("UPDATE headers SET timestamp = 999999 WHERE height = 0", [])
            .unwrap();
    }
    let reopened = SqliteChainStore::open_with_manifest(
        &db,
        sim_harness::sim_manifest(),
        sim_genesis(),
        StorageProfile::LowMem1GiB,
        false,
    )
    .unwrap();
    let err = reopened
        .get_header_info(&sim_harness::sim_manifest().genesis_id)
        .unwrap_err();
    assert!(matches!(err, StorageError::HeaderVerificationFailed(_)));
    assert_eq!(err.classify(), ErrorClass::CorruptLocalState);
}
