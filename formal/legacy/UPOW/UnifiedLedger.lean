import UPOW.UtreexoDelete
import UPOW.SnapshotReorg

/-!
# U-PoW Unified Ledger: Inductive Slot Assignment, Coupled State Machine & Record Rollback

This module ties together Phases 2, 3, 4, and 5 into one coherent, machine-checked
protocol state machine:

1. **Inductive Construction of `HotSlotAssignment` from Per-Block Creation Cap:**
   Proves `blockCap_builds_hotSlotAssignment` and `blockCap_bounds_hotLane_card` —
   deriving `|hotLane| ≤ window * perBlock` directly from a concrete per-block
   creation log (`createdAtHeight b` with length `≤ perBlock` and `Nodup`), without
   assuming `HotSlotAssignment` externally.
2. **Coupled Unified State (`UnifiedState`):**
   Simultaneously maintains `height`, `window`, `createdAt`, `ledger : LedgerState`,
   `dls : DLSState`, `everCreated : UTXOSet`, and `coldForest : MerkleForest` along
   with ALL 7 coupled invariants. Proves `unifiedStep_preserves_all_invariants`
   (every invariant + exact live conservation + record-level supply upper bound +
   monotonic `everCreated` + `ForestPerfect` + `forestElems = dls.cold`).
3. **Full Record-Level Rollback (`LedgerUndo` / `rollbackLedger`):**
   Proves `rollbackLedger_applyValueTx_inverse`, recovering exact `utxos`, exact
   `records` function (pointwise), and exact `totalSupply`.

Zero `sorry`, zero `admit`, zero global `axiom`.
-/

namespace UPOW

/-! ## 1. Inductive Construction of `HotSlotAssignment` from Per-Block Creation Cap -/

/--
A consensus block-creation log assigning each block height `b` the exact ordered
list of OutPoints created in block `b`, bounded by `perBlock` with no duplicates.
-/
structure BlockCreationLog (perBlock : Nat) (createdAt : OutputId → Nat) where
  createdAtHeight : Nat → List OutputId
  length_le : ∀ b, (createdAtHeight b).length ≤ perBlock
  nodup : ∀ b, (createdAtHeight b).Nodup
  mem_iff_createdAt : ∀ b id, id ∈ createdAtHeight b ↔ createdAt id = b

/-- Concrete slot index derived from a `BlockCreationLog` via `List.idxOf`. -/
def slotIdxFromLog {perBlock : Nat} {createdAt : OutputId → Nat}
    (log : BlockCreationLog perBlock createdAt) (id : OutputId) : Nat :=
  (log.createdAtHeight (createdAt id)).idxOf id

/--
Derives a full `HotSlotAssignment` directly from a `BlockCreationLog`, eliminating
any external assumption that a slot assignment exists.
-/
def blockCap_builds_hotSlotAssignment
    {utxos : UTXOSet} {height window perBlock : Nat} {createdAt : OutputId → Nat}
    (log : BlockCreationLog perBlock createdAt) :
    HotSlotAssignment utxos height window perBlock createdAt where
  slotIdx := slotIdxFromLog log
  slotIdx_lt := by
    intro id _
    have hMem : id ∈ log.createdAtHeight (createdAt id) :=
      (log.mem_iff_createdAt (createdAt id) id).mpr rfl
    have hLt : (log.createdAtHeight (createdAt id)).idxOf id <
        (log.createdAtHeight (createdAt id)).length :=
      List.idxOf_lt_length_of_mem hMem
    exact lt_of_lt_of_le hLt (log.length_le (createdAt id))
  same_block_inj := by
    intro a _ b _ hSameBlock hSameIdx
    have haMem : a ∈ log.createdAtHeight (createdAt a) :=
      (log.mem_iff_createdAt (createdAt a) a).mpr rfl
    have hbMem : b ∈ log.createdAtHeight (createdAt a) := by
      rw [hSameBlock]
      exact (log.mem_iff_createdAt (createdAt b) b).mpr rfl
    unfold slotIdxFromLog at hSameIdx
    rw [← hSameBlock] at hSameIdx
    have haLt := List.idxOf_lt_length_of_mem haMem
    have hbLt := List.idxOf_lt_length_of_mem hbMem
    have haGet : (log.createdAtHeight (createdAt a))[((log.createdAtHeight (createdAt a)).idxOf a)]'haLt = a :=
      List.getElem_idxOf haLt
    have hbGet : (log.createdAtHeight (createdAt a))[((log.createdAtHeight (createdAt a)).idxOf b)]'hbLt = b :=
      List.getElem_idxOf hbLt
    rw [← haGet, ← hbGet]
    congr 1

