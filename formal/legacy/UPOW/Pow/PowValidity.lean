import UPOW.Pow.Difficulty

/-!
# U-PoW PoW Module 7: PoW Validity & Algorithm Version Binding (P-08)

Combines canonical header encoding (P-01), domain separation (P-02), deterministic
epoch seed (P-03), pure MHF interface (P-04/P-05), canonical target comparison (P-06),
and version-downgrade prevention (P-08) into `ValidHeaderPoW`.

Zero `sorry`, zero `admit`, zero global `axiom`.
-/

namespace UPOW.Pow

/-- Active PoW upgrade rule fixing minimum permitted version and its MHF parameters. -/
structure ActivePowRule where
  minActiveVersion : Nat
  paramsForVersion : Nat → Option PowMHFParams
  finalHash : List Nat → List Nat
  seedHash : List Nat → List Nat

/-- Compute the final PoW digest for `hdr` using `mhf` and `rule`. -/
def computePowDigest (mhf : MemoryHardInterface) (rule : ActivePowRule)
    (params : PowMHFParams) (hdr : PowHeader) : List Nat :=
  let preimage := encodePowHeader hdr
  let salt := UPOW.frameTagged (powDomainTagId .saltV1)
    (hdr.chainId :: hdr.version :: hdr.epochSeedRef)
  let x := mhf.eval params preimage salt
  rule.finalHash (UPOW.frameTagged (powDomainTagId .finalV1) (UPOW.framePair preimage x))

/-- Complete PoW validity predicate for a block header against an active consensus context. -/
def ValidHeaderPoW (mhf : MemoryHardInterface) (rule : ActivePowRule)
    (chainId expectedTarget epochLen : Nat) (blockHashAt : Nat → List Nat)
    (hdr : PowHeader) : Prop :=
  rule.minActiveVersion ≤ hdr.version ∧
  hdr.chainId = chainId ∧
  hdr.difficultyTarget = expectedTarget ∧
  hdr.epochSeedRef = deriveEpochSeed rule.seedHash chainId ⟨hdr.version⟩ hdr.height epochLen blockHashAt ∧
  ∃ params,
    rule.paramsForVersion hdr.version = some params ∧
    ValidMHFParams params ∧
    digestMeetsTarget (bytesToNatBE (computePowDigest mhf rule params hdr)) hdr.difficultyTarget

/--
**P-08a (Algorithm Version Downgrade Rejection):**
Any block header claiming an obsolete PoW algorithm version (`hdr.version < rule.minActiveVersion`)
is unconditionally rejected as invalid PoW.
-/
theorem downgrade_version_rejected (mhf : MemoryHardInterface) (rule : ActivePowRule)
    (chainId expectedTarget epochLen : Nat) (blockHashAt : Nat → List Nat)
    (hdr : PowHeader) (hOld : hdr.version < rule.minActiveVersion) :
    ¬ ValidHeaderPoW mhf rule chainId expectedTarget epochLen blockHashAt hdr := by
  intro hValid
  have hGe : rule.minActiveVersion ≤ hdr.version := hValid.1
  omega

/-- **P-08b (Determinism):** Equal headers and contexts produce identical PoW validity results. -/
theorem validHeaderPoW_deterministic (mhf : MemoryHardInterface) (rule : ActivePowRule)
    (chainId expectedTarget epochLen : Nat) (bh₁ bh₂ : Nat → List Nat)
    (hdr₁ hdr₂ : PowHeader)
    (hHdr : hdr₁ = hdr₂)
    (hSeed : bh₁ (epochAnchorHeight hdr₁.height epochLen) =
             bh₂ (epochAnchorHeight hdr₁.height epochLen)) :
    ValidHeaderPoW mhf rule chainId expectedTarget epochLen bh₁ hdr₁ ↔
    ValidHeaderPoW mhf rule chainId expectedTarget epochLen bh₂ hdr₂ := by
  subst hHdr
  unfold ValidHeaderPoW
  rw [epochSeed_deterministic rule.seedHash chainId ⟨hdr₁.version⟩ hdr₁.height epochLen bh₁ bh₂ hSeed]

end UPOW.Pow
