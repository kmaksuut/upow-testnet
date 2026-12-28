import UPOW.FeePolicy

/-!
# U-PoW Phase 7.6: Exact Integer Fixed-Point ASERT (`aserti3-2d`), Timestamps & Coinbase Maturity

Formalizes the exact integer fixed-point specification of `aserti3-2d` (NO floating-point
arithmetic, identical across ARM64 and x86-64) with the standard coefficients:
- `asertRadix = 65536` (`2^16`)
- cubic approximation of `2^(f / 2^16)`:
  `((195766423245049 * f + 971821376 * f^2 + 5127 * f^3 + 2^47) / 2^48) + 65536`

Proves:
- `asertPolyFactor_bounds`: `∀ f < 65536, 65536 ≤ asertPolyFactor f ∧ asertPolyFactor f < 131072`
- `asertPolyFactor_mono`: monotonicity on `[0, 65535]`
- `asert_on_schedule_fixed_point`: exact target preservation on schedule
- `asert_target_clamped` & `asert_target_pos`: target always in `[1, powLimit]`
- `ValidTimestampWindow` & `timewarp_bounded_by_mtp`: Median-Time-Past monotonicity
- `isCoinbaseMature` & `immature_coinbase_cannot_spend`

Zero `sorry`, zero `admit`, zero global `axiom`.
-/

namespace UPOW

/-! ## 1. Exact Integer Fixed-Point ASERT (`aserti3-2d`) -/

def asertRadix : Nat := 65536
def asertC1 : Nat := 195766423245049
def asertC2 : Nat := 971821376
def asertC3 : Nat := 5127

/--
Exact integer cubic polynomial factor approximating `65536 * 2^(f / 65536)`
for `0 ≤ f < 65536` (16.48 fixed-point, rounded half-up via `+ 2^47`).
-/
def asertPolyFactor (f : Nat) : Nat :=
  (asertC1 * f + asertC2 * f ^ 2 + asertC3 * f ^ 3 + 2 ^ 47) / 2 ^ 48 + asertRadix

/--
`asertPolyFactor f` always lies strictly in `[65536, 131072)` (i.e., `[1.0, 2.0)` in
16-bit fixed point) for every valid fractional input `f < 65536`.
-/
theorem asertPolyFactor_bounds (f : Nat) (hf : f < asertRadix) :
    asertRadix ≤ asertPolyFactor f ∧ asertPolyFactor f < 2 * asertRadix := by
  constructor
  · unfold asertPolyFactor; omega
  · unfold asertRadix at hf
    unfold asertPolyFactor asertRadix asertC1 asertC2 asertC3
    have h1 : 195766423245049 * f ≤ 195766423245049 * 65535 := Nat.mul_le_mul_left _ (by omega)
    have hf2 : f ^ 2 ≤ 65535 ^ 2 := Nat.pow_le_pow_left (by omega) 2
    have h2 : 971821376 * f ^ 2 ≤ 971821376 * 65535 ^ 2 := Nat.mul_le_mul_left _ hf2
    have hf3 : f ^ 3 ≤ 65535 ^ 3 := Nat.pow_le_pow_left (by omega) 3
    have h3 : 5127 * f ^ 3 ≤ 5127 * 65535 ^ 3 := Nat.mul_le_mul_left _ hf3
    have hMax :
        195766423245049 * 65535 + 971821376 * 65535 ^ 2 + 5127 * 65535 ^ 3 + 2 ^ 47 <
        65536 * 2 ^ 48 := by norm_num
    have hSumLe :
        195766423245049 * f + 971821376 * f ^ 2 + 5127 * f ^ 3 + 2 ^ 47 ≤
        195766423245049 * 65535 + 971821376 * 65535 ^ 2 + 5127 * 65535 ^ 3 + 2 ^ 47 :=
      Nat.add_le_add_right (Nat.add_le_add (Nat.add_le_add h1 h2) h3) (2 ^ 47)
    have hNum :
        195766423245049 * f + 971821376 * f ^ 2 + 5127 * f ^ 3 + 2 ^ 47 <
        65536 * 2 ^ 48 :=
      lt_of_le_of_lt hSumLe hMax
    have hNum' :
        195766423245049 * f + 971821376 * f ^ 2 + 5127 * f ^ 3 + 2 ^ 47 <
        2 ^ 48 * 65536 :=
      Nat.lt_of_lt_of_eq hNum (Nat.mul_comm 65536 (2 ^ 48))
    have hDiv :
        (195766423245049 * f + 971821376 * f ^ 2 + 5127 * f ^ 3 + 2 ^ 47) / 2 ^ 48 < 65536 :=
      Nat.div_lt_of_lt_mul hNum'
    have hTotal := Nat.add_lt_add_right hDiv 65536
    exact hTotal

/-- `asertPolyFactor` is monotonically non-decreasing in `f`. -/
theorem asertPolyFactor_mono {f₁ f₂ : Nat} (hle : f₁ ≤ f₂) :
    asertPolyFactor f₁ ≤ asertPolyFactor f₂ := by
  unfold asertPolyFactor
  apply Nat.add_le_add_right
  apply Nat.div_le_div_right
  have h1 : asertC1 * f₁ ≤ asertC1 * f₂ := Nat.mul_le_mul_left _ hle
  have h2 : asertC2 * f₁ ^ 2 ≤ asertC2 * f₂ ^ 2 :=
    Nat.mul_le_mul_left _ (Nat.pow_le_pow_left hle 2)
  have h3 : asertC3 * f₁ ^ 3 ≤ asertC3 * f₂ ^ 3 :=
    Nat.mul_le_mul_left _ (Nat.pow_le_pow_left hle 3)
  omega

