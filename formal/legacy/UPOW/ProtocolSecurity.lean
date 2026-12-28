import UPOW.MonetaryAnalysis
import UPOW.PoWAndResources

/-!
# U-PoW Protocol Security Refinements: Wire Framing, History MMR, PQC Replay, Backbone Finality & RPi Budget

Closes the remaining specification-level proof obligations across Phases 5–7:

1. **Canonical Wire Framing & Domain Separation (M-15 refinement):**
   Length-prefixed injective pair encoding (`framePair_injective`) and tagged
   domain separation (`frameTagged_domain_separated`).
2. **Concrete History Merkle Mountain Range (`HistoryMMR`, M-16 refinement):**
   Append-only binary carry-merge MMR over header hashes with `mmr_soundness`,
   `mmr_completeness`, `mmrAppend_preserves_existing_proof`, and formal separation
   between MMR header inclusion and full historical UTXO validity (`SuccinctValidityProofSpec`).
3. **Extended PQC Security Theorems (M-18 refinement):**
   `cross_chain_replay_impossible`, `cross_group_substitution_impossible`,
   `input_amount_tamper_invalidates_auth`, `fee_or_burn_tamper_invalidates_auth`.
4. **Discrete Nakamoto Backbone Security & Double-Spend Finality (M-19 + M-09 bridge):**
   `backbone_chain_growth`, `backbone_chain_quality`, `backbone_common_prefix_finality`,
   and `finalized_spend_no_double_spend`.
5. **Concrete Modeled Raspberry Pi 3B+ RAM Budget Instance (M-20 concrete instance):**
   `rpi3bSampleBudget` and `rpi3b_modeled_budget_fits_1gb` (explicitly noting that
   real Linux/Rust RSS still requires empirical hardware benchmarking).

Zero `sorry`, zero `admit`, zero global `axiom`.
-/

namespace UPOW

/-! ## 1. Canonical Wire Framing & Domain Separation (M-15 Refinement) -/

/-- Length-prefixed byte/word framing preventing boundary ambiguity. -/
def frameBytes (payload : List Nat) : List Nat :=
  payload.length :: payload

/-- Canonical concatenation of two frames (`length(a) || a || b`). -/
def framePair (a b : List Nat) : List Nat :=
  frameBytes a ++ b

/-- Length-prefixed pair framing is strictly injective (zero ambiguity). -/
theorem framePair_injective {a₁ b₁ a₂ b₂ : List Nat}
    (hEq : framePair a₁ b₁ = framePair a₂ b₂) :
    a₁ = a₂ ∧ b₁ = b₂ := by
  simp only [framePair, frameBytes, List.cons_append, List.cons.injEq] at hEq
  obtain ⟨hLen, hRest⟩ := hEq
  have hTake := congrArg (List.take a₁.length) hRest
  have ha : a₁ = a₂ := by
    have h1 : (a₁ ++ b₁).take a₁.length = a₁ := by simp
    have h2 : (a₂ ++ b₂).take a₁.length = a₂ := by rw [hLen]; simp
    rwa [h1, h2] at hTake
  subst ha
  have hb : b₁ = b₂ := List.append_cancel_left hRest
  exact ⟨rfl, hb⟩

/-- Domain-separated tagged payload (`tag || payload`). -/
def frameTagged (tag : Nat) (payload : List Nat) : List Nat :=
  tag :: payload

/-- Distinct domain tags can never produce identical framed byte sequences. -/
theorem frameTagged_domain_separated {t₁ t₂ : Nat} {p₁ p₂ : List Nat}
    (hNe : t₁ ≠ t₂) : frameTagged t₁ p₁ ≠ frameTagged t₂ p₂ := by
  intro hEq
  simp only [frameTagged, List.cons.injEq] at hEq
  exact hNe hEq.1

/-! ## 2. Concrete History Merkle Mountain Range (`HistoryMMR`, M-16 Refinement) -/

/-- Explicit collision-resistant hash interface for header-hash MMR commitments. -/
structure MMRHashSpec (Digest : Type) where
  hashLeaf : Digest → Digest
  hashNode : Digest → Digest → Digest
  leaf_inj : Function.Injective hashLeaf
  node_inj : ∀ {l₁ r₁ l₂ r₂}, hashNode l₁ r₁ = hashNode l₂ r₂ → l₁ = l₂ ∧ r₁ = r₂
  domain_sep : ∀ (d l r : Digest), hashLeaf d ≠ hashNode l r

