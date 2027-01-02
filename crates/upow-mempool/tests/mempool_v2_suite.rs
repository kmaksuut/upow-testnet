//! Mempool v2 integration suite:
//! - Bounded unconfirmed chaining (25 ancestors/descendants accepted, 26th rejected)
//! - Topological parent-before-child block template packing (even when child outbids parent)
//! - Strict Fee-Bump Only RBF (valid +20% preserving recipient succeeds; recipient reduction,
//!   insufficient bump, and replacing a parent with active children are all rejected)
//! - Reorg/tip reconciliation (`on_new_tip_committed`):
//!   - Parent mined at H+1 -> child stays valid with permanent created_height = H+1
//!   - Empty block at H+1 -> parent stays valid, child evicted as `unconfirmed_parent_height_shifted`
//! - Snapshot persistence (`save_snapshot` / `load_and_revalidate`) in topological order
//! - `owner_mempool_delta` hides mempool-spent inputs and exposes unconfirmed outputs

use std::collections::HashMap;
use std::time::Instant;

use upow_consensus::{
    build_signed_tx, validate_normal_tx_against_view, ChainManifest, ChainReadView, ConsensusError,
    DaaClockState, TipInfo, UtxoRecord,
};
use upow_crypto::{tx_id, MlDsa44KeyPair};
use upow_mempool::{Mempool, MempoolConfig, MempoolError, MAX_ANCESTOR_COUNT};
use upow_primitives::{Hash384, OutPoint, Transaction, TxOutput, U512};

struct TestView {
    manifest: ChainManifest,
    tip: TipInfo,
    timestamps: Vec<u64>,
    utxos: HashMap<OutPoint, UtxoRecord>,
}

impl TestView {
    fn new(height: u64) -> Self {
        let manifest = ChainManifest::active_network();
        let ts = manifest.genesis_timestamp + height * 120;
        Self {
            tip: TipInfo {
                block_id: Hash384([height as u8; 48]),
                height,
                timestamp: ts,
                work: U512::from_u64(1000 + height),
                daa_clock: DaaClockState::GENESIS,
            },
            timestamps: vec![ts],
            utxos: HashMap::new(),
            manifest,
        }
    }

    fn advance_tip(&mut self, height: u64) {
        let ts = self.manifest.genesis_timestamp + height * 120;
        self.tip = TipInfo {
            block_id: Hash384([height as u8; 48]),
            height,
            timestamp: ts,
            work: U512::from_u64(1000 + height),
            daa_clock: DaaClockState::GENESIS,
        };
        self.timestamps.push(ts);
    }

    fn seed(&mut self, tag: u8, owner: Hash384, amount: u64, created_height: u64) -> (OutPoint, UtxoRecord) {
        let op = OutPoint {
            txid: Hash384([tag; 48]),
            output_index: 0,
        };
        let rec = UtxoRecord {
            amount,
            owner,
            created_height,
            is_coinbase: false,
        };
        self.utxos.insert(op, rec.clone());
        (op, rec)
    }

    fn apply_tx(&mut self, tx: &Transaction, spend_height: u64) {
        let v = validate_normal_tx_against_view(self, tx, spend_height)
            .expect("tx must be valid against TestView");
        for (op, _) in v.spent {
            self.utxos.remove(&op);
        }
        for (op, rec) in v.created {
            self.utxos.insert(op, rec);
        }
    }
}

impl ChainReadView for TestView {
    fn manifest(&self) -> &ChainManifest {
        &self.manifest
    }
    fn tip(&self) -> &TipInfo {
        &self.tip
    }
    fn recent_timestamps(&self) -> Result<Vec<u64>, ConsensusError> {
        Ok(self.timestamps.clone())
    }
    fn total_minted(&self) -> u128 {
        1_000_000_000_000
    }
    fn total_burned(&self) -> u128 {
        0
    }
    fn get_utxo(&self, op: &OutPoint) -> Result<Option<UtxoRecord>, ConsensusError> {
        Ok(self.utxos.get(op).cloned())
    }
}

fn kp(_seed: u8) -> MlDsa44KeyPair {
    MlDsa44KeyPair::generate().expect("keygen must succeed")
}

fn txid_of(tx: &Transaction) -> Hash384 {
    let body = tx.body.encode().unwrap();
    tx_id(&body)
}

