"""SEO, structured data (JSON-LD), and Agentic Browsing / AI discovery generators for U-PoW."""

from __future__ import annotations

import html
import json
import os
import re
from urllib.parse import urlsplit
try:
    import tomllib  # Python 3.11+
except ModuleNotFoundError:  # Python 3.10 fallback (e.g. Ubuntu 22.04)
    tomllib = None  # type: ignore[assignment]
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[2]


def load_workspace_version() -> str:
    """Load the authoritative workspace package version from root Cargo.toml."""
    cargo_toml = REPO_ROOT / "Cargo.toml"
    try:
        if tomllib is not None:
            with cargo_toml.open("rb") as fh:
                data = tomllib.load(fh)
            ver = data.get("workspace", {}).get("package", {}).get("version")
            if isinstance(ver, str) and ver.strip():
                return ver.strip()
        text = cargo_toml.read_text(encoding="utf-8")
        m = re.search(
            r"(?ms)^\[workspace\.package\].*?^version\s*=\s*\"([^\"]+)\"",
            text,
        )
        if m and m.group(1).strip():
            return m.group(1).strip()
    except OSError:
        pass
    return "0.0.0"


APP_VERSION = load_workspace_version()

STATIC_FILES = {
    "/favicon.svg": ("favicon.svg", "image/svg+xml"),
    "/favicon.ico": ("favicon.ico", "image/x-icon"),
    "/apple-touch-icon.png": ("apple-touch-icon.png", "image/png"),
    "/icon-192.png": ("icon-192.png", "image/png"),
    "/icon-512.png": ("icon-512.png", "image/png"),
    "/og-image.png": ("og-image.png", "image/png"),
    "/manifest.webmanifest": ("manifest.webmanifest", "application/manifest+json"),
}

FAQ_ITEMS = [
    (
        "What is U-PoW (Universal Proof of Work)?",
        "U-PoW is an open-source, CPU-oriented Layer-1 blockchain network using memory-hard Argon2d proof of work (128 MiB scratchpad per worker) and post-quantum FIPS 204 ML-DSA-44 signatures, with zero premine and 120-second target block spacing.",
    ),
    (
        "How does Argon2d CPU mining work on U-PoW?",
        "U-PoW mines directly on standard CPUs via desktop software, CLI solo miner, or the foreground WebAssembly browser miner at /mine/. Each mining job uses Argon2d with a 128 MiB scratchpad and SHA3-384 domain-separated commitments to keep mining accessible without specialized ASICs.",
    ),
    (
        "Why does U-PoW use ML-DSA-44 post-quantum signatures?",
        "All U-PoW standard transactions are authorized with NIST FIPS 204 ML-DSA-44 signatures bound to SHA3-384 digests and Bech32m v1 ut21 addresses, providing post-quantum signature security from genesis.",
    ),
    (
        "What is the U-PoW Reward Schedule?",
        "U-PoW uses the smooth-6y-annual step schedule: block rewards start at 1,000 UPOW and step down every 262,980 blocks through 700 (a 30% first reduction), 500, 350, 240, and 160 UPOW, converging to a permanent 100 UPOW block reward at block 1,577,881.",
    ),
    (
        "How do I query U-PoW data or integrate as an AI agent?",
        "Fetch /llms.txt for a concise Markdown index, /llms-full.txt for complete documentation, /openapi.json for the OpenAPI 3.1.0 schema, /.well-known/agent-card.json for the A2A agent card, or request any page with Accept: text/markdown.",
    ),
]


