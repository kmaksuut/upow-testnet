import React, { useEffect, useState } from "react";
import { APP_VERSION, CHAIN_ID, DEFAULT_BOOTSTRAP_PEER, NETWORK_NAME } from "@upow/network-model";
import { StatusBadge, type ToastTone } from "@upow/ui";
import { callBackend } from "../lib/tauriBridge";
import type { DesktopUpdatePrefs, PrereleaseUpdateCheckDto, UpdateCheckOutcome } from "../lib/types";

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
    channel: "beta",
    auto_download: false,
  });
  const [about, setAbout] = useState<{ desktop_version: string; node_version: string | null } | null>(null);
  const [peerInput, setPeerInput] = useState(DEFAULT_BOOTSTRAP_PEER);
  const [updateBusy, setUpdateBusy] = useState(false);
  const [updateStage, setUpdateStage] = useState<string>("");
  const [lastCheck, setLastCheck] = useState<PrereleaseUpdateCheckDto | null>(null);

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

  const handleCheckAndAutoUpdate = async () => {
    if (updateBusy) return;
    setUpdateBusy(true);
    setUpdateStage("Checking GitHub pre-releases…");
    try {
      const check = await callBackend<PrereleaseUpdateCheckDto>("check_prerelease_update");
      setLastCheck(check);
      if (!check.available || !check.latest_version || !check.download_url || !check.asset_name) {
        onUpdateOutcome({
          eligible: false,
          reason: check.reason,
          version: check.latest_version ?? check.current_version,
          channel: "beta",
        });
        setUpdateStage(
          check.reason === "up_to_date"
            ? `You are up to date (v${check.current_version}).`
            : `No newer pre-release installed (${check.reason.replace(/_/g, " ")}).`
        );
        onNotify("info", `Up to date on pre-release channel (v${check.current_version}).`);
        return;
      }

      onUpdateOutcome({
        eligible: true,
        reason: "prerelease_available",
        version: check.latest_version,
        channel: "beta",
      });

      if (check.mining_active) {
        setUpdateStage(`Update v${check.latest_version} found. Stop mining before installing.`);
        onNotify("warn", `v${check.latest_version} available — stop mining first to update.`);
        return;
      }
      if (!check.sha256) {
        setUpdateStage(`Update v${check.latest_version} found, but SHA256SUMS.txt entry is missing.`);
        onNotify("bad", "Missing SHA-256 digest in release; auto-update aborted.");
        return;
      }

      setUpdateStage(`Downloading v${check.latest_version} & verifying SHA-256…`);
      onNotify("info", `Downloading verified update v${check.latest_version}…`);
      await callBackend("download_and_install_prerelease_update", {
        downloadUrl: check.download_url,
        assetName: check.asset_name,
        expectedSha256: check.sha256,
      });
      setUpdateStage(`Installer launched for v${check.latest_version}. Closing app…`);
    } catch (e) {
      const msg = String(e);
      setUpdateStage(`Update failed: ${msg}`);
      onNotify("bad", msg);
    } finally {
      setUpdateBusy(false);
    }
  };

  return (
    <div style={{ display: "grid", gap: 16, width: "100%" }}>
      <h1 style={{ margin: 0 }}>Settings</h1>

      <div className="desk-two-col">
        {/* Pre-Release Auto-Updater */}
        <section className="upow-card" style={{ display: "grid", gap: 12, alignContent: "start" }}>
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
            <div>
              <h2 style={{ margin: 0, fontSize: 15 }}>Updates</h2>
              <div style={{ fontSize: 12, color: "var(--muted)", marginTop: 2 }}>
                Manual pre-release auto-updater · verifies SHA-256 against SHA256SUMS.txt before installing
              </div>
            </div>
            <StatusBadge tone="accent">PRE-RELEASE</StatusBadge>
          </div>

          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 12, flexWrap: "wrap" }}>
            <div style={{ fontSize: 13 }}>
              Installed: <strong className="tabular">v{about?.desktop_version ?? APP_VERSION}</strong>
              {lastCheck?.latest_version && lastCheck.available ? (
                <span style={{ color: "var(--accent-strong)", marginLeft: 10 }}>
                  Latest pre-release: v{lastCheck.latest_version}
                </span>
              ) : null}
            </div>
            <button
              type="button"
              className="upow-btn primary"
              disabled={updateBusy}
              onClick={() => void handleCheckAndAutoUpdate()}
            >
              {updateBusy ? "Updating…" : "Check for Updates"}
            </button>
          </div>

          {(updateStage || updateOutcome) && (
            <div style={{ padding: "10px 12px", borderRadius: 7, background: "var(--surface-2)", fontSize: 12.5, display: "grid", gap: 6 }}>
              <div>
                <strong>Status:</strong>{" "}
                {updateStage ||
                  (updateOutcome?.eligible
                    ? `Update v${updateOutcome.version} available`
                    : updateOutcome?.reason.replace(/_/g, " "))}
              </div>
              {lastCheck?.release_notes && lastCheck.available && (
                <div style={{ fontSize: 11.5, color: "var(--muted)", whiteSpace: "pre-wrap", maxHeight: 110, overflowY: "auto" }}>
                  {lastCheck.release_notes.slice(0, 400)}
                </div>
              )}
            </div>
          )}

          <label style={{ display: "flex", alignItems: "center", gap: 8, fontSize: 12, color: "var(--muted)" }}>
            <input
              type="checkbox"
              checked={prefs.auto_download}
              onChange={(e) => void persistPrefs({ ...prefs, channel: "beta", auto_download: e.target.checked })}
              style={{ accentColor: "var(--accent-strong)" }}
            />
            Remember pre-release auto-update preference (installs only when you click Check for Updates)
          </label>
        </section>

        {/* Node Controls */}
        <section className="upow-card" style={{ display: "grid", gap: 12, alignContent: "start" }}>
          <h2 style={{ margin: 0, fontSize: 15 }}>Managed Node</h2>
          <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
            <input
              className="upow-input mono"
              style={{ flex: 1, minWidth: 180 }}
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
      </div>

      <div className="desk-two-col">
        {/* Interface */}
        <section className="upow-card" style={{ alignContent: "start" }}>
          <h2 style={{ margin: "0 0 10px", fontSize: 15 }}>Interface</h2>
          <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12, fontSize: 13 }}>
            <div>
              <div style={{ fontWeight: 600 }}>Enable animations</div>
              <div style={{ color: "var(--muted)", fontSize: 12 }}>
                Controls title decrypt morph, smooth transitions, and toast motion. Honors OS reduced-motion preference by default.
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

        {/* About — separate Desktop vs Node version */}
        <section className="upow-card" style={{ display: "grid", gap: 6, fontSize: 13, alignContent: "start" }}>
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
          <div style={{ overflowWrap: "anywhere" }}>
            <span style={{ color: "var(--muted)" }}>Chain ID: </span>
            <span className="mono">{CHAIN_ID}</span>
          </div>
        </section>
      </div>
    </div>
  );
}
