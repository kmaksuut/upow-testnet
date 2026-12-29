#!/usr/bin/env python3
"""Deterministic monochrome academic PDF generator for U-PoW Whitepaper v1.0.4.

Uses ReportLab with pure black ink (#000000) on white paper (#FFFFFF),
Times-Roman serif typography, numbered sections, vector black-line diagrams,
and selectable text. Zero colors, gradients, shadows, or decorative badges.

Usage:
    python docs/whitepaper/build_whitepaper.py
"""
from __future__ import annotations

from pathlib import Path
from reportlab.lib import colors
from reportlab.lib.enums import TA_CENTER, TA_JUSTIFY, TA_LEFT
from reportlab.lib.pagesizes import A4
from reportlab.lib.styles import ParagraphStyle
from reportlab.lib.units import mm
from reportlab.pdfgen import canvas
from reportlab.platypus import (
    HRFlowable,
    PageBreak,
    Paragraph,
    SimpleDocTemplate,
    Spacer,
    Table,
    TableStyle,
)
from reportlab.graphics.shapes import Drawing, Line, Polygon, Rect, String


OUT_PDF = Path(__file__).resolve().parent / "upow-whitepaper-1.0.4.pdf"
BLACK = colors.black
WHITE = colors.white


def _footer(c: canvas.Canvas, doc: SimpleDocTemplate) -> None:
    c.saveState()
    c.setStrokeColor(BLACK)
    c.setLineWidth(0.4)
    w, _ = A4
    c.line(22 * mm, 16 * mm, w - 22 * mm, 16 * mm)
    c.setFont("Times-Roman", 8.5)
    c.setFillColor(BLACK)
    c.drawString(22 * mm, 11.5 * mm, "U-PoW Technical Specification — Edition 1.0.4 (UPOW-TESTNET-2)")
    c.drawRightString(w - 22 * mm, 11.5 * mm, f"Page {doc.page}")
    c.restoreState()


def _arch_diagram() -> Drawing:
    """Monochrome black-line vector diagram of the U-PoW 1.0.4 architecture."""
    d = Drawing(470, 128)
    boxes = [
        (8, 72, 102, 42, "Wallet / UI Clients", "Desktop · Web · Android"),
        (140, 72, 105, 42, "Gateway Router", "Lease Cap · Retry-After"),
        (276, 72, 92, 42, "Explorer API", "Canonical Metrics"),
        (392, 72, 70, 42, "Archive", "Full Blocks"),
        (140, 10, 105, 42, "Consensus Node", "UPT2 · DAA-03-6H"),
        (276, 10, 186, 42, "Storage & Crypto Layer", "SHA3-384 · ML-DSA-44 · SQLite"),
    ]
    for x, y, w, h, title, sub in boxes:
        d.add(Rect(x, y, w, h, strokeColor=BLACK, fillColor=WHITE, strokeWidth=0.85))
        d.add(String(x + w / 2, y + 25, title, textAnchor="middle", fontName="Times-Bold", fontSize=8, fillColor=BLACK))
        d.add(String(x + w / 2, y + 12, sub, textAnchor="middle", fontName="Times-Roman", fontSize=6.8, fillColor=BLACK))

    arrows = [
        ((110, 93), (140, 93)),
        ((245, 93), (276, 93)),
        ((368, 93), (392, 93)),
        ((192, 72), (192, 52)),
        ((245, 31), (276, 31)),
        ((322, 72), (322, 52)),
    ]
    for (x1, y1), (x2, y2) in arrows:
        d.add(Line(x1, y1, x2, y2, strokeColor=BLACK, strokeWidth=0.8))
        # small triangular arrowhead
        if x2 > x1:
            d.add(Polygon([x2, y2, x2 - 4, y2 + 2.2, x2 - 4, y2 - 2.2], fillColor=BLACK, strokeColor=BLACK))
        elif y2 < y1:
            d.add(Polygon([x2, y2, x2 - 2.2, y2 + 4, x2 + 2.2, y2 + 4], fillColor=BLACK, strokeColor=BLACK))
    return d


