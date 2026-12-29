import Mathlib.Data.Finset.Basic
import Mathlib.Data.List.Nodup
import Mathlib.Tactic

namespace UPOW.Ledger

def COIN : Nat := 100_000_000

/-- Per-output / per-transaction amount representation ceiling matching SQLite signed INTEGER (`2^63 - 1` uni).
    Under permanent tail emission, aggregate supply counters are `u128` — this is NOT a total supply cap. -/
def MAX_AMOUNT : Nat := 2^63 - 1

/-- Backwards-compatible alias retained only for existing theorem names; equals `MAX_AMOUNT`. -/
abbrev NOMINAL_MAX_SUPPLY : Nat := MAX_AMOUNT

def COINBASE_MATURITY : Nat := 100

structure LedgerOutPoint where
  txid : List UInt8
  outputIndex : UInt32
  deriving DecidableEq, Repr

structure LedgerUtxoRecord where
  amount : Nat
  owner : List UInt8
  createdHeight : Nat
  isCoinbase : Bool
  deriving DecidableEq, Repr

structure LedgerTxInput where
  outpoint : LedgerOutPoint
  authGroupIndex : Nat
  deriving DecidableEq, Repr

structure LedgerTxOutput where
  amount : Nat
  owner : List UInt8
  deriving DecidableEq, Repr

structure LedgerNormalTx where
  txid : List UInt8
  inputs : List LedgerTxInput
  outputs : List LedgerTxOutput
  fee : Nat
  burn : Nat
  groupOwners : List (List UInt8)
  deriving DecidableEq, Repr

inductive AccountingError where
  | duplicateInput
  | invalidAuthGroupIndex
  | missingInput
  | immatureCoinbase (created : Nat) (spendHeight : Nat)
  | ownerMismatch
  | zeroValueOutput
  | amountOverflow
  | valueConservation (inSum : Nat) (outSum : Nat)
  deriving DecidableEq, Repr

structure CryptoInterface where
  ownerCommitment : List UInt8 → List UInt8
  txId : List UInt8 → List UInt8
  verifyPureMlDsa44 : List UInt8 → List UInt8 → List UInt8 → Bool

abbrev UtxoMap := List (LedgerOutPoint × LedgerUtxoRecord)

def lookupUtxo (m : UtxoMap) (op : LedgerOutPoint) : Option LedgerUtxoRecord :=
  (m.find? (fun p => p.1 == op)).map Prod.snd

def txOutputSum (outs : List LedgerTxOutput) : Nat :=
  (outs.map LedgerTxOutput.amount).sum

def isMature (rec : LedgerUtxoRecord) (spendHeight : Nat) : Bool :=
  if rec.isCoinbase then
    decide (rec.createdHeight ≤ spendHeight ∧ COINBASE_MATURITY ≤ spendHeight - rec.createdHeight)
  else
    true

def validateInputsLoop
    (utxos : UtxoMap)
    (groupOwners : List (List UInt8))
    (spendHeight : Nat) :
    List LedgerTxInput → List LedgerOutPoint → Nat →
      Except AccountingError (Nat × List (LedgerOutPoint × LedgerUtxoRecord))
  | [], _, acc => .ok (acc, [])
  | inp :: rest, seen, acc =>
      if inp.outpoint ∈ seen then
        .error .duplicateInput
      else
        match groupOwners[inp.authGroupIndex]? with
        | none => .error .invalidAuthGroupIndex
        | some grpOwner =>
            match lookupUtxo utxos inp.outpoint with
            | none => .error .missingInput
            | some rec =>
                if !isMature rec spendHeight then
                  .error (.immatureCoinbase rec.createdHeight spendHeight)
                else if rec.owner != grpOwner then
                  .error .ownerMismatch
                else
                  let newAcc := acc + rec.amount
                  if newAcc > NOMINAL_MAX_SUPPLY then
                    .error .amountOverflow
                  else
                    match validateInputsLoop utxos groupOwners spendHeight rest
                            (inp.outpoint :: seen) newAcc with
                    | .error e => .error e
                    | .ok (total, spent) => .ok (total, (inp.outpoint, rec) :: spent)

def validateOutputsLoop : List LedgerTxOutput → Nat → Except AccountingError Nat
  | [], acc => .ok acc
  | out :: rest, acc =>
      if out.amount == 0 then
        .error .zeroValueOutput
      else
        let newAcc := acc + out.amount
        if newAcc > NOMINAL_MAX_SUPPLY then
          .error .amountOverflow
        else
          validateOutputsLoop rest newAcc

