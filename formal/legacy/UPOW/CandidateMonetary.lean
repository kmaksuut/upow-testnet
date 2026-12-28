import UPOW.HashSuite

/-!
# U-PoW Phase 7.6: Concrete Candidate Monetary Schedule (Exact Integer-Floor Analysis)

This file analyzes the **candidate** monetary parameters (NOT finalized protocol constants;
user approval pending):
- `candidateInitialSubsidy = 25 * 10^8 = 2,500,000,000` atomic units (`25 UPOW`)
- `candidateHalvingInterval = 420,000` blocks (~3.99278 target years at 300s)
- `candidateNominalCap = 21,000,000 * 10^8 = 2,100,000,000,000,000` atomic units

Proves the **exact integer-floor rounding** (NOT just the continuous geometric upper bound):
- `candidate_subsidy_zero_after_era31`: reward becomes `0` starting at era `32`.
- `candidate_era_reward_sum_eq`: `∑ e < 32, 2_500_000_000 / 2 ^ e = 4,999,999,989`
  (matching `2 * R0 - popcount(R0)` since `popcount(2_500_000_000) = 11`).
- `candidate_total_minted_eq`: `∑ k < 32 * 420_000, subsidy k = 2,099,999,995,380,000`
  (`20,999,999.9538 UPOW`).
- `candidate_unissued_remainder_eq`: exact unissued dust = `4,620,000` atomic (`0.0462 UPOW`).
- `candidate_all_heights_minted_le`: holds for **every** block height `n : Nat`.
- `candidate_chain_never_overflows_u64`: connects directly to `chain_never_overflows_maxMoney`.

Zero `sorry`, zero `admit`, zero global `axiom`.
-/

namespace UPOW

def candidateInitialSubsidy : Nat := 2500000000
def candidateHalvingInterval : Nat := 420000
def candidateNominalCap : Nat := 2100000000000000
def candidateExactMaxMinted : Nat := 2099999995380000

/-- Reward in era `e` drops strictly to `0` for all `e ≥ 32`. -/
theorem candidate_subsidy_zero_after_era31 (e : Nat) (he : 32 ≤ e) :
    candidateInitialSubsidy / 2 ^ e = 0 := by
  apply Nat.div_eq_of_lt
  have hBase : candidateInitialSubsidy < 2 ^ 32 := by
    unfold candidateInitialSubsidy; norm_num
  exact lt_of_lt_of_le hBase (Nat.pow_le_pow_right (by omega) he)

/-- For every block height `k ≥ 32 * 420,000`, `halvingSubsidy` is identically `0`. -/
theorem candidate_block_subsidy_zero_after_era31 (k : Nat)
    (hk : 32 * candidateHalvingInterval ≤ k) :
    halvingSubsidy candidateInitialSubsidy candidateHalvingInterval k = 0 := by
  unfold halvingSubsidy
  apply candidate_subsidy_zero_after_era31
  have hI : 0 < candidateHalvingInterval := by decide
  have hLe : 32 ≤ k / candidateHalvingInterval := by
    exact (Nat.le_div_iff_mul_le hI).mpr hk
  exact hLe

/--
Exact sum of per-era rewards across all 32 reward-bearing eras (`0..31`):
`4,999,999,989` atomic units (`= 2 * 2,500,000,000 - popcount(2,500,000,000)`).
-/
theorem candidate_era_reward_sum_eq :
    ∑ e ∈ Finset.range 32, candidateInitialSubsidy / 2 ^ e = 4999999989 := by
  unfold candidateInitialSubsidy
  norm_num [Finset.sum_range_succ]

/--
**Exact Total Integer-Floor Minted Supply:**
Across all 32 reward-bearing eras (`32 * 420,000 = 13,440,000` reward-bearing blocks),
total minted supply equals **exactly** `2,099,999,995,380,000` atomic units
(`20,999,999.9538 UPOW`).
-/
theorem candidate_total_minted_eq :
    ∑ k ∈ Finset.range (32 * candidateHalvingInterval),
      halvingSubsidy candidateInitialSubsidy candidateHalvingInterval k =
      candidateExactMaxMinted := by
  rw [sum_halving_epochs candidateInitialSubsidy candidateHalvingInterval 32 (by decide)]
  rw [candidate_era_reward_sum_eq]
  unfold candidateExactMaxMinted candidateHalvingInterval
  norm_num

/-- Exact unissued remainder due to integer floor division: `4,620,000` atomic (`0.0462 UPOW`). -/
theorem candidate_unissued_remainder_eq :
    candidateNominalCap - candidateExactMaxMinted = 4620000 := by
  decide

/-- For **every** block height `n`, cumulative minted supply never exceeds `20,999,999.9538 UPOW`. -/
theorem candidate_all_heights_minted_le (n : Nat) :
    ∑ k ∈ Finset.range n,
      halvingSubsidy candidateInitialSubsidy candidateHalvingInterval k ≤
      candidateExactMaxMinted := by
  by_cases hLe : n ≤ 32 * candidateHalvingInterval
  · have hMono :
        ∑ k ∈ Finset.range n,
          halvingSubsidy candidateInitialSubsidy candidateHalvingInterval k ≤
        ∑ k ∈ Finset.range (32 * candidateHalvingInterval),
          halvingSubsidy candidateInitialSubsidy candidateHalvingInterval k :=
      Finset.sum_le_sum_of_subset_of_nonneg (Finset.range_mono hLe) (fun _ _ _ => Nat.zero_le _)
    rwa [candidate_total_minted_eq] at hMono
  · have hSub :
        ∑ k ∈ Finset.range n,
          halvingSubsidy candidateInitialSubsidy candidateHalvingInterval k =
        ∑ k ∈ Finset.range (32 * candidateHalvingInterval),
          halvingSubsidy candidateInitialSubsidy candidateHalvingInterval k := by
      symm
      apply Finset.sum_subset (Finset.range_mono (by omega))
      intro k hk hNotLt
      have hkGe : 32 * candidateHalvingInterval ≤ k := by
        simp only [Finset.mem_range] at hNotLt
        omega
      exact candidate_block_subsidy_zero_after_era31 k hkGe
    rw [hSub, candidate_total_minted_eq]

/-- `candidateExactMaxMinted` fits strictly inside unsigned 64-bit integer range (`u64Max`). -/
theorem candidate_minted_lt_u64Max : candidateExactMaxMinted < u64Max := by
  unfold candidateExactMaxMinted u64Max
  norm_num

/--
**Candidate Schedule Lifetime `u64` Safety Theorem:**
Starting from a zero-supply genesis ledger (no premine candidate), NO valid chain of ANY
length can ever overflow `u64Max` — neither in global `totalSupply` nor in any individual
live UTXO record amount.
-/
theorem candidate_chain_never_overflows_u64
    (n : Nat) (genesis finalState : LedgerState) (cumBurn : Nat)
    (hZeroGenesis : genesis.totalSupply = 0)
    (hChain : ValidValueChain
      (halvingSubsidy candidateInitialSubsidy candidateHalvingInterval)
      n genesis finalState cumBurn) :
    finalState.totalSupply ≤ u64Max ∧
    ∀ id ∈ finalState.utxos, finalState.amountOf id ≤ u64Max := by
  apply chain_never_overflows_maxMoney
    (halvingSubsidy candidateInitialSubsidy candidateHalvingInterval)
    candidateExactMaxMinted u64Max n genesis finalState cumBurn
    candidate_all_heights_minted_le
    (by rw [hZeroGenesis, Nat.zero_add]; exact le_of_lt candidate_minted_lt_u64Max)
    hChain

end UPOW
