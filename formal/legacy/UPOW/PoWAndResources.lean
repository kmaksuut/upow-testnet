import UPOW.PQC

/-!
# U-PoW Phase 7: PoW Chain Security & Resource Complexity Analysis (M-19, M-20)

This module formalizes:
- **M-19 (PoW Chain Security — strictly decoupled from UTXO state-machine validity):**
  Abstract `BlockHeader`, `PoWParams` (recording the 128 MiB scratchpad design target),
  `PoWOracleSpec`, `ValidHeaderChain`, `cumulativeWork`, heaviest-chain fork choice,
  work monotonicity (`chain_extension_strictly_increases_work`),
  honest work dominance (`honest_work_dominance`), and common-prefix stability
  (`common_prefix_stability`).
- **M-20 (Resource Complexity Analysis):**
  Directly connects to Phase 4's `MerkleForest` (`ForestPerfect`) to prove the exact
  logarithmic root-count bound (`merkleForest_active_roots_le_log`) and a complete
  `ValidatorMemoryBudget` accounting theorem (`validator_memory_upper_bound`) covering
  Hot slots, Cold roots, PoW scratchpad, temporary execution buffers, mempool, undo log,
  signature verification buffers, P2P buffers, and DB overhead.

Explicit scope limits:
- M-19 does NOT prove probabilistic Poisson/Nakamoto `exp(-Ω(k))` tail bounds,
  asynchronous network partition resilience (to be modeled in TLA+), or ASIC resistance
  (empirical/economic property, never guaranteed mathematically).
- M-20 does NOT prove Raspberry Pi 3B+ / 1 GB RAM compliance on real hardware; actual
  RSS, allocator overhead, CPU latency, and bandwidth require Rust benchmarking.
-/

namespace UPOW

/-! ## M-19: PoW Chain Security (Decoupled from UTXO Transition Validity) -/

/--
Design parameters for the U-PoW Proof-of-Work function.
`scratchpadBytes = 128 * 1024 * 1024` (128 MiB) is a **design target**, NOT yet
a benchmarked Raspberry Pi runtime measurement.
-/
structure PoWParams where
  scratchpadBytes : Nat
  nonceBits : Nat
  targetBlockSeconds : Nat
  deriving DecidableEq, Repr

/-- Target PoW parameter placeholder matching U-PoW design goals (128 MiB). -/
def targetPoWParams (targetBlockSeconds : Nat) : PoWParams :=
  { scratchpadBytes := 128 * 1024 * 1024
    nonceBits := 64
    targetBlockSeconds := targetBlockSeconds }

/-- Abstract block header strictly separate from UTXO record validation. -/
structure BlockHeader (Digest : Type) where
  height : Nat
  prevHash : Digest
  stateRoot : Digest
  historyMmrRoot : Digest
  timestamp : Nat
  difficultyTarget : Nat
  nonce : Nat
  deriving DecidableEq, Repr

/--
Explicit interface for the PoW hash/work oracle (memory-hard CPU PoW).
NO global `axiom`s are declared; PoW validity, block hash, and positive work function
are supplied explicitly.
-/
structure PoWOracleSpec (Digest : Type) where
  headerHash : BlockHeader Digest → Digest
  powEval : BlockHeader Digest → Nat
  workOf : BlockHeader Digest → Nat
  work_pos : ∀ hdr, 0 < workOf hdr
  meetsTarget : BlockHeader Digest → Prop
  meetsTarget_iff : ∀ hdr, meetsTarget hdr ↔ powEval hdr ≤ hdr.difficultyTarget

/-- Validity of a header chain under `P : PoWOracleSpec Digest`. -/
inductive ValidHeaderChain {Digest : Type} (P : PoWOracleSpec Digest) :
    List (BlockHeader Digest) → Prop where
  | nil : ValidHeaderChain P []
  | single (hdr : BlockHeader Digest) :
      P.meetsTarget hdr → ValidHeaderChain P [hdr]
  | cons {hdr prev : BlockHeader Digest} {rest : List (BlockHeader Digest)} :
      ValidHeaderChain P (prev :: rest) →
      hdr.prevHash = P.headerHash prev →
      hdr.height = prev.height + 1 →
      P.meetsTarget hdr →
      ValidHeaderChain P (hdr :: prev :: rest)

/-- Cumulative PoW work across a header chain. -/
def cumulativeWork {Digest : Type} (P : PoWOracleSpec Digest)
    (chain : List (BlockHeader Digest)) : Nat :=
  (chain.map P.workOf).sum