def route_meta(version: str = APP_VERSION) -> dict[str, dict[str, str]]:
    """Build route metadata using the authoritative workspace version."""
    return {
        "/": {
            "h1": "Universal Proof of Work",
            "title": "U-PoW — Universal Proof of Work | Argon2d PoW & Post-Quantum Blockchain",
            "description": "U-PoW (Universal Proof of Work) is a CPU-oriented Argon2d Layer-1 blockchain with post-quantum ML-DSA-44 signatures, zero premine, desktop and Android clients, live explorer, and open AI-ready APIs.",
            "summary": "Public testnet (UPOW-TESTNET-2). Testnet units have no monetary value. Mainnet is not launched.",
        },
        "/explorer": {
            "h1": "Block Explorer",
            "title": "Block Explorer — U-PoW (UPOW-TESTNET-2)",
            "description": "Inspect canonical blocks, UTXO transaction flows, protocol burns, supply, and ut21 Bech32m addresses on the live U-PoW UPOW-TESTNET-2 blockchain explorer.",
            "summary": "Search by block height, 96-hex block or transaction ID, or ut21 Bech32m address.",
        },
        "/explorer/blocks": {
            "h1": "Canonical Blocks",
            "title": "Blocks — Explorer | U-PoW (UPOW-TESTNET-2)",
            "description": "Browse recent canonical blocks, transaction counts, byte utilization, timestamps, and block IDs on UPOW-TESTNET-2.",
            "summary": "Snapshot-pinned canonical block list with UTC and relative timestamps.",
        },
        "/explorer/transactions": {
            "h1": "Recent Transfers",
            "title": "Transactions — Explorer | U-PoW (UPOW-TESTNET-2)",
            "description": "Inspect recent UTXO transfers, fees, explicit protocol burns, and recipient flows on UPOW-TESTNET-2.",
            "summary": "Atomic-precision transaction records with sender, external recipient, return-to-source, fee, and burn fields.",
        },
        "/explorer/addresses": {
            "h1": "Address Rankings",
            "title": "Address Rankings — Balances, Reward Blocks & Transfers | U-PoW",
            "description": "Snapshot-pinned U-PoW address rankings across Balances, Reward Blocks, and Outgoing Transfers with time windows, sorting, and canonical pagination.",
            "summary": "Address concentration does not establish distinct miner identities or ownership.",
        },
        "/explorer/mempool": {
            "h1": "Live Mempool",
            "title": "Live Mempool — Pending Transactions | U-PoW",
            "description": "Monitor pending unconfirmed transactions admitted to the U-PoW UPOW-TESTNET-2 mempool.",
            "summary": "Shows mempool source, snapshot age, completeness, and explicit empty or filtered states.",
        },
        "/explorer/supply": {
            "h1": "Supply & Reward Schedule",
            "title": "Supply & Reward Schedule — U-PoW (UPOW-TESTNET-2)",
            "description": "Inspect total minted, total burned, circulating supply, and the smooth-6y-annual issuance and reward reduction schedule on U-PoW.",
            "summary": "Block rewards step down every 262,980 blocks to a permanent 100 UPOW/block tail reward at block 1,577,881.",
        },
        "/explorer/status": {
            "h1": "Network Status & Archive Storage",
            "title": "Network Status & Archive Storage — U-PoW (UPOW-TESTNET-2)",
            "description": "Live health, observation scope, peer counts, and safe SQLite archive storage telemetry for the U-PoW explorer and node.",
            "summary": "Single-source observations report comparison_unavailable when no independent second source is configured.",
        },
        "/pools": {
            "h1": "Mining pools", "title": "Mining pools | U-PoW",
            "description": "Review pool operators, worker activity, fees and measurement times on UPOW-TESTNET-2.",
            "summary": "Directory membership is optional. Sponsorship never confers verified status.",
        },
        "/explorer/charts": {
            "h1": "Chain Charts",
            "title": "Charts — Block Sizes & Metrics | U-PoW (UPOW-TESTNET-2)",
            "description": "Explore recent block sizes versus the 8 MiB limit and network issuance charts with accessible data tables.",
            "summary": "Every chart pairs visual bars with a keyboard-readable data table.",
        },
        "/addresses": {
            "h1": "Address Rankings",
            "title": "Address Rankings — Balances, Reward Blocks & Transfers | U-PoW",
            "description": "Snapshot-pinned U-PoW address rankings across Balances, Reward Blocks, and Outgoing Transfers with time windows, sorting, and canonical pagination.",
            "summary": "Legacy alias for /explorer/addresses.",
        },
        "/mempool": {
            "h1": "Live Mempool",
            "title": "Live Mempool — Pending Transactions | U-PoW",
            "description": "Monitor pending unconfirmed transactions admitted to the U-PoW UPOW-TESTNET-2 mempool.",
            "summary": "Legacy alias for /explorer/mempool.",
        },
        "/status": {
            "h1": "Network Status & Archive Storage",
            "title": "Network Status & Archive Storage — U-PoW (UPOW-TESTNET-2)",
            "description": "Live health and observation telemetry for the U-PoW explorer, consensus node, mining gateway, and archive storage.",
            "summary": "Legacy alias for /explorer/status.",
        },
        "/mine/": {
            "h1": "Web Miner & Reward Calculator",
            "title": "WebAssembly Solo Miner & Calculator — Mine U-PoW",
            "description": "Estimate solo mining rewards with the calculator and optionally run CPU solo mining on UPOW-TESTNET-2 using Argon2d WebAssembly (128 MiB per worker) with explicit consent.",
            "summary": "Mining never starts automatically. Uses 128 MiB RAM per worker and pauses when tab is hidden by default.",
        },
        "/guide": {
            "h1": "Integration & Operator Guide",
            "title": f"Integration & Operator Guide — U-PoW v{version}",
            "description": f"Complete technical integration guide for U-PoW v{version}: network identity, DAA-03-6H difficulty, smooth-6y-annual reward schedule, CLI wallet, solo mining, and REST APIs.",
            "summary": f"Authoritative guide rendered from repository GUIDE.md for U-PoW v{version}.",
        },
        "/whitepaper": {
            "h1": "U-PoW Technical Whitepaper",
            "title": f"Technical Whitepaper (v{version}) — U-PoW Post-Quantum Proof-of-Work Ledger",
            "description": f"Read the U-PoW v{version} technical whitepaper online or download the printable PDF: cryptography, ML-DSA-44, Argon2d PoW, DAA-03-6H, and smooth-6y-annual reward schedule.",
            "summary": f"Edition v{version} for UPOW-TESTNET-2.",
        },
        "/legal": {
            "h1": "Terms & Privacy",
            "title": "Terms & Privacy — U-PoW Public Testnet",
            "description": "Terms, privacy commitments, and experimental testnet disclosures for U-PoW (UPOW-TESTNET-2).",
            "summary": "Experimental testnet with zero monetary value. Never enter private keys on this website.",
        },
    }


ROUTE_META: dict[str, dict[str, str]] = route_meta(APP_VERSION)


