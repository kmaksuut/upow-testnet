"""Offline mock HTTP tests for scripts/monitor_health.py (LIVE01, LIVE02)."""

from __future__ import annotations

import importlib.util
import io
import json
import pathlib
import sys
import tempfile
import threading
import unittest
from contextlib import redirect_stdout
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

REPO = pathlib.Path(__file__).resolve().parent.parent
SPEC = importlib.util.spec_from_file_location("monitor_health", REPO / "scripts" / "monitor_health.py")
mon = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
SPEC.loader.exec_module(mon)

GENESIS = "286b2e37a3a30637cec2e9faea2aff3d3cd098f02231151bf038a7c21eac0e67e792d6755f1b431c00329d690b8725a6"
CHAIN_ID = "5c6927e9dd08ceea857ea9dd0367b79456eee8d650de72bcfb74e016ea0fa0cf"


class MockServer:
    def __init__(self, handler_fn):
        self.handler_fn = handler_fn

        class _H(BaseHTTPRequestHandler):
            def do_GET(req_self):
                code, payload = self.handler_fn(req_self.path)
                body = json.dumps(payload).encode("utf-8")
                req_self.send_response(code)
                req_self.send_header("Content-Type", "application/json")
                req_self.send_header("Content-Length", str(len(body)))
                req_self.end_headers()
                req_self.wfile.write(body)

            def log_message(req_self, fmt, *args):
                pass

        self.srv = ThreadingHTTPServer(("127.0.0.1", 0), _H)
        self.port = self.srv.server_address[1]
        self.thread = threading.Thread(target=self.srv.serve_forever, daemon=True)

    def __enter__(self):
        self.thread.start()
        return f"http://127.0.0.1:{self.port}/api/dashboard"

    def __exit__(self, *exc):
        self.srv.shutdown()
        self.srv.server_close()


def make_dash(height: int, block_id: str, tip_time: int, *, peers: int = 2, blocks=None, work: str = "aa" * 16):
    if blocks is None:
        blocks = [
            {"height": height - 1, "time": tip_time - 120},
            {"height": height, "time": tip_time},
        ]
    return {
        "network": "UPOW-TESTNET-2",
        "chain_id": CHAIN_ID,
        "genesis_id": GENESIS,
        "peers": peers,
        "active": {"height": height, "block_id": block_id, "time": tip_time, "work": work},
        "blocks": blocks,
    }


