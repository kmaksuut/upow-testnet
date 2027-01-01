"""Offline contract tests for the closed pool directory."""
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "apps" / "explorer"))
import pools
import seo
import server


class DirectoryTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        self.registry = self.folder / "registry.json"
        env = patch.dict(os.environ, {"UPOW_POOL_SAMPLES": folder.name,
                                    "UPOW_POOL_DIRECTORY": str(self.registry),
                                    "UPOW_POOL_CONTACT": ""})
        env.start()
        self.addCleanup(env.stop)
        self.row = dict(slug="lab", pin="b"*64, name="Lab", trust="unverified",
                        fee_bps=5, badges=["sponsor"])
        self.data = dict(network=pools.NETWORK, genesis=pools.GENESIS, pool_id="b"*64,
                         observed_at=1000, worker_secret="private", **dict.fromkeys(pools.FIELDS, 1))
        self.save()

    def save(self):
        self.registry.write_text(json.dumps(dict(official_pin="a"*64, pools=[self.row])))
        (self.folder / "lab.json").write_text(json.dumps(self.data))

    def test_moderation_and_privacy(self):
        with patch.object(pools.time, "time", return_value=1005):
            code, body = pools.response()
        self.assertEqual(code, 200)
        self.assertIsNone(body["contact"])
        a, b = body["pools"]
        self.assertEqual((a["trust"], a["status"]), ("official", "unavailable"))
        self.assertEqual((b["trust"], b["badges"], b["status"]), ("unverified", ["sponsor"], "reported"))
        self.assertNotIn("private", json.dumps(body))

    def test_reject_invalid_registrations(self):
        for key, value in [("pin", "a"*64), ("trust", "official"), ("slug", "../lab"),
                           ("name", "U-PoW Pool"), ("fee_bps", True), ("slug", "upow")]:
            with patch.dict(self.row, {key: value}):
                self.save()
                self.assertEqual(pools.response()[0], 503)

    def test_ignore_invalid_observations(self):
        for key, value in [("network", "other"), ("genesis", "ff"), ("pool_id", "a"*64),
                           ("workers", False), ("accepted", -1), ("observed_at", 1010),
                           ("hashrate", float("inf"))]:
            with patch.dict(self.data, {key: value}):
                self.save()
                self.assertEqual(pools.sample(self.row, 1000), {"status": "unavailable"})

    def test_session_rows_only_on_detail(self):
        self.data.update(session_counts=[[5, 2]], round_effort_pct=126.2)
        self.save()
        with patch.object(pools.time, "time", return_value=1010):
            self.assertNotIn("session_counts", pools.response()[1]["pools"][1])
            row = pools.response("lab")[1]["pools"][0]
            self.assertEqual(row["session_counts"], [[5, 2]])
            self.assertEqual(row["round_effort_pct"], 126.2)
            self.data.update(session_counts=[["worker", 5, 2]])
            self.save()
            self.assertEqual(pools.response("lab")[1]["pools"][0]["status"], "unavailable")

    def test_stale_is_not_zero(self):
        self.assertEqual(pools.sample(self.row, 1061), {"status": "stale", "observed_at": 1000})

    def test_routing_and_suspension(self):
        for path in ("/pools", "/pools/lab"):
            self.assertEqual(server.is_valid_spa_route(path), path)
            self.assertTrue(seo.resolve_meta_for_route(path)["h1"])
        self.row["suspended"] = True
        self.save()
        self.assertIsNone(server.is_valid_spa_route("/pools/lab"))
        self.assertEqual(pools.response("lab")[0], 404)


if __name__ == "__main__":
    unittest.main()
