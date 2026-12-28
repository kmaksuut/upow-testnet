import Mathlib.Tactic
import UPOW.Ledger.HeaderAndWork

namespace UPOW.Ledger

structure CanonicalOutPoint where
  txid : Bytes48
  outputIndex : Nat
  outputIndex_lt : outputIndex < 256 ^ 4
  deriving DecidableEq, Repr

def encodeBE (n : Nat) (x : Nat) : List UInt8 :=
  (encodeLE n x).reverse

theorem encodeBE_length (n x : Nat) : (encodeBE n x).length = n := by
  simp [encodeBE, encodeLE_length]

private theorem decodeBE_append_singleton (xs : List UInt8) (y : UInt8) :
    decodeBE (xs ++ [y]) = decodeBE xs * 256 + y.toNat := by
  induction xs with
  | nil => simp [decodeBE]
  | cons h t iht =>
      simp only [List.cons_append, decodeBE, List.length_append, List.length_singleton, iht]
      have hPow : 256 ^ (t.length + 1) = 256 ^ t.length * 256 := Nat.pow_succ 256 t.length
      rw [hPow]
      ring

private theorem decodeBE_reverse (l : List UInt8) : decodeBE l.reverse = decodeLE l := by
  induction l with
  | nil => rfl
  | cons b rest ih =>
      simp only [List.reverse_cons, decodeBE_append_singleton, ih, decodeLE]
      ring

theorem decodeBE_encodeBE_aux (n x : Nat) (hx : x < 256 ^ n) :
    decodeBE (encodeBE n x) = x := by
  unfold encodeBE
  rw [decodeBE_reverse, decodeLE_encodeLE n x hx]

def encodeOutPointWire (op : CanonicalOutPoint) : List UInt8 :=
  op.txid.data ++ encodeLE 4 op.outputIndex

def decodeOutPointWire (bs : List UInt8) : Option CanonicalOutPoint :=
  if hLen : bs.length = OUTPOINT_ENCODED_LEN then
    let tid := bs.take 48
    let idxB := bs.drop 48
    let idx := decodeLE idxB
    have hTid : tid.length = 48 := by
      simp [tid, hLen, OUTPOINT_ENCODED_LEN]
    have hIdxLt : idx < 256 ^ 4 := by
      have hDropLen : idxB.length = 4 := by
        simp [idxB, hLen, OUTPOINT_ENCODED_LEN]
      have hBound : ∀ l : List UInt8, decodeLE l < 256 ^ l.length := by
        intro l
        induction l with
        | nil => simp [decodeLE]
        | cons b rest ih =>
            unfold decodeLE
            have hb : b.toNat < 256 := UInt8.toNat_lt b
            have hPow : 256 ^ (rest.length + 1) = 256 * 256 ^ rest.length := by
              rw [Nat.pow_succ, Nat.mul_comm]
            change b.toNat + 256 * decodeLE rest < 256 ^ (rest.length + 1)
            nlinarith
      simpa [idx, hDropLen] using hBound idxB
    some ⟨⟨tid, hTid⟩, idx, hIdxLt⟩
  else
    none

theorem encodeOutPointWire_length (op : CanonicalOutPoint) :
    (encodeOutPointWire op).length = OUTPOINT_ENCODED_LEN := by
  simp [encodeOutPointWire, OUTPOINT_ENCODED_LEN, op.txid.len_eq, encodeLE_length]