def resolve_meta_for_route(route: str, version: str = APP_VERSION) -> dict[str, str]:
    table = route_meta(version)
    if route in table:
        return table[route]
    if route.startswith("/pools/"):
        return {**table["/pools"], "h1": "Pool details", "title": f"{route[7:]} | U-PoW mining pools"}
    if route.startswith("/explorer/block/"):
        return {
            "h1": "Block Detail",
            "title": "Block Detail — U-PoW Explorer",
            "description": "Inspect canonical block metadata, capacity breakdown, fees, burns, and transactions on UPOW-TESTNET-2.",
            "summary": "Block lookup route on UPOW-TESTNET-2.",
        }
    if route.startswith("/explorer/tx/"):
        return {
            "h1": "Transaction Detail",
            "title": "Transaction Detail — U-PoW Explorer",
            "description": "Inspect UTXO inputs, outputs, external transfers, return to source, fees, and explicit burns on UPOW-TESTNET-2.",
            "summary": "Transaction lookup route on UPOW-TESTNET-2.",
        }
    if route.startswith("/explorer/address/"):
        return {
            "h1": "Address Detail",
            "title": "Address Detail — U-PoW Explorer",
            "description": "Inspect confirmed balance, spendable amount, immature rewards, UTXOs, and activity for a ut21 address on UPOW-TESTNET-2.",
            "summary": "Address lookup route on UPOW-TESTNET-2.",
        }
    return table["/"]


def resolve_origin(headers: Any, default_origin: str = "http://127.0.0.1:48800") -> str:
    """Resolve canonical origin from UPOW_PUBLIC_ORIGIN without trusting arbitrary Host headers."""
    env_origin = os.environ.get("UPOW_PUBLIC_ORIGIN", "").strip().rstrip("/")
    if env_origin.startswith(("https://", "http://")):
        return env_origin
    # Allow loopback Host headers only for local dev/test harnesses.
    host = (headers.get("Host") or "").strip() if headers else ""
    if host and not any(c in host for c in (" ", "/", "\\", "\r", "\n")):
        hostname = host.split(":", 1)[0].lower()
        if hostname in ("127.0.0.1", "localhost"):
            return f"http://{host}"
    return default_origin


def wants_markdown(headers: Any, query: dict[str, list[str]]) -> bool:
    fmt = (query.get("format", [""])[0] or "").strip().lower()
    if fmt in ("md", "markdown"):
        return True
    accept = (headers.get("Accept") or "").lower()
    if "text/markdown" not in accept:
        return False
    if "text/html" not in accept:
        return True
    return accept.find("text/markdown") < accept.find("text/html")


def build_robots_txt(origin: str) -> bytes:
    bots = [
        "*",
        "Googlebot",
        "Bingbot",
        "DuckDuckBot",
        "Applebot",
        "Applebot-Extended",
        "GPTBot",
        "OAI-SearchBot",
        "ChatGPT-User",
        "ClaudeBot",
        "Claude-Web",
        "anthropic-ai",
        "Google-Extended",
        "PerplexityBot",
        "Perplexity-User",
        "Meta-ExternalAgent",
        "Amazonbot",
        "cohere-ai",
    ]
    lines = ["# U-PoW allows search engines and AI/agentic crawlers to index all public documentation and explorer views."]
    for bot in bots:
        lines.extend([f"User-agent: {bot}", "Allow: /", "Disallow: /api/browser-work/", ""])
    lines.extend([
        f"Sitemap: {origin}/sitemap.xml",
        f"# LLM Index: {origin}/llms.txt",
        f"# LLM Full Corpus: {origin}/llms-full.txt",
        f"# OpenAPI 3.1 Schema: {origin}/openapi.json",
        f"# A2A Agent Card: {origin}/.well-known/agent-card.json",
        "",
    ])
    return "\n".join(lines).encode("utf-8")


def build_sitemap_xml(origin: str, lastmod: str | dict[str, str | None] | None = None) -> bytes:
    """Build sitemap.xml using real file mtimes (omitting lastmod for dynamic routes)."""
    paths = [
        ("/", "1.0", "hourly"),
        ("/explorer", "0.9", "hourly"),
        ("/explorer/blocks", "0.8", "hourly"),
        ("/explorer/addresses", "0.8", "hourly"),
        ("/explorer/supply", "0.8", "daily"),
        ("/explorer/status", "0.7", "hourly"),
        ("/pools", "0.7", "daily"),
        ("/explorer/charts", "0.7", "hourly"),
        ("/mine/", "0.8", "weekly"),
        ("/guide", "0.9", "weekly"),
        ("/whitepaper", "0.9", "weekly"),
        ("/whitepaper.pdf", "0.8", "weekly"),
        ("/legal", "0.3", "monthly"),
        ("/llms.txt", "0.8", "daily"),
        ("/llms-full.txt", "0.8", "daily"),
        ("/openapi.json", "0.7", "weekly"),
    ]
    rows = ['<?xml version="1.0" encoding="UTF-8"?>', '<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">']
    for p, prio, freq in paths:
        lm = lastmod.get(p) if isinstance(lastmod, dict) else lastmod
        lm_tag = f"<lastmod>{html.escape(lm)}</lastmod>" if lm else ""
        rows.append(
            f"  <url><loc>{html.escape(origin + p)}</loc>{lm_tag}"
            f"<changefreq>{freq}</changefreq><priority>{prio}</priority></url>"
        )
    rows.append("</urlset>")
    return ("\n".join(rows) + "\n").encode("utf-8")


