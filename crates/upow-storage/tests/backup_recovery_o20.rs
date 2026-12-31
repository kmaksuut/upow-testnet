//! O20 backup publication recovery & K06 inspection tests.

use std::path::Path;
use upow_storage::{inspect_backup_dir, BackupDirStatus};

#[test]
fn o20_inspect_backup_dir_detects_partial_and_preserves_files() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(inspect_backup_dir(dir.path()), BackupDirStatus::Empty);

    // Simulate interrupted publication: backup.db renamed without manifest or completion marker.
    let db = dir.path().join("backup.db");
    std::fs::write(&db, b"partial-db-bytes").unwrap();
    match inspect_backup_dir(dir.path()) {
        BackupDirStatus::IncompletePreserved { reason } => {
            assert!(reason.contains("backup.manifest.json"));
        }
        other => panic!("expected IncompletePreserved, got {other:?}"),
    }
    assert_eq!(std::fs::read(&db).unwrap(), b"partial-db-bytes", "incomplete file must be preserved");

    // DB + manifest without completion marker is still IncompletePreserved.
    let mf = dir.path().join("backup.manifest.json");
    std::fs::write(&mf, b"{}").unwrap();
    assert!(matches!(
        inspect_backup_dir(dir.path()),
        BackupDirStatus::IncompletePreserved { .. }
    ));

    // Only when completion marker is present is the pair Complete.
    let done = dir.path().join("backup.complete.json");
    std::fs::write(&done, b"{}").unwrap();
    assert_eq!(inspect_backup_dir(dir.path()), BackupDirStatus::Complete);

    // Orphan completion marker without DB/manifest is rejected.
    let dir2 = tempfile::tempdir().unwrap();
    std::fs::write(Path::new(dir2.path()).join("backup.complete.json"), b"{}").unwrap();
    assert!(matches!(
        inspect_backup_dir(dir2.path()),
        BackupDirStatus::IncompletePreserved { .. }
    ));
}
