#!/usr/bin/env python3
"""Automated Phase 8.9.1 verification for apps/explorer/server.py.

Runs strictly against a read-only SQLite snapshot copied to a temporary directory
(or the live chain DB opened strictly with ?mode=ro via sqlite3 backup API).
Never modifies the live chain database or running Explorer server.
"""

import argparse
import base64
import json
import os
import pathlib
import socket
import sqlite3
import sys
import tempfile
import threading
import urllib.request
from http.server import ThreadingHTTPServer
from unittest.mock import patch
from urllib.parse import parse_qs, urlsplit

ROOT = pathlib.Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "apps" / "explorer"))

import server as exp
from wsproto import ConnectionType, WSConnection
from wsproto.events import CloseConnection, Request, TextMessage


def get_json(url):
    with urllib.request.urlopen(url, timeout=10) as r:
        assert r.status == 200, f"{url}: status={r.status}"
        return json.loads(r.read().decode("utf-8"))


def test_mempool(port, explorer, tip_id):
    base = f"http://127.0.0.1:{port}"
    first, second = "a1" * 48, "b2" * 48
    feed = {"boot_id": "boot-a", "events": []}
    pool = {"tip_id": tip_id, "tx_count": 1}
    mempool = explorer.mempools["pilot"]

    def record(seq, event_type, txid):
        feed["events"].append({"seq": seq, "event_type": event_type, "unix_ms": 1000 + seq,
                               "payload": {"txid": txid}})

    def fake_api(_port, path):
        if path.startswith("/v1/events?"):
            since = int(parse_qs(urlsplit(path).query)["since_seq"][0])
            return {**feed, "events": [event for event in feed["events"] if event["seq"] > since]}
        assert path == "/v1/mempool/status", path
        return pool.copy()

    def page():
        mempool.next_refresh = 0
        return get_json(f"{base}/api/mempool")

    record(1, "mempool_admit", first)
    record(2, "mempool_reject", first)
    with patch.object(exp, "api_get", fake_api):
        pending = page()
        assert pending["complete"] and [tx["txid"] for tx in pending["rows"]] == [first]
        detail = get_json(f"{base}/api/search?q={first}")
        assert detail["type"] == "pending_transaction" and detail["confirmations"] == 0

        record(3, "mempool_confirm", first)
        pool["tx_count"] = 0
        assert page()["rows"] == []

        record(7, "mempool_requeue", first)
        pool["tx_count"] = 2
        current = page()
        assert not current["complete"] and [tx["txid"] for tx in current["rows"]] == [first]

        feed["boot_id"] = "boot-b"
        feed["events"].clear()
        record(1, "mempool_admit", second)
        pool["tx_count"] = 1
        current = page()
        assert current["complete"] and [tx["txid"] for tx in current["rows"]] == [second]
        pool["tip_id"] = "00" * 48
        assert not page()["available"]