/-- Zero fractional part gives the exact identity factor `65536` (`1.0`). -/
theorem asertPolyFactor_zero : asertPolyFactor 0 = asertRadix := by
  unfold asertPolyFactor asertRadix
  decide

/--
Full integer fixed-point `aserti3-2d` target calculation (truncating division toward zero
via `Int.tdiv`, clamped to `[1, powLimit]`).
-/
def calculateAsertTarget
    (anchorTarget targetSpacing halfLife : Nat)
    (timeDelta : Int) (heightDelta : Int) (powLimit : Nat) : Nat :=
  let num : Int := (timeDelta - (targetSpacing : Int) * (heightDelta + 1)) * (asertRadix : Int)
  let exponent : Int := Int.tdiv num (halfLife : Int)
  let numShifts : Int := exponent.fdiv (asertRadix : Int)
  let frac : Nat := (exponent.fmod (asertRadix : Int)).toNat
  let factor : Nat := asertPolyFactor frac
  let scaled : Nat := anchorTarget * factor
  let shifted : Nat :=
    if numShifts < 0 then
      scaled >>> (-numShifts).toNat
    else
      scaled <<< numShifts.toNat
  let raw : Nat := shifted / asertRadix
  max 1 (min powLimit raw)

/-- `calculateAsertTarget` is always strictly positive (`≥ 1`). -/
theorem asert_target_pos
    (anchorTarget targetSpacing halfLife : Nat)
    (timeDelta heightDelta : Int) (powLimit : Nat) :
    1 ≤ calculateAsertTarget anchorTarget targetSpacing halfLife timeDelta heightDelta powLimit := by
  unfold calculateAsertTarget
  exact Nat.le_max_left 1 _

/-- Whenever `1 ≤ powLimit`, `calculateAsertTarget` is clamped into `[1, powLimit]`. -/
theorem asert_target_clamped
    (anchorTarget targetSpacing halfLife : Nat)
    (timeDelta heightDelta : Int) (powLimit : Nat) (hPow : 1 ≤ powLimit) :
    let t := calculateAsertTarget anchorTarget targetSpacing halfLife timeDelta heightDelta powLimit
    1 ≤ t ∧ t ≤ powLimit := by
  refine ⟨asert_target_pos _ _ _ _ _ _, ?_⟩
  unfold calculateAsertTarget
  exact max_le hPow (Nat.min_le_left _ _)

/--
**Exact On-Schedule Fixed Point:**
When the chain runs strictly on schedule (`timeDelta = targetSpacing * (heightDelta + 1)`)
and `1 ≤ anchorTarget ≤ powLimit`, `calculateAsertTarget` returns `anchorTarget` **exactly**
with zero rounding drift!
-/
theorem asert_on_schedule_fixed_point
    (anchorTarget targetSpacing halfLife : Nat) (heightDelta : Int) (powLimit : Nat)
    (hLo : 1 ≤ anchorTarget) (hHi : anchorTarget ≤ powLimit) :
    calculateAsertTarget anchorTarget targetSpacing halfLife
      ((targetSpacing : Int) * (heightDelta + 1)) heightDelta powLimit = anchorTarget := by
  unfold calculateAsertTarget
  simp only [sub_self, zero_mul, Int.zero_tdiv, Int.zero_fdiv, Int.zero_fmod,
    Int.toNat_zero, lt_self_iff_false, ite_false, asertPolyFactor_zero]
  have hShift : (anchorTarget * asertRadix) <<< 0 = anchorTarget * asertRadix := by simp
  rw [hShift, Nat.mul_div_cancel anchorTarget (by unfold asertRadix; omega)]
  rw [Nat.min_eq_right hHi, Nat.max_eq_right hLo]

/-! ## 2. Timestamp Validity Window & Time-Warp Bound -/

/-- Consensus timestamp validity rule using Median-Time-Past (MTP) and max future drift. -/
def ValidTimestampWindow (mtp networkTime maxFutureDrift ts : Nat) : Prop :=
  mtp < ts ∧ ts ≤ networkTime + maxFutureDrift

/--
Any block obeying `ValidTimestampWindow` advances strictly past MTP and cannot push
its timestamp beyond `networkTime + maxFutureDrift`, bounding forward time-warp.
-/
theorem timewarp_bounded_by_mtp {mtp networkTime maxFutureDrift ts : Nat}
    (hValid : ValidTimestampWindow mtp networkTime maxFutureDrift ts) :
    mtp < ts ∧ ts - mtp ≤ networkTime + maxFutureDrift - mtp := by
  obtain ⟨hLo, hHi⟩ := hValid
  exact ⟨hLo, Nat.sub_le_sub_right hHi mtp⟩

/-! ## 3. Coinbase Maturity Rule -/

/-- A coinbase output created at `creationHeight` is spendable at `currentHeight`
iff at least `maturity` confirmations have elapsed. -/
def isCoinbaseMature (creationHeight currentHeight maturity : Nat) : Prop :=
  creationHeight + maturity ≤ currentHeight

/-- Immature coinbase outputs cannot be spent before `creationHeight + maturity`. -/
theorem immature_coinbase_cannot_spend {creationHeight currentHeight maturity : Nat}
    (hTooYoung : currentHeight < creationHeight + maturity) :
    ¬ isCoinbaseMature creationHeight currentHeight maturity := by
  unfold isCoinbaseMature
  omega

end UPOW