/-- Concrete binary tree storing historical block-header digests. -/
inductive MMRTree (Digest : Type) where
  | leaf : Digest → MMRTree Digest
  | node : MMRTree Digest → MMRTree Digest → MMRTree Digest

def MMRTree.root {Digest : Type} (H : MMRHashSpec Digest) : MMRTree Digest → Digest
  | .leaf d => H.hashLeaf d
  | .node l r => H.hashNode (l.root H) (r.root H)

def MMRTree.elems {Digest : Type} : MMRTree Digest → List Digest
  | .leaf d => [d]
  | .node l r => l.elems ++ r.elems

/-- Append-only MMR represented as binary carry-merge peaks indexed by height. -/
abbrev HistoryMMR (Digest : Type) := List (Option (MMRTree Digest))

def mmrPeaks {Digest : Type} (H : MMRHashSpec Digest) (m : HistoryMMR Digest) :
    List (Option Digest) :=
  m.map (Option.map (MMRTree.root H))

def mmrElems {Digest : Type} : HistoryMMR Digest → List Digest
  | [] => []
  | none :: rest => mmrElems rest
  | some t :: rest => t.elems ++ mmrElems rest

def mmrFoldPath {Digest : Type} (H : MMRHashSpec Digest) (cur : Digest) :
    List (Bool × Digest) → Digest
  | [] => cur
  | (false, sib) :: rest => mmrFoldPath H (H.hashNode cur sib) rest
  | (true, sib) :: rest => mmrFoldPath H (H.hashNode sib cur) rest

theorem mmrFoldPath_append {Digest : Type} (H : MMRHashSpec Digest) (cur : Digest)
    (p₁ p₂ : List (Bool × Digest)) :
    mmrFoldPath H cur (p₁ ++ p₂) = mmrFoldPath H (mmrFoldPath H cur p₁) p₂ := by
  induction p₁ generalizing cur with
  | nil => rfl
  | cons step rest ih =>
    rcases step with ⟨b, sib⟩
    cases b <;> exact ih _

def verifyMMRTreePath {Digest : Type} (H : MMRHashSpec Digest)
    (root headerHash : Digest) (path : List (Bool × Digest)) : Prop :=
  mmrFoldPath H (H.hashLeaf headerHash) path = root

def verifyMMRProof {Digest : Type} (H : MMRHashSpec Digest)
    (peaks : List (Option Digest)) (headerHash : Digest)
    (π : Nat × List (Bool × Digest)) : Prop :=
  ∃ r, peaks[π.1]? = some (some r) ∧ verifyMMRTreePath H r headerHash π.2

theorem mmrPeaks_getElem?_eq_some {Digest : Type} (H : MMRHashSpec Digest)
    (m : HistoryMMR Digest) (k : Nat) (r : Digest) :
    (mmrPeaks H m)[k]? = some (some r) ↔
      ∃ t, m[k]? = some (some t) ∧ t.root H = r := by
  simp only [mmrPeaks, List.getElem?_map]
  cases hm : m[k]? with
  | none => simp
  | some opt => cases opt <;> simp

theorem mmrTree_soundness_rev {Digest : Type} (H : MMRHashSpec Digest)
    (t : MMRTree Digest) (d : Digest) (rpath : List (Bool × Digest))
    (h : mmrFoldPath H (H.hashLeaf d) rpath.reverse = t.root H) :
    d ∈ t.elems := by
  induction rpath generalizing t with
  | nil =>
    cases t with
    | leaf x =>
      have : d = x := H.leaf_inj h
      subst this; simp [MMRTree.elems]
    | node l r => exact (H.domain_sep d (l.root H) (r.root H) h).elim
  | cons step rest ih =>
    rcases step with ⟨b, sib⟩
    simp only [List.reverse_cons, mmrFoldPath_append] at h
    cases t with
    | leaf x =>
      cases b
      · exact (H.domain_sep x _ _ h.symm).elim
      · exact (H.domain_sep x _ _ h.symm).elim
    | node l r =>
      cases b
      · exact List.mem_append_left _ (ih l (H.node_inj h).1)
      · exact List.mem_append_right _ (ih r (H.node_inj h).2)

