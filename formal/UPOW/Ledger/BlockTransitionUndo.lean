import Mathlib.Tactic
import UPOW.Ledger.TxAccounting

namespace UPOW.Ledger

abbrev UtxoFn := LedgerOutPoint → Option LedgerUtxoRecord

def utxoSet (s : UtxoFn) (op : LedgerOutPoint) (v : Option LedgerUtxoRecord) : UtxoFn :=
  fun k => if k == op then v else s k

def utxoDeleteAll (s : UtxoFn) : List LedgerOutPoint → UtxoFn
  | [] => s
  | op :: rest => utxoDeleteAll (utxoSet s op none) rest

def utxoInsertAll (s : UtxoFn) : List (LedgerOutPoint × LedgerUtxoRecord) → UtxoFn
  | [] => s
  | (op, rec) :: rest => utxoInsertAll (utxoSet s op (some rec)) rest

structure PureTip where
  blockId : List UInt8
  height : Nat
  timestamp : Nat
  daaElapsed : Nat
  daaMtp : Nat
  deriving DecidableEq, Repr

structure PureChainState where
  utxos : UtxoFn
  tip : PureTip
  totalMinted : Nat
  totalBurned : Nat

structure PureBlockDelta where
  prevTip : PureTip
  newTip : PureTip
  prevMinted : Nat
  prevBurned : Nat
  mintedDelta : Nat
  burnedDelta : Nat
  spent : List (LedgerOutPoint × LedgerUtxoRecord)
  created : List (LedgerOutPoint × LedgerUtxoRecord)

def applyBlockDelta (st : PureChainState) (d : PureBlockDelta) : PureChainState :=
  let u1 := utxoDeleteAll st.utxos (d.spent.map Prod.fst)
  let u2 := utxoInsertAll u1 d.created
  { utxos := u2
    tip := d.newTip
    totalMinted := st.totalMinted + d.mintedDelta
    totalBurned := st.totalBurned + d.burnedDelta }

def applyBlockUndo (st : PureChainState) (d : PureBlockDelta) : PureChainState :=
  let u1 := utxoDeleteAll st.utxos (d.created.map Prod.fst)
  let u2 := utxoInsertAll u1 d.spent
  { utxos := u2
    tip := d.prevTip
    totalMinted := d.prevMinted
    totalBurned := d.prevBurned }

private theorem utxoDeleteAll_lookup_not_mem (s : UtxoFn) (keys : List LedgerOutPoint)
    (k : LedgerOutPoint) (hNot : k ∉ keys) :
    utxoDeleteAll s keys k = s k := by
  induction keys generalizing s with
  | nil => rfl
  | cons h t ih =>
      simp only [List.mem_cons, not_or] at hNot
      rw [utxoDeleteAll, ih (utxoSet s h none) hNot.2]
      unfold utxoSet
      simp [hNot.1]

private theorem utxoDeleteAll_lookup_mem (s : UtxoFn) (keys : List LedgerOutPoint)
    (k : LedgerOutPoint) (hMem : k ∈ keys) :
    utxoDeleteAll s keys k = none := by
  induction keys generalizing s with
  | nil => cases hMem
  | cons h t ih =>
      simp only [utxoDeleteAll]
      by_cases hInT : k ∈ t
      · exact ih (utxoSet s h none) hInT
      · have hEq : k = h := by
          cases hMem with
          | head => rfl
          | tail _ hm => exact False.elim (hInT hm)
        subst hEq
        rw [utxoDeleteAll_lookup_not_mem _ t k hInT]
        unfold utxoSet
        simp

private theorem utxoInsertAll_lookup_not_mem (s : UtxoFn)
    (entries : List (LedgerOutPoint × LedgerUtxoRecord))
    (k : LedgerOutPoint) (hNot : k ∉ entries.map Prod.fst) :
    utxoInsertAll s entries k = s k := by
  induction entries generalizing s with
  | nil => rfl
  | cons p rest ih =>
      simp only [List.map_cons, List.mem_cons, not_or] at hNot
      rw [utxoInsertAll, ih (utxoSet s p.1 (some p.2)) hNot.2]
      unfold utxoSet
      simp [hNot.1]

private theorem utxoInsertAll_lookup_mem (s : UtxoFn)
    (entries : List (LedgerOutPoint × LedgerUtxoRecord))
    (k : LedgerOutPoint) (v : LedgerUtxoRecord)
    (hNodup : (entries.map Prod.fst).Nodup)
    (hMem : (k, v) ∈ entries) :
    utxoInsertAll s entries k = some v := by
  induction entries generalizing s with
  | nil => cases hMem
  | cons p rest ih =>
      simp only [List.map_cons, List.nodup_cons] at hNodup
      obtain ⟨hNotIn, hRestNodup⟩ := hNodup
      simp only [utxoInsertAll]
      cases hMem with
      | head =>
          rw [utxoInsertAll_lookup_not_mem _ rest k hNotIn]
          unfold utxoSet
          simp
      | tail _ hm =>
          exact ih (utxoSet s p.1 (some p.2)) hRestNodup hm

theorem applyUndo_after_applyDelta (st : PureChainState) (d : PureBlockDelta)
    (hPrevTip : d.prevTip = st.tip)
    (hPrevMinted : d.prevMinted = st.totalMinted)
    (hPrevBurned : d.prevBurned = st.totalBurned)
    (hSpentNodup : (d.spent.map Prod.fst).Nodup)
    (hSpentLive : ∀ p ∈ d.spent, st.utxos p.1 = some p.2)
    (hCreatedFresh : ∀ k ∈ d.created.map Prod.fst, st.utxos k = none) :
    applyBlockUndo (applyBlockDelta st d) d = st := by
  cases st with
  | mk u0 t0 m0 b0 =>
      dsimp only at hPrevTip hPrevMinted hPrevBurned hSpentLive hCreatedFresh
      simp only [applyBlockUndo, applyBlockDelta, hPrevTip, hPrevMinted, hPrevBurned]
      congr 1
      funext k
      by_cases hSp : k ∈ d.spent.map Prod.fst
      · obtain ⟨p, hpMem, hpFst⟩ := List.mem_map.mp hSp
        have hEqK : p.1 = k := hpFst
        subst hEqK
        rw [utxoInsertAll_lookup_mem _ d.spent p.1 p.2 hSpentNodup hpMem]
        exact (hSpentLive p hpMem).symm
      · rw [utxoInsertAll_lookup_not_mem _ d.spent k hSp]
        by_cases hCr : k ∈ d.created.map Prod.fst
        · rw [utxoDeleteAll_lookup_mem _ (d.created.map Prod.fst) k hCr]
          exact (hCreatedFresh k hCr).symm
        · rw [utxoDeleteAll_lookup_not_mem _ (d.created.map Prod.fst) k hCr]
          rw [utxoInsertAll_lookup_not_mem _ d.created k hCr]
          rw [utxoDeleteAll_lookup_not_mem _ (d.spent.map Prod.fst) k hSp]

end UPOW.Ledger