structure ValidatedAccounting where
  inputSum : Nat
  outputSum : Nat
  fee : Nat
  burn : Nat
  spent : List (LedgerOutPoint × LedgerUtxoRecord)
  created : List (LedgerOutPoint × LedgerUtxoRecord)
  deriving DecidableEq, Repr

def validateTxAccounting
    (utxos : UtxoMap)
    (tx : LedgerNormalTx)
    (spendHeight : Nat) : Except AccountingError ValidatedAccounting :=
  match validateInputsLoop utxos tx.groupOwners spendHeight tx.inputs [] 0 with
  | .error e => .error e
  | .ok (inSum, spent) =>
      match validateOutputsLoop tx.outputs 0 with
      | .error e => .error e
      | .ok outSum =>
          let totalOut := outSum + tx.fee + tx.burn
          if totalOut > NOMINAL_MAX_SUPPLY || inSum != totalOut then
            .error (.valueConservation inSum totalOut)
          else
            let created := tx.outputs.zipIdx.map fun (out, i) =>
              ({ txid := tx.txid, outputIndex := UInt32.ofNat i },
               { amount := out.amount
                 owner := out.owner
                 createdHeight := spendHeight
                 isCoinbase := false })
            .ok {
              inputSum := inSum
              outputSum := outSum
              fee := tx.fee
              burn := tx.burn
              spent := spent
              created := created
            }

theorem validateOutputsLoop_sound (outs : List LedgerTxOutput) (acc total : Nat)
    (hAcc : acc ≤ NOMINAL_MAX_SUPPLY)
    (hOk : validateOutputsLoop outs acc = .ok total) :
    (∀ o ∈ outs, o.amount > 0) ∧
    acc + txOutputSum outs ≤ NOMINAL_MAX_SUPPLY ∧
    total = acc + txOutputSum outs := by
  induction outs generalizing acc with
  | nil =>
      simp only [validateOutputsLoop, txOutputSum, List.map_nil, List.sum_nil, Nat.add_zero,
        Except.ok.injEq] at hOk ⊢
      exact ⟨by simp, hAcc, hOk.symm⟩
  | cons o rest ih =>
      unfold validateOutputsLoop at hOk
      split at hOk
      · cases hOk
      · rename_i hNonZero
        dsimp only at hOk
        split at hOk
        · cases hOk
        · rename_i hLe
          have hOpos : o.amount > 0 := by
            have : o.amount ≠ 0 := by
              intro h0
              apply hNonZero
              simp [h0]
            omega
          have hNewAcc : acc + o.amount ≤ NOMINAL_MAX_SUPPLY := Nat.le_of_not_gt hLe
          obtain ⟨hRestPos, hRestLe, hRestEq⟩ := ih (acc + o.amount) hNewAcc hOk
          refine ⟨?_, ?_, ?_⟩
          · intro x hx
            cases hx with
            | head => exact hOpos
            | tail _ hMem => exact hRestPos x hMem
          · simp only [txOutputSum, List.map_cons, List.sum_cons] at hRestLe ⊢
            omega
          · simp only [txOutputSum, List.map_cons, List.sum_cons] at hRestEq ⊢
            omega

theorem validateOutputsLoop_complete (outs : List LedgerTxOutput) (acc : Nat)
    (hPos : ∀ o ∈ outs, o.amount > 0)
    (hBound : acc + txOutputSum outs ≤ NOMINAL_MAX_SUPPLY) :
    validateOutputsLoop outs acc = .ok (acc + txOutputSum outs) := by
  induction outs generalizing acc with
  | nil =>
      simp [validateOutputsLoop, txOutputSum]
  | cons o rest ih =>
      have hOpos : o.amount > 0 := hPos o (by simp)
      have hRestPos : ∀ x ∈ rest, x.amount > 0 := fun x hx => hPos x (by simp [hx])
      have hNe0 : (o.amount == 0) = false := by
        simp [Nat.ne_of_gt hOpos]
      have hLe : ¬ (acc + o.amount > NOMINAL_MAX_SUPPLY) := by
        simp only [txOutputSum, List.map_cons, List.sum_cons] at hBound
        omega
      have hRestBound : (acc + o.amount) + txOutputSum rest ≤ NOMINAL_MAX_SUPPLY := by
        simp only [txOutputSum, List.map_cons, List.sum_cons] at hBound ⊢
        omega
      simp only [validateOutputsLoop, hNe0, Bool.false_eq_true, ↓reduceIte, hLe]
      rw [ih (acc + o.amount) hRestPos hRestBound]
      simp only [txOutputSum, List.map_cons, List.sum_cons, Nat.add_assoc]