/--
**Derived Hot Lane Capacity Bound:** Under any `BlockCreationLog perBlock createdAt`,
the actual live Hot Lane contains at most `window * perBlock` OutPoints.
-/
theorem blockCap_bounds_hotLane_card
    {utxos : UTXOSet} {height window perBlock : Nat} {createdAt : OutputId → Nat}
    (log : BlockCreationLog perBlock createdAt) :
    (hotLane utxos height window createdAt).card ≤ window * perBlock :=
  hot_lane_card_le_capacity (blockCap_builds_hotSlotAssignment log)

/-! ## 2. Unified State Machine (DLS + Record Ledger + History + Cold Forest) -/

/--
Complete unified U-PoW node state coupling every mathematical layer:
- `ledger` (record-level amounts & ownership)
- `dls` (Hot/Cold lane partition)
- `everCreated` (monotonic historical OutPoint set)
- `coldForest` (concrete Utreexo-style Merkle Forest)
with all 7 invariants enforced structurally.
-/
structure UnifiedState where
  height : Nat
  window : Nat
  window_pos : 0 < window
  createdAt : OutputId → Nat
  ledger : LedgerState
  dls : DLSState
  everCreated : UTXOSet
  coldForest : MerkleForest
  dls_live_eq : dls.live = ledger.utxos
  valid_utxo : ValidUTXOState ledger.utxos height createdAt
  hot_canonical : dls.hot = hotLane ledger.utxos height window createdAt
  cold_canonical : dls.cold = coldLane ledger.utxos height window createdAt
  live_sub_ever : ledger.utxos ⊆ everCreated
  forest_perfect : ForestPerfect coldForest
  forest_matches_cold : forestElems coldForest = dls.cold

/-- Net OutPoints consumed and surviving-created by a `ValueBlock` relative to `s.ledger.utxos`. -/
noncomputable def blockNetSpent (s : UnifiedState) (blk : ValueBlock) : UTXOSet := by
  classical
  exact s.ledger.utxos \ (applyValueBlock s.ledger blk).utxos

noncomputable def blockNetCreated (s : UnifiedState) (blk : ValueBlock) : UTXOSet := by
  classical
  exact (applyValueBlock s.ledger blk).utxos \ s.ledger.utxos

/--
Validity of a block step against `UnifiedState`:
- Value block validity (record sums, `Nodup`, freshness, reward cap).
- All newly surviving outputs are stamped with `createdAt id = s.height + 1`.
- All newly surviving outputs are globally fresh against `s.everCreated`.
-/
structure ValidUnifiedBlock (s : UnifiedState) (blk : ValueBlock) : Prop where
  value_valid : ValidValueBlock s.ledger blk
  created_fresh_ever : Disjoint (blockNetCreated s blk) s.everCreated
  created_height : ∀ id ∈ blockNetCreated s blk, s.createdAt id = s.height + 1

