import UPOW.DLS

/-!
# U-PoW Phase 3: UTXO Records & Value Accounting (M-10, M-11)

This module refines the abstract `Finset OutputId` model into a record-level ledger
storing coin amounts, owner commitments, creation heights, and authorization versions.

- M-10: Transaction Value Conservation (`applyValueTx_supply_conservation`)
  Links the concrete `UTXORecord` map sum directly to `UPOW.conservesTransactionValue`.
- M-11: Block Supply Bound (`applyValueBlock_supply_equation`,
  `applyValueBlock_supply_upper_bound`, `cumulative_supply_upper_bound`)
  Links record-level coinbase/fee/burn accounting to `UPOW.block_supply_upper_bound`,
  while keeping the emission schedule (`subsidyAt : Nat → Nat`), block interval,
  fee policy, and burn rules explicitly parameterized (not prematurely finalized).

All theorems are pure arithmetic and finite-sum proofs with zero `sorry`, zero `admit`,
and zero cryptographic `axiom`s.
-/

namespace UPOW

/-! ## Concrete UTXO Record and Ledger State -/

/--
Concrete record attached to each live `OutputId`.
All amounts are non-negative integers (`Nat`) in the smallest coin unit;
fixed-width unsigned integer overflow checks (e.g., `u64` / `maxMoney`) are
modeled separately via explicit `withinMoneyCap` predicates.
-/
structure UTXORecord where
  amount : Nat
  ownerCommitment : Nat
  creationHeight : Nat
  authorizationVersion : Nat
  deriving DecidableEq, Repr

/--
A record-level UTXO ledger state where every live `OutputId` maps to `some rec`
and every non-live `OutputId` maps to `none`.
-/
structure LedgerState where
  utxos : UTXOSet
  records : OutputId → Option UTXORecord
  complete : ∀ id, id ∈ utxos ↔ (records id).isSome

/-- Safe amount lookup: returns `0` for absent OutPoints. -/
def LedgerState.amountOf (s : LedgerState) (id : OutputId) : Nat :=
  match s.records id with
  | some rec => rec.amount
  | none => 0

/-- Total spendable supply equals the finite sum of amounts over all live UTXOs. -/
def LedgerState.totalSupply (s : LedgerState) : Nat :=
  ∑ id ∈ s.utxos, s.amountOf id

/-- Non-negativity is guaranteed structurally because amounts have type `Nat`. -/
theorem totalSupply_nonneg (s : LedgerState) : 0 ≤ s.totalSupply :=
  Nat.zero_le _

/-- Erase a finite set of spent keys from a record map. -/
def eraseRecords (m : OutputId → Option UTXORecord) (spent : UTXOSet) :
    OutputId → Option UTXORecord :=
  fun id => if id ∈ spent then none else m id

/-- Insert a list of freshly created `(OutputId, UTXORecord)` pairs into a record map. -/
def insertRecords : (OutputId → Option UTXORecord) → List (OutputId × UTXORecord) →
    (OutputId → Option UTXORecord)
  | m, [] => m
  | m, (id, rec) :: rest => insertRecords (fun x => if x = id then some rec else m x) rest

theorem insertRecords_not_mem (m : OutputId → Option UTXORecord)
    (outs : List (OutputId × UTXORecord)) (id : OutputId)
    (hNotMem : id ∉ outs.map Prod.fst) :
    insertRecords m outs id = m id := by
  induction outs generalizing m with
  | nil => rfl
  | cons p rest ih =>
    simp only [List.map_cons, List.mem_cons, not_or] at hNotMem
    have hNe : id ≠ p.1 := hNotMem.1
    rw [insertRecords, ih _ hNotMem.2]
    simp [hNe]