theorem validateOutputsLoop_eq_ok_iff (outs : List LedgerTxOutput) (acc total : Nat)
    (hAcc : acc ≤ NOMINAL_MAX_SUPPLY) :
    validateOutputsLoop outs acc = .ok total ↔
      (∀ o ∈ outs, o.amount > 0) ∧
      acc + txOutputSum outs ≤ NOMINAL_MAX_SUPPLY ∧
      total = acc + txOutputSum outs := by
  constructor
  · exact validateOutputsLoop_sound outs acc total hAcc
  · intro ⟨hPos, hBound, hEq⟩
    subst hEq
    exact validateOutputsLoop_complete outs acc hPos hBound

theorem validateInputsLoop_sound
    (utxos : UtxoMap) (groupOwners : List (List UInt8)) (spendHeight : Nat)
    (inps : List LedgerTxInput) (seen : List LedgerOutPoint) (acc total : Nat)
    (spent : List (LedgerOutPoint × LedgerUtxoRecord))
    (hAcc : acc ≤ NOMINAL_MAX_SUPPLY)
    (hOk : validateInputsLoop utxos groupOwners spendHeight inps seen acc = .ok (total, spent)) :
    (inps.map LedgerTxInput.outpoint).Nodup ∧
    (∀ op ∈ inps.map LedgerTxInput.outpoint, op ∉ seen) ∧
    (∀ p ∈ spent, lookupUtxo utxos p.1 = some p.2 ∧ isMature p.2 spendHeight = true) ∧
    total = acc + (spent.map (fun p => p.2.amount)).sum ∧
    total ≤ NOMINAL_MAX_SUPPLY ∧
    spent.map Prod.fst = inps.map LedgerTxInput.outpoint := by
  induction inps generalizing seen acc total spent with
  | nil =>
      simp only [validateInputsLoop, Except.ok.injEq, Prod.mk.injEq] at hOk
      obtain ⟨rfl, rfl⟩ := hOk
      simp [hAcc]
  | cons inp rest ih =>
      unfold validateInputsLoop at hOk
      split at hOk
      · cases hOk
      · rename_i hNotSeen
        cases hGrp : groupOwners[inp.authGroupIndex]? with
        | none =>
            simp [hGrp] at hOk
        | some grpOwner =>
            simp only [hGrp] at hOk
            cases hUtxo : lookupUtxo utxos inp.outpoint with
            | none =>
                simp [hUtxo] at hOk
            | some rec =>
                simp only [hUtxo] at hOk
                split at hOk
                · cases hOk
                · rename_i hMat
                  split at hOk
                  · cases hOk
                  · split at hOk
                    · cases hOk
                    · rename_i hNoOv
                      cases hRec : validateInputsLoop utxos groupOwners spendHeight rest
                                    (inp.outpoint :: seen) (acc + rec.amount) with
                      | error e => simp [hRec] at hOk
                      | ok pair =>
                          obtain ⟨t', sp'⟩ := pair
                          simp only [hRec, Except.ok.injEq, Prod.mk.injEq] at hOk
                          obtain ⟨rfl, rfl⟩ := hOk
                          have hNewAcc : acc + rec.amount ≤ NOMINAL_MAX_SUPPLY :=
                            Nat.le_of_not_gt hNoOv
                          obtain ⟨hNodupR, hNotSeenR, hPropsR, hSumR, hTotLe, hMapR⟩ :=
                            ih (inp.outpoint :: seen) (acc + rec.amount) t' sp' hNewAcc hRec
                          have hHeadNotInRest : inp.outpoint ∉ rest.map LedgerTxInput.outpoint := by
                            intro hMem
                            exact hNotSeenR inp.outpoint hMem (by simp)
                          have hMatTrue : isMature rec spendHeight = true := by
                            cases h : isMature rec spendHeight
                            · simp [h] at hMat
                            · rfl
                          refine ⟨?_, ?_, ?_, ?_, hTotLe, ?_⟩
                          · simp only [List.map_cons, List.nodup_cons]
                            exact ⟨hHeadNotInRest, hNodupR⟩
                          · intro op hOp
                            simp only [List.map_cons, List.mem_cons] at hOp
                            cases hOp with
                            | inl hEq => subst hEq; exact hNotSeen
                            | inr hMem =>
                                intro hInSeen
                                exact hNotSeenR op hMem (by simp [hInSeen])
                          · intro p hp
                            cases hp with
                            | head => exact ⟨hUtxo, hMatTrue⟩
                            | tail _ hMem => exact hPropsR p hMem
                          · simp only [List.map_cons, List.sum_cons] at hSumR ⊢
                            omega
                          · simp only [List.map_cons, hMapR]

