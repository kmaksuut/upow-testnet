import UPOW

/-!
# Negative Control 1: Dropping `minActiveVersion ≤ hdr.version`

Isolated test copy demonstrating that if the version-downgrade guard is removed
from `ValidHeaderPoW`, an obsolete `hdr.version = 0` header passes validation even
when `rule.minActiveVersion = 1`.
-/

namespace UPOW.Phase77.NegControl

def WeakValidHeaderPoW (mhf : UPOW.Pow.MemoryHardInterface) (rule : UPOW.Pow.ActivePowRule)
    (chainId expectedTarget epochLen : Nat) (blockHashAt : Nat → List Nat)
    (hdr : UPOW.Pow.PowHeader) : Prop :=
  -- INTENTIONALLY OMITTED: rule.minActiveVersion ≤ hdr.version
  hdr.chainId = chainId ∧
  hdr.difficultyTarget = expectedTarget ∧
  hdr.epochSeedRef = UPOW.Pow.deriveEpochSeed rule.seedHash chainId ⟨hdr.version⟩ hdr.height epochLen blockHashAt ∧
  ∃ params,
    rule.paramsForVersion hdr.version = some params ∧
    UPOW.Pow.ValidMHFParams params ∧
    UPOW.Pow.digestMeetsTarget (UPOW.Pow.bytesToNatBE (UPOW.Pow.computePowDigest mhf rule params hdr))
      hdr.difficultyTarget

/-- Witness showing an obsolete `version = 0` header is erroneously accepted. -/
theorem downgrade_accepted_without_guard :
    let mhf : UPOW.Pow.MemoryHardInterface :=
      { eval := fun p _ _ => List.replicate p.outputBytes 0
        output_len := fun _ _ _ => List.length_replicate }
    let rule : UPOW.Pow.ActivePowRule :=
      { minActiveVersion := 1
        paramsForVersion := fun _ => some UPOW.Pow.candidateArgon2dParams
        finalHash := fun _ => [0]
        seedHash := fun _ => [0] }
    let hdr : UPOW.Pow.PowHeader :=
      { version := 0, chainId := 1, height := 0,
        prevBlockHash := [], txRoot := [], witnessRoot := [],
        stateRoot := [], historyMmrRoot := [], timestamp := 0,
        difficultyTarget := 1, epochSeedRef := [0], nonce := 0,
        extranonceHash := [] }
    hdr.version < rule.minActiveVersion ∧
    WeakValidHeaderPoW mhf rule 1 1 2 (fun _ => []) hdr := by
  dsimp only
  refine ⟨by decide, rfl, rfl, rfl, UPOW.Pow.candidateArgon2dParams, rfl,
    UPOW.Pow.candidateArgon2dParams_valid, ?_⟩
  unfold UPOW.Pow.digestMeetsTarget UPOW.Pow.bytesToNatBE
  decide

end UPOW.Phase77.NegControl
