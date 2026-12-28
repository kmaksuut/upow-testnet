import UPOW.UnifiedLedger

/-!
# U-PoW Monetary Analysis: Emission Schedules & Lifetime Overflow Safety

This module keeps U-PoW's monetary policy **explicitly parameterized** (does NOT
finalize max supply, halving interval, block time, fee policy, or burn rules) while
proving exact mathematical bounds for the two main candidate emission families plus
lifetime fixed-width unsigned-integer overflow safety:

1. **Geometric Halving Model (`halvingSubsidy`):**
   - `sum_div_two_pow_le`: `∑ i < m, R / 2 ^ i ≤ 2 * R`
   - `halving_cumulative_supply_bound`: `∑ k < n, halvingSubsidy R I k ≤ 2 * I * R`
   - `halving_chain_supply_cap`: Connects directly to `cumulative_supply_upper_bound`
     for EVERY block height `n`.
2. **Tail Emission Model (`tailSubsidy`):**
   - `tail_emission_bounds`: exact lower and upper linear bounds across `n` blocks.
3. **Lifetime `u64` / `maxMoney` Overflow Safety:**
   - `single_utxo_le_totalSupply`
   - `chain_never_overflows_maxMoney`

Zero `sorry`, zero `admit`, zero global `axiom`.
-/

namespace UPOW

/-! ## 1. Geometric Halving Emission Model -/

/--
Generalized geometric halving schedule (parameterized by initial reward `R` and
halving interval `I`): block `h` pays `R / 2 ^ (h / I)`.
-/
def halvingSubsidy (initialReward halvingInterval h : Nat) : Nat :=
  initialReward / 2 ^ (h / halvingInterval)