#[test]
fn unconfirmed_chaining_accepts_depth_25_and_rejects_26() {
    let mut view = TestView::new(10);
    let alice = kp(1);
    let bob = kp(2);
    let (mut cur_op, mut cur_rec) = view.seed(0xAA, alice.owner(), 100_000_000, 5);
    let mut mp = Mempool::new(MempoolConfig::desktop(), view.tip().block_id, view.tip().height);
    let now = Instant::now();
    let prospective_h = view.tip().height + 1;

    for i in 1..=MAX_ANCESTOR_COUNT {
        let fee = 1000u64;
        let send = 10_000u64;
        let change = cur_rec.amount - send - fee;
        let tx = build_signed_tx(
            view.manifest().chain_id,
            vec![(cur_op, &alice, &cur_rec)],
            vec![
                TxOutput {
                    amount: send,
                    owner: bob.owner(),
                },
                TxOutput {
                    amount: change,
                    owner: alice.owner(),
                },
            ],
            fee,
            0,
        );
        let raw = tx.encode_framed().unwrap();
        let tid = txid_of(&tx);
        let receipt = mp
            .admit_raw_tx(&view, &raw, None, now)
            .unwrap_or_else(|e| panic!("chain tx #{i} should succeed: {e}"));
        assert_eq!(receipt.txid, tid.to_hex());

        cur_op = OutPoint {
            txid: tid,
            output_index: 1,
        };
        cur_rec = UtxoRecord {
            amount: change,
            owner: alice.owner(),
            created_height: prospective_h,
            is_coinbase: false,
        };
    }
    assert_eq!(mp.len(), MAX_ANCESTOR_COUNT);

    // Tx #26 must fail with PackageLimitExceeded.
    let fee = 1000u64;
    let send = 10_000u64;
    let change = cur_rec.amount - send - fee;
    let tx26 = build_signed_tx(
        view.manifest().chain_id,
        vec![(cur_op, &alice, &cur_rec)],
        vec![
            TxOutput {
                amount: send,
                owner: bob.owner(),
            },
            TxOutput {
                amount: change,
                owner: alice.owner(),
            },
        ],
        fee,
        0,
    );
    let raw26 = tx26.encode_framed().unwrap();
    let err = mp.admit_raw_tx(&view, &raw26, None, now).unwrap_err();
    assert!(
        matches!(err, MempoolError::PackageLimitExceeded(_)),
        "expected PackageLimitExceeded, got {err:?}"
    );
    assert_eq!(mp.len(), MAX_ANCESTOR_COUNT);
}

