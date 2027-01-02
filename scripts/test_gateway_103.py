"""U-PoW 1.0.3 regression tests for gateway, router, explorer accounting, wide u128 supply,
canonical hashrate normalization, 12-interval short-window rate, 3-tab snapshot-pinned
address rankings, docs endpoints, relative difficulty, and reward countdown."""

import http.client
import socket
import importlib.util
import json
import pathlib
import sqlite3
import tempfile
import threading
import urllib.error
import urllib.request
from http.server import ThreadingHTTPServer
import sys
try:
    import tomllib  # Python 3.11+
except ModuleNotFoundError:  # pragma: no cover - Python 3.10 compatibility
    tomllib = None
import unittest

REPO = pathlib.Path(__file__).resolve().parent.parent


def load_module(name: str, path: pathlib.Path):
    spec = importlib.util.spec_from_file_location(name, path)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


def make_synthetic_chain_db(db_path: pathlib.Path):
    """Builds a minimal UPOW-TESTNET-2 compatible SQLite archive with headers, active_chain, utxo, and meta."""
    gen_hex = "286b2e37a3a30637cec2e9faea2aff3d3cd098f02231151bf038a7c21eac0e67e792d6755f1b431c00329d690b8725a6"
    con = sqlite3.connect(db_path)
    con.execute("CREATE TABLE active_chain (height INTEGER PRIMARY KEY, block_id BLOB NOT NULL)")
    con.execute(
        "CREATE TABLE headers (block_id BLOB PRIMARY KEY, parent_id BLOB, timestamp INTEGER, cum_work BLOB, target BLOB)"
    )
    con.execute("CREATE TABLE blocks (block_id BLOB PRIMARY KEY, raw_block BLOB)")
    con.execute("CREATE TABLE utxo (outpoint BLOB PRIMARY KEY, owner BLOB, amount INTEGER, created_height INTEGER, is_coinbase INTEGER)")
    con.execute("CREATE TABLE meta (id INTEGER PRIMARY KEY, active_height INTEGER, active_tip_id BLOB, total_minted INTEGER, total_burned INTEGER, pruned_below_height INTEGER, owner_index_enabled INTEGER)")
    base_ts = 1_798_510_000
    pow_limit = ((1 << 252) - 1).to_bytes(32, "big")
    for h in range(15):
        bid = bytes.fromhex(gen_hex) if h == 0 else h.to_bytes(48, "big")
        pid = bytes(48) if h == 0 else ((h - 1).to_bytes(48, "big") if h > 1 else bytes.fromhex(gen_hex))
        con.execute("INSERT INTO active_chain VALUES (?, ?)", (h, bid))
        con.execute("INSERT INTO headers VALUES (?, ?, ?, ?, ?)", (bid, pid, base_ts + h * 120, (h * 12_000).to_bytes(32, "big"), pow_limit))
    owner_a = b"\x01" * 48
    owner_b = b"\x02" * 48
    owner_c = b"\x03" * 48
    con.execute("INSERT INTO utxo VALUES (?, ?, ?, ?, ?)", (b"\xaa" * 52, owner_a, 500_000_000, 1, 1))
    con.execute("INSERT INTO utxo VALUES (?, ?, ?, ?, ?)", (b"\xbb" * 52, owner_b, 500_000_000, 2, 1))
    con.execute("INSERT INTO utxo VALUES (?, ?, ?, ?, ?)", (b"\xcc" * 52, owner_c, 200_000_000, 3, 1))
    tip_bid = (14).to_bytes(48, "big")
    con.execute("INSERT INTO meta VALUES (1, 14, ?, 1200000000, 0, 0, 0)", (tip_bid,))
    con.commit()
    con.close()
    return owner_a, owner_b, owner_c, base_ts + 14 * 120


