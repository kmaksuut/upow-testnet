//! Injectable durability failpoints for crash-recovery testing across all 10 boundaries.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failpoint {
    AfterBegin,
    AfterSpendDelete,
    AfterOutputInsert,
    AfterCoinbaseInsert,
    AfterUndoWrite,
    AfterTipUpdate,
    BeforeCommit,
    AfterCommitBeforePublish,
    DuringWalCheckpoint,
    DuringMigration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailMode {
    /// Returns `StorageError::FailpointTriggered` cleanly (tests rollback semantics).
    Error,
    /// Terminates the OS process immediately via `std::process::abort()` (tests real crash recovery).
    AbortProcess,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FailpointHook {
    target: Option<(Failpoint, FailMode)>,
}

impl FailpointHook {
    pub fn none() -> Self {
        Self { target: None }
    }

    pub fn armed(point: Failpoint, mode: FailMode) -> Self {
        Self {
            target: Some((point, mode)),
        }
    }

    pub fn check(&self, point: Failpoint) -> Result<(), crate::error::StorageError> {
        if let Some((t, mode)) = self.target {
            if t == point {
                match mode {
                    FailMode::Error => {
                        return Err(crate::error::StorageError::FailpointTriggered(t))
                    }
                    FailMode::AbortProcess => std::process::abort(),
                }
            }
        }
        Ok(())
    }
}
