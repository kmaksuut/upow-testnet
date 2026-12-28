import UPOW.Accounting

/-!
# U-PoW Phase 4: Concrete Utreexo-Style Merkle Forest Accumulator (M-12, M-13, M-14)

This module formalizes a concrete Merkle Forest (Utreexo-style binary accumulator)
under an explicit cryptographic collision-resistance interface (`HashSpec`).
NO global `axiom`s are declared; hash injectivity (collision resistance and domain
separation between leaf and node hashes) is passed explicitly as a `structure` parameter.

- M-12: Accumulator Membership Soundness & Completeness
  (`merkle_soundness`, `merkle_completeness`, `forest_membership_soundness`,
   `forest_membership_completeness`, `merkleForestAccumulatorSpec`, `forest_rejects_deleted`)
- M-13: Accumulator Batch Update & Multiproof Correctness
  (`forestAdd_elems`, `forestAdd_perfect`, `forestAddBatch_elems`, `forestAddBatch_perfect`,
   `batchMultiproof_sound`, `forestApplyBatch_elems`, `forestApplyBatch_perfect`)
- M-14: Proof Update Correctness
  (`updateProofOnAdd_valid`, `updateProofOnAddBatch_valid`)

Scope limitation: This module formalizes binary carry-merge insertion, Merkle path
soundness/completeness, batch multiproof soundness, and exact proof updates under
insertion. Full in-place Utreexo Pollard/Stump sibling-swap deletion updates (where
deleted leaves swap with rightmost leaves) are modeled here via deterministic
rebuild from the remaining set (`forestApplyBatch`) and documented as an explicit
optimization/refinement obligation for the Rust implementation.
-/

namespace UPOW

/-! ## Explicit Cryptographic Hash Interface (NO global `axiom`) -/

/--
Explicit cryptographic assumption interface for a domain-separated binary Merkle hash.
In a concrete instantiation (e.g., BLAKE3 or SHA-256 with domain tags `"UPOW-LEAF-v1"`
and `"UPOW-NODE-v1"`), these injectivity properties hold only computationally
(collision resistance), NOT unconditionally.
-/
structure HashSpec (Digest : Type) where
  hashLeaf : OutputId → Digest
  hashNode : Digest → Digest → Digest
  leaf_inj : Function.Injective hashLeaf
  node_inj : ∀ {l₁ r₁ l₂ r₂}, hashNode l₁ r₁ = hashNode l₂ r₂ → l₁ = l₂ ∧ r₁ = r₂
  domain_sep : ∀ (id : OutputId) (l r : Digest), hashLeaf id ≠ hashNode l r

/-! ## Concrete Binary Merkle Tree -/

/-- A binary Merkle tree storing `OutputId` elements at its leaves. -/
inductive MerkleTree where
  | leaf : OutputId → MerkleTree
  | node : MerkleTree → MerkleTree → MerkleTree
  deriving DecidableEq, Repr

/-- `t.perfect k` holds iff `t` is a full, perfectly balanced binary tree of height `k`. -/
inductive MerkleTree.perfect : Nat → MerkleTree → Prop where
  | leaf (id : OutputId) : MerkleTree.perfect 0 (.leaf id)
  | node {k : Nat} {l r : MerkleTree} :
      l.perfect k → r.perfect k → MerkleTree.perfect (k + 1) (.node l r)

/-- Number of leaf slots in `t`. -/
def MerkleTree.leafCount : MerkleTree → Nat
  | .leaf _ => 1
  | .node l r => l.leafCount + r.leafCount

/-- Every perfect Merkle tree of height `k` has exactly `2 ^ k` leaves. -/
theorem MerkleTree.perfect_leafCount {k : Nat} {t : MerkleTree}
    (hp : t.perfect k) : t.leafCount = 2 ^ k := by
  induction hp with
  | leaf _ => rfl
  | node _ _ ihl ihr =>
    simp only [MerkleTree.leafCount, ihl, ihr, pow_succ]
    omega

/-- Logical finite set of `OutputId` elements committed by `t`. -/
def MerkleTree.elems : MerkleTree → UTXOSet
  | .leaf id => {id}
  | .node l r => l.elems ∪ r.elems

/-- Root digest of a Merkle tree under `H`. -/
def MerkleTree.root {Digest : Type} (H : HashSpec Digest) : MerkleTree → Digest
  | .leaf id => H.hashLeaf id
  | .node l r => H.hashNode (l.root H) (r.root H)

/--
An inclusion path from a leaf up to a tree root.
Each step `(isRight, sibling)` records whether the current hash is the **right**
child (`isRight = true`, combine `hashNode sibling cur`) or the **left** child
(`isRight = false`, combine `hashNode cur sibling`).
-/
abbrev InclusionPath (Digest : Type) := List (Bool × Digest)

