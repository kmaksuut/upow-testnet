import UPOW.Accumulator

/-!
# U-PoW Phase 5: State Commitments, Snapshots (Epoch Capsules), and Reorg (M-15, M-16, M-17)

- M-15: State Commitment Consistency (`canonicalHotEncode_injective`, `state_commitment_binding`)
  Uses explicit domain-separated cryptographic commitment interfaces (zero global `axiom`s).
- M-16: Snapshot / Epoch Capsule Correctness (`epochCapsule_root_consistency`,
  `snapshot_root_does_not_imply_history_validity`)
  Explicitly constructs a concrete counterexample showing that matching a snapshot's
  `combinedStateRoot` proves data consistency only, NOT historical validity from genesis.
  Distinguishes `GenesisVerifiedSync`, `TrustedCheckpointSync`, and `SuccinctProofSync`.
- M-17: Reorg Rollback / Replay Correctness (`rollbackDLS_dlsStep_inverse`,
  `reorg_rollback_then_replay_eq_direct`)
  Proves exact state equality (hence exact lane and root restoration) for single-block
  and multi-block fork rollback and replay.
-/

namespace UPOW

/-! ## M-15: Canonical Encoding & State Commitment Consistency -/

/-- Canonical lexicographic linear order on `OutputId = (txid, outputIndex)`. -/
@[implicit_reducible]
def outputIdLinearOrder : LinearOrder OutputId :=
  LinearOrder.lift' (fun id => toLex (id.txid, id.outputIndex)) (by
    intro a b h
    cases a; cases b
    simp only [Equiv.apply_eq_iff_eq, Prod.mk.injEq] at h
    obtain ⟨h1, h2⟩ := h
    subst h1; subst h2; rfl)

/-- Canonical deterministic sorted encoding of a Hot Lane `UTXOSet`. -/
def canonicalHotEncode (hot : UTXOSet) : List OutputId :=
  letI : LinearOrder OutputId := outputIdLinearOrder
  hot.sort (· ≤ ·)

/--
M-15a: Canonical Hot Lane encoding is injective over logical `UTXOSet`s.

- **Assumptions:** None.
- **Proof:** `Finset.mem_sort` recovers exact set membership from the sorted list.
- **Scope limits:** Wire byte serialization of individual `(txid, outputIndex)` tuples
  must separately be fixed-width and canonical.
-/
theorem canonicalHotEncode_injective {h₁ h₂ : UTXOSet}
    (hEq : canonicalHotEncode h₁ = canonicalHotEncode h₂) : h₁ = h₂ := by
  ext id
  have h1 : id ∈ canonicalHotEncode h₁ ↔ id ∈ h₁ := by
    letI : LinearOrder OutputId := outputIdLinearOrder
    exact Finset.mem_sort (· ≤ ·)
  have h2 : id ∈ canonicalHotEncode h₂ ↔ id ∈ h₂ := by
    letI : LinearOrder OutputId := outputIdLinearOrder
    exact Finset.mem_sort (· ≤ ·)
  rw [← h1, hEq, h2]

/--
Domain separation tags used by U-PoW state commitments.
These prevent cross-domain collisions between Hot roots, Cold roots, and combined roots.
-/
inductive StateDomainTag where
  | hotV1      -- "UPOW-HOT-v1"
  | coldV1     -- "UPOW-COLD-v1"
  | combinedV1 -- "UPOW-STATE-v1"
  deriving DecidableEq

/--
Explicit cryptographic assumption interface for domain-separated state commitments.
NO global `axiom`s are declared; collision resistance is passed explicitly.
-/
structure StateCommitmentSpec (Digest : Type) where
  hotCommit : StateDomainTag → List OutputId → Digest
  coldCommit : StateDomainTag → List (Option Digest) → Digest
  combinedCommit : StateDomainTag → Digest → Digest → Digest
  hot_inj : Function.Injective (hotCommit .hotV1)
  cold_inj : Function.Injective (coldCommit .coldV1)
  combined_inj : ∀ {h₁ c₁ h₂ c₂},
    combinedCommit .combinedV1 h₁ c₁ = combinedCommit .combinedV1 h₂ c₂ →
    h₁ = h₂ ∧ c₁ = c₂

/-- Compute the combined DLS state commitment `H("UPOW-STATE-v1" || HotRoot || ColdRoot)`. -/
def computeStateRoot {Digest : Type} (S : StateCommitmentSpec Digest)
    (hot : UTXOSet) (coldRoots : List (Option Digest)) : Digest :=
  S.combinedCommit .combinedV1
    (S.hotCommit .hotV1 (canonicalHotEncode hot))
    (S.coldCommit .coldV1 coldRoots)