#[test]
fn mining_template_orders_parent_before_higher_fee_child_and_validates() {
    let mut view = TestView::new(20);
    let alice = kp(3);
    let bob = kp(4);
    let miner = kp(99);
    let (root_op, root_rec) = view.seed(0xBB, alice.owner(), 1_000_000, 10);
    let mut mp = Mempool::new(MempoolConfig::desktop(), view.tip().block_id, view.tip().height);
    let now = Instant::now();
    let prospective_h = view.tip().height + 1;

    // Parent has low fee (100); child has much higher fee (50_000); grandchild has 500.
    let tx1 = build_signed_tx(
        view.manifest().chain_id,
        vec![(root_op, &alice, &root_rec)],
        vec![
            TxOutput { amount: 100_000, owner: bob.owner() },
            TxOutput { amount: 899_900, owner: alice.owner() },
        ],
        100,
        0,
    );
    let tid1 = txid_of(&tx1);
    mp.admit_raw_tx(&view, &tx1.encode_framed().unwrap(), None, now).unwrap();

    let op1 = OutPoint { txid: tid1, output_index: 1 };
    let rec1 = UtxoRecord {
        amount: 899_900,
        owner: alice.owner(),
        created_height: prospective_h,
        is_coinbase: false,
    };
    let tx2 = build_signed_tx(
        view.manifest().chain_id,
        vec![(op1, &alice, &rec1)],
        vec![
            TxOutput { amount: 100_000, owner: bob.owner() },
            TxOutput { amount: 749_900, owner: alice.owner() },
        ],
        50_000,
        0,
    );
    let tid2 = txid_of(&tx2);
    mp.admit_raw_tx(&view, &tx2.encode_framed().unwrap(), None, now).unwrap();

    let op2 = OutPoint { txid: tid2, output_index: 1 };
    let rec2 = UtxoRecord {
        amount: 749_900,
        owner: alice.owner(),
        created_height: prospective_h,
        is_coinbase: false,
    };
    let tx3 = build_signed_tx(
        view.manifest().chain_id,
        vec![(op2, &alice, &rec2)],
        vec![TxOutput { amount: 749_400, owner: bob.owner() }],
        500,
        0,
    );
    let tid3 = txid_of(&tx3);
    mp.admit_raw_tx(&view, &tx3.encode_framed().unwrap(), None, now).unwrap();

    // Verify owner_mempool_delta hides root_op & op1, exposes op2 only for Alice.
    let (spent_alice, unconf_alice) = mp.owner_mempool_delta(&alice.owner(), prospective_h);
    assert!(spent_alice.contains(&root_op));
    assert!(spent_alice.contains(&op1));
    assert!(spent_alice.contains(&op2));
    assert!(unconf_alice.is_empty());

    let (_spent_bob, unconf_bob) = mp.owner_mempool_delta(&bob.owner(), prospective_h);
    assert_eq!(unconf_bob.len(), 3);

    // Build template and assert strict topological ordering [tx1, tx2, tx3].
    let (tpl, report) = mp.build_mining_template_with_report(
        &view,
        &view.recent_timestamps().unwrap(),
        miner.owner(),
        1,
        view.tip().timestamp + 120,
    );
    assert_eq!(report.normal_txs_used, 3);
    let tpl_tids: Vec<Hash384> = tpl.transactions.iter().skip(1).map(txid_of).collect();
    assert_eq!(tpl_tids, vec![tid1, tid2, tid3]);

    // Replay every transaction sequentially against TestView (same as BlockUtxoOverlay consensus).
    let mut replay = TestView::new(20);
    replay.seed(0xBB, alice.owner(), 1_000_000, 10);
    for tx in tpl.transactions.iter().skip(1) {
        replay.apply_tx(tx, prospective_h);
    }
    assert_eq!(replay.utxos.len(), 3);

    // Snapshot & reload preserves topological chaining.
    let tmp = std::env::temp_dir().join(format!("upow-mpv2-snap-{}.bin", std::process::id()));
    let saved = mp.save_snapshot(&tmp).unwrap();
    assert_eq!(saved, 3);
    let mut mp2 = Mempool::new(MempoolConfig::desktop(), view.tip().block_id, view.tip().height);
    let (loaded, dropped) = mp2.load_and_revalidate(&tmp, &view, now);
    let _ = std::fs::remove_file(&tmp);
    assert_eq!((loaded, dropped), (3, 0));
    assert_eq!(mp2.len(), 3);
}