def build_llms_txt(origin: str, version: str, network: str, tip_height: int | None) -> bytes:
    tip_line = f"- Active Chain Height: {tip_height:,}" if tip_height is not None else "- Active Chain Height: live via `/api/status`"
    text = f"""# U-PoW — Universal Proof of Work

> U-PoW is an open-source, CPU-oriented Layer-1 blockchain combining memory-hard Argon2d proof of work (128 MiB scratchpad per worker) with post-quantum FIPS 204 ML-DSA-44 signatures, SHA3-384 commitments, zero premine, and 120-second target block spacing.

## Key Facts ({network} · v{version})
- Network Name: `{network}` (Public Testnet; testnet units carry zero monetary value; Mainnet is NOT launched)
- Release Version: `v{version}`
- Consensus Algorithm: Argon2d memory-hard PoW (128 MiB/worker) + `DAA-03-6H` retargeting (120s target, 6h half-life)
- Signatures & Addresses: Post-quantum FIPS 204 ML-DSA-44, Bech32m v1 HRP `ut2` (`ut21...`, 89 chars)
- Reward Schedule (`smooth-6y-annual`): 1,000 → 700 (30% first reduction) → 500 → 350 → 240 → 160 → permanent 100 UPOW/block at height 1,577,881 (every 262,980 blocks)
- Supply Model: Zero premine, no fixed maximum (26,298,000 UPOW/target year in permanent era)
{tip_line}
- Source Code & Releases: https://github.com/kmaksuut/upow-testnet/releases/tag/v{version}

## Primary Pages
- [Home]({origin}/): Overview, testnet notice, downloads, docs, and compact network summary
- [Block Explorer]({origin}/explorer): Universal lookup for blocks, transactions, and `ut21...` addresses
- [Canonical Blocks]({origin}/explorer/blocks): Paginated block list with sizes and timestamps
- [Address Rankings]({origin}/explorer/addresses): Snapshot-pinned rankings for Balances, Reward Blocks, and Outgoing Transfers
- [Live Mempool]({origin}/explorer/mempool): Pending transactions admitted to the mempool
- [Supply & Reward Schedule]({origin}/explorer/supply): Exact u128 minted, burned, circulating supply and `smooth-6y-annual` schedule
- [Network Status & Archive Storage]({origin}/explorer/status): Health, scope, peers, and safe storage metrics
- [Chain Charts]({origin}/explorer/charts): Block sizes versus 8 MiB limit with accessible data table
- [Web Miner & Calculator]({origin}/mine/): Reward calculator and opt-in browser CPU solo miner
- [Integration & Operator Guide]({origin}/guide): Architecture, DAA-03-6H math, CLI usage, and APIs
- [Technical Whitepaper (HTML)]({origin}/whitepaper): Full online specification (v{version})
- [Technical Whitepaper (PDF)]({origin}/whitepaper.pdf): Printable monochrome academic PDF (v{version})

## Machine-Readable APIs & Agent Discovery
- [Full LLM Corpus]({origin}/llms-full.txt): Single-fetch Markdown combining overview, guide, and whitepaper
- [OpenAPI 3.1.0 Schema]({origin}/openapi.json): Complete read-only REST API contract
- [A2A Agent Card]({origin}/.well-known/agent-card.json): Agent-to-agent discovery metadata
- [Dashboard JSON API]({origin}/api/dashboard): Tip, supply, 12-interval hashrate, storage, recent blocks & transfers
- [Status JSON API]({origin}/api/status): Health, comparison state, sync stage, peers, short-window hashrate
- [Supply JSON API]({origin}/api/supply): Exact u128 minted, burned, circulating supply
- [Addresses Ranking API]({origin}/api/addresses): `?tab=balances|blocks|transfers&window=24h|7d|30d|all&limit=25`
- [Markdown Negotiation]({origin}/?format=md): Request any core page with `Accept: text/markdown`
"""
    return text.encode("utf-8")


def build_llms_full_txt(
    origin: str,
    version: str,
    network: str,
    tip_height: int | None,
    guide_path: Path,
    whitepaper_path: Path,
) -> bytes:
    parts = [build_llms_txt(origin, version, network, tip_height).decode("utf-8")]
    if guide_path.is_file():
        parts.append("\n\n---\n\n# Full Integration Guide (`GUIDE.md`)\n\n" + guide_path.read_text(encoding="utf-8"))
    if whitepaper_path.is_file():
        parts.append("\n\n---\n\n# Technical Whitepaper\n\n" + whitepaper_path.read_text(encoding="utf-8"))
    return "\n".join(parts).encode("utf-8")


