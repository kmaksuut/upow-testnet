#!/usr/bin/env python3
"""Unit & concurrency tests for U-PoW 1.0.2 pilot-gateway.py and gateway_router.py."""
from __future__ import annotations

import importlib.util
import json
import sys
import threading
import time
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parent


def load_mod(name: str, filename: str):
    spec = importlib.util.spec_from_file_location(name, ROOT / filename)
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


gw = load_mod("pilot_gateway", "pilot-gateway.py")
router_mod = load_mod("gateway_router", "gateway_router.py")


def encode_ut21(owner_bytes: bytes) -> str:
    payload = [1] + list(owner_bytes)
    acc = bits = 0
    ret = []
    for v in payload:
        acc = (acc << 8) | v
        bits += 8
        while bits >= 5:
            bits -= 5
            ret.append((acc >> bits) & 31)
    if bits:
        ret.append((acc << (5 - bits)) & 31)
    hrp_exp = [ord(c) >> 5 for c in "ut2"] + [0] + [ord(c) & 31 for c in "ut2"]
    pm = gw._bech32_polymod(hrp_exp + ret + [0] * 6) ^ gw._BECH32M_CONST
    chk = [(pm >> 5 * (5 - i)) & 31 for i in range(6)]
    return "ut21" + "".join(gw._BECH32_CHARSET[d] for d in (ret + chk))


def req_json(url: str, method: str = "GET", body: dict | None = None, headers: dict | None = None):
    data = json.dumps(body).encode("utf-8") if body is not None else None
    hdrs = dict(headers or {})
    if data is not None:
        hdrs.setdefault("Content-Type", "application/json")
    r = urllib.request.Request(url, data=data, method=method, headers=hdrs)
    try:
        with urllib.request.urlopen(r, timeout=5) as resp:
            return resp.status, json.loads(resp.read().decode("utf-8")), dict(resp.headers)
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read().decode("utf-8")), dict(e.headers)


