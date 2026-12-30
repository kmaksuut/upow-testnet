"""SEO, structured data (JSON-LD), and Agentic Browsing / AI discovery generators for U-PoW."""

from __future__ import annotations

import html
import json
from pathlib import Path
from typing import Any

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
        "What is the U-PoW Halving Schedule?",
        "U-PoW uses the smooth-6y-annual step schedule: block rewards start at 1,000 UPOW and step down every 262,980 blocks through 700 (a 30% first reduction), 500, 350, 240, and 160 UPOW, converging to a permanent 100 UPOW block reward at block 1,577,881.",
    ),
    (
        "How do I query U-PoW data or integrate as an AI agent?",
        "Fetch /llms.txt for a concise Markdown index, /llms-full.txt for complete documentation, /openapi.json for the OpenAPI 3.1.0 schema, /.well-known/agent-card.json for the A2A agent card, or request any page with Accept: text/markdown.",
    ),
]

ROUTE_META: dict[str, dict[str, str]] = {
    "/": {
        "title": "U-PoW — Universal Proof of Work | Argon2d PoW & Post-Quantum Blockchain",
        "description": "U-PoW (Universal Proof of Work) is a CPU-oriented Argon2d Layer-1 blockchain with post-quantum ML-DSA-44 signatures, zero premine, live explorer, WebAssembly miner, Desktop wallet, and open AI-ready APIs.",
    },
    "/explorer": {
        "title": "Block Explorer — U-PoW (UPOW-TESTNET-2)",
        "description": "Inspect canonical blocks, transactions, protocol burns, and ut21 Bech32m addresses on the live U-PoW UPOW-TESTNET-2 blockchain explorer.",
    },
    "/addresses": {
        "title": "Address Rankings — Balances, Blocks Mined & Transfers | U-PoW",
        "description": "Snapshot-pinned U-PoW address rankings across Balances, Blocks Mined, and Outgoing Transfers with time windows, sorting, and canonical pagination.",
    },
    "/mempool": {
        "title": "Live Mempool — Pending Transactions | U-PoW",
        "description": "Monitor pending unconfirmed transactions admitted to the U-PoW UPOW-TESTNET-2 mempool in real time.",
    },
    "/mine/": {
        "title": "WebAssembly Solo Miner — Mine U-PoW in Your Browser",
        "description": "Start CPU solo mining on UPOW-TESTNET-2 directly from your browser using Argon2d WebAssembly (128 MiB per worker) with explicit consent and CPU duty controls.",
    },
    "/guide": {
        "title": "Integration & Operator Guide — U-PoW v1.0.5",
        "description": "Complete technical integration guide for U-PoW: network identity, DAA-03-6H difficulty, smooth-6y-annual halving schedule, CLI wallet, solo mining, and REST APIs.",
    },
    "/whitepaper": {
        "title": "Technical Whitepaper — U-PoW Post-Quantum Proof-of-Work Ledger",
        "description": "Read the full U-PoW technical whitepaper online or download the monochrome PDF: cryptography, ML-DSA-44, Argon2d PoW, DAA-03-6H, and smooth-6y-annual halving schedule.",
    },
    "/status": {
        "title": "Network Status & Telemetry — U-PoW (UPOW-TESTNET-2)",
        "description": "Live health and observation telemetry for the U-PoW explorer, consensus node, mining gateway, and 12-interval estimated network hashrate.",
    },
    "/legal": {
        "title": "Terms & Privacy — U-PoW Public Testnet",
        "description": "Terms, privacy commitments, and experimental testnet disclosures for U-PoW (UPOW-TESTNET-2).",
    },
}


def resolve_origin(headers: Any, default_origin: str = "https://193.35.154.178") -> str:
    import os

    env_origin = os.environ.get("UPOW_PUBLIC_ORIGIN", "").strip().rstrip("/")
    if env_origin.startswith(("https://", "http://")):
        return env_origin
    host = (headers.get("Host") or "").strip()
    if host and not any(c in host for c in (" ", "/", "\\", "\r", "\n")):
        proto = (headers.get("X-Forwarded-Proto") or "https").split(",")[0].strip().lower()
        if proto not in ("http", "https"):
            proto = "https"
        if host.startswith(("127.0.0.1", "localhost")):
            proto = "http"
        return f"{proto}://{host}"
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
    # Prefer markdown if it appears before html or with higher q value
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


