import UPOW.Pow.SecurityAssumptions

/-!
# U-PoW PoW Module 10: Specification Refinement (`UPOW.Pow.SpecRefinement`)

Closes the formal verification gaps identified in `17_LEAN_TLA_GAP_ANALYSIS.md`
without modifying any prior `UPOW/Pow/*` module:
1. Parameter uniqueness determined strictly by `PowAlgoVersion` (`params_uniquely_determined_by_version`).
2. Preimage sensitivity to `nonce`, `chainId`, and `epochSeedRef`
   (`distinct_nonce_distinct_preimage`, `distinct_chainId_distinct_preimage`,
    `distinct_epochSeed_distinct_preimage`).
3. Generalized delayed anchor height (`anchorDelay ≥ 0`) with epoch-0 genesis rule
   and reorg determinism (`delayedAnchorHeight_le_height`,
   `delayedAnchorHeight_epoch0_eq_zero`, `delayedEpochSeed_deterministic`,
   `delayed_reorg_seed_exact`).
4. Fixed-length, byte-bounded `FinalHashSpec` and canonical integer bound
   (`bytesToNatBE_lt_pow`, `finalHash_digest_bounded`).
5. Computable `verifyHeaderPoWBool` verifier proven equivalent to `ValidHeaderPoW`
   (`verifyHeaderPoWBool_eq_true_iff`).

**Epistemological notice:** These theorems formalize structural determinism,
injectivity, bounds, and verifier equivalence ONLY. They do **NOT** prove
cryptographic security of Argon2d, TMTO hardness, or ASIC resistance.

Zero `sorry`, zero `admit`, zero global `axiom`.
-/

namespace UPOW.Pow

/-! ## 1. Version-Bound Parameter Uniqueness -/

/-- For any fixed `ActivePowRule` and algorithm version, resolved MHF parameters are unique. -/
theorem params_uniquely_determined_by_version (rule : ActivePowRule)
    (v : Nat) (p₁ p₂ : PowMHFParams)
    (h₁ : rule.paramsForVersion v = some p₁)
    (h₂ : rule.paramsForVersion v = some p₂) :
    p₁ = p₂ := by
  rw [h₁] at h₂
  exact Option.some.inj h₂

/-- A valid header's `params` are uniquely determined by its `version` alone. -/
theorem activePow_valid_params_unique (rule : ActivePowRule) (hdr : PowHeader)
    (p₁ p₂ : PowMHFParams)
    (h₁ : rule.paramsForVersion hdr.version = some p₁)
    (h₂ : rule.paramsForVersion hdr.version = some p₂) :
    p₁ = p₂ :=
  params_uniquely_determined_by_version rule hdr.version p₁ p₂ h₁ h₂

/-! ## 2. Preimage Separation for Nonce, Chain ID, and Epoch Seed -/

/-- Distinct nonces strictly produce distinct canonical PoW preimages. -/
theorem distinct_nonce_distinct_preimage {h₁ h₂ : PowHeader}
    (hNe : h₁.nonce ≠ h₂.nonce) :
    encodePowHeader h₁ ≠ encodePowHeader h₂ := by
  intro hEnc
  exact hNe (congrArg PowHeader.nonce (encodePowHeader_injective hEnc))

/-- Distinct chain IDs strictly produce distinct canonical PoW preimages. -/
theorem distinct_chainId_distinct_preimage {h₁ h₂ : PowHeader}
    (hNe : h₁.chainId ≠ h₂.chainId) :
    encodePowHeader h₁ ≠ encodePowHeader h₂ := by
  intro hEnc
  exact hNe (congrArg PowHeader.chainId (encodePowHeader_injective hEnc))

/-- Distinct epoch seed references strictly produce distinct canonical PoW preimages. -/
theorem distinct_epochSeed_distinct_preimage {h₁ h₂ : PowHeader}
    (hNe : h₁.epochSeedRef ≠ h₂.epochSeedRef) :
    encodePowHeader h₁ ≠ encodePowHeader h₂ := by
  intro hEnc
  exact hNe (congrArg PowHeader.epochSeedRef (encodePowHeader_injective hEnc))

/-! ## 3. Delayed Anchor Height & Reorg Seed Determinism (`anchorDelay ≥ 0`) -/

/--
Generalized anchor height with saturating subtraction:
`anchor = ((height / epochLen) * epochLen) - anchorDelay`.
When `anchorDelay = 0`, this reduces identically to `epochAnchorHeight`.
When `epoch_start < anchorDelay` (including epoch 0), it falls back to genesis (`0`).
-/
def delayedAnchorHeight (height epochLen anchorDelay : Nat) : Nat :=
  (height / epochLen) * epochLen - anchorDelay

