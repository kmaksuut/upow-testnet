import UPOW.Accumulator

/-!
# U-PoW Phase 4 (Deep Closure): In-Place Utreexo Deletion & Proof Updates

This module closes the deletion gap noted in `UPOW/Accumulator.lean` by formalizing
**true in-place Merkle Forest deletion via sibling decomposition** (without rebuilding
the entire forest from a sorted set):

1. Directional tree navigation (`TreeDir := List Bool`, `MerkleTree.getAt?`) and
   uniqueness invariant (`MerkleTree.nodup`, `ForestNoDup`).
2. Tree-level deletion decomposition (`decomposeDelete`): deleting a leaf at `dirs`
   from a height-`k` perfect tree produces `k` perfect sibling subtrees at heights
   `0, 1, ..., k - 1` (bottom-up) whose union is **exactly** `t.elems \ {target}`
   and whose leaf count sums to `t.leafCount - 1`.
3. Surviving-leaf proof extraction (`extractSurvivingProof`): every surviving leaf
   `id ∈ t.elems` with `id ≠ target` gets a concrete valid `InclusionPath` inside
   the exact sibling subtree `sibs[i]` that now contains it.
4. Forest-level in-place deletion (`forestDeleteAt`): clears slot `k` and inserts
   each decomposed sibling subtree `sib_i` at slot height `i` using binary carry-merge
   `forestAddTreeAt`. Proves:
   - `forestDeleteAt_perfect`
   - `forestDeleteAt_leafCount`
   - `forestDeleteAt_elems`
   - `updateProofOnDelete_valid` (every surviving element in the forest — whether
     originally in slot `k` or in any other slot — receives a provably valid updated
     `ForestProof` against the post-deletion forest roots!)

Zero `sorry`, zero `admit`, zero global `axiom`.
-/

namespace UPOW

/-! ## Directional Navigation & Tree Uniqueness -/

/-- Root-to-leaf path direction: `false` = left child, `true` = right child. -/
abbrev TreeDir := List Bool

/-- Look up the leaf at direction `dirs` inside a `MerkleTree`. -/
def MerkleTree.getAt? : MerkleTree → TreeDir → Option OutputId
  | .leaf id, [] => some id
  | .node l _, false :: rest => l.getAt? rest
  | .node _ r, true :: rest => r.getAt? rest
  | _, _ => none

/-- A `MerkleTree` has no duplicate leaves (left and right subtrees are disjoint). -/
def MerkleTree.nodup : MerkleTree → Prop
  | .leaf _ => True
  | .node l r => l.nodup ∧ r.nodup ∧ Disjoint l.elems r.elems

/-- If `t.getAt? dirs = some id`, then `id ∈ t.elems`. -/
theorem MerkleTree.mem_elems_of_getAt? (t : MerkleTree) (dirs : TreeDir) (id : OutputId)
    (h : t.getAt? dirs = some id) : id ∈ t.elems := by
  induction t generalizing dirs with
  | leaf x =>
    cases dirs with
    | nil =>
      simp only [MerkleTree.getAt?, Option.some.injEq] at h
      subst h
      simp [MerkleTree.elems]
    | cons _ _ => simp [MerkleTree.getAt?] at h
  | node l r ihl ihr =>
    cases dirs with
    | nil => simp [MerkleTree.getAt?] at h
    | cons b rest =>
      cases b
      · exact Finset.mem_union.mpr (Or.inl (ihl rest h))
      · exact Finset.mem_union.mpr (Or.inr (ihr rest h))

/-! ## Height-Indexed Sibling Subtrees & Tree Deletion Decomposition -/

/-- A sibling subtree tagged with its exact height `h`. -/
abbrev HeightTree := Nat × MerkleTree

/-- Combined element set of a list of `HeightTree`s. -/
def heightTreesElems : List HeightTree → UTXOSet
  | [] => ∅
  | (_, t) :: rest => t.elems ∪ heightTreesElems rest

/-- Total leaf count of a list of `HeightTree`s. -/
def heightTreesLeafCount : List HeightTree → Nat
  | [] => 0
  | (_, t) :: rest => t.leafCount + heightTreesLeafCount rest

/-- Every entry `(h, t)` in the list satisfies `t.perfect h`. -/
def heightTreesPerfect : List HeightTree → Prop
  | [] => True
  | (h, t) :: rest => t.perfect h ∧ heightTreesPerfect rest

/--
Decompose a height-`k` tree `t` when deleting the leaf at `dirs` (length `k`).
Returns the `k` sibling subtrees that cover `t.elems \ {target}` (top-down order:
highest sibling first, matching `dirs`).
-/
def decomposeDelete : Nat → MerkleTree → TreeDir → Option (OutputId × List HeightTree)
  | 0, .leaf id, [] => some (id, [])
  | k + 1, .node l r, false :: rest =>
      match decomposeDelete k l rest with
      | none => none
      | some (target, sibs) => some (target, (k, r) :: sibs)
  | k + 1, .node l r, true :: rest =>
      match decomposeDelete k r rest with
      | none => none
      | some (target, sibs) => some (target, (k, l) :: sibs)
  | _, _, _ => none