theorem insertRecords_isSome_iff (m : OutputId → Option UTXORecord)
    (outs : List (OutputId × UTXORecord)) (id : OutputId) :
    (insertRecords m outs id).isSome ↔ (id ∈ outs.map Prod.fst ∨ (m id).isSome) := by
  induction outs generalizing m with
  | nil => simp [insertRecords]
  | cons p rest ih =>
    rw [insertRecords, ih]
    simp only [List.map_cons, List.mem_cons]
    by_cases hEq : id = p.1
    · subst hEq; simp
    · simp [hEq]

/-- Sum of record amounts in an output list. -/
def outputsAmountSum (outs : List (OutputId × UTXORecord)) : Nat :=
  (outs.map (fun p => p.2.amount)).sum

/-- Sum of `amountOf` over a `Finset` equals `outputsAmountSum` when IDs are `Nodup`. -/
theorem sum_insertRecords_outputs
    (m : OutputId → Option UTXORecord) (outs : List (OutputId × UTXORecord))
    (hNodup : (outs.map Prod.fst).Nodup) :
    (∑ id ∈ (outs.map Prod.fst).toFinset,
      match insertRecords m outs id with
      | some rec => rec.amount
      | none => 0) = outputsAmountSum outs := by
  induction outs generalizing m with
  | nil => simp [outputsAmountSum]
  | cons p rest ih =>
    simp only [List.map_cons, List.nodup_cons] at hNodup
    obtain ⟨hNotInRest, hRestNodup⟩ := hNodup
    have hToFinset : (p.1 :: rest.map Prod.fst).toFinset =
        insert p.1 (rest.map Prod.fst).toFinset := by
      ext x; simp
    have hNotInFinset : p.1 ∉ (rest.map Prod.fst).toFinset := by
      simpa using hNotInRest
    simp only [List.map_cons, outputsAmountSum, List.sum_cons, insertRecords]
    rw [hToFinset, Finset.sum_insert hNotInFinset]
    have hHead : insertRecords (fun x => if x = p.1 then some p.2 else m x) rest p.1 =
        some p.2 := by
      rw [insertRecords_not_mem _ rest p.1 hNotInRest]
      simp
    rw [hHead]
    have hTail := ih (fun x => if x = p.1 then some p.2 else m x) hRestNodup
    simp only [outputsAmountSum] at hTail
    rw [hTail]

/-! ## Parameterized Overflow / Money-Cap Check -/

/--
Optional explicit upper bound modeling fixed-width unsigned integer checks
(e.g., rejecting decoded amounts or sums above `maxMoney`).
-/
def withinMoneyCap (maxMoney : Nat) (outs : List (OutputId × UTXORecord)) : Prop :=
  outputsAmountSum outs ≤ maxMoney

/-! ## M-10: Transaction Value Conservation -/

/--
A concrete value-carrying transaction.
`inputs` is an ordered list of OutPoints consumed; `outputs` is an ordered list of
fresh `(OutputId, UTXORecord)` pairs created; `fee` goes to the block miner;
`burn` is permanently destroyed.
-/
structure ValueTx where
  inputs : List OutputId
  outputs : List (OutputId × UTXORecord)
  fee : Nat
  burn : Nat
  deriving DecidableEq, Repr

/-- Output IDs created by `tx`. -/
def ValueTx.outputIds (tx : ValueTx) : List OutputId :=
  tx.outputs.map Prod.fst

/-- Sum of input values looked up directly from `s`. -/
def ValueTx.inputSum (s : LedgerState) (tx : ValueTx) : Nat :=
  ∑ id ∈ tx.inputs.toFinset, s.amountOf id

/-- Sum of output values declared in `tx`. -/
def ValueTx.outputSum (tx : ValueTx) : Nat :=
  outputsAmountSum tx.outputs

/--
Validity predicate for a `ValueTx` against a `LedgerState`:
1. No duplicate inputs (`Nodup`).
2. No duplicate output IDs (`Nodup`).
3. Every input exists in `s.utxos`.
4. All output IDs are disjoint from `s.utxos` (freshness).
5. Value conservation holds: `inputSum = outputSum + fee + burn`.
-/
structure ValidValueTx (s : LedgerState) (tx : ValueTx) : Prop where
  inputs_nodup : tx.inputs.Nodup
  outputs_nodup : tx.outputIds.Nodup
  inputs_live : tx.inputs.toFinset ⊆ s.utxos
  outputs_fresh : Disjoint tx.outputIds.toFinset s.utxos
  conserves : conservesTransactionValue (tx.inputSum s) tx.outputSum tx.fee tx.burn