#[test]
fn strict_fee_bump_rbf_enforces_recipient_bump_and_no_children() {
    let mut view = TestView::new(30);
    let alice = kp(5);
    let bob = kp(6);
    let mallory = kp(7);
    let (root_op, root_rec) = view.seed(0xCC, alice.owner(), 1_000_000, 15);
    let mut mp = Mempool::new(MempoolConfig::desktop(), view.tip().block_id, view.tip().height);
    let now = Instant::now();
    let prospective_h = view.tip().height + 1;

    // Original tx: 100_000 to Bob, 899_000 change to Alice, 1_000 fee.
    let tx_orig = build_signed_tx(
        view.manifest().chain_id,
        vec![(root_op, &alice, &root_rec)],
        vec![
            TxOutput { amount: 100_000, owner: bob.owner() },
            TxOutput { amount: 899_000, owner: alice.owner() },
        ],
        1_000,
        0,
    );
    let tid_orig = txid_of(&tx_orig);
    mp.admit_raw_tx(&view, &tx_orig.encode_framed().unwrap(), None, now).unwrap();

    // 1. Recipient redirection rejected.
    let tx_redirect = build_signed_tx(
        view.manifest().chain_id,
        vec![(root_op, &alice, &root_rec)],
        vec![
            TxOutput { amount: 100_000, owner: mallory.owner() },
            TxOutput { amount: 898_000, owner: alice.owner() },
        ],
        2_000,
        0,
    );
    assert!(matches!(
        mp.admit_raw_tx(&view, &tx_redirect.encode_framed().unwrap(), None, now),
        Err(MempoolError::ConflictNoRbf { .. })
    ));

    // 2. Recipient reduction rejected.
    let tx_reduce = build_signed_tx(
        view.manifest().chain_id,
        vec![(root_op, &alice, &root_rec)],
        vec![
            TxOutput { amount: 90_000, owner: bob.owner() },
            TxOutput { amount: 908_000, owner: alice.owner() },
        ],
        2_000,
        0,
    );
    assert!(matches!(
        mp.admit_raw_tx(&view, &tx_reduce.encode_framed().unwrap(), None, now),
        Err(MempoolError::ConflictNoRbf { .. })
    ));

    // 3. Insufficient fee bump (+10% < +20%) rejected.
    let tx_small_bump = build_signed_tx(
        view.manifest().chain_id,
        vec![(root_op, &alice, &root_rec)],
        vec![
            TxOutput { amount: 100_000, owner: bob.owner() },
            TxOutput { amount: 898_900, owner: alice.owner() },
        ],
        1_100,
        0,
    );
    assert!(matches!(
        mp.admit_raw_tx(&view, &tx_small_bump.encode_framed().unwrap(), None, now),
        Err(MempoolError::ConflictNoRbf { .. })
    ));

    // 4. Valid +25% fee bump preserving Bob succeeds and replaces tx_orig.
    let tx_bump = build_signed_tx(
        view.manifest().chain_id,
        vec![(root_op, &alice, &root_rec)],
        vec![
            TxOutput { amount: 100_000, owner: bob.owner() },
            TxOutput { amount: 898_750, owner: alice.owner() },
        ],
        1_250,
        0,
    );
    let tid_bump = txid_of(&tx_bump);
    let receipt = mp
        .admit_raw_tx(&view, &tx_bump.encode_framed().unwrap(), None, now)
        .expect("valid +25% RBF preserving recipient must succeed");
    assert_eq!(receipt.evicted_txids, vec![tid_orig.to_hex()]);
    assert!(!mp.contains_txid(&tid_orig));
    assert!(mp.contains_txid(&tid_bump));

    // 5. Once a child spends tx_bump's change, replacing tx_bump must be rejected.
    let ch_op = OutPoint { txid: tid_bump, output_index: 1 };
    let ch_rec = UtxoRecord {
        amount: 898_750,
        owner: alice.owner(),
        created_height: prospective_h,
        is_coinbase: false,
    };
    let child = build_signed_tx(
        view.manifest().chain_id,
        vec![(ch_op, &alice, &ch_rec)],
        vec![TxOutput { amount: 897_750, owner: bob.owner() }],
        1_000,
        0,
    );
    mp.admit_raw_tx(&view, &child.encode_framed().unwrap(), None, now).unwrap();

    let tx_bump2 = build_signed_tx(
        view.manifest().chain_id,
        vec![(root_op, &alice, &root_rec)],
        vec![
            TxOutput { amount: 100_000, owner: bob.owner() },
            TxOutput { amount: 898_000, owner: alice.owner() },
        ],
        2_000,
        0,
    );
    assert!(matches!(
        mp.admit_raw_tx(&view, &tx_bump2.encode_framed().unwrap(), None, now),
        Err(MempoolError::ConflictNoRbf { .. })
    ));
}

