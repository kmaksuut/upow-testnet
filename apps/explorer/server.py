"""Read-only U-PoW explorer. Serve the loopback listener through Tailscale Serve."""

import argparse
import hashlib
import json
import os
import re
import sqlite3
import struct
from contextlib import contextmanager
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

HERE = Path(__file__).resolve().parent
HEX_ID = re.compile(r"[0-9a-f]{96}")
BASE32 = "qpzry9x8gf2tvdw0s3jn54khce6mua7l"
BECH32M = 0x2BC830A3
# UPOW-TESTNET-1 display constants from upow-primitives/constants.rs and upow-consensus/monetary.rs.
NOMINAL_MAX_SUPPLY = 2_100_000_000_000_000
EXACT_MAX_MINTED = 2_099_999_986_350_000
TARGET_BLOCK_SECONDS = 120
MEMPOOL_PAGE_SIZE = 25
READ_FILES = {"/": ("home.html", "text/html"), "/explorer": ("index.html", "text/html"),
              "/orbit.js": ("orbit.js", "text/javascript"), "/legal": ("legal.html", "text/html"),
              "/addresses": ("index.html", "text/html"),
              "/mempool": ("index.html", "text/html"), "/style.css": ("style.css", "text/css"),
              "/app.js": ("app.js", "text/javascript")}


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
    for value in [3, 3, 3, 0, 21, 20, 14, *values]:
        top = code >> 25
        code = ((code & 0x1FFFFFF) << 5) ^ value
        for shift, generator in enumerate((0x3B6A57B2, 0x26508E6D, 0x1EA119FA, 0x3D4233DD, 0x2A1462B3)):
            if (top >> shift) & 1:
                code ^= generator
    return code


def owner_address(owner):
    words = convert_bits(b"\x01" + owner, 8, 5, True)
    check = address_checksum([*words, 0, 0, 0, 0, 0, 0]) ^ BECH32M
    return "utn1" + "".join(BASE32[v] for v in [*words, *((check >> (5 * i)) & 31 for i in range(5, -1, -1))])