/-- Exact floor-division geometric series bound: `∑ i ∈ range m, R / 2^i ≤ 2 * R`. -/
theorem sum_div_two_pow_le (m R : Nat) :
    ∑ i ∈ Finset.range m, R / 2 ^ i ≤ 2 * R := by
  induction m generalizing R with
  | zero => simp
  | succ m' ih =>
    rw [Finset.sum_range_succ']
    simp only [pow_zero, Nat.div_one]
    have hShift :
        (∑ k ∈ Finset.range m', R / 2 ^ (k + 1)) =
        (∑ k ∈ Finset.range m', (R / 2) / 2 ^ k) := by
      apply Finset.sum_congr rfl
      intro k _
      rw [pow_succ', Nat.div_div_eq_div_mul]
    rw [hShift]
    have hTail := ih (R / 2)
    omega

/-- Grouping lemma: for `I > 0` and any `E` epochs, the sum over `E * I` blocks
equals `I` times the epoch reward sum. -/
theorem sum_halving_epochs (R I E : Nat) (hI : 0 < I) :
    ∑ k ∈ Finset.range (E * I), halvingSubsidy R I k =
      I * ∑ e ∈ Finset.range E, R / 2 ^ e := by
  induction E with
  | zero => simp
  | succ E' ih =>
    rw [Nat.add_mul, Nat.one_mul, Finset.sum_range_add, ih, Finset.sum_range_succ]
    have hBlock :
        ∑ x ∈ Finset.range I, halvingSubsidy R I (E' * I + x) = I * (R / 2 ^ E') := by
      have hConst : ∀ x ∈ Finset.range I,
          halvingSubsidy R I (E' * I + x) = R / 2 ^ E' := by
        intro x hx
        have hxLt : x < I := Finset.mem_range.mp hx
        unfold halvingSubsidy
        have hDiv : (E' * I + x) / I = E' := by
          rw [Nat.add_comm, Nat.add_mul_div_right _ _ hI, Nat.div_eq_of_lt hxLt, Nat.zero_add]
        rw [hDiv]
      rw [Finset.sum_congr rfl hConst, Finset.sum_const, Finset.card_range, smul_eq_mul]
    rw [hBlock, Nat.mul_add]

/--
**Geometric Halving Global Supply Cap:**
For ANY initial reward `R`, ANY positive halving interval `I > 0`, and ANY block
height `n`, cumulative subsidies never exceed `2 * I * R`.
-/
theorem halving_cumulative_supply_bound (R I n : Nat) (hI : 0 < I) :
    ∑ k ∈ Finset.range n, halvingSubsidy R I k ≤ 2 * I * R := by
  have hLe : n ≤ (n / I + 1) * I := by
    have hMod : n % I < I := Nat.mod_lt n hI
    have hDiv := Nat.div_add_mod n I
    have hComm : n / I * I = I * (n / I) := Nat.mul_comm _ _
    rw [Nat.add_mul, Nat.one_mul, hComm]
    omega
  have hMono :
      ∑ k ∈ Finset.range n, halvingSubsidy R I k ≤
      ∑ k ∈ Finset.range ((n / I + 1) * I), halvingSubsidy R I k :=
    Finset.sum_le_sum_of_subset_of_nonneg (Finset.range_mono hLe) (fun _ _ _ => Nat.zero_le _)
  rw [sum_halving_epochs R I (n / I + 1) hI] at hMono
  have hGeom : ∑ e ∈ Finset.range (n / I + 1), R / 2 ^ e ≤ 2 * R :=
    sum_div_two_pow_le (n / I + 1) R
  have hMul : I * ∑ e ∈ Finset.range (n / I + 1), R / 2 ^ e ≤ I * (2 * R) :=
    Nat.mul_le_mul_left I hGeom
  have hAssoc : I * (2 * R) = 2 * I * R := by ring
  omega

/--
Connects `halving_cumulative_supply_bound` directly to `ValidValueChain` (M-11)
to prove a hard lifetime supply ceiling for every block height `n`.
-/
theorem halving_chain_supply_cap (R I n : Nat) (hI : 0 < I)
    (genesis finalState : LedgerState) (cumBurn : Nat)
    (hChain : ValidValueChain (halvingSubsidy R I) n genesis finalState cumBurn) :
    finalState.totalSupply + cumBurn ≤ genesis.totalSupply + 2 * I * R := by
  have h1 := cumulative_supply_upper_bound (halvingSubsidy R I) n genesis finalState cumBurn hChain
  have h2 := halving_cumulative_supply_bound R I n hI
  omega

/-! ## 2. Tail Emission Model -/

/--
Tail emission schedule: pays `max (baseSchedule h) tailFloor` per block, ensuring
a perpetual minimum miner security budget `tailFloor`.
-/
def tailSubsidy (baseSchedule : Nat → Nat) (tailFloor h : Nat) : Nat :=
  max (baseSchedule h) tailFloor

/--
Exact two-sided bounds on cumulative tail emission over `n` blocks:
`n * tailFloor ≤ ∑_{k < n} tailSubsidy base tailFloor k ≤ (∑_{k < n} base k) + n * tailFloor`.
-/
theorem tail_emission_bounds (baseSchedule : Nat → Nat) (tailFloor n : Nat) :
    n * tailFloor ≤ ∑ k ∈ Finset.range n, tailSubsidy baseSchedule tailFloor k ∧
    ∑ k ∈ Finset.range n, tailSubsidy baseSchedule tailFloor k ≤
      (∑ k ∈ Finset.range n, baseSchedule k) + n * tailFloor := by
  constructor
  · have h := Finset.sum_le_sum (s := Finset.range n)
      (fun k _ => Nat.le_max_right (baseSchedule k) tailFloor)
    simpa [tailSubsidy, Finset.sum_const, Finset.card_range, smul_eq_mul] using h
  · have h := Finset.sum_le_sum (s := Finset.range n)
      (fun k _ => by
        show max (baseSchedule k) tailFloor ≤ baseSchedule k + tailFloor
        omega)
    simpa [tailSubsidy, Finset.sum_add_distrib, Finset.sum_const, Finset.card_range, smul_eq_mul] using h

/-! ## 3. Lifetime Fixed-Width Unsigned Integer (`u64` / `maxMoney`) Overflow Safety -/

/-- Standard 64-bit unsigned integer ceiling (`2^64 - 1`). -/
def u64Max : Nat := 2 ^ 64 - 1

/-- Any individual live UTXO amount never exceeds `s.totalSupply`. -/
theorem single_utxo_le_totalSupply (s : LedgerState) {id : OutputId} (hMem : id ∈ s.utxos) :
    s.amountOf id ≤ s.totalSupply := by
  unfold LedgerState.totalSupply
  exact Finset.single_le_sum (fun _ _ => Nat.zero_le _) hMem

/--
**Lifetime Overflow Safety Theorem:**
If `genesis.totalSupply + emissionCap ≤ maxMoney` and every prefix sum of `subsidyAt`
is bounded by `emissionCap`, then at EVERY reachable state along ANY `ValidValueChain`:
1. `finalState.totalSupply ≤ maxMoney` (no global supply overflow), AND
2. for every live UTXO `id ∈ finalState.utxos`, `finalState.amountOf id ≤ maxMoney`
   (no individual output amount overflow).
-/
theorem chain_never_overflows_maxMoney
    (subsidyAt : Nat → Nat) (emissionCap maxMoney n : Nat)
    (genesis finalState : LedgerState) (cumBurn : Nat)
    (hCap : ∀ m, ∑ k ∈ Finset.range m, subsidyAt k ≤ emissionCap)
    (hFits : genesis.totalSupply + emissionCap ≤ maxMoney)
    (hChain : ValidValueChain subsidyAt n genesis finalState cumBurn) :
    finalState.totalSupply ≤ maxMoney ∧
    ∀ id ∈ finalState.utxos, finalState.amountOf id ≤ maxMoney := by
  have hBound := cumulative_supply_upper_bound subsidyAt n genesis finalState cumBurn hChain
  have hSub := hCap n
  have hSupply : finalState.totalSupply ≤ maxMoney := by omega
  exact ⟨hSupply, fun id hMem => le_trans (single_utxo_le_totalSupply finalState hMem) hSupply⟩

end UPOW
