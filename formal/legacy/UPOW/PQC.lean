import UPOW.SnapshotReorg

/-!
# U-PoW Phase 6: Post-Quantum Cryptography & Authorization Groups (M-18)

Standards basis (verified via NIST FIPS 204):
- Primary candidate: **NIST ML-DSA-44** (Security Category 2)
  - Public key size: **1,312 bytes**
  - Signature size: **2,420 bytes**
  - Secret key size: **2,560 bytes** (reference)
- Alternative candidate: FN-DSA-512 (planned FIPS 206) — NOT yet a finalized standard,
  so it is NOT declared as an active consensus algorithm here.

NO global `axiom`s are declared; EUF-CMA unforgeability, owner commitment injectivity,
and sighash collision resistance are modeled via explicit interfaces/hypotheses.

- M-18: PQC Authorization Coverage & Tamper Resistance
  (`sighashPayload_injective_on_committed_fields`,
   `validAuthTx_covers_every_input`,
   `authTx_tamper_invalidates_authorization`,
   `authGroup_byte_savings`)
-/

namespace UPOW

/-! ## NIST FIPS 204 (ML-DSA-44) Constants & Algorithm Versioning -/

def mlDsa44PublicKeyBytes : Nat := 1312
def mlDsa44SignatureBytes : Nat := 2420
def mlDsa44SecretKeyBytes : Nat := 2560
def mlDsa44AuthEntryBytes : Nat := mlDsa44PublicKeyBytes + mlDsa44SignatureBytes

/-- Versioned authorization algorithm identifier enabling future PQ algorithm agility. -/
inductive AuthVersion where
  | mlDsa44_v1
  | reservedFuture (tag : Nat)
  deriving DecidableEq, Repr

/-! ## Authorization Groups & Sighash Payload -/

/-- Input metadata required for complete transaction authorization coverage. -/
structure AuthorizedInput where
  outpoint : OutputId
  amount : Nat
  ownerCommitment : Nat
  authVersion : AuthVersion
  groupId : Nat
  deriving DecidableEq, Repr

/-- Output metadata bound by the signature payload. -/
structure AuthorizedOutput where
  outpoint : OutputId
  amount : Nat
  ownerCommitment : Nat
  authVersion : AuthVersion
  deriving DecidableEq, Repr

/--
One authorization group authorizing all inputs sharing `groupId` and a single
public key `pubKey`. This is NOT cross-key signature aggregation.
-/
structure AuthGroup (PubKey Sig : Type) where
  groupId : Nat
  pubKey : PubKey
  signature : Sig
  authVersion : AuthVersion
  deriving DecidableEq, Repr

/-- Transaction carrying inputs, outputs, fee, burn, chain/version tags, and auth groups. -/
structure AuthTx (PubKey Sig : Type) where
  chainId : Nat
  txVersion : Nat
  inputs : List AuthorizedInput
  outputs : List AuthorizedOutput
  fee : Nat
  burn : Nat
  groups : List (AuthGroup PubKey Sig)

/--
Complete sighash preimage covering ALL 8 required fields:
1. `chainId`
2. `txVersion`
3. all input OutPoints
4. all input amounts
5. all outputs
6. `fee`
7. `burn`
8. authorization group ID and exact member input indices
-/
structure SighashPayload where
  chainId : Nat
  txVersion : Nat
  inputOutpoints : List OutputId
  inputAmounts : List Nat
  outputs : List AuthorizedOutput
  fee : Nat
  burn : Nat
  groupId : Nat
  groupMemberIndices : List Nat
  deriving DecidableEq, Repr

/-- Extract indices of all inputs belonging to `gid`. -/
def groupIndicesFor (inputs : List AuthorizedInput) (gid : Nat) : List Nat :=
  (inputs.zipIdx.filter (fun p => p.1.groupId = gid)).map Prod.snd

/-- Construct the canonical `SighashPayload` for authorization group `gid` in `tx`. -/
def buildSighashPayload {PubKey Sig : Type} (tx : AuthTx PubKey Sig) (gid : Nat) :
    SighashPayload where
  chainId := tx.chainId
  txVersion := tx.txVersion
  inputOutpoints := tx.inputs.map AuthorizedInput.outpoint
  inputAmounts := tx.inputs.map AuthorizedInput.amount
  outputs := tx.outputs
  fee := tx.fee
  burn := tx.burn
  groupId := gid
  groupMemberIndices := groupIndicesFor tx.inputs gid

