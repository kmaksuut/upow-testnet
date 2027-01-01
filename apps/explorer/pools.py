"""Read-only pool directory. Only a local moderator can change operator metadata."""
import json
import math
import os
from pathlib import Path
import re
import time
import threading
import unicodedata
from collections import OrderedDict, deque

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


# Keep only observed aggregates, never names or per-worker data, in process memory.
_recent = OrderedDict()
_guard = threading.Lock()


def validate_review(review, now, official=False):
    if not isinstance(review, dict):
        return False
    approved = review.get("approved_by", [])
    expiry = review.get("expires_at")
    if (not isinstance(approved, list) or not all(isinstance(v, str) and SLUG.fullmatch(v) for v in approved)
            or len(set(approved)) < (2 if official else 1)
            or type(expiry) is not int or expiry <= now
            or not SLUG.fullmatch(review.get("evidence", ""))):
        return False
    return review.get("state") == "reviewed"


def directory():
    configured = os.environ.get("UPOW_POOL_DIRECTORY")
    cfg = load_file(Path(configured), 131072) if configured else {}
    now = int(time.time())
    official = cfg.get("official_pin")
    if official and not validate_review(cfg.get("official_review"), now, True):
        raise ValueError("official pin requires two active approvals")
    rows = [{"slug":"upow", "name":"U-PoW Pool", "pin":official, "fee_bps":0,
             "trust":"official", "badges":[], "method":"Direct PPLNS", "minimum_atomic":"0",
             "profiles":["Mini", "Standard"]}]
    seen = {"upow"}
    names = {"upowpool", "upow", "officialupowpool"}
    pins = {official} if official else set()
    if official is not None and (not PIN.fullmatch(official) or official == "0"*64):
        raise ValueError("invalid official identity")
    items = cfg.get("pools", [])
    if not isinstance(items, list) or len(items) > 127:
        raise ValueError("excess directory size")
    for item in items:
        slug, name, pin = item["slug"], item["name"].strip(), item["pin"]
        key = "".join(c for c in unicodedata.normalize("NFKC", name).casefold() if c.isalnum())
        trust, badges = item["trust"], item.get("badges", [])
        fee = item["fee_bps"]
        if (not SLUG.fullmatch(slug) or slug in seen or not name.isprintable()
                or not 1 <= len(name) <= 60 or not key or key in names
                or not key.isascii() or "official" in key or "verified" in key
                or trust not in ("verified","unverified") or not isinstance(badges,list)
                or any(b not in ("sponsor","supporter") for b in badges)
                or not PIN.fullmatch(pin) or pin == "0"*64 or pin in pins
                or type(fee) is not int or not 0 <= fee <= 10000):
            raise ValueError("invalid pool registration")
        seen.add(slug)
        names.add(key)
        pins.add(pin)
        review = item.get("review", {})
        if item.get("suspended") or review.get("state", "listed") in ("pending","suspended","revoked"):
            continue
        if review.get("state", "listed") not in ("listed","reviewed"):
            raise ValueError("unknown moderation state")
        if trust == "verified" and not validate_review(review, now):
            trust = "unverified"
        profiles = item.get("profiles", [])
        minimum = item.get("minimum_atomic")
        method = item.get("method")
        if (not isinstance(profiles,list) or any(v not in ("Mini","Standard") for v in profiles)
                or method not in (None, "Direct PPLNS", "PPLNS", "PPS")
                or (minimum is not None and not re.fullmatch(r"0|[1-9][0-9]{0,18}", minimum))):
            raise ValueError("unknown operator policy")
        rows.append({"slug": slug,"name":name,"pin":pin,"trust":trust,"fee_bps":fee,
                     "profiles":list(dict.fromkeys(profiles)), "method":method, "minimum_atomic":minimum,
                     "badges":[b for b in ("sponsor","supporter") if b in badges]})
    return rows


def observation(row, at, public, detail):
    key = (os.environ.get("UPOW_POOL_SAMPLES"), row["pin"])
    point = (at, public["hashrate"], public["workers"], public["accepted"])
    with _guard:
        history = _recent.setdefault(key, deque(maxlen=240))
        _recent.move_to_end(key)
        if len(_recent) > 128:
            _recent.popitem(last=False)
        if history and (at < history[-1][0] or (at == history[-1][0] and point != history[-1])):
            raise ValueError("out of order report")
        if not history or at > history[-1][0]:
            history.append(point)
        if detail:
            public["history"] = [{"at":x, "hashrate":h, "workers":n} for x,h,n,_ in history if at-x <= 3600]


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
        budget = data.get("window_work")
        limit = data.get("record_limit")
        if budget is not None or limit is not None:
            if (not isinstance(budget, str) or not re.fullmatch(r"[1-9][0-9]{0,19}", budget)
                    or not 16 <= int(budget) < 2**64
                    or type(limit) is not int or not 1 <= limit <= 16384
                    or public["window_shares"] > limit):
                raise ValueError("invalid work window")
            public.update(window_work=budget, record_limit=limit)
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
        observation(row, at, public, detail)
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
    return 200, {"schema": "upow-pools-v1", "network": NETWORK, "genesis": GENESIS, "as_of": now,
                 "source": "operator-local-export", "algorithm":"Argon2d", "stale_after_secs":60,
                 "contact": mail if MAIL.fullmatch(mail) else None,
                 "pools": [{**row, **sample(row, now, detail=slug is not None)} for row in rows]}