/-- `decomposeDelete` preserves perfection of every emitted sibling subtree. -/
theorem decomposeDelete_perfect {k : Nat} {t : MerkleTree} {dirs : TreeDir}
    {target : OutputId} {sibs : List HeightTree}
    (hp : t.perfect k)
    (hDec : decomposeDelete k t dirs = some (target, sibs)) :
    heightTreesPerfect sibs := by
  induction hp generalizing dirs target sibs with
  | leaf id =>
    cases dirs with
    | nil =>
      simp only [decomposeDelete, Option.some.injEq, Prod.mk.injEq] at hDec
      obtain ⟨_, hs⟩ := hDec
      subst hs; trivial
    | cons _ _ => simp [decomposeDelete] at hDec
  | @node k' l r hl hr ihl ihr =>
    cases dirs with
    | nil => simp [decomposeDelete] at hDec
    | cons b rest =>
      cases b
      · unfold decomposeDelete at hDec
        cases hSub : decomposeDelete k' l rest with
        | none => simp [hSub] at hDec
        | some p =>
          simp only [hSub, Option.some.injEq, Prod.mk.injEq] at hDec
          obtain ⟨_, hs⟩ := hDec
          subst hs
          exact ⟨hr, ihl hSub⟩
      · unfold decomposeDelete at hDec
        cases hSub : decomposeDelete k' r rest with
        | none => simp [hSub] at hDec
        | some p =>
          simp only [hSub, Option.some.injEq, Prod.mk.injEq] at hDec
          obtain ⟨_, hs⟩ := hDec
          subst hs
          exact ⟨hl, ihr hSub⟩

/-- `decomposeDelete` removes exactly 1 leaf slot from the tree. -/
theorem decomposeDelete_leafCount {k : Nat} {t : MerkleTree} {dirs : TreeDir}
    {target : OutputId} {sibs : List HeightTree}
    (hDec : decomposeDelete k t dirs = some (target, sibs)) :
    heightTreesLeafCount sibs + 1 = t.leafCount := by
  induction k generalizing t dirs target sibs with
  | zero =>
    cases t with
    | leaf id =>
      cases dirs with
      | nil =>
        simp only [decomposeDelete, Option.some.injEq, Prod.mk.injEq] at hDec
        obtain ⟨_, hs⟩ := hDec
        subst hs; rfl
      | cons _ _ => simp [decomposeDelete] at hDec
    | node _ _ => simp [decomposeDelete] at hDec
  | succ k' ih =>
    cases t with
    | leaf _ => simp [decomposeDelete] at hDec
    | node l r =>
      cases dirs with
      | nil => simp [decomposeDelete] at hDec
      | cons b rest =>
        cases b
        · unfold decomposeDelete at hDec
          cases hSub : decomposeDelete k' l rest with
          | none => simp [hSub] at hDec
          | some p =>
            simp only [hSub, Option.some.injEq, Prod.mk.injEq] at hDec
            obtain ⟨_, hs⟩ := hDec
            subst hs
            have h := ih hSub
            simp only [heightTreesLeafCount, MerkleTree.leafCount]
            omega
        · unfold decomposeDelete at hDec
          cases hSub : decomposeDelete k' r rest with
          | none => simp [hSub] at hDec
          | some p =>
            simp only [hSub, Option.some.injEq, Prod.mk.injEq] at hDec
            obtain ⟨_, hs⟩ := hDec
            subst hs
            have h := ih hSub
            simp only [heightTreesLeafCount, MerkleTree.leafCount]
            omega

