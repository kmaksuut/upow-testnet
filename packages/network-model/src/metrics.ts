import { COIN, FEE_QUANTUM_BYTES, MAX_AMOUNT_UNI, MAX_BLOCK_BYTES, POW_LIMIT_INT, TARGET_BLOCK_SECONDS } from "./constants.ts";

export type HashrateDisplayState = "live" | "estimating" | "no_recent_blocks" | "stale" | "unavailable";

export interface NormalizedHashrate {
  displayState: HashrateDisplayState;
  estimatedHps: number | null;
  observedWindowWorkPerSec: number | null;
  lastActiveSampleHps: number | null;
  lastActiveSampleWindow: string | null;
  sampleCount: number;
  windowSecs: number;
  tipAgeSecs: number | null;
  lastObservedUnix: number | null;
  actualAvgBlockSecs: number | null;
  confidence: string;
  sourceHealth: string;
  scopeNote: string;
}

export function normalizeHashrate(envelope: unknown): NormalizedHashrate {
  const root = (envelope && typeof envelope === "object" ? envelope : {}) as Record<string, unknown>;
  const m = ((root.network_hashrate ?? root.hashrate ?? root) && typeof (root.network_hashrate ?? root.hashrate ?? root) === "object"
    ? (root.network_hashrate ?? root.hashrate ?? root)
    : {}) as Record<string, unknown>;

  const rawState = String(m.display_state ?? m.state ?? "unavailable");
  const sourceHealth = String(m.source_health ?? "unavailable");
  const rawEst = m.estimated_hps !== undefined ? m.estimated_hps : m.hashrate_hps;

  let displayState: HashrateDisplayState = "unavailable";
  let estimatedHps: number | null = null;

  if (sourceHealth === "poisoned") {
    displayState = "unavailable";
    estimatedHps = null;
  } else if (rawState === "no_recent_blocks" || rawState === "stale") {
    displayState = rawState;
    estimatedHps = null;
  } else if (rawState === "live" || rawState === "estimating") {
    if (typeof rawEst === "number" && Number.isFinite(rawEst) && rawEst >= 0) {
      displayState = rawState;
      estimatedHps = rawEst;
    } else if (rawState === "estimating" && rawEst === null) {
      displayState = "estimating";
      estimatedHps = null;
    } else {
      displayState = "unavailable";
      estimatedHps = null;
    }
  }

  return {
    displayState,
    estimatedHps,
    observedWindowWorkPerSec: typeof m.observed_window_work_per_sec === "number" && Number.isFinite(m.observed_window_work_per_sec) ? m.observed_window_work_per_sec : null,
    lastActiveSampleHps: typeof m.last_active_sample_hps === "number" && Number.isFinite(m.last_active_sample_hps) ? m.last_active_sample_hps : null,
    lastActiveSampleWindow: typeof m.last_active_sample_window === "string" ? m.last_active_sample_window : null,
    sampleCount: typeof m.sample_count === "number" && Number.isFinite(m.sample_count) ? m.sample_count : 0,
    windowSecs: typeof m.window_secs === "number" && Number.isFinite(m.window_secs) ? m.window_secs : 7200,
    tipAgeSecs: typeof m.tip_age_secs === "number" && Number.isFinite(m.tip_age_secs) ? m.tip_age_secs : null,
    lastObservedUnix: typeof m.last_observed_unix === "number" && Number.isFinite(m.last_observed_unix) ? m.last_observed_unix : null,
    actualAvgBlockSecs: typeof m.actual_avg_block_secs === "number" && Number.isFinite(m.actual_avg_block_secs) ? m.actual_avg_block_secs : null,
    confidence: typeof m.confidence === "string" ? m.confidence : "none",
    sourceHealth,
    scopeNote: typeof m.scope_note === "string" ? m.scope_note : "Estimated from locally observed block arrivals; silence does not prove zero hashing.",
  };
}

