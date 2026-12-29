import React, { useEffect, useState } from "react";
import { APP_VERSION, CHAIN_ID, DEFAULT_BOOTSTRAP_PEER, NETWORK_NAME } from "@upow/network-model";
import { StatusBadge, type ToastTone } from "@upow/ui";
import { callBackend } from "../lib/tauriBridge";
import type { DesktopUpdatePrefs, UpdateCheckOutcome } from "../lib/types";

export function SettingsView({
  animationsEnabled,
  onToggleAnimations,
  locked,
  onToggleLock,
  updateOutcome,
  onUpdateOutcome,
  onNotify,
}: {
  animationsEnabled: boolean;
  onToggleAnimations: (enabled: boolean) => void;
  locked: boolean;
  onToggleLock: () => void;
  updateOutcome: UpdateCheckOutcome | null;
  onUpdateOutcome: (o: UpdateCheckOutcome | null) => void;
  onNotify: (tone: ToastTone, msg: string) => void;
}) {
  const [prefs, setPrefs] = useState<DesktopUpdatePrefs>({
    channel: "stable",
    auto_download: false,
  });
  const [about, setAbout] = useState<{ desktop_version: string; node_version: string | null } | null>(null);
  const [peerInput, setPeerInput] = useState(DEFAULT_BOOTSTRAP_PEER);

  useEffect(() => {
    callBackend<DesktopUpdatePrefs>("get_update_prefs").then(setPrefs).catch(() => {});
    callBackend<{ desktop_version: string; node_version: string | null }>("get_desktop_about_info")
      .then(setAbout)
      .catch(() => {});
  }, []);

  const persistPrefs = async (next: DesktopUpdatePrefs) => {
    setPrefs(next);
    try {
      await callBackend("save_update_prefs", { prefs: next });
      onNotify("ok", "Update preferences saved");
    } catch (e) {
      onNotify("bad", String(e));
    }
  };

  const handleCheckUpdates = async () => {
    try {
      const outcome = await callBackend<UpdateCheckOutcome>("verify_updater_manifest_policy", {
        activeChannel: prefs.channel,
        activeOperationsBusy: false,
        candidate: {
          version: `desktop-v${APP_VERSION}`,
          channel: prefs.channel,
          network: NETWORK_NAME,
          platform: "windows-x86_64",
          draft: false,
          prerelease: prefs.channel !== "stable",
          download_url: "https://github.com/kmaksuut/upow-testnet/releases",
          signature: "dW50cnVzdGVkIGNvbW1lbnQ6IGxvY2FsIHBvbGljeSBjaGVjaw==",
          sha256: null,
          notes: null,
        },
      });
      onUpdateOutcome(outcome);
      onNotify("info", outcome.eligible ? `Update v${outcome.version} available` : "You are up to date for this channel.");
    } catch (e) {
      onNotify("bad", String(e));
    }
  };

  const handleDecision = async (action: "update_now" | "install_on_exit" | "remind_later" | "skip_version") => {
    const ver = updateOutcome?.version ?? APP_VERSION;
    try {
      const next = await callBackend<DesktopUpdatePrefs>("apply_desktop_update_decision", {
        candidateVersion: ver,
        action,
      });
      setPrefs(next);
      onNotify("ok", `Update choice recorded: ${action.replace(/_/g, " ")}`);
    } catch (e) {
      onNotify("bad", String(e));
    }
  };

  return (
    <div style={{ display: "grid", gap: 16, maxWidth: 760 }}>
      <h1>Settings</h1>

      {/* Interface (DESK-03) */}
      <section className="upow-card">
        <h2 style={{ margin: "0 0 10px", fontSize: 15 }}>Interface</h2>
        <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12, fontSize: 13 }}>
          <div>
            <div style={{ fontWeight: 600 }}>Enable animations</div>
            <div style={{ color: "var(--muted)", fontSize: 12 }}>
              Controls title scramble, smooth transitions, and toast motion. Honors OS reduced-motion preference by default.
            </div>
          </div>
          <input
            type="checkbox"
            aria-label="Enable animations"
            checked={animationsEnabled}
            onChange={(e) => onToggleAnimations(e.target.checked)}
            style={{ width: 18, height: 18, accentColor: "var(--accent-strong)" }}
          />
        </label>
      </section>

      {/* Independent Desktop Updates (Section 10.1) */}
      <section className="upow-card" style={{ display: "grid", gap: 12 }}>
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
          <h2 style={{ margin: 0, fontSize: 15 }}>Updates</h2>
          <StatusBadge tone="accent">{prefs.channel.toUpperCase()}</StatusBadge>
        </div>
        <div style={{ display: "grid", gridTemplateColumns: "1fr auto", gap: 10, alignItems: "end" }}>
          <div>
            <label className="upow-label" htmlFor="upd-channel">Update Channel</label>
            <select
              id="upd-channel"
              className="upow-select"
              value={prefs.channel}
              onChange={(e) => void persistPrefs({ ...prefs, channel: e.target.value as DesktopUpdatePrefs["channel"] })}
            >
              <option value="stable">Stable (default)</option>
              <option value="beta">Beta (pre-release)</option>
              <option value="nightly">Nightly (dev builds)</option>
            </select>
          </div>
          <button type="button" className="upow-btn primary" onClick={() => void handleCheckUpdates()}>
            Check for Updates
          </button>
        </div>

        <label style={{ display: "flex", alignItems: "center", gap: 8, fontSize: 13, color: "var(--muted)" }}>
          <input
            type="checkbox"
            checked={prefs.auto_download}
            onChange={(e) => void persistPrefs({ ...prefs, auto_download: e.target.checked })}
            style={{ accentColor: "var(--accent-strong)" }}
          />
          Auto-download verified updates in background
        </label>

        {updateOutcome && (
          <div style={{ padding: "10px 12px", borderRadius: 7, background: "var(--surface-2)", fontSize: 12.5, display: "grid", gap: 8 }}>
            <div>
              <strong>Status:</strong> {updateOutcome.eligible ? `Update v${updateOutcome.version} ready` : updateOutcome.reason.replace(/_/g, " ")}
            </div>
            {updateOutcome.eligible && (
              <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                <button type="button" className="upow-btn sm primary" onClick={() => void handleDecision("update_now")}>Update Now</button>
                <button type="button" className="upow-btn sm" onClick={() => void handleDecision("install_on_exit")}>Install on Exit</button>
                <button type="button" className="upow-btn sm" onClick={() => void handleDecision("remind_later")}>Remind Me Later</button>
                <button type="button" className="upow-btn sm ghost" onClick={() => void handleDecision("skip_version")}>Skip This Version</button>
              </div>
            )}
          </div>
        )}
      </section>

      {/* Node Controls */}
      <section className="upow-card" style={{ display: "grid", gap: 12 }}>
        <h2 style={{ margin: 0, fontSize: 15 }}>Managed Node</h2>
        <div style={{ display: "flex", gap: 8 }}>
          <input
            className="upow-input mono"
            placeholder="IP:port"
            value={peerInput}
            onChange={(e) => setPeerInput(e.target.value)}
          />
          <button
            type="button"
            className="upow-btn"
            onClick={() => {
              void callBackend("add_node_peer", { address: peerInput.trim() })
                .then(() => onNotify("ok", "Peer added"))
                .catch((e) => onNotify("bad", String(e)));
            }}
          >
            Add Peer
          </button>
        </div>
        <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
          <button
            type="button"
            className="upow-btn"
            onClick={() => {
              void callBackend("restart_managed_node")
                .then(() => onNotify("info", "Managed node restarting…"))
                .catch((e) => onNotify("bad", String(e)));
            }}
          >
            Restart Node
          </button>
          <button
            type="button"
            className="upow-btn danger"
            onClick={() => {
              void callBackend("stop_managed_node")
                .then(() => onNotify("warn", "Managed node stopped"))
                .catch((e) => onNotify("bad", String(e)));
            }}
          >
            Stop Node
          </button>
          <button type="button" className="upow-btn" onClick={onToggleLock}>
            {locked ? "Unlock UI" : "Lock UI"}
          </button>
        </div>
      </section>

      {/* About — separate Desktop vs Node version (Section 10.1) */}
      <section className="upow-card" style={{ display: "grid", gap: 6, fontSize: 13 }}>
        <h2 style={{ margin: "0 0 6px", fontSize: 15 }}>About</h2>
        <div>
          <span style={{ color: "var(--muted)" }}>Desktop Version: </span>
          <strong className="tabular">v{about?.desktop_version ?? APP_VERSION}</strong>
        </div>
        <div>
          <span style={{ color: "var(--muted)" }}>Managed Node Version: </span>
          <strong className="tabular">{about?.node_version ? `v${about.node_version}` : "Not connected"}</strong>
        </div>
        <div>
          <span style={{ color: "var(--muted)" }}>Network: </span>
          <strong>{NETWORK_NAME}</strong>
        </div>
        <div>
          <span style={{ color: "var(--muted)" }}>Chain ID: </span>
          <span className="mono">{CHAIN_ID}</span>
        </div>
      </section>
    </div>
  );
}