/--
Applies a `ValueTx` to a `LedgerState`, erasing spent input records and inserting
fresh output records while preserving the exact `complete` bijection.
-/
def applyValueTx (s : LedgerState) (tx : ValueTx) : LedgerState where
  utxos := (s.utxos \ tx.inputs.toFinset) ∪ tx.outputIds.toFinset
  records := insertRecords (eraseRecords s.records tx.inputs.toFinset) tx.outputs
  complete := by
    intro id
    rw [insertRecords_isSome_iff, Finset.mem_union, Finset.mem_sdiff]
    simp only [ValueTx.outputIds, eraseRecords]
    by_cases hIn : id ∈ tx.inputs.toFinset
    · by_cases hOut : id ∈ (tx.outputs.map Prod.fst).toFinset
      · simp [hIn, hOut, List.mem_toFinset.mp hOut]
      · have hOutL : id ∉ tx.outputs.map Prod.fst := by simpa using hOut
        simp [hIn, hOut, hOutL]
    · simp [hIn, List.mem_toFinset, s.complete id, or_comm]

/--
Helper: sum of `amountOf` over surviving UTXOs plus spent input sum equals `s.totalSupply`.
-/
theorem totalSupply_split_spent (s : LedgerState) (spent : UTXOSet) (hSub : spent ⊆ s.utxos) :
    (∑ id ∈ s.utxos \ spent, s.amountOf id) + (∑ id ∈ spent, s.amountOf id) =
      s.totalSupply := by
  unfold LedgerState.totalSupply
  exact Finset.sum_sdiff hSub

/--
M-10 (Transaction Value Conservation): Applying a valid `ValueTx` to a record-level
`LedgerState` preserves total supply modulo explicit `fee` and `burn`:
`(applyValueTx s tx).totalSupply + tx.fee + tx.burn = s.totalSupply`.

- **Assumptions:** `hValid : ValidValueTx s tx` (no duplicate inputs/outputs, live inputs,
  fresh output IDs, and `UPOW.conservesTransactionValue`).
- **Proof:** Decomposes `(applyValueTx s tx).totalSupply` into surviving records
  (unchanged from `s`) plus newly inserted output records (equal to `outputsAmountSum tx.outputs`
  by `sum_insertRecords_outputs`), splits `s.totalSupply` via `Finset.sum_sdiff`, and
  combines with `hValid.conserves`.
- **Scope limits:** Does not check signature authorization (see Phase 6 / M-18),
  fixed-width overflow bounds (use `withinMoneyCap`), or historical freshness beyond `s.utxos`.
