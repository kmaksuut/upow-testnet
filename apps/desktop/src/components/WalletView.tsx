import React, { useCallback, useEffect, useRef, useState } from "react";
import { COINBASE_MATURITY, formatAtomic } from "@upow/network-model";
import {
  Activity,
  AddressCard,
  ArrowDownLeft,
  ArrowLeftRight,
  ArrowUpRight,
  BalanceLineChart,
  BookUser,
  Check,
  ChevronDown,
  ConfirmDialog,
  Copy,
  Flame,
  PaginationBar,
  Pencil,
  Pickaxe,
  Plus,
  QrCode,
  Send,
  StatusBadge,
  Trash2,
  X,
  type BalanceRange,
  type ToastTone,
} from "@upow/ui";
import { callBackend } from "../lib/tauriBridge";
import { renderReceiveAddressQrSvgPath } from "../lib/qr";
import type {
  AccountSigningCapabilityDto,
  BalanceHistoryDto,
  ContactEntry,
  DraftSummaryDto,
  FeeTierEstimateDto,
  JournalEntryDto,
  RbfPreviewDto,
  TrackedTransferItemDto,
  WalletAccount,
  WalletBalanceDto,
  WalletSubTab,
} from "../lib/types";
import {
  RequestSeqGuard,
  atomicDecimalToUpowInput,
  canConfirmBurnDraft,
  canRetryJournalEntry,
  validateAccountLabel,
  validateMultiSendRows,
} from "../lib/walletDraftState";

interface MaxTransferEstimateDto {
  max_amount_atomic: string | number;
  fee_atomic: string | number;
  estimated_frame_bytes: number;
  selected_input_count: number;
  spendable_total_atomic: string | number;
  consolidation_helpful: boolean;
  capped_by_tx_limit: boolean;
}