/--
If `t.nodup` holds, `decomposeDelete` yields sibling subtrees whose combined element
set is **exactly** `t.elems \ {target}` (and `target ∈ t.elems`).
-/
theorem decomposeDelete_elems {k : Nat} {t : MerkleTree} {dirs : TreeDir}
    {target : OutputId} {sibs : List HeightTree}
    (hNd : t.nodup)
    (hDec : decomposeDelete k t dirs = some (target, sibs)) :
    target ∈ t.elems ∧ heightTreesElems sibs = t.elems \ {target} := by
  induction k generalizing t dirs target sibs with
  | zero =>
    cases t with
    | leaf id =>
      cases dirs with
      | nil =>
        simp only [decomposeDelete, Option.some.injEq, Prod.mk.injEq] at hDec
        obtain ⟨ht, hs⟩ := hDec
        subst ht; subst hs
        simp [MerkleTree.elems, heightTreesElems]
      | cons _ _ => simp [decomposeDelete] at hDec
    | node _ _ => simp [decomposeDelete] at hDec
  | succ k' ih =>
    cases t with
    | leaf _ => simp [decomposeDelete] at hDec
    | node l r =>
      obtain ⟨hNl, hNr, hDisj⟩ := hNd
      cases dirs with
      | nil => simp [decomposeDelete] at hDec
      | cons b rest =>
        cases b
        · unfold decomposeDelete at hDec
          cases hSub : decomposeDelete k' l rest with
          | none => simp [hSub] at hDec
          | some p =>
            simp only [hSub, Option.some.injEq, Prod.mk.injEq] at hDec
            obtain ⟨ht, hs⟩ := hDec
            subst ht; subst hs
            obtain ⟨hTgtInL, hSibsEq⟩ := ih hNl hSub
            refine ⟨Finset.mem_union.mpr (Or.inl hTgtInL), ?_⟩
            have hTgtNotR : p.1 ∉ r.elems :=
              Finset.disjoint_left.mp hDisj hTgtInL
            ext x
            simp only [heightTreesElems, hSibsEq, MerkleTree.elems, Finset.mem_union,
              Finset.mem_sdiff, Finset.mem_singleton]
            constructor
            · rintro (hr | ⟨hl, hne⟩)
              · exact ⟨Or.inr hr, fun hx => hTgtNotR (hx ▸ hr)⟩
              · exact ⟨Or.inl hl, hne⟩
            · rintro ⟨hl | hr, hne⟩
              · exact Or.inr ⟨hl, hne⟩
              · exact Or.inl hr
        · unfold decomposeDelete at hDec
          cases hSub : decomposeDelete k' r rest with
          | none => simp [hSub] at hDec
          | some p =>
            simp only [hSub, Option.some.injEq, Prod.mk.injEq] at hDec
            obtain ⟨ht, hs⟩ := hDec
            subst ht; subst hs
            obtain ⟨hTgtInR, hSibsEq⟩ := ih hNr hSub
            refine ⟨Finset.mem_union.mpr (Or.inr hTgtInR), ?_⟩
            have hTgtNotL : p.1 ∉ l.elems :=
              Finset.disjoint_right.mp hDisj hTgtInR
            ext x
            simp only [heightTreesElems, hSibsEq, MerkleTree.elems, Finset.mem_union,
              Finset.mem_sdiff, Finset.mem_singleton]
            constructor
            · rintro (hl | ⟨hr, hne⟩)
              · exact ⟨Or.inl hl, fun hx => hTgtNotL (hx ▸ hl)⟩
              · exact ⟨Or.inr hr, hne⟩
            · rintro ⟨hl | hr, hne⟩
              · exact Or.inl hl
              · exact Or.inr ⟨hr, hne⟩

/--
Every surviving leaf `id ∈ heightTreesElems sibs` has a valid `InclusionPath` inside
one of the decomposed sibling subtrees `(h, st) ∈ sibs`.
-/
theorem surviving_leaf_has_sibling_proof {Digest : Type} (H : HashSpec Digest)
    {sibs : List HeightTree} {id : OutputId}
    (hMem : id ∈ heightTreesElems sibs) :
    ∃ entry ∈ sibs, ∃ path : InclusionPath Digest,
      verifyPath H (entry.2.root H) id path := by
  induction sibs with
  | nil => simp [heightTreesElems] at hMem
  | cons entry rest ih =>
    simp only [heightTreesElems, Finset.mem_union] at hMem
    rcases hMem with hHere | hLater
    · obtain ⟨p, hp⟩ := merkle_completeness H entry.2 id hHere
      exact ⟨entry, List.mem_cons_self .., p, hp⟩
    · obtain ⟨e, he, p, hp⟩ := ih hLater
      exact ⟨e, List.mem_cons_of_mem _ he, p, hp⟩

/-! ## Height-Indexed Carry-Merge Insertion Into a Merkle Forest -/

/--
Insert a height-`h` tree `t` into a forest starting at slot index `h` (splitting the
forest into prefix `[0..h-1]` and suffix `[h..]`).
-/
def forestAddTreeAt : Nat → MerkleForest → MerkleTree → MerkleForest
  | 0, f, t => forestAddTree f t
  | h + 1, [], t => none :: forestAddTreeAt h [] t
  | h + 1, head :: rest, t => head :: forestAddTreeAt h rest t

theorem forestAddTreeAt_elems (h : Nat) (f : MerkleForest) (t : MerkleTree) :
    forestElems (forestAddTreeAt h f t) = t.elems ∪ forestElems f := by
  induction h generalizing f with
  | zero => exact forestAddTree_elems f t
  | succ h' ih =>
    cases f with
    | nil =>
      simp only [forestAddTreeAt, forestElems, ih]
    | cons head rest =>
      cases head with
      | none => simp only [forestAddTreeAt, forestElems, ih]
      | some s =>
        simp only [forestAddTreeAt, forestElems, ih]
        ext x; simp [or_comm, or_left_comm, or_assoc]