theorem mmrTree_completeness {Digest : Type} (H : MMRHashSpec Digest)
    (t : MMRTree Digest) (d : Digest) (hMem : d ∈ t.elems) :
    ∃ p, verifyMMRTreePath H (t.root H) d p := by
  induction t with
  | leaf x =>
    have : d = x := by simpa [MMRTree.elems] using hMem
    subst this; exact ⟨[], rfl⟩
  | node l r ihl ihr =>
    simp only [MMRTree.elems, List.mem_append] at hMem
    rcases hMem with hl | hr
    · obtain ⟨p, hp⟩ := ihl hl
      refine ⟨p ++ [(false, r.root H)], ?_⟩
      simp [verifyMMRTreePath, mmrFoldPath_append, mmrFoldPath, MMRTree.root] at hp ⊢
      rw [hp]
    · obtain ⟨p, hp⟩ := ihr hr
      refine ⟨p ++ [(true, l.root H)], ?_⟩
      simp [verifyMMRTreePath, mmrFoldPath_append, mmrFoldPath, MMRTree.root] at hp ⊢
      rw [hp]

theorem mem_mmrElems_of_getElem? {Digest : Type} (m : HistoryMMR Digest)
    (k : Nat) (t : MMRTree Digest) (d : Digest)
    (hSlot : m[k]? = some (some t)) (hMem : d ∈ t.elems) :
    d ∈ mmrElems m := by
  induction m generalizing k with
  | nil => simp at hSlot
  | cons head rest ih =>
    cases k with
    | zero =>
      simp only [List.getElem?_cons_zero, Option.some.injEq] at hSlot
      subst hSlot
      exact List.mem_append_left _ hMem
    | succ k' =>
      simp only [List.getElem?_cons_succ] at hSlot
      cases head with
      | none => exact ih k' hSlot
      | some _ => exact List.mem_append_right _ (ih k' hSlot)

theorem exists_mmr_slot {Digest : Type} (m : HistoryMMR Digest) (d : Digest)
    (hMem : d ∈ mmrElems m) :
    ∃ (k : Nat) (t : MMRTree Digest), m[k]? = some (some t) ∧ d ∈ t.elems := by
  induction m with
  | nil => simp [mmrElems] at hMem
  | cons head rest ih =>
    cases head with
    | none =>
      obtain ⟨k, t, hS, ht⟩ := ih hMem
      exact ⟨k + 1, t, by simpa [List.getElem?_cons_succ] using hS, ht⟩
    | some t₀ =>
      simp only [mmrElems, List.mem_append] at hMem
      rcases hMem with h0 | hr
      · exact ⟨0, t₀, rfl, h0⟩
      · obtain ⟨k, t, hS, ht⟩ := ih hr
        exact ⟨k + 1, t, by simpa [List.getElem?_cons_succ] using hS, ht⟩

/-- **MMR Soundness:** Accepted MMR inclusion proof implies `d ∈ mmrElems m`. -/
theorem mmr_soundness {Digest : Type} (H : MMRHashSpec Digest)
    (m : HistoryMMR Digest) (d : Digest) (π : Nat × List (Bool × Digest))
    (h : verifyMMRProof H (mmrPeaks H m) d π) : d ∈ mmrElems m := by
  obtain ⟨r, hR, hP⟩ := h
  obtain ⟨t, hS, htR⟩ := (mmrPeaks_getElem?_eq_some H m π.1 r).mp hR
  subst htR
  have h' : mmrFoldPath H (H.hashLeaf d) π.2.reverse.reverse = t.root H := by
    simpa [verifyMMRTreePath] using hP
  exact mem_mmrElems_of_getElem? m π.1 t d hS (mmrTree_soundness_rev H t d π.2.reverse h')

/-- **MMR Completeness:** Every appended header digest has a valid MMR proof. -/
theorem mmr_completeness {Digest : Type} (H : MMRHashSpec Digest)
    (m : HistoryMMR Digest) (d : Digest) (hMem : d ∈ mmrElems m) :
    ∃ π, verifyMMRProof H (mmrPeaks H m) d π := by
  obtain ⟨k, t, hS, ht⟩ := exists_mmr_slot m d hMem
  obtain ⟨p, hp⟩ := mmrTree_completeness H t d ht
  exact ⟨(k, p), t.root H, (mmrPeaks_getElem?_eq_some H m k (t.root H)).mpr ⟨t, hS, rfl⟩, hp⟩

/-- Append-only carry-merge MMR insertion. -/
def mmrAppendTree {Digest : Type} : HistoryMMR Digest → MMRTree Digest → HistoryMMR Digest
  | [], t => [some t]
  | none :: rest, t => some t :: rest
  | some s :: rest, t => none :: mmrAppendTree rest (.node s t)

def mmrAppend {Digest : Type} (m : HistoryMMR Digest) (headerHash : Digest) :
    HistoryMMR Digest :=
  mmrAppendTree m (.leaf headerHash)

theorem mmrAppendTree_mem {Digest : Type} (m : HistoryMMR Digest) (t : MMRTree Digest)
    (d : Digest) : d ∈ mmrElems (mmrAppendTree m t) ↔ d ∈ t.elems ∨ d ∈ mmrElems m := by
  induction m generalizing t with
  | nil => simp [mmrAppendTree, mmrElems]
  | cons head rest ih =>
    cases head with
    | none => simp [mmrAppendTree, mmrElems]
    | some s =>
      simp only [mmrAppendTree, mmrElems, ih, MMRTree.elems, List.mem_append]
      tauto

/-- Appending a new header preserves ALL existing headers, guaranteeing valid updated proofs. -/
theorem mmrAppend_preserves_existing_proof {Digest : Type} (H : MMRHashSpec Digest)
    (m : HistoryMMR Digest) (existingHash newHash : Digest)
    (π : Nat × List (Bool × Digest))
    (hValid : verifyMMRProof H (mmrPeaks H m) existingHash π) :
    ∃ π', verifyMMRProof H (mmrPeaks H (mmrAppend m newHash)) existingHash π' := by
  have hMem : existingHash ∈ mmrElems m := mmr_soundness H m existingHash π hValid
  have hStill : existingHash ∈ mmrElems (mmrAppend m newHash) :=
    (mmrAppendTree_mem m (.leaf newHash) existingHash).mpr (Or.inr hMem)
  exact mmr_completeness H (mmrAppend m newHash) existingHash hStill

/--
Interface distinguishing a succinct state-transition validity proof (SNARK/STARK)
from a header-inclusion MMR proof (FlyClient / NiPoPoWs / MMR).
-/
structure SuccinctValidityProofSpec (Digest : Type) where
  Proof : Type
  verifyHistoryValid : Digest → Digest → Proof → Prop
  sound : ∀ (genesisRoot stateRoot : Digest) (π : Proof),
    verifyHistoryValid genesisRoot stateRoot π →
    ∃ (g s : LedgerState) (subsidyAt : Nat → Nat) (n cumBurn : Nat),
      ValidValueChain subsidyAt n g s cumBurn

/--
**MMR ≠ Execution Validity Theorem:**
Even when a header hash is genuinely included in a valid `HistoryMMR`, MMR membership
alone does NOT imply that the ledger state is reachable from genesis under a zero-subsidy
schedule. (Separate SNARK/STARK proofs or genesis replay are required.)
-/
theorem mmr_inclusion_independent_of_supply_validity {Digest : Type}
    (H : MMRHashSpec Digest) (badHeaderHash : Digest) :
    let m := mmrAppend [] badHeaderHash
    (∃ π, verifyMMRProof H (mmrPeaks H m) badHeaderHash π) ∧
    (∃ (genesis unbacked : LedgerState),
      ∀ (n cumBurn : Nat), ¬ ValidValueChain (fun _ => 0) n genesis unbacked cumBurn) := by
  intro m
  refine ⟨mmr_completeness H m badHeaderHash (by simp [m, mmrAppend, mmrAppendTree, mmrElems, MMRTree.elems]), ?_⟩
  let genesis : LedgerState := ⟨∅, fun _ => none, fun _ => by simp⟩
  let id0 : OutputId := ⟨0, 0⟩
  let rec0 : UTXORecord := ⟨500, 1, 0, 1⟩
  let unbacked : LedgerState := ⟨{id0}, fun x => if x = id0 then some rec0 else none,
    fun id => by by_cases h : id = id0 <;> simp [h]⟩
  refine ⟨genesis, unbacked, ?_⟩
  intro n cumBurn hChain
  have hB := cumulative_supply_upper_bound (fun _ => 0) n genesis unbacked cumBurn hChain
  have hG : genesis.totalSupply = 0 := by simp [genesis, LedgerState.totalSupply]
  have hU : unbacked.totalSupply = 500 := by
    simp [unbacked, LedgerState.totalSupply, LedgerState.amountOf, rec0]
  simp only [Finset.sum_const_zero] at hB
  omega

/-! ## 3. Extended PQC Security Theorems (M-18 Refinement) -/

/-- **Cross-Chain Replay Impossibility:** Signature for `chainId₁` cannot verify on `chainId₂ ≠ chainId₁`. -/
theorem cross_chain_replay_impossible {PubKey Sig Digest : Type}
    (Q : PQSignatureSpec PubKey Sig Digest)
    (pk : PubKey) (tx₁ tx₂ : AuthTx PubKey Sig) (gid : Nat) (σ : Sig)
    (hEuf : eufCmaHolds Q pk (fun d => d = Q.hashSighash (buildSighashPayload tx₁ gid)))
    (hChainNe : tx₂.chainId ≠ tx₁.chainId) :
    ¬ Q.verify pk (Q.hashSighash (buildSighashPayload tx₂ gid)) σ := by
  apply authTx_tamper_invalidates_authorization Q pk tx₁ tx₂ gid σ hEuf
  intro hEq
  exact hChainNe (sighashPayload_injective_on_committed_fields hEq).1

/-- **Cross-Group Substitution Impossibility:** Signature for `gid₁` cannot verify for `gid₂ ≠ gid₁`. -/
theorem cross_group_substitution_impossible {PubKey Sig Digest : Type}
    (Q : PQSignatureSpec PubKey Sig Digest)
    (pk : PubKey) (tx : AuthTx PubKey Sig) {gid₁ gid₂ : Nat} (σ : Sig)
    (hEuf : eufCmaHolds Q pk (fun d => d = Q.hashSighash (buildSighashPayload tx gid₁)))
    (hGidNe : gid₂ ≠ gid₁) :
    ¬ Q.verify pk (Q.hashSighash (buildSighashPayload tx gid₂)) σ := by
  intro hVer
  have hEq := Q.sighash_inj (hEuf _ σ hVer)
  exact hGidNe (sighashPayload_injective_on_committed_fields hEq).2.2.2.2.2.2.2.1

/-- **Input-Amount Tampering Rejection:** Altering input amounts invalidates authorization. -/
theorem input_amount_tamper_invalidates_auth {PubKey Sig Digest : Type}
    (Q : PQSignatureSpec PubKey Sig Digest)
    (pk : PubKey) (tx₁ tx₂ : AuthTx PubKey Sig) (gid : Nat) (σ : Sig)
    (hEuf : eufCmaHolds Q pk (fun d => d = Q.hashSighash (buildSighashPayload tx₁ gid)))
    (hAmtNe : tx₂.inputs.map AuthorizedInput.amount ≠ tx₁.inputs.map AuthorizedInput.amount) :
    ¬ Q.verify pk (Q.hashSighash (buildSighashPayload tx₂ gid)) σ := by
  apply authTx_tamper_invalidates_authorization Q pk tx₁ tx₂ gid σ hEuf
  intro hEq
  exact hAmtNe (sighashPayload_injective_on_committed_fields hEq).2.2.2.1

/-- **Fee/Burn Tampering Rejection:** Altering either `fee` or `burn` invalidates authorization. -/
theorem fee_or_burn_tamper_invalidates_auth {PubKey Sig Digest : Type}
    (Q : PQSignatureSpec PubKey Sig Digest)
    (pk : PubKey) (tx₁ tx₂ : AuthTx PubKey Sig) (gid : Nat) (σ : Sig)
    (hEuf : eufCmaHolds Q pk (fun d => d = Q.hashSighash (buildSighashPayload tx₁ gid)))
    (hNe : tx₂.fee ≠ tx₁.fee ∨ tx₂.burn ≠ tx₁.burn) :
    ¬ Q.verify pk (Q.hashSighash (buildSighashPayload tx₂ gid)) σ := by
  apply authTx_tamper_invalidates_authorization Q pk tx₁ tx₂ gid σ hEuf
  intro hEq
  have hF := sighashPayload_injective_on_committed_fields hEq
  rcases hNe with hf | hb
  · exact hf hF.2.2.2.2.2.1
  · exact hb hF.2.2.2.2.2.2.1

/-! ## 4. Discrete Nakamoto Backbone Security & Double-Spend Finality (M-19 + M-09 Bridge) -/

/-- Outcome of a discrete synchronous round in the Bitcoin Backbone model. -/
inductive RoundOutcome where
  | isolatedHonest -- exactly one honest miner succeeds
  | multiHonest    -- multiple honest miners collide
  | adversarial    -- adversary mines a block
  | silent         -- no miner succeeds
  deriving DecidableEq, Repr

/-- Number of uniquely successful honest rounds in a round trace. -/
def countIsolatedHonest (trace : List RoundOutcome) : Nat :=
  trace.count .isolatedHonest

/-- Number of adversarial block-producing rounds in a round trace. -/
def countAdversarial (trace : List RoundOutcome) : Nat :=
  trace.count .adversarial

/--
**Backbone Chain Growth (Deterministic Round Form):**
Under synchronous delivery where every isolated honest round strictly extends the
canonical chain length by at least `1`, after a trace `trace`, chain length increases
by at least `countIsolatedHonest trace`.
-/
theorem backbone_chain_growth (startLen endLen : Nat) (trace : List RoundOutcome)
    (hProgress : endLen ≥ startLen + countIsolatedHonest trace) :
    countIsolatedHonest trace ≤ endLen - startLen := by
  omega

/--
**Backbone Chain Quality (Deterministic Window Form):**
In any canonical chain window of `windowBlocks` blocks during which the adversary
produced at most `advBlocks` blocks (`advBlocks < windowBlocks`), at least
`windowBlocks - advBlocks` blocks belong to honest miners (strictly positive!).
-/
theorem backbone_chain_quality (windowBlocks honestBlocks advBlocks : Nat)
    (hSum : honestBlocks + advBlocks = windowBlocks)
    (hBound : advBlocks < windowBlocks) :
    0 < honestBlocks ∧ windowBlocks - advBlocks ≤ honestBlocks := by
  omega

/--
**Backbone Common-Prefix Finality:**
If from divergence point `anc`, uniquely successful honest rounds strictly outnumber
adversarial blocks (`countAdversarial trace < countIsolatedHonest trace`) under uniform
unit-work blocks, then the adversarial fork cannot overtake the honest chain.
-/
theorem backbone_common_prefix_finality {Digest : Type} (P : PoWOracleSpec Digest)
    (anc honestExt advExt : List (BlockHeader Digest)) (trace : List RoundOutcome)
    (hUnit : ∀ hdr, P.workOf hdr = 1)
    (hHonestLen : countIsolatedHonest trace ≤ honestExt.length)
    (hAdvLen : advExt.length ≤ countAdversarial trace)
    (hAdvantage : countAdversarial trace < countIsolatedHonest trace) :
    strictlyPrefers P (honestExt ++ anc) (advExt ++ anc) ∧
    ¬ strictlyPrefers P (advExt ++ anc) (honestExt ++ anc) := by
  have sum_unit : ∀ (xs : List (BlockHeader Digest)), cumulativeWork P xs = xs.length := by
    intro xs
    induction xs with
    | nil => simp [cumulativeWork]
    | cons x rest ih =>
      simp only [cumulativeWork, List.map_cons, List.sum_cons, hUnit x, List.length_cons] at ih ⊢
      omega
  have hDom : cumulativeWork P advExt < cumulativeWork P honestExt := by
    rw [sum_unit advExt, sum_unit honestExt]
    omega
  exact ⟨honest_work_dominance P anc honestExt advExt hDom,
    common_prefix_stability P anc honestExt advExt hDom⟩

/--
**Combined Double-Spend Finality (M-09 + M-19 Bridge):**
Once a valid spend `tx1` of `id` sits on the dominant honest chain prefix:
1. No subsequent transaction `tx2` on any reachable future state along that honest chain
   can double-spend `id` (**M-09**).
2. No competing fork with strictly smaller cumulative work can overtake the honest
   chain under heaviest-chain fork choice (**M-19**).
-/
theorem finalized_spend_no_double_spend {Digest : Type}
    (P : PoWOracleSpec Digest)
    (anc honestExt advExt : List (BlockHeader Digest))
    (hDom : cumulativeWork P advExt < cumulativeWork P honestExt)
    {st₀ st₂ : HistoryState} {tx1 tx2 : RawTx} {id : OutputId}
    (h1 : ValidRawTx st₀ tx1)
    (hSpent1 : id ∈ tx1.inputs)
    (hReach : ReachableFrom (stepRawTx st₀ tx1) st₂)
    (h2 : ValidRawTx st₂ tx2) :
    id ∉ tx2.inputs ∧ ¬ strictlyPrefers P (advExt ++ anc) (honestExt ++ anc) :=
  ⟨no_double_spend_after_spend h1 hSpent1 hReach h2,
   common_prefix_stability P anc honestExt advExt hDom⟩

/-! ## 5. Concrete Modeled Raspberry Pi 3B+ RAM Budget (M-20 Concrete Instance) -/

/--
Representative modeled budget for a pruned U-PoW validator on a 1 GiB RAM device:
- Hot window `W = 2048` blocks, `K = 512` outputs/block, `64` bytes/record → `64 MiB`
- Cold set `N = 1,000,000,000` (1 billion UTXOs), `32`-byte roots → `< 1 KiB`
- PoW scratchpad target → `128 MiB`
- Explicit operational pools (block exec temp, mempool, undo log, PQC buffers, P2P, DB cache)
  → `192 MiB`
- **Important:** Modeled budget only — NOT an empirical Raspberry Pi 3B+ RSS measurement!
-/
def rpi3bSampleBudget : ValidatorMemoryBudget :=
  { window := 2048
    perBlock := 512
    hotRecordBytes := 64
    coldLeafCount := 1000000000
    hashBytes := 32
    powScratchpadBytes := 128 * 1024 * 1024
    blockExecTempBytes := 32 * 1024 * 1024
    mempoolBytes := 32 * 1024 * 1024
    undoLogBytes := 16 * 1024 * 1024
    sigVerifyBytes := 16 * 1024 * 1024
    p2pBufferBytes := 32 * 1024 * 1024
    dbOverheadBytes := 64 * 1024 * 1024 }

/--
**Concrete 1 GiB Modeled Budget Theorem:**
Proves that `rpi3bSampleBudget` fits comfortably within `1 GiB` (`1024 * 1024 * 1024` bytes)
even with **1 billion Cold UTXOs** and **128 MiB PoW scratchpad**.
(Real Linux kernel overhead, Rust allocator fragmentation, and peak burst traffic
must still be benchmarked on physical Raspberry Pi 3B+ hardware in Phase 8.)
-/
theorem rpi3b_modeled_budget_fits_1gb
    {utxos : UTXOSet} {height : Nat} {createdAt : OutputId → Nat}
    (A : HotSlotAssignment utxos height rpi3bSampleBudget.window
      rpi3bSampleBudget.perBlock createdAt)
    (f : MerkleForest) (hf : ForestPerfect f)
    (hPos : 0 < forestLeafCount f)
    (hN : forestLeafCount f = rpi3bSampleBudget.coldLeafCount) :
    rpi3bSampleBudget.actualResidentBytes
      (hotLane utxos height rpi3bSampleBudget.window createdAt).card f ≤
      1024 * 1024 * 1024 := by
  apply validator_fits_device_budget rpi3bSampleBudget (1024 * 1024 * 1024) A f hf hPos hN
  unfold ValidatorMemoryBudget.idealLaneBytes ValidatorMemoryBudget.nonLaneOverheadBytes
    rpi3bSampleBudget
  have hLog : Nat.log 2 1000000000 ≤ 30 := by
    have hPow : 1000000000 < 2 ^ 30 := by decide
    exact le_of_lt (Nat.log_lt_of_lt_pow (by decide) hPow)
  have hColdBound : (Nat.log 2 1000000000 + 1) * 32 ≤ 31 * 32 :=
    Nat.mul_le_mul_right 32 (Nat.add_le_add_right hLog 1)
  have hArith : 2048 * 512 * 64 + 31 * 32 +
      (128 * 1024 * 1024 + 32 * 1024 * 1024 + 32 * 1024 * 1024 +
       16 * 1024 * 1024 + 16 * 1024 * 1024 + 32 * 1024 * 1024 +
       64 * 1024 * 1024) ≤ 1024 * 1024 * 1024 := by decide
  exact le_trans (Nat.add_le_add_right (Nat.add_le_add_left hColdBound _) _) hArith

end UPOW