theorem decodeOutPointWire_encodeOutPointWire (op : CanonicalOutPoint) :
    decodeOutPointWire (encodeOutPointWire op) = some op := by
  unfold decodeOutPointWire
  have hLen : (encodeOutPointWire op).length = OUTPOINT_ENCODED_LEN := encodeOutPointWire_length op
  rw [dif_pos hLen]
  have hTake : (encodeOutPointWire op).take 48 = op.txid.data := by
    simp [encodeOutPointWire, op.txid.len_eq]
  have hDrop : (encodeOutPointWire op).drop 48 = encodeLE 4 op.outputIndex := by
    simp [encodeOutPointWire, op.txid.len_eq]
  have hIdx : decodeLE ((encodeOutPointWire op).drop 48) = op.outputIndex := by
    rw [hDrop, decodeLE_encodeLE 4 op.outputIndex op.outputIndex_lt]
  cases op with
  | mk txid outputIndex outputIndex_lt =>
      cases txid with
      | mk data len_eq =>
          simp only [Option.some.injEq]
          congr 1
          exact (Bytes48.mk.injEq ..).mpr hTake

theorem decodeOutPointWire_rejects_bad_length (bs : List UInt8)
    (hBad : bs.length ≠ OUTPOINT_ENCODED_LEN) :
    decodeOutPointWire bs = none := by
  unfold decodeOutPointWire
  exact dif_neg hBad

theorem encodeOutPointWire_injective {a b : CanonicalOutPoint}
    (hEq : encodeOutPointWire a = encodeOutPointWire b) : a = b := by
  have hDec := congrArg decodeOutPointWire hEq
  rw [decodeOutPointWire_encodeOutPointWire, decodeOutPointWire_encodeOutPointWire] at hDec
  exact Option.some.inj hDec

def toDbKey (op : CanonicalOutPoint) : List UInt8 :=
  op.txid.data ++ encodeBE 4 op.outputIndex

def fromDbKey (bs : List UInt8) : Option CanonicalOutPoint :=
  if hLen : bs.length = OUTPOINT_ENCODED_LEN then
    let tid := bs.take 48
    let idxB := bs.drop 48
    let idx := decodeBE idxB
    have hTid : tid.length = 48 := by
      simp [tid, hLen, OUTPOINT_ENCODED_LEN]
    have hIdxLt : idx < 256 ^ 4 := by
      have hDropLen : idxB.length = 4 := by
        simp [idxB, hLen, OUTPOINT_ENCODED_LEN]
      have hBound : ∀ l : List UInt8, decodeBE l < 256 ^ l.length := by
        intro l
        induction l with
        | nil => simp [decodeBE]
        | cons b rest ih =>
            unfold decodeBE
            have hb : b.toNat < 256 := UInt8.toNat_lt b
            have hPow : 256 ^ (rest.length + 1) = 256 * 256 ^ rest.length := by
              rw [Nat.pow_succ, Nat.mul_comm]
            change b.toNat * 256 ^ rest.length + decodeBE rest < 256 ^ (rest.length + 1)
            have hTop : b.toNat * 256 ^ rest.length ≤ 255 * 256 ^ rest.length :=
              Nat.mul_le_mul_right _ (by omega)
            omega
      simpa [idx, hDropLen] using hBound idxB
    some ⟨⟨tid, hTid⟩, idx, hIdxLt⟩
  else
    none

theorem toDbKey_length (op : CanonicalOutPoint) :
    (toDbKey op).length = OUTPOINT_ENCODED_LEN := by
  simp [toDbKey, OUTPOINT_ENCODED_LEN, op.txid.len_eq, encodeBE_length]

theorem fromDbKey_toDbKey (op : CanonicalOutPoint) :
    fromDbKey (toDbKey op) = some op := by
  unfold fromDbKey
  have hLen : (toDbKey op).length = OUTPOINT_ENCODED_LEN := toDbKey_length op
  rw [dif_pos hLen]
  have hTake : (toDbKey op).take 48 = op.txid.data := by
    simp [toDbKey, op.txid.len_eq]
  have hDrop : (toDbKey op).drop 48 = encodeBE 4 op.outputIndex := by
    simp [toDbKey, op.txid.len_eq]
  have hIdx : decodeBE ((toDbKey op).drop 48) = op.outputIndex := by
    rw [hDrop, decodeBE_encodeBE_aux 4 op.outputIndex op.outputIndex_lt]
  cases op with
  | mk txid outputIndex outputIndex_lt =>
      cases txid with
      | mk data len_eq =>
          simp only [Option.some.injEq]
          congr 1
          exact (Bytes48.mk.injEq ..).mpr hTake

