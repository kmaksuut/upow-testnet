import UPOW

/-!
# U-PoW Phase 7.8 — DLS v2 Formal Specification & Proofs (`phase-7-8/formal/DLSv2.lean`)

Models the capacity-bounded Dual-Lane State v2 (DLS v2) transition where
the Hot Lane is bounded by live record capacity `L` (default candidate `1,048,576`)
rather than a fixed block window `W`, with deterministic eviction ordered strictly
by `(creationHeight, canonicalOutpoint)`.

Proves:
1. `dlsv2_eviction_partition` (`M ++ H' = H*`)
2. `dlsv2_hot_card_le_L` (`|H'| ≤ L`)
3. `dlsv2_eviction_card_eq` (`|M| = |H*| - L`)
4. `dlsv2_temp_peak_le` (`|H*| ≤ L + K` during transition)
5. `dlsv2_eviction_keys_deterministic` (permutation-invariant eviction order!)
6. `dlsv2_value_conservation` (`sum(M) + sum(H') = sum(H*)`)
7. `dlsv2_lanes_disjoint` (`H' ∩ C' = ∅`)
8. `dlsv2_live_eq_reference` (`H' ∪ C' = ((H ∪ C) \ (S_H ∪ S_C)) ∪ N`)
9. `dlsv2_rollback_inverse` (`rollback` restores exact pre-block `(H, C)`)

Zero `sorry`, zero `admit`, zero global `axiom`.
-/

namespace UPOW.Phase78.DLSv2

/-- Concrete Hot Lane record with lexicographic age key `(creationHeight, outpoint)`. -/
structure HotRecordV2 where
  outpoint : Nat
  creationHeight : Nat
  amount : Nat
  owner : Nat
  deriving DecidableEq, Repr

/-- Canonical lexicographic sort key `(creationHeight, outpoint)`. -/
def ageKey (r : HotRecordV2) : Nat ×ₗ Nat :=
  toLex (r.creationHeight, r.outpoint)

/-- First `q = max(0, |hs| - L)` records evicted to Cold Lane (given sorted `hs`). -/
def evictMoved (hs : List HotRecordV2) (L : Nat) : List HotRecordV2 :=
  hs.take (hs.length - L)

/-- Remaining `≤ L` records kept in Hot Lane (given sorted `hs`). -/
def evictKeep (hs : List HotRecordV2) (L : Nat) : List HotRecordV2 :=
  hs.drop (hs.length - L)

/-- **Exact Partition:** Evicted and kept records partition `H*` without loss or duplication. -/
theorem dlsv2_eviction_partition (hs : List HotRecordV2) (L : Nat) :
    evictMoved hs L ++ evictKeep hs L = hs :=
  List.take_append_drop (hs.length - L) hs

/-- **Hot Lane Capacity Bound (`|H'| ≤ L`):** Always holds after eviction. -/
theorem dlsv2_hot_card_le_L (hs : List HotRecordV2) (L : Nat) :
    (evictKeep hs L).length ≤ L := by
  unfold evictKeep
  rw [List.length_drop]
  omega

/-- **Exact Eviction Count (`q = |H*| - L`):** `0` when `|H*| ≤ L`. -/
theorem dlsv2_eviction_card_eq (hs : List HotRecordV2) (L : Nat) :
    (evictMoved hs L).length = hs.length - L := by
  unfold evictMoved
  rw [List.length_take]
  omega

/-- **Transient Peak Bound During Transition (`|H*| ≤ L + K`):** -/
theorem dlsv2_temp_peak_le {Hrem N : Finset Nat} {L K : Nat}
    (hH : Hrem.card ≤ L) (hN : N.card ≤ K) :
    (Hrem ∪ N).card ≤ L + K :=
  le_trans (Finset.card_union_le Hrem N) (Nat.add_le_add hH hN)

/--
**Deterministic Eviction Order (Permutation Invariance):**
For any two permutations `l₁` and `l₂` of `(creationHeight, outpoint)` keys
(e.g., different hash map iteration orders or memory addresses), canonical sorting
produces the **exact same** ordered list and evicted prefix `M`.
-/
theorem dlsv2_eviction_keys_deterministic {l₁ l₂ : List (Nat ×ₗ Nat)} (L : Nat)
    (hPerm : l₁.Perm l₂) :
    (l₁.toFinset.sort (· ≤ ·)).take (l₁.toFinset.card - L) =
    (l₂.toFinset.sort (· ≤ ·)).take (l₂.toFinset.card - L) := by
  have hFs : l₁.toFinset = l₂.toFinset := by
    ext x
    simp [hPerm.mem_iff]
  rw [hFs]