export function relativeDifficultyFromTargetHex(targetHex: string): string | null {
  if (!/^[0-9a-fA-F]{64}$/.test(targetHex)) return null;
  const target = BigInt("0x" + targetHex);
  if (target <= 0n || target > POW_LIMIT_INT) return null;
  const scaled = (POW_LIMIT_INT * 10_000n) / target;
  return `${scaled / 10_000n}.${(scaled % 10_000n).toString().padStart(4, "0")}`;
}

export function minProtocolFee(framedBytes: number): bigint {
  return (BigInt(framedBytes) + FEE_QUANTUM_BYTES - 1n) / FEE_QUANTUM_BYTES;
}

export function v1FrameSize(inputs: number, outputs: number): number {
  return 3801 + 54 * inputs + 56 * outputs;
}

export function formatAtomic(atomic: string | bigint, maxFrac = 8): string {
  const s = typeof atomic === "bigint" ? atomic.toString() : String(atomic ?? "").trim();
  if (!/^-?\d+$/.test(s)) return "Unavailable";
  const neg = s.startsWith("-");
  const v = BigInt(neg ? s.slice(1) : s);
  const whole = v / COIN;
  const fracFull = (v % COIN).toString().padStart(8, "0");
  const fracTrim = fracFull.slice(0, maxFrac).replace(/0+$/, "");
  const out = fracTrim.length > 0 ? `${whole.toLocaleString("en-US")}.${fracTrim}` : whole.toLocaleString("en-US");
  return neg ? `-${out}` : out;
}

export function parseAmountLocale(raw: string, locale: "en" | "tr"): bigint {
  const t = raw.trim();
  if (!t || t.startsWith("-") || t.startsWith("+") || /[eE_\s]/.test(t)) {
    throw new Error("Invalid amount format");
  }
  const sep = locale === "tr" ? "," : ".";
  const forbidden = locale === "tr" ? "." : ",";
  if (t.includes(forbidden)) {
    throw new Error(`Ambiguous separator for ${locale.toUpperCase()} locale`);
  }
  const parts = t.split(sep);
  if (parts.length > 2) throw new Error("Too many decimal separators");
  const [wholeS, fracS] = parts;
  if (!wholeS || !/^\d+$/.test(wholeS)) throw new Error("Invalid integer digits");
  let frac = 0n;
  if (fracS !== undefined) {
    if (!fracS || fracS.length > 8 || !/^\d+$/.test(fracS)) {
      throw new Error("Up to 8 decimal places allowed");
    }
    frac = BigInt(fracS) * 10n ** BigInt(8 - fracS.length);
  }
  const total = BigInt(wholeS) * COIN + frac;
  if (total > MAX_AMOUNT_UNI) throw new Error("Amount exceeds single-transaction limit");
  return total;
}

export function formatBytes(bytes: number | null | undefined): string {
  if (bytes === null || bytes === undefined || !Number.isFinite(bytes) || bytes < 0) return "Unavailable";
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MiB`;
}

export function calcBlockUtilizationPct(bytes: number | null | undefined): string | null {
  if (bytes === null || bytes === undefined || !Number.isFinite(bytes) || bytes < 0) return null;
  return ((bytes * 100) / MAX_BLOCK_BYTES).toFixed(2);
}

export function estimateMiningYield(
  localHps: number | null,
  networkHps: number | null,
  currentSubsidyUpow: bigint
): { expectedSeconds: number; expectedDailyUpow: number } | null {
  if (
    localHps === null || networkHps === null ||
    !Number.isFinite(localHps) || !Number.isFinite(networkHps) ||
    localHps <= 0 || networkHps <= 0 || currentSubsidyUpow <= 0n
  ) {
    return null;
  }
  const expectedSeconds = (TARGET_BLOCK_SECONDS * networkHps) / localHps;
  const expectedDailyUpow = (86_400 / expectedSeconds) * Number(currentSubsidyUpow);
  return { expectedSeconds, expectedDailyUpow };
}
