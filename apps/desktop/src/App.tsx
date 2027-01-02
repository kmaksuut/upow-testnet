import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  TARGET_BLOCK_SECONDS,
  computeShortWindowHashrate,
  formatBytes,
  formatHashrateAuto,
  normalizeHashrate,
  relativeDifficultyFromTargetHex,
} from "@upow/network-model";
import {
  Activity,
  BlockSizeChart,
  ConfirmDialog,
  Copy,
  Database,
  HalvingScheduleChart,
  HardDrive,
  MetricCard,
  MiningCalculator,
  Pause,
  Play,
  Server,
  Shield,
  Square,
  StatusBadge,
  ToastHost,
  Tooltip,
  type ToastItem,
  type ToastTone,
} from "@upow/ui";
import { callBackend } from "./lib/tauriBridge";
import { TitleBar } from "./components/TitleBar";
import { SidebarRail } from "./components/SidebarRail";
import { BottomFooter } from "./components/BottomFooter";
import { WalletView } from "./components/WalletView";
import { ExplorerView } from "./components/ExplorerView";
import { SettingsView } from "./components/SettingsView";
import type {
  ContactEntry,
  MinerTelemetryDto,
  NavTab,
  NodeStatus,
  RecentBlockSummary,
  RecentBlocksPageDto,
  StorageStatusDto,
  UpdateCheckOutcome,
  WalletAccount,
  WalletAccountsViewDto,
  WalletBalanceDto,
} from "./lib/types";

function safeBigInt(value: unknown): bigint {
  if (typeof value === "bigint") return value >= 0n ? value : 0n;
  if (typeof value === "number" && Number.isFinite(value) && value >= 0) {
    return BigInt(Math.floor(value));
  }
  const s = String(value ?? "").trim();
  if (/^\d+$/.test(s)) return BigInt(s);
  return 0n;
}

function formatBlockAge(secs: number | null): string {
  if (secs === null || !Number.isFinite(secs) || secs < 0) return "—";
  const total = Math.floor(secs);
  if (total < 60) return `${total}s ago`;
  const m = Math.floor(total / 60);
  const s = total % 60;
  return `${m}m ${s}s ago`;
}

