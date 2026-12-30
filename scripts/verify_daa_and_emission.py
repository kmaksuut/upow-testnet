#!/usr/bin/env python3
"""Verify U-PoW 1.0.2 DAA-03-6H and 6-Year Smooth Annual Step-Down emission schedule.

Matches `crates/upow-consensus/src/difficulty.rs` BIT-FOR-BIT:
- Excludes genesis from `mined_recent` (`height == 1` sets `elapsed = 0, mtp = t1`).
- `expected_next_target_daa03(next_height, parent_clock)`:
  - `next_height <= 2` -> `DAA_BASE_TARGET`.
  - `k = next_height - 2`, `age = k - min(k // 2, 5)`.
  - `delta = elapsed - 120 * age`.
  - `exp = trunc_toward_zero((delta * 65536) / half_life)`.
  - `s = floor_div(exp, 65536)`, `f = exp - 65536 * s` (`0..=65535`).
  - `poly = C1*f + C2*f^2 + C3*f^3 + 2^47`, `factor = 65536 + (poly >> 48)`.
  - Shift & clamp to `[1, POW_LIMIT]`.
"""
from __future__ import annotations

import argparse
import csv
import json
import statistics
from pathlib import Path

TARGET_SPACING = 120
HALF_LIFE_SECS = 21_600       # 6h
MAX_MTP_STEP_SECS = 10_800    # 3h
INITIAL_EXPECTED_TRIALS = 960 # 8 H/s * 120s
POW_LIMIT = (1 << 252) - 1
DAA_BASE_TARGET = (1 << 256) // INITIAL_EXPECTED_TRIALS - 1
COIN = 100_000_000
MAX_AMOUNT_I64 = (1 << 63) - 1

RADIX = 65_536
C1 = 195_766_423_245_049
C2 = 971_821_376
C3 = 5_127

ERA = 262_980
REWARDS_UPOW = [1000, 700, 500, 350, 240, 160]
TAIL_UPOW = 100
TAIL_START = ERA * len(REWARDS_UPOW) + 1  # 1,577,881