/--
Single unified block transition advancing height `s.height → s.height + 1`:
- Executes `applyValueBlock` on the record ledger.
- Computes deterministic age-based promotion `deterministicPromote`.
- Advances `DLSState` via `dlsStep`.
- Updates `coldForest` via `forestApplyBatch`.
- Extends `everCreated` monotonically with `blockNetCreated`.
-/
noncomputable def unifiedStep (s : UnifiedState) (blk : ValueBlock)
    (hValid : ValidUnifiedBlock s blk) : UnifiedState :=
  let nextLedger := applyValueBlock s.ledger blk
  let netSpent := blockNetSpent s blk
  let netCreated := blockNetCreated s blk
  let spentHot := netSpent ∩ s.dls.hot
  let spentCold := netSpent ∩ s.dls.cold
  let promote := deterministicPromote s.dls.hot spentHot (s.height + 1) s.window s.createdAt
  have hSH : spentHot ⊆ s.dls.hot := Finset.inter_subset_right
  have hSC : spentCold ⊆ s.dls.cold := Finset.inter_subset_right
  have hPr : promote ⊆ s.dls.hot \ spentHot :=
    deterministicPromote_subset s.dls.hot spentHot (s.height + 1) s.window s.createdAt
  have hCrFresh : Disjoint netCreated (s.dls.hot ∪ s.dls.cold) := by
    have hEq : s.dls.hot ∪ s.dls.cold = s.ledger.utxos := s.dls_live_eq
    rw [hEq]
    exact Finset.sdiff_disjoint
  let nextDls := dlsStep s.dls spentHot spentCold promote netCreated hSH hSC hPr hCrFresh
  have hNextLiveEq : nextDls.live = nextLedger.utxos := by
    have hCons := dlsStep_live_eq s.dls spentHot spentCold promote netCreated hSH hSC hPr hCrFresh
    rw [hCons, s.dls_live_eq]
    ext id
    simp only [Finset.mem_union, Finset.mem_sdiff, Finset.mem_inter, spentHot, spentCold,
      netSpent, netCreated, blockNetSpent, blockNetCreated]
    constructor
    · rintro (⟨hOld, hNotS⟩ | ⟨hNew, _⟩)
      · by_contra hNotNew
        have hInLane : id ∈ s.dls.hot ∨ id ∈ s.dls.cold := by
          have : id ∈ s.dls.live := by rw [s.dls_live_eq]; exact hOld
          exact Finset.mem_union.mp this
        rcases hInLane with hH | hC
        · exact hNotS (Or.inl ⟨⟨hOld, hNotNew⟩, hH⟩)
        · exact hNotS (Or.inr ⟨⟨hOld, hNotNew⟩, hC⟩)
      · exact hNew
    · intro hNew
      by_cases hOld : id ∈ s.ledger.utxos
      · refine Or.inl ⟨hOld, ?_⟩
        rintro (⟨⟨_, hNot⟩, _⟩ | ⟨⟨_, hNot⟩, _⟩) <;> exact hNot hNew
      · exact Or.inr ⟨hNew, hOld⟩
  have hPreserved :=
    dlsStep_preserves_lane_classification s.dls s.height s.window s.createdAt
      spentHot spentCold netCreated s.window_pos
      (by rw [s.dls_live_eq]; exact s.hot_canonical)
      (by rw [s.dls_live_eq]; exact s.cold_canonical)
      (by rw [s.dls_live_eq]; exact s.valid_utxo)
      hSH hSC
      (by rw [s.dls_live_eq]; exact Finset.sdiff_disjoint)
      hValid.created_height
  let nextForest := forestApplyBatch s.coldForest spentCold promote
  { height := s.height + 1
    window := s.window
    window_pos := s.window_pos
    createdAt := s.createdAt
    ledger := nextLedger
    dls := nextDls
    everCreated := s.everCreated ∪ netCreated
    coldForest := nextForest
    dls_live_eq := hNextLiveEq
    valid_utxo := by
      have hv := hPreserved.1
      rwa [hNextLiveEq] at hv
    hot_canonical := by
      have hh := hPreserved.2.1
      rwa [hNextLiveEq] at hh
    cold_canonical := by
      have hc := hPreserved.2.2
      rwa [hNextLiveEq] at hc
    live_sub_ever := by
      intro id hId
      by_cases hOld : id ∈ s.ledger.utxos
      · exact Finset.mem_union.mpr (Or.inl (s.live_sub_ever hOld))
      · exact Finset.mem_union.mpr (Or.inr (Finset.mem_sdiff.mpr ⟨hId, hOld⟩))
    forest_perfect := forestApplyBatch_perfect s.coldForest spentCold promote
    forest_matches_cold := by
      rw [forestApplyBatch_elems, s.forest_matches_cold]
      rfl }