/-- **Record Value Conservation Across Eviction Split:** -/
theorem dlsv2_value_conservation (hs : List HotRecordV2) (L : Nat) :
    ((evictMoved hs L).map (·.amount)).sum + ((evictKeep hs L).map (·.amount)).sum =
    (hs.map (·.amount)).sum := by
  have h := congrArg (fun xs => (xs.map (·.amount)).sum) (dlsv2_eviction_partition hs L)
  simpa [List.map_append, List.sum_append] using h

/-- Abstract set-level DLS v2 state `(hot, cold)`. -/
structure DLSv2State where
  hot : Finset Nat
  cold : Finset Nat

/-- One atomic DLS v2 block transition `(S_H, S_C, N, M)`. -/
def dlsv2Step (s : DLSv2State) (sH sC N M : Finset Nat) : DLSv2State :=
  { hot := ((s.hot \ sH) ∪ N) \ M
    cold := (s.cold \ sC) ∪ M }

/-- **Disjointness Preservation (`H' ∩ C' = ∅`):** -/
theorem dlsv2_lanes_disjoint (s : DLSv2State) (sH sC N M : Finset Nat)
    (hDisj : Disjoint s.hot s.cold)
    (_hFreshH : Disjoint N s.hot)
    (hFreshC : Disjoint N s.cold)
    (_hMSub : M ⊆ (s.hot \ sH) ∪ N) :
    Disjoint (dlsv2Step s sH sC N M).hot (dlsv2Step s sH sC N M).cold := by
  unfold dlsv2Step
  rw [Finset.disjoint_left]
  intro x hxH hxC
  simp only [Finset.mem_sdiff, Finset.mem_union] at hxH hxC
  obtain ⟨hxStar, hxNotM⟩ := hxH
  rcases hxC with hxCold | hxM
  · rcases hxStar with hxOldH | hxN
    · exact Finset.disjoint_left.mp hDisj hxOldH.1 hxCold.1
    · exact Finset.disjoint_left.mp hFreshC hxN hxCold.1
  · exact hxNotM hxM

/-- **Live UTXO Equivalence to Full Reference Model (`H' ∪ C' = ((H ∪ C) \ (S_H ∪ S_C)) ∪ N`):** -/
theorem dlsv2_live_eq_reference (s : DLSv2State) (sH sC N M : Finset Nat)
    (hDisj : Disjoint s.hot s.cold)
    (hSH : sH ⊆ s.hot) (hSC : sC ⊆ s.cold)
    (_hFreshH : Disjoint N s.hot) (_hFreshC : Disjoint N s.cold)
    (hMSub : M ⊆ (s.hot \ sH) ∪ N) :
    (dlsv2Step s sH sC N M).hot ∪ (dlsv2Step s sH sC N M).cold =
    ((s.hot ∪ s.cold) \ (sH ∪ sC)) ∪ N := by
  unfold dlsv2Step
  ext x
  simp only [Finset.mem_union, Finset.mem_sdiff]
  constructor
  · rintro (⟨hxStar, _⟩ | (⟨hxC, hxNotSC⟩ | hxM))
    · rcases hxStar with ⟨hxH, hxNotSH⟩ | hxN
      · left; exact ⟨Or.inl hxH, fun h => h.elim hxNotSH (fun hsc => Finset.disjoint_left.mp hDisj hxH (hSC hsc))⟩
      · exact Or.inr hxN
    · left; exact ⟨Or.inr hxC, fun h => h.elim (fun hsh => Finset.disjoint_left.mp hDisj (hSH hsh) hxC) hxNotSC⟩
    · have hxStar := hMSub hxM
      simp only [Finset.mem_union, Finset.mem_sdiff] at hxStar
      rcases hxStar with ⟨hxH, hxNotSH⟩ | hxN
      · left; exact ⟨Or.inl hxH, fun h => h.elim hxNotSH (fun hsc => Finset.disjoint_left.mp hDisj hxH (hSC hsc))⟩
      · exact Or.inr hxN
  · rintro (⟨hxH | hxC, hxNotS⟩ | hxN)
    · have hxNotSH : x ∉ sH := fun h => hxNotS (Or.inl h)
      by_cases hxM : x ∈ M
      · exact Or.inr (Or.inr hxM)
      · exact Or.inl ⟨Or.inl ⟨hxH, hxNotSH⟩, hxM⟩
    · have hxNotSC : x ∉ sC := fun h => hxNotS (Or.inr h)
      exact Or.inr (Or.inl ⟨hxC, hxNotSC⟩)
    · by_cases hxM : x ∈ M
      · exact Or.inr (Or.inr hxM)
      · exact Or.inl ⟨Or.inr hxN, hxM⟩

