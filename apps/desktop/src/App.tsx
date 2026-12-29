import React, { useCallback, useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  APP_VERSION,
  CHAIN_ID,
  DEFAULT_BOOTSTRAP_PEER,
  NETWORK_NAME,
  RELEASE_TAG_URL,
  VCREDIST_URL,
  formatAtomic,
  formatBytes,
  formatCountdown,
  normalizeHashrate,
  relativeDifficultyFromTargetHex,
  rewardInfo,
  t,
  type Locale,
} from "@upow/network-model";
import {
  AddressCard,
  BlockSizeChart,
  ConfirmDialog,
  LanguageToggle,
  MetricCard,
  StatusBadge,
  ThemeToggle,
  UpowMark,
} from "@upow/ui";

type NavTab = "overview" | "wallet" | "policies" | "explorer" | "miner" | "status" | "settings";
type WalletSubTab = "send" | "multi" | "burn" | "receive" | "history" | "contacts" | "recovery";

interface NodeStatus {
  network: string;
  node_version: string;
  active_tip: { id: string; height: string; timestamp: string; work_hex: string };
  ready: boolean;
  syncing: boolean;
  archive_enabled: boolean;
  peer_count: number;
  mempool_tx_count: number;
  poisoned: boolean;
  pruned_below_height: string;
}

interface WalletAccount {
  id: string;
  label: string;
  address: string;
  owner_hex?: string;
}

interface WalletAccountsViewDto {
  active_account_id: string;
  accounts: WalletAccount[];
  secure_store_backend: string;
  needs_passphrase_setup: boolean;
}

interface RecentBlockSummary {
  height: number;
  block_id: string;
  raw_bytes?: number;
  tx_count?: number;
  target_hex?: string;
}

interface RecentBlocksPageDto {
  tip_height: number;
  tip_id: string;
  pruned_below_height: number;
  items: RecentBlockSummary[];
}

interface MinerTelemetryDto {
  state: string;
  pause_reason?: string | null;
  mode: string;
  payout_address?: string | null;
  scratch_count_total: number;
  scratch_count_miner: number;
  worker_threads: number;
  attempts_total: string;
  hashes_per_sec: number;
  job_id?: string | null;
  job_age_ms: string;
  found_blocks: string;
  accepted_blocks: string;
  rejected_candidates: string;
  stale_jobs: string;
  cpu_duty_pct: number;
  node_connected: boolean;
  active_height: string;
  last_error?: string | null;
}

function safeBigInt(value: unknown): bigint {
  if (typeof value === "bigint") return value >= 0n ? value : 0n;
  if (typeof value === "number" && Number.isFinite(value) && value >= 0) {
    return BigInt(Math.floor(value));
  }
  const s = String(value ?? "").trim();
  if (/^\d+$/.test(s)) return BigInt(s);
  return 0n;
}

interface WalletBalanceDto {
  total_confirmed_atomic: string;
  mature_spendable_atomic: string;
  immature_coinbase_atomic: string;
  utxo_count: number;
}

interface ContactEntry {
  id: string;
  label: string;
  address: string;
  note?: string;
}