def build_sitemap_xml(origin: str, lastmod: str) -> bytes:
    paths = [
        ("/", "1.0", "hourly"),
        ("/explorer", "0.9", "hourly"),
        ("/addresses", "0.8", "hourly"),
        ("/mempool", "0.6", "always"),
        ("/mine/", "0.8", "weekly"),
        ("/guide", "0.9", "weekly"),
        ("/whitepaper", "0.9", "weekly"),
        ("/whitepaper.pdf", "0.8", "weekly"),
        ("/status", "0.7", "hourly"),
        ("/legal", "0.3", "monthly"),
        ("/llms.txt", "0.8", "daily"),
        ("/llms-full.txt", "0.8", "daily"),
        ("/openapi.json", "0.7", "weekly"),
    ]
    rows = ['<?xml version="1.0" encoding="UTF-8"?>', '<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">']
    for p, prio, freq in paths:
        rows.append(
            f"  <url><loc>{html.escape(origin + p)}</loc><lastmod>{lastmod}</lastmod>"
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
- Halving Schedule (`smooth-6y-annual`): 1,000 → 700 (30% first reduction) → 500 → 350 → 240 → 160 → permanent 100 UPOW/block at height 1,577,881 (every 262,980 blocks)
- Supply Model: Zero premine, uncapped permanent block reward (26,298,000 UPOW/target year in permanent era)
{tip_line}
- Source Code & Releases: https://github.com/kmaksuut/upow-testnet/releases/tag/v{version}

## Primary Pages
- [Home & Mining Calculator]({origin}/): Live network snapshot, 12-interval estimated hashrate, Mining Calculator, Block Size Chart, and Halving Schedule
- [Block Explorer]({origin}/explorer): Search blocks, transactions, protocol burns, and `ut21...` addresses
- [Address Rankings]({origin}/addresses): Snapshot-pinned rankings for Balances, Blocks Mined, and Outgoing Transfers
- [Live Mempool]({origin}/mempool): Pending transactions admitted to the mempool
- [WebAssembly Solo Miner]({origin}/mine/): Browser-based CPU solo mining (explicit user consent required)
- [Integration & Operator Guide]({origin}/guide): Architecture, DAA-03-6H math, CLI usage, and APIs
- [Technical Whitepaper (HTML)]({origin}/whitepaper): Full online specification
- [Technical Whitepaper (PDF)]({origin}/whitepaper.pdf): Printable monochrome academic PDF
- [Network Status]({origin}/status): Component health and telemetry

## Machine-Readable APIs & Agent Discovery
- [Full LLM Corpus]({origin}/llms-full.txt): Single-fetch Markdown combining overview, guide, and whitepaper
- [OpenAPI 3.1.0 Schema]({origin}/openapi.json): Complete read-only REST API contract
- [A2A Agent Card]({origin}/.well-known/agent-card.json): Agent-to-agent discovery metadata
- [Dashboard JSON API]({origin}/api/dashboard): Tip, supply, 12-interval hashrate, recent blocks & transfers
- [Status JSON API]({origin}/api/status): Health and sync status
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
    spec = {
        "openapi": "3.1.0",
        "info": {
            "title": "U-PoW Explorer Read-Only API",
            "version": version,
            "summary": f"Public read-only blockchain explorer and telemetry API for {network}.",
            "description": (
                "Query live block height, 12-interval estimated network hashrate, u128 supply counters, "
                "3-tab snapshot-pinned address rankings, mempool status, blocks, transactions, and documentation."
            ),
            "license": {"name": "Apache-2.0 OR MIT", "url": "https://github.com/kmaksuut/upow-testnet"},
        },
        "servers": [{"url": origin, "description": f"{network} Public Gateway"}],
        "paths": {
            "/api/dashboard": {"get": {"operationId": "getDashboard", "summary": "Live tip, supply, hashrate, recent blocks & transfers", "responses": {"200": {"description": "Dashboard JSON"}}}},
            "/api/status": {"get": {"operationId": "getStatus", "summary": "Component health, sync stage, peers, short-window hashrate", "responses": {"200": {"description": "Status JSON"}}}},
            "/api/supply": {"get": {"operationId": "getSupply", "summary": "Exact u128 minted, burned, and circulating supply", "responses": {"200": {"description": "Supply JSON"}}}},
            "/api/blocks": {
                "get": {
                    "operationId": "listBlocks",
                    "summary": "Paginated recent canonical blocks",
                    "parameters": [{"name": "before", "in": "query", "schema": {"type": "integer"}}],
                    "responses": {"200": {"description": "Array of block summaries"}},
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
            {"id": "network_status", "name": "Query U-PoW network status", "description": "Fetch live height, peers, sync stage, and 12-interval estimated hashrate via GET /api/status or /api/dashboard."},
            {"id": "chain_search", "name": "Search blocks, transactions, and addresses", "description": "Inspect blocks, txids, and ut21 addresses via GET /api/search?q=<query>."},
            {"id": "address_rankings", "name": "Get address rankings", "description": "Query snapshot-pinned balances, blocks mined, and outgoing transfers via GET /api/addresses."},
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
        "description_for_model": "Read-only API for U-PoW (Universal Proof of Work), a CPU-oriented Argon2d proof-of-work Layer-1 blockchain with post-quantum ML-DSA-44 signatures, DAA-03-6H difficulty, smooth-6y-annual halving, and zero premine.",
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
    meta = ROUTE_META.get(route, ROUTE_META["/"])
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
                {"@type": "ListItem", "position": 2, "name": meta["title"].split(" — ")[0], "item": f"{origin}{route}"},
            ],
        })
    return {"@context": "https://schema.org", "@graph": graph}


def render_ssr_html(
    base_html: str,
    route: str,
    origin: str,
    version: str,
    network: str,
    tip_height: int | None,
) -> bytes:
    meta = ROUTE_META.get(route, ROUTE_META["/"])
    canonical = origin + route
    title = html.escape(meta["title"])
    desc = html.escape(meta["description"])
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
    # Strip existing <title> inside base_html before injecting route-specific <head>
    import re

    out = re.sub(r"<title>.*?</title>", "", base_html, count=1, flags=re.DOTALL | re.IGNORECASE)
    out = out.replace("</head>", head_tags + "  </head>", 1)

    height_str = f"{tip_height:,}" if tip_height is not None else "Loading"
    # Inject lightweight semantic SSR fallback inside #root for instant FCP/LCP & zero-JS AI crawlers
    ssr_shell = f"""<div class="shell" data-ssr="true" style="max-width:1360px;margin:0 auto;padding:14px 24px 48px;color:#f2f1ed;font-family:Inter,'Segoe UI',system-ui,-apple-system,sans-serif">
  <header style="display:flex;align-items:center;justify-content:space-between;gap:12px;padding:12px 0;border-bottom:1px solid #1e222a">
    <a href="/" style="color:#f2f1ed;text-decoration:none;font-weight:700;font-size:17px">U-PoW</a>
    <nav aria-label="Primary navigation" style="display:flex;gap:12px;flex-wrap:wrap;font-size:13px">
      <a href="/" style="color:#ffb38b;text-decoration:none">Home</a>
      <a href="/explorer" style="color:#a8afba;text-decoration:none">Explorer</a>
      <a href="/addresses" style="color:#a8afba;text-decoration:none">Addresses</a>
      <a href="/mempool" style="color:#a8afba;text-decoration:none">Mempool</a>
      <a href="/mine/" style="color:#a8afba;text-decoration:none">Mine</a>
      <a href="/guide" style="color:#a8afba;text-decoration:none">Guide</a>
      <a href="/whitepaper" style="color:#a8afba;text-decoration:none">Whitepaper</a>
      <a href="/status" style="color:#a8afba;text-decoration:none">Network Status</a>
    </nav>
  </header>
  <main style="padding:36px 0">
    <p style="font-size:12px;color:#ffb38b;font-weight:600;margin:0 0 8px">Testnet · {html.escape(network)} · v{html.escape(version)}</p>
    <h1 style="font-size:clamp(32px,4.6vw,52px);line-height:1.08;margin:0 0 12px;letter-spacing:-0.03em">Universal Proof of Work</h1>
    <p style="color:#a8afba;max-width:640px;font-size:15px;line-height:1.55;margin:0 0 18px">{desc}</p>
    <p style="color:#f2f1ed;font-size:14px;margin:0">Block Height: <strong>{height_str}</strong> · Argon2d CPU PoW (128 MiB) · Post-Quantum ML-DSA-44 · Zero Premine</p>
  </main>
</div>"""
    out = out.replace('<div id="root"></div>', f'<div id="root">{ssr_shell}</div>', 1)
    return out.encode("utf-8")
