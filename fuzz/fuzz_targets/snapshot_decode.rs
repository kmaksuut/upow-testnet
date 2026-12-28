#![no_main]
use libfuzzer_sys::fuzz_target;
use upow_consensus::ChainManifest;
use upow_storage::{import_local_snapshot, SnapshotImportLimits, StorageProfile};

fuzz_target!(|data: &[u8]| {
    let tmp = std::env::temp_dir().join(format!("upow_fuzz_snap_{}", std::process::id()));
    let snap = tmp.with_extension("upowsnap");
    let db = tmp.with_extension("db");
    let _ = std::fs::remove_file(&db);
    if std::fs::write(&snap, data).is_ok() {
        let _ = import_local_snapshot(
            &db,
            &snap,
            &ChainManifest::devnet_08_a(),
            StorageProfile::LowMem1GiB,
            SnapshotImportLimits {
                max_file_bytes: 1_048_576,
                max_utxo_count: 1_000,
            },
            false,
        );
    }
    let _ = std::fs::remove_file(&snap);
    let _ = std::fs::remove_file(&db);
});
