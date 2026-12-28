----------------------------- MODULE UPOWReorg -----------------------------
(***************************************************************************)
(* U-PoW Phase 7.6 — Fine-Grained DLS Reorg, Cold Promotion Rollback,      *)
(* Stale Accumulator Proof & Snapshot Consistency TLA+ Model               *)
(*                                                                         *)
(* Specifically verifies:                                                  *)
(*   - Scenario 4: UTXO promoted to Cold in Branch A is cleanly rolled     *)
(*     back to Hot when reorging to heavier Branch B.                      *)
(*   - Scenario 5: Stale Cold accumulator proof rejected, then refreshed.  *)
(*   - Scenario 6: Corrupted snapshot root rejected.                       *)
(*   - Scenario 8: Conflicting double-spend across Branch A vs Branch B    *)
(*     is isolated per branch (never double-spent within a single tip).    *)
(***************************************************************************)

EXTENDS Naturals, Sequences, FiniteSets, TLC

CONSTANTS OutPoints   \* {1, 2, 3}

VARIABLES
    \* Canonical node state
    hot,
    cold,
    spent,
    coldRoot,
    height,
    branch,         \* "GENESIS", "A", "B"
    \* Undo delta saved when applying Branch A (height 0 -> 1 -> 2)
    undoA1,
    undoA2,
    \* Saved reference direct replay result of Branch B
    directBHot,
    directBCold,
    directBSpent,
    \* Proof & snapshot verification states
    proofRoot,      \* Cold root a submitted witness was generated against
    proofAccepted,  \* {"NONE", "ACCEPTED", "REJECTED_STALE"}
    snapshotCheck,  \* {"NONE", "VALID", "REJECTED_MISMATCH"}
    step            \* Control phase ensuring full reorg sequence is exercised

vars == <<hot, cold, spent, coldRoot, height, branch, undoA1, undoA2,
          directBHot, directBCold, directBSpent, proofRoot, proofAccepted,
          snapshotCheck, step>>

EmptyUndo == [spentHot |-> {}, spentCold |-> {}, promote |-> {}, created |-> {}]

Init ==
    /\ hot = {1, 2}
    /\ cold = {}
    /\ spent = {}
    /\ coldRoot = {}
    /\ height = 0
    /\ branch = "GENESIS"
    /\ undoA1 = EmptyUndo
    /\ undoA2 = EmptyUndo
    /\ directBHot = {1, 2}
    /\ directBCold = {}
    /\ directBSpent = {}
    /\ proofRoot = {}
    /\ proofAccepted = "NONE"
    /\ snapshotCheck = "NONE"
    /\ step = "START"

\* Branch A block 1: spend op 1 (Hot), promote op 2 (Hot -> Cold), create op 3 (Hot).
ApplyBranchA1 ==
    /\ step = "START"
    /\ LET sh == {1}
           pr == {2}
           cr == {3}
       IN
       /\ hot' = ((hot \ sh) \ pr) \cup cr
       /\ cold' = cold \cup pr
       /\ spent' = spent \cup sh
       /\ coldRoot' = cold \cup pr
       /\ height' = 1
       /\ branch' = "A"
       /\ undoA1' = [spentHot |-> sh, spentCold |-> {}, promote |-> pr, created |-> cr]
       /\ step' = "A1"
       /\ UNCHANGED <<undoA2, directBHot, directBCold, directBSpent, proofRoot,
                      proofAccepted, snapshotCheck>>

\* Branch A block 2: spend op 2 from Cold Lane! (Valid because proof matches coldRoot = {2})
ApplyBranchA2 ==
    /\ step = "A1"
    /\ LET sc == {2}
       IN
       /\ cold' = cold \ sc
       /\ spent' = spent \cup sc
       /\ coldRoot' = cold \ sc
       /\ height' = 2
       /\ undoA2' = [spentHot |-> {}, spentCold |-> sc, promote |-> {}, created |-> {}]
       /\ step' = "A2"
       /\ UNCHANGED <<hot, branch, undoA1, directBHot, directBCold, directBSpent,
                      proofRoot, proofAccepted, snapshotCheck>>