/-- Delayed anchor height never points into the future (`anchor ≤ height`). -/
theorem delayedAnchorHeight_le_height (height epochLen anchorDelay : Nat) :
    delayedAnchorHeight height epochLen anchorDelay ≤ height := by
  unfold delayedAnchorHeight
  exact Nat.le_trans (Nat.sub_le _ _) (Nat.div_mul_le_self height epochLen)

/-- In epoch 0 (`height < epochLen`), the delayed anchor is always genesis (`0`). -/
theorem delayedAnchorHeight_epoch0_eq_zero {height epochLen anchorDelay : Nat}
    (hEpoch0 : height < epochLen) :
    delayedAnchorHeight height epochLen anchorDelay = 0 := by
  unfold delayedAnchorHeight
  rw [Nat.div_eq_of_lt hEpoch0]
  simp

/-- Setting `anchorDelay = 0` recovers the baseline `epochAnchorHeight`. -/
theorem delayedAnchorHeight_zero_eq_epochAnchor (height epochLen : Nat) :
    delayedAnchorHeight height epochLen 0 = epochAnchorHeight height epochLen := by
  unfold delayedAnchorHeight epochAnchorHeight
  omega

/-- Pure domain-separated epoch seed derivation using a delayed ancestor height. -/
def deriveDelayedEpochSeed (hashFn : List Nat → List Nat)
    (chainId : Nat) (algoVersion : PowAlgoVersion)
    (height epochLen anchorDelay : Nat) (blockHashAt : Nat → List Nat) : List Nat :=
  let anchor := delayedAnchorHeight height epochLen anchorDelay
  hashFn (UPOW.frameTagged (powDomainTagId .saltV1)
    (chainId :: algoVersion.id :: anchor :: blockHashAt anchor))

/-- Two nodes agreeing on the delayed ancestor block hash derive identical epoch seeds. -/
theorem delayedEpochSeed_deterministic (hashFn : List Nat → List Nat)
    (chainId : Nat) (algoVersion : PowAlgoVersion)
    (height epochLen anchorDelay : Nat) (bh₁ bh₂ : Nat → List Nat)
    (hAgree : bh₁ (delayedAnchorHeight height epochLen anchorDelay) =
              bh₂ (delayedAnchorHeight height epochLen anchorDelay)) :
    deriveDelayedEpochSeed hashFn chainId algoVersion height epochLen anchorDelay bh₁ =
    deriveDelayedEpochSeed hashFn chainId algoVersion height epochLen anchorDelay bh₂ := by
  unfold deriveDelayedEpochSeed
  dsimp only
  rw [hAgree]

/-- After a reorg onto branch `B`, the delayed epoch seed depends strictly on `B`'s anchor hash. -/
theorem delayed_reorg_seed_exact (hashFn : List Nat → List Nat)
    (chainId : Nat) (algoVersion : PowAlgoVersion)
    (height epochLen anchorDelay : Nat) (branchB branchDirect : Nat → List Nat)
    (hMatchB : branchB (delayedAnchorHeight height epochLen anchorDelay) =
               branchDirect (delayedAnchorHeight height epochLen anchorDelay)) :
    deriveDelayedEpochSeed hashFn chainId algoVersion height epochLen anchorDelay branchB =
    deriveDelayedEpochSeed hashFn chainId algoVersion height epochLen anchorDelay branchDirect :=
  delayedEpochSeed_deterministic hashFn chainId algoVersion height epochLen anchorDelay
    branchB branchDirect hMatchB

/-! ## 4. Fixed-Length `FinalHash` Output Bounds -/

/-- Pure specification of a fixed-length byte-producing final PoW hash function. -/
structure FinalHashSpec where
  eval : List Nat → List Nat
  outputLen : Nat
  len_eq : ∀ msg : List Nat, (eval msg).length = outputLen
  bytes_valid : ∀ (msg : List Nat) (b : Nat), b ∈ eval msg → b < 256

/-- Any list of valid bytes (`< 256`) decodes in big-endian to a value `< 256 ^ length`. -/
theorem bytesToNatBE_lt_pow : ∀ (ds : List Nat),
    (∀ b ∈ ds, b < 256) → bytesToNatBE ds < 256 ^ ds.length
  | [], _ => by
    simp [bytesToNatBE]
  | b :: rest, hBytes => by
    have hb : b < 256 := hBytes b (by simp)
    have hRest : ∀ x ∈ rest, x < 256 := fun x hx => hBytes x (by simp [hx])
    have ih : bytesToNatBE rest < 256 ^ rest.length := bytesToNatBE_lt_pow rest hRest
    unfold bytesToNatBE
    have hStep : b * 256 ^ rest.length + bytesToNatBE rest <
        (b + 1) * 256 ^ rest.length := by
      rw [Nat.add_mul, Nat.one_mul]
      exact Nat.add_lt_add_left ih _
    have hBound : (b + 1) * 256 ^ rest.length ≤ 256 * 256 ^ rest.length :=
      Nat.mul_le_mul_right _ hb
    have hPow : 256 * 256 ^ rest.length = 256 ^ (b :: rest).length := by
      simp [List.length_cons, Nat.pow_succ, Nat.mul_comm]
    omega

