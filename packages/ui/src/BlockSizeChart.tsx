import React, { useMemo, useState } from "react";
import { Table } from "./icons";

export interface ChartPoint {
  height: number;
  bytes: number | null;
  txCount?: number | null;
  timestamp?: number | null;
  utilizationPct?: number | null;
}

const MAX_BLOCK_BYTES = 8_388_608;

function formatSizeShort(bytes: number | null): string {
  if (bytes === null || !Number.isFinite(bytes)) return "Unavailable";
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MiB`;
}

export function BlockSizeChart({
  points,
  onSelectHeight,
  title = "Recent Block Sizes",
}: {
  points: ChartPoint[];
  onSelectHeight?: (height: number) => void;
  title?: string;
}) {
  const [activeIdx, setActiveIdx] = useState<number | null>(null);
  const [showTable, setShowTable] = useState(false);

  const ordered = useMemo(() => [...points].sort((a, b) => a.height - b.height), [points]);
  const maxBytes = useMemo(
    () => Math.max(1024, ...ordered.map((p) => p.bytes ?? 0)),
    [ordered]
  );

  if (!ordered.length) {
    return (
      <div className="upow-card">
        <div style={{ fontWeight: 600, fontSize: 14, marginBottom: 4 }}>{title}</div>
        <div style={{ color: "var(--muted)", fontSize: 13 }}>No block size samples yet.</div>
      </div>
    );
  }

  const selected =
    activeIdx !== null && ordered[activeIdx] ? ordered[activeIdx] : ordered[ordered.length - 1];
  const capPct =
    selected.utilizationPct ??
    (selected.bytes !== null ? Number(((selected.bytes * 100) / MAX_BLOCK_BYTES).toFixed(2)) : null);

  return (
    <div className="upow-card" aria-label="Interactive recent block size chart versus 8 MiB limit">
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8, flexWrap: "wrap", marginBottom: 10 }}>
        <div>
          <div style={{ fontWeight: 600, fontSize: 14 }}>{title}</div>
          <div style={{ fontSize: 12, color: "var(--muted)" }}>
            Heights {ordered[0].height.toLocaleString("en-US")} – {ordered[ordered.length - 1].height.toLocaleString("en-US")} · Limit 8 MiB
          </div>
        </div>
        <button
          type="button"
          className="upow-btn sm ghost"
          aria-pressed={showTable}
          onClick={() => setShowTable((v) => !v)}
        >
          <Table size={14} />
          {showTable ? "Chart View" : "Table View"}
        </button>
      </div>

      {/* Selected / Hovered Inspector Bar */}
      <div
        style={{
          display: "flex",
          flexWrap: "wrap",
          gap: "8px 16px",
          alignItems: "center",
          fontSize: 12,
          padding: "8px 10px",
          borderRadius: 7,
          background: "var(--surface-2)",
          marginBottom: 12,
        }}
      >
        <span className="tabular">
          <strong style={{ color: "var(--muted)" }}>Block:</strong> #{selected.height.toLocaleString("en-US")}
        </span>
        <span className="tabular">
          <strong style={{ color: "var(--muted)" }}>Size:</strong> {formatSizeShort(selected.bytes)}
        </span>
        <span className="tabular">
          <strong style={{ color: "var(--muted)" }}>Used:</strong> {capPct !== null ? `${capPct}% of 8 MiB` : "—"}
        </span>
        {selected.txCount !== undefined && selected.txCount !== null && (
          <span className="tabular">
            <strong style={{ color: "var(--muted)" }}>Txs:</strong> {selected.txCount}
          </span>
        )}
        {selected.timestamp ? (
          <span className="tabular" style={{ color: "var(--muted)" }}>
            {new Date(selected.timestamp * 1000).toLocaleString()}
          </span>
        ) : null}
        {onSelectHeight && (
          <button
            type="button"
            className="upow-btn sm"
            style={{ marginLeft: "auto" }}
            onClick={() => onSelectHeight(selected.height)}
          >
            Inspect Block
          </button>
        )}
      </div>

      {showTable ? (
        <div className="upow-table-wrap">
          <table className="upow-table">
            <thead>
              <tr>
                <th>Height</th>
                <th>Size</th>
                <th>Limit %</th>
                <th>Transactions</th>
              </tr>
            </thead>
            <tbody>
              {[...ordered].reverse().map((p) => {
                const pct =
                  p.utilizationPct ??
                  (p.bytes !== null ? Number(((p.bytes * 100) / MAX_BLOCK_BYTES).toFixed(2)) : null);
                return (
                  <tr key={p.height}>
                    <td className="tabular">
                      {onSelectHeight ? (
                        <button
                          type="button"
                          className="upow-btn sm ghost"
                          style={{ padding: "2px 4px", minHeight: 24, color: "var(--accent-strong)" }}
                          onClick={() => onSelectHeight(p.height)}
                        >
                          #{p.height.toLocaleString("en-US")}
                        </button>
                      ) : (
                        `#${p.height.toLocaleString("en-US")}`
                      )}
                    </td>
                    <td className="tabular">{formatSizeShort(p.bytes)}</td>
                    <td className="tabular">{pct !== null ? `${pct}%` : "—"}</td>
                    <td className="tabular">{p.txCount ?? "—"}</td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      ) : (
        <div style={{ display: "flex", gap: 8, alignItems: "stretch" }}>
          {/* Y-axis scale */}
          <div
            style={{
              display: "flex",
              flexDirection: "column",
              justifyContent: "space-between",
              fontSize: 11,
              color: "var(--muted)",
              paddingBottom: 20,
              minWidth: 52,
              textAlign: "right",
            }}
            className="tabular upow-no-select"
            aria-hidden="true"
          >
            <span>{formatSizeShort(maxBytes)}</span>
            <span>{formatSizeShort(Math.round(maxBytes / 2))}</span>
            <span>0 B</span>
          </div>

          <div style={{ flex: 1, minWidth: 0, overflowX: "auto", scrollbarWidth: "thin" }}>
            <div style={{ width: "100%", minWidth: ordered.length * 27 + 6 }}>
            <div
              style={{
                display: "flex",
                alignItems: "flex-end",
                gap: 3,
                height: 132,
                borderBottom: "1px solid var(--line)",
                borderLeft: "1px solid var(--line)",
                paddingLeft: 4,
                paddingRight: 2,
                position: "relative",
              }}
              role="group"
              aria-label="Recent block size bars"
            >
              {ordered.map((p, idx) => {
                const missing = p.bytes === null;
                const pct = missing ? 12 : Math.max(8, Math.round(((p.bytes ?? 0) / maxBytes) * 100));
                const isSelected = selected.height === p.height;
                const aria = missing
                  ? `Block ${p.height}: size unavailable`
                  : `Block ${p.height}: ${formatSizeShort(p.bytes)}`;
                return (
                  <button
                    key={p.height}
                    type="button"
                    aria-pressed={isSelected}
                    aria-label={aria}
                    onMouseEnter={() => setActiveIdx(idx)}
                    onFocus={() => setActiveIdx(idx)}
                    onClick={() => {
                      setActiveIdx(idx);
                      onSelectHeight?.(p.height);
                    }}
                    style={{
                      flex: "1 0 24px",
                      minWidth: 24,
                      height: "100%",
                      display: "flex",
                      alignItems: "flex-end",
                      border: "none",
                      background: "transparent",
                      padding: 0,
                      cursor: "pointer",
                    }}
                  >
                    <span
                      style={{
                        display: "block",
                        width: "100%",
                        height: "100%",
                        borderRadius: "4px 4px 0 0",
                        background: missing
                          ? "var(--line)"
                          : isSelected
                            ? "var(--accent-strong)"
                            : "var(--accent)",
                        opacity: missing ? 0.4 : isSelected ? 1 : 0.72,
                        transform: `scaleY(${pct / 100})`,
                        transformOrigin: "bottom center",
                        transition: "transform 160ms ease, opacity 120ms ease",
                      }}
                    />
                  </button>
                );
              })}
            </div>
            {/* X-axis labels */}
            <div
              style={{
                display: "flex",
                justifyContent: "space-between",
                fontSize: 11,
                color: "var(--muted)",
                marginTop: 5,
                paddingLeft: 4,
              }}
              className="tabular upow-no-select"
              aria-hidden="true"
            >
              <span>#{ordered[0].height.toLocaleString("en-US")}</span>
              <span>#{ordered[Math.floor(ordered.length / 2)].height.toLocaleString("en-US")}</span>
              <span>#{ordered[ordered.length - 1].height.toLocaleString("en-US")}</span>
            </div>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