def _emission_diagram() -> Drawing:
    """Monochrome step chart of smooth-6y-annual emission schedule + 100 UPOW tail."""
    d = Drawing(470, 125)
    ox, oy, pw, ph = 46, 22, 405, 86
    # axes
    d.add(Line(ox, oy, ox + pw, oy, strokeColor=BLACK, strokeWidth=0.9))
    d.add(Line(ox, oy, ox, oy + ph, strokeColor=BLACK, strokeWidth=0.9))
    d.add(String(ox - 6, oy + ph - 4, "1000", textAnchor="end", fontName="Times-Roman", fontSize=7, fillColor=BLACK))
    d.add(String(ox - 6, oy + ph * 0.5 - 2, "500", textAnchor="end", fontName="Times-Roman", fontSize=7, fillColor=BLACK))
    d.add(String(ox - 6, oy + ph * 0.1 - 2, "100", textAnchor="end", fontName="Times-Roman", fontSize=7, fillColor=BLACK))
    d.add(String(ox - 6, oy - 2, "0", textAnchor="end", fontName="Times-Roman", fontSize=7, fillColor=BLACK))

    epochs = [
        ("Y1", 1000),
        ("Y2", 700),
        ("Y3", 500),
        ("Y4", 350),
        ("Y5", 240),
        ("Y6", 160),
        ("Tail (Y7+)", 100),
    ]
    step_w = pw / len(epochs)
    prev_y = None
    for i, (label, val) in enumerate(epochs):
        x1 = ox + i * step_w
        x2 = x1 + step_w
        y = oy + (val / 1000.0) * (ph - 4)
        d.add(Line(x1, y, x2, y, strokeColor=BLACK, strokeWidth=1.2))
        if prev_y is not None:
            d.add(Line(x1, prev_y, x1, y, strokeColor=BLACK, strokeWidth=0.9))
        d.add(String((x1 + x2) / 2, oy - 11, label, textAnchor="middle", fontName="Times-Roman", fontSize=7, fillColor=BLACK))
        d.add(String((x1 + x2) / 2, y + 4, str(val), textAnchor="middle", fontName="Times-Roman", fontSize=6.8, fillColor=BLACK))
        prev_y = y

    d.add(String(ox + pw / 2, oy + ph + 6, "Subsidy per Block (UPOW) — smooth-6y-annual + Perpetual Tail", textAnchor="middle", fontName="Times-Bold", fontSize=8, fillColor=BLACK))
    return d


def _bw_table(rows: list[list[str]], col_widths: list[float]) -> Table:
    tbl = Table(rows, colWidths=col_widths, repeatRows=1)
    tbl.setStyle(
        TableStyle(
            [
                ("FONTNAME", (0, 0), (-1, 0), "Times-Bold"),
                ("FONTNAME", (0, 1), (-1, -1), "Times-Roman"),
                ("FONTSIZE", (0, 0), (-1, -1), 8.2),
                ("TEXTCOLOR", (0, 0), (-1, -1), BLACK),
                ("BACKGROUND", (0, 0), (-1, -1), WHITE),
                ("LINEABOVE", (0, 0), (-1, 0), 1.0, BLACK),
                ("LINEBELOW", (0, 0), (-1, 0), 0.7, BLACK),
                ("LINEBELOW", (0, -1), (-1, -1), 1.0, BLACK),
                ("LINEBELOW", (0, 1), (-1, -2), 0.25, BLACK),
                ("TOPPADDING", (0, 0), (-1, -1), 3.5),
                ("BOTTOMPADDING", (0, 0), (-1, -1), 3.5),
                ("VALIGN", (0, 0), (-1, -1), "TOP"),
            ]
        )
    )
    return tbl


