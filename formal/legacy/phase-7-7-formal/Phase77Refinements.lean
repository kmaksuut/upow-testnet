import UPOW

/-!
# U-PoW Phase 7.7 Formal Refinements (`phase-7-7/formal/Phase77Refinements.lean`)

Standalone verification module compiled against the built `UPOW` library
without modifying any prior `UPOW/*` files:

1. Exact decoder (`decodeFramePair`, `decodePowHeader`) with round-trip
   `decode_encode_powHeader` AND canonical re-encoding
   `decodePowHeader_canonical` (rejects trailing bytes / non-canonical inputs).
2. Strict non-genesis ancestor bound for `anchorDelay > 0`:
   `delayedAnchorHeight_lt_height_of_pos_delay` (`anchor < h` whenever `h > 0`
   and `anchorDelay > 0`), plus the explicit `d = 0` boundary self-dependency
   counterexample `zero_delay_anchor_self_dependency`.
3. Fixed-width `UInt32` / `UInt64` encoding precondition lemmas separating
   unbounded `Nat` arithmetic from fixed-width wire limits.
4. Exact DLS Hot Lane slot & raw payload bounds for `W = 2048, K = 512`.
5. `ValidHeaderPoWWithAsert`: extends `ValidHeaderPoW` so `expectedTarget` is
   explicitly derived from `UPOW.calculateAsertTarget` rather than passed freely.

Zero `sorry`, zero `admit`, zero global `axiom`.
-/

namespace UPOW.Phase77

/-! ## 1. Canonical Decoder, Round-Trip & Trailing-Byte Rejection -/

/-- Decode a length-prefixed pair `len(a) :: a ++ b` strictly requiring `len(a) ≤ rest.length`. -/
def decodeFramePair : List Nat → Option (List Nat × List Nat)
  | [] => none
  | len :: rest =>
      if len ≤ rest.length then
        some (rest.take len, rest.drop len)
      else
        none

/-- Exact left-inverse of `UPOW.framePair`. -/
theorem decodeFramePair_framePair (a b : List Nat) :
    decodeFramePair (UPOW.framePair a b) = some (a, b) := by
  unfold UPOW.framePair UPOW.frameBytes decodeFramePair
  simp only [List.cons_append]
  have hLe : a.length ≤ (a ++ b).length := by simp
  rw [if_pos hLe]
  simp

/-- Canonical re-encoding: any input accepted by `decodeFramePair` re-encodes byte-identically. -/
theorem decodeFramePair_canonical {xs a b : List Nat}
    (hDec : decodeFramePair xs = some (a, b)) :
    UPOW.framePair a b = xs := by
  cases xs with
  | nil => simp [decodeFramePair] at hDec
  | cons len rest =>
    by_cases hLe : len ≤ rest.length
    · have hEq : some (rest.take len, rest.drop len) = some (a, b) := by
        simpa [decodeFramePair, hLe] using hDec
      have hPair : (rest.take len, rest.drop len) = (a, b) := Option.some.inj hEq
      cases hPair
      unfold UPOW.framePair UPOW.frameBytes
      simp only [List.cons_append, List.length_take_of_le hLe, List.take_append_drop]
    · have : (none : Option (List Nat × List Nat)) = some (a, b) := by
        simp [decodeFramePair, hLe] at hDec
      cases this

/-- Exact decoder for `UPOW.Pow.encodePowHeader`, rejecting wrong tags, truncated, or trailing bytes. -/
def decodePowHeader : List Nat → Option UPOW.Pow.PowHeader
  | tag :: version :: chainId :: height :: timestamp :: difficultyTarget :: nonce :: rest =>
      if tag = UPOW.Pow.powDomainTagId .preimageV1 then
        match decodeFramePair rest with
        | some (prevBlockHash, r1) =>
          match decodeFramePair r1 with
          | some (txRoot, r2) =>
            match decodeFramePair r2 with
            | some (witnessRoot, r3) =>
              match decodeFramePair r3 with
              | some (stateRoot, r4) =>
                match decodeFramePair r4 with
                | some (historyMmrRoot, r5) =>
                  match decodeFramePair r5 with
                  | some (epochSeedRef, extranonceHash) =>
                    some {
                      version := version
                      chainId := chainId
                      height := height
                      prevBlockHash := prevBlockHash
                      txRoot := txRoot
                      witnessRoot := witnessRoot
                      stateRoot := stateRoot
                      historyMmrRoot := historyMmrRoot
                      timestamp := timestamp
                      difficultyTarget := difficultyTarget
                      epochSeedRef := epochSeedRef
                      nonce := nonce
                      extranonceHash := extranonceHash
                    }
                  | none => none
                | none => none
              | none => none
            | none => none
          | none => none
        | none => none
      else
        none
  | _ => none

