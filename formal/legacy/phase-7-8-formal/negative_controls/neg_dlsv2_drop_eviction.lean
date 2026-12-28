import UPOW

/-!
# Negative Control (Phase 7.8): Dropping DLS v2 Eviction Violates `|H'| ≤ L`

Isolated test copy demonstrating that without evicting `q = |H*| - L` oldest
records into Cold Lane, adding a single fresh output when `|H| = L` breaks
the Hot Lane capacity bound.
-/

namespace UPOW.Phase78.NegControl

def stepWithoutEviction (hot : Finset Nat) (newOut : Finset Nat) : Finset Nat :=
  hot ∪ newOut

theorem capacity_violated_without_eviction :
    let L := 2
    let hot : Finset Nat := {1, 2}
    let newOut : Finset Nat := {3}
    hot.card ≤ L ∧ L < (stepWithoutEviction hot newOut).card := by
  decide

end UPOW.Phase78.NegControl