def test_websocket_and_sse(port):
    # 1. Cross-origin WebSocket upgrade MUST be rejected with 403
    sock = socket.create_connection(("127.0.0.1", port), timeout=5)
    try:
        key = base64.b64encode(os.urandom(16)).decode("ascii")
        req = (
            f"GET /api/live HTTP/1.1\r\n"
            f"Host: 127.0.0.1:{port}\r\n"
            f"Origin: https://evil.example\r\n"
            f"Upgrade: websocket\r\n"
            f"Connection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\n"
            f"Sec-WebSocket-Version: 13\r\n\r\n"
        )
        sock.sendall(req.encode("ascii"))
        head = sock.recv(1024).decode("latin-1")
        assert "403" in head.splitlines()[0], f"expected 403 cross-origin, got: {head.splitlines()[0]}"
    finally:
        sock.close()

    # 2. Same-origin WebSocket connects, receives chain payload without secrets, rejects client message with 1008
    sock = socket.create_connection(("127.0.0.1", port), timeout=8)
    try:
        ws = WSConnection(ConnectionType.CLIENT)
        sock.sendall(ws.send(Request(host=f"127.0.0.1:{port}", target="/api/live")))
        got_chain = None
        for _ in range(10):
            data = sock.recv(65536)
            assert data, "unexpected EOF before chain event"
            ws.receive_data(data)
            for ev in ws.events():
                if isinstance(ev, TextMessage):
                    msg = json.loads(ev.data)
                    if msg.get("type") == "chain":
                        got_chain = msg
                        break
            if got_chain is not None:
                break
        assert got_chain is not None, "did not receive WebSocket chain message"
        raw_txt = json.dumps(got_chain).lower()
        for forbidden in ("token", "secret", "private_key", "passphrase", "bearer"):
            assert forbidden not in raw_txt, f"forbidden field leaked over WS: {forbidden}"
        pilot_tip = got_chain["sources"]["pilot"]
        assert pilot_tip and "height" in pilot_tip and "supply" in pilot_tip
        assert int(pilot_tip["supply"]["circulating_atomic"]) == (
            int(pilot_tip["supply"]["minted_atomic"]) - int(pilot_tip["supply"]["burned_atomic"])
        )

        # Read-only stream MUST reject client data frames with close code 1008
        sock.sendall(ws.send(TextMessage(data="write-attempt")))
        close_code = None
        for _ in range(6):
            data = sock.recv(4096)
            if not data:
                break
            ws.receive_data(data)
            for ev in ws.events():
                if isinstance(ev, CloseConnection):
                    close_code = ev.code
                    break
            if close_code is not None:
                break
        assert close_code == 1008, f"expected WS close 1008, got {close_code}"
    finally:
        sock.close()

    # 3. SSE fallback /api/events returns text/event-stream with chain event
    req = urllib.request.Request(f"http://127.0.0.1:{port}/api/events")
    with urllib.request.urlopen(req, timeout=8) as r:
        assert "text/event-stream" in (r.headers.get("Content-Type") or "")
        lines = []
        for _ in range(10):
            line = r.readline().decode("utf-8")
            if not line:
                break
            lines.append(line.strip())
            if line.startswith("data: ") and "pilot" in line:
                break
        joined = "\n".join(lines)
        assert "event: chain" in joined, f"SSE missing chain event: {joined}"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--source-db", type=pathlib.Path, default=None)
    args = ap.parse_args()

    src_db = args.source_db or (pathlib.Path(os.environ["LOCALAPPDATA"]) / "upow-pilot-881" / "chain" / "chain.db")
    if not src_db.is_file():
        raise SystemExit(f"missing source DB: {src_db}")

    with tempfile.TemporaryDirectory(prefix="upow-exp-test-") as td:
        snap_db = pathlib.Path(td) / "chain.db"
        # Safe online read-only SQLite snapshot into tempdir
        src = sqlite3.connect(src_db.resolve().as_uri() + "?mode=ro", uri=True, timeout=5)
        dst = sqlite3.connect(str(snap_db))
        try:
            src.backup(dst)
        finally:
            dst.close()
            src.close()

        explorer = exp.Explorer(snap_db)
        stopping = threading.Event()
        watcher = threading.Thread(target=explorer.watch_tips, args=(stopping,), daemon=True)
        watcher.start()
        srv = ThreadingHTTPServer(("127.0.0.1", 0), exp.make_handler(explorer))
        port = srv.server_address[1]
        st = threading.Thread(target=srv.serve_forever, daemon=True)
        st.start()
        try:
            dash = get_json(f"http://127.0.0.1:{port}/api/dashboard")
            assert dash["active"]["height"] >= 0
            sup = dash["supply"]
            assert int(sup["circulating_atomic"]) == int(sup["minted_atomic"]) - int(sup["burned_atomic"])
            assert int(sup["remaining_to_mint_atomic"]) == int(sup["scheduled_max_atomic"]) - int(sup["minted_atomic"])

            addrs = get_json(f"http://127.0.0.1:{port}/api/addresses")
            assert addrs["total_addresses"] >= 1
            test_addr = None
            for row in addrs["rows"]:
                if row["history_count"] > 0:
                    test_addr = row["address"]
                    break
            assert test_addr is not None

            all_act = get_json(f"http://127.0.0.1:{port}/api/search?q={test_addr}&direction=all&offset=0")
            assert all_act["type"] == "address"
            assert "tip_id" in all_act and "tip_height" in all_act
            for item in all_act["activity"]:
                assert "fee_atomic" in item and "burn_atomic" in item
                assert item["kind"] in {"incoming", "outgoing", "reward"}

            for d in ("incoming", "outgoing", "reward"):
                res = get_json(f"http://127.0.0.1:{port}/api/search?q={test_addr}&direction={d}&offset=0")
                assert all(item["kind"] == d for item in res["activity"]), f"direction filter failed for {d}"

            # Check invalid direction rejected with 400
            try:
                urllib.request.urlopen(f"http://127.0.0.1:{port}/api/search?q={test_addr}&direction=bogus", timeout=5)
                raise AssertionError("expected HTTP 400 for bogus direction")
            except urllib.error.HTTPError as e:
                assert e.code == 400

            # Check pagination when > 50 entries exist
            if all_act["history_count"] > 50:
                assert all_act["next_offset"] == 50
                page2 = get_json(f"http://127.0.0.1:{port}/api/search?q={test_addr}&direction=all&offset=50")
                assert len(page2["activity"]) >= 1
                ids1 = {x["txid"] for x in all_act["activity"]}
                ids2 = {x["txid"] for x in page2["activity"]}
                assert ids1.isdisjoint(ids2), "pagination pages overlapped"

            # Verify fee & burn present on a real transfer if any exist in snapshot
            burn_seen = False
            txs = dash.get("transactions") or []
            if txs:
                sender = (txs[0].get("senders") or [{}])[0].get("address")
                if sender:
                    s_out = get_json(f"http://127.0.0.1:{port}/api/search?q={sender}&direction=outgoing&offset=0")
                    assert len(s_out["activity"]) >= 1
                    assert int(s_out["activity"][0]["fee_atomic"]) >= 0
                    burn_seen = any(int(x["burn_atomic"]) > 0 for x in s_out["activity"])

            test_mempool(port, explorer, dash["active"]["block_id"])
            test_websocket_and_sse(port)
            print(
                f"EXPLORER_PHASE891_PASS height={dash['active']['height']} "
                f"addr_history={all_act['history_count']} filters=all/in/out/reward "
                f"mempool=ok ws=ok ws_origin_403=ok ws_readonly_1008=ok sse=ok burn_seen={burn_seen}"
            )
        finally:
            stopping.set()
            srv.shutdown()
            srv.server_close()
            watcher.join(timeout=3)


if __name__ == "__main__":
    main()