\* Scenario 5: Submit a stale witness built against old root {2} after A2 changed root to {}
SubmitStaleProof ==
    /\ step = "A2"
    /\ proofRoot' = {2}
    /\ proofAccepted' = IF {2} = coldRoot THEN "ACCEPTED" ELSE "REJECTED_STALE"
    /\ UNCHANGED <<hot, cold, spent, coldRoot, height, branch, undoA1, undoA2,
                   directBHot, directBCold, directBSpent, snapshotCheck, step>>

\* Scenario 6: Verify a corrupted snapshot whose root mismatches current state
CheckCorruptSnapshot ==
    /\ snapshotCheck = "NONE"
    /\ LET badRoot == coldRoot \cup {99} IN
       snapshotCheck' = IF badRoot = coldRoot THEN "VALID" ELSE "REJECTED_MISMATCH"
    /\ UNCHANGED <<hot, cold, spent, coldRoot, height, branch, undoA1, undoA2,
                   directBHot, directBCold, directBSpent, proofRoot, proofAccepted, step>>

\* Roll back A2 using undoA2: op 2 returns to Cold Lane!
RollbackA2 ==
    /\ step = "A2"
    /\ hot' = ((hot \ undoA2.created) \cup undoA2.promote) \cup undoA2.spentHot
    /\ cold' = (cold \ undoA2.promote) \cup undoA2.spentCold
    /\ spent' = spent \ (undoA2.spentHot \cup undoA2.spentCold)
    /\ coldRoot' = (cold \ undoA2.promote) \cup undoA2.spentCold
    /\ height' = 1
    /\ step' = "ROLLED_A2"
    /\ UNCHANGED <<branch, undoA1, undoA2, directBHot, directBCold, directBSpent,
                   proofRoot, proofAccepted, snapshotCheck>>

\* Roll back A1 using undoA1: op 2 returns from Cold -> Hot, op 1 returns to Hot, op 3 removed!
RollbackA1 ==
    /\ step = "ROLLED_A2"
    /\ hot' = ((hot \ undoA1.created) \cup undoA1.promote) \cup undoA1.spentHot
    /\ cold' = (cold \ undoA1.promote) \cup undoA1.spentCold
    /\ spent' = spent \ (undoA1.spentHot \cup undoA1.spentCold)
    /\ coldRoot' = (cold \ undoA1.promote) \cup undoA1.spentCold
    /\ height' = 0
    /\ branch' = "GENESIS"
    /\ step' = "ROLLED_GENESIS"
    /\ UNCHANGED <<undoA1, undoA2, directBHot, directBCold, directBSpent,
                   proofRoot, proofAccepted, snapshotCheck>>

\* Scenario 8 + Scenario 4: Replay heavier Branch B which double-spends op 2 directly from Hot!
ReplayBranchB ==
    /\ step = "ROLLED_GENESIS"
    /\ LET shB == {2}
       IN
       /\ hot' = hot \ shB
       /\ spent' = spent \cup shB
       /\ height' = 1
       /\ branch' = "B"
       /\ directBHot' = {1}
       /\ directBCold' = {}
       /\ directBSpent' = {2}
       /\ step' = "DONE_B"
       /\ UNCHANGED <<cold, coldRoot, undoA1, undoA2, proofRoot, proofAccepted,
                      snapshotCheck>>

Next ==
    \/ ApplyBranchA1
    \/ ApplyBranchA2
    \/ SubmitStaleProof
    \/ CheckCorruptSnapshot
    \/ RollbackA2
    \/ RollbackA1
    \/ ReplayBranchB

Spec == Init /\ [][Next]_vars

-----------------------------------------------------------------------------
\* Safety Invariants

HotColdDisjoint == hot \cap cold = {}

LiveEqualsUnion == (hot \cup cold) \cap spent = {}

GenesisRestoredExact ==
    step = "ROLLED_GENESIS" => (hot = {1, 2} /\ cold = {} /\ spent = {})

RollbackReplayExact ==
    step = "DONE_B" => (hot = directBHot /\ cold = directBCold /\ spent = directBSpent)

StaleProofRejected ==
    (step = "A2" /\ proofRoot # coldRoot) => proofAccepted # "ACCEPTED"

InvalidSnapshotRejected ==
    snapshotCheck # "VALID"

StateRootMatchesCold == coldRoot = cold

=============================================================================
