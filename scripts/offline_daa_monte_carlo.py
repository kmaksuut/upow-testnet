#!/usr/bin/env python3
"""Offline seeded Monte Carlo simulation of DAA-03-6H (research only — never alters consensus)."""

import json
import math
import os
import random
import statistics
import sys
from pathlib import Path

POW_LIMIT = (1 << 252) - 1
BASE_TARGET = POW_LIMIT // 960
HALF_LIFE = 21600
MAX_STEP = 10800
SPACING = 120
RADIX = 65536
C1 = 195766423245049
C2 = 971821376
C3 = 5127


def ref_age(next_h: int) -> int:
    if next_h <= 2:
        return 0
    k = next_h - 2
    return k - min(k // 2, 5)


def asert_target(delta: int) -> int:
    exp = int(delta * RADIX / HALF_LIFE)
    s = exp // RADIX
    f = exp - RADIX * s
    poly = C1 * f + C2 * f * f + C3 * f * f * f + (1 << 47)
    factor = RADIX + (poly >> 48)
    raw = (BASE_TARGET * factor) << s if s >= 0 else (BASE_TARGET * factor) >> (-s)
    raw >>= 16
    return max(1, min(POW_LIMIT, raw))


def simulate(name: str, seed: int, steps: int, hashrate_fn, inject_gap=None) -> dict:
    rng = random.Random(seed)
    ts = 1_800_000_000
    recent = []
    elapsed = 0
    mtp = 0
    intervals = []
    for h in range(1, steps + 1):
        target = BASE_TARGET if h <= 2 else asert_target(elapsed - SPACING * ref_age(h))
        expected_hashes = (1 << 256) / (target + 1)
        hps = max(0.1, hashrate_fn(h))
        mean_dt = expected_hashes / hps
        dt = max(1, int(rng.expovariate(1.0 / mean_dt)))
        if inject_gap and h == inject_gap[0]:
            dt += inject_gap[1]
        ts += dt
        intervals.append(dt)
        recent.append(ts)
        if len(recent) > 11:
            recent.pop(0)
        new_mtp = sorted(recent)[len(recent) // 2]
        if h == 1:
            mtp = new_mtp
        else:
            step = min(MAX_STEP, max(0, new_mtp - mtp))
            elapsed += step
            mtp = new_mtp
    tail = intervals[steps // 2:]
    s_tail = sorted(tail)
    p95 = s_tail[int(len(s_tail) * 0.95)]
    return {
        "scenario": name,
        "blocks": steps,
        "overall_mean_s": round(statistics.mean(intervals), 2),
        "tail_mean_s": round(statistics.mean(tail), 2),
        "tail_median_s": round(statistics.median(tail), 2),
        "tail_p95_s": p95,
        "max_interval_s": max(intervals),
        "final_elapsed_vs_ideal_s": elapsed - SPACING * ref_age(steps + 1),
    }


def main():
    results = [
        simulate("steady_8hps", 101, 600, lambda h: 8.0),
        simulate("weak_phones_2hps", 102, 400, lambda h: 2.0),
        simulate("strong_cpu_80hps", 103, 600, lambda h: 80.0),
        simulate("shock_plus_10x", 104, 600, lambda h: 8.0 if h < 200 else 80.0),
        simulate("shock_minus_10x", 105, 600, lambda h: 80.0 if h < 200 else 8.0),
        simulate("shock_plus_100x", 106, 600, lambda h: 8.0 if h < 200 else 800.0),
        simulate("idle_gap_12h", 107, 600, lambda h: 8.0, inject_gap=(300, 43200)),
        simulate("idle_gap_24h", 108, 600, lambda h: 8.0, inject_gap=(300, 86400)),
        simulate("idle_gap_72h", 109, 600, lambda h: 8.0, inject_gap=(300, 259200)),
        simulate("churn_oscillating", 110, 600, lambda h: 8.0 * (4.0 if (h // 30) % 2 == 0 else 0.5)),
    ]
    out = {
        "schema": "upow-daa-monte-carlo-v1",
        "disclaimer": "Offline simulation research only. Parameters unchanged on UPOW-TESTNET-2.",
        "scenarios": results,
    }
    if len(sys.argv) > 1:
        Path(sys.argv[1]).write_text(json.dumps(out, indent=2), encoding="utf-8")
    print(json.dumps(out, indent=2))


if __name__ == "__main__":
    main()
