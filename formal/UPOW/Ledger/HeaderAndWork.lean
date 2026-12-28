import Mathlib.Tactic

namespace UPOW.Ledger

def HEADER_ENCODED_LEN : Nat := 234

def OUTPOINT_ENCODED_LEN : Nat := 52

def POW_LIMIT : Nat := 2 ^ 252 - 1

def encodeLE (n : Nat) (x : Nat) : List UInt8 :=
  match n with
  | 0 => []
  | k + 1 => UInt8.ofNat (x % 256) :: encodeLE k (x / 256)

def decodeLE : List UInt8 → Nat
  | [] => 0
  | b :: rest => b.toNat + 256 * decodeLE rest

theorem encodeLE_length (n x : Nat) : (encodeLE n x).length = n := by
  induction n generalizing x with
  | zero => rfl
  | succ k ih =>
      simp [encodeLE, ih]

theorem decodeLE_encodeLE (n x : Nat) (hx : x < 256 ^ n) :
    decodeLE (encodeLE n x) = x := by
  induction n generalizing x with
  | zero =>
      simp at hx
      simp [encodeLE, decodeLE, hx]
  | succ k ih =>
      unfold encodeLE decodeLE
      have hMod : (UInt8.ofNat (x % 256)).toNat = x % 256 := by
        simp [UInt8.toNat_ofNat']
      have hDiv : x / 256 < 256 ^ k := by
        have hPow : 256 ^ (k + 1) = 256 * 256 ^ k := by
          rw [Nat.pow_succ, Nat.mul_comm]
        omega
      rw [hMod, ih (x / 256) hDiv]
      omega

def decodeBE : List UInt8 → Nat
  | [] => 0
  | b :: rest => b.toNat * 256 ^ rest.length + decodeBE rest

structure Bytes32 where
  data : List UInt8
  len_eq : data.length = 32
  deriving DecidableEq, Repr

structure Bytes48 where
  data : List UInt8
  len_eq : data.length = 48
  deriving DecidableEq, Repr

structure LedgerBlockHeader where
  version : Nat
  version_lt : version < 256 ^ 2
  chainId : Bytes32
  height : Nat
  height_lt : height < 256 ^ 8
  timestamp : Nat
  timestamp_lt : timestamp < 256 ^ 8
  parentId : Bytes48
  txRoot : Bytes48
  witnessRoot : Bytes48
  target : Bytes32
  nonce : Nat
  nonce_lt : nonce < 256 ^ 8
  deriving DecidableEq, Repr

def encodeHeader (h : LedgerBlockHeader) : List UInt8 :=
  encodeLE 2 h.version ++
  h.chainId.data ++
  encodeLE 8 h.height ++
  encodeLE 8 h.timestamp ++
  h.parentId.data ++
  h.txRoot.data ++
  h.witnessRoot.data ++
  h.target.data ++
  encodeLE 8 h.nonce

theorem encodeHeader_length (h : LedgerBlockHeader) :
    (encodeHeader h).length = HEADER_ENCODED_LEN := by
  simp only [encodeHeader, HEADER_ENCODED_LEN, List.length_append, encodeLE_length,
    h.chainId.len_eq, h.parentId.len_eq, h.txRoot.len_eq, h.witnessRoot.len_eq, h.target.len_eq]

private theorem append_eq_split {α : Type} {a b c d : List α}
    (hLen : a.length = c.length) (hEq : a ++ b = c ++ d) :
    a = c ∧ b = d := by
  have hTake := congrArg (List.take a.length) hEq
  rw [List.take_left, hLen, List.take_append_of_le_length (Nat.le_refl c.length), List.take_of_length_le (Nat.le_refl c.length)] at hTake
  have hDrop := congrArg (List.drop a.length) hEq
  rw [List.drop_left, hLen, List.drop_left] at hDrop
  exact ⟨hTake, hDrop⟩

theorem encodeHeader_injective : Function.Injective encodeHeader := by
  intro a b hEq
  unfold encodeHeader at hEq
  simp only [List.append_assoc] at hEq
  obtain ⟨hVer, hEq⟩ := append_eq_split (by simp [encodeLE_length]) hEq
  obtain ⟨hCid, hEq⟩ := append_eq_split (by rw [a.chainId.len_eq, b.chainId.len_eq]) hEq
  obtain ⟨hH, hEq⟩ := append_eq_split (by simp [encodeLE_length]) hEq
  obtain ⟨hTs, hEq⟩ := append_eq_split (by simp [encodeLE_length]) hEq
  obtain ⟨hPid, hEq⟩ := append_eq_split (by rw [a.parentId.len_eq, b.parentId.len_eq]) hEq
  obtain ⟨hTxr, hEq⟩ := append_eq_split (by rw [a.txRoot.len_eq, b.txRoot.len_eq]) hEq
  obtain ⟨hWr, hEq⟩ := append_eq_split (by rw [a.witnessRoot.len_eq, b.witnessRoot.len_eq]) hEq
  obtain ⟨hTgt, hNonce⟩ := append_eq_split (by rw [a.target.len_eq, b.target.len_eq]) hEq
  have hVerEq : a.version = b.version := by
    have := congrArg decodeLE hVer
    rw [decodeLE_encodeLE 2 a.version a.version_lt, decodeLE_encodeLE 2 b.version b.version_lt] at this
    exact this
  have hHEq : a.height = b.height := by
    have := congrArg decodeLE hH
    rw [decodeLE_encodeLE 8 a.height a.height_lt, decodeLE_encodeLE 8 b.height b.height_lt] at this
    exact this
  have hTsEq : a.timestamp = b.timestamp := by
    have := congrArg decodeLE hTs
    rw [decodeLE_encodeLE 8 a.timestamp a.timestamp_lt, decodeLE_encodeLE 8 b.timestamp b.timestamp_lt] at this
    exact this
  have hNonceEq : a.nonce = b.nonce := by
    have := congrArg decodeLE hNonce
    rw [decodeLE_encodeLE 8 a.nonce a.nonce_lt, decodeLE_encodeLE 8 b.nonce b.nonce_lt] at this
    exact this
  cases a with | mk av _ ac ah _ ats _ ap atx aw atg an _ =>
  cases b with | mk bv _ bc bh _ bts _ bp btx bw btg bn _ =>
  cases ac; cases bc; cases ap; cases bp; cases atx; cases btx; cases aw; cases bw; cases atg; cases btg
  simp_all

structure LedgerOutPointEnc where
  txid : Bytes48
  outputIndex : Nat
  outputIndex_lt : outputIndex < 256 ^ 4
  deriving DecidableEq, Repr

def encodeOutPoint (op : LedgerOutPointEnc) : List UInt8 :=
  op.txid.data ++ encodeLE 4 op.outputIndex

theorem encodeOutPoint_length (op : LedgerOutPointEnc) :
    (encodeOutPoint op).length = OUTPOINT_ENCODED_LEN := by
  simp [encodeOutPoint, OUTPOINT_ENCODED_LEN, op.txid.len_eq, encodeLE_length]

theorem encodeOutPoint_injective : Function.Injective encodeOutPoint := by
  intro a b hEq
  unfold encodeOutPoint at hEq
  obtain ⟨hTxid, hIdx⟩ := append_eq_split (by rw [a.txid.len_eq, b.txid.len_eq]) hEq
  have hIdxEq : a.outputIndex = b.outputIndex := by
    have := congrArg decodeLE hIdx
    rw [decodeLE_encodeLE 4 a.outputIndex a.outputIndex_lt,
        decodeLE_encodeLE 4 b.outputIndex b.outputIndex_lt] at this
    exact this
  cases a with | mk atx ai _ =>
  cases b with | mk btx bi _ =>
  cases atx; cases btx
  simp_all

def blockWork (target : Nat) : Option Nat :=
  if target = 0 then
    none
  else
    some ((2 ^ 256) / (target + 1))

theorem blockWork_zero : blockWork 0 = none := by
  simp [blockWork]

theorem blockWork_pow_limit : blockWork POW_LIMIT = some 16 := by
  unfold blockWork POW_LIMIT
  norm_num

theorem blockWork_positive {target : Nat} (hPos : 0 < target) (hLe : target ≤ POW_LIMIT) :
    ∃ w, blockWork target = some w ∧ 16 ≤ w := by
  refine ⟨(2 ^ 256) / (target + 1), ?_, ?_⟩
  · simp [blockWork, Nat.ne_of_gt hPos]
  · have hDenom : target + 1 ≤ 2 ^ 252 := by
      unfold POW_LIMIT at hLe
      omega
    have hDiv : (2 ^ 256) / (2 ^ 252) ≤ (2 ^ 256) / (target + 1) :=
      Nat.div_le_div_left hDenom (by norm_num)
    have h16 : (2 ^ 256) / (2 ^ 252) = 16 := by norm_num
    omega

theorem blockWork_antitone {t₁ t₂ w₁ w₂ : Nat}
    (hLe : t₁ ≤ t₂)
    (hw₁ : blockWork t₁ = some w₁)
    (hw₂ : blockWork t₂ = some w₂) :
    w₂ ≤ w₁ := by
  unfold blockWork at hw₁ hw₂
  split at hw₁
  · cases hw₁
  · rename_i ht₁
    split at hw₂
    · cases hw₂
    · injection hw₁ with h₁
      injection hw₂ with h₂
      subst h₁; subst h₂
      exact Nat.div_le_div_left (Nat.add_le_add_right hLe 1) (by omega)

theorem cumWork_strictly_increases {cumWork target w : Nat}
    (hPos : 0 < target) (hLe : target ≤ POW_LIMIT)
    (hw : blockWork target = some w) :
    cumWork < cumWork + w := by
  obtain ⟨w', hw', h16⟩ := blockWork_positive hPos hLe
  rw [hw] at hw'
  injection hw' with hEq
  subst hEq
  omega

end UPOW.Ledger