/-- Fold an inclusion path bottom-up from a starting digest. -/
def foldPath {Digest : Type} (H : HashSpec Digest) (cur : Digest) :
    InclusionPath Digest → Digest
  | [] => cur
  | (false, sib) :: rest => foldPath H (H.hashNode cur sib) rest
  | (true, sib) :: rest => foldPath H (H.hashNode sib cur) rest

theorem foldPath_append {Digest : Type} (H : HashSpec Digest) (cur : Digest)
    (p₁ p₂ : InclusionPath Digest) :
    foldPath H cur (p₁ ++ p₂) = foldPath H (foldPath H cur p₁) p₂ := by
  induction p₁ generalizing cur with
  | nil => rfl
  | cons step rest ih =>
    rcases step with ⟨b, sib⟩
    cases b <;> exact ih _

/-- Verify a leaf inclusion proof against a root digest. -/
def verifyPath {Digest : Type} (H : HashSpec Digest) (root : Digest)
    (id : OutputId) (path : InclusionPath Digest) : Prop :=
  foldPath H (H.hashLeaf id) path = root

/-- Top-down helper: folding `path` from a leaf digest never equals a leaf digest when nonempty. -/
theorem foldPath_eq_leaf_iff {Digest : Type} (H : HashSpec Digest)
    (id target : OutputId) (path : InclusionPath Digest)
    (h : foldPath H (H.hashLeaf id) path = H.hashLeaf target) :
    path = [] ∧ id = target := by
  suffices gen : ∀ (p : InclusionPath Digest) (d : Digest),
      foldPath H d p = H.hashLeaf target → p = [] ∧ d = H.hashLeaf target by
    obtain ⟨hp, hd⟩ := gen path (H.hashLeaf id) h
    exact ⟨hp, H.leaf_inj hd⟩
  intro p
  induction p with
  | nil => intro d hd; exact ⟨rfl, hd⟩
  | cons step rest ih =>
    intro d hd
    rcases step with ⟨b, sib⟩
    cases b
    · have ⟨_, hNode⟩ := ih (H.hashNode d sib) hd
      exact (H.domain_sep target d sib hNode.symm).elim
    · have ⟨_, hNode⟩ := ih (H.hashNode sib d) hd
      exact (H.domain_sep target sib d hNode.symm).elim

/-- Generalized top-down soundness for `foldPath` over any tree `t`. -/
theorem foldPath_sound_rev {Digest : Type} (H : HashSpec Digest)
    (t : MerkleTree) (id : OutputId) (rpath : InclusionPath Digest)
    (h : foldPath H (H.hashLeaf id) rpath.reverse = t.root H) :
    id ∈ t.elems := by
  induction rpath generalizing t with
  | nil =>
    cases t with
    | leaf x =>
      have : id = x := H.leaf_inj h
      subst this
      simp [MerkleTree.elems]
    | node l r =>
      exact (H.domain_sep id (l.root H) (r.root H) h).elim
  | cons step rest ih =>
    rcases step with ⟨b, sib⟩
    simp only [List.reverse_cons, foldPath_append] at h
    cases t with
    | leaf x =>
      cases b
      · have hNode : H.hashNode (foldPath H (H.hashLeaf id) rest.reverse) sib =
            H.hashLeaf x := h
        exact (H.domain_sep x _ _ hNode.symm).elim
      · have hNode : H.hashNode sib (foldPath H (H.hashLeaf id) rest.reverse) =
            H.hashLeaf x := h
        exact (H.domain_sep x _ _ hNode.symm).elim
    | node l r =>
      cases b
      · have hNode : H.hashNode (foldPath H (H.hashLeaf id) rest.reverse) sib =
            H.hashNode (l.root H) (r.root H) := h
        have hLeft := (H.node_inj hNode).1
        exact Finset.mem_union.mpr (Or.inl (ih l hLeft))
      · have hNode : H.hashNode sib (foldPath H (H.hashLeaf id) rest.reverse) =
            H.hashNode (l.root H) (r.root H) := h
        have hRight := (H.node_inj hNode).2
        exact Finset.mem_union.mpr (Or.inr (ih r hRight))

/--
M-12a (Merkle Tree Membership Soundness): Under `HashSpec` (collision resistance and
domain separation), any accepted inclusion path proves `id ∈ t.elems`.

- **Assumptions:** `H : HashSpec Digest` (cryptographic collision resistance assumption).
- **Proof:** Applies `foldPath_sound_rev` to `path.reverse`.
- **Scope limits:** Computational collision resistance is an explicit assumption in `H`.
-/
theorem merkle_soundness {Digest : Type} (H : HashSpec Digest)
    (t : MerkleTree) (id : OutputId) (path : InclusionPath Digest)
    (h : verifyPath H (t.root H) id path) : id ∈ t.elems := by
  have h' : foldPath H (H.hashLeaf id) path.reverse.reverse = t.root H := by
    simpa [verifyPath] using h
  exact foldPath_sound_rev H t id path.reverse h'