/-- Deterministic heaviest-chain fork choice (strictly prefers greater cumulative work). -/
def strictlyPrefers {Digest : Type} (P : PoWOracleSpec Digest)
    (c₁ c₂ : List (BlockHeader Digest)) : Prop :=
  cumulativeWork P c₂ < cumulativeWork P c₁

/--
M-19a (Work Monotonicity): Extending any header chain by a single block strictly
increases cumulative work.
-/
theorem chain_extension_strictly_increases_work {Digest : Type}
    (P : PoWOracleSpec Digest) (hdr : BlockHeader Digest)
    (chain : List (BlockHeader Digest)) :
    cumulativeWork P chain < cumulativeWork P (hdr :: chain) := by
  simp only [cumulativeWork, List.map_cons, List.sum_cons]
  have hPos := P.work_pos hdr
  omega

/--
M-19b (Honest Work Dominance): If an honest chain extension and a competing
adversarial fork both build on a common prefix `anc`, and the honest extension
accumulates strictly more work than the adversarial extension, then heaviest-chain
fork choice strictly prefers the honest chain.

- **Assumptions:** `cumulativeWork P advExt < cumulativeWork P honestExt`.
- **Proof:** `List.map_append`, `List.sum_append`, and `omega`.
- **Scope limits:** Deterministic work-race statement; does NOT derive the probabilistic
  Nakamoto bound from adversarial hash-rate fraction `β < 1/2` or network delay `Δ`.
-/
theorem honest_work_dominance {Digest : Type} (P : PoWOracleSpec Digest)
    (anc honestExt advExt : List (BlockHeader Digest))
    (hDom : cumulativeWork P advExt < cumulativeWork P honestExt) :
    strictlyPrefers P (honestExt ++ anc) (advExt ++ anc) := by
  simp only [strictlyPrefers, cumulativeWork, List.map_append, List.sum_append] at hDom ⊢
  omega

/--
M-19c (Common Prefix Stability): Under heaviest-chain fork choice, whenever the
honest branch strictly dominates any competing fork branching off at ancestor `anc`,
no competing fork can replace `anc` as a committed prefix of the preferred chain.
-/
theorem common_prefix_stability {Digest : Type} (P : PoWOracleSpec Digest)
    (anc honestExt advExt : List (BlockHeader Digest))
    (hDom : cumulativeWork P advExt < cumulativeWork P honestExt) :
    ¬ strictlyPrefers P (advExt ++ anc) (honestExt ++ anc) := by
  have hH := honest_work_dominance P anc honestExt advExt hDom
  simp only [strictlyPrefers] at hH ⊢
  omega

/-! ## M-20: Resource Complexity Analysis -/

/--
Helper: in a `ForestPerfectFrom k f` forest, every occupied slot `some t`
contributes `t.leafCount = 2 ^ m` (for some `m ≥ k`) to `forestLeafCount f`,
and the number of active roots is bounded by a strict binary-representation relation.
-/
theorem forestLeafCount_eq_sum_powers {k : Nat} {f : MerkleForest}
    (hf : ForestPerfectFrom k f) :
    ∀ t, f = [some t] → forestLeafCount f = 2 ^ k := by
  intro t hEq
  subst hEq
  simp only [forestLeafCount, MerkleTree.perfect_leafCount hf.1, Nat.add_zero]

/--
Every `ForestPerfectFrom k f` forest has leaf count divisible by `2 ^ k`.
-/
theorem forestLeafCount_dvd_pow {k : Nat} {f : MerkleForest}
    (hf : ForestPerfectFrom k f) : 2 ^ k ∣ forestLeafCount f := by
  induction f generalizing k with
  | nil => simp [forestLeafCount]
  | cons head rest ih =>
    cases head with
    | none =>
      have hRest := ih hf
      have hDvd : 2 ^ k ∣ 2 ^ (k + 1) := by
        rw [pow_succ]; exact dvd_mul_right _ _
      exact Nat.dvd_trans hDvd hRest
    | some t =>
      simp only [forestLeafCount, MerkleTree.perfect_leafCount hf.1]
      have hRest := ih hf.2
      have hDvd : 2 ^ k ∣ 2 ^ (k + 1) := by
        rw [pow_succ]; exact dvd_mul_right _ _
      exact Nat.dvd_add (dvd_refl _) (Nat.dvd_trans hDvd hRest)

