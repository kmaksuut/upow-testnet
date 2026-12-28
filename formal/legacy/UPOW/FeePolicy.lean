import UPOW.MonetaryAnalysis

/-!
# U-PoW Phase 7.6: Fee, Burn, Deterministic Weight & Policy Separation

Formalizes the strict boundary between:
- **Consensus validity** (`ValidValueTx` + block resource quotas)
- **Local mempool admission policy** (`LocalMempoolPolicy` / minimum relay fee)
- **Supply accounting separation** (`totalMinted`, `spendableSupply`, `totalBurned`)

Proves:
- `txWeight_deterministic`: pure integer, platform-independent transaction weight.
- `mempool_reject_not_consensus_invalid`: concrete counterexample proving a transaction
  rejected by a node's local `minRelayFee` can remain strictly consensus-valid.
- `minted_spendable_burned_invariant`: `spendableSupply + totalBurned = genesis + totalMinted`.
- `burn_never_expands_mint_cap`: burning coins never restores minting headroom under a hard cap.

Zero `sorry`, zero `admit`, zero global `axiom`.
-/

namespace UPOW

/-! ## 1. Deterministic Cross-Platform Transaction Weight & Resource Quotas -/

/-- Pure resource usage metrics for a transaction (no wall-clock CPU timing). -/
structure TxResourceUsage where
  baseBytes : Nat
  witnessBytes : Nat
  sigOps : Nat
  proofHashOps : Nat
  createdOutputs : Nat
  deriving DecidableEq, Repr

/-- Weight coefficients (kept parameterized; NOT finalized consensus constants). -/
structure WeightParams where
  wBase : Nat
  wWitness : Nat
  wSig : Nat
  wProof : Nat
  wOut : Nat
  deriving DecidableEq, Repr

/-- Deterministic integer transaction weight identical across ARM64 and x86-64. -/
def txWeight (p : WeightParams) (u : TxResourceUsage) : Nat :=
  p.wBase * u.baseBytes +
  p.wWitness * u.witnessBytes +
  p.wSig * u.sigOps +
  p.wProof * u.proofHashOps +
  p.wOut * u.createdOutputs

/-- Determinism: identical resource usage and weight parameters always yield identical weight. -/
theorem txWeight_deterministic (p : WeightParams) (u₁ u₂ : TxResourceUsage)
    (hEq : u₁ = u₂) : txWeight p u₁ = txWeight p u₂ := by
  subst hEq; rfl

/--
Block-level hard resource quotas, including a shared Cold batch-multiproof hash budget
so common Merkle branches do not get double-charged or under-bounded.
-/
structure BlockResourceLimits where
  maxBaseBytes : Nat
  maxWitnessBytes : Nat
  maxSigOps : Nat
  maxSharedProofHashes : Nat
  maxCreatedOutputs : Nat
  maxBlockWeight : Nat
  deriving DecidableEq, Repr

/-- Block-level resource consumption check (consensus rule). -/
def blockWithinResourceLimits (lim : BlockResourceLimits)
    (totalBase totalWitness totalSig sharedProofHashes totalCreated totalWeight : Nat) : Prop :=
  totalBase ≤ lim.maxBaseBytes ∧
  totalWitness ≤ lim.maxWitnessBytes ∧
  totalSig ≤ lim.maxSigOps ∧
  sharedProofHashes ≤ lim.maxSharedProofHashes ∧
  totalCreated ≤ lim.maxCreatedOutputs ∧
  totalWeight ≤ lim.maxBlockWeight

/-! ## 2. Consensus Validity vs Local Mempool / Relay Policy -/

/-- Local node mempool admission policy (NOT a consensus validity rule). -/
structure LocalMempoolPolicy where
  minRelayFeePerWeight : Nat
  deriving DecidableEq, Repr

/-- Required minimum fee under a node's local relay policy. -/
def minRelayFee (pol : LocalMempoolPolicy) (p : WeightParams) (u : TxResourceUsage) : Nat :=
  pol.minRelayFeePerWeight * txWeight p u

/-- Local mempool admission check. -/
def mempoolAdmits (pol : LocalMempoolPolicy) (p : WeightParams)
    (u : TxResourceUsage) (fee : Nat) : Prop :=
  minRelayFee pol p u ≤ fee