#[test]
fn new_tip_reconciles_mined_parent_vs_shifted_height_child() {
    let alice = kp(8);
    let bob = kp(9);
    let now = Instant::now();

    // Case A: Parent mined in block H+1 (without child) -> child stays valid!
    let mut view_a = TestView::new(40);
    let (root_a, rec_a) = view_a.seed(0xDD, alice.owner(), 500_000, 10);
    let mut mp_a = Mempool::new(MempoolConfig::desktop(), view_a.tip().block_id, view_a.tip().height);
    let tx1_a = build_signed_tx(
        view_a.manifest().chain_id,
        vec![(root_a, &alice, &rec_a)],
        vec![
            TxOutput { amount: 100_000, owner: bob.owner() },
            TxOutput { amount: 399_000, owner: alice.owner() },
        ],
        1_000,
        0,
    );
    let tid1_a = txid_of(&tx1_a);
    mp_a.admit_raw_tx(&view_a, &tx1_a.encode_framed().unwrap(), None, now).unwrap();

    let op1_a = OutPoint { txid: tid1_a, output_index: 1 };
    let rec1_a = UtxoRecord {
        amount: 399_000,
        owner: alice.owner(),
        created_height: 41,
        is_coinbase: false,
    };
    let tx2_a = build_signed_tx(
        view_a.manifest().chain_id,
        vec![(op1_a, &alice, &rec1_a)],
        vec![TxOutput { amount: 398_000, owner: bob.owner() }],
        1_000,
        0,
    );
    let tid2_a = txid_of(&tx2_a);
    mp_a.admit_raw_tx(&view_a, &tx2_a.encode_framed().unwrap(), None, now).unwrap();

    view_a.apply_tx(&tx1_a, 41);
    view_a.advance_tip(41);
    let stats_a = mp_a.on_new_tip_committed(&view_a, &[], now);
    assert_eq!(stats_a.removed_confirmed_or_invalid, 1);
    assert!(!mp_a.contains_txid(&tid1_a));
    assert!(mp_a.contains_txid(&tid2_a));

    // Case B: Empty block H+1 (parent NOT mined) -> parent stays valid, child evicted cleanly!
    let mut view_b = TestView::new(40);
    let (root_b, rec_b) = view_b.seed(0xEE, alice.owner(), 500_000, 10);
    let mut mp_b = Mempool::new(MempoolConfig::desktop(), view_b.tip().block_id, view_b.tip().height);
    let tx1_b = build_signed_tx(
        view_b.manifest().chain_id,
        vec![(root_b, &alice, &rec_b)],
        vec![
            TxOutput { amount: 100_000, owner: bob.owner() },
            TxOutput { amount: 399_000, owner: alice.owner() },
        ],
        1_000,
        0,
    );
    let tid1_b = txid_of(&tx1_b);
    mp_b.admit_raw_tx(&view_b, &tx1_b.encode_framed().unwrap(), None, now).unwrap();

    let op1_b = OutPoint { txid: tid1_b, output_index: 1 };
    let rec1_b = UtxoRecord {
        amount: 399_000,
        owner: alice.owner(),
        created_height: 41,
        is_coinbase: false,
    };
    let tx2_b = build_signed_tx(
        view_b.manifest().chain_id,
        vec![(op1_b, &alice, &rec1_b)],
        vec![TxOutput { amount: 398_000, owner: bob.owner() }],
        1_000,
        0,
    );
    let tid2_b = txid_of(&tx2_b);
    mp_b.admit_raw_tx(&view_b, &tx2_b.encode_framed().unwrap(), None, now).unwrap();

    view_b.advance_tip(41);
    let stats_b = mp_b.on_new_tip_committed(&view_b, &[], now);
    assert_eq!(stats_b.removed_confirmed_or_invalid, 1);
    assert!(mp_b.contains_txid(&tid1_b));
    assert!(!mp_b.contains_txid(&tid2_b));
    let ev = mp_b.last_event_for(&tid2_b).expect("child eviction event expected");
    assert_eq!(ev.event, "evicted");
    assert_eq!(ev.reason, "unconfirmed_parent_height_shifted");
}

