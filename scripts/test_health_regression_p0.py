#!/usr/bin/env python3
"""P0 regression tests reproducing stale peer liveness, tx freshness mismatch, and router failover bugs."""

import importlib.util
import json
import pathlib
import sys
import threading
import time
import unittest
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, HTTPServer

REPO = pathlib.Path(__file__).resolve().parent.parent


def load_module(name: str, path: pathlib.Path):
    spec = importlib.util.spec_from_file_location(name, path)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


class TestHealthRegressionP0(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.gw = load_module("pilot_gw_p0", REPO / "scripts" / "pilot-gateway.py")
        cls.rt_mod = load_module("gw_router_p0", REPO / "scripts" / "gateway_router.py")

    def test_quiet_healthy_peer_stays_fresh_across_long_block_gaps(self):
        """Reproduces 174s -> fresh, 181s/184s/600s/1800s/44908s -> stale bug when peer IS responsive."""
        base_now = 1_800_000_000
        for age in (0, 174, 180, 181, 184, 600, 1800, 44908):
            status = {
                "network": self.gw.EXPECTED_NETWORK,
                "chain_id": self.gw.EXPECTED_CHAIN_ID,
                "genesis_id": self.gw.EXPECTED_GENESIS_ID,
                "ready": True,
                "peer_count": 1,
                "stalled": False,
                # No new block for `age` seconds, BUT peer answered pong + compatible chain check 10s ago
                "last_fresh_contact_unix": base_now - age,
                "last_transport_pong_unix": base_now - 10,
                "last_chain_check_unix": base_now - 20,
                "chain_agreement_evidence": "compatible_empty_headers",
                "responsive_peer_count": 1,
                "storage_health": "healthy",
            }
            if hasattr(self.gw, "compute_health"):
                health = self.gw.compute_health(status, now_unix=base_now)
                self.assertFalse(health["stale"], f"quiet healthy peer marked stale at block age={age}s: {health}")
                self.assertTrue(health["work_ready"], f"work_ready must remain true at block age={age}s")
            else:
                stale, reason = self.gw.compute_is_stale(status, now_unix=base_now)
                self.assertFalse(stale, f"LEGACY BUG: quiet healthy peer marked stale ({reason}) at age={age}s")

    def test_missing_zero_and_future_timestamps_treated_as_unknown_stale(self):
        """Zero, None, negative, or impossible future contact timestamps must NOT silently pass as fresh."""
        base_now = 1_800_000_000
        for bad_ts in (None, 0, -5, base_now + 3600):
            status = {
                "ready": True,
                "peer_count": 1,
                "stalled": False,
                "last_fresh_contact_unix": bad_ts,
                "storage_health": "healthy",
            }
            stale, reason = self.gw.compute_is_stale(status, now_unix=base_now)
            self.assertTrue(stale, f"LEGACY BUG: bad timestamp {bad_ts!r} treated as fresh (reason={reason})")

    def test_tx_endpoint_does_not_hardcode_stale_false(self):
        """Confirmed TxID lookup on an isolated node must report stale=True, matching wallet endpoints."""
        txid = "aa" * 48
        node_status = {
            "network": self.gw.EXPECTED_NETWORK,
            "chain_id": self.gw.EXPECTED_CHAIN_ID,
            "genesis_id": self.gw.EXPECTED_GENESIS_ID,
            "ready": True,
            "peer_count": 0,  # isolated!
            "stalled": False,
            "active_tip": {"height": 740, "id": "bb" * 48},
            "last_fresh_contact_unix": 0,
            "storage_health": "healthy",
            "pruned_below_height": 0,
        }

        class MockNode(BaseHTTPRequestHandler):
            def log_message(self, *_): pass
            def do_GET(self):
                if self.path == "/v1/status":
                    body = json.dumps(node_status).encode()
                elif self.path == f"/v1/tx/{txid}/status":
                    body = json.dumps({"txid": txid, "status": "confirmed", "height": 100}).encode()
                else:
                    self.send_response(404)
                    self.end_headers()
                    return
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        node_srv = HTTPServer(("127.0.0.1", 0), MockNode)
        node_port = node_srv.server_address[1]
        nt = threading.Thread(target=node_srv.serve_forever, daemon=True)
        nt.start()

        gw_handler = self.gw.make_handler(
            f"http://127.0.0.1:{node_port}", "", "", "", "node-iso", "archive"
        )
        gw_srv = HTTPServer(("127.0.0.1", 0), gw_handler)
        gw_port = gw_srv.server_address[1]
        gt = threading.Thread(target=gw_srv.serve_forever, daemon=True)
        gt.start()
        try:
            with urllib.request.urlopen(f"http://127.0.0.1:{gw_port}/api/tx/{txid}", timeout=4) as r:
                data = json.loads(r.read().decode())
            self.assertTrue(data["stale"], "LEGACY BUG: /api/tx hardcoded stale=False on isolated node")
        finally:
            gw_srv.shutdown()
            node_srv.shutdown()
            gw_srv.server_close()
            node_srv.server_close()

    def test_router_prefers_fresh_backend_over_stale_http200_backend(self):
        """A reachable stale HTTP 200 backend must NOT suppress a healthier fresh backend."""
        owner = "11" * 48
        stale_payload = json.dumps({
            "network": "UPOW-TESTNET-2",
            "chain_id": self.gw.EXPECTED_CHAIN_ID,
            "genesis_id": self.gw.EXPECTED_GENESIS_ID,
            "source_node_id": "node-stale",
            "stale": True,
            "stale_reason": "peer_unresponsive",
            "tip_height": 740,
            "health": {"read_ready": True, "tx_ready": False, "work_ready": False, "observation_confidence": "isolated_local_only"},
        }).encode()
        fresh_payload = json.dumps({
            "network": "UPOW-TESTNET-2",
            "chain_id": self.gw.EXPECTED_CHAIN_ID,
            "genesis_id": self.gw.EXPECTED_GENESIS_ID,
            "source_node_id": "node-fresh",
            "stale": False,
            "stale_reason": "fresh",
            "tip_height": 740,
            "health": {"read_ready": True, "tx_ready": True, "work_ready": True, "observation_confidence": "verified_peer_agreement"},
        }).encode()

        def fake_req(port, method, path, data=None, headers=None):
            if path == "/readyz":
                return 200, b'{"ready":true}', {}
            if port == 3001:
                return 200, stale_payload, {}
            return 200, fresh_payload, {}

        rt = self.rt_mod.Router([3001, 3002], request=fake_req)
        code, body, _ = rt.forward("GET", f"/api/wallet/{owner}/summary", b"", {})
        self.assertEqual(code, 200)
        parsed = json.loads(body.decode())
        self.assertEqual(parsed["source_node_id"], "node-fresh", "LEGACY BUG: router returned stale backend instead of fresh")
        self.assertFalse(parsed["stale"])


def run():
    suite = unittest.defaultTestLoader.loadTestsFromTestCase(TestHealthRegressionP0)
    res = unittest.TextTestRunner(verbosity=2).run(suite)
    if not res.wasSuccessful():
        sys.exit(1)
    print("TEST_HEALTH_REGRESSION_P0_OK")


if __name__ == "__main__":
    run()
