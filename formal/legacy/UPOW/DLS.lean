import UPOW.Foundations

/-!
# U-PoW Phase 2: Dual-Lane State (DLS) Formal Verification (M-01 through M-09)

This module formalizes and proves the core Dual-Lane State invariants over finite sets:
- M-01: Valid UTXO State (`ValidUTXOState`, `coldLane_eq_aged_of_valid`)
- M-02: Hot/Cold Partition (`hot_cold_inter_empty`, `hot_cold_card_add`, `hot_cold_partition_valid`)
- M-03: Hot Lane Injective Slot Mapping (`HotSlotAssignment`, `hotSlotMap`, `hotSlotMap_injective`)
- M-04: Hot Lane Capacity Bound (`hot_lane_card_le_capacity`)
- M-05: DLS State Transition Correctness (`dlsStep_live_eq`, `promotion_preserves_live`)
- M-06: Promotion Determinism (`deterministicPromote`, `dlsStep_preserves_lane_classification`)
- M-07: Spent Output Exclusion (`dlsStep_spent_excluded`, `dlsStep_created_present`)
- M-08: Historical OutPoint Uniqueness & Sequential Intra-Block Execution
- M-09: Double-Spend Prevention (`spent_never_reenters_live`, `no_double_spend_after_spend`)

All theorems in this file are pure finite-set / state-machine proofs with zero `sorry`,
zero `admit`, and zero cryptographic `axiom`s. Global outpoint freshness in a concrete
blockchain relies separately on canonical txid derivation and hash collision resistance.
-/

namespace UPOW

/-! ## Helper membership lemmas (avoiding `Decidable` instance diamonds) -/

@[simp]
theorem mem_hotLane_iff (utxos : UTXOSet) (height window : Nat)
    (createdAt : OutputId → Nat) (id : OutputId) :
    id ∈ hotLane utxos height window createdAt ↔
      id ∈ utxos ∧ IsHot height window createdAt id := by
  classical
  simp [hotLane, Finset.mem_filter]

@[simp]
theorem mem_coldLane_iff (utxos : UTXOSet) (height window : Nat)
    (createdAt : OutputId → Nat) (id : OutputId) :
    id ∈ coldLane utxos height window createdAt ↔
      id ∈ utxos ∧ ¬ IsHot height window createdAt id := by
  classical
  simp [coldLane, Finset.mem_filter]

/-! ## M-01: Valid UTXO State -/

/--
M-01 (Definition): A UTXO set is temporally valid at block height `height`
when no live output claims to have been created in a future block.
-/
def ValidUTXOState (utxos : UTXOSet) (height : Nat)
    (createdAt : OutputId → Nat) : Prop :=
  ∀ id ∈ utxos, createdAt id ≤ height

/--
M-01: Under `ValidUTXOState`, an output belongs to the Cold Lane iff it is live
and its age `height - createdAt id` is at least `window`.

- **Assumptions:** `hValid : ValidUTXOState utxos height createdAt`.
- **Proof:** Unfolds `mem_coldLane_iff` and `IsHot`, resolving the non-future branch via `hValid`.
- **Scope limits:** Does not check record values, ownership, signatures, or hash commitments.
-/
theorem coldLane_eq_aged_of_valid
    (utxos : UTXOSet) (height window : Nat) (createdAt : OutputId → Nat)
    (hValid : ValidUTXOState utxos height createdAt) (id : OutputId) :
    id ∈ coldLane utxos height window createdAt ↔
      id ∈ utxos ∧ window ≤ height - createdAt id := by
  rw [mem_coldLane_iff]
  constructor
  · rintro ⟨hu, hNotHot⟩
    refine ⟨hu, ?_⟩
    have hle : createdAt id ≤ height := hValid id hu
    simp only [IsHot] at hNotHot
    omega
  · rintro ⟨hu, hAged⟩
    refine ⟨hu, ?_⟩
    simp only [IsHot]
    omega

/-! ## M-02: Hot/Cold Partition -/

/--
M-02a: The intersection of the Hot and Cold lanes is empty.

- **Assumptions:** None (holds for arbitrary `utxos`, `height`, `window`, `createdAt`).
- **Proof:** Direct consequence of `hot_cold_disjoint`.
- **Scope limits:** Set-theoretic partition only; does not rule out future-dated UTXOs
  without `ValidUTXOState`.
-/
theorem hot_cold_inter_empty
    (utxos : UTXOSet) (height window : Nat) (createdAt : OutputId → Nat) :
    hotLane utxos height window createdAt ∩
      coldLane utxos height window createdAt = ∅ :=
  Finset.disjoint_iff_inter_eq_empty.mp
    (hot_cold_disjoint utxos height window createdAt)

/--
M-02b: The cardinalities of Hot and Cold lanes sum exactly to `utxos.card`.

