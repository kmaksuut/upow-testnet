import UPOW.Pow.Target

/-!
# U-PoW PoW Module 6: Decoupled Difficulty Target Bounds (P-07)

Connects the Phase 7.6 exact integer fixed-point `aserti3-2d` calculation
(`UPOW.calculateAsertTarget`) cleanly to the PoW layer without coupling it to the
internal memory-hard function or consensus hash suite.

Zero `sorry`, zero `admit`, zero global `axiom`.
-/

namespace UPOW.Pow

/-- **P-07a:** Next PoW target computed by `aserti3-2d` always lies strictly in `[1, powLimit]`. -/
theorem pow_difficulty_target_clamped
    (anchorTarget targetSpacing halfLife : Nat)
    (timeDelta heightDelta : Int) (powLimit : Nat) (hPow : 1 ≤ powLimit) :
    let nextTarget :=
      UPOW.calculateAsertTarget anchorTarget targetSpacing halfLife timeDelta heightDelta powLimit
    1 ≤ nextTarget ∧ nextTarget ≤ powLimit :=
  UPOW.asert_target_clamped anchorTarget targetSpacing halfLife timeDelta heightDelta powLimit hPow

/-- **P-07b (No Overflow Beyond `powLimit`):** Returned target never exceeds `powLimit`. -/
theorem pow_difficulty_no_overflow
    (anchorTarget targetSpacing halfLife : Nat)
    (timeDelta heightDelta : Int) (powLimit : Nat) (hPow : 1 ≤ powLimit) :
    UPOW.calculateAsertTarget anchorTarget targetSpacing halfLife timeDelta heightDelta powLimit ≤
      powLimit :=
  (pow_difficulty_target_clamped anchorTarget targetSpacing halfLife timeDelta heightDelta
    powLimit hPow).2

/-- **P-07c (On-Schedule Stability):** On schedule, `aserti3-2d` preserves `anchorTarget` exactly. -/
theorem pow_on_schedule_preserves_target
    (anchorTarget targetSpacing halfLife : Nat) (heightDelta : Int) (powLimit : Nat)
    (hLo : 1 ≤ anchorTarget) (hHi : anchorTarget ≤ powLimit) :
    UPOW.calculateAsertTarget anchorTarget targetSpacing halfLife
      ((targetSpacing : Int) * (heightDelta + 1)) heightDelta powLimit = anchorTarget :=
  UPOW.asert_on_schedule_fixed_point anchorTarget targetSpacing halfLife heightDelta powLimit hLo hHi

end UPOW.Pow
