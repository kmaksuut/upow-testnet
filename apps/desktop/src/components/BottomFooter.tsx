import React, { useState } from "react";
import { APP_VERSION, NETWORK_NAME, formatHashrateAuto } from "@upow/network-model";
import { Pause, Pickaxe, Play, Square } from "@upow/ui";
import type { MinerTelemetryDto, NodeStatus, UpdateCheckOutcome } from "../lib/types";

export function BottomFooter({
  status,
  minerStatus,
  minerBusy,
  updateOutcome,
  onMinerAction,
  onOpenMiner,
  onOpenUpdates,
}: {
  status: NodeStatus | null;
  minerStatus: MinerTelemetryDto | null;
  minerBusy: boolean;
  updateOutcome: UpdateCheckOutcome | null;
  onMinerAction: (action: "start" | "pause" | "resume" | "stop") => void;
  onOpenMiner: () => void;
  onOpenUpdates: () => void;
}) {
  const [popoverOpen, setPopoverOpen] = useState(false);

  const mState = (minerStatus?.state ?? "stopped").toLowerCase();
  const isRunning = mState === "running" || mState === "mining" || mState === "hashing";
  const isPaused = mState === "paused";
  const isError = mState === "error" || Boolean(minerStatus?.last_error);

  const dotClass = isRunning ? "ok" : isPaused ? "warn" : isError ? "bad" : "bad";
  const minerLabel = isRunning
    ? "Mining · Running"
    : isPaused
      ? "Mining · Paused"
      : isError
        ? "Mining · Error"
        : "Mining · Stopped";

  const syncText = !status
    ? "Connecting"
    : status.syncing
      ? "Syncing"
      : status.peer_count === 0
        ? "Waiting for peers"
        : "Synced";
  const syncDot = !status
    ? "muted"
    : status.syncing || status.peer_count === 0
      ? "warn"
      : "ok";

  return (
    <footer className="desk-footer">
      <div className="footer-group">
        <span>{NETWORK_NAME}</span>
        <span style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
          <span className={`status-dot ${syncDot}`} />
          {syncText}
        </span>
        <span className="tabular">Peers: {status?.peer_count ?? "—"}</span>
        <span className="tabular">v{APP_VERSION}</span>
        {updateOutcome?.eligible && (
          <button
            type="button"
            className="upow-btn sm ghost"
            style={{ minHeight: 22, padding: "0 6px", fontSize: 11, color: "var(--accent-strong)" }}
            onClick={onOpenUpdates}
          >
            Update v{updateOutcome.version}
          </button>
        )}
      </div>

      <div className="footer-group">
        <button
          type="button"
          className="footer-miner-btn"
          aria-expanded={popoverOpen}
          onClick={() => setPopoverOpen((v) => !v)}
        >
          <span className={`status-dot ${dotClass}`} />
          <span>{minerLabel}</span>
        </button>
      </div>

      {popoverOpen && (
        <div className="miner-popover" role="dialog" aria-label="Mining controls">
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginBottom: 10 }}>
            <span style={{ display: "inline-flex", alignItems: "center", gap: 6, fontWeight: 600, color: "var(--ink)" }}>
              <Pickaxe size={15} />
              Miner Status
            </span>
            <span className="tabular" style={{ fontSize: 12, color: "var(--accent-strong)" }}>
              {minerStatus ? formatHashrateAuto(minerStatus.hashes_per_sec) : "0.00 H/s"}
            </span>
          </div>
          <div style={{ fontSize: 12, color: "var(--muted)", marginBottom: 10, display: "grid", gap: 3 }}>
            <div>State: <strong style={{ color: "var(--ink)" }}>{minerStatus?.state ?? "stopped"}</strong></div>
            <div>Threads: {minerStatus?.worker_threads ?? 0} · Duty: {minerStatus?.cpu_duty_pct ?? 50}%</div>
            {minerStatus?.last_error && (
              <div style={{ color: "var(--bad)" }}>{minerStatus.last_error}</div>
            )}
          </div>
          <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
            {!isRunning && !isPaused && (
              <button
                type="button"
                className="upow-btn sm primary"
                disabled={minerBusy}
                onClick={() => onMinerAction("start")}
              >
                <Play size={13} />
                Start
              </button>
            )}
            {isRunning && (
              <button
                type="button"
                className="upow-btn sm"
                disabled={minerBusy}
                onClick={() => onMinerAction("pause")}
              >
                <Pause size={13} />
                Pause
              </button>
            )}
            {isPaused && (
              <button
                type="button"
                className="upow-btn sm primary"
                disabled={minerBusy}
                onClick={() => onMinerAction("resume")}
              >
                <Play size={13} />
                Resume
              </button>
            )}
            {(isRunning || isPaused) && (
              <button
                type="button"
                className="upow-btn sm danger"
                disabled={minerBusy}
                onClick={() => onMinerAction("stop")}
              >
                <Square size={13} />
                Stop
              </button>
            )}
            <button
              type="button"
              className="upow-btn sm ghost"
              style={{ marginLeft: "auto" }}
              onClick={() => {
                setPopoverOpen(false);
                onOpenMiner();
              }}
            >
              Open Miner
            </button>
          </div>
        </div>
      )}
    </footer>
  );
}
