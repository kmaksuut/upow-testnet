"""Read-only U-PoW explorer. Serve the loopback listener through Tailscale Serve."""

import argparse
import gzip
import hashlib
import json
import os
import re
import sqlite3
import struct
import subprocess
from contextlib import contextmanager
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from itertools import islice
from pathlib import Path
from select import select
from threading import BoundedSemaphore, Condition, Event, Lock, Thread
from time import monotonic, time
from urllib.parse import parse_qs, urlsplit
from urllib.request import urlopen

from wsproto import ConnectionType, WSConnection
from wsproto.events import AcceptConnection, CloseConnection, Message, Ping, TextMessage
from wsproto.utilities import LocalProtocolError, RemoteProtocolError

import sys

HERE = Path(__file__).resolve().parent
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))
import seo
import pools
HEX_ID = re.compile(r"[0-9a-f]{96}")
BASE32 = "qpzry9x8gf2tvdw0s3jn54khce6mua7l"
BECH32M = 0x2BC830A3
# UPOW-TESTNET-2 constants (smooth-6y-annual, DAA-03-6H, uncapped duration).
NETWORK_NAME = "UPOW-TESTNET-2"
APP_VERSION = seo.APP_VERSION


def _resolve_git_revision() -> str:
    env_sha = os.environ.get("UPOW_BUILD_GIT_SHA", "").strip()
    if env_sha and env_sha.lower() not in ("staging", "configured", "dev", "unknown"):
        return env_sha
    try:
        out = subprocess.check_output(
            ["git", "rev-parse", "--short", "HEAD"],
            cwd=str(HERE.parent.parent),
            stderr=subprocess.DEVNULL,
            timeout=1.5,
        )
        sha = out.decode("ascii", errors="ignore").strip()
        if sha:
            return sha
    except (OSError, subprocess.SubprocessError):
        pass
    return "Unknown"


BUILD_GIT_REV = _resolve_git_revision()
TARGET_BLOCK_SECONDS = 120
MEMPOOL_PAGE_SIZE = 25
WEB_MINER_DIR = HERE.parent / "web-miner"
WEB_WALLET_DIR = HERE.parent / "web-wallet"
STATIC_DIR = HERE / "static"
GUIDE_MD_PATH = HERE.parent.parent / "GUIDE.md"
WHITEPAPER_MD_PATH = HERE.parent.parent / "docs" / "whitepaper" / f"whitepaper-{APP_VERSION}.md"
WHITEPAPER_PDF_PATH = HERE.parent.parent / "docs" / "whitepaper" / f"upow-whitepaper-{APP_VERSION}.pdf"
SPA_DIST_DIR = HERE / "dist"
ADDRESS_PAGE_DEFAULT = 25
ADDRESS_PAGE_MAX = 100
WINDOW_SECONDS = {"24h": 86_400, "7d": 604_800, "30d": 2_592_000, "all": None}
SHORT_WINDOW_INTERVALS = 12
SHORT_WINDOW_STALE_SECONDS = 600
POW_LIMIT_INT = (1 << 252) - 1
EXPLORER_SPA_SUBPATHS = {
    "/explorer",
    "/explorer/",
    "/explorer/blocks",
    "/explorer/transactions",
    "/explorer/addresses",
    "/explorer/mempool",
    "/explorer/supply",
    "/explorer/status",
    "/explorer/charts",
}
SAFE_STORAGE_ALLOWLIST = (
    "db_file_bytes",
    "wal_file_bytes",
    "shm_file_bytes",
    "sqlite_files_bytes",
    "spool_bytes",
    "spool_bytes_measured",
    "total_storage_bytes",
    "utxo_count",
    "canonical_chain_bytes",
    "archive_storage_bytes",
    "pruned_storage_bytes",
    "effective_retention_mode",
    "measured_at_unix",
    "block_count",
    "header_count",
    "pruned_block_count",
    "allocated_bytes",
    "reusable_bytes",
    "owner_index_enabled",
)


def is_valid_spa_route(path: str) -> str | None:
    """Return canonical route string for valid SPA HTML routes, or None for genuine 404s."""
    if path.startswith("/pools/"):
        return path if pools.SLUG.fullmatch(path[7:]) and pools.response(path[7:])[0] == 200 else None
    if path in ("/", "/mine/", "/pools", "/guide", "/whitepaper", "/legal"):
        return path
    if path == "/explorer/":
        return "/explorer"
    if path in EXPLORER_SPA_SUBPATHS:
        return path
    if path.startswith("/explorer/block/"):
        seg = path[len("/explorer/block/"):]
        if seg and "/" not in seg and (seg.isdecimal() or HEX_ID.fullmatch(seg.lower())):
            return path
        return None
    if path.startswith("/explorer/tx/"):
        seg = path[len("/explorer/tx/"):]
        if seg and "/" not in seg and HEX_ID.fullmatch(seg.lower()):
            return path
        return None
    if path.startswith("/explorer/address/"):
        seg = path[len("/explorer/address/"):]
        if seg and "/" not in seg and seg.lower().startswith("ut21") and len(seg) == 89:
            return path
        return None
    return None


def file_mtime_date(path: Path) -> str | None:
    """Return ISO YYYY-MM-DD from file mtime, or None if unavailable."""
    try:
        if path.is_file():
            return datetime.fromtimestamp(path.stat().st_mtime, tz=timezone.utc).strftime("%Y-%m-%d")
    except OSError:
        pass
    return None


def read_meta_u128(db):
    """Reads canonical 16-byte big-endian u128 supply counters without i64 saturation."""
    cols = {r[1] for r in db.execute("PRAGMA table_info(meta)")}
    if "total_minted_u128" in cols and "total_burned_u128" in cols:
        row = db.execute("SELECT total_minted_u128, total_burned_u128, pruned_below_height FROM meta WHERE id=1").fetchone()
        if row:
            minted = int.from_bytes(row[0], "big") if isinstance(row[0], (bytes, bytearray)) and len(row[0]) == 16 else int(row[0] or 0)
            burned = int.from_bytes(row[1], "big") if isinstance(row[1], (bytes, bytearray)) and len(row[1]) == 16 else int(row[1] or 0)
            return minted, burned, int(row[2] or 0)
    row = db.execute("SELECT total_minted, total_burned, pruned_below_height FROM meta WHERE id=1").fetchone()
    return int(row[0] or 0), int(row[1] or 0), int(row[2] or 0)


def normalize_hashrate(raw):
    """Canonical network hashrate envelope normalizer (fixes N1)."""
    if not isinstance(raw, dict):
        return {
            "display_state": "unavailable",
            "state": "unavailable",
            "estimated_hps": None,
            "hashrate_hps": None,
            "source_health": "unavailable",
            "window_secs": 7200,
        }
    m = raw.get("network_hashrate") or raw.get("hashrate") or raw
    if not isinstance(m, dict):
        m = {}
    state = m.get("display_state") or m.get("state") or "unavailable"
    health = m.get("source_health") or "unavailable"
    est = m.get("estimated_hps") if "estimated_hps" in m else m.get("hashrate_hps")
    if health == "poisoned":
        state, est = "unavailable", None
    elif state in ("no_recent_blocks", "stale"):
        est = None
    elif state in ("live", "estimating"):
        if isinstance(est, bool) or not isinstance(est, (int, float)) or est < 0 or est != est or est == float("inf"):
            state, est = ("estimating", None) if state == "estimating" and est is None else ("unavailable", None)
    else:
        state, est = "unavailable", None
    out = dict(m)
    out.update({
        "display_state": state,
        "state": state,
        "estimated_hps": est,
        "hashrate_hps": est,
        "source_health": health,
    })
    return out


def compute_short_window_hashrate(headers_desc, now_unix=None):
    """Computes near-live network hashrate over the last 12 completed block intervals (13 headers)."""
    scope_note = "Estimated from the last 12 completed block intervals (13 blocks); silence does not prove zero hashing."
    now = int(time()) if now_unix is None else int(now_unix)
    if not headers_desc or len(headers_desc) < 2:
        return {
            "display_state": "warming_up",
            "estimated_hps": None,
            "interval_count": 0,
            "elapsed_seconds": None,
            "avg_block_seconds": None,
            "tip_age_secs": None,
            "scope_note": scope_note,
        }
    tail_asc = list(reversed(headers_desc[: SHORT_WINDOW_INTERVALS + 1]))
    newest = tail_asc[-1]
    tip_age = max(0, now - int(newest["timestamp"]))
    if tip_age > SHORT_WINDOW_STALE_SECONDS:
        return {
            "display_state": "stale",
            "estimated_hps": None,
            "interval_count": len(tail_asc) - 1,
            "elapsed_seconds": None,
            "avg_block_seconds": None,
            "tip_age_secs": tip_age,
            "scope_note": scope_note,
        }
    if len(tail_asc) < SHORT_WINDOW_INTERVALS + 1:
        return {
            "display_state": "warming_up",
            "estimated_hps": None,
            "interval_count": len(tail_asc) - 1,
            "elapsed_seconds": None,
            "avg_block_seconds": None,
            "tip_age_secs": tip_age,
            "scope_note": scope_note,
        }
    oldest = tail_asc[0]
    elapsed = int(newest["timestamp"]) - int(oldest["timestamp"])
    span = int(newest["height"]) - int(oldest["height"])
    if elapsed <= 0 or span <= 0:
        return {
            "display_state": "unavailable",
            "estimated_hps": None,
            "interval_count": len(tail_asc) - 1,
            "elapsed_seconds": None,
            "avg_block_seconds": None,
            "tip_age_secs": tip_age,
            "scope_note": scope_note,
        }
    def _work_int(val):
        if isinstance(val, (bytes, bytearray)):
            return int.from_bytes(val, "big")
        if isinstance(val, str):
            return int(val, 16)
        return int(val)
    new_w = _work_int(newest["cum_work"])
    old_w = _work_int(oldest["cum_work"])
    work_delta = new_w - old_w
    if work_delta <= 0:
        return {
            "display_state": "unavailable",
            "estimated_hps": None,
            "interval_count": span,
            "elapsed_seconds": elapsed,
            "avg_block_seconds": elapsed / span,
            "tip_age_secs": tip_age,
            "scope_note": scope_note,
        }
    est_hps = work_delta / float(elapsed)
    return {
        "display_state": "live",
        "estimated_hps": est_hps,
        "interval_count": span,
        "elapsed_seconds": elapsed,
        "avg_block_seconds": elapsed / span,
        "tip_age_secs": tip_age,
        "scope_note": scope_note,
    }


