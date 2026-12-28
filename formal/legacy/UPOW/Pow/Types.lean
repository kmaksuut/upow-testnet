import UPOW.CandidateMonetary

/-!
# U-PoW PoW Module 1: Core Types (`UPOW.Pow.Types`)

Defines canonical data structures for the decoupled PoW layer:
- `PowAlgoVersion`: versioned PoW algorithm identifiers (prevents silent downgrades).
- `PowDomainTag`: domain-separation tags strictly disjoint from consensus hash tags (`1..8`).
- `PowHeader`: canonical PoW header fields (including `coinbase` extranonce hash commitment).
- `PowMHFParams`: RFC 9106-style memory-hard parameters (`memoryKiB`, `passes`, `lanes`, `outputBytes`).
- `candidateArgon2dParams`: candidate **research hypothesis** (`131072 KiB = 128 MiB`, `p = 1`).

Zero `sorry`, zero `admit`, zero global `axiom`.
-/

namespace UPOW.Pow

/-- Versioned PoW algorithm identifier. -/
structure PowAlgoVersion where
  id : Nat
  deriving DecidableEq, Repr

/-- Explicit PoW-layer domain-separation tags (numbered 101..103 to avoid `HashDomainTag` 1..8). -/
inductive PowDomainTag where
  | preimageV1 -- "UPOW-POW-PREIMAGE-v1"
  | saltV1     -- "UPOW-POW-SALT-v1"
  | finalV1    -- "UPOW-POW-FINAL-v1"
  deriving DecidableEq, Repr

/--
Canonical block-header structure bound by the PoW preimage.
`extranonceHash` commits indirectly to coinbase extraNonce changes via `txRoot`.
-/
structure PowHeader where
  version : Nat
  chainId : Nat
  height : Nat
  prevBlockHash : List Nat
  txRoot : List Nat
  witnessRoot : List Nat
  stateRoot : List Nat
  historyMmrRoot : List Nat
  timestamp : Nat
  difficultyTarget : Nat
  epochSeedRef : List Nat
  nonce : Nat
  extranonceHash : List Nat
  deriving DecidableEq, Repr

/--
RFC 9106-style Memory-Hard Function parameters.
These parameters are fixed by `PowAlgoVersion` — never freely chosen inside a header.
-/
structure PowMHFParams where
  memoryKiB : Nat
  passes : Nat
  lanes : Nat
  outputBytes : Nat
  deriving DecidableEq, Repr

/--
Candidate research hypothesis (NOT a finalized mainnet decision):
RFC 9106 Argon2d with `m = 131072 KiB (128 MiB)`, `t = 1` (open for benchmarking),
`p = 1`, `T = 32` bytes.
-/
def candidateArgon2dParams : PowMHFParams :=
  { memoryKiB := 131072
    passes := 1
    lanes := 1
    outputBytes := 32 }

end UPOW.Pow
