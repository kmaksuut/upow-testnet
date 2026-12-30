import React, { useMemo, useRef, useState } from "react";
import { formatAtomic } from "@upow/network-model";
import { Table } from "./icons";

export type BalanceRange = "1D" | "7D" | "1M" | "3M" | "1Y" | "all";

export interface BalancePoint {
  timestampUnix: number;
  height: number;
  balanceAtomic: string;
  deltaAtomic: string;
  inflowAtomic?: string;
  outflowAtomic?: string;
  rewardAtomic?: string;
  feeAtomic?: string;
  burnAtomic?: string;
  kind?: string;
  txCount?: number;
}

const RANGES: Array<{ id: BalanceRange; label: string }> = [
  { id: "1D", label: "1D" },
  { id: "7D", label: "7D" },
  { id: "1M", label: "1M" },
  { id: "3M", label: "3M" },
  { id: "1Y", label: "1Y" },
  { id: "all", label: "All" },
];

function isPositiveAtomic(v?: string): boolean {
  if (!v) return false;
  const s = v.trim();
  return /^\d+$/.test(s) && BigInt(s) > 0n;
}

function formatCompactAxis(val: number): string {
  if (val >= 1_000_000) return `${(val / 1_000_000).toFixed(1)}M`;
  if (val >= 10_000) return `${(val / 1_000).toFixed(1)}k`;
  if (val >= 100) return val.toFixed(0);
  return val.toFixed(2);
}

