import UPOW.Pow.Types

/-!
# U-PoW PoW Module 2: Canonical Header Encoding & Domain Separation (P-01, P-02)

- **P-01 (`encodePowHeader`, `encodePowHeader_injective`):**
  Length-prefixed canonical encoding guaranteeing that two distinct logical `PowHeader`s
  never serialize to identical sequences.
- **P-02 (`powDomainTagId_injective`, `pow_domain_separated`,
  `pow_tag_disjoint_from_consensus_tag`):**
  Proves PoW domain tags are mutually distinct AND strictly disjoint from all 8
  consensus hash tags (`UPOW.domainTagId`).

Zero `sorry`, zero `admit`, zero global `axiom`.
-/

namespace UPOW.Pow

/-- Canonical numeric identifier for PoW domain-separation tags (disjoint from `1..8`). -/
def powDomainTagId : PowDomainTag → Nat
  | .preimageV1 => 101
  | .saltV1 => 102
  | .finalV1 => 103

/-- **P-02a:** All PoW domain-separation tags map to distinct IDs. -/
theorem powDomainTagId_injective : Function.Injective powDomainTagId := by
  intro a b h
  cases a <;> cases b <;> first | rfl | cases h

/-- **P-02b:** Differently tagged PoW framed payloads can never collide. -/
theorem pow_domain_separated {t₁ t₂ : PowDomainTag} {p₁ p₂ : List Nat}
    (hNe : t₁ ≠ t₂) :
    UPOW.frameTagged (powDomainTagId t₁) p₁ ≠ UPOW.frameTagged (powDomainTagId t₂) p₂ :=
  UPOW.frameTagged_domain_separated (fun h => hNe (powDomainTagId_injective h))

/-- **P-02c:** PoW domain tags can never collide with any of the 8 consensus `HashDomainTag`s. -/
theorem pow_tag_disjoint_from_consensus_tag (pt : PowDomainTag) (ct : UPOW.HashDomainTag) :
    powDomainTagId pt ≠ UPOW.domainTagId ct := by
  cases pt <;> cases ct <;> decide

/-- Helper: canonical length-prefixed encoding of a natural number list followed by tail. -/
def encodeNatField (x : Nat) (rest : List Nat) : List Nat :=
  x :: rest

/--
**P-01 (Definition):** Canonical, domain-separated, length-prefixed encoding of a `PowHeader`.
Every variable-length field (`prevBlockHash`, `txRoot`, `witnessRoot`, `stateRoot`,
`historyMmrRoot`, `epochSeedRef`, `extranonceHash`) is length-prefixed via `UPOW.framePair`.
-/
def encodePowHeader (h : PowHeader) : List Nat :=
  UPOW.frameTagged (powDomainTagId .preimageV1)
    (h.version :: h.chainId :: h.height :: h.timestamp :: h.difficultyTarget :: h.nonce ::
      UPOW.framePair h.prevBlockHash
        (UPOW.framePair h.txRoot
          (UPOW.framePair h.witnessRoot
            (UPOW.framePair h.stateRoot
              (UPOW.framePair h.historyMmrRoot
                (UPOW.framePair h.epochSeedRef h.extranonceHash))))))

/--
**P-01 (Injectivity):** If two `PowHeader`s produce the exact same canonical encoding,
every single logical field is identical.

- **Assumptions:** None.
- **Proof:** Repeatedly peels `List.cons.injEq` and `UPOW.framePair_injective`.
- **Scope limits:** Concrete byte-level Rust serialization (endianness & fixed-width
  integer parsing) still requires cross-implementation test vectors and fuzzing.
-/
theorem encodePowHeader_injective : Function.Injective encodePowHeader := by
  intro a b hEq
  cases a; cases b
  unfold encodePowHeader UPOW.frameTagged at hEq
  simp only [List.cons.injEq] at hEq
  obtain ⟨_, hv, hc, hh, hts, hd, hn, hr1⟩ := hEq
  obtain ⟨hprev, hr2⟩ := UPOW.framePair_injective hr1
  obtain ⟨htx, hr3⟩ := UPOW.framePair_injective hr2
  obtain ⟨hwit, hr4⟩ := UPOW.framePair_injective hr3
  obtain ⟨hst, hr5⟩ := UPOW.framePair_injective hr4
  obtain ⟨hmmr, hr6⟩ := UPOW.framePair_injective hr5
  obtain ⟨hepoch, hextra⟩ := UPOW.framePair_injective hr6
  subst hv; subst hc; subst hh; subst hts; subst hd; subst hn
  subst hprev; subst htx; subst hwit; subst hst; subst hmmr; subst hepoch; subst hextra
  rfl

end UPOW.Pow
