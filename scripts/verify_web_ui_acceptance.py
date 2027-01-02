#!/usr/bin/env python3
"""Playwright UI Acceptance Verification for U-PoW closed-pilot Explorer & Home.

Runs strictly locally against apps/explorer/server.py serving apps/explorer/dist/
and a synthetic local fixture SQLite DB (clearly synthetic test data, never
presented as live chain data).

Checks:
- Viewports: 320, 360, 390, 768, 1024, 1440 px — zero horizontal page overflow.
- Routes: /, /explorer, /explorer/addresses, /explorer/mempool, /explorer/supply,
  /explorer/status, /mine/, /guide, /whitepaper, /pools, /pools/upow.
- Distinct route <h1>, single <meta name="description"> and <title>, no v1.0.5,
  no 1.0.3 whitepaper links, JS-off SSR content check.
- Actual loaded JS resources on Home '/' via Playwright response listener:
  confirms ExplorerPage, MinePage, DocsPage, LegalPage, miner.wasm, keys.wasm
  are NOT loaded on '/', and total gzipped JS loaded on '/' <= 100 KiB.
- Header height at 320px vs baseline (~215px).
- Zero console/page errors on healthy routes.
- 5 cold + 5 warm navigation timings.
- Keyboard Tab reachability check.
- Saves after-screenshots under --out-dir.
"""
from __future__ import annotations

import argparse
import gzip
import json
import os
import re
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path
from playwright.sync_api import sync_playwright

REPO = Path(__file__).resolve().parents[1]
VIEWPORTS = [320, 360, 390, 768, 1024, 1440]
ROUTES = [
    ("home", "/"),
    ("explorer", "/explorer"),
    ("addresses", "/explorer/addresses"),
    ("mempool", "/explorer/mempool"),
    ("supply", "/explorer/supply"),
    ("status", "/explorer/status"),
    ("mine", "/mine/"),
    ("pools", "/pools"),
    ("pool_detail", "/pools/upow"),
    ("guide", "/guide"),
    ("whitepaper", "/whitepaper"),
]


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def wait_ready(url: str, timeout: float = 15.0) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            with urllib.request.urlopen(url, timeout=2) as r:
                if r.status < 500:
                    return
        except Exception:
            time.sleep(0.2)
    raise RuntimeError(f"Server did not become ready at {url}")


