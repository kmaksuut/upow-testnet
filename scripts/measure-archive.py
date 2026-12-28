"""Read-only analysis of active, canonical block bytes. Requires Python 3.14+."""
from compression import zstd
from pathlib import Path
import sqlite3
import argparse
import json

parser = argparse.ArgumentParser()
parser.add_argument("db", type=Path)
args = parser.parse_args()
with sqlite3.connect(args.db.resolve().as_uri() + "?mode=ro", uri=True) as db:
    db.execute("BEGIN")
    height, tip = db.execute("SELECT active_height, active_tip_id FROM meta").fetchone()
    sizes = {"raw": 0, "zstd1": 0, "group128": 0, "window512": 0}
    batch = []
    count = 0
    for h, raw in db.execute("SELECT a.height,b.raw_block FROM active_chain a LEFT JOIN blocks b USING(block_id) ORDER BY a.height"):
        if h != count or not raw:
            raise ValueError("Complete archive required")
        count += 1
        encoded = zstd.compress(raw, level=1)
        if zstd.decompress(encoded) != raw:
            raise ValueError("round trip failed")
        sizes["raw"] += len(raw)
        sizes["zstd1"] += len(encoded)
        if h > height - 512:
            sizes["window512"] += len(raw)
        batch.append(raw)
        if len(batch) == 128 or sum(map(len,batch)) >= 16*1024**2 or h == height:
            data = b"".join(batch)
            encoded = zstd.compress(data, level=1)
            if zstd.decompress(encoded) != data:
                raise ValueError("batch round trip failed")
            sizes["group128"] += len(encoded)
            batch.clear()
    if count != height + 1:
        raise ValueError("incomplete chain")
    print(json.dumps(dict(height=height, tip=tip.hex(), blocks=count, bytes=sizes,
        db_file=args.db.stat().st_size), indent=2))
