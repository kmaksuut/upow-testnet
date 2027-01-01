"""Seeded sensitivity model. No clients, PoW, networking or spendable credits."""
import json
from collections import Counter, deque
from math import sqrt
from random import Random
from statistics import mean, median, stdev

SEED = 109
REWARD = 100_000_000_001


def allocate(weights):
    total = sum(weights.values())
    if not total:
        return {-1: REWARD}  # Explicit bootstrap operator.
    out = {i: REWARD * w // total for i, w in weights.items()}
    order = sorted(weights, key=lambda i: (-(REWARD * weights[i] % total), i))
    for i in order[:REWARD - sum(out.values())]:
        out[i] += 1
    assert sum(out.values()) == REWARD
    return out


def run(seed, count, profile, budget, fast=False):
    rng = Random(seed)
    rates = [(.5, 1, 50, 1000)[i % 4] for i in range(count)]
    if fast:
        rates = [1000] * count
    # One distinct owner per worker, one coordinator. No overflow sent to the pool.
    active = rates[:256]
    window = deque()
    payouts, accepted, expected, weights = Counter(), Counter(), Counter(), Counter()
    total = missed = rejected = boot = samples = 0
    t = previous = 0
    gaps = []
    for step in range(45):
        factor = 100 if 15 <= step < 18 else 1
        if step in (20, 21):  # Idle with no mining.
            t += 120
            continue
        events = []
        for i, base in enumerate(active):
            if step % 6 == 2 and i % 3 == 1:
                continue
            rate = base * factor
            work = max(16, round(rate * profile))
            expected[i] += 120 * rate / work
            at = rng.expovariate(rate / work)
            while at < 120:
                events.append((at, i, work))
                at += rng.expovariate(rate / work)
        # Independent exponential block clock for the *model*, not a consensus simulator.
        at = rng.expovariate(1 / 120)
        while at < 120:
            events.append((at, -1, 0))
            at += rng.expovariate(1 / 120)
        for at, i, work in sorted(events):
            if i == -1:
                split = allocate(weights)
                boot += int(-1 in split)
                payouts.update(split)
                samples += len(split)
                if split.get(0, 0):
                    if previous:
                        gaps.append(t + at - previous)
                    previous = t + at
                continue
            if step == 31 or rng.random() < .02:
                rejected += 1
                continue
            accepted[i] += 1
            window.append((i, work))
            weights[i] += work
            total += work
            while total > budget or len(window) > 2160:
                k, w = window.popleft()
                cut = w if len(window) >= 2160 else min(w, total - budget)
                if w > cut:
                    window.appendleft((k, w - cut))
                weights[k] -= cut
                total -= cut
                if not weights[k]:
                    del weights[k]
            assert total <= budget and len(window) <= 2160
        t += 120
    blocks, remainder = divmod(sum(payouts.values()), REWARD)
    assert not remainder and blocks
    missed = len(set(accepted) - {k for k, amount in payouts.items() if amount})
    return [sum(accepted.values()), sum(expected.values()), rejected, boot, samples / blocks,
            100 * payouts[0] / (blocks * REWARD), missed, median(gaps) if gaps else None]


def interval(xs):
    xs = [x for x in xs if x is not None]
    if len(xs) < 2:
        return None
    return [round(mean(xs), 6), round(1.96 * stdev(xs) / sqrt(len(xs)), 6), len(xs)]


if __name__ == "__main__":
    for n in (4, 20, 256, 257, 1000):
        for spacing in (30, 45):
            for limit in (34560, 120000000):
                runs = [run(SEED + i, n, spacing, limit, n == 1000) for i in range(20)]
                stats = dict(zip(["accepted", "expected_before_loss", "lost", "bootstrap",
                                  "outputs_per_block", "owner0_payout_percent", "no_output",
                                  "owner0_median_gap_s"], map(interval, zip(*runs))))
                print(json.dumps(dict(workers=n, refused=max(0, n - 256), seconds=spacing,
                                      budget=limit, **stats)))