theorem toDbKey_injective {a b : CanonicalOutPoint}
    (hEq : toDbKey a = toDbKey b) : a = b := by
  have hDec := congrArg fromDbKey hEq
  rw [fromDbKey_toDbKey, fromDbKey_toDbKey] at hDec
  exact Option.some.inj hDec

private theorem encodeBE_succ_split (k x : Nat) :
    encodeBE (k + 1) x = UInt8.ofNat ((x / 256 ^ k) % 256) :: encodeBE k (x % 256 ^ k) := by
  induction k generalizing x with
  | zero => simp [encodeBE, encodeLE]
  | succ m ihm =>
      unfold encodeBE encodeLE
      simp only [List.reverse_cons]
      have hSub := ihm (x / 256)
      unfold encodeBE at hSub
      have hDivEq : x / 256 / 256 ^ m = x / 256 ^ (m + 1) := by
        rw [Nat.div_div_eq_div_mul, Nat.pow_succ, Nat.mul_comm]
      have hModEq : (x / 256) % 256 ^ m = (x % 256 ^ (m + 1)) / 256 := by
        rw [Nat.pow_succ, Nat.mod_mul_left_div_self]
      have hLow : x % 256 = (x % 256 ^ (m + 1)) % 256 := by
        have hP : 256 ∣ 256 ^ (m + 1) := by
          rw [Nat.pow_succ]
          exact ⟨256 ^ m, by ring⟩
        exact (Nat.mod_mod_of_dvd x hP).symm
      rw [hSub, hDivEq, hModEq]
      simp only [List.cons_append]
      congr 1
      rw [hLow]

theorem encodeBE_lex_mono (n a b : Nat) (ha : a < 256 ^ n) (hb : b < 256 ^ n) (hab : a < b) :
    encodeBE n a < encodeBE n b := by
  induction n generalizing a b with
  | zero =>
      simp at ha hb
      omega
  | succ k ih =>
      have hPow : 256 ^ (k + 1) = 256 ^ k * 256 := Nat.pow_succ 256 k
      have hPos : 0 < 256 ^ k := by positivity
      have hAhi : a / 256 ^ k < 256 := Nat.div_lt_of_lt_mul (by rwa [← hPow])
      have hBhi : b / 256 ^ k < 256 := Nat.div_lt_of_lt_mul (by rwa [← hPow])
      rw [encodeBE_succ_split k a, encodeBE_succ_split k b]
      by_cases hTop : a / 256 ^ k = b / 256 ^ k
      · rw [hTop]
        have hModLt : a % 256 ^ k < b % 256 ^ k := by
          have ha_eq := Nat.div_add_mod a (256 ^ k)
          have hb_eq := Nat.div_add_mod b (256 ^ k)
          rw [hTop] at ha_eq
          omega
        exact List.cons_lt_cons_iff.mpr
          (Or.inr ⟨rfl, ih (a % 256 ^ k) (b % 256 ^ k) (Nat.mod_lt _ hPos) (Nat.mod_lt _ hPos) hModLt⟩)
      · have hDivLe : a / 256 ^ k ≤ b / 256 ^ k := Nat.div_le_div_right (Nat.le_of_lt hab)
        have hLt : a / 256 ^ k < b / 256 ^ k := Nat.lt_of_le_of_ne hDivLe hTop
        apply List.Lex.rel
        change (UInt8.ofNat ((a / 256 ^ k) % 256)).toNat < (UInt8.ofNat ((b / 256 ^ k) % 256)).toNat
        simp [UInt8.toNat_ofNat', Nat.mod_eq_of_lt hAhi, Nat.mod_eq_of_lt hBhi, hLt]

end UPOW.Ledger
