#!/usr/bin/env python3
"""Tests proxy route parity (O07), gateway status schema v2, honest git_revision,
and live tx_ready/!stale gating on POST /api/tx/submit-signed (LIVE02, K02)."""

import importlib.util
import json
import pathlib
import re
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


class TestProxyAndStatusContracts(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.gw = load_module("upow_gw_contracts", REPO / "scripts" / "upow-gateway.py")
        cls.rt = load_module("gw_router_contracts", REPO / "scripts" / "gateway_router.py")
        cls.caddy = (REPO / "scripts" / "Caddyfile.testnet").read_text(encoding="utf-8")
        cls.nginx = (REPO / "scripts" / "public-edge.conf.example").read_text(encoding="utf-8")

    def test_caddy_route_parity(self):
        # /api/status must route to Explorer (:48800), NOT @gateway (:48808)
        gw_match = re.search(r"@gateway\s+path\s+(.+)", self.caddy)
        self.assertIsNotNone(gw_match, "Caddyfile missing @gateway matcher")
        gw_paths = gw_match.group(1).split()
        self.assertIn("/api/v1/gateway-status", gw_paths)
        self.assertIn("/api/pilot-status", gw_paths)
        self.assertNotIn("/api/status", gw_paths)
        self.assertRegex(
            self.caddy,
            r"handle\s+/api/status\s*\{\s*reverse_proxy\s+127\.0\.0\.1:48800\s*\}",
        )

    def test_nginx_route_parity(self):
        # /api/status must have an exact location pointing to Explorer (:48800)
        self.assertRegex(
            self.nginx,
            r"location\s*=\s*/api/status\s*\{(?:[^{}]|\{[^{}]*\})*proxy_pass\s+http://127\.0\.0\.1:48800;",
        )
        # /api/v1/gateway-status and /api/pilot-status must proxy to Gateway (:48808)
        gw_loc = re.search(
            r'location\s+~\s+"\^/api/\([^"]+\)\$"\s*\{(?:[^{}]|\{[^{}]*\})*proxy_pass\s+http://127\.0\.0\.1:48808;',
            self.nginx,
        )
        self.assertIsNotNone(gw_loc, "NGINX config missing gateway status location")
        pattern_text = gw_loc.group(0)
        self.assertIn("v1/gateway-status", pattern_text)
        self.assertIn("pilot-status", pattern_text)
        # Ensure /api/status itself is not matched inside the gateway regex
        m = re.search(r'location\s+~\s+"\^([^"]+)\$"', pattern_text)
        self.assertIsNotNone(m)
        rx = re.compile(m.group(1))
        self.assertIsNotNone(rx.fullmatch("/api/v1/gateway-status"))
        self.assertIsNotNone(rx.fullmatch("/api/pilot-status"))
        self.assertIsNone(rx.fullmatch("/api/status"))

    def test_router_allows_gateway_status_v1(self):
        self.assertIsNotNone(self.rt.READ.fullmatch("/api/v1/gateway-status"))
        self.assertIsNotNone(self.rt.READ.fullmatch("/api/pilot-status"))
        self.assertIsNotNone(self.rt.READ.fullmatch("/api/status"))
        # R13: paginated Android wallet activity route
        sample_owner = "ab" * 48
        self.assertIsNotNone(
            self.rt.READ.fullmatch(f"/api/wallet/{sample_owner}/activity?direction=all&offset=25&limit=25")
        )

    def test_nginx_child_location_inheritance_and_sse_r17(self):
        # /mine/ must re-declare Referrer-Policy alongside COOP/COEP
        mine_loc = re.search(r"location\s+/mine/\s*\{[^{}]*\}", self.nginx)
        self.assertIsNotNone(mine_loc)
        self.assertIn("Referrer-Policy", mine_loc.group(0))
        self.assertIn("Strict-Transport-Security", mine_loc.group(0))
        # / must re-declare proxy_set_header stripping directives
        root_loc = re.search(r"location\s+/\s*\{[^{}]*\}", self.nginx)
        self.assertIsNotNone(root_loc)
        for hdr in ["X-Upow-Client", "X-Upow-User", "Tailscale-User-Login", "Authorization", "Host"]:
            self.assertIn(f"proxy_set_header {hdr}", root_loc.group(0))
        # /api/events must disable proxy_buffering
        sse_loc = re.search(r"location\s*=\s*/api/events\s*\{(?:[^{}]|\{[^{}]*\})*\}", self.nginx)
        self.assertIsNotNone(sse_loc)
        self.assertIn("proxy_buffering off;", sse_loc.group(0))
        # include mime.types must be present (no bare types {} override)
        self.assertIn("include mime.types;", self.nginx)
        self.assertIn("ard\\.json", self.nginx)

    def test_caddy_forwarding_and_work_body_limits_r17(self):
        self.assertIn("header_up X-Upow-Client {remote_host}", self.caddy)
        self.assertIn("header_up -X-Upow-User", self.caddy)
        self.assertIn("header_up -Authorization", self.caddy)
        self.assertIn("flush_interval -1", self.caddy)
        self.assertIn("redir /integration-guide/ /guide 308", self.caddy)
        self.assertIn("max_size 8KB", self.caddy)

    def test_gateway_status_v2_and_submit_gating(self):
        now = int(time.time())
        state = {"mode": "fresh"}
        submitted = []

        class MockNode(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def _send(self, code, obj):
                body = json.dumps(obj).encode("utf-8")
                self.send_response(code)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self):
                if self.path == "/v1/status":
                    if state["mode"] == "fresh":
                        self._send(200, {
                            "network": "UPOW-TESTNET-2",
                            "chain_id": "5c6927e9dd08ceea857ea9dd0367b79456eee8d650de72bcfb74e016ea0fa0cf",
                            "genesis_id": "286b2e37a3a30637cec2e9faea2aff3d3cd098f02231151bf038a7c21eac0e67e792d6755f1b431c00329d690b8725a6",
                            "ready": True,
                            "peer_count": 2,
                            "stalled": False,
                            "storage_health": "healthy",
                            "last_transport_pong_unix": now - 5,
                            "last_chain_check_unix": now - 5,
                            "active_tip": {"height": 42, "id": "aa" * 48},
                        })
                    elif state["mode"] == "stale":
                        self._send(200, {
                            "network": "UPOW-TESTNET-2",
                            "chain_id": "5c6927e9dd08ceea857ea9dd0367b79456eee8d650de72bcfb74e016ea0fa0cf",
                            "genesis_id": "286b2e37a3a30637cec2e9faea2aff3d3cd098f02231151bf038a7c21eac0e67e792d6755f1b431c00329d690b8725a6",
                            "ready": True,
                            "peer_count": 0,
                            "stalled": False,
                            "storage_health": "healthy",
                            "active_tip": {"height": 42, "id": "aa" * 48},
                        })
                    else:
                        self._send(200, {
                            "network": "UPOW-TESTNET-2",
                            "chain_id": "5c6927e9dd08ceea857ea9dd0367b79456eee8d650de72bcfb74e016ea0fa0cf",
                            "genesis_id": "286b2e37a3a30637cec2e9faea2aff3d3cd098f02231151bf038a7c21eac0e67e792d6755f1b431c00329d690b8725a6",
                            "ready": False,
                            "peer_count": 1,
                            "storage_health": "poisoned",
                        })
                    return
                self._send(404, {"error": "not_found"})

            def do_POST(self):
                if self.path == "/v1/tx/submit":
                    length = int(self.headers.get("Content-Length", "0"))
                    submitted.append(self.rfile.read(length))
                    self._send(200, {
                        "txid": "11" * 48,
                        "witness_id": "22" * 48,
                        "raw_bytes": 4000,
                        "fee": 1,
                        "burn": 0,
                        "tip_id": "aa" * 48,
                        "tip_height": 42,
                        "evicted_txids": [],
                    })
                    return
                self._send(404, {"error": "not_found"})

        node_srv = HTTPServer(("127.0.0.1", 0), MockNode)
        node_port = node_srv.server_address[1]
        threading.Thread(target=node_srv.serve_forever, daemon=True).start()

        handler = self.gw.make_handler(
            f"http://127.0.0.1:{node_port}",
            "node-secret",
            "",
            "submit-secret",
            "node-1",
            "archive",
        )
        gw_srv = HTTPServer(("127.0.0.1", 0), handler)
        gw_port = gw_srv.server_address[1]
        threading.Thread(target=gw_srv.serve_forever, daemon=True).start()

        try:
            # 1. Both /api/v1/gateway-status and /api/pilot-status return schema_version upow-status-v2
            for path in ("/api/v1/gateway-status", "/api/pilot-status"):
                with urllib.request.urlopen(f"http://127.0.0.1:{gw_port}{path}", timeout=4) as r:
                    data = json.loads(r.read().decode("utf-8"))
                self.assertEqual(r.status, 200)
                self.assertEqual(data["schema_version"], "upow-status-v2")
                self.assertEqual(data["observation_scope"], "single_node_gateway")
                self.assertNotEqual(data["git_revision"], "staging")
                self.assertTrue(len(data["git_revision"]) > 0)
                self.assertFalse(data["stale"])
                if path == "/api/pilot-status":
                    self.assertTrue(data.get("deprecated_alias"))
                    self.assertEqual(data.get("canonical_path"), "/api/v1/gateway-status")

            # 2. Stale node blocks POST /api/tx/submit-signed with HTTP 503 + Retry-After: 5
            state["mode"] = "stale"
            req_stale = urllib.request.Request(
                f"http://127.0.0.1:{gw_port}/api/tx/submit-signed",
                data=b"\x01\x02\x03",
                method="POST",
                headers={"Authorization": "Bearer submit-secret", "Content-Type": "application/octet-stream"},
            )
            with self.assertRaises(urllib.error.HTTPError) as ctx:
                urllib.request.urlopen(req_stale, timeout=4)
            self.assertEqual(ctx.exception.code, 503)
            self.assertEqual(ctx.exception.headers.get("Retry-After"), "5")
            err_body = json.loads(ctx.exception.read().decode("utf-8"))
            self.assertEqual(err_body["error"], "node_not_tx_ready")
            self.assertTrue(err_body["stale"])
            self.assertEqual(len(submitted), 0)

            # 3. Unhealthy storage node blocks POST /api/tx/submit-signed with HTTP 503 + Retry-After: 5
            state["mode"] = "poisoned"
            with self.assertRaises(urllib.error.HTTPError) as ctx2:
                urllib.request.urlopen(req_stale, timeout=4)
            self.assertEqual(ctx2.exception.code, 503)
            self.assertEqual(ctx2.exception.headers.get("Retry-After"), "5")
            self.assertEqual(len(submitted), 0)

            # 4. Fresh & tx_ready node forwards POST /api/tx/submit-signed
            state["mode"] = "fresh"
            with urllib.request.urlopen(req_stale, timeout=4) as r_ok:
                ok_data = json.loads(r_ok.read().decode("utf-8"))
            self.assertEqual(r_ok.status, 200)
            self.assertEqual(ok_data["txid"], "11" * 48)
            self.assertEqual(len(submitted), 1)
        finally:
            gw_srv.shutdown()
            node_srv.shutdown()
            gw_srv.server_close()
            node_srv.server_close()


if __name__ == "__main__":
    suite = unittest.defaultTestLoader.loadTestsFromTestCase(TestProxyAndStatusContracts)
    res = unittest.TextTestRunner(verbosity=2).run(suite)
    if not res.wasSuccessful():
        sys.exit(1)
    print("TEST_PROXY_AND_STATUS_CONTRACTS_OK")