def build_openapi_json(origin: str, version: str, network: str) -> bytes:
    count = {"type": "integer", "minimum": 0, "maximum": 9007199254740991}
    rate = {"type": ["number", "null"], "minimum": 0}
    pool = {
        "type": "object",
        "required": ["name", "slug", "status", "trust", "fee_bps", "badges", "profiles"],
        "description": "Missing metrics are unavailable. Telemetry is operator-reported.",
        "properties": {
            "slug": {"type": "string"}, "name": {"type": "string"},
            "pin": {"type": ["string", "null"], "pattern": "^[0-9a-f]{64}$"},
            "status": {"enum": ["reported", "stale", "unavailable"]},
            "trust": {"enum": ["official", "verified", "unverified"]},
            "badges": {"type": "array", "items": {"enum": ["supporter", "sponsor"]}},
            "profiles": {"type": "array", "items": {"enum": ["Mini", "Standard"]}},
            "method": {"enum": [None, "Direct PPLNS", "PPLNS", "PPS"]},
            "minimum_atomic": {"type": ["string", "null"], "pattern": "^[0-9]+$"},
            "fee_bps": {"type": "integer", "minimum": 0, "maximum": 10000},
            **{name: count for name in ("workers", "miners", "accepted", "candidates",
                                      "window_shares", "observed_at", "record_limit")},
            "window_work": {"type": "string", "pattern": "^[1-9][0-9]{0,19}$"},
            "hashrate": rate, "round_effort_pct": rate,
            "history": {"type": "array", "maxItems": 240, "items": {
                "type": "object", "required": ["at", "hashrate", "workers"],
                "properties": {"at": count, "hashrate": rate, "workers": count}}},
            "session_counts": {"type": "array", "maxItems": 2048,
                "description": "Detail only. Each pair counts accepted and rejected work.",
                "items": {"type": "array", "minItems": 2, "maxItems": 2, "items": count}},
        },
    }
    def pool_response(limit):
        return {"description": "Moderated directory with bounded observations",
                "content": {"application/json": {"schema": {
                    "type": "object",
                    "required": ["schema", "network", "genesis", "as_of", "source", "pools"],
                    "properties": {
                        "schema": {"const": "upow-pools-v1"}, "network": {"const": network},
                        "genesis": {"type": "string"}, "as_of": count,
                        "stale_after_secs": {"const": 60}, "algorithm": {"const": "Argon2d"},
                        "source": {"const": "operator-local-export"},
                        "contact": {"type": ["string", "null"]},
                        "pools": {"type": "array", "minItems": 1, "maxItems": limit,
                                  "items": {"$ref": "#/components/schemas/Pool"}},
                    }}}}}
    spec = {
        "openapi": "3.1.0",
        "components": {"schemas": {"Pool": pool}},
        "info": {
            "title": "U-PoW Explorer Read-Only API",
            "version": version,
            "summary": f"Public read-only blockchain explorer and telemetry API for {network}.",
            "description": (
                "Query live block height, 12-interval estimated network hashrate, u128 supply counters, "
                "3-tab snapshot-pinned address rankings, mempool status, blocks, transactions, safe archive storage metrics, and documentation."
            ),
            "license": {"name": "MIT", "url": "https://github.com/kmaksuut/upow-testnet"},
        },
        "servers": [{"url": origin, "description": f"{network} Public Gateway"}],
        "paths": {
            "/api/dashboard": {"get": {"operationId": "getDashboard", "summary": "Live tip, supply, hashrate, storage allowlist, recent blocks & transfers", "responses": {"200": {"description": "Dashboard JSON"}}}},
            "/api/pools": {"get": {"operationId": "listPools", "responses": {"200": pool_response(128), "503": {"description": "Directory unavailable"}}}},
            "/api/pools/{slug}": {"get": {"operationId": "poolDetail", "parameters": [{"name": "slug", "in": "path", "required": True, "schema": {"type": "string"}}], "responses": {"200": pool_response(1), "503": {"description": "Directory unavailable"}, "404": {"description": "Unknown pool"}}}},
            "/api/status": {"get": {"operationId": "getStatus", "summary": "Component health, comparison state, sync stage, peers, short-window hashrate", "responses": {"200": {"description": "Status JSON"}}}},
            "/api/supply": {"get": {"operationId": "getSupply", "summary": "Exact u128 minted, burned, and circulating supply", "responses": {"200": {"description": "Supply JSON"}}}},
            "/api/charts": {"get": {"operationId": "getCharts", "summary": "Recent block sizes, utilization, difficulty, and payout distribution", "responses": {"200": {"description": "Charts JSON"}}}},
            "/api/blocks": {
                "get": {
                    "operationId": "listBlocks",
                    "summary": "Paginated canonical blocks (legacy array by default; paged envelope with paged=1)",
                    "parameters": [
                        {"name": "before", "in": "query", "schema": {"type": "integer"}},
                        {"name": "paged", "in": "query", "schema": {"type": "integer", "enum": [0, 1]}},
                        {"name": "at_height", "in": "query", "schema": {"type": "integer", "minimum": 0}},
                        {"name": "offset", "in": "query", "schema": {"type": "integer", "minimum": 0}},
                        {"name": "limit", "in": "query", "schema": {"type": "integer", "minimum": 1, "maximum": 100}},
                    ],
                    "responses": {"200": {"description": "Array of block summaries or paged block envelope"}},
                }
            },
            "/api/transactions": {
                "get": {
                    "operationId": "listTransactions",
                    "summary": "Paginated canonical transactions pinned to a snapshot height",
                    "parameters": [
                        {"name": "kind", "in": "query", "schema": {"type": "string", "enum": ["all", "transfer", "burn", "reward"]}},
                        {"name": "at_height", "in": "query", "schema": {"type": "integer", "minimum": 0}},
                        {"name": "offset", "in": "query", "schema": {"type": "integer", "minimum": 0}},
                        {"name": "limit", "in": "query", "schema": {"type": "integer", "minimum": 1, "maximum": 100}},
                    ],
                    "responses": {"200": {"description": "Paginated transaction list"}},
                }
            },
            "/api/search": {
                "get": {
                    "operationId": "searchChain",
                    "summary": "Look up a block height, 96-hex block/tx ID, or ut21 Bech32m address",
                    "parameters": [{"name": "q", "in": "query", "required": True, "schema": {"type": "string"}}],
                    "responses": {"200": {"description": "Block, transaction, or address detail"}, "404": {"description": "Not found"}},
                }
            },
            "/api/addresses": {
                "get": {
                    "operationId": "getAddressRankings",
                    "summary": "Snapshot-pinned 3-tab address rankings",
                    "parameters": [
                        {"name": "tab", "in": "query", "schema": {"type": "string", "enum": ["balances", "blocks", "transfers"]}},
                        {"name": "window", "in": "query", "schema": {"type": "string", "enum": ["24h", "7d", "30d", "all"]}},
                        {"name": "sort", "in": "query", "schema": {"type": "string"}},
                        {"name": "dir", "in": "query", "schema": {"type": "string", "enum": ["asc", "desc"]}},
                        {"name": "q", "in": "query", "schema": {"type": "string"}},
                        {"name": "offset", "in": "query", "schema": {"type": "integer"}},
                        {"name": "limit", "in": "query", "schema": {"type": "integer", "maximum": 100}},
                    ],
                    "responses": {"200": {"description": "Ranked address page"}},
                }
            },
            "/api/mempool": {"get": {"operationId": "getMempool", "summary": "Pending mempool transactions", "responses": {"200": {"description": "Mempool page"}}}},
            "/api/docs/guide": {"get": {"operationId": "getGuideMarkdown", "summary": "Authoritative GUIDE.md in JSON", "responses": {"200": {"description": "Guide Markdown payload"}}}},
            "/api/docs/whitepaper": {"get": {"operationId": "getWhitepaperMarkdown", "summary": "Authoritative whitepaper Markdown in JSON", "responses": {"200": {"description": "Whitepaper Markdown payload"}}}},
        },
    }
    return (json.dumps(spec, indent=2) + "\n").encode("utf-8")


