import { describe, expect, it } from "vitest";
import {
  COIN,
  MAX_AMOUNT_UNI,
  MESSAGES,
  PRE_TAIL_GROSS_UPOW,
  TAIL_START_HEIGHT,
  blockRewardAtHeight,
  calcBlockUtilizationPct,
  computeShortWindowHashrate,
  estimateMiningYield,
  formatAtomic,
  halvingScheduleState,
  minProtocolFee,
  normalizeHashrate,
  parseAmountLocale,
  projectMiningRewards,
  reconcileBalanceEvents,
  relativeDifficultyFromTargetHex,
  rewardInfo,
  sumNetworkRewardOverBlocks,
  t,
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
    expect(blockRewardAtHeight(262_980n)).toBe(1000n);
    expect(blockRewardAtHeight(262_981n)).toBe(700n);
  });

  it("computes halving schedule progress clamped to [0, 1] and 30% first reduction", () => {
    const first = halvingScheduleState(1n);
    expect(first.progress).toBe(0);
    expect(first.reductionDeltaUpow).toBe(300n);
    expect(first.reductionPct).toBe(30);
    expect(first.explanation).toContain("1,000 → 700 UPOW");
    expect(first.explanation).toContain("30%");

    const zero = halvingScheduleState(0n);
    expect(zero.progress).toBe(0);

    const endEra1 = halvingScheduleState(262_980n);
    expect(endEra1.progress).toBe(1);

    const tail = halvingScheduleState(TAIL_START_HEIGHT);
    expect(tail.tailActive).toBe(true);
    expect(tail.progress).toBe(1);
    expect(tail.eras).toHaveLength(7);
  });

  it("computes exact V1 frame size and ceiling fee", () => {
    expect(v1FrameSize(2, 2)).toBe(4021);
    expect(minProtocolFee(4021)).toBe(1n);
    expect(v1FrameSize(4, 2)).toBe(4129);
    expect(minProtocolFee(4129)).toBe(2n);
  });

  it("parses amounts strictly without float drift", () => {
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

  it("computes 12-interval near-live network hashrate safely", () => {
    const baseTs = 1_798_510_000;
    const samples = Array.from({ length: 13 }, (_, i) => ({
      height: 100 + i,
      timestamp: baseTs + i * 120,
      cumWork: BigInt(10_000 + i * 12_000),
    }));
    const live = computeShortWindowHashrate(samples, baseTs + 12 * 120 + 15);
    expect(live.displayState).toBe("live");
    expect(live.intervalCount).toBe(12);
    expect(live.elapsedSeconds).toBe(1440);
    expect(live.estimatedHps).toBeCloseTo(100, 6);

    const short = computeShortWindowHashrate(samples.slice(0, 5), baseTs + 4 * 120);
    expect(short.displayState).toBe("warming_up");
    expect(short.estimatedHps).toBeNull();

    const stale = computeShortWindowHashrate(samples, baseTs + 12 * 120 + 605);
    expect(stale.displayState).toBe("stale");
    expect(stale.estimatedHps).toBeNull();

    const badWork = [...samples];
    badWork[12] = { ...badWork[12], cumWork: badWork[11].cumWork - 1n };
    expect(computeShortWindowHashrate(badWork, baseTs + 12 * 120 + 5).displayState).toBe("unavailable");
  });

  it("projects mining rewards accurately across halving boundaries", () => {
    // 262,620 + 720 blocks = 263,340: 360 blocks at 1000 + 360 blocks at 700 = 612,000 UPOW
    const boundary = sumNetworkRewardOverBlocks(262_620n, 720n);
    expect(boundary.totalUpow).toBe(612_000n);
    expect(boundary.crossesHalving).toBe(true);

    const projAdd = projectMiningRewards({
      hashrateValue: 50,
      unit: "H/s",
      networkHashrateHps: 100,
      currentHeight: 262_620n,
      uptimePct: 100,
      mode: "additional",
      networkState: "live",
    });
    expect(projAdd.status).toBe("ok");
    if (projAdd.status === "ok") {
      expect(projAdd.share).toBeCloseTo(50 / 150, 8);
      expect(projAdd.horizons.day1.expectedRewardUpow).toBeCloseTo(612_000 / 3, 2);
      expect(projAdd.horizons.day1.crossesHalving).toBe(true);
    }

    const projInc = projectMiningRewards({
      hashrateValue: 50,
      unit: "H/s",
      networkHashrateHps: 100,
      currentHeight: 100n,
      uptimePct: 50,
      mode: "included",
      networkState: "live",
    });
    expect(projInc.status).toBe("ok");
    if (projInc.status === "ok") {
      expect(projInc.share).toBeCloseTo(0.25, 8);
      expect(projInc.expectedTimeToBlockSecs).toBeCloseTo(480, 6);
    }

    expect(
      projectMiningRewards({
        hashrateValue: 150,
        networkHashrateHps: 100,
        currentHeight: 100n,
        mode: "included",
      }).status
    ).toBe("inconsistent");

    expect(
      projectMiningRewards({
        hashrateValue: 50,
        networkHashrateHps: 100,
        currentHeight: 100n,
        networkState: "stale",
      }).status
    ).toBe("unavailable");

    expect(
      projectMiningRewards({
        hashrateValue: 50,
        networkHashrateHps: 100,
        currentHeight: 100n,
        uptimePct: 0,
      }).status
    ).toBe("zero_power");
  });

  it("reconciles exact Section 4.8 balance history fixture", () => {
    const res = reconcileBalanceEvents([
      {
        txid: "a",
        height: 1,
        timestampUnix: 1000,
        kind: "incoming",
        receivedAtomic: 100n * COIN,
        sentAtomic: 0n,
        miningRewardAtomic: 0n,
        feeAtomic: 0n,
        burnAtomic: 0n,
        confirmed: true,
      },
      {
        txid: "b",
        height: 2,
        timestampUnix: 1120,
        kind: "reward",
        receivedAtomic: 0n,
        sentAtomic: 0n,
        miningRewardAtomic: 25n * COIN,
        feeAtomic: 0n,
        burnAtomic: 0n,
        confirmed: true,
      },
      {
        txid: "c",
        height: 3,
        timestampUnix: 1240,
        kind: "outgoing",
        receivedAtomic: 0n,
        sentAtomic: 10n * COIN,
        miningRewardAtomic: 0n,
        feeAtomic: COIN / 100n,
        burnAtomic: 0n,
        confirmed: true,
      },
      {
        txid: "d",
        height: 4,
        timestampUnix: 1360,
        kind: "outgoing",
        receivedAtomic: 5n * COIN,
        sentAtomic: 5n * COIN,
        miningRewardAtomic: 0n,
        feeAtomic: 0n,
        burnAtomic: 0n,
        confirmed: true,
        isChangeOnly: true,
      },
    ]);
    expect(res.totalInAtomic).toBe(125n * COIN);
    expect(res.totalOutAtomic).toBe(10n * COIN + COIN / 100n);
    expect(res.netChangeAtomic).toBe(114n * COIN + 99n * (COIN / 100n));
    expect(res.miningRewardsAtomic).toBe(25n * COIN);
    expect(res.feesPaidAtomic).toBe(COIN / 100n);
    expect(res.eventCount).toBe(3);
  });

  it("normalizes canonical hashrate envelopes and rejects poisoned/bad values", () => {
    expect(
      normalizeHashrate({ network_hashrate: { display_state: "live", estimated_hps: 94.4, source_health: "healthy" } }).estimatedHps
    ).toBe(94.4);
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

  it("verifies H-1, H, and H+1 transitions around 262,981 and 1,577,881", () => {
    expect(blockRewardAtHeight(262_980n)).toBe(1000n);
    expect(blockRewardAtHeight(262_981n)).toBe(700n);
    expect(blockRewardAtHeight(262_982n)).toBe(700n);
    expect(rewardInfo(262_980n).nextSubsidyUpow).toBe(700n);
    expect(rewardInfo(262_981n).nextReductionHeight).toBe(525_961n);
    expect(rewardInfo(262_981n).nextSubsidyUpow).toBe(500n);

    expect(blockRewardAtHeight(525_960n)).toBe(700n);
    expect(blockRewardAtHeight(525_961n)).toBe(500n);
    expect(blockRewardAtHeight(788_940n)).toBe(500n);
    expect(blockRewardAtHeight(788_941n)).toBe(350n);
    expect(blockRewardAtHeight(1_051_920n)).toBe(350n);
    expect(blockRewardAtHeight(1_051_921n)).toBe(240n);
    expect(blockRewardAtHeight(1_314_900n)).toBe(240n);
    expect(blockRewardAtHeight(1_314_901n)).toBe(160n);

    expect(blockRewardAtHeight(1_577_880n)).toBe(160n);
    expect(rewardInfo(1_577_880n).remainingBlocks).toBe(1n);
    expect(rewardInfo(1_577_880n).tailActive).toBe(false);
    expect(blockRewardAtHeight(1_577_881n)).toBe(100n);
    expect(rewardInfo(1_577_881n).tailActive).toBe(true);
    expect(rewardInfo(1_577_881n).nextReductionHeight).toBeNull();
    expect(blockRewardAtHeight(1_577_882n)).toBe(100n);
    expect(rewardInfo(1_577_882n).tailActive).toBe(true);
  });

  it("uses English-only Reward Schedule terminology", () => {
    expect(MESSAGES.halving).toBe("Reward Schedule");
    expect(MESSAGES.halvingSchedule).toBe("Reward Schedule");
    expect(t("blockHeight")).toBe("Block Height");
    expect(MESSAGES.halvingExplanation).toContain("smooth-6y-annual");
    expect(MESSAGES.halvingExplanation).toContain("−30%");
  });
});