export function App() {
  const [tab, setTab] = useState<NavTab>("overview");
  const [walletTab, setWalletTab] = useState<WalletSubTab>("send");
  const [collapsed, setCollapsed] = useState(false);
  const [locale, setLocale] = useState<Locale>(() => (localStorage.getItem("upow_desk_locale") === "tr" ? "tr" : "en"));
  const [theme, setTheme] = useState<"dark" | "light">(() => (localStorage.getItem("upow_desk_theme") === "light" ? "light" : "dark"));
  const [locked, setLocked] = useState(false);
  const [notice, setNotice] = useState("");
  const [errorMsg, setErrorMsg] = useState("");

  // Node & Explorer state
  const [status, setStatus] = useState<NodeStatus | null>(null);
  const [hashrateRaw, setHashrateRaw] = useState<unknown>(null);
  const [blocks, setBlocks] = useState<RecentBlockSummary[]>([]);
  const [blockDetail, setBlockDetail] = useState<Record<string, unknown> | null>(null);
  const [peerInput, setPeerInput] = useState(DEFAULT_BOOTSTRAP_PEER);
  const [searchRef, setSearchRef] = useState("");

  // Miner state
  const [minerStatus, setMinerStatus] = useState<MinerTelemetryDto | null>(null);
  const [minerPayout, setMinerPayout] = useState("");
  const [minerMode, setMinerMode] = useState<"multi-scratch" | "two-scratch" | "single-scratch">("multi-scratch");
  const [minerDuty, setMinerDuty] = useState(50);
  const [minerThreads, setMinerThreads] = useState(0);
  const [minerBusy, setMinerBusy] = useState(false);
  const [minerError, setMinerError] = useState("");

  // Wallet & accounts
  const [accounts, setAccounts] = useState<WalletAccount[]>([]);
  const [activeAcct, setActiveAcct] = useState<WalletAccount | null>(null);
  const [balance, setBalance] = useState<WalletBalanceDto | null>(null);
  const [sendTo, setSendTo] = useState("");
  const [sendAmount, setSendAmount] = useState("");
  const [sendPass, setSendPass] = useState("");
  const [multiRows, setMultiRows] = useState<Array<{ addr: string; amt: string }>>([{ addr: "", amt: "" }]);
  const [burnAmount, setBurnAmount] = useState("");
  const [burnConfirmOpen, setBurnConfirmOpen] = useState(false);
  const [previewJson, setPreviewJson] = useState("");
  const [simReport, setSimReport] = useState<Record<string, unknown> | null>(null);
  const [contacts, setContacts] = useState<ContactEntry[]>([]);
  const [contactLabel, setContactLabel] = useState("");
  const [contactAddr, setContactAddr] = useState("");
  const [journal, setJournal] = useState<Array<Record<string, unknown>>>([]);
  const [newAcctLabel, setNewAcctLabel] = useState("");
  const [newAcctPass, setNewAcctPass] = useState("");

  // Policies
  const [msThreshold, setMsThreshold] = useState(2);
  const [msMembers, setMsMembers] = useState("");
  const [msResult, setMsResult] = useState<Record<string, unknown> | null>(null);
  const [tlMode, setTlMode] = useState<"absolute_height" | "relative_blocks">("relative_blocks");
  const [tlBlocks, setTlBlocks] = useState(100);
  const [tlAddr, setTlAddr] = useState("");
  const [tlResult, setTlResult] = useState<Record<string, unknown> | null>(null);

  // Updates
  const [updateCheck, setUpdateCheck] = useState<Record<string, unknown> | null>(null);

  useEffect(() => {
    document.documentElement.setAttribute("data-theme", theme);
    localStorage.setItem("upow_desk_theme", theme);
  }, [theme]);

  useEffect(() => {
    localStorage.setItem("upow_desk_locale", locale);
  }, [locale]);

  const refreshCore = useCallback(async () => {
    try {
      const st = await invoke<NodeStatus>("fetch_node_status");
      setStatus(st);
      setErrorMsg("");
      invoke<unknown>("fetch_network_hashrate").then(setHashrateRaw).catch(() => {});
      invoke<MinerTelemetryDto>("fetch_miner_status")
        .then((ms) => {
          setMinerStatus(ms);
          setMinerError("");
        })
        .catch((e) => setMinerError(String(e)));
      invoke<RecentBlocksPageDto>("fetch_chain_blocks", { fromHeight: null, limit: 24 })
        .then((page) => setBlocks(Array.isArray(page?.items) ? page.items : []))
        .catch(() => {});
    } catch (e) {
      setErrorMsg(String(e));
    }
  }, []);

  const refreshWallet = useCallback(async () => {
    try {
      const view = await invoke<WalletAccountsViewDto>("list_wallet_accounts");
      const accts = Array.isArray(view?.accounts) ? view.accounts : [];
      setAccounts(accts);
      const act = accts.find((a) => a.id === view?.active_account_id) ?? accts[0] ?? null;
      setActiveAcct(act);
      if (act) {
        const b = await invoke<WalletBalanceDto>("fetch_wallet_balance", { address: act.address });
        setBalance(b);
      }
      invoke<ContactEntry[]>("list_contacts").then((c) => setContacts(Array.isArray(c) ? c : [])).catch(() => {});
      invoke<Array<Record<string, unknown>>>("list_tx_journal").then((j) => setJournal(Array.isArray(j) ? j : [])).catch(() => {});
    } catch {
      // Wallet may not be created yet
    }
  }, []);

  useEffect(() => {
    void invoke("bootstrap_local_stack").catch(() => {}).finally(() => {
      void refreshCore();
      void refreshWallet();
    });
    const timer = window.setInterval(() => { void refreshCore(); }, 4000);
    return () => clearInterval(timer);
  }, [refreshCore, refreshWallet]);

  useEffect(() => {
    if (!minerPayout) {
      const candidate = activeAcct?.address || minerStatus?.payout_address || "";
      if (candidate) setMinerPayout(candidate);
    }
  }, [activeAcct, minerStatus, minerPayout]);

  useEffect(() => {
    if (tab !== "miner") return;
    const poll = () => {
      invoke<MinerTelemetryDto>("fetch_miner_status")
        .then((ms) => {
          setMinerStatus(ms);
          setMinerError("");
        })
        .catch((e) => setMinerError(String(e)));
    };
    poll();
    const tmr = window.setInterval(poll, 1500);
    return () => clearInterval(tmr);
  }, [tab]);

  const handleMinerAction = async (action: "start" | "pause" | "resume" | "stop") => {
    if (action === "start") {
      const payout = minerPayout.trim();
      if (!payout.startsWith("ut21") || payout.length < 40) {
        setMinerError("Enter a valid UPOW-TESTNET-2 payout address (ut21...) before starting.");
        return;
      }
    }
    setMinerBusy(true);
    setMinerError("");
    try {
      const dutyClamped = Math.min(100, Math.max(10, Math.round(Number(minerDuty) || 50)));
      const threadsArg = minerThreads > 0 ? Math.min(64, Math.round(minerThreads)) : null;
      const res = await invoke<MinerTelemetryDto>("control_miner", {
        action,
        payoutAddress: action === "start" ? minerPayout.trim() : null,
        mode: action === "start" ? minerMode : null,
        cpuDutyPct: action === "start" ? dutyClamped : null,
        threads: action === "start" ? threadsArg : null,
      });
      setMinerStatus(res);
      setNotice(`Miner ${action}: ${res.state}`);
    } catch (e) {
      setMinerError(String(e));
    } finally {
      setMinerBusy(false);
    }
  };

  const hr = useMemo(() => normalizeHashrate(hashrateRaw), [hashrateRaw]);
  const tipH = safeBigInt(status?.active_tip?.height);
  const rInfo = useMemo(() => rewardInfo(tipH, hr.actualAvgBlockSecs), [tipH, hr.actualAvgBlockSecs]);
  const safeBlocks = useMemo(() => (Array.isArray(blocks) ? blocks : []), [blocks]);
  const relDiff = useMemo(() => (safeBlocks[0]?.target_hex ? relativeDifficultyFromTargetHex(safeBlocks[0].target_hex) : null), [safeBlocks]);
  const chartPoints = useMemo(
    () => [...safeBlocks].reverse().map((b) => ({ height: b.height, bytes: b.raw_bytes ?? null })),
    [safeBlocks]
  );

  const handleComputeMax = async (intent: "send" | "burn") => {
    if (!activeAcct) return;
    try {
      const res = await invoke<{ max_amount_atomic: string; fee_atomic: string }>("compute_max_transfer", {
        senderAddress: activeAcct.address,
        intent,
      });
      const val = formatAtomic(res.max_amount_atomic, 8).replace(/,/g, "");
      if (intent === "burn") setBurnAmount(val);
      else setSendAmount(val);
      setNotice(`Max (${intent}): ${val} UPOW (fee: ${res.fee_atomic} uni)`);
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  const handlePrepareMulti = async () => {
    if (!activeAcct) return;
    try {
      const rows = multiRows.filter((r) => r.addr.trim() && r.amt.trim()).map((r) => [r.addr.trim(), r.amt.trim()]);
      const plan = await invoke<Record<string, unknown>>("prepare_multi_send_plan", {
        senderAddress: activeAcct.address,
        recipients: rows,
        locale,
      });
      const json = JSON.stringify(plan, null, 2);
      setPreviewJson(json);
      const sim = await invoke<Record<string, unknown>>("simulate_transfer_plan", {
        senderAddress: activeAcct.address,
        planJson: json,
      });
      setSimReport(sim);
      setNotice("Multi-send plan prepared & simulated locally.");
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  const handlePrepareBurn = async () => {
    if (!activeAcct) return;
    try {
      const plan = await invoke<Record<string, unknown>>("prepare_burn_plan", {
        senderAddress: activeAcct.address,
        burnAmount: burnAmount.trim(),
        locale,
      });
      const json = JSON.stringify(plan, null, 2);
      setPreviewJson(json);
      const sim = await invoke<Record<string, unknown>>("simulate_transfer_plan", {
        senderAddress: activeAcct.address,
        planJson: json,
      });
      setSimReport(sim);
      setBurnConfirmOpen(true);
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  const handleSignSubmit = async () => {
    if (!previewJson || !sendPass) {
      setErrorMsg("Prepare a plan and enter your account passphrase.");
      return;
    }
    try {
      const res = await invoke<Record<string, unknown>>("sign_and_submit_bound_plan", {
        expectedPlanJson: previewJson,
        passphrase: sendPass,
        accountId: activeAcct?.id ?? null,
      });
      setSendPass("");
      setPreviewJson("");
      setBurnConfirmOpen(false);
      setNotice(`Submitted: ${String(res.txid ?? res.status ?? "ok")}`);
      void refreshWallet();
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  const navItems: Array<{ id: NavTab; icon: string; label: string }> = [
    { id: "overview", icon: "◈", label: t(locale, "navOverview") },
    { id: "wallet", icon: "◫", label: t(locale, "navWallet") },
    { id: "policies", icon: "⛨", label: t(locale, "navPolicies") },
    { id: "explorer", icon: "⌕", label: t(locale, "navExplorer") },
    { id: "miner", icon: "⛏", label: t(locale, "navMiner") },
    { id: "status", icon: "◉", label: t(locale, "navStatus") },
    { id: "settings", icon: "⚙", label: t(locale, "navSettings") },
  ];

  const appWin = () => {
    try { return getCurrentWindow(); } catch { return null; }
  };

  return (
    <div className="desk-shell">
      <header className="titlebar">
        <div className="titlebar-drag" data-tauri-drag-region>
          <UpowMark size={20} />
          <span>U-PoW Node Studio</span>
          <StatusBadge tone="accent">{t(locale, "networkBadge")}</StatusBadge>
          <StatusBadge tone={status?.ready && (status.peer_count ?? 0) > 0 ? "ok" : "warn"}>
            {!status ? "Connecting" : status.syncing ? "Syncing" : status.peer_count === 0 ? "Waiting for peers" : "Synced"}
          </StatusBadge>
          {locked && <StatusBadge tone="bad">Locked</StatusBadge>}
        </div>
        <div style={{ display: "flex", alignItems: "center", gap: 6, marginRight: 8 }}>
          <LanguageToggle locale={locale} onChange={setLocale} />
          <ThemeToggle theme={theme} onChange={setTheme} />
        </div>
        <div className="win-btns">
          <button type="button" className="win-btn" aria-label="Minimize" onClick={() => void appWin()?.minimize()}>–</button>
          <button type="button" className="win-btn" aria-label="Maximize" onClick={() => void appWin()?.toggleMaximize()}>□</button>
          <button type="button" className="win-btn close" aria-label="Close" onClick={() => void appWin()?.close()}>×</button>
        </div>
      </header>

      <div className="desk-body">
        <aside className={`sidebar ${collapsed ? "collapsed" : ""}`}>
          <button type="button" className="side-btn" aria-label="Toggle sidebar" onClick={() => setCollapsed((c) => !c)}>
            <span>{collapsed ? "»" : "«"}</span>
            <span className="side-label">Collapse</span>
          </button>
          {navItems.map((n) => (
            <button key={n.id} type="button" className="side-btn" aria-current={tab === n.id ? "page" : undefined} onClick={() => setTab(n.id)}>
              <span>{n.icon}</span>
              <span className="side-label">{n.label}</span>
            </button>
          ))}
        </aside>

        <main className="desk-main">
          {notice && <div className="upow-card" style={{ borderColor: "var(--ok)", marginBottom: 12, fontSize: 13 }}>{notice}</div>}
          {errorMsg && <div className="upow-card" style={{ borderColor: "var(--bad)", marginBottom: 12, fontSize: 13 }}>{errorMsg}</div>}

          {tab === "overview" && (
            <>
              <h1>{t(locale, "navOverview")}</h1>
              <div className="upow-metric-grid">
                <MetricCard label={t(locale, "blockHeight")} value={status?.active_tip.height ?? "—"} sub={`v${status?.node_version ?? APP_VERSION} · ${status?.archive_enabled ? "Archive" : "Pruned"}`} />
                <MetricCard label="Active nodes" value={status?.peer_count ?? "—"} sub="Directly connected excluding self" />
                <MetricCard label={t(locale, "networkRate")} value={hr.estimatedHps !== null ? `${hr.estimatedHps.toFixed(2)} H/s` : hr.displayState} sub={`${hr.sampleCount} samples · ${t(locale, "target120")}`} />
                <MetricCard label="Relative difficulty" value={relDiff ?? "—"} sub={t(locale, "target120")} />
                <MetricCard label={t(locale, "nextReduction")} value={rInfo.tailActive ? "Tail active" : `${rInfo.remainingBlocks?.toLocaleString("en-US")} blocks`} sub={formatCountdown(rInfo.remainingBlocks)} />
                <MetricCard label="Mempool" value={status?.mempool_tx_count ?? "—"} sub="Pending transactions" />
                <MetricCard label="Current subsidy" value={`${rInfo.currentSubsidyUpow.toLocaleString("en-US")} UPOW`} sub={t(locale, "uncapped")} />
              </div>
              <div style={{ marginTop: 20 }}>
                <BlockSizeChart points={chartPoints} onSelectHeight={(h) => { setSearchRef(String(h)); setTab("explorer"); }} />
              </div>
              <div style={{ display: "flex", gap: 8, marginTop: 16 }}>
                <button type="button" className="upow-btn" onClick={() => void invoke("restart_managed_node").then(() => setNotice("Node restarting...")).catch((e) => setErrorMsg(String(e)))}>Restart node</button>
                <button type="button" className="upow-btn danger" onClick={() => void invoke("stop_managed_node").then(() => setNotice("Node stopped.")).catch((e) => setErrorMsg(String(e)))}>Stop node</button>
                <button type="button" className="upow-btn" onClick={() => setLocked((l) => !l)}>{locked ? "Unlock UI" : "Lock UI"}</button>
              </div>
            </>
          )}

          {tab === "wallet" && (
            <>
              <h1>{t(locale, "navWallet")}</h1>
              <div className="upow-card" style={{ marginBottom: 16 }}>
                <div style={{ display: "flex", justifyContent: "space-between", flexWrap: "wrap", gap: 12 }}>
                  <div>
                    <div className="upow-label">Active account</div>
                    <select className="upow-select" value={activeAcct?.id ?? ""} onChange={async (e) => {
                      await invoke("set_active_wallet_account", { accountId: e.target.value }).catch(() => {});
                      void refreshWallet();
                    }}>
                      {accounts.map((a) => <option key={a.id} value={a.id}>{a.label} ({a.address.slice(0, 14)}…)</option>)}
                    </select>
                  </div>
                  <div className="upow-metric-grid" style={{ flex: 1 }}>
                    <MetricCard label="Spendable" value={balance ? `${formatAtomic(balance.mature_spendable_atomic)} UPOW` : "—"} />
                    <MetricCard label="Immature" value={balance ? `${formatAtomic(balance.immature_coinbase_atomic)} UPOW` : "—"} />
                    <MetricCard label="Confirmed total" value={balance ? `${formatAtomic(balance.total_confirmed_atomic)} UPOW` : "—"} />
                  </div>
                </div>
              </div>

              <div className="tab-strip">
                {(["send", "multi", "burn", "receive", "history", "contacts", "recovery"] as WalletSubTab[]).map((wt) => (
                  <button key={wt} type="button" className={walletTab === wt ? "upow-btn primary" : "upow-btn"} onClick={() => setWalletTab(wt)}>
                    {wt === "send" ? t(locale, "sendTab") : wt === "multi" ? t(locale, "multiSendTab") : wt === "burn" ? t(locale, "burnTab") : wt === "receive" ? t(locale, "receiveTab") : wt === "history" ? t(locale, "historyTab") : wt === "contacts" ? t(locale, "contactsTab") : "Recovery"}
                  </button>
                ))}
              </div>

              {walletTab === "send" && (
                <div className="upow-card">
                  <p style={{ fontSize: 13, color: "var(--muted)", marginTop: 0 }}>{t(locale, "feeCopy")}</p>
                  <label className="upow-label">Recipient (ut21...)</label>
                  <input className="upow-input mono" value={sendTo} onChange={(e) => setSendTo(e.target.value)} placeholder="ut21..." />
                  <label className="upow-label" style={{ marginTop: 8 }}>Amount (UPOW)</label>
                  <div style={{ display: "flex", gap: 8 }}>
                    <input className="upow-input" value={sendAmount} onChange={(e) => setSendAmount(e.target.value)} placeholder={locale === "tr" ? "0,00000000" : "0.00000000"} />
                    <button type="button" className="upow-btn" onClick={() => void handleComputeMax("send")}>{t(locale, "maxBtn")}</button>
                  </div>
                  <div style={{ display: "flex", gap: 8, marginTop: 12 }}>
                    <button type="button" className="upow-btn primary" disabled={locked || !activeAcct} onClick={async () => {
                      if (!activeAcct) return;
                      try {
                        const prev = await invoke<{ plan_json: string }>("prepare_unsigned_plan", {
                          senderAddress: activeAcct.address,
                          recipientAddress: sendTo.trim(),
                          amount: sendAmount.trim(),
                          fee: "0.00000001",
                          burn: "0",
                          outPlanPath: null,
                        });
                        setPreviewJson(prev.plan_json);
                        const sim = await invoke<Record<string, unknown>>("simulate_transfer_plan", {
                          senderAddress: activeAcct.address,
                          planJson: prev.plan_json,
                        });
                        setSimReport(sim);
                        setNotice("Plan prepared & simulated locally.");
                      } catch (e) { setErrorMsg(String(e)); }
                    }}>Prepare & {t(locale, "simulate")}</button>
                  </div>
                </div>
              )}

              {walletTab === "multi" && (
                <div className="upow-card">
                  <p style={{ fontSize: 13, color: "var(--muted)", marginTop: 0 }}>Atomic multi-recipient batch (max 128 outputs including change).</p>
                  {multiRows.map((row, idx) => (
                    <div key={idx} style={{ display: "flex", gap: 8, marginBottom: 8 }}>
                      <input className="upow-input mono" value={row.addr} placeholder="ut21..." onChange={(e) => setMultiRows((rs) => rs.map((x, i) => (i === idx ? { ...x, addr: e.target.value } : x)))} />
                      <input className="upow-input" style={{ maxWidth: 160 }} value={row.amt} placeholder="Amount" onChange={(e) => setMultiRows((rs) => rs.map((x, i) => (i === idx ? { ...x, amt: e.target.value } : x)))} />
                      <button type="button" className="upow-btn" onClick={() => setMultiRows((rs) => rs.filter((_, i) => i !== idx))}>×</button>
                    </div>
                  ))}
                  <div style={{ display: "flex", gap: 8 }}>
                    <button type="button" className="upow-btn" onClick={() => setMultiRows((rs) => [...rs, { addr: "", amt: "" }])}>+ Add recipient</button>
                    <button type="button" className="upow-btn primary" disabled={locked} onClick={() => void handlePrepareMulti()}>Prepare batch</button>
                  </div>
                </div>
              )}

              {walletTab === "burn" && (
                <div className="upow-card" style={{ borderColor: "var(--warn)" }}>
                  <h3 style={{ marginTop: 0 }}>Protocol Burn (Address-Free)</h3>
                  <p style={{ fontSize: 13, color: "var(--warn)" }}>{t(locale, "burnWarning")}</p>
                  <label className="upow-label">Amount to permanently destroy (UPOW)</label>
                  <div style={{ display: "flex", gap: 8 }}>
                    <input className="upow-input" value={burnAmount} onChange={(e) => setBurnAmount(e.target.value)} placeholder="0.00000000" />
                    <button type="button" className="upow-btn" onClick={() => void handleComputeMax("burn")}>{t(locale, "maxBtn")}</button>
                  </div>
                  <button type="button" className="upow-btn danger" style={{ marginTop: 12 }} disabled={locked || !burnAmount.trim()} onClick={() => void handlePrepareBurn()}>Review irreversible burn</button>
                </div>
              )}

              {walletTab === "receive" && activeAcct && <AddressCard address={activeAcct.address} label="Public receive address (ut21)" />}

              {walletTab === "history" && (
                <div className="upow-card upow-table-wrap">
                  <div style={{ display: "flex", justifyContent: "space-between", marginBottom: 8 }}>
                    <strong>Durable transaction journal ({journal.length})</strong>
                    <button type="button" className="upow-btn" onClick={async () => {
                      const csv = await invoke<string>("export_history_csv_cmd", { rows: [], includeNotes: false });
                      setNotice(`CSV ready (${csv.length} bytes, notes excluded by default).`);
                    }}>Export CSV</button>
                  </div>
                  <table className="upow-table">
                    <thead><tr><th>Intent</th><th>State</th><th>TxID</th><th>Amount</th><th>Fee</th></tr></thead>
                    <tbody>
                      {journal.map((j) => (
                        <tr key={String(j.approval_key)}>
                          <td>{String(j.intent)}</td>
                          <td><StatusBadge>{String(j.state)}</StatusBadge></td>
                          <td className="mono" style={{ fontSize: 12 }}>{String(j.txid_hex ?? "—").slice(0, 18)}…</td>
                          <td className="tabular">{String(j.amount_atomic)}</td>
                          <td className="tabular">{String(j.fee_atomic)}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}

              {walletTab === "contacts" && (
                <div className="upow-card">
                  <div className="form-grid" style={{ marginBottom: 12 }}>
                    <input className="upow-input" placeholder="Label" value={contactLabel} onChange={(e) => setContactLabel(e.target.value)} />
                    <input className="upow-input mono" placeholder="ut21..." value={contactAddr} onChange={(e) => setContactAddr(e.target.value)} />
                    <button type="button" className="upow-btn primary" onClick={async () => {
                      try {
                        await invoke("save_contact", { id: null, label: contactLabel, address: contactAddr, note: null });
                        setContactLabel(""); setContactAddr("");
                        void refreshWallet();
                      } catch (e) { setErrorMsg(String(e)); }
                    }}>Save contact</button>
                  </div>
                  {contacts.map((c) => (
                    <div key={c.id} style={{ display: "flex", justifyContent: "space-between", alignItems: "center", padding: "8px 0", borderBottom: "1px solid var(--line)" }}>
                      <div><strong>{c.label}</strong> <span className="mono" style={{ fontSize: 12, color: "var(--muted)" }}>{c.address}</span></div>
                      <button type="button" className="upow-btn danger" onClick={async () => { await invoke("delete_contact", { id: c.id }); void refreshWallet(); }}>Remove</button>
                    </div>
                  ))}
                </div>
              )}

              {walletTab === "recovery" && (
                <div className="upow-card">
                  <h3 style={{ marginTop: 0 }}>Create account / Encrypted backup</h3>
                  <div className="form-grid">
                    <input className="upow-input" placeholder="Account label" value={newAcctLabel} onChange={(e) => setNewAcctLabel(e.target.value)} />
                    <input className="upow-input" type="password" placeholder="Passphrase (16+ chars)" value={newAcctPass} onChange={(e) => setNewAcctPass(e.target.value)} />
                    <button type="button" className="upow-btn primary" onClick={async () => {
                      try {
                        await invoke("create_wallet_account", { label: newAcctLabel || "Account", passphrase: newAcctPass });
                        setNewAcctLabel(""); setNewAcctPass("");
                        void refreshWallet();
                        setNotice("Account created.");
                      } catch (e) { setErrorMsg(String(e)); }
                    }}>Create account</button>
                  </div>
                </div>
              )}

              {simReport && (
                <div className="upow-card" style={{ marginTop: 16 }}>
                  <h3 style={{ marginTop: 0 }}>Local Simulation & Review</h3>
                  <pre className="mono" style={{ fontSize: 12, overflowX: "auto" }}>{JSON.stringify(simReport, null, 2)}</pre>
                  {previewJson && (
                    <div style={{ display: "flex", gap: 8, marginTop: 8 }}>
                      <input className="upow-input" type="password" placeholder="Account passphrase to sign & submit" value={sendPass} onChange={(e) => setSendPass(e.target.value)} />
                      <button type="button" className="upow-btn primary" disabled={locked} onClick={() => void handleSignSubmit()}>Approve, Sign & Submit</button>
                    </div>
                  )}
                </div>
              )}
            </>
          )}

          {tab === "policies" && (
            <>
              <h1>{t(locale, "navPolicies")}</h1>
              <div className="upow-card" style={{ marginBottom: 16 }}>
                <h2 style={{ marginTop: 0 }}>Multisig Descriptor (m-of-n)</h2>
                <div className="form-grid">
                  <input className="upow-input" type="number" min={1} max={16} value={msThreshold} onChange={(e) => setMsThreshold(Number(e.target.value))} />
                  <input className="upow-input mono" placeholder="Comma-separated ut21 member addresses" value={msMembers} onChange={(e) => setMsMembers(e.target.value)} />
                  <button type="button" className="upow-btn primary" onClick={async () => {
                    try {
                      const res = await invoke<Record<string, unknown>>("create_multisig_descriptor", {
                        threshold: msThreshold,
                        members: msMembers.split(",").map((s) => s.trim()).filter(Boolean),
                      });
                      setMsResult(res);
                    } catch (e) { setErrorMsg(String(e)); }
                  }}>Create descriptor</button>
                </div>
                {msResult && <pre className="mono" style={{ fontSize: 12, marginTop: 12 }}>{JSON.stringify(msResult, null, 2)}</pre>}
              </div>

              <div className="upow-card" style={{ marginBottom: 16 }}>
                <h2 style={{ marginTop: 0 }}>Timelock Descriptor (CLTV / CSV)</h2>
                <div className="form-grid">
                  <select className="upow-select" value={tlMode} onChange={(e) => setTlMode(e.target.value as "absolute_height" | "relative_blocks")}>
                    <option value="relative_blocks">Relative blocks (CSV)</option>
                    <option value="absolute_height">Absolute height (CLTV)</option>
                  </select>
                  <input className="upow-input" type="number" min={1} value={tlBlocks} onChange={(e) => setTlBlocks(Number(e.target.value))} />
                  <input className="upow-input mono" placeholder="Beneficiary ut21..." value={tlAddr} onChange={(e) => setTlAddr(e.target.value)} />
                  <button type="button" className="upow-btn primary" onClick={async () => {
                    try {
                      const res = await invoke<Record<string, unknown>>("create_timelock_descriptor", { mode: tlMode, lockBlocks: tlBlocks, recipient: tlAddr.trim() });
                      setTlResult(res);
                    } catch (e) { setErrorMsg(String(e)); }
                  }}>Create timelock</button>
                </div>
                {tlResult && <pre className="mono" style={{ fontSize: 12, marginTop: 12 }}>{JSON.stringify(tlResult, null, 2)}</pre>}
              </div>

              <div className="upow-card">
                <h2 style={{ marginTop: 0 }}>{t(locale, "lightningDiffTitle")}</h2>
                <StatusBadge tone="warn">Experimental</StatusBadge>
                <p style={{ fontSize: 14, color: "var(--muted)" }}>{t(locale, "lightningDiffBody")}</p>
              </div>
            </>
          )}

          {tab === "explorer" && (
            <>
              <h1>{t(locale, "navExplorer")}</h1>
              <div style={{ display: "flex", gap: 8, marginBottom: 16 }}>
                <input className="upow-input mono" value={searchRef} onChange={(e) => setSearchRef(e.target.value)} placeholder="Block ID (96 hex)" />
                <button type="button" className="upow-btn primary" onClick={async () => {
                  try {
                    const d = await invoke<Record<string, unknown>>("fetch_chain_block_detail", { blockId: searchRef.trim() });
                    setBlockDetail(d);
                  } catch (e) { setErrorMsg(String(e)); }
                }}>Inspect full block</button>
              </div>
              {blockDetail && (
                <div className="upow-card" style={{ marginBottom: 16 }}>
                  <pre className="mono" style={{ fontSize: 12, overflowX: "auto" }}>{JSON.stringify(blockDetail, null, 2)}</pre>
                </div>
              )}
              <div className="upow-card upow-table-wrap">
                <table className="upow-table">
                  <thead><tr><th>{t(locale, "blockHeight")}</th><th>Block ID</th><th>Size</th></tr></thead>
                  <tbody>
                    {safeBlocks.map((b) => (
                      <tr key={b.block_id}>
                        <td className="tabular">{b.height}</td>
                        <td className="mono" style={{ fontSize: 12 }}><button type="button" className="nav-btn" onClick={() => setSearchRef(b.block_id)}>{b.block_id.slice(0, 28)}…</button></td>
                        <td className="tabular">{formatBytes(b.raw_bytes ?? null)}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </>
          )}

          {tab === "miner" && (
            <>
              <h1>{t(locale, "navMiner")}</h1>
              <div className="upow-card">
                <div style={{ display: "flex", alignItems: "center", gap: 8, marginBottom: 12 }}>
                  <StatusBadge tone={minerStatus?.state === "running" ? "ok" : minerStatus?.state === "paused" ? "warn" : "default"}>
                    {minerStatus?.state ?? "stopped"}
                  </StatusBadge>
                  <span style={{ fontSize: 13, color: "var(--muted)" }}>
                    {minerStatus?.node_connected ? "Node IPC connected" : "Waiting for node IPC"}
                    {minerStatus?.pause_reason ? ` · ${minerStatus.pause_reason}` : ""}
                  </span>
                </div>
                {(minerError || minerStatus?.last_error) && (
                  <div className="upow-card" style={{ borderColor: "var(--bad)", marginBottom: 12, fontSize: 13 }}>
                    {minerError || minerStatus?.last_error}
                  </div>
                )}
                <div className="upow-metric-grid">
                  <MetricCard
                    label="Local H/s"
                    value={minerStatus ? `${Number(minerStatus.hashes_per_sec ?? 0).toFixed(2)} H/s` : "0.00 H/s"}
                    sub={minerStatus ? `${minerStatus.worker_threads} threads · ${minerStatus.mode}` : "Idle"}
                  />
                  <MetricCard
                    label="Attempts"
                    value={minerStatus?.attempts_total ?? "0"}
                    sub={`CPU duty: ${minerStatus?.cpu_duty_pct ?? minerDuty}%`}
                  />
                  <MetricCard
                    label="Blocks (accepted / found)"
                    value={`${minerStatus?.accepted_blocks ?? "0"} / ${minerStatus?.found_blocks ?? "0"}`}
                    sub={`Stale: ${minerStatus?.stale_jobs ?? "0"} · Rejected: ${minerStatus?.rejected_candidates ?? "0"}`}
                  />
                  <MetricCard
                    label="Active height"
                    value={minerStatus?.active_height ?? "—"}
                    sub={minerStatus?.job_id ? `Job ${minerStatus.job_id.slice(0, 12)}…` : "No active job"}
                  />
                </div>

                <div className="form-grid" style={{ marginTop: 16 }}>
                  <div style={{ gridColumn: "1 / -1" }}>
                    <label className="upow-label">Payout address (ut21...)</label>
                    <input
                      className="upow-input mono"
                      value={minerPayout}
                      onChange={(e) => setMinerPayout(e.target.value)}
                      placeholder="ut21..."
                    />
                  </div>
                  <div>
                    <label className="upow-label">Mining mode</label>
                    <select
                      className="upow-select"
                      value={minerMode}
                      onChange={(e) => setMinerMode(e.target.value as "multi-scratch" | "two-scratch" | "single-scratch")}
                    >
                      <option value="multi-scratch">Multi-scratch (desktop)</option>
                      <option value="two-scratch">Two-scratch</option>
                      <option value="single-scratch">Single-scratch (low RAM)</option>
                    </select>
                  </div>
                  <div>
                    <label className="upow-label">CPU duty (%)</label>
                    <input
                      className="upow-input"
                      type="number"
                      min={10}
                      max={100}
                      value={minerDuty}
                      onChange={(e) => setMinerDuty(Number(e.target.value))}
                    />
                  </div>
                  <div>
                    <label className="upow-label">Threads (0 = Auto)</label>
                    <input
                      className="upow-input"
                      type="number"
                      min={0}
                      max={64}
                      value={minerThreads}
                      onChange={(e) => setMinerThreads(Number(e.target.value))}
                    />
                  </div>
                </div>

                <div style={{ display: "flex", gap: 8, flexWrap: "wrap", marginTop: 14 }}>
                  <button type="button" className="upow-btn primary" disabled={minerBusy} onClick={() => void handleMinerAction("start")}>{t(locale, "startMining")}</button>
                  <button type="button" className="upow-btn" disabled={minerBusy || minerStatus?.state !== "running"} onClick={() => void handleMinerAction("pause")}>Pause</button>
                  <button type="button" className="upow-btn" disabled={minerBusy || minerStatus?.state !== "paused"} onClick={() => void handleMinerAction("resume")}>Resume</button>
                  <button type="button" className="upow-btn danger" disabled={minerBusy} onClick={() => void handleMinerAction("stop")}>{t(locale, "stopMining")}</button>
                </div>
              </div>
            </>
          )}

          {tab === "status" && (
            <>
              <h1>{t(locale, "navStatus")}</h1>
              <div className="upow-card" style={{ marginBottom: 16 }}>
                <p style={{ marginTop: 0 }}><strong>Network:</strong> {NETWORK_NAME} · <strong>Chain ID:</strong> <span className="mono">{CHAIN_ID}</span></p>
                <div style={{ display: "flex", gap: 8 }}>
                  <input className="upow-input mono" value={peerInput} onChange={(e) => setPeerInput(e.target.value)} />
                  <button type="button" className="upow-btn primary" onClick={async () => {
                    try {
                      await invoke("add_node_peer", { address: peerInput.trim() });
                      setNotice(`Connected to ${peerInput.trim()}`);
                      void refreshCore();
                    } catch (e) { setErrorMsg(String(e)); }
                  }}>Add peer</button>
                </div>
              </div>
              <pre className="upow-card mono" style={{ fontSize: 12 }}>{JSON.stringify(hashrateRaw ?? { state: "unavailable" }, null, 2)}</pre>
            </>
          )}

          {tab === "settings" && (
            <>
              <h1>{t(locale, "navSettings")}</h1>
              <div className="upow-card" style={{ marginBottom: 16 }}>
                <h2 style={{ marginTop: 0 }}>{t(locale, "updatesTitle")} (channel: testnet-prerelease)</h2>
                <p style={{ fontSize: 13, color: "var(--muted)" }}>Current version: <strong>{APP_VERSION}</strong>. Portable ZIP users should download from <a href={RELEASE_TAG_URL} target="_blank" rel="noopener noreferrer">{RELEASE_TAG_URL}</a> and verify SHA256SUMS. Windows VC++ runtime: <a href={VCREDIST_URL} target="_blank" rel="noopener noreferrer">{VCREDIST_URL}</a>.</p>
                <button type="button" className="upow-btn primary" onClick={async () => {
                  const outcome = await invoke<Record<string, unknown>>("verify_updater_manifest_policy", {
                    candidate: {
                      version: APP_VERSION,
                      channel: "testnet-prerelease",
                      network: NETWORK_NAME,
                      platform: "windows-x86_64",
                      draft: false,
                      prerelease: true,
                      download_url: RELEASE_TAG_URL,
                      signature: "local-policy-self-check-placeholder-sig-00000",
                    },
                    activeChannel: "testnet-prerelease",
                    activeOperationsBusy: false,
                  });
                  setUpdateCheck(outcome);
                }}>{t(locale, "checkUpdates")}</button>
                {updateCheck && <pre className="mono" style={{ fontSize: 12, marginTop: 12 }}>{JSON.stringify(updateCheck, null, 2)}</pre>}
              </div>
            </>
          )}
        </main>
      </div>

      <ConfirmDialog
        open={burnConfirmOpen}
        title="Confirm Irreversible Protocol Burn"
        body={<span>You are about to permanently destroy <strong>{burnAmount} UPOW</strong> with zero recipient address. This action cannot be undone.</span>}
        confirmLabel={sendPass ? "Sign & Burn" : "Proceed to passphrase"}
        danger
        onCancel={() => setBurnConfirmOpen(false)}
        onConfirm={() => {
          setBurnConfirmOpen(false);
          if (sendPass) {
            void handleSignSubmit();
          } else {
            setNotice("Burn plan confirmed. Enter your account passphrase below and click Approve, Sign & Submit.");
            setTimeout(() => {
              const el = document.querySelector<HTMLInputElement>("input[type='password'][placeholder*='sign']");
              el?.focus();
              el?.scrollIntoView({ behavior: "smooth", block: "center" });
            }, 50);
          }
        }}
      />
    </div>
  );
}
