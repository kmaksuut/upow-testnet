import React, { useMemo, useState } from "react";
import { formatAtomic } from "@upow/network-model";
import { Table } from "./icons";

export type BalanceRange = "1D" | "7D" | "1M" | "3M" | "1Y" | "all";

export interface BalancePoint {
  timestampUnix: number;
  height: number;
  balanceAtomic: string;
  deltaAtomic: string;
}

const RANGES: Array<{ id: BalanceRange; label: string }> = [
  { id: "1D", label: "1D" },
  { id: "7D", label: "7D" },
  { id: "1M", label: "1M" },
  { id: "3M", label: "3M" },
  { id: "1Y", label: "1Y" },
  { id: "all", label: "All" },
];

export function BalanceLineChart({
  points,
  range,
  onRangeChange,
  title = "Balance History",
}: {
  points: BalancePoint[];
  range: BalanceRange;
  onRangeChange: (r: BalanceRange) => void;
  title?: string;
}) {
  const [hoverIdx, setHoverIdx] = useState<number | null>(null);
  const [showTable, setShowTable] = useState(false);

  const chartData = useMemo(() => {
    const parsed = points.map((p) => ({
      ...p,
      val: Number(BigInt(p.balanceAtomic || "0")) / 1e8,
    }));
    if (!parsed.length) return null;
    const minV = Math.min(...parsed.map((p) => p.val));
    const maxV = Math.max(...parsed.map((p) => p.val));
    const pad = maxV === minV ? Math.max(1, maxV * 0.1) : (maxV - minV) * 0.12;
    const lo = Math.max(0, minV - pad);
    const hi = maxV + pad;
    const span = hi - lo || 1;
    const w = 640;
    const h = 160;
    const coords = parsed.map((p, i) => {
      const x = parsed.length === 1 ? w / 2 : (i / (parsed.length - 1)) * w;
      const y = h - ((p.val - lo) / span) * h;
      return { ...p, x, y };
    });
    const linePath = coords.map((c, i) => `${i === 0 ? "M" : "L"}${c.x.toFixed(1)},${c.y.toFixed(1)}`).join(" ");
    const areaPath = `${linePath} L${coords[coords.length - 1].x.toFixed(1)},${h} L${coords[0].x.toFixed(1)},${h} Z`;
    return { coords, linePath, areaPath, lo, hi, w, h };
  }, [points]);

  const activePoint =
    chartData && hoverIdx !== null && chartData.coords[hoverIdx]
      ? chartData.coords[hoverIdx]
      : chartData?.coords[chartData.coords.length - 1] ?? null;

  return (
    <div className="upow-card" aria-label="Wallet balance history line chart">
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8, flexWrap: "wrap", marginBottom: 10 }}>
        <div style={{ fontWeight: 600, fontSize: 14 }}>{title}</div>
        <div style={{ display: "flex", gap: 4, alignItems: "center", flexWrap: "wrap" }}>
          <div role="tablist" aria-label="Balance chart range" style={{ display: "flex", gap: 2, background: "var(--surface-2)", padding: 2, borderRadius: 7 }}>
            {RANGES.map((r) => (
              <button
                key={r.id}
                type="button"
                role="tab"
                aria-selected={range === r.id}
                onClick={() => onRangeChange(r.id)}
                className="upow-btn sm"
                style={{
                  minHeight: 26,
                  padding: "2px 8px",
                  border: "none",
                  background: range === r.id ? "var(--surface-3)" : "transparent",
                  color: range === r.id ? "var(--accent-strong)" : "var(--muted)",
                }}
              >
                {r.label}
              </button>
            ))}
          </div>
          <button
            type="button"
            className="upow-btn sm ghost"
            aria-pressed={showTable}
            onClick={() => setShowTable((v) => !v)}
          >
            <Table size={14} />
            {showTable ? "Chart" : "Table"}
          </button>
        </div>
      </div>

      {!chartData ? (
        <div style={{ padding: "24px 12px", textAlign: "center", color: "var(--muted)", fontSize: 13 }}>
          No confirmed balance history recorded in this range yet.
        </div>
      ) : (
        <>
          {activePoint && (
            <div
              style={{
                display: "flex",
                flexWrap: "wrap",
                gap: "6px 16px",
                fontSize: 12,
                padding: "7px 10px",
                borderRadius: 7,
                background: "var(--surface-2)",
                marginBottom: 10,
              }}
            >
              <span className="tabular">
                <strong style={{ color: "var(--muted)" }}>Balance:</strong>{" "}
                {formatAtomic(activePoint.balanceAtomic, 8)} UPOW
              </span>
              <span className="tabular">
                <strong style={{ color: "var(--muted)" }}>Change:</strong>{" "}
                <span style={{ color: activePoint.deltaAtomic.startsWith("-") ? "var(--bad)" : "var(--ok)" }}>
                  {activePoint.deltaAtomic.startsWith("-") ? "" : "+"}
                  {formatAtomic(activePoint.deltaAtomic, 8)} UPOW
                </span>
              </span>
              <span className="tabular" style={{ color: "var(--muted)" }}>
                Block #{activePoint.height.toLocaleString("en-US")} ·{" "}
                {new Date(activePoint.timestampUnix * 1000).toLocaleString()}
              </span>
            </div>
          )}

          {showTable ? (
            <div className="upow-table-wrap">
              <table className="upow-table">
                <thead>
                  <tr>
                    <th>Time</th>
                    <th>Block</th>
                    <th>Change</th>
                    <th>Balance</th>
                  </tr>
                </thead>
                <tbody>
                  {[...chartData.coords].reverse().map((p, i) => (
                    <tr key={`${p.height}-${i}`}>
                      <td className="tabular">{new Date(p.timestampUnix * 1000).toLocaleString()}</td>
                      <td className="tabular">#{p.height.toLocaleString("en-US")}</td>
                      <td
                        className="tabular"
                        style={{ color: p.deltaAtomic.startsWith("-") ? "var(--bad)" : "var(--ok)" }}
                      >
                        {p.deltaAtomic.startsWith("-") ? "" : "+"}
                        {formatAtomic(p.deltaAtomic, 8)} UPOW
                      </td>
                      <td className="tabular">{formatAtomic(p.balanceAtomic, 8)} UPOW</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          ) : (
            <div style={{ display: "flex", gap: 8, alignItems: "stretch" }}>
              <div
                style={{
                  display: "flex",
                  flexDirection: "column",
                  justifyContent: "space-between",
                  fontSize: 11,
                  color: "var(--muted)",
                  minWidth: 52,
                  textAlign: "right",
                }}
                className="tabular upow-no-select"
              >
                <span>{chartData.hi.toFixed(1)}</span>
                <span>{chartData.lo.toFixed(1)}</span>
              </div>
              <svg
                viewBox={`0 0 ${chartData.w} ${chartData.h}`}
                style={{ flex: 1, width: "100%", height: 160, overflow: "visible" }}
                onMouseLeave={() => setHoverIdx(null)}
              >
                <defs>
                  <linearGradient id="upowBalGrad" x1="0" y1="0" x2="0" y2="1">
                    <stop offset="0%" stopColor="#ffb38b" stopOpacity="0.28" />
                    <stop offset="100%" stopColor="#ffb38b" stopOpacity="0.01" />
                  </linearGradient>
                </defs>
                <path d={chartData.areaPath} fill="url(#upowBalGrad)" />
                <path d={chartData.linePath} fill="none" stroke="#ffb38b" strokeWidth="2.2" strokeLinejoin="round" />
                {chartData.coords.map((c, idx) => (
                  <g key={`${c.height}-${idx}`}>
                    <circle
                      cx={c.x}
                      cy={c.y}
                      r={activePoint === c ? 4.5 : 2.5}
                      fill={activePoint === c ? "#ffb38b" : "#14171c"}
                      stroke="#ffb38b"
                      strokeWidth="1.5"
                    />
                    <rect
                      x={Math.max(0, c.x - 14)}
                      y={0}
                      width={28}
                      height={chartData.h}
                      fill="transparent"
                      style={{ cursor: "pointer" }}
                      tabIndex={0}
                      aria-label={`Block ${c.height}: ${formatAtomic(c.balanceAtomic, 4)} UPOW`}
                      onMouseEnter={() => setHoverIdx(idx)}
                      onFocus={() => setHoverIdx(idx)}
                      onClick={() => setHoverIdx(idx)}
                    />
                  </g>
                ))}
              </svg>
            </div>
          )}
        </>
      )}
    </div>
  );
}
