import Mathlib.Tactic

namespace UPOW.Ledger.Daa03

/-- Target block spacing in seconds. -/
def TARGET_SPACING : Nat := 120

/-- DAA-03-6H half-life in seconds (6 hours). -/
def HALF_LIFE_SECS : Nat := 21600

/-- Maximum per-block MTP step added to the branch-local clock (3 hours). -/
def MAX_MTP_STEP_SECS : Nat := 10800

/-- Easiest allowed target (`2^252 - 1`). -/
def POW_LIMIT : Nat := 2^252 - 1

/-- Launch-calibrated base target for 8 H/s at 120s (`floor(2^256 / 960) - 1`). -/
def BASE_TARGET : Nat := (2^256) / 960 - 1

structure DaaClock where
  elapsedSecs : Nat
  mtpSecs : Nat
  deriving DecidableEq, Repr

def genesisClock : DaaClock := ⟨0, 0⟩

/-- Removes startup upper-median lag across the first 11 mined blocks. -/
def referenceAge (nextHeight : Nat) : Nat :=
  if nextHeight ≤ 2 then 0
  else
    let k := nextHeight - 2
    k - min (k / 2) 5

/-- Advances the branch-local DAA-03-6H clock by one mined block. -/
def advanceClock (height : Nat) (prev : DaaClock) (mtp : Nat) : DaaClock :=
  if height = 0 then genesisClock
  else if height = 1 then ⟨0, mtp⟩
  else
    let rawStep := mtp - prev.mtpSecs
    let step := min rawStep MAX_MTP_STEP_SECS
    ⟨prev.elapsedSecs + step, mtp⟩

/-- Clamp raw target into valid consensus range `[1, POW_LIMIT]`. -/
def clampTarget (raw : Nat) : Nat :=
  if raw = 0 then 1 else min raw POW_LIMIT

theorem base_target_within_limit : 1 ≤ BASE_TARGET ∧ BASE_TARGET ≤ POW_LIMIT := by
  unfold BASE_TARGET POW_LIMIT
  norm_num

theorem startup_age_zero : referenceAge 0 = 0 ∧ referenceAge 1 = 0 ∧ referenceAge 2 = 0 := by
  decide

theorem age_linear_after_warmup (h : Nat) (hh : 12 ≤ h) : referenceAge h = h - 7 := by
  unfold referenceAge
  have hnot : ¬ h ≤ 2 := by omega
  simp only [hnot, ite_false]
  change (h - 2) - min ((h - 2) / 2) 5 = h - 7
  omega

theorem genesis_idle_excluded (prev : DaaClock) (mtp : Nat) :
    (advanceClock 1 prev mtp).elapsedSecs = 0 := by
  unfold advanceClock
  simp

theorem clock_monotone (height : Nat) (hh : 2 ≤ height) (prev : DaaClock) (mtp : Nat) :
    prev.elapsedSecs ≤ (advanceClock height prev mtp).elapsedSecs := by
  unfold advanceClock
  have h0 : height ≠ 0 := by omega
  have h1 : height ≠ 1 := by omega
  simp [h0, h1]

theorem clock_step_bounded (height : Nat) (hh : 2 ≤ height) (prev : DaaClock) (mtp : Nat) :
    (advanceClock height prev mtp).elapsedSecs ≤ prev.elapsedSecs + MAX_MTP_STEP_SECS := by
  unfold advanceClock
  have h0 : height ≠ 0 := by omega
  have h1 : height ≠ 1 := by omega
  simp [h0, h1]

theorem clamp_in_bounds (raw : Nat) : 1 ≤ clampTarget raw ∧ clampTarget raw ≤ POW_LIMIT := by
  unfold clampTarget
  split_ifs with hz
  · decide
  · constructor
    · exact Nat.le_min.mpr ⟨by omega, by unfold POW_LIMIT; decide⟩
    · exact Nat.min_le_right raw POW_LIMIT

end UPOW.Ledger.Daa03
