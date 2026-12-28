import UPOW.Pow.MemoryHardSpec

/-!
# U-PoW PoW Module 5: Canonical Digest-to-Integer Decoding & Target Check (P-06)

Fixes the single canonical big-endian unsigned integer interpretation of PoW digests
(`bytesToNatBE`) and the deterministic comparison `digest ≤ target`.

Zero `sorry`, zero `admit`, zero global `axiom`.
-/

namespace UPOW.Pow

/-- Canonical big-endian unsigned byte-list decoding (`byte[0]` is most significant). -/
def bytesToNatBE : List Nat → Nat
  | [] => 0
  | b :: rest => b * 256 ^ rest.length + bytesToNatBE rest

/-- Canonical PoW target comparison (`Integer(D) ≤ Target_h`). -/
def digestMeetsTarget (digestValue target : Nat) : Prop :=
  digestValue ≤ target

/-- Target comparison is decidable (computable across all platforms). -/
instance (digestValue target : Nat) : Decidable (digestMeetsTarget digestValue target) :=
  inferInstanceAs (Decidable (digestValue ≤ target))

/-- **P-06a:** Identical digest bytes and target always produce identical comparison results. -/
theorem target_comparison_deterministic (d₁ d₂ : List Nat) (t₁ t₂ : Nat)
    (hd : d₁ = d₂) (ht : t₁ = t₂) :
    digestMeetsTarget (bytesToNatBE d₁) t₁ ↔ digestMeetsTarget (bytesToNatBE d₂) t₂ := by
  subst hd; subst ht; rfl

/-- **P-06b:** A zero target rejects every strictly positive digest. -/
theorem zero_target_rejects_pos_digest (d : Nat) (hPos : 0 < d) :
    ¬ digestMeetsTarget d 0 := by
  unfold digestMeetsTarget
  omega

/-- **P-06c:** Lowering target (increasing difficulty) only narrows the set of accepted digests. -/
theorem stricter_target_monotone {d t₁ t₂ : Nat}
    (hStricter : t₁ ≤ t₂) (hMeets : digestMeetsTarget d t₁) :
    digestMeetsTarget d t₂ :=
  le_trans hMeets hStricter

end UPOW.Pow