theorem validateTxAccounting_sound
    (utxos : UtxoMap) (tx : LedgerNormalTx) (spendHeight : Nat)
    (res : ValidatedAccounting)
    (hOk : validateTxAccounting utxos tx spendHeight = .ok res) :
    (tx.inputs.map LedgerTxInput.outpoint).Nodup ∧
    (∀ p ∈ res.spent, lookupUtxo utxos p.1 = some p.2 ∧ isMature p.2 spendHeight = true) ∧
    (∀ o ∈ tx.outputs, o.amount > 0) ∧
    res.inputSum = res.outputSum + tx.fee + tx.burn ∧
    res.inputSum ≤ NOMINAL_MAX_SUPPLY ∧
    res.outputSum + tx.fee + tx.burn ≤ NOMINAL_MAX_SUPPLY ∧
    res.inputSum = (res.spent.map (fun p => p.2.amount)).sum ∧
    res.outputSum = txOutputSum tx.outputs := by
  unfold validateTxAccounting at hOk
  cases hIn : validateInputsLoop utxos tx.groupOwners spendHeight tx.inputs [] 0 with
  | error e => simp [hIn] at hOk
  | ok inPair =>
      obtain ⟨inSum, spent⟩ := inPair
      simp only [hIn] at hOk
      cases hOut : validateOutputsLoop tx.outputs 0 with
      | error e => simp [hOut] at hOk
      | ok outSum =>
          simp only [hOut] at hOk
          split at hOk
          · cases hOk
          · rename_i hCheck
            simp only [Bool.or_eq_true, decide_eq_true_eq, bne_iff_ne, not_or,
              not_lt, ne_eq, not_not] at hCheck
            obtain ⟨hTotalLe, hConsEq⟩ := hCheck
            simp only [Except.ok.injEq] at hOk
            subst hOk
            obtain ⟨hNodup, _, hProps, hInSumEq, hInLe, _⟩ :=
              validateInputsLoop_sound utxos tx.groupOwners spendHeight tx.inputs [] 0
                inSum spent (Nat.zero_le _) hIn
            obtain ⟨hOutPos, _, hOutSumEq⟩ :=
              validateOutputsLoop_sound tx.outputs 0 outSum (Nat.zero_le _) hOut
            simp only [Nat.zero_add] at hInSumEq hOutSumEq
            exact ⟨hNodup, hProps, hOutPos, hConsEq, hInLe, hTotalLe, hInSumEq, hOutSumEq⟩

theorem immature_coinbase_rejected_at_99 (created : Nat) :
    isMature { amount := 1000, owner := [], createdHeight := created, isCoinbase := true }
      (created + 99) = false := by
  unfold isMature COINBASE_MATURITY
  simp

theorem mature_coinbase_accepted_at_100 (created : Nat) :
    isMature { amount := 1000, owner := [], createdHeight := created, isCoinbase := true }
      (created + 100) = true := by
  unfold isMature COINBASE_MATURITY
  simp

theorem zero_output_rejected (out : LedgerTxOutput) (rest : List LedgerTxOutput) (acc : Nat)
    (hZero : out.amount = 0) :
    validateOutputsLoop (out :: rest) acc = .error .zeroValueOutput := by
  simp [validateOutputsLoop, hZero]

theorem duplicate_input_rejected
    (utxos : UtxoMap) (groupOwners : List (List UInt8)) (spendHeight : Nat)
    (inp : LedgerTxInput) (rest : List LedgerTxInput) (seen : List LedgerOutPoint) (acc : Nat)
    (hDup : inp.outpoint ∈ seen) :
    validateInputsLoop utxos groupOwners spendHeight (inp :: rest) seen acc =
      .error .duplicateInput := by
  simp [validateInputsLoop, hDup]

theorem missing_input_rejected
    (utxos : UtxoMap) (groupOwners : List (List UInt8)) (spendHeight : Nat)
    (inp : LedgerTxInput) (rest : List LedgerTxInput) (seen : List LedgerOutPoint) (acc : Nat)
    (grpOwner : List UInt8)
    (hNotSeen : inp.outpoint ∉ seen)
    (hGrp : groupOwners[inp.authGroupIndex]? = some grpOwner)
    (hMiss : lookupUtxo utxos inp.outpoint = none) :
    validateInputsLoop utxos groupOwners spendHeight (inp :: rest) seen acc =
      .error .missingInput := by
  simp [validateInputsLoop, hNotSeen, hGrp, hMiss]

theorem supply_conservation_after_tx
    (oldSupply inputSum outputSum fee burn : Nat)
    (hGe : inputSum ≤ oldSupply)
    (hCons : inputSum = outputSum + fee + burn) :
    (oldSupply - inputSum + outputSum) + fee + burn = oldSupply := by
  omega

end UPOW.Ledger
