"""Offline scenario analysis in integer uni. Never reads or writes a chain database."""
from decimal import Decimal
from argparse import ArgumentParser

COIN = 100_000_000
ERA = 1_050_000
BLOCKS_PER_YEAR = 36525 * 86400 // (100 * 120)


def minted(blocks, interval=ERA, first=10 * COIN, tail=0):
    total = 0
    while blocks and first > tail:
        n = min(interval, blocks)
        total += n * first
        blocks -= n
        first //= 2
    return total + blocks * tail


def coins(units):
    return Decimal(units) / COIN


if __name__ == "__main__":
    ap = ArgumentParser(description=__doc__)
    ap.add_argument("--candidate", action="store_true", help="Selected uncapped schedule")
    ap.add_argument("--schedule", action="store_true", help="Compare floor scenarios using the same era length")
    ap.add_argument("--tail-uni", type=int, default=10_000_000)
    ap.add_argument("--burn-uni", type=int, default=10_000)
    ap.add_argument("--fee-uni", type=int, default=10_000)
    a = ap.parse_args()
    if min(a.tail_uni, a.burn_uni, a.fee_uni) <= 0:
        ap.error("use positive amounts in uni")
    assert minted(30 * ERA) == minted(31 * ERA) == 2_099_999_986_350_000
    assert minted(0) == 0 and minted(ERA+1) == 10*COIN*ERA + 5*COIN
    if a.candidate:
        print("height,subsidy_upow,gross_upow")
        for h in [0, 1, 525960, 525961, 1051920, 1051921, 1577880, 1577881, 2103840, 2103841, 2366820]:
            gross = minted(h, 525960, 1000*COIN, 100*COIN)
            prior = minted(max(0,h-1), 525960, 1000*COIN, 100*COIN)
            print(h, coins(gross-prior), coins(gross), sep=",")
        raise SystemExit(0)
    if a.schedule:
        for start, floor in [(10*COIN,COIN//10),(10_000*COIN,100*COIN),(10*COIN,100*COIN)]:
            print(f"Initial {coins(start)}, floor {coins(floor)}")
            print("Start height,End height,Years elapsed,Reward,Era gross,Cumulative gross")
            i = 0
            while start >> i > floor:
                reward = start >> i
                i += 1
                print((i-1)*ERA+1, i*ERA, f"{i*ERA/BLOCKS_PER_YEAR:.5f}", coins(reward),
                      coins(reward*ERA), coins(minted(i*ERA, ERA, start, floor)), sep=",")
            assert minted(i*ERA+1, ERA, start, floor) - minted(i*ERA, ERA, start, floor) == floor
            print("Floor starts at",i*ERA+1,"annual issuance",coins(floor*BLOCKS_PER_YEAR))
        raise SystemExit(0)
    print("Illustrations only, UPOW before burns")
    print("Years,Current,Compressed eras (42 initial),Floor on current schedule")
    for year in (1, 4, 8, 12, 20, 28, 30, 40, 60, 120):
        n = year * BLOCKS_PER_YEAR
        print(year, coins(minted(n)), coins(minted(n, 250_000, 42*COIN)), coins(minted(n, tail=a.tail_uni)), sep=",")
    print("Steady floor phase, constant fees per ordinary transaction")
    print("Transactions/block,Miner revenue/block,Annual burn,Annual net issuance")
    for tx in (0, 1, 10, 100, 500, 1000, 2048):
        burn = tx * a.burn_uni
        print(tx, coins(a.tail_uni + tx*a.fee_uni), coins(burn*BLOCKS_PER_YEAR),
              coins((a.tail_uni-burn)*BLOCKS_PER_YEAR), sep=",")
    print("Neutral transactions/block", Decimal(a.tail_uni)/a.burn_uni)
