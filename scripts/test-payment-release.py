"""Offline release checks. No user data, wallet, node or network access."""
import argparse
import re
import subprocess
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("cli", type=Path)
parser.add_argument("--lean", type=Path, help="Built Lean companion checkout")
args = parser.parse_args()
cli = args.cli.resolve(strict=True)


def run(*args, fail=False):
    res = subprocess.run([str(cli), *map(str, args)], capture_output=True,
                         text=True, timeout=30)
    if res.returncode != (1 if fail else 0):
        raise RuntimeError((args, res.returncode, res.stderr))
    return res.stdout.strip()


def require(value, context):
    if not value:
        raise ValueError(context)


era = 525_960
cases = {0, 1, 2**32, 2**63, 2**64-1}
for i in range(1, 6):
    cases.update([i*era-1, i*era, i*era+1])
vectors = {}
if args.lean:
    source = Path(__file__).with_name("PaymentVectors.lean").resolve()
    rows = subprocess.check_output(["lake","env","lean","--run",str(source),*map(str, sorted(cases))],
                                   cwd=args.lean, text=True, timeout=120)
    for line in rows.splitlines():
        if line.startswith("payment-vector,"):
            _,n,reward,issued = line.split(",")
            vectors[int(n)] = (int(reward),int(issued))
    require(set(vectors)==cases, "missing Lean vectors")
    print(f"Read {len(vectors)} vectors from Lean")

for height in sorted(cases):
    rate = 0 if height == 0 else [1000,500,250,125,100][min(4,(height-1)//era)]
    gross = sum(min(era,max(0,height-i*era))*r for i,r in enumerate([1000,500,250,125]))
    gross += max(0,height-4*era)*100
    if args.lean:
        require(vectors[height] == (rate*10**8,gross*10**8), ("Lean mismatch",height))
    actual = run("payments","issuance",height)
    require(actual == f"candidate only: height={height} subsidy_uni={rate*10**8} gross_uni={gross*10**8}", height)

a,b = "01"*48, "02"*48
policy = run("payments","inspect","multisig",2,a,b)
require(policy == run("payments","inspect","multisig",2,b,a), "canonical order")
require(re.fullmatch("offline_owner_commitment=[0-9a-f]{96}",policy),"commitment")
run("payments","inspect","multisig",1,a,a,fail=True)
run("payments","inspect","htlc",60,"03"*32,a,b)
run("payments","inspect","relative",0,a,fail=True)
run("payments","demo",600001,fail=True)
run("payments","demo",0,fail=True)
for amount in (1,300000,300001,450000,600000):
    out=run("payments","demo",amount)
    first=min(300000,amount)
    require(f"Route A-B-D {first} uni, A-C-D {amount-first} uni" in out,amount)
    require(f"{2 if first==amount else 4} revoked states swept" in out,amount)
workers=run("miner","workers")
m=re.fullmatch(r"auto_workers=(\d+) miner_scratch_mib=(\d+) node_scratch_mib=128",workers)
require(m and 1<=int(m[1])<=16 and int(m[2])==128*int(m[1]),workers)
print(f"PASS | {len(cases)} heights | policy inspection | 5 payment sizes | capacity guards | {workers}")