def relative_difficulty_str(target_bytes):
    if not target_bytes or len(target_bytes) != 32:
        return None
    t = int.from_bytes(target_bytes, "big")
    if t <= 0 or t > POW_LIMIT_INT:
        return None
    scaled = (POW_LIMIT_INT * 10000) // t
    return f"{scaled // 10000}.{scaled % 10000:04d}"


def reward_info_for_height(h: int):
    era = 262_980
    rates = [1000, 700, 500, 350, 240, 160, 100]
    steps = [i * era + 1 for i in range(1, 7)]
    idx = sum(1 for s in steps if s <= h)
    nxt = steps[idx] if idx < len(steps) else None
    return {
        "height": h,
        "current_subsidy_upow": 0 if h == 0 else rates[idx],
        "next_reduction_height": nxt,
        "remaining_blocks": (nxt - h) if nxt is not None else None,
        "next_subsidy_upow": rates[idx + 1] if nxt is not None and idx + 1 < len(rates) else None,
        "tail_active": h >= 1_577_881,
        "tail_start_height": 1_577_881,
        "pre_tail_gross_upow": 775_791_000,
        "schedule_id": "smooth-6y-annual",
    }


def render_guide_html() -> bytes:
    import html as _html
    raw = GUIDE_MD_PATH.read_text(encoding="utf-8") if GUIDE_MD_PATH.is_file() else f"# U-PoW {APP_VERSION} Guide\nGuide file not found."
    escaped_lines = []
    in_code = False
    for line in raw.splitlines():
        if line.startswith("```"):
            if in_code:
                escaped_lines.append("</code></pre>")
                in_code = False
            else:
                escaped_lines.append('<pre class="code-block"><code>')
                in_code = True
            continue
        if in_code:
            escaped_lines.append(_html.escape(line))
            continue
        if line.startswith("# "):
            t = line[2:].strip()
            aid = re.sub(r"[^a-z0-9]+", "-", t.lower()).strip("-")
            escaped_lines.append(f'<h1 id="{aid}">{_html.escape(t)}</h1>')
        elif line.startswith("## "):
            t = line[3:].strip()
            aid = re.sub(r"[^a-z0-9]+", "-", t.lower()).strip("-")
            escaped_lines.append(f'<h2 id="{aid}"><a class="anchor" href="#{aid}">{_html.escape(t)}</a></h2>')
        elif line.startswith("### "):
            t = line[4:].strip()
            aid = re.sub(r"[^a-z0-9]+", "-", t.lower()).strip("-")
            escaped_lines.append(f'<h3 id="{aid}">{_html.escape(t)}</h3>')
        elif line.startswith("- "):
            escaped_lines.append(f'<li>{_html.escape(line[2:])}</li>')
        elif not line.strip():
            escaped_lines.append("")
        else:
            escaped_lines.append(f'<p>{_html.escape(line)}</p>')
    if in_code:
        escaped_lines.append("</code></pre>")
    body = "\n".join(escaped_lines)
    doc = f"""<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>U-PoW v{APP_VERSION} Integration Guide</title>
<style>
:root{{color-scheme:dark;background:#0e1013;color:#f2f1ed;font-family:Inter,'Segoe UI',system-ui,sans-serif}}
body{{margin:0;padding:0;background:#0e1013;color:#f2f1ed}}
header nav{{display:flex;gap:14px;flex-wrap:wrap;max-width:880px;margin:0 auto;padding:1rem 1.25rem;border-bottom:1px solid #262b34}}
header nav a{{color:#ffb38b;text-decoration:none;font-size:14px}}
main.guide{{max-width:880px;margin:0 auto;padding:2rem 1.25rem;line-height:1.6}}
.guide pre.code-block{{background:#14171c;border:1px solid #262b34;padding:1rem;border-radius:10px;overflow-x:auto;font-family:ui-monospace,monospace;font-size:.88rem}}
.guide a.anchor{{color:inherit;text-decoration:none}}
</style>
</head>
<body>
<header><nav aria-label="Primary navigation">
  <a href="/">Home</a>
  <a href="/explorer">Explorer</a>
  <a href="/mine/">Mine</a>
  <a href="/guide" aria-current="page">Guide</a>
  <a href="/whitepaper">Whitepaper</a>
  <a href="https://github.com/kmaksuut/upow-testnet" target="_blank" rel="noopener noreferrer">GitHub</a>
</nav></header>
<main class="guide">
  <p><strong>U-PoW v{APP_VERSION} · {NETWORK_NAME}</strong> · <a href="https://github.com/kmaksuut/upow-testnet/blob/main/GUIDE.md" target="_blank" rel="noopener noreferrer">Source GUIDE.md</a></p>
  <article id="guide-content">{body}</article>
</main>
</body></html>"""
    return doc.encode("utf-8")


def as_u32(data, offset):
    return struct.unpack_from("<I", data, offset)[0]


def convert_bits(data, source, destination, pad):
    accumulator = bits = 0
    result = []
    for value in data:
        accumulator = ((accumulator << source) | value) & ((1 << (source + destination - 1)) - 1)
        bits += source
        while bits >= destination:
            bits -= destination
            result.append((accumulator >> bits) & ((1 << destination) - 1))
    if pad and bits:
        result.append((accumulator << (destination - bits)) & ((1 << destination) - 1))
    elif not pad and (bits >= source or ((accumulator << (destination - bits)) & ((1 << destination) - 1))):
        raise ValueError("Invalid address padding.")
    return result


def address_checksum(values):
    code = 1
    # Bech32m HRP expansion for "ut2": [ord(c)>>5] + [0] + [ord(c)&31]
    for value in [3, 3, 1, 0, 21, 20, 18, *values]:
        top = code >> 25
        code = ((code & 0x1FFFFFF) << 5) ^ value
        for shift, generator in enumerate((0x3B6A57B2, 0x26508E6D, 0x1EA119FA, 0x3D4233DD, 0x2A1462B3)):
            if (top >> shift) & 1:
                code ^= generator
    return code


def owner_address(owner):
    words = convert_bits(b"\x01" + owner, 8, 5, True)
    check = address_checksum([*words, 0, 0, 0, 0, 0, 0]) ^ BECH32M
    return "ut21" + "".join(BASE32[v] for v in [*words, *((check >> (5 * i)) & 31 for i in range(5, -1, -1))])


def supply_view(minted, burned):
    return {
        "minted_atomic": str(minted),
        "burned_atomic": str(burned),
        "circulating_atomic": str(minted - burned),
        "max_supply": "uncapped",
        "schedule_id": "smooth-6y-annual",
    }


def owner_activity(index, owner):
    for txid, net in reversed(index.history.get(owner, ())):
        _, height, block_id, ordinal, inputs, outputs, fee, burn, *_ = index.txs[txid]
        spent_here = any(
            previous is not None and vout < len(previous[5]) and previous[5][vout][0] == owner
            for txid_input, vout in inputs
            for previous in (index.txs.get(txid_input),)
        )
        kind = "reward" if ordinal == 0 else "outgoing" if spent_here or net < 0 else "incoming"
        yield {"txid": txid, "height": height, "block_id": block_id, "kind": kind, "net_atomic": str(net),
               "received_atomic": str(sum(amount for recipient, amount in outputs if recipient == owner)),
               "confirmations": len(index.blocks) - height,
               "fee_atomic": str(fee), "burn_atomic": str(burn)}


def decode_owner(value):
    if value.startswith("utn1"):
        raise ValueError("Retired UPOW-TESTNET-1 (utn1) address is incompatible with UPOW-TESTNET-2 (ut21).")
    if len(value) != 89 or not value.startswith("ut21"):
        raise ValueError("Enter a valid UPOW-TESTNET-2 (ut21...) address.")
    words = [BASE32.index(c) for c in value[4:]]
    if address_checksum(words) != BECH32M:
        raise ValueError("Invalid address checksum.")
    data = bytes(convert_bits(words[:-6], 5, 8, False))
    if len(data) != 49 or data[0] != 1:
        raise ValueError("Invalid address version.")
    return data[1:]


def block_transfers(raw, height, block_id):
    count = as_u32(raw, 234)
    offset = 238
    for ordinal in range(count):
        size = as_u32(raw, offset)
        end = offset + 4 + size
        body = raw[offset + 4:end]
        txid = hashlib.sha3_384(b"\x01" + raw[offset:end]).hexdigest()
        coinbase = ordinal == 0
        inputs = []
        if coinbase:
            output_count = as_u32(body, 115)
            output_offset = 119
            fee = burn = 0
        else:
            input_count = as_u32(body, 35)
            inputs = [(body[i:i+48].hex(), as_u32(body, i+48))
                      for i in range(39, 39 + 54 * input_count, 54)]
            output_count = as_u32(body, 39 + 54 * input_count)
            output_offset = 43 + 54 * input_count
            fee, burn = struct.unpack_from("<QQ", body, len(body) - 16)
        outputs = []
        for vout in range(output_count):
            at = output_offset + 56 * vout
            amount = struct.unpack_from("<Q", body, at)[0]
            outputs.append((body[at+8:at+56], amount))
        frame_end = end + 4 + as_u32(raw, end)
        yield (txid, height, block_id, ordinal, inputs, outputs, fee, burn,
               int.from_bytes(body[:2], "little"), frame_end - offset, size)
        offset = end + 4 + as_u32(raw, end)
    if offset != len(raw):
        raise ValueError("Could not verify block encoding.")


def reward_owners(rows):
    """One entry per beneficiary. A coinbase may pay multiple outputs to one owner."""
    amounts = {}
    if rows and rows[0][3] == 0:
        for owner, amount in rows[0][5]:
            amounts[owner] = amounts.get(owner, 0) + int(amount)
    return amounts


def miner_view(height, index):
    # The legacy field is meaningful only for an unambiguous single recipient.
    by_owner = reward_owners(index.blocks[height][1])
    if len(by_owner) == 1:
        owner, reward = next(iter(by_owner.items()))
        return {"address": owner_address(owner), "reward_atomic": str(reward)}
    return None


