import { TARGET_BLOCK_SECONDS } from "./constants.ts";
import { blockRewardAtHeight, REDUCTION_HEIGHTS, ERA_RATES_UPOW } from "./schedule.ts";

export type HashrateUnit = "H/s" | "kH/s" | "MH/s";
export type NetworkPowerMode = "additional" | "included";

export const HASHRATE_MULTIPLIER: Record<HashrateUnit, number> = {
  "H/s": 1,
  "kH/s": 1_000,
  "MH/s": 1_000_000,
};

export interface MiningProjectionInput {
  hashrateValue: number;
  unit?: HashrateUnit;
  networkHashrateHps: number | null;
  currentHeight: bigint;
  uptimePct?: number;
  mode?: NetworkPowerMode;
  networkState?: "live" | "warming_up" | "estimating" | "no_recent_blocks" | "stale" | "unavailable";
}

export interface HorizonProjection {
  label: "24h" | "7d" | "30d";
  blocksInWindow: bigint;
  networkTotalRewardUpow: bigint;
  expectedBlocks: number;
  expectedRewardUpow: number;
  crossesHalving: boolean;
}

export type MiningProjectionResult =
  | {
      status: "ok";
      hashrateHps: number;
      effectiveHashrateHps: number;
      networkDenominatorHps: number;
      share: number;
      expectedTimeToBlockSecs: number;
      mode: NetworkPowerMode;
      uptimePct: number;
      warning: string | null;
      horizons: {
        day1: HorizonProjection;
        day7: HorizonProjection;
        day30: HorizonProjection;
      };
    }
  | {
      status: "unavailable" | "inconsistent" | "zero_power";
      reason: string;
    };

/**
 * Exact BigInt sum of block rewards over heights `[currentHeight + 1, currentHeight + count]`,
 * splitting precisely at every halving boundary (`262,980 -> 262,981`, etc.).
 */
export function sumNetworkRewardOverBlocks(
  currentHeight: bigint,
  blockCount: bigint
): { totalUpow: bigint; crossesHalving: boolean } {
  if (currentHeight < 0n || blockCount <= 0n) {
    return { totalUpow: 0n, crossesHalving: false };
  }
  const start = currentHeight + 1n;
  const end = currentHeight + blockCount;
  const startReward = blockRewardAtHeight(start);
  let cursor = start;
  let totalUpow = 0n;
  let crossesHalving = false;

  while (cursor <= end) {
    const idx = REDUCTION_HEIGHTS.filter((s) => s <= cursor).length;
    const rate = ERA_RATES_UPOW[idx];
    const nextChange = REDUCTION_HEIGHTS[idx] ?? null;
    const segEnd = nextChange !== null && nextChange - 1n < end ? nextChange - 1n : end;
    const segBlocks = segEnd - cursor + 1n;
    totalUpow += segBlocks * rate;
    if (rate !== startReward) crossesHalving = true;
    cursor = segEnd + 1n;
  }

  return { totalUpow, crossesHalving };
}

export function formatHashrateAuto(hps: number | null | undefined): string {
  if (hps === null || hps === undefined || !Number.isFinite(hps) || hps < 0) return "Unavailable";
  if (hps >= 1_000_000) return `${(hps / 1_000_000).toFixed(2)} MH/s`;
  if (hps >= 1_000) return `${(hps / 1_000).toFixed(2)} kH/s`;
  return `${hps.toFixed(2)} H/s`;
}

export function formatDurationCompact(secs: number | null | undefined): string {
  if (secs === null || secs === undefined || !Number.isFinite(secs) || secs <= 0) return "—";
  if (secs < 60) return `${Math.round(secs)} sec`;
  if (secs < 3600) return `${(secs / 60).toFixed(1)} min`;
  if (secs < 86_400) return `${(secs / 3600).toFixed(1)} hr`;
  const days = secs / 86_400;
  if (days < 365) return `${days.toFixed(days < 10 ? 2 : 1)} days`;
  return `${(days / 365.25).toFixed(2)} yr`;
}