/-- Round-trip theorem: `decodePowHeader (encodePowHeader h) = some h`. -/
theorem decode_encode_powHeader (h : UPOW.Pow.PowHeader) :
    decodePowHeader (UPOW.Pow.encodePowHeader h) = some h := by
  cases h
  unfold UPOW.Pow.encodePowHeader UPOW.frameTagged decodePowHeader
  simp only [ite_true, decodeFramePair_framePair]

/-- Canonical re-encoding: any accepted sequence re-encodes identically. -/
theorem decodePowHeader_canonical {bs : List Nat} {h : UPOW.Pow.PowHeader}
    (hDec : decodePowHeader bs = some h) :
    UPOW.Pow.encodePowHeader h = bs := by
  match bs with
  | [] | [_] | [_, _] | [_, _, _] | [_, _, _, _] | [_, _, _, _, _] | [_, _, _, _, _, _] =>
    simp [decodePowHeader] at hDec
  | tag :: version :: chainId :: height :: timestamp :: difficultyTarget :: nonce :: rest =>
    simp only [decodePowHeader] at hDec
    split at hDec
    · rename_i hTag
      cases h1 : decodeFramePair rest with
      | none => simp [h1] at hDec
      | some p1 =>
        obtain ⟨prev, r1⟩ := p1
        cases h2 : decodeFramePair r1 with
        | none => simp [h1, h2] at hDec
        | some p2 =>
          obtain ⟨tx, r2⟩ := p2
          cases h3 : decodeFramePair r2 with
          | none => simp [h1, h2, h3] at hDec
          | some p3 =>
            obtain ⟨wit, r3⟩ := p3
            cases h4 : decodeFramePair r3 with
            | none => simp [h1, h2, h3, h4] at hDec
            | some p4 =>
              obtain ⟨st, r4⟩ := p4
              cases h5 : decodeFramePair r4 with
              | none => simp [h1, h2, h3, h4, h5] at hDec
              | some p5 =>
                obtain ⟨mmr, r5⟩ := p5
                cases h6 : decodeFramePair r5 with
                | none => simp [h1, h2, h3, h4, h5, h6] at hDec
                | some p6 =>
                  obtain ⟨ep, ex⟩ := p6
                  simp [h1, h2, h3, h4, h5, h6] at hDec
                  subst hDec
                  unfold UPOW.Pow.encodePowHeader UPOW.frameTagged
                  rw [hTag]
                  simp only [List.cons.injEq, true_and]
                  rw [decodeFramePair_canonical h6, decodeFramePair_canonical h5,
                      decodeFramePair_canonical h4, decodeFramePair_canonical h3,
                      decodeFramePair_canonical h2, decodeFramePair_canonical h1]
    · simp at hDec

/-! ## 2. Strict Non-Genesis Ancestor Bound & `d = 0` Self-Dependency Counterexample -/

/--
Whenever `height > 0` and `anchorDelay > 0`, the delayed anchor height is
**strictly less than `height`** (`anchor < height`), eliminating self-hash dependency.
-/
theorem delayedAnchorHeight_lt_height_of_pos_delay
    {height epochLen anchorDelay : Nat}
    (hPos : 0 < height) (hDelay : 0 < anchorDelay) :
    UPOW.Pow.delayedAnchorHeight height epochLen anchorDelay < height := by
  unfold UPOW.Pow.delayedAnchorHeight
  have hStart : (height / epochLen) * epochLen ≤ height := Nat.div_mul_le_self height epochLen
  by_cases hZero : (height / epochLen) * epochLen = 0
  · rw [hZero]; simp [hPos]
  · have hSub : (height / epochLen) * epochLen - anchorDelay <
        (height / epochLen) * epochLen := Nat.sub_lt (Nat.pos_of_ne_zero hZero) hDelay
    exact lt_of_lt_of_le hSub hStart

/--
**Explicit Counterexample for `d = 0`:**
At every positive epoch boundary `h = epochLen`, `delayedAnchorHeight` with `d = 0`
equals `epochLen` itself (not strictly earlier), creating a self-hash dependency risk!
-/
theorem zero_delay_anchor_self_dependency {epochLen : Nat} (hE : 0 < epochLen) :
    UPOW.Pow.delayedAnchorHeight epochLen epochLen 0 = epochLen := by
  unfold UPOW.Pow.delayedAnchorHeight
  rw [Nat.div_self hE]
  omega

