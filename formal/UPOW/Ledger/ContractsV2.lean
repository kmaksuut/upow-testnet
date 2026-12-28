import Mathlib.Tactic

namespace UPOW.Ledger.ContractsV2

def SCHEME_SINGLE_SIG : Nat := 1
def SCHEME_TIMELOCK : Nat := 2
def SCHEME_MULTISIG : Nat := 3
def SCHEME_HTLC : Nat := 4
def SCHEME_REVOCABLE_DELAY : Nat := 5

def MAX_MULTISIG_SIGNERS : Nat := 16

def HTLC_BRANCH_CLAIM : Nat := 0
def HTLC_BRANCH_REFUND : Nat := 1

def REVOCABLE_BRANCH_REVOKE : Nat := 0
def REVOCABLE_BRANCH_DELAYED : Nat := 1

theorem owner_scheme_tags_disjoint :
    [SCHEME_SINGLE_SIG, SCHEME_TIMELOCK, SCHEME_MULTISIG, SCHEME_HTLC, SCHEME_REVOCABLE_DELAY].Nodup := by
  decide

theorem htlc_claim_refund_disjoint : HTLC_BRANCH_CLAIM ≠ HTLC_BRANCH_REFUND := by
  decide

theorem revocable_branches_disjoint : REVOCABLE_BRANCH_REVOKE ≠ REVOCABLE_BRANCH_DELAYED := by
  decide

def cltvSatisfied (unlockHeight spendHeight : Nat) : Bool :=
  decide (unlockHeight ≤ spendHeight)

def csvSatisfied (delayBlocks createdHeight spendHeight : Nat) : Bool :=
  decide (createdHeight ≤ spendHeight ∧ delayBlocks ≤ spendHeight - createdHeight)

theorem cltv_monotonic (unlockHeight h1 h2 : Nat) (hLe : h1 ≤ h2)
    (hOk : cltvSatisfied unlockHeight h1 = true) :
    cltvSatisfied unlockHeight h2 = true := by
  simp only [cltvSatisfied, decide_eq_true_eq] at hOk ⊢
  omega

theorem csv_monotonic (delayBlocks createdHeight h1 h2 : Nat) (hLe : h1 ≤ h2)
    (hOk : csvSatisfied delayBlocks createdHeight h1 = true) :
    csvSatisfied delayBlocks createdHeight h2 = true := by
  simp only [csvSatisfied, decide_eq_true_eq] at hOk ⊢
  omega

theorem multisig_strict_indices_nodup (idxs : List Nat)
    (hStrict : idxs.Pairwise (· < ·)) :
    idxs.Nodup :=
  hStrict.imp (fun h => Nat.ne_of_lt h)

theorem multisig_weight_le_cap (k n : Nat) (hKn : k ≤ n) (hCap : n ≤ MAX_MULTISIG_SIGNERS) :
    k ≤ MAX_MULTISIG_SIGNERS :=
  Nat.le_trans hKn hCap

def revocableBranchAdmissible (branch csvDelay createdHeight spendHeight : Nat) : Bool :=
  if branch == REVOCABLE_BRANCH_REVOKE then
    true
  else if branch == REVOCABLE_BRANCH_DELAYED then
    csvSatisfied csvDelay createdHeight spendHeight
  else
    false

theorem lightning_penalty_precedes_delayed_claim
    (csvDelay createdHeight h : Nat)
    (hInWindow : createdHeight ≤ h ∧ h < createdHeight + csvDelay) :
    revocableBranchAdmissible REVOCABLE_BRANCH_REVOKE csvDelay createdHeight h = true ∧
    revocableBranchAdmissible REVOCABLE_BRANCH_DELAYED csvDelay createdHeight h = false := by
  constructor
  · simp [revocableBranchAdmissible, REVOCABLE_BRANCH_REVOKE]
  · simp only [revocableBranchAdmissible, REVOCABLE_BRANCH_REVOKE, REVOCABLE_BRANCH_DELAYED,
      csvSatisfied, beq_iff_eq]
    norm_num
    omega

def MAX_COINBASE_OUTPUTS : Nat := 256

def sumList : List Nat → Nat
  | [] => 0
  | x :: xs => x + sumList xs

def allPos : List Nat → Bool
  | [] => true
  | x :: xs => decide (0 < x) && allPos xs

def coinbaseV2Valid (version totalReward : Nat) (outs : List Nat) : Bool :=
  let maxOuts := if version == 1 then 1 else if version == 2 then MAX_COINBASE_OUTPUTS else 0
  if maxOuts == 0 then
    false
  else if outs.length > maxOuts then
    false
  else if totalReward == 0 then
    outs.isEmpty
  else
    !outs.isEmpty && allPos outs && (sumList outs == totalReward)

theorem coinbase_v1_rejects_multi_output (totalReward : Nat) (outs : List Nat)
    (hMulti : outs.length ≥ 2) :
    coinbaseV2Valid 1 totalReward outs = false := by
  have hGt : outs.length > 1 := by omega
  simp [coinbaseV2Valid, hGt]

theorem coinbase_v2_value_conservation (v totalReward : Nat) (outs : List Nat)
    (hOk : coinbaseV2Valid v totalReward outs = true) :
    sumList outs = totalReward := by
  unfold coinbaseV2Valid at hOk
  dsimp only at hOk
  split at hOk
  · split at hOk
    · simp at hOk
    · by_cases hr : totalReward = 0 <;> simp_all [sumList]
  · split at hOk
    · split at hOk
      · simp at hOk
      · by_cases hr : totalReward = 0 <;> simp_all [sumList]
    · simp at hOk

theorem coinbase_v2_no_zero_outputs (v totalReward : Nat) (outs : List Nat)
    (hOk : coinbaseV2Valid v totalReward outs = true) :
    allPos outs = true := by
  unfold coinbaseV2Valid at hOk
  dsimp only at hOk
  split at hOk
  · split at hOk
    · simp at hOk
    · by_cases hr : totalReward = 0 <;> simp_all [allPos]
  · split at hOk
    · split at hOk
      · simp at hOk
      · by_cases hr : totalReward = 0 <;> simp_all [allPos]
    · simp at hOk

theorem coinbase_v2_bound_le_cap (v totalReward : Nat) (outs : List Nat)
    (hOk : coinbaseV2Valid v totalReward outs = true) :
    outs.length ≤ MAX_COINBASE_OUTPUTS := by
  unfold coinbaseV2Valid at hOk
  dsimp only at hOk
  by_cases hv1 : v = 1
  · subst hv1
    simp only [beq_self_eq_true, ↓reduceIte] at hOk
    by_cases hgt : outs.length > 1
    · simp [hgt] at hOk
    · unfold MAX_COINBASE_OUTPUTS; omega
  · by_cases hv2 : v = 2
    · subst hv2
      simp only [show (2 == 1) = false by decide, beq_self_eq_true, ↓reduceIte] at hOk
      by_cases hgt : outs.length > MAX_COINBASE_OUTPUTS
      · simp [hgt] at hOk
      · omega
    · have h1 : (v == 1) = false := beq_false_of_ne hv1
      have h2 : (v == 2) = false := beq_false_of_ne hv2
      simp [h1, h2] at hOk

theorem coinbase_zero_reward_empty (v : Nat) (outs : List Nat)
    (hOk : coinbaseV2Valid v 0 outs = true) :
    outs = [] := by
  unfold coinbaseV2Valid at hOk
  dsimp only at hOk
  split at hOk
  · simp_all
  · split at hOk <;> simp_all

end UPOW.Ledger.ContractsV2