def build() -> Path:
    doc = SimpleDocTemplate(
        str(OUT_PDF),
        pagesize=A4,
        leftMargin=22 * mm,
        rightMargin=22 * mm,
        topMargin=22 * mm,
        bottomMargin=22 * mm,
        title="U-PoW Technical Specification — Edition 1.0.4",
        author="U-PoW Protocol Maintainers",
        subject="UPOW-TESTNET-2 Architecture, DAA-03-6H, smooth-6y-annual, Edition 1.0.4",
    )

    s_title = ParagraphStyle("title", fontName="Times-Bold", fontSize=18, leading=22, alignment=TA_CENTER, textColor=BLACK, spaceAfter=6)
    s_sub = ParagraphStyle("sub", fontName="Times-Italic", fontSize=10.5, leading=14, alignment=TA_CENTER, textColor=BLACK, spaceAfter=10)
    s_meta = ParagraphStyle("meta", fontName="Times-Roman", fontSize=9, leading=12, alignment=TA_CENTER, textColor=BLACK, spaceAfter=14)
    s_abs_h = ParagraphStyle("absh", fontName="Times-Bold", fontSize=9.5, leading=12, alignment=TA_CENTER, textColor=BLACK, spaceAfter=4)
    s_abs = ParagraphStyle("abs", fontName="Times-Roman", fontSize=9.2, leading=12.8, alignment=TA_JUSTIFY, leftIndent=18, rightIndent=18, textColor=BLACK, spaceAfter=12)
    s_h1 = ParagraphStyle("h1", fontName="Times-Bold", fontSize=12, leading=15, alignment=TA_LEFT, textColor=BLACK, spaceBefore=12, spaceAfter=5)
    s_h2 = ParagraphStyle("h2", fontName="Times-Bold", fontSize=10, leading=13, alignment=TA_LEFT, textColor=BLACK, spaceBefore=8, spaceAfter=3)
    s_body = ParagraphStyle("body", fontName="Times-Roman", fontSize=9.6, leading=13.5, alignment=TA_JUSTIFY, textColor=BLACK, spaceAfter=6)
    s_eq = ParagraphStyle("eq", fontName="Courier", fontSize=8.5, leading=12, alignment=TA_CENTER, textColor=BLACK, spaceBefore=4, spaceAfter=6)
    s_cap = ParagraphStyle("cap", fontName="Times-Italic", fontSize=8.3, leading=11, alignment=TA_CENTER, textColor=BLACK, spaceBefore=2, spaceAfter=10)
    s_notice = ParagraphStyle("notice", fontName="Times-Italic", fontSize=8.8, leading=12, alignment=TA_JUSTIFY, leftIndent=12, rightIndent=12, textColor=BLACK, spaceBefore=4, spaceAfter=10)
    s_ref = ParagraphStyle("ref", fontName="Times-Roman", fontSize=8.8, leading=12, alignment=TA_LEFT, leftIndent=14, firstLineIndent=-14, textColor=BLACK, spaceAfter=3)

    story = []

    story.append(Paragraph("U-PoW: A Post-Quantum Memory-Hard<br/>Proof-of-Work Ledger", s_title))
    story.append(Paragraph("Technical Specification and Testnet Architecture — Edition 1.0.4 (UPOW-TESTNET-2)", s_sub))
    story.append(Paragraph("U-PoW Protocol Maintainers · December 29, 2026 · Public Testnet Pre-Release Draft", s_meta))
    story.append(HRFlowable(width="100%", thickness=0.9, color=BLACK, spaceAfter=10))

    story.append(Paragraph("Abstract", s_abs_h))
    story.append(Paragraph(
        "U-PoW is an isolated, post-quantum Layer-1 ledger combining SHA3-384 cryptographic commitments, "
        "FIPS 204 ML-DSA-44 authorization signatures, and Argon2d (128 MiB scratchpad per worker) memory-hard proof-of-work "
        "with deterministic DAA-03-6H difficulty retargeting and a smooth six-year annual emission reduction schedule "
        "(smooth-6y-annual) converging to a perpetual 100 UPOW tail reward. Edition 1.0.4 consolidates the "
        "UPOW-TESTNET-2 specification, documents authoritative full-block conservation accounting and V2 authorization "
        "evidence decoding, specifies the hardened multi-send and address-free protocol burn wallet planner, "
        "remediates observed concurrency and telemetry defects in the gateway and explorer, and records an independent "
        "readiness verdict alongside its defensive verification register.",
        s_abs,
    ))
    story.append(Paragraph(
        "<b>Scope Notice.</b> This edition describes an experimental public testnet. Testnet balances carry zero "
        "monetary value. No mainnet launch is authorized under this document; the independent mainnet readiness "
        "verdict remains <b>No-go</b> pending external security audit, formal Lean 4 proof compilation, multi-region "
        "fault-injection testing, and 60–90 days of continuous testnet observation.",
        s_notice,
    ))
    story.append(HRFlowable(width="100%", thickness=0.5, color=BLACK, spaceAfter=8))

    # Section 1
    story.append(Paragraph("1. Design Objectives and System Architecture", s_h1))
    story.append(Paragraph(
        "U-PoW prioritizes four verifiable engineering invariants: (1) post-quantum spend authorization via "
        "FIPS 204 ML-DSA-44 keys and signatures bound to domain-separated SHA3-384 digests; (2) strict cross-network "
        "domain isolation so retired UPOW-TESTNET-1 nodes and payloads are mutually rejected; (3) predictable, "
        "zero-premine monetary issuance with a perpetual security budget; and (4) honest client ergonomics that "
        "separate local simulation, durable approval journaling, and canonical network telemetry.",
        s_body,
    ))
    story.append(_arch_diagram())
    story.append(Paragraph("Figure 1: Layered U-PoW 1.0.4 architecture showing client surfaces, lease-capped gateway router, canonical explorer API, archive source, and consensus node.", s_cap))

    # Section 2
    story.append(Paragraph("2. Consensus Identity and Wire Framing", s_h1))
    story.append(Paragraph(
        "All wire messages, transaction identifiers, witness identifiers, Merkle nodes, block identifiers, and owner "
        "commitments embed explicit single-byte domain-separation tags (TAG_TX_ID = 0x01, TAG_WITNESS_ID = 0x02, "
        "TAG_MERKLE_NODE = 0x03, TAG_MERKLE_ROOT = 0x04, TAG_BLOCK_ID = 0x05, TAG_OWNER = 0x06, TAG_AUTH_MSG = 0x08). "
        "Table 1 fixes the immutable UPOW-TESTNET-2 consensus parameters.",
        s_body,
    ))
    story.append(
        _bw_table(
            [
                ["Parameter", "Canonical Value"],
                ["Network Name / Magic", "UPOW-TESTNET-2 / UPT2 (wire protocol v1)"],
                ["Chain ID (SHA3-256)", "5c6927e9dd08ceea857ea9dd0367b79456eee8d650de72bcfb74e016ea0fa0cf"],
                ["Genesis ID (SHA3-384)", "286b2e37a3a30637cec2e9faea2aff3d3cd098f02231151bf038a7c21eac0e67e792d6755f1b431c00329d690b8725a6"],
                ["Genesis Timestamp (UTC)", "1798502400"],
                ["Default Ports / Data Dir", "P2P 14102 · Local API 14202 · upow-testnet-2"],
                ["Address Format", "Bech32m HRP ut2 (ut21..., 89 characters)"],
                ["Target Spacing / Base Unit", "120 seconds · 1 UPOW = 100,000,000 uni (10^8)"],
                ["Fee Policy / Tx Item Limit", "ceil(framed_bytes / 4096) uni · 128 inputs / 128 outputs"],
            ],
            [140, 326],
        )
    )
    story.append(Spacer(1, 6))

    # Section 3
    story.append(Paragraph("3. Cryptography, Authorization Schemes, and Conservation", s_h1))
    story.append(Paragraph(
        "Every spendable output locks value to a 48-byte owner commitment computed over a versioned authorization "
        "scheme identifier and its canonical payload:",
        s_body,
    ))
    story.append(Paragraph("owner_id = SHA3-384(0x06 || u16_le(scheme) || canonical_payload)", s_eq))
    story.append(Paragraph(
        "Standard spends use OWNER_SCHEME_MLDSA44 (1). Version 2 transactions (TX_VERSION_V2 = 2) add structured "
        "Timelock (scheme = 2, supporting absolute CLTV and relative CSV height locks), threshold k-of-n Multisig "
        "(scheme = 3, up to MAX_MULTISIG_SIGNERS = 16), Hash Time-Locked Contracts (scheme = 4, SHA-256 or SHA3-256), "
        "and experimental RevocableDelay (scheme = 5). U-PoW explicitly does <i>not</i> claim full Lightning BOLT #3 "
        "channel compatibility; off-chain penalty protocols, watchtowers, and payment routing remain future research.",
        s_body,
    ))
    story.append(Paragraph("3.1 Exact Block Conservation and Address-Free Burn", s_h2))
    story.append(Paragraph(
        "Consensus requires strict atomic conservation across every non-genesis block B at height h > 0. "
        "Edition 1.0.4 introduces address-free protocol burns via PlanIntent::Burn, allowing users to permanently "
        "destroy coins without generating a synthetic burn address:",
        s_body,
    ))
    story.append(Paragraph("sum(inputs) = sum(outputs) + fee(tx) + burn(tx)", s_eq))
    story.append(Paragraph("net_supply_change(B) = subsidy(h) - sum(burn(tx))", s_eq))
    story.append(Paragraph(
        "Block detail responses in Edition 1.0.4 always report authoritative full-block totals (subsidy, fees, "
        "miner payout, total burned, burn op count, net supply change, utilization percentage, and canonical flag) "
        "regardless of transaction pagination size.",
        s_body,
    ))

    # Section 4
    story.append(Paragraph("4. Memory-Hard Proof of Work and DAA-03-6H", s_h1))
    story.append(Paragraph(
        "Mining binds header fields through Argon2d (128 MiB scratchpad per worker) using domain-separated preimage (0x65), "
        "salt (0x66), and finalization (0x67) tags. A candidate succeeds when its finalized 256-bit digest does not exceed "
        "the consensus target target_256. Difficulty retargets deterministically via DAA-03-6H: 120 s target spacing, "
        "21,600 s (6 hour) half-life, 10,800 s (3 hour) maximum MTP step using an 11-sample upper median, and a branch-local "
        "persisted/undoable DaaClockState excluding genesis idle time.",
        s_body,
    ))
    story.append(Paragraph("base_target = 004444...4443   |   POW_LIMIT = 2^252 - 1", s_eq))

    # Section 5
    story.append(Paragraph("5. Emission Schedule (smooth-6y-annual)", s_h1))
    story.append(Paragraph(
        "UPOW-TESTNET-2 executes with zero premine and uncapped perpetual issuance. Across six annual epochs "
        "(262,980 nominal blocks per year), pre-tail issuance sums to exactly 775,791,000 UPOW. Starting at height "
        "1,577,881, a perpetual tail subsidy of 100 UPOW per block maintains long-term miner incentives.",
        s_body,
    ))
    story.append(_emission_diagram())
    story.append(Paragraph("Figure 2: Smooth six-year annual block subsidy schedule (UPOW) transitioning to the perpetual 100 UPOW tail.", s_cap))
    story.append(
        _bw_table(
            [
                ["Epoch", "Block Height Range", "Subsidy (UPOW)", "Epoch Issuance (UPOW)"],
                ["Year 1", "1 – 262,980", "1,000", "262,980,000"],
                ["Year 2", "262,981 – 525,960", "700", "184,086,000"],
                ["Year 3", "525,961 – 788,940", "500", "131,490,000"],
                ["Year 4", "788,941 – 1,051,920", "350", "92,043,000"],
                ["Year 5", "1,051,921 – 1,314,900", "240", "63,115,200"],
                ["Year 6", "1,314,901 – 1,577,880", "160", "42,076,800"],
                ["Tail", "1,577,881+", "100", "26,298,000 / year"],
            ],
            [70, 140, 110, 146],
        )
    )
    story.append(Spacer(1, 6))

    # Section 6
    story.append(Paragraph("6. Shared Wallet Planner, Journaling, and CSV Safety", s_h1))
    story.append(Paragraph(
        "Edition 1.0.4 unifies transaction preparation inside upow-wallet: locale-safe decimal parsing (en and tr), "
        "exact framed v1 ceiling fee convergence, large-input fallback when greedy selection hits the 128-input limit, "
        "zero-broadcast local simulation (simulate_plan), output-free Burn and MultiSend planning with self-verification "
        "prior to export, and a durable TxJournal keyed by (chain_id, account_id, txid, vout) with idempotent approval_key "
        "and explicit unconfirmed-change blocking diagnostics. History CSV exports neutralize formula-injection prefixes "
        "(=, +, -, @, tab, CR) and exclude private notes by default.",
        s_body,
    ))

    # Section 7
    story.append(Paragraph("7. Gateway Concurrency, Browser Worker, and Telemetry Parity", s_h1))
    story.append(Paragraph(
        "Automated concurrency testing exposed a real time-of-check-to-time-of-use (TOCTOU) race in pilot-gateway.py "
        "that permitted 21 concurrent mining leases against a configured limit of 20. Edition 1.0.4 reserves placeholder "
        "lease slots atomically under state_lock before issuing node IPC requests. Additionally, gateway_router.py now "
        "preserves Retry-After headers across throttled responses, and apps/explorer/server.py remedies live defect N1 "
        "(where version 1.0.2 emitted work_per_second: null alongside a numeric estimated_hps) while decoding 16-byte "
        "big-endian u128 supply counters.",
        s_body,
    ))
    story.append(Paragraph(
        "The browser Web Miner worker runs Rust-compiled miner.wasm and keys.wasm using lossless BigInt nonce arithmetic, "
        "Retry-After backoff (1, 2, 4, 8, 16, 30 s with jitter), 409 tip-change handling, generation-gated freeze/stop "
        "teardown, and strict prohibition of automatic re-POST on uncertain submissions.",
        s_body,
    ))

    # Section 8
    story.append(Paragraph("8. Known Limitations and Mainnet Readiness Boundary", s_h1))
    story.append(Paragraph(
        "Edition 1.0.4 is strictly a testnet pre-release candidate. Principal open gaps include: (a) offline Lean 4 "
        "proof compilation awaiting cached .olean dependencies; (b) single-archive public telemetry source (node-1) "
        "creating observability concentration risk; (c) unsigned Windows executables and Android test APKs; "
        "(d) pending physical ARM64 handset and clean Windows 11 VM validation; and (e) experimental status of "
        "RevocableDelay and payment-channel abstractions. Detailed grading appears in LIVE-HEALTH.md, "
        "DEFENSIVE-CHECKS.md, and RELEASE-READINESS.md.",
        s_body,
    ))

    # Section 9 & References
    story.append(Paragraph("9. Reproducible Build and References", s_h1))
    story.append(Paragraph("python docs/whitepaper/build_whitepaper.py", s_eq))
    story.append(Paragraph("Output: docs/whitepaper/upow-whitepaper-1.0.4.pdf (A4, pure black-on-white, selectable text).", s_body))
    story.append(Paragraph("[1] NIST FIPS 204, <i>Module-Lattice-Based Digital Signature Standard (ML-DSA)</i>, August 2024.", s_ref))
    story.append(Paragraph("[2] NIST FIPS 202, <i>SHA-3 Standard: Permutation-Based Hash and Extendable-Output Functions</i>, August 2015.", s_ref))
    story.append(Paragraph("[3] A. Biryukov, D. Dinu, and D. Khovratovich, <i>Argon2: New Generation of Memory-Hard Functions for Password Hashing and Other Applications</i>, IEEE EuroS&amp;P, 2016.", s_ref))
    story.append(Paragraph("[4] P. Wuille, <i>Bech32m Format for v1+ Witness Addresses</i> (BIP 350), December 2020.", s_ref))
    story.append(Paragraph("[5] U-PoW Core Repository (UPOW-TESTNET-2), branch release/1.0.4, base commit eb7d394066fcbb32cb01f45d706f3a4ac7d5c17d.", s_ref))

    story.append(Paragraph("Appendix A. Change History", s_h1))
    story.append(
        _bw_table(
            [
                ["Edition", "Date", "Summary"],
                ["1.0.0 / 1.0.1", "2026-12", "Initial UPOW-TESTNET-1 pilot (retired)."],
                ["1.0.2", "2026-12-29", "Launched UPOW-TESTNET-2 (UPT2, ut21..., DAA-03-6H, smooth-6y-annual); bootstrap peer fix eb7d3940."],
                ["1.0.4", "2026-12-29", "Pre-release hardening: wallet planner v2, MultiSend, address-free Burn, TxJournal, TOCTOU lease fix, N1 telemetry fix, React 19 UI packages, monochrome whitepaper PDF."],
            ],
            [72, 70, 324],
        )
    )

    doc.build(story, onFirstPage=_footer, onLaterPages=_footer)
    return OUT_PDF


if __name__ == "__main__":
    p = build()
    print(f"WHITEPAPER_BUILT path={p} bytes={p.stat().st_size}")
