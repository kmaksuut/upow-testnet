import Mathlib.Tactic

namespace UPOW.Next

/-- Blocks per annual emission era (365.25 days at 120s target spacing). -/
def ERA : Nat := 262980

/-- Authoritative `UPOW-TESTNET-2` 6-year smooth annual step-down emission schedule (in uni).
    Era 1: 1000, Era 2: 700, Era 3: 500, Era 4: 350, Era 5: 240, Era 6: 160, Tail: 100 UPOW.
    Genesis (h = 0) pays 0. No premine, no founder allocation, uncapped duration. -/
def reward (h : Nat) : Nat :=
  if h = 0 then 0 else
  if h ≤ 262980 then 100000000000 else
  if h ≤ 525960 then 70000000000 else
  if h ≤ 788940 then 50000000000 else
  if h ≤ 1051920 then 35000000000 else
  if h ≤ 1314900 then 24000000000 else
  if h ≤ 1577880 then 16000000000 else
  10000000000

/-- Exact cumulative gross subsidy issued across heights `1..=h` in atomic units (`uni`). -/
def issued (h : Nat) : Nat :=
  if h ≤ 262980 then h * 100000000000 else
  if h ≤ 525960 then 26298000000000000 + (h - 262980) * 70000000000 else
  if h ≤ 788940 then 44706600000000000 + (h - 525960) * 50000000000 else
  if h ≤ 1051920 then 57855600000000000 + (h - 788940) * 35000000000 else
  if h ≤ 1314900 then 67059900000000000 + (h - 1051920) * 24000000000 else
  if h ≤ 1577880 then 73371420000000000 + (h - 1314900) * 16000000000 else
  77579100000000000 + (h - 1577880) * 10000000000

theorem genesis_zero : reward 0 = 0 := by unfold reward; norm_num

theorem step (h : Nat) : issued (h + 1) = issued h + reward (h + 1) := by
  unfold issued reward
  split_ifs <;> first | contradiction | omega

theorem tail (h : Nat) (hh : 1577880 < h) : reward h = 10000000000 := by
  unfold reward
  split_ifs <;> omega

theorem era_boundary_1 : reward 262980 = 100000000000 ∧ reward 262981 = 70000000000 := by unfold reward; norm_num
theorem era_boundary_2 : reward 525960 = 70000000000 ∧ reward 525961 = 50000000000 := by unfold reward; norm_num
theorem era_boundary_3 : reward 788940 = 50000000000 ∧ reward 788941 = 35000000000 := by unfold reward; norm_num
theorem era_boundary_4 : reward 1051920 = 35000000000 ∧ reward 1051921 = 24000000000 := by unfold reward; norm_num
theorem era_boundary_5 : reward 1314900 = 24000000000 ∧ reward 1314901 = 16000000000 := by unfold reward; norm_num
theorem era_boundary_6 : reward 1577880 = 16000000000 ∧ reward 1577881 = 10000000000 := by unfold reward; norm_num

theorem at_transition : issued 1577880 = 77579100000000000 := by unfold issued; norm_num

theorem no_cap (bound : Nat) : ∃ h, bound < issued h := by
  refine ⟨1577881 + bound, ?_⟩
  unfold issued
  split_ifs <;> omega

/-- Aggregate supply fits cleanly inside Rust `u128` for every 64-bit block height. -/
theorem fits_u128 (h : Nat) (hh : h < 2^64) : issued h < 2^128 := by
  unfold issued
  split_ifs <;> omega

/-- Even at 50 years (13,149,000 blocks), cumulative gross issuance stays below 3% of `i64::MAX`. -/
theorem fifty_years_within_i64 : issued 13149000 < 2^63 - 1 := by unfold issued; norm_num

/-- Minimum fee per framed transaction size: `ceil(bytes / 4096)` uni. -/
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