- **Assumptions:** None.
- **Proof:** Disjoint union cardinality identity plus `hot_cold_cover`.
- **Scope limits:** Counts logical OutPoints, not serialized byte size.
-/
theorem hot_cold_card_add
    (utxos : UTXOSet) (height window : Nat) (createdAt : OutputId → Nat) :
    (hotLane utxos height window createdAt).card +
      (coldLane utxos height window createdAt).card = utxos.card := by
  have hDisj := hot_cold_disjoint utxos height window createdAt
  have hUnion := Finset.card_union_of_disjoint hDisj
  rw [hot_cold_cover] at hUnion
  exact hUnion.symm

/--
M-02 (Combined Partition Theorem): For a `ValidUTXOState`, the Hot and Cold lanes
form an exact disjoint partition where Cold contains precisely outputs aged ≥ `window`.

- **Assumptions:** `hValid : ValidUTXOState utxos height createdAt`.
- **Proof:** Combines `hot_cold_cover`, `hot_cold_disjoint`, `hot_cold_inter_empty`,
  `hot_cold_card_add`, and `coldLane_eq_aged_of_valid`.
- **Scope limits:** Does not model accumulator commitment consistency or physical storage.
-/
theorem hot_cold_partition_valid
    (utxos : UTXOSet) (height window : Nat) (createdAt : OutputId → Nat)
    (hValid : ValidUTXOState utxos height createdAt) :
    (hotLane utxos height window createdAt ∪
        coldLane utxos height window createdAt = utxos) ∧
    Disjoint (hotLane utxos height window createdAt)
      (coldLane utxos height window createdAt) ∧
    (hotLane utxos height window createdAt ∩
        coldLane utxos height window createdAt = ∅) ∧
    ((hotLane utxos height window createdAt).card +
        (coldLane utxos height window createdAt).card = utxos.card) ∧
    (∀ id, id ∈ coldLane utxos height window createdAt ↔
      id ∈ utxos ∧ window ≤ height - createdAt id) :=
  ⟨hot_cold_cover utxos height window createdAt,
   hot_cold_disjoint utxos height window createdAt,
   hot_cold_inter_empty utxos height window createdAt,
   hot_cold_card_add utxos height window createdAt,
   coldLane_eq_aged_of_valid utxos height window createdAt hValid⟩

/-! ## M-03: Hot Lane Injective Slot Mapping -/

/--
A protocol slot assignment for all live Hot UTXOs. Each block can create at most
`perBlock` outputs, giving every output created at a given height a unique index
in `0 .. perBlock - 1`.
-/
structure HotSlotAssignment
    (utxos : UTXOSet) (height window perBlock : Nat)
    (createdAt : OutputId → Nat) where
  slotIdx : OutputId → Nat
  slotIdx_lt : ∀ id ∈ hotLane utxos height window createdAt, slotIdx id < perBlock
  same_block_inj :
    ∀ a ∈ hotLane utxos height window createdAt,
    ∀ b ∈ hotLane utxos height window createdAt,
      createdAt a = createdAt b → slotIdx a = slotIdx b → a = b