#[test]
fn cpfp_high_fee_child_pulls_low_fee_parent_ahead_of_medium_tx() {
    let mut view = TestView::new(50);
    let alice = kp(10);
    let bob = kp(11);
    let carol = kp(12);
    let miner = kp(98);
    let (root_a, rec_a) = view.seed(0xF1, alice.owner(), 1_000_000, 10);
    let (root_c, rec_c) = view.seed(0xF2, carol.owner(), 1_000_000, 10);
    let mut mp = Mempool::new(MempoolConfig::desktop(), view.tip().block_id, view.tip().height);
    let now = Instant::now();
    let prospective_h = view.tip().height + 1;

    // Low-fee parent (fee 100)
    let tx_parent = build_signed_tx(
        view.manifest().chain_id,
        vec![(root_a, &alice, &rec_a)],
        vec![
            TxOutput { amount: 100_000, owner: bob.owner() },
            TxOutput { amount: 899_900, owner: alice.owner() },
        ],
        100,
        0,
    );
    let tid_parent = txid_of(&tx_parent);
    mp.admit_raw_tx(&view, &tx_parent.encode_framed().unwrap(), None, now).unwrap();

    // High-fee CPFP child (fee 50_000 -> package fee = 50_100 over 2 txs ≈ 25_050/tx!)
    let op_p = OutPoint { txid: tid_parent, output_index: 1 };
    let rec_p = UtxoRecord {
        amount: 899_900,
        owner: alice.owner(),
        created_height: prospective_h,
        is_coinbase: false,
    };
    let tx_child = build_signed_tx(
        view.manifest().chain_id,
        vec![(op_p, &alice, &rec_p)],
        vec![TxOutput { amount: 849_900, owner: bob.owner() }],
        50_000,
        0,
    );
    let tid_child = txid_of(&tx_child);
    mp.admit_raw_tx(&view, &tx_child.encode_framed().unwrap(), None, now).unwrap();

    // Independent medium-fee tx (fee 2_000 — higher than parent alone, much lower than CPFP package!)
    let tx_med = build_signed_tx(
        view.manifest().chain_id,
        vec![(root_c, &carol, &rec_c)],
        vec![TxOutput { amount: 998_000, owner: bob.owner() }],
        2_000,
        0,
    );
    let tid_med = txid_of(&tx_med);
    mp.admit_raw_tx(&view, &tx_med.encode_framed().unwrap(), None, now).unwrap();

    let (tpl, report) = mp.build_mining_template_with_report(
        &view,
        &view.recent_timestamps().unwrap(),
        miner.owner(),
        1,
        view.tip().timestamp + 120,
    );
    assert_eq!(report.normal_txs_used, 3);
    let order: Vec<Hash384> = tpl.transactions.iter().skip(1).map(txid_of).collect();
    assert_eq!(order, vec![tid_parent, tid_child, tid_med]);

    // Replay all 3 sequentially to confirm consensus validity.
    let mut replay = TestView::new(50);
    replay.seed(0xF1, alice.owner(), 1_000_000, 10);
    replay.seed(0xF2, carol.owner(), 1_000_000, 10);
    for tx in tpl.transactions.iter().skip(1) {
        replay.apply_tx(tx, prospective_h);
    }
}

#[test]
fn fee_tiers_scale_cleanly_under_congestion_without_outlier_skew() {
    let mut view = TestView::new(60);
    let sender = kp(13);
    let recip = kp(14);
    let now = Instant::now();

    // Tight config (max_tx_count = 6) so 5 txs triggers >= 80% occupancy congestion path.
    let mut cfg = MempoolConfig::low_mem_1gib();
    cfg.max_tx_count = 6;
    assert_eq!(cfg.ttl.as_secs(), upow_mempool::DEFAULT_MEMPOOL_TTL_SECS);
    let mut mp = Mempool::new(cfg, view.tip().block_id, view.tip().height);

    // Empty mempool -> consensus minimum across all 3 tiers.
    let empty_est = mp.estimate_fee_tiers(4096);
    assert_eq!(empty_est.economy_uni, empty_est.min_consensus_uni);
    assert_eq!(empty_est.normal_uni, empty_est.min_consensus_uni);
    assert_eq!(empty_est.priority_uni, empty_est.min_consensus_uni);

    // Admit 4 normal txs (fee 100) + 1 extreme outlier tx (fee 500_000).
    for (i, fee) in [100u64, 100, 100, 100, 500_000].into_iter().enumerate() {
        let (op, rec) = view.seed(0x60 + i as u8, sender.owner(), 1_000_000, 10);
        let tx = build_signed_tx(
            view.manifest().chain_id,
            vec![(op, &sender, &rec)],
            vec![TxOutput { amount: 1_000_000 - fee, owner: recip.owner() }],
            fee,
            0,
        );
        mp.admit_raw_tx(&view, &tx.encode_framed().unwrap(), None, now).unwrap();
    }

    let est = mp.estimate_fee_tiers(4096);
    assert!(est.occupancy_pct >= 80);
    assert!(est.min_consensus_uni <= est.economy_uni);
    assert!(est.economy_uni <= est.normal_uni);
    assert!(est.normal_uni <= est.priority_uni);
    // Single 500_000 outlier must NOT dominate the 25th-percentile priority estimate!
    assert!(est.priority_uni < 50_000, "outlier skewed priority tier: {}", est.priority_uni);
}