def trunc_div(a: int, b: int) -> int:
    assert b > 0
    if a >= 0:
        return a // b
    return -((-a) // b)


def daa03_reference_age(next_height: int) -> int:
    if next_height <= 2:
        return 0
    k = next_height - 2
    return k - min(k // 2, 5)


def upper_median(xs: list[int]) -> int:
    s = sorted(xs)
    return s[len(s) // 2]


def asert_target_from_delta(base_target: int, delta: int, half_life: int, pow_limit: int) -> int:
    exp = trunc_div(delta * RADIX, half_life)
    s = exp // RADIX  # Python // is floor division = Rust div_euclid for RADIX > 0
    f = exp - RADIX * s
    assert 0 <= f < RADIX
    poly = C1 * f + C2 * f * f + C3 * f * f * f + (1 << 47)
    factor = RADIX + (poly >> 48)
    if s < -512:
        return 1
    if s >= 256:
        return pow_limit
    base = base_target * factor
    if s >= 0:
        shifted = base << s
        if shifted >= (1 << 512):
            return pow_limit
        raw = shifted >> 16
    else:
        raw = base >> (16 + (-s))
    return max(1, min(pow_limit, raw))


def generate_daa_vectors() -> list[dict]:
    genesis_ts = 1_798_502_400
    # Startup idle (72,368s gap before height 1), steady 120s blocks,
    # 30-day jump capped at 10,800s, 1s burst (negative delta), and recovery.
    offsets = [72_368] + [120] * 12 + [30 * 86_400, 1, 1, 1, 1, 1, 3600, 120, 60]
    ts = genesis_ts
    mined_recent: list[int] = []
    elapsed = 0
    mtp = 0
    vectors: list[dict] = []
    for h, dt in enumerate(offsets, start=1):
        ts += dt
        mined_recent.append(ts)
        if len(mined_recent) > 11:
            mined_recent = mined_recent[-11:]
        new_mtp = upper_median(mined_recent)
        if h == 1:
            step = 0
            elapsed = 0
            mtp = new_mtp
        else:
            step = min(max(0, new_mtp - mtp), MAX_MTP_STEP_SECS)
            elapsed += step
            mtp = new_mtp
        next_h = h + 1
        if next_h <= 2:
            next_tgt = min(DAA_BASE_TARGET, POW_LIMIT)
            age = 0
            delta = 0
        else:
            age = daa03_reference_age(next_h)
            delta = elapsed - TARGET_SPACING * age
            next_tgt = asert_target_from_delta(DAA_BASE_TARGET, delta, HALF_LIFE_SECS, POW_LIMIT)
        vectors.append({
            "height": h,
            "timestamp": ts,
            "dt": dt,
            "mtp": mtp,
            "step": step,
            "elapsed": elapsed,
            "next_height": next_h,
            "next_age": age,
            "next_delta": delta,
            "next_target_hex": f"{next_tgt:064x}",
        })
    return vectors


def subsidy_upow(height: int) -> int:
    if height <= 0:
        return 0
    if height >= TAIL_START:
        return TAIL_UPOW
    return REWARDS_UPOW[(height - 1) // ERA]


def cumulative_issued_upow(height: int) -> int:
    if height <= 0:
        return 0
    total = 0
    rem = height
    for r in REWARDS_UPOW:
        take = min(rem, ERA)
        total += take * r
        rem -= take
        if rem == 0:
            return total
    return total + rem * TAIL_UPOW


def replay_101_headers(csv_path: Path) -> dict | None:
    if not csv_path.exists():
        return None
    with csv_path.open("r", encoding="utf-8", newline="") as f:
        rows = list(csv.DictReader(f))
    if len(rows) < 2:
        return None
    ts_list = [int(r.get("time") or r["timestamp"]) for r in rows]
    gaps = [ts_list[i] - ts_list[i - 1] for i in range(1, len(ts_list))]
    return {
        "headers": len(rows),
        "genesis_to_h1_gap_secs": ts_list[1] - ts_list[0],
        "one_second_increments": sum(1 for g in gaps if g == 1),
        "median_gap_secs": statistics.median(gaps),
        "p95_gap_secs": sorted(gaps)[int(0.95 * (len(gaps) - 1))],
        "max_gap_secs": max(gaps),
    }


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--dump-vectors", help="Write DAA-03-6H JSON vectors to path")
    ap.add_argument("--headers-csv", help="Optional local headers.csv path for historical replay")
    args = ap.parse_args()

    assert DAA_BASE_TARGET == int("0044444444444444444444444444444444444444444444444444444444444443", 16)
    assert sum(r * ERA for r in REWARDS_UPOW) == 775_791_000
    assert TAIL_START == 1_577_881
    assert subsidy_upow(0) == 0
    for i, r in enumerate(REWARDS_UPOW):
        assert subsidy_upow(i * ERA + 1) == r
        assert subsidy_upow((i + 1) * ERA) == r
    assert subsidy_upow(TAIL_START - 1) == REWARDS_UPOW[-1]
    assert subsidy_upow(TAIL_START) == TAIL_UPOW
    # Explicit negative-delta sanity check (trunc_toward_zero vs floor)
    assert trunc_div(-1, 21600) == 0
    t_neg = asert_target_from_delta(DAA_BASE_TARGET, -3600, HALF_LIFE_SECS, POW_LIMIT)
    assert t_neg < DAA_BASE_TARGET

    vectors = generate_daa_vectors()
    if args.dump_vectors:
        Path(args.dump_vectors).write_text(json.dumps(vectors, indent=2), encoding="utf-8")
    print(f"=== DAA-03-6H bit-exact vectors ({len(vectors)} entries) ===")
    for v in (vectors[0], vectors[1], vectors[12], vectors[13], vectors[18], vectors[-1]):
        print(
            f"  h={v['height']:2d} step={v['step']:5d} elapsed={v['elapsed']:5d} "
            f"next_h={v['next_height']:2d} age={v['next_age']:2d} delta={v['next_delta']:6d} "
            f"target={v['next_target_hex']}"
        )
    print(f"  neg_delta_3600={t_neg:064x}")
    import os
    csv_arg = args.headers_csv or os.environ.get("UPOW_HEADERS_CSV")
    replay = replay_101_headers(Path(csv_arg)) if csv_arg else None
    if replay:
        print("=== Header Replay ===", json.dumps(replay))
    spec_path = Path(__file__).resolve().parents[1] / "docs" / "economics-spec.json"
    if spec_path.exists():
        spec = json.loads(spec_path.read_text(encoding="utf-8"))
        assert spec["schema"] == "upow-economics-spec-v1"
        assert spec["network"] == "UPOW-TESTNET-2"
        assert spec["target_block_spacing_secs"] == TARGET_SPACING
        assert spec["era_blocks"] == ERA
        assert spec["coin_atomic_units"] == COIN
        assert spec["daa"]["half_life_secs"] == HALF_LIFE_SECS
        assert spec["daa"]["max_mtp_step_secs"] == MAX_MTP_STEP_SECS
        assert spec["daa"]["initial_expected_attempts"] == INITIAL_EXPECTED_TRIALS
        eras = {e["era"]: e for e in spec["eras"]}
        assert eras[0]["subsidy_upow"] == 0
        for idx, reward_upow in enumerate(REWARDS_UPOW, start=1):
            assert eras[idx]["subsidy_upow"] == reward_upow
            assert eras[idx]["start_height"] == (idx - 1) * ERA + 1
            assert eras[idx]["end_height"] == idx * ERA
        assert eras[7]["subsidy_upow"] == TAIL_UPOW
        assert eras[7]["start_height"] == TAIL_START
        assert eras[7]["end_height"] is None
        assert eras[6]["cumulative_gross_end_upow"] == 775_791_000
        print("ECONOMICS_SPEC_MATCH=OK")
    print("VERIFY_DAA_AND_EMISSION_OK")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
