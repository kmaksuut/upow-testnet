import React, { useMemo, useState } from "react";
import {
  formatDurationCompact,
  formatHashrateAuto,
  projectMiningRewards,
  type HashrateUnit,
  type NetworkPowerMode,
} from "@upow/network-model";
import { Calculator } from "./icons";

export function MiningCalculator({
  networkHashrateHps,
  networkState = "live",
  currentHeight,
  localMinerHps,
}: {
  networkHashrateHps: number | null;
  networkState?: "live" | "warming_up" | "estimating" | "no_recent_blocks" | "stale" | "unavailable";
  currentHeight: bigint;
  localMinerHps?: number | null;
}) {
  const [valueStr, setValueStr] = useState("50");
  const [unit, setUnit] = useState<HashrateUnit>("H/s");
  const [uptimePct, setUptimePct] = useState(100);
  const [mode, setMode] = useState<NetworkPowerMode>("additional");

  const parsedVal = Number(valueStr);
  const sliderMax = unit === "MH/s" ? 10 : unit === "kH/s" ? 100 : 1000;
  const sliderVal = Number.isFinite(parsedVal) ? Math.max(0, Math.min(sliderMax, parsedVal)) : 0;

  const projection = useMemo(
    () =>
      projectMiningRewards({
        hashrateValue: Number.isFinite(parsedVal) ? parsedVal : NaN,
        unit,
        networkHashrateHps,
        currentHeight,
        uptimePct,
        mode,
        networkState,
      }),
    [parsedVal, unit, networkHashrateHps, currentHeight, uptimePct, mode, networkState]
  );

  const handleUseMyHashrate = () => {
    if (localMinerHps === null || localMinerHps === undefined || !Number.isFinite(localMinerHps) || localMinerHps <= 0) {
      return;
    }
    if (localMinerHps >= 1_000_000) {
      setUnit("MH/s");
      setValueStr((localMinerHps / 1_000_000).toFixed(2));
    } else if (localMinerHps >= 1_000) {
      setUnit("kH/s");
      setValueStr((localMinerHps / 1_000).toFixed(2));
    } else {
      setUnit("H/s");
      setValueStr(localMinerHps.toFixed(2));
    }
  };

  const hasLocalHps = typeof localMinerHps === "number" && Number.isFinite(localMinerHps) && localMinerHps > 0;

  return (
    <div className="upow-card" aria-label="Mining Reward Calculator">
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8, marginBottom: 14 }}>
        <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <Calculator size={16} style={{ color: "var(--accent-strong)" }} />
          <div>
            <div style={{ fontWeight: 600, fontSize: 14 }}>Mining Calculator</div>
            <div style={{ fontSize: 12, color: "var(--muted)" }}>
              Estimates only — never starts mining or affects your device.
            </div>
          </div>
        </div>
        <button
          type="button"
          className="upow-btn sm"
          disabled={!hasLocalHps}
          onClick={handleUseMyHashrate}
          title={hasLocalHps ? `Read current telemetry (${formatHashrateAuto(localMinerHps)})` : "Local miner is not reporting active hashrate"}
        >
          Use My Hashrate
        </button>
      </div>

      <div
        style={{
          display: "grid",
          gridTemplateColumns: "repeat(auto-fit, minmax(190px, 1fr))",
          gap: 12,
          marginBottom: 14,
        }}
      >
        <div>
          <label className="upow-label" htmlFor="upow-calc-hr">Your Hashrate</label>
          <div style={{ display: "flex", gap: 6 }}>
            <input
              id="upow-calc-hr"
              type="number"
              min={0}
              step="any"
              className="upow-input tabular"
              value={valueStr}
              onChange={(e) => setValueStr(e.target.value)}
            />
            <select
              aria-label="Hashrate unit"
              className="upow-select"
              style={{ width: 92, flex: "none" }}
              value={unit}
              onChange={(e) => setUnit(e.target.value as HashrateUnit)}
            >
              <option value="H/s">H/s</option>
              <option value="kH/s">kH/s</option>
              <option value="MH/s">MH/s</option>
            </select>
          </div>
          <input
            aria-label="Hashrate slider"
            type="range"
            min={0}
            max={sliderMax}
            step={sliderMax / 200}
            value={sliderVal}
            onChange={(e) => setValueStr(e.target.value)}
            style={{ width: "100%", marginTop: 6, accentColor: "var(--accent-strong)" }}
          />
        </div>

        <div>
          <label className="upow-label" htmlFor="upow-calc-uptime">
            Uptime ({uptimePct}%)
          </label>
          <input
            id="upow-calc-uptime"
            type="number"
            min={0}
            max={100}
            className="upow-input tabular"
            value={uptimePct}
            onChange={(e) => setUptimePct(Math.max(0, Math.min(100, Number(e.target.value) || 0)))}
          />
          <input
            aria-label="Uptime slider"
            type="range"
            min={0}
            max={100}
            value={uptimePct}
            onChange={(e) => setUptimePct(Number(e.target.value))}
            style={{ width: "100%", marginTop: 6, accentColor: "var(--accent-strong)" }}
          />
        </div>

        <div>
          <label className="upow-label" htmlFor="upow-calc-mode">Network Power Mode</label>
          <select
            id="upow-calc-mode"
            className="upow-select"
            value={mode}
            onChange={(e) => setMode(e.target.value as NetworkPowerMode)}
          >
            <option value="additional">Add to current network</option>
            <option value="included">Included in current network</option>
          </select>
          <div style={{ fontSize: 11, color: "var(--muted)", marginTop: 6 }}>
            Current network est.: <span className="tabular">{formatHashrateAuto(networkHashrateHps)}</span>
          </div>
        </div>
      </div>

      {projection.status !== "ok" ? (
        <div
          style={{
            padding: "10px 12px",
            borderRadius: 7,
            background: "var(--surface-2)",
            color: "var(--muted)",
            fontSize: 13,
          }}
        >
          {projection.reason}
        </div>
      ) : (
        <>
          {projection.warning && (
            <div style={{ fontSize: 12, color: "var(--warn)", marginBottom: 10 }}>
              {projection.warning}
            </div>
          )}
          <div
            style={{
              display: "grid",
              gridTemplateColumns: "repeat(auto-fit, minmax(140px, 1fr))",
              gap: 10,
            }}
          >
            <div style={{ padding: "10px 12px", borderRadius: 7, background: "var(--surface-2)" }}>
              <div style={{ fontSize: 11, color: "var(--muted)" }}>Your Share</div>
              <div className="tabular" style={{ fontSize: 16, fontWeight: 650, marginTop: 2 }}>
                {(projection.share * 100).toFixed(2)}%
              </div>
            </div>
            <div style={{ padding: "10px 12px", borderRadius: 7, background: "var(--surface-2)" }}>
              <div style={{ fontSize: 11, color: "var(--muted)" }}>Est. Time to 1 Block</div>
              <div className="tabular" style={{ fontSize: 16, fontWeight: 650, marginTop: 2 }}>
                {formatDurationCompact(projection.expectedTimeToBlockSecs)}
              </div>
            </div>
            {[projection.horizons.day1, projection.horizons.day7, projection.horizons.day30].map((h) => (
              <div key={h.label} style={{ padding: "10px 12px", borderRadius: 7, background: "var(--surface-2)" }}>
                <div style={{ fontSize: 11, color: "var(--muted)" }}>
                  {h.label} Estimate{h.crossesHalving ? " *" : ""}
                </div>
                <div className="tabular" style={{ fontSize: 15, fontWeight: 650, marginTop: 2, color: "var(--accent-strong)" }}>
                  {h.expectedRewardUpow.toLocaleString("en-US", { maximumFractionDigits: 1 })} UPOW
                </div>
                <div className="tabular" style={{ fontSize: 11, color: "var(--muted)" }}>
                  ~{h.expectedBlocks.toFixed(2)} blocks
                </div>
              </div>
            ))}
          </div>
          <div style={{ fontSize: 11, color: "var(--muted)", marginTop: 10 }}>
            Based on 120s target block time, exact smooth-6y-annual reward schedule, and estimated network power. Actual rewards vary with luck and difficulty changes. Testnet units have no monetary value.
            {(projection.horizons.day1.crossesHalving ||
              projection.horizons.day7.crossesHalving ||
              projection.horizons.day30.crossesHalving) &&
              " * Window crosses a scheduled reward reduction; rewards are split precisely at the boundary height."}
          </div>
        </>
      )}
    </div>
  );
}