def tx_view(row, tip, index):
    txid, height, block_id, ordinal, inputs, outputs, fee, burn, version, size, body_size = row
    input_rows = []
    sender_amounts = {}
    for tid, vout in inputs:
        previous = index.txs.get(tid)
        entry = {"txid": tid, "vout": vout, "address": None, "atomic": None}
        if previous is not None and vout < len(previous[5]):
            owner, amount = previous[5][vout]
            address = owner_address(owner)
            sender_amounts[address] = sender_amounts.get(address, 0) + amount
            entry.update(address=address, atomic=str(amount))
        input_rows.append(entry)
    inputs_resolved = all(item["address"] is not None for item in input_rows)
    output_rows = []
    transferred = 0
    for owner, amount in outputs:
        address = owner_address(owner)
        kind = "reward" if ordinal == 0 else (
            "input_address" if address in sender_amounts else "recipient" if inputs_resolved else "unclassified"
        )
        if kind == "recipient":
            transferred += amount
        output_rows.append({"address": address, "atomic": str(amount), "kind": kind, "vout": len(output_rows)})
    return {
        "txid": txid, "height": height, "block_id": block_id, "kind": "reward" if ordinal == 0 else "transfer",
        "confirmations": tip - height + 1, "inputs": input_rows,
        "first_spend_height": height + 100 if ordinal == 0 else None,
        "blocks_until_eligible": max(0, height + 100 - (tip + 1)) if ordinal == 0 else None,
        "senders": [{"address": address, "atomic": str(amount)} for address, amount in sender_amounts.items()],
        "outputs": output_rows, "transferred_atomic": str(transferred) if inputs_resolved and ordinal else None,
        "version": version, "frame_bytes": size, "body_bytes": body_size,
        "output_atomic": str(sum(amount for _, amount in outputs)),
        "inputs_resolved": inputs_resolved, "miner": miner_view(height, index),
        "fee_atomic": str(fee), "burn_atomic": str(burn),
    }


@contextmanager
def snapshot(path):
    db = sqlite3.connect(path.resolve().as_uri() + "?mode=ro", uri=True, timeout=2)
    db.row_factory = sqlite3.Row
    try:
        db.execute("PRAGMA query_only=ON")
        db.execute("BEGIN")
        first = db.execute("SELECT block_id FROM active_chain WHERE height=0").fetchone()
        if not first or first[0].hex() != "286b2e37a3a30637cec2e9faea2aff3d3cd098f02231151bf038a7c21eac0e67e792d6755f1b431c00329d690b8725a6":
            raise ValueError("Expected UPOW-TESTNET-2 archive")
        yield db
    finally:
        db.close()


class ChainIndex:
    """Keeps an incremental index of retained canonical block bodies."""

    def __init__(self):
        self.lock = Lock()
        self.blocks = []
        self.txs = {}
        self.history = {}
        self.missing_bodies = 0

    def advance(self, db):
        while self.blocks:
            height = len(self.blocks) - 1
            current = db.execute("SELECT block_id FROM active_chain WHERE height=?", (height,)).fetchone()
            if current is not None and current[0] == self.blocks[-1][0]:
                break
            _, rows, owners = self.blocks.pop()
            self.missing_bodies -= rows is None
            for row in rows or ():
                self.txs.pop(row[0], None)
            for owner in owners:
                self.history[owner].pop()
                if not self.history[owner]:
                    del self.history[owner]
        sql = """SELECT a.height,a.block_id,b.raw_block
                 FROM active_chain a LEFT JOIN blocks b USING(block_id) WHERE a.height>=? ORDER BY a.height"""
        for height, bid, raw in db.execute(sql, (len(self.blocks),)):
            rows = list(block_transfers(raw, height, bid.hex())) if raw is not None else None
            touched = []
            for tx in rows or ():
                value_by_owner = {}
                txid, _, _, _, inputs, outputs, *_ = tx
                for ref, vout in inputs:
                    parent = self.txs.get(ref)
                    if parent and vout < len(parent[5]):
                        owner, amount = parent[5][vout]
                        value_by_owner[owner] = value_by_owner.get(owner, 0) - amount
                for owner, amount in outputs:
                    value_by_owner[owner] = value_by_owner.get(owner, 0) + amount
                self.txs[txid] = tx
                for owner, net in value_by_owner.items():
                    touched.append(owner)
                    self.history.setdefault(owner, []).append((txid, net))
            self.blocks.append((bid, rows, touched))
            self.missing_bodies += rows is None


def api_get(port, path):
    try:
        with urlopen(f"http://127.0.0.1:{port}{path}", timeout=1.2) as response:
            return json.load(response)
    except OSError:
        return {}


class MempoolFeed:
    """Tracks the selected node's bounded event stream without accessing its wallet."""

    def __init__(self, port):
        self.port = port
        self.lock = Lock()
        self.boot_id = None
        self.since_seq = 0
        self.pending = {}
        self.pool = {}
        self.next_refresh = 0

    def read(self):
        with self.lock:
            if monotonic() >= self.next_refresh:
                self.refresh()
                self.next_refresh = monotonic() + 2
            return self.pool, self.pending.copy()

    def refresh(self):
        def events_since(seq):
            return api_get(self.port, f"/v1/events?since_seq={seq}&limit=1024")

        feed = events_since(self.since_seq)
        if feed.get("boot_id") and feed["boot_id"] != self.boot_id:
            self.pending.clear()
            if self.since_seq:
                feed = events_since(0)
            self.since_seq = 0
            self.boot_id = feed.get("boot_id")
        if not feed.get("boot_id"):
            self.pool = {}
            return
        for event in feed.get("events", ()):
            if event["seq"] != self.since_seq + 1:
                self.pending.clear()
            self.since_seq = event["seq"]
            payload = event.get("payload", {})
            txid = payload.get("txid")
            if not isinstance(txid, str) or not HEX_ID.fullmatch(txid):
                continue
            if event["event_type"] in {"mempool_admit", "mempool_requeue"}:
                self.pending[txid] = {
                    "txid": txid, "seen_unix_ms": payload.get("mempool_unix_ms", event["unix_ms"]),
                    "confirmations": 0,
                }
            elif event["event_type"] in {"mempool_confirm", "mempool_evict"}:
                self.pending.pop(txid, None)

        self.pool = api_get(self.port, "/v1/mempool/status")
        if self.pool.get("tx_count") == 0:
            self.pending.clear()
        elif self.pool.get("tx_count", 0) < len(self.pending):
            self.pool = {}


def recent_headers(db, count=24, before=2**62):
    sql = """SELECT a.height,a.block_id,h.timestamp,h.parent_id,h.cum_work,h.target,
                 length(b.raw_block) AS body_bytes
             FROM active_chain a JOIN headers h USING(block_id)
             LEFT JOIN blocks b USING(block_id) WHERE a.height < ? ORDER BY a.height DESC LIMIT ?"""
    return db.execute(sql, (before, count)).fetchall()


def block_view(row, index):
    height = row["height"]
    return {"height": height, "block_id": row["block_id"].hex(), "time": row["timestamp"],
            "parent_id": row["parent_id"].hex(), "work": row["cum_work"].hex(),
            "target": row["target"].hex(), "bytes": row["body_bytes"], "miner": miner_view(height, index),
            "tx_count": len(index.blocks[height][1] or ()) if row["body_bytes"] is not None else None}


