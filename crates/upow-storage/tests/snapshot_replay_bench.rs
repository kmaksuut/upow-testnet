//! Read-only full-chain snapshot replay verifier (real 128 MiB Argon2d + DAA-03-6H + signatures + UTXOs).
//! Runs only when `UPOW_SNAPSHOT_DB` points to a consistent SQLite Backup API snapshot.

use std::time::Instant;

use rusqlite::{Connection, OpenFlags};
use upow_consensus::RefChainState;
use upow_pow::ConsensusPowScratch;
use upow_primitives::{Block, Hash384};

/// Explicit CI/operator replay verification job that FAILS/reports BLOCKED when
/// `UPOW_REQUIRE_SNAPSHOT_DB=1` and no authorized SQLite snapshot is supplied (K06).
#[test]
fn replay_live_snapshot_strict_job() {
    if std::env::var("UPOW_REQUIRE_SNAPSHOT_DB").ok().as_deref() != Some("1") {
        return;
    }
    let db_path = std::env::var("UPOW_SNAPSHOT_DB").unwrap_or_default();
    if db_path.trim().is_empty() || !std::path::Path::new(&db_path).is_file() {
        panic!("BLOCKED: UPOW_REQUIRE_SNAPSHOT_DB=1 but UPOW_SNAPSHOT_DB is missing or not a file");
    }
    replay_live_snapshot_read_only_if_configured();
}

#[test]
fn replay_live_snapshot_read_only_if_configured() {
    let Ok(db_path) = std::env::var("UPOW_SNAPSHOT_DB") else {
        eprintln!("SKIP: set UPOW_SNAPSHOT_DB to run read-only snapshot replay");
        return;
    };
    let conn = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("open snapshot read-only");
    let expected_tip_h: u64 = conn
        .query_row("SELECT active_height FROM meta WHERE id=1", [], |r| r.get::<_, i64>(0))
        .expect("read active_height") as u64;
    let expected_tip_id_vec: Vec<u8> = conn
        .query_row("SELECT active_tip_id FROM meta WHERE id=1", [], |r| r.get(0))
        .expect("read active_tip_id");
    let expected_tip_id = Hash384(expected_tip_id_vec.try_into().expect("48-byte tip id"));

    let mut stmt = conn
        .prepare(
            "SELECT a.height, a.block_id, b.raw_block
             FROM active_chain a
             JOIN blocks b USING(block_id)
             WHERE a.height >= 1
             ORDER BY a.height ASC",
        )
        .expect("prepare replay query");

    let mut state = RefChainState::new_pilot_genesis();
    let mut scratch = ConsensusPowScratch::try_new_pilot().expect("128 MiB Argon2d scratch");
    let t0 = Instant::now();
    let mut replayed = 0u64;
    let mut fp_740 = None;
    let mut bid_740 = None;

    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)? as u64,
                r.get::<_, Vec<u8>>(1)?,
                r.get::<_, Vec<u8>>(2)?,
            ))
        })
        .expect("query blocks");

    for row in rows {
        let (h, bid_v, raw) = row.expect("decode row");
        let blk = Block::decode(&raw).expect("canonical Block::decode");
        assert_eq!(blk.header.height, h, "height mismatch at {h}");
        state.apply_block(&blk, &mut scratch).expect("full consensus apply_block");
        assert_eq!(state.tip().block_id.0.as_slice(), bid_v.as_slice(), "block_id mismatch at {h}");
        replayed += 1;
        if h == 740 {
            fp_740 = Some(state.fingerprint().to_hex());
            bid_740 = Some(state.tip().block_id.to_hex());
        }
    }

    let elapsed = t0.elapsed();
    let tip_fp = state.fingerprint().to_hex();
    assert_eq!(replayed, expected_tip_h);
    assert_eq!(state.tip().block_id, expected_tip_id);

    if let Some(fp) = fp_740 {
        assert_eq!(
            bid_740.as_deref(),
            Some("b795bed6ae50391961c658595066302230859d1714fc829b547c86e3fe9038972b4f8593907fee127e6ecede85c64f7f"),
            "height 740 block_id mismatch!"
        );
        assert_eq!(
            fp,
            "f35279ff2777a4f038584c3e982b81491726fd7b76e80ca37c104a544013f4c3486023b4de6befca821f68abf42ff04a",
            "height 740 state fingerprint mismatch!"
        );
    }

    let (utxo_cnt_db, utxo_sum_db): (i64, i64) = conn
        .query_row("SELECT count(*), sum(amount) FROM utxo", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .expect("query db utxo totals");
    assert_eq!(state.utxo_count() as i64, utxo_cnt_db);
    assert_eq!(state.circulating() as i64, utxo_sum_db);

    println!(
        "SNAPSHOT_REPLAY_OK height={} replayed={} elapsed_s={:.2} blocks_per_sec={:.2} utxos={} issued_uni={} burned_uni={} tip_fp={}",
        expected_tip_h,
        replayed,
        elapsed.as_secs_f64(),
        (replayed as f64) / elapsed.as_secs_f64().max(0.001),
        state.utxo_count(),
        state.total_minted(),
        state.total_burned(),
        tip_fp
    );
}