/-! ## Explicit Post-Quantum Signature Interface (NO global `axiom`) -/

/--
Explicit cryptographic assumption interface for ML-DSA-44 (or a future PQ scheme).
All security properties (collision resistance of sighash, binding of owner commitment,
and EUF-CMA unforgeability relative to an honest signing oracle history `issued`)
are explicit assumptions — NOT Lean kernel proofs of lattice hardness.
-/
structure PQSignatureSpec (PubKey Sig Digest : Type) where
  verify : PubKey → Digest → Sig → Prop
  ownerCommit : PubKey → Nat
  hashSighash : SighashPayload → Digest
  ownerCommit_inj : Function.Injective ownerCommit
  sighash_inj : Function.Injective hashSighash

/--
EUF-CMA unforgeability predicate relative to a signing oracle transcript `issued`:
no adversary produces a verifying signature for a digest that the signer never signed.
-/
def eufCmaHolds {PubKey Sig Digest : Type} (Q : PQSignatureSpec PubKey Sig Digest)
    (pk : PubKey) (issued : Digest → Prop) : Prop :=
  ∀ (d : Digest) (σ : Sig), Q.verify pk d σ → issued d

/--
Validity of authorization groups in `tx`:
- Every input is assigned to some `AuthGroup` in `tx.groups` with matching `groupId`,
  matching `ownerCommitment`, matching `authVersion`, and a valid signature over
  `buildSighashPayload tx g.groupId`.
- Every group in `tx.groups` has a unique `groupId` (`Nodup`).
-/
structure ValidAuthTx {PubKey Sig Digest : Type}
    (Q : PQSignatureSpec PubKey Sig Digest) (tx : AuthTx PubKey Sig) : Prop where
  group_ids_nodup : (tx.groups.map AuthGroup.groupId).Nodup
  groups_valid : ∀ g ∈ tx.groups,
    Q.verify g.pubKey (Q.hashSighash (buildSighashPayload tx g.groupId)) g.signature
  every_input_covered : ∀ inp ∈ tx.inputs,
    ∃ g ∈ tx.groups,
      g.groupId = inp.groupId ∧
      g.authVersion = inp.authVersion ∧
      Q.ownerCommit g.pubKey = inp.ownerCommitment

/-! ## M-18: Authorization Coverage & Tamper Resistance -/

/--
M-18a: `buildSighashPayload` commits injectively to every required transaction field.
If two transactions produce the same `SighashPayload` for a group, then `chainId`,
`txVersion`, input outpoints, input amounts, outputs, `fee`, `burn`, `groupId`, and
group membership indices are ALL identical.
-/
theorem sighashPayload_injective_on_committed_fields {PubKey Sig : Type}
    {tx₁ tx₂ : AuthTx PubKey Sig} {gid₁ gid₂ : Nat}
    (hEq : buildSighashPayload tx₁ gid₁ = buildSighashPayload tx₂ gid₂) :
    tx₁.chainId = tx₂.chainId ∧
    tx₁.txVersion = tx₂.txVersion ∧
    tx₁.inputs.map AuthorizedInput.outpoint = tx₂.inputs.map AuthorizedInput.outpoint ∧
    tx₁.inputs.map AuthorizedInput.amount = tx₂.inputs.map AuthorizedInput.amount ∧
    tx₁.outputs = tx₂.outputs ∧
    tx₁.fee = tx₂.fee ∧
    tx₁.burn = tx₂.burn ∧
    gid₁ = gid₂ ∧
    groupIndicesFor tx₁.inputs gid₁ = groupIndicesFor tx₂.inputs gid₂ := by
  simp only [buildSighashPayload, SighashPayload.mk.injEq] at hEq
  exact hEq

/--
M-18b (Complete Input Authorization Coverage): Under `ValidAuthTx`, every single
input in `tx.inputs` is covered by a valid signature from a group whose `pubKey`
matches `inp.ownerCommitment` and whose `SighashPayload` binds the entire transaction.

- **Assumptions:** `Q : PQSignatureSpec PubKey Sig Digest` and `hValid : ValidAuthTx Q tx`.
- **Proof:** Matches `every_input_covered` with `groups_valid`.
- **Scope limits:** Does not prevent key-reuse privacy leakage, side-channel attacks,
  or implementation bugs in ML-DSA signing/verification.