/--
M-12b (Merkle Tree Membership Completeness): Every element in `t.elems` has a valid
inclusion path against `t.root H`.

- **Assumptions:** None beyond `H : HashSpec Digest` (not even injectivity is needed).
- **Proof:** Structural induction on `t`, appending `(false, r.root H)` for the left
  subtree and `(true, l.root H)` for the right subtree.
- **Scope limits:** Proof size is proportional to tree depth (equals `k` for height-`k`
  perfect trees).
-/
theorem merkle_completeness {Digest : Type} (H : HashSpec Digest)
    (t : MerkleTree) (id : OutputId) (hMem : id ∈ t.elems) :
    ∃ path : InclusionPath Digest, verifyPath H (t.root H) id path := by
  induction t with
  | leaf x =>
    have hx : id = x := by simpa [MerkleTree.elems] using hMem
    subst hx
    exact ⟨[], rfl⟩
  | node l r ihl ihr =>
    simp only [MerkleTree.elems, Finset.mem_union] at hMem
    rcases hMem with hl | hr
    · obtain ⟨p, hp⟩ := ihl hl
      refine ⟨p ++ [(false, r.root H)], ?_⟩
      simp [verifyPath, foldPath_append, foldPath, MerkleTree.root] at hp ⊢
      rw [hp]
    · obtain ⟨p, hp⟩ := ihr hr
      refine ⟨p ++ [(true, l.root H)], ?_⟩
      simp [verifyPath, foldPath_append, foldPath, MerkleTree.root] at hp ⊢
      rw [hp]

/-! ## Concrete Utreexo-Style Merkle Forest -/

/--
A Utreexo-style Merkle Forest indexed by tree height `k = 0, 1, 2, ...`.
Slot `k` holds `some t` (where `t.perfect k`) iff bit `k` of the leaf count is `1`.
-/
abbrev MerkleForest := List (Option MerkleTree)

/-- Every occupied slot `k` (offset by `base`) holds a perfect Merkle tree of height `k`. -/
def ForestPerfectFrom : Nat → MerkleForest → Prop
  | _, [] => True
  | k, none :: rest => ForestPerfectFrom (k + 1) rest
  | k, some t :: rest => t.perfect k ∧ ForestPerfectFrom (k + 1) rest

/-- Standard forest invariant starting at height `0`. -/
abbrev ForestPerfect (f : MerkleForest) : Prop := ForestPerfectFrom 0 f

/-- Vector of optional root digests committed by a Merkle Forest. -/
def forestRoots {Digest : Type} (H : HashSpec Digest) (f : MerkleForest) :
    List (Option Digest) :=
  f.map (Option.map (MerkleTree.root H))

/-- Total logical element set represented by a Merkle Forest. -/
def forestElems : MerkleForest → UTXOSet
  | [] => ∅
  | none :: rest => forestElems rest
  | some t :: rest => t.elems ∪ forestElems rest

/-- Total leaf count (number of leaf slots) in a Merkle Forest. -/
def forestLeafCount : MerkleForest → Nat
  | [] => 0
  | none :: rest => forestLeafCount rest
  | some t :: rest => t.leafCount + forestLeafCount rest

/-- Number of non-empty roots stored by a validator for a Merkle Forest. -/
def forestActiveRoots : MerkleForest → Nat
  | [] => 0
  | none :: rest => forestActiveRoots rest
  | some _ :: rest => 1 + forestActiveRoots rest

/-- Proof of membership in a Merkle Forest: `(slotIndex, inclusionPath)`. -/
abbrev ForestProof (Digest : Type) := Nat × InclusionPath Digest

/-- Verify a forest membership proof against the vector of optional root digests. -/
def verifyForestProof {Digest : Type} (H : HashSpec Digest)
    (roots : List (Option Digest)) (id : OutputId) (π : ForestProof Digest) : Prop :=
  ∃ r, roots[π.1]? = some (some r) ∧ verifyPath H r id π.2

/-- Helper relating `forestRoots[k]?` to `f[k]?`. -/
theorem forestRoots_getElem?_eq_some {Digest : Type} (H : HashSpec Digest)
    (f : MerkleForest) (k : Nat) (r : Digest) :
    (forestRoots H f)[k]? = some (some r) ↔
      ∃ t, f[k]? = some (some t) ∧ t.root H = r := by
  simp only [forestRoots, List.getElem?_map]
  cases hf : f[k]? with
  | none => simp
  | some opt =>
    cases opt with
    | none => simp
    | some t => simp