-/
theorem applyValueTx_supply_conservation
    (s : LedgerState) (tx : ValueTx) (hValid : ValidValueTx s tx) :
    (applyValueTx s tx).totalSupply + tx.fee + tx.burn = s.totalSupply := by
  let s' := applyValueTx s tx
  have hDisj : Disjoint (s.utxos \ tx.inputs.toFinset) tx.outputIds.toFinset := by
    apply Finset.disjoint_left.mpr
    intro id hSurv hNew
    exact (Finset.disjoint_left.mp hValid.outputs_fresh) hNew (Finset.mem_sdiff.mp hSurv).1
  have hSplit : s'.totalSupply =
      (∑ id ∈ s.utxos \ tx.inputs.toFinset, s'.amountOf id) +
      (∑ id ∈ tx.outputIds.toFinset, s'.amountOf id) := by
    unfold LedgerState.totalSupply
    change ∑ id ∈ (s.utxos \ tx.inputs.toFinset) ∪ tx.outputIds.toFinset, s'.amountOf id = _
    exact Finset.sum_union hDisj
  have hSurvEq :
      (∑ id ∈ s.utxos \ tx.inputs.toFinset, s'.amountOf id) =
      (∑ id ∈ s.utxos \ tx.inputs.toFinset, s.amountOf id) := by
    apply Finset.sum_congr rfl
    intro id hMem
    have hNotIn : id ∉ tx.inputs.toFinset := (Finset.mem_sdiff.mp hMem).2
    have hNotOut : id ∉ tx.outputs.map Prod.fst := by
      intro hOut
      exact (Finset.disjoint_left.mp hValid.outputs_fresh)
        (List.mem_toFinset.mpr hOut) (Finset.mem_sdiff.mp hMem).1
    simp only [s', applyValueTx, LedgerState.amountOf]
    rw [insertRecords_not_mem _ tx.outputs id hNotOut]
    simp [eraseRecords, hNotIn]
  have hOutEq :
      (∑ id ∈ tx.outputIds.toFinset, s'.amountOf id) = tx.outputSum := by
    simpa [s', applyValueTx, LedgerState.amountOf, ValueTx.outputIds, ValueTx.outputSum] using
      sum_insertRecords_outputs (eraseRecords s.records tx.inputs.toFinset)
        tx.outputs hValid.outputs_nodup
  have hOldSplit :
      (∑ id ∈ s.utxos \ tx.inputs.toFinset, s.amountOf id) + tx.inputSum s = s.totalSupply :=
    totalSupply_split_spent s tx.inputs.toFinset hValid.inputs_live
  have hCons : tx.inputSum s = tx.outputSum + tx.fee + tx.burn := hValid.conserves
  change s'.totalSupply + tx.fee + tx.burn = s.totalSupply
  omega

/-! ## M-11: Block Supply Bound & Parameterized Emission Schedule -/

/-- Sum of fees across a list of transactions. -/
def totalTxFees (txs : List ValueTx) : Nat :=
  (txs.map ValueTx.fee).sum

/-- Sum of burns across a list of transactions. -/
def totalTxBurns (txs : List ValueTx) : Nat :=
  (txs.map ValueTx.burn).sum

/-- Sequential validity of a list of `ValueTx` against a `LedgerState`. -/
inductive ValidValueTxList : LedgerState → List ValueTx → Prop where
  | nil (s : LedgerState) : ValidValueTxList s []
  | cons {s : LedgerState} {tx : ValueTx} {txs : List ValueTx} :
      ValidValueTx s tx →
      ValidValueTxList (applyValueTx s tx) txs →
      ValidValueTxList s (tx :: txs)

/-- Sequential execution of a list of `ValueTx`. -/
def applyValueTxList : LedgerState → List ValueTx → LedgerState
  | s, [] => s
  | s, tx :: txs => applyValueTxList (applyValueTx s tx) txs

/-- Exact supply equation over a valid transaction list (before coinbase). -/
theorem applyValueTxList_supply_equation
    (s : LedgerState) (txs : List ValueTx) (hValid : ValidValueTxList s txs) :
    (applyValueTxList s txs).totalSupply + totalTxFees txs + totalTxBurns txs =
      s.totalSupply := by
  induction hValid with
  | nil s => simp [applyValueTxList, totalTxFees, totalTxBurns]
  | cons hTx _ ih =>
    have hHead := applyValueTx_supply_conservation _ _ hTx
    simp only [applyValueTxList, totalTxFees, totalTxBurns, List.map_cons, List.sum_cons] at ih ⊢
    omega

/-- Applies fresh coinbase outputs to a `LedgerState`. -/
def applyCoinbase (s : LedgerState) (outs : List (OutputId × UTXORecord)) : LedgerState where
  utxos := s.utxos ∪ (outs.map Prod.fst).toFinset
  records := insertRecords s.records outs
  complete := by
    intro id
    rw [insertRecords_isSome_iff, Finset.mem_union]
    simp [List.mem_toFinset, s.complete id, or_comm]

/-- Applying valid fresh coinbase outputs increases `totalSupply` by exactly `outputsAmountSum outs`. -/
theorem applyCoinbase_totalSupply
    (s : LedgerState) (outs : List (OutputId × UTXORecord))
    (hNodup : (outs.map Prod.fst).Nodup)
    (hFresh : Disjoint (outs.map Prod.fst).toFinset s.utxos) :
    (applyCoinbase s outs).totalSupply = s.totalSupply + outputsAmountSum outs := by
  let s' := applyCoinbase s outs
  have hDisj : Disjoint s.utxos (outs.map Prod.fst).toFinset := hFresh.symm
  have hSplit : s'.totalSupply =
      (∑ id ∈ s.utxos, s'.amountOf id) +
      (∑ id ∈ (outs.map Prod.fst).toFinset, s'.amountOf id) := by
    unfold LedgerState.totalSupply
    change ∑ id ∈ s.utxos ∪ (outs.map Prod.fst).toFinset, s'.amountOf id = _
    exact Finset.sum_union hDisj
  have hOldEq : (∑ id ∈ s.utxos, s'.amountOf id) = s.totalSupply := by
    unfold LedgerState.totalSupply
    apply Finset.sum_congr rfl
    intro id hMem
    have hNotOut : id ∉ outs.map Prod.fst := by
      intro hOut
      exact (Finset.disjoint_left.mp hFresh) (List.mem_toFinset.mpr hOut) hMem
    simp only [s', applyCoinbase, LedgerState.amountOf]
    rw [insertRecords_not_mem _ outs id hNotOut]
  have hNewEq :
      (∑ id ∈ (outs.map Prod.fst).toFinset, s'.amountOf id) = outputsAmountSum outs := by
    simpa [s', applyCoinbase, LedgerState.amountOf] using
      sum_insertRecords_outputs s.records outs hNodup
  change s'.totalSupply = s.totalSupply + outputsAmountSum outs
  omega

/--
A block carrying ordinary transactions, coinbase outputs, and the protocol-specified
block subsidy parameter (kept open so different emission schedules can be analyzed).
-/
structure ValueBlock where
  txs : List ValueTx
  coinbaseOutputs : List (OutputId × UTXORecord)
  subsidy : Nat
  deriving DecidableEq, Repr

/-- Coinbase reward equals the sum of all coinbase output amounts. -/
def ValueBlock.coinbaseReward (blk : ValueBlock) : Nat :=
  outputsAmountSum blk.coinbaseOutputs

/-- Apply all ordinary transactions, then append the coinbase outputs. -/
def applyValueBlock (s : LedgerState) (blk : ValueBlock) : LedgerState :=
  applyCoinbase (applyValueTxList s blk.txs) blk.coinbaseOutputs

/-- Block validity conditions relating record sums, coinbase freshness, and reward cap. -/
structure ValidValueBlock (s : LedgerState) (blk : ValueBlock) : Prop where
  txs_valid : ValidValueTxList s blk.txs
  coinbase_nodup : (blk.coinbaseOutputs.map Prod.fst).Nodup
  coinbase_fresh : Disjoint (blk.coinbaseOutputs.map Prod.fst).toFinset
    (applyValueTxList s blk.txs).utxos
  reward_bounded : blk.coinbaseReward ≤ blk.subsidy + totalTxFees blk.txs

/--
M-11a (Exact Block Supply Equation): Connects the record-level `totalSupply`
before and after `applyValueBlock` directly to `totalTxFees`, `totalTxBurns`,
and `coinbaseReward`.

- **Assumptions:** `hValid : ValidValueBlock s blk`.
- **Proof:** Combines `applyValueTxList_supply_equation` and `applyCoinbase_totalSupply`.
- **Scope limits:** Does not fix a concrete emission schedule, coinbase maturity rule,
  or minimum fee policy; does not verify PoW or PQC signatures.
-/
theorem applyValueBlock_supply_equation
    (s : LedgerState) (blk : ValueBlock) (hValid : ValidValueBlock s blk) :
    (applyValueBlock s blk).totalSupply + totalTxFees blk.txs + totalTxBurns blk.txs =
      s.totalSupply + blk.coinbaseReward := by
  have hTxs := applyValueTxList_supply_equation s blk.txs hValid.txs_valid
  have hCb := applyCoinbase_totalSupply (applyValueTxList s blk.txs) blk.coinbaseOutputs
    hValid.coinbase_nodup hValid.coinbase_fresh
  change (applyCoinbase (applyValueTxList s blk.txs) blk.coinbaseOutputs).totalSupply + _ + _ = _
  unfold ValueBlock.coinbaseReward
  omega

/--
M-11b (Block Supply Upper Bound): Directly invokes `UPOW.block_supply_upper_bound`
on the record-level ledger transition.

- **Assumptions:** `hValid : ValidValueBlock s blk`.
- **Proof:** Feeds `applyValueBlock_supply_equation` and `hValid.reward_bounded`
  into `UPOW.block_supply_upper_bound`.
- **Scope limits:** Monetary policy (exact `subsidy` function and cap) remains open.
-/
theorem applyValueBlock_supply_upper_bound
    (s : LedgerState) (blk : ValueBlock) (hValid : ValidValueBlock s blk) :
    (applyValueBlock s blk).totalSupply + totalTxBurns blk.txs ≤
      s.totalSupply + blk.subsidy :=
  block_supply_upper_bound
    s.totalSupply
    (applyValueBlock s blk).totalSupply
    blk.subsidy
    (totalTxFees blk.txs)
    (totalTxBurns blk.txs)
    blk.coinbaseReward
    (applyValueBlock_supply_equation s blk hValid)
    hValid.reward_bounded

/--
A valid chain of `n` blocks parameterized by an arbitrary emission schedule `subsidyAt`.
-/
inductive ValidValueChain (subsidyAt : Nat → Nat) :
    Nat → LedgerState → LedgerState → Nat → Prop where
  | nil (h : Nat) (s : LedgerState) : ValidValueChain subsidyAt h s s 0
  | cons {h : Nat} {s₀ s₁ : LedgerState} {blk : ValueBlock} {cumBurn : Nat} :
      ValidValueChain subsidyAt h s₀ s₁ cumBurn →
      ValidValueBlock s₁ blk →
      blk.subsidy = subsidyAt h →
      ValidValueChain subsidyAt (h + 1) s₀ (applyValueBlock s₁ blk)
        (cumBurn + totalTxBurns blk.txs)

/--
M-11c (Parameterized Cumulative Emission Bound): For ANY emission schedule
`subsidyAt : Nat → Nat`, after `n` valid blocks starting from height `0`,
`finalState.totalSupply + cumulativeBurn ≤ genesis.totalSupply + ∑ k < n, subsidyAt k`.

- **Assumptions:** `ValidValueChain subsidyAt n genesis finalState cumBurn`.
- **Proof:** Induction on `ValidValueChain`, applying `applyValueBlock_supply_upper_bound`
  and `Finset.sum_range_succ`.
- **Scope limits:** Does not select a specific `subsidyAt` (e.g., halving, tail emission,
  or smooth decay); those remain explicit protocol design options.
-/
theorem cumulative_supply_upper_bound
    (subsidyAt : Nat → Nat) (n : Nat) (genesis finalState : LedgerState) (cumBurn : Nat)
    (hChain : ValidValueChain subsidyAt n genesis finalState cumBurn) :
    finalState.totalSupply + cumBurn ≤
      genesis.totalSupply + ∑ k ∈ Finset.range n, subsidyAt k := by
  induction hChain with
  | nil _ s => simp
  | cons _ hBlk hSub ih =>
    have hStep := applyValueBlock_supply_upper_bound _ _ hBlk
    rw [hSub] at hStep
    rw [Finset.sum_range_succ]
    omega

end UPOW