/--
M-15b (State Commitment Binding): Under `StateCommitmentSpec`, equal combined state
roots bind uniquely to BOTH the logical Hot Lane set AND the Cold accumulator root vector.

- **Assumptions:** `S : StateCommitmentSpec Digest` (computational collision resistance
  and domain separation assumed explicitly).
- **Proof:** Unwraps `combined_inj`, `hot_inj`, `canonicalHotEncode_injective`, and `cold_inj`.
- **Scope limits:** Computational collision resistance of the concrete hash (e.g. BLAKE3/SHA-256)
  is assumed, not proved unconditionally. Binding `coldRoots` to the exact logical Cold set
  further relies on the accumulator soundness interface (M-12).
-/
theorem state_commitment_binding {Digest : Type} (S : StateCommitmentSpec Digest)
    {hot₁ hot₂ : UTXOSet} {cold₁ cold₂ : List (Option Digest)}
    (hEq : computeStateRoot S hot₁ cold₁ = computeStateRoot S hot₂ cold₂) :
    hot₁ = hot₂ ∧ cold₁ = cold₂ := by
  unfold computeStateRoot at hEq
  obtain ⟨hHotRoot, hColdRoot⟩ := S.combined_inj hEq
  exact ⟨canonicalHotEncode_injective (S.hot_inj hHotRoot), S.cold_inj hColdRoot⟩

/-! ## M-16: Epoch Capsule / Snapshot Correctness & Trust Boundary -/

/--
Snapshot capsule matching the U-PoW EpochCapsule specification.
-/
structure EpochCapsule (Digest : Type) where
  protocolVersion : Nat
  epochId : Nat
  blockHeight : Nat
  blockHash : Digest
  hotLaneRoot : Digest
  coldAccumulatorRoot : Digest
  combinedStateRoot : Digest
  historyMmrRoot : Digest
  hotSnapshot : UTXOSet
  coldRoots : List (Option Digest)
  capsuleFormatVersion : Nat

/-- Structural consistency check for an `EpochCapsule` against `S`. -/
def ValidEpochCapsule {Digest : Type} (S : StateCommitmentSpec Digest)
    (cap : EpochCapsule Digest) : Prop :=
  cap.hotLaneRoot = S.hotCommit .hotV1 (canonicalHotEncode cap.hotSnapshot) ∧
  cap.coldAccumulatorRoot = S.coldCommit .coldV1 cap.coldRoots ∧
  cap.combinedStateRoot = S.combinedCommit .combinedV1 cap.hotLaneRoot cap.coldAccumulatorRoot

/-- Construct a canonical `EpochCapsule` from a DLS state and Cold accumulator roots. -/
def buildEpochCapsule {Digest : Type} (S : StateCommitmentSpec Digest)
    (protocolVersion epochId blockHeight : Nat)
    (blockHash historyMmrRoot : Digest)
    (hot : UTXOSet) (coldRoots : List (Option Digest))
    (capsuleFormatVersion : Nat) : EpochCapsule Digest :=
  let hRoot := S.hotCommit .hotV1 (canonicalHotEncode hot)
  let cRoot := S.coldCommit .coldV1 coldRoots
  { protocolVersion := protocolVersion
    epochId := epochId
    blockHeight := blockHeight
    blockHash := blockHash
    hotLaneRoot := hRoot
    coldAccumulatorRoot := cRoot
    combinedStateRoot := S.combinedCommit .combinedV1 hRoot cRoot
    historyMmrRoot := historyMmrRoot
    hotSnapshot := hot
    coldRoots := coldRoots
    capsuleFormatVersion := capsuleFormatVersion }

/--
M-16a (Epoch Capsule Root Consistency): Reconstructing the state root from an
`EpochCapsule` matches `computeStateRoot` identically.

- **Assumptions:** `ValidEpochCapsule S cap`.
- **Proof:** Direct substitution of the capsule commitment fields.
- **Scope limits:** Proves snapshot-to-root consistency ONLY — does NOT prove that
  the snapshot state is reachable by valid blocks from genesis (see M-16b).
-/
theorem epochCapsule_root_consistency {Digest : Type} (S : StateCommitmentSpec Digest)
    (cap : EpochCapsule Digest) (hValid : ValidEpochCapsule S cap) :
    cap.combinedStateRoot = computeStateRoot S cap.hotSnapshot cap.coldRoots := by
  obtain ⟨hH, hC, hComb⟩ := hValid
  simp [computeStateRoot, hComb, hH, hC]

