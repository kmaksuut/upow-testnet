//! Deterministic non-panic fuzz-seed & mutation harness runnable on stable/Windows CI.

use std::path::PathBuf;
use upow_consensus::ChainManifest;
use upow_primitives::{Block, BlockHeader, ByteReader, Transaction, TxBody, TxWitness};
use upow_storage::{inspect_diagnostic_dump_v1, SnapshotImportLimits};

#[test]
fn fuzz_seeds_and_mutations_never_panic() {
    let seed_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("fuzz")
        .join("seeds");
    let mut seeds = Vec::new();
    for sub in ["headers", "txs", "blocks", "snapshots"] {
        let d = seed_dir.join(sub);
        if let Ok(entries) = std::fs::read_dir(&d) {
            for e in entries.flatten() {
                if let Ok(b) = std::fs::read(e.path()) {
                    seeds.push((sub, b));
                }
            }
        }
    }
    assert!(!seeds.is_empty(), "expected fuzz seeds under fuzz/seeds/");

    let tmp_dir = tempfile::Builder::new()
        .prefix("upow-fuzz-seed-")
        .tempdir()
        .unwrap();
    let manifest = ChainManifest::devnet_08_a();
    let limits = SnapshotImportLimits {
        max_file_bytes: 65_536,
        max_utxo_count: 128,
    };

    for (idx, (kind, raw)) in seeds.iter().enumerate() {
        let mut variants = vec![raw.clone()];
        if raw.len() > 2 {
            variants.push(raw[..raw.len() - 1].to_vec());
            variants.push(raw[..raw.len() / 2].to_vec());
        }
        if !raw.is_empty() {
            let mut flip0 = raw.clone();
            flip0[0] ^= 0xff;
            variants.push(flip0);
            let mut flip_mid = raw.clone();
            let mid = flip_mid.len() / 2;
            flip_mid[mid] ^= 0x55;
            variants.push(flip_mid);
        }

        for (vi, v) in variants.iter().enumerate() {
            if let Ok(h) = BlockHeader::decode(v) {
                assert_eq!(h.encode_checked().unwrap().as_slice(), v.as_slice());
            }
            if let Ok(b) = TxBody::decode(v) {
                assert_eq!(b.encode().unwrap().as_slice(), v.as_slice());
            }
            let _ = TxWitness::decode_for(v, false);
            let _ = TxWitness::decode_for(v, true);
            let mut r = ByteReader::new(v);
            if let Ok(tx) = Transaction::decode_from_reader(&mut r) {
                if r.ensure_finished().is_ok() {
                    assert_eq!(tx.encode_framed().unwrap().as_slice(), v.as_slice());
                }
            }
            if let Ok(blk) = Block::decode(v) {
                assert_eq!(blk.encode().unwrap().as_slice(), v.as_slice());
            }
            if *kind == "snapshots" {
                let sp = tmp_dir.path().join(format!("s_{idx}_{vi}.upowsnap"));
                std::fs::write(&sp, v).unwrap();
                let _ = inspect_diagnostic_dump_v1(&sp, &manifest, limits);
            }
        }
    }
}
