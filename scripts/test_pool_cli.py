"""Run the built pilot CLI on disposable loopback ports, without creating any mining work."""
import json
import os
from pathlib import Path
import re
import secrets
import subprocess
import sys
from unittest.mock import patch
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parents[1]
CLI = ROOT / "target" / "debug" / ("upow-cli.exe" if os.name == "nt" else "upow-cli")


sys.path.insert(0, str(ROOT / "apps" / "explorer"))
import pools


class PoolCLI(unittest.TestCase):
    def test_restart_and_partial_restore(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            wallet = subprocess.run(
                [CLI, "wallet", "new", "--wallet-file", root / "test.wallet"],
                input=secrets.token_hex(32) + "\n", text=True, capture_output=True,
                check=True, timeout=60, cwd=root)
            address = re.search(r"address=(ut21\S+)", wallet.stdout).group(1)
            pool = root / "pool"
            cmd = [CLI, "pool", "run", "--closed-pilot", "--data-dir", pool,
                   "--stratum-listen", "127.0.0.1:0", "--listen", "127.0.0.1:0",
                   "--payout-address", address, "--min-payout-atomic", "0"]

            def rejected(args):
                result = subprocess.run(args, cwd=root, capture_output=True, text=True, timeout=12)
                self.assertNotEqual(result.returncode, 0)
                self.assertNotIn("POOL_READY", result.stdout)
                return result.stderr + result.stdout

            rejected(cmd[:3] + cmd[4:])
            rejected(cmd[:-1] + ["200"])
            rejected(cmd + ["--window-work", "0"])
            rejected(cmd + ["--api", "0.0.0.0:20001"])
            miner = [CLI, "miner", "pool", "--closed-pilot", "--server", "127.0.0.1:1",
                     "--pool-id", "aa"*32, "--worker-profile", "mini", "--payout-address", address]
            self.assertIn("--pool-fallback", rejected(miner))
            self.assertIn("invalid operator fallback", rejected(miner + ["--pool-fallback", "invalid"]))
            sample = pool / "pool-public.json"

            def startup():
                sample.unlink(missing_ok=True)
                with subprocess.Popen(cmd, cwd=root, stdout=subprocess.PIPE,
                                      stderr=subprocess.PIPE, text=True) as child:
                    try:
                        for _ in range(300):
                            if sample.exists() or child.poll() is not None:
                                break
                            time.sleep(0.1)
                    finally:
                        if child.poll() is None:
                            child.terminate()
                        out, err = child.communicate(timeout=10)
                self.assertIn("POOL_READY", out, err)
                pin = re.search(r"POOL_ID ([a-f0-9]{64})", out).group(1)
                export = json.loads(sample.read_text())
                self.assertEqual(export["pool_id"], pin)
                self.assertNotIn(address, sample.read_text())
                # Use the real Rust export with the Python reader in a disposable registry.
                registry = root / "moderators.json"
                registry.write_text(json.dumps({"official_pin": pin, "official_review": {
                    "state": "reviewed", "approved_by": ["one", "two"],
                    "expires_at": int(time.time()) + 3600, "evidence": "fixture"
                }}))
                (root / "upow.json").write_bytes(sample.read_bytes())
                with patch.dict(os.environ, {"UPOW_POOL_DIRECTORY": str(registry),
                                            "UPOW_POOL_SAMPLES": str(root),
                                            "UPOW_POOL_CONTACT": ""}):
                    status, document = pools.response("upow")
                    self.assertEqual(status, 200)
                    row = document["pools"][0]
                    self.assertEqual(row["status"], "reported")
                    self.assertEqual(row["window_work"], "120000000")
                    self.assertEqual(row["workers"], 0)
                    self.assertIsNone(row["hashrate"])
                    self.assertNotIn("session_counts", pools.response()[1]["pools"][0])
                    self.assertEqual(pools.sample(row, export["observed_at"] + 61)["status"], "stale")
                return pin

            self.assertEqual(startup(), startup())
            rejected(cmd + ["--window-work", "34560"])
            state = pool / "p2pool-state-v1.json"
            state.rename(pool / "backup.json")
            self.assertIn("incomplete pool recovery", rejected(cmd))
            self.assertFalse(state.exists())


if __name__ == "__main__":
    unittest.main()