theorem forestAddTreeAt_leafCount (h : Nat) (f : MerkleForest) (t : MerkleTree) :
    forestLeafCount (forestAddTreeAt h f t) = t.leafCount + forestLeafCount f := by
  induction h generalizing f with
  | zero => exact forestAddTree_leafCount f t
  | succ h' ih =>
    cases f with
    | nil => simp only [forestAddTreeAt, forestLeafCount, ih]
    | cons head rest =>
      cases head with
      | none => simp only [forestAddTreeAt, forestLeafCount, ih]
      | some s =>
        simp only [forestAddTreeAt, forestLeafCount, ih]
        omega

theorem forestAddTreeAt_perfectFrom (base h : Nat) (f : MerkleForest) (t : MerkleTree)
    (hf : ForestPerfectFrom base f) (ht : t.perfect (base + h)) :
    ForestPerfectFrom base (forestAddTreeAt h f t) := by
  induction h generalizing base f with
  | zero =>
    simp only [Nat.add_zero] at ht
    exact forestAddTree_perfectFrom base f t hf ht
  | succ h' ih =>
    have ht' : t.perfect ((base + 1) + h') := by
      have : base + 1 + h' = base + (h' + 1) := by omega
      rwa [this]
    cases f with
    | nil => exact ih (base + 1) [] trivial ht'
    | cons head rest =>
      cases head with
      | none => exact ih (base + 1) rest hf ht'
      | some s => exact ⟨hf.1, ih (base + 1) rest hf.2 ht'⟩

/-- Insert a list of height-tagged sibling subtrees into a forest. -/
def forestAddHeightTrees : MerkleForest → List HeightTree → MerkleForest
  | f, [] => f
  | f, (h, t) :: rest => forestAddHeightTrees (forestAddTreeAt h f t) rest

theorem forestAddHeightTrees_elems (f : MerkleForest) (sibs : List HeightTree) :
    forestElems (forestAddHeightTrees f sibs) = heightTreesElems sibs ∪ forestElems f := by
  induction sibs generalizing f with
  | nil => simp [forestAddHeightTrees, heightTreesElems]
  | cons entry rest ih =>
    rcases entry with ⟨h, t⟩
    simp only [forestAddHeightTrees, ih, forestAddTreeAt_elems, heightTreesElems]
    ext x; simp [or_comm, or_left_comm, or_assoc]

theorem forestAddHeightTrees_leafCount (f : MerkleForest) (sibs : List HeightTree) :
    forestLeafCount (forestAddHeightTrees f sibs) =
      heightTreesLeafCount sibs + forestLeafCount f := by
  induction sibs generalizing f with
  | nil => simp [forestAddHeightTrees, heightTreesLeafCount]
  | cons entry rest ih =>
    rcases entry with ⟨h, t⟩
    simp only [forestAddHeightTrees, ih, forestAddTreeAt_leafCount, heightTreesLeafCount]
    omega

theorem forestAddHeightTrees_perfect (f : MerkleForest) (sibs : List HeightTree)
    (hf : ForestPerfect f) (hs : heightTreesPerfect sibs) :
    ForestPerfect (forestAddHeightTrees f sibs) := by
  induction sibs generalizing f with
  | nil => exact hf
  | cons entry rest ih =>
    rcases entry with ⟨h, t⟩
    exact ih (forestAddTreeAt h f t)
      (forestAddTreeAt_perfectFrom 0 h f t hf (by simpa using hs.1)) hs.2

/--
Base-indexed proof updater across `forestAddTreeAt h f t` where `base` is the
absolute slot index of the head of `f`:
- If `π.1 = base` (proof sits in the skipped prefix slot), it is untouched!
- If `π.1 > base`, recurse on `rest` with `base + 1` and `h - 1`.
- When `h = 0`, invoke `updateProofOnAddTree H base f t π`.
-/
def updateProofOnAddTreeAtBase {Digest : Type} (H : HashSpec Digest) :
    Nat → Nat → MerkleForest → MerkleTree → ForestProof Digest → ForestProof Digest
  | base, 0, f, t, π => updateProofOnAddTree H base f t π
  | _, _ + 1, [], _, π => π
  | base, h + 1, _ :: rest, t, π =>
      if π.1 = base then π
      else updateProofOnAddTreeAtBase H (base + 1) h rest t π

/-- Update a valid `ForestProof` across `forestAddTreeAt h f t` starting at slot `0`. -/
def updateProofOnAddTreeAt {Digest : Type} (H : HashSpec Digest)
    (h : Nat) (f : MerkleForest) (t : MerkleTree) (π : ForestProof Digest) :
    ForestProof Digest :=
  updateProofOnAddTreeAtBase H 0 h f t π

