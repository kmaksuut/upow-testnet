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

  const maxRate = 1000;
  const pctDone = Math.round(sched.progress * 1000) / 10;

  return (
    <div className="upow-card" aria-label="Reward Schedule stepped block reward chart">
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "flex-start", gap: 12, flexWrap: "wrap", marginBottom: 12 }}>
        <div>
          <div style={{ fontWeight: 600, fontSize: 14 }}>Reward Schedule</div>
          <div style={{ fontSize: 12, color: "var(--muted)", marginTop: 2 }}>
            Issuance and reward reductions · {sched.explanation}
          </div>
        </div>
        <div className="tabular" style={{ textAlign: "right", fontSize: 12 }}>
          <div style={{ color: "var(--muted)" }}>Current Block Reward</div>
          <div style={{ fontSize: 16, fontWeight: 650, color: "var(--accent-strong)" }}>
            {sched.currentSubsidyUpow.toLocaleString("en-US")} UPOW
          </div>
        </div>
      </div>

      {/* Stepped Era Bars */}
      <div
        style={{
          display: "grid",
          gridTemplateColumns: "repeat(7, minmax(0, 1fr))",
          gap: 6,
          alignItems: "end",
          height: 118,
          borderBottom: "1px solid var(--line)",
          paddingBottom: 2,
          marginBottom: 8,
        }}
        role="group"
        aria-label="Issuance and reward reduction eras"
      >
        {sched.eras.map((e) => {
          const hPct = Math.max(12, Math.round((Number(e.rewardUpow) / maxRate) * 100));
          const isCurrent = e.eraIndex === sched.currentEraIndex;
          const isSelected = e.eraIndex === selectedEra;
          return (
            <button
              key={e.eraIndex}
              type="button"
              aria-pressed={isSelected}
              onMouseEnter={() => setSelectedEra(e.eraIndex)}
              onFocus={() => setSelectedEra(e.eraIndex)}
              onClick={() => setSelectedEra(e.eraIndex)}
              aria-label={`${e.label}: ${e.rewardUpow.toLocaleString("en-US")} UPOW per block`}
              style={{
                height: "100%",
                display: "flex",
                flexDirection: "column",
                justifyContent: "flex-end",
                alignItems: "center",
                gap: 4,
                background: "transparent",
                border: "none",
                padding: 0,
                cursor: "pointer",
                minWidth: 0,
              }}
            >
              <span
                className="tabular"
                style={{
                  fontSize: 10,
                  color: isCurrent ? "var(--accent-strong)" : "var(--muted)",
                  fontWeight: isCurrent ? 700 : 500,
                  whiteSpace: "nowrap",
                  display: "inline-flex",
                  alignItems: "center",
                  gap: 4,
                }}
              >
                {isCurrent && (
                  <span
                    aria-hidden="true"
                    style={{
                      display: "inline-block",
                      width: 6,
                      height: 6,
                      borderRadius: "50%",
                      background: "var(--ok)",
                    }}
                  />
                )}
                {e.rewardUpow.toLocaleString("en-US")}
              </span>
              <span
                style={{
                  width: "100%",
                  height: "100%",
                  maxHeight: `${hPct}%`,
                  borderRadius: "5px 5px 0 0",
                  position: "relative",
                  background: isCurrent
                    ? "var(--accent-strong)"
                    : isSelected
                      ? "var(--accent)"
                      : "var(--surface-3)",
                  border: isCurrent || isSelected ? "1px solid var(--accent-strong)" : "1px solid var(--line)",
                  opacity: isCurrent ? 1 : isSelected ? 0.92 : 0.78,
                  transition: "opacity 140ms ease, transform 140ms ease",
                  transform: isSelected ? "scaleY(1.02)" : "scaleY(1)",
                  transformOrigin: "bottom",
                }}
              />
            </button>
          );
        })}
      </div>

      {/* Labels row */}
      <div
        style={{
          display: "grid",
          gridTemplateColumns: "repeat(7, minmax(0, 1fr))",
          gap: 6,
          fontSize: 10,
          color: "var(--muted)",
          textAlign: "center",
          marginBottom: 12,
        }}
        className="upow-no-select"
      >
        {sched.eras.map((e) => (
          <span
            key={e.eraIndex}
            style={{
              color: e.eraIndex === sched.currentEraIndex ? "var(--ok)" : undefined,
              fontWeight: e.eraIndex === sched.currentEraIndex ? 600 : undefined,
              overflow: "hidden",
              textOverflow: "ellipsis",
              whiteSpace: "nowrap",
            }}
          >
            {e.eraIndex === sched.currentEraIndex ? "You are here" : e.isPermanent ? "Permanent" : `Step ${e.eraIndex + 1}`}
          </span>
        ))}
      </div>

      {/* Progress to Next Reward Change */}
      <div style={{ marginBottom: 12 }}>
        <div style={{ display: "flex", justifyContent: "space-between", fontSize: 12, marginBottom: 5, gap: 8, flexWrap: "wrap" }}>
          <span style={{ color: "var(--muted)" }}>
            {sched.tailActive
              ? "Permanent block reward active (100 UPOW/block)"
              : `Next Reward Change at block #${sched.nextReductionHeight?.toLocaleString("en-US")}`}
          </span>
          <span className="tabular" style={{ color: "var(--ink)" }}>
            {sched.tailActive
              ? "No further reduction"
              : `${sched.remainingBlocks?.toLocaleString("en-US")} blocks left · ${formatCountdown(sched.remainingBlocks, observedAvgBlockSecs ?? undefined)} (${pctDone}%)`}
          </span>
        </div>
        <div
          style={{
            height: 6,
            borderRadius: 999,
            background: "var(--surface-3)",
            overflow: "hidden",
          }}
          role="progressbar"
          aria-valuenow={Math.round(pctDone)}
          aria-valuemin={0}
          aria-valuemax={100}
          aria-label="Progress toward next reward reduction"
        >
          <div
            style={{
              width: "100%",
              height: "100%",
              background: sched.tailActive ? "var(--ok)" : "var(--accent-strong)",
              transform: `scaleX(${Math.max(0, Math.min(1, sched.progress))})`,
              transformOrigin: "left center",
              transition: "transform 240ms ease",
            }}
          />
        </div>
      </div>

      {/* Selected Era Inspector */}
      <div
        style={{
          display: "flex",
          flexWrap: "wrap",
          gap: "8px 18px",
          padding: "8px 10px",
          background: "var(--surface-2)",
          borderRadius: 7,
          fontSize: 12,
        }}
      >
        <span>
          <strong style={{ color: "var(--muted)" }}>{era.label}:</strong>{" "}
          <span className="tabular">
            #{era.startHeight.toLocaleString("en-US")}
            {era.endHeight !== null ? ` – #${era.endHeight.toLocaleString("en-US")}` : "+"}
          </span>
        </span>
        <span className="tabular">
          <strong style={{ color: "var(--muted)" }}>Reward:</strong> {era.rewardUpow.toLocaleString("en-US")} UPOW
        </span>
        {era.reductionPct !== null && era.reductionFromPrevUpow !== null ? (
          <span className="tabular">
            <strong style={{ color: "var(--muted)" }}>Reduction:</strong> −{era.reductionFromPrevUpow.toLocaleString("en-US")} UPOW (−{era.reductionPct}%)
          </span>
        ) : (
          <span style={{ color: "var(--muted)" }}>Launch block reward (zero premine)</span>
        )}
      </div>
    </div>
  );
}