export function WalletView({
  accounts,
  activeAcct,
  balance,
  contacts,
  tipHeight,
  mempoolTxCount,
  masked = false,
  onSelectAccount,
  onOpenCreateWallet,
  onRefreshWallet,
  onNotify,
}: {
  accounts: WalletAccount[];
  activeAcct: WalletAccount | null;
  balance: WalletBalanceDto | null;
  contacts: ContactEntry[];
  tipHeight?: string;
  mempoolTxCount?: number;
  masked?: boolean;
  onSelectAccount: (id: string) => void;
  onOpenCreateWallet: () => void;
  onRefreshWallet: () => void;
  onNotify: (tone: ToastTone, msg: string) => void;
}) {
  const [subTab, setSubTab] = useState<WalletSubTab>("history");
  const [sendMode, setSendMode] = useState<"single" | "multi">("single");
  const [range, setRange] = useState<BalanceRange>("1M");
  const [activityFilter, setActivityFilter] = useState<"all" | "incoming" | "outgoing" | "reward" | "burn" | "pending">("all");
  const [pageOffset, setPageOffset] = useState(0);
  const [pageLimit, setPageLimit] = useState(25);
  const [history, setHistory] = useState<BalanceHistoryDto | null>(null);
  const [historySyncing, setHistorySyncing] = useState(false);
  const [historyError, setHistoryError] = useState<string>("");
  const [cap, setCap] = useState<AccountSigningCapabilityDto | null>(null);

  const [acctMenuOpen, setAcctMenuOpen] = useState(false);
  const [qrAccount, setQrAccount] = useState<WalletAccount | null>(null);
  const [renameTarget, setRenameTarget] = useState<WalletAccount | null>(null);
  const [renameDraft, setRenameDraft] = useState("");
  const [renameError, setRenameError] = useState("");
  const [renameBusy, setRenameBusy] = useState(false);
  const [journalEntries, setJournalEntries] = useState<JournalEntryDto[]>([]);
  const [retryBusyKey, setRetryBusyKey] = useState<string | null>(null);
  const [nowUnix, setNowUnix] = useState(() => Math.floor(Date.now() / 1000));
  const acctMenuRef = useRef<HTMLDivElement | null>(null);

  const [sendTo, setSendTo] = useState("");
  const [sendAmount, setSendAmount] = useState("");
  const [sendPass, setSendPass] = useState("");
  const [multiRows, setMultiRows] = useState<Array<{ addr: string; amt: string }>>([{ addr: "", amt: "" }]);
  const [multiRowError, setMultiRowError] = useState<string>("");
  const [burnAmount, setBurnAmount] = useState("");
  const [burnConfirmOpen, setBurnConfirmOpen] = useState(false);

  // K01: opaque server-side draft handle (zero raw plan_json sent back as signing authority)
  const [activeDraft, setActiveDraft] = useState<DraftSummaryDto | null>(null);
  const [previewKind, setPreviewKind] = useState<"single" | "multi" | "burn" | null>(null);
  const [maxEstimate, setMaxEstimate] = useState<MaxTransferEstimateDto | null>(null);
  const [signingBusy, setSigningBusy] = useState(false);

  const [feeTiers, setFeeTiers] = useState<FeeTierEstimateDto | null>(null);
  const [feeTierChoice, setFeeTierChoice] = useState<"economy" | "normal" | "priority">("economy");
  const [trackedMap, setTrackedMap] = useState<Record<string, TrackedTransferItemDto>>({});
  const [speedUpBusyTxid, setSpeedUpBusyTxid] = useState<string | null>(null);
  const [rbfPreview, setRbfPreview] = useState<RbfPreviewDto | null>(null);
  const [rbfPass, setRbfPass] = useState("");

  const [contactLabel, setContactLabel] = useState("");
  const [contactAddr, setContactAddr] = useState("");
  const [editingContactId, setEditingContactId] = useState<string | null>(null);

  const draftSeqRef = useRef(new RequestSeqGuard());
  const historySeqRef = useRef(new RequestSeqGuard());
  const maxSeqRef = useRef(new RequestSeqGuard());
  const activeDraftIdRef = useRef<string | null>(null);

  useEffect(() => {
    activeDraftIdRef.current = activeDraft?.draft_id ?? null;
  }, [activeDraft]);

  const clearDraft = useCallback(() => {
    draftSeqRef.current.invalidate();
    const prevId = activeDraftIdRef.current;
    activeDraftIdRef.current = null;
    if (prevId) {
      void callBackend("discard_draft", { draftId: prevId }).catch(() => {});
    }
    setActiveDraft(null);
    setPreviewKind(null);
    setBurnConfirmOpen(false);
    setSendPass("");
  }, []);

  const loadCachedHistory = useCallback(
    async (
      acct: WalletAccount,
      r: BalanceRange,
      flt: string = activityFilter,
      off: number = pageOffset,
      lim: number = pageLimit
    ) => {
      const seq = historySeqRef.current.next();
      try {
        const cached = await callBackend<BalanceHistoryDto>("read_cached_balance_history", {
          address: acct.address,
          accountId: acct.id,
          range: r,
          filter: flt,
          pageOffset: off,
          pageLimit: lim,
        });
        if (!historySeqRef.current.isCurrent(seq)) return;
        setHistory(cached);
        setHistoryError("");
      } catch {
        // Cache may be empty on first run.
      }
    },
    [activityFilter, pageOffset, pageLimit]
  );

  const syncHistoryRemote = useCallback(
    async (
      acct: WalletAccount,
      r: BalanceRange,
      flt: string = activityFilter,
      off: number = pageOffset,
      lim: number = pageLimit
    ) => {
      const seq = historySeqRef.current.next();
      setHistorySyncing(true);
      try {
        const [h, tracked, journal] = await Promise.all([
          callBackend<BalanceHistoryDto>("fetch_wallet_balance_history", {
            address: acct.address,
            accountId: acct.id,
            range: r,
            filter: flt,
            pageOffset: off,
            pageLimit: lim,
          }),
          callBackend<TrackedTransferItemDto[]>("list_tracked_transfers", {
            accountId: acct.id,
          }).catch(() => []),
          callBackend<JournalEntryDto[]>("list_tx_journal").catch(() => []),
        ]);
        if (!historySeqRef.current.isCurrent(seq)) return;
        setHistory(h);
        setHistoryError("");
        setJournalEntries(
          journal.filter(
            (j) =>
              j.account_id === acct.id &&
              (j.state === "uncertain_broadcast" || j.state === "signed")
          )
        );
        const nextMap: Record<string, TrackedTransferItemDto> = {};
        for (const t of tracked) {
          if (t?.txid) nextMap[t.txid] = t;
        }
        setTrackedMap(nextMap);
      } catch (e) {
        if (!historySeqRef.current.isCurrent(seq)) return;
        setHistoryError(String(e));
      } finally {
        if (historySeqRef.current.isCurrent(seq)) {
          setHistorySyncing(false);
        }
      }
    },
    [activityFilter, pageOffset, pageLimit]
  );

  useEffect(() => {
    if (subTab !== "send") return;
    callBackend<FeeTierEstimateDto>("fetch_mempool_fee_tiers", { framedBytes: 4096 })
      .then(setFeeTiers)
      .catch(() => setFeeTiers(null));
  }, [subTab, mempoolTxCount]);

  // O01: immutable RBF speed-up preview modal (zero window.prompt!).
  const handleOpenSpeedUpPreview = async (txid: string) => {
    if (!activeAcct || speedUpBusyTxid) return;
    if (isWatchOnly) {
      onNotify("bad", "Watch-only wallets cannot sign RBF replacements.");
      return;
    }
    setSpeedUpBusyTxid(txid);
    setRbfPass("");
    try {
      const prev = await callBackend<RbfPreviewDto>("preview_rbf_speed_up", {
        accountId: activeAcct.id,
        txid,
        bumpPct: 25,
      });
      setRbfPreview(prev);
    } catch (e) {
      onNotify("bad", String(e));
    } finally {
      setSpeedUpBusyTxid(null);
    }
  };

  const handleCommitRbfSpeedUp = async () => {
    if (!activeAcct || !rbfPreview || speedUpBusyTxid) return;
    if (requiresPassphrase && !rbfPass) {
      onNotify("warn", "Enter wallet password to sign Strict Fee-Bump RBF.");
      return;
    }
    setSpeedUpBusyTxid(rbfPreview.original_txid);
    try {
      const res = await callBackend<{ status: string; txid?: string; message: string }>(
        "commit_rbf_speed_up",
        {
          rbfDraftId: rbfPreview.rbf_draft_id,
          accountId: activeAcct.id,
          passphrase: requiresPassphrase ? rbfPass : null,
        }
      );
      if (res.status === "mempool_accepted") {
        onNotify("ok", `Sped up (+${rbfPreview.bump_pct}%) → ${String(res.txid ?? "").slice(0, 12)}…`);
        setRbfPreview(null);
        setRbfPass("");
        onRefreshWallet();
        void syncHistoryRemote(activeAcct, range);
      } else {
        onNotify("warn", res.message || `Speed-up status: ${res.status}`);
      }
    } catch (e) {
      onNotify("bad", String(e));
    } finally {
      setSpeedUpBusyTxid(null);
    }
  };

  useEffect(() => {
    if (!acctMenuOpen) return;
    const onDocDown = (e: MouseEvent) => {
      if (acctMenuRef.current && !acctMenuRef.current.contains(e.target as Node)) {
        setAcctMenuOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setAcctMenuOpen(false);
    };
    document.addEventListener("mousedown", onDocDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDocDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [acctMenuOpen]);

  // Clear history only when switching wallet accounts; hydrate immediately from SQLite.
  useEffect(() => {
    setHistory(null);
    setHistoryError("");
    setMaxEstimate(null);
    clearDraft();
    if (activeAcct) {
      setPageOffset(0);
      void loadCachedHistory(activeAcct, range, activityFilter, 0, pageLimit);
      callBackend<AccountSigningCapabilityDto>("get_account_signing_capability", {
        accountId: activeAcct.id,
      })
        .then(setCap)
        .catch(() => setCap(null));
    } else {
      setCap(null);
    }
  }, [activeAcct?.id, clearDraft]);

  // Instant zero-lag local SQLite chart redraw on range change.
  useEffect(() => {
    if (activeAcct) {
      void loadCachedHistory(activeAcct, range);
    }
  }, [activeAcct, range, loadCachedHistory]);

  // Background incremental RPC sync only on account/tip/balance changes.
  useEffect(() => {
    if (!activeAcct) return;
    void syncHistoryRemote(activeAcct, range);
  }, [activeAcct?.id, balance?.utxo_count, balance?.total_confirmed_atomic, tipHeight, mempoolTxCount]);

  // Tick 1s timer while any journal entry has an active Retry-After countdown (R09).
  useEffect(() => {
    const hasCountdown = journalEntries.some((j) => (j.retry_after_unix ?? 0) > Math.floor(Date.now() / 1000));
    if (!hasCountdown) return;
    const t = window.setInterval(() => setNowUnix(Math.floor(Date.now() / 1000)), 1000);
    return () => window.clearInterval(t);
  }, [journalEntries]);

  // Keep QR modal aligned or closed safely if its account disappears (R19).
  useEffect(() => {
    if (!qrAccount) return;
    const fresh = accounts.find((a) => a.id === qrAccount.id);
    if (!fresh) {
      setQrAccount(null);
    } else if (fresh.label !== qrAccount.label || fresh.address !== qrAccount.address) {
      setQrAccount(fresh);
    }
  }, [accounts, qrAccount]);

  const openRename = (acct: WalletAccount) => {
    setAcctMenuOpen(false);
    setRenameTarget(acct);
    setRenameDraft(acct.label);
    setRenameError("");
  };

  const handleSaveRename = async () => {
    if (!renameTarget || renameBusy) return;
    const checked = validateAccountLabel(renameDraft);
    if (!checked.ok) {
      setRenameError(checked.error);
      return;
    }
    setRenameBusy(true);
    setRenameError("");
    try {
      await callBackend("rename_wallet_account", {
        accountId: renameTarget.id,
        newLabel: checked.value,
      });
      onNotify("ok", `Renamed account to "${checked.value}"`);
      setRenameTarget(null);
      onRefreshWallet();
    } catch (e) {
      setRenameError(String(e));
    } finally {
      setRenameBusy(false);
    }
  };

  const handleRetryJournalTx = async (approvalKey: string) => {
    if (!activeAcct || retryBusyKey) return;
    setRetryBusyKey(approvalKey);
    try {
      const res = await callBackend<{ status: string; txid?: string; message: string }>(
        "retry_journal_tx",
        { approvalKey }
      );
      if (res.status === "mempool_accepted") {
        onNotify("ok", `Retry accepted: ${String(res.txid ?? "").slice(0, 12)}…`);
      } else {
        onNotify("warn", res.message || `Retry status: ${res.status}`);
      }
      onRefreshWallet();
      void syncHistoryRemote(activeAcct, range);
    } catch (e) {
      onNotify("bad", String(e));
    } finally {
      setRetryBusyKey(null);
    }
  };

  // Isolate transfer drafts per tab/mode so previews never bleed across modes.
  useEffect(() => {
    clearDraft();
  }, [subTab, sendMode, clearDraft]);

  useEffect(() => {
    if (!activeAcct || subTab !== "send") return;
    let cancelled = false;
    callBackend<MaxTransferEstimateDto>("compute_max_transfer", {
      senderAddress: activeAcct.address,
      intent: "send",
    })
      .then((res) => {
        if (!cancelled) setMaxEstimate(res);
      })
      .catch(() => {
        if (!cancelled) setMaxEstimate(null);
      });
    return () => {
      cancelled = true;
    };
  }, [activeAcct, subTab, balance?.utxo_count, balance?.mature_spendable_atomic]);

  if (!activeAcct) {
    return (
      <div className="upow-card" style={{ display: "grid", gap: 12, justifyItems: "start", width: "100%" }}>
        <h2 style={{ margin: 0 }}>No wallet selected</h2>
        <p style={{ color: "var(--muted)", fontSize: 13, margin: 0 }}>
          Create your first local encrypted UPOW-TESTNET-2 wallet to receive, inspect, and send transactions.
        </p>
        <button type="button" className="upow-btn primary" onClick={onOpenCreateWallet}>
          <Plus size={15} />
          Create Wallet
        </button>
      </div>
    );
  }

  const requiresPassphrase = cap?.requires_passphrase ?? !activeAcct.auto_unlocked;
  const isWatchOnly = cap?.watch_only ?? Boolean(activeAcct.watch_only);
  const shortAddr = `${activeAcct.address.slice(0, 10)}…${activeAcct.address.slice(-6)}`;
  const netIsPos = Boolean(history && !history.net_change_atomic.startsWith("-") && history.net_change_atomic !== "0");
  const netIsNeg = Boolean(history && history.net_change_atomic.startsWith("-"));
  const rangeLabel = range === "all" ? "All time" : range;

  const copyText = (val: string, label: string) => {
    void navigator.clipboard?.writeText(val).then(() => onNotify("ok", `${label} copied`));
  };

  const handleComputeMax = async (intent: "send" | "burn") => {
    clearDraft();
    const seq = maxSeqRef.current.next();
    try {
      const res = await callBackend<MaxTransferEstimateDto>("compute_max_transfer", {
        senderAddress: activeAcct.address,
        intent,
      });
      if (!maxSeqRef.current.isCurrent(seq)) return;
      if (intent === "send") setMaxEstimate(res);
      const val = atomicDecimalToUpowInput(String(res.max_amount_atomic));
      if (intent === "burn") setBurnAmount(val);
      else setSendAmount(val);
      const extra = res.capped_by_tx_limit
        ? ` — capped at ${res.selected_input_count} inputs per tx`
        : "";
      onNotify("info", `Max (${intent}): ${val} UPOW (fee ${String(res.fee_atomic)} uni${extra})`);
    } catch (e) {
      if (!maxSeqRef.current.isCurrent(seq)) return;
      onNotify("bad", String(e));
    }
  };

  const handlePrepareSend = async (overrideTo?: string, overrideAmount?: string) => {
    clearDraft();
    const seq = draftSeqRef.current.next();
    const recipient = (overrideTo ?? sendTo).trim();
    const amount = (overrideAmount ?? sendAmount).trim();
    try {
      const draft = await callBackend<DraftSummaryDto>("prepare_draft_plan", {
        accountId: activeAcct.id,
        senderAddress: activeAcct.address,
        intent: "send",
        recipientAddress: recipient,
        amount,
        feeTier: feeTierChoice,
        locale: "en",
      });
      if (!draftSeqRef.current.isCurrent(seq)) {
        void callBackend("discard_draft", { draftId: draft.draft_id }).catch(() => {});
        return;
      }
      setActiveDraft(draft);
      setPreviewKind("single");
      if (draft.simulation.eligible) {
        onNotify("ok", `Draft ready (${draft.input_count} input${draft.input_count === 1 ? "" : "s"}, fee ${draft.fee_atomic} uni).`);
      } else {
        onNotify("warn", draft.simulation.blockers.join("; ") || "Local simulation reported blockers.");
      }
    } catch (e) {
      if (!draftSeqRef.current.isCurrent(seq)) return;
      onNotify("bad", String(e));
    }
  };

  const handleConsolidateUtxos = async () => {
    if (!maxEstimate || isWatchOnly) return;
    const val = atomicDecimalToUpowInput(String(maxEstimate.max_amount_atomic));
    setSendMode("single");
    setSendTo(activeAcct.address);
    setSendAmount(val);
    await handlePrepareSend(activeAcct.address, val);
  };

  const handlePrepareMulti = async () => {
    clearDraft();
    const validated = validateMultiSendRows(multiRows);
    if (!validated.ok) {
      setMultiRowError(validated.error);
      onNotify("warn", validated.error);
      return;
    }
    setMultiRowError("");
    const seq = draftSeqRef.current.next();
    try {
      const draft = await callBackend<DraftSummaryDto>("prepare_draft_plan", {
        accountId: activeAcct.id,
        senderAddress: activeAcct.address,
        intent: "multi_send",
        recipients: validated.pairs,
        locale: "en",
      });
      if (!draftSeqRef.current.isCurrent(seq)) {
        void callBackend("discard_draft", { draftId: draft.draft_id }).catch(() => {});
        return;
      }
      setActiveDraft(draft);
      setPreviewKind("multi");
      if (draft.simulation.eligible) {
        onNotify("ok", "Multi-send draft prepared and simulated live.");
      } else {
        onNotify("warn", draft.simulation.blockers.join("; ") || "Local simulation reported blockers.");
      }
    } catch (e) {
      if (!draftSeqRef.current.isCurrent(seq)) return;
      onNotify("bad", String(e));
    }
  };

  const handlePrepareBurn = async () => {
    clearDraft();
    const seq = draftSeqRef.current.next();
    try {
      const draft = await callBackend<DraftSummaryDto>("prepare_draft_plan", {
        accountId: activeAcct.id,
        senderAddress: activeAcct.address,
        intent: "burn",
        burnAmount: burnAmount.trim(),
        locale: "en",
      });
      if (!draftSeqRef.current.isCurrent(seq)) {
        void callBackend("discard_draft", { draftId: draft.draft_id }).catch(() => {});
        return;
      }
      setActiveDraft(draft);
      setPreviewKind("burn");
      setBurnConfirmOpen(true);
    } catch (e) {
      if (!draftSeqRef.current.isCurrent(seq)) return;
      onNotify("bad", String(e));
    }
  };

  const handleSignSubmit = async () => {
    if (!activeDraft) {
      onNotify("warn", "Prepare a transfer draft first.");
      return;
    }
    if (!activeDraft.simulation.eligible) {
      onNotify("bad", activeDraft.simulation.blockers.join("; ") || "Draft is not eligible to sign.");
      return;
    }
    if (isWatchOnly) {
      onNotify("bad", "Watch-only wallets cannot sign transactions.");
      return;
    }
    if (requiresPassphrase && !sendPass) {
      onNotify("warn", "Enter the password for this protected wallet.");
      return;
    }
    setSigningBusy(true);
    try {
      const res = await callBackend<Record<string, unknown>>("sign_and_submit_draft", {
        draftId: activeDraft.draft_id,
        passphrase: requiresPassphrase ? sendPass : null,
        accountId: activeAcct.id,
      });
      const status = String(res.status ?? "");
      if (status === "rejected") {
        onNotify("bad", String(res.message ?? "Transaction rejected by node."));
        return;
      }
      if (status === "rate_limited") {
        onNotify("warn", String(res.message ?? "Rate limited (HTTP 429). Reservation preserved; do not auto-retry."));
      } else if (status === "ambiguous_timeout") {
        onNotify("warn", String(res.message ?? "Submission outcome uncertain — check history before retrying."));
      } else {
        onNotify("ok", `Broadcast to mempool: ${String(res.txid ?? status ?? "accepted")}`);
        if (previewKind === "single" && sendTo.trim() === activeAcct.address) {
          setSendTo("");
          setSendAmount("");
        }
      }
      clearDraft();
      onRefreshWallet();
      void syncHistoryRemote(activeAcct, range);
    } catch (e) {
      onNotify("bad", String(e));
    } finally {
      setSigningBusy(false);
    }
  };

  const activePreviewMatches =
    activeDraft !== null &&
    ((subTab === "send" && previewKind === sendMode) || (subTab === "burn" && previewKind === "burn"));

  const renderPreviewPanel = () => {
    if (!activeDraft || !activePreviewMatches) {
      return (
        <div className="upow-card" style={{ display: "grid", gap: 10, alignContent: "start", color: "var(--muted)", fontSize: 13 }}>
          <div style={{ fontWeight: 600, color: "var(--ink)", fontSize: 14 }}>Transaction Preview</div>
          <div>
            Fill in the details and click <strong>Prepare &amp; Simulate</strong> to inspect inputs, exact canonical fee, change output, and live consensus checks before signing.
          </div>
          <div style={{ fontSize: 12, padding: "10px 12px", borderRadius: 8, background: "var(--surface-2)" }}>
            <strong>Security guarantee:</strong> Drafts are held as opaque server-side handles and revalidated live before signing. Any edit immediately clears the draft.
          </div>
        </div>
      );
    }
    const sim = activeDraft.simulation;
    return (
      <div className="upow-card" style={{ display: "grid", gap: 12, alignContent: "start" }}>
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
          <div style={{ fontWeight: 600, fontSize: 14 }}>Transfer Summary</div>
          <span className="mono" style={{ fontSize: 11, color: "var(--muted)" }}>
            Tip #{activeDraft.tip_height} · sv{activeDraft.state_version}
          </span>
        </div>
        <div className="kv-grid">
          <div className="kv-box">
            <div className="kv-box-label">Destination</div>
            <div className="kv-box-val mono" style={{ fontSize: 12 }}>{activeDraft.recipient_summary}</div>
          </div>
          <div className="kv-box">
            <div className="kv-box-label">{subTab === "burn" ? "Burn Amount" : "Gross Outputs"}</div>
            <div className="kv-box-val tabular">
              {formatAtomic(subTab === "burn" ? activeDraft.burn_atomic : sim.gross_outputs_atomic, 8)} UPOW
            </div>
          </div>
          <div className="kv-box">
            <div className="kv-box-label">External Payment</div>
            <div className="kv-box-val tabular">{formatAtomic(sim.external_payments_atomic, 8)} UPOW</div>
          </div>
          <div className="kv-box">
            <div className="kv-box-label">Self-Return / Change</div>
            <div className="kv-box-val tabular">{formatAtomic(sim.self_return_atomic, 8)} UPOW</div>
          </div>
          <div className="kv-box">
            <div className="kv-box-label">Fee ({activeDraft.estimated_frame_bytes} B)</div>
            <div className="kv-box-val tabular">{formatAtomic(activeDraft.fee_atomic, 8)} UPOW</div>
          </div>
          <div className="kv-box">
            <div className="kv-box-label">Immediate Available After</div>
            <div className="kv-box-val tabular">{formatAtomic(sim.immediate_available_after_atomic, 8)} UPOW</div>
          </div>
          <div className="kv-box">
            <div className="kv-box-label">Net Balance After</div>
            <div className="kv-box-val tabular">{formatAtomic(sim.balance_after_atomic, 8)} UPOW</div>
          </div>
          <div className="kv-box">
            <div className="kv-box-label">Inputs</div>
            <div className="kv-box-val tabular">{activeDraft.input_count}</div>
          </div>
        </div>
        <div style={{ display: "grid", gap: 4, fontSize: 12 }}>
          <div style={{ color: sim.eligible ? "var(--ok)" : "var(--bad)" }}>
            Live simulation:{" "}
            {sim.eligible
              ? `Valid & ready (${sim.inputs_count} inputs, ${sim.estimated_frame_bytes} B, min fee ${sim.min_fee_atomic} uni)`
              : sim.blockers.join("; ") || "blocked"}
          </div>
          {sim.warnings.length > 0 && (
            <div style={{ color: "var(--warn)" }}>{sim.warnings.join(" ")}</div>
          )}
        </div>
        {requiresPassphrase ? (
          <div>
            <label className="upow-label" htmlFor="desk-sign-pass">Wallet Password</label>
            <input
              id="desk-sign-pass"
              type="password"
              className="upow-input"
              placeholder="Enter wallet password"
              value={sendPass}
              onChange={(e) => setSendPass(e.target.value)}
            />
          </div>
        ) : (
          <div style={{ fontSize: 12, color: "var(--muted)" }}>
            Ready to sign using your auto-unlocked OS secure vault — no password prompt required.
          </div>
        )}
        {subTab !== "burn" && (
          <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
            <button
              type="button"
              className="upow-btn primary"
              disabled={signingBusy || isWatchOnly || !sim.eligible}
              onClick={() => void handleSignSubmit()}
            >
              <Send size={14} />
              {signingBusy ? "Signing…" : "Sign & Broadcast"}
            </button>
            <button type="button" className="upow-btn ghost" onClick={clearDraft}>
              Cancel
            </button>
          </div>
        )}
      </div>
    );
  };

  return (
    <div className="mm-wallet-shell">
      {/* MetaMask-Style Portfolio Hero Card with Account Switcher Dropdown */}
      <section className="upow-card mm-hero-card">
        <div className="mm-hero-top">
          <div className="mm-acct-anchor" ref={acctMenuRef}>
            <button
              type="button"
              className="mm-acct-trigger"
              aria-expanded={acctMenuOpen}
              aria-haspopup="menu"
              onClick={() => setAcctMenuOpen((v) => !v)}
            >
              <div className="mm-avatar" aria-hidden="true">
                {activeAcct.label.trim().slice(0, 1).toUpperCase() || "W"}
              </div>
              <div style={{ textAlign: "left" }}>
                <div className="mm-acct-name-row">
                  <span>{activeAcct.label}</span>
                  <ChevronDown size={14} style={{ color: "var(--muted)" }} />
                </div>
                <div className="mm-acct-sub mono">{shortAddr}</div>
              </div>
            </button>

            <div className="mm-acct-quick-icons">
              <button
                type="button"
                className="mm-chip-icon-btn"
                title="Rename account"
                aria-label="Rename account"
                onClick={() => openRename(activeAcct)}
              >
                <Pencil size={13} />
              </button>
              <button
                type="button"
                className="mm-chip-icon-btn"
                title="Copy full address"
                aria-label="Copy full address"
                onClick={() => copyText(activeAcct.address, "Address")}
              >
                <Copy size={13} />
              </button>
              <button
                type="button"
                className="mm-chip-icon-btn"
                title="Show receive QR code"
                aria-label="Show receive QR code"
                onClick={() => setQrAccount(activeAcct)}
              >
                <QrCode size={13} />
              </button>
            </div>

            {acctMenuOpen && (
              <div className="mm-account-menu" role="menu">
                <div className="mm-account-menu-head">
                  <span>Accounts ({accounts.length})</span>
                  <button
                    type="button"
                    className="upow-btn sm ghost"
                    onClick={() => {
                      setAcctMenuOpen(false);
                      onOpenCreateWallet();
                    }}
                  >
                    <Plus size={13} />
                    New
                  </button>
                </div>
                <div className="mm-account-menu-list">
                  {accounts.map((a) => {
                    const isCur = a.id === activeAcct.id;
                    return (
                      <div key={a.id} className={`mm-account-menu-row${isCur ? " active" : ""}`}>
                        <button
                          type="button"
                          role="menuitem"
                          className="mm-account-select-btn"
                          onClick={() => {
                            onSelectAccount(a.id);
                            setAcctMenuOpen(false);
                          }}
                        >
                          <div className="mm-avatar sm" aria-hidden="true">
                            {a.label.trim().slice(0, 1).toUpperCase() || "W"}
                          </div>
                          <div style={{ minWidth: 0, textAlign: "left" }}>
                            <div className="mm-acct-row-title">
                              <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                                {a.label}
                              </span>
                              {isCur && <Check size={13} style={{ color: "var(--accent-strong)", flex: "none" }} />}
                            </div>
                            <div className="mm-acct-sub mono">
                              {a.address.slice(0, 10)}…{a.address.slice(-6)}
                            </div>
                          </div>
                        </button>
                        <div className="mm-account-row-actions">
                          <button
                            type="button"
                            className="mm-chip-icon-btn"
                            title={`Rename ${a.label}`}
                            aria-label={`Rename ${a.label}`}
                            onClick={() => openRename(a)}
                          >
                            <Pencil size={12} />
                          </button>
                          <button
                            type="button"
                            className="mm-chip-icon-btn"
                            title={`Copy ${a.label} address`}
                            aria-label={`Copy ${a.label} address`}
                            onClick={() => copyText(a.address, `${a.label} address`)}
                          >
                            <Copy size={12} />
                          </button>
                          <button
                            type="button"
                            className="mm-chip-icon-btn"
                            title={`Show ${a.label} QR code`}
                            aria-label={`Show ${a.label} QR code`}
                            onClick={() => {
                              setAcctMenuOpen(false);
                              setQrAccount(a);
                            }}
                          >
                            <QrCode size={12} />
                          </button>
                        </div>
                      </div>
                    );
                  })}
                </div>
              </div>
            )}
          </div>

          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            {historySyncing && <span className="wallet-sync-pill">Syncing…</span>}
            <StatusBadge tone={isWatchOnly ? "warn" : requiresPassphrase ? "accent" : "ok"}>
              {isWatchOnly ? "Watch-only" : requiresPassphrase ? "Protected" : "Ready"}
            </StatusBadge>
          </div>
        </div>

        <div className="mm-balance-main">
          <div className="mm-balance-label">Available to Spend</div>
          <div className="mm-balance-value tabular">
            {masked ? "••••••••" : balance ? formatAtomic(balance.mature_spendable_atomic, 8) : "—"}
            <span className="mm-balance-unit">UPOW</span>
          </div>
          <div className="mm-balance-delta-row">
            <span className={`mm-delta-pill tabular${netIsPos ? " pos" : netIsNeg ? " neg" : ""}`}>
              {history
                ? `${netIsPos ? "+" : ""}${formatAtomic(history.net_change_atomic, 6)} UPOW`
                : "0 UPOW"}{" "}
              · {rangeLabel}
            </span>
            <span className="mm-meta-sep tabular">
              Confirmed: <strong>{balance ? formatAtomic(balance.total_confirmed_atomic, 4) : "—"}</strong>
            </span>
            {history && history.pending_atomic !== "0" && (
              <span className="mm-meta-sep tabular" style={{ color: "var(--warn)" }}>
                Pending: <strong>{formatAtomic(history.pending_atomic, 4)}</strong>
              </span>
            )}
            {balance && balance.immature_coinbase_atomic !== "0" && (
              <span className="mm-meta-sep tabular">
                Immature: <strong>{formatAtomic(balance.immature_coinbase_atomic, 4)}</strong>
              </span>
            )}
            <span className="mm-meta-sep tabular">
              UTXOs: <strong>{balance?.utxo_count ?? 0}</strong>
            </span>
          </div>
        </div>

        {/* MetaMask-Style Action Bar (Activity, Send [Single+Multi], Burn, Contacts) */}
        <div className="mm-action-bar" role="tablist" aria-label="Wallet actions">
          {(
            [
              ["history", "Activity", Activity],
              ["send", "Send", Send],
              ["burn", "Burn", Flame],
              ["contacts", "Contacts", BookUser],
            ] as Array<[WalletSubTab, string, React.ComponentType<{ size?: number }>]>
          ).map(([id, label, Icon]) => (
            <button
              key={id}
              type="button"
              role="tab"
              aria-selected={subTab === id}
              className={`mm-action-btn${subTab === id ? " active" : ""}${id === "burn" ? " burn" : ""}`}
              onClick={() => setSubTab(id)}
            >
              <span className="mm-action-circle" aria-hidden="true">
                <Icon size={18} />
              </span>
              <span className="mm-action-label">{label}</span>
            </button>
          ))}
        </div>

        <div className="mm-vault-foot">
          {isWatchOnly
            ? "Watch-only account · signing disabled"
            : requiresPassphrase
              ? "Password-protected · prompts only when signing"
              : `Auto-unlocked via OS secure vault (${cap?.secure_store_backend ?? "dpapi"})`}
        </div>
      </section>

      {subTab === "history" && (
        <div style={{ display: "grid", gap: 16, width: "100%" }}>
          {historyError && (
            <div
              role="alert"
              className="upow-card"
              style={{ borderColor: "var(--bad)", color: "var(--bad)", fontSize: 13 }}
            >
              Balance history sync warning: {historyError}
            </div>
          )}

          <div className="mm-activity-grid">
            <div style={{ display: "grid", gap: 16, minWidth: 0, alignContent: "start" }}>
              <BalanceLineChart
                points={(history?.points ?? []).map((p) => ({
                  timestampUnix: p.timestamp_unix,
                  height: p.height,
                  balanceAtomic: p.balance_atomic,
                  deltaAtomic: p.delta_atomic,
                  inflowAtomic: p.inflow_atomic,
                  outflowAtomic: p.outflow_atomic,
                  rewardAtomic: p.reward_atomic,
                  feeAtomic: p.fee_atomic,
                  burnAtomic: p.burn_atomic,
                  kind: p.kind,
                  txCount: p.tx_count,
                }))}
                range={range}
                onRangeChange={(nextRange) => {
                  setPageOffset(0);
                  setRange(nextRange);
                }}
                syncing={historySyncing}
              />

              <div className="mm-stats-row">
                <div className="mm-stat-tile">
                  <div className="kv-box-label">Total In</div>
                  <div className="kv-box-val tabular" style={{ color: "var(--ok)" }}>
                    +{history ? formatAtomic(history.total_in_atomic, 4) : "0"} UPOW
                  </div>
                </div>
                <div className="mm-stat-tile">
                  <div className="kv-box-label">Total Out</div>
                  <div className="kv-box-val tabular" style={{ color: "var(--bad)" }}>
                    -{history ? formatAtomic(history.total_out_atomic, 4) : "0"} UPOW
                  </div>
                </div>
                <div className="mm-stat-tile">
                  <div className="kv-box-label">Mining Rewards</div>
                  <div className="kv-box-val tabular">
                    {history ? formatAtomic(history.mining_rewards_atomic, 4) : "0"} UPOW
                  </div>
                </div>
                <div className="mm-stat-tile">
                  <div className="kv-box-label">Fees Paid</div>
                  <div className="kv-box-val tabular">
                    {history ? formatAtomic(history.fees_paid_atomic, 6) : "0"} UPOW
                  </div>
                </div>
                <div className="mm-stat-tile">
                  <div className="kv-box-label">Burned</div>
                  <div className="kv-box-val tabular" style={{ color: "var(--warn)" }}>
                    {history ? formatAtomic(history.burned_atomic, 4) : "0"} UPOW
                  </div>
                </div>
              </div>
            </div>

            <div className="upow-card mm-activity-card">
              {journalEntries.length > 0 && (
                <div style={{ display: "grid", gap: 8, marginBottom: 12, padding: "10px 12px", borderRadius: 8, border: "1px solid var(--warn)", background: "var(--surface-2)" }}>
                  <div style={{ fontSize: 12, fontWeight: 650, color: "var(--warn)" }}>
                    Pending / Uncertain Submissions ({journalEntries.length})
                  </div>
                  {journalEntries.map((je) => {
                    const retryCheck = canRetryJournalEntry(je, nowUnix);
                    return (
                      <div key={je.approval_key} style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8, flexWrap: "wrap", fontSize: 12 }}>
                        <div style={{ minWidth: 0 }}>
                          <div className="mono" style={{ fontSize: 11 }}>
                            {je.txid_hex ? `${je.txid_hex.slice(0, 12)}…${je.txid_hex.slice(-6)}` : je.approval_key}
                          </div>
                          <div style={{ color: "var(--muted)", fontSize: 11 }}>
                            {je.state.replace(/_/g, " ")} · {retryCheck.reason}
                          </div>
                        </div>
                        <button
                          type="button"
                          className="upow-btn sm"
                          disabled={!retryCheck.allowed || retryBusyKey === je.approval_key || isWatchOnly}
                          onClick={() => void handleRetryJournalTx(je.approval_key)}
                        >
                          {retryBusyKey === je.approval_key
                            ? "Retrying…"
                            : retryCheck.waitSecs > 0
                              ? `Retry in ${retryCheck.waitSecs}s`
                              : "Retry Exact Tx"}
                        </button>
                      </div>
                    );
                  })}
                </div>
              )}
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8, flexWrap: "wrap", marginBottom: 8 }}>
                <span style={{ fontWeight: 600, fontSize: 14 }}>Activity</span>
                <span style={{ fontSize: 12, color: "var(--muted)" }} className="tabular">
                  {typeof history?.total_events === "number"
                    ? `${history.total_events.toLocaleString("en-US")} events`
                    : `${(history?.events ?? []).length} events`}{" "}
                  · {rangeLabel}
                </span>
              </div>
              <div className="wallet-range-pills" role="tablist" aria-label="Activity filter" style={{ marginBottom: 10, flexWrap: "wrap" }}>
                {(
                  [
                    ["all", "All"],
                    ["incoming", "Received"],
                    ["outgoing", "Sent"],
                    ["reward", "Mining"],
                    ["burn", "Burns"],
                    ["pending", "Pending"],
                  ] as const
                ).map(([fid, flabel]) => (
                  <button
                    key={fid}
                    type="button"
                    role="tab"
                    aria-selected={activityFilter === fid}
                    className={`wallet-range-btn${activityFilter === fid ? " active" : ""}`}
                    onClick={() => {
                      setActivityFilter(fid);
                      setPageOffset(0);
                      if (activeAcct) void loadCachedHistory(activeAcct, range, fid, 0, pageLimit);
                    }}
                  >
                    {flabel}
                  </button>
                ))}
              </div>
              {(history?.events ?? []).length === 0 ? (
                <div style={{ color: "var(--muted)", fontSize: 13, padding: "28px 0", textAlign: "center" }}>
                  No transactions recorded for this wallet in the selected timeframe.
                </div>
              ) : (
                <div className="mm-activity-list">
                  {(history?.events ?? []).map((ev) => {
                    const isNeg = ev.delta_atomic.startsWith("-");
                    const dirClass = !ev.confirmed
                      ? "pending"
                      : ev.is_internal_transfer
                        ? "internal"
                        : ev.kind === "burn"
                          ? "burn"
                          : ev.kind === "reward"
                            ? "reward"
                            : isNeg
                              ? "out"
                              : "in";
                    const tip = tipHeight && /^[0-9]+$/.test(tipHeight) ? BigInt(tipHeight) : null;
                    const included = ev.confirmed && Number.isSafeInteger(ev.block_height) && ev.block_height > 0
                      ? BigInt(ev.block_height) : null;
                    const confirmations = included !== null && tip !== null && tip >= included
                      ? (tip - included + 1n).toLocaleString("en-US") : null;
                    const IconComp =
                      ev.kind === "reward"
                        ? Pickaxe
                        : ev.kind === "burn"
                          ? Flame
                          : ev.is_internal_transfer
                            ? ArrowLeftRight
                            : isNeg
                              ? ArrowUpRight
                              : ArrowDownLeft;
                    const label = !ev.confirmed
                      ? ev.is_internal_transfer
                        ? "Pending Internal"
                        : "Pending"
                      : ev.is_internal_transfer
                        ? "Internal Transfer"
                        : ev.kind === "reward"
                          ? "Mining Reward"
                          : ev.kind === "burn"
                            ? "Protocol Burn"
                            : isNeg
                              ? "Sent"
                              : "Received";
                    return (
                      <div key={ev.txid} className="mm-activity-row">
                        <div className={`mm-tx-icon ${dirClass}`} aria-hidden="true">
                          <IconComp size={15} />
                        </div>
                        <div className="mm-tx-meta">
                          <div className="mm-tx-title">
                            <span>{label}</span>
                            {!ev.confirmed ? <StatusBadge tone="warn">Pending (0 confirmations)</StatusBadge>
                              : included !== null && tip !== null && tip < included
                                ? <StatusBadge tone="warn">Syncing</StatusBadge>
                                : <StatusBadge tone="ok">Confirmed{confirmations && " (" + confirmations + ")"}</StatusBadge>}
                            {included !== null && ev.kind === "reward" && (
                              <small>Earliest spend block #{(included + COINBASE_MATURITY).toLocaleString("en-US")}</small>
                            )}
                            {!ev.confirmed && trackedMap[ev.txid]?.can_speed_up && !isWatchOnly && (
                              <button
                                type="button"
                                className="upow-btn sm"
                                style={{ padding: "2px 8px", fontSize: 11, minHeight: 22 }}
                                disabled={speedUpBusyTxid === ev.txid}
                                onClick={() => void handleOpenSpeedUpPreview(ev.txid)}
                              >
                                {speedUpBusyTxid === ev.txid ? "Bumping…" : "Speed Up +25%"}
                              </button>
                            )}
                          </div>
                          <div className="mm-tx-sub tabular">
                            {ev.confirmed && ev.block_height > 0
                              ? `Block #${ev.block_height.toLocaleString("en-US")}`
                              : "Awaiting confirmation"}{" "}
                            ·{" "}
                            <button
                              type="button"
                              className="mm-txid-btn mono"
                              title="Copy TxID"
                              onClick={() => copyText(ev.txid, "Transaction ID")}
                            >
                              {ev.txid.slice(0, 10)}…{ev.txid.slice(-6)}
                            </button>
                          </div>
                        </div>
                        <div className="mm-tx-amounts tabular">
                          <div style={{ fontWeight: 650, color: isNeg ? "var(--bad)" : "var(--ok)" }}>
                            {isNeg ? "" : "+"}
                            {formatAtomic(ev.delta_atomic, 6)} UPOW
                          </div>
                          {ev.fee_atomic !== "0" && (
                            <div className="mm-tx-fee">Fee {formatAtomic(ev.fee_atomic, 8)}</div>
                          )}
                        </div>
                      </div>
                    );
                  })}
                </div>
              )}
              <PaginationBar
                label="Wallet activity"
                offset={pageOffset}
                limit={pageLimit}
                itemCount={(history?.events ?? []).length}
                total={typeof history?.total_events === "number" ? history.total_events : null}
                hasPrev={pageOffset > 0}
                hasNext={
                  history?.has_more === true ||
                  (typeof history?.total_events === "number" &&
                    pageOffset + pageLimit < history.total_events)
                }
                pageSizeOptions={[10, 25, 50, 100]}
                busy={historySyncing}
                partialNote={
                  history?.backfill_incomplete
                    ? `Indexed from block #${(history.oldest_cached_height ?? 0).toLocaleString("en-US")}+`
                    : undefined
                }
                onPageChange={(nextOff) => {
                  setPageOffset(nextOff);
                  if (activeAcct) void loadCachedHistory(activeAcct, range, activityFilter, nextOff, pageLimit);
                }}
                onPageSizeChange={(nextLimit) => {
                  const nextOff = Math.floor(pageOffset / nextLimit) * nextLimit;
                  setPageLimit(nextLimit);
                  setPageOffset(nextOff);
                  if (activeAcct) void loadCachedHistory(activeAcct, range, activityFilter, nextOff, nextLimit);
                }}
              />
            </div>
          </div>
        </div>
      )}

      {subTab === "send" && (
        <div className="desk-two-col">
          <div className="upow-card responsive-form-stack" style={{ alignContent: "start" }}>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 10 }}>
              <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                <Send size={16} style={{ color: "var(--accent-strong)" }} />
                <strong style={{ fontSize: 15 }}>Send UPOW</strong>
              </div>
              <div className="wallet-range-pills" role="tablist" aria-label="Send mode">
                <button
                  type="button"
                  role="tab"
                  aria-selected={sendMode === "single"}
                  className={`wallet-range-btn${sendMode === "single" ? " active" : ""}`}
                  onClick={() => setSendMode("single")}
                >
                  Single
                </button>
                <button
                  type="button"
                  role="tab"
                  aria-selected={sendMode === "multi"}
                  className={`wallet-range-btn${sendMode === "multi" ? " active" : ""}`}
                  onClick={() => setSendMode("multi")}
                >
                  Multi-Send
                </button>
              </div>
            </div>

            {maxEstimate?.consolidation_helpful && (
              <div
                style={{
                  padding: "10px 12px",
                  borderRadius: 8,
                  border: "1px solid var(--line-subtle)",
                  background: "var(--surface-2)",
                  fontSize: 12.5,
                  display: "grid",
                  gap: 8,
                }}
              >
                <div>
                  <strong>UTXO Limit (128 inputs/tx):</strong>{" "}
                  <span className="tabular">{balance?.utxo_count ?? 0}</span> UTXOs (
                  <span className="tabular">{formatAtomic(String(maxEstimate.spendable_total_atomic), 8)} UPOW</span> spendable).
                  Single tx max: <span className="tabular">{formatAtomic(String(maxEstimate.max_amount_atomic), 8)} UPOW</span>.
                </div>
                <div>
                  <button
                    type="button"
                    className="upow-btn sm"
                    disabled={isWatchOnly}
                    onClick={() => void handleConsolidateUtxos()}
                  >
                    Consolidate {maxEstimate.selected_input_count} UTXOs → 1
                  </button>
                </div>
              </div>
            )}

            {sendMode === "single" ? (
              <>
                <div>
                  <label className="upow-label" htmlFor="desk-send-to">Recipient Address (ut21...)</label>
                  {contacts.length > 0 && (
                    <select
                      aria-label="Pick recipient from Contacts"
                      className="upow-select"
                      style={{ marginBottom: 6 }}
                      value=""
                      onChange={(e) => {
                        if (e.target.value) {
                          clearDraft();
                          setSendTo(e.target.value);
                        }
                      }}
                    >
                      <option value="">Pick from Contacts…</option>
                      {contacts.map((c) => (
                        <option key={c.id} value={c.address}>
                          {c.label} — {c.address.slice(0, 14)}…{c.address.slice(-6)}
                        </option>
                      ))}
                    </select>
                  )}
                  <input
                    id="desk-send-to"
                    className="upow-input mono"
                    placeholder="ut21..."
                    value={sendTo}
                    onChange={(e) => {
                      clearDraft();
                      setSendTo(e.target.value);
                    }}
                  />
                </div>
                <div>
                  <label className="upow-label" htmlFor="desk-send-amt">Amount (UPOW)</label>
                  <div style={{ display: "flex", gap: 6 }}>
                    <input
                      id="desk-send-amt"
                      className="upow-input tabular"
                      placeholder="0.00"
                      value={sendAmount}
                      onChange={(e) => {
                        clearDraft();
                        setSendAmount(e.target.value);
                      }}
                    />
                    <button type="button" className="upow-btn" onClick={() => void handleComputeMax("send")}>
                      Max
                    </button>
                  </div>
                </div>
                <div>
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginBottom: 6, gap: 8, flexWrap: "wrap" }}>
                    <span className="upow-label" style={{ margin: 0 }}>Fee priority</span>
                    {feeTiers && (
                      <span style={{ fontSize: 11.5, color: "var(--muted)" }} className="tabular">
                        Mempool {feeTiers.occupancy_pct}% full
                      </span>
                    )}
                  </div>
                  <small>Estimates depend on transaction size. A higher fee can improve priority but cannot guarantee the next block. Check the final fee before signing.</small>
                  <div className="wallet-range-pills" role="radiogroup" aria-label="Fee priority">
                    {(
                      [
                        ["economy", `Economy${feeTiers ? ` (${feeTiers.economy_uni} uni)` : ""}`],
                        ["normal", `Normal${feeTiers ? ` (${feeTiers.normal_uni} uni)` : ""}`],
                        ["priority", `Priority${feeTiers ? ` (${feeTiers.priority_uni} uni)` : ""}`],
                      ] as const
                    ).map(([id, label]) => (
                      <button
                        key={id}
                        type="button"
                        role="radio"
                        aria-checked={feeTierChoice === id}
                        className={`wallet-range-btn${feeTierChoice === id ? " active" : ""}`}
                        onClick={() => {
                          clearDraft();
                          setFeeTierChoice(id);
                        }}
                      >
                        {label}
                      </button>
                    ))}
                  </div>
                  {feeTiers?.note && (
                    <div style={{ fontSize: 11, color: "var(--muted)", marginTop: 4 }}>{feeTiers.note}</div>
                  )}
                </div>
                <div>
                  <button
                    type="button"
                    className="upow-btn primary"
                    disabled={isWatchOnly}
                    onClick={() => void handlePrepareSend()}
                  >
                    Prepare &amp; Simulate
                  </button>
                </div>
              </>
            ) : (
              <>
                {multiRowError && (
                  <div role="alert" style={{ color: "var(--bad)", fontSize: 12.5 }}>
                    {multiRowError}
                  </div>
                )}
                {multiRows.map((row, idx) => (
                  <div
                    key={idx}
                    className={multiRows.length > 1 ? "mm-multi-row with-rm" : "mm-multi-row"}
                  >
                    <input
                      className="upow-input mono"
                      aria-label={`Recipient ${idx + 1} address`}
                      placeholder={`Recipient ${idx + 1} (ut21...)`}
                      value={row.addr}
                      onChange={(e) => {
                        clearDraft();
                        setMultiRowError("");
                        const next = [...multiRows];
                        next[idx] = { ...next[idx], addr: e.target.value };
                        setMultiRows(next);
                      }}
                    />
                    <input
                      className="upow-input tabular"
                      aria-label={`Recipient ${idx + 1} amount`}
                      placeholder="Amount"
                      value={row.amt}
                      onChange={(e) => {
                        clearDraft();
                        setMultiRowError("");
                        const next = [...multiRows];
                        next[idx] = { ...next[idx], amt: e.target.value };
                        setMultiRows(next);
                      }}
                    />
                    {multiRows.length > 1 && (
                      <button
                        type="button"
                        className="upow-btn sm danger"
                        aria-label={`Remove recipient ${idx + 1}`}
                        onClick={() => {
                          clearDraft();
                          setMultiRowError("");
                          setMultiRows((rows) => rows.filter((_, i) => i !== idx));
                        }}
                      >
                        <Trash2 size={13} />
                      </button>
                    )}
                  </div>
                ))}
                <div style={{ display: "flex", gap: 8, flexWrap: "wrap", alignItems: "center" }}>
                  <button
                    type="button"
                    className="upow-btn"
                    onClick={() => {
                      clearDraft();
                      setMultiRowError("");
                      setMultiRows((r) => [...r, { addr: "", amt: "" }]);
                    }}
                  >
                    <Plus size={14} />
                    Add Recipient
                  </button>
                  {contacts.length > 0 && (
                    <select
                      aria-label="Add recipient from Contacts"
                      className="upow-select"
                      style={{ width: "auto", minWidth: 200 }}
                      value=""
                      onChange={(e) => {
                        const addr = e.target.value;
                        if (!addr) return;
                        setMultiRows((rows) => {
                          const emptyIdx = rows.findIndex((r) => !r.addr.trim());
                          if (emptyIdx >= 0) {
                            const next = [...rows];
                            next[emptyIdx] = { ...next[emptyIdx], addr };
                            return next;
                          }
                          return [...rows, { addr, amt: "" }];
                        });
                      }}
                    >
                      <option value="">Add from Contacts…</option>
                      {contacts.map((c) => (
                        <option key={c.id} value={c.address}>
                          {c.label} — {c.address.slice(0, 12)}…{c.address.slice(-6)}
                        </option>
                      ))}
                    </select>
                  )}
                  <button
                    type="button"
                    className="upow-btn primary"
                    disabled={isWatchOnly}
                    onClick={() => void handlePrepareMulti()}
                  >
                    Prepare &amp; Simulate
                  </button>
                </div>
              </>
            )}
          </div>

          {renderPreviewPanel()}
        </div>
      )}

      {subTab === "burn" && (
        <div className="desk-two-col">
          <div className="upow-card responsive-form-stack" style={{ alignContent: "start" }}>
            <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
              <Flame size={16} style={{ color: "var(--warn)" }} />
              <strong style={{ fontSize: 15 }}>Protocol Burn</strong>
            </div>
            <div style={{ fontSize: 13, color: "var(--warn)" }}>
              Protocol burn permanently destroys UPOW with no recipient address. This cannot be reversed.
            </div>
            <div style={{ display: "flex", gap: 6 }}>
              <input
                className="upow-input tabular"
                aria-label="Burn amount (UPOW)"
                placeholder="Burn amount (UPOW)"
                value={burnAmount}
                onChange={(e) => {
                  clearDraft();
                  setBurnAmount(e.target.value);
                }}
              />
              <button type="button" className="upow-btn" onClick={() => void handleComputeMax("burn")}>
                Max
              </button>
            </div>
            <div>
              <button type="button" className="upow-btn danger" disabled={isWatchOnly} onClick={() => void handlePrepareBurn()}>
                <Flame size={14} />
                Review Burn
              </button>
            </div>
          </div>
          {renderPreviewPanel()}
        </div>
      )}

      {subTab === "contacts" && (
        <div className="upow-card responsive-form-stack">
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", flexWrap: "wrap", gap: 8 }}>
            <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
              <BookUser size={18} style={{ color: "var(--accent-strong)" }} />
              <strong style={{ fontSize: 15 }}>Contacts</strong>
            </div>
            <span style={{ fontSize: 12, color: "var(--muted)" }} className="tabular">
              {contacts.length} saved
            </span>
          </div>

          <div className={editingContactId ? "mm-contact-form editing" : "mm-contact-form"}>
            <input
              className="upow-input"
              placeholder="Label"
              value={contactLabel}
              onChange={(e) => setContactLabel(e.target.value)}
            />
            <input
              className="upow-input mono"
              placeholder="ut21..."
              value={contactAddr}
              onChange={(e) => setContactAddr(e.target.value)}
            />
            <button
              type="button"
              className="upow-btn primary"
              onClick={() => {
                void callBackend("save_contact", {
                  id: editingContactId,
                  label: contactLabel.trim(),
                  address: contactAddr.trim(),
                  note: null,
                })
                  .then(() => {
                    const wasEdit = Boolean(editingContactId);
                    setEditingContactId(null);
                    setContactLabel("");
                    setContactAddr("");
                    onNotify("ok", wasEdit ? "Contact updated" : "Contact saved");
                    onRefreshWallet();
                  })
                  .catch((e) => onNotify("bad", String(e)));
              }}
            >
              {editingContactId ? "Update" : "Save"}
            </button>
            {editingContactId && (
              <button
                type="button"
                className="upow-btn ghost"
                onClick={() => {
                  setEditingContactId(null);
                  setContactLabel("");
                  setContactAddr("");
                }}
              >
                Cancel
              </button>
            )}
          </div>

          {contacts.length === 0 ? (
            <div style={{ color: "var(--muted)", fontSize: 13, padding: "18px 0", textAlign: "center" }}>
              No saved contacts yet. Add frequently used UPOW-TESTNET-2 addresses above.
            </div>
          ) : (
            <div className="mm-contacts-grid">
              {contacts.map((c) => (
                <div key={c.id} className="mm-contact-card">
                  <div style={{ display: "flex", alignItems: "center", gap: 10, minWidth: 0 }}>
                    <div className="mm-avatar sm" aria-hidden="true">
                      {c.label.trim().slice(0, 1).toUpperCase() || "C"}
                    </div>
                    <div style={{ minWidth: 0, flex: 1 }}>
                      <div style={{ fontWeight: 650, fontSize: 13.5, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                        {c.label}
                      </div>
                      <div className="mono" style={{ fontSize: 11.5, color: "var(--muted)", overflowWrap: "anywhere" }}>
                        {c.address}
                      </div>
                    </div>
                  </div>
                  <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                    <button
                      type="button"
                      className="upow-btn sm primary"
                      onClick={() => {
                        setSendMode("single");
                        setSendTo(c.address);
                        clearDraft();
                        setSubTab("send");
                      }}
                    >
                      <Send size={12} />
                      Send
                    </button>
                    <button
                      type="button"
                      className="upow-btn sm"
                      onClick={() => copyText(c.address, `${c.label} address`)}
                    >
                      <Copy size={12} />
                      Copy
                    </button>
                    <button
                      type="button"
                      className="upow-btn sm"
                      onClick={() => {
                        setEditingContactId(c.id);
                        setContactLabel(c.label);
                        setContactAddr(c.address);
                      }}
                    >
                      <Pencil size={12} />
                      Edit
                    </button>
                    <button
                      type="button"
                      className="upow-btn sm danger"
                      onClick={() => {
                        void callBackend("delete_contact", { id: c.id })
                          .then(() => {
                            if (editingContactId === c.id) {
                              setEditingContactId(null);
                              setContactLabel("");
                              setContactAddr("");
                            }
                            onNotify("info", "Contact deleted");
                            onRefreshWallet();
                          })
                          .catch((e) => onNotify("bad", String(e)));
                      }}
                    >
                      <Trash2 size={12} />
                      Remove
                    </button>
                  </div>
                </div>
              ))}
            </div>
          )}
        </div>
      )}

      {/* Compact Receive QR Modal (real local offline SVG QR, ISO 18004 quiet zone = 4) (R19) */}
      {qrAccount && (() => {
        const qr = renderReceiveAddressQrSvgPath(qrAccount.address);
        return (
          <div
            className="mm-modal-backdrop"
            role="dialog"
            aria-modal="true"
            aria-label={`${qrAccount.label} receive QR code`}
            onMouseDown={(e) => {
              if (e.target === e.currentTarget) setQrAccount(null);
            }}
          >
            <div className="upow-card mm-qr-modal" style={{ display: "grid", gap: 12 }}>
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                <div style={{ display: "flex", alignItems: "center", gap: 8, minWidth: 0 }}>
                  <QrCode size={16} style={{ color: "var(--accent-strong)", flex: "none" }} />
                  <strong style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                    {qrAccount.label}
                  </strong>
                  <StatusBadge tone="accent">UPOW-TESTNET-2</StatusBadge>
                </div>
                <button
                  type="button"
                  className="mm-chip-icon-btn"
                  aria-label="Close QR dialog"
                  onClick={() => setQrAccount(null)}
                >
                  <X size={14} />
                </button>
              </div>
              <div style={{ display: "flex", justifyContent: "center", padding: 12, background: "#ffffff", borderRadius: 10 }}>
                {qr ? (
                  <svg
                    role="img"
                    aria-label={`QR code for ${qrAccount.address}`}
                    width={224}
                    height={224}
                    viewBox={`0 0 ${qr.size} ${qr.size}`}
                    shapeRendering="crispEdges"
                    style={{ display: "block", maxWidth: "100%", height: "auto", background: "#ffffff" }}
                  >
                    <rect width={qr.size} height={qr.size} fill="#ffffff" />
                    <path d={qr.path} fill="#000000" />
                  </svg>
                ) : (
                  <div style={{ color: "#991b1b", fontSize: 12.5, padding: 16, textAlign: "center" }}>
                    Cannot encode QR: invalid canonical ut21 testnet address.
                  </div>
                )}
              </div>
              <AddressCard address={qrAccount.address} label="Full Canonical UPOW-TESTNET-2 Receive Address" />
              <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
                <button
                  type="button"
                  className="upow-btn primary"
                  onClick={() => copyText(qrAccount.address, "Receive address")}
                >
                  <Copy size={14} />
                  Copy Address
                </button>
                <button type="button" className="upow-btn ghost" onClick={() => setQrAccount(null)}>
                  Close
                </button>
              </div>
            </div>
          </div>
        );
      })()}

      {/* Inline Rename Account Modal (R19) */}
      {renameTarget && (
        <div
          className="mm-modal-backdrop"
          role="dialog"
          aria-modal="true"
          aria-labelledby="rename-acct-title"
          onMouseDown={(e) => {
            if (e.target === e.currentTarget && !renameBusy) setRenameTarget(null);
          }}
        >
          <form
            className="upow-card mm-qr-modal"
            style={{ display: "grid", gap: 12 }}
            onSubmit={(e) => {
              e.preventDefault();
              void handleSaveRename();
            }}
          >
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
              <strong id="rename-acct-title">Rename Account</strong>
              <button
                type="button"
                className="mm-chip-icon-btn"
                aria-label="Close rename dialog"
                disabled={renameBusy}
                onClick={() => setRenameTarget(null)}
              >
                <X size={14} />
              </button>
            </div>
            <div className="mono" style={{ fontSize: 11, color: "var(--muted)", overflowWrap: "anywhere" }}>
              {renameTarget.address}
            </div>
            <div>
              <label className="upow-label" htmlFor="rename-acct-input">
                Account Label (1–48 characters)
              </label>
              <input
                id="rename-acct-input"
                autoFocus
                className="upow-input"
                value={renameDraft}
                maxLength={64}
                onChange={(e) => {
                  setRenameDraft(e.target.value);
                  setRenameError("");
                }}
                onKeyDown={(e) => {
                  if (e.key === "Escape" && !renameBusy) setRenameTarget(null);
                }}
              />
              {renameError && (
                <div role="alert" style={{ color: "var(--bad)", fontSize: 12, marginTop: 6 }}>
                  {renameError}
                </div>
              )}
            </div>
            <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
              <button
                type="button"
                className="upow-btn ghost"
                disabled={renameBusy}
                onClick={() => setRenameTarget(null)}
              >
                Cancel
              </button>
              <button type="submit" className="upow-btn primary" disabled={renameBusy}>
                {renameBusy ? "Saving…" : "Save"}
              </button>
            </div>
          </form>
        </div>
      )}

      {/* Immutable Review & Burn Modal — strictly blocked when simulation eligible=false */}
      {burnConfirmOpen && activeDraft !== null && previewKind === "burn" && (
        <div
          className="mm-modal-backdrop"
          role="dialog"
          aria-modal="true"
          aria-labelledby="burn-confirm-title"
          onMouseDown={(e) => {
            if (e.target === e.currentTarget) clearDraft();
          }}
        >
          <div className="upow-card mm-qr-modal" style={{ display: "grid", gap: 12 }}>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
              <strong id="burn-confirm-title">Confirm Permanent Protocol Burn</strong>
              <button
                type="button"
                className="mm-chip-icon-btn"
                aria-label="Close burn dialog"
                onClick={clearDraft}
              >
                <X size={14} />
              </button>
            </div>
            <div style={{ display: "grid", gap: 10, fontSize: 13 }}>
              <div>
                You are permanently destroying{" "}
                <strong>{formatAtomic(activeDraft.burn_atomic, 8)} UPOW</strong>{" "}
                on UPOW-TESTNET-2. This action cannot be reversed.
              </div>
              <div style={{ fontSize: 12, color: "var(--muted)" }}>
                Fee: {formatAtomic(activeDraft.fee_atomic, 8)} UPOW · Change:{" "}
                {formatAtomic(activeDraft.change_amount_atomic, 8)} UPOW · Immediate available after:{" "}
                {formatAtomic(activeDraft.simulation.immediate_available_after_atomic, 8)} UPOW
              </div>
              {!activeDraft.simulation.eligible && (
                <div role="alert" style={{ color: "var(--bad)", fontSize: 12.5 }}>
                  Blocked: {activeDraft.simulation.blockers.join("; ")}
                </div>
              )}
              {requiresPassphrase && (
                <input
                  type="password"
                  aria-label="Wallet password for burn confirmation"
                  className="upow-input"
                  placeholder="Enter wallet password"
                  value={sendPass}
                  onChange={(e) => setSendPass(e.target.value)}
                />
              )}
            </div>
            <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
              <button type="button" className="upow-btn ghost" onClick={clearDraft}>
                Cancel
              </button>
              <button
                type="button"
                className="upow-btn danger"
                disabled={
                  !canConfirmBurnDraft({
                    draftId: activeDraft.draft_id,
                    eligible: activeDraft.simulation.eligible,
                    isWatchOnly,
                    requiresPassphrase,
                    passphrase: sendPass,
                    signingBusy,
                  })
                }
                onClick={() => void handleSignSubmit()}
              >
                {activeDraft.simulation.eligible ? "Burn Permanently" : "Blocked (Not Eligible)"}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Immutable Strict Fee-Bump RBF Preview Modal (zero window.prompt!) */}
      {rbfPreview !== null && (
        <div
          className="mm-modal-backdrop"
          role="dialog"
          aria-modal="true"
          aria-labelledby="rbf-preview-title"
          onMouseDown={(e) => {
            if (e.target === e.currentTarget) {
              setRbfPreview(null);
              setRbfPass("");
            }
          }}
        >
          <div className="upow-card mm-qr-modal" style={{ display: "grid", gap: 12 }}>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
              <strong id="rbf-preview-title">Review RBF Speed-Up (+{rbfPreview.bump_pct}%)</strong>
              <button
                type="button"
                className="mm-chip-icon-btn"
                aria-label="Close RBF preview dialog"
                onClick={() => {
                  setRbfPreview(null);
                  setRbfPass("");
                }}
              >
                <X size={14} />
              </button>
            </div>
            <div style={{ display: "grid", gap: 10, fontSize: 13 }}>
              <div className="mono" style={{ fontSize: 11.5, color: "var(--muted)" }}>
                Original: {rbfPreview.original_txid.slice(0, 16)}…{rbfPreview.original_txid.slice(-8)}
              </div>
              <div className="kv-grid">
                <div className="kv-box">
                  <div className="kv-box-label">Old Fee</div>
                  <div className="kv-box-val tabular">{formatAtomic(rbfPreview.old_fee_atomic, 8)} UPOW</div>
                </div>
                <div className="kv-box">
                  <div className="kv-box-label">New Fee (+{rbfPreview.bump_pct}%)</div>
                  <div className="kv-box-val tabular">{formatAtomic(rbfPreview.new_fee_atomic, 8)} UPOW</div>
                </div>
                <div className="kv-box">
                  <div className="kv-box-label">Fee Delta</div>
                  <div className="kv-box-val tabular">+{formatAtomic(rbfPreview.fee_delta_atomic, 8)} UPOW</div>
                </div>
                <div className="kv-box">
                  <div className="kv-box-label">New Change</div>
                  <div className="kv-box-val tabular">{formatAtomic(rbfPreview.new_change_atomic, 8)} UPOW</div>
                </div>
              </div>
              <div style={{ fontSize: 12, color: "var(--muted)" }}>
                Inputs: {rbfPreview.input_count} · Size: {rbfPreview.old_bytes} B → {rbfPreview.new_bytes} B
                {rbfPreview.added_spare_utxo ? " (added spare mature UTXO)" : ""}
              </div>
              {requiresPassphrase && (
                <input
                  type="password"
                  aria-label="Wallet password for RBF replacement"
                  className="upow-input"
                  placeholder="Enter wallet password"
                  value={rbfPass}
                  onChange={(e) => setRbfPass(e.target.value)}
                />
              )}
            </div>
            <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
              <button
                type="button"
                className="upow-btn ghost"
                onClick={() => {
                  setRbfPreview(null);
                  setRbfPass("");
                }}
              >
                Cancel
              </button>
              <button
                type="button"
                className="upow-btn primary"
                disabled={Boolean(speedUpBusyTxid) || (requiresPassphrase && !rbfPass)}
                onClick={() => void handleCommitRbfSpeedUp()}
              >
                {speedUpBusyTxid ? "Submitting…" : "Sign & Replace"}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