def supply_view(minted, burned):
    return {
        "minted_atomic": str(minted),
        "burned_atomic": str(burned),
        "circulating_atomic": str(minted - burned),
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
    if len(value) != 89 or not value.startswith("utn1"):
        raise ValueError("Enter a valid pilot address.")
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


def miner_view(height, index):
    rows = index.blocks[height][1]
    if rows and rows[0][3] == 0 and rows[0][5]:
        owner, reward = rows[0][5][0]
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
        output_rows.append({"address": address, "atomic": str(amount), "kind": kind})
    return {
        "txid": txid, "height": height, "block_id": block_id, "kind": "reward" if ordinal == 0 else "transfer",
        "confirmations": tip - height + 1, "inputs": input_rows,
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
        if not first or first[0].hex() != "d48d1a5e73d671009dd206c7237cc355582e2ef2b159530dce37073689d82e01a8808540b3a8f9af0400cb01872ca2d6":
            raise ValueError("Expected UPOW-TESTNET-1 archive")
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
        self.sources = {"pilot": (pilot_db, 14201)}
        if desktop_db is not None and Path(desktop_db).is_file():
            self.sources["desktop"] = (desktop_db, 4201)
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
            return self.mempool_page(source, filename, offset)
        pending_pool, pending = self.mempools[source].read() if path == "/api/search" and HEX_ID.fullmatch(q) else ({}, {})
        live = api_get(port, "/v1/status") if path == "/api/dashboard" else {}
        pool = api_get(port, "/v1/mempool/status") if path == "/api/dashboard" else {}
        storage = api_get(port, "/v1/storage/status") if path == "/api/dashboard" else {}
        peer_live = (
            api_get(4201 if port == 14201 else 14201, "/v1/status")
            if path == "/api/dashboard" and len(self.sources) > 1
            else {}
        )
        with index.lock, snapshot(filename) as db:
            index.advance(db)
            tip = len(index.blocks) - 1
            if path == "/api/dashboard":
                return self.dashboard(db, index, source, live, peer_live, pool, storage)
            if path == "/api/blocks":
                before = int(query.get("before", [str(tip+1)])[0])
                return [block_view(row, index) for row in recent_headers(db, 30, max(0, min(before, tip+1)))]
            if path == "/api/addresses":
                offset = max(0, int(query.get("offset", ["0"])[0]))
                balance_filter = query.get("balance", ["all"])[0]
                if balance_filter not in {"all", "zero"}:
                    raise ValueError("Unknown balance filter.")
                balances = {
                    owner: (total, immature, count)
                    for owner, total, immature, count in db.execute(
                        "SELECT owner,sum(amount),sum(CASE WHEN is_coinbase=1 AND created_height+100>? "
                        "THEN amount ELSE 0 END),count(*) FROM utxo GROUP BY owner", (tip + 1,)
                    )
                }
                known = set(index.history) | set(balances)
                zero_balance = known - {owner for owner, balance in balances.items() if balance[0] > 0}
                addresses = sorted(zero_balance if balance_filter == "zero" else known, key=lambda owner: (
                    -balances.get(owner, (0, 0, 0))[0], owner,
                ))
                page = []
                for rank, owner in enumerate(addresses[offset:offset+50], offset + 1):
                    total, immature, count = balances.get(owner, (0, 0, 0))
                    page.append({"rank": rank, "address": owner_address(owner), "total_atomic": str(total),
                                 "spendable_atomic": str(total - immature), "utxos": count,
                                 "history_count": len(index.history.get(owner, ()))})
                return {"height": tip, "total_addresses": len(known), "zero_balance_addresses": len(zero_balance),
                        "matched_addresses": len(addresses), "history_complete": index.missing_bodies == 0, "rows": page,
                        "next_offset": offset + 50 if offset + 50 < len(addresses) else None,
                        "previous_offset": max(0, offset - 50) if offset else None}
            if path != "/api/search":
                return None
            offset = max(0, min(int(query.get("offset", ["0"])[0]), 1_000_000))
            if q.isdecimal() and len(q) <= 15 and int(q) <= tip:
                return self.block_detail(db, index, int(q), tip, offset)
            if HEX_ID.fullmatch(q):
                hit = index.txs.get(q)
                if hit:
                    return {"type": "transaction", **tx_view(hit, tip, index)}
                active = db.execute("SELECT height FROM active_chain WHERE block_id=?", (bytes.fromhex(q),)).fetchone()
                if active:
                    return self.block_detail(db, index, active[0], tip, offset)
                if q in pending and pending_pool.get("tip_id") == index.blocks[tip][0].hex():
                    return {"type": "pending_transaction", "source": source, **pending[q]}
                return None
            if q.startswith("utn1"):
                owner = decode_owner(q)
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
                filtered = (item for item in owner_activity(index, owner) if direction == "all" or item["kind"] == direction)
                latest = list(islice(filtered, offset, offset + 51))
                return {"type": "address", "address": q, "total_atomic": str(total),
                        "spendable_atomic": str(total - immature), "immature_atomic": str(immature),
                        "utxos": len(rows), "history_count": len(activity), "seen_on_chain": bool(activity or rows),
                        "tip_height": tip, "tip_id": index.blocks[tip][0].hex(), "history_complete": index.missing_bodies == 0,
                        "next_offset": offset + 50 if len(latest) > 50 else None, "activity": latest[:50]}
            return None

    def mempool_page(self, source, filename, offset):
        pool, pending = self.mempools[source].read()
        with snapshot(filename) as db:
            tip = db.execute("SELECT active_tip_id FROM meta WHERE id=1").fetchone()
        if tip is None or pool.get("tip_id") != tip[0].hex() or "tx_count" not in pool:
            return {"source": source, "available": False, "rows": []}
        count = pool["tx_count"]
        rows = sorted(pending.values(), key=lambda item: (item["seen_unix_ms"], item["txid"]), reverse=True)
        offset = min(offset, max(0, (len(rows) - 1) // MEMPOOL_PAGE_SIZE) * MEMPOOL_PAGE_SIZE)
        end = offset + MEMPOOL_PAGE_SIZE
        return {"source": source, "available": True, "tx_count": count,
                "complete": len(rows) == count, "rows": rows[offset:end],
                "next_offset": end if end < len(rows) else None,
                "previous_offset": max(0, offset - MEMPOOL_PAGE_SIZE) if offset else None}

    def block_detail(self, db, index, height, tip, offset):
        row = recent_headers(db, 1, height+1)[0]
        txs = index.blocks[height][1] or ()
        return {"type": "block", **block_view(row, index),
                "next_offset": offset + 100 if offset + 100 < len(txs) else None,
                "transactions": [tx_view(tx, tip, index) for tx in txs[offset:offset+100]]}

    def dashboard(self, db, index, source, live, other, pool, storage):
        headers = recent_headers(db, 121)
        tip = headers[0]
        old = headers[-1]
        elapsed = tip["timestamp"] - old["timestamp"]
        height = tip["height"]
        span = height - old["height"]
        work_delta = int.from_bytes(tip["cum_work"], "big") - int.from_bytes(old["cum_work"], "big")
        meta = db.execute("SELECT total_minted,total_burned,pruned_below_height FROM meta WHERE id=1").fetchone()
        candidate = live.get("candidate_header_tip")
        other_tip = other.get("active_tip")
        this_id = tip["block_id"].hex()
        transfers = (tx for tx in reversed(index.txs.values()) if tx[3] != 0)
        recent_transactions = [tx_view(tx, height, index) for tx in islice(transfers, 12)]
        return {
            "sources": list(self.sources.keys()),
            "source": source, "network": live.get("network", "UPOW-TESTNET-1"),
            "chain_id": live.get("chain_id"), "genesis_id": live.get("genesis_id"),
            "updated": int(time()), "live": bool(live), "active": block_view(tip, index),
            "candidate": candidate, "other_active": other_tip, "same_tip": bool(other_tip and other_tip["id"] == this_id),
            "peers": live.get("peer_count"), "mempool": pool.get("tx_count") if pool.get("tip_id") == this_id else None,
            "spool_bytes": live.get("spool_used_bytes"), "pruned_below": meta["pruned_below_height"],
            "storage": {key: storage.get(key) for key in (
                "db_file_bytes", "wal_file_bytes", "shm_file_bytes", "spool_bytes", "utxo_count",
            )} if storage.get("active_tip_id") == this_id else {},
            "minted_atomic": str(meta["total_minted"]), "burned_atomic": str(meta["total_burned"]),
            "supply": supply_view(meta["total_minted"], meta["total_burned"]),
            "target_block_seconds": TARGET_BLOCK_SECONDS,
            "work_per_second": work_delta / elapsed if elapsed >= 60 and span else None,
            "average_block_seconds": elapsed / span if elapsed > 0 and span else None,
            "sample_blocks": span, "sample_seconds": elapsed,
            "blocks": [block_view(row, index) for row in headers[:18]],
            "transactions": recent_transactions,
        }


def make_handler(explorer):
    streams = BoundedSemaphore(24)

    class Handler(BaseHTTPRequestHandler):
        def log_request(self, code="-", size="-"):
            # Avoid recording address and transaction search strings.
            self.log_message("GET %s %s", urlsplit(self.path).path, code)

        def send(self, status, data, content_type):
            self.send_response(status)
            self.send_header("Content-Type", content_type if content_type == "application/pdf" else content_type + "; charset=utf-8")
            self.send_header("Content-Length", str(len(data)))
            self.send_header("Cache-Control", "no-store")
            self.send_header("X-Content-Type-Options", "nosniff")
            self.send_header("Content-Security-Policy", "default-src 'self'; frame-ancestors 'none'")
            self.end_headers()
            self.wfile.write(data)

        def send_events(self):
            if not streams.acquire(blocking=False):
                self.send(503, b'{"error":"Live connection limit reached."}', "application/json")
                return
            try:
                self.connection.settimeout(5)
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream; charset=utf-8")
                self.send_header("Cache-Control", "no-store")
                self.send_header("X-Content-Type-Options", "nosniff")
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
                    response = ws.send(AcceptConnection())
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

        def do_GET(self):
            url = urlsplit(self.path)
            if url.path == "/api/live":
                self.send_websocket()
                return
            if url.path == "/api/events":
                self.send_events()
                return
            if url.path in READ_FILES:
                file, kind = READ_FILES[url.path]
                if url.path == "/" and ("q" in parse_qs(url.query) or "view" in parse_qs(url.query)):
                    file = "index.html"
                self.send(200, (HERE / file).read_bytes(), kind)
                return
            try:
                payload = explorer.get(url.path, parse_qs(url.query, max_num_fields=5)) if url.path in {
                    "/api/dashboard", "/api/blocks", "/api/search", "/api/addresses", "/api/mempool"
                } else None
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
    parser.add_argument("--pilot-db", type=Path, default=root / "upow-testnet-1/chain.db")
    parser.add_argument("--desktop-db", type=Path, default=None)
    parser.add_argument("--port", type=int, default=48800)
    args = parser.parse_args()
    explorer = Explorer(args.pilot_db, args.desktop_db)
    with ThreadingHTTPServer(("127.0.0.1", args.port), make_handler(explorer)) as server:
        stopping = Event()
        watcher = Thread(target=explorer.watch_tips, args=(stopping,), daemon=True)
        watcher.start()
        try:
            server.serve_forever()
        finally:
            stopping.set()
            watcher.join()
