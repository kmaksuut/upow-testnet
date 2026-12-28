import UPOW.DifficultyAdjustment
import UPOW.ProtocolSecurity

/-!
# U-PoW Phase 7.6: Hash Suite Abstraction, Domain Separation & Digest Overhead

Formalizes the structural distinction between:
- hash digest length (`32` vs `48` bytes),
- NIST classical collision/preimage security strength,
- **BLAKE3's 128-bit security target** (explicitly preventing the fallacy that
  extending XOF output length beyond 32 bytes raises security to 384 bits),
- 8 distinct consensus domain separation tags (`UPOW-TXID-v1`, ..., `UPOW-SNAPSHOT-v1`),
- strict separation between `ConsensusHashSuite` and `PoWHashSuite`,
- exact 48-byte vs 32-byte Merkle path and forest root byte overhead.

NO global `axiom`s are declared; cryptographic collision resistance is NOT claimed
to be proven by Lean.
-/

namespace UPOW

/-! ## 1. Candidate Hash Algorithms & NIST / BLAKE3 Security Targets -/

inductive HashAlgorithm where
  | sha256
  | sha384
  | sha3_384
  | shake256_384
  | blake3_256
  | blake3_xof (outBytes : Nat)
  deriving DecidableEq, Repr

/-- Output digest size in bytes. -/
def HashAlgorithm.digestBytes : HashAlgorithm → Nat
  | .sha256 => 32
  | .sha384 => 48
  | .sha3_384 => 48
  | .shake256_384 => 48
  | .blake3_256 => 32
  | .blake3_xof n => n

/-- Classical collision-resistance security target (bits) per official specs. -/
def HashAlgorithm.classicalCollisionBits : HashAlgorithm → Nat
  | .sha256 => 128
  | .sha384 => 192
  | .sha3_384 => 192
  | .shake256_384 => 192
  | .blake3_256 => 128
  | .blake3_xof n => min 128 (n * 4)

/-- Classical preimage-resistance security target (bits) per official specs. -/
def HashAlgorithm.classicalPreimageBits : HashAlgorithm → Nat
  | .sha256 => 256
  | .sha384 => 384
  | .sha3_384 => 384
  | .shake256_384 => 256
  | .blake3_256 => 256
  | .blake3_xof n => min 256 (n * 8)

/--
**BLAKE3 XOF Caveat Theorem:**
Extending BLAKE3's XOF output to ANY length `n` (e.g., 48 or 64 bytes) does NOT raise
its stated classical collision security target above `128` bits.
-/
theorem blake3_xof_does_not_exceed_128_bit_target (n : Nat) :
    (HashAlgorithm.blake3_xof n).classicalCollisionBits ≤ 128 := by
  unfold HashAlgorithm.classicalCollisionBits
  exact Nat.min_le_left _ _

/-- NIST 384-bit standards (`sha384`, `sha3_384`) carry 192-bit classical collision strength. -/
theorem nist_384_classical_collision_192 :
    HashAlgorithm.sha384.classicalCollisionBits = 192 ∧
    HashAlgorithm.sha3_384.classicalCollisionBits = 192 :=
  ⟨rfl, rfl⟩

/-! ## 2. Eight Consensus Domain-Separation Tags -/

/-- Exact domain-separation tags required by Phase 7.6. -/
inductive HashDomainTag where
  | txidV1      -- "UPOW-TXID-v1"
  | blockV1     -- "UPOW-BLOCK-v1"
  | leafV1      -- "UPOW-LEAF-v1"
  | nodeV1      -- "UPOW-NODE-v1"
  | stateV1     -- "UPOW-STATE-v1"
  | coldV1      -- "UPOW-COLD-v1"
  | mmrV1       -- "UPOW-MMR-v1"
  | snapshotV1  -- "UPOW-SNAPSHOT-v1"
  deriving DecidableEq, Repr

/-- Canonical numeric tag identifier for length-prefixed framing (`ProtocolSecurity.frameTagged`). -/
def domainTagId : HashDomainTag → Nat
  | .txidV1 => 1
  | .blockV1 => 2
  | .leafV1 => 3
  | .nodeV1 => 4
  | .stateV1 => 5
  | .coldV1 => 6
  | .mmrV1 => 7
  | .snapshotV1 => 8

/-- Every domain tag maps to a strictly distinct canonical identifier. -/
theorem domainTagId_injective : Function.Injective domainTagId := by
  intro a b h
  cases a <;> cases b <;> first | rfl | cases h

/-- Two differently tagged framed payloads can never collide. -/
theorem hash_domain_tags_separated {t₁ t₂ : HashDomainTag} {p₁ p₂ : List Nat}
    (hNe : t₁ ≠ t₂) :
    frameTagged (domainTagId t₁) p₁ ≠ frameTagged (domainTagId t₂) p₂ :=
  frameTagged_domain_separated (fun h => hNe (domainTagId_injective h))

/-! ## 3. Separation of Consensus Hash Suite vs PoW Hash Suite -/

/-- Abstract interface for consensus commitments (separate from PoW function). -/
structure ConsensusHashSuite (Digest : Type) where
  alg : HashAlgorithm
  hashWithTag : HashDomainTag → List Nat → Digest
  collisionResistant : Function.Injective (fun p : HashDomainTag × List Nat =>
    hashWithTag p.1 p.2)

/-- Abstract interface for memory-hard PoW final digest (decoupled from consensus hash). -/
structure PoWHashSuite (Digest : Type) where
  scratchpadBytes : Nat
  finalHashAlg : HashAlgorithm
  evalFinal : List Nat → Digest

/-! ## 4. Exact 48-Byte vs 32-Byte Storage / Proof Overhead -/

/-- A single Merkle path of `depth` siblings uses exactly `16 * depth` extra bytes at 48B vs 32B. -/
theorem merkle_path_48_vs_32_diff (depth : Nat) :
    depth * 48 = depth * 32 + depth * 16 := by
  omega

/-- A Cold forest with `numRoots` active roots uses exactly `16 * numRoots` extra bytes at 48B vs 32B. -/
theorem forest_roots_48_vs_32_diff (numRoots : Nat) :
    numRoots * 48 = numRoots * 32 + numRoots * 16 := by
  omega

/-- Worst-case unshared batch of `spends` Cold paths of `depth` costs `spends * depth * 16` extra bytes. -/
theorem unshared_batch_48_vs_32_diff (spends depth : Nat) :
    spends * depth * 48 = spends * depth * 32 + spends * depth * 16 := by
  omega

end UPOW