class TestLiveMonitoring(unittest.TestCase):
    def test_healthy_agreement_between_two_sources(self):
        now = int(mon.time.time())
        bid = "ab" * 48
        p1 = make_dash(1188, bid, now - 30)
        p2 = make_dash(1188, bid, now - 30)
        with MockServer(lambda _: (200, p1)) as u1, MockServer(lambda _: (200, p2)) as u2:
            buf = io.StringIO()
            with redirect_stdout(buf):
                rc = mon.main(["--primary", u1, "--secondary", u2, "--json"])
            out = json.loads(buf.getvalue())
            self.assertEqual(rc, 0)
            self.assertTrue(out["healthy"])
            self.assertEqual(out["status"], "healthy")
            self.assertIs(out["same_tip"], True)
            self.assertEqual(out["comparison_state"], "agreed")
            self.assertEqual(out["source_count"], 2)
            self.assertEqual(out["alerts"], [])

    def test_single_source_reports_comparison_unavailable(self):
        now = int(mon.time.time())
        p1 = make_dash(1188, "cd" * 48, now - 45)
        with MockServer(lambda _: (200, p1)) as u1:
            buf = io.StringIO()
            with redirect_stdout(buf):
                rc = mon.main(["--primary", u1, "--json"])
            out = json.loads(buf.getvalue())
            self.assertEqual(rc, 0)
            self.assertTrue(out["healthy"])
            self.assertIsNone(out["same_tip"])
            self.assertEqual(out["comparison_state"], "comparison_unavailable")
            self.assertFalse(out["independent_comparison"])
            self.assertEqual(out["source_count"], 1)

    def test_tip_mismatch_exits_nonzero(self):
        now = int(mon.time.time())
        p1 = make_dash(1188, "11" * 48, now - 20)
        p2 = make_dash(1188, "22" * 48, now - 20)
        with MockServer(lambda _: (200, p1)) as u1, MockServer(lambda _: (200, p2)) as u2:
            buf = io.StringIO()
            with redirect_stdout(buf):
                rc = mon.main(["--primary", u1, "--secondary", u2, "--json"])
            out = json.loads(buf.getvalue())
            self.assertEqual(rc, 1)
            self.assertFalse(out["healthy"])
            self.assertIs(out["same_tip"], False)
            self.assertEqual(out["comparison_state"], "tip_mismatch")
            self.assertIn("tip_mismatch", [a["code"] for a in out["alerts"]])

    def test_stale_block_gap_43472s_and_stale_tip(self):
        now = int(mon.time.time())
        # Replay observed 31 Dec 2026 gap between heights 1,161 and 1,162 (43,472 s)
        blocks = [
            {"height": 1160, "time": now - 45000},
            {"height": 1161, "time": now - 44872},
            {"height": 1162, "time": now - 1400},
        ]
        p1 = make_dash(1162, "33" * 48, now - 1400, blocks=blocks)
        with MockServer(lambda _: (200, p1)) as u1:
            buf = io.StringIO()
            with redirect_stdout(buf):
                rc = mon.main(["--primary", u1, "--json", "--stale-seconds", "600", "--max-gap-seconds", "1800"])
            out = json.loads(buf.getvalue())
            self.assertEqual(rc, 1)
            codes = {a["code"] for a in out["alerts"]}
            self.assertIn("stale_block_gap", codes)
            self.assertIn("stale_tip", codes)
            self.assertIn("43472s", json.dumps(out["alerts"]))

    def test_endpoint_outage_exits_nonzero(self):
        with MockServer(lambda _: (503, {"error": "down"})) as u1:
            buf = io.StringIO()
            with redirect_stdout(buf):
                rc = mon.main(["--primary", u1, "--json"])
            out = json.loads(buf.getvalue())
            self.assertEqual(rc, 1)
            self.assertFalse(out["healthy"])
            self.assertEqual(out["status"], "critical")
            self.assertIn("primary_outage", [a["code"] for a in out["alerts"]])

    def test_redaction_and_alert_deduplication_transitions(self):
        raw = "Bearer super-secret-jwt-123 from 193.35.154.178 token=abc123xyz"
        redacted = mon.redact_text(raw)
        self.assertNotIn("super-secret-jwt-123", redacted)
        self.assertNotIn("193.35.154.178", redacted)
        self.assertNotIn("abc123xyz", redacted)
        self.assertIn("<redacted>", redacted)
        self.assertIn("<redacted-ip>", redacted)

        now = int(mon.time.time())
        with tempfile.TemporaryDirectory() as td:
            sf = pathlib.Path(td) / "state.json"
            bad = mon.evaluate_health(
                {"ok": True, "source": "http://mock/1", "tip": mon._extract_tip(make_dash(10, "aa" * 48, now - 10, peers=0))},
                now_unix=now,
            )
            r1 = mon.update_alert_state(sf, bad)
            self.assertEqual(r1["transitions"]["opened"], ["no_peers"])
            self.assertEqual(r1["transitions"]["cleared"], [])

            r2 = mon.update_alert_state(sf, bad)
            self.assertEqual(r2["transitions"]["opened"], [])
            self.assertEqual(r2["transitions"]["active_deduped"], ["no_peers"])

            good = mon.evaluate_health(
                {"ok": True, "source": "http://mock/1", "tip": mon._extract_tip(make_dash(11, "bb" * 48, now - 5, peers=2))},
                now_unix=now + 60,
            )
            r3 = mon.update_alert_state(sf, good)
            self.assertEqual(r3["transitions"]["cleared"], ["no_peers"])
            self.assertEqual(r3["transitions"]["last_healthy_unix"], now + 60)


if __name__ == "__main__":
    suite = unittest.defaultTestLoader.loadTestsFromTestCase(TestLiveMonitoring)
    res = unittest.TextTestRunner(verbosity=2).run(suite)
    sys.exit(0 if res.wasSuccessful() else 1)
