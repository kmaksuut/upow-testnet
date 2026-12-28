"""Pure-Python SVG chart generator for Phase 8.9.4 storage research."""

from __future__ import annotations

import json
import math
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
RAW_DIR = REPO_ROOT / "target" / "reports" / "phase-8-9-4" / "raw"
PLOT_DIR = REPO_ROOT / "target" / "reports" / "phase-8-9-4" / "plots"

BG = "#0f172a"
PANEL = "#1e293b"
GRID = "#334155"
TEXT = "#e2e8f0"
MUTED = "#94a3b8"
PALETTE = ["#38bdf8", "#34d399", "#fbbf24", "#f87171", "#a78bfa", "#fb7185", "#22d3ee", "#94a3b8"]


def esc(s: str) -> str:
    return s.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")


def svg_header(w: int, h: int, title: str, subtitle: str) -> list[str]:
    return [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" font-family="Segoe UI, system-ui, sans-serif">',
        f'<rect width="{w}" height="{h}" fill="{BG}"/>',
        f'<text x="36" y="34" fill="{TEXT}" font-size="18" font-weight="700">{esc(title)}</text>',
        f'<text x="36" y="54" fill="{MUTED}" font-size="12">{esc(subtitle)}</text>',
    ]


def plot_pareto(bench_rows: list[dict]) -> None:
    rows = [
        r for r in bench_rows
        if r["workload"] == "W2_SIM_DENSE_REPEATED"
        and r["layout"] not in ("ndjson",)
        and r["logical_bytes"] > 0
        and r["rand_height_warm"]["median_us"] > 0
    ]
    if not rows:
        return
    w, h = 880, 460
    ml, mr, mt, mb = 90, 40, 80, 70
    pw, ph = w - ml - mr, h - mt - mb
    xs = [r["logical_bytes"] / (1024 * 1024) for r in rows]
    ys = [r["rand_height_warm"]["median_us"] / 1000.0 for r in rows]
    xmin, xmax = min(xs) * 0.9, max(xs) * 1.1
    ymin, ymax = 0.0, max(ys) * 1.25
    if ymax <= 0:
        ymax = 1.0

    def tx(v: float) -> float:
        return ml + (v - xmin) / (xmax - xmin) * pw

    def ty(v: float) -> float:
        return mt + ph - (v - ymin) / (ymax - ymin) * ph

    out = svg_header(
        w, h,
        "Pareto Frontier: Storage Size vs Random Single-Block Read Latency",
        "Workload: W2_SIM_DENSE_REPEATED (valid ML-DSA-44 signed txs, 16-owner pool, sealed segments; lower-left is better)",
    )
    out.append(f'<rect x="{ml}" y="{mt}" width="{pw}" height="{ph}" fill="{PANEL}" rx="6"/>')
    for i in range(6):
        gx = ml + i * pw / 5
        xv = xmin + i * (xmax - xmin) / 5
        out.append(f'<line x1="{gx:.1f}" y1="{mt}" x2="{gx:.1f}" y2="{mt+ph}" stroke="{GRID}" stroke-dasharray="3,3"/>')
        out.append(f'<text x="{gx:.1f}" y="{mt+ph+20}" fill="{MUTED}" font-size="11" text-anchor="middle">{xv:.2f} MiB</text>')
        gy = mt + i * ph / 5
        yv = ymax - i * (ymax - ymin) / 5
        out.append(f'<line x1="{ml}" y1="{gy:.1f}" x2="{ml+pw}" y2="{gy:.1f}" stroke="{GRID}" stroke-dasharray="3,3"/>')
        out.append(f'<text x="{ml-10}" y="{gy+4:.1f}" fill="{MUTED}" font-size="11" text-anchor="end">{yv:.2f} ms</text>')

    out.append(f'<text x="{ml+pw/2}" y="{h-20}" fill="{TEXT}" font-size="12" text-anchor="middle">Total Logical Archive Size (MiB, incl. manifest + index)</text>')
    out.append(f'<text x="24" y="{mt+ph/2}" fill="{TEXT}" font-size="12" text-anchor="middle" transform="rotate(-90 24 {mt+ph/2})">Warm Random Single-Block p50 (ms)</text>')

    # Highlight Pareto-optimal points
    pareto = []
    for r in sorted(rows, key=lambda z: z["logical_bytes"]):
        y = r["rand_height_warm"]["median_us"] / 1000.0
        if not pareto or y < pareto[-1][1]:
            pareto.append((r["logical_bytes"] / (1024 * 1024), y, r["layout"]))
    if len(pareto) >= 2:
        pts = " ".join(f"{tx(x):.1f},{ty(y):.1f}" for x, y, _ in pareto)
        out.append(f'<polyline points="{pts}" fill="none" stroke="#34d399" stroke-width="2" stroke-dasharray="6,4"/>')

    for i, r in enumerate(rows):
        x = tx(r["logical_bytes"] / (1024 * 1024))
        y = ty(r["rand_height_warm"]["median_us"] / 1000.0)
        is_p = any(p[2] == r["layout"] for p in pareto)
        col = "#34d399" if is_p else PALETTE[i % len(PALETTE)]
        out.append(f'<circle cx="{x:.1f}" cy="{y:.1f}" r="{7 if is_p else 5}" fill="{col}" stroke="{BG}" stroke-width="1.5"/>')
        lbl_y = y - 10 if (i % 2 == 0) else y + 16
        out.append(f'<text x="{x:.1f}" y="{lbl_y:.1f}" fill="{TEXT}" font-size="9.5" text-anchor="middle">{esc(r["layout"])}</text>')

    out.append("</svg>")
    (PLOT_DIR / "pareto_storage_vs_latency.svg").write_text("\n".join(out), encoding="utf-8")


