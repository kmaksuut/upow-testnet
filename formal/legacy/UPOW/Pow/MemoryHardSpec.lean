import UPOW.Pow.EpochSeed

/-!
# U-PoW PoW Module 4: Pure Memory-Hard Function Interface & Parameter Bounds (P-04, P-05)

- **P-04 (`MemoryHardInterface`):** Pure, deterministic function interface for any
  standard MHF (e.g., RFC 9106 Argon2d/Argon2id). Does **NOT** prove cryptographic
  TMTO hardness or ASIC deterrence (labeled externally in `SecurityAssumptions.lean`).
- **P-05 (`ValidMHFParams`, `candidateArgon2dParams_valid`):** Structural RFC 9106
  parameter validity checks (`m ≥ 8 * p`, `t ≥ 1`, `p ≥ 1`, `T ≥ 32`).

Zero `sorry`, zero `admit`, zero global `axiom`.
-/

namespace UPOW.Pow

/--
**P-04 (Interface):** Pure mathematical interface of a memory-hard function.
Because `eval` is a pure Lean function, determinism (`same inputs → same output`)
holds unconditionally. Cryptographic TMTO hardness is a separate external assumption.
-/
structure MemoryHardInterface where
  eval : PowMHFParams → List Nat → List Nat → List Nat
  output_len : ∀ (params : PowMHFParams) (msg salt : List Nat),
    (eval params msg salt).length = params.outputBytes

/-- Determinism of `MemoryHardInterface.eval` across any two nodes. -/
theorem mhf_eval_deterministic (M : MemoryHardInterface)
    (p₁ p₂ : PowMHFParams) (m₁ m₂ s₁ s₂ : List Nat)
    (hp : p₁ = p₂) (hm : m₁ = m₂) (hs : s₁ = s₂) :
    M.eval p₁ m₁ s₁ = M.eval p₂ m₂ s₂ := by
  subst hp; subst hm; subst hs; rfl

/--
**P-05 (Definition):** RFC 9106 structural parameter validity bounds:
- `1 ≤ lanes`
- `1 ≤ passes`
- `8 * lanes ≤ memoryKiB` (RFC 9106 minimum: 8 KiB per lane)
- `32 ≤ outputBytes` (at least 256-bit MHF output)
-/
def ValidMHFParams (p : PowMHFParams) : Prop :=
  1 ≤ p.lanes ∧
  1 ≤ p.passes ∧
  8 * p.lanes ≤ p.memoryKiB ∧
  32 ≤ p.outputBytes

/-- **P-05 (Candidate Validity):** `candidateArgon2dParams` (`128 MiB`, `p=1`) satisfies RFC 9106 bounds. -/
theorem candidateArgon2dParams_valid : ValidMHFParams candidateArgon2dParams := by
  unfold ValidMHFParams candidateArgon2dParams
  norm_num

/-- Exact memory conversion: `131072 KiB = 128 MiB = 134,217,728 bytes`. -/
theorem candidateArgon2dParams_bytes_eq :
    candidateArgon2dParams.memoryKiB * 1024 = 128 * 1024 * 1024 := by
  unfold candidateArgon2dParams
  decide

end UPOW.Pow