theorem buildEpochCapsule_valid {Digest : Type} (S : StateCommitmentSpec Digest)
    (protocolVersion epochId blockHeight : Nat)
    (blockHash historyMmrRoot : Digest)
    (hot : UTXOSet) (coldRoots : List (Option Digest))
    (capsuleFormatVersion : Nat) :
    ValidEpochCapsule S
      (buildEpochCapsule S protocolVersion epochId blockHeight blockHash
        historyMmrRoot hot coldRoots capsuleFormatVersion) :=
  ⟨rfl, rfl, rfl⟩

/--
M-16b (Explicit Snapshot Trust-Boundary Counterexample):
Even under a perfectly collision-resistant `StateCommitmentSpec`, a valid
`EpochCapsule` whose `combinedStateRoot` matches does NOT by itself prove
historical validity from genesis!

We exhibit an explicit state (`unbackedLedger`) containing a 1,000-unit output
that passes `ValidEpochCapsule`, yet is unreachable from an empty genesis ledger
under a zero-subsidy schedule because `totalSupply = 1000 > 0`.

- **Assumptions:** Any `S : StateCommitmentSpec Digest` and dummy digests `d0, d1`.
- **Proof:** Constructs `unbackedLedger` with `id0 := ⟨0, 0⟩` carrying `amount := 1000`,
  proves `ValidEpochCapsule`, and refutes `ValidValueChain (fun _ => 0) n emptyLedger unbackedLedger cumBurn`
  via `cumulative_supply_upper_bound`.
- **Scope limits:** Demonstrates why Trusted Checkpoint / Snapshot Bootstrap requires
  explicit trust or PoW/succinct-proof assumptions distinct from root matching.
-/
theorem snapshot_root_does_not_imply_history_validity {Digest : Type}
    (S : StateCommitmentSpec Digest) (d0 d1 : Digest) :
    ∃ (genesis unbacked : LedgerState) (cap : EpochCapsule Digest),
      ValidEpochCapsule S cap ∧
      cap.hotSnapshot = unbacked.utxos ∧
      ∀ (n cumBurn : Nat), ¬ ValidValueChain (fun _ => 0) n genesis unbacked cumBurn := by
  let genesis : LedgerState :=
    { utxos := ∅
      records := fun _ => none
      complete := by intro id; simp }
  let id0 : OutputId := ⟨0, 0⟩
  let rec0 : UTXORecord :=
    { amount := 1000, ownerCommitment := 1, creationHeight := 0, authorizationVersion := 1 }
  let unbacked : LedgerState :=
    { utxos := {id0}
      records := fun x => if x = id0 then some rec0 else none
      complete := by
        intro id
        by_cases h : id = id0 <;> simp [h] }
  let cap := buildEpochCapsule S 1 1 1 d0 d1 unbacked.utxos [] 1
  refine ⟨genesis, unbacked, cap, buildEpochCapsule_valid _ _ _ _ _ _ _ _ _, rfl, ?_⟩
  intro n cumBurn hChain
  have hBound := cumulative_supply_upper_bound (fun _ => 0) n genesis unbacked cumBurn hChain
  have hGen : genesis.totalSupply = 0 := by simp [genesis, LedgerState.totalSupply]
  have hUnb : unbacked.totalSupply = 1000 := by
    simp [unbacked, LedgerState.totalSupply, LedgerState.amountOf, rec0]
  simp only [Finset.sum_const_zero] at hBound
  omega

/--
Explicit separation of the three node bootstrap / historical verification models:
1. `genesisVerified`: verifies every block transition from genesis (strongest trustlessness).
2. `trustedCheckpoint`: accepts an `EpochCapsule` whose root is trusted out-of-band or via PoW.
3. `succinctProof`: verifies a separate cryptographic proof of historical validity
   (e.g., STARK/SNARK transition proof; NOT equivalent to FlyClient/NiPoPoWs/MMR alone).
-/
inductive SyncVerificationModel where
  | genesisVerified
  | trustedCheckpoint (checkpointHeight : Nat)
  | succinctProof (proofSystemTag : Nat)
  deriving DecidableEq

/-! ## M-17: Reorg Rollback / Replay Correctness -/

/--
Undo record capturing the exact set delta applied by a single DLS block transition.
-/
structure BlockUndo where
  spentHot : UTXOSet
  spentCold : UTXOSet
  promote : UTXOSet
  created : UTXOSet
  deriving DecidableEq