-/
theorem validAuthTx_covers_every_input {PubKey Sig Digest : Type}
    (Q : PQSignatureSpec PubKey Sig Digest) (tx : AuthTx PubKey Sig)
    (hValid : ValidAuthTx Q tx) (inp : AuthorizedInput) (hInp : inp ∈ tx.inputs) :
    ∃ g ∈ tx.groups,
      g.groupId = inp.groupId ∧
      g.authVersion = inp.authVersion ∧
      Q.ownerCommit g.pubKey = inp.ownerCommitment ∧
      Q.verify g.pubKey (Q.hashSighash (buildSighashPayload tx g.groupId)) g.signature := by
  obtain ⟨g, hg, hgid, hver, hown⟩ := hValid.every_input_covered inp hInp
  exact ⟨g, hg, hgid, hver, hown, hValid.groups_valid g hg⟩

/--
M-18c (Tamper Invalidates Authorization): Under `PQSignatureSpec` (collision-resistant
sighash) and EUF-CMA unforgeability, if a public key `pk` signed ONLY `buildSighashPayload tx₁ gid`,
then NO signature can validly authorize a tampered transaction `tx₂` whose
`SighashPayload` differs from `tx₁` on ANY committed field.

- **Assumptions:** `Q.sighash_inj` and `eufCmaHolds Q pk (fun d => d = Q.hashSighash (buildSighashPayload tx₁ gid))`.
- **Proof:** Contradiction via `hEuf`, `Q.sighash_inj`, and `hTampered`.
- **Scope limits:** Lattice-based EUF-CMA security of ML-DSA-44 is a computational assumption.
-/
theorem authTx_tamper_invalidates_authorization {PubKey Sig Digest : Type}
    (Q : PQSignatureSpec PubKey Sig Digest)
    (pk : PubKey) (tx₁ tx₂ : AuthTx PubKey Sig) (gid : Nat) (σ : Sig)
    (hEuf : eufCmaHolds Q pk (fun d => d = Q.hashSighash (buildSighashPayload tx₁ gid)))
    (hTampered : buildSighashPayload tx₂ gid ≠ buildSighashPayload tx₁ gid) :
    ¬ Q.verify pk (Q.hashSighash (buildSighashPayload tx₂ gid)) σ := by
  intro hVer
  have hIssued : Q.hashSighash (buildSighashPayload tx₂ gid) =
      Q.hashSighash (buildSighashPayload tx₁ gid) :=
    hEuf _ σ hVer
  exact hTampered (Q.sighash_inj hIssued)

/--
M-18d (Owner Commitment Binding): Under `Q.ownerCommit_inj`, two distinct public keys
cannot satisfy the same `ownerCommitment` of an input.
-/
theorem ownerCommitment_unique_pubkey {PubKey Sig Digest : Type}
    (Q : PQSignatureSpec PubKey Sig Digest)
    {pk₁ pk₂ : PubKey} {inp : AuthorizedInput}
    (h1 : Q.ownerCommit pk₁ = inp.ownerCommitment)
    (h2 : Q.ownerCommit pk₂ = inp.ownerCommitment) :
    pk₁ = pk₂ :=
  Q.ownerCommit_inj (h1.trans h2.symm)

/-! ## ML-DSA-44 Byte-Cost Accounting -/

/-- Authorization witness byte cost (pubkey + signature) for `k` ML-DSA-44 auth groups. -/
def mlDsa44AuthBytes (numGroups : Nat) : Nat :=
  numGroups * mlDsa44AuthEntryBytes

theorem mlDsa44_auth_entry_bytes_eq : mlDsa44AuthEntryBytes = 3732 := by
  rfl

/--
Grouping `n` inputs controlled by the same owner into `k ≤ n` authorization groups
saves exactly `(n - k) * 3,732` bytes relative to ungrouped per-input ML-DSA-44 signatures.
-/
theorem authGroup_byte_savings (n k : Nat) (hle : k ≤ n) :
    mlDsa44AuthBytes k + (n - k) * 3732 = mlDsa44AuthBytes n := by
  unfold mlDsa44AuthBytes mlDsa44AuthEntryBytes mlDsa44PublicKeyBytes mlDsa44SignatureBytes
  omega

end UPOW
