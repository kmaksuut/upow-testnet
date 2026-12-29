import { describe, expect, it } from "vitest";
import {
  COIN,
  MAX_AMOUNT_UNI,
  MESSAGES,
  PRE_TAIL_GROSS_UPOW,
  TAIL_START_HEIGHT,
  calcBlockUtilizationPct,
  estimateMiningYield,
  formatAtomic,
  minProtocolFee,
  normalizeHashrate,
  parseAmountLocale,
  relativeDifficultyFromTargetHex,
  rewardInfo,
  v1FrameSize,
} from "./index.ts";

describe("@upow/network-model", () => {
  it("matches smooth-6y-annual boundaries and gross pre-tail", () => {
    expect(PRE_TAIL_GROSS_UPOW).toBe(775_791_000n);
    expect(rewardInfo(0n).currentSubsidyUpow).toBe(0n);
    expect(rewardInfo(0n).nextReductionHeight).toBe(262_981n);
    expect(rewardInfo(262_980n).remainingBlocks).toBe(1n);
    expect(rewardInfo(262_981n).currentSubsidyUpow).toBe(700n);
    expect(rewardInfo(TAIL_START_HEIGHT).tailActive).toBe(true);
    expect(rewardInfo(TAIL_START_HEIGHT).currentSubsidyUpow).toBe(100n);
  });

  it("computes exact V1 frame size and ceiling fee", () => {
    expect(v1FrameSize(2, 2)).toBe(4021);
    expect(minProtocolFee(4021)).toBe(1n);
    expect(v1FrameSize(4, 2)).toBe(4129);
    expect(minProtocolFee(4129)).toBe(2n);
  });

  it("parses EN and TR locales strictly without float drift", () => {
    expect(parseAmountLocale("1000.00000001", "en")).toBe(1000n * COIN + 1n);
    expect(parseAmountLocale("1000,00000001", "tr")).toBe(1000n * COIN + 1n);
    expect(() => parseAmountLocale("1,000.5", "en")).toThrow();
    expect(() => parseAmountLocale("1.000,5", "tr")).toThrow();
    expect(() => parseAmountLocale("-5", "en")).toThrow();
    expect(() => parseAmountLocale("1e3", "en")).toThrow();
    expect(() => parseAmountLocale("1.000000001", "en")).toThrow();
    expect(parseAmountLocale("92233720368.54775807", "en")).toBe(MAX_AMOUNT_UNI);
    expect(formatAtomic(1000n * COIN + 1n)).toBe("1,000.00000001");
  });

  it("normalizes canonical hashrate envelopes and rejects poisoned/bad values", () => {
    expect(normalizeHashrate({ network_hashrate: { display_state: "live", estimated_hps: 94.4, source_health: "healthy" } }).estimatedHps).toBe(94.4);
    expect(normalizeHashrate({ display_state: "live", estimated_hps: 44, source_health: "poisoned" }).displayState).toBe("unavailable");
    expect(normalizeHashrate({ display_state: "live", estimated_hps: -1, source_health: "healthy" }).displayState).toBe("unavailable");
    expect(normalizeHashrate({ display_state: "no_recent_blocks", estimated_hps: 50 }).estimatedHps).toBeNull();
    expect(normalizeHashrate({}).displayState).toBe("unavailable");
  });

  it("computes relative difficulty and utilization accurately", () => {
    const powLimit = ((1n << 252n) - 1n).toString(16).padStart(64, "0");
    const half = (((1n << 252n) - 1n) >> 1n).toString(16).padStart(64, "0");
    expect(relativeDifficultyFromTargetHex(powLimit)).toBe("1.0000");
    expect(relativeDifficultyFromTargetHex(half)?.startsWith("2.000")).toBe(true);
    expect(relativeDifficultyFromTargetHex("0".repeat(64))).toBeNull();
    expect(calcBlockUtilizationPct(324 * 1024)).toBe("3.96");
    expect(estimateMiningYield(0, 100, 1000n)).toBeNull();
  });

  it("maintains EN and TR i18n key parity", () => {
    const enKeys = Object.keys(MESSAGES.en).sort();
    const trKeys = Object.keys(MESSAGES.tr).sort();
    expect(trKeys).toEqual(enKeys);
  });
});