export function App() {
  const [tab, setTab] = useState<NavTab>("overview");
  // O06: separate privacy mask (UI display only) from real session lock (blocks Rust signing & clears drafts).
  const [masked, setMasked] = useState(false);
  const [locked, setLocked] = useState(false);
  const [requiresPassToUnlock, setRequiresPassToUnlock] = useState(false);
  const [unlockPass, setUnlockPass] = useState("");
  const [toasts, setToasts] = useState<ToastItem[]>([]);
  const [explorerQuery, setExplorerQuery] = useState("");
  const [updateOutcome, setUpdateOutcome] = useState<UpdateCheckOutcome | null>(null);

  // Animations toggle (DESK-03) — respects OS reduced motion by default
  const [animationsEnabled, setAnimationsEnabled] = useState<boolean>(() => {
    const saved = localStorage.getItem("upow_desk_animations");
    if (saved === "off") return false;
    if (saved === "on") return true;
    return !window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
  });

  // Node & Explorer state
  const [status, setStatus] = useState<NodeStatus | null>(null);
  const [storageStatus, setStorageStatus] = useState<StorageStatusDto | null>(null);
  const [hashrateRaw, setHashrateRaw] = useState<unknown>(null);
  const [blocks, setBlocks] = useState<RecentBlockSummary[]>([]);

  // Miner state
  const [minerStatus, setMinerStatus] = useState<MinerTelemetryDto | null>(null);
  const [minerPayout, setMinerPayout] = useState("");
  const [minerMode, setMinerMode] = useState<"multi-scratch" | "two-scratch" | "single-scratch">("multi-scratch");
  const [minerDuty, setMinerDuty] = useState(50);
  const [minerThreads, setMinerThreads] = useState(0);
  const [poolProfile, setPoolProfile] = useState<"standard" | "mini">("standard");
  const [poolMode, setPoolMode] = useState(false);
  const [poolServer, setPoolServer] = useState(import.meta.env.VITE_UPOW_POOL_ADDRESS ?? "");
  const [poolPin, setPoolPin] = useState(import.meta.env.VITE_UPOW_POOL_PIN ?? "");
  type PoolStatus = { state: string; active: boolean; review?: string; fallback?: string; unresolved?: number; accepted?: number; rejected?: number; hps?: number; attempts?: number };
  const [pool, setPool] = useState<PoolStatus>({ state: "idle", active: false });
  const poolRequest = useRef(0);
  const confirmedPool = useRef<{server:string;pin:string;profile:"standard"|"mini"} | null>(null);
  useEffect(() => {
    try {
      const saved = JSON.parse(localStorage.getItem("upow.pool.v3") ?? "null");
      if (saved && typeof saved.server === "string" && saved.server.length <= 64 &&
          typeof saved.pin === "string" && /^[a-f0-9]{64}$/i.test(saved.pin) &&
          ["mini","standard"].includes(saved.profile)) {
        setPoolServer(saved.server);
        setPoolPin(saved.pin);
        setPoolProfile(saved.profile);
      }
    } catch { /* Invalid preferences never start a worker. */ }
  }, []);
  useEffect(() => {
    let closed = false;
    const refresh = () => {
      const id = poolRequest.current;
      callBackend<PoolStatus>("pool_control", { action: "status" }).then((v) => {
        if (!closed && id === poolRequest.current) {
          setPool(v);
          if (v.active) setPoolMode(true);
          if (v.state === "hashing" && confirmedPool.current) {
            try { localStorage.setItem("upow.pool.v3",JSON.stringify(confirmedPool.current)); } catch {}
            confirmedPool.current = null;
          } else if (!v.active) confirmedPool.current = null;
        }
      }).catch(() => {});
    };
    refresh();
    const timer = window.setInterval(refresh, 2500);
    return () => { closed = true; window.clearInterval(timer); };
  }, []);
  const [minerBusy, setMinerBusy] = useState(false);

  // Wallet & Tabs
  const [accounts, setAccounts] = useState<WalletAccount[]>([]);
  const [activeAcctId, setActiveAcctId] = useState("");
  const [balance, setBalance] = useState<WalletBalanceDto | null>(null);
  const [contacts, setContacts] = useState<ContactEntry[]>([]);
  const [createModalOpen, setCreateModalOpen] = useState(false);
  const [newAcctLabel, setNewAcctLabel] = useState("");
  const [newAcctPass, setNewAcctPass] = useState("");
  const [contextMenu, setContextMenu] = useState<{ x: number; y: number } | null>(null);
  const activeAcctRef = useRef<WalletAccount | null>(null);

  // Policies
  const [msThreshold, setMsThreshold] = useState(2);
  const [msMembers, setMsMembers] = useState("");
  const [msResult, setMsResult] = useState<Record<string, unknown> | null>(null);
  const [tlMode, setTlMode] = useState<"absolute_height" | "relative_blocks">("relative_blocks");
  const [tlBlocks, setTlBlocks] = useState(100);
  const [tlAddr, setTlAddr] = useState("");
  const [tlResult, setTlResult] = useState<Record<string, unknown> | null>(null);

  const notify = useCallback((tone: ToastTone, message: string) => {
    const id = `${Date.now()}-${Math.random().toString(36).slice(2, 7)}`;
    setToasts((prev) => {
      if (prev.some((x) => x.tone === tone && x.message === message)) return prev;
      return [...prev.slice(-3), { id, tone, message, createdAt: Date.now(), durationMs: 2500 }];
    });
  }, []);

  const dismissToast = useCallback((id: string) => {
    setToasts((prev) => prev.filter((x) => x.id !== id));
  }, []);

  // Always enforce dark-only English-only regardless of obsolete stored keys (WEB-06)
  useEffect(() => {
    document.documentElement.setAttribute("data-theme", "dark");
    document.documentElement.lang = "en";
  }, []);

  useEffect(() => {
    document.documentElement.setAttribute("data-animations", animationsEnabled ? "on" : "off");
    localStorage.setItem("upow_desk_animations", animationsEnabled ? "on" : "off");
  }, [animationsEnabled]);

  const refreshCore = useCallback(async () => {
    try {
      const st = await callBackend<NodeStatus>("fetch_node_status");
      setStatus(st);
      callBackend<StorageStatusDto>("fetch_storage_status").then(setStorageStatus).catch(() => {});
      callBackend<unknown>("fetch_network_hashrate").then(setHashrateRaw).catch(() => {});
      callBackend<MinerTelemetryDto>("fetch_miner_status").then(setMinerStatus).catch(() => {});
      callBackend<RecentBlocksPageDto>("fetch_chain_blocks", { fromHeight: null, limit: 24 })
        .then((page) => setBlocks(Array.isArray(page?.items) ? page.items : []))
        .catch(() => {});
    } catch {
      // Keep last known view gracefully
    }
  }, []);

  const refreshWallet = useCallback(async (overrideId?: string) => {
    try {
      const view = await callBackend<WalletAccountsViewDto>("list_wallet_accounts");
      const accts = Array.isArray(view?.accounts) ? view.accounts : [];
      setAccounts(accts);
      const targetId = overrideId ?? view?.active_account_id ?? accts[0]?.id ?? "";
      setActiveAcctId(targetId);
      const act = accts.find((a) => a.id === targetId) ?? accts[0] ?? null;
      if (act) {
        const b = await callBackend<WalletBalanceDto>("fetch_wallet_balance", { address: act.address });
        setBalance(b);
      } else {
        setBalance(null);
      }
      callBackend<ContactEntry[]>("list_contacts")
        .then((c) => setContacts(Array.isArray(c) ? c : []))
        .catch(() => {});
    } catch {
      // Wallet may not exist yet
    }
  }, []);

  const activeAcct = useMemo(
    () => accounts.find((a) => a.id === activeAcctId) ?? accounts[0] ?? null,
    [accounts, activeAcctId]
  );

  useEffect(() => {
    activeAcctRef.current = activeAcct;
  }, [activeAcct]);

  useEffect(() => {
    void callBackend("bootstrap_local_stack")
      .catch(() => {})
      .finally(() => {
        void refreshCore();
        void refreshWallet();
      });
    const timer = window.setInterval(() => {
      void refreshCore();
      const cur = activeAcctRef.current;
      if (cur?.address) {
        callBackend<WalletBalanceDto>("fetch_wallet_balance", { address: cur.address })
          .then((b) => {
            if (activeAcctRef.current?.id === cur.id) {
              setBalance(b);
            }
          })
          .catch(() => {});
      }
    }, 4000);
    return () => clearInterval(timer);
  }, [refreshCore, refreshWallet]);

  useEffect(() => {
    if (!contextMenu) return;
    const close = () => setContextMenu(null);
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setContextMenu(null);
    };
    window.addEventListener("mousedown", close);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("mousedown", close);
      window.removeEventListener("keydown", onKey);
    };
  }, [contextMenu]);

  const handleContextMenu = (e: React.MouseEvent<HTMLDivElement>) => {
    const target = e.target as HTMLElement | null;
    if (target?.closest("input, textarea, [contenteditable='true']")) return;
    const sel = window.getSelection()?.toString() ?? "";
    if (sel.trim().length > 0) return;
    e.preventDefault();
    const x = Math.min(e.clientX, Math.max(8, window.innerWidth - 180));
    const y = Math.min(e.clientY, Math.max(8, window.innerHeight - 60));
    setContextMenu({ x, y });
  };

  useEffect(() => {
    if (!minerPayout) {
      const candidate = activeAcct?.address || minerStatus?.payout_address || "";
      if (candidate) setMinerPayout(candidate);
    }
  }, [activeAcct, minerStatus, minerPayout]);

  useEffect(() => {
    if (tab !== "miner") return;
    const poll = () => {
      callBackend<MinerTelemetryDto>("fetch_miner_status").then(setMinerStatus).catch(() => {});
    };
    poll();
    const tmr = window.setInterval(poll, 1500);
    return () => clearInterval(tmr);
  }, [tab]);

  const handleLockSession = async () => {
    try {
      await callBackend("lock_session");
      const st = await callBackend<{ locked: boolean; requires_passphrase_to_unlock: boolean }>(
        "get_session_lock_status"
      ).catch(() => ({ locked: true, requires_passphrase_to_unlock: false }));
      setLocked(true);
      setRequiresPassToUnlock(Boolean(st.requires_passphrase_to_unlock));
      setUnlockPass("");
      notify("info", "Wallet session locked (drafts cleared, signing disabled)");
    } catch (e) {
      notify("bad", String(e));
    }
  };

  const handleUnlockSession = async () => {
    try {
      await callBackend("unlock_session", {
        passphrase: requiresPassToUnlock ? unlockPass : null,
      });
      setLocked(false);
      setUnlockPass("");
      notify("ok", "Wallet session unlocked");
    } catch (e) {
      notify("bad", String(e));
    }
  };

  const handleSelectAccount = async (id: string) => {
    setActiveAcctId(id);
    try {
      await callBackend("set_active_wallet_account", { accountId: id });
      await refreshWallet(id);
    } catch (e) {
      notify("bad", String(e));
    }
  };

  const handleReorderAccounts = async (orderedIds: string[]) => {
    // Optimistically update tab strip order immediately
    setAccounts((prev) => {
      const map = new Map(prev.map((a) => [a.id, a]));
      const next: WalletAccount[] = [];
      for (const id of orderedIds) {
        const a = map.get(id);
        if (a) next.push(a);
      }
      return next;
    });
    try {
      await callBackend("reorder_wallet_accounts", { orderedIds });
    } catch (e) {
      notify("bad", String(e));
      void refreshWallet();
    }
  };

  const handleCreateWallet = async () => {
    if (!newAcctLabel.trim()) {
      notify("warn", "Enter a wallet label.");
      return;
    }
    try {
      const view = await callBackend<WalletAccountsViewDto>("create_wallet_account", {
        label: newAcctLabel.trim(),
        passphrase: newAcctPass.trim() ? newAcctPass : null,
      });
      setNewAcctLabel("");
      setNewAcctPass("");
      setCreateModalOpen(false);
      notify("ok", "New local wallet created");
      await refreshWallet(view.active_account_id);
    } catch (e) {
      notify("bad", String(e));
    }
  };

  const handleMinerAction = async (action: "start" | "pause" | "resume" | "stop") => {
    if (action === "start") {
      const payout = (minerPayout || activeAcct?.address || "").trim();
      if (!payout.startsWith("ut21") || payout.length < 40) {
        notify("warn", "Enter a valid UPOW-TESTNET-2 payout address (ut21...) before starting.");
        return;
      }
    }
    setMinerBusy(true);
    try {
      const dutyClamped = Math.min(100, Math.max(10, Math.round(Number(minerDuty) || 50)));
      const threadsArg = minerThreads > 0 ? Math.min(64, Math.round(minerThreads)) : null;
      const res = await callBackend<MinerTelemetryDto>("control_miner", {
        action,
        payoutAddress: action === "start" ? (minerPayout || activeAcct?.address || "").trim() : null,
        mode: action === "start" ? minerMode : null,
        cpuDutyPct: action === "start" ? dutyClamped : null,
        threads: action === "start" ? threadsArg : null,
      });
      setMinerStatus(res);
      notify("ok", `Miner ${action}: ${res.state}`);
    } catch (e) {
      notify("bad", String(e));
    } finally {
      setMinerBusy(false);
    }
  };

  const changePool = async (action: "start" | "stop" | "approve") => {
    setMinerBusy(true);
    poolRequest.current++;
    try {
      const next = await callBackend<PoolStatus>("pool_control", action === "approve"
        ? {action, review: pool.review} : action === "stop" ? {action} : {
        action, profile: poolProfile, server: poolServer.trim(), pin: poolPin.trim(), payout: minerPayout.trim(),
        threads: minerThreads || 1, duty: minerDuty,
      });
      if (action !== "approve") confirmedPool.current = action === "start" && next.active
        ? {server:poolServer.trim(),pin:poolPin.trim(),profile:poolProfile} : null;
      setPool(next);
    } catch (err) {
      notify("bad", String(err));
    } finally {
      poolRequest.current++;
      setMinerBusy(false);
    }
  };

  const tipH = safeBigInt(status?.active_tip?.height);
  const safeBlocks = useMemo(() => (Array.isArray(blocks) ? blocks : []), [blocks]);

  const shortHr = useMemo(() => {
    const samples = safeBlocks
      .filter((b) => typeof b.work_hex === "string" && /^[0-9a-f]+$/i.test(b.work_hex) && typeof b.timestamp === "number")
      .map((b) => ({ height: b.height, timestamp: b.timestamp as number, cumWork: BigInt("0x" + b.work_hex) }));
    return computeShortWindowHashrate(samples, Math.floor(Date.now() / 1000));
  }, [safeBlocks]);

  const diagHr = useMemo(() => normalizeHashrate(hashrateRaw), [hashrateRaw]);
  const relDiff = useMemo(
    () => (safeBlocks[0]?.target_hex ? relativeDifficultyFromTargetHex(safeBlocks[0].target_hex) : null),
    [safeBlocks]
  );

  const chartPoints = useMemo(
    () =>
      safeBlocks.map((b) => ({
        height: b.height,
        bytes: b.raw_bytes ?? null,
        txCount: b.tx_count ?? null,
        timestamp: b.timestamp ?? null,
      })),
    [safeBlocks]
  );

  const mState = (minerStatus?.state ?? "stopped").toLowerCase();
  const isMining = mState === "running" || mState === "mining" || mState === "hashing";

  return (
    <div className="desk-shell" onContextMenu={handleContextMenu}>
      <TitleBar
        animationsEnabled={animationsEnabled}
        locked={locked}
      />

      <div className="desk-body">
        <SidebarRail activeTab={tab} onSelectTab={setTab} />

        <main className="desk-main">
          {locked ? (
            <div className="upow-card" style={{ maxWidth: 420, display: "grid", gap: 12 }}>
              <h2 style={{ margin: 0 }}>Session Locked</h2>
              <p style={{ color: "var(--muted)", fontSize: 13, margin: 0 }}>
                All transfer drafts are cleared and signing is blocked in Rust until you unlock the session.
              </p>
              {requiresPassToUnlock && (
                <div>
                  <label className="upow-label" htmlFor="desk-unlock-pass">Wallet Password</label>
                  <input
                    id="desk-unlock-pass"
                    type="password"
                    className="upow-input"
                    placeholder="Enter wallet password"
                    value={unlockPass}
                    onChange={(e) => setUnlockPass(e.target.value)}
                  />
                </div>
              )}
              <button
                type="button"
                className="upow-btn primary"
                disabled={requiresPassToUnlock && !unlockPass}
                onClick={() => void handleUnlockSession()}
              >
                Unlock Session
              </button>
            </div>
          ) : (
            <>
              {tab === "overview" && (() => {
                const dbBytes = Number(safeBigInt(storageStatus?.db_file_bytes));
                const walBytes = Number(safeBigInt(storageStatus?.wal_file_bytes));
                const shmBytes = Number(safeBigInt(storageStatus?.shm_file_bytes));
                const spoolBytes = Number(safeBigInt(storageStatus?.spool_bytes_measured ?? storageStatus?.spool_bytes));
                const sqliteFilesBytes = storageStatus?.sqlite_files_bytes
                  ? Number(safeBigInt(storageStatus.sqlite_files_bytes))
                  : dbBytes + walBytes + shmBytes;
                const totalWithSpoolBytes = storageStatus?.total_storage_bytes
                  ? Number(safeBigInt(storageStatus.total_storage_bytes))
                  : sqliteFilesBytes + spoolBytes;
                const retentionMode = storageStatus?.effective_retention_mode
                  ?? (status ? (status.archive_enabled ? "archive" : "pruned") : "unknown");
                const modeLabel =
                  retentionMode === "archive"
                    ? "Archive"
                    : retentionMode === "archive_with_prior_pruning"
                      ? "Archive (prior prune)"
                      : retentionMode === "pruned"
                        ? "Pruned"
                        : "Unknown";
                const storageHeading =
                  retentionMode === "archive" || retentionMode === "archive_with_prior_pruning"
                    ? "Archive Storage"
                    : retentionMode === "pruned"
                      ? "Pruned Storage"
                      : "Node Storage";
                const prunedBelow = safeBigInt(storageStatus?.pruned_below_height);
                const hasStorage = storageStatus !== null;
                const obsTime = storageStatus?.measured_at_unix
                  ? new Date(Number(storageStatus.measured_at_unix) * 1000).toISOString().slice(11, 19) + " UTC"
                  : null;
                return (
                  <div style={{ display: "grid", gap: 16, width: "100%" }}>
                    <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                      <h1 style={{ margin: 0 }}>Overview</h1>
                      <Tooltip content="Estimated from the last 12 completed block intervals. Silence does not prove zero network hashing." label="Metric scope" />
                    </div>

                    {/* Primary Row */}
                    <div className="upow-metric-grid">
                      <MetricCard
                        label="Block Height"
                        value={status ? Number(status.active_tip.height).toLocaleString("en-US") : "—"}
                      />
                      <MetricCard
                        label="Estimated Network Hashrate"
                        value={
                          shortHr.displayState === "stale"
                            ? "Quiet / Stale"
                            : shortHr.estimatedHps !== null
                              ? formatHashrateAuto(shortHr.estimatedHps)
                              : diagHr.estimatedHps !== null
                                ? formatHashrateAuto(diagHr.estimatedHps)
                                : shortHr.displayState === "warming_up"
                                  ? "Warming up"
                                  : "Unavailable"
                        }
                        sub={
                          shortHr.displayState === "stale"
                            ? `No block for ${formatBlockAge(shortHr.tipAgeSecs)}`
                            : shortHr.estimatedHps !== null
                              ? `12-block avg · Last block ${formatBlockAge(shortHr.tipAgeSecs)}`
                              : diagHr.displayState
                        }
                      />
                      <MetricCard
                        label="Relative Difficulty"
                        value={relDiff ?? "—"}
                        sub={`Target ${TARGET_BLOCK_SECONDS}s`}
                      />
                      <MetricCard
                        label="Block Time"
                        value={shortHr.avgBlockSeconds !== null ? `${shortHr.avgBlockSeconds.toFixed(1)}s` : `—`}
                        sub={`Target ${TARGET_BLOCK_SECONDS}s · ${shortHr.intervalCount || 0} intervals`}
                      />
                    </div>

                    {/* Recent Block Sizes + Halving Schedule */}
                    <div className="desk-two-col">
                      <BlockSizeChart
                        points={chartPoints}
                        onSelectHeight={(h) => {
                          setExplorerQuery(String(h));
                          setTab("explorer");
                        }}
                      />
                      <HalvingScheduleChart
                        currentHeight={tipH}
                        observedAvgBlockSecs={shortHr.avgBlockSeconds ?? diagHr.actualAvgBlockSecs}
                      />
                    </div>

                    {/* Mining Calculator (below Recent Block Sizes + Halving) */}
                    <MiningCalculator
                      networkHashrateHps={shortHr.displayState === "stale" ? null : (shortHr.estimatedHps ?? diagHr.estimatedHps)}
                      networkState={shortHr.displayState === "stale" ? "stale" : shortHr.estimatedHps !== null ? "live" : diagHr.displayState}
                      currentHeight={tipH}
                      localMinerHps={isMining && minerStatus ? minerStatus.hashes_per_sec : null}
                    />

                    {/* Network Status & Archive Storage (below Mining Calculator) */}
                    <section className="upow-card" style={{ display: "grid", gap: 14 }}>
                      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
                        <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                          <Activity size={16} style={{ color: "var(--accent-strong)" }} />
                          <h2 style={{ margin: 0, fontSize: 15 }}>Network Status &amp; {storageHeading}</h2>
                        </div>
                        <StatusBadge tone={status?.ready ? "ok" : "warn"}>
                          {status?.ready ? "Node Ready" : status ? "Syncing / Not Ready" : "Offline"}
                        </StatusBadge>
                      </div>
                      <div className="upow-metric-grid">
                        <MetricCard
                          label="Connected Peers"
                          value={status?.peer_count ?? "—"}
                          sub={status?.ready ? "Validated P2P session" : "Waiting for peers"}
                        />
                        <MetricCard
                          label="Mempool"
                          value={status?.mempool_tx_count ?? "—"}
                          sub="Pending transactions"
                        />
                        <MetricCard
                          label="Node Mode"
                          value={status || storageStatus ? modeLabel : "—"}
                          sub={
                            storageStatus
                              ? `${storageStatus.owner_index_enabled ? "Owner index on" : "Owner index off"} · ${
                                  prunedBelow > 0n ? `Pruned below #${prunedBelow.toLocaleString("en-US")}` : "None pruned"
                                }`
                              : "Waiting for node"
                          }
                        />
                        <MetricCard
                          label="SQLite files + spool"
                          value={hasStorage ? formatBytes(totalWithSpoolBytes) : "—"}
                          sub={
                            hasStorage
                              ? `SQLite files ${formatBytes(sqliteFilesBytes)} (DB ${formatBytes(dbBytes)} · WAL ${formatBytes(walBytes)} · SHM ${formatBytes(shmBytes)}) · Spool ${formatBytes(spoolBytes)}${obsTime ? ` · ${obsTime}` : ""}`
                              : "Unavailable"
                          }
                          tone="ok"
                        />
                      </div>
                      {hasStorage && (
                        <div className="overview-storage-strip">
                          <span><Database size={13} /> Blocks stored: <strong className="tabular">{Number(storageStatus.block_count).toLocaleString("en-US")}</strong></span>
                          <span><HardDrive size={13} /> Headers: <strong className="tabular">{Number(storageStatus.header_count).toLocaleString("en-US")}</strong></span>
                          <span><Server size={13} /> UTXOs: <strong className="tabular">{Number(storageStatus.utxo_count).toLocaleString("en-US")}</strong></span>
                          <span>Pruned blocks: <strong className="tabular">{Number(storageStatus.pruned_block_count).toLocaleString("en-US")}</strong></span>
                          <span>Allocated: <strong className="tabular">{formatBytes(Number(safeBigInt(storageStatus.allocated_bytes)))}</strong></span>
                          <span>Reusable: <strong className="tabular">{formatBytes(Number(safeBigInt(storageStatus.reusable_bytes)))}</strong></span>
                        </div>
                      )}
                    </section>
                  </div>
                );
              })()}

              {tab === "wallet" && (
                <WalletView
                  accounts={accounts}
                  activeAcct={activeAcct}
                  balance={balance}
                  contacts={contacts}
                  tipHeight={status?.active_tip?.height ?? "0"}
                  mempoolTxCount={status?.mempool_tx_count ?? 0}
                  masked={masked}
                  onSelectAccount={(id) => void handleSelectAccount(id)}
                  onOpenCreateWallet={() => setCreateModalOpen(true)}
                  onRefreshWallet={() => void refreshWallet()}
                  onNotify={notify}
                />
              )}

              {tab === "explorer" && (
                <ExplorerView
                  blocks={safeBlocks}
                  initialQuery={explorerQuery}
                  onNotify={notify}
                />
              )}

              {tab === "miner" && (
                <div style={{ display: "grid", gap: 16, width: "100%" }}>
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                    <h1 style={{ margin: 0 }}>Miner</h1>
                    <label className="upow-label">Mining mode
                      <select className="upow-input" value={poolMode ? "pool" : "solo"}
                        disabled={minerBusy || pool.active || isMining || mState === "paused" || mState === "waiting_for_sync"}
                        onChange={e => setPoolMode(e.target.value === "pool")}>
                        <option value="solo">Solo</option>
                        <option value="pool">Pool (closed pilot)</option>
                      </select>
                    </label>
                    {poolMode ? <StatusBadge tone={pool.state === "hashing" ? "ok" : "warn"}>{pool.state}</StatusBadge> :
                    <StatusBadge tone={isMining ? "ok" : mState === "paused" ? "warn" : "bad"}>
                      {minerStatus?.state ?? "stopped"}
                    </StatusBadge>}
                  </div>
                  {poolMode ? <>
                    <div className="upow-metric-grid" aria-live="polite">
                      <MetricCard label="Session rate" value={formatHashrateAuto(pool.hps ?? 0)} />
                      <MetricCard label="Accepted shares" value={pool.accepted ?? 0} />
                      <MetricCard label="Rejected shares" value={pool.rejected ?? 0} />
                      <MetricCard label="Unacknowledged shares" value={pool.unresolved ?? 0} />
                      <MetricCard label="Attempts" value={pool.attempts ?? 0} />
                    </div>
                    <div className="upow-card responsive-form-stack">
                      <p>Verify the pool ID independently. A share records work. Only a successful block can pay rewards, subject to 100-block maturity.</p>
                      <label>Share profile
                        <select className="upow-input" value={poolProfile} disabled={pool.active || minerBusy}
                          onChange={e => setPoolProfile(e.target.value === "mini" ? "mini" : "standard")}>
                          <option value="standard">Standard (15 to 30 seconds)</option>
                          <option value="mini">Mini (45 seconds)</option>
                        </select>
                      </label>
                      <p>Both profiles share a work-weighted window. The pilot charges 0% with no minimum. The first empty-window job pays the operator fallback. Stale work earns no credit.</p>
                      <label>Private pool IP and port
                        <input className="upow-input mono" value={poolServer} disabled={pool.active || minerBusy} placeholder="127.0.0.1:3333" onChange={e => setPoolServer(e.target.value)} />
                      </label>
                      <label>Pool ID
                        <input className="upow-input mono" value={poolPin} disabled={pool.active || minerBusy} maxLength={64} placeholder="64 hexadecimal digits" onChange={e => setPoolPin(e.target.value)} />
                      </label>
                      <label>Payout address
                        <input className="upow-input mono" value={minerPayout} disabled={pool.active || minerBusy} onChange={e => setMinerPayout(e.target.value)} />
                      </label>
                      <label>Threads (128 MiB each)
                        <input className="upow-input" type="number" min={1} max={16} value={minerThreads || 1} disabled={pool.active || minerBusy} onChange={e => setMinerThreads(Number(e.target.value))} />
                      </label>
                      <label>CPU duty {minerDuty}%
                        <input type="range" min={10} max={100} value={minerDuty} disabled={pool.active || minerBusy} onChange={e => setMinerDuty(Number(e.target.value))} />
                      </label>
                      {pool.state === "review" && pool.review && pool.fallback && (
                        <section aria-label="Review pool payout" aria-live="polite">
                          <h3>Check the first payout</h3>
                          <p>An empty work window pays the full block reward to this operator address.</p>
                          <p className="mono" style={{overflowWrap:"anywhere"}}>{pool.fallback}</p>
                          <p>Verify it with the operator. Approval expires in 60 seconds. No mining has started.</p>
                          <button type="button" className="upow-btn primary" disabled={minerBusy}
                            onClick={() => void changePool("approve")}>Approve and start mining</button>
                        </section>
                      )}
                      {pool.state === "pool_error" && <p role="alert">Connection failed. Check the endpoint, network and pool ID.</p>}
                      <button type="button" className={pool.active ? "upow-btn danger" : "upow-btn primary"}
                        disabled={minerBusy || (!pool.active && (!poolServer || !minerPayout || !/^[a-fA-F0-9]{64}$/.test(poolPin) || minerThreads > 16 || minerThreads < 0))}
                        onClick={() => void changePool(pool.active ? "stop" : "start")}>
                        {pool.active ? (pool.state === "hashing" ? "Stop pool mining" : "Cancel connection") : "Connect and review"}
                      </button>
                    </div>
                  </> : <>
                  <div className="upow-metric-grid">
                    <MetricCard label="Hashrate" value={minerStatus ? formatHashrateAuto(minerStatus.hashes_per_sec) : "0.00 H/s"} />
                    <MetricCard label="Threads" value={minerStatus?.worker_threads ?? 0} />
                    <MetricCard label="Accepted Blocks" value={minerStatus?.accepted_blocks ?? "0"} />
                    <MetricCard label="Attempts" value={minerStatus?.attempts_total ?? "0"} />
                  </div>

                  <div className="upow-card responsive-form-stack">
                    <div>
                      <label className="upow-label" htmlFor="desk-miner-payout">Payout Address (ut21...)</label>
                      <input
                        id="desk-miner-payout"
                        className="upow-input mono"
                        value={minerPayout}
                        onChange={(e) => setMinerPayout(e.target.value)}
                      />
                    </div>
                    <div className="responsive-three-col">
                      <div>
                        <label className="upow-label" htmlFor="desk-miner-mode">Mode</label>
                        <select
                          id="desk-miner-mode"
                          className="upow-select"
                          value={minerMode}
                          onChange={(e) => setMinerMode(e.target.value as typeof minerMode)}
                        >
                          <option value="multi-scratch">Multi-scratch</option>
                          <option value="two-scratch">Two-scratch</option>
                          <option value="single-scratch">Single-scratch</option>
                        </select>
                      </div>
                      <div>
                        <label className="upow-label" htmlFor="desk-miner-duty">Work / Rest Duty %</label>
                        <input
                          id="desk-miner-duty"
                          type="number"
                          min={10}
                          max={100}
                          className="upow-input tabular"
                          value={minerDuty}
                          onChange={(e) => setMinerDuty(Number(e.target.value))}
                        />
                      </div>
                      <div>
                        <label className="upow-label" htmlFor="desk-miner-threads">Threads (0=auto)</label>
                        <input
                          id="desk-miner-threads"
                          type="number"
                          min={0}
                          max={64}
                          className="upow-input tabular"
                          value={minerThreads}
                          onChange={(e) => setMinerThreads(Number(e.target.value))}
                        />
                      </div>
                    </div>
                    <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                      {!isMining && mState !== "paused" && (
                        <button type="button" className="upow-btn primary" disabled={minerBusy} onClick={() => void handleMinerAction("start")}>
                          <Play size={14} />
                          Start Mining
                        </button>
                      )}
                      {isMining && (
                        <button type="button" className="upow-btn" disabled={minerBusy} onClick={() => void handleMinerAction("pause")}>
                          <Pause size={14} />
                          Pause
                        </button>
                      )}
                      {mState === "paused" && (
                        <button type="button" className="upow-btn primary" disabled={minerBusy} onClick={() => void handleMinerAction("resume")}>
                          <Play size={14} />
                          Resume
                        </button>
                      )}
                      {(isMining || mState === "paused") && (
                        <button type="button" className="upow-btn danger" disabled={minerBusy} onClick={() => void handleMinerAction("stop")}>
                          <Square size={14} />
                          Stop
                        </button>
                      )}
                    </div>
                  </div>
                  </>}
                </div>
              )}

              {tab === "policies" && (
                <div style={{ display: "grid", gap: 16, width: "100%" }}>
                  <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                    <Shield size={20} style={{ color: "var(--accent-strong)" }} />
                    <h1 style={{ margin: 0 }}>Policies</h1>
                  </div>
                  <div className="desk-two-col">
                    <div className="upow-card responsive-form-stack" style={{ alignContent: "start" }}>
                      <h2 style={{ margin: 0, fontSize: 15 }}>Multisig Descriptor</h2>
                      <div style={{ fontSize: 12.5, color: "var(--muted)" }}>
                        Derives a deterministic P2SH-style <code>ut21...</code> address offline — no transaction is written to a block until you send UPOW to that descriptor address.
                      </div>
                      <div className="responsive-policy-ms">
                        <input type="number" min={1} className="upow-input tabular" aria-label="Threshold" value={msThreshold} onChange={(e) => setMsThreshold(Number(e.target.value))} />
                        <input className="upow-input mono" placeholder="Comma-separated ut21... member addresses" value={msMembers} onChange={(e) => setMsMembers(e.target.value)} />
                      </div>
                      <button
                        type="button"
                        className="upow-btn primary"
                        style={{ justifySelf: "start" }}
                        onClick={() => {
                          const members = msMembers.split(",").map((s) => s.trim()).filter(Boolean);
                          void callBackend<Record<string, unknown>>("create_multisig_descriptor", { threshold: msThreshold, members })
                            .then((res) => { setMsResult(res); notify("ok", "Multisig descriptor created"); })
                            .catch((e) => notify("bad", String(e)));
                        }}
                      >
                        Create Descriptor
                      </button>
                      {msResult && (
                        <div className="kv-box">
                          <div className="kv-box-label">Descriptor Address</div>
                          <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                            <div className="kv-box-val mono" style={{ fontSize: 12 }}>{String(msResult.address ?? msResult.commitment_hex ?? "Created")}</div>
                            {typeof msResult.address === "string" && (
                              <button
                                type="button"
                                className="upow-btn sm ghost"
                                onClick={() => {
                                  void navigator.clipboard?.writeText(String(msResult.address)).then(() => notify("ok", "Multisig address copied"));
                                }}
                              >
                                <Copy size={12} />
                                Copy
                              </button>
                            )}
                          </div>
                        </div>
                      )}
                    </div>

                    <div className="upow-card responsive-form-stack" style={{ alignContent: "start" }}>
                      <h2 style={{ margin: 0, fontSize: 15 }}>Timelock Descriptor</h2>
                      <div style={{ fontSize: 12.5, color: "var(--muted)" }}>
                        Derives a deterministic P2SH-style <code>ut21...</code> address offline — no transaction is written to a block until you send UPOW to that descriptor address.
                      </div>
                      <div className="responsive-policy-tl">
                        <select className="upow-select" value={tlMode} onChange={(e) => setTlMode(e.target.value as typeof tlMode)}>
                          <option value="relative_blocks">Relative Blocks</option>
                          <option value="absolute_height">Absolute Height</option>
                        </select>
                        <input type="number" min={1} className="upow-input tabular" aria-label="Lock blocks" value={tlBlocks} onChange={(e) => setTlBlocks(Number(e.target.value))} />
                        <input className="upow-input mono" placeholder="Recipient ut21..." value={tlAddr} onChange={(e) => setTlAddr(e.target.value)} />
                      </div>
                      <button
                        type="button"
                        className="upow-btn primary"
                        style={{ justifySelf: "start" }}
                        onClick={() => {
                          void callBackend<Record<string, unknown>>("create_timelock_descriptor", { mode: tlMode, lockBlocks: tlBlocks, recipient: tlAddr.trim() })
                            .then((res) => { setTlResult(res); notify("ok", "Timelock descriptor created"); })
                            .catch((e) => notify("bad", String(e)));
                        }}
                      >
                        Create Timelock
                      </button>
                      {tlResult && (
                        <div className="kv-box">
                          <div className="kv-box-label">Descriptor Address</div>
                          <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                            <div className="kv-box-val mono" style={{ fontSize: 12 }}>{String(tlResult.address ?? tlResult.commitment_hex ?? "Created")}</div>
                            {typeof tlResult.address === "string" && (
                              <button
                                type="button"
                                className="upow-btn sm ghost"
                                onClick={() => {
                                  void navigator.clipboard?.writeText(String(tlResult.address)).then(() => notify("ok", "Timelock address copied"));
                                }}
                              >
                                <Copy size={12} />
                                Copy
                              </button>
                            )}
                          </div>
                        </div>
                      )}
                    </div>
                  </div>
                </div>
              )}

              {tab === "settings" && (
                <SettingsView
                  animationsEnabled={animationsEnabled}
                  onToggleAnimations={setAnimationsEnabled}
                  masked={masked}
                  onToggleMask={() => setMasked((v) => !v)}
                  locked={locked}
                  onToggleLock={() => (locked ? void handleUnlockSession() : void handleLockSession())}
                  updateOutcome={updateOutcome}
                  onUpdateOutcome={setUpdateOutcome}
                  onNotify={notify}
                />
              )}
            </>
          )}
        </main>
      </div>

      <BottomFooter
        status={status}
        minerStatus={minerStatus}
        minerBusy={minerBusy}
        updateOutcome={updateOutcome}
        onMinerAction={(a) => void handleMinerAction(a)}
        onOpenMiner={() => setTab("miner")}
        onOpenUpdates={() => setTab("settings")}
      />

      <ConfirmDialog
        open={createModalOpen}
        title="Create New Wallet"
        confirmLabel="Create Wallet"
        body={
          <div style={{ display: "grid", gap: 10 }}>
            <div>
              <label className="upow-label" htmlFor="new-wallet-label">Wallet Label</label>
              <input
                id="new-wallet-label"
                className="upow-input"
                placeholder="e.g. Mining Rewards"
                value={newAcctLabel}
                onChange={(e) => setNewAcctLabel(e.target.value)}
              />
            </div>
            <div>
              <label className="upow-label" htmlFor="new-wallet-pass">Optional Password (leave blank for OS auto-unlock)</label>
              <input
                id="new-wallet-pass"
                type="password"
                className="upow-input"
                placeholder="Leave blank to avoid password prompts on this device"
                value={newAcctPass}
                onChange={(e) => setNewAcctPass(e.target.value)}
              />
            </div>
          </div>
        }
        onCancel={() => setCreateModalOpen(false)}
        onConfirm={() => void handleCreateWallet()}
      />

      {contextMenu && (
        <div
          role="menu"
          onMouseDown={(e) => e.stopPropagation()}
          style={{
            position: "fixed",
            left: contextMenu.x,
            top: contextMenu.y,
            zIndex: 9999,
            minWidth: 164,
            padding: 4,
            borderRadius: 8,
            border: "1px solid var(--line-subtle)",
            background: "var(--surface-2, #181a1f)",
            boxShadow: "0 10px 30px rgba(0, 0, 0, 0.45)",
          }}
        >
          <button
            type="button"
            role="menuitem"
            className="upow-btn sm ghost"
            style={{ width: "100%", justifyContent: "flex-start" }}
            onClick={() => {
              setContextMenu(null);
              void refreshCore();
              void refreshWallet();
              notify("info", "UI refreshed");
            }}
          >
            Refresh UI
          </button>
        </div>
      )}

      <ToastHost toasts={toasts} onDismiss={dismissToast} />
    </div>
  );
}
