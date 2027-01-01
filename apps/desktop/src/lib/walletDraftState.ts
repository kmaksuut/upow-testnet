export interface MultiSendRow {
  addr: string;
  amt: string;
}

/**
 * Monotonic request sequence guard to drop stale out-of-order async responses.
 */
export class RequestSeqGuard {
  private seq = 0;

  next(): number {
    this.seq += 1;
    return this.seq;
  }

  invalidate(): number {
    this.seq += 1;
    return this.seq;
  }

  isCurrent(token: number): boolean {
    return token === this.seq;
  }
}

/**
 * Validates MultiSend rows strictly: rejects partial rows with 1-based row-specific errors
 * so a user never silently drops half-entered recipients (O05).
 */
export function validateMultiSendRows(
  rows: MultiSendRow[]
): { ok: true; pairs: Array<[string, string]> } | { ok: false; error: string; rowIndex: number } {
  if (!Array.isArray(rows) || rows.length === 0) {
    return { ok: false, error: "Add at least one recipient row.", rowIndex: 0 };
  }
  const pairs: Array<[string, string]> = [];
  for (let i = 0; i < rows.length; i += 1) {
    const addr = String(rows[i]?.addr ?? "").trim();
    const amt = String(rows[i]?.amt ?? "").trim();
    if (!addr && !amt) continue;
    if (!addr) {
      return { ok: false, error: `Row ${i + 1} is missing a recipient address.`, rowIndex: i };
    }
    if (!amt) {
      return { ok: false, error: `Row ${i + 1} is missing an amount.`, rowIndex: i };
    }
    pairs.push([addr, amt]);
  }
  if (pairs.length === 0) {
    return { ok: false, error: "Enter at least one recipient address and amount.", rowIndex: 0 };
  }
  return { ok: true, pairs };
}

/**
 * Sums decimal atomic strings strictly via BigInt so values > 2^53 - 1 never lose precision (K01).
 */
export function sumAtomicStrings(values: Array<string | null | undefined>): string {
  let total = 0n;
  for (const raw of values) {
    const s = String(raw ?? "").trim();
    if (/^\d+$/.test(s)) {
      total += BigInt(s);
    }
  }
  return total.toString();
}

/**
 * Determines whether the immutable Review & Burn modal can execute Confirm Burn.
 */
export function canConfirmBurnDraft(params: {
  draftId: string;
  eligible: boolean;
  isWatchOnly: boolean;
  requiresPassphrase: boolean;
  passphrase: string;
  signingBusy: boolean;
}): boolean {
  if (!params.draftId || !params.eligible || params.isWatchOnly || params.signingBusy) {
    return false;
  }
  if (params.requiresPassphrase && !params.passphrase) {
    return false;
  }
  return true;
}

/**
 * Guards `formatAtomic` against `null`, `undefined`, or literal `"unavailable"` strings (CLIENT01).
 */
export function isValidAtomicDecimal(value: string | null | undefined): value is string {
  if (typeof value !== "string") return false;
  return /^-?\d+$/.test(value.trim());
}

/**
 * Formats an integer atomic decimal string to 8-decimal UPOW strictly via BigInt.
 */
export function atomicDecimalToUpowInput(atomic: string | null | undefined): string {
  const s = String(atomic ?? "").trim();
  if (!/^\d+$/.test(s)) return "0.00000000";
  const n = BigInt(s);
  const whole = n / 100_000_000n;
  const frac = (n % 100_000_000n).toString().padStart(8, "0");
  return `${whole}.${frac}`;
}

/**
 * Pure R09 helper determining whether a durable journal entry can be manually retried at `nowUnix`.
 */
export function canRetryJournalEntry(
  entry: {
    state: string;
    retry_after_unix?: number | null;
    raw_tx_hex?: string | null;
  },
  nowUnix: number
): { allowed: boolean; waitSecs: number; reason: string } {
  if (entry.state !== "uncertain_broadcast" && entry.state !== "signed") {
    return { allowed: false, waitSecs: 0, reason: `Not retryable in state ${entry.state}` };
  }
  if (!entry.raw_tx_hex) {
    return { allowed: false, waitSecs: 0, reason: "Exact signed bytes unavailable" };
  }
  const until = typeof entry.retry_after_unix === "number" ? entry.retry_after_unix : 0;
  if (until > nowUnix) {
    const waitSecs = Math.ceil(until - nowUnix);
    return { allowed: false, waitSecs, reason: `Wait ${waitSecs}s (Retry-After)` };
  }
  return { allowed: true, waitSecs: 0, reason: "Ready to retry exact signed tx" };
}

/**
 * Validates desktop account label matching Rust `validate_account_label` (1..=48 Unicode codepoints,
 * no control or BiDi override/isolate chars) (R19).
 */
export function validateAccountLabel(label: string): { ok: true; value: string } | { ok: false; error: string } {
  const clean = label.trim();
  const len = Array.from(clean).length;
  if (len === 0 || len > 48) {
    return { ok: false, error: "Label must be 1–48 characters." };
  }
  if (/[\u0000-\u001F\u007F-\u009F\u200E\u200F\u202A-\u202E\u2066-\u2069]/.test(clean)) {
    return { ok: false, error: "Label cannot contain control or BiDi override characters." };
  }
  return { ok: true, value: clean };
}