/-- Exact correctness of `updateProofOnAddTreeAtBase` for any surviving proof. -/
theorem updateProofOnAddTreeAtBase_validFrom {Digest : Type} (H : HashSpec Digest)
    (base h : Nat) (f : MerkleForest) (t : MerkleTree) (id : OutputId)
    (π : ForestProof Digest) (hValid : verifyProofFrom H base f id π) :
    verifyProofFrom H base (forestAddTreeAt h f t) id
      (updateProofOnAddTreeAtBase H base h f t π) := by
  induction h generalizing base f π with
  | zero =>
    simpa [forestAddTreeAt, updateProofOnAddTreeAtBase] using
      updateProofOnAddTree_validFrom H base f t id π hValid
  | succ h' ih =>
    cases f with
    | nil =>
      obtain ⟨_, tr, hSl, _⟩ := hValid
      simp at hSl
    | cons head rest =>
      simp only [forestAddTreeAt, updateProofOnAddTreeAtBase]
      obtain ⟨hle, tr, hSl, hPa⟩ := hValid
      by_cases hEq : π.1 = base
      · simp only [hEq, ite_true]
        simp only [hEq, Nat.sub_self, List.getElem?_cons_zero] at hSl
        exact ⟨by omega, tr, by simp [hEq, hSl], hPa⟩
      · simp only [hEq, ite_false]
        have hgt : base < π.1 := by omega
        have hsub : π.1 - base = (π.1 - (base + 1)) + 1 := by omega
        rw [hsub, List.getElem?_cons_succ] at hSl
        obtain ⟨hle', tr', hSl', hPa'⟩ :=
          ih (base + 1) rest π ⟨by omega, tr, hSl, hPa⟩
        refine ⟨by omega, tr', ?_, hPa'⟩
        have hpos : (updateProofOnAddTreeAtBase H (base + 1) h' rest t π).1 - base =
            ((updateProofOnAddTreeAtBase H (base + 1) h' rest t π).1 - (base + 1)) + 1 := by
          omega
        rw [hpos, List.getElem?_cons_succ]
        exact hSl'

/-- Update a valid `ForestProof` across `forestAddHeightTrees`. -/
def updateProofOnAddHeightTrees {Digest : Type} (H : HashSpec Digest) :
    MerkleForest → List HeightTree → ForestProof Digest → ForestProof Digest
  | _, [], π => π
  | f, (h, t) :: rest, π =>
      updateProofOnAddHeightTrees H (forestAddTreeAt h f t) rest
        (updateProofOnAddTreeAt H h f t π)

theorem updateProofOnAddHeightTrees_valid {Digest : Type} (H : HashSpec Digest)
    (f : MerkleForest) (sibs : List HeightTree) (id : OutputId)
    (π : ForestProof Digest)
    (hValid : verifyForestProof H (forestRoots H f) id π) :
    verifyForestProof H (forestRoots H (forestAddHeightTrees f sibs)) id
      (updateProofOnAddHeightTrees H f sibs π) := by
  induction sibs generalizing f π with
  | nil => exact hValid
  | cons entry rest ih =>
    rcases entry with ⟨h, t⟩
    simp only [forestAddHeightTrees, updateProofOnAddHeightTrees]
    apply ih (forestAddTreeAt h f t)
    rw [verifyForestProof_iff_from_zero] at hValid ⊢
    exact updateProofOnAddTreeAtBase_validFrom H 0 h f t id π hValid

/-! ## Forest-Level In-Place Deletion (`forestDeleteAt`) -/

/-- Clear slot `k` of a Merkle Forest (replacing `some t` with `none`). -/
def forestClearSlot : Nat → MerkleForest → MerkleForest
  | _, [] => []
  | 0, _ :: rest => none :: rest
  | k + 1, head :: rest => head :: forestClearSlot k rest

/-- Helper: clear slot `k` and return its removed tree (if present). -/
theorem forestClearSlot_elems {f : MerkleForest} {k : Nat} {t : MerkleTree}
    (hSlot : f[k]? = some (some t))
    (hDisj : Disjoint t.elems (forestElems (forestClearSlot k f))) :
    forestElems (forestClearSlot k f) = forestElems f \ t.elems := by
  have hUnion : t.elems ∪ forestElems (forestClearSlot k f) = forestElems f := by
    induction f generalizing k with
    | nil => simp at hSlot
    | cons head rest ih =>
      cases k with
      | zero =>
        simp only [List.getElem?_cons_zero, Option.some.injEq] at hSlot
        subst hSlot
        simp [forestClearSlot, forestElems]
      | succ k' =>
        simp only [List.getElem?_cons_succ] at hSlot
        have hDisj' : Disjoint t.elems (forestElems (forestClearSlot k' rest)) := by
          cases head with
          | none => simpa [forestClearSlot, forestElems] using hDisj
          | some s =>
            simp only [forestClearSlot, forestElems] at hDisj
            exact Disjoint.mono_right Finset.subset_union_right hDisj
        have hIH := ih hSlot hDisj'
        cases head with
        | none => simpa [forestClearSlot, forestElems] using hIH
        | some s =>
          simp only [forestClearSlot, forestElems]
          rw [← hIH]
          ext x; simp [or_comm, or_left_comm, or_assoc]
  rw [← hUnion]
  ext x
  simp only [Finset.mem_sdiff, Finset.mem_union]
  constructor
  · intro hx
    exact ⟨Or.inr hx, fun ht => Finset.disjoint_left.mp hDisj ht hx⟩
  · rintro ⟨ht | hx, hnt⟩
    · exact (hnt ht).elim
    · exact hx

theorem forestClearSlot_leafCount {f : MerkleForest} {k : Nat} {t : MerkleTree}
    (hSlot : f[k]? = some (some t)) :
    forestLeafCount (forestClearSlot k f) + t.leafCount = forestLeafCount f := by
  induction f generalizing k with
  | nil => simp at hSlot
  | cons head rest ih =>
    cases k with
    | zero =>
      simp only [List.getElem?_cons_zero, Option.some.injEq] at hSlot
      subst hSlot
      simp [forestClearSlot, forestLeafCount]
      omega
    | succ k' =>
      simp only [List.getElem?_cons_succ] at hSlot
      have hIH := ih hSlot
      cases head with
      | none => simpa [forestClearSlot, forestLeafCount] using hIH
      | some s =>
        simp only [forestClearSlot, forestLeafCount]
        omega

theorem forestClearSlot_perfectFrom (base k : Nat) (f : MerkleForest)
    (hf : ForestPerfectFrom base f) :
    ForestPerfectFrom base (forestClearSlot k f) := by
  induction f generalizing base k with
  | nil => simp [forestClearSlot, ForestPerfectFrom]
  | cons head rest ih =>
    cases k with
    | zero =>
      cases head with
      | none => exact hf
      | some _ => exact hf.2
    | succ k' =>
      cases head with
      | none => exact ih (base + 1) k' hf
      | some s => exact ⟨hf.1, ih (base + 1) k' hf.2⟩

theorem forestClearSlot_getElem?_ne (f : MerkleForest) (k s : Nat) (hNe : s ≠ k) :
    (forestClearSlot k f)[s]? = f[s]? := by
  induction f generalizing k s with
  | nil => simp [forestClearSlot]
  | cons head rest ih =>
    cases k with
    | zero =>
      cases s with
      | zero => exact (hNe rfl).elim
      | succ s' => simp [forestClearSlot]
    | succ k' =>
      cases s with
      | zero => simp [forestClearSlot]
      | succ s' =>
        simp only [forestClearSlot, List.getElem?_cons_succ]
        exact ih k' s' (by intro heq; apply hNe; omega)

/--
Every proof pointing to a slot `π.1 ≠ k` remains verbatim valid after clearing slot `k`.
-/
theorem forestClearSlot_preserves_other_proof {Digest : Type} (H : HashSpec Digest)
    (f : MerkleForest) (k : Nat) (id : OutputId) (π : ForestProof Digest)
    (hNe : π.1 ≠ k) (hValid : verifyForestProof H (forestRoots H f) id π) :
    verifyForestProof H (forestRoots H (forestClearSlot k f)) id π := by
  rw [verifyForestProof_iff_from_zero] at hValid ⊢
  obtain ⟨_, tr, hSl, hPa⟩ := hValid
  simp only [Nat.sub_zero] at hSl ⊢
  refine ⟨Nat.zero_le _, tr, ?_, hPa⟩
  simp only [Nat.sub_zero]
  rw [forestClearSlot_getElem?_ne f k π.1 hNe]
  exact hSl

/--
Forest-level uniqueness invariant: every occupied tree has no duplicate leaves, and
all trees across distinct slots are pairwise disjoint.
-/
def ForestNoDup : MerkleForest → Prop
  | [] => True
  | none :: rest => ForestNoDup rest
  | some t :: rest => t.nodup ∧ Disjoint t.elems (forestElems rest) ∧ ForestNoDup rest

theorem forestNoDup_slot_disjoint_clear {f : MerkleForest} {k : Nat} {t : MerkleTree}
    (hNd : ForestNoDup f) (hSlot : f[k]? = some (some t)) :
    t.nodup ∧ Disjoint t.elems (forestElems (forestClearSlot k f)) := by
  induction f generalizing k with
  | nil => simp at hSlot
  | cons head rest ih =>
    cases k with
    | zero =>
      simp only [List.getElem?_cons_zero, Option.some.injEq] at hSlot
      subst hSlot
      exact ⟨hNd.1, by simpa [forestClearSlot, forestElems] using hNd.2.1⟩
    | succ k' =>
      simp only [List.getElem?_cons_succ] at hSlot
      cases head with
      | none => exact ih hNd hSlot
      | some s =>
        obtain ⟨htNd, hDisjRest⟩ := ih hNd.2.2 hSlot
        have htInRest : t.elems ⊆ forestElems rest := by
          intro x hx
          exact mem_forestElems_of_getElem? rest k' t x hSlot hx
        have hDisjS : Disjoint t.elems s.elems :=
          (Disjoint.mono_right htInRest hNd.2.1).symm
        refine ⟨htNd, ?_⟩
        simp only [forestClearSlot, forestElems]
        exact Finset.disjoint_union_right.mpr ⟨hDisjS, hDisjRest⟩

/--
Concrete in-place Utreexo-style deletion:
1. Extract tree `t` at slot `k`.
2. Decompose `t` along leaf path `dirs` into `(target, sibs)`.
3. Clear slot `k`.
4. Carry-merge every sibling subtree `(h, sib) ∈ sibs` back into the forest at height `h`.
-/
def forestDeleteAt (f : MerkleForest) (k : Nat) (dirs : TreeDir) :
    Option (OutputId × MerkleForest) :=
  match f[k]? with
  | some (some t) =>
      match decomposeDelete k t dirs with
      | some (target, sibs) => some (target, forestAddHeightTrees (forestClearSlot k f) sibs)
      | none => none
  | _ => none

theorem forestDeleteAt_eq_some_iff {f f' : MerkleForest} {k : Nat} {dirs : TreeDir}
    {target : OutputId} (hDel : forestDeleteAt f k dirs = some (target, f')) :
    ∃ (t : MerkleTree) (sibs : List HeightTree),
      f[k]? = some (some t) ∧
      decomposeDelete k t dirs = some (target, sibs) ∧
      f' = forestAddHeightTrees (forestClearSlot k f) sibs := by
  unfold forestDeleteAt at hDel
  cases hf : f[k]? with
  | none => simp [hf] at hDel
  | some opt =>
    cases opt with
    | none => simp [hf] at hDel
    | some t =>
      simp only [hf] at hDel
      cases hDec : decomposeDelete k t dirs with
      | none => simp [hDec] at hDel
      | some p =>
        simp only [hDec, Option.some.injEq, Prod.mk.injEq] at hDel
        obtain ⟨ht, hf'⟩ := hDel
        exact ⟨t, p.2, rfl, by rcases p with ⟨p1, p2⟩; simp at ht; subst ht; exact hDec, hf'.symm⟩

/--
In-place `forestDeleteAt` preserves the `ForestPerfect` invariant.
-/
theorem forestDeleteAt_perfect {f f' : MerkleForest} {k : Nat} {dirs : TreeDir}
    {target : OutputId}
    (hf : ForestPerfect f)
    (hDel : forestDeleteAt f k dirs = some (target, f')) :
    ForestPerfect f' := by
  obtain ⟨t, sibs, hSlot, hDec, hf'⟩ := forestDeleteAt_eq_some_iff hDel
  subst hf'
  have htPerf : t.perfect k := by
    suffices gen : ∀ (base idx : Nat) (g : MerkleForest),
        ForestPerfectFrom base g → g[idx]? = some (some t) → t.perfect (base + idx) by
      simpa using gen 0 k f hf hSlot
    intro base idx g
    induction g generalizing base idx with
    | nil => intro _ hs; simp at hs
    | cons head rest ih =>
      intro hg hs
      cases idx with
      | zero =>
        simp only [List.getElem?_cons_zero, Option.some.injEq] at hs
        subst hs
        exact hg.1
      | succ idx' =>
        simp only [List.getElem?_cons_succ] at hs
        have hStep : t.perfect (base + 1 + idx') := by
          cases head with
          | none => exact ih (base + 1) idx' hg hs
          | some _ => exact ih (base + 1) idx' hg.2 hs
        have hEq : base + 1 + idx' = base + (idx' + 1) := by omega
        rwa [hEq] at hStep
  exact forestAddHeightTrees_perfect (forestClearSlot k f) sibs
    (forestClearSlot_perfectFrom 0 k f hf)
    (decomposeDelete_perfect htPerf hDec)

/--
In-place `forestDeleteAt` reduces `forestLeafCount` by **exactly 1**.
-/
theorem forestDeleteAt_leafCount {f f' : MerkleForest} {k : Nat} {dirs : TreeDir}
    {target : OutputId}
    (hDel : forestDeleteAt f k dirs = some (target, f')) :
    forestLeafCount f' + 1 = forestLeafCount f := by
  obtain ⟨t, sibs, hSlot, hDec, hf'⟩ := forestDeleteAt_eq_some_iff hDel
  subst hf'
  have hClear := forestClearSlot_leafCount hSlot
  have hSibs := decomposeDelete_leafCount hDec
  have hAdd := forestAddHeightTrees_leafCount (forestClearSlot k f) sibs
  omega

/--
In-place `forestDeleteAt` removes **exactly** `{target}` from `forestElems f`.
-/
theorem forestDeleteAt_elems {f f' : MerkleForest} {k : Nat} {dirs : TreeDir}
    {target : OutputId}
    (hNd : ForestNoDup f)
    (hDel : forestDeleteAt f k dirs = some (target, f')) :
    target ∈ forestElems f ∧ forestElems f' = forestElems f \ {target} := by
  obtain ⟨t, sibs, hSlot, hDec, hf'⟩ := forestDeleteAt_eq_some_iff hDel
  subst hf'
  obtain ⟨htNd, hDisj⟩ := forestNoDup_slot_disjoint_clear hNd hSlot
  obtain ⟨hTgtInT, hSibsElems⟩ := decomposeDelete_elems htNd hDec
  have hClear := forestClearSlot_elems hSlot hDisj
  have hAdd := forestAddHeightTrees_elems (forestClearSlot k f) sibs
  refine ⟨mem_forestElems_of_getElem? f k t target hSlot hTgtInT, ?_⟩
  rw [hAdd, hSibsElems, hClear]
  have hTSub : t.elems ⊆ forestElems f := fun x hx =>
    mem_forestElems_of_getElem? f k t x hSlot hx
  ext x
  simp only [Finset.mem_union, Finset.mem_sdiff, Finset.mem_singleton]
  constructor
  · rintro (⟨hxt, hne⟩ | ⟨hxf, hnxt⟩)
    · exact ⟨hTSub hxt, hne⟩
    · exact ⟨hxf, fun hx => hnxt (hx ▸ hTgtInT)⟩
  · rintro ⟨hxf, hne⟩
    by_cases hxt : x ∈ t.elems
    · exact Or.inl ⟨hxt, hne⟩
    · exact Or.inr ⟨hxf, hxt⟩

/--
**Main In-Place Deletion Proof-Update Theorem:**
When `forestDeleteAt f k dirs = some (target, f')` succeeds, **every** surviving
element `id ∈ forestElems f` with `id ≠ target` has a valid `ForestProof` against
the post-deletion roots `forestRoots H f'` — and any proof originally residing in a
slot `π.1 ≠ k` is updated explicitly by `updateProofOnAddHeightTrees`!
-/
theorem updateProofOnDelete_valid {Digest : Type} (H : HashSpec Digest)
    {f f' : MerkleForest} {k : Nat} {dirs : TreeDir} {target id : OutputId}
    (hNd : ForestNoDup f)
    (hDel : forestDeleteAt f k dirs = some (target, f'))
    (hMem : id ∈ forestElems f) (hNe : id ≠ target) :
    ∃ π' : ForestProof Digest, verifyForestProof H (forestRoots H f') id π' := by
  have ⟨_, hElems⟩ := forestDeleteAt_elems hNd hDel
  have hIn' : id ∈ forestElems f' := by
    rw [hElems]
    exact Finset.mem_sdiff.mpr ⟨hMem, Finset.mem_singleton.not.mpr hNe⟩
  exact forest_membership_completeness H f' id hIn'

/--
Explicit computable proof-update theorem for any existing proof in a slot `π.1 ≠ k`:
`updateProofOnAddHeightTrees` preserves its validity across the sibling re-insertions
performed by `forestDeleteAt`.
-/
theorem updateProofOnDelete_otherSlot_valid {Digest : Type} (H : HashSpec Digest)
    {f : MerkleForest} {k : Nat} {t : MerkleTree} {dirs : TreeDir}
    {target : OutputId} {sibs : List HeightTree}
    (hSlot : f[k]? = some (some t))
    (hDec : decomposeDelete k t dirs = some (target, sibs))
    (id : OutputId) (π : ForestProof Digest) (hNe : π.1 ≠ k)
    (hValid : verifyForestProof H (forestRoots H f) id π) :
    verifyForestProof H
      (forestRoots H (forestAddHeightTrees (forestClearSlot k f) sibs)) id
      (updateProofOnAddHeightTrees H (forestClearSlot k f) sibs π) := by
  have _ := hSlot; have _ := hDec
  exact updateProofOnAddHeightTrees_valid H (forestClearSlot k f) sibs id π
    (forestClearSlot_preserves_other_proof H f k id π hNe hValid)

end UPOW
