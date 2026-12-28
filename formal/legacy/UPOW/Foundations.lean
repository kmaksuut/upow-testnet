import Mathlib

/-!
U-PoW formal specification, first machine-checkable layer.

This file proves finite-set and accounting properties of the abstract DLS model.
It does NOT prove the security of a concrete hash function, accumulator,
post-quantum signature scheme, or proof-of-work function.
Those are explicit assumptions/interfaces to be refined later.
-/

namespace UPOW

/-- Stable identity of an output: transaction identifier plus output index. -/
structure OutputId where
  txid : Nat
  outputIndex : Nat
  deriving DecidableEq, Repr

abbrev UTXOSet := Finset OutputId

/-- A UTXO is hot iff it was created no more than `window - 1` blocks ago
    and it is not from a future block. -/
def IsHot (height window : Nat) (createdAt : OutputId → Nat)
    (id : OutputId) : Prop :=
  createdAt id ≤ height ∧ height - createdAt id < window

/-- The hot part of a logical UTXO set. -/
noncomputable def hotLane (utxos : UTXOSet) (height window : Nat)
    (createdAt : OutputId → Nat) : UTXOSet := by
  classical
  exact utxos.filter (IsHot height window createdAt)

/-- The cold part is the exact complement of the hot predicate. -/
noncomputable def coldLane (utxos : UTXOSet) (height window : Nat)
    (createdAt : OutputId → Nat) : UTXOSet := by
  classical
  exact utxos.filter (fun id => ¬ IsHot height window createdAt id)

/-- Every live UTXO is in exactly one of the two lanes. -/
theorem hot_cold_cover (utxos : UTXOSet) (height window : Nat)
    (createdAt : OutputId → Nat) :
    hotLane utxos height window createdAt ∪
      coldLane utxos height window createdAt = utxos := by
  classical
  ext id
  constructor
  · intro h
    rcases Finset.mem_union.mp h with hh | hc
    · exact (Finset.mem_filter.mp hh).1
    · exact (Finset.mem_filter.mp hc).1
  · intro hu
    by_cases hhot : IsHot height window createdAt id
    · exact Finset.mem_union.mpr (Or.inl
        (Finset.mem_filter.mpr ⟨hu, hhot⟩))
    · exact Finset.mem_union.mpr (Or.inr
        (Finset.mem_filter.mpr ⟨hu, hhot⟩))

/-- The two lanes never contain the same output. -/
theorem hot_cold_disjoint (utxos : UTXOSet) (height window : Nat)
    (createdAt : OutputId → Nat) :
    Disjoint (hotLane utxos height window createdAt)
      (coldLane utxos height window createdAt) := by
  classical
  apply Finset.disjoint_left.mpr
  intro id hHot
  have hHotPred : IsHot height window createdAt id :=
    (Finset.mem_filter.mp hHot).2
  intro hCold
  have hNotHot : ¬ IsHot height window createdAt id :=
    (Finset.mem_filter.mp hCold).2
  exact hNotHot hHotPred

/-- A bounded hot lane can be represented by fixed-capacity slots:
    `window` age buckets, each with at most `perBlock` positions. -/
abbrev HotSlot (window perBlock : Nat) := Fin window × Fin perBlock

/-- The number of occupied hot slots is bounded by window × per-block capacity. -/
theorem hot_slot_capacity (window perBlock : Nat)
    (occupied : Finset (HotSlot window perBlock)) :
    occupied.card ≤ window * perBlock := by
  have h := Finset.card_le_card (Finset.subset_univ occupied)
  simpa [HotSlot] using h

/-- The abstract UTXO-set transition for a transaction.
    `outputs` must contain globally fresh output identifiers. -/
def applySpend (utxos inputs outputs : UTXOSet) : UTXOSet :=
  (utxos \ inputs) ∪ outputs

/-- Every input consumed by a valid spend is absent from the resulting state.
    Assumptions: inputs existed; newly created output identifiers are fresh. -/
theorem spent_inputs_absent
    (utxos inputs outputs : UTXOSet)
    (hInputs : inputs ⊆ utxos)
    (hFresh : Disjoint outputs utxos) :
    ∀ id, id ∈ inputs → id ∉ applySpend utxos inputs outputs := by
  intro id hIn hNext
  rcases Finset.mem_union.mp hNext with hRemaining | hOutput
  · exact (Finset.mem_sdiff.mp hRemaining).2 hIn
  · have hOld : id ∈ utxos := hInputs hIn
    exact (Finset.disjoint_left.mp hFresh) hOutput hOld

/-- A non-empty input set cannot be replayed immediately after it was spent. -/
theorem cannot_replay_spent_inputs
    (utxos inputs outputs : UTXOSet)
    (hNonempty : inputs.Nonempty)
    (hInputs : inputs ⊆ utxos)
    (hFresh : Disjoint outputs utxos) :
    ¬ inputs ⊆ applySpend utxos inputs outputs := by
  intro hReplay
  rcases hNonempty with ⟨id, hId⟩
  exact spent_inputs_absent utxos inputs outputs hInputs hFresh id hId
    (hReplay hId)

/-- An abstract accumulator interface. Its soundness field is a cryptographic
    assumption to be instantiated by a concrete accumulator construction. -/