def plot_workload_comparison(bench_rows: list[dict]) -> None:
    workloads = ["PILOT_FULL_0_20014", "W2_SIM_DENSE_REPEATED", "W3_SIM_DENSE_INDEPENDENT", "W5A_SIM_NEAR_LIMIT_REPEATED", "W5B_SIM_NEAR_LIMIT_INDEPENDENT"]
    layouts = ["raw_framed", "sqlite_per_block_zstd", "grouped_zstd_16", "projected_zstd_sig_128", "projected_adaptive_dp", "split_seek"]
    lut = {(r["workload"], r["layout"]): r["logical_bytes"] / max(r["raw_bytes"], 1) for r in bench_rows}
    w, h = 920, 470
    ml, mr, mt, mb = 70, 30, 90, 95
    pw, ph = w - ml - mr, h - mt - mb
    max_ratio = max((lut.get((wl, ly), 0.0) for wl in workloads for ly in layouts), default=1.4)
    ymax = max(1.1, math.ceil(max_ratio * 5) / 5.0)

    out = svg_header(
        w, h,
        "Relative Archive Size Across Workloads (Logical Bytes / Raw Bytes)",
        "Lower is better; 1.00 = raw canonical block bytes. Includes manifests, dictionaries, and indexes.",
    )
    out.append(f'<rect x="{ml}" y="{mt}" width="{pw}" height="{ph}" fill="{PANEL}" rx="6"/>')
    for i in range(6):
        gy = mt + i * ph / 5
        yv = ymax - i * ymax / 5
        out.append(f'<line x1="{ml}" y1="{gy:.1f}" x2="{ml+pw}" y2="{gy:.1f}" stroke="{GRID}" stroke-dasharray="3,3"/>')
        out.append(f'<text x="{ml-10}" y="{gy+4:.1f}" fill="{MUTED}" font-size="11" text-anchor="end">{yv:.2f}x</text>')
    # 1.0x reference line
    y1 = mt + ph - (1.0 / ymax) * ph
    out.append(f'<line x1="{ml}" y1="{y1:.1f}" x2="{ml+pw}" y2="{y1:.1f}" stroke="#f87171" stroke-width="1.5" stroke-dasharray="5,4"/>')

    gw = pw / len(workloads)
    bw = (gw - 24) / len(layouts)
    for wi, wl in enumerate(workloads):
        gx = ml + wi * gw + 12
        for li, ly in enumerate(layouts):
            val = lut.get((wl, ly))
            if val is None:
                continue
            bh = (val / ymax) * ph
            bx = gx + li * bw
            by = mt + ph - bh
            out.append(f'<rect x="{bx:.1f}" y="{by:.1f}" width="{bw-2:.1f}" height="{bh:.1f}" fill="{PALETTE[li]}" rx="2"/>')
            out.append(f'<text x="{bx+(bw-2)/2:.1f}" y="{by-4:.1f}" fill="{TEXT}" font-size="8" text-anchor="middle">{val:.2f}</text>')
        short_w = wl.replace("_SIM_", "\n").replace("_FULL_0_20014", " (0..20k)")
        out.append(f'<text x="{gx + (gw-24)/2:.1f}" y="{mt+ph+18}" fill="{TEXT}" font-size="10" text-anchor="middle">{esc(short_w)}</text>')

    # Legend
    lx = ml
    for li, ly in enumerate(layouts):
        out.append(f'<rect x="{lx}" y="{mt-24}" width="11" height="11" fill="{PALETTE[li]}" rx="2"/>')
        out.append(f'<text x="{lx+15}" y="{mt-14}" fill="{TEXT}" font-size="10">{esc(ly)}</text>')
        lx += 135

    out.append("</svg>")
    (PLOT_DIR / "workload_compression_comparison.svg").write_text("\n".join(out), encoding="utf-8")


