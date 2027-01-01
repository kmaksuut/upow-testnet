// smooth-6y-annual halving schedule matching crates/upow-consensus/src/next.rs.
import { TARGET_BLOCK_SECONDS } from "./constants.ts";

export const ERA_BLOCKS = 262_980n;
export const ERA_RATES_UPOW = [1000n, 700n, 500n, 350n, 240n, 160n, 100n] as const;
export const REDUCTION_HEIGHTS = ERA_RATES_UPOW.slice(1).map((_, i) => BigInt(i + 1) * ERA_BLOCKS + 1n);
export const TAIL_START_HEIGHT = 1_577_881n;
export const PRE_TAIL_GROSS_UPOW = 775_791_000n;
export const TAIL_ANNUAL_UPOW = ERA_BLOCKS * 100n; // 26,298,000 UPOW per target year

export interface HalvingEra {
  eraIndex: number;
  label: string;
  startHeight: bigint;
  endHeight: bigint | null;
  rewardUpow: bigint;
  reductionFromPrevUpow: bigint | null;
  reductionPct: number | null;
  isPermanent: boolean;
}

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

export interface HalvingScheduleState extends RewardInfo {
  eras: HalvingEra[];
  currentEraIndex: number;
  eraStartHeight: bigint;
  eraEndHeight: bigint | null;
  progress: number; // clamped [0, 1]
  reductionDeltaUpow: bigint | null;
  reductionPct: number | null;
  explanation: string;
}

export function blockRewardAtHeight(height: bigint): bigint {
  if (typeof height !== "bigint" || height < 0n) {
    throw new RangeError("Block height must be a non-negative bigint");
  }
  if (height === 0n) return 0n;
  const idx = REDUCTION_HEIGHTS.filter((s) => s <= height).length;
  return ERA_RATES_UPOW[idx];
}

export function buildHalvingEras(): HalvingEra[] {
  return ERA_RATES_UPOW.map((rate, i) => {
    const startHeight = i === 0 ? 1n : BigInt(i) * ERA_BLOCKS + 1n;
    const isPermanent = i === ERA_RATES_UPOW.length - 1;
    const endHeight = isPermanent ? null : BigInt(i + 1) * ERA_BLOCKS;
    const prev = i > 0 ? ERA_RATES_UPOW[i - 1] : null;
    const reductionFromPrevUpow = prev === null ? null : prev - rate;
    const reductionPct =
      prev === null ? null : Number((((prev - rate) * 1000n + prev / 2n) / prev)) / 10;
    return {
      eraIndex: i,
      label: isPermanent ? "Permanent" : `Step ${i + 1}`,
      startHeight,
      endHeight,
      rewardUpow: rate,
      reductionFromPrevUpow,
      reductionPct,
      isPermanent,
    };
  });
}

export function rewardInfo(height: bigint, observedAvgBlockSecs?: number | null): RewardInfo {
  if (typeof height !== "bigint" || height < 0n) {
    throw new RangeError("Block height must be a non-negative bigint");
  }
  const idx = REDUCTION_HEIGHTS.filter((s) => s <= height).length;
  const next = REDUCTION_HEIGHTS[idx] ?? null;
  const remaining = next === null ? null : next - height;
  const targetDays = remaining === null ? null : (Number(remaining) * TARGET_BLOCK_SECONDS) / 86_400;
  const obsValid =
    typeof observedAvgBlockSecs === "number" &&
    Number.isFinite(observedAvgBlockSecs) &&
    observedAvgBlockSecs > 0;
  const observedDays =
    remaining === null || !obsValid ? null : (Number(remaining) * observedAvgBlockSecs) / 86_400;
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

export function halvingScheduleState(
  height: bigint,
  observedAvgBlockSecs?: number | null
): HalvingScheduleState {
  const base = rewardInfo(height, observedAvgBlockSecs);
  const eras = buildHalvingEras();
  const idx = REDUCTION_HEIGHTS.filter((s) => s <= height).length;
  const currentEra = eras[idx];
  const eraStartHeight = currentEra.startHeight;
  const eraEndHeight = currentEra.endHeight;

  let progress = 1;
  if (eraEndHeight !== null) {
    const span = Number(eraEndHeight - eraStartHeight);
    if (span > 0) {
      const raw = Number(height - eraStartHeight) / span;
      progress = Math.max(0, Math.min(1, raw));
    } else {
      progress = 0;
    }
  }

  const nextRate = base.nextSubsidyUpow;
  const reductionDeltaUpow =
    nextRate === null || height === 0n ? null : base.currentSubsidyUpow - nextRate;
  const reductionPct =
    nextRate === null || height === 0n || base.currentSubsidyUpow === 0n
      ? null
      : Number((((base.currentSubsidyUpow - nextRate) * 1000n + base.currentSubsidyUpow / 2n) / base.currentSubsidyUpow)) / 10;

  return {
    ...base,
    eras,
    currentEraIndex: idx,
    eraStartHeight,
    eraEndHeight,
    progress,
    reductionDeltaUpow,
    reductionPct,
    explanation:
      "Issuance and reward reductions follow the smooth-6y-annual step schedule: 1,000 → 700 UPOW (−30% first reduction) → 500 → 350 → 240 → 160 → permanent 100 UPOW/block.",
  };
}

export function formatCountdown(
  remainingBlocks: bigint | null,
  avgBlockSecs = TARGET_BLOCK_SECONDS
): string {
  if (remainingBlocks === null) return "No further scheduled reductions";
  const secs = Number(remainingBlocks) * avgBlockSecs;
  if (secs < 3600) return `${Math.max(1, Math.round(secs / 60))} min`;
  if (secs < 86_400) return `${(secs / 3600).toFixed(1)} h`;
  return `${(secs / 86_400).toFixed(2)} days`;
}