class Explorer:
    def __init__(self, pilot_db, desktop_db=None):
        self.sources = {"pilot": (pilot_db, 14202)}
        if desktop_db is not None and Path(desktop_db).is_file():
            self.sources["desktop"] = (desktop_db, 4202)
        self.indexes = {name: ChainIndex() for name in self.sources}
        self.mempools = {name: MempoolFeed(port) for name, (_, port) in self.sources.items()}
        self.tip_changed = Condition()
        self.tips = {}

    def watch_tips(self, stopping):
        while not stopping.is_set():
            tips = {}
            for source, (path, _) in self.sources.items():
                try:
                    with snapshot(path) as db:
                        row = db.execute("SELECT active_height, active_tip_id, total_minted, total_burned FROM meta WHERE id=1").fetchone()
                except (sqlite3.Error, OSError):
                    row = None
                tips[source] = {"height": row[0], "id": row[1].hex(), "supply": supply_view(row[2], row[3])} if row else None
            with self.tip_changed:
                if tips != self.tips:
                    self.tips = tips
                    self.tip_changed.notify_all()
            stopping.wait(0.5)

    def wait_for_tips(self, previous):
        with self.tip_changed:
            self.tip_changed.wait_for(lambda: self.tips != previous, timeout=5)
            return self.tips

    def get(self, path, query):
        source = query.get("view", ["pilot"])[0]
        if source not in self.sources:
            raise ValueError("Unknown chain view.")
        filename, port = self.sources[source]
        index = self.indexes[source]
        q = query.get("q", [""])[0].strip().lower()
        if path == "/api/mempool":
            offset = max(0, int(query.get("offset", ["0"])[0]))
            limit = max(1, min(ADDRESS_PAGE_MAX, int(query.get("limit", [str(MEMPOOL_PAGE_SIZE)])[0])))
            return self.mempool_page(source, filename, offset, limit)
        pending_pool, pending = self.mempools[source].read() if path == "/api/search" and HEX_ID.fullmatch(q) else ({}, {})
        live = api_get(port, "/v1/status") if path == "/api/dashboard" else {}
        if live and live.get("network") not in (None, NETWORK_NAME):
            live = {}
        pool = api_get(port, "/v1/mempool/status") if path == "/api/dashboard" and live else {}
        storage = api_get(port, "/v1/storage/status") if path == "/api/dashboard" and live else {}
        peer_live = (
            api_get(4202 if port == 14202 else 14202, "/v1/status")
            if path == "/api/dashboard" and len(self.sources) > 1
            else {}
        )
        if peer_live and peer_live.get("network") not in (None, NETWORK_NAME):
            peer_live = {}
        with index.lock, snapshot(filename) as db:
            index.advance(db)
            tip = len(index.blocks) - 1
            if path == "/api/dashboard":
                return self.dashboard(db, index, source, live, peer_live, pool, storage)
            if path == "/api/blocks":
                if query.get("paged", ["0"])[0] == "1":
                    at_h_raw = query.get("at_height", [str(tip)])[0]
                    snap_h = max(0, min(int(at_h_raw), tip))
                    offset = max(0, int(query.get("offset", ["0"])[0]))
                    limit = max(1, min(ADDRESS_PAGE_MAX, int(query.get("limit", [str(ADDRESS_PAGE_DEFAULT)])[0])))
                    total_blocks = snap_h + 1
                    before_h = max(0, snap_h + 1 - offset)
                    rows = [block_view(row, index) for row in recent_headers(db, limit, before_h)] if offset < total_blocks else []
                    snap_bid = index.blocks[snap_h][0].hex() if 0 <= snap_h < len(index.blocks) else ""
                    return {
                        "snapshot_height": snap_h,
                        "snapshot_block_id": snap_bid,
                        "total_blocks": total_blocks,
                        "offset": offset,
                        "limit": limit,
                        "rows": rows,
                        "previous_offset": max(0, offset - limit) if offset > 0 else None,
                        "next_offset": offset + limit if offset + limit < total_blocks else None,
                    }
                before = int(query.get("before", [str(tip + 1)])[0])
                limit = max(1, min(ADDRESS_PAGE_MAX, int(query.get("limit", ["30"])[0])))
                return [block_view(row, index) for row in recent_headers(db, limit, max(0, min(before, tip + 1)))]
            if path == "/api/transactions":
                return self.transactions_page(index, tip, query)
            if path == "/api/addresses":
                return self.addresses_ranking(db, index, tip, query, q)
            if path != "/api/search":
                return None
            offset = max(0, min(int(query.get("offset", ["0"])[0]), 1_000_000))
            detail_limit = max(1, min(ADDRESS_PAGE_MAX, int(query.get("limit", ["50"])[0])))
            if q.isdecimal() and len(q) <= 15 and int(q) <= tip:
                return self.block_detail(db, index, int(q), tip, offset, detail_limit)
            if HEX_ID.fullmatch(q):
                hit = index.txs.get(q)
                if hit:
                    return {"type": "transaction", **tx_view(hit, tip, index)}
                active = db.execute("SELECT height FROM active_chain WHERE block_id=?", (bytes.fromhex(q),)).fetchone()
                if active:
                    return self.block_detail(db, index, active[0], tip, offset, detail_limit)
                if q in pending and pending_pool.get("tip_id") == index.blocks[tip][0].hex():
                    return {"type": "pending_transaction", "source": source, **pending[q]}
                return None
            if q.lower().startswith("ut21"):
                q_addr = q.lower()
                owner = decode_owner(q_addr)
                indexed = db.execute("SELECT owner_index_enabled FROM meta WHERE id=1").fetchone()[0]
                balance_sql = ("SELECT u.amount,u.created_height,u.is_coinbase FROM owner_utxos i "
                         "JOIN utxo u ON u.outpoint=i.outpoint WHERE i.owner=?" if indexed else
                         "SELECT amount,created_height,is_coinbase FROM utxo WHERE owner=?")
                rows = db.execute(balance_sql, (owner,)).fetchall()
                total = sum(row[0] for row in rows)
                immature = sum(row[0] for row in rows if row[2] and tip+1 < row[1]+100)
                activity = index.history.get(owner, [])
                direction = query.get("direction", ["all"])[0]
                if direction not in {"all", "incoming", "outgoing", "reward"}:
                    raise ValueError("Unknown transaction direction.")
                all_filtered = [item for item in owner_activity(index, owner) if direction == "all" or item["kind"] == direction]
                total_activity = len(all_filtered)
                page = all_filtered[offset : offset + detail_limit]
                return {"type": "address", "address": q_addr, "total_atomic": str(total),
                        "spendable_atomic": str(total - immature), "immature_atomic": str(immature),
                        "utxos": len(rows), "history_count": len(activity), "total_activity": total_activity,
                        "offset": offset, "limit": detail_limit, "seen_on_chain": bool(activity or rows),
                        "tip_height": tip, "tip_id": index.blocks[tip][0].hex(), "history_complete": index.missing_bodies == 0,
                        "previous_offset": max(0, offset - detail_limit) if offset > 0 else None,
                        "next_offset": offset + detail_limit if offset + detail_limit < total_activity else None,
                        "activity": page}
            return None

    def transactions_page(self, index, tip, query):
        """Paginated canonical transactions pinned to a snapshot height (R13)."""
        kind = query.get("kind", ["all"])[0]
        if kind not in {"all", "transfer", "burn", "reward"}:
            raise ValueError("Unknown transaction kind.")
        at_h_raw = query.get("at_height", [str(tip)])[0]
        snap_h = max(0, min(int(at_h_raw), tip))
        offset = max(0, int(query.get("offset", ["0"])[0]))
        limit = max(1, min(ADDRESS_PAGE_MAX, int(query.get("limit", [str(ADDRESS_PAGE_DEFAULT)])[0])))
        matched = []
        for h in range(snap_h, -1, -1):
            _bid, raw_txs, _touched = index.blocks[h]
            if not raw_txs:
                continue
            for tx in sorted(
                raw_txs,
                key=lambda t: (t[3], t[0].hex() if isinstance(t[0], (bytes, bytearray)) else str(t[0])),
                reverse=True,
            ):
                ordinal = tx[3]
                has_burn = int(tx[7]) > 0
                if kind == "reward" and ordinal != 0:
                    continue
                if kind == "transfer" and ordinal == 0:
                    continue
                if kind == "burn" and (ordinal == 0 or not has_burn):
                    continue
                matched.append(tx)
        total = len(matched)
        page_rows = [tx_view(tx, tip, index) for tx in matched[offset : offset + limit]]
        snap_bid = index.blocks[snap_h][0].hex() if 0 <= snap_h < len(index.blocks) else ""
        return {
            "snapshot_height": snap_h,
            "snapshot_block_id": snap_bid,
            "history_complete": index.missing_bodies == 0,
            "total_transactions": total,
            "offset": offset,
            "limit": limit,
            "kind": kind,
            "rows": page_rows,
            "previous_offset": max(0, offset - limit) if offset > 0 else None,
            "next_offset": offset + limit if offset + limit < total else None,
        }

    def addresses_ranking(self, db, index, tip, query, q):
        """3-tab snapshot-pinned address rankings (WEB-02 / Section 5.4)."""
        tab = query.get("tab", ["balances"])[0]
        if tab not in {"balances", "blocks", "transfers"}:
            raise ValueError("Unknown address tab.")
        window = query.get("window", ["all"])[0]
        if window not in WINDOW_SECONDS:
            raise ValueError("Unknown time window.")
        direction = query.get("dir", ["desc"])[0]
        if direction not in {"asc", "desc"}:
            raise ValueError("Unknown sort direction.")
        balance_filter = query.get("balance", ["all"])[0]
        if balance_filter not in {"all", "nonzero", "zero"}:
            raise ValueError("Unknown balance filter.")
        offset = max(0, int(query.get("offset", ["0"])[0]))
        limit = max(1, min(ADDRESS_PAGE_MAX, int(query.get("limit", [str(ADDRESS_PAGE_DEFAULT)])[0])))

        tip_row = db.execute(
            "SELECT a.height, a.block_id, h.timestamp FROM active_chain a JOIN headers h USING(block_id) WHERE a.height=?",
            (tip,),
        ).fetchone()
        snap_ts = int(tip_row["timestamp"]) if tip_row else 0
        snap_bid = tip_row["block_id"].hex() if tip_row else ""
        win_secs = WINDOW_SECONDS[window]
        cutoff_ts = None if win_secs is None else snap_ts - win_secs

        # Map height -> timestamp for window filtering
        ts_by_height = {
            int(r[0]): int(r[1])
            for r in db.execute("SELECT a.height, h.timestamp FROM active_chain a JOIN headers h USING(block_id)")
        }

        coverage = "complete" if index.missing_bodies == 0 else "partial"
        balances = {
            owner: (int(total), int(immature), int(count))
            for owner, total, immature, count in db.execute(
                "SELECT owner,sum(amount),sum(CASE WHEN is_coinbase=1 AND created_height+100>? "
                "THEN amount ELSE 0 END),count(*) FROM utxo GROUP BY owner",
                (tip + 1,),
            )
        }
        known = set(index.history) | set(balances)
        zero_set = known - {owner for owner, bal in balances.items() if bal[0] > 0}

        items = []
        if tab == "balances":
            sort_key = query.get("sort", ["balance"])[0]
            if sort_key not in {"balance", "spendable", "utxos", "history_count", "address"}:
                sort_key = "balance"
            pool_owners = (
                zero_set if balance_filter == "zero"
                else (known - zero_set) if balance_filter == "nonzero"
                else known
            )
            for owner in pool_owners:
                addr = owner_address(owner)
                if q and q not in addr.lower():
                    continue
                total, immature, count = balances.get(owner, (0, 0, 0))
                items.append({
                    "address": addr,
                    "total_atomic": str(total),
                    "spendable_atomic": str(total - immature),
                    "immature_atomic": str(immature),
                    "utxos": count,
                    "history_count": len(index.history.get(owner, ())),
                    "_sort_num": (
                        total if sort_key == "balance"
                        else (total - immature) if sort_key == "spendable"
                        else count if sort_key == "utxos"
                        else len(index.history.get(owner, ())) if sort_key == "history_count"
                        else 0
                    ),
                })
        elif tab == "blocks":
            sort_key = query.get("sort", ["blocks"])[0]
            if sort_key not in {"blocks", "rewards", "last_height", "address"}:
                sort_key = "blocks"
            agg = {}
            for h, (_bid, rows, _touched) in enumerate(index.blocks):
                if not rows:
                    continue
                bts = ts_by_height.get(h, 0)
                if cutoff_ts is not None and bts < cutoff_ts:
                    continue
                for owner, amount in reward_owners(rows).items():
                    cur = agg.setdefault(owner, [0, 0, h, bts])
                    cur[0] += 1
                    cur[1] += amount
                    cur[2:] = [h, bts]
            for owner, (cnt, rew, lh, lts) in agg.items():
                addr = owner_address(owner)
                if q and q not in addr.lower():
                    continue
                items.append({
                    "address": addr,
                    "reward_blocks": cnt,
                    "blocks_mined": cnt,  # Compatibility alias. Recipient counts can overlap.
                    "rewards_atomic": str(rew),
                    "last_block_height": lh,
                    "last_block_time": lts,
                    "_sort_num": (
                        cnt if sort_key == "blocks"
                        else rew if sort_key == "rewards"
                        else lh if sort_key == "last_height"
                        else 0
                    ),
                })
        else:  # tab == "transfers"
            sort_key = query.get("sort", ["tx_count"])[0]
            if sort_key not in {"tx_count", "transferred", "last_height", "address"}:
                sort_key = "tx_count"
            agg = {}
            for h, (_bid, rows, _touched) in enumerate(index.blocks):
                if not rows:
                    continue
                bts = ts_by_height.get(h, 0)
                if cutoff_ts is not None and bts < cutoff_ts:
                    continue
                for tx in rows:
                    _txid, _th, _tbid, ordinal, inputs, outputs, _fee, _burn, *_rest = tx
                    if ordinal == 0:
                        continue  # Exclude coinbase
                    input_owners = set()
                    unresolved = False
                    for prev_tid, vout in inputs:
                        prev_tx = index.txs.get(prev_tid)
                        if prev_tx is None or vout >= len(prev_tx[5]):
                            unresolved = True
                            break
                        input_owners.add(prev_tx[5][vout][0])
                    if unresolved or not input_owners:
                        continue
                    # External recipients only (exclude change/self outputs & pure burns)
                    external_out = sum(int(amt) for out_owner, amt in outputs if out_owner not in input_owners)
                    if external_out <= 0:
                        continue  # Exclude change-only, self-moves, and pure burns
                    # Count each attributable source address AT MOST ONCE per tx
                    for sender_owner in input_owners:
                        cur = agg.get(sender_owner)
                        if cur is None:
                            agg[sender_owner] = [1, external_out, h, bts]
                        else:
                            cur[0] += 1
                            cur[1] += external_out
                            if h >= cur[2]:
                                cur[2] = h
                                cur[3] = bts
            for owner, (cnt, xfer_amt, lh, lts) in agg.items():
                addr = owner_address(owner)
                if q and q not in addr.lower():
                    continue
                items.append({
                    "address": addr,
                    "tx_count": cnt,
                    "transferred_atomic": str(xfer_amt),
                    "last_block_height": lh,
                    "last_block_time": lts,
                    "_sort_num": (
                        cnt if sort_key == "tx_count"
                        else xfer_amt if sort_key == "transferred"
                        else lh if sort_key == "last_height"
                        else 0
                    ),
                })

        # Deterministic sort with canonical address tie-break
        if sort_key == "address":
            items.sort(key=lambda r: r["address"], reverse=(direction == "desc"))
        else:
            sign = -1 if direction == "desc" else 1
            items.sort(key=lambda r: (sign * r["_sort_num"], r["address"]))

        total_matched = len(items)
        page = []
        for idx_rank, row in enumerate(items[offset : offset + limit], offset + 1):
            clean = {k: v for k, v in row.items() if k != "_sort_num"}
            clean["rank"] = idx_rank
            page.append(clean)

        return {
            "tab": tab,
            "window": window,
            "sort": sort_key,
            "dir": direction,
            "height": tip,
            "snapshot_height": tip,
            "snapshot_block_id": snap_bid,
            "snapshot_timestamp": snap_ts,
            "coverage": coverage,
            "total_addresses": len(known),
            "zero_balance_addresses": len(zero_set),
            "matched_addresses": total_matched,
            "history_complete": index.missing_bodies == 0,
            "limit": limit,
            "offset": offset,
            "rows": page,
            "next_offset": offset + limit if offset + limit < total_matched else None,
            "previous_offset": max(0, offset - limit) if offset else None,
        }

    def mempool_page(self, source, filename, offset, limit=MEMPOOL_PAGE_SIZE):
        pool, pending = self.mempools[source].read()
        with snapshot(filename) as db:
            tip = db.execute("SELECT active_tip_id FROM meta WHERE id=1").fetchone()
        if tip is None or pool.get("tip_id") != tip[0].hex() or "tx_count" not in pool:
            return {"source": source, "available": False, "rows": [], "offset": 0, "limit": limit, "total": 0}
        count = pool["tx_count"]
        rows = sorted(pending.values(), key=lambda item: (item["seen_unix_ms"], item["txid"]), reverse=True)
        safe_limit = max(1, min(ADDRESS_PAGE_MAX, int(limit)))
        offset = max(0, min(offset, max(0, (len(rows) - 1) // safe_limit) * safe_limit)) if rows else 0
        end = offset + safe_limit
        return {"source": source, "available": True, "tx_count": count, "total": len(rows),
                "offset": offset, "limit": safe_limit,
                "complete": len(rows) == count, "rows": rows[offset:end],
                "next_offset": end if end < len(rows) else None,
                "previous_offset": max(0, offset - safe_limit) if offset else None}

    def block_detail(self, db, index, height, tip, offset, limit=50):
        row = recent_headers(db, 1, height+1)[0]
        raw_txs = index.blocks[height][1]
        has_body = row["body_bytes"] is not None and raw_txs is not None
        txs = raw_txs or ()
        # Compute authoritative full-block totals across ALL records in the block (never one page!)
        if has_body:
            full_fees = sum(int(tx[6]) for tx in txs if tx[3] != 0)
            full_burned = sum(int(tx[7]) for tx in txs if tx[3] != 0)
            burn_ops = sum(1 for tx in txs if tx[3] != 0 and int(tx[7]) > 0)
            payout = sum(amount for _, amount in txs[0][5]) if txs and txs[0][3] == 0 else 0
            subsidy = max(0, payout - full_fees)
            totals_scope = "full_block"
            net_supply = str(subsidy - full_burned)
            used_bytes = int(row["body_bytes"])
            used_normal_txs = sum(1 for tx in txs if tx[3] != 0)
            used_inputs = sum(len(tx[4]) for tx in txs if tx[3] != 0)
            used_outputs = sum(len(tx[5]) for tx in txs)
            util_pct = f"{(used_bytes * 100.0) / 8388608:.2f}"
            ratios = [
                ("bytes", used_bytes / 8388608),
                ("normal_txs", used_normal_txs / 2048),
                ("inputs", used_inputs / 4096),
                ("outputs", used_outputs / 3000),
            ]
            first_limiting = max(ratios, key=lambda kv: kv[1])[0] if used_normal_txs > 0 else "none"
            capacity_breakdown = {
                "bytes_used": used_bytes,
                "bytes_cap": 8388608,
                "normal_txs_used": used_normal_txs,
                "normal_txs_cap": 2048,
                "inputs_used": used_inputs,
                "inputs_cap": 4096,
                "outputs_used_incl_coinbase": used_outputs,
                "outputs_cap": 3000,
                "auth_groups_cap": 2048,
                "first_limiting_resource": first_limiting,
                "scope": "canonical_block",
            }
        else:
            full_fees = full_burned = burn_ops = payout = subsidy = None
            totals_scope = "body_unavailable"
            net_supply = None
            util_pct = None
            capacity_breakdown = None
        rel_diff = relative_difficulty_str(row["target"])
        page_items = []
        safe_limit = max(1, min(ADDRESS_PAGE_MAX, int(limit)))
        for tx in txs[offset:offset + safe_limit]:
            tv = tx_view(tx, tip, index)
            badges = []
            if tx[3] == 0:
                badges.append("Coinbase")
            else:
                if tx[5]:
                    badges.append("Transfer")
                    if len(tx[5]) > 2:
                        badges.append("Multi-output")
                if int(tx[7]) > 0:
                    badges.append("Protocol Burn")
            tv["badges"] = badges
            tv["tx_version"] = tx[8]
            page_items.append(tv)
        return {
            "type": "block",
            **block_view(row, index),
            "canonical": True,
            "totals_scope": totals_scope,
            "subsidy_atomic": str(subsidy) if subsidy is not None else None,
            "total_fees_atomic": str(full_fees) if full_fees is not None else None,
            "total_miner_payout_atomic": str(payout) if payout is not None else None,
            "total_burned_atomic": str(full_burned) if full_burned is not None else None,
            "burn_op_count": burn_ops,
            "net_supply_change_atomic": net_supply,
            "utilization_pct": util_pct,
            "capacity": capacity_breakdown,
            "relative_difficulty": rel_diff,
            "total_transactions": len(txs),
            "offset": offset,
            "limit": safe_limit,
            "previous_offset": max(0, offset - safe_limit) if offset > 0 else None,
            "next_offset": offset + safe_limit if offset + safe_limit < len(txs) else None,
            "transactions": page_items,
        }

    def dashboard(self, db, index, source, live, other, pool, storage):
        headers = recent_headers(db, 121)
        tip = headers[0]
        old = headers[-1]
        elapsed = tip["timestamp"] - old["timestamp"]
        height = tip["height"]
        span = height - old["height"]
        minted_u128, burned_u128, pruned_below = read_meta_u128(db)
        candidate = live.get("candidate_header_tip")
        other_tip = other.get("active_tip")
        this_id = tip["block_id"].hex()
        transfers = (tx for tx in reversed(index.txs.values()) if tx[3] != 0)
        recent_transactions = [tx_view(tx, height, index) for tx in islice(transfers, 12)]
        # Query the SELECTED source's node port (never mix an alternate DB with hardcoded 14202!)
        _, source_port = self.sources[source]
        hr_raw = api_get(source_port, "/v1/network/hashrate") if live else None
        hr_data = normalize_hashrate(hr_raw)
        short_hr = compute_short_window_hashrate(headers, int(time()))
        wps = hr_data["estimated_hps"] if hr_data["display_state"] in ("live", "estimating") else None
        rel_diff = relative_difficulty_str(tip["target"])
        if other_tip and other_tip.get("id"):
            if other_tip["id"] == this_id:
                same_tip = True
                comparison_state = "agreed"
            else:
                same_tip = False
                comparison_state = "tip_mismatch"
        else:
            same_tip = None
            comparison_state = "comparison_unavailable"
        return {
            "version": APP_VERSION,
            "git_revision": BUILD_GIT_REV,
            "sources": list(self.sources.keys()),
            "source": source, "network": live.get("network", NETWORK_NAME),
            "chain_id": live.get("chain_id"), "genesis_id": live.get("genesis_id"),
            "updated": int(time()), "live": bool(live), "active": block_view(tip, index),
            "candidate": candidate, "other_active": other_tip,
            "same_tip": same_tip,
            "comparison_state": comparison_state,
            "peers": live.get("peer_count"),
            "active_nodes_count": live.get("active_nodes_count", live.get("peer_count")),
            "active_nodes_scope": live.get("active_nodes_scope", "directly_connected_excluding_self"),
            "mempool": pool.get("tx_count") if pool.get("tip_id") == this_id else None,
            "spool_bytes": live.get("spool_used_bytes"), "pruned_below": pruned_below,
            "storage": {key: storage.get(key) for key in SAFE_STORAGE_ALLOWLIST if key in storage}
            if storage.get("active_tip_id") == this_id else {},
            "minted_atomic": str(minted_u128), "burned_atomic": str(burned_u128),
            "supply": supply_view(minted_u128, burned_u128),
            "reward_info": reward_info_for_height(height),
            "relative_difficulty": rel_diff,
            "target_block_seconds": TARGET_BLOCK_SECONDS,
            "network_hashrate": hr_data,
            "short_window_hashrate": short_hr,
            "work_per_second": wps,
            "average_block_seconds": elapsed / span if elapsed > 0 and span else None,
            "sample_blocks": span, "sample_seconds": elapsed,
            "blocks": [block_view(row, index) for row in headers[:18]],
            "transactions": recent_transactions,
        }


def make_handler(explorer):
    streams = BoundedSemaphore(24)
    compressible_types = {
        "text/html", "text/css", "text/javascript", "application/javascript",
        "application/json", "application/ai-catalog+json", "application/manifest+json", "application/xml",
        "image/svg+xml", "text/plain", "text/markdown",
    }

    def _current_tip_height():
        try:
            fn, _ = explorer.sources["pilot"]
            with snapshot(fn) as db:
                row = db.execute("SELECT active_height FROM meta WHERE id=1").fetchone()
                return int(row[0]) if row else None
        except Exception:
            return None

    class Handler(BaseHTTPRequestHandler):
        def log_request(self, code="-", size="-"):
            # Avoid recording address and transaction search strings.
            self.log_message("%s %s %s", self.command, urlsplit(self.path).path, code)

        def _security_headers(self, allow_wasm: bool = False):
            script_src = "script-src 'self' 'wasm-unsafe-eval'" if allow_wasm else "script-src 'self'"
            return {
                "X-Content-Type-Options": "nosniff",
                "Referrer-Policy": "strict-origin-when-cross-origin",
                "Permissions-Policy": "camera=(), microphone=(), geolocation=(), payment=(), usb=()",
                "Content-Security-Policy": (
                    f"default-src 'self'; {script_src}; worker-src 'self'; "
                    "style-src 'self' 'unsafe-inline'; img-src 'self' data: https:; "
                    "connect-src 'self'; font-src 'self'; object-src 'none'; "
                    "base-uri 'self'; form-action 'self'; frame-ancestors 'none'"
                ),
            }

        def send(self, status, data, content_type, extra_headers=None, cache_control="no-store", allow_wasm=False):
            body = data
            use_gzip = (
                content_type in compressible_types
                and len(body) > 512
                and "gzip" in (self.headers.get("Accept-Encoding") or "").lower()
            )
            if use_gzip:
                body = gzip.compress(body, compresslevel=6)
            self.send_response(status)
            ct = (
                content_type
                if content_type in ("application/pdf", "application/wasm", "image/png", "image/x-icon", "application/octet-stream")
                else content_type + "; charset=utf-8"
            )
            self.send_header("Content-Type", ct)
            self.send_header("Content-Length", str(len(body)))
            if use_gzip:
                self.send_header("Content-Encoding", "gzip")
                self.send_header("Vary", "Accept-Encoding, Accept")
            else:
                self.send_header("Vary", "Accept")
            self.send_header("Cache-Control", cache_control)
            for hk, hv in self._security_headers(allow_wasm=allow_wasm).items():
                self.send_header(hk, hv)
            if extra_headers:
                for k, v in extra_headers.items():
                    self.send_header(k, v)
            self.end_headers()
            if self.command != "HEAD":
                self.wfile.write(body)

        def do_HEAD(self):
            url = urlsplit(self.path)
            if url.path == "/api/events":
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream; charset=utf-8")
                self.send_header("Cache-Control", "no-store")
                self.send_header("X-Accel-Buffering", "no")
                for hk, hv in self._security_headers(allow_wasm=False).items():
                    self.send_header(hk, hv)
                self.end_headers()
                return
            if url.path == "/api/live":
                self.send(405, b'{"error":"method_not_allowed"}', "application/json", extra_headers={"Allow": "GET"})
                return
            self.do_GET()

        def send_events(self):
            if not streams.acquire(blocking=False):
                self.send(503, b'{"error":"Live connection limit reached."}', "application/json")
                return
            try:
                self.connection.settimeout(5)
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream; charset=utf-8")
                self.send_header("Cache-Control", "no-store")
                self.send_header("X-Accel-Buffering", "no")
                for hk, hv in self._security_headers(allow_wasm=False).items():
                    self.send_header(hk, hv)
                self.end_headers()
                self.wfile.write(b"retry: 2000\n\n")
                previous = None
                while True:
                    tips = explorer.wait_for_tips(previous)
                    event = "heartbeat" if tips == previous else "chain"
                    data = "{}" if event == "heartbeat" else json.dumps(tips)
                    self.wfile.write(f"event: {event}\ndata: {data}\n\n".encode())
                    self.wfile.flush()
                    previous = tips
            except OSError:
                pass
            finally:
                streams.release()

        def send_websocket(self):
            self.close_connection = True
            origin = self.headers.get("Origin")
            if origin:
                try:
                    parsed = urlsplit(origin)
                    same_host = parsed.scheme in {"http", "https"} and parsed.netloc.lower() == self.headers.get("Host", "").lower()
                except ValueError:
                    same_host = False
                if not same_host:
                    self.send_error(403)
                    return
            if not streams.acquire(blocking=False):
                self.send_error(503)
                return
            try:
                ws = WSConnection(ConnectionType.SERVER)
                try:
                    headers = [(name.encode("ascii"), value.encode("latin-1")) for name, value in self.headers.items()]
                    ws.initiate_upgrade_connection(headers, self.path)
                    sec_hdrs = [(k.encode("ascii"), v.encode("ascii")) for k, v in self._security_headers(allow_wasm=False).items()]
                    response = ws.send(AcceptConnection(extra_headers=sec_hdrs))
                except (LocalProtocolError, RemoteProtocolError, UnicodeError):
                    self.send_error(400)
                    return
                self.connection.settimeout(5)
                self.connection.sendall(response)
                previous = None
                while True:
                    if select([self.connection], [], [], 0)[0]:
                        data = self.connection.recv(4096)
                        if not data:
                            return
                        ws.receive_data(data)
                        for event in ws.events():
                            if isinstance(event, CloseConnection):
                                self.connection.sendall(ws.send(event.response()))
                                return
                            if isinstance(event, Ping):
                                self.connection.sendall(ws.send(event.response()))
                            if isinstance(event, Message):
                                self.connection.sendall(ws.send(CloseConnection(code=1008, reason="Read-only stream")))
                                return
                    tips = explorer.wait_for_tips(previous)
                    update = {"type": "heartbeat"} if tips == previous else {"type": "chain", "sources": tips}
                    self.connection.sendall(ws.send(TextMessage(data=json.dumps(update))))
                    previous = tips
            except (OSError, LocalProtocolError, RemoteProtocolError):
                pass
            finally:
                streams.release()

        def _redirect_308(self, location: str):
            self.send_response(308)
            self.send_header("Location", location)
            self.send_header("Content-Length", "0")
            self.end_headers()

        def _same_origin_browser_ok(self) -> bool:
            origin = self.headers.get("Origin", "")
            sfs = self.headers.get("Sec-Fetch-Site", "")
            if sfs and sfs not in ("same-origin", "none"):
                return False
            if not origin:
                return False
            try:
                parsed = urlsplit(origin)
                return parsed.scheme in ("http", "https") and parsed.netloc.lower() == self.headers.get("Host", "").lower()
            except ValueError:
                return False

        def do_POST(self):
            url = urlsplit(self.path)
            if url.path in ("/api/browser-work/lease", "/api/browser-work/submit"):
                if not self._same_origin_browser_ok():
                    self.send(403, b'{"error":"cross_origin_forbidden"}', "application/json")
                    return
                gw_port = getattr(explorer, "gateway_port", None)
                if not gw_port:
                    self.send(503, b'{"error":"browser_work_unavailable"}', "application/json")
                    return
                if self.headers.get("Transfer-Encoding"):
                    self.send(400, b'{"error":"transfer_encoding_rejected"}', "application/json")
                    return
                cl_values = self.headers.get_all("Content-Length") or []
                if len(cl_values) > 1:
                    self.send(400, b'{"error":"duplicate_content_length"}', "application/json")
                    return
                try:
                    length = int(cl_values[0]) if cl_values else 0
                except ValueError:
                    self.send(400, b'{"error":"invalid_length"}', "application/json")
                    return
                if length <= 0:
                    self.send(400, b'{"error":"empty_body"}', "application/json")
                    return
                if length > 8192:
                    self.send(413, b'{"error":"body_too_large"}', "application/json")
                    return
                payload = self.rfile.read(length)
                target = "/api/work/lease" if url.path.endswith("/lease") else "/api/work/submit"
                import urllib.request as _ur
                import urllib.error as _ue
                peer_ip = self.client_address[0]
                client_ip = (self.headers.get("X-Upow-Client") or peer_ip) if peer_ip in ("127.0.0.1", "::1") else peer_ip
                req = _ur.Request(
                    f"http://127.0.0.1:{gw_port}{target}",
                    data=payload,
                    method="POST",
                    headers={
                        "Content-Type": "application/json",
                        "X-Upow-Client": client_ip,
                    },
                )
                try:
                    with _ur.urlopen(req, timeout=8) as r:
                        ra = r.headers.get("Retry-After")
                        eh = {"Retry-After": ra} if ra else None
                        self.send(r.status, r.read(), "application/json", extra_headers=eh)
                except _ue.HTTPError as e:
                    ra = e.headers.get("Retry-After") if e.headers else None
                    eh = {"Retry-After": ra} if ra else None
                    self.send(e.code, e.read(), "application/json", extra_headers=eh)
                except Exception:
                    self.send(503, b'{"error":"work_gateway_unavailable"}', "application/json")
                return
            self.send(404, b'{"error":"not_found"}', "application/json")

        def do_GET(self):
            url = urlsplit(self.path)
            query = parse_qs(url.query, max_num_fields=12)
            origin = seo.resolve_origin(self.headers)
            if url.path == "/api/pools" or url.path.startswith("/api/pools/"):
                slug = None if url.path == "/api/pools" else url.path[len("/api/pools/"):]
                status, payload = pools.response(slug)
                self.send(status, json.dumps(payload, allow_nan=False).encode(), "application/json")
                return
            # Current edition only: never silently fall back to older whitepaper revisions.
            wp_md = WHITEPAPER_MD_PATH
            wp_pdf = WHITEPAPER_PDF_PATH

            # Static root icons, PWA manifest, and OpenGraph image
            if url.path in seo.STATIC_FILES:
                fname, mime = seo.STATIC_FILES[url.path]
                cand = (STATIC_DIR / fname).resolve()
                if cand.is_file() and str(cand).startswith(str(STATIC_DIR.resolve())):
                    self.send(200, cand.read_bytes(), mime, cache_control="public, max-age=86400")
                    return
                self.send(404, b'{"error":"asset_not_found"}', "application/json")
                return

            # Search Engine & AI Agentic Discovery endpoints
            if url.path == "/robots.txt":
                self.send(200, seo.build_robots_txt(origin), "text/plain", cache_control="public, max-age=300")
                return
            if url.path == "/sitemap.xml":
                spa_lm = file_mtime_date(SPA_DIST_DIR / "index.html")
                guide_lm = file_mtime_date(GUIDE_MD_PATH)
                wp_md_lm = file_mtime_date(wp_md)
                wp_pdf_lm = file_mtime_date(wp_pdf)
                lastmod_map = {
                    "/": spa_lm,
                    "/mine/": spa_lm,
                    "/guide": guide_lm,
                    "/whitepaper": wp_md_lm,
                    "/whitepaper.pdf": wp_pdf_lm,
                    "/legal": spa_lm,
                }
                self.send(200, seo.build_sitemap_xml(origin, lastmod_map), "application/xml", cache_control="public, max-age=300")
                return
            if url.path == "/llms.txt":
                self.send(200, seo.build_llms_txt(origin, APP_VERSION, NETWORK_NAME, _current_tip_height()), "text/markdown", cache_control="public, max-age=300")
                return
            if url.path == "/llms-full.txt":
                self.send(200, seo.build_llms_full_txt(origin, APP_VERSION, NETWORK_NAME, _current_tip_height(), GUIDE_MD_PATH, wp_md), "text/markdown", cache_control="public, max-age=300")
                return
            if url.path == "/openapi.json":
                self.send(200, seo.build_openapi_json(origin, APP_VERSION, NETWORK_NAME), "application/json", cache_control="public, max-age=300")
                return
            if url.path in ("/.well-known/ard.json", "/.well-known/ai-catalog.json"):
                self.send(200, seo.build_ard_json(origin, APP_VERSION, NETWORK_NAME), "application/ai-catalog+json", cache_control="public, max-age=300")
                return
            if url.path == "/.well-known/agent-card.json":
                self.send(200, seo.build_agent_card_json(origin, APP_VERSION, NETWORK_NAME), "application/json", cache_control="public, max-age=300")
                return
            if url.path == "/.well-known/ai-plugin.json":
                self.send(200, seo.build_ai_plugin_json(origin, APP_VERSION), "application/json", cache_control="public, max-age=300")
                return

            qs_suffix = f"?{url.query}" if url.query else ""
            if url.path in ("/guide/", "/integration-guide", "/integration-guide/"):
                self._redirect_308("/guide" + qs_suffix)
                return
            if url.path == "/mine":
                self._redirect_308("/mine/" + qs_suffix)
                return
            if url.path in ("/addresses", "/addresses/"):
                self._redirect_308("/explorer/addresses" + qs_suffix)
                return
            if url.path in ("/mempool", "/mempool/"):
                self._redirect_308("/explorer/mempool" + qs_suffix)
                return
            if url.path in ("/status", "/status/"):
                self._redirect_308("/explorer/status" + qs_suffix)
                return
            if url.path == "/explorer/":
                self._redirect_308("/explorer" + qs_suffix)
                return

            # Markdown-for-Agents negotiation on core HTML routes
            if url.path in ("/", "/explorer", "/explorer/supply", "/explorer/status", "/guide", "/whitepaper") and seo.wants_markdown(self.headers, query):
                self.send(
                    200,
                    seo.build_route_markdown(url.path, origin, APP_VERSION, NETWORK_NAME, _current_tip_height(), GUIDE_MD_PATH, wp_md),
                    "text/markdown",
                    cache_control="public, max-age=60",
                )
                return

            if url.path == "/api/docs/guide":
                if GUIDE_MD_PATH.is_file():
                    self.send(200, json.dumps({
                        "title": f"U-PoW {APP_VERSION} Integration Guide",
                        "version": APP_VERSION,
                        "network": NETWORK_NAME,
                        "updated_unix": int(GUIDE_MD_PATH.stat().st_mtime),
                        "markdown": GUIDE_MD_PATH.read_text(encoding="utf-8"),
                    }, ensure_ascii=False).encode(), "application/json")
                else:
                    self.send(404, b'{"error":"guide_not_found"}', "application/json")
                return
            if url.path == "/api/docs/whitepaper":
                if wp_md.is_file():
                    self.send(200, json.dumps({
                        "title": f"U-PoW {APP_VERSION} Technical Whitepaper",
                        "version": APP_VERSION,
                        "network": NETWORK_NAME,
                        "updated_unix": int(wp_md.stat().st_mtime),
                        "markdown": wp_md.read_text(encoding="utf-8"),
                    }, ensure_ascii=False).encode(), "application/json")
                else:
                    self.send(404, b'{"error":"whitepaper_markdown_not_found"}', "application/json")
                return
            if url.path == "/guide":
                spa_index = SPA_DIST_DIR / "index.html"
                if spa_index.is_file():
                    html_bytes = seo.render_ssr_html(spa_index.read_text(encoding="utf-8"), "/guide", origin, APP_VERSION, NETWORK_NAME, _current_tip_height())
                    self.send(200, html_bytes, "text/html", cache_control="public, max-age=60, stale-while-revalidate=300", extra_headers={"Link": '</llms.txt>; rel="alternate"; type="text/markdown", </openapi.json>; rel="describedby"; type="application/openapi+json", </.well-known/ard.json>; rel="ard", </.well-known/ai-catalog.json>; rel="ai-catalog"'})
                else:
                    self.send(200, render_guide_html(), "text/html")
                return
            if url.path == "/api/browser-work/status":
                gw_port = getattr(explorer, "gateway_port", None)
                self.send(200, json.dumps({"ok": bool(gw_port), "network": NETWORK_NAME, "version": APP_VERSION}).encode(), "application/json")
                return
            if url.path.startswith("/mine/"):
                rel = url.path[len("/mine/"):]
                # Unify /mine/ UI: serve the canonical React SPA shell with COOP/COEP headers.
                if rel in ("", "index.html"):
                    spa_index = SPA_DIST_DIR / "index.html"
                    if spa_index.is_file():
                        html_bytes = seo.render_ssr_html(
                            spa_index.read_text(encoding="utf-8"),
                            "/mine/",
                            origin,
                            APP_VERSION,
                            NETWORK_NAME,
                            _current_tip_height(),
                        )
                        self.send(
                            200,
                            html_bytes,
                            "text/html",
                            cache_control="no-store",
                            allow_wasm=True,
                            extra_headers={
                                "Cross-Origin-Opener-Policy": "same-origin",
                                "Cross-Origin-Embedder-Policy": "require-corp",
                                "Cross-Origin-Resource-Policy": "same-origin",
                                "Link": '</llms.txt>; rel="alternate"; type="text/markdown", </openapi.json>; rel="describedby"; type="application/openapi+json", </.well-known/ard.json>; rel="ard", </.well-known/ai-catalog.json>; rel="ai-catalog"',
                            },
                        )
                        return
                    rel = "index.html"
                if ".." in rel or "\\" in rel or rel.startswith("/"):
                    self.send(400, b'{"error":"bad_path"}', "application/json")
                    return
                candidate = (WEB_MINER_DIR / rel).resolve()
                if not (candidate.is_file() and str(candidate).startswith(str(WEB_MINER_DIR.resolve()))):
                    if rel in ("create.js", "keys.js", "keys.wasm"):
                        alt = (WEB_WALLET_DIR / rel).resolve()
                        if alt.is_file() and str(alt).startswith(str(WEB_WALLET_DIR.resolve())):
                            candidate = alt
                if candidate.is_file() and (
                    str(candidate).startswith(str(WEB_MINER_DIR.resolve()))
                    or (rel in ("create.js", "keys.js", "keys.wasm") and str(candidate).startswith(str(WEB_WALLET_DIR.resolve())))
                ):
                    mime = {
                        ".html": "text/html",
                        ".js": "text/javascript",
                        ".wasm": "application/wasm",
                        ".css": "text/css",
                    }.get(candidate.suffix.lower(), "application/octet-stream")
                    self.send(200, candidate.read_bytes(), mime, allow_wasm=True, extra_headers={
                        "Cross-Origin-Opener-Policy": "same-origin",
                        "Cross-Origin-Embedder-Policy": "require-corp",
                        "Cross-Origin-Resource-Policy": "same-origin",
                    })
                    return
                self.send(404, b'{"error":"not_found"}', "application/json")
                return
            if url.path == "/api/live":
                self.send_websocket()
                return
            if url.path == "/api/events":
                self.send_events()
                return
            if url.path == "/whitepaper.pdf":
                if wp_pdf.is_file():
                    self.send(
                        200,
                        wp_pdf.read_bytes(),
                        "application/pdf",
                        cache_control="public, max-age=3600",
                        extra_headers={"Content-Disposition": f'inline; filename="{wp_pdf.name}"'},
                    )
                else:
                    self.send(404, b'{"error":"whitepaper_not_built"}', "application/json")
                return
            if url.path == "/api/supply":
                source = parse_qs(url.query).get("view", ["pilot"])[0]
                if source not in explorer.sources:
                    self.send(400, b'{"error":"unknown_view"}', "application/json")
                    return
                fn, _ = explorer.sources[source]
                try:
                    with snapshot(fn) as db:
                        minted, burned, pruned_below = read_meta_u128(db)
                        h = int(db.execute("SELECT active_height FROM meta WHERE id=1").fetchone()[0])
                        self.send(200, json.dumps({
                            "version": APP_VERSION,
                            "network": NETWORK_NAME,
                            "height": h,
                            "pruned_below_height": pruned_below,
                            "max_supply": "uncapped",
                            "zero_premine": True,
                            "minted_atomic": str(minted),
                            "burned_atomic": str(burned),
                            "circulating_atomic": str(minted - burned),
                            "reward_info": reward_info_for_height(h),
                            "tail_annual_upow": 26_298_000,
                            "annual_inflation_rate": None,
                            "net_inflation_rate": None,
                            "history_note": "Observed annual inflation rates require 365.25 days of canonical history.",
                        }).encode(), "application/json")
                except (sqlite3.Error, OSError):
                    self.send(503, b'{"error":"supply_unavailable"}', "application/json")
                return
            if url.path == "/api/status":
                fn, port = explorer.sources["pilot"]
                live = api_get(port, "/v1/status")
                hr = normalize_hashrate(api_get(port, "/v1/network/hashrate") if live else None)
                peer_live = {}
                if len(explorer.sources) > 1:
                    peer_port = 4202 if port == 14202 else 14202
                    peer_live = api_get(peer_port, "/v1/status")
                    if peer_live and peer_live.get("network") not in (None, NETWORK_NAME):
                        peer_live = {}
                try:
                    with snapshot(fn) as db:
                        short_hr = compute_short_window_hashrate(recent_headers(db, 14), int(time()))
                except (sqlite3.Error, OSError):
                    short_hr = compute_short_window_hashrate([], int(time()))
                gw_port = getattr(explorer, "gateway_port", None)
                if gw_port:
                    gw_probe = api_get(gw_port, "/readyz")
                    if gw_probe.get("ready") is True:
                        gw_state = "healthy"
                    elif gw_probe:
                        gw_state = "degraded"
                    else:
                        gw_state = "not_probed"
                else:
                    gw_state = "unavailable"
                active_tip = live.get("active_tip") if isinstance(live.get("active_tip"), dict) else {}
                other_tip = peer_live.get("active_tip") if isinstance(peer_live.get("active_tip"), dict) else {}
                if other_tip and other_tip.get("id") and active_tip.get("id"):
                    if other_tip["id"] == active_tip["id"]:
                        same_tip = True
                        comparison_state = "agreed"
                    else:
                        same_tip = False
                        comparison_state = "tip_mismatch"
                    source_count = 2
                    independent_comparison = True
                else:
                    same_tip = None
                    comparison_state = "comparison_unavailable"
                    source_count = 1 if live else 0
                    independent_comparison = False
                self.send(200, json.dumps({
                    "schema_version": "1.1",
                    "version": APP_VERSION,
                    "git_revision": BUILD_GIT_REV,
                    "network": NETWORK_NAME,
                    "observed_at_unix": int(time()),
                    "source_count": source_count,
                    "independent_comparison": independent_comparison,
                    "same_tip": same_tip,
                    "comparison_state": comparison_state,
                    "components": {
                        "explorer": "healthy",
                        "node": "healthy" if live and live.get("ready") else "unavailable",
                        "gateway": gw_state,
                        "job_provider": "not_probed" if gw_port else "unavailable",
                        "hashrate_state": hr["display_state"],
                        "short_window_hashrate_state": short_hr["display_state"],
                    },
                    "short_window_hashrate": short_hr,
                    "active_height": active_tip.get("height") if active_tip else None,
                    "active_tip_id": active_tip.get("id") if active_tip else None,
                    "sync_stage": live.get("sync_stage") if live else "unavailable",
                    "peer_count": live.get("peer_count") if live else None,
                    "storage_health": live.get("storage_health") if live else "unavailable",
                    "scope_note": (
                        "Two local sources compared; independent operator diversity is not verified by loopback."
                        if source_count == 2
                        else "Single operator observation source; independent peer agreement is not established by one node."
                    ),
                }).encode(), "application/json")
                return
            if url.path == "/api/charts":
                source = parse_qs(url.query).get("view", ["pilot"])[0]
                if source not in explorer.sources:
                    self.send(400, b'{"error":"unknown_view"}', "application/json")
                    return
                fn, _ = explorer.sources[source]
                idx = explorer.indexes[source]
                try:
                    with idx.lock, snapshot(fn) as db:
                        idx.advance(db)
                        rows = recent_headers(db, 120)
                        rows.reverse()
                        series = []
                        miners = {}
                        for r in rows:
                            for owner in reward_owners(idx.blocks[r["height"]][1]):
                                address = owner_address(owner)
                                miners[address] = miners.get(address, 0) + 1
                            series.append({
                                "height": r["height"],
                                "time": r["timestamp"],
                                "bytes": r["body_bytes"],
                                "utilization_pct": round(r["body_bytes"] * 100.0 / 8388608, 2) if r["body_bytes"] is not None else None,
                                "relative_difficulty": relative_difficulty_str(r["target"]),
                                "tx_count": len(idx.blocks[r["height"]][1] or ()) if r["body_bytes"] is not None else None,
                            })
                        self.send(200, json.dumps({
                            "version": APP_VERSION,
                            "window_blocks": len(series),
                            "series": series,
                            "miner_distribution": [
                                {"address": a, "blocks": c}
                                for a, c in sorted(miners.items(), key=lambda x: -x[1])[:20]
                            ],
                            "note": "Counts show blocks paying each address. A shared block can appear for several addresses.",
                        }).encode(), "application/json")
                except (sqlite3.Error, OSError):
                    self.send(503, b'{"error":"charts_unavailable"}', "application/json")
                return
            if url.path.startswith("/assets/") and SPA_DIST_DIR.is_dir():
                rel = url.path.lstrip("/")
                if ".." not in rel and "\\" not in rel:
                    cand = (SPA_DIST_DIR / rel).resolve()
                    if cand.is_file() and str(cand).startswith(str(SPA_DIST_DIR.resolve())):
                        mime = {".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".png": "image/png", ".json": "application/json", ".wasm": "application/wasm"}.get(cand.suffix.lower(), "application/octet-stream")
                        self.send(200, cand.read_bytes(), mime, cache_control="public, max-age=31536000, immutable")
                        return
                self.send(404, b'{"error":"asset_not_found"}', "application/json")
                return
            canonical_spa = is_valid_spa_route(url.path)
            if canonical_spa is not None:
                spa_index = SPA_DIST_DIR / "index.html"
                if spa_index.is_file():
                    html_bytes = seo.render_ssr_html(
                        spa_index.read_text(encoding="utf-8"),
                        canonical_spa,
                        origin,
                        APP_VERSION,
                        NETWORK_NAME,
                        _current_tip_height(),
                    )
                    self.send(
                        200,
                        html_bytes,
                        "text/html",
                        cache_control="public, max-age=60, stale-while-revalidate=300",
                        extra_headers={"Link": '</llms.txt>; rel="alternate"; type="text/markdown", </openapi.json>; rel="describedby"; type="application/openapi+json", </.well-known/ard.json>; rel="ard", </.well-known/ai-catalog.json>; rel="ai-catalog"'},
                    )
                    return
                if canonical_spa == "/guide":
                    self.send(200, render_guide_html(), "text/html")
                    return
                missing_html = (
                    f"<!doctype html><html lang='en'><head><meta charset='utf-8'>"
                    f"<meta name='viewport' content='width=device-width,initial-scale=1'>"
                    f"<title>U-PoW v{APP_VERSION} — UI Build Missing</title></head>"
                    f"<body style='background:#0e1013;color:#f2f1ed;font-family:system-ui,sans-serif;padding:2rem'>"
                    f"<h1>U-PoW Explorer UI Not Built</h1>"
                    f"<p>The production frontend bundle at <code>apps/explorer/dist/index.html</code> is missing. "
                    f"Run <code>npm --prefix apps/explorer/ui run build</code>.</p></body></html>"
                ).encode("utf-8")
                self.send(503, missing_html, "text/html")
                return
            if url.path not in {"/api/dashboard", "/api/blocks", "/api/transactions", "/api/search", "/api/addresses", "/api/mempool"}:
                self.send(404, b'{"error":"not_found"}', "application/json")
                return
            try:
                payload = explorer.get(url.path, parse_qs(url.query, max_num_fields=12))
                status = 200 if payload is not None else 404
            except ValueError as error:
                status, payload = 400, {"error": str(error)}
            except (sqlite3.Error, OSError, IndexError, TypeError, struct.error):
                status, payload = 503, {"error": "Cannot read chain view now."}
            if payload is None:
                payload = {"error": "No results on the active chain."}
            self.send(status, json.dumps(payload, ensure_ascii=False).encode(), "application/json")

    return Handler


if __name__ == "__main__":
    root = Path(os.environ.get("LOCALAPPDATA", "."))
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pilot-db", type=Path, default=root / "upow-testnet-2/chain.db")
    parser.add_argument("--desktop-db", type=Path, default=None)
    parser.add_argument("--gateway-port", type=int, default=48808)
    parser.add_argument("--port", type=int, default=48800)
    args = parser.parse_args()
    explorer = Explorer(args.pilot_db, args.desktop_db)
    explorer.gateway_port = args.gateway_port
    with ThreadingHTTPServer(("127.0.0.1", args.port), make_handler(explorer)) as server:
        stopping = Event()
        watcher = Thread(target=explorer.watch_tips, args=(stopping,), daemon=True)
        watcher.start()
        try:
            server.serve_forever()
        finally:
            stopping.set()
            watcher.join()