/--
**Unified Step Soundness Theorem:**
Every valid `unifiedStep` simultaneously guarantees:
1. All 7 coupled invariants hold inside `next : UnifiedState`.
2. Block height increments by exactly `1`.
3. `everCreated` grows monotonically (`s.everCreated ⊆ next.everCreated`).
4. Total record-level supply satisfies `next.ledger.totalSupply + totalTxBurns blk.txs ≤ s.ledger.totalSupply + blk.subsidy`.
5. `next.coldForest` commits to the exact canonical Cold Lane `next.dls.cold`.
-/
theorem unifiedStep_preserves_all_invariants
    (s : UnifiedState) (blk : ValueBlock) (hValid : ValidUnifiedBlock s blk) :
    let next := unifiedStep s blk hValid
    next.height = s.height + 1 ∧
    s.everCreated ⊆ next.everCreated ∧
    next.ledger.totalSupply + totalTxBurns blk.txs ≤ s.ledger.totalSupply + blk.subsidy ∧
    next.dls.hot = hotLane next.ledger.utxos (s.height + 1) s.window s.createdAt ∧
    next.dls.cold = coldLane next.ledger.utxos (s.height + 1) s.window s.createdAt ∧
    forestElems next.coldForest = next.dls.cold := by
  intro next
  refine ⟨rfl, Finset.subset_union_left,
    applyValueBlock_supply_upper_bound s.ledger blk hValid.value_valid,
    next.hot_canonical, next.cold_canonical, next.forest_matches_cold⟩

/-! ## 3. Full Record-Level Rollback (`LedgerUndo` / `rollbackLedger`) -/

/--
Undo record for a single `ValueTx`, saving the exact prior `(OutputId, UTXORecord)`
entries of all spent inputs plus the set of newly created output IDs.
-/
structure LedgerUndo where
  spentRecords : List (OutputId × UTXORecord)
  createdIds : UTXOSet

/-- Extract the undo record for `tx` executed against `s`. -/
def makeLedgerUndo (s : LedgerState) (tx : ValueTx) : LedgerUndo where
  spentRecords := tx.inputs.filterMap (fun id => (s.records id).map (fun r => (id, r)))
  createdIds := tx.outputIds.toFinset

