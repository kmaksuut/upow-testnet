import React, { useEffect, useState } from "react";
import { APP_VERSION, CHAIN_ID, DEFAULT_BOOTSTRAP_PEER, NETWORK_NAME } from "@upow/network-model";
import { StatusBadge, type ToastTone } from "@upow/ui";
import { callBackend } from "../lib/tauriBridge";
import type { DesktopUpdatePrefs, UpdateCheckOutcome, UpdateStepStatusDto } from "../lib/types";

export function SettingsView({
  animationsEnabled,
  onToggleAnimations,
  masked,
  onToggleMask,
  locked,
  onToggleLock,
  updateOutcome,
  onUpdateOutcome,
  onNotify,
}: {
  animationsEnabled: boolean;
  onToggleAnimations: (enabled: boolean) => void;
  masked: boolean;
  onToggleMask: () => void;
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
  const [updateBusy, setUpdateBusy] = useState(false);
  const [updateStage, setUpdateStage] = useState<string>("");
  const [stepStatus, setStepStatus] = useState<UpdateStepStatusDto | null>(null);
  const [roleProfile, setRoleProfile] = useState<{ app_mode?: string; archive?: boolean } | null>(null);
  const [roleBusy, setRoleBusy] = useState(false);
  const [pendingRestart, setPendingRestart] = useState(false);
  const [confirmPruneOpen, setConfirmPruneOpen] = useState(false);

  useEffect(() => {
    callBackend<DesktopUpdatePrefs>("get_update_prefs").then(setPrefs).catch(() => {});
    callBackend<{ desktop_version: string; node_version: string | null }>("get_desktop_about_info")
      .then(setAbout)
      .catch(() => {});
    callBackend<{ app_mode?: string; archive?: boolean }>("get_connection_profile")
      .then(setRoleProfile)
      .catch(() => {});
  }, []);

  const currentRole = roleProfile?.app_mode ?? (roleProfile?.archive === false ? "pruned_validator" : "archive_validator");

  const applyDesktopRole = async (nextRole: string, confirmPrune: boolean) => {
    setRoleBusy(true);
    try {
      const updated = await callBackend<{ app_mode?: string; archive?: boolean }>("set_desktop_role", {
        appMode: nextRole,
        confirmPrune,
      });
      setRoleProfile(updated);
      setPendingRestart(true);
      setConfirmPruneOpen(false);
      onNotify("ok", `Node role saved (${nextRole.replace(/_/g, " ")}). Restart the managed node to apply.`);
    } catch (e) {
      onNotify("bad", String(e));
    } finally {
      setRoleBusy(false);
    }
  };

  const persistPrefs = async (next: DesktopUpdatePrefs) => {
    setPrefs(next);
    setStepStatus(null);
    setUpdateStage("");
    try {
      await callBackend("save_update_prefs", { prefs: next });
      onNotify("ok", `Update channel saved (${next.channel})`);
    } catch (e) {
      onNotify("bad", String(e));
    }
  };

  // K04/PQ03: separated Check -> Download -> Verify -> Install honoring saved channel,
  // with ZERO UI-supplied URL or digest.
  const handleCheckManifest = async () => {
    if (updateBusy) return;
    setUpdateBusy(true);
    setUpdateStage(`Checking signed ML-DSA-87 manifest for ${prefs.channel}…`);
    try {
      const res = await callBackend<UpdateStepStatusDto>("check_update_manifest");
      setStepStatus(res);
      const eligible = res.stage === "checked" && !res.mining_active;
      onUpdateOutcome({
        eligible,
        reason: res.reason,
        version: res.version ?? about?.desktop_version ?? APP_VERSION,
        channel: res.channel,
      });
      if (res.stage === "checked") {
        setUpdateStage(
          `Step 1/4 complete — ML-DSA-87 manifest signature verified for v${res.version} (seq ${res.release_sequence}). Payload integrity & SFX format check pending download.`
        );
        onNotify("ok", `Manifest signature verified for v${res.version}.`);
      } else if (res.stage === "indeterminate") {
        setUpdateStage(
          `Search indeterminate: ${res.reason.replace(/_/g, " ")}. Bounded release page limit reached — no update applied.`
        );
        onNotify("warn", "Update search indeterminate (page limit reached).");
      } else {
        setUpdateStage(`Check stopped: ${res.reason.replace(/_/g, " ")}.`);
        onNotify("info", `Update check: ${res.reason.replace(/_/g, " ")}.`);
      }
    } catch (e) {
      const msg = String(e);
      setStepStatus(null);
      setUpdateStage(`Manifest check rejected: ${msg}`);
      onNotify("bad", msg);
    } finally {
      setUpdateBusy(false);
    }
  };

  const handleDownload = async () => {
    if (updateBusy || stepStatus?.stage !== "checked") return;
    setUpdateBusy(true);
    setUpdateStage(`Downloading verified artifact ${stepStatus.asset_name ?? ""}…`);
    try {
      const res = await callBackend<UpdateStepStatusDto>("download_update_artifact");
      setStepStatus(res);
      setUpdateStage(`Downloaded ${res.asset_name} (${res.byte_size} bytes). Run Verify before installing.`);
      onNotify("ok", "Download complete — ready to verify.");
    } catch (e) {
      const msg = String(e);
      setUpdateStage(`Download failed: ${msg}`);
      onNotify("bad", msg);
    } finally {
      setUpdateBusy(false);
    }
  };

  const handleVerify = async () => {
    if (updateBusy || stepStatus?.stage !== "downloaded") return;
    setUpdateBusy(true);
    setUpdateStage("Verifying SHA-384 digest and SFX V4 signature footer…");
    try {
      const res = await callBackend<UpdateStepStatusDto>("verify_staged_update");
      setStepStatus(res);
      setUpdateStage(
        `Step 3/4 complete — SHA-384 payload digest & SFX V4 format marker verified for v${res.version}. Hybrid publisher signatures require independent TCI verification record. Ready to launch installer handoff.`
      );
      onNotify("ok", `v${res.version} verified and ready to install.`);
    } catch (e) {
      const msg = String(e);
      setStepStatus(null);
      setUpdateStage(`Verification failed: ${msg}`);
      onNotify("bad", msg);
    } finally {
      setUpdateBusy(false);
    }
  };

  const handleInstall = async () => {
    if (updateBusy || stepStatus?.stage !== "verified") return;
    setUpdateBusy(true);
    setUpdateStage("Running pre-handoff re-hash and launching verified installer…");
    try {
      await callBackend("install_verified_update");
      setUpdateStage(
        `Step 4/4 — Pending handoff recorded and installer launched for v${stepStatus.version}. Installation completes outside the app.`
      );
    } catch (e) {
      const msg = String(e);
      setUpdateStage(`Install aborted: ${msg}`);
      onNotify("bad", msg);
    } finally {
      setUpdateBusy(false);
    }
  };

  return (
    <div style={{ display: "grid", gap: 16, width: "100%" }}>
      <h1 style={{ margin: 0 }}>Settings</h1>

      <div className="desk-two-col">
        {/* Signed ML-DSA-87 Updater (Check -> Download -> Verify -> Install) */}
        <section className="upow-card" style={{ display: "grid", gap: 12, alignContent: "start" }}>
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
            <div>
              <h2 style={{ margin: 0, fontSize: 15 }}>Updates</h2>
              <div style={{ fontSize: 12, color: "var(--muted)", marginTop: 2 }}>
                Detached ML-DSA-87 manifest verification · SHA-384 + SFX V4 check · monotonic rollback floor
              </div>
            </div>
            <StatusBadge tone="accent">{prefs.channel.toUpperCase()}</StatusBadge>
          </div>

          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 12, flexWrap: "wrap" }}>
            <div style={{ fontSize: 13 }}>
              Installed: <strong className="tabular">v{about?.desktop_version ?? APP_VERSION}</strong>
              {stepStatus?.version ? (
                <span style={{ color: "var(--accent-strong)", marginLeft: 10 }}>
                  Candidate: v{stepStatus.version}
                </span>
              ) : null}
            </div>
            <label style={{ display: "flex", alignItems: "center", gap: 6, fontSize: 12 }}>
              <span style={{ color: "var(--muted)" }}>Channel</span>
              <select
                aria-label="Update channel"
                className="upow-select"
                style={{ width: "auto" }}
                value={prefs.channel}
                onChange={(e) =>
                  void persistPrefs({
                    ...prefs,
                    channel: e.target.value as DesktopUpdatePrefs["channel"],
                  })
                }
              >
                <option value="stable">Stable</option>
                <option value="beta">Beta</option>
                <option value="nightly">Nightly</option>
              </select>
            </label>
          </div>

          <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
            <button
              type="button"
              className="upow-btn primary"
              disabled={updateBusy}
              onClick={() => void handleCheckManifest()}
            >
              1. Check
            </button>
            <button
              type="button"
              className="upow-btn"
              disabled={updateBusy || stepStatus?.stage !== "checked"}
              onClick={() => void handleDownload()}
            >
              2. Download
            </button>
            <button
              type="button"
              className="upow-btn"
              disabled={updateBusy || stepStatus?.stage !== "downloaded"}
              onClick={() => void handleVerify()}
            >
              3. Verify
            </button>
            <button
              type="button"
              className="upow-btn danger"
              disabled={updateBusy || stepStatus?.stage !== "verified" || Boolean(stepStatus?.mining_active)}
              onClick={() => void handleInstall()}
            >
              4. Install
            </button>
          </div>

          {(updateStage || updateOutcome) && (
            <div style={{ padding: "10px 12px", borderRadius: 7, background: "var(--surface-2)", fontSize: 12.5, display: "grid", gap: 6 }}>
              <div>
                <strong>Status:</strong>{" "}
                {updateStage ||
                  (updateOutcome?.eligible
                    ? `Update v${updateOutcome.version} verified`
                    : updateOutcome?.reason.replace(/_/g, " "))}
              </div>
              {stepStatus?.key_id_hex && (
                <div className="mono" style={{ fontSize: 11, color: "var(--muted)", overflowWrap: "anywhere" }}>
                  Signer Key ID: {stepStatus.key_id_hex}
                </div>
              )}
              {stepStatus?.sha384_hex && (
                <div className="mono" style={{ fontSize: 11, color: "var(--muted)", overflowWrap: "anywhere" }}>
                  SHA-384: {stepStatus.sha384_hex}
                </div>
              )}
            </div>
          )}

          <label style={{ display: "flex", alignItems: "center", gap: 8, fontSize: 12, color: "var(--muted)" }}>
            <input
              type="checkbox"
              checked={prefs.auto_download}
              onChange={(e) => void persistPrefs({ ...prefs, auto_download: e.target.checked })}
              style={{ accentColor: "var(--accent-strong)" }}
            />
            Remember update channel preference (no automatic install without your approval)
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
          <div style={{ display: "flex", gap: 8, flexWrap: "wrap", alignItems: "center", paddingTop: 4, borderTop: "1px solid var(--line-subtle)" }}>
            <label style={{ display: "flex", alignItems: "center", gap: 8, fontSize: 12.5, flex: 1, minWidth: 200 }}>
              <span style={{ color: "var(--muted)" }}>Node Role</span>
              <select
                aria-label="Node retention role"
                className="upow-select"
                style={{ width: "auto" }}
                disabled={roleBusy || !roleProfile}
                value={currentRole}
                onChange={(e) => {
                  const target = e.target.value;
                  if (target === currentRole) return;
                  if (currentRole === "archive_validator" && target === "pruned_validator") {
                    setConfirmPruneOpen(true);
                  } else {
                    void applyDesktopRole(target, false);
                  }
                }}
              >
                <option value="archive_validator">Archive validator</option>
                <option value="pruned_validator">Pruned validator (512 blocks)</option>
                <option value="wallet">Wallet-only</option>
                <option value="attached_pilot">Attached external node</option>
              </select>
            </label>
            {pendingRestart && (
              <StatusBadge tone="warn">Restart pending</StatusBadge>
            )}
          </div>
          {confirmPruneOpen && (
            <div style={{ padding: "10px 12px", borderRadius: 8, border: "1px solid var(--warn)", background: "var(--surface-2)", fontSize: 12.5, display: "grid", gap: 8 }}>
              <div>
                Switching from <strong>Archive</strong> to <strong>Pruned</strong> may remove historical block bodies older than 512 blocks after restart. Restoring full archive coverage later may require re-downloading older blocks.
              </div>
              <div style={{ display: "flex", gap: 8 }}>
                <button
                  type="button"
                  className="upow-btn sm danger"
                  disabled={roleBusy}
                  onClick={() => void applyDesktopRole("pruned_validator", true)}
                >
                  Confirm Pruned Role
                </button>
                <button
                  type="button"
                  className="upow-btn sm ghost"
                  disabled={roleBusy}
                  onClick={() => setConfirmPruneOpen(false)}
                >
                  Cancel
                </button>
              </div>
            </div>
          )}
          <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
            <button
              type="button"
              className="upow-btn"
              onClick={() => {
                void callBackend("restart_managed_node")
                  .then(() => {
                    setPendingRestart(false);
                    onNotify("info", "Managed node restarting…");
                  })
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
            <button type="button" className="upow-btn" onClick={onToggleMask}>
              {masked ? "Show Balances" : "Privacy Mask"}
            </button>
            <button type="button" className="upow-btn" onClick={onToggleLock}>
              {locked ? "Unlock Session" : "Lock Session"}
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