/-- Any `FinalHashSpec` digest decoded via `bytesToNatBE` is strictly `< 256 ^ fh.outputLen`. -/
theorem finalHash_digest_bounded (fh : FinalHashSpec) (msg : List Nat) :
    bytesToNatBE (fh.eval msg) < 256 ^ fh.outputLen := by
  have hLt := bytesToNatBE_lt_pow (fh.eval msg) (fh.bytes_valid msg)
  rw [fh.len_eq msg] at hLt
  exact hLt

/-! ## 5. Computable Boolean Verifier Equivalent to `ValidHeaderPoW` -/

/-- Executable `Bool` check for `ValidMHFParams`. -/
def validMHFParamsBool (p : PowMHFParams) : Bool :=
  decide (1 ≤ p.lanes) &&
  decide (1 ≤ p.passes) &&
  decide (8 * p.lanes ≤ p.memoryKiB) &&
  decide (32 ≤ p.outputBytes)

theorem validMHFParamsBool_eq_true_iff (p : PowMHFParams) :
    validMHFParamsBool p = true ↔ ValidMHFParams p := by
  unfold validMHFParamsBool ValidMHFParams
  simp only [Bool.and_eq_true, decide_eq_true_eq, and_assoc]

/--
Computable `Bool` PoW header verifier matching the exact cheap-to-expensive
order specified in `16_POW_SPECIFICATION_CANDIDATE.md`.
-/
def verifyHeaderPoWBool (mhf : MemoryHardInterface) (rule : ActivePowRule)
    (chainId expectedTarget epochLen : Nat) (blockHashAt : Nat → List Nat)
    (hdr : PowHeader) : Bool :=
  if rule.minActiveVersion ≤ hdr.version &&
     hdr.chainId == chainId &&
     hdr.difficultyTarget == expectedTarget &&
     hdr.epochSeedRef ==
       deriveEpochSeed rule.seedHash chainId ⟨hdr.version⟩ hdr.height epochLen blockHashAt then
    match rule.paramsForVersion hdr.version with
    | none => false
    | some params =>
        validMHFParamsBool params &&
        decide (digestMeetsTarget (bytesToNatBE (computePowDigest mhf rule params hdr))
                  hdr.difficultyTarget)
  else
    false

/--
Exact equivalence between the executable boolean verifier `verifyHeaderPoWBool`
and the declarative specification `ValidHeaderPoW`.
-/
theorem verifyHeaderPoWBool_eq_true_iff (mhf : MemoryHardInterface) (rule : ActivePowRule)
    (chainId expectedTarget epochLen : Nat) (blockHashAt : Nat → List Nat)
    (hdr : PowHeader) :
    verifyHeaderPoWBool mhf rule chainId expectedTarget epochLen blockHashAt hdr = true ↔
    ValidHeaderPoW mhf rule chainId expectedTarget epochLen blockHashAt hdr := by
  unfold verifyHeaderPoWBool ValidHeaderPoW
  split
  · rename_i hPre
    simp only [Bool.and_eq_true, decide_eq_true_eq, beq_iff_eq] at hPre
    obtain ⟨⟨⟨hVer, hChain⟩, hTgt⟩, hSeed⟩ := hPre
    cases hP : rule.paramsForVersion hdr.version with
    | none =>
      simp
    | some params =>
      simp only [Bool.and_eq_true, validMHFParamsBool_eq_true_iff, decide_eq_true_eq]
      constructor
      · intro ⟨hVp, hDig⟩
        exact ⟨hVer, hChain, hTgt, hSeed, params, rfl, hVp, hDig⟩
      · intro ⟨_, _, _, _, p', hp', hVp', hDig'⟩
        have hEq : p' = params := Option.some.inj hp'.symm
        subst hEq
        exact ⟨hVp', hDig'⟩
  · rename_i hNotPre
    simp only [Bool.false_eq_true, false_iff]
    intro ⟨hVer, hChain, hTgt, hSeed, _⟩
    apply hNotPre
    simp only [Bool.and_eq_true, decide_eq_true_eq, beq_iff_eq]
    exact ⟨⟨⟨hVer, hChain⟩, hTgt⟩, hSeed⟩

end UPOW.Pow