def build_ard_json(origin: str, version: str, network: str) -> bytes:
    """Build an ARD v0.91 manifest (served identically at /.well-known/ard.json and /.well-known/ai-catalog.json)."""
    raw_host = (urlsplit(origin).hostname or "upow.local").lower()
    publisher = re.sub(r"[^a-z0-9.-]", "-", raw_host).strip(".-") or "upow.local"
    doc = {
        "specVersion": "0.9",
        "host": {
            "displayName": "U-PoW (Universal Proof of Work)",
            "identifier": f"urn:air:{publisher}:upow-explorer",
            "documentationUrl": f"{origin}/guide",
            "logoUrl": f"{origin}/icon-512.png",
        },
        "entries": [
            {
                "identifier": f"urn:air:{publisher}:upow-explorer:agent-card",
                "displayName": "U-PoW Explorer A2A Agent Card",
                "type": "application/a2a-agent-card+json",
                "url": f"{origin}/.well-known/agent-card.json",
                "version": version,
                "description": (
                    f"Read-only discovery card for the U-PoW ({network}) blockchain explorer, "
                    "status telemetry, supply schedule, and documentation."
                ),
                "capabilities": [
                    "network_status",
                    "chain_search",
                    "address_rankings",
                    "supply_schedule",
                    "protocol_docs",
                ],
                "tags": ["blockchain", "argon2d", "post-quantum", "explorer", "read-only"],
                "representativeQueries": [
                    "What is the current U-PoW testnet block height and network status?",
                    "Search a U-PoW block, transaction ID, or ut21 address",
                    "Check the U-PoW circulating supply and smooth-6y-annual reward schedule",
                ],
            },
            {
                "identifier": f"urn:air:{publisher}:upow-explorer:openapi",
                "displayName": "U-PoW Explorer Read-Only OpenAPI 3.1 Schema",
                "type": "application/openapi+json",
                "url": f"{origin}/openapi.json",
                "version": version,
                "description": (
                    f"OpenAPI 3.1.0 contract for public read-only U-PoW ({network}) REST endpoints "
                    "covering blocks, transactions, address rankings, mempool, supply, and docs."
                ),
                "capabilities": [
                    "listBlocks",
                    "listTransactions",
                    "searchChain",
                    "getAddressRankings",
                    "getSupply",
                    "getStatus",
                ],
                "tags": ["openapi", "rest-api", "blockchain", "explorer", "read-only"],
                "representativeQueries": [
                    "List the read-only U-PoW Explorer REST API endpoints",
                    "How do I paginate canonical U-PoW blocks and transactions?",
                    "Query snapshot-pinned U-PoW address rankings via API",
                ],
            },
        ],
    }
    return (json.dumps(doc, indent=2) + "\n").encode("utf-8")


def build_agent_card_json(origin: str, version: str, network: str) -> bytes:
    card = {
        "name": "U-PoW Explorer & Documentation Agent",
        "description": f"Read-only discovery endpoint for U-PoW (Universal Proof of Work, {network}, v{version}): CPU Argon2d PoW, post-quantum ML-DSA-44 signatures, live chain data, and docs.",
        "url": origin,
        "version": version,
        "documentationUrl": f"{origin}/guide",
        "capabilities": {"streaming": True, "pushNotifications": False, "stateTransitionHistory": False},
        "defaultInputModes": ["text/plain", "application/json"],
        "defaultOutputModes": ["application/json", "text/markdown"],
        "resources": {
            "llms_txt": f"{origin}/llms.txt",
            "llms_full_txt": f"{origin}/llms-full.txt",
            "openapi": f"{origin}/openapi.json",
            "sitemap": f"{origin}/sitemap.xml",
            "whitepaper_pdf": f"{origin}/whitepaper.pdf",
        },
        "skills": [
            {"id": "network_status", "name": "Query U-PoW network status", "description": "Fetch live height, peers, comparison state, sync stage, and 12-interval estimated hashrate via GET /api/status or /api/dashboard."},
            {"id": "chain_search", "name": "Search blocks, transactions, and addresses", "description": "Inspect blocks, txids, and ut21 addresses via GET /api/search?q=<query>."},
            {"id": "address_rankings", "name": "Get address rankings", "description": "Query snapshot-pinned balances, blocks mined, and outgoing transfers via GET /api/addresses."},
            {"id": "supply_schedule", "name": "Get supply and reward schedule", "description": "Fetch exact u128 minted, burned, circulating supply and smooth-6y-annual schedule via GET /api/supply."},
            {"id": "protocol_docs", "name": "Read protocol documentation", "description": "Retrieve full guide and whitepaper Markdown from /llms-full.txt or /api/docs/*."},
        ],
    }
    return (json.dumps(card, indent=2) + "\n").encode("utf-8")


