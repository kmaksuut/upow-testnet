import { describe, expect, it } from "vitest";
import {
  ERA_RATES_UPOW,
  blockRewardAtHeight,
  buildHalvingEras,
  formatCountdown,
  halvingScheduleState,
} from "./schedule.ts";

describe("smooth-6y-annual reward schedule boundaries (R16)", () => {
  it("matches zero genesis subsidy and every era boundary on both sides", () => {
    const cases: Array<[bigint, bigint]> = [
      [0n, 0n],
      [1n, 1000n],
      [262_980n, 1000n],
      [262_981n, 700n],
      [525_960n, 700n],
      [525_961n, 500n],
      [788_940n, 500n],
      [788_941n, 350n],
      [1_051_920n, 350n],
      [1_051_921n, 240n],
      [1_314_900n, 240n],
      [1_314_901n, 160n],
      [1_577_880n, 160n],
      [1_577_881n, 100n],
      [2_000_000n, 100n],
    ];
    for (const [height, expected] of cases) {
      expect(blockRewardAtHeight(height), `height=${height}`).toBe(expected);
    }
    expect([...ERA_RATES_UPOW]).toEqual([1000n, 700n, 500n, 350n, 240n, 160n, 100n]);
  });

  it("matches docs/economics-spec.json 1-decimal half-up reductionPct values", () => {
    const eras = buildHalvingEras();
    expect(eras.map((e) => e.reductionPct)).toEqual([
      null,
      30.0,
      28.6,
      30.0,
      31.4,
      33.3,
      37.5,
    ]);
    expect(halvingScheduleState(1n).reductionPct).toBe(30.0);
    expect(halvingScheduleState(262_981n).reductionPct).toBe(28.6);
    expect(halvingScheduleState(525_961n).reductionPct).toBe(30.0);
    expect(halvingScheduleState(788_941n).reductionPct).toBe(31.4);
    expect(halvingScheduleState(1_051_921n).reductionPct).toBe(33.3);
    expect(halvingScheduleState(1_314_901n).reductionPct).toBe(37.5);
  });

  it("reports permanent tail cleanly with no fabricated countdown", () => {
    const tail = halvingScheduleState(1_577_881n);
    expect(tail.tailActive).toBe(true);
    expect(tail.nextReductionHeight).toBeNull();
    expect(tail.remainingBlocks).toBeNull();
    expect(tail.reductionPct).toBeNull();
    expect(formatCountdown(null)).toBe("No further scheduled reductions");
  });
});