def plot_capacity(cap: dict) -> None:
    rows = [r for r in cap["occupancy_grid"] if r["years"] == 5]
    w, h = 880, 440
    ml, mr, mt, mb = 80, 30, 80, 80
    pw, ph = w - ml - mr, h - mt - mb

    # Log scale from 0.1 GB to 20,000 GB
    lmin, lmax = -1.0, 4.4

    def ty(gb: float) -> float:
        lv = max(lmin, min(lmax, math.log10(max(gb, 0.05))))
        return mt + ph - (lv - lmin) / (lmax - lmin) * ph

    out = svg_header(
        w, h,
        "5-Year History Footprint vs 200 GB Usable Budget (250 GB Disk, 20% Free)",
        "120-second target spacing (1,314,900 blocks in 5 years, log10 scale in decimal GB)",
    )
    out.append(f'<rect x="{ml}" y="{mt}" width="{pw}" height="{ph}" fill="{PANEL}" rx="6"/>')
    for tick in [0.1, 1, 10, 100, 200, 1000, 10000]:
        gy = ty(tick)
        col = "#f87171" if tick == 200 else GRID
        sw = "2" if tick == 200 else "1"
        out.append(f'<line x1="{ml}" y1="{gy:.1f}" x2="{ml+pw}" y2="{gy:.1f}" stroke="{col}" stroke-width="{sw}" stroke-dasharray="4,3"/>')
        lbl = f"{tick} GB (budget)" if tick == 200 else f"{tick:g} GB"
        out.append(f'<text x="{ml-8}" y="{gy+4:.1f}" fill="{ "#fca5a5" if tick == 200 else MUTED }" font-size="10.5" text-anchor="end">{lbl}</text>')

    gw = pw / len(rows)
    bw = (gw - 18) / 3
    for i, r in enumerate(rows):
        gx = ml + i * gw + 9
        for j, (key, col) in enumerate([("raw_gb_dec", "#94a3b8"), ("comp_ind_gb_dec", "#fbbf24"), ("comp_rep_gb_dec", "#34d399")]):
            val = r[key]
            by = ty(val)
            bh = (mt + ph) - by
            out.append(f'<rect x="{gx + j*bw:.1f}" y="{by:.1f}" width="{bw-2:.1f}" height="{bh:.1f}" fill="{col}" rx="2"/>')
        short = r["occupancy"].replace("pilot_sparse_", "pilot\n").replace("occ_", "")
        out.append(f'<text x="{gx + (gw-18)/2:.1f}" y="{mt+ph+18}" fill="{TEXT}" font-size="9.5" text-anchor="middle">{esc(short)}</text>')

    out.append(f'<rect x="{ml}" y="{mt-22}" width="11" height="11" fill="#94a3b8" rx="2"/><text x="{ml+15}" y="{mt-12}" fill="{TEXT}" font-size="10">Raw canonical</text>')
    out.append(f'<rect x="{ml+115}" y="{mt-22}" width="11" height="11" fill="#fbbf24" rx="2"/><text x="{ml+130}" y="{mt-12}" fill="{TEXT}" font-size="10">Compressed (independent PKs)</text>')
    out.append(f'<rect x="{ml+320}" y="{mt-22}" width="11" height="11" fill="#34d399" rx="2"/><text x="{ml+335}" y="{mt-12}" fill="{TEXT}" font-size="10">Compressed (repeated PKs)</text>')
    out.append("</svg>")
    (PLOT_DIR / "capacity_250gb_years.svg").write_text("\n".join(out), encoding="utf-8")