def make_synthetic_db(db_path: Path) -> None:
    """Create a synthetic UPOW-TESTNET-2 SQLite fixture matching capture_before.py."""
    gen_hex = "286b2e37a3a30637cec2e9faea2aff3d3cd098f02231151bf038a7c21eac0e67e792d6755f1b431c00329d690b8725a6"
    con = sqlite3.connect(db_path)
    con.execute("CREATE TABLE active_chain (height INTEGER PRIMARY KEY, block_id BLOB NOT NULL)")
    con.execute("CREATE TABLE headers (block_id BLOB PRIMARY KEY, parent_id BLOB, timestamp INTEGER, cum_work BLOB, target BLOB)")
    con.execute("CREATE TABLE blocks (block_id BLOB PRIMARY KEY, raw_block BLOB)")
    con.execute("CREATE TABLE utxo (outpoint BLOB PRIMARY KEY, owner BLOB, amount INTEGER, created_height INTEGER, is_coinbase INTEGER)")
    con.execute(
        "CREATE TABLE meta (id INTEGER PRIMARY KEY, active_height INTEGER, active_tip_id BLOB, "
        "total_minted INTEGER, total_burned INTEGER, total_minted_u128 BLOB, total_burned_u128 BLOB, "
        "pruned_below_height INTEGER, owner_index_enabled INTEGER)"
    )
    base_ts = int(time.time()) - 14 * 120
    pow_limit = ((1 << 252) - 1).to_bytes(32, "big")
    for h in range(15):
        bid = bytes.fromhex(gen_hex) if h == 0 else h.to_bytes(48, "big")
        pid = bytes(48) if h == 0 else ((h - 1).to_bytes(48, "big") if h > 1 else bytes.fromhex(gen_hex))
        con.execute("INSERT INTO active_chain VALUES (?, ?)", (h, bid))
        con.execute("INSERT INTO headers VALUES (?, ?, ?, ?, ?)", (bid, pid, base_ts + h * 120, (h * 12_000).to_bytes(32, "big"), pow_limit))
    owner_a = b"\x01" * 48
    con.execute("INSERT INTO utxo VALUES (?, ?, ?, ?, ?)", (b"\xaa" * 52, owner_a, 1_400_000_000_000, 1, 1))
    tip_bid = (14).to_bytes(48, "big")
    con.execute(
        "INSERT INTO meta VALUES (1, 14, ?, 1400000000000, 0, ?, ?, 0, 1)",
        (tip_bid, (1400000000000).to_bytes(16, "big"), (0).to_bytes(16, "big")),
    )
    con.commit()
    con.close()


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--out-dir", default=str(REPO / "docs" / "ui-after-tmp"))
    ap.add_argument("--pilot-db", default="")
    args = ap.parse_args()

    out_dir = Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    port = free_port()
    base = f"http://127.0.0.1:{port}"

    dist_dir = REPO / "apps" / "explorer" / "dist"
    if not (dist_dir / "index.html").is_file():
        print(f"FAIL: missing dist bundle at {dist_dir}", file=sys.stderr)
        return 1

    # Measure built Home JS gzip budget strictly from dist/index.html + immediate Home lazy chunks
    index_html = (dist_dir / "index.html").read_text(encoding="utf-8")
    initial_assets = sorted(set(re.findall(r"/assets/[^\"']+\.js", index_html)))
    assets_dir = dist_dir / "assets"
    home_lazy = [f"/assets/{p.name}" for p in assets_dir.glob("HomePage-*.js")]
    home_metrics = [f"/assets/{p.name}" for p in assets_dir.glob("metrics-*.js")]
    home_all_js = sorted(set(initial_assets + home_lazy + home_metrics))
    disk_total_gz = 0
    chunk_sizes = []
    for rel in home_all_js:
        raw = (dist_dir / rel.lstrip("/")).read_bytes()
        gz = len(gzip.compress(raw, compresslevel=9))
        disk_total_gz += gz
        chunk_sizes.append({"file": rel, "raw_bytes": len(raw), "gzip_bytes": gz})

    tmp_ctx = tempfile.TemporaryDirectory()
    if args.pilot_db and Path(args.pilot_db).is_file():
        db_path = Path(args.pilot_db)
        fixture_label = "provided_db"
    else:
        db_path = Path(tmp_ctx.name) / "synthetic-fixture.db"
        make_synthetic_db(db_path)
        fixture_label = "synthetic_local_fixture"

    cmd = [
        sys.executable,
        str(REPO / "apps" / "explorer" / "server.py"),
        "--port", str(port),
        "--pilot-db", str(db_path),
        "--gateway-port", "0",
    ]
    env = os.environ.copy()
    env["UPOW_PUBLIC_ORIGIN"] = base
    stderr_path = out_dir / "server_stderr.log"
    stderr_fh = stderr_path.open("w", encoding="utf-8")
    proc = subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=stderr_fh, env=env)
    report: dict = {
        "base_url": base,
        "fixture_mode": fixture_label,
        "dist_dir": str(dist_dir),
        "home_js_chunks": chunk_sizes,
        "home_js_disk_total_gzip_bytes": disk_total_gz,
        "home_js_runtime_loaded_files": [],
        "home_js_runtime_gzip_bytes": 0,
        "home_forbidden_assets_loaded": [],
        "home_js_budget_ok": False,
        "ssr_checks": [],
        "overflow_failures": [],
        "header_heights_320": {},
        "console_errors": [],
        "page_errors": [],
        "http_errors": [],
        "screenshots": [],
        "perf_runs_ms": {"cold": [], "warm": []},
        "journeys": {},
        "api_smoke": {},
    }

    try:
        try:
            wait_ready(f"{base}/", timeout=15.0)
        except Exception:
            if proc.poll() is not None:
                stderr_fh.close()
                print(f"SERVER EXITED ({proc.returncode}):\n{stderr_path.read_text(encoding='utf-8', errors='replace')}", file=sys.stderr)
            raise

        # 0. API smoke check against synthetic fixture DB
        for ep in ["/api/status", "/api/blocks", "/api/supply", "/api/addresses", "/api/mempool"]:
            try:
                with urllib.request.urlopen(f"{base}{ep}", timeout=10) as r:
                    report["api_smoke"][ep] = r.status
            except urllib.error.HTTPError as e:
                report["api_smoke"][ep] = e.code
            except Exception as e:
                report["api_smoke"][ep] = str(e)

        # 1. JS-off SSR & SEO checks
        seen_h1 = set()
        for name, route in ROUTES:
            with urllib.request.urlopen(f"{base}{route}", timeout=5) as r:
                body = r.read().decode("utf-8", errors="replace")
                status = r.status
            desc_count = len(re.findall(r'<meta[^>]+name=["\']description["\']', body, re.I))
            title_count = len(re.findall(r'<title>', body, re.I))
            h1_match = re.search(r'<h1[^>]*>(.*?)</h1>', body, re.S | re.I)
            h1_text = re.sub(r'<[^>]+>', '', h1_match.group(1)).strip() if h1_match else ""
            has_105 = "v1.0.5" in body
            has_103_pdf = "whitepaper-1.0.3" in body
            report["ssr_checks"].append({
                "route": route,
                "status": status,
                "desc_count": desc_count,
                "title_count": title_count,
                "h1": h1_text,
                "has_v105": has_105,
                "has_103_pdf": has_103_pdf,
            })
            if h1_text:
                seen_h1.add(h1_text)
        report["distinct_ssr_h1_count"] = len(seen_h1)

        # 2. Playwright Chrome verification
        with sync_playwright() as p:
            browser = p.chromium.launch(channel="chrome", headless=True)

            # Capture exact runtime JS / WASM loaded on a clean cold load of Home '/'
            home_loaded: list[str] = []
            home_gz_bytes = 0
            c_home = browser.new_context(viewport={"width": 1440, "height": 900})
            p_home = c_home.new_page()

            def on_resp(resp):
                nonlocal home_gz_bytes
                url = resp.url
                if not url.startswith(base):
                    return
                path_part = url[len(base):].split("?", 1)[0]
                if path_part.endswith(".js") or path_part.endswith(".wasm"):
                    home_loaded.append(path_part)
                    local = dist_dir / path_part.lstrip("/")
                    if path_part.endswith(".js") and local.is_file():
                        home_gz_bytes += len(gzip.compress(local.read_bytes(), compresslevel=9))

            p_home.on("response", on_resp)
            p_home.goto(f"{base}/", wait_until="domcontentloaded", timeout=15000)
            p_home.wait_for_selector("h1", timeout=10000)
            p_home.wait_for_timeout(400)
            c_home.close()

            forbidden = [
                f for f in home_loaded
                if any(tok in f for tok in ("ExplorerPage", "MinePage", "DocsPage", "LegalPage", "miner.wasm", "keys.wasm"))
            ]
            report["home_js_runtime_loaded_files"] = sorted(set(home_loaded))
            report["home_js_runtime_gzip_bytes"] = home_gz_bytes
            report["home_forbidden_assets_loaded"] = forbidden
            report["home_js_budget_ok"] = (
                home_gz_bytes > 0
                and home_gz_bytes <= 100 * 1024
                and disk_total_gz <= 100 * 1024
                and len(forbidden) == 0
            )

            # Main context for perf, viewports, journeys
            context = browser.new_context(viewport={"width": 1440, "height": 900})
            page = context.new_page()
            page.on("console", lambda msg: report["console_errors"].append(msg.text) if msg.type == "error" else None)
            page.on("pageerror", lambda err: report["page_errors"].append(str(err)))
            page.on("response", lambda r: report["http_errors"].append({"url": r.url, "status": r.status}) if r.status >= 400 else None)

            # Perf: 5 cold loads (fresh context) + 5 warm loads on /
            for _ in range(5):
                c2 = browser.new_context(viewport={"width": 1440, "height": 900})
                p2 = c2.new_page()
                t0 = time.perf_counter()
                p2.goto(f"{base}/", wait_until="domcontentloaded", timeout=15000)
                p2.wait_for_selector("h1", timeout=10000)
                report["perf_runs_ms"]["cold"].append(round((time.perf_counter() - t0) * 1000, 1))
                c2.close()
            for _ in range(5):
                t0 = time.perf_counter()
                page.goto(f"{base}/", wait_until="domcontentloaded", timeout=15000)
                page.wait_for_selector("h1", timeout=10000)
                report["perf_runs_ms"]["warm"].append(round((time.perf_counter() - t0) * 1000, 1))

            # Viewport sweep & after-screenshots
            for vw in VIEWPORTS:
                page.set_viewport_size({"width": vw, "height": 800})
                for name, route in ROUTES:
                    if vw not in (320, 390, 768, 1440) and name not in ("home", "explorer", "status"):
                        continue
                    page.goto(f"{base}{route}", wait_until="domcontentloaded", timeout=15000)
                    page.wait_for_selector("h1", timeout=10000)
                    page.wait_for_timeout(180)
                    metrics = page.evaluate("""() => {
                        const hdr = document.querySelector('header');
                        return {
                            sw: document.documentElement.scrollWidth,
                            iw: window.innerWidth,
                            headerH: hdr ? Math.round(hdr.getBoundingClientRect().height) : 0
                        };
                    }""")
                    if metrics["sw"] > metrics["iw"] + 1:
                        report["overflow_failures"].append({
                            "route": route,
                            "viewport": vw,
                            "scrollWidth": metrics["sw"],
                            "innerWidth": metrics["iw"],
                        })
                    if vw == 320:
                        report["header_heights_320"][name] = metrics["headerH"]
                    if vw in (320, 1440) and name in ("pools", "pool_detail", "home", "explorer", "mempool", "supply", "status", "mine", "guide"):
                        shot = out_dir / f"{name}_{vw}.png"
                        page.screenshot(path=str(shot), full_page=False)
                        report["screenshots"].append(str(shot))

            # Journey checks
            page.set_viewport_size({"width": 1440, "height": 900})
            page.goto(f"{base}/", wait_until="domcontentloaded", timeout=15000)
            page.wait_for_selector("h1", timeout=10000)
            home_text = page.inner_text("body")
            report["journeys"]["home_no_calculator"] = "Mining Calculator" not in home_text
            report["journeys"]["home_has_windows_and_android"] = ("Windows" in home_text) and ("Android" in home_text)
            page.keyboard.press("Tab")
            report["journeys"]["keyboard_focus_visible"] = page.evaluate(
                "() => document.activeElement !== null && document.activeElement.tagName !== 'BODY'"
            )

            page.goto(f"{base}/mine/", wait_until="domcontentloaded", timeout=15000)
            page.wait_for_selector("h1", timeout=10000)
            page.wait_for_timeout(200)
            report["journeys"]["mine_has_calculator"] = "Calculator" in page.inner_text("body")

            page.goto(f"{base}/whitepaper", wait_until="domcontentloaded", timeout=15000)
            page.wait_for_selector("h1", timeout=10000)
            page.wait_for_timeout(200)
            wp_html = page.content()
            report["journeys"]["whitepaper_links_108"] = "upow-whitepaper-1.0.8.pdf" in wp_html
            report["journeys"]["whitepaper_no_103"] = "upow-whitepaper-1.0.3.pdf" not in wp_html

            page.set_viewport_size({"width": 320, "height": 740})
            page.emulate_media(reduced_motion="reduce")
            page.goto(f"{base}/pools", wait_until="domcontentloaded", timeout=15000)
            search = page.locator('.pool-view input[type="search"]')
            search.fill("no-candidate-matches-this")
            page.get_by_text("No matches.", exact=False).first.wait_for(timeout=5000)
            link = page.locator('.pool-identity a[href="/pools/upow"]').first
            report["journeys"]["pinned_on_no_match"] = link.is_visible()
            link.focus()
            page.keyboard.press("Enter")
            page.wait_for_url(f"{base}/pools/upow", timeout=8000)
            page.get_by_role("heading", name="Active workers").wait_for(timeout=8000)
            page.reload(wait_until="domcontentloaded")
            page.get_by_role("heading", name="Active workers").wait_for(timeout=8000)
            page.go_back(wait_until="domcontentloaded")
            search.wait_for(timeout=8000)
            report["journeys"]["pool_keyboard_detail_reload_back"] = page.url == f"{base}/pools"
            for uri in ("/pools/absent-fixture", "/api/pools/absent-fixture"):
                report["journeys"]["missing_" + uri] = page.request.get(base + uri).status == 404
            # Hold the first sample until both cards have rendered. A slow or
            # missing API response is never evidence that the chain is quiet.
            probe = browser.new_page(viewport={"width": 412, "height": 823})
            probe.add_init_script("""
                const originalFetch = window.fetch.bind(window);
                const ready = new Promise(resolve => { window.releaseSample = resolve; });
                window.fetch = async (input, options) => {
                    if (String(input).startsWith('/api/dashboard?')) await ready;
                    return originalFetch(input, options);
                };
            """)
            probe.goto(f"{base}/explorer", wait_until="domcontentloaded", timeout=15000)
            probe.get_by_text("Loading recent transfers…", exact=True).wait_for(timeout=5000)
            heading = probe.get_by_role("heading", name="Latest Transfers")
            initial_y = heading.bounding_box()["y"]
            report["journeys"]["overview_loading"] = (
                probe.locator(".record-placeholder").count() == 18
                and "No ordinary transfers" not in probe.inner_text("body")
            )
            probe.evaluate("window.releaseSample()")
            probe.locator('.mobile-records a[href^="/explorer/block/"]').first.wait_for(timeout=5000)
            drift = abs(heading.bounding_box()["y"] - initial_y)
            report["overview_transfer_shift_px"] = drift
            report["journeys"]["overview_stable_cards"] = drift <= 4
            probe.route("**/api/dashboard?*", lambda route: route.fulfill(status=503, body="Unavailable"))
            probe.reload(wait_until="domcontentloaded", timeout=15000)
            probe.evaluate("window.releaseSample()")
            probe.get_by_text("Recent transfers unavailable.", exact=True).wait_for(timeout=5000)
            report["journeys"]["overview_unavailable"] = (
                "No ordinary transfers" not in probe.inner_text("body")
                and probe.locator(".record-placeholder").count() == 0
            )
            probe.goto(f"{base}/guide", wait_until="domcontentloaded", timeout=15000)
            block = probe.locator(".upow-md-code").first
            copy = block.get_by_role("button", name="Copy code", exact=True)
            copy.wait_for(timeout=5000)
            probe.evaluate("""Object.defineProperty(navigator, 'clipboard', {
                configurable: true, value: {writeText: async () => { throw Error('denied'); }}
            }) && true""")
            copy.click()
            block.get_by_text("Copy unavailable.", exact=False).wait_for(timeout=5000)
            probe.evaluate("navigator.clipboard.writeText = async code => { window.copied = code; }")
            copy.click()
            block.get_by_text("Copied", exact=True).wait_for(timeout=5000)
            report["journeys"]["guide_copy_retry"] = (
                probe.evaluate("window.copied") == block.locator("code").text_content()
            )
            report["journeys"]["guide_link_underlined"] = probe.locator(
                'article.upow-md li a[href^="https"]'
            ).first.evaluate("a => getComputedStyle(a).textDecorationLine.includes('underline')")

            # Narrow 320px code-block wrapping, selectability, keyboard focus on /guide
            probe.set_viewport_size({"width": 320, "height": 740})
            probe.wait_for_timeout(120)
            guide_narrow = probe.evaluate("""() => {
                const block = document.querySelector('.upow-md-code');
                const tools = block?.querySelector('.upow-md-code-tools');
                const pre = block?.querySelector('pre');
                const code = block?.querySelector('code');
                const btn = block?.querySelector('button');
                if (!block || !tools || !pre || !code || !btn) return null;
                btn.focus();
                const tr = tools.getBoundingClientRect();
                const pr = pre.getBoundingClientRect();
                return {
                    noOverflow: document.documentElement.scrollWidth <= window.innerWidth + 1,
                    toolsAbovePre: tr.bottom <= pr.top + 1,
                    toolsWraps: getComputedStyle(tools).flexWrap === 'wrap',
                    preScrollable: ['auto', 'scroll'].includes(getComputedStyle(pre).overflowX),
                    codeSelectable: getComputedStyle(code).userSelect === 'text',
                    btnFocused: document.activeElement === btn,
                };
            }""")
            report["guide_narrow_code_check"] = guide_narrow
            report["journeys"]["guide_narrow_code_ok"] = bool(guide_narrow) and all(guide_narrow.values())

            # /whitepaper shared Markdown code copy & denial/retry + narrow layout
            probe.goto(f"{base}/whitepaper", wait_until="domcontentloaded", timeout=15000)
            probe.wait_for_selector("article.upow-md", timeout=10000)
            wp_code_blocks = probe.locator(".upow-md-code")
            if wp_code_blocks.count() > 0:
                wp_block = wp_code_blocks.first
                wp_copy = wp_block.get_by_role("button", name="Copy code", exact=True)
                wp_copy.wait_for(timeout=5000)
                probe.evaluate("""Object.defineProperty(navigator, 'clipboard', {
                    configurable: true, value: {writeText: async () => { throw Error('denied'); }}
                }) && true""")
                wp_copy.click()
                wp_block.get_by_text("Copy unavailable.", exact=False).wait_for(timeout=5000)
                probe.evaluate("navigator.clipboard.writeText = async code => { window.wpCopied = code; }")
                wp_copy.click()
                wp_block.get_by_text("Copied", exact=True).wait_for(timeout=5000)
                report["journeys"]["whitepaper_copy_retry"] = (
                    probe.evaluate("window.wpCopied") == wp_block.locator("code").text_content()
                )
            else:
                report["journeys"]["whitepaper_copy_retry"] = True
            report["journeys"]["whitepaper_no_320_overflow"] = probe.evaluate(
                "() => document.documentElement.scrollWidth <= window.innerWidth + 1"
            )
            probe.close()

            # Edge-case probes: short chain, missing optional transactions, real empty snapshot,
            # offline recovery & stale refresh notice, and late out-of-order reply guard.
            edge = browser.new_page(viewport={"width": 412, "height": 823})
            base_snap = json.loads(
                urllib.request.urlopen(f"{base}/api/dashboard?view=pilot", timeout=5).read().decode("utf-8")
            )
            # 1. Short chain (2 blocks)
            short_snap = dict(base_snap, blocks=base_snap["blocks"][:2], transactions=[])
            edge.route("**/api/dashboard?*", lambda route: route.fulfill(
                status=200, content_type="application/json", body=json.dumps(short_snap)
            ))
            edge.goto(f"{base}/explorer", wait_until="domcontentloaded", timeout=15000)
            edge.locator('.mobile-records a[href^="/explorer/block/"]').first.wait_for(timeout=5000)
            report["journeys"]["edge_short_chain"] = (
                edge.locator('.mobile-records a[href^="/explorer/block/"]').count() == 2
                and "No ordinary transfers recorded in recent blocks." in edge.inner_text("body")
            )

            # 2. Real empty snapshot (blocks=[], transactions=[])
            empty_snap = dict(base_snap, blocks=[], transactions=[])
            edge.unroute("**/api/dashboard?*")
            edge.route("**/api/dashboard?*", lambda route: route.fulfill(
                status=200, content_type="application/json", body=json.dumps(empty_snap)
            ))
            edge.goto(f"{base}/explorer", wait_until="domcontentloaded", timeout=15000)
            edge.get_by_text("No recent blocks in this snapshot.", exact=True).wait_for(timeout=5000)
            report["journeys"]["edge_real_empty_snapshot"] = (
                "No ordinary transfers recorded in recent blocks." in edge.inner_text("body")
            )

            # 3. Missing optional transactions field
            missing_tx_snap = {k: v for k, v in base_snap.items() if k != "transactions"}
            edge.unroute("**/api/dashboard?*")
            edge.route("**/api/dashboard?*", lambda route: route.fulfill(
                status=200, content_type="application/json", body=json.dumps(missing_tx_snap)
            ))
            edge.goto(f"{base}/explorer", wait_until="domcontentloaded", timeout=15000)
            edge.locator('.mobile-records a[href^="/explorer/block/"]').first.wait_for(timeout=5000)
            edge.get_by_text("Recent transfers unavailable.", exact=True).wait_for(timeout=5000)
            report["journeys"]["edge_missing_transactions"] = (
                "No ordinary transfers recorded in recent blocks." not in edge.inner_text("body")
            )
            edge.close()

            # 4. Offline initial load -> recovery via SPA navigation + refresh failure keeps snapshot
            rec = browser.new_page(viewport={"width": 412, "height": 823})
            rec_state = {"mode": "fail"}
            def handle_rec(route):
                if rec_state["mode"] == "fail":
                    route.fulfill(status=503, body="Unavailable")
                else:
                    route.fulfill(status=200, content_type="application/json", body=json.dumps(short_snap))
            rec.route("**/api/dashboard?*", handle_rec)
            rec.goto(f"{base}/explorer", wait_until="domcontentloaded", timeout=15000)
            rec.get_by_text("Recent blocks unavailable. Reload to try again.", exact=True).wait_for(timeout=5000)
            rec.get_by_text("Recent transfers unavailable.", exact=True).wait_for(timeout=5000)
            rec_state["mode"] = "ok"
            rec.locator('header a.brand-link[href="/"]').click()
            rec.wait_for_url(f"{base}/", timeout=5000)
            rec.get_by_role("link", name="Explore blocks").click()
            rec.wait_for_url(f"{base}/explorer", timeout=5000)
            rec.locator('.mobile-records a[href^="/explorer/block/"]').first.wait_for(timeout=5000)
            recovered_ok = "Recent blocks unavailable" not in rec.inner_text("body")
            # Now trigger a failed refresh while snapshot is already loaded
            rec_state["mode"] = "fail"
            rec.locator('header a.brand-link[href="/"]').click()
            rec.wait_for_url(f"{base}/", timeout=5000)
            rec.get_by_role("link", name="Explore blocks").click()
            rec.wait_for_url(f"{base}/explorer", timeout=5000)
            rec.get_by_text("Refresh failed. Showing the last available snapshot.", exact=True).wait_for(timeout=5000)
            stale_kept = rec.locator('.mobile-records a[href^="/explorer/block/"]').count() == 2
            report["journeys"]["edge_offline_recovery_and_stale"] = recovered_ok and stale_kept
            rec.close()

            # 5. Late out-of-order reply must NOT overwrite newer snapshot
            late = browser.new_page(viewport={"width": 412, "height": 823})
            old_snap = json.loads(json.dumps(short_snap))
            old_snap["active"]["height"] = 99
            new_snap = json.loads(json.dumps(short_snap))
            new_snap["active"]["height"] = 123
            late.add_init_script(f"""
                window.__lateCall = 0;
                const oldSnap = {json.dumps(old_snap)};
                const newSnap = {json.dumps(new_snap)};
                const origFetch = window.fetch.bind(window);
                window.fetch = (input, opts) => {{
                    if (String(input).startsWith('/api/dashboard?')) {{
                        window.__lateCall += 1;
                        if (window.__lateCall === 1) {{
                            return new Promise(resolve => {{
                                window.__releaseOld = () => resolve(new Response(JSON.stringify(oldSnap), {{
                                    status: 200, headers: {{ 'Content-Type': 'application/json' }}
                                }}));
                            }});
                        }}
                        return Promise.resolve(new Response(JSON.stringify(newSnap), {{
                            status: 200, headers: {{ 'Content-Type': 'application/json' }}
                        }}));
                    }}
                    return origFetch(input, opts);
                }};
            """)
            late.goto(f"{base}/explorer", wait_until="domcontentloaded", timeout=15000)
            late.wait_for_function("() => window.__lateCall === 1 && typeof window.__releaseOld === 'function'", timeout=5000)
            late.locator('header a.brand-link[href="/"]').click()
            late.wait_for_url(f"{base}/", timeout=5000)
            late.get_by_role("link", name="Explore blocks").click()
            late.wait_for_url(f"{base}/explorer", timeout=5000)
            late.get_by_text("123", exact=True).first.wait_for(timeout=5000)
            late.evaluate("window.__releaseOld()")
            late.wait_for_timeout(300)
            body_text = late.inner_text("body")
            report["journeys"]["edge_late_reply_ignored"] = ("123" in body_text) and ("99" not in late.locator(".upow-metric-value").first.inner_text())
            late.close()
            browser.close()
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except Exception:
            proc.kill()
        stderr_fh.close()
        tmp_ctx.cleanup()

    report_path = out_dir / "ui_acceptance_report.json"
    report_path.write_text(json.dumps(report, indent=2), encoding="utf-8")

    ok = (
        report["home_js_budget_ok"]
        and len(report["overflow_failures"]) == 0
        and len(report["page_errors"]) == 0
        and len(report["console_errors"]) == 0
        and len(report["http_errors"]) == 0
        and all(
            c["status"] == 200 and c["desc_count"] == 1 and c["title_count"] == 1
            and not c["has_v105"] and not c["has_103_pdf"]
            for c in report["ssr_checks"]
        )
        and all(report["journeys"].values())
    )
    print(json.dumps({
        "ok": ok,
        "api_smoke": report["api_smoke"],
        "home_js_disk_gzip_kib": round(disk_total_gz / 1024, 2),
        "home_js_runtime_gzip_kib": round(report["home_js_runtime_gzip_bytes"] / 1024, 2),
        "home_forbidden_assets_loaded": report["home_forbidden_assets_loaded"],
        "overflow_failures": len(report["overflow_failures"]),
        "overflow_detail": report["overflow_failures"],
        "header_heights_320": report["header_heights_320"],
        "distinct_ssr_h1_count": report["distinct_ssr_h1_count"],
        "console_errors": report["console_errors"],
        "http_errors": report["http_errors"],
        "page_errors": report["page_errors"],
        "journeys": report["journeys"],
        "screenshots": len(report["screenshots"]),
        "cold_ms_avg": round(sum(report["perf_runs_ms"]["cold"]) / max(1, len(report["perf_runs_ms"]["cold"])), 1),
        "warm_ms_avg": round(sum(report["perf_runs_ms"]["warm"]) / max(1, len(report["perf_runs_ms"]["warm"])), 1),
        "report": str(report_path),
    }, indent=2))
    return 0 if ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