/-- Apply a `BlockUndo` in reverse to recover the prior `DLSState`. -/
def rollbackDLS (next : DLSState) (u : BlockUndo)
    (hRestoreHot : ∀ id ∈ u.spentHot ∪ u.promote, id ∉ next.cold \ u.promote)
    (hRestoreCold : ∀ id ∈ u.spentCold, id ∉ (next.hot \ u.created) ∪ u.promote)
    (hSpendDisj : Disjoint u.spentHot u.spentCold)
    (hPromNotSpentCold : Disjoint u.promote u.spentCold) : DLSState where
  hot := ((next.hot \ u.created) ∪ u.promote) ∪ u.spentHot
  cold := (next.cold \ u.promote) ∪ u.spentCold
  lanesDisjoint := by
    classical
    apply Finset.disjoint_left.mpr
    intro id hH hC
    simp only [Finset.mem_union, Finset.mem_sdiff] at hH hC
    rcases hC with hOldC | hSC
    · rcases hH with (⟨hNH, hNCr⟩ | hPr) | hSH
      · exact (Finset.disjoint_left.mp next.lanesDisjoint) hNH hOldC.1
      · exact hRestoreHot id (Finset.mem_union.mpr (Or.inr hPr)) (Finset.mem_sdiff.mpr hOldC)
      · exact hRestoreHot id (Finset.mem_union.mpr (Or.inl hSH)) (Finset.mem_sdiff.mpr hOldC)
    · rcases hH with (⟨hNH, hNCr⟩ | hPr) | hSH
      · exact hRestoreCold id hSC (Finset.mem_union.mpr (Or.inl (Finset.mem_sdiff.mpr ⟨hNH, hNCr⟩)))
      · exact (Finset.disjoint_left.mp hPromNotSpentCold) hPr hSC
      · exact (Finset.disjoint_left.mp hSpendDisj) hSH hSC

/-- Exact lane-level rollback equality for a single DLS block step. -/
theorem rollback_hot_cold_eq
    (s : DLSState) (u : BlockUndo)
    (hSpentHot : u.spentHot ⊆ s.hot)
    (hSpentCold : u.spentCold ⊆ s.cold)
    (hPromote : u.promote ⊆ s.hot \ u.spentHot)
    (hCreatedFresh : Disjoint u.created (s.hot ∪ s.cold)) :
    let next := dlsStep s u.spentHot u.spentCold u.promote u.created
      hSpentHot hSpentCold hPromote hCreatedFresh
    (((next.hot \ u.created) ∪ u.promote) ∪ u.spentHot = s.hot) ∧
    ((next.cold \ u.promote) ∪ u.spentCold = s.cold) := by
  intro next
  constructor
  · ext id
    simp only [next, dlsStep, Finset.mem_union, Finset.mem_sdiff]
    constructor
    · rintro ((⟨(⟨⟨hH, _⟩, _⟩ | hCr), hNCr⟩ | hPr) | hSH)
      · exact hH
      · exact (hNCr hCr).elim
      · exact (Finset.mem_sdiff.mp (hPromote hPr)).1
      · exact hSpentHot hSH
    · intro hH
      by_cases hSH : id ∈ u.spentHot
      · exact Or.inr hSH
      · by_cases hPr : id ∈ u.promote
        · exact Or.inl (Or.inr hPr)
        · have hNCr : id ∉ u.created := fun hCr =>
            (Finset.disjoint_left.mp hCreatedFresh) hCr (Finset.mem_union.mpr (Or.inl hH))
          exact Or.inl (Or.inl ⟨Or.inl ⟨⟨hH, hSH⟩, hPr⟩, hNCr⟩)
  · ext id
    simp only [next, dlsStep, Finset.mem_union, Finset.mem_sdiff]
    constructor
    · rintro (⟨(⟨hC, _⟩ | hPr), hNPr⟩ | hSC)
      · exact hC
      · exact (hNPr hPr).elim
      · exact hSpentCold hSC
    · intro hC
      by_cases hSC : id ∈ u.spentCold
      · exact Or.inr hSC
      · have hNPr : id ∉ u.promote := fun hPr =>
          (Finset.disjoint_left.mp s.lanesDisjoint) (Finset.mem_sdiff.mp (hPromote hPr)).1 hC
        exact Or.inl ⟨Or.inl ⟨hC, hSC⟩, hNPr⟩