/--
Maps every live Hot UTXO to its canonical `(ageBucket, slotIndex)` slot in
`HotSlot window perBlock = Fin window × Fin perBlock`.
-/
def hotSlotMap
    {utxos : UTXOSet} {height window perBlock : Nat} {createdAt : OutputId → Nat}
    (A : HotSlotAssignment utxos height window perBlock createdAt)
    (x : { id // id ∈ hotLane utxos height window createdAt }) :
    HotSlot window perBlock :=
  have hHot : IsHot height window createdAt x.1 :=
    (mem_hotLane_iff utxos height window createdAt x.1).mp x.2 |>.2
  (⟨height - createdAt x.1, hHot.2⟩, ⟨A.slotIdx x.1, A.slotIdx_lt x.1 x.2⟩)

/--
M-03: The mapping from live Hot UTXOs to `Fin window × Fin perBlock` is injective.

- **Assumptions:** `A : HotSlotAssignment utxos height window perBlock createdAt`
  (bounded per-block slot index, unique within each creation height).
- **Proof:** Equal age buckets `height - createdAt a = height - createdAt b` combined with
  `createdAt a ≤ height` and `createdAt b ≤ height` imply `createdAt a = createdAt b`;
  equal slot indices then yield `a = b` via `A.same_block_inj`.
- **Scope limits:** Does not construct the concrete wire-format block-output index parser;
  consensus rules must enforce at most `perBlock` created outputs per block.
-/
theorem hotSlotMap_injective
    {utxos : UTXOSet} {height window perBlock : Nat} {createdAt : OutputId → Nat}
    (A : HotSlotAssignment utxos height window perBlock createdAt) :
    Function.Injective (hotSlotMap A) := by
  intro a b hEq
  have haHot : IsHot height window createdAt a.1 :=
    (mem_hotLane_iff utxos height window createdAt a.1).mp a.2 |>.2
  have hbHot : IsHot height window createdAt b.1 :=
    (mem_hotLane_iff utxos height window createdAt b.1).mp b.2 |>.2
  have hAge : height - createdAt a.1 = height - createdAt b.1 :=
    congrArg (fun p => p.1.val) hEq
  have hIdx : A.slotIdx a.1 = A.slotIdx b.1 :=
    congrArg (fun p => p.2.val) hEq
  have hCreated : createdAt a.1 = createdAt b.1 := by
    have ha := haHot.1
    have hb := hbHot.1
    omega
  exact Subtype.ext (A.same_block_inj a.1 a.2 b.1 b.2 hCreated hIdx)

/-! ## M-04: Hot Lane Capacity Bound -/

/--
M-04: The cardinality of the actual live Hot Lane is bounded by `window * perBlock`,
derived from the injective slot mapping `hotSlotMap` rather than merely bounding the
codomain.

- **Assumptions:** `A : HotSlotAssignment utxos height window perBlock createdAt`.
- **Proof:** Applies `Fintype.card_le_of_injective` to `hotSlotMap A` and simplifies
  cardinalities of the subtype and `HotSlot window perBlock = Fin window × Fin perBlock`.
- **Scope limits:** Bounds the count of Hot OutPoints, not raw byte size or RAM overhead
  from temporary buffers, mempool, P2P, or PoW scratchpad.
-/
theorem hot_lane_card_le_capacity
    {utxos : UTXOSet} {height window perBlock : Nat} {createdAt : OutputId → Nat}
    (A : HotSlotAssignment utxos height window perBlock createdAt) :
    (hotLane utxos height window createdAt).card ≤ window * perBlock := by
  have h := Fintype.card_le_of_injective (hotSlotMap A) (hotSlotMap_injective A)
  simpa [HotSlot, Fintype.card_coe] using h

/-! ## M-05: DLS State Transition Correctness (Live State Conservation) -/

/--
M-05a: Exact live state conservation equation for `dlsStep`:
`H' ∪ C' = ((H ∪ C) \ (S_H ∪ S_C)) ∪ N`.

- **Assumptions:** Preconditions of `dlsStep`: `hSpentHot : spentHot ⊆ s.hot`,
  `hSpentCold : spentCold ⊆ s.cold`, `hPromote : promote ⊆ s.hot \ spentHot`,
  `hCreatedFresh : Disjoint created (s.hot ∪ s.cold)`, and `s.lanesDisjoint`.
- **Proof:** Extensional membership proof across both lanes, using `s.lanesDisjoint`
  to show `spentCold` cannot remove elements from `s.hot` and `spentHot` cannot remove
  elements from `s.cold`, and `hPromote` to ensure promoted elements are live and unspent.
- **Scope limits:** Does not enforce that `promote` is age-derived (see M-06) or that
  `created` avoids previously spent historical OutPoints (see M-08).
-/
theorem dlsStep_live_eq
    (s : DLSState) (spentHot spentCold promote created : UTXOSet)
    (hSpentHot : spentHot ⊆ s.hot)
    (hSpentCold : spentCold ⊆ s.cold)
    (hPromote : promote ⊆ s.hot \ spentHot)
    (hCreatedFresh : Disjoint created (s.hot ∪ s.cold)) :
    (dlsStep s spentHot spentCold promote created hSpentHot hSpentCold
      hPromote hCreatedFresh).live =
      (s.live \ (spentHot ∪ spentCold)) ∪ created := by
  classical
  ext id
  simp only [DLSState.live, dlsStep, Finset.mem_union, Finset.mem_sdiff]
  constructor
  · rintro (((⟨⟨hHot, hNotSH⟩, _hNotM⟩ | hNew) | (⟨hCold, hNotSC⟩ | hProm)))
    · refine Or.inl ⟨Or.inl hHot, ?_⟩
      rintro (hSH | hSC)
      · exact hNotSH hSH
      · exact (Finset.disjoint_left.mp s.lanesDisjoint) hHot (hSpentCold hSC)
    · exact Or.inr hNew
    · refine Or.inl ⟨Or.inr hCold, ?_⟩
      rintro (hSH | hSC)
      · exact (Finset.disjoint_left.mp s.lanesDisjoint) (hSpentHot hSH) hCold
      · exact hNotSC hSC
    · have hMem : id ∈ s.hot \ spentHot := hPromote hProm
      have hHot : id ∈ s.hot := (Finset.mem_sdiff.mp hMem).1
      have hNotSH : id ∉ spentHot := (Finset.mem_sdiff.mp hMem).2
      refine Or.inl ⟨Or.inl hHot, ?_⟩
      rintro (hSH | hSC)
      · exact hNotSH hSH
      · exact (Finset.disjoint_left.mp s.lanesDisjoint) hHot (hSpentCold hSC)
  · rintro (⟨hHot | hCold, hNotS⟩ | hNew)
    · have hNotSH : id ∉ spentHot := fun h => hNotS (Or.inl h)
      by_cases hM : id ∈ promote
      · exact Or.inr (Or.inr hM)
      · exact Or.inl (Or.inl ⟨⟨hHot, hNotSH⟩, hM⟩)
    · have hNotSC : id ∉ spentCold := fun h => hNotS (Or.inr h)
      exact Or.inr (Or.inl ⟨hCold, hNotSC⟩)
    · exact Or.inl (Or.inr hNew)

/--
M-05b: Pure promotion (no spends and no creations) changes only the lane assignment
and leaves the logical live UTXO set unchanged.

- **Assumptions:** `hPromote : promote ⊆ s.hot \ ∅`.
- **Proof:** Direct corollary of `dlsStep_live_eq`.
- **Scope limits:** Does not model accumulator proof updates required by promotion.
-/
theorem promotion_preserves_live
    (s : DLSState) (promote : UTXOSet)
    (hPromote : promote ⊆ s.hot \ ∅) :
    (dlsStep s ∅ ∅ promote ∅
      (Finset.empty_subset _) (Finset.empty_subset _)
      hPromote (Finset.disjoint_empty_left _)).live = s.live := by
  rw [dlsStep_live_eq]
  simp

/-! ## M-06: Deterministic Promotion -/

/--
Deterministic consensus rule computing the exact promotion set `M` when advancing
to `nextHeight`: every surviving Hot output that is no longer hot at `nextHeight`
must be promoted to Cold. Miners have no discretion over `M`.
-/
noncomputable def deterministicPromote
    (hot spentHot : UTXOSet) (nextHeight window : Nat)
    (createdAt : OutputId → Nat) : UTXOSet := by
  classical
  exact (hot \ spentHot).filter (fun id => ¬ IsHot nextHeight window createdAt id)

@[simp]
theorem mem_deterministicPromote_iff
    (hot spentHot : UTXOSet) (nextHeight window : Nat)
    (createdAt : OutputId → Nat) (id : OutputId) :
    id ∈ deterministicPromote hot spentHot nextHeight window createdAt ↔
      id ∈ hot ∧ id ∉ spentHot ∧ ¬ IsHot nextHeight window createdAt id := by
  classical
  simp [deterministicPromote, Finset.mem_filter, Finset.mem_sdiff, and_assoc]

theorem deterministicPromote_subset
    (hot spentHot : UTXOSet) (nextHeight window : Nat)
    (createdAt : OutputId → Nat) :
    deterministicPromote hot spentHot nextHeight window createdAt ⊆ hot \ spentHot := by
  intro id h
  have ⟨hh, hns, _⟩ := (mem_deterministicPromote_iff _ _ _ _ _ _).mp h
  exact Finset.mem_sdiff.mpr ⟨hh, hns⟩

/--
M-06: Using `deterministicPromote` at height `h + 1` preserves the exact canonical
Hot/Cold lane classification and `ValidUTXOState` invariant across block transitions.

- **Assumptions:** `s` matches `(hotLane s.live h, coldLane s.live h)`, `0 < window`,
  `hValid : ValidUTXOState s.live h createdAt`, newly created outputs all have
  `createdAt id = h + 1`, and standard `dlsStep` preconditions.
- **Proof:** Extensional equality proving that promoted elements are precisely the
  newly aged outputs, unpromoted hot survivors remain hot, cold survivors remain cold
  (since height only increased), and created outputs at `h + 1` have age `0 < window`.
- **Scope limits:** Assumes intra-block created-and-spent outputs have already been
  resolved into `created` (see M-08 for sequential intra-block execution).
-/
theorem dlsStep_preserves_lane_classification
    (s : DLSState) (h window : Nat) (createdAt : OutputId → Nat)
    (spentHot spentCold created : UTXOSet)
    (hWindowPos : 0 < window)
    (hHotEq : s.hot = hotLane s.live h window createdAt)
    (hColdEq : s.cold = coldLane s.live h window createdAt)
    (hValid : ValidUTXOState s.live h createdAt)
    (hSpentHot : spentHot ⊆ s.hot)
    (hSpentCold : spentCold ⊆ s.cold)
    (hCreatedFresh : Disjoint created s.live)
    (hCreatedHeight : ∀ id ∈ created, createdAt id = h + 1) :
    let promote := deterministicPromote s.hot spentHot (h + 1) window createdAt
    let next := dlsStep s spentHot spentCold promote created
      hSpentHot hSpentCold
      (deterministicPromote_subset s.hot spentHot (h + 1) window createdAt)
      hCreatedFresh
    ValidUTXOState next.live (h + 1) createdAt ∧
    next.hot = hotLane next.live (h + 1) window createdAt ∧
    next.cold = coldLane next.live (h + 1) window createdAt := by
  intro promote next
  have hNextLive : next.live = (s.live \ (spentHot ∪ spentCold)) ∪ created :=
    dlsStep_live_eq s spentHot spentCold promote created
      hSpentHot hSpentCold
      (deterministicPromote_subset s.hot spentHot (h + 1) window createdAt)
      hCreatedFresh
  have hNextValid : ValidUTXOState next.live (h + 1) createdAt := by
    intro id hMem
    rw [hNextLive] at hMem
    rcases Finset.mem_union.mp hMem with hOld | hNew
    · have hOldLive := (Finset.mem_sdiff.mp hOld).1
      have hle := hValid id hOldLive
      omega
    · have heq := hCreatedHeight id hNew
      omega
  have hHotNext : next.hot = hotLane next.live (h + 1) window createdAt := by
    ext id
    rw [mem_hotLane_iff]
    constructor
    · intro hMem
      have hInLive : id ∈ next.live := Finset.mem_union.mpr (Or.inl hMem)
      refine ⟨hInLive, ?_⟩
      change id ∈ ((s.hot \ spentHot) \ promote) ∪ created at hMem
      rcases Finset.mem_union.mp hMem with hSurv | hNew
      · have hSurvHot : id ∈ s.hot := (Finset.mem_sdiff.mp (Finset.mem_sdiff.mp hSurv).1).1
        have hNotSH : id ∉ spentHot := (Finset.mem_sdiff.mp (Finset.mem_sdiff.mp hSurv).1).2
        have hNotProm : id ∉ promote := (Finset.mem_sdiff.mp hSurv).2
        by_contra hNotHotNext
        exact hNotProm ((mem_deterministicPromote_iff _ _ _ _ _ _).mpr
          ⟨hSurvHot, hNotSH, hNotHotNext⟩)
      · have hEq := hCreatedHeight id hNew
        exact ⟨by omega, by omega⟩
    · rintro ⟨hInLive, hHotPred⟩
      rw [hNextLive] at hInLive
      change id ∈ ((s.hot \ spentHot) \ promote) ∪ created
      rcases Finset.mem_union.mp hInLive with hOld | hNew
      · have hOldLive := (Finset.mem_sdiff.mp hOld).1
        have hNotS := (Finset.mem_sdiff.mp hOld).2
        have hNotSH : id ∉ spentHot := fun hs => hNotS (Finset.mem_union.mpr (Or.inl hs))
        have hOldLe : createdAt id ≤ h := hValid id hOldLive
        have hWasHot : IsHot h window createdAt id := by
          refine ⟨hOldLe, ?_⟩
          have := hHotPred.2
          omega
        have hInHot : id ∈ s.hot := by
          rw [hHotEq, mem_hotLane_iff]
          exact ⟨hOldLive, hWasHot⟩
        have hNotProm : id ∉ promote := by
          intro hp
          exact ((mem_deterministicPromote_iff _ _ _ _ _ _).mp hp).2.2 hHotPred
        exact Finset.mem_union.mpr (Or.inl (Finset.mem_sdiff.mpr
          ⟨Finset.mem_sdiff.mpr ⟨hInHot, hNotSH⟩, hNotProm⟩))
      · exact Finset.mem_union.mpr (Or.inr hNew)
  have hColdNext : next.cold = coldLane next.live (h + 1) window createdAt := by
    ext id
    rw [mem_coldLane_iff]
    constructor
    · intro hMem
      have hInLive : id ∈ next.live := Finset.mem_union.mpr (Or.inr hMem)
      refine ⟨hInLive, ?_⟩
      change id ∈ (s.cold \ spentCold) ∪ promote at hMem
      rcases Finset.mem_union.mp hMem with hOldCold | hProm
      · have hInCold : id ∈ s.cold := (Finset.mem_sdiff.mp hOldCold).1
        rw [hColdEq, mem_coldLane_iff] at hInCold
        have hOldLe : createdAt id ≤ h := hValid id hInCold.1
        intro hHotNext
        exact hInCold.2 ⟨hOldLe, by have := hHotNext.2; omega⟩
      · exact ((mem_deterministicPromote_iff _ _ _ _ _ _).mp hProm).2.2
    · rintro ⟨hInLive, hNotHotNext⟩
      have hNotHotMem : id ∉ next.hot := by
        rw [hHotNext, mem_hotLane_iff]
        exact fun ⟨_, hh⟩ => hNotHotNext hh
      rcases Finset.mem_union.mp hInLive with hH | hC
      · exact (hNotHotMem hH).elim
      · exact hC
  exact ⟨hNextValid, hHotNext, hColdNext⟩

/-! ## M-07: Spent Output Exclusion -/

/--
M-07a: Every output spent in either lane during `dlsStep` is absent from `next.live`.

- **Assumptions:** Standard `dlsStep` preconditions.
- **Proof:** Rewrites `next.live` using `dlsStep_live_eq` and uses `hCreatedFresh`
  to show a freshly created output cannot equal any spent live output.
- **Scope limits:** Single DLS block step; multi-step non-reentry is proved in M-09.
-/
theorem dlsStep_spent_excluded
    (s : DLSState) (spentHot spentCold promote created : UTXOSet)
    (hSpentHot : spentHot ⊆ s.hot)
    (hSpentCold : spentCold ⊆ s.cold)
    (hPromote : promote ⊆ s.hot \ spentHot)
    (hCreatedFresh : Disjoint created (s.hot ∪ s.cold)) :
    ∀ id ∈ spentHot ∪ spentCold,
      id ∉ (dlsStep s spentHot spentCold promote created hSpentHot hSpentCold
        hPromote hCreatedFresh).live := by
  intro id hSpent hMem
  rw [dlsStep_live_eq] at hMem
  rcases Finset.mem_union.mp hMem with hSurv | hNew
  · exact (Finset.mem_sdiff.mp hSurv).2 hSpent
  · have hInLive : id ∈ s.hot ∪ s.cold := by
      rcases Finset.mem_union.mp hSpent with hSH | hSC
      · exact Finset.mem_union.mpr (Or.inl (hSpentHot hSH))
      · exact Finset.mem_union.mpr (Or.inr (hSpentCold hSC))
    exact (Finset.disjoint_left.mp hCreatedFresh) hNew hInLive

/--
M-07b: Every newly created output surviving the block appears in `next.hot` and `next.live`.

- **Assumptions:** Standard `dlsStep` preconditions.
- **Proof:** Direct membership in the union defining `next.hot` and `next.live`.
- **Scope limits:** Outputs both created and spent inside the same block are handled in M-08.
-/
theorem dlsStep_created_present
    (s : DLSState) (spentHot spentCold promote created : UTXOSet)
    (hSpentHot : spentHot ⊆ s.hot)
    (hSpentCold : spentCold ⊆ s.cold)
    (hPromote : promote ⊆ s.hot \ spentHot)
    (hCreatedFresh : Disjoint created (s.hot ∪ s.cold)) :
    let next := dlsStep s spentHot spentCold promote created hSpentHot hSpentCold
      hPromote hCreatedFresh
    ∀ id ∈ created, id ∈ next.hot ∧ id ∈ next.live := by
  intro next id hNew
  have hHot : id ∈ next.hot := Finset.mem_union.mpr (Or.inr hNew)
  exact ⟨hHot, Finset.mem_union.mpr (Or.inl hHot)⟩

/-! ## M-08: Historical OutPoint Uniqueness & Sequential Intra-Block Execution -/

/--
A UTXO ledger state paired with the monotonic set of all OutPoints ever created.
-/
structure HistoryState where
  live : UTXOSet
  everCreated : UTXOSet
  live_subset : live ⊆ everCreated

/--
A wire-level transaction represented as ordered lists so duplicate inputs and
duplicate outputs can be explicitly rejected prior to set conversion.
-/
structure RawTx where
  inputs : List OutputId
  outputs : List OutputId
  deriving DecidableEq, Repr

/--
Transaction validity against `HistoryState`:
1. No duplicate inputs (`Nodup`).
2. No duplicate outputs (`Nodup`).
3. Every input is currently live.
4. Every output OutPoint is globally fresh (never previously created).
-/
structure ValidRawTx (st : HistoryState) (tx : RawTx) : Prop where
  inputs_nodup : tx.inputs.Nodup
  outputs_nodup : tx.outputs.Nodup
  inputs_live : tx.inputs.toFinset ⊆ st.live
  outputs_fresh : Disjoint tx.outputs.toFinset st.everCreated

/--
Single-transaction transition updating both `live` and `everCreated`.
-/
def stepRawTx (st : HistoryState) (tx : RawTx) : HistoryState where
  live := (st.live \ tx.inputs.toFinset) ∪ tx.outputs.toFinset
  everCreated := st.everCreated ∪ tx.outputs.toFinset
  live_subset := by
    intro id hMem
    rcases Finset.mem_union.mp hMem with hOld | hNew
    · exact Finset.mem_union.mpr (Or.inl (st.live_subset (Finset.mem_sdiff.mp hOld).1))
    · exact Finset.mem_union.mpr (Or.inr hNew)

/--
M-08a: `everCreated` grows monotonically across every transaction step.

- **Assumptions:** None.
- **Proof:** Left subset of union.
- **Scope limits:** Concrete txid uniqueness still relies on collision resistance of the
  transaction hash function and consensus rules enforcing unique coinbase OutPoints.
-/
theorem historical_outpoint_monotonic (st : HistoryState) (tx : RawTx) :
    st.everCreated ⊆ (stepRawTx st tx).everCreated :=
  Finset.subset_union_left

/--
M-08b: Sequential validity of a list of transactions inside a block.
Later transactions observe the exact state produced by earlier transactions,
so deterministic intra-block dependencies (child spending parent output) are supported
while duplicate spends and duplicate OutPoints are rejected.
-/
inductive ValidTxList : HistoryState → List RawTx → Prop where
  | nil (st : HistoryState) : ValidTxList st []
  | cons {st : HistoryState} {tx : RawTx} {txs : List RawTx} :
      ValidRawTx st tx →
      ValidTxList (stepRawTx st tx) txs →
      ValidTxList st (tx :: txs)

/--
Deterministic sequential execution of a list of transactions in protocol order.
-/
def applyTxList : HistoryState → List RawTx → HistoryState
  | st, [] => st
  | st, tx :: txs => applyTxList (stepRawTx st tx) txs

/--
M-08c: `everCreated` is monotonic across an entire block (any transaction list).
-/
theorem applyTxList_everCreated_mono (st : HistoryState) (txs : List RawTx) :
    st.everCreated ⊆ (applyTxList st txs).everCreated := by
  induction txs generalizing st with
  | nil => exact Finset.Subset.rfl
  | cons tx rest ih =>
    exact Finset.Subset.trans (historical_outpoint_monotonic st tx) (ih (stepRawTx st tx))

/--
M-08d: Intra-block created-and-spent outputs (parent `tx1` creates `id`, child `tx2`
spends `id` in the same block) are absent from the resulting live set yet permanently
recorded in `everCreated` so they can never be re-created later.

- **Assumptions:** `tx1` and `tx2` are sequentially valid (`ValidRawTx st tx1`,
  `ValidRawTx (stepRawTx st tx1) tx2`), `id ∈ tx1.outputs`, `id ∈ tx2.inputs`.
- **Proof:** Direct tracking of `stepRawTx` membership plus freshness of `tx2.outputs`
  against `(stepRawTx st tx1).everCreated`.
- **Scope limits:** Order-dependent: reversing `[tx1, tx2]` to `[tx2, tx1]` fails
  `ValidRawTx.inputs_live` unless `id` was already live prior to the block.
-/
theorem created_and_spent_intrablock_absent
    (st : HistoryState) (tx1 tx2 : RawTx) (id : OutputId)
    (_h1 : ValidRawTx st tx1)
    (h2 : ValidRawTx (stepRawTx st tx1) tx2)
    (hCreated : id ∈ tx1.outputs)
    (hSpent : id ∈ tx2.inputs) :
    let stFinal := applyTxList st [tx1, tx2]
    id ∈ stFinal.everCreated ∧ id ∉ stFinal.live := by
  intro stFinal
  have hCreatedMem : id ∈ tx1.outputs.toFinset := List.mem_toFinset.mpr hCreated
  have hSpentMem : id ∈ tx2.inputs.toFinset := List.mem_toFinset.mpr hSpent
  have hInEver1 : id ∈ (stepRawTx st tx1).everCreated :=
    Finset.mem_union.mpr (Or.inr hCreatedMem)
  have hInEver2 : id ∈ stFinal.everCreated :=
    Finset.mem_union.mpr (Or.inl hInEver1)
  have hNotLive2 : id ∉ stFinal.live := by
    intro hLive
    change id ∈ ((stepRawTx st tx1).live \ tx2.inputs.toFinset) ∪ tx2.outputs.toFinset at hLive
    rcases Finset.mem_union.mp hLive with hRem | hNew2
    · exact (Finset.mem_sdiff.mp hRem).2 hSpentMem
    · exact (Finset.disjoint_left.mp h2.outputs_fresh) hNew2 hInEver1
  exact ⟨hInEver2, hNotLive2⟩

/--
M-08e: A concrete valid `RawTx` cannot share an output ID with any input it consumes,
nor can a block with a duplicate output ID pass `ValidTxList`.
-/
theorem validRawTx_outputs_disjoint_inputs
    (st : HistoryState) (tx : RawTx) (h : ValidRawTx st tx) :
    Disjoint tx.outputs.toFinset tx.inputs.toFinset := by
  apply Finset.disjoint_left.mpr
  intro id hOut hIn
  have hEver : id ∈ st.everCreated := st.live_subset (h.inputs_live hIn)
  exact (Finset.disjoint_left.mp h.outputs_fresh) hOut hEver

/-! ## M-09: Double-Spend Prevention -/

/--
Reflexive-transitive closure of valid single-transaction transitions.
-/
inductive ReachableFrom : HistoryState → HistoryState → Prop where
  | refl (st : HistoryState) : ReachableFrom st st
  | step {st₀ st₁ st₂ : HistoryState} {tx : RawTx} :
      ReachableFrom st₀ st₁ →
      ValidRawTx st₁ tx →
      st₂ = stepRawTx st₁ tx →
      ReachableFrom st₀ st₂

theorem reachableFrom_trans {st₀ st₁ st₂ : HistoryState}
    (h1 : ReachableFrom st₀ st₁) (h2 : ReachableFrom st₁ st₂) :
    ReachableFrom st₀ st₂ := by
  induction h2 with
  | refl => exact h1
  | step _ hTx heq ih => exact ReachableFrom.step ih hTx heq

/--
Every sequentially valid transaction list yields a `ReachableFrom` transition.
-/
theorem reachable_of_validTxList {st : HistoryState} {txs : List RawTx}
    (h : ValidTxList st txs) : ReachableFrom st (applyTxList st txs) := by
  induction h with
  | nil st => exact ReachableFrom.refl st
  | cons hTx _ ih =>
    exact reachableFrom_trans
      (ReachableFrom.step (ReachableFrom.refl _) hTx rfl) ih

/--
M-09a: Once an OutPoint has been created and is no longer live (i.e., spent),
it remains in `everCreated` and absent from `live` in EVERY future reachable state.

- **Assumptions:** `id ∈ st.everCreated`, `id ∉ st.live`, and `ReachableFrom st st'`.
- **Proof:** Induction on `ReachableFrom`; each valid step keeps `everCreated` monotonic,
  keeps absent elements out of `live \ inputs`, and rejects re-creation via `outputs_fresh`.
- **Scope limits:** Holds along any single valid chain history. Fork/reorg replacement
  is modeled separately in Phase 5 (M-17) and PoW chain finality in Phase 7 (M-19).
-/
theorem spent_never_reenters_live
    {st st' : HistoryState} (hReach : ReachableFrom st st') (id : OutputId)
    (hEver : id ∈ st.everCreated) (hDead : id ∉ st.live) :
    id ∈ st'.everCreated ∧ id ∉ st'.live := by
  induction hReach with
  | refl => exact ⟨hEver, hDead⟩
  | step _ hValid heq ih =>
    subst heq
    refine ⟨Finset.mem_union.mpr (Or.inl ih.1), ?_⟩
    intro hLive
    change id ∈ (_ \ _) ∪ _ at hLive
    rcases Finset.mem_union.mp hLive with hRem | hNew
    · exact ih.2 (Finset.mem_sdiff.mp hRem).1
    · exact (Finset.disjoint_left.mp hValid.outputs_fresh) hNew ih.1

/--
M-09b (Double-Spend Prevention): Once `id` is spent by a valid transaction `tx1`
transitioning `st₀ → stepRawTx st₀ tx1`, NO valid transaction `tx2` at ANY later
reachable state `st₂` on that chain can consume `id` as an input.

- **Assumptions:** `ValidRawTx st₀ tx1`, `id ∈ tx1.inputs`, `ReachableFrom (stepRawTx st₀ tx1) st₂`,
  and `ValidRawTx st₂ tx2`.
- **Proof:** Shows `id` is in `everCreated` and absent from `live` immediately after `tx1`
  (using `validRawTx_outputs_disjoint_inputs` and `inputs_live`), applies
  `spent_never_reenters_live`, and contradicts `tx2.inputs_live`.
- **Scope limits:** Protects against double-spends within a single canonical history.
  Preventing double-spends across competing forks requires PoW chain selection (M-19).
-/
theorem no_double_spend_after_spend
    {st₀ st₂ : HistoryState} {tx1 tx2 : RawTx} {id : OutputId}
    (h1 : ValidRawTx st₀ tx1)
    (hSpent1 : id ∈ tx1.inputs)
    (hReach : ReachableFrom (stepRawTx st₀ tx1) st₂)
    (h2 : ValidRawTx st₂ tx2) :
    id ∉ tx2.inputs := by
  have hInMem1 : id ∈ tx1.inputs.toFinset := List.mem_toFinset.mpr hSpent1
  have hEver1 : id ∈ (stepRawTx st₀ tx1).everCreated :=
    Finset.mem_union.mpr (Or.inl (st₀.live_subset (h1.inputs_live hInMem1)))
  have hDead1 : id ∉ (stepRawTx st₀ tx1).live := by
    intro hLive
    change id ∈ (st₀.live \ tx1.inputs.toFinset) ∪ tx1.outputs.toFinset at hLive
    rcases Finset.mem_union.mp hLive with hRem | hNew
    · exact (Finset.mem_sdiff.mp hRem).2 hInMem1
    · exact (Finset.disjoint_left.mp (validRawTx_outputs_disjoint_inputs st₀ tx1 h1)) hNew hInMem1
  have ⟨_, hDead2⟩ := spent_never_reenters_live hReach id hEver1 hDead1
  intro hSpent2
  exact hDead2 (h2.inputs_live (List.mem_toFinset.mpr hSpent2))

end UPOW
