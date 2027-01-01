import assert from "node:assert/strict";
import test from "node:test";
import {
  RequestSeqGuard,
  atomicDecimalToUpowInput,
  canConfirmBurnDraft,
  canRetryJournalEntry,
  isValidAtomicDecimal,
  sumAtomicStrings,
  validateAccountLabel,
  validateMultiSendRows,
} from "../lib/walletDraftState.ts";

test("RequestSeqGuard invalidates prior drafts and drops stale async responses", () => {
  const guard = new RequestSeqGuard();
  const t1 = guard.next();
  assert.equal(guard.isCurrent(t1), true);

  // User edits a field or switches account before t1 resolves -> t2 supersedes t1
  const t2 = guard.next();
  assert.equal(guard.isCurrent(t1), false);
  assert.equal(guard.isCurrent(t2), true);

  // Cancel / lock / clear invalidates even t2
  guard.invalidate();
  assert.equal(guard.isCurrent(t2), false);
});

test("validateMultiSendRows rejects partial rows with exact 1-based row messages", () => {
  const missingAmt = validateMultiSendRows([
    { addr: "ut21alice", amt: "1.5" },
    { addr: "ut21bob", amt: "" },
  ]);
  assert.equal(missingAmt.ok, false);
  if (!missingAmt.ok) {
    assert.equal(missingAmt.rowIndex, 1);
    assert.equal(missingAmt.error, "Row 2 is missing an amount.");
  }

  const missingAddr = validateMultiSendRows([
    { addr: "  ", amt: "2.0" },
    { addr: "ut21bob", amt: "1.0" },
  ]);
  assert.equal(missingAddr.ok, false);
  if (!missingAddr.ok) {
    assert.equal(missingAddr.rowIndex, 0);
    assert.equal(missingAddr.error, "Row 1 is missing a recipient address.");
  }

  const emptyAll = validateMultiSendRows([{ addr: "", amt: "" }]);
  assert.equal(emptyAll.ok, false);

  const valid = validateMultiSendRows([
    { addr: "ut21alice", amt: "3.25" },
    { addr: "", amt: "" },
    { addr: "ut21bob", amt: "1.75" },
  ]);
  assert.equal(valid.ok, true);
  if (valid.ok) {
    assert.deepEqual(valid.pairs, [
      ["ut21alice", "3.25"],
      ["ut21bob", "1.75"],
    ]);
  }
});

test("canConfirmBurnDraft blocks ineligible, watch-only, missing-draft, or missing-password burns", () => {
  assert.equal(
    canConfirmBurnDraft({
      draftId: "draft_abc",
      eligible: false,
      isWatchOnly: false,
      requiresPassphrase: false,
      passphrase: "",
      signingBusy: false,
    }),
    false
  );
  assert.equal(
    canConfirmBurnDraft({
      draftId: "draft_abc",
      eligible: true,
      isWatchOnly: true,
      requiresPassphrase: false,
      passphrase: "",
      signingBusy: false,
    }),
    false
  );
  assert.equal(
    canConfirmBurnDraft({
      draftId: "",
      eligible: true,
      isWatchOnly: false,
      requiresPassphrase: false,
      passphrase: "",
      signingBusy: false,
    }),
    false
  );
  assert.equal(
    canConfirmBurnDraft({
      draftId: "draft_abc",
      eligible: true,
      isWatchOnly: false,
      requiresPassphrase: true,
      passphrase: "",
      signingBusy: false,
    }),
    false
  );
  assert.equal(
    canConfirmBurnDraft({
      draftId: "draft_abc",
      eligible: true,
      isWatchOnly: false,
      requiresPassphrase: true,
      passphrase: "correct-horse-battery-staple",
      signingBusy: false,
    }),
    true
  );
});

test("decimal-string helpers preserve full u64 precision beyond JS MAX_SAFE_INTEGER", () => {
  const big1 = (BigInt(1) << 54n) + 123n; // 18014398509482107
  const big2 = 999_999_999n;
  assert.equal(sumAtomicStrings([big1.toString(), big2.toString()]), (big1 + big2).toString());
  assert.equal(atomicDecimalToUpowInput(big1.toString()), "180143985.09482107");
  assert.equal(isValidAtomicDecimal("unavailable"), false);
  assert.equal(isValidAtomicDecimal(null), false);
  assert.equal(isValidAtomicDecimal(big1.toString()), true);
});

test("canRetryJournalEntry enforces Retry-After deadline and exact raw_tx_hex (R09)", () => {
  assert.equal(
    canRetryJournalEntry({ state: "uncertain_broadcast", retry_after_unix: 1010, raw_tx_hex: "0102" }, 1009).allowed,
    false
  );
  assert.equal(
    canRetryJournalEntry({ state: "uncertain_broadcast", retry_after_unix: 1010, raw_tx_hex: "0102" }, 1009).waitSecs,
    1
  );
  assert.equal(
    canRetryJournalEntry({ state: "uncertain_broadcast", retry_after_unix: 1010, raw_tx_hex: "0102" }, 1010).allowed,
    true
  );
  assert.equal(
    canRetryJournalEntry({ state: "accepted", retry_after_unix: null, raw_tx_hex: "0102" }, 1010).allowed,
    false
  );
  assert.equal(
    canRetryJournalEntry({ state: "uncertain_broadcast", retry_after_unix: null, raw_tx_hex: null }, 1010).allowed,
    false
  );
});

test("validateAccountLabel enforces 1..=48 Unicode codepoints and blocks control/BiDi chars (R19)", () => {
  assert.equal(validateAccountLabel("   ").ok, false);
  assert.equal(validateAccountLabel("A").ok, true);
  assert.equal(validateAccountLabel("é".repeat(48)).ok, true);
  assert.equal(validateAccountLabel("é".repeat(49)).ok, false);
  assert.equal(validateAccountLabel("Hi\u202EWorld").ok, false);
  assert.equal(validateAccountLabel("Hi\nWorld").ok, false);
});