/-- Undo record for exact DLS v2 rollback across eviction boundary. -/
structure DLSv2Undo where
  spentHot : Finset Nat
  spentCold : Finset Nat
  created : Finset Nat
  moved : Finset Nat

/-- Inverse rollback operator restoring pre-block `(H, C)` exactly. -/
def dlsv2Rollback (s' : DLSv2State) (u : DLSv2Undo) : DLSv2State :=
  { hot := ((s'.hot ∪ u.moved) \ u.created) ∪ u.spentHot
    cold := (s'.cold \ u.moved) ∪ u.spentCold }

/-- **Exact Rollback Inverse:** Undoing a valid DLS v2 step recovers the original `(hot, cold)` identically. -/
theorem dlsv2_rollback_inverse (s : DLSv2State) (sH sC N M : Finset Nat)
    (hDisj : Disjoint s.hot s.cold)
    (hSH : sH ⊆ s.hot) (hSC : sC ⊆ s.cold)
    (hFreshH : Disjoint N s.hot) (hFreshC : Disjoint N s.cold)
    (hMSub : M ⊆ (s.hot \ sH) ∪ N) :
    dlsv2Rollback (dlsv2Step s sH sC N M) ⟨sH, sC, N, M⟩ = s := by
  unfold dlsv2Rollback dlsv2Step
  cases s with
  | mk hot cold =>
    dsimp only
    congr 1
    · ext x
      simp only [Finset.mem_union, Finset.mem_sdiff]
      constructor
      · rintro (⟨⟨⟨hxH, _⟩ | hxN, _⟩ | hxM, hxNotN⟩ | hxSH)
        · exact hxH
        · exact absurd hxN hxNotN
        · have hxStar := hMSub hxM
          simp only [Finset.mem_union, Finset.mem_sdiff] at hxStar
          rcases hxStar with ⟨hxH, _⟩ | hxN
          · exact hxH
          · exact absurd hxN hxNotN
        · exact hSH hxSH
      · intro hxH
        by_cases hxSH : x ∈ sH
        · exact Or.inr hxSH
        · have hxNotN : x ∉ N := fun h => Finset.disjoint_left.mp hFreshH h hxH
          by_cases hxM : x ∈ M
          · exact Or.inl ⟨Or.inr hxM, hxNotN⟩
          · exact Or.inl ⟨Or.inl ⟨Or.inl ⟨hxH, hxSH⟩, hxM⟩, hxNotN⟩
    · ext x
      simp only [Finset.mem_union, Finset.mem_sdiff]
      constructor
      · rintro (⟨⟨hxC, _⟩ | hxM, hxNotM⟩ | hxSC)
        · exact hxC
        · exact absurd hxM hxNotM
        · exact hSC hxSC
      · intro hxC
        by_cases hxSC : x ∈ sC
        · exact Or.inr hxSC
        · have hxNotM : x ∉ M := by
            intro hm
            have hxStar := hMSub hm
            simp only [Finset.mem_union, Finset.mem_sdiff] at hxStar
            rcases hxStar with ⟨hxH, _⟩ | hxN
            · exact Finset.disjoint_left.mp hDisj hxH hxC
            · exact Finset.disjoint_left.mp hFreshC hxN hxC
          exact Or.inl ⟨Or.inl ⟨hxC, hxSC⟩, hxNotM⟩

end UPOW.Phase78.DLSv2
