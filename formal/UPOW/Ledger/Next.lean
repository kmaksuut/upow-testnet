import Mathlib.Tactic

namespace UPOW.Next

def reward (h : Nat) : Nat :=
  if h = 0 then 0 else if h ≤ 525960 then 100000000000 else
  if h ≤ 1051920 then 50000000000 else if h ≤ 1577880 then 25000000000 else
  if h ≤ 2103840 then 12500000000 else 10000000000

def issued (h : Nat) : Nat :=
  if h ≤ 525960 then h * 100000000000 else
  if h ≤ 1051920 then 52596000000000000 + (h - 525960) * 50000000000 else
  if h ≤ 1577880 then 78894000000000000 + (h - 1051920) * 25000000000 else
  if h ≤ 2103840 then 92043000000000000 + (h - 1577880) * 12500000000 else
  98617500000000000 + (h - 2103840) * 10000000000

theorem step (h : Nat) : issued (h+1) = issued h + reward (h+1) := by
  unfold issued reward
  split_ifs <;> first | contradiction | omega

theorem tail (h : Nat) (hh : 2103840 < h) : reward h = 10000000000 := by
  unfold reward
  split_ifs <;> omega

theorem no_cap (bound : Nat) : ∃ h, bound < issued h := by
  refine ⟨2103841 + bound, ?_⟩
  unfold issued
  split_ifs <;> omega

theorem fits (h : Nat) (hh : h < 2^64) : issued h < 2^128 := by
  unfold issued
  split_ifs <;> omega

theorem at_transition : issued 2103840 = 98617500000000000 := by decide

theorem relay_conservation (a b c pay fee : Nat)
    (ha : pay + fee ≤ a) (hb : pay ≤ b) :
    (a - (pay + fee)) + (b - pay + (pay + fee)) + (c + pay) = a + b + c := by
  omega

theorem split_feasible (n ab bd ac cd : Nat) (positive : 0 < n) :
    (0 < n ∧ n - min (min n ab) bd ≤ min ac cd) ↔
    n ≤ min ab bd + min ac cd := by
  omega

theorem split_conservation (n ab bd : Nat) :
    min (min n ab) bd + (n - min (min n ab) bd) = n := by
  omega

theorem response_window (confirmed next delay : Nat)
    (within : next < confirmed + delay) :
    ¬ confirmed + delay ≤ next := by omega

def minimumFee (bytes : Nat) : Nat := (bytes + 4095) / 4096

theorem fee_positive (bytes : Nat) (h : 0 < bytes) : 0 < minimumFee bytes := by
  unfold minimumFee
  omega

theorem fee_exact (bytes fee : Nat) :
    minimumFee bytes ≤ fee ↔ bytes ≤ 4096 * fee := by
  unfold minimumFee
  omega

theorem fee_monotone (a b : Nat) (h : a ≤ b) : minimumFee a ≤ minimumFee b := by
  unfold minimumFee
  omega

theorem fee_frame_limit (bytes : Nat) (h : bytes ≤ 524288) : minimumFee bytes ≤ 128 := by
  unfold minimumFee
  omega

theorem fee_burn_balance (inputs outputs fee burn : Nat)
    (balanced : inputs = outputs + fee + burn) :
    inputs - (outputs + fee) = burn := by omega

end UPOW.Next