structure AccumulatorSpec where
  Root : Type
  Proof : Type
  commit : UTXOSet → Root
  verify : Root → OutputId → Proof → Prop
  sound : ∀ (state : UTXOSet) (id : OutputId) (proof : Proof),
    verify (commit state) id proof → id ∈ state

/-- Under accumulator soundness, a deleted output has no accepted membership
    proof against the post-deletion commitment. -/
theorem accumulator_rejects_deleted
    (A : AccumulatorSpec) (cold spent : UTXOSet) (id : OutputId)
    (hDeleted : id ∉ (cold \ spent)) :
    ¬ ∃ proof, A.verify (A.commit (cold \ spent)) id proof := by
  rintro ⟨proof, hProof⟩
  exact hDeleted (A.sound (cold \ spent) id proof hProof)

/-- The accounting premise for an ordinary transaction:
    inputs = spendable outputs + fees + explicit burn. -/
def conservesTransactionValue
    (inputValue outputValue fee burn : Nat) : Prop :=
  inputValue = outputValue + fee + burn

/-- Block-level supply accounting. `newSupply` includes transaction outputs
    and the coinbase output; fees are counted as transferred to the miner.
    Burns are permanently removed from spendable supply. -/
theorem block_supply_upper_bound
    (oldSupply newSupply subsidy fees burn coinbaseReward : Nat)
    (hLedger : newSupply + fees + burn = oldSupply + coinbaseReward)
    (hReward : coinbaseReward ≤ subsidy + fees) :
    newSupply + burn ≤ oldSupply + subsidy := by
  omega

/-- The idealized DLS state. `hot` and `cold` are disjoint logical sets. -/
structure DLSState where
  hot : UTXOSet
  cold : UTXOSet
  lanesDisjoint : Disjoint hot cold

/-- Logical live state represented by both lanes. -/
def DLSState.live (s : DLSState) : UTXOSet := s.hot ∪ s.cold

/-- A one-step DLS transition. `promote` moves old hot outputs into the
    accumulator lane; `spentHot` and `spentCold` are consumed inputs;
    `created` contains globally fresh output identifiers.

    The caller must supply the validity facts: promoted outputs are live hot
    outputs that were not spent, and new output identifiers are globally fresh.
    The age rule deciding exactly which outputs must be promoted is a separate
    deterministic consensus predicate to be formalized in the next layer. -/
def dlsStep (s : DLSState) (spentHot spentCold promote created : UTXOSet)
    (_hSpentHot : spentHot ⊆ s.hot)
    (_hSpentCold : spentCold ⊆ s.cold)
    (hPromote : promote ⊆ s.hot \ spentHot)
    (hCreatedFresh : Disjoint created (s.hot ∪ s.cold)) : DLSState :=
  let nextHot := ((s.hot \ spentHot) \ promote) ∪ created
  let nextCold := (s.cold \ spentCold) ∪ promote
  { hot := nextHot
    cold := nextCold
    lanesDisjoint := by
      classical
      apply Finset.disjoint_left.mpr
      intro id hNextHot
      rcases Finset.mem_union.mp hNextHot with hOldHot | hNew
      · have hOldHot' : id ∈ s.hot :=
          (Finset.mem_sdiff.mp (Finset.mem_sdiff.mp hOldHot).1).1
        have hNotPromoted : id ∉ promote :=
          (Finset.mem_sdiff.mp hOldHot).2
        intro hNextCold
        rcases Finset.mem_union.mp hNextCold with hOldCold | hPromoted
        · have hCold : id ∈ s.cold := (Finset.mem_sdiff.mp hOldCold).1
          exact (Finset.disjoint_left.mp s.lanesDisjoint) hOldHot' hCold
        · exact hNotPromoted hPromoted
      · intro hNextCold
        rcases Finset.mem_union.mp hNextCold with hOldCold | hPromoted
        · have hCold : id ∈ s.cold := (Finset.mem_sdiff.mp hOldCold).1
          have hOld : id ∈ s.hot ∪ s.cold :=
            Finset.mem_union.mpr (Or.inr hCold)
          exact (Finset.disjoint_left.mp hCreatedFresh) hNew hOld
        · have hPromotedHot : id ∈ s.hot := (Finset.mem_sdiff.mp (hPromote hPromoted)).1
          have hOld : id ∈ s.hot ∪ s.cold :=
            Finset.mem_union.mpr (Or.inl hPromotedHot)
          exact (Finset.disjoint_left.mp hCreatedFresh) hNew hOld }

/-- The state transition preserves Hot/Cold disjointness by construction. -/
theorem dlsStep_lanes_disjoint
    (s : DLSState) (spentHot spentCold promote created : UTXOSet)
    (hSpentHot : spentHot ⊆ s.hot)
    (hSpentCold : spentCold ⊆ s.cold)
    (hPromote : promote ⊆ s.hot \ spentHot)
    (hCreatedFresh : Disjoint created (s.hot ∪ s.cold)) :
    Disjoint
      (dlsStep s spentHot spentCold promote created hSpentHot hSpentCold
        hPromote hCreatedFresh).hot
      (dlsStep s spentHot spentCold promote created hSpentHot hSpentCold
        hPromote hCreatedFresh).cold := by
  exact (dlsStep s spentHot spentCold promote created hSpentHot hSpentCold
    hPromote hCreatedFresh).lanesDisjoint

end UPOW