/--
**Policy vs Consensus Separation Theorem:**
There exists a concrete ledger state `s`, a strictly consensus-valid transaction `tx`
(`ValidValueTx s tx` with `fee = 0`), and a reasonable local relay policy
(`minRelayFeePerWeight = 1`) such that the local mempool **rejects** `tx` even though
`tx` is **completely valid** if included in a block by a miner.
-/
theorem mempool_reject_not_consensus_invalid :
    ∃ (s : LedgerState) (tx : ValueTx) (pol : LocalMempoolPolicy)
      (p : WeightParams) (u : TxResourceUsage),
      ValidValueTx s tx ∧
      ¬ mempoolAdmits pol p u tx.fee := by
  let idIn : OutputId := ⟨1, 0⟩
  let idOut : OutputId := ⟨2, 0⟩
  let recIn : UTXORecord := ⟨100, 1, 0, 1⟩
  let recOut : UTXORecord := ⟨100, 2, 1, 1⟩
  let s : LedgerState :=
    { utxos := {idIn}
      records := fun x => if x = idIn then some recIn else none
      complete := by intro id; by_cases h : id = idIn <;> simp [h] }
  let tx : ValueTx :=
    { inputs := [idIn]
      outputs := [(idOut, recOut)]
      fee := 0
      burn := 0 }
  let pol : LocalMempoolPolicy := ⟨1⟩
  let p : WeightParams := ⟨1, 1, 1, 1, 1⟩
  let u : TxResourceUsage := ⟨100, 3732, 1, 0, 1⟩
  refine ⟨s, tx, pol, p, u, ?_, ?_⟩
  · refine ⟨by simp [tx], by simp [tx, ValueTx.outputIds], ?_, ?_, ?_⟩
    · intro x hx; simp [tx, s] at hx ⊢; exact hx
    · apply Finset.disjoint_left.mpr
      intro x hOut hIn
      simp [tx, ValueTx.outputIds] at hOut
      simp [s] at hIn
      subst hOut
      simp [idIn, idOut] at hIn
    · simp [conservesTransactionValue, ValueTx.inputSum, ValueTx.outputSum,
        outputsAmountSum, tx, s, LedgerState.amountOf, recIn, recOut]
  · simp [mempoolAdmits, minRelayFee, txWeight, pol, p, u, tx]

/-! ## 3. Separation of `totalMinted`, `spendableSupply`, and `totalBurned` -/

/--
Explicit three-counter monetary ledger tracking:
- `totalMinted`: cumulative coinbase subsidy minted historically (never decreases)
- `spendableSupply`: live unburned spendable coins
- `totalBurned`: cumulative coins permanently destroyed
-/
structure SupplyAccounting where
  genesisSupply : Nat
  totalMinted : Nat
  spendableSupply : Nat
  totalBurned : Nat
  balance_eq : spendableSupply + totalBurned = genesisSupply + totalMinted
  deriving DecidableEq, Repr

/-- Advance `SupplyAccounting` by one block with `minted` new subsidy and `burned` destroyed coins. -/
def stepSupplyAccounting (a : SupplyAccounting) (minted burned : Nat)
    (hBurnLe : burned ≤ a.spendableSupply + minted) : SupplyAccounting where
  genesisSupply := a.genesisSupply
  totalMinted := a.totalMinted + minted
  spendableSupply := a.spendableSupply + minted - burned
  totalBurned := a.totalBurned + burned
  balance_eq := by
    have h := a.balance_eq
    omega

/--
**Minted / Spendable / Burned Conservation Invariant:**
After any block step, `spendableSupply + totalBurned = genesisSupply + totalMinted`.
-/
theorem minted_spendable_burned_invariant (a : SupplyAccounting) (minted burned : Nat)
    (hBurnLe : burned ≤ a.spendableSupply + minted) :
    let a' := stepSupplyAccounting a minted burned hBurnLe
    a'.spendableSupply + a'.totalBurned = a'.genesisSupply + a'.totalMinted :=
  (stepSupplyAccounting a minted burned hBurnLe).balance_eq

/--
**Non-Reminting Rule (Hard-Cap Safety):**
Burning coins increases `totalBurned` and decreases `spendableSupply`, while
`totalMinted` strictly preserves all historically minted coins. Therefore, burning
coins **never** increases remaining minting headroom `hardCap - totalMinted`.
-/
theorem burn_never_expands_mint_cap (a : SupplyAccounting) (hardCap minted burned : Nat)
    (hBurnLe : burned ≤ a.spendableSupply + minted) :
    let a' := stepSupplyAccounting a minted burned hBurnLe
    hardCap - a'.totalMinted = hardCap - (a.totalMinted + minted) := by
  rfl

end UPOW
