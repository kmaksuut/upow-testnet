import UPOW.Pow.HeaderEncoding

/-!
# U-PoW PoW Module 3: Deterministic Epoch Seed & Reorg Determinism (P-03, P-09)

- **P-03 (`epochAnchorHeight`, `epochAnchorHeight_le_height`, `epochSeed_deterministic`):**
  Epoch seed depends strictly on a past/current deterministic ancestor height
  `(height / epochLen) * epochLen ≤ height` — never on an unknown future block.
- **P-09 (`reorg_seed_depends_only_on_ancestor`):**
  After any reorg onto a new canonical branch, the epoch seed is uniquely determined
  by that branch's ancestor hash at `epochAnchorHeight`, `chainId`, and `algoVersion`.

Zero `sorry`, zero `admit`, zero global `axiom`.
-/

namespace UPOW.Pow

/-- Deterministic anchor height for a given `height` and positive `epochLen`. -/
def epochAnchorHeight (height epochLen : Nat) : Nat :=
  (height / epochLen) * epochLen

/-- **P-03a:** The anchor height never points into the future (`anchor ≤ height`). -/
theorem epochAnchorHeight_le_height (height epochLen : Nat) :
    epochAnchorHeight height epochLen ≤ height := by
  unfold epochAnchorHeight
  exact Nat.div_mul_le_self height epochLen

/-- Two blocks within the same epoch share the exact same anchor height. -/
theorem same_epoch_same_anchor {h₁ h₂ epochLen : Nat}
    (hSame : h₁ / epochLen = h₂ / epochLen) :
    epochAnchorHeight h₁ epochLen = epochAnchorHeight h₂ epochLen := by
  unfold epochAnchorHeight
  rw [hSame]

/-- Pure domain-separated epoch seed derivation function. -/
def deriveEpochSeed (hashFn : List Nat → List Nat)
    (chainId : Nat) (algoVersion : PowAlgoVersion)
    (height epochLen : Nat) (blockHashAt : Nat → List Nat) : List Nat :=
  let anchor := epochAnchorHeight height epochLen
  hashFn (UPOW.frameTagged (powDomainTagId .saltV1)
    (chainId :: algoVersion.id :: anchor :: blockHashAt anchor))

/--
**P-03b (Deterministic Epoch Seed):**
Any two nodes sharing the same `chainId`, `algoVersion`, `epochLen`, `height`,
and canonical ancestor block hash derive the **exact same** epoch seed.
-/
theorem epochSeed_deterministic (hashFn : List Nat → List Nat)
    (chainId : Nat) (algoVersion : PowAlgoVersion)
    (height epochLen : Nat) (bh₁ bh₂ : Nat → List Nat)
    (hAgree : bh₁ (epochAnchorHeight height epochLen) = bh₂ (epochAnchorHeight height epochLen)) :
    deriveEpochSeed hashFn chainId algoVersion height epochLen bh₁ =
    deriveEpochSeed hashFn chainId algoVersion height epochLen bh₂ := by
  unfold deriveEpochSeed
  dsimp only
  rw [hAgree]

/--
**P-09 (Reorg Seed Determinism):**
If a reorg replaces branch `A` with branch `B`, the resulting epoch seed depends
strictly on branch `B`'s anchor block hash and `algoVersion` — never retaining stale
seed state from abandoned branch `A`.
-/
theorem reorg_seed_depends_only_on_ancestor (hashFn : List Nat → List Nat)
    (chainId : Nat) (algoVersion : PowAlgoVersion)
    (height epochLen : Nat) (branchB branchDirect : Nat → List Nat)
    (hMatchB : branchB (epochAnchorHeight height epochLen) =
               branchDirect (epochAnchorHeight height epochLen)) :
    deriveEpochSeed hashFn chainId algoVersion height epochLen branchB =
    deriveEpochSeed hashFn chainId algoVersion height epochLen branchDirect :=
  epochSeed_deterministic hashFn chainId algoVersion height epochLen branchB branchDirect hMatchB

end UPOW.Pow