def plot_ablation(ablations: list[dict]) -> None:
    target_wl = "W2_SIM_DENSE_REPEATED"
    rows = [r for r in ablations if r["workload"] == target_wl]
    if not rows:
        rows = [r for r in ablations if r["workload"] == "PILOT_FULL_0_20014"]
        target_wl = "PILOT_FULL_0_20014"
    w, h = 880, 440
    ml, mr, mt, mb = 220, 40, 80, 50
    pw, ph = w - ml - mr, h - mt - mb
    max_s = max(r["raw_bytes"] for r in rows) / 1024.0
    bh = (ph - 20) / len(rows)

    out = svg_header(
        w, h,
        f"Ablation Ladder: Stored Size per Optimization ({target_wl})",
        "Each bar adds one reversible optimization layer; raw bytes shown as vertical red dashed line.",
    )
    out.append(f'<rect x="{ml}" y="{mt}" width="{pw}" height="{ph}" fill="{PANEL}" rx="6"/>')
    for i, r in enumerate(rows):
        y = mt + 10 + i * bh
        kb = r["stored_bytes"] / 1024.0
        bw = (kb / max_s) * pw
        col = "#34d399" if r["stored_bytes"] == min(x["stored_bytes"] for x in rows) else "#38bdf8"
        out.append(f'<text x="{ml-10}" y="{y + bh*0.6:.1f}" fill="{TEXT}" font-size="11" text-anchor="end">{esc(r["step"])}</text>')
        out.append(f'<rect x="{ml}" y="{y+4:.1f}" width="{bw:.1f}" height="{bh-10:.1f}" fill="{col}" rx="3"/>')
        out.append(f'<text x="{ml+bw+6:.1f}" y="{y + bh*0.6:.1f}" fill="{TEXT}" font-size="10">{kb:.1f} KiB ({r["savings_pct"]:+.1f}%, dec {r["decode_ms"]:.2f} ms)</text>')

    out.append("</svg>")
    (PLOT_DIR / "ablation_breakdown.svg").write_text("\n".join(out), encoding="utf-8")


def main() -> None:
    PLOT_DIR.mkdir(parents=True, exist_ok=True)
    bench = json.loads((RAW_DIR / "bench_results.json").read_text(encoding="utf-8"))
    abl = json.loads((RAW_DIR / "ablation.json").read_text(encoding="utf-8"))
    cap = json.loads((RAW_DIR / "capacity_model.json").read_text(encoding="utf-8"))
    plot_pareto(bench["bench_rows"])
    plot_workload_comparison(bench["bench_rows"])
    plot_capacity(cap)
    plot_ablation(abl)
    print("PLOTS_OK")


if __name__ == "__main__":
    main()
