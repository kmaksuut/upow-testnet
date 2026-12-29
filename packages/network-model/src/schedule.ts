// smooth-6y-annual emission schedule matching crates/upow-consensus/src/next.rs.
import { TARGET_BLOCK_SECONDS } from "./constants.ts";

export const ERA_BLOCKS = 262_980n;
export const ERA_RATES_UPOW = [1000n, 700n, 500n, 350n, 240n, 160n, 100n] as const;
export const REDUCTION_HEIGHTS = ERA_RATES_UPOW.slice(1).map((_, i) => BigInt(i + 1) * ERA_BLOCKS + 1n);
export const TAIL_START_HEIGHT = 1_577_881n;
export const PRE_TAIL_GROSS_UPOW = 775_791_000n;
export const TAIL_ANNUAL_UPOW = ERA_BLOCKS * 100n; // 26,298,000 UPOW/target year

export interface RewardInfo {
  height: bigint;
  currentSubsidyUpow: bigint;
  nextReductionHeight: bigint | null;
  remainingBlocks: bigint | null;
  nextSubsidyUpow: bigint | null;
  tailActive: boolean;
  targetDaysRemaining: number | null;
  observedDaysRemaining: number | null;
}

export function rewardInfo(height: bigint, observedAvgBlockSecs?: number | null): RewardInfo {
  if (typeof height !== "bigint" || height < 0n) {
    throw new RangeError("Block height must be a non-negative bigint");
  }
  const idx = REDUCTION_HEIGHTS.filter((s) => s <= height).length;
  const next = REDUCTION_HEIGHTS[idx] ?? null;
  const remaining = next === null ? null : next - height;
  const targetDays = remaining === null ? null : (Number(remaining) * TARGET_BLOCK_SECONDS) / 86_400;
  const obsValid = typeof observedAvgBlockSecs === "number" && Number.isFinite(observedAvgBlockSecs) && observedAvgBlockSecs > 0;
  const observedDays = remaining === null || !obsValid ? null : (Number(remaining) * observedAvgBlockSecs) / 86_400;
  return {
    height,
    currentSubsidyUpow: height === 0n ? 0n : ERA_RATES_UPOW[idx],
    nextReductionHeight: next,
    remainingBlocks: remaining,
    nextSubsidyUpow: ERA_RATES_UPOW[idx + 1] ?? null,
    tailActive: next === null,
    targetDaysRemaining: targetDays,
    observedDaysRemaining: observedDays,
  };
}

export function formatCountdown(remainingBlocks: bigint | null, avgBlockSecs = TARGET_BLOCK_SECONDS): string {
  if (remainingBlocks === null) return "Tail emission active · No further reduction scheduled";
  const secs = Number(remainingBlocks) * avgBlockSecs;
  if (secs < 3600) return `${Math.max(1, Math.round(secs / 60))} min`;
  if (secs < 86_400) return `${(secs / 3600).toFixed(1)} h`;
  return `${(secs / 86_400).toFixed(2)} days`;
}