/-! ## 3. Fixed-Width Integer Wire Preconditions (`u32`, `u64`) -/

def u32Bound : Nat := 2 ^ 32
def u64Bound : Nat := 2 ^ 64

def FitsU32 (x : Nat) : Prop := x < u32Bound
def FitsU64 (x : Nat) : Prop := x < u64Bound

/-- Precondition guaranteeing lossless `Nat ↔ UInt32` round-trip. -/
theorem u32_roundtrip_of_fits {x : Nat} (hx : FitsU32 x) :
    (UInt32.ofNat x).toNat = x := by
  unfold FitsU32 u32Bound at hx
  exact UInt32.toNat_ofNat_of_lt hx

/-- Precondition guaranteeing lossless `Nat ↔ UInt64` round-trip. -/
theorem u64_roundtrip_of_fits {x : Nat} (hx : FitsU64 x) :
    (UInt64.ofNat x).toNat = x := by
  unfold FitsU64 u64Bound at hx
  exact UInt64.toNat_ofNat_of_lt hx

/-! ## 4. Exact DLS Hot Lane Slot & Raw Payload Arithmetic (`W = 2048, K = 512`) -/

theorem hot_slots_max_eq : 2048 * 512 = 1048576 := by decide
theorem hot_payload_64b_eq : 2048 * 512 * 64 = 64 * 1024 * 1024 := by decide
theorem hot_payload_128b_eq : 2048 * 512 * 128 = 128 * 1024 * 1024 := by decide

/-! ## 5. Coupling `ValidHeaderPoW` Directly to `aserti3-2d` Target Derivation -/

/--
Closes the `expectedTarget` external-parameter gap by requiring the header's
`difficultyTarget` to equal the exact `UPOW.calculateAsertTarget` output.
-/
def ValidHeaderPoWWithAsert
    (mhf : UPOW.Pow.MemoryHardInterface) (rule : UPOW.Pow.ActivePowRule)
    (chainId epochLen anchorTarget targetSpacing halfLife : Nat)
    (timeDelta heightDelta : Int) (powLimit : Nat)
    (blockHashAt : Nat → List Nat) (hdr : UPOW.Pow.PowHeader) : Prop :=
  UPOW.Pow.ValidHeaderPoW mhf rule chainId
    (UPOW.calculateAsertTarget anchorTarget targetSpacing halfLife timeDelta heightDelta powLimit)
    epochLen blockHashAt hdr

/-- Any header satisfying `ValidHeaderPoWWithAsert` necessarily carries a target in `[1, powLimit]`. -/
theorem validHeaderPoWWithAsert_target_clamped
    (mhf : UPOW.Pow.MemoryHardInterface) (rule : UPOW.Pow.ActivePowRule)
    (chainId epochLen anchorTarget targetSpacing halfLife : Nat)
    (timeDelta heightDelta : Int) (powLimit : Nat) (hPow : 1 ≤ powLimit)
    (blockHashAt : Nat → List Nat) (hdr : UPOW.Pow.PowHeader)
    (hValid : ValidHeaderPoWWithAsert mhf rule chainId epochLen
      anchorTarget targetSpacing halfLife timeDelta heightDelta powLimit blockHashAt hdr) :
    1 ≤ hdr.difficultyTarget ∧ hdr.difficultyTarget ≤ powLimit := by
  have hTgtEq : hdr.difficultyTarget =
      UPOW.calculateAsertTarget anchorTarget targetSpacing halfLife timeDelta heightDelta powLimit :=
    hValid.2.2.1
  rw [hTgtEq]
  exact UPOW.Pow.pow_difficulty_target_clamped anchorTarget targetSpacing halfLife
    timeDelta heightDelta powLimit hPow

/-- Any header with a forged target differing from `aserti3-2d` is rejected. -/
theorem forged_target_rejected_with_asert
    (mhf : UPOW.Pow.MemoryHardInterface) (rule : UPOW.Pow.ActivePowRule)
    (chainId epochLen anchorTarget targetSpacing halfLife : Nat)
    (timeDelta heightDelta : Int) (powLimit : Nat)
    (blockHashAt : Nat → List Nat) (hdr : UPOW.Pow.PowHeader)
    (hNe : hdr.difficultyTarget ≠
      UPOW.calculateAsertTarget anchorTarget targetSpacing halfLife timeDelta heightDelta powLimit) :
    ¬ ValidHeaderPoWWithAsert mhf rule chainId epochLen
      anchorTarget targetSpacing halfLife timeDelta heightDelta powLimit blockHashAt hdr := by
  intro hValid
  exact hNe hValid.2.2.1

end UPOW.Phase77