export function BalanceLineChart({
  points,
  range,
  onRangeChange,
  title = "Portfolio History",
  syncing = false,
}: {
  points: BalancePoint[];
  range: BalanceRange;
  onRangeChange: (r: BalanceRange) => void;
  title?: string;
  syncing?: boolean;
}) {
  const [hoverIdx, setHoverIdx] = useState<number | null>(null);
  const [showTable, setShowTable] = useState(false);
  const svgWrapRef = useRef<HTMLDivElement | null>(null);

  const chartData = useMemo(() => {
    const parsed = points.map((p) => ({
      ...p,
      val: Number(BigInt(p.balanceAtomic || "0")) / 1e8,
    }));
    if (!parsed.length) return null;
    const minV = Math.min(...parsed.map((p) => p.val));
    const maxV = Math.max(...parsed.map((p) => p.val));
    const pad = maxV === minV ? Math.max(1, maxV * 0.12) : (maxV - minV) * 0.16;
    const lo = Math.max(0, minV - pad);
    const hi = maxV + pad;
    const span = hi - lo || 1;
    const mid = (lo + hi) / 2;
    const w = 680;
    const h = 196;
    const padTop = 14;
    const padBottom = 14;
    const plotH = h - padTop - padBottom;
    const coords = parsed.map((p, i) => {
      const x = parsed.length === 1 ? w / 2 : (i / (parsed.length - 1)) * w;
      const y = padTop + plotH - ((p.val - lo) / span) * plotH;
      return { ...p, x, y, pctX: (x / w) * 100, pctY: (y / h) * 100 };
    });

    // Smooth monotonic-ish polyline path (cubic curves without overshoot).
    const linePath = coords.reduce((acc, c, i) => {
      if (i === 0) return `M${c.x.toFixed(1)},${c.y.toFixed(1)}`;
      const prev = coords[i - 1];
      const cx = ((prev.x + c.x) / 2).toFixed(1);
      return `${acc} C${cx},${prev.y.toFixed(1)} ${cx},${c.y.toFixed(1)} ${c.x.toFixed(1)},${c.y.toFixed(1)}`;
    }, "");

    const firstX = coords[0].x.toFixed(1);
    const lastX = coords[coords.length - 1].x.toFixed(1);
    const baseY = (h - padBottom).toFixed(1);
    const areaPath =
      coords.length === 1
        ? `M0,${coords[0].y.toFixed(1)} L${w},${coords[0].y.toFixed(1)} L${w},${baseY} L0,${baseY} Z`
        : `${linePath} L${lastX},${baseY} L${firstX},${baseY} Z`;

    const isPositiveTrend = parsed[parsed.length - 1].val >= parsed[0].val;
    return { coords, linePath, areaPath, lo, mid, hi, w, h, padTop, padBottom, plotH, isPositiveTrend };
  }, [points]);

  const hoveredPoint =
    chartData && hoverIdx !== null && chartData.coords[hoverIdx] ? chartData.coords[hoverIdx] : null;
  const strokeColor = chartData?.isPositiveTrend === false ? "#f87171" : "#f5a57a";
  const gradId = chartData?.isPositiveTrend === false ? "upowBalGradNeg" : "upowBalGradPos";

  const handlePointerMove = (e: React.MouseEvent<SVGSVGElement>) => {
    if (!chartData || !chartData.coords.length) return;
    const rect = e.currentTarget.getBoundingClientRect();
    if (rect.width <= 0) return;
    const relX = Math.max(0, Math.min(1, (e.clientX - rect.left) / rect.width));
    const targetX = relX * chartData.w;
    let bestIdx = 0;
    let bestDist = Infinity;
    for (let i = 0; i < chartData.coords.length; i++) {
      const d = Math.abs(chartData.coords[i].x - targetX);
      if (d < bestDist) {
        bestDist = d;
        bestIdx = i;
      }
    }
    setHoverIdx(bestIdx);
  };

  return (
    <div className="upow-card wallet-chart-card" aria-label="Wallet balance history line chart">
      <div className="wallet-chart-head">
        <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <span style={{ fontWeight: 600, fontSize: 14 }}>{title}</span>
          {syncing && <span className="wallet-sync-pill">Syncing…</span>}
        </div>
        <div style={{ display: "flex", gap: 6, alignItems: "center", flexWrap: "wrap" }}>
          <div role="tablist" aria-label="Balance chart range" className="wallet-range-pills">
            {RANGES.map((r) => (
              <button
                key={r.id}
                type="button"
                role="tab"
                aria-selected={range === r.id}
                onClick={() => onRangeChange(r.id)}
                className={`wallet-range-btn${range === r.id ? " active" : ""}`}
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
            title={showTable ? "Show chart" : "Show table"}
          >
            <Table size={14} />
            {showTable ? "Chart" : "Table"}
          </button>
        </div>
      </div>

      {!chartData ? (
        <div className="wallet-chart-empty">
          No confirmed balance history recorded in this range yet.
        </div>
      ) : showTable ? (
        <div className="upow-table-wrap">
          <table className="upow-table">
            <thead>
              <tr>
                <th>Time</th>
                <th>Block</th>
                <th>Inflow</th>
                <th>Reward</th>
                <th>Outflow</th>
                <th>Fee / Burn</th>
                <th>Net</th>
                <th>Balance</th>
              </tr>
            </thead>
            <tbody>
              {[...chartData.coords].reverse().map((p, i) => (
                <tr key={`${p.height}-${i}`}>
                  <td className="tabular">{new Date(p.timestampUnix * 1000).toLocaleString()}</td>
                  <td className="tabular">
                    {p.kind === "carry_forward" ? "Anchor" : `#${p.height.toLocaleString("en-US")}`}
                  </td>
                  <td className="tabular" style={{ color: isPositiveAtomic(p.inflowAtomic) ? "var(--ok)" : "var(--muted)" }}>
                    {isPositiveAtomic(p.inflowAtomic) ? `+${formatAtomic(p.inflowAtomic!, 4)}` : "—"}
                  </td>
                  <td className="tabular" style={{ color: isPositiveAtomic(p.rewardAtomic) ? "var(--ok)" : "var(--muted)" }}>
                    {isPositiveAtomic(p.rewardAtomic) ? `+${formatAtomic(p.rewardAtomic!, 4)}` : "—"}
                  </td>
                  <td className="tabular" style={{ color: isPositiveAtomic(p.outflowAtomic) ? "var(--bad)" : "var(--muted)" }}>
                    {isPositiveAtomic(p.outflowAtomic) ? `-${formatAtomic(p.outflowAtomic!, 4)}` : "—"}
                  </td>
                  <td className="tabular" style={{ color: "var(--muted)" }}>
                    {isPositiveAtomic(p.feeAtomic) || isPositiveAtomic(p.burnAtomic)
                      ? `${formatAtomic(p.feeAtomic ?? "0", 6)} / ${formatAtomic(p.burnAtomic ?? "0", 4)}`
                      : "—"}
                  </td>
                  <td className="tabular" style={{ color: p.deltaAtomic.startsWith("-") ? "var(--bad)" : "var(--ok)" }}>
                    {p.deltaAtomic.startsWith("-") ? "" : "+"}
                    {formatAtomic(p.deltaAtomic, 6)}
                  </td>
                  <td className="tabular">{formatAtomic(p.balanceAtomic, 6)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      ) : (
        <div className="wallet-chart-body" ref={svgWrapRef}>
          <div className="wallet-chart-yaxis tabular upow-no-select">
            <span>{formatCompactAxis(chartData.hi)}</span>
            <span>{formatCompactAxis(chartData.mid)}</span>
            <span>{formatCompactAxis(chartData.lo)}</span>
          </div>
          <div className="wallet-chart-plot">
            <svg
              viewBox={`0 0 ${chartData.w} ${chartData.h}`}
              preserveAspectRatio="none"
              style={{ width: "100%", height: 196, display: "block", cursor: "crosshair" }}
              onMouseMove={handlePointerMove}
              onMouseLeave={() => setHoverIdx(null)}
            >
              <defs>
                <linearGradient id="upowBalGradPos" x1="0" y1="0" x2="0" y2="1">
                  <stop offset="0%" stopColor="#f5a57a" stopOpacity="0.28" />
                  <stop offset="100%" stopColor="#f5a57a" stopOpacity="0.0" />
                </linearGradient>
                <linearGradient id="upowBalGradNeg" x1="0" y1="0" x2="0" y2="1">
                  <stop offset="0%" stopColor="#f87171" stopOpacity="0.26" />
                  <stop offset="100%" stopColor="#f87171" stopOpacity="0.0" />
                </linearGradient>
              </defs>

              {/* Subtle horizontal reference gridlines */}
              <line x1={0} x2={chartData.w} y1={chartData.padTop} y2={chartData.padTop} stroke="rgba(255,255,255,0.06)" strokeWidth="1" />
              <line x1={0} x2={chartData.w} y1={chartData.padTop + chartData.plotH / 2} y2={chartData.padTop + chartData.plotH / 2} stroke="rgba(255,255,255,0.06)" strokeDasharray="4 4" strokeWidth="1" />
              <line x1={0} x2={chartData.w} y1={chartData.h - chartData.padBottom} y2={chartData.h - chartData.padBottom} stroke="rgba(255,255,255,0.08)" strokeWidth="1" />

              <path d={chartData.areaPath} fill={`url(#${gradId})`} />
              <path
                d={chartData.linePath}
                fill="none"
                stroke={strokeColor}
                strokeWidth="2.4"
                strokeLinejoin="round"
                strokeLinecap="round"
                vectorEffect="non-scaling-stroke"
              />

              {hoveredPoint && (
                <>
                  <line
                    x1={hoveredPoint.x}
                    x2={hoveredPoint.x}
                    y1={chartData.padTop}
                    y2={chartData.h - chartData.padBottom}
                    stroke="rgba(255,255,255,0.28)"
                    strokeDasharray="3 3"
                    strokeWidth="1"
                    vectorEffect="non-scaling-stroke"
                  />
                  <circle
                    cx={hoveredPoint.x}
                    cy={hoveredPoint.y}
                    r="10"
                    fill={strokeColor}
                    fillOpacity="0.18"
                  />
                  <circle
                    cx={hoveredPoint.x}
                    cy={hoveredPoint.y}
                    r="4.5"
                    fill="#0d1117"
                    stroke={strokeColor}
                    strokeWidth="2.2"
                  />
                </>
              )}
              {!hoveredPoint && chartData.coords.length === 1 && (
                <circle
                  cx={chartData.coords[0].x}
                  cy={chartData.coords[0].y}
                  r="4.5"
                  fill={strokeColor}
                />
              )}
            </svg>

            {/* Floating Interactive Tooltip */}
            {hoveredPoint && (
              <div
                className="wallet-chart-tooltip"
                style={{
                  left: hoveredPoint.pctX > 58 ? undefined : `calc(${hoveredPoint.pctX}% + 12px)`,
                  right: hoveredPoint.pctX > 58 ? `calc(${100 - hoveredPoint.pctX}% + 12px)` : undefined,
                  top: Math.max(4, Math.min(82, hoveredPoint.pctY * 1.4 - 18)),
                }}
              >
                <div className="wallet-tt-head">
                  <span>
                    {hoveredPoint.kind === "carry_forward"
                      ? "Carry-forward Anchor"
                      : `Block #${hoveredPoint.height.toLocaleString("en-US")}`}
                  </span>
                  {hoveredPoint.txCount && hoveredPoint.txCount > 1 ? (
                    <span className="wallet-tt-badge">{hoveredPoint.txCount} txs</span>
                  ) : null}
                </div>
                <div className="wallet-tt-time">
                  {new Date(hoveredPoint.timestampUnix * 1000).toLocaleString()}
                </div>
                <div className="wallet-tt-row">
                  <span>Balance</span>
                  <strong className="tabular">{formatAtomic(hoveredPoint.balanceAtomic, 6)} UPOW</strong>
                </div>
                <div className="wallet-tt-row">
                  <span>Net Change</span>
                  <strong
                    className="tabular"
                    style={{
                      color:
                        hoveredPoint.deltaAtomic === "0"
                          ? "var(--muted)"
                          : hoveredPoint.deltaAtomic.startsWith("-")
                            ? "var(--bad)"
                            : "var(--ok)",
                    }}
                  >
                    {hoveredPoint.deltaAtomic.startsWith("-") || hoveredPoint.deltaAtomic === "0" ? "" : "+"}
                    {formatAtomic(hoveredPoint.deltaAtomic, 6)} UPOW
                  </strong>
                </div>
                {isPositiveAtomic(hoveredPoint.inflowAtomic) && (
                  <div className="wallet-tt-row">
                    <span>Inflow</span>
                    <span className="tabular" style={{ color: "var(--ok)" }}>
                      +{formatAtomic(hoveredPoint.inflowAtomic!, 6)} UPOW
                    </span>
                  </div>
                )}
                {isPositiveAtomic(hoveredPoint.rewardAtomic) && (
                  <div className="wallet-tt-row">
                    <span>Mining Reward</span>
                    <span className="tabular" style={{ color: "var(--ok)" }}>
                      +{formatAtomic(hoveredPoint.rewardAtomic!, 6)} UPOW
                    </span>
                  </div>
                )}
                {isPositiveAtomic(hoveredPoint.outflowAtomic) && (
                  <div className="wallet-tt-row">
                    <span>Outflow</span>
                    <span className="tabular" style={{ color: "var(--bad)" }}>
                      -{formatAtomic(hoveredPoint.outflowAtomic!, 6)} UPOW
                    </span>
                  </div>
                )}
                {isPositiveAtomic(hoveredPoint.feeAtomic) && (
                  <div className="wallet-tt-row">
                    <span>Fee</span>
                    <span className="tabular" style={{ color: "var(--muted)" }}>
                      -{formatAtomic(hoveredPoint.feeAtomic!, 8)} UPOW
                    </span>
                  </div>
                )}
                {isPositiveAtomic(hoveredPoint.burnAtomic) && (
                  <div className="wallet-tt-row">
                    <span>Burn</span>
                    <span className="tabular" style={{ color: "var(--warn)" }}>
                      -{formatAtomic(hoveredPoint.burnAtomic!, 6)} UPOW
                    </span>
                  </div>
                )}
              </div>
            )}

            <div className="wallet-chart-xaxis tabular upow-no-select">
              <span>{new Date(chartData.coords[0].timestampUnix * 1000).toLocaleDateString()}</span>
              <span>{new Date(chartData.coords[chartData.coords.length - 1].timestampUnix * 1000).toLocaleDateString()}</span>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
