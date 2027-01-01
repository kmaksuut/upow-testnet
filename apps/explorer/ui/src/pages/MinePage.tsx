import React from "react";
import { computeShortWindowHashrate, normalizeHashrate, t } from "@upow/network-model";
import { MetricCard, MiningCalculator } from "@upow/ui";
import type { DashboardResponse } from "../types";
import { formatBlockAge, isValidUt21Fallback } from "../routes";

interface MinePageProps {
  dash: DashboardResponse | null;
  minerActive: boolean;
  minerState: string;
  minerAddr: string;
  setMinerAddr: (v: string) => void;
  minerDuty: number;
  setMinerDuty: (v: number) => void;
  minerConsent: boolean;
  setMinerConsent: (v: boolean) => void;
  pauseWhenHidden: boolean;
  setPauseWhenHidden: (v: boolean) => void;
  minerStats: {
    height: number;
    attempts: number;
    hps: number;
    wins: number;
    stale: number;
    lastError: string;
  };
  addrCheckMsg: string;
  setAddrCheckMsg: (v: string) => void;
  onStart: () => void;
  onStop: () => void;
  onNavigate: (path: string) => void;
}

export default function MinePage({
  dash,
  minerActive,
  minerState,
  minerAddr,
  setMinerAddr,
  minerDuty,
  setMinerDuty,
  minerConsent,
  setMinerConsent,
  pauseWhenHidden,
  setPauseWhenHidden,
  minerStats,
  addrCheckMsg,
  setAddrCheckMsg,
  onStart,
  onStop,
  onNavigate,
}: MinePageProps) {
  const shortHr = React.useMemo(() => {
    if (dash?.short_window_hashrate) return dash.short_window_hashrate;
    const samples = (dash?.blocks ?? [])
      .filter((b) => typeof b.work === "string" && /^[0-9a-f]+$/i.test(b.work))
      .map((b) => ({ height: b.height, timestamp: b.time, cumWork: BigInt("0x" + b.work) }));
    const res = computeShortWindowHashrate(samples, dash?.updated ?? Math.floor(Date.now() / 1000));
    return {
      display_state: res.displayState,
      estimated_hps: res.estimatedHps,
      interval_count: res.intervalCount,
      elapsed_seconds: res.elapsedSeconds,
      avg_block_seconds: res.avgBlockSeconds,
      tip_age_secs: res.tipAgeSecs,
      scope_note: res.scopeNote,
    };
  }, [dash]);

  const diagHr = React.useMemo(() => normalizeHashrate(dash?.network_hashrate), [dash]);
  const activeHeight = BigInt(dash?.active?.height ?? 0);

  return (
    <section className="section" aria-labelledby="mine-heading">
      <h1 id="mine-heading" tabIndex={-1} style={{ marginTop: 0, fontSize: 28 }}>
        Mine &amp; Reward Calculator
      </h1>
      <p style={{ color: "var(--muted)", fontSize: 14, maxWidth: "70ch", marginTop: 0 }}>
        Estimates are read-only and never start a worker. Browser solo mining runs Argon2d WebAssembly
        (<strong>128 MiB RAM per worker</strong>) in this tab only after explicit consent. Expect CPU usage,
        battery drain, and heat. Testnet units carry zero monetary value.
      </p>

      <div className="mine-workspace-grid">
        <div style={{ minWidth: 0, display: "grid", gap: 8, alignContent: "start" }}>
          <h2 style={{ fontSize: 18, margin: 0 }}>Mining Calculator</h2>
          <MiningCalculator
            networkHashrateHps={
              shortHr.display_state === "stale" ? null : (shortHr.estimated_hps ?? diagHr.estimatedHps)
            }
            networkState={
              shortHr.display_state === "stale"
                ? "stale"
                : shortHr.estimated_hps !== null
                  ? "live"
                  : diagHr.displayState
            }
            currentHeight={activeHeight}
            localMinerHps={minerActive && minerStats.hps > 0 ? minerStats.hps : null}
          />
          <div style={{ fontSize: 12, color: "var(--muted)" }}>
            Estimate window: 12 completed intervals
            {shortHr.tip_age_secs !== null ? ` · Last block ${formatBlockAge(shortHr.tip_age_secs)}` : ""}.{" "}
            <a
              href="/explorer/supply"
              style={{ color: "var(--accent-strong)" }}
              onClick={(e) => {
                e.preventDefault();
                onNavigate("/explorer/supply");
              }}
            >
              View full Reward Schedule →
            </a>
          </div>
        </div>

        <div className="mine-panel" style={{ display: "grid", gap: 8, alignContent: "start" }}>
          <h2 style={{ fontSize: 18, margin: 0 }}>Browser Solo Miner (Opt-In)</h2>
          <div className="upow-card mine-grid">
            <div>
              <label className="upow-label" htmlFor="web-miner-addr">
                Public Testnet Payout Address (ut21…)
              </label>
              <input
                id="web-miner-addr"
                className="upow-input mono"
                autoComplete="off"
                autoCapitalize="off"
                spellCheck={false}
                maxLength={89}
                placeholder="ut21… (never enter a private key)"
                value={minerAddr}
                onChange={(e) => {
                  setMinerAddr(e.target.value);
                  setAddrCheckMsg(e.target.value.trim() ? isValidUt21Fallback(e.target.value).msg : "");
                }}
              />
              {addrCheckMsg && (
                <div style={{ fontSize: 12, color: "var(--muted)", marginTop: 4 }}>{addrCheckMsg}</div>
              )}
            </div>

            <div>
              <label className="upow-label" htmlFor="web-miner-duty">
                Work / Rest Duty Ratio ({minerDuty}%)
              </label>
              <select
                id="web-miner-duty"
                className="upow-select"
                value={minerDuty}
                onChange={(e) => setMinerDuty(Number(e.target.value))}
              >
                <option value={25}>Light · 25%</option>
                <option value={50}>Balanced · 50%</option>
                <option value={75}>High · 75%</option>
              </select>
            </div>

            <label style={{ display: "flex", gap: 8, alignItems: "flex-start", fontSize: 13, color: "var(--muted)" }}>
              <input
                type="checkbox"
                checked={minerConsent}
                onChange={(e) => setMinerConsent(e.target.checked)}
                style={{ marginTop: 3, accentColor: "var(--accent-strong)", flex: "none" }}
              />
              <span>{t("miningConsent")}</span>
            </label>

            <label style={{ display: "flex", gap: 8, alignItems: "center", fontSize: 13, color: "var(--muted)" }}>
              <input
                type="checkbox"
                checked={pauseWhenHidden}
                onChange={(e) => setPauseWhenHidden(e.target.checked)}
                style={{ accentColor: "var(--accent-strong)", flex: "none" }}
              />
              <span>{t("hiddenPauseLabel")} (recommended default: on)</span>
            </label>

            <div style={{ display: "flex", flexWrap: "wrap", gap: 8 }}>
              <button
                type="button"
                className="upow-btn primary"
                disabled={minerActive}
                onClick={onStart}
              >
                {t("startMining")}
              </button>
              <button type="button" className="upow-btn danger" disabled={!minerActive} onClick={onStop}>
                {t("stopMining")}
              </button>
            </div>

            <div className="upow-metric-grid">
              <MetricCard label="Status" value={minerState} tone={minerActive ? "ok" : undefined} />
              <MetricCard label="Hashrate" value={`${minerStats.hps.toFixed(2)} H/s`} />
              <MetricCard label="Attempts" value={minerStats.attempts.toLocaleString("en-US")} />
              <MetricCard label="Accepted" value={minerStats.wins.toLocaleString("en-US")} />
            </div>

            {minerStats.lastError && (
              <div role="alert" style={{ fontSize: 12, color: "var(--bad)" }}>
                {minerStats.lastError}
              </div>
            )}
          </div>
        </div>
      </div>

      <div className="upow-card" style={{ marginTop: 16, fontSize: 13, color: "var(--muted)" }}>
        <strong style={{ color: "var(--ink)" }}>Desktop &amp; CLI mining:</strong>{" "}
        For higher sustained performance or offline solo nodes, use U-PoW Desktop or the CLI solo miner documented in the{" "}
        <a
          href="/guide"
          style={{ color: "var(--accent-strong)" }}
          onClick={(e) => {
            e.preventDefault();
            onNavigate("/guide");
          }}
        >
          Integration Guide
        </a>
        . Verify any mined reward directly in the{" "}
        <a
          href="/explorer"
          style={{ color: "var(--accent-strong)" }}
          onClick={(e) => {
            e.preventDefault();
            onNavigate("/explorer");
          }}
        >
          Explorer
        </a>
        .
      </div>
    </section>
  );
}