def run_tests():
    # K08 lossless u64 boundaries
    for val in [0, 1, 2**53 - 1, 2**53, 2**53 + 1, 2**63 - 1, 2**63, 2**64 - 2, 2**64 - 1]:
        assert gw.parse_lossless_u64(str(val)) == val
        assert gw.parse_lossless_u64(val) == val
    for bad in ["-1", "01", str(2**64), 2**64, -1, 1.5, True, "", "abc"]:
        try:
            gw.parse_lossless_u64(bad)
            raise AssertionError(f"should reject {bad!r}")
        except ValueError:
            pass

    # Bech32m ut21 valid vs retired utn1 rejected
    addr = encode_ut21(bytes(range(48)))
    assert gw._decode_ut21_owner_hex(addr) == bytes(range(48)).hex()
    try:
        gw._decode_ut21_owner_hex("utn1" + addr[4:])
        raise AssertionError("should reject retired utn1")
    except ValueError:
        pass

    # Height-0 bootstrap readiness + real stale logic
    tip0 = {"id": gw.EXPECTED_GENESIS_ID, "height": 0}
    node_state = {
        "network": gw.EXPECTED_NETWORK,
        "chain_id": gw.EXPECTED_CHAIN_ID,
        "genesis_id": gw.EXPECTED_GENESIS_ID,
        "ready": True,
        "peer_count": 2,
        "stalled": False,
        "last_fresh_contact_unix": int(time.time()),
        "active_tip": tip0,
    }
    assert gw.testnet_ready(200, node_state) is True
    assert gw.testnet_ready(200, {**node_state, "peer_count": 0}) is False
    assert gw.compute_is_stale(node_state)[0] is False
    assert gw.compute_is_stale({**node_state, "peer_count": 0})[0] is True
    assert gw.compute_is_stale({**node_state, "stalled": True})[0] is True

    # Mock upstream node API
    class MockNode(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            if self.path == "/v1/status":
                b = json.dumps(node_state).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(b)))
                self.end_headers()
                self.wfile.write(b)
                return
            if self.path == "/v1/network/hashrate":
                b = json.dumps({"state": "no_recent_blocks", "hashrate_hps": None, "window_secs": 7200}).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(b)))
                self.end_headers()
                self.wfile.write(b)
                return
            if self.path.startswith("/v1/tx/"):
                self.send_response(404)
                b = b'{"error":"not_found"}'
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(b)))
                self.end_headers()
                self.wfile.write(b)
                return
            self.send_response(404)
            self.end_headers()

        def do_POST(self):
            if self.path == "/v1/tx/submit":
                n = int(self.headers.get("Content-Length", "0"))
                _ = self.rfile.read(n)
                b = json.dumps({"ok": True, "txid": "aa" * 48}).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(b)))
                self.end_headers()
                self.wfile.write(b)
                return
            self.send_response(404)
            self.end_headers()

    class _MockNodeServer(ThreadingHTTPServer):
        request_queue_size = 128

    node_srv = _MockNodeServer(("127.0.0.1", 0), MockNode)
    node_port = node_srv.server_address[1]
    threading.Thread(target=node_srv.serve_forever, daemon=True).start()

    ipc_seq = [0]
    ipc_lock = threading.Lock()
    submitted = []

    def mock_ipc(req):
        if req["type"] == "get_node_mining_status":
            return {"type": "node_mining_status", "ready": True, "syncing": False, "peer_count": node_state["peer_count"]}
        if req["type"] == "get_mining_job":
            with ipc_lock:
                ipc_seq[0] += 1
                jid = f"real-{ipc_seq[0]}"
            return {
                "type": "job_issued",
                "job_id": jid,
                "parent_id_hex": gw.EXPECTED_GENESIS_ID,
                "height": 1,
                "nonce_start_str": str(2**64 - 64),
                "nonce_count_str": "64",
                "chain_id_hex": gw.EXPECTED_CHAIN_ID,
                "coinbase_tx_hex": "00",
                "coinbase_merkle_branch": [],
                "tx_count": 1,
            }
        if req["type"] == "submit_candidate":
            submitted.append(req)
            return {"type": "submit_result", "status": "committed"}
        return {"type": "error"}

    gw_srv = gw._BoundedThreadingHTTPServer(
        ("127.0.0.1", 0),
        gw.make_handler(
            f"http://127.0.0.1:{node_port}",
            "node-secret",
            "",
            "",
            "node-test",
            "archive",
            work_ipc_fn=mock_ipc,
            public_edge=True,
            max_global_leases=20,
            max_leases_per_client=2,
        ),
    )
    gw_port = gw_srv.server_address[1]
    threading.Thread(target=gw_srv.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{gw_port}"

    try:
        # Explicit readiness poll before burst test
        ready_ok = False
        deadline = time.monotonic() + 5.0
        while time.monotonic() < deadline:
            try:
                code, body, _ = req_json(f"{base}/readyz")
                if code == 200 and body.get("ready") is True:
                    ready_ok = True
                    break
            except OSError:
                time.sleep(0.05)
        assert ready_ok, "gateway /readyz did not become ready within 5s"

        # /api/network/hashrate
        code, body, _ = req_json(f"{base}/api/network/hashrate")
        assert code == 200 and body["hashrate"]["state"] == "no_recent_blocks"

        # /api/tx/{txid} preserves HTTP 404 (not 503!)
        code, body, _ = req_json(f"{base}/api/tx/{'00' * 48}")
        assert code == 404 and body["error"] == "tx_not_found"

        # --public-edge allows submit-signed without Bearer token
        r = urllib.request.Request(
            f"{base}/api/tx/submit-signed",
            data=b"\x01\x02\x03",
            method="POST",
            headers={"Content-Type": "application/octet-stream", "X-Upow-Client": "203.0.113.9"},
        )
        with urllib.request.urlopen(r, timeout=4) as resp:
            assert resp.status == 200

        # 20 concurrent distinct clients get leases without FIFO eviction, 21st gets 429 Retry-After
        leases = {}
        errs = []
        thread_errs = []
        lock = threading.Lock()
        barrier = threading.Barrier(21)

        def worker(idx: int):
            ip = f"203.0.113.{idx + 1}"
            try:
                barrier.wait(timeout=5.0)
                c, b, h = req_json(
                    f"{base}/api/work/lease",
                    "POST",
                    {"payout_address": addr, "nonce_span": 64, "lease_secs": 30},
                    {"X-Upow-Client": ip},
                )
                with lock:
                    if c == 200:
                        leases[idx] = (ip, b)
                    else:
                        errs.append((c, b, h))
            except Exception as exc:
                with lock:
                    thread_errs.append((idx, repr(exc)))

        threads = [threading.Thread(target=worker, args=(i,)) for i in range(21)]
        for t in threads:
            t.start()
        for t in threads:
            t.join(timeout=10.0)
        assert not thread_errs, f"thread exceptions during concurrent lease burst: {thread_errs}"
        assert len(leases) == 20, f"expected 20 leases, got {len(leases)} errs={errs}"
        assert len(errs) == 1 and errs[0][0] == 429 and errs[0][2].get("Retry-After") == "2"

        # K08 boundary submit with u64::MAX string nonce
        ip0, job0 = leases[0]
        assert job0["nonce_start_str"] == str(2**64 - 64)
        c, b, _ = req_json(
            f"{base}/api/work/submit",
            "POST",
            {"job_id": job0["job_id"], "nonce_str": str(2**64 - 1)},
            {"X-Upow-Client": ip0},
        )
        assert c == 200 and b["status"] == "committed"
        assert submitted[-1]["nonce"] == 2**64 - 1

        # Verify router allows query strings & never replays POST
        calls = []
        def fake_fetch(port, method, path, data=None, headers=None):
            calls.append((port, method, path, headers))
            if path == "/readyz":
                return 200, b'{"ready":true}'
            return 502, b'{"error":"bad"}'
        rt = router_mod.Router([1001, 1002], request=fake_fetch)
        code, *_ = rt.forward("GET", f"/api/wallet/{'a'*96}/summary?tip_id={'b'*96}&state_version=3", b"", {"X-Upow-Client": "1.2.3.4"})
        assert any("state_version=3" in p for _, _, p, _ in calls)
        calls.clear()
        code, *_ = rt.forward("POST", "/api/work/submit", b"{}", {})
        post_calls = [c for c in calls if c[1] == "POST"]
        assert len(post_calls) == 1 and code == 502

        print("TEST_GATEWAY_102_OK")
    finally:
        gw_srv.shutdown()
        node_srv.shutdown()


if __name__ == "__main__":
    run_tests()