#[test]
fn o03_mempool_72h_ttl_persists_across_restart_and_cascades_descendants() {
    let mut view = TestView::new(10);
    let alice = kp(1);
    let bob = kp(2);
    let (op, rec) = view.seed(0xE1, alice.owner(), 50_000_000, 5);
    let cfg = MempoolConfig::desktop(); // 72h = 259,200s
    let mut mp_live = Mempool::new(cfg.clone(), view.tip().block_id, view.tip().height);

    let t0 = Instant::now();
    let t0_ms: u64 = 1_800_000_000_000;
    let parent_tx = build_signed_tx(
        view.manifest().chain_id,
        vec![(op, &alice, &rec)],
        vec![
            TxOutput { amount: 1_000_000, owner: bob.owner() },
            TxOutput { amount: 48_999_000, owner: alice.owner() },
        ],
        1_000,
        0,
    );
    let parent_tid = txid_of(&parent_tx);
    mp_live
        .admit_raw_tx(&view, &parent_tx.encode_framed().unwrap(), None, t0)
        .unwrap();
    let child_op = OutPoint { txid: parent_tid, output_index: 1 };
    let child_rec = UtxoRecord {
        amount: 48_999_000,
        owner: alice.owner(),
        created_height: 11,
        is_coinbase: false,
    };
    let child_tx = build_signed_tx(
        view.manifest().chain_id,
        vec![(child_op, &alice, &child_rec)],
        vec![TxOutput { amount: 48_998_000, owner: bob.owner() }],
        1_000,
        0,
    );
    mp_live
        .admit_raw_tx(&view, &child_tx.encode_framed().unwrap(), None, t0)
        .unwrap();

    // Save at t = 259,199s (1s left before 72h expiry).
    let snap_path = std::env::temp_dir().join(format!("upow-o03-mempool-{}.bin", std::process::id()));
    let _ = std::fs::remove_file(&snap_path);
    let t_save = t0 + std::time::Duration::from_secs(259_199);
    let t_save_ms = t0_ms + 259_199_000;
    assert_eq!(mp_live.save_snapshot_at(&snap_path, t_save, t_save_ms).unwrap(), 2);

    // Reload at t = 259,199s into a brand-new pool instance.
    let mut mp_restarted = Mempool::new(cfg.clone(), view.tip().block_id, view.tip().height);
    let (adm, rej) = mp_restarted.load_and_revalidate_at(&snap_path, &view, t_save, t_save_ms);
    assert_eq!((adm, rej), (2, 0));

    // At t = 259,200s BOTH uninterrupted and restarted pools MUST expire parent + child!
    let t_exp = t0 + std::time::Duration::from_secs(259_200);
    assert_eq!(mp_live.evict_expired(t_exp), 2);
    assert_eq!(mp_restarted.evict_expired(t_exp), 2);
    assert_eq!(mp_live.len(), 0);
    assert_eq!(mp_restarted.len(), 0);

    // Reload after >72h shutdown MUST immediately reject expired entries.
    let mut mp_late = Mempool::new(cfg, view.tip().block_id, view.tip().height);
    let (adm2, rej2) = mp_late.load_and_revalidate_at(&snap_path, &view, t_exp, t0_ms + 260_000_000);
    assert_eq!((adm2, rej2), (0, 2));
    let _ = std::fs::remove_file(&snap_path);
}

#[test]
fn o04_fee_tiers_match_non_promissory_wording_and_multi_payout_caps() {
    let view = TestView::new(10);
    let mp = Mempool::new(MempoolConfig::desktop(), view.tip().block_id, view.tip().height);
    let est = mp.estimate_fee_tiers_with_payouts(4_129, 4);
    assert_eq!(est.min_consensus_uni, 2);
    assert_eq!(est.economy_uni, 2);
    assert!(!est.note.to_lowercase().contains("enters the very next block"));
}

