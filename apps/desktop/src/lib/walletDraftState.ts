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