def build_ai_plugin_json(origin: str, version: str) -> bytes:
    doc = {
        "schema_version": "v1",
        "name_for_human": "U-PoW Explorer",
        "name_for_model": "upow_explorer",
        "description_for_human": "Explore U-PoW (Universal Proof of Work) blocks, Argon2d PoW metrics, post-quantum ML-DSA-44 transactions, and docs.",
        "description_for_model": "Read-only API for U-PoW (Universal Proof of Work), a CPU-oriented Argon2d proof-of-work Layer-1 blockchain with post-quantum ML-DSA-44 signatures, DAA-03-6H difficulty, smooth-6y-annual reward schedule, and zero premine.",
        "auth": {"type": "none"},
        "api": {"type": "openapi", "url": f"{origin}/openapi.json"},
        "logo_url": f"{origin}/icon-192.png",
        "contact_email": "security@upow.local",
        "legal_info_url": f"{origin}/legal",
        "version": version,
    }
    return (json.dumps(doc, indent=2) + "\n").encode("utf-8")


def build_route_markdown(
    route: str,
    origin: str,
    version: str,
    network: str,
    tip_height: int | None,
    guide_path: Path,
    whitepaper_path: Path,
) -> bytes:
    if route == "/guide" and guide_path.is_file():
        return guide_path.read_text(encoding="utf-8").encode("utf-8")
    if route == "/whitepaper" and whitepaper_path.is_file():
        return whitepaper_path.read_text(encoding="utf-8").encode("utf-8")
    return build_llms_txt(origin, version, network, tip_height)


def build_json_ld(origin: str, route: str, version: str, network: str) -> dict[str, Any]:
    meta = resolve_meta_for_route(route, version)
    graph: list[dict[str, Any]] = [
        {
            "@type": "Organization",
            "@id": f"{origin}/#organization",
            "name": "U-PoW (Universal Proof of Work)",
            "url": origin,
            "logo": f"{origin}/icon-512.png",
            "sameAs": ["https://github.com/kmaksuut/upow-testnet"],
        },
        {
            "@type": "WebSite",
            "@id": f"{origin}/#website",
            "url": origin,
            "name": "U-PoW — Universal Proof of Work",
            "description": meta["description"],
            "inLanguage": "en",
            "publisher": {"@id": f"{origin}/#organization"},
            "potentialAction": {
                "@type": "SearchAction",
                "target": f"{origin}/explorer?q={{search_term_string}}",
                "query-input": "required name=search_term_string",
            },
        },
        {
            "@type": "SoftwareApplication",
            "name": "U-PoW Desktop & Node Suite",
            "applicationCategory": "FinanceApplication",
            "operatingSystem": "Windows, Linux, Android, Web",
            "softwareVersion": version,
            "url": f"https://github.com/kmaksuut/upow-testnet/releases/tag/v{version}",
            "offers": {"@type": "Offer", "price": "0", "priceCurrency": "USD"},
            "description": "Open-source Argon2d CPU proof-of-work blockchain client with post-quantum ML-DSA-44 wallet, explorer, and solo miner.",
        },
    ]
    if route == "/":
        graph.append({
            "@type": "FAQPage",
            "mainEntity": [
                {
                    "@type": "Question",
                    "name": q,
                    "acceptedAnswer": {"@type": "Answer", "text": a},
                }
                for q, a in FAQ_ITEMS
            ],
        })
    if route in ("/guide", "/whitepaper"):
        graph.append({
            "@type": "TechArticle",
            "headline": meta["title"],
            "description": meta["description"],
            "version": version,
            "inLanguage": "en",
            "url": f"{origin}{route}",
            "author": {"@id": f"{origin}/#organization"},
            "publisher": {"@id": f"{origin}/#organization"},
        })
    if route != "/":
        graph.append({
            "@type": "BreadcrumbList",
            "itemListElement": [
                {"@type": "ListItem", "position": 1, "name": "Home", "item": f"{origin}/"},
                {"@type": "ListItem", "position": 2, "name": meta["h1"], "item": f"{origin}{route}"},
            ],
        })
    return {"@context": "https://schema.org", "@graph": graph}


def _strip_inherited_head_tags(base_html: str) -> str:
    """Remove duplicate title/meta/link tags inherited from ui/index.html before injecting route tags."""
    patterns = [
        r"<title\b[^>]*>.*?</title>",
        r"<meta\b[^>]*\bname\s*=\s*['\"]description['\"][^>]*>",
        r"<meta\b[^>]*\bname\s*=\s*['\"]theme-color['\"][^>]*>",
        r"<meta\b[^>]*\bname\s*=\s*['\"]color-scheme['\"][^>]*>",
        r"<link\b[^>]*\brel\s*=\s*['\"]canonical['\"][^>]*>",
        r"<link\b[^>]*\brel\s*=\s*['\"]icon['\"][^>]*>",
        r"<link\b[^>]*\brel\s*=\s*['\"]apple-touch-icon['\"][^>]*>",
        r"<link\b[^>]*\brel\s*=\s*['\"]manifest['\"][^>]*>",
    ]
    out = base_html
    for pat in patterns:
        out = re.sub(pat, "", out, flags=re.DOTALL | re.IGNORECASE)
    return out