#[test]
fn pool_template_exact_fee_burn_and_coinbase_spend_boundary() {
    use upow_primitives::{validate_block_structure, TxBody};
    let mut view = TestView::new(10);
    let (source, recipient, miner) = (kp(1), kp(2), kp(3));
    let mut mp = Mempool::new(MempoolConfig::desktop(), view.tip().block_id, view.tip().height);
    let h = view.tip.height + 1;
    let subsidy = upow_consensus::block_subsidy(h);
    let ts = view.tip.timestamp + 120;
    let job = |mp: &Mempool, view: &TestView| {
        mp.build_pool_template(view, &view.timestamps, 2, 1, ts, |reward| {
            vec![TxOutput { owner: miner.owner(), amount: reward - 1 },
                 TxOutput { owner: recipient.owner(), amount: 1 }]
        }).expect("valid two-owner template")
    };
    let before = job(&mp, &view);
    let (op, rec) = view.seed(0x51, source.owner(), 100_099_999_997, 4);
    let spend = build_signed_tx(
        view.manifest.chain_id, vec![(op, &source, &rec)],
        vec![TxOutput { owner: recipient.owner(), amount: 12_200_000_000 },
             TxOutput { owner: source.owner(), amount: 87_899_999_996 }], 1, 0);
    mp.admit_raw_tx(&view, &spend.encode_framed().unwrap(), None, Instant::now()).unwrap();
    let after = job(&mp, &view);
    assert_eq!(before.transactions.len(), 1);
    assert_eq!(after.transactions.len(), 2);
    assert_eq!(after.transactions[1], spend);
    assert_ne!(before.header.tx_root, after.header.tx_root);
    validate_block_structure(&after).unwrap();
    let TxBody::Coinbase(cb) = &after.transactions[0].body else { panic!("coinbase missing") };
    assert_eq!(cb.claimed_subsidy, subsidy);
    assert_eq!(cb.claimed_fee, 1);
    assert_eq!(cb.outputs[0].amount, subsidy);
    assert_eq!(cb.outputs[1].amount, 1);
    assert_eq!(cb.outputs.iter().map(|v| v.amount).sum::<u64>(), subsidy + 1);
    assert!(mp.build_pool_template(&view, &view.timestamps, 1, 2, ts, |amount|
        vec![TxOutput { owner: miner.owner(), amount: amount - 1 }]).is_none());
    assert!(mp.build_pool_template(&view, &view.timestamps, 257, 2, ts, |_| unreachable!()).is_none());

    // A distinct burn reduces supply. Only the explicit fees enter the reward.
    let (op, rec) = view.seed(0x52, source.owner(), 10_002, 5);
    let burn = build_signed_tx(view.manifest.chain_id, vec![(op, &source, &rec)], vec![], 2, 10_000);
    mp.admit_raw_tx(&view, &burn.encode_framed().unwrap(), None, Instant::now()).unwrap();
    let with_burn = job(&mp, &view);
    let TxBody::Coinbase(with_burn_cb) = &with_burn.transactions[0].body else { panic!("coinbase missing") };
    assert_eq!(with_burn_cb.claimed_fee, 3);
    assert_eq!(with_burn_cb.outputs.iter().map(|v| v.amount).sum::<u64>(), subsidy + 3);

    // Insert the actual template's output in a synthetic canonical view. This
    // exercises consensus validation without simulating 100 blocks of PoW.
    let out = OutPoint { txid: txid_of(&after.transactions[0]), output_index: 0 };
    let coin = UtxoRecord { amount: cb.outputs[0].amount, owner: miner.owner(),
                            created_height: h, is_coinbase: true };
    view.utxos.insert(out, coin.clone());
    let reward_spend = build_signed_tx(view.manifest.chain_id, vec![(out, &miner, &coin)],
        vec![TxOutput { owner: recipient.owner(), amount: coin.amount - 10 }], 10, 0);
    for delta in [99, 100, 101, 99] {
        view.advance_tip(h + delta - 1);
        let result = validate_normal_tx_against_view(&view, &reward_spend, h + delta);
        if delta < 100 {
            assert!(matches!(result, Err(ConsensusError::ImmatureCoinbase { .. })));
        } else {
            result.unwrap();
        }
    }
    view.utxos.remove(&out);
    assert!(validate_normal_tx_against_view(&view, &reward_spend, h + 101).is_err());
}