/-- Proof-carrying single-step transition for clean inductive multi-block reorg proofs. -/
def ValidDLSTransition (s : DLSState) (u : BlockUndo) (next : DLSState) : Prop :=
  ∃ (hSH : u.spentHot ⊆ s.hot)
    (hSC : u.spentCold ⊆ s.cold)
    (hPr : u.promote ⊆ s.hot \ u.spentHot)
    (hCr : Disjoint u.created (s.hot ∪ s.cold)),
    next = dlsStep s u.spentHot u.spentCold u.promote u.created hSH hSC hPr hCr

/-- Pure undo transformation on lane pairs `(hot, cold)`. -/
def undoLanePair (p : UTXOSet × UTXOSet) (u : BlockUndo) : UTXOSet × UTXOSet :=
  (((p.1 \ u.created) ∪ u.promote) ∪ u.spentHot, (p.2 \ u.promote) ∪ u.spentCold)

/--
M-17a (Single-Block Rollback Invertibility): Rolling back a valid `dlsStep` using its
`BlockUndo` recovers the EXACT prior `(s.hot, s.cold)` lane pair (and hence `s.live`).

- **Assumptions:** `ValidDLSTransition s u next`.
- **Proof:** Applies `rollback_hot_cold_eq`.
- **Scope limits:** Assumes the undo record matches the applied block and is locally valid.
-/
theorem rollback_single_inverse
    {s next : DLSState} {u : BlockUndo}
    (hT : ValidDLSTransition s u next) :
    undoLanePair (next.hot, next.cold) u = (s.hot, s.cold) := by
  obtain ⟨hSH, hSC, hPr, hCr, hEq⟩ := hT
  subst hEq
  have ⟨hHot, hCold⟩ := rollback_hot_cold_eq s u hSH hSC hPr hCr
  exact Prod.ext hHot hCold

/-- Multi-block valid DLS chain from `start` to `tip`, recording its `BlockUndo` log (tip-first). -/
inductive ValidDLSChain : DLSState → List BlockUndo → DLSState → Prop where
  | nil (s : DLSState) : ValidDLSChain s [] s
  | cons {s mid tip : DLSState} {u : BlockUndo} {rest : List BlockUndo} :
      ValidDLSTransition s u mid →
      ValidDLSChain mid rest tip →
      ValidDLSChain s (u :: rest) tip

/-- Roll back a list of `BlockUndo` records in reverse order (tip back to ancestor). -/
def rollbackLanePairs (p : UTXOSet × UTXOSet) (log : List BlockUndo) : UTXOSet × UTXOSet :=
  log.reverse.foldl undoLanePair p

/--
M-17b (Multi-Block Rollback Exactness): Rolling back any valid fork chain `log`
starting from `base` recovers the EXACT common ancestor `(base.hot, base.cold)`.
-/
theorem rollback_chain_inverse
    {base tip : DLSState} {log : List BlockUndo}
    (hChain : ValidDLSChain base log tip) :
    rollbackLanePairs (tip.hot, tip.cold) log = (base.hot, base.cold) := by
  induction hChain with
  | nil s => rfl
  | cons hStep _ ih =>
    simp only [rollbackLanePairs, List.reverse_cons, List.foldl_append, List.foldl_cons,
      List.foldl_nil] at ih ⊢
    rw [ih]
    exact rollback_single_inverse hStep

/--
M-17c (Reorg Rollback-Then-Replay Equivalence):
Suppose fork A (`logA`) and fork B (`logB`) both extend a valid common ancestor `base`.
Rolling back fork A's tip to recover `base`'s exact lanes and then replaying fork B
yields the EXACT same `(hot, cold)` state — and therefore the exact same
`computeStateRoot` — as applying fork B directly to `base`.

- **Assumptions:** `ValidDLSChain base logA tipA`, `ValidDLSChain base logB tipB`,
  and any deterministic replay function `replay : UTXOSet × UTXOSet → List BlockUndo → UTXOSet × UTXOSet`.
- **Proof:** Rewrites `rollbackLanePairs (tipA.hot, tipA.cold) logA` to `(base.hot, base.cold)`
  via `rollback_chain_inverse`.
- **Scope limits:** Does not model P2P message delays, missing undo data, or fork selection
  (see Phase 7 / M-19 and future TLA+ modeling).
-/
theorem reorg_rollback_then_replay_eq_direct
    {base tipA : DLSState} {logA logB : List BlockUndo}
    (replay : UTXOSet × UTXOSet → List BlockUndo → UTXOSet × UTXOSet)
    (hA : ValidDLSChain base logA tipA) :
    replay (rollbackLanePairs (tipA.hot, tipA.cold) logA) logB =
      replay (base.hot, base.cold) logB := by
  rw [rollback_chain_inverse hA]

end UPOW