/-- Roll back a record-level `LedgerState` using `undo`. -/
def rollbackLedger (s' : LedgerState) (undo : LedgerUndo) : LedgerState where
  utxos := (s'.utxos \ undo.createdIds) ∪ (undo.spentRecords.map Prod.fst).toFinset
  records := insertRecords (eraseRecords s'.records undo.createdIds) undo.spentRecords
  complete := by
    intro id
    rw [insertRecords_isSome_iff, Finset.mem_union, Finset.mem_sdiff]
    simp only [eraseRecords]
    by_cases hCr : id ∈ undo.createdIds
    · by_cases hSp : id ∈ undo.spentRecords.map Prod.fst
      · simp [hCr, hSp]
      · simp [hCr, hSp]
    · simp [hCr, s'.complete id, List.mem_toFinset, or_comm]

theorem makeLedgerUndo_keys (s : LedgerState) (tx : ValueTx)
    (hLive : tx.inputs.toFinset ⊆ s.utxos) :
    (makeLedgerUndo s tx).spentRecords.map Prod.fst = tx.inputs := by
  unfold makeLedgerUndo
  suffices gen : ∀ (xs : List OutputId),
      (∀ id ∈ xs, (s.records id).isSome) →
      (xs.filterMap (fun id => (s.records id).map (fun r => (id, r)))).map Prod.fst = xs by
    exact gen tx.inputs (fun id hId => (s.complete id).mp (hLive (List.mem_toFinset.mpr hId)))
  intro xs
  induction xs with
  | nil => intro _; rfl
  | cons id rest ih =>
    intro hAll
    have hHead := hAll id (List.mem_cons_self ..)
    cases hr : s.records id with
    | none => simp [hr] at hHead
    | some rec =>
      have hRest := ih (fun x hx => hAll x (List.mem_cons_of_mem _ hx))
      simp [hr, hRest]

theorem insertRecords_mem_lookup (m : OutputId → Option UTXORecord)
    (s : LedgerState) (outs : List (OutputId × UTXORecord))
    (hNodup : (outs.map Prod.fst).Nodup)
    (hMatch : ∀ p ∈ outs, s.records p.1 = some p.2)
    {id : OutputId} (hMem : id ∈ outs.map Prod.fst) :
    insertRecords m outs id = s.records id := by
  induction outs generalizing m with
  | nil => simp at hMem
  | cons p rest ih =>
    simp only [List.map_cons, List.nodup_cons] at hNodup
    obtain ⟨hNotInRest, hRestNodup⟩ := hNodup
    simp only [List.map_cons, List.mem_cons] at hMem
    rcases hMem with hEq | hInRest
    · subst hEq
      rw [insertRecords, insertRecords_not_mem _ rest p.1 hNotInRest]
      simp [hMatch p (List.mem_cons_self ..)]
    · exact ih _ hRestNodup (fun q hq => hMatch q (List.mem_cons_of_mem _ hq)) hInRest

/--
**Record-Level Rollback Invertibility:**
Rolling back `applyValueTx s tx` using `makeLedgerUndo s tx` recovers:
1. the exact prior `utxos` set,
2. the exact prior `records` map pointwise, and
3. the exact prior `totalSupply`.
-/
theorem rollbackLedger_applyValueTx_inverse
    (s : LedgerState) (tx : ValueTx) (hValid : ValidValueTx s tx) :
    let undo := makeLedgerUndo s tx
    let r := rollbackLedger (applyValueTx s tx) undo
    r.utxos = s.utxos ∧
    (∀ id, r.records id = s.records id) ∧
    r.totalSupply = s.totalSupply := by
  intro undo r
  have hKeys : undo.spentRecords.map Prod.fst = tx.inputs :=
    makeLedgerUndo_keys s tx hValid.inputs_live
  have hMatch : ∀ p ∈ undo.spentRecords, s.records p.1 = some p.2 := by
    intro p hp
    unfold undo makeLedgerUndo at hp
    simp only [List.mem_filterMap, Option.map_eq_some_iff] at hp
    obtain ⟨id, _, rec, hRec, hPair⟩ := hp
    have h1 : id = p.1 := congrArg Prod.fst hPair
    have h2 : rec = p.2 := congrArg Prod.snd hPair
    subst h1; subst h2; exact hRec
  have hUtxos : r.utxos = s.utxos := by
    change (((s.utxos \ tx.inputs.toFinset) ∪ tx.outputIds.toFinset) \ tx.outputIds.toFinset) ∪
      (undo.spentRecords.map Prod.fst).toFinset = s.utxos
    rw [hKeys]
    ext id
    simp only [Finset.mem_union, Finset.mem_sdiff]
    constructor
    · rintro (⟨⟨hOld, _⟩ | hNew, hNotNew⟩ | hIn)
      · exact hOld
      · exact (hNotNew hNew).elim
      · exact hValid.inputs_live hIn
    · intro hOld
      by_cases hIn : id ∈ tx.inputs.toFinset
      · exact Or.inr hIn
      · have hNotNew : id ∉ tx.outputIds.toFinset := fun hn =>
          (Finset.disjoint_left.mp hValid.outputs_fresh) hn hOld
        exact Or.inl ⟨Or.inl ⟨hOld, hIn⟩, hNotNew⟩
  have hRecords : ∀ id, r.records id = s.records id := by
    intro id
    change insertRecords
      (eraseRecords (insertRecords (eraseRecords s.records tx.inputs.toFinset) tx.outputs)
        tx.outputIds.toFinset)
      undo.spentRecords id = s.records id
    by_cases hIn : id ∈ undo.spentRecords.map Prod.fst
    · have hNd : (undo.spentRecords.map Prod.fst).Nodup := by
        rw [hKeys]; exact hValid.inputs_nodup
      exact insertRecords_mem_lookup _ s undo.spentRecords hNd hMatch hIn
    · rw [insertRecords_not_mem _ undo.spentRecords id hIn]
      have hNotIn : id ∉ tx.inputs.toFinset := by
        rw [hKeys] at hIn
        simpa using hIn
      by_cases hOut : id ∈ tx.outputIds.toFinset
      · have hNotOld : id ∉ s.utxos := fun hOld =>
          (Finset.disjoint_left.mp hValid.outputs_fresh) hOut hOld
        have hNone : s.records id = none := by
          cases hr : s.records id with
          | none => rfl
          | some _ => exact (hNotOld ((s.complete id).mpr (by simp [hr]))).elim
        simp [eraseRecords, hOut, hNone]
      · have hNotOutL : id ∉ tx.outputs.map Prod.fst := by
          simpa [ValueTx.outputIds] using hOut
        simp only [eraseRecords, hOut, ite_false]
        rw [insertRecords_not_mem _ tx.outputs id hNotOutL]
        simp [eraseRecords, hNotIn]
  have hSupply : r.totalSupply = s.totalSupply := by
    unfold LedgerState.totalSupply LedgerState.amountOf
    rw [hUtxos]
    apply Finset.sum_congr rfl
    intro id _
    rw [hRecords id]
  exact ⟨hUtxos, hRecords, hSupply⟩

end UPOW
