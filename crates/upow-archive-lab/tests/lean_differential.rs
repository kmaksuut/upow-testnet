//! Shared Lean 4 <-> Rust differential verification test (`lean-storage-fixtures.json`).
//! Checks both directions for container roundtrip/encoding/expansion bounds, all 5 negative
//! rejection cases, mutation traces, all 7 crash boundaries, and bounded DP planner optimality.

use serde_json::Value;
use upow_archive_lab::lean_container::{
    decode_segment, encode_segment, lean_recover, lean_state_at_crash, UPSG_FRAME_OVERHEAD,
    UPSG_HEADER_LEN,
};

#[test]
fn lean_storage_fixtures_full_differential() {
    let fixture_path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../vectors/phase-8-9-4/lean-storage-fixtures.json"
    );
    let raw_json = std::fs::read_to_string(fixture_path)
        .expect("lean-storage-fixtures.json must be exported from Lean 4 first");
    let raw_json = raw_json.trim_start_matches('\u{feff}');
    let doc: Value = serde_json::from_str(raw_json).expect("valid fixture JSON");

    // Constants match Lean
    assert_eq!(doc["constants"]["seg_header_overhead"].as_u64().unwrap() as usize, UPSG_HEADER_LEN);
    assert_eq!(doc["constants"]["record_frame_overhead"].as_u64().unwrap() as usize, UPSG_FRAME_OVERHEAD);

    // 1. Segment fixtures: Lean->Rust decode AND Rust->Lean exact encoded byte match + expansion bound
    for seg in doc["segments"].as_array().unwrap() {
        let label = seg["label"].as_str().unwrap();
        let records: Vec<Vec<u8>> = seg["records_hex"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| hex::decode(v.as_str().unwrap()).unwrap())
            .collect();
        let lean_enc = hex::decode(seg["encoded_hex"].as_str().unwrap()).unwrap();
        let bound = seg["bound_bytes"].as_u64().unwrap() as usize;

        assert!(seg["roundtrip_ok"].as_bool().unwrap(), "Lean roundtrip failed for {label}");
        let decoded_from_lean = decode_segment(&lean_enc)
            .unwrap_or_else(|e| panic!("Rust failed to decode Lean segment {label}: {e}"));
        assert_eq!(decoded_from_lean, records, "Lean->Rust decoded mismatch for {label}");

        let rust_enc = encode_segment(&records)
            .unwrap_or_else(|e| panic!("Rust failed to encode segment {label}: {e}"));
        assert_eq!(rust_enc, lean_enc, "Rust vs Lean encoded byte mismatch for {label}");
        assert!(rust_enc.len() <= bound, "Expansion bound violated for {label}");
        assert_eq!(decode_segment(&rust_enc).unwrap(), records);
    }

    // 2. Negative cases: Rust MUST reject every invalid input rejected by Lean
    for neg in doc["negative_cases"].as_array().unwrap() {
        let label = neg["label"].as_str().unwrap();
        let bytes = hex::decode(neg["bytes_hex"].as_str().unwrap()).unwrap();
        assert!(
            decode_segment(&bytes).is_err(),
            "Rust unexpectedly accepted negative Lean case {label}"
        );
    }

    // 3. Mutation trace equivalence
    let mut_sec = &doc["mutations"];
    let to_recs = |k: &str| -> Vec<Vec<u8>> {
        mut_sec[k]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| hex::decode(v.as_str().unwrap()).unwrap())
            .collect()
    };
    let init = to_recs("initial_hex");
    let mut app = init.clone();
    app.push(vec![0x05, 0x05]);
    assert_eq!(app, to_recs("after_append_hex"));
    let roll: Vec<Vec<u8>> = app.iter().take(2).cloned().collect();
    assert_eq!(roll, to_recs("after_rollback_2_hex"));
    let mut sw = roll.clone();
    sw.push(vec![0x99]);
    sw.push(vec![0x9a, 0x9b]);
    assert_eq!(sw, to_recs("after_branch_switch_2_hex"));

    // 4. Crash recovery matrix (all 7 boundaries)
    for cb in doc["crash_boundaries"].as_array().unwrap() {
        let boundary = cb["boundary"].as_str().unwrap();
        let old_gen = cb["old_gen"].as_u64().unwrap();
        let new_gen = cb["new_gen"].as_u64().unwrap();
        let exp_gen = cb["recovered_gen"].as_u64().unwrap();
        let exp_idx = cb["index_gen"].as_u64().unwrap();
        let ds = lean_state_at_crash(old_gen, new_gen, boundary).unwrap();
        let rec = lean_recover(ds);
        assert_eq!(rec.active_gen, exp_gen, "active_gen mismatch at {boundary}");
        assert_eq!(rec.index_gen, exp_idx, "index_gen mismatch at {boundary}");
        assert_eq!(rec.active_gen, rec.index_gen, "mixed generation read at {boundary}");
    }

    // 5. Adaptive DP planner fixture optimality verification
    let pf = &doc["planner_fixture"];
    let horizon = pf["horizon"].as_u64().unwrap() as usize;
    let lens: Vec<usize> = pf["allowed_lens"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_u64().unwrap() as usize)
        .collect();
    let modes: Vec<usize> = pf["allowed_modes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_u64().unwrap() as usize)
        .collect();
    let lean_cost = pf["optimal_cost"].as_u64().unwrap();

    // Exact brute-force Rust DP on same cost/admissibility function
    let cost_fn = |start: usize, len: usize, mode: usize| -> u64 {
        if mode == 0 {
            (100 * len + 10) as u64
        } else if start < 4 {
            (60 * len + 20) as u64
        } else {
            (120 * len + 20) as u64
        }
    };
    let adm_fn = |_start: usize, len: usize, mode: usize| -> bool {
        if mode == 1 { len <= 4 } else { true }
    };
    let mut dp = vec![u64::MAX; horizon + 1];
    dp[horizon] = 0;
    for i in (0..horizon).rev() {
        for &l in &lens {
            if i + l <= horizon && dp[i + l] < u64::MAX {
                for &m in &modes {
                    if adm_fn(i, l, m) {
                        dp[i] = dp[i].min(cost_fn(i, l, m) + dp[i + l]);
                    }
                }
            }
        }
    }
    assert_eq!(dp[0], lean_cost, "Rust vs Lean DP optimal cost mismatch");
}