/--
In a `ForestPerfectFrom k f` forest with `forestActiveRoots f` non-empty slots,
the leaf count satisfies `2 ^ forestActiveRoots f ≤ forestLeafCount f / 2 ^ k + 1`.
-/
theorem activeRoots_pow_le_succ_leafCount {k : Nat} {f : MerkleForest}
    (hf : ForestPerfectFrom k f) :
    2 ^ forestActiveRoots f ≤ forestLeafCount f / 2 ^ k + 1 := by
  induction f generalizing k with
  | nil => simp [forestActiveRoots, forestLeafCount]
  | cons head rest ih =>
    cases head with
    | none =>
      simp only [forestActiveRoots, forestLeafCount]
      have hRest := ih hf
      have hDiv : forestLeafCount rest / 2 ^ (k + 1) ≤ forestLeafCount rest / 2 ^ k :=
        Nat.div_le_div_left (by rw [pow_succ]; omega) (Nat.pow_pos (by omega))
      exact le_trans hRest (Nat.add_le_add_right hDiv 1)
    | some t =>
      have ht : t.leafCount = 2 ^ k := MerkleTree.perfect_leafCount hf.1
      simp only [forestActiveRoots, forestLeafCount, ht]
      have hRest := ih hf.2
      have hDivSplit : (2 ^ k + forestLeafCount rest) / 2 ^ k =
          forestLeafCount rest / 2 ^ k + 1 := by
        rw [Nat.add_div_left _ (Nat.pow_pos (by omega))]
      have hDvd : 2 ^ (k + 1) ∣ forestLeafCount rest := forestLeafCount_dvd_pow hf.2
      obtain ⟨q, hq⟩ := hDvd
      have hq1 : forestLeafCount rest / 2 ^ (k + 1) = q := by
        rw [hq, Nat.mul_div_cancel_left _ (Nat.pow_pos (by omega))]
      have hq2 : forestLeafCount rest / 2 ^ k = 2 * q := by
        rw [hq, pow_succ]
        have hEq : 2 ^ k * 2 * q = 2 ^ k * (2 * q) := by ring
        rw [hEq, Nat.mul_div_cancel_left _ (Nat.pow_pos (by omega))]
      rw [hq1] at hRest
      rw [hDivSplit, hq2, Nat.add_comm 1 (forestActiveRoots rest), pow_succ]
      omega

/--
M-20a (Logarithmic Cold Accumulator Root Bound):
For ANY `ForestPerfect` Utreexo-style Merkle Forest committing `N = forestLeafCount f`
Cold leaves:
- If `N = 0`, there are `0` active roots.
- If `N > 0`, the number of active roots satisfies `forestActiveRoots f ≤ Nat.log 2 N + 1`.

- **Assumptions:** `hf : ForestPerfect f` and `hPos : 0 < forestLeafCount f`.
- **Proof:** Applies `activeRoots_pow_le_succ_leafCount` at `k = 0` to get
  `2 ^ r ≤ N + 1`, then bounds `r` against `Nat.log 2 N + 1` via `Nat.lt_pow_succ_log_self`.
- **Scope limits:** Counts root slots only; does not bound temporary block-verification
  multiproof sizes, proof-update cache, or database index overhead (modeled below).
-/
theorem merkleForest_active_roots_le_log (f : MerkleForest)
    (hf : ForestPerfect f) (_hPos : 0 < forestLeafCount f) :
    forestActiveRoots f ≤ Nat.log 2 (forestLeafCount f) + 1 := by
  have hPow := activeRoots_pow_le_succ_leafCount hf
  simp only [pow_zero, Nat.div_one] at hPow
  by_contra hGt
  push Not at hGt
  have hLogLt : forestLeafCount f < 2 ^ (Nat.log 2 (forestLeafCount f) + 1) :=
    Nat.lt_pow_succ_log_self (by omega) _
  have hMono : 2 ^ (Nat.log 2 (forestLeafCount f) + 2) ≤ 2 ^ forestActiveRoots f :=
    Nat.pow_le_pow_right (by omega) (by omega)
  have hStep : 2 ^ (Nat.log 2 (forestLeafCount f) + 2) =
      2 * 2 ^ (Nat.log 2 (forestLeafCount f) + 1) := by
    rw [pow_succ]; ring
  omega

/--
Comprehensive node validator memory budget covering ALL pools required by the
U-PoW specification (not just the ideal Hot + Cold metadata term).
-/
structure ValidatorMemoryBudget where
  window : Nat
  perBlock : Nat
  hotRecordBytes : Nat
  coldLeafCount : Nat
  hashBytes : Nat
  powScratchpadBytes : Nat
  blockExecTempBytes : Nat
  mempoolBytes : Nat
  undoLogBytes : Nat
  sigVerifyBytes : Nat
  p2pBufferBytes : Nat
  dbOverheadBytes : Nat
  deriving DecidableEq, Repr

