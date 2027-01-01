"""Read-only pool directory. Only a local moderator can change operator metadata."""
import json
import math
import os
from pathlib import Path
import re
import time

NETWORK = "UPOW-TESTNET-2"
GENESIS = "286b2e37a3a30637cec2e9faea2aff3d3cd098f02231151bf038a7c21eac0e67e792d6755f1b431c00329d690b8725a6"
SLUG = re.compile(r"[a-z0-9][a-z0-9-]{0,47}")
PIN = re.compile(r"[0-9a-f]{64}")
MAIL = re.compile(r"[A-Za-z0-9._+-]+@[A-Za-z0-9.-]+\.[a-zA-Z]{2,}")
FIELDS = ("workers", "miners", "window_shares", "accepted", "candidates", "hashrate")


def load_file(path, limit):
    with path.open("rb") as stream:
        data = stream.read(limit + 1)
    if len(data) > limit:
        raise ValueError("oversize")
    return json.loads(data)


def directory():
    configured = os.environ.get("UPOW_POOL_DIRECTORY")
    cfg = load_file(Path(configured), 131072) if configured else {}
    rows = [{"slug": "upow", "name": "U-PoW Pool", "pin": cfg.get("official_pin"),
             "fee_bps": 0, "trust": "official", "badges": []}]
    seen = {"upow"}
    pins = set()
    for item in cfg.get("pools", []):
        slug, name = item["slug"], item["name"]
        if (len(rows) >= 128 or not SLUG.fullmatch(slug) or slug in seen
                or not isinstance(name, str) or not name.isprintable()
                or not 1 <= len(name.strip()) <= 60 or name.strip().casefold() == "u-pow pool"
                or item.get("trust") not in ("verified", "unverified")):
            raise ValueError("invalid pool registration")
        if item.get("suspended"):
            continue
        seen.add(slug)
        rows.append({"slug": slug, "name": name.strip(), "pin": item["pin"],
                     "trust": item["trust"], "fee_bps": item["fee_bps"],
                     "badges": [b for b in ("sponsor", "supporter") if b in item.get("badges", [])]})
    for row in rows:
        pin = row["pin"]
        if pin is None and row["slug"] == "upow":
            continue
        if not PIN.fullmatch(pin) or pin in pins or type(row["fee_bps"]) is not int or not 0 <= row["fee_bps"] <= 10000:
            raise ValueError("invalid pool key or fee")
        pins.add(pin)
    return rows


def sample(row, now, detail=False):
    folder = os.environ.get("UPOW_POOL_SAMPLES")
    if not row["pin"] or not folder:
        return {"status": "unavailable"}
    try:
        data = load_file(Path(folder) / (row["slug"] + ".json"), 98304)
        if data["network"] != NETWORK or data["genesis"] != GENESIS or data["pool_id"] != row["pin"]:
            raise ValueError("unbound sample")
        at = data["observed_at"]
        if type(at) is not int or not 0 < at <= now + 5:
            raise ValueError("bad timestamp")
        if now - at > 60:
            return {"status": "stale", "observed_at": at}
        public = {key: data[key] for key in FIELDS}
        for key, value in public.items():
            if key == "hashrate":
                if value is None:
                    continue
                if type(value) not in (int, float) or not math.isfinite(value) or not 0 <= value <= 1e30:
                    raise ValueError("invalid hashrate")
            elif type(value) is not int or not 0 <= value <= 2**53 - 1:
                raise ValueError("invalid counter")
        effort = data.get("round_effort_pct")
        if effort is not None:
            if type(effort) not in (float, int) or not math.isfinite(effort) or not 0 <= effort <= 1e50:
                raise ValueError("invalid effort")
            public["round_effort_pct"] = effort
        if detail and "session_counts" in data:
            pairs = data["session_counts"]
            if (not isinstance(pairs, list) or len(pairs) != public["workers"] or len(pairs) > 2048
                    or any(not isinstance(pair, list) or len(pair) != 2
                           or any(type(v) is not int or not 0 <= v <= 2**53 - 1 for v in pair)
                           for pair in pairs)):
                raise ValueError("invalid session counts")
            public["session_counts"] = sorted(pairs, reverse=True)
        return {"status": "reported", "observed_at": at, **public}
    except (OSError, ValueError, KeyError, TypeError, OverflowError, RecursionError):
        return {"status": "unavailable"}


def response(slug=None):
    now = int(time.time())
    try:
        rows = [r for r in directory() if slug is None or r["slug"] == slug]
    except (ValueError, OSError, KeyError, TypeError, AttributeError, RecursionError):
        return 503, {"error": "directory_unavailable"}
    if not rows:
        return 404, {"error": "pool_not_found"}
    mail = os.environ.get("UPOW_POOL_CONTACT", "")
    return 200, {"schema": "upow-pools-v1", "network": NETWORK, "as_of": now,
                 "contact": mail if MAIL.fullmatch(mail) else None,
                 "pools": [{**row, **sample(row, now, detail=slug is not None)} for row in rows]}
