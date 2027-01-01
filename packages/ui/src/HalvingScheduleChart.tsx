import React, { useMemo, useState } from "react";
import { halvingScheduleState, formatCountdown } from "@upow/network-model";

export function HalvingScheduleChart({
  currentHeight,
  observedAvgBlockSecs,
}: {
  currentHeight: bigint;
  observedAvgBlockSecs?: number | null;
}) {
  const sched = useMemo(
    () => halvingScheduleState(currentHeight, observedAvgBlockSecs),
    [currentHeight, observedAvgBlockSecs]
  );
  const [selectedEra, setSelectedEra] = useState<number>(sched.currentEraIndex);
  const era = sched.eras[selectedEra] ?? sched.eras[sched.currentEraIndex];
  const hasObserved =
    typeof observedAvgBlockSecs === "number" &&
    Number.isFinite(observedAvgBlockSecs) &&
    observedAvgBlockSecs > 0;

  const pctDone = Math.round(sched.progress * 1000) / 10;

  // SVG step-line geometry (explicit 700x180 box -> zero CLS)
  const svgW = 700;
  const svgH = 180;
  const padL = 48;
  const padR = 16;
  const padT = 18;
  const padB = 34;
  const plotW = svgW - padL - padR;
  const plotH = svgH - padT - padB;
  const eraCount = sched.eras.length;
  const colW = plotW / eraCount;
  const maxRate = 1000;

  const yFor = (reward: bigint) => padT + plotH - (Number(reward) / maxRate) * plotH;

  const areaPath = useMemo(() => {
    const pts: string[] = [`M ${padL} ${padT + plotH}`];
    sched.eras.forEach((e, i) => {
      const x0 = padL + i * colW;
      const x1 = x0 + colW;
      const y = yFor(e.rewardUpow);
      pts.push(`L ${x0.toFixed(1)} ${y.toFixed(1)} L ${x1.toFixed(1)} ${y.toFixed(1)}`);
    });
    pts.push(`L ${(padL + plotW).toFixed(1)} ${padT + plotH} Z`);
    return pts.join(" ");
  }, [sched.eras]);

  const stepLinePath = useMemo(() => {
    return sched.eras
      .map((e, i) => {
        const x0 = padL + i * colW;
        const x1 = x0 + colW;
        const y = yFor(e.rewardUpow);
        return `${i === 0 ? "M" : "L"} ${x0.toFixed(1)} ${y.toFixed(1)} L ${x1.toFixed(1)} ${y.toFixed(1)}`;
      })
      .join(" ");
  }, [sched.eras]);

  const etaLabel = sched.tailActive
    ? "No further scheduled reductions"
    : hasObserved
      ? `${formatCountdown(sched.remainingBlocks, observedAvgBlockSecs!)} (observed recent)`
      : `${formatCountdown(sched.remainingBlocks)} (target 120s)`;

  return (
    <div className="upow-card" aria-label="Reward Schedule stepped block reward timeline and era table" style={{ display: "grid", gap: 14 }}>
      {/* Header + Active Era Summary Strip */}
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "flex-start", gap: 12, flexWrap: "wrap" }}>
        <div>
          <div style={{ fontWeight: 600, fontSize: 15 }}>Reward Schedule (smooth-6y-annual)</div>
          <div style={{ fontSize: 12, color: "var(--muted)", marginTop: 2 }}>
            Height-based subsidy reductions every 262,980 blocks · 1,000 → 700 → 500 → 350 → 240 → 160 → permanent 100 UPOW/block.
          </div>
        </div>
        <div className="tabular" style={{ textAlign: "right", fontSize: 12 }}>
          <div style={{ color: "var(--muted)" }}>Active Block #{sched.height.toLocaleString("en-US")}</div>
          <div style={{ fontSize: 18, fontWeight: 700, color: "var(--ok)" }}>
            {sched.currentSubsidyUpow.toLocaleString("en-US")} UPOW
            <span style={{ fontSize: 11, fontWeight: 500, color: "var(--muted)" }}> / block</span>
          </div>
        </div>
      </div>

      {/* Summary metrics */}
      <div
        className="upow-metric-grid"
        style={{ gridTemplateColumns: "repeat(auto-fit, minmax(150px, 1fr))", gap: 10 }}
      >
        <div style={{ background: "var(--surface-2)", borderRadius: 8, padding: "10px 12px" }}>
          <div style={{ fontSize: 11, color: "var(--muted)", textTransform: "uppercase", letterSpacing: "0.04em" }}>
            Active Era
          </div>
          <div className="tabular" style={{ fontSize: 15, fontWeight: 650, color: "var(--ok)", marginTop: 2 }}>
            {sched.eras[sched.currentEraIndex]?.label}
          </div>
        </div>
        <div style={{ background: "var(--surface-2)", borderRadius: 8, padding: "10px 12px" }}>
          <div style={{ fontSize: 11, color: "var(--muted)", textTransform: "uppercase", letterSpacing: "0.04em" }}>
            Next Reduction
          </div>
          <div className="tabular" style={{ fontSize: 15, fontWeight: 650, marginTop: 2 }}>
            {sched.tailActive
              ? "None"
              : `#${sched.nextReductionHeight?.toLocaleString("en-US")}`}
          </div>
        </div>
        <div style={{ background: "var(--surface-2)", borderRadius: 8, padding: "10px 12px" }}>
          <div style={{ fontSize: 11, color: "var(--muted)", textTransform: "uppercase", letterSpacing: "0.04em" }}>
            Blocks Remaining
          </div>
          <div className="tabular" style={{ fontSize: 15, fontWeight: 650, marginTop: 2 }}>
            {sched.tailActive
              ? "Permanent tail"
              : sched.remainingBlocks?.toLocaleString("en-US")}
          </div>
        </div>
        <div style={{ background: "var(--surface-2)", borderRadius: 8, padding: "10px 12px" }}>
          <div style={{ fontSize: 11, color: "var(--muted)", textTransform: "uppercase", letterSpacing: "0.04em" }}>
            Est. Time Remaining
          </div>
          <div className="tabular" style={{ fontSize: 13.5, fontWeight: 650, marginTop: 3 }}>
            {etaLabel}
          </div>
        </div>
      </div>

      {/* Active era progress bar */}
      <div>
        <div style={{ display: "flex", justifyContent: "space-between", fontSize: 12, marginBottom: 5, gap: 8, flexWrap: "wrap" }}>
          <span style={{ color: "var(--muted)" }}>
            {sched.tailActive
              ? "Permanent tail reward active (100 UPOW/block)"
              : `Progress in ${sched.eras[sched.currentEraIndex]?.label} (#${sched.eraStartHeight.toLocaleString("en-US")} – #${sched.eraEndHeight?.toLocaleString("en-US")})`}
          </span>
          <span className="tabular" style={{ color: "var(--ink)" }}>
            {sched.tailActive ? "No further scheduled reductions" : `${pctDone}% complete`}
          </span>
        </div>
        <div
          style={{ height: 7, borderRadius: 999, background: "var(--surface-3)", overflow: "hidden" }}
          role="progressbar"
          aria-valuenow={Math.round(pctDone)}
          aria-valuemin={0}
          aria-valuemax={100}
          aria-label="Progress within active reward era"
        >
          <div
            style={{
              width: "100%",
              height: "100%",
              background: "var(--ok)",
              transform: `scaleX(${Math.max(0, Math.min(1, sched.progress))})`,
              transformOrigin: "left center",
              transition: "transform 240ms ease",
            }}
          />
        </div>
      </div>

      {/* Interactive Stepped SVG Timeline */}
      <div>
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", fontSize: 11.5, color: "var(--muted)", marginBottom: 6, flexWrap: "wrap", gap: 8 }}>
          <span>Select an era (click, tap, hover, or Tab + Enter):</span>
          <span style={{ display: "inline-flex", gap: 12, alignItems: "center" }}>
            <span style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
              <span aria-hidden="true" style={{ width: 9, height: 9, borderRadius: 2, background: "var(--ok)", display: "inline-block" }} />
              Active era
            </span>
            <span style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
              <span aria-hidden="true" style={{ width: 9, height: 9, borderRadius: 2, border: "2px solid var(--accent-strong)", display: "inline-block" }} />
              Selected era
            </span>
          </span>
        </div>

        <svg
          viewBox={`0 0 ${svgW} ${svgH}`}
          width={svgW}
          height={svgH}
          role="group"
          aria-label="Interactive stepped block reward timeline across all 7 eras"
          style={{ width: "100%", height: "auto", display: "block", background: "var(--surface-2)", borderRadius: 8 }}
        >
          {/* Horizontal reference gridlines */}
          {[0, 250, 500, 750, 1000].map((v) => {
            const gy = yFor(BigInt(v));
            return (
              <g key={v}>
                <line x1={padL} y1={gy} x2={svgW - padR} y2={gy} stroke="var(--line-subtle)" strokeWidth="1" />
                <text x={padL - 7} y={gy + 4} textAnchor="end" fill="#a8afba" fontSize="10" fontFamily="ui-monospace,monospace">
                  {v}
                </text>
              </g>
            );
          })}

          {/* Shaded area */}
          <path d={areaPath} fill="#e59a72" fillOpacity="0.12" />

          {/* Interactive era bands */}
          {sched.eras.map((e, i) => {
            const x0 = padL + i * colW;
            const yTop = yFor(e.rewardUpow);
            const bandH = padT + plotH - yTop;
            const isActive = e.eraIndex === sched.currentEraIndex;
            const isSelected = e.eraIndex === selectedEra;
            return (
              <g
                key={e.eraIndex}
                role="button"
                tabIndex={0}
                aria-pressed={isSelected}
                aria-label={`${e.label}: ${e.rewardUpow.toLocaleString("en-US")} UPOW per block${isActive ? " (active era)" : ""}`}
                style={{ cursor: "pointer", outline: "none" }}
                onClick={() => setSelectedEra(e.eraIndex)}
                onMouseEnter={() => setSelectedEra(e.eraIndex)}
                onFocus={() => setSelectedEra(e.eraIndex)}
                onKeyDown={(ev) => {
                  if (ev.key === "Enter" || ev.key === " ") {
                    ev.preventDefault();
                    setSelectedEra(e.eraIndex);
                  } else if (ev.key === "ArrowRight") {
                    ev.preventDefault();
                    setSelectedEra(Math.min(eraCount - 1, e.eraIndex + 1));
                  } else if (ev.key === "ArrowLeft") {
                    ev.preventDefault();
                    setSelectedEra(Math.max(0, e.eraIndex - 1));
                  }
                }}
              >
                {/* Invisible hit target covering full column */}
                <rect x={x0} y={padT} width={colW} height={plotH} fill="transparent" />
                <rect
                  x={x0 + 2}
                  y={yTop}
                  width={Math.max(4, colW - 4)}
                  height={Math.max(2, bandH)}
                  rx={3}
                  fill={isActive ? "#55c48c" : isSelected ? "#ffb38b" : "#3a4250"}
                  fillOpacity={isActive ? 0.34 : isSelected ? 0.28 : 0.22}
                  stroke={isSelected ? "#ffb38b" : isActive ? "#55c48c" : "transparent"}
                  strokeWidth={isSelected ? 2 : 1.5}
                />
                {/* Active marker dot */}
                {isActive && (
                  <circle cx={x0 + colW / 2} cy={yTop} r={5} fill="#55c48c" stroke="#0e1013" strokeWidth={1.5} />
                )}
                {/* Value label above step */}
                <text
                  x={x0 + colW / 2}
                  y={Math.max(12, yTop - 6)}
                  textAnchor="middle"
                  fill={isActive ? "#55c48c" : isSelected ? "#ffb38b" : "#dcdad3"}
                  fontSize="10.5"
                  fontWeight={isActive || isSelected ? 700 : 500}
                  fontFamily="ui-monospace,monospace"
                >
                  {e.rewardUpow.toLocaleString("en-US")}
                </text>
                {/* X-axis era label */}
                <text
                  x={x0 + colW / 2}
                  y={svgH - 12}
                  textAnchor="middle"
                  fill={isActive ? "#55c48c" : isSelected ? "#ffb38b" : "#a8afba"}
                  fontSize="10"
                  fontWeight={isActive ? 700 : 500}
                >
                  {e.isPermanent ? "Tail" : `Era ${e.eraIndex + 1}`}
                </text>
              </g>
            );
          })}

          {/* Crisp stepped outline */}
          <path d={stepLinePath} fill="none" stroke="#ffb38b" strokeWidth="2" pointerEvents="none" />
        </svg>
      </div>

      {/* Selected Era Inspector */}
      <div
        style={{
          display: "flex",
          flexWrap: "wrap",
          gap: "6px 18px",
          padding: "8px 12px",
          background: "var(--surface-2)",
          borderRadius: 7,
          fontSize: 12,
        }}
      >
        <span>
          <strong style={{ color: "var(--accent-strong)" }}>Selected: {era.label}</strong>
          {era.eraIndex === sched.currentEraIndex && (
            <span style={{ color: "var(--ok)", marginLeft: 6, fontWeight: 600 }}>(Active)</span>
          )}
        </span>
        <span className="tabular">
          <strong style={{ color: "var(--muted)" }}>Heights:</strong> #{era.startHeight.toLocaleString("en-US")}
          {era.endHeight !== null ? ` – #${era.endHeight.toLocaleString("en-US")}` : "+"}
        </span>
        <span className="tabular">
          <strong style={{ color: "var(--muted)" }}>Subsidy:</strong> {era.rewardUpow.toLocaleString("en-US")} UPOW/block
        </span>
        <span className="tabular">
          <strong style={{ color: "var(--muted)" }}>Change:</strong>{" "}
          {era.reductionPct !== null && era.reductionFromPrevUpow !== null
            ? `−${era.reductionFromPrevUpow.toLocaleString("en-US")} UPOW (−${era.reductionPct.toFixed(1)}% reward reduction)`
            : "Launch (zero premine)"}
        </span>
      </div>

      {/* Compact 7-era table (all 7 eras, no pagination) */}
      <div className="upow-table-wrap" role="region" aria-label="Reward schedule era table" tabIndex={0}>
        <table className="upow-table" style={{ fontSize: 12.5 }}>
          <thead>
            <tr>
              <th>Era</th>
              <th>Block Range</th>
              <th>Subsidy (UPOW/block)</th>
              <th>Change</th>
            </tr>
          </thead>
          <tbody>
            {sched.eras.map((e) => {
              const isActive = e.eraIndex === sched.currentEraIndex;
              const isSelected = e.eraIndex === selectedEra;
              const changeText =
                e.reductionPct === null
                  ? "Launch (zero premine)"
                  : e.isPermanent
                    ? `−${e.reductionPct.toFixed(1)}% reward reduction · Permanent tail`
                    : `−${e.reductionPct.toFixed(1)}% reward reduction`;
              return (
                <tr
                  key={e.eraIndex}
                  onClick={() => setSelectedEra(e.eraIndex)}
                  style={{
                    cursor: "pointer",
                    background: isSelected ? "rgba(255, 179, 139, 0.08)" : undefined,
                  }}
                >
                  <td style={{ whiteSpace: "nowrap", fontWeight: isActive ? 700 : 500, color: isActive ? "var(--ok)" : undefined }}>
                    {e.isPermanent ? "Permanent Tail" : e.label}
                    {isActive && <span style={{ marginLeft: 6, fontSize: 11, color: "var(--ok)" }}>● Active</span>}
                  </td>
                  <td className="tabular" style={{ whiteSpace: "nowrap" }}>
                    #{e.startHeight.toLocaleString("en-US")}
                    {e.endHeight !== null ? ` – #${e.endHeight.toLocaleString("en-US")}` : "+"}
                  </td>
                  <td className="tabular" style={{ fontWeight: 600 }}>
                    {e.rewardUpow.toLocaleString("en-US")}
                  </td>
                  <td className="tabular" style={{ color: "var(--muted)" }}>
                    {changeText}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>

      <div style={{ fontSize: 11.5, color: "var(--muted)" }}>
        Base subsidy is issued by consensus and is separate from transaction fees, which redistribute existing UPOW to the block miner.
        Transitions are strictly height-based; calendar times are estimates based on {hasObserved ? "observed recent block intervals" : "120s nominal target spacing"}.
      </div>
    </div>
  );
}