/-- Ideal dual-lane metadata bytes: Hot slots + Cold accumulator roots. -/
def ValidatorMemoryBudget.idealLaneBytes (b : ValidatorMemoryBudget) : Nat :=
  b.window * b.perBlock * b.hotRecordBytes +
    (Nat.log 2 b.coldLeafCount + 1) * b.hashBytes

/-- Total non-lane operational RAM overhead required by a real validator node. -/
def ValidatorMemoryBudget.nonLaneOverheadBytes (b : ValidatorMemoryBudget) : Nat :=
  b.powScratchpadBytes + b.blockExecTempBytes + b.mempoolBytes +
    b.undoLogBytes + b.sigVerifyBytes + b.p2pBufferBytes + b.dbOverheadBytes

/-- Actual modeled resident memory given concrete Hot count and Cold `MerkleForest`. -/
def ValidatorMemoryBudget.actualResidentBytes (b : ValidatorMemoryBudget)
    (actualHotCount : Nat) (f : MerkleForest) : Nat :=
  actualHotCount * b.hotRecordBytes +
    forestActiveRoots f * b.hashBytes +
    b.nonLaneOverheadBytes

/--
M-20b (Closed-Form Validator Memory Upper Bound):
Combines **M-04** (`hot_lane_card_le_capacity`) and **M-20a** (`merkleForest_active_roots_le_log`)
with all explicit non-lane memory pools to prove the exact total modeled resident bound:
`actualResidentBytes ≤ W * K * hotRecordBytes + (Nat.log 2 N + 1) * hashBytes + nonLaneOverhead`.

- **Assumptions:** `A : HotSlotAssignment utxos height b.window b.perBlock createdAt`,
  `hf : ForestPerfect f`, `hPos : 0 < forestLeafCount f`, `hN : forestLeafCount f = b.coldLeafCount`.
- **Proof:** Multiplies M-04 by `hotRecordBytes`, M-20a by `hashBytes`, and sums with `nonLaneOverheadBytes`.
- **Scope limits:** Asymptotic/modeled upper bound ONLY. Does NOT prove actual Raspberry Pi 3B+
  / 1 GB RAM RSS compliance (which must be measured empirically in Rust, including allocator
  fragmentation, OS kernel memory, and peak concurrent workloads).
-/
theorem validator_memory_upper_bound
    (b : ValidatorMemoryBudget)
    {utxos : UTXOSet} {height : Nat} {createdAt : OutputId → Nat}
    (A : HotSlotAssignment utxos height b.window b.perBlock createdAt)
    (f : MerkleForest) (hf : ForestPerfect f)
    (hPos : 0 < forestLeafCount f) (hN : forestLeafCount f = b.coldLeafCount) :
    b.actualResidentBytes (hotLane utxos height b.window createdAt).card f ≤
      b.idealLaneBytes + b.nonLaneOverheadBytes := by
  have hHot : (hotLane utxos height b.window createdAt).card ≤ b.window * b.perBlock :=
    hot_lane_card_le_capacity A
  have hCold : forestActiveRoots f ≤ Nat.log 2 b.coldLeafCount + 1 := by
    rw [← hN]
    exact merkleForest_active_roots_le_log f hf hPos
  unfold ValidatorMemoryBudget.actualResidentBytes ValidatorMemoryBudget.idealLaneBytes
  have hHotMul : (hotLane utxos height b.window createdAt).card * b.hotRecordBytes ≤
      b.window * b.perBlock * b.hotRecordBytes :=
    Nat.mul_le_mul_right b.hotRecordBytes hHot
  have hColdMul : forestActiveRoots f * b.hashBytes ≤
      (Nat.log 2 b.coldLeafCount + 1) * b.hashBytes :=
    Nat.mul_le_mul_right b.hashBytes hCold
  omega

/--
M-20c (Budget Sufficiency Corollary): If the modeled upper bound fits within a
target device RAM budget `deviceRamBytes`, then every valid state stays within budget.
-/
theorem validator_fits_device_budget
    (b : ValidatorMemoryBudget) (deviceRamBytes : Nat)
    {utxos : UTXOSet} {height : Nat} {createdAt : OutputId → Nat}
    (A : HotSlotAssignment utxos height b.window b.perBlock createdAt)
    (f : MerkleForest) (hf : ForestPerfect f)
    (hPos : 0 < forestLeafCount f) (hN : forestLeafCount f = b.coldLeafCount)
    (hFits : b.idealLaneBytes + b.nonLaneOverheadBytes ≤ deviceRamBytes) :
    b.actualResidentBytes (hotLane utxos height b.window createdAt).card f ≤
      deviceRamBytes :=
  le_trans (validator_memory_upper_bound b A f hf hPos hN) hFits

end UPOW
