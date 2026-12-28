import UPOW.Pow.ResourceBounds

/-!
# U-PoW PoW Module 9: Explicit External Security Assumptions & Non-Guarantees

**NO global `axiom`s are declared in this file or anywhere in `UPOW/`.**
This module explicitly labels what Lean 4 does **NOT** prove:
1. `TMTOHardnessAssumption`: computational time-memory tradeoff hardness of the chosen
   memory-hard function (e.g., RFC 9106 Argon2d).
2. `PoWFinalHashAssumption`: preimage/collision resistance of the final PoW digest hash.
3. `ASICResistanceNonGuarantee`: documents explicitly as a type-level contract that
   no software PoW specification guarantees permanent immunity from specialized ASICs.

Zero `sorry`, zero `admit`, zero global `axiom`.
-/

namespace UPOW.Pow

/-- Explicit computational assumption interface for MHF time-memory tradeoff hardness. -/
structure TMTOHardnessAssumption where
  params : PowMHFParams
  valid_params : ValidMHFParams params
  /-- Abstract statement: reducing memory below `memoryKiB` imposes a penalty factor `≥ penaltyRatio`. -/
  reducedMemKiB : Nat
  penaltyRatio : Nat
  tmto_claim : Prop

/-- Explicit computational assumption interface for the final PoW digest hash. -/
structure PoWFinalHashAssumption where
  hashAlg : UPOW.HashAlgorithm
  preimageSecurityBits : Nat
  collisionSecurityBits : Nat
  assumption_statement : Prop

/--
Explicit epistemological record stating that ASIC resistance is **empirically
monitored, NOT mathematically guaranteed** by any software PoW definition.
-/
structure ASICResistanceNonGuarantee where
  asicEfficiencyRatioMeasured : Option Nat
  hardwareBenchmarkCompleted : Bool
  note : String

end UPOW.Pow