theorem mem_forestElems_of_getElem? (f : MerkleForest) (k : Nat) (t : MerkleTree)
    (id : OutputId) (hSlot : f[k]? = some (some t)) (hMem : id ∈ t.elems) :
    id ∈ forestElems f := by
  induction f generalizing k with
  | nil => simp at hSlot
  | cons head rest ih =>
    cases k with
    | zero =>
      simp only [List.getElem?_cons_zero, Option.some.injEq] at hSlot
      subst hSlot
      exact Finset.mem_union.mpr (Or.inl hMem)
    | succ k' =>
      simp only [List.getElem?_cons_succ] at hSlot
      cases head with
      | none => exact ih k' hSlot
      | some t₀ => exact Finset.mem_union.mpr (Or.inr (ih k' hSlot))

theorem exists_slot_of_mem_forestElems (f : MerkleForest) (id : OutputId)
    (hMem : id ∈ forestElems f) :
    ∃ (k : Nat) (t : MerkleTree), f[k]? = some (some t) ∧ id ∈ t.elems := by
  induction f with
  | nil => simp [forestElems] at hMem
  | cons head rest ih =>
    cases head with
    | none =>
      obtain ⟨k, t, hSlot, ht⟩ := ih hMem
      exact ⟨k + 1, t, by simpa [List.getElem?_cons_succ] using hSlot, ht⟩
    | some t₀ =>
      simp only [forestElems, Finset.mem_union] at hMem
      rcases hMem with h0 | hr
      · exact ⟨0, t₀, rfl, h0⟩
      · obtain ⟨k, t, hSlot, ht⟩ := ih hr
        exact ⟨k + 1, t, by simpa [List.getElem?_cons_succ] using hSlot, ht⟩

/--
M-12c (Merkle Forest Membership Soundness): Any accepted `ForestProof` against
`forestRoots H f` guarantees `id ∈ forestElems f`.

- **Assumptions:** `H : HashSpec Digest` (collision resistance + domain separation).
- **Proof:** Unwraps the matching slot tree `t` via `forestRoots_getElem?_eq_some`,
  applies `merkle_soundness`, and lifts via `mem_forestElems_of_getElem?`.
- **Scope limits:** Does not prove cryptographic collision resistance of a concrete hash.
-/
theorem forest_membership_soundness {Digest : Type} (H : HashSpec Digest)
    (f : MerkleForest) (id : OutputId) (π : ForestProof Digest)
    (h : verifyForestProof H (forestRoots H f) id π) :
    id ∈ forestElems f := by
  obtain ⟨r, hRoot, hPath⟩ := h
  obtain ⟨t, hSlot, htRoot⟩ := (forestRoots_getElem?_eq_some H f π.1 r).mp hRoot
  subst htRoot
  exact mem_forestElems_of_getElem? f π.1 t id hSlot (merkle_soundness H t id π.2 hPath)

/--
M-12d (Merkle Forest Membership Completeness): Every element in `forestElems f`
admits a valid `ForestProof` against `forestRoots H f`.

- **Assumptions:** None beyond `H : HashSpec Digest`.
- **Proof:** Locates slot `(k, t)` containing `id`, then applies `merkle_completeness`.
- **Scope limits:** Witness generation requires knowing the full tree (Proof Provider / archive).
-/
theorem forest_membership_completeness {Digest : Type} (H : HashSpec Digest)
    (f : MerkleForest) (id : OutputId) (hMem : id ∈ forestElems f) :
    ∃ π : ForestProof Digest, verifyForestProof H (forestRoots H f) id π := by
  obtain ⟨k, t, hSlot, ht⟩ := exists_slot_of_mem_forestElems f id hMem
  obtain ⟨p, hp⟩ := merkle_completeness H t id ht
  exact ⟨(k, p), t.root H, (forestRoots_getElem?_eq_some H f k (t.root H)).mpr ⟨t, hSlot, rfl⟩, hp⟩

/--
M-12e: Concrete instantiation of `UPOW.AccumulatorSpec` using `MerkleForest`
and any canonical encoder `encode : UTXOSet → MerkleForest` preserving elements
(`∀ s, forestElems (encode s) = s`).
-/
def merkleForestAccumulatorSpec {Digest : Type} (H : HashSpec Digest)
    (encode : UTXOSet → MerkleForest)
    (hEncode : ∀ s, forestElems (encode s) = s) : AccumulatorSpec where
  Root := List (Option Digest)
  Proof := ForestProof Digest
  commit := fun s => forestRoots H (encode s)
  verify := fun r id π => verifyForestProof H r id π
  sound := by
    intro s id π hVer
    rw [← hEncode s]
    exact forest_membership_soundness H (encode s) id π hVer

/--
M-12f: Any deleted Cold element has no accepted `ForestProof` against the
post-deletion forest commitment.
-/
theorem forest_rejects_deleted {Digest : Type} (H : HashSpec Digest)
    (encode : UTXOSet → MerkleForest) (hEncode : ∀ s, forestElems (encode s) = s)
    (cold spent : UTXOSet) (id : OutputId) (hDel : id ∉ cold \ spent) :
    ¬ ∃ π, verifyForestProof H (forestRoots H (encode (cold \ spent))) id π :=
  accumulator_rejects_deleted (merkleForestAccumulatorSpec H encode hEncode)
    cold spent id hDel

/-! ## M-13: Accumulator Batch Update & Multiproof Correctness -/

/--
Utreexo binary carry-merge insertion of a height-`k` tree `t` into a forest
starting at slot `k`. Equivalent to binary addition with carry.
-/
def forestAddTree : MerkleForest → MerkleTree → MerkleForest
  | [], t => [some t]
  | none :: rest, t => some t :: rest
  | some s :: rest, t => none :: forestAddTree rest (.node s t)

/-- Insert a single new `OutputId` leaf into a Utreexo-style Merkle Forest. -/
def forestAdd (f : MerkleForest) (id : OutputId) : MerkleForest :=
  forestAddTree f (.leaf id)

theorem forestAddTree_elems (f : MerkleForest) (t : MerkleTree) :
    forestElems (forestAddTree f t) = t.elems ∪ forestElems f := by
  induction f generalizing t with
  | nil => simp [forestAddTree, forestElems]
  | cons head rest ih =>
    cases head with
    | none => simp [forestAddTree, forestElems]
    | some s =>
      simp only [forestAddTree, forestElems, ih, MerkleTree.elems]
      ext x; simp [or_comm, or_left_comm, or_assoc]

/--
M-13a: Single-element binary carry-merge insertion adds exactly `id` to `forestElems`.
-/
theorem forestAdd_elems (f : MerkleForest) (id : OutputId) :
    forestElems (forestAdd f id) = insert id (forestElems f) := by
  simp [forestAdd, forestAddTree_elems, MerkleTree.elems]

theorem forestAddTree_leafCount (f : MerkleForest) (t : MerkleTree) :
    forestLeafCount (forestAddTree f t) = t.leafCount + forestLeafCount f := by
  induction f generalizing t with
  | nil => simp [forestAddTree, forestLeafCount]
  | cons head rest ih =>
    cases head with
    | none => simp [forestAddTree, forestLeafCount]
    | some s =>
      simp only [forestAddTree, forestLeafCount, ih, MerkleTree.leafCount]
      omega

theorem forestAdd_leafCount (f : MerkleForest) (id : OutputId) :
    forestLeafCount (forestAdd f id) = forestLeafCount f + 1 := by
  simp [forestAdd, forestAddTree_leafCount, MerkleTree.leafCount]
  omega

theorem forestAddTree_perfectFrom (k : Nat) (f : MerkleForest) (t : MerkleTree)
    (hf : ForestPerfectFrom k f) (ht : t.perfect k) :
    ForestPerfectFrom k (forestAddTree f t) := by
  induction f generalizing k t with
  | nil => exact ⟨ht, trivial⟩
  | cons head rest ih =>
    cases head with
    | none => exact ⟨ht, hf⟩
    | some s => exact ih (k + 1) (.node s t) hf.2 (MerkleTree.perfect.node hf.1 ht)

/--
M-13b: Binary carry-merge insertion preserves the `ForestPerfect` invariant.
-/
theorem forestAdd_perfect (f : MerkleForest) (id : OutputId)
    (hf : ForestPerfect f) : ForestPerfect (forestAdd f id) :=
  forestAddTree_perfectFrom 0 f (.leaf id) hf (MerkleTree.perfect.leaf id)

/-- Deterministic batch insertion of a list of `OutputId`s. -/
def forestAddBatch (f : MerkleForest) (batch : List OutputId) : MerkleForest :=
  batch.foldl forestAdd f

/--
M-13c: Batch insertion adds exactly `batch.toFinset` to `forestElems`.
-/
theorem forestAddBatch_elems (f : MerkleForest) (batch : List OutputId) :
    forestElems (forestAddBatch f batch) = forestElems f ∪ batch.toFinset := by
  induction batch generalizing f with
  | nil => simp [forestAddBatch]
  | cons x rest ih =>
    simp only [forestAddBatch, List.foldl_cons] at *
    rw [ih (forestAdd f x), forestAdd_elems]
    ext y; simp [or_comm]

/--
M-13d: Batch insertion preserves `ForestPerfect`.
-/
theorem forestAddBatch_perfect (f : MerkleForest) (batch : List OutputId)
    (hf : ForestPerfect f) : ForestPerfect (forestAddBatch f batch) := by
  induction batch generalizing f with
  | nil => exact hf
  | cons x rest ih =>
    simp only [forestAddBatch, List.foldl_cons] at *
    exact ih (forestAdd f x) (forestAdd_perfect f x hf)

/--
M-13e: Canonical forest construction from a list of `OutputId`s.
Always satisfies `ForestPerfect` and commits to the exact finite set `xs.toFinset`.
-/
def forestOfList (xs : List OutputId) : MerkleForest :=
  forestAddBatch [] xs

theorem forestOfList_elems (xs : List OutputId) :
    forestElems (forestOfList xs) = xs.toFinset := by
  simp [forestOfList, forestAddBatch_elems, forestElems]

theorem forestOfList_perfect (xs : List OutputId) :
    ForestPerfect (forestOfList xs) :=
  forestAddBatch_perfect [] xs trivial

/--
Concrete Batch Multiproof: pairs each deleted leaf with its slot/path witness
(in a wire encoding, shared ancestor hashes across sibling paths are deduplicated
into a compact pool and expanded deterministically into `entries` before verification).
-/
abbrev BatchMultiproof (Digest : Type) := List (OutputId × ForestProof Digest)

/-- Verify a batch multiproof against `roots` covering all elements of `spent`. -/
def verifyBatchMultiproof {Digest : Type} (H : HashSpec Digest)
    (roots : List (Option Digest)) (spent : List OutputId)
    (mp : BatchMultiproof Digest) : Prop :=
  mp.map Prod.fst = spent ∧
  ∀ entry ∈ mp, verifyForestProof H roots entry.1 entry.2

/--
M-13f (Batch Multiproof Soundness): Every element covered by an accepted
`BatchMultiproof` belongs to `forestElems f`.

- **Assumptions:** `H : HashSpec Digest` and `verifyBatchMultiproof H (forestRoots H f) spent mp`.
- **Proof:** Maps each `id ∈ spent` to its corresponding entry in `mp` and invokes
  `forest_membership_soundness`.
- **Scope limits:** Assumes the wire-format deduplicated multiproof pool has already
  been canonically expanded into individual paths.
-/
theorem batchMultiproof_sound {Digest : Type} (H : HashSpec Digest)
    (f : MerkleForest) (spent : List OutputId) (mp : BatchMultiproof Digest)
    (h : verifyBatchMultiproof H (forestRoots H f) spent mp) :
    spent.toFinset ⊆ forestElems f := by
  intro id hMem
  have hL : id ∈ spent := List.mem_toFinset.mp hMem
  rw [← h.1] at hL
  obtain ⟨entry, hEntry, hEq⟩ := List.mem_map.mp hL
  rw [← hEq]
  exact forest_membership_soundness H f entry.1 entry.2 (h.2 entry hEntry)

/--
Deterministic batch update removing `spent` from `f` and inserting `promote`.
Uses canonical sorted reconstruction (`Finset.sort`) to guarantee identical roots
across all validators regardless of node history.
-/
noncomputable def forestApplyBatch (f : MerkleForest) (spent promote : UTXOSet) :
    MerkleForest := by
  classical
  haveI : LinearOrder OutputId :=
    LinearOrder.lift' (fun id => toLex (id.txid, id.outputIndex)) (by
      intro a b h
      cases a; cases b
      simp only [Equiv.apply_eq_iff_eq, Prod.mk.injEq] at h
      obtain ⟨h1, h2⟩ := h
      subst h1; subst h2; rfl)
  exact forestOfList (((forestElems f \ spent) ∪ promote).sort (· ≤ ·))

/--
M-13g: `forestApplyBatch` produces a `ForestPerfect` forest committing to
exact elements `(forestElems f \ spent) ∪ promote`.
-/
theorem forestApplyBatch_elems (f : MerkleForest) (spent promote : UTXOSet) :
    forestElems (forestApplyBatch f spent promote) = (forestElems f \ spent) ∪ promote := by
  classical
  unfold forestApplyBatch
  rw [forestOfList_elems]
  ext id
  simp

theorem forestApplyBatch_perfect (f : MerkleForest) (spent promote : UTXOSet) :
    ForestPerfect (forestApplyBatch f spent promote) := by
  classical
  exact forestOfList_perfect _

/-! ## M-14: Proof Update Correctness Under Insertion -/

/--
Tracks a valid path inside the **incoming carry tree** `u` as `forestAddTree` merges
`u` upward with existing occupied forest slots `some gs`.
Since `gs` is placed on the **left** and `u` on the **right** (`MerkleTree.node gs u`),
we append `(true, gs.root H)` at each merge step.
-/
def updateCarryProof {Digest : Type} (H : HashSpec Digest) :
    Nat → MerkleForest → InclusionPath Digest → ForestProof Digest
  | k, [], path => (k, path)
  | k, none :: _, path => (k, path)
  | k, some gs :: rest, path =>
      updateCarryProof H (k + 1) rest (path ++ [(true, gs.root H)])

/--
Transforms a valid `ForestProof` `(targetSlot, path)` pointing into the **existing**
forest `f` during binary carry-merge insertion of a tree `t` at slot `k`.

When `targetSlot = k` and slot `k` holds `some s`, `s` merges on the **left** with
`t` on the **right** (`.node s t`), so we append `(false, t.root H)` and switch to
`updateCarryProof` to track `.node s t` upward through subsequent carries!
-/
def updateProofOnAddTree {Digest : Type} (H : HashSpec Digest) :
    Nat → MerkleForest → MerkleTree → ForestProof Digest → ForestProof Digest
  | _, [], _, π => π
  | _, none :: _, _, π => π
  | k, some s :: rest, t, (targetSlot, path) =>
      if targetSlot = k then
        updateCarryProof H (k + 1) rest (path ++ [(false, t.root H)])
      else
        updateProofOnAddTree H (k + 1) rest (.node s t) (targetSlot, path)

/-- Update an existing `ForestProof` when a new leaf `newId` is inserted via `forestAdd`. -/
def updateProofOnAdd {Digest : Type} (H : HashSpec Digest)
    (f : MerkleForest) (newId : OutputId) (π : ForestProof Digest) : ForestProof Digest :=
  updateProofOnAddTree H 0 f (.leaf newId) π

/-- Helper: suffix verification shifted by base slot index `k`. -/
def verifyProofFrom {Digest : Type} (H : HashSpec Digest) (k : Nat)
    (f : MerkleForest) (id : OutputId) (π : ForestProof Digest) : Prop :=
  k ≤ π.1 ∧ ∃ t, f[π.1 - k]? = some (some t) ∧ verifyPath H (t.root H) id π.2

theorem verifyForestProof_iff_from_zero {Digest : Type} (H : HashSpec Digest)
    (f : MerkleForest) (id : OutputId) (π : ForestProof Digest) :
    verifyForestProof H (forestRoots H f) id π ↔ verifyProofFrom H 0 f id π := by
  simp only [verifyForestProof, verifyProofFrom, Nat.zero_le, true_and, Nat.sub_zero]
  constructor
  · rintro ⟨r, hR, hP⟩
    obtain ⟨t, hS, htR⟩ := (forestRoots_getElem?_eq_some H f π.1 r).mp hR
    subst htR
    exact ⟨t, hS, hP⟩
  · rintro ⟨t, hS, hP⟩
    exact ⟨t.root H, (forestRoots_getElem?_eq_some H f π.1 (t.root H)).mpr ⟨t, hS, rfl⟩, hP⟩

/-- Correctness of `updateCarryProof` for any proof inside the incoming carry tree. -/
theorem updateCarryProof_validFrom {Digest : Type} (H : HashSpec Digest)
    (k : Nat) (f : MerkleForest) (u : MerkleTree) (id : OutputId)
    (path : InclusionPath Digest) (hPath : verifyPath H (u.root H) id path) :
    verifyProofFrom H k (forestAddTree f u) id (updateCarryProof H k f path) := by
  induction f generalizing k u path with
  | nil =>
    exact ⟨Nat.le_refl k, u, by simp [forestAddTree, updateCarryProof], hPath⟩
  | cons head rest ih =>
    cases head with
    | none =>
      exact ⟨Nat.le_refl k, u, by simp [forestAddTree, updateCarryProof], hPath⟩
    | some gs =>
      simp only [updateCarryProof, forestAddTree]
      have hMerged : verifyPath H ((MerkleTree.node gs u).root H) id
          (path ++ [(true, gs.root H)]) := by
        simp only [verifyPath, foldPath_append, foldPath, MerkleTree.root] at hPath ⊢
        rw [hPath]
      obtain ⟨hle, tr, hSl, hPa⟩ := ih (k + 1) (.node gs u) (path ++ [(true, gs.root H)]) hMerged
      refine ⟨by omega, tr, ?_, hPa⟩
      have hpos : (updateCarryProof H (k + 1) rest (path ++ [(true, gs.root H)])).1 - k =
          ((updateCarryProof H (k + 1) rest (path ++ [(true, gs.root H)])).1 - (k + 1)) + 1 := by
        omega
      rw [hpos, List.getElem?_cons_succ]
      exact hSl

/-- Correctness of `updateProofOnAddTree` for any proof in the existing forest suffix. -/
theorem updateProofOnAddTree_validFrom {Digest : Type} (H : HashSpec Digest)
    (k : Nat) (f : MerkleForest) (t : MerkleTree) (id : OutputId)
    (π : ForestProof Digest) (hValid : verifyProofFrom H k f id π) :
    verifyProofFrom H k (forestAddTree f t) id (updateProofOnAddTree H k f t π) := by
  induction f generalizing k t π with
  | nil =>
    obtain ⟨_, tree, hSlot, _⟩ := hValid
    simp at hSlot
  | cons head rest ih =>
    rcases π with ⟨slot, path⟩
    cases head with
    | none =>
      simp only [updateProofOnAddTree, forestAddTree]
      obtain ⟨hle, tree, hSlot, hPath⟩ := hValid
      have hne : slot ≠ k := by
        intro heq; subst heq; simp at hSlot
      have hsub : slot - k = (slot - (k + 1)) + 1 := by omega
      rw [hsub, List.getElem?_cons_succ] at hSlot
      refine ⟨hle, tree, ?_, hPath⟩
      rw [hsub, List.getElem?_cons_succ]
      exact hSlot
    | some s =>
      simp only [updateProofOnAddTree, forestAddTree]
      by_cases hEq : slot = k
      · subst slot
        simp only [ite_true]
        obtain ⟨_, tree, hSlot, hPath⟩ := hValid
        simp only [Nat.sub_self, List.getElem?_cons_zero, Option.some.injEq] at hSlot
        subst hSlot
        have hNewPath : verifyPath H ((MerkleTree.node s t).root H) id
            (path ++ [(false, t.root H)]) := by
          simp only [verifyPath, foldPath_append, foldPath, MerkleTree.root] at hPath ⊢
          rw [hPath]
        obtain ⟨hle', tr, hSl, hPa⟩ :=
          updateCarryProof_validFrom H (k + 1) rest (.node s t) id
            (path ++ [(false, t.root H)]) hNewPath
        refine ⟨by omega, tr, ?_, hPa⟩
        have hpos : (updateCarryProof H (k + 1) rest (path ++ [(false, t.root H)])).1 - k =
            ((updateCarryProof H (k + 1) rest (path ++ [(false, t.root H)])).1 - (k + 1)) + 1 := by
          omega
        rw [hpos, List.getElem?_cons_succ]
        exact hSl
      · simp only [hEq, ite_false]
        obtain ⟨hle, tree, hSlot, hPath⟩ := hValid
        have hsub : slot - k = (slot - (k + 1)) + 1 := by omega
        rw [hsub, List.getElem?_cons_succ] at hSlot
        have hValid' : verifyProofFrom H (k + 1) rest id (slot, path) :=
          ⟨by omega, tree, hSlot, hPath⟩
        obtain ⟨hle', tr, hSl, hPa⟩ := ih (k + 1) (.node s t) (slot, path) hValid'
        refine ⟨by omega, tr, ?_, hPa⟩
        have hpos : (updateProofOnAddTree H (k + 1) rest (.node s t) (slot, path)).1 - k =
            ((updateProofOnAddTree H (k + 1) rest (.node s t) (slot, path)).1 - (k + 1)) + 1 := by
          omega
        rw [hpos, List.getElem?_cons_succ]
        exact hSl

/--
M-14a (Proof Update Correctness Under Insertion): Updating a valid membership proof
via `updateProofOnAdd` preserves validity after inserting any new leaf `newId` into
the Merkle Forest.

- **Assumptions:** `verifyForestProof H (forestRoots H f) id π`.
- **Proof:** Reduces via `verifyForestProof_iff_from_zero` to `updateProofOnAddTree_validFrom`
  (and `updateCarryProof_validFrom` for upward carry merges).
- **Scope limits:** Covers insertion proof updates; in-place Pollard/Stump sibling-swap
  updates for deletions remain a Rust refinement obligation.
-/
theorem updateProofOnAdd_valid {Digest : Type} (H : HashSpec Digest)
    (f : MerkleForest) (id newId : OutputId) (π : ForestProof Digest)
    (hValid : verifyForestProof H (forestRoots H f) id π) :
    verifyForestProof H (forestRoots H (forestAdd f newId)) id
      (updateProofOnAdd H f newId π) := by
  rw [verifyForestProof_iff_from_zero] at hValid ⊢
  exact updateProofOnAddTree_validFrom H 0 f (.leaf newId) id π hValid

/-- Iterated proof update across a batch of newly inserted leaves. -/
def updateProofOnAddBatch {Digest : Type} (H : HashSpec Digest) :
    MerkleForest → List OutputId → ForestProof Digest → ForestProof Digest
  | _, [], π => π
  | f, newId :: rest, π =>
      updateProofOnAddBatch H (forestAdd f newId) rest (updateProofOnAdd H f newId π)

/--
M-14b (Batch Insertion Proof Update Correctness): Iterating `updateProofOnAdd` over
any batch of additions preserves membership proof validity against `forestAddBatch`.
-/
theorem updateProofOnAddBatch_valid {Digest : Type} (H : HashSpec Digest)
    (f : MerkleForest) (batch : List OutputId) (id : OutputId)
    (π : ForestProof Digest)
    (hValid : verifyForestProof H (forestRoots H f) id π) :
    verifyForestProof H (forestRoots H (forestAddBatch f batch)) id
      (updateProofOnAddBatch H f batch π) := by
  induction batch generalizing f π with
  | nil => exact hValid
  | cons newId rest ih =>
    simp only [forestAddBatch, List.foldl_cons, updateProofOnAddBatch] at *
    exact ih (forestAdd f newId) (updateProofOnAdd H f newId π)
      (updateProofOnAdd_valid H f id newId π hValid)

end UPOW