def render_ssr_html(
    base_html: str,
    route: str,
    origin: str,
    version: str,
    network: str,
    tip_height: int | None,
) -> bytes:
    meta = resolve_meta_for_route(route, version)
    canonical = origin + route
    title = html.escape(meta["title"])
    desc = html.escape(meta["description"])
    h1_text = html.escape(meta["h1"])
    summary_text = html.escape(meta.get("summary", ""))
    og_img = html.escape(f"{origin}/og-image.png")
    ld_json = json.dumps(build_json_ld(origin, route, version, network), ensure_ascii=False).replace("</", "<\\/")

    head_tags = f"""
    <title>{title}</title>
    <meta name="description" content="{desc}" />
    <meta name="keywords" content="U-PoW, Universal Proof of Work, Argon2d, CPU mining, post-quantum blockchain, ML-DSA-44, SHA3-384, blockchain explorer, open source" />
    <meta name="robots" content="index, follow, max-image-preview:large, max-snippet:-1, max-video-preview:-1" />
    <meta name="author" content="U-PoW Protocol Maintainers" />
    <meta name="theme-color" content="#0e1013" />
    <meta name="color-scheme" content="dark" />
    <link rel="canonical" href="{html.escape(canonical)}" />
    <link rel="icon" type="image/svg+xml" href="/favicon.svg" />
    <link rel="icon" type="image/x-icon" href="/favicon.ico" />
    <link rel="apple-touch-icon" href="/apple-touch-icon.png" />
    <link rel="manifest" href="/manifest.webmanifest" />
    <link rel="alternate" type="text/markdown" href="{html.escape(origin)}/llms.txt" title="LLM Summary" />
    <link rel="describedby" type="application/openapi+json" href="{html.escape(origin)}/openapi.json" title="OpenAPI 3.1 Schema" />
    <link rel="ard" type="application/ai-catalog+json" href="{html.escape(origin)}/.well-known/ard.json" title="Agentic Resource Discovery" />
    <link rel="ai-catalog" type="application/ai-catalog+json" href="{html.escape(origin)}/.well-known/ai-catalog.json" title="AI Catalog" />
    <meta property="og:type" content="website" />
    <meta property="og:site_name" content="U-PoW — Universal Proof of Work" />
    <meta property="og:title" content="{title}" />
    <meta property="og:description" content="{desc}" />
    <meta property="og:url" content="{html.escape(canonical)}" />
    <meta property="og:image" content="{og_img}" />
    <meta property="og:image:width" content="1200" />
    <meta property="og:image:height" content="630" />
    <meta property="og:image:alt" content="U-PoW — Universal Proof of Work, Argon2d CPU PoW, Post-Quantum ML-DSA-44" />
    <meta property="og:locale" content="en_US" />
    <meta name="twitter:card" content="summary_large_image" />
    <meta name="twitter:title" content="{title}" />
    <meta name="twitter:description" content="{desc}" />
    <meta name="twitter:image" content="{og_img}" />
    <script type="application/ld+json">{ld_json}</script>
"""
    out = _strip_inherited_head_tags(base_html)
    out = out.replace("</head>", head_tags + "  </head>", 1)

    height_str = f"{tip_height:,}" if tip_height is not None else "Loading"
    extra_block = f'<p style="color:#a8afba;font-size:13px;margin:10px 0 0">{summary_text}</p>' if summary_text else ""
    ssr_shell = f"""<div class="shell" data-ssr="true" style="max-width:1360px;margin:0 auto;padding:0 24px 64px;min-height:100vh;display:flex;flex-direction:column;color:#f2f1ed;font-family:Inter,'Segoe UI',system-ui,-apple-system,sans-serif">
  <header class="topbar" style="display:flex;align-items:center;justify-content:space-between;gap:12px;padding:12px 0;min-height:58px;border-bottom:1px solid #1e222a">
    <a href="/" style="color:#f2f1ed;text-decoration:none;font-weight:700;font-size:17px">U-PoW</a>
    <nav aria-label="Primary navigation" style="display:flex;gap:12px;flex-wrap:wrap;font-size:13px">
      <a href="/" style="color:{'#ffb38b' if route == '/' else '#a8afba'};text-decoration:none">Home</a>
      <a href="/explorer" style="color:{'#ffb38b' if route.startswith('/explorer') else '#a8afba'};text-decoration:none">Explorer</a>
      <a href="/mine/" style="color:{'#ffb38b' if route == '/mine/' else '#a8afba'};text-decoration:none">Mine</a>
      <a href="/pools" style="color:{'#ffb38b' if route.startswith('/pools') else '#a8afba'};text-decoration:none">Pools</a>
      <a href="/guide" style="color:{'#ffb38b' if route == '/guide' else '#a8afba'};text-decoration:none">Guide</a>
      <a href="/whitepaper" style="color:{'#ffb38b' if route == '/whitepaper' else '#a8afba'};text-decoration:none">Whitepaper</a>
    </nav>
  </header>
  <main id="main-content" style="flex:1 0 auto;min-height:100vh;padding:24px 0">
    <p style="font-size:12px;color:#ffb38b;font-weight:600;margin:0 0 8px">Testnet · {html.escape(network)} · v{html.escape(version)}</p>
    <h1 style="font-size:clamp(32px,4.6vw,54px);line-height:1.06;margin:12px 0 12px;letter-spacing:-0.03em">{h1_text}</h1>
    <p style="color:#a8afba;max-width:680px;font-size:15px;line-height:1.55;margin:0 0 16px">{desc}</p>
    <p style="color:#f2f1ed;font-size:14px;margin:0">Block Height: <strong>{height_str}</strong> · Argon2d CPU PoW (128 MiB) · Post-Quantum ML-DSA-44 · Zero Premine</p>
    {extra_block}
  </main>
</div>"""
    out = out.replace('<div id="root"></div>', f'<div id="root">{ssr_shell}</div>', 1)
    return out.encode("utf-8")