export function projectMiningRewards(input: MiningProjectionInput): MiningProjectionResult {
  const unit = input.unit ?? "H/s";
  const mode = input.mode ?? "additional";
  const rawUptime = input.uptimePct ?? 100;
  const uptimePct = Number.isFinite(rawUptime) ? Math.max(0, Math.min(100, rawUptime)) : 100;

  if (
    input.networkState &&
    input.networkState !== "live" &&
    input.networkState !== "estimating"
  ) {
    return {
      status: "unavailable",
      reason:
        input.networkState === "stale"
          ? "Network hashrate estimate is stale. Estimates are paused until new blocks arrive."
          : input.networkState === "warming_up"
            ? "Waiting for 12 completed block intervals to estimate network hashrate."
            : "Network hashrate is currently unavailable.",
    };
  }

  if (
    input.networkHashrateHps === null ||
    !Number.isFinite(input.networkHashrateHps) ||
    input.networkHashrateHps <= 0
  ) {
    return {
      status: "unavailable",
      reason: "A positive network hashrate estimate is required before projecting rewards.",
    };
  }

  if (!Number.isFinite(input.hashrateValue) || input.hashrateValue < 0) {
    return {
      status: "inconsistent",
      reason: "Enter a non-negative hashrate value.",
    };
  }

  const hashrateHps = input.hashrateValue * HASHRATE_MULTIPLIER[unit];
  if (hashrateHps === 0 || uptimePct === 0) {
    return {
      status: "zero_power",
      reason: uptimePct === 0
        ? "Uptime is 0%, so expected rewards are zero."
        : "Enter a positive hashrate above 0 to estimate expected rewards.",
    };
  }

  const effectiveHashrateHps = hashrateHps * (uptimePct / 100);
  let networkDenominatorHps: number;
  let share: number;
  let warning: string | null = null;

  if (mode === "included") {
    if (hashrateHps > input.networkHashrateHps) {
      return {
        status: "inconsistent",
        reason:
          "Your hashrate exceeds the estimated network total. Switch to 'Add to current network' or lower your entered power.",
      };
    }
    networkDenominatorHps = input.networkHashrateHps;
    share = Math.min(1, effectiveHashrateHps / networkDenominatorHps);
    if (effectiveHashrateHps > input.networkHashrateHps * 0.5) {
      warning = "Your entered share exceeds 50% of the estimated network total.";
    }
  } else {
    networkDenominatorHps = input.networkHashrateHps + effectiveHashrateHps;
    share = effectiveHashrateHps / networkDenominatorHps;
  }

  if (!Number.isFinite(share) || share <= 0) {
    return { status: "zero_power", reason: "Effective share rounds to zero." };
  }

  const expectedTimeToBlockSecs = TARGET_BLOCK_SECONDS / share;
  const makeHorizon = (label: "24h" | "7d" | "30d", blocksInWindow: bigint): HorizonProjection => {
    const { totalUpow, crossesHalving } = sumNetworkRewardOverBlocks(
      input.currentHeight,
      blocksInWindow
    );
    const expectedBlocks = Number(blocksInWindow) * share;
    const expectedRewardUpow = Number(totalUpow) * share;
    return {
      label,
      blocksInWindow,
      networkTotalRewardUpow: totalUpow,
      expectedBlocks,
      expectedRewardUpow,
      crossesHalving,
    };
  };

  return {
    status: "ok",
    hashrateHps,
    effectiveHashrateHps,
    networkDenominatorHps,
    share,
    expectedTimeToBlockSecs,
    mode,
    uptimePct,
    warning,
    horizons: {
      day1: makeHorizon("24h", 720n),
      day7: makeHorizon("7d", 5_040n),
      day30: makeHorizon("30d", 21_600n),
    },
  };
}