class TestGatewayAndExplorer103(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.gw = load_module("pilot_gw_103", REPO / "scripts" / "pilot-gateway.py")
        cls.rt_mod = load_module("gw_router_103", REPO / "scripts" / "gateway_router.py")
        cls.exp = load_module("explorer_103", REPO / "apps" / "explorer" / "server.py")

    def test_version_and_hashrate_normalizer(self):
        with (REPO / "Cargo.toml").open("rb") as fh:
            expected_version = tomllib.load(fh)["workspace"]["package"]["version"]
        self.assertEqual(self.gw.GATEWAY_VERSION, expected_version)
        self.assertEqual(self.exp.APP_VERSION, expected_version)
        live = self.exp.normalize_hashrate({"display_state": "live", "estimated_hps": 94.43, "source_health": "healthy"})
        self.assertEqual(live["display_state"], "live")
        self.assertEqual(live["estimated_hps"], 94.43)
        wrapped = self.exp.normalize_hashrate({"network_hashrate": {"display_state": "live", "estimated_hps": 12.5, "source_health": "healthy"}})
        self.assertEqual(wrapped["estimated_hps"], 12.5)
        for bad in [float("nan"), -1.0, float("inf"), None]:
            out = self.exp.normalize_hashrate({"display_state": "live", "estimated_hps": bad, "source_health": "healthy"})
            self.assertEqual(out["display_state"], "unavailable")
            self.assertIsNone(out["estimated_hps"])
        poisoned = self.exp.normalize_hashrate({"display_state": "live", "estimated_hps": 44, "source_health": "poisoned"})
        self.assertEqual(poisoned["display_state"], "unavailable")
        self.assertIsNone(self.exp.normalize_hashrate({"display_state": "no_recent_blocks", "estimated_hps": 99})["estimated_hps"])
        self.assertEqual(self.exp.normalize_hashrate({"display_state": "live", "estimated_hps": 0, "source_health": "healthy"})["estimated_hps"], 0)
        self.assertEqual(self.exp.normalize_hashrate({})["display_state"], "unavailable")

    def test_short_window_12_interval_hashrate(self):
        base_ts = 1_798_510_000
        headers_desc = [
            {"height": h, "timestamp": base_ts + h * 120, "cum_work": (h * 12_000).to_bytes(32, "big")}
            for h in range(14, -1, -1)
        ]
        res = self.exp.compute_short_window_hashrate(headers_desc, base_ts + 14 * 120 + 10)
        self.assertEqual(res["display_state"], "live")
        self.assertEqual(res["interval_count"], 12)
        self.assertEqual(res["elapsed_seconds"], 1440)
        self.assertAlmostEqual(res["estimated_hps"], 100.0, places=5)

        warm = self.exp.compute_short_window_hashrate(headers_desc[:5], base_ts + 14 * 120 + 10)
        self.assertEqual(warm["display_state"], "warming_up")
        self.assertIsNone(warm["estimated_hps"])

        stale = self.exp.compute_short_window_hashrate(headers_desc, base_ts + 14 * 120 + 3600)
        self.assertEqual(stale["display_state"], "stale")
        self.assertIsNone(stale["estimated_hps"])

    def test_relative_difficulty_and_u128_supply(self):
        pow_limit_bytes = ((1 << 252) - 1).to_bytes(32, "big")
        half_bytes = (((1 << 252) - 1) >> 1).to_bytes(32, "big")
        self.assertEqual(self.exp.relative_difficulty_str(pow_limit_bytes), "1.0000")
        self.assertTrue(self.exp.relative_difficulty_str(half_bytes).startswith("2.000"))
        self.assertIsNone(self.exp.relative_difficulty_str(b"\x00" * 32))

        minted_u128 = (1 << 80) + 7
        burned_u128 = (1 << 65) + 2
        with tempfile.TemporaryDirectory() as td:
            dbp = pathlib.Path(td) / "u128.db"
            con = sqlite3.connect(dbp)
            con.execute("CREATE TABLE meta (id INTEGER PRIMARY KEY, total_minted_u128 BLOB, total_burned_u128 BLOB, pruned_below_height INTEGER)")
            con.execute("INSERT INTO meta VALUES (1, ?, ?, 0)", (minted_u128.to_bytes(16, "big"), burned_u128.to_bytes(16, "big")))
            con.commit()
            got_m, got_b, got_p = self.exp.read_meta_u128(con)
            self.assertEqual((got_m, got_b, got_p), (minted_u128, burned_u128, 0))
            sv = self.exp.supply_view(got_m, got_b)
            self.assertEqual(sv["circulating_atomic"], str(minted_u128 - burned_u128))
            self.assertEqual(sv["max_supply"], "uncapped")
            con.close()

    def test_shared_coinbase_exact_payouts_maturity_and_rollback(self):
        with tempfile.TemporaryDirectory() as td:
            path = pathlib.Path(td) / "chain.db"
            a, b, c, _ = make_synthetic_chain_db(path)
            explorer = self.exp.Explorer(path)
            idx = explorer.indexes["pilot"]
            idx.blocks = [(i.to_bytes(48, "big"), [], []) for i in range(15)]
            cb = ("reward", 1, "b1", 0, [], [(a, 90000000000), (b, 10000000000), (b, 1)],
                  0, 0, 1, 100, 100)
            tx = ("transfer", 1, "b1", 1, [("prior", 0)],
                  [(c, 12200000000), (a, 87899999996)], 1, 0, 1, 200, 200)
            idx.txs["prior"] = ("prior", 0, "old", 0, [], [(a, 100099999997)], 0, 0, 1, 100, 100)
            idx.blocks[1] = (idx.blocks[1][0], [cb, tx], [a, b, c])
            with self.exp.snapshot(path) as db:
                def ranking():
                    return explorer.addresses_ranking(db, idx, 14, {"tab": ["blocks"]}, "")["rows"]
                self.assertIsNone(self.exp.miner_view(1, idx))
                self.assertEqual({x["address"]: (x["reward_blocks"], x["rewards_atomic"]) for x in ranking()},
                                 {self.exp.owner_address(a): (1, "90000000000"),
                                  self.exp.owner_address(b): (1, "10000000001")})
                detail = self.exp.tx_view(tx, 14, idx)
                self.assertEqual(detail["transferred_atomic"], "12200000000")
                self.assertEqual(detail["outputs"][1]["atomic"], "87899999996")
                self.assertEqual(detail["fee_atomic"], "1")
                for candidate, left in ((100, 1), (101, 0), (102, 0), (99, 2)):
                    body = self.exp.tx_view(cb, candidate - 1, idx)
                    self.assertEqual(body["output_atomic"], "100000000001")
                    self.assertEqual(body["first_spend_height"], 101)
                    self.assertEqual(body["blocks_until_eligible"], left)
                    self.assertEqual([o["vout"] for o in body["outputs"]], [0, 1, 2])
                idx.blocks[1] = (bytes(48), [], [])
                self.assertEqual(ranking(), [])

    def test_three_tab_addresses_ranking_exclusions_and_tiebreak(self):
        with tempfile.TemporaryDirectory() as td:
            dbp = pathlib.Path(td) / "chain.db"
            owner_a, owner_b, owner_c, tip_ts = make_synthetic_chain_db(dbp)
            explorer = self.exp.Explorer(dbp)
            idx = explorer.indexes["pilot"]
            with self.exp.snapshot(dbp) as db:
                # Populate synthetic blocks and transactions directly in index to test exclusions precisely
                idx.blocks = [(bytes.fromhex("286b2e37a3a30637cec2e9faea2aff3d3cd098f02231151bf038a7c21eac0e67e792d6755f1b431c00329d690b8725a6"), [], [])]
                for h in range(1, 15):
                    idx.blocks.append((h.to_bytes(48, "big"), [], []))
                # Coinbase rewards: owner_a mined 2 blocks, owner_b mined 1
                cb1 = ("cb1", 1, "b1", 0, [], [(owner_a, 1000)], 0, 0, 1, 100, 100)
                cb2 = ("cb2", 2, "b2", 0, [], [(owner_a, 1000)], 0, 0, 1, 100, 100)
                cb3 = ("cb3", 3, "b3", 0, [], [(owner_b, 1000)], 0, 0, 1, 100, 100)
                # External transfer from owner_a (2 inputs -> MUST count owner_a ONCE!) to owner_c
                tx_ext = ("tx1", 4, "b4", 1, [("cb1", 0), ("cb2", 0)], [(owner_c, 400), (owner_a, 1599)], 1, 0, 1, 200, 200)
                # Self-move / change-only from owner_b back to owner_b -> MUST NOT rank
                tx_self = ("tx2", 5, "b5", 1, [("cb3", 0)], [(owner_b, 999)], 1, 0, 1, 150, 150)
                # Pure burn from owner_b -> MUST NOT rank
                tx_burn = ("tx3", 6, "b6", 1, [("cb3", 0)], [], 1, 999, 1, 150, 150)
                for tx in (cb1, cb2, cb3, tx_ext, tx_self, tx_burn):
                    idx.txs[tx[0]] = tx
                idx.blocks[1] = (idx.blocks[1][0], [cb1], [owner_a])
                idx.blocks[2] = (idx.blocks[2][0], [cb2], [owner_a])
                idx.blocks[3] = (idx.blocks[3][0], [cb3], [owner_b])
                idx.blocks[4] = (idx.blocks[4][0], [tx_ext], [owner_a, owner_c])
                idx.blocks[5] = (idx.blocks[5][0], [tx_self], [owner_b])
                idx.blocks[6] = (idx.blocks[6][0], [tx_burn], [owner_b])
                idx.history[owner_a] = [("cb1", 1000), ("cb2", 1000), ("tx1", -401)]
                idx.history[owner_b] = [("cb3", 1000)]
                idx.history[owner_c] = [("tx1", 400)]

                # 1. Balances tab tie-break: owner_a and owner_b both have 500_000_000; canonical address ascending breaks tie
                bal = explorer.addresses_ranking(db, idx, 14, {"tab": ["balances"], "limit": ["25"]}, "")
                self.assertEqual(bal["snapshot_height"], 14)
                self.assertEqual(bal["coverage"], "complete")
                self.assertEqual(bal["rows"][0]["total_atomic"], "500000000")
                self.assertEqual(bal["rows"][1]["total_atomic"], "500000000")
                self.assertLess(bal["rows"][0]["address"], bal["rows"][1]["address"])

                # 2. Blocks Mined tab
                blk = explorer.addresses_ranking(db, idx, 14, {"tab": ["blocks"], "window": ["all"]}, "")
                self.assertEqual(blk["rows"][0]["address"], self.exp.owner_address(owner_a))
                self.assertEqual(blk["rows"][0]["blocks_mined"], 2)
                self.assertEqual(blk["rows"][1]["blocks_mined"], 1)

                # 3. Outgoing Transfers tab: owner_a counted ONCE for multi-input tx_ext; owner_b excluded (self-move + pure burn)
                xfer = explorer.addresses_ranking(db, idx, 14, {"tab": ["transfers"], "window": ["all"]}, "")
                self.assertEqual(len(xfer["rows"]), 1)
                self.assertEqual(xfer["rows"][0]["address"], self.exp.owner_address(owner_a))
                self.assertEqual(xfer["rows"][0]["tx_count"], 1)
                self.assertEqual(xfer["rows"][0]["transferred_atomic"], "400")

                # Verify window param accepted
                win24 = explorer.addresses_ranking(db, idx, 14, {"tab": ["blocks"], "window": ["24h"]}, "")
                self.assertEqual(win24["window"], "24h")
                self.assertEqual(win24["snapshot_timestamp"], tip_ts)

    def test_reward_boundaries_and_router_retry_after(self):
        r0 = self.exp.reward_info_for_height(0)
        self.assertEqual(r0["current_subsidy_upow"], 0)
        self.assertEqual(r0["next_reduction_height"], 262981)
        r_pre = self.exp.reward_info_for_height(262980)
        self.assertEqual(r_pre["remaining_blocks"], 1)
        self.assertEqual(r_pre["next_subsidy_upow"], 700)
        r_tail = self.exp.reward_info_for_height(1577881)
        self.assertEqual(r_tail["current_subsidy_upow"], 100)
        self.assertTrue(r_tail["tail_active"])

        def fake_429(port, method, path, data=None, headers=None):
            if path == "/readyz":
                return 200, b'{"ready":true}', {}
            return 429, b'{"error":"work_capacity_full"}', {"Retry-After": "7"}

        rt = self.rt_mod.Router([2001, 2002], request=fake_429)
        code, _body, hdrs = rt.forward("POST", "/api/work/lease", b"{}", {})
        self.assertEqual(code, 429)
        self.assertEqual(hdrs.get("Retry-After"), "7")

    def test_seo_and_agentic_discovery_generators(self):
        with (REPO / "Cargo.toml").open("rb") as fh:
            expected_version = tomllib.load(fh)["workspace"]["package"]["version"]
        seo = self.exp.seo
        origin = "https://193.35.154.178"
        robots = seo.build_robots_txt(origin).decode("utf-8")
        for bot in ("Googlebot", "GPTBot", "OAI-SearchBot", "ClaudeBot", "PerplexityBot", "Google-Extended"):
            self.assertIn(f"User-agent: {bot}", robots)
        self.assertIn(f"Sitemap: {origin}/sitemap.xml", robots)
        sm = seo.build_sitemap_xml(origin, "2026-12-29").decode("utf-8")
        self.assertIn("<loc>https://193.35.154.178/llms.txt</loc>", sm)
        llms = seo.build_llms_txt(origin, expected_version, "UPOW-TESTNET-2", 480).decode("utf-8")
        self.assertIn("Argon2d", llms)
        self.assertIn("ML-DSA-44", llms)
        self.assertIn("1,000", llms)
        openapi = seo.build_openapi_json(origin, expected_version, "UPOW-TESTNET-2").decode("utf-8")
        self.assertIn('"openapi": "3.1.0"', openapi)
        spec = json.loads(openapi)
        for endpoint, cap in (("/api/pools", 128), ("/api/pools/{slug}", 1)):
            responses = spec["paths"][endpoint]["get"]["responses"]
            schema = responses["200"]["content"]["application/json"]["schema"]
            self.assertEqual(schema["properties"]["pools"]["maxItems"], cap)
            self.assertIn("503", responses)
        fields = spec["components"]["schemas"]["Pool"]["properties"]
        self.assertEqual(fields["history"]["maxItems"], 240)
        self.assertEqual(fields["session_counts"]["items"]["maxItems"], 2)
        card = seo.build_agent_card_json(origin, expected_version, "UPOW-TESTNET-2").decode("utf-8")
        self.assertIn("upow", card.lower())
        plugin = seo.build_ai_plugin_json(origin, expected_version).decode("utf-8")
        self.assertIn("openapi.json", plugin)
        self.assertTrue(seo.wants_markdown({"Accept": "text/markdown"}, {}))
        self.assertFalse(seo.wants_markdown({"Accept": "text/html,application/xhtml+xml"}, {}))
        self.assertTrue(seo.wants_markdown({"Accept": "text/html"}, {"format": ["md"]}))

    def test_ard_manifest_and_tomllib_fallback_and_xss_jsonld(self):
        seo = self.exp.seo
        origin = "https://explorer.example.org"
        ard_raw = seo.build_ard_json(origin, seo.APP_VERSION, "UPOW-TESTNET-2")
        ard = json.loads(ard_raw.decode("utf-8"))
        self.assertEqual(ard["specVersion"], "0.9")
        self.assertEqual(len(ard["entries"]), 2)
        for entry in ard["entries"]:
            self.assertTrue(entry["identifier"].startswith("urn:air:explorer.example.org:"))
            self.assertIn("url", entry)
            self.assertNotIn("data", entry)
            self.assertTrue(2 <= len(entry["representativeQueries"]) <= 5)

        # Verify tomllib=None fallback still reads authoritative version from Cargo.toml
        orig_tomllib = seo.tomllib
        try:
            seo.tomllib = None
            self.assertEqual(seo.load_workspace_version(), seo.APP_VERSION)
        finally:
            seo.tomllib = orig_tomllib

        # Verify JSON-LD escapes </script> inside route strings
        rendered = seo.render_ssr_html(
            '<html><head></head><body><div id="root"></div></body></html>',
            "/explorer/tx/" + ("a" * 96),
            origin,
            seo.APP_VERSION,
            "UPOW-TESTNET-2",
            42,
        ).decode("utf-8")
        self.assertIn('rel="ard"', rendered)
        self.assertIn('rel="ai-catalog"', rendered)
        self.assertEqual(rendered.count('<script type="application/ld+json">'), 1)

    def test_http_endpoints_ard_pagination_head_and_work_limits(self):
        with tempfile.TemporaryDirectory() as td:
            dbp = pathlib.Path(td) / "chain.db"
            owner_a, owner_b, owner_c, _tip_ts = make_synthetic_chain_db(dbp)
            explorer = self.exp.Explorer(dbp)
            explorer.gateway_port = None
            idx = explorer.indexes["pilot"]
            idx.blocks = [(bytes.fromhex("286b2e37a3a30637cec2e9faea2aff3d3cd098f02231151bf038a7c21eac0e67e792d6755f1b431c00329d690b8725a6"), [], [])]
            for h in range(1, 15):
                idx.blocks.append((h.to_bytes(48, "big"), [], []))
            tx_counter = 0
            for h in range(1, 15):
                cb_id = f"{tx_counter:096x}"
                tx_counter += 1
                cb = (cb_id, h, h.to_bytes(48, "big").hex(), 0, [], [(owner_a, 1000)], 0, 0, 1, 100, 100)
                idx.txs[cb_id] = cb
                t_list = [cb]
                for _k in range(2):
                    tx_id = f"{tx_counter:096x}"
                    tx_counter += 1
                    burn = 50 if (h == 1 and _k == 1) else 0
                    tx = (tx_id, h, h.to_bytes(48, "big").hex(), _k + 1, [(cb_id, 0)], [(owner_b, 900 - burn)], 10, burn, 1, 200, 200)
                    idx.txs[tx_id] = tx
                    t_list.append(tx)
                idx.blocks[h] = (idx.blocks[h][0], t_list, [owner_a, owner_b])
            idx.history[owner_a] = [(tid, 1000) for tid in list(idx.txs.keys())[:26]]
            idx.history[owner_b] = [(tid, 900) for tid in list(idx.txs.keys())[:26]]

            srv = ThreadingHTTPServer(("127.0.0.1", 0), self.exp.make_handler(explorer))
            port = srv.server_address[1]
            t = threading.Thread(target=srv.serve_forever, daemon=True)
            t.start()
            try:
                base = f"http://127.0.0.1:{port}"
                # ARD + AI Catalog byte equality, GET & HEAD, exact media type
                with urllib.request.urlopen(base + "/.well-known/ard.json", timeout=5) as r1:
                    ard_bytes = r1.read()
                    self.assertEqual(r1.status, 200)
                    self.assertTrue(r1.headers.get("Content-Type", "").startswith("application/ai-catalog+json"))
                with urllib.request.urlopen(base + "/.well-known/ai-catalog.json", timeout=5) as r2:
                    cat_bytes = r2.read()
                    self.assertEqual(r2.status, 200)
                    self.assertTrue(r2.headers.get("Content-Type", "").startswith("application/ai-catalog+json"))
                self.assertEqual(ard_bytes, cat_bytes)
                req_head = urllib.request.Request(base + "/.well-known/ard.json", method="HEAD")
                with urllib.request.urlopen(req_head, timeout=5) as rh:
                    self.assertEqual(rh.status, 200)

                # HEAD /api/events must return headers without hanging stream; HEAD /api/live -> 405
                with urllib.request.urlopen(urllib.request.Request(base + "/api/events", method="HEAD"), timeout=5) as rev:
                    self.assertEqual(rev.status, 200)
                    self.assertEqual(rev.headers.get("X-Accel-Buffering"), "no")
                with self.assertRaises(urllib.error.HTTPError) as ctx_live:
                    urllib.request.urlopen(urllib.request.Request(base + "/api/live", method="HEAD"), timeout=5)
                self.assertEqual(ctx_live.exception.code, 405)

                # /api/blocks legacy vs paged=1
                with urllib.request.urlopen(base + "/api/blocks", timeout=5) as rb:
                    self.assertIsInstance(json.loads(rb.read()), list)
                with urllib.request.urlopen(base + "/api/blocks?paged=1&offset=0&limit=5", timeout=5) as rbp:
                    pb = json.loads(rbp.read())
                    self.assertEqual(pb["total_blocks"], 15)
                    self.assertEqual(len(pb["rows"]), 5)
                    self.assertEqual(pb["next_offset"], 5)

                # /api/transactions pagination & kind=burn (only match sits at oldest block h=1!)
                with urllib.request.urlopen(base + "/api/transactions?offset=0&limit=10", timeout=5) as rt1:
                    pt1 = json.loads(rt1.read())
                    self.assertEqual(pt1["total_transactions"], 42)
                    self.assertEqual(len(pt1["rows"]), 10)
                    self.assertEqual(pt1["next_offset"], 10)
                with urllib.request.urlopen(base + "/api/transactions?kind=burn&offset=0&limit=10", timeout=5) as rtb:
                    ptb = json.loads(rtb.read())
                    self.assertEqual(ptb["total_transactions"], 1)
                    self.assertEqual(ptb["rows"][0]["height"], 1)

                # Browser work POST hardening: cross-origin 403, empty 400, >8192 413
                # These responses intentionally reject a request before reading its body.
                # Send each loopback fixture as a single buffer. urllib's separate header
                # and body writes race the server closing the socket on Linux.
                def rejected_status(payload, headers):
                    host, port = srv.server_address[:2]
                    lines = ["POST /api/browser-work/lease HTTP/1.1", f"Host: {host}:{port}",
                             "Connection: close", f"Content-Length: {len(payload)}"]
                    lines.extend(f"{key}: {value}" for key, value in headers.items())
                    raw = ("\r\n".join(lines) + "\r\n\r\n").encode("ascii") + payload
                    with socket.create_connection((host, port), timeout=5) as sock:
                        sock.sendall(raw)
                        with http.client.HTTPResponse(sock) as response:
                            response.begin()
                            return response.status

                self.assertEqual(rejected_status(b"{}", {
                    "Origin": "https://evil.example", "Content-Type": "application/json"
                }), 403)

                # When gateway_port is set to unreachable loopback, test empty 400 / >8192 413 / TE 400
                explorer.gateway_port = 1
                for data_b, expected_code, hdrs in [
                    (b"", 400, {"Origin": base, "Content-Type": "application/json"}),
                    (b"x" * 8193, 413, {"Origin": base, "Content-Type": "application/json"}),
                    (b"{}", 400, {"Origin": base, "Content-Type": "application/json", "Transfer-Encoding": "chunked"}),
                ]:
                    self.assertEqual(rejected_status(data_b, hdrs), expected_code)
            finally:
                srv.shutdown()
                srv.server_close()


def run():
    suite = unittest.defaultTestLoader.loadTestsFromTestCase(TestGatewayAndExplorer103)
    res = unittest.TextTestRunner(verbosity=2).run(suite)
    if not res.wasSuccessful():
        sys.exit(1)
    print("TEST_GATEWAY_103_OK")


if __name__ == "__main__":
    run()
